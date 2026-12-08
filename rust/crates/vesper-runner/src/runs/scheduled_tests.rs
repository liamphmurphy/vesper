//! Tests of `scheduled.go` (the Go suite exercises it through
//! `httpapi/scheduled_native_chat_test.go`; these run the service directly).
//! The workflow engine and Custom App runtime are stand-ins.

use std::sync::{Arc, Mutex};

use serde_json::json;
use vesper_db::testdb;

use super::*;
use crate::runs::automations::WorkflowLauncher;
use crate::store::models::Workflow;

/// Records workflow starts and fails them, as the real engine does when it
/// can't see the (uncommitted) container chat.
#[derive(Default)]
struct FailingWorkflows {
    started: Mutex<Vec<(Uuid, String)>>,
}

impl WorkflowLauncher for FailingWorkflows {
    fn advance(&self, _: Uuid, _: Uuid) -> BoxFuture<'_, Result<(), AppError>> {
        Box::pin(async { Ok(()) })
    }
    fn create_workflow<'a>(
        &'a self,
        _: Uuid,
        _: Uuid,
        _: &'a str,
        _: &'a str,
    ) -> BoxFuture<'a, Result<Workflow, AppError>> {
        Box::pin(async { Err(AppError::conflict("unused")) })
    }
    fn save_workflow_graph<'a>(
        &'a self,
        _: Uuid,
        _: Uuid,
        _: Uuid,
        _: &'a Value,
    ) -> BoxFuture<'a, Result<Workflow, AppError>> {
        Box::pin(async { Err(AppError::conflict("unused")) })
    }
    fn publish_workflow(
        &self,
        _: Uuid,
        _: Uuid,
        _: Uuid,
    ) -> BoxFuture<'_, Result<Workflow, AppError>> {
        Box::pin(async { Err(AppError::conflict("unused")) })
    }
    fn start_workflow<'a>(
        &'a self,
        _: Uuid,
        _: Uuid,
        _: Uuid,
        workflow_id: Uuid,
        input: &'a str,
    ) -> BoxFuture<'a, Result<crate::store::models::WorkflowRun, AppError>> {
        self.started
            .lock()
            .unwrap()
            .push((workflow_id, input.to_owned()));
        Box::pin(async { Err(AppError::conflict("engine said boom")) })
    }
}

/// A Custom App runtime with one app whose tool "ping" echoes its arguments.
struct FakeApps;

impl CustomAppMcp for FakeApps {
    fn valid_slug(&self, slug: &str) -> Result<String, AppError> {
        let s = slug.trim();
        if s.is_empty() {
            return Err(AppError::invalid("slug", "bad"));
        }
        Ok(s.to_owned())
    }
    fn get_mcp_server_by_id(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
    ) -> BoxFuture<'_, Result<McpServerApp, AppError>> {
        Box::pin(async move {
            Ok(McpServerApp {
                id,
                workspace_id: ws,
                user_id: user,
                slug: "ledger".into(),
                name: "Ledger".into(),
                bundle_mcp_js: "export default {}".into(),
            })
        })
    }
    fn call_mcp_tool<'a>(
        &'a self,
        _: &'a McpServerApp,
        tool: &'a str,
        args: Map<String, Value>,
    ) -> BoxFuture<'a, Result<Value, AppError>> {
        Box::pin(async move {
            match tool {
                "fail" => Err(AppError::conflict("tool exploded")),
                "text" => Ok(json!("  plain result \n")),
                "nothing" => Ok(Value::Null),
                _ => Ok(json!({"echo": args})),
            }
        })
    }
}

struct Env {
    svc: Service,
    workflows: Arc<FailingWorkflows>,
    ws: Uuid,
    user: Uuid,
    _db: testdb::TestDb,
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
    let workflows = Arc::new(FailingWorkflows::default());
    let mut svc = Service::new(pool);
    svc.workflow_launcher = Some(workflows.clone());
    svc.custom_app_mcp = Some(Arc::new(FakeApps));
    Some(Env {
        svc,
        workflows,
        ws: me.workspace_id,
        user: me.id,
        _db: db,
    })
}

fn daily() -> Schedule {
    Schedule {
        frequency: "daily".into(),
        month_day: 1,
        at_time: "08:00".into(),
        timezone: "UTC".into(),
        ..Schedule::default()
    }
}

fn prompt(name: &str) -> ScheduledTaskInput {
    ScheduledTaskInput {
        name: name.into(),
        kind: "prompt".into(),
        instructions: "Summarise my day".into(),
        schedule: daily(),
        enabled: true,
        ..ScheduledTaskInput::default()
    }
}

impl Env {
    async fn create(&self, input: ScheduledTaskInput) -> ScheduledTask {
        self.svc
            .create_scheduled_task(self.ws, self.user, input)
            .await
            .unwrap()
    }

    async fn runs(&self, task: Uuid) -> Vec<ScheduledTaskRun> {
        sqlx::query_as(
            "SELECT id, task_id, chat_id, workflow_run_id, trigger, state, summary, error, cost_micros, started_at, finished_at, trigger_message_id, fresh_context FROM scheduled_task_runs WHERE task_id = $1 ORDER BY started_at, id",
        )
        .bind(task)
        .fetch_all(&self.svc.pool)
        .await
        .unwrap()
    }

