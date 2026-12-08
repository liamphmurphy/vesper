//! Port of the sqlc queries in `server/internal/store/queries/workflows.sql` the
//! runs and runner packages call.

// @port:workflows

// @port:automations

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

/// GetWorkflow.
pub async fn get_workflow<'e>(
    db: impl sqlx::PgExecutor<'e>,
    id: uuid::Uuid,
    workspace_id: uuid::Uuid,
    user_id: uuid::Uuid,
) -> sqlx::Result<Option<super::models::Workflow>> {
    sqlx::query_as(
        "SELECT id, workspace_id, user_id, name, description, draft, published, published_version, created_at, updated_at FROM workflows WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
    )
    .bind(id)
    .bind(workspace_id)
    .bind(user_id)
    .fetch_optional(db)
    .await
}

// @port:learning

// @port:media

// @port:chatmisc
