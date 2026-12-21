//! Owner-reviewed edits to an existing standing goal.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;

use super::Service;
use super::automations::{
    TRIGGER_CALENDAR_ENDED, TRIGGER_CALENDAR_UPCOMING, TRIGGER_KNOWLEDGE_UPDATED,
    TRIGGER_MAIL_MATCHED, TRIGGER_PR_EVENT, TRIGGER_RECORDING_FINISHED,
};
use super::goal_wakes::validate_wake_sources;
use super::goals::{GoalProposalView, GoalRunView, WakeSourceInput, attach_characters};
use super::wisp_settings::require_permission;
use crate::store::goal_wakes::{self as qw, GOAL_LIFETIME_STANDING, GOAL_STATUS_WAITING_WAKE};
use crate::store::goals::{
    self as qg, CreateGoalProposalParams, GOAL_PROPOSAL_MODE_CONTRACT,
    GOAL_PROPOSAL_STATUS_ACCEPTED, GOAL_STATUS_PAUSED_NEEDS_YOU, GOAL_STATUS_PAUSED_USER,
    GOAL_STATUS_RUNNING_WORKER, GOAL_STATUS_VERIFYING,
};
use crate::store::models::GoalRun;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WispContractUpdateInput {
    pub placement: Option<crate::store::placement::Placement>,
    pub goal_id: Uuid,
    /// A complete replacement for the check instructions, including any thresholds.
    pub instructions: Option<String>,
    /// Omission keeps the existing wake sources. An empty list removes them all.
    pub wake_sources: Option<Vec<WakeSourceInput>>,
    /// Plain text or an object containing only `text`.
    pub notify_policy: Option<Value>,
}

#[derive(Debug, Deserialize, Serialize)]
struct ContractChanges {
    #[serde(skip_serializing_if = "Option::is_none")]
    placement: Option<crate::store::placement::Placement>,
    #[serde(skip_serializing_if = "Option::is_none")]
    original_prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    wake_sources: Option<Vec<WakeSourceInput>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    notify_policy: Option<Value>,
}

impl ContractChanges {
    fn validate(mut self) -> Result<Self, AppError> {
        if let Some(text) = &mut self.original_prompt {
            *text = text.trim().to_owned();
            if text.is_empty() || text.contains('\0') {
                return Err(AppError::invalid(
                    "instructions",
                    "give nonempty check instructions",
                ));
            }
        }
        if let Some(sources) = &self.wake_sources {
            validate_wake_sources(sources)?;
            for source in sources {
                let has_nul = [
                    &source.label,
                    &source.frequency,
                    &source.at_time,
                    &source.timezone,
                    &source.cron,
                    &source.trigger_kind,
                ]
                .into_iter()
                .any(|text| text.contains('\0'))
                    || source
                        .filter
                        .iter()
                        .any(|(k, v)| k.contains('\0') || v.contains('\0'));
                if has_nul
                    || source.weekdays.iter().any(|day| !(0..=6).contains(day))
                    || source.month_day.is_some_and(|day| !(1..=31).contains(&day))
                {
                    return Err(AppError::invalid(
                        "wake_sources",
                        "invalid wake source fields",
                    ));
                }
                validate_wake_filter(source)?;
            }
        }
        if let Some(policy) = &mut self.notify_policy {
            let text = match policy {
                Value::String(text) => Some(text.as_str()),
                Value::Object(fields) if fields.len() == 1 => {
                    fields.get("text").and_then(Value::as_str)
                }
                _ => None,
            }
            .map(str::trim)
            .filter(|text| !text.is_empty() && !text.contains('\0'))
            .ok_or_else(|| {
                AppError::invalid("notify_policy", "give a nonempty ping policy as text")
            })?;
            *policy = json!({ "text": text });
        }
        if let Some(p) = &self.placement {
            p.validate()
                .map_err(|msg| AppError::invalid("placement", msg))?;
        }
        if self.placement.is_none()
            && self.original_prompt.is_none()
            && self.wake_sources.is_none()
            && self.notify_policy.is_none()
        {
            return Err(AppError::invalid(
                "contract",
                "provide instructions, wake sources or a ping policy",
            ));
        }
        Ok(self)
    }
}

