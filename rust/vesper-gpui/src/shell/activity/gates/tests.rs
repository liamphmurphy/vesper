use super::*;
use serde_json::json;

fn receipt() -> Value {
    json!({"message_id":"reply","state":"pushed","branch":"feat/card","gate_report":{
        "status":"passed","checks":[
            {"id":"pr_contract","status":"passed","duration_ms":1},
            {"id":"clean","status":"passed","duration_ms":16},
            {"id":"tests","tier":2,"status":"passed","reused":true,"summary":"Tests reused",
                "subcommands":[{"name":"Mac smoke","outcome":"deferred"}]}
        ],
        "self_check":{"status":"passed","checks":[
            {"id":"tests","tier":2,"status":"passed","duration_ms":54000},
            {"id":"clean","status":"passed","duration_ms":12},
            {"id":"pr_contract","status":"passed","duration_ms":2}
        ]}
    }})
}

#[test]
fn saved_receipt_matches_checks_by_id_and_keeps_non_success_visible() {
    let mut req = receipt();
    let gate = Gate::report(&req).unwrap();
    assert_eq!(gate.verdict(), (Tone::Passed, "3 of 3 passed".into()));
    assert_eq!(gate.pipeline.stages.last().unwrap().tone, Tone::Passed);
    assert_eq!(gate.pipeline.fast_passed_count, 2);
    assert_eq!(gate.pipeline.fast_passed_duration_ms, Some(17));
    assert_eq!(gate.pipeline.deferred_names, ["Mac smoke"]);
    assert_eq!(gate.pipeline.cached_count, 1);
    let tests = &gate.pipeline.rows[2];
    assert_eq!(tests.self_check.as_ref().unwrap().label, "54.0s");
    assert!(tests.staging.as_ref().unwrap().reused);
    req["state"] = json!("failed");
    assert_eq!(Gate::report(&req).unwrap().verdict().0, Tone::Failed);
    req["state"] = json!("pending");
    for field in [
        "gates_skipped",
        "workflows_modified",
        "config_modified",
        "require_override",
    ] {
        req["gate_report"][field] = json!(true);
        assert_eq!(Gate::report(&req).unwrap().verdict().0, Tone::Warning);
        req["gate_report"][field] = json!(false);
    }
}

#[test]
fn progress_does_not_advance_history_or_replace_a_finished_gate() {
    use vesper_client_store::{
        sse_monitors::sse::SeRunEventPushPayload, turn_activity::fold::pr_gate_progress,
    };
    let mut a = Activity {
        live: Some("r".into()),
        ..Default::default()
    };
    let run = a.runs.entry("r".into()).or_default();
    run.active = Some(1);
    let push=SeRunEventPushPayload{run_id:"r".into(),chat_id:Some("chat".into()),event_type:"lifecycle".into(),at:"2026-01-01T00:00:02Z".into(),
        payload_json:json!({"state":"pr_gates","phase":"progress","status":"running","checks":[
            {"id":"tests","tier":2,"status":"running","progress_done":3,"progress_total":4,"tail_lines":["test example ... ok"]}
        ]}).to_string()};
    let progress = pr_gate_progress(&push).unwrap();
    assert!(!a.gate_progress("other", progress.clone()));
    assert!(a.gate_progress("r", progress.clone()));
    let run = a.runs.get_mut("r").unwrap();
    assert_eq!(run.cursor, 0);
    let mut event = json!({"turn_seq":1,"seq":1,"type":"lifecycle","at":"2026-01-01T00:00:01Z",
        "payload":{"state":"pr_gates","status":"running","checks":[{"id":"tests","status":"running"}]}});
    let page = |e: &Value| json!({"turns":[{"seq":1,"status":"running","started_at":"2026-01-01T00:00:00Z"}],"events":[e]});
    run.ingest(&page(&event));
    let g = run.cards[&1].gate.as_ref().unwrap();
    assert_eq!(g.progress(), 0.75);
    assert!(details(&g.current.checks[0]).contains("test example ... ok"));
    event["seq"] = json!(2);
    event["at"] = json!("2026-01-01T00:00:03Z");
    event["payload"] = json!({"state":"pr_gates","phase":"finished","status":"failed",
        "checks":[{"id":"tests","status":"failed","outcome":"error","detail":"Postgres unavailable"}]});
    run.ingest(&page(&event));
    assert_eq!(
        run.cards[&1].gate.as_ref().unwrap().verdict().0,
        Tone::Warning
    );
    assert!(!a.gate_progress("r", progress));
    event["seq"] = json!(3);
    event["payload"]["checks"][0]["outcome"] = json!("fail");
    let run = a.runs.get_mut("r").unwrap();
    run.ingest(&page(&event));
    assert_eq!(
        run.cards[&1].gate.as_ref().unwrap().verdict().0,
        Tone::Failed
    );
}

