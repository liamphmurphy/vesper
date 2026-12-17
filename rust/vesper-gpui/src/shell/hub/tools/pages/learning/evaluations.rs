use super::*;
use vesper_client_workbenches::personal::agents::evals::{
    AVAILABLE_HARNESSES, assertion_kind_label, format_cost_usd, format_delta_cost_usd,
    format_latency, format_percent,
};

const DEFAULT_HARNESS: &str = "dry-run";

fn run_input(values: &[String]) -> Result<Value, String> {
    let [label, harness, model, effort, persona, code] = values else {
        return Err("Review the evaluation settings.".into());
    };
    if !AVAILABLE_HARNESSES.contains(&harness.as_str()) {
        return Err("Choose an evaluation harness.".into());
    }
    let code_mode = match code.as_str() {
        "On" => Some(true),
        "Off" => Some(false),
        _ => None,
    };
    Ok(
        json!({"label":label.trim(),"harness":harness,"model":model.trim(),"effort":if effort=="Default"{""}else{effort.as_str()},
        "persona_id":(!persona.is_empty()).then_some(persona),"code_mode":code_mode}),
    )
}

impl Workspace {
    pub(super) fn run_evaluation(&mut self, w: &mut Window, cx: &mut Cx) {
        let suite = self.hub.data("Suite");
        let id = string(suite, "id");
        let reviewed = suite.clone();
        let count = array(suite, "cases").len();
        if id != self.selected(Evals) || count == 0 {
            return;
        }
        let mut personas = vec![(String::new(), "Default persona".to_string())];
        personas.extend(
            self.hub
                .rows("Personas", "personas")
                .iter()
                .map(|p| (string(p, "id"), title(p))),
        );
        let detail = format!(
            "{count} cases · Dry-run scores recorded outputs. Starting a live run creates a chat turn for each case and may incur usage charges."
        );
        let sheet = Sheet::new(format!("Run {}", title(suite)), detail)
            .line("Label", "Baseline", w, cx)
            .pick("Harness", AVAILABLE_HARNESSES, DEFAULT_HARNESS)
            .line("Model (optional)", "", w, cx)
            .pick("Effort", &["Default", "low", "medium", "high"], "Default")
            .choices("Persona", personas, vec![String::new()], false)
            .pick(
                "Code mode",
                &["Persona default", "On", "Off"],
                "Persona default",
            )
            .action("Start run", move |s, values, w, cx| {
                if s.selected(Evals) != id || s.hub.data("Suite") != &reviewed {
                    return Err("The suite changed. Review the cases again.".into());
                }
                let mut input = run_input(values)?;
                if reviewed["updated_at"].is_string() {
                    input["expected_updated_at"] = reviewed["updated_at"].clone();
                }
                let suite_id = id.clone();
                s.sheet_request(
                    Method::POST,
                    format!("/api/v1/evals/suites/{id}/runs"),
                    Some(input),
                    w,
                    cx,
                    move |s, response, w, cx| {
                        s.close_sheet(cx);
                        if s.selected(Evals) == suite_id {
                            let run = string(&response["run"], "id");
                            if valid(&run) {
                                s.hub.tools.pages.sub.insert(Evals, run);
                                s.hub.tools.pages.section.insert(Evals, 1);
                            }
                            s.refresh_hub(w, cx);
                        }
                    },
                );
                Ok(())
            });
        self.show_sheet(sheet, w, cx);
    }
}

fn metric(v: &Value, k: &str) -> f64 {
    v[k].as_f64().unwrap_or_default()
}

pub(super) fn case_result(result: &Value) -> Div {
    let mut panel = card()
        .gap_2()
        .child(
            row()
                .flex_wrap()
                .child(label(string(result, "case_name")))
                .child(if result["passed"] == true {
                    chip("Passed", GREEN)
                } else {
                    chip("Failed", RED)
                })
                .child(label(format!(
                    "Score {}",
                    format_percent(metric(result, "score"))
                ))),
        )
        .child(muted(format!(
            "{} · {} input / {} output tokens · {} cached · {} estimated",
            format_latency(n(result, "latency_ms")),
            n(result, "input_tokens"),
            n(result, "output_tokens"),
            n(result, "cache_read_tokens"),
            format_cost_usd(metric(result, "est_cost_usd"))
        )));
    for assertion in array(result, "assertion_results") {
        let (state, color) = if assertion["skipped"] == true {
            ("Skipped", GOLD)
        } else if assertion["passed"] == true {
            ("Passed", GREEN)
        } else {
            ("Failed", RED)
        };
        panel = panel.child(
            stack()
                .gap_1()
                .child(
                    row()
                        .flex_wrap()
                        .child(chip(state, color))
                        .child(label(assertion_kind_label(field(assertion, "kind"))))
                        .child(muted(format_percent(metric(assertion, "score")))),
                )
                .when(!field(assertion, "detail").is_empty(), |d| {
                    d.child(lines_view(string(assertion, "detail")))
                }),
        );
    }
    panel
        .when(!field(result, "error_text").is_empty(), |d| {
            d.child(lines_view(string(result, "error_text")).text_color(rgb(RED)))
        })
        .child(muted("Output"))
        .child(lines_view(string(result, "output_text")))
}

