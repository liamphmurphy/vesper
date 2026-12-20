//! Queries on the automations tables, called by the runs and runner modules.

/// A workflow trigger joined with its workflow's name and published version
/// (sqlc's `GetWorkflowTriggerRow`; the list queries return the same columns).
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct GetWorkflowTriggerRow {
    pub id: uuid::Uuid,
    pub workspace_id: uuid::Uuid,
    pub user_id: uuid::Uuid,
    pub workflow_id: uuid::Uuid,
    pub space_id: Option<uuid::Uuid>,
    pub name: String,
    pub kind: String,
    pub filter_json: serde_json::Value,
    pub enabled: bool,
    pub cooldown_seconds: i32,
    pub max_runs_per_hour: i32,
    pub webhook_secret_hash: String,
    pub last_fired_at: Option<chrono::DateTime<chrono::Utc>>,
    pub run_count: i32,
    pub last_error: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
    pub capability_profile: String,
    pub workflow_name: String,
    pub workflow_published_version: i32,
}

/// sqlc's `GetWorkflowTriggerByIDRow`.
pub type GetWorkflowTriggerByIdRow = GetWorkflowTriggerRow;
/// sqlc's `ListWorkflowTriggersRow`.
pub type ListWorkflowTriggersRow = GetWorkflowTriggerRow;
/// sqlc's `ListEnabledTriggersByKindRow`.
pub type ListEnabledTriggersByKindRow = GetWorkflowTriggerRow;
/// sqlc's `ListAllEnabledTriggersByKindRow`.
pub type ListAllEnabledTriggersByKindRow = GetWorkflowTriggerRow;

/// A row of [`list_automation_events`] (sqlc's `ListAutomationEventsRow`).
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct ListAutomationEventsRow {
    pub id: uuid::Uuid,
    pub workspace_id: uuid::Uuid,
    pub user_id: uuid::Uuid,
    pub trigger_id: uuid::Uuid,
    pub workflow_run_id: Option<uuid::Uuid>,
    pub event_kind: String,
    pub dedup_key: String,
    pub causation_depth: i32,
    pub origin_run_id: Option<uuid::Uuid>,
    pub status: String,
    pub detail: String,
    pub payload_json: serde_json::Value,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub trigger_name: String,
    pub workflow_name: String,
}

/// CountTriggerFiresSince.
pub async fn count_trigger_fires_since<'e>(
    db: impl sqlx::PgExecutor<'e>,
    trigger_id: uuid::Uuid,
    created_at: chrono::DateTime<chrono::Utc>,
) -> sqlx::Result<i32> {
    sqlx::query_scalar(
        "SELECT count(*)::int FROM automation_events
WHERE trigger_id = $1
  AND status = 'fired'
  AND created_at >= $2",
    )
    .bind(trigger_id)
    .bind(created_at)
    .fetch_one(db)
    .await
}

/// Parameters of [`create_automation_event`].
#[derive(Debug, Clone, PartialEq)]
pub struct CreateAutomationEventParams {
    pub workspace_id: uuid::Uuid,
    pub user_id: uuid::Uuid,
    pub trigger_id: uuid::Uuid,
    pub workflow_run_id: Option<uuid::Uuid>,
    pub event_kind: String,
    pub dedup_key: String,
    pub causation_depth: i32,
    pub origin_run_id: Option<uuid::Uuid>,
    pub status: String,
    pub detail: String,
    pub payload_json: serde_json::Value,
}

/// CreateAutomationEvent.
pub async fn create_automation_event<'e>(
    db: impl sqlx::PgExecutor<'e>,
    p: &CreateAutomationEventParams,
) -> sqlx::Result<Option<super::models::AutomationEvent>> {
    sqlx::query_as(
        "INSERT INTO automation_events (
  workspace_id, user_id, trigger_id, workflow_run_id, event_kind,
  dedup_key, causation_depth, origin_run_id, status, detail, payload_json
) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
RETURNING id, workspace_id, user_id, trigger_id, workflow_run_id, event_kind, dedup_key, causation_depth, origin_run_id, status, detail, payload_json, created_at",
    )
    .bind(p.workspace_id)
    .bind(p.user_id)
    .bind(p.trigger_id)
    .bind(p.workflow_run_id)
    .bind(&p.event_kind)
    .bind(&p.dedup_key)
    .bind(p.causation_depth)
    .bind(p.origin_run_id)
    .bind(&p.status)
    .bind(&p.detail)
    .bind(&p.payload_json)
    .fetch_optional(db)
    .await
}

