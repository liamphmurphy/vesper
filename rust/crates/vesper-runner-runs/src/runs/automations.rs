//! Event-driven triggers that
//! start a published workflow when something happens (a recording finishes, a
//! calendar event nears, a webhook arrives), with filters, deduplication,
//! cooldowns, hourly limits and a causation-depth loop guard.
//!
//! Workflows are reached through [`WorkflowLauncher`]: the ported workflow
//! engine ([`PortedWorkflows`]) unless
//! [`Service::workflow_launcher`](super::Service) overrides it (tests do).
//! The templates' graphs are kept as JSON in the shape `WorkflowGraph`
//! stores.
//!
//! Causation is carried by a task-local
//! scoped by [`with_automation_causation`].

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use futures_util::future::BoxFuture;
use rand::Rng as _;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::gocompat::go_quote;

use super::chat::ChatInput;
use super::{Service, truncate};
use crate::store::automations::{
    self as qa, CreateAutomationEventParams, CreateWorkflowTriggerParams, GetWorkflowTriggerRow,
    UpdateWorkflowTriggerParams,
};
use crate::store::chat_spaces as qs;
use crate::store::models::{CalendarEvent, Workflow, WorkflowRun, WorkflowTrigger};
use crate::store::workflows::{self as qw, CreateTriggeredWorkflowRunParams};

pub const TRIGGER_RECORDING_FINISHED: &str = "recording_finished";
pub const TRIGGER_CALENDAR_UPCOMING: &str = "calendar_upcoming";
pub const TRIGGER_CALENDAR_ENDED: &str = "calendar_ended";
pub const TRIGGER_MAIL_MATCHED: &str = "mail_matched";
pub const TRIGGER_PR_EVENT: &str = "pr_event";
pub const TRIGGER_KNOWLEDGE_UPDATED: &str = "knowledge_updated";
pub const TRIGGER_WEBHOOK: &str = "webhook";

/// Stops recursive A->B->A automation loops.
pub const MAX_AUTOMATION_CAUSATION_DEPTH: i32 = 3;

/// Bounds a triggered run's input.
const WORKFLOW_INPUT_RUNES: usize = 20000;

/// Every event-driven trigger kind persisted in `workflow_triggers`.
pub const AUTOMATION_TRIGGER_KINDS: [&str; 7] = [
    TRIGGER_RECORDING_FINISHED,
    TRIGGER_CALENDAR_UPCOMING,
    TRIGGER_CALENDAR_ENDED,
    TRIGGER_MAIL_MATCHED,
    TRIGGER_PR_EVENT,
    TRIGGER_KNOWLEDGE_UPDATED,
    TRIGGER_WEBHOOK,
];

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

/// The operations of the workflow engine and workflow service that
/// automations and scheduled tasks call (`advance`, `CreateWorkflow`,
/// `SaveWorkflow` with a graph, `PublishWorkflow`, `StartWorkflow`).
pub trait WorkflowLauncher: Send + Sync {
    /// Takes a run's next steps.
    fn advance(&self, chat_id: Uuid, run_id: Uuid) -> BoxFuture<'_, Result<(), AppError>>;

    /// Creates a workflow.
    fn create_workflow<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        name: &'a str,
        description: &'a str,
    ) -> BoxFuture<'a, Result<Workflow, AppError>>;

    /// Saves a workflow with only its graph set; `graph` is the
    /// `WorkflowGraph` JSON.
    fn save_workflow_graph<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        graph: &'a Value,
    ) -> BoxFuture<'a, Result<Workflow, AppError>>;

    /// Publishes a workflow.
    fn publish_workflow(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
    ) -> BoxFuture<'_, Result<Workflow, AppError>>;

    /// Starts a workflow with a workflow ID and input.
    fn start_workflow<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        chat_id: Uuid,
        workflow_id: Uuid,
        input: &'a str,
    ) -> BoxFuture<'a, Result<WorkflowRun, AppError>>;
}

/// The ported workflow engine and service behind [`WorkflowLauncher`].
#[derive(Clone, Debug)]
pub struct PortedWorkflows(pub Service);

impl WorkflowLauncher for PortedWorkflows {
    fn advance(&self, chat_id: Uuid, run_id: Uuid) -> BoxFuture<'_, Result<(), AppError>> {
        Box::pin(async move { self.0.workflows().advance(chat_id, run_id).await })
    }

    fn create_workflow<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        name: &'a str,
        description: &'a str,
    ) -> BoxFuture<'a, Result<Workflow, AppError>> {
        Box::pin(self.0.create_workflow(ws, user, name, description))
    }

    fn save_workflow_graph<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        graph: &'a Value,
    ) -> BoxFuture<'a, Result<Workflow, AppError>> {
        Box::pin(async move {
            let graph = super::workflow_graph::parse_workflow_graph(graph)?;
            self.0
                .save_workflow(
                    ws,
                    user,
                    id,
                    super::workflow::WorkflowEdit {
                        graph: Some(graph),
                        ..Default::default()
                    },
                )
                .await
        })
    }

    fn publish_workflow(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
    ) -> BoxFuture<'_, Result<Workflow, AppError>> {
        Box::pin(self.0.publish_workflow(ws, user, id))
    }

    fn start_workflow<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        chat_id: Uuid,
        workflow_id: Uuid,
        input: &'a str,
    ) -> BoxFuture<'a, Result<WorkflowRun, AppError>> {
        Box::pin(self.0.start_workflow(
            ws,
            user,
            chat_id,
            super::workflow::WorkflowStart {
                workflow_id,
                input: input.to_owned(),
                message_id: None,
            },
        ))
    }
}

impl Service {
    /// The workflow engine automations and scheduled tasks use: the
    /// override in [`Service::workflow_launcher`], else [`PortedWorkflows`].
    pub(super) fn launcher(&self) -> Arc<dyn WorkflowLauncher> {
        self.workflow_launcher
            .clone()
            .unwrap_or_else(|| Arc::new(PortedWorkflows(self.clone())))
    }
}

/// The API representation of one event-driven trigger.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkflowTriggerView {
    pub id: Uuid,
    pub workflow_id: Uuid,
    pub workflow_name: String,
    pub workflow_published_version: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_id: Option<Uuid>,
    pub name: String,
    pub kind: String,
    pub filter: BTreeMap<String, String>,
    pub enabled: bool,
    pub cooldown_seconds: i32,
    pub max_runs_per_hour: i32,
    pub has_webhook_secret: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub webhook_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_fired_at: Option<DateTime<Utc>>,
    pub run_count: i32,
    pub last_error: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// One entry in the automation firing / dry-run log.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationEventView {
    pub id: Uuid,
    pub trigger_id: Uuid,
    pub trigger_name: String,
    pub workflow_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_run_id: Option<Uuid>,
    pub event_kind: String,
    pub dedup_key: String,
    pub causation_depth: i32,
    pub status: String,
    pub detail: String,
    pub payload: Value,
    pub created_at: DateTime<Utc>,
}

/// Creates one event-driven trigger attached to a workflow.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TriggerCreateInput {
    pub workflow_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_id: Option<Uuid>,
    pub name: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cooldown_seconds: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_runs_per_hour: Option<i32>,
}

/// Updates an existing trigger's settings.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TriggerUpdateInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub clear_space: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cooldown_seconds: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_runs_per_hour: Option<i32>,
}

