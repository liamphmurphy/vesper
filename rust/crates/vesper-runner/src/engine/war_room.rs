//! War Room deliberation runner. Port of `server/internal/runner/war_room.go`,
//! together with the narrow Postgres session/entry/synthesis operations from
//! `server/internal/warroom` (`ClaimQueuedSession`, `RecoverStuckSessions`,
//! `RunDeliberation`, `CreateSession`, `EnqueueDeliberation`, `GetSession`) so
//! deliberations execute end-to-end against Postgres without waiting for the
//! full `warroom` HTTP/decision-ledger service to be ported.
//!
//! Partial port note:
//! - `war_room.updated` ephemeral SSE notifications will be emitted once
//!   [`super::stream::EventPublisher`] exposes a generic ephemeral publisher.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use futures_util::future::join_all;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgPool;
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::agentdef::{
    HARNESS_ANTIGRAVITY, HARNESS_CLAUDE_CODE, HARNESS_CODEX, HARNESS_LOCAL, OPTION_NO_TOOLS,
    Resolved,
};
use vesper_harness::core::{Turn, Usage, Workspace};
use vesper_harness::registry::for_configured;

use super::backend::{ExecSpec, Process};
use super::chat_suggestions::read_toolless_session_turn;
use super::execution::{Ctx, db};
use super::prepare::{harness_key, turn_wrapper};
use super::runner_lifecycle::{Runner, TOKEN_ENV};
use super::runner_start::has_secret;
use crate::chatmodels::{Catalog, key_secret, local_models_from_pool};
use crate::localmodel::{ChatCompletionRequest, ChatMessage, Client, Service as LocalModelService};

/// Caps concurrent War Room deliberations per runner.
const MAX_CONCURRENT_WAR_ROOMS: i32 = 2;
/// Bounds a single persona turn (blind, red-team, or synthesis).
const WAR_ROOM_TURN_TIMEOUT: Duration = Duration::from_secs(4 * 60);

pub const STATUS_DRAFT: &str = "draft";
pub const STATUS_QUEUED: &str = "queued";
pub const STATUS_BLIND_RUNNING: &str = "blind_running";
pub const STATUS_RED_TEAM_RUNNING: &str = "red_team_running";
pub const STATUS_SYNTHESIZING: &str = "synthesizing";
pub const STATUS_READY: &str = "ready";
pub const STATUS_FAILED: &str = "failed";

pub const PHASE_BLIND: &str = "blind";
pub const PHASE_RED_TEAM: &str = "red_team";
pub const PHASE_SYNTHESIZE: &str = "synthesize";
pub const PHASE_ALL: &str = "all";

pub const MIN_PERSONAS: usize = 2;
pub const MAX_PERSONAS: usize = 6;

const EPHEMERAL_COLORS: [&str; 6] = [
    "#6366f1", "#ec4899", "#14b8a6", "#f59e0b", "#8b5cf6", "#ef4444",
];

const SESSION_SELECT_COLS: &str = "id, workspace_id, user_id, space_id, title, prompt, context_summary, \
    linked_paths, repo_url, status, requested_phase, default_model, persona_models_json, \
    persona_ids, ephemeral_personas_json, synthesis_json, error_message, created_at, updated_at";

const ENTRY_SELECT_COLS: &str = "id, session_id, workspace_id, persona_id, persona_name, persona_color, \
    persona_role, phase, target_entry_id, target_persona, stance, \
    confidence_pct, summary, body_markdown, assumptions, risks, \
    model_used, latency_ms, created_at";

/// Snapshot of a persona participating in a War Room (Go `warroom.PersonaProfile`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersonaProfile {
    #[serde(default)]
    pub id: Uuid,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub instructions: String,
    #[serde(default)]
    pub model: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub ephemeral: bool,
}

fn is_false(v: &bool) -> bool {
    !*v
}

/// Session-scoped temporary persona input (Go `warroom.EphemeralPersonaInput`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EphemeralPersonaInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<Uuid>,
    pub name: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub instructions: String,
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub model: String,
}

/// Input to create a draft War Room session (Go `warroom.CreateSessionInput`).
#[derive(Clone, Debug, Default)]
pub struct CreateSessionInput {
    pub space_id: Option<Uuid>,
    pub title: String,
    pub prompt: String,
    pub context_summary: String,
    pub linked_paths: Vec<String>,
    pub repo_url: String,
    pub default_model: String,
    pub persona_models: HashMap<String, String>,
    pub persona_ids: Vec<Uuid>,
    pub ephemeral_personas: Vec<EphemeralPersonaInput>,
}

/// One candidate option in the War Room synthesis matrix (Go `warroom.TradeoffRow`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TradeoffRow {
    #[serde(default)]
    pub option: String,
    #[serde(default)]
    pub upside: String,
    #[serde(default)]
    pub downside: String,
    #[serde(default)]
    pub reversible: bool,
    #[serde(default)]
    pub time_to_signal: String,
}

/// A minority or critical objection raised during deliberation (Go `warroom.DissentItem`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DissentItem {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub persona_id: Option<Uuid>,
    #[serde(default)]
    pub persona_name: String,
    #[serde(default)]
    pub persona_color: String,
    #[serde(default)]
    pub stance: String,
    #[serde(default)]
    pub confidence_pct: i32,
    #[serde(default)]
    pub objection: String,
    #[serde(default)]
    pub key_risk: String,
}

/// Structured Phase 3 synthesis stored on a War Room session (Go `warroom.Synthesis`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Synthesis {
    #[serde(default)]
    pub recommended_bet: String,
    #[serde(default)]
    pub recommended_confidence_pct: i32,
    #[serde(default)]
    pub consensus_points: Vec<String>,
    #[serde(default)]
    pub tradeoff_matrix: Vec<TradeoffRow>,
    #[serde(default)]
    pub dissent_register: Vec<DissentItem>,
    #[serde(default)]
    pub suggested_kill_criteria: Vec<String>,
    #[serde(default)]
    pub summary_markdown: String,
}

/// A War Room deliberation session (Go `warroom.Session`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WarRoomSession {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub space_id: Option<Uuid>,
    pub title: String,
    pub prompt: String,
    pub context_summary: String,
    pub linked_paths: Vec<String>,
    pub repo_url: String,
    pub status: String,
    pub requested_phase: String,
    pub default_model: String,
    pub persona_models: HashMap<String, String>,
    pub persona_ids: Vec<Uuid>,
    pub ephemeral_personas: Vec<PersonaProfile>,
    pub personas: Vec<PersonaProfile>,
    pub synthesis: Option<Synthesis>,
    pub error_message: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// A single blind position paper or red-team critique (Go `warroom.Entry`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct WarRoomEntry {
    pub id: Uuid,
    pub session_id: Uuid,
    pub workspace_id: Uuid,
    pub persona_id: Option<Uuid>,
    pub persona_name: String,
    pub persona_color: String,
    pub persona_role: String,
    pub phase: String,
    pub target_entry_id: Option<Uuid>,
    pub target_persona: String,
    pub stance: String,
    pub confidence_pct: i32,
    pub summary: String,
    pub body_markdown: String,
    pub assumptions: Vec<String>,
    pub risks: Vec<String>,
    pub model_used: String,
    pub latency_ms: i32,
    pub created_at: DateTime<Utc>,
}

/// Session bundled with its resolved personas and entries (Go `warroom.SessionDetail`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WarRoomSessionDetail {
    pub session: WarRoomSession,
    pub personas: Vec<PersonaProfile>,
    pub blind_entries: Vec<WarRoomEntry>,
    pub red_team_entries: Vec<WarRoomEntry>,
}

/// Input to one persona deliberation turn (Go `warroom.PersonaPromptRequest`).
/// In `PHASE_BLIND`, `sibling_entries`, `all_blind_entries`, and
/// `all_red_team_entries` are strictly empty so no persona sees another's blind
/// position paper.
#[derive(Clone, Debug, Default)]
pub struct PersonaPromptRequest {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub session_id: Uuid,
    pub phase: String,
    pub persona: PersonaProfile,
    pub title: String,
    pub prompt: String,
    pub context_summary: String,
    pub sibling_entries: Vec<WarRoomEntry>,
    pub all_blind_entries: Vec<WarRoomEntry>,
    pub all_red_team_entries: Vec<WarRoomEntry>,
}

