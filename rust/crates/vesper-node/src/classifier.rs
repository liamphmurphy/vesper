//! Node-side warm sidecar session pool for `host_approval_mode = "auto"`.
//!
//! Runs tool-less (`OPTION_NO_TOOLS = "true"`, no MCP, unconditional deny
//! `check_tool`) classifier turns inside an empty scratch directory on a lane
//! completely independent of turn `slot_limit`.
//!
//! Per-call clean context across all four registered harnesses:
//! - **Codex** (`codex app-server`): calls `reset_context()` (`thread/start`)
//!   before each reused call.
//! - **Antigravity** (`agy acp --stdio`): calls `reset_context()`
//!   (`session/new`) before each reused call.
//! - **Local** (`vesper local-harness --stdio`): calls `reset_context()`
//!   (`stateless: true`) before each reused call.
//! - **Claude Code**: `supports_clean_reset() == false`, so each call pops a
//!   pre-warmed **0-turn standby** process, runs exactly one classification
//!   turn, immediately closes & drops it, and replenishes a fresh 0-turn
//!   standby asynchronously in the background.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sha2::{Digest as _, Sha256};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;
use vesper_harness::agentdef::{OPTION_NO_TOOLS, Resolved};
use vesper_harness::core::{Turn, Workspace};
use vesper_harness::registry;
use vesper_harness::session::{
    PersistentSession, PolicyDecision, SessionCallbacks, SessionIo,
};
use vesper_node_proto::{ClassifyToolRequest, ClassifyToolResult, PreparedCredentialBundle};

use crate::credentials::ZeroizingCredentialGuard;
use crate::error::NodeError;
use crate::executor::ProcessTurnExecutorConfig;
use crate::instant::SessionGuard;
use crate::sandbox::{configure_agent_command, kill_group_remnants};

/// How long an idle warm or standby classifier process stays alive.
const CLASSIFIER_IDLE_TTL: Duration = Duration::from_secs(120);
/// Maximum cached warm/standby entries across `(harness, credentials)` keys.
const CLASSIFIER_POOL_CAPACITY: usize = 6;
/// Hard ceiling on a single classification timeout on the node.
const MAX_CLASSIFIER_TIMEOUT: Duration = Duration::from_secs(10);
/// Default classification timeout when `timeout_ms` is unset.
const DEFAULT_CLASSIFIER_TIMEOUT: Duration = Duration::from_secs(7);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct PoolKey {
    harness: String,
    model: String,
    effort: String,
    cred_hash: [u8; 32],
}

struct ClassifierChild(tokio::process::Child);

impl SessionGuard for ClassifierChild {
    fn alive(&mut self) -> bool {
        matches!(self.0.try_wait(), Ok(None))
    }
}

impl Drop for ClassifierChild {
    fn drop(&mut self) {
        kill_group_remnants(self.0.id());
    }
}

struct WarmClassifier {
    session: Box<dyn PersistentSession>,
    guard: Box<dyn SessionGuard>,
    _creds: Option<ZeroizingCredentialGuard>,
    _scratch: tempfile::TempDir,
    parked: Instant,
    /// `true` for harnesses that support `reset_context()` (Codex, Antigravity, Local);
    /// `false` for 0-turn standby processes (Claude Code) which must be discarded after 1 turn.
    reusable_after_turn: bool,
    /// Number of turns already executed on this process (0 for a fresh standby).
    turns_run: usize,
}

impl WarmClassifier {
    fn is_usable(&mut self) -> bool {
        self.parked.elapsed() < CLASSIFIER_IDLE_TTL
            && self.session.alive()
            && self.guard.alive()
            && (self.reusable_after_turn || self.turns_run == 0)
    }
}

/// Thread-safe warm session pool for sidecar tool safety classification.
#[derive(Default, Clone)]
pub struct ClassifierSessionPool(Arc<Mutex<HashMap<PoolKey, WarmClassifier>>>);

impl std::fmt::Debug for ClassifierSessionPool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ClassifierSessionPool")
    }
}

