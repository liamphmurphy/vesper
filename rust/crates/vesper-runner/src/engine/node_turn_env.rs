//! The test environment of a Node Link turn. The legacy runner turn path
//! installed the repository's recipe packages, inferred a recipe for a
//! first-time repository, and started the recipe's services (exposing
//! `TEST_DATABASE_URL` and friends) before the harness ran; a Node Link
//! executor drives the harness itself, so it asks the runner for the same
//! here (see `MicroVmNodeTurnExecutor`).

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::json;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::execution::Ctx;
use super::runner_lifecycle::{RunCtx, Runner};
use super::runner_start::allowed_scope;
use super::services::TurnEnvironment;
use super::testenv::take_test_files;
use crate::runs::PURPOSE_CHAT;

/// What a Node Link main turn's environment gives its harness launch.
#[derive(Default)]
pub struct NodeTurnEnvironment {
    /// What the recipe's services expose (e.g. `TEST_DATABASE_URL`).
    pub env: HashMap<String, String>,
    /// Networks the harness joins.
    pub networks: Vec<String>,
    /// The running environment; the caller must `stop()` it.
    pub environment: Option<Arc<TurnEnvironment>>,
}

/// A coding chat with an active repository: the only run the legacy path
/// set a test environment up for.
fn has_test_environment(c: &RunCtx) -> bool {
    c.run.purpose == PURPOSE_CHAT
        && allowed_scope(&c.spec, "repo:write")
        && c.chat_repo_at_start
            .as_deref()
            .is_some_and(|r| !r.is_empty())
}

impl Runner {
    /// Legacy parity for a Node Link main turn. A coding chat on a repository
    /// runs its test environment setup in the run workspace (installing the
    /// recipe's packages, inferring a recipe on first sight). Every main turn
    /// then gets its turn environment, as the legacy runner gave every turn:
    /// the recipe's services, the Docker API, and the VM policy env. A known
    /// recipe's services start alongside the setup, as before. `script_env`
    /// is the turn's launch env (credentials for private dependencies); the
    /// setup output is redacted of its values.
    ///
    /// Never fails the turn: a problem becomes a `test_environment_failed`
    /// lifecycle event and the turn goes on with what came up.
    pub async fn prepare_node_turn_environment(
        self: &Arc<Self>,
        cancel: &CancellationToken,
        run_id: Uuid,
        key: &str,
        script_env: &HashMap<String, String>,
    ) -> NodeTurnEnvironment {
        let ctx = Ctx::new(cancel.clone());
        let Ok(c) = self.load(run_id).await else {
            return NodeTurnEnvironment::default();
        };
        let mut started = None;
        if has_test_environment(&c) {
            let repo = self.test_env_repo(&ctx, &c).await;
            if self.load_test_env(&ctx, &c, &repo).await.1 {
                started = Some(self.start_turn_environment(&ctx, &c, key));
            }
            if let Some(script) = self.chat_test_environment_script(&ctx, &c).await {
                let (output, err) = self
                    .run_script_output(&ctx, run_id, "test-environment", &script, script_env)
                    .await;
                if !ctx.is_cancelled() {
                    // Infer even when the setup failed: a repository whose
                    // dependency install always fails still gets a recipe.
                    let (_, test_files) = take_test_files(&output);
                    self.infer_test_env(&ctx, &c, &repo, test_files.as_ref())
                        .await;
                    if let Some(err) = err {
                        self.emit_lifecycle(
                            &ctx,
                            &c,
                            json!({"state": "test_environment_failed", "reason": err.to_string()}),
                        )
                        .await;
                    }
                }
            }
        }
        if ctx.is_cancelled() {
            if let Some(te) = started {
                te.stop().await;
            }
            return NodeTurnEnvironment::default();
        }
        let te = match started {
            Some(te) => te,
            None => self.start_turn_environment(&ctx, &c, key),
        };
        let mut env = HashMap::new();
        let (networks, failure) = te.wait(&mut env).await;
        if !failure.is_empty() {
            te.stop().await;
            if !ctx.is_cancelled() {
                self.emit_lifecycle(
                    &ctx,
                    &c,
                    json!({"state": "test_environment_failed", "reason": failure}),
                )
                .await;
            }
            return NodeTurnEnvironment::default();
        }
        NodeTurnEnvironment {
            env,
            networks,
            environment: Some(te),
        }
    }

    /// A gate-scoped turn environment for a PrGate or PushStage job with no
    /// live turn environment (push staging after the turn ended). The
    /// recipe's packages persist in the run VM's profile from the turn's
    /// setup, so this only starts the environment; gates wait for it through
    /// `service_env`. The caller must `stop()` it.
    pub async fn start_node_job_environment(
        self: &Arc<Self>,
        cancel: &CancellationToken,
        run_id: Uuid,
        key: &str,
    ) -> Option<Arc<TurnEnvironment>> {
        let ctx = Ctx::new(cancel.clone());
        let c = self.load(run_id).await.ok()?;
        Some(self.start_turn_environment(&ctx, &c, key))
    }
}

#[cfg(test)]
#[path = "node_turn_env_tests.rs"]
mod tests;
