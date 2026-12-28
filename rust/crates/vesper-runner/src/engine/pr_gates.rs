//! PR quality gates.
//!
//! The in-turn gate worker (`infer_repo_gates` and `run_pr_gates` jobs),
//! gate execution (`execute_pr_gates`: Tier 1 checks, Tier 2 commands in the
//! credential-free workspace with per-lane ordering, live progress events
//! and push-card updates), the same-turn Tier 2 cache and the runner's
//! cross-turn per-command cache, push staging's evaluation
//! ([`Runner::evaluate_push_gates`]) and remediation planning.
//!
//! Two pieces reach domains that aren't ported yet through stand-ins on
//! [`Runner`]; without one the piece is off:
//! - [`Runner::pr_gate_code_graph`]: without it `no_unwired_exports` is skipped, as it is when
//!   the index can't be built, and tests get no `VESPER_AFFECTED_TEST_FILES`;
//! - [`Runner::draft_pr_backup`]: without it no draft PR is opened before Tier 2, which is
//!   best-effort anyway.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, SecondsFormat, Utc};
use futures_util::future::{BoxFuture, join_all};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use tokio::sync::OnceCell;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::gocompat::go_quote;

use super::backend::{ExecSpec, shell_quote};
use super::codechanges::{CodeChange, parse_code_changes};
use super::codechanges_run::CODE_DIFF_READ_LIMIT;
use super::execution::{Ctx, cancellable, db};
use super::hold::go_duration;
use super::process::{LineFn, capture_process_streaming};
use super::push_staging::last_line;
use super::runner_lifecycle::{RunCtx, Runner, redact};
use super::runner_start::ws_id;
use super::stream_progress::{
    LiveCommandTracker, PR_GATE_LIVE_PROGRESS_INTERVAL, PR_GATE_LIVE_TAIL_MAX_LINES,
    PR_GATE_STAGING_REPORT_INTERVAL, PR_GATE_STAGING_TAIL_MAX_LINES,
};
use crate::chatmodels::subscription::go_path_clean;
use crate::personas::prgates_policy::{PRESET_OFF, Policy, parse_policy, preset_policy};
use crate::personas::repos::valid_work_branch;
use crate::personas::store::get_persona;
use crate::prgates::config::{
    CommandSpec, DEFAULT_COMMAND_TIMEOUT_S, RepoConfig, ResolvedConfig, SOURCE_NONE,
    SOURCE_REPO_SETTINGS, STORAGE_INTERNAL, STORAGE_UNSET, check_gate_storage_policy,
    match_any_glob, normalize_gate_storage, parse_repo_config_json, parse_yaml, resolve,
};
use crate::prgates::eval::{
    DiffFile, GATE_BASE_IS_CURRENT, GateResult, OUTCOME_DEFERRED, OUTCOME_ERROR, OUTCOME_FAIL,
    OUTCOME_NOT_APPLICABLE, OUTCOME_PASS, Report, STATUS_FAILED, STATUS_PASSED, STATUS_PENDING,
    STATUS_RUNNING, STATUS_SKIPPED, SelfCheck, SubcommandResult, check_base_is_current,
    check_diff_budget, check_pr_contract, check_secrets_and_patterns, check_test_paired,
    classify_command_failure, clip_tail, diff_modifies_gates_config, diff_modifies_workflows,
    match_changed_commands, parse_unified_diff, summarize_self_check,
};
use crate::prgates::infer::CANDIDATE_GLOBS;
use crate::prgates::remediation::{
    RemediationTarget, can_auto_remediate, format_remediation_prompt,
};
use crate::prgates::skip::{clip_skip_reason, with_gates_skipped};
use crate::prgates::{
    GATE_BUILD, GATE_CLEAN_WORKTREE, GATE_CODEGEN_SYNC, GATE_DIFF_BUDGET, GATE_LINT,
    GATE_NO_SECRETS_AND_PATTERNS, GATE_NO_UNWIRED_EXPORTS, GATE_PR_CONTRACT, GATE_TEST_PAIRED,
    GATE_TESTS,
};
use crate::runs::chat_personas::chat_speaker_id;
use crate::runs::pr_gates::TRIGGER_PR_GATE_REMEDIATION;
use crate::runs::spaces::chat_space_of;
use crate::store::chat::chat_session_for_run;
use crate::store::chat::get_chat_session;
use crate::store::chat_spaces::get_chat_space_by_id;
use crate::store::code_review::{
    add_chat_work_branch, get_repository_push_policy, set_push_request_draft_pr,
    update_push_request_gate_report,
};
use crate::store::coordinator::chat_total_tokens;
use crate::store::models::{ChatSession, PushRequest, Run, RunTurn};
use crate::store::runs::recent_run_turn_triggers;

const PR_GATE_OUTPUT_TAIL_SIZE: usize = 4096;
const PR_GATE_MAX_SCAN_FILES: usize = 32;
pub(crate) const PR_GATE_MAX_FILE_BYTES: usize = 65536;
const PR_GATE_MAX_TOTAL_BYTES: usize = 512 * 1024;
const PR_GATE_HISTORY_MAX_ENTRIES: usize = 512;

/// Whether `s` is a full lowercase hex object name.
fn is_commit(s: &str) -> bool {
    (40..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// A repository directory argument: "." is the workspace root.
fn in_repository(dir: &str) -> &str {
    if dir == "." { "" } else { dir }
}

/// A rule file Vesper writes into the workspace each turn
/// (`.agents/rules/vesper-NN.md`, see `turn_compiler::build_rules_files`).
/// It is git-excluded, but a checkout prepared before that exclude existed
/// may still list it as untracked; it is never the person's work.
pub(crate) fn is_generated_rules_file(path: &str) -> bool {
    path.strip_prefix(".agents/rules/vesper-")
        .and_then(|rest| rest.strip_suffix(".md"))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// An RFC 3339 timestamp with nanoseconds in UTC: the fraction drops trailing zeros (and
/// vanishes when zero).
fn rfc3339_nano(t: DateTime<Utc>) -> String {
    let base = t.to_rfc3339_opts(SecondsFormat::Nanos, true);
    // "YYYY-MM-DDTHH:MM:SS.nnnnnnnnnZ": split at the fraction.
    let Some(dot) = base.rfind('.') else {
        return base;
    };
    let (head, frac) = base.split_at(dot);
    let digits = frac.trim_start_matches('.').trim_end_matches('Z');
    let digits = digits.trim_end_matches('0');
    if digits.is_empty() {
        format!("{head}Z")
    } else {
        format!("{head}.{digits}Z")
    }
}

/// Decodes a job's params: absent or `null` params leave the zero value.
fn decode_job_params<T: Default + serde::de::DeserializeOwned>(
    v: &serde_json::Value,
) -> Result<T, serde_json::Error> {
    if v.is_null() {
        return Ok(T::default());
    }
    serde_json::from_value(v.clone())
}

fn since_ms(t: DateTime<Utc>) -> i64 {
    (Utc::now() - t).num_milliseconds().max(0)
}

fn sha256_hex(b: &[u8]) -> String {
    hex::encode(Sha256::digest(b))
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ---------------------------------------------------------------------------
// Caches

/// The latest run_pr_gates pass for a branch this turn. `unreusable` says
/// why its Tier 2 results were not cached, if they weren't.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SelfCheckRecord {
    pub summary: SelfCheck,
    pub unreusable: String,
}

#[derive(Default)]
struct Tier2Entries {
    entries: HashMap<String, GateResult>,
    self_checks: HashMap<String, SelfCheckRecord>,
}

/// Passing Tier 2 results of in-turn run_pr_gates executions, so push staging at the end of the
/// same turn can reuse them when the same clean commit and resolved commands are verified. Scoped
/// to one turn through [`RunCtx::pr_gate_cache`].
#[derive(Default)]
pub struct PrGateTier2Cache {
    inner: Mutex<Tier2Entries>,
}

impl PrGateTier2Cache {
    pub fn put_self_check(&self, branch: &str, rec: SelfCheckRecord) {
        if branch.is_empty() {
            return;
        }
        lock(&self.inner)
            .self_checks
            .insert(branch.to_string(), rec);
    }

    pub fn self_check(&self, branch: &str) -> Option<SelfCheckRecord> {
        if branch.is_empty() {
            return None;
        }
        lock(&self.inner).self_checks.get(branch).cloned()
    }

    pub fn get(&self, key: &str) -> Option<GateResult> {
        if key.is_empty() {
            return None;
        }
        lock(&self.inner).entries.get(key).cloned()
    }

    /// Keeps only passing results.
    pub fn put(&self, key: &str, res: GateResult) {
        if key.is_empty() || res.status != STATUS_PASSED {
            return;
        }
        lock(&self.inner).entries.insert(key.to_string(), res);
    }
}

/// One passing Tier 2 verification command, so same-turn staging and later remediation turns can
/// reuse commands whose `when_changed` inputs did not change.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CachedPrGateCmd {
    pub head_sha: String,
    pub base_sha: String,
    pub dir: String,
    pub gate_id: String,
    pub source: String,
    pub cmd: CommandSpec,
    pub matched_paths: Vec<String>,
    pub affected_paths: Vec<String>,
    pub sub: SubcommandResult,
    pub from_run_tool: bool,
}

#[derive(Default)]
struct CommandEntries {
    order: Vec<String>,
    entries: HashMap<String, CachedPrGateCmd>,
}

/// The runner's cross-turn per-command cache, bounded to the newest [`PR_GATE_HISTORY_MAX_ENTRIES`]
/// keys.
#[derive(Default)]
pub struct PrGateCommandCache {
    inner: Mutex<CommandEntries>,
}

impl PrGateCommandCache {
    pub fn get(&self, key: &str) -> Option<CachedPrGateCmd> {
        if key.is_empty() {
            return None;
        }
        lock(&self.inner).entries.get(key).cloned()
    }

    /// Keeps only passing commands.
    pub fn put(&self, key: &str, entry: CachedPrGateCmd) {
        if key.is_empty() || entry.sub.status != STATUS_PASSED {
            return;
        }
        let mut c = lock(&self.inner);
        if !c.entries.contains_key(key) {
            c.order.push(key.to_string());
        }
        c.entries.insert(key.to_string(), entry);
        while c.entries.len() > PR_GATE_HISTORY_MAX_ENTRIES && !c.order.is_empty() {
            let oldest = c.order.remove(0);
            c.entries.remove(&oldest);
        }
    }
}

/// The cross-turn cache key of one command.
pub fn pr_gate_single_command_key(
    ws_key: &str,
    dir: &str,
    base_sha: &str,
    gate_id: &str,
    source: &str,
    cmd: &CommandSpec,
) -> String {
    if ws_key.is_empty() || !is_commit(base_sha) || cmd.run.trim().is_empty() {
        return String::new();
    }
    #[derive(Serialize)]
    struct Payload<'a> {
        ws: &'a str,
        dir: String,
        base_sha: &'a str,
        gate_id: &'a str,
        source: &'a str,
        cmd: &'a CommandSpec,
    }
    serde_json::to_vec(&Payload {
        ws: ws_key,
        dir: go_path_clean(dir),
        base_sha,
        gate_id,
        source,
        cmd,
    })
    .map(|b| sha256_hex(&b))
    .unwrap_or_default()
}

/// The sorted `paths` matching `globs` (all of them when there are none).
pub fn filter_paths_for_globs(globs: &[String], paths: &[String]) -> Vec<String> {
    let mut out: Vec<String> = paths
        .iter()
        .filter(|p| globs.is_empty() || match_any_glob(globs, p))
        .cloned()
        .collect();
    out.sort();
    out
}

pub fn short_gate_sha(sha: &str) -> &str {
    sha.get(..8).filter(|_| sha.len() > 8).unwrap_or(sha)
}

/// The same-turn cache key of a command gate.
pub fn pr_gate_tier2_command_key(
    dir: &str,
    base_sha: &str,
    head_sha: &str,
    gate_id: &str,
    source: &str,
    cmds: &[CommandSpec],
    changed_paths: &[String],
) -> String {
    if !is_commit(base_sha) || !is_commit(head_sha) || cmds.is_empty() {
        return String::new();
    }
    let mut sorted = changed_paths.to_vec();
    sorted.sort();
    #[derive(Serialize)]
    struct Payload<'a> {
        dir: String,
        base_sha: &'a str,
        head_sha: &'a str,
        gate_id: &'a str,
        source: &'a str,
        commands: &'a [CommandSpec],
        changed_paths: Vec<String>,
    }
    serde_json::to_vec(&Payload {
        dir: go_path_clean(dir),
        base_sha,
        head_sha,
        gate_id,
        source,
        commands: cmds,
        changed_paths: sorted,
    })
    .map(|b| sha256_hex(&b))
    .unwrap_or_default()
}

/// The same-turn cache key of `no_unwired_exports`.
pub fn pr_gate_tier2_unwired_key(
    dir: &str,
    base_sha: &str,
    head_sha: &str,
    test_globs: &[String],
    ignore_globs: &[String],
    changed_paths: &[String],
) -> String {
    if !is_commit(base_sha) || !is_commit(head_sha) {
        return String::new();
    }
    let mut sorted = changed_paths.to_vec();
    sorted.sort();
    #[derive(Serialize)]
    struct Payload<'a> {
        dir: String,
        base_sha: &'a str,
        head_sha: &'a str,
        gate_id: &'a str,
        test_globs: &'a [String],
        ignore_globs: &'a [String],
        changed_paths: Vec<String>,
    }
    serde_json::to_vec(&Payload {
        dir: go_path_clean(dir),
        base_sha,
        head_sha,
        gate_id: GATE_NO_UNWIRED_EXPORTS,
        test_globs,
        ignore_globs,
        changed_paths: sorted,
    })
    .map(|b| sha256_hex(&b))
    .unwrap_or_default()
}

/// A cached pass shown as reused from run_pr_gates.
pub fn reused_tier2_result(cached: &GateResult) -> GateResult {
    let mut out = cached.clone();
    out.reused = true;
    out.tail_lines.clear();
    out.tail_total_lines = 0;
    out.active_detail.clear();
    const TAG: &str = "(reused from run_pr_gates)";
    if out.summary.is_empty() {
        out.summary = format!("Passed {TAG}");
    } else if !out.summary.contains(TAG) {
        out.summary = format!("{} {TAG}", out.summary);
    }
    out
}

// ---------------------------------------------------------------------------
// Stand-ins for unported domains

/// A code-graph index's answers PR gates need.
pub trait PrGateCodeGraphIndex: Send + Sync {
    /// The tests a blast-radius query over `changed_files` to `max_depth` affects.
    fn affected_tests(&self, changed_files: &[String], max_depth: i64) -> Vec<String>;
    /// Checks `files` for exports nothing wires up, under `cfg`.
    fn check_unwired_exports(&self, cfg: &RepoConfig, files: &[DiffFile]) -> GateResult;
}

/// Resolves the index for PR gates: the commit-cached code-graph
/// index of `dir` in workspace `ws_key`. A stand-in until codegraph is
/// ported.
pub trait PrGateCodeGraph: Send + Sync {
    fn index<'a>(
        &'a self,
        r: &'a Runner,
        ctx: &'a Ctx,
        ws_key: &'a str,
        dir: &'a str,
    ) -> BoxFuture<'a, Result<Arc<dyn PrGateCodeGraphIndex>, String>>;
}

/// What a draft PR backup before Tier 2 pushes and opens.
#[derive(Clone)]
pub struct DraftBackupRequest {
    pub repo_url: String,
    pub dir: String,
    pub branch: String,
    /// Push staging's base branch ("" in a turn: the backup finds it).
    pub base_branch: String,
    pub head_sha: String,
    pub title: String,
    pub body: String,
    pub staging: bool,
    /// Staging's push token ("" in a turn: the backup reads the run's). It
    /// must never reach a log line, event or error.
    pub git_token: String,
}

impl std::fmt::Debug for DraftBackupRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DraftBackupRequest")
            .field("repo_url", &self.repo_url)
            .field("branch", &self.branch)
            .field("head_sha", &self.head_sha)
            .field("staging", &self.staging)
            .finish_non_exhaustive()
    }
}

/// The draft PR a backup opened or fast-forwarded.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DraftPr {
    pub url: String,
    pub number: i64,
    pub state: String,
}

/// Backs up the draft PR before Tier 2: pushes the
/// branch's committed objects through the token-isolated bundle path (in a
/// turn) and opens or fast-forwards a draft PR. `None` when it couldn't
/// (logged, never failing the gates). A stand-in until `pushreq` and the
/// draft bundle push are ported; it owns the token and must redact it.
pub trait DraftPrBackup: Send + Sync {
    fn ensure_draft_pr<'a>(
        &'a self,
        r: &'a Runner,
        ctx: &'a Ctx,
        c: &'a RunCtx,
        req: &'a DraftBackupRequest,
    ) -> BoxFuture<'a, Option<DraftPr>>;
}

/// Where push staging reads the base commit's files.
pub trait PushGateBase: Send + Sync {
    /// A file at the base commit; `None` when it can't be read.
    fn read_base_file<'a>(
        &'a self,
        ctx: &'a Ctx,
        rel_path: &'a str,
    ) -> BoxFuture<'a, Option<Vec<u8>>>;
    /// The base commit's paths; empty when they can't be listed.
    fn list_base_paths<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, Vec<String>>;
    /// Optional target branch tip SHA and whether the candidate HEAD contains it.
    fn target_tip_status(&self) -> (String, Option<bool>) {
        (String::new(), None)
    }
}

/// The files a gate execution reads.
trait GateFiles: Send + Sync {
    fn read_base_file<'a>(
        &'a self,
        ctx: &'a Ctx,
        rel_path: &'a str,
    ) -> BoxFuture<'a, Option<Vec<u8>>>;
    fn list_base_files<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, BTreeMap<String, Vec<u8>>>;
    fn read_workdir_file<'a>(
        &'a self,
        _ctx: &'a Ctx,
        _rel_path: &'a str,
    ) -> BoxFuture<'a, Option<Vec<u8>>> {
        Box::pin(async { None })
    }
}

