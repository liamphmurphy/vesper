use super::*;
use gpui_kit_assets::IconName as Glyph;
use std::{cell::Cell, rc::Rc};
use style::{BLUE, GREEN, LINE, ORANGE, RED, SELECTED, VIOLET};

pub(super) const COLORS: [u32; 4] = [GREEN, ORANGE, VIOLET, RED];

#[derive(Clone)]
struct DragTab(usize, String);
impl Render for DragTab {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .bg(rgb(SELECTED))
            .text_color(rgb(TEXT))
            .child(self.1.clone())
    }
}
#[derive(Clone)]
struct Divider(Vec<bool>);
impl Render for Divider {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

fn icon(
    cx: &Context<Terminal>,
    label: &'static str,
    glyph: Glyph,
    action: TerminalAction,
) -> Button {
    tool(label, style::icon(glyph, MUTED, 16.))
        .w(px(28.))
        .h(px(28.))
        .on_click(cx.listener(move |t, _, w, cx| t.act(action, w, cx)))
}

pub(super) fn button(
    cx: &Context<Terminal>,
    label: &'static str,
    action: TerminalAction,
) -> Button {
    Button::new(label)
        .small()
        .ghost()
        .label(label)
        .on_click(cx.listener(move |t, _, w, cx| t.act(action, w, cx)))
}

impl Terminal {
    fn header(&self, w: &Window, cx: &Context<Self>) -> Div {
        use TerminalAction::*;
        let windowed = self.is_windowed();
        let compact = w.rem_size() > px(21.)
            || w.viewport_size().width < px(if windowed { 540. } else { 650. })
            || (!windowed
                && !self.maximized
                && self.preferences.layout.frame(self.area()).width < 540.);
        let tabs = div()
            .id("host-tab-strip")
            .flex_shrink(1.)
            .min_w_0()
            .overflow_x_scroll()
            .track_scroll(&self.strip)
            .flex()
            .items_center()
            .gap_1()
            .children(self.tabs.items().iter().enumerate().map(|(i, tab)| {
                let active = i == self.tabs.index();
                let title = tab.title(&self.tabs.sessions);
                let ids = tab.layout.leaves();
                let exited = ids
                    .iter()
                    .any(|id| self.tabs.sessions.get(*id).unwrap().status() != Status::Running);
                let unread = ids.iter().any(|id| self.unread.contains(id));
                div()
                    .id(("host-tab", tab.id))
                    .debug_selector(move || format!("host-tab-{i}"))
                    .tab_index(0)
                    .role(Role::Tab)
                    .aria_selected(active)
                    .aria_label(tab.launch.label())
                    .focus(|v| v.border_2().border_color(rgb(BLUE)))
                    .h(px(if compact { 36. } else { 29. }))
                    .flex_none()
                    .max_w(px(if compact { 200. } else { 230. }))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|v| v.bg(rgb(style::HOVER)))
                    .when(active, |v| {
                        v.bg(rgb(SELECTED)).font_weight(FontWeight::SEMIBOLD)
                    })
                    .child(style::icon(
                        if unread && !exited {
                            Glyph::CircleDot
                        } else if tab.pinned {
                            Glyph::Pin
                        } else {
                            Glyph::Monitor
                        },
                        tab.color
                            .map_or(if active || unread { GREEN } else { MUTED }, |i| COLORS[i]),
                        14.,
                    ))
                    .child(div().max_w(px(136.)).truncate().child(tab.launch.label()))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(rgb(MUTED))
                            .child(format!("· {title}")),
                    )
                    .when(exited, |v| {
                        v.child(div().text_color(rgb(ORANGE)).child("Ended"))
                    })
                    .on_click(cx.listener(move |term, _, w, cx| term.act(Select(i), w, cx)))
                    .on_drag(DragTab(tab.id, title), |drag, _, _, cx| {
                        cx.new(|_| drag.clone())
                    })
                    .on_drop(cx.listener(move |term, drag: &DragTab, w, cx| {
                        if let Some(from) = term.tabs.items().iter().position(|t| t.id == drag.0) {
                            term.tabs.reorder(from, i);
                            term.present(w, cx);
                        }
                    }))
            }));
        div()
            .flex_none()
            .h(px(if windowed {
                if compact { 46. } else { 42. }
            } else if compact {
                44.
            } else {
                36.
            }))
            .px_2()
            .when(windowed && cfg!(target_os = "macos"), |v| v.pl(px(76.)))
            .bg(rgb(SURFACE))
            .border_b_1()
            .border_color(rgb(LINE))
            .flex()
            .items_center()
            .when(windowed && cfg!(target_os = "macos"), |v| {
                v.child(div().flex_none().w(px(1.)).h(px(18.)).mr_2().bg(rgb(LINE)))
            })
            .child(tabs)
            .child(div().flex_none().w(px(6.)))
            .child(icon(cx, "New host tab", Glyph::Plus, New))
            .child(icon(
                cx,
                "Terminal destinations",
                Glyph::ChevronDown,
                Picker,
            ))
            .child(if windowed {
                div()
                    .id("terminal-window-drag")
                    .debug_selector(|| "terminal-window-drag".into())
                    .h_full()
                    .flex_1()
                    .min_w(px(24.))
                    .on_mouse_down(MouseButton::Left, |e, w, _| {
                        if e.click_count == 2 {
                            w.zoom_window();
                        } else {
                            w.start_window_move();
                        }
                    })
                    .into_any_element()
            } else {
                self.grip(cx).into_any_element()
            })
            .child(self.position_control(cx))
            .when(!compact, |v| {
                v.child(icon(cx, "Split right", Glyph::Columns2, Split(false)))
                    .child(icon(cx, "Split down", Glyph::Rows2, Split(true)))
            })
            .child(icon(cx, "Terminal actions", Glyph::Ellipsis, Menu))
            .when(windowed, |v| {
                v.child(if compact {
                    tool(
                        "Dock terminal in Vesper",
                        style::icon(Glyph::PanelBottom, BLUE, 16.),
                    )
                    .debug_selector(|| "dock-terminal".into())
                    .w(px(28.))
                    .h(px(28.))
                    .on_click(cx.listener(|t, _, w, cx| t.act(DockBack, w, cx)))
                } else {
                    Button::new("dock-terminal")
                        .debug_selector(|| "dock-terminal".into())
                        .small()
                        .icon(style::icon(Glyph::PanelBottom, BLUE, 14.))
                        .label("Dock")
                        .tooltip("Dock terminal in Vesper")
                        .on_click(cx.listener(|t, _, w, cx| t.act(DockBack, w, cx)))
                })
            })
            .when(!windowed, |v| {
                v.child(if self.maximized {
                    icon(cx, "Restore terminal", Glyph::Minimize, Maximize)
                } else {
                    icon(cx, "Maximize terminal", Glyph::Maximize, Maximize)
                })
                .child(icon(cx, "Hide terminal", Glyph::Minus, Hide))
            })
    }

    fn pane(&self, pane: &Pane, path: Vec<bool>, w: &Window, cx: &Context<Self>) -> AnyElement {
        match pane {
            Pane::Shell(id) => self.shell(*id, !path.is_empty(), w, cx),
            Pane::Split {
                down,
                fraction,
                first,
                second,
            } => {
                let mut left = path.clone();
                left.push(false);
                let mut right = path.clone();
                right.push(true);
                let down = *down;
                let selector = format!("host-divider-{path:?}");
                let divider = div()
                    .debug_selector(move || selector)
                    .id(SharedString::from(format!("split-{path:?}")))
                    .flex_none()
                    .bg(rgb(BORDER))
                    .when(down, |v| {
                        v.h(px(5.)).w_full().cursor(CursorStyle::ResizeUpDown)
                    })
                    .when(!down, |v| {
                        v.w(px(5.)).h_full().cursor(CursorStyle::ResizeLeftRight)
                    })
                    .hover(|v| v.bg(rgb(BLUE)))
                    .on_drag(Divider(path.clone()), |d, _, _, cx| cx.new(|_| d.clone()));
                div()
                    .size_full()
                    .min_w_0()
                    .min_h_0()
                    .flex()
                    .when(down, |v| v.flex_col())
                    .child(
                        div()
                            .flex_none()
                            .when(down, |v| v.h(relative(*fraction)).w_full())
                            .when(!down, |v| v.w(relative(*fraction)).h_full())
                            .child(self.pane(first, left, w, cx)),
                    )
                    .child(divider)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .child(self.pane(second, right, w, cx)),
                    )
                    .on_drag_move(cx.listener(move |term, e: &DragMoveEvent<Divider>, _, cx| {
                        if e.drag(cx).0 != path {
                            return;
                        }
                        let delta = e.event.position - e.bounds.origin;
                        let (pos, total, min) = if down {
                            (delta.y, e.bounds.size.height, 50.)
                        } else {
                            (delta.x, e.bounds.size.width, 100.)
                        };
                        let limit = (min / f32::from(total)).min(0.5);
                        if let Some(tab) = term.tabs.current_mut() {
                            tab.layout
                                .resize(&path, (pos / total).clamp(limit, 1. - limit));
                            cx.notify();
                        }
                    }))
                    .into_any_element()
            }
        }
    }

    fn shell(&self, id: SessionId, split: bool, w: &Window, cx: &Context<Self>) -> AnyElement {
        let session = self.tabs.sessions.get(id).unwrap();
        let focused =
            self.tabs.current().is_some_and(|t| t.focus == id) && self.focus.is_focused(w);
        let bounds = Rc::new(Cell::new(Bounds::default()));
        let drag = bounds.clone();
        let area = bounds.clone();
        let view = cx.entity();
        let scale = f32::from(w.rem_size()) / 16.;
        let status = match session.status() {
            Status::Running => None,
            Status::Failed(e) => Some(e),
            Status::Exited { code, signal } => Some(format!(
                "Exited · {}",
                signal.unwrap_or_else(|| code.to_string())
            )),
        };
        div()
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .bg(rgb(SIDE))
            .when(split, |v| {
                v.border_1()
                    .border_color(rgb(if focused { BLUE } else { LINE }))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |term, _, w, cx| {
                    if let Some(tab) = term.tabs.current_mut() {
                        tab.focus = id;
                    }
                    term.take_focus(w, cx);
                    cx.notify();
                }),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .cursor_text()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |term, e: &MouseDownEvent, _, _| {
                            let (x, y) = paint::cell(bounds.get(), e.position, scale);
                            if let Some(s) = term.tabs.sessions.get(id) {
                                s.select(x, y, false);
                            }
                        }),
                    )
                    .on_mouse_move(cx.listener(move |term, e: &MouseMoveEvent, _, _| {
                        if e.dragging()
                            && term.tabs.current().is_some_and(|t| t.focus == id)
                            && let Some(s) = term.tabs.sessions.get(id)
                        {
                            let (x, y) = paint::cell(drag.get(), e.position, scale);
                            s.select(x, y, true);
                        }
                    }))
                    .on_scroll(cx.listener(move |term, e: &ScrollEvent, _, cx| {
                        let delta =
                            f32::from(e.delta.pixel_delta(px(20. * scale)).y) / (20. * scale);
                        let remainder = term.scroll.entry(id).or_default();
                        *remainder += delta;
                        let lines = remainder.trunc() as i32;
                        *remainder -= lines as f32;
                        if lines != 0
                            && let Some(s) = term.tabs.sessions.get(id)
                        {
                            s.scroll(lines);
                        }
                        cx.stop_propagation();
                    }))
                    .child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, _, w, cx| {
                                area.set(bounds);
                                if let Some(frame) = view
                                    .read(cx)
                                    .tabs
                                    .sessions
                                    .get(id)
                                    .and_then(|s| paint::snapshot(s, bounds, focused, w))
                                {
                                    frame.paint(bounds.origin, w, cx);
                                }
                            },
                        )
                        .size_full(),
                    ),
            )
            .when_some(status, |v, text| {
                v.child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .bg(rgb(SURFACE))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(rgb(ORANGE))
                                .child(text),
                        )
                        .child(
                            Button::new(SharedString::from(format!("restart-{id:?}")))
                                .small()
                                .label(if self.tabs.sessions.destination(id).is_some() {
                                    "Restart"
                                } else {
                                    "Reconnect"
                                })
                                .on_click(cx.listener(move |term, _, w, cx| {
                                    if let Some(tab) = term.tabs.current_mut() {
                                        tab.focus = id;
                                    }
                                    term.act(TerminalAction::Restart, w, cx);
                                })),
                        ),
                )
            })
            .into_any_element()
    }

    fn panel(&self, panel: &Panel, cx: &Context<Self>) -> AnyElement {
        use TerminalAction::*;
        let root = div()
            .id("terminal-options")
            .w_full()
            .max_w(px(432.))
            .max_h(relative(1.))
            .rounded_lg()
            .border_1()
            .border_color(rgb(BORDER))
            .overflow_y_scroll()
            .bg(rgb(SURFACE))
            .p_2()
            .flex()
            .flex_col()
            .gap_2();
        let options = match panel {
            Panel::Confirm(target) => {
                let title = self.tabs.current().unwrap().title(&self.tabs.sessions);
                let n = self.tabs.running(target);
                let scope = if target.panes.len() > 1 {
                    "tab"
                } else {
                    "pane"
                };
                let remote = self
                    .tabs
                    .current()
                    .is_some_and(|t| t.launch.local().is_none());
                let consequence = match n {
                    1.. if remote => "Closing disconnects these panes and discards local scrollback. Remote programs may continue running.".to_owned(),
                    0 => "The shell has exited. Closing discards its scrollback.".to_string(),
                    1 => "Closing will stop the running shell and discard scrollback.".to_string(),
                    _ => format!(
                        "Closing will stop {n} running shells and discard their scrollback."
                    ),
                };
                root.child(div().font_weight(FontWeight::SEMIBOLD).child(format!(
                    "Close {scope} in {} · {title}?",
                    self.tabs.current().unwrap().launch.label()
                )))
                .child(consequence)
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .justify_end()
                        .child(button(cx, "Cancel", Cancel))
                        .child(
                            button(
                                cx,
                                if remote {
                                    "Disconnect and close"
                                } else {
                                    "Terminate and close"
                                },
                                Confirm,
                            )
                            .danger(),
                        ),
                )
            }
            Panel::CloseWindow => {
                let running = self.tabs.running_all() as i64;
                let tab_count = self.tabs.items().len() as i64;
                let summary = if running == 1 {
                    format!(
                        "{} is still running. Dock it back into Vesper to keep it alive, or close the window to stop local shells and disconnect remote sessions.",
                        style::count(running, "shell", "shells")
                    )
                } else {
                    format!(
                        "{} are still running across {}. Dock them back into Vesper to keep them alive, or close the window to stop local shells and disconnect remote sessions.",
                        style::count(running, "shell", "shells"),
                        style::count(tab_count, "tab", "tabs")
                    )
                };
                root.debug_selector(|| "terminal-close-window-confirm".into())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(style::tile(Glyph::TriangleAlert, ORANGE, 28.))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Close terminal window?"),
                            ),
                    )
                    .child(div().text_color(rgb(MUTED)).child(summary))
                    .child(
                        div()
                            .pt_1()
                            .border_t_1()
                            .border_color(rgb(LINE))
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .justify_end()
                            .child(button(cx, "Cancel", Cancel))
                            .child(
                                Button::new("dock-in-vesper")
                                    .debug_selector(|| "dock-in-vesper".into())
                                    .small()
                                    .primary()
                                    .label("Dock in Vesper")
                                    .on_click(cx.listener(|t, _, w, cx| t.act(DockBack, w, cx))),
                            )
                            .child(
                                Button::new("stop-and-close")
                                    .debug_selector(|| "stop-and-close".into())
                                    .small()
                                    .danger()
                                    .label("Stop & close")
                                    .on_click(
                                        cx.listener(|t, _, w, cx| t.act(CloseWindowNow, w, cx)),
                                    ),
                            ),
                    )
            }
            Panel::Menu => {
                let pin = if self.tabs.current().is_some_and(|t| t.pinned) {
                    "Unpin tab"
                } else {
                    "Pin tab"
                };
                let single = self
                    .tabs
                    .current()
                    .is_none_or(|t| matches!(t.layout, Pane::Shell(_)));
                root.when_some(self.tabs.current(), |v, tab| v.child(tab.launch.label()))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(button(cx, "Destinations…", Picker))
                            .child(
                                Button::new("edit-selection")
                                    .small()
                                    .ghost()
                                    .label("Open selected file in editor")
                                    .on_click(cx.listener(|t, _, w, cx| t.edit_selection(w, cx))),
                            )
                            .child(button(cx, "Rename tab", Rename))
                            .child(button(cx, pin, Pin))
                            .child(button(cx, "Cycle tab color", Color))
                            .child(button(cx, "Split right", Split(false)))
                            .child(button(cx, "Split down", Split(true)))
                            .child(button(cx, "Next pane", NextPane(false)).disabled(single))
                            .child(button(cx, "Swap with next pane", Swap).disabled(single))
                            .child(
                                button(cx, "Reopen closed tab", Reopen)
                                    .disabled(!self.tabs.can_reopen()),
                            )
                            .child(button(cx, "Close pane", Close(false)).disabled(single))
                            .child(button(cx, "Close tab", Close(true)))
                            .child(button(cx, "Cancel", Cancel)),
                    )
            }
            Panel::Edit {
                rename: false,
                field,
                ..
            } => return self.destination_view(field, cx),
            Panel::Edit { field, .. } => root.child(
                div()
                    .flex()
                    .gap_1()
                    .child(div().flex_1().min_w_0().child(Input::new(field).small()))
                    .child(button(cx, "Save", Apply))
                    .child(button(cx, "Cancel", Cancel)),
            ),
            Panel::Profile(f) => return f.render(cx),
            Panel::Step(target) => {
                let dest = target.clone();
                root.child(format!("Step into {}?",target.label()))
                    .child("This shell can change the same files as the running agent. The agent keeps working. The connection ends when this turn stops.")
                    .child(div().flex().gap_2().child(button(cx,"Cancel",Cancel)).child(Button::new("step-into").small().primary().label("Open shared checkout")
                        .on_click(cx.listener(move|t,_,w,cx|{t.open_launch(t.remote_launch(&dest),w,cx);}))))
            }
            Panel::Checkout(path) => {
                let dir = path.clone();
                root.child("Open checkout folder in Terminal?")
                    .child(
                        div()
                            .font_family("Menlo")
                            .text_color(rgb(MUTED))
                            .child(path.display().to_string()),
                    )
                    .child("This checkout is outside your remembered folders. Opening it starts a local shell there.")
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(button(cx, "Cancel", Cancel))
                            .child(
                                Button::new("open-checkout-confirm")
                                    .debug_selector(|| "open-checkout-confirm".into())
                                    .small()
                                    .primary()
                                    .label("Open in Terminal")
                                    .on_click(cx.listener(move |t, _, w, cx| {
                                        let launch = local::checkout(&dir).and_then(|cwd| {
                                            local::host().map(|mut h| {
                                                h.cwd = cwd;
                                                h.into()
                                            })
                                        });
                                        t.open_launch(launch, w, cx);
                                    })),
                            ),
                    )
            }
            Panel::Lazy(remove) => {
                let remove = *remove;
                root.child(if remove{"Remove the isolated LazyVim profile? Its configuration moves to a backup. Plugin data is retained."}else{"Download LazyVim/starter from GitHub into vesper-lazyvim? Neovim installs plugins on first launch. Your existing configuration stays separate."})
                    .child(div().flex().gap_2().child(button(cx,"Cancel",Cancel)).child(Button::new("confirm-lazy").small().when(remove,|b|b.danger()).when(!remove,|b|b.primary())
                        .label(if remove{"Remove profile"}else{"Download starter"}).on_click(cx.listener(move|t,_,_,cx|t.lazy_confirm(remove,cx)))))
            }
        };
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .p_2()
            .child(options)
            .into_any_element()
    }
}

