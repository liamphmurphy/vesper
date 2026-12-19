//! Chat spaces. Every query is scoped to one person: (workspace_id, user_id)
//! or a space id already checked to be theirs.

use super::models::{
    ChatSession, ChatSpace, ChatSpaceKnowledgeLink, ChatSpaceRepository, ChatSpaceSource,
    ChatSpaceTask,
};
use chrono::{DateTime, Utc};
use sqlx::PgExecutor;
use uuid::Uuid;

/// A row of the `ChatLastReplies` query.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ChatLastRepliesRow {
    pub session_id: Uuid,
    pub body: String,
}

/// A row of the `ChatSpaceStats` query.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ChatSpaceStatsRow {
    pub id: Uuid,
    pub chat_count: i32,
    pub source_count: i32,
    pub memory_count: i32,
    pub repo_count: i32,
    pub knowledge_count: i32,
    pub open_task_count: i32,
    pub last_activity_at: DateTime<Utc>,
}

/// A row of the `GetChatSpaceTask` and `ListChatSpaceTasks` queries: a task
/// with the title of its linked chat.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ChatSpaceTaskRow {
    pub id: Uuid,
    pub space_id: Uuid,
    pub title: String,
    pub notes: String,
    pub done: bool,
    pub chat_id: Option<Uuid>,
    pub position: i32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub chat_title: Option<String>,
}

/// A row of the `GetMyCanvas` query.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct GetMyCanvasRow {
    pub id: Uuid,
    pub kind: String,
    pub title: String,
    pub updated_at: DateTime<Utc>,
    pub reviewed_seq: i32,
    pub chat_id: Uuid,
    pub chat_title: String,
}

/// A row of the `GetUserCanvas` query.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct GetUserCanvasRow {
    pub id: Uuid,
    pub kind: String,
    pub title: String,
    pub body: String,
}

/// A row of the `ListAllChatSpaceCodeReviews` query.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ListAllChatSpaceCodeReviewsRow {
    pub chat_id: Uuid,
    pub chat_title: String,
    pub space_id: Uuid,
    pub space_name: String,
    pub repo_url: String,
    pub branch: Option<String>,
    pub head_sha: Option<String>,
    pub dirty: bool,
    pub live: bool,
    pub updated_at: DateTime<Utc>,
}

/// A row of the `ListAllChatSpacePushRequests` query.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ListAllChatSpacePushRequestsRow {
    pub id: Uuid,
    pub chat_id: Uuid,
    pub chat_title: String,
    pub space_id: Uuid,
    pub space_name: String,
    pub repo_url: String,
    pub branch: String,
    pub head_sha: Option<String>,
    pub pr_title: String,
    pub state: String,
    pub pr_state: Option<String>,
    pub pr_url: Option<String>,
    pub pr_number: Option<i32>,
    pub created_at: DateTime<Utc>,
    pub decided_at: Option<DateTime<Utc>>,
}

/// A row of the `ListChatSpaceCodeReviews` query.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ListChatSpaceCodeReviewsRow {
    pub chat_id: Uuid,
    pub chat_title: String,
    pub space_id: Option<Uuid>,
    pub repo_url: String,
    pub branch: Option<String>,
    pub head_sha: Option<String>,
    pub dirty: bool,
    pub live: bool,
    pub updated_at: DateTime<Utc>,
}

/// A row of the `ListChatSpacePushRequests` query.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ListChatSpacePushRequestsRow {
    pub id: Uuid,
    pub chat_id: Uuid,
    pub chat_title: String,
    pub space_id: Option<Uuid>,
    pub repo_url: String,
    pub branch: String,
    pub head_sha: Option<String>,
    pub pr_title: String,
    pub state: String,
    pub pr_state: Option<String>,
    pub pr_url: Option<String>,
    pub pr_number: Option<i32>,
    pub created_at: DateTime<Utc>,
    pub decided_at: Option<DateTime<Utc>>,
}

/// A row of the `ListUserCanvases` query.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ListUserCanvasesRow {
    pub id: Uuid,
    pub kind: String,
    pub title: String,
    pub updated_at: DateTime<Utc>,
    pub chat_id: Uuid,
    pub chat_title: String,
}

/// Parameters of the `AddChatSpaceKnowledgeLink` query.
#[derive(Debug, Clone, PartialEq)]
pub struct AddChatSpaceKnowledgeLinkParams {
    pub space_id: Uuid,
    pub kind: String,
    pub path: String,
    pub is_default_target: bool,
    pub pinned: bool,
}

/// AddChatSpaceKnowledgeLink.
pub async fn add_chat_space_knowledge_link<'e>(
    db: impl PgExecutor<'e>,
    arg: &AddChatSpaceKnowledgeLinkParams,
) -> sqlx::Result<Option<ChatSpaceKnowledgeLink>> {
    sqlx::query_as(
        "INSERT INTO chat_space_knowledge_links (space_id, kind, path, is_default_target, pinned)
VALUES ($1, $2, $3, $4, $5)
RETURNING id, space_id, kind, path, is_default_target, pinned, created_at",
    )
    .bind(arg.space_id)
    .bind(&arg.kind)
    .bind(&arg.path)
    .bind(arg.is_default_target)
    .bind(arg.pinned)
    .fetch_optional(db)
    .await
}

/// AddChatSpaceRepository.
pub async fn add_chat_space_repository<'e>(
    db: impl PgExecutor<'e>,
    space_id: Uuid,
    repo_url: &str,
    read_only: bool,
) -> sqlx::Result<Option<ChatSpaceRepository>> {
    sqlx::query_as(
        "INSERT INTO chat_space_repositories (space_id, repo_url, read_only)
VALUES ($1, $2, $3)
RETURNING id, space_id, repo_url, read_only, created_at",
    )
    .bind(space_id)
    .bind(repo_url)
    .bind(read_only)
    .fetch_optional(db)
    .await
}

