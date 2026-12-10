//! Port of `server/internal/runs/pr_gates.go`: approval-gated proposals to
//! change a persona's or repository's PR quality gate settings, and
//! remediating a push request whose gates failed.
//!
//! The gate catalog, repository configuration and prompt rendering (Go
//! `prgates`) come through the stand-in [`PrGatesEngine`] until that domain
//! is ported; a persona's own policy is [`crate::personas::prgates_policy`].

use serde_json::Value;
use uuid::Uuid;
use vesper_core::error::AppError;

use super::Service;
use super::chat::{ChatMessageInput, chat_caps, lock_chat, one};
use super::chat_personas::{chat_speaker_id, owner_personas};
use super::coordinator::sync_coordinator_child_state;
use super::pr_feedback::attach_push_request_branch;
use crate::personas::prgates_policy::Policy;
use crate::personas::service::{self as personas, Owner};
use crate::personas::store::Persona;
use crate::store::chat::{bump_chat_revision, chat_session_for_run, lock_chat_session};
use crate::store::chat_spaces::{get_chat_space, list_chat_spaces, set_chat_space_pr_gates};
use crate::store::code_review::{get_push_request, set_repository_gate_config};
use crate::store::models::{ChatMessage, ChatRepository, ChatSpace, PrGateProposal};
use crate::store::personas::set_persona_pr_gates;
use crate::store::pr_gates::{
    CreatePRGateProposalParams, count_pending_pr_gate_proposals, create_pr_gate_proposal,
    decide_pr_gate_proposal, list_pr_gate_proposals, lock_pr_gate_proposal,
    supersede_pending_pr_gate_proposals,
};
use crate::store::runs::get_run;

/// The `run_turns` trigger for an automatic bounded follow-up turn started by
/// the runner when staging PR quality gates fail.
pub const TRIGGER_PR_GATE_REMEDIATION: &str = "pr_gate_remediation";

pub const MAX_PENDING_PR_GATE_PROPOSALS: i32 = 10;
pub const MAX_PR_GATE_PROPOSAL_SUMMARY_LEN: usize = 800;

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

/// A failed push request's gates, for the prompt that asks to fix them (Go
/// `prgates.RemediationTarget`).
#[derive(Clone, Debug)]
pub struct RemediationTarget {
    pub repository: String,
    pub branch: String,
    pub title: String,
    pub draft: bool,
    /// The stored gate report (Go `prgates.Report`).
    pub report: Value,
}

/// The PR quality gates domain (Go `prgates`): repository gate
/// configuration, gate storage modes and failure reports. A stand-in until
/// that domain is ported.
pub trait PrGatesEngine: Send + Sync {
    /// Go `prgates.ParseGateStorage`: the canonical storage mode, or the
    /// validation error.
    fn parse_gate_storage(&self, raw: &str) -> Result<String, AppError>;

    /// Go `RepoConfig.NormalizeAndValidate` on a copy of `cfg`, returning the
    /// document to store.
    fn normalize_repo_config(&self, cfg: &Value) -> Result<Value, AppError>;

    /// Go `prgates.FormatRemediationPrompt` for one target. `None` when the
    /// report isn't one a persona can act on (Go: it doesn't decode, isn't
    /// `StatusFailed`, or has no failed gates).
    fn failed_gates_prompt(&self, target: &RemediationTarget) -> Result<Option<String>, AppError>;
}

/// What propose_pr_gate_settings submits.
#[derive(Clone, Debug, Default)]
pub struct PrGateProposalInput {
    pub persona_name: String,
    pub pr_gates: Option<Policy>,
    pub space_name: String,
    pub space_pr_gates: Option<Policy>,
    pub repository: String,
    /// Go `*prgates.RepoConfig`, as the document the persona submitted.
    pub repo_config: Option<Value>,
    pub gate_storage: String,
    pub summary: String,
}