/// Structured analytical output returned by a persona turn (Go
/// `warroom.PersonaPromptResponse`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersonaPromptResponse {
    #[serde(default)]
    pub stance: String,
    #[serde(default)]
    pub confidence_pct: i32,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub body_markdown: String,
    #[serde(default)]
    pub assumptions: Vec<String>,
    #[serde(default)]
    pub risks: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_entry_id: Option<Uuid>,
    #[serde(default)]
    pub target_persona: String,
    #[serde(default)]
    pub model_used: String,
    #[serde(default)]
    pub consensus_points: Vec<String>,
    #[serde(default)]
    pub tradeoff_matrix: Vec<TradeoffRow>,
    #[serde(default)]
    pub suggested_kill_criteria: Vec<String>,
}

#[derive(sqlx::FromRow)]
struct RawSessionRow {
    id: Uuid,
    workspace_id: Uuid,
    user_id: Uuid,
    space_id: Option<Uuid>,
    title: String,
    prompt: String,
    context_summary: String,
    linked_paths: Vec<String>,
    repo_url: String,
    status: String,
    requested_phase: String,
    default_model: String,
    persona_models_json: Value,
    persona_ids: Vec<Uuid>,
    ephemeral_personas_json: Value,
    synthesis_json: Value,
    error_message: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl RawSessionRow {
    fn into_session(self) -> WarRoomSession {
        let persona_models =
            serde_json::from_value::<HashMap<String, String>>(self.persona_models_json)
                .map(clean_persona_models)
                .unwrap_or_default();

        let mut ephemeral_personas =
            serde_json::from_value::<Vec<PersonaProfile>>(self.ephemeral_personas_json)
                .unwrap_or_default();
        for ep in &mut ephemeral_personas {
            ep.ephemeral = true;
            if ep.id.is_nil() {
                ep.id = Uuid::new_v4();
            }
        }

        let synthesis = serde_json::from_value::<Synthesis>(self.synthesis_json)
            .ok()
            .filter(|s| !s.recommended_bet.is_empty() || !s.summary_markdown.is_empty());

        WarRoomSession {
            id: self.id,
            workspace_id: self.workspace_id,
            user_id: self.user_id,
            space_id: self.space_id,
            title: self.title,
            prompt: self.prompt,
            context_summary: self.context_summary,
            linked_paths: self.linked_paths,
            repo_url: self.repo_url,
            status: self.status,
            requested_phase: self.requested_phase,
            default_model: self.default_model,
            persona_models,
            persona_ids: self.persona_ids,
            ephemeral_personas,
            personas: Vec::new(),
            synthesis,
            error_message: self.error_message,
            created_at: self.created_at,
            updated_at: self.updated_at,
        }
    }
}

/// Splits a War Room model spec (`"harness:model"`, e.g. `"claude-code:..."`,
/// `"claude_code:..."`, `"codex:..."`, `"antigravity:..."`, `"local:..."`) into
/// its harness and model ID. Empty, `"default"`, or `"auto"` return `("", "")`.
/// A bare model name without a known harness prefix returns `("", trimmed)`.
pub fn parse_model_spec(raw: &str) -> (String, String) {
    let s = raw.trim();
    if s.is_empty() || s.eq_ignore_ascii_case("default") || s.eq_ignore_ascii_case("auto") {
        return (String::new(), String::new());
    }
    if let Some((prefix, rest)) = s.split_once(':')
        && !prefix.is_empty()
    {
        let p = prefix.trim().to_ascii_lowercase();
        let rest = rest.trim().to_string();
        match p.as_str() {
            "claude_code" | "claude-code" => return (HARNESS_CLAUDE_CODE.to_string(), rest),
            "codex" | "antigravity" | "local" => return (p, rest),
            _ => {}
        }
    }
    (String::new(), s.to_string())
}

/// Formats a `(harness, model)` pair as `"harness:model"`.
pub fn format_model_spec(harness_name: &str, model_id: &str) -> String {
    let h = harness_name.trim().to_ascii_lowercase();
    let m = model_id.trim();
    if h.is_empty()
        || m.is_empty()
        || m.eq_ignore_ascii_case("auto")
        || m.eq_ignore_ascii_case("default")
    {
        return String::new();
    }
    let prefix = format!("{h}:");
    if m.to_ascii_lowercase().starts_with(&prefix) {
        return m.to_string();
    }
    format!("{h}:{m}")
}

fn clean_persona_models(in_map: HashMap<String, String>) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for (k, v) in in_map {
        let id = k.trim();
        let spec = v.trim();
        if id.is_empty()
            || spec.is_empty()
            || spec.eq_ignore_ascii_case("default")
            || spec.eq_ignore_ascii_case("auto")
        {
            continue;
        }
        out.insert(id.to_string(), spec.to_string());
    }
    out
}

fn clean_string_slice(in_slice: &[String]) -> Vec<String> {
    in_slice
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect()
}

fn dedupe_uuids(in_ids: &[Uuid]) -> Vec<Uuid> {
    let mut out = Vec::with_capacity(in_ids.len());
    let mut seen = HashSet::with_capacity(in_ids.len());
    for &id in in_ids {
        if !id.is_nil() && seen.insert(id) {
            out.push(id);
        }
    }
    out
}

fn normalize_ephemeral_personas(
    inputs: &[EphemeralPersonaInput],
) -> Result<Vec<PersonaProfile>, AppError> {
    let mut out = Vec::with_capacity(inputs.len());
    for (i, inp) in inputs.iter().enumerate() {
        let name = inp.name.trim();
        if name.is_empty() {
            return Err(AppError::invalid(
                "ephemeral_personas",
                "persona name is required",
            ));
        }
        let id = inp.id.filter(|u| !u.is_nil()).unwrap_or_else(Uuid::new_v4);
        let color = if inp.color.trim().is_empty() {
            EPHEMERAL_COLORS[i % EPHEMERAL_COLORS.len()].to_string()
        } else {
            inp.color.trim().to_string()
        };
        out.push(PersonaProfile {
            id,
            name: name.to_string(),
            color,
            role: inp.role.trim().to_string(),
            instructions: inp.instructions.trim().to_string(),
            model: inp.model.trim().to_string(),
            ephemeral: true,
        });
    }
    Ok(out)
}

fn apply_session_models(
    sess: &WarRoomSession,
    profiles: Vec<PersonaProfile>,
) -> Vec<PersonaProfile> {
    let default_model = sess.default_model.trim();
    profiles
        .into_iter()
        .map(|mut p| {
            if !p.ephemeral
                && let Some(ov) = sess.persona_models.get(&p.id.to_string())
                && !ov.trim().is_empty()
            {
                p.model = ov.trim().to_string();
            }
            if p.model.trim().is_empty() && !default_model.is_empty() {
                p.model = default_model.to_string();
            }
            p
        })
        .collect()
}

/// Creates a new draft War Room session (Go `warroom.Service.CreateSession`).
pub async fn create_war_room_session(
    pool: &PgPool,
    ws: Uuid,
    user_id: Uuid,
    input: CreateSessionInput,
) -> Result<WarRoomSession, AppError> {
    let title = input.title.trim();
    if title.is_empty() {
        return Err(AppError::invalid("title", "is required"));
    }
    let prompt = input.prompt.trim();
    if prompt.is_empty() {
        return Err(AppError::invalid("prompt", "is required"));
    }
    let persona_ids = dedupe_uuids(&input.persona_ids);
    let ephemerals = normalize_ephemeral_personas(&input.ephemeral_personas)?;
    let total = persona_ids.len() + ephemerals.len();
    if total < MIN_PERSONAS {
        return Err(AppError::invalid(
            "persona_ids",
            format!("select or generate at least {MIN_PERSONAS} personas"),
        ));
    }
    if total > MAX_PERSONAS {
        return Err(AppError::invalid(
            "persona_ids",
            format!("select or generate at most {MAX_PERSONAS} personas"),
        ));
    }

    let saved_profiles = load_personas(pool, ws, user_id, &persona_ids).await?;
    if saved_profiles.len() != persona_ids.len() {
        return Err(AppError::invalid(
            "persona_ids",
            "one or more selected personas were not found",
        ));
    }

    let ephemerals_json =
        serde_json::to_value(&ephemerals).map_err(|e| AppError::internal(e.to_string()))?;
    let persona_models = clean_persona_models(input.persona_models);
    let persona_models_json =
        serde_json::to_value(&persona_models).map_err(|e| AppError::internal(e.to_string()))?;
    let default_model = {
        let d = input.default_model.trim();
        if d.eq_ignore_ascii_case("default") || d.eq_ignore_ascii_case("auto") {
            String::new()
        } else {
            d.to_string()
        }
    };
    let linked_paths = clean_string_slice(&input.linked_paths);

    let sql = format!(
        "INSERT INTO war_room_sessions (
            workspace_id, user_id, space_id, title, prompt, context_summary,
            linked_paths, repo_url, status, requested_phase, default_model, persona_models_json,
            persona_ids, ephemeral_personas_json
         ) VALUES (
            $1, $2, $3, $4, $5, $6,
            $7, $8, $9, '', $10, $11,
            $12, $13
         ) RETURNING {SESSION_SELECT_COLS}"
    );
    let row: RawSessionRow = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(ws)
        .bind(user_id)
        .bind(input.space_id)
        .bind(title)
        .bind(prompt)
        .bind(input.context_summary.trim())
        .bind(&linked_paths)
        .bind(input.repo_url.trim())
        .bind(STATUS_DRAFT)
        .bind(&default_model)
        .bind(&persona_models_json)
        .bind(&persona_ids)
        .bind(&ephemerals_json)
        .fetch_one(pool)
        .await
        .map_err(db)?;

    let mut sess = row.into_session();
    let mut combined = saved_profiles;
    combined.extend(sess.ephemeral_personas.clone());
    sess.personas = apply_session_models(&sess, combined);
    Ok(sess)
}

