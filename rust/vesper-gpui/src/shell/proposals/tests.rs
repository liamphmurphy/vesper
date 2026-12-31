use super::*;
use Decision::*;
use Kind::*;
use serde_json::json;

fn ticket(kind: Kind, v: Value) -> Ticket {
    Ticket {
        kind,
        rows: vec![v],
    }
}

#[test]
fn pending_skill_lists_match_swift_even_without_a_message() {
    let mut cards = Cards::default();
    cards.skill_sample(false);
    let proposal = &cards.rows[&Skill][0];
    assert_eq!(
        Skill.list("review"),
        "/api/v1/skill-proposals?status=pending"
    );
    let workspace = json!({"id":"workspace","status":"pending"});
    let response = json!({"proposals":[proposal,workspace,
 {"id":"bad/path","status":"pending"},{"id":"elsewhere","chat_id":"other","status":"pending"},
 {"id":"decided","chat_id":"review","status":"approved"}]});
    assert_eq!(
        Skill.rows("review", response).unwrap(),
        vec![proposal.clone(), workspace]
    );
    let mut t = ticket(Skill, proposal.clone());
    assert_eq!(
        t.post("review", Approve, ""),
        Some(("/api/v1/skill-proposals/skill-1/approve".into(), None))
    );
    assert!(t.post("other", Approve, "").is_none());
    t.rows[0]["body"] = json!("Changed after review");
    assert!(!t.present(&cards.rows[&Skill]));
    assert!(cards.receive(Skill, None));
    assert!(cards.failures.contains(&Skill));
    assert_eq!(cards.rows[&Skill].len(), 1);
    assert!(cards.receive(Skill, Some(json!({"proposals":[]}))));
    assert!(cards.rows[&Skill].is_empty() && cards.failures.is_empty());
}

#[test]
fn locked_or_unrecognized_guards_never_offer_approval() {
    let mut cards = Cards::default();
    cards.skill_sample(true);
    let mut t = ticket(Skill, cards.rows[&Skill][0].clone());
    for status in ["flagged", "", "unchecked", "clean"] {
        t.rows[0]["guard_status"] = json!(status);
        assert!(t.post("review", Approve, "").is_none());
        assert_eq!(
            t.post("review", Reject, "").unwrap().0,
            "/api/v1/skill-proposals/skill-1/reject"
        );
    }
    t.rows[0]["kind"] = json!("curator_cleanup");
    assert_eq!(ui::label(&t, Approve), "Approve removal");
    assert!(ui::summary(&t).contains("Remove skill"));
}

#[test]
fn dismissed_receipts_never_hide_questions_or_work_in_progress() {
    let mut cards = Cards {
        chat: "c".into(),
        ..Default::default()
    };
    for state in ["installed", "failed", "denied", "pending", "approved"] {
        cards.receive(
            Vm,
            Some(json!({"requests":[{"chat_id":"c","id":"r","state":state}]})),
        );
        assert!(!cards.hide_receipts(&["other".into()]));
        assert_eq!(
            cards.hide_receipts(&["r".into()]),
            !matches!(state, "pending" | "approved")
        );
    }
}

#[test]
fn scope_signature_and_gate_requirements_are_not_inferred() {
    let vm = ticket(
        Vm,
        json!({"chat_id":"c","id":"r","kind":"capability","capability":"network","state":"pending"}),
    );
    assert!(vm.authenticate(Scope("chat")));
    assert!(vm.post("c", Scope("always"), "").is_none());
    assert!(vm.post("c", Scope("persona"), "").is_none());
    assert_eq!(
        vm.post("c", Scope("chat"), "").unwrap().1,
        Some(json!({"decision":"approve","scope":"chat"}))
    );
    let mut bundle = ticket(
        Connector,
        json!({"id":"a","kind":"desktop_stdio","source_type":"scripted_bundle"}),
    );
    assert!(bundle.authenticate(Approve));
    assert!(bundle.post("c", Approve, "").is_none());
    bundle.rows[0]["bundle_sha256"] = json!("signed-content");
    assert_eq!(
        bundle.post("c", Approve, "").unwrap().1,
        Some(json!({"expected_sha256":"signed-content"}))
    );
    let secret = ticket(
        Secret,
        json!({"id":"s","name":"API","placement":"header","host":"example.com"}),
    );
    assert!(secret.needs_secret() && secret.post("c", Approve, " ").is_none());
    assert!(!ui::summary(&secret).contains("example-token"));
    assert_eq!(
        secret
            .post("c", Approve, "example-token")
            .unwrap()
            .1
            .unwrap()["allowed_hosts"],
        json!(["example.com"])
    );
    let push = ticket(
        Push,
        json!({"id":"p","state":"pending","gate_report":{"status":"failed"}}),
    );
    assert!(push.post("c", Approve, "").is_none());
    assert!(push.post("c", Reject, "").is_some());
}

#[test]
fn calendar_batch_uses_only_reviewed_ids_in_this_session() {
    let v = json!({"proposals":[{"id":"a","session_id":"c","status":"pending"},{"id":"b","session_id":"d","status":"pending"},{"id":"e","session_id":"c","status":"pending"}]});
    let t = Ticket {
        kind: Calendar,
        rows: Calendar.rows("c", v).unwrap(),
    };
    assert_eq!(
        t.post("c", Batch, "").unwrap().1,
        Some(json!({"ids":["a","e"]}))
    );
    assert!(t.post("d", Batch, "").is_none());
    assert!(t.post("c", Approve, "").is_none());
}