/// A typed event emitted by a Vesper vertical or webhook.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AutomationEventInput {
    pub workspace_id: Uuid,
    /// Optional: restrict to one user's triggers.
    pub user_id: Option<Uuid>,
    pub kind: String,
    pub dedup_key: String,
    pub causation_depth: i32,
    pub origin_run_id: Option<Uuid>,
    pub untrusted: bool,
    pub summary: String,
    /// `None` is stored as JSON `null`.
    pub payload: Option<Map<String, Value>>,
}

/// Causation depth, origin workflow run, and untrusted taint across action
/// execution so downstream events never reset them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AutomationCausation {
    pub depth: i32,
    /// [`Uuid::nil`] when there is none.
    pub origin_run_id: Uuid,
    pub untrusted: bool,
}

tokio::task_local! {
    static CAUSATION: AutomationCausation;
}

/// Runs `fut` with automation causation metadata attached, monotonically preserving any higher
/// depth or untrusted taint already in scope.
pub async fn with_automation_causation<F: Future>(mut c: AutomationCausation, fut: F) -> F::Output {
    if let Some(prev) = automation_causation_from_context() {
        if prev.depth > c.depth {
            c.depth = prev.depth;
        }
        if prev.untrusted {
            c.untrusted = true;
        }
        if c.origin_run_id.is_nil() {
            c.origin_run_id = prev.origin_run_id;
        }
    }
    CAUSATION.scope(c, fut).await
}

/// Any causation metadata in scope.
pub fn automation_causation_from_context() -> Option<AutomationCausation> {
    CAUSATION.try_with(|c| *c).ok()
}

/// The causation a workflow run's own events carry.
pub fn automation_causation_for_run(run: &WorkflowRun) -> AutomationCausation {
    AutomationCausation {
        depth: run.causation_depth.max(1),
        origin_run_id: run.id,
        untrusted: run.untrusted_input,
    }
}

/// The outcome of a dry-run or live trigger test.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TestTriggerResult {
    pub matched: bool,
    pub dry_run: bool,
    pub status: String,
    pub reason: String,
    pub formatted_input: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_run_id: Option<Uuid>,
}

/// A 1-click installable flagship cross-app automation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutomationTemplate {
    pub slug: String,
    pub name: String,
    pub tagline: String,
    pub description: String,
    pub trigger_kind: String,
    pub trigger_filter: BTreeMap<String, String>,
    pub category: String,
    /// The `WorkflowGraph` JSON (nodes and edges).
    pub graph: Value,
}

/// The columns of a trigger the dispatcher reads.
#[derive(Debug, Clone)]
struct TriggerMeta {
    id: Uuid,
    workspace_id: Uuid,
    user_id: Uuid,
    workflow_id: Uuid,
    space_id: Option<Uuid>,
    name: String,
    kind: String,
    filter_json: Value,
    cooldown_seconds: i32,
    max_runs_per_hour: i32,
    last_fired_at: Option<DateTime<Utc>>,
}

impl From<&GetWorkflowTriggerRow> for TriggerMeta {
    fn from(t: &GetWorkflowTriggerRow) -> Self {
        TriggerMeta {
            id: t.id,
            workspace_id: t.workspace_id,
            user_id: t.user_id,
            workflow_id: t.workflow_id,
            space_id: t.space_id,
            name: t.name.clone(),
            kind: t.kind.clone(),
            filter_json: t.filter_json.clone(),
            cooldown_seconds: t.cooldown_seconds,
            max_runs_per_hour: t.max_runs_per_hour,
            last_fired_at: t.last_fired_at,
        }
    }
}

fn valid_trigger_name(name: &str) -> bool {
    !name.is_empty() && name.chars().count() <= 120
}

impl Service {
    /// All event triggers owned by `user` in `ws`.
    pub async fn list_triggers(
        &self,
        ws: Uuid,
        user: Uuid,
    ) -> Result<Vec<WorkflowTriggerView>, AppError> {
        let rows = qa::list_workflow_triggers(&self.pool, ws, user)
            .await
            .map_err(db)?;
        Ok(rows.iter().map(trigger_view_from_row).collect())
    }

    /// One trigger owned by `user` in `ws`.
    pub async fn get_trigger(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
    ) -> Result<WorkflowTriggerView, AppError> {
        let r = qa::get_workflow_trigger(&self.pool, id, ws, user)
            .await
            .map_err(db)?
            .ok_or_else(AppError::not_found)?;
        Ok(trigger_view_from_row(&r))
    }

    /// Attaches an event trigger to a workflow. For webhook triggers, a
    /// one-time plaintext secret is returned alongside the created trigger
    /// (empty otherwise).
    pub async fn create_trigger(
        &self,
        ws: Uuid,
        user: Uuid,
        input: TriggerCreateInput,
    ) -> Result<(WorkflowTriggerView, String), AppError> {
        let name = input.name.trim().to_owned();
        if !valid_trigger_name(&name) {
            return Err(AppError::invalid(
                "name",
                "give the trigger a name of up to 120 characters",
            ));
        }
        let kind = input.kind.trim().to_owned();
        if !AUTOMATION_TRIGGER_KINDS.contains(&kind.as_str()) {
            return Err(AppError::invalid(
                "kind",
                format!("unsupported trigger kind {}", go_quote(&kind)),
            ));
        }
        let wf = qw::get_workflow(&self.pool, input.workflow_id, ws, user)
            .await
            .map_err(db)?
            .ok_or_else(|| AppError::invalid("workflow_id", "workflow not found"))?;
        if let Some(space_id) = input.space_id
            && qs::get_chat_space(&self.pool, space_id, ws, user)
                .await
                .map_err(db)?
                .is_none()
        {
            return Err(AppError::invalid("space_id", "space not found"));
        }
        let enabled = input.enabled.unwrap_or(true);
        let mut cooldown = 60;
        if let Some(c) = input.cooldown_seconds {
            if !(0..=86400).contains(&c) {
                return Err(AppError::invalid(
                    "cooldown_seconds",
                    "must be between 0 and 86400",
                ));
            }
            cooldown = c;
        }
        let mut max_per_hour = 20;
        if let Some(m) = input.max_runs_per_hour {
            if !(1..=500).contains(&m) {
                return Err(AppError::invalid(
                    "max_runs_per_hour",
                    "must be between 1 and 500",
                ));
            }
            max_per_hour = m;
        }
        let filter_json = filter_to_json(&clean_string_map(input.filter.as_ref()));
        let (mut plain_secret, mut secret_hash) = (String::new(), String::new());
        if kind == TRIGGER_WEBHOOK {
            (plain_secret, secret_hash) = mint_webhook_secret();
        }
        let row = qa::create_workflow_trigger(
            &self.pool,
            &CreateWorkflowTriggerParams {
                workspace_id: ws,
                user_id: user,
                workflow_id: wf.id,
                space_id: input.space_id,
                name,
                kind,
                filter_json,
                enabled,
                cooldown_seconds: cooldown,
                max_runs_per_hour: max_per_hour,
                webhook_secret_hash: secret_hash,
            },
        )
        .await
        .map_err(db)?
        .ok_or_else(AppError::not_found)?;
        Ok((
            trigger_view_from_base(&row, &wf.name, wf.published_version),
            plain_secret,
        ))
    }

