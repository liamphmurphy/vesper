//! One authenticated transport per workspace, isolated queues per chat.
#[cfg(target_os = "macos")]
pub mod app_proxy;
mod attachment;
pub use attachment::Attachment;
pub mod console;
pub mod media;
mod network;
pub(crate) mod terminal;
use async_channel::{Receiver, Sender};
pub use network::{EXPIRED, Login, login, origin};
use network::{Work, request};
use serde_json::{Value, json};
use std::{path::PathBuf, time::Duration};
use tokio::{sync::watch, time::timeout};
use vesper_app_core::{
    ChatMessageItem, ChatSummary, RuntimeConnectionState, VesperAppRuntime,
    api::{parse_chat_message, parse_chat_summary},
};
use vesper_transport::{Method, Profile, SseEvent, VesperHttpClient};

#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Choices {
    #[serde(skip)]
    pub expected_tail: Option<Vec<(String, String)>>,
    pub space: Option<String>,
    pub persona: Option<String>,
    pub model: Option<String>,
    pub harness: Option<String>,
    pub effort: Option<String>,
    pub repo: Option<String>,
    pub files: Vec<Attachment>,
    pub research: bool,
    pub context_refs: Vec<Value>,
    pub voice: bool,
    pub temporary: bool,
    /// Switches the chat's Plan mode with this message (Execute plan turns it
    /// off as it sends); `None` leaves the chat's mode as it is.
    pub plan: Option<bool>,
    /// The host approval mode a new chat starts with, picked on its draft;
    /// set before the message is posted so its first turn runs in it.
    pub approval: Option<String>,
}

impl Choices {
    // Strict allowlist. Never serialize a draft or attachment for preparation.
    pub(crate) fn preparation(&self, space: Option<String>) -> Value {
        Self {
            space,
            persona: self.persona.clone(),
            harness: self.harness.clone(),
            model: self.model.clone(),
            effort: self.effort.clone(),
            temporary: self.temporary,
            ..Default::default()
        }
        .options(true)
    }

    fn options(&self, create: bool) -> Value {
        let mut data = json!({});
        for (name, value) in [
            ("harness", &self.harness),
            ("model", &self.model),
            ("effort", &self.effort),
        ] {
            if let Some(value) = value
                && !(create && value == "default")
            {
                data[name] = json!(value);
            }
        }
        if create {
            for (name, value) in [
                ("space_id", &self.space),
                ("persona_id", &self.persona),
                ("repo_url", &self.repo),
            ] {
                if let Some(value) = value {
                    data[name] = json!(value);
                }
            }
            if self.temporary {
                data["temporary"] = json!(true);
            }
        }
        data
    }
}

/// Local delivery state. Receipts only live for the lifetime of this submission.
pub struct Delivery {
    pub id: String,
    pub uploaded: Vec<String>,
    pub cancel: Receiver<()>,
}

pub enum Intent {
    Send {
        text: String,
        options: Box<Choices>,
        edit: bool,
        delivery: Option<Delivery>,
    },
    Decide {
        id: String,
        approve: bool,
    },
    Refresh,
    Check(String),
}

#[derive(Clone, PartialEq, Eq)]
pub struct Proposal {
    pub proposer: Option<String>,
    pub id: String,
    pub name: String,
    pub detail: String,
}

#[derive(Default)]
pub struct Transcript {
    pub items: Vec<ChatMessageItem>,
    pub meta: Vec<Value>,
    pub more: bool,
    pub active_run: Option<String>,
}
impl Transcript {
    pub fn parse(data: &Value) -> Result<Self> {
        let rows = data["messages"].as_array().ok_or("Missing message list")?;
        let items = rows
            .iter()
            .map(|v| parse_chat_message(v).ok_or("Invalid message"))
            .collect::<Result<_>>()?;
        Ok(Self {
            items,
            meta: rows.clone(),
            active_run: None,
            more: data["has_more"].as_bool().unwrap_or_default(),
        })
    }
}

