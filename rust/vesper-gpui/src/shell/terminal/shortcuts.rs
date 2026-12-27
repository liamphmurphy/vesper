use super::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(in crate::shell) enum Shortcut {
    Toggle,
    Destinations,
    Bottom,
    Right,
    Left,
    Floating,
    Window,
    Cycle,
    Focus,
    Previous,
    Maximize,
    Grow,
    Shrink,
    Reset,
}
impl Shortcut {
    pub const ALL: [Self; 14] = [
        Self::Toggle,
        Self::Destinations,
        Self::Bottom,
        Self::Right,
        Self::Left,
        Self::Floating,
        Self::Window,
        Self::Cycle,
        Self::Focus,
        Self::Previous,
        Self::Maximize,
        Self::Grow,
        Self::Shrink,
        Self::Reset,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Toggle => "Toggle terminal",
            Self::Destinations => "Open terminal destinations",
            Self::Bottom => "Toggle bottom terminal",
            Self::Right => "Toggle right terminal",
            Self::Left => "Toggle left terminal",
            Self::Floating => "Toggle floating terminal",
            Self::Window => "Toggle terminal in separate window",
            Self::Cycle => "Cycle terminal position",
            Self::Focus => "Focus terminal",
            Self::Previous => "Return from terminal to previous pane",
            Self::Maximize => "Maximize or restore terminal",
            Self::Grow => "Grow terminal",
            Self::Shrink => "Shrink terminal",
            Self::Reset => "Reset terminal size",
        }
    }
}

#[derive(Default, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(in crate::shell) struct Preferences {
    pub(super) layout: layout::Layout,
    pub(super) folders: Vec<local::Folder>,
    pub(super) profiles: Vec<profiles::Profile>,
    keys: BTreeMap<Shortcut, String>,
    pub passthrough: bool,
}

impl Preferences {
    pub fn has_custom_key(&self, action: Shortcut) -> bool {
        self.keys.contains_key(&action)
    }

    pub fn binding(&self, action: Shortcut) -> &str {
        self.keys
            .get(&action)
            .map(String::as_str)
            .unwrap_or(match action {
                Shortcut::Toggle if cfg!(target_os = "macos") => "ctrl-\\",
                Shortcut::Toggle => "ctrl-alt-\\",
                Shortcut::Maximize if cfg!(target_os = "macos") => "cmd-shift-enter",
                Shortcut::Maximize => "ctrl-shift-enter",
                _ => "",
            })
    }

    pub fn clear(&mut self, action: Shortcut) {
        self.keys.insert(action, String::new());
    }
    pub fn reset_keys(&mut self) {
        self.keys.clear();
        for p in &mut self.profiles {
            p.shortcut.clear();
        }
        self.passthrough = false;
    }

    pub fn conflict(
        &self,
        stroke: &Keystroke,
        cx: &App,
        except: Option<Shortcut>,
    ) -> Option<String> {
        let chord = stroke.unparse(cx.platform_info().os);
        if let Some(p) = self.profiles.iter().find(|p| p.shortcut == chord) {
            return Some(format!("Already assigned to {}.", p.name));
        }
        Shortcut::ALL
            .into_iter()
            .find(|&a| Some(a) != except && self.binding(a) == chord)
            .map(|a| format!("Already assigned to {}.", a.label()))
    }

    pub fn assign(&mut self, action: Shortcut, stroke: &Keystroke, cx: &App) -> Result<(), String> {
        let m = stroke.modifiers;
        if !(m.control || m.platform || m.alt) {
            return Err("Include Control, Option or Command.".into());
        }
        if let Some(reason) = self.conflict(stroke, cx, Some(action)) {
            return Err(reason);
        }
        let command = if cfg!(target_os = "macos") {
            m.platform
        } else {
            m.control && m.shift
        };
        let reserved = matches!(stroke.key.as_str(), "escape" | "tab")
            || (command
                && matches!(
                    stroke.key.as_str(),
                    "t" | "w"
                        | "d"
                        | "c"
                        | "v"
                        | "["
                        | "]"
                        | "1"
                        | "2"
                        | "3"
                        | "4"
                        | "5"
                        | "6"
                        | "7"
                        | "8"
                        | "9"
                ))
            || (command && m.shift && matches!(stroke.key.as_str(), "r" | "p"))
            || (cfg!(target_os = "macos") && m.control && m.alt && stroke.key == "\\");
        if reserved
            || cx
                .key_bindings()
                .borrow()
                .bindings()
                .any(|b| b.match_keystrokes(std::slice::from_ref(stroke)).is_some())
        {
            return Err("Already used by Vesper or the terminal. Try a different shortcut.".into());
        }
        self.keys
            .insert(action, stroke.unparse(cx.platform_info().os));
        Ok(())
    }
}

