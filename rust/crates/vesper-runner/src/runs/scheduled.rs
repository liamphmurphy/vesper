//! Port of `server/internal/runs/scheduled.go`: scheduled tasks. A task runs
//! a prompt, a published workflow or a Custom App MCP tool on a recurring
//! schedule; each run's outcome lands in the person's Inbox.
//!
//! Two domains that aren't ported join as stand-ins on
//! [`Service`](super::Service): [`CustomAppMcp`] (Go `customapps.Service`) and
//! [`WorkflowLauncher`](super::automations::WorkflowLauncher) (Go
//! `StartWorkflow`). Without a Custom App implementation, Custom App tasks
//! can't be created (no slug resolves) and a due one fails with "Custom app
//! unavailable"; without a launcher, workflow runs fail to start.
//!
//! Go's request `context.Context` has no counterpart: the due-task loop takes
//! a [`CancellationToken`] instead, and the Custom App tool call is bounded
//! with a timeout.

use std::time::Duration;

use chrono::{DateTime, Utc};
use futures_util::future::BoxFuture;
use serde_json::{Map, Value};
use sqlx::PgConnection;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_core::error::AppError;

use super::automations::go_html_escape;
use super::chat::{ChatInput, ChatMessageInput, lock_chat, one};
use super::schedule::Schedule;
use super::{Service, TERMINAL, event, recompute_agent_status};
use crate::store::chat as qc;
use crate::store::chat_spaces as qs;
use crate::store::connectors as qconn;
use crate::store::custom_apps as qapp;
use crate::store::models::{ChatSession, ScheduledTask, ScheduledTaskRun};
use crate::store::runs as q;
use crate::store::scheduled_tasks::{
    self as qt, ActiveScheduledRunsRow, AttachScheduledRunParams, CreateScheduledTaskParams,
    FinishScheduledRunParams, UpdateScheduledTaskParams,
};
use crate::store::user_secrets as qsec;
use crate::store::workflows as qw;

const SCHEDULED_TRIGGER_SCHEDULE: &str = "schedule";
const SCHEDULED_TRIGGER_MANUAL: &str = "manual";
const SCHEDULED_TRIGGER_CATCH_UP: &str = "catchup";
/// A task this late was missed while Vesper was off, not just picked up by
/// the poll.
const SCHEDULED_LATE_AFTER: Duration = Duration::from_secs(2 * 60);
/// A run with no chat this long means the process died while starting it.
const SCHEDULED_START_GRACE: Duration = Duration::from_secs(5 * 60);
/// Bounds one direct Custom App MCP tool run.
const MAX_SCHEDULED_CUSTOM_APP_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const MAX_SCHEDULED_TOOL_SUMMARY_RUNES: usize = 2000;

const SCHEDULED_PROMPT_NOTE: &str = "\n\n(Vesper: this is a scheduled task and nobody is watching it run. Don't ask questions: do the work and end with the result, which goes to the person's Inbox.)";

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

/// A Custom App with an MCP server (Go `customapps.MCPServerApp`, the fields
/// scheduled tasks read).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct McpServerApp {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub slug: String,
    pub name: String,
    pub bundle_mcp_js: String,
}

/// The Custom App operations scheduled tasks call (Go `customapps.ValidSlug`,
/// `Service.GetMCPServerByID` and `Service.CallMCPTool` with a
/// non-interactive `MCPCallContext`). A stand-in until that domain is ported.
pub trait CustomAppMcp: Send + Sync {
    /// Go `customapps.ValidSlug`: the trimmed slug, or an invalid error.
    fn valid_slug(&self, slug: &str) -> Result<String, AppError>;

    /// Go `GetMCPServerByID`; not found is [`AppError::not_found`].
    fn get_mcp_server_by_id(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
    ) -> BoxFuture<'_, Result<McpServerApp, AppError>>;

    /// Go `CallMCPTool`, run non-interactively; returns the tool's result.
    fn call_mcp_tool<'a>(
        &'a self,
        app: &'a McpServerApp,
        tool: &'a str,
        args: Map<String, Value>,
    ) -> BoxFuture<'a, Result<Value, AppError>>;
}

/// Creates or replaces a task.
#[derive(Debug, Clone, Default)]
pub struct ScheduledTaskInput {
    pub revision: i32,
    pub name: String,
    pub kind: String,
    pub instructions: String,
    pub workflow_id: Option<Uuid>,
    pub persona_id: Option<Uuid>,
    pub space_id: Option<Uuid>,
    pub chat_id: Option<Uuid>,
    pub connector_ids: Vec<Uuid>,
    pub custom_app_slug: String,
    pub custom_app_tool: String,
    pub custom_app_args: Option<Map<String, Value>>,
    pub schedule: Schedule,
    pub enabled: bool,
    pub fresh_chat_per_run: bool,
    pub fresh_context_per_run: Option<bool>,
    pub max_minutes: Option<i32>,
    pub max_cost_micros: Option<i64>,
}

