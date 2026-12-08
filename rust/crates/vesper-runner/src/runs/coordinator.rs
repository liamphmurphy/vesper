//! The Space Coordinator: an orchestration-only chat that spawns, steers and
//! reviews child threads in its Space, keeps a deterministic digest of each
//! finished turn, enforces token budgets and stages Space memory proposals
//! for the person. Port of `server/internal/runs/coordinator.go`.
//!
//! The `memory` domain isn't ported yet, so saving an approved Space memory
//! goes through [`SpaceMemorySaver`] (Go `memory.New(q).Save`), a narrow
//! trait taken by the one function that needs it, until memory lands.

use chrono::{DateTime, Utc};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::agentdef::{EXPLORER_AGENT, HELPER_AGENT};
use vesper_harness::gocompat::go_quote;

use super::Service;
use super::chat::{ChatInput, ChatMessageInput, lock_chat, one};
use super::handoff::clip_runes;
use super::spaces::SpaceInput;
use crate::agents::{self, assistant::ensure_assistant};
use crate::chatmodels::decode_subagent_tier_rules;
use crate::ingestguard::{self, Surface};
use crate::personas::store::{Persona, default_persona, get_persona, list_personas};
use crate::store::chat as qc;
use crate::store::coordinator as qco;
use crate::store::models::{ChatSession, ChatSpace, PushRequest, SpaceMemoryProposal};
use crate::store::{chat_spaces, runner};

pub const COORDINATOR_STATE_WORKING: &str = "working";
pub const COORDINATOR_STATE_WAITING_ON_YOU: &str = "waiting_on_you";
pub const COORDINATOR_STATE_READY_FOR_REVIEW: &str = "ready_for_review";
pub const COORDINATOR_STATE_PAUSED_BUDGET: &str = "paused_budget";
pub const COORDINATOR_STATE_RESOLVED: &str = "resolved";

pub const COORDINATOR_TIER_AUTO: &str = "auto";
pub const COORDINATOR_TIER_FAST: &str = "fast";
pub const COORDINATOR_TIER_STANDARD: &str = "standard";
pub const COORDINATOR_TIER_DEEP: &str = "deep";

pub const BUDGET_PAUSE_REASON_TOKEN_CAP: &str = "token_cap";
pub const BUDGET_PAUSE_REASON_RATE_LIMIT: &str = "rate_limit";

pub const DEFAULT_COORDINATOR_MAX_PARALLEL: i32 = 4;
pub const MAX_COORDINATOR_MAX_PARALLEL: i32 = 16;
pub const DEFAULT_BUDGET_CONTINUE_TOKENS: i64 = 50_000;

const MAX_COORDINATOR_BRIEF_RUNES: usize = 12_000;
const MAX_COORDINATOR_RESOLUTION_RUNES: usize = 1_000;
const MAX_DIGEST_SUMMARY_RUNES: usize = 1_000;
const MAX_DIGEST_TAIL_MESSAGES: i32 = 10;
const MAX_DIGEST_TAIL_MESSAGE_RUNES: i32 = 800;
const MAX_MEMORY_PROPOSAL_TITLE_RUNES: usize = 160;
const MAX_MEMORY_PROPOSAL_FACT_RUNES: usize = 4_000;
const MAX_MEMORY_PROPOSAL_WHY_RUNES: usize = 1_000;

/// The valid child-thread tier choices.
pub const COORDINATOR_TIERS: [&str; 4] = [
    COORDINATOR_TIER_AUTO,
    COORDINATOR_TIER_FAST,
    COORDINATOR_TIER_STANDARD,
    COORDINATOR_TIER_DEEP,
];

/// The valid child-thread lifecycle states.
pub const COORDINATOR_STATES: [&str; 5] = [
    COORDINATOR_STATE_WORKING,
    COORDINATOR_STATE_WAITING_ON_YOU,
    COORDINATOR_STATE_READY_FOR_REVIEW,
    COORDINATOR_STATE_PAUSED_BUDGET,
    COORDINATOR_STATE_RESOLVED,
];

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

fn is_zero(n: &i32) -> bool {
    *n == 0
}

/// The compact deterministic summary persisted on a child thread when a turn
/// finishes so the Coordinator can poll parallel threads through Code Mode
/// without pulling full transcripts into its context.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CoordinatorDigest {
    pub outcome: String,
    pub summary: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub files_changed: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub branches: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub pr_url: String,
    #[serde(skip_serializing_if = "is_zero")]
    pub pr_number: i32,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub pr_state: String,
    pub pending_approvals: i32,
    pub tokens_used: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_budget_cap: Option<i64>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub budget_paused_reason: String,
    pub tainted: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub taint_sources: Vec<String>,
    pub updated_at: DateTime<Utc>,
}

/// One child thread row returned by [`Service::list_space_threads`].
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SpaceThreadSummary {
    pub chat_id: Uuid,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub persona_id: Option<Uuid>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub persona_name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub persona_color: String,
    pub harness: String,
    pub model: String,
    pub tier: String,
    pub coordinator_state: String,
    pub chat_state: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub brief: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub resolution_note: String,
    pub tokens_used: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_budget_cap: Option<i64>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub budget_paused_reason: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub repo_url: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub branches: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub pr_url: String,
    #[serde(skip_serializing_if = "is_zero")]
    pub pr_number: i32,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub pr_state: String,
    pub pending_approvals: i32,
    pub tainted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub digest: Option<CoordinatorDigest>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Returned by [`Service::list_space_threads`].
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SpaceThreadsResult {
    pub space_id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coordinator_chat_id: Option<Uuid>,
    pub max_parallel: i32,
    pub active_count: i32,
    pub default_tier: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_budget_cap: Option<i64>,
    pub threads: Vec<SpaceThreadSummary>,
}

/// A pending approval blocking a child thread.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ThreadApprovalSummary {
    pub kind: String,
    pub id: String,
    pub summary: String,
    pub created_at: DateTime<Utc>,
}

/// Repository changes on a child thread.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ThreadDiffStat {
    pub repo_url: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub branch: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub head_sha: String,
    pub dirty: bool,
}

/// One clipped recent message for [`Service::read_thread_digest`].
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ThreadTailMessage {
    pub seq: i64,
    pub role: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub persona: String,
    pub body: String,
}

