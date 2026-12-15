use super::*;
mod resources;
mod services;
pub(super) struct Prefs {
    page: &'static str,
    filter: Entity<InputState>,
    search: Entity<InputState>,
}
/// Paths and groups follow the native settings navigation. Only fetch the selected section.
pub(super) const PANES: &[(&str, &str, &str)] = &[
    ("you", "You", "Personal"),
    ("appearance", "Appearance", ""),
    ("memory", "Memory", ""),
    ("prompt-templates", "Prompt Templates", ""),
    ("personas", "Personas", ""),
    ("secrets", "Credentials & API Secrets", "Connections"),
    ("connectors", "Connectors & Plugins", ""),
    ("mail", "Mail Butler", ""),
    ("calendar", "Calendar & Reminders", ""),
    ("messaging-bridge", "Messaging Bridge", ""),
    ("repositories", "Repositories", "Workspace"),
    ("workspace", "Workspace", ""),
    ("local-models", "Local & Offline Models", ""),
    ("runners", "Runners", ""),
    ("spaces", "Spaces", ""),
    ("sign-in", "Sign-in", ""),
    ("general", "General", "Desktop"),
    ("notifications", "Notifications", ""),
    ("shortcuts", "Shortcuts", ""),
    ("files", "Files & Links", ""),
    ("workspaces", "Terminal & Editor", ""),
    ("power", "Power & Stack", "System"),
    ("backups", "Backups", ""),
    ("security", "Security", ""),
    ("companion", "iPhone Companion", ""),
    ("updates", "Updates", ""),
];
impl Prefs {
    pub(super) fn new(w: &mut Window, cx: &mut Cx) -> Self {
        Self {
            page: "you",
            filter: search("Search settings", w, cx),
            search: search("Filter list", w, cx),
        }
    }
    pub(super) fn select(&mut self, page: &str) {
        if let Some(&(key, _, _)) = PANES
            .iter()
            .find(|(key, _, _)| key.replace('-', "") == page.to_lowercase().replace('-', ""))
        {
            self.page = key
        }
    }
    pub(super) fn keys(&self) -> Keys {
        let paths: &[(&str, &str)] = match self.page {
            "you" => &[("Profile", "me")],
            "memory" => &[("Memory", "memories?limit=100")],
            "prompt-templates" => &[("Templates", "prompt-templates")],
            "personas" => &[("Personas", "personas"), ("Models", "chat-models")],
            "secrets" => &[("Credentials", "secrets"), ("API secrets", "api-secrets")],
            "connectors" => &[
                ("Connectors", "connectors"),
                ("Plugin hosts", "desktop-plugins/hosts"),
                ("Personas", "personas"),
            ],
            "mail" => &[("Mail account", "mail/account"), ("Rules", "mail/rules")],
            "calendar" => &[("Calendars", "calendar/sources")],
            "messaging-bridge" => &[("Bridge", "messaging-bridge/config")],
            "repositories" => &[
                ("Sources", "repositories/sources"),
                ("Repositories", "repositories"),
                ("Policies", "repository-push-policies"),
            ],
            "workspace" | "runners" | "power" => &[("Runner", "runner")],
            "local-models" => &[
                ("Providers", "local-models/providers"),
                ("Models", "chat-models"),
                ("Locks", "local-models/privacy-locks"),
            ],
            "sign-in" => &[("Profiles", "auth-profiles")],
            "backups" => &[("Backup encryption", "instance/backup-encryption")],
            "companion" => &[("Devices", "companion/status")],
            _ => &[],
        };
        paths.iter().map(|&(k, path)| (k, path.into())).collect()
    }
}
fn setting(title: &str, hint: impl Into<SharedString>) -> Div {
    stack()
        .flex_1()
        .gap_1()
        .child(label(title.to_owned()))
        .child(muted(hint))
}
fn toggle(
    name: &'static str,
    hint: &'static str,
    on: bool,
    cx: &Cx,
    change: impl Fn(&mut Workspace) + 'static,
) -> Div {
    row().py_1().child(setting(name, hint)).child(
        link(
            name,
            if on { "✓  On" } else { "Off" },
            cx,
            move |s, _, _| change(s),
        )
        .accessibility_label(format!("{name} · {}", if on { "On" } else { "Off" }))
        .when(on, |b| b.bg(rgb(0x214a74)).text_color(rgb(0xbadaff))),
    )
}
fn remove_button(i: usize, path: String, name: String, cx: &Cx) -> Button {
    link(("remove-setting", i), "Remove…", cx, move |s, _, cx| {
        s.ask(
            format!("Remove {name}? This affects the connected workspace."),
            Method::DELETE,
            path.clone(),
            None,
            cx,
        )
    })
    .text_color(rgb(RED))
}
impl Workspace {
    pub(super) fn settings_loaded(&mut self, key: &str) {
        let data = self.hub.data(key);
        match key {
            "Models" => self.models = data.clone(),
            "Personas" if data["personas"].is_array() => {
                self.personas = array(data, "personas")
                    .iter()
                    .filter_map(|v| serde_json::from_value(v.clone()).ok())
                    .collect()
            }
            "Repositories" if data.is_array() => {
                self.repos = data
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|v| serde_json::from_value(v.clone()).ok())
                    .collect()
            }
            _ => {}
        }
    }
    pub(super) fn setting_written(&mut self, path: &str, res: &Value, _: &mut Window, _: &mut Cx) {
        if path.ends_with("/test") || path.ends_with("/probe") {
            self.hub.notice = Some(
                if res["imap_ok"] == false
                    || res["carddav_ok"] == false
                    || res["ok"] == false
                    || res["status"] == "error"
                    || res["provider"]["status"] == "error"
                {
                    "Connection test failed"
                } else {
                    "Connection test completed"
                }
                .into(),
            )
        }
    }
    pub(super) fn settings_page(&mut self, page: &str, w: &mut Window, cx: &mut Cx) {
        let p = &mut self.hub.tools.prefs;
        p.select(page);
        p.search.update(cx, |s, cx| s.set_value("", w, cx));
        self.choose_tool(Route::Settings, w, cx)
    }
    pub(super) fn settings_side(&self, cx: &Cx) -> Div {
        let p = &self.hub.tools.prefs;
        let q = p.filter.read(cx).value().to_lowercase();
        let mut d = stack()
            .gap_1()
            .child(Input::new(&p.filter).small().aria_label("Search settings"));
        let mut count = 0;
        for &(key, name, group) in PANES {
            if !name.to_lowercase().contains(&q) {
                continue;
            }
            if q.is_empty() && !group.is_empty() {
                d = d.child(muted(group.to_uppercase()).mt_3())
            }
            count += 1;
            d = d.child(
                side_item(
                    key,
                    if key == "secrets" {
                        "Credentials"
                    } else {
                        name
                    },
                    p.page == key,
                )
                .tooltip(name)
                .on_click(cx.listener(move |s, _, w, cx| s.settings_page(key, w, cx))),
            )
        }
        d.when(count == 0, |v| v.child(muted("No matches")))
    }
    pub(super) fn settings_screen(&self, _: f32, cx: &Cx) -> Div {
        let p = &self.hub.tools.prefs;
        let page = p.page;
        let name = PANES.iter().find(|(k, _, _)| *k == page).unwrap().1;
        let mut d = stack()
            .w_full()
            .max_w(px(790.))
            .gap_4()
            .child(heading(name));
        if matches!(
            page,
            "memory" | "prompt-templates" | "personas" | "repositories" | "connectors" | "spaces"
        ) {
            d = d.child(Input::new(&p.search).aria_label("Filter list"))
        }
        let panel = match page {
            "you" => self.profile_settings(cx),
            "appearance" => self.appearance_settings(cx),
            "personas" | "memory" | "prompt-templates" | "connectors" | "local-models" => {
                self.resource_list(page, cx)
            }
            "secrets" => self.credentials(cx),
            "repositories" => self.repo_settings(cx),
            "mail" | "calendar" | "messaging-bridge" | "companion" => {
                self.service_settings(page, cx)
            }
            "workspace" | "runners" | "power" => self.runner_settings(page, cx),
            "spaces" => {
                let mut v =
                    stack()
                        .gap_2()
                        .child(link("add-space", "+ New space", cx, Self::create_space));
                for (i, space) in self.spaces.iter().enumerate() {
                    if !self.matches_setting(&space.name, cx) {
                        continue;
                    }
                    let id = space.id.clone();
                    v = v.child(row().child(label(space.name.clone()).flex_1()).child(link(
                        ("space", i),
                        "Manage",
                        cx,
                        move |s, w, cx| s.show_spaces(Some(id.clone()), w, cx),
                    )))
                }
                v
            }
            _ => self.desktop_settings(page, cx),
        };
        body(
            (
                "preferences",
                PANES.iter().position(|v| v.0 == page).unwrap(),
            ),
            stack().items_center().child(d.child(panel)),
        )
    }
    fn matches_setting(&self, name: &str, cx: &App) -> bool {
        name.to_lowercase()
            .contains(&self.hub.tools.prefs.search.read(cx).value().to_lowercase())
    }
    fn profile_settings(&self, cx: &Cx) -> Div {
        let v = self.hub.data("Profile").clone();
        let emails = lines(&v, "emails").join(", ");
        card()
            .child(
                row()
                    .child(
                        div()
                            .size(px(52.))
                            .rounded_full()
                            .bg(rgb(0x315078))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(label(string(&v, "initials"))),
                    )
                    .child(setting(field(&v, "name"), string(&v, "email"))),
            )
            .child(muted(string(&v, "role_title")))
            .child(muted(emails.clone()))
            .child(
                link("edit-profile", "Edit profile", cx, move |s, w, cx| {
                    s.form(
                        "Edit profile",
                        "Save",
                        vec![
                            item("Name", field(&v, "name")),
                            item("Role", field(&v, "role_title")),
                            item("Additional emails", emails.clone()),
                        ],
                        w,
                        cx,
                        |s, f, w, cx| {
                            s.hub_write(
                                Method::PATCH,
                                "me".into(),
                                Some(json!({
                                    "name":required(&f["Name"])?,
                                    "role_title":f["Role"],
                                    "emails":parts(&f["Additional emails"])
                                })),
                                w,
                                cx,
                            );
                            Ok(())
                        },
                    )
                })
                .disabled(self.hub.data("Profile").is_null()),
            )
    }
    fn appearance_settings(&self, cx: &Cx) -> Div {
        let a = self.hub.appearance;
        let sizes = |key: &'static str, title: &'static str, hint: &'static str, current: u8| {
            let mut d = row().flex_wrap().child(setting(title, hint));
            for (i, label) in [(1, "Small"), (0, "Medium"), (2, "Large")] {
                d = d.child(
                    tab((key, i as usize), label, current == i).on_click(cx.listener(
                        move |s, _, _, cx| {
                            if key == "chat-font" {
                                s.hub.appearance.font = i
                            } else {
                                s.hub.appearance.avatar = i
                            }
                            for d in &s.pages {
                                d.scroll.invalidate()
                            }
                            cx.notify()
                        },
                    )),
                )
            }
            d
        };
        stack()
            .gap_4()
            .child(
                card()
                    .child(label("Conversation"))
                    .child(sizes(
                        "chat-font",
                        "Chat text",
                        "Message text in this GPUI profile.",
                        a.font,
                    ))
                    .child(sizes(
                        "chat-avatar",
                        "Chat avatar size",
                        "Persona portraits in the transcript.",
                        a.avatar,
                    ))
                    .child(toggle(
                        "Wide transcript",
                        "Use more of the window for long answers.",
                        a.wide,
                        cx,
                        |s| {
                            s.hub.appearance.wide ^= true;
                            for d in &s.pages {
                                d.scroll.invalidate()
                            }
                        },
                    ))
                    .child(toggle(
                        "Higher contrast",
                        "Increase the contrast of your message bubbles.",
                        a.contrast,
                        cx,
                        |s| s.hub.appearance.contrast ^= true,
                    ))
                    .child(toggle(
                        "Reduce motion",
                        "Use still avatars and activity scenes.",
                        a.still,
                        cx,
                        |s| s.hub.appearance.still ^= true,
                    )),
            )
            .child(card().child(label("Window")).child(toggle(
                "Compact tabs",
                "Fit more tabs in the toolbar.",
                self.compact,
                cx,
                |s| s.compact ^= true,
            )))
    }
    fn desktop_settings(&self, page: &str, cx: &Cx) -> Div {
        let mut d = card();
        match page {
            "sign-in" | "security" => {
                d = d.child(setting("Connected server", self.account.server.clone())).child(muted(
                    if crate::shell::host::managed() {"Vesper uses the active Mac profile. Drafts are encrypted separately for each account."} else {"Sign out forgets the local credential and quits the app."},
                ));
                for p in self.hub.rows("Profiles", "profiles") {
                    d = d.child(setting(field(p, "display_name"), string(p, "kind")))
                }
                if crate::shell::host::managed() {
                    d = d.child(setting("Connection", if self.desktop.embedded {"Local server"}else{"Remote profile"}));
                } else if self.client.is_some() {
                    d = d.child(link("forget", "Sign out…", cx, |s, _, _| s.desktop.sign_out = true))
                } else {
                    d = d.child(link("connect", "Connect…", cx, |s, _, _| s.account.showing = true))
                }
            }
            "general" => {
                d = d
                    .child(toggle("Show sidebar", "Keep navigation visible alongside the active page.", self.sidebar_open, cx, |s| {
                        s.sidebar_open ^= true
                    }))
                    .child(toggle("Show inspector", "Keep the inspector open for chats.", self.inspector, cx, |s| s.inspector ^= true))
                    .child(toggle("Compact tabs", "Use narrower tab labels.", self.compact, cx, |s| s.compact ^= true))
            }
            "notifications" => {
                d = d
                    .child(toggle(
                        "Needs You badge",
                        "Display the unread count in the window toolbar.",
                        !self.hub.appearance.hide_badge,
                        cx,
                        |s| {
                            s.hub.appearance.hide_badge ^= true;
                            s.update_badge()
                        },
                    ))
                    .child(link("mission", "Open Mission Control", cx, |s, w, cx| s.show_route(Route::Mission, w, cx)))
            }
            "shortcuts" => {
                for (k, v) in [
                    ("Settings", "⌘,"),
                    ("Mission Control", "⌘0"),
                    ("Find a page", "⌘K"),
                    ("New tab", "⌘T"),
                    ("New window", "⌘N"),
                    ("Split right", "⌘D"),
                    ("Split down", "⇧⌘D"),
                    ("Close split pane", "⌥⌘W"),
                    ("Duplicate tab", "⇧⌘T"),
                    ("Reopen tab", "⌥⌘T"),
                    ("Toggle sidebar", "⌃⌘S"),
                    ("Toggle inspector", "⌘\\"),
                    ("Save note", "⌘S"),
                    ("Close tab", "⌘W"),
                ] {
                    d = d.child(row().child(label(k).flex_1()).child(chip(v, MUTED)))
                }
            }
            "backups" => {
                let v = self.hub.data("Backup encryption");
                if v.is_object() {
                    d = d.child(setting("Export encryption", if v["enabled"] == true { "Enabled" } else { "Disabled" }))
                }
                if crate::shell::host::managed() {
                    d=d.child(link("export-instance","Export backup…",cx,|_,_,cx|crate::shell::host::send("export",cx)))
                       .child(link("import-instance","Import backup…",cx,|_,_,cx|crate::shell::host::send("import",cx)));
                } else { d=d.child(muted("Backups are managed on the server host.")); }
            }
            "files" => {
                d = d
                    .child(setting(
                        "Files & Links",
                        "Open uploaded documents and media in Library. External links open with your system browser.",
                    ))
                    .child(link("library", "Open Library", cx, |s, w, cx| s.show_route(Route::Library, w, cx)))
            }
            "workspaces" => {
                d = d.child(setting(
                    "Terminal & Editor",
                    "Open Desktops to attach to a running Linux terminal. Local editor and shell preferences use the system defaults.",
                ))
            }
            "updates" if crate::shell::host::managed() => {
                d=d.child(setting("Vesper",include_str!("../../../../../../VERSION").trim()))
                   .child(link("check-updates","Check for updates…",cx,|_,_,cx|crate::shell::host::send("updates",cx)));
            }
            "updates" => {
                d = d
                    .child(setting(
                        "Vesper GPUI",
                        format!("Development build {} · {}", env!("CARGO_PKG_VERSION"), std::env::consts::ARCH),
                    ))
                    .child(muted("This bundle is updated by the GPUI build script. It does not replace the installed Vesper app."))
            }
            _ => {}
        }
        d
    }
}
