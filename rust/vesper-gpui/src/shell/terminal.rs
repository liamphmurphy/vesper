//! A single terminal workspace per window. Its view can be detached
//! without dropping a shell or redirecting input to a different destination.
use super::*;
use std::collections::{HashMap, HashSet};
use vesper_terminal::{HostShell, Pane, SessionId, Status, Tabs, Target};

mod destinations;
mod dock;
mod layout;
mod local;
mod profiles;
mod shortcuts;
pub(super) use layout::Dock;
use shortcuts::Preferences;
pub(super) use shortcuts::Shortcut;
mod paint;
mod view;
mod window;

pub(super) struct LayoutChanged;
impl EventEmitter<LayoutChanged> for Terminal {}

#[derive(Clone, Copy)]
enum TerminalAction {
    New,
    Select(usize),
    Split(bool),
    NextPane(bool),
    Swap,
    Close(bool),
    Confirm,
    CloseWindowNow,
    DockBack,
    Cancel,
    Restart,
    Reopen,
    Pin,
    Color,
    Rename,
    Picker,
    Apply,
    Menu,
    Hide,
    Maximize,
}

enum Panel {
    Step(crate::live::terminal::Remote),
    Checkout(std::path::PathBuf),
    Lazy(bool),
    Profile(profiles::Form),
    Confirm(Target),
    CloseWindow,
    Menu,
    Edit {
        rename: bool,
        field: Entity<InputState>,
        _observer: Subscription,
    },
}

pub(super) struct Terminal {
    pub(super) tabs: Tabs,
    pub(super) visible: bool,
    pub(super) maximized: bool,
    pub(super) preferences: Preferences,
    area: std::cell::Cell<layout::Area>,
    origin: std::cell::Cell<Point<Pixels>>,
    drag: Option<dock::Drag>,
    focus: FocusHandle,
    previous: Option<FocusHandle>,
    parent_window: AnyWindowHandle,
    parent_workspace: WeakEntity<Workspace>,
    window: Option<WindowHandle<gpui_component::Root>>,
    opening_window: bool,
    closing_window: bool,
    pending_picker: bool,
    window_subs: Vec<Subscription>,
    strip: ScrollHandle,
    panel: Option<Panel>,
    pub(super) catalog: destinations::Catalog,
    error: Option<String>,
    unread: HashSet<SessionId>,
    scroll: HashMap<SessionId, f32>,
    #[cfg(test)]
    launch: Option<HostShell>,
}

impl Terminal {
    pub(super) fn new(
        parent_workspace: WeakEntity<Workspace>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        cx.on_app_quit(|term, _| term.tabs.sessions.shutdown())
            .detach();
        let mut terminal = Self {
            tabs: Tabs::default(),
            visible: false,
            maximized: false,
            preferences: Preferences::default(),
            area: Default::default(),
            origin: Default::default(),
            drag: None,
            focus,
            previous: None,
            parent_window: w.window_handle(),
            parent_workspace,
            window: None,
            opening_window: false,
            closing_window: false,
            pending_picker: false,
            window_subs: Vec::new(),
            strip: ScrollHandle::new(),
            panel: None,
            catalog: Default::default(),
            error: None,
            unread: HashSet::new(),
            scroll: HashMap::new(),
            #[cfg(test)]
            launch: None,
        };
        terminal.bind_window(w, cx);
        terminal
    }

    pub(super) fn toggle(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.visible {
            if self.is_windowed()
                && let Some(handle) = self.window
                && w.window_handle() != handle.into()
            {
                self.focus_window_async(cx);
                return;
            }
            self.act(TerminalAction::Hide, w, cx);
            return;
        }
        self.visible = true;
        if w.window_handle() == self.parent_window {
            self.previous = w.focused(cx);
        }
        cx.emit(LayoutChanged);
        if self.tabs.current().is_none() {
            self.act(TerminalAction::New, w, cx);
        } else if self.is_windowed() {
            self.ensure_window(w, cx);
        } else {
            self.present(w, cx);
        }
    }

    fn take_focus(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if w.window_handle() == self.parent_window
            && !self.focus.contains_focused(w, cx)
            && let Some(origin) = w.focused(cx)
        {
            self.previous = Some(origin);
        }
        w.focus(&self.focus, cx);
    }

