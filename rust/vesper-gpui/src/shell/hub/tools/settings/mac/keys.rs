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
        let prefs = &self.terminal.read(cx).preferences;
        let rows = crate::shell::terminal::Shortcut::ALL
            .into_iter()
            .enumerate()
            .map(|(i, action)| {
                let title = action.label();
                let recording = p.recording == Some(title);
                let binding = prefs.binding(action);
                let display = Keystroke::parse_with_os(binding, cx.platform_info().os)
                    .ok()
                    .filter(|_| !binding.is_empty())
                    .map(|k| k.display(cx.platform_info().os).to_string())
                    .unwrap_or_else(|| "Unassigned".into());
                let row = option(
                    None,
                    title,
                    if recording {
                        "Press new keys…"
                    } else {
                        &display
                    },
                )
                .child(link(
                    title,
                    if recording { "Cancel" } else { "Record" },
                    cx,
                    move |s, w, cx| {
                        s.hub.tools.prefs.mac.conflict = None;
                        s.hub.tools.prefs.recording = (!recording).then_some(title);
                        w.focus(&s.focus, cx);
                    },
                ))
                .when(!binding.is_empty() && !recording, |v| {
                    v.child(
                        hig::danger_action(("clear-terminal-key", i), "Clear").on_click(
                            cx.listener(move |s, _, _, cx| {
                                s.terminal.update(cx, |t, _| t.preferences.clear(action));
                                s.hub.tools.prefs.recording = None;
                                cx.notify();
                            }),
                        ),
                    )
                });
                stack().child(row).when(recording, |v| {
                    v.child(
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
        let pass = prefs.passthrough;
        let passthrough = option(
            None,
            "Pass shortcuts through",
            "Let the focused shell receive these shortcuts. Use the toolbar to hide it.",
        )
        .child(
            pref_switch("terminal-pass", "Pass shortcuts through", pass).on_click(cx.listener(
                |s, _, _, cx| {
                    s.terminal.update(cx, |t, _| {
                        t.preferences.passthrough = !t.preferences.passthrough
                    });
                    cx.notify();
                },
            )),
        );
        let defaults = option(
            None,
            "Terminal shortcuts for this window",
            "Restore the toggle and maximize shortcuts and clear custom bindings.",
        )
        .child(
            hig::danger_action("terminal-reset", "Restore defaults").on_click(cx.listener(
                |s, _, _, cx| {
                    s.hub.tools.prefs.recording = None;
                    s.terminal.update(cx, |t, _| t.preferences.reset_keys());
                    cx.notify();
                },
            )),
        );
        d = d.child(section(
            "Terminal shortcuts",
            group(rows.chain([passthrough, defaults])),
        ));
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

    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn host_terminal_recorder_blocks_conflicts_before_dispatch(cx: &mut TestAppContext) {
        use crate::shell::terminal::Shortcut;
        cx.update(gpui_component::init);
        cx.update(crate::shell::install_menu);
        let mut view = None;
        let window = cx.open_window(size(px(1090.), px(800.)), |w, cx| {
            let ws = cx.new(|cx| Workspace::new(w, cx));
            ws.update(cx, |s, cx| {
                s.show_route(Route::Settings, w, cx);
                s.hub.tools.prefs.select("shortcuts");
                s.hub.tools.prefs.recording = Some(Shortcut::Left.label());
            });
            view = Some(ws.clone());
            gpui_component::Root::new(ws, w, cx)
        });
        let view = view.unwrap();
        let mut v = VisualTestContext::from_window(window.into(), cx);
        v.simulate_keystrokes(if cfg!(target_os = "macos") {
            "ctrl-\\"
        } else {
            "ctrl-alt-\\"
        });
        cx.read(|cx| {
            let ws = view.read(cx);
            assert!(ws.recording_shortcut());
            assert!(ws.hub.tools.prefs.mac.conflict.is_some());
            assert!(!ws.terminal.read(cx).visible);
        });
        v.simulate_keystrokes("ctrl-alt-9");
        cx.read(|cx| {
            let ws = view.read(cx);
            assert!(!ws.recording_shortcut());
            assert_eq!(
                ws.terminal.read(cx).preferences.binding(Shortcut::Left),
                "ctrl-alt-9"
            );
        });
    }
}
