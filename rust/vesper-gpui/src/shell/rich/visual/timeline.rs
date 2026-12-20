use super::*;
use crate::shell::rich::frame::ink as rgb;
use comparisons::{RbTimelineAxisMode, RbTimelineItem, RbTimelineSpec};
use controls::{State, chip};

const LABEL_WIDTH: f32 = 60.;
const ROW_GAP: f32 = 8.;

fn geometry(v: &RbTimelineSpec, item: &RbTimelineItem) -> (f32, f32) {
    let fraction = |value| {
        let f = v.fraction(value);
        if f.is_finite() { f as f32 } else { 0. }
    };
    let start = fraction(item.start);
    (start, fraction(item.end.unwrap_or(item.start)).max(start))
}

fn tint(item: &RbTimelineItem, lane: usize, lanes: usize) -> u32 {
    match item.tone.as_deref() {
        Some("blue" | "info") => BLUE,
        Some("violet" | "purple") => VIOLET,
        Some("green" | "positive" | "success") => GREEN,
        Some("gold" | "orange" | "warning") => GOLD,
        Some("red" | "negative" | "error") => RED,
        _ if lanes > 1 => color(lane),
        _ => [BLUE, VIOLET, GOLD, GREEN][item.id as usize % 4],
    }
}

fn number(value: f64) -> String {
    if (value != 0. && value.abs() < 0.001) || value.abs() >= 1e8 {
        return format!("{value:.3e}");
    }
    format!("{value:.3}")
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_string()
}

fn moment(v: &RbTimelineSpec, value: f64) -> String {
    match v.mode {
        RbTimelineAxisMode::Numeric => number(value),
        RbTimelineAxisMode::Date => jiff::Timestamp::from_second(value.floor() as i64)
            .map(|t| {
                let fraction = ((value - value.floor()) * 1e9) as i64;
                t.checked_add(jiff::SignedDuration::from_nanos(fraction))
                    .unwrap_or(t)
                    .to_string()
                    .replace('T', " ")
                    .replace('Z', " UTC")
            })
            .unwrap_or_else(|_| format!("{} s since Unix epoch", number(value))),
    }
}

fn span_text(v: &RbTimelineSpec, item: &RbTimelineItem) -> String {
    let start = moment(v, item.start);
    let unit = if v.mode == RbTimelineAxisMode::Numeric {
        format!(" {}", v.unit)
    } else {
        String::new()
    };
    if item.is_point() {
        format!("{start}{unit}")
    } else {
        format!(
            "{start}–{}{unit}",
            moment(v, item.end.unwrap_or(item.start))
        )
    }
}

fn duration(v: &RbTimelineSpec, value: f64) -> String {
    match v.mode {
        RbTimelineAxisMode::Numeric => format!("{} {}", number(value), v.unit),
        RbTimelineAxisMode::Date if value >= 86_400. => format!("{} d", number(value / 86_400.)),
        RbTimelineAxisMode::Date if value >= 3600. => format!("{} h", number(value / 3600.)),
        RbTimelineAxisMode::Date if value >= 60. => format!("{} min", number(value / 60.)),
        RbTimelineAxisMode::Date => format!("{} s", number(value)),
    }
}

fn milestone_time(v: &RbTimelineSpec, item: &RbTimelineItem) -> String {
    if v.mode == RbTimelineAxisMode::Numeric && matches!(v.unit.as_str(), "year" | "years") {
        number(item.start)
    } else {
        span_text(v, item)
            .trim_end_matches(" 00:00:00 UTC")
            .to_owned()
    }
}

