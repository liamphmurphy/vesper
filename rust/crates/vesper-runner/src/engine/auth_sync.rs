//! Host-side single-flight OAuth refresh and live cross-VM credential sync.
//!
//! Plan logins (`harness:anthropic`, `harness:openai`, `harness:google`) use
//! rotating refresh tokens. Without host coordination, concurrent microVMs
//! (long-running chats, background usage/model utility VMs, mail triage, chat
//! suggestions) race on the same refresh token and leave running VMs with
//! invalidated credentials on disk.
//!
//! [`AuthCoordinator`] keeps one serialized slot per `(scope, harness)` on the
//! host:
//! - Tracks the newest validated credential in memory so new VMs never boot
//!   with a stale Postgres snapshot while a refresh is in flight.
//! - Runs optional host-side proactive refresh single-flight before expiry and
//!   persists via `save_*_auth`.
//! - Reads rotated credentials back from running VMs mid-turn (as well as at
//!   process exit and after utility CLI calls) and fans them out to every other
//!   active microVM holding that `(scope, harness)` so long runs stay signed in.
//! - Serializes throwaway utility VMs (`probe_usage`, `list_models`) per
//!   `(scope, harness)` without blocking chat or run turns.

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use futures_util::future::join_all;
use serde::Deserialize;
use serde_json::Value;
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};
use vesper_guest_proto::FileWrite;

use super::microvm_backend::{MAX_AUTH_READ_BYTES, RunVm, SaveAuthFn, VerifyAuthFn, path_join};
use super::sandbox_shared::{CLAUDE_AUTH_PATH, CODEX_AUTH_PATH, HOME_PATH};
use crate::chatmodels::{
    MAX_ANTIGRAVITY_LOGIN_FILE_BYTES, antigravity_auth_expires_at, antigravity_auth_refreshed,
    claude_auth_refreshed, codex_auth_expires_at, codex_auth_refreshed,
    encode_antigravity_auth_bundle, parse_antigravity_auth, parse_claude_auth, parse_codex_auth,
};
use crate::microvm::driver::{BoxFuture, GuestClient, Vm};

/// Refreshes an expiring plan login on the host: `current -> next`.
pub type RefreshAuthFn =
    Arc<dyn Fn(String) -> BoxFuture<'static, io::Result<String>> + Send + Sync>;

/// How often a running turn checks for host proactive refresh or guest-side
/// credential rotation.
pub const DEFAULT_AUTH_SYNC_INTERVAL: Duration = Duration::from_secs(30);
/// How far ahead of access-token expiry the host refreshes proactively.
pub const DEFAULT_AUTH_REFRESH_EARLY: Duration = Duration::from_secs(5 * 60);

/// Default OAuth token endpoint and public PKCE client ID for Claude Code.
pub const DEFAULT_CLAUDE_TOKEN_URL: &str = "https://platform.claude.com/v1/oauth/token";
pub const DEFAULT_CLAUDE_CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";

/// Default OAuth token endpoint and public PKCE client ID for Codex CLI.
pub const DEFAULT_CODEX_TOKEN_URL: &str = "https://auth.openai.com/oauth/token";
pub const DEFAULT_CODEX_CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";

const HOST_REFRESH_TIMEOUT: Duration = Duration::from_secs(15);
const GUEST_SYNC_IO_TIMEOUT: Duration = Duration::from_secs(3);

/// The plan-login harnesses whose credentials are managed as guest files.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AuthHarness {
    Claude,
    Codex,
    Antigravity,
}