#[test]
fn job_lifecycle_and_missing_parents() {
    let mut cards = Cards {
        chat: "c".into(),
        ..Default::default()
    };
    cards.receive(Mining,Some(json!({"jobs":[{"id":"a","chat_id":"c","status":"running"},{"id":"b","chat_id":"c","status":"done"}]})));
    assert_eq!(cards.rows[&Mining].len(), 1);
    cards.receive(
        Video,
        Some(json!({"videos":[{"id":"v","message_id":"message"}]})),
    );
    cards.place(&[json!({"id":"message"})], false);
    assert_eq!(cards.anchors["v"], "message");
    cards.place(&[], false);
    assert!(cards.anchors.is_empty() && !cards.rows[&Video].is_empty());
}

#[test]
fn learning_module_sits_under_its_turns_reply_and_waits_on_the_outline() {
    let mut cards = Cards {
        chat: "c".into(),
        ..Default::default()
    };
    assert_eq!(Learning.list("c"), "/api/v1/chats/c/learning-modules");
    assert!(cards.receive(
        Learning,
        Some(json!({"modules":[
            {"id":"m","chat_id":"c","state":"scoping","topic":"Spaced repetition"},
            {"id":"x","chat_id":"other","state":"ready"}
        ]}))
    ));
    assert_eq!(cards.rows[&Learning].len(), 1, "only this chat's modules");
    assert!(cards.running(), "a module being built keeps its card fresh");
    assert!(!cards.needs_attention());
    // The starting turn hasn't replied: the card waits at the end of the chat.
    cards.place(&[json!({"id":"question"})], false);
    assert!(cards.anchors.is_empty());

    cards.receive(
        Learning,
        Some(json!({"modules":[{"id":"m","chat_id":"c","state":"outline_ready","message_id":"reply"}]})),
    );
    cards.place(&[json!({"id":"question"}), json!({"id":"reply"})], false);
    assert_eq!(cards.anchors["m"], "reply");
    assert!(!cards.running());
    assert!(cards.needs_attention(), "the outline waits on the person");
    let t = ticket(Learning, cards.rows[&Learning][0].clone());
    assert!(
        [Approve, Reject, Stop]
            .into_iter()
            .all(|a| t.post("c", a, "").is_none()),
        "the card opens Learn; it decides nothing"
    );

    cards.receive(Learning, Some(json!({})));
    assert!(cards.failures.contains(&Learning));
}

/// The reply in this chat never mentioned the module, which is how the card
/// went missing: it has to come from the server, not the message text.
#[cfg(feature = "snapshots")]
#[gpui::test]
fn learning_module_card_shows_without_a_reply_and_opens_learn(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let mut view = None;
    let handle = cx.open_window(size(px(1100.), px(900.)), |w, cx| {
        let (client, _) = crate::live::review_fixture_with(cx, |path| {
            if path == "/api/v1/chats/review/learning-modules" {
                return json!({"modules":[{"id":"module-1","chat_id":"review",
                    "topic":"Spaced Repetition Basics","level":"new","minutes_budget":15,
                    "state":"outline_ready","error":""}]});
            }
            json!({"proposals":[],"requests":[],"audio":[],"videos":[],"modules":[],"runs":[],"jobs":[]})
        });
        let ws = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.client = Some(client);
            let d = &mut ws.pages[0];
            d.existing = Some("review".into());
            d.page.messages.clear();
            d.items.clear();
            d.meta.clear();
            ws.sync_cards(0, w, cx);
            ws
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let view = view.unwrap();
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.run_until_parked();
    let bounds = visual
        .debug_bounds("Learning-learn")
        .expect("learning module card missing");
    visual.simulate_click(bounds.center(), Default::default());
    visual.run_until_parked();
    visual.update(|_, cx| assert_eq!(view.read(cx).selected(hub::Destination::Learn), "module-1"));
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn chat_without_reply_loads_and_reviews_skill(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let mut requests = None;
    let changed = Rc::new(std::cell::Cell::new(false));
    let observe = changed.clone();
    let handle = cx.open_window(size(px(1100.), px(900.)), |w, cx| {
        let mut sample = Cards::default();
        sample.skill_sample(false);
        let (client, rx) = crate::live::review_fixture_with(cx, move |path| {
            if path == "/api/v1/skill-proposals?status=pending" {
                let mut v = sample.rows[&Skill][0].clone();
                if observe.get() {
                    v["body"] = json!("New revision");
                }
                return json!({"proposals":[v]});
            }
            if path.ends_with("connector-proposals") {
                return Value::Null;
            }
            json!({"proposals":[],"requests":[],"audio":[],"videos":[],"modules":[],"runs":[],"jobs":[]})
        });
        requests = Some(rx);
        let view = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.client = Some(client);
            let d = &mut ws.pages[0];
            d.existing = Some("review".into());
            d.page.messages.clear();
            d.items.clear();
            d.meta.clear();
            ws.sync_cards(0, w, cx);
            ws
        });
        gpui_component::Root::new(view, w, cx)
    });
    let requests = requests.unwrap();
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.run_until_parked();
    visual.update(|w, _| w.activate_window());
    visual.run_until_parked();
    assert!(visual.update(|w, _| w.is_window_active()));
    for (answer, edit) in [("Cancel", false), ("Confirm", true), ("Confirm", false)] {
        let bounds = visual
            .debug_bounds("Skill-Approve")
            .expect("skill card missing");
        visual.simulate_click(bounds.center(), Default::default());
        visual.run_until_parked();
        assert!(requests.is_empty());
        assert!(visual.has_pending_prompt());
        if edit {
            changed.set(true)
        }
        visual.simulate_prompt_answer(answer);
        visual.run_until_parked();
    }
    assert_eq!(
        requests.try_recv().unwrap(),
        (
            "/api/v1/skill-proposals/skill-1/approve".into(),
            Value::Null
        )
    );
    assert!(requests.is_empty());
}

/// On macOS the confirmation sheet becomes the key window and answers before
/// the chat window regains key status, so the confirmed decision must not
/// depend on the window being active again.
#[cfg(feature = "snapshots")]
#[gpui::test]
fn confirmed_approval_posts_while_the_sheet_holds_focus(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let mut requests = None;
    let handle = cx.open_window(size(px(1100.), px(900.)), |w, cx| {
        let mut sample = Cards::default();
        sample.skill_sample(false);
        let (client, rx) = crate::live::review_fixture_with(cx, move |path| {
            if path == "/api/v1/skill-proposals?status=pending" {
                return json!({"proposals":[sample.rows[&Skill][0].clone()]});
            }
            json!({"proposals":[],"requests":[],"audio":[],"videos":[],"modules":[],"runs":[],"jobs":[]})
        });
        requests = Some(rx);
        let view = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.client = Some(client);
            let d = &mut ws.pages[0];
            d.existing = Some("review".into());
            d.page.messages.clear();
            d.items.clear();
            d.meta.clear();
            ws.sync_cards(0, w, cx);
            ws
        });
        gpui_component::Root::new(view, w, cx)
    });
    let requests = requests.unwrap();
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.run_until_parked();
    visual.update(|w, _| w.activate_window());
    visual.run_until_parked();
    let bounds = visual
        .debug_bounds("Skill-Approve")
        .expect("skill card missing");
    visual.simulate_click(bounds.center(), Default::default());
    visual.run_until_parked();
    assert!(visual.has_pending_prompt());
    visual.deactivate_window();
    visual.simulate_prompt_answer("Confirm");
    visual.run_until_parked();
    assert_eq!(
        requests.try_recv().ok(),
        Some((
            "/api/v1/skill-proposals/skill-1/approve".into(),
            Value::Null
        ))
    );
}

