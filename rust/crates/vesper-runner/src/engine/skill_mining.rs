//! Friction-based skill mining: claims queued `skill_mining_jobs`, extracts
//! reusable `SKILL.md` playbooks via the originating chat's Fast-tier harness
//! or local model, enforces anti-spam and fingerprint-suppression guards, and
//! stages proposals in `skill_proposals`. Port of
//! `server/internal/runner/skill_mining.go`.
//!
//! `process_skill_mining` takes `&self`, so a claimed job runs inline when
//! capacity is available (`self.active() < self.capacity()`). Production skill
//! mining is claimed by `AppWorkers` and executed on Node Link runners; the
//! runner-side path here is no longer called by the runner's loops.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::Deserialize;
use tokio::io;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::agentdef::{
    EXPLORER_AGENT, HARNESS_LOCAL, HarnessOptions, OPTION_NO_TOOLS, Resolved, SUBAGENT_TIER_FAST,
    is_eval_spec,
};
use vesper_harness::core::{Turn, TurnResult, Usage, Workspace};
use vesper_harness::instructions::instruction_files;
use vesper_harness::registry::for_configured;
use vesper_harness::session::{PolicyDecision, SessionCallbacks, SessionHarness, SessionIo};

use super::backend::{ExecSpec, Process};
use super::chat::ChatTurnCode;
use super::execution::{Ctx, cancellable};
use super::local_turn::{LOCAL_COMPACT_CONTEXT_THRESHOLD, local_model_context_window};
use super::prepare::{harness_key, turn_wrapper};
use super::process::CONTROL_TIMEOUT;
use super::runner_lifecycle::{RunCtx, Runner, TOKEN_ENV};
use super::runner_start::has_secret;
use crate::chatmodels::{Catalog, auto_effort, decode_subagent_tier_rules};
use crate::localmodel::{self, ChatCompletionRequest, ChatMessage, KIND_APPLE_FOUNDATION};
use crate::personas::store::get_persona;
use crate::runs::chat_personas::{chat_request_text, chat_speaker_id};
use crate::runs::pr_gates::TRIGGER_PR_GATE_REMEDIATION;
use crate::store::models::RunTurn;
use crate::store::skill_mining::{
    ActiveSkill, CHAT_MINING_COOLDOWN, EnqueueMiningJobRequest, MAX_PENDING_AUTO_MINED, MiningJob,
    MiningPayload, Proposal, ProposeRequest, SkillMiningStore, build_extraction_prompt,
    fingerprint_of, parse_extraction_response,
};
use crate::store::{chat as qc, chat_spaces as qcs, runner as qr};

const LOCAL_EXTRACT_TIMEOUT: Duration = Duration::from_secs(90);
const CLOUD_EXTRACT_TIMEOUT: Duration = Duration::from_secs(2 * 60);

impl Runner {
    /// Claims and runs at most one ready friction-based skill mining job if a
    /// runner slot is available. Live chat/ticket turns take slots first; this
    /// No production loop calls this any more (`AppWorkers` dispatches skill
    /// mining to Node Link runners); it remains for its tests until the
    /// runner-side extraction code is retired.
    pub async fn process_skill_mining(&self, ctx: &Ctx) {
        let svc = SkillMiningStore::new(self.pool.clone());
        let ready = match cancellable(ctx, svc.has_ready_mining_job()).await {
            Ok(ready) => ready,
            Err(err) => {
                if !ctx.is_cancelled() {
                    tracing::warn!(%err, "check ready skill mining jobs");
                }
                return;
            }
        };
        if !ready {
            return;
        }
        if self.active() >= self.capacity() {
            return;
        }
        let job = match cancellable(ctx, svc.claim_next_mining_job()).await {
            Ok(Some(job)) => job,
            Ok(None) => return,
            Err(err) => {
                if !ctx.is_cancelled() {
                    tracing::warn!(%err, "claim skill mining job");
                }
                return;
            }
        };
        self.run_skill_mining_job(ctx, &svc, job).await;
    }

