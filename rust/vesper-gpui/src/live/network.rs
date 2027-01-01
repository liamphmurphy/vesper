//! Every authenticated request stays on the existing session's Tokio runtime.
use super::*;
use std::path::PathBuf;
use vesper_app_core::{RepositorySummary, SpaceSummary};
use vesper_client_api::client::api_auth_header;
use vesper_transport::{Profile, TransportError};

pub struct Directory {
    pub user: String,
    pub spaces: Vec<SpaceSummary>,
    pub personas: Value,
    pub repos: Vec<RepositorySummary>,
    pub profile: Value,
    pub chats: Vec<Value>,
    pub models: Value,
}

pub enum Login {
    Verify(String),
    Ready(Profile),
    Failed(&'static str),
}

pub fn origin(raw: &str) -> Result<String> {
    let url = url::Url::parse(raw.trim()).map_err(|_| "Enter the full server URL")?;
    if url.path() != "/"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.host().is_none()
    {
        return Err("Enter the server origin without credentials, path or query");
    }
    if !(url.scheme() == "https"
        || (url.scheme() == "http"
            && matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))))
    {
        return Err("Use HTTPS or a loopback address");
    }
    Ok(url.origin().ascii_serialization())
}

pub fn login(base: String) -> Receiver<Login> {
    let (tx, rx) = async_channel::bounded(2);
    std::thread::spawn(move || {
        let Ok(rt) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            return;
        };
        rt.block_on(async {
            let auth = vesper_transport::browser_link_login(
                &base,
                "Vesper GPUI",
                std::env::consts::OS,
                Duration::from_secs(1),
                Duration::from_secs(300),
                |start| {
                    // Construct on the selected origin, including when a reverse proxy
                    // returns a verification link with a different scheme.
                    if !start.code.is_empty()
                        && start
                            .code
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
                    {
                        let _ =
                            tx.try_send(Login::Verify(format!("{base}/auth/cli/{}", start.code)));
                    }
                },
            );
            let result = tokio::select! {
                _ = tx.closed() => return,
                result = timeout(Duration::from_secs(310),auth) => result,
            };
            let _ = tx
                .send(match result {
                    Ok(Ok(profile)) => Login::Ready(profile),
                    Ok(Err(TransportError::AuthDenied)) => Login::Failed("Sign-in declined"),
                    _ => {
                        Login::Failed("Sign-in failed or expired. Check the server and try again.")
                    }
                })
                .await;
        });
    });
    rx
}

