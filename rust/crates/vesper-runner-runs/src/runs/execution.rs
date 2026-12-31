//! Per-chat execution backends: where a chat's turns run, the person's
//! controls over it, and personas' proposals to switch.
//!
//! Resolution (see [`resolve_execution_settings`]): a Space with
//! `host_locked` is always microVM. Otherwise the chat's `backend_override`,
//! else its space's `default_backend` (a chat outside a space: the override,
//! else microVM). Only a turn the person started runs on the resolved
//! backend; every other turn in the chat runs in a microVM
//! ([`desired_execution`]). See Knowledge: Architecture/Per-chat execution
//! backends: opt-in host runner.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_db::models::RunnerNode;
use vesper_harness::agentdef::Resolved;

use super::chat::{ChatTurnOptions, end_chat_segment, lock_chat, one};
use super::chat_followups::MAX_CHAT_FOLLOWUPS;
use super::chat_personas::{chat_speaker_id, owner_personas};
use super::coordinator::sync_coordinator_child_state;
use super::{PURPOSE_CHAT, Service, TERMINAL, event};
use crate::execution::{
    APPROVAL_AUTO, APPROVAL_PROMPT, APPROVAL_YOLO, BACKEND_CONTAINED, BACKEND_HOST,
    BACKEND_MICROVM, MARKER_HOST_REFUSED_LOCKED, MARKER_SWITCHED_TO_MICROVM, OPTION_HOST_APPROVALS,
    OPTION_HOST_NODE, OPTION_ISOLATION, SEGMENT_REASON_BACKEND_CHANGED, is_host_class,
    marker_following_space_default, marker_ran_in_microvm_instead, marker_switched_to_contained,
    marker_switched_to_contained_approved, marker_switched_to_host,
    marker_switched_to_host_approved, marker_switched_to_microvm_by, node_is_host,
    normalize_isolation, run_host_node, run_isolation,
};
use crate::personas::store::Persona;
use crate::store::chat::{self as qc, AppendChatMessageParams};
use crate::store::execution::{self as qe, ChatExecutionSettings, ExecutionBackendProposal};
use crate::store::models::{ChatSession, ChatSpace};
use crate::store::node_scheduler::is_node_heartbeat_fresh;
use crate::store::runs as q;

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

/// Most pending switch proposals a chat holds (older ones are superseded,
/// so this only guards against races).
pub const MAX_PENDING_EXECUTION_PROPOSALS: i64 = 5;
/// Longest reason a persona may give for a switch.
pub const MAX_EXECUTION_PROPOSAL_REASON_LEN: usize = 800;

/// Where a chat's next person-started turn runs, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedExecution {
    /// `microvm`, `host` or `contained`: where a turn the person starts
    /// runs.
    pub backend: &'static str,
    /// The chat's own choice, if any.
    pub backend_override: Option<String>,
    /// The space's default (`microvm` without a space).
    pub space_default: &'static str,
    /// The chat's space never allows host or contained.
    pub locked: bool,
    /// The machine host and contained turns run on; `None` is any online
    /// host node.
    pub host_node_id: Option<String>,
    /// `prompt` or `yolo`.
    pub approval_mode: &'static str,
    pub space_id: Option<Uuid>,
    pub space_name: Option<String>,
}

/// Resolves a chat's execution settings (pure).
pub fn resolve_execution_settings(s: &ChatExecutionSettings) -> ResolvedExecution {
    let locked = s.space_host_locked.unwrap_or(false);
    let space_default = normalize_isolation(s.space_default_backend.as_deref().unwrap_or_default());
    let backend_override = s
        .backend_override
        .as_deref()
        .map(|b| normalize_isolation(b).to_owned());
    let backend = if locked {
        BACKEND_MICROVM
    } else {
        match backend_override.as_deref() {
            Some(o) => normalize_isolation(o),
            None => space_default,
        }
    };
    let nonempty = |v: &Option<String>| {
        v.as_deref()
            .map(str::trim)
            .filter(|x| !x.is_empty())
            .map(ToOwned::to_owned)
    };
    let approval = nonempty(&s.chat_host_approval_mode)
        .or_else(|| nonempty(&s.space_host_approval_mode))
        .unwrap_or_else(|| APPROVAL_PROMPT.to_owned());
    ResolvedExecution {
        backend,
        backend_override,
        space_default,
        locked,
        host_node_id: nonempty(&s.chat_host_node_id).or_else(|| nonempty(&s.space_host_node_id)),
        approval_mode: crate::execution::normalize_approval_mode(&approval),
        space_id: s.space_id,
        space_name: s.space_name.clone(),
    }
}

/// Resolves where the chat's next person-started turn runs.
pub async fn resolve_chat_execution(
    conn: &mut PgConnection,
    chat: &ChatSession,
) -> Result<ResolvedExecution, AppError> {
    let s = qe::chat_execution_settings(&mut *conn, chat.id)
        .await
        .map_err(db)?
        .ok_or_else(AppError::not_found)?;
    Ok(resolve_execution_settings(&s))
}

/// Where one turn runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DesiredExecution {
    pub(crate) isolation: &'static str,
    pub(crate) host_node_id: Option<String>,
    pub(crate) approval_mode: &'static str,
}

/// A turn runs on the person's machine (host, or contained in a sandbox
/// there) only when the person started it, the chat resolves to one of
/// those, and nothing forces it into a microVM. Everything else is microVM.
pub(crate) fn desired_execution(
    resolved: &ResolvedExecution,
    person_initiated: bool,
    force_microvm: bool,
) -> DesiredExecution {
    if person_initiated && !force_microvm && is_host_class(resolved.backend) {
        DesiredExecution {
            isolation: resolved.backend,
            host_node_id: resolved.host_node_id.clone(),
            approval_mode: resolved.approval_mode,
        }
    } else {
        DesiredExecution {
            isolation: BACKEND_MICROVM,
            host_node_id: None,
            approval_mode: APPROVAL_PROMPT,
        }
    }
}

/// Writes a host or contained turn's options (its actual isolation value,
/// machine and approval mode) into a new segment's spec; a microVM turn
/// writes none (and drops any it carried).
pub(crate) fn apply_execution_options(spec: &mut Resolved, d: &DesiredExecution) {
    for k in [OPTION_ISOLATION, OPTION_HOST_NODE, OPTION_HOST_APPROVALS] {
        spec.harness_options.remove(k);
    }
    if !is_host_class(d.isolation) {
        return;
    }
    spec.harness_options
        .insert(OPTION_ISOLATION.to_owned(), d.isolation.to_owned());
    if let Some(node) = &d.host_node_id {
        spec.harness_options
            .insert(OPTION_HOST_NODE.to_owned(), node.clone());
    }
    spec.harness_options
        .insert(OPTION_HOST_APPROVALS.to_owned(), d.approval_mode.to_owned());
}