/// ChatLastReplies: the newest assistant reply of each chat, for a one-line
/// preview.
pub async fn chat_last_replies<'e>(
    db: impl PgExecutor<'e>,
    ids: &[Uuid],
) -> sqlx::Result<Vec<ChatLastRepliesRow>> {
    sqlx::query_as(
        "SELECT DISTINCT ON (session_id) session_id, left(body_md, 600)::text AS body
FROM chat_messages WHERE session_id = ANY($1::uuid[]) AND role = 'assistant'
ORDER BY session_id, seq DESC",
    )
    .bind(ids)
    .fetch_all(db)
    .await
}

/// ChatSpaceStats: per space, active chats, sources, live memories, repos,
/// knowledge links, open tasks and latest activity.
pub async fn chat_space_stats<'e>(
    db: impl PgExecutor<'e>,
    ids: &[Uuid],
) -> sqlx::Result<Vec<ChatSpaceStatsRow>> {
    sqlx::query_as(
        "SELECT s.id,
  (SELECT count(*) FROM chat_sessions c WHERE c.space_id = s.id AND NOT c.archived AND NOT c.hidden)::int AS chat_count,
  (SELECT count(*) FROM chat_space_sources x WHERE x.space_id = s.id)::int AS source_count,
  (SELECT count(*) FROM memories m WHERE m.space_id = s.id AND m.superseded_by IS NULL)::int AS memory_count,
  (SELECT count(*) FROM chat_space_repositories r WHERE r.space_id = s.id)::int AS repo_count,
  (SELECT count(*) FROM chat_space_knowledge_links k WHERE k.space_id = s.id)::int AS knowledge_count,
  (SELECT count(*) FROM chat_space_tasks t WHERE t.space_id = s.id AND NOT t.done)::int AS open_task_count,
  GREATEST(
    s.updated_at,
    COALESCE((SELECT max(coalesce(c.last_message_at, c.created_at)) FROM chat_sessions c WHERE c.space_id = s.id AND NOT c.archived AND NOT c.hidden), s.updated_at)
  )::timestamptz AS last_activity_at
FROM chat_spaces s WHERE s.id = ANY($1::uuid[])",
    )
    .bind(ids)
    .fetch_all(db)
    .await
}

/// ChatSpacesByIDs.
pub async fn chat_spaces_by_ids<'e>(
    db: impl PgExecutor<'e>,
    ids: &[Uuid],
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Vec<ChatSpace>> {
    sqlx::query_as(
        "SELECT id, workspace_id, user_id, name, description, color, instructions, persona_id, connector_ids, space_memory, created_at, updated_at, app, local_only, capability_profile, coordinator_chat_id, coordinator_default_tier, coordinator_thread_budget_tokens, coordinator_max_parallel, vm_deps, pr_gates, default_backend, host_node_id, host_locked, host_approval_mode FROM chat_spaces WHERE id = ANY($1::uuid[]) AND workspace_id = $2 AND user_id = $3",
    )
    .bind(ids)
    .bind(workspace_id)
    .bind(user_id)
    .fetch_all(db)
    .await
}

/// ClearSpaceDefaultKnowledgeTarget.
pub async fn clear_space_default_knowledge_target<'e>(
    db: impl PgExecutor<'e>,
    space_id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE chat_space_knowledge_links
SET is_default_target = false
WHERE space_id = $1 AND is_default_target = true",
    )
    .bind(space_id)
    .execute(db)
    .await?;
    Ok(())
}

/// CountChatSpaceSources.
pub async fn count_chat_space_sources<'e>(
    db: impl PgExecutor<'e>,
    space_id: Uuid,
) -> sqlx::Result<Option<i32>> {
    sqlx::query_scalar("SELECT count(*)::int FROM chat_space_sources WHERE space_id = $1")
        .bind(space_id)
        .fetch_optional(db)
        .await
}

/// CountNotesInFolderPrefix.
pub async fn count_notes_in_folder_prefix<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Option<Uuid>,
    folder: &str,
) -> sqlx::Result<Option<i32>> {
    sqlx::query_scalar(
        "SELECT count(*)::int FROM artifacts a
WHERE a.workspace_id = $1
  AND a.type = 'note'
  AND a.path IS NOT NULL
  AND artifact_visible(a.audience, a.owner_user_id, $2::uuid)
  AND (a.path = $3::text OR a.path LIKE $3::text || '/%')",
    )
    .bind(workspace_id)
    .bind(user_id)
    .bind(folder)
    .fetch_optional(db)
    .await
}

/// Batched version of [`count_notes_in_folder_prefix`] for multiple folder paths.
pub async fn count_notes_in_folder_prefixes<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Option<Uuid>,
    folders: &[String],
) -> sqlx::Result<std::collections::HashMap<String, i64>> {
    let mut unique: Vec<String> = Vec::with_capacity(folders.len());
    let mut seen: std::collections::HashSet<&str> =
        std::collections::HashSet::with_capacity(folders.len());
    for f in folders {
        if seen.insert(f.as_str()) {
            unique.push(f.clone());
        }
    }
    if unique.is_empty() {
        return Ok(std::collections::HashMap::new());
    }
    let rows: Vec<(String, i64)> = sqlx::query_as(
        "SELECT p.folder, count(a.id)::bigint
FROM unnest($3::text[]) AS p(folder)
LEFT JOIN artifacts a
  ON a.workspace_id = $1
 AND a.type = 'note'
 AND a.path IS NOT NULL
 AND artifact_visible(a.audience, a.owner_user_id, $2::uuid)
 AND (a.path = p.folder OR a.path LIKE p.folder || '/%')
GROUP BY p.folder",
    )
    .bind(workspace_id)
    .bind(user_id)
    .bind(&unique)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().collect())
}

/// Parameters of the `CreateAppSpace` query.
#[derive(Debug, Clone, PartialEq)]
pub struct CreateAppSpaceParams {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub name: String,
    pub description: String,
    pub color: String,
    pub instructions: String,
    pub app_name: String,
}

