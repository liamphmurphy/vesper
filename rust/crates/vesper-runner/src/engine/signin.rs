//! Harness sign-ins started from Settings: the provider's own CLI runs in a throwaway container,
//! the runner relays its link and code to the person, and the login it produces is stored as the
//! provider's secret. Only the microVM backend can do this.

use std::collections::HashMap;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use base64::Engine as _;
use futures_util::future::BoxFuture;
use regex::{Captures, Regex};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::agentdef::{HARNESS_ANTIGRAVITY, HARNESS_CLAUDE_CODE, HARNESS_CODEX};
use vesper_proto::runner_node::{NodeJobEvent, NodeJobKind, NodeJobRequest, NodeJobResult};
use vesper_realtime::node_jobs::{NodeJobDispatcher, NodeJobError};

use super::backend::ProcessWriter;
use super::execution::Ctx;
use super::microvm_utility::{LoginProcess, LoginSpec};
use super::runner_lifecycle::Runner;
use super::sandbox_shared::{CLAUDE_AUTH_PATH, CODEX_AUTH_PATH, HOME_PATH};
use crate::chatmodels::{
    AntigravityAuth, clean_antigravity_rel_path, key_secret, parse_claude_auth, parse_codex_auth,
};
use crate::store::runner::{self as qr, SignInRow};

/// Starts the containers sign-ins run in.
pub trait LoginStarter: Send + Sync {
    fn start_login<'a>(
        &'a self,
        ctx: &'a CancellationToken,
        spec: LoginSpec,
    ) -> BoxFuture<'a, io::Result<Box<dyn LoginProcess>>>;
}

/// Saves a sign-in's login as a workspace secret.
pub trait SecretStorer: Send + Sync {
    fn store<'a>(
        &'a self,
        ws: Uuid,
        by: Uuid,
        name: &'a str,
        value: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>>;
}

/// How often a running sign-in checks the CLI's output and the database.
const SIGN_IN_POLL: Duration = Duration::from_millis(500);
/// Most output kept from a CLI.
const MAX_SIGN_IN_OUTPUT: usize = 256 << 10;
/// Sign-ins started per tick; they take no run slot.
const SIGN_INS_PER_TICK: usize = 4;
/// The attach stream can trail the exit by a moment.
const EXIT_SETTLE: Duration = Duration::from_millis(200);
/// Separates a pasted code from the Enter that submits it. Claude's Ink
/// prompt reads the terminal raw and treats a chunk of input as a paste,
/// Enter included: code + "\r" in one write lands as text in the box and is
/// never submitted. Locally 20ms is enough; the margin covers the VM attach
/// stream.
const PASTE_SUBMIT_DELAY: Duration = Duration::from_millis(300);
/// Each write recording an outcome gets its own deadline.
const FINISH_TIMEOUT: Duration = Duration::from_secs(10);

/// One provider's CLI and how to read its prompt and login.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    Claude,
    Codex,
    Github,
    Antigravity,
}

impl Provider {
    pub fn parse(s: &str) -> Option<Provider> {
        match s {
            "claude" => Some(Provider::Claude),
            "codex" => Some(Provider::Codex),
            "github" => Some(Provider::Github),
            "antigravity" => Some(Provider::Antigravity),
            _ => None,
        }
    }