/// Parameters of [`create_workflow_trigger`].
#[derive(Debug, Clone, PartialEq)]
pub struct CreateWorkflowTriggerParams {
    pub workspace_id: uuid::Uuid,
    pub user_id: uuid::Uuid,
    pub workflow_id: uuid::Uuid,
    pub space_id: Option<uuid::Uuid>,
    pub name: String,
    pub kind: String,
    pub filter_json: serde_json::Value,
    pub enabled: bool,
    pub cooldown_seconds: i32,
    pub max_runs_per_hour: i32,
    pub webhook_secret_hash: String,
}

/// CreateWorkflowTrigger.
pub async fn create_workflow_trigger<'e>(
    db: impl sqlx::PgExecutor<'e>,
    p: &CreateWorkflowTriggerParams,
) -> sqlx::Result<Option<super::models::WorkflowTrigger>> {
    sqlx::query_as(
        "INSERT INTO workflow_triggers (
  workspace_id, user_id, workflow_id, space_id, name, kind, filter_json,
  enabled, cooldown_seconds, max_runs_per_hour, webhook_secret_hash
) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
RETURNING id, workspace_id, user_id, workflow_id, space_id, name, kind, filter_json, enabled, cooldown_seconds, max_runs_per_hour, webhook_secret_hash, last_fired_at, run_count, last_error, created_at, updated_at, capability_profile",
    )
    .bind(p.workspace_id)
    .bind(p.user_id)
    .bind(p.workflow_id)
    .bind(p.space_id)
    .bind(&p.name)
    .bind(&p.kind)
    .bind(&p.filter_json)
    .bind(p.enabled)
    .bind(p.cooldown_seconds)
    .bind(p.max_runs_per_hour)
    .bind(&p.webhook_secret_hash)
    .fetch_optional(db)
    .await
}

/// DeleteWorkflowTrigger. Returns the rows deleted.
pub async fn delete_workflow_trigger<'e>(
    db: impl sqlx::PgExecutor<'e>,
    id: uuid::Uuid,
    workspace_id: uuid::Uuid,
    user_id: uuid::Uuid,
) -> sqlx::Result<u64> {
    let res = sqlx::query(
        "DELETE FROM workflow_triggers
WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
    )
    .bind(id)
    .bind(workspace_id)
    .bind(user_id)
    .execute(db)
    .await?;
    Ok(res.rows_affected())
}

/// GetWorkflowTrigger.
pub async fn get_workflow_trigger<'e>(
    db: impl sqlx::PgExecutor<'e>,
    id: uuid::Uuid,
    workspace_id: uuid::Uuid,
    user_id: uuid::Uuid,
) -> sqlx::Result<Option<GetWorkflowTriggerRow>> {
    sqlx::query_as(
        "SELECT t.id, t.workspace_id, t.user_id, t.workflow_id, t.space_id, t.name, t.kind, t.filter_json, t.enabled, t.cooldown_seconds, t.max_runs_per_hour, t.webhook_secret_hash, t.last_fired_at, t.run_count, t.last_error, t.created_at, t.updated_at, t.capability_profile, w.name AS workflow_name, w.published_version AS workflow_published_version
FROM workflow_triggers t
JOIN workflows w ON w.id = t.workflow_id
WHERE t.id = $1 AND t.workspace_id = $2 AND t.user_id = $3",
    )
    .bind(id)
    .bind(workspace_id)
    .bind(user_id)
    .fetch_optional(db)
    .await
}

