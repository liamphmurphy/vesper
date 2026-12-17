//! Per-version Custom App capabilities. No grant comes from a script message.
use super::*;
use crate::live::{Client, app_proxy::Command};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::{io::Read, path::PathBuf};
use vesper_client_shell::bridge::custom_app_os as os;

#[derive(Default)]
pub(super) struct State {
    sockets: HashMap<String, async_channel::Sender<Command>>,
    asking: bool,
    video: u64,
    relay: Option<Relay>,
}
struct Relay(Client, String);
impl Drop for Relay {
    fn drop(&mut self) {
        let _ = self.0.request(Method::DELETE, self.1.clone(), None);
    }
}

fn authorization(
    permissions: &Value,
    cap: &str,
    summary: String,
) -> Result<Option<(&'static str, String)>, &'static str> {
    match permissions[cap].as_str() {
        Some("allowed") => Ok(None),
        Some("requires_approval") => Ok(Some(("Allow once", summary))),
        _ => Err("Capability denied"),
    }
}
fn capability(m: &Message) -> Option<(&'static str, String)> {
    use Message::*;
    Some(match m {
        OsNotify { title, .. } => ("os.notifications", format!("Show notification “{title}”")),
        OsClipboardRead { .. } => ("os.clipboard", "Read text from your clipboard".into()),
        OsClipboardWrite { .. } => ("os.clipboard", "Replace your clipboard text".into()),
        OsFilePick { .. } => ("os.file_picker", "Read the files you select".into()),
        Image { url, .. } => ("app.http:outbound", format!("Load image from {url}")),
        WsOpen { url, .. } => ("app.ws:outbound", format!("Connect to {url}")),
        _ => return None,
    })
}

fn encode_files(paths: Vec<PathBuf>, exts: Vec<String>) -> Result<Value, &'static str> {
    if paths.len() > 5 {
        return Err("Choose up to five files");
    }
    let mut total = 0;
    let mut files = vec![];
    for path in paths {
        let ext = path
            .extension()
            .and_then(|v| v.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !exts.is_empty() && !exts.contains(&ext) {
            return Err("Choose files with the requested extensions");
        }
        if !path.is_file() {
            return Err("Choose regular files");
        }
        let mut bytes = vec![];
        std::fs::File::open(&path)
            .and_then(|f| f.take(2 * 1024 * 1024 + 1).read_to_end(&mut bytes))
            .map_err(|_| "Cannot read selected file")?;
        if bytes.len() > 2 * 1024 * 1024 {
            return Err("Each file must be 2 MB or smaller");
        }
        total += bytes.len();
        if total > 5 * 1024 * 1024 {
            return Err("Choose up to 5 MB in total");
        }
        let mime = match ext.as_str() {
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "webp" => "image/webp",
            "txt" => "text/plain",
            "md" => "text/markdown",
            "json" => "application/json",
            "csv" => "text/csv",
            "pdf" => "application/pdf",
            _ => "application/octet-stream",
        };
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let raw = os::sh_br_custom_app_os_encode_picked_file(name, bytes, mime.into());
        files.push(serde_json::from_str::<Value>(&raw).map_err(|_| "Cannot encode file")?);
    }
    Ok(json!({"canceled":files.is_empty(),"files":files}))
}
impl Runtime {
    fn deny(&self, m: &Message, err: &str) {
        use Message::*;
        match m {
            OsNotify { id, .. }
            | OsClipboardRead { id }
            | OsClipboardWrite { id, .. }
            | OsFilePick { id, .. }
            | Image { id, .. } => self.reply(id, Err(err)),
            WsOpen { conn_id, .. } => {
                self.signal(
                    json!({"type":"vesper:ws","connId":conn_id,"event":"error","message":err}),
                );
                self.signal(json!({"type":"vesper:ws","connId":conn_id,"event":"close","code":1008,"reason":err,"wasClean":false}));
            }
            _ => {}
        }
    }
    fn eval_player(&self, spec: Value) {
        let script = format!("window.__vesperHost?.playVideo({spec})");
        // SAFETY: trusted main frame, validated URLs, JSON data arguments only.
        unsafe {
            self.web
                .evaluateJavaScript_completionHandler(&NSString::from_str(&script), None)
        }
    }
    fn image(&self, id: String, bytes: Vec<u8>) {
        let Ok(format) = image::guess_format(&bytes) else {
            return self.reply(&id, Err("Unsupported image"));
        };
        let payload = json!({"type":"vesper:response","id":id,"ok":true,"data":{"mime":format.to_mime_type(),"bytes":STANDARD.encode(bytes)}});
        let script = format!(
            "(()=>{{const m={payload};m.data.bytes=Uint8Array.from(atob(m.data.bytes),c=>c.charCodeAt(0)).buffer;window.__vesperHost?.postToFrame(m)}})()"
        );
        // SAFETY: deliver an ArrayBuffer through the trusted parent, never app code.
        unsafe {
            self.web
                .evaluateJavaScript_completionHandler(&NSString::from_str(&script), None)
        }
    }
}
impl Workspace {
    pub(in crate::shell) fn notice_reply(&self, event: &Value) {
        if let Some(rt) = self.current_app(field(event, "token")) {
            rt.reply(
                field(event, "id"),
                if event["accepted"] == true {
                    Ok(json!({"delivered":true}))
                } else {
                    Err("Notifications unavailable")
                },
            );
        }
    }
    pub(super) fn native_app(&mut self, token: String, msg: Message, w: &mut Window, cx: &mut Cx) {
        let Some(rt) = self.current_app(&token) else {
            return;
        };
        let prompt = match &msg {
            Message::AskDock { prompt } => {
                bridge::sh_br_ca_sanitize_ask_dock_prompt(prompt.clone())
                    .map(|p| ("Open a chat draft", p))
            }
            Message::OpenUrl { url } => Some(("Open external link", url.clone())),
            _ => {
                if let Some((cap, summary)) = capability(&msg) {
                    match authorization(&rt.permissions, cap, summary) {
                        Ok(prompt) => prompt,
                        Err(error) => return rt.deny(&msg, error),
                    }
                } else {
                    None
                }
            }
        };
        if let Some((button, detail)) = prompt {
            if rt.native.asking {
                return rt.deny(&msg, "Another request is awaiting review");
            }
            let answer = w.prompt(
                PromptLevel::Warning,
                &format!("Request from {}", rt.slug),
                Some(&detail),
                &["Cancel", button],
                cx,
            );
            self.hub.custom.as_mut().unwrap().native.asking = true;
            cx.spawn_in(w, async move |this, cx| {
                let allow = matches!(answer.await, Ok(1));
                let _ = this.update_in(cx, |s, w, cx| {
                    let Some(rt) = s.current_app(&token) else {
                        return;
                    };
                    if !allow {
                        rt.deny(&msg, "Permission declined")
                    }
                    s.hub.custom.as_mut().unwrap().native.asking = false;
                    if allow {
                        s.perform_native(token, msg, true, w, cx)
                    }
                });
            })
            .detach();
        } else {
            self.perform_native(token, msg, false, w, cx)
        }
    }
    fn perform_native(
        &mut self,
        token: String,
        msg: Message,
        approved: bool,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(rt) = self.current_app(&token) else {
            return;
        };
        let slug = rt.slug.clone();
        let Some(client) = self.client.clone() else {
            return;
        };
        use Message::*;
        match msg {
            OsClipboardRead { id } => {
                if !w.is_window_active() {
                    return rt.reply(&id, Err("Activate Vesper to use the clipboard"));
                }
                let text = cx
                    .read_from_clipboard()
                    .and_then(|c| c.text())
                    .unwrap_or_default();
                if text.len() > os::MAX_CLIPBOARD_BYTES {
                    return rt.reply(&id, Err("Clipboard exceeds 1 MB"));
                }
                rt.reply(&id, Ok(json!({"text":text})))
            }
            OsClipboardWrite { id, text } => {
                if !w.is_window_active() || text.len() > os::MAX_CLIPBOARD_BYTES {
                    return rt.reply(&id, Err("Clipboard unavailable or too large"));
                }
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                rt.reply(&id, Ok(json!({"ok":true})))
            }
            OsNotify {
                id,
                title,
                subtitle,
                body,
                silent,
            } => {
                let request = json!({"slug":slug,"token":token,"id":id,"title":title,"subtitle":subtitle,"body":body,"silent":silent});
                if !host::request_close(&format!("app-notice {request}"), cx) {
                    rt.reply(&id, Err("Notifications require the packaged app"))
                }
            }
            OsFilePick {
                id,
                multiple,
                extensions,
                ..
            } => {
                let paths = cx.prompt_for_paths(PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple,
                    prompt: Some(format!("Share with {slug}").into()),
                });
                cx.spawn_in(w, async move |this, cx| {
                    let result = match paths.await {
                        Ok(Ok(Some(paths))) => {
                            cx.background_executor()
                                .spawn(async move { encode_files(paths, extensions) })
                                .await
                        }
                        Ok(Ok(None)) => encode_files(vec![], vec![]),
                        _ => Err("Cannot open file picker"),
                    };
                    let _ = this.update_in(cx, |s, _, _| {
                        if let Some(rt) = s.current_app(&token) {
                            rt.reply(&id, result)
                        }
                    });
                })
                .detach();
            }
            Image { id, url } => {
                let rx = client.proxy_image(slug, url, approved);
                cx.spawn_in(w, async move |this, cx| {
                    let result = rx.recv().await.unwrap_or(Err("Image unavailable"));
                    let _ = this.update_in(cx, |s, _, _| {
                        if let Some(rt) = s.current_app(&token) {
                            match result {
                                Ok(bytes) => rt.image(id, bytes),
                                Err(e) => rt.reply(&id, Err(e)),
                            }
                        }
                    });
                })
                .detach();
            }
            WsOpen {
                conn_id,
                url,
                protocols,
            } => {
                if rt.native.sockets.len() >= 8 || rt.native.sockets.contains_key(&conn_id) {
                    return rt.deny(
                        &WsOpen {
                            conn_id,
                            url,
                            protocols,
                        },
                        "Duplicate connection or eight sockets already open",
                    );
                }
                let (tx, rx) = client.proxy_socket(slug, url, protocols, approved);
                self.hub
                    .custom
                    .as_mut()
                    .unwrap()
                    .native
                    .sockets
                    .insert(conn_id.clone(), tx);
                cx.spawn_in(w, async move |this, cx| {
                    while let Ok(mut event) = rx.recv().await {
                        event["type"] = json!("vesper:ws");
                        event["connId"] = json!(conn_id);
                        if !this
                            .update_in(cx, |s, _, _| {
                                s.current_app(&token).is_some_and(|rt| {
                                    rt.signal(event);
                                    true
                                })
                            })
                            .unwrap_or(false)
                        {
                            return;
                        }
                    }
                    let _ = this.update_in(cx, |s, _, _| {
                        if s.current_app(&token).is_some() {
                            s.hub
                                .custom
                                .as_mut()
                                .unwrap()
                                .native
                                .sockets
                                .remove(&conn_id);
                        }
                    });
                })
                .detach();
            }
            WsSend { conn_id, data } => {
                if let Some(tx) = rt.native.sockets.get(&conn_id)
                    && tx.try_send(Command::Text(data)).is_err()
                {
                    rt.signal(json!({"type":"vesper:ws","connId":conn_id,"event":"error","message":"Socket buffer full"}))
                }
            }
            WsClose {
                conn_id,
                code,
                reason,
            } => {
                if let Some(tx) = rt.native.sockets.get(&conn_id) {
                    let _ = tx.try_send(Command::Close(
                        code.unwrap_or(1000),
                        reason.unwrap_or_default(),
                    ));
                }
            }
            AskDock { prompt } if approved => {
                if let Some(text) = bridge::sh_br_ca_sanitize_ask_dock_prompt(prompt) {
                    self.open_chat(w, cx);
                    self.pages[self.nav.current()]
                        .editor
                        .update(cx, |e, cx| e.set_value(text, w, cx));
                }
            }
            OpenUrl { url } if approved => cx.open_url(&url),
            PlayerClosed | PlayVideo { .. } => self.app_video(token, msg, w, cx),
            _ => {}
        }
    }
}

