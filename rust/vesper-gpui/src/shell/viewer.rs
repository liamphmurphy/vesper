//! The same card stays mounted when it covers the window. Reserve its inline
//! height so a virtualized transcript doesn't scroll it out of existence.
use super::*;
pub(super) mod files;
pub(in crate::shell) mod workflow_artifacts;
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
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

    pub(super) fn focus(&self, w: &mut Window, cx: &mut App) {
        let focus = self.state.read(cx).focus.clone();
        w.focus(&focus, cx);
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
            .when(self.full, |b| b.size(px(36.)))
            .when(!self.full, |b| b.bg(rgb(style::RAISED)))
            .icon(if self.full {
                Glyph::Minimize
            } else {
                Glyph::Maximize
            })
            .accessibility_label(title)
            .tooltip(title)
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
        self.present(None, body, cx, key)
    }

    /// A pinned toolbar owns the native controls inset. Its stage owns scrolling.
    pub(super) fn wrap_toolbar_keys(
        &self,
        toolbar: Div,
        stage: Div,
        cx: &App,
        key: impl Fn(&str, &mut Window, &mut App) + 'static,
    ) -> Div {
        self.present(Some(toolbar), stage, cx, key)
    }

    fn present(
        &self,
        toolbar: Option<Div>,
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
        let content = if let Some(toolbar) = toolbar {
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(toolbar)
                .child(body)
        } else {
            // Existing cards have their own headers. Keep even scrolled content
            // below the Mac controls without insetting the opaque overlay.
            let inset = px(if cfg!(target_os = "macos") { 40. } else { 0. });
            let height = (self.size.height - inset).max(px(1.));
            div().pt(inset).child(
                div()
                    .id("card-scroll")
                    .h(height)
                    .w_full()
                    .overflow_y_scroll()
                    .child(body.w_full().min_h(height).rounded_none().border_0()),
            )
        };
        let overlay = div()
            .id("card-overlay")
            .debug_selector(|| "card-overlay".into())
            .track_focus(&s.focus)
            .key_context("CardFullscreen")
            .on_action(move |_: &ExitCardFullscreen, w, cx| {
                cx.stop_propagation();
                if exit.state.read(cx).open && !gpui_base::GlobalState::is_in_deferred_context(cx) {
                    exit.toggle(w, cx)
                }
            })
            .w(self.size.width)
            .h(self.size.height)
            .bg(rgb(BG))
            .text_color(rgb(TEXT))
            .occlude()
            .overflow_hidden()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .capture_key_down(move |event, w, cx| {
                // Let the open picker handle its own arrows and Escape first.
                if gpui_base::GlobalState::is_in_deferred_context(cx) {
                    return;
                }
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    viewer.toggle(w, cx);
                } else if !event.keystroke.modifiers.platform
                    && !event.keystroke.modifiers.control
                    && !event.keystroke.modifiers.alt
                {
                    key(&event.keystroke.key, w, cx)
                }
            })
            .child(content);
        div().w_full().h(s.height.get()).child(
            deferred(anchored().position(point(px(0.), px(0.))).child(overlay)).with_priority(1),
        )
    }
}

pub(super) const TOOLBAR_HEIGHT: f32 = 52.;
pub(super) const TOOLBAR_LEFT: f32 = if cfg!(target_os = "macos") { 102. } else { 16. };

pub(super) fn toolbar() -> Div {
    div()
        .debug_selector(|| "viewer-toolbar".into())
        .w_full()
        .h(px(TOOLBAR_HEIGHT))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(4.))
        .pl(px(TOOLBAR_LEFT))
        .pr(px(10.))
        .bg(rgb(style::CHROME))
        .border_b_1()
        .border_color(rgb(style::LINE))
}

pub(super) fn exit_controls(viewer: &Viewer, menu: impl IntoElement) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(menu)
        .child(div().w(px(1.)).h(px(18.)).bg(rgb(BORDER)))
        .child(viewer.button())
}

pub(super) fn more() -> Button {
    Button::new("card-more")
        .ghost()
        .small()
        .debug_selector(|| "card-more".into())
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
        .map(|h| {
            if fullscreen {
                h.child(exit_controls(viewer, more))
            } else {
                h.when(!collapsed, |h| h.child(viewer.button())).child(more)
            }
        })
}

/// Use the intrinsic pixel dimensions for 100%, independent of viewport size.
pub(super) fn zoom_controls(
    zoom: f32,
    fit: f32,
    change: impl Fn(f32, &mut Window, &mut App) + 'static,
) -> Div {
    zoom_menu(zoom, fit, false, change)
}

pub(super) fn zoom_step(zoom: f32, fit: f32, factor: f32) -> f32 {
    let ratio = if zoom == 0. { fit } else { zoom };
    (ratio * factor).clamp(fit.min(0.05), fit.max(8.))
}

pub(super) fn zoom_menu(
    zoom: f32,
    fit: f32,
    compact: bool,
    change: impl Fn(f32, &mut Window, &mut App) + 'static,
) -> Div {
    let change = Rc::new(change);
    let step = |name: &'static str, tip: &'static str, icon: Glyph, factor| {
        let target = change.clone();
        Button::new(name)
            .debug_selector(move || name.into())
            .ghost()
            .small()
            .size(px(32.))
            .icon(icon)
            .accessibility_label(tip)
            .tooltip(tip)
            .on_click(move |_, w, cx| target(zoom_step(zoom, fit, factor), w, cx))
    };
    let label = if zoom == 0. {
        "Fit".into()
    } else {
        format!("{:.0}%", zoom * 100.)
    };
    let target = change.clone();
    let picker = Button::new("viewer-zoom")
        .debug_selector(|| "viewer-zoom".into())
        .ghost()
        .small()
        .accessibility_label(format!("Zoom, {label}"))
        .tooltip("Zoom")
        .when(compact, |b| b.icon(Glyph::ZoomIn).size(px(34.)))
        .when(!compact, |b| {
            b.label(label).min_w(px(64.)).dropdown_caret(true)
        })
        .dropdown_menu_with_anchor(Anchor::TopCenter, move |mut menu, _, _| {
            for (name, value) in [
                ("Fit to window", 0.),
                ("50%", 0.5),
                ("100%", 1.),
                ("150%", 1.5),
                ("200%", 2.),
            ] {
                let change = target.clone();
                menu = menu.item(
                    PopupMenuItem::new(name)
                        .checked(zoom == value)
                        .on_click(move |_, w, cx| change(value, w, cx)),
                );
            }
            if compact {
                menu = menu.separator();
                for (name, factor) in [("Zoom out", 0.8), ("Zoom in", 1.25)] {
                    let change = target.clone();
                    menu = menu.item(
                        PopupMenuItem::new(name)
                            .on_click(move |_, w, cx| change(zoom_step(zoom, fit, factor), w, cx)),
                    );
                }
            }
            menu.scrollable(true)
        });
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(3.))
        .when(!compact, |row| {
            row.child(step("viewer-zoom-out", "Zoom out", Glyph::Minus, 0.8))
        })
        .child(picker)
        .when(!compact, |row| {
            row.child(step("viewer-zoom-in", "Zoom in", Glyph::Plus, 1.25))
        })
}