/// GetWorkflowTriggerByID.
pub async fn get_workflow_trigger_by_id<'e>(
    db: impl sqlx::PgExecutor<'e>,
    id: uuid::Uuid,
) -> sqlx::Result<Option<GetWorkflowTriggerByIdRow>> {
    sqlx::query_as(
        "SELECT t.id, t.workspace_id, t.user_id, t.workflow_id, t.space_id, t.name, t.kind, t.filter_json, t.enabled, t.cooldown_seconds, t.max_runs_per_hour, t.webhook_secret_hash, t.last_fired_at, t.run_count, t.last_error, t.created_at, t.updated_at, t.capability_profile, w.name AS workflow_name, w.published_version AS workflow_published_version
FROM workflow_triggers t
JOIN workflows w ON w.id = t.workflow_id
WHERE t.id = $1",
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

/// HasFiredDedupEvent.
pub async fn has_fired_dedup_event<'e>(
    db: impl sqlx::PgExecutor<'e>,
    trigger_id: uuid::Uuid,
    dedup_key: &str,
) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (
  SELECT 1 FROM automation_events
  WHERE trigger_id = $1
    AND dedup_key = $2
    AND status = 'fired'
)::boolean",
    )
    .bind(trigger_id)
    .bind(dedup_key)
    .fetch_one(db)
    .await
}

/// ListAllEnabledTriggersByKind.
pub async fn list_all_enabled_triggers_by_kind<'e>(
    db: impl sqlx::PgExecutor<'e>,
    kind: &str,
) -> sqlx::Result<Vec<ListAllEnabledTriggersByKindRow>> {
    sqlx::query_as(
        "SELECT t.id, t.workspace_id, t.user_id, t.workflow_id, t.space_id, t.name, t.kind, t.filter_json, t.enabled, t.cooldown_seconds, t.max_runs_per_hour, t.webhook_secret_hash, t.last_fired_at, t.run_count, t.last_error, t.created_at, t.updated_at, t.capability_profile, w.name AS workflow_name, w.published_version AS workflow_published_version
FROM workflow_triggers t
JOIN workflows w ON w.id = t.workflow_id
WHERE t.kind = $1
  AND t.enabled = true
  AND w.published IS NOT NULL
ORDER BY t.created_at ASC, t.id ASC",
    )
    .bind(kind)
    .fetch_all(db)
    .await
}

/// ListAutomationEvents.
pub async fn list_automation_events<'e>(
    db: impl sqlx::PgExecutor<'e>,
    workspace_id: uuid::Uuid,
    user_id: uuid::Uuid,
    limit: i32,
    trigger_id: Option<uuid::Uuid>,
) -> sqlx::Result<Vec<ListAutomationEventsRow>> {
    sqlx::query_as(
        "SELECT e.id, e.workspace_id, e.user_id, e.trigger_id, e.workflow_run_id, e.event_kind, e.dedup_key, e.causation_depth, e.origin_run_id, e.status, e.detail, e.payload_json, e.created_at, t.name AS trigger_name, w.name AS workflow_name
FROM automation_events e
JOIN workflow_triggers t ON t.id = e.trigger_id
JOIN workflows w ON w.id = t.workflow_id
WHERE e.workspace_id = $1
  AND e.user_id = $2
  AND ($4::uuid IS NULL OR e.trigger_id = $4::uuid)
ORDER BY e.created_at DESC, e.id DESC
LIMIT $3",
    )
    .bind(workspace_id)
    .bind(user_id)
    .bind(limit)
    .bind(trigger_id)
    .fetch_all(db)
    .await
}