/// Returned by [`Service::read_thread_digest`].
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SpaceThreadDigest {
    pub chat_id: Uuid,
    pub title: String,
    pub coordinator_state: String,
    pub chat_state: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub tier: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub brief: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub resolution_note: String,
    pub tokens_used: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_budget_cap: Option<i64>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub budget_paused_reason: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub branches: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub pr_url: String,
    #[serde(skip_serializing_if = "is_zero")]
    pub pr_number: i32,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub pr_state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub digest: Option<CoordinatorDigest>,
    pub pending_approvals: Vec<ThreadApprovalSummary>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub diff_stats: Vec<ThreadDiffStat>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tail_messages: Vec<ThreadTailMessage>,
    pub tainted: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub taint_sources: Vec<String>,
    pub updated_at: DateTime<Utc>,
}

/// Configures [`Service::spawn_space_thread`].
#[derive(Clone, Debug, Default)]
pub struct SpawnSpaceThreadInput {
    pub title: String,
    pub brief: String,
    pub persona_id: Option<Uuid>,
    pub persona: String,
    pub repo: String,
    pub no_repo: bool,
    pub tier: String,
    pub token_budget_cap: Option<i64>,
}

/// Returned when a child thread starts.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SpawnSpaceThreadResult {
    pub chat_id: Uuid,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub persona_id: Option<Uuid>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub persona_name: String,
    pub harness: String,
    pub model: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub effort: String,
    pub tier: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub repo_url: String,
    pub coordinator_state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_budget_cap: Option<i64>,
}

/// How follow-up guidance was delivered.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SteerSpaceThreadResult {
    pub chat_id: Uuid,
    /// `"steered"` or `"queued"`.
    pub delivered: String,
    pub coordinator_state: String,
}

/// Resolves a `paused_budget` child thread from Needs You.
#[derive(Clone, Debug, Default)]
pub struct BudgetDecisionInput {
    /// `"continue"` or `"stop"`.
    pub action: String,
    pub add_tokens: i64,
    pub uncap: bool,
    pub message: String,
    pub resolve: bool,
}

/// A runner turn's completion details for a child thread's digest and budget
/// check.
#[derive(Clone, Debug, Default)]
pub struct CoordinatorTurnFinishInput {
    pub replied: bool,
    pub reply: String,
    pub error_body: String,
    pub usage_limited: bool,
    pub code_changes: Vec<u8>,
    pub branches: Vec<String>,
}

/// A Space memory written from an approved proposal (the arguments of Go
/// `memory.Save` that `DecideSpaceMemoryProposal` sets).
#[derive(Clone, Debug, PartialEq)]
pub struct SpaceMemoryInput {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    /// The Space the memory belongs to (`memory.Owner.SpaceID`).
    pub space_id: Uuid,
    pub title: String,
    pub summary: String,
    pub body: String,
    /// The memory type (`"project"`).
    pub memory_type: String,
    pub tags: Vec<String>,
    /// `memory.Source.Label`.
    pub source_label: String,
    pub source_chat_id: Uuid,
    pub source_run_id: Option<Uuid>,
}

/// Saves a Space memory inside the caller's transaction and returns its id.
/// A stand-in for Go `memory.New(q).Save` until the `memory` domain is
/// ported.
pub trait SpaceMemorySaver: Send + Sync {
    fn save_space_memory<'a>(
        &'a self,
        conn: &'a mut PgConnection,
        input: &'a SpaceMemoryInput,
    ) -> BoxFuture<'a, Result<Uuid, AppError>>;
}

/// A tier name checked against [`COORDINATOR_TIERS`]; `""` stays `""`.
pub(super) fn normalize_coordinator_tier(raw: &str) -> Result<String, AppError> {
    let t = raw.trim().to_lowercase();
    if t.is_empty() {
        return Ok(t);
    }
    if !COORDINATOR_TIERS.contains(&t.as_str()) {
        return Err(AppError::invalid(
            "tier",
            format!("must be one of {}", COORDINATOR_TIERS.join(", ")),
        ));
    }
    Ok(t)
}

fn effective_coordinator_state(stored: Option<&str>, pending_approvals: i32) -> String {
    let state = stored.unwrap_or_default();
    if state == COORDINATOR_STATE_PAUSED_BUDGET {
        return state.to_owned();
    }
    if pending_approvals > 0 {
        return COORDINATOR_STATE_WAITING_ON_YOU.to_owned();
    }
    if state.is_empty() {
        return COORDINATOR_STATE_READY_FOR_REVIEW.to_owned();
    }
    state.to_owned()
}

fn decode_digest(raw: Option<&serde_json::Value>) -> Option<CoordinatorDigest> {
    raw.and_then(|v| serde_json::from_value(v.clone()).ok())
}

fn rune_len(s: &str) -> usize {
    s.chars().count()
}

