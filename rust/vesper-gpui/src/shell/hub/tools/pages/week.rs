//! The selected preview is local until the existing confirmation flow submits it.
use super::*;
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use jiff::{Span, Timestamp, civil::Date, tz::TimeZone};
use vesper_client_rich_blocks::interactive::cards::{RbWeekBlock, rb_week_assign_columns};
#[derive(Default)]
pub(super) struct Week {
    start: Option<Date>,
    selected: Option<String>,
    alternate: Option<(String, Timestamp)>,
    weekend: bool,
    scroll: ScrollHandle,
    agenda: bool,
    receipt: Option<(Value, Value)>,
}
fn monday(d: Date) -> Date {
    d - Span::new().days(d.weekday().to_monday_zero_offset())
}
fn today() -> Date {
    jiff::Zoned::now().date()
}
impl Week {
    fn first(&self) -> Date {
        self.start.unwrap_or_else(|| monday(today()))
    }
    pub(super) fn path(&self) -> String {
        let first = self.first();
        let at = |d: Date| {
            d.to_zoned(TimeZone::system())
                .map(|z| z.timestamp().to_string())
                .unwrap_or_else(|_| d.to_string())
        };
        format!(
            "calendar/events?start={}&end={}&limit=1000",
            at(first),
            at(first + Span::new().days(7))
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Slot {
    start: Timestamp,
    end: Timestamp,
}
impl Slot {
    fn read(v: &Value) -> Option<Self> {
        let start = field(v, "start_at").parse::<Timestamp>().ok()?;
        let end = field(v, "end_at").parse::<Timestamp>().ok()?;
        (end > start).then_some(Self { start, end })
    }
    fn overlaps(self, b: Self) -> i64 {
        (self.end.min(b.end).as_second() - self.start.max(b.start).as_second()).max(0)
    }
    fn date(self) -> Date {
        self.start.to_zoned(TimeZone::system()).date()
    }
    fn text(self) -> String {
        let a = self.start.to_zoned(TimeZone::system());
        let b = self.end.to_zoned(TimeZone::system());
        format!(
            "{} – {}",
            a.strftime("%a, %b %-d · %-I:%M %p"),
            b.strftime(if a.date() == b.date() {
                "%-I:%M %p"
            } else {
                "%a, %b %-d · %-I:%M %p"
            })
        )
    }
}
// Complex edits retain their full review in Proposals. A time-only preview
// must never hide a simultaneous attendee, title, location or notes edit.
pub(super) fn meeting(p: &Value) -> Option<Slot> {
    let v = &p["payload_json"];
    let t = &p["target"];
    if p["kind"] != "update_event"
        || p["status"] != "pending"
        || !valid(field(p, "id"))
        || !valid(field(v, "event_id"))
        || !t["updated_at"].is_string()
        || t["all_day"] == true
        || !field(t, "recurrence_rule").is_empty()
        || t["status"] == "cancelled"
        || v.as_object()?.iter().any(|(key, val)| {
            !val.is_null()
                && !matches!(key.as_str(), "start_at" | "end_at" | "event_id")
                && !(key == "clear_coords" && val == false)
                && t[key] != *val
        })
    {
        return None;
    }
    Slot::read(t)?;
    Slot::read(v)
}

fn clashes<'a>(events: &'a [Value], id: &str, slot: Slot) -> Vec<(&'a str, i64)> {
    events
        .iter()
        .filter(|v| v["id"] != id && v["status"] != "cancelled")
        .filter_map(|v| {
            let overlap = slot.overlaps(Slot::read(v)?);
            (overlap > 0).then(|| (field(v, "title"), (overlap + 59) / 60))
        })
        .collect()
}

fn alternative(
    events: &[Value],
    id: &str,
    slot: Slot,
    original: Slot,
    now: Timestamp,
) -> Option<Slot> {
    let d = slot.date();
    let duration = slot.end.as_second() - slot.start.as_second();
    let mut options = Vec::new();
    for i in 18..34 {
        let Ok(z) = TimeZone::system()
            .to_ambiguous_zoned(d.at(i / 2, (i % 2) * 30, 0, 0))
            .unambiguous()
        else {
            continue;
        };
        let start = z.timestamp();
        let Ok(end) = start.checked_add(Span::new().seconds(duration)) else {
            continue;
        };
        let stop = end.to_zoned(TimeZone::system());
        let test = Slot { start, end };
        if start >= now
            && test != slot
            && test != original
            && stop.date() == d
            && (stop.hour() < 17 || stop.time() == jiff::civil::time(17, 0, 0, 0))
            && clashes(events, id, test).is_empty()
        {
            options.push(test)
        }
    }
    options.into_iter().min_by_key(|s| {
        (
            s.start < slot.start,
            s.start.as_second().abs_diff(slot.start.as_second()),
        )
    })
}
fn choose(
    p: &Value,
    start: Option<Timestamp>,
) -> impl Fn(&mut Workspace, &mut Window, &mut Cx) + use<> {
    let id = string(p, "id");

    move |ws, _, _| {
        let week = &mut ws.hub.tools.pages.week;
        week.selected = Some(id.clone());
        week.alternate = start.map(|s| (id.clone(), s));
        ws.hub.confirmation = None;
    }
}
impl Workspace {
    pub(super) fn record_meeting_change(&mut self, path: &str, res: &Value) {
        if path.ends_with("/reschedule") {
            let proposal = self
                .hub
                .rows("Calendar proposals", "proposals")
                .iter()
                .find(|p| p["id"] == res["proposal"]["id"])
                .cloned();
            if let Some(p) = proposal {
                let state = &mut self.hub.tools.pages.week;
                state.receipt = Some((p, res["event"].clone()));
                state.alternate = None;
                self.hub.notice = Some("Meeting moved".into());
            }
        } else if let Some((_, event)) = &self.hub.tools.pages.week.receipt
            && path == format!("calendar/events/{}", field(event, "id"))
        {
            self.hub.tools.pages.week.receipt = None;
        }
    }
    pub(in crate::shell) fn recent_meeting(&self, space: &str) -> Option<(String, String)> {
        let (p, event) = self.hub.tools.pages.week.receipt.as_ref()?;
        if p["space_id"] != space {
            return None;
        }
        Some((
            format!("{} rescheduled", field(event, "title")),
            Slot::read(event)?.text(),
        ))
    }
    pub(in crate::shell) fn open_event_result(
        &mut self,
        event: &Value,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(slot) = Slot::read(event) else {
            self.desktop.warning = Some("This event has no valid time.");
            return;
        };
        let date = crate::shell::proposals::all_day_dates(event)
            .map_or_else(|| slot.date(), |(first, _)| first);
        let state = &mut self.hub.tools.pages;
        state.week = Week {
            start: Some(monday(date)),
            agenda: true,
            weekend: true,
            receipt: state.week.receipt.take(),
            ..Default::default()
        };
        state.section.insert(Calendar, 4);
        self.choose_tool(Route::Page(Calendar), w, cx);
        let event = event.clone();
        let time = if event["all_day"] == true {
            format!("{date} · All day")
        } else {
            slot.text()
        };
        let detail = format!(
            "{time}\n{}\n{}",
            field(&event, "location"),
            field(&event, "notes")
        );
        self.show_sheet(
            Sheet::new(string(&event, "title"), detail)
                .on_cancel("Close", |_, _, _| {})
                .action("Edit event", move |ws, _, w, cx| {
                    ws.close_sheet(cx);
                    ws.event_form(event.clone(), false, w, cx);
                    Ok(())
                }),
            w,
            cx,
        )
    }
    pub(in crate::shell) fn show_moved_meeting(&mut self, w: &mut Window, cx: &mut Cx) {
        self.hub.tools.pages.section.insert(Calendar, 4);
        self.choose_tool(Route::Page(Calendar), w, cx)
    }
    pub(in crate::shell) fn review_calendar_proposal(
        &mut self,
        p: &Value,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let state = &mut self.hub.tools.pages;
        if let Some(slot) = meeting(p) {
            state.week = Week {
                start: Some(monday(slot.date())),
                selected: Some(string(p, "id")),
                ..Default::default()
            };
            state.section.insert(Calendar, 4);
        } else {
            state.section.insert(Calendar, 2);
        }
        self.choose_tool(Route::Page(Calendar), w, cx)
    }
    pub(super) fn calendar_week(&self, width: f32, cx: &Cx) -> Div {
        let week = &self.hub.tools.pages.week;
        let first = week.first();
        let last = first + Span::new().days(7);
        let events = self.entries(Calendar);
        let proposals = self.hub.rows("Calendar proposals", "proposals");
        let moves = proposals
            .iter()
            .filter_map(|p| meeting(p).map(|s| (p, s)))
            .filter(|(_, s)| s.date() >= first && s.date() < last)
            .collect::<Vec<_>>();
        // Never replace a specifically requested proposal with an unrelated one
        // when it was resolved on another device or dropped out of the page.
        let selected = week.selected.as_ref().map_or(0, |id| {
            moves
                .iter()
                .position(|(p, _)| field(p, "id") == id)
                .unwrap_or(moves.len())
        });
        let ready = ["Events", "Calendar proposals"]
            .iter()
            .all(|k| !self.hub.pending.contains_key(k) && !self.hub.data(k).is_null())
            && events.len() < 1000;
        let mut preview = None;
        let mut side = None;
        if let Some((p, event)) = &week.receipt
            && let Some(old) = Slot::read(&p["target"])
            && let Some(new) = Slot::read(event)
        {
            let mut panel = stack()
                .p_4()
                .gap_3()
                .bg(rgb(hig::CHROME))
                .border_l_1()
                .border_color(rgb(BORDER))
                .child(
                    row()
                        .child(label("Meeting moved").text_lg().flex_1())
                        .child(chip("Updated", GREEN)),
                )
                .child(label(string(event, "title")).text_lg())
                .child(muted("Original time"))
                .child(label(old.text()))
                .child(muted("New time"))
                .child(label(new.text()).text_color(rgb(GREEN)));
            if monday(new.date()) != first {
                panel = panel.child(link(
                    "show-rescheduled-week",
                    "Go to meeting week",
                    cx,
                    move |ws, w, cx| {
                        ws.hub.tools.pages.week.start = Some(monday(new.date()));
                        ws.choose_tool(Route::Page(Calendar), w, cx)
                    },
                ));
            }
            if valid(field(p, "space_id")) {
                let space = string(p, "space_id");
                panel = panel.child(
                    link(
                        "return-space",
                        format!("Back to {}", field(p, "space_name")),
                        cx,
                        move |ws, w, cx| ws.show_spaces(Some(space.clone()), w, cx),
                    )
                    .primary(),
                );
            }
            let restore = json!({
                "start_at":old.start.to_string(),
                "end_at":old.end.to_string(),
                "expected_updated_at":event["updated_at"]
            });
            let prompt = format!(
                "Restore {} to {}? This changes the time for all attendees.",
                field(event, "title"),
                old.text()
            );
            panel = panel
                .child(
                    change(
                        "undo-move",
                        "Undo move…",
                        cx,
                        prompt,
                        Method::PATCH,
                        format!("calendar/events/{}", field(event, "id")),
                        Some(restore),
                    )
                    .disabled(!event["updated_at"].is_string() || self.hub.busy),
                )
                .child(link("done-move", "Done", cx, |ws, _, _| {
                    ws.hub.tools.pages.week.receipt = None
                }));
            side = Some(panel);
        } else if let Some(&(p, proposed)) = moves.get(selected) {
            let target = &p["target"];
            let original = Slot::read(target).expect("validated meeting");
            let id = field(&p["payload_json"], "event_id");
            let pid = field(p, "id");
            let conflicts = clashes(events, id, proposed);
            let free = ready
                .then(|| alternative(events, id, proposed, original, Timestamp::now()))
                .flatten();
            let alt = free.filter(|s| {
                week.alternate
                    .as_ref()
                    .is_some_and(|(k, t)| k == pid && *t == s.start)
            });
            let choice = alt.unwrap_or(proposed);
            let overlap = alt.is_none() && !conflicts.is_empty();
            preview = Some((id, original, choice, overlap, field(target, "title")));
            let name = if field(p, "persona_name").is_empty() {
                "Calendar assistant".into()
            } else {
                string(p, "persona_name")
            };
            let time = field(p, "created_at")
                .parse::<Timestamp>()
                .map(|t| {
                    t.to_zoned(TimeZone::system())
                        .strftime("%-I:%M %p")
                        .to_string()
                })
                .unwrap_or_default();
            let mut panel = stack()
                .p_4()
                .gap_3()
                .bg(rgb(hig::CHROME))
                .border_l_1()
                .border_color(rgb(BORDER))
                .child(
                    row()
                        .child(label("Review change").text_lg().flex_1())
                        .child(chip("Proposal", BLUE)),
                );
            if moves.len() > 1 {
                let next = moves[(selected + 1) % moves.len()].0.clone();
                panel = panel.child(link(
                    "next-proposal",
                    format!("{} of {} · Next ›", selected + 1, moves.len()),
                    cx,
                    move |ws, w, cx| ws.review_calendar_proposal(&next, w, cx),
                ));
            }
            panel = panel
                .child(
                    row()
                        .child(
                            div()
                                .rounded_full()
                                .size_7()
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .bg(rgb(hig::PINK))
                                .text_color(rgb(hig::SUNKEN))
                                .child(name.chars().next().unwrap_or('•').to_string()),
                        )
                        .child(
                            stack().child(label(name)).child(muted(
                                [field(p, "space_name"), &time]
                                    .into_iter()
                                    .filter(|v| !v.is_empty())
                                    .collect::<Vec<_>>()
                                    .join(" · "),
                            )),
                        ),
                )
                .child(
                    stack()
                        .gap_1()
                        .child(label(string(target, "title")).text_lg())
                        .child(muted(format!(
                            "{} · {} attendees",
                            field(target, "calendar_name"),
                            n(target, "attendee_count")
                        ))),
                )
                .child(
                    stack()
                        .pt_3()
                        .border_t_1()
                        .border_color(rgb(BORDER))
                        .gap_1()
                        .child(muted("Original time"))
                        .child(label(original.text())),
                )
                .child(muted("Choose a new time"));
            for (i, slot) in [Some(proposed), free].into_iter().enumerate() {
                let Some(slot) = slot else { continue };
                let active = slot == choice;
                let busy = i == 0 && !conflicts.is_empty();
                let detail = if !ready {
                    "Availability unavailable".into()
                } else if busy {
                    conflicts
                        .iter()
                        .map(|(name, min)| format!("Overlaps {name} by {min} min"))
                        .collect::<Vec<_>>()
                        .join(" · ")
                } else {
                    "Free on your calendar".into()
                };
                let select = choose(p, (i == 1).then_some(slot.start));
                panel = panel.child(
                    row()
                        .id(("meeting-time", i))
                        .tab_index(0)
                        .role(Role::Button)
                        .aria_label(format!(
                            "{} · {}{}",
                            slot.text(),
                            detail,
                            if active { " · Selected" } else { "" }
                        ))
                        .focus_visible(row_focus)
                        .cursor_pointer()
                        .border_1()
                        .border_color(rgb(if active { BLUE } else { BORDER }))
                        .rounded_lg()
                        .p_3()
                        .bg(rgb(if active { hig::SELECTED } else { SURFACE }))
                        .child(label(if active { "◉" } else { "○" }).text_color(rgb(BLUE)))
                        .child(
                            stack()
                                .gap_1()
                                .flex_1()
                                .child(label(slot.text()).text_sm())
                                .child(muted(detail).text_color(rgb(if busy || !ready {
                                    GOLD
                                } else {
                                    GREEN
                                }))),
                        )
                        .on_click(cx.listener(move |ws, _, w, cx| {
                            select(ws, w, cx);
                            cx.notify()
                        })),
                );
            }
            if !field(p, "reason").is_empty() {
                panel = panel.child(muted(string(p, "reason")))
            }
            let consequence = if n(target, "attendee_count") > 0 {
                "Moving this meeting changes the time for all attendees."
            } else {
                "Moving this event updates your calendar."
            };
            panel = panel.child(muted(consequence));
            let request = json!({
                "start_at":choice.start.to_string(),
                "end_at":choice.end.to_string(),
                "expected_updated_at":target["updated_at"],
                "allow_overlap":overlap
            });
            let warning = if overlap {
                "This overlaps another event. "
            } else {
                ""
            };
            let question = format!(
                "Move {} from {} to {}? {warning}{consequence}",
                field(target, "title"),
                original.text(),
                choice.text()
            );
            let move_label = format!(
                "Move to {}…",
                choice
                    .start
                    .to_zoned(TimeZone::system())
                    .strftime("%-I:%M %p")
            );
            let button = change(
                "confirm-move",
                move_label,
                cx,
                question,
                Method::POST,
                format!("calendar/proposals/{pid}/reschedule"),
                Some(request),
            )
            .disabled(!ready || self.hub.busy);
            if let Some(slot) = free.filter(|_| overlap) {
                panel = panel
                    .child(
                        link(
                            "preview-free",
                            "Preview free time",
                            cx,
                            choose(p, Some(slot.start)),
                        )
                        .primary(),
                    )
                    .child(button)
            } else {
                panel = panel.child(button.primary())
            }
            panel = panel.child(change(
                "decline-move",
                "Reject…",
                cx,
                format!("Reject the proposed move of {}?", field(target, "title")),
                Method::POST,
                format!("calendar/proposals/{pid}/reject"),
                Some(json!({})),
            ));
            if valid(field(p, "space_id")) {
                let space = string(p, "space_id");
                panel = panel.child(link(
                    "back-to-space",
                    format!("Back to {}", field(p, "space_name")),
                    cx,
                    move |ws, w, cx| ws.show_spaces(Some(space.clone()), w, cx),
                ));
            }
            side = Some(panel)
        }
        let force_weekend = preview.is_some_and(|(_, old, new, _, _)| {
            [old, new]
                .iter()
                .any(|s| s.date() >= first + Span::new().days(5) && s.date() < last)
        });
        let force_weekend = force_weekend
            || week
                .receipt
                .as_ref()
                .and_then(|(_, event)| Slot::read(event))
                .is_some_and(|s| s.date() >= first + Span::new().days(5) && s.date() < last);
        let weekend = week.weekend || force_weekend;
        let days = if weekend { 7 } else { 5 };
        let compact = width < 820. * self.interface_scale;
        let last_day = first + Span::new().days(days - 1);
        let range = format!(
            "{} – {}",
            first.strftime("%b %-d"),
            last_day.strftime("%b %-d, %Y")
        );
        let mut header = row().flex_wrap().gap_1().child(
            label(range)
                .text_size(rems(1.))
                .when(compact, |v| v.w_full())
                .when(!compact, |v| v.flex_1()),
        );
        for delta in [-7, 0, 7] {
            let go = move |ws: &mut Workspace, w: &mut Window, cx: &mut Cx| {
                ws.hub.tools.pages.week = Week {
                    start: (delta != 0).then(|| first + Span::new().days(delta)),
                    weekend: ws.hub.tools.pages.week.weekend,
                    agenda: ws.hub.tools.pages.week.agenda,
                    receipt: ws.hub.tools.pages.week.receipt.take(),
                    ..Default::default()
                };
                ws.choose_tool(Route::Page(Calendar), w, cx)
            };
            header = header.child(match delta {
                0 => link("week-0", "Today", cx, go).tooltip("This week"),
                _ => crate::shell::style::chevron(
                    format!("week-{delta}"),
                    delta > 0,
                    if delta > 0 {
                        "Next week"
                    } else {
                        "Previous week"
                    },
                )
                .on_click(cx.listener(move |ws, _, w, cx| {
                    go(ws, w, cx);
                    cx.notify()
                })),
            });
        }
        header = header
            .child(
                link(
                    "weekend",
                    if weekend { "Weekdays" } else { "7 days" },
                    cx,
                    |ws, _, _| ws.hub.tools.pages.week.weekend ^= true,
                )
                .disabled(force_weekend),
            )
            .child(
                row().gap_1().flex_none().children(
                    [(false, "Week"), (true, "Agenda")]
                        .into_iter()
                        .map(|(agenda, name)| {
                            tab(name, name, week.agenda == agenda).on_click(cx.listener(
                                move |ws, _, _, cx| {
                                    ws.hub.tools.pages.week.agenda = agenda;
                                    cx.notify()
                                },
                            ))
                        }),
                ),
            );
        let mut main = stack()
            .gap_3()
            .when(compact, |v| v.gap_1())
            .min_w_0()
            .child(header);
        if ready && week.selected.is_some() && side.is_none() {
            main = main.child(
                row()
                    .flex_wrap()
                    .child(muted("This move is no longer pending here."))
                    .child(link("other-moves", "Show other moves", cx, |ws, _, _| {
                        ws.hub.tools.pages.week.selected = None;
                        ws.hub.tools.pages.week.alternate = None;
                    })),
            );
        }
        let controls = row()
            .flex_wrap()
            .child(link("new-event", "+ Event", cx, |ws, w, cx| {
                ws.event_form(Value::Null, false, w, cx)
            }))
            .children(
                [
                    (0, "All events".to_owned()),
                    (1, "Reminders".to_owned()),
                    (2, format!("Proposals · {}", proposals.len())),
                    (3, "History".to_owned()),
                ]
                .into_iter()
                .map(|(i, title)| {
                    link(("cal-tab", i), title, cx, move |ws, w, cx| {
                        ws.hub.tools.pages.section.insert(Calendar, i);
                        ws.choose_tool(Route::Page(Calendar), w, cx)
                    })
                }),
            )
            .child(self.tool_actions(Route::Page(Calendar), cx));
        if events.len() >= 1000 {
            main = main.child(muted(
                "Only the first 1,000 events are shown. Availability cannot be verified.",
            ))
        }
        if compact {
            let owner = cx.weak_entity();
            let count = proposals.len();
            main = main.child(
                row()
                    .gap_1()
                    .child(link("quick-event", "+ Event", cx, |ws, w, cx| {
                        ws.event_form(Value::Null, false, w, cx)
                    }))
                    .child(
                        button("calendar-pages", format!("More · {count} proposals"))
                            .dropdown_menu(move |mut menu, _, _| {
                                for (i, name) in ["All events", "Reminders", "Proposals", "History"]
                                    .into_iter()
                                    .enumerate()
                                {
                                    let owner = owner.clone();
                                    menu = menu.item(PopupMenuItem::new(name).on_click(
                                        move |_, w, cx| {
                                            let _ = owner.update(cx, |ws, cx| {
                                                ws.hub.tools.pages.section.insert(Calendar, i);
                                                ws.choose_tool(Route::Page(Calendar), w, cx);
                                            });
                                        },
                                    ));
                                }
                                menu
                            }),
                    )
                    .child(self.tool_actions(Route::Page(Calendar), cx)),
            );
        } else {
            main = main.child(controls);
        }
        if week.agenda {
            let mut list = events
                .iter()
                .filter(|v| v["status"] != "cancelled")
                .filter_map(|v| Some((Slot::read(v)?, v, false)))
                .filter(|(slot, v, _)| {
                    let (begin, end) =
                        crate::shell::proposals::all_day_dates(v).unwrap_or_else(|| {
                            (
                                slot.date(),
                                (slot.end - Span::new().seconds(1))
                                    .to_zoned(TimeZone::system())
                                    .date(),
                            )
                        });
                    begin < first + Span::new().days(days) && end >= first
                })
                .collect::<Vec<_>>();
            if let Some((_, _, choice, _, _)) = preview {
                list.push((choice, &Value::Null, true))
            }
            list.sort_by_key(|(s, _, _)| s.start);
            if list.is_empty() {
                main = main.child(muted("No events this week."))
            }
            for (i, (slot, v, proposed)) in list.into_iter().enumerate() {
                let mut entry = row().border_b_1().border_color(rgb(BORDER)).py_2();
                if proposed {
                    entry = entry
                        .child(chip("Proposed", BLUE))
                        .child(label(slot.text()))
                } else {
                    let event = v.clone();
                    let time = if let Some((d, _)) = crate::shell::proposals::all_day_dates(v) {
                        format!("{} · All day", d.strftime("%a, %b %-d"))
                    } else {
                        slot.text()
                    };
                    entry = entry
                        .child(
                            stack()
                                .flex_1()
                                .child(label(string(v, "title")))
                                .child(muted(time)),
                        )
                        .child(link(("agenda-edit", i), "Edit", cx, move |ws, w, cx| {
                            ws.event_form(event.clone(), false, w, cx)
                        }));
                }
                main = main.child(entry);
            }
        } else {
            let unit = self.interface_scale;
            let available = if side.is_some() && width >= 890. {
                width - 312.
            } else {
                width
            };
            if available < (days as f32 * 126. + 68.) * unit {
                let mut jump = row().flex_wrap().gap_1();
                for day in 0..days {
                    let date = first + Span::new().days(day);
                    let label = date.strftime("%a").to_string();
                    jump = jump.child(
                        link(("show-day", day as usize), label, cx, move |s, _, cx| {
                            let scroll = &s.hub.tools.pages.week.scroll;
                            scroll.set_offset(point(px(-126. * unit * day as f32), px(0.)));
                            cx.notify();
                        })
                        .tooltip(date.strftime("%A, %B %-d").to_string()),
                    );
                }
                main = main.child(jump);
            }
            main = main.child(self.week_grid(first, days, events, preview, cx))
        }
        main = main.child(
            row()
                .flex_wrap()
                .child(hig::icon(Glyph::Clock, hig::SOFT, 16.))
                .child(muted(
                    TimeZone::system()
                        .iana_name()
                        .unwrap_or("Local time")
                        .to_owned(),
                ))
                .when(preview.is_some() && !week.agenda, |d| {
                    d.child(muted("Dashed blocks show the times under review."))
                }),
        );
        match side {
            Some(panel) if width >= 890. => row()
                .items_start()
                .w_full()
                .child(main.flex_1())
                .child(panel.w(px(312.)).flex_none()),
            Some(panel) => stack().gap_3().child(panel).child(main),
            None => main,
        }
    }
}

type Preview<'a> = (&'a str, Slot, Slot, bool, &'a str);
const HOUR: f32 = 61.;
struct Block<'a> {
    title: &'a str,
    slot: Slot,
    color: u32,
    review: bool,
    event: Option<&'a Value>,
}
impl Workspace {
    fn week_grid(
        &self,
        first: Date,
        days: i64,
        events: &[Value],
        preview: Option<Preview>,
        cx: &Cx,
    ) -> impl IntoElement {
        let zone = TimeZone::system();
        let mut blocks = Vec::new();
        let mut all_day = Vec::new();
        for (i, v) in events.iter().enumerate() {
            if v["status"] == "cancelled" || preview.is_some_and(|p| v["id"] == p.0) {
                continue;
            }
            if let Some((start, end)) = crate::shell::proposals::all_day_dates(v) {
                all_day.push(
                    link(
                        ("all-day", i),
                        format!(
                            "{} · {} · All day",
                            start.strftime("%a %-d"),
                            field(v, "title")
                        ),
                        cx,
                        {
                            let event = v.clone();
                            move |ws, w, cx| ws.event_form(event.clone(), false, w, cx)
                        },
                    )
                    .tooltip(format!("{start} – {end}")),
                );
            } else if let Some(slot) = Slot::read(v) {
                let color =
                    u32::from_str_radix(field(v, "calendar_color").trim_start_matches('#'), 16)
                        .ok()
                        .filter(|c| *c <= 0xffffff)
                        .unwrap_or([BLUE, hig::VIOLET, GREEN, hig::PINK][i % 4]);
                blocks.push(Block {
                    title: field(v, "title"),
                    slot,
                    color,
                    review: false,
                    event: Some(v),
                });
            }
        }
        if let Some((_, original, slot, busy, title)) = preview {
            blocks.push(Block {
                title,
                slot: original,
                color: hig::SOFT,
                review: true,
                event: None,
            });
            blocks.push(Block {
                title: if busy {
                    "Proposed · Clash"
                } else {
                    "Proposed"
                },
                slot,
                color: if busy { GOLD } else { GREEN },
                review: true,
                event: None,
            });
        }
        let mut start = 9;
        let mut end = 17;
        let mut columns = Vec::new();
        for day in 0..days {
            let date = first + Span::new().days(day);
            let minute = |t: Timestamp| {
                let local = t.to_zoned(zone.clone());
                if local.date() < date {
                    0
                } else if local.date() > date {
                    1440
                } else {
                    i32::from(local.hour()) * 60 + i32::from(local.minute())
                }
            };
            let mut day_blocks = Vec::new();
            for (i, block) in blocks.iter().enumerate() {
                let a = minute(block.slot.start);
                let b = minute(block.slot.end);
                if b <= a {
                    continue;
                }
                start = start.min(a / 60);
                end = end.max((b + 59) / 60);
                day_blocks.push(RbWeekBlock {
                    day,
                    item_index: i as i64,
                    start_minute: a as f64,
                    end_minute: b.max(a + 23) as f64,
                    column: 0,
                    column_count: 1,
                })
            }
            columns.push((date, rb_week_assign_columns(day_blocks)));
        }
        let hour_height = HOUR * self.interface_scale.max(1.);
        let height = hour_height * (end - start) as f32;
        let offset = |min: f64| px((min as f32 / 60. - start as f32) * hour_height);
        let mut ticks = div().relative().h(px(height));
        for h in start..=end {
            let hour = match h {
                0 | 24 => "12 AM".into(),
                12 => "Noon".into(),
                1..12 => format!("{h} AM"),
                _ => format!("{} PM", h - 12),
            };
            ticks = ticks.child(
                muted(hour)
                    .whitespace_nowrap()
                    .absolute()
                    .right_2()
                    .top(px((h - start) as f32 * hour_height - 8.)),
            );
        }
        let mut grid = row()
            .items_start()
            .gap_0()
            .min_w(px(days as f32 * 126. * self.interface_scale));
        for (date, column) in columns {
            let mut day = div()
                .relative()
                .w_full()
                .h(px(height))
                .border_l_1()
                .border_color(rgb(BORDER));
            for h in start..=end {
                day = day.child(
                    div()
                        .absolute()
                        .top(px((h - start) as f32 * hour_height))
                        .w_full()
                        .border_t_1()
                        .border_color(rgb(BORDER)),
                );
            }
            for b in column {
                let block = &blocks[b.item_index as usize];
                let a = block.slot.start.to_zoned(zone.clone());
                let z = block.slot.end.to_zoned(zone.clone());
                let time = format!("{}–{}", a.strftime("%-I:%M"), z.strftime("%-I:%M %p"));
                let compact = b.column_count > 1;
                let proposed = block.review && block.color != hig::SOFT;
                let title = if compact && proposed && block.color == GOLD {
                    "Clash"
                } else {
                    block.title
                };
                let detail = format!("{} · {time}", block.title);
                let mut tile = stack()
                    .rounded_md()
                    .bg(rgb(block.color).opacity(0.15))
                    .px_1()
                    .py_px()
                    .size_full()
                    .overflow_hidden()
                    .when(block.review, |d| d.border_1().border_dashed())
                    .when(!block.review, |d| d.border_l_2())
                    .border_color(rgb(block.color))
                    .child(label(title.to_owned()).truncate().text_xs().text_color(rgb(
                        if block.event.is_none() {
                            block.color
                        } else {
                            TEXT
                        },
                    )))
                    .child(div().text_xs().truncate().child(time));
                if let Some(v) = block.event {
                    let event = v.clone();
                    tile = div().size_full().child(
                        tile.id(format!("event-{date}-{}", b.item_index))
                            .cursor_pointer()
                            .aria_label(detail.clone())
                            .tooltip(move |w, cx| {
                                gpui_component::tooltip::Tooltip::new(detail.clone()).build(w, cx)
                            })
                            .hover(|d| d.bg(rgb(hig::HOVER)))
                            .on_click(cx.listener(move |ws, _, w, cx| {
                                ws.event_form(event.clone(), false, w, cx)
                            })),
                    );
                }
                day = day.child(
                    div()
                        .absolute()
                        .top(offset(b.start_minute))
                        .h(offset(b.end_minute) - offset(b.start_minute))
                        .left(relative(b.column as f32 / b.column_count as f32))
                        .w(relative(1. / b.column_count as f32))
                        .p(px(2.))
                        .child(tile),
                )
            }
            let header = row()
                .justify_center()
                .h_12()
                .when(date == today(), |d| d.bg(rgb(hig::CHROME)))
                .child(muted(date.strftime("%a").to_string()))
                .child(label(date.day().to_string()).when(date == today(), |d| {
                    d.rounded_full()
                        .px_2()
                        .py_1()
                        .bg(rgb(BLUE))
                        .text_color(rgb(hig::SUNKEN))
                }));
            grid = grid.child(stack().flex_1().child(header).child(day))
        }
        stack()
            .gap_1()
            .child(row().flex_wrap().children(all_day))
            .child(
                row()
                    .items_start()
                    .gap_0()
                    .w_full()
                    .min_w_0()
                    .child(
                        stack()
                            .w(rems(4.25))
                            .flex_none()
                            .child(div().h_12())
                            .child(ticks),
                    )
                    .child(
                        div()
                            .id("week-scroll")
                            .track_scroll(&self.hub.tools.pages.week.scroll)
                            .flex_1()
                            .min_w_0()
                            .overflow_x_scroll()
                            .pb_5()
                            .child(grid),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn week_boundary_and_overlap() {
        let sunday = "2026-12-20".parse().unwrap();
        assert_eq!(monday(sunday).to_string(), "2026-12-14");
        let event = json!({"id":"b","title":"Support","start_at":"2026-12-17T11:30:00Z","end_at":"2026-12-17T12:30:00Z"});
        let slot =
            Slot::read(&json!({"start_at":"2026-12-17T11:00:00Z","end_at":"2026-12-17T12:00:00Z"}))
                .unwrap();
        let events = [event];
        assert_eq!(clashes(&events, "a", slot), vec![("Support", 30)]);
        assert!(clashes(&events, "b", slot).is_empty());
        let next = Slot {
            start: Slot::read(&events[0]).unwrap().end,
            end: "2026-12-17T13:30:00Z".parse().unwrap(),
        };
        assert!(clashes(&events, "a", next).is_empty());
    }

    #[test]
    fn alternative_preserves_duration_and_excludes_a_busy_time() {
        let date = jiff::civil::date(2030, 1, 16);
        let time = |h, m| {
            date.at(h, m, 0, 0)
                .to_zoned(TimeZone::system())
                .unwrap()
                .timestamp()
        };
        let proposed = Slot {
            start: time(11, 0),
            end: time(12, 0),
        };
        let original = Slot {
            start: time(10, 0),
            end: time(11, 0),
        };
        let events = [
            json!({"title":"Support","id":"support","start_at":time(11,30).to_string(),"end_at":time(13,30).to_string()}),
        ];
        let free = alternative(&events, "walkthrough", proposed, original, time(8, 0)).unwrap();
        assert_eq!(
            free,
            Slot {
                start: time(13, 30),
                end: time(14, 30)
            }
        );
        assert!(alternative(&events, "walkthrough", proposed, original, time(16, 30)).is_none());
    }

    #[test]
    fn only_simple_timed_moves_can_skip_the_full_proposal_details() {
        let mut p = json!({"id":"proposal","status":"pending","kind":"update_event",
            "payload_json":{"event_id":"event","start_at":"2030-02-04T21:00:00Z","end_at":"2030-02-04T22:00:00Z"},
            "target":{"updated_at":"2030-02-02T12:00:00Z","start_at":"2030-02-03T21:00:00Z","end_at":"2030-02-03T22:00:00Z"}});
        assert!(meeting(&p).is_some());
        p["payload_json"]["attendees"] = json!([{"email":"someone@example.com"}]);
        assert!(meeting(&p).is_none());
        p["payload_json"]["attendees"] = Value::Null;
        p["status"] = json!("approved");
        assert!(meeting(&p).is_none());
    }
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn agenda_survives_next_week(cx: &mut gpui::TestAppContext) {
    cx.update(gpui_component::init);
    let mut view = None;
    let handle = cx.open_window(size(px(1200.), px(860.)), |w, cx| {
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |s, cx| {
            s.show_route(Route::Page(Calendar), w, cx);
            s.hub.data.insert("Events", json!({"events":[]}));
            s.hub
                .data
                .insert("Calendar proposals", json!({"proposals":[]}));
            s.hub.tools.pages.week.agenda = true;
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let view = view.unwrap();
    let mut ui = gpui::VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    let b = ui.debug_bounds("chevron-Next week").expect("next week");
    ui.simulate_click(b.center(), Default::default());
    ui.run_until_parked();
    ui.update(|_, cx| {
        let week = &view.read(cx).hub.tools.pages.week;

        assert!(week.start.is_some() && week.agenda)
    });
}
