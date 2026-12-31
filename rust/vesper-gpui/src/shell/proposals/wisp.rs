//! Describe the actual wake rules, even when the suggested label is incomplete.
use super::*;

pub(super) fn is_draft(v: &Value) -> bool {
    v["draft_contract"]["lifetime"] == "standing"
        || matches!(
            v["draft_contract"]["surface"].as_str(),
            Some("persona_task" | "wisp")
        )
}

pub(super) fn policy(d: &Value) -> &str {
    d["notify_policy"]
        .as_str()
        .unwrap_or_else(|| field(&d["notify_policy"], "text"))
        .trim()
}

fn wake(v: &Value) -> String {
    let value = |key, default: &'static str| {
        let text = field(v, key);
        if text.is_empty() { default } else { text }
    };
    match field(v, "kind") {
        "interval" => {
            let seconds = v["interval_sec"].as_i64().unwrap_or_default();
            if seconds % 3600 == 0 {
                format!("Every {} h", seconds / 3600)
            } else if seconds % 60 == 0 {
                format!("Every {} min", seconds / 60)
            } else {
                format!("Every {seconds} s")
            }
        }
        "schedule" => {
            let zone = value("timezone", "UTC");
            let days = match field(v, "frequency") {
                "weekly" => array(v, "weekdays")
                    .iter()
                    .filter_map(|n| {
                        ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"]
                            .get(n.as_u64()? as usize)
                            .copied()
                    })
                    .collect::<Vec<_>>()
                    .join(", "),
                "monthly" => format!("Monthly on day {}", v["month_day"].as_i64().unwrap_or(1)),
                "cron" => return format!("Cron {} · {zone}", field(v, "cron")),
                "daily" => "Daily".to_owned(),
                _ => return "Unknown schedule".into(),
            };
            format!("{days} at {} {zone}", value("at_time", "09:00"))
        }
        "trigger" => {
            let mut parts = vec![match field(v, "trigger_kind") {
                "pr_event" => "Pull request".into(),
                kind => kind.replace('_', " "),
            }];
            if let Some(filters) = v["filter"].as_object() {
                for (k, s) in filters {
                    let Some(text) = s.as_str().filter(|s| !s.is_empty()) else {
                        continue;
                    };
                    parts.push(if k == "event_type" && text == "ci_failed" {
                        "CI failed".into()
                    } else {
                        format!("{} = {text}", k.replace('_', " "))
                    });
                }
            }
            parts.join(" · ")
        }
        _ => "Unknown wake source".into(),
    }
}

pub(super) fn budget(d: &Value) -> String {
    if d["unlimited"] == true {
        return "Unlimited · Plan".into();
    }
    let limit = d["max_spend_usd"].as_f64().unwrap_or(2.);
    if limit == 0. {
        return "No spend limit".into();
    }
    let period = match field(d, "budget_period") {
        "total" => "total",
        "month" => "per month",
        "day" => "per day",
        _ => "per week",
    };
    format!("${limit} {period}")
}

