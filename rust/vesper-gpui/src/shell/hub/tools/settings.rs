use super::*;
use crate::shell::style as hig;
mod access;
mod desktop;
mod models;
pub(in crate::shell) use models::picker as model_picker;
mod privacy;
mod profile;
mod resources;
mod workspace;
use vesper_client_shell::settings::route_resolver::{
    sh_set_route_matches_pane, sh_set_route_resolve,
};
mod services;
pub(super) struct Prefs {
    page: &'static str,
    destination: Option<String>,
    recording: Option<&'static str>,
    expanded_connector: Option<String>,
    filter: Entity<InputState>,
    search: Entity<InputState>,
}
#[cfg(target_os = "linux")]
const DESKTOP_GROUP: &str = "Linux App";
#[cfg(target_os = "macos")]
const DESKTOP_GROUP: &str = "Mac App";
/// Paths and groups follow the native settings navigation. Only fetch the selected section.
pub(super) const PANES: &[(&str, &str, &str)] = &[
    ("you", "You", "Personal"),
    ("appearance", "Appearance", ""),
    ("memory", "Memory", ""),
    ("prompt-templates", "Prompt Templates", ""),
    ("personas", "Personas", ""),
    ("secrets", "Credentials & API Secrets", "Integrations"),
    ("connectors", "Connectors & Plugins", ""),
    ("mail", "Mail Butler", ""),
    ("calendar", "Calendar & Reminders", ""),
    ("messaging-bridge", "Messaging Bridge", ""),
    ("repositories", "Repositories", ""),
    ("workspace", "Workspace", "Workspace"),
    ("local-models", "Local & Offline Models", ""),
    ("runners", "Runners", ""),
    ("spaces", "Spaces", ""),
    ("sign-in", "Sign-in", ""),
    ("general", "General", DESKTOP_GROUP),
    ("notifications", "Notifications", ""),
    ("shortcuts", "Shortcuts", ""),
    ("files", "Files & Links", ""),
    ("workspaces", "Terminal & Editor", ""),
    ("power", "Power & Stack", ""),
    ("backups", "Backups", ""),
    ("security", "Security", ""),
    ("companion", "iPhone Companion", ""),
    ("updates", "Updates", ""),
];
impl Prefs {
    pub(super) fn new(w: &mut Window, cx: &mut Cx) -> Self {
        Self {
            page: "you",
            destination: None,
            recording: None,
            expanded_connector: None,
            filter: search("Search settings", w, cx),
            search: search("Filter list", w, cx),
        }
    }
    pub(super) fn select(&mut self, page: &str) {
        self.recording = None;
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
            "memory" => &[
                ("Memory", "memories?limit=100"),
                ("Recall sources", "search/source-settings"),
            ],
            "prompt-templates" => &[("Templates", "prompt-templates"), ("Personas", "personas")],
            "spaces" => &[("Settings spaces", "chat-spaces")],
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
            "workspace" => &[
                ("Runner", "runner"),
                ("Models", "chat-models"),
                ("Setup spaces", "chat-spaces"),
                ("Credentials", "secrets"),
                ("Image engine", "image-engine"),
                ("Media providers", "media/providers"),
            ],
            "runners" => &[("Runner", "runner"), ("Models", "chat-models")],
            "power" => &[("Runner", "runner")],
            "local-models" => &[
                ("Providers", "local-models/providers"),
                ("Locks", "local-models/privacy-locks"),
                ("Personas", "personas"),
                ("Lock spaces", "chat-spaces"),
            ],
            "sign-in" => &[("Owner", "auth/status"), ("Profiles", "auth-profiles")],
            "backups" => &[("Backup encryption", "instance/backup-encryption")],
            "companion" => &[("Devices", "companion/status")],
            _ => &[],
        };
        paths.iter().map(|&(k, path)| (k, path.into())).collect()
    }
}
fn pane_icon(page: &str) -> Glyph {
    match page {
        "you" => Glyph::User,
        "appearance" => Glyph::Palette,
        "memory" => Glyph::Brain,
        "prompt-templates" => Glyph::FileText,
        "personas" => Glyph::Users,
        "secrets" => Glyph::KeyRound,
        "connectors" => Glyph::Plug,
        "mail" => Glyph::Mail,
        "calendar" => Glyph::Calendar,
        "messaging-bridge" => Glyph::MessageSquare,
        "repositories" => Glyph::GitBranch,
        "workspace" => Glyph::Folder,
        "local-models" => Glyph::Cpu,
        "runners" => Glyph::Network,
        "spaces" => Glyph::Layers,
        "sign-in" => Glyph::CircleUser,
        "notifications" => Glyph::Bell,
        "shortcuts" => Glyph::Keyboard,
        "files" => Glyph::FileCode,
        "workspaces" => Glyph::SquareTerminal,
        "power" => Glyph::Battery,
        "backups" => Glyph::Database,
        "security" => Glyph::Shield,
        "companion" => Glyph::Smartphone,
        "updates" => Glyph::RefreshCw,
        _ => Glyph::Settings,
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
        .when(on, |b| b.bg(rgb(hig::SELECTED)).text_color(rgb(hig::BLUE))),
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
    pub(super) fn settings_loaded(&mut self, key: &str, w: &mut Window, cx: &mut Cx) {
        let data = self.hub.data(key);
        match key {
            "Profile" => {
                self.account.name = string(data, "name");
                if let Some(path) = profile::avatar_path(data) {
                    self.load_preview(path, w, cx);
                }
            }
            "Models" => self.models = data.clone(),
            "Personas" if data["personas"].is_array() => self.update_personas(&data.clone(), w, cx),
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
        if path == "auth/setup" {
            self.hub.notice = Some("Owner password saved.".into());
        } else if path == "auth/password" {
            self.hub.notice =
                Some("Owner credentials updated. Other browsers have been signed out.".into());
        } else if path.ends_with("/test") || path.ends_with("/probe") {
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
        p.destination = None;
        p.select(page);
        p.search.update(cx, |s, cx| s.set_value("", w, cx));
        self.choose_tool(Route::Settings, w, cx)
    }
    pub(in crate::shell::hub) fn settings_link(&mut self, href: &str, w: &mut Window, cx: &mut Cx) {
        let Some(target) = sh_set_route_resolve(href.into()) else {
            return;
        };
        let page = match href.split(['?', '#']).next() {
            Some("/settings/server") => "general",
            Some(p) if p.starts_with("/settings/") && target.pane == "you" => {
                p.trim_start_matches("/settings/")
            }
            _ => &target.pane,
        };
        self.settings_page(page, w, cx);
        self.hub.tools.prefs.destination = Some(href.to_owned());
    }
    pub(super) fn settings_side(&self, cx: &Cx) -> Div {
        let p = &self.hub.tools.prefs;
        let q = p.filter.read(cx).value().to_lowercase();
        let mut d = stack()
            .gap_1()
            .child(Input::new(&p.filter).small().aria_label("Search settings"));
        let mut count = 0;
        if !q.is_empty() {
            for (key, caption, aliases) in [
                (
                    "runners",
                    "Automatic subagent tier routing",
                    "deep standard fast parent model effort",
                ),
                (
                    "local-models",
                    "Offline models",
                    "deep default fast privacy locks",
                ),
                (
                    "prompt-templates",
                    "Template scope",
                    "slash commands variables preview",
                ),
                ("workspace", "Compaction", "context threshold concurrency"),
                ("personas", "Persona permissions", "approval PR gates"),
                ("spaces", "Space memory", "isolation"),
                ("mail", "Mail rules", "account delivery triage"),
                ("connectors", "Tool policies", "ask allow off"),
                ("appearance", "Palette", "colors theme contrast"),
            ] {
                if format!("{caption} {aliases}").to_lowercase().contains(&q) {
                    count += 1;
                    d = d.child(
                        link(format!("setting-{key}"), caption, cx, move |s, w, cx| {
                            s.settings_page(key, w, cx);
                            s.hub.tools.prefs.destination = Some(caption.into());
                        })
                        .accessibility_label(caption),
                    );
                }
            }
        }
        for &(key, name, group) in PANES {
            if !sh_set_route_matches_pane(key.into(), name.into(), q.clone()) {
                continue;
            }
            if q.is_empty() && !group.is_empty() {
                d = d.child(sidebar_group(group))
            }
            count += 1;
            d = d.child(
                side_item(
                    key,
                    match key {
                        "secrets" => "Credentials",
                        "connectors" => "Connectors",
                        "calendar" => "Calendar",
                        "local-models" => "Local models",
                        _ => name,
                    },
                    p.page == key,
                )
                .icon(hig::icon(
                    pane_icon(key),
                    if p.page == key { BLUE } else { MUTED },
                    15.,
                ))
                .accessibility_label(name)
                .tooltip(name)
                .on_click(cx.listener(move |s, _, w, cx| s.settings_page(key, w, cx))),
            )
        }
        d.when(count == 0, |v| v.child(muted("No matches"))).child(
            muted(format!(
                "Vesper {}",
                include_str!("../../../../../../VERSION").trim()
            ))
            .mt_4(),
        )
    }
    pub(super) fn settings_screen(&self, _: f32, cx: &Cx) -> Div {
        let p = &self.hub.tools.prefs;
        let page = p.page;
        let name = PANES.iter().find(|(k, _, _)| *k == page).unwrap().1;
        let mut d = stack().w_full().max_w(px(790.)).gap_4().child(
            row()
                .child(hig::tile(pane_icon(page), BLUE, 34.))
                .child(heading(name))
                .child(self.tool_actions(Route::Settings, cx)),
        );
        if let Some(target) = p.destination.as_deref().filter(|s| !s.starts_with('/')) {
            d = d.child(hig::badge(target.to_owned(), BLUE, Glyph::Search));
            if target == "Automatic subagent tier routing" {
                return body("settings-tier-focus", d.child(self.routing_card(cx)));
            }
            if target == "Compaction" {
                return body(
                    "settings-compact-focus",
                    d.child(self.compaction_card(self.hub.data("Runner"), cx)),
                );
            }
            if target == "Palette" {
                return body("settings-palette-focus", d.child(self.palette_controls(cx)));
            }
        }
        if let Some(editor) = self.settings_editor(page, cx) {
            d = d.child(editor);
        }
        d = d.child(self.native_settings(page, cx));
        if page == "memory" {
            d = d.child(self.recall_settings(cx))
        }
        if page == "local-models" {
            d = d.child(self.privacy_locks(cx))
        }
        if matches!(
            page,
            "memory" | "prompt-templates" | "personas" | "repositories" | "connectors" | "spaces"
        ) {
            d = d.child(Input::new(&p.search).aria_label("Filter list"))
        }
        let panel = match page {
            "you" => self.profile_settings(cx),
            "sign-in" => stack()
                .gap_3()
                .child(self.owner_settings(cx))
                .child(self.desktop_settings(page, cx)),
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
                    let entry = self
                        .hub
                        .rows("Settings spaces", "spaces")
                        .iter()
                        .find(|value| value["id"] == id);
                    v = v.child(
                        row()
                            .flex_wrap()
                            .child(label(space.name.clone()).flex_1())
                            .when_some(entry, |row, space| {
                                let status = match space["space_memory"].as_bool() {
                                    Some(true) => "Space memory on",
                                    Some(false) => "Space memory off",
                                    None => "Memory status unknown",
                                };
                                row.child(chip(status, BLUE))
                                    .when_some(space["memory_count"].as_i64(), |row, n| {
                                        row.child(muted(format!("{n} memories")))
                                    })
                                    .child(muted(format!(
                                        "PR gates · {}",
                                        field(&crate::shell::spaces::gate_policy(space), "preset")
                                    )))
                            })
                            .child(link(("space", i), "Manage", cx, move |s, w, cx| {
                                s.show_spaces(Some(id.clone()), w, cx)
                            })),
                    )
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
                        "Adjust the size of messages in this window.",
                        a.font,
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
            .when(self.desktop.preferences.is_null(), |d| {
                d.child(card().child(label("Window")).child(toggle(
                    "Compact tabs",
                    "Fit more tabs in the toolbar.",
                    self.compact,
                    cx,
                    |s| s.compact ^= true,
                )))
            })
    }
    fn desktop_settings(&self, page: &str, cx: &Cx) -> Div {
        if host::managed() && matches!(page, "files" | "workspaces" | "security") {
            return div();
        }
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
                    .when(self.desktop.preferences.is_null(), |d| d.child(toggle("Compact tabs", "Use narrower tab labels.", self.compact, cx, |s| s.compact ^= true)))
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
                #[cfg(target_os="linux")]
                {d=d.child(setting("Quick Capture","Ctrl+Alt+N")).child(setting("Screenshot to Chat","Ctrl+Alt+S")).child(setting("Window snapshot to Chat","Ctrl+Alt+W"));}
                for (k, mac, other) in [
                    ("Settings", "⌘,", "Ctrl+,"),
                    ("Mission Control", "⌘0", "Ctrl+0"),
                    ("Interface text size", "⌘+ / ⌘−", "Ctrl++ / Ctrl+−"),
                    ("Reset interface text size", "⌥⌘0", "Ctrl+Alt+0"),
                    ("Find a page", "⌘K", "Ctrl+K"),
                    ("New tab", "⌘T", "Ctrl+T"),
                    ("New window", "⌘N", "Ctrl+N"),
                    ("Split right", "⌘D", "Ctrl+D"),
                    ("Split down", "⇧⌘D", "Ctrl+Shift+D"),
                    ("Close split pane", "⌥⌘W", "Ctrl+Alt+W"),
                    ("Duplicate tab", "⇧⌘T", "Ctrl+Shift+T"),
                    ("Reopen tab", "⌥⌘T", "Ctrl+Alt+T"),
                    ("Toggle sidebar", "⌃⌘S", "Ctrl+Shift+S"),
                    ("Toggle inspector", "⌘\\", "Ctrl+\\"),
                    ("Save note", "⌘S", "Ctrl+S"),
                    ("Close tab", "⌘W", "Ctrl+W"),
                    ("Focus pane", "⌃⌘H/J/K/L", "Ctrl+Alt+Shift+H/J/K/L"),
                    ("Swap panes", "⌃⇧⌘S", "Ctrl+Alt+Shift+S"),
                    ("Zoom pane", "⌃⌘Z", "Ctrl+Alt+Z"),
                    ("Full screen", "⌃⌘F", "F11"),
                ] {
                    let v = if cfg!(target_os = "macos") { mac } else { other };
                    d = d.child(row().child(label(k).flex_1()).child(chip(v, MUTED)))
                }
            }
            "backups" => {
                let v = self.hub.data("Backup encryption");
                if v.is_object() {
                    let encrypted=v["enabled"]==true;
                    d=d.child(setting("Export encryption", if encrypted {"Enabled"}else{"Disabled"}))
                    .child(muted("Keep your password safe. Without it, encrypted backups cannot be recovered."))
                    .child(link("backup-password",if encrypted {"Change Password…"}else{"Set Password…"},cx,|s,w,cx|{
                        s.form("Encrypt future backups","Save Password",vec![Field("Password",String::new(),0),Field("Confirm password",String::new(),0)],w,cx,|s,f,w,cx|{
                            let password=&f["Password"];
                            if !(8..=256).contains(&password.chars().count()) {return Err("Use 8 to 256 characters.".into())}
                            if password!=&f["Confirm password"] {return Err("Passwords do not match.".into())}
                            s.hub_write(Method::PUT,"instance/backup-encryption".into(),Some(json!({"password":password})),w,cx);
                            Ok(())
                        })
                    }))
                    .when(encrypted,|d|d.child(link("clear-password","Turn Off…",cx,|s,_,cx|s.ask("Turn off encryption for future backups? Existing backups still need their passwords.".into(),Method::DELETE,"instance/backup-encryption".into(),None,cx))))
                }
                if crate::shell::host::managed() {
                    d=d.child(link("export-instance","Export backup…",cx,|_,_,cx|crate::shell::host::send("export",cx)))
                       .child(link("import-instance","Import backup…",cx,|_,_,cx|crate::shell::host::send("import",cx)));
                } else { d=d.child(muted("Backups are managed on the server host.")); }
            }
            "files" if !host::managed() => {
                d = d
                    .child(setting(
                        "Files & Links",
                        "Open uploaded documents and media in Library. External links open with your system browser.",
                    ))
                    .child(link("library", "Open Library", cx, |s, w, cx| s.show_route(Route::Library, w, cx)))
            }
            "workspaces" if !host::managed() => {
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

#[cfg(feature = "snapshots")]
pub(super) fn settings_fixture(data: &mut HashMap<&'static str, Value>) {
    data.insert("Runner",json!({
        "online":true,"busy":2,"slots":6,"queued":1,"max_concurrent_subagents":4,
        "subagent_tier_routing":true,"host_folder_workspaces":true,
        "effective_default_auto_rollover_tokens":250000,
        "subagent_tier_models":{"codex":{"deep":"gpt-6","fast":"mini"},"antigravity":{"standard":"retired"}},
        "runners":[{"id":"Studio","backend":"microvm","max_concurrent":8,"slot_limit":6,"running":2,"heartbeat_at":"2026-12-16T15:20:00Z"}]
    }));
    data.insert("Models",json!([
        {"harness":"claude-code","label":"Claude Code","available":true,"models":[{"id":"opus","label":"Opus"},{"id":"sonnet","label":"Sonnet"}]},
        {"harness":"codex","label":"Codex","available":true,"models":[{"id":"gpt-6","label":"GPT-6","efforts":["medium","high"]},{"id":"mini","label":"GPT Mini"}]},
        {"harness":"antigravity","label":"Antigravity","available":true,"models":[{"id":"gemini","label":"Gemini"}]}
    ]));
    data.insert("Connectors",json!({"connectors":[{"id":"drive","revision":2,"name":"Drive","status":"connected","kind":"remote_http","persona_ids":["a"],"tools":[
        {"name":"list_documents","description":"Read documents","policy":"allow"},
        {"name":"save_document","description":"Write documents","policy":"ask"}
    ]}]}));
    data.insert("Recall sources",json!({"sources":[
        {"label":"Knowledge","source_kind":"page","enabled":true,"local_only":true,"docs":76,"excluded_folders":["Private/"]},
        {"label":"Mail","source_kind":"mail","enabled":false,"local_only":true,"docs":0},
        {"label":"Chats","source_kind":"chat","enabled":true,"local_only":false,"docs":21}
    ]}));
    data.insert("Image engine",json!({"engine":"auto","options":[{"engine":"codex","label":"Codex","available":true},{"engine":"gemini","label":"Gemini API","available":false}]}));
    data.insert("Media providers",json!({"providers":[{"id":"studio","label":"Studio","enabled":true,"available":true,"capabilities":["tts","music"]}],"defaults":{"tts":"studio"}}));
    let spaces =
        json!({"spaces":[{"id":"v","name":"Vesper","repo_count":2},{"id":"w","name":"Personal"}]});
    data.insert("Setup spaces", spaces.clone());
    data.insert("Lock spaces", spaces);
    data.insert("Credentials", json!({"secrets":[]}));
    data.insert(
        "Locks",
        json!({"spaces":[{"id":"w","name":"Personal","local_only":true}],"personas":[]}),
    );
    data.insert("Providers",json!({"providers":[{"id":"p","name":"Studio","kind":"ollama","base_url":"http://localhost:11434","enabled":true,"last_status":"ok","default_model":"qwen","discovered_models":[{"id":"qwen"},{"id":"gemma"}]}]}));
}
