use super::*;
use jiff::{Timestamp, civil::Time, tz::TimeZone};

pub(super) fn device_zone() -> String {
    TimeZone::system().iana_name().unwrap_or("UTC").into()
}
pub(super) fn weekdays(value: &str) -> Result<Vec<i64>, String> {
    value.split(',').map(|s| number(s.trim(), 0, 6)).collect()
}
fn occurrences(
    zone: &str,
    time: &str,
    frequency: &str,
    days: &str,
    month_day: &str,
    now: Timestamp,
) -> Option<Vec<Timestamp>> {
    let zone = TimeZone::get(zone).ok()?;
    let time = time.parse::<Time>().ok()?;
    let mut date = now.to_zoned(zone.clone()).date();
    let days = weekdays(days).unwrap_or_default();
    let mut result = vec![];
    for _ in 0..120 {
        let selected = match frequency {
            "daily" => true,
            "weekly" => days.contains(&i64::from(date.weekday().to_sunday_zero_offset())),
            "monthly" => date.day() == month_day.parse::<i8>().ok()?.min(date.days_in_month()),
            _ => return None,
        };
        if selected {
            let ts = date
                .to_datetime(time)
                .to_zoned(zone.clone())
                .ok()?
                .timestamp();
            if ts > now {
                result.push(ts);
                if result.len() == 3 {
                    return Some(result);
                }
            }
        }
        date = date.tomorrow().ok()?;
    }
    None
}
impl Form {
    pub(super) fn line(&self, name: &str, cx: &Cx) -> String {
        self.fields
            .iter()
            .find_map(|(k, e)| match e {
                Editor::Line(i) if *k == name => Some(i.read(cx).value().to_string()),
                _ => None,
            })
            .unwrap_or_default()
    }
}
impl Workspace {
    pub(super) fn outline_rows(&self, input: &Entity<TextareaState>, form: &Form, cx: &Cx) -> Div {
        let mut ui = stack().gap_2();
        let Ok(units) = serde_json::from_str::<Vec<Value>>(&input.read(cx).value()) else {
            return ui.child(muted("Check the advanced outline data."));
        };
        let Some((_, Editor::Line(known))) =
            form.fields.iter().find(|(k, _)| *k == "Known lesson keys")
        else {
            return ui;
        };
        let selected = known.read(cx).value();
        let controls = |parent: Option<usize>, index: usize, count: usize| {
            let mut buttons = row();
            for (delta, caption) in [(-1isize, "↑"), (1, "↓")] {
                let dest = index.checked_add_signed(delta).filter(|x| *x < count);
                let input = input.clone();
                buttons = buttons.child(
                    link(
                        format!("outline-{parent:?}-{index}-{delta}"),
                        caption,
                        cx,
                        move |_, w, cx| {
                            let Ok(mut v) = serde_json::from_str::<Value>(&input.read(cx).value())
                            else {
                                return;
                            };
                            let list = if let Some(parent) = parent {
                                v.get_mut(parent).and_then(|u| u.get_mut("lessons"))
                            } else {
                                Some(&mut v)
                            };
                            if let Some(list) = list.and_then(Value::as_array_mut)
                                && let Some(dest) = dest
                                && list.len() == count
                            {
                                list.swap(index, dest);
                                input.update(cx, |s, cx| {
                                    s.set_value(serde_json::to_string_pretty(&v).unwrap(), w, cx)
                                })
                            }
                        },
                    )
                    .disabled(dest.is_none() || self.hub.busy),
                )
            }
            buttons
        };
        for (u, unit) in units.iter().enumerate() {
            ui = ui.child(
                row()
                    .child(label(string(unit, "title")).flex_1())
                    .child(controls(None, u, units.len())),
            );
            let lessons = array(unit, "lessons");
            for (i, lesson) in lessons.iter().enumerate() {
                let key = string(lesson, "key");
                let target = known.clone();
                let checked = parts(&selected).contains(&key.as_str());
                ui = ui.child(
                    row()
                        .pl_3()
                        .flex_wrap()
                        .child(muted(string(lesson, "title")).flex_1())
                        .child(
                            tab(format!("known-{u}-{i}"), "Already know", checked)
                                .disabled(key.is_empty() || self.hub.busy)
                                .on_click(cx.listener(move |_, _, w, cx| {
                                    let current = target.read(cx).value();
                                    let mut keys = parts(&current);
                                    if checked {
                                        keys.retain(|s| *s != key)
                                    } else {
                                        keys.push(&key)
                                    }
                                    target.update(cx, |s, cx| s.set_value(keys.join(", "), w, cx));
                                    cx.notify()
                                })),
                        )
                        .child(controls(Some(u), i, lessons.len())),
                )
            }
        }
        ui
    }