#[test]
fn vm_scope_and_decision_are_separate_fields() {
    let t = ticket(
        Vm,
        json!({"id":"req","chat_id":"c","state":"pending","kind":"nix_packages","packages":["jq"],"repo_key":"org/repo","space_id":"s"}),
    );
    for scope in ["once", "space", "repo", "always"] {
        let (path, body) = t.post("c", Scope(scope), "").unwrap();
        assert_eq!(path, "/api/v1/vm-dependency-requests/req/decide");
        assert_eq!(body, Some(json!({"decision":"approve","scope":scope})));
    }
    assert_eq!(
        t.post("c", Reject, "").unwrap().1,
        Some(json!({"decision":"deny"}))
    );
}

#[test]
fn active_goals_and_gate_decisions_obey_current_server_states() {
    let response =
        json!({"proposals":[],"goal":{"chat_id":"c","id":"g","status":"countdown_next"}});
    let mut t = Ticket {
        kind: Goal,
        rows: Goal.rows("c", response).unwrap(),
    };
    assert_eq!(
        t.post("c", GoalAction("continue"), "").unwrap().0,
        "/api/v1/goals/g/continue"
    );
    assert!(t.post("c", GoalAction("extend_budget"), "").is_none());
    t.rows[0]["status"] = json!("running_worker");
    assert!(t.post("c", GoalAction("pause"), "").is_some());
    assert!(t.post("c", GoalAction("accept-done"), "").is_none());
    let gate = ticket(
        Workflow,
        json!({"id":"r","chat_id":"c","state":"waiting",
 "steps":[{"node_id":"build","state":"done","check_result":"failed"},{"node_id":"gate","state":"waiting","attempt":1}],
 "graph":{"nodes":[{"type":"gate","id":"gate","config":{"requires_check":"build"}}]}}),
    );
    assert!(gate.post("c", WorkflowChoice("approve"), "").is_none());
    assert!(gate.post("c", WorkflowChoice("changes"), "").is_none());
    assert!(gate.post("c", WorkflowChoice("reject"), "").is_some());
}

#[test]
fn each_review_source_filters_foreign_chats_and_preserves_the_decision_route() {
    for kind in [Persona, Character, Gate] {
        let response = json!({"proposals":[{"id":"a","chat_id":"c","state":"pending"},{"id":"b","chat_id":"other","state":"pending"},{"id":"d","chat_id":"c","state":"declined"}]});
        let t = Ticket {
            kind,
            rows: kind.rows("c", response).unwrap(),
        };
        assert_eq!(t.rows.len(), 1);
        let (path, body) = t.post("c", Reject, "").unwrap();
        assert_eq!(path, format!("{}/a", kind.list("c")));
        assert_eq!(body, Some(json!({"decision":"decline"})));
    }
    let mut cards = Cards {
        chat: "c".into(),
        ..Default::default()
    };
    cards.receive(
        Push,
        Some(json!({"requests":[{"id":"p","state":"pending"}]})),
    );
    assert!(pending(Push, &cards.rows[&Push][0]));
    assert_eq!(
        payload(&json!({"payload_json":{"title":"Team review"}}))["title"],
        "Team review"
    );
}

