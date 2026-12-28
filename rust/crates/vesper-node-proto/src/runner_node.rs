//! Wire protocol for the Three-Plane Architecture compute runner channel
//! (`vesper serve` Control Plane <-> `vesper runner` Compute Node over
//! outbound WebSocket `WS /api/v1/runner-nodes/ws`).
//!
//! Pure Layer-0 `serde` types only — no `uuid`, `chrono`, `tokio`, `sqlx`, or
//! FFI dependencies so `vesper-transport`, `vesper-realtime`, `vesper-http`,
//! `vesper-runner`, `vesper-node`, and `vesper-tui` share a single compiled
//! protocol contract without coupling `vesper-client` / `VesperClientFFI`.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Policy enforcement mode for a local runner turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunnerPolicyMode {
    /// Default-deny mutating/shell tools until approved in the TUI.
    #[default]
    InteractivePrompt,
    /// Auto-allow all tool calls (`--yolo`).
    Yolo,
    /// Automatically enforce run scopes (microVM parity mode).
    VmAuto,
    /// No built-in tools or MCP. An older node must reject this assignment
    /// instead of ignoring an optional restriction.
    NoTools,
    /// A read-only wake may use only the server's restricted MCP surface.
    WispReadOnly,
}

/// Interactive tool approval verdict returned by the TUI user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum RunnerPolicyDecision {
    AllowOnce,
    AllowSession,
    Deny {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
}

/// Token / cost usage summary reported when a local turn finishes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RunnerTurnUsage {
    #[serde(default)]
    pub input_tokens: i64,
    #[serde(default)]
    pub output_tokens: i64,
    #[serde(default)]
    pub cache_read_tokens: i64,
    #[serde(default)]
    pub cache_write_tokens: i64,
    #[serde(default)]
    pub cost_usd: f64,
    /// The prompt size of the turn's latest model request: what the chat's
    /// context meter and auto-rollover read. 0 when unknown. A mid-turn
    /// [`RunnerTurnEvent::Usage`] carrying only this reports the context as
    /// it grows; the turn's settlement carries the final value.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub context_tokens: i64,
}

fn is_zero(n: &i64) -> bool {
    *n == 0
}

/// A single normalized event emitted during a local turn.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RunnerTurnEvent {
    Lifecycle {
        state: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    TextDelta {
        delta: String,
    },
    ThinkingDelta {
        delta: String,
    },
    ToolCall {
        call_id: String,
        tool: String,
        #[serde(default)]
        input: Value,
    },
    ToolResult {
        call_id: String,
        tool: String,
        #[serde(default)]
        output: Value,
        #[serde(default)]
        is_error: bool,
    },
    PlanUpdate {
        steps: Vec<Value>,
    },
    Usage {
        usage: RunnerTurnUsage,
    },
    ApprovalRequired {
        call_id: String,
        tool: String,
        #[serde(default)]
        input: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
    },
    Error {
        message: String,
    },
    /// A canonical harness event (`message`, `tool_call`, `plan`, …) exactly
    /// as the run's `run_events` keep it, already redacted by the node. The
    /// control plane stores it and publishes it live as a `run.event`, so
    /// clients merge the live and stored copies as one event. Of the other
    /// variants only `TextDelta` is published live (as `chat.delta`).
    RunEvent {
        event_type: String,
        #[serde(default)]
        payload: Value,
    },
}

/// The `state` of the lifecycle run event a node sends for each main turn,
/// carrying its stage timings. The control plane adds `queue_wait_ms` when it
/// stores the event.
pub const TURN_TIMING_STATE: &str = "turn_timing";

/// Current wire protocol version spoken between control plane and compute nodes.
pub const RUNNER_NODE_PROTOCOL_VERSION: u32 = 1;

/// Prefix for single-use runner node enrollment codes (`vre_…`).
pub const RUNNER_ENROLL_PREFIX: &str = "vre_";

/// Prefix for long-lived revocable runner node bearer credentials (`vrn_…`).
pub const RUNNER_TOKEN_PREFIX: &str = "vrn_";

/// HTTP route path for redeeming a `vre_…` enrollment code into a `vrn_…` credential.
pub const RUNNER_NODE_ENROLL_PATH: &str = "/api/v1/runner-nodes/enroll";

/// Outbound WebSocket route path connected by enrolled compute nodes.
pub const RUNNER_NODE_WS_PATH: &str = "/api/v1/runner-nodes/ws";

/// WebSocket close code the control plane ends a node's session with when a
/// newer session of the same node id took it over. A live node only receives
/// it while another process connects with its credential (a second runner on
/// the same data dir or a copied `node.key`), so it stops rather than
/// reconnecting and taking the session back (`vesper_node`'s
/// `NodeError::Superseded`).
pub const NODE_CLOSE_SUPERSEDED: u16 = 4009;

/// Close reason sent with [`NODE_CLOSE_SUPERSEDED`].
pub const NODE_CLOSE_SUPERSEDED_REASON: &str =
    "superseded: another runner connected with this node's id and credential";

/// Default node lease / liveness TTL in seconds.
pub const DEFAULT_NODE_LEASE_TTL_SECS: u64 = 45;

/// Default node heartbeat interval in seconds.
pub const DEFAULT_NODE_HEARTBEAT_INTERVAL_SECS: u64 = 15;

/// Feature advertised in [`ServerFrame::Welcome::features`] when the control
/// plane acknowledges each settled turn with [`ServerFrame::TurnCompleteAck`].
/// A node only holds `TurnComplete`/`TurnCheckpoint` frames for re-delivery
/// when the server advertised it, so new nodes keep working with old servers.
pub const NODE_FEATURE_TURN_COMPLETE_ACK: &str = "turn_complete_ack";
pub const NODE_FEATURE_PREPARE_CHAT: &str = "prepare_chat";
/// Feature advertised in [`ServerFrame::Welcome::features`] when the control
/// plane saves [`ClientFrame::RefreshedLogins`]. Without it a node sends
/// rotated logins only with a settled turn's `TurnComplete`, as before.
pub const NODE_FEATURE_REFRESHED_LOGINS: &str = "refreshed_logins";
/// Feature advertised in [`ServerFrame::Welcome::features`] when the control
/// plane answers each numbered [`ClientFrame::RefreshedLogins`] with
/// [`ServerFrame::RefreshedLoginsAck`]. A node then keeps a sent login until
/// its outcome arrives, and sends it again when the save failed or the link
/// dropped first; without it a sent login is assumed saved, as before.
pub const NODE_FEATURE_REFRESHED_LOGINS_ACK: &str = "refreshed_logins_ack";
/// Feature advertised in [`ServerFrame::Welcome::features`] and node
/// capabilities when both sides support [`ServerFrame::ClassifyTool`] /
/// [`ClientFrame::ClassifyToolResult`] on a sidecar lane independent of
/// turn `slot_limit`.
pub const NODE_FEATURE_TOOL_CLASSIFIER: &str = "tool_classifier";
/// Capability advertised by runner nodes when a verified `git-lfs` binary is
/// available for trusted LFS filter binding.
pub const NODE_CAP_GIT_LFS: &str = "git:lfs";

/// Extra `running_leases` entries a node may report beyond its `slot_limit`
/// (turns still waiting for their completion ack); the control plane ignores
/// anything past `slot_limit + MAX_EXTRA_REPORTED_LEASES`.
/// (A node keeps up to 256 turns waiting for their completion ack.)
pub const MAX_EXTRA_REPORTED_LEASES: usize = 264;

/// A turn lease a node reports as still held: the turn it is running (or whose
/// completion it is still delivering) and the lease id the control plane
/// assigned it. The control plane only re-adopts a reported lease it can match
/// against its own persisted assignment.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunningLease {
    pub turn_id: String,
    pub lease_id: String,
}

/// Host power supply state reported by a compute node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodePowerState {
    Ac,
    Battery,
    #[default]
    Unknown,
}

impl NodePowerState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ac => "ac",
            Self::Battery => "battery",
            Self::Unknown => "unknown",
        }
    }
}

impl fmt::Display for NodePowerState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for NodePowerState {
    type Err = &'static str;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim() {
            "ac" => Ok(Self::Ac),
            "battery" => Ok(Self::Battery),
            "unknown" => Ok(Self::Unknown),
            _ => Err("invalid node power state: expected 'ac', 'battery', or 'unknown'"),
        }
    }
}

/// Administrative scheduling state of an enrolled compute node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeAdminState {
    /// Accepts new runs and warm continuation turns.
    #[default]
    Active,
    /// Accepts no new runs, but continues warm turns already bound to this node.
    Cordoned,
    /// Evicting work: accepts neither new runs nor warm turns, allowing failover.
    Draining,
}

impl NodeAdminState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Cordoned => "cordoned",
            Self::Draining => "draining",
        }
    }

    /// Whether the scheduler may place newly queued runs on this node.
    pub const fn is_schedulable_for_new_runs(self) -> bool {
        matches!(self, Self::Active)
    }

    /// Whether warm chat turns already bound to this node stay sticky to it.
    pub const fn is_eligible_for_warm_turns(self) -> bool {
        !matches!(self, Self::Draining)
    }
}

impl fmt::Display for NodeAdminState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for NodeAdminState {
    type Err = &'static str;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim() {
            "active" => Ok(Self::Active),
            "cordoned" => Ok(Self::Cordoned),
            "draining" => Ok(Self::Draining),
            _ => Err("invalid node admin state: expected 'active', 'cordoned', or 'draining'"),
        }
    }
}

/// Strength of the sandbox isolating turns executed by a runner node.
///
/// Distinct from `backends` so policy and UI can tell a real hypervisor VM
/// (`vm`) apart from Linux bubblewrap (`bwrap`), macOS Seatbelt (`seatbelt`),
/// or an unsandboxed host process (`none`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeSandboxKind {
    Vm,
    Bwrap,
    Seatbelt,
    None,
    #[default]
    Unknown,
}