    /// The secret the login is stored as.
    pub fn secret(self) -> &'static str {
        match self {
            Provider::Claude => key_secret(HARNESS_CLAUDE_CODE),
            Provider::Codex => key_secret(HARNESS_CODEX),
            Provider::Github => "git:pat",
            Provider::Antigravity => key_secret(HARNESS_ANTIGRAVITY),
        }
    }

    pub fn argv(self, github_workflow: bool) -> Vec<String> {
        let v: &[&str] = match self {
            // A wide terminal keeps the long sign-in URL on one line.
            // --claudeai requests user:profile alongside user:inference so
            // usage probes work.
            Provider::Claude => &[
                "sh",
                "-c",
                "stty cols 2000; exec claude auth login --claudeai",
            ],
            Provider::Codex => &[
                "codex",
                "login",
                "--device-auth",
                "-c",
                r#"cli_auth_credentials_store="file""#,
            ],
            Provider::Github => {
                // Only fixed, server-selected arguments reach the shell.
                let extra = if github_workflow {
                    " --scopes workflow"
                } else {
                    ""
                };
                return vec![
                    "sh".into(),
                    "-c".into(),
                    format!(
                        r#"gh auth login --web --hostname github.com --git-protocol https --skip-ssh-key{extra} && printf '\nVESPER_GH_TOKEN=%s\n' "$(gh auth token --hostname github.com)""#
                    ),
                ];
            }
            // A wide terminal keeps the long OAuth URL on one line.
            Provider::Antigravity => &["sh", "-c", "stty cols 2000; exec agy acp --login"],
        };
        v.iter().map(ToString::to_string).collect()
    }

    /// Gives the CLI a terminal the runner can type into (Claude's login
    /// reads the pasted code from one).
    pub fn tty(self) -> bool {
        matches!(self, Provider::Claude | Provider::Antigravity)
    }

    /// The provider's page shows a code the person pastes back.
    pub fn pastes(self) -> bool {
        matches!(self, Provider::Claude | Provider::Antigravity)
    }

    /// The sign-in link (and the one-time code to enter there, if any) in
    /// the CLI's output so far.
    pub fn prompt(self, out: &str) -> Option<(String, String)> {
        match self {
            Provider::Claude => {
                let link = CLAUDE_URL.find(out)?;
                Some((link.as_str().to_string(), String::new()))
            }
            Provider::Antigravity => {
                let link = ANTIGRAVITY_URL.find(out)?;
                Some((link.as_str().to_string(), String::new()))
            }
            Provider::Codex => {
                let link = CODEX_URL.find(out)?;
                let code = CODEX_CODE.captures(out)?;
                Some((link.as_str().to_string(), code[1].to_string()))
            }
            Provider::Github => {
                let link = GITHUB_URL.find(out)?;
                let code = GITHUB_CODE.captures(out)?;
                Some((link.as_str().to_string(), code[1].to_string()))
            }
        }
    }

    /// Whether the login is in the output, so the CLI needn't exit. No
    /// provider needs it today; the hook is kept.
    fn complete(self, _out: &str) -> bool {
        false
    }

    /// Whether `link` is where this provider's sign-in really lives.
    pub fn url_allowed(self, link: &str) -> bool {
        let Ok(u) = Url::parse(link) else {
            return false;
        };
        if u.scheme() != "https" || !u.username().is_empty() || u.password().is_some() {
            return false;
        }
        let host = u.host_str().unwrap_or_default();
        match self {
            Provider::Claude => host == "claude.com" || host == "claude.ai",
            Provider::Codex => host == "auth.openai.com",
            Provider::Github => host == "github.com" && u.path().starts_with("/login/device"),
            Provider::Antigravity => {
                host == "accounts.google.com" && u.path().starts_with("/o/oauth2/")
            }
        }
    }

    /// The payload of the node job that runs this provider's CLI.
    #[must_use]
    pub fn job_payload(self, label: &str, github_workflow: bool) -> Value {
        let mut p = json!({
            "argv": self.argv(github_workflow),
            "tty": self.tty(),
            "label": label,
        });
        match self {
            Provider::Claude => {
                p["cred_path"] = json!(format!("{HOME_PATH}/{CLAUDE_AUTH_PATH}"));
            }
            Provider::Codex => {
                p["cred_path"] = json!(format!("{HOME_PATH}/{CODEX_AUTH_PATH}"));
            }
            Provider::Github => {}
            Provider::Antigravity => {
                p["antigravity_bundle"] = json!(true);
            }
        }
        p
    }

    /// The value to store, from what a node's sign-in job reported: the CLI's
    /// exit code, its output, and the login file (or Antigravity bundle) the
    /// node read. Mirrors [`Provider::login`].
    pub fn login_from_job(
        self,
        exit: i32,
        out: &str,
        credentials: Option<&str>,
    ) -> Result<String, String> {
        let creds = credentials.filter(|c| !c.is_empty());
        match self {
            Provider::Claude => {
                if exit != 0 {
                    return Err(format!("claude auth login exited with {exit}"));
                }
                let text =
                    creds.ok_or_else(|| "read the Claude login: no login file".to_string())?;
                if parse_claude_auth(text).is_none() {
                    return Err("Claude didn't save a subscription login".into());
                }
                Ok(text.to_string())
            }
            Provider::Codex => {
                if exit != 0 {
                    return Err(format!("codex login exited with {exit}"));
                }
                let text =
                    creds.ok_or_else(|| "read the Codex login: no login file".to_string())?;
                if parse_codex_auth(text).is_none() {
                    return Err("Codex didn't save a ChatGPT login".into());
                }
                Ok(text.to_string())
            }
            Provider::Github => {
                if exit != 0 {
                    return Err(format!("gh auth login exited with {exit}"));
                }
                GITHUB_TOKEN
                    .captures(out)
                    .map(|m| m[1].to_string())
                    .ok_or_else(|| "gh didn't print a token".to_string())
            }
            Provider::Antigravity => {
                if exit != 0 {
                    return Err(format!("antigravity login exited with {exit}"));
                }
                let raw =
                    creds.ok_or_else(|| "Antigravity didn't save any login files".to_string())?;
                match crate::chatmodels::parse_antigravity_auth(raw) {
                    Some(a) if !a.files.is_empty() || !a.files_b64.is_empty() => {
                        Ok(raw.to_string())
                    }
                    _ => Err("Antigravity didn't save any login files".into()),
                }
            }
        }
    }

    /// The value to store, once the CLI exited.
    async fn login(
        self,
        ctx: &CancellationToken,
        p: &dyn LoginProcess,
        out: &str,
        exit: i32,
    ) -> Result<String, String> {
        match self {
            Provider::Claude => {
                if exit != 0 {
                    return Err(format!("claude auth login exited with {exit}"));
                }
                let b = p
                    .read_file(ctx, &format!("{HOME_PATH}/{CLAUDE_AUTH_PATH}"))
                    .await
                    .map_err(|e| format!("read the Claude login: {e}"))?;
                let text = String::from_utf8_lossy(&b).into_owned();
                if parse_claude_auth(&text).is_none() {
                    return Err("Claude didn't save a subscription login".into());
                }
                Ok(text)
            }
            Provider::Codex => {
                if exit != 0 {
                    return Err(format!("codex login exited with {exit}"));
                }
                let b = p
                    .read_file(ctx, &format!("{HOME_PATH}/{CODEX_AUTH_PATH}"))
                    .await
                    .map_err(|e| format!("read the Codex login: {e}"))?;
                let text = String::from_utf8_lossy(&b).into_owned();
                if parse_codex_auth(&text).is_none() {
                    return Err("Codex didn't save a ChatGPT login".into());
                }
                Ok(text)
            }
            Provider::Github => {
                if exit != 0 {
                    return Err(format!("gh auth login exited with {exit}"));
                }
                GITHUB_TOKEN
                    .captures(out)
                    .map(|m| m[1].to_string())
                    .ok_or_else(|| "gh didn't print a token".to_string())
            }
            Provider::Antigravity => {
                if exit != 0 {
                    return Err(format!("antigravity login exited with {exit}"));
                }
                let hr = p.home_files_reader().ok_or_else(|| {
                    "sign-in backend can't capture container home files".to_string()
                })?;
                let files = hr
                    .read_home_files(ctx, &is_antigravity_login_file)
                    .await
                    .map_err(|e| format!("read the Antigravity login: {e}"))?;
                build_antigravity_auth_bundle(&files)
            }
        }
    }
}

