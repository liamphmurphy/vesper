//! Plane 2 capability, OS/arch, sticky affinity, and `ac_only` power-aware
//! compute node scheduler with cold GitHub-checkpoint failover.

use std::cmp::Reverse;

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;
use vesper_db::models::RunnerNode;
pub use vesper_db::runner_nodes::NODE_HEARTBEAT_STALE_SECS;

use super::models::RunTurn;
use vesper_node_proto::harness_caps::harness_compatible;

use crate::execution::{
    is_host_class, isolation_class, node_isolation, run_host_node, run_isolation,
};

const RUNNER_NODE_COLUMNS: &str = "id, labels, workspace_id, name, hostname, os, arch, backends, \
     capabilities, slot_limit, active_slots, power_state, ac_only, state, tailscale_addrs, \
     disk_stats, sandbox_kind, resource_stats, version, token_hash, enrolled_at, last_heartbeat_at, revoked_at";

const TURN_COLUMNS: &str = "id, run_id, seq, trigger, input_message, started_at, ended_at, \
     exit_code, status, process_started_at, log_key, usage, effort, effort_level, \
     effort_reasons, execution_token, execution_expires_at, spoken";

/// Hard capability, platform, backend, and affinity policy constraints for placing a turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeScheduleRequirements {
    #[serde(default)]
    pub placement: super::placement::Placement,
    /// Required execution backend (e.g. `"microvm"`, `"docker"`, `"local"`), matched against
    /// `runner_nodes.backends`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_backend: Option<String>,
    /// Required capability selectors (e.g. `"vm:mac"`, `"vm:docker"`, `"inference:mlx"`,
    /// `"inference:ollama:*"`, `"inference:ollama:qwen2.5-coder:32b"`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_capabilities: Vec<String>,
    /// Optional hard host OS filter (e.g. `"macos"`, `"linux"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_os: Option<String>,
    /// Optional hard host architecture filter (e.g. `"aarch64"`, `"x86_64"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_arch: Option<String>,
    /// Optional allowlist of live connected compute node IDs (e.g. nodes with an active
    /// WebSocket in `NodeLeaseCoordinator`). When `Some`, nodes outside this list are ignored
    /// and trigger cold failover if previously assigned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_node_ids: Option<Vec<String>>,
    /// Run IDs temporarily excluded from mesh node claiming (e.g. chats leased by `vesper-tui --local`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_run_ids: Vec<Uuid>,
    /// Chats whose current run mesh nodes must never claim (chats pinned to a connected
    /// `vesper-tui --local` node). Applied in SQL, so it holds for any number of chats.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_chat_ids: Vec<Uuid>,
    /// Allows warm sticky turns already bound to a `cordoned` node to finish on that node.
    /// `draining` nodes always block new turns and trigger failover regardless of this flag.
    #[serde(default = "default_true")]
    pub allow_cordoned_warm_affinity: bool,
    /// If `true`, a healthy warm-assigned node with `active_slots >= slot_limit` triggers
    /// cold failover to an idle peer instead of waiting for a slot on the warm node.
    #[serde(default)]
    pub failover_when_full: bool,
    /// Nodes that refused a turn for lack of a slot this dispatch tick. The
    /// scheduler treats them as full whatever `active_slots` says (the stored
    /// count can trail the node's own), so their warm runs wait as for any
    /// full owner and new runs go to peers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub full_node_ids: Vec<String>,
    /// Where the turn must run: `"microvm"`, `"host"` or `"contained"`. A
    /// host-class node (one advertising the `host` backend) only takes host
    /// and contained turns, and every other node only microVM turns. `None`
    /// means microVM.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_isolation: Option<String>,
    /// Pins the turn to one node (a host chat's chosen machine).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_node_id: Option<String>,
    /// The run's harness. A node that advertises `harness:*` capabilities
    /// only takes runs of a harness it lists; one that advertises none takes
    /// any (see [`vesper_node_proto::harness_caps`]). Dropped when no live
    /// node could run it, so the turn fails with the CLI's error instead of
    /// waiting forever.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_harness: Option<String>,
    /// Node IDs known to hold a warm git/build cache for one of the run's
    /// repositories (from prior runs on the same normalized repository or
    /// node inventory). Used as a soft scoring hint, never a hard filter.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repo_cached_node_ids: Vec<String>,
    /// Normalized canonical repository keys (e.g. `"github.com/owner/repo"`)
    /// attached to the run, matched against optional `repo_cache:<key>`
    /// capabilities or `disk_stats.cached_repos` entries advertised by nodes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repo_keys: Vec<String>,
    /// A node a new run should go to when it is eligible, ahead of headroom
    /// and cache scores but never ahead of a placement tier: an aside's run
    /// prefers the node its parent's run is on, where it can read the
    /// parent's checkout. Never a hard filter, so the run doesn't wait for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_node_id: Option<String>,
}

const fn default_true() -> bool {
    true
}

impl Default for NodeScheduleRequirements {
    fn default() -> Self {
        Self {
            required_backend: None,
            required_capabilities: Vec::new(),
            required_os: None,
            required_arch: None,
            placement: Default::default(),
            allowed_node_ids: None,
            excluded_run_ids: Vec::new(),
            excluded_chat_ids: Vec::new(),
            allow_cordoned_warm_affinity: true,
            failover_when_full: false,
            full_node_ids: Vec::new(),
            required_isolation: None,
            pinned_node_id: None,
            required_harness: None,
            repo_cached_node_ids: Vec::new(),
            repo_keys: Vec::new(),
            preferred_node_id: None,
        }
    }
}

impl NodeScheduleRequirements {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn with_backend(mut self, backend: impl Into<String>) -> Self {
        let b = backend.into();
        if !b.trim().is_empty() {
            self.required_backend = Some(b);
        }
        self
    }

    #[must_use]
    pub fn with_capability(mut self, capability: impl Into<String>) -> Self {
        let c = capability.into();
        if !c.trim().is_empty() {
            self.required_capabilities.push(c);
        }
        self
    }

    #[must_use]
    pub fn with_capabilities<I, S>(mut self, capabilities: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        for cap in capabilities {
            let c = cap.into();
            if !c.trim().is_empty() {
                self.required_capabilities.push(c);
            }
        }
        self
    }

    #[must_use]
    pub fn with_os(mut self, os: impl Into<String>) -> Self {
        let o = os.into();
        if !o.trim().is_empty() {
            self.required_os = Some(o);
        }
        self
    }

    #[must_use]
    pub fn with_allowed_node_ids<I, S>(mut self, ids: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.allowed_node_ids = Some(
            ids.into_iter()
                .map(Into::into)
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect(),
        );
        self
    }

    #[must_use]
    pub fn with_full_node_ids<I, S>(mut self, ids: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.full_node_ids = ids.into_iter().map(Into::into).collect();
        self
    }

    #[must_use]
    pub fn with_excluded_run_ids<I>(mut self, ids: I) -> Self
    where
        I: IntoIterator<Item = Uuid>,
    {
        self.excluded_run_ids = ids.into_iter().collect();
        self
    }

    #[must_use]
    pub fn with_isolation(mut self, isolation: impl Into<String>) -> Self {
        let i = isolation.into();
        if !i.trim().is_empty() {
            self.required_isolation = Some(i);
        }
        self
    }

    /// Requires a node that can run `harness` (see
    /// [`NodeScheduleRequirements::required_harness`]).
    #[must_use]
    pub fn with_harness(mut self, harness: impl Into<String>) -> Self {
        let h = harness.into();
        let h = h.trim();
        if !h.is_empty() {
            self.required_harness = Some(h.to_owned());
        }
        self
    }

    #[must_use]
    pub fn with_pinned_node(mut self, node_id: impl Into<String>) -> Self {
        let id = node_id.into();
        if !id.trim().is_empty() {
            self.pinned_node_id = Some(id.trim().to_owned());
        }
        self
    }

    /// Prefers `node_id` for a new run (see
    /// [`NodeScheduleRequirements::preferred_node_id`]).
    #[must_use]
    pub fn with_preferred_node(mut self, node_id: impl Into<String>) -> Self {
        let id = node_id.into();
        if !id.trim().is_empty() {
            self.preferred_node_id = Some(id.trim().to_owned());
        }
        self
    }

    #[must_use]
    pub fn with_excluded_chat_ids<I>(mut self, ids: I) -> Self
    where
        I: IntoIterator<Item = Uuid>,
    {
        self.excluded_chat_ids = ids.into_iter().collect();
        self
    }

    #[must_use]
    pub fn with_repo_cached_node_ids<I, S>(mut self, ids: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        for id in ids {
            let trimmed = id.into().trim().to_owned();
            if !trimmed.is_empty() && !self.repo_cached_node_ids.iter().any(|e| e == &trimmed) {
                self.repo_cached_node_ids.push(trimmed);
            }
        }
        self
    }

    #[must_use]
    pub fn with_repo_keys<I, S>(mut self, urls_or_keys: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        for raw in urls_or_keys {
            let raw = raw.into();
            if let Some(key) = normalize_repo_cache_key(&raw)
                && !self.repo_keys.iter().any(|e| e == &key)
            {
                self.repo_keys.push(key);
            }
        }
        self
    }

    /// Merges explicit requirements with fallback constraints declared in `runs.resolved_spec`.
    /// The run's isolation (missing means microVM) always becomes a
    /// requirement, and a host or contained run's chosen machine pins it.
    #[must_use]
    pub fn merged_with_resolved_spec(&self, resolved_spec: &Value) -> Self {
        let mut merged = self.clone();
        if merged.required_isolation.is_none() {
            merged.required_isolation = Some(run_isolation(resolved_spec).to_owned());
        }
        if merged.pinned_node_id.is_none()
            && is_host_class(merged.required_isolation.as_deref().unwrap_or_default())
            && let Some(node) = run_host_node(resolved_spec)
        {
            merged.pinned_node_id = Some(node.to_owned());
        }
        if merged.required_backend.is_none()
            && let Some(b) = resolved_spec
                .get("required_backend")
                .and_then(Value::as_str)
                .or_else(|| {
                    resolved_spec
                        .get("harness_options")
                        .and_then(|o| o.get("required_backend"))
                        .and_then(Value::as_str)
                })
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            merged.required_backend = Some(b.to_owned());
        }
        if merged.required_os.is_none()
            && let Some(os) = resolved_spec
                .get("required_os")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            merged.required_os = Some(os.to_owned());
        }
        if merged.required_arch.is_none()
            && let Some(arch) = resolved_spec
                .get("required_arch")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            merged.required_arch = Some(arch.to_owned());
        }
        for key in ["required_capabilities", "node_capabilities"] {
            if let Some(arr) = resolved_spec.get(key).and_then(Value::as_array) {
                for item in arr.iter().filter_map(Value::as_str) {
                    let trimmed = item.trim();
                    if !trimmed.is_empty()
                        && !merged
                            .required_capabilities
                            .iter()
                            .any(|existing| existing.trim().eq_ignore_ascii_case(trimmed))
                    {
                        merged.required_capabilities.push(trimmed.to_owned());
                    }
                }
            }
        }
        for key in [
            "required_capability",
            "node_capability",
            "inference_capability",
        ] {
            if let Some(cap) = resolved_spec
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                && !cap.is_empty()
                && !merged
                    .required_capabilities
                    .iter()
                    .any(|existing| existing.trim().eq_ignore_ascii_case(cap))
            {
                merged.required_capabilities.push(cap.to_owned());
            }
        }
        if let Some(opts) = resolved_spec
            .get("harness_options")
            .and_then(Value::as_object)
        {
            for key in [
                "required_capability",
                "node_capability",
                "inference_capability",
            ] {
                if let Some(cap) = opts.get(key).and_then(Value::as_str).map(str::trim)
                    && !cap.is_empty()
                    && !merged
                        .required_capabilities
                        .iter()
                        .any(|existing| existing.trim().eq_ignore_ascii_case(cap))
                {
                    merged.required_capabilities.push(cap.to_owned());
                }
            }
        }
        merged
    }
}

/// Minimum free disk bytes (`5 GiB`) below which a >95%-full disk suppresses
/// the `repo_cache_hit` bonus so critically full nodes shed work to peers.
pub const MIN_REPO_CACHE_DISK_FLOOR_BYTES: u64 = 5 * 1024 * 1024 * 1024;

/// Normalizes a Git clone URL or repository identifier (`https://`, `ssh://`,
/// SCP-style `git@host:owner/repo.git`, or local path) into a canonical
/// lowercase cache key (e.g. `"github.com/owner/repo"`).
#[must_use]
pub fn normalize_repo_cache_key(raw: &str) -> Option<String> {
    let mut s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Some((_, after_scheme)) = s.split_once("://") {
        s = after_scheme;
        // Strip optional `user[:pass]@` authority userinfo before the first `/`.
        let slash = s.find('/').unwrap_or(s.len());
        if let Some(at) = s[..slash].rfind('@') {
            s = &s[at + 1..];
        }
    } else if !s.starts_with('/')
        && let Some((lhs, rhs)) = s.split_once(':')
        && !lhs.contains('/')
        && !rhs.is_empty()
    {
        // SCP-style `git@github.com:owner/repo.git` -> `github.com/owner/repo`.
        let host = lhs.rsplit_once('@').map_or(lhs, |(_, h)| h);
        let mut combined = format!("{host}/{}", rhs.trim_start_matches('/'));
        while combined.ends_with('/') {
            combined.pop();
        }
        if let Some(stripped) = combined.strip_suffix(".git") {
            combined.truncate(stripped.len());
        }
        while combined.ends_with('/') {
            combined.pop();
        }
        let lower = combined.trim().to_ascii_lowercase();
        return (!lower.is_empty()).then_some(lower);
    }

    let mut trimmed = s.trim_end_matches('/');
    if let Some(stripped) = trimmed.strip_suffix(".git") {
        trimmed = stripped.trim_end_matches('/');
    }
    let lower = trimmed.trim().to_ascii_lowercase();
    (!lower.is_empty()).then_some(lower)
}

/// Extracts normalized repository cache keys declared directly in `runs.resolved_spec`.
#[must_use]
pub fn extract_spec_repo_cache_keys(resolved_spec: &Value) -> Vec<String> {
    let mut keys = Vec::new();
    let mut push_url = |raw: &str| {
        if let Some(k) = normalize_repo_cache_key(raw)
            && !keys.contains(&k)
        {
            keys.push(k);
        }
    };
    if let Some(url) = resolved_spec.get("repo_url").and_then(Value::as_str) {
        push_url(url);
    }
    if let Some(url) = resolved_spec.get("repository").and_then(|r| {
        r.as_str().or_else(|| {
            r.get("url")
                .or_else(|| r.get("repo_url"))
                .and_then(Value::as_str)
        })
    }) {
        push_url(url);
    }
    if let Some(arr) = resolved_spec.get("repositories").and_then(Value::as_array) {
        for item in arr {
            if let Some(s) = item.as_str() {
                push_url(s);
            } else if let Some(u) = item
                .get("clone_url")
                .or_else(|| item.get("repo_url"))
                .or_else(|| item.get("url"))
                .and_then(Value::as_str)
            {
                push_url(u);
            }
        }
    }
    keys
}

/// Ranking score for comparing eligible peer compute nodes.
///
/// Ordered lexicographically by:
/// 1. `free_slots` (`slot_limit - active_slots`),
/// 2. `platform_affinity` (`2` = matching `os` + `arch`, `1` = matching `os`, `0` = otherwise),
/// 3. `repo_cache_hit` (`1` when the node already holds a warm cache for the run's repository
///    and is not critically low on disk, `0` otherwise),
/// 4. `available_disk_bytes` (extracted from `disk_stats`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct NodeCandidateScore {
    pub free_slots: i32,
    pub platform_affinity: u8,
    pub repo_cache_hit: u8,
    pub available_disk_bytes: u64,
}

/// Outcome of scheduling a turn onto an enrolled [`RunnerNode`].
#[derive(Debug, Clone, PartialEq)]
pub struct ScheduleDecision {
    pub node: RunnerNode,
    /// `true` when the run kept its existing `assigned_node_id` without failing over.
    pub warm_affinity: bool,
    /// `true` when the run failed over from a previous `assigned_node_id` and the new node
    /// must cold-hydrate the workspace from its GitHub checkpoint branch.
    pub hydrate_from_checkpoint: bool,
    /// Previous `assigned_node_id` when cold checkpoint failover occurred.
    pub failover_from_node_id: Option<String>,
    /// Computed headroom and affinity score of the selected node.
    pub score: NodeCandidateScore,
}

/// Atomically claimed [`RunTurn`] paired with its compute-node [`ScheduleDecision`].
#[derive(Debug, Clone, PartialEq)]
pub struct ClaimedNodeTurn {
    pub turn: RunTurn,
    pub workspace_id: Uuid,
    pub checkpoint_branch: Option<String>,
    pub decision: ScheduleDecision,
}

/// Extracts free disk bytes reported in `runner_nodes.disk_stats`.
#[must_use]
pub fn extract_available_disk_bytes(disk_stats: &Value) -> u64 {
    disk_stats
        .get("available_bytes")
        .and_then(Value::as_u64)
        .or_else(|| disk_stats.get("free_bytes").and_then(Value::as_u64))
        .unwrap_or(0)
}

/// Whether `node.last_heartbeat_at` is strictly within the 45-second liveness window.
#[must_use]
pub fn is_node_heartbeat_fresh(node: &RunnerNode, now: DateTime<Utc>) -> bool {
    let cutoff = now - Duration::seconds(NODE_HEARTBEAT_STALE_SECS);
    node.last_heartbeat_at.is_some_and(|hb| hb > cutoff)
}

/// Whether `node` is currently paused due to battery power under an `ac_only` policy.
#[must_use]
pub fn is_node_battery_paused(node: &RunnerNode) -> bool {
    node.ac_only && node.power_state.trim().eq_ignore_ascii_case("battery")
}

/// Evaluates a single required capability selector against a [`RunnerNode`].
///
/// Rules:
/// - `"vm:mac"` matches `node.os == "macos"` or `"vm:mac"` in `node.capabilities`.
/// - `"vm:docker"` matches `"docker"` or `"vm:docker"` in `node.capabilities`.
/// - `"inference:mlx"` matches `"inference:mlx"` or `"inference:mlx:*"` in `node.capabilities`.
/// - Wildcard selectors ending in `":*"` (e.g. `"inference:ollama:*"`) match any capability
///   sharing that prefix (e.g. `"inference:ollama:qwen2.5-coder:32b"` or `"inference:ollama"`).
/// - Exact tokens match case-insensitively against `node.capabilities` (or an advertised `":*"`
///   wildcard capability covering that namespace).
#[must_use]
pub fn node_matches_capability(node: &RunnerNode, required: &str) -> bool {
    let req = required.trim().to_ascii_lowercase();
    if req.is_empty() {
        return true;
    }

    if req == "vm:mac" {
        return node.os.trim().eq_ignore_ascii_case("macos")
            || node
                .capabilities
                .iter()
                .any(|c| c.trim().eq_ignore_ascii_case("vm:mac"));
    }

    if req == "vm:docker" {
        return node.capabilities.iter().any(|c| {
            let cap = c.trim();
            cap.eq_ignore_ascii_case("docker") || cap.eq_ignore_ascii_case("vm:docker")
        });
    }

    if let Some(base) = req.strip_suffix(":*") {
        let prefix = format!("{base}:");
        return node.capabilities.iter().any(|c| {
            let cap = c.trim().to_ascii_lowercase();
            cap == base || cap == req || cap.starts_with(&prefix)
        });
    }

    if req == "inference:mlx" {
        return node.capabilities.iter().any(|c| {
            let cap = c.trim().to_ascii_lowercase();
            cap == "inference:mlx" || cap.starts_with("inference:mlx:")
        });
    }

    node.capabilities.iter().any(|c| {
        let cap = c.trim().to_ascii_lowercase();
        if cap == req {
            return true;
        }
        if let Some(adv_base) = cap.strip_suffix(":*") {
            let adv_prefix = format!("{adv_base}:");
            return req == adv_base || req.starts_with(&adv_prefix);
        }
        false
    })
}

