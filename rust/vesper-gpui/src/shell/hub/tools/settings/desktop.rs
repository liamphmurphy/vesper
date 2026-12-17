//! Shared preference paths are the same paths read by NativeSettings. Never
//! send this document to the connected server, even for a remote workspace.
use super::*;
use crate::shell::style as hig;
use vesper_client_shell::settings::{
    native_settings::*, notification_policy::sh_set_notif_kind_labels,
};
use vesper_client_shell::workspace::apps_and_setup::sh_ws_apps_tool_entries;

fn patch(path: &str, value: Value) -> Value {
    path.rsplit('.').fold(value, |v, key| json!({key: v}))
}

fn value<'a>(root: &'a Value, path: &str) -> &'a Value {
    path.split('.').fold(root, |v, key| &v[key])
}

fn section(name: &'static str) -> Div {
    card().child(label(name).text_size(px(16.)).mb_1())
}

fn system(id: &'static str, name: &'static str, cx: &Cx) -> Button {
    link(id, name, cx, move |ws, _, cx| {
        ws.preferences_request(json!({"system":id}), cx)
    })
}

fn enabled(settings: &Value, path: &str) -> bool {
    match path {
        "tray.showCount" => settings["tray"]["enabled"] == true,
        "login.startHidden" => settings["login"]["openAtLogin"] == true,
        "chat.action" => settings["chat"]["suggest"] != false,
        "notifications.enabled" | "backups.export.enabled" => true,
        p if p.starts_with("notifications.") => {
            settings["notifications"]["enabled"] == true
                && (!p.starts_with("notifications.quietHours.")
                    || p.ends_with("enabled")
                    || settings["notifications"]["quietHours"]["enabled"] == true)
        }
        p if p.starts_with("touchId.scopes.") => settings["touchId"]["enabled"] == true,
        p if p.starts_with("backups.export.") => settings["backups"]["export"]["enabled"] == true,
        _ => true,
    }
}

fn validate(path: &str, raw: &str) -> Result<Value, String> {
    let s = raw.trim();
    match path {
        "stack.runnerSlots" => Ok(json!(number(s, 1, 32)?)),
        "stack.minFreeDiskGb" => Ok(json!(number(s, 1, 1000)?)),
        "backups.export.keep" => Ok(json!(number(s, 1, 100)?)),
        "notifications.quietHours.start" | "notifications.quietHours.end"
            if !sh_set_is_valid_clock_time(s.into()) =>
        {
            Err("Use 24-hour time, e.g. 22:30.".into())
        }
        "workspaces.terminalApp" | "workspaces.editor.app"
            if !sh_set_is_valid_app_name(s.into()) =>
        {
            Err("Enter a valid application name.".into())
        }
        "workspaces.editor.command" if !sh_set_is_valid_terminal_command(s.into()) => {
            Err("Use a command and plain arguments without shell operators.".into())
        }
        _ => Ok(json!(required(s)?)),
    }
}

impl Workspace {
    pub(in crate::shell) fn record_shortcut(
        &mut self,
        event: &KeyDownEvent,
        _: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(path) = self.hub.tools.prefs.recording.take() else {
            return;
        };
        cx.stop_propagation();
        let stroke = &event.keystroke;
        if stroke.key == "escape" {
            cx.notify();
            return;
        }
        let m = stroke.modifiers;
        let mut parts = Vec::new();
        for (pressed, name) in [
            (m.control, "Control"),
            (m.alt, "Alt"),
            (m.shift, "Shift"),
            (m.platform, "Command"),
        ] {
            if pressed {
                parts.push(name);
            }
        }
        let key = match stroke.key.as_str() {
            "space" => "Space".to_owned(),
            "enter" => "Return".into(),
            "tab" => "Tab".into(),
            "left" => "Left".into(),
            "right" => "Right".into(),
            "up" => "Up".into(),
            "down" => "Down".into(),
            other => other.to_ascii_uppercase(),
        };
        parts.push(&key);
        let raw = parts.join("+");
        match vesper_client_shell::bridge::capture::sh_br_capture_validate_global_shortcut(Some(
            raw,
        )) {
            Ok(valid) => self.preferences_request(json!({"patch":patch(path,json!(valid))}), cx),
            Err(e) => self.preference_error(e.to_string()),
        }
        cx.notify();
    }