    /// Modifies an existing trigger's metadata, filters, or limits.
    pub async fn update_trigger(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        input: TriggerUpdateInput,
    ) -> Result<WorkflowTriggerView, AppError> {
        let cur = qa::get_workflow_trigger(&self.pool, id, ws, user)
            .await
            .map_err(db)?
            .ok_or_else(AppError::not_found)?;
        let mut name = cur.name.clone();
        if let Some(n) = &input.name {
            name = n.trim().to_owned();
            if !valid_trigger_name(&name) {
                return Err(AppError::invalid(
                    "name",
                    "give the trigger a name of up to 120 characters",
                ));
            }
        }
        let mut space_id = cur.space_id;
        if input.clear_space {
            space_id = None;
        } else if input.space_id.is_some() {
            space_id = input.space_id;
        }
        let mut filter_json = cur.filter_json.clone();
        if let Some(f) = &input.filter {
            filter_json = filter_to_json(&clean_string_map(Some(f)));
        }
        let enabled = input.enabled.unwrap_or(cur.enabled);
        let mut cooldown = cur.cooldown_seconds;
        if let Some(c) = input.cooldown_seconds {
            if !(0..=86400).contains(&c) {
                return Err(AppError::invalid(
                    "cooldown_seconds",
                    "must be between 0 and 86400",
                ));
            }
            cooldown = c;
        }
        let mut max_per_hour = cur.max_runs_per_hour;
        if let Some(m) = input.max_runs_per_hour {
            if !(1..=500).contains(&m) {
                return Err(AppError::invalid(
                    "max_runs_per_hour",
                    "must be between 1 and 500",
                ));
            }
            max_per_hour = m;
        }
        let updated = qa::update_workflow_trigger(
            &self.pool,
            &UpdateWorkflowTriggerParams {
                id,
                workspace_id: ws,
                user_id: user,
                name,
                space_id,
                filter_json,
                enabled,
                cooldown_seconds: cooldown,
                max_runs_per_hour: max_per_hour,
            },
        )
        .await
        .map_err(db)?
        .ok_or_else(AppError::not_found)?;
        Ok(trigger_view_from_base(
            &updated,
            &cur.workflow_name,
            cur.workflow_published_version,
        ))
    }

    /// Issues a new webhook secret for a webhook trigger.
    pub async fn rotate_trigger_secret(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
    ) -> Result<(WorkflowTriggerView, String), AppError> {
        let cur = qa::get_workflow_trigger(&self.pool, id, ws, user)
            .await
            .map_err(db)?
            .ok_or_else(AppError::not_found)?;
        if cur.kind != TRIGGER_WEBHOOK {
            return Err(AppError::conflict(
                "only webhook triggers have a webhook secret",
            ));
        }
        let (plain, hash) = mint_webhook_secret();
        let updated = qa::rotate_workflow_trigger_webhook_secret(&self.pool, id, ws, user, &hash)
            .await
            .map_err(db)?
            .ok_or_else(AppError::not_found)?;
        Ok((
            trigger_view_from_base(&updated, &cur.workflow_name, cur.workflow_published_version),
            plain,
        ))
    }

    /// Removes an event trigger.
    pub async fn delete_trigger(&self, ws: Uuid, user: Uuid, id: Uuid) -> Result<(), AppError> {
        let n = qa::delete_workflow_trigger(&self.pool, id, ws, user)
            .await
            .map_err(db)?;
        if n == 0 {
            return Err(AppError::not_found());
        }
        Ok(())
    }

    /// Recent automation event firing and dry-run logs.
    pub async fn list_automation_events(
        &self,
        ws: Uuid,
        user: Uuid,
        trigger_id: Option<Uuid>,
        mut limit: i32,
    ) -> Result<Vec<AutomationEventView>, AppError> {
        if limit <= 0 || limit > 200 {
            limit = 50;
        }
        let rows = qa::list_automation_events(&self.pool, ws, user, limit, trigger_id)
            .await
            .map_err(db)?;
        Ok(rows
            .into_iter()
            .map(|r| AutomationEventView {
                id: r.id,
                trigger_id: r.trigger_id,
                trigger_name: r.trigger_name,
                workflow_name: r.workflow_name,
                workflow_run_id: r.workflow_run_id,
                event_kind: r.event_kind,
                dedup_key: r.dedup_key,
                causation_depth: r.causation_depth,
                status: r.status,
                detail: r.detail,
                payload: r.payload_json,
                created_at: r.created_at,
            })
            .collect())
    }

    /// Dispatches a typed event to every matching enabled trigger in its
    /// workspace and returns how many fired.
    pub async fn emit_event(&self, ev: AutomationEventInput) -> Result<usize, AppError> {
        self.emit_event_at(ev, Utc::now()).await
    }

    pub(super) async fn emit_event_at(
        &self,
        ev: AutomationEventInput,
        at: DateTime<Utc>,
    ) -> Result<usize, AppError> {
        let triggers = qa::list_enabled_triggers_by_kind(&self.pool, ev.workspace_id, &ev.kind)
            .await
            .map_err(db)?;
        let mut fired = 0;
        for t in &triggers {
            if ev.user_id.is_some_and(|u| t.user_id != u) {
                continue;
            }
            match self
                .dispatch_trigger(&TriggerMeta::from(t), ev.clone(), false)
                .await
            {
                Err(e) => {
                    // A failure to record the error is ignored.
                    let _ = qa::record_workflow_trigger_error(
                        &self.pool,
                        t.id,
                        &truncate(&e.to_string(), 500),
                    )
                    .await;
                }
                Ok(res) if res.status == "fired" => fired += 1,
                Ok(_) => {}
            }
        }
        // Standing goals (Wisps) listen to the same events through their own
        // wake sources; a failure there never fails the workflow triggers.
        if let Err(e) = self.wake_goals_for_event_at(&ev, at).await {
            tracing::warn!(kind = %ev.kind, error = %e, "waking standing goals failed");
        }
        Ok(fired)
    }

    /// Verifies the constant-time webhook secret and fires the target trigger.
    pub async fn trigger_by_webhook(
        &self,
        trigger_id: Uuid,
        provided_secret: &str,
        dedup_key: &str,
        payload: Option<Map<String, Value>>,
    ) -> Result<TestTriggerResult, AppError> {
        // Unknown, disabled and non-webhook triggers look exactly like a wrong
        // secret, and a dummy comparison keeps the timing alike.
        let denied = || AppError::invalid("secret", "invalid webhook secret");
        let found = qa::get_workflow_trigger_by_id(&self.pool, trigger_id)
            .await
            .map_err(db)?;
        let Some(t) = found else {
            let _ = verify_webhook_secret(provided_secret, DUMMY_WEBHOOK_HASH);
            return Err(denied());
        };
        let secret_ok = verify_webhook_secret(provided_secret, &t.webhook_secret_hash);
        if t.kind != TRIGGER_WEBHOOK || !t.enabled || !secret_ok {
            return Err(denied());
        }
        let ev = AutomationEventInput {
            workspace_id: t.workspace_id,
            user_id: Some(t.user_id),
            kind: TRIGGER_WEBHOOK.to_owned(),
            dedup_key: dedup_key.trim().to_owned(),
            untrusted: true,
            summary: format!("Webhook received for {}", t.name),
            payload: Some(payload.unwrap_or_default()),
            ..AutomationEventInput::default()
        };
        self.dispatch_trigger(&TriggerMeta::from(&t), ev, false)
            .await
    }

    /// Evaluates a trigger against a sample payload in dry-run or live mode.
    pub async fn test_trigger(
        &self,
        ws: Uuid,
        user: Uuid,
        trigger_id: Uuid,
        sample_payload: Option<Map<String, Value>>,
        dry_run: bool,
    ) -> Result<TestTriggerResult, AppError> {
        let t = qa::get_workflow_trigger(&self.pool, trigger_id, ws, user)
            .await
            .map_err(db)?
            .ok_or_else(AppError::not_found)?;
        let payload = sample_payload.unwrap_or_else(|| default_sample_payload_for_trigger(&t.kind));
        let ev = AutomationEventInput {
            workspace_id: ws,
            user_id: Some(user),
            kind: t.kind.clone(),
            untrusted: t.kind == TRIGGER_MAIL_MATCHED || t.kind == TRIGGER_WEBHOOK,
            summary: format!("Test event for {} ({})", t.name, t.kind),
            payload: Some(payload),
            ..AutomationEventInput::default()
        };
        self.dispatch_trigger(&TriggerMeta::from(&t), ev, dry_run)
            .await
    }

