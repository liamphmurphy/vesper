use super::*;
use interactive::{
    cards::{
        RbWeekAllDayBar, RbWeekBlock, RbWeekHours, rb_week_assign_columns, rb_week_assign_lanes,
        rb_week_visible_hours,
    },
    week::{RbWeek, RbWeekEntry},
};
use jiff::{
    Span, Timestamp,
    civil::{Date, DateTime, Time},
    tz::TimeZone,
};

const CALENDAR: &str = "/api/v1/calendar/events";
const GRID_HEIGHT: f32 = 262.;
const GUTTER: f32 = 32.;
const SLOT_GAP: f32 = 3.;
const MIN_SLOT_HEIGHT: f32 = 22.;
const MIN_DAY_WIDTH: f32 = 60.;
const MIN_OVERLAP_LANE_WIDTH: f32 = 76.;
const HOUR_LABEL_HEIGHT: f32 = 12.;
const BUSY_TEXT: u32 = 0xa4caff;
const SUGGESTED_TEXT: u32 = 0x85e1bf;

struct TimedGrid {
    hours: RbWeekHours,
    days: Vec<Vec<RbWeekBlock>>,
    pixels_per_minute: f64,
}

impl TimedGrid {
    fn new(days: Vec<Vec<RbWeekBlock>>, day_start: i64, day_end: i64) -> Self {
        let hours = rb_week_visible_hours(days.clone(), day_start, day_end);
        let pixels_per_minute = f64::from(GRID_HEIGHT) / ((hours.end - hours.start) * 60) as f64;
        let min_span = f64::from(MIN_SLOT_HEIGHT + SLOT_GAP) / pixels_per_minute;
        // Reserve the title and gap before packing columns. Only the display interval
        // grows, so start times and the hour grid stay on the same scale across days.
        let days = days
            .into_iter()
            .map(|mut blocks| {
                for block in &mut blocks {
                    block.end_minute = block.end_minute.max(block.start_minute + min_span);
                }
                rb_week_assign_columns(blocks)
            })
            .collect();
        Self {
            hours,
            days,
            pixels_per_minute,
        }
    }

    fn offset(&self, minute: f64) -> f32 {
        ((minute - (self.hours.start * 60) as f64) * self.pixels_per_minute) as f32
    }

    fn slot_height(&self, block: &RbWeekBlock) -> f32 {
        (((block.end_minute - block.start_minute) * self.pixels_per_minute) as f32 - SLOT_GAP)
            .max(MIN_SLOT_HEIGHT)
    }

    fn height(&self) -> f32 {
        self.days
            .iter()
            .flatten()
            .map(|block| self.offset(block.start_minute) + self.slot_height(block))
            .fold(GRID_HEIGHT + HOUR_LABEL_HEIGHT / 2., f32::max)
    }

    fn min_day_width(&self) -> f32 {
        self.days
            .iter()
            .flatten()
            .map(|block| block.column_count)
            .filter(|&count| count > 1)
            .max()
            .map_or(MIN_DAY_WIDTH, |count| {
                1. + count as f32 * MIN_OVERLAP_LANE_WIDTH
            })
    }
}

struct Slot<'a> {
    entry: &'a RbWeekEntry,
    suggested: bool,
    start: DateTime,
    end: DateTime,
    all_day: bool,
}

fn local_time(raw: &str, zone: &TimeZone) -> Option<DateTime> {
    raw.parse::<Timestamp>()
        .ok()
        .map(|t| t.to_zoned(zone.clone()).datetime())
        .or_else(|| raw.parse::<DateTime>().ok())
        .or_else(|| {
            raw.parse::<Date>()
                .ok()
                .map(|date| date.to_datetime(Time::midnight()))
        })
}

impl<'a> Slot<'a> {
    fn new(entry: &'a RbWeekEntry, suggested: bool, zone: &TimeZone) -> Option<Self> {
        let all_day =
            entry.all_day || (entry.start.len() == 10 && entry.start.parse::<Date>().is_ok());
        let start = local_time(&entry.start, zone)?;
        let start = if all_day {
            start.date().to_datetime(Time::midnight())
        } else {
            start
        };
        let end = match &entry.end {
            Some(raw) => local_time(raw, zone)?,
            None if all_day => start.checked_add(Span::new().days(1)).ok()?,
            None => start.checked_add(Span::new().hours(1)).ok()?,
        };
        let end = if all_day {
            end.date().to_datetime(Time::midnight())
        } else {
            end
        };
        (end > start).then_some(Self {
            entry,
            suggested,
            start,
            end,
            all_day,
        })
    }