pub(super) enum Work {
    Reconnect,
    #[cfg(target_os = "macos")]
    AppProxy(app_proxy::Proxy),
    Console(console::Connection),
    Terminal(Box<terminal::Connection>),
    Watch(Sender<Change>),
    Recording(String, Option<Vec<u8>>, Sender<Result<Vec<u8>>>),
    ProfilePhoto(PathBuf, Sender<Result<Value>>),
    Export(String, Vec<u8>, Sender<Result<Value>>),
    #[cfg(target_os = "macos")]
    Speech(String, String, Sender<Result<Vec<u8>>>),
    DocumentUpload(String, PathBuf, Sender<Result<Value>>),
    Mockup(String, String, Option<String>, Sender<Result<Value>>),
    LibraryUpload(PathBuf, Option<&'static str>, Sender<Result<Value>>),
    AttachmentBytes(String, Sender<Result<Vec<u8>>>),
    WorkflowImageBytes {
        run_id: String,
        image_id: String,
        reply: Sender<Result<Vec<u8>>>,
    },
    LibraryBytes(String, Sender<Result<Vec<u8>>>),
    #[cfg(target_os = "macos")]
    ChatMedia {
        chat: String,
        id: String,
        video: bool,
        reply: Sender<Result<Vec<u8>>>,
    },
    AssetUpload(PathBuf, Sender<Result<Value>>),
    Artwork(String, Vec<String>, Sender<Result<Artwork>>),
    AssetBytes(String, Sender<Result<Vec<u8>>>),
    Open(Conversation),
    Preview(String, media::PreviewKind, Sender<Result<media::Preview>>),
    Source(String, PathBuf, Sender<Result<String>>),
    Request(Method, String, Option<Value>, Sender<Result<Value>>),
}

pub(super) fn client(profile: Profile, demo: bool) -> (Client, Receiver<Result<Directory>>) {
    let (history, recent) = async_channel::bounded(1);
    let (tx, requests) = async_channel::unbounded();
    std::thread::spawn(move || {
        let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        else {
            return;
        };
        runtime.block_on(async {
            let app = VesperHttpClient::from_profile(&profile)
                .ok()
                .and_then(|http| {
                    VesperAppRuntime::with_in_memory_stores(http, Default::default()).ok()
                });
            let Some(app) = app else {
                return;
            };
            let result = timeout(Duration::from_secs(20), directory(&app, demo))
                .await
                .unwrap_or(Err("Server timed out"));
            if result.is_err() {
                let _ = history.send(result).await;
                return;
            }
            app.start_sse();
            if history.send(result).await.is_err() {
                app.stop_sse().await;
                return;
            }
            while let Ok(work) = requests.recv().await {
                let app = app.clone();
                tokio::spawn(async move {
                    match work {
                        #[cfg(target_os = "macos")]
                        Work::AppProxy(proxy) => proxy.run(&app).await,
                        Work::Console(connection) => connection.run(&app).await,
                        Work::Terminal(connection) => connection.run(&app).await,
                        Work::Recording(id, data, tx) => {
                            let result =
                                timeout(Duration::from_secs(120), recording_audio(&app, id, data))
                                    .await
                                    .unwrap_or(Err("Audio transfer timed out"));
                            let _ = tx.send(result).await;
                        }
                        Work::ProfilePhoto(path, tx) => {
                            let result = timeout(
                                Duration::from_secs(30),
                                multipart(&app, path, 1024 * 1024, "me/avatar"),
                            )
                            .await
                            .unwrap_or(Err("Photo upload timed out"));
                            let _ = tx.send(result).await;
                        }
                        Work::Export(name, bytes, tx) => {
                            let result = timeout(
                                Duration::from_secs(90),
                                multipart_bytes(&app, name, bytes, "library"),
                            )
                            .await
                            .unwrap_or(Err("Upload timed out"));
                            let _ = tx.send(result).await;
                        }
                        #[cfg(target_os = "macos")]
                        Work::Speech(chat, id, tx) => {
                            let result = if [&chat, &id].iter().all(|k| {
                                !k.is_empty()
                                    && k.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
                            }) {
                                let path = format!(
                                    "{}/api/v1/chats/{chat}/messages/{id}/speech",
                                    app.http().base_url().trim_end_matches('/')
                                );
                                timeout(Duration::from_secs(60), download_asset(&app, path))
                                    .await
                                    .unwrap_or(Err("Speech timed out"))
                            } else {
                                Err("Invalid message")
                            };
                            let _ = tx.send(result).await;
                        }
                        Work::DocumentUpload(endpoint, path, tx) => {
                            let result = timeout(Duration::from_secs(120), async {
                                let (_, bytes) = file_bytes(path, 64 * 1024 * 1024).await?;
                                let mime = if endpoint.starts_with("knowledge/imports?")
                                    && bytes.starts_with(b"PK")
                                {
                                    "application/zip"
                                } else if endpoint.ends_with("/assets")
                                    && bytes.starts_with(b"\x89PNG\r\n\x1a\n")
                                {
                                    "image/png"
                                } else if endpoint.ends_with("/assets")
                                    && bytes.starts_with(&[255, 216, 255])
                                {
                                    "image/jpeg"
                                } else {
                                    return Err("Choose a ZIP vault or a PNG or JPEG image.");
                                };
                                let http = app.http();
                                let header =
                                    api_auth_header(http.auth().ok_or("Sign in first")?.clone());
                                let response = http
                                    .raw_client()
                                    .post(format!(
                                        "{}/api/v1/{endpoint}",
                                        http.base_url().trim_end_matches('/')
                                    ))
                                    .header(header.name, header.value)
                                    .header("Content-Type", mime)
                                    .body(bytes)
                                    .send()
                                    .await
                                    .map_err(|_| "Upload failed")?
                                    .error_for_status()
                                    .map_err(|_| "Upload rejected. Check the file and size.")?;
                                response.json().await.map_err(|_| "Invalid upload response")
                            })
                            .await
                            .unwrap_or(Err("Upload timed out. Refresh to check."));
                            let _ = tx.send(result).await;
                        }
                        Work::Mockup(id, version, source, tx) => {
                            let result = timeout(Duration::from_secs(60), async {
                                if [&id, &version].iter().any(|id| {
                                    id.is_empty()
                                        || !id
                                            .bytes()
                                            .all(|c| c.is_ascii_alphanumeric() || c == b'-')
                                }) {
                                    return Err("Invalid artifact");
                                }
                                let path = format!("artifacts/{id}/versions");
                                if let Some(source) = source {
                                    return multipart_bytes(
                                        &app,
                                        "mockup.svg".into(),
                                        source.into_bytes(),
                                        &path,
                                    )
                                    .await;
                                }
                                let url = format!(
                                    "{}/api/v1/{path}/{version}/content",
                                    app.http().base_url().trim_end_matches('/')
                                );
                                let bytes = download_asset(&app, url).await?;
                                if bytes.len() > 2 * 1024 * 1024 {
                                    return Err("Choose a smaller SVG.");
                                }
                                String::from_utf8(bytes)
                                    .map(Value::String)
                                    .map_err(|_| "Only SVG mockups can be edited")
                            })
                            .await
                            .unwrap_or(Err("Mockup request timed out."));
                            let _ = tx.send(result).await;
                        }
                        Work::LibraryUpload(path, project, tx) => {
                            let result = timeout(Duration::from_secs(90), async {
                                if let Some(kind) = project {
                                    let (name, bytes) = file_bytes(path, 25 * 1024 * 1024).await?;
                                    let mime = match name
                                        .rsplit('.')
                                        .next()
                                        .unwrap_or("")
                                        .to_ascii_lowercase()
                                        .as_str()
                                    {
                                        "md" | "markdown" => "text/markdown",
                                        "png" => "image/png",
                                        "jpg" | "jpeg" => "image/jpeg",
                                        "pdf" => "application/pdf",
                                        "webp" => "image/webp",
                                        "gif" => "image/gif",
                                        _ => return Err("Choose Markdown, PDF or an image."),
                                    };
                                    let kind = match kind {
                                        "prd" | "spec" | "adr" | "report" | "design" => kind,
                                        _ => vesper_client_knowledge::panels::library::guess_type(
                                            &name, mime,
                                        ),
                                    };
                                    let part = reqwest::multipart::Part::bytes(bytes)
                                        .file_name(name)
                                        .mime_str(mime)
                                        .map_err(|_| "Invalid file type")?;
                                    let http = app.http();
                                    let header = api_auth_header(
                                        http.auth().ok_or("Sign in first")?.clone(),
                                    );
                                    http.raw_client()
                                        .post(format!(
                                            "{}/api/v1/artifacts",
                                            http.base_url().trim_end_matches('/')
                                        ))
                                        .header(header.name, header.value)
                                        .multipart(
                                            reqwest::multipart::Form::new()
                                                .text("type", kind)
                                                .part("file", part),
                                        )
                                        .send()
                                        .await
                                        .map_err(|_| "Upload failed")?
                                        .error_for_status()
                                        .map_err(|_| "Document rejected")?
                                        .json()
                                        .await
                                        .map_err(|_| "Invalid document response")
                                } else {
                                    multipart(&app, path, 25 * 1024 * 1024, "library").await
                                }
                            })
                            .await
                            .unwrap_or(Err("Upload timed out"));
                            let _ = tx.send(result).await;
                        }
                        #[cfg(target_os = "macos")]
                        Work::ChatMedia {
                            chat,
                            id,
                            video,
                            reply,
                        } => {
                            let result = match chat_media_path(&chat, &id, video) {
                                Some(path) => {
                                    let base = app.http().base_url().trim_end_matches('/');
                                    timeout(
                                        Duration::from_secs(90),
                                        download_asset(&app, format!("{base}{path}")),
                                    )
                                    .await
                                    .unwrap_or(Err("Download timed out"))
                                }
                                None => Err("Invalid chat media reference"),
                            };
                            let _ = reply.send(result).await;
                        }
                        Work::AttachmentBytes(id, tx) => {
                            let result = if !id.is_empty()
                                && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
                            {
                                let base = app.http().base_url().trim_end_matches('/');
                                timeout(
                                    Duration::from_secs(60),
                                    download_asset(
                                        &app,
                                        format!("{base}/api/v1/chat-attachments/{id}/content"),
                                    ),
                                )
                                .await
                                .unwrap_or(Err("Download timed out"))
                            } else {
                                Err("Invalid attachment identifier")
                            };
                            let _ = tx.send(result).await;
                        }
                        Work::WorkflowImageBytes {
                            run_id,
                            image_id,
                            reply,
                        } => {
                            let valid_seg = |s: &str| {
                                !s.is_empty()
                                    && s.len() <= 64
                                    && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
                            };
                            let result = if valid_seg(&run_id) && valid_seg(&image_id) {
                                let base = app.http().base_url().trim_end_matches('/');
                                timeout(
                                    Duration::from_secs(60),
                                    download_asset(
                                        &app,
                                        format!(
                                            "{base}/api/v1/workflow-runs/{run_id}/images/{image_id}/content"
                                        ),
                                    ),
                                )
                                .await
                                .unwrap_or(Err("Download timed out"))
                            } else {
                                Err("Invalid workflow image identifier")
                            };
                            let _ = reply.send(result).await;
                        }
                        Work::LibraryBytes(id, tx) => {
                            let result =
                                timeout(Duration::from_secs(90), asset_bytes(&app, id, true))
                                    .await
                                    .unwrap_or(Err("Download timed out"));
                            let _ = tx.send(result).await;
                        }
                        Work::Reconnect => app.retry_sse(),
                        Work::Watch(tx) => watch(&app, tx).await,
                        Work::AssetUpload(path, reply) => {
                            let _ = reply
                                .send(
                                    timeout(Duration::from_secs(90), asset_upload(&app, path))
                                        .await
                                        .unwrap_or(Err("Upload timed out")),
                                )
                                .await;
                        }
                        Work::Artwork(id, assets, reply) => {
                            let result =
                                timeout(Duration::from_secs(90), artwork(&app, id, assets))
                                    .await
                                    .unwrap_or(Err("Loading images timed out"));
                            let _ = reply.send(result).await;
                        }
                        Work::AssetBytes(id, reply) => {
                            let _ = reply
                                .send(
                                    timeout(Duration::from_secs(60), asset_bytes(&app, id, false))
                                        .await
                                        .unwrap_or(Err("Download timed out")),
                                )
                                .await;
                        }
                        Work::Open(Conversation {
                            existing,
                            prepare,
                            commands,
                            events,
                        }) => {
                            if let Err(message) =
                                conversation(&app, existing, prepare, commands, &events).await
                            {
                                let _ = events.send(Update::Connection(false)).await;
                                let _ = events.send(Update::Failed(message)).await;
                            }
                        }
                        Work::Preview(path, kind, reply) => {
                            let result =
                                timeout(Duration::from_secs(20), media::preview(&app, &path, kind))
                                    .await
                                    .unwrap_or(Err("Preview timed out"));
                            let _ = reply.send(result).await;
                        }
                        Work::Source(id, file, reply) => {
                            let result =
                                timeout(Duration::from_secs(60), source_upload(&app, file, id))
                                    .await
                                    .unwrap_or(Err("Upload timed out. Refresh to check."));
                            let _ = reply.send(result).await;
                        }
                        Work::Request(method, path, body, reply) => {
                            let _ = reply
                                .send(request(&app, method, &path, body.as_ref()).await)
                                .await;
                        }
                    }
                });
            }
            app.stop_sse().await;
        });
    });
    (Client(tx), recent)
}

async fn watch(app: &VesperAppRuntime, tx: Sender<Change>) {
    watch_stream(app, app.subscribe_sse(), tx, super::DISCONNECT_GRACE).await;
}

pub(super) async fn watch_stream(
    app: &VesperAppRuntime,
    mut events: tokio::sync::broadcast::Receiver<SseEvent>,
    tx: Sender<Change>,
    disconnect_grace: Duration,
) {
    let mut disconnected = false;
    let mut reported_offline = false;
    let mut offline_at: Option<tokio::time::Instant> = None;
    let mut dirty = false;
    let mut hub_dirty = true;
    let mut cards_dirty = std::collections::HashSet::new();
    let mut card_tick = tokio::time::interval(Duration::from_millis(900));
    let mut hub_tick = tokio::time::interval(Duration::from_millis(1200));
    hub_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut next = tokio::time::interval(Duration::from_millis(450));
    next.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut check = tokio::time::interval(Duration::from_secs(30));
    check.tick().await;
    loop {
        let change = tokio::select! {
            _=tx.closed()=>return,
            _=check.tick(),if disconnected=>{
                if matches!(request(app,Method::GET,"/api/v1/me",None).await,Err(EXPIRED)){Some(Change::Expired)}else{None}
            }
            _=tokio::time::sleep_until(offline_at.unwrap_or_else(tokio::time::Instant::now)), if offline_at.is_some() => {
                offline_at = None;
                reported_offline = true;
                Some(Change::Online(false))
            }
            _=card_tick.tick(),if !cards_dirty.is_empty()=>{Some(Change::Cards(cards_dirty.drain().collect()))}
            _=hub_tick.tick(),if hub_dirty=>{hub_dirty=false;Some(Change::Hub)}
            _=next.tick(), if dirty=>{dirty=false;Some(Change::Knowledge)}
            event=events.recv()=>match event {
                Ok(SseEvent::Disconnected{..})=>{
                    disconnected = true;
                    if !reported_offline && offline_at.is_none() {
                        offline_at = Some(tokio::time::Instant::now() + disconnect_grace);
                    }
                    None
                }
                Ok(SseEvent::Connected{reconnected})=>{
                    disconnected = false;
                    offline_at = None;
                    reported_offline = false;
                    dirty |= reconnected;
                    hub_dirty |= reconnected;
                    if reconnected {
                        cards_dirty.insert("reset");
                    }
                    Some(Change::Online(true))
                }
                Ok(SseEvent::Server(ev))=>{
                    if let Some(topic)=["reset","push","skill","vm_dep","connector","api_secret","persona","pr_gate","calendar","workflow","chat_audio","chat_video","goal"].into_iter().find(|prefix| ev.event_type.starts_with(prefix)){
                        cards_dirty.insert(topic);
                    }
                    hub_dirty |= ["reset","inbox","chat.","chat_","workflow","mail","knowledge","wiki","push","approval","home","calendar","reminder","custom_app","artifact","library"].iter().any(|prefix| ev.event_type.starts_with(prefix)) && !ev.event_type.contains("delta");
                    dirty|=ev.event_type=="reset"||["knowledge","artifact","wiki"].iter().any(|prefix|ev.event_type.starts_with(prefix));
                    None
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_))=>{dirty=true;hub_dirty=true;cards_dirty.insert("reset");None}
                Err(_)=>return,
            }
        };
        if let Some(change) = change
            && tx.send(change).await.is_err()
        {
            break;
        }
    }
}