impl ScheduledTaskInput {
    fn effective_fresh_context(&self) -> bool {
        self.fresh_context_per_run.unwrap_or(true)
    }
}

struct ResolvedScheduledFields {
    space_id: Option<Uuid>,
    custom_app_id: Option<Uuid>,
    custom_app_tool: String,
    custom_app_args: Value,
    next: Option<DateTime<Utc>>,
    fresh_chat: bool,
    fresh_context: bool,
}

fn custom_app_slug_error() -> AppError {
    AppError::invalid("custom_app_slug", "choose a custom app with an MCP server")
}

impl Service {
    async fn scheduled_fields(
        &self,
        conn: &mut PgConnection,
        ws: Uuid,
        user: Uuid,
        input: &mut ScheduledTaskInput,
    ) -> Result<ResolvedScheduledFields, AppError> {
        let mut out = ResolvedScheduledFields {
            space_id: None,
            custom_app_id: None,
            custom_app_tool: String::new(),
            custom_app_args: Value::Object(Map::new()),
            next: None,
            fresh_chat: input.fresh_chat_per_run,
            fresh_context: input.effective_fresh_context(),
        };
        input.name = input.name.trim().to_owned();
        if input.name.is_empty() || input.name.chars().count() > 120 {
            return Err(AppError::invalid("name", "must be 1–120 characters"));
        }
        if let Some(m) = input.max_minutes
            && !(1..=240).contains(&m)
        {
            return Err(AppError::invalid("max_minutes", "must be 1–240"));
        }
        if let Some(c) = input.max_cost_micros
            && c < 1
        {
            return Err(AppError::invalid("max_cost_micros", "must be positive"));
        }
        match input.kind.as_str() {
            "prompt" => {
                input.instructions = input.instructions.trim().to_owned();
                if input.instructions.is_empty() || input.instructions.chars().count() > 20000 {
                    return Err(AppError::invalid(
                        "instructions",
                        "provide 1–20000 characters",
                    ));
                }
                input.workflow_id = None;
                input.custom_app_slug.clear();
                input.custom_app_tool.clear();
                input.custom_app_args = None;
            }
            "workflow" => {
                let Some(workflow_id) = input.workflow_id else {
                    return Err(AppError::invalid("workflow_id", "choose a workflow"));
                };
                let w = qw::get_workflow(&mut *conn, workflow_id, ws, user)
                    .await
                    .map_err(db)?
                    .ok_or_else(|| AppError::invalid("workflow_id", "no such workflow"))?;
                if w.published.is_none() {
                    return Err(AppError::invalid(
                        "workflow_id",
                        "publish this workflow first",
                    ));
                }
                // Workflow steps don't use connectors yet.
                input.connector_ids.clear();
                input.custom_app_slug.clear();
                input.custom_app_tool.clear();
                input.custom_app_args = None;
                out.fresh_chat = true;
                out.fresh_context = true;
            }
            "custom_app" => {
                let apps = self
                    .custom_app_mcp
                    .clone()
                    .ok_or_else(custom_app_slug_error)?;
                let slug = apps
                    .valid_slug(&input.custom_app_slug)
                    .map_err(|_| custom_app_slug_error())?;
                let app = qapp::get_custom_app_with_mcp_by_slug(&mut *conn, ws, user, &slug)
                    .await
                    .map_err(db)?
                    .filter(|a| !a.bundle_mcp_js.trim().is_empty())
                    .ok_or_else(custom_app_slug_error)?;
                // Go ignores an unmarshal error: no tools then.
                let tools: Vec<Value> =
                    serde_json::from_value(app.mcp_tools.clone()).unwrap_or_default();
                let tool_name = input.custom_app_tool.trim().to_owned();
                if tool_name.is_empty()
                    || !tools
                        .iter()
                        .any(|t| t.get("name").and_then(Value::as_str) == Some(tool_name.as_str()))
                {
                    return Err(AppError::invalid(
                        "custom_app_tool",
                        "choose one of this app's MCP tools",
                    ));
                }
                if let Some(args) = &input.custom_app_args {
                    let raw = go_html_escape(&serde_json::to_string(args).map_err(|_| {
                        AppError::invalid("custom_app_args", "arguments must be valid JSON")
                    })?);
                    if raw.len() > 16 << 10 {
                        return Err(AppError::invalid(
                            "custom_app_args",
                            "arguments must be at most 16 KB",
                        ));
                    }
                    out.custom_app_args = Value::Object(args.clone());
                }
                input.instructions.clear();
                input.workflow_id = None;
                input.persona_id = None;
                input.space_id = None;
                input.chat_id = None;
                input.connector_ids.clear();
                input.max_cost_micros = None;
                out.fresh_chat = false;
                out.fresh_context = true;
                out.custom_app_id = Some(app.id);
                out.custom_app_tool = tool_name;
            }
            _ => {
                return Err(AppError::invalid(
                    "kind",
                    "must be prompt, workflow, or custom_app",
                ));
            }
        }
        if let Some(pid) = input.persona_id
            && crate::personas::store::get_persona(&mut *conn, pid, ws, user)
                .await
                .map_err(db)?
                .is_none()
        {
            return Err(AppError::invalid("persona_id", "unknown persona"));
        }
        for id in &input.connector_ids {
            if qconn::get_connector(&mut *conn, *id, ws, user)
                .await
                .map_err(db)?
                .is_none()
            {
                return Err(AppError::invalid("connector_ids", "unknown connector"));
            }
        }
        // Resolve Space cleanly: any non-app Space may own a task.
        if let Some(sid) = input.space_id {
            let sp = qs::get_chat_space(&mut *conn, sid, ws, user)
                .await
                .map_err(db)?
                .filter(|sp| sp.app.is_none())
                .ok_or_else(|| AppError::invalid("space_id", "unknown space"))?;
            out.space_id = Some(sp.id);
        }
        let next_at = input.schedule.next(Utc::now())?;
        if input.enabled {
            out.next = Some(next_at);
        }
        Ok(out)
    }

