//! Local preferences are patched through the Mac helper. Companion devices and
//! backup encryption belong to the connected server.
use super::*;
use desktop::{enabled, patch, system, validate, value};
use vesper_client_shell::settings::{
    native_settings::*, notification_policy::sh_set_notif_kind_labels,
};
mod keys;
mod maintenance;
mod migrate;
mod profiles;
mod windows;
pub(super) use keys::conflict;

pub(super) struct State {
    commands: Entity<InputState>,
    command: Entity<InputState>,
    application: Entity<InputState>,
    profiles: profiles::ProfileState,
    migrate: migrate::MigrateState,
    pub(super) conflict: Option<String>,
    pub(super) revoke: Option<String>,
    restoring: bool,
}
impl State {
    pub(super) fn new(w: &mut Window, cx: &mut Cx) -> Self {
        Self {
            commands: search("Find a command", w, cx),
            command: search("Command", w, cx),
            application: search("Application", w, cx),
            profiles: profiles::ProfileState::new(w, cx),
            migrate: migrate::MigrateState::new(w, cx),
            conflict: None,
            revoke: None,
            restoring: false,
        }
    }
    pub(super) fn reset(&mut self) {
        self.profiles.reset_transient();
        self.conflict = None;
        self.revoke = None;
        self.restoring = false;
    }
    pub(super) fn sync(&self, old: &Value, new: &Value, w: &mut Window, cx: &mut Cx) {
        for (path, input) in [
            ("workspaces.editor.command", &self.command),
            ("workspaces.editor.app", &self.application),
        ] {
            if value(old, path) != value(new, path) {
                let text = value(new, path).as_str().unwrap_or_default().to_owned();
                input.update(cx, |s, cx| s.set_value(text, w, cx));
            }
        }
    }
}
fn section(title: &'static str, group: Div) -> Div {
    stack().gap_3().child(pref_header(title)).child(group)
}
fn group(items: impl IntoIterator<Item = Div>) -> Div {
    let mut group = pref_group();
    for (i, item) in items.into_iter().enumerate() {
        if i > 0 {
            group = group.child(div().px_5().child(rule()));
        }
        group = group.child(item);
    }
    group
}
fn option(icon: Option<Glyph>, name: &str, hint: &str) -> Div {
    pref_row()
        .when_some(icon, |r, g| r.child(hig::icon(g, MUTED, 18.)))
        .child(if hint.is_empty() {
            label(name.to_owned()).flex_1().min_w_0()
        } else {
            setting(name, hint.to_owned())
        })
}
fn service(id: &'static str, name: &'static str, cx: &Cx) -> Button {
    link(id, name, cx, move |_, _, cx| host::send(id, cx))
}

impl Workspace {
    pub(super) fn mac_action(&self, page: &str, cx: &Cx) -> Option<Button> {
        if page == "companion" && self.desktop.embedded {
            return Some(pref_button(service("companion", "Pair iPhone  ↗", cx)));
        }
        if page == "general" {
            return Some(pref_button(
                link(
                    "profiles-add-header",
                    "Add remote server…",
                    cx,
                    |s, _, cx| s.open_add_server_profile(cx),
                )
                .icon(Glyph::Plus),
            ));
        }
        if !self.desktop.preferences.is_object() {
            return None;
        }
        let status = &self.desktop.preferences["status"];
        Some(pref_button(match page {
            "notifications" => system("test-notification", "Send test alert", cx),
            "power" => service("logs", "Open logs  ↗", cx),
            "backups" => {
                return Some(
                    service("export", "Export now…", cx)
                        .primary()
                        .disabled(status["exporting"] == true),
                );
            }
            "security" => system("test-touch", "Test Touch ID", cx),
            "updates" => {
                service("updates", "Check for updates  ↗", cx).disabled(status["checking"] == true)
            }
            _ => return None,
        }))
    }

