//! Plane 1 `TurnCompiler` & Just-in-Time `SecretBroker`: compiles self-contained
//! [`vesper_proto::runner_node::PreparedTurnSpec`] payloads so compute nodes
//! execute turns without `PgPool` or `SECRETS_KEY`.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use chrono::Utc;
use futures_util::future::BoxFuture;
use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::blob;
use vesper_core::error::AppError;
use vesper_core::secrets::SecretBox;
use vesper_harness::agentdef::{
    HARNESS_ANTIGRAVITY, HARNESS_CLAUDE_CODE, HARNESS_CODEX, HARNESS_LOCAL, Mode, Resolved,
};
use vesper_harness::instructions::{
    AGENTS_SECTION_PATH, chat_agents_md_in_space, instruction_files, persona_agents_md,
};
use vesper_proto::local_runner::LocalPolicyMode;
use vesper_proto::runner_node::{
    AttachmentDigest, PreparedCredentialBundle, PreparedTurnSpec, RepoCheckoutSpec, RulesFileSpec,
};

use super::chat_repositories::chat_repository_note;
use super::execution::db;
use super::prepare::{
    ANTIGRAVITY_AUTH_ENV, ANTIGRAVITY_AUTH_SCOPE_ENV, CLAUDE_AUTH_ENV, CLAUDE_AUTH_SCOPE_ENV,
    CLAUDE_OAUTH_ENV, CODEX_AUTH_ENV, CODEX_AUTH_SCOPE_ENV, chat_commit_author, codex_auth_scope,
};
use super::runner_lifecycle::short_id;
use crate::agents::tokens::{TOKEN_KIND_RUN, issue_token};
pub use crate::chatmodels::SecretReader;
use crate::chatmodels::{
    claude_oauth_token, key_secret, parse_antigravity_auth, parse_claude_auth, parse_codex_auth,
};
use crate::runs::attachments::{chat_attachment_disk_name, chat_attachment_name};
use crate::runs::is_chat_purpose;
use crate::store::chat_spaces::list_chat_space_repositories;
use crate::store::models::{ChatSession, Run, RunTurn};
use crate::store::{chat as qc, repositories as qrepo, runs as qs};

/// Default workspace rule path materialized for every compiled turn.
pub const PRIMARY_RULES_FILE_PATH: &str = ".agents/rules/vesper-01.md";

/// Pinned GitHub SSH host keys delivered alongside an ephemeral `git:ssh_key` / `git:ssh` credential.
const GITHUB_KNOWN_HOSTS: &str = "github.com ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl\n\
github.com ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYAAAAIbmlzdHAyNTYAAABBBEmKSENjQEezOmxkZMy7opKgwFB9nkt5YRrYMjNuG5N87uRgg6CLrbo5wAdT/y6v0mKV0U2w0WZ2YB/++Tpockg=\n";

/// Adapts [`vesper_db::secrets::Service`] to [`SecretReader`] for Plane 1 compilation.
#[derive(Clone)]
pub struct DbSecretReader {
    inner: vesper_db::secrets::Service,
}

impl DbSecretReader {
    #[must_use]
    pub fn new(pool: PgPool, secret_box: Option<Arc<SecretBox>>) -> Self {
        Self {
            inner: vesper_db::secrets::Service::new(pool, secret_box),
        }
    }
}

impl SecretReader for DbSecretReader {
    fn reveal<'a>(&'a self, ws: Uuid, name: &'a str) -> BoxFuture<'a, Result<String, AppError>> {
        Box::pin(async move { self.inner.reveal(ws, name).await })
    }
}

/// Normalizes a backend/harness identifier to Vesper's canonical harness name.
#[must_use]
pub fn normalize_backend(raw: &str) -> String {
    let trimmed = raw.trim();
    match trimmed.to_ascii_lowercase().as_str() {
        "claude" | "claude_code" | "claude-code" => HARNESS_CLAUDE_CODE.to_owned(),
        "codex" => HARNESS_CODEX.to_owned(),
        "agy" | "antigravity" => HARNESS_ANTIGRAVITY.to_owned(),
        "local" => HARNESS_LOCAL.to_owned(),
        _ => trimmed.to_owned(),
    }
}

/// Formats `public_url` into the control-plane `/mcp` endpoint URL.
#[must_use]
pub fn format_mcp_url(public_url: &str) -> String {
    let trimmed = public_url.trim().trim_end_matches('/');
    if let Some(stripped) = trimmed.strip_suffix("/mcp") {
        format!("{}/mcp", stripped.trim_end_matches('/'))
    } else {
        format!("{trimmed}/mcp")
    }
}

fn is_forbidden_secret_key(key: &str) -> bool {
    let upper = key.trim().to_ascii_uppercase();
    upper == "SECRETS_KEY" || upper == "VESPER_SECRETS_KEY"
}

fn scrub_forbidden_keys(bundle: &mut PreparedCredentialBundle) {
    bundle.env.retain(|k, _| !is_forbidden_secret_key(k));
    bundle.files.retain(|k, _| !is_forbidden_secret_key(k));
}

/// Just-in-Time Plane 1 credential broker.
///
/// Decrypts ONLY the harness credential needed by `backend` plus workspace git
/// credentials (`git:pat`, `git:ssh_key` / `git:ssh`) when repositories are
/// attached to the turn. Never exposes `SECRETS_KEY` or unrelated workspace secrets.
#[derive(Clone, Default)]
pub struct JitSecretBroker {
    secrets: Option<Arc<dyn SecretReader>>,
}

impl JitSecretBroker {
    #[must_use]
    pub fn new(secrets: Option<Arc<dyn SecretReader>>) -> Self {
        Self { secrets }
    }

    async fn reveal_optional(
        &self,
        workspace_id: Uuid,
        name: &str,
    ) -> Result<Option<String>, AppError> {
        if is_forbidden_secret_key(name) {
            return Ok(None);
        }
        let Some(reader) = &self.secrets else {
            return Ok(None);
        };
        match reader.reveal(workspace_id, name).await {
            Ok(v) if !v.is_empty() => Ok(Some(v)),
            Ok(_) | Err(AppError::NotFound | AppError::NoSecretsKey(_)) => Ok(None),
            Err(err) => Err(err),
        }
    }

