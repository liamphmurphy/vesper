//! Hands workspace secrets to the parts of Vesper that authenticate a
//! harness: the secrets service goes to the runs service, the runner, and the
//! microVM backend's login savers.
//!
//! Without them the chat catalog lists models with each harness CLI on the
//! host (so Claude vanishes from the picker when the host has no `claude`),
//! runs start without their harness login (`agy` answers "Authentication
//! required"), and a login a VM refreshes is never saved back.

use std::io;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::secrets::SecretBox;
use vesper_db::secrets::{Service as SecretsService, SetInput};
use vesper_harness::agentdef::{HARNESS_ANTIGRAVITY, HARNESS_CLAUDE_CODE, HARNESS_CODEX};
use vesper_node_proto::RefreshedLogin;
use vesper_runner::chatmodels::{QueuedListings, SecretReader, save_refreshed_login};
use vesper_runner::engine::microvm_backend::{MicroVmConfig, SaveAuthFn};
use vesper_runner::engine::prepare::parse_codex_auth_scope;
use vesper_runner::engine::runner_lifecycle::Runner;
use vesper_runner::engine::signin::SecretStorer;
use vesper_runner::runs::Service as RunsService;

/// The workspace secret store behind the runner's and catalog's seams.
pub(crate) struct WorkspaceSecrets(SecretsService);

impl WorkspaceSecrets {
    /// Without a `secret_box` every reveal fails as "no secrets key", which
    /// the catalog reports and the runner skips.
    pub(crate) fn new(pool: PgPool, secret_box: Option<Arc<SecretBox>>) -> Arc<Self> {
        Arc::new(Self(SecretsService::new(pool, secret_box)))
    }
}

impl SecretReader for WorkspaceSecrets {
    fn reveal<'a>(&'a self, ws: Uuid, name: &'a str) -> BoxFuture<'a, Result<String, AppError>> {
        Box::pin(self.0.reveal(ws, name))
    }
}

impl SecretStorer for WorkspaceSecrets {
    fn store<'a>(
        &'a self,
        ws: Uuid,
        by: Uuid,
        name: &'a str,
        value: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            let input = SetInput {
                name: name.to_owned(),
                value: value.to_owned(),
                grants_scope: String::new(),
            };
            self.0.set(ws, by, input).await.map(|_| ())
        })
    }
}

/// Gives the API's runs service (chat model catalog and selection) the
/// workspace secrets. `isolated`: runs happen
/// in microVMs, so a harness needs its stored key and a plan login's models
/// are listed by a runner rather than a CLI on this host.
pub(crate) fn configure_runs(
    runs: &mut RunsService,
    secrets: &Arc<WorkspaceSecrets>,
    pool: &PgPool,
    isolated: bool,
) {
    runs.secrets = Some(Arc::clone(secrets) as Arc<dyn SecretReader>);
    runs.require_harness_key = isolated;
    runs.plan_models =
        isolated.then(|| Arc::new(QueuedListings::new(pool.clone())).plan_models_fn());
}

/// Gives a runner the secrets it injects into runs and the store a sign-in
/// saves its login to.
pub(crate) fn configure_runner(runner: &mut Runner, secrets: &Arc<WorkspaceSecrets>) {
    runner.secrets = Some(Arc::clone(secrets) as Arc<dyn SecretReader>);
    runner.store_secret = Some(Arc::clone(secrets) as Arc<dyn SecretStorer>);
}

/// Saves logins a VM refreshed back to the workspace.
/// A refresh token is single-use, so an unsaved rotation signs the harness
/// out on the next run.
pub(crate) fn configure_auth_savers(cfg: &mut MicroVmConfig, secrets: &Arc<WorkspaceSecrets>) {
    cfg.save_claude_auth = Some(auth_saver(secrets, HARNESS_CLAUDE_CODE));
    cfg.save_codex_auth = Some(auth_saver(secrets, HARNESS_CODEX));
    cfg.save_antigravity_auth = Some(auth_saver(secrets, HARNESS_ANTIGRAVITY));
}

/// Where the microVM backend saves a login a VM rotated.
pub(crate) enum LoginSaving<'a> {
    /// `vesper app`: straight into its own workspace secrets.
    Workspace(&'a Arc<WorkspaceSecrets>),
    /// A zero-DB node (`vesper runner connect`): back to the control plane
    /// when a turn in that workspace settles.
    ControlPlane(&'a Arc<LoginOutbox>),
}

impl LoginSaving<'_> {
    pub(crate) fn configure(&self, cfg: &mut MicroVmConfig) {
        match self {
            LoginSaving::Workspace(secrets) => configure_auth_savers(cfg, secrets),
            LoginSaving::ControlPlane(outbox) => {
                cfg.save_claude_auth = Some(outbox.saver(HARNESS_CLAUDE_CODE));
                cfg.save_codex_auth = Some(outbox.saver(HARNESS_CODEX));
                cfg.save_antigravity_auth = Some(outbox.saver(HARNESS_ANTIGRAVITY));
            }
        }
    }
}