impl NodeSandboxKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Vm => "vm",
            Self::Bwrap => "bwrap",
            Self::Seatbelt => "seatbelt",
            Self::None => "none",
            Self::Unknown => "unknown",
        }
    }
}

impl fmt::Display for NodeSandboxKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for NodeSandboxKind {
    type Err = &'static str;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim() {
            "vm" => Ok(Self::Vm),
            "bwrap" => Ok(Self::Bwrap),
            "seatbelt" => Ok(Self::Seatbelt),
            "none" => Ok(Self::None),
            "unknown" => Ok(Self::Unknown),
            _ => Err(
                "invalid node sandbox kind: expected 'vm', 'bwrap', 'seatbelt', 'none', or 'unknown'",
            ),
        }
    }
}

/// Host CPU, memory, and load telemetry reported in node hello and heartbeat frames.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct NodeResourceStats {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_cores: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_total_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_available_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load_1m: Option<f64>,
}

impl NodeResourceStats {
    /// Returns `true` when no resource field was populated.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.cpu_cores.is_none()
            && self.memory_total_bytes.is_none()
            && self.memory_available_bytes.is_none()
            && self.load_1m.is_none()
    }
}

/// Local storage telemetry reported in node hello and heartbeat frames.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeDiskStats {
    #[serde(default)]
    pub total_bytes: u64,
    #[serde(default)]
    pub available_bytes: u64,
    #[serde(default)]
    pub cache_bytes: u64,
    #[serde(default)]
    pub workspace_bytes: u64,
}

/// An extra MCP server the harness is configured with for a turn, beside
/// Vesper's own: a person's connector, `vesper_secrets` or a Custom App
/// server, copied from the run's resolved spec.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpServerSpec {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Reached through Vesper at `<MCP URL>/connectors/<name>` with the
    /// turn's own token rather than at `url`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub connector: bool,
}

/// Materialized instruction, skill, or context file written into the run workspace.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RulesFileSpec {
    pub path: String,
    pub content: String,
    #[serde(default)]
    pub executable: bool,
}

/// Content-addressed attachment metadata prepared by the control plane for a turn.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentDigest {
    pub attachment_id: String,
    pub filename: String,
    pub disk_path: String,
    pub content_type: String,
    #[serde(default)]
    pub size_bytes: u64,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub download_url: Option<String>,
}

/// Git repository checkout instructions prepared for a turn workspace.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoCheckoutSpec {
    pub repo_id: String,
    pub name: String,
    pub clone_url: String,
    pub target_dir: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint_branch: Option<String>,
    #[serde(default)]
    pub writable: bool,
}

/// Ephemeral turn-scoped credentials decrypted on the control plane and
/// delivered in memory to the assigned compute node.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreparedCredentialBundle {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub files: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_private_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub known_hosts: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_author_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_author_email: Option<String>,
}

/// A harness plan login a zero-DB node's VM rotated during a turn, sent back
/// in [`ClientFrame::TurnComplete`]. Refresh tokens are single-use: unless
/// the control plane saves the rotation, the next turn it assigns carries a
/// spent token and the harness is signed out. `scope` is the
/// `VESPER_*_AUTH_SCOPE` the turn's credentials named.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefreshedLogin {
    pub harness: String,
    pub scope: String,
    pub login: String,
}

impl fmt::Debug for RefreshedLogin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RefreshedLogin")
            .field("harness", &self.harness)
            .field("scope", &self.scope)
            .field("login", &REDACTED)
            .finish()
    }
}

/// What the control plane did with one [`RefreshedLogin`] of a
/// [`ClientFrame::RefreshedLogins`], in [`ServerFrame::RefreshedLoginsAck`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefreshedLoginOutcome {
    pub harness: String,
    pub scope: String,
    pub status: RefreshedLoginStatus,
    /// Why a login was refused, naming a field and never a value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefreshedLoginStatus {
    /// Stored: the next turn gets it.
    Saved,
    /// Not newer than the stored login (already saved, or an older one).
    Stale,
    /// Never going to be saved (another account or plan, another
    /// workspace, no stored login to refresh). Sending it again won't help.
    Refused,
    /// The save itself failed (a database error); worth sending again.
    Failed,
}

/// Self-contained turn execution specification sent in [`ServerFrame::AssignTurn`]
/// so compute nodes execute turns without direct Postgres access.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreparedTurnSpec {
    /// Only ordinary chat messages opted in by the control plane. Older
    /// nodes ignore this hint and continue with a one-shot invocation.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub instant_chat: bool,
    /// When a cold launch needs a history handoff, only a confirmed
    /// session hit may omit it. Old nodes use the full prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warm_prompt: Option<String>,
    pub turn_id: String,
    pub run_id: String,
    #[serde(default)]
    pub workspace_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<String>,
    #[serde(default)]
    pub seq: i32,
    pub backend: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Harness options from the run's resolved spec that the node's harness
    /// adapter needs (such as `web_search`), which the node can't derive
    /// from the policy mode. Older nodes ignore it; older servers send none.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub harness_options: BTreeMap<String, String>,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_append: Option<String>,
    #[serde(default)]
    pub hydrate_from_checkpoint: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules_files: Vec<RulesFileSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachment_digests: Vec<AttachmentDigest>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repo_checkouts: Vec<RepoCheckoutSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_token: Option<String>,
    /// MCP servers beyond Vesper's own (connectors, `vesper_secrets`,
    /// Custom App servers) from the run's resolved spec.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_servers: Vec<McpServerSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub credentials: PreparedCredentialBundle,
    #[serde(default)]
    pub policy_mode: RunnerPolicyMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    /// Bare nixpkgs attributes to have in the run VM's profile before the
    /// turn: ordered and deduplicated.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nix_packages: Vec<String>,
    /// Flake reference the packages are installed from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nix_flake_ref: Option<String>,
    /// Whether unfree packages may be installed and built.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub allow_unfree: bool,
    /// Where the turn may run: [`ISOLATION_MICROVM`] (a sandboxed node: a
    /// microVM, or bwrap on Linux), [`ISOLATION_HOST`] (directly on an
    /// enrolled host node) or [`ISOLATION_CONTAINED`] (on a host node, inside
    /// a kernel sandbox). Empty means [`ISOLATION_MICROVM`]. A node refuses a
    /// turn whose [`isolation_class`] doesn't match its own.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub isolation: String,
    /// How long a tool call's policy hook may wait for the person's live
    /// approval, in seconds (host turns in prompt mode). Zero keeps the
    /// harness's default hook timeout.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub approval_wait_secs: u64,
    /// An aside's parent run: run this turn in that run's workspace placement
    /// (its checkout or VM), with the checkout readable and nothing in it
    /// writable but a scratch directory of the turn's own. A node that can't
    /// reach that workspace runs the turn in its own, as older nodes do.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_workspace_run_id: Option<String>,
    /// Effective per-Space resource overrides resolved by `TurnCompiler` and
    /// clamped to server hard caps. Older nodes ignore this field and use
    /// baseline defaults.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_limits: Option<TurnResourceLimits>,
}

/// Server-clamped per-turn resource overrides resolved from a chat Space's
/// `resource_overrides`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnResourceLimits {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desktop_overlay_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outbox_max_files: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outbox_max_file_bytes: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_max_output_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_host_bundle_bytes: Option<u64>,
    /// Git LFS activation mode (`"auto"` | `"enabled"` | `"disabled"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lfs_mode: Option<String>,
}

impl TurnResourceLimits {
    pub fn is_empty(&self) -> bool {
        self.desktop_overlay_bytes.is_none()
            && self.outbox_max_files.is_none()
            && self.outbox_max_file_bytes.is_none()
            && self.audio_max_output_bytes.is_none()
            && self.max_host_bundle_bytes.is_none()
            && self.lfs_mode.is_none()
    }
}

impl PreparedTurnSpec {
    /// Effective Git LFS activation mode (`"auto"`, `"enabled"`, or
    /// `"disabled"`), defaulting to `"auto"` when unset or unrecognized.
    pub fn effective_lfs_mode(&self) -> &str {
        match self
            .resource_limits
            .as_ref()
            .and_then(|l| l.lfs_mode.as_deref())
            .map(str::trim)
        {
            Some("enabled") => "enabled",
            Some("disabled") => "disabled",
            _ => "auto",
        }
    }
    pub fn effective_outbox_max_files(&self) -> usize {
        self.resource_limits
            .as_ref()
            .and_then(|l| l.outbox_max_files)
            .map(|v| v.clamp(1, MAX_IMAGE_SLOTS))
            .unwrap_or(IMAGE_SLOTS)
    }

    pub fn effective_outbox_max_file_bytes(&self) -> usize {
        self.resource_limits
            .as_ref()
            .and_then(|l| l.outbox_max_file_bytes)
            .map(|v| v.clamp(1 << 20, MAX_IMAGE_BYTES))
            .unwrap_or(IMAGE_BYTES)
    }

    pub fn effective_audio_max_output_bytes(&self) -> u64 {
        self.resource_limits
            .as_ref()
            .and_then(|l| l.audio_max_output_bytes)
            .map(|v| v.clamp(1 << 20, 150 << 20))
            .unwrap_or(25 << 20)
    }

    pub fn effective_max_host_bundle_bytes(&self) -> u64 {
        self.resource_limits
            .as_ref()
            .and_then(|l| l.max_host_bundle_bytes)
            .map(|v| v.clamp(16 << 20, 1024 << 20))
            .unwrap_or(256 << 20)
    }