    pub(in crate::shell) fn recording_shortcut(&self) -> bool {
        self.hub.tools.prefs.recording.is_some()
    }

    pub(in crate::shell) fn preference_error(&mut self, message: String) {
        self.hub.notice = Some(message);
    }

    pub(in crate::shell) fn preferences_request(&mut self, request: Value, cx: &mut Cx) {
        if !host::settings_request(request, cx) {
            self.preference_error("Vesper's Mac services are unavailable.".into());
        }
    }

    pub(in crate::shell) fn apply_preferences(
        &mut self,
        native: Value,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        if let Some(layout) = native["tabs"]["layout"].as_str() {
            self.compact = layout == "compact";
        }
        if let Some(size) = native["appearance"]["chatAvatarSize"].as_str() {
            self.hub.appearance.avatar = match size {
                "small" => 1,
                "large" => 2,
                _ => 0,
            };
        }
        let repaint = self.desktop.preferences["appearance"] != native["appearance"]
            || self.desktop.preferences.is_null();
        if repaint || self.desktop.preferences["chat"] != native["chat"] {
            for doc in &self.pages {
                doc.scroll.invalidate()
            }
        }
        self.desktop.preferences = native;
        self.refresh_dock(cx);
        if repaint {
            self.apply_palette(w, cx);
        }
        cx.notify();
    }

    pub(super) fn settings_editor(&self, page: &'static str, cx: &Cx) -> Option<Div> {
        if !host::managed() {
            return None;
        }
        let (title, hint) = match page {
            "appearance" => (
                "Customize palette",
                "Choose a base palette, edit individual light and dark colors, check contrast or import and export colors.",
            ),
            "personas" => (
                "Persona editor",
                "Profile, voice, instructions, model defaults, capabilities, gates and memory.",
            ),
            "memory" => (
                "Manage memory",
                "Recall, privacy, sources, import, export and bulk removal.",
            ),
            "prompt-templates" => ("Template editor", "Slash commands, variables and preview."),
            "secrets" => (
                "Manage credentials",
                "Provider sign-in, OAuth, API secrets and allowed hosts.",
            ),
            "connectors" => (
                "Manage integrations",
                "MCP servers, permissions, local plugins, health and logs.",
            ),
            "mail" => (
                "Mail preferences",
                "Accounts, server settings, rules, triage and delivery.",
            ),
            "calendar" => (
                "Calendar sources",
                "Apple Calendar, Reminders, CalDAV and sync permissions.",
            ),
            "messaging-bridge" => (
                "Bridge preferences",
                "Transport, allowlist, quiet hours and triage.",
            ),
            "repositories" => (
                "Repository policies",
                "Discovery, presets, automatic pushes, gate storage and rules.",
            ),
            "workspace" => (
                "Workspace preferences",
                "Configure media provider credentials and advanced options.",
            ),
            "local-models" => (
                "Model preferences",
                "Providers, model discovery, routing and privacy locks.",
            ),
            "runners" => (
                "Manage runners",
                "Provision nodes, configure the toolbox and inspect runner caches.",
            ),
            "spaces" => ("Space preferences", "Instructions and memory isolation."),
            "general" => (
                "Server profiles",
                "Connect to another Vesper server or switch back to this Mac.",
            ),
            "backups" => (
                "Migrate instance",
                "Move this local instance to a remote server or resume a migration.",
            ),
            _ => return None,
        };
        let destination = self.hub.tools.prefs.destination.clone();
        Some(
            card().child(
                row()
                    .flex_wrap()
                    .child(hig::tile(Glyph::ExternalLink, BLUE, 30.))
                    .child(setting(title, hint))
                    .child(link(
                        "settings-editor",
                        format!("{title}…"),
                        cx,
                        move |s, _, cx| {
                            s.preferences_request(
                                json!({"editor":page,"destination":destination}),
                                cx,
                            );
                        },
                    )),
            ),
        )
    }