/// Checks whether `node` satisfies all hard isolation, pin, OS, arch, backend, and capability
/// requirements. A host-class node never takes a microVM turn and vice versa.
#[must_use]
pub fn node_satisfies_requirements(node: &RunnerNode, reqs: &NodeScheduleRequirements) -> bool {
    // Host and contained turns both run on host-class nodes.
    let want = isolation_class(reqs.required_isolation.as_deref().unwrap_or_default());
    if node_isolation(&node.backends) != want || !reqs.placement.allows(node) {
        return false;
    }
    if let Some(pin) = reqs
        .pinned_node_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && node.id.trim() != pin
    {
        return false;
    }

    if let Some(req_os) = reqs
        .required_os
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && !node.os.trim().eq_ignore_ascii_case(req_os)
    {
        return false;
    }

    if let Some(req_arch) = reqs
        .required_arch
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && !node.arch.trim().eq_ignore_ascii_case(req_arch)
    {
        return false;
    }

    if let Some(req_backend) = reqs
        .required_backend
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && !node
            .backends
            .iter()
            .any(|b| b.trim().eq_ignore_ascii_case(req_backend))
    {
        return false;
    }

    if let Some(harness) = reqs.required_harness.as_deref()
        && !node_runs_harness(node, harness)
    {
        return false;
    }

    reqs.required_capabilities
        .iter()
        .all(|cap| node_matches_capability(node, cap))
}

/// Whether `node` can run `harness`, by its `harness:*` capabilities and by
/// the harness ids in its backends (the check the dispatcher repeats against
/// the live session before assigning).
fn node_runs_harness(node: &RunnerNode, harness: &str) -> bool {
    harness_compatible(&node.capabilities, harness)
        && vesper_realtime::node_lease::backends_support_harness(&node.backends, harness)
}

/// `reqs` without its harness requirement when no live node that meets the
/// rest of `reqs` could run the harness: the turn then goes where it would
/// have before harness capabilities, and a missing CLI fails it with its own
/// error rather than leaving it queued.
fn relax_unservable_harness<'a>(
    nodes: &[RunnerNode],
    reqs: &'a NodeScheduleRequirements,
    now: DateTime<Utc>,
) -> std::borrow::Cow<'a, NodeScheduleRequirements> {
    let Some(harness) = reqs.required_harness.as_deref() else {
        return std::borrow::Cow::Borrowed(reqs);
    };
    let mut without = reqs.clone();
    without.required_harness = None;
    let servable = nodes.iter().any(|n| {
        is_node_id_allowed(&n.id, &without)
            && n.revoked_at.is_none()
            && n.state.trim() != "draining"
            && is_node_heartbeat_fresh(n, now)
            && node_satisfies_requirements(n, &without)
            && node_runs_harness(n, harness)
    });
    if servable {
        std::borrow::Cow::Borrowed(reqs)
    } else {
        std::borrow::Cow::Owned(without)
    }
}

fn is_disk_critically_low(disk_stats: &Value, available_bytes: u64) -> bool {
    let Some(total) = disk_stats
        .get("total_bytes")
        .and_then(Value::as_u64)
        .filter(|&t| t > 0)
    else {
        return false;
    };
    available_bytes < MIN_REPO_CACHE_DISK_FLOOR_BYTES && available_bytes.saturating_mul(20) < total
}

fn node_has_repo_cache_hit(node: &RunnerNode, reqs: &NodeScheduleRequirements) -> bool {
    let node_id = node.id.trim();
    if reqs
        .repo_cached_node_ids
        .iter()
        .any(|id| id.trim() == node_id)
    {
        return true;
    }
    if reqs.repo_keys.is_empty() {
        return false;
    }
    for cap in &node.capabilities {
        if let Some(raw) = cap.trim().strip_prefix("repo_cache:")
            && let Some(key) = normalize_repo_cache_key(raw)
            && reqs.repo_keys.iter().any(|k| k == &key)
        {
            return true;
        }
    }
    if let Some(arr) = node
        .disk_stats
        .get("cached_repos")
        .and_then(Value::as_array)
    {
        for entry in arr.iter().filter_map(Value::as_str) {
            if let Some(key) = normalize_repo_cache_key(entry)
                && reqs.repo_keys.iter().any(|k| k == &key)
            {
                return true;
            }
        }
    }
    false
}

/// Computes the headroom, platform-affinity, and repository cache-hit score
/// for `node` under `reqs`.
#[must_use]
pub fn score_candidate_node_for_reqs(
    node: &RunnerNode,
    reference_node: Option<&RunnerNode>,
    reqs: &NodeScheduleRequirements,
) -> NodeCandidateScore {
    let free_slots = node.slot_limit.saturating_sub(node.active_slots).max(0);
    let platform_affinity = match reference_node {
        Some(prev) => {
            let os_matches =
                !prev.os.trim().is_empty() && node.os.trim().eq_ignore_ascii_case(prev.os.trim());
            let arch_matches = !prev.arch.trim().is_empty()
                && node.arch.trim().eq_ignore_ascii_case(prev.arch.trim());
            if os_matches && arch_matches {
                2
            } else if os_matches {
                1
            } else {
                0
            }
        }
        None => 0,
    };
    let available_disk_bytes = extract_available_disk_bytes(&node.disk_stats);
    let repo_cache_hit = u8::from(
        node_has_repo_cache_hit(node, reqs)
            && !is_disk_critically_low(&node.disk_stats, available_disk_bytes),
    );
    NodeCandidateScore {
        free_slots,
        platform_affinity,
        repo_cache_hit,
        available_disk_bytes,
    }
}

fn is_node_id_allowed(node_id: &str, reqs: &NodeScheduleRequirements) -> bool {
    match &reqs.allowed_node_ids {
        None => true,
        Some(ids) => ids.iter().any(|allowed| allowed.trim() == node_id.trim()),
    }
}

/// Whether `node` can take one more turn, counting this tick's refusals.
fn has_free_slot(node: &RunnerNode, reqs: &NodeScheduleRequirements) -> bool {
    node.active_slots < node.slot_limit
        && !reqs
            .full_node_ids
            .iter()
            .any(|full| full.trim() == node.id.trim())
}

fn is_eligible_new_or_failover_peer(
    node: &RunnerNode,
    reqs: &NodeScheduleRequirements,
    now: DateTime<Utc>,
) -> bool {
    is_node_id_allowed(&node.id, reqs)
        && node.revoked_at.is_none()
        && node.state.trim() == "active"
        && is_node_heartbeat_fresh(node, now)
        && !is_node_battery_paused(node)
        && has_free_slot(node, reqs)
        && node_satisfies_requirements(node, reqs)
}

/// Reason why [`evaluate_schedule_outcome`] could not place a turn on any node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnplacedReason {
    /// No runner nodes are enrolled in the workspace.
    NoNodes,
    /// All enrolled nodes have been revoked.
    AllRevoked,
    /// Enrolled nodes exist, but none match the run's isolation class.
    IsolationMismatch,
    /// No runner in the permitted isolation class matches a required target.
    PlacementMismatch,
    /// Matching nodes exist, but none are in `allowed_node_ids` (disconnected).
    NotAllowed,
    /// Matching nodes exist, but none match `pinned_node_id`, OS, arch, or backend.
    PlatformMismatch,
    /// Matching nodes exist, but none advertise the required harness.
    MissingHarness,
    /// Matching nodes exist, but none advertise all required capabilities.
    MissingCapability,
    /// Matching nodes exist, but all are draining (or cordoned without warm affinity).
    AllDrainingOrCordoned,
    /// Matching nodes exist, but all have stale heartbeats.
    AllOffline,
    /// Matching online nodes exist, but all are paused on battery (`ac_only`).
    AllBatteryPaused,
    /// Matching healthy online nodes exist, but all are at slot capacity.
    AllFull,
}

impl UnplacedReason {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoNodes => "no_nodes",
            Self::AllRevoked => "all_revoked",
            Self::IsolationMismatch => "isolation_mismatch",
            Self::PlacementMismatch => "placement_mismatch",
            Self::NotAllowed => "not_allowed",
            Self::PlatformMismatch => "platform_mismatch",
            Self::MissingHarness => "missing_harness",
            Self::MissingCapability => "missing_capability",
            Self::AllDrainingOrCordoned => "all_draining_or_cordoned",
            Self::AllOffline => "all_offline",
            Self::AllBatteryPaused => "all_battery_paused",
            Self::AllFull => "all_full",
        }
    }

    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::NoNodes => "no runner nodes are enrolled",
            Self::AllRevoked => "all runner nodes have been revoked",
            Self::IsolationMismatch => "no runner matches this chat's isolation class",
            Self::PlacementMismatch => "no runner matches the required placement",
            Self::NotAllowed => "no matching runner is connected",
            Self::PlatformMismatch => "no runner matches the required platform or machine",
            Self::MissingHarness => "no runner supports the selected harness",
            Self::MissingCapability => "no runner has the required capabilities",
            Self::AllDrainingOrCordoned => "matching runners are draining or cordoned",
            Self::AllOffline => "matching runners are offline",
            Self::AllBatteryPaused => "matching runners are paused on battery",
            Self::AllFull => "matching runners are busy",
        }
    }
}

/// Outcome of [`evaluate_schedule_outcome`]: either a placement or a typed reason.
#[derive(Debug, Clone, PartialEq)]
pub enum ScheduleOutcome {
    Placed(Box<ScheduleDecision>),
    Unplaced(UnplacedReason),
}

/// Summarized candidate node returned by [`evaluate_runner_visibility`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunnerChoice {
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

impl RunnerChoice {
    #[must_use]
    pub fn from_node(node: &RunnerNode, now: DateTime<Utc>) -> Self {
        let connected = node.revoked_at.is_none() && is_node_heartbeat_fresh(node, now);
        let state = match node.state.trim() {
            "cordoned" => "cordoned",
            "draining" => "draining",
            _ => "active",
        };
        let online = connected && state == "active";
        let free_slots = node.slot_limit.saturating_sub(node.active_slots).max(0);
        Self {
            labels: super::placement::labels(node),
            id: node.id.clone(),
            name: node.name.clone(),
            hostname: node.hostname.clone(),
            os: node.os.clone(),
            arch: node.arch.clone(),
            isolation: node_isolation(&node.backends).to_owned(),
            sandbox_kind: node.sandbox_kind.clone(),
            online,
            connected,
            state: state.to_owned(),
            slot_limit: node.slot_limit,
            active_slots: node.active_slots,
            free_slots,
        }
    }

    /// Human-readable status distinguishing connected `draining` / `cordoned`
    /// nodes from truly `offline` ones.
    #[must_use]
    pub fn status_label(&self) -> &'static str {
        match (self.connected, self.state.as_str()) {
            (true, "draining") => "draining",
            (true, "cordoned") => "cordoned",
            (true, _) => "online",
            (false, "draining") => "offline, draining",
            (false, "cordoned") => "offline, cordoned",
            (false, _) => "offline",
        }
    }
}

/// Single server-side visibility and alternative-runner predicate shared by
/// desktop, iOS, TUI, `TurnCompiler`, and MCP `list_runners`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunnerVisibility {
    /// `true` iff any isolation class has ≥2 enrolled, non-revoked, non-pinned nodes.
    /// Follows enrolled nodes (not online ones) so Settings stay editable while a machine sleeps.
    pub placement_settings_visible: bool,
    /// `true` iff the chat has ≥1 online alternative in the same isolation class
    /// (covering both normal multi-runner chats and the stranded-node case).
    pub show_runner_chip: bool,
    /// Currently assigned node, when present in `nodes`.
    pub assigned_node: Option<RunnerChoice>,
    /// Other enrolled, non-revoked, non-pinned nodes satisfying the chat's
    /// isolation class and hard requirements (online first, then free slots desc, then id asc).
    pub alternatives: Vec<RunnerChoice>,
    /// `true` when the chat's assigned (or pinned) node is unavailable while ≥1 alternative is online.
    pub stranded: bool,
    /// Display name of the unavailable assigned/pinned node when known.
    pub waiting_node_name: Option<String>,
}

/// Returns `true` when any isolation class has at least two enrolled,
/// non-revoked nodes that are not pinned to a `vesper-tui --local` chat.
#[must_use]
pub fn has_multi_runner_choice(nodes: &[RunnerNode], pinned_node_ids: &[String]) -> bool {
    let is_pinned = |id: &str| pinned_node_ids.iter().any(|p| p.trim() == id.trim());
    let mut microvm_count = 0usize;
    let mut host_count = 0usize;
    for n in nodes {
        if n.revoked_at.is_some() || is_pinned(&n.id) {
            continue;
        }
        if node_isolation(&n.backends) == "host" {
            host_count += 1;
        } else {
            microvm_count += 1;
        }
        if microvm_count >= 2 || host_count >= 2 {
            return true;
        }
    }
    false
}

/// Evaluates runner visibility and same-class alternatives for one chat/run.
#[must_use]
pub fn evaluate_runner_visibility(
    nodes: &[RunnerNode],
    reqs: &NodeScheduleRequirements,
    assigned_node_id: Option<&str>,
    now: DateTime<Utc>,
    pinned_node_ids: &[String],
) -> RunnerVisibility {
    let is_pinned = |id: &str| pinned_node_ids.iter().any(|p| p.trim() == id.trim());
    let placement_settings_visible = has_multi_runner_choice(nodes, pinned_node_ids);
    let assigned_id = assigned_node_id.map(str::trim).filter(|s| !s.is_empty());
    let assigned_row = assigned_id.and_then(|id| nodes.iter().find(|n| n.id.trim() == id));
    let assigned_node = assigned_row.map(|n| RunnerChoice::from_node(n, now));

    let mut alt_reqs = reqs.clone();
    // Same-class alternatives ignore a machine pin so a stranded pinned chat can
    // still offer "Run on Y instead".
    alt_reqs.pinned_node_id = None;
    let alt_reqs = &*relax_unservable_harness(nodes, &alt_reqs, now);

    let mut alternatives: Vec<RunnerChoice> = nodes
        .iter()
        .filter(|n| {
            n.revoked_at.is_none()
                && !is_pinned(&n.id)
                && assigned_id != Some(n.id.trim())
                && node_satisfies_requirements(n, alt_reqs)
        })
        .map(|n| RunnerChoice::from_node(n, now))
        .collect();
    alternatives.sort_by_key(|a| (Reverse(a.online), Reverse(a.free_slots), a.id.clone()));

    let has_online_alt = alternatives.iter().any(|a| a.online);
    let target_id = assigned_id.or_else(|| {
        reqs.pinned_node_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    });
    let target_node = target_id.and_then(|id| nodes.iter().find(|n| n.id.trim() == id));
    let target_available = target_node.is_some_and(|n| {
        n.revoked_at.is_none()
            && n.state.trim() != "draining"
            && is_node_heartbeat_fresh(n, now)
            && !is_node_battery_paused(n)
    });
    let stranded = target_id.is_some() && !target_available && has_online_alt;
    let waiting_node_name = if target_id.is_some() && !target_available {
        target_node
            .map(|n| n.name.clone())
            .or_else(|| target_id.map(str::to_owned))
    } else {
        None
    };

    RunnerVisibility {
        placement_settings_visible,
        show_runner_chip: has_online_alt,
        assigned_node,
        alternatives,
        stranded,
        waiting_node_name,
    }
}

/// Fetches all enrolled runner nodes for `workspace_id` along with the database clock.
pub async fn list_workspace_runner_nodes(
    conn: &mut sqlx::PgConnection,
    workspace_id: Uuid,
) -> sqlx::Result<(Vec<RunnerNode>, DateTime<Utc>)> {
    let db_now: DateTime<Utc> = sqlx::query_scalar("SELECT now()")
        .fetch_one(&mut *conn)
        .await?;
    let nodes: Vec<RunnerNode> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {RUNNER_NODE_COLUMNS} FROM runner_nodes \
         WHERE workspace_id = $1 ORDER BY id"
    )))
    .bind(workspace_id)
    .fetch_all(&mut *conn)
    .await?;
    Ok((nodes, db_now))
}

/// Explains why no eligible node matched `reqs` across `nodes`.
fn classify_unplaced_reason(
    nodes: &[RunnerNode],
    reqs: &NodeScheduleRequirements,
    now: DateTime<Utc>,
) -> UnplacedReason {
    if nodes.is_empty() {
        return UnplacedReason::NoNodes;
    }
    let live: Vec<&RunnerNode> = nodes.iter().filter(|n| n.revoked_at.is_none()).collect();
    if live.is_empty() {
        return UnplacedReason::AllRevoked;
    }
    let want_iso = isolation_class(reqs.required_isolation.as_deref().unwrap_or_default());
    let iso_match: Vec<&RunnerNode> = live
        .into_iter()
        .filter(|n| node_isolation(&n.backends) == want_iso)
        .collect();
    if iso_match.is_empty() {
        return UnplacedReason::IsolationMismatch;
    }
    if !iso_match.iter().any(|n| reqs.placement.allows(n)) {
        return UnplacedReason::PlacementMismatch;
    }
    let platform_match: Vec<&RunnerNode> = iso_match
        .into_iter()
        .filter(|n| {
            let pin_ok = reqs
                .pinned_node_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .is_none_or(|p| n.id.trim() == p);
            let os_ok = reqs
                .required_os
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .is_none_or(|os| n.os.trim().eq_ignore_ascii_case(os));
            let arch_ok = reqs
                .required_arch
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .is_none_or(|arch| n.arch.trim().eq_ignore_ascii_case(arch));
            let backend_ok = reqs
                .required_backend
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .is_none_or(|b| {
                    n.backends
                        .iter()
                        .any(|nb| nb.trim().eq_ignore_ascii_case(b))
                });
            reqs.placement.allows(n) && pin_ok && os_ok && arch_ok && backend_ok
        })
        .collect();
    if platform_match.is_empty() {
        return UnplacedReason::PlatformMismatch;
    }
    let harness_match: Vec<&RunnerNode> = platform_match
        .into_iter()
        .filter(|n| {
            reqs.required_harness
                .as_deref()
                .is_none_or(|h| harness_compatible(&n.capabilities, h))
        })
        .collect();
    if harness_match.is_empty() {
        return UnplacedReason::MissingHarness;
    }
    let cap_match: Vec<&RunnerNode> = harness_match
        .into_iter()
        .filter(|n| {
            reqs.required_capabilities
                .iter()
                .all(|cap| node_matches_capability(n, cap))
        })
        .collect();
    if cap_match.is_empty() {
        return UnplacedReason::MissingCapability;
    }
    let allowed_match: Vec<&RunnerNode> = cap_match
        .into_iter()
        .filter(|n| is_node_id_allowed(&n.id, reqs))
        .collect();
    if allowed_match.is_empty() {
        return UnplacedReason::NotAllowed;
    }
    let fresh_match: Vec<&RunnerNode> = allowed_match
        .into_iter()
        .filter(|n| is_node_heartbeat_fresh(n, now))
        .collect();
    if fresh_match.is_empty() {
        return UnplacedReason::AllOffline;
    }
    let active_match: Vec<&RunnerNode> = fresh_match
        .into_iter()
        .filter(|n| n.state.trim() == "active")
        .collect();
    if active_match.is_empty() {
        return UnplacedReason::AllDrainingOrCordoned;
    }
    let power_match: Vec<&RunnerNode> = active_match
        .into_iter()
        .filter(|n| !is_node_battery_paused(n))
        .collect();
    if power_match.is_empty() {
        return UnplacedReason::AllBatteryPaused;
    }
    UnplacedReason::AllFull
}