    /// Requeues orphaned running skill mining jobs left behind by a crashed
    /// runner, or marks them failed once `MAX_MINING_ATTEMPTS` is reached.
    pub async fn recover_skill_mining_jobs(&self, ctx: &Ctx) {
        let svc = SkillMiningStore::new(self.pool.clone());
        if let Err(err) = cancellable(ctx, svc.recover_stuck_mining_jobs()).await
            && !ctx.is_cancelled()
        {
            tracing::warn!(%err, "recover stuck skill mining jobs");
        }
    }

    async fn run_skill_mining_job(&self, ctx: &Ctx, svc: &SkillMiningStore, job: MiningJob) {
        let finish = |status: &'static str,
                      skip_reason: String,
                      last_err: String,
                      prop_id: Option<Uuid>| {
            let svc = svc.clone();
            let job_id = job.id;
            let chat_id = job.chat_id;
            let source = job.source_kind.clone();
            async move {
                match tokio::time::timeout(
                    CONTROL_TIMEOUT,
                    svc.finish_mining_job(
                        job_id,
                        chat_id,
                        status,
                        &skip_reason,
                        &last_err,
                        prop_id,
                    ),
                )
                .await
                {
                    Ok(Ok(())) => {}
                    Ok(Err(err)) => {
                        tracing::warn!(job = %job_id, %source, status, %err, "finish skill mining job");
                    }
                    Err(_) => {
                        tracing::warn!(job = %job_id, %source, status, err = "context deadline exceeded", "finish skill mining job");
                    }
                }
            }
        };

        // Deterministic anti-spam gate before spending any tokens.
        if job.source_kind != "manual" {
            match cancellable(ctx, svc.count_pending_auto_mined(job.workspace_id)).await {
                Ok(pending) if pending >= MAX_PENDING_AUTO_MINED => {
                    finish("skipped", "pending_cap_reached".into(), String::new(), None).await;
                    return;
                }
                Ok(_) => {}
                Err(err) => {
                    finish(
                        "failed",
                        String::new(),
                        format!("count pending proposals: {err}"),
                        None,
                    )
                    .await;
                    return;
                }
            }
        }

        let active_skills =
            match cancellable(ctx, svc.list_active_skills(job.workspace_id, "", "")).await {
                Ok(skills) => skills,
                Err(err) => {
                    finish(
                        "failed",
                        String::new(),
                        format!("list active skills: {err}"),
                        None,
                    )
                    .await;
                    return;
                }
            };
        let rejected = match cancellable(ctx, svc.recent_rejected(job.workspace_id, 12)).await {
            Ok(rej) => rej,
            Err(err) => {
                finish(
                    "failed",
                    String::new(),
                    format!("list rejected skills: {err}"),
                    None,
                )
                .await;
                return;
            }
        };

        let (raw_output, model_used, skip_reason) = match self
            .extract_skill_for_job(ctx, &job, &active_skills, &rejected)
            .await
        {
            Ok(res) => res,
            Err(err) => {
                tracing::warn!(job = %job.id, source = %job.source_kind, %err, "skill mining extractor failed");
                finish("failed", String::new(), err.to_string(), None).await;
                return;
            }
        };
        if !skip_reason.is_empty() {
            finish("skipped", skip_reason, String::new(), None).await;
            return;
        }

        let extracted = match parse_extraction_response(&raw_output) {
            Ok(ex) => ex,
            Err(err) => {
                tracing::warn!(job = %job.id, source = %job.source_kind, %err, "parse skill extraction response");
                finish("failed", String::new(), err.to_string(), None).await;
                return;
            }
        };
        if extracted.action == "skip" {
            finish("skipped", extracted.skip_reason, String::new(), None).await;
            return;
        }

        let (scope, target_id) = resolve_mined_target(&job, &extracted.scope);
        let fp = fingerprint_of(&scope, &target_id, &extracted.name);
        if job.source_kind != "manual" {
            match cancellable(ctx, svc.has_rejected_fingerprint(job.workspace_id, &fp)).await {
                Ok(true) => {
                    finish("skipped", "previously_rejected".into(), String::new(), None).await;
                    return;
                }
                Ok(false) => {}
                Err(err) => {
                    finish(
                        "failed",
                        String::new(),
                        format!("check rejected fingerprint: {err}"),
                        None,
                    )
                    .await;
                    return;
                }
            }
        }

        let evidence = if extracted.evidence_summary.is_empty() {
            job.payload.trigger_summary.clone()
        } else {
            extracted.evidence_summary
        };
        let prop = match cancellable(
            ctx,
            svc.propose(ProposeRequest {
                workspace_id: job.workspace_id,
                chat_id: job.chat_id,
                kind: "auto_mined".into(),
                scope: scope.clone(),
                target_id,
                name: extracted.name,
                description: extracted.description,
                body: extracted.body,
                rationale: extracted.rationale,
                replaces_skill: extracted.replaces_skill,
                resolved_skill_count: active_skills.len(),
                source_kind: job.source_kind.clone(),
                source_run_id: job.run_id,
                source_turn_id: job.turn_id,
                source_event_id: job.source_event_id.clone(),
                evidence_summary: evidence,
                fingerprint: fp,
                model_used: model_used.clone(),
            }),
        )
        .await
        {
            Ok(prop) => prop,
            Err(err) => {
                finish(
                    "failed",
                    String::new(),
                    format!("stage skill proposal: {err}"),
                    None,
                )
                .await;
                return;
            }
        };
        tracing::info!(
            job = %job.id,
            source = %job.source_kind,
            proposal = %prop.id,
            name = %prop.name,
            scope = %scope,
            model = %model_used,
            "mined skill proposal"
        );
        finish("proposed", String::new(), String::new(), Some(prop.id)).await;
    }