fn re(pattern: &str) -> Regex {
    // Every pattern here is a constant, so compiling one cannot fail.
    #[allow(clippy::unwrap_used, clippy::expect_used)]
    Regex::new(pattern).expect("valid regex")
}

static CLAUDE_URL: LazyLock<Regex> =
    LazyLock::new(|| re(r#"https://claude\.(?:com|ai)/[^\s"'<>]+"#));
static CODEX_URL: LazyLock<Regex> = LazyLock::new(|| re(r#"https://auth\.openai\.com/[^\s"'<>]+"#));
static CODEX_CODE: LazyLock<Regex> =
    LazyLock::new(|| re(r"one-time code[^\n]*\n\s*([A-Z0-9]{4,5}-[A-Z0-9]{4,5})\b"));
static GITHUB_URL: LazyLock<Regex> =
    LazyLock::new(|| re(r#"https://github\.com/login/device[^\s"'<>]*"#));
static GITHUB_CODE: LazyLock<Regex> =
    LazyLock::new(|| re(r"one-time code: ([A-Z0-9]{4}-[A-Z0-9]{4})\b"));
static GITHUB_TOKEN: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?m)^VESPER_GH_TOKEN=((?:gh[opsu]_|github_pat_)[A-Za-z0-9_]+)\s*$"));
static ANTIGRAVITY_URL: LazyLock<Regex> =
    LazyLock::new(|| re(r#"https://accounts\.google\.com/o/oauth2/[^\s"'<>]+"#));
static CURSOR_RIGHT: LazyLock<Regex> = LazyLock::new(|| re(r"\x1b\[(\d*)C"));
static ESCAPES: LazyLock<Regex> = LazyLock::new(|| {
    re(r"\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b\[[0-9;?<>=]*[ -/]*[@-~]|\x1b[=>78]|\x1b")
});
static SECRET_LIKE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"sk-ant-[A-Za-z0-9_-]+|gh[opsu]_[A-Za-z0-9_]+|github_pat_[A-Za-z0-9_]+|VESPER_GH_TOKEN=\S*|4/0[A-Za-z0-9_-]{20,}|1//[A-Za-z0-9_-]{20,}|ya29\.[A-Za-z0-9._-]+",
    )
});

/// Turns terminal output into plain text: Ink draws spaces as cursor moves,
/// and colours and other escapes are dropped.
pub fn terminal_text(s: &str) -> String {
    let spaced = CURSOR_RIGHT.replace_all(s, |m: &Captures| {
        let n = m[1].parse::<usize>().unwrap_or(1);
        " ".repeat(n.min(200))
    });
    ESCAPES.replace_all(&spaced, "").replace('\r', "")
}

/// The end of the CLI's output for an error message, with anything that
/// looks like a login removed.
pub fn output_tail(out: &str) -> String {
    let lines: Vec<&str> = out
        .split('\n')
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let tail = lines[lines.len().saturating_sub(3)..].join(" ");
    let t = SECRET_LIKE.replace_all(&tail, "…").into_owned();
    if t.len() <= 300 {
        return t;
    }
    let mut cut = t.len() - 300;
    while !t.is_char_boundary(cut) {
        cut += 1;
    }
    t[cut..].to_string()
}

/// Whether a file under the container's home is part of an Antigravity
/// login (not a log, cache, conversation or setting).
pub fn is_antigravity_login_file(rel: &str, size: i64) -> bool {
    if size <= 0 || size > 12 << 10 {
        return false;
    }
    if clean_antigravity_rel_path(rel).is_none() {
        return false;
    }
    const SKIPPED_DIRS: [&str; 12] = [
        "builtin",
        "log",
        "logs",
        "cache",
        "crashes",
        "conversations",
        "brain",
        "annotations",
        "presence",
        "implicit",
        "persistent_terminals",
        "updater",
    ];
    if rel.split('/').any(|seg| SKIPPED_DIRS.contains(&seg)) {
        return false;
    }
    let base = rel.rsplit('/').next().unwrap_or(rel);
    const SKIPPED_FILES: [&str; 7] = [
        "mcp_config.json",
        "hooks.json",
        "settings.json",
        ".migrated",
        "default_project_id.txt",
        "default-cli-project.json",
        "last_check.timestamp",
    ];
    if SKIPPED_FILES.contains(&base) {
        return false;
    }
    ![".log", ".db", ".db-wal", ".db-shm", ".lock", ".tmp"]
        .iter()
        .any(|ext| base.ends_with(ext))
}

/// Packs the login files into the `harness:google` secret.
pub fn build_antigravity_auth_bundle(files: &HashMap<String, Vec<u8>>) -> Result<String, String> {
    let mut names: Vec<&String> = files
        .iter()
        .filter(|(rel, b)| !b.is_empty() && is_antigravity_login_file(rel, b.len() as i64))
        .map(|(rel, _)| rel)
        .collect();
    if names.is_empty() {
        return Err("Antigravity didn't save any login files".into());
    }
    names.sort();
    let mut bundle = AntigravityAuth {
        version: 1,
        ..AntigravityAuth::default()
    };
    for rel in names {
        let b = &files[rel];
        match std::str::from_utf8(b) {
            Ok(text) => {
                bundle.files.insert(rel.clone(), text.to_string());
            }
            Err(_) => {
                bundle.files_b64.insert(
                    rel.clone(),
                    base64::engine::general_purpose::STANDARD.encode(b),
                );
            }
        }
    }
    let raw = serde_json::to_string(&bundle).map_err(|e| e.to_string())?;
    if raw.len() > 16 << 10 {
        return Err("Antigravity login exceeds 16 KB secret limit".into());
    }
    Ok(raw)
}

/// Types a code into the CLI's terminal, then presses Enter on its own.
async fn type_code(
    ctx: &CancellationToken,
    w: &mut ProcessWriter,
    code: &str,
    delay: Duration,
) -> io::Result<()> {
    w.write_all(code.as_bytes()).await?;
    w.flush().await?;
    tokio::select! {
        () = ctx.cancelled() => return Err(io::Error::other("cancelled")),
        () = tokio::time::sleep(delay) => {}
    }
    w.write_all(b"\r").await?;
    w.flush().await
}

/// What the CLI printed, capped.
#[derive(Default)]
struct SignInOutput {
    buf: Mutex<Vec<u8>>,
}

impl SignInOutput {
    fn push(&self, p: &[u8]) {
        let mut buf = self.buf.lock().unwrap_or_else(|e| e.into_inner());
        let room = MAX_SIGN_IN_OUTPUT.saturating_sub(buf.len());
        buf.extend_from_slice(&p[..p.len().min(room)]);
    }

    fn text(&self) -> String {
        let buf = self.buf.lock().unwrap_or_else(|e| e.into_inner());
        terminal_text(&String::from_utf8_lossy(&buf))
    }
}

/// Process-unique id the control plane claims sign-ins under. The API's
/// expiry sweep uses it to tell this process's live sign-ins from orphans
/// of a previous process.
#[must_use]
pub fn sign_in_driver_id() -> &'static str {
    static ID: LazyLock<String> = LazyLock::new(|| format!("control-plane:{}", Uuid::new_v4()));
    ID.as_str()
}

/// What the control plane needs from the Node Link to run a sign-in job.
pub trait SignInJobs: Send + Sync {
    /// Whether a connected node in `ws` can run sign-ins.
    fn has_capable_node(&self, ws: Uuid) -> bool;
    fn dispatch(
        &self,
        ws: Uuid,
        req: NodeJobRequest,
        events: mpsc::UnboundedSender<NodeJobEvent>,
        timeout: Duration,
    ) -> BoxFuture<'_, Result<NodeJobResult, NodeJobError>>;
    fn send_input(&self, job_id: &str, payload: Value) -> BoxFuture<'_, Result<(), NodeJobError>>;
    fn cancel_job(&self, job_id: &str) -> BoxFuture<'_, Result<(), NodeJobError>>;
}

impl SignInJobs for NodeJobDispatcher {
    fn has_capable_node(&self, ws: Uuid) -> bool {
        self.pick_capable_node(ws, NodeJobKind::SignIn).is_some()
    }

    fn dispatch(
        &self,
        ws: Uuid,
        req: NodeJobRequest,
        events: mpsc::UnboundedSender<NodeJobEvent>,
        timeout: Duration,
    ) -> BoxFuture<'_, Result<NodeJobResult, NodeJobError>> {
        Box::pin(
            async move { NodeJobDispatcher::dispatch(self, ws, req, Some(events), timeout).await },
        )
    }

    fn send_input(&self, job_id: &str, payload: Value) -> BoxFuture<'_, Result<(), NodeJobError>> {
        let job_id = job_id.to_owned();
        Box::pin(async move { NodeJobDispatcher::send_input(self, &job_id, payload).await })
    }

    fn cancel_job(&self, job_id: &str) -> BoxFuture<'_, Result<(), NodeJobError>> {
        let job_id = job_id.to_owned();
        Box::pin(async move { NodeJobDispatcher::cancel_job(self, &job_id, None).await })
    }
}

