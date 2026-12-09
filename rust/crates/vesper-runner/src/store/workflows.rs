//! Port of the sqlc queries in `server/internal/store/queries/workflows.sql` the
//! runs and runner packages call.

use super::models::{Workflow, WorkflowProposal, WorkflowRun, WorkflowStep};
use chrono::{DateTime, Utc};
use sqlx::PgExecutor;
use uuid::Uuid;

/// Go's `store.ActiveWorkflowRunsRow`.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct ActiveWorkflowRunsRow {
    pub id: Uuid,
    pub chat_id: Uuid,
}

/// ActiveWorkflowRuns.
pub async fn active_workflow_runs<'e>(
    db: impl PgExecutor<'e>,
) -> sqlx::Result<Vec<ActiveWorkflowRunsRow>> {
    sqlx::query_as(r#"SELECT id, chat_id FROM workflow_runs WHERE state IN ('running', 'waiting') ORDER BY created_at LIMIT 100"#)
        .fetch_all(db)
        .await
}

/// CountFailedWorkflowChecks.
pub async fn count_failed_workflow_checks<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
    node_id: &str,
) -> sqlx::Result<i64> {
    sqlx::query_scalar(r#"SELECT count(*) FROM workflow_steps WHERE run_id = $1 AND node_id = $2 AND check_result = 'failed' AND state IN ('done', 'stale')"#)
        .bind(run_id)
        .bind(node_id)
        .fetch_one(db)
        .await
}

/// CountWorkflowStepImages.
pub async fn count_workflow_step_images<'e>(
    db: impl PgExecutor<'e>,
    step_id: Uuid,
) -> sqlx::Result<i64> {
    sqlx::query_scalar(r#"SELECT count(*) FROM workflow_step_images WHERE step_id = $1"#)
        .bind(step_id)
        .fetch_one(db)
        .await
}

/// CreateWorkflow.
pub async fn create_workflow<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
    name: &str,
    description: &str,
    draft: &serde_json::Value,
) -> sqlx::Result<Option<Workflow>> {
    sqlx::query_as(r#"INSERT INTO workflows (workspace_id, user_id, name, description, draft) VALUES ($1, $2, $3, $4, $5) RETURNING id, workspace_id, user_id, name, description, draft, published, published_version, created_at, updated_at"#)
        .bind(workspace_id)
        .bind(user_id)
        .bind(name)
        .bind(description)
        .bind(draft)
        .fetch_optional(db)
        .await
}

/// `CreateWorkflowLibraryItem`'s parameters.
#[derive(Debug, Clone, Default)]
pub struct CreateWorkflowLibraryItemParams {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub title: String,
    pub filename: String,
    pub size_bytes: i64,
    pub blob_key: String,
    pub chat_id: Option<Uuid>,
}

/// CreateWorkflowLibraryItem.
pub async fn create_workflow_library_item<'e>(
    db: impl PgExecutor<'e>,
    p: &CreateWorkflowLibraryItemParams,
) -> sqlx::Result<Option<super::models::LibraryItem>> {
    sqlx::query_as(r#"INSERT INTO library_items (workspace_id, user_id, kind, title, filename, content_type, size_bytes, blob_key, chat_id)
VALUES ($1, $2, 'document', $3, $4, 'text/markdown; charset=utf-8', $5, $6, $7) RETURNING id, workspace_id, user_id, kind, title, filename, content_type, size_bytes, blob_key, chat_id, message_id, persona_id, created_at, reference, reference_persona_id, source, url, note, site, video_id, link_status, summary, duration_ms, width, height, poster_key, peaks, method, detail, source_id, source_stamp"#)
        .bind(p.workspace_id)
        .bind(p.user_id)
        .bind(&p.title)
        .bind(&p.filename)
        .bind(p.size_bytes)
        .bind(&p.blob_key)
        .bind(p.chat_id)
        .fetch_optional(db)
        .await
}

/// CreateWorkflowProposal.
pub async fn create_workflow_proposal<'e>(
    db: impl PgExecutor<'e>,
    workflow_id: Uuid,
    chat_id: Option<Uuid>,
    summary: &str,
    ops: &serde_json::Value,
    graph: &serde_json::Value,
) -> sqlx::Result<Option<WorkflowProposal>> {
    sqlx::query_as(r#"INSERT INTO workflow_proposals (workflow_id, chat_id, summary, ops, graph) VALUES ($1, $2, $3, $4, $5) RETURNING id, workflow_id, chat_id, summary, ops, graph, state, created_at"#)
        .bind(workflow_id)
        .bind(chat_id)
        .bind(summary)
        .bind(ops)
        .bind(graph)
        .fetch_optional(db)
        .await
}

/// `CreateWorkflowRun`'s parameters.
#[derive(Debug, Clone)]
pub struct CreateWorkflowRunParams {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub chat_id: Uuid,
    pub workflow_id: Option<Uuid>,
    pub message_id: Option<Uuid>,
    pub name: String,
    pub version: i32,
    pub graph: serde_json::Value,
    pub input: String,
}

/// CreateWorkflowRun.
pub async fn create_workflow_run<'e>(
    db: impl PgExecutor<'e>,
    p: &CreateWorkflowRunParams,
) -> sqlx::Result<Option<WorkflowRun>> {
    sqlx::query_as(r#"INSERT INTO workflow_runs (workspace_id, user_id, chat_id, workflow_id, message_id, name, version, graph, input)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) RETURNING id, workspace_id, user_id, chat_id, workflow_id, message_id, name, version, graph, input, state, revision_note, error, created_at, finished_at, trigger_id, origin_workflow_run_id, causation_depth, untrusted_input"#)
        .bind(p.workspace_id)
        .bind(p.user_id)
        .bind(p.chat_id)
        .bind(p.workflow_id)
        .bind(p.message_id)
        .bind(&p.name)
        .bind(p.version)
        .bind(&p.graph)
        .bind(&p.input)
        .fetch_optional(db)
        .await
}

/// `CreateWorkflowStep`'s parameters.
#[derive(Debug, Clone)]
pub struct CreateWorkflowStepParams {
    pub run_id: Uuid,
    pub node_id: String,
    pub attempt: i32,
    pub state: String,
    pub output: String,
    pub agent_run_id: Option<Uuid>,
}

/// CreateWorkflowStep.
pub async fn create_workflow_step<'e>(
    db: impl PgExecutor<'e>,
    p: &CreateWorkflowStepParams,
) -> sqlx::Result<Option<WorkflowStep>> {
    sqlx::query_as(r#"INSERT INTO workflow_steps (run_id, node_id, attempt, state, output, agent_run_id)
VALUES ($1, $2, $3, $4, $5, $6) RETURNING id, run_id, node_id, attempt, state, output, agent_run_id, decision, note, created_at, finished_at, image_calls, check_result"#)
        .bind(p.run_id)
        .bind(&p.node_id)
        .bind(p.attempt)
        .bind(&p.state)
        .bind(&p.output)
        .bind(p.agent_run_id)
        .fetch_optional(db)
        .await
}

/// `FinishWorkflowStep`'s parameters.
#[derive(Debug, Clone, Default)]
pub struct FinishWorkflowStepParams {
    pub id: Uuid,
    pub state: String,
    pub output: String,
    pub decision: String,
    pub note: String,
}

/// FinishWorkflowStep: a verdict counts only once its step has finished: one
/// cut short is dropped.
pub async fn finish_workflow_step<'e>(
    db: impl PgExecutor<'e>,
    p: &FinishWorkflowStepParams,
) -> sqlx::Result<()> {
    sqlx::query(r#"UPDATE workflow_steps SET state = $2, output = $3, decision = $4, note = $5, finished_at = now(),
  check_result = CASE WHEN state = 'running' AND $2 <> 'done' THEN '' ELSE check_result END
WHERE id = $1"#)
        .bind(p.id)
        .bind(&p.state)
        .bind(&p.output)
        .bind(&p.decision)
        .bind(&p.note)
        .execute(db)
        .await?;
    Ok(())
}

/// GetWorkflow.
pub async fn get_workflow<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Option<Workflow>> {
    sqlx::query_as(r#"SELECT id, workspace_id, user_id, name, description, draft, published, published_version, created_at, updated_at FROM workflows WHERE id = $1 AND workspace_id = $2 AND user_id = $3"#)
        .bind(id)
        .bind(workspace_id)
        .bind(user_id)
        .fetch_optional(db)
        .await
}

/// GetWorkflowRun.
pub async fn get_workflow_run<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Option<WorkflowRun>> {
    sqlx::query_as(r#"SELECT id, workspace_id, user_id, chat_id, workflow_id, message_id, name, version, graph, input, state, revision_note, error, created_at, finished_at, trigger_id, origin_workflow_run_id, causation_depth, untrusted_input FROM workflow_runs WHERE id = $1 AND workspace_id = $2 AND user_id = $3"#)
        .bind(id)
        .bind(workspace_id)
        .bind(user_id)
        .fetch_optional(db)
        .await
}

/// Go's `store.LatestWorkflowStepsRow`: a step with the state of its agent run.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct LatestWorkflowStepsRow {
    pub id: Uuid,
    pub run_id: Uuid,
    pub node_id: String,
    pub attempt: i32,
    pub state: String,
    pub output: String,
    pub agent_run_id: Option<Uuid>,
    pub decision: String,
    pub note: String,
    pub created_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub image_calls: i32,
    pub check_result: String,
    pub agent_run_state: String,
    pub agent_run_outcome: String,
}

/// LatestWorkflowSteps: the newest attempt of each node, with the state of
/// its agent run.
pub async fn latest_workflow_steps<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
) -> sqlx::Result<Vec<LatestWorkflowStepsRow>> {
    sqlx::query_as(r#"SELECT DISTINCT ON (s.node_id) s.id, s.run_id, s.node_id, s.attempt, s.state, s.output, s.agent_run_id, s.decision, s.note, s.created_at, s.finished_at, s.image_calls, s.check_result, coalesce(r.state, '')::text AS agent_run_state, coalesce(r.outcome, '')::text AS agent_run_outcome
FROM workflow_steps s LEFT JOIN runs r ON r.id = s.agent_run_id
WHERE s.run_id = $1 ORDER BY s.node_id, s.attempt DESC"#)
        .bind(run_id)
        .fetch_all(db)
        .await
}

/// ListPublishedWorkflows.
pub async fn list_published_workflows<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Vec<Workflow>> {
    sqlx::query_as(r#"SELECT id, workspace_id, user_id, name, description, draft, published, published_version, created_at, updated_at FROM workflows WHERE workspace_id = $1 AND user_id = $2 AND published IS NOT NULL ORDER BY name, id LIMIT 30"#)
        .bind(workspace_id)
        .bind(user_id)
        .fetch_all(db)
        .await
}

/// Go's `store.ListWorkflowRunImagesRow`: an image with the node and attempt
/// that made it.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ListWorkflowRunImagesRow {
    pub id: Uuid,
    pub step_id: Uuid,
    pub run_id: Uuid,
    pub filename: String,
    pub content_type: String,
    pub size_bytes: i64,
    pub blob_key: String,
    pub created_at: DateTime<Utc>,
    pub node_id: String,
    pub attempt: i32,
}

/// ListWorkflowRunImages.
pub async fn list_workflow_run_images<'e>(
    db: impl PgExecutor<'e>,
    run_id: Uuid,
) -> sqlx::Result<Vec<ListWorkflowRunImagesRow>> {
    sqlx::query_as(r#"SELECT i.id, i.step_id, i.run_id, i.filename, i.content_type, i.size_bytes, i.blob_key, i.created_at, s.node_id, s.attempt FROM workflow_step_images i JOIN workflow_steps s ON s.id = i.step_id
WHERE i.run_id = $1 ORDER BY s.attempt, i.created_at, i.id"#)
        .bind(run_id)
        .fetch_all(db)
        .await
}

/// LiveWorkflowRunsForChat.
pub async fn live_workflow_runs_for_chat<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Uuid,
) -> sqlx::Result<Vec<WorkflowRun>> {
    sqlx::query_as(r#"SELECT id, workspace_id, user_id, chat_id, workflow_id, message_id, name, version, graph, input, state, revision_note, error, created_at, finished_at, trigger_id, origin_workflow_run_id, causation_depth, untrusted_input FROM workflow_runs WHERE chat_id = $1 AND state IN ('running', 'waiting')"#)
        .bind(chat_id)
        .fetch_all(db)
        .await
}

/// LockWorkflow.
pub async fn lock_workflow<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Option<Workflow>> {
    sqlx::query_as(r#"SELECT id, workspace_id, user_id, name, description, draft, published, published_version, created_at, updated_at FROM workflows WHERE id = $1 AND workspace_id = $2 AND user_id = $3 FOR UPDATE"#)
        .bind(id)
        .bind(workspace_id)
        .bind(user_id)
        .fetch_optional(db)
        .await
}

/// LockWorkflowProposal.
pub async fn lock_workflow_proposal<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workflow_id: Uuid,
) -> sqlx::Result<Option<WorkflowProposal>> {
    sqlx::query_as(r#"SELECT id, workflow_id, chat_id, summary, ops, graph, state, created_at FROM workflow_proposals WHERE id = $1 AND workflow_id = $2 FOR UPDATE"#)
        .bind(id)
        .bind(workflow_id)
        .fetch_optional(db)
        .await
}

/// LockWorkflowRun.
pub async fn lock_workflow_run<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
) -> sqlx::Result<Option<WorkflowRun>> {
    sqlx::query_as(r#"SELECT id, workspace_id, user_id, chat_id, workflow_id, message_id, name, version, graph, input, state, revision_note, error, created_at, finished_at, trigger_id, origin_workflow_run_id, causation_depth, untrusted_input FROM workflow_runs WHERE id = $1 FOR UPDATE"#)
        .bind(id)
        .fetch_optional(db)
        .await
}

/// PublishWorkflow.
pub async fn publish_workflow<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
) -> sqlx::Result<Option<Workflow>> {
    sqlx::query_as(r#"UPDATE workflows SET published = draft, published_version = published_version + 1, updated_at = now() WHERE id = $1 RETURNING id, workspace_id, user_id, name, description, draft, published, published_version, created_at, updated_at"#)
        .bind(id)
        .fetch_optional(db)
        .await
}

/// SaveWorkflow.
pub async fn save_workflow<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    name: &str,
    description: &str,
    draft: &serde_json::Value,
) -> sqlx::Result<Option<Workflow>> {
    sqlx::query_as(r#"UPDATE workflows SET name = $2, description = $3, draft = $4, updated_at = now() WHERE id = $1 RETURNING id, workspace_id, user_id, name, description, draft, published, published_version, created_at, updated_at"#)
        .bind(id)
        .bind(name)
        .bind(description)
        .bind(draft)
        .fetch_optional(db)
        .await
}

/// SetWorkflowProposalState.
pub async fn set_workflow_proposal_state<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    state: &str,
) -> sqlx::Result<()> {
    sqlx::query(r#"UPDATE workflow_proposals SET state = $2 WHERE id = $1"#)
        .bind(id)
        .bind(state)
        .execute(db)
        .await?;
    Ok(())
}

/// SetWorkflowRevisionNote.
pub async fn set_workflow_revision_note<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    revision_note: &str,
) -> sqlx::Result<()> {
    sqlx::query(r#"UPDATE workflow_runs SET revision_note = $2 WHERE id = $1"#)
        .bind(id)
        .bind(revision_note)
        .execute(db)
        .await?;
    Ok(())
}

/// SetWorkflowRunState.
pub async fn set_workflow_run_state<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    state: &str,
    error: &str,
) -> sqlx::Result<Option<WorkflowRun>> {
    sqlx::query_as(r#"UPDATE workflow_runs SET state = $2, error = $3,
  finished_at = CASE WHEN $2 IN ('done', 'failed', 'stopped') THEN now() ELSE finished_at END
WHERE id = $1 RETURNING id, workspace_id, user_id, chat_id, workflow_id, message_id, name, version, graph, input, state, revision_note, error, created_at, finished_at, trigger_id, origin_workflow_run_id, causation_depth, untrusted_input"#)
        .bind(id)
        .bind(state)
        .bind(error)
        .fetch_optional(db)
        .await
}

/// SetWorkflowStepOutput.
pub async fn set_workflow_step_output<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    output: &str,
    check_result: &str,
) -> sqlx::Result<()> {
    sqlx::query(r#"UPDATE workflow_steps SET output = $2, check_result = $3 WHERE id = $1"#)
        .bind(id)
        .bind(output)
        .bind(check_result)
        .execute(db)
        .await?;
    Ok(())
}

/// SettleWorkflowCheck.
pub async fn settle_workflow_check<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    check_result: &str,
    note: &str,
) -> sqlx::Result<()> {
    sqlx::query(r#"UPDATE workflow_steps SET state = 'done', check_result = $2, note = $3, finished_at = now() WHERE id = $1"#)
        .bind(id)
        .bind(check_result)
        .bind(note)
        .execute(db)
        .await?;
    Ok(())
}

/// SupersedeWorkflowProposals.
pub async fn supersede_workflow_proposals<'e>(
    db: impl PgExecutor<'e>,
    workflow_id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(r#"UPDATE workflow_proposals SET state = 'discarded' WHERE workflow_id = $1 AND state = 'pending'"#)
        .bind(workflow_id)
        .execute(db)
        .await?;
    Ok(())
}

/// WorkflowRunForAgentRun.
pub async fn workflow_run_for_agent_run<'e>(
    db: impl PgExecutor<'e>,
    agent_run_id: Option<Uuid>,
) -> sqlx::Result<Option<WorkflowRun>> {
    sqlx::query_as(r#"SELECT r.id, r.workspace_id, r.user_id, r.chat_id, r.workflow_id, r.message_id, r.name, r.version, r.graph, r.input, r.state, r.revision_note, r.error, r.created_at, r.finished_at, r.trigger_id, r.origin_workflow_run_id, r.causation_depth, r.untrusted_input FROM workflow_runs r JOIN workflow_steps s ON s.run_id = r.id WHERE s.agent_run_id = $1"#)
        .bind(agent_run_id)
        .fetch_optional(db)
        .await
}

/// WorkflowRunForMessage.
pub async fn workflow_run_for_message<'e>(
    db: impl PgExecutor<'e>,
    message_id: Option<Uuid>,
) -> sqlx::Result<Option<WorkflowRun>> {
    sqlx::query_as(r#"SELECT id, workspace_id, user_id, chat_id, workflow_id, message_id, name, version, graph, input, state, revision_note, error, created_at, finished_at, trigger_id, origin_workflow_run_id, causation_depth, untrusted_input FROM workflow_runs WHERE message_id = $1"#)
        .bind(message_id)
        .fetch_optional(db)
        .await
}

/// WorkflowStepForAgentRun.
pub async fn workflow_step_for_agent_run<'e>(
    db: impl PgExecutor<'e>,
    agent_run_id: Option<Uuid>,
) -> sqlx::Result<Option<WorkflowStep>> {
    sqlx::query_as(r#"SELECT id, run_id, node_id, attempt, state, output, agent_run_id, decision, note, created_at, finished_at, image_calls, check_result FROM workflow_steps WHERE agent_run_id = $1 FOR UPDATE"#)
        .bind(agent_run_id)
        .fetch_optional(db)
        .await
}

/// Parameters of [`create_triggered_workflow_run`].
#[derive(Debug, Clone, PartialEq)]
pub struct CreateTriggeredWorkflowRunParams {
    pub workspace_id: uuid::Uuid,
    pub user_id: uuid::Uuid,
    pub chat_id: uuid::Uuid,
    pub workflow_id: Option<uuid::Uuid>,
    pub message_id: Option<uuid::Uuid>,
    pub name: String,
    pub version: i32,
    pub graph: serde_json::Value,
    pub input: String,
    pub trigger_id: Option<uuid::Uuid>,
    pub origin_workflow_run_id: Option<uuid::Uuid>,
    pub causation_depth: i32,
    pub untrusted_input: bool,
}

/// CreateTriggeredWorkflowRun.
pub async fn create_triggered_workflow_run<'e>(
    db: impl sqlx::PgExecutor<'e>,
    p: &CreateTriggeredWorkflowRunParams,
) -> sqlx::Result<Option<super::models::WorkflowRun>> {
    sqlx::query_as(
        "INSERT INTO workflow_runs (
  workspace_id, user_id, chat_id, workflow_id, message_id,
  name, version, graph, input, trigger_id, origin_workflow_run_id, causation_depth, untrusted_input
) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13) RETURNING id, workspace_id, user_id, chat_id, workflow_id, message_id, name, version, graph, input, state, revision_note, error, created_at, finished_at, trigger_id, origin_workflow_run_id, causation_depth, untrusted_input",
    )
    .bind(p.workspace_id)
    .bind(p.user_id)
    .bind(p.chat_id)
    .bind(p.workflow_id)
    .bind(p.message_id)
    .bind(&p.name)
    .bind(p.version)
    .bind(&p.graph)
    .bind(&p.input)
    .bind(p.trigger_id)
    .bind(p.origin_workflow_run_id)
    .bind(p.causation_depth)
    .bind(p.untrusted_input)
    .fetch_optional(db)
    .await
}

/// `CreateWorkflowStepImage`'s parameters.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CreateWorkflowStepImageParams {
    pub step_id: Uuid,
    pub run_id: Uuid,
    pub filename: String,
    pub content_type: String,
    pub size_bytes: i64,
    pub blob_key: String,
}

/// `CreateWorkflowStepImage` (`workflows.sql`). Returns the new row's id
/// (the first column of sqlc's `RETURNING`): `workflow_step_images` has no
/// generated row struct, and no caller reads the rest.
pub async fn create_workflow_step_image<'e>(
    db: impl PgExecutor<'e>,
    p: &CreateWorkflowStepImageParams,
) -> sqlx::Result<Uuid> {
    sqlx::query_scalar(
        r#"INSERT INTO workflow_step_images (step_id, run_id, filename, content_type, size_bytes, blob_key)
VALUES ($1, $2, $3, $4, $5, $6) RETURNING id, step_id, run_id, filename, content_type, size_bytes, blob_key, created_at"#,
    )
    .bind(p.step_id)
    .bind(p.run_id)
    .bind(&p.filename)
    .bind(&p.content_type)
    .bind(p.size_bytes)
    .bind(&p.blob_key)
    .fetch_one(db)
    .await
}