    /// Creates a scheduled task; a persistent prompt task gets (or adopts) a
    /// conversation to run in.
    pub async fn create_scheduled_task(
        &self,
        ws: Uuid,
        user: Uuid,
        mut input: ScheduledTaskInput,
    ) -> Result<ScheduledTask, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let mut f = self.scheduled_fields(&mut tx, ws, user, &mut input).await?;
        let mut chat_id = None;
        if input.kind == "prompt" && !f.fresh_chat {
            if let Some(cid) = input.chat_id {
                let chat = lock_chat(&mut tx, ws, user, cid)
                    .await
                    .map_err(|_| AppError::invalid("chat_id", "unknown conversation"))?;
                if chat.archived || chat.temporary || chat.hidden || chat.parent_chat_id.is_some() {
                    return Err(AppError::invalid(
                        "chat_id",
                        "choose an active, non-temporary conversation",
                    ));
                }
                if qt::get_scheduled_task_by_chat(&mut *tx, Some(chat.id), ws, user)
                    .await
                    .map_err(db)?
                    .is_some()
                {
                    return Err(AppError::conflict(
                        "this conversation already has a schedule",
                    ));
                }
                if input.persona_id.is_none() {
                    input.persona_id = chat.persona_id;
                }
                if f.space_id.is_none() && chat.space_id.is_some() {
                    f.space_id = chat.space_id;
                }
                chat_id = Some(chat.id);
            } else {
                let (chat, _) = self
                    .start_chat_with_message(
                        &mut tx,
                        ws,
                        user,
                        ChatInput {
                            space_id: f.space_id,
                            title: input.name.clone(),
                            persona_id: input.persona_id,
                            connector_ids: Some(input.connector_ids.clone()),
                            hidden: false,
                            ..ChatInput::default()
                        },
                    )
                    .await?;
                chat_id = Some(chat.id);
            }
        }
        let out = qt::create_scheduled_task(
            &mut *tx,
            &CreateScheduledTaskParams {
                workspace_id: ws,
                user_id: user,
                name: input.name,
                kind: input.kind,
                instructions: input.instructions,
                workflow_id: input.workflow_id,
                persona_id: input.persona_id,
                space_id: f.space_id,
                chat_id,
                connector_ids: input.connector_ids,
                custom_app_id: f.custom_app_id,
                custom_app_tool: f.custom_app_tool,
                custom_app_args: f.custom_app_args,
                frequency: input.schedule.frequency,
                weekdays: input.schedule.weekdays,
                month_day: input.schedule.month_day,
                at_time: input.schedule.at_time,
                timezone: input.schedule.timezone,
                cron: input.schedule.cron,
                enabled: input.enabled,
                fresh_chat_per_run: f.fresh_chat,
                fresh_context_per_run: f.fresh_context,
                max_minutes: input.max_minutes,
                max_cost_micros: input.max_cost_micros,
                next_run_at: f.next,
            },
        )
        .await
        .map_err(db)?
        .ok_or_else(AppError::not_found)?;
        tx.commit().await.map_err(db)?;
        Ok(out)
    }

    /// Replaces a task's definition (guarded by its revision).
    pub async fn update_scheduled_task(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        mut input: ScheduledTaskInput,
    ) -> Result<ScheduledTask, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let existing = qt::get_scheduled_task(&mut *tx, id, ws, user)
            .await
            .map_err(db)?
            .ok_or_else(AppError::not_found)?;
        let f = self.scheduled_fields(&mut tx, ws, user, &mut input).await?;
        let mut chat_id = existing.chat_id;
        if input.kind != "prompt" || f.fresh_chat {
            // Switching away from persistent mode detaches the chat without
            // deleting its history.
            chat_id = None;
        } else if chat_id.is_none() {
            let (chat, _) = self
                .start_chat_with_message(
                    &mut tx,
                    ws,
                    user,
                    ChatInput {
                        space_id: f.space_id,
                        title: input.name.clone(),
                        persona_id: input.persona_id,
                        connector_ids: Some(input.connector_ids.clone()),
                        hidden: false,
                        ..ChatInput::default()
                    },
                )
                .await?;
            chat_id = Some(chat.id);
        } else if let Some(cid) = chat_id {
            // Keep the persistent chat's title, space, project, and
            // connectors in step.
            if let Some(mut chat) = qc::lock_chat_session(&mut *tx, cid, ws).await.map_err(db)? {
                if chat.title == existing.name && input.name != existing.name {
                    chat = one(qc::set_chat_title(&mut *tx, chat.id, &input.name).await)?;
                }
                if chat.connector_ids.clone().unwrap_or_default() != input.connector_ids {
                    chat = one(qc::set_chat_connectors(
                        &mut *tx,
                        chat.id,
                        Some(&input.connector_ids),
                    )
                    .await)?;
                }
                if chat.state != "running" && chat.space_id != f.space_id {
                    one(qs::set_chat_space(&mut *tx, f.space_id, chat.id).await)?;
                }
            }
        }
        let out = qt::update_scheduled_task(
            &mut *tx,
            &UpdateScheduledTaskParams {
                id,
                workspace_id: ws,
                revision: input.revision,
                name: input.name,
                kind: input.kind,
                instructions: input.instructions,
                workflow_id: input.workflow_id,
                persona_id: input.persona_id,
                space_id: f.space_id,
                chat_id,
                connector_ids: input.connector_ids,
                custom_app_id: f.custom_app_id,
                custom_app_tool: f.custom_app_tool,
                custom_app_args: f.custom_app_args,
                frequency: input.schedule.frequency,
                weekdays: input.schedule.weekdays,
                month_day: input.schedule.month_day,
                at_time: input.schedule.at_time,
                timezone: input.schedule.timezone,
                cron: input.schedule.cron,
                enabled: input.enabled,
                fresh_chat_per_run: f.fresh_chat,
                fresh_context_per_run: f.fresh_context,
                max_minutes: input.max_minutes,
                max_cost_micros: input.max_cost_micros,
                next_run_at: f.next,
            },
        )
        .await
        .map_err(db)?
        .ok_or_else(|| AppError::conflict("the task changed; reload and try again"))?;
        tx.commit().await.map_err(db)?;
        Ok(out)
    }

    /// The task's space if it still exists and isn't an app's.
    async fn resolve_task_space(
        &self,
        conn: &mut PgConnection,
        t: &ScheduledTask,
    ) -> Result<Option<Uuid>, AppError> {
        let Some(sid) = t.space_id else {
            return Ok(None);
        };
        let sp = qs::get_chat_space(&mut *conn, sid, t.workspace_id, t.user_id)
            .await
            .map_err(db)?;
        Ok(sp.filter(|sp| sp.app.is_none()).map(|_| sid))
    }

    /// Triggers a scheduled run:
    ///   - prompt (persistent thread, default): appends a fresh-context (or
    ///     continuous) turn onto the task's visible recurring chat so all
    ///     briefings live in one native Chat thread.
    ///   - prompt (`fresh_chat_per_run`): spawns a hidden one-off chat
    ///     (unhidden automatically if the person replies to it).
    ///   - workflow: spawns a hidden container chat and starts the workflow
    ///     run.
    async fn launch_scheduled(
        &self,
        t: &ScheduledTask,
        run: &ScheduledTaskRun,
    ) -> Result<(), AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let space_id = self.resolve_task_space(&mut tx, t).await?;
        if t.kind == "prompt" && !t.fresh_chat_per_run {
            self.launch_persistent_prompt_scheduled(&mut tx, t, run, space_id)
                .await?;
            return tx.commit().await.map_err(db);
        }
        let mut input = ChatInput {
            space_id,
            title: t.name.clone(),
            persona_id: t.persona_id,
            hidden: true,
            ..ChatInput::default()
        };
        if t.kind == "prompt" {
            input.connector_ids = Some(t.connector_ids.clone());
            input.message = Some(ChatMessageInput {
                body: t.instructions.clone(),
                suffix: SCHEDULED_PROMPT_NOTE.to_owned(),
                fresh_context: true,
                skip_first_turn_note: true,
                ..ChatMessageInput::default()
            });
        }
        let (chat, trigger_msg) = self
            .start_chat_with_message(&mut tx, t.workspace_id, t.user_id, input)
            .await?;
        let mut workflow_run = None;
        if t.kind == "workflow" {
            // Go starts the workflow on its own pool connection while this
            // transaction still holds the uncommitted chat (flagged in the
            // port report).
            let launcher = self
                .workflow_launcher
                .clone()
                .ok_or_else(|| AppError::conflict("workflows are not configured"))?;
            let workflow_id = t
                .workflow_id
                .ok_or_else(|| AppError::invalid("workflow_id", "choose a workflow"))?;
            let wf = launcher
                .start_workflow(
                    t.workspace_id,
                    t.user_id,
                    chat.id,
                    workflow_id,
                    &t.instructions,
                )
                .await?;
            workflow_run = Some(wf.id);
        }
        qt::attach_scheduled_run(
            &mut *tx,
            &AttachScheduledRunParams {
                id: run.id,
                chat_id: Some(chat.id),
                workflow_run_id: workflow_run,
                trigger_message_id: trigger_msg.map(|m| m.id),
                fresh_context: true,
            },
        )
        .await
        .map_err(db)?;
        tx.commit().await.map_err(db)
    }

    async fn launch_persistent_prompt_scheduled(
        &self,
        conn: &mut PgConnection,
        t: &ScheduledTask,
        run: &ScheduledTaskRun,
        space_id: Option<Uuid>,
    ) -> Result<(), AppError> {
        let mut found: Option<ChatSession> = None;
        if let Some(cid) = t.chat_id
            && let Some(existing) = qc::lock_chat_session(&mut *conn, cid, t.workspace_id)
                .await
                .map_err(db)?
            && existing.created_by == t.user_id
        {
            found = Some(existing);
        }
        let msg_in = ChatMessageInput {
            body: t.instructions.clone(),
            suffix: SCHEDULED_PROMPT_NOTE.to_owned(),
            fresh_context: t.fresh_context_per_run,
            skip_first_turn_note: true,
            ..ChatMessageInput::default()
        };
        let Some(mut chat) = found else {
            let (chat, trigger_msg) = self
                .start_chat_with_message(
                    conn,
                    t.workspace_id,
                    t.user_id,
                    ChatInput {
                        space_id,
                        title: t.name.clone(),
                        persona_id: t.persona_id,
                        connector_ids: Some(t.connector_ids.clone()),
                        hidden: false,
                        message: Some(msg_in),
                        ..ChatInput::default()
                    },
                )
                .await?;
            qt::set_scheduled_task_chat(&mut *conn, t.id, Some(chat.id))
                .await
                .map_err(db)?
                .ok_or_else(AppError::not_found)?;
            return qt::attach_scheduled_run(
                &mut *conn,
                &AttachScheduledRunParams {
                    id: run.id,
                    chat_id: Some(chat.id),
                    workflow_run_id: None,
                    trigger_message_id: trigger_msg.map(|m| m.id),
                    fresh_context: t.fresh_context_per_run,
                },
            )
            .await
            .map_err(db);
        };
        if chat.state == "running" {
            return Err(AppError::conflict(
                "the scheduled conversation is currently busy",
            ));
        }
        if chat.archived {
            chat = one(qc::unarchive_chat_session(&mut *conn, chat.id).await)?;
        }
        if chat.hidden {
            chat = one(qc::unhide_chat_session(&mut *conn, chat.id).await)?;
        }
        if chat.connector_ids.clone().unwrap_or_default() != t.connector_ids {
            chat = one(qc::set_chat_connectors(&mut *conn, chat.id, Some(&t.connector_ids)).await)?;
        }
        // If continuous context is enabled but the previous run ended
        // terminally (e.g. failed), detach it so the next turn starts cleanly
        // instead of conflicting on run.State != waiting.
        if !t.fresh_context_per_run
            && let Some(prev_id) = chat.current_run_id
            && let Some(prev) = q::lock_run(&mut *conn, prev_id).await.map_err(db)?
            && TERMINAL.contains(&prev.state.as_str())
        {
            chat =
                end_chat_segment(conn, chat, "Scheduled run resumed after ended segment.").await?;
        }
        let (chat, trigger_msg) = self
            .post_chat_message_with_rollover(
                conn,
                &self.chat_catalog(),
                chat,
                &msg_in,
                self.handoff_budget(),
                self.rollover_context_tokens,
            )
            .await?;
        qt::attach_scheduled_run(
            &mut *conn,
            &AttachScheduledRunParams {
                id: run.id,
                chat_id: Some(chat.id),
                workflow_run_id: None,
                trigger_message_id: Some(trigger_msg.id),
                fresh_context: t.fresh_context_per_run,
            },
        )
        .await
        .map_err(db)
    }

    async fn start_scheduled(&self, t: &ScheduledTask, run: &ScheduledTaskRun) {
        if t.kind == "custom_app" {
            self.run_custom_app_scheduled(t, run).await;
            return;
        }
        if let Err(e) = self.launch_scheduled(t, run).await {
            tracing::warn!(task = %t.id, err = %e, "scheduled task didn't start");
            // Go ignores a failure to record the failure.
            let _ = qt::finish_scheduled_run(
                &self.pool,
                &FinishScheduledRunParams {
                    id: run.id,
                    state: "failed".to_owned(),
                    summary: String::new(),
                    error: format!("It couldn't start: {e}"),
                    cost_micros: 0,
                },
            )
            .await;
        }
    }

    async fn run_custom_app_scheduled(&self, t: &ScheduledTask, run: &ScheduledTaskRun) {
        let finish = |state: &'static str, summary: String, msg: String| {
            self.finish_custom_app_run(run.id, state, summary, msg)
        };
        let app_id = match t.custom_app_id {
            Some(id) if !t.custom_app_tool.trim().is_empty() => id,
            _ => {
                finish(
                    "failed",
                    String::new(),
                    "Custom app or tool is not configured.".to_owned(),
                )
                .await;
                return;
            }
        };
        let apps = match self.custom_app_mcp.clone() {
            Some(a) => a,
            None => {
                finish(
                    "failed",
                    String::new(),
                    "Custom app unavailable: custom apps are not configured".to_owned(),
                )
                .await;
                return;
            }
        };
        let app = match apps
            .get_mcp_server_by_id(t.workspace_id, t.user_id, app_id)
            .await
        {
            Ok(a) => a,
            Err(e) => {
                finish(
                    "failed",
                    String::new(),
                    format!("Custom app unavailable: {e}"),
                )
                .await;
                return;
            }
        };
        if app.bundle_mcp_js.trim().is_empty() {
            finish(
                "failed",
                String::new(),
                format!(
                    "Custom app {} has no MCP server.",
                    vesper_harness::gocompat::go_quote(&app.slug)
                ),
            )
            .await;
            return;
        }
        let args = match &t.custom_app_args {
            Value::Object(m) => m.clone(),
            Value::Null => Map::new(),
            other => {
                finish(
                    "failed",
                    String::new(),
                    format!(
                        "Invalid tool arguments JSON: json: cannot unmarshal {} into Go value of type map[string]interface {{}}",
                        json_kind(other)
                    ),
                )
                .await;
                return;
            }
        };
        let mut timeout = MAX_SCHEDULED_CUSTOM_APP_TIMEOUT;
        if let Some(m) = t.max_minutes.filter(|m| *m > 0) {
            timeout = timeout.min(Duration::from_secs(m as u64 * 60));
        }
        let res =
            match tokio::time::timeout(timeout, apps.call_mcp_tool(&app, &t.custom_app_tool, args))
                .await
            {
                Ok(r) => r,
                Err(_) => Err(AppError::internal("context deadline exceeded")),
            };
        match res {
            Err(e) => {
                tracing::warn!(task = %t.id, app = %app.slug, tool = %t.custom_app_tool, err = %e, "scheduled custom app tool failed");
                finish("failed", String::new(), e.to_string()).await;
            }
            Ok(v) => finish("done", format_scheduled_tool_summary(&v), String::new()).await,
        }
    }

    /// Records a Custom App run's outcome. Go ignores a failure to record it
    /// (and uses a context that outlives the request).
    async fn finish_custom_app_run(
        &self,
        id: Uuid,
        state: &'static str,
        summary: String,
        error: String,
    ) {
        let _ = qt::finish_scheduled_run(
            &self.pool,
            &FinishScheduledRunParams {
                id,
                state: state.to_owned(),
                summary,
                error,
                cost_micros: 0,
            },
        )
        .await;
    }

    /// Starts a task outside its schedule, leaving the schedule alone.
    pub async fn run_scheduled_task_now(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
    ) -> Result<(), AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let t = qt::get_scheduled_task(&mut *tx, id, ws, user)
            .await
            .map_err(db)?
            .ok_or_else(AppError::not_found)?;
        if qt::has_active_scheduled_run(&mut *tx, id)
            .await
            .map_err(db)?
        {
            return Err(AppError::conflict("this task is already running"));
        }
        let run = qt::create_scheduled_run(&mut *tx, id, SCHEDULED_TRIGGER_MANUAL)
            .await
            .map_err(db)?
            .ok_or_else(AppError::not_found)?;
        tx.commit().await.map_err(db)?;
        self.start_scheduled(&t, &run).await;
        Ok(())
    }

    /// Starts every task that has come due. Each is claimed once and moved
    /// past now, so downtime costs one catch-up run however many times were
    /// missed. A task still running skips this turn instead of stacking.
    pub async fn run_due_scheduled(&self, cancel: &CancellationToken) -> Result<(), AppError> {
        while !cancel.is_cancelled() {
            let mut tx = self.pool.begin().await.map_err(db)?;
            let Some(t) = qt::next_due_scheduled_task(&mut *tx).await.map_err(db)? else {
                return Ok(());
            };
            let now = Utc::now();
            let late = t
                .next_run_at
                .is_some_and(|n| (now - n).to_std().is_ok_and(|d| d > SCHEDULED_LATE_AFTER));
            let sc = Schedule {
                frequency: t.frequency.clone(),
                weekdays: t.weekdays.clone(),
                month_day: t.month_day,
                at_time: t.at_time.clone(),
                timezone: t.timezone.clone(),
                cron: t.cron.clone(),
            };
            let mut run = None;
            match sc.next(now) {
                Err(_) => {
                    // Can't be scheduled any more (say, a removed time zone):
                    // stop trying.
                    qt::advance_scheduled_task(&mut *tx, t.id, None)
                        .await
                        .map_err(db)?;
                }
                Ok(next) => {
                    qt::advance_scheduled_task(&mut *tx, t.id, Some(next))
                        .await
                        .map_err(db)?;
                    if !qt::has_active_scheduled_run(&mut *tx, t.id)
                        .await
                        .map_err(db)?
                    {
                        let trigger = if late {
                            SCHEDULED_TRIGGER_CATCH_UP
                        } else {
                            SCHEDULED_TRIGGER_SCHEDULE
                        };
                        run = Some(
                            qt::create_scheduled_run(&mut *tx, t.id, trigger)
                                .await
                                .map_err(db)?
                                .ok_or_else(AppError::not_found)?,
                        );
                    }
                }
            }
            tx.commit().await.map_err(db)?;
            if let Some(run) = run {
                self.start_scheduled(&t, &run).await;
            }
        }
        Ok(())
    }

    /// Records runs that ended and stops any over their limits. Time spent
    /// waiting on the person's approval doesn't count against a run's
    /// minutes.
    pub async fn settle_scheduled(&self) -> Result<(), AppError> {
        let active = qt::active_scheduled_runs(&self.pool).await.map_err(db)?;
        for r in &active {
            if let Err(e) = self.settle_one_scheduled(r).await {
                tracing::warn!(run = %r.id, err = %e, "settle scheduled run");
            }
        }
        Ok(())
    }

    async fn finish_run(
        &self,
        r: &ActiveScheduledRunsRow,
        state: &str,
        summary: &str,
        msg: &str,
        cost: i64,
    ) -> Result<(), AppError> {
        qt::finish_scheduled_run(
            &self.pool,
            &FinishScheduledRunParams {
                id: r.id,
                state: state.to_owned(),
                summary: summary.to_owned(),
                error: msg.to_owned(),
                cost_micros: cost,
            },
        )
        .await
        .map_err(db)
    }

    async fn settle_one_scheduled(&self, r: &ActiveScheduledRunsRow) -> Result<(), AppError> {
        let elapsed = (Utc::now() - r.started_at).to_std().unwrap_or_default();
        if r.kind == "custom_app" {
            let mut timeout = MAX_SCHEDULED_CUSTOM_APP_TIMEOUT;
            if let Some(m) = r.max_minutes.filter(|m| *m > 0) {
                timeout = timeout.min(Duration::from_secs(m as u64 * 60));
            }
            let grace = (timeout + Duration::from_secs(60)).max(SCHEDULED_START_GRACE);
            if elapsed > grace {
                return self
                    .finish_run(r, "failed", "", "It stopped before finishing.", 0)
                    .await;
            }
            return Ok(());
        }
        let Some(chat_id) = r.chat_id else {
            if elapsed > SCHEDULED_START_GRACE {
                return self
                    .finish_run(r, "failed", "", "It never started.", 0)
                    .await;
            }
            return Ok(());
        };
        if let Some(wf_run_id) = r.workflow_run_id {
            let wf = qt::get_workflow_run_by_id(&self.pool, wf_run_id)
                .await
                .map_err(db)?
                .ok_or_else(|| AppError::internal(sqlx::Error::RowNotFound))?;
            return match wf.state.as_str() {
                "done" => {
                    self.finish_run(r, "done", "The workflow finished.", "", 0)
                        .await
                }
                "failed" | "stopped" => {
                    let msg = if wf.error.is_empty() {
                        "The workflow stopped."
                    } else {
                        wf.error.as_str()
                    };
                    self.finish_run(r, "failed", "", msg, 0).await
                }
                "waiting" => qt::set_scheduled_run_state(&self.pool, r.id, "waiting")
                    .await
                    .map_err(db),
                _ => qt::set_scheduled_run_state(&self.pool, r.id, "running")
                    .await
                    .map_err(db),
            };
        }
        let Some(chat) = qc::get_chat_session(&self.pool, chat_id, r.workspace_id)
            .await
            .map_err(db)?
        else {
            return self
                .finish_run(r, "failed", "", "Its conversation was deleted.", 0)
                .await;
        };
        let mut cost = 0;
        if let Some(run_id) = chat.current_run_id {
            let run = q::get_run(&self.pool, run_id, r.workspace_id)
                .await
                .map_err(db)?
                .ok_or_else(|| AppError::internal(sqlx::Error::RowNotFound))?;
            cost = run.cost_usd_micros;
        }
        // If this run is anchored to a trigger message and the assistant
        // already replied to it (even if the person immediately sent a
        // follow-up that set chat.State back to running), settle this
        // scheduled run cleanly against its own reply.
        if let Some(trigger_id) = r.trigger_message_id
            && let Some(reply) =
                qt::last_assistant_reply_after_message(&self.pool, chat.id, trigger_id)
                    .await
                    .map_err(db)?
        {
            let mut reply_cost = cost;
            if !r.fresh_context
                && let Some(u) = reply.usage.as_ref()
                && let Some(c) = u.get("cost_usd").and_then(Value::as_f64)
                && c > 0.0
            {
                reply_cost = (c * 1e6).round() as i64;
            }
            return self
                .finish_run(r, "done", &reply.body_md, "", reply_cost)
                .await;
        }
        match chat.state.as_str() {
            "failed" => {
                return self
                    .finish_run(
                        r,
                        "failed",
                        "",
                        "The reply failed. Open the conversation for details.",
                        cost,
                    )
                    .await;
            }
            "idle" => {
                if r.trigger_message_id.is_some() {
                    return self
                        .finish_run(r, "failed", "", "It ended without a result.", cost)
                        .await;
                }
                return match qt::last_assistant_body(&self.pool, chat.id)
                    .await
                    .map_err(db)?
                {
                    None => {
                        self.finish_run(r, "failed", "", "It ended without a result.", cost)
                            .await
                    }
                    Some(body) => self.finish_run(r, "done", &body, "", cost).await,
                };
            }
            _ => {}
        }
        let mut waiting = qconn::has_pending_connector_approval(&self.pool, chat.id)
            .await
            .map_err(db)?;
        if !waiting {
            waiting = qsec::has_pending_user_secret_approval(&self.pool, chat.id)
                .await
                .map_err(db)?;
        }
        if waiting {
            return qt::set_scheduled_run_state(&self.pool, r.id, "waiting")
                .await
                .map_err(db);
        }
        qt::set_scheduled_run_state(&self.pool, r.id, "running")
            .await
            .map_err(db)?;
        let limit = if r
            .max_minutes
            .is_some_and(|m| elapsed > Duration::from_secs(m.max(0) as u64 * 60))
        {
            "It reached its time limit and was stopped."
        } else if r.max_cost_micros.is_some_and(|m| cost > m) {
            "It reached its cost limit and was stopped."
        } else {
            ""
        };
        if limit.is_empty() {
            return Ok(());
        }
        self.cancel_chat(r.workspace_id, r.user_id, chat.id).await?;
        self.finish_run(r, "failed", "", limit, cost).await
    }
}