/// The logins a zero-DB node's VMs rotated, waiting to go back to the
/// control plane: in the next heartbeat's `RefreshedLogins` when the server
/// takes it, else in the next settled turn's `TurnComplete`. A refresh token
/// is single-use: without this the control plane keeps the spent one and
/// hands it to every later turn. It lives in memory only (a login is a
/// credential), so sending it promptly is what keeps a node restart from
/// losing one. The backend only saves a validated, newer
/// refresh, so the newest per `(scope, harness)` wins. Having a saver also
/// lets the backend's auth coordinator track rotations, so this node's next
/// VM boots with the newest login even before the control plane has it.
#[derive(Default)]
pub(crate) struct LoginOutbox {
    pending: std::sync::Mutex<std::collections::BTreeMap<(String, &'static str), String>>,
}

impl LoginOutbox {
    fn saver(self: &Arc<Self>, harness: &'static str) -> SaveAuthFn {
        let outbox = Arc::clone(self);
        Arc::new(move |scope: String, auth: String| {
            outbox
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert((scope, harness), auth);
            Box::pin(async { Ok(()) })
        })
    }

    /// Puts back logins [`Self::take`] handed out that never reached the
    /// control plane, unless a newer rotation for the same harness and scope
    /// arrived meanwhile.
    pub(crate) fn give_back(&self, logins: Vec<RefreshedLogin>) {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for login in logins {
            let harness = match login.harness.as_str() {
                HARNESS_CLAUDE_CODE => HARNESS_CLAUDE_CODE,
                HARNESS_CODEX => HARNESS_CODEX,
                HARNESS_ANTIGRAVITY => HARNESS_ANTIGRAVITY,
                _ => continue,
            };
            pending.entry((login.scope, harness)).or_insert(login.login);
        }
    }

