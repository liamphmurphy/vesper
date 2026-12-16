use super::*;
use vesper_client_shell::workspace::reports::*;

fn money(v: &Value) -> String {
    format!("${:.2}", n(v, "cost_micros") as f64 / 1e6)
}
fn task_payload(source: &Value) -> Value {
    let mut data = json!({});
    for k in [
        "name",
        "kind",
        "revision",
        "instructions",
        "workflow_id",
        "persona_id",
        "space_id",
        "connector_ids",
        "custom_app_slug",
        "custom_app_tool",
        "custom_app_args",
        "frequency",
        "weekdays",
        "month_day",
        "at_time",
        "timezone",
        "cron",
        "enabled",
        "fresh_chat_per_run",
        "fresh_context_per_run",
        "max_minutes",
        "max_cost_micros",
    ] {
        if !source[k].is_null() {
            data[k] = source[k].clone()
        }
    }
    data
}
fn date_input(text: &str) -> Result<String, String> {
    if let Ok(t) = text.parse::<jiff::Timestamp>() {
        return Ok(t.to_string());
    }
    text.parse::<jiff::civil::DateTime>()
        .and_then(|t| t.to_zoned(jiff::tz::TimeZone::system()))
        .map(|t| t.timestamp().to_string())
        .map_err(|_| "Enter local date and time as YYYY-MM-DD HH:MM.".into())
}
fn local(v: &Value, k: &str) -> String {
    field(v, k)
        .parse::<jiff::Timestamp>()
        .map(|t| {
            t.to_zoned(jiff::tz::TimeZone::system())
                .strftime("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_default()
}
impl Workspace {
    pub(super) fn report_keys(&self) -> Keys {
        let days = [7, 30, 90][self.hub.tools.pages.period.min(2)];
        let dates = sh_ws_reports_preset_range(days, jiff::Timestamp::now().as_second() as f64);
        let bounds = format!("from={}&to={}", dates.from, dates.to);
        vec![
            ("Costs", format!("costs?{bounds}")),
            ("Highlights", format!("highlights?{bounds}")),
        ]
    }
    pub(super) fn report_page(&self, cx: &Cx) -> Div {
        let mut top = row().flex_wrap().child(heading("Reports"));
        for (i, name) in ["7 days", "30 days", "90 days"].iter().enumerate() {
            top = top.child(
                tab(("period", i), *name, self.hub.tools.pages.period == i).on_click(cx.listener(
                    move |s, _, w, cx| {
                        s.hub.tools.pages.period = i;
                        s.choose_tool(Route::Page(Reports), w, cx)
                    },
                )),
            )
        }
        let mut d =
            stack()
                .gap_3()
                .child(top)
                .child(self.page_tabs(Reports, &["Costs", "Highlights"], cx));
        if self.section(Reports) == 1 {
            let buckets = self.hub.rows("Highlights", "buckets");
            for b in buckets {
                d = d.child(
                    card()
                        .child(
                            row()
                                .child(label(title_or(b, "persona", "Default persona")).flex_1())
                                .child(status(field(b, "effort"))),
                        )
                        .child(muted(format!(
                            "{}   ·   {}   ·   {} turns   ·   {} s",
                            field(b, "harness"),
                            field(b, "model"),
                            n(b, "turns"),
                            n(b, "duration_ms") / 1000
                        )))
                        .child(lines_view(lines(b, "reasons").join(" · "))),
                )
            }
            return d.when(buckets.is_empty(), |d| {
                d.child(muted("No highlights in this period."))
            });
        }
        let data = self.hub.data("Costs");
        if data.is_null() {
            return d;
        }
        let total = &data["total"];
        let mut stats = row().flex_wrap();
        let missing = n(data, "unpriced_runs");
        for (k, val, subtitle) in [
            (
                "Total spend",
                sh_ws_reports_spend_label(n(total, "cost_micros"), missing),
                format!("{} runs", n(total, "runs")),
            ),
            (
                "Tokens",
                sh_ws_reports_compact_count(n(total, "tokens")),
                if missing > 0 {
                    format!("{missing} unpriced")
                } else {
                    "All priced".into()
                },
            ),
        ] {
            stats = stats.child(
                card()
                    .flex_1()
                    .child(
                        row()
                            .child(hig::icon(
                                if k == "Tokens" {
                                    Glyph::Cpu
                                } else {
                                    Glyph::Activity
                                },
                                BLUE,
                                16.,
                            ))
                            .child(muted(k)),
                    )
                    .child(label(val).text_size(px(26.)))
                    .child(muted(subtitle)),
            );
        }
        d = d.child(stats).child(self.daily_spend(data, cx));
        for (key, name) in [
            ("agents", "By persona"),
            ("models", "By model"),
            ("purposes", "By purpose"),
        ] {
            let values = array(data, key);
            if values.is_empty() {
                continue;
            }
            let max = values
                .iter()
                .map(|v| n(v, "cost_micros"))
                .max()
                .unwrap_or(0)
                .max(1) as f32;
            let mut chart = card().child(label(name));
            for v in values {
                chart = chart.child(
                    row()
                        .child(muted(string(v, "label")).w(px(144.)).truncate())
                        .child(
                            div().flex_1().bg(rgb(BORDER)).rounded_sm().child(
                                div()
                                    .h(px(7.))
                                    .rounded_sm()
                                    .bg(rgb(BLUE))
                                    .w(relative(n(v, "cost_micros") as f32 / max)),
                            ),
                        )
                        .child(muted(format!("{} runs", n(v, "runs"))))
                        .child(label(money(v)).w(px(78.)).text_right()),
                )
            }
            d = d.child(chart)
        }
        d
    }
    pub(super) fn schedules(&self, cx: &Cx) -> Div {
        let p = Scheduled;
        let mut d = stack().gap_3().child(
            row().child(heading("Scheduled tasks")).child(
                link("new-task", "+ New task", cx, |s, w, cx| {
                    s.task_form(Value::Null, w, cx)
                })
                .primary(),
            ),
        );
        if self.selected(p).is_empty() {
            return d
                .child(self.page_tabs(p, &["All", "Active", "Paused"], cx))
                .child(self.index_cards(p, cx));
        }
        let v = self.current(p);
        if v.is_null() {
            return d.child(muted("Task unavailable."));
        }
        let path = format!("scheduled-tasks/{}", self.selected(p));
        let old = v.clone();
        let on = v["enabled"] == true;
        let mut update = task_payload(v);
        update["enabled"] = json!(!on);
        d = d.child(
            card()
                .child(row().child(heading(title(v))).child(status(if on {
                    "enabled"
                } else {
                    "paused"
                })))
                .child(muted(format!(
                    "{}   ·   {}   {}   {}   {}",
                    field(v, "kind"),
                    field(v, "frequency"),
                    field(v, "at_time"),
                    field(v, "timezone"),
                    field(v, "cron")
                )))
                .child(lines_view(string(v, "instructions")))
                .child(
                    row()
                        .flex_wrap()
                        .child(link("edit", "Edit…", cx, move |s, w, cx| {
                            s.task_form(old.clone(), w, cx)
                        }))
                        .child(change(
                            "toggle",
                            if on { "Pause…" } else { "Enable…" },
                            cx,
                            format!("{} {}?", if on { "Pause" } else { "Enable" }, title(v)),
                            Method::PUT,
                            path.clone(),
                            Some(update),
                        ))
                        .child(change(
                            "run",
                            "Run now…",
                            cx,
                            format!("Run {} once now?", title(v)),
                            Method::POST,
                            format!("{path}/run"),
                            None,
                        ))
                        .when(valid(field(v, "chat_id")), |b| {
                            b.child(chat(string(v, "chat_id"), cx))
                        })
                        .child(clear("delete", path, v, cx)),
                ),
        );
        d = d.child(label("Upcoming"));
        for date in lines(v, "upcoming") {
            d = d.child(muted(when(&json!({"time":date}), "time")))
        }
        d = d.child(label("Recent runs"));
        for (i, r) in array(v, "runs").iter().enumerate() {
            let id = string(r, "chat_id");
            d = d.child(
                card()
                    .child(
                        row()
                            .child(status(field(r, "state")))
                            .child(muted(when(r, "started_at")))
                            .child(muted(money(r)))
                            .when(valid(&id), |b| {
                                b.child(link(("run-chat", i), "Chat", cx, move |s, w, cx| {
                                    s.hub_open(&format!("/chat/{id}"), w, cx)
                                }))
                            }),
                    )
                    .child(lines_view(string(r, "summary")))
                    .child(muted(string(r, "error")).text_color(rgb(RED))),
            )
        }
        d
    }
    pub(in crate::shell::hub::tools) fn task_form(
        &mut self,
        v: Value,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let mut data = task_payload(&v);
        let id = string(&v, "id");
        if id.is_empty() {
            data = json!({"kind":"prompt","enabled":false,"fresh_context_per_run":true})
        }
        let mut fields = vec![];
        for (label, k, default) in [
            ("Name", "name", ""),
            (
                "Frequency · daily, weekly, monthly or cron",
                "frequency",
                "daily",
            ),
            ("Time · HH:MM", "at_time", "09:00"),
            ("Time zone", "timezone", "UTC"),
            ("Cron expression", "cron", ""),
        ] {
            fields.push(item(label, initial(&v, k, default)));
            data.as_object_mut().unwrap().remove(k);
        }
        fields.push(area("Instructions", string(&v, "instructions")));
        data.as_object_mut().unwrap().remove("instructions");
        fields.push(area("Options · JSON", data.to_string()));
        self.form(
            if id.is_empty() {
                "New task · initially paused"
            } else {
                "Edit task"
            },
            "Save",
            fields,
            w,
            cx,
            move |s, f, w, cx| {
                let mut data = task_payload(&read_json(&f["Options · JSON"])?);
                if id.is_empty() {
                    data["enabled"] = json!(false)
                } else {
                    data["revision"] = v["revision"].clone();
                    data["enabled"] = v["enabled"].clone()
                }
                for (k, key) in [
                    ("Name", "name"),
                    ("Frequency · daily, weekly, monthly or cron", "frequency"),
                    ("Time · HH:MM", "at_time"),
                    ("Time zone", "timezone"),
                ] {
                    data[key] = json!(required(&f[k])?)
                }
                data["instructions"] = json!(f["Instructions"]);
                data["cron"] = json!(f["Cron expression"]);
                let (m, path) = if id.is_empty() {
                    (Method::POST, "scheduled-tasks".into())
                } else {
                    (Method::PUT, format!("scheduled-tasks/{id}"))
                };
                s.hub_write(m, path, Some(data), w, cx);
                Ok(())
            },
        )
    }
    pub(super) fn calendar_page(&self, cx: &Cx) -> Div {
        let section = self.section(Calendar);
        let reminder = section == 1;
        let mut d = stack()
            .gap_3()
            .child(row().child(heading("Calendar")).when(section < 2, |r| {
                r.child(
                    link(
                        "new",
                        if reminder { "+ Reminder" } else { "+ Event" },
                        cx,
                        move |s, w, cx| s.event_form(Value::Null, reminder, w, cx),
                    )
                    .primary(),
                )
            }))
            .child(self.page_tabs(Calendar, &["Agenda", "Reminders", "Proposals"], cx));
        let (key, list) = [
            ("Events", "events"),
            ("Reminders", "reminders"),
            ("Calendar proposals", "proposals"),
        ][section];
        let entries = self.hub.rows(key, list);
        if entries.is_empty() {
            return d.child(muted("Nothing scheduled here."));
        }
        for (i, v) in entries.iter().enumerate() {
            let id = string(v, "id");
            if !valid(&id) {
                continue;
            }
            let path = format!("calendar/{list}/{id}");
            let tone = if section == 2 || v["overdue"] == true {
                hig::ORANGE
            } else {
                crate::shell::palette::SERIES[i % 4]
            };
            let mut c = card().child(
                row()
                    .child(hig::tile(
                        if reminder {
                            Glyph::CircleCheck
                        } else {
                            Glyph::Calendar
                        },
                        tone,
                        32.,
                    ))
                    .child(label(title(v)).flex_1()),
            );
            if section == 2 {
                let mut actions = row();
                for act in ["approve", "reject"] {
                    actions = actions.child(change(
                        (act, i),
                        act,
                        cx,
                        format!("{} this proposal?", act),
                        Method::POST,
                        format!("{path}/{act}"),
                        Some(json!({})),
                    ))
                }
                c = c.child(muted(string(v, "reason"))).child(actions)
            } else {
                let old = v.clone();
                let mut actions =
                    row()
                        .flex_wrap()
                        .child(link(("edit", i), "Edit…", cx, move |s, w, cx| {
                            s.event_form(old.clone(), reminder, w, cx)
                        }));
                if reminder {
                    let done = v["completed"] == true;
                    let update = path.clone();
                    actions = actions.child(link(
                        ("done", i),
                        if done { "Reopen" } else { "Complete" },
                        cx,
                        move |s, w, cx| {
                            s.hub_write(
                                Method::PATCH,
                                update.clone(),
                                Some(json!({"completed":!done})),
                                w,
                                cx,
                            )
                        },
                    ));
                    c = c.child(muted(format!(
                        "{}   {}",
                        field(v, "list_name"),
                        when(v, "due_at")
                    )))
                } else {
                    c = c.child(muted(format!(
                        "{} – {}    ·    {}   {}",
                        when(v, "start_at"),
                        when(v, "end_at"),
                        field(v, "location"),
                        field(v, "calendar_name")
                    )));
                    let name = title(v);
                    actions = actions.child(link(
                        ("meeting", i),
                        "Meeting notes",
                        cx,
                        move |s, w, cx| s.meeting_form(&name, &id, w, cx),
                    ))
                }
                c = c
                    .child(lines_view(string(v, "notes")))
                    .child(actions.child(clear(("remove", i), path, v, cx)))
            }
            d = d.child(c)
        }
        d
    }
    pub(in crate::shell::hub::tools) fn event_form(
        &mut self,
        v: Value,
        reminder: bool,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let id = string(&v, "id");
        let mut fields = vec![item("Title", field(&v, "title"))];
        if reminder {
            fields.push(item("Due · optional", local(&v, "due_at")))
        } else {
            fields.extend([
                item("Start", local(&v, "start_at")),
                item("End", local(&v, "end_at")),
                item("Location", field(&v, "location")),
            ])
        }
        fields.push(area("Notes", field(&v, "notes")));
        self.form(
            if reminder {
                "Reminder"
            } else {
                "Event · YYYY-MM-DD HH:MM local time"
            },
            "Save",
            fields,
            w,
            cx,
            move |s, f, w, cx| {
                let mut data = json!({"title":required(&f["Title"])?,"notes":f["Notes"]});
                let mut path = if reminder {
                    "calendar/reminders"
                } else {
                    "calendar/events"
                }
                .to_owned();
                if reminder {
                    if !f["Due · optional"].is_empty() {
                        data["due_at"] = json!(date_input(&f["Due · optional"])?)
                    } else if !id.is_empty() {
                        data["clear_due_at"] = json!(true)
                    }
                } else {
                    data["start_at"] = json!(date_input(&f["Start"])?);
                    data["end_at"] = json!(date_input(&f["End"])?);
                    data["location"] = json!(f["Location"]);
                }
                let method = if id.is_empty() {
                    Method::POST
                } else {
                    path.push('/');
                    path.push_str(&id);
                    Method::PATCH
                };
                s.hub_write(method, path, Some(data), w, cx);
                Ok(())
            },
        )
    }
}
fn title_or(v: &Value, k: &str, default: &str) -> String {
    if field(v, k).is_empty() {
        default.into()
    } else {
        string(v, k)
    }
}

impl Workspace {
    fn daily_spend(&self, data: &Value, cx: &Cx) -> Div {
        let by_model = self.hub.tools.pages.by_model;
        let group = if by_model { "models" } else { "agents" };
        let title = if by_model {
            "Daily spend by model"
        } else {
            "Daily spend by persona"
        };
        let mut top = row().flex_wrap().child(label(title).flex_1());
        for (id, model) in [("Persona", false), ("Model", true)] {
            top = top.child(tab(id, id, by_model == model).on_click(cx.listener(
                move |s, _, _, cx| {
                    s.hub.tools.pages.by_model = model;
                    cx.notify()
                },
            )))
        }
        let mut block = card().gap_2().child(top);
        let Ok(days) = serde_json::from_value(data["days"].clone()) else {
            return block.child(muted("Daily costs unavailable."));
        };
        let stacked = sh_ws_reports_stack_series(days, group.into(), 5);
        let max = stacked
            .bars
            .iter()
            .map(|b| b.total_micros.0)
            .max()
            .unwrap_or(0);
        if max == 0 {
            return block.child(muted("No spend recorded in this range."));
        }
        let max = sh_ws_reports_axis_max(max).max(max);
        let colors = crate::shell::palette::SERIES;
        let mut bars = div()
            .w_full()
            .h(px(176.))
            .flex()
            .items_end()
            .gap(px(2.))
            .border_b_1()
            .border_color(rgb(BORDER));
        for (i, b) in stacked.bars.iter().enumerate() {
            let mut column = stack().flex_1().h_full().justify_end().min_w_0();
            for (j, seg) in b.segments.iter().enumerate() {
                if seg.cost_micros.0 > 0 {
                    column = column.child(
                        div()
                            .w_full()
                            .h(px(174. * seg.cost_micros.0 as f32 / max as f32))
                            .bg(rgb(colors[j % colors.len()])),
                    )
                }
            }
            let tip = format!(
                "{}   ·   {} runs   ·   {}",
                b.date,
                b.runs.0,
                sh_ws_reports_usd(b.total_micros.0)
            );
            bars = bars.child(column.id(("cost-day", i)).tooltip(move |w, cx| {
                gpui_component::tooltip::Tooltip::new(tip.clone()).build(w, cx)
            }));
        }
        let names = array(data, "agents")
            .iter()
            .map(|v| (string(v, "key"), string(v, "label")))
            .collect::<HashMap<_, _>>();
        let mut legend = row().flex_wrap();
        for (i, key) in stacked.keys.iter().enumerate() {
            legend = legend.child(chip(
                sh_ws_reports_series_label(key.clone(), group.into(), names.clone()),
                colors[i % colors.len()],
            ))
        }
        block = block.child(muted(sh_ws_reports_usd(max))).child(bars);
        if let (Some(first), Some(last)) = (stacked.bars.first(), stacked.bars.last()) {
            block = block.child(
                row()
                    .justify_between()
                    .child(muted(sh_ws_reports_format_utc_short_day(
                        first.date.clone(),
                    )))
                    .child(muted(sh_ws_reports_format_utc_short_day(last.date.clone()))),
            )
        }
        block.child(legend)
    }
}
