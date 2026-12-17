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
                if s.selected(Evals) != id || array(s.hub.data("Suite"), "cases").len() != count {
                    return Err("The suite changed. Review the cases again.".into());
                }
                let input = run_input(values)?;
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

pub(super) fn comparison_panel(comparison: &Value, baseline: &Value, candidate: &Value) -> Div {
    let mut panel = stack()
        .gap_2()
        .child(label(format!(
            "{} regressed · {} improved · {} unchanged",
            n(comparison, "regressed_count"),
            n(comparison, "improved_count"),
            n(comparison, "unchanged_count")
        )))
        .child(muted(format!(
            "{} tokens · {} estimated change",
            n(comparison, "total_tokens_delta"),
            format_delta_cost_usd(metric(comparison, "est_cost_usd_delta"))
        )));
    for case in array(comparison, "cases") {
        let id = field(case, "case_id");
        let mut pair = row().flex_wrap().items_start();
        for (name, detail, run, score) in [
            ("Baseline", baseline, "baseline_run", "baseline_score"),
            ("Candidate", candidate, "candidate_run", "candidate_score"),
        ] {
            pair = pair.child(
                stack()
                    .flex_1()
                    .min_w(px(190.))
                    .gap_1()
                    .child(muted(format!(
                        "{name} · {} · {}",
                        field(&comparison[run], "label"),
                        format_percent(metric(case, score))
                    )))
                    .child(lines_view(output(detail, &comparison[run], id))),
            );
        }
        panel = panel.child(
            card()
                .gap_2()
                .child(
                    row()
                        .flex_wrap()
                        .child(label(string(case, "case_name")))
                        .child(status(field(case, "status")))
                        .child(muted(format!(
                            "{:+} ms · {:+} tokens · {}",
                            n(case, "latency_delta_ms"),
                            n(case, "tokens_delta"),
                            format_delta_cost_usd(metric(case, "est_cost_delta_usd"))
                        ))),
                )
                .child(pair),
        );
    }
    panel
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