    pub fn effective_desktop_overlay_bytes(&self) -> u64 {
        self.resource_limits
            .as_ref()
            .and_then(|l| l.desktop_overlay_bytes)
            .map(|v| v.clamp(1 << 30, 64 << 30))
            .unwrap_or(4 << 30)
    }
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

/// A turn that runs on a sandboxed node (microVM, or bwrap on Linux).
pub const ISOLATION_MICROVM: &str = "microvm";
/// A turn that runs directly on an enrolled host node (the person's machine).
pub const ISOLATION_HOST: &str = "host";
/// A turn that runs on an enrolled host node, with the machine's own
/// toolchains, inside a kernel sandbox (Seatbelt on macOS, bubblewrap +
/// Landlock on Linux) with a per-turn egress proxy. Placed like
/// [`ISOLATION_HOST`]; the node picks the sandbox from this value.
pub const ISOLATION_CONTAINED: &str = "contained";

/// Normalizes a turn or node isolation value: anything but `host` or
/// `contained` is [`ISOLATION_MICROVM`], so an unknown or empty value never
/// widens access.
#[must_use]
pub fn normalize_isolation(raw: &str) -> &'static str {
    let raw = raw.trim();
    if raw.eq_ignore_ascii_case(ISOLATION_HOST) {
        ISOLATION_HOST
    } else if raw.eq_ignore_ascii_case(ISOLATION_CONTAINED) {
        ISOLATION_CONTAINED
    } else {
        ISOLATION_MICROVM
    }
}

/// The kind of node an isolation value runs on: [`ISOLATION_HOST`] for
/// `host` and `contained` (both run on the person's machine), else
/// [`ISOLATION_MICROVM`]. Scheduling, node pinning, the node's own refusal
/// check, locked Spaces and tool approvals all go by the class.
#[must_use]
pub fn isolation_class(raw: &str) -> &'static str {
    match normalize_isolation(raw) {
        ISOLATION_HOST | ISOLATION_CONTAINED => ISOLATION_HOST,
        _ => ISOLATION_MICROVM,
    }
}

/// Whether an isolation value runs on a host node (`host` or `contained`).
#[must_use]
pub fn is_host_class(raw: &str) -> bool {
    isolation_class(raw) == ISOLATION_HOST
}

/// Prefix of the node capability [`plan_write_guard_capability`] names.
pub const NODE_CAPABILITY_PLAN_WRITE_GUARD: &str = "plan_write_guard";

/// The capability a node advertises when it runs Plan mode turns of
/// `isolation` with their writes held by the OS: the checkout read-only,
/// only scratch space and the harness's own state writable. The node then
/// gives those turns a shell, and the control plane's tool policy lets
/// their shell calls through. Both sides go by this one value, so a turn the
/// node can't guard never gets the looser policy.
#[must_use]
pub fn plan_write_guard_capability(isolation: &str) -> String {
    format!(
        "{NODE_CAPABILITY_PLAN_WRITE_GUARD}:{}",
        normalize_isolation(isolation)
    )
}

/// Sequence-numbered turn event item streamed in [`ClientFrame::TurnEvents`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TurnEventItem {
    pub seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<String>,
    pub event: RunnerTurnEvent,
}

impl TurnEventItem {
    pub fn new(seq: u64, event: RunnerTurnEvent) -> Self {
        Self {
            seq,
            timestamp: None,
            event,
        }
    }
}

impl From<(u64, RunnerTurnEvent)> for TurnEventItem {
    fn from((seq, event): (u64, RunnerTurnEvent)) -> Self {
        Self::new(seq, event)
    }
}

impl From<TurnEventItem> for RunnerTurnEvent {
    fn from(item: TurnEventItem) -> Self {
        item.event
    }
}

/// Long-lived auxiliary workload hosted on a compute node alongside turn workers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkloadKind {
    Playground,
    DevSession,
    DesktopVm,
    CustomApp,
    TestEnvironment,
}

/// Lifecycle command issued by the control plane in [`ServerFrame::ManageWorkload`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkloadAction {
    #[default]
    Start,
    Stop,
    Restart,
}

/// Runtime state of a compute-node workload reported in [`ClientFrame::WorkloadStatus`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkloadState {
    #[default]
    Starting,
    Running,
    Stopping,
    Stopped,
    Failed,
}

/// Specification for starting or managing a workload on a compute node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkloadSpec {
    pub workload_id: String,
    pub workspace_id: String,
    pub kind: WorkloadKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default)]
    pub config: Value,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exposed_ports: Vec<u16>,
}

/// Multiplexed reverse-tunnel transport protocol over a compute node connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TunnelProtocol {
    #[default]
    Tcp,
    Http,
    WebSocket,
    Pty,
}

/// Request from the control plane to open a multiplexed stream to a node-local port/service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TunnelOpen {
    pub tunnel_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workload_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default)]
    pub protocol: TunnelProtocol,
    pub target_host: String,
    pub target_port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

/// Header preceding binary payload bytes on a multiplexed tunnel data frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TunnelDataHeader {
    pub tunnel_id: String,
    pub seq: u64,
    pub byte_len: u32,
    #[serde(default)]
    pub eof: bool,
}

/// Kind of mid-turn node task requested by Plane 1 over [`ServerFrame::TurnJobRequest`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnJobKind {
    Subagent,
    PrGate,
    PushStage,
}

/// Request from Plane 1 asking the compute node holding `run_id`'s workspace
/// to execute an in-turn subagent, PR quality gate run, or branch push stage.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct TurnJobRequest {
    pub job_id: String,
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    pub kind: TurnJobKind,
    #[serde(default)]
    pub payload: serde_json::Value,
    /// The run's isolation (`contained` makes the node sandbox the job);
    /// empty from servers that predate it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub isolation: String,
}

/// Live progress event emitted by a mid-turn [`TurnJobRequest`] (e.g. subagent tool calls).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TurnJobEvent {
    pub job_id: String,
    pub run_id: String,
    pub kind: TurnJobKind,
    pub event: RunnerTurnEvent,
}

/// Response from a compute node settling a [`TurnJobRequest`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TurnJobResult {
    pub job_id: String,
    pub run_id: String,
    pub kind: TurnJobKind,
    pub ok: bool,
    #[serde(default)]
    pub result: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Non-turn host job categories executed on a runner node over the Node Link.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeJobKind {
    SignIn,
    ModelList,
    UsageCheck,
    VmDepsInstall,
    DockerProxyStart,
    CachePrewarm,
    CachePrune,
    StoragePrune,
    WorkspaceCleanup,
    /// Frees an ended run's workspace once the node has checked it holds no
    /// unsaved work; see [`WorkspaceReleaseRequest`].
    WorkspaceRelease,
    ChatImage,
    Inference,
    ReadWorkspaceFile,
    K8sSnapshot,
    HelmReview,
    RunnerDeploy,
    ControlPlaneUpgrade,
}

impl NodeJobKind {
    /// Capability string advertised by nodes that can execute this job kind.
    #[must_use]
    pub const fn capability(self) -> &'static str {
        match self {
            Self::SignIn => "job:sign_in",
            Self::ModelList => "job:model_list",
            Self::UsageCheck => "job:usage_check",
            Self::VmDepsInstall => "job:vm_deps",
            Self::DockerProxyStart => "job:docker_proxy",
            Self::CachePrewarm => "job:cache_prewarm",
            Self::CachePrune => "job:cache_prune",
            Self::StoragePrune => "job:storage_prune",
            Self::WorkspaceCleanup => "job:workspace_cleanup",
            Self::WorkspaceRelease => "job:workspace_release",
            Self::ChatImage => "job:chat_image",
            Self::Inference => "job:inference",
            Self::ReadWorkspaceFile => "job:read_workspace_file",
            Self::RunnerDeploy => "job:runner_deploy",
            Self::ControlPlaneUpgrade => "job:control_plane_upgrade",
            Self::HelmReview => "job:helm_review",
            Self::K8sSnapshot => "job:k8s_snapshot",
        }
    }
}

/// Payload of a [`NodeJobKind::WorkspaceRelease`] job: the control plane's
/// go-ahead to free the workspace of `run_id`, an ended run this node held
/// whose work no checkpoint vouches for (one failed, or none ran after the
/// last turn).
///
/// The node removes the workspace only when it holds no work that exists
/// nowhere else, and otherwise keeps it and reports where that work is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceReleaseRequest {
    pub run_id: String,
    /// Commits Vesper itself pushed for the run's chat (its pull request
    /// heads). They count as saved even where the checkout's own
    /// remote-tracking refs never learned about them: pushes go out from a
    /// staging repository, not from the checkout.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trusted_commits: Vec<String>,
}

/// Result of a [`NodeJobKind::WorkspaceRelease`] job.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceReleaseOutcome {
    /// The workspace was removed.
    #[serde(default)]
    pub removed: bool,
    /// There was no workspace for the run on this node.
    #[serde(default)]
    pub missing: bool,
    /// Places in the workspace holding unsaved work, relative to it; the
    /// workspace was kept because of them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kept: Vec<String>,
}

/// `StoragePrune` payload key: skip run directories modified less than this
/// many seconds ago, so a scheduled prune never races a run whose directory
/// is being created. Nodes advertising [`NodeJobKind::WorkspaceRelease`]
/// honour it.
pub const STORAGE_PRUNE_MIN_AGE_SECS: &str = "min_age_secs";

/// Top-level workspace entries Vesper itself writes (rules files, run
/// scratch, harness config). They are never anyone's work, so they don't
/// keep a workspace. `lost+found` is the root of a microVM's `/workspace`
/// ext4 disk.
pub const VESPER_WORKSPACE_ENTRIES: &[&str] = &[
    "AGENTS.md",
    "CLAUDE.md",
    ".vesper-run",
    ".lazyagents",
    ".claude",
    ".codex",
    ".agents",
    "lost+found",
];

/// Hard upper bound (25 MiB) for [`NodeJobKind::ReadWorkspaceFile`] reads,
/// matching the Library/Knowledge file upload cap.
pub const MAX_WORKSPACE_FILE_READ_BYTES: usize = 25 * 1024 * 1024;

/// Allowed subdirectories under `.vesper-run/` for [`NodeJobKind::ReadWorkspaceFile`].
/// Everything else under `.vesper-run/` (such as `mcp.json`, `agy-config.json`,
/// policy scripts, auth tokens, and SSH material) is strictly refused.
const ALLOWED_VESPER_RUN_READ_DIRS: [&str; 6] = [
    "scratch",
    "outbox",
    "videos",
    "audio",
    "playground",
    "attachments",
];