/// Validates and queues a War Room session for runner execution (Go
/// `warroom.Service.EnqueueDeliberation`).
pub async fn enqueue_war_room_deliberation(
    pool: &PgPool,
    ws: Uuid,
    user_id: Uuid,
    session_id: Uuid,
    phase: &str,
) -> Result<WarRoomSessionDetail, AppError> {
    let norm_phase = normalize_phase(phase)?;
    let sess = get_session_row(pool, ws, user_id, session_id).await?;
    if sess.persona_ids.len() + sess.ephemeral_personas.len() < MIN_PERSONAS {
        return Err(AppError::invalid(
            "persona_ids",
            format!("session requires at least {MIN_PERSONAS} personas"),
        ));
    }
    if norm_phase == PHASE_RED_TEAM || norm_phase == PHASE_SYNTHESIZE {
        let blind = list_entries(pool, ws, sess.id, Some(PHASE_BLIND)).await?;
        if norm_phase == PHASE_RED_TEAM && blind.len() < MIN_PERSONAS {
            return Err(AppError::conflict(format!(
                "run the blind phase first; at least {MIN_PERSONAS} blind entries are required for red-team cross-examination"
            )));
        }
        if norm_phase == PHASE_SYNTHESIZE && blind.is_empty() {
            return Err(AppError::conflict(
                "run the blind phase before synthesizing",
            ));
        }
    }
    sqlx::query(
        "UPDATE war_room_sessions
         SET status = $4, requested_phase = $5, error_message = '', updated_at = now()
         WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
    )
    .bind(session_id)
    .bind(ws)
    .bind(user_id)
    .bind(STATUS_QUEUED)
    .bind(norm_phase)
    .execute(pool)
    .await
    .map_err(db)?;

    get_war_room_session(pool, ws, user_id, session_id).await
}

/// Loads a War Room session with its personas and blind/red-team entries (Go
/// `warroom.Service.GetSession`).
pub async fn get_war_room_session(
    pool: &PgPool,
    ws: Uuid,
    user_id: Uuid,
    session_id: Uuid,
) -> Result<WarRoomSessionDetail, AppError> {
    let mut sess = get_session_row(pool, ws, user_id, session_id).await?;
    let saved_profiles = load_personas(pool, ws, user_id, &sess.persona_ids).await?;
    let mut combined = saved_profiles;
    combined.extend(sess.ephemeral_personas.clone());
    let profiles = apply_session_models(&sess, combined);
    sess.personas.clone_from(&profiles);

    let entries = list_entries(pool, ws, session_id, None).await?;
    let mut blind_entries = Vec::new();
    let mut red_team_entries = Vec::new();
    for e in entries {
        match e.phase.as_str() {
            PHASE_BLIND => blind_entries.push(e),
            PHASE_RED_TEAM => red_team_entries.push(e),
            _ => {}
        }
    }
    Ok(WarRoomSessionDetail {
        session: sess,
        personas: profiles,
        blind_entries,
        red_team_entries,
    })
}

fn normalize_phase(phase: &str) -> Result<&'static str, AppError> {
    match phase.trim().to_ascii_lowercase().as_str() {
        "" | PHASE_ALL => Ok(PHASE_ALL),
        PHASE_BLIND => Ok(PHASE_BLIND),
        PHASE_RED_TEAM => Ok(PHASE_RED_TEAM),
        PHASE_SYNTHESIZE => Ok(PHASE_SYNTHESIZE),
        _ => Err(AppError::invalid(
            "phase",
            "must be all, blind, red_team, or synthesize",
        )),
    }
}

async fn claim_queued_session(pool: &PgPool) -> Result<Option<(WarRoomSession, String)>, AppError> {
    let mut tx = pool.begin().await.map_err(db)?;
    let sql = format!(
        "SELECT {SESSION_SELECT_COLS}
         FROM war_room_sessions
         WHERE status = $1
         ORDER BY updated_at ASC
         LIMIT 1
         FOR UPDATE SKIP LOCKED"
    );
    let row: Option<RawSessionRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(STATUS_QUEUED)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?;
    let Some(raw) = row else {
        return Ok(None);
    };
    let mut sess = raw.into_session();
    let phase = match sess.requested_phase.trim().to_ascii_lowercase().as_str() {
        "" => PHASE_ALL.to_string(),
        other => other.to_string(),
    };
    let next_status = match phase.as_str() {
        PHASE_RED_TEAM => STATUS_RED_TEAM_RUNNING,
        PHASE_SYNTHESIZE => STATUS_SYNTHESIZING,
        _ => STATUS_BLIND_RUNNING,
    };
    sqlx::query(
        "UPDATE war_room_sessions
         SET status = $2, requested_phase = '', error_message = '', updated_at = now()
         WHERE id = $1",
    )
    .bind(sess.id)
    .bind(next_status)
    .execute(&mut *tx)
    .await
    .map_err(db)?;
    tx.commit().await.map_err(db)?;

    sess.status = next_status.to_string();
    sess.requested_phase.clear();
    Ok(Some((sess, phase)))
}

async fn recover_stuck_sessions(pool: &PgPool) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE war_room_sessions
         SET status = $1,
             requested_phase = '',
             error_message = 'Runner restarted while deliberation was in progress. Re-run to continue.',
             updated_at = now()
         WHERE status IN ($2, $3, $4)",
    )
    .bind(STATUS_FAILED)
    .bind(STATUS_BLIND_RUNNING)
    .bind(STATUS_RED_TEAM_RUNNING)
    .bind(STATUS_SYNTHESIZING)
    .execute(pool)
    .await
    .map_err(db)?;
    Ok(())
}

async fn get_session_row(
    pool: &PgPool,
    ws: Uuid,
    user_id: Uuid,
    session_id: Uuid,
) -> Result<WarRoomSession, AppError> {
    let sql = format!(
        "SELECT {SESSION_SELECT_COLS}
         FROM war_room_sessions
         WHERE id = $1 AND workspace_id = $2 AND user_id = $3"
    );
    let row: Option<RawSessionRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(session_id)
        .bind(ws)
        .bind(user_id)
        .fetch_optional(pool)
        .await
        .map_err(db)?;
    row.map(RawSessionRow::into_session)
        .ok_or(AppError::NotFound)
}

async fn set_session_status(
    pool: &PgPool,
    ws: Uuid,
    user_id: Uuid,
    session_id: Uuid,
    status: &str,
    err_msg: &str,
) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE war_room_sessions
         SET status = $4, error_message = $5, updated_at = now()
         WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
    )
    .bind(session_id)
    .bind(ws)
    .bind(user_id)
    .bind(status)
    .bind(err_msg)
    .execute(pool)
    .await
    .map_err(db)?;
    Ok(())
}

async fn mark_session_failed(
    pool: &PgPool,
    ws: Uuid,
    user_id: Uuid,
    session_id: Uuid,
    cause: &AppError,
) {
    let _ = tokio::time::timeout(
        Duration::from_secs(5),
        set_session_status(
            pool,
            ws,
            user_id,
            session_id,
            STATUS_FAILED,
            &cause.to_string(),
        ),
    )
    .await;
}

#[derive(sqlx::FromRow)]
struct PersonaRow {
    id: Uuid,
    name: String,
    color: String,
    tone: String,
    custom_instructions: String,
    default_harness: String,
    default_model: String,
}