/// CreateAppSpace. ON CONFLICT: two tabs opening the app at once get the
/// same space.
pub async fn create_app_space<'e>(
    db: impl PgExecutor<'e>,
    arg: &CreateAppSpaceParams,
) -> sqlx::Result<Option<ChatSpace>> {
    sqlx::query_as(
        "INSERT INTO chat_spaces (workspace_id, user_id, name, description, color, instructions, connector_ids, space_memory, app)
VALUES ($1, $2, $3, $4, $5, $6, '{}', true, $7::text)
ON CONFLICT (workspace_id, user_id, app) WHERE app IS NOT NULL DO UPDATE SET updated_at = chat_spaces.updated_at
RETURNING id, workspace_id, user_id, name, description, color, instructions, persona_id, connector_ids, space_memory, created_at, updated_at, app, local_only, capability_profile, coordinator_chat_id, coordinator_default_tier, coordinator_thread_budget_tokens, coordinator_max_parallel, vm_deps, pr_gates, default_backend, host_node_id, host_locked, host_approval_mode",
    )
    .bind(arg.workspace_id)
    .bind(arg.user_id)
    .bind(&arg.name)
    .bind(&arg.description)
    .bind(&arg.color)
    .bind(&arg.instructions)
    .bind(&arg.app_name)
    .fetch_optional(db)
    .await
}

/// Parameters of the `CreateChatSpace` query.
#[derive(Debug, Clone, PartialEq)]
pub struct CreateChatSpaceParams {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub name: String,
    pub description: String,
    pub color: String,
    pub instructions: String,
    pub persona_id: Option<Uuid>,
    pub connector_ids: Vec<Uuid>,
    pub space_memory: bool,
    /// NULL stores `{}`.
    pub vm_deps: Option<serde_json::Value>,
    /// NULL stores `{}`.
    pub pr_gates: Option<serde_json::Value>,
    /// `microvm` or `host`; NULL stores `microvm`.
    pub default_backend: Option<String>,
    pub host_node_id: Option<String>,
    /// NULL stores false.
    pub host_locked: Option<bool>,
    /// `prompt` or `yolo`; NULL stores `prompt`.
    pub host_approval_mode: Option<String>,
}

/// CreateChatSpace.
pub async fn create_chat_space<'e>(
    db: impl PgExecutor<'e>,
    arg: &CreateChatSpaceParams,
) -> sqlx::Result<Option<ChatSpace>> {
    sqlx::query_as(
        "INSERT INTO chat_spaces (workspace_id, user_id, name, description, color, instructions, persona_id, connector_ids, space_memory, vm_deps, pr_gates, default_backend, host_node_id, host_locked, host_approval_mode)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8::uuid[], $9, COALESCE($10::jsonb, '{}'::jsonb), COALESCE($11::jsonb, '{}'::jsonb), COALESCE($12, 'microvm'), $13, COALESCE($14, false), COALESCE($15, 'prompt'))
RETURNING id, workspace_id, user_id, name, description, color, instructions, persona_id, connector_ids, space_memory, created_at, updated_at, app, local_only, capability_profile, coordinator_chat_id, coordinator_default_tier, coordinator_thread_budget_tokens, coordinator_max_parallel, vm_deps, pr_gates, default_backend, host_node_id, host_locked, host_approval_mode",
    )
    .bind(arg.workspace_id)
    .bind(arg.user_id)
    .bind(&arg.name)
    .bind(&arg.description)
    .bind(&arg.color)
    .bind(&arg.instructions)
    .bind(arg.persona_id)
    .bind(&arg.connector_ids)
    .bind(arg.space_memory)
    .bind(&arg.vm_deps)
    .bind(&arg.pr_gates)
    .bind(&arg.default_backend)
    .bind(&arg.host_node_id)
    .bind(arg.host_locked)
    .bind(&arg.host_approval_mode)
    .fetch_optional(db)
    .await
}

/// Parameters of the `CreateChatSpaceSource` query.
#[derive(Debug, Clone, PartialEq)]
pub struct CreateChatSpaceSourceParams {
    pub space_id: Uuid,
    pub kind: String,
    pub title: String,
    pub url: Option<String>,
    pub body: String,
    pub filename: Option<String>,
    pub content_type: String,
    pub size_bytes: i64,
    pub blob_key: Option<String>,
    pub tokens: i32,
}

/// CreateChatSpaceSource.
pub async fn create_chat_space_source<'e>(
    db: impl PgExecutor<'e>,
    arg: &CreateChatSpaceSourceParams,
) -> sqlx::Result<Option<ChatSpaceSource>> {
    sqlx::query_as(
        "INSERT INTO chat_space_sources (space_id, kind, title, url, body, filename, content_type, size_bytes, blob_key, tokens)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
RETURNING id, space_id, kind, title, url, body, filename, content_type, size_bytes, blob_key, tokens, created_at, research_job_id, chat_id",
    )
    .bind(arg.space_id)
    .bind(&arg.kind)
    .bind(&arg.title)
    .bind(&arg.url)
    .bind(&arg.body)
    .bind(&arg.filename)
    .bind(&arg.content_type)
    .bind(arg.size_bytes)
    .bind(&arg.blob_key)
    .bind(arg.tokens)
    .fetch_optional(db)
    .await
}

/// CreateChatSpaceTask.
pub async fn create_chat_space_task<'e>(
    db: impl PgExecutor<'e>,
    space_id: Uuid,
    title: &str,
    notes: &str,
) -> sqlx::Result<Option<ChatSpaceTask>> {
    sqlx::query_as(
        "INSERT INTO chat_space_tasks (space_id, title, notes, position)
VALUES (
  $1,
  $2,
  $3,
  COALESCE((SELECT max(position) + 1 FROM chat_space_tasks WHERE space_id = $1), 0)
)
RETURNING id, space_id, title, notes, done, chat_id, position, created_at, updated_at",
    )
    .bind(space_id)
    .bind(title)
    .bind(notes)
    .fetch_optional(db)
    .await
}

/// Parameters of the `CreateResearchSpaceSource` query.
#[derive(Debug, Clone, PartialEq)]
pub struct CreateResearchSpaceSourceParams {
    pub space_id: Uuid,
    pub title: String,
    pub body: String,
    pub size_bytes: i64,
    pub tokens: i32,
    pub research_job_id: Option<Uuid>,
    pub chat_id: Option<Uuid>,
}

