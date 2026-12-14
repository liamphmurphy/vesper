//! Writes the plain-language explanation on host command approval cards.
//!
//! A host shell card is created with `explanation_state = 'pending'`
//! (`policy::tool`). This worker claims it and asks, in order:
//!
//! 1. the person's own local model (fast tier, else default), in-process;
//! 2. unless the chat is Local Only, the chat's harness at its fast tier, as
//!    a tool-less control-plane job ([`ControlPlaneJobMeta::ToolExplanation`],
//!    settled by [`settle_tool_explanation`]).
//!
//! The command is redacted before either sees it, and the model only ever
//! explains: the card's risk flags come from Vesper's own parser and the
//! person still decides. Writing the explanation updates the card, which
//! fires `approval.updated`, so the Mac app refetches it. The worker itself
//! never wakes on `approval.updated` (see [`run_approval_explainer`]).

use std::time::Duration;

use sqlx::PgPool;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_harness::agentdef::{EXPLORER_AGENT, HARNESS_LOCAL, HARNESSES, SUBAGENT_TIER_FAST};
use vesper_runner::chatmodels::{decode_subagent_tier_rules, resolve_subagent_from_models};
use vesper_runner::localmodel::{self, ChatCompletionRequest, ChatMessage};
use vesper_runner::policy::command_explain::{
    EXPLAIN_SYSTEM_PROMPT, clean_explanation, explain_prompt,
};
use vesper_runner::store::approval_explanations::{self as qexplain, ClaimedExplanation};
use vesper_runner::store::runner as qr;

use crate::workers::{ControlPlaneJobMeta, enqueue_control_plane_job_run_with_options};

/// How long a local model may take to explain one command.
const LOCAL_EXPLAIN_TIMEOUT: Duration = Duration::from_secs(25);
/// How often the queue is checked without a wake-up.
const EXPLAIN_POLL_INTERVAL: Duration = Duration::from_secs(15);
/// Cards claimed per pass.
const EXPLAIN_BATCH: i64 = 4;
const EXPLAIN_BATCH_USIZE: usize = EXPLAIN_BATCH as usize;

/// Runs until `cancel`, explaining queued cards on every wake-up (the
/// `vesper_work` `approval_explanation` notification, sent only when a card is
/// queued) and every [`EXPLAIN_POLL_INTERVAL`].
///
/// Never wake it on `approval.updated`: each pass updates `approval_requests`,
/// so it would wake itself in a loop.
pub(crate) async fn run_approval_explainer(
    pool: PgPool,
    secret_box: Option<std::sync::Arc<vesper_core::secrets::SecretBox>>,
    mut wake_rx: mpsc::Receiver<()>,
    cancel: CancellationToken,
) {
    let explainer = Explainer {
        pool,
        local: LocalExplainer::Pool { secret_box },
    };
    let mut ticker = tokio::time::interval(EXPLAIN_POLL_INTERVAL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            () = cancel.cancelled() => return,
            _ = ticker.tick() => {}
            res = wake_rx.recv() => {
                if res.is_none() {
                    return;
                }
            }
        }
        explainer.explain_all_queued(&cancel).await;
    }
}

/// Where the local model answer comes from: the workspace's configured
/// providers, or a canned answer in tests.
pub(crate) enum LocalExplainer {
    Pool {
        secret_box: Option<std::sync::Arc<vesper_core::secrets::SecretBox>>,
    },
    #[cfg(test)]
    Canned(Option<(String, String)>),
}

pub(crate) struct Explainer {
    pub(crate) pool: PgPool,
    pub(crate) local: LocalExplainer,
}

/// Why the local model gave no explanation.
enum LocalMiss {
    /// No enabled local provider or model.
    NoModel,
    /// The call failed, timed out or said nothing usable.
    Failed,
}

impl Explainer {
    /// Passes until the queue is empty: a full batch may leave cards queued
    /// whose wake-up was already spent.
    pub(crate) async fn explain_all_queued(&self, cancel: &CancellationToken) {
        while self.explain_queued(cancel).await == EXPLAIN_BATCH_USIZE && !cancel.is_cancelled() {}
    }

