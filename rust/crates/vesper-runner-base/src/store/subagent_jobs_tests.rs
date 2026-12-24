use super::*;
use crate::agents::store::{CreateAgentParams, create_agent};
use crate::store::runs::{CreateRunParams, create_run};
use serde_json::json;
use sqlx::PgPool;
use vesper_db::testdb;

struct Env {
    _db: testdb::TestDb,
    pool: PgPool,
    run_id: Uuid,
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
    let run = create_run(
        &pool,
        &CreateRunParams {
            workspace_id: me.workspace_id,
            agent_id: agent.id,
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
    Some(Env {
        _db: db,
        pool,
        run_id: run.id,
    })
}

fn job(run_id: Uuid, prompt: &str) -> CreateSubagentJobParams {
    CreateSubagentJobParams {
        run_id,
        agent_type: "helper".into(),
        role: "port".into(),
        prompt: prompt.into(),
        tier: "standard".into(),
        model: "sonnet".into(),
        effort: "medium".into(),
        requested_tier: "auto".into(),
        reason: "because".into(),
        batch_id: Some(Uuid::new_v4()),
        isolated: true,
    }
}

#[tokio::test]
async fn jobs_are_claimed_in_order_and_finished() {
    let Some(e) = env().await else { return };
    let pool = &e.pool;

    let a = create_subagent_job(pool, &job(e.run_id, "a"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(a.status, "queued");
    assert!(a.isolated);
    assert_eq!(a.conflict_files, json!([]));
    let b = create_subagent_job(pool, &job(e.run_id, "b"))
        .await
        .unwrap()
        .unwrap();
    let c = create_subagent_job(pool, &job(e.run_id, "c"))
        .await
        .unwrap()
        .unwrap();

    let claimed = claim_next_subagent_job(pool, e.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claimed.id, a.id);
    assert_eq!(claimed.status, "running");
    assert!(claimed.started_at.is_some());

    complete_subagent_job(
        pool,
        &CompleteSubagentJobParams {
            result_text: "done".into(),
            input_tokens: 10,
            output_tokens: 20,
            cached_tokens: 5,
            cost_usd: Some(0.25),
            tool_calls: 3,
            id: a.id,
        },
    )
    .await
    .unwrap();
    let got = get_subagent_job(pool, a.id).await.unwrap().unwrap();
    assert_eq!(got.status, "completed");
    assert_eq!(got.result_text, "done");
    assert_eq!(
        (got.input_tokens, got.output_tokens, got.cached_tokens),
        (10, 20, 5)
    );
    assert_eq!(got.cost_usd, Some(0.25));
    assert_eq!(got.tool_calls, 3);
    assert!(got.completed_at.is_some());

    set_subagent_job_worktree_result(
        pool,
        &SetSubagentJobWorktreeResultParams {
            merge_status: "conflict".into(),
            files_changed: 2,
            lines_added: 7,
            lines_removed: 1,
            conflict_files: json!(["x.rs"]),
            diff_patch: "--- a\n+++ b\n".into(),
            id: a.id,
        },
    )
    .await
    .unwrap();
    let got = get_subagent_job(pool, a.id).await.unwrap().unwrap();
    assert_eq!(got.merge_status, "conflict");
    assert_eq!(
        (got.files_changed, got.lines_added, got.lines_removed),
        (2, 7, 1)
    );
    assert_eq!(got.conflict_files, json!(["x.rs"]));

    let claimed = claim_next_subagent_job(pool, e.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claimed.id, b.id);
    fail_subagent_job(
        pool,
        &FailSubagentJobParams {
            error: "boom".into(),
            input_tokens: 1,
            output_tokens: 2,
            cached_tokens: 0,
            cost_usd: None,
            tool_calls: 0,
            id: b.id,
        },
    )
    .await
    .unwrap();
    let got = get_subagent_job(pool, b.id).await.unwrap().unwrap();
    assert_eq!(
        (got.status.as_str(), got.error.as_str()),
        ("failed", "boom")
    );
    assert_eq!(got.cost_usd, None);

    cancel_pending_subagent_jobs_returning(pool, "run ended", e.run_id)
        .await
        .unwrap();
    let all = list_subagent_jobs_for_run(pool, e.run_id).await.unwrap();
    let states: Vec<_> = all.iter().map(|j| (j.id, j.status.as_str())).collect();
    assert_eq!(
        states,
        vec![(a.id, "completed"), (b.id, "failed"), (c.id, "canceled")]
    );
    assert_eq!(all[2].error, "run ended");

    assert!(
        claim_next_subagent_job(pool, e.run_id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        get_subagent_job(pool, Uuid::new_v4())
            .await
            .unwrap()
            .is_none()
    );
}