#[test]
fn staging_deltas_keep_the_original_self_check_only_on_the_same_branch() {
    let mut report = receipt()["gate_report"].take();
    let original = parse_pr_gate_live(report["self_check"].as_object().unwrap(), 1.).unwrap();
    let mut gate = Gate::event(original, None);
    report["stage"] = json!("staging");
    let mut staging = parse_pr_gate_live(report.as_object().unwrap(), 2.).unwrap();
    for _ in 0..2 {
        gate = Gate::event(staging.clone(), Some(gate));
        assert_eq!(
            gate.pipeline.rows[2].self_check.as_ref().unwrap().label,
            "54.0s"
        );
        assert!(gate.pipeline.rows[2].staging.as_ref().unwrap().reused);
    }
    staging.branch = Some("other".into());
    assert!(!Gate::event(staging, Some(gate)).pipeline.has_self_check);
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn successful_gate_folds_and_disclosures_survive_reopening(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let clock = cx.executor();
    let handle = cx.open_window(size(px(860.), px(1160.)), |w, cx| {
        let view = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.reference(true, w, cx);
            ws.hub.appearance.still = true;
            let d = &mut ws.pages[0];
            d.meta[1]["run_id"] = json!("test");
            d.meta[1]["turn_seq"] = json!(1);
            d.activity.sample_log(false);
            let mut req = receipt();
            req["state"] = json!("pushing");
            d.activity.update_gate_reports(&[req], &d.scroll, cx);
            d.activity.update_gate_reports(&[receipt()], &d.scroll, cx);
            ws
        });
        gpui_component::Root::new(view, w, cx)
    });
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.run_until_parked();
    assert!(visual.debug_bounds("gate-quick").is_some());
    clock.advance_clock(Duration::from_millis(950));
    visual.run_until_parked();
    assert!(visual.debug_bounds("gate-quick").is_none());
    for id in [
        "gate-header-Passed",
        "gate-quick",
        "gate-tests-Passed",
        "gate-ci",
        "gate-header-Passed",
        "gate-header-Passed",
    ] {
        let bounds = visual
            .debug_bounds(id)
            .unwrap_or_else(|| panic!("missing {id}"));
        visual.simulate_click(bounds.center(), Default::default());
        visual.run_until_parked();
    }
    assert!(visual.debug_bounds("gate-clean-Passed").is_some());
    assert!(visual.debug_bounds("gate-tests-Passed").is_some());
}

#[test]
fn workflow_review_survives_skip_and_failed_staging_stops_running() {
    let mut req = receipt();
    req["state"] = json!("pending");
    req["gate_report"]["workflows_modified"] = json!(true);
    req["gate_report"]["gates_skipped"] = json!(true);
    req["gate_report"]["status"] = json!("skipped");
    let gate = Gate::report(&req).unwrap();
    assert_eq!(gate.verdict().1, "Workflows changed · Gates skipped");
    req["state"] = json!("failed");
    req["gate_report"]["status"] = json!("running");
    let gate = Gate::report(&req).unwrap();
    assert!(!gate.running());
    assert_eq!(gate.verdict().0, Tone::Failed);
    req["state"] = json!("declined");
    assert!(!Gate::report(&req).unwrap().running());
}