#[test]
fn goal_proposals_keep_the_prompt_and_start_with_unverified_criteria() {
    let t = Ticket {
        kind: Goal,
        rows: Goal.rows("c", json!({"default_verifier":{"harness":"codex"},
            "proposals":[{"id":"a","chat_id":"c","status":"pending","mode":"contract","draft_contract":{
            "title":"Review","original_prompt":"Check the release build","max_iterations":7,
            "criteria":[{"text":"Tests pass","status":"met","evidence":"unverified"}]}}]})).unwrap(),
    };
    let posted = t.post("c", Approve, "").unwrap().1.unwrap();
    assert_eq!(posted["original_prompt"], "Check the release build");
    assert_eq!(posted["verifier_harness"], "codex");
    assert_eq!(posted["max_iterations"], 7);
    assert_eq!(posted["max_tokens"], 4000000);
    assert_eq!(
        posted["criteria"][0],
        json!({"id":"c1","source":"drafted","text":"Tests pass","status":"pending","evidence":""})
    );
    assert_eq!(
        t.post("c", GoalAction("suppress"), "").unwrap().1,
        Some(json!({"suppress_future":true}))
    );
    assert_eq!(
        t.post("c", Reject, "").unwrap().1,
        Some(json!({"suppress_future":false}))
    );
    assert!(t.post("other", GoalAction("suppress"), "").is_none());
}

#[test]
fn budget_validation_rejects_nonfinite_and_out_of_range_values() {
    let mut d = json!({});
    for (key, value) in [
        ("max_spend_usd", "NaN"),
        ("max_tokens", "100"),
        ("max_iterations", "-2"),
        ("auto_continue_sec", "5000"),
        ("max_wall_clock_sec", "0"),
    ] {
        assert!(goal::set_field(&mut d, key, value).is_err());
    }
    goal::set_field(&mut d, "max_spend_usd", "5.50").unwrap();
    goal::set_field(&mut d, "max_tokens", "8000000").unwrap();
    assert_eq!(d, json!({"max_spend_usd":5.5,"max_tokens":8000000}));
}