/// The event matcher ignores unknown keys and blank values. Reject those
/// rather than silently turning the proposed filter into a broader one.
fn validate_wake_filter(source: &WakeSourceInput) -> Result<(), AppError> {
    let keys: &[&str] = match (source.kind.as_str(), source.trigger_kind.as_str()) {
        ("trigger", TRIGGER_RECORDING_FINISHED) => {
            &["min_duration_sec", "title_contains", "source_kind"]
        }
        ("trigger", TRIGGER_CALENDAR_UPCOMING | TRIGGER_CALENDAR_ENDED) => {
            &["calendar_name", "title_contains", "attendee_contains"]
        }
        ("trigger", TRIGGER_MAIL_MATCHED) => &["folder", "sender", "subject_contains", "action"],
        ("trigger", TRIGGER_PR_EVENT) => &["event_type", "repo_contains"],
        ("trigger", TRIGGER_KNOWLEDGE_UPDATED) => &["folder_prefix", "tag", "path_contains"],
        _ => &[],
    };
    for (key, value) in &source.filter {
        let value = value.trim();
        if !keys.contains(&key.as_str())
            || value.is_empty()
            || (key == "folder_prefix" && value.trim_matches('/').is_empty())
            || (key == "min_duration_sec" && !value.parse::<i64>().is_ok_and(|n| n > 0))
        {
            return Err(AppError::invalid(
                "filter",
                format!("invalid wake filter key or value: {key}"),
            ));
        }
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct EditDraft {
    updates_goal_id: Uuid,
    lifetime: String,
    title: String,
    base_contract: Value,
    #[serde(flatten)]
    changes: ContractChanges,
}

async fn require_chat_owner(
    conn: &mut PgConnection,
    workspace_id: Uuid,
    user_id: Uuid,
    chat_id: Uuid,
) -> Result<(), AppError> {
    let owned: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM chat_sessions
         WHERE id = $1 AND workspace_id = $2 AND created_by = $3)",
    )
    .bind(chat_id)
    .bind(workspace_id)
    .bind(user_id)
    .fetch_one(conn)
    .await
    .map_err(AppError::internal)?;
    if !owned {
        return Err(AppError::NotFound);
    }
    Ok(())
}

async fn lock_owned_wisp(
    conn: &mut PgConnection,
    workspace_id: Uuid,
    user_id: Uuid,
    id: Uuid,
) -> Result<GoalRun, AppError> {
    let goal = qg::lock_goal_run(&mut *conn, id, workspace_id)
        .await
        .map_err(AppError::internal)?
        .filter(|g| g.lifetime == GOAL_LIFETIME_STANDING)
        .ok_or(AppError::NotFound)?;
    require_chat_owner(&mut *conn, workspace_id, user_id, goal.chat_id).await?;
    require_permission(conn, goal.chat_id).await?;
    Ok(goal)
}

fn validate_status(goal: &GoalRun, approving: bool) -> Result<(), AppError> {
    match goal.status.as_str() {
        GOAL_STATUS_WAITING_WAKE | GOAL_STATUS_PAUSED_USER | GOAL_STATUS_PAUSED_NEEDS_YOU => Ok(()),
        GOAL_STATUS_RUNNING_WORKER | GOAL_STATUS_VERIFYING if !approving => Ok(()),
        GOAL_STATUS_RUNNING_WORKER | GOAL_STATUS_VERIFYING => Err(AppError::conflict(
            "This Wisp is checking now. Try approving again after the check finishes.",
        )),
        _ => Err(AppError::conflict("This Wisp is no longer editable.")),
    }
}