    /// One pass: gives up stale explanations, then explains up to
    /// [`EXPLAIN_BATCH`] queued cards. Returns how many it claimed.
    pub(crate) async fn explain_queued(&self, cancel: &CancellationToken) -> usize {
        if let Err(err) = qexplain::give_up_stale_explanations(&self.pool).await {
            tracing::warn!(err = %err, "give up stale approval explanations");
        }
        let claimed = match qexplain::claim_pending_explanations(&self.pool, EXPLAIN_BATCH).await {
            Ok(c) => c,
            Err(err) => {
                tracing::warn!(err = %err, "claim approval explanations");
                return 0;
            }
        };
        let count = claimed.len();
        for job in claimed {
            if cancel.is_cancelled() {
                // Hand it back for the next start.
                let _ = sqlx::query(
                    "UPDATE approval_requests SET explanation_state = 'pending', explanation_claimed_at = NULL \
                     WHERE id = $1 AND explanation_state = 'generating'",
                )
                .bind(job.id)
                .execute(&self.pool)
                .await;
                continue;
            }
            self.explain(&job, cancel).await;
        }
        count
    }

    async fn explain(&self, job: &ClaimedExplanation, cancel: &CancellationToken) {
        let prompt = explain_prompt(&job.command);
        let local = self.ask_local(job.workspace_id, &prompt, cancel).await;
        match local {
            Ok((text, model)) => {
                self.finish(job.id, &text, &model).await;
                return;
            }
            Err(miss) => {
                let local_only = self.local_only(job).await;
                if local_only || job.run_harness == HARNESS_LOCAL {
                    let state = match miss {
                        LocalMiss::NoModel => "unavailable",
                        LocalMiss::Failed => "failed",
                    };
                    self.end(job.id, state).await;
                    return;
                }
            }
        }
        if !self.enqueue_harness_job(job, &prompt).await {
            self.end(job.id, "unavailable").await;
        }
    }

    async fn local_only(&self, job: &ClaimedExplanation) -> bool {
        let svc = self.local_service();
        match svc
            .effective_local_only(job.workspace_id, None, None, job.chat_id)
            .await
        {
            Ok((on, _)) => on,
            // Unsure: keep the command on the machine.
            Err(_) => true,
        }
    }

    fn local_service(&self) -> localmodel::Service {
        let secret_box = match &self.local {
            LocalExplainer::Pool { secret_box } => secret_box.clone(),
            #[cfg(test)]
            LocalExplainer::Canned(_) => None,
        };
        localmodel::Service {
            pool: self.pool.clone(),
            secret_box,
            http: None,
            apple_foundation_token: None,
        }
    }

    async fn ask_local(
        &self,
        ws: Uuid,
        prompt: &str,
        cancel: &CancellationToken,
    ) -> Result<(String, String), LocalMiss> {
        #[cfg(test)]
        if let LocalExplainer::Canned(answer) = &self.local {
            return answer
                .as_ref()
                .and_then(|(t, m)| clean_explanation(t).map(|t| (t, m.clone())))
                .ok_or(LocalMiss::NoModel);
        }
        let svc = self.local_service();
        let resolved = match svc.resolve_local_model(ws, "fast").await {
            Ok(v) => Ok(v),
            Err(_) => svc.resolve_local_model(ws, "default").await,
        };
        let Ok((prov, model, api_key)) = resolved else {
            return Err(LocalMiss::NoModel);
        };
        let req = ChatCompletionRequest {
            base_url: prov.base_url,
            api_key,
            model: model.clone(),
            messages: vec![
                ChatMessage {
                    role: "system".into(),
                    content: EXPLAIN_SYSTEM_PROMPT.into(),
                    ..ChatMessage::default()
                },
                ChatMessage {
                    role: "user".into(),
                    content: prompt.to_owned(),
                    ..ChatMessage::default()
                },
            ],
            ..ChatCompletionRequest::default()
        };
        let call_cancel = cancel.child_token();
        let client = localmodel::Client::new(None);
        let res = tokio::time::timeout(
            LOCAL_EXPLAIN_TIMEOUT,
            client.chat_completion_stream(&req, &mut |_| {}, &call_cancel),
        )
        .await;
        match res {
            Ok(Ok(out)) => clean_explanation(&out.content)
                .map(|t| (t, model))
                .ok_or(LocalMiss::Failed),
            Ok(Err(err)) => {
                tracing::debug!(err = %err, "local approval explanation failed");
                Err(LocalMiss::Failed)
            }
            Err(_) => {
                call_cancel.cancel();
                Err(LocalMiss::Failed)
            }
        }
    }