/// Whether an idle segment with `resolved_spec` can take a turn that wants
/// `d`: the same isolation (host and contained are different segments) and,
/// on the person's machine, the same machine.
pub(crate) fn segment_matches(resolved_spec: &Value, d: &DesiredExecution) -> bool {
    let have = run_isolation(resolved_spec);
    if have != d.isolation {
        return false;
    }
    !is_host_class(have) || run_host_node(resolved_spec) == d.host_node_id.as_deref()
}

// ---------------------------------------------------------------------------
// Views (field names match the OpenAPI schemas)
// ---------------------------------------------------------------------------

/// `HostNode`: an enrolled host runner node.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostNodeView {
    pub id: String,
    pub name: String,
    pub hostname: String,
    pub os: String,
    /// Connected recently and accepting work.
    pub online: bool,
}

/// Whether a node is connected and accepting work.
pub fn node_online(node: &RunnerNode, now: DateTime<Utc>) -> bool {
    node.state.trim() == "active" && node.revoked_at.is_none() && is_node_heartbeat_fresh(node, now)
}

impl HostNodeView {
    pub fn from_node(node: &RunnerNode, now: DateTime<Utc>) -> Self {
        HostNodeView {
            id: node.id.clone(),
            name: node.name.clone(),
            hostname: node.hostname.clone(),
            os: node.os.clone(),
            online: node_online(node, now),
        }
    }
}

/// `RunnerChoice`: summarized runner node entry used in alternatives and assigned-node metadata.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunnerChoiceView {
    #[serde(default)]
    pub labels: Vec<String>,
    pub id: String,
    pub name: String,
    pub hostname: String,
    pub os: String,
    pub arch: String,
    pub isolation: String,
    pub sandbox_kind: String,
    pub online: bool,
    #[serde(default)]
    pub connected: bool,
    #[serde(default)]
    pub state: String,
    pub slot_limit: i32,
    pub active_slots: i32,
    pub free_slots: i32,
}

impl From<vesper_runner_base::store::node_scheduler::RunnerChoice> for RunnerChoiceView {
    fn from(c: vesper_runner_base::store::node_scheduler::RunnerChoice) -> Self {
        Self {
            labels: c.labels,
            id: c.id,
            name: c.name,
            hostname: c.hostname,
            os: c.os,
            arch: c.arch,
            isolation: c.isolation,
            sandbox_kind: c.sandbox_kind,
            online: c.online,
            connected: c.connected,
            state: c.state,
            slot_limit: c.slot_limit,
            active_slots: c.active_slots,
            free_slots: c.free_slots,
        }
    }
}

/// `ChatExecution`: where a chat runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatExecutionView {
    /// Where the next turn started by the person's message runs.
    pub backend: String,
    /// The chat's own choice; absent: it follows the space default.
    #[serde(rename = "override", default, skip_serializing_if = "Option::is_none")]
    pub backend_override: Option<String>,
    pub space_default: String,
    pub locked: bool,
    /// Where the chat's current segment runs; absent with no segment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_backend: Option<String>,
    /// The machine host turns run on; absent: any online host node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_node: Option<HostNodeView>,
    pub approval_mode: String,
    /// The chat is in Plan mode: its turns only read and plan.
    #[serde(default)]
    pub plan_mode: bool,
    pub waiting_for_host: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_since: Option<DateTime<Utc>>,
    /// Segments that ran on the person's machine (host or contained).
    pub host_run_ids: Vec<Uuid>,
    /// The subset of `host_run_ids` that ran contained (sandboxed).
    #[serde(default)]
    pub contained_run_ids: Vec<Uuid>,
    pub host_nodes: Vec<HostNodeView>,
    /// What the person allowed for the rest of this chat on host, oldest
    /// first. Installs, `sudo` and chained commands are never here.
    #[serde(default)]
    pub host_tool_allows: Vec<HostToolAllowView>,
    /// `true` iff any isolation class has ≥2 enrolled, non-revoked, non-pinned nodes.
    #[serde(default)]
    pub placement_settings_visible: bool,
    /// `true` iff this chat has ≥1 online alternative in the same isolation class.
    #[serde(default)]
    pub show_runner_chip: bool,
    /// Current segment's assigned runner node, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assigned_node: Option<RunnerChoiceView>,
    /// Same-class enrolled alternatives (online first).
    #[serde(default)]
    pub alternatives: Vec<RunnerChoiceView>,
    /// `true` when a pending turn currently has no eligible online runner.
    #[serde(default)]
    pub waiting_for_runner: bool,
    /// `true` when the chat's assigned/pinned node is unavailable while ≥1 alternative is online.
    #[serde(default)]
    pub stranded: bool,
    /// Display name of the unavailable node when waiting/stranded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_node_name: Option<String>,
    /// Typed scheduler reason when a pending turn cannot be placed (`all_offline`, `all_full`, …).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unplaced_reason: Option<String>,
}

/// `HostToolAllow`: one "allow in this chat" entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostToolAllowView {
    pub tool: String,
    /// The shell program's basename; empty for other tools.
    pub program: String,
    /// The program's first argument when it's a plain word (`test` in `npm
    /// test`); empty covers calls with none.
    pub subcommand: String,
    /// What the allowance list shows (`npm test`, `Edit`), and what
    /// `remove_host_tool_allows` names.
    pub label: String,
}

