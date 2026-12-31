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

#[derive(Default)]
pub(super) struct OpenWorkspaces(Vec<WeakEntity<Workspace>>);
impl Global for OpenWorkspaces {}
impl Workspace {
    pub(super) fn open_workspace_count(cx: &App) -> usize {
        cx.try_global::<OpenWorkspaces>()
            .map(|w| w.0.iter().filter(|e| e.upgrade().is_some()).count())
            .unwrap_or(1)
    }
    pub(super) fn register_workspace(cx: &mut Context<Self>) {
        let workspace = cx.weak_entity();
        let registry = cx.default_global::<OpenWorkspaces>();
        registry.0.retain(|w| w.upgrade().is_some());
        registry.0.push(workspace);
    }
    pub(super) fn safe_to_quit(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.recording_safe_to_close(cx) || !self.flush_desktop(cx) {
            return false;
        }
        let current = cx.entity_id();
        let windows = cx.global::<OpenWorkspaces>().0.clone();
        for other in windows.into_iter().filter_map(|w| w.upgrade()) {
            if other.entity_id() != current
                && !other.update(cx, |s, cx| {
                    s.recording_safe_to_close(cx) && s.flush_desktop(cx)
                })
            {
                self.desktop.warning = Some(
                    "Another window has unsaved work. Check Recorder and save your changes before quitting.",
                );
                cx.activate(true);
                cx.notify();
                return false;
            }
        }
        true
    }
}
struct Host {
    control: Option<ChildStdin>,
    windows: Vec<Sender<Value>>,
    last: Option<Value>,
    pending: Vec<Value>,
    preferences: Option<Value>,
}
impl Global for Host {}