    /// Reveals a turn-scoped [`PreparedCredentialBundle`] for `backend` and `repos`.
    pub async fn broker_for_turn(
        &self,
        workspace_id: Uuid,
        backend: &str,
        repos: &[RepoCheckoutSpec],
        git_author: Option<(String, String)>,
    ) -> Result<PreparedCredentialBundle, AppError> {
        let mut bundle = PreparedCredentialBundle::default();
        if let Some((name, email)) = git_author {
            if !name.trim().is_empty() {
                bundle.git_author_name = Some(name);
            }
            if !email.trim().is_empty() {
                bundle.git_author_email = Some(email);
            }
        }

        let canonical = normalize_backend(backend);
        match canonical.as_str() {
            HARNESS_CLAUDE_CODE => {
                if let Some(secret) = self
                    .reveal_optional(workspace_id, key_secret(HARNESS_CLAUDE_CODE))
                    .await?
                {
                    if claude_oauth_token(&secret) {
                        bundle.env.insert(CLAUDE_OAUTH_ENV.to_owned(), secret);
                    } else if parse_claude_auth(&secret).is_some() {
                        bundle
                            .files
                            .insert(".claude/.credentials.json".to_owned(), secret.clone());
                        bundle.env.insert(CLAUDE_AUTH_ENV.to_owned(), secret);
                        bundle.env.insert(
                            CLAUDE_AUTH_SCOPE_ENV.to_owned(),
                            codex_auth_scope(workspace_id, None),
                        );
                    } else {
                        bundle.env.insert("ANTHROPIC_API_KEY".to_owned(), secret);
                    }
                }
            }
            HARNESS_CODEX => {
                if let Some(secret) = self
                    .reveal_optional(workspace_id, key_secret(HARNESS_CODEX))
                    .await?
                {
                    if parse_codex_auth(&secret).is_some() {
                        bundle
                            .files
                            .insert(".codex/auth.json".to_owned(), secret.clone());
                        bundle.env.insert(CODEX_AUTH_ENV.to_owned(), secret);
                        bundle.env.insert(
                            CODEX_AUTH_SCOPE_ENV.to_owned(),
                            codex_auth_scope(workspace_id, None),
                        );
                    } else {
                        bundle.env.insert("OPENAI_API_KEY".to_owned(), secret);
                    }
                }
            }
            HARNESS_ANTIGRAVITY => {
                let google_secret = match self
                    .reveal_optional(workspace_id, key_secret(HARNESS_ANTIGRAVITY))
                    .await?
                {
                    Some(v) => Some(v),
                    None => self.reveal_optional(workspace_id, "gemini:api-key").await?,
                };
                if let Some(secret) = google_secret {
                    if parse_antigravity_auth(&secret).is_some() {
                        bundle.env.insert(ANTIGRAVITY_AUTH_ENV.to_owned(), secret);
                        bundle.env.insert(
                            ANTIGRAVITY_AUTH_SCOPE_ENV.to_owned(),
                            codex_auth_scope(workspace_id, None),
                        );
                    } else {
                        bundle.env.insert("GEMINI_API_KEY".to_owned(), secret);
                    }
                }
            }
            _ => {}
        }

        if !repos.is_empty() {
            if let Some(pat) = self.reveal_optional(workspace_id, "git:pat").await? {
                bundle.env.insert("GH_TOKEN".to_owned(), pat.clone());
                bundle.env.insert("GITHUB_TOKEN".to_owned(), pat);
            }
            let ssh_key = match self.reveal_optional(workspace_id, "git:ssh_key").await? {
                Some(k) => Some(k),
                None => self.reveal_optional(workspace_id, "git:ssh").await?,
            };
            if let Some(key) = ssh_key {
                bundle.ssh_private_key = Some(key);
                bundle.known_hosts = Some(GITHUB_KNOWN_HOSTS.to_owned());
            }
        }

        scrub_forbidden_keys(&mut bundle);
        Ok(bundle)
    }
}

/// Claimed turn and run metadata supplied to [`TurnCompiler::compile`].
#[derive(Debug, Clone)]
pub struct CompileTurnInput {
    pub run_id: Uuid,
    pub turn_id: Uuid,
    pub workspace_id: Uuid,
    pub agent_id: Option<Uuid>,
    pub chat_id: Option<Uuid>,
    pub dispatched_by_user_id: Option<Uuid>,
    pub seq: i32,
    pub prompt: String,
    pub harness: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub system_append: Option<String>,
    pub resume_session_id: Option<String>,
    pub checkpoint_branch: Option<String>,
    pub scopes: Vec<String>,
    pub policy_mode: LocalPolicyMode,
    pub timeout_secs: Option<u64>,
}

impl CompileTurnInput {
    /// Builds [`CompileTurnInput`] from claimed Postgres [`Run`] and [`RunTurn`] rows.
    #[must_use]
    pub fn from_run_and_turn(run: &Run, turn: &RunTurn, chat_id: Option<Uuid>) -> Self {
        let model = (!run.model.trim().is_empty()).then(|| run.model.clone());
        let effort = turn
            .effort_level
            .clone()
            .or_else(|| turn.effort.clone())
            .filter(|e| !e.trim().is_empty());
        Self {
            run_id: run.id,
            turn_id: turn.id,
            workspace_id: run.workspace_id,
            agent_id: Some(run.agent_id),
            chat_id,
            dispatched_by_user_id: run.dispatched_by_user_id,
            seq: turn.seq.max(1),
            prompt: turn.input_message.clone(),
            harness: run.harness.clone(),
            model,
            effort,
            system_append: None,
            resume_session_id: run.harness_session_id.clone(),
            checkpoint_branch: run.checkpoint_branch.clone(),
            scopes: Vec::new(),
            policy_mode: LocalPolicyMode::VmAuto,
            timeout_secs: None,
        }
    }
}