    /// Queues the explanation on the chat's harness at its fast tier.
    /// `false` when it couldn't be queued.
    async fn enqueue_harness_job(&self, job: &ClaimedExplanation, prompt: &str) -> bool {
        let harness = if job.run_harness.trim().is_empty() {
            HARNESSES[0]
        } else {
            job.run_harness.trim()
        };
        let rules = match qr::workspace_runner_settings(&self.pool, job.workspace_id).await {
            Ok(Some(cfg)) => decode_subagent_tier_rules(
                &serde_json::to_vec(&cfg.subagent_tier_models).unwrap_or_default(),
            ),
            _ => Default::default(),
        };
        let fast = resolve_subagent_from_models(
            harness,
            &job.run_model,
            "",
            EXPLORER_AGENT,
            SUBAGENT_TIER_FAST,
            "",
            &[],
            &rules.for_harness(harness),
        );
        let model = if fast.model.trim().is_empty() {
            job.run_model.trim().to_owned()
        } else {
            fast.model
        };
        let effort = if fast.effort.is_empty() {
            "low".to_owned()
        } else {
            fast.effort
        };
        let meta = ControlPlaneJobMeta::ToolExplanation {
            approval_id: job.id,
            workspace_id: job.workspace_id,
            model_used: model.clone(),
        };
        let instructions = format!(
            "{EXPLAIN_SYSTEM_PROMPT}\nYou have no tools and need none: answer from the command alone.\n"
        );
        enqueue_control_plane_job_run_with_options(
            &self.pool,
            job.workspace_id,
            job.chat_owner,
            harness,
            &model,
            &instructions,
            prompt,
            &meta,
            &[("effort", effort.as_str())],
        )
        .await
        .is_some()
    }

    async fn finish(&self, id: Uuid, text: &str, model: &str) {
        if let Err(err) = qexplain::finish_explanation(&self.pool, id, text, model).await {
            tracing::warn!(err = %err, approval = %id, "save approval explanation");
        }
    }

    async fn end(&self, id: Uuid, state: &str) {
        if let Err(err) = qexplain::end_explanation(&self.pool, id, state).await {
            tracing::warn!(err = %err, approval = %id, "end approval explanation");
        }
    }
}