/// Pure scheduling decision returning either a placement or a typed [`UnplacedReason`].
#[must_use]
pub fn evaluate_schedule_outcome(
    nodes: &[RunnerNode],
    assigned_node_id: Option<&str>,
    reqs: &NodeScheduleRequirements,
    now: DateTime<Utc>,
) -> ScheduleOutcome {
    // An explicit placement never relaxes a harness constraint.
    let relaxed;
    let reqs = if reqs.placement.targets.is_empty() {
        relaxed = relax_unservable_harness(nodes, reqs, now);
        &*relaxed
    } else {
        reqs
    };
    let assigned = assigned_node_id.map(str::trim).filter(|s| !s.is_empty());

    if let Some(prev_id) = assigned {
        let prev_node = nodes.iter().find(|n| n.id == prev_id);

        if let Some(prev) = prev_node {
            let state = prev.state.trim();
            let admin_state_allows_warm =
                state == "active" || (state == "cordoned" && reqs.allow_cordoned_warm_affinity);
            let healthy_for_warm = is_node_id_allowed(&prev.id, reqs)
                && prev.revoked_at.is_none()
                && admin_state_allows_warm
                && is_node_heartbeat_fresh(prev, now)
                && !is_node_battery_paused(prev)
                && node_satisfies_requirements(prev, reqs);

            // Preserve affinity within the best available preference tier.
            let better = !reqs.placement.targets.is_empty()
                && nodes.iter().any(|peer| {
                    reqs.placement.rank(peer) < reqs.placement.rank(prev)
                        && is_eligible_new_or_failover_peer(peer, reqs, now)
                });
            if healthy_for_warm && !better {
                if has_free_slot(prev, reqs) {
                    let score = score_candidate_node_for_reqs(prev, Some(prev), reqs);
                    return ScheduleOutcome::Placed(Box::new(ScheduleDecision {
                        node: prev.clone(),
                        warm_affinity: true,
                        hydrate_from_checkpoint: false,
                        failover_from_node_id: None,
                        score,
                    }));
                }
                if !reqs.failover_when_full && reqs.placement.targets.is_empty() {
                    // Warm owner is alive and eligible, just temporarily at slot capacity;
                    // preserve sticky affinity rather than cold-migrating the workspace.
                    return ScheduleOutcome::Unplaced(UnplacedReason::AllFull);
                }
            }
        }

        // Cold checkpoint failover to the highest-headroom eligible peer node.
        if let Some((best, score)) = nodes
            .iter()
            .filter(|n| n.id != prev_id && is_eligible_new_or_failover_peer(n, reqs, now))
            .map(|n| (n, score_candidate_node_for_reqs(n, prev_node, reqs)))
            .max_by_key(|(n, score)| {
                (
                    Reverse(reqs.placement.rank(n)),
                    *score,
                    Reverse(n.id.as_str()),
                )
            })
        {
            return ScheduleOutcome::Placed(Box::new(ScheduleDecision {
                node: best.clone(),
                warm_affinity: false,
                hydrate_from_checkpoint: true,
                failover_from_node_id: Some(prev_id.to_owned()),
                score,
            }));
        }
        return ScheduleOutcome::Unplaced(classify_unplaced_reason(nodes, reqs, now));
    }

    let preferred = |n: &RunnerNode| {
        reqs.preferred_node_id
            .as_deref()
            .is_some_and(|p| n.id.trim() == p.trim())
    };
    match nodes
        .iter()
        .filter(|n| is_eligible_new_or_failover_peer(n, reqs, now))
        .map(|n| (n, score_candidate_node_for_reqs(n, None, reqs)))
        .max_by_key(|(n, score)| {
            (
                Reverse(reqs.placement.rank(n)),
                preferred(n),
                *score,
                Reverse(n.id.as_str()),
            )
        }) {
        Some((best, score)) => ScheduleOutcome::Placed(Box::new(ScheduleDecision {
            node: best.clone(),
            warm_affinity: false,
            hydrate_from_checkpoint: false,
            failover_from_node_id: None,
            score,
        })),
        None => ScheduleOutcome::Unplaced(classify_unplaced_reason(nodes, reqs, now)),
    }
}

/// Pure scheduling decision across a workspace's enrolled [`RunnerNode`]s:
///
/// 1. **Warm sticky affinity:** If `assigned_node_id` names a non-revoked, fresh-heartbeat,
///    non-battery-paused node that satisfies `reqs` (including `allowed_node_ids`) and is
///    `"active"` (or `"cordoned"` when `reqs.allow_cordoned_warm_affinity` is `true`;
///    `"draining"` is always excluded), returns that node with `hydrate_from_checkpoint: false`.
/// 2. **Cold checkpoint failover:** If `assigned_node_id` is `Some(prev)` and `prev` is stale,
///    disconnected (`!is_node_id_allowed`), `draining`, revoked, missing, incompatible, or
///    paused on battery (`ac_only && battery`), selects the highest-scoring `"active"` peer
///    node with `hydrate_from_checkpoint: true` and `failover_from_node_id: Some(prev)`.
/// 3. **Initial placement:** If `assigned_node_id` is `None`, selects the highest-scoring
///    `"active"` node with `hydrate_from_checkpoint: false`.
#[must_use]
pub fn evaluate_schedule_decision(
    nodes: &[RunnerNode],
    assigned_node_id: Option<&str>,
    reqs: &NodeScheduleRequirements,
    now: DateTime<Utc>,
) -> Option<ScheduleDecision> {
    match evaluate_schedule_outcome(nodes, assigned_node_id, reqs, now) {
        ScheduleOutcome::Placed(decision) => Some(*decision),
        ScheduleOutcome::Unplaced(_) => None,
    }
}

/// A run's workspace, assigned node, spec, harness and the database's clock.
type RunPlacementRow = (Uuid, Option<String>, Value, String, DateTime<Utc>);

fn warm_owner_takes_fast_path(
    nodes: &[RunnerNode],
    assigned_node_id: Option<&str>,
    reqs: &NodeScheduleRequirements,
    now: DateTime<Utc>,
) -> bool {
    let Some(prev_id) = assigned_node_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    if !reqs.placement.targets.is_empty() {
        return false;
    }
    let reqs = &*relax_unservable_harness(nodes, reqs, now);
    let Some(prev) = nodes.iter().find(|n| n.id == prev_id) else {
        return false;
    };
    let state = prev.state.trim();
    let admin_ok = state == "active" || (state == "cordoned" && reqs.allow_cordoned_warm_affinity);
    let healthy = is_node_id_allowed(&prev.id, reqs)
        && prev.revoked_at.is_none()
        && admin_ok
        && is_node_heartbeat_fresh(prev, now)
        && !is_node_battery_paused(prev)
        && node_satisfies_requirements(prev, reqs);
    healthy && (has_free_slot(prev, reqs) || !reqs.failover_when_full)
}

struct RepoCacheLookup<'a> {
    workspace_id: Uuid,
    run_id: Uuid,
    resolved_spec: &'a Value,
    nodes: &'a [RunnerNode],
    assigned_node_id: Option<&'a str>,
    now: DateTime<Utc>,
}

async fn populate_repo_cache_hints(
    conn: &mut sqlx::PgConnection,
    lookup: &RepoCacheLookup<'_>,
    reqs: &mut NodeScheduleRequirements,
) -> sqlx::Result<()> {
    if lookup.nodes.len() < 2
        || warm_owner_takes_fast_path(lookup.nodes, lookup.assigned_node_id, reqs, lookup.now)
    {
        return Ok(());
    }
    // The other soft hint a new run takes from its context.
    if lookup.assigned_node_id.is_none() {
        populate_aside_parent_hint(conn, lookup.run_id, reqs).await?;
    }

    for k in extract_spec_repo_cache_keys(lookup.resolved_spec) {
        if !reqs.repo_keys.contains(&k) {
            reqs.repo_keys.push(k);
        }
    }

    let attached_urls: Vec<String> = sqlx::query_scalar(
        r#"SELECT cr.repo_url
           FROM chat_repositories cr
           JOIN chat_sessions cs ON cs.id = cr.chat_id
           WHERE cs.current_run_id = $1
              OR EXISTS (
                  SELECT 1 FROM chat_messages cm
                  WHERE cm.session_id = cs.id AND cm.run_id = $1
              )
           UNION
           SELECT cs.repo_url
           FROM chat_sessions cs
           WHERE cs.repo_url IS NOT NULL
             AND (
                 cs.current_run_id = $1
                 OR EXISTS (
                     SELECT 1 FROM chat_messages cm
                     WHERE cm.session_id = cs.id AND cm.run_id = $1
                 )
             )"#,
    )
    .bind(lookup.run_id)
    .fetch_all(&mut *conn)
    .await?;

    for url in attached_urls {
        if let Some(k) = normalize_repo_cache_key(&url)
            && !reqs.repo_keys.contains(&k)
        {
            reqs.repo_keys.push(k);
        }
    }

    if reqs.repo_keys.is_empty() {
        return Ok(());
    }

    let rows: Vec<(String, Value, Option<String>)> = sqlx::query_as(
        r#"SELECT DISTINCT hosted.node_id,
                  r.resolved_spec,
                  repo.repo_url
           FROM (
               SELECT id, assigned_node_id, resolved_spec, updated_at
               FROM runs
               WHERE workspace_id = $1
                 AND id <> $2
                 AND (
                     assigned_node_id IS NOT NULL
                     OR EXISTS (
                         SELECT 1 FROM run_turns t
                         WHERE t.run_id = runs.id AND t.leased_node_id IS NOT NULL
                     )
                 )
               ORDER BY updated_at DESC
               LIMIT 256
           ) r
           CROSS JOIN LATERAL (
               SELECT r.assigned_node_id AS node_id
               WHERE r.assigned_node_id IS NOT NULL
               UNION
               SELECT t.leased_node_id AS node_id
               FROM run_turns t
               WHERE t.run_id = r.id AND t.leased_node_id IS NOT NULL
           ) hosted
           LEFT JOIN LATERAL (
               SELECT cr.repo_url
               FROM chat_sessions cs
               JOIN chat_repositories cr ON cr.chat_id = cs.id
               WHERE cs.current_run_id = r.id
                  OR EXISTS (
                      SELECT 1 FROM chat_messages cm
                      WHERE cm.session_id = cs.id AND cm.run_id = r.id
                  )
               UNION
               SELECT cs.repo_url
               FROM chat_sessions cs
               WHERE cs.repo_url IS NOT NULL
                 AND (
                     cs.current_run_id = r.id
                     OR EXISTS (
                         SELECT 1 FROM chat_messages cm
                         WHERE cm.session_id = cs.id AND cm.run_id = r.id
                     )
                 )
           ) repo ON TRUE"#,
    )
    .bind(lookup.workspace_id)
    .bind(lookup.run_id)
    .fetch_all(&mut *conn)
    .await?;

    for (node_id, past_spec, maybe_url) in rows {
        let trimmed_node = node_id.trim();
        if trimmed_node.is_empty()
            || reqs
                .repo_cached_node_ids
                .iter()
                .any(|id| id == trimmed_node)
        {
            continue;
        }
        let url_hit = maybe_url
            .as_deref()
            .and_then(normalize_repo_cache_key)
            .is_some_and(|k| reqs.repo_keys.contains(&k));
        let spec_hit = !url_hit
            && extract_spec_repo_cache_keys(&past_spec)
                .iter()
                .any(|k| reqs.repo_keys.contains(k));
        if url_hit || spec_hit {
            reqs.repo_cached_node_ids.push(trimmed_node.to_owned());
        }
    }
    Ok(())
}

/// Prefers, for an aside's run, the node its parent chat's live run is on:
/// there the aside can read the parent's checkout. Only a preference; an
/// aside placed elsewhere reads the snapshot in its prompt instead.
async fn populate_aside_parent_hint(
    conn: &mut sqlx::PgConnection,
    run_id: Uuid,
    reqs: &mut NodeScheduleRequirements,
) -> sqlx::Result<()> {
    if reqs.preferred_node_id.is_some() {
        return Ok(());
    }
    let node: Option<String> = sqlx::query_scalar(
        r#"SELECT p.assigned_node_id
           FROM chat_sessions a
           JOIN chat_sessions pc ON pc.id = a.parent_chat_id
           JOIN runs p ON p.id = pc.current_run_id
           WHERE a.current_run_id = $1
             AND p.id <> $1
             AND p.assigned_node_id IS NOT NULL
             AND p.state NOT IN ('completed', 'failed', 'cancelled')
           LIMIT 1"#,
    )
    .bind(run_id)
    .fetch_optional(&mut *conn)
    .await?
    .flatten();
    if let Some(node) = node.map(|n| n.trim().to_owned()).filter(|n| !n.is_empty()) {
        reqs.preferred_node_id = Some(node);
    }
    Ok(())
}

/// Evaluates whether an eligible [`RunnerNode`] currently exists for `run_id`
/// without mutating `runs.assigned_node_id`, so pre-dispatch run promotion does
/// not erase sticky affinity or cold-failover detection before
/// [`claim_turn_for_eligible_node`] claims a turn and slot.
pub async fn peek_runner_node_for_turn(
    pool: &PgPool,
    run_id: Uuid,
    reqs: &NodeScheduleRequirements,
) -> sqlx::Result<Option<ScheduleDecision>> {
    let mut conn = pool.acquire().await?;
    let run_row: Option<RunPlacementRow> = sqlx::query_as(
        "SELECT workspace_id, assigned_node_id, resolved_spec, COALESCE(harness, ''), now() \
         FROM runs WHERE id = $1",
    )
    .bind(run_id)
    .fetch_optional(&mut *conn)
    .await?;

    let Some((workspace_id, assigned_node_id, resolved_spec, harness, db_now)) = run_row else {
        return Ok(None);
    };

    let mut effective_reqs = reqs
        .merged_with_resolved_spec(&resolved_spec)
        .with_harness(harness);
    if effective_reqs.placement.targets.is_empty() {
        effective_reqs.placement = super::placement::for_turn(&mut conn, run_id, None).await?;
    }
    let nodes: Vec<RunnerNode> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {RUNNER_NODE_COLUMNS} FROM runner_nodes \
         WHERE workspace_id = $1 ORDER BY id"
    )))
    .bind(workspace_id)
    .fetch_all(&mut *conn)
    .await?;
    populate_repo_cache_hints(
        &mut conn,
        &RepoCacheLookup {
            workspace_id,
            run_id,
            resolved_spec: &resolved_spec,
            nodes: &nodes,
            assigned_node_id: assigned_node_id.as_deref(),
            now: db_now,
        },
        &mut effective_reqs,
    )
    .await?;

    Ok(evaluate_schedule_decision(
        &nodes,
        assigned_node_id.as_deref(),
        &effective_reqs,
        db_now,
    ))
}

/// Selects an eligible [`RunnerNode`] for `run_id` and atomically updates
/// `runs.assigned_node_id` on initial placement or cold checkpoint failover.
pub async fn select_runner_node_for_turn(
    pool: &PgPool,
    run_id: Uuid,
    reqs: &NodeScheduleRequirements,
) -> sqlx::Result<Option<ScheduleDecision>> {
    let mut tx = pool.begin().await?;

    let run_row: Option<RunPlacementRow> = sqlx::query_as(
        "SELECT workspace_id, assigned_node_id, resolved_spec, COALESCE(harness, ''), now() \
         FROM runs WHERE id = $1 FOR UPDATE",
    )
    .bind(run_id)
    .fetch_optional(&mut *tx)
    .await?;

    let Some((workspace_id, assigned_node_id, resolved_spec, harness, db_now)) = run_row else {
        return Ok(None);
    };

    let mut effective_reqs = reqs
        .merged_with_resolved_spec(&resolved_spec)
        .with_harness(harness);
    if effective_reqs.placement.targets.is_empty() {
        effective_reqs.placement = super::placement::for_turn(&mut tx, run_id, None).await?;
    }
    let nodes: Vec<RunnerNode> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {RUNNER_NODE_COLUMNS} FROM runner_nodes \
         WHERE workspace_id = $1 ORDER BY id FOR UPDATE"
    )))
    .bind(workspace_id)
    .fetch_all(&mut *tx)
    .await?;
    populate_repo_cache_hints(
        &mut tx,
        &RepoCacheLookup {
            workspace_id,
            run_id,
            resolved_spec: &resolved_spec,
            nodes: &nodes,
            assigned_node_id: assigned_node_id.as_deref(),
            now: db_now,
        },
        &mut effective_reqs,
    )
    .await?;

    let Some(decision) =
        evaluate_schedule_decision(&nodes, assigned_node_id.as_deref(), &effective_reqs, db_now)
    else {
        return Ok(None);
    };

    if assigned_node_id.as_deref() != Some(decision.node.id.as_str()) {
        sqlx::query(
            "UPDATE runs SET assigned_node_id = $2, runner_id = $2, updated_at = now() \
             WHERE id = $1",
        )
        .bind(run_id)
        .bind(&decision.node.id)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;
    Ok(Some(decision))
}

/// Upper bound on 32-row candidate pages scanned by one claim attempt.
const MAX_CLAIM_PAGES: usize = 16;

/// How long a turn waits for its full warm owner before it may cold-fail
/// over to an idle peer. Waiting keeps the checkout and harness session;
/// failing over costs a checkpoint hydrate and a cold handoff, which beats a
/// chat stuck behind its owner's long agent turns.
pub const WARM_OWNER_WAIT_SECS: i64 = 120;

#[derive(sqlx::FromRow)]
struct PendingTurnCandidate {
    turn_id: Uuid,
    run_id: Uuid,
    workspace_id: Uuid,
    assigned_node_id: Option<String>,
    checkpoint_branch: Option<String>,
    resolved_spec: Value,
    harness: String,
    queued_at: DateTime<Utc>,
    db_now: DateTime<Utc>,
}