    /// Records an event-log row. The insert's error is discarded and
    /// the zero row's id is reported, so a failure yields the nil UUID.
    async fn log_automation_event(
        &self,
        t: &TriggerMeta,
        ev: &AutomationEventInput,
        payload: &Value,
        status: &str,
        detail: String,
    ) -> Uuid {
        qa::create_automation_event(
            &self.pool,
            &CreateAutomationEventParams {
                workspace_id: t.workspace_id,
                user_id: t.user_id,
                trigger_id: t.id,
                workflow_run_id: None,
                event_kind: ev.kind.clone(),
                dedup_key: ev.dedup_key.clone(),
                causation_depth: ev.causation_depth,
                origin_run_id: ev.origin_run_id,
                status: status.to_owned(),
                detail,
                payload_json: payload.clone(),
            },
        )
        .await
        .ok()
        .flatten()
        .map_or(Uuid::nil(), |e| e.id)
    }

    async fn dispatch_trigger(
        &self,
        t: &TriggerMeta,
        mut ev: AutomationEventInput,
        dry_run: bool,
    ) -> Result<TestTriggerResult, AppError> {
        // Inherit causation depth, origin run, and untrusted taint from the
        // scope so downstream events emitted during action/output execution
        // never reset them.
        if let Some(caus) = automation_causation_from_context() {
            if ev.causation_depth < caus.depth {
                ev.causation_depth = caus.depth;
            }
            if caus.untrusted {
                ev.untrusted = true;
            }
            if ev.origin_run_id.is_none() && !caus.origin_run_id.is_nil() {
                ev.origin_run_id = Some(caus.origin_run_id);
            }
        }

        let payload = ev
            .payload
            .as_ref()
            .map_or(Value::Null, |m| Value::Object(m.clone()));
        let formatted_input = format_trigger_workflow_input(&t.name, &ev);
        let result =
            |matched: bool, dry: bool, status: &str, reason: String, event_id: Option<Uuid>| {
                TestTriggerResult {
                    matched,
                    dry_run: dry,
                    status: status.to_owned(),
                    reason,
                    formatted_input: formatted_input.clone(),
                    event_id,
                    workflow_run_id: None,
                }
            };

        // 1. Causation loop guard.
        if ev.causation_depth >= MAX_AUTOMATION_CAUSATION_DEPTH {
            let id = self
                .log_automation_event(
                    t,
                    &ev,
                    &payload,
                    "loop_blocked",
                    format!(
                        "Blocked at causation depth {} (max {MAX_AUTOMATION_CAUSATION_DEPTH})",
                        ev.causation_depth
                    ),
                )
                .await;
            return Ok(result(
                false,
                dry_run,
                "loop_blocked",
                "Causation depth limit reached".to_owned(),
                Some(id),
            ));
        }

        // 2. Filter matching.
        let filter = parse_filter_map(&t.filter_json);
        let (matched, reason) = matches_trigger_filter(&t.kind, &filter, ev.payload.as_ref());
        if !matched {
            if dry_run {
                let id = self
                    .log_automation_event(t, &ev, &payload, "filtered", reason.clone())
                    .await;
                return Ok(result(false, true, "filtered", reason, Some(id)));
            }
            return Ok(result(false, false, "filtered", reason, None));
        }

        if dry_run {
            let id = self
                .log_automation_event(
                    t,
                    &ev,
                    &payload,
                    "dry_run",
                    "Filter matched; workflow would start".to_owned(),
                )
                .await;
            return Ok(result(
                true,
                true,
                "dry_run",
                "Filter matched — ready to fire".to_owned(),
                Some(id),
            ));
        }

        // 3. Deduplication check (a failed check lets the event through).
        if !ev.dedup_key.is_empty()
            && let Ok(true) = qa::has_fired_dedup_event(&self.pool, t.id, &ev.dedup_key).await
        {
            let id = self
                .log_automation_event(
                    t,
                    &ev,
                    &payload,
                    "deduped",
                    "Duplicate event already fired".to_owned(),
                )
                .await;
            return Ok(result(
                true,
                false,
                "deduped",
                "Duplicate event suppressed".to_owned(),
                Some(id),
            ));
        }

        // 4. Cooldown & hourly rate-limit check.
        let now = Utc::now();
        if t.cooldown_seconds > 0
            && let Some(last) = t.last_fired_at
            && now - last < chrono::Duration::seconds(i64::from(t.cooldown_seconds))
        {
            let detail = format!("Within {}s cooldown window", t.cooldown_seconds);
            let id = self
                .log_automation_event(t, &ev, &payload, "rate_limited", detail.clone())
                .await;
            return Ok(result(true, false, "rate_limited", detail, Some(id)));
        }
        if t.max_runs_per_hour > 0
            && let Ok(count) =
                qa::count_trigger_fires_since(&self.pool, t.id, now - chrono::Duration::hours(1))
                    .await
            && count >= t.max_runs_per_hour
        {
            let detail = format!(
                "Hourly rate limit reached ({count}/{})",
                t.max_runs_per_hour
            );
            let id = self
                .log_automation_event(t, &ev, &payload, "rate_limited", detail.clone())
                .await;
            return Ok(result(true, false, "rate_limited", detail, Some(id)));
        }

        // 5. Launch hidden chat & start triggered workflow run.
        let wf = qw::get_workflow(&self.pool, t.workflow_id, t.workspace_id, t.user_id)
            .await
            .map_err(db)?
            .ok_or_else(AppError::not_found)?;
        let Some(published) = wf.published.clone() else {
            return Err(AppError::conflict(format!(
                "publish workflow {} before triggering it",
                go_quote(&wf.name)
            )));
        };
        let launcher = self.launcher();
        let chat = self
            .start_chat(
                t.workspace_id,
                t.user_id,
                ChatInput {
                    space_id: t.space_id,
                    title: truncate(&t.name, 120),
                    hidden: true,
                    ..ChatInput::default()
                },
            )
            .await?;
        let untrusted = ev.untrusted || t.kind == TRIGGER_MAIL_MATCHED || t.kind == TRIGGER_WEBHOOK;
        let wf_run = qw::create_triggered_workflow_run(
            &self.pool,
            &CreateTriggeredWorkflowRunParams {
                workspace_id: t.workspace_id,
                user_id: t.user_id,
                chat_id: chat.id,
                workflow_id: Some(wf.id),
                message_id: None,
                name: wf.name.clone(),
                version: wf.published_version,
                graph: published,
                input: truncate(&formatted_input, WORKFLOW_INPUT_RUNES),
                trigger_id: Some(t.id),
                origin_workflow_run_id: ev.origin_run_id,
                causation_depth: ev.causation_depth + 1,
                untrusted_input: untrusted,
            },
        )
        .await
        .map_err(db)?
        .ok_or_else(AppError::not_found)?;

        let fired = qa::create_automation_event(
            &self.pool,
            &CreateAutomationEventParams {
                workspace_id: t.workspace_id,
                user_id: t.user_id,
                trigger_id: t.id,
                workflow_run_id: Some(wf_run.id),
                event_kind: ev.kind.clone(),
                dedup_key: ev.dedup_key.clone(),
                causation_depth: ev.causation_depth,
                origin_run_id: ev.origin_run_id,
                status: "fired".to_owned(),
                detail: format!("Started workflow run {}", wf_run.id),
                payload_json: payload,
            },
        )
        .await;
        let ae = match fired {
            Ok(Some(ae)) => ae,
            Ok(None) => return Err(AppError::not_found()),
            Err(e) => {
                // Unique dedup index race: another worker already fired this
                // dedup key.
                if e.to_string().contains("automation_events_dedup_fired_uidx") {
                    return Ok(result(
                        true,
                        false,
                        "deduped",
                        "Duplicate event suppressed".to_owned(),
                        None,
                    ));
                }
                return Err(db(e));
            }
        };
        // A failure to record the firing is ignored.
        let _ = qa::record_workflow_trigger_fired(&self.pool, t.id).await;

        if let Err(e) = launcher.advance(wf_run.chat_id, wf_run.id).await {
            tracing::warn!(workflow_run = %wf_run.id, err = %e, "advance triggered workflow run failed");
        }
        Ok(TestTriggerResult {
            workflow_run_id: Some(wf_run.id),
            ..result(
                true,
                false,
                "fired",
                "Started workflow run".to_owned(),
                Some(ae.id),
            )
        })
    }