/// ListEnabledTriggersByKind.
pub async fn list_enabled_triggers_by_kind<'e>(
    db: impl sqlx::PgExecutor<'e>,
    workspace_id: uuid::Uuid,
    kind: &str,
) -> sqlx::Result<Vec<ListEnabledTriggersByKindRow>> {
    sqlx::query_as(
        "SELECT t.id, t.workspace_id, t.user_id, t.workflow_id, t.space_id, t.name, t.kind, t.filter_json, t.enabled, t.cooldown_seconds, t.max_runs_per_hour, t.webhook_secret_hash, t.last_fired_at, t.run_count, t.last_error, t.created_at, t.updated_at, t.capability_profile, w.name AS workflow_name, w.published_version AS workflow_published_version
FROM workflow_triggers t
JOIN workflows w ON w.id = t.workflow_id
WHERE t.workspace_id = $1
  AND t.kind = $2
  AND t.enabled = true
  AND w.published IS NOT NULL
ORDER BY t.created_at ASC, t.id ASC",
    )
    .bind(workspace_id)
    .bind(kind)
    .fetch_all(db)
    .await
}

/// ListRecentlyEndedCalendarEventsForTriggers (`end_at_from`/`end_at_to` are
/// sqlc's `EndAt` and `EndAt_2`).
pub async fn list_recently_ended_calendar_events_for_triggers<'e>(
    db: impl sqlx::PgExecutor<'e>,
    workspace_id: uuid::Uuid,
    user_id: uuid::Uuid,
    end_at_from: chrono::DateTime<chrono::Utc>,
    end_at_to: chrono::DateTime<chrono::Utc>,
) -> sqlx::Result<Vec<super::models::CalendarEvent>> {
    sqlx::query_as(
        "SELECT id, workspace_id, user_id, source_id, external_id, calendar_name, calendar_color, title, notes, location, url, start_at, end_at, all_day, timezone, status, attendees_json, recurrence_rule, created_at, updated_at, location_title, location_lat, location_lng FROM calendar_events
WHERE workspace_id = $1
  AND user_id = $2
  AND status <> 'cancelled'
  AND end_at >= $3
  AND end_at <= $4
ORDER BY end_at ASC",
    )
    .bind(workspace_id)
    .bind(user_id)
    .bind(end_at_from)
    .bind(end_at_to)
    .fetch_all(db)
    .await
}

/// ListUpcomingCalendarEventsForTriggers (`start_at_from`/`start_at_to` are
/// sqlc's `StartAt` and `StartAt_2`).
pub async fn list_upcoming_calendar_events_for_triggers<'e>(
    db: impl sqlx::PgExecutor<'e>,
    workspace_id: uuid::Uuid,
    user_id: uuid::Uuid,
    start_at_from: chrono::DateTime<chrono::Utc>,
    start_at_to: chrono::DateTime<chrono::Utc>,
) -> sqlx::Result<Vec<super::models::CalendarEvent>> {
    sqlx::query_as(
        "SELECT id, workspace_id, user_id, source_id, external_id, calendar_name, calendar_color, title, notes, location, url, start_at, end_at, all_day, timezone, status, attendees_json, recurrence_rule, created_at, updated_at, location_title, location_lat, location_lng FROM calendar_events
WHERE workspace_id = $1
  AND user_id = $2
  AND status <> 'cancelled'
  AND start_at >= $3
  AND start_at <= $4
ORDER BY start_at ASC",
    )
    .bind(workspace_id)
    .bind(user_id)
    .bind(start_at_from)
    .bind(start_at_to)
    .fetch_all(db)
    .await
}

/// ListWorkflowTriggers: event-driven cross-app automation triggers and
/// deduplicated event firing log.
pub async fn list_workflow_triggers<'e>(
    db: impl sqlx::PgExecutor<'e>,
    workspace_id: uuid::Uuid,
    user_id: uuid::Uuid,
) -> sqlx::Result<Vec<ListWorkflowTriggersRow>> {
    sqlx::query_as(
        "SELECT t.id, t.workspace_id, t.user_id, t.workflow_id, t.space_id, t.name, t.kind, t.filter_json, t.enabled, t.cooldown_seconds, t.max_runs_per_hour, t.webhook_secret_hash, t.last_fired_at, t.run_count, t.last_error, t.created_at, t.updated_at, t.capability_profile, w.name AS workflow_name, w.published_version AS workflow_published_version
FROM workflow_triggers t
JOIN workflows w ON w.id = t.workflow_id
WHERE t.workspace_id = $1 AND t.user_id = $2
ORDER BY t.created_at DESC, t.id DESC
LIMIT 200",
    )
    .bind(workspace_id)
    .bind(user_id)
    .fetch_all(db)
    .await
}

