//! Starting a queued run: its workspace and setup.
//!
//! Setup builds on `prepare.rs`, `checkpoint.rs`, `repomap.rs`,
//! `testenv.rs` and `dependencies.rs`; the parts of those still stubbed are
//! listed in `runner.rs`.

use super::execution::{Ctx, db, one};
use super::prepare::SecretDecision;
use super::runner_lifecycle::Runner;
use crate::store::models::Run;
use crate::store::runner as qr;
use vesper_core::error::AppError;

/// Whether the spec grants `scope` outright.
pub use vesper_harness::core::scope_allowed as allowed_scope;

/// Names the workspace a run executes in.
pub fn ws_id(run: &Run) -> String {
    run.id.to_string()
}

/// Kept as a no-op after delegated worktrees were removed.
pub fn child_dir(_run: &Run) -> String {
    String::new()
}

/// Whether the plan injects the secret `name`.
pub fn has_secret(plan: &[SecretDecision], name: &str) -> bool {
    plan.iter().any(|d| d.name == name && d.injected)
}

impl Runner {
    /// Creates a run's workspace: in a folder on the person's machine when
    /// they turned host folders on and this runner has a folder configured,
    /// otherwise as the backend always has.
    pub async fn ensure_workspace(&self, ctx: &Ctx, run: &Run) -> Result<(), AppError> {
        let id = run.id.to_string();
        let hf = match &self.caps.host_folders {
            Some(hf) if !hf.host_workspaces_dir().is_empty() => hf,
            _ => {
                return self
                    .backend
                    .ensure_workspace(&ctx.cancel, &id)
                    .await
                    .map_err(AppError::internal);
            }
        };
        let on = one(qr::host_folder_workspaces(&self.pool, run.workspace_id).await)?;
        if !on {
            return self
                .backend
                .ensure_workspace(&ctx.cancel, &id)
                .await
                .map_err(AppError::internal);
        }
        let folder = hf
            .ensure_host_workspace(&ctx.cancel, &id)
            .await
            .map_err(AppError::internal)?;
        if folder.is_empty() {
            return Ok(());
        }
        qr::set_run_workspace_host_path(&self.pool, run.id, Some(&folder))
            .await
            .map_err(db)
    }

}
#[cfg(test)]
mod fixtures {
use super::*;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::json;

use vesper_harness::agentdef::HARNESS_LOCAL;

use super::super::backend::{ExecSpec, Process};
use super::super::chat::{idle_chat, lock_run_chat};
use super::super::checkpoint::SCRIPT_TIMEOUT;
use super::super::prepare::SSH_KEY_ENV;
use super::super::process::capture_process;
use super::super::repomap::REPO_MAP_EVENT;
use super::super::runner_lifecycle::{RunCtx, redact};
use super::super::subagent_worktree::last_lines;
use super::super::testenv::{take_test_files, test_files_script};
use crate::runs::{self, VERB_RUN_FAILED, is_chat_purpose};
use crate::store::{chat as qc, runs as qs};

#[cfg(test)]
impl Runner {
    /// Prepares a queued run's workspace and marks it running; its first
    /// turn (created at dispatch) is picked up by the next tick.
    pub(crate) async fn start(self: &Arc<Self>, ctx: &Ctx, run: Run) {
        let mut c = match self.load(run.id).await {
            Ok(c) => c,
            Err(err) => {
                tracing::error!(run = %run.id, %err, "load run");
                return;
            }
        };
        if let Err(err) = self.check_spec(&c.spec) {
            self.fail_start(ctx, &c, err.to_string()).await;
            return;
        }
        let mut plan = match self.plan_secrets(ctx, run.workspace_id, &c.spec).await {
            Ok(p) => p,
            Err(err) => {
                self.fail_start(ctx, &c, format!("Couldn't read secrets: {err}"))
                    .await;
                return;
            }
        };
        let chat = is_chat_purpose(&c.run.purpose);
        if chat {
            plan = match self.chat_secret_plan(plan, &c.spec) {
                Ok(p) => p,
                Err(err) => {
                    self.fail_start(ctx, &c, err.to_string()).await;
                    return;
                }
            };
        }
        if self.cfg.require_harness_key
            && let Some(secret) = self.harness_key_secret(&c.spec)
            && !secret.is_empty()
            && !has_secret(&plan, &secret)
        {
            let msg = format!(
                "No {secret} secret: add an API key in Settings → Connections & secrets, then dispatch again."
            );
            self.fail_start(ctx, &c, msg).await;
            return;
        }
        let mut env = match self.secret_env(ctx, run.workspace_id, &plan).await {
            Ok(env) => env,
            Err(err) => {
                self.fail_start(ctx, &c, format!("Couldn't decrypt secrets: {err}"))
                    .await;
                return;
            }
        };
        let repo_access =
            allowed_scope(&c.spec, "repo:read") || allowed_scope(&c.spec, "repo:write");
        // Setup may clone a private repo even when the agent can only read
        // it. A runner without a secrets store has nothing to reveal.
        if env.get("GH_TOKEN").is_none_or(String::is_empty)
            && repo_access
            && let Some(secrets) = &self.secrets
            && let Ok(v) = secrets.reveal(run.workspace_id, "git:pat").await
        {
            env.insert("GH_TOKEN".into(), v);
        }
        // Same for the SSH key: setup clones over SSH even when the agent
        // only reads.
        if env.get(SSH_KEY_ENV).is_none_or(String::is_empty)
            && repo_access
            && let Some(secrets) = &self.secrets
            && let Ok(v) = secrets.reveal(run.workspace_id, "git:ssh").await
        {
            env.insert(SSH_KEY_ENV.into(), v);
        }
        if chat
            && !allowed_scope(&c.spec, "repo:write")
            && let Err(err) = self.scrub_chat_git_env(&mut env, "")
        {
            self.fail_start(ctx, &c, err.to_string()).await;
            return;
        }
        let setup_start = Instant::now();
        if chat {
            let Ok(Some(sess)) = qc::chat_session_for_run(&self.pool, Some(c.run.id)).await else {
                self.fail_start(ctx, &c, "Could not find the chat for recovery.".into())
                    .await;
                return;
            };
            let Ok(previous) = qr::previous_chat_workspaces(&self.pool, c.run.id, sess.id).await
            else {
                self.fail_start(ctx, &c, "Could not find earlier workspaces.".into())
                    .await;
                return;
            };
            for old in previous {
                if let Err(err) = self.checkpoint(ctx, old.id).await {
                    self.fail_start(
                        ctx,
                        &c,
                        format!("Could not save an earlier chat workspace: {err}"),
                    )
                    .await;
                    return;
                }
            }
        }
        // Recovering earlier work can take minutes; a run cancelled
        // meanwhile must not get a workspace nobody records, so it would
        // never be removed.
        match qr::lock_run_no_wait(&self.pool, run.id).await {
            Ok(Some(cur)) if cur.state == "starting" => {}
            Ok(_) => return,
            Err(err) => {
                tracing::error!(run = %run.id, label = %c.label, %err, "recheck run before setup");
                return;
            }
        }
        if let Err(err) = self.ensure_workspace(ctx, &run).await {
            self.fail_start(ctx, &c, format!("Couldn't create the workspace: {err}"))
                .await;
            return;
        }
        // Record workspace_volume immediately so failed, timed-out, or
        // cancelled setups are tracked and never orphan allocated workspace
        // disks.
        let vol = run.id.to_string();
        if let Err(err) = qr::set_run_workspace(&self.pool, run.id, Some(&vol)).await {
            let _ = self
                .backend
                .remove_workspace(&tokio_util::sync::CancellationToken::new(), &vol)
                .await;
            self.fail_start(ctx, &c, format!("Couldn't record the workspace: {err}"))
                .await;
            return;
        }
        c.run.workspace_volume = Some(vol);
        let branch = match self.branch_name(&c.agent.handle, &c.label, &c.title) {
            Ok(b) => b,
            Err(err) => {
                self.fail_start(ctx, &c, err.to_string()).await;
                return;
            }
        };
        let ident = match self.run_commit_env(ctx, &c).await {
            Ok(ident) => ident,
            Err(err) => {
                self.fail_start(ctx, &c, format!("Couldn't load the commit author: {err}"))
                    .await;
                return;
            }
        };
        env.extend(ident.clone());
        let author = |k: &str| ident.get(k).cloned().unwrap_or_default();
        let mut script = match self.setup_script_with_checkpoint(
            "",
            "",
            "",
            "",
            &branch,
            &author("GIT_AUTHOR_NAME"),
            &author("GIT_AUTHOR_EMAIL"),
            &c.spec.setup,
        ) {
            Ok(s) => s,
            Err(err) => {
                self.fail_start(ctx, &c, err.to_string()).await;
                return;
            }
        };
        if self.wants_repo_map(&c) {
            match self.base_commit_script("", "") {
                Ok(s) => script = format!("{script}\n{s}"),
                Err(err) => {
                    self.fail_start(ctx, &c, err.to_string()).await;
                    return;
                }
            }
        }
        // The repository's test environment: install its tools, or, the
        // first time, report the files a first recipe is inferred from.
        let test_repo = self.test_env_repo(ctx, &c).await;
        let (recipe, has_recipe) = self.load_test_env(ctx, &c, &test_repo).await;
        if chat {
            script = match self.chat_setup_script(ctx, &c).await {
                Ok(s) => s,
                Err(err) => {
                    self.fail_start(
                        ctx,
                        &c,
                        format!("Couldn't prepare the chat workspace: {err}"),
                    )
                    .await;
                    return;
                }
            };
            let done = match self.chat_setup_credentials_done(&c) {
                Ok(d) => d,
                Err(err) => {
                    self.fail_start(
                        ctx,
                        &c,
                        format!("Couldn't prepare the chat workspace: {err}"),
                    )
                    .await;
                    return;
                }
            };
            let test_env = self
                .chat_test_environment_script(ctx, &c)
                .await
                .unwrap_or_default();
            script = format!("{script}\n{done}{test_env}");
        } else {
            script = format!("{script}\n{}", recipe.nix_install_script());
            if !test_repo.is_empty() && !has_recipe && c.spec.services.is_empty() {
                script.push_str(&test_files_script());
            }
        }
        self.event(
            ctx,
            run.id,
            "lifecycle",
            json!({"state": "starting", "runner": self.cfg.id, "backend": self.backend.name(), "branch": branch}),
        )
        .await;
        let mut output = String::new();
        let mut tail = String::new();
        let mut base_commit = None;
        if c.spec.harness == HARNESS_LOCAL && chat && !allowed_scope(&c.spec, "repo:write") {
            // Pure conversation local-model chats run in-process on the
            // runner host and don't need to boot a microVM just to run mkdir.
            self.add_timing(run.id, setup_start.elapsed(), Duration::ZERO)
                .await;
        } else {
            let spec = ExecSpec {
                name: format!("vesper-setup-{}", run.id),
                argv: vec!["sh".into(), "-c".into(), script],
                env: env.clone(),
                ..Default::default()
            };
            let proc: Arc<dyn Process> = match self
                .backend
                .start(&ctx.cancel, &run.id.to_string(), spec)
                .await
            {
                Ok(p) => Arc::from(p),
                Err(err) => {
                    self.fail_start(
                        ctx,
                        &c,
                        format!("Couldn't start the workspace setup: {err}"),
                    )
                    .await;
                    return;
                }
            };
            let sup = self.supervise(ctx, &c, Arc::clone(&proc), SCRIPT_TIMEOUT, None, None);
            let (out, code, mut err) = capture_process(ctx, proc.as_ref()).await;
            let stopped = sup.stop().await;
            if ctx.is_cancelled() {
                return;
            }
            if chat && self.finish_stopped_chat_setup(ctx, &c).await {
                return;
            }
            if stopped.expired {
                err = Some(match err {
                    Some(e) => format!("{e}\nworkspace setup timed out"),
                    None => "workspace setup timed out".into(),
                });
            }
            self.add_timing(run.id, setup_start.elapsed(), Duration::ZERO)
                .await;
            let test_files;
            (output, test_files) = take_test_files(&redact(&out, &env));
            if let Some((log, commit, r#ref)) = self.take_base_commit(&output) {
                output = log;
                base_commit = Some((commit, r#ref));
            }
            let failed = err.is_some() || code != 0;
            output = self.record_environment(ctx, &c, &output, failed).await;
            tail = last_lines(&output, 30);
            if failed {
                self.fail_start(
                    ctx,
                    &c,
                    format!("Workspace setup failed (exit {code}):\n{tail}"),
                )
                .await;
                return;
            }
            self.infer_test_env(ctx, &c, &test_repo, test_files.as_ref())
                .await;
        }
        if chat {
            self.record_recovered_chat_checkpoints(ctx, run.id, &output)
                .await;
        }
        if let Some((commit, r#ref)) = base_commit.filter(|(commit, _)| !commit.is_empty()) {
            self.event(
                ctx,
                run.id,
                "lifecycle",
                json!({"state": REPO_MAP_EVENT, "commit": commit, "ref": r#ref}),
            )
            .await;
        }
        self.event(
            ctx,
            run.id,
            "lifecycle",
            json!({"state": "workspace_ready", "branch": branch, "log": tail}),
        )
        .await;

        match self.mark_running(ctx, &c.run, c.agent.id).await {
            Ok(()) => {
                tracing::info!(run = %run.id, label = %c.label, branch = %branch, "run started")
            }
            Err(err) => tracing::error!(run = %run.id, label = %c.label, %err, "mark running"),
        }
    }

    async fn fail_start(&self, ctx: &Ctx, c: &RunCtx, msg: String) {
        tracing::warn!(run = %c.run.id, label = %c.label, reason = %msg, "run failed to start");
        self.end(ctx, c, "failed", &msg, VERB_RUN_FAILED).await;
    }

    /// Moves a set-up run to running, unless it was stopped meanwhile: a
    /// cancelled run stays as it is, and a stopped chat goes back to waiting
    /// on its person.
    async fn mark_running(
        &self,
        ctx: &Ctx,
        run: &Run,
        agent_id: uuid::Uuid,
    ) -> Result<(), AppError> {
        let chat = is_chat_purpose(&run.purpose);
        let mut tx = self.pool.begin().await.map_err(db)?;
        let sess = if chat {
            Some(lock_run_chat(&mut tx, run.id, run.workspace_id).await?)
        } else {
            None
        };
        let cur = one(qs::lock_run(&mut *tx, run.id).await)?;
        if let Some(token) = ctx.execution {
            let live = cur.execution_token == Some(token)
                && cur
                    .execution_expires_at
                    .is_some_and(|t| t > chrono::Utc::now());
            if !live {
                return Err(AppError::internal("setup execution lease was lost"));
            }
        }
        if let Some(sess) = sess.filter(|_| cur.state == "paused") {
            idle_chat(&mut tx, &sess, &cur, "idle").await?;
            self.runs_service()
                .resume_interrupted_chat(&mut tx, sess.id, run.id, None, 0)
                .await?;
            return tx.commit().await.map_err(db);
        }
        if cur.state != "starting" {
            return tx.commit().await.map_err(db); // cancelled while setting up
        }
        one(qs::set_run_state(&mut *tx, run.id, "running", None, None).await)?;
        qs::add_run_event(
            &mut *tx,
            run.id,
            "lifecycle",
            &json!({"state": "running", "mode": "managed"}),
        )
        .await
        .map_err(db)?;
        runs::recompute_agent_status(&mut tx, agent_id)
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)
    }
}
}