/// Compare the reviewed contract, excluding scheduler and iteration activity.
async fn base_contract(conn: &mut PgConnection, goal: &GoalRun) -> Result<Value, AppError> {
    let placement: Option<Value> =
        sqlx::query_scalar("SELECT placement FROM wisp_placements WHERE goal_id=$1")
            .bind(goal.id)
            .fetch_optional(&mut *conn)
            .await
            .map_err(AppError::internal)?;
    let host: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM wisp_host_grants WHERE goal_id=$1)")
            .bind(goal.id)
            .fetch_one(&mut *conn)
            .await
            .map_err(AppError::internal)?;
    let wake_sources = qw::list_goal_wake_sources(conn, goal.id)
        .await
        .map_err(AppError::internal)?
        .into_iter()
        .map(|s| json!({
            "id": s.id, "kind": s.kind, "label": s.label, "enabled": s.enabled,
            "frequency": s.frequency, "weekdays": s.weekdays, "month_day": s.month_day,
            "at_time": s.at_time, "timezone": s.timezone, "cron": s.cron,
            "interval_sec": s.interval_sec, "trigger_kind": s.trigger_kind, "filter": s.filter_json,
        }))
        .collect::<Vec<_>>();
    Ok(json!({
        "placement":placement,"allow_host":host,
        "original_prompt": goal.original_prompt,
        "notify_policy": goal.notify_policy_json,
        "wake_sources": wake_sources,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlacementEdit {
    pub previous: crate::store::placement::Placement,
    pub previous_host: bool,
    pub placement: crate::store::placement::Placement,
    pub allow_host: bool,
}

impl Service {
    /// Direct owner action from Wisp details. A running wake keeps its reviewed contract.
    pub async fn edit_wisp_placement(
        &self,
        workspace_id: Uuid,
        user_id: Uuid,
        goal_id: Uuid,
        input: PlacementEdit,
    ) -> Result<GoalRunView, AppError> {
        let mut tx = self.pool.begin().await.map_err(AppError::internal)?;
        let goal = lock_owned_wisp(&mut tx, workspace_id, user_id, goal_id).await?;
        validate_status(&goal, true)?;
        let base = base_contract(&mut tx, &goal).await?;
        let previous = if base["placement"].is_null() {
            json!(crate::store::placement::Placement::default())
        } else {
            base["placement"].clone()
        };
        if previous != json!(input.previous) || base["allow_host"] != input.previous_host {
            return Err(AppError::conflict(
                "Placement changed. Refresh the Wisp and try again.",
            ));
        }
        if input.allow_host
            && sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM wisp_runtime_settings WHERE goal_id=$1 AND read_only)",
            )
            .bind(goal.id)
            .fetch_one(&mut *tx)
            .await
            .map_err(AppError::internal)?
        {
            return Err(AppError::conflict("Read-only Wisps require isolation."));
        }
        if input.allow_host {
            let chat = crate::store::chat::get_chat_session(&mut *tx, goal.chat_id, workspace_id)
                .await
                .map_err(AppError::internal)?
                .ok_or(AppError::NotFound)?;
            let execution = super::execution::resolve_chat_execution(&mut tx, &chat).await?;
            if execution.locked
                || execution.backend == crate::execution::BACKEND_CONTAINED
                || goal.source == "automatic"
            {
                return Err(AppError::conflict("This Wisp requires an isolated runner."));
            }
        }
        super::goals::save_placement(&mut tx, goal.id, &input.placement, input.allow_host).await?;
        let stamp = sqlx::query_scalar(
            "UPDATE goal_runs SET updated_at=now() WHERE id=$1 RETURNING updated_at",
        )
        .bind(goal.id)
        .fetch_one(&mut *tx)
        .await
        .map_err(AppError::internal)?;
        let mut view = GoalRunView::from(goal);
        view.updated_at = stamp;
        attach_characters(&mut tx, std::slice::from_mut(&mut view)).await?;
        tx.commit().await.map_err(AppError::internal)?;
        Ok(view)
    }
    /// Stage an edit for review in the requesting chat. Never alter the Wisp here.
    pub async fn propose_wisp_contract_update(
        &self,
        workspace_id: Uuid,
        user_id: Uuid,
        source_chat_id: Uuid,
        persona_id: Option<Uuid>,
        input: WispContractUpdateInput,
    ) -> Result<GoalProposalView, AppError> {
        let changes = ContractChanges {
            placement: input.placement,
            original_prompt: input.instructions,
            wake_sources: input.wake_sources,
            notify_policy: input.notify_policy,
        }
        .validate()?;

        let mut tx = self.pool.begin().await.map_err(AppError::internal)?;
        require_chat_owner(&mut tx, workspace_id, user_id, source_chat_id).await?;
        let goal = lock_owned_wisp(&mut tx, workspace_id, user_id, input.goal_id).await?;
        validate_status(&goal, false)?;
        let draft = EditDraft {
            updates_goal_id: goal.id,
            lifetime: GOAL_LIFETIME_STANDING.to_owned(),
            title: goal.title.clone(),
            base_contract: base_contract(&mut tx, &goal).await?,
            changes,
        };
        let draft = serde_json::to_value(draft).map_err(AppError::internal)?;

        // The goal lock serializes proposals across the owner's chats. Keep
        // proposals for other Wisps and new Goal runs pending.
        sqlx::query(
            "UPDATE goal_proposals SET status = 'superseded', decided_at = now()
             WHERE workspace_id = $1 AND status = 'pending'
               AND draft_contract_json->>'updates_goal_id' = $2",
        )
        .bind(workspace_id)
        .bind(goal.id.to_string())
        .execute(&mut *tx)
        .await
        .map_err(AppError::internal)?;

        let proposal = qg::create_goal_proposal(
            &mut *tx,
            &CreateGoalProposalParams {
                workspace_id,
                chat_id: source_chat_id,
                turn_id: None,
                proposed_by_persona_id: persona_id,
                mode: GOAL_PROPOSAL_MODE_CONTRACT,
                rationale_bullets_json: &json!([]),
                estimate_json: &json!({}),
                draft_contract_json: &draft,
            },
        )
        .await
        .map_err(AppError::internal)?;
        tx.commit().await.map_err(AppError::internal)?;
        Ok(proposal.into())
    }

    /// Approve exactly the stored proposal for this Wisp as its authenticated owner.
    pub async fn approve_wisp_contract_update(
        &self,
        workspace_id: Uuid,
        user_id: Uuid,
        goal_id: Uuid,
        proposal_id: Uuid,
    ) -> Result<GoalRunView, AppError> {
        let mut tx = self.pool.begin().await.map_err(AppError::internal)?;
        let goal = lock_owned_wisp(&mut tx, workspace_id, user_id, goal_id).await?;
        validate_status(&goal, true)?;

        let stale = || AppError::conflict("This Wisp edit is stale. Ask for a new proposal.");
        let proposal = qg::get_goal_proposal(&mut *tx, proposal_id, workspace_id)
            .await
            .map_err(AppError::internal)?
            .ok_or(AppError::NotFound)?;
        require_chat_owner(&mut tx, workspace_id, user_id, proposal.chat_id).await?;
        if proposal.mode != GOAL_PROPOSAL_MODE_CONTRACT
            || proposal.status != qg::GOAL_PROPOSAL_STATUS_PENDING
        {
            return Err(stale());
        }
        let draft: EditDraft =
            serde_json::from_value(proposal.draft_contract_json).map_err(|_| stale())?;
        if draft.updates_goal_id != goal.id
            || draft.lifetime != GOAL_LIFETIME_STANDING
            || draft.title != goal.title
            || draft.base_contract != base_contract(&mut tx, &goal).await?
        {
            return Err(stale());
        }
        let changes = draft.changes.validate()?;
        // A dismissal may have raced the read. This compare-and-set never
        // consumes a previously decided proposal.
        qg::decide_goal_proposal(
            &mut *tx,
            proposal_id,
            workspace_id,
            GOAL_PROPOSAL_STATUS_ACCEPTED,
        )
        .await
        .map_err(AppError::internal)?
        .ok_or_else(stale)?;

        sqlx::query(
            "UPDATE goal_runs SET original_prompt = COALESCE($2, original_prompt),
                notify_policy_json = COALESCE($3, notify_policy_json), updated_at = now()
             WHERE id = $1",
        )
        .bind(goal.id)
        .bind(changes.original_prompt.as_deref())
        .bind(changes.notify_policy.as_ref())
        .execute(&mut *tx)
        .await
        .map_err(AppError::internal)?;
        if let Some(policy) = &changes.placement {
            super::goals::save_placement(&mut tx, goal.id, policy, false).await?;
        }
        if let Some(sources) = &changes.wake_sources {
            // Retain the event history. Pending events from replaced sources
            // may no longer match the reviewed wake rules.
            sqlx::query(
                "UPDATE goal_wake_events SET outcome = 'skipped', detail = 'contract_updated'
                 WHERE goal_run_id = $1 AND wake_source_id IS NOT NULL AND outcome = 'queued'",
            )
            .bind(goal.id)
            .execute(&mut *tx)
            .await
            .map_err(AppError::internal)?;
            qw::delete_goal_wake_sources(&mut *tx, goal.id)
                .await
                .map_err(AppError::internal)?;
            self.insert_wake_sources(&mut tx, &goal, sources).await?;
        }

        let updated = qg::get_goal_run(&mut *tx, goal.id, workspace_id)
            .await
            .map_err(AppError::internal)?
            .ok_or(AppError::NotFound)?;
        let mut view = GoalRunView::from(updated);
        attach_characters(&mut tx, std::slice::from_mut(&mut view)).await?;
        tx.commit().await.map_err(AppError::internal)?;
        Ok(view)
    }
}

/// The authenticated owner's complete editor. Compare against the exact row
/// they opened so a wake, contract approval, or second window cannot be lost.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WispEdit {
    pub updated_at: chrono::DateTime<chrono::Utc>,
    pub title: String,
    pub original_prompt: String,
    pub worker_persona_id: Option<Uuid>,
    pub worker_model: String,
    pub worker_effort: String,
    pub verifier_model: String,
    pub verifier_effort: String,
    pub max_spend_usd: f64,
    pub unlimited: bool,
    pub notify_policy: Value,
    pub interval_sec: Option<i32>,
    pub placement: crate::store::placement::Placement,
    pub read_only: bool,
    pub allow_host: bool,
}