impl ClassifierSessionPool {
    /// Drops all idle warm/standby classifier processes (called on node disconnect).
    pub fn clear(&self) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    fn take(&self, key: &PoolKey) -> Option<WarmClassifier> {
        let mut map = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        map.retain(|_, v| v.parked.elapsed() < CLASSIFIER_IDLE_TTL);
        map.remove(key).filter(|_| true).and_then(|mut entry| {
            if entry.is_usable() {
                Some(entry)
            } else {
                None
            }
        })
    }

    fn park(&self, key: PoolKey, mut entry: WarmClassifier) {
        if !entry.reusable_after_turn && entry.turns_run > 0 {
            return;
        }
        entry.parked = Instant::now();
        let mut map = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        map.retain(|_, v| v.parked.elapsed() < CLASSIFIER_IDLE_TTL);
        if map.len() >= CLASSIFIER_POOL_CAPACITY
            && let Some(oldest) = map
                .iter()
                .min_by_key(|(_, v)| v.parked)
                .map(|(k, _)| k.clone())
        {
            map.remove(&oldest);
        }
        map.insert(key, entry);
    }

    /// Executes one sidecar classification request with guaranteed clean context
    /// and zero tool access.
    pub async fn classify(
        &self,
        cfg: &ProcessTurnExecutorConfig,
        req: ClassifyToolRequest,
        cancel: CancellationToken,
    ) -> ClassifyToolResult {
        let timeout = if req.timeout_ms == 0 {
            DEFAULT_CLASSIFIER_TIMEOUT
        } else {
            Duration::from_millis(req.timeout_ms).min(MAX_CLASSIFIER_TIMEOUT)
        };
        let call_cancel = cancel.child_token();
        let fut = self.classify_inner(cfg, &req, call_cancel.clone());
        match tokio::time::timeout(timeout, fut).await {
            Ok(Ok((response_text, model_used))) => ClassifyToolResult {
                request_id: req.request_id,
                ok: true,
                response_text,
                model_used,
                error: None,
            },
            Ok(Err(err)) => ClassifyToolResult {
                request_id: req.request_id,
                ok: false,
                response_text: String::new(),
                model_used: req.model,
                error: Some(err.to_string()),
            },
            Err(_) => {
                call_cancel.cancel();
                ClassifyToolResult {
                    request_id: req.request_id,
                    ok: false,
                    response_text: String::new(),
                    model_used: req.model,
                    error: Some("tool classifier timed out".to_owned()),
                }
            }
        }
    }

    async fn classify_inner(
        &self,
        cfg: &ProcessTurnExecutorConfig,
        req: &ClassifyToolRequest,
        cancel: CancellationToken,
    ) -> Result<(String, String), NodeError> {
        let harness = req.harness.trim();
        let adapter = registry::for_name(harness)
            .map_err(|e| NodeError::InvalidInput(format!("unknown classifier harness: {e}")))?;
        let driver = adapter.as_persistent().ok_or_else(|| {
            NodeError::InvalidInput(format!(
                "harness {harness} does not support persistent classifier sessions"
            ))
        })?;

        let key = PoolKey {
            harness: harness.to_owned(),
            model: req.model.trim().to_owned(),
            effort: req.effort.trim().to_owned(),
            cred_hash: credentials_fingerprint(&req.credentials),
        };

        let turn = build_classifier_turn(req);

        // Try reusing a warm session (Codex/Agy/Local with reset_context, or
        // Claude 0-turn pre-warmed standby).
        let mut entry = if let Some(mut warm) = self.take(&key) {
            if warm.turns_run > 0 {
                if warm.reusable_after_turn {
                    match warm.session.reset_context(cancel.clone(), &turn).await {
                        Ok(()) => Some(warm),
                        Err(_) => {
                            let _ = warm.session.close().await;
                            None
                        }
                    }
                } else {
                    let _ = warm.session.close().await;
                    None
                }
            } else {
                Some(warm)
            }
        } else {
            None
        };

        if entry.is_none() {
            entry = Some(
                spawn_classifier_session(cfg, driver, req, &turn, cancel.clone()).await?,
            );
        }
        let mut warm = entry.ok_or_else(|| NodeError::Protocol("classifier session missing".into()))?;

        if adapter.capabilities().live_selection {
            let _ = warm
                .session
                .prepare_model(cancel.clone(), &turn.spec)
                .await;
        }

        let cb = deny_all_callbacks();
        let turn_res = warm.session.run_turn(cancel.clone(), &turn, cb).await;
        warm.turns_run += 1;

        let reusable = warm.reusable_after_turn;
        let alive = warm.session.alive() && warm.guard.alive();
        match turn_res {
            Ok(res) => {
                if reusable && alive {
                    self.park(key, warm);
                } else {
                    let _ = warm.session.close().await;
                    drop(warm);
                    // Pre-warm a fresh 0-turn standby in the background for
                    // harnesses like Claude Code so the next call skips boot.
                    if !reusable {
                        self.spawn_standby_replenish(cfg.clone(), req.clone(), key);
                    }
                }
                if res.is_error {
                    let msg = if res.error.trim().is_empty() {
                        "classifier turn returned an error".to_owned()
                    } else {
                        res.error
                    };
                    return Err(NodeError::Protocol(msg));
                }
                let model_used = req.model.clone();
                Ok((res.final_text, model_used))
            }
            Err(err) => {
                let _ = warm.session.close().await;
                Err(NodeError::Protocol(format!("classifier turn failed: {err}")))
            }
        }
    }