    fn flag(&self, path: impl Into<String>, name: impl Into<String>, cx: &Cx) -> Div {
        let path = path.into();
        let name = name.into();
        let native = &self.desktop.preferences;
        let on = value(native, &path) == true;
        let active = enabled(native, &path);
        let prefix = path.clone();
        let path_prefix = prefix.split('.').next().unwrap_or_default();
        let payload = patch(&path, json!(!on));
        let button = link(
            SharedString::from(path.clone()),
            if on { "✓  On" } else { "Off" },
            cx,
            move |s, _, cx| s.preferences_request(json!({"patch":payload}), cx),
        )
        .disabled(!active)
        .accessibility_label(format!("{name} · {}", if on { "On" } else { "Off" }))
        .debug_selector(move || format!("setting-{path}"))
        .when(on, |b| b.bg(rgb(hig::SELECTED)).text_color(rgb(hig::BLUE)));
        row()
            .py_1()
            .child(stack().flex_1().child(name).when(!active, |v| {
                v.child(muted(match path_prefix {
                    "tray" => "Show Vesper in the menu bar first.",
                    "login" => "Enable Open at Login first.",
                    "notifications" => "Enable notifications and the relevant schedule first.",
                    "touchId" => "Enable Touch ID first.",
                    "backups" => "Enable automatic exports first.",
                    _ => "Enable the parent setting first.",
                }))
            }))
            .child(button)
    }

