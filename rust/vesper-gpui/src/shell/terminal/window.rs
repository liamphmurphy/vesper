use super::*;
use gpui_component::{Root, Theme, ThemeMode};
use std::time::Duration;

const DEFAULT_WINDOW_SIZE: (f32, f32) = (920., 580.);
const MIN_WINDOW_SIZE: (f32, f32) = (420., 280.);

pub(super) struct TerminalWindow {
    terminal: Entity<Terminal>,
    parent_workspace: WeakEntity<Workspace>,
    handle: WindowHandle<Root>,
    _keys: Subscription,
    _term_observer: Subscription,
}

impl TerminalWindow {
    fn new(
        terminal: Entity<Terminal>,
        parent_workspace: WeakEntity<Workspace>,
        handle: WindowHandle<Root>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let win_handle = w.window_handle();
        let term_keys = terminal.clone();
        let keys = cx.intercept_keystrokes(move |e, w, cx| {
            if w.window_handle() == win_handle {
                term_keys.update(cx, |t, cx| t.window_key(&e.keystroke, w, cx));
            }
        });
        let term_observer = cx.observe(&terminal, |_, _, cx| cx.notify());

        let term_bounds = terminal.clone();
        cx.observe_window_bounds(w, move |_, w, cx| {
            let frame = crate::desktop::Frame::from(w.window_bounds());
            term_bounds.update(cx, |t, cx| {
                if t.preferences.layout.window != Some(frame) {
                    t.preferences.layout.window = Some(frame);
                    cx.emit(LayoutChanged);
                }
            });
        })
        .detach();

        let term_close = terminal.clone();
        w.on_window_should_close(cx, move |w, cx| {
            term_close.update(cx, |t, cx| t.should_close_window(w, cx))
        });

        let term_release = terminal.clone();
        cx.on_release(move |this, cx| {
            let released = this.handle;
            term_release.update(cx, |t, cx| {
                if t.window == Some(released) {
                    t.window = None;
                    t.opening_window = false;
                    let intentional = std::mem::take(&mut t.closing_window);
                    if !intentional && t.is_windowed() {
                        t.visible = false;
                        t.panel = None;
                        t.hide_sessions();
                        cx.emit(LayoutChanged);
                        cx.notify();
                    }
                }
            });
        })
        .detach();

        Self {
            terminal,
            parent_workspace,
            handle,
            _keys: keys,
            _term_observer: term_observer,
        }
    }

    fn command(&mut self, command: toolbar::Command, w: &mut Window, cx: &mut Context<Self>) {
        use toolbar::Command::*;
        match command {
            HostTerminal(action) => {
                self.terminal
                    .update(cx, |term, cx| term.invoke(action, w, cx));
            }
            CloseWindow => {
                let allow = self
                    .terminal
                    .update(cx, |term, cx| term.should_close_window(w, cx));
                if allow {
                    w.remove_window();
                }
            }
            ZoomWindow => w.zoom_window(),
            Minimize => w.minimize_window(),
            Fullscreen => w.toggle_fullscreen(),
            Quit => {
                let safe = self
                    .parent_workspace
                    .upgrade()
                    .is_none_or(|ws| ws.update(cx, |s, cx| s.safe_to_quit(cx)));
                if safe && !host::request_close("quit", cx) {
                    cx.quit();
                }
            }
            InterfaceScale(direction) => {
                let Some(ws) = self.parent_workspace.upgrade() else {
                    return;
                };
                let parent = self.terminal.read(cx).parent_window;
                cx.defer(move |cx| {
                    let _ = parent.update(cx, |_, pw, cx| {
                        ws.update(cx, |s, cx| s.command(InterfaceScale(direction), pw, cx));
                    });
                });
            }
            NewWindow => {
                let Some(ws) = self.parent_workspace.upgrade() else {
                    return;
                };
                let parent = self.terminal.read(cx).parent_window;
                cx.defer(move |cx| {
                    let _ = parent.update(cx, |_, pw, cx| {
                        ws.update(cx, |s, cx| s.new_window(None, pw, cx));
                    });
                });
            }
            Settings => {
                let Some(ws) = self.parent_workspace.upgrade() else {
                    return;
                };
                let parent = self.terminal.read(cx).parent_window;
                cx.defer(move |cx| {
                    let _ = parent.update(cx, |_, pw, cx| {
                        pw.activate_window();
                        ws.update(cx, |s, cx| s.show_route(Route::Settings, pw, cx));
                    });
                });
            }
            _ => {}
        }
    }
}