    /// Routes extraction to the originating chat's harness Fast tier for
    /// normal chats, and to the workspace's local model for `local_only` chats
    /// (or as fallback when no cloud harness is configured).
    ///
    /// Returns `(raw_output, model_used, skip_reason)`.
    async fn extract_skill_for_job(
        &self,
        ctx: &Ctx,
        job: &MiningJob,
        active_skills: &[ActiveSkill],
        rejected: &[Proposal],
    ) -> Result<(String, String, String), AppError> {
        let use_local =
            job.local_only || job.harness == HARNESS_LOCAL || job.harness.trim().is_empty();
        if use_local {
            match self
                .extract_skill_local(ctx, job, active_skills, rejected)
                .await
            {
                Ok((raw, model)) => return Ok((raw, model, String::new())),
                Err(lerr) => {
                    if job.local_only {
                        return Ok((String::new(), String::new(), "local_only_no_model".into()));
                    }
                    // If harness was empty and no local model exists, skip cleanly instead of failing.
                    if job.harness.trim().is_empty() {
                        return Ok((String::new(), String::new(), "no_extractor_model".into()));
                    }
                    return Err(lerr);
                }
            }
        }

        match self
            .extract_skill_cloud_fast(ctx, job, active_skills, rejected)
            .await
        {
            Ok((raw, model)) => Ok((raw, model, String::new())),
            Err(cerr) => {
                // If the cloud harness key isn't configured, try local model before failing.
                if let Ok((lraw, lmodel)) = self
                    .extract_skill_local(ctx, job, active_skills, rejected)
                    .await
                {
                    return Ok((lraw, lmodel, String::new()));
                }
                Err(cerr)
            }
        }
    }