/// Pure assembly inputs for building a [`PreparedTurnSpec`] once DB rows and
/// credentials have been resolved.
#[derive(Debug, Clone)]
pub struct AssembleTurnParams {
    pub run_id: Uuid,
    pub turn_id: Uuid,
    pub workspace_id: Uuid,
    pub chat_id: Option<Uuid>,
    pub seq: i32,
    pub harness: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub prompt: String,
    pub instructions_markdown: String,
    pub system_append: Option<String>,
    pub resume_session_id: Option<String>,
    pub checkpoint_branch: Option<String>,
    pub public_url: String,
    pub mcp_token: String,
    pub scopes: Vec<String>,
    pub repo_checkouts: Vec<RepoCheckoutSpec>,
    pub attachment_digests: Vec<AttachmentDigest>,
    pub credentials: PreparedCredentialBundle,
    pub env: BTreeMap<String, String>,
    pub policy_mode: LocalPolicyMode,
    pub timeout_secs: Option<u64>,
}

/// Builds workspace instruction files (always including `.agents/rules/vesper-01.md`)
/// for `backend` and `instructions_markdown`.
#[must_use]
pub fn build_rules_files(backend: &str, instructions_markdown: &str) -> Vec<RulesFileSpec> {
    let canonical = normalize_backend(backend);
    let (mapped, _) = instruction_files(&canonical, instructions_markdown.as_bytes());
    let mut out = Vec::with_capacity(mapped.len() + 1);
    let mut has_primary_rule = false;

    for (path, bytes) in mapped {
        if path == PRIMARY_RULES_FILE_PATH {
            has_primary_rule = true;
        }
        out.push(RulesFileSpec {
            path,
            content: String::from_utf8_lossy(&bytes).into_owned(),
            executable: false,
        });
    }

    if !has_primary_rule {
        out.insert(
            0,
            RulesFileSpec {
                path: PRIMARY_RULES_FILE_PATH.to_owned(),
                content: instructions_markdown.to_owned(),
                executable: false,
            },
        );
    }

    // Ensure `.vesper-run/agents-section.md` is always present so `turn_wrapper` works.
    if !out.iter().any(|r| r.path == AGENTS_SECTION_PATH) {
        out.push(RulesFileSpec {
            path: AGENTS_SECTION_PATH.to_owned(),
            content: instructions_markdown.to_owned(),
            executable: false,
        });
    }

    out
}

/// Pure deterministic [`PreparedTurnSpec`] assembler (used by [`TurnCompiler::compile`]
/// and directly testable without Postgres).
#[must_use]
pub fn assemble_turn_spec(mut params: AssembleTurnParams) -> PreparedTurnSpec {
    let backend = normalize_backend(&params.harness);
    let checkpoint_branch = params
        .checkpoint_branch
        .take()
        .map(|b| b.trim().to_owned())
        .filter(|b| !b.is_empty())
        .or_else(|| {
            params
                .repo_checkouts
                .iter()
                .find_map(|r| r.checkpoint_branch.clone())
                .filter(|b| !b.trim().is_empty())
        });
    let hydrate_from_checkpoint = checkpoint_branch.is_some();

    let rules_files = build_rules_files(&backend, &params.instructions_markdown);
    let system_append = params.system_append.or_else(|| {
        let trimmed = params.instructions_markdown.trim();
        (!trimmed.is_empty()).then(|| params.instructions_markdown.clone())
    });

    let mut env = params.env;
    env.retain(|k, _| !is_forbidden_secret_key(k));
    if let Some(name) = params.credentials.git_author_name.as_ref() {
        env.entry("GIT_AUTHOR_NAME".to_owned())
            .or_insert_with(|| name.clone());
        env.entry("GIT_COMMITTER_NAME".to_owned())
            .or_insert_with(|| name.clone());
    }
    if let Some(email) = params.credentials.git_author_email.as_ref() {
        env.entry("GIT_AUTHOR_EMAIL".to_owned())
            .or_insert_with(|| email.clone());
        env.entry("GIT_COMMITTER_EMAIL".to_owned())
            .or_insert_with(|| email.clone());
    }
    scrub_forbidden_keys(&mut params.credentials);

    PreparedTurnSpec {
        turn_id: params.turn_id.to_string(),
        run_id: params.run_id.to_string(),
        workspace_id: params.workspace_id.to_string(),
        chat_id: params.chat_id.map(|c| c.to_string()),
        seq: params.seq.max(1),
        backend,
        model: params.model.filter(|m| !m.trim().is_empty()),
        effort: params.effort.filter(|e| !e.trim().is_empty()),
        prompt: params.prompt,
        system_append,
        hydrate_from_checkpoint,
        checkpoint_branch,
        resume_session_id: params.resume_session_id.filter(|s| !s.trim().is_empty()),
        rules_files,
        attachment_digests: params.attachment_digests,
        repo_checkouts: params.repo_checkouts,
        mcp_url: Some(format_mcp_url(&params.public_url)),
        mcp_token: Some(params.mcp_token),
        scopes: params.scopes,
        env,
        credentials: params.credentials,
        policy_mode: params.policy_mode,
        timeout_secs: params.timeout_secs,
    }
}

fn repo_display_name(clone_url: &str) -> String {
    let trimmed = clone_url
        .trim()
        .trim_end_matches('/')
        .trim_end_matches(".git");
    if let Some((_, tail)) = trimmed.rsplit_once(':')
        && !tail.contains("//")
    {
        return tail.trim_start_matches('/').to_owned();
    }
    let parts: Vec<&str> = trimmed.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() >= 2 {
        format!("{}/{}", parts[parts.len() - 2], parts[parts.len() - 1])
    } else {
        parts.last().copied().unwrap_or("repo").to_owned()
    }
}

fn repo_stable_id(clone_url: &str) -> String {
    Uuid::new_v5(&Uuid::NAMESPACE_URL, clone_url.trim().as_bytes()).to_string()
}

/// Plane 1 control-plane compiler that turns a claimed Postgres run/turn into a
/// self-contained [`PreparedTurnSpec`] for zero-DB Plane 2 runner nodes.
#[derive(Clone)]
pub struct TurnCompiler {
    pool: PgPool,
    broker: JitSecretBroker,
    public_url: String,
    blobs: Option<Arc<blob::Store>>,
    artifact_bucket: String,
}