/// Records a sign-in's outcome, with its own deadline.
async fn finish_row(pool: &PgPool, id: Uuid, status: &str, msg: &str) {
    match tokio::time::timeout(FINISH_TIMEOUT, qr::finish_sign_in(pool, id, status, msg)).await {
        Ok(Err(err)) => tracing::warn!(%id, %err, "finish sign-in"),
        Err(_) => tracing::warn!(%id, "finish sign-in timed out"),
        Ok(Ok(())) => {}
    }
}

/// Claims sign-ins waiting for a runner and drives each over the Node Link.
/// Each runs in its own task: it is one small container waiting on a person.
pub async fn tick_node_sign_ins(
    pool: &PgPool,
    jobs: &Arc<dyn SignInJobs>,
    store: &Arc<dyn SecretStorer>,
) {
    for _ in 0..SIGN_INS_PER_TICK {
        let s = match qr::claim_sign_in(pool, sign_in_driver_id()).await {
            Ok(Some(s)) => s,
            Ok(None) => return,
            Err(err) => {
                tracing::error!(%err, "claim sign-in");
                return;
            }
        };
        let (pool, jobs, store) = (pool.clone(), Arc::clone(jobs), Arc::clone(store));
        tokio::spawn(async move {
            drive_node_sign_in(&pool, jobs.as_ref(), store.as_ref(), s).await;
        });
    }
}

