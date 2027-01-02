//! Shared colors and timing for desktop surfaces.
use super::*;
use gpui_component::Icon;
use gpui_kit_assets::IconName as Glyph;
use std::time::{Duration, Instant};
pub(super) fn ease_out_cubic(t: f32) -> f32 {
    1. - (1. - t).powi(3)
}
pub(super) const BLUE: u32 = 0xb3a5ff;
pub(super) const GREEN: u32 = 0x6ddac1;
pub(super) const ORANGE: u32 = 0xffc28b;
pub(super) const VIOLET: u32 = 0xc79dff;
pub(super) const RED: u32 = 0xff938e;
pub(super) const SOFT: u32 = 0x9998af;
pub(super) const LINE: u32 = 0x30303d;
pub(super) const SELECTED: u32 = 0x302b4b;
pub(super) const CHROME: u32 = 0x191921;
pub(super) const HOVER: u32 = 0x2c2c38;
pub(super) const SUNKEN: u32 = 0x12121a;
pub(super) const RAISED: u32 = 0x292937;
pub(super) const PINK: u32 = 0xf49aba;
pub(super) const POSITIVE: u32 = 0x1c3333;
pub(super) const NEGATIVE: u32 = 0x36252f;
pub(super) const CAUTION: u32 = 0x372d28;
/// The same hierarchy as the PR pipeline, including at narrow transcript widths.
pub(super) fn card_header(
    g: Glyph,
    color: u32,
    title: impl Into<SharedString>,
    status: impl Into<SharedString>,
) -> Div {
    let status = status.into();
    review_header(
        div().w_full().min_w_0().flex().items_center().flex_wrap(),
        color,
    )
    .child(review_icon(g, color))
    .child(
        div()
            .flex_1()
            .min_w(px(100.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_size(px(15.))
            .text_color(rgb(TEXT))
            .child(title.into()),
    )
    .when(!status.is_empty(), |d| {
        d.child(review_status(status, color))
    })
}
pub(super) fn chat_panel() -> Div {
    review_panel(BLUE).flex().flex_col()
}
pub(super) fn icon(g: Glyph, color: u32, size: f32) -> Icon {
    Icon::new(g).size(px(size)).text_color(rgb(color))
}
pub(super) fn meter(fraction: f32, color: u32) -> Div {
    div()
        .w_full()
        .h(px(6.))
        .rounded_full()
        .bg(rgb(BORDER))
        .child(
            div()
                .h_full()
                .rounded_full()
                .bg(rgb(color))
                .w(relative(fraction.clamp(0., 1.))),
        )
}
pub(super) fn tile(g: Glyph, color: u32, size: f32) -> Div {
    div()
        .flex_none()
        .size(px(size))
        .rounded(px(8.))
        .flex()
        .items_center()
        .justify_center()
        .bg(rgb(color).opacity(0.12))
        .child(icon(g, color, 16.))
}
/// An icon-only previous/next button. `name` is its tooltip, accessible
/// name and test selector, since a bare "‹"/"›" label reads as punctuation.
pub(super) fn chevron(
    id: impl Into<gpui::ElementId>,
    next: bool,
    name: &'static str,
) -> gpui_component::button::Button {
    gpui_component::button::Button::new(id)
        .small()
        .ghost()
        .icon(if next {
            Glyph::ChevronRight
        } else {
            Glyph::ChevronLeft
        })
        .accessibility_label(name)
        .tooltip(name)
        .debug_selector(move || format!("chevron-{name}"))
}

/// An action that removes or ends something is painted as danger wherever it's confirmed.
pub(super) fn destructive(action: &str) -> bool {
    [
        "Delete",
        "Remove",
        "Stop",
        "Revoke",
        "Disconnect",
        "Discard",
        "Clear",
    ]
    .contains(&action.split_whitespace().next().unwrap_or(""))
}

/// "1 run", "3 runs": a count with the noun that matches it.
pub(super) fn count(n: impl Into<i64>, one: &str, many: &str) -> String {
    let n = n.into();
    format!("{n} {}", if n == 1 { one } else { many })
}

pub(super) fn badge(text: impl Into<SharedString>, color: u32, g: Glyph) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(5.))
        .text_xs()
        .px(px(7.))
        .py(px(3.))
        .rounded(px(6.))
        .bg(rgb(color).opacity(0.11))
        .text_color(rgb(color))
        .font_weight(FontWeight::SEMIBOLD)
        .child(icon(g, color, 13.))
        .child(text.into())
}

