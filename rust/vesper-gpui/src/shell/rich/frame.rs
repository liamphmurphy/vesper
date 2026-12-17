//! Layout follows the space given to this block, including split chat panes.
use super::*;
use gpui_component::menu::{DropdownMenu, PopupMenuItem};

pub(super) fn color(dusk: u32, role: u32) -> Rgba {
    if palette::raw(role) == role {
        gpui::rgb(dusk)
    } else {
        rgb(role)
    }
}

/// The cards share a neutral charcoal surface and the same set of status inks.
/// Respect custom, light and high contrast palette overrides.
pub(super) fn ink(role: u32) -> Rgba {
    let dusk = match role {
        hig::BLUE => 0xa4caff,
        hig::GREEN => 0x85e1bf,
        hig::ORANGE => 0xffc588,
        hig::RED => 0xffa19e,
        hig::VIOLET => 0xc6b4ff,
        hig::RAISED => 0x313134,
        hig::SUNKEN => 0x1e1e21,
        hig::SELECTED => 0x303947,
        SURFACE => 0x272729,
        BORDER => 0x404043,
        TEXT => 0xf5f5f7,
        MUTED => 0xb1b1bb,
        _ => return rgb(role),
    };
    color(dusk, role)
}

pub(super) fn primary(button: Button) -> Button {
    button
        .primary()
        .when(palette::raw(hig::BLUE) == hig::BLUE, |b| {
            b.bg(ink(hig::BLUE))
                .text_color(gpui::rgb(0x122641))
                .border_color(gpui::transparent_black())
                .h(px(33.))
                .rounded(px(8.))
                .px(px(11.))
                .text_size(px(12.))
        })
}

pub(super) fn measure(window: &mut Window, cx: &mut App) -> (f32, impl IntoElement + use<>) {
    let width = window.use_keyed_state("card-width", cx, |w, _| f32::from(w.viewport_size().width));
    let current = *width.read(cx);
    let measure = canvas(
        move |bounds, w, cx| {
            let next = f32::from(bounds.size.width);
            if next > 0. && (next - current).abs() >= 1. {
                w.defer(cx, move |w, cx| {
                    width.update(cx, |size, cx| {
                        *size = next;
                        cx.notify();
                    });
                    w.refresh();
                });
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0();
    (current, measure)
}

pub(super) fn base(width: f32, products: bool) -> Div {
    let compact = width <= 530.;
    panel()
        .relative()
        .gap(px(if products { 15. } else { 10. }))
        .px(px(if compact {
            12.
        } else if products {
            15.
        } else {
            16.
        }))
        .py(px(if products { 15. } else { 11. }))
        .rounded(px(if products { 17. } else { 16. }))
        .border_color(color(if products { 0x3d3d3f } else { 0x3f3f41 }, BORDER))
        .bg(color(if products { 0x252526 } else { 0x272729 }, SURFACE))
        .text_color(color(0xf5f5f7, TEXT))
}

pub(super) fn tools(state: &Entity<controls::State>, source: &str) -> Div {
    let state = state.clone();
    let source = source.to_owned();
    div()
        .absolute()
        .top(px(-8.))
        .right(px(7.))
        .opacity(0.)
        .group_hover("rich-card", |d| d.opacity(1.))
        .child(
            Button::new("rich-tools")
                .small()
                .label("•••")
                .accessibility_label("Card actions")
                .tooltip("Card actions")
                .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                    let state = state.clone();
                    let raw = source.clone();
                    menu.item(PopupMenuItem::new("Show source").on_click(move |_, _, cx| {
                        state.update(cx, |s, cx| {
                            s.source = true;
                            cx.notify()
                        });
                    }))
                    .item(PopupMenuItem::new("Copy source").on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(raw.clone()));
                    }))
                }),
        )
}
