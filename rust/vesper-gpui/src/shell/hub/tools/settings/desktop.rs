//! Shared preference paths are the same paths read by NativeSettings. Never
//! send this document to the connected server, even for a remote workspace.
use super::*;

use vesper_client_shell::settings::native_settings::*;
use vesper_client_shell::workspace::apps_and_setup::sh_ws_apps_tool_entries;

pub(super) fn patch(path: &str, value: Value) -> Value {
    path.rsplit('.').fold(value, |v, key| json!({key: v}))
}

pub(super) fn value<'a>(root: &'a Value, path: &str) -> &'a Value {
    path.split('.').fold(root, |v, key| &v[key])
}

fn section(name: &'static str) -> Div {
    card().child(label(name).text_size(px(16.)).mb_1())
}

pub(super) fn system(id: &'static str, name: &'static str, cx: &Cx) -> Button {
    link(id, name, cx, move |ws, _, cx| {
        ws.preferences_request(json!({"system":id}), cx)
    })
}

pub(super) fn enabled(settings: &Value, path: &str) -> bool {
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

pub(super) fn validate(path: &str, raw: &str) -> Result<Value, String> {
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
    pub(in crate::shell) fn record_shortcut(&mut self, stroke: &Keystroke, cx: &mut Cx) {
        let Some(path) = self.hub.tools.prefs.recording.take() else {
            return;
        };
        self.hub.tools.prefs.mac.conflict = None;
        cx.stop_propagation();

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
        if let Some(action) = crate::shell::terminal::Shortcut::ALL
            .into_iter()
            .find(|a| a.label() == path)
        {
            let conflict =
                super::mac::conflict(&self.desktop.preferences, path, &raw).or_else(|| {
                    self.terminal
                        .update(cx, |t, cx| t.preferences.assign(action, stroke, cx).err())
                });
            if conflict.is_some() {
                self.hub.tools.prefs.recording = Some(path);
            }
            self.hub.tools.prefs.mac.conflict = conflict;
            cx.notify();
            return;
        }
        match vesper_client_shell::bridge::capture::sh_br_capture_validate_global_shortcut(Some(
            raw,
        )) {
            Ok(valid) => {
                if let Some(message) = super::mac::conflict(&self.desktop.preferences, path, &valid)
                    .or_else(|| {
                        self.terminal
                            .read(cx)
                            .preferences
                            .conflict(stroke, cx, None)
                    })
                {
                    self.hub.tools.prefs.mac.conflict = Some(message);
                    self.hub.tools.prefs.recording = Some(path);
                } else {
                    self.preferences_request(json!({"patch":patch(path,json!(valid))}), cx)
                }
            }
            Err(e) => {
                self.hub.tools.prefs.mac.conflict = Some(e.to_string());
                self.hub.tools.prefs.recording = Some(path);
            }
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
        self.hub
            .tools
            .prefs
            .mac
            .sync(&self.desktop.preferences, &native, w, cx);
        self.desktop.preferences = native;
        self.refresh_dock(cx);
        if repaint {
            self.apply_palette(w, cx);
        }
        cx.notify();
    }

    pub(super) fn native_settings(&self, page: &str, cx: &Cx) -> Div {
        let n = &self.desktop.preferences;
        if page != "appearance" || !n.is_object() {
            return div();
        }
        let mut home = section("Home sidebar").child(self.mac_flag(
            "home.secondary",
            "Show secondary & experimental tools in Home sidebar",
            None,
            "",
            cx,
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
        home.child(
            hig::danger_action("clear-pins", "Clear pinned tools").on_click(cx.listener(
                |s, _, _, cx| {
                    s.preferences_request(json!({"patch":{"home":{"pinned":[]}}}), cx)
                },
            )),
        )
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