/// The decided proposal and any updated persona or space.
#[derive(Clone, Debug)]
pub struct PrGateProposalDecision {
    pub proposal: PrGateProposal,
    pub target_persona: Option<Persona>,
    pub target_space: Option<ChatSpace>,
}

/// Go's `strings.EqualFold`, compared character by character under simple
/// case folding.
fn equal_fold(a: &str, b: &str) -> bool {
    fn fold(c: char) -> char {
        let mut lower = c.to_lowercase();
        match (lower.next(), lower.next()) {
            (Some(l), None) => l,
            _ => c,
        }
    }
    a.chars().count() == b.chars().count()
        && a.chars().zip(b.chars()).all(|(x, y)| fold(x) == fold(y))
}

/// Go's `%q` of a persona name in the error `resolveCharacterTarget`
/// returns.
fn quote(s: &str) -> String {
    vesper_harness::gocompat::go_quote(s)
}

/// Which persona a PR gate proposal is for: the one named, else the chat's
/// speaker. Go reuses `resolveCharacterTarget` and rewrites its "this
/// character" message, which is what this returns directly.
fn resolve_gate_target(
    ps: &[Persona],
    chat: &crate::store::models::ChatSession,
    persona_name: &str,
) -> Result<Persona, AppError> {
    let name = persona_name.trim();
    if !name.is_empty() {
        return ps
            .iter()
            .find(|p| equal_fold(p.name.trim(), name))
            .cloned()
            .ok_or_else(|| {
                AppError::invalid(
                    "persona",
                    format!(
                        "no persona named {}; pick one of your personas",
                        quote(name)
                    ),
                )
            });
    }
    if let Some(p) = chat_speaker_id(chat).and_then(|id| ps.iter().find(|p| p.id == id)) {
        return Ok(p.clone());
    }
    if ps.is_empty() {
        return Err(AppError::conflict(
            "there are no personas yet; create or propose a persona first",
        ));
    }
    Err(AppError::invalid(
        "persona",
        "specify which persona these PR gate settings are for (pass persona)",
    ))
}

/// Which Space a PR gate proposal targets: the named/UUID space, else the
/// chat's Space.
async fn resolve_space_gate_target(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    chat: &crate::store::models::ChatSession,
    space_name: &str,
) -> Result<ChatSpace, AppError> {
    let want = space_name.trim();
    if !want.is_empty() {
        if let Ok(id) = Uuid::parse_str(want)
            && let Some(sp) = get_chat_space(&mut **tx, id, chat.workspace_id, chat.created_by)
                .await
                .map_err(db)?
        {
            return Ok(sp);
        }
        let spaces = list_chat_spaces(&mut **tx, chat.workspace_id, chat.created_by)
            .await
            .map_err(db)?;
        if let Some(sp) = spaces.into_iter().find(|s| equal_fold(s.name.trim(), want)) {
            return Ok(sp);
        }
        return Err(AppError::invalid(
            "space",
            format!("no Space named {}; pick one of your Spaces", quote(want)),
        ));
    }
    if let Some(space_id) = chat.space_id
        && let Some(sp) = get_chat_space(&mut **tx, space_id, chat.workspace_id, chat.created_by)
            .await
            .map_err(db)?
    {
        return Ok(sp);
    }
    Err(AppError::invalid(
        "space",
        "this chat isn't in a Space; specify which Space these PR gate settings are for (pass space)",
    ))
}

impl Service {
    fn pr_gates_engine(&self) -> Result<&dyn PrGatesEngine, AppError> {
        self.pr_gates_engine.as_deref().ok_or_else(|| {
            AppError::conflict("PR quality gates aren't available: the prgates domain isn't set up")
        })
    }

