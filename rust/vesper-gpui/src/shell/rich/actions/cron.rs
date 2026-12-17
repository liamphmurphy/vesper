use super::*;
use controls::{State, caption, card_box, card_heading, card_line, card_pill, card_row, chip};
use engineering::{RbCron, RbCronSchedule};
use jiff::{Timestamp, civil::Time, tz::TimeZone};

pub(in crate::shell::rich) fn cron(base: Div, v: &RbCron, state: &Entity<State>, s: &State) -> Div {
    let tz = v
        .timezone
        .as_deref()
        .map_or_else(|| Ok(TimeZone::system()), TimeZone::get);
    let zone_label = v.timezone.as_deref().unwrap_or("Local time");
    let local_label = zone_label
        .rsplit('/')
        .next()
        .unwrap_or(zone_label)
        .replace('_', " ");
    let utc = s.expanded.unwrap_or(false);
    let now = Timestamp::now();
    let display_zone = if utc {
        Some(TimeZone::UTC)
    } else {
        tz.as_ref().ok().cloned()
    };
    let subtitle = display_zone.as_ref().map_or_else(
        || zone_label.to_owned(),
        |zone| {
            format!(
                "{} · {}",
                now.to_zoned(zone.clone()).strftime("%B %Y"),
                if utc { "UTC" } else { zone_label }
            )
        },
    );
    let title = v
        .title
        .clone()
        .or_else(|| {
            let [entry] = v.entries.as_slice() else {
                return None;
            };
            entry.label.clone()
        })
        .unwrap_or_else(|| "Schedule".into());
    base.child(
        card_row()
            .child(card_heading(title, subtitle))
            .when(tz.is_ok(), |header| {
                header.child(
                    card_row()
                        .gap(px(2.))
                        .rounded(px(10.))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .bg(rgb(hig::SUNKEN))
                        .p(px(3.))
                        .child(chip("cron-local", local_label, !utc, state, |s| {
                            s.expanded = Some(false)
                        }))
                        .child(chip("cron-utc", "UTC", utc, state, |s| {
                            s.expanded = Some(true)
                        })),
                )
            }),
    )
    .when(tz.is_err(), |card| {
        card.child(muted(format!("Unknown time zone · {zone_label}")).text_color(rgb(hig::RED)))
    })
    .children(v.entries.iter().enumerate().map(|(i, entry)| {
        let has_label = entry.label.is_some() && (v.entries.len() > 1 || v.title.is_some());
        let schedule = entry.parsed.as_ref().filter(|schedule| !schedule.is_reboot);
        let mut section = div().flex().flex_col().min_w_0();
        let schedule_box = card_box()
            .when(has_label, |b| {
                b.child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(entry.heading()),
                )
            })
            .child(
                card_row()
                    .justify_between()
                    .child(special::mono(entry.schedule.clone()).flex_1())
                    .child(copy(
                        ("cron-copy", i),
                        "Copy schedule",
                        entry.schedule.clone(),
                    )),
            )
            .when_some(schedule, |b, schedule| {
                b.child(
                    div().flex().gap(px(4.)).children(
                        ["M", "T", "W", "T", "F", "S", "S"]
                            .into_iter()
                            .enumerate()
                            .map(|(day, label)| {
                                let active =
                                    schedule.days_of_week.contains(&(((day + 1) % 7) as i64));
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .h(px(34.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(6.))
                                    .text_size(px(11.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .bg(rgb(if active { hig::GREEN } else { MUTED })
                                        .opacity(if active { 0.25 } else { 0.08 }))
                                    .text_color(rgb(if active { hig::GREEN } else { MUTED }))
                                    .child(label)
                            }),
                    ),
                )
            });
        section = section
            .child(schedule_box)
            .children(
                entry
                    .error
                    .clone()
                    .map(|e| muted(e).text_color(rgb(hig::RED))),
            )
            .when(schedule.is_none() || tz.is_err(), |section| {
                section.children(entry.description().map(muted))
            });
        if let (Some(schedule), Ok(zone), Some(display)) = (schedule, &tz, &display_zone) {
            let next = occurrences(schedule, now, zone);
            let date = now.to_zoned(display.clone()).strftime("%b %-d").to_string();
            let heading = if next.len() == 5 {
                "NEXT FIVE RUNS"
            } else {
                "NEXT RUNS"
            };
            section = section
                .child(card_line().child(caption(format!("{heading} · FROM {date}"), MUTED)));
            if next.is_empty() {
                section = section.child(muted("No occurrences found in the next 32 years".into()));
            }
            let count = next.len();
            section = section.children(next.into_iter().enumerate().map(|(n, timestamp)| {
                let time = timestamp.to_zoned(display.clone());
                card_line()
                    .when(n + 1 == count, |row| row.border_b_0())
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(94.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(time.strftime("%a, %b %-d").to_string()),
                    )
                    .when(n == 0, |row| row.child(card_pill("Next", hig::GREEN)))
                    .child(special::mono(time.strftime("%H:%M %Z").to_string()))
            }));
        }
        section.children(
            entry
                .command
                .as_deref()
                .map(|command| shell_command(("cron-command", i), command)),
        )
    }))
}

fn matches_day(schedule: &RbCronSchedule, date: jiff::civil::Date) -> bool {
    let dom = schedule.days_of_month.contains(&i64::from(date.day()));
    let dow = schedule
        .days_of_week
        .contains(&i64::from(date.weekday().to_sunday_zero_offset()));
    schedule.months.contains(&i64::from(date.month()))
        && ((dom && dow) || (!schedule.dom_star && !schedule.dow_star && (dom || dow)))
}

fn occurrences(schedule: &RbCronSchedule, now: Timestamp, zone: &TimeZone) -> Vec<Timestamp> {
    if schedule.is_reboot {
        return vec![];
    }
    let mut date = now.to_zoned(zone.clone()).date();
    let mut next = Vec::new();
    // Sparse schedules such as Feb 29 still need five rows. Evaluate only the
    // schedule's hours and minutes on dates that match its calendar fields.
    for _ in 0..(32 * 366) {
        if matches_day(schedule, date) {
            let mut day = Vec::new();
            for &hour in &schedule.hours {
                for &minute in &schedule.minutes {
                    let Ok(time) = Time::new(hour as i8, minute as i8, 0, 0) else {
                        continue;
                    };
                    let wall_time = date.to_datetime(time);
                    let candidate = zone.to_ambiguous_timestamp(wall_time);
                    for t in [candidate.earlier(), candidate.later()]
                        .into_iter()
                        .flatten()
                    {
                        // A nonexistent wall time resolves to a different clock
                        // reading. A repeated one contributes both real instants.
                        if t > now && t.to_zoned(zone.clone()).datetime() == wall_time {
                            day.push(t);
                        }
                    }
                }
            }
            day.sort_unstable();
            day.dedup();
            next.extend(day.into_iter().take(5 - next.len()));
            if next.len() == 5 {
                break;
            }
        }
        let Ok(tomorrow) = date.tomorrow() else { break };
        date = tomorrow;
    }
    next
}

#[cfg(test)]
mod tests {
    use super::*;
    use engineering::parse_rb_cron_schedule;

    #[test]
    fn preview_keeps_the_schedule_zone_when_displaying_in_utc() {
        let schedule = parse_rb_cron_schedule("0 9 * * MON,WED,FRI".into()).unwrap();
        let now = "2026-12-06T00:00:00Z".parse().unwrap();
        let zone = TimeZone::get("America/Los_Angeles").unwrap();
        let next = occurrences(&schedule, now, &zone);
        assert_eq!(next.len(), 5);
        assert_eq!(
            next[0]
                .to_zoned(zone)
                .strftime("%a %d %H:%M %Z")
                .to_string(),
            "Mon 07 09:00 PST"
        );
        assert_eq!(next[0].to_zoned(TimeZone::UTC).hour(), 17);
    }

    #[test]
    fn preview_honors_cron_day_or_semantics_and_dst_gaps() {
        let zone = TimeZone::get("America/Los_Angeles").unwrap();
        let schedule = parse_rb_cron_schedule("30 2 20 3 SUN".into()).unwrap();
        let now = "2026-03-08T00:00:00Z".parse().unwrap();
        let next = occurrences(&schedule, now, &zone);
        assert_eq!(next[0].to_zoned(zone.clone()).day(), 15);
        assert_eq!(next[1].to_zoned(zone).day(), 20);
    }

    #[test]
    fn preview_orders_both_real_instants_when_the_clock_repeats() {
        let zone = TimeZone::get("America/Los_Angeles").unwrap();
        let schedule = parse_rb_cron_schedule("30 1 * * *".into()).unwrap();
        let next = occurrences(&schedule, "2026-11-01T00:00:00Z".parse().unwrap(), &zone);
        assert_eq!(
            next[0],
            "2026-11-01T08:30:00Z".parse::<Timestamp>().unwrap()
        );
        assert_eq!(
            next[1],
            "2026-11-01T09:30:00Z".parse::<Timestamp>().unwrap()
        );
    }
}