async fn load_personas(
    pool: &PgPool,
    ws: Uuid,
    user_id: Uuid,
    ids: &[Uuid],
) -> Result<Vec<PersonaProfile>, AppError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows: Vec<PersonaRow> = sqlx::query_as(
        "SELECT p.id, p.name, p.color,
                COALESCE(p.tone, '') AS tone,
                COALESCE(p.custom_instructions, '') AS custom_instructions,
                COALESCE(p.default_harness, '') AS default_harness,
                COALESCE(p.default_model, '') AS default_model
         FROM personas p
         WHERE p.workspace_id = $1 AND p.user_id = $2 AND p.id = ANY($3)",
    )
    .bind(ws)
    .bind(user_id)
    .bind(ids)
    .fetch_all(pool)
    .await
    .map_err(db)?;

    let mut by_id = HashMap::with_capacity(rows.len());
    for r in rows {
        let model = {
            let spec = format_model_spec(&r.default_harness, &r.default_model);
            if !spec.is_empty() {
                spec
            } else {
                let (h, m) = parse_model_spec(&r.default_model);
                if !h.is_empty() && !m.is_empty() {
                    format_model_spec(&h, &m)
                } else {
                    String::new()
                }
            }
        };
        by_id.insert(
            r.id,
            PersonaProfile {
                id: r.id,
                name: r.name,
                color: r.color,
                role: r.tone,
                instructions: r.custom_instructions,
                model,
                ephemeral: false,
            },
        );
    }

    let mut ordered = Vec::with_capacity(by_id.len());
    for id in ids {
        if let Some(p) = by_id.get(id) {
            ordered.push(p.clone());
        }
    }
    Ok(ordered)
}

async fn list_entries(
    pool: &PgPool,
    ws: Uuid,
    session_id: Uuid,
    phase: Option<&str>,
) -> Result<Vec<WarRoomEntry>, AppError> {
    match phase {
        None => {
            let sql = format!(
                "SELECT {ENTRY_SELECT_COLS}
                 FROM war_room_entries
                 WHERE session_id = $1 AND workspace_id = $2
                 ORDER BY created_at ASC, id ASC"
            );
            sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(session_id)
                .bind(ws)
                .fetch_all(pool)
                .await
                .map_err(db)
        }
        Some(p) => {
            let sql = format!(
                "SELECT {ENTRY_SELECT_COLS}
                 FROM war_room_entries
                 WHERE session_id = $1 AND workspace_id = $2 AND phase = $3
                 ORDER BY created_at ASC, id ASC"
            );
            sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(session_id)
                .bind(ws)
                .bind(p)
                .fetch_all(pool)
                .await
                .map_err(db)
        }
    }
}

async fn insert_entry(
    pool: &PgPool,
    ws: Uuid,
    session_id: Uuid,
    profile: &PersonaProfile,
    phase: &str,
    resp: &PersonaPromptResponse,
    latency_ms: i32,
) -> Result<WarRoomEntry, AppError> {
    let conf = resp.confidence_pct.clamp(0, 100);
    let assumptions = clean_string_slice(&resp.assumptions);
    let risks = clean_string_slice(&resp.risks);
    let model_used = if resp.model_used.trim().is_empty() {
        profile.model.as_str()
    } else {
        resp.model_used.trim()
    };
    let color = if profile.color.trim().is_empty() {
        "#6366f1"
    } else {
        profile.color.trim()
    };
    let persona_id = (!profile.ephemeral && !profile.id.is_nil()).then_some(profile.id);

    let sql = format!(
        "INSERT INTO war_room_entries (
            session_id, workspace_id, persona_id, persona_name, persona_color,
            persona_role, phase, target_entry_id, target_persona, stance,
            confidence_pct, summary, body_markdown, assumptions, risks,
            model_used, latency_ms
         ) VALUES (
            $1, $2, $3, $4, $5,
            $6, $7, $8, $9, $10,
            $11, $12, $13, $14, $15,
            $16, $17
         ) RETURNING {ENTRY_SELECT_COLS}"
    );
    sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(session_id)
        .bind(ws)
        .bind(persona_id)
        .bind(&profile.name)
        .bind(color)
        .bind(&profile.role)
        .bind(phase)
        .bind(resp.target_entry_id)
        .bind(resp.target_persona.trim())
        .bind(resp.stance.trim())
        .bind(conf)
        .bind(resp.summary.trim())
        .bind(&resp.body_markdown)
        .bind(&assumptions)
        .bind(&risks)
        .bind(model_used)
        .bind(latency_ms)
        .fetch_one(pool)
        .await
        .map_err(db)
}

impl Runner {
    /// Claims queued War Room deliberations and executes them on the
    /// configured harnesses (Claude Code, Codex, Antigravity, or Local).
    pub async fn tick_war_rooms(self: &Arc<Self>, ctx: &Ctx) {
        while self.war_rooms.fetch_add(1, Ordering::SeqCst) < MAX_CONCURRENT_WAR_ROOMS {
            match claim_queued_session(&self.pool).await {
                Ok(Some((sess, phase))) => {
                    self.wg.add();
                    let r = Arc::clone(self);
                    let ctx = ctx.clone();
                    tokio::spawn(async move {
                        r.run_war_room_session(&ctx, sess, &phase).await;
                        r.war_rooms.fetch_sub(1, Ordering::SeqCst);
                        r.wg.done();
                    });
                }
                Ok(None) => {
                    self.war_rooms.fetch_sub(1, Ordering::SeqCst);
                    return;
                }
                Err(err) => {
                    self.war_rooms.fetch_sub(1, Ordering::SeqCst);
                    if !ctx.is_cancelled() {
                        tracing::error!(%err, "claim war room session");
                    }
                    return;
                }
            }
        }
        self.war_rooms.fetch_sub(1, Ordering::SeqCst);
    }

    /// Whether any War Room deliberations are currently executing.
    pub fn war_rooms_in_flight(&self) -> bool {
        self.war_rooms.load(Ordering::SeqCst) > 0
    }

    /// Marks in-flight War Room sessions left behind by a crashed or restarted
    /// runner as failed so the user can inspect and re-run them.
    pub async fn recover_war_room_sessions(&self, ctx: &Ctx) {
        if let Err(err) = recover_stuck_sessions(&self.pool).await
            && !ctx.is_cancelled()
        {
            tracing::warn!(%err, "recover stuck war room sessions");
        }
    }

    async fn run_war_room_session(&self, ctx: &Ctx, sess: WarRoomSession, phase: &str) {
        match self
            .run_deliberation(ctx, sess.workspace_id, sess.user_id, sess.id, phase)
            .await
        {
            Ok(detail) => {
                tracing::info!(
                    session = %sess.id,
                    phase,
                    status = %detail.session.status,
                    "war room deliberation completed"
                );
            }
            Err(err) => {
                if !ctx.is_cancelled() {
                    tracing::warn!(session = %sess.id, phase, %err, "war room deliberation failed");
                }
            }
        }
    }

    async fn run_deliberation(
        &self,
        ctx: &Ctx,
        ws: Uuid,
        user_id: Uuid,
        session_id: Uuid,
        phase: &str,
    ) -> Result<WarRoomSessionDetail, AppError> {
        let norm_phase = normalize_phase(phase)?;
        let sess = get_session_row(&self.pool, ws, user_id, session_id).await?;
        if sess.persona_ids.len() + sess.ephemeral_personas.len() < MIN_PERSONAS {
            return Err(AppError::invalid(
                "persona_ids",
                format!("session requires at least {MIN_PERSONAS} personas"),
            ));
        }
        let saved_profiles = load_personas(&self.pool, ws, user_id, &sess.persona_ids).await?;
        let mut combined = saved_profiles;
        combined.extend(sess.ephemeral_personas.clone());
        let profiles = apply_session_models(&sess, combined);
        if profiles.len() < MIN_PERSONAS {
            return Err(AppError::conflict(format!(
                "fewer than {MIN_PERSONAS} active personas remain for this session"
            )));
        }

        let run_blind = norm_phase == PHASE_ALL || norm_phase == PHASE_BLIND;
        let run_red_team = norm_phase == PHASE_ALL || norm_phase == PHASE_RED_TEAM;
        let run_synthesize = norm_phase == PHASE_ALL || norm_phase == PHASE_SYNTHESIZE;

        if run_blind
            && let Err(err) = self
                .run_blind_phase(ctx, ws, user_id, &sess, &profiles, norm_phase == PHASE_ALL)
                .await
        {
            mark_session_failed(&self.pool, ws, user_id, session_id, &err).await;
            return Err(err);
        }
        if run_red_team
            && let Err(err) = self
                .run_red_team_phase(ctx, ws, user_id, &sess, &profiles)
                .await
        {
            mark_session_failed(&self.pool, ws, user_id, session_id, &err).await;
            return Err(err);
        }
        if run_synthesize {
            if let Err(err) = self
                .run_synthesize_phase(ctx, ws, user_id, &sess, &profiles)
                .await
            {
                mark_session_failed(&self.pool, ws, user_id, session_id, &err).await;
                return Err(err);
            }
        } else {
            set_session_status(&self.pool, ws, user_id, session_id, STATUS_READY, "").await?;
        }

        get_war_room_session(&self.pool, ws, user_id, session_id).await
    }

