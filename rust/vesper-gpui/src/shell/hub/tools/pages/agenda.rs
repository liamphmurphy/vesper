use super::*;
use vesper_client_shell::workspace::reports::*;

fn event_time(v: &Value, zone: &jiff::tz::TimeZone) -> (String, String) {
    if let Some((start, end)) = crate::shell::proposals::all_day_dates(v) {
        let first = start.strftime("%a, %b %-d").to_string();
        let range = if start == end {
            first
        } else {
            format!("{first} – {}", end.strftime("%b %-d"))
        };
        return (range, "All day".into());
    }
    let local = |k| {
        field(v, k)
            .parse::<jiff::Timestamp>()
            .ok()
            .map(|t| t.to_zoned(zone.clone()))
    };
    let Some(start) = local("start_at") else {
        return (field(v, "start_at").into(), String::new());
    };
    let date = start.strftime("%a, %b %-d").to_string();
    if v["all_day"] == true {
        return (date, "All day".into());
    }
    let mut time = start.strftime("%-I:%M %p").to_string();
    if let Some(end) = local("end_at") {
        let fmt = if end.date() == start.date() {
            "%-I:%M %p"
        } else {
            "%b %-d, %-I:%M %p"
        };
        time.push_str(&format!(" – {}", end.strftime(fmt)));
    }
    (date, time)
}