const TIMED_OUT_MSG: &str = "The sign-in timed out. Start it again.";
const RUNNER_STOPPED_MSG: &str = "The runner stopped during sign-in. Start it again.";

/// Runs one claimed sign-in as a node job: relays its link, types the pasted
/// code, then validates and stores the login the node reports.
pub async fn drive_node_sign_in(
    pool: &PgPool,
    jobs: &dyn SignInJobs,
    store: &dyn SecretStorer,
    s: SignInRow,
) {
    let Some(prov) = Provider::parse(&s.provider) else {
        finish_row(
            pool,
            s.id,
            "failed",
            &format!("Unknown provider {}.", s.provider),
        )
        .await;
        return;
    };
    if !jobs.has_capable_node(s.workspace_id) {
        finish_row(
            pool,
            s.id,
            "failed",
            "Signing in needs an active Vesper runner. Start Vesper or add the key by hand.",
        )
        .await;
        return;
    }
    let job_id = format!("signin-{}", s.id);
    let req = NodeJobRequest {
        job_id: job_id.clone(),
        workspace_id: s.workspace_id.to_string(),
        kind: NodeJobKind::SignIn,
        payload: prov.job_payload(&job_id, s.github_workflow),
        secrets: std::collections::BTreeMap::new(),
    };
    let until_expiry = (s.expires_at - chrono::Utc::now())
        .to_std()
        .unwrap_or_default();
    let (events_tx, mut events) = mpsc::unbounded_channel();
    let dispatch = jobs.dispatch(
        s.workspace_id,
        req,
        events_tx,
        until_expiry + Duration::from_secs(30),
    );
    tokio::pin!(dispatch);

    let mut buf = String::new();
    let mut prompted = false;
    let mut tick = tokio::time::interval(SIGN_IN_POLL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let push = |buf: &mut String, ev: NodeJobEvent| {
        if ev.event_type != "output" {
            return;
        }
        let Some(text) = ev.payload.get("text").and_then(Value::as_str) else {
            return;
        };
        let mut room = MAX_SIGN_IN_OUTPUT.saturating_sub(buf.len()).min(text.len());
        while !text.is_char_boundary(room) {
            room -= 1;
        }
        buf.push_str(&text[..room]);
    };

    // Stops the job and gives its result a moment to land so the dispatcher
    // forgets it.
    macro_rules! cancel {
        () => {{
            let _ = jobs.cancel_job(&job_id).await;
            let _ = tokio::time::timeout(Duration::from_secs(5), &mut dispatch).await;
        }};
    }

    let result = loop {
        tokio::select! {
            res = &mut dispatch => break res,
            Some(ev) = events.recv() => push(&mut buf, ev),
            _ = tick.tick() => {
                if let Ok(Some(status)) = qr::sign_in_status(pool, s.id).await
                    && status != "running"
                    && status != "verifying"
                {
                    cancel!(); // cancelled or expired from the API side
                    return;
                }
                if chrono::Utc::now() >= s.expires_at {
                    cancel!();
                    finish_row(pool, s.id, "failed", TIMED_OUT_MSG).await;
                    return;
                }
                while let Ok(ev) = events.try_recv() {
                    push(&mut buf, ev);
                }
                let text = terminal_text(&buf);
                if !prompted
                    && let Some((link, code)) = prov.prompt(&text)
                {
                    if !prov.url_allowed(&link) {
                        cancel!();
                        finish_row(
                            pool,
                            s.id,
                            "failed",
                            "The CLI showed an unexpected sign-in link, so Vesper stopped.",
                        )
                        .await;
                        return;
                    }
                    match qr::set_sign_in_prompt(pool, s.id, &link, &code).await {
                        Ok(()) => prompted = true,
                        Err(err) => {
                            tracing::warn!(id = %s.id, %err, "sign-in prompt");
                            continue;
                        }
                    }
                }
                if prompted && prov.pastes() {
                    match qr::take_sign_in_code(pool, s.id).await {
                        Ok(Some(code)) => {
                            let sent = async {
                                jobs.send_input(&job_id, json!({ "text": code })).await?;
                                tokio::time::sleep(PASTE_SUBMIT_DELAY).await;
                                jobs.send_input(&job_id, json!({ "text": "\r" })).await
                            }
                            .await;
                            if let Err(err) = sent {
                                cancel!();
                                finish_row(
                                    pool,
                                    s.id,
                                    "failed",
                                    &format!("Couldn't hand the code to the CLI: {err}"),
                                )
                                .await;
                                return;
                            }
                        }
                        Ok(None) => {}
                        Err(err) => tracing::warn!(id = %s.id, %err, "sign-in code"),
                    }
                }
            }
        }
    };
    while let Ok(ev) = events.try_recv() {
        push(&mut buf, ev);
    }
    let text = terminal_text(&buf);
    let res = match result {
        Ok(res) => res,
        Err(_) => {
            let msg = if chrono::Utc::now() >= s.expires_at {
                TIMED_OUT_MSG
            } else {
                RUNNER_STOPPED_MSG
            };
            finish_row(pool, s.id, "failed", msg).await;
            return;
        }
    };
    if !res.ok {
        let err = res.error.unwrap_or_default();
        finish_row(
            pool,
            s.id,
            "failed",
            &format!("Sign-in didn't finish. {err}"),
        )
        .await;
        return;
    }
    if !prompted {
        finish_row(
            pool,
            s.id,
            "failed",
            &format!(
                "The sign-in ended before showing a link: {}",
                output_tail(&text)
            ),
        )
        .await;
        return;
    }
    let exit = res
        .output
        .get("exit_code")
        .and_then(Value::as_i64)
        .and_then(|c| i32::try_from(c).ok())
        .unwrap_or(-1);
    let creds = res.output.get("credentials").and_then(Value::as_str);
    let value = match prov.login_from_job(exit, &text, creds) {
        Ok(v) => v,
        Err(err) => {
            let tail = output_tail(&text);
            let err = if tail.is_empty() {
                err
            } else {
                format!("{err}: {tail}")
            };
            finish_row(
                pool,
                s.id,
                "failed",
                &format!("Sign-in didn't finish. {err}"),
            )
            .await;
            return;
        }
    };
    if let Err(err) = store
        .store(s.workspace_id, s.requested_by, prov.secret(), &value)
        .await
    {
        finish_row(
            pool,
            s.id,
            "failed",
            &format!("Couldn't save the login: {err}"),
        )
        .await;
        return;
    }
    finish_row(pool, s.id, "done", "").await;
}

impl Runner {
    /// Starts every sign-in waiting for a runner. They don't take a run
    /// slot: each is one small container waiting on a person.
    pub async fn tick_sign_ins(self: &Arc<Self>, ctx: &Ctx) {
        let (Some(ls), Some(store)) = (&self.caps.login_starter, &self.store_secret) else {
            return;
        };
        for _ in 0..SIGN_INS_PER_TICK {
            let s = match qr::claim_sign_in(&self.pool, &self.cfg.id).await {
                Ok(Some(s)) => s,
                Ok(None) => return,
                Err(err) => {
                    if !ctx.is_cancelled() {
                        tracing::error!(%err, "claim sign-in");
                    }
                    return;
                }
            };
            self.wg.add();
            let r = Arc::clone(self);
            let ls = Arc::clone(ls);
            let store = Arc::clone(store);
            let ctx = ctx.clone();
            tokio::spawn(async move {
                r.run_sign_in(&ctx, ls.as_ref(), store.as_ref(), s).await;
                r.wg.done();
            });
        }
    }

    /// Records a sign-in's outcome. The caller's context may be what ended;
    /// the outcome is still recorded.
    async fn finish_sign_in(&self, id: Uuid, status: &str, msg: &str) {
        let r = tokio::time::timeout(
            FINISH_TIMEOUT,
            qr::finish_sign_in(&self.pool, id, status, msg),
        )
        .await;
        match r {
            Ok(Err(err)) => tracing::warn!(%id, %err, "finish sign-in"),
            Err(_) => tracing::warn!(%id, "finish sign-in timed out"),
            Ok(Ok(())) => {}
        }
    }

    async fn run_sign_in(
        &self,
        parent: &Ctx,
        ls: &dyn LoginStarter,
        store: &dyn SecretStorer,
        s: SignInRow,
    ) {
        let Some(prov) = Provider::parse(&s.provider) else {
            self.finish_sign_in(s.id, "failed", &format!("Unknown provider {}.", s.provider))
                .await;
            return;
        };
        let cancel = parent.cancel.child_token();
        let deadline = (s.expires_at - chrono::Utc::now())
            .to_std()
            .unwrap_or_default();
        let timed_out = Arc::new(AtomicBool::new(false));
        let deadline_task = {
            let (cancel, timed_out) = (cancel.clone(), Arc::clone(&timed_out));
            tokio::spawn(async move {
                tokio::time::sleep(deadline).await;
                timed_out.store(true, Ordering::SeqCst);
                cancel.cancel();
            })
        };
        self.drive_sign_in(&cancel, &timed_out, ls, store, prov, &s)
            .await;
        deadline_task.abort();
        cancel.cancel();
    }

    async fn drive_sign_in(
        &self,
        ctx: &CancellationToken,
        timed_out: &AtomicBool,
        ls: &dyn LoginStarter,
        store: &dyn SecretStorer,
        prov: Provider,
        s: &SignInRow,
    ) {
        let started = ls
            .start_login(
                ctx,
                LoginSpec {
                    name: format!("vesper-signin-{}", s.id),
                    label: format!("signin-{}", s.id),
                    argv: prov.argv(s.github_workflow),
                    env: HashMap::new(),
                    tty: prov.tty(),
                },
            )
            .await;
        let p = match started {
            Ok(p) => p,
            Err(err) => {
                self.finish_sign_in(
                    s.id,
                    "failed",
                    &format!("Couldn't start the sign-in container: {err}"),
                )
                .await;
                return;
            }
        };
        let p: &dyn LoginProcess = p.as_ref();
        let out = Arc::new(SignInOutput::default());
        if let Some(mut r) = p.take_output() {
            let out = Arc::clone(&out);
            tokio::spawn(async move {
                let mut chunk = [0u8; 8192];
                while let Ok(n) = r.read(&mut chunk).await {
                    if n == 0 {
                        break;
                    }
                    out.push(&chunk[..n]);
                }
            });
        }
        let mut input = p.take_input();
        let wait = p.wait();
        tokio::pin!(wait);

        let (mut prompted, mut completed) = (false, false);
        let mut tick = tokio::time::interval(SIGN_IN_POLL);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let result = loop {
            tokio::select! {
                () = ctx.cancelled() => {
                    let _ = p.kill();
                    let msg = if timed_out.load(Ordering::SeqCst) {
                        "The sign-in timed out. Start it again."
                    } else {
                        "The runner stopped during sign-in. Start it again."
                    };
                    self.finish_sign_in(s.id, "failed", msg).await;
                    break None;
                }
                exit = &mut wait => {
                    tokio::time::sleep(EXIT_SETTLE).await;
                    let text = out.text();
                    let code = match exit {
                        Ok(code) => code,
                        Err(err) => {
                            self.finish_sign_in(
                                s.id,
                                "failed",
                                &format!("The sign-in container failed: {err}"),
                            )
                            .await;
                            break None;
                        }
                    };
                    if !completed && !prompted {
                        self.finish_sign_in(
                            s.id,
                            "failed",
                            &format!("The sign-in ended before showing a link: {}", output_tail(&text)),
                        )
                        .await;
                        break None;
                    }
                    break Some((text, code));
                }
                _ = tick.tick() => {
                    if let Ok(Some(status)) = qr::sign_in_status(&self.pool, s.id).await
                        && status != "running"
                        && status != "verifying"
                    {
                        let _ = p.kill(); // cancelled or expired from the API side
                        break None;
                    }
                    let text = out.text();
                    if !prompted
                        && let Some((link, code)) = prov.prompt(&text)
                    {
                        if !prov.url_allowed(&link) {
                            let _ = p.kill();
                            self.finish_sign_in(
                                s.id,
                                "failed",
                                "The CLI showed an unexpected sign-in link, so Vesper stopped.",
                            )
                            .await;
                            break None;
                        }
                        match qr::set_sign_in_prompt(&self.pool, s.id, &link, &code).await {
                            Ok(()) => prompted = true,
                            Err(err) => {
                                tracing::warn!(id = %s.id, %err, "sign-in prompt");
                                continue;
                            }
                        }
                    }
                    if prompted
                        && prov.pastes()
                        && let Some(w) = input.as_mut()
                    {
                        match qr::take_sign_in_code(&self.pool, s.id).await {
                            Ok(Some(code)) => {
                                if let Err(err) = type_code(ctx, w, &code, PASTE_SUBMIT_DELAY).await {
                                    if ctx.is_cancelled() {
                                        continue; // the cancelled case reports it
                                    }
                                    let _ = p.kill();
                                    self.finish_sign_in(
                                        s.id,
                                        "failed",
                                        &format!("Couldn't hand the code to the CLI: {err}"),
                                    )
                                    .await;
                                    break None;
                                }
                            }
                            Ok(None) => {}
                            Err(err) => tracing::warn!(id = %s.id, %err, "sign-in code"),
                        }
                    }
                    if !completed && prov.complete(&text) {
                        // The login is printed; the CLI may linger on a final screen.
                        completed = true;
                        let _ = p.kill();
                    }
                }
            }
        };
        if let Some((text, code)) = result {
            self.store_login(ctx, store, prov, p, s, &text, code).await;
        }
        p.close().await;
    }

    /// Reads the finished CLI's login and saves it as the provider's secret.
    #[allow(clippy::too_many_arguments)]
    async fn store_login(
        &self,
        ctx: &CancellationToken,
        store: &dyn SecretStorer,
        prov: Provider,
        p: &dyn LoginProcess,
        s: &SignInRow,
        text: &str,
        exit: i32,
    ) {
        let value = match prov.login(ctx, p, text, exit).await {
            Ok(v) => v,
            Err(err) => {
                let tail = output_tail(text);
                let err = if tail.is_empty() {
                    err
                } else {
                    format!("{err}: {tail}")
                };
                self.finish_sign_in(s.id, "failed", &format!("Sign-in didn't finish. {err}"))
                    .await;
                return;
            }
        };
        if let Err(err) = store
            .store(s.workspace_id, s.requested_by, prov.secret(), &value)
            .await
        {
            self.finish_sign_in(s.id, "failed", &format!("Couldn't save the login: {err}"))
                .await;
            return;
        }
        self.finish_sign_in(s.id, "done", "").await;
    }
}

#[cfg(test)]
#[path = "signin_tests.rs"]
mod tests;