impl Service {
    /// Creates a first-class isolated child chat in the Coordinator's Space,
    /// resolves persona + tier + token budget, enforces
    /// `coordinator_max_parallel`, and starts its first turn atomically.
    pub async fn spawn_space_thread(
        &self,
        ws: Uuid,
        user: Uuid,
        coordinator_chat_id: Uuid,
        input: SpawnSpaceThreadInput,
    ) -> Result<SpawnSpaceThreadResult, AppError> {
        let title = input.title.trim().to_owned();
        if !(1..=200).contains(&rune_len(&title)) {
            return Err(AppError::invalid("title", "must be 1–200 characters"));
        }
        let brief = input.brief.trim().to_owned();
        if !(1..=MAX_COORDINATOR_BRIEF_RUNES).contains(&rune_len(&brief)) {
            return Err(AppError::invalid(
                "brief",
                format!("must be 1–{MAX_COORDINATOR_BRIEF_RUNES} characters"),
            ));
        }
        let mut tier = normalize_coordinator_tier(&input.tier)?;
        if input.token_budget_cap.is_some_and(|c| c <= 0) {
            return Err(AppError::invalid(
                "token_budget_cap",
                "must be a positive integer",
            ));
        }
        let mut repo_url = input.repo.trim().to_owned();
        if !repo_url.is_empty() && !repo_url.contains('/') {
            repo_url = self
                .repositories()
                .resolve(
                    crate::repositories::Owner {
                        workspace_id: ws,
                        user_id: user,
                    },
                    &repo_url,
                )
                .await?;
        }

        let mut tx = self.pool.begin().await.map_err(db)?;
        let coord_chat = qc::get_chat_session(&mut *tx, coordinator_chat_id, ws)
            .await
            .map_err(db)?
            .filter(|c| c.created_by == user)
            .ok_or_else(AppError::not_found)?;
        let Some(space_id) = coord_chat.space_id else {
            return Err(AppError::conflict("this chat does not belong to a space"));
        };
        let sp = qco::lock_chat_space(&mut *tx, space_id, ws, user)
            .await
            .map_err(db)?
            .ok_or_else(AppError::not_found)?;
        if sp.coordinator_chat_id != Some(coord_chat.id) {
            return Err(AppError::conflict(
                "only the space's active Coordinator chat may spawn child threads",
            ));
        }
        let active =
            one(qco::count_active_space_coordinator_threads(&mut *tx, Some(coord_chat.id)).await)?;
        let max_parallel = if sp.coordinator_max_parallel < 1 {
            DEFAULT_COORDINATOR_MAX_PARALLEL
        } else {
            sp.coordinator_max_parallel
        };
        if active >= max_parallel {
            return Err(AppError::conflict(format!(
                "at most {max_parallel} parallel child threads may be active in this space; wait for one to finish or resolve one first"
            )));
        }

        // Cross-persona spawning: explicit persona_id or persona name wins;
        // otherwise default to the Space's configured persona (or user default).
        let mut persona_id = input.persona_id;
        if persona_id.is_none() && !input.persona.trim().is_empty() {
            let want = input.persona.trim().trim_start_matches('@').to_lowercase();
            let all = list_personas(&mut *tx, ws, user).await.map_err(db)?;
            persona_id = all
                .iter()
                .find(|p| p.name.trim().to_lowercase() == want)
                .map(|p| p.id);
            if persona_id.is_none() {
                return Err(AppError::invalid(
                    "persona",
                    format!("unknown persona {}", go_quote(&input.persona)),
                ));
            }
        }
        if persona_id.is_none() {
            persona_id = sp.persona_id;
        }

        let persona: Option<Persona> = match persona_id {
            Some(id) => Some(
                get_persona(&mut *tx, id, ws, user)
                    .await
                    .map_err(db)?
                    .ok_or_else(|| AppError::invalid("persona_id", "unknown persona"))?,
            ),
            None => {
                let p = default_persona(&mut *tx, ws, user).await.map_err(db)?;
                persona_id = p.as_ref().map(|p| p.id);
                p
            }
        };

        if tier.is_empty() {
            tier = sp.coordinator_default_tier.clone();
        }
        if tier.is_empty() {
            tier = COORDINATOR_TIER_AUTO.to_owned();
        }

        let budget_cap = input
            .token_budget_cap
            .or(sp.coordinator_thread_budget_tokens);

        // Resolve harness/model/effort for non-auto tiers via the workspace's
        // vendor-agnostic subagent tier ladder (effort scaling or configured models).
        let (harness, model, effort) = if tier == COORDINATOR_TIER_AUTO {
            Default::default()
        } else {
            self.resolve_coordinator_thread_selection(
                &mut tx,
                ws,
                &coord_chat,
                persona.as_ref(),
                &tier,
            )
            .await?
        };

        let chat_in = ChatInput {
            title,
            space_id: Some(sp.id),
            persona_id,
            harness,
            model,
            effort,
            repo_url,
            no_repo: input.no_repo,
            message: Some(ChatMessageInput {
                body: brief.clone(),
                ..ChatMessageInput::default()
            }),
            ..ChatInput::default()
        };
        let (child, _) = self
            .start_chat_with_message(&mut tx, ws, user, chat_in)
            .await?;
        let state = COORDINATOR_STATE_WORKING;
        let child = one(qco::set_chat_session_coordinator_child(
            &mut *tx,
            &qco::SetChatSessionCoordinatorChildParams {
                id: child.id,
                parent_coordinator_chat_id: Some(coord_chat.id),
                coordinator_state: Some(state.to_owned()),
                coordinator_brief: Some(brief),
                coordinator_tier: Some(tier.clone()),
                token_budget_cap: budget_cap,
            },
        )
        .await)?;
        tx.commit().await.map_err(db)?;
        Ok(SpawnSpaceThreadResult {
            chat_id: child.id,
            title: child.title,
            persona_id: child.persona_id,
            persona_name: persona.map(|p| p.name).unwrap_or_default(),
            harness: child.harness,
            model: child.model,
            effort: child.effort,
            tier,
            repo_url: child.repo_url.unwrap_or_default(),
            coordinator_state: state.to_owned(),
            token_budget_cap: child.token_budget_cap,
        })
    }

    async fn resolve_coordinator_thread_selection(
        &self,
        conn: &mut PgConnection,
        ws: Uuid,
        coord_chat: &ChatSession,
        persona: Option<&Persona>,
        tier: &str,
    ) -> Result<(String, String, String), AppError> {
        let mut base_harness = coord_chat.harness.clone();
        let mut base_model = coord_chat.model.clone();
        let mut base_effort = coord_chat.effort.clone();
        if let Some(p) = persona
            && !p.default_harness.is_empty()
            && !p.default_model.is_empty()
        {
            base_harness = p.default_harness.clone();
            base_model = p.default_model.clone();
            if !p.default_effort.is_empty() {
                base_effort = p.default_effort.clone();
            }
        }
        if base_harness.is_empty() || base_model.is_empty() {
            let a = ensure_assistant(conn, ws).await?;
            let spec = agents::resolve(conn, &a).await?;
            base_harness = spec.harness;
            base_model = spec.model;
        }
        let models = self
            .chat_catalog()
            .models_for_harness(Some(&mut *conn), ws, &base_harness)
            .await;
        if models.is_empty() {
            // Catalog unavailable (e.g. cold startup or headless tests): keep the
            // persona/space default selection rather than failing thread creation.
            return Ok(Default::default());
        }
        let mut rules = Default::default();
        if let Ok(Some(cfg)) = runner::workspace_runner_settings(&mut *conn, ws).await
            && cfg.subagent_tier_routing
        {
            rules = decode_subagent_tier_rules(
                &serde_json::to_vec(&cfg.subagent_tier_models).map_err(AppError::internal)?,
            );
        }
        let agent_type = if tier == COORDINATOR_TIER_FAST {
            EXPLORER_AGENT
        } else {
            HELPER_AGENT
        };
        let resolved = crate::chatmodels::resolve_subagent_from_models(
            &base_harness,
            &base_model,
            &base_effort,
            agent_type,
            tier,
            "",
            &models,
            &rules.for_harness(&base_harness),
        );
        let model = if resolved.model.is_empty() {
            base_model
        } else {
            resolved.model
        };
        let effort = if resolved.effort.is_empty() {
            base_effort
        } else {
            resolved.effort
        };
        Ok((base_harness, model, effort))
    }