/// CreateResearchSpaceSource: a research report as a source. A report
/// already added is left alone (`Ok(None)`).
pub async fn create_research_space_source<'e>(
    db: impl PgExecutor<'e>,
    arg: &CreateResearchSpaceSourceParams,
) -> sqlx::Result<Option<ChatSpaceSource>> {
    sqlx::query_as(
        "INSERT INTO chat_space_sources (space_id, kind, title, body, content_type, size_bytes, tokens, research_job_id, chat_id)
VALUES ($1, 'research', $2, $3, 'text/markdown', $4, $5, $6, $7)
ON CONFLICT (research_job_id) DO NOTHING
RETURNING id, space_id, kind, title, url, body, filename, content_type, size_bytes, blob_key, tokens, created_at, research_job_id, chat_id",
    )
    .bind(arg.space_id)
    .bind(&arg.title)
    .bind(&arg.body)
    .bind(arg.size_bytes)
    .bind(arg.tokens)
    .bind(arg.research_job_id)
    .bind(arg.chat_id)
    .fetch_optional(db)
    .await
}

/// DeleteChatSpace: removes one of the person's spaces with its sources and
/// memories; its chats stay, outside any space. Returns the blob keys of the
/// sources' files.
pub async fn delete_chat_space<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(
        "WITH d AS (
  DELETE FROM chat_spaces WHERE chat_spaces.id = $1 AND chat_spaces.workspace_id = $2 AND chat_spaces.user_id = $3 RETURNING chat_spaces.id
)
SELECT s.blob_key::text FROM chat_space_sources s JOIN d ON d.id = s.space_id WHERE s.blob_key IS NOT NULL",
    )
    .bind(id)
    .bind(workspace_id)
    .bind(user_id)
    .fetch_all(db)
    .await
}

/// DeleteChatSpaceKnowledgeLink.
pub async fn delete_chat_space_knowledge_link<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    space_id: Uuid,
) -> sqlx::Result<Option<ChatSpaceKnowledgeLink>> {
    sqlx::query_as(
        "DELETE FROM chat_space_knowledge_links WHERE id = $1 AND space_id = $2 RETURNING id, space_id, kind, path, is_default_target, pinned, created_at",
    )
    .bind(id)
    .bind(space_id)
    .fetch_optional(db)
    .await
}

/// DeleteChatSpaceRepository.
pub async fn delete_chat_space_repository<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    space_id: Uuid,
) -> sqlx::Result<Option<ChatSpaceRepository>> {
    sqlx::query_as(
        "DELETE FROM chat_space_repositories WHERE id = $1 AND space_id = $2 RETURNING id, space_id, repo_url, read_only, created_at",
    )
    .bind(id)
    .bind(space_id)
    .fetch_optional(db)
    .await
}

/// DeleteChatSpaceSource.
pub async fn delete_chat_space_source<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    space_id: Uuid,
) -> sqlx::Result<Option<ChatSpaceSource>> {
    sqlx::query_as(
        "DELETE FROM chat_space_sources WHERE id = $1 AND space_id = $2 RETURNING id, space_id, kind, title, url, body, filename, content_type, size_bytes, blob_key, tokens, created_at, research_job_id, chat_id",
    )
    .bind(id)
    .bind(space_id)
    .fetch_optional(db)
    .await
}

/// DeleteChatSpaceTask.
pub async fn delete_chat_space_task<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    space_id: Uuid,
) -> sqlx::Result<Option<ChatSpaceTask>> {
    sqlx::query_as(
        "DELETE FROM chat_space_tasks WHERE id = $1 AND space_id = $2 RETURNING id, space_id, title, notes, done, chat_id, position, created_at, updated_at",
    )
    .bind(id)
    .bind(space_id)
    .fetch_optional(db)
    .await
}

/// GetAppSpace: the person's space for one app.
pub async fn get_app_space<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
    app_name: &str,
) -> sqlx::Result<Option<ChatSpace>> {
    sqlx::query_as(
        "SELECT id, workspace_id, user_id, name, description, color, instructions, persona_id, connector_ids, space_memory, created_at, updated_at, app, local_only, capability_profile, coordinator_chat_id, coordinator_default_tier, coordinator_thread_budget_tokens, coordinator_max_parallel, vm_deps, pr_gates, default_backend, host_node_id, host_locked, host_approval_mode FROM chat_spaces WHERE workspace_id = $1 AND user_id = $2 AND app = $3::text",
    )
    .bind(workspace_id)
    .bind(user_id)
    .bind(app_name)
    .fetch_optional(db)
    .await
}

/// GetChatSpace.
pub async fn get_chat_space<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Option<ChatSpace>> {
    sqlx::query_as(
        "SELECT id, workspace_id, user_id, name, description, color, instructions, persona_id, connector_ids, space_memory, created_at, updated_at, app, local_only, capability_profile, coordinator_chat_id, coordinator_default_tier, coordinator_thread_budget_tokens, coordinator_max_parallel, vm_deps, pr_gates, default_backend, host_node_id, host_locked, host_approval_mode FROM chat_spaces WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
    )
    .bind(id)
    .bind(workspace_id)
    .bind(user_id)
    .fetch_optional(db)
    .await
}

