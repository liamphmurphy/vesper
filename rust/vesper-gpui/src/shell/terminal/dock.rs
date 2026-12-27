use super::layout::{Area, Handle, Layout, Rect};
use super::*;
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit_assets::IconName as Glyph;

#[derive(Clone, Copy)]
pub(super) struct Drag {
    handle: Handle,
    start: Point<Pixels>,
    original: Layout,
    candidate: Option<Layout>,
}

fn positioned(rect: Rect) -> Div {
    div()
        .absolute()
        .left(px(rect.x))
        .top(px(rect.y))
        .w(px(rect.width))
        .h(px(rect.height))
}

impl Terminal {
    fn effective_layout(&self) -> Layout {
        match self.drag {
            Some(Drag {
                handle: Handle::Edge(..),
                candidate: Some(layout),
                ..
            }) => layout,
            _ => self.preferences.layout,
        }
    }

    pub(super) fn area(&self) -> Area {
        self.area.get()
    }

    pub(in crate::shell) fn place(&mut self, dock: Dock, w: &mut Window, cx: &mut Context<Self>) {
        let was_windowed = self.is_windowed();
        self.preferences.layout.set_dock(dock);
        self.drag = None;
        self.maximized = false;
        self.panel = None;
        if dock == Dock::Window {
            if !self.visible {
                self.toggle(w, cx);
            } else {
                cx.emit(LayoutChanged);
                self.ensure_window(w, cx);
                cx.notify();
            }
            return;
        }
        if was_windowed && self.is_detached() {
            self.visible = true;
            self.close_window_async(cx);
            self.reattach_parent_async(cx);
            cx.emit(LayoutChanged);
            cx.notify();
        } else if !self.visible {
            self.toggle(w, cx);
        } else {
            self.take_focus(w, cx);
            cx.emit(LayoutChanged);
            cx.notify();
        }
    }

    pub(super) fn position_control(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let owner = cx.weak_entity();
        let current = self.preferences.layout.dock;
        let glyph = match current {
            Dock::Bottom => Glyph::PanelBottom,
            Dock::Left => Glyph::PanelLeft,
            Dock::Right => Glyph::PanelRight,
            Dock::Floating => Glyph::PictureInPicture2,
            Dock::Window => Glyph::ExternalLink,
        };
        tool("Terminal position", style::icon(glyph, style::BLUE, 16.))
            .w(px(28.))
            .h(px(28.))
            .dropdown_menu(move |mut menu, _, _| {
                for dock in Dock::ALL {
                    let owner = owner.clone();
                    menu = menu.item(
                        PopupMenuItem::new(dock.label())
                            .checked(current == dock)
                            .on_click(move |_, w, cx| {
                                let _ = owner.update(cx, |term, cx| term.place(dock, w, cx));
                            }),
                    );
                }
                let owner = owner.clone();
                menu.separator()
                    .item(PopupMenuItem::new("Reset size").on_click(move |_, w, cx| {
                        let _ = owner.update(cx, |term, cx| term.invoke(Shortcut::Reset, w, cx));
                    }))
            })
    }