    /// Delivers follow-up guidance from a Coordinator to one of its child
    /// threads. It never approves gated actions and refuses threads that are
    /// paused on budget or waiting on a human approval.
    pub async fn steer_space_thread(
        &self,
        ws: Uuid,
        user: Uuid,
        coordinator_chat_id: Uuid,
        child_chat_id: Uuid,
        message: &str,
    ) -> Result<SteerSpaceThreadResult, AppError> {
        let msg = message.trim();
        if !(1..=20000).contains(&rune_len(msg)) {
            return Err(AppError::invalid("message", "provide 1–20000 characters"));
        }

        let mut tx = self.pool.begin().await.map_err(db)?;
        let child = lock_chat(&mut tx, ws, user, child_chat_id).await?;
        if child.parent_coordinator_chat_id != Some(coordinator_chat_id) {
            return Err(AppError::conflict(
                "that chat is not a child thread of this Coordinator",
            ));
        }
        if child.archived {
            return Err(AppError::conflict("that child thread is archived"));
        }
        let state = child.coordinator_state.as_deref().unwrap_or_default();
        if state == COORDINATOR_STATE_PAUSED_BUDGET {
            return Err(AppError::conflict(
                "that child thread is paused on its token budget; the person must continue or stop it in Needs You",
            ));
        }
        let pending = one(qco::count_pending_chat_approvals(&mut *tx, Some(child.id)).await)?;
        if pending > 0 || state == COORDINATOR_STATE_WAITING_ON_YOU {
            return Err(AppError::conflict(
                "that child thread is waiting on the person's approval; the Coordinator cannot approve or bypass gated actions",
            ));
        }
        let running = child.state == "running" && child.current_run_id.is_some();
        if !running {
            one(qco::update_chat_session_coordinator_state(
                &mut *tx,
                &qco::UpdateChatSessionCoordinatorStateParams {
                    id: child.id,
                    coordinator_state: Some(COORDINATOR_STATE_WORKING.to_owned()),
                    clear_budget_reason: true,
                    ..Default::default()
                },
            )
            .await)?;
        }
        tx.commit().await.map_err(db)?;

        let delivered = if running {
            self.steer_chat(ws, user, child_chat_id, msg).await?;
            "steered"
        } else {
            self.post_chat_message(
                ws,
                user,
                child_chat_id,
                ChatMessageInput {
                    body: msg.to_owned(),
                    ..ChatMessageInput::default()
                },
            )
            .await?;
            "queued"
        };
        Ok(SteerSpaceThreadResult {
            chat_id: child_chat_id,
            delivered: delivered.to_owned(),
            coordinator_state: COORDINATOR_STATE_WORKING.to_owned(),
        })
    }

    /// Lets a Coordinator move a reviewed child thread between
    /// `ready_for_review` and `resolved`, refusing to mask pending approvals
    /// or budget pauses.
    pub async fn update_space_thread_state(
        &self,
        ws: Uuid,
        user: Uuid,
        coordinator_chat_id: Uuid,
        child_chat_id: Uuid,
        state: &str,
        resolution_note: &str,
    ) -> Result<ChatSession, AppError> {
        let state = state.trim();
        if state != COORDINATOR_STATE_RESOLVED && state != COORDINATOR_STATE_READY_FOR_REVIEW {
            return Err(AppError::invalid(
                "state",
                "must be 'resolved' or 'ready_for_review'",
            ));
        }
        let note = resolution_note.trim();
        if rune_len(note) > MAX_COORDINATOR_RESOLUTION_RUNES {
            return Err(AppError::invalid(
                "resolution_note",
                format!("must be at most {MAX_COORDINATOR_RESOLUTION_RUNES} characters"),
            ));
        }
        let mut tx = self.pool.begin().await.map_err(db)?;
        let child = lock_chat(&mut tx, ws, user, child_chat_id).await?;
        if child.parent_coordinator_chat_id != Some(coordinator_chat_id) {
            return Err(AppError::conflict(
                "that chat is not a child thread of this Coordinator",
            ));
        }
        if child.coordinator_state.as_deref() == Some(COORDINATOR_STATE_PAUSED_BUDGET) {
            return Err(AppError::conflict(
                "cannot change state while the thread is paused on its budget; the person must decide in Needs You",
            ));
        }
        let pending = one(qco::count_pending_chat_approvals(&mut *tx, Some(child.id)).await)?;
        if pending > 0 {
            return Err(AppError::conflict(format!(
                "cannot mark thread {state} while {pending} approval(s) are waiting on the person"
            )));
        }
        let out = one(qco::update_chat_session_coordinator_state(
            &mut *tx,
            &qco::UpdateChatSessionCoordinatorStateParams {
                id: child.id,
                coordinator_state: Some(state.to_owned()),
                set_resolution_note: !note.is_empty(),
                coordinator_resolution_note: (!note.is_empty()).then(|| note.to_owned()),
                ..Default::default()
            },
        )
        .await)?;
        tx.commit().await.map_err(db)?;
        Ok(out)
    }