    fn spawn_standby_replenish(
        &self,
        cfg: ProcessTurnExecutorConfig,
        req: ClassifyToolRequest,
        key: PoolKey,
    ) {
        let pool = self.clone();
        tokio::spawn(async move {
            // Skip if another standby was already parked meanwhile.
            let already_present = pool
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains_key(&key);
            if already_present {
                return;
            }
            let Ok(adapter) = registry::for_name(req.harness.trim()) else {
                return;
            };
            let Some(driver) = adapter.as_persistent() else {
                return;
            };
            let turn = build_classifier_turn(&req);
            let cancel = CancellationToken::new();
            let opened = tokio::time::timeout(
                Duration::from_secs(10),
                spawn_classifier_session(&cfg, driver, &req, &turn, cancel),
            )
            .await;
            if let Ok(Ok(standby)) = opened {
                pool.park(key, standby);
            }
        });
    }
}

fn build_classifier_turn(req: &ClassifyToolRequest) -> Turn {
    let mut harness_options = BTreeMap::new();
    harness_options.insert(OPTION_NO_TOOLS.to_owned(), "true".to_owned());
    if !req.effort.trim().is_empty() {
        harness_options.insert("effort".to_owned(), req.effort.trim().to_owned());
    }
    let spec = Resolved {
        harness: req.harness.trim().to_owned(),
        model: req.model.trim().to_owned(),
        harness_options,
        ..Resolved::default()
    };
    Turn {
        spec,
        prompt: req.user_prompt.clone(),
        session_id: String::new(),
        images: Vec::new(),
        system_append: req.system_prompt.clone(),
        config_tag: String::new(),
    }
}

fn deny_all_callbacks() -> SessionCallbacks {
    SessionCallbacks {
        check_tool: Some(Arc::new(|_, _| {
            Box::pin(async { PolicyDecision::Deny("Tool classifier has no tools".to_owned()) })
        })),
        ..SessionCallbacks::default()
    }
}