impl TurnCompiler {
    #[must_use]
    pub fn new(
        pool: PgPool,
        secrets: Option<Arc<dyn SecretReader>>,
        public_url: impl Into<String>,
    ) -> Self {
        Self {
            pool,
            broker: JitSecretBroker::new(secrets),
            public_url: public_url.into(),
            blobs: None,
            artifact_bucket: "artifacts".to_owned(),
        }
    }

    #[must_use]
    pub fn with_secret_box(
        pool: PgPool,
        secret_box: Option<Arc<SecretBox>>,
        public_url: impl Into<String>,
    ) -> Self {
        let reader: Option<Arc<dyn SecretReader>> =
            secret_box.map(|sb| Arc::new(DbSecretReader::new(pool.clone(), Some(sb))) as _);
        Self::new(pool, reader, public_url)
    }

    #[must_use]
    pub fn with_blobs(
        mut self,
        blobs: Arc<blob::Store>,
        artifact_bucket: impl Into<String>,
    ) -> Self {
        self.blobs = Some(blobs);
        self.artifact_bucket = artifact_bucket.into();
        self
    }

    #[must_use]
    pub fn broker(&self) -> &JitSecretBroker {
        &self.broker
    }

    #[must_use]
    pub fn public_url(&self) -> &str {
        &self.public_url
    }

    /// Compiles a claimed turn into a self-contained [`PreparedTurnSpec`]:
    /// - Mints a scoped per-turn `vsp_…` run token (`TOKEN_KIND_RUN`)
    /// - Resolves attached repositories into `Vec<RepoCheckoutSpec>`
    /// - Resolves turn attachments into `Vec<AttachmentDigest>` (with SHA-256 CAS digests)
    /// - Generates `.agents/rules/vesper-01.md` rules and checkpoint hydration flags
    /// - Brokers turn-scoped credentials via [`JitSecretBroker`] without `SECRETS_KEY`.
    pub async fn compile(&self, mut input: CompileTurnInput) -> Result<PreparedTurnSpec, AppError> {
        let loaded_run = qs::get_run(&self.pool, input.run_id, input.workspace_id)
            .await
            .map_err(db)?;

        let mut resolved_spec = Resolved::default();
        let mut run_purpose = String::from("chat");
        if let Some(run) = &loaded_run {
            run_purpose.clone_from(&run.purpose);
            if input.agent_id.is_none() {
                input.agent_id = Some(run.agent_id);
            }
            if input.dispatched_by_user_id.is_none() {
                input.dispatched_by_user_id = run.dispatched_by_user_id;
            }
            if input.resume_session_id.is_none() {
                input.resume_session_id.clone_from(&run.harness_session_id);
            }
            if input.checkpoint_branch.is_none() {
                input.checkpoint_branch.clone_from(&run.checkpoint_branch);
            }
            if input.model.is_none() && !run.model.trim().is_empty() {
                input.model = Some(run.model.clone());
            }
            if let Ok(parsed) = serde_json::from_value::<Resolved>(run.resolved_spec.clone()) {
                resolved_spec = parsed;
            }
        }

        let agent_id = match input.agent_id {
            Some(id) => id,
            None => {
                return Err(AppError::NotFound);
            }
        };

        let chat_session = match input.chat_id {
            Some(cid) => qc::get_chat_session(&self.pool, cid, input.workspace_id)
                .await
                .map_err(db)?,
            None => qs::chat_session_of_run(&self.pool, input.run_id)
                .await
                .map_err(db)?,
        };
        if let Some(chat) = &chat_session {
            input.chat_id = Some(chat.id);
            if input.effort.is_none() && !chat.effort.trim().is_empty() {
                input.effort = Some(chat.effort.clone());
            }
        }

        if resolved_spec.harness.trim().is_empty() {
            resolved_spec.harness = normalize_backend(&input.harness);
        }
        if let Some(m) = &input.model {
            resolved_spec.model.clone_from(m);
        }

        let scopes = if !input.scopes.is_empty() {
            input.scopes.clone()
        } else {
            resolved_spec
                .scopes
                .iter()
                .filter(|s| matches!(s.mode, Mode::Allowed))
                .map(|s| s.scope.clone())
                .collect()
        };
        let repo_writable = scopes.iter().any(|s| s == "repo:write")
            || resolved_spec.scopes.is_empty()
            || is_chat_purpose(&run_purpose);

        // 1. Mint scoped per-turn `vsp_…` run token.
        let expires = Utc::now() + chrono::Duration::hours(24);
        let label = format!("run {} turn {}", short_id(input.run_id), input.seq.max(1));
        let mcp_token = {
            let mut conn = self.pool.acquire().await.map_err(db)?;
            let (token, _) = issue_token(
                &mut conn,
                agent_id,
                TOKEN_KIND_RUN,
                &label,
                Some(input.run_id),
                input.dispatched_by_user_id,
                Some(expires),
            )
            .await?;
            token
        };

        // 2. Resolve attached repositories.
        let repo_checkouts = self
            .resolve_repositories(
                chat_session.as_ref(),
                input.checkpoint_branch.as_deref(),
                repo_writable,
            )
            .await?;

        // 3. Resolve attachment blobs (including SHA-256 digests when present).
        let (attachment_digests, attachment_note) = self
            .resolve_turn_attachments(input.turn_id, input.seq.max(1))
            .await?;
        if !attachment_note.is_empty() {
            input.prompt.push_str(&attachment_note);
        }

        // 4. Resolve commit author identity for credentials & git env.
        let git_author = self
            .resolve_git_author(
                input.workspace_id,
                input.dispatched_by_user_id,
                chat_session.as_ref(),
            )
            .await;

        // 5. Build instructions markdown for `.agents/rules/vesper-01.md`.
        let instructions_markdown = self
            .build_instructions_markdown(
                &run_purpose,
                &resolved_spec,
                chat_session.as_ref(),
                input.run_id,
            )
            .await?;

        // 6. Broker turn-scoped credentials via JitSecretBroker (zero SECRETS_KEY exposure).
        let credentials = self
            .broker
            .broker_for_turn(
                input.workspace_id,
                &input.harness,
                &repo_checkouts,
                git_author,
            )
            .await?;

        let timeout_secs = input.timeout_secs.or_else(|| {
            vesper_harness::gocompat::go_parse_duration(&resolved_spec.budget.max_runtime)
                .filter(|&ns| ns > 0)
                .and_then(|ns| u64::try_from(ns / 1_000_000_000).ok())
                .filter(|&s| s > 0)
        });

        Ok(assemble_turn_spec(AssembleTurnParams {
            run_id: input.run_id,
            turn_id: input.turn_id,
            workspace_id: input.workspace_id,
            chat_id: input.chat_id,
            seq: input.seq.max(1),
            harness: input.harness,
            model: input.model,
            effort: input.effort,
            prompt: input.prompt,
            instructions_markdown,
            system_append: input.system_append,
            resume_session_id: input.resume_session_id,
            checkpoint_branch: input.checkpoint_branch,
            public_url: self.public_url.clone(),
            mcp_token,
            scopes,
            repo_checkouts,
            attachment_digests,
            credentials,
            env: BTreeMap::new(),
            policy_mode: input.policy_mode,
            timeout_secs,
        }))
    }