/// Validates and normalizes a workspace-relative file path for
/// [`NodeJobKind::ReadWorkspaceFile`] (used by MCP `source_path` uploads).
///
/// Rejects empty paths, absolute paths, backslashes, NUL bytes, `.` / `..`
/// traversal components, `.git/**`, and sensitive `.vesper-run/**` files.
pub fn validate_workspace_read_path(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("source_path must not be empty");
    }
    if trimmed.contains('\0') {
        return Err("source_path must not contain NUL bytes");
    }
    if trimmed.contains('\\') {
        return Err("source_path must use forward slashes");
    }
    if trimmed.starts_with('/') {
        return Err("source_path must be relative to the workspace root");
    }
    let mut parts: Vec<&str> = Vec::new();
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err("source_path must not contain empty, '.' or '..' segments");
        }
        parts.push(seg);
    }
    if parts.is_empty() {
        return Err("source_path must not be empty");
    }
    if parts[0] == ".git" {
        return Err("reading files inside .git is not permitted");
    }
    if parts[0] == ".vesper-run"
        && (parts.len() < 3 || !ALLOWED_VESPER_RUN_READ_DIRS.contains(&parts[1]))
    {
        return Err(
            "reading internal files inside .vesper-run is not permitted; place files in the workspace or .vesper-run/scratch/",
        );
    }
    Ok(parts.join("/"))
}

/// Request from Plane 1 asking a capable compute node to execute a non-turn host job.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeJobRequest {
    pub job_id: String,
    pub workspace_id: String,
    pub kind: NodeJobKind,
    #[serde(default)]
    pub payload: serde_json::Value,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub secrets: BTreeMap<String, String>,
}

/// Incremental progress or interactive prompt emitted by a running [`NodeJobRequest`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeJobEvent {
    pub job_id: String,
    pub kind: NodeJobKind,
    pub event_type: String,
    #[serde(default)]
    pub payload: serde_json::Value,
}

/// Interactive input sent from Plane 1 to an in-flight [`NodeJobRequest`] (e.g., OAuth callback).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeJobInput {
    pub job_id: String,
    #[serde(default)]
    pub payload: serde_json::Value,
}

/// Cancellation request for an in-flight [`NodeJobRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeJobCancel {
    pub job_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Terminal settlement frame returned by a compute node for a [`NodeJobRequest`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeJobResult {
    pub job_id: String,
    pub kind: NodeJobKind,
    pub ok: bool,
    #[serde(default)]
    pub output: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Notification closing an open tunnel stream from either side.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TunnelClose {
    pub tunnel_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// An embedded service request. The one-use ticket identifies the local
/// payload (including secrets and cancellation handles) and reply channel.
/// Remote runners cannot construct a local ticket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbeddedTurnRequest {
    pub ticket: String,
    pub run_id: String,
    pub operation: EmbeddedTurnOperation,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum EmbeddedTurnOperation {
    Start { turn_id: String },
    Finish { turn_id: String },
    Job { job_id: String, kind: TurnJobKind },
}

/// Control-plane-to-node request to classify a host tool call on a dedicated
/// tool-less sidecar lane independent of turn `slot_limit`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClassifyToolRequest {
    pub request_id: String,
    pub run_id: String,
    pub harness: String,
    pub model: String,
    #[serde(default)]
    pub effort: String,
    pub system_prompt: String,
    pub user_prompt: String,
    #[serde(default)]
    pub timeout_ms: u64,
    #[serde(default)]
    pub credentials: PreparedCredentialBundle,
}

impl fmt::Debug for ClassifyToolRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClassifyToolRequest")
            .field("request_id", &self.request_id)
            .field("run_id", &self.run_id)
            .field("harness", &self.harness)
            .field("model", &self.model)
            .field("effort", &self.effort)
            .field("timeout_ms", &self.timeout_ms)
            .field("credentials", &self.credentials)
            .finish()
    }
}

/// Node-to-control-plane response for [`ClassifyToolRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClassifyToolResult {
    pub request_id: String,
    pub ok: bool,
    #[serde(default)]
    pub response_text: String,
    #[serde(default)]
    pub model_used: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Frames sent from a compute runner node (`vesper runner`) to `vesper serve`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientFrame {
    EmbeddedTurnRequest(EmbeddedTurnRequest),
    NodeHello {
        protocol_version: u32,
        node_id: String,
        name: String,
        #[serde(default)]
        hostname: String,
        os: String,
        arch: String,
        #[serde(default)]
        backends: Vec<String>,
        #[serde(default)]
        capabilities: Vec<String>,
        slot_limit: u32,
        #[serde(default)]
        active_slots: u32,
        #[serde(default)]
        power_state: NodePowerState,
        #[serde(default)]
        ac_only: bool,
        #[serde(default)]
        tailscale_addrs: Vec<String>,
        #[serde(default)]
        disk_stats: NodeDiskStats,
        #[serde(default)]
        sandbox_kind: NodeSandboxKind,
        #[serde(default, skip_serializing_if = "NodeResourceStats::is_empty")]
        resources: NodeResourceStats,
        #[serde(default)]
        version: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pinned_chat_id: Option<String>,
        /// Leases the node still holds across a reconnect. `running_turn_ids`
        /// is kept for older servers and is never trusted.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        running_leases: Vec<RunningLease>,
        /// True on the first handshake of a newly started runner process (never
        /// on subsequent in-process WebSocket reconnects). Allows the control
        /// plane to clear `draining` left by a graceful `preStop`/`ExecStop`
        /// shutdown while keeping `cordoned` and in-process admin drains sticky.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        fresh_boot: bool,
    },
    Heartbeat {
        node_id: String,
        active_slots: u32,
        slot_limit: u32,
        #[serde(default)]
        power_state: NodePowerState,
        #[serde(default)]
        ac_only: bool,
        #[serde(default)]
        disk_stats: NodeDiskStats,
        #[serde(default, skip_serializing_if = "NodeResourceStats::is_empty")]
        resources: NodeResourceStats,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        running_turn_ids: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        tailscale_addrs: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        capabilities: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        running_leases: Vec<RunningLease>,
    },
    LeaseAccept {
        turn_id: String,
        run_id: String,
        lease_id: String,
        /// Host filesystem path of the run's checkout directory on the
        /// executing node, when it keeps checkouts directly on the host.
        /// Older nodes and servers omit/ignore this field.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace_host_path: Option<String>,
    },
    LeaseReject {
        turn_id: String,
        run_id: String,
        lease_id: String,
        reason: String,
        #[serde(default)]
        retryable: bool,
    },
    TurnEvents {
        turn_id: String,
        lease_id: String,
        batch_seq: u64,
        items: Vec<TurnEventItem>,
    },
    TurnCheckpoint {
        turn_id: String,
        run_id: String,
        lease_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        checkpoint_branch: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        commit_sha: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    TurnComplete {
        turn_id: String,
        run_id: String,
        lease_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
        #[serde(default)]
        usage: RunnerTurnUsage,
        #[serde(default)]
        final_text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        checkpoint_branch: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        /// Older servers ignore it, as before (the login stays stale there).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        refreshed_logins: Vec<RefreshedLogin>,
    },
    WorkloadStatus {
        workload_id: String,
        kind: WorkloadKind,
        state: WorkloadState,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        endpoints: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    TunnelOpenAck {
        tunnel_id: String,
        accepted: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    TunnelClose(TunnelClose),
    TurnJobEvent(TurnJobEvent),
    TurnJobResult(TurnJobResult),
    NodeJobEvent(NodeJobEvent),
    NodeJobResult(NodeJobResult),
    /// Plan logins the node's VMs rotated since it last sent them, for the
    /// control plane to save. Sent only to a server that advertised
    /// [`NODE_FEATURE_REFRESHED_LOGINS`]: a refresh token is single-use, so a
    /// rotation that waits for the next settled turn is lost if the node
    /// restarts first, and the stored login no longer refreshes.
    RefreshedLogins {
        logins: Vec<RefreshedLogin>,
        /// Numbers the frame for its [`ServerFrame::RefreshedLoginsAck`].
        /// Only set for a server that advertised
        /// [`NODE_FEATURE_REFRESHED_LOGINS_ACK`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        seq: Option<u64>,
    },
    PolicyDecision {
        turn_id: String,
        request_id: String,
        decision: RunnerPolicyDecision,
    },
    ClassifyToolResult(ClassifyToolResult),
}

/// Frames sent from `vesper serve` Control Plane to a compute runner node.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerFrame {
    Welcome {
        protocol_version: u32,
        node_id: String,
        workspace_id: String,
        admin_state: NodeAdminState,
        heartbeat_interval_secs: u64,
        lease_ttl_secs: u64,
        server_time: String,
        /// Optional protocol features this server supports (for example
        /// [`NODE_FEATURE_TURN_COMPLETE_ACK`]).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        features: Vec<String>,
    },
    HeartbeatAck {
        admin_state: NodeAdminState,
        #[serde(default)]
        ac_only: bool,
        lease_ttl_secs: u64,
        server_time: String,
    },
    /// Optional, prompt-free initialization. This frame grants no turn lease.
    PrepareChat {
        spec: Box<PreparedTurnSpec>,
    },
    AssignTurn {
        lease_id: String,
        lease_ttl_secs: u64,
        spec: Box<PreparedTurnSpec>,
    },
    TurnEventsAck {
        turn_id: String,
        batch_seq: u64,
        accepted: bool,
    },
    SteerTurn {
        turn_id: String,
        lease_id: String,
        message: String,
    },
    CancelTurn {
        turn_id: String,
        lease_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    ManageWorkload {
        action: WorkloadAction,
        spec: WorkloadSpec,
    },
    DrainNode {
        admin_state: NodeAdminState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        grace_period_secs: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    TunnelOpen(TunnelOpen),
    TunnelClose(TunnelClose),
    TurnJobRequest(TurnJobRequest),
    NodeJobRequest(NodeJobRequest),
    NodeJobInput(NodeJobInput),
    NodeJobCancel(NodeJobCancel),
    UpdateConfig {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        nixpkgs_rev: Option<String>,
    },
    PolicyDecision {
        turn_id: String,
        request_id: String,
        decision: RunnerPolicyDecision,
    },
    /// The control plane durably settled (or already had settled) the turn's
    /// `TurnComplete`: the node may drop its buffered completion frames.
    TurnCompleteAck {
        turn_id: String,
        lease_id: String,
    },
    /// Sidecar tool safety classification for `host_approval_mode = "auto"`.
    ClassifyTool(ClassifyToolRequest),
    /// What became of each login in the numbered
    /// [`ClientFrame::RefreshedLogins`] `seq`.
    RefreshedLoginsAck {
        seq: u64,
        outcomes: Vec<RefreshedLoginOutcome>,
    },
}

impl ServerFrame {
    /// The frame's wire tag, for logs that must not print frame contents
    /// (an `AssignTurn` or `NodeJobRequest` carries credentials).
    #[must_use]
    pub const fn kind_name(&self) -> &'static str {
        match self {
            Self::Welcome { .. } => "welcome",
            Self::HeartbeatAck { .. } => "heartbeat_ack",
            Self::PrepareChat { .. } => "prepare_chat",
            Self::AssignTurn { .. } => "assign_turn",
            Self::TurnEventsAck { .. } => "turn_events_ack",
            Self::SteerTurn { .. } => "steer_turn",
            Self::CancelTurn { .. } => "cancel_turn",
            Self::ManageWorkload { .. } => "manage_workload",
            Self::DrainNode { .. } => "drain_node",
            Self::TunnelOpen(_) => "tunnel_open",
            Self::TunnelClose(_) => "tunnel_close",
            Self::TurnJobRequest(_) => "turn_job_request",
            Self::NodeJobRequest(_) => "node_job_request",
            Self::NodeJobInput(_) => "node_job_input",
            Self::NodeJobCancel(_) => "node_job_cancel",
            Self::UpdateConfig { .. } => "update_config",
            Self::PolicyDecision { .. } => "policy_decision",
            Self::TurnCompleteAck { .. } => "turn_complete_ack",
            Self::ClassifyTool(_) => "classify_tool",
            Self::RefreshedLoginsAck { .. } => "refreshed_logins_ack",
        }
    }
}

const REDACTED: &str = "<redacted>";

/// Debug view of a string map that keeps keys and hides values.
struct RedactedMap<'a>(&'a BTreeMap<String, String>);

impl fmt::Debug for RedactedMap<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map()
            .entries(self.0.keys().map(|k| (k, REDACTED)))
            .finish()
    }
}

