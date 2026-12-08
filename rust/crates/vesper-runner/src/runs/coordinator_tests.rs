//! Ports of `coordinator_test.go`. The Go tests also read the Needs You
//! inbox (`ListInbox`, not ported) and read the saved Space memory back
//! through `memory.Get`; here [`RowSaver`] writes the memory row and the test
//! reads it with SQL.

use sqlx::PgPool;
use vesper_db::testdb;
use vesper_harness::agentdef::Mode;

use super::*;
use crate::personas::service as personas;
use crate::runs::{PURPOSE_CHAT, PURPOSE_SPACE_COORDINATOR};
use crate::store::runs as q;

struct Env {
    svc: Service,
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
    Some(Env {
        svc: Service::new(pool),
        ws: me.workspace_id,
        user: me.id,
        _db: db,
    })
}

impl Env {
    async fn chat(&self, id: Uuid) -> ChatSession {
        qc::get_chat_session(&self.svc.pool, id, self.ws)
            .await
            .unwrap()
            .unwrap()
    }

    async fn post(&self, chat: Uuid, body: &str) -> Result<(), AppError> {
        self.svc
            .post_chat_message(
                self.ws,
                self.user,
                chat,
                ChatMessageInput {
                    body: body.to_owned(),
                    ..ChatMessageInput::default()
                },
            )
            .await
            .map(|_| ())
    }

    async fn finish(
        &self,
        chat: &ChatSession,
        input: &CoordinatorTurnFinishInput,
    ) -> Result<bool, AppError> {
        let mut conn = self.svc.pool.acquire().await.unwrap();
        record_coordinator_child_turn_finish(&mut conn, chat, input).await
    }

    async fn sync(&self, chat: Uuid) {
        let mut conn = self.svc.pool.acquire().await.unwrap();
        sync_coordinator_child_state(&mut conn, chat).await.unwrap();
    }
}

/// Writes the approved proposal as a `memories` row, as `memory.Save` does.
struct RowSaver;

impl SpaceMemorySaver for RowSaver {
    fn save_space_memory<'a>(
        &'a self,
        conn: &'a mut PgConnection,
        input: &'a SpaceMemoryInput,
    ) -> BoxFuture<'a, Result<Uuid, AppError>> {
        Box::pin(async move {
            sqlx::query_scalar(
                "INSERT INTO memories (workspace_id, user_id, space_id, title, summary, body, type, tags, source, source_chat_id, source_run_id)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) RETURNING id",
            )
            .bind(input.workspace_id)
            .bind(input.user_id)
            .bind(input.space_id)
            .bind(&input.title)
            .bind(&input.summary)
            .bind(&input.body)
            .bind(&input.memory_type)
            .bind(&input.tags)
            .bind(&input.source_label)
            .bind(input.source_chat_id)
            .bind(input.source_run_id)
            .fetch_one(conn)
            .await
            .map_err(AppError::internal)
        })
    }
}

fn err_text(r: Result<impl std::fmt::Debug, AppError>) -> String {
    r.unwrap_err().to_string()
}

async fn count_history(pool: &PgPool, chat: Uuid) -> i64 {
    qc::count_chat_history(pool, chat).await.unwrap().unwrap()
}