    async fn extract_skill_local(
        &self,
        ctx: &Ctx,
        job: &MiningJob,
        active_skills: &[ActiveSkill],
        rejected: &[Proposal],
    ) -> Result<(String, String), AppError> {
        let lm_svc = localmodel::Service {
            pool: self.pool.clone(),
            secret_box: self.secret_box.clone(),
            http: None,
            apple_foundation_token: None,
        };
        let (prov, model_name, api_key) =
            match lm_svc.resolve_local_model(job.workspace_id, "fast").await {
                Ok(v) => v,
                Err(_) => {
                    lm_svc
                        .resolve_local_model(job.workspace_id, "default")
                        .await?
                }
            };
        let ctx_window = local_model_context_window(&prov, &model_name);
        let compact = prov.kind == KIND_APPLE_FOUNDATION
            || (ctx_window > 0 && ctx_window <= LOCAL_COMPACT_CONTEXT_THRESHOLD);
        let (sys_prompt, user_prompt) =
            build_extraction_prompt(job, active_skills, rejected, compact);

        let req = ChatCompletionRequest {
            base_url: prov.base_url,
            api_key,
            model: model_name.clone(),
            messages: vec![
                ChatMessage {
                    role: "system".into(),
                    content: sys_prompt,
                    ..ChatMessage::default()
                },
                ChatMessage {
                    role: "user".into(),
                    content: user_prompt,
                    ..ChatMessage::default()
                },
            ],
            ..ChatCompletionRequest::default()
        };
        let tctx = ctx.child();
        let client = localmodel::Client::new(None);
        let res = tokio::time::timeout(
            LOCAL_EXTRACT_TIMEOUT,
            client.chat_completion_stream(&req, &mut |_| {}, &tctx.cancel),
        )
        .await
        .map_err(|_| {
            tctx.cancel.cancel();
            AppError::internal("local skill extraction timed out")
        })?
        .map_err(AppError::internal)?;
        Ok((res.content, format!("local:{model_name}")))
    }

    async fn extract_skill_cloud_fast(
        &self,
        ctx: &Ctx,
        job: &MiningJob,
        active_skills: &[ActiveSkill],
        rejected: &[Proposal],
    ) -> Result<(String, String), AppError> {
        let spec = self.fast_mining_spec(ctx, job).await;
        let h = for_configured(&spec.harness, &self.cfg.model_prices, &Usage::default())
            .map_err(AppError::internal)?;
        let sh = h
            .as_session()
            .ok_or_else(|| AppError::internal("harness does not support bidirectional sessions"))?;

        let mut env = self.mining_env(ctx, job, &spec).await?;
        let (sys_prompt, user_prompt) =
            build_extraction_prompt(job, active_skills, rejected, false);

        let ws_name = format!("skill-mine-{}", job.id);
        self.backend
            .ensure_workspace(&ctx.cancel, &ws_name)
            .await
            .map_err(AppError::internal)?;

        let run_result = async {
            let ws = Workspace {
                dir: self.backend.workspace_dir(&ws_name),
                mcp_url: self.cfg.mcp_url.clone(),
                token_env: TOKEN_ENV.to_string(),
                container_sandbox: self.backend.isolates(),
                ..Workspace::default()
            };
            let h_turn = Turn {
                spec: spec.clone(),
                prompt: user_prompt,
                ..Turn::default()
            };
            let inv = sh
                .session_invocation(&ws, &h_turn)
                .map_err(AppError::internal)?;
            let section = format!("{sys_prompt}\n");
            let (placed, _) = instruction_files(&spec.harness, section.as_bytes());
            let mut files: HashMap<String, Vec<u8>> = HashMap::new();
            files.extend(inv.files);
            files.extend(placed);
            env.extend(inv.env);

            let mut argv = turn_wrapper();
            argv.extend(inv.argv);
            let tctx = ctx.child();
            let proc: Arc<dyn Process> = Arc::from(
                self.backend
                    .start(
                        &tctx.cancel,
                        &ws_name,
                        ExecSpec {
                            name: format!("vesper-{ws_name}"),
                            argv,
                            env,
                            files,
                            ..ExecSpec::default()
                        },
                    )
                    .await
                    .map_err(AppError::internal)?,
            );
            let res = read_toolless_session_turn(
                &tctx,
                proc,
                sh,
                &ws,
                &h_turn,
                CLOUD_EXTRACT_TIMEOUT,
                "skill mining allows no tools",
            )
            .await?;
            let model_label = if spec.model.is_empty() {
                spec.harness.clone()
            } else {
                format!("{}:{}", spec.harness, spec.model)
            };
            Ok((res.final_text, model_label))
        }
        .await;

        if let Err(rerr) = self
            .backend
            .remove_workspace(&ctx.without_cancel().cancel, &ws_name)
            .await
        {
            tracing::warn!(workspace = %ws_name, err = %rerr, "remove skill mining workspace");
        }
        run_result
    }