    pub(super) fn choice_field(
        &self,
        f: &Form,
        idx: usize,
        mut d: Div,
        name: &str,
        input: &Entity<InputState>,
        cx: &Cx,
    ) -> Div {
        let value = input.read(cx).value().to_string();
        let frequency = f.line("Frequency", cx);
        let schedule = f.fields.iter().any(|(k, _)| *k == "Time · HH:MM");
        let select = |options: &[&str]| {
            options
                .iter()
                .map(|v| (v.to_string(), v.to_string()))
                .collect::<Vec<_>>()
        };
        let auth = f.line("Authentication", cx);
        let mut choices = match name {
            "Event kind" => [
                ("pr_event", "Pull request"),
                ("calendar_upcoming", "Meeting approaching"),
                ("calendar_ended", "Meeting ended"),
                ("recording_finished", "Recording finished"),
                ("knowledge_updated", "Knowledge changed"),
                ("mail_matched", "Mail received"),
            ]
            .into_iter()
            .map(|(id, name)| (id.to_string(), name.to_string()))
            .collect(),
            "Open as" if f.title == "New Linux desktop" => vec![
                ("desktop".into(), "Desktop".into()),
                ("terminal".into(), "Terminal".into()),
            ],
            "Basic username" if auth != "basic" => return div(),
            "API key name" | "API key location" if auth != "apikey" => return div(),
            "API key location" => select(&["header", "query"]),
            "Token URL" | "Client ID" | "OAuth scope" | "OAuth audience" if auth != "oauth2" => {
                return div();
            }
            "Credential · blank keeps existing" if matches!(auth.as_str(), "none" | "inherit") => {
                return div();
            }
            "Run context" if f.line("Task kind", cx) != "custom_app" => {
                select(&["Fresh context", "Keep context", "Separate hidden chat"])
            }
            "Branch route" => select(&["always", "true", "false", "default", "match"]),
            "Match value" if f.line("Branch route", cx) != "match" => return div(),
            "Condition" if self.route() == Some(Route::Workflows) => select(&[
                "contains",
                "not_contains",
                "equals",
                "matches",
                "json_field",
                "check_passed",
            ]),
            "Action kind" => select(&[
                "create_reminder",
                "append_sheet_row",
                "propose_mail_draft",
                "propose_calendar_event",
                "export_knowledge",
                "custom_app_sql",
                "http_webhook",
            ]),
            "Step persona" => self
                .hub
                .rows("Personas", "personas")
                .iter()
                .map(|p| (string(p, "id"), string(p, "name")))
                .collect(),
            "Harness override" => self
                .hub
                .data("Models")
                .as_array()
                .into_iter()
                .flatten()
                .map(|g| (string(g, "harness"), string(g, "harness")))
                .collect(),
            "Model override" if self.route() == Some(Route::Workflows) => {
                let harness = f.line("Harness override", cx);
                self.hub
                    .data("Models")
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|g| harness.is_empty() || g["harness"] == harness)
                    .flat_map(|g| array(g, "models"))
                    .map(|m| (string(m, "id"), string(m, "label")))
                    .collect()
            }
            "Retry from" | "Required check" if self.route() == Some(Route::Workflows) => {
                let mut out = vec![];
                if let Some(flow) = self.hub.rows("Automation", "workflows").iter().find(|v| {
                    v["id"] == self.hub.tools.flow.workflow.as_deref().unwrap_or_default()
                }) {
                    let id = self.hub.tools.flow.node.clone();
                    let graph = super::flows::as_graph(&flow["draft"]);
                    let ids = if name == "Retry from" {
                        vesper_client_scenes::node_graph::workflows::ng_workflow_ancestors(
                            graph, id,
                        )
                    } else {
                        vesper_client_scenes::node_graph::workflows::ng_workflow_parent_checks(
                            graph, id,
                        )
                    };
                    for id in ids {
                        out.push((id.clone(), super::flows::step_name(&flow["draft"], &id)))
                    }
                }
                out
            }
            "Review limit" => (0..=5)
                .map(|v| {
                    (
                        v.to_string(),
                        if v == 0 {
                            "Default".into()
                        } else {
                            v.to_string()
                        },
                    )
                })
                .collect(),
            "Case sensitive" => select(&["Yes", "No"]),
            "Task kind" => select(&["prompt", "workflow", "custom_app"]),
            "App slug" | "App tool" if f.line("Task kind", cx) != "custom_app" => return div(),
            "Time · HH:MM" if frequency == "cron" => return div(),
            "Budget · USD" | "Run as" | "In space" | "Run context"
                if f.line("Task kind", cx) == "custom_app" =>
            {
                return div();
            }
            "App slug" => self
                .hub
                .rows("Apps", "apps")
                .iter()
                .filter(|v| !array(v, "mcp_tools").is_empty())
                .map(|v| (string(v, "slug"), string(v, "name")))
                .collect(),
            "App tool" => self
                .hub
                .rows("Apps", "apps")
                .iter()
                .find(|v| field(v, "slug") == f.line("App slug", cx))
                .into_iter()
                .flat_map(|v| array(v, "mcp_tools"))
                .map(|v| (string(v, "name"), string(v, "name")))
                .collect(),
            "Panel preset" => select(&["auto", "architecture", "product", "red_team"]),
            "Frequency" => select(&["daily", "weekly", "monthly", "cron"]),
            "Weekdays" if frequency == "weekly" => {
                ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"]
                    .iter()
                    .enumerate()
                    .map(|(i, s)| (i.to_string(), s.to_string()))
                    .collect()
            }
            "Month day" if frequency != "monthly" => return div(),
            "Weekdays" if frequency != "weekly" => return div(),
            "Workflow" if schedule && f.line("Task kind", cx) != "workflow" => return div(),
            "Run as" | "Template persona" if schedule || name == "Template persona" => self
                .hub
                .rows("Personas", "personas")
                .iter()
                .map(|v| (string(v, "id"), string(v, "name")))
                .collect(),
            "In space" | "Template space" if schedule || name == "Template space" => self
                .spaces
                .iter()
                .map(|v| (v.id.clone(), v.name.clone()))
                .collect(),
            "Workflow" if schedule => self
                .hub
                .rows("Automation", "workflows")
                .iter()
                .map(|v| (string(v, "id"), string(v, "name")))
                .collect(),
            "Follow redirects" => select(&["Yes", "No"]),
            "Authentication" => select(&["inherit", "none", "bearer", "basic", "apikey", "oauth2"]),
            "Body mode" => select(&["none", "json", "raw", "form_urlencoded", "multipart"]),
            "Assertion" => select(&["exact", "contains", "not_contains", "regex"]),
            "Method" => select(&["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"]),
            "Confidence" => ["Guess", "Unsure", "Fairly sure", "Certain"]
                .into_iter()
                .enumerate()
                .map(|(i, t)| (i.to_string(), t.into()))
                .collect(),
            "Time zone" if schedule => select(&[&device_zone(), "UTC"]),
            _ => vec![],
        };
        if matches!(name, "Template persona" | "Template space") {
            choices.insert(0, (String::new(), "All".into()))
        }
        if schedule && matches!(name, "In space" | "Run as") {
            choices.insert(0, (String::new(), "Default".into()))
        }
        if self.route() == Some(Route::Workflows)
            && matches!(
                name,
                "Step persona"
                    | "Model override"
                    | "Harness override"
                    | "Retry from"
                    | "Required check"
            )
            && !choices.is_empty()
        {
            choices.insert(0, (String::new(), "Default".into()));
        }
        let multiple = name == "Weekdays";
        let known = choices.iter().any(|(v, _)| v == &value);
        if !choices.is_empty() {
            let mut items = row().flex_wrap();
            for (i, (v, caption)) in choices.into_iter().enumerate() {
                let selected = if multiple {
                    value.split(',').any(|k| k == v)
                } else {
                    value == v
                };
                let target = input.clone();
                items = items.child(
                    tab(
                        format!("field-{idx}-{i}"),
                        if caption.is_empty() {
                            v.clone()
                        } else {
                            caption
                        },
                        selected,
                    )
                    .disabled(self.hub.busy)
                    .on_click(cx.listener(move |_, _, w, cx| {
                        let mut next = v.clone();
                        if multiple {
                            let mut days = weekdays(&target.read(cx).value()).unwrap_or_default();
                            let day = v.parse().unwrap_or(0);
                            if days.contains(&day) {
                                days.retain(|d| *d != day)
                            } else {
                                days.push(day)
                            }
                            days.sort_unstable();
                            next = days
                                .iter()
                                .map(i64::to_string)
                                .collect::<Vec<_>>()
                                .join(",");
                        }
                        target.update(cx, |s, cx| s.set_value(next, w, cx));
                        cx.notify()
                    })),
                );
            }
            d = d.child(items);
        }
        if !multiple && (!known || name == "Time zone" || name == "Method") {
            d = d.child(
                Input::new(input)
                    .aria_label(name.to_owned())
                    .disabled(self.hub.busy),
            );
        }
        if name == "Time zone" && schedule {
            let cron = f.line("Cron expression", cx);
            let freq = if frequency.is_empty() && cron.is_empty() {
                "daily"
            } else {
                &frequency
            };
            let msg = if freq == "cron" || frequency.is_empty() && !cron.is_empty() {
                "Cron uses the selected time zone.".into()
            } else if let Some(ts) = occurrences(
                &value,
                &f.line("Time · HH:MM", cx),
                freq,
                &f.line("Weekdays", cx),
                &f.line("Month day", cx),
                Timestamp::now(),
            ) {
                format!(
                    "Next three when enabled · {}",
                    ts.into_iter()
                        .map(|t| t
                            .to_zoned(TimeZone::system())
                            .strftime("%a %b %-d, %H:%M %Z")
                            .to_string())
                        .collect::<Vec<_>>()
                        .join("  /  ")
                )
            } else {
                "Choose a valid time, schedule and IANA time zone.".into()
            };
            d = d.child(muted(msg));
        }
        d
    }
}
#[cfg(test)]
#[core::prelude::v1::test]
fn previews_follow_local_clock() {
    for (start, hours) in [("2026-03-07T13:00:00Z", 23), ("2026-10-31T13:00:00Z", 25)] {
        let times = occurrences(
            "America/Los_Angeles",
            "09:00",
            "daily",
            "",
            "",
            start.parse().unwrap(),
        )
        .unwrap();
        assert_eq!(times.len(), 3);
        assert_eq!(times[1].as_second() - times[0].as_second(), hours * 3600);
    }
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn failed_save_and_navigation_keep_the_original_editor(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let _handle = cx.open_window(size(px(960.), px(760.)), |w, cx| {
        let ws = cx.new(|cx| {
            let mut s = Workspace::new(w, cx);
            s.show_route(Route::Workflows, w, cx);
            s.form(
                "Node",
                "Save",
                vec![item("Title", "Draft")],
                w,
                cx,
                |_, _, _, _| Err("Rejected".into()),
            );
            let before = s.hub.tools.form.as_ref().unwrap().submit.clone();
            s.submit_form(w, cx);
            s.show_route(Route::Home, w, cx);
            s.show_route(Route::Workflows, w, cx);
            let f = s.hub.tools.form.as_ref().unwrap();
            assert_eq!(f.error.as_deref(), Some("Rejected"));
            assert_eq!(f.line("Title", cx), "Draft");
            assert!(Rc::ptr_eq(&before, &f.submit));
            s.show_route(Route::Home, w, cx);
            s.hub.tools.settle_background_form(&before, true);
            s.show_route(Route::Workflows, w, cx);
            assert!(s.hub.tools.form.is_none());
            s
        });
        gpui_component::Root::new(ws, w, cx)
    });
}