pub enum Update {
    Receipt(String, bool),
    Connection(bool),
    Invalidated,
    /// Side-channel chat context changed while a turn is running (e.g. an
    /// aside finished, follow-ups or canvases changed). Refetches context
    /// without interrupting the active stream.
    ContextChanged,
    Opened(ChatSummary),
    Title(String),
    Uploading {
        index: usize,
        bytes: usize,
        total: usize,
    },
    Uploaded(String),
    Posting,
    Rejected,
    /// The persona answering the message just accepted (the chat's
    /// `speaker`), sent ahead of [`Update::Accepted`].
    Speaker(Value),
    Accepted(String, bool, Option<vesper_app_core::ChatMessageItem>),
    Text(vesper_client_store::chat_stream::stream_store::CsDeltaInput),
    GateProgress(
        String,
        Box<vesper_client_store::turn_activity::TaPrGateLiveState>,
    ),
    Settled(Transcript, Option<Proposal>),
    Failed(&'static str),
}

type Result<T> = std::result::Result<T, &'static str>;
struct Conversation {
    prepare: watch::Receiver<Option<Value>>,
    existing: Option<String>,
    commands: Receiver<Intent>,
    events: Sender<Update>,
}
pub enum Change {
    Online(bool),
    Expired,
    Hub,
    Cards(Vec<&'static str>),
    Knowledge,
}
#[derive(Clone)]
pub struct Client(Sender<Work>);
#[derive(Clone)]
pub struct Raster {
    pub bytes: std::sync::Arc<Vec<u8>>,
    pub jpeg: bool,
    pub width: u32,
    pub height: u32,
}
pub type Artwork = std::collections::HashMap<String, Raster>;
#[cfg(all(test, feature = "snapshots"))]
pub(crate) fn space_fixture(cx: &mut gpui::App) -> (Client, Receiver<Receiver<Intent>>) {
    space_fixture_with(cx, |path| match path {
        "/api/v1/chat-spaces/work" => json!({"id":"work","name":"Work"}),
        "/api/v1/chat-spaces/home" => json!({"id":"home","name":"Home"}),
        _ => {
            json!({"chats":[],"items":[],"branches":[],"tasks":[],"proposals":[],"result-pins":[]})
        }
    })
}

#[cfg(all(test, feature = "snapshots"))]
pub(crate) fn space_fixture_with(
    cx: &mut gpui::App,
    mut get: impl FnMut(&str) -> Value + 'static,
) -> (Client, Receiver<Receiver<Intent>>) {
    let (tx, rx) = async_channel::unbounded();
    let (opened, drafts) = async_channel::unbounded();
    cx.spawn(async move |_| {
        while let Ok(work) = rx.recv().await {
            match work {
                Work::Request(Method::GET, path, _, reply) => {
                    reply.try_send(Ok(get(&path))).unwrap();
                }
                Work::Open(chat) => {
                    let _ = chat.events.try_send(Update::Connection(true));
                    let _ = opened.try_send(chat.commands);
                }
                _ => panic!("Unexpected space request"),
            }
        }
    })
    .detach();
    (Client(tx), drafts)
}

#[cfg(all(test, feature = "snapshots"))]
pub(crate) fn review_fixture(
    cx: &mut gpui::App,
    data: Value,
) -> (Client, Receiver<(String, Value)>) {
    review_fixture_with(cx, move |_| data.clone())
}

#[cfg(all(test, feature = "snapshots"))]
pub(crate) fn review_fixture_with(
    cx: &mut gpui::App,
    get: impl FnMut(&str) -> Value + 'static,
) -> (Client, Receiver<(String, Value)>) {
    review_fixture_with_image_size(cx, 20, 20, get)
}

#[cfg(all(test, feature = "snapshots"))]
pub(crate) fn review_fixture_with_image_size(
    cx: &mut gpui::App,
    width: u32,
    height: u32,
    mut get: impl FnMut(&str) -> Value + 'static,
) -> (Client, Receiver<(String, Value)>) {
    let (tx, rx) = async_channel::unbounded();
    let (post, requests) = async_channel::unbounded();
    cx.spawn(async move |_| {
        while let Ok(work) = rx.recv().await {
            match work {
                Work::Request(Method::GET, path, _, reply) => {
                    reply.try_send(Ok(get(&path))).unwrap()
                }
                Work::Request(Method::PUT, path, Some(body), reply)
                    if path.ends_with("/result-pins") =>
                {
                    post.try_send((path, body.clone())).unwrap();
                    reply
                        .try_send(Ok(serde_json::json!({"result-pins":[body]})))
                        .unwrap();
                }
                Work::Request(Method::POST, path, body, reply) => {
                    post.try_send((path, body.unwrap_or_default())).unwrap();
                    reply.try_send(Ok(Value::Null)).unwrap();
                }
                // Other saves answer with what `get` has for the path.
                Work::Request(Method::PUT, path, body, reply) => {
                    let saved = get(&path);
                    post.try_send((path, body.unwrap_or_default())).unwrap();
                    reply.try_send(Ok(saved)).unwrap();
                }
                Work::Preview(path, media::PreviewKind::Image, reply) => {
                    let mut pixels = resvg::tiny_skia::Pixmap::new(width, height).unwrap();
                    // Simulate distinct artwork for distinct preview URLs.
                    let tint = path.bytes().fold(0u8, u8::wrapping_add);
                    pixels.fill(resvg::tiny_skia::Color::from_rgba8(tint, 0, 0, 255));
                    let png = pixels.encode_png().unwrap();
                    reply.try_send(Ok(media::Preview::Png(png))).unwrap();
                }
                _ => panic!("Unexpected review request"),
            }
        }
    })
    .detach();
    (Client(tx), requests)
}

/// Like [`review_fixture_with_image_size`], but each image is a scene (a
/// tinted backdrop with a figure whose head sits in the top third) at the
/// size `size` picks for its path, so captures show where a crop lands.
#[cfg(all(test, feature = "snapshots"))]
pub(crate) fn review_fixture_scenes(
    cx: &mut gpui::App,
    size: impl Fn(&str) -> (u32, u32) + 'static,
    mut get: impl FnMut(&str) -> Value + 'static,
) -> Client {
    use resvg::tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Rect, Transform};
    let (tx, rx) = async_channel::unbounded();
    cx.spawn(async move |_| {
        while let Ok(work) = rx.recv().await {
            match work {
                Work::Request(Method::GET, path, _, reply) => {
                    reply.try_send(Ok(get(&path))).unwrap()
                }
                Work::Request(_, _, _, reply) => reply.try_send(Ok(Value::Null)).unwrap(),
                Work::Preview(path, media::PreviewKind::Image, reply) => {
                    let (w, h) = size(&path);
                    let tint = path.bytes().fold(0u8, u8::wrapping_add);
                    let mut pixels = Pixmap::new(w, h).unwrap();
                    pixels.fill(Color::from_rgba8(40 + tint / 3, 50, 90 + tint / 4, 255));
                    let mut paint = Paint::default();
                    paint.set_color_rgba8(20, 22, 30, 255);
                    let (fw, fh) = (w as f32, h as f32);
                    let body = Rect::from_xywh(fw * 0.3, fh * 0.42, fw * 0.4, fh * 0.6).unwrap();
                    pixels.fill_rect(body, &paint, Transform::identity(), None);
                    paint.set_color_rgba8(226, 184, 160, 255);
                    let head =
                        PathBuilder::from_circle(fw * 0.5, fh * 0.3, fw.min(fh) * 0.13).unwrap();
                    pixels.fill_path(
                        &head,
                        &paint,
                        FillRule::Winding,
                        Transform::identity(),
                        None,
                    );
                    reply
                        .try_send(Ok(media::Preview::Png(pixels.encode_png().unwrap())))
                        .unwrap();
                }
                _ => panic!("Unexpected review request"),
            }
        }
    })
    .detach();
    Client(tx)
}

#[cfg(all(test, feature = "snapshots"))]
pub(crate) fn settings_fixture(
    cx: &mut gpui::App,
    mut handle: impl FnMut(Method, &str, Value) -> Value + 'static,
) -> Client {
    let (tx, rx) = async_channel::unbounded();
    cx.spawn(async move |_| {
        while let Ok(work) = rx.recv().await {
            let Work::Request(method, path, body, reply) = work else {
                panic!("Unexpected Settings request");
            };
            reply
                .try_send(Ok(handle(method, &path, body.unwrap_or_default())))
                .unwrap();
        }
    })
    .detach();
    Client(tx)
}

#[cfg(all(test, feature = "snapshots"))]
pub(crate) fn documents_fixture(
    cx: &mut gpui::App,
    mut handle: impl FnMut(Method, &str, Value) -> Value + 'static,
    bytes: impl FnMut(&str) -> Vec<u8> + 'static,
) -> Client {
    documents_fixture_result(cx, move |m, path, body| Ok(handle(m, path, body)), bytes)
}

#[cfg(all(test, feature = "snapshots"))]
pub(crate) fn documents_fixture_result(
    cx: &mut gpui::App,
    handle: impl FnMut(Method, &str, Value) -> Result<Value> + 'static,
    mut bytes: impl FnMut(&str) -> Vec<u8> + 'static,
) -> Client {
    use std::{cell::RefCell, rc::Rc};

    let handle = Rc::new(RefCell::new(handle));
    let (tx, rx) = async_channel::unbounded();
    cx.spawn(async move |cx| {
        while let Ok(work) = rx.recv().await {
            match work {
                Work::Request(method, path, body, reply) => {
                    let out = (handle.borrow_mut())(method, &path, body.unwrap_or_default());
                    let _ = reply.try_send(out);
                }
                Work::AttachmentBytes(id, reply)
                | Work::AssetBytes(id, reply)
                | Work::LibraryBytes(id, reply) => {
                    let _ = reply.try_send(Ok(bytes(&id)));
                }
                Work::WorkflowImageBytes {
                    image_id, reply, ..
                } => {
                    let data = bytes(&image_id);
                    let data = if data.is_empty() {
                        resvg::tiny_skia::Pixmap::new(40, 60)
                            .unwrap()
                            .encode_png()
                            .unwrap()
                    } else {
                        data
                    };
                    let _ = reply.try_send(Ok(data));
                }
                Work::Artwork(_, _, reply) => {
                    let _ = reply.try_send(Ok(Artwork::new()));
                }
                Work::Preview(_, _, reply) => {
                    let png = resvg::tiny_skia::Pixmap::new(20, 20)
                        .unwrap()
                        .encode_png()
                        .unwrap();
                    let _ = reply.try_send(Ok(media::Preview::Png(png)));
                }
                Work::Open(conv) => {
                    let handle = handle.clone();
                    let chat_id = conv.existing.unwrap_or_else(|| "chat-new".into());
                    let commands = conv.commands;
                    let events = conv.events;
                    cx.spawn(async move |_| {
                        while let Ok(intent) = commands.recv().await {
                            if let Intent::Send { text, options, .. } = intent {
                                let payload = json!({
                                    "body": text,
                                    "context_refs": options.context_refs,
                                    "persona_id": options.persona,
                                });
                                let path = format!("/api/v1/chats/{chat_id}/messages");
                                let _ = (handle.borrow_mut())(Method::POST, &path, payload);
                                let _ = events.try_send(Update::Accepted(text, false, None));
                            }
                        }
                    })
                    .detach();
                }
                Work::Watch(_) => {}
                _ => panic!("Unexpected documents_fixture work item"),
            }
        }
    })
    .detach();
    Client(tx)
}

impl Client {
    pub fn start(profile: Profile, demo: bool) -> (Self, Receiver<Result<network::Directory>>) {
        network::client(profile, demo)
    }
    pub fn request(
        &self,
        method: Method,
        path: String,
        body: Option<Value>,
    ) -> Receiver<Result<Value>> {
        let (tx, rx) = async_channel::bounded(1);
        let _ = self.0.try_send(Work::Request(method, path, body, tx));
        rx
    }
    pub fn changes(&self) -> Receiver<Change> {
        let (tx, rx) = async_channel::bounded(12);
        let _ = self.0.try_send(Work::Watch(tx));
        rx
    }
    pub fn preview(&self, path: String) -> Receiver<Result<media::Preview>> {
        let (tx, rx) = async_channel::bounded(1);
        let _ = self
            .0
            .try_send(Work::Preview(path, media::PreviewKind::Image, tx));
        rx
    }
    pub fn source_image(&self, url: String) -> Receiver<Result<media::Preview>> {
        let (tx, rx) = async_channel::bounded(1);
        let _ = self.0.try_send(Work::Preview(
            "/api/v1/link-previews/source-image".into(),
            media::PreviewKind::Source(url),
            tx,
        ));
        rx
    }
    pub fn html_preview(&self, path: String) -> Receiver<Result<media::Preview>> {
        let (tx, rx) = async_channel::bounded(1);
        let _ = self
            .0
            .try_send(Work::Preview(path, media::PreviewKind::Html, tx));
        rx
    }
    pub fn recording_audio(&self, id: String, data: Option<Vec<u8>>) -> Receiver<Result<Vec<u8>>> {
        let (tx, rx) = async_channel::bounded(1);
        let _ = self.0.try_send(Work::Recording(id, data, tx));
        rx
    }
    pub fn profile_photo(&self, file: PathBuf) -> Receiver<Result<Value>> {
        let (tx, rx) = async_channel::bounded(1);
        let _ = self.0.try_send(Work::ProfilePhoto(file, tx));
        rx
    }
    pub fn library_export(&self, name: String, bytes: Vec<u8>) -> Receiver<Result<Value>> {
        let (tx, rx) = async_channel::bounded(1);
        let _ = self.0.try_send(Work::Export(name, bytes, tx));
        rx
    }
    #[cfg(target_os = "macos")]
    pub fn speech(&self, chat: String, id: String) -> Receiver<Result<Vec<u8>>> {
        let (tx, rx) = async_channel::bounded(1);
        let _ = self.0.try_send(Work::Speech(chat, id, tx));
        rx
    }
    pub fn document_upload(&self, path: String, file: PathBuf) -> Receiver<Result<Value>> {
        let (tx, rx) = async_channel::bounded(1);
        let _ = self.0.try_send(Work::DocumentUpload(path, file, tx));
        rx
    }
    pub fn mockup(
        &self,
        id: String,
        version: String,
        source: Option<String>,
    ) -> Receiver<Result<Value>> {
        let (tx, rx) = async_channel::bounded(1);
        let _ = self.0.try_send(Work::Mockup(id, version, source, tx));
        rx
    }
    pub fn project_upload(&self, file: PathBuf, kind: &'static str) -> Receiver<Result<Value>> {
        let (tx, rx) = async_channel::bounded(1);
        let _ = self.0.try_send(Work::LibraryUpload(file, Some(kind), tx));
        rx
    }
    pub fn library_upload(&self, file: PathBuf) -> Receiver<Result<Value>> {
        let (tx, rx) = async_channel::bounded(1);
        let _ = self.0.try_send(Work::LibraryUpload(file, None, tx));
        rx
    }
    #[cfg(target_os = "macos")]
    pub fn chat_media(&self, chat: String, id: String, video: bool) -> Receiver<Result<Vec<u8>>> {
        let (tx, rx) = async_channel::bounded(1);
        let _ = self.0.try_send(Work::ChatMedia {
            chat,
            id,
            video,
            reply: tx,
        });
        rx
    }
    pub fn attachment_bytes(&self, id: String) -> Receiver<Result<Vec<u8>>> {
        let (tx, rx) = async_channel::bounded(1);
        let _ = self.0.try_send(Work::AttachmentBytes(id, tx));
        rx
    }
    pub fn workflow_image_bytes(
        &self,
        run_id: String,
        image_id: String,
    ) -> Receiver<Result<Vec<u8>>> {
        let (tx, rx) = async_channel::bounded(1);
        let _ = self.0.try_send(Work::WorkflowImageBytes {
            run_id,
            image_id,
            reply: tx,
        });
        rx
    }
    pub fn library_bytes(&self, id: String) -> Receiver<Result<Vec<u8>>> {
        let (tx, rx) = async_channel::bounded(1);
        let _ = self.0.try_send(Work::LibraryBytes(id, tx));
        rx
    }
    pub fn asset_upload(&self, file: PathBuf) -> Receiver<Result<Value>> {
        let (tx, rx) = async_channel::bounded(1);
        let _ = self.0.try_send(Work::AssetUpload(file, tx));
        rx
    }
    pub fn artwork(&self, id: String, assets: Vec<String>) -> Receiver<Result<Artwork>> {
        let (tx, rx) = async_channel::bounded(1);
        let _ = self.0.try_send(Work::Artwork(id, assets, tx));
        rx
    }
    pub fn asset_bytes(&self, id: String) -> Receiver<Result<Vec<u8>>> {
        let (tx, rx) = async_channel::bounded(1);
        let _ = self.0.try_send(Work::AssetBytes(id, tx));
        rx
    }
    pub fn source(&self, id: String, file: PathBuf) -> Receiver<Result<String>> {
        let (tx, rx) = async_channel::bounded(1);
        let _ = self.0.try_send(Work::Source(id, file, tx));
        rx
    }
    pub fn reconnect(&self) -> bool {
        self.0.try_send(Work::Reconnect).is_ok()
    }
    pub fn conversation(
        &self,
        existing: Option<String>,
        prepare: watch::Receiver<Option<Value>>,
    ) -> (Sender<Intent>, Receiver<Update>) {
        let (tx, commands) = async_channel::bounded(1);
        let (events, rx) = async_channel::bounded(32);
        let _ = self.0.try_send(Work::Open(Conversation {
            existing,
            prepare,
            commands,
            events,
        }));
        (tx, rx)
    }
}

/// Grace window before surfacing a transient SSE disconnect as offline.
/// Covers the transport's 500 ms initial reconnect backoff plus remote RTT so
/// brief Tailscale/proxy drops do not flash "Connecting…" or partial-reply
/// recovery chrome.
pub(super) const DISCONNECT_GRACE: Duration = Duration::from_millis(2_000);

async fn prepare_chat(app: &VesperAppRuntime, selection: Value) -> Option<(Value, String)> {
    // Coalesce rapid picker changes before consuming a hidden reservation.
    if selection.get("chat_id").is_none() {
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    let response = timeout(
        Duration::from_secs(5),
        request(app, Method::POST, "/api/v1/chats/prepare", Some(&selection)),
    )
    .await
    .ok()?
    .ok()?;
    Some((selection, response["chat_id"].as_str()?.to_owned()))
}

fn matching_reservation(reservation: Option<(Value, String)>, command: &Intent) -> Option<String> {
    let (selection, id) = reservation?;
    let Intent::Send {
        options,
        edit: false,
        ..
    } = command
    else {
        return None;
    };
    (options.files.is_empty()
        && options.context_refs.is_empty()
        && options.options(true) == selection)
        .then_some(id)
}

async fn conversation(
    app: &VesperAppRuntime,
    mut id: Option<String>,
    mut prepare: watch::Receiver<Option<Value>>,
    commands: Receiver<Intent>,
    events: &Sender<Update>,
) -> Result<()> {
    let mut status = app.subscribe_chat();
    let mut hints = app.subscribe_sse();
    let mut active = None;
    if let Some(chat) = id.as_deref() {
        match restore(app, chat, events).await {
            Ok(stream) => active = stream,
            Err(e) => {
                events.send(Update::Failed(e)).await.ok();
            }
        }
    }
    let mut online = false;
    // Poll alongside input. A fast Send never waits on this optional request.
    let mut reservation = None;
    let mut request_preparation = if active.is_none() {
        prepare
            .borrow_and_update()
            .clone()
            .map(|selection| Box::pin(prepare_chat(app, selection)))
    } else {
        None
    };
    let mut follow_selection = id.is_none();
    let mut connected_once = false;
    // Coalesce hints, but don't let a stream of events from unrelated chats
    // restart the timer indefinitely.
    let mut refresh_at = None;
    let mut offline_at: Option<tokio::time::Instant> = None;
    loop {
        status.borrow_and_update();
        let connected = app.chat().snapshot().connection == RuntimeConnectionState::Connected;
        if connected {
            offline_at = None;
            if !online {
                if connected_once && id.is_some() {
                    refresh_at = Some(tokio::time::Instant::now() + Duration::from_millis(250));
                }
                connected_once = true;
                online = true;
                if events.send(Update::Connection(true)).await.is_err() {
                    break;
                }
            }
        } else if online {
            offline_at.get_or_insert_with(|| tokio::time::Instant::now() + DISCONNECT_GRACE);
        }
        // Only observation can be preempted. Never drop an in-flight upload,
        // message POST or receipt check when another intent arrives.
        let observing = active.is_some();
        let command = if let (Some(chat), Some(stream)) = (id.as_deref(), active.take()) {
            offline_at = None;
            match observe_until_command(
                app,
                chat,
                stream,
                events,
                &commands,
                &mut online,
                &mut hints,
            )
            .await
            {
                Ok(Some(next)) => next,
                Ok(None) => continue,
                Err(_) if events.is_closed() || commands.is_closed() => break,
                Err(error) => {
                    events.send(Update::Failed(error)).await.ok();
                    hints = app.subscribe_sse();
                    continue;
                }
            }
        } else {
            tokio::select! {
                _ = events.closed() => break,
                _ = tokio::time::sleep_until(offline_at.unwrap_or_else(tokio::time::Instant::now)), if offline_at.is_some() => {
                    offline_at = None;
                    if online && app.chat().snapshot().connection != RuntimeConnectionState::Connected {
                        online = false;
                        if events.send(Update::Connection(false)).await.is_err() {
                            break;
                        }
                    }
                    continue;
                }
                changed = prepare.changed(), if follow_selection && id.is_none() => {
                    if changed.is_err() {
                        follow_selection = false;
                    } else {
                        // Drop both an in-flight request and any prior reservation.
                        reservation = None;
                        request_preparation = prepare.borrow_and_update().clone()
                            .map(|selection| Box::pin(prepare_chat(app, selection)));
                    }
                    continue;
                }
                result = async { request_preparation.as_mut().expect("guarded").await },
                    if request_preparation.is_some() && online => {
                    request_preparation = None;
                    if id.is_none() {
                        reservation = result;
                    }
                    continue;
                }
                change = hints.recv(), if id.is_some() => {
                    let stale = match change {
                        Ok(SseEvent::Server(e)) => id
                            .as_deref()
                            .is_some_and(|chat| is_chat_context_event(chat, &e)),
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => true,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                        _ => false,
                    };
                    if stale && refresh_at.is_none(){
                        refresh_at=Some(tokio::time::Instant::now()+Duration::from_millis(250));
                    }
                    continue;
                }
                _ = tokio::time::sleep_until(refresh_at.unwrap_or_else(tokio::time::Instant::now)), if refresh_at.is_some() && online => {
                    refresh_at=None;
                    if events.send(Update::Invalidated).await.is_err(){break;}
                    continue;
                }
                change = status.changed() => {if change.is_err(){break;} continue;}
                command = commands.recv() => {let Ok(command)=command else {break;}; command}
            }
        };
        if app.chat().snapshot().connection != RuntimeConnectionState::Connected {
            if observing {
                active = Some(app.subscribe_sse());
            }
            events
                .send(Update::Failed("Disconnected · draft retained"))
                .await
                .ok();
            continue;
        }
        refresh_at = None;
        request_preparation = None;
        let reserved = matching_reservation(reservation.take(), &command);
        // A refresh can race with a post-settlement update to the same row.
        // Keep invalidations that arrive during the transcript request.
        hints = app.subscribe_sse();
        let result = run(app, &mut id, command, events, reserved).await;
        let connected = app.chat().snapshot().connection == RuntimeConnectionState::Connected;
        if connected {
            offline_at = None;
            if !online {
                connected_once = true;
                online = true;
                if events.send(Update::Connection(true)).await.is_err() {
                    break;
                }
            }
        } else if online {
            offline_at.get_or_insert_with(|| tokio::time::Instant::now() + DISCONNECT_GRACE);
        }
        match result {
            Ok(stream) => active = stream,
            Err(error) => {
                events.send(Update::Failed(error)).await.ok();
                // A rejected interrupt must leave the original turn observable.
                if observing && let Some(chat) = id.as_deref() {
                    match restore(app, chat, events).await {
                        Ok(stream) => active = stream,
                        Err(error) => {
                            events.send(Update::Failed(error)).await.ok();
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

type Observation = Option<tokio::sync::broadcast::Receiver<SseEvent>>;
async fn restore(
    app: &VesperAppRuntime,
    chat: &str,
    events: &Sender<Update>,
) -> Result<Observation> {
    let stream = app.subscribe_sse();
    let summary = timeout(Duration::from_secs(12), app.api().get_chat(chat))
        .await
        .ok()
        .and_then(|r| r.ok())
        .flatten()
        .ok_or("Could not load conversation")?;
    let active_run = summary.active_run_id.clone();
    events.send(Update::Opened(summary)).await.ok();
    let mut messages = load_messages(app, chat).await?;
    messages.active_run = active_run.clone();
    let proposal = pending(app, chat).await.unwrap_or_default();
    events.send(Update::Settled(messages, proposal)).await.ok();
    if active_run.is_some() {
        return Ok(Some(stream));
    }
    Ok(None)
}

async fn run(
    app: &VesperAppRuntime,
    id: &mut Option<String>,
    command: Intent,
    events: &Sender<Update>,
    reservation: Option<String>,
) -> Result<Observation> {
    if let Intent::Send {
        options,
        edit: false,
        ..
    } = &command
        && id.is_none()
    {
        let mut payload = options.options(true);
        if let Some(id) = reservation {
            payload["prepared_chat_id"] = json!(id);
        }
        let val = request(app, Method::POST, "/api/v1/chats", Some(&payload)).await?;
        let chat = parse_chat_summary(val.get("chat").unwrap_or(&val).clone())
            .ok_or("Could not identify chat")?;
        if chat.id.is_empty() || chat.space_id != options.space {
            return Err("Unexpected conversation space");
        }
        *id = Some(chat.id.clone());
        events.send(Update::Opened(chat)).await.ok();
    }
    let chat = id.as_deref().ok_or("Missing conversation")?;
    if let Intent::Send {
        options,
        edit: false,
        ..
    } = &command
        && let Some(approval) = &options.approval
    {
        // Failing here fails the send (a retry sets it again): the first
        // turn must not run with more or less leeway than the person chose.
        request(
            app,
            Method::PUT,
            &format!("/api/v1/chats/{chat}/execution"),
            Some(&json!({ "approval_mode": approval })),
        )
        .await
        .map_err(|_| "Couldn't set what the agent may do")?;
    }
    // Subscribe before submitting so a fast first delta isn't lost.
    let stream = app.subscribe_sse();
    match command {
        Intent::Check(id) => {
            let receipt = request(
                app,
                Method::GET,
                &format!("/api/v1/chats/{chat}/messages?delivery_id={id}"),
                None,
            )
            .await?;
            let delivered = receipt["delivered"]
                .as_bool()
                .ok_or("Delivery could not be verified")?;
            events.send(Update::Receipt(id, delivered)).await.ok();
            return restore(app, chat, events).await;
        }
        Intent::Refresh => return restore(app, chat, events).await,
        Intent::Send {
            text,
            options,
            edit,
            delivery,
        } => {
            let endpoint = if edit { "edit-last" } else { "messages" };
            let mut data = options.options(false);
            data["body"] = json!(text);
            if edit && let Some(tail) = &options.expected_tail {
                data["expected_tail"] = json!(tail);
            }
            if edit && data["effort"] == "default" {
                data.as_object_mut().unwrap().remove("effort");
            }
            if !edit && options.voice {
                data["voice"] = json!(true);
            }
            if !edit && !options.context_refs.is_empty() {
                data["context_refs"] = json!(options.context_refs);
            }
            if !edit && options.research {
                data["research"] = json!(true);
            }
            if !edit && let Some(plan) = options.plan {
                data["plan"] = json!(plan);
            }
            if edit && !options.files.is_empty() {
                return Err("Remove attachments before editing");
            }
            if !options.files.is_empty() {
                let mut ids = delivery
                    .as_ref()
                    .map(|d| d.uploaded.clone())
                    .unwrap_or_default();
                for (index, file) in options.files.into_iter().enumerate().skip(ids.len()) {
                    events
                        .send(Update::Uploading {
                            index,
                            bytes: 0,
                            total: 0,
                        })
                        .await
                        .ok();
                    let upload = timeout(
                        Duration::from_secs(60),
                        network::chat_upload(app, file, index, events),
                    );
                    let result = if let Some(d) = &delivery {
                        tokio::select! {
                            biased;
                            _ = d.cancel.recv() => return Err("Upload canceled"),
                            result = upload => result,
                        }
                    } else {
                        upload.await
                    };
                    let id = result.map_err(|_| "Upload timed out")??;
                    events.send(Update::Uploaded(id.clone())).await.ok();
                    ids.push(id);
                }
                data["attachment_ids"] = json!(ids);
            }
            if let Some(d) = delivery {
                data["delivery_id"] = json!(d.id);
                if !matches!(d.cancel.try_recv(), Err(async_channel::TryRecvError::Empty)) {
                    return Err("Send canceled");
                }
                events
                    .send(Update::Posting)
                    .await
                    .map_err(|_| "Session closed")?;
            }
            let posted = network::post_message(
                app,
                &format!("/api/v1/chats/{chat}/{endpoint}"),
                &data,
                events,
            )
            .await?;
            if let Some(speaker) = posted.speaker {
                events.send(Update::Speaker(speaker)).await.ok();
            }
            events
                .send(Update::Accepted(text, edit, posted.receipt))
                .await
                .ok();
        }
        Intent::Decide { id, approve } => {
            let decision = if approve { "approve" } else { "decline" };
            request(
                app,
                Method::POST,
                &format!("/api/v1/chats/{chat}/persona-proposals/{id}"),
                Some(&json!({"decision":decision})),
            )
            .await?;
        }
    }
    Ok(Some(stream))
}

async fn observe_until_command(
    app: &VesperAppRuntime,
    chat: &str,
    stream: tokio::sync::broadcast::Receiver<SseEvent>,
    events: &Sender<Update>,
    commands: &Receiver<Intent>,
    online: &mut bool,
    hints: &mut tokio::sync::broadcast::Receiver<SseEvent>,
) -> Result<Option<Intent>> {
    tokio::select! {
        biased;
        _ = events.closed()=>Err("Session closed"),
        next=commands.recv()=>next.map(Some).map_err(|_|"Session closed"),
        result=observe_with_grace(app,chat,stream,events,online,DISCONNECT_GRACE,hints)=>result.map(|_|None),
    }
}

fn is_chat_context_event(
    chat: &str,
    event: &vesper_client_store::sse_monitors::sse::SeServerEvent,
) -> bool {
    event.event_type == "reset"
        || (event.event_type.starts_with("chat.")
            && event.chat_delta.is_none()
            && (event.ids.is_empty() || event.ids.iter().any(|key| key == chat)))
}

fn server_event_update(
    chat: &str,
    event: vesper_client_store::sse_monitors::sse::SeServerEvent,
) -> Option<Update> {
    if let Some(delta) = event.chat_delta.filter(|d| d.chat_id == chat) {
        use vesper_client_store::chat_stream::stream_store::CsDeltaInput;
        Some(Update::Text(CsDeltaInput {
            chat_id: delta.chat_id,
            run_id: delta.run_id,
            turn_id: delta.turn_id,
            seq: delta.seq,
            reset: delta.reset,
            done: delta.done,
            delta: delta.delta,
        }))
    } else if let Some(push) = event.run_event
        && push.chat_id.as_deref() == Some(chat)
        && let Some(gate) = vesper_client_store::turn_activity::fold::pr_gate_progress(&push)
    {
        Some(Update::GateProgress(push.run_id, Box::new(gate)))
    } else {
        None
    }
}

async fn observe_with_grace(
    app: &VesperAppRuntime,
    chat: &str,
    mut stream: tokio::sync::broadcast::Receiver<SseEvent>,
    events: &Sender<Update>,
    online: &mut bool,
    disconnect_grace: Duration,
    hints: &mut tokio::sync::broadcast::Receiver<SseEvent>,
) -> Result<()> {
    // Poll independently. A slow GET (including the final transcript fetch)
    // must never hold up the first word or prevent the SSE queue draining.
    let context_changed = tokio::sync::Notify::new();
    let settlement = wait_for_reply(app, chat, events, hints, &context_changed);
    tokio::pin!(settlement);
    let mut offline_at: Option<tokio::time::Instant> = (*online
        && app.chat().snapshot().connection != RuntimeConnectionState::Connected)
        .then(|| tokio::time::Instant::now() + disconnect_grace);
    let mut refresh_at: Option<tokio::time::Instant> = None;
    loop {
        let update = tokio::select! {
            _ = events.closed() => return Ok(()),
            result = &mut settlement => {
                let (messages, proposal) = result?;
                // Drain any already-buffered SSE frames for this chat before settling so
                // trailing deltas and final gate progress reach the UI in order.
                loop {
                    match stream.try_recv() {
                        Ok(SseEvent::Server(event)) => {
                            if let Some(update) = server_event_update(chat, *event)
                                && events.send(update).await.is_err()
                            {
                                return Ok(());
                            }
                        }
                        Ok(SseEvent::Connected { .. } | SseEvent::Disconnected { .. })
                        | Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => continue,
                        Err(
                            tokio::sync::broadcast::error::TryRecvError::Empty
                            | tokio::sync::broadcast::error::TryRecvError::Closed,
                        ) => break,
                    }
                }
                events.send(Update::Settled(messages, proposal)).await.ok();
                return Ok(());
            }
            () = context_changed.notified() => {
                refresh_at.get_or_insert_with(|| {
                    tokio::time::Instant::now() + Duration::from_millis(250)
                });
                continue;
            }
            _ = tokio::time::sleep_until(refresh_at.unwrap_or_else(tokio::time::Instant::now)), if refresh_at.is_some() => {
                refresh_at = None;
                Update::ContextChanged
            }
            _ = tokio::time::sleep_until(offline_at.unwrap_or_else(tokio::time::Instant::now)), if offline_at.is_some() => {
                offline_at = None;
                if *online {
                    *online = false;
                    Update::Connection(false)
                } else {
                    continue;
                }
            }
            result = stream.recv() => match result {
                Ok(SseEvent::Server(event)) => {
                    offline_at = None;
                    let stale = is_chat_context_event(chat, &event);
                    if let Some(update) = server_event_update(chat, *event) {
                        update
                    } else {
                        if stale {
                            refresh_at.get_or_insert_with(|| {
                                tokio::time::Instant::now() + Duration::from_millis(250)
                            });
                        }
                        continue;
                    }
                }
                Ok(SseEvent::Disconnected { .. }) => {
                    if *online && offline_at.is_none() {
                        offline_at = Some(tokio::time::Instant::now() + disconnect_grace);
                    }
                    continue;
                }
                Ok(SseEvent::Connected { reconnected }) => {
                    offline_at = None;
                    if reconnected {
                        refresh_at.get_or_insert_with(|| {
                            tokio::time::Instant::now() + Duration::from_millis(250)
                        });
                    }
                    if !*online {
                        *online = true;
                        Update::Connection(true)
                    } else {
                        continue;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return Err("Session closed"),
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    refresh_at.get_or_insert_with(|| {
                        tokio::time::Instant::now() + Duration::from_millis(250)
                    });
                    continue;
                }
            },
        };
        if events.send(update).await.is_err() {
            return Ok(());
        }
    }
}

async fn wait_for_reply(
    app: &VesperAppRuntime,
    chat: &str,
    events: &Sender<Update>,
    hints: &mut tokio::sync::broadcast::Receiver<SseEvent>,
    context_changed: &tokio::sync::Notify,
) -> Result<(Transcript, Option<Proposal>)> {
    let mut refresh = tokio::time::interval(Duration::from_millis(650));
    refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut failures = 0;
    let mut last_title = String::new();
    let mut last_revision: Option<i64> = None;
    loop {
        refresh.tick().await;
        match timeout(Duration::from_secs(8), app.api().get_chat(chat)).await {
            Ok(Ok(Some(summary))) => {
                failures = 0;
                if !summary.title.trim().is_empty() && summary.title != last_title {
                    last_title = summary.title.clone();
                    events.send(Update::Title(summary.title)).await.ok();
                }
                if summary.active_run_id.is_none() {
                    // Earlier hints are covered by the snapshot. A later one
                    // (e.g. photos finishing while we load proposals) must
                    // survive the handoff to the idle conversation loop.
                    *hints = hints.resubscribe();
                    let messages = load_messages(app, chat).await?;
                    return Ok((messages, pending(app, chat).await.unwrap_or_default()));
                }
                if let Some(rev) = summary.revision {
                    if last_revision.is_some_and(|prev| prev != rev) {
                        context_changed.notify_one();
                    }
                    last_revision = Some(rev);
                }
            }
            _ => {
                failures += 1;
                if failures >= 6 {
                    return Err("Lost the connection. Refresh to check this turn.");
                }
            }
        }
    }
}

async fn load_messages(app: &VesperAppRuntime, chat: &str) -> Result<Transcript> {
    Transcript::parse(
        &request(
            app,
            Method::GET,
            &format!("/api/v1/chats/{chat}/messages?limit=200"),
            None,
        )
        .await?,
    )
}

async fn pending(app: &VesperAppRuntime, chat: &str) -> Result<Option<Proposal>> {
    let data = request(
        app,
        Method::GET,
        &format!("/api/v1/chats/{chat}/persona-proposals"),
        None,
    )
    .await?;
    Ok(data["proposals"]
        .as_array()
        .ok_or("Missing proposals")?
        .iter()
        .filter(|p| p["state"] == "pending" && p["chat_id"] == chat)
        .find_map(|p| {
            Some(Proposal {
                proposer: p["proposed_by"]["name"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_owned),
                id: p["id"].as_str()?.into(),
                name: p["name"].as_str()?.into(),
                detail: format!(
                    "{} · {}\n{}",
                    p["tone"].as_str().unwrap_or_default(),
                    p["reason"].as_str().unwrap_or_default(),
                    p["custom_instructions"].as_str().unwrap_or_default()
                ),
            })
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fixed_chat_properties_never_override_a_message() {
        let opts = Choices {
            space: Some("s".into()),
            persona: Some("p".into()),
            effort: Some("default".into()),
            temporary: true,
            ..Default::default()
        };
        assert_eq!(
            opts.options(true),
            json!({"space_id":"s","persona_id":"p","temporary":true})
        );
        assert_eq!(opts.options(false), json!({"effort":"default"}));
    }
}

#[cfg(test)]
mod delivery_tests;

// Synthetic model IDs deliberately collide across adapters.
#[cfg(test)]
pub(crate) fn chat_catalog_fixture() -> Value {
    serde_json::from_str(include_str!("../../../protocol/chat-harnesses.json")).unwrap()
}