    async fn run_blind_phase(
        &self,
        ctx: &Ctx,
        ws: Uuid,
        user_id: Uuid,
        sess: &WarRoomSession,
        profiles: &[PersonaProfile],
        clear_red_team: bool,
    ) -> Result<(), AppError> {
        if ctx.is_cancelled() {
            return Err(AppError::internal("context canceled"));
        }
        set_session_status(&self.pool, ws, user_id, sess.id, STATUS_BLIND_RUNNING, "").await?;
        if clear_red_team {
            sqlx::query("DELETE FROM war_room_entries WHERE session_id = $1 AND workspace_id = $2")
                .bind(sess.id)
                .bind(ws)
                .execute(&self.pool)
                .await
                .map_err(db)?;
        } else {
            sqlx::query(
                "DELETE FROM war_room_entries WHERE session_id = $1 AND workspace_id = $2 AND phase = $3",
            )
            .bind(sess.id)
            .bind(ws)
            .bind(PHASE_BLIND)
            .execute(&self.pool)
            .await
            .map_err(db)?;
        }

        let sem = Arc::new(Semaphore::new(MAX_PERSONAS));
        let futs = profiles.iter().map(|prof| {
            let sem = Arc::clone(&sem);
            let prof = prof.clone();
            async move {
                let _permit = tokio::select! {
                    p = sem.acquire_owned() => match p {
                        Ok(p) => p,
                        Err(_) => return (prof, Err(AppError::internal("semaphore closed")), 0),
                    },
                    () = ctx.cancel.cancelled() => {
                        return (prof, Err(AppError::internal("context canceled")), 0);
                    }
                };
                if ctx.is_cancelled() {
                    return (prof, Err(AppError::internal("context canceled")), 0);
                }
                // STRICT BLIND ISOLATION: sibling_entries, all_blind_entries,
                // and all_red_team_entries MUST be empty in Phase 1.
                let req = PersonaPromptRequest {
                    workspace_id: ws,
                    user_id,
                    session_id: sess.id,
                    phase: PHASE_BLIND.to_string(),
                    persona: prof.clone(),
                    title: sess.title.clone(),
                    prompt: sess.prompt.clone(),
                    context_summary: sess.context_summary.clone(),
                    sibling_entries: Vec::new(),
                    all_blind_entries: Vec::new(),
                    all_red_team_entries: Vec::new(),
                };
                let started = Instant::now();
                let resp = self.war_room_persona_runner(ctx, &req).await;
                let latency_ms = i32::try_from(started.elapsed().as_millis()).unwrap_or(i32::MAX);
                (prof, resp, latency_ms)
            }
        });
        let results = join_all(futs).await;

        let mut ready = Vec::with_capacity(results.len());
        for (prof, resp, latency_ms) in results {
            let resp = resp
                .map_err(|err| AppError::internal(format!("blind phase ({}): {err}", prof.name)))?;
            ready.push((prof, resp, latency_ms));
        }
        if ctx.is_cancelled() {
            return Err(AppError::internal("context canceled"));
        }
        for (prof, resp, latency_ms) in ready {
            insert_entry(
                &self.pool,
                ws,
                sess.id,
                &prof,
                PHASE_BLIND,
                &resp,
                latency_ms,
            )
            .await?;
        }
        Ok(())
    }

    async fn run_red_team_phase(
        &self,
        ctx: &Ctx,
        ws: Uuid,
        user_id: Uuid,
        sess: &WarRoomSession,
        profiles: &[PersonaProfile],
    ) -> Result<(), AppError> {
        if ctx.is_cancelled() {
            return Err(AppError::internal("context canceled"));
        }
        let blind_entries = list_entries(&self.pool, ws, sess.id, Some(PHASE_BLIND)).await?;
        if blind_entries.len() < MIN_PERSONAS {
            return Err(AppError::conflict(format!(
                "run the blind phase first; at least {MIN_PERSONAS} blind entries are required for red-team cross-examination"
            )));
        }

        set_session_status(
            &self.pool,
            ws,
            user_id,
            sess.id,
            STATUS_RED_TEAM_RUNNING,
            "",
        )
        .await?;
        sqlx::query(
            "DELETE FROM war_room_entries WHERE session_id = $1 AND workspace_id = $2 AND phase = $3",
        )
        .bind(sess.id)
        .bind(ws)
        .bind(PHASE_RED_TEAM)
        .execute(&self.pool)
        .await
        .map_err(db)?;

        let sem = Arc::new(Semaphore::new(MAX_PERSONAS));
        let futs = profiles.iter().enumerate().map(|(idx, prof)| {
            let sem = Arc::clone(&sem);
            let prof = prof.clone();
            let siblings: Vec<WarRoomEntry> = blind_entries
                .iter()
                .filter(|e| {
                    if e.persona_id == Some(prof.id) {
                        return false;
                    }
                    if prof.ephemeral
                        && e.persona_id.is_none()
                        && e.persona_name.trim().eq_ignore_ascii_case(prof.name.trim())
                    {
                        return false;
                    }
                    true
                })
                .cloned()
                .collect();
            let all_blind = blind_entries.clone();
            async move {
                let _permit = tokio::select! {
                    p = sem.acquire_owned() => match p {
                        Ok(p) => p,
                        Err(_) => return (prof, Err(AppError::internal("semaphore closed")), 0),
                    },
                    () = ctx.cancel.cancelled() => {
                        return (prof, Err(AppError::internal("context canceled")), 0);
                    }
                };
                if ctx.is_cancelled() {
                    return (prof, Err(AppError::internal("context canceled")), 0);
                }
                let req = PersonaPromptRequest {
                    workspace_id: ws,
                    user_id,
                    session_id: sess.id,
                    phase: PHASE_RED_TEAM.to_string(),
                    persona: prof.clone(),
                    title: sess.title.clone(),
                    prompt: sess.prompt.clone(),
                    context_summary: sess.context_summary.clone(),
                    sibling_entries: siblings.clone(),
                    all_blind_entries: all_blind,
                    all_red_team_entries: Vec::new(),
                };
                let started = Instant::now();
                let mut resp = self.war_room_persona_runner(ctx, &req).await;
                let latency_ms = i32::try_from(started.elapsed().as_millis()).unwrap_or(i32::MAX);
                if let Ok(ref mut r) = resp
                    && !siblings.is_empty()
                {
                    if r.target_entry_id.is_none() {
                        let target = &siblings[idx % siblings.len()];
                        r.target_entry_id = Some(target.id);
                        if r.target_persona.trim().is_empty() {
                            r.target_persona = target.persona_name.clone();
                        }
                    } else if r.target_persona.trim().is_empty()
                        && let Some(target_id) = r.target_entry_id
                        && let Some(sib) = siblings.iter().find(|s| s.id == target_id)
                    {
                        r.target_persona = sib.persona_name.clone();
                    }
                }
                (prof, resp, latency_ms)
            }
        });
        let results = join_all(futs).await;

        let mut ready = Vec::with_capacity(results.len());
        for (prof, resp, latency_ms) in results {
            let resp = resp.map_err(|err| {
                AppError::internal(format!("red_team phase ({}): {err}", prof.name))
            })?;
            ready.push((prof, resp, latency_ms));
        }
        if ctx.is_cancelled() {
            return Err(AppError::internal("context canceled"));
        }
        for (prof, resp, latency_ms) in ready {
            insert_entry(
                &self.pool,
                ws,
                sess.id,
                &prof,
                PHASE_RED_TEAM,
                &resp,
                latency_ms,
            )
            .await?;
        }
        Ok(())
    }