pub(super) fn details(d: &Value, expanded: bool, editing: bool, stacked: bool) -> Div {
    let update = d["updates_goal_id"].is_string();
    let compact = !expanded && !editing && !update;
    let sources = array(d, "wake_sources");
    let mut rows = Vec::new();
    if compact {
        let when = if d["lifetime"] == "bounded" {
            "Once on release".into()
        } else if sources.is_empty() {
            "On release, then manually".into()
        } else {
            sources.iter().map(wake).collect::<Vec<_>>().join(" · ")
        };
        let access = if d["allow_host"] == true {
            "Direct host access on every check"
        } else if d["read_only"] == true {
            "Read only"
        } else {
            "Isolated microVM"
        };
        let prompt = field(d, "original_prompt").trim();
        let summary = if prompt.is_empty() || prompt == field(d, "title") {
            when
        } else {
            format!("{when} · {prompt}")
        };
        rows.push(
            div()
                .child(div().line_clamp(2).child(summary))
                .child(if policy(d).is_empty() {
                    "Add a notification rule in Edit.".into()
                } else {
                    format!("Notify me · {}", policy(d))
                }),
        );
        let placement = match placement::mode(&d["placement"]) {
            "require" => "Required runner",
            "prefer" => "Preferred runner",
            _ => "Automatic",
        };
        rows.push(div().text_sm().text_color(rgb(MUTED)).child(format!(
            "{access}    ·    {}    ·    {placement}",
            budget(d)
        )));
    }
    let mut row = |name: &'static str, text: String| {
        if text.is_empty() {
            return;
        }
        rows.push(
            div()
                .flex()
                .when(stacked, |d| d.flex_col())
                .when(!stacked, |d| d.gap_2())
                .text_sm()
                .child(
                    div()
                        .when(!stacked, |d| d.w(px(112.)))
                        .flex_none()
                        .text_color(rgb(MUTED))
                        .child(name),
                )
                .child(div().when(!stacked, |d| d.flex_1()).min_w_0().child(text)),
        );
    };
    if !compact && !editing && d["original_prompt"] != d["title"] {
        row("Instructions", field(d, "original_prompt").into());
    }

    if !update || d["placement"].is_object() {
        if !compact {
            row("Execution", placement::execution(d));
            row(
                "Access",
                if d["read_only"] == true {
                    "Read only"
                } else {
                    "Review changes"
                }
                .into(),
            );
            if !update {
                row("Budget", budget(d));
            }
        }
        let p = if placement::mode(&d["placement"]) == "automatic" {
            &d["placement_default"]
        } else {
            &d["placement"]
        };
        let targets = array(p, "targets");
        let mut compatible = false;
        let mut matched = false;
        for runner in array(d, "runner_choices") {
            let matches = targets.iter().filter_map(Value::as_str).any(|t| {
                t.strip_prefix("node:") == runner["id"].as_str()
                    || t.strip_prefix("label:").is_some_and(|l| {
                        array(runner, "labels")
                            .iter()
                            .any(|v| v.as_str().is_some_and(|s| s.eq_ignore_ascii_case(l)))
                    })
            });
            matched |= matches;
            compatible |= matches
                && runner["isolation"]
                    == if d["allow_host"] == true {
                        "host"
                    } else {
                        "microvm"
                    };
            if expanded || editing || matches {
                row(
                    if matches { "Target" } else { "Runner" },
                    if compact {
                        [
                            field(runner, "name").to_owned(),
                            field(runner, "os").to_owned(),
                            placement::list(&runner["labels"]),
                        ]
                        .into_iter()
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(" · ")
                    } else {
                        placement::runner(runner)
                    },
                );
            }
        }
        if matched && !compatible && placement::mode(p) == "require" && !editing {
            row("Will wait",if update {"No matching microVM. Change placement in task details to authorize a host."}else{"No matching runner in this execution mode. Choose Edit task to change execution or targets."}.into());
        }
    }
    if !compact {
        if d["lifetime"] == "bounded" {
            row("Checks", "Once on release".into());
        } else if sources.is_empty() && (!update || d["wake_sources"].is_array()) {
            row("Wakes", "Manually after the first check".into());
        }
        for source in sources {
            row("Wakes", wake(source));
        }
        if !editing && (!update || !policy(d).is_empty()) {
            row(
                "Notify me",
                if policy(d).is_empty() {
                    "Edit the task to add a notification rule.".into()
                } else {
                    policy(d).into()
                },
            );
        }
    }
    for (name, key) in [
        ("Needs setup", "needs_setup"),
        ("Assumptions", "ambiguities"),
        ("Ask first", "side_effects"),
    ] {
        for text in array(d, key).iter().filter_map(Value::as_str) {
            row(name, text.into());
        }
    }
    if d["unlimited"] != true && d["max_spend_usd"].as_f64().is_some_and(|v| v <= 0.) && !editing {
        row("Budget", "Edit the task to set a positive limit.".into());
    }
    if expanded && !editing {
        let verifier = &d["verifier"];
        row(
            "Verifier",
            ["persona_name", "harness", "model", "effort"]
                .map(|k| field(verifier, k))
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" · "),
        );
        row(
            "Protected",
            array(d, "protected_paths")
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", "),
        );
    }
    if expanded && d["unlimited"] != true && d["budget_period"] != "total" {
        row(
            "Budget reset",
            "At the start of each period in UTC. The last check can exceed the limit.".into(),
        );
    }
    div()
        .flex()
        .flex_col()
        .gap_2()
        .w_full()
        .min_w_0()
        .children(rows)
        .when(!compact, |v| {
            v.child(
                div()
                    .text_color(rgb(MUTED))
                    .text_size(px(12.))
                    .child(if update {
                        "Changes apply to future checks."
                    } else {
                        "Release queues the first check now. External changes still need approval."
                    }),
            )
        })
}

pub(super) fn art_controls(
    i: usize,
    key: &str,
    editor: &goal::Editor,
    locked: bool,
    cx: &Context<Workspace>,
) -> Div {
    let target = editor.source.clone();
    let chat = field(target.data(), "chat_id").to_owned();
    let reset = target.clone();
    let draw = Button::new(format!("{key}-draw"))
        .small()
        .ghost()
        .disabled(locked)
        .label("Describe character…")
        .on_click(cx.listener(move |ws, _, w, cx| {
            if !ws.card_allowed(i, &target) {
                return;
            }
            let target = target.clone();
            let description = "Describe a companion, such as a little owl with a welding mask. This uses one model call and keeps your contract edits.";
            let sheet = hub::Sheet::new("Task character", description).area("Appearance", "", w, cx);
            ws.wisp_prompt(sheet, Some(chat.clone()), w, cx, move |s, v, _, cx| {
                if !s.card_allowed(i, &target) {
                    s.close_sheet(cx);
                    return;
                }
                let Some(art) = v["character_svg"].as_str().filter(|s| !s.is_empty()) else {
                    s.sheet_error("Couldn’t draw that character. Try another description.", cx);
                    return;
                };
                if let Some(editor) = s.pages[i].proposals.goal_editor.as_mut().filter(|e| e.source == target) {
                    editor.artwork = Some(art.to_owned());
                }
                s.close_sheet(cx);
            });
        }));
    let flame = Button::new(format!("{key}-flame"))
        .small()
        .ghost()
        .disabled(locked || editor.artwork.is_none())
        .label("Use default flame")
        .on_click(cx.listener(move |ws, _, _, cx| {
            if ws.card_allowed(i, &reset)
                && let Some(e) = ws.pages[i]
                    .proposals
                    .goal_editor
                    .as_mut()
                    .filter(|e| e.source == reset)
            {
                e.artwork = None;
                cx.notify();
            }
        }));
    div().flex().flex_wrap().gap_2().child(draw).child(flame)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn wake_preview_uses_the_rule_even_when_the_label_is_misleading() {
        assert_eq!(
            wake(&json!({"kind":"interval","interval_sec":300,"label":"Daily"})),
            "Every 5 min"
        );
        assert_eq!(
            wake(
                &json!({"kind":"schedule","frequency":"weekly","weekdays":[0,3],"at_time":"08:15","timezone":"Europe/Dublin"})
            ),
            "Sun, Wed at 08:15 Europe/Dublin"
        );
        assert_eq!(
            wake(
                &json!({"kind":"trigger","trigger_kind":"pr_event","filter":{"event_type":"ci_failed","repo_contains":"my-org/"}})
            ),
            "Pull request · CI failed · repo contains = my-org/"
        );
    }
}