pub(super) fn plan_error() -> AppError {
    AppError::invalid(
        "unlimited",
        "Unlimited needs plan sign-ins for both the worker and verifier. Reconnect or set a spending limit.",
    )
}

pub(super) async fn save_runtime(
    conn: &mut PgConnection,
    id: Uuid,
    effort: &str,
    read_only: bool,
) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO wisp_runtime_settings(goal_id,effort,read_only) VALUES ($1,$2,$3)
        ON CONFLICT(goal_id) DO UPDATE SET effort=EXCLUDED.effort, read_only=EXCLUDED.read_only",
    )
    .bind(id)
    .bind(effort)
    .bind(read_only)
    .execute(conn)
    .await
    .map_err(AppError::internal)?;
    Ok(())
}

impl Service {
    /// Only classify credentials through the same adapter as model discovery.
    /// Cache booleans for one request, never credential values.
    pub(super) async fn wisp_plan(
        &self,
        ws: Uuid,
        worker: &str,
        verifier: &str,
        cache: &mut std::collections::HashMap<String, bool>,
    ) -> bool {
        use crate::chatmodels::{Catalog, key_secret};
        let Some(reader) = self.secrets.as_ref() else {
            return false;
        };
        for h in [
            worker,
            if verifier.is_empty() {
                worker
            } else {
                verifier
            },
        ] {
            let key = key_secret(h);
            if key.is_empty() {
                return false;
            }
            if !cache.contains_key(h) {
                let ok = reader
                    .reveal(ws, key)
                    .await
                    .is_ok_and(|s| Catalog::plan_login(h, &s));
                cache.insert(h.to_owned(), ok);
            }
            if !cache[h] {
                return false;
            }
        }
        true
    }