    async fn run_synthesize_phase(
        &self,
        ctx: &Ctx,
        ws: Uuid,
        user_id: Uuid,
        sess: &WarRoomSession,
        profiles: &[PersonaProfile],
    ) -> Result<(), AppError> {
        if ctx.is_cancelled() {
            return Err(AppError::internal("context canceled"));
        }
        let blind_entries = list_entries(&self.pool, ws, sess.id, Some(PHASE_BLIND)).await?;
        if blind_entries.is_empty() {
            return Err(AppError::conflict(
                "run the blind phase before synthesizing",
            ));
        }
        let red_team_entries = list_entries(&self.pool, ws, sess.id, Some(PHASE_RED_TEAM)).await?;

        set_session_status(&self.pool, ws, user_id, sess.id, STATUS_SYNTHESIZING, "").await?;

        let synth_model = if !sess.default_model.trim().is_empty() {
            sess.default_model.trim().to_string()
        } else {
            profiles
                .iter()
                .map(|p| p.model.trim())
                .find(|m| !m.is_empty())
                .unwrap_or("")
                .to_string()
        };
        let synth_req = PersonaPromptRequest {
            workspace_id: ws,
            user_id,
            session_id: sess.id,
            phase: PHASE_SYNTHESIZE.to_string(),
            persona: PersonaProfile {
                name: "War Room Moderator".to_string(),
                color: "#6366f1".to_string(),
                role: "Synthesizer".to_string(),
                model: synth_model,
                ..PersonaProfile::default()
            },
            title: sess.title.clone(),
            prompt: sess.prompt.clone(),
            context_summary: sess.context_summary.clone(),
            sibling_entries: Vec::new(),
            all_blind_entries: blind_entries.clone(),
            all_red_team_entries: red_team_entries.clone(),
        };
        let synth_resp = self
            .war_room_persona_runner(ctx, &synth_req)
            .await
            .map_err(|err| AppError::internal(format!("synthesize phase: {err}")))?;

        let synth = build_synthesis(sess, &blind_entries, &red_team_entries, Some(&synth_resp));
        let raw = serde_json::to_value(&synth)
            .map_err(|e| AppError::internal(format!("marshal synthesis: {e}")))?;

        sqlx::query(
            "UPDATE war_room_sessions
             SET synthesis_json = $4, status = $5, error_message = '', updated_at = now()
             WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
        )
        .bind(sess.id)
        .bind(ws)
        .bind(user_id)
        .bind(&raw)
        .bind(STATUS_READY)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }

    async fn war_room_persona_runner(
        &self,
        ctx: &Ctx,
        req: &PersonaPromptRequest,
    ) -> Result<PersonaPromptResponse, AppError> {
        let (h_name, model_id) = self
            .resolve_war_room_model(ctx, req.workspace_id, &req.persona.model)
            .await?;
        let (sys_prompt, user_prompt) = build_war_room_prompts(req);

        let (raw_text, model_used) = if h_name == HARNESS_LOCAL {
            let lm = LocalModelService {
                secret_box: self.secret_box.clone(),
                ..LocalModelService::new(self.pool.clone())
            };
            let (prov, resolved_model, api_key) = lm
                .resolve_local_model(req.workspace_id, &model_id)
                .await
                .map_err(|e| {
                    AppError::internal(format!("resolve local model {model_id:?}: {e}"))
                })?;
            let completion_req = ChatCompletionRequest {
                base_url: prov.base_url,
                api_key,
                model: resolved_model.clone(),
                messages: vec![
                    ChatMessage {
                        role: "system".to_string(),
                        content: sys_prompt,
                        ..ChatMessage::default()
                    },
                    ChatMessage {
                        role: "user".to_string(),
                        content: user_prompt,
                        ..ChatMessage::default()
                    },
                ],
                ..ChatCompletionRequest::default()
            };
            let res = Client::new(None)
                .chat_completion_stream(&completion_req, &mut |_| {}, &ctx.cancel)
                .await
                .map_err(|e| AppError::internal(format!("local model {resolved_model:?}: {e}")))?;
            (
                res.content,
                format_model_spec(HARNESS_LOCAL, &resolved_model),
            )
        } else {
            let text = self
                .run_war_room_harness_turn(
                    ctx,
                    req.workspace_id,
                    &h_name,
                    &model_id,
                    &sys_prompt,
                    &user_prompt,
                )
                .await?;
            (text, format_model_spec(&h_name, &model_id))
        };

        let mut parsed = parse_war_room_response(&raw_text, req).map_err(|err| {
            AppError::internal(format!("{} ({model_used}): {err}", req.persona.name))
        })?;
        parsed.model_used = model_used;
        Ok(parsed)
    }

    async fn resolve_war_room_model(
        &self,
        _ctx: &Ctx,
        ws: Uuid,
        raw_spec: &str,
    ) -> Result<(String, String), AppError> {
        let (h_name, model_id) = parse_model_spec(raw_spec);
        if !h_name.is_empty() {
            if model_id.is_empty() {
                let m = self.default_model_for_harness(ws, &h_name).await?;
                return Ok((h_name, m));
            }
            return Ok((h_name, model_id));
        }

        // Bare model ID without harness prefix: check if it matches a local provider.
        if !model_id.is_empty() {
            let lm = LocalModelService {
                secret_box: self.secret_box.clone(),
                ..LocalModelService::new(self.pool.clone())
            };
            if let Ok((_, resolved, _)) = lm.resolve_local_model(ws, &model_id).await {
                return Ok((HARNESS_LOCAL.to_string(), resolved));
            }
            return Err(AppError::internal(format!(
                "model {raw_spec:?} must specify a harness prefix (e.g. claude_code:, codex:, antigravity:, local:)"
            )));
        }

        // Default selection: pick the first available harness and its default model.
        let cat = Catalog {
            require_key: self.cfg.require_harness_key,
            secrets: self.secrets.clone(),
            local_models: Some(local_models_from_pool(self.pool.clone())),
            ..Catalog::default()
        };
        let mut conn = self.pool.acquire().await.ok();
        if let Ok(harnesses) = cat.list(conn.as_deref_mut(), ws).await {
            for h in harnesses {
                if !h.available || h.models.is_empty() {
                    continue;
                }
                if let Some(m) = h.models.iter().find(|m| m.default && !m.id.is_empty()) {
                    return Ok((h.harness, m.id.clone()));
                }
                return Ok((h.harness, h.models[0].id.clone()));
            }
        }
        drop(conn);

        // Fallback check: cached harness_model_listings in Postgres (for plan logins).
        for candidate in [HARNESS_CLAUDE_CODE, HARNESS_CODEX, HARNESS_ANTIGRAVITY] {
            if let Ok(m) = self.default_model_for_harness(ws, candidate).await
                && !m.is_empty()
            {
                return Ok((candidate.to_string(), m));
            }
        }

        Err(AppError::internal(
            "no harness configured for War Room; connect Claude Code, Codex, Antigravity, or a local model in Settings",
        ))
    }

    async fn default_model_for_harness(&self, ws: Uuid, h_name: &str) -> Result<String, AppError> {
        if h_name == HARNESS_LOCAL {
            let lm = LocalModelService::new(self.pool.clone());
            let models = lm.local_models_for_catalog(ws).await.unwrap_or_default();
            if models.is_empty() {
                return Err(AppError::internal(
                    "no enabled local model providers configured",
                ));
            }
            if let Some(m) = models
                .iter()
                .find(|m| m.tiers.iter().any(|t| t == "default") && !m.model_id.trim().is_empty())
            {
                return Ok(m.model_id.trim().to_string());
            }
            return Ok(models[0].model_id.trim().to_string());
        }

        if self.cfg.require_harness_key {
            let Some(secrets) = &self.secrets else {
                return Err(AppError::internal(format!("{h_name} isn't set up")));
            };
            let secret_name = key_secret(h_name);
            if secret_name.is_empty() {
                return Err(AppError::internal(format!("unknown harness {h_name:?}")));
            }
            if secrets.reveal(ws, secret_name).await.is_err() {
                return Err(AppError::internal(format!("{h_name} isn't set up")));
            }
        }

        let cat = Catalog {
            require_key: self.cfg.require_harness_key,
            secrets: self.secrets.clone(),
            ..Catalog::default()
        };
        let mut conn = self.pool.acquire().await.ok();
        if let Ok(cat_models) = cat.list(conn.as_deref_mut(), ws).await {
            for h in cat_models {
                if h.harness == h_name && !h.models.is_empty() {
                    if let Some(m) = h.models.iter().find(|m| m.default && !m.id.is_empty()) {
                        return Ok(m.id.clone());
                    }
                    return Ok(h.models[0].id.clone());
                }
            }
        }
        Err(AppError::internal(format!(
            "no default model available for harness {h_name}"
        )))
    }