impl Render for TerminalWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("terminal-window-root")
            .debug_selector(|| "terminal-window-root".into())
            .size_full()
            .bg(rgb(SIDE))
            .on_action(cx.listener(|this, cmd: &toolbar::Command, w, cx| {
                this.command(*cmd, w, cx);
            }))
            .child(self.terminal.clone())
    }
}

impl Terminal {
    pub(super) fn is_windowed(&self) -> bool {
        self.preferences.layout.dock == Dock::Window
    }

    pub(super) fn is_detached(&self) -> bool {
        self.window.is_some() || self.opening_window
    }

    pub(super) fn bind_window(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.window_subs.clear();
        self.window_subs
            .push(cx.observe_window_activation(w, |t, w, cx| {
                if !w.is_window_active() {
                    t.cancel_drag(cx);
                }
                cx.notify();
            }));
        self.window_subs
            .push(cx.on_blur(&self.focus, w, |_, _, cx| cx.notify()));
        self.window_subs
            .push(cx.on_focus(&self.focus, w, |_, _, cx| cx.notify()));
    }

    pub(super) fn hide_sessions(&mut self) {
        self.scroll
            .retain(|id, _| self.tabs.sessions.get(*id).is_some());
        self.unread
            .retain(|id| self.tabs.sessions.get(*id).is_some());
        for tab in self.tabs.items() {
            for id in tab.layout.leaves() {
                if let Some(session) = self.tabs.sessions.get(id) {
                    session.hide();
                }
            }
        }
    }

    pub(super) fn should_close_window(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.closing_window {
            return true;
        }
        if self.tabs.running_all() > 0 {
            self.panel = Some(Panel::CloseWindow);
            self.take_focus(w, cx);
            cx.notify();
            return false;
        }
        self.visible = false;
        self.panel = None;
        self.hide_sessions();
        cx.emit(LayoutChanged);
        cx.notify();
        true
    }

