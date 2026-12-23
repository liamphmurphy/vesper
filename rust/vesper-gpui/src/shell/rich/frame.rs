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

/// Choose by the work a reader can do, independent of the turn's harness.
/// Embedded reviews and apps have their own contained shell. Linked data
/// resolves to a named Table or Chart before reaching the common renderer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Presentation {
    Integrated,
    Lightweight,
    Contained,
}

pub(super) fn presentation(kind: &str) -> Option<Presentation> {
    use Presentation::*;
    Some(match kind {
        "ui" | "gallery" | "forecast" | "scoreboard" | "stats" | "timeline" | "recommend"
        | "briefing" | "svg-image" | "math" | "gauge" | "palette" | "kv" | "estimate"
        | "positions" | "decision" | "cron" | "recipe" | "itinerary" | "week" | "workout"
        | "handout" | "scene" => Integrated,
        "chart" | "plot" | "graph" | "map" | "sheet-chart" | "mermaid" | "svg-steps"
        | "compare" | "compare-images" | "product" | "datatable" | "sheet-range" | "base"
        | "tree" | "json-tree" | "http" | "code-group" | "tabs" | "details" | "diff"
        | "changeset" | "stacktrace" | "flame" | "logs" | "run" | "code-tour" | "annotate"
        | "statblock" => Lightweight,
        "choices" | "ask" | "quiz" | "initiative" | "workflow-run" | "space-move"
        | "research-plan" | "mockup" | "app" | "canvas" | "pdf" => Contained,
        _ => return None,
    })
}

pub(super) fn surface(treatment: Presentation) -> Div {
    let reading = div()
        .flex()
        .flex_col()
        .min_w_0()
        .gap(px(10.))
        .text_color(rgb(TEXT));
    match treatment {
        Presentation::Integrated => reading.py_1(),
        Presentation::Lightweight => reading.py_3().border_t_1().border_color(rgb(hig::LINE)),
        Presentation::Contained => panel().gap(px(10.)),
    }
    .relative()
    .w_full()
}

pub(super) fn tools(
    state: &Entity<controls::State>,
    source: &str,
    viewer: Option<&viewer::Viewer>,
    focused: bool,
) -> Div {
    let state = state.clone();
    let source = source.to_owned();
    div()
        .absolute()
        .top(px(-6.))
        .right(px(4.))
        .when(!focused, |d| {
            d.opacity(0.).group_hover("rich-card", |d| d.opacity(1.))
        })
        .flex()
        .items_center()
        .gap_1()
        .rounded(px(8.))
        .bg(rgb(SURFACE))
        .shadow_sm()
        .children(viewer.map(|v| v.button()))
        .child(
            viewer::more()
                .debug_selector(|| "rich-tools".into())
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_registered_block_has_a_treatment_including_aliases() {
        let mut kinds = std::collections::BTreeSet::new();
        for tag in streaming::rb_streaming_rich_fence_languages() {
            let kind = streaming::rb_streaming_canonical_kind(tag);
            assert!(presentation(&kind).is_some(), "{kind}");
            kinds.insert(kind);
        }
        assert_eq!(kinds.len(), 62);
        for kind in ["forecast", "scoreboard"] {
            assert_eq!(presentation(kind), Some(Presentation::Integrated));
        }
        assert_eq!(presentation("gallery"), Some(Presentation::Integrated));
        assert_eq!(presentation("chart"), Some(Presentation::Lightweight));
        assert_eq!(presentation("workflow-run"), Some(Presentation::Contained));
        assert_eq!(presentation("space-move"), Some(Presentation::Contained));
    }
}