impl HostToolAllowView {
    /// The views of a chat's stored `host_tool_allows`.
    #[must_use]
    pub fn list(allows: &Value) -> Vec<Self> {
        allows
            .as_array()
            .map(|list| {
                list.iter()
                    .filter_map(|a| {
                        let s = |k: &str| a.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
                        let tool = s("tool");
                        if tool.is_empty() {
                            return None;
                        }
                        let (program, subcommand) = (s("program"), s("subcommand"));
                        let label =
                            crate::policy::host_command::label_of(&tool, &program, &subcommand);
                        Some(Self {
                            tool,
                            program,
                            subcommand,
                            label,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// `allows` without the entries whose label is in `labels` (or all of them
/// with `clear`).
#[must_use]
pub fn remove_host_tool_allows(allows: &Value, labels: &[String], clear: bool) -> Value {
    if clear {
        return Value::Array(Vec::new());
    }
    let keep = allows
        .as_array()
        .map(|list| {
            list.iter()
                .filter(|a| {
                    let s = |k: &str| a.get(k).and_then(Value::as_str).unwrap_or("");
                    let label = crate::policy::host_command::label_of(
                        s("tool"),
                        s("program"),
                        s("subcommand"),
                    );
                    !labels.contains(&label)
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    Value::Array(keep)
}

/// `ChatExecutionUpdate`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatExecutionUpdate {
    /// `microvm`, `host`, `contained` or `default` (follow the space).
    #[serde(default)]
    pub backend: Option<String>,
    /// A host runner node id, or empty for the space's machine.
    #[serde(default)]
    pub host_node_id: Option<String>,
    /// `prompt`, `auto` or `yolo`.
    #[serde(default)]
    pub approval_mode: Option<String>,
    /// Turns Plan mode on or off from the chat's next turn: its turns read
    /// and plan, and change nothing. A running turn keeps the mode it began in.
    #[serde(default)]
    pub plan_mode: Option<bool>,
    /// Labels of "allow in this chat" entries to remove (`npm test`).
    #[serde(default)]
    pub remove_host_tool_allows: Option<Vec<String>>,
    /// Removes every "allow in this chat" entry.
    #[serde(default)]
    pub clear_host_tool_allows: Option<bool>,
}

/// `PersonaSummary`'s required fields (and avatar), for a proposal's author.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersonaSummaryView {
    pub id: Uuid,
    pub name: String,
    pub color: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_character: Option<bool>,
}

impl PersonaSummaryView {
    pub fn from_persona(p: &Persona) -> Self {
        PersonaSummaryView {
            id: p.id,
            name: p.name.clone(),
            color: p.color.clone(),
            avatar_url: p
                .avatar_key
                .as_ref()
                .map(|_| format!("/api/v1/personas/{}/avatar?v={}", p.id, p.revision)),
            has_character: p.character_svg.as_ref().map(|_| true),
        }
    }
}

/// `ExecutionBackendProposal`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionBackendProposalView {
    pub id: Uuid,
    pub chat_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposed_by: Option<PersonaSummaryView>,
    /// The proposing persona's id, for callers that render their own
    /// summary; not part of the contract.
    #[serde(skip)]
    pub proposed_by_id: Option<Uuid>,
    pub backend: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_node: Option<HostNodeView>,
    pub reason: String,
    pub approval_mode: String,
    pub state: String,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_at: Option<DateTime<Utc>>,
}

/// What `propose_execution_backend` submits.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposeExecutionBackendInput {
    /// `host`, `contained` or `microvm`.
    pub backend: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub host_node_id: Option<String>,
}

/// What `propose_execution_backend` returns to the persona.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProposeExecutionBackendResult {
    /// `applied` (microVM, or host -> contained, at once), `pending` (a
    /// card waiting for the person) or `unchanged` (the chat already runs
    /// there).
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal_id: Option<Uuid>,
    pub tell_the_person: String,
}

/// A Space's execution settings as a create or patch gives them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpaceExecutionPatch {
    #[serde(default)]
    pub default_backend: Option<String>,
    /// A host node id, or empty to clear (any online host node).
    #[serde(default)]
    pub host_node_id: Option<String>,
    #[serde(default)]
    pub host_locked: Option<bool>,
    #[serde(default)]
    pub host_approval_mode: Option<String>,
}

/// Validated Space execution settings, ready for
/// [`crate::store::chat_spaces::CreateChatSpaceParams`] /
/// [`crate::store::chat_spaces::UpdateChatSpaceParams`]. `None` keeps a
/// field; `host_node_id: Some(None)` clears the machine.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SpaceExecutionFields {
    pub default_backend: Option<String>,
    pub host_node_id: Option<Option<String>>,
    pub host_locked: Option<bool>,
    pub host_approval_mode: Option<String>,
}

fn parse_backend(field: &str, raw: &str) -> Result<&'static str, AppError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "microvm" => Ok(BACKEND_MICROVM),
        "host" => Ok(BACKEND_HOST),
        "contained" => Ok(BACKEND_CONTAINED),
        _ => Err(AppError::invalid(
            field,
            "must be microvm, host or contained",
        )),
    }
}

fn parse_approval_mode(field: &str, raw: &str) -> Result<&'static str, AppError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "prompt" => Ok(APPROVAL_PROMPT),
        "auto" => Ok(APPROVAL_AUTO),
        "yolo" => Ok(APPROVAL_YOLO),
        _ => Err(AppError::invalid(field, "must be prompt, auto or yolo")),
    }
}

/// Loads a host-class, non-revoked node of the workspace, or a 422 on
/// `field`.
async fn require_host_node(
    conn: &mut PgConnection,
    ws: Uuid,
    field: &str,
    node_id: &str,
) -> Result<RunnerNode, AppError> {
    match qe::get_workspace_node(&mut *conn, ws, node_id.trim())
        .await
        .map_err(db)?
    {
        Some(n) if n.revoked_at.is_none() && node_is_host(&n.backends) => Ok(n),
        _ => Err(AppError::invalid(
            field,
            "must be the id of a host runner node enrolled in this workspace",
        )),
    }
}

/// Validates a Space's execution settings against its current row (`None`
/// when creating): a locked space can't default to host or contained, and the machine
/// must be one of the workspace's host nodes. Locking a space also needs
/// [`qe::clear_space_host_overrides`] in the same transaction;
/// [`crate::store::chat_spaces::update_chat_space`] does it.
pub async fn check_space_execution(
    conn: &mut PgConnection,
    ws: Uuid,
    current: Option<&ChatSpace>,
    patch: &SpaceExecutionPatch,
) -> Result<SpaceExecutionFields, AppError> {
    let mut out = SpaceExecutionFields::default();
    if let Some(b) = &patch.default_backend {
        out.default_backend = Some(parse_backend("default_backend", b)?.to_owned());
    }
    if let Some(m) = &patch.host_approval_mode {
        out.host_approval_mode = Some(parse_approval_mode("host_approval_mode", m)?.to_owned());
    }
    out.host_locked = patch.host_locked;
    if let Some(id) = &patch.host_node_id {
        if id.trim().is_empty() {
            out.host_node_id = Some(None);
        } else {
            let n = require_host_node(conn, ws, "host_node_id", id).await?;
            out.host_node_id = Some(Some(n.id));
        }
    }
    let locked = out
        .host_locked
        .or(current.map(|c| c.host_locked))
        .unwrap_or(false);
    let default = out
        .default_backend
        .clone()
        .or(current.map(|c| c.default_backend.clone()))
        .unwrap_or_else(|| BACKEND_MICROVM.to_owned());
    if locked && is_host_class(&default) {
        return Err(AppError::invalid(
            "default_backend",
            format!(
                "a Space that never allows host can't default to {}",
                normalize_isolation(&default)
            ),
        ));
    }
    Ok(out)
}

/// Appends a system message (a marker the Mac app renders) to the chat.
async fn append_marker(
    conn: &mut PgConnection,
    chat_id: Uuid,
    body: String,
) -> Result<(), AppError> {
    one(qc::append_chat_message(
        &mut *conn,
        &AppendChatMessageParams {
            session_id: chat_id,
            role: "system".to_owned(),
            body_md: body,
            context_refs: json!([]),
            citations: json!([]),
            ..AppendChatMessageParams::default()
        },
    )
    .await)?;
    Ok(())
}

/// The name a marker gives a host machine: the chosen node, else the only
/// (or first online) host node, else "your Mac".
fn host_label(host_node_id: Option<&str>, nodes: &[RunnerNode], now: DateTime<Utc>) -> String {
    if let Some(id) = host_node_id
        && let Some(n) = nodes.iter().find(|n| n.id == id)
    {
        return n.name.clone();
    }
    if let Some(id) = host_node_id {
        return id.to_owned();
    }
    nodes
        .iter()
        .find(|n| node_online(n, now))
        .or(nodes.first())
        .map_or_else(|| "your Mac".to_owned(), |n| n.name.clone())
}

impl Service {
    /// The workspace's host runner nodes (not revoked).
    pub async fn list_host_nodes(&self, ws: Uuid) -> Result<Vec<HostNodeView>, AppError> {
        let now = Utc::now();
        Ok(qe::list_host_nodes(&self.pool, ws)
            .await
            .map_err(db)?
            .iter()
            .map(|n| HostNodeView::from_node(n, now))
            .collect())
    }