    pub(super) fn grip(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        div()
            .id("move-terminal")
            .debug_selector(|| "move-terminal".into())
            .h_full()
            .flex_1()
            .min_w(px(26.))
            .flex()
            .items_center()
            .justify_center()
            .cursor(CursorStyle::OpenHand)
            .child(style::icon(Glyph::GripHorizontal, style::SOFT, 16.))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|t, e, w, cx| t.begin(Handle::Move, e, w, cx)),
            )
    }

    fn begin(
        &mut self,
        handle: Handle,
        e: &MouseDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        self.take_focus(w, cx);
        if e.click_count == 2 {
            if handle == Handle::Move {
                self.act(TerminalAction::Maximize, w, cx);
            } else {
                self.invoke(Shortcut::Reset, w, cx);
            }
        } else if !self.maximized {
            self.drag = Some(Drag {
                handle,
                start: e.position,
                original: self.preferences.layout,
                candidate: None,
            });
            cx.notify();
        }
    }

    pub(super) fn cancel_drag(&mut self, cx: &mut Context<Self>) {
        if self.drag.take().is_some() {
            cx.emit(LayoutChanged);
            cx.notify();
        }
    }

    fn motion(&mut self, position: Point<Pixels>, alt: bool, cx: &mut Context<Self>) {
        let Some(drag) = self.drag else { return };
        let area = self.area();
        let diff = position - drag.start;
        let (dx, dy) = (f32::from(diff.x), f32::from(diff.y));
        if dx.abs() + dy.abs() < 4. && drag.candidate.is_none() {
            return;
        }
        let mut candidate = drag.original;
        if drag.handle == Handle::Move {
            let local = position - self.origin.get();
            let (x, y) = (f32::from(local.x), f32::from(local.y));
            candidate.dock = if alt {
                Dock::Floating
            } else {
                area.target(x, y)
            };
            if candidate.dock == Dock::Floating {
                if drag.original.dock == Dock::Floating {
                    let original = drag.original.frame(area);
                    candidate.move_to(area, original.x + dx, original.y + dy);
                } else {
                    let frame = candidate.frame(area);
                    candidate.move_to(area, x - frame.width / 2., y - 20.);
                }
            }
        } else {
            candidate.resize(area, drag.handle, dx, dy);
        }
        self.drag = Some(Drag {
            candidate: Some(candidate),
            ..drag
        });
        cx.emit(LayoutChanged);
        cx.notify();
    }

    fn finish(&mut self, cx: &mut Context<Self>) {
        if let Some(drag) = self.drag.take() {
            let next = drag.candidate.unwrap_or(drag.original);
            self.preferences.layout = next;
            self.preferences.layout.set_dock(next.dock);
            cx.emit(LayoutChanged);
            cx.notify();
        }
    }

    pub(super) fn resize_handles(&self, cx: &Context<Self>) -> Vec<AnyElement> {
        let dock = self.area().effective(self.preferences.layout.dock);
        let edges: &[(i8, i8)] = match dock {
            Dock::Left => &[(1, 0)],
            Dock::Right => &[(-1, 0)],
            Dock::Bottom => &[(0, -1)],
            Dock::Floating => &[
                (0, 1),
                (0, -1),
                (-1, 0),
                (1, 0),
                (-1, -1),
                (-1, 1),
                (1, -1),
                (1, 1),
            ],
            Dock::Window => &[],
        };
        edges
            .iter()
            .map(|&(h, v)| {
                let cursor = match (h, v) {
                    (0, _) => CursorStyle::ResizeUpDown,
                    (_, 0) => CursorStyle::ResizeLeftRight,
                    _ if h == v => CursorStyle::ResizeUpLeftDownRight,
                    _ => CursorStyle::ResizeUpRightDownLeft,
                };
                let corner = h != 0 && v != 0;
                let thickness = if corner { 12. } else { 6. };
                div()
                    .absolute()
                    .id(("host-edge", ((h + 1) * 3 + v + 1) as usize))
                    .debug_selector(move || {
                        if dock == Dock::Floating {
                            format!("host-edge-{h}-{v}")
                        } else {
                            "host-resize".into()
                        }
                    })
                    .when(h < 0, |d| d.left_0())
                    .when(h > 0, |d| d.right_0())
                    .when(v < 0, |d| d.top_0())
                    .when(v > 0, |d| d.bottom_0())
                    .when(h == 0, |d| d.left_0().right_0())
                    .when(v == 0, |d| d.top_0().bottom_0())
                    .when(h != 0, |d| d.w(px(thickness)))
                    .when(v != 0, |d| d.h(px(thickness)))
                    .cursor(cursor)
                    .occlude()
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(dock != Dock::Floating, |d| {
                        d.bg(rgb(SURFACE)).child(
                            div()
                                .rounded_full()
                                .bg(rgb(style::SOFT))
                                .w(px(if h == 0 { 38. } else { 3. }))
                                .h(px(if h == 0 { 3. } else { 38. })),
                        )
                    })
                    .hover(|v| v.bg(rgb(style::BLUE).opacity(0.55)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |t, e, w, cx| t.begin(Handle::Edge(h, v), e, w, cx)),
                    )
                    .into_any_element()
            })
            .collect()
    }

    fn preview(&self, area: Area) -> Option<Div> {
        let Drag {
            handle: Handle::Move,
            candidate: Some(next),
            ..
        } = self.drag?
        else {
            return None;
        };
        let mut preview = div().absolute().inset_0().child(
            positioned(next.frame(area))
                .border_2()
                .border_color(rgb(style::BLUE))
                .bg(rgb(style::BLUE).opacity(0.18))
                .rounded_lg(),
        );
        for target in Dock::DOCKED {
            if area.effective(target) != target {
                continue;
            }
            let (x, y) = match target {
                Dock::Bottom => (area.width / 2., area.height - 28.),
                Dock::Left => (58., area.height / 2.),
                Dock::Right => (area.width - 58., area.height / 2.),
                Dock::Floating | Dock::Window => (area.width / 2., area.height / 2.),
            };
            preview = preview.child(
                div()
                    .absolute()
                    .left(px(x - 48.))
                    .top(px(y - 16.))
                    .w(px(96.))
                    .h(px(32.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_lg()
                    .shadow_md()
                    .bg(rgb(SURFACE))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .when(next.dock == target, |d| {
                        d.bg(rgb(style::SELECTED))
                            .border_2()
                            .border_color(rgb(style::BLUE))
                    })
                    .child(target.label()),
            );
        }
        Some(preview)
    }
}

// The shell uses the same resolved frame for chat measurement and rendering.
// A drag preview leaves both the terminal and the document mounted until drop.
impl Workspace {
    pub(in crate::shell) fn terminal_space(
        &self,
        width: f32,
        height: f32,
        columns: f32,
        cx: &App,
    ) -> (f32, f32) {
        let term = self.terminal.read(cx);
        let area = Area {
            width: width.max(1.),
            height: height.max(1.),
            document_min: columns * 390. * self.interface_scale.max(1.),
        };
        term.area.set(area);
        if !term.visible || term.maximized {
            return (width, height);
        }
        let layout = term.effective_layout();
        let rect = layout.frame(area);
        match area.effective(layout.dock) {
            Dock::Left | Dock::Right => (width - rect.width, height),
            Dock::Bottom => (width, height - rect.height),
            Dock::Floating | Dock::Window => (width, height),
        }
    }

    pub(in crate::shell) fn with_terminal(&self, workspace: Div, cx: &App) -> Div {
        let term = self.terminal.read(cx);
        if !term.visible || term.preferences.layout.dock == Dock::Window {
            return workspace;
        }
        let area = term.area();
        let layout = term.effective_layout();
        let dock = area.effective(layout.dock);
        let rect = layout.frame(area);
        let panel = div()
            .flex_none()
            .min_w_0()
            .min_h_0()
            .child(self.terminal.clone());
        let frame = div()
            .relative()
            .flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .debug_selector(|| "terminal-area".into());
        let frame = if term.maximized {
            frame.child(panel.size_full())
        } else {
            match dock {
                Dock::Bottom => frame
                    .flex_col()
                    .child(workspace)
                    .child(panel.w_full().h(px(rect.height))),
                Dock::Left => frame
                    .child(panel.h_full().w(px(rect.width)))
                    .child(workspace),
                Dock::Right => frame
                    .child(workspace)
                    .child(panel.h_full().w(px(rect.width))),
                Dock::Floating | Dock::Window => frame.child(workspace).child(
                    positioned(rect)
                        .occlude()
                        .rounded(px(14.))
                        .shadow_xl()
                        .overflow_hidden()
                        .border_1()
                        .border_color(rgb(BORDER))
                        .child(panel.size_full()),
                ),
            }
        };
        let owner = self.terminal.clone();
        frame.children(term.preview(area)).child(
            canvas(
                |_, _, _| (),
                move |bounds, _, w, cx| {
                    owner.read(cx).origin.set(bounds.origin);
                    // Window capture continues after crossing the grip or workspace boundary.
                    let track = owner.clone();
                    w.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                        if phase.capture() && track.read(cx).drag.is_some() {
                            track.update(cx, |t, cx| {
                                if e.dragging() {
                                    t.motion(e.position, e.modifiers.alt, cx);
                                } else {
                                    t.cancel_drag(cx);
                                }
                            });
                            cx.stop_propagation();
                        }
                    });
                    w.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                        if phase.capture()
                            && e.button == MouseButton::Left
                            && owner.read(cx).drag.is_some()
                        {
                            owner.update(cx, |t, cx| {
                                t.motion(e.position, e.modifiers.alt, cx);
                                t.finish(cx);
                            });
                            cx.stop_propagation();
                        }
                    });
                },
            )
            .absolute()
            .inset_0(),
        )
    }
}
