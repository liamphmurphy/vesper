//! Database tests for the `scheduled_tasks.sql` port: every query runs at
//! least once against a migrated database.

use chrono::{Duration, Utc};
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;
use vesper_db::testdb;

use super::*;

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
    let agent: Uuid = sqlx::query_scalar(
        "INSERT INTO agents (workspace_id, name, handle) VALUES ($1, 'Sched Agent', 'sched-agent') RETURNING id",
    )
    .bind(me.workspace_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    Some(Env {
        _db: db,
        pool,
        ws: me.workspace_id,
        me: me.id,
        agent,
    })
}

impl Env {
    fn task_params(&self, name: &str) -> CreateScheduledTaskParams {
        CreateScheduledTaskParams {
            workspace_id: self.ws,
            user_id: self.me,
            name: name.into(),
            kind: "prompt".into(),
            instructions: "Summarize my inbox".into(),
            workflow_id: None,
            persona_id: None,
            space_id: None,
            chat_id: None,
            connector_ids: vec![],
            custom_app_id: None,
            custom_app_tool: String::new(),
            custom_app_args: json!({}),
            frequency: "weekly".into(),
            weekdays: vec![1, 3],
            month_day: 1,
            at_time: "09:00".into(),
            timezone: "UTC".into(),
            cron: String::new(),
            enabled: true,
            fresh_chat_per_run: false,
            fresh_context_per_run: true,
            max_minutes: Some(15),
            max_cost_micros: None,
            next_run_at: Some(Utc::now() - Duration::minutes(1)),
        }
    }

    async fn chat(&self) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model)
             VALUES ($1, 'Chat', $2, $3, 'codex', 'test') RETURNING id",
        )
        .bind(self.ws)
        .bind(self.me)
        .bind(self.agent)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    async fn message(&self, chat: Uuid, seq: i64, role: &str, body: &str) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO chat_messages (session_id, seq, role, body_md, usage)
             VALUES ($1, $2, $3, $4, $5) RETURNING id",
        )
        .bind(chat)
        .bind(seq)
        .bind(role)
        .bind(body)
        .bind((role == "assistant").then(|| json!({"seq": seq})))
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }
}