/// Debug view of an optional secret: whether it is set, never its value.
struct RedactedOpt<'a>(&'a Option<String>);

impl fmt::Debug for RedactedOpt<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Some(_) => f.write_str("Some(<redacted>)"),
            None => f.write_str("None"),
        }
    }
}

/// Debug view of a JSON payload that lists only its top-level keys.
struct PayloadKeys<'a>(&'a Value);

impl fmt::Debug for PayloadKeys<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Value::Object(map) => f
                .debug_map()
                .entries(map.keys().map(|k| (k, REDACTED)))
                .finish(),
            Value::Null => f.write_str("null"),
            _ => f.write_str(REDACTED),
        }
    }
}

impl fmt::Debug for PreparedCredentialBundle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PreparedCredentialBundle")
            .field("env", &RedactedMap(&self.env))
            .field("files", &RedactedMap(&self.files))
            .field("ssh_private_key", &RedactedOpt(&self.ssh_private_key))
            .field("known_hosts", &self.known_hosts.as_ref().map(|_| "<set>"))
            .field("git_author_name", &self.git_author_name)
            .field("git_author_email", &self.git_author_email)
            .finish()
    }
}

impl fmt::Debug for PreparedTurnSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PreparedTurnSpec")
            .field("turn_id", &self.turn_id)
            .field("run_id", &self.run_id)
            .field("workspace_id", &self.workspace_id)
            .field("chat_id", &self.chat_id)
            .field("seq", &self.seq)
            .field("backend", &self.backend)
            .field("model", &self.model)
            .field("effort", &self.effort)
            .field("harness_options", &self.harness_options)
            .field("prompt_len", &self.prompt.len())
            .field("hydrate_from_checkpoint", &self.hydrate_from_checkpoint)
            .field("checkpoint_branch", &self.checkpoint_branch)
            .field("resume_session_id", &self.resume_session_id)
            .field("rules_files", &self.rules_files.len())
            .field("attachment_digests", &self.attachment_digests)
            .field("repo_checkouts", &self.repo_checkouts)
            .field("mcp_url", &self.mcp_url)
            .field("mcp_token", &RedactedOpt(&self.mcp_token))
            .field(
                "mcp_servers",
                &self
                    .mcp_servers
                    .iter()
                    .map(|m| m.name.as_str())
                    .collect::<Vec<_>>(),
            )
            .field("scopes", &self.scopes)
            .field("env", &RedactedMap(&self.env))
            .field("credentials", &self.credentials)
            .field("policy_mode", &self.policy_mode)
            .field("timeout_secs", &self.timeout_secs)
            .field("nix_packages", &self.nix_packages)
            .field("nix_flake_ref", &self.nix_flake_ref)
            .field("allow_unfree", &self.allow_unfree)
            .field("parent_workspace_run_id", &self.parent_workspace_run_id)
            .finish()
    }
}

impl fmt::Debug for TurnJobRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TurnJobRequest")
            .field("job_id", &self.job_id)
            .field("run_id", &self.run_id)
            .field("turn_id", &self.turn_id)
            .field("kind", &self.kind)
            .field("payload", &PayloadKeys(&self.payload))
            .field("isolation", &self.isolation)
            .finish()
    }
}