    async fn task(&self, id: Uuid) -> ScheduledTask {
        qt::get_scheduled_task(&self.svc.pool, id, self.ws, self.user)
            .await
            .unwrap()
            .unwrap()
    }

    async fn chat(&self, id: Uuid) -> ChatSession {
        qc::get_chat_session(&self.svc.pool, id, self.ws)
            .await
            .unwrap()
            .unwrap()
    }

    /// Stands in for the runner answering the chat's turn.
    async fn assistant_replies(&self, chat: Uuid, body: &str, usage: Option<Value>) {
        sqlx::query(
            "INSERT INTO chat_messages (session_id, seq, role, body_md, usage)
             VALUES ($1, (SELECT coalesce(max(seq), 0) + 1 FROM chat_messages WHERE session_id = $1), 'assistant', $2, $3)",
        )
        .bind(chat)
        .bind(body)
        .bind(usage)
        .execute(&self.svc.pool)
        .await
        .unwrap();
        let c = self.chat(chat).await;
        let run = c.current_run_id.unwrap();
        q::set_run_state(&self.svc.pool, run, "waiting", None, None)
            .await
            .unwrap()
            .unwrap();
        qc::set_chat_run_state(&self.svc.pool, chat, Some(run), "idle")
            .await
            .unwrap()
            .unwrap();
    }

    async fn backdate(&self, run: Uuid, minutes: i64) {
        sqlx::query(
            "UPDATE scheduled_task_runs SET started_at = now() - make_interval(mins => $2::int) WHERE id = $1",
        )
        .bind(run)
        .bind(minutes as i32)
        .execute(&self.svc.pool)
        .await
        .unwrap();
    }

    async fn custom_app(&self) -> Uuid {
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO custom_apps (workspace_id, user_id, slug, name, manifest) VALUES ($1, $2, 'ledger', 'Ledger', '{}'::jsonb) RETURNING id",
        )
        .bind(self.ws)
        .bind(self.user)
        .fetch_one(&self.svc.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO custom_app_versions (app_id, seq, author_type, manifest, files, bundle_js, bundle_mcp_js, mcp_tools)
             VALUES ($1, 1, 'user', '{}', '{}', 'x', 'export default {}', '[{\"name\":\"ping\"},{\"name\":\"fail\"},{\"name\":\"text\"},{\"name\":\"nothing\"}]')",
        )
        .bind(id)
        .execute(&self.svc.pool)
        .await
        .unwrap();
        id
    }

    async fn workflow(&self, published: bool) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO workflows (workspace_id, user_id, name, description, draft, published, published_version)
             VALUES ($1, $2, 'WF', '', '{\"nodes\":[],\"edges\":[]}', CASE WHEN $3 THEN '{\"nodes\":[],\"edges\":[]}'::jsonb END, CASE WHEN $3 THEN 1 ELSE 0 END) RETURNING id",
        )
        .bind(self.ws)
        .bind(self.user)
        .bind(published)
        .fetch_one(&self.svc.pool)
        .await
        .unwrap()
    }
}

fn invalid_field(r: Result<ScheduledTask, AppError>) -> String {
    match r {
        Err(AppError::Invalid { field, .. }) => field,
        other => panic!("expected an invalid error, got {other:?}"),
    }
}

#[test]
fn tool_summaries_are_trimmed_and_cut() {
    assert_eq!(format_scheduled_tool_summary(&Value::Null), "Completed.");
    assert_eq!(format_scheduled_tool_summary(&json!("  ")), "Completed.");
    assert_eq!(format_scheduled_tool_summary(&json!(" ok ")), "ok");
    assert_eq!(
        format_scheduled_tool_summary(&json!({"a": "<b>"})),
        "{\"a\":\"\\u003cb\\u003e\"}"
    );
    let long =
        format_scheduled_tool_summary(&json!("é".repeat(MAX_SCHEDULED_TOOL_SUMMARY_RUNES + 5)));
    assert_eq!(long.chars().count(), MAX_SCHEDULED_TOOL_SUMMARY_RUNES);
    assert!(long.ends_with('…'));
    assert!(ScheduledTaskInput::default().effective_fresh_context());
    assert!(
        !ScheduledTaskInput {
            fresh_context_per_run: Some(false),
            ..ScheduledTaskInput::default()
        }
        .effective_fresh_context()
    );
}