// ---------------------------------------------------------------------------
// Job params

/// A p r gate infer job params.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct PrGateInferJobParams {
    #[serde(default)]
    pub repository: String,
    #[serde(default)]
    pub directory: String,
    #[serde(default)]
    pub user_id: String,
}

/// A p r gate run job params.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct PrGateRunJobParams {
    #[serde(default)]
    pub repository: String,
    #[serde(default)]
    pub directory: String,
    #[serde(default)]
    pub branch: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub policy: Policy,
    #[serde(default)]
    pub persona_name: String,
    #[serde(default)]
    pub user_id: String,
}

/// One gate execution's inputs.
struct PrGateExecInput<'a> {
    run_id: Uuid,
    chat_id: Uuid,
    push_request_id: Option<Uuid>,
    user_id: Uuid,
    policy: Policy,
    persona_name: String,
    repo_url: String,
    dir: String,
    branch: String,
    base_branch: String,
    base_sha: String,
    head_sha: String,
    title: String,
    body: String,
    draft: bool,
    git_token: String,
    files: Vec<DiffFile>,
    staging: bool,
    sources: &'a dyn GateFiles,
    /// Set when the person asked to skip the gates for this push; `policy`
    /// is then the reduced policy and `skipped_gate_ids` the gates it left
    /// out.
    skip_reason: String,
    skipped_gate_ids: Vec<String>,
    /// Staging's own finding that the commits change `.github/workflows/`.
    workflows_modified: bool,
    /// Current target base branch tip SHA, when known.
    target_tip_sha: String,
    /// Whether `head_sha` contains `target_tip_sha` (`None` when unknown).
    head_contains_target_tip: Option<bool>,
}

// ---------------------------------------------------------------------------
// The worker

/// The `infer` job result for `files` and the saved storage state: what the
/// embedded path stores, and what settling a remote node's `infer_files` yields.
pub fn inference_result_value(
    files: &BTreeMap<String, Vec<u8>>,
    storage: &str,
    internal: RepoConfig,
) -> Value {
    let mut inf = crate::prgates::infer::infer(files);
    inf.apply_storage_state(storage, internal);
    serde_json::to_value(inf).unwrap_or(Value::Null)
}

/// Turns a remote node's `{"infer_files": {path: text}}` result into the
/// embedded path's `InferenceResult` JSON. `None` when `result` isn't one.
pub fn settle_remote_infer_result(
    result: &Value,
    storage: &str,
    internal: RepoConfig,
) -> Option<Value> {
    let raw = result.get("infer_files")?.as_object()?;
    let files: BTreeMap<String, Vec<u8>> = raw
        .iter()
        .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.as_bytes().to_vec())))
        .collect();
    Some(inference_result_value(&files, storage, internal))
}

impl Runner {
    /// Evaluates one in-turn `pr_gate_jobs` request (`infer` or `run`) and
    /// returns the serialized JSON payload (`InferenceResult` or `Report`).
    /// Shared by the legacy in-turn worker and Node Link's `TurnJobKind::PrGate`.
    pub async fn eval_pr_gate_job(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        op: &str,
        params: &Value,
        default_dir: &str,
    ) -> Result<Value, String> {
        let out = match op {
            "infer" => {
                let params: PrGateInferJobParams = decode_job_params(params)
                    .map_err(|err| format!("invalid infer params: {err}"))?;
                let target = if params.directory.is_empty() {
                    default_dir
                } else {
                    &params.directory
                };
                let files = self
                    .scan_repo_gate_files_in_workdir(ctx, c.run.id, target)
                    .await
                    .unwrap_or_default();
                let (mut storage, mut internal) = (String::new(), RepoConfig::default());
                let repo = params.repository.trim();
                if let Ok(uid) = Uuid::parse_str(&params.user_id)
                    && !uid.is_nil()
                    && !repo.is_empty()
                    && let Ok(Some(pol)) = cancellable(ctx, async {
                        get_repository_push_policy(&self.pool, uid, repo)
                            .await
                            .map_err(db)
                    })
                    .await
                {
                    storage = pol.gate_storage;
                    internal = parse_repo_config_json(&pol.gate_config);
                }
                Ok(inference_result_value(&files, &storage, internal))
            }
            "run" => {
                let params: PrGateRunJobParams = decode_job_params(params)
                    .map_err(|err| format!("invalid run params: {err}"))?;
                let target = if params.directory.is_empty() {
                    default_dir.to_string()
                } else {
                    params.directory.clone()
                };
                let uid = Uuid::parse_str(&params.user_id).unwrap_or_default();
                let report = self
                    .run_in_turn_pr_gates(ctx, c, uid, &params, &target)
                    .await;
                serde_json::to_value(report)
            }
            op => return Err(format!("unknown pr gate op {}", go_quote(op))),
        };
        out.map_err(|err| format!("marshal pr gate result: {err}"))
    }

    /// Runs one `pr_gate_jobs` request (`infer` or `run`) for a Node Link
    /// `TurnJobKind::PrGate` executor, sharing `pr_gate_cache` so subsequent
    /// push staging in the same turn can reuse passing clean-worktree Tier 2 results.
    pub async fn execute_pr_gate_job_for_node(
        &self,
        cancel: &CancellationToken,
        run_id: Uuid,
        op: &str,
        params: &Value,
        pr_gate_cache: Option<Arc<PrGateTier2Cache>>,
        turn_env: Option<Arc<super::services::TurnEnvironment>>,
    ) -> Result<Value, String> {
        let ctx = Ctx::new(cancel.clone());
        let mut c = self.load(run_id).await.map_err(|e| e.to_string())?;
        c.pr_gate_cache = pr_gate_cache;
        c.turn_env = turn_env;
        let default_dir = if !c.chat_id.is_nil() {
            let repos = crate::store::repositories::chat_repositories(&self.pool, c.chat_id)
                .await
                .unwrap_or_default();
            let active = c.chat_repo_at_start.as_deref().unwrap_or("");
            repos
                .iter()
                .find(|r| !active.is_empty() && r.repo_url == active)
                .or_else(|| repos.first())
                .map(|r| r.directory.clone())
                .filter(|d| !d.trim().is_empty())
                .unwrap_or_else(|| ".".to_string())
        } else {
            ".".to_string()
        };
        self.eval_pr_gate_job(&ctx, &c, op, params, &default_dir)
            .await
    }

    /// `git <args>` in `dir`'s first output line, or "".
    async fn gate_git_line(&self, ctx: &Ctx, run_id: Uuid, dir: &str, args: &[&str]) -> String {
        match self
            .git_cmd(
                ctx,
                &run_id.to_string(),
                in_repository(dir),
                None,
                4 << 10,
                args,
            )
            .await
        {
            Ok((out, _, 0)) => String::from_utf8_lossy(&out).trim().to_string(),
            _ => String::new(),
        }
    }

    async fn run_in_turn_pr_gates(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        user_id: Uuid,
        params: &PrGateRunJobParams,
        dir: &str,
    ) -> Report {
        let run_id = c.run.id;
        let mut branch = params.branch.clone();
        if branch.is_empty() {
            branch = self
                .gate_git_line(ctx, run_id, dir, &["rev-parse", "--abbrev-ref", "HEAD"])
                .await;
        }
        let mut head_sha = String::new();
        if !branch.is_empty() && branch != "HEAD" {
            let r = format!("refs/heads/{branch}");
            head_sha = self
                .gate_git_line(ctx, run_id, dir, &["rev-parse", "--verify", "-q", &r])
                .await;
        }
        if head_sha.is_empty() {
            head_sha = self
                .gate_git_line(ctx, run_id, dir, &["rev-parse", "--verify", "-q", "HEAD"])
                .await;
        }
        let mut base_branch = String::new();
        let mut target_tip_sha = String::new();
        let sym = self
            .gate_git_line(
                ctx,
                run_id,
                dir,
                &["symbolic-ref", "-q", "refs/remotes/origin/HEAD"],
            )
            .await;
        if let Some(b) = sym.strip_prefix("refs/remotes/origin/")
            && !b.is_empty()
        {
            base_branch = b.to_string();
            target_tip_sha = self
                .gate_git_line(ctx, run_id, dir, &["rev-parse", "--verify", "-q", &sym])
                .await;
        }
        if !is_commit(&target_tip_sha) {
            for candidate in ["main", "master"] {
                let r = format!("refs/remotes/origin/{candidate}");
                let sha = self
                    .gate_git_line(ctx, run_id, dir, &["rev-parse", "--verify", "-q", &r])
                    .await;
                if is_commit(&sha) {
                    base_branch = candidate.to_string();
                    target_tip_sha = sha;
                    break;
                }
            }
        }
        let head_contains_target_tip = if is_commit(&target_tip_sha) && is_commit(&head_sha) {
            match self
                .git_cmd(
                    ctx,
                    &run_id.to_string(),
                    in_repository(dir),
                    None,
                    1024,
                    &["merge-base", "--is-ancestor", &target_tip_sha, &head_sha],
                )
                .await
            {
                Ok((_, _, 0)) => Some(true),
                Ok((_, _, 1)) => Some(false),
                _ => None,
            }
        } else {
            None
        };

        let mut base_sha = self
            .gate_git_line(ctx, run_id, dir, &["merge-base", &head_sha, "origin/HEAD"])
            .await;
        if base_sha.is_empty() && is_commit(&target_tip_sha) {
            base_sha = self
                .gate_git_line(
                    ctx,
                    run_id,
                    dir,
                    &["merge-base", &head_sha, &target_tip_sha],
                )
                .await;
        }
        if base_sha.is_empty() {
            base_sha = self
                .gate_git_line(ctx, run_id, dir, &["config", "--get", "vesper.base"])
                .await;
        }
        if base_sha.is_empty() {
            base_sha = self
                .gate_git_line(ctx, run_id, dir, &["rev-parse", "--verify", "-q", "HEAD~1"])
                .await;
        }
        let chat_id = match cancellable(ctx, async {
            chat_session_for_run(&self.pool, Some(run_id))
                .await
                .map_err(db)
        })
        .await
        {
            Ok(Some(chat)) => chat.id,
            _ => Uuid::nil(),
        };

        let mut diff_files = Vec::new();
        if is_commit(&base_sha) {
            let rid = run_id.to_string();
            let git_dir = in_repository(dir);
            let flags = [
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "-M",
                "--src-prefix=a/",
                "--dst-prefix=b/",
            ];
            let mut num_args = flags.to_vec();
            num_args.extend(["--numstat", "-z", &base_sha, "--"]);
            let mut patch_args = flags.to_vec();
            patch_args.extend(["-p", "--unified=3", &base_sha, "--"]);
            let num = self
                .git_cmd(ctx, &rid, git_dir, None, 1 << 20, &num_args)
                .await;
            let patch = self
                .git_cmd(ctx, &rid, git_dir, None, CODE_DIFF_READ_LIMIT, &patch_args)
                .await;
            if let (Ok((numstat, false, 0)), Ok((raw, patch_cut, 0))) = (&num, &patch)
                && let Ok(parsed) =
                    parse_code_changes(numstat, &String::from_utf8_lossy(raw), *patch_cut)
            {
                diff_files = code_changes_to_diff_files(&parsed);
            }
            if diff_files.is_empty()
                && let Ok((raw, _, 0)) = &patch
            {
                diff_files = parse_unified_diff(&String::from_utf8_lossy(raw));
            }
        }

        let sources = InTurnFiles {
            r: self,
            run_id,
            dir: dir.to_string(),
            base_sha: base_sha.clone(),
        };
        self.execute_pr_gates(
            ctx,
            c,
            &PrGateExecInput {
                run_id,
                chat_id,
                push_request_id: None,
                user_id,
                policy: params.policy.clone(),
                persona_name: params.persona_name.clone(),
                repo_url: params.repository.clone(),
                dir: dir.to_string(),
                branch,
                base_branch,
                base_sha,
                head_sha,
                title: params.title.clone(),
                body: params.body.clone(),
                draft: params.draft,
                git_token: String::new(),
                files: diff_files,
                staging: false,
                sources: &sources,
                skip_reason: String::new(),
                skipped_gate_ids: Vec::new(),
                workflows_modified: false,
                target_tip_sha,
                head_contains_target_tip,
            },
        )
        .await
    }

    /// Runs the speaker persona's PR quality gates during push staging. `None` when no gate is
    /// enabled and neither internal storage, a `.vesper/gates.yaml` change nor a workflow change
    /// needs a report. `workflows_changed` is staging's own finding that a commit touches
    /// `.github/workflows/` (the diff is checked too).
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn evaluate_push_gates(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        req: &PushRequest,
        dir: &str,
        base_branch: &str,
        base_sha: &str,
        head_sha: &str,
        token: &str,
        changes: &[CodeChange],
        workflows_changed: bool,
        base: &dyn PushGateBase,
    ) -> Option<Value> {
        let mut persona_policy = preset_policy(PRESET_OFF);
        let mut persona_name = String::new();
        if let Some(pid) = req.persona_id
            && let Ok(Some(persona)) = cancellable(ctx, async {
                get_persona(&self.pool, pid, req.workspace_id, req.user_id)
                    .await
                    .map_err(db)
            })
            .await
        {
            persona_policy = parse_policy(&persona.pr_gates);
            persona_name = persona.name;
        }
        let mut space_policy = preset_policy(PRESET_OFF);
        if let Ok(Some(chat)) = cancellable(ctx, async {
            get_chat_session(&self.pool, req.chat_id, req.workspace_id)
                .await
                .map_err(db)
        })
        .await
            && let Some(space_id) = chat.space_id
            && let Ok(Some(space)) = cancellable(ctx, async {
                get_chat_space_by_id(&self.pool, space_id).await.map_err(db)
            })
            .await
            && space.workspace_id == chat.workspace_id
            && space.user_id == chat.created_by
        {
            space_policy = parse_policy(&space.pr_gates);
        }
        let mut policy = Policy::merge_floor(&space_policy, &persona_policy);
        let diff_files = code_changes_to_diff_files(changes);
        let changed: Vec<String> = diff_files.iter().map(|f| f.path.clone()).collect();
        let workflows_changed = workflows_changed || diff_modifies_workflows(&changed);
        if !policy.any_enabled() {
            return self
                .evaluate_off_preset_push_gates(
                    ctx,
                    req,
                    &policy,
                    &persona_name,
                    &diff_files,
                    &changed,
                    workflows_changed,
                )
                .await;
        }

        // request_push records the person's request to skip the gates on
        // the push request's initial report; restaging keeps it.
        let (mut skip_reason, mut skipped) = (String::new(), Vec::new());
        let requested = push_request_skip_reason(req.gate_report.as_ref());
        if !requested.is_empty() {
            (policy, skipped) = with_gates_skipped(&policy);
            skip_reason = requested;
        }

        let (target_tip_sha, head_contains_target_tip) = base.target_tip_status();
        let sources = StagingFiles { base };
        let report = self
            .execute_pr_gates(
                ctx,
                c,
                &PrGateExecInput {
                    run_id: c.run.id,
                    chat_id: req.chat_id,
                    push_request_id: Some(req.id),
                    user_id: req.user_id,
                    policy,
                    persona_name,
                    repo_url: req.repo_url.clone(),
                    dir: dir.to_string(),
                    branch: req.branch.clone(),
                    base_branch: base_branch.to_string(),
                    base_sha: base_sha.to_string(),
                    head_sha: head_sha.to_string(),
                    title: req.title.clone(),
                    body: req.body.clone(),
                    draft: req.draft,
                    git_token: token.to_string(),
                    files: diff_files,
                    staging: true,
                    sources: &sources,
                    skip_reason,
                    skipped_gate_ids: skipped,
                    workflows_modified: workflows_changed,
                    target_tip_sha,
                    head_contains_target_tip,
                },
            )
            .await;
        serde_json::to_value(report).ok()
    }

    #[allow(clippy::too_many_arguments)]
    async fn evaluate_off_preset_push_gates(
        &self,
        ctx: &Ctx,
        req: &PushRequest,
        policy: &Policy,
        persona_name: &str,
        diff_files: &[DiffFile],
        changed: &[String],
        workflows_changed: bool,
    ) -> Option<Value> {
        let mut repo_storage = STORAGE_UNSET;
        if !req.user_id.is_nil()
            && !req.repo_url.is_empty()
            && let Ok(Some(pol)) = cancellable(ctx, async {
                get_repository_push_policy(&self.pool, req.user_id, &req.repo_url)
                    .await
                    .map_err(db)
            })
            .await
        {
            repo_storage = normalize_gate_storage(&pol.gate_storage);
        }
        let violation = check_gate_storage_policy(repo_storage, diff_files);
        let modified = diff_modifies_gates_config(changed);
        if violation.is_none() && !modified && !workflows_changed {
            return None;
        }
        let mut report = Report::new_pending(policy, persona_name, &req.repo_url, &req.branch);
        report.runner_commit = super::pr_gates_v2::runner_build_commit(&self.cfg.version);
        report.config_modified = modified;
        report.workflows_modified = workflows_changed;
        if let Some(v) = violation {
            report.config_source = SOURCE_REPO_SETTINGS.into();
            report.set_check(v);
        }
        report.recount(true);
        Some(serde_json::to_value(report).unwrap_or(Value::Null))
    }
}

/// An in-turn run's files: base files from git, the rest from the checkout.
struct InTurnFiles<'r> {
    r: &'r Runner,
    run_id: Uuid,
    dir: String,
    base_sha: String,
}