    /// Where the person's chat runs.
    pub async fn get_chat_execution(
        &self,
        ws: Uuid,
        user: Uuid,
        chat_id: Uuid,
    ) -> Result<ChatExecutionView, AppError> {
        self.get_chat_execution_with_pinned(ws, user, chat_id, &[])
            .await
    }

    /// Where the person's chat runs, excluding live `vesper-tui --local` pinned nodes.
    pub async fn get_chat_execution_with_pinned(
        &self,
        ws: Uuid,
        user: Uuid,
        chat_id: Uuid,
        pinned_node_ids: &[String],
    ) -> Result<ChatExecutionView, AppError> {
        let mut conn = self.pool.acquire().await.map_err(db)?;
        let chat = match qc::get_chat_session(&mut *conn, chat_id, ws)
            .await
            .map_err(db)?
        {
            Some(c) if c.created_by == user => c,
            _ => return Err(AppError::not_found()),
        };
        chat_execution_view_with_pinned(&mut conn, &chat, pinned_node_ids).await
    }

    /// Changes where the person's chat runs. Allowed while a turn runs: the
    /// change applies from the next turn the person starts (an approval
    /// mode change also applies to the running host turn).
    pub async fn update_chat_execution(
        &self,
        ws: Uuid,
        user: Uuid,
        chat_id: Uuid,
        input: ChatExecutionUpdate,
    ) -> Result<ChatExecutionView, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let chat = lock_chat(&mut tx, ws, user, chat_id).await?;
        let before = resolve_chat_execution(&mut tx, &chat).await?;
        let mut override_ = chat.backend_override.clone();
        let mut node = chat.host_node_id.clone();
        let mut approval = chat.host_approval_mode.clone();
        let mut chose = None;
        if let Some(b) = &input.backend {
            let b = b.trim().to_ascii_lowercase();
            chose = Some(b.clone());
            override_ = match b.as_str() {
                "default" => None,
                other => Some(parse_backend("backend", other)?.to_owned()),
            };
            if override_.as_deref().is_some_and(is_host_class) && before.locked {
                let space = before.space_name.as_deref().unwrap_or("This chat's Space");
                return Err(AppError::conflict(format!("{space} never allows host")));
            }
        }
        if let Some(id) = &input.host_node_id {
            node = if id.trim().is_empty() {
                None
            } else {
                Some(require_host_node(&mut tx, ws, "host_node_id", id).await?.id)
            };
        }
        if let Some(m) = &input.approval_mode {
            approval = Some(parse_approval_mode("approval_mode", m)?.to_owned());
        }
        qe::set_chat_execution(
            &mut *tx,
            chat.id,
            override_.as_deref(),
            node.as_deref(),
            approval.as_deref(),
        )
        .await
        .map_err(db)?;
        if let Some(plan) = input.plan_mode
            && plan != chat.plan_mode
        {
            one(qc::set_chat_plan_mode(&mut *tx, chat.id, plan).await)?;
        }
        let clear = input.clear_host_tool_allows.unwrap_or(false);
        if clear || input.remove_host_tool_allows.is_some() {
            let labels = input.remove_host_tool_allows.clone().unwrap_or_default();
            let next = remove_host_tool_allows(&chat.host_tool_allows, &labels, clear);
            qe::set_chat_host_tool_allows(&mut *tx, chat.id, &next)
                .await
                .map_err(db)?;
        }
        let chat = one(qc::get_chat_session(&mut *tx, chat.id, ws).await)?;
        let after = resolve_chat_execution(&mut tx, &chat).await?;
        if let Some(chose) = chose
            && (chat.backend_override != before.backend_override || after.backend != before.backend)
        {
            let nodes = qe::list_host_nodes(&mut *tx, ws).await.map_err(db)?;
            let marker = if chose == "default" {
                marker_following_space_default(after.backend)
            } else if is_host_class(after.backend) {
                let label = host_label(after.host_node_id.as_deref(), &nodes, Utc::now());
                if after.backend == BACKEND_CONTAINED {
                    marker_switched_to_contained(&label)
                } else {
                    marker_switched_to_host(&label)
                }
            } else {
                MARKER_SWITCHED_TO_MICROVM.to_owned()
            };
            append_marker(&mut tx, chat.id, marker).await?;
        } else if is_host_class(after.backend) && after.host_node_id != before.host_node_id {
            let nodes = qe::list_host_nodes(&mut *tx, ws).await.map_err(db)?;
            let label = match after.host_node_id.as_deref() {
                Some(id) => host_label(Some(id), &nodes, Utc::now()),
                None => "any online host".to_owned(),
            };
            let marker = if after.backend == BACKEND_CONTAINED {
                marker_switched_to_contained(&label)
            } else {
                marker_switched_to_host(&label)
            };
            append_marker(&mut tx, chat.id, marker).await?;
        }
        // A running host or contained turn picks up a new approval mode at
        // its next tool call.
        if after.approval_mode != before.approval_mode
            && let Some(run_id) = chat.current_run_id
            && let Some(run) = q::lock_run(&mut *tx, run_id).await.map_err(db)?
            && is_host_class(run_isolation(&run.resolved_spec))
            && let Some(mut opts) = run
                .resolved_spec
                .get("harness_options")
                .and_then(Value::as_object)
                .cloned()
        {
            opts.insert(
                OPTION_HOST_APPROVALS.to_owned(),
                Value::String(after.approval_mode.to_owned()),
            );
            let mut raw = run.resolved_spec.clone();
            raw["harness_options"] = Value::Object(opts);
            q::set_run_spec(&mut *tx, &raw, run.id).await.map_err(db)?;
        }
        let view = chat_execution_view(&mut tx, &chat).await?;
        tx.commit().await.map_err(db)?;
        Ok(view)
    }

