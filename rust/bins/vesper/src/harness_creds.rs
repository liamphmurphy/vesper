//! Hands workspace secrets to the parts of Vesper that authenticate a
//! harness, as Go's `vesper app`, `serve` and `runner` hand `secrets.Service`
//! to `runs.Service`, the runner, and the microVM backend's login savers.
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
use vesper_runner::chatmodels::{
    QueuedListings, SecretReader, antigravity_auth_refreshed, claude_auth_refreshed,
    codex_auth_refreshed, key_secret,
};
use vesper_runner::engine::microvm_backend::{MicroVmConfig, SaveAuthFn};
use vesper_runner::engine::prepare::parse_codex_auth_scope;
use vesper_runner::engine::runner_lifecycle::Runner;
use vesper_runner::engine::signin::SecretStorer;
use vesper_runner::runs::Service as RunsService;

/// The workspace secret store behind the runner's and catalog's seams.
pub(crate) struct WorkspaceSecrets(SecretsService);

impl WorkspaceSecrets {
    /// Without a `secret_box` every reveal fails as "no secrets key", which
    /// the catalog reports and the runner skips, as Go does.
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
/// workspace secrets. `isolated` (Go `config.IsolatesBackend`): runs happen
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
/// saves its login to (Go `Runner.Secrets` and `Runner.StoreSecret`).
pub(crate) fn configure_runner(runner: &mut Runner, secrets: &Arc<WorkspaceSecrets>) {
    runner.secrets = Some(Arc::clone(secrets) as Arc<dyn SecretReader>);
    runner.store_secret = Some(Arc::clone(secrets) as Arc<dyn SecretStorer>);
}

/// Saves logins a VM refreshed back to the workspace (Go `buildAuthSavers`).
/// A refresh token is single-use, so an unsaved rotation signs the harness
/// out on the next run.
pub(crate) fn configure_auth_savers(cfg: &mut MicroVmConfig, secrets: &Arc<WorkspaceSecrets>) {
    cfg.save_claude_auth = Some(auth_saver(
        secrets,
        HARNESS_CLAUDE_CODE,
        claude_auth_refreshed,
    ));
    cfg.save_codex_auth = Some(auth_saver(secrets, HARNESS_CODEX, codex_auth_refreshed));
    cfg.save_antigravity_auth = Some(auth_saver(
        secrets,
        HARNESS_ANTIGRAVITY,
        antigravity_auth_refreshed,
    ));
}

/// Replaces `harness`'s login in the workspace the scope names, only when
/// `refreshed(current, next)` accepts it: `next` comes from a VM an agent
/// could write to.
fn auth_saver(
    secrets: &Arc<WorkspaceSecrets>,
    harness: &'static str,
    refreshed: fn(&str, &str) -> bool,
) -> SaveAuthFn {
    let secrets = Arc::clone(secrets);
    Arc::new(move |scope: String, auth: String| {
        let secrets = Arc::clone(&secrets);
        Box::pin(async move {
            let (ws, _) = parse_codex_auth_scope(&scope).map_err(io::Error::other)?;
            secrets
                .0
                .replace(ws, key_secret(harness), |current| {
                    refreshed(current, &auth).then(|| auth.clone())
                })
                .await
                .map_err(|e| io::Error::other(e.to_string()))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use vesper_core::auth::hash_password;
    use vesper_db::testdb;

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
}