/// Shared HIG tab on a hairline baseline: crisp 2px active underline and high-contrast label.
pub(super) fn hairline_tab(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    active: bool,
) -> gpui_component::button::Button {
    gpui_component::button::Button::new(id)
        .ghost()
        .small()
        .rounded_none()
        .min_h(rems(2.25))
        .px(px(10.))
        .label(label)
        .text_size(rems(13. / 16.))
        .text_color(rgb(if active { TEXT } else { MUTED }))
        .when(active, |b| {
            b.border_b_2()
                .border_color(rgb(BLUE))
                .font_weight(FontWeight::SEMIBOLD)
        })
}

/// Quiet neutral filter chip — never uses `.primary()` filled CTA styling.
pub(super) fn quiet_filter_chip(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    active: bool,
) -> gpui_component::button::Button {
    gpui_component::button::Button::new(id)
        .ghost()
        .small()
        .rounded(px(7.))
        .px(px(9.))
        .label(label)
        .text_size(rems(12.5 / 16.))
        .text_color(rgb(if active { TEXT } else { MUTED }))
        .when(active, |b| {
            b.bg(rgb(SELECTED))
                .border_1()
                .border_color(rgb(BORDER))
                .font_weight(FontWeight::SEMIBOLD)
        })
}

/// Sunken container for segmented controls (mode switchers, Queue | Steer, view toggles).
pub(super) fn segmented_bar() -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(2.))
        .p(px(2.))
        .rounded(px(8.))
        .bg(rgb(SUNKEN))
        .border_1()
        .border_color(rgb(LINE))
}

/// Individual segment inside `segmented_bar()`.
pub(super) fn segmented_item(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    active: bool,
) -> gpui_component::button::Button {
    gpui_component::button::Button::new(id)
        .ghost()
        .small()
        .rounded(px(6.))
        .px(px(8.))
        .label(label)
        .text_size(rems(12. / 16.))
        .text_color(rgb(if active { TEXT } else { MUTED }))
        .when(active, |b| {
            b.bg(rgb(SELECTED)).font_weight(FontWeight::SEMIBOLD)
        })
}

/// Compact dot + semantic label (silence = idle; only show active/attention/error states).
pub(super) fn status_dot_label(color: u32, label: impl Into<SharedString>) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(5.))
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(rgb(color))
        .child(div().size(px(6.)).rounded_full().bg(rgb(color)))
        .child(label.into())
}

/// Soft danger-tinted secondary button for destructive actions.
pub(super) fn danger_action(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
) -> gpui_component::button::Button {
    gpui_component::button::Button::new(id)
        .ghost()
        .small()
        .rounded(px(7.))
        .px(px(10.))
        .label(label)
        .bg(rgb(NEGATIVE))
        .border_1()
        .border_color(rgb(RED).opacity(0.35))
        .text_color(rgb(RED))
        .font_weight(FontWeight::MEDIUM)
}
// Shared by the live PR pipeline and the requests it accompanies.
pub(super) fn review_panel(color: u32) -> Div {
    div()
        .w_full()
        .min_w_0()
        .bg(rgb(SURFACE))
        .text_color(rgb(TEXT))
        .rounded(px(14.))
        .border_1()
        .border_color(if matches!(color, RED | ORANGE) {
            rgb(color).opacity(0.45)
        } else {
            rgb(BORDER)
        })
        .text_size(px(13.))
        .overflow_hidden()
}

pub(super) fn review_header<T: Styled>(header: T, color: u32) -> T {
    header
        .px(px(15.))
        .py(px(15.))
        .rounded_t(px(13.))
        .gap(px(10.))
        .bg(linear_gradient(
            100.,
            linear_color_stop(rgb(color).opacity(0.08), 0.),
            linear_color_stop(rgb(color).opacity(0.), 0.8),
        ))
}

pub(super) fn review_icon(glyph: Glyph, color: u32) -> Div {
    div()
        .flex()
        .items_center()
        .flex_none()
        .justify_center()
        .size(px(38.))
        .rounded(px(11.))
        .bg(rgb(color).opacity(0.12))
        .child(icon(glyph, color, 24.))
}

