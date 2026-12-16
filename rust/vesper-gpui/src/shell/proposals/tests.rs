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
        Some(json!({"decision":"chat"}))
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

#[cfg(feature = "snapshots")]
#[gpui::test]
fn chat_without_reply_loads_and_reviews_skill(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let mut requests = None;
    let handle=cx.open_window(size(px(1100.),px(900.)),|w,cx|{
 let mut sample=Cards::default();
 sample.skill_sample(false);
 let (client,rx)=crate::live::review_fixture(cx,json!({"proposals":sample.rows[&Skill],"requests":[],"audio":[],"videos":[],"runs":[],"jobs":[]}));
 requests=Some(rx);
 let view=cx.new(|cx|{
 let mut ws=Workspace::new(w,cx);
 ws.client=Some(client);
 let d=&mut ws.pages[0];
 d.existing=Some("review".into());
 d.page.messages.clear();
 d.items.clear();d.meta.clear();
 ws.sync_cards(0,w,cx);
 ws
 });
 gpui_component::Root::new(view,w,cx)
 });
    let requests = requests.unwrap();
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    visual.run_until_parked();
    visual.update(|w, _| w.activate_window());
    visual.run_until_parked();
    assert!(visual.update(|w, _| w.is_window_active()));
    let bounds = visual
        .debug_bounds("Skill-Approve")
        .expect("skill card missing");
    visual.simulate_click(bounds.center(), Default::default());
    visual.run_until_parked();
    assert!(requests.is_empty());
    assert!(visual.has_pending_prompt());
    visual.simulate_prompt_answer("Confirm");
    visual.run_until_parked();
    assert_eq!(
        requests.try_recv().unwrap(),
        (
            "/api/v1/skill-proposals/skill-1/approve".into(),
            Value::Null
        )
    );
    assert!(requests.is_empty());
}