impl AuthHarness {
    pub fn as_str(self) -> &'static str {
        match self {
            AuthHarness::Claude => "claude-code",
            AuthHarness::Codex => "codex",
            AuthHarness::Antigravity => "antigravity",
        }
    }

    /// Whether `next` is a valid, strictly newer refresh of `current`.
    pub fn is_refreshed(self, current: &str, next: &str) -> bool {
        match self {
            AuthHarness::Claude => claude_auth_refreshed(current, next),
            AuthHarness::Codex => codex_auth_refreshed(current, next),
            AuthHarness::Antigravity => antigravity_auth_refreshed(current, next),
        }
    }

    /// Whether `current`'s access token is expired or within `early` of expiry.
    pub fn needs_refresh(self, current: &str, now: DateTime<Utc>, early: Duration) -> bool {
        let Ok(early_chrono) = chrono::Duration::from_std(early) else {
            return false;
        };
        let cutoff = now + early_chrono;
        match self {
            AuthHarness::Claude => parse_claude_auth(current)
                .filter(|a| a.claude_ai_oauth.expires_at > 0)
                .and_then(|a| DateTime::<Utc>::from_timestamp_millis(a.claude_ai_oauth.expires_at))
                .is_some_and(|exp| exp <= cutoff),
            AuthHarness::Codex => parse_codex_auth(current)
                .and_then(|a| codex_auth_expires_at(&a))
                .is_some_and(|exp| exp <= cutoff),
            AuthHarness::Antigravity => parse_antigravity_auth(current)
                .and_then(|a| antigravity_auth_expires_at(&a))
                .is_some_and(|exp| exp <= cutoff),
        }
    }

    /// Builds the guest `FileWrite`s for `raw` (mode `0600`, uid/gid `1000`).
    /// For Antigravity, decodes both `files` and `files_b64`.
    pub fn file_writes(self, raw: &str) -> io::Result<Vec<FileWrite>> {
        let mk = |path: String, data: Vec<u8>| FileWrite {
            path,
            data,
            mode: 0o600,
            uid: 1000,
            gid: 1000,
        };
        match self {
            AuthHarness::Claude => Ok(vec![mk(
                path_join(HOME_PATH, CLAUDE_AUTH_PATH),
                raw.as_bytes().to_vec(),
            )]),
            AuthHarness::Codex => Ok(vec![mk(
                path_join(HOME_PATH, CODEX_AUTH_PATH),
                raw.as_bytes().to_vec(),
            )]),
            AuthHarness::Antigravity => {
                let Some(files) = parse_antigravity_auth(raw).and_then(|a| a.decode_files()) else {
                    return Err(io::Error::other(
                        "microvm: invalid Antigravity login bundle",
                    ));
                };
                Ok(files
                    .into_iter()
                    .map(|(rel, data)| mk(path_join(HOME_PATH, &rel), data))
                    .collect())
            }
        }
    }

    /// Reads the harness's credential file(s) back from a guest. For
    /// Antigravity, reads only the exact relative paths present in `baseline`
    /// so a compromised VM cannot smuggle new files into the workspace secret.
    pub(crate) async fn read_from_guest(
        self,
        client: &GuestClient,
        baseline: &str,
    ) -> Option<String> {
        match self {
            AuthHarness::Claude => {
                read_single_guest_auth(client, &path_join(HOME_PATH, CLAUDE_AUTH_PATH)).await
            }
            AuthHarness::Codex => {
                read_single_guest_auth(client, &path_join(HOME_PATH, CODEX_AUTH_PATH)).await
            }
            AuthHarness::Antigravity => {
                let base_files = parse_antigravity_auth(baseline)?.decode_files()?;
                let mut read_files = BTreeMap::new();
                for rel in base_files.keys() {
                    let guest_path = path_join(HOME_PATH, rel);
                    let data = client
                        .read_file(&guest_path, MAX_ANTIGRAVITY_LOGIN_FILE_BYTES as i64 + 1)
                        .await
                        .ok()?;
                    if data.is_empty() || data.len() > MAX_ANTIGRAVITY_LOGIN_FILE_BYTES {
                        return None;
                    }
                    read_files.insert(rel.clone(), data);
                }
                encode_antigravity_auth_bundle(&read_files)
            }
        }
    }
}

