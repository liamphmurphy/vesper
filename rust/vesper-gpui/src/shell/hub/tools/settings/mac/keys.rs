pub(super) const KEYS: &[(&str, &str, &str)] = &[
    ("Settings", "⌘,", "Ctrl+,"),
    ("Find a page", "⌘K", "Ctrl+K"),
    ("Mission Control", "⌘0", "Ctrl+0"),
    ("Interface text size", "⌘+ / ⌘−", "Ctrl++ / Ctrl+−"),
    ("Reset interface text size", "⌥⌘0", "Ctrl+Alt+0"),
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
];
use super::*;
use vesper_client_shell::bridge::capture::sh_br_capture_format_accelerator as format_key;
const GLOBALS: [(&str, &str, &str, &str, Glyph); 3] = [
    (
        "quickCapture.shortcut",
        "quickCapture.enabled",
        "Quick Capture to Inbox",
        "Create a draft from anywhere.",
        Glyph::Inbox,
    ),
    (
        "screenshot.shortcut",
        "screenshot.enabled",
        "Screenshot to Chat",
        "Send a screenshot to a chat.",
        Glyph::Camera,
    ),
    (
        "showHide.shortcut",
        "showHide.enabled",
        "Show / Hide Vesper",
        "Bring Vesper to the front or hide it.",
        Glyph::AppWindow,
    ),
];

fn normalized(chord: &str) -> (Vec<String>, String) {
    let mut parts = chord
        .split('+')
        .map(|key| format_key(key.to_owned()).to_uppercase())
        .collect::<Vec<_>>();
    let key = parts.pop().unwrap_or_default();
    parts.sort();
    (parts, key)
}
pub(in super::super) fn conflict(native: &Value, path: &str, valid: &str) -> Option<String> {
    if let Some(owner) =
        vesper_client_shell::bridge::capture::sh_br_capture_system_shortcut_conflict(
            valid.to_owned(),
        )
    {
        return Some(format!(
            "{} belongs to {owner}. Try another combination or press Esc to cancel.",
            format_key(valid.into())
        ));
    }
    let chord = normalized(valid);
    GLOBALS
        .iter()
        .find(|&&(other, on, _, _, _)| {
            other != path
                && value(native, on) == true
                && normalized(value(native, other).as_str().unwrap_or_default()) == chord
        })
        .map(|&(_, _, title, _, _)| {
            format!(
                "{} is already used by {title}. Try another combination or press Esc to cancel.",
                format_key(valid.into())
            )
        })
}
fn caps(binding: &str) -> Div {
    let mut keys = row().gap_1().flex_wrap();
    let mut tail = binding;
    while let Some(c) = tail.chars().next().filter(|x| "⌥⌘⇧⌃".contains(*x)) {
        keys = keys.child(chip(c.to_string(), TEXT));
        tail = &tail[c.len_utf8()..];
    }
    keys.child(chip(tail.to_owned(), TEXT))
}
impl Workspace {
    pub(super) fn shortcuts_pane(&self, cx: &Cx) -> Div {
        let n = &self.desktop.preferences;
        let p = &self.hub.tools.prefs;
        let mut d = pref_body();
        if n.is_object() {
            let globals = GLOBALS.into_iter().map(|(key, on, title, hint, icon)| {
                let recording = p.recording == Some(key);
                let binding = format_key(value(n, key).as_str().unwrap_or_default().to_owned());
                let description = if recording {
                    format!("Previous shortcut   ·   {binding}")
                } else {
                    hint.into()
                };
                let control = option(Some(icon), title, &description)
                    .child(if recording {
                        chip("Press new keys…", BLUE)
                            .py_2()
                            .px_5()
                            .border_1()
                            .border_color(rgb(BLUE))
                    } else {
                        caps(&binding)
                    })
                    .child(link(
                        key,
                        if recording { "Cancel" } else { "Record" },
                        cx,
                        move |s, w, cx| {
                            s.hub.tools.prefs.mac.conflict = None;
                            s.hub.tools.prefs.recording = (!recording).then_some(key);
                            w.focus(&s.focus, cx);
                        },
                    ))
                    .child(self.native_toggle(on.into(), title, cx));
                stack().child(control).when(recording, |d| {
                    d.child(
                        div().px_5().pb_3().child(pref_hint(
                            p.mac
                                .conflict
                                .clone()
                                .unwrap_or_else(|| "Press Esc to cancel.".into()),
                            if p.mac.conflict.is_some() {
                                hig::ORANGE
                            } else {
                                MUTED
                            },
                        )),
                    )
                })
            });
            let mut header = pref_header("Global shortcuts");
            if p.mac.restoring {
                header = header
                    .child(link("cancel-reset", "Cancel", cx, |s, _, _| {
                        s.hub.tools.prefs.mac.restoring = false
                    }))
                    .child(link(
                        "reset-keys",
                        "Restore all three shortcuts",
                        cx,
                        |s, _, cx| {
                            s.hub.tools.prefs.mac.restoring = false;
                            let defaults = json!({
                                "quickCapture": {"shortcut": DEFAULT_QUICK_CAPTURE_SHORTCUT},
                                "screenshot": {"shortcut": DEFAULT_SCREENSHOT_SHORTCUT},
                                "showHide": {"shortcut": DEFAULT_SHOW_HIDE_SHORTCUT}
                            });
                            s.preferences_request(json!({"patch":defaults}), cx)
                        },
                    ));
            } else {
                header = header.child(link("reset-keys", "Restore defaults…", cx, |s, _, _| {
                    s.hub.tools.prefs.recording = None;
                    s.hub.tools.prefs.mac.restoring = true;
                }));
            }
            d = d.child(stack().gap_3().child(header).child(group(globals)));
        } else if cfg!(target_os = "linux") {
            d = d.child(section(
                "Global shortcuts",
                group(
                    [
                        ("Quick Capture", "Ctrl+Alt+N"),
                        ("Screenshot to Chat", "Ctrl+Alt+S"),
                        ("Window snapshot to Chat", "Ctrl+Alt+W"),
                    ]
                    .map(|(name, v)| option(None, name, "").child(caps(v))),
                ),
            ));
        }
        let filter = &p.mac.commands;
        let query = filter.read(cx).value().trim().to_lowercase();
        let mut commands = KEYS
            .iter()
            .filter_map(|&(name, mac, linux)| {
                let keys = if cfg!(target_os = "macos") || n.is_object() {
                    mac
                } else {
                    linux
                };
                (name.to_lowercase().contains(&query) || keys.to_lowercase().contains(&query))
                    .then(|| option(None, name, "").child(caps(keys)))
            })
            .peekable();
        d.child(
            stack()
                .gap_3()
                .child(
                    pref_header("Window shortcuts").child(
                        div().w(px(301.)).max_w_full().child(
                            Input::new(filter)
                                .prefix(hig::icon(Glyph::Search, MUTED, 14.))
                                .aria_label("Find a command"),
                        ),
                    ),
                )
                .child(if commands.peek().is_some() {
                    group(commands)
                } else {
                    pref_hint("No matching commands", MUTED)
                }),
        )
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shortcut_conflict_ignores_modifier_order_and_disabled_bindings() {
        let mut n = json!({"quickCapture":{"enabled":true,"shortcut":"Shift+Option+Space"}});
        assert!(conflict(&n, "screenshot.shortcut", "Alt+Shift+Space").is_some());
        assert!(conflict(&n, "quickCapture.shortcut", "Alt+Shift+Space").is_none());
        n["quickCapture"]["enabled"] = json!(false);
        assert!(conflict(&n, "screenshot.shortcut", "Alt+Shift+Space").is_none());
    }
}