/// Completes the chat's current run, if any is still live, and detaches it so
/// the next message starts a fresh segment (Go `endChatSegment`; `chat.rs`
/// keeps its copy private). The caller holds the chat lock.
async fn end_chat_segment(
    conn: &mut PgConnection,
    chat: ChatSession,
    outcome: &str,
) -> Result<ChatSession, AppError> {
    let Some(run_id) = chat.current_run_id else {
        return Ok(chat);
    };
    let run = one(q::lock_run(&mut *conn, run_id).await)?;
    if !TERMINAL.contains(&run.state.as_str()) {
        one(q::set_run_state(&mut *conn, run.id, "completed", None, Some(outcome)).await)?;
        q::expire_run_approvals(&mut *conn, run.id)
            .await
            .map_err(db)?;
        event(
            conn,
            run.id,
            "lifecycle",
            serde_json::json!({"state": "chat_segment_ended", "reason": "project_changed", "harness": chat.harness}),
        )
        .await
        .map_err(db)?;
        recompute_agent_status(conn, run.agent_id)
            .await
            .map_err(db)?;
    }
    one(qc::set_chat_run_state(conn, chat.id, None, &chat.state).await)
}

fn json_kind(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// A Custom App tool's result as the run's summary: plain text as is, other
/// values as JSON, cut to [`MAX_SCHEDULED_TOOL_SUMMARY_RUNES`].
fn format_scheduled_tool_summary(res: &Value) -> String {
    let raw = match res {
        Value::Null => return "Completed.".to_owned(),
        Value::String(s) => s.trim().to_owned(),
        other => serde_json::to_string(other)
            .map(|s| go_html_escape(&s))
            .unwrap_or_default(),
    };
    if raw.is_empty() {
        return "Completed.".to_owned();
    }
    if raw.chars().count() > MAX_SCHEDULED_TOOL_SUMMARY_RUNES {
        let mut out: String = raw
            .chars()
            .take(MAX_SCHEDULED_TOOL_SUMMARY_RUNES - 1)
            .collect();
        out.push('…');
        return out;
    }
    raw
}

#[cfg(test)]
#[path = "scheduled_tests.rs"]
mod tests;
