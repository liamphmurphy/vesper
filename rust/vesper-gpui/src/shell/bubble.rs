//! Chat popovers share the native dialog host, including focus, Escape and click-away.
use super::*;
use gpui_base::{Popover, PopoverState};
use gpui_kit_assets::IconName as Glyph;
use std::{cell::Cell, rc::Rc, time::Duration};

pub(super) fn popup(
    id: impl Into<ElementId>,
    above: bool,
    trigger: Button,
    still: bool,
    content: impl FnOnce(Entity<PopoverState>, &mut Window, &mut App) -> Div + 'static,
) -> Popover {
    let tip = Rc::new(Cell::new(px(0.)));
    let target = tip.clone();
    Popover::new(id)
        .anchor(if above {
            Anchor::BottomCenter
        } else {
            Anchor::TopCenter
        })
        .offset(px(11.))
        .trigger(trigger)
        .on_position(move |_, trigger| target.set(trigger.center().x))
        .content(move |_, w, cx| {
            let body = content(cx.entity(), w, cx);
            let direction = if above { 1. } else { -1. };
            let surface = div()
                .relative()
                .flex()
                .flex_col()
                .p_2()
                .rounded(px(17.))
                .border_1()
                .border_color(rgb(BORDER))
                .bg(rgb(style::RAISED))
                .text_color(rgb(TEXT))
                .text_size(px(13.))
                .shadow_xl()
                .child(body)
                // Stay aimed at the trigger even when the window clips the preferred position.
                .child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, _, w, _| {
                            let x = tip
                                .get()
                                .clamp(bounds.left() + px(18.), bounds.right() - px(18.));
                            let y = if above { bounds.bottom() } else { bounds.top() };
                            for (offset, color) in [(0., BORDER), (-1.5, style::RAISED)] {
                                let y = y + px(direction * offset);
                                let mut path = PathBuilder::fill();
                                path.move_to(point(x - px(9.), y));
                                path.line_to(point(x, y + px(direction * 8.)));
                                path.line_to(point(x + px(9.), y));
                                path.close();
                                if let Ok(path) = path.build() {
                                    w.paint_path(path, rgb(color));
                                }
                            }
                        },
                    )
                    .absolute()
                    .inset_0()
                    .size_full(),
                );
            if still || cx.reduce_motion() {
                return surface.into_any_element();
            }
            surface
                .with_animation(
                    "bubble-enter",
                    Animation::new(Duration::from_millis(230)),
                    move |el, t| {
                        let u = 1. - t;
                        let settle = u * u * (2.6 * u - 1.6);
                        el.top(px(direction * 10. * settle))
                            .opacity((t * 2.5).min(1.))
                    },
                )
                .into_any_element()
        })
}

pub(super) fn dismiss(state: &Entity<PopoverState>, w: &mut Window, cx: &mut App) {
    state.update(cx, |s, cx| s.dismiss(w, cx));
    w.refresh();
}

pub(super) fn header(title: impl IntoElement, state: Entity<PopoverState>) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .pl_2()
        .pb_1()
        .font_weight(FontWeight::SEMIBOLD)
        .child(title)
        .child(div().flex_1())
        .child(
            Button::new("close-popup")
                .small()
                .ghost()
                .icon(IconName::Close)
                .debug_selector(|| "bubble-close".into())
                .text_color(rgb(MUTED))
                .accessibility_label("Close")
                .on_click(move |_, w, cx| dismiss(&state, w, cx)),
        )
}

pub(super) fn pill(id: impl Into<ElementId>) -> Button {
    Button::new(id)
        .small()
        .ghost()
        .rounded_full()
        .h(px(30.))
        .bg(rgb(SURFACE))
        .border_1()
        .border_color(rgb(BORDER))
        .text_color(rgb(MUTED))
}

// Sources can sit anywhere in a scrolled transcript. Use the half of the window
// with more room and cap long lists without changing the message's height.
#[derive(IntoElement)]
pub(super) struct Sources<F: FnOnce(Entity<PopoverState>, &mut Window, &mut App) -> Div + 'static> {
    pub id: String,
    pub title: &'static str,
    pub label: Option<String>,
    pub inline: bool,
    pub count: usize,
    pub numbers: Vec<Option<i64>>,
    pub badges: Vec<Glyph>,
    pub citation: Option<Entity<Option<i64>>>,
    pub still: bool,
    pub rows: F,
}