#[tokio::test]
async fn space_coordinator_enable_spawn_lifecycle_and_concurrency() {
    let Some(e) = env().await else { return };
    let ps = personas::Service {
        pool: e.svc.pool.clone(),
    };
    let owner = personas::Owner {
        workspace_id: e.ws,
        user_id: e.user,
    };
    let judy = ps
        .create(
            owner,
            &personas::NewInput {
                name: "Judy".to_owned(),
                code: Some(true),
                ..personas::NewInput::default()
            },
        )
        .await
        .unwrap();
    let iris = ps
        .create(
            owner,
            &personas::NewInput {
                name: "Iris".to_owned(),
                ..personas::NewInput::default()
            },
        )
        .await
        .unwrap();

    let budget = 10_000;
    let sp = e
        .svc
        .create_space(
            e.ws,
            e.user,
            SpaceInput {
                name: Some("Vesper".to_owned()),
                persona_id: Some(judy.id),
                coordinator_enabled: Some(true),
                coordinator_max_parallel: Some(2),
                coordinator_thread_budget_tokens: Some(budget),
                ..SpaceInput::default()
            },
        )
        .await
        .unwrap();
    let coord_id = sp
        .coordinator_chat_id
        .expect("enabling Space Coordinator must create and pin coordinator_chat_id");

    // Starting a turn on the Coordinator chat creates a run with
    // purpose = 'space_coordinator' and an orchestration-only spec (even
    // though Judy can code).
    e.post(coord_id, "Kick off parallel work").await.unwrap();
    let coord_chat = e.chat(coord_id).await;
    let coord_run = q::get_run(
        &e.svc.pool,
        coord_chat
            .current_run_id
            .expect("coordinator chat did not create a run"),
        e.ws,
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(coord_run.purpose, PURPOSE_SPACE_COORDINATOR);
    let coord_spec = crate::runs::spec(&coord_run).unwrap();
    assert!(
        coord_spec.mode("repo:write") == Mode::Denied && coord_spec.option("readonly") == "true",
        "coordinator spec must be orchestration-only, got {coord_spec:?}"
    );

    // Spawn child 1 defaulting to the Space's persona (Judy) with explicit fast tier.
    let c1 = e
        .svc
        .spawn_space_thread(
            e.ws,
            e.user,
            coord_id,
            SpawnSpaceThreadInput {
                title: "Fix migration bug".to_owned(),
                brief: "Inspect 00242 and add regression test.".to_owned(),
                tier: COORDINATOR_TIER_FAST.to_owned(),
                ..SpawnSpaceThreadInput::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(c1.persona_id, Some(judy.id), "Space default Judy");
    assert_eq!(c1.token_budget_cap, Some(budget), "inherited cap");
    let child1_chat = e.chat(c1.chat_id).await;
    assert!(
        child1_chat.parent_chat_id.is_none(),
        "coordinator child must NOT set parent_chat_id (reserved for read-only asides)"
    );
    assert_eq!(child1_chat.parent_coordinator_chat_id, Some(coord_id));
    // Child 1 keeps Judy's coding capability (not stripped like an aside).
    let child1_run = q::get_run(&e.svc.pool, child1_chat.current_run_id.unwrap(), e.ws)
        .await
        .unwrap()
        .unwrap();
    let child1_spec = crate::runs::spec(&child1_run).unwrap();
    assert!(
        child1_run.purpose == PURPOSE_CHAT && child1_spec.mode("repo:write") == Mode::Allowed,
        "child 1 run purpose={} repo:write={:?}, want chat + allowed",
        child1_run.purpose,
        child1_spec.mode("repo:write")
    );

    // Spawn child 2 using cross-persona override (Iris by name).
    let c2 = e
        .svc
        .spawn_space_thread(
            e.ws,
            e.user,
            coord_id,
            SpawnSpaceThreadInput {
                title: "Research API docs".to_owned(),
                brief: "Compare rate-limit headers.".to_owned(),
                persona: "Iris".to_owned(),
                tier: COORDINATOR_TIER_AUTO.to_owned(),
                ..SpawnSpaceThreadInput::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(c2.persona_id, Some(iris.id), "Iris by name");

    // Third concurrent child must be refused by coordinator_max_parallel = 2.
    let third = SpawnSpaceThreadInput {
        title: "Third worker".to_owned(),
        brief: "Should hit concurrency cap.".to_owned(),
        ..SpawnSpaceThreadInput::default()
    };
    let err = err_text(
        e.svc
            .spawn_space_thread(e.ws, e.user, coord_id, third)
            .await,
    );
    assert!(
        err.contains("at most 2 parallel child threads"),
        "third spawn err = {err}"
    );

    // list_space_threads returns both children and active count = 2.
    let list = e
        .svc
        .list_space_threads(e.ws, e.user, sp.id, &[], 50)
        .await
        .unwrap();
    assert!(
        list.active_count == 2 && list.threads.len() == 2,
        "list_space_threads = active:{} len:{}, want 2/2",
        list.active_count,
        list.threads.len()
    );

    // Simulate child 1 finishing a turn cleanly under budget: silent completion
    // (no Coordinator message added).
    let before = count_history(&e.svc.pool, coord_id).await;
    q::add_run_usage(
        &e.svc.pool,
        &q::AddRunUsageParams {
            id: child1_run.id,
            input_tokens: 2000,
            output_tokens: 500,
            ..q::AddRunUsageParams::default()
        },
    )
    .await
    .unwrap();
    // Record an untrusted mail tool call on child 1 to verify taint
    // propagation into the digest.
    q::add_run_event(
        &e.svc.pool,
        child1_run.id,
        "tool_call",
        &serde_json::json!({"tool": "mail_read_thread"}),
    )
    .await
    .unwrap();
    let paused = e
        .finish(
            &child1_chat,
            &CoordinatorTurnFinishInput {
                replied: true,
                reply: "Fixed migration and verified tests.".to_owned(),
                code_changes: br#"[{"path":"server/migrations/00242_space_coordinator.sql"}]"#
                    .to_vec(),
                branches: vec!["fix/migration".to_owned()],
                ..CoordinatorTurnFinishInput::default()
            },
        )
        .await
        .unwrap();
    assert!(!paused);
    assert_eq!(
        count_history(&e.svc.pool, coord_id).await,
        before,
        "silent child completion posted messages to the Coordinator"
    );

    // Digest captures outcome, changed files, tokens, and taint provenance.
    let dig = e
        .svc
        .read_thread_digest(e.ws, e.user, sp.id, c1.chat_id, false, 2)
        .await
        .unwrap();
    assert!(
        dig.coordinator_state == COORDINATOR_STATE_READY_FOR_REVIEW
            && dig.tokens_used == 2500
            && dig.tainted
            && dig.taint_sources == ["mail_read_thread"],
        "digest = {dig:?}"
    );
    let detail = dig.digest.as_ref().expect("digest detail");
    assert_eq!(
        detail.files_changed,
        ["server/migrations/00242_space_coordinator.sql"]
    );

    // Coordinator can mark reviewed child 1 resolved; slot opens up for a 3rd spawn.
    e.svc
        .update_space_thread_state(
            e.ws,
            e.user,
            coord_id,
            c1.chat_id,
            COORDINATOR_STATE_RESOLVED,
            "Reviewed and merged",
        )
        .await
        .unwrap();
    e.svc
        .spawn_space_thread(
            e.ws,
            e.user,
            coord_id,
            SpawnSpaceThreadInput {
                title: "Third worker after resolve".to_owned(),
                brief: "Now allowed.".to_owned(),
                ..SpawnSpaceThreadInput::default()
            },
        )
        .await
        .expect("spawn after resolving slot failed");
}

#[tokio::test]
async fn space_coordinator_budget_pause_approvals_and_memory_proposals() {
    let Some(e) = env().await else { return };
    let sp = e
        .svc
        .create_space(
            e.ws,
            e.user,
            SpaceInput {
                name: Some("Infra".to_owned()),
                coordinator_enabled: Some(true),
                coordinator_thread_budget_tokens: Some(5_000),
                ..SpaceInput::default()
            },
        )
        .await
        .unwrap();
    let coord_id = sp.coordinator_chat_id.unwrap();

    let child_res = e
        .svc
        .spawn_space_thread(
            e.ws,
            e.user,
            coord_id,
            SpawnSpaceThreadInput {
                title: "Heavy refactor".to_owned(),
                brief: "Refactor query planner.".to_owned(),
                ..SpawnSpaceThreadInput::default()
            },
        )
        .await
        .unwrap();
    let child_chat = e.chat(child_res.chat_id).await;
    let run_id = child_chat.current_run_id.unwrap();

    // Exceeding the soft token cap post-turn flips the child to paused_budget.
    q::add_run_usage(
        &e.svc.pool,
        &q::AddRunUsageParams {
            id: run_id,
            input_tokens: 4500,
            output_tokens: 1200,
            ..q::AddRunUsageParams::default()
        },
    )
    .await
    .unwrap();
    let paused = e
        .finish(
            &child_chat,
            &CoordinatorTurnFinishInput {
                replied: true,
                reply: "Halfway through refactor.".to_owned(),
                ..CoordinatorTurnFinishInput::default()
            },
        )
        .await
        .unwrap();
    assert!(paused, "expected budget pause");

    // Both post_chat_message and steer_space_thread must refuse while paused_budget.
    let err = err_text(e.post(child_chat.id, "keep going").await);
    assert!(err.contains("paused on its token budget"), "{err}");
    let err = err_text(
        e.svc
            .steer_space_thread(e.ws, e.user, coord_id, child_chat.id, "keep going")
            .await,
    );
    assert!(err.contains("paused on its token budget"), "{err}");
    assert!(
        e.svc
            .update_space_thread_state(
                e.ws,
                e.user,
                coord_id,
                child_chat.id,
                COORDINATOR_STATE_RESOLVED,
                ""
            )
            .await
            .is_err(),
        "update_space_thread_state should refuse while paused_budget"
    );

    // Person continues with +10,000 tokens: cap rises above current spend
    // (5700 + 10000 = 15700) and state unlocks.
    let continued = e
        .svc
        .decide_paused_budget_thread(
            e.ws,
            e.user,
            sp.id,
            child_chat.id,
            BudgetDecisionInput {
                action: "continue".to_owned(),
                add_tokens: 10_000,
                ..BudgetDecisionInput::default()
            },
        )
        .await
        .unwrap();
    assert!(
        continued.token_budget_cap == Some(15_700)
            && continued.coordinator_state.as_deref() == Some(COORDINATOR_STATE_READY_FOR_REVIEW),
        "continued thread cap={:?} state={:?}",
        continued.token_budget_cap,
        continued.coordinator_state
    );

    // Pending approval on child thread forces waiting_on_you and blocks
    // Coordinator steer/resolve.
    qc::set_chat_run_state(&e.svc.pool, child_chat.id, Some(run_id), "idle")
        .await
        .unwrap()
        .unwrap();
    let ap = q::create_approval(
        &e.svc.pool,
        &q::CreateApprovalParams {
            workspace_id: e.ws,
            run_id,
            chat_id: Some(child_chat.id),
            agent_id: child_chat.agent_id,
            scope: "repo:push".to_owned(),
            action_summary: "Push branch".to_owned(),
            action_detail: serde_json::json!({}),
            risk_summary: "Push to remote".to_owned(),
        },
    )
    .await
    .unwrap()
    .unwrap();
    e.sync(child_chat.id).await;
    assert_eq!(
        e.chat(child_chat.id).await.coordinator_state.as_deref(),
        Some(COORDINATOR_STATE_WAITING_ON_YOU)
    );
    let err = err_text(
        e.svc
            .steer_space_thread(e.ws, e.user, coord_id, child_chat.id, "go ahead")
            .await,
    );
    assert!(err.contains("waiting on the person's approval"), "{err}");
    assert!(
        e.svc
            .update_space_thread_state(
                e.ws,
                e.user,
                coord_id,
                child_chat.id,
                COORDINATOR_STATE_RESOLVED,
                ""
            )
            .await
            .is_err(),
        "update_space_thread_state should refuse while pending approvals exist"
    );

    // Resolving the approval returns the idle child to ready_for_review.
    q::decide_approval(&e.svc.pool, ap.id, "approved", Some(e.user), "")
        .await
        .unwrap()
        .unwrap();
    e.sync(child_chat.id).await;
    assert_eq!(
        e.chat(child_chat.id).await.coordinator_state.as_deref(),
        Some(COORDINATOR_STATE_READY_FOR_REVIEW)
    );

    // A Space memory proposal writes to Space memory only on approval.
    let prop = e
        .svc
        .propose_space_memory(
            e.ws,
            e.user,
            coord_id,
            None,
            "Always run sqlc after migrations",
            "Run make gen after touching migrations.",
            "Avoids CI codegen failures",
        )
        .await
        .unwrap();
    assert_eq!(
        e.svc
            .list_space_memory_proposals(e.ws, e.user, sp.id, "pending", 0)
            .await
            .unwrap()
            .len(),
        1
    );
    let decided = e
        .svc
        .decide_space_memory_proposal(&RowSaver, e.ws, e.user, sp.id, prop.id, true)
        .await
        .unwrap();
    assert!(
        decided.state == "approved" && decided.memory_id.is_some(),
        "decided proposal = {decided:?}, want approved with memory_id"
    );
    let (title, memory_space, body): (String, Option<Uuid>, String) =
        sqlx::query_as("SELECT title, space_id, body FROM memories WHERE id = $1")
            .bind(decided.memory_id.unwrap())
            .fetch_one(&e.svc.pool)
            .await
            .unwrap();
    assert_eq!(title, "Always run sqlc after migrations");
    assert_eq!(memory_space, Some(sp.id));
    assert_eq!(
        body,
        "Run make gen after touching migrations.\n\nWhy: Avoids CI codegen failures"
    );
    let again = err_text(
        e.svc
            .decide_space_memory_proposal(&RowSaver, e.ws, e.user, sp.id, prop.id, false)
            .await,
    );
    assert!(again.contains("already been approved"), "{again}");
}