    /// Builds a tool-less, read-only Fast-tier spec on the originating chat's
    /// harness using the workspace's configured subagent fast tier ladder (or
    /// low effort when no ladder is configured).
    async fn fast_mining_spec(&self, _ctx: &Ctx, job: &MiningJob) -> Resolved {
        let parent = Resolved {
            harness: job.harness.clone(),
            model: job.model.clone(),
            ..Resolved::default()
        };
        let tier_rules = match qr::workspace_runner_settings(&self.pool, job.workspace_id).await {
            Ok(Some(cfg)) => {
                let raw = serde_json::to_vec(&cfg.subagent_tier_models).unwrap_or_default();
                decode_subagent_tier_rules(&raw)
            }
            _ => Default::default(),
        };
        let cat: Catalog = self
            .scheduled
            .as_ref()
            .map(|s| s.chat_catalog())
            .unwrap_or_default();
        let mut conn = self.pool.acquire().await.ok();
        let resolved = cat
            .resolve_subagent(
                conn.as_deref_mut(),
                job.workspace_id,
                &parent,
                EXPLORER_AGENT,
                SUBAGENT_TIER_FAST,
                &tier_rules,
            )
            .await;
        let model = if resolved.model.is_empty() {
            job.model.clone()
        } else {
            resolved.model
        };
        let mut opts = HarnessOptions::new();
        opts.insert(OPTION_NO_TOOLS.into(), "true".into());
        opts.insert("readonly".into(), "true".into());
        opts.insert("sandbox".into(), "read-only".into());
        let effort = if resolved.effort.is_empty() {
            auto_effort(job.workspace_id, &job.harness, &model, "low")
        } else {
            resolved.effort
        };
        if !effort.is_empty() {
            opts.insert("effort".into(), effort);
        }
        Resolved {
            harness: job.harness.clone(),
            model,
            harness_options: opts,
            ..Resolved::default()
        }
    }

    /// Passes only the harness credential needed for the tool-less turn.
    async fn mining_env(
        &self,
        ctx: &Ctx,
        job: &MiningJob,
        spec: &Resolved,
    ) -> Result<HashMap<String, String>, AppError> {
        let mut plan = self.plan_secrets(ctx, job.workspace_id, spec).await?;
        let key = harness_key(spec)?;
        plan.retain(|d| d.name == key.secret);
        if self.cfg.require_harness_key && !has_secret(&plan, &key.secret) {
            return Err(AppError::internal(format!("{} isn't set up", spec.harness)));
        }
        self.secret_env(ctx, job.workspace_id, &plan).await
    }

    /// Go's `enqueueFrictionSkillMining`: runs after a chat turn finishes
    /// cleanly to:
    /// 1. Accelerate any queued `turn_rollback` job with the winning fix.
    /// 2. Enqueue a `pr_gate_remediation` job once a remediation pass succeeds.
    /// 3. Enqueue a `course_correction` job when the turn classifier flagged a
    ///    `course_correction` or `effort_mismatch` and the corrected turn
    ///    succeeded.
    pub async fn enqueue_friction_skill_mining(
        &self,
        _ctx: &Ctx,
        c: &RunCtx,
        turn: &RunTurn,
        reply: &str,
        work: &ChatTurnCode,
        next_remediation_attempt: i32,
    ) {
        let _ = tokio::time::timeout(
            CONTROL_TIMEOUT,
            self.enqueue_friction_skill_mining_inner(
                c,
                turn,
                reply,
                work,
                next_remediation_attempt,
            ),
        )
        .await;
    }