    pub(in crate::shell) fn sync_window_appearance(
        terminal: &Entity<Self>,
        mode: ThemeMode,
        font: Pixels,
        cx: &mut App,
    ) {
        let Some(handle) = terminal.read(cx).window else {
            return;
        };
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, w, cx| {
                Theme::change(mode, Some(w), cx);
                Theme::update(cx, |t| t.font_size = font);
                w.set_rem_size(font);
                w.refresh();
            });
        });
    }

    pub(super) fn ensure_window(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(handle) = self.window {
            if w.window_handle() == handle.into() {
                w.activate_window();
                self.present(w, cx);
            } else {
                self.focus_window_async(cx);
            }
            return;
        }
        if self.opening_window {
            return;
        }
        self.opening_window = true;
        let bounds = self
            .preferences
            .layout
            .window
            .and_then(|f| f.restore_bounds(cx, MIN_WINDOW_SIZE.0, MIN_WINDOW_SIZE.1))
            .unwrap_or_else(|| {
                WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(DEFAULT_WINDOW_SIZE.0), px(DEFAULT_WINDOW_SIZE.1)),
                    cx,
                ))
            });
        let rem = w.rem_size();
        let mode = if palette::dark() {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        };
        let terminal = cx.entity();
        let parent_workspace = self.parent_workspace.clone();
        let result = cx.open_window(
            WindowOptions {
                window_bounds: Some(bounds),
                #[cfg(target_os = "linux")]
                app_id: Some(linux::ID.to_owned()),
                window_min_size: Some(size(px(MIN_WINDOW_SIZE.0), px(MIN_WINDOW_SIZE.1))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Vesper Terminal".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(14.), px(15.))),
                }),
                ..Default::default()
            },
            move |w, cx| {
                Theme::change(mode, Some(w), cx);
                w.set_rem_size(rem);
                let handle = w
                    .window_handle()
                    .downcast::<Root>()
                    .expect("terminal window root");
                let view = cx.new(|cx| {
                    TerminalWindow::new(terminal.clone(), parent_workspace, handle, w, cx)
                });
                terminal.update(cx, |t, cx| {
                    t.opening_window = false;
                    if t.visible && t.is_windowed() {
                        t.window = Some(handle);
                        t.bind_window(w, cx);
                        if std::mem::take(&mut t.pending_picker) {
                            t.act(TerminalAction::Picker, w, cx);
                        } else {
                            t.present(w, cx);
                        }
                    } else {
                        t.closing_window = true;
                        w.remove_window();
                    }
                });
                cx.new(|cx| Root::new(view, w, cx))
            },
        );
        cx.spawn(async move |weak, cx| match result.await {
            Ok(handle) => {
                let should_close = weak
                    .update(cx, |t, _| {
                        t.opening_window = false;
                        if t.visible && t.is_windowed() {
                            t.window = Some(handle);
                            false
                        } else {
                            t.closing_window = true;
                            true
                        }
                    })
                    .unwrap_or(true);
                if should_close {
                    let _ = handle.update(cx, |_, w, _| w.remove_window());
                } else {
                    let _ = handle.update(cx, |_, w, cx| {
                        w.activate_window();
                        let _ = weak.update(cx, |t, cx| {
                            if t.panel.is_none() {
                                t.take_focus(w, cx);
                            }
                            cx.notify();
                        });
                    });
                }
            }
            Err(_) => {
                let _ = weak.update(cx, |t, cx| {
                    t.opening_window = false;
                    let fallback = t.preferences.layout.last_dock();
                    t.preferences.layout.set_dock(fallback);
                    t.error = Some("Could not open a separate terminal window.".into());
                    cx.emit(LayoutChanged);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(super) fn focus_window_async(&self, cx: &mut Context<Self>) {
        let Some(handle) = self.window else {
            return;
        };
        cx.spawn(async move |weak, cx| {
            let _ = handle.update(cx, |_, w, cx| {
                w.activate_window();
                let _ = weak.update(cx, |t, cx| {
                    if std::mem::take(&mut t.pending_picker) {
                        t.act(TerminalAction::Picker, w, cx);
                    } else {
                        t.present(w, cx);
                    }
                });
            });
        })
        .detach();
    }

    pub(in crate::shell) fn close_window_async(&mut self, cx: &mut Context<Self>) {
        let Some(handle) = self.window.take() else {
            return;
        };
        self.opening_window = false;
        self.closing_window = true;
        cx.spawn(async move |weak, cx| {
            let _ = handle.update(cx, |_, w, _| w.remove_window());
            let _ = weak.update(cx, |t, _| {
                if t.window.is_none() {
                    t.closing_window = false;
                }
            });
        })
        .detach();
    }

    pub(super) fn activate_parent_async(&self, restore_focus: bool, cx: &mut Context<Self>) {
        let parent = self.parent_window;
        cx.spawn(async move |weak, cx| {
            let _ = parent.update(cx, |_, w, cx| {
                w.activate_window();
                let _ = weak.update(cx, |t, cx| {
                    t.bind_window(w, cx);
                    if restore_focus && let Some(prev) = t.previous.take() {
                        w.focus(&prev, cx);
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    pub(super) fn reattach_parent_async(&self, cx: &mut Context<Self>) {
        let parent = self.parent_window;
        cx.spawn(async move |weak, cx| {
            // Let the detached window finish tearing down if needed, then re-bind on parent.
            cx.background_executor()
                .timer(Duration::from_millis(0))
                .await;
            let _ = parent.update(cx, |_, w, cx| {
                w.activate_window();
                let _ = weak.update(cx, |t, cx| {
                    t.bind_window(w, cx);
                    if t.visible && !t.is_windowed() {
                        t.present(w, cx);
                    }
                });
            });
        })
        .detach();
    }

    pub(super) fn window_key(&mut self, k: &Keystroke, w: &mut Window, cx: &mut Context<Self>) {
        let focused = self.focus.is_focused(w);
        if k.modifiers.modified() {
            let chord = k.unparse(cx.platform_info().os);
            if let Some(i) = self
                .preferences
                .profiles
                .iter()
                .position(|p| p.shortcut == chord)
                && !(focused && self.preferences.passthrough)
            {
                self.launch_profile(i, w, cx);
                cx.stop_propagation();
                return;
            }
            if let Some(action) = Shortcut::ALL.into_iter().find(|&a| {
                (a != Shortcut::Maximize || focused || self.preferences.has_custom_key(a))
                    && self.preferences.binding(a) == chord
            }) {
                if focused && self.preferences.passthrough {
                    self.key(k, true, w, cx);
                    return;
                }
                self.invoke(action, w, cx);
                cx.stop_propagation();
                return;
            }
        }
        if self.visible {
            self.key(k, false, w, cx);
        }
    }

    #[cfg(test)]
    pub(super) fn window_handle(&self) -> Option<WindowHandle<Root>> {
        self.window
    }
}