fn money(v: &Value) -> String {
    sh_ws_reports_spend_label(n(v, "cost_micros"), n(v, "unpriced_runs"))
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
        "chat_id",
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
fn edited_time(v: &Value, key: &str, text: &str) -> Result<String, String> {
    if !text.is_empty() && local(v, key) == text {
        return Ok(string(v, key));
    }
    if v["all_day"] == true {
        let mut day = text
            .parse::<jiff::civil::Date>()
            .map_err(|_| "Enter an all-day date as YYYY-MM-DD.")?;
        if key == "end_at" {
            day = day.tomorrow().map_err(|_| "Choose an earlier end date.")?;
        }
        let tz = match field(v, "timezone") {
            "" => jiff::tz::TimeZone::UTC,
            name => {
                jiff::tz::TimeZone::get(name).map_err(|_| "The event time zone is unavailable.")?
            }
        };
        return day
            .to_zoned(tz)
            .map(|z| z.timestamp().to_string())
            .map_err(|_| "Choose a valid date in the event time zone.".into());
    }
    date_input(text)
}
fn date_input(text: &str) -> Result<String, String> {
    if let Ok(t) = text.parse::<jiff::Timestamp>() {
        return Ok(t.to_string());
    }
    text.parse::<jiff::civil::DateTime>()
        .and_then(|t| jiff::tz::TimeZone::system().to_ambiguous_zoned(t).unambiguous())
        .map(|t| t.timestamp().to_string())
        .map_err(|_| "Enter YYYY-MM-DD HH:MM. For repeated or skipped times specify an offset, e.g. 2026-11-01T01:30:00-08:00.".into())
}
fn local(v: &Value, k: &str) -> String {
    if let Some((first, last)) = crate::shell::proposals::all_day_dates(v) {
        return if k == "end_at" { last } else { first }.to_string();
    }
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
    fn report_range(&self) -> (String, String) {
        let state = &self.hub.tools.pages;
        if let Some(custom) = &state.custom_dates {
            return custom.clone();
        }
        let dates = sh_ws_reports_preset_range(
            [7, 30, 90][state.period.min(2)],
            jiff::Timestamp::now().as_second() as f64,
        );
        (dates.from, dates.to)
    }
    fn select_dates(&mut self, w: &mut Window, cx: &mut Cx) {
        let (from, to) = self.report_range();
        let sh = Sheet::new(
            "Custom dates",
            "Include both dates. Reporting days use UTC.",
        )
        .line("From · YYYY-MM-DD", &from, w, cx)
        .line("To · YYYY-MM-DD", &to, w, cx)
        .action("Apply dates", |s, fields, w, cx| {
            let from = fields[0].trim().to_owned();
            let to = fields[1].trim().to_owned();
            if let Some(error) = sh_ws_reports_range_error(from.clone(), to.clone()) {
                return Err(error);
            }
            s.hub.tools.pages.custom_dates = Some((from, to));
            s.hub.tools.pages.spend_day = None;
            s.close_sheet(cx);
            s.refresh_tool(Route::Page(Reports), w, cx);
            Ok(())
        });
        self.show_sheet(sh, w, cx)
    }
    fn inspect_costs(&mut self, day: Option<String>, w: &mut Window, cx: &mut Cx) {
        let (from, to) = day
            .clone()
            .map(|d| (d.clone(), d))
            .unwrap_or_else(|| self.report_range());
        let partial = day.is_none();
        let caption = day
            .map(|d| format!("Runs · {d} UTC"))
            .unwrap_or_else(|| "Unpriced runs".into());

        self.show_sheet(Sheet::new(&caption, "Loading run costs…"), w, cx);
        self.sheet_request(
            Method::GET,
            format!("/api/v1/costs?from={from}&to={to}&include_runs=true"),
            None,
            w,
            cx,
            move |s, result, w, cx| {
                let rows = array(&result, "runs")
                    .iter()
                    .filter(|row| !partial || n(row, "unpriced_runs") > 0)
                    .map(|r| {
                        format!(
                            "{}   ·   {}   ·   {} tokens   ·   {}\n{}",
                            field(r, "label"),
                            field(r, "detail"),
                            n(r, "tokens"),
                            sh_ws_reports_spend_label(n(r, "cost_micros"), n(r, "unpriced_runs")),
                            field(r, "key")
                        )
                    })
                    .collect::<Vec<_>>();
                s.result_sheet(
                    &caption,
                    if rows.is_empty() {
                        "No run breakdown available.".to_owned()
                    } else {
                        rows.join("\n\n")
                    }
                    .as_str(),
                    w,
                    cx,
                )
            },
        );
    }
    pub(super) fn report_keys(&self) -> Keys {
        let (from, to) = self.report_range();
        let bounds = format!("from={from}&to={to}");
        vec![
            ("Costs", format!("costs?{bounds}")),
            ("Highlights", format!("highlights?{bounds}")),
        ]
    }
    pub(super) fn report_page(&self, cx: &Cx) -> Div {
        let (from, to) = self.report_range();
        let custom = self.hub.tools.pages.custom_dates.is_some();
        let mut top = row().flex_wrap().child(
            stack()
                .flex_1()
                .min_w(rems(12.))
                .when(!self.roomy(cx), |v| v.w_full().flex_none())
                .gap_2()
                .child(title_text(if self.section(Reports) == 1 {
                    "Highlights"
                } else {
                    "Costs"
                }))
                .child(meta(format!("{from} – {to}   ·   UTC"))),
        );
        for (i, name) in ["7 days", "30 days", "90 days"].iter().enumerate() {
            top = top.child(
                tab(
                    ("period", i),
                    *name,
                    !custom && self.hub.tools.pages.period == i,
                )
                .on_click(cx.listener(move |s, _, w, cx| {
                    s.hub.tools.pages.period = i;
                    s.hub.tools.pages.custom_dates = None;
                    s.hub.tools.pages.spend_day = None;
                    s.choose_tool(Route::Page(Reports), w, cx)
                })),
            )
        }
        let mut d = stack()
            .gap_3()
            .child(
                top.child(
                    link(
                        "report-custom",
                        if custom {
                            "Custom   ·   Dates…"
                        } else {
                            "Custom…"
                        },
                        cx,
                        Self::select_dates,
                    )
                    .when(custom, |b| b.bg(rgb(hig::SELECTED)).text_color(rgb(BLUE))),
                )
                .child(self.tool_actions(Route::Page(Reports), cx)),
            )
            .child(rule())
            .when(!self.sidebar_open, |d| {
                d.child(self.page_tabs(Reports, &["Costs", "Highlights"], cx))
            });
        if self.section(Reports) == 1 {
            let state = &self.hub.tools.pages;
            let all = self.hub.rows("Highlights", "buckets");
            let mut filters = stack().gap_1();
            for (key, caption, chosen) in [
                ("persona", "Persona", &state.report_persona),
                ("effort", "Effort", &state.report_effort),
            ] {
                let mut bar = row().flex_wrap().child(muted(caption));
                let options = all
                    .iter()
                    .map(|v| field(v, key))
                    .collect::<std::collections::BTreeSet<_>>();
                for (i, value) in std::iter::once("")
                    .chain(options.into_iter().filter(|s| !s.is_empty()))
                    .enumerate()
                {
                    let value = value.to_owned();
                    bar = bar.child(
                        tab(
                            (key, i),
                            if value.is_empty() {
                                "All".into()
                            } else {
                                value.clone()
                            },
                            *chosen == value,
                        )
                        .on_click(cx.listener(move |s, _, _, cx| {
                            let p = &mut s.hub.tools.pages;
                            if key == "persona" {
                                p.report_persona = value.clone()
                            } else {
                                p.report_effort = value.clone()
                            }
                            cx.notify()
                        })),
                    );
                }
                filters = filters.child(bar);
            }
            d = d.child(filters);
            let buckets = all
                .iter()
                .filter(|v| {
                    (state.report_persona.is_empty() || v["persona"] == state.report_persona)
                        && (state.report_effort.is_empty() || v["effort"] == state.report_effort)
                })
                .collect::<Vec<_>>();
            let values = buckets
                .iter()
                .map(|v| serde_json::from_value((*v).clone()))
                .collect::<Result<Vec<_>, _>>();
            if let Ok(values) = values
                && !buckets.is_empty()
            {
                let report = sh_ws_reports_routing_highlights(values);
                let latency = report
                    .average_ms
                    .map(|ms| format!("{:.1} s", ms / 1000.))
                    .unwrap_or_else(|| "—".into());
                let mut summary = card()
                    .child(label(format!(
                        "{} turns    ·    {} automatic    ·    {} manual    ·    {} unknown",
                        report.turns.0, report.automatic.0, report.chosen.0, report.unknown.0
                    )))
                    .child(muted(format!(
                        "{} raised · {} adjusted · {latency} average across {} timed turns",
                        report.raised.0, report.adjusted.0, report.timed.0
                    )));
                for bin in report.efforts {
                    let part = (bin.turns.0 as f32 / report.turns.0.max(1) as f32).clamp(0., 1.);
                    summary = summary.child(
                        row()
                            .child(muted(bin.label).w(px(95.)))
                            .child(
                                div().flex_1().bg(rgb(BORDER)).rounded_full().child(
                                    div()
                                        .h(px(8.))
                                        .rounded_full()
                                        .bg(rgb(BLUE))
                                        .w(relative(part)),
                                ),
                            )
                            .child(label(bin.turns.0.to_string())),
                    );
                }
                d = d.child(summary);
            }
            for &b in &buckets {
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
        for (name, value) in [
            (
                "Priced spend · USD",
                sh_ws_reports_spend_label(n(total, "cost_micros"), missing),
            ),
            ("Runs", n(total, "runs").to_string()),
            ("Tokens", sh_ws_reports_compact_count(n(total, "tokens"))),
        ] {
            stats = stats.child(
                stack()
                    .flex_1()
                    .min_w(rems(9.))
                    .gap_2()
                    .child(meta(name))
                    .child(label(value).whitespace_nowrap().text_size(rems(1.5))),
            );
        }
        if missing > 0 {
            stats = stats.child(
                stack()
                    .gap_1()
                    .child(
                        meta(if missing == 1 {
                            "⚠  1 run has missing or partial prices".to_owned()
                        } else {
                            format!("⚠  {missing} runs have missing or partial prices")
                        })
                        .text_color(rgb(GOLD)),
                    )
                    .child(meta("Spend is a lower bound."))
                    .child(
                        link("inspect-unpriced", "Inspect ›", cx, |s, w, cx| {
                            s.inspect_costs(None, w, cx)
                        })
                        .text_color(rgb(BLUE)),
                    ),
            )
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
                        .child(muted(crate::shell::style::count(
                            n(v, "runs"),
                            "run",
                            "runs",
                        )))
                        .child(label(money(v)).w(px(78.)).text_right()),
                )
            }
            d = d.child(chart)
        }
        d
    }
    pub(super) fn schedule_side(&self, cx: &Cx) -> Div {
        let mut d = stack().gap_1().child(sidebar_group("Tasks"));
        let tasks = self.entries(Scheduled);
        for (index, (name, icon)) in [
            ("All tasks", Glyph::LayoutGrid),
            ("Active", Glyph::Clock),
            ("Paused", Glyph::CircleAlert),
        ]
        .into_iter()
        .enumerate()
        {
            let count = tasks
                .iter()
                .filter(|v| index == 0 || (v["enabled"] == true) == (index == 1))
                .count();
            d = d.child(
                side_item(("tasks", index), name, self.section(Scheduled) == index)
                    .icon(hig::icon(icon, MUTED, 16.))
                    .child(muted(count.to_string()))
                    .on_click(cx.listener(move |s, _, w, cx| {
                        s.hub.tools.pages.section.insert(Scheduled, index);
                        s.hub.tools.pages.task_space.clear();
                        s.open_page(Scheduled, "", w, cx)
                    })),
            );
        }
        let mut spaces = std::collections::BTreeMap::new();
        for task in tasks {
            if let Some(id) = task["space_id"].as_str() {
                let name = field(task, "space_name");
                let row = spaces.entry(id).or_insert((name, 0));
                row.1 += 1;
            }
        }
        if !spaces.is_empty() {
            d = d.child(sidebar_group("Spaces"))
        }
        for (i, (key, (name, count))) in spaces.into_iter().enumerate() {
            let id = key.to_owned();
            d = d.child(
                side_item(
                    ("task-space", i),
                    if name.is_empty() {
                        id.clone()
                    } else {
                        name.to_owned()
                    },
                    id == self.hub.tools.pages.task_space,
                )
                .icon(hig::icon(Glyph::Folder, MUTED, 16.))
                .child(muted(count.to_string()))
                .on_click(cx.listener(move |s, _, w, cx| {
                    s.hub.tools.pages.task_space = if s.hub.tools.pages.task_space == id {
                        String::new()
                    } else {
                        id.clone()
                    };
                    s.open_page(Scheduled, "", w, cx)
                })),
            )
        }
        d
    }

    pub(super) fn schedules(&self, cx: &Cx) -> Div {
        let state = &self.hub.tools.pages;
        let filter = state.filters.get(&Scheduled);
        let query = filter
            .map(|i| i.read(cx).value().trim().to_lowercase())
            .unwrap_or_default();
        let mut tasks = self
            .entries(Scheduled)
            .iter()
            .filter(|t| {
                self.visible_entry(Scheduled, t)
                    && (state.task_space.is_empty() || t["space_id"] == state.task_space)
                    && [title(t), string(t, "instructions"), string(t, "space_name")]
                        .iter()
                        .any(|s| s.to_lowercase().contains(&query))
            })
            .collect::<Vec<_>>();
        tasks.sort_by_key(|t| (t["enabled"] != true, field(t, "next_run_at")));
        let wide = self.roomy(cx);
        let selected = tasks
            .iter()
            .find(|t| t["id"] == self.selected(Scheduled))
            .copied()
            .or_else(|| if wide { tasks.first().copied() } else { None });
        let zone = jiff::tz::TimeZone::system();
        let local = |t: &Value| {
            field(t, "next_run_at")
                .parse::<jiff::Timestamp>()
                .ok()
                .map(|ts| {
                    ts.to_zoned(zone.clone())
                        .strftime("%b %-d  ·  %-I:%M %p %Z")
                        .to_string()
                })
                .unwrap_or_else(|| "No next run".into())
        };
        let header = row()
            .flex_wrap()
            .child(
                stack()
                    .flex_1()
                    .min_w(rems(11.))
                    .gap_1()
                    .child(title_text("Scheduled tasks"))
                    .child(meta(
                        jiff::Zoned::now()
                            .strftime("%A, %B %-d  ·  Next run in %Z")
                            .to_string(),
                    )),
            )
            .child(
                link("new-task", "+ New task…", cx, |s, w, cx| {
                    s.task_form(Value::Null, w, cx)
                })
                .primary(),
            );
        let d = stack().gap_4().child(header).child(rule());
        if !wide && let Some(task) = selected {
            return d
                .child(link("back-tasks", "‹ Tasks", cx, |s, w, cx| {
                    s.open_page(Scheduled, "", w, cx)
                }))
                .child(self.schedule_inspector(task, cx));
        }
        let mut list = stack()
            .gap_2()
            .when_some(filter, |v, i| {
                v.child(Input::new(i).aria_label("Search tasks"))
            })
            .when(wide, |v| {
                v.child(
                    row()
                        .px_3()
                        .py_2()
                        .child(meta("Task").flex_1())
                        .child(meta("Next run").w(px(166.)))
                        .child(meta("Last result").w(px(94.))),
                )
            });
        if tasks.is_empty() {
            return d.child(list).child(meta(if query.is_empty() {
                "No tasks in this view."
            } else {
                "No matching tasks."
            }));
        }
        for (i, t) in tasks.iter().enumerate() {
            let id = string(t, "id");
            let on = selected.is_some_and(|s| s["id"] == id);
            let last = array(t, "runs")
                .first()
                .map(|r| field(r, "state"))
                .unwrap_or("No runs");
            let next = if t["enabled"] == true {
                local(t)
            } else {
                "Paused".into()
            };
            let detail = format!(
                "{}  ·  {} {}",
                field(t, "frequency"),
                if field(t, "frequency") == "cron" {
                    field(t, "cron")
                } else {
                    field(t, "at_time")
                },
                field(t, "timezone")
            );
            list = list
                .child(
                    row()
                        .px_3()
                        .py_3()
                        .flex_wrap()
                        .rounded_lg()
                        .when(on, |v| v.bg(rgb(hig::SELECTED)))
                        .child(
                            stack()
                                .gap_1()
                                .flex_1()
                                .min_w(rems(9.))
                                .when(!wide, |v| v.flex_none().w_full())
                                .child(label(title(t)))
                                .child(meta(detail)),
                        )
                        .child(meta(next).when(wide, |v| v.w(px(166.))))
                        .child(div().when(wide, |v| v.w(px(94.))).child(status(last)))
                        .id(("scheduled-task", i))
                        .role(Role::Button)
                        .aria_label(title(t))
                        .tab_index(0)
                        .cursor_pointer()
                        .focus(row_focus)
                        .hover(|v| v.bg(rgb(hig::HOVER)))
                        .on_click(
                            cx.listener(move |s, _, w, cx| s.open_page(Scheduled, &id, w, cx)),
                        ),
                )
                .child(rule());
        }
        d.child(
            row()
                .items_start()
                .gap_4()
                .child(list.flex_1())
                .when_some(selected, |v, t| {
                    v.child(self.schedule_inspector(t, cx).w(px(324.)).flex_none())
                }),
        )
    }

    fn schedule_inspector(&self, v: &Value, cx: &Cx) -> Div {
        let id = field(v, "id");
        let path = format!("scheduled-tasks/{id}");
        let old = v.clone();
        let on = v["enabled"] == true;
        let mut update = task_payload(v);
        update["enabled"] = json!(!on);
        let mut d = inspector()
            .child(
                row()
                    .flex_wrap()
                    .child(section_title(title(v)).flex_1())
                    .child(link("edit", "Edit…", cx, move |s, w, cx| {
                        s.task_form(old.clone(), w, cx)
                    })),
            )
            .child(
                row()
                    .flex_wrap()
                    .child(status(if on { "Active" } else { "Paused" }))
                    .child(meta(string(v, "space_name"))),
            )
            .child(lines_view(string(v, "instructions")));
        if on {
            let upcoming = lines(v, "upcoming");
            d = d
                .child(rule())
                .child(section_title(if upcoming.len() >= 3 {
                    "Next three runs"
                } else {
                    "Upcoming"
                }))
                .child(meta(format!(
                    "{}  {}  {}  {}",
                    field(v, "frequency"),
                    field(v, "at_time"),
                    field(v, "cron"),
                    field(v, "timezone")
                )));
            for date in upcoming.iter().take(3) {
                if let Ok(t) = date.parse::<jiff::Timestamp>() {
                    d = d.child(meta(
                        t.to_zoned(jiff::tz::TimeZone::system())
                            .strftime("%a, %b %-d    %-I:%M %p %Z")
                            .to_string(),
                    ));
                }
            }
        }
        let runs = array(v, "runs");
        for (i, r) in runs.iter().enumerate() {
            if i == 1 {
                d = d.child(section_title("Earlier runs"))
            }
            let href = string(r, "href");
            let chat_id = string(r, "chat_id");
            d = d
                .child(rule())
                .child(
                    row()
                        .flex_wrap()
                        .child(label(if i == 0 { "Last run" } else { "Run" }))
                        .child(status(field(r, "state"))),
                )
                .child(meta(format!("{}  ·  {}", when(r, "started_at"), money(r))))
                .when(!field(r, "summary").is_empty(), |d| {
                    d.child(lines_view(string(r, "summary")))
                })
                .when(!field(r, "error").is_empty(), |d| {
                    d.child(lines_view(string(r, "error")).text_color(rgb(RED)))
                })
                .when(!href.is_empty() || valid(&chat_id), |d| {
                    d.child(
                        link(("run-chat", i), "Open run ›", cx, move |s, w, cx| {
                            if href.is_empty() {
                                s.hub_open(&format!("/chat/{chat_id}"), w, cx)
                            } else {
                                s.hub_open(&href, w, cx)
                            }
                        })
                        .text_color(rgb(BLUE)),
                    )
                });
            if i == 0 {
                d = d.child(self.schedule_actions(v, on, &path, &update, cx))
            }
        }
        if runs.is_empty() {
            d = d.child(self.schedule_actions(v, on, &path, &update, cx))
        }
        d.child(
            row()
                .flex_wrap()
                .when(valid(field(v, "chat_id")), |r| {
                    r.child(chat(string(v, "chat_id"), cx))
                })
                .child(clear("delete", path, v, cx)),
        )
    }
    fn schedule_actions(&self, v: &Value, on: bool, path: &str, update: &Value, cx: &Cx) -> Div {
        row()
            .flex_wrap()
            .child(change(
                "toggle",
                if on { "Pause…" } else { "Enable…" },
                cx,
                format!("{} {}?", if on { "Pause" } else { "Enable" }, title(v)),
                Method::PUT,
                path.into(),
                Some(update.clone()),
            ))
            .child(change(
                "run",
                "Run once now…",
                cx,
                format!("Run {} once now?", title(v)),
                Method::POST,
                format!("{path}/run"),
                None,
            ))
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
            data = json!({"kind":"prompt","enabled":false,"fresh_context_per_run":true,"chat_id":v["chat_id"]})
        }
        let zone = fields::device_zone();
        let mut fields = vec![];
        for (label, k, default) in [
            ("Name", "name", ""),
            ("Task kind", "kind", "prompt"),
            ("Workflow", "workflow_id", ""),
            ("Run as", "persona_id", ""),
            ("In space", "space_id", ""),
            ("Frequency", "frequency", "daily"),
            ("Time · HH:MM", "at_time", "09:00"),
            ("Time zone", "timezone", zone.as_str()),
            ("Cron expression", "cron", ""),
        ] {
            fields.push(item(label, initial(&v, k, default)));
            data.as_object_mut().unwrap().remove(k);
        }
        fields.push(item(
            "Weekdays",
            array(&v, "weekdays")
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join(","),
        ));
        fields.push(item(
            "Month day",
            v["month_day"].as_i64().unwrap_or(1).max(1).to_string(),
        ));
        data.as_object_mut().unwrap().remove("weekdays");
        data.as_object_mut().unwrap().remove("month_day");
        fields.push(area("Instructions", string(&v, "instructions")));
        data.as_object_mut().unwrap().remove("instructions");
        fields.push(item(
            "Run context",
            if data["fresh_chat_per_run"] == true {
                "Separate hidden chat"
            } else if data["fresh_context_per_run"] == true {
                "Fresh context"
            } else {
                "Keep context"
            },
        ));
        for key in ["fresh_chat_per_run", "fresh_context_per_run"] {
            data.as_object_mut().unwrap().remove(key);
        }
        fields.push(item("App slug", field(&v, "custom_app_slug")));
        fields.push(item("App tool", field(&v, "custom_app_tool")));
        fields.push(area(
            "Tool arguments",
            v["custom_app_args"]
                .as_object()
                .map(|a| json!(a).to_string())
                .unwrap_or_else(|| "{}".into()),
        ));
        fields.push(item(
            "Time limit · minutes",
            v["max_minutes"]
                .as_i64()
                .map(|n| n.to_string())
                .unwrap_or_default(),
        ));
        fields.push(item(
            "Budget · USD",
            v["max_cost_micros"]
                .as_i64()
                .map(|n| format!("{}.{:06}", n / 1000000, n % 1000000))
                .unwrap_or_default(),
        ));
        for k in [
            "custom_app_slug",
            "custom_app_tool",
            "custom_app_args",
            "max_minutes",
            "max_cost_micros",
        ] {
            data.as_object_mut().unwrap().remove(k);
        }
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
                data["fresh_chat_per_run"] = json!(f["Run context"] == "Separate hidden chat");
                data["fresh_context_per_run"] = json!(f["Run context"] == "Fresh context");
                if id.is_empty() {
                    data["enabled"] = json!(false)
                } else {
                    data["revision"] = v["revision"].clone();
                    data["enabled"] = v["enabled"].clone()
                }
                data["kind"] = json!(required(&f["Task kind"])?);
                for (label, key) in [
                    ("Workflow", "workflow_id"),
                    ("In space", "space_id"),
                    ("Run as", "persona_id"),
                ] {
                    if !f[label].is_empty() && (key != "workflow_id" || data["kind"] == "workflow")
                    {
                        data[key] = json!(f[label]);
                    }
                }
                if data["kind"] == "workflow" && data["workflow_id"].is_null() {
                    return Err("Choose a workflow.".into());
                }
                if f["Frequency"] == "weekly" {
                    data["weekdays"] = json!(fields::weekdays(&f["Weekdays"])?);
                }
                if f["Frequency"] == "monthly" {
                    data["month_day"] = json!(number(&f["Month day"], 1, 31)?);
                }
                for (k, key) in [
                    ("Name", "name"),
                    ("Frequency", "frequency"),
                    ("Time zone", "timezone"),
                ] {
                    data[key] = json!(required(&f[k])?)
                }
                data["instructions"] = json!(f["Instructions"]);
                if f["Frequency"] == "cron" {
                    data["cron"] = json!(required(&f["Cron expression"])?);
                    data["at_time"] = json!("");
                } else {
                    data["at_time"] = json!(required(&f["Time · HH:MM"])?);
                    data["cron"] = json!("");
                }
                if !f["Time limit · minutes"].trim().is_empty() {
                    data["max_minutes"] = json!(number(f["Time limit · minutes"].trim(), 1, 240)?)
                }
                if data["kind"] == "custom_app" {
                    data["custom_app_slug"] = json!(required(&f["App slug"])?);
                    data["custom_app_tool"] = json!(required(&f["App tool"])?);
                    let args = read_json(&f["Tool arguments"])?;
                    if !args.is_object() {
                        return Err("Enter tool arguments as a JSON object.".into());
                    }
                    data["custom_app_args"] = args;
                } else if !f["Budget · USD"].trim().is_empty() {
                    let (whole, part) = f["Budget · USD"]
                        .trim()
                        .split_once('.')
                        .unwrap_or((f["Budget · USD"].trim(), ""));
                    if part.len() > 6 || !part.bytes().all(|c| c.is_ascii_digit()) {
                        return Err("Enter dollars with up to six decimal places.".into());
                    }
                    data["max_cost_micros"] =
                        json!(number(&format!("{whole}{part:0<6}"), 1, i64::MAX)?);
                }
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
    pub(super) fn calendar_page(&self, width: f32, cx: &Cx) -> Div {
        if self.section(Calendar) == 4 {
            return self.calendar_week(width, cx);
        }
        let section = self.section(Calendar);
        let reminder = section == 1;
        let mut d = stack()
            .gap_3()
            .child(
                row()
                    .child(heading("Calendar"))
                    .when(section < 2, |r| {
                        r.child(
                            link(
                                "new",
                                if reminder { "+ Reminder" } else { "+ Event" },
                                cx,
                                move |s, w, cx| s.event_form(Value::Null, reminder, w, cx),
                            )
                            .primary(),
                        )
                    })
                    .child(self.tool_actions(Route::Page(Calendar), cx)),
            )
            .child(self.page_tabs(
                Calendar,
                &["Agenda", "Reminders", "Proposals", "History", "Week"],
                cx,
            ));
        if section >= 2 {
            let pending = section == 2;
            let mut count = 0;
            for (i, v) in self
                .hub
                .rows("Calendar proposals", "proposals")
                .iter()
                .enumerate()
            {
                let id = field(v, "id");
                if !valid(id) || (v["status"] == "pending") != pending {
                    continue;
                }
                count += 1;
                let deleting = v["kind"] == "delete_event";
                let summary = crate::shell::proposals::calendar_summary(v);
                let (action, details) = summary.split_once(" · ").unwrap_or((&summary, ""));
                let mut c = card()
                    .gap_2()
                    .child(
                        row()
                            .child(hig::tile(
                                Glyph::Calendar,
                                if deleting { RED } else { BLUE },
                                32.,
                            ))
                            .child(label(action.to_string()).flex_1())
                            .child(status(field(v, "status"))),
                    )
                    .child(lines_view(details))
                    .child(muted(string(v, "reason")));
                if pending {
                    let unresolved = crate::shell::proposals::calendar_unresolved(v);
                    let mut controls = row().flex_wrap();
                    if super::week::meeting(v).is_some() {
                        let proposal = v.clone();
                        controls = controls.child(link(
                            ("preview", i),
                            "Preview on week",
                            cx,
                            move |ws, w, cx| ws.review_calendar_proposal(&proposal, w, cx),
                        ));
                    }
                    if unresolved {
                        controls = controls.child(link(
                            ("refresh-target", i),
                            "Refresh target",
                            cx,
                            Self::refresh_hub,
                        ));
                    }
                    controls = controls
                        .child(
                            change(
                                ("approve", i),
                                if deleting {
                                    "Delete event…"
                                } else {
                                    "Approve…"
                                },
                                cx,
                                format!("Confirm this change? {summary}"),
                                Method::POST,
                                format!("calendar/proposals/{id}/approve"),
                                Some(json!({})),
                            )
                            .disabled(unresolved || self.hub.busy)
                            .when(deleting, |b| b.text_color(rgb(RED)))
                            .when(!deleting, |b| b.primary()),
                        )
                        .child(change(
                            ("reject", i),
                            "Reject…",
                            cx,
                            format!("Reject this proposal? {summary}"),
                            Method::POST,
                            format!("calendar/proposals/{id}/reject"),
                            Some(json!({})),
                        ));
                    c = c.child(controls)
                }
                d = d.child(c);
            }
            if count == 0 && !self.hub.data("Calendar proposals").is_null() {
                d = d.child(muted(if pending {
                    "No proposals to review"
                } else {
                    "No past decisions"
                }));
            }
            return d;
        }
        let (key, list) = [
            ("Events", "events"),
            ("Reminders", "reminders"),
            ("Calendar proposals", "proposals"),
        ][section];
        let entries = self.hub.rows(key, list);
        if entries.is_empty() {
            if self.hub.data(key).is_null() {
                return d;
            }
            return d.child(
                card()
                    .items_center()
                    .py_5()
                    .child(hig::tile(Glyph::Calendar, BLUE, 36.))
                    .child(label(
                        [
                            "No events scheduled",
                            "No reminders",
                            "No proposals to review",
                        ][section],
                    )),
            );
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
            let (date, time) = if section == 0 {
                event_time(v, &jiff::tz::TimeZone::system())
            } else {
                (String::new(), String::new())
            };
            let meta = if reminder {
                [string(v, "list_name"), when(v, "due_at")]
            } else {
                [string(v, "location"), string(v, "calendar_name")]
            }
            .into_iter()
            .filter(|t| !t.trim().is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
            let mut info = stack()
                .gap_1()
                .flex_1()
                .child(label(title(v)).text_size(px(15.)))
                .when(!meta.is_empty(), |v| v.child(muted(meta)));
            if reminder && v["completed"] == true {
                info = info.child(status("completed"));
            } else if reminder && v["overdue"] == true {
                info = info.child(chip("Overdue", RED));
            }
            let mut c = card().gap_3().child(
                row()
                    .flex_wrap()
                    .gap_3()
                    .when(section == 0, |r| {
                        r.child(
                            stack()
                                .gap_1()
                                .w(px(168.))
                                .child(label(date))
                                .child(muted(time)),
                        )
                    })
                    .when(section != 0, |r| {
                        r.child(hig::tile(
                            if reminder {
                                Glyph::CircleCheck
                            } else {
                                Glyph::Calendar
                            },
                            tone,
                            32.,
                        ))
                    })
                    .child(info.pl_3().border_l(px(3.)).border_color(rgb(tone))),
            );
            {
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
                } else {
                    let name = title(v);
                    actions = actions.child(link(
                        ("meeting", i),
                        "Meeting notes",
                        cx,
                        move |s, w, cx| s.meeting_form(&name, &id, w, cx),
                    ))
                }
                c = c
                    .when(!field(v, "notes").trim().is_empty(), |c| {
                        c.child(lines_view(string(v, "notes")))
                    })
                    .child(
                        actions
                            .child(div().flex_1())
                            .child(clear(("remove", i), path, v, cx)),
                    )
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
        let (start, end) = if v["all_day"] == true {
            ("First day", "Last day · inclusive")
        } else {
            ("Start", "End")
        };
        let mut fields = vec![item("Title", field(&v, "title"))];
        if reminder {
            fields.push(item("Due · optional", local(&v, "due_at")))
        } else {
            fields.extend([
                item(start, local(&v, "start_at")),
                item(end, local(&v, "end_at")),
                item("Location", field(&v, "location")),
            ])
        }
        fields.push(area("Notes", field(&v, "notes")));
        self.form(
            if reminder {
                if v["meeting_ref"].is_string(){"Meetings · Save adds a meeting reference to Notes"}else{"Reminder"}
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
                    if let Some(marker)=v["meeting_ref"].as_str(){
                        if s.hub.pending.contains_key("Meeting reminders") || s.hub.failed.contains(&"Meeting reminders") || s.hub.data("Meeting reminders").is_null(){
                            return Err("Wait for meeting reminders to load, then try again.".into())
                        }
                        if s.hub.rows("Meeting reminders","reminders").iter().any(|r|field(r,"notes").contains(marker)){
                            return Err("This commitment already has a reminder.".into())
                        }
                        data["list_name"]=json!("Meetings");
                        data["notes"]=json!(format!("{}\n{}",f["Notes"],marker));
                    }
                    if !f["Due · optional"].is_empty() {
                        data["due_at"] = json!(edited_time(&v,"due_at",&f["Due · optional"])?)
                    } else if !id.is_empty() {
                        data["clear_due_at"] = json!(true)
                    }
                } else {
                    data["start_at"] = json!(edited_time(&v,"start_at",&f[start])?);
                    data["end_at"] = json!(edited_time(&v,"end_at",&f[end])?);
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
        let block = stack().gap_4().p_5().child(top);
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
        if stacked.bars.is_empty() || max <= 0 && n(data, "unpriced_runs") == 0 {
            return block.child(muted("No spend recorded in this range."));
        }
        let max = sh_ws_reports_axis_max(max.max(1)).max(max).max(1);
        let colors = crate::shell::palette::SERIES;
        let selected = stacked
            .bars
            .iter()
            .position(|b| Some(&b.date) == self.hub.tools.pages.spend_day.as_ref())
            .unwrap_or(stacked.bars.len() - 1);
        let day = &stacked.bars[selected];
        let mut axis = stack().h(px(192.)).justify_between().flex_none();
        let mut bars = div()
            .relative()
            .mt(px(8.))
            .flex_none()
            .w_full()
            .h(px(176.))
            .flex()
            .items_end()
            .gap(px(if stacked.bars.len() > 90 {
                0.
            } else if stacked.bars.len() > 30 {
                1.
            } else if stacked.bars.len() > 14 {
                2.
            } else {
                8.
            }));
        for tick in (0..=4).rev() {
            axis = axis.child(
                muted(sh_ws_reports_usd(
                    (max as f64 * tick as f64 / 4.).round() as i64
                ))
                .line_height(px(16.))
                .text_right(),
            );
            bars = bars.child(
                div()
                    .absolute()
                    .bottom(px(44. * tick as f32))
                    .w_full()
                    .h(px(1.))
                    .bg(rgb(hig::LINE)),
            );
        }
        for (i, b) in stacked.bars.iter().enumerate() {
            let mut column =
                stack()
                    .flex_1()
                    .h_full()
                    .justify_end()
                    .min_w_0()
                    .when(selected == i, |v| {
                        v.bg(rgb(hig::SELECTED))
                            .border_1()
                            .border_color(rgb(BLUE))
                            .rounded_md()
                    });
            for (j, seg) in b.segments.iter().enumerate() {
                if seg.cost_micros.0 > 0 {
                    column = column.child(
                        div()
                            .w_full()
                            .h(px(176. * seg.cost_micros.0 as f32 / max as f32))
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
            let date = b.date.clone();
            bars = bars.child(
                column
                    .id(("cost-day", i))
                    .debug_selector(move || format!("cost-day-{i}"))
                    .cursor_pointer()
                    .hover(|v| v.bg(rgb(hig::HOVER)))
                    .aria_label(tip.clone())
                    .role(Role::Button)
                    .on_click(cx.listener(move |ws, _, _, cx| {
                        ws.hub.tools.pages.spend_day = Some(date.clone());
                        cx.notify();
                    }))
                    .tooltip(move |w, cx| {
                        gpui_component::tooltip::Tooltip::new(tip.clone()).build(w, cx)
                    }),
            );
        }
        let mut controls = row().flex_wrap().gap_1();
        for (id, glyph, pos) in [
            ("Previous day", Glyph::ChevronLeft, selected.checked_sub(1)),
            ("Next day", Glyph::ChevronRight, Some(selected + 1)),
        ] {
            let date = pos
                .and_then(|i| stacked.bars.get(i))
                .map(|b| b.date.clone());
            controls = controls.child(
                tool(id, hig::icon(glyph, MUTED, 14.))
                    .w(px(26.))
                    .h(px(26.))
                    .disabled(date.is_none())
                    .on_click(cx.listener(move |ws, _, _, cx| {
                        ws.hub.tools.pages.spend_day = date.clone();
                        cx.notify();
                    })),
            );
        }
        controls = controls.child(label(sh_ws_reports_format_utc_short_day(day.date.clone())));
        let names = array(data, "agents")
            .iter()
            .map(|v| (string(v, "key"), string(v, "label")))
            .collect::<HashMap<_, _>>();
        let mut legend = stack().gap_3();
        let mut series = row().flex_wrap().gap_4();
        for (i, seg) in day.segments.iter().enumerate() {
            let name = sh_ws_reports_series_label(seg.key.clone(), group.into(), names.clone());
            series = series.child(
                row()
                    .child(
                        div()
                            .size(px(10.))
                            .rounded(px(2.))
                            .bg(rgb(colors[i % colors.len()])),
                    )
                    .child(meta(name.clone())),
            );
            legend = legend.child(
                row()
                    .gap_1()
                    .child(
                        div()
                            .size(px(9.))
                            .rounded(px(2.))
                            .bg(rgb(colors[i % colors.len()])),
                    )
                    .child(meta(name).flex_1().truncate())
                    .child(label(sh_ws_reports_usd(seg.cost_micros.0)).text_size(rems(0.875))),
            );
        }
        let mut dates = row().gap_0();
        let stride = stacked
            .bars
            .len()
            .div_ceil(if self.pane_width < 700. { 4 } else { 7 });
        for chunk in stacked.bars.chunks(stride) {
            dates = dates.child(
                muted(sh_ws_reports_format_utc_short_day(chunk[0].date.clone()))
                    .w(relative(chunk.len() as f32 / stacked.bars.len() as f32))
                    .when(stride == 1, |d| d.text_center())
                    .when(stride > 1 && chunk.len() < stride, |d| d.text_right())
                    .whitespace_nowrap(),
            );
        }
        let date = day.date.clone();
        let detail = inspector()
            .child(controls)
            .child(title_text(sh_ws_reports_usd(day.total_micros.0)))
            .child(meta(format!(
                "{} · UTC",
                crate::shell::style::count(day.runs.0, "run", "runs")
            )))
            .child(rule())
            .child(legend)
            .child(
                link(
                    "inspect-spend-day",
                    if day.runs.0 == 1 {
                        "View the run ›".to_owned()
                    } else {
                        format!("View all {} runs ›", day.runs.0)
                    },
                    cx,
                    move |s, w, cx| s.inspect_costs(Some(date.clone()), w, cx),
                )
                .text_color(rgb(BLUE))
                .disabled(day.runs.0 == 0),
            );
        let chart = block
            .child(
                row()
                    .items_start()
                    .gap_3()
                    .pt_2()
                    .child(axis)
                    .child(stack().flex_1().gap_2().child(bars).child(dates)),
            )
            .child(meta("Daily cost in USD   ·   UTC"))
            .child(series);
        panel().overflow_hidden().child(if self.roomy(cx) {
            row()
                .items_start()
                .gap_0()
                .child(chart.flex_1())
                .child(detail.w(relative(0.38)).flex_none())
        } else {
            stack().child(chart).child(detail)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn calendar_time_keeps_local_day_and_overnight_end() {
        let zone = jiff::tz::TimeZone::get("America/Los_Angeles").unwrap();
        let mut event = json!({"start_at":"2026-12-17T07:30:00Z","end_at":"2026-12-17T08:30:00Z"});
        let (date, time) = event_time(&event, &zone);
        assert_eq!(date, "Wed, Dec 16");
        assert_eq!(time, "11:30 PM – Dec 17, 12:30 AM");
        event["all_day"] = json!(true);
        assert_eq!(event_time(&event, &zone).1, "All day");
    }
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn spend_chart_selects_the_clicked_day(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let mut view = None;
    let handle = cx.open_window(size(px(1280.), px(825.)), |w, cx| {
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |ws, cx| {
            ws.show_route(Route::Page(Reports), w, cx);
            ws.page_fixture(Reports);
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let mut ui = gpui::VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    let bar = ui.debug_bounds("cost-day-2").unwrap();
    assert_eq!(bar.size.height, px(176.));
    ui.simulate_click(bar.center(), Default::default());
    ui.run_until_parked();
    ui.read(|cx| {
        assert_eq!(
            view.unwrap().read(cx).hub.tools.pages.spend_day.as_deref(),
            Some("2026-12-11")
        )
    });
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn schedule_and_local_edits_preserve_valid_values(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    cx.open_window(size(px(960.), px(720.)), |w, cx| {
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |s, cx| {
            for frequency in ["daily", "cron"] {
                let cron = frequency == "cron";
                let task = json!({
                    "id": "abc", "name": "Review", "frequency": frequency,
                    "kind": "prompt", "at_time": if cron { "" } else { "09:30" },
                    "timezone": "America/Los_Angeles", "cron": if cron { "0 9 * * 2" } else { "" },
                    "instructions": "Compare", "revision": 1, "enabled": false
                });
                s.task_form(task, w, cx);
                s.submit_form(w, cx);
                assert_eq!(
                    s.hub.tools.form.as_ref().and_then(|f| f.error.as_deref()),
                    Some("Connect to Vesper to save.")
                );
            }
            for t in [
                "2026-11-01T08:30:00Z",
                "2026-11-01T09:30:00Z",
                "2026-12-16T15:23:45Z",
            ] {
                let event = json!({"start_at":t});
                let text = local(&event, "start_at");
                assert_eq!(edited_time(&event, "start_at", &text).unwrap(), t);
            }
        });
        gpui_component::Root::new(ws, w, cx)
    });
}

#[core::prelude::v1::test]
fn all_day_edits_keep_event_dates_and_exclusive_end() {
    let mut e = json!({"all_day":true,"timezone":"Asia/Tokyo","start_at":"2026-12-16T15:00:00Z","end_at":"2026-12-17T15:00:00Z"});
    for k in ["start_at", "end_at"] {
        assert_eq!(local(&e, k), "2026-12-17");
        assert_eq!(edited_time(&e, k, "2026-12-17").unwrap(), e[k]);
    }
    e["timezone"] = json!("America/Los_Angeles");
    assert_eq!(
        edited_time(&e, "end_at", "2026-03-08").unwrap(),
        "2026-03-09T07:00:00Z"
    );
}
#[core::prelude::v1::test]
fn row_and_total_agree_for_partial_costs() {
    for (micros, unknown) in [(0, 1), (4200, 0), (1000000, 1), (1000000, 0)] {
        let row = json!({"label":"demo","cost_micros":micros,"unpriced_runs":unknown});
        let line = money(&row);
        let total = sh_ws_reports_spend_label(micros, unknown);

        assert_eq!(line, total);
    }
}