/// RecordWorkflowTriggerError.
pub async fn record_workflow_trigger_error<'e>(
    db: impl sqlx::PgExecutor<'e>,
    id: uuid::Uuid,
    last_error: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE workflow_triggers
SET last_error = $2,
    updated_at = now()
WHERE id = $1",
    )
    .bind(id)
    .bind(last_error)
    .execute(db)
    .await?;
    Ok(())
}

/// RecordWorkflowTriggerFired.
pub async fn record_workflow_trigger_fired<'e>(
    db: impl sqlx::PgExecutor<'e>,
    id: uuid::Uuid,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE workflow_triggers
SET last_fired_at = now(),
    run_count = run_count + 1,
    last_error = '',
    updated_at = now()
WHERE id = $1",
    )
    .bind(id)
    .execute(db)
    .await?;
    Ok(())
}

/// RotateWorkflowTriggerWebhookSecret.
pub async fn rotate_workflow_trigger_webhook_secret<'e>(
    db: impl sqlx::PgExecutor<'e>,
    id: uuid::Uuid,
    workspace_id: uuid::Uuid,
    user_id: uuid::Uuid,
    webhook_secret_hash: &str,
) -> sqlx::Result<Option<super::models::WorkflowTrigger>> {
    sqlx::query_as(
        "UPDATE workflow_triggers
SET webhook_secret_hash = $4,
    updated_at = now()
WHERE id = $1 AND workspace_id = $2 AND user_id = $3
RETURNING id, workspace_id, user_id, workflow_id, space_id, name, kind, filter_json, enabled, cooldown_seconds, max_runs_per_hour, webhook_secret_hash, last_fired_at, run_count, last_error, created_at, updated_at, capability_profile",
    )
    .bind(id)
    .bind(workspace_id)
    .bind(user_id)
    .bind(webhook_secret_hash)
    .fetch_optional(db)
    .await
}

/// Parameters of [`update_workflow_trigger`].
#[derive(Debug, Clone, PartialEq)]
pub struct UpdateWorkflowTriggerParams {
    pub id: uuid::Uuid,
    pub workspace_id: uuid::Uuid,
    pub user_id: uuid::Uuid,
    pub name: String,
    pub space_id: Option<uuid::Uuid>,
    pub filter_json: serde_json::Value,
    pub enabled: bool,
    pub cooldown_seconds: i32,
    pub max_runs_per_hour: i32,
}

/// UpdateWorkflowTrigger.
pub async fn update_workflow_trigger<'e>(
    db: impl sqlx::PgExecutor<'e>,
    p: &UpdateWorkflowTriggerParams,
) -> sqlx::Result<Option<super::models::WorkflowTrigger>> {
    sqlx::query_as(
        "UPDATE workflow_triggers
SET name = $4,
    space_id = $5,
    filter_json = $6,
    enabled = $7,
    cooldown_seconds = $8,
    max_runs_per_hour = $9,
    updated_at = now()
WHERE id = $1 AND workspace_id = $2 AND user_id = $3
RETURNING id, workspace_id, user_id, workflow_id, space_id, name, kind, filter_json, enabled, cooldown_seconds, max_runs_per_hour, webhook_secret_hash, last_fired_at, run_count, last_error, created_at, updated_at, capability_profile",
    )
    .bind(p.id)
    .bind(p.workspace_id)
    .bind(p.user_id)
    .bind(&p.name)
    .bind(p.space_id)
    .bind(&p.filter_json)
    .bind(p.enabled)
    .bind(p.cooldown_seconds)
    .bind(p.max_runs_per_hour)
    .fetch_optional(db)
    .await
}

/// A queued `automation_outbox` id.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct AutomationOutboxRow {
    pub enqueued_at: chrono::DateTime<chrono::Utc>,
    pub id: i64,
    pub kind: String,
    pub source_id: uuid::Uuid,
    /// Which transition queued the row, when its kind has several (pr_event:
    /// '' for an approval, else merged, closed, ci_failed, ci_passed or
    /// review_comment).
    pub detail: String,
}