pub(super) fn review_status(text: impl Into<SharedString>, color: u32) -> Div {
    div()
        .flex_none()
        .text_color(rgb(color))
        .bg(rgb(color).opacity(0.12))
        .rounded_full()
        .font_weight(FontWeight::SEMIBOLD)
        .px(px(9.))
        .py(px(4.))
        .text_size(px(12.))
        .child(text.into())
}

pub(super) fn enter(
    id: impl Into<ElementId>,
    view: Div,
    ms: u64,
    dy: f32,
    still: bool,
) -> AnyElement {
    if still {
        return view.into_any_element();
    }
    view.relative()
        .with_animation(
            id,
            Animation::new(Duration::from_millis(ms)).with_easing(ease_out_cubic),
            move |el, t| el.top(px((1. - t) * dy)).opacity(t),
        )
        .into_any_element()
}
pub(super) fn sliding_pane(width: f32, progress: f32) -> Div {
    div()
        .flex_none()
        .h_full()
        .overflow_hidden()
        .w(px(progress * width))
        .opacity(progress.sqrt())
}

#[derive(Default)]
pub(super) struct Slide {
    to: bool,
    from: f32,
    start: Option<Instant>,
}
impl Slide {
    pub(super) fn target(&self) -> bool {
        self.to
    }

    pub(super) fn frame(&mut self, open: bool, still: bool, w: &mut Window) -> f32 {
        let (value, moving) = self.sample(open, still, Instant::now());
        if moving {
            w.request_animation_frame();
        }
        value
    }
    fn sample(&mut self, open: bool, still: bool, now: Instant) -> (f32, bool) {
        let target = if open { 1. } else { 0. };
        if still || self.start.is_none() {
            self.to = open;
            self.from = target;
            self.start = Some(now);
            return (target, false);
        }
        let end = if self.to { 1. } else { 0. };
        let t = (now.duration_since(self.start.unwrap()).as_secs_f32() / 0.22).min(1.);
        let value = self.from + (end - self.from) * ease_out_cubic(t);
        if self.to != open {
            self.to = open;
            self.from = value;
            self.start = Some(now)
        }
        if (target - value).abs() > 0.001 {
            (value, true)
        } else {
            (target, false)
        }
    }
}

// Input is pretty-printed JSON. Keep the original bytes intact (including escapes)
// so selections, copied text and the offsets GPUI receives agree.
fn json_tokens(text: &str) -> Vec<(std::ops::Range<usize>, u32)> {
    let bytes = text.as_bytes();
    let mut i = 0;
    let mut tokens = Vec::new();
    while i < bytes.len() {
        let start = i;
        let color = match bytes[i] {
            b'"' => {
                i += 1;
                while i < bytes.len() {
                    let c = bytes[i];
                    i += 1;
                    if c == b'"' {
                        break;
                    }
                    if c == b'\\' && i < bytes.len() {
                        i += 1
                    }
                }
                if text[i..].trim_start().starts_with(':') {
                    VIOLET
                } else {
                    GREEN
                }
            }
            b'-' | b'0'..=b'9' => {
                i += 1;
                while i < bytes.len()
                    && matches!(bytes[i], b'0'..=b'9' | b'.' | b'+' | b'-' | b'E' | b'e')
                {
                    i += 1;
                }
                ORANGE
            }
            b't' | b'f' | b'n' => {
                while i < bytes.len() && bytes[i].is_ascii_lowercase() {
                    i += 1;
                }
                BLUE
            }
            _ => {
                i += 1;
                continue;
            }
        };
        tokens.push((start..i, color));
    }
    tokens
}
pub(super) fn json_text(text: String) -> StyledText {
    let spans = json_tokens(&text).into_iter().map(|(range, c)| {
        (
            range,
            HighlightStyle {
                color: Some(rgb(c).into()),
                ..Default::default()
            },
        )
    });
    StyledText::new(text).with_highlights(spans)
}
/// GPUI can derive a taller image from the available width, even with
/// ObjectFit::Contain. Bound the element too so it never covers the next row.
pub(super) fn preview(source: impl Into<gpui::ImageSource>, height: f32) -> Div {
    div()
        .flex_none()
        .w_full()
        .h(px(height))
        .flex()
        .items_center()
        .justify_center()
        .overflow_hidden()
        .child(
            img(source)
                .w_full()
                .h(px(height))
                .max_w_full()
                .max_h(px(height))
                .object_fit(ObjectFit::Contain),
        )
}