    /// Periodically polls time-based event triggers (`calendar_upcoming`,
    /// `calendar_ended`) until `cancel` fires.
    pub async fn run_automation_poller(&self, cancel: CancellationToken) {
        tokio::select! {
            () = cancel.cancelled() => return,
            () = tokio::time::sleep(Duration::from_secs(8)) => {}
        }
        let mut ticker = tokio::time::interval(Duration::from_secs(30));
        loop {
            // The first tick completes immediately: poll once on entry.
            tokio::select! {
                () = cancel.cancelled() => return,
                _ = ticker.tick() => {}
            }
            if let Err(e) = self.poll_calendar_triggers(Utc::now()).await
                && !cancel.is_cancelled()
            {
                tracing::debug!(err = %e, "calendar automation poll error");
            }
        }
    }

    /// Checks `calendar_upcoming` and `calendar_ended` triggers against
    /// `calendar_events` and returns how many fired.
    pub async fn poll_calendar_triggers(&self, now: DateTime<Utc>) -> Result<usize, AppError> {
        let mut fired = 0;

        // 1. calendar_upcoming triggers (default lead_minutes = 10).
        let upcoming = qa::list_all_enabled_triggers_by_kind(&self.pool, TRIGGER_CALENDAR_UPCOMING)
            .await
            .map_err(db)?;
        for t in &upcoming {
            let filter = parse_filter_map(&t.filter_json);
            let mut lead_min = 10;
            if let Some(raw) = filter.get("lead_minutes").map(|s| s.trim())
                && !raw.is_empty()
                && let Ok(n) = raw.parse::<i64>()
                && (1..=1440).contains(&n)
            {
                lead_min = n;
            }
            let Ok(events) = qa::list_upcoming_calendar_events_for_triggers(
                &self.pool,
                t.workspace_id,
                t.user_id,
                now,
                now + chrono::Duration::minutes(lead_min),
            )
            .await
            else {
                continue;
            };
            let meta = TriggerMeta::from(t);
            for ev in &events {
                let dedup = format!("cal_up:{}:{}", ev.id, ev.start_at.timestamp());
                let res = self
                    .dispatch_trigger(
                        &meta,
                        AutomationEventInput {
                            workspace_id: t.workspace_id,
                            user_id: Some(t.user_id),
                            kind: TRIGGER_CALENDAR_UPCOMING.to_owned(),
                            dedup_key: dedup,
                            summary: format!("Upcoming meeting in <={lead_min}m: {}", ev.title),
                            payload: Some(calendar_event_payload(ev, lead_min)),
                            ..AutomationEventInput::default()
                        },
                        false,
                    )
                    .await;
                if matches!(res, Ok(r) if r.status == "fired") {
                    fired += 1;
                }
            }
        }

        // 2. calendar_ended triggers (ended within the last 15 minutes).
        let ended = qa::list_all_enabled_triggers_by_kind(&self.pool, TRIGGER_CALENDAR_ENDED)
            .await
            .map_err(db)?;
        for t in &ended {
            let Ok(events) = qa::list_recently_ended_calendar_events_for_triggers(
                &self.pool,
                t.workspace_id,
                t.user_id,
                now - chrono::Duration::minutes(15),
                now,
            )
            .await
            else {
                continue;
            };
            let meta = TriggerMeta::from(t);
            for ev in &events {
                let dedup = format!("cal_end:{}:{}", ev.id, ev.end_at.timestamp());
                let res = self
                    .dispatch_trigger(
                        &meta,
                        AutomationEventInput {
                            workspace_id: t.workspace_id,
                            user_id: Some(t.user_id),
                            kind: TRIGGER_CALENDAR_ENDED.to_owned(),
                            dedup_key: dedup,
                            summary: format!("Meeting ended: {}", ev.title),
                            payload: Some(calendar_event_payload(ev, 0)),
                            ..AutomationEventInput::default()
                        },
                        false,
                    )
                    .await;
                if matches!(res, Ok(r) if r.status == "fired") {
                    fired += 1;
                }
            }
        }
        Ok(fired)
    }

    /// Creates, saves, publishes, and wires a 1-click flagship template and
    /// its trigger.
    pub async fn install_automation_template(
        &self,
        ws: Uuid,
        user: Uuid,
        slug: &str,
        space_id: Option<Uuid>,
    ) -> Result<(Workflow, WorkflowTriggerView), AppError> {
        let slug = slug.trim();
        let tpl = automation_templates()
            .into_iter()
            .find(|t| t.slug == slug)
            .ok_or_else(AppError::not_found)?;
        let launcher = self.launcher();
        let wf = launcher
            .create_workflow(ws, user, &tpl.name, &tpl.description)
            .await?;
        let wf = launcher
            .save_workflow_graph(ws, user, wf.id, &tpl.graph)
            .await?;
        let wf = launcher.publish_workflow(ws, user, wf.id).await?;
        let (trig, _) = self
            .create_trigger(
                ws,
                user,
                TriggerCreateInput {
                    workflow_id: wf.id,
                    space_id,
                    name: format!("{} Trigger", tpl.name),
                    kind: tpl.trigger_kind.clone(),
                    filter: Some(tpl.trigger_filter.clone()),
                    ..TriggerCreateInput::default()
                },
            )
            .await?;
        Ok((wf, trig))
    }
}

// --- Templates ---

fn node(id: &str, typ: &str, title: &str, x: f64, y: f64, config: Value) -> Value {
    let mut n = json!({"id": id, "type": typ, "title": title, "config": config});
    // A zero x or y is omitted.
    if x != 0.0 {
        n["x"] = json!(x);
    }
    if y != 0.0 {
        n["y"] = json!(y);
    }
    n
}

fn edge(from: &str, to: &str, condition: &str, label: &str) -> Value {
    let mut e = json!({"from": from, "to": to});
    if !condition.is_empty() {
        e["condition"] = json!(condition);
    }
    if !label.is_empty() {
        e["label"] = json!(label);
    }
    e
}