impl GateFiles for InTurnFiles<'_> {
    fn read_base_file<'a>(
        &'a self,
        ctx: &'a Ctx,
        rel_path: &'a str,
    ) -> BoxFuture<'a, Option<Vec<u8>>> {
        Box::pin(async move {
            if !is_commit(&self.base_sha) {
                return None;
            }
            let spec = format!("{}:{rel_path}", self.base_sha);
            match self
                .r
                .git_cmd(
                    ctx,
                    &self.run_id.to_string(),
                    in_repository(&self.dir),
                    None,
                    PR_GATE_MAX_FILE_BYTES,
                    &["show", &spec],
                )
                .await
            {
                Ok((b, _, 0)) => Some(b),
                _ => None,
            }
        })
    }

    fn list_base_files<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, BTreeMap<String, Vec<u8>>> {
        Box::pin(async move {
            self.r
                .scan_repo_gate_files_in_workdir(ctx, self.run_id, &self.dir)
                .await
                .unwrap_or_default()
        })
    }

    fn read_workdir_file<'a>(
        &'a self,
        ctx: &'a Ctx,
        rel_path: &'a str,
    ) -> BoxFuture<'a, Option<Vec<u8>>> {
        Box::pin(async move {
            self.r
                .scan_specific_files_in_workdir(ctx, self.run_id, &self.dir, &[rel_path])
                .await
                .and_then(|mut m| m.remove(rel_path))
        })
    }
}

/// Push staging's files: everything from the base commit, never the
/// untrusted PR head.
struct StagingFiles<'b> {
    base: &'b dyn PushGateBase,
}

impl GateFiles for StagingFiles<'_> {
    fn read_base_file<'a>(
        &'a self,
        ctx: &'a Ctx,
        rel_path: &'a str,
    ) -> BoxFuture<'a, Option<Vec<u8>>> {
        self.base.read_base_file(ctx, rel_path)
    }

    fn list_base_files<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, BTreeMap<String, Vec<u8>>> {
        Box::pin(scan_repo_gate_files_at_commit(ctx, self.base))
    }
}

// ---------------------------------------------------------------------------
// Execution

struct ReportState {
    report: Report,
    last_staging_push_update: Option<Instant>,
}

/// One gate execution's shared state.
struct GateRun<'a> {
    r: &'a Runner,
    ctx: &'a Ctx,
    c: &'a RunCtx,
    input: &'a PrGateExecInput<'a>,
    /// The run card shows the self-check; the push card owns staging.
    stage: &'static str,
    state: Mutex<ReportState>,
}

impl GateRun<'_> {
    fn with_report<T>(&self, f: impl FnOnce(&mut Report) -> T) -> T {
        f(&mut lock(&self.state).report)
    }

    async fn update_push_report(&self, report: Option<Value>, what: &str) {
        let (Some(id), Some(report)) = (self.input.push_request_id, report) else {
            return;
        };
        if let Err(err) = cancellable(self.ctx, async {
            update_push_request_gate_report(&self.r.pool, &report, id)
                .await
                .map_err(db)
        })
        .await
        {
            tracing::warn!(%id, %err, "{what}");
        }
    }

    async fn emit(&self, phase: &str) {
        let (payload, staging) = {
            let mut s = lock(&self.state);
            let mut payload = pr_gate_event_payload(&s.report, phase, false);
            payload.insert("stage".into(), json!(self.stage));
            let staging = if self.input.push_request_id.is_some() {
                s.last_staging_push_update = Some(Instant::now());
                serde_json::to_value(&s.report).ok()
            } else {
                None
            };
            (Value::Object(payload), staging)
        };
        let bytes = serde_json::to_vec(&payload).unwrap_or_default();
        self.r
            .event_json(self.ctx, self.input.run_id, "lifecycle", &bytes)
            .await;
        self.r.publish_run_event(self.c, "lifecycle", &bytes);
        self.update_push_report(staging, "update push gate report")
            .await;
    }

    /// Throttled ephemeral live progress over SSE, without run_events rows.
    /// During push staging it also updates the push card's report at a
    /// slower cadence.
    async fn emit_progress(&self, res: GateResult, force_staging: bool) {
        let (payload, staging) = {
            let mut s = lock(&self.state);
            s.report.set_check(res);
            let mut payload = pr_gate_event_payload(&s.report, "progress", true);
            payload.insert("stage".into(), json!(self.stage));
            let due = s
                .last_staging_push_update
                .is_none_or(|t| t.elapsed() >= PR_GATE_STAGING_REPORT_INTERVAL);
            let staging = if self.input.push_request_id.is_some() && (force_staging || due) {
                let mut rep = s.report.clone();
                for ch in &mut rep.checks {
                    let n = ch.tail_lines.len();
                    if n > PR_GATE_STAGING_TAIL_MAX_LINES {
                        ch.tail_lines.drain(..n - PR_GATE_STAGING_TAIL_MAX_LINES);
                    }
                }
                s.last_staging_push_update = Some(Instant::now());
                serde_json::to_value(&rep).ok()
            } else {
                None
            };
            (Value::Object(payload), staging)
        };
        let bytes = serde_json::to_vec(&payload).unwrap_or_default();
        self.r.publish_run_event(self.c, "lifecycle", &bytes);
        self.update_push_report(staging, "update live push gate report")
            .await;
    }

    /// Recounts the finished report, records the self-check for same-turn
    /// staging reuse (`unreusable` says why staging can't reuse it, or ""),
    /// emits `finished` and returns the final report.
    async fn finish(&self, self_check: Option<&SelfCheckRecord>, unreusable: &str) -> Report {
        let (input, c) = (self.input, self.c);
        self.with_report(|r| {
            if input.staging
                && let Some(sc) = self_check
                && r.reuse_miss_reason.is_empty()
            {
                r.reuse_miss_reason = unexplained_tier2_rerun(r, &sc.summary);
            }
            if input.staging {
                if c.remediation_attempt > 0 {
                    r.remediation_attempt = i64::from(c.remediation_attempt);
                }
                if input.policy.auto_remediates() {
                    r.max_remediation_attempts = input.policy.effective_max_remediation_attempts();
                }
            }
            r.recount(true);
            if !input.staging
                && let Some(cache) = c.pr_gate_cache.as_deref()
            {
                cache.put_self_check(
                    &input.branch,
                    SelfCheckRecord {
                        summary: summarize_self_check(r),
                        unreusable: unreusable.into(),
                    },
                );
            }
        });
        self.emit("finished").await;
        self.with_report(|r| r.clone())
    }

    /// Marks a check running, runs it and records its result, which it
    /// returns.
    #[allow(clippy::too_many_arguments)]
    async fn run_check(
        &self,
        id: &str,
        name: &str,
        tier: i64,
        category: &str,
        source: &str,
        cmd_label: &str,
        check: impl Future<Output = GateResult>,
    ) -> GateResult {
        let start = Utc::now();
        self.with_report(|r| {
            r.set_check(GateResult {
                id: id.into(),
                name: name.into(),
                tier,
                category: category.into(),
                status: STATUS_RUNNING.into(),
                command: cmd_label.into(),
                source: source.into(),
                blocking: true,
                started_at: Some(start),
                last_output_at: Some(start),
                ..GateResult::default()
            })
        });
        self.emit("running").await;

        let mut res = check.await;
        res.id = id.into();
        if res.name.is_empty() {
            res.name = name.into();
        }
        res.tier = tier;
        res.category = category.into();
        if res.source.is_empty() {
            res.source = source.into();
        }
        if res.command.is_empty() {
            res.command = cmd_label.into();
        }
        if res.started_at.is_none() {
            res.started_at = Some(start);
        }
        res.duration_ms = since_ms(start);
        res.blocking = true;
        res.tail_lines.clear();
        res.tail_total_lines = 0;
        res.active_detail.clear();
        self.with_report(|r| r.set_check(res.clone()));
        self.emit("check_done").await;
        res
    }
}

/// The Tier 2 phase's shared state.
struct Tier2<'a> {
    run: &'a GateRun<'a>,
    resolved: &'a ResolvedConfig,
    changed_paths: &'a [String],
    verify_dir: &'a str,
    ws_key: String,
    repo_key: String,
    runner_commit: String,
    can_use_tier2_cache: bool,
    can_store_tier2_cache: bool,
    can_use_command_history: bool,
    can_store_command_history: bool,
    can_use_persistent_cache: bool,
    can_store_persistent_cache: bool,
    pending_cache: Mutex<Vec<(String, GateResult)>>,
    pending_cmd_cache: Mutex<Vec<(String, CachedPrGateCmd)>>,
    pending_db_results: Mutex<Vec<super::pr_gates_v2::PendingPersistentGateResult>>,
    /// `git diff --name-only prev head` across parallel commands.
    commit_diffs: tokio::sync::Mutex<HashMap<String, Option<Vec<String>>>>,
    /// The code-graph index, resolved at most once for affected tests and
    /// `no_unwired_exports`.
    code_graph: OnceCell<Result<Arc<dyn PrGateCodeGraphIndex>, String>>,
    affected_tests: OnceCell<Vec<String>>,
    guest_mem_mb: OnceCell<u64>,
    toolchain_hash: OnceCell<String>,
    head_ls_tree: OnceCell<Option<Vec<(String, String)>>>,
    probes: super::pr_gates_v2::CapabilityProbes,
    artifacts: super::pr_gates_v2::ArtifactManager,
    /// Per-lane build completion, so tests sharing a lane wait for its build.
    build_lanes: HashMap<String, CancellationToken>,
    /// Per-lane execution locks shared across concurrent Tier 2 gates (build,
    /// lint, tests) so commands in the same resource lane never overlap inside
    /// one microVM (e.g. `cargo clippy` alongside `cargo build` or tests).
    lane_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl Tier2<'_> {
    async fn guest_mem_mb(&self, env: &HashMap<String, String>) -> u64 {
        *self
            .guest_mem_mb
            .get_or_init(|| {
                super::pr_gates_v2::probe_guest_memory_mb(
                    self.run.r,
                    self.run.ctx,
                    self.run.c.run.id,
                    env,
                )
            })
            .await
    }

    async fn toolchain_hash(&self, env: &HashMap<String, String>) -> String {
        self.toolchain_hash
            .get_or_init(|| {
                super::pr_gates_v2::probe_toolchain_hash(
                    self.run.r,
                    self.run.ctx,
                    self.run.c.run.id,
                    &self.runner_commit,
                    env,
                )
            })
            .await
            .clone()
    }

    async fn head_ls_tree(&self) -> Option<Vec<(String, String)>> {
        self.head_ls_tree
            .get_or_init(|| {
                super::pr_gates_v2::load_head_ls_tree(
                    self.run.r,
                    self.run.ctx,
                    self.run.c.run.id,
                    self.verify_dir,
                    &self.run.input.head_sha,
                )
            })
            .await
            .clone()
    }

    async fn code_graph(&self) -> Result<Arc<dyn PrGateCodeGraphIndex>, String> {
        let r = self.run.r;
        self.code_graph
            .get_or_init(|| async {
                match &r.pr_gate_code_graph {
                    Some(cg) => {
                        cg.index(r, self.run.ctx, &self.ws_key, self.verify_dir)
                            .await
                    }
                    None => Err("the code graph isn't available in this runner".into()),
                }
            })
            .await
            .clone()
    }

    async fn affected_tests(&self) -> Vec<String> {
        self.affected_tests
            .get_or_init(|| async {
                if self.changed_paths.is_empty() {
                    return Vec::new();
                }
                match self.code_graph().await {
                    Ok(idx) => idx.affected_tests(self.changed_paths, 3),
                    Err(_) => Vec::new(),
                }
            })
            .await
            .clone()
    }

    async fn diff_between_commits(&self, prev: &str, head: &str) -> Option<Vec<String>> {
        let key = format!("{prev}..{head}");
        if let Some(cached) = self.commit_diffs.lock().await.get(&key) {
            return cached.clone();
        }
        let input = self.run.input;
        let paths = match self
            .run
            .r
            .git_cmd(
                self.run.ctx,
                &self.run.c.run.id.to_string(),
                in_repository(&input.dir),
                None,
                256 << 10,
                &["diff", "--name-only", prev, head],
            )
            .await
        {
            Ok((out, _, 0)) => Some(split_non_empty_lines(&out)),
            _ => None,
        };
        self.commit_diffs.lock().await.insert(key, paths.clone());
        paths
    }

    fn close_build_lane(&self, lane: &str) {
        if let Some(sig) = self.build_lanes.get(lane) {
            sig.cancel();
        }
    }

    fn close_all_build_lanes(&self) {
        for sig in self.build_lanes.values() {
            sig.cancel();
        }
    }

    fn lane_lock(&self, lane: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = lock(&self.lane_locks);
        Arc::clone(
            locks
                .entry(lane.to_string())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
        )
    }

    /// Pre-flight probes every non-artifact capability (`needs`) required by
    /// matched, non-CI, uncached Tier 2 commands before launching any slow
    /// build/lint/test pools. Returns the map of failed capabilities (`cap -> err`).
    async fn preflight_capabilities(&self, p: &Policy) -> BTreeMap<String, String> {
        let input = self.run.input;
        let cmds = &self.resolved.config.commands;
        let gates: [(bool, &str, &[CommandSpec]); 4] = [
            (p.build, GATE_BUILD, &cmds.build),
            (p.lint, GATE_LINT, &cmds.lint),
            (
                p.tests && !(input.draft && input.policy.is_draft_exempt()),
                GATE_TESTS,
                &cmds.tests,
            ),
            (p.codegen_sync, GATE_CODEGEN_SYNC, &cmds.codegen),
        ];

        let mut unique_caps: BTreeSet<String> = BTreeSet::new();
        // Each command's capabilities, and whether CI runs it (`ci_job`).
        let mut command_caps: Vec<(bool, Vec<String>)> = Vec::new();
        for (enabled, id, gate_cmds) in gates {
            if !enabled || gate_cmds.is_empty() {
                continue;
            }
            let matched = match_changed_commands(gate_cmds, self.changed_paths);
            if matched.is_empty() {
                continue;
            }
            let src = self
                .resolved
                .category_src
                .get(id)
                .cloned()
                .unwrap_or_default();
            if self.can_use_tier2_cache {
                let cache_key = pr_gate_tier2_command_key(
                    &input.dir,
                    &input.base_sha,
                    &input.head_sha,
                    id,
                    &src,
                    &matched,
                    self.changed_paths,
                );
                if self
                    .run
                    .c
                    .pr_gate_cache
                    .as_deref()
                    .and_then(|c| c.get(&cache_key))
                    .is_some()
                {
                    continue;
                }
            }
            for cmd in &matched {
                if cmd.run_where.eq_ignore_ascii_case("ci") {
                    continue;
                }
                if cmd.hermetic
                    && self.can_use_persistent_cache
                    && !cmd.run.trim().is_empty()
                    && let Some(entries) = self.head_ls_tree().await
                {
                    let check_hash = super::pr_gates_v2::compute_check_hash(id, cmd);
                    let tc_hash = self.toolchain_hash(&HashMap::new()).await;
                    let tree_hash = super::pr_gates_v2::compute_input_tree_hash(&entries, cmd);
                    if super::pr_gates_v2::lookup_persistent_gate_result(
                        self.run.r,
                        self.run.ctx,
                        &self.repo_key,
                        &check_hash,
                        &tc_hash,
                        &tree_hash,
                    )
                    .await
                    .is_some()
                    {
                        continue;
                    }
                }
                let caps = self.artifacts.required_capabilities_for_command(cmd);
                unique_caps.extend(caps.iter().cloned());
                command_caps.push((!cmd.ci_job.trim().is_empty(), caps));
            }
        }
        if unique_caps.is_empty() {
            return BTreeMap::new();
        }

        let mut env = HashMap::new();
        let mut networks = Vec::new();
        if let Some(te) = &self.run.c.turn_env
            && let Some((service_env, nets)) = te.service_env(self.run.ctx).await
        {
            env.extend(service_env);
            networks = nets;
        }
        let run_id = self.run.c.run.id;
        let caps: Vec<String> = unique_caps.into_iter().collect();
        let results = join_all(caps.iter().map(|cap| async {
            let res = self
                .probes
                .preflight_probe(self.run.r, self.run.ctx, run_id, cap, &env, &networks)
                .await;
            (cap.clone(), res)
        }))
        .await;
        let errors: BTreeMap<String, String> = results
            .into_iter()
            .filter_map(|(cap, res)| res.err().map(|err| (cap, err)))
            .collect();
        // A command CI runs that needs something this environment lacks is
        // deferred when it comes up, so none of its capabilities stop the
        // other commands; every other command's failures still do.
        let mut failed = BTreeMap::new();
        for (in_ci, caps) in &command_caps {
            if *in_ci && caps.iter().any(|cap| self.probes.is_unavailable(cap)) {
                continue;
            }
            for cap in caps {
                if let Some(err) = errors.get(cap) {
                    failed.insert(cap.clone(), err.clone());
                }
            }
        }
        failed
    }

    /// Records the short-circuited result of a Tier 2 command gate when
    /// pre-flight capability checks failed.
    async fn record_preflight_failure(
        &self,
        enabled: bool,
        id: &str,
        name: &str,
        cmds: &[CommandSpec],
        failed_caps: &BTreeMap<String, String>,
    ) {
        if !enabled {
            return;
        }
        let input = self.run.input;
        let src = self
            .resolved
            .category_src
            .get(id)
            .cloned()
            .unwrap_or_default();
        let matched = match_changed_commands(cmds, self.changed_paths);
        let cmd_label = match matched.as_slice() {
            [] => String::new(),
            [one] => {
                if one.run_where.eq_ignore_ascii_case("ci") {
                    if one.ci_job.is_empty() {
                        "where: ci".into()
                    } else {
                        format!("ci: {}", one.ci_job)
                    }
                } else {
                    one.run.clone()
                }
            }
            [first, ..] => format!("{} commands ({}, …)", matched.len(), first.name),
        };
        let check = async {
            if cmds.is_empty() {
                return GateResult {
                    status: STATUS_SKIPPED.into(),
                    outcome: OUTCOME_NOT_APPLICABLE.into(),
                    summary: format!("No {id} command configured or inferred for this repo"),
                    source: SOURCE_NONE.into(),
                    ..GateResult::default()
                };
            }
            if matched.is_empty() {
                return GateResult {
                    status: STATUS_SKIPPED.into(),
                    outcome: OUTCOME_NOT_APPLICABLE.into(),
                    summary: "No changed files matched when_changed filters".into(),
                    source: src.clone(),
                    ..GateResult::default()
                };
            }
            if input.draft && input.policy.is_draft_exempt() && id == GATE_TESTS {
                return GateResult {
                    status: STATUS_SKIPPED.into(),
                    outcome: OUTCOME_NOT_APPLICABLE.into(),
                    summary: "Draft PR exempt from full test run".into(),
                    source: src.clone(),
                    ..GateResult::default()
                };
            }
            super::pr_gates_v2::build_preflight_gate_result(
                &matched,
                self.artifacts.artifacts_map(),
                failed_caps,
                &src,
            )
        };
        self.run
            .run_check(id, name, 2, "verification", &src, &cmd_label, check)
            .await;
    }

    async fn record_preflight_skip(
        &self,
        id: &str,
        name: &str,
        source: &str,
        failed_caps: &BTreeMap<String, String>,
    ) {
        let summary = super::pr_gates_v2::format_preflight_skip_summary(failed_caps);
        self.run
            .run_check(id, name, 2, "verification", source, "", async move {
                GateResult {
                    status: STATUS_SKIPPED.into(),
                    outcome: OUTCOME_NOT_APPLICABLE.into(),
                    summary,
                    ..GateResult::default()
                }
            })
            .await;
    }

    /// A Tier 2 command-based gate, run in the credential-free workspace.
    async fn run_cmd_gate(
        &self,
        enabled: bool,
        id: &str,
        name: &str,
        cmds: &[CommandSpec],
        wait_lane: bool,
        done_lane: bool,
    ) {
        if !enabled {
            return;
        }
        let input = self.run.input;
        let src = self
            .resolved
            .category_src
            .get(id)
            .cloned()
            .unwrap_or_default();
        let matched = match_changed_commands(cmds, self.changed_paths);
        let cmd_label = match matched.as_slice() {
            [] => String::new(),
            [one] => {
                if one.run_where.eq_ignore_ascii_case("ci") {
                    if one.ci_job.is_empty() {
                        "where: ci".into()
                    } else {
                        format!("ci: {}", one.ci_job)
                    }
                } else {
                    one.run.clone()
                }
            }
            [first, ..] => format!("{} commands ({}, …)", matched.len(), first.name),
        };
        let check = async {
            if cmds.is_empty() {
                return GateResult {
                    status: STATUS_SKIPPED.into(),
                    outcome: OUTCOME_NOT_APPLICABLE.into(),
                    summary: format!("No {id} command configured or inferred for this repo"),
                    source: SOURCE_NONE.into(),
                    ..GateResult::default()
                };
            }
            if matched.is_empty() {
                return GateResult {
                    status: STATUS_SKIPPED.into(),
                    outcome: OUTCOME_NOT_APPLICABLE.into(),
                    summary: "No changed files matched when_changed filters".into(),
                    source: src.clone(),
                    ..GateResult::default()
                };
            }
            if input.draft && input.policy.is_draft_exempt() && id == GATE_TESTS {
                return GateResult {
                    status: STATUS_SKIPPED.into(),
                    outcome: OUTCOME_NOT_APPLICABLE.into(),
                    summary: "Draft PR exempt from full test run".into(),
                    source: src.clone(),
                    ..GateResult::default()
                };
            }
            let cache_key = pr_gate_tier2_command_key(
                &input.dir,
                &input.base_sha,
                &input.head_sha,
                id,
                &src,
                &matched,
                self.changed_paths,
            );
            if self.can_use_tier2_cache
                && let Some(cached) = self
                    .run
                    .c
                    .pr_gate_cache
                    .as_deref()
                    .and_then(|c| c.get(&cache_key))
            {
                return reused_tier2_result(&cached);
            }
            let affected = if id == GATE_TESTS {
                self.affected_tests().await
            } else {
                Vec::new()
            };
            let hooks = CmdGateHooks {
                t2: self,
                id,
                name,
                src: &src,
                cmd_label: &cmd_label,
                affected: &affected,
                wait_lane,
                done_lane,
            };
            let res = self
                .run
                .r
                .run_gate_commands(
                    self.run.ctx,
                    self.run.c,
                    self.verify_dir,
                    &matched,
                    self.changed_paths,
                    &affected,
                    &input.base_sha,
                    &input.head_sha,
                    &src,
                    &hooks,
                )
                .await;
            if self.can_store_tier2_cache && res.status == STATUS_PASSED && !cache_key.is_empty() {
                lock(&self.pending_cache).push((cache_key, res.clone()));
            }
            res
        };
        self.run
            .run_check(id, name, 2, "verification", &src, &cmd_label, check)
            .await;
    }

    async fn run_unwired_exports(&self) {
        let input = self.run.input;
        let cfg = &self.resolved.config;
        let check = async {
            let cache_key = pr_gate_tier2_unwired_key(
                &input.dir,
                &input.base_sha,
                &input.head_sha,
                &cfg.test_globs,
                &cfg.ignore_globs,
                self.changed_paths,
            );
            if self.can_use_tier2_cache
                && let Some(cached) = self
                    .run
                    .c
                    .pr_gate_cache
                    .as_deref()
                    .and_then(|c| c.get(&cache_key))
            {
                return reused_tier2_result(&cached);
            }
            let idx = match self.code_graph().await {
                Ok(idx) => idx,
                Err(err) => {
                    return GateResult {
                        status: STATUS_SKIPPED.into(),
                        summary: format!("Could not build code-graph index: {err}"),
                        ..GateResult::default()
                    };
                }
            };
            let res = idx.check_unwired_exports(cfg, &input.files);
            if self.can_store_tier2_cache && res.status == STATUS_PASSED && !cache_key.is_empty() {
                lock(&self.pending_cache).push((cache_key, res.clone()));
            }
            res
        };
        self.run
            .run_check(
                GATE_NO_UNWIRED_EXPORTS,
                "No dead / unwired exports",
                2,
                "verification",
                "codegraph",
                "",
                check,
            )
            .await;
    }
}