    async fn enqueue_friction_skill_mining_inner(
        &self,
        c: &RunCtx,
        turn: &RunTurn,
        reply: &str,
        work: &ChatTurnCode,
        next_remediation_attempt: i32,
    ) {
        let chat = match qc::chat_session_for_run(&self.pool, Some(c.run.id)).await {
            Ok(Some(chat)) => chat,
            Ok(None) => return,
            Err(err) => {
                tracing::warn!(run = %c.run.id, %err, "skill mining chat lookup");
                return;
            }
        };
        // Never mine temporary chats, Eval Lab turns, or ephemeral read-only asides.
        if chat.temporary
            || is_eval_spec(&c.spec)
            || (chat.parent_chat_id.is_some() && chat.anchor_message_id.is_none())
        {
            return;
        }

        let svc = SkillMiningStore::new(self.pool.clone());
        let mut changed_files = Vec::new();
        if !work.changes.is_empty() {
            #[derive(Deserialize)]
            struct ChangeEntry {
                #[serde(default)]
                path: String,
            }
            if let Ok(parsed) = serde_json::from_slice::<Vec<ChangeEntry>>(&work.changes) {
                for ch in parsed {
                    if !ch.path.is_empty() {
                        changed_files.push(ch.path);
                    }
                }
            }
        }

        // 1. Accelerate any pending rollback job on this chat with the winning resolution.
        match svc
            .attach_rollback_resolution(
                chat.workspace_id,
                chat.id,
                &turn.input_message,
                reply,
                &changed_files,
            )
            .await
        {
            Ok(true) => return,
            Ok(false) => {}
            Err(err) => {
                tracing::warn!(chat = %chat.id, %err, "attach rollback skill mining resolution");
            }
        }

        let persona_id = chat_speaker_id(&chat);
        let mut persona_name = String::new();
        let mut space_name = String::new();
        let mut local_only = chat.local_only;
        if let Some(pid) = persona_id
            && let Ok(Some(p)) =
                get_persona(&self.pool, pid, chat.workspace_id, chat.created_by).await
        {
            persona_name = p.name;
            if p.local_only {
                local_only = true;
            }
        }
        if let Some(sid) = chat.space_id
            && let Ok(Some(sp)) =
                qcs::get_chat_space(&self.pool, sid, chat.workspace_id, chat.created_by).await
        {
            space_name = sp.name;
        }

        // 2. PR gate remediation passed cleanly (no further remediation scheduled).
        if turn.trigger == TRIGGER_PR_GATE_REMEDIATION && next_remediation_attempt == 0 {
            if let Err(err) = svc
                .enqueue_mining_job(EnqueueMiningJobRequest {
                    workspace_id: chat.workspace_id,
                    chat_id: Some(chat.id),
                    run_id: Some(c.run.id),
                    turn_id: Some(turn.id),
                    persona_id,
                    space_id: chat.space_id,
                    harness: c.spec.harness.clone(),
                    model: c.spec.model.clone(),
                    local_only,
                    source_kind: "pr_gate_remediation".into(),
                    source_event_id: format!("remediation:{}", turn.id),
                    payload: MiningPayload {
                        trigger_summary: "PR quality gate failed then passed after fix".into(),
                        failure_context: turn.input_message.clone(),
                        resolution_summary: reply.to_string(),
                        changed_files,
                        chat_title: chat.title.clone(),
                        space_name,
                        persona_name,
                        ..MiningPayload::default()
                    },
                    run_after: None,
                })
                .await
            {
                tracing::warn!(chat = %chat.id, %err, "enqueue pr_gate_remediation skill mining");
            }
            return;
        }

        // 3. Turn classifier detected a course_correction or effort_mismatch and this turn resolved cleanly.
        let fired_rule = match self
            .turn_fired_friction_classifier(c.run.id, turn.started_at)
            .await
        {
            Ok(rule) => rule,
            Err(err) => {
                tracing::warn!(run = %c.run.id, %err, "check friction classifier event");
                return;
            }
        };
        if fired_rule.is_empty() {
            return;
        }
        let cooldown_since = Utc::now()
            - chrono::Duration::from_std(CHAT_MINING_COOLDOWN)
                .unwrap_or_else(|_| chrono::Duration::minutes(15));
        match svc
            .has_recent_chat_mining(chat.workspace_id, chat.id, cooldown_since)
            .await
        {
            Ok(true) => return,
            Ok(false) => {}
            Err(err) => {
                tracing::warn!(chat = %chat.id, %err, "check skill mining cooldown");
                return;
            }
        }

        let (prev_assistant, mut user_msg) = self.recent_correction_context(chat.id).await;
        if user_msg.is_empty() {
            user_msg = chat_request_text(&turn.input_message).to_string();
        }
        let trigger_label = if fired_rule == "effort_mismatch" {
            "Retry / mismatch resolved"
        } else {
            "Course correction resolved"
        };
        if let Err(err) = svc
            .enqueue_mining_job(EnqueueMiningJobRequest {
                workspace_id: chat.workspace_id,
                chat_id: Some(chat.id),
                run_id: Some(c.run.id),
                turn_id: Some(turn.id),
                persona_id,
                space_id: chat.space_id,
                harness: c.spec.harness.clone(),
                model: c.spec.model.clone(),
                local_only,
                source_kind: "course_correction".into(),
                source_event_id: format!("correction:{}", turn.id),
                payload: MiningPayload {
                    trigger_summary: trigger_label.into(),
                    failure_context: prev_assistant,
                    user_correction: user_msg,
                    resolution_summary: reply.to_string(),
                    changed_files,
                    chat_title: chat.title.clone(),
                    space_name,
                    persona_name,
                },
                run_after: None,
            })
            .await
        {
            tracing::warn!(chat = %chat.id, %err, "enqueue course_correction skill mining");
        }
    }