#[test]
fn repository_grant_requires_its_own_choice_and_an_eligible_push() {
    let mut request = json!({"id":"p","state":"pending","chat_id":"c","repository":"example/desktop",
        "branch":"feat/layout","base_branch":"main","head_sha":"abc","title":"Show details",
        "message_id":"m","commits":[{}],"draft":true,
        "gate_report":{"status":"passed","head_sha":"abc","require_override":false}});
    let t = ticket(Push, request.clone());
    for (action, decision) in [(Approve, "push"), (Reject, "deny"), (AlwaysPush, "always")] {
        assert_eq!(
            t.post("c", action, ""),
            Some((
                "/api/v1/push-requests/p".into(),
                Some(json!({"decision":decision}))
            ))
        );
    }
    let meta = [json!({"id":"m","role":"assistant","persona":{"name":"Judy"}})];
    let prompt = push::confirmation(&request, &meta, AlwaysPush);
    for part in [
        "Judy",
        "example/desktop",
        "feat/layout → main",
        "abc",
        "1 commit",
        "draft PR",
        "until you revoke",
    ] {
        assert!(prompt.contains(part), "{prompt}");
    }
    assert!(push::confirmation(&request, &[], Approve).contains("This push only"));
    assert!(!push::confirmation(&request, &[], Reject).contains("Publish 1 commit"));
    assert!(t.post("other", AlwaysPush, "").is_none());
    assert!(t.post("c", Scope("always"), "").is_none());
    request["gate_report"]["config_modified"] = json!(true);
    assert!(!t.present(&[request.clone()]));
    assert!(
        ticket(Push, request.clone())
            .post("c", Approve, "")
            .is_some()
    );
    assert!(
        ticket(Push, request.clone())
            .post("c", AlwaysPush, "")
            .is_none()
    );
    request["gate_report"]["config_modified"] = json!(false);
    for gate in [
        json!({"status":"failed"}),
        json!({"status":"passed","require_override":false,"head_sha":"old"}),
    ] {
        request["gate_report"] = gate;
        let blocked = ticket(Push, request.clone());
        assert!(blocked.post("c", AlwaysPush, "").is_none());
        assert!(blocked.post("c", Approve, "").is_none());
        assert!(blocked.post("c", Reject, "").is_some());
    }
    request["gate_report"] = Value::Null;
    request["state"] = json!("pushed");
    assert!(
        ticket(Push, request.clone())
            .post("c", AlwaysPush, "")
            .is_none()
    );
    let mut cards = Cards::default();
    assert!(cards.push_receipt(&request).is_none());
    request["decided_at"] = json!("2026-12-16T00:00:00Z");
    assert!(!cards.push_receipt(&request).unwrap().contains("Once"));
    cards.push_choices.insert("p".into(), AlwaysPush);
    assert!(
        cards
            .push_receipt(&request)
            .unwrap()
            .contains("example/desktop")
    );
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn skipped_gates_allow_push_once_without_details(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let mut requests = None;
    let handle = cx.open_window(size(px(900.), px(850.)), |w, cx| {
        let view = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            let d = &mut ws.pages[0];
            d.existing = Some("review".into());
            d.page.messages.clear();
            d.items.clear();
            d.meta.clear();
            d.proposals.push_sample();
            let request = &mut d.proposals.rows.get_mut(&Push).unwrap()[0];
            request["gate_report"] = json!({
                "status": "skipped", "gates_skipped": true,
                "require_override": true, "head_sha": request["head_sha"]
            });
            let (client, rx) = crate::live::review_fixture(cx, json!({"requests":[request]}));
            ws.client = Some(client);
            requests = Some(rx);
            ws
        });
        gpui_component::Root::new(view, w, cx)
    });
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    let requests = requests.unwrap();
    assert!(ui.debug_bounds("Push-details").is_none());
    let push = ui.debug_bounds("Push-Approve").expect("Push once");
    ui.simulate_click(push.center(), Default::default());
    ui.run_until_parked();
    assert!(ui.has_pending_prompt());
    assert!(requests.is_empty());
    ui.simulate_prompt_answer("Push once");
    ui.run_until_parked();
    assert_eq!(
        requests.try_recv().unwrap(),
        (
            "/api/v1/push-requests/push-1".into(),
            json!({"decision":"push"})
        )
    );
    assert!(requests.is_empty());
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn repository_grant_needs_review_confirmation_and_the_same_request(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let mut requests = None;
    let changed = Rc::new(std::cell::Cell::new(false));
    let observe = changed.clone();
    let handle = cx.open_window(size(px(1030.), px(1200.)), |w, cx| {
        let mut sample = Cards::default();
        sample.push_sample();
        let (client, rx) = crate::live::review_fixture_with(cx, move |path| {
            if path == "/api/v1/chats/review/push-requests" {
                let mut v = sample.rows[&Push][0].clone();
                if observe.get() {
                    v["head_sha"] = json!("new-commit");
                }
                return json!({"requests":[v]});
            }
            json!({"proposals":[],"requests":[],"audio":[],"videos":[],"modules":[],"runs":[],"jobs":[]})
        });
        requests = Some(rx);
        let view = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.client = Some(client);
            let d = &mut ws.pages[0];
            d.existing = Some("review".into());
            d.page.messages.clear();
            d.items.clear();
            d.meta.clear();
            ws.sync_cards(0, w, cx);
            ws
        });
        gpui_component::Root::new(view, w, cx)
    });
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.run_until_parked();
    visual.update(|w, _| w.activate_window());
    visual.run_until_parked();
    let requests = requests.unwrap();
    let click = |visual: &mut VisualTestContext, selector: &'static str| {
        let bounds = visual
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("Missing {selector}"));
        visual.simulate_click(bounds.center(), Default::default());
        visual.run_until_parked();
    };
    for (answer, edit) in [
        ("Cancel", false),
        ("Allow for this repository", true),
        ("Allow for this repository", false),
    ] {
        if changed.get() {
            assert!(visual.debug_bounds("Push-AlwaysPush").is_none());
            click(&mut visual, "Push-details");
        }
        click(&mut visual, "Push-AlwaysPush");
        assert!(visual.has_pending_prompt());
        assert!(requests.is_empty());
        if edit {
            changed.set(true);
        }
        visual.simulate_prompt_answer(answer);
        visual.run_until_parked();
    }
    assert_eq!(
        requests.try_recv().unwrap(),
        (
            "/api/v1/push-requests/push-1".into(),
            json!({"decision":"always"})
        )
    );
    assert!(requests.is_empty());
}