/// Scans pending turns of active managed runs, finds the first turn whose workspace has an
/// eligible [`RunnerNode`] matching `reqs`, and atomically claims the turn and reserves a slot
/// on the chosen node. The run's `assigned_node_id` is left alone until the node accepts the
/// lease ([`accept_node_lease`]); the returned decision carries any cold failover.
pub async fn claim_turn_for_eligible_node(
    pool: &PgPool,
    reqs: &NodeScheduleRequirements,
    execution_token: Option<Uuid>,
    execution_expires_at: Option<DateTime<Utc>>,
) -> sqlx::Result<Option<ClaimedNodeTurn>> {
    let mut tx = pool.begin().await?;

    // Exclusions are applied in SQL so that unschedulable low-seq turns cannot
    // fill the page and starve everything behind them. Candidates that fail the
    // node-eligibility check (done in Rust) are remembered in `seen` and the next
    // page skips them, so scanning continues until one is eligible or the
    // pending set is exhausted (bounded by `MAX_CLAIM_PAGES`).
    let mut seen: Vec<Uuid> = Vec::new();
    for _ in 0..MAX_CLAIM_PAGES {
        let candidates: Vec<PendingTurnCandidate> = sqlx::query_as(
            r#"SELECT t.id AS turn_id,
                  r.id AS run_id,
                  r.workspace_id,
                  r.assigned_node_id,
                  r.checkpoint_branch,
                  r.resolved_spec,
                  COALESCE(r.harness, '') AS harness,
                  t.started_at AS queued_at,
                  now() AS db_now
           FROM run_turns t
           JOIN runs r ON r.id = t.run_id
           WHERE t.status = 'pending'
             AND r.mode = 'managed'
             AND r.state = 'running'
             AND (r.execution_expires_at IS NULL OR r.execution_expires_at <= now())
             AND NOT (r.id = ANY($1))
             AND NOT (t.id = ANY($2))
             AND NOT EXISTS (
                 SELECT 1 FROM chat_sessions c
                 WHERE c.current_run_id = r.id AND c.id = ANY($3)
             )
             -- Only a running turn blocks the run's next one: a done turn's
             -- leftover lease must not stall a follow-up message.
             AND NOT EXISTS (
                 SELECT 1 FROM run_turns b
                 WHERE b.run_id = t.run_id
                   AND b.status = 'running'
             )
           -- Oldest queued first, across runs: a chat's tenth message
           -- must not wait behind every run's first.
           ORDER BY t.started_at ASC, t.seq ASC, t.id ASC
           FOR UPDATE OF t, r SKIP LOCKED
           LIMIT 32"#,
        )
        .bind(&reqs.excluded_run_ids)
        .bind(&seen)
        .bind(&reqs.excluded_chat_ids)
        .fetch_all(&mut *tx)
        .await?;
        if candidates.is_empty() {
            break;
        }

        for candidate in candidates {
            seen.push(candidate.turn_id);
            let mut effective_reqs = reqs
                .merged_with_resolved_spec(&candidate.resolved_spec)
                .with_harness(candidate.harness.as_str());
            if effective_reqs.placement.targets.is_empty() {
                effective_reqs.placement =
                    super::placement::for_turn(&mut tx, candidate.run_id, Some(candidate.turn_id))
                        .await?;
            }
            if candidate.db_now - candidate.queued_at >= Duration::seconds(WARM_OWNER_WAIT_SECS) {
                effective_reqs.failover_when_full = true;
            }
            let nodes: Vec<RunnerNode> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "SELECT {RUNNER_NODE_COLUMNS} FROM runner_nodes \
                 WHERE workspace_id = $1 ORDER BY id FOR UPDATE"
            )))
            .bind(candidate.workspace_id)
            .fetch_all(&mut *tx)
            .await?;
            populate_repo_cache_hints(
                &mut tx,
                &RepoCacheLookup {
                    workspace_id: candidate.workspace_id,
                    run_id: candidate.run_id,
                    resolved_spec: &candidate.resolved_spec,
                    nodes: &nodes,
                    assigned_node_id: candidate.assigned_node_id.as_deref(),
                    now: candidate.db_now,
                },
                &mut effective_reqs,
            )
            .await?;

            let Some(mut decision) = evaluate_schedule_decision(
                &nodes,
                candidate.assigned_node_id.as_deref(),
                &effective_reqs,
                candidate.db_now,
            ) else {
                continue;
            };

            let claimed_turn: Option<RunTurn> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "UPDATE run_turns \
                 SET status = 'running', \
                     process_started_at = now(), \
                     execution_token = $2, \
                     execution_expires_at = $3, \
                     leased_node_id = NULL, node_lease_id = NULL \
                 WHERE id = $1 AND status = 'pending' \
                 RETURNING {TURN_COLUMNS}"
            )))
            .bind(candidate.turn_id)
            .bind(execution_token)
            .bind(execution_expires_at)
            .fetch_optional(&mut *tx)
            .await?;

            let Some(turn) = claimed_turn else {
                continue;
            };

            // `runs.assigned_node_id` names the node holding the run's warm
            // checkout and harness session, so only an accepted lease
            // (`accept_node_lease`) moves it. A turn dropped before the node
            // accepts leaves the previous owner in place, and the next claim
            // still sees the failover.
            let updated_node: RunnerNode = sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "UPDATE runner_nodes \
                 SET active_slots = active_slots + 1 \
                 WHERE id = $1 \
                 RETURNING {RUNNER_NODE_COLUMNS}"
            )))
            .bind(&decision.node.id)
            .fetch_one(&mut *tx)
            .await?;

            decision.node = updated_node;
            tx.commit().await?;

            return Ok(Some(ClaimedNodeTurn {
                turn,
                workspace_id: candidate.workspace_id,
                checkpoint_branch: candidate.checkpoint_branch,
                decision,
            }));
        }
    }

    // Roll back now rather than on drop: a dropped transaction's rollback is
    // only queued, and until it runs its `FOR UPDATE` locks make the next
    // claim (on another connection) skip these turns.
    tx.rollback().await?;
    Ok(None)
}

/// Decrements `active_slots` (floored at 0) on `node_id` when a turn settles between heartbeats.
pub async fn release_node_turn_slot(pool: &PgPool, node_id: &str) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE runner_nodes SET active_slots = GREATEST(active_slots - 1, 0) WHERE id = $1",
    )
    .bind(node_id)
    .execute(pool)
    .await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Node Link turn transitions
//
// Every change to a run's `state` or a turn's `status` lives in this store
// (`xtask check-run-transitions` fails on one anywhere else), so a fix to a
// transition, like clearing a finished turn's lease, can't miss a copy.
// ---------------------------------------------------------------------------

/// Marks a queued run running on `node_id`. Returns false when the run was
/// not queued anymore (another dispatcher promoted it).
/// Transitions a queued managed run to `'running'` without pre-binding
/// `assigned_node_id`, leaving node placement, slot reservation, and cold
/// failover detection to [`claim_turn_for_eligible_node`].
pub async fn promote_queued_run_for_dispatch<'e>(
    db: impl sqlx::PgExecutor<'e>,
    run_id: Uuid,
) -> sqlx::Result<bool> {
    let promoted: Option<Uuid> = sqlx::query_scalar(
        "UPDATE runs \
         SET state = 'running', updated_at = now() \
         WHERE id = $1 AND state = 'queued' \
         RETURNING id",
    )
    .bind(run_id)
    .fetch_optional(db)
    .await?;
    Ok(promoted.is_some())
}

pub async fn promote_queued_run_to_node<'e>(
    db: impl sqlx::PgExecutor<'e>,
    run_id: Uuid,
    node_id: &str,
) -> sqlx::Result<bool> {
    let promoted: Option<Uuid> = sqlx::query_scalar(
        "UPDATE runs \
         SET state = 'running', runner_id = $2, assigned_node_id = $2, updated_at = now() \
         WHERE id = $1 AND state = 'queued' \
         RETURNING id",
    )
    .bind(run_id)
    .bind(node_id)
    .fetch_optional(db)
    .await?;
    Ok(promoted.is_some())
}

/// Claims a run's next pending turn for a chat pinned to a node, unless one
/// of its turns is already running.
pub async fn claim_next_pinned_turn(
    pool: &PgPool,
    node_id: &str,
    run_id: Uuid,
    execution_token: Uuid,
    execution_expires_at: DateTime<Utc>,
) -> sqlx::Result<Option<RunTurn>> {
    let mut tx = pool.begin().await?;
    let turn: Option<RunTurn> = sqlx::query_as(
        "UPDATE run_turns \
         SET status = 'running', \
             process_started_at = now(), \
             execution_token = $2, \
             execution_expires_at = $3, \
             leased_node_id = NULL, node_lease_id = NULL \
         WHERE id = ( \
             SELECT t.id FROM run_turns t \
             WHERE t.run_id = $1 \
               AND t.status = 'pending' \
               AND NOT EXISTS ( \
                   SELECT 1 FROM run_turns b \
                   WHERE b.run_id = t.run_id AND b.status = 'running' \
               ) \
             ORDER BY t.seq ASC \
             FOR UPDATE SKIP LOCKED \
             LIMIT 1 \
         ) \
         RETURNING id, run_id, seq, trigger, input_message, started_at, ended_at, exit_code, \
                   status, process_started_at, log_key, usage, effort, effort_level, \
                   effort_reasons, execution_token, execution_expires_at, spoken",
    )
    .bind(run_id)
    .bind(execution_token)
    .bind(execution_expires_at)
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(t) = &turn {
        let policy = super::placement::for_turn(&mut tx, run_id, Some(t.id)).await?;
        if policy.mode == super::placement::Mode::Require {
            let node: Option<RunnerNode> = sqlx::query_as("SELECT * FROM runner_nodes WHERE id=$1 AND revoked_at IS NULL AND workspace_id=(SELECT workspace_id FROM runs WHERE id=$2) FOR UPDATE")
                .bind(node_id).bind(run_id).fetch_optional(&mut *tx).await?;
            let spec: Value = sqlx::query_scalar("SELECT resolved_spec FROM runs WHERE id=$1")
                .bind(run_id)
                .fetch_one(&mut *tx)
                .await?;
            let requirements = NodeScheduleRequirements::new().merged_with_resolved_spec(&spec);
            if !node.is_some_and(|n| {
                policy.allows(&n) && node_satisfies_requirements(&n, &requirements)
            }) {
                tx.rollback().await?;
                return Ok(None);
            }
        }
    }
    tx.commit().await?;
    Ok(turn)
}

/// Puts a claimed turn that could not be dispatched back to pending. Its
/// persisted lease (if any) is left alone.
pub async fn requeue_claimed_turn<'e>(
    db: impl sqlx::PgExecutor<'e>,
    turn_id: Uuid,
) -> sqlx::Result<u64> {
    Ok(sqlx::query(
        "UPDATE run_turns \
         SET status = 'pending', process_started_at = NULL, \
             execution_token = NULL, execution_expires_at = NULL \
         WHERE id = $1 AND status = 'running'",
    )
    .bind(turn_id)
    .execute(db)
    .await?
    .rows_affected())
}

/// Records a lease a node accepted: the turn row gets the node, the lease id
/// and a fresh execution claim, and the run is marked running on the node.
/// Returns false when the turn is not running anymore or not this run's in
/// `workspace_id` (the lease is void).
pub async fn accept_node_lease(pool: &PgPool, lease: &AcceptedLease<'_>) -> sqlx::Result<bool> {
    let mut tx = pool.begin().await?;
    let updated = sqlx::query(
        "UPDATE run_turns t \
         SET leased_node_id = $3, node_lease_id = $4, execution_expires_at = $5 \
         FROM runs r \
         WHERE t.id = $1 AND t.run_id = $2 AND t.status = 'running' \
           AND r.id = t.run_id AND r.workspace_id = $6",
    )
    .bind(lease.turn_id)
    .bind(lease.run_id)
    .bind(lease.node_id)
    .bind(lease.lease_id)
    .bind(lease.execution_expires_at)
    .bind(lease.workspace_id)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if updated == 0 {
        return Ok(false);
    }
    sqlx::query(
        "UPDATE runs \
         SET assigned_node_id = $2, \
             runner_id = CASE WHEN state IN ('queued', 'starting') THEN $2 ELSE runner_id END, \
             state = CASE WHEN state IN ('queued', 'starting') THEN 'running' ELSE state END, \
             updated_at = now() \
         WHERE id = $1 AND workspace_id = $3",
    )
    .bind(lease.run_id)
    .bind(lease.node_id)
    .bind(lease.workspace_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

/// A lease a node accepted, for [`accept_node_lease`].
#[derive(Debug, Clone, Copy)]
pub struct AcceptedLease<'a> {
    pub turn_id: Uuid,
    pub run_id: Uuid,
    pub workspace_id: Uuid,
    pub node_id: &'a str,
    pub lease_id: &'a str,
    pub execution_expires_at: DateTime<Utc>,
}

/// Which running turns a Node Link requeue may put back to pending. Each
/// clears the execution claim and the persisted lease.
#[derive(Debug, Clone, Copy)]
pub enum NodeTurnRequeue<'a> {
    /// The node no longer holds the lease: requeue unless the row is
    /// persisted as leased to another node.
    Orphaned { node_id: &'a str },
    /// The node never accepted the lease (it isn't on the row).
    Unaccepted { node_id: &'a str, lease_id: &'a str },
    /// The node rejected the turn as retryable.
    Rejected,
}

/// Requeues one running turn of a lease that ended without settling.
pub async fn requeue_node_turn<'e>(
    db: impl sqlx::PgExecutor<'e>,
    turn_id: Uuid,
    why: NodeTurnRequeue<'_>,
) -> sqlx::Result<u64> {
    let done = match why {
        NodeTurnRequeue::Orphaned { node_id } => {
            sqlx::query(
                "UPDATE run_turns \
                 SET status = 'pending', process_started_at = NULL, \
                     execution_token = NULL, execution_expires_at = NULL, \
                     leased_node_id = NULL, node_lease_id = NULL \
                 WHERE id = $1 AND status = 'running' \
                   AND (leased_node_id IS NULL OR leased_node_id = $2)",
            )
            .bind(turn_id)
            .bind(node_id)
            .execute(db)
            .await?
        }
        NodeTurnRequeue::Unaccepted { node_id, lease_id } => {
            sqlx::query(
                "UPDATE run_turns \
                 SET status = 'pending', process_started_at = NULL, \
                     execution_token = NULL, execution_expires_at = NULL, \
                     leased_node_id = NULL, node_lease_id = NULL \
                 WHERE id = $1 AND status = 'running' \
                   AND node_lease_id IS DISTINCT FROM $2 \
                   AND (leased_node_id IS NULL OR leased_node_id = $3)",
            )
            .bind(turn_id)
            .bind(lease_id)
            .bind(node_id)
            .execute(db)
            .await?
        }
        NodeTurnRequeue::Rejected => {
            sqlx::query(
                "UPDATE run_turns \
                 SET status = 'pending', process_started_at = NULL, \
                     execution_token = NULL, execution_expires_at = NULL, \
                     leased_node_id = NULL, node_lease_id = NULL \
                 WHERE id = $1 AND status = 'running'",
            )
            .bind(turn_id)
            .execute(db)
            .await?
        }
    };
    Ok(done.rows_affected())
}