/// ListAutomationOutbox returns the oldest queued events first.
pub async fn list_automation_outbox<'e>(
    db: impl sqlx::PgExecutor<'e>,
    limit: i64,
) -> sqlx::Result<Vec<AutomationOutboxRow>> {
    sqlx::query_as(
        "SELECT id, kind, source_id, detail, enqueued_at FROM automation_outbox ORDER BY id ASC LIMIT $1",
    )
    .bind(limit)
    .fetch_all(db)
    .await
}

/// DeleteAutomationOutbox removes handled queue rows.
pub async fn delete_automation_outbox<'e>(
    db: impl sqlx::PgExecutor<'e>,
    ids: &[i64],
) -> sqlx::Result<u64> {
    sqlx::query("DELETE FROM automation_outbox WHERE id = ANY($1)")
        .bind(ids)
        .execute(db)
        .await
        .map(|r| r.rows_affected())
}

/// A person's published Knowledge page version, for `knowledge_updated`.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct KnowledgeEventSourceRow {
    pub workspace_id: uuid::Uuid,
    pub user_id: uuid::Uuid,
    pub page_id: uuid::Uuid,
    pub version_id: uuid::Uuid,
    pub path: String,
    pub title: String,
    pub properties: serde_json::Value,
    pub note: String,
}

/// GetKnowledgeEventSource loads a version queued by the outbox; `None` when
/// it is gone or is not a Knowledge page.
pub async fn get_knowledge_event_source<'e>(
    db: impl sqlx::PgExecutor<'e>,
    version_id: uuid::Uuid,
) -> sqlx::Result<Option<KnowledgeEventSourceRow>> {
    sqlx::query_as(
        "SELECT a.workspace_id, v.created_by_id AS user_id, a.id AS page_id, v.id AS version_id,
       a.path, a.title, v.properties, v.note
FROM artifact_versions v
JOIN artifacts a ON a.id = v.artifact_id
WHERE v.id = $1 AND a.type = 'note' AND a.path IS NOT NULL",
    )
    .bind(version_id)
    .fetch_optional(db)
    .await
}

/// A Mail Butler triage decision, for `mail_matched`.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct MailTriageEventSourceRow {
    pub workspace_id: uuid::Uuid,
    pub user_id: uuid::Uuid,
    pub account_id: uuid::Uuid,
    pub log_id: uuid::Uuid,
    pub from_email: String,
    pub from_name: String,
    pub subject: String,
    pub source_folder: String,
    pub target_folder: String,
    pub action: String,
    pub tier: String,
    pub reason: String,
    pub dry_run: bool,
}

/// GetMailTriageEventSource loads a triage log row queued by the outbox.
pub async fn get_mail_triage_event_source<'e>(
    db: impl sqlx::PgExecutor<'e>,
    log_id: uuid::Uuid,
) -> sqlx::Result<Option<MailTriageEventSourceRow>> {
    sqlx::query_as(
        "SELECT a.workspace_id, a.user_id, l.account_id, l.id AS log_id, l.from_email, l.from_name,
       l.subject, l.source_folder, l.target_folder, l.action, l.tier, l.reason, l.dry_run
FROM mail_triage_log l
JOIN mail_accounts a ON a.id = l.account_id
WHERE l.id = $1",
    )
    .bind(log_id)
    .fetch_optional(db)
    .await
}

/// A recording that reached 'ready', for `recording_finished`.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct RecordingEventSourceRow {
    pub workspace_id: uuid::Uuid,
    pub user_id: uuid::Uuid,
    pub id: uuid::Uuid,
    pub title: String,
    pub source_kind: String,
    pub duration_ms: i64,
    pub summary_md: String,
    pub transcript_text: String,
}