    /// Validates and records an approval-gated PR quality gates
    /// configuration proposal for a persona, space, and/or repository.
    pub async fn propose_pr_gate_settings(
        &self,
        ws: Uuid,
        run_id: Uuid,
        input: PrGateProposalInput,
    ) -> Result<(PrGateProposal, Option<Persona>, Option<ChatSpace>), AppError> {
        let raw_storage = input.gate_storage.trim();
        if input.pr_gates.is_none()
            && input.space_pr_gates.is_none()
            && input.repo_config.is_none()
            && raw_storage.is_empty()
        {
            return Err(AppError::invalid(
                "proposal",
                "provide pr_gates (for a persona), space_pr_gates (for a Space), repo_config, and/or gate_storage (for a repository)",
            ));
        }
        let pr_gates_raw = match &input.pr_gates {
            Some(p) => Some(p.marshal_json_value()?),
            None => None,
        };
        let space_pr_gates_raw = match &input.space_pr_gates {
            Some(p) => Some(p.marshal_json_value()?),
            None => None,
        };
        let proposed_storage = if raw_storage.is_empty() {
            None
        } else {
            Some(self.pr_gates_engine()?.parse_gate_storage(raw_storage)?)
        };
        let repo_cfg_raw = match &input.repo_config {
            Some(cfg) => Some(self.pr_gates_engine()?.normalize_repo_config(cfg)?),
            None => None,
        };
        let mut repo_url = input.repository.trim().to_owned();
        let summary = input.summary.trim().to_owned();
        if summary.chars().count() > MAX_PR_GATE_PROPOSAL_SUMMARY_LEN {
            return Err(AppError::invalid(
                "summary",
                format!("must be at most {MAX_PR_GATE_PROPOSAL_SUMMARY_LEN} characters"),
            ));
        }

        let mut tx = self.pool.begin().await.map_err(db)?;
        let run = one(get_run(&mut *tx, run_id, ws).await)?;
        if run.purpose != "chat" || run.state != "running" {
            return Err(AppError::conflict(
                "propose_pr_gate_settings only works while answering a message in a chat",
            ));
        }
        let found = chat_session_for_run(&mut *tx, Some(run.id))
            .await
            .map_err(db)?
            .ok_or_else(|| AppError::conflict("this chat run is no longer attached to a chat"))?;
        let chat = one(lock_chat_session(&mut *tx, found.id, ws).await)?;
        let ps = owner_personas(&mut tx, &chat).await?;

        let mut target: Option<Persona> = None;
        let mut target_id = None;
        if input.pr_gates.is_some() {
            let t = resolve_gate_target(&ps, &chat, &input.persona_name)?;
            target_id = Some(t.id);
            target = Some(t);
        }

        let mut target_space: Option<ChatSpace> = None;
        let mut target_space_id = None;
        if input.space_pr_gates.is_some() {
            let sp = resolve_space_gate_target(&mut tx, &chat, &input.space_name).await?;
            target_space_id = Some(sp.id);
            target_space = Some(sp);
        }

        let mut repo_ptr: Option<String> = None;
        if input.repo_config.is_some() || proposed_storage.is_some() {
            let repos = crate::store::repositories::chat_repositories(&mut *tx, chat.id)
                .await
                .map_err(db)?;
            repo_url = canonicalize_chat_repo(&repo_url, chat.repo_url.as_deref(), &repos);
            if repo_url.is_empty() {
                return Err(AppError::invalid(
                    "repository",
                    "specify which repository these gate settings apply to",
                ));
            }
            repo_ptr = Some(repo_url.clone());
        }

        supersede_pending_pr_gate_proposals(
            &mut *tx,
            chat.id,
            target_id,
            target_space_id,
            repo_ptr.as_deref(),
        )
        .await
        .map_err(db)?;
        let n = one(count_pending_pr_gate_proposals(&mut *tx, chat.id).await)?;
        if n >= MAX_PENDING_PR_GATE_PROPOSALS {
            return Err(AppError::conflict(format!(
                "{n} PR gate proposals are already waiting in this chat; ask the person to decide those first"
            )));
        }

        let proposed_by = chat_speaker_id(&chat).filter(|s| ps.iter().any(|p| p.id == *s));

        let out = one(create_pr_gate_proposal(
            &mut *tx,
            &CreatePRGateProposalParams {
                workspace_id: ws,
                user_id: chat.created_by,
                chat_id: chat.id,
                run_id: Some(run.id),
                proposed_by,
                target_persona_id: target_id,
                proposed_pr_gates: pr_gates_raw,
                target_space_id,
                proposed_space_pr_gates: space_pr_gates_raw,
                repository: repo_ptr,
                proposed_repo_cfg: repo_cfg_raw,
                proposed_gate_storage: proposed_storage,
                summary,
            },
        )
        .await)?;
        one(bump_chat_revision(&mut *tx, chat.id).await)?;
        sync_coordinator_child_state(&mut tx, chat.id).await?;
        tx.commit().await.map_err(db)?;
        Ok((out, target, target_space))
    }

