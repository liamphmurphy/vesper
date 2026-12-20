use super::*;
use crate::agents::store::{CreateAgentParams, create_agent};
use serde_json::json;
use sqlx::PgPool;
use vesper_db::testdb;

struct Env {
    _db: testdb::TestDb,
    pool: PgPool,
    ws: Uuid,
    me: Uuid,
    agent: Uuid,
}

async fn env() -> Option<Env> {
    let db = match testdb::new().await {
        Ok(db) => db,
        Err(e) if e.is_skip() => return None,
        Err(e) => panic!("{e}"),
    };
    let pool = db.pool.clone();
    vesper_db::seed::run(&pool, &vesper_db::seed::Options::default(), |p| {
        Ok::<_, std::convert::Infallible>(p.to_string())
    })
    .await
    .unwrap();
    let me = vesper_db::identity::get_local_user(&pool)
        .await
        .unwrap()
        .unwrap();
    let agent = create_agent(
        &pool,
        &CreateAgentParams {
            workspace_id: me.workspace_id,
            name: "Worker".into(),
            handle: "worker".into(),
            role: "engineer".into(),
            model: "sonnet".into(),
            status: "idle".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    Some(Env {
        _db: db,
        pool,
        ws: me.workspace_id,
        me: me.id,
        agent: agent.id,
    })
}

impl Env {
    async fn run(&self, purpose: &str, mode: &str, spec: serde_json::Value) -> Run {
        create_run(
            &self.pool,
            &CreateRunParams {
                workspace_id: self.ws,
                agent_id: self.agent,
                mode: mode.into(),
                state: "running".into(),
                resolved_spec: spec,
                definition_version_id: None,
                harness: "claude-code".into(),
                model: "sonnet".into(),
                purpose: purpose.into(),
            },
        )
        .await
        .unwrap()
        .unwrap()
    }

    async fn chat(&self, current_run: Option<Uuid>, title: &str) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO chat_sessions (workspace_id, created_by, agent_id, harness, model, current_run_id, title)
             VALUES ($1, $2, $3, 'claude-code', 'sonnet', $4, $5) RETURNING id",
        )
        .bind(self.ws)
        .bind(self.me)
        .bind(self.agent)
        .bind(current_run)
        .bind(title)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    async fn message(&self, chat: Uuid, seq: i64, run: Uuid) {
        sqlx::query(
            "INSERT INTO chat_messages (session_id, seq, role, body_md, run_id) VALUES ($1, $2, 'assistant', 'hi', $3)",
        )
        .bind(chat)
        .bind(seq)
        .bind(run)
        .execute(&self.pool)
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn run_lifecycle_and_settings() {
    let Some(e) = env().await else { return };
    let pool = &e.pool;

    let chat_run = e.run("chat", "managed", json!({"model": "sonnet"})).await;
    let wf_run = e.run("workflow", "managed", json!({})).await;
    assert_eq!(chat_run.state, "running");
    assert_eq!(chat_run.purpose, "chat");

    let got = get_run(pool, chat_run.id, e.ws).await.unwrap().unwrap();
    assert_eq!(got, chat_run);
    assert!(
        get_run(pool, chat_run.id, Uuid::new_v4())
            .await
            .unwrap()
            .is_none()
    );
    let mut tx = pool.begin().await.unwrap();
    let locked = lock_run(&mut *tx, wf_run.id).await.unwrap().unwrap();
    assert_eq!(locked.id, wf_run.id);
    tx.commit().await.unwrap();

    let active: Vec<_> = active_runs_for_agent(pool, e.agent)
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(active, vec![chat_run.id, wf_run.id]);

    let mut params = ListRunsParams {
        workspace_id: e.ws,
        states: vec!["running".into()],
        ..Default::default()
    };
    assert_eq!(list_runs(pool, &params).await.unwrap().len(), 2);
    params.hide_chat = true;
    let ids: Vec<_> = list_runs(pool, &params)
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(ids, vec![wf_run.id]);
    params.hide_chat = false;
    params.purpose = Some("chat".into());
    params.agent_id = Some(e.agent);
    let ids: Vec<_> = list_runs(pool, &params)
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(ids, vec![chat_run.id]);
    params.skip = 1;
    assert!(list_runs(pool, &params).await.unwrap().is_empty());

    // `exclude_idle_chat` keeps working chat/coordinator runs while filtering out warm idle segments.
    let idle_chat_params = ListRunsParams {
        workspace_id: e.ws,
        states: vec!["running".into(), "waiting".into()],
        hide_chat: false,
        exclude_idle_chat: true,
        ..Default::default()
    };
    let ids: Vec<_> = list_runs(pool, &idle_chat_params)
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert!(ids.contains(&chat_run.id));
    set_run_state(pool, chat_run.id, "waiting", Some("human_reply"), None)
        .await
        .unwrap()
        .unwrap();
    let ids_after_idle: Vec<_> = list_runs(pool, &idle_chat_params)
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert!(!ids_after_idle.contains(&chat_run.id));
    set_run_state(pool, chat_run.id, "running", None, None)
        .await
        .unwrap()
        .unwrap();

    let waiting = set_run_state(pool, wf_run.id, "waiting", Some("mockup_review"), None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(waiting.wait_reason.as_deref(), Some("mockup_review"));
    assert!(waiting.ended_at.is_none());
    let mockups: Vec<_> = list_mockup_waiting_runs(pool, e.ws)
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(mockups, vec![wf_run.id]);
    let done = set_run_state(pool, wf_run.id, "completed", None, Some("success"))
        .await
        .unwrap()
        .unwrap();
    assert!(done.ended_at.is_some());
    assert_eq!(done.outcome.as_deref(), Some("success"));
    let kept = set_run_state(pool, wf_run.id, "completed", None, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(kept.outcome.as_deref(), Some("success"));
    assert_eq!(active_runs_for_agent(pool, e.agent).await.unwrap().len(), 1);

    let used = add_run_usage(
        pool,
        &AddRunUsageParams {
            id: chat_run.id,
            tool_calls: 2,
            input_tokens: 100,
            output_tokens: 50,
            cost_usd_micros: 1500,
            cost_source: Some("harness".into()),
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        (
            used.tool_calls,
            used.input_tokens,
            used.output_tokens,
            used.cost_usd_micros
        ),
        (2, 100, 50, 1500)
    );
    assert_eq!(used.cost_source.as_deref(), Some("harness"));
    let used = add_run_usage(
        pool,
        &AddRunUsageParams {
            id: chat_run.id,
            tool_calls: 1,
            input_tokens: 1,
            output_tokens: 1,
            cost_usd_micros: 0,
            cost_source: Some("unknown".into()),
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(used.tool_calls, 3);
    assert_eq!(used.cost_source.as_deref(), Some("partial"));

    add_run_timing(pool, chat_run.id, 30, 70).await.unwrap();
    add_run_timing(pool, chat_run.id, 5, 0).await.unwrap();

    set_run_spec(pool, &json!({"model": "sonnet", "x": 1}), chat_run.id)
        .await
        .unwrap();
    set_run_model(pool, "opus", chat_run.id).await.unwrap();
    set_run_effort(pool, "high", chat_run.id).await.unwrap();
    let r = get_run(pool, chat_run.id, e.ws).await.unwrap().unwrap();
    assert_eq!((r.setup_ms, r.harness_ms), (Some(35), Some(70)));
    assert_eq!(r.model, "opus");
    assert_eq!(
        r.resolved_spec,
        json!({"model": "opus", "x": 1, "harness_options": {"effort": "high"}})
    );
    set_run_effort(pool, "", chat_run.id).await.unwrap();
    set_run_chat_tools(
        pool,
        &["send_message".into(), "fetch_url".into()],
        chat_run.id,
    )
    .await
    .unwrap();
    let r = get_run(pool, chat_run.id, e.ws).await.unwrap().unwrap();
    assert_eq!(
        r.resolved_spec,
        json!({"model": "opus", "x": 1, "harness_options": {}})
    );
    assert_eq!(
        r.chat_tool_names,
        Some(vec!["send_message".to_string(), "fetch_url".to_string()])
    );

    set_agent_status(pool, e.agent, "running").await.unwrap();
    let status: String = sqlx::query_scalar("SELECT status FROM agents WHERE id = $1")
        .bind(e.agent)
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(status, "running");
}

#[tokio::test]
async fn turns_and_events() {
    let Some(e) = env().await else { return };
    let pool = &e.pool;
    let run = e
        .run(
            "chat",
            "managed",
            json!({"harness_options": {"effort": "medium"}}),
        )
        .await;

    let t1 = start_turn(pool, run.id, "start", "go", Some("high"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!((t1.seq, t1.status.as_str()), (1, "pending"));
    assert_eq!(t1.effort.as_deref(), Some("medium"));
    assert_eq!(t1.effort_level.as_deref(), Some("high"));
    end_open_turn(pool, run.id, Some(0)).await.unwrap();
    let t2 = start_turn(pool, run.id, "resume", "more", None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(t2.seq, 2);
    assert_eq!(t2.effort_level.as_deref(), Some("high"));
    let t3 = start_turn(pool, run.id, "comment", "hey", None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(t3.effort_level, None);
    end_open_turn(pool, run.id, None).await.unwrap();
    mark_turn_spoken(pool, t2.id).await.unwrap();
    set_turn_effort_reasons(pool, t3.id, &["long prompt".into()])
        .await
        .unwrap();

    let turns = list_turns(pool, run.id).await.unwrap();
    assert_eq!(turns.len(), 3);
    assert_eq!(turns[0].exit_code, Some(0));
    assert!(turns.iter().all(|t| t.ended_at.is_some()));
    assert!(turns[1].spoken);
    assert_eq!(turns[2].effort_reasons, vec!["long prompt".to_string()]);
    assert_eq!(
        recent_run_turn_triggers(pool, run.id, 2).await.unwrap(),
        vec!["resume".to_string(), "start".to_string()]
    );

    let unmanaged = e.run("chat", "unmanaged", json!({})).await;
    let u = start_turn(pool, unmanaged.id, "start", "x", None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(u.status, "done");
    assert_eq!(u.effort, None);

    // Cache usage: an explicit cache report and a legacy harness counter.
    sqlx::query("UPDATE run_turns SET usage = $2 WHERE id = $1")
        .bind(t1.id)
        .bind(json!({"input_tokens": 100, "cached_tokens": 40, "cache_reported_input_tokens": 80}))
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("UPDATE run_turns SET usage = $2 WHERE id = $1")
        .bind(t2.id)
        .bind(json!({"input_tokens": 10, "cached_tokens": 30, "cost_source": "harness"}))
        .execute(pool)
        .await
        .unwrap();
    let cache = cache_usage_for_runs(pool, &[run.id, unmanaged.id])
        .await
        .unwrap();
    let mine = cache.iter().find(|c| c.run_id == run.id).unwrap();
    assert_eq!(
        (mine.cached_input_tokens, mine.reported_input_tokens),
        (40 + 10, 80 + 10)
    );
    let other = cache.iter().find(|c| c.run_id == unmanaged.id).unwrap();
    assert_eq!(
        (other.cached_input_tokens, other.reported_input_tokens),
        (0, 0)
    );

    let start = chrono::Utc::now() - chrono::Duration::minutes(1);
    add_run_event(
        pool,
        run.id,
        "lifecycle",
        &json!({"state": "setup", "context_tokens": 1200, "instruction_bytes": 300}),
    )
    .await
    .unwrap();
    add_run_events(
        pool,
        run.id,
        &[
            "tool_call".into(),
            "tool_result".into(),
            "tool_call".into(),
            "message".into(),
        ],
        &[
            json!({"id": "c1", "tool": "Bash", "input": {"command": "ls"}}).to_string(),
            json!({"id": "c1", "tool": "Bash"}).to_string(),
            json!({"id": "c2", "tool": "Read", "subagent": true}).to_string(),
            json!({"text": "ok"}).to_string(),
        ],
    )
    .await
    .unwrap();
    add_run_event(
        pool,
        run.id,
        "lifecycle",
        &json!({"state": "completed", "verdict": "approve"}),
    )
    .await
    .unwrap();

    let all = list_run_events(pool, run.id, 0).await.unwrap();
    let types: Vec<_> = all.iter().map(|e| e.r#type.as_str()).collect();
    assert_eq!(
        types,
        vec![
            "lifecycle",
            "tool_call",
            "tool_result",
            "tool_call",
            "message",
            "lifecycle"
        ]
    );
    assert!(all.windows(2).all(|w| w[0].seq < w[1].seq));
    let after = list_run_events(pool, run.id, all[3].seq).await.unwrap();
    assert_eq!(after.len(), 2);
    assert_eq!(list_latest_run_events(pool, run.id).await.unwrap(), all);
    assert_eq!(
        list_run_events_since(pool, run.id, start).await.unwrap(),
        all
    );
    assert!(
        list_run_events_since(
            pool,
            run.id,
            chrono::Utc::now() + chrono::Duration::minutes(1)
        )
        .await
        .unwrap()
        .is_empty()
    );

    let eff = run_efficiency_events(pool, run.id).await.unwrap();
    assert_eq!(eff.len(), 4);
    assert_eq!(eff[0].state, "setup");
    assert_eq!(
        (eff[0].context_tokens, eff[0].instruction_bytes),
        (1200, 300)
    );
    assert_eq!(
        (
            eff[1].call_id.as_str(),
            eff[1].tool.as_str(),
            eff[1].command.as_str()
        ),
        ("c1", "Bash", "ls")
    );
    assert_eq!(eff[2].r#type, "tool_result");
    assert_eq!(eff[3].state, "completed");

    assert_eq!(
        run_verdict(pool, run.id).await.unwrap().as_deref(),
        Some("approve")
    );
    assert_eq!(run_verdict(pool, unmanaged.id).await.unwrap(), None);
}

#[tokio::test]
async fn windowed_events_keep_subagent_lifecycle_past_the_cap() {
    let Some(e) = env().await else { return };
    let pool = &e.pool;
    let run = e.run("chat", "managed", json!({})).await;
    let start = chrono::Utc::now() - chrono::Duration::minutes(1);

    // An early wave, then enough parent activity to push it out of the newest 1000.
    let early =
        |state: &str| json!({"subagent": true, "subagent_id": "job-1", "state": state}).to_string();
    add_run_events(
        pool,
        run.id,
        &[
            "lifecycle".into(),
            "lifecycle".into(),
            "tool_call".into(),
            "lifecycle".into(),
            "lifecycle".into(),
        ],
        &[
            json!({"state": "setup"}).to_string(),
            early("subagent_queued"),
            json!({"subagent": true, "subagent_id": "job-1", "id": "s1", "tool": "Read"})
                .to_string(),
            early("subagent_finished"),
            json!({"state": "subagent_like_but_not", "subagent": true}).to_string(),
        ],
    )
    .await
    .unwrap();
    let after_early: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(
        "SELECT max(at) + interval '1 microsecond' FROM run_events WHERE run_id = $1",
    )
    .bind(run.id)
    .fetch_one(pool)
    .await
    .unwrap();
    let filler: Vec<String> = (0..1000)
        .map(|i| json!({"id": format!("c{i}"), "tool": "Bash"}).to_string())
        .collect();
    add_run_events(pool, run.id, &vec!["tool_call".to_string(); 1000], &filler)
        .await
        .unwrap();

    for (label, got) in [
        (
            "latest",
            list_latest_run_events(pool, run.id).await.unwrap(),
        ),
        (
            "since",
            list_run_events_since(pool, run.id, start).await.unwrap(),
        ),
    ] {
        assert_eq!(
            got.len(),
            1002,
            "{label}: newest 1000 plus the early lane's lifecycle"
        );
        assert!(
            got.windows(2).all(|w| w[0].seq < w[1].seq),
            "{label}: in order"
        );
        let states: Vec<_> = got[..2]
            .iter()
            .map(|ev| ev.payload["state"].as_str().unwrap_or_default())
            .collect();
        assert_eq!(states, ["subagent_queued", "subagent_finished"], "{label}");
        assert!(
            got[2..].iter().all(|ev| ev.r#type == "tool_call"),
            "{label}"
        );
    }

    // A later turn's window leaves out lifecycle from before it.
    let later = list_run_events_since(pool, run.id, after_early)
        .await
        .unwrap();
    assert_eq!(later.len(), 1000);
    assert!(later.iter().all(|ev| ev.r#type == "tool_call"));
}

#[tokio::test]
async fn approvals() {
    let Some(e) = env().await else { return };
    let pool = &e.pool;
    let run = e.run("chat", "managed", json!({})).await;
    let chat = e.chat(Some(run.id), "Chat").await;

    let new = |summary: &str| CreateApprovalParams {
        workspace_id: e.ws,
        run_id: run.id,
        agent_id: e.agent,
        scope: "secrets".into(),
        action_summary: summary.into(),
        action_detail: json!({"secret": "GH"}),
        risk_summary: "reads a secret".into(),
        chat_id: Some(chat),
    };
    let a = create_approval(pool, &new("use GH"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(a.state, "pending");
    assert_eq!(a.chat_id, Some(chat));
    assert_eq!(a.action_detail, json!({"secret": "GH"}));
    let b = create_approval(pool, &new("use NPM"))
        .await
        .unwrap()
        .unwrap();
    let c = create_approval(pool, &new("use AWS"))
        .await
        .unwrap()
        .unwrap();

    assert_eq!(
        get_approval(pool, a.id, e.ws).await.unwrap(),
        Some(a.clone())
    );
    assert!(
        get_approval(pool, a.id, Uuid::new_v4())
            .await
            .unwrap()
            .is_none()
    );
    let mut tx = pool.begin().await.unwrap();
    assert_eq!(
        lock_approval(&mut *tx, a.id, e.ws)
            .await
            .unwrap()
            .map(|x| x.id),
        Some(a.id)
    );
    tx.commit().await.unwrap();
    assert_eq!(count_pending_approvals(pool, e.ws).await.unwrap(), Some(3));
    let ids: Vec<_> = list_approvals_for_run(pool, run.id)
        .await
        .unwrap()
        .into_iter()
        .map(|x| x.id)
        .collect();
    assert_eq!(ids, vec![a.id, b.id, c.id]);
    assert_eq!(
        list_pending_approvals_for_chat(pool, chat)
            .await
            .unwrap()
            .len(),
        3
    );

    let before = chrono::Utc::now() - chrono::Duration::minutes(1);
    let decided = decide_approval(pool, a.id, "approved", Some(e.me), "ok")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(decided.state, "approved");
    assert_eq!(decided.decided_by_user_id, Some(e.me));
    assert_eq!(decided.decision_note, "ok");
    assert!(
        decide_approval(pool, a.id, "denied", None, "")
            .await
            .unwrap()
            .is_none()
    );
    let since = decided_approvals_since(pool, run.id, Some(before))
        .await
        .unwrap();
    assert_eq!(since.len(), 1);
    assert!(
        decided_approvals_since(pool, run.id, None)
            .await
            .unwrap()
            .is_empty()
    );

    let claimed = claim_approval_execution(pool, a.id, run.id)
        .await
        .unwrap()
        .unwrap();
    assert!(claimed.executed_at.is_some());
    assert!(
        claim_approval_execution(pool, a.id, run.id)
            .await
            .unwrap()
            .is_none()
    );
    release_approval_execution(pool, a.id).await.unwrap();
    let marked = mark_approval_executed(pool, a.id, Some(&json!({"status": 200})))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(marked.result, Some(json!({"status": 200})));
    assert!(
        mark_approval_executed(pool, a.id, None)
            .await
            .unwrap()
            .is_none()
    );
    set_approval_result(pool, a.id, Some(&json!({"status": 500})))
        .await
        .unwrap();
    // A result means it ran: release is a no-op.
    release_approval_execution(pool, a.id).await.unwrap();
    let got = get_approval(pool, a.id, e.ws).await.unwrap().unwrap();
    assert_eq!(got.result, Some(json!({"status": 500})));
    assert!(got.executed_at.is_some());

    expire_approval_by_id(pool, b.id).await.unwrap();
    expire_approval_by_id(pool, a.id).await.unwrap();
    assert_eq!(count_pending_approvals(pool, e.ws).await.unwrap(), Some(1));
    expire_run_approvals(pool, run.id).await.unwrap();
    assert_eq!(count_pending_approvals(pool, e.ws).await.unwrap(), Some(0));
    let states: Vec<_> = list_approvals_for_run(pool, run.id)
        .await
        .unwrap()
        .into_iter()
        .map(|x| x.state)
        .collect();
    assert_eq!(states, vec!["approved", "expired", "expired"]);
    assert!(
        list_pending_approvals_for_chat(pool, chat)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn run_origins() {
    let Some(e) = env().await else { return };
    let pool = &e.pool;
    let current = e.run("chat", "managed", json!({})).await;
    let earlier = e.run("chat", "managed", json!({})).await;
    let research = e.run("research", "managed", json!({})).await;
    let learning = e.run("learning", "managed", json!({})).await;
    let workflow = e.run("workflow", "managed", json!({})).await;
    let chat = e.chat(Some(current.id), "My chat").await;
    e.message(chat, 1, earlier.id).await;
    e.message(chat, 2, current.id).await;

    assert_eq!(
        chat_session_of_run(pool, current.id)
            .await
            .unwrap()
            .map(|c| c.id),
        Some(chat)
    );
    assert_eq!(
        chat_session_of_run(pool, earlier.id)
            .await
            .unwrap()
            .map(|c| c.title),
        Some("My chat".into())
    );
    assert!(
        chat_session_of_run(pool, workflow.id)
            .await
            .unwrap()
            .is_none()
    );
    let mut of = chat_sessions_of_runs(pool, &[current.id, earlier.id, workflow.id])
        .await
        .unwrap();
    of.sort_by_key(|r| r.run_id);
    let mut want = vec![
        ChatSessionsOfRunsRow {
            run_id: current.id,
            chat_id: chat,
            title: "My chat".into(),
        },
        ChatSessionsOfRunsRow {
            run_id: earlier.id,
            chat_id: chat,
            title: "My chat".into(),
        },
    ];
    want.sort_by_key(|r| r.run_id);
    assert_eq!(of, want);

    let job: Uuid = sqlx::query_scalar(
        "INSERT INTO research_jobs (workspace_id, chat_id, user_id, title, max_sources, max_minutes)
         VALUES ($1, $2, $3, 'Rust async', 10, 10) RETURNING id",
    )
    .bind(e.ws)
    .bind(chat)
    .bind(e.me)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO research_tasks (job_id, run_id, seq, label, question) VALUES ($1, $2, 1, 'a', 'q')",
    )
    .bind(job)
    .bind(research.id)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(
        research_runs_meta(pool, &[research.id, current.id])
            .await
            .unwrap(),
        vec![ResearchRunsMetaRow {
            run_id: research.id,
            chat_id: chat,
            title: "Rust async".into(),
        }]
    );

    let course: Uuid = sqlx::query_scalar(
        "INSERT INTO learning_courses (workspace_id, user_id, chat_id, topic, level, minutes_budget)
         VALUES ($1, $2, $3, 'Lifetimes', 'new', 30) RETURNING id",
    )
    .bind(e.ws)
    .bind(e.me)
    .bind(chat)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO learning_runs (run_id, course_id, role) VALUES ($1, $2, 'author')")
        .bind(learning.id)
        .bind(course)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        learning_runs_meta(pool, &[learning.id]).await.unwrap(),
        vec![LearningRunsMetaRow {
            run_id: learning.id,
            title: "Lifetimes".into(),
        }]
    );

    let wf_run: Uuid = sqlx::query_scalar(
        "INSERT INTO workflow_runs (workspace_id, user_id, chat_id, name, version, graph, input)
         VALUES ($1, $2, $3, 'Nightly', 1, '{}', '') RETURNING id",
    )
    .bind(e.ws)
    .bind(e.me)
    .bind(chat)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO workflow_steps (run_id, node_id, attempt, state, agent_run_id) VALUES ($1, 'n1', 1, 'running', $2)",
    )
    .bind(wf_run)
    .bind(workflow.id)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(
        workflow_runs_meta(pool, &[workflow.id, learning.id])
            .await
            .unwrap(),
        vec![WorkflowRunsMetaRow {
            run_id: workflow.id,
            chat_id: chat,
            title: "Nightly".into(),
        }]
    );
}

#[tokio::test]
async fn list_turn_timings_scopes_filters_and_summarizes() {
    let Some(e) = env().await else { return };
    let pool = &e.pool;

    let other_user: Uuid = sqlx::query_scalar(
        "INSERT INTO users (workspace_id, name, email, initials, password_hash) \
         VALUES ($1, 'Other', 'other-timings@example.com', 'OT', '') RETURNING id",
    )
    .bind(e.ws)
    .fetch_one(pool)
    .await
    .unwrap();
    let other_ws: Uuid = sqlx::query_scalar(
        "INSERT INTO workspaces (name, slug) VALUES ('Other WS', 'other-ws-timings') RETURNING id",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    let other_ws_user: Uuid = sqlx::query_scalar(
        "INSERT INTO users (workspace_id, name, email, initials, password_hash) \
         VALUES ($1, 'Foreign', 'foreign-timings@example.com', 'FO', '') RETURNING id",
    )
    .bind(other_ws)
    .fetch_one(pool)
    .await
    .unwrap();
    let other_ws_agent: Uuid = sqlx::query_scalar(
        "INSERT INTO agents (workspace_id, name, handle, kind) \
         VALUES ($1, 'Foreign Agent', 'foreign-agent-timings', 'assistant') RETURNING id",
    )
    .bind(other_ws)
    .fetch_one(pool)
    .await
    .unwrap();

    let iris_id: Uuid = sqlx::query_scalar(
        "INSERT INTO personas (workspace_id, user_id, name) VALUES ($1, $2, 'Iris') RETURNING id",
    )
    .bind(e.ws)
    .bind(e.me)
    .fetch_one(pool)
    .await
    .unwrap();

    // Owned non-temporary Iris chat with both an older run (via chat_messages)
    // and its current run.
    let old_run = e.run("chat", "managed", json!({})).await;
    let cur_run = e.run("chat", "managed", json!({})).await;
    sqlx::query("UPDATE runs SET assigned_node_id = 'node-a' WHERE id = ANY($1)")
        .bind(&[old_run.id, cur_run.id][..])
        .execute(pool)
        .await
        .unwrap();
    let iris_chat: Uuid = sqlx::query_scalar(
        "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, current_run_id, persona_id) \
         VALUES ($1, 'Iris Latency', $2, $3, 'claude-code', 'sonnet', $4, $5) RETURNING id",
    )
    .bind(e.ws)
    .bind(e.me)
    .bind(e.agent)
    .bind(cur_run.id)
    .bind(iris_id)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO chat_messages (session_id, seq, role, body_md, run_id) \
         VALUES ($1, 1, 'assistant', 'older reply', $2)",
    )
    .bind(iris_chat)
    .bind(old_run.id)
    .execute(pool)
    .await
    .unwrap();

    // Excluded: temporary chat, other user's chat, other workspace's chat.
    let temp_run = e.run("chat", "managed", json!({})).await;
    sqlx::query(
        "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, current_run_id, temporary) \
         VALUES ($1, 'Temp', $2, $3, 'claude-code', 'sonnet', $4, true)",
    )
    .bind(e.ws)
    .bind(e.me)
    .bind(e.agent)
    .bind(temp_run.id)
    .execute(pool)
    .await
    .unwrap();

    let other_user_run = e.run("chat", "managed", json!({})).await;
    sqlx::query(
        "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, current_run_id) \
         VALUES ($1, 'Other User Chat', $2, $3, 'claude-code', 'sonnet', $4)",
    )
    .bind(e.ws)
    .bind(other_user)
    .bind(e.agent)
    .bind(other_user_run.id)
    .execute(pool)
    .await
    .unwrap();

    let foreign_run: Uuid = sqlx::query_scalar(
        "INSERT INTO runs (workspace_id, agent_id, mode, state, purpose, harness, model, resolved_spec) \
         VALUES ($1, $2, 'managed', 'running', 'chat', 'claude-code', 'sonnet', '{}'::jsonb) RETURNING id",
    )
    .bind(other_ws)
    .bind(other_ws_agent)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, current_run_id) \
         VALUES ($1, 'Foreign Chat', $2, $3, 'claude-code', 'sonnet', $4)",
    )
    .bind(other_ws)
    .bind(other_ws_user)
    .bind(other_ws_agent)
    .bind(foreign_run)
    .execute(pool)
    .await
    .unwrap();

    // Non-chat runs: one dispatched by viewer (included), one by other user (excluded).
    let my_research = e.run("research", "managed", json!({})).await;
    let other_research = e.run("research", "managed", json!({})).await;
    sqlx::query("UPDATE runs SET dispatched_by_user_id = $2 WHERE id = $1")
        .bind(my_research.id)
        .bind(e.me)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("UPDATE runs SET dispatched_by_user_id = $2 WHERE id = $1")
        .bind(other_research.id)
        .bind(other_user)
        .execute(pool)
        .await
        .unwrap();

    let timing_event =
        |turn: i64, harness: &str, mode: &str, q: i64, ws_ms: i64, ft: Option<i64>| {
            json!({
                "state": "turn_timing",
                "turn": turn,
                "harness": harness,
                "model": "sonnet",
                "effort": "low",
                "session_mode": mode,
                "warm_session": matches!(mode, "prepared" | "reused"),
                "resume": turn > 1,
                "executor": "node",
                "queue_wait_ms": q,
                "workspace_ms": ws_ms,
                "prepare_ms": 50,
                "spawn_ms": 150,
                "setup_ms": ws_ms + 200,
                "first_text_ms": ft,
                "harness_ms": ft.map(|v| v + 400),
                "node_total_ms": ft.map(|v| ws_ms + 600 + v),
                "total_ms": ft.map(|v| q + ws_ms + 600 + v),
            })
        };

    let mut opening = timing_event(1, "codex", "opened", 100, 1800, Some(1000));
    opening["process_spawn_ms"] = json!(90);
    opening["open_session_ms"] = json!(50);
    opening["initialize_ms"] = json!(12);
    opening["prepare_model_ms"] = json!(10);
    add_run_event(pool, old_run.id, "lifecycle", &opening)
        .await
        .unwrap();
    add_run_event(
        pool,
        cur_run.id,
        "lifecycle",
        &timing_event(2, "claude-code", "prepared", 20, 200, Some(400)),
    )
    .await
    .unwrap();
    add_run_event(
        pool,
        my_research.id,
        "lifecycle",
        &timing_event(1, "antigravity", "one_shot", 50, 500, None),
    )
    .await
    .unwrap();
    // Excluded rows.
    for excluded in [
        temp_run.id,
        other_user_run.id,
        foreign_run,
        other_research.id,
    ] {
        add_run_event(
            pool,
            excluded,
            "lifecycle",
            &timing_event(1, "claude-code", "opened", 10, 10, Some(10)),
        )
        .await
        .unwrap();
    }

    let base = TurnTimingFilter {
        workspace_id: e.ws,
        viewer_user_id: e.me,
        chat_id: None,
        run_id: None,
        persona: None,
        harness: None,
        model: None,
        effort: None,
        session_mode: None,
        node_id: None,
        first_turn_only: false,
        since: None,
        until: None,
        limit: 50,
    };

    let all = list_turn_timings(pool, &base).await.unwrap();
    let run_ids: Vec<Uuid> = all.iter().map(|t| t.run_id).collect();
    assert_eq!(run_ids.len(), 3, "got {run_ids:?}");
    assert!(run_ids.contains(&old_run.id));
    assert!(run_ids.contains(&cur_run.id));
    assert!(run_ids.contains(&my_research.id));

    let summary = summarize_turn_timings(&all);
    assert_eq!(summary.count, 3);
    assert_eq!(summary.warm_count, 1);
    assert_eq!(summary.cold_count, 2);
    assert_eq!(summary.no_text, 1);
    // old_run send_to_first = 100 + 2000 + 1000 = 3100
    // cur_run send_to_first = 20 + 400 + 400 = 820
    assert_eq!(summary.first_text_from_send_p50_ms, Some(1960));
    assert_eq!(summary.first_text_from_send_p95_ms, Some(2986));

    // Case-insensitive persona filter finds both current and older Iris runs.
    let iris = list_turn_timings(
        pool,
        &TurnTimingFilter {
            persona: Some("iris".into()),
            ..base.clone()
        },
    )
    .await
    .unwrap();
    assert_eq!(iris.len(), 2);
    assert!(iris.iter().all(|t| t.persona == "Iris"));

    // chat_id + first_turn_only finds only the older turn-1 run.
    let turn1 = list_turn_timings(
        pool,
        &TurnTimingFilter {
            chat_id: Some(iris_chat),
            first_turn_only: true,
            ..base.clone()
        },
    )
    .await
    .unwrap();
    assert_eq!(turn1.len(), 1);
    assert_eq!(turn1[0].run_id, old_run.id);
    assert_eq!(turn1[0].send_to_first_text_ms, Some(3100));
    assert_eq!(turn1[0].process_spawn_ms, Some(90));
    assert_eq!(turn1[0].open_session_ms, Some(50));
    assert_eq!(turn1[0].initialize_ms, Some(12));
    assert_eq!(turn1[0].prepare_model_ms, Some(10));
    assert!(
        all.iter()
            .filter(|t| t.run_id != old_run.id)
            .all(|t| t.open_session_ms.is_none())
    );
    assert_eq!(turn1[0].node_id.as_deref(), Some("node-a"));

    // Harness and session_mode filters match cleanly.
    let prepared = list_turn_timings(
        pool,
        &TurnTimingFilter {
            harness: Some("claude-code".into()),
            session_mode: Some("prepared".into()),
            ..base
        },
    )
    .await
    .unwrap();
    assert_eq!(prepared.len(), 1);
    assert_eq!(prepared[0].run_id, cur_run.id);
    assert!(prepared[0].warm_session);
}
