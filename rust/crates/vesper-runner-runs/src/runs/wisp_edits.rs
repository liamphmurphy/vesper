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
        let mut view = GoalRunView::from(goal);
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