fn milestones(base: Div, v: &RbTimelineSpec) -> Div {
    let short = v
        .items
        .iter()
        .all(|item| milestone_time(v, item).chars().count() <= 5);
    let base = title(base, &v.title)
        .children(v.subtitle.clone().map(muted))
        .children(
            v.lanes
                .first()
                .filter(|l| l.as_str() != "Timeline")
                .cloned()
                .map(muted),
        );
    let mut list = stack().gap_0();
    for (index, item) in v.items.iter().enumerate() {
        let role = if item.tone.is_some() {
            tint(item, 0, 1)
        } else {
            [hig::PINK, GREEN, GOLD, VIOLET][index % 4]
        };
        let accent = crate::shell::rgb(role);
        let last = index + 1 == v.items.len();
        let marker = div()
            .size(px(18.))
            .rounded_full()
            .border_1()
            .border_color(accent)
            .flex()
            .items_center()
            .justify_center()
            .bg(rgb(BG))
            .child(
                div()
                    .size(px(12.))
                    .rounded_full()
                    .border_1()
                    .border_color(accent)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(div().size(px(6.)).rounded_full().bg(accent)),
            );
        let time = div()
            .text_color(rgb(MUTED))
            .text_size(rems(0.8125))
            .font_weight(FontWeight::MEDIUM)
            .child(milestone_time(v, item));
        let mut row = div()
            .w_full()
            .flex()
            .gap_3()
            .debug_selector(|| format!("milestone-{index}"));
        let mut words = stack().gap(px(3.)).flex_1().when(!last, |d| d.pb_4());
        if short {
            row = row.child(time.w(rems(2.6)).flex_none());
        } else {
            words = words.child(time);
        }
        list = list.child(
            row.child(
                div()
                    .relative()
                    .w(px(18.))
                    .flex_none()
                    .when(!last, |d| {
                        d.child(
                            div()
                                .absolute()
                                .left(px(8.5))
                                .top(px(9.))
                                .bottom(px(-9.))
                                .w(px(1.))
                                .bg(rgb(BORDER)),
                        )
                    })
                    .child(marker),
            )
            .child(
                words
                    .child(strong(item.label.clone()).text_size(rems(0.9375)))
                    .children(
                        item.annotation
                            .clone()
                            .map(|note| div().text_sm().text_color(rgb(MUTED)).child(note)),
                    ),
            ),
        );
    }
    base.child(list)
}