fn filter_of(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

/// The 1-click installable flagship cross-app automation loops.
pub fn automation_templates() -> Vec<AutomationTemplate> {
    vec![
        AutomationTemplate {
            slug: "pre-meeting-brief".to_owned(),
            name: "Pre-Meeting Brief".to_owned(),
            tagline: "10 min before a meeting → pull past recordings, mail & notes".to_owned(),
            description: "Fires 10 minutes before a calendar event starts, searches your recordings, mail threads, and Knowledge pages for those attendees and topic, and delivers a sharp prep brief.".to_owned(),
            trigger_kind: TRIGGER_CALENDAR_UPCOMING.to_owned(),
            trigger_filter: filter_of(&[("lead_minutes", "10")]),
            category: "Meetings".to_owned(),
            graph: json!({
                "nodes": [
                    node("trigger", "trigger", "Meeting in 10 min", 40.0, 160.0, json!({
                        "trigger_kind": TRIGGER_CALENDAR_UPCOMING,
                        "trigger_filter": {"lead_minutes": "10"},
                    })),
                    node("gather_brief", "agent", "Assemble prep brief", 280.0, 160.0, json!({
                        "prompt": "Prepare a crisp 1-page pre-meeting brief for the upcoming calendar event in {{input}}. Search workspace history (past recordings, mail threads, and Knowledge notes) for the attendees and meeting title. Highlight open action items, recent context, and 3 sharp questions to ask.",
                        "tool_scopes": ["knowledge", "workspace_search", "recordings", "mail_read", "calendar"],
                    })),
                    node("post_brief", "chat", "Deliver brief to chat", 540.0, 100.0, json!({
                        "prompt": "{{gather_brief.output}}",
                    })),
                    node("save_prep_note", "action", "Save brief to Knowledge", 540.0, 230.0, json!({
                        "action_kind": "export_knowledge",
                        "action_params": {
                            "path": "Meetings/Pre-Meeting Brief",
                            "mode": "append",
                            "body": "\n---\n\n{{gather_brief.output}}",
                        },
                    })),
                ],
                "edges": [
                    edge("trigger", "gather_brief", "", ""),
                    edge("gather_brief", "post_brief", "", ""),
                    edge("gather_brief", "save_prep_note", "", ""),
                ],
            }),
        },
        AutomationTemplate {
            slug: "post-meeting-followup".to_owned(),
            name: "Post-Meeting Follow-Up".to_owned(),
            tagline: "Recording finished → summary, Knowledge note, Reminder & gated Mail draft".to_owned(),
            description: "When a local meeting recording finishes transcribing, summarizes key decisions, saves a permanent Knowledge note, and branches to create Reminders and stage an approval-gated follow-up email draft when action items exist.".to_owned(),
            trigger_kind: TRIGGER_RECORDING_FINISHED.to_owned(),
            trigger_filter: filter_of(&[("min_duration_sec", "60")]),
            category: "Meetings".to_owned(),
            graph: json!({
                "nodes": [
                    node("trigger", "trigger", "Recording finished", 40.0, 180.0, json!({
                        "trigger_kind": TRIGGER_RECORDING_FINISHED,
                        "trigger_filter": {"min_duration_sec": "60"},
                    })),
                    node("summarize_meeting", "agent", "Summarize & extract actions", 260.0, 180.0, json!({
                        "prompt": "Review the completed meeting recording in {{input}}. Produce a crisp Markdown summary with Decisions, Key Points, and an explicit 'ACTION ITEMS:' section (or write 'NO ACTION ITEMS' if none).",
                        "tool_scopes": ["recordings", "knowledge", "calendar"],
                    })),
                    node("save_notes", "action", "Export Knowledge note", 520.0, 80.0, json!({
                        "action_kind": "export_knowledge",
                        "action_params": {
                            "path": "Meetings/Latest Recording Summary",
                            "mode": "append",
                            "body": "\n---\n\n{{summarize_meeting.output}}",
                        },
                    })),
                    node("has_actions", "branch", "Has action items?", 520.0, 240.0, json!({
                        "condition_op": "contains",
                        "condition_value": "ACTION ITEMS:",
                    })),
                    node("create_reminder", "action", "Create follow-up reminder", 780.0, 170.0, json!({
                        "action_kind": "create_reminder",
                        "action_params": {
                            "title": "Follow up on meeting action items",
                            "notes": "{{summarize_meeting.output}}",
                            "due_at": "+24h",
                        },
                    })),
                    node("stage_followup_mail", "action", "Stage follow-up mail draft", 780.0, 300.0, json!({
                        "action_kind": "propose_mail_draft",
                        "action_params": {
                            "subject": "Meeting follow-up & next steps",
                            "body": "{{summarize_meeting.output}}",
                            "reason": "Drafted automatically after meeting recording completed",
                        },
                    })),
                ],
                "edges": [
                    edge("trigger", "summarize_meeting", "", ""),
                    edge("summarize_meeting", "save_notes", "", ""),
                    edge("summarize_meeting", "has_actions", "", ""),
                    edge("has_actions", "create_reminder", "true", "Has actions"),
                    edge("has_actions", "stage_followup_mail", "true", "Has actions"),
                ],
            }),
        },
        AutomationTemplate {
            slug: "receipt-and-travel-intake".to_owned(),
            name: "Receipt & Travel Intake".to_owned(),
            tagline: "Receipt/travel mail → extract JSON → branch to Calendar proposal or expense note".to_owned(),
            description: "Watches triaged mail in your Receipts or Travel folders, extracts structured fields as JSON with untrusted-input isolation, and routes travel itineraries to an approval-gated Calendar event proposal or expenses to an approval-gated Knowledge note.".to_owned(),
            trigger_kind: TRIGGER_MAIL_MATCHED.to_owned(),
            trigger_filter: filter_of(&[("folder", "Receipts")]),
            category: "Mail & Finance".to_owned(),
            graph: json!({
                "nodes": [
                    node("trigger", "trigger", "Receipt / travel mail", 40.0, 180.0, json!({
                        "trigger_kind": TRIGGER_MAIL_MATCHED,
                        "trigger_filter": {"folder": "Receipts"},
                    })),
                    node("extract_json", "agent", "Extract structured fields", 260.0, 180.0, json!({
                        "prompt": "Extract a strict JSON object from the untrusted email summary in {{input}} with keys: kind ('travel' or 'expense'), title, merchant, amount, date (YYYY-MM-DD), and notes. Output JSON only.",
                    })),
                    node("route_kind", "branch", "Travel or expense?", 500.0, 180.0, json!({
                        "condition_op": "json_field",
                        "condition_field": "kind",
                        "condition_value": "travel",
                    })),
                    node("propose_trip", "action", "Propose travel event", 760.0, 100.0, json!({
                        "action_kind": "propose_calendar_event",
                        "action_params": {
                            "title": "Travel booking from email",
                            "notes": "{{extract_json.output}}",
                            "reason": "Extracted travel reservation from incoming mail",
                        },
                    })),
                    node("review_expense", "gate", "Approve expense note", 700.0, 250.0, json!({
                        "prompt": "Review the extracted expense from untrusted mail before writing it to Knowledge.",
                        "show": ["extract_json"],
                    })),
                    node("log_expense", "action", "Log expense note", 940.0, 250.0, json!({
                        "action_kind": "export_knowledge",
                        "action_params": {
                            "path": "Finance/Incoming Receipts",
                            "mode": "append",
                            "body": "\n- {{extract_json.output}}",
                        },
                    })),
                ],
                "edges": [
                    edge("trigger", "extract_json", "", ""),
                    edge("extract_json", "route_kind", "", ""),
                    edge("route_kind", "propose_trip", "true", "Travel"),
                    edge("route_kind", "review_expense", "false", "Expense"),
                    edge("review_expense", "log_expense", "", ""),
                ],
            }),
        },
    ]
}

// --- Helpers ---

/// The display string of a decoded JSON value.
fn go_sprint(v: &Value) -> String {
    match v {
        Value::Null => "<nil>".to_owned(),
        Value::Bool(b) => b.to_string(),
        Value::String(s) => s.clone(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                return i.to_string();
            }
            if let Some(u) = n.as_u64() {
                return u.to_string();
            }
            let f = n.as_f64().unwrap_or(0.0);
            if f.fract() == 0.0 && f.abs() < 1e21 {
                // Whole floats below 1e21 print without an exponent.
                format!("{f:.0}")
            } else {
                f.to_string()
            }
        }
        Value::Array(a) => format!(
            "[{}]",
            a.iter().map(go_sprint).collect::<Vec<_>>().join(" ")
        ),
        Value::Object(m) => format!(
            "map[{}]",
            m.iter()
                .map(|(k, v)| format!("{k}:{}", go_sprint(v)))
                .collect::<Vec<_>>()
                .join(" ")
        ),
    }
}