async fn read_single_guest_auth(client: &GuestClient, guest_file: &str) -> Option<String> {
    let b = client
        .read_file(guest_file, MAX_AUTH_READ_BYTES as i64 + 1)
        .await
        .ok()?;
    if b.len() > MAX_AUTH_READ_BYTES {
        return None;
    }
    Some(String::from_utf8_lossy(&b).into_owned())
}

/// Per-harness callbacks wired from [`super::microvm_backend::MicroVmConfig`].
#[derive(Clone, Default)]
pub(crate) struct AuthHooks {
    pub(crate) save: Option<SaveAuthFn>,
    pub(crate) verify: Option<VerifyAuthFn>,
    pub(crate) refresh: Option<RefreshAuthFn>,
    pub(crate) refresh_early: Duration,
}

impl AuthHooks {
    fn effective_refresh_early(&self) -> Duration {
        if self.refresh_early.is_zero() {
            DEFAULT_AUTH_REFRESH_EARLY
        } else {
            self.refresh_early
        }
    }
}

#[derive(Clone)]
struct ActiveVmTarget {
    refcount: usize,
    rvm: Arc<RunVm>,
    vm: Arc<dyn Vm>,
}

#[derive(Default)]
struct SlotState {
    latest: Option<String>,
    /// False when a rotated credential could not be persisted yet (e.g.
    /// transient DB error); retried on the next sync or exit.
    dirty: bool,
    active_vms: HashMap<String, ActiveVmTarget>,
}

struct AuthSlot {
    sync_mu: AsyncMutex<SlotState>,
    utility_mu: Arc<AsyncMutex<()>>,
}

impl AuthSlot {
    fn new() -> Self {
        Self {
            sync_mu: AsyncMutex::new(SlotState::default()),
            utility_mu: Arc::new(AsyncMutex::new(())),
        }
    }
}

/// Coordinates OAuth refreshes and live credential distribution across all
/// microVMs and utility VMs managed by a [`super::microvm_backend::MicroVm`].
#[derive(Default)]
pub(crate) struct AuthCoordinator {
    slots: StdMutex<HashMap<(String, AuthHarness), Arc<AuthSlot>>>,
}

impl AuthCoordinator {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    fn slot(&self, scope: &str, harness: AuthHarness) -> Arc<AuthSlot> {
        let mut map = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        map.entry((scope.to_string(), harness))
            .or_insert_with(|| Arc::new(AuthSlot::new()))
            .clone()
    }

    /// Serializes concurrent throwaway utility VMs (`probe_usage`,
    /// `list_models`) for the same `(scope, harness)` without blocking chat or
    /// run turns.
    pub(crate) async fn lock_utility(
        &self,
        scope: &str,
        harness: AuthHarness,
    ) -> Option<OwnedMutexGuard<()>> {
        if scope.is_empty() {
            return None;
        }
        let slot = self.slot(scope, harness);
        Some(Arc::clone(&slot.utility_mu).lock_owned().await)
    }

    /// Reconciles `incoming` (loaded from Postgres / `spec.env`) with the
    /// host's in-memory latest credential for `(scope, harness)` and, when a
    /// host refresher is configured and the token is near expiry, refreshes it
    /// single-flight before returning the authoritative credential to inject.
    pub(crate) async fn prepare_auth(
        &self,
        scope: &str,
        harness: AuthHarness,
        incoming: String,
        hooks: &AuthHooks,
    ) -> String {
        if scope.is_empty() || incoming.is_empty() {
            return incoming;
        }
        let slot = self.slot(scope, harness);
        let mut st = slot.sync_mu.lock().await;
        // Keep the in-memory credential over `incoming` only when it is a
        // validated refresh of `incoming`. Otherwise trust `incoming` (e.g. a
        // fresh sign-in from Settings or a newer update from another process).
        let keep_cached = st
            .latest
            .as_deref()
            .is_some_and(|cached| harness.is_refreshed(&incoming, cached));
        if !keep_cached {
            st.latest = Some(incoming.clone());
            st.dirty = false;
        } else if st.dirty
            && let (Some(save), Some(cached)) = (&hooks.save, st.latest.clone())
            && save(scope.to_string(), cached).await.is_ok()
        {
            st.dirty = false;
        }
        let current = st.latest.clone().unwrap_or(incoming);
        if hooks.refresh.is_some()
            && harness.needs_refresh(&current, Utc::now(), hooks.effective_refresh_early())
        {
            let _ = refresh_under_lock(scope, harness, &mut st, hooks).await;
        }
        st.latest.clone().unwrap_or(current)
    }