    /// Runs a turn that waits for its offline host machine in a microVM
    /// instead. A segment that never ran just moves; one that ran ends, and
    /// the waiting message starts a microVM segment with the conversation as
    /// a handoff. 409 unless a turn is waiting for its host.
    pub async fn run_pending_turn_in_microvm(
        &self,
        ws: Uuid,
        user: Uuid,
        chat_id: Uuid,
    ) -> Result<ChatExecutionView, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let chat = lock_chat(&mut tx, ws, user, chat_id).await?;
        let view = chat_execution_view(&mut tx, &chat).await?;
        if !view.waiting_for_host {
            return Err(AppError::conflict(
                "no turn is waiting for its host machine",
            ));
        }
        let Some(run_id) = chat.current_run_id else {
            return Err(AppError::conflict(
                "no turn is waiting for its host machine",
            ));
        };
        let run = one(q::lock_run(&mut *tx, run_id).await)?;
        let Some((turn_id, _, input_message)) =
            qe::pending_turn(&mut *tx, run.id).await.map_err(db)?
        else {
            return Err(AppError::conflict(
                "no turn is waiting for its host machine",
            ));
        };
        let nodes = qe::list_host_nodes(&mut *tx, ws).await.map_err(db)?;
        let label = host_label(run_host_node(&run.resolved_spec), &nodes, Utc::now());
        let executed = run.harness_session_id.is_some()
            || qe::run_has_executed(&mut *tx, run.id).await.map_err(db)?;
        let mut chat = chat;
        if !executed {
            // Nothing ran on host yet: the same segment and turn move.
            let mut raw = run.resolved_spec.clone();
            if let Some(opts) = raw
                .get_mut("harness_options")
                .and_then(Value::as_object_mut)
            {
                for k in [OPTION_ISOLATION, OPTION_HOST_NODE, OPTION_HOST_APPROVALS] {
                    opts.remove(k);
                }
            }
            q::set_run_spec(&mut *tx, &raw, run.id).await.map_err(db)?;
            sqlx::query(
                "UPDATE runs SET assigned_node_id = NULL, runner_id = NULL, updated_at = now() WHERE id = $1",
            )
            .bind(run.id)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
            event(
                &mut tx,
                run.id,
                "lifecycle",
                json!({"state": "execution_backend_moved", "isolation": BACKEND_MICROVM}),
            )
            .await
            .map_err(db)?;
        } else {
            // The host segment holds a session: end it and start a microVM
            // one with the waiting message.
            qe::end_pending_turn_for_backend_move(&mut *tx, turn_id)
                .await
                .map_err(db)?;
            chat = end_chat_segment(
                &mut tx,
                chat,
                "Host machine offline; continued in a microVM.",
                SEGMENT_REASON_BACKEND_CHANGED,
            )
            .await?;
            let (c, _, _) = self
                .start_chat_turn(
                    &mut tx,
                    chat,
                    &input_message,
                    "medium",
                    false,
                    self.handoff_budget(),
                    self.rollover_context_tokens,
                    ChatTurnOptions {
                        person_initiated: true,
                        force_microvm: true,
                        ..ChatTurnOptions::default()
                    },
                )
                .await?;
            chat = c;
        }
        append_marker(&mut tx, chat.id, marker_ran_in_microvm_instead(&label)).await?;
        one(qc::bump_chat_revision(&mut *tx, chat.id).await)?;
        let chat = one(qc::get_chat_session(&mut *tx, chat.id, ws).await)?;
        let view = chat_execution_view(&mut tx, &chat).await?;
        tx.commit().await.map_err(db)?;
        Ok(view)
    }

    /// A persona asks to move its chat: to microVM (applied at once), from
    /// host to contained (a privilege drop, applied at once), or otherwise to
    /// host or contained (a card the person approves). `run_id` is the caller's run;
    /// `persona_id` the calling persona, when known (else the chat's
    /// speaker).
    pub async fn propose_execution_backend(
        &self,
        ws: Uuid,
        run_id: Uuid,
        persona_id: Option<Uuid>,
        input: ProposeExecutionBackendInput,
    ) -> Result<ProposeExecutionBackendResult, AppError> {
        let backend = parse_backend("backend", &input.backend)?;
        let mut tx = self.pool.begin().await.map_err(db)?;
        let run = one(q::get_run(&mut *tx, run_id, ws).await)?;
        if run.purpose != PURPOSE_CHAT || run.state != "running" {
            return Err(AppError::conflict(
                "propose_execution_backend only works while answering a message in a chat",
            ));
        }
        let found = qc::chat_session_for_run(&mut *tx, Some(run.id))
            .await
            .map_err(db)?
            .ok_or_else(|| AppError::conflict("this chat run is no longer attached to a chat"))?;
        let chat = one(qc::lock_chat_session(&mut *tx, found.id, ws).await)?;
        let ps = owner_personas(&mut tx, &chat).await?;
        let by = persona_id
            .filter(|id| ps.iter().any(|p| p.id == *id))
            .or_else(|| chat_speaker_id(&chat).filter(|s| ps.iter().any(|p| p.id == *s)));
        let by_name = by
            .and_then(|id| ps.iter().find(|p| p.id == id))
            .map_or_else(|| "the Assistant".to_owned(), |p| p.name.trim().to_owned());
        let resolved = resolve_chat_execution(&mut tx, &chat).await?;

        if backend == BACKEND_MICROVM {
            qe::set_chat_execution(
                &mut *tx,
                chat.id,
                Some(BACKEND_MICROVM),
                chat.host_node_id.as_deref(),
                chat.host_approval_mode.as_deref(),
            )
            .await
            .map_err(db)?;
            append_marker(&mut tx, chat.id, marker_switched_to_microvm_by(&by_name)).await?;
            tx.commit().await.map_err(db)?;
            return Ok(ProposeExecutionBackendResult {
                state: "applied".to_owned(),
                proposal_id: None,
                tell_the_person: "Done: this chat's next turns run in an isolated microVM. This turn finishes where it is.".to_owned(),
            });
        }

        if resolved.locked {
            append_marker(&mut tx, chat.id, MARKER_HOST_REFUSED_LOCKED.to_owned()).await?;
            tx.commit().await.map_err(db)?;
            return Err(AppError::conflict(
                "This chat's Space never allows host; keep working in the microVM",
            ));
        }
        let host_node_id = match input.host_node_id.as_deref().map(str::trim) {
            Some(id) if !id.is_empty() => {
                Some(require_host_node(&mut tx, ws, "host_node_id", id).await?.id)
            }
            _ => None,
        };
        let node_changes =
            host_node_id.is_some() && host_node_id.as_deref() != resolved.host_node_id.as_deref();
        if resolved.backend == backend && !node_changes {
            let place = if backend == BACKEND_CONTAINED {
                "in a sandbox on the person's machine"
            } else {
                "directly on the person's machine"
            };
            return Ok(ProposeExecutionBackendResult {
                state: "unchanged".to_owned(),
                proposal_id: None,
                tell_the_person: format!(
                    "Nothing to switch: turns the person starts in this chat already run {place}."
                ),
            });
        }
        if resolved.backend == BACKEND_HOST && backend == BACKEND_CONTAINED && !node_changes {
            // Host -> contained on the same machine only takes access away: no approval needed.
            qe::set_chat_execution(
                &mut *tx,
                chat.id,
                Some(BACKEND_CONTAINED),
                chat.host_node_id.as_deref(),
                chat.host_approval_mode.as_deref(),
            )
            .await
            .map_err(db)?;
            let nodes = qe::list_host_nodes(&mut *tx, ws).await.map_err(db)?;
            let label = host_label(resolved.host_node_id.as_deref(), &nodes, Utc::now());
            append_marker(&mut tx, chat.id, marker_switched_to_contained(&label)).await?;
            tx.commit().await.map_err(db)?;
            return Ok(ProposeExecutionBackendResult {
                state: "applied".to_owned(),
                proposal_id: None,
                tell_the_person: format!(
                    "Done: this chat's next turns run on {label} inside a sandbox (no files outside the workspace, network only through the allowlisted proxy). This turn finishes where it is."
                ),
            });
        }
        let reason = input.reason.trim().to_owned();
        let n = reason.chars().count();
        if n == 0 || n > MAX_EXECUTION_PROPOSAL_REASON_LEN {
            return Err(AppError::invalid(
                "reason",
                format!("say why in 1–{MAX_EXECUTION_PROPOSAL_REASON_LEN} characters"),
            ));
        }
        let nodes = qe::list_host_nodes(&mut *tx, ws).await.map_err(db)?;
        if nodes.is_empty() {
            return Err(AppError::conflict(
                "the person has no host machine enrolled; keep working in the microVM",
            ));
        }
        qe::supersede_pending_execution_backend_proposals(&mut *tx, chat.id)
            .await
            .map_err(db)?;
        let pending = qe::count_pending_execution_backend_proposals(&mut *tx, chat.id)
            .await
            .map_err(db)?;
        if pending >= MAX_PENDING_EXECUTION_PROPOSALS {
            return Err(AppError::conflict(
                "switch proposals are already waiting in this chat; ask the person to decide those first",
            ));
        }
        let prop = qe::create_execution_backend_proposal(
            &mut *tx,
            &qe::CreateExecutionBackendProposalParams {
                workspace_id: ws,
                user_id: chat.created_by,
                chat_id: chat.id,
                run_id: Some(run.id),
                proposed_by: by,
                backend: backend.to_owned(),
                host_node_id: host_node_id.clone(),
                reason,
                approval_mode: resolved.approval_mode.to_owned(),
            },
        )
        .await
        .map_err(db)?;
        one(qc::bump_chat_revision(&mut *tx, chat.id).await)?;
        sync_coordinator_child_state(&mut tx, chat.id).await?;
        tx.commit().await.map_err(db)?;
        let label = host_label(
            host_node_id.as_deref().or(resolved.host_node_id.as_deref()),
            &nodes,
            Utc::now(),
        );
        let (place, why) = if backend == BACKEND_CONTAINED {
            (
                format!("in a sandbox on {label}"),
                "why you need their machine's tools",
            )
        } else {
            (format!("on {label}"), "why you need their machine")
        };
        Ok(ProposeExecutionBackendResult {
            state: "pending".to_owned(),
            proposal_id: Some(prop.id),
            tell_the_person: format!(
                "The person now sees a card asking to run this chat {place}. Tell them in a sentence or two {why}, then end your turn now. Don't claim you switched: if they approve, Vesper starts your next turn there."
            ),
        })
    }

    /// The chat's switch proposals, oldest first.
    pub async fn list_execution_backend_proposals(
        &self,
        ws: Uuid,
        user: Uuid,
        chat_id: Uuid,
    ) -> Result<Vec<ExecutionBackendProposalView>, AppError> {
        let mut conn = self.pool.acquire().await.map_err(db)?;
        let chat = match qc::get_chat_session(&mut *conn, chat_id, ws)
            .await
            .map_err(db)?
        {
            Some(c) if c.created_by == user => c,
            _ => return Err(AppError::not_found()),
        };
        let rows = qe::list_execution_backend_proposals(&mut *conn, chat.id)
            .await
            .map_err(db)?;
        proposal_views(&mut conn, &chat, &rows).await
    }

    /// Approves or declines a pending switch proposal. Approving switches the
    /// chat to the proposal's backend (host or contained) and starts the persona's next turn there (person-started)
    /// when the chat is idle, or queues a follow-up when it's busy.
    pub async fn decide_execution_backend_proposal(
        &self,
        ws: Uuid,
        user: Uuid,
        chat_id: Uuid,
        proposal_id: Uuid,
        approve: bool,
        approval_mode: Option<String>,
    ) -> Result<ExecutionBackendProposalView, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let chat = lock_chat(&mut tx, ws, user, chat_id).await?;
        let prop = qe::lock_execution_backend_proposal(&mut *tx, proposal_id, chat.id)
            .await
            .map_err(db)?
            .ok_or_else(AppError::not_found)?;
        if prop.state != "pending" {
            return Err(AppError::conflict(format!(
                "this proposal was already {}",
                prop.state
            )));
        }
        let mode = match approval_mode.as_deref().map(str::trim) {
            Some(m) if !m.is_empty() => Some(parse_approval_mode("approval_mode", m)?),
            _ => None,
        };
        if !approve {
            let decided =
                qe::decide_execution_backend_proposal(&mut *tx, prop.id, "declined", None)
                    .await
                    .map_err(db)?;
            one(qc::bump_chat_revision(&mut *tx, chat.id).await)?;
            sync_coordinator_child_state(&mut tx, chat.id).await?;
            let view = proposal_views(&mut tx, &chat, std::slice::from_ref(&decided)).await?;
            tx.commit().await.map_err(db)?;
            return view.into_iter().next().ok_or_else(AppError::not_found);
        }
        let resolved = resolve_chat_execution(&mut tx, &chat).await?;
        if resolved.locked {
            let space = resolved
                .space_name
                .as_deref()
                .unwrap_or("This chat's Space");
            return Err(AppError::conflict(format!("{space} never allows host")));
        }
        let mode =
            mode.unwrap_or_else(|| crate::execution::normalize_approval_mode(&prop.approval_mode));
        let node = prop.host_node_id.clone().or(chat.host_node_id.clone());
        let target = if normalize_isolation(&prop.backend) == BACKEND_CONTAINED {
            BACKEND_CONTAINED
        } else {
            BACKEND_HOST
        };
        qe::set_chat_execution(&mut *tx, chat.id, Some(target), node.as_deref(), Some(mode))
            .await
            .map_err(db)?;
        let nodes = qe::list_host_nodes(&mut *tx, ws).await.map_err(db)?;
        let after = {
            let c = one(qc::get_chat_session(&mut *tx, chat.id, ws).await)?;
            resolve_chat_execution(&mut tx, &c).await?
        };
        let label = host_label(after.host_node_id.as_deref(), &nodes, Utc::now());
        let (marker, place) = if target == BACKEND_CONTAINED {
            (
                marker_switched_to_contained_approved(&label),
                format!("{label} (sandboxed)"),
            )
        } else {
            (marker_switched_to_host_approved(&label), label)
        };
        append_marker(&mut tx, chat.id, marker).await?;
        let decided =
            qe::decide_execution_backend_proposal(&mut *tx, prop.id, "approved", Some(mode))
                .await
                .map_err(db)?;
        let chat = one(qc::get_chat_session(&mut *tx, chat.id, ws).await)?;
        self.continue_on_host(&mut tx, chat, prop.proposed_by, &place)
            .await?;
        let chat = one(qc::bump_chat_revision(&mut *tx, chat_id).await)?;
        sync_coordinator_child_state(&mut tx, chat.id).await?;
        let view = proposal_views(&mut tx, &chat, std::slice::from_ref(&decided)).await?;
        tx.commit().await.map_err(db)?;
        view.into_iter().next().ok_or_else(AppError::not_found)
    }

    /// After the person approves a switch: the persona's next turn on host
    /// when the chat can take one now (no fake user message), else a queued
    /// follow-up that starts it once the chat is idle.
    async fn continue_on_host(
        &self,
        conn: &mut PgConnection,
        mut chat: ChatSession,
        persona: Option<Uuid>,
        label: &str,
    ) -> Result<(), AppError> {
        if chat.archived {
            return Ok(());
        }
        let mut busy = chat.state == "running" || chat.interrupt_message_id.is_some();
        if !busy && let Some(run_id) = chat.current_run_id {
            let run = one(q::lock_run(&mut *conn, run_id).await)?;
            let ended = TERMINAL.contains(&run.state.as_str());
            if ended {
                // The segment ended (idle cleanup); the turn starts a fresh one.
                let state = chat.state.clone();
                chat = one(qc::set_chat_run_state(&mut *conn, chat.id, None, &state).await)?;
            } else if run.state != "waiting" {
                busy = true;
            }
        }
        if busy {
            let queued: i64 =
                sqlx::query_scalar("SELECT count(*) FROM chat_followups WHERE session_id = $1")
                    .bind(chat.id)
                    .fetch_one(&mut *conn)
                    .await
                    .map_err(db)?;
            if queued < MAX_CHAT_FOLLOWUPS {
                sqlx::query("INSERT INTO chat_followups (session_id, body) VALUES ($1, $2)")
                    .bind(chat.id)
                    .bind(format!("Continue on {label}: I approved the switch."))
                    .execute(&mut *conn)
                    .await
                    .map_err(db)?;
            }
            return Ok(());
        }
        if let Some(p) = persona {
            let ps = owner_personas(conn, &chat).await?;
            if ps.iter().any(|x| x.id == p) {
                chat = one(qc::set_chat_speaker(
                    &mut *conn,
                    &qc::SetChatSpeakerParams {
                        id: chat.id,
                        speaker_persona_id: Some(p),
                        queued_persona_ids: Vec::new(),
                        relay_turns: 0,
                        relay_limit: chat.relay_limit,
                    },
                )
                .await)?;
            }
        }
        let body = format!(
            "The person approved running this chat on {label}. This turn runs there: continue the task you asked to switch for."
        );
        self.start_chat_turn(
            conn,
            chat,
            &body,
            "medium",
            false,
            self.handoff_budget(),
            self.rollover_context_tokens,
            ChatTurnOptions {
                person_initiated: true,
                ..ChatTurnOptions::default()
            },
        )
        .await?;
        Ok(())
    }
}