    pub(super) async fn wisp_selection(
        &self,
        conn: &mut PgConnection,
        chat: &crate::store::models::ChatSession,
        model: &str,
        effort: &str,
    ) -> Result<crate::chatmodels::Selection, AppError> {
        use crate::chatmodels::Selection;
        let base = Selection {
            harness: chat.harness.clone(),
            model: chat.model.clone(),
            ..Default::default()
        };
        if model.is_empty() && effort.is_empty() {
            return Ok(base);
        }
        self.chat_catalog()
            .resolve(
                Some(conn),
                chat.workspace_id,
                &base,
                &Selection {
                    model: model.into(),
                    effort: effort.into(),
                    ..Default::default()
                },
            )
            .await
    }

    pub async fn edit_wisp(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        input: WispEdit,
    ) -> Result<GoalRunView, AppError> {
        let db = AppError::internal;
        let mut tx = self.pool.begin().await.map_err(db)?;
        let g = lock_owned_wisp(&mut tx, ws, user, id).await?;
        validate_status(&g, true)?;
        if input.updated_at != g.updated_at {
            return Err(AppError::conflict(
                "This Wisp changed. Reload its settings before saving.",
            ));
        }
        if input.title.trim().is_empty() || input.title.len() > 512 {
            return Err(AppError::invalid("title", "Give this Wisp a short title."));
        }
        let changes = ContractChanges {
            placement: Some(input.placement.clone()),
            original_prompt: Some(input.original_prompt),
            notify_policy: (input.notify_policy != g.notify_policy_json)
                .then_some(input.notify_policy),
            wake_sources: None,
        }
        .validate()?;
        let mut chat = crate::store::chat::get_chat_session(&mut *tx, g.chat_id, ws)
            .await
            .map_err(db)?
            .ok_or(AppError::NotFound)?;
        if input.worker_persona_id != g.worker_persona_id
            && !super::chat_personas::owner_personas(&mut tx, &chat)
                .await?
                .iter()
                .any(|p| Some(p.id) == input.worker_persona_id)
        {
            return Err(AppError::invalid(
                "worker_persona_id",
                "Choose one of your personas.",
            ));
        }
        if input.allow_host {
            let e = super::execution::resolve_chat_execution(&mut tx, &chat).await?;
            if e.locked
                || e.backend == crate::execution::BACKEND_CONTAINED
                || g.source == "automatic"
                || input.read_only
            {
                return Err(AppError::conflict("This Wisp requires an isolated runner."));
            }
        }
        if g.source == "automatic" && !input.read_only {
            return Err(AppError::conflict(
                "Automatically released Wisps must remain read only.",
            ));
        }
        if !g.worker_harness.is_empty() {
            chat.harness.clone_from(&g.worker_harness)
        }
        // Resolve an empty worker selection against the current chat model.
        if !input.worker_model.is_empty() && !g.worker_model.is_empty() {
            chat.model.clone_from(&g.worker_model)
        }
        let worker = chat.harness.clone();
        let effort: String = sqlx::query_scalar(
            "SELECT COALESCE((SELECT effort FROM wisp_runtime_settings WHERE goal_id=$1),'')",
        )
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .map_err(db)?;
        let model = if input.worker_model == g.worker_model && effort == input.worker_effort {
            g.worker_model.clone()
        } else {
            self.wisp_selection(&mut tx, &chat, &input.worker_model, &input.worker_effort)
                .await?
                .model
        };
        if input.verifier_model != g.verifier_model || input.verifier_effort != g.verifier_effort {
            if !g.verifier_harness.is_empty() {
                chat.harness.clone_from(&g.verifier_harness)
            }
            chat.model.clone_from(&g.verifier_model);
            self.wisp_selection(
                &mut tx,
                &chat,
                &input.verifier_model,
                &input.verifier_effort,
            )
            .await?;
        }
        let eligible = self
            .wisp_plan(ws, &worker, &g.verifier_harness, &mut Default::default())
            .await;
        let spend = if input.unlimited {
            if !eligible {
                return Err(plan_error());
            }
            0.
        } else {
            if !input.max_spend_usd.is_finite() || input.max_spend_usd <= 0. {
                return Err(AppError::invalid(
                    "max_spend_usd",
                    "Use a positive spending limit.",
                ));
            }
            input.max_spend_usd
        };
        // A simple interval edit must not silently replace a compound schedule.
        if let Some(sec) = input.interval_sec {
            let sources = qw::list_goal_wake_sources(&mut *tx, id).await.map_err(db)?;
            let [src] = sources.as_slice() else {
                return Err(AppError::conflict("Edit the full schedule in chat."));
            };
            if src.kind != "interval" || !src.enabled {
                return Err(AppError::conflict("Edit the full schedule in chat."));
            }
            if sec != src.interval_sec {
                validate_wake_sources(&[WakeSourceInput {
                    kind: "interval".into(),
                    interval_sec: Some(sec),
                    ..Default::default()
                }])?;
                sqlx::query("UPDATE goal_wake_sources SET interval_sec=$2, label='', next_wake_at=now()+make_interval(secs=>$2::int),updated_at=now() WHERE id=$1")
                  .bind(src.id).bind(sec).execute(&mut *tx).await.map_err(db)?;
            }
        }
        super::goals::save_placement(&mut tx, id, &input.placement, input.allow_host).await?;
        save_runtime(&mut tx, id, &input.worker_effort, input.read_only).await?;
        sqlx::query("UPDATE goal_runs SET title=$2,original_prompt=$3,notify_policy_json=$4,worker_persona_id=$5,
            worker_harness=$6,worker_model=$7,verifier_model=$8,verifier_effort=$9,max_spend_usd=$10,updated_at=now()
            WHERE id=$1")
            .bind(id).bind(input.title.trim()).bind(changes.original_prompt).bind(changes.notify_policy.unwrap_or(g.notify_policy_json))
            .bind(input.worker_persona_id).bind(worker).bind(model).bind(input.verifier_model).bind(input.verifier_effort).bind(spend)
            .execute(&mut *tx).await.map_err(db)?;
        let goal = if g.pause_reason == "plan_required" {
            qg::transition_goal_run_status(
                &mut *tx,
                id,
                GOAL_STATUS_WAITING_WAKE,
                "",
                "",
                &json!([]),
            )
            .await
            .map_err(db)?
        } else {
            qg::get_goal_run(&mut *tx, id, ws)
                .await
                .map_err(db)?
                .ok_or(AppError::NotFound)?
        };
        let mut view = GoalRunView::from(goal);
        attach_characters(&mut tx, std::slice::from_mut(&mut view)).await?;
        view.plan_eligible = eligible;
        tx.commit().await.map_err(db)?;
        Ok(view)
    }
}