    /// Takes the logins waiting for workspace `ws` (a turn's
    /// `PreparedTurnSpec::workspace_id`).
    pub(crate) fn take(&self, ws: &str) -> Vec<RefreshedLogin> {
        let Ok(ws) = Uuid::parse_str(ws) else {
            return Vec::new();
        };
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let keys: Vec<_> = pending
            .keys()
            .filter(|(scope, _)| parse_codex_auth_scope(scope).is_ok_and(|(s, _)| s == ws))
            .cloned()
            .collect();
        keys.into_iter()
            .filter_map(|key| {
                let login = pending.remove(&key)?;
                Some(RefreshedLogin {
                    harness: key.1.to_owned(),
                    scope: key.0,
                    login,
                })
            })
            .collect()
    }
}

/// Replaces `harness`'s login in the workspace the scope names, when it is a
/// valid refresh of the stored one (`save_refreshed_login`).
fn auth_saver(secrets: &Arc<WorkspaceSecrets>, harness: &'static str) -> SaveAuthFn {
    let secrets = Arc::clone(secrets);
    Arc::new(move |scope: String, auth: String| {
        let secrets = Arc::clone(&secrets);
        Box::pin(async move {
            let (ws, _) = parse_codex_auth_scope(&scope).map_err(io::Error::other)?;
            // A refusal is logged by `save_refreshed_login`; only a failed
            // write is worth the backend retrying.
            save_refreshed_login(&secrets.0, ws, harness, &auth)
                .await
                .map(drop)
                .map_err(|e| io::Error::other(e.to_string()))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use vesper_core::auth::hash_password;
    use vesper_db::testdb;
    use vesper_runner::chatmodels::key_secret;

    /// 32 zero bytes, base64.
    const KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";

    fn claude_login(token: &str, expires_in_ms: i64) -> String {
        let expires_at = chrono::Utc::now().timestamp_millis() + expires_in_ms;
        serde_json::json!({"claudeAiOauth": {
            "accessToken": format!("sk-ant-oat01-{token}"),
            "refreshToken": format!("sk-ant-ort01-{token}"),
            "expiresAt": expires_at,
        }})
        .to_string()
    }

    #[tokio::test]
    async fn secrets_reach_runs_runner_and_refresh_saves() {
        let db = testdb::new().await.expect("test database");
        let pool = db.pool.clone();
        vesper_db::seed::run(
            &pool,
            &vesper_db::seed::Options {
                demo: false,
                user_name: String::new(),
                user_email: String::new(),
            },
            hash_password,
        )
        .await
        .expect("seed");
        let (ws,): (Uuid,) = sqlx::query_as("SELECT id FROM workspaces LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("workspace");
        let (user,): (Uuid,) = sqlx::query_as("SELECT id FROM users LIMIT 1")
            .fetch_one(&pool)
            .await
            .expect("user");

        let sbox = SecretBox::new(KEY).expect("key").map(Arc::new);
        let secrets = WorkspaceSecrets::new(pool.clone(), sbox);
        let anthropic = key_secret(HARNESS_CLAUDE_CODE);
        let first = claude_login("a", 3_600_000);
        SecretStorer::store(&*secrets, ws, user, anthropic, &first)
            .await
            .expect("store");
        assert_eq!(
            SecretReader::reveal(&*secrets, ws, anthropic)
                .await
                .expect("reveal"),
            first
        );

        // The API's catalog needs the stored key and asks a runner for a plan
        // login's models only when runs are isolated.
        let mut runs = RunsService::new(pool.clone());
        configure_runs(&mut runs, &secrets, &pool, true);
        assert!(runs.secrets.is_some() && runs.require_harness_key && runs.plan_models.is_some());
        configure_runs(&mut runs, &secrets, &pool, false);
        assert!(runs.secrets.is_some() && !runs.require_harness_key && runs.plan_models.is_none());

        let mut cfg = MicroVmConfig::default();
        configure_auth_savers(&mut cfg, &secrets);
        let save = cfg.save_claude_auth.expect("claude saver");
        let scope = ws.to_string();

        // A login that isn't a refresh of the stored one is ignored.
        let stale = claude_login("b", 60_000);
        save(scope.clone(), stale).await.expect("save stale");
        assert_eq!(secrets.reveal(ws, anthropic).await.unwrap(), first);

        let next = claude_login("c", 7_200_000);
        save(scope, next.clone()).await.expect("save refreshed");
        assert_eq!(secrets.reveal(ws, anthropic).await.unwrap(), next);

        db.close().await;
    }

    /// A zero-DB node has savers for every plan-login harness (so its VMs'
    /// rotations are tracked at all), and what they save waits for a settled
    /// turn of the same workspace, newest first, handed out once.
    #[tokio::test]
    async fn zero_db_node_queues_rotated_logins_for_the_control_plane() {
        let outbox = Arc::new(LoginOutbox::default());
        let mut cfg = MicroVmConfig::default();
        LoginSaving::ControlPlane(&outbox).configure(&mut cfg);
        let (claude, codex) = (
            cfg.save_claude_auth.expect("claude saver"),
            cfg.save_codex_auth.expect("codex saver"),
        );
        assert!(cfg.save_antigravity_auth.is_some(), "antigravity saver");

        let (ws, other) = (Uuid::new_v4(), Uuid::new_v4());
        claude(ws.to_string(), claude_login("a", 60_000))
            .await
            .unwrap();
        let newest = claude_login("b", 3_600_000);
        claude(ws.to_string(), newest.clone()).await.unwrap();
        codex(ws.to_string(), "{\"codex\":1}".into()).await.unwrap();
        claude(other.to_string(), claude_login("c", 60_000))
            .await
            .unwrap();

        let mut got = outbox.take(&ws.to_string());
        got.sort_by(|a, b| a.harness.cmp(&b.harness));
        assert_eq!(got.len(), 2, "{got:?}");
        assert_eq!(
            (got[0].harness.as_str(), got[0].login.as_str()),
            (HARNESS_CLAUDE_CODE, newest.as_str())
        );
        assert_eq!(got[0].scope, ws.to_string());
        assert_eq!(got[1].harness, HARNESS_CODEX);
        assert!(outbox.take(&ws.to_string()).is_empty(), "handed out once");
        assert!(outbox.take("not-a-workspace").is_empty());
        assert_eq!(outbox.take(&other.to_string()).len(), 1);

        // A login handed back after a failed send waits again, unless the
        // VM rotated a newer one meanwhile.
        outbox.give_back(got.clone());
        let newer = claude_login("d", 7_200_000);
        claude(ws.to_string(), newer.clone()).await.unwrap();
        outbox.give_back(got);
        let mut again = outbox.take(&ws.to_string());
        again.sort_by(|a, b| a.harness.cmp(&b.harness));
        assert_eq!(again.len(), 2, "{again:?}");
        assert_eq!(again[0].login, newer, "the newer rotation wins");
        assert_eq!(again[1].harness, HARNESS_CODEX);
    }
}