    async fn turn_fired_friction_classifier(
        &self,
        run_id: Uuid,
        turn_start: DateTime<Utc>,
    ) -> Result<String, AppError> {
        let window_start = turn_start - chrono::Duration::seconds(30);
        let payloads: Vec<serde_json::Value> = sqlx::query_scalar(
            "SELECT payload
             FROM run_events
             WHERE run_id = $1 AND type = 'lifecycle'
               AND payload->>'state' = 'chat_classified'
               AND at >= $2
             ORDER BY seq DESC
             LIMIT 4",
        )
        .bind(run_id)
        .bind(window_start)
        .fetch_all(&self.pool)
        .await
        .map_err(AppError::internal)?;

        #[derive(Deserialize)]
        struct ClassifiedEvent {
            #[serde(default)]
            fired: Vec<String>,
        }
        for raw in payloads {
            let Ok(ev) = serde_json::from_value::<ClassifiedEvent>(raw) else {
                continue;
            };
            for f in ev.fired {
                if f == "course_correction" || f == "effort_mismatch" {
                    return Ok(f);
                }
            }
        }
        Ok(String::new())
    }

    async fn recent_correction_context(&self, chat_id: Uuid) -> (String, String) {
        let rows: Vec<(String, String)> = match sqlx::query_as(
            "SELECT role, body_md
             FROM chat_messages
             WHERE session_id = $1 AND role IN ('user', 'assistant')
             ORDER BY seq DESC
             LIMIT 4",
        )
        .bind(chat_id)
        .fetch_all(&self.pool)
        .await
        {
            Ok(rows) => rows,
            Err(_) => return (String::new(), String::new()),
        };
        // rows[0] is typically the winning assistant reply just saved; walk older entries
        // for the user correction and the prior assistant attempt it corrected.
        let mut saw_user = false;
        let mut user_correction = String::new();
        let mut prev_assistant = String::new();
        for (role, body) in rows.into_iter().skip(1) {
            if !saw_user && role == "user" {
                user_correction = body;
                saw_user = true;
                continue;
            }
            if saw_user && role == "assistant" {
                prev_assistant = body;
                break;
            }
        }
        (prev_assistant, user_correction)
    }
}

