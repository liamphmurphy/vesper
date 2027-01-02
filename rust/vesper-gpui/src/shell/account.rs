use super::*;
use crate::live::{self, Login};
use crate::shell::style as hig;
use serde_json::Value;
use vesper_app_core::{ChatSummary, api::parse_chat_summary};
use vesper_transport::{Method, Profile};

pub(super) struct Account {
    pub url: Entity<InputState>,
    pub showing: bool,
    pending: Option<async_channel::Receiver<Login>>,
    pub(super) error: Option<&'static str>,
    pub(super) epoch: u64,
    verify: Option<String>,
    pub demo: bool,
    pub loading: bool,
    pub server: String,
    pub name: String,
    pub photo: Option<std::sync::Arc<Image>>,
    pub photo_path: Option<String>,
    pub needs_setup: bool,
}
impl Account {
    pub fn new(w: &mut Window, cx: &mut Context<Workspace>) -> Self {
        Self {
            url: cx.new(|cx| InputState::new(w, cx).placeholder("https://your-server")),
            showing: false,
            pending: None,
            error: None,
            epoch: 0,
            verify: None,
            demo: false,
            loading: false,
            server: String::new(),
            name: String::new(),
            photo: None,
            photo_path: None,
            needs_setup: false,
        }
    }
}

/// Keeps the sidebar's newest chats in step with the server.
#[derive(Default)]
pub(super) struct Recent {
    // The account epoch of the refresh in flight. A reconnect drops its reply.
    loading: Option<u64>,
    stale: bool,
}

impl Workspace {
    pub(super) fn request(
        &self,
        method: Method,
        path: String,
        body: Option<Value>,
        w: &mut Window,
        cx: &mut Context<Self>,
        callback: impl FnOnce(
            &mut Workspace,
            Result<Value, &'static str>,
            &mut Window,
            &mut Context<Workspace>,
        ) + 'static,
    ) {
        self.request_background(method, path, body, w, cx, move |ws, result, w, cx| {
            callback(ws, result, w, cx);
            cx.notify();
        });
    }

    // Cached reads can finish in a burst when switching tabs. The caller
    // invalidates the view only if the result changed what is displayed.
    pub(super) fn request_background(
        &self,
        method: Method,
        path: String,
        body: Option<Value>,
        w: &mut Window,
        cx: &mut Context<Self>,
        callback: impl FnOnce(
            &mut Workspace,
            Result<Value, &'static str>,
            &mut Window,
            &mut Context<Workspace>,
        ) + 'static,
    ) {
        let epoch = self.account.epoch;
        // Run and push decisions can originate in chat, Mission Control or the inspector.
        // Authenticate the exact pending write before it reaches the transport.
        let approval = (path.starts_with("/api/v1/approvals/") && path.ends_with("/approve"))
            || path == "/api/v1/k8s/runner-deployments/approve"
            || path == "/api/v1/k8s/control-plane-upgrades/approve";
        let authenticate = method == Method::POST
            && ((approval && self.requires_touch("run_approvals"))
                || (path.starts_with("/api/v1/push-requests/")
                    && body.as_ref().is_some_and(|b| {
                        matches!(b["decision"].as_str(), Some("push" | "always"))
                    })
                    && self.requires_touch("push_requests")));
        let client = self.client.clone();
        cx.spawn_in(w, async move |this, cx| {
            let authorized = if authenticate {
                #[cfg(target_os = "macos")]
                {
                    cx.background_executor()
                        .spawn(async { permissions::authenticate_device() })
                        .await
                }
                #[cfg(not(target_os = "macos"))]
                {
                    false
                }
            } else {
                true
            };
            let result = if !authorized {
                Err("Mac authentication was not confirmed.")
            } else if let Some(client) = client {
                if authenticate
                    && !this
                        .read_with(cx, |s, _| s.account.epoch == epoch)
                        .unwrap_or(false)
                {
                    return;
                }
                client
                    .request(method, path, body)
                    .recv()
                    .await
                    .unwrap_or(Err("Session closed"))
            } else {
                Err("Sign in to connect to Vesper")
            };
            let _ = this.update_in(cx, |view, w, cx| {
                if view.account.epoch != epoch {
                    return;
                }
                if result == Err(live::EXPIRED) {
                    view.desktop.expired = true;
                    cx.notify();
                }
                callback(view, result, w, cx);
            });
        })
        .detach();
    }