    async fn run_war_room_harness_turn(
        &self,
        ctx: &Ctx,
        ws_id: Uuid,
        h_name: &str,
        model_id: &str,
        sys_prompt: &str,
        user_prompt: &str,
    ) -> Result<String, AppError> {
        let spec = Resolved {
            harness: h_name.to_string(),
            model: model_id.to_string(),
            scopes: Vec::new(),
            mcp_servers: Vec::new(),
            harness_options: BTreeMap::from([
                (OPTION_NO_TOOLS.to_string(), "true".to_string()),
                ("readonly".to_string(), "true".to_string()),
                ("sandbox".to_string(), "read-only".to_string()),
            ]),
            ..Resolved::default()
        };
        let h = for_configured(&spec.harness, &self.cfg.model_prices, &Usage::default())
            .map_err(|e| AppError::internal(e.to_string()))?;
        let sh = h.as_session().ok_or_else(|| {
            AppError::internal(format!(
                "harness {:?} does not support bidirectional sessions",
                spec.harness
            ))
        })?;
        let mut env = self.war_room_harness_env(ctx, ws_id, &spec).await?;
        let workspace = format!("warroom-{}", Uuid::new_v4());
        self.backend
            .ensure_workspace(&ctx.cancel, &workspace)
            .await
            .map_err(AppError::internal)?;

        let turn_res = async {
            let ws = Workspace {
                dir: self.backend.workspace_dir(&workspace),
                mcp_url: self.cfg.mcp_url.clone(),
                token_env: TOKEN_ENV.to_string(),
                container_sandbox: self.backend.isolates(),
                ..Workspace::default()
            };
            let h_turn = Turn {
                spec: spec.clone(),
                prompt: user_prompt.to_string(),
                ..Turn::default()
            };
            let inv = sh
                .session_invocation(&ws, &h_turn)
                .map_err(|e| AppError::internal(e.to_string()))?;
            let mut files: HashMap<String, Vec<u8>> = HashMap::from([(
                ".vesper-run/agents-section.md".to_string(),
                sys_prompt.as_bytes().to_vec(),
            )]);
            files.extend(inv.files);
            env.extend(inv.env);
            let mut argv = turn_wrapper();
            argv.extend(inv.argv);
            let proc: Arc<dyn Process> = Arc::from(
                self.backend
                    .start(
                        &ctx.cancel,
                        &workspace,
                        ExecSpec {
                            name: format!("vesper-{workspace}"),
                            argv,
                            env,
                            dir: String::new(),
                            files,
                            networks: Vec::new(),
                        },
                    )
                    .await
                    .map_err(AppError::internal)?,
            );
            read_toolless_session_turn(
                ctx,
                proc,
                sh,
                &ws,
                &h_turn,
                WAR_ROOM_TURN_TIMEOUT,
                "war room personas have no tools",
            )
            .await
        }
        .await;

        let no_cancel = CancellationToken::new();
        if let Err(err) = self.backend.remove_workspace(&no_cancel, &workspace).await {
            tracing::warn!(%workspace, %err, "remove war room workspace");
        }

        let res = turn_res?;
        Ok(res.final_text)
    }

    async fn war_room_harness_env(
        &self,
        ctx: &Ctx,
        ws_id: Uuid,
        spec: &Resolved,
    ) -> Result<HashMap<String, String>, AppError> {
        let mut plan = self.plan_secrets(ctx, ws_id, spec).await?;
        let key = harness_key(spec)?;
        plan.retain(|d| d.name == key.secret);
        if self.cfg.require_harness_key && !has_secret(&plan, &key.secret) {
            return Err(AppError::internal(format!("{} isn't set up", spec.harness)));
        }
        self.secret_env(ctx, ws_id, &plan).await
    }
}