/// GetChatSpaceByID: for a chat's own space, whose owner is the chat's
/// creator.
pub async fn get_chat_space_by_id<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
) -> sqlx::Result<Option<ChatSpace>> {
    sqlx::query_as(
        "SELECT id, workspace_id, user_id, name, description, color, instructions, persona_id, connector_ids, space_memory, created_at, updated_at, app, local_only, capability_profile, coordinator_chat_id, coordinator_default_tier, coordinator_thread_budget_tokens, coordinator_max_parallel, vm_deps, pr_gates, default_backend, host_node_id, host_locked, host_approval_mode FROM chat_spaces WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

/// GetChatSpaceTask.
pub async fn get_chat_space_task<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    space_id: Uuid,
) -> sqlx::Result<Option<ChatSpaceTaskRow>> {
    sqlx::query_as(
        "SELECT t.id, t.space_id, t.title, t.notes, t.done, t.chat_id, t.position, t.created_at, t.updated_at, c.title AS chat_title
FROM chat_space_tasks t
LEFT JOIN chat_sessions c ON c.id = t.chat_id
WHERE t.id = $1 AND t.space_id = $2",
    )
    .bind(id)
    .bind(space_id)
    .fetch_optional(db)
    .await
}

/// GetMyCanvas: one of the person's canvases, with the chat it lives in.
pub async fn get_my_canvas<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Option<GetMyCanvasRow>> {
    sqlx::query_as(
        "SELECT cv.id, cv.kind, cv.title, cv.updated_at, cv.reviewed_seq, c.id AS chat_id, c.title AS chat_title
FROM chat_canvases cv JOIN chat_sessions c ON c.id = cv.session_id
WHERE cv.id = $1 AND c.workspace_id = $2 AND c.created_by = $3 AND NOT c.hidden",
    )
    .bind(id)
    .bind(workspace_id)
    .bind(user_id)
    .fetch_optional(db)
    .await
}

/// GetUserCanvas: one of the person's canvases with its current text.
pub async fn get_user_canvas<'e>(
    db: impl PgExecutor<'e>,
    id: Uuid,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Option<GetUserCanvasRow>> {
    sqlx::query_as(
        "SELECT cv.id, cv.kind, cv.title, v.body
FROM chat_canvases cv JOIN chat_sessions c ON c.id = cv.session_id
JOIN LATERAL (SELECT body FROM chat_canvas_versions WHERE canvas_id = cv.id ORDER BY seq DESC LIMIT 1) v ON true
WHERE cv.id = $1 AND c.workspace_id = $2 AND c.created_by = $3",
    )
    .bind(id)
    .bind(workspace_id)
    .bind(user_id)
    .fetch_optional(db)
    .await
}

/// LinkChatSpaceTaskChat.
pub async fn link_chat_space_task_chat<'e>(
    db: impl PgExecutor<'e>,
    chat_id: Option<Uuid>,
    id: Uuid,
    space_id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE chat_space_tasks
SET chat_id = $1, updated_at = now()
WHERE id = $2 AND space_id = $3",
    )
    .bind(chat_id)
    .bind(id)
    .bind(space_id)
    .execute(db)
    .await?;
    Ok(())
}

/// ListAllChatSpaceCodeReviews.
pub async fn list_all_chat_space_code_reviews<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Vec<ListAllChatSpaceCodeReviewsRow>> {
    sqlx::query_as(
        "SELECT cr.chat_id, c.title AS chat_title, s.id AS space_id, s.name AS space_name,
       cr.repo_url, cr.branch, cr.head_sha, cr.dirty, cr.live, cr.updated_at
FROM chat_code_reviews cr
JOIN chat_sessions c ON c.id = cr.chat_id
JOIN chat_spaces s ON s.id = c.space_id AND s.app IS NULL
WHERE c.workspace_id = $1 AND c.created_by = $2
  AND NOT c.hidden AND NOT c.archived
  AND cr.branch IS NOT NULL AND cr.branch <> ''
ORDER BY cr.updated_at DESC
LIMIT 100",
    )
    .bind(workspace_id)
    .bind(user_id)
    .fetch_all(db)
    .await
}

/// ListAllChatSpacePushRequests.
pub async fn list_all_chat_space_push_requests<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Vec<ListAllChatSpacePushRequestsRow>> {
    sqlx::query_as(
        "SELECT pr.id, pr.chat_id, c.title AS chat_title, s.id AS space_id, s.name AS space_name,
       pr.repo_url, pr.branch, pr.head_sha, pr.title AS pr_title, pr.state, pr.pr_state,
       pr.pr_url, pr.pr_number, pr.created_at, pr.decided_at
FROM push_requests pr
JOIN chat_sessions c ON c.id = pr.chat_id
JOIN chat_spaces s ON s.id = c.space_id AND s.app IS NULL
WHERE c.workspace_id = $1 AND c.created_by = $2
  AND NOT c.hidden AND NOT c.archived
ORDER BY pr.created_at DESC
LIMIT 100",
    )
    .bind(workspace_id)
    .bind(user_id)
    .fetch_all(db)
    .await
}

/// ListChatSpaceCodeReviews.
pub async fn list_chat_space_code_reviews<'e>(
    db: impl PgExecutor<'e>,
    space_id: Option<Uuid>,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Vec<ListChatSpaceCodeReviewsRow>> {
    sqlx::query_as(
        "SELECT cr.chat_id, c.title AS chat_title, c.space_id, cr.repo_url, cr.branch, cr.head_sha, cr.dirty, cr.live, cr.updated_at
FROM chat_code_reviews cr
JOIN chat_sessions c ON c.id = cr.chat_id
WHERE c.space_id = $1 AND c.workspace_id = $2 AND c.created_by = $3
  AND NOT c.hidden AND NOT c.archived
  AND cr.branch IS NOT NULL AND cr.branch <> ''
ORDER BY cr.updated_at DESC
LIMIT 50",
    )
    .bind(space_id)
    .bind(workspace_id)
    .bind(user_id)
    .fetch_all(db)
    .await
}

/// ListChatSpaceKnowledgeLinks.
pub async fn list_chat_space_knowledge_links<'e>(
    db: impl PgExecutor<'e>,
    space_id: Uuid,
) -> sqlx::Result<Vec<ChatSpaceKnowledgeLink>> {
    sqlx::query_as(
        "SELECT id, space_id, kind, path, is_default_target, pinned, created_at FROM chat_space_knowledge_links WHERE space_id = $1 ORDER BY created_at, id",
    )
    .bind(space_id)
    .fetch_all(db)
    .await
}

/// ListChatSpaceKnowledgeLinksBySpaceIDs.
pub async fn list_chat_space_knowledge_links_by_space_ids<'e>(
    db: impl PgExecutor<'e>,
    space_ids: &[Uuid],
) -> sqlx::Result<Vec<ChatSpaceKnowledgeLink>> {
    sqlx::query_as(
        "SELECT id, space_id, kind, path, is_default_target, pinned, created_at FROM chat_space_knowledge_links WHERE space_id = ANY($1::uuid[]) ORDER BY space_id, created_at, id",
    )
    .bind(space_ids)
    .fetch_all(db)
    .await
}