/// A reused command's result, the note shown beside it, and whether it came
/// from this turn's run_pr_gates.
pub(crate) struct CachedLookup {
    pub sub: SubcommandResult,
    pub note: String,
    pub from_run_tool: bool,
}

/// Exclusive execution guard for a single Tier 2 lane across concurrent gates.
pub(crate) struct LaneGuard(#[allow(dead_code)] Option<tokio::sync::OwnedMutexGuard<()>>);

/// What [`Runner::run_gate_commands`] calls back into.
pub(crate) trait GateCommandHooks: Send + Sync {
    fn lookup<'a>(&'a self, _cmd: &'a CommandSpec) -> BoxFuture<'a, Option<CachedLookup>> {
        Box::pin(async { None })
    }
    fn record_pass<'a>(
        &'a self,
        _cmd: &'a CommandSpec,
        _sub: &'a SubcommandResult,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }
    fn prepare_command<'a>(
        &'a self,
        _ctx: &'a Ctx,
        _cmd: &'a CommandSpec,
        _env: &'a HashMap<String, String>,
        _networks: &'a [String],
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
    /// Why `cmd` is deferred to CI instead of run here (a capability it needs
    /// is missing from this environment and its `ci_job` covers it).
    fn deferral_reason(&self, _cmd: &CommandSpec) -> Option<String> {
        None
    }
    fn default_cargo_jobs<'a>(
        &'a self,
        _env: &'a HashMap<String, String>,
    ) -> BoxFuture<'a, &'static str> {
        Box::pin(async { "1" })
    }
    /// Waits for `lane`'s build; false when `ctx` ended first.
    fn wait_lane<'a>(&'a self, _ctx: &'a Ctx, _lane: &'a str) -> BoxFuture<'a, bool> {
        Box::pin(async { true })
    }
    /// Acquires exclusive execution on `lane` across concurrent Tier 2 gates;
    /// `None` when `ctx` ended before the lock was acquired.
    fn acquire_lane<'a>(
        &'a self,
        _ctx: &'a Ctx,
        _lane: &'a str,
    ) -> BoxFuture<'a, Option<LaneGuard>> {
        Box::pin(async { Some(LaneGuard(None)) })
    }
    fn done_lane(&self, _lane: &str) {}
    fn on_progress(&self, _update: GateResult, _force_staging: bool) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

struct CmdGateHooks<'a> {
    t2: &'a Tier2<'a>,
    id: &'a str,
    name: &'a str,
    src: &'a str,
    cmd_label: &'a str,
    affected: &'a [String],
    wait_lane: bool,
    done_lane: bool,
}

impl GateCommandHooks for CmdGateHooks<'_> {
    fn lookup<'a>(&'a self, cmd: &'a CommandSpec) -> BoxFuture<'a, Option<CachedLookup>> {
        Box::pin(async move {
            let t2 = self.t2;
            let input = t2.run.input;
            if t2.can_use_command_history {
                let ck = pr_gate_single_command_key(
                    &t2.ws_key,
                    &input.dir,
                    &input.base_sha,
                    self.id,
                    self.src,
                    cmd,
                );
                if let Some(entry) = t2.run.r.pr_gate_hist.get(&ck) {
                    let cur_matched = filter_paths_for_globs(&cmd.when_changed, t2.changed_paths);
                    let cur_affected = if self.id == GATE_TESTS {
                        filter_paths_for_globs(&cmd.when_changed, self.affected)
                    } else {
                        Vec::new()
                    };
                    if entry.matched_paths == cur_matched && entry.affected_paths == cur_affected {
                        if entry.head_sha == input.head_sha {
                            let from_run = entry.from_run_tool && input.staging;
                            let note = if from_run {
                                "reused from run_pr_gates"
                            } else {
                                "reused"
                            };
                            return Some(CachedLookup {
                                sub: entry.sub,
                                note: note.into(),
                                from_run_tool: from_run,
                            });
                        }
                        // Cross-commit in-memory reuse is sound when when_changed
                        // bounds the command's inputs and nothing matching them
                        // changed since.
                        if !cmd.when_changed.is_empty()
                            && let Some(between) = t2
                                .diff_between_commits(&entry.head_sha, &input.head_sha)
                                .await
                            && !between.iter().any(|p| match_any_glob(&cmd.when_changed, p))
                        {
                            return Some(CachedLookup {
                                note: format!("reused from {}", short_gate_sha(&entry.head_sha)),
                                sub: entry.sub,
                                from_run_tool: false,
                            });
                        }
                    }
                }
            }

            if cmd.hermetic
                && t2.can_use_persistent_cache
                && !cmd.run.trim().is_empty()
                && let Some(entries) = t2.head_ls_tree().await
            {
                let check_hash = super::pr_gates_v2::compute_check_hash(self.id, cmd);
                let tc_hash = t2.toolchain_hash(&HashMap::new()).await;
                let tree_hash = super::pr_gates_v2::compute_input_tree_hash(&entries, cmd);
                if let Some(stored) = super::pr_gates_v2::lookup_persistent_gate_result(
                    t2.run.r,
                    t2.run.ctx,
                    &t2.repo_key,
                    &check_hash,
                    &tc_hash,
                    &tree_hash,
                )
                .await
                {
                    return Some(CachedLookup {
                        sub: SubcommandResult {
                            name: cmd.name.clone(),
                            command: cmd.run.clone(),
                            status: STATUS_PASSED.into(),
                            outcome: OUTCOME_PASS.into(),
                            duration_ms: stored.duration_ms,
                            ..SubcommandResult::default()
                        },
                        note: "reused — unchanged input tree".into(),
                        from_run_tool: false,
                    });
                }
            }
            None
        })
    }

    fn record_pass<'a>(
        &'a self,
        cmd: &'a CommandSpec,
        sub: &'a SubcommandResult,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let t2 = self.t2;
            let input = t2.run.input;
            if t2.can_store_command_history {
                let ck = pr_gate_single_command_key(
                    &t2.ws_key,
                    &input.dir,
                    &input.base_sha,
                    self.id,
                    self.src,
                    cmd,
                );
                if !ck.is_empty() {
                    let affected_paths = if self.id == GATE_TESTS {
                        filter_paths_for_globs(&cmd.when_changed, self.affected)
                    } else {
                        Vec::new()
                    };
                    let mut cached_sub = sub.clone();
                    cached_sub.retried = false;
                    let entry = CachedPrGateCmd {
                        head_sha: input.head_sha.clone(),
                        base_sha: input.base_sha.clone(),
                        dir: go_path_clean(&input.dir),
                        gate_id: self.id.into(),
                        source: self.src.into(),
                        cmd: cmd.clone(),
                        matched_paths: filter_paths_for_globs(&cmd.when_changed, t2.changed_paths),
                        affected_paths,
                        sub: cached_sub,
                        from_run_tool: !input.staging,
                    };
                    lock(&t2.pending_cmd_cache).push((ck, entry));
                }
            }

            if cmd.hermetic
                && t2.can_store_persistent_cache
                && !cmd.run.trim().is_empty()
                && let Some(entries) = t2.head_ls_tree().await
            {
                let check_hash = super::pr_gates_v2::compute_check_hash(self.id, cmd);
                let tc_hash = t2.toolchain_hash(&HashMap::new()).await;
                let tree_hash = super::pr_gates_v2::compute_input_tree_hash(&entries, cmd);
                let check_id = if cmd.id.is_empty() {
                    cmd.name.clone()
                } else {
                    cmd.id.clone()
                };
                lock(&t2.pending_db_results).push(
                    super::pr_gates_v2::PendingPersistentGateResult {
                        repo_key: t2.repo_key.clone(),
                        check_hash,
                        toolchain_hash: tc_hash,
                        tree_hash,
                        check_id,
                        summary: format!("{} passed", cmd.name),
                        duration_ms: sub.duration_ms,
                        runner_commit: t2.runner_commit.clone(),
                    },
                );
            }
        })
    }

    fn prepare_command<'a>(
        &'a self,
        ctx: &'a Ctx,
        cmd: &'a CommandSpec,
        env: &'a HashMap<String, String>,
        networks: &'a [String],
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            if cmd.needs.is_empty() {
                return Ok(());
            }
            let t2 = self.t2;
            let eval_ctx = t2.run.ctx;
            let run_id = t2.run.c.run.id;
            for need in &cmd.needs {
                if need.starts_with("artifact:") {
                    continue;
                }
                if ctx.is_cancelled() {
                    return Err("context canceled".into());
                }
                t2.probes
                    .probe(t2.run.r, eval_ctx, run_id, need, env, networks)
                    .await?;
            }
            let consumer_needs_mac = cmd.needs.iter().any(|n| n.eq_ignore_ascii_case("mac"));
            for need in &cmd.needs {
                let Some(art_id) = need.strip_prefix("artifact:") else {
                    continue;
                };
                if ctx.is_cancelled() {
                    return Err("context canceled".into());
                }
                let mem_mb = t2.guest_mem_mb(env).await;
                t2.artifacts
                    .ensure_artifact(
                        t2.run.r,
                        eval_ctx,
                        run_id,
                        &t2.probes,
                        art_id,
                        consumer_needs_mac,
                        mem_mb,
                        env,
                        networks,
                        |lane| t2.lane_lock(lane),
                    )
                    .await?;
            }
            Ok(())
        })
    }

    fn deferral_reason(&self, cmd: &CommandSpec) -> Option<String> {
        let caps = self.t2.artifacts.required_capabilities_for_command(cmd);
        self.t2.probes.deferral_reason(cmd, &caps)
    }

    fn default_cargo_jobs<'a>(
        &'a self,
        env: &'a HashMap<String, String>,
    ) -> BoxFuture<'a, &'static str> {
        Box::pin(async move {
            let mem_mb = self.t2.guest_mem_mb(env).await;
            super::pr_gates_v2::gate_cargo_jobs_for(self.id, mem_mb)
        })
    }

    fn wait_lane<'a>(&'a self, ctx: &'a Ctx, lane: &'a str) -> BoxFuture<'a, bool> {
        Box::pin(async move {
            if !self.wait_lane {
                return true;
            }
            let Some(sig) = self.t2.build_lanes.get(lane) else {
                return true;
            };
            tokio::select! {
                () = sig.cancelled() => true,
                () = ctx.cancel.cancelled() => false,
            }
        })
    }

    fn acquire_lane<'a>(&'a self, ctx: &'a Ctx, lane: &'a str) -> BoxFuture<'a, Option<LaneGuard>> {
        Box::pin(async move {
            let mu = self.t2.lane_lock(lane);
            tokio::select! {
                biased;
                () = ctx.cancel.cancelled() => None,
                guard = mu.lock_owned() => Some(LaneGuard(Some(guard))),
            }
        })
    }

    fn done_lane(&self, lane: &str) {
        if self.done_lane {
            self.t2.close_build_lane(lane);
        }
    }

    fn on_progress(&self, mut update: GateResult, force_staging: bool) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            update.id = self.id.into();
            update.name = self.name.into();
            update.tier = 2;
            update.category = "verification".into();
            update.blocking = true;
            if update.source.is_empty() {
                update.source = self.src.into();
            }
            if update.command.is_empty() {
                update.command = self.cmd_label.into();
            }
            self.t2.run.emit_progress(update, force_staging).await;
        })
    }
}