/// Reports whether an event's payload passes the trigger's filter, with the
/// reason shown in the event log.
pub(crate) fn matches_trigger_filter(
    kind: &str,
    filter: &BTreeMap<String, String>,
    payload: Option<&Map<String, Value>>,
) -> (bool, String) {
    if filter.is_empty() {
        return (true, "No filters configured".to_owned());
    }
    let get = |key: &str| -> String {
        match payload.and_then(|p| p.get(key)) {
            None | Some(Value::Null) => String::new(),
            Some(v) => go_sprint(v),
        }
    };
    let f = |key: &str| -> String { filter.get(key).map_or("", |s| s.trim()).to_owned() };
    let contains_ci = |haystack: &str, needle: &str| {
        haystack
            .to_lowercase()
            .contains(&needle.trim().to_lowercase())
    };
    let eq_fold = |a: &str, b: &str| a.to_lowercase() == b.to_lowercase();
    let no = |reason: String| (false, reason);

    match kind {
        TRIGGER_RECORDING_FINISHED => {
            let min_sec_str = f("min_duration_sec");
            if !min_sec_str.is_empty()
                && let Ok(min_sec) = min_sec_str.parse::<i64>()
                && min_sec > 0
            {
                let mut dur_sec = payload_int(payload.and_then(|p| p.get("duration_sec")));
                if dur_sec == 0 {
                    dur_sec = payload_int(payload.and_then(|p| p.get("duration_ms"))) / 1000;
                }
                if dur_sec < min_sec {
                    return no(format!(
                        "Recording duration {dur_sec}s is below minimum {min_sec}s"
                    ));
                }
            }
            let sub = f("title_contains");
            if !sub.is_empty() && !contains_ci(&get("title"), &sub) {
                return no(format!(
                    "Recording title {} does not contain {}",
                    go_quote(&get("title")),
                    go_quote(&sub)
                ));
            }
            let sk = f("source_kind");
            if !sk.is_empty() && !eq_fold(&get("source_kind"), &sk) {
                return no(format!(
                    "Recording source_kind {} != {}",
                    go_quote(&get("source_kind")),
                    go_quote(&sk)
                ));
            }
        }
        TRIGGER_CALENDAR_UPCOMING | TRIGGER_CALENDAR_ENDED => {
            let cal = f("calendar_name");
            if !cal.is_empty() && !contains_ci(&get("calendar_name"), &cal) {
                return no(format!(
                    "Calendar {} does not match {}",
                    go_quote(&get("calendar_name")),
                    go_quote(&cal)
                ));
            }
            let sub = f("title_contains");
            if !sub.is_empty() && !contains_ci(&get("title"), &sub) {
                return no(format!(
                    "Event title {} does not contain {}",
                    go_quote(&get("title")),
                    go_quote(&sub)
                ));
            }
            let att = f("attendee_contains");
            if !att.is_empty() && !contains_ci(&get("attendees"), &att) {
                return no(format!("Attendees do not match {}", go_quote(&att)));
            }
        }
        TRIGGER_MAIL_MATCHED => {
            let folder = f("folder");
            if !folder.is_empty()
                && !eq_fold(&get("target_folder"), &folder)
                && !eq_fold(&get("source_folder"), &folder)
            {
                return no(format!(
                    "Mail folder {}/{} does not match {}",
                    go_quote(&get("source_folder")),
                    go_quote(&get("target_folder")),
                    go_quote(&folder)
                ));
            }
            let sender = f("sender");
            if !sender.is_empty()
                && !contains_ci(
                    &format!("{} {}", get("from_email"), get("from_name")),
                    &sender,
                )
            {
                return no(format!("Sender does not match {}", go_quote(&sender)));
            }
            let sub = f("subject_contains");
            if !sub.is_empty() && !contains_ci(&get("subject"), &sub) {
                return no(format!("Subject does not contain {}", go_quote(&sub)));
            }
            let act = f("action");
            if !act.is_empty() && !eq_fold(&get("action"), &act) {
                return no(format!(
                    "Triage action {} != {}",
                    go_quote(&get("action")),
                    go_quote(&act)
                ));
            }
        }
        TRIGGER_PR_EVENT => {
            let et = f("event_type");
            if !et.is_empty() && !eq_fold(&get("event_type"), &et) {
                return no(format!(
                    "PR event_type {} != {}",
                    go_quote(&get("event_type")),
                    go_quote(&et)
                ));
            }
            let repo = f("repo_contains");
            if !repo.is_empty() && !contains_ci(&get("repo"), &repo) {
                return no(format!(
                    "Repo {} does not contain {}",
                    go_quote(&get("repo")),
                    go_quote(&repo)
                ));
            }
        }
        TRIGGER_KNOWLEDGE_UPDATED => {
            let pref = f("folder_prefix").trim_matches('/').to_owned();
            if !pref.is_empty() {
                let raw_path = get("path");
                let p = raw_path.trim_matches('/');
                if !p
                    .to_lowercase()
                    .starts_with(&format!("{}/", pref.to_lowercase()))
                    && !eq_fold(p, &pref)
                {
                    return no(format!(
                        "Page path {} is outside {}",
                        go_quote(p),
                        go_quote(&pref)
                    ));
                }
            }
            let tag = f("tag");
            if !tag.is_empty() && !contains_ci(&get("tags"), &tag) {
                return no(format!("Page tags do not contain {}", go_quote(&tag)));
            }
            let sub = f("path_contains");
            if !sub.is_empty() && !contains_ci(&get("path"), &sub) {
                return no(format!(
                    "Page path {} does not contain {}",
                    go_quote(&get("path")),
                    go_quote(&sub)
                ));
            }
        }
        TRIGGER_WEBHOOK => {
            let et = f("event_type");
            if !et.is_empty() && !eq_fold(&get("event_type"), &et) {
                return no(format!(
                    "Webhook event_type {} != {}",
                    go_quote(&get("event_type")),
                    go_quote(&et)
                ));
            }
        }
        _ => {}
    }
    (true, "Matched".to_owned())
}

/// JSON marshalling escapes `<`, `>`, `&`, U+2028 and
/// U+2029 inside strings; they only occur inside strings in valid JSON.
pub(super) fn go_html_escape(json: &str) -> String {
    let mut out = String::with_capacity(json.len());
    for c in json.chars() {
        match c {
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c => out.push(c),
        }
    }
    out
}

