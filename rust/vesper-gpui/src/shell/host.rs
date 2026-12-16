//! One native service host per application, even with multiple windows.
//! The only credentials exchanged are in the anonymous child stdout pipe.
use super::*;
use async_channel::{Receiver, Sender};
use std::{
    io::{BufRead, BufReader, Write},
    process::{ChildStdin, Command, Stdio},
};
use vesper_client_shell::bridge::deep_links::*;
use vesper_transport::{AuthConfig, Profile};

struct Host {
    control: Option<ChildStdin>,
    windows: Vec<Sender<Value>>,
    last: Option<Value>,
    pending: Vec<Value>,
}
impl Global for Host {}

pub fn name() -> &'static str {
    if managed() { "Vesper" } else { "Vesper GPUI" }
}
pub fn managed() -> bool {
    static MANAGED: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        cfg!(target_os = "macos")
            && std::env::current_exe().is_ok_and(|p| p.ends_with("Contents/MacOS/Vesper"))
    });
    *MANAGED
}

fn launch(tx: Sender<Value>) -> std::io::Result<ChildStdin> {
    let mut child = Command::new(std::env::current_exe()?.with_file_name("VesperHost"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let control = child.stdin.take().unwrap();
    let out = child.stdout.take().unwrap();
    std::thread::spawn(move || {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            if let Ok(event) = serde_json::from_str(&line)
                && tx.send_blocking(event).is_err()
            {
                break;
            }
        }
        let _ = child.wait();
        let _ = tx.send_blocking(
            serde_json::json!({"stopped":true,"error":"Mac services stopped. Quit and reopen Vesper."}),
        );
    });
    Ok(control)
}

pub fn start(tx: Sender<Value>, events: Receiver<Value>, cx: &mut App) {
    let control = match launch(tx.clone()) {
        Ok(pipe) => Some(pipe),
        Err(_) => {
            let _ = tx.try_send(
                serde_json::json!({"stopped":true,"error":"Could not start VesperHost. Check your installation."}),
            );
            None
        }
    };
    cx.set_global(Host {
        control,
        windows: vec![],
        last: None,
        pending: vec![],
    });
    cx.on_app_quit(|cx| {
        // Close stdin even if other windows still hold event receivers.
        cx.global_mut::<Host>().control.take();
        async {}
    })
    .detach();
    cx.spawn(async move |cx| {
        while let Ok(event) = events.recv().await {
            cx.update(|cx| {
                let host = cx.global_mut::<Host>();
                host.windows.retain(|w| !w.is_closed());
                if event.get("open").is_some() || event.get("action").is_some() {
                    if let Some(first) = host.windows.first() {
                        let _ = first.try_send(event);
                    } else {
                        host.pending.push(event);
                    }
                } else {
                    let mut event = event;
                    if event["stopped"] == true {
                        host.control.take();
                        if let Some(reason) = host.last.as_ref().and_then(|e| e["error"].as_str()) {
                            event["error"] = reason.into();
                        }
                    }
                    if event.get("sandbox_prep").is_none() {
                        host.last = Some(event.clone());
                    }
                    for window in &host.windows {
                        let _ = window.try_send(event.clone());
                    }
                }
            });
        }
    })
    .detach();
}

pub fn deep_link(raw: String) -> Option<Value> {
    let ShBrDeepLinkResult::Ok { target } = sh_br_deep_link_parse(raw) else {
        return None;
    };
    let path = match target {
        ShBrDeepLinkTarget::Navigate { path } => path,
        ShBrDeepLinkTarget::Capture => "/capture".into(),
    };
    Some(serde_json::json!({"open":path}))
}

fn connection(event: &Value) -> Option<Profile> {
    let url = crate::live::origin(event["url"].as_str()?).ok()?;
    let auth = if let Some(token) = event["cookie"].as_str().filter(|s| !s.is_empty()) {
        AuthConfig::Cookie {
            cookie_name: "vesper_session".into(),
            token: token.into(),
        }
    } else {
        AuthConfig::Bearer {
            token: event["bearer"].as_str().filter(|s| !s.is_empty())?.into(),
        }
    };
    Some(Profile {
        url,
        auth,
        tls_pin: event["pin"].as_str().map(str::to_string),
        ..Default::default()
    })
}

pub(super) fn request_close(command: &str, cx: &mut App) -> bool {
    managed()
        && cx
            .global_mut::<Host>()
            .control
            .as_mut()
            .is_some_and(|pipe| writeln!(pipe, "{command}").is_ok())
}
pub(super) fn restart(cx: &mut Context<Workspace>) {
    send("restart", cx);
}
pub(in crate::shell) fn send(command: &'static str, cx: &mut Context<Workspace>) {
    if let Some(pipe) = cx.global_mut::<Host>().control.as_mut() {
        let _ = writeln!(pipe, "{command}");
    }
}

impl Workspace {
    pub fn attach_host(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        w.on_window_should_close(cx, |_, cx| {
            if cx.windows().len() > 1 {
                return true;
            }
            !request_close("last-window", cx)
        });
        let (tx, rx) = async_channel::unbounded();
        let host = cx.global_mut::<Host>();
        if let Some(event) = &host.last {
            let _ = tx.try_send(event.clone());
        }
        for event in host.pending.drain(..) {
            let _ = tx.try_send(event);
        }
        host.windows.push(tx.clone());
        cx.observe_window_activation(w, move |_, w, cx| {
            if w.is_window_active() {
                let windows = &mut cx.global_mut::<Host>().windows;
                if let Some(i) = windows.iter().position(|sender| sender.same_channel(&tx)) {
                    windows.swap(0, i);
                }
            }
        })
        .detach();
        self.desktop.host_status = Some("Starting Vesper…".into());
        cx.spawn_in(w, async move |this, cx| {
            while let Ok(event) = rx.recv().await {
                if this.update_in(cx, |ws, w, cx| {
                    if let Some(_prep) = event.get("sandbox_prep") {
                        #[cfg(target_os = "macos")]
                        {
                            ws.desktop.sandbox_prep = _prep.clone();
                        }
                    } else if let Some(action) = event["action"].as_str() {
                        match action {
                            "quit" => cx.quit(),
                            "hide" => cx.hide(),
                            "toggle" if w.is_window_active() => cx.hide(),
                            "toggle" | "activate" => { cx.activate(true); w.activate_window(); }
                            "screenshot" if ws.client.is_some() => {
                                if let Some(path) = event["file"].as_str() {
                                    ws.open_chat(w,cx);
                                    ws.pages[ws.nav.current()].add_files(vec![path.into()]);
                                    cx.activate(true);
                                    w.activate_window();
                                }
                            }
                            _ => {}
                        }
                    } else if let Some(path) = event["open"].as_str() {
                        if internal(path) {
                            ws.desktop.links.push(path.to_owned());
                            ws.open_pending_links(w, cx);
                        }
                    } else if let Some(profile) = connection(&event) {
                        if ws.desktop.login.is_none() && ws.desktop.slot == 0 {
                            ws.desktop.legacy = Some(serde_json::json!({"active":event["active"], "paths":event["paths"],"compact":event["compact"]}));
                        }
                        ws.desktop.embedded = event["local"].as_bool().unwrap_or(false);
                        ws.desktop.host_status = None;
                        ws.desktop.host_error = false;
                        ws.begin(profile, false, w, cx);
                    } else {
                        ws.desktop.host_error = event["status"].is_null() && event["stopped"] != true;
                        ws.desktop.host_status = Some(event["status"].as_str().or_else(||event["error"].as_str()).unwrap_or("Invalid Mac profile").to_string());
                    }
                    cx.notify();
                }).is_err() { break; }
            }
        }).detach();
    }

    pub(super) fn open_pending_links(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.client.is_none() {
            return;
        }
        for path in std::mem::take(&mut self.desktop.links) {
            cx.activate(true);
            w.activate_window();
            if path == "/capture" {
                self.navigate_to(NOTE, true, w, cx);
                self.quick_capture(w, cx);
            } else {
                self.hub_open(&path, w, cx);
            }
        }
    }

    // Import only on the first successful sign-in without an encrypted snapshot.
    // Legacy URLs never get to launch an external application.
    pub(super) fn import_tabs(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(data) = self.desktop.legacy.take() else {
            return;
        };
        self.compact = data["compact"].as_bool().unwrap_or(self.compact);
        let Some(paths) = data["paths"].as_array() else {
            return;
        };
        let mut active = 0;
        let mut count = 0;
        for (i, path) in paths.iter().take(100).enumerate() {
            let Some(path) = path.as_str().filter(|p| internal(p)) else {
                continue;
            };
            let mut parts = path.trim_start_matches('/').split(['/', '#', '?']);
            let area = parts.next().unwrap_or("");
            let id = parts.next().unwrap_or("");
            let index = match area {
                "chat" | "chats" => self
                    .pages
                    .iter()
                    .position(|doc| doc.existing.as_deref() == Some(id))
                    .unwrap_or(0),
                "wiki" | "knowledge" => NOTE,
                "spaces" => SPACES,
                _ => {
                    let route = match area {
                        "home" | "" => Route::Home,
                        "library" => Route::Library,
                        "mission" | "inbox" => Route::Mission,
                        "settings" => Route::Settings,
                        "prs" => Route::Reviews,
                        "workflows" => Route::Workflows,
                        "war-room" => Route::War,
                        _ => match hub::Destination::parse(area) {
                            Some(p) => Route::Page(p),
                            None => continue,
                        },
                    };
                    self.route_index(route, w, cx)
                }
            };
            if count == 0 {
                self.nav = Navigation::single(index);
            } else {
                self.nav.open(index);
            }
            if data["active"].as_u64() == Some(i as u64) {
                active = count;
            }
            count += 1;
            if index == NOTE && !id.is_empty() {
                self.switch_note_tab(w, cx);
                self.open_note(id.into(), w, cx);
            }
        }
        self.nav.select(active);
    }
}
fn internal(path: &str) -> bool {
    path.starts_with('/')
        && !path.starts_with("//")
        && !path.contains('\\')
        && !path.chars().any(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn only_validated_deep_links_reach_the_workspace() {
        assert_eq!(
            deep_link("vesper://mission".into()).unwrap()["open"],
            "/mission"
        );
        assert!(deep_link("vesper://chat/../../etc".into()).is_none());
        assert!(deep_link("https://example.org".into()).is_none());
        assert!(!internal("//example.org"));
    }
    #[test]
    fn native_connections_preserve_auth_kind_and_pin() {
        let mut event = json!({"url":"https://example.org","bearer":"fixture","pin":"abc"});
        let p = connection(&event).unwrap();
        assert_eq!(p.tls_pin.as_deref(), Some("abc"));
        assert!(matches!(p.auth, AuthConfig::Bearer { .. }));
        event["url"] = json!("http://example.org");
        assert!(connection(&event).is_none());
        let p = connection(&json!({"url":"http://localhost:8080","cookie":"fixture"})).unwrap();
        assert!(matches!(p.auth, AuthConfig::Cookie { .. }));
    }
}