    /// The Coordinator child threads of a Space with live pending approval
    /// counts, cumulative token spend, and branch/PR metadata.
    pub async fn list_space_threads(
        &self,
        ws: Uuid,
        user: Uuid,
        space_id: Uuid,
        states: &[String],
        limit: i32,
    ) -> Result<SpaceThreadsResult, AppError> {
        let limit = if limit <= 0 { 50 } else { limit.min(100) };
        let mut clean_states: Vec<String> = Vec::with_capacity(states.len());
        for st in states {
            let st = st.trim();
            if st.is_empty() {
                continue;
            }
            if !COORDINATOR_STATES.contains(&st) {
                return Err(AppError::invalid(
                    "states",
                    format!("unknown coordinator state {}", go_quote(st)),
                ));
            }
            if !clean_states.iter().any(|s| s == st) {
                clean_states.push(st.to_owned());
            }
        }

        let pool = &self.pool;
        let sp = chat_spaces::get_chat_space(pool, space_id, ws, user)
            .await
            .map_err(db)?
            .ok_or_else(AppError::not_found)?;
        let mut out = SpaceThreadsResult {
            space_id: sp.id,
            coordinator_chat_id: sp.coordinator_chat_id,
            max_parallel: sp.coordinator_max_parallel,
            active_count: 0,
            default_tier: sp.coordinator_default_tier.clone(),
            default_budget_cap: sp.coordinator_thread_budget_tokens,
            threads: Vec::new(),
        };
        let Some(coordinator_chat_id) = sp.coordinator_chat_id else {
            return Ok(out);
        };
        out.active_count =
            one(
                qco::count_active_space_coordinator_threads(pool, Some(coordinator_chat_id)).await,
            )?;
        let rows = qco::list_space_coordinator_threads(
            pool,
            &qco::ListSpaceCoordinatorThreadsParams {
                coordinator_chat_id: Some(coordinator_chat_id),
                states: clean_states,
                row_limit: limit,
            },
        )
        .await
        .map_err(db)?;
        for r in rows {
            let digest = decode_digest(r.coordinator_digest.as_ref());
            let tainted = digest.as_ref().is_some_and(|d| d.tainted);
            let state =
                effective_coordinator_state(r.coordinator_state.as_deref(), r.pending_approvals);
            let mut branches = r.work_branches.clone();
            if !r.latest_pr_branch.is_empty() && !branches.contains(&r.latest_pr_branch) {
                branches.push(r.latest_pr_branch.clone());
            }
            let tier = match r.coordinator_tier.as_deref() {
                None | Some("") => COORDINATOR_TIER_AUTO.to_owned(),
                Some(t) => t.to_owned(),
            };
            out.threads.push(SpaceThreadSummary {
                chat_id: r.id,
                title: r.title,
                persona_id: r.persona_id,
                persona_name: r.persona_name,
                persona_color: r.persona_color,
                harness: r.harness,
                model: r.model,
                tier,
                coordinator_state: state,
                chat_state: r.state,
                brief: r.coordinator_brief.unwrap_or_default(),
                resolution_note: r.coordinator_resolution_note.unwrap_or_default(),
                tokens_used: r.tokens_used,
                token_budget_cap: r.token_budget_cap,
                budget_paused_reason: r.budget_paused_reason.unwrap_or_default(),
                repo_url: r.repo_url.unwrap_or_default(),
                branches,
                pr_url: r.latest_pr_url,
                pr_number: r.latest_pr_number,
                pr_state: r.latest_pr_state,
                pending_approvals: r.pending_approvals,
                tainted,
                digest,
                created_at: r.created_at,
                updated_at: r.updated_at,
            });
        }
        Ok(out)
    }

    /// A compact structured digest for a chat inside `space_id`, keeping raw
    /// transcripts out of the Coordinator's context while preserving taint
    /// provenance from any untrusted external reads performed by the child
    /// thread.
    pub async fn read_thread_digest(
        &self,
        ws: Uuid,
        user: Uuid,
        space_id: Uuid,
        chat_id: Uuid,
        include_diff_stats: bool,
        tail_messages: i32,
    ) -> Result<SpaceThreadDigest, AppError> {
        let tail_messages = tail_messages.clamp(0, MAX_DIGEST_TAIL_MESSAGES);
        let pool = &self.pool;
        let chat = qc::get_chat_session(pool, chat_id, ws)
            .await
            .map_err(db)?
            .filter(|c| c.created_by == user)
            .ok_or_else(AppError::not_found)?;
        if chat.space_id != Some(space_id) {
            return Err(AppError::not_found());
        }
        let tokens_used = one(qco::chat_total_tokens(pool, chat.id).await)?;
        let approvals = qco::list_pending_chat_approval_summaries(pool, Some(chat.id))
            .await
            .map_err(db)?;
        let mut taint_sources = qco::chat_taint_sources(pool, chat.id).await.map_err(db)?;
        let digest = decode_digest(chat.coordinator_digest.as_ref());
        if let Some(d) = &digest {
            for src in &d.taint_sources {
                if !taint_sources.contains(src) {
                    taint_sources.push(src.clone());
                }
            }
        }
        taint_sources.sort();
        let pending_list: Vec<ThreadApprovalSummary> = approvals
            .into_iter()
            .map(|a| ThreadApprovalSummary {
                kind: a.kind,
                id: a.id,
                summary: a.summary,
                created_at: a.created_at,
            })
            .collect();
        let mut out = SpaceThreadDigest {
            chat_id: chat.id,
            title: chat.title.clone(),
            coordinator_state: effective_coordinator_state(
                chat.coordinator_state.as_deref(),
                i32::try_from(pending_list.len()).unwrap_or(i32::MAX),
            ),
            chat_state: chat.state.clone(),
            tier: chat.coordinator_tier.clone().unwrap_or_default(),
            brief: chat.coordinator_brief.clone().unwrap_or_default(),
            resolution_note: chat.coordinator_resolution_note.clone().unwrap_or_default(),
            tokens_used,
            token_budget_cap: chat.token_budget_cap,
            budget_paused_reason: chat.budget_paused_reason.clone().unwrap_or_default(),
            branches: chat.work_branches.clone(),
            pr_url: String::new(),
            pr_number: 0,
            pr_state: String::new(),
            pending_approvals: pending_list,
            diff_stats: Vec::new(),
            tail_messages: Vec::new(),
            tainted: !taint_sources.is_empty(),
            taint_sources,
            updated_at: chat.updated_at,
            digest: None,
        };
        if let Some(d) = &digest {
            out.pr_url = d.pr_url.clone();
            out.pr_number = d.pr_number;
            out.pr_state = d.pr_state.clone();
        }
        out.digest = digest;
        if include_diff_stats {
            // ChatCodeReviews (code_review.sql).
            let reviews: Vec<(String, Option<String>, Option<String>, bool)> = sqlx::query_as(
                "SELECT repo_url, branch, head_sha, dirty FROM chat_code_reviews WHERE chat_id = $1 ORDER BY repo_url",
            )
            .bind(chat.id)
            .fetch_all(pool)
            .await
            .map_err(db)?;
            for (repo_url, branch, head_sha, dirty) in reviews {
                if let Some(b) = branch.as_deref().filter(|b| !b.is_empty())
                    && !out.branches.iter().any(|x| x == b)
                {
                    out.branches.push(b.to_owned());
                }
                out.diff_stats.push(ThreadDiffStat {
                    repo_url,
                    branch: branch.unwrap_or_default(),
                    head_sha: head_sha.unwrap_or_default(),
                    dirty,
                });
            }
        }
        if tail_messages > 0 {
            let mut msgs = qc::list_recent_chat_messages(
                pool,
                MAX_DIGEST_TAIL_MESSAGE_RUNES,
                chat.id,
                tail_messages,
            )
            .await
            .map_err(db)?;
            // Reverse newest-first into chronological order.
            msgs.reverse();
            out.tail_messages = msgs
                .into_iter()
                .map(|m| ThreadTailMessage {
                    seq: m.seq,
                    role: m.role,
                    persona: m.persona_name,
                    body: m.body_md,
                })
                .collect();
        }
        Ok(out)
    }