    async fn resolve_repositories(
        &self,
        chat: Option<&ChatSession>,
        run_checkpoint_branch: Option<&str>,
        repo_writable: bool,
    ) -> Result<Vec<RepoCheckoutSpec>, AppError> {
        let Some(chat) = chat else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        let mut seen_urls = HashSet::new();

        let chat_repos = qrepo::chat_repositories(&self.pool, chat.id)
            .await
            .map_err(db)?;
        for repo in chat_repos {
            let url = repo.repo_url.trim();
            if url.is_empty() || !seen_urls.insert(url.to_owned()) {
                continue;
            }
            let target_dir = if repo.directory.trim().is_empty() {
                ".".to_owned()
            } else {
                repo.directory.trim().to_owned()
            };
            let checkout_ref = repo
                .fork_branch
                .clone()
                .filter(|b| !b.trim().is_empty())
                .or_else(|| repo.work_branches.last().cloned());
            let checkpoint_branch = repo
                .checkpoint_branch
                .clone()
                .filter(|b| !b.trim().is_empty())
                .or_else(|| {
                    run_checkpoint_branch
                        .map(str::trim)
                        .filter(|b| !b.is_empty())
                        .map(ToOwned::to_owned)
                });
            out.push(RepoCheckoutSpec {
                repo_id: repo_stable_id(url),
                name: repo_display_name(url),
                clone_url: url.to_owned(),
                target_dir,
                default_branch: None,
                checkout_ref,
                checkpoint_branch,
                writable: repo_writable,
            });
        }

        if let Some(primary_url) = chat.repo_url.as_deref().map(str::trim)
            && !primary_url.is_empty()
            && seen_urls.insert(primary_url.to_owned())
        {
            out.push(RepoCheckoutSpec {
                repo_id: repo_stable_id(primary_url),
                name: repo_display_name(primary_url),
                clone_url: primary_url.to_owned(),
                target_dir: ".".to_owned(),
                default_branch: None,
                checkout_ref: chat.work_branches.last().cloned(),
                checkpoint_branch: run_checkpoint_branch
                    .map(str::trim)
                    .filter(|b| !b.is_empty())
                    .map(ToOwned::to_owned),
                writable: repo_writable,
            });
        }

        if let Some(space_id) = chat.space_id {
            let space_repos = list_chat_space_repositories(&self.pool, space_id)
                .await
                .map_err(db)?;
            for sr in space_repos {
                let url = sr.repo_url.trim();
                if url.is_empty() || !seen_urls.insert(url.to_owned()) {
                    continue;
                }
                let name = repo_display_name(url);
                let target_dir = name
                    .rsplit('/')
                    .next()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("repo")
                    .to_owned();
                out.push(RepoCheckoutSpec {
                    repo_id: sr.id.to_string(),
                    name,
                    clone_url: url.to_owned(),
                    target_dir,
                    default_branch: None,
                    checkout_ref: None,
                    checkpoint_branch: None,
                    writable: repo_writable && !sr.read_only,
                });
            }
        }

        Ok(out)
    }

    async fn resolve_turn_attachments(
        &self,
        turn_id: Uuid,
        seq: i32,
    ) -> Result<(Vec<AttachmentDigest>, String), AppError> {
        let Some(msg) = qc::chat_message_for_turn(&self.pool, Some(turn_id))
            .await
            .map_err(db)?
        else {
            return Ok((Vec::new(), String::new()));
        };
        let attachments = qc::list_chat_attachments_for_messages(&self.pool, &[msg.id])
            .await
            .map_err(db)?;
        if attachments.is_empty() {
            return Ok((Vec::new(), String::new()));
        }

        let base_url = self.public_url.trim().trim_end_matches('/');
        let mut digests = Vec::with_capacity(attachments.len());
        let mut note = String::from(
            "\n\nThe person attached these files to this message. Open each with your file-reading tool before answering:\n",
        );

        for (idx, att) in attachments.iter().enumerate() {
            let mut clean_name = chat_attachment_disk_name(&chat_attachment_name(&att.filename));
            if clean_name.is_empty() || clean_name.starts_with('.') {
                clean_name = format!("file{clean_name}");
            }
            let disk_path = format!(
                ".vesper-run/attachments/turn-{seq}/{}-{clean_name}",
                idx + 1
            );
            let fallback_size = u64::try_from(att.size_bytes).unwrap_or(0);

            let (sha256, size_bytes, content_type, download_url) = if let Some(blobs) = &self.blobs
            {
                match blobs
                    .ensure_cas_for_object(&self.artifact_bucket, &att.blob_key)
                    .await
                {
                    Ok(cas) => {
                        let ct = if att.content_type.trim().is_empty() {
                            cas.content_type
                        } else {
                            att.content_type.clone()
                        };
                        let dl = format!("{base_url}/api/v1/runner-nodes/blobs/{}", cas.sha256);
                        (cas.sha256, cas.size, ct, Some(dl))
                    }
                    Err(blob::BlobError::NotFound) => {
                        (String::new(), fallback_size, att.content_type.clone(), None)
                    }
                    Err(err) => return Err(AppError::internal(err)),
                }
            } else {
                let maybe_sha =
                    blob::Store::normalize_sha256_hex(&att.blob_key).unwrap_or_default();
                let dl = if !maybe_sha.is_empty() {
                    Some(format!("{base_url}/api/v1/runner-nodes/blobs/{maybe_sha}"))
                } else {
                    let encoded_key: String =
                        url::form_urlencoded::byte_serialize(att.blob_key.as_bytes()).collect();
                    Some(format!(
                        "{base_url}/api/v1/runner-nodes/blobs/{}/resolve?key={encoded_key}",
                        self.artifact_bucket
                    ))
                };
                (maybe_sha, fallback_size, att.content_type.clone(), dl)
            };

            note.push_str(&format!(
                "- `{disk_path}`: {:?} ({content_type})\n",
                att.filename
            ));
            digests.push(AttachmentDigest {
                attachment_id: att.id.to_string(),
                filename: att.filename.clone(),
                disk_path,
                content_type,
                size_bytes,
                sha256,
                download_url,
            });
        }

        Ok((digests, note))
    }