pub const EXPIRED: &str = "Session expired. Sign in again.";
async fn directory(app: &VesperAppRuntime, demo: bool) -> Result<Directory> {
    let me = request(app, Method::GET, "/api/v1/me", None).await?;
    let user = me["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or("Missing user identity")?
        .to_owned();
    let spaces = app.api().list_spaces().await.map_err(classify)?;
    let scope = if demo {
        &spaces
            .iter()
            .find(|s| s.name == "Desktop Lab")
            .ok_or("Missing demo space")?
            .id
    } else {
        "all"
    };
    // Retain last_message_at for local-day grouping, which ChatSummary omits.
    let path = format!("/api/v1/chats?space={scope}&persona_id=all");
    let (chats, personas, repos, models) = tokio::join!(
        request(app, Method::GET, &path, None),
        request(app, Method::GET, "/api/v1/personas", None),
        app.api().list_repositories(),
        timeout(
            Duration::from_secs(6),
            request(app, Method::GET, "/api/v1/chat-models", None)
        )
    );
    Ok(Directory {
        user,
        spaces,
        profile: me,
        chats: {
            let mut v = chats?;
            let items = v
                .get_mut("chats")
                .map(Value::take)
                .or_else(|| v.get_mut("items").map(Value::take))
                .unwrap_or(v);
            if let Value::Array(rows) = items {
                rows
            } else {
                return Err("Missing chat history");
            }
        },
        personas: personas.unwrap_or_default(),
        repos: repos.unwrap_or_default(),
        models: models.ok().and_then(|r| r.ok()).unwrap_or_default(),
    })
}

fn classify(e: TransportError) -> &'static str {
    match e {
        TransportError::Unauthorized { .. } => EXPIRED,
        TransportError::HttpStatus { status: 409, .. } => {
            "This changed on the server. Refresh and try again."
        }
        TransportError::HttpStatus { status: 422, .. } => {
            "The server could not accept those settings."
        }
        TransportError::HttpStatus { status: 404, .. } => "Item no longer available",
        TransportError::HttpStatus { status: 403, .. } => "Permission denied",
        _ => "Server request failed",
    }
}