async fn spawn_classifier_session(
    cfg: &ProcessTurnExecutorConfig,
    driver: &dyn vesper_harness::session::PersistentSessionHarness,
    req: &ClassifyToolRequest,
    turn: &Turn,
    cancel: CancellationToken,
) -> Result<WarmClassifier, NodeError> {
    let scratch_parent = cfg.data_dir.join("classifier-scratch");
    tokio::fs::create_dir_all(&scratch_parent).await?;
    let scratch = tempfile::Builder::new()
        .prefix("cls-")
        .tempdir_in(&scratch_parent)?;

    let cred_guard = if req.credentials.env.is_empty() && req.credentials.files.is_empty() {
        None
    } else {
        let cred_root = scratch.path().join(".creds");
        Some(ZeroizingCredentialGuard::materialize(
            &cred_root,
            req.credentials.clone(),
        )?)
    };

    // Empty workspace directory with no user files and no MCP server.
    let work_dir = scratch.path().join("empty");
    tokio::fs::create_dir_all(&work_dir).await?;
    let ws = Workspace {
        dir: work_dir.to_string_lossy().into_owned(),
        mcp_url: String::new(),
        token: String::new(),
        policy_token: String::new(),
        container_sandbox: true,
        ..Workspace::default()
    };

    let mut init_turn = turn.clone();
    init_turn.prompt.clear();
    let inv = driver
        .session_invocation(&ws, &init_turn)
        .map_err(|e| NodeError::Protocol(format!("classifier session invocation: {e}")))?;

    for (rel, content) in &inv.files {
        let dest = safe_join(&work_dir, rel)?;
        if let Some(parent) = dest.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        tokio::fs::write(&dest, content).await?;
    }

    let mut argv = inv.argv;
    if let Some(program) = argv.first_mut()
        && let Some(name) = Path::new(program).file_name().and_then(|s| s.to_str())
        && let Some(bin) = cfg.binary_overrides.get(name)
    {
        *program = bin.to_string_lossy().into_owned();
    }
    if argv.is_empty() {
        return Err(NodeError::Protocol(
            "classifier session invocation produced empty argv".into(),
        ));
    }

    let mut launch_env = cfg.extra_env.clone();
    if let Some(guard) = &cred_guard {
        launch_env.extend(guard.env().clone());
    }
    launch_env.extend(inv.env);

    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .current_dir(&work_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    configure_agent_command(&mut cmd, &launch_env);

    let mut child = cmd.spawn().map_err(|e| {
        NodeError::Protocol(format!("spawn classifier {}: {e}", argv[0]))
    })?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| NodeError::Protocol("classifier stdin missing".into()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| NodeError::Protocol("classifier stdout missing".into()))?;
    let io = SessionIo {
        stdin: Box::new(stdin),
        stdout: Box::new(stdout),
    };
    let guard: Box<dyn SessionGuard> = Box::new(ClassifierChild(child));

    let session = driver
        .open_session(cancel, io, &ws, &init_turn, deny_all_callbacks())
        .await
        .map_err(|e| NodeError::Protocol(format!("open classifier session: {e}")))?;
    let reusable_after_turn = session.supports_clean_reset();

    Ok(WarmClassifier {
        session,
        guard,
        _creds: cred_guard,
        _scratch: scratch,
        parked: Instant::now(),
        reusable_after_turn,
        turns_run: 0,
    })
}

fn safe_join(root: &Path, rel: &str) -> Result<PathBuf, NodeError> {
    if rel.starts_with('/') || rel.split('/').any(|s| s == "..") {
        return Err(NodeError::InvalidInput(format!(
            "unsafe classifier invocation file path: {rel}"
        )));
    }
    Ok(root.join(rel))
}

fn credentials_fingerprint(creds: &PreparedCredentialBundle) -> [u8; 32] {
    let mut h = Sha256::new();
    for (k, v) in &creds.env {
        h.update(k.as_bytes());
        h.update(b"=");
        h.update(v.as_bytes());
        h.update(b"\0");
    }
    h.update(b"--files--\0");
    for (k, v) in &creds.files {
        h.update(k.as_bytes());
        h.update(b"=");
        h.update(v.as_bytes());
        h.update(b"\0");
    }
    h.finalize().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_fingerprint_differs_on_secret_change() {
        let mut a = PreparedCredentialBundle::default();
        a.env.insert("ANTHROPIC_API_KEY".into(), "key-1".into());
        let mut b = PreparedCredentialBundle::default();
        b.env.insert("ANTHROPIC_API_KEY".into(), "key-2".into());
        assert_ne!(credentials_fingerprint(&a), credentials_fingerprint(&b));
        assert_eq!(credentials_fingerprint(&a), credentials_fingerprint(&a));
    }

    #[test]
    fn build_classifier_turn_enforces_no_tools() {
        let req = ClassifyToolRequest {
            request_id: "r1".into(),
            run_id: "run1".into(),
            harness: "claude-code".into(),
            model: "claude-haiku".into(),
            effort: "low".into(),
            system_prompt: "sys".into(),
            user_prompt: "usr".into(),
            timeout_ms: 5_000,
            credentials: PreparedCredentialBundle::default(),
        };
        let turn = build_classifier_turn(&req);
        assert_eq!(turn.spec.option(OPTION_NO_TOOLS), "true");
        assert_eq!(turn.spec.option("effort"), "low");
        assert!(turn.session_id.is_empty());
        assert_eq!(turn.system_append, "sys");
    }
}
