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