/// GetRecordingEventSource loads a recording queued by the outbox; `None`
/// when it is gone or no longer ready.
pub async fn get_recording_event_source<'e>(
    db: impl sqlx::PgExecutor<'e>,
    id: uuid::Uuid,
) -> sqlx::Result<Option<RecordingEventSourceRow>> {
    sqlx::query_as(
        "SELECT workspace_id, user_id, id, title, source_kind, duration_ms, summary_md, transcript_text
FROM meeting_recordings
WHERE id = $1 AND status = 'ready'",
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

/// A GitHub PR approval, for `pr_event`.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PrApprovalEventSourceRow {
    pub workspace_id: uuid::Uuid,
    pub id: uuid::Uuid,
    pub repository: String,
    pub number: i32,
    pub title: String,
    pub url: String,
    pub approver: String,
    pub approved_at: chrono::DateTime<chrono::Utc>,
}

/// GetPrApprovalEventSource loads an approval queued by the outbox.
pub async fn get_pr_approval_event_source<'e>(
    db: impl sqlx::PgExecutor<'e>,
    id: uuid::Uuid,
) -> sqlx::Result<Option<PrApprovalEventSourceRow>> {
    sqlx::query_as(
        "SELECT workspace_id, id, repository, number, title, url, approver, approved_at
FROM github_pr_approvals
WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

/// A pushed pull request that merged or closed, for `pr_event`.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PrStateEventSourceRow {
    pub workspace_id: uuid::Uuid,
    pub user_id: uuid::Uuid,
    pub id: uuid::Uuid,
    pub chat_id: uuid::Uuid,
    pub repo_url: String,
    pub branch: String,
    pub title: String,
    pub pr_url: String,
    pub pr_number: Option<i32>,
    pub pr_state: Option<String>,
}

/// GetPrStateEventSource loads a push request queued by the outbox.
pub async fn get_pr_state_event_source<'e>(
    db: impl sqlx::PgExecutor<'e>,
    id: uuid::Uuid,
) -> sqlx::Result<Option<PrStateEventSourceRow>> {
    sqlx::query_as(
        "SELECT workspace_id, user_id, id, chat_id, repo_url, branch, title, pr_url, pr_number, pr_state
FROM push_requests
WHERE id = $1 AND pr_url IS NOT NULL",
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

/// A pull request's CI and review state, with the newest push request that
/// opened it (for whose event it is), for `pr_event`.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PrFeedbackEventSourceRow {
    pub workspace_id: uuid::Uuid,
    pub id: uuid::Uuid,
    pub pr_url: String,
    pub head_sha: String,
    pub ci_state: String,
    pub failed_checks: serde_json::Value,
    pub unresolved_threads: i32,
    pub review_threads: serde_json::Value,
    pub ci_failed_at: Option<chrono::DateTime<chrono::Utc>>,
    pub review_updated_at: Option<chrono::DateTime<chrono::Utc>>,
    pub user_id: Option<uuid::Uuid>,
    pub chat_id: Option<uuid::Uuid>,
    pub repo_url: Option<String>,
    pub branch: Option<String>,
    pub title: Option<String>,
    pub pr_number: Option<i32>,
}

/// GetPrFeedbackEventSource loads a pr_feedback row queued by the outbox.
pub async fn get_pr_feedback_event_source<'e>(
    db: impl sqlx::PgExecutor<'e>,
    id: uuid::Uuid,
) -> sqlx::Result<Option<PrFeedbackEventSourceRow>> {
    sqlx::query_as(
        "SELECT f.workspace_id, f.id, f.pr_url, f.head_sha, f.ci_state, f.failed_checks,
       f.unresolved_threads, f.review_threads, f.ci_failed_at, f.review_updated_at,
       p.user_id, p.chat_id, p.repo_url, p.branch, p.title, p.pr_number
FROM pr_feedback f
LEFT JOIN LATERAL (
    SELECT user_id, chat_id, repo_url, branch, title, pr_number
    FROM push_requests
    WHERE workspace_id = f.workspace_id AND pr_url = f.pr_url
    ORDER BY created_at DESC
    LIMIT 1
) p ON true
WHERE f.id = $1",
    )
    .bind(id)
    .fetch_optional(db)
    .await
}