impl Runner {
    async fn execute_pr_gates(&self, ctx: &Ctx, c: &RunCtx, input: &PrGateExecInput<'_>) -> Report {
        let mut c = c.clone();
        if c.chat_id.is_nil() && !input.chat_id.is_nil() {
            c.chat_id = input.chat_id;
        }
        let c = &c;
        let mut report = Report::new_pending(
            &input.policy,
            &input.persona_name,
            &input.repo_url,
            &input.branch,
        );
        let runner_commit = super::pr_gates_v2::runner_build_commit(&self.cfg.version);
        report.runner_commit = runner_commit.clone();
        if is_commit(&input.head_sha) {
            report.head_sha = input.head_sha.clone();
        }
        let self_check = if input.staging {
            c.pr_gate_cache
                .as_deref()
                .and_then(|cache| cache.self_check(&input.branch))
        } else {
            None
        };
        if let Some(sc) = &self_check {
            report.self_check = Some(sc.summary.clone());
        }
        if !input.skip_reason.is_empty() {
            report.mark_gates_skipped(&input.skip_reason, &input.skipped_gate_ids);
        }
        let changed_paths: Vec<String> = input.files.iter().map(|f| f.path.clone()).collect();
        report.workflows_modified =
            input.workflows_modified || diff_modifies_workflows(&changed_paths);
        if !input.policy.any_enabled() {
            report.recount(true);
            return report;
        }
        report.config_modified = diff_modifies_gates_config(&changed_paths);

        // Resolve the 3-tier repo config:
        //   1. the per-repo override saved in Vesper;
        //   2. the checked-in .vesper/gates.yaml read from base_sha (never
        //      the untrusted PR head during staging; skipped for internal
        //      storage);
        //   3. commands inferred from the repo's manifests.
        let mut repo_override = RepoConfig::default();
        let mut repo_storage = STORAGE_UNSET;
        let mut repo_auto_push = false;
        if !input.user_id.is_nil()
            && !input.repo_url.is_empty()
            && let Ok(Some(pol)) = cancellable(ctx, async {
                get_repository_push_policy(&self.pool, input.user_id, &input.repo_url)
                    .await
                    .map_err(db)
            })
            .await
        {
            repo_override = parse_repo_config_json(&pol.gate_config);
            repo_storage = normalize_gate_storage(&pol.gate_storage);
            repo_auto_push = pol.auto_push;
        }

        let gates_files = [".vesper/gates.yaml", ".vesper/gates.yml"];
        let mut checked_in = RepoConfig::default();
        if repo_storage != STORAGE_INTERNAL {
            for p in gates_files {
                if let Some(raw) = input.sources.read_base_file(ctx, p).await {
                    match parse_yaml(&raw) {
                        Ok(cfg) => checked_in = cfg,
                        Err(err) => tracing::warn!(path = p, %err, "parse base gates.yaml"),
                    }
                    break;
                }
            }
        }
        // During a mid-turn run_pr_gates self-check only (never staging),
        // when base has no gates.yaml yet and the repo isn't internal-only,
        // a newly authored working-tree gates.yaml may be tested. Tier 2
        // results derived from it are never cached, so staging always
        // verifies strictly against base.
        let mut used_workdir_gates_yaml = false;
        if repo_storage != STORAGE_INTERNAL && !input.staging && checked_in.is_empty() {
            for p in gates_files {
                if let Some(raw) = input.sources.read_workdir_file(ctx, p).await {
                    match parse_yaml(&raw) {
                        Ok(cfg) => {
                            checked_in = cfg;
                            used_workdir_gates_yaml = true;
                        }
                        Err(err) => tracing::warn!(path = p, %err, "parse workdir gates.yaml"),
                    }
                    break;
                }
            }
        }

        let mut inferred = RepoConfig::default();
        let mut inferred_label = "inferred".to_string();
        let scan = input.sources.list_base_files(ctx).await;
        if !scan.is_empty() {
            let inf = crate::prgates::infer::infer(&scan);
            inferred_label = inf.inferred_source_label();
            inferred = inf.suggested_config;
        }

        let resolved = resolve(&repo_override, &checked_in, &inferred, &inferred_label);
        report.config_source = resolved.primary_source.clone();
        let config_modified = report.config_modified;
        let workflows_modified = report.workflows_modified;

        let run = GateRun {
            r: self,
            ctx,
            c,
            input,
            stage: if input.staging {
                "staging"
            } else {
                "self_check"
            },
            state: Mutex::new(ReportState {
                report,
                last_staging_push_update: None,
            }),
        };
        run.emit("started").await;

        let storage_violation = check_gate_storage_policy(repo_storage, &input.files);
        if let Some(v) = &storage_violation {
            run.with_report(|r| r.set_check(v.clone()));
            run.emit("check_done").await;
        }

        // Tier 1 gates.
        let primary = resolved.primary_source.as_str();
        if input.policy.pr_contract {
            run.run_check(
                GATE_PR_CONTRACT,
                "PR contract enforced",
                1,
                "structure",
                "persona",
                "",
                async {
                    if !input.staging
                        && input.title.trim().is_empty()
                        && input.body.trim().is_empty()
                    {
                        return GateResult {
                            status: STATUS_SKIPPED.into(),
                            summary:
                                "Pass title and body to run_pr_gates to pre-check the PR contract"
                                    .into(),
                            ..GateResult::default()
                        };
                    }
                    check_pr_contract(&input.policy, &input.title, &input.body, input.draft)
                },
            )
            .await;
        }
        let mut worktree_clean_checked = false;
        let mut worktree_clean = false;
        if input.policy.clean_worktree {
            let res = run
                .run_check(
                    GATE_CLEAN_WORKTREE,
                    "Clean worktree",
                    1,
                    "structure",
                    "git",
                    "git status --porcelain",
                    self.check_clean_worktree(ctx, c, &input.dir),
                )
                .await;
            worktree_clean_checked = true;
            worktree_clean = res.status == STATUS_PASSED;
        }
        if (input.policy.clean_worktree || input.policy.pr_contract)
            && let Some(fail_res) = check_base_is_current(
                input.head_contains_target_tip,
                &input.base_branch,
                &input.target_tip_sha,
            )
        {
            run.with_report(|r| r.base_not_current = true);
            run.run_check(
                GATE_BASE_IS_CURRENT,
                "Base branch is current",
                1,
                "structure",
                "git",
                "",
                async move { fail_res },
            )
            .await;
        }
        if input.policy.diff_budget {
            run.run_check(
                GATE_DIFF_BUDGET,
                "Diff size budget",
                1,
                "structure",
                primary,
                "",
                async {
                    check_diff_budget(&input.policy, &resolved.config, &input.files, input.draft)
                },
            )
            .await;
        }
        if input.policy.test_paired {
            run.run_check(
                GATE_TEST_PAIRED,
                "Test-paired code changes",
                1,
                "structure",
                primary,
                "",
                async { check_test_paired(&resolved.config, &input.files) },
            )
            .await;
        }
        let mut secrets_checked = false;
        let mut secrets_failed = false;
        if input.policy.no_secrets_and_patterns {
            let mut secrets_cfg = resolved.config.clone();
            if secrets_cfg.max_non_lfs_binary_bytes.is_none()
                && let Some(attrs) = input.sources.read_base_file(ctx, ".gitattributes").await
                && String::from_utf8_lossy(&attrs).lines().any(|line| {
                    let trimmed = line.trim();
                    !trimmed.starts_with('#')
                        && trimmed
                            .split_whitespace()
                            .skip(1)
                            .any(|attr| attr == "filter=lfs")
                })
            {
                secrets_cfg.max_non_lfs_binary_bytes =
                    Some(vesper_core::lfs::DEFAULT_MAX_NON_LFS_BINARY_BYTES);
            }
            let mut files_for_scan = input.files.clone();
            if secrets_cfg.max_non_lfs_binary_bytes.is_some() && is_commit(&input.head_sha) {
                for f in &mut files_for_scan {
                    if f.status != "deleted"
                        && f.binary
                        && !f.lfs_pointer
                        && f.size_bytes.is_none()
                    {
                        let spec = format!("{}:{}", input.head_sha, f.path);
                        if let Ok((out, _, 0)) = self
                            .git_cmd(
                                ctx,
                                &input.run_id.to_string(),
                                in_repository(&input.dir),
                                None,
                                256,
                                &["cat-file", "-s", &spec],
                            )
                            .await
                            && let Ok(sz) = String::from_utf8_lossy(&out).trim().parse::<u64>()
                        {
                            f.size_bytes = Some(sz);
                        }
                    }
                }
            }
            let res = run
                .run_check(
                    GATE_NO_SECRETS_AND_PATTERNS,
                    "No secrets or forbidden patterns",
                    1,
                    "security",
                    primary,
                    "",
                    async { check_secrets_and_patterns(&secrets_cfg, &files_for_scan) },
                )
                .await;
            secrets_checked = true;
            secrets_failed = res.status == STATUS_FAILED;
        }

        let p = &input.policy;
        let need_tier2 = p.build || p.lint || p.tests || p.codegen_sync || p.no_unwired_exports;

        // A failing blocking Tier 1 check already fails the run, so don't
        // spend minutes on Tier 2 subprocesses: settle every enabled Tier 2
        // row as skipped (none stays pending) and finish the report.
        let tier1_failed = run.with_report(|r| {
            r.checks
                .iter()
                .any(|ch| ch.blocking && ch.status == STATUS_FAILED)
        });
        if need_tier2 && tier1_failed {
            let tier2_gates = [
                (p.build, GATE_BUILD),
                (p.lint, GATE_LINT),
                (p.tests, GATE_TESTS),
                (p.no_unwired_exports, GATE_NO_UNWIRED_EXPORTS),
                (p.codegen_sync, GATE_CODEGEN_SYNC),
            ];
            for (_, id) in tier2_gates.into_iter().filter(|(enabled, _)| *enabled) {
                // Rows already settled (an explicit skip reason) keep theirs.
                let pending = run.with_report(|r| {
                    r.checks
                        .iter()
                        .find(|ch| ch.id == id)
                        .is_none_or(|ch| ch.status == STATUS_PENDING)
                });
                if !pending {
                    continue;
                }
                let d = crate::prgates::gate_descriptor(id);
                run.run_check(
                    id,
                    d.map_or(id, |d| d.name),
                    d.map_or(2, |d| d.tier),
                    d.map_or("", |d| d.category),
                    primary,
                    "",
                    async { tier1_failed_skip_result() },
                )
                .await;
            }
            let dirty = worktree_clean_checked && !worktree_clean;
            let unreusable = if used_workdir_gates_yaml || dirty {
                self_check_unreusable_reason(
                    need_tier2,
                    false,
                    used_workdir_gates_yaml,
                    dirty,
                    false,
                )
            } else {
                TIER1_FAILED_UNREUSABLE
            };
            return run.finish(self_check.as_ref(), unreusable).await;
        }

        // Tier 2 verifies the exact staged commit. When HEAD already matches
        // it (the common case), it runs in the checkout to keep warm caches;
        // if the workspace moved to another branch during the turn, a
        // temporary detached worktree at head_sha is verified instead.
        let mut verify_dir = input.dir.clone();
        if need_tier2 {
            let vm_deps = self.resolve_chat_vm_deps(ctx, &c.run).await;
            self.ensure_chat_nix_packages(ctx, &c.run, &vm_deps).await;
        }

        // Back committed work up as a draft PR BEFORE slow Tier 2 checks ONLY
        // during push staging of an explicit draft push request on auto-push
        // repos (never during in-turn run_pr_gates calls, and never if secrets
        // failed, gates.yaml was modified or violated, or workflows changed).
        if need_tier2
            && input.staging
            && input.draft
            && repo_auto_push
            && !config_modified
            && !workflows_modified
            && storage_violation.is_none()
            && valid_work_branch(&input.branch)
            && is_commit(&input.head_sha)
        {
            if !secrets_checked {
                secrets_failed = check_secrets_and_patterns(&resolved.config, &input.files).status
                    == STATUS_FAILED;
            }
            if !secrets_failed {
                self.backup_draft_pr_before_tier2(ctx, c, &run).await;
            }
        }
        let valid_shas = is_commit(&input.base_sha) && is_commit(&input.head_sha);
        let mut current_head = String::new();
        if need_tier2 && is_commit(&input.head_sha) {
            current_head = self
                .gate_git_line(
                    ctx,
                    c.run.id,
                    &input.dir,
                    &["rev-parse", "--verify", "-q", "HEAD"],
                )
                .await;
        }
        let mut worktree: Option<String> = None;
        if input.staging
            && need_tier2
            && is_commit(&input.head_sha)
            && !current_head.is_empty()
            && current_head != input.head_sha
        {
            match self
                .prepare_pr_gate_worktree(ctx, c.run.id, &input.dir, &input.head_sha)
                .await
            {
                Ok(wt) => {
                    verify_dir = wt.clone();
                    worktree = Some(wt);
                }
                Err(err) => tracing::warn!(
                    branch = %input.branch,
                    head = %input.head_sha,
                    %err,
                    "prepare detached pr gate worktree"
                ),
            }
        }

        // Clean executions of an exact verified commit with base-only config
        // may read and write the same-turn cache (run_pr_gates -> staging),
        // the cross-turn per-command cache, and persistent pr_gate_results.
        let (
            mut use_t2,
            mut store_t2,
            mut use_hist,
            mut store_hist,
            mut use_persist,
            mut store_persist,
        ) = (false, false, false, false, false, false);
        if need_tier2 && is_commit(&input.head_sha) && !used_workdir_gates_yaml {
            if verify_dir == input.dir && current_head == input.head_sha {
                if !worktree_clean_checked {
                    worktree_clean =
                        self.check_clean_worktree(ctx, c, &input.dir).await.status == STATUS_PASSED;
                    worktree_clean_checked = true;
                }
                if worktree_clean {
                    use_persist = true;
                    store_persist = true;
                    if valid_shas {
                        use_hist = true;
                        store_hist = true;
                        if c.pr_gate_cache.is_some() {
                            if input.staging {
                                use_t2 = true;
                            } else {
                                store_t2 = true;
                            }
                        }
                    }
                }
            } else if input.staging && worktree.is_some() {
                use_persist = true;
                store_persist = true;
            }
        }
        // Say up front why staging can't reuse the self-check, so the push
        // card never shows an unexplained full re-run.
        if input.staging
            && need_tier2
            && let Some(sc) = &self_check
        {
            let dirty_at_staging = worktree_clean_checked && !worktree_clean;
            let reason = staging_reuse_miss_reason(sc, &input.head_sha, use_t2, dirty_at_staging);
            if !reason.is_empty() {
                run.with_report(|r| r.reuse_miss_reason = reason);
                run.emit("running").await;
            }
        }

        let mut build_lanes = HashMap::new();
        if p.build {
            for cmd in match_changed_commands(&resolved.config.commands.build, &changed_paths) {
                if !cmd.run_where.eq_ignore_ascii_case("ci") {
                    build_lanes
                        .entry(crate::prgates::config::effective_lane(&cmd))
                        .or_insert_with(CancellationToken::new);
                }
            }
        }
        let ws_key = ws_id(&c.run);
        let repo_key = super::pr_gates_v2::compute_repo_key(&input.repo_url, &ws_key, &input.dir);
        let artifacts = super::pr_gates_v2::ArtifactManager::new(
            &resolved,
            repo_key.clone(),
            input.head_sha.clone(),
            verify_dir.clone(),
        );
        let t2 = Tier2 {
            run: &run,
            resolved: &resolved,
            changed_paths: &changed_paths,
            verify_dir: &verify_dir,
            ws_key,
            repo_key,
            runner_commit,
            can_use_tier2_cache: use_t2,
            can_store_tier2_cache: store_t2,
            can_use_command_history: use_hist,
            can_store_command_history: store_hist,
            can_use_persistent_cache: use_persist,
            can_store_persistent_cache: store_persist,
            pending_cache: Mutex::new(Vec::new()),
            pending_cmd_cache: Mutex::new(Vec::new()),
            pending_db_results: Mutex::new(Vec::new()),
            commit_diffs: tokio::sync::Mutex::new(HashMap::new()),
            code_graph: OnceCell::new(),
            affected_tests: OnceCell::new(),
            guest_mem_mb: OnceCell::new(),
            toolchain_hash: OnceCell::new(),
            head_ls_tree: OnceCell::new(),
            probes: super::pr_gates_v2::CapabilityProbes::default(),
            artifacts,
            build_lanes,
            lane_locks: Mutex::new(HashMap::new()),
        };

        // Pre-flight check declared `needs` capabilities before launching slow
        // Tier 2 pools so runs missing a required capability (such as `mac`
        // when VESPER_MACOS!=1, `test-db`, or `toolchain`) fail fast instead
        // of burning minutes on sibling pools first.
        let cmds = &resolved.config.commands;
        let preflight_failures = t2.preflight_capabilities(p).await;
        if !preflight_failures.is_empty() {
            t2.record_preflight_failure(
                p.build,
                GATE_BUILD,
                "Build / typecheck passes",
                &cmds.build,
                &preflight_failures,
            )
            .await;
            t2.record_preflight_failure(
                p.lint,
                GATE_LINT,
                "Lint & format clean",
                &cmds.lint,
                &preflight_failures,
            )
            .await;
            t2.record_preflight_failure(
                p.tests,
                GATE_TESTS,
                "Tests pass",
                &cmds.tests,
                &preflight_failures,
            )
            .await;
            if p.no_unwired_exports {
                t2.record_preflight_skip(
                    GATE_NO_UNWIRED_EXPORTS,
                    "No dead / unwired exports",
                    "codegraph",
                    &preflight_failures,
                )
                .await;
            }
            t2.record_preflight_failure(
                p.codegen_sync,
                GATE_CODEGEN_SYNC,
                "Codegen & lockfiles in sync",
                &cmds.codegen,
                &preflight_failures,
            )
            .await;
        } else {
            // Independent Tier 2 gates run concurrently: build, lint, tests
            // (waiting per lane for build) and unwired exports. Codegen sync runs
            // afterwards on its own: generators can mutate files in place.
            let build = async {
                if p.build {
                    t2.run_cmd_gate(
                        true,
                        GATE_BUILD,
                        "Build / typecheck passes",
                        &cmds.build,
                        false,
                        true,
                    )
                    .await;
                    t2.close_all_build_lanes();
                }
            };
            let lint = async {
                if p.lint {
                    t2.run_cmd_gate(
                        true,
                        GATE_LINT,
                        "Lint & format clean",
                        &cmds.lint,
                        false,
                        false,
                    )
                    .await;
                }
            };
            let tests = async {
                if p.tests {
                    t2.run_cmd_gate(true, GATE_TESTS, "Tests pass", &cmds.tests, true, false)
                        .await;
                }
            };
            let unwired = async {
                if p.no_unwired_exports {
                    t2.run_unwired_exports().await;
                }
            };
            tokio::join!(build, lint, tests, unwired);
            t2.run_cmd_gate(
                p.codegen_sync,
                GATE_CODEGEN_SYNC,
                "Codegen & lockfiles in sync",
                &cmds.codegen,
                false,
                false,
            )
            .await;
        }

        // Confirm HEAD didn't move and the worktree stayed clean while Tier
        // 2 ran before exposing results to staging and later turns.
        let pending_cache = std::mem::take(&mut *lock(&t2.pending_cache));
        let pending_cmds = std::mem::take(&mut *lock(&t2.pending_cmd_cache));
        let pending_db = std::mem::take(&mut *lock(&t2.pending_db_results));
        drop(t2);
        let mut moved_during_run = false;
        let has_pending_stores = (store_t2 && !pending_cache.is_empty())
            || (store_hist && !pending_cmds.is_empty())
            || (store_persist && !pending_db.is_empty());
        if has_pending_stores {
            if worktree.is_some() {
                if store_persist && !pending_db.is_empty() {
                    super::pr_gates_v2::flush_persistent_gate_results(self, ctx, &pending_db).await;
                }
            } else {
                let post_head = self
                    .gate_git_line(
                        ctx,
                        c.run.id,
                        &input.dir,
                        &["rev-parse", "--verify", "-q", "HEAD"],
                    )
                    .await;
                if post_head == input.head_sha
                    && self.check_clean_worktree(ctx, c, &input.dir).await.status == STATUS_PASSED
                {
                    if store_t2 && let Some(cache) = c.pr_gate_cache.as_deref() {
                        for (key, res) in pending_cache {
                            cache.put(&key, res);
                        }
                    }
                    if store_hist {
                        for (key, entry) in pending_cmds {
                            self.pr_gate_hist.put(&key, entry);
                        }
                    }
                    if store_persist && !pending_db.is_empty() {
                        super::pr_gates_v2::flush_persistent_gate_results(self, ctx, &pending_db)
                            .await;
                    }
                } else {
                    moved_during_run = true;
                }
            }
        }

        let report = run
            .finish(
                self_check.as_ref(),
                self_check_unreusable_reason(
                    need_tier2,
                    store_t2,
                    used_workdir_gates_yaml,
                    worktree_clean_checked && !worktree_clean,
                    moved_during_run,
                ),
            )
            .await;
        if let Some(wt) = worktree {
            self.cleanup_pr_gate_worktree(ctx, c.run.id, &input.dir, &wt)
                .await;
        }
        report
    }