/// ListChatSpacePushRequests.
pub async fn list_chat_space_push_requests<'e>(
    db: impl PgExecutor<'e>,
    space_id: Option<Uuid>,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Vec<ListChatSpacePushRequestsRow>> {
    sqlx::query_as(
        "SELECT pr.id, pr.chat_id, c.title AS chat_title, c.space_id, pr.repo_url, pr.branch, pr.head_sha,
       pr.title AS pr_title, pr.state, pr.pr_state, pr.pr_url, pr.pr_number, pr.created_at, pr.decided_at
FROM push_requests pr
JOIN chat_sessions c ON c.id = pr.chat_id
WHERE c.space_id = $1 AND c.workspace_id = $2 AND c.created_by = $3
  AND NOT c.hidden AND NOT c.archived
ORDER BY pr.created_at DESC
LIMIT 50",
    )
    .bind(space_id)
    .bind(workspace_id)
    .bind(user_id)
    .fetch_all(db)
    .await
}

/// ListChatSpaceRepositories.
pub async fn list_chat_space_repositories<'e>(
    db: impl PgExecutor<'e>,
    space_id: Uuid,
) -> sqlx::Result<Vec<ChatSpaceRepository>> {
    sqlx::query_as(
        "SELECT id, space_id, repo_url, read_only, created_at FROM chat_space_repositories WHERE space_id = $1 ORDER BY created_at, id",
    )
    .bind(space_id)
    .fetch_all(db)
    .await
}

/// ListChatSpaceRepositoriesBySpaceIDs.
pub async fn list_chat_space_repositories_by_space_ids<'e>(
    db: impl PgExecutor<'e>,
    space_ids: &[Uuid],
) -> sqlx::Result<Vec<ChatSpaceRepository>> {
    sqlx::query_as(
        "SELECT id, space_id, repo_url, read_only, created_at FROM chat_space_repositories WHERE space_id = ANY($1::uuid[]) ORDER BY space_id, created_at, id",
    )
    .bind(space_ids)
    .fetch_all(db)
    .await
}

/// ListChatSpaceSources: oldest first, the order the inline budget is filled
/// in.
pub async fn list_chat_space_sources<'e>(
    db: impl PgExecutor<'e>,
    space_id: Uuid,
) -> sqlx::Result<Vec<ChatSpaceSource>> {
    sqlx::query_as(
        "SELECT id, space_id, kind, title, url, body, filename, content_type, size_bytes, blob_key, tokens, created_at, research_job_id, chat_id FROM chat_space_sources WHERE space_id = $1 ORDER BY created_at, id",
    )
    .bind(space_id)
    .fetch_all(db)
    .await
}

/// Batched version of [`list_chat_space_sources`] across multiple spaces.
pub async fn list_chat_space_sources_by_space_ids<'e>(
    db: impl PgExecutor<'e>,
    space_ids: &[Uuid],
) -> sqlx::Result<Vec<ChatSpaceSource>> {
    if space_ids.is_empty() {
        return Ok(Vec::new());
    }
    sqlx::query_as(
        "SELECT id, space_id, kind, title, url, body, filename, content_type, size_bytes, blob_key, tokens, created_at, research_job_id, chat_id FROM chat_space_sources WHERE space_id = ANY($1::uuid[]) ORDER BY space_id, created_at, id",
    )
    .bind(space_ids)
    .fetch_all(db)
    .await
}

/// ListChatSpaceTasks.
pub async fn list_chat_space_tasks<'e>(
    db: impl PgExecutor<'e>,
    space_id: Uuid,
) -> sqlx::Result<Vec<ChatSpaceTaskRow>> {
    sqlx::query_as(
        "SELECT t.id, t.space_id, t.title, t.notes, t.done, t.chat_id, t.position, t.created_at, t.updated_at, c.title AS chat_title
FROM chat_space_tasks t
LEFT JOIN chat_sessions c ON c.id = t.chat_id
WHERE t.space_id = $1
ORDER BY t.done ASC, t.position ASC, t.created_at ASC, t.id ASC",
    )
    .bind(space_id)
    .fetch_all(db)
    .await
}

/// ListChatSpaces: the person's spaces, oldest first, the order they're
/// listed in the menu. An app's space (app IS NOT NULL) is left out: the
/// person reaches it through the app, and it doesn't count toward their limit.
pub async fn list_chat_spaces<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Vec<ChatSpace>> {
    sqlx::query_as(
        "SELECT id, workspace_id, user_id, name, description, color, instructions, persona_id, connector_ids, space_memory, created_at, updated_at, app, local_only, capability_profile, coordinator_chat_id, coordinator_default_tier, coordinator_thread_budget_tokens, coordinator_max_parallel, vm_deps, pr_gates, default_backend, host_node_id, host_locked, host_approval_mode FROM chat_spaces WHERE workspace_id = $1 AND user_id = $2 AND app IS NULL ORDER BY created_at, id",
    )
    .bind(workspace_id)
    .bind(user_id)
    .fetch_all(db)
    .await
}

/// ListUserCanvases: the person's canvases across their chats, most recently
/// changed first.
pub async fn list_user_canvases<'e>(
    db: impl PgExecutor<'e>,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Vec<ListUserCanvasesRow>> {
    sqlx::query_as(
        "SELECT cv.id, cv.kind, cv.title, cv.updated_at, c.id AS chat_id, c.title AS chat_title
FROM chat_canvases cv JOIN chat_sessions c ON c.id = cv.session_id
WHERE c.workspace_id = $1 AND c.created_by = $2 AND NOT c.hidden
ORDER BY cv.updated_at DESC, cv.id DESC
LIMIT 100",
    )
    .bind(workspace_id)
    .bind(user_id)
    .fetch_all(db)
    .await
}