    fn timestamp(&self, raw: Option<&str>, civil: DateTime, zone: &TimeZone) -> Option<Timestamp> {
        if !self.all_day
            && let Some(timestamp) = raw.and_then(|s| s.parse::<Timestamp>().ok())
        {
            return Some(timestamp);
        }
        zone.to_ambiguous_zoned(civil)
            .unambiguous()
            .ok()
            .map(|z| z.timestamp())
    }

    fn payload(&self, zone: &TimeZone) -> Option<Value> {
        let start = self.timestamp(Some(&self.entry.start), self.start, zone)?;
        let end = self.timestamp(self.entry.end.as_deref(), self.end, zone)?;
        if end <= start {
            return None;
        }
        Some(json!({
            "title": self.entry.title,
            "notes": self.entry.note.as_deref().unwrap_or_default(),
            "all_day": self.all_day,
            "start_at": start.to_string(),
            "end_at": end.to_string(),
            "timezone": zone.iana_name().unwrap_or("UTC"),
            "status": "tentative",
        }))
    }
}

fn minute(time: Time) -> f64 {
    f64::from(time.hour()) * 60. + f64::from(time.minute()) + f64::from(time.second()) / 60.
}

fn day_segment(slot: &Slot<'_>, day: Date) -> Option<(f64, f64)> {
    let first = slot.start.date();
    let last = slot.end.date();
    if day < first || day > last {
        return None;
    }
    let start = if day == first {
        minute(slot.start.time())
    } else {
        0.
    };
    let end = if day == last {
        minute(slot.end.time())
    } else {
        1440.
    };
    (end > start).then_some((start, end))
}

fn select_slot(
    slot: &Slot<'_>,
    index: usize,
    day: i64,
    selected: bool,
    held: bool,
    height: f32,
    state: &Entity<controls::State>,
) -> Button {
    let state = state.clone();
    let (text, border, fill) = if slot.suggested && held {
        (rgb(0xffffff), rgb(0x81cfa9), rgb(0x3a7759))
    } else if slot.suggested {
        (
            rgb(SUGGESTED_TEXT),
            rgb(if selected { SUGGESTED_TEXT } else { 0x81cfa9 }),
            gpui::rgba(if selected { 0x3d684f96 } else { 0x3d684f60 }),
        )
    } else {
        (
            rgb(BUSY_TEXT),
            gpui::rgba(if selected { 0xa4caffff } else { 0x96bbff99 }),
            gpui::rgba(if selected { 0x315179b3 } else { 0x31517988 }),
        )
    };
    let label = if slot.all_day {
        format!("{} · {} · All day", slot.entry.title, slot.start.date())
    } else {
        format!(
            "{} · {} – {}",
            slot.entry.title,
            slot.start.strftime("%a %b %-d %H:%M"),
            slot.end.strftime(if slot.start.date() == slot.end.date() {
                "%H:%M"
            } else {
                "%a %b %-d %H:%M"
            }),
        )
    };
    let name = if held {
        format!("✓ {}", slot.entry.title)
    } else {
        slot.entry.title.clone()
    };
    // Two 13 px title lines plus 6 px of border and padding. The time takes
    // another 12 px including its gap, so it never crowds out the title.
    let wrap_title = !slot.all_day && height >= 32.;
    let show_time = !slot.all_day && height >= 44.;
    Button::new(format!("week-slot-{index}-{day}"))
        .small()
        .toggled(selected)
        .accessibility_label(label.clone())
        .tooltip(label)
        .cursor_pointer()
        .h_full()
        .w_full()
        .min_w_0()
        .px(px(3.))
        .py(px(2.))
        .rounded(px(6.))
        .border_1()
        .border_color(border)
        .when(!slot.suggested, |b| b.border_l(px(2.)))
        .when(slot.suggested && !held, |b| b.border_dashed())
        .bg(fill)
        .text_color(text)
        .child(
            stack()
                .gap(px(1.))
                .size_full()
                .when(!show_time, |d| d.justify_center())
                .text_size(px(11.))
                .line_height(px(13.))
                .child(
                    strong(name)
                        .flex_shrink_0()
                        .when(wrap_title, |d| {
                            d.whitespace_normal().line_clamp(2).text_ellipsis()
                        })
                        .when(!wrap_title, |d| d.truncate()),
                )
                .when(show_time, |d| {
                    d.child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(10.))
                            .line_height(px(11.))
                            .truncate()
                            .child(slot.start.strftime("%H:%M").to_string()),
                    )
                }),
        )
        .on_click(move |_, w, cx| {
            cx.stop_propagation();
            state.update(cx, |s, cx| {
                s.cursor = Some(index);
                cx.notify();
            });
            w.refresh();
        })
}