fn output(detail: &Value, run: &Value, id: &str) -> String {
    if detail["run"]["id"] != run["id"] {
        return "Output unavailable".into();
    }
    let Some(result) = array(detail, "case_results")
        .iter()
        .find(|r| r["case_id"] == id)
    else {
        return "Case absent".into();
    };
    if !field(result, "error_text").is_empty() {
        return string(result, "error_text");
    }
    string(result, "output_text")
}

fn score_change(case: &Value) -> String {
    match field(case, "status") {
        "new_case" | "removed_case" | "pending" => "—".into(),
        _ => match (
            case["baseline_score"].as_f64(),
            case["candidate_score"].as_f64(),
        ) {
            (Some(a), Some(b)) if a != b => format!("{:+.1} pp", (b - a) * 100.),
            (Some(_), Some(_)) => "0 pp".into(),
            _ => "—".into(),
        },
    }
}
impl Workspace {
    pub(super) fn default_pair(&mut self) {
        let id = self.selected(Evals).to_owned();
        let runs = self
            .hub
            .rows("Evaluations", "runs")
            .iter()
            .filter(|v| v["suite_id"] == id)
            .map(|r| string(r, "id"))
            .collect::<Vec<_>>();
        let pages = &mut self.hub.tools.pages;
        let Some(first) = runs.first() else { return };
        let base = pages
            .baseline
            .as_ref()
            .filter(|(s, b)| s == &id && runs.contains(b))
            .map(|(_, b)| b.clone());
        let chosen = pages
            .sub
            .get(&Evals)
            .filter(|r| runs.contains(r) && Some(*r) != base.as_ref())
            .cloned()
            .or_else(|| runs.iter().find(|r| Some(*r) != base.as_ref()).cloned())
            .unwrap_or_else(|| first.clone());
        if let Some(b) = base.or_else(|| runs.iter().find(|r| **r != chosen).cloned()) {
            pages.baseline = Some((id, b));
        }
        pages.sub.insert(Evals, chosen);
    }