/// Keep wheel/trackpad scrolling inside a scrollable child when it overflows on
/// the gesture axis, while letting short non-overflowing panes bubble scroll
/// events to the enclosing chat list.
pub(in crate::shell) fn stop_scroll_bleed(
    view: Stateful<Div>,
    scroll: &ScrollHandle,
) -> Stateful<Div> {
    let listener = scroll.clone();
    view.on_scroll(move |event, window, cx| {
        let max = listener.max_offset();
        let delta = event.delta.pixel_delta(window.line_height());
        let vertical = delta.y.abs() >= delta.x.abs();
        if (vertical && max.y > px(0.)) || (!vertical && max.x > px(0.)) {
            cx.stop_propagation();
        }
    })
}

#[derive(IntoElement)]
pub(in crate::shell) struct ScrollContained {
    key: ElementId,
    view: Stateful<Div>,
}

impl RenderOnce for ScrollContained {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(self.key, cx, |_, _| ScrollHandle::new());
        let scroll = state.read(cx).clone();
        stop_scroll_bleed(self.view.track_scroll(&scroll), &scroll)
    }
}

pub(in crate::shell) fn contain_scroll(
    key: impl Into<ElementId>,
    view: Stateful<Div>,
) -> ScrollContained {
    ScrollContained {
        key: key.into(),
        view,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn slide_reverses_from_current_position_and_honors_reduced_motion() {
        let mut slide = Slide::default();
        let t = Instant::now();
        assert_eq!(slide.sample(true, false, t), (1., false));
        assert_eq!(slide.sample(false, false, t), (1., true));
        let mid = t + Duration::from_millis(110);
        let (width, moving) = slide.sample(false, false, mid);
        assert!(moving && width > 0. && width < 1.);
        assert_eq!(slide.sample(true, false, mid), (width, true));
        assert_eq!(
            slide.sample(true, false, mid + Duration::from_millis(220)),
            (1., false)
        );
        assert_eq!(
            slide.sample(false, true, mid + Duration::from_millis(222)),
            (0., false)
        );
    }
    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn operating_system_motion_setting_applies_to_both_panels(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let mut view = None;
        let handle = cx.open_window(size(px(1440.), px(900.)), |w, cx| {
            let ws = cx.new(|cx| Workspace::new(w, cx));
            view = Some(ws.clone());
            gpui_component::Root::new(ws, w, cx)
        });
        let view = view.unwrap();
        cx.run_until_parked();
        for still in [true, false] {
            handle
                .update(cx, |_, w, cx| {
                    cx.set_reduce_motion(still);
                    view.update(cx, |ws, cx| {
                        ws.sidebar_open = !still;
                        ws.inspector = still;
                        cx.notify();
                        w.refresh();
                    });
                })
                .unwrap();
            cx.run_until_parked();
            cx.read(|cx| {
                let s = view.read(cx);
                assert_eq!(s.side_slide.to, !still);
                assert_eq!(s.inspector_slide.to, still);
                if still {
                    assert_eq!(s.side_slide.from, 0.);
                    assert_eq!(s.inspector_slide.from, 1.);
                }
            });
        }
    }
    #[test]
    fn escaped_strings_and_utf8_do_not_shift_token_offsets() {
        let s = r#"{"🧑‍💻": "one \"word\": 二", "values": [-1.2e+4,true,null]}"#;
        let tokens = json_tokens(s)
            .into_iter()
            .map(|(r, c)| (&s[r], c))
            .collect::<Vec<_>>();
        assert_eq!(
            tokens,
            vec![
                (r#""🧑‍💻""#, VIOLET),
                (r#""one \"word\": 二""#, GREEN),
                (r#""values""#, VIOLET),
                ("-1.2e+4", ORANGE),
                ("true", BLUE),
                ("null", BLUE)
            ]
        );
    }
}

#[cfg(test)]
mod count_tests {
    #[test]
    fn count_matches_the_noun_to_the_number() {
        assert_eq!(super::count(0, "push", "pushes"), "0 pushes");
        assert_eq!(
            super::count(1, "pending push", "pending pushes"),
            "1 pending push"
        );
        assert_eq!(super::count(4, "run", "runs"), "4 runs");
    }
}
