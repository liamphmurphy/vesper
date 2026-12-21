//! Control-plane jobs on the Node Link spine: a run with the workflow purpose
//! but no workflow run or step must compile and complete on a node.
use super::*;
use crate::workers::{ControlPlaneJobMeta, enqueue_control_plane_job_run_with_options};

// Regression: a workflow-purpose run without a workflow step used to fail to
// compile (RowNotFound loading step images), and the dispatcher requeued it on
// every tick forever.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn golden_spine_runs_a_control_plane_job_that_has_no_workflow_step() {
    let Some(spine) = Spine::start().await else {
        return;
    };
    let run_id = enqueue_control_plane_job_run_with_options(
        &spine.pool,
        spine.workspace_id,
        Some(spine.user_id),
        "codex",
        "gpt-5",
        "Suggest things.",
        "Suggest things to do.",
        &ControlPlaneJobMeta::ChatSuggestions {
            workspace_id: spine.workspace_id,
            user_id: spine.user_id,
            space_id: None,
            attempted_at: chrono::Utc::now(),
        },
        &[],
    )
    .await
    .expect("enqueue the control-plane run");
    let no_workflow: i64 =
        sqlx::query_scalar("SELECT count(*) FROM workflow_steps WHERE agent_run_id = $1")
            .bind(run_id)
            .fetch_one(&spine.pool)
            .await
            .unwrap();
    assert_eq!(no_workflow, 0);

    let mut state = String::new();
    for _ in 0..200 {
        state = sqlx::query_scalar("SELECT state FROM runs WHERE id = $1")
            .bind(run_id)
            .fetch_one(&spine.pool)
            .await
            .unwrap();
        if matches!(state.as_str(), "completed" | "failed" | "cancelled") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    spine.stop().await;
    assert_eq!(state, "completed");
}

// The ordinary fake harness returns conversational text, not a proposal.
// Verify recovery through the real Node Link settlement path.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn golden_spine_wisp_draft_rejects_a_non_contract_without_starting_work() {
    let Some(spine) = Spine::start().await else {
        return;
    };
    let (ws, user) = (spine.workspace_id, spine.user_id);
    spine
        .runs
        .update_wisp_settings(ws, user, true, 0)
        .await
        .unwrap();
    let input = serde_json::from_value(serde_json::json!({
        "request_key":Uuid::now_v7(),"prompt":"Watch my builds","timezone":"UTC"
    }))
    .unwrap();
    let mut d = spine.runs.draft_wisp(ws, user, input).await.unwrap();
    for _ in 0..200 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        d = spine.runs.wisp_draft(ws, user, d.id).await.unwrap();
        if d.status != "pending" {
            break;
        }
    }
    let state = spine
        .runs
        .get_goal_state_for_chat(ws, d.chat_id)
        .await
        .unwrap();
    spine.stop().await;
    assert_eq!(d.status, "failed");
    assert!(state.goal.is_none() && state.proposals.is_empty() && state.wake_sources.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn golden_spine_wisp_draft_has_no_tools_or_repository_on_the_wire() {
    let specs = Arc::new(Mutex::new(Vec::<PreparedTurnSpec>::new()));
    let executor: Arc<dyn TurnExecutor> = Arc::new(RecordingTurnExecutor {
        specs: Arc::clone(&specs),
        context_per_turn: 123,
    });
    let Some(spine) = Spine::start_with_executor(Some(executor)).await else {
        return;
    };
    let (ws, user) = (spine.workspace_id, spine.user_id);
    spine
        .runs
        .update_wisp_settings(ws, user, true, 0)
        .await
        .unwrap();
    let input = serde_json::from_value(serde_json::json!({
        "request_key":Uuid::now_v7(),"prompt":"Watch my builds","timezone":"UTC"
    }))
    .unwrap();
    let draft = spine.runs.draft_wisp(ws, user, input).await.unwrap();
    for _ in 0..200 {
        if !specs.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    spine.stop().await;
    let sent = specs.lock().unwrap();
    let spec = sent
        .iter()
        .find(|s| s.run_id == draft.id.to_string())
        .unwrap();
    assert!(spec.mcp_token.is_none());
    assert!(
        spec.repo_checkouts.is_empty() && spec.mcp_servers.is_empty() && spec.scopes.is_empty()
    );
    assert_eq!(serde_json::to_value(spec.policy_mode).unwrap(), "no_tools");
    assert_eq!(spec.effort.as_deref(), Some("low"));
    assert!(
        spec.rules_files
            .iter()
            .any(|f| f.content.contains("Recurring errand with $2/week")
                && f.content.contains("read_only=true"))
    );
}