    fn authorize(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        #[cfg(target_os = "linux")]
        if self.desktop.embedded {
            self.account.error =
                Some("Quit the local workspace before connecting to another server.");
            cx.notify();
            return;
        }
        let base = match live::origin(self.account.url.read(cx).value().as_ref()) {
            Ok(url) => url,
            Err(e) => {
                self.account.error = Some(e);
                cx.notify();
                return;
            }
        };
        let updates = live::login(base);
        self.account.pending = Some(updates.clone());
        self.account.error = None;
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            while let Ok(update) = updates.recv().await {
                let done = this.update_in(cx, |view, w, cx| {
                    if !view
                        .account
                        .pending
                        .as_ref()
                        .is_some_and(|rx| rx.same_channel(&updates))
                    {
                        return true;
                    }
                    cx.notify();
                    match update {
                        Login::Verify(url) => {
                            view.account.verify = Some(url);
                            return false;
                        }
                        Login::Ready(profile) => {
                            if host::managed()
                                && let vesper_transport::AuthConfig::Bearer { token } = &profile.auth
                                && !token.is_empty()
                                && let Ok(parsed) = url::Url::parse(&profile.url)
                            {
                                let name = parsed.host_str().unwrap_or("Vesper Server");
                                let port = parsed.port_or_known_default().unwrap_or(0);
                                let _ = host::settings_request(
                                    serde_json::json!({
                                        "profile": {
                                            "op": "save",
                                            "profile": {
                                                "id": format!("remote-{}", uuid::Uuid::new_v4()),
                                                "name": name,
                                                "kind": "remote_server",
                                                "auth_mode": "bearer",
                                                "url": profile.url,
                                                "port": port,
                                                "updated_at_ms": jiff::Timestamp::now().as_millisecond(),
                                            },
                                            "token": token,
                                            "setActive": true,
                                        }
                                    }),
                                    cx,
                                );
                            }
                            view.begin(profile, false, w, cx);
                        }
                        Login::Failed(error) => view.account.error = Some(error),
                    }
                    view.account.pending = None;
                    view.account.verify = None;
                    true
                });
                if done.unwrap_or(true) {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn account_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let a = &self.account;
        let waiting = a.pending.is_some() || a.loading;
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap_2()
            .p_4()
            .bg(rgb(SURFACE))
            .border_b_1()
            .border_color(rgb(style::LINE))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, w, cx| {
                if e.keystroke.key == "escape" && !this.account.loading {
                    if let Some(rx) = this.account.pending.take() {
                        rx.close();
                    }
                    this.account.showing = false;
                    this.account.verify = None;
                    this.account.error = None;
                    w.focus(&this.focus, cx);
                    cx.notify();
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Connect to Vesper"),
            )
            .child("Enter the server address and approve this device in your browser.")
            .map(|panel| {
                #[cfg(target_os = "linux")]
                if !waiting
                    && (self.desktop.login.is_none() || self.desktop.embedded)
                    && cx.has_global::<linux::Services>()
                    && std::env::current_exe()
                        .is_ok_and(|path| path.with_file_name("vesper").is_file())
                {
                    return panel.child(
                        Button::new("local-workspace")
                            .ghost()
                            .small()
                            .label("Start local workspace")
                            .on_click(cx.listener(|s, _, _, cx| s.start_local(cx))),
                    );
                }
                panel
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Input::new(&a.url)
                            .aria_label("Server URL")
                            .disabled(waiting),
                    )
                    .when(!waiting, |v| {
                        v.child(
                            Button::new("login")
                                .primary()
                                .label("Sign in")
                                .on_click(cx.listener(|this, _, w, cx| this.authorize(w, cx))),
                        )
                    })
                    .when_some(a.verify.clone(), |v, url| {
                        v.child(
                            Button::new("verify")
                                .primary()
                                .label("Open browser")
                                .on_click(move |_, _, cx| cx.open_url(&url)),
                        )
                    })
                    .when(!a.loading, |v| {
                        v.child(
                            Button::new("dismiss-login")
                                .ghost()
                                .small()
                                .label("Cancel")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(rx) = this.account.pending.take() {
                                        rx.close();
                                    }
                                    this.account.showing = false;
                                    this.account.verify = None;
                                    this.account.error = None;
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .when(waiting, |v| {
                v.child(if a.loading {
                    "Loading conversations…"
                } else {
                    "Waiting for approval…"
                })
            })
            .when_some(a.error, |v, error| {
                v.child(div().text_color(rgb(hig::RED)).child(error))
            })
    }

    pub(super) fn switch_server_profile(
        &mut self,
        profile: Profile,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.flush_desktop(cx) {
            self.desktop.warning = Some("Save local drafts before switching servers.");
            cx.notify();
            return;
        }
        self.desktop.login = None;
        self.desktop.embedded = false;
        self.terminal.update(cx, |t, cx| t.service(None, w, cx));
        self.client = None;
        self.begin(profile, false, w, cx);
    }

    pub(super) fn begin(
        &mut self,
        profile: Profile,
        demo: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.account.loading = true;
        self.account.server = profile.url.clone();
        self.account.demo = demo;
        let reconnecting = self.desktop.retry;
        self.desktop.retry = false;
        let (client, recent) = live::Client::start(profile.clone(), demo);
        cx.spawn_in(w, async move |this, cx| {
            let result = recent.recv().await.unwrap_or(Err("Could not connect"));
            let _ = this.update_in(cx, |view, w, cx| {
                cx.notify();
                view.account.loading = false;
                let data = match result {
                    Ok(directory) => directory,
                    Err(error) => {
                        if view.desktop.login.is_some() && !view.account.showing {
                            view.desktop.expired = error == live::EXPIRED;
                            view.desktop.offline = !view.desktop.expired;
                            view.desktop.retry = view.desktop.offline;
                            return;
                        }
                        view.history_failed = true;
                        view.account.error = Some(error);
                        view.account.showing = true;
                        return;
                    }
                };
                let login = crate::desktop::Login {
                    profile,
                    user: data.user,
                };
                let scope = login.identity();
                #[cfg(target_os = "linux")]
                let scope = if view.desktop.embedded {
                    format!("local-workspace\n{}", login.user)
                } else {
                    scope
                };
                if !demo
                    && let Some(previous) = &view.desktop.login
                    && if cfg!(target_os = "linux") && view.desktop.embedded {
                        previous.user != login.user
                    } else {
                        previous.identity() != scope
                    }
                {
                    view.account.error = Some("Sign in to the same account or sign out first.");
                    view.account.showing = true;
                    return;
                }
                let reauth = view.client.is_some();
                if !demo {
                    if !reauth && !view.flush_desktop(cx) {
                        view.account.showing = true;
                        view.account.error = Some("Save local drafts before switching workspaces.");
                        return;
                    }
                    view.desktop.offline = false;
                    view.desktop.expired = false;
                    view.account.error = None;
                    if !cfg!(feature = "snapshots")
                        && view.desktop.store.is_some()
                        && !host::managed()
                        && !(cfg!(target_os = "linux")
                            && (view.desktop.embedded
                                || std::env::var_os("VESPER_USER_DATA_DIR").is_some()))
                        && !reconnecting
                        && view
                            .desktop
                            .login
                            .as_ref()
                            .is_none_or(|l| l.profile != login.profile)
                        && let Err(e) = crate::desktop::remember(&login)
                    {
                        view.desktop.warning = Some(e)
                    }
                    view.desktop.login = Some(login);
                }
                view.history_failed = false;
                view.account.showing = false;
                // Cancel the old account’s pending UI requests. Scratch Home
                // drafts are already saved under their own encrypted scope.
                view.hub = hub::Hub::new(w, cx);
                if !reauth {
                    view.desktop.targets.clear();
                    view.set_locations(Default::default());
                }
                if reauth {
                    view.knowledge.dock_chat.invalidate();
                    view.doc_chat.invalidate();
                } else {
                    view.knowledge.dock_chat = dock_chat::DockChatState::new(w, cx);
                    view.doc_chat = dock_chat::DockChatState::new(w, cx);
                    for doc in view.pages.iter_mut().filter(|d| d.route.is_some()) {
                        doc.editor.update(cx, |s, cx| s.set_value("", w, cx));
                        doc.options = Default::default();
                    }
                }
                view.desktop.intake = None;
                view.account.epoch += 1;
                view.terminal
                    .update(cx, |t, cx| t.service(Some(client.clone()), w, cx));
                view.client = Some(client);
                view.usage = Default::default();
                view.refresh_usage(w, cx);
                view.watch_connection(w, cx);
                view.media = Default::default();
                view.account.photo_path = None;
                view.account.photo = None;
                view.update_chat_profile(&data.profile, w, cx);
                view.spaces = data.spaces;
                view.update_personas(&data.personas, w, cx);
                view.repos = data.repos;
                view.models = data.models;
                view.refresh_features(w, cx);
                if (host::managed() || view.desktop.embedded) && !view.account.demo {
                    view.request(
                        Method::GET,
                        "/api/v1/me".into(),
                        None,
                        w,
                        cx,
                        |s, r, _, cx| {
                            if let Ok(me) = r {
                                s.account.needs_setup = me["onboarded_at"].is_null()
                                    || me["harness_connected"] == false;
                                cx.notify()
                            }
                        },
                    )
                }
                view.offset = if data.chats.len() == 50 { 50 } else { 0 };
                for chat in data.chats.into_iter().rev() {
                    view.register_row(chat, false, w, cx);
                }
                if demo {
                    view.pages[0].page = Page::chat("Live chat");
                    view.pages[0].space_id = view.default_space();
                    view.attach_chat(0, w, cx);
                    #[cfg(feature = "snapshots")]
                    view.check_demo(w, cx);
                } else if reauth {
                    view.replace_sessions(w, cx);
                } else if !view.restore_snapshot(scope, w, cx) {
                    // Leave offline tabs and drafts in the scratch workspace.
                    let home = view.route_index(Route::Home, w, cx);
                    view.nav = Navigation::single(home);
                    view.import_tabs(w, cx);
                    view.focus_document(w, cx);
                }
                if view.desktop.preferences.is_object() {
                    view.apply_preferences(view.desktop.preferences.clone(), w, cx);
                }
                view.desktop.legacy = None;
                view.open_pending_links(w, cx);
                #[cfg(feature = "snapshots")]
                if host::managed()
                    && let Some(path) = std::env::var_os("VESPER_BUNDLE_CAPTURE")
                {
                    assert_eq!(view.nav.len(), 2);
                    assert_eq!(view.route(), Some(Route::Library));
                    assert_eq!(view.nav.page(0), NOTE);
                    assert!(view.compact);
                    view.flush_desktop(cx);
                    crate::capture(w, path, 25);
                }
            });
        })
        .detach();
    }

    pub(super) fn default_space(&self) -> Option<String> {
        if self.account.demo {
            self.spaces
                .iter()
                .find(|s| s.name == "Desktop Lab")
                .map(|s| s.id.clone())
        } else {
            None
        }
    }

    pub(super) fn register_row(
        &mut self,
        row: Value,
        archived: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let time = ["last_message_at", "updated_at", "created_at"]
            .iter()
            .find_map(|k| row[*k].as_str()?.parse::<jiff::Timestamp>().ok());
        let temporary = row["temporary"] == true;
        let is_stream = row["is_stream"] == true;
        let running = row["state"] == "running";
        let unread = row["unread"].as_i64().is_some_and(|n| n > 0);
        if let Some(chat) = parse_chat_summary(row) {
            let space_id = chat.space_id.clone();
            let i = self.register_chat(chat, w, cx);
            let current = self.nav.current() == i;
            let d = &mut self.pages[i];
            if !d.mutating {
                d.space_id = space_id;
            }
            d.options.temporary |= temporary;
            if is_stream {
                if !d.extra.is_object() {
                    d.extra = serde_json::json!({});
                }
                d.extra["is_stream"] = serde_json::json!(true);
            }
            // A send here stamps the chat before the server's row catches up.
            d.last_activity = d.last_activity.max(time);
            d.archived = archived;
            d.running = running;
            d.unread = unread && !current;
        }
    }

    /// Re-reads the newest chats so a reply, a finished run or a chat started
    /// elsewhere moves up the sidebar and lights its status, even when it was
    /// never opened in this window.
    pub(super) fn refresh_recent(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let epoch = self.account.epoch;
        if self.client.is_none() {
            return;
        }
        if self.recent.loading == Some(epoch) {
            self.recent.stale = true;
            return;
        }
        self.recent = Recent {
            loading: Some(epoch),
            stale: false,
        };
        self.request(
            Method::GET,
            "/api/v1/chats?space=all&persona_id=all&archived=false".into(),
            None,
            w,
            cx,
            |view, data, w, cx| {
                view.recent.loading = None;
                if let Ok(data) = data {
                    let rows = data["chats"].as_array().map_or(&[][..], Vec::as_slice);
                    for row in rows.iter().rev() {
                        view.register_row(row.clone(), false, w, cx);
                    }
                }
                if std::mem::take(&mut view.recent.stale) {
                    view.refresh_recent(w, cx);
                }
            },
        );
    }
    pub(super) fn register_chat(
        &mut self,
        chat: ChatSummary,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        if let Some(i) = self
            .pages
            .iter()
            .position(|p| p.existing.as_ref() == Some(&chat.id))
        {
            let d = &mut self.pages[i];
            if !d.mutating && !chat.title.trim().is_empty() && d.page.title != chat.title {
                d.page.title = chat.title;
            }
            return i;
        }
        let mut doc = Document::new(Page::chat(&chat.title), false, w, cx);
        doc.adopt(chat);
        self.pages.push(doc);
        self.refresh_speaker(self.pages.len() - 1, w, cx);
        self.pages.len() - 1
    }
    pub(super) fn open_server_chat(
        &mut self,
        chat: ChatSummary,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let i = self.register_chat(chat, w, cx);
        self.navigate(i, w, cx);
    }
    pub(super) fn more_chats(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.load_chat_page(self.offset, false, w, cx);
    }
    pub(super) fn load_archived(&mut self, offset: usize, w: &mut Window, cx: &mut Context<Self>) {
        self.load_chat_page(offset, true, w, cx);
    }
    fn load_chat_page(
        &mut self,
        offset: usize,
        archived: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.paging {
            return;
        }
        self.paging = true;

        self.request(
            Method::GET,
            format!("/api/v1/chats?space=all&persona_id=all&archived={archived}&offset={offset}"),
            None,
            w,
            cx,
            move |view, data, w, cx| {
                view.paging = false;
                let Ok(data) = data else {
                    view.history_failed = true;
                    return;
                };
                view.history_failed = false;
                let rows = data["chats"].as_array().map_or(&[][..], Vec::as_slice);
                for row in rows.iter().rev() {
                    view.register_row(row.clone(), archived, w, cx);
                }
                let next = if data["has_more"] == true && !rows.is_empty() {
                    offset + rows.len()
                } else {
                    0
                };
                if archived {
                    view.archive_offset = next;
                } else {
                    view.offset = next;
                }
            },
        );
    }
}

impl Document {
    pub(super) fn adopt(&mut self, chat: ChatSummary) {
        self.existing = Some(chat.id);
        self.space_id = chat.space_id;
        self.persona = chat.persona_name;
        self.options.persona = chat.persona_id;
        self.current_harness = chat.harness;
        self.current_model = chat.model;
        self.current_repo = chat.repository_url;
        if !chat.title.trim().is_empty() {
            self.page.title = chat.title;
        }
    }
}

#[cfg(feature = "snapshots")]
impl Workspace {
    pub fn auth_check(&mut self, port: u16, w: &mut Window, cx: &mut Context<Self>) {
        let origin = format!("http://127.0.0.1:{port}");
        self.pages[0]
            .editor
            .update(cx, |s, cx| s.set_value("Local only", w, cx));
        self.account.showing = true;
        self.account
            .url
            .update(cx, |s, cx| s.set_value(origin.clone(), w, cx));
        self.authorize(w, cx);
        cx.spawn_in(w, async move |this, cx| {
            let mut requested = false;
            for _ in 0..250 {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(100))
                    .await;
                if this
                    .update_in(cx, |view, _, cx| {
                        assert_eq!(view.account.error, None);
                        if !requested && let Some(url) = &view.account.verify {
                            let code = url.strip_prefix(&format!("{origin}/auth/cli/")).unwrap();
                            println!("test-verification {code}");
                            std::io::Write::flush(&mut std::io::stdout()).unwrap();
                            requested = true;
                        }
                        if view.client.is_some()
                            && view.pages[view.nav.current()].route == Some(Route::Home)
                            && view.hub.home_ready()
                        {
                            assert!(requested && !view.account.demo);
                            assert_eq!(view.spaces.len(), 1);
                            assert_eq!(
                                view.pages[0].editor.read(cx).value().as_ref(),
                                "Local only"
                            );
                            assert!(
                                view.pages[view.nav.current()]
                                    .editor
                                    .read(cx)
                                    .value()
                                    .is_empty()
                            );
                            cx.quit();
                            return true;
                        }
                        false
                    })
                    .unwrap()
                {
                    return;
                }
            }
            panic!("Sign-in timeout");
        })
        .detach();
    }
}