    /// Registers an active run VM holding `(scope, harness)` so subsequent
    /// refreshes from the host or other VMs are pushed into it live.
    pub(crate) async fn register_active_vm(
        &self,
        scope: &str,
        harness: AuthHarness,
        run_id: &str,
        rvm: Arc<RunVm>,
        vm: Arc<dyn Vm>,
    ) {
        if scope.is_empty() {
            return;
        }
        let slot = self.slot(scope, harness);
        let mut st = slot.sync_mu.lock().await;
        match st.active_vms.get_mut(run_id) {
            Some(ent) => {
                ent.refcount += 1;
                ent.rvm = rvm;
                ent.vm = vm;
            }
            None => {
                st.active_vms.insert(
                    run_id.to_string(),
                    ActiveVmTarget {
                        refcount: 1,
                        rvm,
                        vm,
                    },
                );
            }
        }
    }

    /// Unregisters one active process in `run_id` holding `(scope, harness)`.
    pub(crate) async fn unregister_active_vm(
        &self,
        scope: &str,
        harness: AuthHarness,
        run_id: &str,
    ) {
        if scope.is_empty() {
            return;
        }
        let slot = self.slot(scope, harness);
        let mut st = slot.sync_mu.lock().await;
        if let Some(ent) = st.active_vms.get_mut(run_id) {
            if ent.refcount <= 1 {
                st.active_vms.remove(run_id);
            } else {
                ent.refcount -= 1;
            }
        }
    }

    /// Proactively refreshes `(scope, harness)` on the host when its latest
    /// credential is within `refresh_early` of expiry and a refresher is wired.
    /// Persists the rotated credential and pushes it to all active VMs.
    pub(crate) async fn maybe_proactive_refresh(
        &self,
        scope: &str,
        harness: AuthHarness,
        hooks: &AuthHooks,
    ) -> bool {
        if scope.is_empty() || hooks.refresh.is_none() {
            return false;
        }
        let slot = self.slot(scope, harness);
        let mut st = slot.sync_mu.lock().await;
        let Some(current) = st.latest.as_deref() else {
            return false;
        };
        if !harness.needs_refresh(current, Utc::now(), hooks.effective_refresh_early()) {
            return false;
        }
        refresh_under_lock(scope, harness, &mut st, hooks).await
    }