    /// Pushes committed branch objects and opens (or fast-forwards) a draft
    /// PR before slow Tier 2 checks run, through the [`DraftPrBackup`]
    /// stand-in. Best-effort: failures are logged there and never abort
    /// the gates.
    async fn backup_draft_pr_before_tier2(&self, ctx: &Ctx, c: &RunCtx, run: &GateRun<'_>) {
        let Some(backup) = &self.draft_pr_backup else {
            return;
        };
        let input = run.input;
        let req = DraftBackupRequest {
            repo_url: input.repo_url.clone(),
            dir: input.dir.clone(),
            branch: input.branch.clone(),
            base_branch: input.base_branch.trim().to_string(),
            head_sha: input.head_sha.clone(),
            title: input.title.clone(),
            body: input.body.clone(),
            staging: input.staging,
            git_token: input.git_token.clone(),
        };
        let Some(pr) = backup.ensure_draft_pr(self, ctx, c, &req).await else {
            return;
        };
        if pr.url.is_empty() {
            return;
        }
        run.with_report(|r| {
            r.draft_pr_url = pr.url.clone();
            r.draft_pr_number = pr.number;
        });
        if let Some(id) = input.push_request_id {
            let n = i32::try_from(pr.number).unwrap_or_default();
            if let Err(err) = cancellable(ctx, async {
                set_push_request_draft_pr(&self.pool, id, Some(&pr.url), Some(n), Some(&pr.state))
                    .await
                    .map_err(db)
            })
            .await
            {
                tracing::warn!(%id, %err, "record draft backup PR on push request");
            }
        }
        if !input.chat_id.is_nil()
            && let Err(err) = cancellable(ctx, async {
                add_chat_work_branch(&self.pool, input.chat_id, &input.repo_url, &input.branch)
                    .await
                    .map_err(db)
            })
            .await
        {
            tracing::warn!(chat = %input.chat_id, branch = %input.branch, %err, "record work branch on draft backup");
        }
        run.emit("draft_backed_up").await;
    }

    /// A temporary detached worktree at `commit_sha` under
    /// `.vesper-run/pr-gate-worktrees/`, relative to the workspace root.
    async fn prepare_pr_gate_worktree(
        &self,
        ctx: &Ctx,
        run_id: Uuid,
        repo_dir: &str,
        commit_sha: &str,
    ) -> Result<String, String> {
        let short = Uuid::new_v4().to_string();
        let wt_rel = format!(
            ".vesper-run/pr-gate-worktrees/{}",
            short.get(..8).unwrap_or(&short)
        );
        let mut script = format!(
            "set -eu\nroot=\"$(pwd)\"\nwt=\"$root/\"{}\nmkdir -p \"$(dirname \"$wt\")\"\n",
            shell_quote(&wt_rel)
        );
        if !repo_dir.is_empty() && repo_dir != "." {
            script.push_str(&format!("cd {}\n", shell_quote(repo_dir)));
        }
        script.push_str(&format!(
            "git worktree prune >/dev/null 2>&1 || true\ngit worktree add --detach -q \"$wt\" {}\n",
            shell_quote(commit_sha)
        ));
        if let Err(err) = self
            .run_script(
                ctx,
                run_id,
                "vesper-pr-gate-wt-add",
                &script,
                &HashMap::new(),
            )
            .await
        {
            let msg = err.to_string();
            return Err(format!(
                "create detached worktree: {}",
                last_line(&msg, Some(&msg))
            ));
        }
        Ok(wt_rel)
    }

    /// Removes a worktree [`Runner::prepare_pr_gate_worktree`] made, within
    /// 30 seconds whether or not `ctx` ended.
    async fn cleanup_pr_gate_worktree(
        &self,
        ctx: &Ctx,
        run_id: Uuid,
        repo_dir: &str,
        wt_rel: &str,
    ) {
        let q_repo = shell_quote(repo_dir);
        let in_repo = !repo_dir.is_empty() && repo_dir != ".";
        let mut script = format!("root=\"$(pwd)\"\nwt=\"$root/\"{}\n", shell_quote(wt_rel));
        if in_repo {
            script.push_str(&format!(
                "(cd {q_repo} && git worktree remove --force \"$wt\" >/dev/null 2>&1 || true)\n"
            ));
        } else {
            script.push_str("git worktree remove --force \"$wt\" >/dev/null 2>&1 || true\n");
        }
        script.push_str("rm -rf \"$wt\"\n");
        if in_repo {
            script.push_str(&format!(
                "(cd {q_repo} && git worktree prune >/dev/null 2>&1 || true)\n"
            ));
        } else {
            script.push_str("git worktree prune >/dev/null 2>&1 || true\n");
        }
        let cctx = ctx.without_cancel();
        let r = tokio::time::timeout(
            Duration::from_secs(30),
            self.run_script(
                &cctx,
                run_id,
                "vesper-pr-gate-wt-rm",
                &script,
                &HashMap::new(),
            ),
        )
        .await;
        if let Ok(Err(err)) = r {
            tracing::debug!(dir = wt_rel, %err, "cleanup pr gate worktree");
        }
    }

    /// The clean-worktree gate: fails on uncommitted or untracked files
    /// outside Vesper's own directories.
    async fn check_clean_worktree(&self, ctx: &Ctx, c: &RunCtx, dir: &str) -> GateResult {
        let out = match self
            .git_cmd(
                ctx,
                &c.run.id.to_string(),
                in_repository(dir),
                None,
                64 << 10,
                &["status", "--porcelain", "-uall"],
            )
            .await
        {
            Ok((out, _, 0)) => out,
            _ => {
                return GateResult {
                    status: STATUS_SKIPPED.into(),
                    summary: "Could not inspect git working tree status".into(),
                    ..GateResult::default()
                };
            }
        };
        let text = String::from_utf8_lossy(&out);
        let mut dirty = Vec::new();
        for raw in text.trim_end_matches('\n').split('\n') {
            if raw.len() < 4 {
                continue;
            }
            let p = raw.get(3..).unwrap_or_default().trim().trim_matches('"');
            if p.is_empty()
                || p.starts_with(".vesper-run/")
                || p == ".vesper-run"
                || p.starts_with(".lazyagents/")
                || p == ".lazyagents"
                || (raw.starts_with("??") && is_generated_rules_file(p))
            {
                continue;
            }
            dirty.push(format!("{} {p}", raw.get(..2).unwrap_or_default().trim()));
        }
        if !dirty.is_empty() {
            let mut shown: Vec<String> = dirty.iter().take(12).cloned().collect();
            if dirty.len() > 12 {
                shown.push(format!("... and {} more", dirty.len() - 12));
            }
            return GateResult {
                status: STATUS_FAILED.into(),
                summary: format!(
                    "{} uncommitted or untracked file(s) left in checkout",
                    dirty.len()
                ),
                detail: shown.join("\n"),
                ..GateResult::default()
            };
        }
        GateResult {
            status: STATUS_PASSED.into(),
            summary: "Working tree clean (no uncommitted edits or stray files)".into(),
            ..GateResult::default()
        }
    }

    /// Runs a gate's commands, lanes concurrently and each lane's commands
    /// in order, stopping every lane at the first failure. Commands the
    /// hooks find cached aren't run again.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn run_gate_commands(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        checkout_dir: &str,
        cmds: &[CommandSpec],
        changed_paths: &[String],
        affected_test_files: &[String],
        base_sha: &str,
        head_sha: &str,
        source: &str,
        hooks: &dyn GateCommandHooks,
    ) -> GateResult {
        // Credential-free environment, with the turn's test-service
        // endpoints (e.g. TEST_DATABASE_URL, DOCKER_HOST) and networks so
        // database tests run as they do in the turn and in CI.
        let mut env = HashMap::new();
        let mut networks = Vec::new();
        if let Some(te) = &c.turn_env
            && let Some((service_env, nets)) = te.service_env(ctx).await
        {
            env.extend(service_env);
            networks = nets;
        }
        env.insert("VESPER_RUN_ID".into(), c.run.id.to_string());
        env.insert("VESPER_CHANGED_FILES".into(), changed_paths.join("\n"));
        if !affected_test_files.is_empty() {
            env.insert(
                "VESPER_AFFECTED_TEST_FILES".into(),
                affected_test_files.join("\n"),
            );
        }
        env.insert("VESPER_BASE_SHA".into(), base_sha.into());
        env.insert("VESPER_HEAD_SHA".into(), head_sha.into());
        env.insert("CARGO_INCREMENTAL".into(), "0".into());
        let cargo_jobs = hooks.default_cargo_jobs(&env).await;
        env.insert("CARGO_BUILD_JOBS".into(), cargo_jobs.into());

        let gate_start = Utc::now();
        let mut subcmds: Vec<SubcommandResult> = Vec::with_capacity(cmds.len());
        let mut reused_notes = vec![String::new(); cmds.len()];
        let mut reused_count = 0;
        let mut deferred_count = 0;
        let mut all_from_run_tool = true;
        let mut lane_order: Vec<String> = Vec::new();
        let mut lane_indices: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, cmd) in cmds.iter().enumerate() {
            if cmd.run_where.eq_ignore_ascii_case("ci") {
                let ci_label = if cmd.ci_job.is_empty() {
                    "where: ci".into()
                } else {
                    format!("ci: {}", cmd.ci_job)
                };
                subcmds.push(SubcommandResult {
                    name: cmd.name.clone(),
                    command: ci_label,
                    status: STATUS_SKIPPED.into(),
                    outcome: OUTCOME_DEFERRED.into(),
                    ..SubcommandResult::default()
                });
                if let Some(n) = reused_notes.get_mut(i) {
                    *n = "deferred to CI".into();
                }
                deferred_count += 1;
                continue;
            }
            if let Some(hit) = hooks.lookup(cmd).await {
                let mut sub = hit.sub;
                sub.name = cmd.name.clone();
                sub.command = cmd.run.clone();
                sub.status = STATUS_PASSED.into();
                if sub.outcome.is_empty() {
                    sub.outcome = OUTCOME_PASS.into();
                }
                sub.active_detail.clear();
                subcmds.push(sub);
                if let Some(n) = reused_notes.get_mut(i) {
                    *n = hit.note;
                }
                reused_count += 1;
                if !hit.from_run_tool {
                    all_from_run_tool = false;
                }
                continue;
            }
            if let Some(reason) = hooks.deferral_reason(cmd) {
                subcmds.push(SubcommandResult {
                    name: cmd.name.clone(),
                    command: format!("ci: {}", cmd.ci_job.trim()),
                    status: STATUS_SKIPPED.into(),
                    outcome: OUTCOME_DEFERRED.into(),
                    ..SubcommandResult::default()
                });
                if let Some(n) = reused_notes.get_mut(i) {
                    *n = format!("deferred to CI: {reason}");
                }
                deferred_count += 1;
                continue;
            }
            subcmds.push(SubcommandResult {
                name: cmd.name.clone(),
                command: cmd.run.clone(),
                status: STATUS_PENDING.into(),
                ..SubcommandResult::default()
            });
            let lane = crate::prgates::config::effective_lane(cmd);
            if !lane_indices.contains_key(&lane) {
                lane_order.push(lane.clone());
            }
            lane_indices.entry(lane).or_default().push(i);
        }

        if deferred_count == cmds.len() {
            for cmd in cmds {
                hooks.done_lane(&crate::prgates::config::effective_lane(cmd));
            }
            let names: Vec<&str> = cmds.iter().map(|c| c.name.as_str()).collect();
            return GateResult {
                status: STATUS_SKIPPED.into(),
                outcome: OUTCOME_DEFERRED.into(),
                summary: format!("Deferred to GitHub CI ({})", names.join(", ")),
                source: source.into(),
                started_at: Some(gate_start),
                last_output_at: Some(gate_start),
                subcommands: subcmds,
                ..GateResult::default()
            };
        }

        if reused_count + deferred_count == cmds.len() {
            for cmd in cmds {
                hooks.done_lane(&crate::prgates::config::effective_lane(cmd));
            }
            let tag = if all_from_run_tool {
                "(reused from run_pr_gates)"
            } else {
                "(reused — unchanged inputs)"
            };
            let summary = if deferred_count == 0 {
                let names: Vec<&str> = cmds.iter().map(|c| c.name.as_str()).collect();
                format!(
                    "{}/{} passed ({}) {tag}",
                    cmds.len(),
                    cmds.len(),
                    names.join(", ")
                )
            } else {
                let labels: Vec<String> = cmds
                    .iter()
                    .zip(&reused_notes)
                    .map(|(c, note)| {
                        if note.is_empty() {
                            c.name.clone()
                        } else {
                            format!("{} [{note}]", c.name)
                        }
                    })
                    .collect();
                format!(
                    "{}/{} passed, {} deferred to CI ({}) {tag}",
                    reused_count,
                    reused_count,
                    deferred_count,
                    labels.join(", ")
                )
            };
            return GateResult {
                status: STATUS_PASSED.into(),
                outcome: OUTCOME_PASS.into(),
                summary,
                source: source.into(),
                started_at: Some(gate_start),
                last_output_at: Some(gate_start),
                subcommands: subcmds,
                reused: true,
                ..GateResult::default()
            };
        }

        // Signal lanes whose commands were all satisfied from cache or deferred.
        for cmd in cmds {
            let lane = crate::prgates::config::effective_lane(cmd);
            if lane_indices.get(&lane).is_none_or(Vec::is_empty) {
                hooks.done_lane(&lane);
            }
        }

        let gate_ctx = ctx.child();
        let state = Mutex::new(CmdState {
            subcmds,
            last_out: gate_start,
            first_fail: None,
        });
        let run = CmdRun {
            r: self,
            ctx,
            gate_ctx: &gate_ctx,
            run_id: c.run.id,
            checkout_dir,
            cmds,
            env: &env,
            networks: &networks,
            source,
            gate_start,
            hooks,
            state: &state,
        };
        join_all(lane_order.iter().map(|lane| {
            let idxs = lane_indices.get(lane).cloned().unwrap_or_default();
            run.run_lane(lane, idxs)
        }))
        .await;
        gate_ctx.cancel.cancel();

        let st = state.into_inner().unwrap_or_else(|e| e.into_inner());
        if let Some(mut fail) = st.first_fail {
            fail.subcommands = st.subcmds;
            fail.last_output_at = Some(st.last_out);
            return fail;
        }
        let any_retried = st.subcmds.iter().any(|s| s.retried);
        let passed: Vec<String> = cmds
            .iter()
            .zip(&reused_notes)
            .map(|(cmd, note)| {
                if note.is_empty() {
                    cmd.name.clone()
                } else {
                    format!("{} [{note}]", cmd.name)
                }
            })
            .collect();
        let local_total = cmds.len().saturating_sub(deferred_count);
        let summary = if deferred_count == 0 {
            format!(
                "{}/{} passed ({})",
                passed.len(),
                cmds.len(),
                passed.join(", ")
            )
        } else {
            format!(
                "{}/{} passed, {} deferred to CI ({})",
                local_total,
                local_total,
                deferred_count,
                passed.join(", ")
            )
        };
        GateResult {
            status: STATUS_PASSED.into(),
            outcome: OUTCOME_PASS.into(),
            retried: any_retried,
            summary,
            source: source.into(),
            started_at: Some(gate_start),
            last_output_at: Some(st.last_out),
            subcommands: st.subcmds,
            ..GateResult::default()
        }
    }

    /// Runs a gate script with a timeout, returning
    /// `(redacted_output, exit_code, timed_out, err_msg)` so v2 classification
    /// can distinguish exit codes, timeouts, and OOM/infra errors.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn run_gate_script_streaming_v2(
        &self,
        ctx: &Ctx,
        run_id: Uuid,
        name: &str,
        script: &str,
        env: &HashMap<String, String>,
        networks: &[String],
        timeout: Duration,
        on_line: Option<LineFn>,
    ) -> (String, Option<i32>, bool, Option<String>) {
        let sctx = ctx.child();
        let expired = Arc::new(AtomicBool::new(false));
        let timer = {
            let (cancel, expired) = (sctx.cancel.clone(), Arc::clone(&expired));
            tokio::spawn(async move {
                tokio::time::sleep(timeout).await;
                expired.store(true, Ordering::SeqCst);
                cancel.cancel();
            })
        };
        let r = self
            .run_gate_script_in(&sctx, run_id, name, script, env, networks, on_line)
            .await;
        timer.abort();
        let timed_out = expired.load(Ordering::SeqCst) && !ctx.is_cancelled();
        let (output, code, err) = match r {
            Ok(v) => v,
            Err(err) => {
                if timed_out {
                    return (
                        String::new(),
                        None,
                        true,
                        Some(format!("timed out after {}", go_duration(timeout))),
                    );
                }
                return (String::new(), None, false, Some(err));
            }
        };
        if timed_out {
            let exit_code = (code >= 0).then_some(code);
            return (
                output,
                exit_code,
                true,
                Some(format!("timed out after {}", go_duration(timeout))),
            );
        }
        if let Some(err) = err {
            let exit_code = (code > 0).then_some(code);
            return (output, exit_code, false, Some(err));
        }
        if code != 0 {
            let exit_code = (code >= 0).then_some(code);
            return (output, exit_code, false, Some(format!("exit {code}")));
        }
        (output, Some(0), false, None)
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_gate_script_in(
        &self,
        ctx: &Ctx,
        run_id: Uuid,
        name: &str,
        script: &str,
        env: &HashMap<String, String>,
        networks: &[String],
        on_line: Option<LineFn>,
    ) -> Result<(String, i32, Option<String>), String> {
        let id = run_id.to_string();
        self.backend
            .ensure_workspace(&ctx.cancel, &id)
            .await
            .map_err(|e| e.to_string())?;
        let mut run_env = env.clone();
        if run_env.get("VESPER_RUN_ID").is_none_or(String::is_empty) && !run_id.is_nil() {
            run_env.insert("VESPER_RUN_ID".into(), id.clone());
        }
        let short = Uuid::new_v4().to_string();
        let spec = ExecSpec {
            name: format!("{name}-{}", short.get(..8).unwrap_or(&short)),
            argv: vec!["sh".into(), "-c".into(), script.into()],
            env: run_env.clone(),
            networks: networks.to_vec(),
            ..Default::default()
        };
        let proc = self
            .backend
            .start(&ctx.cancel, &id, spec)
            .await
            .map_err(|e| e.to_string())?;
        let (output, code, err) = capture_process_streaming(ctx, proc.as_ref(), on_line).await;
        Ok((redact(&output, &run_env), code, err))
    }

    /// Reads manifest, CI and gates.yaml files from the checkout in one
    /// credential-free script call.
    async fn scan_repo_gate_files_in_workdir(
        &self,
        ctx: &Ctx,
        run_id: Uuid,
        dir: &str,
    ) -> Option<BTreeMap<String, Vec<u8>>> {
        self.scan_specific_files_in_workdir(ctx, run_id, dir, CANDIDATE_GLOBS)
            .await
    }

    async fn scan_specific_files_in_workdir(
        &self,
        ctx: &Ctx,
        run_id: Uuid,
        dir: &str,
        globs: &[&str],
    ) -> Option<BTreeMap<String, Vec<u8>>> {
        let globs_json = serde_json::to_string(globs).unwrap_or_else(|_| "[]".into());
        let py = format!(
            "import glob, json
files, total = {{}}, 0
for pattern in {globs_json}:
    for p in sorted(glob.glob(pattern)):
        if p in files or len(files) >= {PR_GATE_MAX_SCAN_FILES}:
            continue
        try:
            b = open(p, 'rb').read({})
        except OSError:
            continue
        if len(b) > {PR_GATE_MAX_FILE_BYTES} or total + len(b) > {PR_GATE_MAX_TOTAL_BYTES}:
            continue
        files[p] = b.decode('utf-8', 'replace')
        total += len(b)
print(json.dumps(files, separators=(',', ':')), flush=True)
",
            PR_GATE_MAX_FILE_BYTES + 1
        );
        let mut script = String::new();
        if !dir.is_empty() && dir != "." {
            script.push_str(&format!("cd {}\n", shell_quote(dir)));
        }
        script.push_str(&format!("python3 -c {}\n", shell_quote(&py)));
        let out = self
            .run_script(ctx, run_id, "vesper-pr-gate-scan", &script, &HashMap::new())
            .await
            .ok()?;
        let last = out.trim().split('\n').next_back()?;
        let raw: BTreeMap<String, String> = serde_json::from_str(last).ok()?;
        Some(raw.into_iter().map(|(k, v)| (k, v.into_bytes())).collect())
    }
}