/// MarkMyCanvasReviewed: records that the person has reviewed one of their
/// canvases up to a version it has. Never moves back, so a stale tab can't
/// reopen a finished review.
pub async fn mark_my_canvas_reviewed<'e>(
    db: impl PgExecutor<'e>,
    seq: i32,
    id: Uuid,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Option<i32>> {
    sqlx::query_scalar(
        "UPDATE chat_canvases cv SET reviewed_seq = GREATEST(cv.reviewed_seq, $1::int)
FROM chat_sessions c
WHERE cv.id = $2 AND c.id = cv.session_id AND c.workspace_id = $3 AND c.created_by = $4 AND NOT c.hidden
  AND $1::int <= (SELECT max(seq) FROM chat_canvas_versions WHERE canvas_id = cv.id)
RETURNING cv.reviewed_seq",
    )
    .bind(seq)
    .bind(id)
    .bind(workspace_id)
    .bind(user_id)
    .fetch_optional(db)
    .await
}

/// RenameSpaceKnowledgeLinksFolder.
pub async fn rename_space_knowledge_links_folder<'e>(
    db: impl PgExecutor<'e>,
    from_path: &str,
    to_path: &str,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE chat_space_knowledge_links l
SET path = CASE
  WHEN l.path = $1::text THEN $2::text
  ELSE $2::text || substring(l.path FROM length($1::text) + 1)
END
FROM chat_spaces s
WHERE l.space_id = s.id
  AND s.workspace_id = $3
  AND s.user_id = $4
  AND (l.path = $1::text OR l.path LIKE $1::text || '/%')",
    )
    .bind(from_path)
    .bind(to_path)
    .bind(workspace_id)
    .bind(user_id)
    .execute(db)
    .await?;
    Ok(())
}

/// RenameSpaceKnowledgeLinksPage.
pub async fn rename_space_knowledge_links_page<'e>(
    db: impl PgExecutor<'e>,
    to_path: &str,
    workspace_id: Uuid,
    user_id: Uuid,
    from_path: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE chat_space_knowledge_links l
SET path = $1::text
FROM chat_spaces s
WHERE l.space_id = s.id
  AND s.workspace_id = $2
  AND s.user_id = $3
  AND l.kind = 'page'
  AND l.path = $4::text",
    )
    .bind(to_path)
    .bind(workspace_id)
    .bind(user_id)
    .bind(from_path)
    .execute(db)
    .await?;
    Ok(())
}

/// SetChatSpace.
pub async fn set_chat_space<'e>(
    db: impl PgExecutor<'e>,
    space_id: Option<Uuid>,
    id: Uuid,
) -> sqlx::Result<Option<ChatSession>> {
    sqlx::query_as(
        "UPDATE chat_sessions SET space_id = $1 WHERE id = $2 RETURNING id, workspace_id, title, created_by, agent_id, harness, model, current_run_id, state, archived, revision, created_at, updated_at, last_message_at, persona_id, repo_url, effort, speaker_persona_id, queued_persona_ids, relay_turns, relay_limit, interrupt_message_id, last_read_seq, hidden, connector_ids, space_id, work_branches, commit_email, secret_ids, temporary, pending_repo_url, parent_chat_id, auto_model, anchor_message_id, second_opinion, last_assistant_seq, compact_pending, compact_focus, auto_rollover_tokens, forked_from_chat_id, forked_from_message_id, local_only, parent_coordinator_chat_id, coordinator_state, coordinator_brief, coordinator_tier, coordinator_resolution_note, coordinator_digest, token_budget_cap, budget_paused_reason, backend_override, host_node_id, host_approval_mode, host_tool_allows, preparation_expires_at",
    )
    .bind(space_id)
    .bind(id)
    .fetch_optional(db)
    .await
}

/// SetChatSpaceVMDeps.
pub async fn set_chat_space_vm_deps<'e>(
    db: impl PgExecutor<'e>,
    vm_deps: &serde_json::Value,
    id: Uuid,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Option<ChatSpace>> {
    sqlx::query_as(
        "UPDATE chat_spaces
SET vm_deps = $1::jsonb, updated_at = now()
WHERE id = $2 AND workspace_id = $3 AND user_id = $4
RETURNING id, workspace_id, user_id, name, description, color, instructions, persona_id, connector_ids, space_memory, created_at, updated_at, app, local_only, capability_profile, coordinator_chat_id, coordinator_default_tier, coordinator_thread_budget_tokens, coordinator_max_parallel, vm_deps, pr_gates, default_backend, host_node_id, host_locked, host_approval_mode",
    )
    .bind(vm_deps)
    .bind(id)
    .bind(workspace_id)
    .bind(user_id)
    .fetch_optional(db)
    .await
}

/// SetChatSpacePRGates.
pub async fn set_chat_space_pr_gates<'e>(
    db: impl PgExecutor<'e>,
    pr_gates: &serde_json::Value,
    id: Uuid,
    workspace_id: Uuid,
    user_id: Uuid,
) -> sqlx::Result<Option<ChatSpace>> {
    sqlx::query_as(
        "UPDATE chat_spaces
SET pr_gates = $1::jsonb, updated_at = now()
WHERE id = $2 AND workspace_id = $3 AND user_id = $4
RETURNING id, workspace_id, user_id, name, description, color, instructions, persona_id, connector_ids, space_memory, created_at, updated_at, app, local_only, capability_profile, coordinator_chat_id, coordinator_default_tier, coordinator_thread_budget_tokens, coordinator_max_parallel, vm_deps, pr_gates, default_backend, host_node_id, host_locked, host_approval_mode",
    )
    .bind(pr_gates)
    .bind(id)
    .bind(workspace_id)
    .bind(user_id)
    .fetch_optional(db)
    .await
}

/// Parameters of the `UpdateChatSpace` query. `None` keeps a field's value.
#[derive(Debug, Clone, PartialEq)]
pub struct UpdateChatSpaceParams {
    pub name: Option<String>,
    pub description: Option<String>,
    pub color: Option<String>,
    pub instructions: Option<String>,
    pub clear_persona: bool,
    pub persona_id: Option<Uuid>,
    pub connector_ids: Option<Vec<Uuid>>,
    pub space_memory: Option<bool>,
    pub vm_deps: Option<serde_json::Value>,
    pub pr_gates: Option<serde_json::Value>,
    pub default_backend: Option<String>,
    /// `Some(None)` clears the space's host machine.
    pub host_node_id: Option<Option<String>>,
    pub host_locked: Option<bool>,
    pub host_approval_mode: Option<String>,
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
}