impl Workspace {
    fn app_video(&mut self, token: String, msg: Message, w: &mut Window, cx: &mut Cx) {
        let Some(rt) = self.hub.custom.as_mut() else {
            return;
        };
        let slug = rt.slug.clone();
        rt.native.video += 1;
        let version = rt.native.video;
        rt.native.relay = None;
        let Message::PlayVideo {
            url,
            title,
            theater,
            side_panel,
            external_url,
        } = msg
        else {
            return;
        };
        let external =
            bridge::sh_br_ca_parse_safe_url(external_url, vec!["https".into(), "http".into()]);
        let spec = move |provider: &str, embed: String, link: String, fallback: String| {
            let mut value = json!({"provider":provider,"embedUrl":embed,"title":title.unwrap_or(fallback),"externalUrl":external.unwrap_or(link),"sidePanel":side_panel,"externalLabel":"Open video"});
            if let Some(t) = theater {
                value["theater"] = json!(t)
            }
            value
        };
        let root = format!("/api/v1/custom-apps/{slug}");
        let (method, path, kind, provider) =
            if let Some(id) = bridge::sh_br_ca_hls_relay_stream_id(Some(url.clone())) {
                (Method::GET, format!("{root}/hls/{id}"), "hls", "hls")
            } else if let Some(id) = bridge::sh_br_ca_local_media_id(Some(url.clone())) {
                (
                    Method::POST,
                    format!("{root}/media/{id}/relay"),
                    "media-relays",
                    "local",
                )
            } else {
                if let Some(embed) = bridge::sh_br_ca_resolve_video_embed(url, "localhost".into()) {
                    let provider = match embed.provider {
                        bridge::ShBrVideoProvider::Youtube => "youtube",
                        bridge::ShBrVideoProvider::Twitch => "twitch",
                        _ => return,
                    };
                    rt.eval_player(spec(
                        provider,
                        embed.embed_url,
                        embed.external_url,
                        embed.title_fallback,
                    ))
                } else {
                    self.hub.notice = Some("Unsupported video source.".into());
                    cx.notify()
                }
                return;
            };
        let Some(client) = self.client.clone() else {
            return;
        };
        let result = client.request(method, path, None);
        cx.spawn_in(w, async move |this, cx| {
            let data = result
                .recv()
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default();
            let id = field(&data, "id");
            let relay = valid(id).then(|| Relay(client, format!("{root}/{kind}/{id}")));
            let src = vesper_client_workbenches::custom_app_runtime::wb_custom_app_select_relay_url(
                string(&data, "lan_url"),
                string(&data, "loopback_url"),
            );
            let _ = this.update_in(cx, move |s, _, cx| {
                let Some(rt) = s
                    .current_app(&token)
                    .filter(|rt| rt.native.video == version)
                else {
                    return;
                };
                if relay.is_none()
                    || bridge::sh_br_ca_parse_safe_url(
                        Some(src.clone()),
                        vec!["http".into(), "https".into()],
                    )
                    .is_none()
                {
                    s.hub.notice = Some("Cannot start video playback.".into());
                    cx.notify();
                    return;
                }
                rt.eval_player(spec(provider, src, String::new(), "Video".into()));
                s.hub.custom.as_mut().unwrap().native.relay = relay;
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clipboard_permissions_are_checked_again_after_revocation() {
        let message = Message::OsClipboardRead {
            id: "sample".into(),
        };
        let (key, detail) = capability(&message).unwrap();
        let decide = |caps: &Value| authorization(caps, key, detail.clone());
        assert!(decide(&json!({})).is_err());
        assert!(
            decide(&json!({"os.clipboard":"requires_approval"}))
                .unwrap()
                .is_some()
        );
        assert!(
            decide(&json!({"os.clipboard":"allowed"}))
                .unwrap()
                .is_none()
        );
        assert!(decide(&json!({"os.clipboard":"denied"})).is_err());
    }
    #[test]
    fn file_picker_cancellation_limits_and_file_names() {
        assert_eq!(
            encode_files(vec![], vec![]).unwrap(),
            json!({"canceled":true,"files":[]})
        );
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("example.txt");
        std::fs::write(&file, b"example").unwrap();
        let value = encode_files(vec![file.clone()], vec!["txt".into()]).unwrap();
        assert_eq!(value["files"][0]["name"], "example.txt");
        assert_eq!(value["files"][0]["text"], "example");
        assert!(encode_files(vec![file.clone()], vec!["png".into()]).is_err());
        assert!(encode_files(vec![file.clone(); 6], vec![]).is_err());
        std::fs::write(&file, vec![0; 2 * 1024 * 1024 + 1]).unwrap();
        assert!(encode_files(vec![file], vec![]).is_err());
    }
}