impl fmt::Debug for NodeJobRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NodeJobRequest")
            .field("job_id", &self.job_id)
            .field("workspace_id", &self.workspace_id)
            .field("kind", &self.kind)
            .field("payload", &PayloadKeys(&self.payload))
            .field("secrets", &RedactedMap(&self.secrets))
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // An unknown or empty isolation names the microVM guard, never a host
    // one: a node's host guard must not vouch for a turn it may not run.
    #[test]
    fn plan_write_guard_capability_is_per_normalized_isolation() {
        assert_eq!(plan_write_guard_capability("host"), "plan_write_guard:host");
        assert_eq!(
            plan_write_guard_capability(" Contained "),
            "plan_write_guard:contained"
        );
        assert_eq!(plan_write_guard_capability(""), "plan_write_guard:microvm");
        assert_eq!(
            plan_write_guard_capability("bwrap"),
            "plan_write_guard:microvm"
        );
    }

    #[test]
    fn isolation_defaults_to_microvm_and_is_omitted_when_empty() {
        assert_eq!(normalize_isolation("host"), ISOLATION_HOST);
        assert_eq!(normalize_isolation(" HOST "), ISOLATION_HOST);
        assert_eq!(normalize_isolation(""), ISOLATION_MICROVM);
        assert_eq!(normalize_isolation("bwrap"), ISOLATION_MICROVM);
        assert_eq!(normalize_isolation(" Contained "), ISOLATION_CONTAINED);
        assert_eq!(isolation_class("contained"), ISOLATION_HOST);
        assert_eq!(isolation_class("host"), ISOLATION_HOST);
        assert_eq!(isolation_class("weird"), ISOLATION_MICROVM);
        assert!(is_host_class("contained"));
        assert!(!is_host_class(""));
        let spec: PreparedTurnSpec = serde_json::from_value(serde_json::json!({
            "turn_id": "t", "run_id": "r", "workspace_id": "w", "seq": 1,
            "backend": "claude", "prompt": "hi"
        }))
        .unwrap_or_else(|e| unreachable!("decode: {e}"));
        assert!(spec.isolation.is_empty());
        assert_eq!(spec.approval_wait_secs, 0);
        let out = serde_json::to_value(&spec).unwrap_or_default();
        assert!(out.get("isolation").is_none());
        assert!(out.get("approval_wait_secs").is_none());
        // Older servers send no parent workspace; an aside's spec round-trips it.
        assert_eq!(spec.parent_workspace_run_id, None);
        assert!(out.get("parent_workspace_run_id").is_none());
        let aside = PreparedTurnSpec {
            parent_workspace_run_id: Some("parent-run".into()),
            ..spec
        };
        let back: PreparedTurnSpec =
            serde_json::from_value(serde_json::to_value(&aside).unwrap_or_default())
                .unwrap_or_else(|e| unreachable!("decode: {e}"));
        assert_eq!(back.parent_workspace_run_id.as_deref(), Some("parent-run"));
    }

    #[test]
    fn constants_and_state_enums_round_trip() {
        assert_eq!(RUNNER_NODE_PROTOCOL_VERSION, 1);
        assert_eq!(RUNNER_ENROLL_PREFIX, "vre_");
        assert_eq!(RUNNER_TOKEN_PREFIX, "vrn_");

        for (power, expected) in [
            (NodePowerState::Ac, "ac"),
            (NodePowerState::Battery, "battery"),
            (NodePowerState::Unknown, "unknown"),
        ] {
            let json = serde_json::to_string(&power).unwrap();
            assert_eq!(json, format!("\"{expected}\""));
            assert_eq!(
                serde_json::from_str::<NodePowerState>(&json).unwrap(),
                power
            );
            assert_eq!(NodePowerState::from_str(expected).unwrap(), power);
            assert_eq!(power.to_string(), expected);
        }

        for (state, expected, new_runs, warm_turns) in [
            (NodeAdminState::Active, "active", true, true),
            (NodeAdminState::Cordoned, "cordoned", false, true),
            (NodeAdminState::Draining, "draining", false, false),
        ] {
            let json = serde_json::to_string(&state).unwrap();
            assert_eq!(json, format!("\"{expected}\""));
            assert_eq!(
                serde_json::from_str::<NodeAdminState>(&json).unwrap(),
                state
            );
            assert_eq!(NodeAdminState::from_str(expected).unwrap(), state);
            assert_eq!(state.is_schedulable_for_new_runs(), new_runs);
            assert_eq!(state.is_eligible_for_warm_turns(), warm_turns);
        }
    }

    #[test]
    fn golden_client_frames_round_trip() {
        let mut endpoints = BTreeMap::new();
        endpoints.insert("http".into(), "http://127.0.0.1:8080".into());

        let frames = vec![
            ClientFrame::NodeHello {
                protocol_version: RUNNER_NODE_PROTOCOL_VERSION,
                node_id: "mac-studio-1".into(),
                name: "Mac Studio".into(),
                hostname: "studio.local".into(),
                os: "macos".into(),
                arch: "aarch64".into(),
                backends: vec!["microvm".into(), "local".into()],
                capabilities: vec!["apple_hv".into(), "desktop_vm".into()],
                slot_limit: 4,
                active_slots: 1,
                power_state: NodePowerState::Ac,
                ac_only: true,
                tailscale_addrs: vec!["100.64.0.10".into()],
                disk_stats: NodeDiskStats {
                    total_bytes: 1_000_000_000_000,
                    available_bytes: 600_000_000_000,
                    cache_bytes: 25_000_000_000,
                    workspace_bytes: 12_000_000_000,
                },
                sandbox_kind: NodeSandboxKind::Vm,
                resources: NodeResourceStats {
                    cpu_cores: Some(12),
                    memory_total_bytes: Some(34_359_738_368),
                    memory_available_bytes: Some(17_179_869_184),
                    load_1m: Some(1.5),
                },
                version: "0.1.0".into(),
                pinned_chat_id: None,
                running_leases: vec![RunningLease {
                    turn_id: "turn-1".into(),
                    lease_id: "lease-1".into(),
                }],
                fresh_boot: true,
            },
            ClientFrame::Heartbeat {
                node_id: "mac-studio-1".into(),
                active_slots: 2,
                slot_limit: 4,
                power_state: NodePowerState::Battery,
                ac_only: true,
                disk_stats: NodeDiskStats {
                    total_bytes: 1_000_000_000_000,
                    available_bytes: 590_000_000_000,
                    cache_bytes: 25_000_000_000,
                    workspace_bytes: 14_000_000_000,
                },
                resources: NodeResourceStats {
                    cpu_cores: Some(12),
                    memory_total_bytes: Some(34_359_738_368),
                    memory_available_bytes: Some(16_000_000_000),
                    load_1m: Some(2.0),
                },
                running_turn_ids: vec!["turn-1".into(), "turn-2".into()],
                tailscale_addrs: vec!["100.64.0.10".into()],
                capabilities: Vec::new(),
                running_leases: Vec::new(),
            },
            ClientFrame::LeaseAccept {
                turn_id: "turn-1".into(),
                run_id: "run-1".into(),
                lease_id: "lease-1".into(),
                workspace_host_path: Some("/var/lib/vesper/workspaces/run-1".into()),
            },
            ClientFrame::LeaseReject {
                turn_id: "turn-2".into(),
                run_id: "run-2".into(),
                lease_id: "lease-2".into(),
                reason: "node running on battery with ac_only policy".into(),
                retryable: true,
            },
            ClientFrame::TurnEvents {
                turn_id: "turn-1".into(),
                lease_id: "lease-1".into(),
                batch_seq: 3,
                items: vec![
                    TurnEventItem {
                        seq: 10,
                        timestamp: Some("2026-12-12T02:46:31Z".into()),
                        event: RunnerTurnEvent::TextDelta {
                            delta: "Inspecting workspace".into(),
                        },
                    },
                    TurnEventItem::from((
                        11,
                        RunnerTurnEvent::ToolCall {
                            call_id: "call-1".into(),
                            tool: "shell".into(),
                            input: serde_json::json!({"cmd": "cargo test"}),
                        },
                    )),
                ],
            },
            ClientFrame::TurnCheckpoint {
                turn_id: "turn-1".into(),
                run_id: "run-1".into(),
                lease_id: "lease-1".into(),
                checkpoint_branch: Some("vesper/checkpoints/run-1".into()),
                commit_sha: Some("deadbeef".into()),
                error: None,
            },
            ClientFrame::TurnComplete {
                turn_id: "turn-1".into(),
                run_id: "run-1".into(),
                lease_id: "lease-1".into(),
                session_id: Some("sess-42".into()),
                exit_code: Some(0),
                usage: RunnerTurnUsage {
                    input_tokens: 1200,
                    output_tokens: 340,
                    cache_read_tokens: 800,
                    cache_write_tokens: 100,
                    cost_usd: 0.014,
                    context_tokens: 2_100,
                },
                final_text: "All checks green.".into(),
                checkpoint_branch: Some("vesper/checkpoints/run-1".into()),
                error: None,
                refreshed_logins: Vec::new(),
            },
            ClientFrame::WorkloadStatus {
                workload_id: "wl-1".into(),
                kind: WorkloadKind::Playground,
                state: WorkloadState::Running,
                endpoints,
                message: Some("healthy".into()),
            },
            ClientFrame::TunnelOpenAck {
                tunnel_id: "tun-1".into(),
                accepted: true,
                error: None,
            },
            ClientFrame::TunnelClose(TunnelClose {
                tunnel_id: "tun-1".into(),
                reason: Some("eof".into()),
            }),
            ClientFrame::TurnJobEvent(TurnJobEvent {
                job_id: "job-1".into(),
                run_id: "run-1".into(),
                kind: TurnJobKind::Subagent,
                event: RunnerTurnEvent::ToolCall {
                    call_id: "call-1".into(),
                    tool: "Read".into(),
                    input: serde_json::json!({"file_path": "src/main.rs"}),
                },
            }),
        ];

        let expected_tags = [
            "node_hello",
            "heartbeat",
            "lease_accept",
            "lease_reject",
            "turn_events",
            "turn_checkpoint",
            "turn_complete",
            "workload_status",
            "tunnel_open_ack",
            "tunnel_close",
            "turn_job_event",
        ];

        for (frame, tag) in frames.iter().zip(expected_tags) {
            let raw = serde_json::to_string(frame).unwrap();
            assert!(
                raw.contains(&format!("\"type\":\"{tag}\"")),
                "missing tag {tag} in {raw}"
            );
            let decoded: ClientFrame = serde_json::from_str(&raw).unwrap();
            assert_eq!(&decoded, frame);
        }
        // Older nodes omit `workspace_host_path`; deserialization stays compatible.
        let legacy: ClientFrame = serde_json::from_str(
            r#"{"type":"lease_accept","turn_id":"t1","run_id":"r1","lease_id":"l1"}"#,
        )
        .unwrap();
        assert_eq!(
            legacy,
            ClientFrame::LeaseAccept {
                turn_id: "t1".into(),
                run_id: "r1".into(),
                lease_id: "l1".into(),
                workspace_host_path: None,
            }
        );
    }

    #[test]
    fn golden_server_frames_and_prepared_turn_spec_round_trip() {
        let mut turn_env = BTreeMap::new();
        turn_env.insert("RUST_LOG".into(), "info".into());

        let mut cred_env = BTreeMap::new();
        cred_env.insert("GITHUB_TOKEN".into(), "ghs_ephemeral".into());
        let mut cred_files = BTreeMap::new();
        cred_files.insert(".vesper-run/auth/profile.json".into(), "{}".into());

        let spec = PreparedTurnSpec {
            instant_chat: true,
            warm_prompt: Some("private submitted message".into()),
            turn_id: "turn-9".into(),
            run_id: "run-9".into(),
            workspace_id: "ws-1".into(),
            chat_id: Some("chat-1".into()),
            seq: 2,
            backend: "microvm".into(),
            isolation: ISOLATION_HOST.into(),
            approval_wait_secs: 600,
            parent_workspace_run_id: None,
            resource_limits: None,
            model: Some("model-pro".into()),
            effort: Some("high".into()),
            harness_options: BTreeMap::from([("web_search".into(), "true".into())]),
            prompt: "Continue Turn 2 from checkpoint".into(),
            system_append: Some("Stay concise.".into()),
            hydrate_from_checkpoint: true,
            checkpoint_branch: Some("vesper/checkpoints/run-9".into()),
            resume_session_id: Some("sess-9".into()),
            rules_files: vec![RulesFileSpec {
                path: "AGENTS.md".into(),
                content: "# Workspace Rules\n".into(),
                executable: false,
            }],
            attachment_digests: vec![AttachmentDigest {
                attachment_id: "att-1".into(),
                filename: "diagram.png".into(),
                disk_path: ".vesper-run/attachments/diagram.png".into(),
                content_type: "image/png".into(),
                size_bytes: 4096,
                sha256: "0123456789abcdef".into(),
                download_url: Some("https://cp.example/blobs/att-1".into()),
            }],
            repo_checkouts: vec![RepoCheckoutSpec {
                repo_id: "repo-1".into(),
                name: "vesper".into(),
                clone_url: "git@github.com:org/vesper.git".into(),
                target_dir: "vesper".into(),
                default_branch: Some("main".into()),
                checkout_ref: Some("feat/three-plane".into()),
                checkpoint_branch: Some("vesper/checkpoints/run-9".into()),
                writable: true,
            }],
            mcp_url: Some("https://cp.example/mcp".into()),
            mcp_token: Some("mcp_turn_token".into()),
            mcp_servers: vec![McpServerSpec {
                name: "gamedev-mcp".into(),
                connector: true,
                ..McpServerSpec::default()
            }],
            scopes: vec!["chat".into(), "repo:write".into()],
            env: turn_env,
            credentials: PreparedCredentialBundle {
                env: cred_env,
                files: cred_files,
                ssh_private_key: Some("mock-ssh-key-material-for-serde-test".into()),
                known_hosts: Some("github.com ssh-ed25519 AAAA...".into()),
                git_author_name: Some("Ada Lovelace".into()),
                git_author_email: Some("ada@example.com".into()),
            },
            policy_mode: RunnerPolicyMode::VmAuto,
            timeout_secs: Some(1800),
            nix_packages: vec!["cargo".into(), "rustc".into()],
            nix_flake_ref: Some("github:NixOS/nixpkgs/nixos-unstable".into()),
            allow_unfree: true,
        };

        assert!(!format!("{spec:?}").contains("private submitted message"));
        let mut legacy = serde_json::to_value(&spec).unwrap();
        let fields = legacy.as_object_mut().unwrap();
        fields.remove("instant_chat");
        fields.remove("warm_prompt");
        let old: PreparedTurnSpec = serde_json::from_value(legacy.clone()).unwrap();
        assert!(!old.instant_chat && old.warm_prompt.is_none());
        assert_eq!(serde_json::to_value(old).unwrap(), legacy);

        let mut wl_env = BTreeMap::new();
        wl_env.insert("PORT".into(), "8000".into());

        let frames = vec![
            ServerFrame::Welcome {
                protocol_version: RUNNER_NODE_PROTOCOL_VERSION,
                node_id: "mac-studio-1".into(),
                workspace_id: "ws-1".into(),
                admin_state: NodeAdminState::Active,
                heartbeat_interval_secs: DEFAULT_NODE_HEARTBEAT_INTERVAL_SECS,
                lease_ttl_secs: DEFAULT_NODE_LEASE_TTL_SECS,
                server_time: "2026-12-12T02:46:31Z".into(),
                features: vec![NODE_FEATURE_TURN_COMPLETE_ACK.into()],
            },
            ServerFrame::HeartbeatAck {
                admin_state: NodeAdminState::Cordoned,
                ac_only: true,
                lease_ttl_secs: DEFAULT_NODE_LEASE_TTL_SECS,
                server_time: "2026-12-12T02:46:46Z".into(),
            },
            ServerFrame::AssignTurn {
                lease_id: "lease-9".into(),
                lease_ttl_secs: DEFAULT_NODE_LEASE_TTL_SECS,
                spec: Box::new(spec.clone()),
            },
            ServerFrame::TurnEventsAck {
                turn_id: "turn-9".into(),
                batch_seq: 4,
                accepted: true,
            },
            ServerFrame::SteerTurn {
                turn_id: "turn-9".into(),
                lease_id: "lease-9".into(),
                message: "Focus on sticky turn affinity.".into(),
            },
            ServerFrame::CancelTurn {
                turn_id: "turn-9".into(),
                lease_id: "lease-9".into(),
                reason: Some("user interrupted".into()),
            },
            ServerFrame::ManageWorkload {
                action: WorkloadAction::Start,
                spec: WorkloadSpec {
                    workload_id: "wl-1".into(),
                    workspace_id: "ws-1".into(),
                    kind: WorkloadKind::DevSession,
                    run_id: Some("run-9".into()),
                    config: serde_json::json!({"shell": "/bin/zsh"}),
                    env: wl_env,
                    exposed_ports: vec![8000, 5173],
                },
            },
            ServerFrame::DrainNode {
                admin_state: NodeAdminState::Draining,
                grace_period_secs: Some(120),
                reason: Some("host reboot".into()),
            },
            ServerFrame::TunnelOpen(TunnelOpen {
                tunnel_id: "tun-7".into(),
                workload_id: Some("wl-1".into()),
                run_id: Some("run-9".into()),
                protocol: TunnelProtocol::WebSocket,
                target_host: "127.0.0.1".into(),
                target_port: 8000,
                path: Some("/events".into()),
            }),
            ServerFrame::TunnelClose(TunnelClose {
                tunnel_id: "tun-7".into(),
                reason: Some("client disconnected".into()),
            }),
        ];

        let expected_tags = [
            "welcome",
            "heartbeat_ack",
            "assign_turn",
            "turn_events_ack",
            "steer_turn",
            "cancel_turn",
            "manage_workload",
            "drain_node",
            "tunnel_open",
            "tunnel_close",
        ];

        for (frame, tag) in frames.iter().zip(expected_tags) {
            let raw = serde_json::to_string(frame).unwrap();
            assert!(
                raw.contains(&format!("\"type\":\"{tag}\"")),
                "missing tag {tag} in {raw}"
            );
            let decoded: ServerFrame = serde_json::from_str(&raw).unwrap();
            assert_eq!(&decoded, frame);
        }

        let data_hdr = TunnelDataHeader {
            tunnel_id: "tun-7".into(),
            seq: 42,
            byte_len: 1024,
            eof: false,
        };
        let hdr_raw = serde_json::to_string(&data_hdr).unwrap();
        assert_eq!(
            serde_json::from_str::<TunnelDataHeader>(&hdr_raw).unwrap(),
            data_hdr
        );
    }
}