    /// Lists PR gate configuration proposals in a chat, oldest first.
    pub async fn list_pr_gate_proposals(
        &self,
        ws: Uuid,
        user: Uuid,
        chat_id: Uuid,
    ) -> Result<Vec<PrGateProposal>, AppError> {
        let chat = crate::store::chat::get_chat_session(&self.pool, chat_id, ws)
            .await
            .map_err(db)?;
        match chat {
            Some(chat) if chat.created_by == user => list_pr_gate_proposals(&self.pool, chat.id)
                .await
                .map_err(db),
            _ => Err(AppError::not_found()),
        }
    }

    /// Approves or declines a pending PR gate proposal. Approving atomically
    /// updates the target persona's `pr_gates` and/or the repository's
    /// per-repo `gate_config` override.
    pub async fn decide_pr_gate_proposal(
        &self,
        ws: Uuid,
        user: Uuid,
        chat_id: Uuid,
        id: Uuid,
        approve: bool,
    ) -> Result<PrGateProposalDecision, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        personas::lock_owner(
            &mut tx,
            Owner {
                workspace_id: ws,
                user_id: user,
            },
        )
        .await?;
        let chat = lock_chat(&mut tx, ws, user, chat_id).await?;
        let prop = lock_pr_gate_proposal(&mut *tx, id, chat.id)
            .await
            .map_err(db)?
            .ok_or_else(AppError::not_found)?;
        if prop.state != "pending" {
            return Err(AppError::conflict(format!(
                "this PR gate proposal was already {}",
                prop.state
            )));
        }

        let mut target_persona = None;
        let mut target_space = None;
        let mut next_state = "declined";
        if approve {
            next_state = "approved";
            if let (Some(target), Some(gates)) =
                (prop.target_persona_id, prop.proposed_pr_gates.as_ref())
            {
                let updated = set_persona_pr_gates(&mut *tx, gates, target, ws, user)
                    .await
                    .map_err(db)?
                    .ok_or_else(|| AppError::conflict("the target persona no longer exists"))?;
                personas::notify_chats(&mut tx, updated.id).await?;
                target_persona = Some(updated);
            }
            if let (Some(space_id), Some(gates)) =
                (prop.target_space_id, prop.proposed_space_pr_gates.as_ref())
            {
                let updated = set_chat_space_pr_gates(&mut *tx, gates, space_id, ws, user)
                    .await
                    .map_err(db)?
                    .ok_or_else(|| AppError::conflict("the target Space no longer exists"))?;
                target_space = Some(updated);
            }
            if let Some(repo) = prop.repository.as_deref().map(str::trim)
                && !repo.is_empty()
                && (prop.proposed_repo_cfg.is_some() || prop.proposed_gate_storage.is_some())
            {
                // The returned policy row isn't used.
                set_repository_gate_config(
                    &mut *tx,
                    &crate::store::code_review::SetRepositoryGateConfigParams {
                        workspace_id: ws,
                        user_id: user,
                        repo_url: repo.to_owned(),
                        gate_config: prop.proposed_repo_cfg.clone(),
                        gate_storage: prop.proposed_gate_storage.clone(),
                    },
                )
                .await
                .map_err(db)?;
            }
        }