    fn choice(
        &self,
        path: &'static str,
        name: &'static str,
        choices: &[(&str, &str)],
        cx: &Cx,
    ) -> Div {
        let native = &self.desktop.preferences;
        let current = value(native, path);
        let mut d = row().flex_wrap().child(label(name).flex_1());
        for (i, &(key, name)) in choices.iter().enumerate() {
            let payload = patch(path, json!(key));
            d = d.child(
                tab((path, i), name.to_owned(), current == key)
                    .disabled(!enabled(native, path))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.preferences_request(json!({"patch":payload}), cx)
                    })),
            );
        }
        d
    }

    fn edit_pref(&self, path: &'static str, name: &'static str, cx: &Cx) -> Div {
        let native = &self.desktop.preferences;
        let v = value(native, path);
        let old = v
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| v.to_string());
        row().flex_wrap().child(setting(name, old.clone())).child(
            link(path, "Edit…", cx, move |s, w, cx| {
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
            .disabled(!enabled(native, path)),
        )
    }

    pub(super) fn palette_controls(&self, cx: &Cx) -> Div {
        use vesper_client_shell::settings::palette_tokens::*;
        let pref = self.appearance_preference();
        let select =
            |path: &'static str, title: &'static str, current: &str, options: &[(&str, &str)]| {
                let mut r = row().flex_wrap().child(label(title).flex_1());
                for (i, &(id, name)) in options.iter().enumerate() {
                    let change = patch(path, json!(id));
                    r = r.child(tab((path, i), name.to_owned(), current == id).on_click(
                        cx.listener(move |s, _, w, cx| s.change_appearance(change.clone(), w, cx)),
                    ));
                }
                r
            };
        let mut colors = row().flex_wrap();
        let custom = (!pref.custom.dark.is_empty()
            || !pref.custom.light.is_empty()
            || pref.palette == "custom")
            .then(|| {
                (
                    "custom".to_string(),
                    "Custom".to_string(),
                    format!("Based on {}", pref.custom.base),
                )
            });
        let presets = sh_set_palette_presets()
            .into_iter()
            .map(|p| (p.id, p.name, p.description))
            .chain(custom);
        for (i, (id, name, hint)) in presets.enumerate() {
            let active = pref.palette == id;
            let sample = ShSetAppearancePreference {
                palette: id.clone(),
                ..pref.clone()
            };
            let dark = crate::shell::palette::tokens(&sample, true);
            let light = crate::shell::palette::tokens(&sample, false);
            let mode = if crate::shell::palette::dark() {
                &dark
            } else {
                &light
            };
            let swatches = [
                &dark["bg"],
                &light["bg"],
                &mode["accent"],
                &mode["state-done"],
                &mode["state-human"],
            ];
            let strip = row()
                .w_full()
                .gap(px(2.))
                .children(swatches.into_iter().map(|hex| {
                    // Swatches show the preset itself, even if it matches another role key.
                    let c =
                        u32::from_str_radix(hex.trim_start_matches('#'), 16).unwrap_or_default();
                    div()
                        .flex_1()
                        .h(px(20.))
                        .rounded(px(4.))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .bg(gpui::rgb(c))
                }));
            colors = colors.child(
                Button::new(("palette", i))
                    .ghost()
                    .w(rems(11.5))
                    .max_w_full()
                    .h(rems(6.75))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(rgb(if active { BLUE } else { BORDER }))
                    .bg(rgb(if active { hig::SELECTED } else { BG }))
                    .accessibility_label(if active {
                        format!("{name}, selected")
                    } else {
                        name.clone()
                    })
                    .tooltip(hint.clone())
                    .child(
                        stack()
                            .w_full()
                            .gap_1()
                            .child(strip)
                            .child(
                                row()
                                    .child(label(name).text_size(rems(0.8125)).flex_1().truncate())
                                    .when(active, |r| r.child(hig::icon(Glyph::Check, BLUE, 15.))),
                            )
                            .child(
                                muted(hint)
                                    .whitespace_normal()
                                    .line_height(rems(1.05))
                                    .line_clamp(2),
                            ),
                    )
                    .on_click(cx.listener(move |s, _, w, cx| {
                        s.change_appearance(json!({"appearance":{"palette":id}}), w, cx)
                    })),
            );
        }
        let contrast = sh_set_palette_contrast(
            format!("#{:06x}", crate::shell::palette::raw(TEXT)),
            format!("#{:06x}", crate::shell::palette::raw(SURFACE)),
        );
        let mut scale = row().child(label("Reading size").flex_1()).child(muted(
            sh_set_content_text_percent_label(pref.content_text_scale),
        ));
        for (text, next) in [
            ("−", pref.content_text_scale - 0.05),
            ("Reset", 1.),
            ("+", pref.content_text_scale + 0.05),
        ] {
            scale=scale.child(link(text,text,cx,move|s,w,cx|s.change_appearance(json!({"appearance":{"contentTextScale":sh_set_clamp_content_text_scale(next)}}),w,cx)));
        }
        section("Theme and typography")
            .child(select(
                "appearance.mode",
                "Mode",
                &pref.mode,
                &[("system", "System"), ("dark", "Dark"), ("light", "Light")],
            ))
            .child(
                row()
                    .flex_wrap()
                    .child(label("Color palette").flex_1())
                    .child(muted(format!("Text contrast  {contrast:.1}∶1"))),
            )
            .child(muted(
                "Dark background, light background, accent, success and attention",
            ))
            .child(colors)
            .child(select(
                "appearance.textSize",
                "Interface text size",
                &pref.text_size,
                &[
                    ("xsmall", "80%"),
                    ("small", "92%"),
                    ("default", "100%"),
                    ("large", "112%"),
                    ("larger", "125%"),
                    ("xlarge", "140%"),
                    ("xxlarge", "155%"),
                    ("xxxlarge", "175%"),
                ],
            ))
            .child(scale)
            .child(select(
                "appearance.chatAvatarSize",
                "Chat avatar size",
                &pref.chat_avatar_size,
                &[("small", "Small"), ("medium", "Medium"), ("large", "Large")],
            ))
    }

    pub(super) fn native_settings(&self, page: &str, cx: &Cx) -> Div {
        let n = &self.desktop.preferences;
        if !n.is_object() {
            return if page == "appearance" && !host::managed() {
                self.palette_controls(cx)
            } else {
                div()
            };
        }
        let flag = |k: &'static str, title: &'static str| self.flag(k, title, cx);
        let field = |k, title| self.edit_pref(k, title, cx);
        let choice = |k, title, opts: &[(&str, &str)]| self.choice(k, title, opts, cx);
        let mut d = stack().gap_3();
        match page {
            "general" => d
                .child(
                    section("Menu bar")
                        .child(flag("tray.enabled", "Show Vesper in the menu bar"))
                        .child(flag(
                            "tray.showCount",
                            "Show attention dot when something needs you",
                        )),
                )
                .child(section("Tabs").child(choice(
                    "tabs.layout",
                    "Tab width",
                    &[("separate", "Standard"), ("compact", "Compact")],
                )))
                .child(
                    section("Windows and Dock")
                        .child(choice(
                            "tray.onLastWindowClose",
                            "When the last window closes",
                            &[
                                ("dock", "Stay in Dock"),
                                ("menuBar", "Menu bar only"),
                                ("quit", "Quit"),
                            ],
                        ))
                        .child(flag("dock.menu", "Dock menu"))
                        .child(flag(
                            "dock.progress",
                            "Show download progress on the Dock icon",
                        )),
                )
                .child(
                    section("Login")
                        .child(flag("login.openAtLogin", "Open Vesper at login"))
                        .child(flag("login.startHidden", "Start hidden")),
                )
                .child(
                    section("Chat")
                        .child(flag(
                            "chat.suggest",
                            "Suggest follow-up prompts after replies",
                        ))
                        .child(choice(
                            "chat.action",
                            "Clicking a suggested prompt",
                            &[
                                ("send", "Send immediately"),
                                ("prefill", "Stage in composer"),
                            ],
                        ))
                        .child(muted("Option-click a suggestion to do the opposite.")),
                ),
            "notifications" => {
                let labels = sh_set_notif_kind_labels();
                let mut kinds = section("Notify when");
                for key in notification_preference_kinds() {
                    let title = match key {
                        "run_failed" => "A run stops with a failure".into(),
                        "run_completed" => "A run finishes without opening a pull request".into(),
                        "plan_failed" => "A plan fails".into(),
                        "plan_finished" => "A plan finishes".into(),
                        "wiki" => "A wiki suggestion waits for review".into(),
                        _ => labels.get(key).cloned().unwrap_or_else(|| key.replace('_', " ")),
                    };
                    kinds = kinds.child(self.flag(format!("notifications.kinds.{key}"), title, cx));
                }
                d.child(
                    section("Desktop notifications")
                        .child(flag("notifications.enabled", "Show desktop notifications"))
                        .child(flag("notifications.actions", "Show action buttons"))
                        .child(flag(
                            "notifications.groupByWork",
                            "Group notifications by work",
                        ))
                        .child(flag(
                            "notifications.runFinished",
                            "Notify when a workflow or scheduled run finishes",
                        ))
                        .child(flag("notifications.sound", "Play a sound"))
                        .child(system("test-notification", "Send Test", cx)),
                )
                .child(kinds)
                .child(
                    section("Quiet hours")
                        .child(flag(
                            "notifications.quietHours.enabled",
                            "Pause sounds and popups during quiet hours",
                        ))
                        .child(field("notifications.quietHours.start", "Starts"))
                        .child(field("notifications.quietHours.end", "Ends")),
                )
            }
            "shortcuts" => {
                d=d.child(muted("Click a shortcut to record a new key combination. Press Escape to cancel."));
                for (title, on, shortcut) in [
                    (
                        "Quick Capture to Inbox",
                        "quickCapture.enabled",
                        "quickCapture.shortcut",
                    ),
                    (
                        "Screenshot to Chat",
                        "screenshot.enabled",
                        "screenshot.shortcut",
                    ),
                    (
                        "Show / Hide Vesper",
                        "showHide.enabled",
                        "showHide.shortcut",
                    ),
                ] {
                    d = d.child(
                        card()
                            .child(flag(on, title))
                            .child(row().child(label("Key combination").flex_1())
                                .child(link(shortcut,if self.hub.tools.prefs.recording==Some(shortcut){"Press keys…  Esc to cancel".to_owned()}else{
                                    vesper_client_shell::bridge::capture::sh_br_capture_format_accelerator(value(n,shortcut).as_str().unwrap_or_default().into())
                                },cx,move|s,w,cx|{
                                    let r=&mut s.hub.tools.prefs.recording;
                                    *r=if *r==Some(shortcut){None}else{Some(shortcut)};
                                    w.focus(&s.focus,cx);
                                }))),
                    );
                }
                d.child(label("Window shortcuts"))
            }
            "files" => d
                .child(
                    section("Files in")
                        .child(flag(
                            "files.dockDrop",
                            "Accept files dropped on the Dock icon",
                        ))
                        .child(system(
                            "services",
                            if n["quickActions"] == true {
                                "Remove Quick Actions"
                            } else {
                                "Install Quick Actions"
                            },
                            cx,
                        )),
                )
                .child(
                    section("Links")
                        .child(flag("deepLinks.enabled", "Open vesper:// links"))
                        .child(flag(
                            "deepLinks.openGitHubPRsInWorkbench",
                            "Open GitHub pull requests in PR Workbench",
                        )).child(muted("Option-click a pull request link to open it in your browser. Universal links require a Developer ID signed build.")),
                ),
            "workspaces" => d.child(
                section("Terminal & Editor")
                    .child(field("workspaces.terminalApp", "Terminal app"))
                    .child(choice(
                        "workspaces.editor.kind",
                        "Open in editor",
                        &[("terminal", "Terminal command"), ("app", "Application")],
                    ))
                    .child(if n["workspaces"]["editor"]["kind"] == "app" {
                        field("workspaces.editor.app", "Application")
                    } else {
                        field("workspaces.editor.command", "Command")
                    }),
            ),
            "power" => {
                let mut stack = section("Embedded Stack")
                    .child(flag(
                        "stack.autoRestart",
                        "Restart crashed services automatically",
                    ))
                    .child(field(
                        "stack.minFreeDiskGb",
                        "Minimum free disk before starting (GB)",
                    ))
                    .child(field("stack.runnerSlots", "Concurrent runner slots"));
                let memory = n["memoryGB"].as_u64().unwrap_or(129);
                let mut sizes = row().flex_wrap().child(label("Memory per agent VM"));
                let mut options = vec![0, 4, 8, 12, 16, 24, 32, 48, 64, 96, 128];
                if let Some(saved) = n["stack"]["vmMemoryGb"].as_u64() && !options.contains(&saved) {
                    options.push(saved);
                    options.sort_unstable();
                }
                for gb in options {
                    let current = n["stack"]["vmMemoryGb"] == gb;
                    if gb >= memory && !current {
                        continue;
                    }
                    sizes = sizes.child(
                        tab(
                            ("vm-memory", gb as usize),
                            if gb == 0 {
                                "Automatic".into()
                            } else {
                                format!("{gb} GB")
                            },
                            current,
                        )
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.preferences_request(json!({"patch":{"stack":{"vmMemoryGb":gb}}}), cx)
                        })),
                    );
                }
                stack = stack
                    .child(sizes)
                    .child(muted(
                        "Slot and memory changes take effect on the next local stack restart.",
                    ))
                    .child(
                        row()
                            .child(label("Extra CA certificates").flex_1())
                            .child(system("certificates", "Add…", cx)),
                    );
                let ca = lines(&n["stack"], "extraCaFiles");
                for (i, file) in ca.iter().enumerate() {
                    let mut next = ca.clone();
                    next.remove(i);
                    stack = stack.child(row().child(muted(file.clone()).flex_1()).child(link(
                        ("remove-ca", i),
                        "Remove",
                        cx,
                        move |s, _, cx| {
                            s.preferences_request(
                                json!({"patch":{"stack":{"extraCaFiles":next}}}),
                                cx,
                            )
                        },
                    )));
                }
                if !ca.is_empty() {
                    stack = stack.child(link("clear-ca", "Clear", cx, |s, _, cx| {
                        s.preferences_request(json!({"patch":{"stack":{"extraCaFiles":[]}}}), cx)
                    }))
                }
                d.child(
                    section("Sleep & Battery")
                        .child(flag(
                            "power.preventSleepWhileRunning",
                            "Prevent sleep while runs are active",
                        ))
                        .child(choice(
                            "power.onSleep",
                            "On sleep",
                            &[("keep", "Keep running"), ("pause", "Pause runs")],
                        ))
                        .child(flag("power.warnOnBattery", "Warn on battery power"))
                        .child(flag(
                            "power.confirmQuitWithActiveRuns",
                            "Ask before quitting while a run is active",
                        ))
                        .child(flag(
                            "power.easeOffWhenHot",
                            "Ease off when this Mac gets hot",
                        )),
                )
                .child(stack)
            }
            "backups" => {
                let export = &n["backups"]["export"];
                let mut choices = row().flex_wrap().child(label("How often").flex_1());
                let mut intervals = vec![6, 12, 24, 168];
                if let Some(saved) = export["everyHours"].as_u64() && !intervals.contains(&saved) {
                    intervals.push(saved);
                    intervals.sort_unstable();
                }
                for hours in intervals {
                    let title = match hours {
                        24 => "Daily".to_string(),
                        168 => "Weekly".to_string(),
                        _ => format!("Every {hours} hours"),
                    };
                    choices = choices.child(
                        tab(
                            ("backup-interval", hours as usize),
                            title,
                            export["everyHours"] == hours,
                        )
                        .disabled(export["enabled"] != true)
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.preferences_request(
                                json!({"patch":{"backups":{"export":{"everyHours":hours}}}}),
                                cx,
                            )
                        })),
                    );
                }
                d.child(section("Time Machine").child(flag(
                    "backups.excludeFromTimeMachine",
                    "Exclude rebuildable files from Time Machine",
                )))
                .child(
                    section("Scheduled exports")
                        .child(muted("Choose a private folder. Keep the key for sealed secrets if you move the archive."))
                        .when_some(n["status"]["export"].as_str(), |d, status| d.child(muted(status.to_owned())))
                        .child(flag(
                            "backups.export.enabled",
                            "Export backups automatically",
                        ))
                        .child(
                            row()
                                .child(setting("Folder", string(export, "folder")))
                                .child(system("folder", "Choose…", cx)),
                        )
                        .child(choices)
                        .child(field("backups.export.keep", "Exports to keep"))
                        .child(
                            system("export-now", if n["status"]["exporting"] == true {"Exporting…"}else{"Export Now"}, cx)
                                .disabled(string(export, "folder").is_empty() || n["status"]["exporting"] == true),
                        ),
                )
            }
            "security" => {
                let mut scopes = section("Ask for Touch ID on");
                for (scope, title) in TOUCH_ID_SCOPES.iter().zip([
                    "Agent requests on runs",
                    "Pushes and pull requests",
                    "Connector tool calls",
                    "Requests that use a secret",
                    "MicroVM runtime capabilities",
                ]) {
                    scopes = scopes.child(self.flag(format!("touchId.scopes.{scope}"), title, cx));
                }
                d.child(
                    section("Touch ID")
                        .child(flag("touchId.enabled", "Require Touch ID for approvals"))
                        .child(system("test-touch", "Test Touch ID", cx)),
                )
                .child(scopes)
            }
            "updates" => d.child(section("Updates")
                .when_some(n["status"]["update"].as_str(), |d, status| d.child(muted(status.to_owned())))
                .child(flag(
                "updates.checkEnabled",
                "Automatically check for updates",
            ))),
            "appearance" => {
                let mut home = section("Home sidebar").child(flag(
                    "home.secondary",
                    "Show secondary & experimental tools in Home sidebar",
                ));
                let pinned = lines(&n["home"], "pinned");
                for (i, tool) in sh_ws_apps_tool_entries(true)
                    .into_iter()
                    .filter(|t| t.tier == "secondary")
                    .enumerate()
                {
                    let mut next = pinned.clone();
                    let on = next.contains(&tool.href);
                    if on {
                        next.retain(|p| p != &tool.href)
                    } else {
                        next.push(tool.href)
                    }
                    home = home.child(row().child(label(tool.label).flex_1()).child(link(
                        ("pin-tool", i),
                        if on { "Unpin" } else { "Pin" },
                        cx,
                        move |s, _, cx| {
                            s.preferences_request(json!({"patch":{"home":{"pinned":next}}}), cx)
                        },
                    )));
                }
                d.child(self.palette_controls(cx)).child(home.child(link(
                    "clear-pins",
                    "Clear pinned tools",
                    cx,
                    |s, _, cx| s.preferences_request(json!({"patch":{"home":{"pinned":[]}}}), cx),
                )))
            }
            _ => div(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paths_change_one_validated_preference_at_a_time() {
        let mut native = sh_set_native_settings_defaults_json();
        for (path, v) in [
            ("notifications.kinds.approval", json!(false)),
            ("notifications.quietHours.start", json!("19:30")),
            ("stack.runnerSlots", json!(6)),
            ("tray.onLastWindowClose", json!("menuBar")),
            ("touchId.scopes.push_requests", json!(false)),
            ("tabs.layout", json!("compact")),
            ("appearance.chatAvatarSize", json!("large")),
        ] {
            native =
                sh_set_apply_native_settings_patch_json(native, patch(path, v.clone()).to_string());
            let saved: Value = serde_json::from_str(&native).unwrap();
            assert_eq!(value(&saved, path), &v);
        }
        let saved: Value = serde_json::from_str(&native).unwrap();
        assert_eq!(saved["notifications"]["kinds"]["approval"], false);
        assert_eq!(saved["notifications"]["kinds"]["question"], true);
        assert!(!enabled(&saved, "touchId.scopes.run_approvals"));
        assert!(!enabled(&saved, "notifications.quietHours.start"));
        assert!(validate("notifications.quietHours.start", "24:00").is_err());
        assert!(validate("workspaces.editor.command", "nvim;test").is_err());
        assert!(validate("stack.runnerSlots", "33").is_err());
        assert_eq!(validate("backups.export.keep", "100").unwrap(), 100);
    }

    #[test]
    fn profile_photos_are_bound_to_the_profile() {
        let path =
            |url: &str| super::super::profile::avatar_path(&json!({"id":"u","avatar_url":url}));
        assert!(path("/api/v1/users/u/avatar?v=215").is_some());
        assert!(path("/api/v1/users/b/avatar").is_none());
        assert!(path("/api/v1/users/u/avatar?v=../../me").is_none());
        assert!(path("https://example.org/").is_none());
    }

    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn settings_navigation_and_live_preferences(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let mut view = None;
        let handle = cx.open_window(size(px(1050.), px(780.)), |w, cx| {
            let workspace = cx.new(|cx| Workspace::new(w, cx));
            view = Some(workspace.clone());
            gpui_component::Root::new(workspace, w, cx)
        });
        let view = view.unwrap();
        let mut visual = VisualTestContext::from_window(handle.into(), cx);
        visual.update(|w, cx| {
            view.update(cx, |s, cx| {
                let mut prefs: Value =
                    serde_json::from_str(&sh_set_native_settings_defaults_json()).unwrap();
                prefs["tabs"]["layout"] = json!("compact");
                prefs["appearance"] =
                    json!({"chatAvatarSize":"large","mode":"dark","contentTextScale":1.25});
                prefs["touchId"]["enabled"] = json!(true);
                prefs["touchId"]["scopes"]["push_requests"] = json!(false);
                s.apply_preferences(prefs, w, cx);
                assert!(s.compact);
                assert_eq!(s.hub.appearance.avatar, 2);
                assert_eq!(s.hub.appearance.reading_scale, 1.25);
                assert!(s.requires_touch("run_approvals"));
                assert!(!s.requires_touch("push_requests"));
                s.hub_open("/settings?section=notifications", w, cx);
                assert_eq!(s.hub.tools.prefs.page, "notifications");
            })
        });
        visual.run_until_parked();
        assert!(
            visual
                .debug_bounds("setting-notifications.enabled")
                .is_some()
        );
        for &(key, _, _) in PANES {
            visual.update(|w, cx| {
                view.update(cx, |s, cx| {
                    s.hub_open(&format!("/settings/{key}"), w, cx);
                    assert_eq!(s.hub.tools.prefs.page, key);
                })
            });
            visual.run_until_parked();
        }
    }
}