#[cfg(test)]
mod nix_fields_tests {
    use super::*;

    #[test]
    fn nix_fields_default_and_stay_off_the_wire_when_empty() {
        let spec: PreparedTurnSpec =
            serde_json::from_str(r#"{"turn_id":"t","run_id":"r","backend":"b","prompt":"p"}"#)
                .unwrap();
        assert!(spec.nix_packages.is_empty());
        assert!(spec.nix_flake_ref.is_none());
        assert!(!spec.allow_unfree);
        let json = serde_json::to_string(&spec).unwrap();
        assert!(!json.contains("nix_packages") && !json.contains("allow_unfree"));
        assert!(!json.contains("resource_limits"));
        assert_eq!(spec.effective_outbox_max_files(), IMAGE_SLOTS);
        assert_eq!(spec.effective_outbox_max_file_bytes(), IMAGE_BYTES);
    }

    #[test]
    fn resource_limits_roundtrip_and_clamp_to_server_hard_caps() {
        let mut spec: PreparedTurnSpec =
            serde_json::from_str(r#"{"turn_id":"t","run_id":"r","backend":"b","prompt":"p"}"#)
                .unwrap();
        spec.resource_limits = Some(TurnResourceLimits {
            desktop_overlay_bytes: Some(24 << 30),
            outbox_max_files: Some(32),
            outbox_max_file_bytes: Some(50 << 20),
            audio_max_output_bytes: Some(120 << 20),
            max_host_bundle_bytes: Some(512 << 20),
            lfs_mode: Some("enabled".into()),
        });
        let raw = serde_json::to_string(&spec).unwrap();
        let decoded: PreparedTurnSpec = serde_json::from_str(&raw).unwrap();
        assert_eq!(decoded.effective_desktop_overlay_bytes(), 24 << 30);
        assert_eq!(decoded.effective_outbox_max_files(), 32);
        assert_eq!(decoded.effective_outbox_max_file_bytes(), 50 << 20);
        assert_eq!(decoded.effective_audio_max_output_bytes(), 120 << 20);
        assert_eq!(decoded.effective_max_host_bundle_bytes(), 512 << 20);
        assert_eq!(decoded.effective_lfs_mode(), "enabled");

        // Over-limit values from untrusted/stale specs clamp defensively.
        let mut huge = decoded;
        huge.resource_limits = Some(TurnResourceLimits {
            desktop_overlay_bytes: Some(500 << 30),
            outbox_max_files: Some(999),
            outbox_max_file_bytes: Some(999 << 20),
            audio_max_output_bytes: Some(999 << 20),
            max_host_bundle_bytes: Some(9999 << 20),
            lfs_mode: Some("bogus".into()),
        });
        assert_eq!(huge.effective_desktop_overlay_bytes(), 64 << 30);
        assert_eq!(huge.effective_outbox_max_files(), MAX_IMAGE_SLOTS);
        assert_eq!(huge.effective_outbox_max_file_bytes(), MAX_IMAGE_BYTES);
        assert_eq!(huge.effective_audio_max_output_bytes(), 150 << 20);
        assert_eq!(huge.effective_max_host_bundle_bytes(), 1024 << 20);
        assert_eq!(huge.effective_lfs_mode(), "auto");
    }
}

/// Default limits on generated images a node may stage for one turn, plus the
/// server hard caps that Space `resource_overrides` may raise them up to.
pub const IMAGE_SLOTS: usize = 8;
pub const IMAGE_BYTES: usize = 20 << 20;
pub const MAX_IMAGE_SLOTS: usize = 64;
pub const MAX_IMAGE_BYTES: usize = 100 << 20;

/// `state` of the lifecycle `RunEvent` a node sends after a coding turn with
/// the turn's code changes. Payload:
/// `{"state": "turn_code_changes", "changes": [CodeChange, ...]}` (see
/// `vesper_proto::codechanges::CodeChange`); sent only when there are changes.
pub const TURN_CODE_CHANGES_STATE: &str = "turn_code_changes";

/// `state` of the lifecycle `RunEvent` a node sends after a coding turn with
/// the work branches it pushed, per repository. Payload:
/// `{"state": "turn_repository_branches", "branches": {"<repo_url>": ["branch", ...]}}`;
/// sent only when a branch was pushed. The control plane validates the names.
pub const TURN_REPOSITORY_BRANCHES_STATE: &str = "turn_repository_branches";

/// Where a node stages a turn's generated image `slot` in the transcript
/// bucket, beside the turn's transcript and under the same lease. Each object
/// is a UTF-8 basename, a NUL byte, then the image bytes.
pub fn image_slot_key(run: &str, turn: &str, slot: usize) -> String {
    format!("runs/{run}/turns/{turn}.image-{slot}")
}

#[cfg(test)]
mod lease_protocol_tests {
    use super::*;

    #[test]
    fn new_fields_default_for_older_peers() {
        let welcome: ServerFrame = serde_json::from_str(
            r#"{"type":"welcome","protocol_version":1,"node_id":"n","workspace_id":"w",
                "admin_state":"active","heartbeat_interval_secs":15,"lease_ttl_secs":45,
                "server_time":"t"}"#,
        )
        .unwrap();
        assert!(
            matches!(welcome, ServerFrame::Welcome { ref features, .. } if features.is_empty())
        );
        let hb: ClientFrame = serde_json::from_str(
            r#"{"type":"heartbeat","node_id":"n","active_slots":0,"slot_limit":1,
                "running_turn_ids":["t1"]}"#,
        )
        .unwrap();
        assert!(
            matches!(hb, ClientFrame::Heartbeat { ref running_leases, ref resources, .. } if running_leases.is_empty() && resources.is_empty())
        );
        let legacy_hello: ClientFrame = serde_json::from_str(
            r#"{"type":"node_hello","protocol_version":1,"node_id":"n","name":"n",
                "os":"linux","arch":"x86_64","slot_limit":2}"#,
        )
        .unwrap();
        assert!(matches!(
            legacy_hello,
            ClientFrame::NodeHello {
                fresh_boot: false,
                ..
            }
        ));
        assert!(
            !serde_json::to_string(&legacy_hello)
                .unwrap()
                .contains("fresh_boot")
        );
        let ack = ServerFrame::TurnCompleteAck {
            turn_id: "t1".into(),
            lease_id: "l1".into(),
        };
        let raw = serde_json::to_string(&ack).unwrap();
        assert!(raw.contains("\"type\":\"turn_complete_ack\""));
        assert_eq!(serde_json::from_str::<ServerFrame>(&raw).unwrap(), ack);
        assert_eq!(ack.kind_name(), "turn_complete_ack");
    }

    #[test]
    fn debug_output_redacts_secrets() {
        let mut env = BTreeMap::new();
        env.insert("GITHUB_TOKEN".to_owned(), "ghs_supersecret".to_owned());
        let spec = PreparedTurnSpec {
            mcp_token: Some("mcp_supersecret".into()),
            env: env.clone(),
            credentials: PreparedCredentialBundle {
                env: env.clone(),
                ssh_private_key: Some("-----BEGIN supersecret".into()),
                ..PreparedCredentialBundle::default()
            },
            ..PreparedTurnSpec::default()
        };
        let frame = ServerFrame::AssignTurn {
            lease_id: "l".into(),
            lease_ttl_secs: 45,
            spec: Box::new(spec),
        };
        let job = NodeJobRequest {
            job_id: "j".into(),
            workspace_id: "w".into(),
            kind: NodeJobKind::SignIn,
            payload: serde_json::json!({"credentials": {"token": "supersecret"}}),
            secrets: env.clone(),
        };
        let turn_job = TurnJobRequest {
            job_id: "j".into(),
            run_id: "r".into(),
            turn_id: None,
            kind: TurnJobKind::PushStage,
            payload: serde_json::json!({"credentials": {"env": {"T": "supersecret"}}}),
            isolation: String::new(),
        };
        let done = turn_complete_with_login("{\"refreshToken\":\"supersecret\"}");
        for dbg in [
            format!("{frame:?}"),
            format!("{job:?}"),
            format!("{turn_job:?}"),
            format!("{:?}", ServerFrame::NodeJobRequest(job.clone())),
            format!("{done:?}"),
        ] {
            assert!(!dbg.contains("supersecret"), "leaked secret: {dbg}");
        }
        assert!(format!("{job:?}").contains("GITHUB_TOKEN"));
        assert!(format!("{done:?}").contains("claude-code"));
    }

    fn turn_complete_with_login(login: &str) -> ClientFrame {
        ClientFrame::TurnComplete {
            turn_id: "t".into(),
            run_id: "r".into(),
            lease_id: "l".into(),
            session_id: None,
            exit_code: Some(0),
            usage: RunnerTurnUsage::default(),
            final_text: String::new(),
            checkpoint_branch: None,
            error: None,
            refreshed_logins: vec![RefreshedLogin {
                harness: "claude-code".into(),
                scope: "ws".into(),
                login: login.into(),
            }],
        }
    }

    /// A rotated login survives the wire, and a completion from a node that
    /// predates the field still parses (with none).
    #[test]
    fn turn_complete_carries_refreshed_logins_compatibly() {
        let done = turn_complete_with_login("{}");
        let back: ClientFrame =
            serde_json::from_str(&serde_json::to_string(&done).unwrap()).unwrap();
        assert_eq!(back, done);
        let old = r#"{"type":"turn_complete","turn_id":"t","run_id":"r","lease_id":"l"}"#;
        match serde_json::from_str::<ClientFrame>(old).unwrap() {
            ClientFrame::TurnComplete {
                refreshed_logins, ..
            } => assert!(refreshed_logins.is_empty()),
            other => panic!("parsed {other:?}"),
        }
        let mut none = done;
        if let ClientFrame::TurnComplete {
            refreshed_logins, ..
        } = &mut none
        {
            refreshed_logins.clear();
        }
        assert!(
            !serde_json::to_string(&none)
                .unwrap()
                .contains("refreshed_logins")
        );
    }

    /// The frame round-trips, and its login never reaches a `Debug` log.
    #[test]
    fn refreshed_logins_frame_round_trips_without_logging_the_login() {
        let frame = ClientFrame::RefreshedLogins {
            logins: vec![RefreshedLogin {
                harness: "claude-code".into(),
                scope: "ws".into(),
                login: "sk-ant-ort01-secret".into(),
            }],
            seq: None,
        };
        let wire = serde_json::to_string(&frame).unwrap();
        assert!(wire.contains(r#""type":"refreshed_logins""#), "{wire}");
        assert!(
            !wire.contains("seq"),
            "an older server's frame is unchanged"
        );
        assert_eq!(serde_json::from_str::<ClientFrame>(&wire).unwrap(), frame);
        assert!(!format!("{frame:?}").contains("sk-ant-ort01-secret"));

        let numbered = r#"{"type":"refreshed_logins","logins":[],"seq":7}"#;
        assert_eq!(
            serde_json::from_str::<ClientFrame>(numbered).unwrap(),
            ClientFrame::RefreshedLogins {
                logins: vec![],
                seq: Some(7)
            }
        );
    }

    #[test]
    fn refreshed_logins_ack_round_trips() {
        let ack = ServerFrame::RefreshedLoginsAck {
            seq: 7,
            outcomes: vec![
                RefreshedLoginOutcome {
                    harness: "claude-code".into(),
                    scope: "ws".into(),
                    status: RefreshedLoginStatus::Refused,
                    reason: Some("accountUuid changed".into()),
                },
                RefreshedLoginOutcome {
                    harness: "codex".into(),
                    scope: "ws".into(),
                    status: RefreshedLoginStatus::Saved,
                    reason: None,
                },
            ],
        };
        let wire = serde_json::to_string(&ack).unwrap();
        assert!(wire.contains(r#""type":"refreshed_logins_ack""#), "{wire}");
        assert!(wire.contains(r#""status":"refused""#), "{wire}");
        assert_eq!(serde_json::from_str::<ServerFrame>(&wire).unwrap(), ack);
        assert_eq!(ack.kind_name(), "refreshed_logins_ack");
    }

    #[test]
    fn validate_workspace_read_path_allows_safe_paths_and_rejects_escapes_or_secrets() {
        for (input, expected) in [
            ("diagram.svg", "diagram.svg"),
            ("docs/ui/checkout.html", "docs/ui/checkout.html"),
            (
                ".vesper-run/scratch/patch.json",
                ".vesper-run/scratch/patch.json",
            ),
            (
                ".vesper-run/outbox/render.png",
                ".vesper-run/outbox/render.png",
            ),
            (
                ".vesper-run/attachments/turn-1/a.pdf",
                ".vesper-run/attachments/turn-1/a.pdf",
            ),
            ("  out/report.csv  ", "out/report.csv"),
        ] {
            assert_eq!(
                validate_workspace_read_path(input).unwrap(),
                expected,
                "expected valid path for {input:?}"
            );
        }

        for bad in [
            "",
            "   ",
            "/etc/passwd",
            "../secret.txt",
            "a/../../secret.txt",
            "./a.txt",
            "a//b.txt",
            "a\\b.txt",
            "bad\0name.txt",
            ".git/config",
            ".git/HEAD",
            ".vesper-run",
            ".vesper-run/mcp.json",
            ".vesper-run/agy-config.json",
            ".vesper-run/t1-agy-config.json",
            ".vesper-run/ssh/id_ed25519",
            ".vesper-run/auth/claude.json",
            ".vesper-run/agents-section.md",
            ".vesper-run/scratch",
        ] {
            assert!(
                validate_workspace_read_path(bad).is_err(),
                "must reject unsafe path {bad:?}"
            );
        }
        assert_eq!(
            NodeJobKind::ReadWorkspaceFile.capability(),
            "job:read_workspace_file"
        );
        assert_eq!(NodeJobKind::K8sSnapshot.capability(), "job:k8s_snapshot");
    }

    #[test]
    fn classify_tool_frames_roundtrip_and_redact_credentials() {
        let mut creds = PreparedCredentialBundle::default();
        creds
            .env
            .insert("ANTHROPIC_API_KEY".into(), "sk-ant-super-secret".into());
        let req = ClassifyToolRequest {
            request_id: "req-1".into(),
            run_id: "run-1".into(),
            harness: "claude-code".into(),
            model: "claude-haiku".into(),
            effort: "low".into(),
            system_prompt: "classify".into(),
            user_prompt: "ls".into(),
            timeout_ms: 7_000,
            credentials: creds,
        };
        let dbg = format!("{req:?}");
        assert!(!dbg.contains("sk-ant-super-secret"), "{dbg}");

        let frame = ServerFrame::ClassifyTool(req.clone());
        assert_eq!(frame.kind_name(), "classify_tool");
        let encoded = serde_json::to_string(&frame).unwrap();
        let decoded: ServerFrame = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, frame);

        let res = ClientFrame::ClassifyToolResult(ClassifyToolResult {
            request_id: "req-1".into(),
            ok: true,
            response_text: r#"{"decision":"allow","reason":"safe"}"#.into(),
            model_used: "claude-haiku".into(),
            error: None,
        });
        let encoded = serde_json::to_string(&res).unwrap();
        let decoded: ClientFrame = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, res);
    }
}