pub(in crate::shell::rich) fn week(
    base: Div,
    v: &RbWeek,
    state: &Entity<controls::State>,
    s: &controls::State,
    reply: Option<&Reply>,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let Some(first) = v.start.get(..10).and_then(|day| day.parse::<Date>().ok()) else {
        return base.child(header(
            v.title.clone().unwrap_or_else(|| "Week".into()),
            Some(v.start.clone()),
        ));
    };
    let days: Vec<_> = (0..v.days)
        .filter_map(|offset| first.checked_add(Span::new().days(offset)).ok())
        .collect();
    let last = days.last().copied().unwrap_or(first);
    let known_zone = v.time_zone.as_deref().and_then(|tz| TimeZone::get(tz).ok());
    let zone = known_zone.clone().unwrap_or_else(TimeZone::system);
    let zone_label = zone.iana_name().unwrap_or("Local time");
    let range = if first == last {
        first.strftime("%B %-d").to_string()
    } else if first.month() == last.month() && first.year() == last.year() {
        format!("{}–{}", first.strftime("%B %-d"), last.day())
    } else {
        format!(
            "{} – {}",
            first.strftime("%b %-d, %Y"),
            last.strftime("%b %-d, %Y")
        )
    };
    let mut base = base.child(
        header(
            v.title.clone().unwrap_or_else(|| range.clone()),
            Some(if v.title.is_some() {
                format!("{range} · {zone_label} · {} days", days.len())
            } else {
                format!("{zone_label} · {} days", days.len())
            }),
        )
        .child(
            row()
                .child(pill("Busy", BUSY_TEXT))
                .child(pill("Suggested", SUGGESTED_TEXT)),
        ),
    );

    let entries = v
        .events
        .iter()
        .map(|entry| (entry, false))
        .chain(v.suggestions.iter().map(|entry| (entry, true)));
    let (mut slots, mut outside) = (Vec::new(), Vec::new());
    for (entry, suggested) in entries {
        if let Some(slot) = Slot::new(entry, suggested, &zone)
            && days.iter().any(|day| day_segment(&slot, *day).is_some())
        {
            slots.push(slot);
        } else {
            outside.push((entry, suggested));
        }
    }
    let selected = s
        .cursor
        .filter(|&i| i < slots.len())
        .or_else(|| slots.iter().position(|slot| slot.suggested))
        .or_else(|| (!slots.is_empty()).then_some(0));
    let writes = Writes::new(reply, window, cx);
    let receipts: Vec<_> = slots
        .iter()
        .map(|slot| {
            writes
                .as_ref()
                .filter(|_| slot.suggested)
                .map(|writes| writes.receipt(format!("week-slot-{}", slot.entry.index), window, cx))
        })
        .collect();
    let held = |i: usize| {
        receipts[i]
            .as_ref()
            .is_some_and(|r| r.read(cx).id.is_some())
    };
    let placement = |index: usize, day: i64, height: f32| {
        select_slot(
            &slots[index],
            index,
            day,
            selected == Some(index),
            held(index),
            height,
            state,
        )
    };

    let mut day_blocks = vec![Vec::new(); days.len()];
    let mut all_days = Vec::new();
    for (i, slot) in slots.iter().enumerate() {
        let mut covered = Vec::new();
        for (day, date) in days.iter().enumerate() {
            if let Some((start_minute, end_minute)) = day_segment(slot, *date) {
                if slot.all_day {
                    covered.push(day as i64);
                } else {
                    day_blocks[day].push(RbWeekBlock {
                        item_index: i as i64,
                        day: day as i64,
                        start_minute,
                        end_minute,
                        column: 0,
                        column_count: 1,
                    });
                }
            }
        }
        if let (Some(&first_day), Some(&last_day)) = (covered.first(), covered.last()) {
            all_days.push(RbWeekAllDayBar {
                item_index: i as i64,
                first_day,
                last_day,
                lane: 0,
            });
        }
    }
    let all_days = rb_week_assign_lanes(all_days);
    let timed = TimedGrid::new(day_blocks, v.day_start_hour, v.day_end_hour);
    let height = timed.height();
    let hours = timed.hours;
    let tick = if hours.end - hours.start <= 8 { 2 } else { 3 };
    let ticks = || {
        (hours.start..hours.end)
            .step_by(tick)
            .chain(std::iter::once(hours.end))
    };
    let label_row = div()
        .flex()
        .child(div().w(px(GUTTER)).flex_none())
        .children(days.iter().map(|date| {
            strong(date.strftime("%a %-d").to_string())
                .flex_1()
                .text_center()
                .text_size(px(11.))
        }));
    let mut grid = stack()
        .gap(px(3.))
        .min_w(px(GUTTER + days.len() as f32 * timed.min_day_width()))
        .w_full()
        .child(label_row);
    if let Some(lane) = all_days.iter().map(|bar| bar.lane).max() {
        let lane_height = MIN_SLOT_HEIGHT + SLOT_GAP;
        grid = grid.child(
            div().pl(px(GUTTER)).child(
                div()
                    .relative()
                    .h(px((lane + 1) as f32 * lane_height))
                    .children(all_days.iter().map(|bar| {
                        div()
                            .absolute()
                            .left(relative(bar.first_day as f32 / days.len() as f32))
                            .w(relative(
                                (bar.last_day - bar.first_day + 1) as f32 / days.len() as f32,
                            ))
                            .top(px(bar.lane as f32 * lane_height))
                            .h(px(MIN_SLOT_HEIGHT))
                            .px(px(2.))
                            .child(placement(
                                bar.item_index as usize,
                                bar.first_day,
                                MIN_SLOT_HEIGHT,
                            ))
                    })),
            ),
        );
    }
    grid = grid.child(
        div()
            .flex()
            .pb(px(3.))
            .child(
                div()
                    .relative()
                    .w(px(GUTTER))
                    .flex_none()
                    .children(ticks().map(|hour| {
                        div()
                            .absolute()
                            .top(px((timed.offset((hour * 60) as f64)
                                - HOUR_LABEL_HEIGHT / 2.)
                                .max(0.)))
                            .text_size(px(10.))
                            .line_height(px(HOUR_LABEL_HEIGHT))
                            .text_color(rgb(MUTED))
                            .child(hour.to_string())
                    })),
            )
            .children(timed.days.iter().map(|blocks| {
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h(px(height))
                    .border_l_1()
                    .border_color(rgb(BORDER))
                    .children(ticks().map(|hour| {
                        div()
                            .absolute()
                            .top(px(timed.offset((hour * 60) as f64)))
                            .w_full()
                            .h(px(1.))
                            .bg(rgb(BORDER))
                    }))
                    .children(blocks.iter().map(|b| {
                        let height = timed.slot_height(b);
                        div()
                            .absolute()
                            .top(px(timed.offset(b.start_minute)))
                            .left(relative(b.column as f32 / b.column_count as f32))
                            .w(relative(1. / b.column_count as f32))
                            .h(px(height))
                            .px(px(1.))
                            .overflow_hidden()
                            .child(placement(b.item_index as usize, b.day, height))
                    }))
            })),
    );
    base = base.child(style::contain_scroll(
        "scroll-week-grid",
        div()
            .id("week-grid")
            .min_w_0()
            .overflow_x_scroll()
            .child(grid),
    ));

    if let Some(i) = selected {
        let slot = &slots[i];
        let when = if slot.all_day {
            "All day".into()
        } else {
            let end_format = if slot.start.date() == slot.end.date() {
                "%H:%M"
            } else {
                "%a %-d %H:%M"
            };
            let start = slot.start.strftime("%H:%M");
            let end = slot.end.strftime(end_format);
            match slot.payload(&zone) {
                Some(payload) => {
                    let start_at = payload["start_at"]
                        .as_str()
                        .and_then(|s| s.parse::<Timestamp>().ok());
                    let end_at = payload["end_at"]
                        .as_str()
                        .and_then(|s| s.parse::<Timestamp>().ok());
                    let minutes = start_at
                        .zip(end_at)
                        .map_or(0, |(a, b)| (b.as_second() - a.as_second()) / 60);
                    format!("{start} – {end} · {minutes} min")
                }
                None => format!("{start} – {end}"),
            }
        };
        let mut actions = footer()
            .child(hig::icon(gpui_kit_assets::IconName::Clock, MUTED, 16.))
            .child(
                stack()
                    .flex_1()
                    .gap(px(1.))
                    .child(strong(format!(
                        "{} · {}",
                        slot.entry.title,
                        slot.start.strftime("%a %-d")
                    )))
                    .child(muted(when))
                    .children(slot.entry.note.clone().map(muted)),
            );
        if let (Some(writes), Some(receipt)) = (&writes, &receipts[i]) {
            let receipt_data = receipt.read(cx);
            if let Some(id) = receipt_data.id.as_ref() {
                actions = actions.child(
                    writes.bind(
                        control(
                            "week-hold",
                            if receipt_data.pending {
                                "Removing…"
                            } else {
                                "Remove hold"
                            },
                        )
                        .disabled(receipt_data.pending),
                        receipt,
                        Method::DELETE,
                        format!("{CALENDAR}/{id}"),
                        None,
                    ),
                );
            } else if v.time_zone.is_none() || known_zone.is_some() {
                if let Some(data) = slot.payload(&zone) {
                    actions = actions.child(
                        writes.bind(
                            control(
                                "week-hold",
                                if receipt_data.pending {
                                    "Holding…"
                                } else {
                                    "Hold slot"
                                },
                            )
                            .primary()
                            .disabled(receipt_data.pending),
                            receipt,
                            Method::POST,
                            CALENDAR.into(),
                            Some(data),
                        ),
                    );
                } else {
                    actions =
                        actions.child(muted("This time needs an explicit UTC offset.".into()));
                }
            } else {
                actions = actions.child(muted("Unknown calendar time zone.".into()));
            }
            actions = actions.children(receipt_data.error.map(|e| muted(e.into())));
        } else if !slot.suggested {
            actions = actions.child(pill("Scheduled", MUTED));
        }
        base = base.child(actions);
    }
    if !outside.is_empty() {
        base = base.child(stack().child(strong("Outside the grid")).children(
            outside.into_iter().map(|(entry, suggested)| {
                row()
                    .flex_wrap()
                    .child(strong(entry.title.clone()))
                    .child(muted(entry.start.clone()))
                    .children(entry.end.clone().map(muted))
                    .when(suggested, |d| d.child(pill("Suggested", SUGGESTED_TEXT)))
                    .children(entry.note.clone().map(muted))
            }),
        ));
    }
    base
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(item_index: i64, day: i64, start_minute: f64, end_minute: f64) -> RbWeekBlock {
        RbWeekBlock {
            item_index,
            day,
            start_minute,
            end_minute,
            column: 0,
            column_count: 1,
        }
    }

    #[test]
    fn short_events_get_title_space_and_columns_for_visual_collisions() {
        let grid = TimedGrid::new(
            vec![
                vec![
                    block(0, 0, 570., 585.),
                    block(1, 0, 585., 600.),
                    block(2, 0, 590., 615.),
                    block(3, 0, 660., 675.),
                ],
                vec![block(4, 1, 570., 585.)],
            ],
            8,
            19,
        );
        let monday = &grid.days[0];
        assert_eq!(
            monday
                .iter()
                .map(|b| (b.item_index, b.column, b.column_count))
                .collect::<Vec<_>>(),
            [(0, 0, 3), (1, 1, 3), (2, 2, 3), (3, 0, 1)]
        );
        assert!(monday.iter().all(|b| grid.slot_height(b) >= 22.));
        assert_eq!(grid.days[1][0].column_count, 1);
        assert_eq!(monday[0].start_minute, grid.days[1][0].start_minute);
        assert!(grid.min_day_width() >= 3. * MIN_OVERLAP_LANE_WIDTH);
        assert_eq!(grid.height(), GRID_HEIGHT + HOUR_LABEL_HEIGHT / 2.);
    }

    #[test]
    fn late_short_event_keeps_its_start_and_fits_below_the_final_tick() {
        let grid = TimedGrid::new(vec![vec![block(0, 0, 1439., 1440.)]], 8, 19);
        let event = &grid.days[0][0];
        assert_eq!(grid.hours, RbWeekHours { start: 8, end: 24 });
        assert_eq!(grid.offset(480.), 0.);
        assert_eq!(grid.offset(960.), GRID_HEIGHT / 2.);
        assert_eq!(grid.offset(1440.), GRID_HEIGHT);
        assert_eq!(event.start_minute, 1439.);
        assert_eq!(grid.slot_height(event), MIN_SLOT_HEIGHT);
        assert_eq!(grid.height(), grid.offset(1439.) + MIN_SLOT_HEIGHT);
        assert!(grid.height() <= GRID_HEIGHT + MIN_SLOT_HEIGHT);
        assert_eq!(grid.min_day_width(), MIN_DAY_WIDTH);
    }

    #[test]
    fn holds_send_calendar_create_fields_with_original_times() {
        let v = interactive::week::parse_rb_week(
            r#"{"start":"2026-12-07","suggestions":[{"title":"Hold","start":"2026-12-07T09:30","end":"2026-12-07T09:45","note":"Review"}]}"#.into(),
        )
        .unwrap();
        let zone = TimeZone::get("America/Los_Angeles").unwrap();
        let slot = Slot::new(&v.suggestions[0], true, &zone).unwrap();
        assert_eq!(
            slot.payload(&zone),
            Some(json!({
                "title": "Hold",
                "notes": "Review",
                "all_day": false,
                "start_at": "2026-12-07T17:30:00Z",
                "end_at": "2026-12-07T17:45:00Z",
                "timezone": "America/Los_Angeles",
                "status": "tentative",
            }))
        );
    }

    #[test]
    fn offset_events_are_placed_in_grid_zone_and_split_at_midnight() {
        let v = interactive::week::parse_rb_week(r#"{"start":"2026-12-07","suggestions":[{"title":"Late work","start":"2026-12-08T07:00:00Z","end":"2026-12-08T08:30:00Z"}]}"#.into()).unwrap();
        let zone = TimeZone::get("America/Los_Angeles").unwrap();
        let slot = Slot::new(&v.suggestions[0], true, &zone).unwrap();
        assert_eq!(
            day_segment(&slot, "2026-12-07".parse().unwrap()),
            Some((1380., 1440.))
        );
        assert_eq!(
            day_segment(&slot, "2026-12-08".parse().unwrap()),
            Some((0., 30.))
        );
        assert_eq!(slot.payload(&zone).unwrap()["status"], "tentative");
        assert_eq!(
            slot.payload(&zone).unwrap()["start_at"],
            "2026-12-08T07:00:00Z"
        );
    }

    #[test]
    fn ambiguous_suggestion_stays_visible_and_cannot_create_a_hold() {
        let v = interactive::week::parse_rb_week(r#"{"start":"2026-11-01","suggestions":[{"title":"Overlap","start":"2026-11-01T01:30:00","end":"2026-11-01T02:30:00"}]}"#.into()).unwrap();
        let zone = TimeZone::get("America/Los_Angeles").unwrap();
        let slot = Slot::new(&v.suggestions[0], true, &zone).unwrap();
        assert!(day_segment(&slot, slot.start.date()).is_some());
        assert!(slot.payload(&zone).is_none());
    }
}