    pub(super) fn comparison_panel(&self, cx: &Cx) -> Div {
        let suite = self.selected(Evals);
        let options = self
            .hub
            .rows("Evaluations", "runs")
            .iter()
            .filter(|r| r["suite_id"] == suite)
            .map(|r| (string(r, "id"), string(r, "label")))
            .collect::<Vec<_>>();
        if options.len() < 2 {
            return stack().child(meta("Run this suite twice to compare results."));
        }
        let base = self
            .hub
            .tools
            .pages
            .baseline
            .as_ref()
            .filter(|(s, _)| s == suite)
            .map(|(_, b)| b.as_str())
            .unwrap_or("");
        let run = self.sub(Evals);
        let select = |name: &str, current: &str, baseline: bool| {
            stack()
                .min_w(rems(11.))
                .max_w_full()
                .gap_1()
                .child(meta(name.to_owned()))
                .child(model_picker(
                    format!("compare-{name}"),
                    name.into(),
                    if current.is_empty() {
                        "Choose run"
                    } else {
                        current
                    },
                    options.clone(),
                    false,
                    cx,
                    move |s, id, w, cx| {
                        let suite = s.selected(Evals).to_owned();
                        let state = &mut s.hub.tools.pages;
                        if baseline {
                            state.baseline = Some((suite, id))
                        } else {
                            state.sub.insert(Evals, id);
                        }
                        state.eval_case = None;
                        s.refresh_tool(Route::Page(Evals), w, cx);
                        cx.notify()
                    },
                ))
        };
        let mut d = stack().gap_4().child(
            row()
                .flex_wrap()
                .gap_4()
                .child(select("Baseline", base, true))
                .child(
                    link("swap-runs", "⇄", cx, |s, w, cx| {
                        let pages = &mut s.hub.tools.pages;
                        if let (Some((_, a)), Some(b)) =
                            (&mut pages.baseline, pages.sub.get_mut(&Evals))
                        {
                            std::mem::swap(a, b);
                        }
                        pages.eval_case = None;
                        s.refresh_tool(Route::Page(Evals), w, cx)
                    })
                    .tooltip("Swap baseline and candidate")
                    .disabled(base.is_empty() || run.is_empty()),
                )
                .child(select("Candidate", run, false)),
        );
        if run == base || run.is_empty() || base.is_empty() {
            return d.child(meta("Choose two different runs."));
        }
        let cmp = self.hub.data("Evaluation comparison");
        if cmp["baseline_run"]["id"] != base || cmp["candidate_run"]["id"] != run {
            return d.child(meta("Waiting for the selected comparison…"));
        }
        let baseline = self.hub.data("Baseline evaluation");
        let candidate = self.hub.data("Evaluation");
        let cases = array(cmp, "cases");
        d = d.child(meta(format!(
            "{} regressed   ·   {} improved   ·   {} unchanged",
            n(cmp, "regressed_count"),
            n(cmp, "improved_count"),
            n(cmp, "unchanged_count")
        )));
        let first = cases
            .iter()
            .find(|c| c["status"] == "regressed")
            .or_else(|| cases.first());
        let selected = self
            .hub
            .tools
            .pages
            .eval_case
            .as_deref()
            .or_else(|| first.map(|c| field(c, "case_id")));
        let wide = self.roomy(cx);
        let col = |s: String| meta(s).w(rems(7.5)).flex_none();
        let mut table =
            panel().overflow_hidden().when(wide, |v| {
                v.child(
                    row().px_4().py_3().child(meta("Case").flex_1()).children(
                        ["Baseline", "Candidate", "Change", "Result"].map(|s| col(s.into())),
                    ),
                )
            });
        for (i, case) in cases.iter().enumerate() {
            let id = field(case, "case_id");
            let open = selected == Some(id);
            let cid = id.to_owned();
            let (result, color) = match field(case, "status") {
                "regressed" => ("↓  Regressed", RED),
                "improved" => ("↑  Improved", GREEN),
                "new_case" => ("New case", BLUE),
                "removed_case" => ("Removed", GOLD),
                "unchanged" => ("Unchanged", MUTED),
                _ => ("Pending", GOLD),
            };
            let score = |key: &str, absent: &str| {
                if case["status"] == absent {
                    "—".into()
                } else {
                    case[key]
                        .as_f64()
                        .map(format_percent)
                        .unwrap_or_else(|| "—".into())
                }
            };
            let a = score("baseline_score", "new_case");
            let b = score("candidate_score", "removed_case");
            let title = string(case, "case_name");
            table = table
                .child(rule())
                .child(
                    row()
                        .px_4()
                        .py_1()
                        .flex_wrap()
                        .when(open, |v| v.bg(rgb(hig::SELECTED)))
                        .child(
                            link(("compare-case", i), title, cx, move |s, _, _| {
                                s.hub.tools.pages.eval_case =
                                    Some(if open { String::new() } else { cid.clone() })
                            })
                            .icon(if open {
                                Glyph::ChevronDown
                            } else {
                                Glyph::ChevronRight
                            })
                            .justify_start()
                            .min_w_0()
                            .flex_1(),
                        )
                        .when(wide, |v| {
                            v.child(col(a.clone()))
                                .child(col(b.clone()))
                                .child(col(score_change(case)).text_color(rgb(color)))
                        })
                        .child(
                            col(result.into())
                                .text_color(rgb(color))
                                .when(!wide, |v| v.w_auto()),
                        ),
                )
                .when(!wide, |v| {
                    v.child(
                        meta(format!(
                            "Baseline {a}   →   Candidate {b}    {}",
                            score_change(case)
                        ))
                        .px_4()
                        .pb_2(),
                    )
                });
            if !open {
                continue;
            }
            let mut detail = stack().gap_3().bg(rgb(hig::SUNKEN)).p_4();
            let mut pair = if wide {
                row().items_start()
            } else {
                stack().gap_3()
            };
            for (caption, data, key) in [
                ("Baseline output", baseline, "baseline_run"),
                ("Candidate output", candidate, "candidate_run"),
            ] {
                pair = pair.child(
                    stack()
                        .when(wide, |v| v.flex_1())
                        .gap_2()
                        .child(meta(caption))
                        .child(lines_view(output(data, &cmp[key], id)).font_family("Menlo")),
                );
            }
            detail = detail.child(pair);
            if candidate["run"]["id"] == run
                && let Some(r) = array(candidate, "case_results")
                    .iter()
                    .find(|r| r["case_id"] == id)
            {
                for a in array(r, "assertion_results")
                    .iter()
                    .filter(|a| a["passed"] == false && a["skipped"] != true)
                {
                    detail = detail.child(
                        row()
                            .flex_wrap()
                            .child(
                                label(format!(
                                    "×  Failed · {}",
                                    assertion_kind_label(field(a, "kind"))
                                ))
                                .text_color(rgb(RED)),
                            )
                            .child(lines_view(string(a, "detail"))),
                    );
                }
                let key = id.to_owned();
                detail = detail.child(
                    link(
                        ("inspect-case", i),
                        "Inspect case  ›",
                        cx,
                        move |s, w, cx| {
                            let v = s.hub.data("Evaluation");
                            if let Some(r) = array(v, "case_results")
                                .iter()
                                .find(|r| r["case_id"] == key)
                            {
                                s.result_sheet("Case result", &format!("{r:#}"), w, cx)
                            }
                        },
                    )
                    .text_color(rgb(BLUE)),
                );
            }
            table = table.child(detail.child(meta(format!(
                "{:+} ms   ·   {:+} tokens   ·   {}",
                n(case, "latency_delta_ms"),
                n(case, "tokens_delta"),
                format_delta_cost_usd(metric(case, "est_cost_delta_usd"))
            ))));
        }
        d.child(table).child(meta(format!(
            "Score changes in percentage points    ·    {:+} tokens    ·    {} estimated",
            n(cmp, "total_tokens_delta"),
            format_delta_cost_usd(metric(cmp, "est_cost_usd_delta"))
        )))
    }
}
#[cfg(test)]
#[test]
fn absent_scores_are_not_zeroes() {
    assert_eq!(
        score_change(&json!({"status":"new_case","baseline_score":0,"candidate_score":1})),
        "—"
    );
    assert_eq!(
        score_change(&json!({"status":"regressed","baseline_score":1,"candidate_score":0.5})),
        "-50.0 pp"
    );
}