    /// Reads the credential file(s) from a guest VM and, if rotated relative to
    /// the slot's latest known credential, verifies, persists via `save`, and
    /// pushes the update to every other active VM holding `(scope, harness)`.
    pub(crate) async fn sync_from_guest(
        &self,
        scope: &str,
        harness: AuthHarness,
        client: &GuestClient,
        baseline: &str,
        source_run_id: Option<&str>,
        hooks: &AuthHooks,
    ) -> bool {
        if baseline.is_empty() {
            return false;
        }
        let slot = (!scope.is_empty()).then(|| self.slot(scope, harness));
        // Skip guest I/O when neither persistence nor cross-VM fan-out can
        // observe the result (e.g. unit tests with no save hook and one VM).
        if hooks.save.is_none() {
            let has_other_vm = match &slot {
                Some(s) => {
                    let st = s.sync_mu.lock().await;
                    st.active_vms
                        .keys()
                        .any(|id| Some(id.as_str()) != source_run_id)
                }
                None => false,
            };
            if !has_other_vm {
                return false;
            }
        }
        // Retry a previously unpersisted in-memory rotation if needed.
        if let Some(s) = &slot {
            let mut st = s.sync_mu.lock().await;
            if st.dirty
                && let (Some(save), Some(cached)) = (&hooks.save, st.latest.clone())
                && save(scope.to_string(), cached).await.is_ok()
            {
                st.dirty = false;
            }
        }
        let next = match tokio::time::timeout(
            GUEST_SYNC_IO_TIMEOUT,
            harness.read_from_guest(client, baseline),
        )
        .await
        {
            Ok(Some(v)) => v,
            _ => return false,
        };
        match slot {
            Some(s) => {
                let mut st = s.sync_mu.lock().await;
                let current = st.latest.as_deref().unwrap_or(baseline);
                if !harness.is_refreshed(current, &next) {
                    return false;
                }
                if let Some(verify) = &hooks.verify
                    && let Err(e) = verify(next.clone()).await
                {
                    tracing::warn!(
                        harness = harness.as_str(),
                        err = %e,
                        "refreshed oauth failed verification; refusing to persist"
                    );
                    return false;
                }
                let persisted = persist_auth(scope, harness, &next, hooks.save.as_ref()).await;
                st.latest = Some(next.clone());
                st.dirty = !persisted;
                push_to_active_vms(&st.active_vms, source_run_id, harness, &next).await;
                true
            }
            None => {
                // Unscoped fallback (direct unit tests passing empty scope).
                if !harness.is_refreshed(baseline, &next) {
                    return false;
                }
                if let Some(verify) = &hooks.verify
                    && let Err(e) = verify(next.clone()).await
                {
                    tracing::warn!(
                        harness = harness.as_str(),
                        err = %e,
                        "refreshed oauth failed verification; refusing to persist"
                    );
                    return false;
                }
                persist_auth(scope, harness, &next, hooks.save.as_ref()).await
            }
        }
    }
}

async fn refresh_under_lock(
    scope: &str,
    harness: AuthHarness,
    st: &mut SlotState,
    hooks: &AuthHooks,
) -> bool {
    let (Some(refresher), Some(current)) = (&hooks.refresh, st.latest.clone()) else {
        return false;
    };
    let next = match tokio::time::timeout(HOST_REFRESH_TIMEOUT, refresher(current.clone())).await {
        Ok(Ok(next)) => next,
        Ok(Err(err)) => {
            tracing::warn!(
                harness = harness.as_str(),
                err = %err,
                "host proactive oauth refresh failed; keeping current credential"
            );
            return false;
        }
        Err(_) => {
            tracing::warn!(
                harness = harness.as_str(),
                "host proactive oauth refresh timed out; keeping current credential"
            );
            return false;
        }
    };
    if !harness.is_refreshed(&current, &next) {
        tracing::warn!(
            harness = harness.as_str(),
            "host proactive oauth refresh returned invalid or non-advancing credential; refusing"
        );
        return false;
    }
    if let Some(verify) = &hooks.verify
        && let Err(e) = verify(next.clone()).await
    {
        tracing::warn!(
            harness = harness.as_str(),
            err = %e,
            "host refreshed oauth failed verification; refusing to persist"
        );
        return false;
    }
    let persisted = persist_auth(scope, harness, &next, hooks.save.as_ref()).await;
    st.latest = Some(next.clone());
    st.dirty = !persisted;
    push_to_active_vms(&st.active_vms, None, harness, &next).await;
    true
}

async fn persist_auth(
    scope: &str,
    harness: AuthHarness,
    next: &str,
    save: Option<&SaveAuthFn>,
) -> bool {
    let Some(save) = save else {
        return true;
    };
    match save(scope.to_string(), next.to_string()).await {
        Ok(()) => true,
        Err(e) => {
            tracing::warn!(
                harness = harness.as_str(),
                err = %e,
                "save refreshed oauth failed"
            );
            false
        }
    }
}

