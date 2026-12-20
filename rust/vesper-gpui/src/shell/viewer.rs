//! The same card stays mounted when it covers the window. Reserve its inline
//! height so a virtualized transcript doesn't scroll it out of existence.
use super::*;
pub(super) mod files;
use gpui_kit_assets::IconName as Glyph;
use std::{cell::Cell, collections::HashMap, rc::Rc};

#[derive(Clone, PartialEq, Action)]
#[action(namespace=vesper,no_json)]
pub(super) struct ExitCardFullscreen;

struct Presentation {
    open: bool,
    previous: Option<FocusHandle>,
    focus: FocusHandle,
    height: Rc<Cell<Pixels>>,
}
#[derive(Default)]
struct Active(HashMap<WindowId, WeakEntity<Presentation>>);
impl Global for Active {}

#[derive(Clone)]
pub(super) struct Viewer {
    state: Entity<Presentation>,
    pub full: bool,
    pub size: Size<Pixels>,
}

pub(super) fn covered(w: &Window, cx: &App) -> bool {
    cx.try_global::<Active>()
        .and_then(|a| a.0.get(&w.window_handle().window_id()))
        .and_then(WeakEntity::upgrade)
        .is_some_and(|s| s.read(cx).open)
}

impl Viewer {
    pub fn new(w: &mut Window, cx: &mut App) -> Self {
        let state = w.use_keyed_state("card-presentation", cx, |_, cx| Presentation {
            open: false,
            previous: None,
            focus: cx.focus_handle(),
            height: Default::default(),
        });
        Self {
            full: state.read(cx).open,
            state,
            size: w.viewport_size(),
        }
    }

    pub fn toggle(&self, w: &mut Window, cx: &mut App) {
        let id = w.window_handle().window_id();
        if !self.state.read(cx).open {
            if covered(w, cx) {
                return;
            }
            if !cx.has_global::<Active>() {
                // The native browser receives ordinary keyboard input first.
                // Reserve Escape only in the fullscreen context.
                cx.bind_keys([KeyBinding::new(
                    "escape",
                    ExitCardFullscreen,
                    Some("CardFullscreen"),
                )]);
                cx.set_global(Active::default())
            }
            cx.global_mut::<Active>()
                .0
                .insert(id, self.state.downgrade());
        } else {
            cx.global_mut::<Active>().0.remove(&id);
        }
        self.state.update(cx, |s, cx| {
            s.open = !s.open;
            if s.open {
                s.previous = w.focused(cx);
                w.focus(&s.focus, cx);
            } else if let Some(previous) = s.previous.take() {
                w.focus(&previous, cx)
            }
            cx.notify()
        });
        w.refresh()
    }

    pub fn button(&self) -> Button {
        let v = self.clone();
        let title = if self.full {
            "Exit fullscreen"
        } else {
            "Fullscreen"
        };
        Button::new("card-fullscreen")
            .debug_selector(|| "card-fullscreen".into())
            .small()
            .ghost()
            .bg(rgb(if self.full {
                style::SELECTED
            } else {
                style::RAISED
            }))
            .icon(if self.full {
                Glyph::Minimize
            } else {
                Glyph::Maximize
            })
            .accessibility_label(title)
            .tooltip(title)
            .when(self.full && self.size.width > px(720.), |b| b.label(title))
            .on_click(move |_, w, cx| {
                cx.stop_propagation();
                v.toggle(w, cx)
            })
    }

    pub fn wrap(&self, body: Div, cx: &App) -> Div {
        self.wrap_keys(body, cx, |_, _, _| {})
    }
    pub(super) fn wrap_keys(
        &self,
        body: Div,
        cx: &App,
        key: impl Fn(&str, &mut Window, &mut App) + 'static,
    ) -> Div {
        let s = self.state.read(cx);
        if !self.full {
            let height = s.height.clone();
            return div().relative().w_full().child(body).child(
                canvas(move |b, _, _| height.set(b.size.height), |_, _, _, _| {})
                    .absolute()
                    .inset_0(),
            );
        }
        let viewer = self.clone();
        let exit = viewer.clone();
        let overlay = div()
            .id("card-overlay")
            .debug_selector(|| "card-overlay".into())
            .track_focus(&s.focus)
            .key_context("CardFullscreen")
            .on_action(move |_: &ExitCardFullscreen, w, cx| {
                cx.stop_propagation();
                if exit.state.read(cx).open {
                    exit.toggle(w, cx)
                }
            })
            .w(self.size.width)
            .h(self.size.height)
            .bg(rgb(BG))
            .text_color(rgb(TEXT))
            .occlude()
            .overflow_y_scroll()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .capture_key_down(move |event, w, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    viewer.toggle(w, cx);
                } else {
                    key(&event.keystroke.key, w, cx)
                }
            })
            .child(
                body.w_full()
                    .min_h(self.size.height)
                    .rounded_none()
                    .border_0(),
            );
        div().w_full().h(s.height.get()).child(
            deferred(anchored().position(point(px(0.), px(0.))).child(overlay)).with_priority(1),
        )
    }
}