/// Resolves the target `(scope, target_id)` for a mined skill proposal.
pub(crate) fn resolve_mined_target(job: &MiningJob, requested_scope: &str) -> (String, String) {
    let space = job.space_id.filter(|id| !id.is_nil());
    let persona = job.persona_id.filter(|id| !id.is_nil());

    match requested_scope.trim().to_lowercase().as_str() {
        "workspace" => return ("workspace".into(), String::new()),
        "space" => {
            if let Some(sid) = space {
                return ("space".into(), sid.to_string());
            }
        }
        "persona" => {
            if let Some(pid) = persona {
                return ("persona".into(), pid.to_string());
            }
        }
        _ => {}
    }
    // Default: Space when in a Space, else Persona, else Workspace.
    if let Some(sid) = space {
        return ("space".into(), sid.to_string());
    }
    if let Some(pid) = persona {
        return ("persona".into(), pid.to_string());
    }
    ("workspace".into(), String::new())
}

/// Drives a single tool-less bidirectional harness session turn with a hard
/// timeout, draining stderr and denying every tool call. Shared by skill
/// mining and mail triage.
pub(crate) async fn read_toolless_session_turn(
    ctx: &Ctx,
    proc: Arc<dyn Process>,
    sh: &dyn SessionHarness,
    ws: &Workspace,
    turn: &Turn,
    timeout: Duration,
    deny_reason: &'static str,
) -> Result<TurnResult, AppError> {
    let turn_cancel = ctx.cancel.child_token();
    let done = tokio_util::sync::CancellationToken::new();
    let killer = {
        let proc = Arc::clone(&proc);
        let turn_cancel = turn_cancel.clone();
        let done = done.clone();
        tokio::spawn(async move {
            tokio::select! {
                () = done.cancelled() => {}
                () = turn_cancel.cancelled() => {
                    let _ = proc.kill();
                }
                () = tokio::time::sleep(timeout) => {
                    turn_cancel.cancel();
                    let _ = proc.kill();
                }
            }
        })
    };

    let stderr_task = tokio::spawn({
        let stderr = proc.take_stderr();
        async move {
            if let Some(mut r) = stderr {
                let _ = io::copy(&mut r, &mut io::sink()).await;
            }
        }
    });

    let io = SessionIo {
        stdin: proc.take_stdin().unwrap_or_else(|| Box::new(io::sink())),
        stdout: proc.take_stdout().unwrap_or_else(|| Box::new(io::empty())),
    };
    let callbacks = SessionCallbacks {
        check_tool: Some(Arc::new(move |_tool, _input| {
            Box::pin(async move { PolicyDecision::Deny(deny_reason.into()) })
        })),
        ..SessionCallbacks::default()
    };

    let mut session = Box::pin(sh.run_session(turn_cancel.clone(), io, ws, turn, callbacks));
    let wait = proc.wait();
    tokio::pin!(wait);
    let mut sess_res = None;
    let waited = tokio::select! {
        w = &mut wait => w,
        r = &mut session => {
            sess_res = Some(r);
            wait.await
        }
    };

    if sess_res.is_none() {
        sess_res = Some(session.await);
    }
    let _ = stderr_task.await;
    done.cancel();
    let _ = killer.await;
    proc.close();

    let code = waited.map_err(AppError::internal)?;
    let res = match sess_res {
        Some(Ok(r)) => r,
        Some(Err(err)) => return Err(AppError::internal(err)),
        None => TurnResult::default(),
    };
    if code != 0 {
        return Err(AppError::internal(format!("harness exited {code}")));
    }
    if res.is_error {
        return Err(AppError::internal("harness reported an error"));
    }
    Ok(res)
}

#[cfg(test)]
#[path = "skill_mining_tests.rs"]
mod tests;