#[tokio::test]
async fn creating_a_task_validates_its_fields() {
    let Some(e) = env().await else { return };
    let create = |i: ScheduledTaskInput| e.svc.create_scheduled_task(e.ws, e.user, i);
    let wf_unpublished = e.workflow(false).await;

    assert_eq!(invalid_field(create(prompt("  ")).await), "name");
    assert_eq!(
        invalid_field(create(prompt(&"n".repeat(121))).await),
        "name"
    );
    for (input, field) in [
        (
            ScheduledTaskInput {
                max_minutes: Some(0),
                ..prompt("a")
            },
            "max_minutes",
        ),
        (
            ScheduledTaskInput {
                max_minutes: Some(241),
                ..prompt("a")
            },
            "max_minutes",
        ),
        (
            ScheduledTaskInput {
                max_cost_micros: Some(0),
                ..prompt("a")
            },
            "max_cost_micros",
        ),
        (
            ScheduledTaskInput {
                kind: "other".into(),
                ..prompt("a")
            },
            "kind",
        ),
        (
            ScheduledTaskInput {
                instructions: " ".into(),
                ..prompt("a")
            },
            "instructions",
        ),
        (
            ScheduledTaskInput {
                persona_id: Some(Uuid::new_v4()),
                ..prompt("a")
            },
            "persona_id",
        ),
        (
            ScheduledTaskInput {
                connector_ids: vec![Uuid::new_v4()],
                ..prompt("a")
            },
            "connector_ids",
        ),
        (
            ScheduledTaskInput {
                space_id: Some(Uuid::new_v4()),
                ..prompt("a")
            },
            "space_id",
        ),
        (
            ScheduledTaskInput {
                kind: "workflow".into(),
                ..prompt("a")
            },
            "workflow_id",
        ),
        (
            ScheduledTaskInput {
                kind: "workflow".into(),
                workflow_id: Some(Uuid::new_v4()),
                ..prompt("a")
            },
            "workflow_id",
        ),
        (
            ScheduledTaskInput {
                kind: "workflow".into(),
                workflow_id: Some(wf_unpublished),
                ..prompt("a")
            },
            "workflow_id",
        ),
        (
            ScheduledTaskInput {
                kind: "custom_app".into(),
                custom_app_slug: "nope".into(),
                ..prompt("a")
            },
            "custom_app_slug",
        ),
        (
            ScheduledTaskInput {
                chat_id: Some(Uuid::new_v4()),
                ..prompt("a")
            },
            "chat_id",
        ),
    ] {
        assert_eq!(invalid_field(create(input).await), field);
    }
    // A schedule that never runs is the schedule's own error.
    let bad = ScheduledTaskInput {
        schedule: Schedule {
            timezone: "Nowhere/City".into(),
            ..daily()
        },
        ..prompt("a")
    };
    assert_eq!(invalid_field(create(bad).await), "timezone");

    // Nothing was written by the failed attempts, not even a chat.
    assert!(
        qt::list_scheduled_tasks(&e.svc.pool, e.ws, e.user)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn a_persistent_prompt_task_gets_its_own_visible_chat() {
    let Some(e) = env().await else { return };
    let t = e
        .create(ScheduledTaskInput {
            instructions: "  Summarise  ".into(),
            max_minutes: Some(30),
            ..prompt(" Morning brief ")
        })
        .await;
    assert_eq!(t.name, "Morning brief");
    assert_eq!(t.instructions, "Summarise");
    assert!(t.next_run_at.is_some());
    assert!(!t.fresh_chat_per_run && t.fresh_context_per_run);
    assert_eq!(t.custom_app_args, json!({}));
    let chat = e.chat(t.chat_id.unwrap()).await;
    assert_eq!(chat.title, "Morning brief");
    assert!(!chat.hidden);

    // A disabled task has no next run.
    let off = e
        .create(ScheduledTaskInput {
            enabled: false,
            ..prompt("Off")
        })
        .await;
    assert_eq!(off.next_run_at, None);

    // An existing conversation can be adopted once, and lends its persona and
    // space.
    let space: Uuid = sqlx::query_scalar(
        "INSERT INTO chat_spaces (workspace_id, user_id, name) VALUES ($1, $2, 'S') RETURNING id",
    )
    .bind(e.ws)
    .bind(e.user)
    .fetch_one(&e.svc.pool)
    .await
    .unwrap();
    let mine = e
        .svc
        .start_chat(
            e.ws,
            e.user,
            ChatInput {
                title: "Mine".into(),
                space_id: Some(space),
                ..ChatInput::default()
            },
        )
        .await
        .unwrap();
    let adopted = e
        .create(ScheduledTaskInput {
            chat_id: Some(mine.id),
            ..prompt("Adopt")
        })
        .await;
    assert_eq!(
        (adopted.chat_id, adopted.space_id),
        (Some(mine.id), Some(space))
    );
    let again = e
        .svc
        .create_scheduled_task(
            e.ws,
            e.user,
            ScheduledTaskInput {
                chat_id: Some(mine.id),
                ..prompt("Twice")
            },
        )
        .await;
    assert!(matches!(again, Err(AppError::Conflict { .. })), "{again:?}");

    // Hidden or archived conversations are refused.
    let hidden = e
        .svc
        .start_chat(
            e.ws,
            e.user,
            ChatInput {
                hidden: true,
                ..ChatInput::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        invalid_field(
            e.svc
                .create_scheduled_task(
                    e.ws,
                    e.user,
                    ScheduledTaskInput {
                        chat_id: Some(hidden.id),
                        ..prompt("H")
                    },
                )
                .await
        ),
        "chat_id"
    );

    // A fresh-chat-per-run task has no conversation of its own.
    let fresh = e
        .create(ScheduledTaskInput {
            fresh_chat_per_run: true,
            ..prompt("Fresh")
        })
        .await;
    assert_eq!(fresh.chat_id, None);
}

#[tokio::test]
async fn updating_keeps_the_chat_in_step_and_guards_the_revision() {
    let Some(e) = env().await else { return };
    let t = e.create(prompt("Brief")).await;
    let chat_id = t.chat_id.unwrap();
    let id = t.id;
    let update = |i: ScheduledTaskInput| e.svc.update_scheduled_task(e.ws, e.user, id, i);

    // A stale revision conflicts; an unknown task is not found.
    let stale = update(ScheduledTaskInput {
        revision: t.revision + 5,
        ..prompt("Brief")
    })
    .await;
    assert!(matches!(stale, Err(AppError::Conflict { .. })), "{stale:?}");
    assert!(matches!(
        e.svc
            .update_scheduled_task(e.ws, e.user, Uuid::new_v4(), prompt("x"))
            .await,
        Err(AppError::NotFound)
    ));

    // Renaming renames the chat while its title still matches the task's.
    let renamed = update(ScheduledTaskInput {
        revision: t.revision,
        max_cost_micros: Some(5),
        ..prompt("Evening brief")
    })
    .await
    .unwrap();
    assert_eq!(renamed.revision, t.revision + 1);
    assert_eq!(renamed.chat_id, Some(chat_id));
    assert_eq!(e.chat(chat_id).await.title, "Evening brief");
    assert_eq!(renamed.max_cost_micros, Some(5));

    // A title the person changed is left alone.
    qc::set_chat_title(&e.svc.pool, chat_id, "My own title")
        .await
        .unwrap();
    let again = update(ScheduledTaskInput {
        revision: renamed.revision,
        ..prompt("Night brief")
    })
    .await
    .unwrap();
    assert_eq!(e.chat(chat_id).await.title, "My own title");

    // Switching to a fresh chat per run detaches the conversation.
    let detached = update(ScheduledTaskInput {
        revision: again.revision,
        fresh_chat_per_run: true,
        ..prompt("Night brief")
    })
    .await
    .unwrap();
    assert_eq!(detached.chat_id, None);
    assert!(
        qc::get_chat_session(&e.svc.pool, chat_id, e.ws)
            .await
            .unwrap()
            .is_some()
    );

    // And back to persistent starts a new one.
    let back = update(ScheduledTaskInput {
        revision: detached.revision,
        ..prompt("Night brief")
    })
    .await
    .unwrap();
    assert!(back.chat_id.is_some() && back.chat_id != Some(chat_id));
}

#[tokio::test]
async fn run_now_posts_the_prompt_and_settles_on_its_reply() {
    let Some(e) = env().await else { return };
    let t = e
        .create(ScheduledTaskInput {
            fresh_context_per_run: Some(false),
            ..prompt("Brief")
        })
        .await;
    let chat_id = t.chat_id.unwrap();
    e.svc
        .run_scheduled_task_now(e.ws, e.user, t.id)
        .await
        .unwrap();

    let runs = e.runs(t.id).await;
    assert_eq!(runs.len(), 1);
    let r = &runs[0];
    assert_eq!(
        (r.trigger.as_str(), r.state.as_str()),
        ("manual", "running")
    );
    assert_eq!(r.chat_id, Some(chat_id));
    assert!(!r.fresh_context);
    let trigger_msg = r.trigger_message_id.unwrap();
    let msgs = qc::list_chat_messages(&e.svc.pool, chat_id, 0, 10)
        .await
        .unwrap();
    let m = msgs.iter().find(|m| m.id == trigger_msg).unwrap();
    assert_eq!(m.body_md, "Summarise my day", "the note isn't stored");
    assert_eq!(e.chat(chat_id).await.state, "running");

    // Still running: another run is refused, and settling leaves it be.
    assert!(matches!(
        e.svc.run_scheduled_task_now(e.ws, e.user, t.id).await,
        Err(AppError::Conflict { .. })
    ));
    assert!(matches!(
        e.svc
            .run_scheduled_task_now(e.ws, Uuid::new_v4(), t.id)
            .await,
        Err(AppError::NotFound)
    ));
    e.svc.settle_scheduled().await.unwrap();
    assert_eq!(e.runs(t.id).await[0].state, "running");

    // The assistant replies: the run settles on that reply, costed from the
    // reply's usage because the context is continuous.
    e.assistant_replies(
        chat_id,
        "Here is your day",
        Some(json!({"cost_usd": 0.0123})),
    )
    .await;
    e.svc.settle_scheduled().await.unwrap();
    let r = e.runs(t.id).await.remove(0);
    assert_eq!(
        (r.state.as_str(), r.summary.as_str()),
        ("done", "Here is your day")
    );
    assert_eq!(r.cost_micros, 12300);
    assert!(r.finished_at.is_some());

    // The next run reuses the same conversation.
    e.svc
        .run_scheduled_task_now(e.ws, e.user, t.id)
        .await
        .unwrap();
    assert_eq!(e.task(t.id).await.chat_id, Some(chat_id));
    assert_eq!(e.runs(t.id).await.len(), 2);
}

#[tokio::test]
async fn failed_and_ended_chats_settle_as_failures() {
    let Some(e) = env().await else { return };
    let t = e.create(prompt("Brief")).await;
    let chat_id = t.chat_id.unwrap();
    e.svc
        .run_scheduled_task_now(e.ws, e.user, t.id)
        .await
        .unwrap();

    // A failed reply.
    let run = e.chat(chat_id).await.current_run_id.unwrap();
    qc::set_chat_run_state(&e.svc.pool, chat_id, Some(run), "failed")
        .await
        .unwrap();
    e.svc.settle_scheduled().await.unwrap();
    let r = e.runs(t.id).await.remove(0);
    assert_eq!(r.state, "failed");
    assert_eq!(
        r.error,
        "The reply failed. Open the conversation for details."
    );

    // Idle with no reply to its message.
    qc::set_chat_run_state(&e.svc.pool, chat_id, Some(run), "idle")
        .await
        .unwrap();
    e.svc
        .run_scheduled_task_now(e.ws, e.user, t.id)
        .await
        .unwrap();
    qc::set_chat_run_state(&e.svc.pool, chat_id, Some(run), "idle")
        .await
        .unwrap();
    e.svc.settle_scheduled().await.unwrap();
    let last = e.runs(t.id).await.pop().unwrap();
    assert_eq!(last.error, "It ended without a result.");
}

#[tokio::test]
async fn a_run_over_its_time_limit_is_stopped() {
    let Some(e) = env().await else { return };
    let t = e
        .create(ScheduledTaskInput {
            max_minutes: Some(5),
            ..prompt("Brief")
        })
        .await;
    let chat_id = t.chat_id.unwrap();
    e.svc
        .run_scheduled_task_now(e.ws, e.user, t.id)
        .await
        .unwrap();
    let run = e.runs(t.id).await.remove(0);

    e.backdate(run.id, 1).await;
    e.svc.settle_scheduled().await.unwrap();
    assert_eq!(e.runs(t.id).await[0].state, "running");

    e.backdate(run.id, 10).await;
    e.svc.settle_scheduled().await.unwrap();
    let r = e.runs(t.id).await.remove(0);
    assert_eq!(r.state, "failed");
    assert_eq!(r.error, "It reached its time limit and was stopped.");
    // The turn was cancelled: the chat can't be answered any more.
    assert!(e.svc.cancel_chat(e.ws, e.user, chat_id).await.is_err());
}

#[tokio::test]
async fn a_run_over_its_cost_limit_is_stopped() {
    let Some(e) = env().await else { return };
    let t = e
        .create(ScheduledTaskInput {
            max_cost_micros: Some(100),
            ..prompt("Brief")
        })
        .await;
    e.svc
        .run_scheduled_task_now(e.ws, e.user, t.id)
        .await
        .unwrap();
    let run = e.chat(t.chat_id.unwrap()).await.current_run_id.unwrap();
    sqlx::query("UPDATE runs SET cost_usd_micros = 250 WHERE id = $1")
        .bind(run)
        .execute(&e.svc.pool)
        .await
        .unwrap();
    e.svc.settle_scheduled().await.unwrap();
    let r = e.runs(t.id).await.remove(0);
    assert_eq!(
        (r.state.as_str(), r.error.as_str(), r.cost_micros),
        ("failed", "It reached its cost limit and was stopped.", 250)
    );
}

#[tokio::test]
async fn connector_use_and_pending_approvals() {
    let Some(e) = env().await else { return };
    let t = e.create(prompt("Brief")).await;
    e.svc
        .run_scheduled_task_now(e.ws, e.user, t.id)
        .await
        .unwrap();
    let chat_id = t.chat_id.unwrap();
    let conn: Uuid = sqlx::query_scalar(
        "INSERT INTO connectors (workspace_id, user_id, name, slug, url, auth_kind) VALUES ($1, $2, 'C', 'c', 'https://example.test/mcp', 'none') RETURNING id",
    )
    .bind(e.ws)
    .bind(e.user)
    .fetch_one(&e.svc.pool)
    .await
    .unwrap();
    // Exercise the connector queries the settle step uses.
    assert!(
        !qconn::has_pending_connector_approval(&e.svc.pool, chat_id)
            .await
            .unwrap()
    );
    assert!(
        !qsec::has_pending_user_secret_approval(&e.svc.pool, chat_id)
            .await
            .unwrap()
    );
    assert!(
        qconn::get_connector(&e.svc.pool, conn, e.ws, e.user)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        qconn::get_connector(&e.svc.pool, conn, e.ws, Uuid::new_v4())
            .await
            .unwrap()
            .is_none()
    );
    // A pending connector approval makes the run wait, and deciding it lets
    // the run carry on.
    sqlx::query(
        "INSERT INTO connector_approvals (workspace_id, user_id, connector_id, chat_id, tool, state) VALUES ($1, $2, $3, $4, 'search', 'pending')",
    )
    .bind(e.ws)
    .bind(e.user)
    .bind(conn)
    .bind(chat_id)
    .execute(&e.svc.pool)
    .await
    .unwrap();
    assert!(
        qconn::has_pending_connector_approval(&e.svc.pool, chat_id)
            .await
            .unwrap()
    );
    e.svc.settle_scheduled().await.unwrap();
    assert_eq!(e.runs(t.id).await[0].state, "waiting");
    sqlx::query("UPDATE connector_approvals SET state = 'allowed' WHERE chat_id = $1")
        .bind(chat_id)
        .execute(&e.svc.pool)
        .await
        .unwrap();
    e.svc.settle_scheduled().await.unwrap();
    assert_eq!(e.runs(t.id).await[0].state, "running");
    // A task may use that connector.
    let with = e
        .create(ScheduledTaskInput {
            connector_ids: vec![conn],
            ..prompt("With connector")
        })
        .await;
    assert_eq!(with.connector_ids, vec![conn]);
    assert_eq!(
        e.chat(with.chat_id.unwrap()).await.connector_ids,
        Some(vec![conn])
    );
    // Changing the task's connectors changes the chat's.
    let none = e
        .svc
        .update_scheduled_task(
            e.ws,
            e.user,
            with.id,
            ScheduledTaskInput {
                revision: with.revision,
                ..prompt("With connector")
            },
        )
        .await
        .unwrap();
    assert!(none.connector_ids.is_empty());
    assert_eq!(
        e.chat(with.chat_id.unwrap()).await.connector_ids,
        Some(vec![])
    );
}

#[tokio::test]
async fn due_tasks_run_once_and_catch_up() {
    let Some(e) = env().await else { return };
    let cancel = CancellationToken::new();
    let fresh = e
        .create(ScheduledTaskInput {
            fresh_chat_per_run: true,
            ..prompt("One-off")
        })
        .await;
    let persistent = e.create(prompt("Persistent")).await;
    let off = e
        .create(ScheduledTaskInput {
            enabled: false,
            ..prompt("Off")
        })
        .await;

    // Nothing is due yet.
    e.svc.run_due_scheduled(&cancel).await.unwrap();
    assert!(e.runs(fresh.id).await.is_empty());

    // One task a minute late (on time), one an hour late (catch-up).
    sqlx::query(
        "UPDATE scheduled_tasks SET next_run_at = now() - interval '1 minute' WHERE id = $1",
    )
    .bind(fresh.id)
    .execute(&e.svc.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE scheduled_tasks SET next_run_at = now() - interval '1 hour' WHERE id = $1")
        .bind(persistent.id)
        .execute(&e.svc.pool)
        .await
        .unwrap();
    e.svc.run_due_scheduled(&cancel).await.unwrap();

    let r = e.runs(fresh.id).await;
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].trigger, "schedule");
    // A fresh chat per run: hidden, with the prompt (and the scheduled note)
    // as its first message.
    let chat = e.chat(r[0].chat_id.unwrap()).await;
    assert!(chat.hidden);
    assert_eq!(chat.title, "One-off");
    assert!(r[0].fresh_context);
    let r = e.runs(persistent.id).await;
    assert_eq!(r[0].trigger, "catchup");
    assert!(e.runs(off.id).await.is_empty());

    // Each was moved past now, so a second pass does nothing.
    assert!(e.task(fresh.id).await.next_run_at.unwrap() > Utc::now());
    e.svc.run_due_scheduled(&cancel).await.unwrap();
    assert_eq!(e.runs(fresh.id).await.len(), 1);

    // A task still running skips its turn instead of stacking.
    sqlx::query(
        "UPDATE scheduled_tasks SET next_run_at = now() - interval '1 minute' WHERE id = $1",
    )
    .bind(fresh.id)
    .execute(&e.svc.pool)
    .await
    .unwrap();
    e.svc.run_due_scheduled(&cancel).await.unwrap();
    assert_eq!(e.runs(fresh.id).await.len(), 1);
    assert!(e.task(fresh.id).await.next_run_at.unwrap() > Utc::now());

    // A schedule that can't be computed any more is switched off.
    sqlx::query("UPDATE scheduled_tasks SET timezone = 'Nowhere/City', next_run_at = now() - interval '1 minute' WHERE id = $1")
        .bind(off.id)
        .execute(&e.svc.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE scheduled_tasks SET enabled = true WHERE id = $1")
        .bind(off.id)
        .execute(&e.svc.pool)
        .await
        .unwrap();
    e.svc.run_due_scheduled(&cancel).await.unwrap();
    assert_eq!(e.task(off.id).await.next_run_at, None);

    // A cancelled token stops the loop before it claims anything.
    sqlx::query(
        "UPDATE scheduled_tasks SET next_run_at = now() - interval '1 minute' WHERE id = $1",
    )
    .bind(persistent.id)
    .execute(&e.svc.pool)
    .await
    .unwrap();
    let stopped = CancellationToken::new();
    stopped.cancel();
    e.svc.run_due_scheduled(&stopped).await.unwrap();
    assert!(e.task(persistent.id).await.next_run_at.unwrap() < Utc::now());
}

#[tokio::test]
async fn a_busy_persistent_chat_fails_the_run_and_ended_segments_restart() {
    let Some(e) = env().await else { return };
    let t = e
        .create(ScheduledTaskInput {
            fresh_context_per_run: Some(false),
            ..prompt("Brief")
        })
        .await;
    let chat_id = t.chat_id.unwrap();
    e.svc
        .run_scheduled_task_now(e.ws, e.user, t.id)
        .await
        .unwrap();
    e.assistant_replies(chat_id, "first", None).await;
    e.svc.settle_scheduled().await.unwrap();
    assert_eq!(e.runs(t.id).await[0].state, "done");

    // The person is mid-conversation: the chat is busy, so the run fails to
    // start and says so.
    qc::set_chat_run_state(
        &e.svc.pool,
        chat_id,
        e.chat(chat_id).await.current_run_id,
        "running",
    )
    .await
    .unwrap();
    // run_scheduled_task_now already refuses a task whose chat is active.
    assert!(matches!(
        e.svc.run_scheduled_task_now(e.ws, e.user, t.id).await,
        Err(AppError::Conflict { .. })
    ));

    // A continuous chat whose segment ended terminally starts a new one.
    let run = e.chat(chat_id).await.current_run_id.unwrap();
    qc::set_chat_run_state(&e.svc.pool, chat_id, Some(run), "idle")
        .await
        .unwrap();
    q::set_run_state(&e.svc.pool, run, "failed", None, None)
        .await
        .unwrap()
        .unwrap();
    e.svc
        .run_scheduled_task_now(e.ws, e.user, t.id)
        .await
        .unwrap();
    let second = e.runs(t.id).await.pop().unwrap();
    assert_eq!(second.state, "running", "{second:?}");
    let new_run = e.chat(chat_id).await.current_run_id.unwrap();
    assert_ne!(new_run, run);
}

#[tokio::test]
async fn workflow_tasks_hand_the_run_to_the_engine() {
    let Some(e) = env().await else { return };
    let wf = e.workflow(true).await;
    let t = e
        .create(ScheduledTaskInput {
            kind: "workflow".into(),
            workflow_id: Some(wf),
            instructions: "go".into(),
            fresh_chat_per_run: false,
            connector_ids: vec![],
            ..prompt("Pipeline")
        })
        .await;
    assert!(t.fresh_chat_per_run && t.fresh_context_per_run && t.chat_id.is_none());
    assert_eq!(t.workflow_id, Some(wf));

    e.svc
        .run_scheduled_task_now(e.ws, e.user, t.id)
        .await
        .unwrap();
    assert_eq!(
        e.workflows.started.lock().unwrap().as_slice(),
        [(wf, "go".to_owned())]
    );
    // The engine failed, so the run says it couldn't start, and the hidden
    // chat was rolled back with it.
    let r = e.runs(t.id).await.remove(0);
    assert_eq!(r.state, "failed");
    assert!(r.error.starts_with("It couldn't start: "), "{}", r.error);
    assert!(r.error.contains("engine said boom"));
    assert_eq!(r.chat_id, None);

    // With no override the ported engine is used, and fails exactly as Go's
    // does: the workflow starts on its own transaction, which can't see the
    // hidden chat this one created and hasn't committed (a Go bug, carried
    // over; reproduced against Go's launchScheduled).
    let mut real = e.svc.clone();
    real.workflow_launcher = None;
    real.run_scheduled_task_now(e.ws, e.user, t.id)
        .await
        .unwrap();
    let r = e.runs(t.id).await.pop().unwrap();
    assert_eq!(r.error, "It couldn't start: not found", "{r:?}");

    // Settling a workflow run follows the workflow run's state.
    let chat = e
        .svc
        .start_chat(
            e.ws,
            e.user,
            ChatInput {
                hidden: true,
                ..ChatInput::default()
            },
        )
        .await
        .unwrap();
    for (wf_state, wf_error, want, want_summary, want_error) in [
        ("done", "", "done", "The workflow finished.", ""),
        ("failed", "step 2 broke", "failed", "", "step 2 broke"),
        ("stopped", "", "failed", "", "The workflow stopped."),
    ] {
        let wf_run: Uuid = sqlx::query_scalar(
            "INSERT INTO workflow_runs (workspace_id, user_id, chat_id, workflow_id, name, version, graph, input, state, error)
             VALUES ($1, $2, $3, $4, 'WF', 1, '{}', '', $5, $6) RETURNING id",
        )
        .bind(e.ws)
        .bind(e.user)
        .bind(chat.id)
        .bind(wf)
        .bind(wf_state)
        .bind(wf_error)
        .fetch_one(&e.svc.pool)
        .await
        .unwrap();
        let run = qt::create_scheduled_run(&e.svc.pool, t.id, "manual")
            .await
            .unwrap()
            .unwrap();
        qt::attach_scheduled_run(
            &e.svc.pool,
            &AttachScheduledRunParams {
                id: run.id,
                chat_id: Some(chat.id),
                workflow_run_id: Some(wf_run),
                trigger_message_id: None,
                fresh_context: true,
            },
        )
        .await
        .unwrap();
        e.svc.settle_scheduled().await.unwrap();
        let r = e
            .runs(t.id)
            .await
            .into_iter()
            .find(|r| r.id == run.id)
            .unwrap();
        assert_eq!(
            (r.state.as_str(), r.summary.as_str(), r.error.as_str()),
            (want, want_summary, want_error),
            "{wf_state}"
        );
    }
    // A waiting workflow keeps the run waiting, anything else running.
    let wait_run: Uuid = sqlx::query_scalar(
        "INSERT INTO workflow_runs (workspace_id, user_id, chat_id, workflow_id, name, version, graph, input, state)
         VALUES ($1, $2, $3, $4, 'WF', 1, '{}', '', 'waiting') RETURNING id",
    )
    .bind(e.ws)
    .bind(e.user)
    .bind(chat.id)
    .bind(wf)
    .fetch_one(&e.svc.pool)
    .await
    .unwrap();
    let run = qt::create_scheduled_run(&e.svc.pool, t.id, "manual")
        .await
        .unwrap()
        .unwrap();
    qt::attach_scheduled_run(
        &e.svc.pool,
        &AttachScheduledRunParams {
            id: run.id,
            chat_id: Some(chat.id),
            workflow_run_id: Some(wait_run),
            trigger_message_id: None,
            fresh_context: true,
        },
    )
    .await
    .unwrap();
    e.svc.settle_scheduled().await.unwrap();
    let state = |rs: Vec<ScheduledTaskRun>| rs.into_iter().find(|r| r.id == run.id).unwrap().state;
    assert_eq!(state(e.runs(t.id).await), "waiting");
    sqlx::query("UPDATE workflow_runs SET state = 'running' WHERE id = $1")
        .bind(wait_run)
        .execute(&e.svc.pool)
        .await
        .unwrap();
    e.svc.settle_scheduled().await.unwrap();
    assert_eq!(state(e.runs(t.id).await), "running");
}

#[tokio::test]
async fn a_run_that_never_started_is_failed_after_the_grace() {
    let Some(e) = env().await else { return };
    let t = e.create(prompt("Brief")).await;
    let run = qt::create_scheduled_run(&e.svc.pool, t.id, "manual")
        .await
        .unwrap()
        .unwrap();
    e.svc.settle_scheduled().await.unwrap();
    assert_eq!(e.runs(t.id).await[0].state, "running");
    e.backdate(run.id, 6).await;
    e.svc.settle_scheduled().await.unwrap();
    let r = e.runs(t.id).await.remove(0);
    assert_eq!(
        (r.state.as_str(), r.error.as_str()),
        ("failed", "It never started.")
    );
}

#[tokio::test]
async fn custom_app_tasks_call_their_tool() {
    let Some(e) = env().await else { return };
    e.custom_app().await;
    let create = |tool: &str, args: Option<Map<String, Value>>| {
        e.svc.create_scheduled_task(
            e.ws,
            e.user,
            ScheduledTaskInput {
                kind: "custom_app".into(),
                custom_app_slug: " ledger ".into(),
                custom_app_tool: format!(" {tool} "),
                custom_app_args: args,
                // Fields a custom app task ignores.
                instructions: "ignored".into(),
                persona_id: None,
                fresh_chat_per_run: true,
                max_cost_micros: Some(10),
                ..prompt("Sync ledger")
            },
        )
    };
    // Unknown tool and oversized arguments are refused.
    assert_eq!(
        invalid_field(create("missing", None).await),
        "custom_app_tool"
    );
    let mut big = Map::new();
    big.insert("x".into(), json!("y".repeat(17 << 10)));
    assert_eq!(
        invalid_field(create("ping", Some(big)).await),
        "custom_app_args"
    );

    let args = json!({"n": 1}).as_object().cloned();
    let t = create("ping", args).await.unwrap();
    assert_eq!(t.custom_app_tool, "ping");
    assert_eq!(t.custom_app_args, json!({"n": 1}));
    assert!(t.custom_app_id.is_some());
    assert_eq!(
        (t.instructions.as_str(), t.chat_id, t.max_cost_micros),
        ("", None, None)
    );
    assert!(!t.fresh_chat_per_run && t.fresh_context_per_run);

    // Running it records the tool's result directly, with no chat.
    e.svc
        .run_scheduled_task_now(e.ws, e.user, t.id)
        .await
        .unwrap();
    let r = e.runs(t.id).await.remove(0);
    assert_eq!((r.state.as_str(), r.chat_id), ("done", None));
    assert_eq!(r.summary, "{\"echo\":{\"n\":1}}");

    // Failures, text and empty results.
    for (tool, state, summary, error) in [
        ("fail", "failed", "", "tool exploded"),
        ("text", "done", "plain result", ""),
        ("nothing", "done", "Completed.", ""),
    ] {
        sqlx::query("UPDATE scheduled_tasks SET custom_app_tool = $2 WHERE id = $1")
            .bind(t.id)
            .bind(tool)
            .execute(&e.svc.pool)
            .await
            .unwrap();
        let t = e.task(t.id).await;
        e.svc
            .run_scheduled_task_now(e.ws, e.user, t.id)
            .await
            .unwrap();
        let r = e.runs(t.id).await.pop().unwrap();
        assert_eq!(
            (r.state.as_str(), r.summary.as_str()),
            (state, summary),
            "{tool}"
        );
        assert!(r.error.contains(error), "{tool}: {}", r.error);
    }

    // Without the Custom App runtime a due task fails clearly.
    let mut off = e.svc.clone();
    off.custom_app_mcp = None;
    off.run_scheduled_task_now(e.ws, e.user, t.id)
        .await
        .unwrap();
    let r = e.runs(t.id).await.pop().unwrap();
    assert_eq!(
        r.error,
        "Custom app unavailable: custom apps are not configured"
    );

    // A stuck Custom App run is failed after its timeout plus a minute.
    let run = qt::create_scheduled_run(&e.svc.pool, t.id, "manual")
        .await
        .unwrap()
        .unwrap();
    e.backdate(run.id, 5).await;
    e.svc.settle_scheduled().await.unwrap();
    assert_eq!(
        e.runs(t.id)
            .await
            .into_iter()
            .find(|r| r.id == run.id)
            .unwrap()
            .state,
        "running"
    );
    e.backdate(run.id, 12).await;
    e.svc.settle_scheduled().await.unwrap();
    let r = e
        .runs(t.id)
        .await
        .into_iter()
        .find(|r| r.id == run.id)
        .unwrap();
    assert_eq!(r.error, "It stopped before finishing.");

    // A task with no tool configured fails without calling anything.
    sqlx::query("UPDATE scheduled_tasks SET custom_app_id = NULL WHERE id = $1")
        .bind(t.id)
        .execute(&e.svc.pool)
        .await
        .unwrap();
    e.svc
        .run_scheduled_task_now(e.ws, e.user, t.id)
        .await
        .unwrap();
    assert_eq!(
        e.runs(t.id).await.pop().unwrap().error,
        "Custom app or tool is not configured."
    );
}