struct CmdState {
    subcmds: Vec<SubcommandResult>,
    last_out: DateTime<Utc>,
    first_fail: Option<GateResult>,
}

/// One [`Runner::run_gate_commands`] call's shared state.
struct CmdRun<'a> {
    r: &'a Runner,
    ctx: &'a Ctx,
    gate_ctx: &'a Ctx,
    run_id: Uuid,
    checkout_dir: &'a str,
    cmds: &'a [CommandSpec],
    env: &'a HashMap<String, String>,
    networks: &'a [String],
    source: &'a str,
    gate_start: DateTime<Utc>,
    hooks: &'a dyn GateCommandHooks,
    state: &'a Mutex<CmdState>,
}

impl CmdRun<'_> {
    async fn run_lane(&self, lane: &str, idxs: Vec<usize>) {
        if self.hooks.wait_lane(self.gate_ctx, lane).await {
            for idx in idxs {
                if self.gate_ctx.is_cancelled() {
                    break;
                }
                if !self.run_one(lane, idx).await && self.gate_ctx.is_cancelled() {
                    break;
                }
            }
        }
        self.hooks.done_lane(lane);
    }

    async fn push_live(
        &self,
        i: usize,
        tracker: &LiveCommandTracker,
        cmd_start: DateTime<Utc>,
        force: bool,
    ) {
        let Some(cmd) = self.cmds.get(i) else { return };
        let snap = tracker.snapshot(PR_GATE_LIVE_TAIL_MAX_LINES);
        let (subs, last_at) = {
            let mut st = lock(self.state);
            if let Some(sub) = st.subcmds.get_mut(i) {
                sub.duration_ms = since_ms(cmd_start);
                sub.progress_label = snap.progress_label.clone();
                sub.progress_done = snap.progress_done;
                sub.progress_total = snap.progress_total;
                sub.active_detail = snap.active_detail.clone();
            }
            if snap.last_output_at > st.last_out {
                st.last_out = snap.last_output_at;
            }
            (st.subcmds.clone(), st.last_out)
        };
        self.hooks
            .on_progress(
                GateResult {
                    status: STATUS_RUNNING.into(),
                    command: cmd.run.clone(),
                    source: self.source.into(),
                    duration_ms: since_ms(self.gate_start),
                    started_at: Some(self.gate_start),
                    last_output_at: Some(last_at),
                    progress_label: snap.progress_label,
                    progress_done: snap.progress_done,
                    progress_total: snap.progress_total,
                    active_detail: snap.active_detail,
                    tail_lines: snap.tail_lines,
                    tail_total_lines: snap.tail_total_lines,
                    subcommands: subs,
                    ..GateResult::default()
                },
                force,
            )
            .await;
    }

    /// Runs command `i`; false when it failed or was cancelled.
    async fn run_one(&self, lane: &str, i: usize) -> bool {
        let Some(cmd) = self.cmds.get(i) else {
            return false;
        };
        let cmd_start = Utc::now();
        if let Some(sub) = lock(self.state).subcmds.get_mut(i) {
            sub.status = STATUS_RUNNING.into();
        }

        // Probe declared `needs` and prepare shared `artifact:*` outputs BEFORE
        // acquiring this command's own lane lock so lock nesting depth stays 1.
        if !cmd.needs.is_empty()
            && let Err(probe_err) = self
                .hooks
                .prepare_command(self.gate_ctx, cmd, self.env, self.networks)
                .await
        {
            let mut st = lock(self.state);
            let last_out = st.last_out;
            let has_fail = st.first_fail.is_some();
            if let Some(sub) = st.subcmds.get_mut(i) {
                sub.duration_ms = since_ms(cmd_start);
                sub.active_detail.clear();
                if has_fail && self.gate_ctx.is_cancelled() && !self.ctx.is_cancelled() {
                    sub.status = STATUS_SKIPPED.into();
                    sub.outcome = OUTCOME_NOT_APPLICABLE.into();
                    return false;
                }
                sub.status = STATUS_FAILED.into();
                sub.outcome = OUTCOME_ERROR.into();
                sub.cause_code = "probe_failed".into();
            }
            if !has_fail {
                st.first_fail = Some(GateResult {
                    status: STATUS_FAILED.into(),
                    outcome: OUTCOME_ERROR.into(),
                    cause_code: "probe_failed".into(),
                    summary: format!("{} could not run ({probe_err})", cmd.name),
                    detail: probe_err,
                    command: cmd.run.clone(),
                    source: self.source.into(),
                    started_at: Some(self.gate_start),
                    last_output_at: Some(last_out),
                    ..GateResult::default()
                });
            }
            drop(st);
            // Do NOT cancel sibling pools on an infrastructure probe error: healthy
            // lanes (e.g. linux-rust) should finish verifying code and surface any
            // real `OUTCOME_FAIL` (which takes precedence over `OUTCOME_ERROR`).
            return false;
        }

        let Some(_lane_guard) = self.hooks.acquire_lane(self.gate_ctx, lane).await else {
            let mut st = lock(self.state);
            if st.first_fail.is_some()
                && !self.ctx.is_cancelled()
                && let Some(sub) = st.subcmds.get_mut(i)
            {
                sub.status = STATUS_SKIPPED.into();
                sub.outcome = OUTCOME_NOT_APPLICABLE.into();
            }
            return false;
        };
        if self.gate_ctx.is_cancelled() {
            let mut st = lock(self.state);
            if st.first_fail.is_some()
                && !self.ctx.is_cancelled()
                && let Some(sub) = st.subcmds.get_mut(i)
            {
                sub.status = STATUS_SKIPPED.into();
                sub.outcome = OUTCOME_NOT_APPLICABLE.into();
            }
            return false;
        }

        let timeout = if cmd.timeout_seconds > 0 {
            cmd.timeout_seconds
        } else {
            DEFAULT_COMMAND_TIMEOUT_S
        };
        let timeout = Duration::from_secs(u64::try_from(timeout).unwrap_or(0));
        let mut work_dir = self.checkout_dir.to_string();
        if !cmd.dir.is_empty() {
            work_dir = if work_dir.is_empty() || work_dir == "." {
                cmd.dir.clone()
            } else {
                go_path_clean(&format!("{work_dir}/{}", cmd.dir))
            };
        }
        let script = crate::prgates::changed_only::gate_script(&work_dir, &cmd.run, shell_quote);

        let tracker = Arc::new(LiveCommandTracker::new(self.env.clone()));
        self.push_live(i, &tracker, cmd_start, true).await;

        let mut already_retried = false;
        let (out, exit_code, timed_out, err) = loop {
            let retry_env_owned;
            let attempt_env = if already_retried {
                let mut e = self.env.clone();
                e.insert("CARGO_BUILD_JOBS".into(), "1".into());
                retry_env_owned = e;
                &retry_env_owned
            } else {
                self.env
            };
            let stop = CancellationToken::new();
            let on_line: LineFn = {
                let t = Arc::clone(&tracker);
                Arc::new(move |line: &str| t.observe_line(line))
            };
            let run = async {
                let r = self
                    .r
                    .run_gate_script_streaming_v2(
                        self.gate_ctx,
                        self.run_id,
                        "vesper-pr-gate",
                        &script,
                        attempt_env,
                        self.networks,
                        timeout,
                        Some(on_line),
                    )
                    .await;
                stop.cancel();
                r
            };
            let ticker = async {
                let start = tokio::time::Instant::now() + PR_GATE_LIVE_PROGRESS_INTERVAL;
                let mut tk = tokio::time::interval_at(start, PR_GATE_LIVE_PROGRESS_INTERVAL);
                loop {
                    tokio::select! {
                        () = stop.cancelled() => return,
                        () = self.gate_ctx.cancel.cancelled() => return,
                        _ = tk.tick() => {
                            if tracker.consume_dirty() {
                                self.push_live(i, &tracker, cmd_start, false).await;
                            }
                        }
                    }
                }
            };
            let (res, ()) = tokio::join!(run, ticker);
            if let Some(ref err_str) = res.3
                && !already_retried
                && !self.ctx.is_cancelled()
                && !self.gate_ctx.is_cancelled()
            {
                let oom_killed = err_str.contains("out of memory: killed at the")
                    || res.0.contains("out of memory: killed at the");
                let signal = if !res.2 {
                    match res.1 {
                        Some(code) if (129..=159).contains(&code) => Some(code - 128),
                        _ if err_str.contains("signal: killed") => Some(9),
                        _ => None,
                    }
                } else {
                    None
                };
                let (outcome, cause_code) = classify_command_failure(
                    res.1,
                    signal,
                    res.2,
                    oom_killed,
                    &res.0,
                    Some(err_str.as_str()),
                );
                if outcome == OUTCOME_ERROR
                    && matches!(
                        cause_code,
                        "oom_or_signal" | "lock_timeout" | "timeout" | "infra_fault"
                    )
                {
                    already_retried = true;
                    continue;
                }
            }
            break res;
        };
        drop(_lane_guard);

        let final_snap = tracker.snapshot(0);
        let passed_sub;
        let subs;
        let last_at;
        {
            let mut st = lock(self.state);
            if final_snap.last_output_at > st.last_out {
                st.last_out = final_snap.last_output_at;
            }
            let last_out = st.last_out;
            let has_fail = st.first_fail.is_some();
            let Some(sub) = st.subcmds.get_mut(i) else {
                return false;
            };
            sub.duration_ms = since_ms(cmd_start);
            sub.progress_label = final_snap.progress_label;
            sub.progress_done = final_snap.progress_done;
            sub.progress_total = final_snap.progress_total;
            sub.active_detail.clear();
            if let Some(err) = err {
                if has_fail
                    && !timed_out
                    && self.gate_ctx.is_cancelled()
                    && !self.ctx.is_cancelled()
                {
                    // Cancelled because a sibling lane failed first.
                    sub.status = STATUS_SKIPPED.into();
                    sub.outcome = OUTCOME_NOT_APPLICABLE.into();
                    return false;
                }
                let oom_killed = err.contains("out of memory: killed at the")
                    || out.contains("out of memory: killed at the");
                let signal = if !timed_out {
                    match exit_code {
                        Some(code) if (129..=159).contains(&code) => Some(code - 128),
                        _ if err.contains("signal: killed") => Some(9),
                        _ => None,
                    }
                } else {
                    None
                };
                let (outcome, cause_code) = classify_command_failure(
                    exit_code,
                    signal,
                    timed_out,
                    oom_killed,
                    &out,
                    Some(&err),
                );
                sub.status = STATUS_FAILED.into();
                sub.outcome = outcome.into();
                sub.cause_code = cause_code.into();
                sub.exit_code = exit_code;
                sub.signal = signal;
                sub.timed_out = timed_out;
                sub.retried = already_retried;

                let detail =
                    super::pr_gates_v2::format_failure_detail(&out, &err, PR_GATE_OUTPUT_TAIL_SIZE);
                let reason_line = if super::pr_gates_v2::is_plain_exit_err(&err) {
                    last_line(&out, Some(&err))
                } else {
                    last_line(&err, Some(&err))
                };
                // Genuine code failures (`OUTCOME_FAIL`) take priority over
                // infrastructure faults (`OUTCOME_ERROR`) if two lanes fail concurrently.
                let replace_fail = match &st.first_fail {
                    None => true,
                    Some(existing) => existing.outcome == OUTCOME_ERROR && outcome == OUTCOME_FAIL,
                };
                if replace_fail {
                    st.first_fail = Some(GateResult {
                        status: STATUS_FAILED.into(),
                        outcome: outcome.into(),
                        cause_code: cause_code.into(),
                        exit_code,
                        signal,
                        timed_out,
                        retried: already_retried,
                        summary: format!("{} failed ({reason_line})", cmd.name),
                        detail,
                        command: cmd.run.clone(),
                        source: self.source.into(),
                        started_at: Some(self.gate_start),
                        last_output_at: Some(last_out),
                        ..GateResult::default()
                    });
                }
                drop(st);
                if outcome != OUTCOME_ERROR {
                    self.gate_ctx.cancel.cancel();
                }
                return false;
            }
            sub.status = STATUS_PASSED.into();
            sub.outcome = OUTCOME_PASS.into();
            sub.retried = already_retried;
            passed_sub = sub.clone();
            subs = st.subcmds.clone();
            last_at = st.last_out;
        }
        self.hooks.record_pass(cmd, &passed_sub).await;
        if self.cmds.len() > 1 {
            self.hooks
                .on_progress(
                    GateResult {
                        status: STATUS_RUNNING.into(),
                        command: cmd.run.clone(),
                        source: self.source.into(),
                        duration_ms: since_ms(self.gate_start),
                        started_at: Some(self.gate_start),
                        last_output_at: Some(last_at),
                        subcommands: subs,
                        ..GateResult::default()
                    },
                    true,
                )
                .await;
        }
        true
    }
}