    fn present(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.scroll
            .retain(|id, _| self.tabs.sessions.get(*id).is_some());
        self.unread
            .retain(|id| self.tabs.sessions.get(*id).is_some());
        for (i, tab) in self.tabs.items().iter().enumerate() {
            let active = i == self.tabs.index();
            for id in tab.layout.leaves() {
                let session = self.tabs.sessions.get(id).unwrap();
                if !self.visible {
                    session.hide();
                    continue;
                }
                let changes = if active {
                    self.unread.remove(&id);
                    session.show()
                } else {
                    session.watch_activity()
                };
                cx.spawn(async move |weak, cx| {
                    while changes.recv().await.is_ok() {
                        if changes.is_closed() {
                            break;
                        }
                        if weak
                            .update(cx, |t, cx| {
                                if !active {
                                    t.unread.insert(id);
                                }
                                cx.notify();
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                })
                .detach();
            }
        }
        if self.visible {
            self.strip.scroll_to_item(self.tabs.index());
            self.take_focus(w, cx);
        }
        cx.notify();
    }

    fn act(&mut self, action: TerminalAction, w: &mut Window, cx: &mut Context<Self>) {
        use TerminalAction::*;
        self.error = None;
        let result = match action {
            New => {
                let host = HostShell::current();
                #[cfg(test)]
                let host = self.launch.clone().map(Ok).unwrap_or(host);
                host.and_then(|host| self.tabs.open(host))
            }
            Split(down) => self.tabs.split(down),
            Restart => self.tabs.restart(),
            Reopen => self.tabs.reopen(),
            Select(i) => {
                self.tabs.select(i);
                Ok(())
            }
            NextPane(back) => {
                if let Some(t) = self.tabs.current_mut() {
                    t.focus_next(back);
                }
                Ok(())
            }
            Swap => {
                if let Some(t) = self.tabs.current_mut() {
                    let from = t.focus;
                    t.focus_next(false);
                    t.swap(from, t.focus);
                }
                Ok(())
            }
            Pin => {
                self.tabs.pin();
                Ok(())
            }
            Color => {
                if let Some(t) = self.tabs.current_mut() {
                    t.color = match t.color {
                        None => Some(0),
                        Some(i) if i + 1 < view::COLORS.len() => Some(i + 1),
                        _ => None,
                    };
                }
                Ok(())
            }
            Rename | Picker => {
                let rename = matches!(action, Rename);
                let initial = self
                    .tabs
                    .current()
                    .and_then(|t| t.name.clone())
                    .filter(|_| rename)
                    .unwrap_or_default();
                let initial = if rename {
                    initial
                } else {
                    let next = std::mem::take(&mut self.catalog.filter);
                    let query = if !next.is_empty() {
                        next
                    } else if let Some(Panel::Edit {
                        rename: false,
                        field,
                        ..
                    }) = &self.panel
                    {
                        field.read(cx).value().to_string()
                    } else {
                        String::new()
                    };
                    let run_filter = query
                        .trim()
                        .strip_prefix("run ")
                        .map(str::trim)
                        .filter(|id| crate::shell::inspector::valid(id));
                    self.refresh(run_filter, cx);
                    query
                };
                let field = cx.new(|cx| {
                    InputState::new(w, cx)
                        .placeholder(if rename {
                            "Tab name · empty for automatic"
                        } else {
                            "Tabs, folders, VMs or ssh user@host"
                        })
                        .default_value(initial)
                });
                let mut query = field.read(cx).value();
                let observer = cx.observe(&field, move |t, f, cx| {
                    let new_query = f.read(cx).value();
                    if query == new_query {
                        return;
                    }
                    query = new_query;
                    t.catalog.cursor = 0;
                    t.catalog.scroll.scroll_to_item(0);
                    cx.notify()
                });
                w.focus(&field.focus_handle(cx), cx);
                self.panel = Some(Panel::Edit {
                    rename,
                    field,
                    _observer: observer,
                });
                cx.notify();
                return;
            }
            Apply => {
                if let Some(Panel::Edit {
                    rename: true,
                    field,
                    ..
                }) = &self.panel
                    && let Some(t) = self.tabs.current_mut()
                {
                    let name: String = field.read(cx).value().trim().chars().take(80).collect();
                    t.name = (!name.is_empty()).then_some(name);
                } else {
                    self.picker_key("enter", w, cx);
                    return;
                }
                Ok(())
            }
            Menu => {
                self.panel = if matches!(self.panel, Some(Panel::Menu)) {
                    None
                } else {
                    Some(Panel::Menu)
                };
                self.take_focus(w, cx);
                cx.notify();
                return;
            }
            Close(whole) => {
                let Some(target) = self.tabs.target(whole) else {
                    return;
                };
                if self.tabs.running(&target) > 0 {
                    self.panel = Some(Panel::Confirm(target));
                    self.take_focus(w, cx);
                    cx.notify();
                    return;
                }
                self.tabs.close(&target)
            }
            Confirm => {
                let Some(Panel::Confirm(target)) = &self.panel else {
                    return;
                };
                self.tabs.close(target)
            }
            CloseWindowNow => {
                self.tabs.close_all();
                self.drag = None;
                self.visible = false;
                self.panel = None;
                self.hide_sessions();
                if self.is_detached() {
                    self.close_window_async(cx);
                    self.activate_parent_async(true, cx);
                }
                cx.emit(LayoutChanged);
                cx.notify();
                return;
            }
            DockBack => {
                let target = self.preferences.layout.last_dock();
                self.place(target, w, cx);
                return;
            }
            Cancel if self.tabs.current().is_none() => {
                self.act(Hide, w, cx);
                return;
            }
            Cancel => Ok(()),
            Hide => {
                self.drag = None;
                self.visible = false;
                self.panel = None;
                if self.is_detached() {
                    self.hide_sessions();
                    self.close_window_async(cx);
                    self.activate_parent_async(true, cx);
                    cx.emit(LayoutChanged);
                    cx.notify();
                    return;
                }
                if self.focus.contains_focused(w, cx)
                    && let Some(prev) = self.previous.take()
                {
                    w.focus(&prev, cx);
                }
                cx.emit(LayoutChanged);
                self.present(w, cx);
                return;
            }
            Maximize => {
                self.drag = None;
                if self.is_windowed() {
                    if self.window.is_some_and(|h| w.window_handle() == h.into()) {
                        w.zoom_window();
                    }
                    return;
                }
                self.maximized = !self.maximized;
                cx.emit(LayoutChanged);
                Ok(())
            }
        };
        self.panel = None;
        if let Err(e) = result {
            self.error = Some(format!("{e:#}"));
        } else if self.tabs.current().is_none() && matches!(action, Close(_) | Confirm) {
            self.act(Hide, w, cx);
            return;
        }
        if self.visible
            && self.is_windowed()
            && self.window.is_none_or(|h| w.window_handle() != h.into())
        {
            self.ensure_window(w, cx);
            cx.notify();
            return;
        }
        self.present(w, cx);
    }

    fn key(&mut self, k: &Keystroke, pass: bool, w: &mut Window, cx: &mut Context<Self>) {
        if !self.visible {
            return;
        }
        let key = k.key.as_str();
        let m = k.modifiers;
        let command = !pass
            && if cfg!(target_os = "macos") {
                m.platform
            } else {
                m.control && m.shift
            };
        if matches!(self.panel, Some(Panel::Profile(_))) {
            match key {
                "escape" => self.act(TerminalAction::Picker, w, cx),
                "enter" | "return" if command => self.save_profile(w, cx),
                _ => return,
            }
            cx.stop_propagation();
            return;
        }
        if let Some(Panel::Edit { field, rename, .. }) = &self.panel
            && field.focus_handle(cx).is_focused(w)
        {
            if !rename && matches!(key, "up" | "down") {
                self.picker_key(key, w, cx);
                cx.stop_propagation();
                return;
            }
            let action = match key {
                "escape" => TerminalAction::Cancel,
                "w" if command => TerminalAction::Cancel,
                "t" | "d" if command => {
                    cx.stop_propagation();
                    return;
                }
                "enter" | "return" => TerminalAction::Apply,
                _ => return,
            };
            self.act(action, w, cx);
            cx.stop_propagation();
            return;
        }
        if !self.focus.is_focused(w) {
            return;
        }
        cx.stop_propagation();
        use TerminalAction::*;
        if self.panel.is_some() {
            if key == "escape" {
                self.act(Cancel, w, cx);
            } else if key == "enter" && command {
                if matches!(self.panel, Some(Panel::Confirm(_))) {
                    self.act(Confirm, w, cx);
                } else if matches!(self.panel, Some(Panel::CloseWindow)) {
                    self.act(CloseWindowNow, w, cx);
                }
            }
            return;
        }
        if self.is_windowed() && command && m.shift && key == "w" {
            if self.should_close_window(w, cx) {
                self.close_window_async(cx);
                self.activate_parent_async(true, cx);
            }
            return;
        }
        let len = self.tabs.items().len().max(1);
        let action = match key {
            "tab" if m.control => Some(Select(
                (self.tabs.index() + if m.shift { len - 1 } else { 1 }) % len,
            )),
            "t" if command
                && (if cfg!(target_os = "macos") {
                    m.shift
                } else {
                    m.alt
                }) =>
            {
                Some(Reopen)
            }
            "t" if command => Some(New),
            "w" if command => Some(Close(!m.alt)),
            "d" if command => Some(Split(if cfg!(target_os = "macos") {
                m.shift
            } else {
                m.alt
            })),
            "r" if command && m.shift => Some(Rename),
            "p" if command && m.shift => Some(Picker),
            "[" | "]" if command => Some(NextPane(key == "[")),
            "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" if command => {
                Some(Select((key.as_bytes()[0] - b'1') as usize))
            }
            _ => None,
        };
        if let Some(action) = action {
            self.act(action, w, cx);
            return;
        }
        let Some(s) = self
            .tabs
            .current()
            .and_then(|t| self.tabs.sessions.get(t.focus))
        else {
            return;
        };
        let result = if cfg!(target_os = "macos") && m.control && m.alt && key == "\\" {
            // Ctrl-Option-backslash passes the literal Ctrl-backslash through.
            s.send(&[0x1c])
        } else if command && key == "v" {
            let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) else {
                return;
            };
            s.paste(&text)
        } else if command && key == "c" {
            if let Some(text) = s.inspect(|g| g.selection_to_string()) {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            return;
        } else if (m.platform && !pass) || command {
            cx.propagate();
            return;
        } else if let Some(bytes) = sequence(
            k,
            s.inspect(|g| {
                g.mode()
                    .contains(vesper_terminal::rio_vt::crosswords::Mode::APP_CURSOR)
            }),
        ) {
            s.send(&bytes)
        } else {
            return;
        };
        if let Err(e) = result {
            self.error = Some(e.to_string());
            cx.notify();
        } else {
            s.follow();
        }
    }
}

fn sequence(k: &Keystroke, app: bool) -> Option<Vec<u8>> {
    let key = k.key.as_str();
    let mut bytes = match key {
        "enter" | "return" => vec![13],
        "escape" => vec![27],
        "backspace" => vec![127],
        "tab" if k.modifiers.shift => b"\x1b[Z".to_vec(),
        "tab" => vec![9],
        "space" => vec![if k.modifiers.control { 0 } else { 32 }],
        "up" | "down" | "left" | "right" | "home" | "end" => {
            let code = match key {
                "up" => b'A',
                "down" => b'B',
                "right" => b'C',
                "left" => b'D',
                "home" => b'H',
                _ => b'F',
            };
            // Preserve modifiers when a position shortcut is passed to a TUI.
            let m = k.modifiers;
            let modifier = 1 + u8::from(m.shift) + 2 * u8::from(m.alt) + 4 * u8::from(m.control);
            if modifier != 1 {
                return Some(vec![27, b'[', b'1', b';', b'0' + modifier, code]);
            }
            vec![27, if app { b'O' } else { b'[' }, code]
        }
        "delete" => b"\x1b[3~".to_vec(),
        "pageup" => b"\x1b[5~".to_vec(),
        "pagedown" => b"\x1b[6~".to_vec(),
        _ if k.modifiers.control && key.len() == 1 => vec![key.as_bytes()[0] & 31],
        _ => k
            .key_char
            .as_deref()
            .or_else(|| (key.len() == 1).then_some(key))?
            .as_bytes()
            .to_vec(),
    };
    if k.modifiers.alt && k.key_char.as_ref().is_none_or(|c| c.is_ascii()) {
        bytes.insert(0, 27);
    }
    Some(bytes)
}

#[cfg(all(test, feature = "snapshots"))]
mod tests;