/// UpdateChatSpace: absent fields keep their value. clear_persona resets the
/// default persona. A space that ends up locked (`host_locked`) moves its
/// chats switched to host back to following it, in the same statement.
pub async fn update_chat_space<'e>(
    db: impl PgExecutor<'e>,
    arg: &UpdateChatSpaceParams,
) -> sqlx::Result<Option<ChatSpace>> {
    sqlx::query_as(
        "WITH up AS (
UPDATE chat_spaces SET
  name = coalesce($1, name),
  description = coalesce($2, description),
  color = coalesce($3, color),
  instructions = coalesce($4, instructions),
  persona_id = CASE WHEN $5::bool THEN NULL ELSE coalesce($6, persona_id) END,
  connector_ids = coalesce($7::uuid[], connector_ids),
  space_memory = coalesce($8, space_memory),
  vm_deps = coalesce($9::jsonb, vm_deps),
  pr_gates = coalesce($10::jsonb, pr_gates),
  default_backend = coalesce($14, default_backend),
  host_node_id = CASE WHEN $15::bool THEN $16::text ELSE host_node_id END,
  host_locked = coalesce($17, host_locked),
  host_approval_mode = coalesce($18, host_approval_mode),
  updated_at = now()
WHERE id = $11 AND workspace_id = $12 AND user_id = $13
RETURNING id, workspace_id, user_id, name, description, color, instructions, persona_id, connector_ids, space_memory, created_at, updated_at, app, local_only, capability_profile, coordinator_chat_id, coordinator_default_tier, coordinator_thread_budget_tokens, coordinator_max_parallel, vm_deps, pr_gates, default_backend, host_node_id, host_locked, host_approval_mode
), unlocked AS (
UPDATE chat_sessions c SET backend_override = NULL, revision = c.revision + 1, updated_at = now()
FROM up WHERE c.space_id = up.id AND up.host_locked AND c.backend_override IN ('host', 'contained')
RETURNING c.id
)
SELECT id, workspace_id, user_id, name, description, color, instructions, persona_id, connector_ids, space_memory, created_at, updated_at, app, local_only, capability_profile, coordinator_chat_id, coordinator_default_tier, coordinator_thread_budget_tokens, coordinator_max_parallel, vm_deps, pr_gates, default_backend, host_node_id, host_locked, host_approval_mode FROM up",
    )
    .bind(&arg.name)
    .bind(&arg.description)
    .bind(&arg.color)
    .bind(&arg.instructions)
    .bind(arg.clear_persona)
    .bind(arg.persona_id)
    .bind(&arg.connector_ids)
    .bind(arg.space_memory)
    .bind(&arg.vm_deps)
    .bind(&arg.pr_gates)
    .bind(arg.id)
    .bind(arg.workspace_id)
    .bind(arg.user_id)
    .bind(&arg.default_backend)
    .bind(arg.host_node_id.is_some())
    .bind(arg.host_node_id.clone().flatten())
    .bind(arg.host_locked)
    .bind(&arg.host_approval_mode)
    .fetch_optional(db)
    .await
}

/// UpdateChatSpaceKnowledgeLink. `None` keeps a field's value.
pub async fn update_chat_space_knowledge_link<'e>(
    db: impl PgExecutor<'e>,
    is_default_target: Option<bool>,
    pinned: Option<bool>,
    id: Uuid,
    space_id: Uuid,
) -> sqlx::Result<Option<ChatSpaceKnowledgeLink>> {
    sqlx::query_as(
        "UPDATE chat_space_knowledge_links
SET is_default_target = coalesce($1, is_default_target),
    pinned = coalesce($2, pinned)
WHERE id = $3 AND space_id = $4
RETURNING id, space_id, kind, path, is_default_target, pinned, created_at",
    )
    .bind(is_default_target)
    .bind(pinned)
    .bind(id)
    .bind(space_id)
    .fetch_optional(db)
    .await
}

/// UpdateChatSpaceRepository. `None` keeps `read_only`.
pub async fn update_chat_space_repository<'e>(
    db: impl PgExecutor<'e>,
    read_only: Option<bool>,
    id: Uuid,
    space_id: Uuid,
) -> sqlx::Result<Option<ChatSpaceRepository>> {
    sqlx::query_as(
        "UPDATE chat_space_repositories
SET read_only = coalesce($1, read_only)
WHERE id = $2 AND space_id = $3
RETURNING id, space_id, repo_url, read_only, created_at",
    )
    .bind(read_only)
    .bind(id)
    .bind(space_id)
    .fetch_optional(db)
    .await
}

/// Parameters of the `UpdateChatSpaceTask` query. `None` keeps a field's value.
#[derive(Debug, Clone, PartialEq)]
pub struct UpdateChatSpaceTaskParams {
    pub title: Option<String>,
    pub notes: Option<String>,
    pub done: Option<bool>,
    pub clear_chat: bool,
    pub chat_id: Option<Uuid>,
    pub position: Option<i32>,
    pub id: Uuid,
    pub space_id: Uuid,
}

/// UpdateChatSpaceTask.
pub async fn update_chat_space_task<'e>(
    db: impl PgExecutor<'e>,
    arg: &UpdateChatSpaceTaskParams,
) -> sqlx::Result<Option<ChatSpaceTask>> {
    sqlx::query_as(
        "UPDATE chat_space_tasks
SET title = coalesce($1, title),
    notes = coalesce($2, notes),
    done = coalesce($3, done),
    chat_id = CASE WHEN $4::bool THEN NULL ELSE coalesce($5, chat_id) END,
    position = coalesce($6, position),
    updated_at = now()
WHERE id = $7 AND space_id = $8
RETURNING id, space_id, title, notes, done, chat_id, position, created_at, updated_at",
    )
    .bind(&arg.title)
    .bind(&arg.notes)
    .bind(arg.done)
    .bind(arg.clear_chat)
    .bind(arg.chat_id)
    .bind(arg.position)
    .bind(arg.id)
    .bind(arg.space_id)
    .fetch_optional(db)
    .await
}

#[cfg(test)]
#[path = "chat_spaces_tests.rs"]
mod tests;