/// Requeues running turns persisted as leased to `node_id` in `workspace_id`
/// except `keep` (the turns it reported on reconnect), skipping paused runs.
pub async fn requeue_unreported_node_turns<'e>(
    db: impl sqlx::PgExecutor<'e>,
    node_id: &str,
    workspace_id: Uuid,
    keep: &[Uuid],
) -> sqlx::Result<u64> {
    Ok(sqlx::query(
        "UPDATE run_turns t \
         SET status = 'pending', process_started_at = NULL, \
             execution_token = NULL, execution_expires_at = NULL, \
             leased_node_id = NULL, node_lease_id = NULL \
         FROM runs r \
         WHERE t.leased_node_id = $1 AND t.status = 'running' \
           AND t.id <> ALL($2::uuid[]) \
           AND r.id = t.run_id AND r.workspace_id = $3 AND r.state <> 'paused'",
    )
    .bind(node_id)
    .bind(keep)
    .bind(workspace_id)
    .execute(db)
    .await?
    .rows_affected())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Duration as StdDuration;
    use vesper_db::runner_nodes::{
        MintEnrollmentTokenParams, NodeHeartbeatUpdate, RedeemEnrollmentParams,
        mint_enrollment_token, record_node_heartbeat, redeem_enrollment_token, revoke_runner_node,
        set_node_admin_state,
    };
    use vesper_db::testdb;

    /// Accepts `claimed`'s lease the way a node does, which is what binds the
    /// run to the node.
    async fn accept(pool: &PgPool, claimed: &ClaimedNodeTurn) {
        let lease_id = format!("lease-{}", claimed.turn.id);
        assert!(
            accept_node_lease(
                pool,
                &AcceptedLease {
                    turn_id: claimed.turn.id,
                    run_id: claimed.turn.run_id,
                    workspace_id: claimed.workspace_id,
                    node_id: &claimed.decision.node.id,
                    lease_id: &lease_id,
                    execution_expires_at: Utc::now() + Duration::minutes(5),
                },
            )
            .await
            .unwrap()
        );
    }

    fn sample_node(id: &str, now: DateTime<Utc>) -> RunnerNode {
        RunnerNode {
            labels: vec![],
            id: id.into(),
            workspace_id: Uuid::nil(),
            name: id.into(),
            hostname: format!("{id}.local"),
            os: "linux".into(),
            arch: "x86_64".into(),
            backends: vec!["microvm".into(), "docker".into()],
            capabilities: vec!["docker".into()],
            slot_limit: 4,
            active_slots: 0,
            power_state: "ac".into(),
            ac_only: false,
            state: "active".into(),
            tailscale_addrs: vec!["100.64.0.1".into()],
            disk_stats: json!({ "available_bytes": 100_000_000_000_u64 }),
            sandbox_kind: "unknown".into(),
            resource_stats: serde_json::json!({}),
            version: "0.1.0".into(),
            token_hash: vec![0_u8; 32],
            enrolled_at: now - Duration::minutes(10),
            last_heartbeat_at: Some(now - Duration::seconds(5)),
            revoked_at: None,
        }
    }

    #[test]
    fn capability_matching_covers_vm_mac_docker_and_inference_wildcards() {
        let now = Utc::now();
        let mut mac_node = sample_node("mac-1", now);
        mac_node.os = "macos".into();
        mac_node.arch = "aarch64".into();
        mac_node.capabilities = vec![
            "apple_hv".into(),
            "inference:mlx".into(),
            "inference:ollama:qwen2.5-coder:32b".into(),
        ];

        let linux_node = sample_node("linux-1", now);

        // vm:mac matches os == "macos" even without explicit "vm:mac" capability token.
        assert!(node_matches_capability(&mac_node, "vm:mac"));
        assert!(!node_matches_capability(&linux_node, "vm:mac"));

        let mut linux_with_mac_cap = linux_node.clone();
        linux_with_mac_cap.capabilities.push("vm:mac".into());
        assert!(node_matches_capability(&linux_with_mac_cap, "vm:mac"));

        // vm:docker matches "docker" or "vm:docker" in capabilities.
        assert!(node_matches_capability(&linux_node, "vm:docker"));
        assert!(!node_matches_capability(&mac_node, "vm:docker"));

        // inference:mlx & inference:ollama:* wildcards and exact model selectors.
        assert!(node_matches_capability(&mac_node, "inference:mlx"));
        assert!(node_matches_capability(&mac_node, "inference:ollama:*"));
        assert!(node_matches_capability(
            &mac_node,
            "inference:ollama:qwen2.5-coder:32b"
        ));
        assert!(!node_matches_capability(
            &mac_node,
            "inference:ollama:llama3.3:70b"
        ));
        assert!(!node_matches_capability(&linux_node, "inference:ollama:*"));
    }

    #[test]
    fn a_node_that_refused_for_capacity_keeps_its_warm_runs() {
        let now = Utc::now();
        // node-a's stored count says it has room, but it just refused a
        // turn as full this tick.
        let owner = sample_node("node-a", now);
        let peer = sample_node("node-b", now);
        let nodes = [owner, peer];
        let reqs = NodeScheduleRequirements::new().with_full_node_ids(["node-a"]);

        // Its warm run waits for it instead of cold-failing over.
        assert_eq!(
            evaluate_schedule_outcome(&nodes, Some("node-a"), &reqs, now),
            ScheduleOutcome::Unplaced(UnplacedReason::AllFull)
        );
        // A new run goes to the idle peer.
        let pick = evaluate_schedule_decision(&nodes, None, &reqs, now).expect("peer");
        assert_eq!(pick.node.id, "node-b");
    }

    #[test]
    fn placement_ranks_eligible_peers_and_recovers_across_harnesses() {
        use crate::store::placement::{Mode, Placement};
        let now = Utc::now();
        for harness in vesper_harness::agentdef::HARNESSES {
            let mut nodes = [
                sample_node("mac", now),
                sample_node("cloud", now),
                sample_node("backup", now),
            ];
            nodes[1].labels.push("always-on".into());
            nodes[1].active_slots = 3;
            let mut req = NodeScheduleRequirements::new().with_harness(harness);
            req.placement = Placement {
                mode: Mode::Require,
                targets: vec!["label:always-on".into()],
            };
            let pick = |nodes: &[RunnerNode], req: &NodeScheduleRequirements| {
                evaluate_schedule_decision(nodes, Some("mac"), req, now).map(|d| d.node.id)
            };
            assert_eq!(pick(&nodes, &req).as_deref(), Some("cloud"));
            nodes[1].last_heartbeat_at = None;
            assert_eq!(pick(&nodes, &req), None);
            req.placement.mode = Mode::Prefer;
            assert_eq!(pick(&nodes, &req).as_deref(), Some("mac"));
            req.placement.targets.push("node:backup".into());
            assert_eq!(pick(&nodes, &req).as_deref(), Some("backup"));
            nodes[1].last_heartbeat_at = Some(now);
            assert_eq!(pick(&nodes, &req).as_deref(), Some("cloud"));
            req.placement.targets.pop();
            req.placement.mode = Mode::Require;
            nodes[1].active_slots = 4;
            assert_eq!(pick(&nodes, &req), None);
            nodes[1].active_slots = 0;
            nodes[1].backends = vec!["host".into()];
            assert_eq!(pick(&nodes, &req), None);
            req = req.with_isolation("host");
            assert_eq!(pick(&nodes, &req).as_deref(), Some("cloud"));
            req = req.with_capability("missing");
            assert_eq!(pick(&nodes, &req), None);
        }
    }

    #[test]
    fn harness_ids_in_backends_steer_placement_like_the_dispatcher() {
        let now = Utc::now();
        // Older nodes name their harness in `backends`, not in `harness:*`
        // capabilities; the dispatcher refuses them for other harnesses, so
        // the scheduler must not place there either.
        let mut codex_only = sample_node("a-codex", now);
        codex_only.backends = vec!["bwrap".into(), "codex".into()];
        let agnostic = sample_node("b-agnostic", now);
        let reqs = NodeScheduleRequirements::new().with_harness("claude-code");

        let pick =
            evaluate_schedule_decision(&[codex_only.clone(), agnostic.clone()], None, &reqs, now)
                .expect("harness-agnostic node");
        assert_eq!(pick.node.id, "b-agnostic");
        // The warm owner can't run the run's harness: fail over rather than
        // pick it again every tick.
        let pick = evaluate_schedule_decision(
            &[codex_only.clone(), agnostic],
            Some("a-codex"),
            &reqs,
            now,
        )
        .expect("failover");
        assert_eq!(pick.failover_from_node_id.as_deref(), Some("a-codex"));
        // Nothing can run it: relaxed, so the CLI's own error surfaces.
        let pick = evaluate_schedule_decision(std::slice::from_ref(&codex_only), None, &reqs, now)
            .expect("requirement relaxed");
        assert_eq!(pick.node.id, "a-codex");
    }

    #[test]
    fn harness_requirement_prefers_nodes_that_list_the_harness() {
        let now = Utc::now();
        // A pod with only claude, a pod with only codex, and an older node
        // that lists no harnesses (it may run anything).
        let mut claude_pod = sample_node("a-claude", now);
        claude_pod.capabilities = vec!["harness:claude-code".into(), "harness:local".into()];
        let mut codex_pod = sample_node("b-codex", now);
        codex_pod.capabilities = vec!["harness:codex".into(), "harness:local".into()];
        codex_pod.active_slots = 3;
        let unlisted = sample_node("c-unlisted", now);
        let reqs = NodeScheduleRequirements::new().with_harness("codex");

        // The busier codex pod still wins over the idle claude-only pod.
        let pick =
            evaluate_schedule_decision(&[claude_pod.clone(), codex_pod.clone()], None, &reqs, now)
                .expect("codex pod");
        assert_eq!(pick.node.id, "b-codex");

        // A full codex pod leaves the turn queued for it, not on the claude pod.
        let mut full_codex = codex_pod.clone();
        full_codex.active_slots = full_codex.slot_limit;
        assert!(
            evaluate_schedule_decision(&[claude_pod.clone(), full_codex.clone()], None, &reqs, now)
                .is_none()
        );

        // A node listing no harnesses may run codex.
        let pick =
            evaluate_schedule_decision(&[claude_pod.clone(), unlisted.clone()], None, &reqs, now)
                .expect("unlisted node");
        assert_eq!(pick.node.id, "c-unlisted");

        // No live node can run codex: the requirement is dropped, so the turn
        // runs (and fails with the CLI's own error) instead of waiting forever.
        let pick = evaluate_schedule_decision(std::slice::from_ref(&claude_pod), None, &reqs, now)
            .expect("requirement relaxed");
        assert_eq!(pick.node.id, "a-claude");

        // A stale codex pod doesn't count as able to serve it.
        let mut stale_codex = codex_pod;
        stale_codex.last_heartbeat_at = Some(now - Duration::minutes(5));
        let pick = evaluate_schedule_decision(&[claude_pod, stale_codex], None, &reqs, now)
            .expect("stale node ignored");
        assert_eq!(pick.node.id, "a-claude");
    }

    #[test]
    fn pure_scoring_warm_sticky_cordoned_draining_and_battery_failover() {
        let now = Utc::now();

        let mut mac_primary = sample_node("mac-primary", now);
        mac_primary.os = "macos".into();
        mac_primary.arch = "aarch64".into();
        mac_primary.slot_limit = 4;
        mac_primary.active_slots = 3; // only 1 free slot
        mac_primary.ac_only = true;
        mac_primary.power_state = "ac".into();

        let mut mac_peer_low_disk = sample_node("mac-peer-a", now);
        mac_peer_low_disk.os = "macos".into();
        mac_peer_low_disk.arch = "aarch64".into();
        mac_peer_low_disk.slot_limit = 4;
        mac_peer_low_disk.active_slots = 1; // 3 free slots
        mac_peer_low_disk.disk_stats = json!({ "available_bytes": 200_000_u64 });

        let mut mac_peer_high_disk = sample_node("mac-peer-b", now);
        mac_peer_high_disk.os = "macos".into();
        mac_peer_high_disk.arch = "aarch64".into();
        mac_peer_high_disk.slot_limit = 4;
        mac_peer_high_disk.active_slots = 1; // 3 free slots (ties with peer-a on slots & os/arch)
        mac_peer_high_disk.disk_stats = json!({ "available_bytes": 900_000_u64 });

        let mut linux_peer_same_slots = sample_node("linux-peer", now);
        linux_peer_same_slots.os = "linux".into();
        linux_peer_same_slots.arch = "x86_64".into();
        linux_peer_same_slots.slot_limit = 4;
        linux_peer_same_slots.active_slots = 1; // 3 free slots, huge disk, but mismatched os/arch
        linux_peer_same_slots.disk_stats = json!({ "available_bytes": 9_000_000_u64 });

        let nodes = vec![
            mac_primary.clone(),
            mac_peer_low_disk.clone(),
            mac_peer_high_disk.clone(),
            linux_peer_same_slots.clone(),
        ];

        // 1. Warm sticky affinity wins over peers with more free slots!
        let reqs = NodeScheduleRequirements::new();
        let warm = evaluate_schedule_decision(&nodes, Some("mac-primary"), &reqs, now).unwrap();
        assert_eq!(warm.node.id, "mac-primary");
        assert!(warm.warm_affinity);
        assert!(!warm.hydrate_from_checkpoint);
        assert_eq!(warm.failover_from_node_id, None);

        // 2. Cordoned node rejects new runs, but allows warm continuation!
        let mut cordoned_nodes = nodes.clone();
        cordoned_nodes[0].state = "cordoned".into();
        let new_on_cordoned = evaluate_schedule_decision(
            &cordoned_nodes[..1],
            None,
            &NodeScheduleRequirements::new(),
            now,
        );
        assert!(new_on_cordoned.is_none());

        let warm_on_cordoned =
            evaluate_schedule_decision(&cordoned_nodes, Some("mac-primary"), &reqs, now).unwrap();
        assert_eq!(warm_on_cordoned.node.id, "mac-primary");
        assert!(warm_on_cordoned.warm_affinity);
        assert!(!warm_on_cordoned.hydrate_from_checkpoint);

        // 3. Draining always evicts warm runs -> cold checkpoint failover to highest-headroom
        // matching os/arch + highest disk peer ("mac-peer-b").
        let mut draining_nodes = nodes.clone();
        draining_nodes[0].state = "draining".into();
        let drained =
            evaluate_schedule_decision(&draining_nodes, Some("mac-primary"), &reqs, now).unwrap();
        assert_eq!(drained.node.id, "mac-peer-b");
        assert!(!drained.warm_affinity);
        assert!(drained.hydrate_from_checkpoint);
        assert_eq!(
            drained.failover_from_node_id.as_deref(),
            Some("mac-primary")
        );

        // 4. Battery transition under ac_only triggers cold checkpoint failover.
        let mut battery_nodes = nodes.clone();
        battery_nodes[0].power_state = "battery".into();
        let battery_failover =
            evaluate_schedule_decision(&battery_nodes, Some("mac-primary"), &reqs, now).unwrap();
        assert_eq!(battery_failover.node.id, "mac-peer-b");
        assert!(battery_failover.hydrate_from_checkpoint);
        assert_eq!(
            battery_failover.failover_from_node_id.as_deref(),
            Some("mac-primary")
        );

        // 5. Stale heartbeat (exact 45s boundary is considered stale: last_heartbeat_at <= now - 45s).
        let mut stale_nodes = nodes;
        stale_nodes[0].last_heartbeat_at = Some(now - Duration::seconds(NODE_HEARTBEAT_STALE_SECS));
        let stale_failover =
            evaluate_schedule_decision(&stale_nodes, Some("mac-primary"), &reqs, now).unwrap();
        assert_eq!(stale_failover.node.id, "mac-peer-b");
        assert!(stale_failover.hydrate_from_checkpoint);
    }

    async fn enroll_test_node(
        pool: &PgPool,
        workspace_id: Uuid,
        params: RedeemEnrollmentParams,
    ) -> RunnerNode {
        let minted = mint_enrollment_token(
            pool,
            &MintEnrollmentTokenParams {
                workspace_id,
                created_by_user_id: None,
                label: params.node_id.clone(),
                ttl: Some(StdDuration::from_secs(300)),
            },
        )
        .await
        .unwrap();
        redeem_enrollment_token(pool, &minted.plaintext_token, &params)
            .await
            .unwrap()
            .node
    }

    #[tokio::test]
    async fn db_scheduler_vm_mac_battery_failover_cordoned_draining_and_headroom() {
        let db = match testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("{e}"),
        };
        let pool = &db.pool;

        vesper_db::seed::run(pool, &vesper_db::seed::Options::default(), |p| {
            Ok::<_, std::convert::Infallible>(p.to_string())
        })
        .await
        .unwrap();
        let me = vesper_db::identity::get_local_user(pool)
            .await
            .unwrap()
            .unwrap();
        let ws = me.workspace_id;
        let agent: Uuid = sqlx::query_scalar(
            "INSERT INTO agents (workspace_id, name, handle) \
             VALUES ($1, 'Sched Agent', 'sched-agent') RETURNING id",
        )
        .bind(ws)
        .fetch_one(pool)
        .await
        .unwrap();

        // Enroll 1 Linux node and 2 macOS nodes with differing slot/disk headroom.
        enroll_test_node(
            pool,
            ws,
            RedeemEnrollmentParams {
                node_id: "linux-box".into(),
                name: "Linux Worker".into(),
                hostname: "linux.local".into(),
                os: "linux".into(),
                arch: "x86_64".into(),
                backends: vec!["docker".into(), "local".into()],
                capabilities: vec!["vm:docker".into()],
                slot_limit: 8,
                power_state: "ac".into(),
                ac_only: false,
                tailscale_addrs: vec!["100.64.0.10".into()],
                disk_stats: json!({"available_bytes": 900_000_000_000_u64}),
                sandbox_kind: "unknown".into(),
                resource_stats: serde_json::json!({}),
                version: "0.1.0".into(),
            },
        )
        .await;

        enroll_test_node(
            pool,
            ws,
            RedeemEnrollmentParams {
                node_id: "mac-laptop".into(),
                name: "MacBook Pro".into(),
                hostname: "mbp.local".into(),
                os: "macos".into(),
                arch: "aarch64".into(),
                backends: vec!["microvm".into(), "local".into()],
                capabilities: vec!["apple_hv".into(), "inference:mlx".into()],
                slot_limit: 4,
                power_state: "ac".into(),
                ac_only: true,
                tailscale_addrs: vec!["100.64.0.11".into()],
                disk_stats: json!({"available_bytes": 500_000_000_000_u64}),
                sandbox_kind: "unknown".into(),
                resource_stats: serde_json::json!({}),
                version: "0.1.0".into(),
            },
        )
        .await;

        enroll_test_node(
            pool,
            ws,
            RedeemEnrollmentParams {
                node_id: "mac-studio".into(),
                name: "Mac Studio".into(),
                hostname: "studio.local".into(),
                os: "macos".into(),
                arch: "aarch64".into(),
                backends: vec!["microvm".into(), "local".into()],
                capabilities: vec!["apple_hv".into(), "inference:mlx".into()],
                slot_limit: 2,
                power_state: "ac".into(),
                ac_only: false,
                tailscale_addrs: vec!["100.64.0.12".into()],
                disk_stats: json!({"available_bytes": 800_000_000_000_u64}),
                sandbox_kind: "unknown".into(),
                resource_stats: serde_json::json!({}),
                version: "0.1.0".into(),
            },
        )
        .await;

        let run_id: Uuid = sqlx::query_scalar(
            "INSERT INTO runs (workspace_id, agent_id, mode, state, resolved_spec, harness, model, purpose, checkpoint_branch) \
             VALUES ($1, $2, 'managed', 'running', '{}'::jsonb, 'codex', 'test', 'chat', 'vesper/checkpoints/run-1') \
             RETURNING id",
        )
        .bind(ws)
        .bind(agent)
        .fetch_one(pool)
        .await
        .unwrap();

        // Turn 1 requires vm:mac + microvm: Linux (8 slots) must be skipped; mac-laptop (4 free slots)
        // beats mac-studio (2 free slots) on slot headroom.
        let turn_1: Uuid = sqlx::query_scalar(
            "INSERT INTO run_turns (run_id, seq, trigger, input_message, status) \
             VALUES ($1, 1, 'comment', 'build mac app', 'pending') RETURNING id",
        )
        .bind(run_id)
        .fetch_one(pool)
        .await
        .unwrap();

        let mac_reqs = NodeScheduleRequirements::new()
            .with_backend("microvm")
            .with_capability("vm:mac");

        let claimed_1 = claim_turn_for_eligible_node(pool, &mac_reqs, None, None)
            .await
            .unwrap()
            .unwrap();
        accept(pool, &claimed_1).await;
        assert_eq!(claimed_1.turn.id, turn_1);
        assert_eq!(claimed_1.decision.node.id, "mac-laptop");
        assert_eq!(claimed_1.decision.node.active_slots, 1);
        assert!(!claimed_1.decision.warm_affinity);
        assert!(!claimed_1.decision.hydrate_from_checkpoint);
        assert_eq!(claimed_1.decision.failover_from_node_id, None);

        // Finish turn 1 and cordon mac-laptop: Turn 2 must stay sticky on cordoned mac-laptop.
        sqlx::query("UPDATE run_turns SET status = 'done', ended_at = now() WHERE id = $1")
            .bind(turn_1)
            .execute(pool)
            .await
            .unwrap();
        release_node_turn_slot(pool, "mac-laptop").await.unwrap();
        set_node_admin_state(pool, ws, "mac-laptop", "cordoned")
            .await
            .unwrap();

        let turn_2: Uuid = sqlx::query_scalar(
            "INSERT INTO run_turns (run_id, seq, trigger, input_message, status) \
             VALUES ($1, 2, 'comment', 'warm follow-up', 'pending') RETURNING id",
        )
        .bind(run_id)
        .fetch_one(pool)
        .await
        .unwrap();

        let claimed_2 = claim_turn_for_eligible_node(pool, &mac_reqs, None, None)
            .await
            .unwrap()
            .unwrap();
        accept(pool, &claimed_2).await;
        assert_eq!(claimed_2.turn.id, turn_2);
        assert_eq!(claimed_2.decision.node.id, "mac-laptop");
        assert!(claimed_2.decision.warm_affinity);
        assert!(!claimed_2.decision.hydrate_from_checkpoint);

        sqlx::query("UPDATE run_turns SET status = 'done', ended_at = now() WHERE id = $1")
            .bind(turn_2)
            .execute(pool)
            .await
            .unwrap();

        // Unplug mac-laptop (ac_only = true, power_state = "battery") and restore state = active:
        // Turn 3 must cold-failover to mac-studio with hydrate_from_checkpoint == true!
        set_node_admin_state(pool, ws, "mac-laptop", "active")
            .await
            .unwrap();
        record_node_heartbeat(
            pool,
            "mac-laptop",
            &NodeHeartbeatUpdate {
                active_slots: 0,
                power_state: Some("battery".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();

        let turn_3: Uuid = sqlx::query_scalar(
            "INSERT INTO run_turns (run_id, seq, trigger, input_message, status) \
             VALUES ($1, 3, 'comment', 'continue on ac peer', 'pending') RETURNING id",
        )
        .bind(run_id)
        .fetch_one(pool)
        .await
        .unwrap();

        let claimed_3 = claim_turn_for_eligible_node(pool, &mac_reqs, None, None)
            .await
            .unwrap()
            .unwrap();
        accept(pool, &claimed_3).await;
        assert_eq!(claimed_3.turn.id, turn_3);
        assert_eq!(claimed_3.decision.node.id, "mac-studio");
        assert!(!claimed_3.decision.warm_affinity);
        assert!(claimed_3.decision.hydrate_from_checkpoint);
        assert_eq!(
            claimed_3.decision.failover_from_node_id.as_deref(),
            Some("mac-laptop")
        );

        let stored_assigned: Option<String> =
            sqlx::query_scalar("SELECT assigned_node_id FROM runs WHERE id = $1")
                .bind(run_id)
                .fetch_one(pool)
                .await
                .unwrap();
        assert_eq!(stored_assigned.as_deref(), Some("mac-studio"));

        sqlx::query("UPDATE run_turns SET status = 'done', ended_at = now() WHERE id = $1")
            .bind(turn_3)
            .execute(pool)
            .await
            .unwrap();
        release_node_turn_slot(pool, "mac-studio").await.unwrap();

        // Put mac-laptop back on AC, then drain mac-studio: Turn 4 must fail over back to mac-laptop!
        record_node_heartbeat(
            pool,
            "mac-laptop",
            &NodeHeartbeatUpdate {
                active_slots: 0,
                power_state: Some("ac".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        set_node_admin_state(pool, ws, "mac-studio", "draining")
            .await
            .unwrap();

        let decision_4 = select_runner_node_for_turn(pool, run_id, &mac_reqs)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(decision_4.node.id, "mac-laptop");
        assert!(decision_4.hydrate_from_checkpoint);
        assert_eq!(
            decision_4.failover_from_node_id.as_deref(),
            Some("mac-studio")
        );

        // Revoking mac-laptop leaves no eligible vm:mac nodes when mac-studio is draining.
        revoke_runner_node(pool, ws, "mac-laptop").await.unwrap();
        assert!(
            select_runner_node_for_turn(pool, run_id, &mac_reqs)
                .await
                .unwrap()
                .is_none()
        );

        db.close().await;
    }

    // A finished turn's leftover execution lease must not stall the run's
    // follow-up message: only a running turn blocks the next claim.
    #[tokio::test]
    async fn db_follow_up_turn_claims_right_after_finish_turn() {
        let db = match testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("{e}"),
        };
        let pool = &db.pool;
        vesper_db::seed::run(pool, &vesper_db::seed::Options::default(), |p| {
            Ok::<_, std::convert::Infallible>(p.to_string())
        })
        .await
        .unwrap();
        let ws = vesper_db::identity::get_local_user(pool)
            .await
            .unwrap()
            .unwrap()
            .workspace_id;
        let agent: Uuid = sqlx::query_scalar(
            "INSERT INTO agents (workspace_id, name, handle) \
             VALUES ($1, 'Follow-up Agent', 'follow-up-agent') RETURNING id",
        )
        .bind(ws)
        .fetch_one(pool)
        .await
        .unwrap();
        enroll_test_node(
            pool,
            ws,
            RedeemEnrollmentParams {
                node_id: "loopback".into(),
                name: "Loopback".into(),
                hostname: "loopback.local".into(),
                os: "linux".into(),
                arch: "x86_64".into(),
                backends: vec!["microvm".into()],
                capabilities: vec![],
                slot_limit: 4,
                power_state: "ac".into(),
                ac_only: false,
                tailscale_addrs: vec![],
                disk_stats: json!({"available_bytes": 500_000_000_000_u64}),
                sandbox_kind: "unknown".into(),
                resource_stats: serde_json::json!({}),
                version: "0.1.0".into(),
            },
        )
        .await;
        let run_id: Uuid = sqlx::query_scalar(
            "INSERT INTO runs (workspace_id, agent_id, mode, state, resolved_spec, harness, model, purpose) \
             VALUES ($1, $2, 'managed', 'running', '{}'::jsonb, 'codex', 'test', 'chat') RETURNING id",
        )
        .bind(ws)
        .bind(agent)
        .fetch_one(pool)
        .await
        .unwrap();
        let insert_turn = |seq: i32| {
            sqlx::query_scalar::<_, Uuid>(
                "INSERT INTO run_turns (run_id, seq, trigger, input_message, status) \
                 VALUES ($1, $2, 'comment', 'hi', 'pending') RETURNING id",
            )
            .bind(run_id)
            .bind(seq)
            .fetch_one(pool)
        };
        let reqs = NodeScheduleRequirements::new().with_backend("microvm");

        let turn_1 = insert_turn(1).await.unwrap();
        let lease = Utc::now() + chrono::Duration::seconds(90);
        let claimed_1 =
            claim_turn_for_eligible_node(pool, &reqs, Some(Uuid::now_v7()), Some(lease))
                .await
                .unwrap()
                .unwrap();
        assert_eq!(claimed_1.turn.id, turn_1);
        release_node_turn_slot(pool, "loopback").await.unwrap();

        crate::store::runner::finish_turn(pool, turn_1, Some(0), None, &json!({}))
            .await
            .unwrap();
        let expires: Option<DateTime<Utc>> =
            sqlx::query_scalar("SELECT execution_expires_at FROM run_turns WHERE id = $1")
                .bind(turn_1)
                .fetch_one(pool)
                .await
                .unwrap();
        assert!(
            expires.is_some_and(|at| at > Utc::now()),
            "turn 1 still holds its lease (stranded-run detection relies on it)"
        );

        let turn_2 = insert_turn(2).await.unwrap();
        let claimed_2 =
            claim_turn_for_eligible_node(pool, &reqs, Some(Uuid::now_v7()), Some(lease))
                .await
                .unwrap()
                .expect("the follow-up turn claims without waiting for turn 1's lease");
        assert_eq!(claimed_2.turn.id, turn_2);

        crate::store::runner::finish_turn(pool, turn_2, Some(0), None, &json!({}))
            .await
            .unwrap();
        release_node_turn_slot(pool, "loopback").await.unwrap();
        let turn_3 = insert_turn(3).await.unwrap();
        let claimed_3 = claim_turn_for_eligible_node(pool, &reqs, None, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(claimed_3.turn.id, turn_3);

        // A running turn still blocks the next one.
        let turn_4 = insert_turn(4).await.unwrap();
        assert!(
            claim_turn_for_eligible_node(pool, &reqs, None, None)
                .await
                .unwrap()
                .is_none(),
            "turn {turn_4} must wait for running turn {turn_3}"
        );

        db.close().await;
    }

    // Unschedulable (excluded or pinned) low-seq turns must not fill the
    // candidate page and starve the eligible turn behind them.
    #[tokio::test]
    async fn db_excluded_runs_and_pinned_chats_do_not_starve_later_turns() {
        let db = match testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("{e}"),
        };
        let pool = &db.pool;
        vesper_db::seed::run(pool, &vesper_db::seed::Options::default(), |p| {
            Ok::<_, std::convert::Infallible>(p.to_string())
        })
        .await
        .unwrap();
        let ws = vesper_db::identity::get_local_user(pool)
            .await
            .unwrap()
            .unwrap()
            .workspace_id;
        let agent: Uuid = sqlx::query_scalar(
            "INSERT INTO agents (workspace_id, name, handle) \
             VALUES ($1, 'Starve Agent', 'starve-agent') RETURNING id",
        )
        .bind(ws)
        .fetch_one(pool)
        .await
        .unwrap();
        enroll_test_node(
            pool,
            ws,
            RedeemEnrollmentParams {
                node_id: "starve-node".into(),
                name: "Starve".into(),
                hostname: "starve.local".into(),
                os: "linux".into(),
                arch: "x86_64".into(),
                backends: vec!["microvm".into()],
                capabilities: vec![],
                slot_limit: 4,
                power_state: "ac".into(),
                ac_only: false,
                tailscale_addrs: vec![],
                disk_stats: json!({"available_bytes": 500_000_000_000_u64}),
                sandbox_kind: "unknown".into(),
                resource_stats: serde_json::json!({}),
                version: "0.1.0".into(),
            },
        )
        .await;
        let mut excluded = Vec::new();
        for _ in 0..40 {
            let run_id: Uuid = sqlx::query_scalar(
                "INSERT INTO runs (workspace_id, agent_id, mode, state, resolved_spec, harness, model, purpose) \
                 VALUES ($1, $2, 'managed', 'running', '{}'::jsonb, 'codex', 'test', 'chat') RETURNING id",
            )
            .bind(ws)
            .bind(agent)
            .fetch_one(pool)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO run_turns (run_id, seq, trigger, input_message, status) \
                 VALUES ($1, 1, 'comment', 'hi', 'pending')",
            )
            .bind(run_id)
            .execute(pool)
            .await
            .unwrap();
            excluded.push(run_id);
        }
        let good_run: Uuid = sqlx::query_scalar(
            "INSERT INTO runs (workspace_id, agent_id, mode, state, resolved_spec, harness, model, purpose) \
             VALUES ($1, $2, 'managed', 'running', '{}'::jsonb, 'codex', 'test', 'chat') RETURNING id",
        )
        .bind(ws)
        .bind(agent)
        .fetch_one(pool)
        .await
        .unwrap();
        // Higher seq than every excluded turn, so it is past the first page.
        let good_turn: Uuid = sqlx::query_scalar(
            "INSERT INTO run_turns (run_id, seq, trigger, input_message, status) \
             VALUES ($1, 9, 'comment', 'hi', 'pending') RETURNING id",
        )
        .bind(good_run)
        .fetch_one(pool)
        .await
        .unwrap();

        let reqs = NodeScheduleRequirements::new()
            .with_backend("microvm")
            .with_excluded_run_ids(excluded.iter().copied());
        let claimed = claim_turn_for_eligible_node(pool, &reqs, None, None)
            .await
            .unwrap()
            .expect("the eligible turn behind 40 excluded ones is claimed");
        assert_eq!(claimed.turn.id, good_turn);
        release_node_turn_slot(pool, "starve-node").await.unwrap();

        // Chats pinned to a node are excluded in SQL too.
        sqlx::query(
            "UPDATE run_turns SET status = 'pending', process_started_at = NULL WHERE id = $1",
        )
        .bind(good_turn)
        .execute(pool)
        .await
        .unwrap();
        let chat_id: Uuid = sqlx::query_scalar(
            "INSERT INTO chat_sessions (workspace_id, created_by, agent_id, harness, model, current_run_id, title) \
             VALUES ($1, $2, $3, 'claude-code', 'sonnet', $4, 'pinned') RETURNING id",
        )
        .bind(ws)
        .bind(vesper_db::identity::get_local_user(pool).await.unwrap().unwrap().id)
        .bind(agent)
        .bind(good_run)
        .fetch_one(pool)
        .await
        .unwrap();
        let reqs = NodeScheduleRequirements::new()
            .with_backend("microvm")
            .with_excluded_run_ids(excluded.iter().copied())
            .with_excluded_chat_ids([chat_id]);
        assert!(
            claim_turn_for_eligible_node(pool, &reqs, None, None)
                .await
                .unwrap()
                .is_none(),
            "a pinned chat's turn is never claimed by the mesh"
        );

        db.close().await;
    }

    #[test]
    fn allowed_node_ids_filters_disconnected_nodes_and_triggers_cold_failover() {
        let now = Utc::now();
        let node_a = sample_node("node-a", now);
        let node_b = sample_node("node-b", now);
        let nodes = vec![node_a, node_b];

        // 1. Initial placement only considers nodes in `allowed_node_ids`.
        let only_b = NodeScheduleRequirements::new().with_allowed_node_ids(["node-b"]);
        let initial = evaluate_schedule_decision(&nodes, None, &only_b, now).unwrap();
        assert_eq!(initial.node.id, "node-b");
        assert!(!initial.warm_affinity);
        assert!(!initial.hydrate_from_checkpoint);

        // 2. Warm sticky affinity succeeds when `node-a` is in `allowed_node_ids`.
        let both_allowed =
            NodeScheduleRequirements::new().with_allowed_node_ids(["node-a", "node-b"]);
        let warm = evaluate_schedule_decision(&nodes, Some("node-a"), &both_allowed, now).unwrap();
        assert_eq!(warm.node.id, "node-a");
        assert!(warm.warm_affinity);
        assert!(!warm.hydrate_from_checkpoint);

        // 3. When `node-a` drops its WebSocket (excluded from `allowed_node_ids` even though its
        // DB heartbeat is still fresh), `evaluate_schedule_decision` fails over to `node-b` with
        // `hydrate_from_checkpoint: true`.
        let failover = evaluate_schedule_decision(&nodes, Some("node-a"), &only_b, now).unwrap();
        assert_eq!(failover.node.id, "node-b");
        assert!(!failover.warm_affinity);
        assert!(failover.hydrate_from_checkpoint);
        assert_eq!(failover.failover_from_node_id.as_deref(), Some("node-a"));

        // 4. Empty `allowed_node_ids` yields `None`.
        let none_allowed =
            NodeScheduleRequirements::new().with_allowed_node_ids(Vec::<String>::new());
        assert!(evaluate_schedule_decision(&nodes, Some("node-a"), &none_allowed, now).is_none());
    }

    #[test]
    fn merged_with_resolved_spec_extracts_top_level_and_harness_option_capabilities() {
        let spec = serde_json::json!({
            "inference_capability": "inference:ollama:qwen2.5-coder:32b",
            "harness_options": {
                "required_capability": "vm:mac"
            }
        });
        let reqs = NodeScheduleRequirements::new().merged_with_resolved_spec(&spec);
        assert_eq!(
            reqs.required_capabilities,
            vec![
                "inference:ollama:qwen2.5-coder:32b".to_string(),
                "vm:mac".to_string(),
            ]
        );
    }

    fn host_node(id: &str, now: DateTime<Utc>) -> RunnerNode {
        let mut n = sample_node(id, now);
        n.os = "macos".into();
        n.backends = vec!["host".into()];
        n
    }

    #[test]
    fn isolation_separates_host_and_microvm_nodes() {
        let now = Utc::now();
        let nodes = vec![
            sample_node("vm-1", now),
            host_node("mbp", now),
            host_node("mini", now),
        ];
        let base = NodeScheduleRequirements::new();

        // A missing isolation option means microVM: never a host node.
        let microvm = base.merged_with_resolved_spec(&json!({}));
        assert_eq!(microvm.required_isolation.as_deref(), Some("microvm"));
        let d = evaluate_schedule_decision(&nodes, None, &microvm, now).unwrap();
        assert_eq!(d.node.id, "vm-1");
        assert!(!node_satisfies_requirements(&nodes[1], &microvm));
        // Explicit requirements without a spec are microVM too.
        assert!(!node_satisfies_requirements(&nodes[1], &base));

        // A host run only goes to host-class nodes.
        let host =
            base.merged_with_resolved_spec(&json!({"harness_options": {"isolation": "host"}}));
        let d = evaluate_schedule_decision(&nodes, None, &host, now).unwrap();
        assert_ne!(d.node.id, "vm-1");
        assert!(!node_satisfies_requirements(&nodes[0], &host));

        // A pinned host run only goes to its machine.
        let pinned = base.merged_with_resolved_spec(
            &json!({"harness_options": {"isolation": "host", "host_node_id": "mini"}}),
        );
        assert_eq!(pinned.pinned_node_id.as_deref(), Some("mini"));
        let d = evaluate_schedule_decision(&nodes, None, &pinned, now).unwrap();
        assert_eq!(d.node.id, "mini");
        // Warm affinity to another host machine doesn't override the pin.
        let d = evaluate_schedule_decision(&nodes, Some("mbp"), &pinned, now).unwrap();
        assert_eq!(d.node.id, "mini");
        assert!(!d.warm_affinity);
        // The pin is ignored on a microVM run.
        let vm_pin =
            base.merged_with_resolved_spec(&json!({"harness_options": {"host_node_id": "mini"}}));
        assert_eq!(vm_pin.pinned_node_id, None);

        // Warm affinity on a host node never keeps a microVM run there.
        let d = evaluate_schedule_decision(&nodes, Some("mbp"), &microvm, now).unwrap();
        assert_eq!(d.node.id, "vm-1");
        assert!(d.hydrate_from_checkpoint);

        // No host node online: a host run waits.
        let only_vm = vec![sample_node("vm-1", now)];
        assert!(evaluate_schedule_decision(&only_vm, None, &host, now).is_none());

        // A contained run goes to host-class nodes too (never a microVM
        // node), keeps its own isolation value and is pinned like host.
        let contained = base.merged_with_resolved_spec(
            &json!({"harness_options": {"isolation": "contained", "host_node_id": "mbp"}}),
        );
        assert_eq!(contained.required_isolation.as_deref(), Some("contained"));
        assert_eq!(contained.pinned_node_id.as_deref(), Some("mbp"));
        assert!(!node_satisfies_requirements(&nodes[0], &contained));
        assert!(node_satisfies_requirements(&nodes[1], &contained));
        let d = evaluate_schedule_decision(&nodes, None, &contained, now).unwrap();
        assert_eq!(d.node.id, "mbp");
        let unpinned =
            base.merged_with_resolved_spec(&json!({"harness_options": {"isolation": "contained"}}));
        let d = evaluate_schedule_decision(&nodes, None, &unpinned, now).unwrap();
        assert_ne!(d.node.id, "vm-1");
        assert!(evaluate_schedule_decision(&only_vm, None, &unpinned, now).is_none());
    }

    #[tokio::test]
    async fn db_host_runs_only_claimed_by_host_nodes() {
        let db = match testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("{e}"),
        };
        let pool = &db.pool;
        vesper_db::seed::run(pool, &vesper_db::seed::Options::default(), |p| {
            Ok::<_, std::convert::Infallible>(p.to_string())
        })
        .await
        .unwrap();
        let ws = vesper_db::identity::get_local_user(pool)
            .await
            .unwrap()
            .unwrap()
            .workspace_id;
        let agent: Uuid = sqlx::query_scalar(
            "INSERT INTO agents (workspace_id, name, handle) \
             VALUES ($1, 'Iso Agent', 'iso-agent') RETURNING id",
        )
        .bind(ws)
        .fetch_one(pool)
        .await
        .unwrap();
        let enroll = |id: &'static str, backends: Vec<String>| RedeemEnrollmentParams {
            node_id: id.into(),
            name: id.into(),
            hostname: format!("{id}.local"),
            os: "macos".into(),
            arch: "aarch64".into(),
            backends,
            capabilities: vec![],
            slot_limit: 4,
            power_state: "ac".into(),
            ac_only: false,
            tailscale_addrs: vec![],
            disk_stats: json!({"available_bytes": 500_000_000_000_u64}),
            sandbox_kind: "unknown".into(),
            resource_stats: serde_json::json!({}),
            version: "0.1.0".into(),
        };
        enroll_test_node(pool, ws, enroll("vm-node", vec!["microvm".into()])).await;
        let new_run = |spec: Value| {
            sqlx::query_scalar::<_, Uuid>(
                "INSERT INTO runs (workspace_id, agent_id, mode, state, resolved_spec, harness, model, purpose) \
                 VALUES ($1, $2, 'managed', 'running', $3, 'codex', 'test', 'chat') RETURNING id",
            )
            .bind(ws)
            .bind(agent)
            .bind(spec)
            .fetch_one(pool)
        };
        let insert_turn = |run_id: Uuid| {
            sqlx::query_scalar::<_, Uuid>(
                "INSERT INTO run_turns (run_id, seq, trigger, input_message, status) \
                 VALUES ($1, 1, 'comment', 'hi', 'pending') RETURNING id",
            )
            .bind(run_id)
            .fetch_one(pool)
        };
        let host_run =
            new_run(json!({"harness_options": {"isolation": "host", "host_node_id": "mini"}}))
                .await
                .unwrap();
        let host_turn = insert_turn(host_run).await.unwrap();
        let reqs = NodeScheduleRequirements::new();

        // Only a microVM node: the host turn stays pending, for both the
        // node scheduler and the legacy claim.
        assert!(
            claim_turn_for_eligible_node(pool, &reqs, None, None)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            crate::store::runner::claim_pending_turn(pool, None, None, None)
                .await
                .unwrap()
                .is_none(),
            "the legacy runner never claims a host turn"
        );

        // A host node that isn't the pinned one doesn't take it either.
        enroll_test_node(pool, ws, enroll("mbp", vec!["host".into()])).await;
        assert!(
            claim_turn_for_eligible_node(pool, &reqs, None, None)
                .await
                .unwrap()
                .is_none()
        );

        // A microVM run (no isolation option) is never claimed by a host node.
        let vm_run = new_run(json!({})).await.unwrap();
        let vm_turn = insert_turn(vm_run).await.unwrap();
        let only_host = NodeScheduleRequirements::new().with_allowed_node_ids(["mbp"]);
        assert!(
            claim_turn_for_eligible_node(pool, &only_host, None, None)
                .await
                .unwrap()
                .is_none()
        );
        let claimed = claim_turn_for_eligible_node(pool, &reqs, None, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(claimed.turn.id, vm_turn);
        assert_eq!(claimed.decision.node.id, "vm-node");

        // The pinned machine enrolls: it takes the host turn.
        enroll_test_node(pool, ws, enroll("mini", vec!["host".into()])).await;
        let claimed = claim_turn_for_eligible_node(pool, &reqs, None, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(claimed.turn.id, host_turn);
        assert_eq!(claimed.decision.node.id, "mini");

        db.close().await;
    }

    /// A seeded workspace with an agent and one-slot `nodes`; returns the
    /// workspace and agent ids.
    async fn one_slot_nodes(pool: &PgPool, nodes: &[&str]) -> (Uuid, Uuid) {
        vesper_db::seed::run(pool, &vesper_db::seed::Options::default(), |p| {
            Ok::<_, std::convert::Infallible>(p.to_string())
        })
        .await
        .unwrap();
        let ws = vesper_db::identity::get_local_user(pool)
            .await
            .unwrap()
            .unwrap()
            .workspace_id;
        let agent: Uuid = sqlx::query_scalar(
            "INSERT INTO agents (workspace_id, name, handle) \
             VALUES ($1, 'Queue Agent', 'queue-agent') RETURNING id",
        )
        .bind(ws)
        .fetch_one(pool)
        .await
        .unwrap();
        for id in nodes {
            enroll_test_node(
                pool,
                ws,
                RedeemEnrollmentParams {
                    node_id: (*id).into(),
                    name: (*id).into(),
                    hostname: format!("{id}.local"),
                    os: "linux".into(),
                    arch: "aarch64".into(),
                    backends: vec!["microvm".into()],
                    capabilities: vec![],
                    slot_limit: 1,
                    power_state: "ac".into(),
                    ac_only: false,
                    tailscale_addrs: vec![],
                    disk_stats: json!({"available_bytes": 500_000_000_000_u64}),
                    sandbox_kind: "unknown".into(),
                    resource_stats: serde_json::json!({}),
                    version: "0.1.0".into(),
                },
            )
            .await;
        }
        (ws, agent)
    }

    /// A running chat run (on `owner`, if any) with one pending turn `seq`
    /// queued `age_secs` ago; returns the turn id.
    async fn queued_turn(
        pool: &PgPool,
        (ws, agent): (Uuid, Uuid),
        owner: Option<&str>,
        seq: i32,
        age_secs: i64,
    ) -> Uuid {
        let run: Uuid = sqlx::query_scalar(
            "INSERT INTO runs (workspace_id, agent_id, mode, state, resolved_spec, harness, model, purpose, assigned_node_id) \
             VALUES ($1, $2, 'managed', 'running', '{}'::jsonb, 'claude-code', 'test', 'chat', $3) RETURNING id",
        )
        .bind(ws)
        .bind(agent)
        .bind(owner)
        .fetch_one(pool)
        .await
        .unwrap();
        sqlx::query_scalar(
            "INSERT INTO run_turns (run_id, seq, trigger, input_message, status, started_at) \
             VALUES ($1, $2, 'comment', 'queued', 'pending', now() - make_interval(secs => $3)) \
             RETURNING id",
        )
        .bind(run)
        .bind(seq)
        .bind(age_secs as f64)
        .fetch_one(pool)
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn the_oldest_queued_turn_is_claimed_first_across_runs() {
        let db = match testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("{e}"),
        };
        let pool = &db.pool;
        let ids = one_slot_nodes(pool, &["node-a"]).await;
        // A long chat's tenth message has waited a minute; a brand-new run's
        // first turn arrived just now.
        let old_chat = queued_turn(pool, ids, None, 10, 60).await;
        let _new_run = queued_turn(pool, ids, None, 1, 0).await;

        let claimed =
            claim_turn_for_eligible_node(pool, &NodeScheduleRequirements::new(), None, None)
                .await
                .unwrap()
                .unwrap();
        assert_eq!(claimed.turn.id, old_chat);
        db.close().await;
    }

    #[tokio::test]
    async fn a_turn_waits_for_its_full_warm_owner_only_so_long() {
        let db = match testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("{e}"),
        };
        let pool = &db.pool;
        let ids = one_slot_nodes(pool, &["node-a", "node-b"]).await;
        // node-a holds the run and is busy with another one.
        sqlx::query("UPDATE runner_nodes SET active_slots = 1 WHERE id = 'node-a'")
            .execute(pool)
            .await
            .unwrap();
        let turn = queued_turn(pool, ids, Some("node-a"), 2, 10).await;
        let reqs = NodeScheduleRequirements::new();

        assert!(
            claim_turn_for_eligible_node(pool, &reqs, None, None)
                .await
                .unwrap()
                .is_none(),
            "a fresh turn waits for its warm owner"
        );

        sqlx::query(
            "UPDATE run_turns SET started_at = now() - make_interval(secs => $2) WHERE id = $1",
        )
        .bind(turn)
        .bind((WARM_OWNER_WAIT_SECS + 5) as f64)
        .execute(pool)
        .await
        .unwrap();
        let claimed = claim_turn_for_eligible_node(pool, &reqs, None, None)
            .await
            .unwrap()
            .expect("fails over after the wait");
        assert_eq!(claimed.turn.id, turn);
        assert_eq!(claimed.decision.node.id, "node-b");
        assert!(claimed.decision.hydrate_from_checkpoint);
        assert_eq!(
            claimed.decision.failover_from_node_id.as_deref(),
            Some("node-a")
        );
        db.close().await;
    }

    #[tokio::test]
    async fn failover_claim_the_new_node_never_accepts_keeps_the_previous_owner() {
        let db = match testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("{e}"),
        };
        let pool = &db.pool;
        vesper_db::seed::run(pool, &vesper_db::seed::Options::default(), |p| {
            Ok::<_, std::convert::Infallible>(p.to_string())
        })
        .await
        .unwrap();
        let ws = vesper_db::identity::get_local_user(pool)
            .await
            .unwrap()
            .unwrap()
            .workspace_id;
        let agent: Uuid = sqlx::query_scalar(
            "INSERT INTO agents (workspace_id, name, handle) \
             VALUES ($1, 'Failover Agent', 'failover-agent') RETURNING id",
        )
        .bind(ws)
        .fetch_one(pool)
        .await
        .unwrap();
        for id in ["node-a", "node-b"] {
            enroll_test_node(
                pool,
                ws,
                RedeemEnrollmentParams {
                    node_id: id.into(),
                    name: id.into(),
                    hostname: format!("{id}.local"),
                    os: "linux".into(),
                    arch: "aarch64".into(),
                    backends: vec!["microvm".into()],
                    capabilities: vec![],
                    slot_limit: 2,
                    power_state: "ac".into(),
                    ac_only: false,
                    tailscale_addrs: vec![],
                    disk_stats: json!({"available_bytes": 500_000_000_000_u64}),
                    sandbox_kind: "unknown".into(),
                    resource_stats: serde_json::json!({}),
                    version: "0.1.0".into(),
                },
            )
            .await;
        }
        // Turn 1 ran on node-a; node-a then drops off the link.
        let run: Uuid = sqlx::query_scalar(
            "INSERT INTO runs (workspace_id, agent_id, mode, state, resolved_spec, harness, model, purpose, assigned_node_id) \
             VALUES ($1, $2, 'managed', 'running', '{}'::jsonb, 'claude-code', 'test', 'chat', 'node-a') RETURNING id",
        )
        .bind(ws)
        .bind(agent)
        .fetch_one(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO run_turns (run_id, seq, trigger, input_message, status) \
             VALUES ($1, 2, 'comment', 'after node-a left', 'pending')",
        )
        .bind(run)
        .execute(pool)
        .await
        .unwrap();
        let only_b = NodeScheduleRequirements::new().with_allowed_node_ids(["node-b"]);

        let first = claim_turn_for_eligible_node(pool, &only_b, None, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(first.decision.node.id, "node-b");
        assert_eq!(
            first.decision.failover_from_node_id.as_deref(),
            Some("node-a")
        );
        // node-b never accepts (the lease expires, or it disconnects first):
        // the turn goes back to pending with its slot released.
        requeue_claimed_turn(pool, first.turn.id).await.unwrap();
        release_node_turn_slot(pool, "node-b").await.unwrap();
        let owner: Option<String> =
            sqlx::query_scalar("SELECT assigned_node_id FROM runs WHERE id = $1")
                .bind(run)
                .fetch_one(pool)
                .await
                .unwrap();
        assert_eq!(
            owner.as_deref(),
            Some("node-a"),
            "an unaccepted claim moved the run"
        );

        let retry = claim_turn_for_eligible_node(pool, &only_b, None, None)
            .await
            .unwrap()
            .unwrap();
        assert!(!retry.decision.warm_affinity, "node-b never held the run");
        assert!(retry.decision.hydrate_from_checkpoint);
        assert_eq!(
            retry.decision.failover_from_node_id.as_deref(),
            Some("node-a")
        );

        accept(pool, &retry).await;
        let owner: Option<String> =
            sqlx::query_scalar("SELECT assigned_node_id FROM runs WHERE id = $1")
                .bind(run)
                .fetch_one(pool)
                .await
                .unwrap();
        assert_eq!(owner.as_deref(), Some("node-b"));
        db.close().await;
    }

    #[tokio::test]
    async fn pre_dispatch_promotion_preserves_assigned_node_for_cold_failover_and_peer_spillover() {
        let Some(db) = testdb::new().await.ok() else {
            return;
        };
        let pool = &db.pool;
        vesper_db::seed::run(pool, &vesper_db::seed::Options::default(), |p| {
            Ok::<_, std::convert::Infallible>(p.to_string())
        })
        .await
        .unwrap();
        let ws = vesper_db::identity::get_local_user(pool)
            .await
            .unwrap()
            .unwrap()
            .workspace_id;
        let agent: Uuid = sqlx::query_scalar(
            "INSERT INTO agents (workspace_id, name, handle) \
             VALUES ($1, 'Promo Agent', 'promo-agent') RETURNING id",
        )
        .bind(ws)
        .fetch_one(pool)
        .await
        .unwrap();

        let enroll_1slot = |id: &'static str| RedeemEnrollmentParams {
            node_id: id.into(),
            name: id.into(),
            hostname: format!("{id}.local"),
            os: "linux".into(),
            arch: "aarch64".into(),
            backends: vec!["microvm".into()],
            capabilities: vec![],
            slot_limit: 1,
            power_state: "ac".into(),
            ac_only: false,
            tailscale_addrs: vec![],
            disk_stats: json!({"available_bytes": 500_000_000_000_u64}),
            sandbox_kind: "unknown".into(),
            resource_stats: serde_json::json!({}),
            version: "0.1.0".into(),
        };
        enroll_test_node(pool, ws, enroll_1slot("node-a")).await;
        enroll_test_node(pool, ws, enroll_1slot("node-b")).await;

        // 1. Two concurrent brand-new queued runs promoted before claiming must
        //    not both pre-bind to `node-a`; `node-b` must immediately claim the
        //    second run once `node-a`'s single slot is taken.
        let new_queued_run = |assigned: Option<&'static str>| {
            sqlx::query_scalar::<_, Uuid>(
                "INSERT INTO runs (workspace_id, agent_id, mode, state, resolved_spec, harness, model, purpose, assigned_node_id) \
                 VALUES ($1, $2, 'managed', 'queued', '{}'::jsonb, 'claude-code', 'test', 'chat', $3) RETURNING id",
            )
            .bind(ws)
            .bind(agent)
            .bind(assigned)
            .fetch_one(pool)
        };
        let r1 = new_queued_run(None).await.unwrap();
        let r2 = new_queued_run(None).await.unwrap();
        for (rid, seq) in [(r1, 1_i32), (r2, 1_i32)] {
            sqlx::query(
                "INSERT INTO run_turns (run_id, seq, trigger, input_message, status) \
                 VALUES ($1, $2, 'comment', 'hello', 'pending')",
            )
            .bind(rid)
            .bind(seq)
            .execute(pool)
            .await
            .unwrap();
        }

        let both_live = NodeScheduleRequirements::new().with_allowed_node_ids(["node-a", "node-b"]);
        assert!(
            peek_runner_node_for_turn(pool, r1, &both_live)
                .await
                .unwrap()
                .is_some()
        );
        assert!(
            peek_runner_node_for_turn(pool, r2, &both_live)
                .await
                .unwrap()
                .is_some()
        );
        assert!(promote_queued_run_for_dispatch(pool, r1).await.unwrap());
        assert!(promote_queued_run_for_dispatch(pool, r2).await.unwrap());

        let c1 = claim_turn_for_eligible_node(pool, &both_live, None, None)
            .await
            .unwrap()
            .unwrap();
        let c2 = claim_turn_for_eligible_node(pool, &both_live, None, None)
            .await
            .unwrap()
            .unwrap();
        assert_ne!(
            c1.decision.node.id, c2.decision.node.id,
            "second concurrent new run must spill to idle peer instead of blocking on node-a"
        );

        for c in [&c1, &c2] {
            accept(pool, c).await;
            sqlx::query("UPDATE run_turns SET status = 'done', ended_at = now() WHERE id = $1")
                .bind(c.turn.id)
                .execute(pool)
                .await
                .unwrap();
            release_node_turn_slot(pool, &c.decision.node.id)
                .await
                .unwrap();
        }

        // 2. Follow-up turn on `r1` (bound to `c1.decision.node.id`) returns
        //    `runs.state` to `'queued'` while its owner disconnects. Pre-dispatch
        //    promotion must keep `assigned_node_id` intact so
        //    `claim_turn_for_eligible_node` reports `failover_from_node_id` and
        //    `hydrate_from_checkpoint = true`.
        let prev_owner = c1.decision.node.id.clone();
        let surviving_peer = c2.decision.node.id.clone();
        sqlx::query("UPDATE runs SET state = 'queued' WHERE id = $1")
            .bind(r1)
            .execute(pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO run_turns (run_id, seq, trigger, input_message, status) \
             VALUES ($1, 2, 'comment', 'after disconnect', 'pending')",
        )
        .bind(r1)
        .execute(pool)
        .await
        .unwrap();

        let only_peer =
            NodeScheduleRequirements::new().with_allowed_node_ids([surviving_peer.as_str()]);
        let peeked = peek_runner_node_for_turn(pool, r1, &only_peer)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(peeked.node.id, surviving_peer);
        assert_eq!(
            peeked.failover_from_node_id.as_deref(),
            Some(prev_owner.as_str())
        );
        assert!(promote_queued_run_for_dispatch(pool, r1).await.unwrap());

        let failover_claim = claim_turn_for_eligible_node(pool, &only_peer, None, None)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(failover_claim.decision.node.id, surviving_peer);
        assert!(!failover_claim.decision.warm_affinity);
        assert!(failover_claim.decision.hydrate_from_checkpoint);
        assert_eq!(
            failover_claim.decision.failover_from_node_id.as_deref(),
            Some(prev_owner.as_str())
        );

        db.close().await;
    }

    #[allow(clippy::too_many_arguments)]
    fn make_node(
        ws: Uuid,
        id: &str,
        os: &str,
        arch: &str,
        backends: &[&str],
        capabilities: &[&str],
        slot_limit: i32,
        active_slots: i32,
        power_state: &str,
        ac_only: bool,
        state: &str,
        last_heartbeat_at: DateTime<Utc>,
    ) -> RunnerNode {
        let mut n = sample_node(id, last_heartbeat_at);
        n.workspace_id = ws;
        n.os = os.into();
        n.arch = arch.into();
        n.backends = backends.iter().map(|s| (*s).into()).collect();
        n.capabilities = capabilities.iter().map(|s| (*s).into()).collect();
        n.slot_limit = slot_limit;
        n.active_slots = active_slots;
        n.power_state = power_state.into();
        n.ac_only = ac_only;
        n.state = state.into();
        n.last_heartbeat_at = Some(last_heartbeat_at);
        n
    }

    #[test]
    fn evaluate_schedule_outcome_explains_every_unplaced_reason() {
        let now = Utc::now();
        let ws = Uuid::now_v7();
        let reqs = NodeScheduleRequirements::new();
        assert_eq!(
            evaluate_schedule_outcome(&[], None, &reqs, now),
            ScheduleOutcome::Unplaced(UnplacedReason::NoNodes)
        );

        let mut revoked = make_node(
            ws,
            "n1",
            "macos",
            "aarch64",
            &["microvm"],
            &[],
            2,
            0,
            "ac",
            false,
            "active",
            now,
        );
        revoked.revoked_at = Some(now);
        assert_eq!(
            evaluate_schedule_outcome(&[revoked], None, &reqs, now),
            ScheduleOutcome::Unplaced(UnplacedReason::AllRevoked)
        );

        let host_only = make_node(
            ws,
            "h1",
            "macos",
            "aarch64",
            &["host"],
            &[],
            2,
            0,
            "ac",
            false,
            "active",
            now,
        );
        assert_eq!(
            evaluate_schedule_outcome(&[host_only], None, &reqs, now),
            ScheduleOutcome::Unplaced(UnplacedReason::IsolationMismatch)
        );

        let linux = make_node(
            ws,
            "l1",
            "linux",
            "x86_64",
            &["microvm"],
            &[],
            2,
            0,
            "ac",
            false,
            "active",
            now,
        );
        assert_eq!(
            evaluate_schedule_outcome(
                std::slice::from_ref(&linux),
                None,
                &NodeScheduleRequirements::new().with_os("macos"),
                now
            ),
            ScheduleOutcome::Unplaced(UnplacedReason::PlatformMismatch)
        );
        assert_eq!(
            evaluate_schedule_outcome(
                std::slice::from_ref(&linux),
                None,
                &NodeScheduleRequirements::new().with_capability("gpu:cuda"),
                now
            ),
            ScheduleOutcome::Unplaced(UnplacedReason::MissingCapability)
        );
        assert_eq!(
            evaluate_schedule_outcome(
                std::slice::from_ref(&linux),
                None,
                &NodeScheduleRequirements::new().with_allowed_node_ids(["other"]),
                now
            ),
            ScheduleOutcome::Unplaced(UnplacedReason::NotAllowed)
        );

        let stale = make_node(
            ws,
            "s1",
            "linux",
            "x86_64",
            &["microvm"],
            &[],
            2,
            0,
            "ac",
            false,
            "active",
            now - Duration::seconds(NODE_HEARTBEAT_STALE_SECS + 10),
        );
        assert_eq!(
            evaluate_schedule_outcome(&[stale], None, &reqs, now),
            ScheduleOutcome::Unplaced(UnplacedReason::AllOffline)
        );

        let draining = make_node(
            ws,
            "d1",
            "linux",
            "x86_64",
            &["microvm"],
            &[],
            2,
            0,
            "ac",
            false,
            "draining",
            now,
        );
        assert_eq!(
            evaluate_schedule_outcome(&[draining], None, &reqs, now),
            ScheduleOutcome::Unplaced(UnplacedReason::AllDrainingOrCordoned)
        );

        let battery = make_node(
            ws,
            "b1",
            "macos",
            "aarch64",
            &["microvm"],
            &[],
            2,
            0,
            "battery",
            true,
            "active",
            now,
        );
        assert_eq!(
            evaluate_schedule_outcome(&[battery], None, &reqs, now),
            ScheduleOutcome::Unplaced(UnplacedReason::AllBatteryPaused)
        );

        let full = make_node(
            ws,
            "f1",
            "linux",
            "x86_64",
            &["microvm"],
            &[],
            2,
            2,
            "ac",
            false,
            "active",
            now,
        );
        assert_eq!(
            evaluate_schedule_outcome(std::slice::from_ref(&full), None, &reqs, now),
            ScheduleOutcome::Unplaced(UnplacedReason::AllFull)
        );
        assert_eq!(
            evaluate_schedule_outcome(&[full], Some("f1"), &reqs, now),
            ScheduleOutcome::Unplaced(UnplacedReason::AllFull)
        );
    }

    #[test]
    fn runner_visibility_predicate_table() {
        let now = Utc::now();
        let stale = now - Duration::seconds(NODE_HEARTBEAT_STALE_SECS + 10);
        let ws = Uuid::now_v7();

        let vm_a = make_node(
            ws,
            "vm-a",
            "macos",
            "aarch64",
            &["microvm"],
            &[],
            2,
            0,
            "ac",
            false,
            "active",
            now,
        );
        let vm_b_on = make_node(
            ws,
            "vm-b",
            "linux",
            "x86_64",
            &["microvm"],
            &[],
            2,
            0,
            "ac",
            false,
            "active",
            now,
        );
        let vm_b_off = make_node(
            ws,
            "vm-b",
            "linux",
            "x86_64",
            &["microvm"],
            &[],
            2,
            0,
            "ac",
            false,
            "active",
            stale,
        );
        let vm_a_off = make_node(
            ws,
            "vm-a",
            "macos",
            "aarch64",
            &["microvm"],
            &[],
            2,
            0,
            "ac",
            false,
            "active",
            stale,
        );
        let host_a = make_node(
            ws,
            "host-a",
            "macos",
            "aarch64",
            &["host"],
            &[],
            2,
            0,
            "ac",
            false,
            "active",
            now,
        );
        let vm_reqs = NodeScheduleRequirements::new().with_isolation("microvm");
        let host_reqs = NodeScheduleRequirements::new().with_isolation("host");

        // 1. Single node: everything hidden.
        let v = evaluate_runner_visibility(
            std::slice::from_ref(&vm_a),
            &vm_reqs,
            Some("vm-a"),
            now,
            &[],
        );
        assert!(!v.placement_settings_visible);
        assert!(!v.show_runner_chip);
        assert!(v.alternatives.is_empty());
        assert!(!v.stranded);

        // 2. Mac app 2-class profile (1 microVM + 1 host): different classes => no choice.
        let mac_profile = vec![vm_a.clone(), host_a.clone()];
        let v_vm = evaluate_runner_visibility(&mac_profile, &vm_reqs, Some("vm-a"), now, &[]);
        let v_host = evaluate_runner_visibility(&mac_profile, &host_reqs, Some("host-a"), now, &[]);
        assert!(!v_vm.placement_settings_visible);
        assert!(!v_vm.show_runner_chip);
        assert!(v_vm.alternatives.is_empty());
        assert!(!v_host.placement_settings_visible);
        assert!(!v_host.show_runner_chip);
        assert!(v_host.alternatives.is_empty());

        // 3. Two microVM nodes both online: settings + chip visible, 1 alternative.
        let two_on = vec![vm_a.clone(), vm_b_on.clone()];
        let v = evaluate_runner_visibility(&two_on, &vm_reqs, Some("vm-a"), now, &[]);
        assert!(v.placement_settings_visible);
        assert!(v.show_runner_chip);
        assert_eq!(v.alternatives.len(), 1);
        assert_eq!(v.alternatives[0].id, "vm-b");
        assert!(!v.stranded);

        // 4. Peer sleeping: settings STAY visible (enrolled), chip hidden for chat on online node.
        let peer_sleep = vec![vm_a.clone(), vm_b_off.clone()];
        let v = evaluate_runner_visibility(&peer_sleep, &vm_reqs, Some("vm-a"), now, &[]);
        assert!(v.placement_settings_visible);
        assert!(!v.show_runner_chip);
        assert_eq!(v.alternatives.len(), 1);
        assert!(!v.alternatives[0].online);
        assert!(!v.stranded);

        // 5. Stranded case: assigned node offline while peer is online.
        let stranded = vec![vm_a_off.clone(), vm_b_on.clone()];
        let v = evaluate_runner_visibility(&stranded, &vm_reqs, Some("vm-a"), now, &[]);
        assert!(v.placement_settings_visible);
        assert!(v.show_runner_chip);
        assert!(v.stranded);
        assert_eq!(v.waiting_node_name.as_deref(), Some("vm-a"));
        assert_eq!(v.alternatives[0].id, "vm-b");

        // 6. Pinned vesper-tui --local node is excluded from both visibility and alternatives.
        let v = evaluate_runner_visibility(&two_on, &vm_reqs, Some("vm-a"), now, &["vm-b".into()]);
        assert!(!v.placement_settings_visible);
        assert!(!v.show_runner_chip);
        assert!(v.alternatives.is_empty());
    }

    #[test]
    fn repo_cache_key_normalizes_https_ssh_scp_and_local_paths() {
        assert_eq!(
            normalize_repo_cache_key("https://github.com/LiamPhMurphy/Vesper.git").as_deref(),
            Some("github.com/liamphmurphy/vesper")
        );
        assert_eq!(
            normalize_repo_cache_key("git@github.com:LiamPhMurphy/Vesper.git").as_deref(),
            Some("github.com/liamphmurphy/vesper")
        );
        assert_eq!(
            normalize_repo_cache_key("ssh://git@github.com/LiamPhMurphy/Vesper/").as_deref(),
            Some("github.com/liamphmurphy/vesper")
        );
        assert_eq!(
            normalize_repo_cache_key("https://x-access-token:tok@github.com/acme/app.git")
                .as_deref(),
            Some("github.com/acme/app")
        );
        assert_eq!(normalize_repo_cache_key("   "), None);
    }

    #[test]
    fn repo_cache_hit_breaks_equal_slot_ties_unless_disk_is_critically_full() {
        let now = Utc::now();
        let mut cold = sample_node("node-a-cold", now);
        cold.slot_limit = 4;
        cold.active_slots = 1;
        // Empty cold node has slightly more free bytes because it holds no build cache.
        cold.disk_stats = json!({
            "total_bytes": 500_000_000_000_u64,
            "available_bytes": 220_000_000_000_u64,
        });

        let mut warm = sample_node("node-b-warm", now);
        warm.slot_limit = 4;
        warm.active_slots = 1;
        warm.disk_stats = json!({
            "total_bytes": 500_000_000_000_u64,
            "available_bytes": 200_000_000_000_u64,
        });

        // Without cache hint, higher free disk (and lower node id) picks node-a-cold.
        let pick_no_hint = evaluate_schedule_decision(
            &[cold.clone(), warm.clone()],
            None,
            &NodeScheduleRequirements::new(),
            now,
        )
        .unwrap();
        assert_eq!(pick_no_hint.node.id, "node-a-cold");

        // With repo cache hint on node-b-warm, warm cache wins at equal free slots!
        let reqs = NodeScheduleRequirements::new().with_repo_cached_node_ids(["node-b-warm"]);
        let pick_warm =
            evaluate_schedule_decision(&[cold.clone(), warm.clone()], None, &reqs, now).unwrap();
        assert_eq!(pick_warm.node.id, "node-b-warm");
        assert_eq!(pick_warm.score.repo_cache_hit, 1);

        // Node-advertised cached_repos also triggers repo_cache_hit across URL schemes.
        let mut adv_warm = warm.clone();
        adv_warm.disk_stats = json!({
            "total_bytes": 500_000_000_000_u64,
            "available_bytes": 200_000_000_000_u64,
            "cached_repos": ["git@github.com:Acme/Monorepo.git"],
        });
        let key_reqs =
            NodeScheduleRequirements::new().with_repo_keys(["https://github.com/acme/monorepo"]);
        let pick_adv =
            evaluate_schedule_decision(&[cold.clone(), adv_warm], None, &key_reqs, now).unwrap();
        assert_eq!(pick_adv.node.id, "node-b-warm");
        assert_eq!(pick_adv.score.repo_cache_hit, 1);

        // Critically full disk (<5 GiB and <5% of total_bytes) suppresses repo_cache_hit
        // so work sheds to the healthy-disk peer.
        let mut nearly_full = warm;
        nearly_full.disk_stats = json!({
            "total_bytes": 500_000_000_000_u64,
            "available_bytes": 1_000_000_000_u64,
        });
        let pick_shed = evaluate_schedule_decision(&[cold, nearly_full], None, &reqs, now).unwrap();
        assert_eq!(pick_shed.node.id, "node-a-cold");
    }

    #[test]
    fn preferred_node_wins_initial_placement_only_while_it_is_eligible() {
        let now = Utc::now();
        let mut roomy = sample_node("node-a", now);
        roomy.slot_limit = 4;
        let mut parent = sample_node("node-b", now);
        parent.slot_limit = 2;
        parent.active_slots = 1;
        let reqs = NodeScheduleRequirements::new().with_preferred_node("node-b");
        let pick =
            evaluate_schedule_decision(&[roomy.clone(), parent.clone()], None, &reqs, now).unwrap();
        assert_eq!(pick.node.id, "node-b", "the preferred node beats headroom");
        // Full, it is no reason to wait: the run goes to a peer.
        parent.active_slots = 2;
        let pick =
            evaluate_schedule_decision(&[roomy.clone(), parent.clone()], None, &reqs, now).unwrap();
        assert_eq!(pick.node.id, "node-a");
        // A warm owner keeps its run whatever the preference says.
        parent.active_slots = 0;
        let mut other = sample_node("node-c", now);
        other.slot_limit = 4;
        let pick =
            evaluate_schedule_decision(&[other, parent], Some("node-c"), &reqs, now).unwrap();
        assert_eq!(pick.node.id, "node-c");
        assert!(pick.warm_affinity);
    }

    #[tokio::test]
    async fn db_aside_run_prefers_its_parents_node_and_falls_back_when_it_cannot_run() {
        let db = match testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("{e}"),
        };
        let pool = &db.pool;
        let (ws, agent) = one_slot_nodes(pool, &["node-a", "node-b", "node-c"]).await;
        let me = vesper_db::identity::get_local_user(pool)
            .await
            .unwrap()
            .unwrap();
        let run = |state: &'static str, node: Option<&'static str>| async move {
            sqlx::query_scalar::<_, Uuid>(
                "INSERT INTO runs (workspace_id, agent_id, mode, state, resolved_spec, harness, model, purpose, assigned_node_id) \
                 VALUES ($1, $2, 'managed', $3, '{}'::jsonb, 'claude-code', 'test', 'chat', $4) RETURNING id",
            )
            .bind(ws)
            .bind(agent)
            .bind(state)
            .bind(node)
            .fetch_one(pool)
            .await
            .unwrap()
        };
        let chat = |run_id: Uuid, parent: Option<Uuid>| async move {
            sqlx::query_scalar::<_, Uuid>(
                "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, current_run_id, state, parent_chat_id, hidden) \
                 VALUES ($1, 'Chat', $2, $3, 'claude-code', 'test', $4, 'running', $5, $5 IS NOT NULL) RETURNING id",
            )
            .bind(ws)
            .bind(me.id)
            .bind(agent)
            .bind(run_id)
            .bind(parent)
            .fetch_one(pool)
            .await
            .unwrap()
        };
        let pending = |run_id: Uuid| async move {
            sqlx::query(
                "INSERT INTO run_turns (run_id, seq, trigger, input_message, status) \
                 VALUES ($1, 1, 'comment', 'aside', 'pending')",
            )
            .bind(run_id)
            .execute(pool)
            .await
            .unwrap();
        };

        // The parent's reply runs on node-c (its turn isn't pending, so only
        // the aside's turn is claimable).
        let parent_run = run("running", Some("node-c")).await;
        let parent = chat(parent_run, None).await;
        let aside_run = run("running", None).await;
        chat(aside_run, Some(parent)).await;
        pending(aside_run).await;
        let claimed =
            claim_turn_for_eligible_node(pool, &NodeScheduleRequirements::new(), None, None)
                .await
                .unwrap()
                .unwrap();
        assert_eq!(claimed.turn.run_id, aside_run);
        assert_eq!(
            claimed.decision.node.id, "node-c",
            "an aside runs beside its parent's checkout, not on lexical node-a"
        );
        release_node_turn_slot(pool, "node-c").await.unwrap();

        // With the parent's node draining, the next aside doesn't wait for it.
        set_node_admin_state(pool, ws, "node-c", "draining")
            .await
            .unwrap();
        let second_run = run("running", None).await;
        chat(second_run, Some(parent)).await;
        pending(second_run).await;
        let claimed =
            claim_turn_for_eligible_node(pool, &NodeScheduleRequirements::new(), None, None)
                .await
                .unwrap()
                .unwrap();
        assert_eq!(claimed.turn.run_id, second_run);
        assert_ne!(claimed.decision.node.id, "node-c");

        db.close().await;
    }

    #[tokio::test]
    async fn db_scheduler_prefers_peer_that_previously_built_the_same_repository() {
        let db = match testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("{e}"),
        };
        let pool = &db.pool;
        let (ws, agent) = one_slot_nodes(pool, &["node-a", "node-b", "node-c"]).await;
        let me = vesper_db::identity::get_local_user(pool)
            .await
            .unwrap()
            .unwrap();

        // Earlier chat ran `git@github.com:Acme/Widget.git` on `node-c` and finished.
        let prior_run: Uuid = sqlx::query_scalar(
            "INSERT INTO runs (workspace_id, agent_id, mode, state, resolved_spec, harness, model, purpose, assigned_node_id) \
             VALUES ($1, $2, 'managed', 'completed', '{}'::jsonb, 'claude-code', 'test', 'chat', 'node-c') RETURNING id",
        )
        .bind(ws)
        .bind(agent)
        .fetch_one(pool)
        .await
        .unwrap();
        let prior_chat: Uuid = sqlx::query_scalar(
            "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, current_run_id, state) \
             VALUES ($1, 'Prior Widget Chat', $2, $3, 'claude-code', 'test', $4, 'idle') RETURNING id",
        )
        .bind(ws)
        .bind(me.id)
        .bind(agent)
        .bind(prior_run)
        .fetch_one(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO chat_repositories (chat_id, repo_url, directory) \
             VALUES ($1, 'git@github.com:Acme/Widget.git', '.')",
        )
        .bind(prior_chat)
        .execute(pool)
        .await
        .unwrap();

        // New chat attaches the HTTPS URL of the SAME repo: among three 1-slot
        // idle peers, initial placement must pick `node-c` (not lexical `node-a`)!
        let new_run: Uuid = sqlx::query_scalar(
            "INSERT INTO runs (workspace_id, agent_id, mode, state, resolved_spec, harness, model, purpose) \
             VALUES ($1, $2, 'managed', 'running', '{}'::jsonb, 'claude-code', 'test', 'chat') RETURNING id",
        )
        .bind(ws)
        .bind(agent)
        .fetch_one(pool)
        .await
        .unwrap();
        let new_chat: Uuid = sqlx::query_scalar(
            "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, current_run_id, state) \
             VALUES ($1, 'New Widget Chat', $2, $3, 'claude-code', 'test', $4, 'running') RETURNING id",
        )
        .bind(ws)
        .bind(me.id)
        .bind(agent)
        .bind(new_run)
        .fetch_one(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO chat_repositories (chat_id, repo_url, directory) \
             VALUES ($1, 'https://github.com/acme/widget.git', '.')",
        )
        .bind(new_chat)
        .execute(pool)
        .await
        .unwrap();
        let _t1: Uuid = sqlx::query_scalar(
            "INSERT INTO run_turns (run_id, seq, trigger, input_message, status) \
             VALUES ($1, 1, 'comment', 'build widget', 'pending') RETURNING id",
        )
        .bind(new_run)
        .fetch_one(pool)
        .await
        .unwrap();

        let claimed =
            claim_turn_for_eligible_node(pool, &NodeScheduleRequirements::new(), None, None)
                .await
                .unwrap()
                .unwrap();
        assert_eq!(
            claimed.decision.node.id, "node-c",
            "initial placement must prefer node-c holding warm repo cache over lexical node-a"
        );
        assert_eq!(claimed.decision.score.repo_cache_hit, 1);

        // Similarly, if a chat on `node-a` drains, cold failover prefers `node-c` over `node-b`.
        release_node_turn_slot(pool, "node-c").await.unwrap();
        sqlx::query("UPDATE run_turns SET status = 'done' WHERE run_id = $1")
            .bind(new_run)
            .execute(pool)
            .await
            .unwrap();
        let failover_run: Uuid = sqlx::query_scalar(
            "INSERT INTO runs (workspace_id, agent_id, mode, state, resolved_spec, harness, model, purpose, assigned_node_id) \
             VALUES ($1, $2, 'managed', 'running', '{\"repository\":{\"url\":\"https://github.com/acme/widget\"}}'::jsonb, 'claude-code', 'test', 'chat', 'node-a') RETURNING id",
        )
        .bind(ws)
        .bind(agent)
        .fetch_one(pool)
        .await
        .unwrap();
        set_node_admin_state(pool, ws, "node-a", "draining")
            .await
            .unwrap();
        let _tf: Uuid = sqlx::query_scalar(
            "INSERT INTO run_turns (run_id, seq, trigger, input_message, status) \
             VALUES ($1, 2, 'comment', 'after drain', 'pending') RETURNING id",
        )
        .bind(failover_run)
        .fetch_one(pool)
        .await
        .unwrap();
        let failed_over =
            claim_turn_for_eligible_node(pool, &NodeScheduleRequirements::new(), None, None)
                .await
                .unwrap()
                .unwrap();
        assert_eq!(
            failed_over.decision.node.id, "node-c",
            "cold failover must prefer node-c holding warm repo cache over cold node-b"
        );
        assert!(failed_over.decision.hydrate_from_checkpoint);
        assert_eq!(failed_over.decision.score.repo_cache_hit, 1);

        db.close().await;
    }
}