impl Render for Terminal {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus.contains_focused(w, cx);
        let windowed = self.is_windowed();
        div()
            .id("host-terminal")
            .debug_selector(|| "host-terminal".into())
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .min_h_0()
            .overflow_hidden()
            .text_color(rgb(TEXT))
            .text_size(rems(0.8125))
            .bg(rgb(SIDE))
            .when(!windowed, |v| {
                v.border_t_2()
                    .border_color(rgb(if focused { BLUE } else { BORDER }))
            })
            .relative()
            .when(!self.maximized && !windowed, |v| {
                match self.area().effective(self.preferences.layout.dock) {
                    Dock::Bottom => v.pt(px(6.)),
                    Dock::Left => v.pr(px(6.)),
                    Dock::Right => v.pl(px(6.)),
                    Dock::Floating => v.rounded(px(13.)).p(px(6.)),
                    Dock::Window => v,
                }
            })
            .child(self.header(w, cx))
            .when_some(self.error.clone(), |v, error| {
                v.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .bg(rgb(style::NEGATIVE))
                        .child(div().flex_1().min_w_0().child(error))
                        .child(
                            Button::new("dismiss-error")
                                .small()
                                .ghost()
                                .label("Dismiss")
                                .on_click(cx.listener(|t, _, w, cx| {
                                    t.error = None;
                                    if t.panel.is_none() && t.tabs.current().is_none() {
                                        t.act(TerminalAction::Hide, w, cx);
                                    }
                                    cx.notify();
                                })),
                        ),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .map(|body| match &self.panel {
                        Some(panel) => body.child(self.panel(panel, cx)),
                        None => match self.tabs.current() {
                            Some(tab) => body.child(self.pane(&tab.layout, vec![], w, cx)),
                            None => body.child(button(cx, "Start host shell", TerminalAction::New)),
                        },
                    }),
            )
            .when_some(
                self.tabs
                    .current()
                    .and_then(|tab| self.tabs.sessions.get(tab.focus)),
                |v, s| {
                    let size = s.size();
                    let tab = self.tabs.current().unwrap();
                    let label = tab.launch.label();
                    let detail = if s.connecting() {
                        "Connecting…".to_owned()
                    } else if let Some(host) = tab.launch.local() {
                        format!(
                            "Started in {}",
                            if host.cwd == host.home {
                                "~".into()
                            } else {
                                host.cwd.display().to_string()
                            }
                        )
                    } else if s.status() != Status::Running {
                        "Disconnected".into()
                    } else {
                        "".into()
                    };
                    v.child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_3()
                            .py_1()
                            .bg(rgb(style::CHROME))
                            .border_t_1()
                            .border_color(rgb(LINE))
                            .text_color(rgb(MUTED))
                            .text_size(rems(0.75))
                            .child(style::icon(Glyph::Monitor, GREEN, 13.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(format!("{label}  {detail}")),
                            )
                            .child(format!("{} × {}", size.cols, size.rows)),
                    )
                },
            )
            .when(!self.maximized && !windowed, |v| {
                v.children(self.resize_handles(cx))
            })
    }
}