// ---------------------------------------------------------------------------
// Pure helpers

/// Why a self-check whose Tier 2 was skipped after a Tier 1 failure can't be
/// reused by staging.
pub const TIER1_FAILED_UNREUSABLE: &str =
    "run_pr_gates skipped slow gates because a Tier 1 check failed";

/// The result recorded for each enabled Tier 2 gate when a blocking Tier 1
/// check failed and Tier 2 was short-circuited.
pub fn tier1_failed_skip_result() -> GateResult {
    GateResult {
        status: STATUS_SKIPPED.into(),
        outcome: OUTCOME_NOT_APPLICABLE.into(),
        summary: "Skipped — fix failing Tier 1 check(s) first".into(),
        ..GateResult::default()
    }
}

/// Why a run_pr_gates pass left nothing for staging to reuse, or "" when its
/// passing Tier 2 results were cached.
pub fn self_check_unreusable_reason(
    need_tier2: bool,
    cached: bool,
    workdir_gates_yaml: bool,
    dirty: bool,
    moved: bool,
) -> &'static str {
    if !need_tier2 {
        ""
    } else if workdir_gates_yaml {
        "run_pr_gates used an uncommitted .vesper/gates.yaml"
    } else if dirty {
        "worktree had uncommitted changes during run_pr_gates"
    } else if moved {
        "HEAD or the worktree changed while run_pr_gates was running"
    } else if !cached {
        "run_pr_gates didn't verify the checked-out commit"
    } else {
        ""
    }
}

/// Why staging can't reuse a same-turn self-check's slow gates, or "" when
/// it can or there's nothing to reuse.
pub fn staging_reuse_miss_reason(
    rec: &SelfCheckRecord,
    head_sha: &str,
    can_use_cache: bool,
    dirty_at_staging: bool,
) -> String {
    if !rec.summary.passed_tier2() {
        return String::new();
    }
    if rec.summary.head_sha != head_sha {
        format!(
            "HEAD moved {} → {} after run_pr_gates",
            short_gate_sha(&rec.summary.head_sha),
            short_gate_sha(head_sha)
        )
    } else if !rec.unreusable.is_empty() {
        rec.unreusable.clone()
    } else if dirty_at_staging {
        "worktree had uncommitted changes at staging".into()
    } else if !can_use_cache {
        "staging verified a separate checkout of this commit".into()
    } else {
        String::new()
    }
}

/// Catches a slow gate that passed in the self-check but ran again at
/// staging for a reason the up-front checks didn't foresee.
pub fn unexplained_tier2_rerun(report: &Report, self_check: &SelfCheck) -> String {
    for ch in &report.checks {
        if ch.tier != 2 || ch.reused || (ch.status != STATUS_PASSED && ch.status != STATUS_FAILED) {
            continue;
        }
        if self_check
            .gate(&ch.id)
            .is_some_and(|g| g.status == STATUS_PASSED)
        {
            return "gate commands or changed files differ from run_pr_gates".into();
        }
    }
    String::new()
}

/// The diff view the gates check of each code change.
pub fn code_changes_to_diff_files(changes: &[CodeChange]) -> Vec<DiffFile> {
    changes
        .iter()
        .map(|ch| DiffFile {
            path: ch.path.clone(),
            status: ch.status.clone(),
            additions: ch.additions,
            deletions: ch.deletions,
            patch: ch.patch.clone().unwrap_or_default(),
            binary: ch.binary,
            lfs_pointer: ch.lfs.is_some(),
            lfs_size_bytes: ch.lfs.as_ref().map(|l| l.size),
            size_bytes: ch.size_bytes,
        })
        .collect()
}

/// Manifest and CI files matching [`CANDIDATE_GLOBS`] read straight from
/// the base commit (never the untrusted PR head during staging).
async fn scan_repo_gate_files_at_commit(
    ctx: &Ctx,
    base: &dyn PushGateBase,
) -> BTreeMap<String, Vec<u8>> {
    let mut candidates = Vec::new();
    for p in base.list_base_paths(ctx).await {
        let t = p.trim();
        let norm = t.strip_prefix("./").unwrap_or(t);
        if norm.is_empty() || !match_any_glob(CANDIDATE_GLOBS, norm) {
            continue;
        }
        candidates.push(norm.to_string());
        if candidates.len() >= PR_GATE_MAX_SCAN_FILES {
            break;
        }
    }
    if candidates.is_empty() {
        candidates = [
            ".vesper/gates.yaml",
            ".vesper/gates.yml",
            "go.mod",
            "package.json",
            "pnpm-lock.yaml",
            "yarn.lock",
            "bun.lock",
            "bun.lockb",
            "Package.swift",
            "Cargo.toml",
            "pyproject.toml",
            "pytest.ini",
            "Makefile",
        ]
        .map(str::to_string)
        .to_vec();
    }
    let mut out = BTreeMap::new();
    let mut total = 0;
    for p in candidates {
        if out.contains_key(&p) {
            continue;
        }
        if let Some(b) = base.read_base_file(ctx, &p).await
            && b.len() <= PR_GATE_MAX_FILE_BYTES
            && total + b.len() <= PR_GATE_MAX_TOTAL_BYTES
        {
            total += b.len();
            out.insert(p, b);
        }
    }
    out
}

pub fn split_non_empty_lines(raw: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(raw)
        .split('\n')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// A gate report as a `pr_gates` lifecycle event payload.
pub fn pr_gate_event_payload(
    report: &Report,
    phase: &str,
    include_tail: bool,
) -> Map<String, Value> {
    let checks: Vec<Value> = report
        .checks
        .iter()
        .map(|ch| {
            let mut item = Map::new();
            item.insert("id".into(), json!(ch.id));
            item.insert("name".into(), json!(ch.name));
            item.insert("tier".into(), json!(ch.tier));
            item.insert("category".into(), json!(ch.category));
            item.insert("status".into(), json!(ch.status));
            item.insert("blocking".into(), json!(ch.blocking));
            let mut put = |k: &str, v: Value| {
                item.insert(k.into(), v);
            };
            if !ch.summary.is_empty() {
                put("summary", json!(ch.summary));
            }
            if !ch.detail.is_empty() {
                put("detail", json!(clip_tail(&ch.detail, 1200)));
            }
            if !ch.command.is_empty() {
                put("command", json!(ch.command));
            }
            if !ch.source.is_empty() {
                put("source", json!(ch.source));
            }
            if ch.duration_ms > 0 {
                put("duration_ms", json!(ch.duration_ms));
            }
            if let Some(t) = ch.started_at {
                put("started_at", json!(rfc3339_nano(t)));
            }
            if let Some(t) = ch.last_output_at {
                put("last_output_at", json!(rfc3339_nano(t)));
            }
            if !ch.progress_label.is_empty() {
                put("progress_label", json!(ch.progress_label));
            }
            if ch.progress_done > 0 {
                put("progress_done", json!(ch.progress_done));
            }
            if ch.progress_total > 0 {
                put("progress_total", json!(ch.progress_total));
            }
            if !ch.active_detail.is_empty() {
                put("active_detail", json!(ch.active_detail));
            }
            if include_tail && !ch.tail_lines.is_empty() {
                put("tail_lines", json!(ch.tail_lines));
            }
            if include_tail && ch.tail_total_lines > 0 {
                put("tail_total_lines", json!(ch.tail_total_lines));
            }
            if ch.reused {
                put("reused", json!(true));
            }
            if !ch.outcome.is_empty() {
                put("outcome", json!(ch.outcome));
            }
            if !ch.cause_code.is_empty() {
                put("cause_code", json!(ch.cause_code));
            }
            if let Some(code) = ch.exit_code {
                put("exit_code", json!(code));
            }
            if let Some(sig) = ch.signal {
                put("signal", json!(sig));
            }
            if ch.timed_out {
                put("timed_out", json!(true));
            }
            if ch.retried {
                put("retried", json!(true));
            }
            if !ch.subcommands.is_empty() {
                let subs: Vec<Value> = ch
                    .subcommands
                    .iter()
                    .map(|sc| {
                        let mut sm = Map::new();
                        sm.insert("name".into(), json!(sc.name));
                        sm.insert("status".into(), json!(sc.status));
                        if !sc.command.is_empty() {
                            sm.insert("command".into(), json!(sc.command));
                        }
                        if sc.duration_ms > 0 {
                            sm.insert("duration_ms".into(), json!(sc.duration_ms));
                        }
                        if !sc.progress_label.is_empty() {
                            sm.insert("progress_label".into(), json!(sc.progress_label));
                        }
                        if sc.progress_done > 0 {
                            sm.insert("progress_done".into(), json!(sc.progress_done));
                        }
                        if sc.progress_total > 0 {
                            sm.insert("progress_total".into(), json!(sc.progress_total));
                        }
                        if !sc.active_detail.is_empty() {
                            sm.insert("active_detail".into(), json!(sc.active_detail));
                        }
                        if !sc.outcome.is_empty() {
                            sm.insert("outcome".into(), json!(sc.outcome));
                        }
                        if !sc.cause_code.is_empty() {
                            sm.insert("cause_code".into(), json!(sc.cause_code));
                        }
                        if let Some(code) = sc.exit_code {
                            sm.insert("exit_code".into(), json!(code));
                        }
                        if let Some(sig) = sc.signal {
                            sm.insert("signal".into(), json!(sig));
                        }
                        if sc.timed_out {
                            sm.insert("timed_out".into(), json!(true));
                        }
                        if sc.retried {
                            sm.insert("retried".into(), json!(true));
                        }
                        Value::Object(sm)
                    })
                    .collect();
                put("subcommands", Value::Array(subs));
            }
            Value::Object(item)
        })
        .collect();
    let mut payload = Map::new();
    for (k, v) in [
        ("state", json!("pr_gates")),
        ("phase", json!(phase)),
        ("status", json!(report.status)),
        ("preset", json!(report.preset)),
        ("persona_name", json!(report.persona_name)),
        ("repository", json!(report.repository)),
        ("branch", json!(report.branch)),
        ("config_source", json!(report.config_source)),
        ("config_modified", json!(report.config_modified)),
        ("duration_ms", json!(report.duration_ms)),
        ("passed_count", json!(report.passed_count)),
        ("failed_count", json!(report.failed_count)),
        ("skipped_count", json!(report.skipped_count)),
        ("running_count", json!(report.running_count)),
        ("total_count", json!(report.total_count)),
        ("checks", Value::Array(checks)),
    ] {
        payload.insert(k.into(), v);
    }
    if !report.head_sha.is_empty() {
        payload.insert("head_sha".into(), json!(report.head_sha));
    }
    if !report.verdict.is_empty() {
        payload.insert("verdict".into(), json!(report.verdict));
    }
    if report.error_count > 0 {
        payload.insert("error_count".into(), json!(report.error_count));
    }
    if report.deferred_count > 0 {
        payload.insert("deferred_count".into(), json!(report.deferred_count));
    }
    if !report.runner_commit.is_empty() {
        payload.insert("runner_commit".into(), json!(report.runner_commit));
    }
    if report.base_not_current {
        payload.insert("base_not_current".into(), json!(true));
    }
    if !report.draft_pr_url.is_empty() {
        payload.insert("draft_pr_url".into(), json!(report.draft_pr_url));
    }
    if report.draft_pr_number > 0 {
        payload.insert("draft_pr_number".into(), json!(report.draft_pr_number));
    }
    if report.remediation_attempt > 0 {
        payload.insert(
            "remediation_attempt".into(),
            json!(report.remediation_attempt),
        );
    }
    if report.max_remediation_attempts > 0 {
        payload.insert(
            "max_remediation_attempts".into(),
            json!(report.max_remediation_attempts),
        );
    }
    payload
}

fn decode_report(raw: Option<&Value>) -> Option<Report> {
    match raw {
        None | Some(Value::Null) => None,
        Some(v) => serde_json::from_value(v.clone()).ok(),
    }
}

/// The person's request to skip the gates recorded on a push request's gate
/// report, or "" when they weren't skipped.
pub fn push_request_skip_reason(raw: Option<&Value>) -> String {
    let Some(rep) = decode_report(raw).filter(|r| r.gates_skipped) else {
        return String::new();
    };
    let reason = clip_skip_reason(&rep.skip_reason);
    if reason.is_empty() {
        "The person asked to skip the PR quality gates.".into()
    } else {
        reason
    }
}

/// Whether a gate report keeps a push from shipping by itself: skipped
/// gates, `.vesper/gates.yaml` or workflow changes, or a blocking failure.
pub fn gate_report_blocks_auto_ship(raw: Option<&Value>) -> bool {
    let Some(rep) = decode_report(raw) else {
        return false;
    };
    // Skipped gates never auto-ship: the person approves the push on the
    // card. Neither do workflow changes, which run on GitHub once the
    // branch exists.
    if rep.config_modified || rep.gates_skipped || rep.workflows_modified {
        return true;
    }
    rep.status == STATUS_FAILED && rep.block_auto_push
}

/// How many consecutive pr_gate_remediation turns end the newest-first
/// `triggers`.
fn count_remediations(triggers: &[String]) -> i32 {
    triggers
        .iter()
        .take_while(|t| *t == TRIGGER_PR_GATE_REMEDIATION)
        .count()
        .try_into()
        .unwrap_or(i32::MAX)
}

/// An automatic pr_gate_remediation turn to start: its input message, the
/// attempt it is and the persona's cap on attempts.
#[derive(Debug, Clone, PartialEq)]
pub struct PrGateRemediation {
    pub prompt: String,
    pub attempt: i32,
    pub max_attempts: i32,
}

/// Whether a pending push request staged this
/// turn should start a bounded automatic remediation turn, respecting
/// persona settings, tamper protection and coordinator token budgets.
pub async fn plan_pr_gate_remediation(
    conn: &mut PgConnection,
    chat: &ChatSession,
    run: &Run,
    turn: &RunTurn,
    staged_pushes: &[PushRequest],
) -> Result<Option<PrGateRemediation>, AppError> {
    if staged_pushes.is_empty() {
        return Ok(None);
    }
    if chat.parent_coordinator_chat_id.is_some()
        && let Some(cap) = chat.token_budget_cap
    {
        let total = chat_total_tokens(&mut *conn, chat.id)
            .await
            .map_err(db)?
            .unwrap_or_default();
        if total >= cap {
            return Ok(None);
        }
    }
    let triggers = recent_run_turn_triggers(&mut *conn, run.id, turn.seq)
        .await
        .map_err(db)?;
    let next_attempt = i64::from(count_remediations(&triggers)) + 1;
    let space_policy = chat_space_of(conn, chat)
        .await?
        .map(|sp| parse_policy(&sp.pr_gates))
        .unwrap_or_else(|| preset_policy(PRESET_OFF));
    let fallback = chat_speaker_id(chat);
    let mut policies: HashMap<Uuid, Policy> = HashMap::new();
    let mut targets = Vec::new();
    let mut max_attempts = 0;
    for pr in staged_pushes {
        if pr.state != "pending" {
            continue;
        }
        let Some(rep) = decode_report(pr.gate_report.as_ref()) else {
            continue;
        };
        if !can_auto_remediate(&rep) {
            continue;
        }
        let persona_pol = match pr.persona_id.or(fallback) {
            Some(pid) => match policies.get(&pid) {
                Some(p) => p.clone(),
                None => {
                    let p = match get_persona(&mut *conn, pid, chat.workspace_id, chat.created_by)
                        .await
                    {
                        Ok(Some(persona)) => parse_policy(&persona.pr_gates),
                        _ => preset_policy(PRESET_OFF),
                    };
                    policies.insert(pid, p.clone());
                    p
                }
            },
            None => preset_policy(PRESET_OFF),
        };
        let pol = Policy::merge_floor(&space_policy, &persona_pol);
        if !pol.any_enabled() || !pol.auto_remediates() {
            continue;
        }
        let cap = pol.effective_max_remediation_attempts();
        if next_attempt > cap {
            continue;
        }
        if max_attempts == 0 || cap < max_attempts {
            max_attempts = cap;
        }
        targets.push(RemediationTarget {
            repository: pr.repo_url.clone(),
            branch: pr.branch.clone(),
            title: pr.title.clone(),
            draft: pr.draft,
            report: rep,
        });
    }
    if targets.is_empty() {
        return Ok(None);
    }
    let Ok(prompt) = format_remediation_prompt(&targets, next_attempt, max_attempts, true) else {
        return Ok(None);
    };
    Ok(Some(PrGateRemediation {
        prompt,
        attempt: i32::try_from(next_attempt).unwrap_or(i32::MAX),
        max_attempts: i32::try_from(max_attempts).unwrap_or(i32::MAX),
    }))
}

#[cfg(test)]
#[path = "pr_gates_tests.rs"]
mod tests;