        let decided = one(decide_pr_gate_proposal(&mut *tx, next_state, prop.id).await)?;
        one(bump_chat_revision(&mut *tx, chat.id).await)?;
        sync_coordinator_child_state(&mut tx, chat.id).await?;
        tx.commit().await.map_err(db)?;
        Ok(PrGateProposalDecision {
            proposal: decided,
            target_persona,
            target_space,
        })
    }

    /// Posts a focused prompt to the originating chat instructing the persona
    /// to fix failed PR quality gates on a pending push request's branch and
    /// submit an updated `request_push`.
    pub async fn remediate_push_request_gates(
        &self,
        ws: Uuid,
        user_id: Uuid,
        push_req_id: Uuid,
    ) -> Result<ChatMessage, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let pr = get_push_request(&mut *tx, push_req_id, ws, user_id)
            .await
            .map_err(db)?
            .ok_or_else(AppError::not_found)?;
        if pr.state != "pending" {
            return Err(AppError::conflict("this push request is no longer waiting"));
        }
        let no_failures =
            || AppError::conflict("this push request has no failed PR quality gates to fix");
        let Some(report) = pr.gate_report.clone() else {
            return Err(no_failures());
        };
        let prompt = self
            .pr_gates_engine()?
            .failed_gates_prompt(&RemediationTarget {
                repository: pr.repo_url.clone(),
                branch: pr.branch.clone(),
                title: pr.title.clone(),
                draft: pr.draft,
                report,
            })?
            .ok_or_else(no_failures)?;

        let chat = lock_chat(&mut tx, ws, user_id, pr.chat_id).await?;
        if chat.archived {
            return Err(AppError::conflict("restore the chat before sending"));
        }
        if chat.state == "running" || chat.interrupt_message_id.is_some() {
            return Err(AppError::conflict(
                "wait for the current reply to finish before fixing failed PR gates",
            ));
        }
        if !chat_caps(&mut tx, &chat).await?.code {
            return Err(AppError::conflict("this persona cannot write code"));
        }
        let chat = attach_push_request_branch(&mut tx, chat, &pr, ws).await?;

        let (_, msg) = self
            .post_chat_message_with_rollover(
                &mut tx,
                &self.chat_catalog(),
                chat,
                &ChatMessageInput {
                    body: prompt,
                    ..ChatMessageInput::default()
                },
                self.handoff_budget(),
                0,
            )
            .await?;
        tx.commit().await.map_err(db)?;
        Ok(msg)
    }
}

/// Resolves a directory (e.g. "."), `owner/repo` slug, or `.git`-less URL to
/// the canonical `repo_url` stored on `chat_repositories` so
/// `repository_push_policies` lookups always match.
pub fn canonicalize_chat_repo(
    want: &str,
    active: Option<&str>,
    repos: &[ChatRepository],
) -> String {
    let mut want = want.trim();
    if want.is_empty()
        && let Some(a) = active
    {
        want = a.trim();
    }
    if want.is_empty() {
        return repos
            .first()
            .map(|r| r.repo_url.clone())
            .unwrap_or_default();
    }
    let want_trim = want.strip_suffix(".git").unwrap_or(want);
    let want_slug = format!("/{}", want_trim.trim_matches('/'));
    for r in repos {
        let repo_trim = r.repo_url.strip_suffix(".git").unwrap_or(&r.repo_url);
        if r.repo_url == want
            || r.directory == want
            || repo_trim == want_trim
            || (want_trim.trim_matches('/').matches('/').count() == 1
                && !want_trim.contains("://")
                && repo_trim
                    .to_lowercase()
                    .ends_with(&want_slug.to_lowercase()))
        {
            return r.repo_url.clone();
        }
    }
    want.to_owned()
}

#[cfg(test)]
#[path = "pr_gates_tests.rs"]
mod tests;