    /// Stages a Space-level memory convention from the Coordinator for the
    /// person to approve or reject into Space memory.
    #[allow(clippy::too_many_arguments)]
    pub async fn propose_space_memory(
        &self,
        ws: Uuid,
        user: Uuid,
        coordinator_chat_id: Uuid,
        run_id: Option<Uuid>,
        title: &str,
        fact: &str,
        why: &str,
    ) -> Result<SpaceMemoryProposal, AppError> {
        let (title, fact, why) = (title.trim(), fact.trim(), why.trim());
        if !(1..=MAX_MEMORY_PROPOSAL_TITLE_RUNES).contains(&rune_len(title)) {
            return Err(AppError::invalid(
                "title",
                format!("must be 1–{MAX_MEMORY_PROPOSAL_TITLE_RUNES} characters"),
            ));
        }
        if !(1..=MAX_MEMORY_PROPOSAL_FACT_RUNES).contains(&rune_len(fact)) {
            return Err(AppError::invalid(
                "fact",
                format!("must be 1–{MAX_MEMORY_PROPOSAL_FACT_RUNES} characters"),
            ));
        }
        if rune_len(why) > MAX_MEMORY_PROPOSAL_WHY_RUNES {
            return Err(AppError::invalid(
                "why",
                format!("must be at most {MAX_MEMORY_PROPOSAL_WHY_RUNES} characters"),
            ));
        }
        let guard = ingestguard::scan(Surface::Memory, &[title, fact, why]);
        if guard.blocked {
            return Err(AppError::invalid("fact", guard.error_message()));
        }
        let mut tx = self.pool.begin().await.map_err(db)?;
        let coord_chat = qc::get_chat_session(&mut *tx, coordinator_chat_id, ws)
            .await
            .map_err(db)?
            .filter(|c| c.created_by == user)
            .ok_or_else(AppError::not_found)?;
        let Some(space_id) = coord_chat.space_id else {
            return Err(AppError::conflict("this chat does not belong to a space"));
        };
        let sp = chat_spaces::get_chat_space(&mut *tx, space_id, ws, user)
            .await
            .map_err(db)?
            .ok_or_else(AppError::not_found)?;
        if sp.coordinator_chat_id != Some(coord_chat.id) {
            return Err(AppError::conflict(
                "only the space's active Coordinator chat may propose space memories",
            ));
        }
        let out = one(qco::create_space_memory_proposal(
            &mut *tx,
            &qco::CreateSpaceMemoryProposalParams {
                workspace_id: ws,
                space_id: sp.id,
                user_id: user,
                coordinator_chat_id: coord_chat.id,
                run_id,
                title: title.to_owned(),
                fact: fact.to_owned(),
                why: why.to_owned(),
            },
        )
        .await)?;
        tx.commit().await.map_err(db)?;
        Ok(out)
    }

    /// Proposals for a Space, optionally filtered by state.
    pub async fn list_space_memory_proposals(
        &self,
        ws: Uuid,
        user: Uuid,
        space_id: Uuid,
        state: &str,
        limit: i32,
    ) -> Result<Vec<SpaceMemoryProposal>, AppError> {
        let limit = if limit <= 0 { 50 } else { limit.min(100) };
        let state = state.trim();
        let st = if state.is_empty() {
            None
        } else if ["pending", "approved", "rejected"].contains(&state) {
            Some(state.to_owned())
        } else {
            return Err(AppError::invalid(
                "state",
                "must be pending, approved, or rejected",
            ));
        };
        let pool = &self.pool;
        if chat_spaces::get_chat_space(pool, space_id, ws, user)
            .await
            .map_err(db)?
            .is_none()
        {
            return Err(AppError::not_found());
        }
        qco::list_space_memory_proposals(
            pool,
            &qco::ListSpaceMemoryProposalsParams {
                space_id,
                workspace_id: ws,
                user_id: user,
                state: st,
                row_limit: limit,
            },
        )
        .await
        .map_err(db)
    }