pub fn name() -> &'static str {
    if cfg!(target_os = "linux") || managed() {
        "Vesper"
    } else {
        "Vesper GPUI"
    }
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
    #[cfg(target_os = "macos")]
    let mut login = login_launch();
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
        preferences: None,
    });
    cx.on_app_quit(|cx| {
        // Close stdin even if other windows still hold event receivers.
        cx.global_mut::<Host>().control.take();
        async {}
    })
    .detach();
    cx.spawn(async move |cx| {
        while let Ok(event) = events.recv().await {
            #[cfg(target_os = "macos")]
            let hide = event.get("preferences").is_some_and(|prefs| {
                std::mem::take(&mut login)
                    && prefs["tray"]["enabled"] == true
                    && prefs["login"]["openAtLogin"] == true
                    && prefs["login"]["startHidden"] == true
            });
            cx.update(|cx| {
                #[cfg(target_os = "macos")]
                if hide {
                    cx.hide()
                }
                let host = cx.global_mut::<Host>();
                host.windows.retain(|w| !w.is_closed());
                if matches!(
                    event["action"].as_str(),
                    Some("refresh-settings" | "app-notice" | "vm-inventory")
                ) || event.get("profileEvent").is_some()
                    || event.get("migrateEvent").is_some()
                {
                    for window in &host.windows {
                        let _ = window.try_send(event.clone());
                    }
                } else if event.get("open").is_some() || event.get("action").is_some() {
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
                    if let Some(preferences) = event.get("preferences") {
                        host.preferences = Some(serde_json::json!({"preferences":preferences}));
                    } else if event.get("sandbox_prep").is_none() {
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
    if raw == "vesper://tasks/new" || raw == "vesper://wisps/new" {
        return Some(serde_json::json!({"open":"/tasks/new"}));
    }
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
#[cfg(all(test, feature = "snapshots"))]
pub(in crate::shell) struct MachineCommands(pub std::cell::RefCell<Vec<String>>);
#[cfg(all(test, feature = "snapshots"))]
impl Global for MachineCommands {}

pub(in crate::shell) fn machine_request(command: &str, cx: &mut Context<Workspace>) -> bool {
    #[cfg(all(test, feature = "snapshots"))]
    if let Some(record) = cx.try_global::<MachineCommands>() {
        record.0.borrow_mut().push(command.to_owned());
        return true;
    }
    request_close(command, cx)
}

pub(in crate::shell) fn settings_request(request: Value, cx: &mut App) -> bool {
    request_close(&request.to_string(), cx)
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
        cx.observe_window_appearance(w, |ws, w, cx| {
            if ws.desktop.preferences["appearance"]["mode"]
                .as_str()
                .unwrap_or("system")
                == "system"
            {
                ws.apply_palette(w, cx);
                cx.notify();
            }
        })
        .detach();
        let workspace = cx.weak_entity();
        w.on_window_should_close(cx, move |_, cx| {
            if workspace
                .update(cx, |s, cx| {
                    s.recording_safe_to_close(cx) && s.flush_desktop(cx)
                })
                .is_ok_and(|safe| !safe)
            {
                return false;
            }
            if Workspace::open_workspace_count(cx) > 1 {
                return true;
            }
            !request_close("last-window", cx)
        });
        let (tx, rx) = async_channel::unbounded();
        let host = cx.global_mut::<Host>();
        if let Some(event) = &host.last {
            let _ = tx.try_send(event.clone());
        }
        if let Some(event) = &host.preferences {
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
                    if let Some(prefs) = event.get("preferences") {
                        ws.apply_preferences(prefs.clone(), w, cx);
                        #[cfg(target_os="macos")]
                        dock_download(prefs,&ws.desktop.sandbox_prep);
                        ws.open_pending_links(w,cx);
                        if let Some(error) = event["preferenceError"].as_str() {
                            ws.preference_error(error.to_owned());
                        }
                    } else if let Some(profile_event) = event.get("profileEvent") {
                        ws.handle_profile_event(profile_event, w, cx);
                    } else if let Some(migrate_event) = event.get("migrateEvent") {
                        ws.handle_migrate_event(migrate_event, cx);
                    } else if let Some(_prep) = event.get("sandbox_prep") {
                        #[cfg(target_os = "macos")]
                        {
                            if ws.desktop.sandbox_prep!=*_prep {
                                ws.desktop.sandbox_prep = _prep.clone();
                                dock_download(&ws.desktop.preferences,_prep);
                            }
                        }
                    } else if let Some(action) = event["action"].as_str() {
                        if matches!(action,"activate"|"toggle"|"files"|"screenshot"){cx.set_activation_policy(ActivationPolicy::Regular)}
                        match action {
                            #[cfg(target_os="macos")]
                            "app-notice"=>ws.notice_reply(&event),
                            "vm-inventory" => ws.desktop.local_machines = event,
                            "files"=>{
                                if let Ok(paths)=serde_json::from_value::<Vec<std::path::PathBuf>>(event["paths"].clone()){
                                    ws.desktop.pending_files.extend(paths);
                                    ws.open_pending_links(w,cx);
                                }
                            }
                            "menu-only"=>{cx.hide();cx.set_activation_policy(ActivationPolicy::Accessory);}
                            "quit" if ws.safe_to_quit(cx) => cx.quit(),
                            "restart-app" if ws.safe_to_quit(cx) => cx.restart(),
                            "refresh-settings" if ws.route() == Some(Route::Settings) => ws.refresh_hub(w,cx),
                            "hide" => cx.hide(),
                            "toggle" if w.is_window_active() => cx.hide(),
                            "toggle" | "activate" => { cx.activate(true); w.activate_window(); }
                            "screenshot" => {
                                if let Some(path) = event["file"].as_str() {
                                    ws.desktop.pending_shots.push(path.into());
                                    ws.open_pending_links(w,cx);
                                }
                            }
                            _ => {}
                        }
                    } else if let Some(path) = event["open"].as_str() {
                        if internal(path) && (event["external"] != true || ws.desktop.preferences["deepLinks"]["enabled"] != false) {
                            if event["external"]==true && ws.desktop.preferences.is_null() {
                                ws.desktop.external_links.push(path.to_owned());
                            }else { ws.desktop.links.push(path.to_owned()); }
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
                    } else if event["clientOnly"] == true {
                        ws.desktop.embedded = false;
                        ws.desktop.host_status = None;
                        ws.desktop.host_error = false;
                        ws.account.showing = true;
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
        if self.desktop.preferences.is_object() {
            let links = std::mem::take(&mut self.desktop.external_links);
            if self.desktop.preferences["deepLinks"]["enabled"] == true {
                self.desktop.links.extend(links);
            }
            let files = std::mem::take(&mut self.desktop.pending_files);
            let shots = std::mem::take(&mut self.desktop.pending_shots);
            let files = if self.desktop.preferences["files"]["dockDrop"] == true {
                files
            } else {
                vec![]
            };
            if !files.is_empty() || !shots.is_empty() {
                cx.set_activation_policy(ActivationPolicy::Regular);
                cx.activate(true);
                w.activate_window();
                self.review_files(files, shots, w, cx);
            }
        }
        for path in std::mem::take(&mut self.desktop.links) {
            cx.set_activation_policy(ActivationPolicy::Regular);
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
            let location = path.split('#').next().unwrap_or_default();
            let (path, query) = location.split_once('?').unwrap_or((location, ""));
            let mut parts = path.trim_start_matches('/').split('/');
            let mut area = parts.next().unwrap_or("");
            if matches!(area, "apps" | "present") {
                area = parts.next().unwrap_or("");
                if !matches!(area, "designs" | "docs") {
                    continue;
                }
            }
            let id = parts.next().unwrap_or("");
            if !id.is_empty() && !matches!(area, "wiki" | "knowledge") && !hub::valid(id) {
                continue;
            }

            let index = match area {
                "chat" | "chats" if !id.is_empty() => self
                    .pages
                    .iter()
                    .position(|doc| doc.existing.as_deref() == Some(id))
                    .unwrap_or_else(|| {
                        // Loading the tab attaches the same session used for a sidebar chat.
                        let i = Self::new_chat(&mut self.pages, w, cx);
                        self.pages[i].existing = Some(id.into());
                        self.pages[i].page.title = "Restored chat".into();
                        i
                    }),
                "chat" | "chats" => {
                    let params = url::form_urlencoded::parse(query.as_bytes())
                        .into_owned()
                        .collect::<std::collections::HashMap<_, _>>();
                    let persona = if let Some(id) = params.get("persona") {
                        let Some(p) = self
                            .personas
                            .iter()
                            .find(|p| &p.id == id && !self.hidden_personas.contains(id))
                        else {
                            self.desktop.warning =
                                Some("A restored chat requested an unavailable persona.");
                            continue;
                        };
                        Some((p.id.clone(), p.name.clone()))
                    } else {
                        None
                    };
                    let index = Self::new_chat(&mut self.pages, w, cx);
                    self.attach_chat(index, w, cx);
                    self.pages[index].options.temporary =
                        params.get("temporary").is_some_and(|v| v == "1");
                    if let Some((id, name)) = persona {
                        self.pages[index].options.persona = Some(id);
                        self.pages[index].persona = Some(name);
                    }
                    index
                }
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
            if index == SPACES {
                self.remember_space(
                    self.nav.note_slot(self.nav.active()),
                    spaces::Location::overview((!id.is_empty()).then(|| id.to_owned())),
                );
            } else if let Some(r @ (Route::Page(_) | Route::Workflows)) = self.pages[index].route
                && !id.is_empty()
            {
                self.remember_target(r, id.into());
            }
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

/// Match macOS launch services' login-item Apple event, not regular reopens.
#[cfg(target_os = "macos")]
fn login_launch() -> bool {
    objc2_foundation::NSAppleEventManager::sharedAppleEventManager()
        .currentAppleEvent()
        .filter(|event| event.eventID() == u32::from_be_bytes(*b"oapp"))
        .and_then(|event| event.paramDescriptorForKeyword(u32::from_be_bytes(*b"prdt")))
        .is_some_and(|sender| sender.enumCodeValue() == u32::from_be_bytes(*b"lgit"))
}

#[cfg(target_os = "macos")]
fn dock_download(prefs: &Value, prep: &Value) {
    use objc2_app_kit::NSApplication;
    use objc2_foundation::NSString;
    let Some(main) = objc2::MainThreadMarker::new() else {
        return;
    };
    let progress = vesper_client_shell::settings::dock::sh_set_dock_progress(
        prep["stage"].as_str().unwrap_or_default().to_lowercase(),
        prep["downloaded"].as_i64(),
        prep["total"].as_i64(),
    );
    let badge = (prefs["dock"]["progress"] == true && progress >= 0.)
        .then(|| NSString::from_str(&format!("{:.0}%", 100. * progress)));
    NSApplication::sharedApplication(main)
        .dockTile()
        .setBadgeLabel(badge.as_deref());
}

/// File URLs arrive from Launch Services, separately from vesper:// navigation.
/// They can populate a new draft but never send it or post an attachment by themselves.
pub fn open_urls(urls: Vec<String>) -> Vec<Value> {
    let mut files = Vec::new();
    let mut events = Vec::new();
    for raw in urls {
        if let Ok(url) = url::Url::parse(&raw)
            && url.scheme() == "file"
            && url.host().is_none()
            && let Ok(path) = url.to_file_path()
            && path.is_absolute()
        {
            files.push(path);
        } else if let Some(mut link) = deep_link(raw) {
            link["external"] = true.into();
            events.push(link);
        }
    }
    if !files.is_empty() {
        events.push(serde_json::json!({"action":"files","paths":files}));
    }
    events
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    // Run via scripts/check-settings-host.sh with the bundled sibling layout,
    // an isolated directory and a dummy loopback profile.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "Requires a staged VesperHost and disposable settings directory"]
    fn staged_host_round_trip() {
        assert!(managed());
        assert!(std::env::var("VESPER_USER_DATA_DIR").is_ok_and(|v| !v.is_empty()));
        assert_eq!(
            std::env::var("VESPER_DEV_BASE_URL").unwrap(),
            "http://127.0.0.1:1"
        );
        for restart in [false, true] {
            let (tx, rx) = async_channel::unbounded();
            let mut control = launch(tx).unwrap();
            let read = || {
                let start = std::time::Instant::now();
                while start.elapsed().as_secs() < 15 {
                    if let Ok(event) = rx.try_recv() {
                        return event;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                panic!("Timed out waiting for VesperHost")
            };
            let initial = read();
            assert!(initial["cookie"].is_null());
            assert_eq!(
                initial["preferences"]["tabs"]["layout"],
                if restart { "compact" } else { "separate" }
            );
            assert!(connection(&read()).is_some());
            if !restart {
                let change = json!({"patch":{"tabs":{"layout":"compact"},"notifications":{"kinds":{"wiki":false}}}});
                writeln!(control, "{change}").unwrap();
                let event = read();
                assert_eq!(event["preferences"]["tabs"]["layout"], "compact");
                assert_eq!(
                    event["preferences"]["notifications"]["kinds"]["wiki"],
                    false
                );
                assert!(connection(&event).is_none());
            } else {
                assert_eq!(
                    initial["preferences"]["notifications"]["kinds"]["wiki"],
                    false
                );
            }
            writeln!(control, "quit").unwrap();
            assert_eq!(read()["stopped"], true);
        }
    }

    #[test]
    fn finder_files_are_separate_from_navigation() {
        let events = open_urls(vec![
            "file:///tmp/photo%20one.png".into(),
            "file://foreign/share/file".into(),
            "vesper://mission".into(),
            "https://example.org".into(),
        ]);
        assert_eq!(
            events,
            vec![
                json!({"open":"/mission","external":true}),
                json!({"action":"files","paths":["/tmp/photo one.png"]})
            ]
        );
    }

    #[test]
    fn only_validated_deep_links_reach_the_workspace() {
        assert_eq!(
            deep_link("vesper://tasks/new".into()).unwrap()["open"],
            "/tasks/new"
        );
        assert_eq!(
            deep_link("vesper://wisps/new".into()).unwrap()["open"],
            "/tasks/new"
        );
        assert!(deep_link("vesper://tasks/new?persona=other".into()).is_none());
        assert!(deep_link("vesper://wisps/new?persona=other".into()).is_none());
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