#[tokio::test]
async fn tasks_create_update_claim_delete() {
    let Some(e) = env().await else { return };
    let db = &e.pool;

    let task = create_scheduled_task(db, &e.task_params("Inbox"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(task.revision, 1);
    assert_eq!(task.weekdays, [1, 3]);
    assert_eq!(task.max_cost_micros, None);
    let later = create_scheduled_task(
        db,
        &CreateScheduledTaskParams {
            next_run_at: None,
            ..e.task_params("Later")
        },
    )
    .await
    .unwrap()
    .unwrap();

    assert_eq!(
        get_scheduled_task(db, task.id, e.ws, e.me).await.unwrap(),
        Some(task.clone())
    );
    assert!(
        get_scheduled_task(db, task.id, e.ws, Uuid::nil())
            .await
            .unwrap()
            .is_none()
    );
    let ids: Vec<_> = list_scheduled_tasks(db, e.ws, e.me)
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.id)
        .collect();
    assert_eq!(ids, [task.id, later.id]);

    // Claiming happens inside a transaction that advances next_run_at.
    let mut tx = db.begin().await.unwrap();
    let due = next_due_scheduled_task(&mut *tx).await.unwrap().unwrap();
    assert_eq!(due.id, task.id);
    let next = Utc::now() + Duration::days(1);
    advance_scheduled_task(&mut *tx, due.id, Some(next))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert!(next_due_scheduled_task(db).await.unwrap().is_none());

    let mut up = UpdateScheduledTaskParams {
        id: task.id,
        workspace_id: e.ws,
        revision: 1,
        name: "Inbox digest".into(),
        kind: "prompt".into(),
        instructions: "Digest".into(),
        workflow_id: None,
        persona_id: None,
        space_id: None,
        chat_id: None,
        connector_ids: vec![],
        custom_app_id: None,
        custom_app_tool: String::new(),
        custom_app_args: json!({"a": 1}),
        frequency: "daily".into(),
        weekdays: vec![],
        month_day: 2,
        at_time: "07:30".into(),
        timezone: "Europe/London".into(),
        cron: String::new(),
        enabled: false,
        fresh_chat_per_run: true,
        fresh_context_per_run: false,
        max_minutes: None,
        max_cost_micros: Some(500_000),
        next_run_at: None,
    };
    let updated = update_scheduled_task(db, &up).await.unwrap().unwrap();
    assert_eq!(updated.revision, 2);
    assert_eq!(updated.name, "Inbox digest");
    assert_eq!(updated.custom_app_args, json!({"a": 1}));
    assert_eq!(updated.max_cost_micros, Some(500_000));
    assert!(!updated.enabled);
    up.name = "Stale".into();
    assert!(update_scheduled_task(db, &up).await.unwrap().is_none());

    let chat = e.chat().await;
    let with_chat = set_scheduled_task_chat(db, task.id, Some(chat))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(with_chat.chat_id, Some(chat));
    assert_eq!(
        get_scheduled_task_by_chat(db, Some(chat), e.ws, e.me)
            .await
            .unwrap()
            .map(|t| t.id),
        Some(task.id)
    );

    assert_eq!(
        delete_scheduled_task(db, task.id, e.ws, e.me)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        delete_scheduled_task(db, task.id, e.ws, e.me)
            .await
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn scheduled_runs_lifecycle_and_lookups() {
    let Some(e) = env().await else { return };
    let db = &e.pool;

    let task = create_scheduled_task(db, &e.task_params("Persistent"))
        .await
        .unwrap()
        .unwrap();
    let chat = e.chat().await;
    set_scheduled_task_chat(db, task.id, Some(chat))
        .await
        .unwrap()
        .unwrap();
    assert!(!has_active_scheduled_run(db, task.id).await.unwrap());
    // The persistent chat answering the person counts as active.
    sqlx::query("UPDATE chat_sessions SET state = 'running' WHERE id = $1")
        .bind(chat)
        .execute(db)
        .await
        .unwrap();
    assert!(has_active_scheduled_run(db, task.id).await.unwrap());
    sqlx::query("UPDATE chat_sessions SET state = 'idle' WHERE id = $1")
        .bind(chat)
        .execute(db)
        .await
        .unwrap();

    let run = create_scheduled_run(db, task.id, "manual")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (run.state.as_str(), run.trigger.as_str()),
        ("running", "manual")
    );
    assert!(has_active_scheduled_run(db, task.id).await.unwrap());
    set_scheduled_run_state(db, run.id, "waiting")
        .await
        .unwrap();
    let active = active_scheduled_runs(db).await.unwrap();
    assert_eq!(active.len(), 1);
    assert_eq!(
        (
            active[0].id,
            active[0].state.as_str(),
            active[0].user_id,
            active[0].kind.as_str(),
            active[0].max_minutes,
        ),
        (run.id, "waiting", e.me, "prompt", Some(15))
    );

    let trigger = e.message(chat, 1, "user", "go").await;
    e.message(chat, 2, "assistant", "reply A").await;
    e.message(chat, 3, "user", "thanks").await;
    e.message(chat, 4, "assistant", "reply B").await;
    let workflow_run: Uuid = sqlx::query_scalar(
        "INSERT INTO workflow_runs (workspace_id, user_id, chat_id, name, version, graph, input)
         VALUES ($1, $2, $3, 'Flow', 1, '{\"nodes\": []}'::jsonb, 'in') RETURNING id",
    )
    .bind(e.ws)
    .bind(e.me)
    .bind(chat)
    .fetch_one(db)
    .await
    .unwrap();
    attach_scheduled_run(
        db,
        &AttachScheduledRunParams {
            id: run.id,
            chat_id: Some(chat),
            workflow_run_id: Some(workflow_run),
            trigger_message_id: Some(trigger),
            fresh_context: false,
        },
    )
    .await
    .unwrap();

    let wr = get_workflow_run_by_id(db, workflow_run)
        .await
        .unwrap()
        .unwrap();
    assert_eq!((wr.chat_id, wr.name.as_str()), (chat, "Flow"));
    assert_eq!(wr.graph, json!({"nodes": []}));
    assert!(
        get_workflow_run_by_id(db, Uuid::nil())
            .await
            .unwrap()
            .is_none()
    );

    assert_eq!(
        last_assistant_body(db, chat).await.unwrap().as_deref(),
        Some("reply B")
    );
    assert_eq!(
        last_assistant_reply_after_message(db, chat, trigger)
            .await
            .unwrap(),
        Some(LastAssistantReplyAfterMessageRow {
            body_md: "reply A".into(),
            usage: Some(json!({"seq": 2})),
        })
    );

    let for_msgs = scheduled_runs_for_messages(db, &[trigger]).await.unwrap();
    assert_eq!(for_msgs.len(), 1);
    assert_eq!(
        (
            for_msgs[0].id,
            for_msgs[0].trigger_message_id,
            for_msgs[0].fresh_context
        ),
        (run.id, Some(trigger), false)
    );

    let for_chats = scheduled_tasks_for_chats(db, e.ws, e.me, &[chat, Uuid::nil()])
        .await
        .unwrap();
    assert_eq!(for_chats.len(), 1);
    let fc = &for_chats[0];
    assert_eq!((fc.chat_id, fc.id), (chat, task.id));
    assert!(fc.is_persistent_thread);
    assert_eq!(fc.last_run_state, "waiting");
    assert_eq!(fc.last_run_at, run.started_at);

    finish_scheduled_run(
        db,
        &FinishScheduledRunParams {
            id: run.id,
            state: "done".into(),
            summary: "reply A".into(),
            error: String::new(),
            cost_micros: 1234,
        },
    )
    .await
    .unwrap();
    assert!(!has_active_scheduled_run(db, task.id).await.unwrap());
    assert!(active_scheduled_runs(db).await.unwrap().is_empty());
    // A finished run no longer changes state.
    set_scheduled_run_state(db, run.id, "running")
        .await
        .unwrap();

    let recent = recent_scheduled_runs(db, e.ws, e.me).await.unwrap();
    assert_eq!(recent.len(), 1);
    let r = &recent[0];
    assert_eq!(
        (
            r.id,
            r.state.as_str(),
            r.summary.as_str(),
            r.cost_micros,
            r.n
        ),
        (run.id, "done", "reply A", 1234, 1)
    );
    assert!(r.finished_at.is_some());
}