    async fn resolve_git_author(
        &self,
        workspace_id: Uuid,
        dispatched_by_user_id: Option<Uuid>,
        chat: Option<&ChatSession>,
    ) -> Option<(String, String)> {
        if let Some(chat) = chat
            && let Ok(author) = chat_commit_author(&self.pool, chat).await
        {
            return Some(author);
        }
        let user = match dispatched_by_user_id {
            Some(uid) => vesper_db::identity::get_user(&self.pool, uid, workspace_id)
                .await
                .ok()
                .flatten(),
            None => vesper_db::identity::get_local_user(&self.pool)
                .await
                .ok()
                .flatten(),
        }?;
        if user.workspace_id != workspace_id {
            return None;
        }
        Some((user.name, user.email))
    }

    async fn build_instructions_markdown(
        &self,
        purpose: &str,
        spec: &Resolved,
        chat: Option<&ChatSession>,
        run_id: Uuid,
    ) -> Result<String, AppError> {
        if let Some(chat) = chat
            && is_chat_purpose(purpose)
        {
            let mut chat_spec = spec.clone();
            let mut conn = self.pool.acquire().await.map_err(db)?;
            if let Ok(repo_note) = chat_repository_note(&mut conn, None, chat).await {
                chat_spec.instructions.push_str(&repo_note);
            }
            return Ok(chat_agents_md_in_space(
                &chat_spec,
                &[],
                "",
                "",
                None,
                "",
                "",
                chat.temporary,
            ));
        }
        if matches!(purpose, "research" | "workflow" | "learning")
            && !spec.instructions.trim().is_empty()
        {
            return Ok(spec.instructions.clone());
        }
        let label = format!("run-{}", short_id(run_id));
        Ok(persona_agents_md("", spec, &[], &label, false, None, 0))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    struct MapSecretReader {
        entries: HashMap<String, String>,
    }

    impl MapSecretReader {
        fn new(
            items: impl IntoIterator<Item = (&'static str, &'static str)>,
        ) -> Arc<dyn SecretReader> {
            Arc::new(Self {
                entries: items
                    .into_iter()
                    .map(|(k, v)| (k.to_owned(), v.to_owned()))
                    .collect(),
            })
        }
    }

    impl SecretReader for MapSecretReader {
        fn reveal<'a>(
            &'a self,
            _ws: Uuid,
            name: &'a str,
        ) -> BoxFuture<'a, Result<String, AppError>> {
            let val = self.entries.get(name).cloned();
            Box::pin(async move { val.ok_or(AppError::NotFound) })
        }
    }

    fn sample_repo() -> RepoCheckoutSpec {
        RepoCheckoutSpec {
            repo_id: "repo-1".into(),
            name: "acme/vesper".into(),
            clone_url: "https://github.com/acme/vesper.git".into(),
            target_dir: ".".into(),
            default_branch: Some("main".into()),
            checkout_ref: Some("feat/wave2".into()),
            checkpoint_branch: Some("vesper/checkpoints/run-1".into()),
            writable: true,
        }
    }

    #[test]
    fn mcp_url_formats_trailing_slashes_cleanly() {
        assert_eq!(
            format_mcp_url("https://vesper.example.com"),
            "https://vesper.example.com/mcp"
        );
        assert_eq!(
            format_mcp_url("https://vesper.example.com/"),
            "https://vesper.example.com/mcp"
        );
        assert_eq!(
            format_mcp_url("http://localhost:8000///"),
            "http://localhost:8000/mcp"
        );
        assert_eq!(
            format_mcp_url("http://localhost:8000/mcp/"),
            "http://localhost:8000/mcp"
        );
    }

    #[tokio::test]
    async fn jit_secret_broker_scopes_by_backend_and_never_leaks_secrets_key() {
        let ws = Uuid::now_v7();
        let reader = MapSecretReader::new([
            ("SECRETS_KEY", "master-encryption-key-must-never-leak"),
            ("harness:anthropic", "sk-ant-api03-secret"),
            ("harness:openai", "sk-proj-openai-secret"),
            ("harness:google", "AIzaSy-gemini-secret"),
            ("git:pat", "ghp_pat_token_123"),
            ("git:ssh_key", "-----BEGIN OPENSSH PRIVATE KEY-----\ntest\n"),
            ("db:staging", "postgres://staging-secret"),
            ("stripe:live", "sk_live_unrelated"),
        ]);
        let broker = JitSecretBroker::new(Some(reader));

        // 1. Claude turn WITHOUT repos: gets ONLY ANTHROPIC_API_KEY, no OpenAI/Gemini, no git creds, no SECRETS_KEY.
        let claude_no_repo = broker
            .broker_for_turn(
                ws,
                "claude-code",
                &[],
                Some(("Alice".into(), "alice@example.com".into())),
            )
            .await
            .unwrap();
        assert_eq!(
            claude_no_repo
                .env
                .get("ANTHROPIC_API_KEY")
                .map(String::as_str),
            Some("sk-ant-api03-secret")
        );
        assert!(!claude_no_repo.env.contains_key("OPENAI_API_KEY"));
        assert!(!claude_no_repo.env.contains_key("GEMINI_API_KEY"));
        assert!(!claude_no_repo.env.contains_key("GH_TOKEN"));
        assert!(!claude_no_repo.env.contains_key("GITHUB_TOKEN"));
        assert!(!claude_no_repo.env.contains_key("SECRETS_KEY"));
        assert!(claude_no_repo.ssh_private_key.is_none());
        assert_eq!(claude_no_repo.git_author_name.as_deref(), Some("Alice"));
        assert_eq!(
            claude_no_repo.git_author_email.as_deref(),
            Some("alice@example.com")
        );
        let serialized = serde_json::to_string(&claude_no_repo).unwrap();
        assert!(!serialized.contains("master-encryption-key"));
        assert!(!serialized.contains("sk-proj-openai-secret"));
        assert!(!serialized.contains("AIzaSy-gemini-secret"));
        assert!(!serialized.contains("staging-secret"));
        assert!(!serialized.contains("sk_live_unrelated"));

        // 2. Codex turn WITH attached repo: gets OPENAI_API_KEY + git PAT + git SSH key, no Claude/Gemini/SECRETS_KEY.
        let codex_with_repo = broker
            .broker_for_turn(ws, "codex", &[sample_repo()], None)
            .await
            .unwrap();
        assert_eq!(
            codex_with_repo
                .env
                .get("OPENAI_API_KEY")
                .map(String::as_str),
            Some("sk-proj-openai-secret")
        );
        assert_eq!(
            codex_with_repo.env.get("GH_TOKEN").map(String::as_str),
            Some("ghp_pat_token_123")
        );
        assert_eq!(
            codex_with_repo.env.get("GITHUB_TOKEN").map(String::as_str),
            Some("ghp_pat_token_123")
        );
        assert!(
            codex_with_repo
                .ssh_private_key
                .as_deref()
                .is_some_and(|k| k.contains("OPENSSH PRIVATE KEY"))
        );
        assert!(
            codex_with_repo
                .known_hosts
                .as_deref()
                .is_some_and(|kh| kh.contains("github.com ssh-ed25519"))
        );
        assert!(!codex_with_repo.env.contains_key("ANTHROPIC_API_KEY"));
        assert!(!codex_with_repo.env.contains_key("GEMINI_API_KEY"));
        assert!(!codex_with_repo.env.contains_key("SECRETS_KEY"));

        // 3. Antigravity turn: gets GEMINI_API_KEY only.
        let agy_bundle = broker
            .broker_for_turn(ws, "antigravity", &[], None)
            .await
            .unwrap();
        assert_eq!(
            agy_bundle.env.get("GEMINI_API_KEY").map(String::as_str),
            Some("AIzaSy-gemini-secret")
        );
        assert!(!agy_bundle.env.contains_key("ANTHROPIC_API_KEY"));
        assert!(!agy_bundle.env.contains_key("OPENAI_API_KEY"));
        assert!(!agy_bundle.env.contains_key("SECRETS_KEY"));
    }

    #[tokio::test]
    async fn claude_oauth_token_maps_to_claude_code_oauth_env() {
        let ws = Uuid::now_v7();
        let oauth_tok = "sk-ant-oat01-abcdefghijklmnopqrstuvwxyz0123456789";
        let reader = MapSecretReader::new([("harness:anthropic", oauth_tok)]);
        let broker = JitSecretBroker::new(Some(reader));

        let bundle = broker
            .broker_for_turn(ws, "claude-code", &[], None)
            .await
            .unwrap();
        assert_eq!(
            bundle
                .env
                .get("CLAUDE_CODE_OAUTH_TOKEN")
                .map(String::as_str),
            Some(oauth_tok)
        );
        assert!(!bundle.env.contains_key("ANTHROPIC_API_KEY"));
    }

    #[test]
    fn assemble_turn_spec_builds_rules_checkpoint_mcp_and_scrubs_secrets_key() {
        let run_id = Uuid::now_v7();
        let turn_id = Uuid::now_v7();
        let workspace_id = Uuid::now_v7();
        let chat_id = Uuid::now_v7();

        let mut env = BTreeMap::new();
        env.insert("SECRETS_KEY".into(), "forbidden-env-leak".into());
        env.insert("VESPER_SECRETS_KEY".into(), "forbidden-env-leak-2".into());
        env.insert("RUST_BACKTRACE".into(), "1".into());

        let mut creds = PreparedCredentialBundle::default();
        creds
            .env
            .insert("SECRETS_KEY".into(), "forbidden-cred-leak".into());
        creds
            .env
            .insert("ANTHROPIC_API_KEY".into(), "sk-ant-valid".into());
        creds.git_author_name = Some("Liam".into());
        creds.git_author_email = Some("liam@vesper.dev".into());

        let att = AttachmentDigest {
            attachment_id: Uuid::now_v7().to_string(),
            filename: "diagram.png".into(),
            disk_path: ".vesper-run/attachments/turn-2/1-diagram.png".into(),
            content_type: "image/png".into(),
            size_bytes: 4096,
            sha256: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".into(),
            download_url: Some(
                "https://cp.vesper.dev/api/v1/runner-nodes/blobs/e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
                    .into(),
            ),
        };

        let spec = assemble_turn_spec(AssembleTurnParams {
            run_id,
            turn_id,
            workspace_id,
            chat_id: Some(chat_id),
            seq: 2,
            harness: "claude".into(),
            model: Some("claude-sonnet-4-6".into()),
            effort: Some("high".into()),
            prompt: "Implement the control plane".into(),
            instructions_markdown: "# Vesper Rules\nFollow workspace conventions.\n".into(),
            system_append: None,
            resume_session_id: Some("sess-42".into()),
            checkpoint_branch: Some("vesper/cp/123".into()),
            public_url: "https://cp.vesper.dev/".into(),
            mcp_token: "vsp_test_scoped_run_token".into(),
            scopes: vec!["chat".into(), "repo:write".into()],
            repo_checkouts: vec![sample_repo()],
            attachment_digests: vec![att.clone()],
            credentials: creds,
            env,
            policy_mode: LocalPolicyMode::VmAuto,
            timeout_secs: Some(600),
        });

        assert_eq!(spec.run_id, run_id.to_string());
        assert_eq!(spec.turn_id, turn_id.to_string());
        assert_eq!(spec.workspace_id, workspace_id.to_string());
        assert_eq!(spec.chat_id.as_deref(), Some(chat_id.to_string().as_str()));
        assert_eq!(spec.seq, 2);
        assert_eq!(spec.backend, "claude-code");
        assert_eq!(spec.model.as_deref(), Some("claude-sonnet-4-6"));
        assert_eq!(spec.effort.as_deref(), Some("high"));
        assert_eq!(spec.mcp_url.as_deref(), Some("https://cp.vesper.dev/mcp"));
        assert_eq!(spec.mcp_token.as_deref(), Some("vsp_test_scoped_run_token"));
        assert!(spec.hydrate_from_checkpoint);
        assert_eq!(spec.checkpoint_branch.as_deref(), Some("vesper/cp/123"));
        assert_eq!(spec.resume_session_id.as_deref(), Some("sess-42"));
        assert_eq!(spec.attachment_digests, vec![att]);
        assert_eq!(spec.repo_checkouts.len(), 1);
        assert!(
            spec.rules_files
                .iter()
                .any(|r| r.path == ".agents/rules/vesper-01.md"
                    && r.content.contains("Follow workspace conventions."))
        );
        assert!(!spec.env.contains_key("SECRETS_KEY"));
        assert!(!spec.env.contains_key("VESPER_SECRETS_KEY"));
        assert!(!spec.credentials.env.contains_key("SECRETS_KEY"));
        assert_eq!(
            spec.env.get("GIT_AUTHOR_NAME").map(String::as_str),
            Some("Liam")
        );
        assert_eq!(
            spec.env.get("GIT_AUTHOR_EMAIL").map(String::as_str),
            Some("liam@vesper.dev")
        );
        let wire = serde_json::to_string(&spec).unwrap();
        assert!(!wire.contains("forbidden-env-leak"));
        assert!(!wire.contains("forbidden-cred-leak"));
    }

    #[tokio::test]
    async fn turn_compiler_mints_vsp_token_and_compiles_from_postgres() {
        let db = match vesper_db::testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("{e}"),
        };
        vesper_db::seed::run(
            &db.pool,
            &vesper_db::seed::Options::default(),
            vesper_core::auth::hash_password,
        )
        .await
        .unwrap();
        let user = vesper_db::identity::get_local_user(&db.pool)
            .await
            .unwrap()
            .unwrap();
        let agent = crate::agents::store::create_agent(
            &db.pool,
            &crate::agents::store::CreateAgentParams {
                workspace_id: user.workspace_id,
                name: "CompilerAgent".into(),
                handle: "compiler-agent".into(),
                color_index: 0,
                role: "Engineer".into(),
                specialty: "Rust".into(),
                model: "claude-sonnet-4-6".into(),
                status: "idle".into(),
                kind: None,
            },
        )
        .await
        .unwrap();

        let run = qs::create_run(
            &db.pool,
            &qs::CreateRunParams {
                workspace_id: user.workspace_id,
                agent_id: agent.id,
                mode: "managed".into(),
                state: "running".into(),
                resolved_spec: serde_json::json!({
                    "harness": "claude-code",
                    "model": "claude-sonnet-4-6",
                    "instructions": "Compile cleanly.",
                    "scopes": [{"scope": "repo:write", "mode": "allowed"}]
                }),
                definition_version_id: None,
                harness: "claude-code".into(),
                model: "claude-sonnet-4-6".into(),
                purpose: "workflow".into(),
            },
        )
        .await
        .unwrap()
        .unwrap();

        let turn_id = Uuid::now_v7();
        let reader = MapSecretReader::new([
            ("SECRETS_KEY", "never-expose-this"),
            ("harness:anthropic", "sk-ant-compiled"),
            ("harness:openai", "sk-openai-excluded"),
        ]);
        let compiler = TurnCompiler::new(db.pool.clone(), Some(reader), "https://api.vesper.test/");

        let spec = compiler
            .compile(CompileTurnInput {
                run_id: run.id,
                turn_id,
                workspace_id: user.workspace_id,
                agent_id: Some(agent.id),
                chat_id: None,
                dispatched_by_user_id: Some(user.id),
                seq: 1,
                prompt: "Ship Wave 2".into(),
                harness: "claude-code".into(),
                model: Some("claude-sonnet-4-6".into()),
                effort: Some("medium".into()),
                system_append: None,
                resume_session_id: None,
                checkpoint_branch: Some("vesper/checkpoint/abc".into()),
                scopes: Vec::new(),
                policy_mode: LocalPolicyMode::VmAuto,
                timeout_secs: None,
            })
            .await
            .unwrap();

        assert_eq!(spec.mcp_url.as_deref(), Some("https://api.vesper.test/mcp"));
        let minted_tok = spec.mcp_token.as_deref().unwrap();
        assert!(minted_tok.starts_with("vsp_"));

        let mut conn = db.pool.acquire().await.unwrap();
        let caller = crate::agents::tokens::resolve_token(&mut conn, minted_tok)
            .await
            .unwrap();
        assert_eq!(caller.kind, TOKEN_KIND_RUN);
        assert_eq!(caller.run_id, Some(run.id));
        drop(conn);

        assert_eq!(
            spec.credentials
                .env
                .get("ANTHROPIC_API_KEY")
                .map(String::as_str),
            Some("sk-ant-compiled")
        );
        assert!(!spec.credentials.env.contains_key("OPENAI_API_KEY"));
        assert!(!spec.credentials.env.contains_key("SECRETS_KEY"));
        assert!(spec.hydrate_from_checkpoint);
        assert!(
            spec.rules_files
                .iter()
                .any(|r| r.path == ".agents/rules/vesper-01.md")
        );

        db.close().await;
    }
}