pub(super) async fn request(
    app: &VesperAppRuntime,
    method: Method,
    path: &str,
    body: Option<&Value>,
) -> Result<Value> {
    if !path.starts_with("/api/v1/") {
        return Err("Invalid API path");
    }
    let wait = if path == "/api/v1/chat-models/refresh" {
        30
    } else {
        20
    };
    let bytes = timeout(
        Duration::from_secs(wait),
        app.http().request_bytes(method, path, body, &[]),
    )
    .await
    .map_err(|_| "Request timed out. Check server state before retrying.")?
    .map_err(classify)?;
    if bytes.is_empty() {
        Ok(Value::Null)
    } else {
        serde_json::from_slice(&bytes).map_err(|_| "Unexpected response")
    }
}

// Files stay on disk until the person sends. Restrict reads to regular files
// and recheck size after opening to bound memory if a file changes.
async fn source_upload(app: &VesperAppRuntime, path: PathBuf, id: String) -> Result<String> {
    if id.is_empty()
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return Err("Invalid space");
    }
    let info = multipart(
        app,
        path,
        20 * 1024 * 1024,
        &format!("chat-spaces/{id}/sources/upload"),
    )
    .await?;
    attachment_id(&info)
}

fn attachment_id(info: &Value) -> Result<String> {
    info["id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .map(String::from)
        .ok_or("Missing attachment id")
}

// A 5xx or timeout can happen after commit. Only a definite rejection makes
// an immediate retry safe. A successful HTTP status is the acknowledgement.
pub(super) async fn post_message(
    app: &VesperAppRuntime,
    path: &str,
    data: &Value,
    events: &Sender<Update>,
) -> Result<Posted> {
    let result = timeout(
        Duration::from_secs(20),
        app.http()
            .request_bytes(Method::POST, path, Some(data), &[]),
    )
    .await
    .map_err(|_| "Request timed out")?;
    if matches!(
        &result,
        Err(TransportError::HttpStatus {
            status: 400 | 403 | 404 | 409 | 413 | 422 | 429,
            ..
        } | TransportError::Unauthorized { .. })
    ) {
        events.send(Update::Rejected).await.ok();
    }
    // Acceptance is authoritative even on an older server with no receipt.
    let bytes = result.map_err(classify)?;
    Ok(Posted::parse(&bytes, data))
}

/// What the server said when it accepted a message.
#[derive(Default)]
pub(super) struct Posted {
    /// The stored message, when it is the one this client sent.
    pub receipt: Option<vesper_app_core::ChatMessageItem>,
    /// Who answers it: the chat's `speaker` once the server has routed the
    /// message, so an `@mention` names the persona that is replying.
    pub speaker: Option<Value>,
}

impl Posted {
    fn parse(bytes: &[u8], data: &Value) -> Self {
        let Ok(v) = serde_json::from_slice::<Value>(bytes) else {
            return Self::default();
        };
        Self {
            receipt: vesper_app_core::api::parse_chat_message(&v["message"])
                .filter(|m| m.role == "user" && m.body_md == data["body"]),
            speaker: v["chat"]["speaker"]
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(|name| !name.trim().is_empty())
                .then(|| v["chat"]["speaker"].clone()),
        }
    }
}

pub(super) async fn chat_upload(
    app: &VesperAppRuntime,
    file: Attachment,
    index: usize,
    events: &Sender<Update>,
) -> Result<String> {
    let (name, bytes) = match file {
        Attachment::File(path) => file_bytes(path, Attachment::LIMIT as u64).await?,
        Attachment::Paste {
            paste,
            image: Some(image),
        } => (paste, image.bytes().to_vec()),
        _ => return Err("Paste this image again before sending"),
    };
    let total = bytes.len();
    // Report bytes handed to the HTTP transport, coalesced to at most 20
    // progress notifications. Only the server's receipt marks a file done.
    let tx = events.clone();
    let chunks = futures_util::stream::unfold((bytes, 0usize), move |(bytes, start)| {
        let end = (start + 64 * 1024).min(total);
        if end > start && end * 20 / total != start * 20 / total {
            let _ = tx.try_send(Update::Uploading {
                index,
                bytes: end,
                total,
            });
        }
        async move {
            (end > start).then(|| {
                (
                    Ok::<_, std::io::Error>(bytes[start..end].to_vec()),
                    (bytes, end),
                )
            })
        }
    });
    let part = reqwest::multipart::Part::stream_with_length(
        reqwest::Body::wrap_stream(chunks),
        total as u64,
    )
    .file_name(name);
    attachment_id(&multipart_part(app, part, "chat-attachments").await?)
}

async fn multipart(
    app: &VesperAppRuntime,
    path: PathBuf,
    limit: u64,
    endpoint: &str,
) -> Result<Value> {
    let (name, bytes) = file_bytes(path, limit).await?;
    multipart_bytes(app, name, bytes, endpoint).await
}
async fn multipart_bytes(
    app: &VesperAppRuntime,
    name: String,
    bytes: Vec<u8>,
    endpoint: &str,
) -> Result<Value> {
    let part = reqwest::multipart::Part::bytes(bytes).file_name(name);
    multipart_part(app, part, endpoint).await
}
async fn multipart_part(
    app: &VesperAppRuntime,
    part: reqwest::multipart::Part,
    endpoint: &str,
) -> Result<Value> {
    let http = app.http();
    let header = api_auth_header(http.auth().ok_or("Sign in first")?.clone());
    let part = if endpoint.starts_with("artifacts/") {
        part.mime_str("image/svg+xml")
            .map_err(|_| "Invalid media type")?
    } else {
        part
    };
    let url = format!(
        "{}/api/v1/{endpoint}",
        http.base_url().trim_end_matches('/')
    );
    let request = if endpoint == "me/avatar" {
        http.raw_client().put(url)
    } else {
        http.raw_client().post(url)
    };
    let response = request
        .header(header.name, header.value)
        .multipart(reqwest::multipart::Form::new().part("file", part))
        .send()
        .await
        .map_err(|_| "Attachment upload failed")?;
    if !response.status().is_success() {
        return Err("Attachment rejected. Check type and size.");
    }
    let info: Value = response
        .json()
        .await
        .map_err(|_| "Invalid attachment response")?;
    Ok(info)
}
async fn file_bytes(path: PathBuf, limit: u64) -> Result<(String, Vec<u8>)> {
    tokio::task::spawn_blocking(move || {
        use std::io::Read;
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or("Invalid file name")?
            .to_owned();
        if !path
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && m.len() <= limit)
        {
            return Err("Choose a regular file within the upload limit");
        }
        let mut data = vec![];
        std::fs::File::open(path)
            .map_err(|_| "Cannot open attachment")?
            .take(limit + 1)
            .read_to_end(&mut data)
            .map_err(|_| "Cannot read attachment")?;
        if data.is_empty() || data.len() as u64 > limit {
            return Err("Empty or oversized attachment");
        }
        Ok((name, data))
    })
    .await
    .map_err(|_| "Attachment failed")?
}
const MAX_ASSET: u64 = 64 * 1024 * 1024;
async fn asset_upload(app: &VesperAppRuntime, path: PathBuf) -> Result<Value> {
    let (name, bytes) = file_bytes(path, MAX_ASSET).await?;
    let http = app.http();
    let auth = api_auth_header(http.auth().ok_or("Sign in first")?.clone());
    let url = format!(
        "{}/api/v1/knowledge/assets",
        http.base_url().trim_end_matches('/')
    );
    let url = url::Url::parse_with_params(&url, [("filename", name)])
        .map_err(|_| "Invalid attachment URL")?;
    let res = http
        .raw_client()
        .post(url)
        .header(auth.name, auth.value)
        .body(bytes)
        .send()
        .await
        .map_err(|_| "Could not upload attachment")?;
    if !res.status().is_success() {
        return Err("Attachment rejected");
    }
    res.json().await.map_err(|_| "Invalid upload response")
}
async fn recording_audio(
    app: &VesperAppRuntime,
    id: String,
    data: Option<Vec<u8>>,
) -> Result<Vec<u8>> {
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return Err("Invalid recording");
    }
    let http = app.http();
    let auth = api_auth_header(http.auth().ok_or("Sign in first")?.clone());
    let url = format!(
        "{}/api/v1/recordings/{id}/audio",
        http.base_url().trim_end_matches('/')
    );
    let upload = data.is_some();
    let request = match data {
        Some(bytes) => http
            .raw_client()
            .put(url)
            .header("Content-Type", "audio/mp4")
            .body(bytes),
        None => http.raw_client().get(url),
    };
    let mut response = request
        .header(auth.name, auth.value)
        .send()
        .await
        .map_err(|_| "Audio transfer failed")?;
    if !response.status().is_success() {
        return Err("Could not transfer recording audio");
    }
    let mut buffer = vec![];
    if !upload {
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "Audio transfer interrupted")?
        {
            if buffer.len() + chunk.len() > 128 * 1024 * 1024 {
                return Err("Audio exceeds 128 MB");
            }
            buffer.extend_from_slice(&chunk)
        }
    }
    Ok(buffer)
}
#[cfg(any(target_os = "macos", test))]
fn chat_media_path(chat: &str, id: &str, video: bool) -> Option<String> {
    if [chat, id].iter().any(|s| {
        s.is_empty()
            || !s
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    }) {
        return None;
    }
    let kind = if video { "videos" } else { "audio" };
    Some(format!("/api/v1/chats/{chat}/{kind}/{id}/content"))
}