/// Writes `next` into every active VM in `targets` except `skip_run_id`,
/// checking under `rvm.creds` that every target path is still held so an idle
/// VM never gets swept credentials written back.
async fn push_to_active_vms(
    targets: &HashMap<String, ActiveVmTarget>,
    skip_run_id: Option<&str>,
    harness: AuthHarness,
    next: &str,
) {
    let Ok(writes) = harness.file_writes(next) else {
        return;
    };
    let futs = targets
        .iter()
        .filter(|(id, _)| Some(id.as_str()) != skip_run_id)
        .map(|(run_id, target)| {
            let run_id = run_id.clone();
            let rvm = Arc::clone(&target.rvm);
            let vm = Arc::clone(&target.vm);
            let writes = writes.clone();
            async move {
                let holds = rvm.creds.lock().await;
                let still_held = writes
                    .iter()
                    .all(|w| holds.get(&w.path).copied().unwrap_or(0) > 0);
                if !still_held {
                    return;
                }
                let live_vm = rvm.st.lock().await.vm.clone();
                if live_vm.is_none() {
                    return;
                }
                let client = vm.client();
                match tokio::time::timeout(GUEST_SYNC_IO_TIMEOUT, client.write_files(writes)).await
                {
                    Ok(Ok(())) => {}
                    Ok(Err(err)) => {
                        tracing::warn!(
                            run = %run_id,
                            harness = harness.as_str(),
                            err = %err,
                            "push refreshed oauth to active vm failed"
                        );
                    }
                    Err(_) => {
                        tracing::warn!(
                            run = %run_id,
                            harness = harness.as_str(),
                            "push refreshed oauth to active vm timed out"
                        );
                    }
                }
            }
        });
    join_all(futs).await;
}

fn oauth_http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(HOST_REFRESH_TIMEOUT)
        .build()
        .unwrap_or_default()
}

#[derive(Deserialize)]
struct OAuthRefreshResponse {
    #[serde(default)]
    access_token: String,
    #[serde(default)]
    refresh_token: String,
    #[serde(default)]
    id_token: String,
    #[serde(default)]
    expires_in: i64,
    #[serde(default)]
    error: String,
}

/// Builds a host-side OAuth refresher for Claude Code's `.credentials.json`
/// bundle. Preserves all account metadata and unknown JSON fields while
/// updating `accessToken`, `refreshToken` (when rotated), and `expiresAt`.
pub fn claude_oauth_refresher(
    token_url: impl Into<String>,
    client_id: impl Into<String>,
) -> RefreshAuthFn {
    let token_url = Arc::new(token_url.into());
    let client_id = Arc::new(client_id.into());
    let client = oauth_http_client();
    Arc::new(move |current: String| {
        let token_url = Arc::clone(&token_url);
        let client_id = Arc::clone(&client_id);
        let client = client.clone();
        Box::pin(async move {
            let parsed = parse_claude_auth(&current)
                .ok_or_else(|| io::Error::other("invalid Claude OAuth bundle"))?;
            let mut root: Value = serde_json::from_str(&current)
                .map_err(|e| io::Error::other(format!("decode Claude OAuth JSON: {e}")))?;
            let resp = client
                .post(token_url.as_str())
                .header(reqwest::header::ACCEPT, "application/json")
                .json(&serde_json::json!({
                    "grant_type": "refresh_token",
                    "refresh_token": parsed.claude_ai_oauth.refresh_token,
                    "client_id": client_id.as_str(),
                }))
                .send()
                .await
                .map_err(|e| io::Error::other(format!("Claude OAuth refresh request: {e}")))?;
            let status = resp.status();
            let body: OAuthRefreshResponse = resp
                .json()
                .await
                .map_err(|e| io::Error::other(format!("Claude OAuth refresh decode: {e}")))?;
            if !status.is_success() {
                return Err(io::Error::other(format!(
                    "Claude OAuth refresh refused ({status} {})",
                    body.error
                )));
            }
            if body.access_token.is_empty() || body.expires_in <= 0 {
                return Err(io::Error::other(
                    "Claude OAuth refresh response missing access_token or expires_in",
                ));
            }
            let expires_at =
                (Utc::now() + chrono::Duration::seconds(body.expires_in)).timestamp_millis();
            let oauth = root
                .get_mut("claudeAiOauth")
                .and_then(Value::as_object_mut)
                .ok_or_else(|| io::Error::other("missing claudeAiOauth object"))?;
            oauth.insert("accessToken".into(), Value::String(body.access_token));
            if !body.refresh_token.is_empty() {
                oauth.insert("refreshToken".into(), Value::String(body.refresh_token));
            }
            oauth.insert("expiresAt".into(), Value::from(expires_at));
            serde_json::to_string(&root)
                .map_err(|e| io::Error::other(format!("encode Claude OAuth JSON: {e}")))
        })
    })
}