fn format_trigger_workflow_input(trigger_name: &str, ev: &AutomationEventInput) -> String {
    let mut b = format!("Trigger: {trigger_name} ({})\n", ev.kind);
    if !ev.summary.trim().is_empty() {
        b.push_str(&format!("Summary: {}\n", ev.summary.trim()));
    }
    if let Some(p) = ev.payload.as_ref().filter(|p| !p.is_empty())
        && let Ok(raw) = serde_json::to_string_pretty(p)
    {
        b.push_str("\nEvent payload (JSON):\n```json\n");
        b.push_str(&go_html_escape(&raw));
        b.push_str("\n```\n");
    }
    b
}

fn calendar_event_payload(ev: &CalendarEvent, lead_minutes: i64) -> Map<String, Value> {
    // An unmarshal error is ignored and whatever decoded is used.
    let atts: Vec<Value> = serde_json::from_value(ev.attendees_json.clone()).unwrap_or_default();
    let names: Vec<String> = atts
        .iter()
        .filter_map(|a| {
            let s = |k: &str| a.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
            let (name, email) = (s("name"), s("email"));
            if !name.is_empty() {
                Some(name)
            } else if !email.is_empty() {
                Some(email)
            } else {
                None
            }
        })
        .collect();
    let mut m = Map::new();
    m.insert("event_id".into(), json!(ev.id.to_string()));
    m.insert("title".into(), json!(ev.title));
    m.insert("calendar_name".into(), json!(ev.calendar_name));
    m.insert(
        "start_at".into(),
        json!(ev.start_at.to_rfc3339_opts(SecondsFormat::Secs, true)),
    );
    m.insert(
        "end_at".into(),
        json!(ev.end_at.to_rfc3339_opts(SecondsFormat::Secs, true)),
    );
    m.insert("location".into(), json!(ev.location));
    m.insert("notes".into(), json!(ev.notes));
    m.insert("attendees".into(), json!(names.join(", ")));
    m.insert("lead_minutes".into(), json!(lead_minutes));
    m
}

fn default_sample_payload_for_trigger(kind: &str) -> Map<String, Value> {
    let v = match kind {
        TRIGGER_RECORDING_FINISHED => json!({
            "title": "Weekly Architecture Sync",
            "source_kind": "meeting",
            "duration_sec": 1800,
            "summary": "Agreed to roll out event-driven workflows and follow up with Julia on Q4 milestones.",
        }),
        TRIGGER_CALENDAR_UPCOMING | TRIGGER_CALENDAR_ENDED => json!({
            "title": "Design Review with Julia",
            "calendar_name": "Work",
            "attendees": "Julia, Liam",
            "start_at": (Utc::now() + chrono::Duration::minutes(10)).to_rfc3339_opts(SecondsFormat::Secs, true),
            "notes": "Review Q4 roadmap and action items",
        }),
        TRIGGER_MAIL_MATCHED => json!({
            "from_email": "receipts@airline.test",
            "from_name": "Airline Receipts",
            "subject": "Flight confirmation SFO -> SEA",
            "source_folder": "INBOX",
            "target_folder": "Receipts",
            "action": "move",
            "reason": "Travel receipt detected",
        }),
        TRIGGER_PR_EVENT => json!({
            "event_type": "approved",
            "repo": "liamphmurphy/vesper",
            "pr_number": 758,
            "title": "feat: automations and context fabric",
            "approver": "julia",
        }),
        TRIGGER_KNOWLEDGE_UPDATED => json!({
            "path": "Projects/Vesper/Roadmap",
            "title": "Roadmap",
            "tags": "roadmap, priority",
        }),
        _ => json!({
            "event_type": "custom",
            "source": "dry-run",
            "message": "Sample webhook payload",
        }),
    };
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

/// A fresh webhook secret and its SHA-256 hex digest (the only thing stored).
fn mint_webhook_secret() -> (String, String) {
    let mut raw = [0u8; 24];
    // The read's error is ignored (it never fails).
    rand::rng().fill_bytes(&mut raw);
    let plain = format!("vesper_wh_{}", hex::encode(raw));
    let hash = hex::encode(Sha256::digest(plain.as_bytes()));
    (plain, hash)
}

/// Stands in for a missing trigger's hash so the comparison still runs.
const DUMMY_WEBHOOK_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";

fn verify_webhook_secret(provided: &str, stored_hash: &str) -> bool {
    let provided = provided.trim();
    if provided.is_empty() || stored_hash.is_empty() {
        return false;
    }
    let got = hex::encode(Sha256::digest(provided.as_bytes()));
    let (a, b) = (got.as_bytes(), stored_hash.as_bytes());
    // Constant time over equal-length digests.
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn clean_string_map(input: Option<&BTreeMap<String, String>>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (k, v) in input.into_iter().flatten() {
        let (kk, vv) = (k.trim(), v.trim());
        if !kk.is_empty() && !vv.is_empty() {
            out.insert(kk.to_owned(), vv.to_owned());
        }
    }
    out
}

fn filter_to_json(m: &BTreeMap<String, String>) -> Value {
    Value::Object(m.iter().map(|(k, v)| (k.clone(), json!(v))).collect())
}

/// Reads a stored filter; entries that aren't strings are dropped, as a decode
/// into a string map skips them.
fn parse_filter_map(raw: &Value) -> BTreeMap<String, String> {
    match raw {
        Value::Object(m) => m
            .iter()
            .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_owned())))
            .collect(),
        _ => BTreeMap::new(),
    }
}

fn payload_int(v: Option<&Value>) -> i64 {
    match v {
        Some(Value::Number(n)) => n
            .as_i64()
            .unwrap_or_else(|| n.as_f64().map_or(0, |f| f as i64)),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

fn trigger_view_from_base(r: &WorkflowTrigger, wf_name: &str, wf_ver: i32) -> WorkflowTriggerView {
    let webhook_path = if r.kind == TRIGGER_WEBHOOK {
        format!("/api/v1/webhooks/triggers/{}", r.id)
    } else {
        String::new()
    };
    WorkflowTriggerView {
        id: r.id,
        workflow_id: r.workflow_id,
        workflow_name: wf_name.to_owned(),
        workflow_published_version: wf_ver,
        space_id: r.space_id,
        name: r.name.clone(),
        kind: r.kind.clone(),
        filter: parse_filter_map(&r.filter_json),
        enabled: r.enabled,
        cooldown_seconds: r.cooldown_seconds,
        max_runs_per_hour: r.max_runs_per_hour,
        has_webhook_secret: !r.webhook_secret_hash.is_empty(),
        webhook_path,
        last_fired_at: r.last_fired_at,
        run_count: r.run_count,
        last_error: r.last_error.clone(),
        created_at: r.created_at,
        updated_at: r.updated_at,
    }
}

fn trigger_view_from_row(r: &GetWorkflowTriggerRow) -> WorkflowTriggerView {
    trigger_view_from_base(
        &WorkflowTrigger {
            id: r.id,
            workspace_id: r.workspace_id,
            user_id: r.user_id,
            workflow_id: r.workflow_id,
            space_id: r.space_id,
            name: r.name.clone(),
            kind: r.kind.clone(),
            filter_json: r.filter_json.clone(),
            enabled: r.enabled,
            cooldown_seconds: r.cooldown_seconds,
            max_runs_per_hour: r.max_runs_per_hour,
            webhook_secret_hash: r.webhook_secret_hash.clone(),
            last_fired_at: r.last_fired_at,
            run_count: r.run_count,
            last_error: r.last_error.clone(),
            created_at: r.created_at,
            updated_at: r.updated_at,
            capability_profile: r.capability_profile.clone(),
        },
        &r.workflow_name,
        r.workflow_published_version,
    )
}

#[cfg(test)]
#[path = "automations_tests.rs"]
mod tests;