    /// Approves (writing into Space memory through `memory`) or rejects a
    /// pending Space memory proposal.
    pub async fn decide_space_memory_proposal(
        &self,
        memory: &dyn SpaceMemorySaver,
        ws: Uuid,
        user: Uuid,
        space_id: Uuid,
        proposal_id: Uuid,
        approve: bool,
    ) -> Result<SpaceMemoryProposal, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let prop = qco::lock_space_memory_proposal(&mut *tx, proposal_id, space_id, ws, user)
            .await
            .map_err(db)?
            .ok_or_else(AppError::not_found)?;
        if prop.state != "pending" {
            return Err(AppError::conflict(format!(
                "this space memory proposal has already been {}",
                prop.state
            )));
        }
        if !approve {
            let out =
                one(qco::decide_space_memory_proposal(&mut *tx, "rejected", None, prop.id).await)?;
            tx.commit().await.map_err(db)?;
            return Ok(out);
        }
        let mut body = prop.fact.clone();
        if !prop.why.is_empty() {
            body.push_str("\n\nWhy: ");
            body.push_str(&prop.why);
        }
        let saved = memory
            .save_space_memory(
                &mut tx,
                &SpaceMemoryInput {
                    workspace_id: ws,
                    user_id: user,
                    space_id,
                    title: prop.title.clone(),
                    summary: clip_runes(&prop.fact, 240),
                    body,
                    memory_type: "project".to_owned(),
                    tags: vec!["space-coordinator".to_owned()],
                    source_label: "space_coordinator".to_owned(),
                    source_chat_id: prop.coordinator_chat_id,
                    source_run_id: prop.run_id,
                },
            )
            .await?;
        let out =
            one(
                qco::decide_space_memory_proposal(&mut *tx, "approved", Some(saved), prop.id).await,
            )?;
        tx.commit().await.map_err(db)?;
        Ok(out)
    }

    /// Lets the person unblock a `paused_budget` child thread by granting
    /// additional tokens (or uncapping) or stopping it into review/resolved.
    pub async fn decide_paused_budget_thread(
        &self,
        ws: Uuid,
        user: Uuid,
        space_id: Uuid,
        chat_id: Uuid,
        input: BudgetDecisionInput,
    ) -> Result<ChatSession, AppError> {
        let action = input.action.trim().to_lowercase();
        if action != "continue" && action != "stop" {
            return Err(AppError::invalid("action", "must be 'continue' or 'stop'"));
        }
        if action == "continue" && !input.uncap && input.add_tokens < 0 {
            return Err(AppError::invalid("add_tokens", "must be positive"));
        }
        let resume_msg = input.message.trim().to_owned();

        let mut tx = self.pool.begin().await.map_err(db)?;
        let chat = lock_chat(&mut tx, ws, user, chat_id).await?;
        if chat.space_id != Some(space_id) || chat.parent_coordinator_chat_id.is_none() {
            return Err(AppError::not_found());
        }
        if chat.coordinator_state.as_deref() != Some(COORDINATOR_STATE_PAUSED_BUDGET) {
            return Err(AppError::conflict(
                "this child thread is not paused on its budget",
            ));
        }
        let mut out;
        if action == "stop" {
            let next_state = if input.resolve {
                COORDINATOR_STATE_RESOLVED
            } else {
                COORDINATOR_STATE_READY_FOR_REVIEW
            };
            out = one(qco::update_chat_session_budget_cap(
                &mut *tx,
                false,
                chat.token_budget_cap,
                Some(next_state),
                chat.id,
            )
            .await)?;
        } else {
            // Continue: raise cap above current spend (or uncap) and clear pause state.
            let mut next_cap = None;
            if !input.uncap {
                let used = one(qco::chat_total_tokens(&mut *tx, chat.id).await)?;
                let add = if input.add_tokens <= 0 {
                    DEFAULT_BUDGET_CONTINUE_TOKENS
                } else {
                    input.add_tokens
                };
                let base = chat.token_budget_cap.map_or(used, |cap| used.max(cap));
                next_cap = Some(base + add);
            }
            let next_state = if resume_msg.is_empty() {
                COORDINATOR_STATE_READY_FOR_REVIEW
            } else {
                COORDINATOR_STATE_WORKING
            };
            out = one(qco::update_chat_session_budget_cap(
                &mut *tx,
                input.uncap,
                next_cap,
                Some(next_state),
                chat.id,
            )
            .await)?;
        }
        tx.commit().await.map_err(db)?;
        if action == "continue" && !resume_msg.is_empty() {
            self.post_chat_message(
                ws,
                user,
                chat_id,
                ChatMessageInput {
                    body: resume_msg,
                    ..ChatMessageInput::default()
                },
            )
            .await?;
            if let Ok(Some(latest)) = qc::get_chat_session(&self.pool, chat_id, ws).await {
                out = latest;
            }
        }
        Ok(out)
    }

    /// Applies a space input's coordinator settings: creates the pinned
    /// Coordinator chat when enabling, unpins it when disabling, and stores
    /// the tier, thread budget and parallelism.
    pub(super) async fn enable_or_update_space_coordinator(
        &self,
        conn: &mut PgConnection,
        ws: Uuid,
        user: Uuid,
        sp: ChatSpace,
        input: &SpaceInput,
    ) -> Result<ChatSpace, AppError> {
        let wants_change = input.coordinator_enabled.is_some()
            || input.coordinator_default_tier.is_some()
            || input.coordinator_thread_budget_tokens.is_some()
            || input.clear_coordinator_thread_budget
            || input.coordinator_max_parallel.is_some();
        if !wants_change {
            return Ok(sp);
        }
        let mut coord_chat_id = None;
        let mut clear_coord = false;
        if let Some(enabled) = input.coordinator_enabled {
            if !enabled {
                clear_coord = true;
            } else if sp.coordinator_chat_id.is_none() {
                let (coord_chat, _) = self
                    .start_chat_with_message(
                        conn,
                        ws,
                        user,
                        ChatInput {
                            title: format!("{} Coordinator", sp.name),
                            space_id: Some(sp.id),
                            persona_id: sp.persona_id,
                            no_repo: true,
                            ..ChatInput::default()
                        },
                    )
                    .await?;
                coord_chat_id = Some(coord_chat.id);
            }
        }
        let mut tier = None;
        if let Some(raw) = &input.coordinator_default_tier {
            let t = normalize_coordinator_tier(raw)?;
            if !t.is_empty() {
                tier = Some(t);
            }
        }
        one(qco::set_chat_space_coordinator(
            conn,
            &qco::SetChatSpaceCoordinatorParams {
                id: sp.id,
                workspace_id: ws,
                user_id: user,
                clear_coordinator: clear_coord,
                coordinator_chat_id: coord_chat_id,
                coordinator_default_tier: tier,
                clear_budget: input.clear_coordinator_thread_budget,
                coordinator_thread_budget_tokens: input.coordinator_thread_budget_tokens,
                coordinator_max_parallel: input.coordinator_max_parallel,
            },
        )
        .await)
    }
}