/// Builds the `(system_prompt, user_prompt)` pair for one War Room turn.
pub fn build_war_room_prompts(req: &PersonaPromptRequest) -> (String, String) {
    let mut sys = String::new();
    let _ = write!(sys, "You are {}", req.persona.name);
    if !req.persona.role.trim().is_empty() {
        let _ = write!(sys, " ({})", req.persona.role);
    }
    sys.push_str(".\n");
    if !req.persona.instructions.trim().is_empty() {
        let _ = write!(sys, "{}\n\n", req.persona.instructions.trim());
    }
    sys.push_str("You have no tools. Be concrete, specific to the actual decision and technologies mentioned, and avoid generic boilerplate.\n");

    match req.phase.as_str() {
        PHASE_BLIND => {
            sys.push_str(
                r#"Reply with ONLY a valid JSON object (no markdown fences or commentary outside the JSON) with these exact keys:
- "stance": string (your clear, concrete recommendation in 1 sentence)
- "confidence_pct": integer from 1 to 99
- "summary": string (2-3 sentence executive summary of your position)
- "body_markdown": string (your full independent position paper in Markdown, covering rationale, trade-offs, and concrete technical/operational details)
- "assumptions": array of 2-4 concrete strings (key assumptions your recommendation depends on)
- "risks": array of 2-4 concrete strings (primary failure modes if your recommendation goes wrong)
"#,
            );
        }
        PHASE_RED_TEAM => {
            sys.push_str(
                r#"Reply with ONLY a valid JSON object (no markdown fences or commentary outside the JSON) with these exact keys:
- "target_persona": string (exact name of the sibling persona whose position you are red-teaming)
- "stance": string (1-sentence core objection challenging their weakest assumption)
- "confidence_pct": integer from 1 to 99 (your confidence that this critique is material)
- "summary": string (2-3 sentence summary of the flaw you found)
- "body_markdown": string (detailed adversarial pre-mortem in Markdown)
- "assumptions": array of 1-3 strings (fragile assumptions in the target's proposal)
- "risks": array of 2-3 concrete strings (specific failure scenarios or abort conditions)
"#,
            );
        }
        _ => {
            sys.push_str(
                r#"You are moderating and synthesizing a blind multi-persona War Room deliberation.
Reply with ONLY a valid JSON object (no markdown fences or commentary outside the JSON) with these exact keys:
- "stance": string (the single best synthesized recommended bet in 1-2 concrete sentences)
- "confidence_pct": integer from 1 to 99 (calibrated probability of success after accounting for red-team critiques)
- "summary": string (concise 2-3 sentence synthesis)
- "body_markdown": string (nuanced synthesis narrative in Markdown weighing the panel's arguments and critiques)
- "consensus_points": array of 2-4 concrete strings (where the panel genuinely converged)
- "tradeoff_matrix": array of objects, each with {"option": string, "upside": string, "downside": string, "reversible": boolean, "time_to_signal": string}
- "suggested_kill_criteria": array of 2-4 concrete, measurable abort/rollback triggers
"#,
            );
        }
    }

    let mut user = String::new();
    let _ = writeln!(
        user,
        "Phase: {}\nDecision: {}\nQuestion: {}",
        req.phase, req.title, req.prompt
    );
    if !req.context_summary.trim().is_empty() {
        let _ = write!(
            user,
            "\nContext & Constraints:\n{}\n",
            req.context_summary.trim()
        );
    }
    if req.phase == PHASE_RED_TEAM && !req.sibling_entries.is_empty() {
        user.push_str("\nSibling blind position papers to red-team (pick the strongest or most vulnerable sibling and attack its weakest assumptions):\n");
        for e in &req.sibling_entries {
            let _ = writeln!(
                user,
                "\n### {} ({}% confidence)\nStance: {}\nSummary: {}\nAssumptions: {}\nRisks: {}",
                e.persona_name,
                e.confidence_pct,
                e.stance,
                e.summary,
                e.assumptions.join("; "),
                e.risks.join("; ")
            );
        }
    }
    if req.phase == PHASE_SYNTHESIZE {
        if !req.all_blind_entries.is_empty() {
            user.push_str("\n--- Phase 1: Blind Position Papers ---\n");
            for e in &req.all_blind_entries {
                let _ = writeln!(
                    user,
                    "\n### {} ({}% confidence)\nStance: {}\nSummary: {}\nAssumptions: {}\nRisks: {}",
                    e.persona_name,
                    e.confidence_pct,
                    e.stance,
                    e.summary,
                    e.assumptions.join("; "),
                    e.risks.join("; ")
                );
            }
        }
        if !req.all_red_team_entries.is_empty() {
            user.push_str("\n--- Phase 2: Red-Team Critiques ---\n");
            for e in &req.all_red_team_entries {
                let _ = writeln!(
                    user,
                    "\n### {} red-teaming {} ({}% confidence)\nObjection: {}\nSummary: {}\nRisks: {}",
                    e.persona_name,
                    e.target_persona,
                    e.confidence_pct,
                    e.stance,
                    e.summary,
                    e.risks.join("; ")
                );
            }
        }
    }
    (sys, user)
}

/// Parses and normalizes a War Room JSON response from a model.
pub fn parse_war_room_response(
    raw: &str,
    req: &PersonaPromptRequest,
) -> Result<PersonaPromptResponse, AppError> {
    let mut trimmed = raw.trim();
    if let (Some(start), Some(end)) = (trimmed.find('{'), trimmed.rfind('}'))
        && end > start
    {
        trimmed = &trimmed[start..=end];
    }
    let mut parsed: PersonaPromptResponse = serde_json::from_str(trimmed)
        .map_err(|e| AppError::internal(format!("invalid JSON response from model: {e}")))?;

    parsed.stance = parsed.stance.trim().to_string();
    parsed.summary = parsed.summary.trim().to_string();
    parsed.body_markdown = parsed.body_markdown.trim().to_string();
    if parsed.summary.is_empty() && !parsed.stance.is_empty() {
        parsed.summary.clone_from(&parsed.stance);
    }
    if parsed.stance.is_empty() && !parsed.summary.is_empty() {
        parsed.stance.clone_from(&parsed.summary);
    }
    if parsed.body_markdown.is_empty() {
        parsed.body_markdown.clone_from(&parsed.summary);
    }
    if parsed.summary.is_empty() && parsed.stance.is_empty() {
        return Err(AppError::internal(
            "model returned empty stance and summary",
        ));
    }
    if parsed.confidence_pct <= 0 {
        parsed.confidence_pct = 65;
    } else if parsed.confidence_pct > 99 {
        parsed.confidence_pct = 99;
    }

    if req.phase == PHASE_RED_TEAM
        && !req.sibling_entries.is_empty()
        && parsed.target_entry_id.is_none()
    {
        let mut target = &req.sibling_entries[0];
        for sib in &req.sibling_entries[1..] {
            if sib.confidence_pct > target.confidence_pct {
                target = sib;
            }
        }
        for sib in &req.sibling_entries {
            if parsed
                .target_persona
                .trim()
                .eq_ignore_ascii_case(&sib.persona_name)
            {
                target = sib;
                break;
            }
        }
        parsed.target_entry_id = Some(target.id);
        parsed.target_persona.clone_from(&target.persona_name);
    }

    Ok(parsed)
}

fn build_synthesis(
    sess: &WarRoomSession,
    blind_entries: &[WarRoomEntry],
    red_team_entries: &[WarRoomEntry],
    synth_resp: Option<&PersonaPromptResponse>,
) -> Synthesis {
    let mut sorted_blind = blind_entries.to_vec();
    sorted_blind.sort_by(|a, b| {
        b.confidence_pct
            .cmp(&a.confidence_pct)
            .then_with(|| a.persona_name.cmp(&b.persona_name))
    });

    let mut avg_conf = 65;
    if !blind_entries.is_empty() {
        let sum_conf: i32 = blind_entries.iter().map(|e| e.confidence_pct).sum();
        let discount = if red_team_entries.is_empty() { 0 } else { 3 };
        let count = i32::try_from(blind_entries.len()).unwrap_or(1);
        avg_conf = (sum_conf / count - discount).clamp(1, 99);
    }

    let recommended_bet = synth_resp
        .map(|r| r.stance.trim())
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| sorted_blind.first().map(|e| e.stance.clone()))
        .unwrap_or_default();

    if let Some(r) = synth_resp
        && (1..=99).contains(&r.confidence_pct)
    {
        avg_conf = r.confidence_pct;
    }

    let mut consensus = synth_resp
        .map(|r| clean_string_slice(&r.consensus_points))
        .unwrap_or_default();
    if consensus.is_empty() {
        consensus.push(format!(
            "All {} personas independently evaluated {:?} before cross-examination.",
            blind_entries.len(),
            sess.title
        ));
        if !blind_entries.is_empty() {
            consensus.push(
                "Reversible staging and explicit observability reduce downside exposure."
                    .to_string(),
            );
        }
        if !red_team_entries.is_empty() {
            consensus.push(format!(
                "{} adversarial red-team critiques surfaced concrete pre-commit kill criteria.",
                red_team_entries.len()
            ));
        }
    }

    let mut tradeoffs: Vec<TradeoffRow> = synth_resp
        .map(|r| {
            r.tradeoff_matrix
                .iter()
                .filter(|row| !row.option.trim().is_empty())
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    if tradeoffs.is_empty() {
        for (i, e) in sorted_blind.iter().enumerate() {
            let downside = e
                .risks
                .first()
                .cloned()
                .unwrap_or_else(|| "Execution and coordination risk.".to_string());
            let upside = if e.summary.is_empty() {
                e.stance.clone()
            } else {
                e.summary.clone()
            };
            let lower = e.stance.to_ascii_lowercase();
            let reversible = i == 0
                || lower.contains("reversible")
                || lower.contains("incremental")
                || lower.contains("pilot");
            tradeoffs.push(TradeoffRow {
                option: format!("{}'s proposal: {}", e.persona_name, e.stance),
                upside,
                downside,
                reversible,
                time_to_signal: "2–4 weeks".to_string(),
            });
        }
    }

    let mut dissent: Vec<DissentItem> = red_team_entries
        .iter()
        .map(|rt| DissentItem {
            persona_id: rt.persona_id,
            persona_name: rt.persona_name.clone(),
            persona_color: rt.persona_color.clone(),
            stance: rt.stance.clone(),
            confidence_pct: rt.confidence_pct,
            objection: rt.summary.clone(),
            key_risk: rt.risks.first().cloned().unwrap_or_default(),
        })
        .collect();
    if dissent.is_empty()
        && sorted_blind.len() > 1
        && let Some(last) = sorted_blind.last()
    {
        dissent.push(DissentItem {
            persona_id: last.persona_id,
            persona_name: last.persona_name.clone(),
            persona_color: last.persona_color.clone(),
            stance: last.stance.clone(),
            confidence_pct: last.confidence_pct,
            objection: last.summary.clone(),
            key_risk: last.risks.first().cloned().unwrap_or_default(),
        });
    }

    let mut kill_criteria = synth_resp
        .map(|r| clean_string_slice(&r.suggested_kill_criteria))
        .unwrap_or_default();
    if kill_criteria.is_empty() {
        let mut seen = HashSet::new();
        for rt in red_team_entries {
            for r in &rt.risks {
                if !r.is_empty() && kill_criteria.len() < 4 && seen.insert(r.clone()) {
                    kill_criteria.push(format!("Abort or roll back if: {r}"));
                }
            }
        }
        if kill_criteria.is_empty() {
            for b in blind_entries {
                for r in &b.risks {
                    if !r.is_empty() && kill_criteria.len() < 3 && seen.insert(r.clone()) {
                        kill_criteria.push(format!("Abort or roll back if: {r}"));
                    }
                }
            }
        }
    }

    let mut md = String::new();
    let _ = write!(md, "## War Room Synthesis — {}\n\n", sess.title);
    let _ = write!(
        md,
        "**Recommended Bet ({avg_conf}% confidence):** {recommended_bet}\n\n"
    );
    if let Some(r) = synth_resp
        && !r.body_markdown.trim().is_empty()
    {
        let _ = write!(md, "{}\n\n", r.body_markdown.trim());
    }
    md.push_str("### Consensus Points\n");
    for c in &consensus {
        let _ = writeln!(md, "- {c}");
    }
    if !dissent.is_empty() {
        md.push_str("\n### Dissent Register\n");
        for d in &dissent {
            let _ = writeln!(
                md,
                "- **{} ({}%):** {}",
                d.persona_name, d.confidence_pct, d.objection
            );
        }
    }
    if !kill_criteria.is_empty() {
        md.push_str("\n### Suggested Kill Criteria\n");
        for k in &kill_criteria {
            let _ = writeln!(md, "- {k}");
        }
    }

    Synthesis {
        recommended_bet,
        recommended_confidence_pct: avg_conf,
        consensus_points: consensus,
        tradeoff_matrix: tradeoffs,
        dissent_register: dissent,
        suggested_kill_criteria: kill_criteria,
        summary_markdown: md,
    }
}

#[cfg(test)]
#[path = "war_room_tests.rs"]
mod tests;