impl Workspace {
    pub(in crate::shell) fn terminal_key(
        &mut self,
        k: &Keystroke,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.route() == Some(Route::Settings) && self.recording_shortcut() {
            self.record_shortcut(k, cx);
            return;
        }
        if (host::managed() && self.client.is_none()) || self.library_fullscreen(cx).is_some() {
            return;
        }
        let term = self.terminal.read(cx);
        let focused = term.focus.is_focused(w);
        if k.key == "escape" && term.drag.is_some() {
            self.terminal.update(cx, |t, cx| t.cancel_drag(cx));
            cx.stop_propagation();
            return;
        }
        let prefs = &term.preferences;
        if k.modifiers.modified() {
            let chord = k.unparse(cx.platform_info().os);
            if let Some(i) = prefs.profiles.iter().position(|p| p.shortcut == chord)
                && !(focused && prefs.passthrough)
            {
                self.terminal.update(cx, |t, cx| t.launch_profile(i, w, cx));
                cx.stop_propagation();
                return;
            }
            if let Some(action) = Shortcut::ALL.into_iter().find(|&a| {
                (a != Shortcut::Maximize || focused || prefs.keys.contains_key(&a))
                    && prefs.binding(a) == chord
            }) {
                if focused && prefs.passthrough {
                    self.terminal.update(cx, |t, cx| t.key(k, true, w, cx));
                    return;
                }
                self.terminal.update(cx, |t, cx| t.invoke(action, w, cx));
                cx.stop_propagation();
                return;
            }
        }
        if term.visible {
            self.terminal.update(cx, |t, cx| t.key(k, false, w, cx));
        }
    }
}

impl Terminal {
    pub(in crate::shell) fn invoke(
        &mut self,
        action: Shortcut,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use Shortcut::*;
        self.drag = None;
        let dock = self.preferences.layout.dock;
        match action {
            Toggle => self.toggle(w, cx),
            Destinations => self.show_picker(w, cx),
            Bottom | Left | Right | Floating | Window => {
                let target = match action {
                    Bottom => Dock::Bottom,
                    Left => Dock::Left,
                    Right => Dock::Right,
                    Floating => Dock::Floating,
                    _ => Dock::Window,
                };
                if !self.visible || target != dock {
                    self.place(target, w, cx);
                } else if target == Dock::Window {
                    if self.window.is_some_and(|h| w.window_handle() == h.into()) {
                        self.toggle(w, cx);
                    } else {
                        self.ensure_window(w, cx);
                    }
                } else if self.focus.is_focused(w) {
                    self.toggle(w, cx);
                } else {
                    self.take_focus(w, cx);
                }
            }
            Cycle => self.place(
                match dock {
                    Dock::Bottom => Dock::Right,
                    Dock::Right => Dock::Floating,
                    Dock::Floating => Dock::Window,
                    Dock::Window => Dock::Left,
                    Dock::Left => Dock::Bottom,
                },
                w,
                cx,
            ),
            Focus => {
                if self.visible {
                    if self.is_windowed() {
                        self.ensure_window(w, cx);
                    } else {
                        self.take_focus(w, cx);
                    }
                } else {
                    self.toggle(w, cx);
                }
            }
            Previous => {
                if self.visible {
                    if self.is_windowed() {
                        self.activate_parent_async(true, cx);
                    } else if let Some(prev) = &self.previous {
                        w.focus(prev, cx);
                    }
                }
            }
            Maximize => {
                if !self.visible {
                    self.toggle(w, cx);
                    self.maximized = false;
                }
                self.act(TerminalAction::Maximize, w, cx);
            }
            Grow | Shrink | Reset => {
                let area = self.area();
                if action == Reset {
                    self.preferences.layout.reset(area);
                    if self.is_windowed() {
                        if let Some(handle) = self.window {
                            cx.spawn(async move |_, cx| {
                                let _ = handle.update(cx, |_, w, _| {
                                    w.resize(size(px(920.), px(580.)));
                                });
                            })
                            .detach();
                        }
                        cx.emit(LayoutChanged);
                        cx.notify();
                        return;
                    }
                } else {
                    self.preferences
                        .layout
                        .step(area, if action == Grow { 0.05 } else { -0.05 });
                }
                self.place(dock, w, cx);
            }
        }
    }
}