#[cfg(test)]
#[test]
fn recorded_scoring_is_default_and_live_settings_are_explicit() {
    let mut values = [
        "Baseline",
        DEFAULT_HARNESS,
        "",
        "Default",
        "",
        "Persona default",
    ]
    .map(str::to_owned);
    let default = run_input(&values).unwrap();
    assert_eq!(default["harness"], "dry-run");
    assert!(default["persona_id"].is_null() && default["code_mode"].is_null());
    values[1] = "codex".into();
    values[4] = "persona".into();
    values[5] = "Off".into();
    let live = run_input(&values).unwrap();
    assert_eq!(live["persona_id"], "persona");
    assert_eq!(live["code_mode"], false);
    values[1].clear();
    assert!(run_input(&values).is_err());
}

#[cfg(test)]
#[test]
fn comparison_matches_case_and_run_identity() {
    let detail = json!({"run":{"id":"a"},"case_results":[{"case_id":"2","output_text":"second"},{"case_id":"1","output_text":"first"}]});
    assert_eq!(output(&detail, &json!({"id":"a"}), "1"), "first");
    assert_eq!(
        output(&detail, &json!({"id":"b"}), "1"),
        "Output unavailable"
    );
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn starting_the_untouched_run_dialog_requests_dry_run(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let sent = Rc::new(std::cell::Cell::new(false));
    let called = sent.clone();
    let handle = cx.open_window(size(px(1024.), px(760.)), |w, cx| {
        let client = crate::live::documents_fixture(
            cx,
            move |m, path, body| {
                if m == Method::POST {
                    assert_eq!(path, "/api/v1/evals/suites/suite/runs");
                    assert_eq!(body["harness"], "dry-run");
                    called.set(true);
                }
                json!({})
            },
            |_| vec![],
        );
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |s, cx| {
            s.open_page(Evals, "suite", w, cx);
            s.client = Some(client);
            let suite = json!({"id":"suite","name":"Regression","cases":[{"id":"test"}]});
            s.hub.data.insert("Suite", suite);
            s.run_evaluation(w, cx);
            s.submit_sheet(0, w, cx);
        });
        gpui_component::Root::new(ws, w, cx)
    });
    let ui = gpui::VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    assert!(sent.get());
}

#[gpui::test]
fn changed_cases_cannot_start_a_run(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let sent = Rc::new(std::cell::Cell::new(false));
    let called = sent.clone();
    let handle = cx.open_window(size(px(1024.), px(760.)), |w, cx| {
        let client = crate::live::documents_fixture(
            cx,
            move |m, path, body| {
                if m == Method::POST {
                    assert_eq!(path, "/api/v1/evals/suites/suite/runs");
                    assert_eq!(body["harness"], "local");
                    println!("AUDIT changed case accepted {body}");called.set(true);
                }
                json!({})
            },
            |_| vec![],
        );
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |s, cx| {
            s.open_page(Evals, "suite", w, cx);
            s.client = Some(client);
            let suite = json!({"id":"suite","name":"Regression","cases":[{"id":"test"}]});
            s.hub.data.insert("Suite", suite);
            s.run_evaluation(w, cx);
            s.hub.data.insert("Suite",json!({"id":"suite","name":"Regression","cases":[{"id":"changed","prompt":"different input"}]}));s.submit_sheet(0, w, cx);
        });
        gpui_component::Root::new(ws, w, cx)
    });
    let ui = gpui::VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    assert!(!sent.get());
}