async fn asset_bytes(app: &VesperAppRuntime, id: String, library: bool) -> Result<Vec<u8>> {
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return Err("Invalid asset identifier");
    }
    let http = app.http();
    let base = http.base_url().trim_end_matches('/');
    let url = if library {
        format!("{base}/api/v1/library/{id}/content")
    } else {
        format!("{base}/api/v1/knowledge/assets/{id}")
    };
    download_asset(app, url).await
}

fn image_path(id: &str, key: &str) -> Result<String> {
    let Some(suffix) = key.strip_prefix("a_") else {
        return Err("Invalid image reference");
    };
    if id.is_empty()
        || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        || !(1..=40).contains(&suffix.len())
        || !suffix
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        return Err("Invalid image reference");
    }
    Ok(format!("/api/v1/designs/{id}/assets/{key}"))
}

async fn artwork(app: &VesperAppRuntime, id: String, keys: Vec<String>) -> Result<Artwork> {
    if keys.len() > 128 {
        return Err("Too many embedded images");
    }
    let mut result = Artwork::new();
    let mut budget = MAX_ASSET as usize;
    for key in keys {
        let path = image_path(&id, &key)?;
        let url = format!("{}{}", app.http().base_url().trim_end_matches('/'), path);
        let bytes = download_asset(app, url).await?;
        budget = budget
            .checked_sub(bytes.len())
            .ok_or("Document images exceed 64 MB")?;
        let reader = image::ImageReader::new(std::io::Cursor::new(&bytes))
            .with_guessed_format()
            .map_err(|_| "Unreadable image")?;
        let jpeg = match reader.format() {
            Some(image::ImageFormat::Jpeg) => true,
            Some(image::ImageFormat::Png) => false,
            _ => return Err("Only JPEG and PNG images are supported"),
        };
        let (width, height) = reader.into_dimensions().map_err(|_| "Unreadable image")?;
        if width.saturating_mul(height) > 24_000_000 {
            return Err("Image dimensions too large");
        }
        result.insert(
            key,
            Raster {
                bytes: std::sync::Arc::new(bytes),
                jpeg,
                width,
                height,
            },
        );
    }
    Ok(result)
}
pub(super) async fn download_asset(app: &VesperAppRuntime, url: String) -> Result<Vec<u8>> {
    let http = app.http();
    let auth = api_auth_header(http.auth().ok_or("Sign in first")?.clone());
    let mut res = http
        .raw_client()
        .get(url)
        .header(auth.name, auth.value)
        .send()
        .await
        .map_err(|_| "Cannot load attachment")?;
    if !res.status().is_success() {
        return Err("Attachment unavailable");
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = res.chunk().await.map_err(|_| "Download interrupted")? {
        if bytes.len() + chunk.len() > MAX_ASSET as usize {
            return Err("Attachment exceeds 64 MB");
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn chat_media_paths_never_follow_transcript_urls() {
        assert_eq!(
            chat_media_path("a", "b", true).unwrap(),
            "/api/v1/chats/a/videos/b/content"
        );
        assert!(chat_media_path("a", "../b", false).is_none());
        assert!(chat_media_path("https://invalid", "b", false).is_none());
    }
    #[test]
    fn artwork_keys_are_confined_to_the_canvas() {
        assert_eq!(
            image_path("c-1", "a_1_f").unwrap(),
            "/api/v1/designs/c-1/assets/a_1_f"
        );
        assert!(image_path("../x", "a_1").is_err());
        for k in ["", "x", "a_", "a_%2F", "a_../", "https://example.org"] {
            assert!(image_path("c", k).is_err())
        }
    }
    #[test]
    fn only_server_origins_can_receive_sign_in_requests() {
        assert_eq!(
            origin("http://127.0.0.1:8765/").unwrap(),
            "http://127.0.0.1:8765"
        );
        assert_eq!(
            origin("https://example.org/").unwrap(),
            "https://example.org"
        );
        for value in [
            "http://example.org",
            "https://user@example.org",
            "https://example.org/path",
            "file:///a",
            "https://example.org?code=123",
        ] {
            assert!(origin(value).is_err());
        }
    }
    #[test]
    fn an_accepted_message_reports_the_persona_it_was_routed_to() {
        let sent = json!({"body":"@Judy can you take a look?"});
        let reply = json!({
            "chat": {"id":"c","persona":{"id":"iris","name":"Iris"},"speaker":{"id":"judy","name":"Judy"}},
            "message": {"id":"m","role":"user","body_md":"@Judy can you take a look?"},
        });
        let posted = Posted::parse(reply.to_string().as_bytes(), &sent);
        assert_eq!(posted.speaker, Some(json!({"id":"judy","name":"Judy"})));
        assert_eq!(posted.receipt.map(|m| m.id).as_deref(), Some("m"));
        // An older server, a nameless speaker or an unreadable body leave the
        // speaker to the next chat refresh.
        for body in [
            json!({"chat":{"id":"c"}}).to_string(),
            json!({"chat":{"speaker":{"id":"x","name":" "}}}).to_string(),
            "not json".to_owned(),
        ] {
            assert_eq!(Posted::parse(body.as_bytes(), &sent).speaker, None);
        }
    }
}