/// Builds the chat's [`ChatExecutionView`].
pub async fn chat_execution_view(
    conn: &mut PgConnection,
    chat: &ChatSession,
) -> Result<ChatExecutionView, AppError> {
    chat_execution_view_with_pinned(conn, chat, &[]).await
}

/// Builds the chat's [`ChatExecutionView`], excluding `pinned_node_ids` from
/// alternatives and multi-runner visibility.
pub async fn chat_execution_view_with_pinned(
    conn: &mut PgConnection,
    chat: &ChatSession,
    pinned_node_ids: &[String],
) -> Result<ChatExecutionView, AppError> {
    use vesper_runner_base::store::node_scheduler::{
        NodeScheduleRequirements, ScheduleOutcome, evaluate_runner_visibility,
        evaluate_schedule_outcome, list_workspace_runner_nodes,
    };

    let (all_nodes, db_now) = list_workspace_runner_nodes(&mut *conn, chat.workspace_id)
        .await
        .map_err(db)?;
    let now = db_now;
    let resolved = resolve_chat_execution(conn, chat).await?;
    let nodes = qe::list_host_nodes(&mut *conn, chat.workspace_id)
        .await
        .map_err(db)?;
    let host_node = match resolved.host_node_id.as_deref() {
        Some(id) => match nodes.iter().find(|n| n.id == id) {
            Some(n) => Some(HostNodeView::from_node(n, now)),
            None => qe::get_workspace_node(&mut *conn, chat.workspace_id, id)
                .await
                .map_err(db)?
                .map(|n| HostNodeView::from_node(&n, now)),
        },
        None => None,
    };
    let mut current_backend = None;
    let mut waiting_for_host = false;
    let mut waiting_for_runner = false;
    let mut waiting_since = None;
    let mut unplaced_reason = None;
    let mut assigned_node_id: Option<String> = None;
    let mut vis_reqs = NodeScheduleRequirements::new().with_isolation(resolved.backend);
    if is_host_class(resolved.backend)
        && let Some(pin) = resolved.host_node_id.as_deref()
    {
        vis_reqs = vis_reqs.with_pinned_node(pin);
    }
    if let Some(run_id) = chat.current_run_id
        && let Some(run) = q::get_run(&mut *conn, run_id, chat.workspace_id)
            .await
            .map_err(db)?
    {
        let iso = run_isolation(&run.resolved_spec);
        current_backend = Some(iso.to_owned());
        assigned_node_id = run.assigned_node_id.clone();
        vis_reqs = NodeScheduleRequirements::new()
            .merged_with_resolved_spec(&run.resolved_spec)
            .with_harness(run.harness.clone());
        if let Some((turn, started_at, _)) =
            qe::pending_turn(&mut *conn, run.id).await.map_err(db)?
        {
            vis_reqs.placement = crate::store::placement::for_turn(conn, run.id, Some(turn))
                .await
                .map_err(db)?;
            if is_host_class(iso) {
                let available = match run_host_node(&run.resolved_spec) {
                    Some(pin) => nodes.iter().any(|n| n.id == pin && node_online(n, now)),
                    None => nodes.iter().any(|n| node_online(n, now)),
                };
                if !available {
                    waiting_for_host = true;
                    waiting_since = Some(started_at);
                }
            }
            if let ScheduleOutcome::Unplaced(reason) =
                evaluate_schedule_outcome(&all_nodes, assigned_node_id.as_deref(), &vis_reqs, now)
            {
                waiting_for_runner = true;
                if waiting_since.is_none() {
                    waiting_since = Some(started_at);
                }
                unplaced_reason = Some(reason.as_str().to_owned());
            }
        }
    }
    let visibility = evaluate_runner_visibility(
        &all_nodes,
        &vis_reqs,
        assigned_node_id.as_deref(),
        now,
        pinned_node_ids,
    );
    let host_runs = qe::chat_host_runs(&mut *conn, chat.id).await.map_err(db)?;
    let host_run_ids: Vec<Uuid> = host_runs.iter().map(|(id, _)| *id).collect();
    let contained_run_ids: Vec<Uuid> = host_runs
        .iter()
        .filter(|(_, iso)| iso == BACKEND_CONTAINED)
        .map(|(id, _)| *id)
        .collect();
    Ok(ChatExecutionView {
        backend: resolved.backend.to_owned(),
        backend_override: resolved.backend_override.clone(),
        space_default: resolved.space_default.to_owned(),
        locked: resolved.locked,
        current_backend,
        host_node,
        approval_mode: resolved.approval_mode.to_owned(),
        plan_mode: chat.plan_mode,
        waiting_for_host,
        waiting_since,
        host_run_ids,
        contained_run_ids,
        host_nodes: nodes
            .iter()
            .map(|n| HostNodeView::from_node(n, now))
            .collect(),
        host_tool_allows: HostToolAllowView::list(&chat.host_tool_allows),
        placement_settings_visible: visibility.placement_settings_visible,
        show_runner_chip: visibility.show_runner_chip,
        assigned_node: visibility.assigned_node.map(RunnerChoiceView::from),
        alternatives: visibility
            .alternatives
            .into_iter()
            .map(RunnerChoiceView::from)
            .collect(),
        waiting_for_runner,
        stranded: visibility.stranded,
        waiting_node_name: visibility.waiting_node_name,
        unplaced_reason,
    })
}

