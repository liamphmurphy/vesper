use serde_json::json;
use sqlx::PgPool;
use vesper_db::testdb;

use super::*;
use crate::agents::store::{CreateAgentParams, create_agent};
use crate::store::runs::{
    AddRunUsageParams, CreateRunParams, add_run_event, add_run_usage, create_run,
};

struct Env {
    _db: testdb::TestDb,
    pool: PgPool,
    ws: Uuid,
    me: Uuid,
    agent: Uuid,
    persona: Uuid,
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
    let persona = sqlx::query_scalar("SELECT id FROM personas WHERE workspace_id = $1 LIMIT 1")
        .bind(me.workspace_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    Some(Env {
        _db: db,
        pool,
        ws: me.workspace_id,
        me: me.id,
        agent: agent.id,
        persona,
    })
}

impl Env {
    /// A chat run that used `tokens` input and output tokens each.
    async fn run(&self, tokens: i64) -> Uuid {
        let run = create_run(
            &self.pool,
            &CreateRunParams {
                workspace_id: self.ws,
                agent_id: self.agent,
                mode: "managed".into(),
                state: "running".into(),
                resolved_spec: json!({}),
                harness: "claude-code".into(),
                model: "sonnet".into(),
                purpose: "chat".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .unwrap();
        add_run_usage(
            &self.pool,
            &AddRunUsageParams {
                id: run.id,
                input_tokens: tokens,
                output_tokens: tokens,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        run.id
    }

    async fn chat(&self, current_run: Option<Uuid>, persona: Option<Uuid>) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO chat_sessions (workspace_id, created_by, agent_id, harness, model, current_run_id, persona_id, title)
             VALUES ($1, $2, $3, 'claude-code', 'sonnet', $4, $5, 'Thread') RETURNING id",
        )
        .bind(self.ws)
        .bind(self.me)
        .bind(self.agent)
        .bind(current_run)
        .bind(persona)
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

    async fn space(&self) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO chat_spaces (workspace_id, user_id, name) VALUES ($1, $2, 'Port') RETURNING id",
        )
        .bind(self.ws)
        .bind(self.me)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    async fn push_request(&self, chat: Uuid, state: &str, branch: &str, pr_url: Option<&str>) {
        sqlx::query(
            "INSERT INTO push_requests (workspace_id, user_id, chat_id, agent_id, repo_url, branch, title, state, pr_url, pr_state, pr_number)
             VALUES ($1, $2, $3, $4, 'https://example.com/r.git', $5, 'Fix', $6, $7, CASE WHEN $7::text IS NULL THEN NULL ELSE 'open' END, CASE WHEN $7::text IS NULL THEN NULL ELSE 42 END)",
        )
        .bind(self.ws)
        .bind(self.me)
        .bind(chat)
        .bind(self.agent)
        .bind(branch)
        .bind(state)
        .bind(pr_url)
        .execute(&self.pool)
        .await
        .unwrap();
    }

    async fn approval(&self, chat: Uuid, run: Uuid, summary: &str) {
        sqlx::query(
            "INSERT INTO approval_requests (workspace_id, run_id, chat_id, agent_id, scope, action_summary)
             VALUES ($1, $2, $3, $4, 'secrets', $5)",
        )
        .bind(self.ws)
        .bind(run)
        .bind(chat)
        .bind(self.agent)
        .bind(summary)
        .execute(&self.pool)
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn space_coordinator_threads() {
    let Some(e) = env().await else { return };
    let pool = &e.pool;
    let space = e.space().await;
    let coord = e.chat(None, None).await;

    let s = set_chat_space_coordinator(
        pool,
        &SetChatSpaceCoordinatorParams {
            coordinator_chat_id: Some(coord),
            coordinator_default_tier: Some("deep".into()),
            coordinator_thread_budget_tokens: Some(1000),
            coordinator_max_parallel: Some(4),
            id: space,
            workspace_id: e.ws,
            user_id: e.me,
            ..Default::default()
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(s.coordinator_chat_id, Some(coord));
    assert_eq!(s.coordinator_default_tier, "deep");
    assert_eq!(s.coordinator_thread_budget_tokens, Some(1000));
    assert_eq!(s.coordinator_max_parallel, 4);
    // None keeps every setting.
    let kept = set_chat_space_coordinator(
        pool,
        &SetChatSpaceCoordinatorParams {
            id: space,
            workspace_id: e.ws,
            user_id: e.me,
            ..Default::default()
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        (
            kept.coordinator_chat_id,
            kept.coordinator_thread_budget_tokens
        ),
        (Some(coord), Some(1000))
    );
    assert_eq!(
        get_space_by_coordinator_chat_id(pool, Some(coord))
            .await
            .unwrap()
            .map(|s| s.id),
        Some(space)
    );
    let mut tx = pool.begin().await.unwrap();
    assert_eq!(
        lock_chat_space(&mut *tx, space, e.ws, e.me)
            .await
            .unwrap()
            .map(|s| s.id),
        Some(space)
    );
    tx.commit().await.unwrap();
    assert!(
        lock_chat_space(pool, space, e.ws, Uuid::new_v4())
            .await
            .unwrap()
            .is_none()
    );

    let r1 = e.run(10).await;
    let r2 = e.run(100).await;
    let r3 = e.run(1000).await;
    let first = e.chat(Some(r1), Some(e.persona)).await;
    let second = e.chat(Some(r2), None).await;
    e.message(second, 1, r3).await;
    e.push_request(second, "pushed", "old", Some("https://example.com/pr/1"))
        .await;
    e.push_request(second, "pending", "feat/x", None).await;
    e.approval(second, r2, "use GH").await;

    let child = set_chat_session_coordinator_child(
        pool,
        &SetChatSessionCoordinatorChildParams {
            parent_coordinator_chat_id: Some(coord),
            coordinator_state: Some("working".into()),
            coordinator_brief: Some("port runs".into()),
            coordinator_tier: Some("fast".into()),
            token_budget_cap: Some(5000),
            id: first,
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(child.parent_coordinator_chat_id, Some(coord));
    assert_eq!(child.coordinator_brief.as_deref(), Some("port runs"));
    assert_eq!(child.token_budget_cap, Some(5000));
    set_chat_session_coordinator_child(
        pool,
        &SetChatSessionCoordinatorChildParams {
            parent_coordinator_chat_id: Some(coord),
            coordinator_state: Some("waiting_on_you".into()),
            coordinator_tier: Some("auto".into()),
            id: second,
            ..Default::default()
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        count_active_space_coordinator_threads(pool, Some(coord))
            .await
            .unwrap(),
        Some(2)
    );

    let threads = list_space_coordinator_threads(
        pool,
        &ListSpaceCoordinatorThreadsParams {
            coordinator_chat_id: Some(coord),
            states: vec![],
            row_limit: 10,
        },
    )
    .await
    .unwrap();
    // waiting_on_you sorts before working.
    assert_eq!(
        threads.iter().map(|t| t.id).collect::<Vec<_>>(),
        vec![second, first]
    );
    let (t2, t1) = (&threads[0], &threads[1]);
    assert_eq!(t2.pending_approvals, 2);
    assert_eq!(t2.tokens_used, 2 * 100 + 2 * 1000);
    assert_eq!(t2.latest_pr_branch, "feat/x");
    assert_eq!((t2.latest_pr_url.as_str(), t2.latest_pr_number), ("", 0));
    assert_eq!(t2.persona_name, "");
    assert_eq!(t1.pending_approvals, 0);
    assert_eq!(t1.tokens_used, 20);
    assert_eq!(t1.coordinator_tier.as_deref(), Some("fast"));
    assert!(!t1.persona_name.is_empty());
    assert_eq!(t1.latest_pr_branch, "");
    let working = list_space_coordinator_threads(
        pool,
        &ListSpaceCoordinatorThreadsParams {
            coordinator_chat_id: Some(coord),
            states: vec!["working".into()],
            row_limit: 10,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        working.iter().map(|t| t.id).collect::<Vec<_>>(),
        vec![first]
    );

    let resolved = update_chat_session_coordinator_state(
        pool,
        &UpdateChatSessionCoordinatorStateParams {
            coordinator_state: Some("resolved".into()),
            set_resolution_note: true,
            coordinator_resolution_note: Some("merged".into()),
            budget_paused_reason: Some("rate_limit".into()),
            id: first,
            ..Default::default()
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(resolved.coordinator_state.as_deref(), Some("resolved"));
    assert_eq!(
        resolved.coordinator_resolution_note.as_deref(),
        Some("merged")
    );
    assert_eq!(resolved.budget_paused_reason.as_deref(), Some("rate_limit"));
    let cleared = update_chat_session_coordinator_state(
        pool,
        &UpdateChatSessionCoordinatorStateParams {
            coordinator_state: Some("resolved".into()),
            clear_budget_reason: true,
            id: first,
            ..Default::default()
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        cleared.coordinator_resolution_note.as_deref(),
        Some("merged")
    );
    assert_eq!(cleared.budget_paused_reason, None);

    let paused = update_chat_session_coordinator_digest(
        pool,
        Some("paused_budget"),
        Some(&json!({"summary": "half done"})),
        Some("token_cap"),
        second,
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        paused.coordinator_digest,
        Some(json!({"summary": "half done"}))
    );
    assert_eq!(paused.budget_paused_reason.as_deref(), Some("token_cap"));
    let capped = update_chat_session_budget_cap(pool, false, Some(9000), Some("working"), second)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(capped.token_budget_cap, Some(9000));
    assert_eq!(capped.coordinator_state.as_deref(), Some("working"));
    assert_eq!(capped.budget_paused_reason, None);
    let kept = update_chat_session_budget_cap(pool, false, None, Some("working"), second)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(kept.token_budget_cap, Some(9000));
    let uncapped = update_chat_session_budget_cap(pool, true, Some(1), None, second)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(uncapped.token_budget_cap, None);
    assert_eq!(uncapped.coordinator_state, None);
    assert_eq!(
        count_active_space_coordinator_threads(pool, Some(coord))
            .await
            .unwrap(),
        Some(0)
    );

    let cleared = set_chat_space_coordinator(
        pool,
        &SetChatSpaceCoordinatorParams {
            clear_coordinator: true,
            coordinator_chat_id: Some(coord),
            clear_budget: true,
            coordinator_thread_budget_tokens: Some(5),
            id: space,
            workspace_id: e.ws,
            user_id: e.me,
            ..Default::default()
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(cleared.coordinator_chat_id, None);
    assert_eq!(cleared.coordinator_thread_budget_tokens, None);
    assert_eq!(cleared.coordinator_default_tier, "deep");
    assert!(
        get_space_by_coordinator_chat_id(pool, Some(coord))
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn chat_rollups() {
    let Some(e) = env().await else { return };
    let pool = &e.pool;
    let current = e.run(5).await;
    let earlier = e.run(50).await;
    let chat = e.chat(Some(current), None).await;
    e.message(chat, 1, earlier).await;
    let other_run = e.run(7).await;
    let other = e.chat(Some(other_run), None).await;
    let idle = e.chat(None, None).await;

    assert_eq!(chat_total_tokens(pool, chat).await.unwrap(), Some(110));
    assert_eq!(chat_total_tokens(pool, idle).await.unwrap(), Some(0));
    let mut by_chat = chat_tokens_by_chat_ids(pool, &[chat, other, idle])
        .await
        .unwrap();
    by_chat.sort_by_key(|r| r.total_tokens);
    assert_eq!(
        by_chat,
        vec![
            ChatTokensByChatIdsRow {
                chat_id: other,
                total_tokens: 14
            },
            ChatTokensByChatIdsRow {
                chat_id: chat,
                total_tokens: 110
            },
        ]
    );

    add_run_event(pool, current, "tool_call", &json!({"tool": "fetch_url"}))
        .await
        .unwrap();
    add_run_event(pool, earlier, "tool_call", &json!({"tool": "mail_search"}))
        .await
        .unwrap();
    add_run_event(pool, current, "tool_call", &json!({"tool": "Bash"}))
        .await
        .unwrap();
    add_run_event(
        pool,
        current,
        "script",
        &json!({"phase": "finished", "tainted": true, "taint_sources": ["browser_snapshot", "fetch_url"]}),
    )
    .await
    .unwrap();
    add_run_event(
        pool,
        current,
        "script",
        &json!({"phase": "finished", "tainted": false, "taint_sources": ["ignored"]}),
    )
    .await
    .unwrap();
    add_run_event(pool, other_run, "tool_call", &json!({"tool": "WebFetch"}))
        .await
        .unwrap();
    assert_eq!(
        chat_taint_sources(pool, chat).await.unwrap(),
        vec!["browser_snapshot", "fetch_url", "mail_search"]
    );
    assert!(chat_taint_sources(pool, idle).await.unwrap().is_empty());

    e.approval(chat, current, "use GH").await;
    e.push_request(chat, "pending", "feat/y", None).await;
    e.push_request(chat, "pushed", "done", None).await;
    sqlx::query(
        "INSERT INTO vm_dependency_requests (workspace_id, user_id, chat_id, kind, packages, state)
         VALUES ($1, $2, $3, 'nix_packages', ARRAY['jq', 'ripgrep'], 'pending')",
    )
    .bind(e.ws)
    .bind(e.me)
    .bind(chat)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO persona_proposals (chat_id, name, tone, color, state) VALUES ($1, 'Reviewer', 'friendly', '#aabbcc', 'pending')",
    )
    .bind(chat)
    .execute(pool)
    .await
    .unwrap();

    assert_eq!(
        count_pending_chat_approvals(pool, Some(chat))
            .await
            .unwrap(),
        Some(4)
    );
    assert_eq!(
        count_pending_chat_approvals(pool, Some(idle))
            .await
            .unwrap(),
        Some(0)
    );
    let summaries = list_pending_chat_approval_summaries(pool, Some(chat))
        .await
        .unwrap();
    let mut got: Vec<_> = summaries
        .iter()
        .map(|s| (s.kind.as_str(), s.summary.as_str()))
        .collect();
    got.sort();
    assert_eq!(
        got,
        vec![
            ("approval", "use GH"),
            ("persona_proposal", "Create persona Reviewer"),
            ("push_request", "Push feat/y: Fix"),
            ("vm_dep_approval", "Install Nix: jq, ripgrep"),
        ]
    );
    assert!(summaries.iter().all(|s| Uuid::parse_str(&s.id).is_ok()));
    assert!(
        summaries
            .windows(2)
            .all(|w| w[0].created_at >= w[1].created_at)
    );
}

#[tokio::test]
async fn space_memory_proposals() {
    let Some(e) = env().await else { return };
    let pool = &e.pool;
    let space = e.space().await;
    let coord = e.chat(None, None).await;
    let run = e.run(1).await;

    let new = |title: &str, run_id: Option<Uuid>| CreateSpaceMemoryProposalParams {
        workspace_id: e.ws,
        space_id: space,
        user_id: e.me,
        coordinator_chat_id: coord,
        run_id,
        title: title.into(),
        fact: "The API is Go".into(),
        why: "seen in repo".into(),
    };
    let a = create_space_memory_proposal(pool, &new("Server language", Some(run)))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(a.state, "pending");
    assert_eq!(a.run_id, Some(run));
    let b = create_space_memory_proposal(pool, &new("Client", None))
        .await
        .unwrap()
        .unwrap();

    assert_eq!(
        get_space_memory_proposal(pool, a.id, space, e.ws, e.me)
            .await
            .unwrap(),
        Some(a.clone())
    );
    assert!(
        get_space_memory_proposal(pool, a.id, space, e.ws, Uuid::new_v4())
            .await
            .unwrap()
            .is_none()
    );
    let mut tx = pool.begin().await.unwrap();
    assert_eq!(
        lock_space_memory_proposal(&mut *tx, b.id, space, e.ws, e.me)
            .await
            .unwrap()
            .map(|p| p.id),
        Some(b.id)
    );
    tx.commit().await.unwrap();

    let memory: Uuid = sqlx::query_scalar(
        "INSERT INTO memories (workspace_id, user_id, title) VALUES ($1, $2, 'Server language') RETURNING id",
    )
    .bind(e.ws)
    .bind(e.me)
    .fetch_one(pool)
    .await
    .unwrap();
    let decided = decide_space_memory_proposal(pool, "approved", Some(memory), a.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(decided.state, "approved");
    assert_eq!(decided.memory_id, Some(memory));
    assert!(decided.decided_at.is_some());
    assert!(
        decide_space_memory_proposal(pool, "rejected", None, a.id)
            .await
            .unwrap()
            .is_none()
    );

    let list = |state: Option<&str>, row_limit: i32| ListSpaceMemoryProposalsParams {
        space_id: space,
        workspace_id: e.ws,
        user_id: e.me,
        state: state.map(str::to_string),
        row_limit,
    };
    let all: Vec<_> = list_space_memory_proposals(pool, &list(None, 10))
        .await
        .unwrap()
        .into_iter()
        .map(|p| p.id)
        .collect();
    assert_eq!(all, vec![b.id, a.id]);
    let pending: Vec<_> = list_space_memory_proposals(pool, &list(Some("pending"), 10))
        .await
        .unwrap()
        .into_iter()
        .map(|p| p.id)
        .collect();
    assert_eq!(pending, vec![b.id]);
    assert_eq!(
        list_space_memory_proposals(pool, &list(None, 1))
            .await
            .unwrap()
            .len(),
        1
    );
}