impl<F> RenderOnce for Sources<F>
where
    F: FnOnce(Entity<PopoverState>, &mut Window, &mut App) -> Div + 'static,
{
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        let y = w
            .use_keyed_state(format!("position-{}", self.id), cx, |_, _| {
                Rc::new(Cell::new(px(0.)))
            })
            .read(cx)
            .clone();
        let above = y.get() > w.viewport_size().height * 0.5;
        let selector = if self.label.is_some() || self.inline {
            "recalled-pill"
        } else {
            "sources-pill"
        };
        let label = self.label.unwrap_or_else(|| {
            format!(
                "{} {}",
                self.count,
                if self.count == 1 { "source" } else { "sources" }
            )
        });
        let button = if self.inline {
            Button::new(format!("pill-{}", self.id))
                .small()
                .ghost()
                .rounded_full()
                .h(px(26.))
                .text_color(rgb(MUTED))
        } else {
            pill(format!("pill-{}", self.id))
        };
        let trigger = button
            .relative()
            .debug_selector(move || selector.into())
            .accessibility_label(format!("{} · {}", self.title, self.count))
            .child(div().flex().items_center().children(
                self.badges.into_iter().take(3).enumerate().map(|(i, g)| {
                    div()
                        .size(px(19.))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(i > 0, |v| v.ml(px(-4.)))
                        .border_1()
                        .border_color(rgb(SURFACE))
                        .bg(rgb(style::SELECTED))
                        .child(style::icon(
                            g,
                            [style::GREEN, style::BLUE, style::VIOLET][i],
                            12.,
                        ))
                }),
            ))
            .child(div().text_xs().child(label))
            .child(style::icon(
                if above {
                    Glyph::ChevronUp
                } else {
                    Glyph::ChevronDown
                },
                MUTED,
                12.,
            ))
            .child(
                canvas(move |b, _, _| y.set(b.center().y), |_, _, _, _| {})
                    .absolute()
                    .inset_0()
                    .size_full(),
            );
        let selected = self.citation.as_ref().and_then(|s| *s.read(cx));
        let popover = popup(self.id, above, trigger, self.still, move |state, w, cx| {
            let scroll = w.use_keyed_state("source-scroll", cx, |_, _| (ScrollHandle::new(), None));
            let handle = scroll.update(cx, |(handle, last), _| {
                if *last != selected {
                    if let Some(n) = selected
                        && let Some(index) = self.numbers.iter().position(|v| *v == Some(n))
                    {
                        handle.scroll_to_item(index);
                    }
                    *last = selected;
                }
                handle.clone()
            });
            let rows = (self.rows)(state.clone(), w, cx);
            let viewport = w.viewport_size();
            div()
                .debug_selector(|| "sources-popup".into())
                .w((viewport.width - px(42.)).min(px(392.)))
                .child(header(
                    div()
                        .flex()
                        .gap_2()
                        .child(self.title)
                        .child(div().text_color(rgb(MUTED)).child(self.count.to_string())),
                    state,
                ))
                .child(style::stop_scroll_bleed(
                    rows.id("source-list")
                        .track_scroll(&handle)
                        .max_h((viewport.height * 0.5 - px(85.)).clamp(px(80.), px(400.)))
                        .overflow_y_scroll(),
                    &handle,
                ))
        });
        if let Some(selection) = self.citation
            && selection.read(cx).is_some()
        {
            return popover.open(true).on_open_change(move |open, w, cx| {
                if !*open {
                    selection.update(cx, |n, _| *n = None);
                    w.refresh();
                }
            });
        }
        popover
    }
}

pub(super) fn identity(kind: &str) -> (Glyph, u32, &'static str) {
    match kind {
        "web" => (Glyph::Globe, style::BLUE, "Web"),
        "chat" | "chats" => (Glyph::MessageSquare, style::GREEN, "Chat"),
        "library" => (Glyph::Images, style::ORANGE, "Library"),
        "memory" => (Glyph::Brain, style::PINK, "Memory"),
        "tickets" => (Glyph::Link, style::BLUE, "Ticket"),
        _ => (Glyph::BookOpen, style::VIOLET, "Knowledge"),
    }
}

pub(super) fn thumbnail(kind: &str, image: Option<std::sync::Arc<Image>>) -> Div {
    let (glyph, color, _) = identity(kind);
    div()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .w(px(62.))
        .h(px(46.))
        .rounded(px(7.))
        .overflow_hidden()
        .bg(rgb(color).opacity(0.12))
        .map(|v| match image {
            Some(image) => v.child(img(image).size_full().object_fit(ObjectFit::Cover)),
            None => v.child(style::icon(glyph, color, 21.)),
        })
}

pub(super) fn more(id: usize) -> Button {
    Button::new(("source-options", id))
        .small()
        .ghost()
        .icon(Glyph::Ellipsis)
        .text_color(rgb(MUTED))
        .tooltip("Source options")
        .accessibility_label("Source options")
        .debug_selector(move || format!("source-options-{id}"))
}

pub(super) fn title(label: String) -> Div {
    div()
        .line_clamp(2)
        .text_size(px(13.))
        .line_height(px(17.))
        .text_color(rgb(TEXT))
        .font_weight(FontWeight::SEMIBOLD)
        .child(label)
}