/// Reconciles a child thread's `coordinator_state` with its live pending
/// approval count. Call inside or right after any transaction that creates or
/// resolves an approval on a chat.
pub async fn sync_coordinator_child_state(
    conn: &mut PgConnection,
    chat_id: Uuid,
) -> Result<(), AppError> {
    let Some(chat) = qc::lock_chat_session_by_id(&mut *conn, chat_id)
        .await
        .map_err(db)?
    else {
        return Ok(());
    };
    if chat.parent_coordinator_chat_id.is_none() {
        return Ok(());
    }
    let cur = chat.coordinator_state.as_deref().unwrap_or_default();
    if cur == COORDINATOR_STATE_PAUSED_BUDGET {
        return Ok(());
    }
    let pending = one(qco::count_pending_chat_approvals(&mut *conn, Some(chat.id)).await)?;
    let next = if pending > 0 {
        COORDINATOR_STATE_WAITING_ON_YOU
    } else if cur == COORDINATOR_STATE_WAITING_ON_YOU {
        if chat.state == "running" {
            COORDINATOR_STATE_WORKING
        } else {
            COORDINATOR_STATE_READY_FOR_REVIEW
        }
    } else {
        return Ok(());
    };
    if next == cur {
        return Ok(());
    }
    one(qco::update_chat_session_coordinator_state(
        &mut *conn,
        &qco::UpdateChatSessionCoordinatorStateParams {
            id: chat.id,
            coordinator_state: Some(next.to_owned()),
            ..Default::default()
        },
    )
    .await)?;
    Ok(())
}

/// Updates a child thread's deterministic completion digest and enforces
/// post-turn soft token budget caps and rate-limit pauses. Child completion
/// stays silent (it never auto-wakes the Coordinator). Returns `true` when
/// the thread transitioned to `paused_budget` (callers should hold
/// steers/follow-ups rather than starting another turn).
pub async fn record_coordinator_child_turn_finish(
    conn: &mut PgConnection,
    chat: &ChatSession,
    input: &CoordinatorTurnFinishInput,
) -> Result<bool, AppError> {
    if chat.parent_coordinator_chat_id.is_none() {
        return Ok(false);
    }
    let total_tokens = one(qco::chat_total_tokens(&mut *conn, chat.id).await)?;
    let pending = one(qco::count_pending_chat_approvals(&mut *conn, Some(chat.id)).await)?;
    let taint_sources = qco::chat_taint_sources(&mut *conn, chat.id)
        .await
        .map_err(db)?;

    let mut files_changed: Vec<String> = Vec::new();
    if input.code_changes.len() > 2 {
        #[derive(Deserialize)]
        struct Change {
            path: Option<String>,
            file: Option<String>,
        }
        if let Ok(changes) = serde_json::from_slice::<Vec<Change>>(&input.code_changes) {
            for ch in changes {
                let p = match ch.path.filter(|p| !p.is_empty()) {
                    Some(p) => p,
                    None => ch.file.unwrap_or_default(),
                };
                if !p.is_empty() && !files_changed.contains(&p) {
                    files_changed.push(p);
                }
            }
        }
    }
    let mut branches = chat.work_branches.clone();
    for b in &input.branches {
        if !b.is_empty() && !branches.contains(b) {
            branches.push(b.clone());
        }
    }
    let (mut pr_url, mut pr_state, mut pr_number) = (String::new(), String::new(), 0);
    // ChatPushRequests (code_review.sql): a failed read just leaves the PR out.
    if let Ok(prs) = sqlx::query_as::<_, PushRequest>(
        "SELECT * FROM (
           SELECT * FROM push_requests WHERE chat_id = $1
           ORDER BY (state IN ('staging', 'pending', 'pushing')) DESC, created_at DESC LIMIT 20
         ) r ORDER BY created_at, id",
    )
    .bind(chat.id)
    .fetch_all(&mut *conn)
    .await
        && let Some(latest) = prs.last()
    {
        pr_url = latest.pr_url.clone().unwrap_or_default();
        pr_state = latest.pr_state.clone().unwrap_or_default();
        pr_number = latest.pr_number.unwrap_or_default();
        if !latest.branch.is_empty() && !branches.contains(&latest.branch) {
            branches.push(latest.branch.clone());
        }
    }

    let mut outcome = if input.replied { "completed" } else { "failed" };
    let mut pause_reason: Option<&str> = None;
    let next_state = if input.usage_limited {
        pause_reason = Some(BUDGET_PAUSE_REASON_RATE_LIMIT);
        outcome = "rate_limited";
        COORDINATOR_STATE_PAUSED_BUDGET
    } else if chat.token_budget_cap.is_some_and(|cap| total_tokens >= cap) {
        pause_reason = Some(BUDGET_PAUSE_REASON_TOKEN_CAP);
        outcome = "paused_budget";
        COORDINATOR_STATE_PAUSED_BUDGET
    } else if pending > 0 {
        outcome = "waiting_on_you";
        COORDINATOR_STATE_WAITING_ON_YOU
    } else {
        COORDINATOR_STATE_READY_FOR_REVIEW
    };

    let mut summary_src = input.reply.trim();
    if summary_src.is_empty() {
        summary_src = input.error_body.trim();
    }
    let digest = CoordinatorDigest {
        outcome: outcome.to_owned(),
        summary: clip_runes(summary_src, MAX_DIGEST_SUMMARY_RUNES),
        files_changed,
        branches,
        pr_url,
        pr_number,
        pr_state,
        pending_approvals: pending,
        tokens_used: total_tokens,
        token_budget_cap: chat.token_budget_cap,
        budget_paused_reason: pause_reason.unwrap_or_default().to_owned(),
        tainted: !taint_sources.is_empty(),
        taint_sources,
        updated_at: Utc::now(),
    };
    let raw = serde_json::to_value(&digest).map_err(AppError::internal)?;
    one(qco::update_chat_session_coordinator_digest(
        &mut *conn,
        Some(next_state),
        Some(&raw),
        pause_reason,
        chat.id,
    )
    .await)?;
    Ok(next_state == COORDINATOR_STATE_PAUSED_BUDGET)
}

#[cfg(test)]
#[path = "coordinator_tests.rs"]
mod tests;