/// Settles a [`ControlPlaneJobMeta::ToolExplanation`] run: its reply is the
/// explanation when the run completed with usable text.
pub(crate) async fn settle_tool_explanation(
    pool: &PgPool,
    approval_id: Uuid,
    model_used: &str,
    state: &str,
    outcome: Option<&str>,
) {
    let text = (state == "completed")
        .then_some(outcome)
        .flatten()
        .and_then(clean_explanation);
    let res = match text {
        Some(text) => qexplain::finish_explanation(pool, approval_id, &text, model_used).await,
        None => qexplain::end_explanation(pool, approval_id, "failed").await,
    };
    if let Err(err) = res {
        tracing::warn!(err = %err, approval = %approval_id, "settle approval explanation");
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;
    use vesper_core::auth::hash_password;
    use vesper_core::config::BlobConfig;
    use vesper_db::testdb;

    use super::*;

    async fn card(pool: &PgPool, run_id: Uuid, chat_id: Uuid, command: &str) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO approval_requests \
             (workspace_id, run_id, chat_id, agent_id, scope, action_summary, action_detail, risk_summary, explanation_state) \
             SELECT r.workspace_id, r.id, $2, r.agent_id, 'tests:run', 'Run on your Mac: ' || $3, \
               jsonb_build_object('tool_name', 'Bash', 'tool_input', jsonb_build_object('command', $3::text)), \
               'Harness tool requested this exact input', 'pending' \
             FROM runs r WHERE r.id = $1 RETURNING id",
        )
        .bind(run_id)
        .bind(chat_id)
        .bind(command)
        .fetch_one(pool)
        .await
        .expect("insert card")
    }

    async fn explanation(pool: &PgPool, id: Uuid) -> (String, String, String) {
        sqlx::query_as(
            "SELECT explanation_state, explanation, explanation_model FROM approval_requests WHERE id = $1",
        )
        .bind(id)
        .fetch_one(pool)
        .await
        .expect("read card")
    }

    /// Seeds the database and starts a chat with one queued run. Keep the
    /// returned directory alive: it holds the blob store.
    async fn chat_with_run(pool: &PgPool) -> (tempfile::TempDir, Uuid, Uuid) {
        vesper_db::seed::run(pool, &vesper_db::seed::Options::default(), hash_password)
            .await
            .expect("seed database");
        let me = vesper_db::identity::get_local_user(pool)
            .await
            .expect("query local user")
            .expect("seeded local user");
        let dir = tempfile::tempdir().expect("tempdir");
        let blobs = Arc::new(vesper_core::blob::Store::new(&BlobConfig {
            dir: dir.path().join("blobs"),
            buckets: vec!["artifacts".to_owned()],
            artifact_bucket: "artifacts".to_owned(),
        }));
        let runs = vesper_http::runs_service(pool.clone(), blobs, |_| {});
        let chat = runs
            .start_chat(
                me.workspace_id,
                me.id,
                vesper_runner::runs::chat::ChatInput {
                    title: "Explain".into(),
                    ..Default::default()
                },
            )
            .await
            .expect("start chat");
        let mut msg = vesper_runner::runs::chat::ChatMessageInput::default();
        msg.body = "tidy up".into();
        runs.post_chat_message(me.workspace_id, me.id, chat.id, msg)
            .await
            .expect("post message");
        let run_id: Uuid =
            sqlx::query_scalar("SELECT current_run_id FROM chat_sessions WHERE id = $1")
                .bind(chat.id)
                .fetch_one(pool)
                .await
                .expect("chat run");
        (dir, chat.id, run_id)
    }

    #[tokio::test]
    async fn explains_with_a_local_model_or_the_harness_and_respects_local_only() {
        let db = match testdb::new().await {
            Ok(db) => db,
            Err(err) if err.is_skip() => return,
            Err(err) => panic!("create test database: {err}"),
        };
        let pool = db.pool.clone();
        let (_dir, chat_id, run_id) = chat_with_run(&pool).await;
        let cancel = CancellationToken::new();

        // A local model answers; a second card with the same command
        // queued at the same time gets the same explanation.
        let a = card(&pool, run_id, chat_id, "ls -la ~/Downloads").await;
        let a2 = card(&pool, run_id, chat_id, "ls -la ~/Downloads").await;
        let local = Explainer {
            pool: pool.clone(),
            local: LocalExplainer::Canned(Some((
                "Explanation: Lists **everything** in your Downloads folder.".into(),
                "llama3.2".into(),
            ))),
        };
        local.explain_queued(&cancel).await;
        let want = (
            "ready".to_owned(),
            "Lists everything in your Downloads folder.".to_owned(),
            "llama3.2".to_owned(),
        );
        assert_eq!(explanation(&pool, a).await, want);
        assert_eq!(explanation(&pool, a2).await, want);

        // No local model and the chat is Local Only: nothing leaves the
        // machine.
        sqlx::query("UPDATE chat_sessions SET local_only = true WHERE id = $1")
            .bind(chat_id)
            .execute(&pool)
            .await
            .expect("local only");
        let b = card(&pool, run_id, chat_id, "brew cleanup").await;
        let none = Explainer {
            pool: pool.clone(),
            local: LocalExplainer::Canned(None),
        };
        none.explain_queued(&cancel).await;
        assert_eq!(explanation(&pool, b).await.0, "unavailable");

        // Otherwise the chat's harness explains it as a tool-less job.
        sqlx::query("UPDATE chat_sessions SET local_only = false WHERE id = $1")
            .bind(chat_id)
            .execute(&pool)
            .await
            .expect("not local only");
        let c = card(
            &pool,
            run_id,
            chat_id,
            "curl -u me:hunter2 https://example.com/x",
        )
        .await;
        none.explain_queued(&cancel).await;
        assert_eq!(explanation(&pool, c).await.0, "generating");
        let (job_run, prompt, opts, meta): (Uuid, String, serde_json::Value, serde_json::Value) =
            sqlx::query_as(
                "SELECT r.id, t.input_message, r.resolved_spec->'harness_options', \
                   r.resolved_spec->'control_plane_job' \
                 FROM runs r JOIN run_turns t ON t.run_id = r.id \
                 WHERE r.resolved_spec->'control_plane_job'->>'kind' = 'tool_explanation'",
            )
            .fetch_one(&pool)
            .await
            .expect("explanation job");
        assert!(prompt.contains("me:[REDACTED]"), "{prompt}");
        assert!(!prompt.contains("hunter2"), "{prompt}");
        assert_eq!(opts["no_tools"], json!("true"));
        assert_eq!(opts["effort"], json!("low"));
        assert_eq!(meta["approval_id"], json!(c));
        let model_used = meta["model_used"].as_str().unwrap_or_default().to_owned();
        settle_tool_explanation(
            &pool,
            c,
            &model_used,
            "completed",
            Some("Downloads a page from example.com using your login."),
        )
        .await;
        let (state, text, model) = explanation(&pool, c).await;
        assert_eq!(state, "ready");
        assert_eq!(text, "Downloads a page from example.com using your login.");
        assert_eq!(model, model_used);
        let _ = job_run;

        // A failed job leaves the card without one.
        let d = card(&pool, run_id, chat_id, "make clean").await;
        none.explain_queued(&cancel).await;
        settle_tool_explanation(&pool, d, "m", "failed", None).await;
        assert_eq!(explanation(&pool, d).await.0, "failed");

        db.close().await;
    }

    /// The approval notifications committed since the last call: the
    /// `approval.updated` hints and `approval_explanation` wake-ups. Reads up
    /// to a marker sent now; Postgres delivers notifications in commit order,
    /// so nothing committed earlier can arrive after it.
    async fn approval_notifications(
        pool: &PgPool,
        listener: &mut sqlx::postgres::PgListener,
    ) -> Vec<String> {
        sqlx::query("SELECT pg_notify('vesper_work', 'test_marker')")
            .execute(pool)
            .await
            .expect("send marker");
        let mut seen = Vec::new();
        loop {
            let n = tokio::time::timeout(Duration::from_secs(10), listener.recv())
                .await
                .expect("marker arrives")
                .expect("receive notification");
            let payload = n.payload();
            if payload == "test_marker" {
                return seen;
            }
            if payload == "approval_explanation" || payload.contains("approval.updated") {
                seen.push(format!("{}:{payload}", n.channel()));
            }
        }
    }

    /// A pass with nothing to do changes nothing and sends nothing; claiming
    /// and finishing a card tell clients but never wake the explainer again.
    /// Before, every pass sent `approval.updated`, which woke the next pass:
    /// the explainer spun and the Mac app refetched every chat query nonstop.
    #[tokio::test]
    async fn explainer_passes_never_wake_the_explainer() {
        let db = match testdb::new().await {
            Ok(db) => db,
            Err(err) if err.is_skip() => return,
            Err(err) => panic!("create test database: {err}"),
        };
        let pool = db.pool.clone();
        let (_dir, chat_id, run_id) = chat_with_run(&pool).await;
        let cancel = CancellationToken::new();
        let explainer = Explainer {
            pool: pool.clone(),
            local: LocalExplainer::Canned(Some(("Lists your files.".into(), "llama3.2".into()))),
        };
        // Its own connection: one taken from the small test pool is never
        // returned, and the explainer then waits for a free one.
        let mut listener = sqlx::postgres::PgListener::connect(&db.url)
            .await
            .expect("connect listener");
        listener
            .listen_all(["vesper_changes", "vesper_work"])
            .await
            .expect("listen");

        explainer.explain_queued(&cancel).await;
        assert_eq!(
            approval_notifications(&pool, &mut listener).await,
            Vec::<String>::new(),
            "an idle pass sent notifications"
        );

        let id = card(&pool, run_id, chat_id, "ls").await;
        let queued = approval_notifications(&pool, &mut listener).await;
        assert!(
            queued.contains(&"vesper_work:approval_explanation".to_owned()),
            "{queued:?}"
        );

        explainer.explain_queued(&cancel).await;
        assert_eq!(explanation(&pool, id).await.0, "ready");
        let explained = approval_notifications(&pool, &mut listener).await;
        assert!(
            explained.iter().any(|n| n.contains("approval.updated")),
            "clients must hear about the explanation: {explained:?}"
        );
        assert!(
            !explained
                .iter()
                .any(|n| n.ends_with(":approval_explanation")),
            "the pass woke the explainer: {explained:?}"
        );

        explainer.explain_queued(&cancel).await;
        assert_eq!(
            approval_notifications(&pool, &mut listener).await,
            Vec::<String>::new(),
            "an idle pass after the work sent notifications"
        );

        // More cards than one batch: one wake-up explains them all.
        let mut many = Vec::new();
        for i in 0..=EXPLAIN_BATCH {
            many.push(card(&pool, run_id, chat_id, &format!("ls {i}")).await);
        }
        explainer.explain_all_queued(&cancel).await;
        for id in many {
            assert_eq!(explanation(&pool, id).await.0, "ready");
        }

        db.close().await;
    }
}