pub(super) fn more() -> Button {
    Button::new("card-more")
        .ghost()
        .small()
        .bg(rgb(style::RAISED))
        .icon(Glyph::Ellipsis)
        .accessibility_label("More actions")
        .tooltip("More actions")
}
pub(super) fn heading(
    title: impl Into<SharedString>,
    subtitle: impl Into<SharedString>,
    icon: Glyph,
) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .flex_1()
        .min_w_0()
        .child(style::tile(icon, style::VIOLET, 32.))
        .child(
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .child(
                    div()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_sm()
                        .text_color(rgb(TEXT))
                        .child(title.into()),
                )
                .child(
                    div()
                        .truncate()
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child(subtitle.into()),
                ),
        )
}

pub(super) fn interactive_header(
    viewer: &Viewer,
    source: bool,
    collapsed: bool,
    change: impl Fn(&'static str, &mut Window, &mut App) + 'static,
) -> Div {
    use gpui_component::menu::{DropdownMenu, PopupMenuItem};
    let change = Rc::new(change);
    let choose = change.clone();
    let fullscreen = viewer.full;
    let more = more().dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
        let reload = change.clone();
        let toggle = change.clone();
        let menu = if fullscreen {
            menu
        } else {
            menu.item(
                PopupMenuItem::new(if collapsed {
                    "Show preview"
                } else {
                    "Collapse preview"
                })
                .on_click(move |_, w, cx| toggle("collapse", w, cx)),
            )
        };
        menu.item(
            PopupMenuItem::new("Reload preview").on_click(move |_, w, cx| reload("reload", w, cx)),
        )
    });
    let label = if source || collapsed {
        "Preview"
    } else {
        "Source"
    };
    div()
        .flex()
        .items_center()
        .gap_1()
        .p_2()
        .w_full()
        .flex_wrap()
        .child(heading("Interactive preview", "Offline", Glyph::Layers))
        .child(
            Button::new("source")
                .small()
                .ghost()
                .label(label)
                .on_click(move |_, w, cx| choose("source", w, cx)),
        )
        .when(!collapsed, |h| h.child(viewer.button()))
        .child(more)
}

/// Use the intrinsic pixel dimensions for 100%, independent of viewport size.
pub(super) fn zoom_controls(
    zoom: f32,
    fit: f32,
    change: impl Fn(f32, &mut Window, &mut App) + 'static,
) -> Div {
    let ratio = if zoom == 0. { fit } else { zoom };
    let change = Rc::new(change);
    let mut row = div().flex().items_center().gap_1().text_sm();
    for (name, tip, value) in [
        ("−", "Zoom out", ratio * 0.8),
        ("+", "Zoom in", ratio * 1.25),
        ("Fit", "Fit to window", 0.),
        ("100%", "Actual size", 1.),
    ] {
        let target = change.clone();
        let value = if value == 0. {
            0.
        } else {
            value.clamp(fit.min(0.05), fit.max(8.))
        };
        row = row.child(
            Button::new(name)
                .small()
                .ghost()
                .label(name)
                .accessibility_label(tip)
                .tooltip(tip)
                .when(matches!(name, "Fit" | "100%") && value == zoom, |b| {
                    b.bg(rgb(style::SELECTED))
                })
                .on_click(move |_, w, cx| target(value, w, cx)),
        );
        if name == "−" {
            row = row.child(format!("{:.0}%", ratio * 100.))
        }
    }
    row
}