async fn proposal_views(
    conn: &mut PgConnection,
    chat: &ChatSession,
    rows: &[ExecutionBackendProposal],
) -> Result<Vec<ExecutionBackendProposalView>, AppError> {
    let now = Utc::now();
    let ps = if rows.iter().any(|r| r.proposed_by.is_some()) {
        owner_personas(conn, chat).await?
    } else {
        Vec::new()
    };
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let host_node = match r.host_node_id.as_deref() {
            Some(id) => qe::get_workspace_node(&mut *conn, chat.workspace_id, id)
                .await
                .map_err(db)?
                .map(|n| HostNodeView::from_node(&n, now)),
            None => None,
        };
        out.push(ExecutionBackendProposalView {
            id: r.id,
            chat_id: r.chat_id,
            proposed_by: r
                .proposed_by
                .and_then(|id| ps.iter().find(|p| p.id == id))
                .map(PersonaSummaryView::from_persona),
            proposed_by_id: r.proposed_by,
            backend: r.backend.clone(),
            host_node,
            reason: r.reason.clone(),
            approval_mode: r.approval_mode.clone(),
            state: r.state.clone(),
            created_at: r.created_at,
            decided_at: r.decided_at,
        });
    }
    Ok(out)
}

/// The execution backend and override of each of the workspace's chats in
/// `chat_ids`, for chat lists.
pub use crate::store::execution::chat_execution_backends;

#[cfg(test)]
#[path = "execution_tests.rs"]
mod tests;