/// Builds a host-side OAuth refresher for Codex's `auth.json` ChatGPT bundle.
/// Preserves `auth_mode`, `account_id`, and unknown JSON fields while updating
/// `tokens.access_token`, `tokens.refresh_token` / `tokens.id_token` (when
/// returned), and `last_refresh`.
pub fn codex_oauth_refresher(
    token_url: impl Into<String>,
    client_id: impl Into<String>,
) -> RefreshAuthFn {
    let token_url = Arc::new(token_url.into());
    let client_id = Arc::new(client_id.into());
    let client = oauth_http_client();
    Arc::new(move |current: String| {
        let token_url = Arc::clone(&token_url);
        let client_id = Arc::clone(&client_id);
        let client = client.clone();
        Box::pin(async move {
            let parsed = parse_codex_auth(&current)
                .ok_or_else(|| io::Error::other("invalid Codex OAuth bundle"))?;
            let mut root: Value = serde_json::from_str(&current)
                .map_err(|e| io::Error::other(format!("decode Codex OAuth JSON: {e}")))?;
            let resp = client
                .post(token_url.as_str())
                .header(reqwest::header::ACCEPT, "application/json")
                .json(&serde_json::json!({
                    "grant_type": "refresh_token",
                    "refresh_token": parsed.tokens.refresh_token,
                    "client_id": client_id.as_str(),
                }))
                .send()
                .await
                .map_err(|e| io::Error::other(format!("Codex OAuth refresh request: {e}")))?;
            let status = resp.status();
            let body: OAuthRefreshResponse = resp
                .json()
                .await
                .map_err(|e| io::Error::other(format!("Codex OAuth refresh decode: {e}")))?;
            if !status.is_success() {
                return Err(io::Error::other(format!(
                    "Codex OAuth refresh refused ({status} {})",
                    body.error
                )));
            }
            if body.access_token.is_empty() {
                return Err(io::Error::other(
                    "Codex OAuth refresh response missing access_token",
                ));
            }
            let obj = root
                .as_object_mut()
                .ok_or_else(|| io::Error::other("Codex OAuth root is not an object"))?;
            obj.insert(
                "last_refresh".into(),
                Value::String(Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true)),
            );
            let tokens = obj
                .get_mut("tokens")
                .and_then(Value::as_object_mut)
                .ok_or_else(|| io::Error::other("missing tokens object"))?;
            tokens.insert("access_token".into(), Value::String(body.access_token));
            if !body.refresh_token.is_empty() {
                tokens.insert("refresh_token".into(), Value::String(body.refresh_token));
            }
            if !body.id_token.is_empty() {
                tokens.insert("id_token".into(), Value::String(body.id_token));
            }
            serde_json::to_string(&root)
                .map_err(|e| io::Error::other(format!("encode Codex OAuth JSON: {e}")))
        })
    })
}

#[cfg(test)]
#[path = "auth_sync_tests.rs"]
mod tests;