    pub(super) fn mac_pane(&self, page: &'static str, cx: &Cx) -> Div {
        let native = self.desktop.preferences.is_object();
        match page {
            "companion" => self.companion_pane(cx),
            "shortcuts" => self.shortcuts_pane(cx),
            "power" if !native => self.runner_settings(page, cx),
            _ if !native => self.desktop_settings(page, cx),
            "general" => self.general_pane(cx),
            "notifications" => self.notifications_pane(cx),
            "files" => self.files_pane(cx),
            "workspaces" => self.editor_pane(cx),
            "power" => self.power_pane(cx),
            "backups" => self.backups_pane(cx),
            "security" => self.security_pane(cx),
            "updates" => self.updates_pane(cx),
            _ => div(),
        }
    }
    fn native_toggle(&self, path: String, name: &str, cx: &Cx) -> Button {
        let native = &self.desktop.preferences;
        let on = value(native, &path) == true;
        let change = patch(&path, json!(!on));
        pref_switch(SharedString::from(path.clone()), name, on)
            .disabled(!enabled(native, &path))
            .debug_selector(move || format!("setting-{path}"))
            .on_click(
                cx.listener(move |s, _, _, cx| s.preferences_request(json!({"patch":change}), cx)),
            )
    }
    pub(super) fn mac_flag(
        &self,
        path: impl Into<String>,
        name: &str,
        icon: Option<Glyph>,
        hint: &str,
        cx: &Cx,
    ) -> Div {
        option(icon, name, hint).child(self.native_toggle(path.into(), name, cx))
    }
    fn flags(&self, items: &[(&str, &str)], cx: &Cx) -> Div {
        group(
            items
                .iter()
                .map(|&(k, n)| self.mac_flag(k, n, None, "", cx)),
        )
    }
    fn segments(&self, path: &'static str, choices: &[(&str, &str)], cx: &Cx) -> Div {
        let n = &self.desktop.preferences;
        let mut bar = row()
            .flex_wrap()
            .gap_1()
            .p_1()
            .rounded_lg()
            .bg(rgb(hig::SUNKEN));
        for (i, &(key, name)) in choices.iter().enumerate() {
            let payload = patch(path, json!(key));
            bar = bar.child(
                tab((path, i), name.to_owned(), value(n, path) == key)
                    .disabled(!enabled(n, path))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.preferences_request(json!({"patch":payload}), cx)
                    })),
            );
        }
        bar
    }
    fn field_button(&self, path: &'static str, name: &'static str, unit: &str, cx: &Cx) -> Button {
        let native = &self.desktop.preferences;
        let v = value(native, path);
        let old = v
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| v.to_string());
        pref_button(
            link(path, format!("{old}{unit}"), cx, move |s, w, cx| {
                s.form(
                    name,
                    "Save",
                    vec![item(name, old.clone())],
                    w,
                    cx,
                    move |s, f, _, cx| {
                        let new = validate(path, &f[name])?;
                        s.preferences_request(json!({"patch":patch(path,new)}), cx);
                        Ok(())
                    },
                )
            })
            .accessibility_label(name)
            .disabled(!enabled(native, path)),
        )
    }

    fn security_pane(&self, cx: &Cx) -> Div {
        let scopes = TOUCH_ID_SCOPES
            .iter()
            .zip([
                ("Agent requests on runs", Glyph::User),
                ("Pushes and pull requests", Glyph::GitPullRequest),
                ("Connector tool calls", Glyph::Plug),
                ("Requests that use a secret", Glyph::KeyRound),
                ("MicroVM runtime capabilities", Glyph::Cpu),
            ])
            .map(|(path, (name, icon))| {
                self.mac_flag(format!("touchId.scopes.{path}"), name, Some(icon), "", cx)
            });
        let notice = setting(
            "Always protected",
            "Sensitive desktop and VM permissions require device authentication even if the options below are off.",
        );
        let master = self.mac_flag(
            "touchId.enabled",
            "Require Touch ID for approvals",
            Some(Glyph::FingerprintPattern),
            "Only the categories you select below will prompt for Touch ID.",
            cx,
        );
        pref_body()
            .child(
                pref_group().bg(rgb(hig::SELECTED)).child(
                    pref_row()
                        .py_5()
                        .child(hig::icon(Glyph::ShieldCheck, BLUE, 22.))
                        .child(notice),
                ),
            )
            .child(section("Optional verification", group([master])))
            .child(section("Ask for Touch ID on", group(scopes)))
    }

    fn files_pane(&self, cx: &Cx) -> Div {
        let n = &self.desktop.preferences;
        let installed = n["quickActions"] == true;
        let mut body = pref_body().child(section(
            "Files from Finder",
            group([
                self.mac_flag(
                    "files.dockDrop",
                    "Accept files dropped on the Dock icon",
                    Some(Glyph::Folder),
                    "Create a new chat draft with the selected attachments.",
                    cx,
                ),
                option(
                    Some(Glyph::MousePointer2),
                    "Finder Quick Actions",
                    "Add Vesper to the Quick Actions menu in Finder.",
                )
                .child(pref_button(system(
                    "services",
                    if installed {
                        "Remove Quick Actions  ↗"
                    } else {
                        "Install Quick Actions  ↗"
                    },
                    cx,
                ))),
            ]),
        ));
        if n["files"]["dockDrop"] == true {
            body = body.child(
                pref_group()
                    .p_5()
                    .gap_4()
                    .child(meta("Drop preview"))
                    .child(
                        row()
                            .flex_wrap()
                            .gap_4()
                            .child(hig::icon(Glyph::FileText, MUTED, 20.))
                            .child(label("Release notes.pdf"))
                            .child(hig::icon(Glyph::ArrowRight, MUTED, 17.))
                            .child(hig::icon(Glyph::MessageSquare, BLUE, 18.))
                            .child(label("New chat").flex_1())
                            .child(pref_status("Unsent draft", BLUE)),
                    ),
            );
        }
        body.child(section(
            "Links",
            group([
                self.mac_flag(
                    "deepLinks.enabled",
                    "Open vesper:// links",
                    Some(Glyph::Link),
                    "Go directly to the linked page in Vesper.",
                    cx,
                ),
                self.mac_flag(
                    "deepLinks.openGitHubPRsInWorkbench",
                    "Open GitHub pull requests in PR Workbench",
                    Some(Glyph::GitPullRequest),
                    "Option-click a pull request link to open it in your browser.",
                    cx,
                ),
            ]),
        ))
    }

    fn editor_pane(&self, cx: &Cx) -> Div {
        let n = &self.desktop.preferences;
        let app = n["workspaces"]["editor"]["kind"] == "app";
        let terminal = field(&n["workspaces"], "terminalApp");
        let state = &self.hub.tools.prefs.mac;
        let (path, name, input, hint) = if app {
            (
                "workspaces.editor.app",
                "Application",
                &state.application,
                "Use the name of an installed app.",
            )
        } else {
            (
                "workspaces.editor.command",
                "Command",
                &state.command,
                "Use a command and plain arguments.",
            )
        };
        let text = input.read(cx).value().to_string();
        let valid = validate(path, &text);
        let changed = value(n, path).as_str() != Some(text.as_str());
        let feedback = match &valid {
            Err(msg) => pref_hint(msg.clone(), hig::ORANGE),
            Ok(_) if app => pref_hint("Vesper opens the file with this application.", MUTED),
            Ok(_) => pref_hint(
                "Shell operators such as pipes and redirects aren’t supported.",
                MUTED,
            ),
        };
        let preview = if app {
            format!("{}   ~/Projects/vesper/src/main.rs", text.trim())
        } else {
            format!("{} ~/Projects/vesper/src/main.rs", text.trim())
        };
        pref_body()
            .child(section(
                "Terminal",
                group([option(
                    Some(Glyph::SquareTerminal),
                    "Terminal app",
                    "Used for new workspace shells.",
                )
                .child(self.field_button(
                    "workspaces.terminalApp",
                    "Terminal app",
                    "  ⌄",
                    cx,
                ))]),
            ))
            .child(section(
                "Open in editor",
                group([
                    option(
                        None,
                        "Editor type",
                        "Choose how Vesper opens a source file.",
                    )
                    .child(self.segments(
                        "workspaces.editor.kind",
                        &[("app", "Application"), ("terminal", "Terminal command")],
                        cx,
                    )),
                    stack()
                        .px_5()
                        .py_4()
                        .gap_3()
                        .child(
                            row()
                                .flex_wrap()
                                .child(label(name).flex_1())
                                .child(meta(hint))
                                .when(changed, |r| {
                                    r.child(
                                        link("save-editor", "Save", cx, move |s, _, cx| {
                                            if let Ok(new) = validate(path, &text) {
                                                s.preferences_request(
                                                    json!({"patch":patch(path,new)}),
                                                    cx,
                                                );
                                            }
                                        })
                                        .disabled(valid.is_err()),
                                    )
                                }),
                        )
                        .child(Input::new(input).aria_label(name))
                        .child(feedback),
                ]),
            ))
            .when(valid.is_ok(), |body| {
                body.child(section(
                    "Preview",
                    pref_group().bg(rgb(hig::SUNKEN)).child(
                        pref_row()
                            .py_5()
                            .child(hig::icon(
                                if app {
                                    Glyph::FileText
                                } else {
                                    Glyph::SquareTerminal
                                },
                                BLUE,
                                18.,
                            ))
                            .child(label(if app { "Finder" } else { terminal }.to_owned()))
                            .child(hig::icon(Glyph::ArrowRight, MUTED, 16.))
                            .child(meta(preview).text_color(rgb(hig::GREEN)).flex_1().min_w_0()),
                    ),
                ))
            })
    }
}