#[test]
fn hidden_goal_survives_refresh_without_stopping_work() {
    let mut cards = Cards {
        chat: "c".into(),
        ..Default::default()
    };
    for status in ["paused_needs_you", "running_worker"] {
        assert!(cards.receive(
            Goal,
            Some(json!({"proposals":[],"goal":{"id":"g","chat_id":"c","status":status}}))
        ));
        if status == "paused_needs_you" {
            assert!(cards.needs_attention());
            cards.hide_goal("g");
            // Hiding a card must not unblock voice submission during a pending decision.
            assert!(cards.needs_attention());
        }
        assert!(cards.has_hidden_goals());
        assert!(cards.visible(Goal, &json!({"id":"another"})));
        assert!(cards.visible(Skill, &json!({"id":"g"})));
    }
    assert!(cards.running());
    cards.show_goals();
    assert!(!cards.has_hidden_goals());
    assert!(cards.visible(Goal, &cards.rows[&Goal][0]));
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn goal_can_be_hidden_and_restored_from_the_collapsed_rail(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let handle=cx.open_window(size(px(760.),px(780.)), |w,cx|{
        let ws=cx.new(|cx|{
            let mut ws=Workspace::new(w,cx);
            ws.hub.appearance.still=true;
            ws.inspector=false;
            let doc=&mut ws.pages[0];
            doc.page.messages.clear();
            doc.existing=Some("c".into());
            doc.proposals.chat="c".into();
            doc.proposals.receive(Goal,Some(json!({"proposals":[],"goal":{"id":"g","chat_id":"c","title":"Read notes","status":"running_worker"}})));
            ws
        });
        gpui_component::Root::new(ws,w,cx)
    });
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    for name in [
        "hide-goal",
        // Quiet chats reveal the rail after opening the inspector.
        "topbar-inspector-toggle",
        "inspector-rail-Goals",
        "restore-goals",
        "inspector-rail-Goals",
    ] {
        let pt = ui.debug_bounds(name).expect(name).center();
        ui.simulate_click(pt, Default::default());
        ui.run_until_parked();
        if name == "hide-goal" {
            assert!(ui.debug_bounds("hide-goal").is_none());
        }
    }
    assert!(ui.debug_bounds("hide-goal").is_some());
    assert!(ui.debug_bounds("restore-goals").is_none());
}

#[test]
fn calendar_batch_names_every_target_and_blocks_unknown_deletions() {
    let mut t = Ticket {
        kind: Calendar,
        rows: vec![
            json!({"id":"a","session_id":"c","status":"pending","kind":"delete_event","target":{"title":"Kickoff"}}),
            json!({"id":"b","session_id":"c","status":"pending","kind":"create_reminder","payload_json":{"title":"Send notes"}}),
        ],
    };
    let summary = ui::summary(&t);
    assert!(summary.contains("Kickoff") && summary.contains("Send notes"));
    assert!(ui::label(&t, Batch).contains("Delete 1 · Create 1"));
    t.rows[1]["kind"] = json!("delete_event");
    assert!(ui::label(&t, Batch).contains("Delete 2"));
    assert!(t.post("c", Batch, "").is_none());
    t.rows[1]["target"] = json!({"title":"Review"});
    assert!(t.post("c", Batch, "").is_some());
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn closing_changes_restores_the_push_card_button(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let mut view = None;
    let handle = cx.open_window(size(px(1280.), px(920.)), |w, cx| {
        let ws = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.hub.appearance.still = true;
            let d = &mut ws.pages[0];
            d.existing = Some("review".into());
            d.page.messages.clear();
            d.meta.clear();
            d.items.clear();
            d.proposals.push_sample();
            ws.client = Some(crate::live::review_fixture(cx, json!({})).0);
            ws
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let ws = view.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    let b = ui.debug_bounds("push-view-changes").unwrap();
    ui.simulate_click(b.center(), Default::default());
    ui.run_until_parked();
    let origin = ui.update(|w, cx| {
        assert!(ws.read(cx).inspector_close.is_focused(w));
        ws.read(cx).inspector_origin.clone().unwrap()
    });
    let b = ui.debug_bounds("inspector-close").unwrap();
    ui.simulate_click(b.center(), Default::default());
    ui.run_until_parked();
    ui.update(|w, cx| {
        assert!(!ws.read(cx).inspector);
        assert!(origin.is_focused(w) && origin.is_rendered(w));
        w.focus_next(cx);
        assert!(!origin.is_focused(w));
    });
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn off_preset_workflow_change_renders_push_once_button(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let mut requests = None;
    let handle = cx.open_window(size(px(900.), px(850.)), |w, cx| {
        let view = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            let d = &mut ws.pages[0];
            d.existing = Some("review".into());
            d.page.messages.clear();
            d.items.clear();
            d.meta.clear();
            d.proposals.push_sample();
            let request = &mut d.proposals.rows.get_mut(&Push).unwrap()[0];
            request["gate_report"] = json!({
                "preset": "off",
                "status": "skipped",
                "verdict": "skipped",
                "total_count": 0,
                "require_override": true,
                "workflows_modified": true
            });
            let (client, rx) = crate::live::review_fixture(cx, json!({"requests":[request]}));
            ws.client = Some(client);
            requests = Some(rx);
            ws
        });
        gpui_component::Root::new(view, w, cx)
    });
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    let requests = requests.unwrap();
    let push = ui.debug_bounds("Push-Approve").expect("Push once");
    assert!(ui.debug_bounds("Push-AlwaysPush").is_none());
    ui.simulate_click(push.center(), Default::default());
    ui.run_until_parked();
    assert!(ui.has_pending_prompt());
    ui.simulate_prompt_answer("Push once");
    ui.run_until_parked();
    assert_eq!(
        requests.try_recv().unwrap(),
        (
            "/api/v1/push-requests/push-1".into(),
            json!({"decision":"push"})
        )
    );
}

#[test]
fn workflow_changes_require_one_time_review_even_with_skipped_gates() {
    let mut v = serde_json::json!({"id":"one","state":"pending","repository":"org/project","head_sha":"a",
        "gate_report":{"workflows_modified":true,"require_override":true,"head_sha":"a","status":"passed"}});
    for skipped in [false, true] {
        v["gate_report"]["gates_skipped"] = Value::Bool(skipped);
        v["gate_report"]["status"] = Value::from(if skipped { "skipped" } else { "passed" });
        assert!(push::review(&v, "push").unwrap().contains("GitHub Actions"));
        assert!(push::review(&v, "always").is_none());
    }
    // Off preset emits status="skipped" without gates_skipped=true.
    v["gate_report"] = serde_json::json!({
        "preset": "off",
        "workflows_modified": true,
        "require_override": true,
        "status": "skipped",
        "verdict": "skipped",
        "total_count": 0
    });
    assert!(push::review(&v, "push").unwrap().contains("GitHub Actions"));
    assert!(push::review(&v, "always").is_none());
    v["gate_report"]["status"] = Value::from("failed");
    assert!(push::review(&v, "push").is_none());
}

#[test]
fn receipt_requires_a_verified_grant_for_this_repository() {
    let mut cards = Cards::default();
    let q = json!({"id":"p","repository":"example/test","state":"pushed"});
    cards.push_choices.insert("p".into(), AlwaysPush);
    for policies in [
        json!([]),
        json!([{"repository":"example/test","auto_push":false}]),
        json!([{"repository":"example/other","auto_push":true}]),
    ] {
        assert!(!cards.record_policy(&q, &json!({"policies":policies})));
        assert_eq!(cards.decision_summary(&q).unwrap().0, "Push approved");
    }
    assert!(cards.record_policy(
        &q,
        &json!({"policies":[{"repository":"example/test","auto_push":true}]})
    ));
    assert_eq!(cards.decision_summary(&q).unwrap().0, "Repository allowed");
}

#[test]
fn push_stays_with_its_message_and_refresh_expires_both_decision_surfaces() {
    let mut cards = Cards {
        chat: "example".into(),
        ..Default::default()
    };
    let mut q = json!({"id":"pr","message_id":"m","head_sha":"abc","state":"pending"});
    let meta = [json!({"id":"m"})];
    cards.receive(Push, Some(json!({"requests":[q]})));
    cards.place(&meta, false);
    assert_eq!(cards.anchors.get("pr").unwrap(), "m");
    assert!(!cards.receive(Push, Some(json!({"requests":[q]}))));
    assert!(cards.expired_push(&q).is_none());
    q["head_sha"] = json!("def");
    cards.receive(Push, Some(json!({"requests":[q]})));
    let reason = cards.expired_push(&q).unwrap();
    assert!(reason.contains("abc") && reason.contains("def"));
    cards.receive(Push, None);
    assert!(cards.push_failed());
    q["state"] = json!("pushed");
    cards.receive(Push, Some(json!({"requests":[q]})));
    cards.place(&meta, false);
    assert!(!cards.push_failed());
    assert!(cards.anchors.is_empty() && cards.expired_pushes.is_empty());
}

#[test]
fn failed_gates_support_one_time_override_without_repository_grant() {
    let mut request = json!({
        "id": "p",
        "state": "pending",
        "chat_id": "c",
        "repository": "example/desktop",
        "branch": "fix/gates",
        "base_branch": "main",
        "head_sha": "abc",
        "title": "Fix gate override",
        "commits": [{}],
        "files": [{}],
        "gate_report": {
            "status": "failed",
            "verdict": "failed",
            "require_override": true,
            "failed_count": 1,
            "head_sha": "abc",
            "checks": [
                {"id": "no_secrets_and_patterns", "name": "No secrets", "status": "failed", "outcome": "fail"}
            ]
        }
    });
    let t = ticket(Push, request.clone());
    assert!(t.post("c", Approve, "").is_none());
    assert!(t.post("c", AlwaysPush, "").is_none());
    assert_eq!(
        t.post("c", OverridePush, ""),
        Some((
            "/api/v1/push-requests/p".into(),
            Some(json!({"decision": "push", "override_gates": true}))
        ))
    );
    let prompt = push::review(&request, "override").unwrap();
    for part in [
        "This push only",
        "Overrides failed PR quality gates",
        "Secrets scan failed",
        "Failed checks: No secrets",
    ] {
        assert!(prompt.contains(part), "{prompt}");
    }
    assert!(push::review(&request, "push").is_none());
    assert!(push::review(&request, "always").is_none());

    // Stale gate report on a different commit cannot be overridden.
    request["gate_report"]["head_sha"] = json!("old");
    assert!(
        ticket(Push, request.clone())
            .post("c", OverridePush, "")
            .is_none()
    );

    let mut cards = Cards::default();
    request["state"] = json!("pushed");
    request["decided_at"] = json!("2026-12-17T00:00:00Z");
    cards.push_choices.insert("p".into(), OverridePush);
    assert!(
        cards
            .push_receipt(&request)
            .unwrap()
            .contains("Once (gates overridden)")
    );
    assert_eq!(
        cards.decision_summary(&request).unwrap().0,
        "Allowed once (override)"
    );
}

#[cfg(feature = "snapshots")]
#[gpui::test]
fn inconclusive_and_failed_gates_override_once_via_confirmation(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    for (gate_report, confirm_label) in [
        (
            json!({
                "status": "failed",
                "verdict": "inconclusive",
                "require_override": true,
                "failed_count": 0,
                "error_count": 2,
                "checks": [
                    {"id": "build", "name": "Build & typecheck", "status": "failed", "outcome": "error"},
                    {"id": "tests", "name": "Tests", "status": "failed", "outcome": "error"}
                ]
            }),
            "Proceed once",
        ),
        (
            json!({
                "status": "failed",
                "verdict": "failed",
                "require_override": true,
                "failed_count": 1,
                "error_count": 0,
                "checks": [
                    {"id": "lint", "name": "Lint & format", "status": "failed", "outcome": "fail"}
                ]
            }),
            "Override & push once",
        ),
    ] {
        let mut requests = None;
        let handle = cx.open_window(size(px(900.), px(850.)), |w, cx| {
            let view = cx.new(|cx| {
                let mut ws = Workspace::new(w, cx);
                let d = &mut ws.pages[0];
                d.existing = Some("review".into());
                d.page.messages.clear();
                d.items.clear();
                d.meta.clear();
                d.proposals.push_sample();
                let request = &mut d.proposals.rows.get_mut(&Push).unwrap()[0];
                let mut report = gate_report.clone();
                report["head_sha"] = request["head_sha"].clone();
                request["gate_report"] = report;
                let (client, rx) = crate::live::review_fixture(cx, json!({"requests": [request]}));
                ws.client = Some(client);
                requests = Some(rx);
                ws
            });
            gpui_component::Root::new(view, w, cx)
        });
        let mut ui = VisualTestContext::from_window(handle.into(), cx);
        ui.run_until_parked();
        let requests = requests.unwrap();
        assert!(ui.debug_bounds("Push-Approve").is_none());
        assert!(ui.debug_bounds("Push-AlwaysPush").is_none());
        let btn = ui
            .debug_bounds("Push-OverridePush")
            .expect("override button missing");
        ui.simulate_click(btn.center(), Default::default());
        ui.run_until_parked();
        assert!(ui.has_pending_prompt());
        assert!(requests.is_empty());
        ui.simulate_prompt_answer(confirm_label);
        ui.run_until_parked();
        assert_eq!(
            requests.try_recv().unwrap(),
            (
                "/api/v1/push-requests/push-1".into(),
                json!({"decision": "push", "override_gates": true})
            )
        );
        assert!(requests.is_empty());
    }
}

pub(super) fn wisp_card() -> Value {
    json!({"id":"watch","chat_id":"c","status":"pending","mode":"contract","draft_contract":{
        "title":"Watch my pull requests","lifetime":"standing","criteria":[],
        "notify_policy":{"text":"Only when a build fails twice"},
        "budget_period":"week","worker_speed":"fast",
        "wake_sources":[{"kind":"trigger","trigger_kind":"pr_event","filter":{"event_type":"ci_failed"}}],
        "needs_setup":["Connect GitHub"],"ambiguities":["All repositories"],"side_effects":["Post a comment"]
    }})
}

#[test]
fn wisp_review_does_not_require_an_end_state() {
    let mut t = Ticket {
        kind: Goal,
        rows: Goal.rows("c", json!({"proposals":[wisp_card()]})).unwrap(),
    };
    let posted = t.post("c", Approve, "").unwrap().1.unwrap();
    assert_eq!(posted["criteria"], json!([]));
    assert_eq!(posted["max_spend_usd"], 2);
    assert_eq!(
        posted["wake_sources"],
        wisp_card()["draft_contract"]["wake_sources"]
    );
    assert_eq!(posted["proposal_id"], "watch");
    assert_eq!(
        posted["notify_policy"]["text"],
        "Only when a build fails twice"
    );
    assert_eq!(ui::label(&t, Approve), "Release background task");
    let contract = &mut t.rows[0]["draft_contract"];
    contract["max_spend_usd"] = json!(0);
    assert!(t.post("c", Approve, "").is_none());
    t.rows[0]["draft_contract"]["max_spend_usd"] = json!(2);
    t.rows[0]["draft_contract"]["notify_policy"] = json!({"text":" "});
    assert!(t.post("c", Approve, "").is_none());
    t.rows[0]["draft_contract"]["lifetime"] = json!("bounded");
    assert!(t.post("c", Approve, "").is_none());
    let goal = uuid::Uuid::new_v4();
    t.rows[0]["draft_contract"] = json!({"updates_goal_id":goal,"lifetime":"standing","title":"Build watch","notify_policy":"Only failed builds"});
    let (path, body) = t.post("c", Approve, "").unwrap();
    assert!(path.ends_with(&format!("persona-tasks/{goal}/contract")));
    assert_eq!(body.unwrap(), json!({"proposal_id":"watch"}));
    assert_eq!(ui::label(&t, Approve), "Apply changes");
}
#[cfg(feature = "snapshots")]
#[gpui::test]
fn wisp_review_requires_confirmation_before_the_first_wake(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let mut requests = None;
    let handle = cx.open_window(size(px(760.), px(1100.)), |w, cx| {
        let view = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.inspector = false;
            ws.hub.appearance.still = true;
            let doc = &mut ws.pages[0];
            doc.existing = Some("c".into());
            doc.page.messages.clear();
            doc.proposals.chat = "c".into();
            let response = json!({"proposals":[wisp_card()]});
            doc.proposals.receive(Goal, Some(response.clone()));
            let (client, rx) = crate::live::review_fixture_with(cx, move |path| {
                if path == "/api/v1/chats/c/goal" {
                    response.clone()
                } else {
                    json!({})
                }
            });
            ws.client = Some(client);
            requests = Some(rx);
            ws
        });
        gpui_component::Root::new(view, w, cx)
    });
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    let requests = requests.unwrap();
    let click = |ui: &mut VisualTestContext, name: &'static str| {
        let point = ui.debug_bounds(name).expect(name).center();
        ui.simulate_click(point, Default::default());
        ui.run_until_parked();
    };
    assert!(ui.debug_bounds("Goal-Approve").is_none());
    assert!(!ui.has_pending_prompt());
    click(&mut ui, "Goal-details");
    click(&mut ui, "Goal-Approve");
    assert!(ui.has_pending_prompt());
    ui.simulate_prompt_answer("Cancel");
    ui.run_until_parked();
    assert!(requests.is_empty());
    click(&mut ui, "Goal-Approve");
    ui.simulate_prompt_answer("Release background task");
    ui.run_until_parked();
    let (path, posted) = requests.try_recv().unwrap();
    assert_eq!(path, "/api/v1/chats/c/goals");
    assert_eq!(posted["lifetime"], "standing");
    assert_eq!(posted["criteria"], json!([]));
    assert_eq!(posted["proposal_id"], "watch");
    assert!(requests.is_empty());
}