pub(in crate::shell::rich) fn timeline(
    base: Div,
    v: &RbTimelineSpec,
    state: &Entity<State>,
    s: &State,
) -> Div {
    if v.lanes.len() == 1 && v.items.iter().all(RbTimelineItem::is_point) {
        return milestones(base, v);
    }
    let selected = s.isolate.unwrap_or(0);
    let ticks = v.axis_ticks(5);
    let mut box_view = stack()
        .gap_0()
        .rounded(px(11.))
        .border_1()
        .border_color(rgb(BORDER))
        .bg(rgb(hig::SUNKEN).opacity(0.42))
        .p_3()
        .child(
            div()
                .ml(px(LABEL_WIDTH + ROW_GAP))
                .relative()
                .h(px(19.))
                .children(ticks.iter().map(|tick| {
                    let f = tick.fraction as f32;
                    let label = if v.mode == RbTimelineAxisMode::Numeric
                        && v.unit == "ms"
                        && v.max_value - v.min_value < 2000.
                    {
                        number(v.min_value + f64::from(f) * (v.max_value - v.min_value))
                    } else {
                        tick.label.clone()
                    };
                    div()
                        .absolute()
                        .text_size(px(12.))
                        .text_color(rgb(MUTED))
                        .truncate()
                        .w(relative(if f == 0. || f == 1. { 0.125 } else { 0.25 }))
                        .left(relative(if f == 0. { 0. } else { f - 0.125 }))
                        .when(f > 0. && f < 1., |d| d.text_center())
                        .when(f == 1., |d| d.text_right())
                        .child(label)
                })),
        );
    let mut selection = None;
    for (lane_index, lane) in v.lanes.iter().enumerate() {
        if v.lanes.len() > 1 || lane != "Timeline" {
            box_view = box_view.child(strong(lane.clone()).text_size(px(12.)).pt_2());
        }
        for item in v.items.iter().filter(|item| item.lane == *lane) {
            let id = item.id as usize;
            let active = id == selected;
            let role = tint(item, lane_index, v.lanes.len());
            let tint = rgb(role);
            let (start, end) = geometry(v, item);
            let detail = span_text(v, item);
            let description = item.annotation.as_ref().map_or_else(
                || format!("{} · {detail}", item.label),
                |annotation| format!("{} · {detail} · {annotation}", item.label),
            );
            if active {
                selection = Some((item, role, detail));
            }
            let point = item.is_point();
            let mark = chip(("timeline-span", id), "", active, state, move |s| {
                s.isolate = Some(id)
            })
            .toggled(active)
            .accessibility_label(description.clone())
            .tooltip(description)
            .rounded(px(if point { 8. } else { 5. }))
            .w_full()
            .h(px(if point { 16. } else { 25. }))
            .px_0()
            .border_0()
            .when(active, |b| b.border_2().border_color(rgb(TEXT)))
            .bg(tint);
            let track = div()
                .flex_1()
                .min_w_0()
                .relative()
                .h(px(37.))
                .children(ticks.iter().map(|tick| {
                    div()
                        .absolute()
                        .left(relative(tick.fraction as f32))
                        .when(tick.fraction == 1., |d| d.ml(px(-1.)))
                        .h_full()
                        .w(px(1.))
                        .bg(rgb(MUTED).opacity(0.23))
                }))
                .child(
                    div()
                        .absolute()
                        .left(relative(start))
                        .top(px(if point { 10.5 } else { 6. }))
                        .when(point, |d| {
                            d.w(px(16.)).when(start > 0., |d| {
                                d.ml(px(if start == 1. { -16. } else { -8. }))
                            })
                        })
                        .when(!point, |d| d.w(relative(end - start)).min_w(px(4.)))
                        .child(mark),
                );
            box_view = box_view.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(ROW_GAP))
                    .child(
                        div()
                            .text_size(px(12.))
                            .w(px(LABEL_WIDTH))
                            .flex_none()
                            .truncate()
                            .when(active, |d| d.text_color(tint))
                            .child(item.label.clone()),
                    )
                    .child(track),
            );
        }
    }
    let subtitle = v.subtitle.clone().or_else(|| {
        (v.mode == RbTimelineAxisMode::Numeric).then(|| duration(v, v.max_value - v.min_value))
    });
    let badge = selection.as_ref().map(|(item, role, _)| {
        let length = item
            .end
            .filter(|_| !item.is_point())
            .map(|end| duration(v, end - item.start));
        let summary = length.map_or_else(
            || item.label.clone(),
            |length| format!("{} · {length}", item.label),
        );
        pill(summary, *role)
    });
    let min_width = if v.mode == RbTimelineAxisMode::Date {
        430.
    } else {
        300.
    };
    let base = header(
        base,
        Some(v.title.as_deref().unwrap_or("Timeline")),
        subtitle.as_deref(),
        badge,
    )
    .child(viewport(box_view, min_width));
    base.children(selection.map(|(item, role, detail)| {
        footer()
            .child(mono(detail).text_color(rgb(role)))
            .children(item.annotation.clone())
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeline_uses_one_domain_for_spans_and_points_across_lanes() {
        let v = comparisons::parse_rb_timeline(
            r#"{"unit":"ms","items":[
            {"label":"a","lane":"Fetch","start":10.25,"end":20.25},
            {"label":"b","lane":"Fetch","start":15.25,"end":20.25},
            {"label":"c","lane":"Render","at":20.25}
        ]}"#
            .into(),
        )
        .unwrap();
        assert_eq!(geometry(&v, &v.items[0]), (0., 1.));
        assert_eq!(geometry(&v, &v.items[1]), (0.5, 1.));
        assert_eq!(geometry(&v, &v.items[2]), (1., 1.));
        assert_eq!(span_text(&v, &v.items[0]), "10.25–20.25 ms");
        assert_eq!(span_text(&v, &v.items[2]), "20.25 ms");
    }

    #[test]
    fn dated_details_preserve_utc_and_fractional_seconds() {
        let v = comparisons::parse_rb_timeline(
            r#"{"items":[
            {"label":"Source","at":"2026-12-17T09:15:20.25+02:00"}
        ]}"#
            .into(),
        )
        .unwrap();
        assert_eq!(span_text(&v, &v.items[0]), "2026-12-17 07:15:20.25 UTC");
    }
}
