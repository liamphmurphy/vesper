//! Plane 1 `TurnCompiler` & Just-in-Time `SecretBroker`: compiles self-contained
//! [`vesper_proto::runner_node::PreparedTurnSpec`] payloads so compute nodes
//! execute turns without `PgPool` or `SECRETS_KEY`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use chrono::Utc;
use futures_util::future::BoxFuture;
use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::blob;
use vesper_core::error::AppError;
use vesper_core::secrets::SecretBox;
use vesper_harness::agentdef::{HarnessKind, Mode, Resolved};
use vesper_harness::instructions::{AGENTS_SECTION_PATH, instruction_files};
use vesper_harness::skills::{SKILLS_EXCLUDE_FILE, merge_skills};
use vesper_proto::runner_node::RunnerPolicyMode;
use vesper_proto::runner_node::{
    AttachmentDigest, ISOLATION_CONTAINED, ISOLATION_HOST, ISOLATION_MICROVM, McpServerSpec,
    PreparedCredentialBundle, PreparedTurnSpec, RepoCheckoutSpec, RulesFileSpec, TurnFileSpec,
};

use super::autorag::TurnRecall;
use super::chat_image_worker::BlobStoreAdapter;
use super::chat_images::{IMAGE_FOLLOWUP_STEPS, image_followup_path, push_image_followup_entry};
use super::execution::db;
use super::prepare::{
    ChatContextSources, ContextFile, chat_commit_author, populate_harness_credentials_into,
};
use super::rollover::{clear_plan_step_rollover, plan_step_prompt};
use super::runner_lifecycle::{AttachmentStore, short_id};
use super::turn_inputs::{
    TurnInputBuilder, TurnInputError, TurnInputs, TurnRef, first_turn, record_context_reads,
};
use super::vm_deps::load_chat_vm_deps;
use crate::agents::tokens::{TOKEN_KIND_RUN, issue_token};
pub use crate::chatmodels::SecretReader;
use crate::execution::{HOST_APPROVAL_HOOK_SECS, is_host_class, run_host_node, run_isolation};
use crate::localmodel::locality::{
    LocalModelLocality, discover_mesh_local_models, is_private_tailnet_url,
    validate_local_only_privacy_target, validate_local_only_provider,
};
use crate::localmodel::{Provider as LocalProvider, Service as LocalModels};
use crate::repositories::canonical;
use crate::runs::chat_personas::chat_speaker_id;
use crate::runs::chatrefs::ChatRefs;
use crate::runs::execution::resolve_execution_settings;
use crate::runs::{PURPOSE_CHAT, is_chat_purpose};
use crate::store::chat_spaces::list_chat_space_repositories;
use crate::store::execution as qe;
use crate::store::models::{ChatSession, Run, RunTurn};
use crate::store::{chat as qc, chat_image_jobs as qij, repositories as qrepo, runs as qs};
use crate::vmdeps;

/// Error returned by [`TurnCompiler::compile`].
pub type TurnCompileError = AppError;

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
    HarnessKind::from_alias(trimmed)
        .map(|k| k.as_str().to_owned())
        .unwrap_or_else(|| trimmed.to_owned())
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
        populate_harness_credentials_into(
            self.secrets.as_ref(),
            workspace_id,
            &canonical,
            &mut bundle,
        )
        .await?;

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
    /// What queued the turn (`run_turns.trigger`): an image follow-up or a PR
    /// gate remediation gets no reference hints or Auto-RAG.
    pub trigger: String,
    /// When the turn was queued (`run_turns.started_at`); a first turn's
    /// context reads are timed just before it.
    pub turn_started_at: Option<chrono::DateTime<Utc>>,
    pub harness: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub system_append: Option<String>,
    pub resume_session_id: Option<String>,
    pub checkpoint_branch: Option<String>,
    pub hydrate_from_checkpoint_override: Option<bool>,
    pub scopes: Vec<String>,
    pub policy_mode: RunnerPolicyMode,
    pub timeout_secs: Option<u64>,
}

impl Default for CompileTurnInput {
    fn default() -> Self {
        Self {
            run_id: Uuid::nil(),
            turn_id: Uuid::nil(),
            workspace_id: Uuid::nil(),
            agent_id: None,
            chat_id: None,
            dispatched_by_user_id: None,
            seq: 1,
            prompt: String::new(),
            trigger: String::new(),
            turn_started_at: None,
            harness: String::new(),
            model: None,
            effort: None,
            system_append: None,
            resume_session_id: None,
            checkpoint_branch: None,
            hydrate_from_checkpoint_override: None,
            scopes: Vec::new(),
            policy_mode: RunnerPolicyMode::VmAuto,
            timeout_secs: None,
        }
    }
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
            trigger: turn.trigger.clone(),
            turn_started_at: Some(turn.started_at),
            harness: run.harness.clone(),
            model,
            effort,
            system_append: None,
            resume_session_id: run.harness_session_id.clone(),
            checkpoint_branch: run.checkpoint_branch.clone(),
            hydrate_from_checkpoint_override: None,
            scopes: Vec::new(),
            policy_mode: RunnerPolicyMode::VmAuto,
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
    /// Generated files for the workspace (context, unpacked zips, Space
    /// sources, reference images).
    pub workspace_files: Vec<TurnFileSpec>,
    /// The harness spec as `Resolved` JSON (skills, harness options, scopes).
    pub harness_spec: Option<serde_json::Value>,
    pub credentials: PreparedCredentialBundle,
    pub env: BTreeMap<String, String>,
    pub policy_mode: RunnerPolicyMode,
    pub timeout_secs: Option<u64>,
}

/// Builds workspace instruction files (always including `.agents/rules/vesper-01.md`)
/// for `backend` and `instructions_markdown`.
///
/// The generated `.agents/rules/*` files land at the workspace root, which is
/// the checkout of a chat's repository. They are listed in
/// `.vesper-run/skills-exclude.txt`, which the turn wrapper adds to
/// `.git/info/exclude`, so they never show as untracked changes (the
/// `clean_worktree` PR gate) in a repository that doesn't ignore them itself.
#[must_use]
pub fn build_rules_files(backend: &str, instructions_markdown: &str) -> Vec<RulesFileSpec> {
    let canonical = normalize_backend(backend);
    // The harness's own exclude list only covers agy's split rule files; the
    // excludes are derived from what is actually written below instead, so
    // `git_exclude` is deliberately not used here.
    let mapped = instruction_files(&canonical, instructions_markdown.as_bytes()).files;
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

    let mut exclude: Vec<String> = out
        .iter()
        .filter(|r| r.path.starts_with(GENERATED_RULES_DIR))
        .map(|r| format!("/{}", r.path))
        .collect();
    if !exclude.is_empty() && !out.iter().any(|r| r.path == SKILLS_EXCLUDE_FILE) {
        exclude.sort();
        exclude.dedup();
        out.push(RulesFileSpec {
            path: SKILLS_EXCLUDE_FILE.to_owned(),
            content: format!("{}\n", exclude.join("\n")),
            executable: false,
        });
    }

    out
}

/// The largest generated text file a [`PreparedTurnSpec`] carries inline;
/// larger or binary ones go through CAS.
const MAX_INLINE_TURN_FILE_BYTES: usize = 64 * 1024;

/// Where generated always-on rule files are written (agy's `.agents/rules`).
const GENERATED_RULES_DIR: &str = ".agents/rules/";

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
        // `compile` sets these from the run's resolved spec.
        mcp_servers: Vec::new(),
        scopes: params.scopes,
        env,
        credentials: params.credentials,
        policy_mode: params.policy_mode,
        timeout_secs: params.timeout_secs,
        nix_packages: Vec::new(),
        nix_flake_ref: None,
        allow_unfree: false,
        // `compile` sets these from the run's spec; default-no is microVM.
        isolation: ISOLATION_MICROVM.to_owned(),
        approval_wait_secs: 0,
        harness_spec: params.harness_spec,
        workspace_files: params.workspace_files,
    }
}

/// The extra MCP servers in a run's resolved spec, as sent to the node.
pub fn prepared_mcp_servers(resolved: &Resolved) -> Vec<McpServerSpec> {
    resolved
        .mcp_servers
        .iter()
        .map(|m| McpServerSpec {
            name: m.name.clone(),
            url: m.url.clone(),
            description: m.description.clone(),
            connector: m.connector,
        })
        .collect()
}

/// A turn's isolation and approval wait from its run's resolved spec. The
/// isolation is the actual value (`contained` stays `contained`: the node
/// picks its sandbox from it). A host or contained turn lets its tool hook
/// wait [`HOST_APPROVAL_HOOK_SECS`] for the
/// person, in YOLO mode too (a `sudo` command still asks there, and the
/// mode can change mid-turn); a microVM turn has no wait.
#[must_use]
pub fn turn_execution(resolved_spec: &serde_json::Value) -> (String, u64) {
    let iso = run_isolation(resolved_spec);
    let wait = if is_host_class(iso) {
        HOST_APPROVAL_HOOK_SECS
    } else {
        0
    };
    (iso.to_owned(), wait)
}

/// The "## Where you run" note a chat turn's instructions end with.
/// `host_names` are the workspace's host machines (the chat's chosen one
/// first, or only it); `this_host` names the machine a host or contained
/// turn runs on.
#[must_use]
pub fn execution_note(
    isolation: &str,
    locked: bool,
    host_names: &[String],
    this_host: Option<&str>,
) -> String {
    let this_name = this_host
        .filter(|n| !n.trim().is_empty())
        .unwrap_or("the person's machine");
    let body = if isolation == ISOLATION_CONTAINED {
        let name = this_name;
        format!(
            "This turn runs on {name}, the person's own machine, with that machine's toolchains, but inside a sandbox. Files outside the workspace (their home folder, other projects, tool caches) aren't readable. The network is only reachable through an allowlisted proxy: model APIs, GitHub and package registries work, and any other host gets HTTP 403 from the proxy. There is no Docker, Keychain or local sockets here. In prompt mode, tool calls that change things wait for the person's approval.\n\nVesper's package tools (`request_packages`, `list_installed_packages`) don't apply here. Global installs (`brew install`, `npm i -g`) write outside the workspace and fail; install into the project instead (for example `npm install`, or a Python virtualenv in the workspace). Commands that need `sudo` or an admin password are the person's to run: Vesper never runs them or types passwords.\n\nIf the task truly needs more (the person's files, Keychain, Docker or other network hosts), call `propose_execution_backend` with backend `host` and a one-sentence reason, then end your turn: the person approves it on a card. When you no longer need this machine at all, call it with backend `microvm` (it applies without approval)."
        )
    } else if isolation == ISOLATION_HOST {
        let name = this_name;
        format!(
            "This turn runs directly on {name}, the person's own machine, not in a VM: you can reach their files and apps, so be careful. In prompt mode, tool calls that change things wait for the person's approval.\n\nVesper's package tools (`request_packages`, `list_installed_packages`) don't apply here. If you need a tool that isn't installed, install it with this machine's own package manager (for example `brew install`, `npm i -g`, `pnpm add -g`, `pip install`, `cargo install`, `go install`): in prompt mode the person approves each install, and it stays on their machine after the chat, so install only what the task needs and say why. Commands that need `sudo` or an admin password are the person's to run: Vesper never runs them or types passwords. When you try one, the person gets a card to run it in their own Terminal, and you're told whether they ran or skipped it. Don't work around that.\n\nWhen you only need this machine's toolchains, not the person's files, Keychain or unrestricted network, call `propose_execution_backend` with backend `contained` (a sandbox on this machine; it applies without approval). When you no longer need host access at all, call it with backend `microvm` (it applies without approval)."
        )
    } else if locked {
        "This chat's Space never allows host access; don't propose switching.".to_owned()
    } else if host_names.is_empty() {
        return String::new();
    } else {
        let name = host_names.join(" or ");
        format!(
            "This turn runs in an isolated microVM. The person can let this chat run on their own machine ({name}), which reaches their files, apps and Keychain; there it installs tools with the machine's own package manager, each install approved by the person. If the task truly needs that, call the Vesper MCP tool `propose_execution_backend` with backend `host` and a one-sentence reason, then end your turn. If it only needs that machine's toolchains (Xcode, a local SDK) and not the person's files, Keychain or unrestricted network, propose backend `contained` instead: the same machine inside a sandbox. Never claim you switched: the person approves it on a card."
        )
    };
    format!("\n\n## Where you run\n\n{body}\n")
}

/// Key two spellings of one repository share: the canonical GitHub URL when
/// the URL is one, else the lowercased URL without a trailing `/` or `.git`.
fn repo_dedupe_key(url: &str) -> String {
    if let Ok(c) = canonical(url) {
        return c.to_lowercase();
    }
    let lower = url.trim().to_lowercase();
    let s = lower.trim_end_matches('/');
    let s = s.strip_suffix(".git").unwrap_or(s);
    s.trim_end_matches('/').to_owned()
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
    /// `blobs` as the turn-input builder reads attachment bytes.
    attachments: Option<Arc<dyn AttachmentStore>>,
    /// The memory index, persona memory, learned skills and PR gate prompt;
    /// `None` leaves them out, as a `Runner` without them does.
    chat_sources: Option<Arc<dyn ChatContextSources>>,
    chat_refs: ChatRefs,
    /// `None`: Auto-RAG is off.
    recall: Option<Arc<dyn TurnRecall>>,
}

fn match_local_provider_for_model<'a>(
    providers: &'a [LocalProvider],
    model: &str,
) -> Option<&'a LocalProvider> {
    let trimmed = model.trim();
    let matches_exact = |p: &&LocalProvider| {
        !trimmed.is_empty()
            && (p.default_model == trimmed
                || p.fast_model == trimmed
                || p.deep_model == trimmed
                || p.discovered_models.iter().any(|dm| dm.id == trimmed))
    };
    let has_any_model = |p: &&LocalProvider| {
        !p.default_model.is_empty()
            || !p.fast_model.is_empty()
            || !p.deep_model.is_empty()
            || !p.discovered_models.is_empty()
    };

    let enabled: Vec<&LocalProvider> = providers.iter().filter(|p| p.enabled).collect();
    let found_enabled = match trimmed.to_ascii_lowercase().as_str() {
        "fast" => enabled
            .iter()
            .copied()
            .find(|p| !p.fast_model.is_empty())
            .or_else(|| enabled.iter().copied().find(has_any_model)),
        "deep" => enabled
            .iter()
            .copied()
            .find(|p| !p.deep_model.is_empty())
            .or_else(|| enabled.iter().copied().find(has_any_model)),
        "" | "default" => enabled
            .iter()
            .copied()
            .find(|p| !p.default_model.is_empty())
            .or_else(|| enabled.iter().copied().find(has_any_model)),
        _ => enabled
            .iter()
            .copied()
            .find(matches_exact)
            .or_else(|| enabled.first().copied()),
    };
    found_enabled.or_else(|| providers.iter().find(matches_exact))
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
            attachments: None,
            chat_sources: None,
            chat_refs: ChatRefs::default(),
            recall: None,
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
        self.attachments = Some(Arc::new(BlobStoreAdapter(Arc::clone(&blobs))));
        self.blobs = Some(blobs);
        self.artifact_bucket = artifact_bucket.into();
        self
    }

    /// The not-yet-ported prompt parts (memory index, persona memory,
    /// learned skills, PR gate prompt) chat turns get.
    #[must_use]
    pub fn with_chat_sources(mut self, sources: Arc<dyn ChatContextSources>) -> Self {
        self.chat_sources = Some(sources);
        self
    }

    /// Resolves a message's `[[refs]]` (canvas refs need the HTTP port).
    #[must_use]
    pub fn with_chat_refs(mut self, chat_refs: ChatRefs) -> Self {
        self.chat_refs = chat_refs;
        self
    }

    /// Turns on Auto-RAG for chat turns.
    #[must_use]
    pub fn with_recall(mut self, recall: Arc<dyn TurnRecall>) -> Self {
        self.recall = Some(recall);
        self
    }

    /// The shared turn-input builder over this compiler's collaborators.
    fn turn_inputs(&self) -> TurnInputBuilder<'_> {
        TurnInputBuilder {
            pool: &self.pool,
            chat_sources: self.chat_sources.as_deref(),
            attachments: self.attachments.as_deref(),
            attachment_bucket: &self.artifact_bucket,
            chat_refs: &self.chat_refs,
            recall: self.recall.as_deref(),
        }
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
    /// - Enforces fail-closed `local_only` locality locks before minting tokens or revealing secrets
    /// - Mints a scoped per-turn `vsp_…` run token (`TOKEN_KIND_RUN`)
    /// - Resolves attached repositories into `Vec<RepoCheckoutSpec>`
    /// - Resolves turn attachments into `Vec<AttachmentDigest>` (with SHA-256 CAS digests)
    /// - Generates `.agents/rules/vesper-01.md` rules and checkpoint hydration flags
    /// - Brokers turn-scoped credentials via [`JitSecretBroker`] without `SECRETS_KEY`.
    pub async fn compile(
        &self,
        input: impl Into<CompileTurnInput>,
    ) -> Result<PreparedTurnSpec, TurnCompileError> {
        let mut input = input.into();
        let hydrate_override = input.hydrate_from_checkpoint_override;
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
            if input.harness.trim().is_empty() && !run.harness.trim().is_empty() {
                input.harness.clone_from(&run.harness);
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
        } else if input.harness.trim().is_empty() {
            input.harness.clone_from(&resolved_spec.harness);
        }
        if let Some(m) = &input.model {
            resolved_spec.model.clone_from(m);
        }

        // 0. Enforce Local-Only privacy locks fail-closed before minting tokens or brokering secrets.
        let lm = LocalModels::new(self.pool.clone());
        let space_id = chat_session.as_ref().and_then(|c| c.space_id);
        let session_id = chat_session.as_ref().map(|c| c.id);
        let speaker_persona_id = chat_session
            .as_ref()
            .and_then(chat_speaker_id)
            .filter(|id| !id.is_nil());
        let agent_persona_id = (!agent_id.is_nil()).then_some(agent_id);
        let primary_persona = speaker_persona_id.or(agent_persona_id);
        let (mut is_local_only, _) = lm
            .effective_local_only(input.workspace_id, space_id, primary_persona, session_id)
            .await?;
        if !is_local_only
            && let Some(agent_pid) = agent_persona_id
            && primary_persona != Some(agent_pid)
        {
            let (agent_locked, _) = lm
                .effective_local_only(input.workspace_id, None, Some(agent_pid), None)
                .await?;
            is_local_only = agent_locked;
        }
        if is_local_only {
            let canonical_backend = normalize_backend(&input.harness);
            if canonical_backend != "local" {
                validate_local_only_privacy_target(None, true, false)?;
            } else {
                let allow_mesh_opt = resolved_spec.option("allow_mesh_on_private_tailnet")
                    == "true"
                    || std::env::var("VESPER_ALLOW_LOCAL_ONLY_MESH")
                        .ok()
                        .as_deref()
                        == Some("1");
                let providers = lm.list_providers(input.workspace_id).await?;
                let target_model = input
                    .model
                    .as_deref()
                    .unwrap_or(resolved_spec.model.as_str());
                if let Some(prov) = match_local_provider_for_model(&providers, target_model) {
                    let allow_mesh = allow_mesh_opt && is_private_tailnet_url(&prov.base_url);
                    validate_local_only_provider(prov, true, allow_mesh)?;
                } else {
                    let trimmed_model = target_model.trim();
                    let is_apple_edge = matches!(
                        trimmed_model.to_ascii_lowercase().as_str(),
                        "apple_foundation" | "apple-foundation" | "foundation"
                    ) || resolved_spec
                        .option("local_provider_kind")
                        .eq_ignore_ascii_case("apple_foundation");
                    if is_apple_edge {
                        validate_local_only_privacy_target(
                            Some(LocalModelLocality::Edge),
                            true,
                            allow_mesh_opt,
                        )?;
                    } else {
                        let nodes = vesper_db::runner_nodes::list_workspace_runner_nodes(
                            &self.pool,
                            input.workspace_id,
                        )
                        .await
                        .map_err(db)?;
                        let mesh_offers = discover_mesh_local_models(&nodes, Utc::now());
                        let req_cap = resolved_spec.option("inference_capability");
                        let matching_mesh: Vec<_> = mesh_offers
                            .into_iter()
                            .filter(|o| {
                                (!req_cap.is_empty() && o.capability.eq_ignore_ascii_case(req_cap))
                                    || (!trimmed_model.is_empty()
                                        && (o.model_id.as_deref() == Some(trimmed_model)
                                            || o.capability.eq_ignore_ascii_case(trimmed_model)))
                            })
                            .collect();
                        if matching_mesh.is_empty() {
                            validate_local_only_privacy_target(None, true, false)?;
                        } else {
                            let has_tailnet =
                                matching_mesh.iter().any(|o| !o.tailscale_addrs.is_empty());
                            validate_local_only_privacy_target(
                                Some(LocalModelLocality::Mesh),
                                true,
                                allow_mesh_opt && has_tailnet,
                            )?;
                        }
                    }
                }
            }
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

        // 3. The turn's inputs: the one copy of each step the legacy runner
        // took (`TurnInputBuilder`), delivered as CAS digests and inline
        // files instead of bytes in a local workspace.
        let plan_rollover = loaded_run.as_ref().is_some_and(|r| r.rollover_requested);
        if plan_rollover {
            // A plan step asked this run to continue in a fresh session.
            input.resume_session_id = None;
            input.prompt = plan_step_prompt(&input.prompt);
        }
        // An image_followup turn carries what the previous turn's
        // generate_image jobs made (or why they failed).
        let (followup_digests, followup_note) = self.resolve_image_followup(input.turn_id).await?;
        let image_followup = (!followup_note.is_empty()).then(|| (Vec::new(), followup_note));
        let prompt = std::mem::take(&mut input.prompt);
        let inputs = match loaded_run.as_ref() {
            Some(run) => {
                let turn = TurnRef {
                    id: input.turn_id,
                    seq: input.seq.max(1),
                    trigger: &input.trigger,
                };
                let label = format!("RUN-{}", short_id(input.run_id));
                self.turn_inputs()
                    .build(run, &resolved_spec, &label, turn, prompt, image_followup)
                    .await
                    .map_err(|e| match e {
                        // What the legacy runner failed the chat with: the
                        // dispatcher fails the turn with it, not requeues it.
                        TurnInputError::Chat(msg, err) => {
                            tracing::warn!(run = %input.run_id, %err, "turn inputs");
                            AppError::conflict(msg)
                        }
                        TurnInputError::Run(msg) => AppError::conflict(msg),
                    })?
            }
            None => TurnInputs {
                prompt: prompt + &image_followup.map(|(_, p)| p).unwrap_or_default(),
                ..TurnInputs::default()
            },
        };
        if let Some(run) = loaded_run.as_ref() {
            if plan_rollover {
                let payload = clear_plan_step_rollover(&self.pool, run).await;
                self.record_lifecycle(run.id, &payload).await;
            }
            if let Some(payload) = &inputs.recalled {
                self.record_lifecycle(run.id, payload).await;
            }
            // The first turn's delivered pages each count as one read (§6.5).
            let turn = TurnRef {
                id: input.turn_id,
                seq: input.seq.max(1),
                trigger: &input.trigger,
            };
            if first_turn(run, turn) {
                let at = input.turn_started_at.unwrap_or_else(Utc::now);
                record_context_reads(&self.pool, run, at, &inputs.context_files).await;
            }
        }
        // A chat's playbooks and learned skills reach the harness for this
        // turn only; the run's stored spec keeps the persona's own.
        let mut turn_spec = resolved_spec.clone();
        if !inputs.skills.is_empty() {
            turn_spec.skills = merge_skills(&[&resolved_spec.skills, &inputs.skills]);
        }
        let harness_spec = Some(serde_json::to_value(&turn_spec).map_err(AppError::internal)?);
        let TurnInputs {
            prompt,
            section: instructions_markdown,
            context_files,
            files,
            input_images,
            ..
        } = inputs;
        input.prompt = prompt;
        let (mut attachment_digests, workspace_files) = self
            .deliver_turn_files(context_files, files, &input_images)
            .await?;
        attachment_digests.extend(followup_digests);

        // 4. Resolve commit author identity for credentials & git env.
        let git_author = self
            .resolve_git_author(
                input.workspace_id,
                input.dispatched_by_user_id,
                chat_session.as_ref(),
            )
            .await;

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

        // 5. Tell a chat turn where it runs (appended to the instructions,
        // which become the rules file and, for chat turns, the system
        // append).
        let mut instructions_markdown = instructions_markdown;
        let mut system_append = input.system_append.take();
        // Coordinator chats always run in a microVM and have no
        // `propose_execution_backend`, so they get no note.
        if let (Some(chat), Some(run)) = (chat_session.as_ref(), loaded_run.as_ref())
            && run.purpose == PURPOSE_CHAT
        {
            let note = self.execution_note_for(chat, run).await?;
            if !note.is_empty() {
                instructions_markdown.push_str(&note);
                if let Some(sa) = system_append.as_mut() {
                    sa.push_str(&note);
                }
            }
        }

        let timeout_secs = input.timeout_secs.or_else(|| {
            vesper_harness::gocompat::go_parse_duration(&resolved_spec.budget.max_runtime)
                .filter(|&ns| ns > 0)
                .and_then(|ns| u64::try_from(ns / 1_000_000_000).ok())
                .filter(|&s| s > 0)
        });

        let mut spec = assemble_turn_spec(AssembleTurnParams {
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
            system_append,
            resume_session_id: input.resume_session_id,
            checkpoint_branch: input.checkpoint_branch,
            public_url: self.public_url.clone(),
            mcp_token,
            scopes,
            repo_checkouts,
            attachment_digests,
            workspace_files,
            harness_spec,
            credentials,
            env: BTreeMap::new(),
            policy_mode: input.policy_mode,
            timeout_secs,
        });
        if let Some(val) = hydrate_override {
            spec.hydrate_from_checkpoint = val && spec.checkpoint_branch.is_some();
        }
        // Connectors, `vesper_secrets` and Custom App servers the run was
        // resolved with: the node writes them into the harness config.
        spec.mcp_servers = prepared_mcp_servers(&resolved_spec);
        // Where the turn runs comes only from the run's frozen spec; a node
        // refuses a turn whose isolation doesn't match its own.
        if let Some(run) = loaded_run.as_ref() {
            let (iso, wait) = turn_execution(&run.resolved_spec);
            spec.isolation = iso;
            spec.approval_wait_secs = wait;
        }
        // Chat runs carry the VM's Nix packages so the node can install them
        // before the turn (the legacy runner reconciled them in-process).
        if let Some(run) = loaded_run.as_ref().filter(|r| r.purpose == PURPOSE_CHAT) {
            let deps = load_chat_vm_deps(&self.pool, run).await;
            spec.nix_packages = deps.expected_nix_packages();
            spec.nix_flake_ref = Some(deps.workspace.flake_ref());
            spec.allow_unfree = deps.has_capability(vmdeps::CAP_UNFREE);
        }
        Ok(spec)
    }

    /// The "## Where you run" note for a chat turn on `run`.
    async fn execution_note_for(&self, chat: &ChatSession, run: &Run) -> Result<String, AppError> {
        let settings = qe::chat_execution_settings(&self.pool, chat.id)
            .await
            .map_err(db)?
            .unwrap_or_default();
        let resolved = resolve_execution_settings(&settings);
        let nodes = qe::list_host_nodes(&self.pool, chat.workspace_id)
            .await
            .map_err(db)?;
        let name_of = |id: &str| nodes.iter().find(|n| n.id == id).map(|n| n.name.clone());
        let iso = run_isolation(&run.resolved_spec);
        if is_host_class(iso) {
            let this = run
                .assigned_node_id
                .as_deref()
                .and_then(name_of)
                .or_else(|| run_host_node(&run.resolved_spec).and_then(name_of));
            return Ok(execution_note(iso, resolved.locked, &[], this.as_deref()));
        }
        let names: Vec<String> = match resolved.host_node_id.as_deref().and_then(name_of) {
            Some(n) => vec![n],
            None => nodes.iter().map(|n| n.name.clone()).collect(),
        };
        Ok(execution_note(iso, resolved.locked, &names, None))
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
            if url.is_empty() || !seen_urls.insert(repo_dedupe_key(url)) {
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
            && seen_urls.insert(repo_dedupe_key(primary_url))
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
                if url.is_empty() || !seen_urls.insert(repo_dedupe_key(url)) {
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

    /// Records a lifecycle event on `run_id` (best effort), as the legacy
    /// runner's `Runner::event` did for the same step.
    async fn record_lifecycle(&self, run_id: Uuid, payload: &serde_json::Value) {
        if let Err(err) = qs::add_run_event(&self.pool, run_id, "lifecycle", payload).await {
            tracing::warn!(run = %run_id, %err, "record turn lifecycle event");
        }
    }

    /// Packs a turn's built files for the node: attachments (context files
    /// with a type) and a workflow step's input images as CAS
    /// [`AttachmentDigest`]s, which the node hands the harness as image
    /// inputs when they are images; everything else as [`TurnFileSpec`]s,
    /// small text inline and the rest as CAS blobs. A file there is no blob
    /// store to deliver is left out.
    async fn deliver_turn_files(
        &self,
        context_files: Vec<ContextFile>,
        files: HashMap<String, Vec<u8>>,
        input_images: &[vesper_harness::core::ImageAttachment],
    ) -> Result<(Vec<AttachmentDigest>, Vec<TurnFileSpec>), AppError> {
        let mut digests = Vec::new();
        let mut out = Vec::new();
        let mut files: BTreeMap<String, Vec<u8>> = files.into_iter().collect();
        for f in context_files {
            if f.content_type.is_empty() {
                out.extend(self.turn_file(f.path, f.body).await?);
            } else {
                digests.extend(self.digest_for(&f.path, &f.body, &f.content_type).await?);
            }
        }
        for img in input_images {
            let (Some(path), Some(inline)) = (img.path.as_deref(), img.inline.as_ref()) else {
                continue;
            };
            files.remove(path);
            digests.extend(
                self.digest_for(path, &inline.data, &inline.media_type)
                    .await?,
            );
        }
        for (path, body) in files {
            out.extend(self.turn_file(path, body).await?);
        }
        Ok((digests, out))
    }

    /// One generated file: inline when it is small text, else a CAS blob.
    async fn turn_file(
        &self,
        path: String,
        body: Vec<u8>,
    ) -> Result<Option<TurnFileSpec>, AppError> {
        if body.len() <= MAX_INLINE_TURN_FILE_BYTES
            && let Ok(text) = std::str::from_utf8(&body)
            && !text.contains('\0')
        {
            return Ok(Some(TurnFileSpec {
                path,
                content: text.to_owned(),
                ..TurnFileSpec::default()
            }));
        }
        let Some((sha256, download_url)) = self.cas_blob(&body, "").await? else {
            tracing::warn!(path = %path, "no blob store to deliver a turn file");
            return Ok(None);
        };
        Ok(Some(TurnFileSpec {
            path,
            content: String::new(),
            sha256,
            size_bytes: body.len() as u64,
            download_url: Some(download_url),
        }))
    }

    /// An attachment-like file delivered from CAS at `path`.
    async fn digest_for(
        &self,
        path: &str,
        body: &[u8],
        content_type: &str,
    ) -> Result<Option<AttachmentDigest>, AppError> {
        let Some((sha256, download_url)) = self.cas_blob(body, content_type).await? else {
            tracing::warn!(path = %path, "no blob store to deliver an attachment");
            return Ok(None);
        };
        let filename = path.rsplit('/').next().unwrap_or(path).to_owned();
        Ok(Some(AttachmentDigest {
            attachment_id: String::new(),
            filename,
            disk_path: path.to_owned(),
            content_type: content_type.to_owned(),
            size_bytes: body.len() as u64,
            sha256,
            download_url: Some(download_url),
        }))
    }

    /// Makes `body` fetchable from `/api/v1/runner-nodes/blobs/{sha256}`:
    /// bytes already in CAS (a stored attachment) are not written again,
    /// others are stored once under `turn-files/<sha256>`. `None` without a
    /// blob store.
    async fn cas_blob(
        &self,
        body: &[u8],
        content_type: &str,
    ) -> Result<Option<(String, String)>, AppError> {
        use sha2::{Digest as _, Sha256};
        let Some(blobs) = &self.blobs else {
            return Ok(None);
        };
        let sha = hex::encode(Sha256::digest(body));
        match blobs.head_cas(&sha).await {
            Ok(_) => {}
            Err(blob::BlobError::NotFound) => {
                let ct = if content_type.trim().is_empty() {
                    "application/octet-stream"
                } else {
                    content_type
                };
                blobs
                    .put_returning_sha256(
                        &self.artifact_bucket,
                        &format!("turn-files/{sha}"),
                        body,
                        body.len() as u64,
                        ct,
                    )
                    .await
                    .map_err(AppError::internal)?;
            }
            Err(err) => return Err(AppError::internal(err)),
        }
        let base_url = self.public_url.trim().trim_end_matches('/');
        let url = format!("{base_url}/api/v1/runner-nodes/blobs/{sha}");
        Ok(Some((sha, url)))
    }

    /// Where a node downloads a stored attachment from: its SHA-256, size,
    /// content type and URL. The URL is `None` when the object is gone.
    async fn attachment_source(
        &self,
        blob_key: &str,
        content_type: &str,
        fallback_size: u64,
    ) -> Result<(String, u64, String, Option<String>), AppError> {
        let base_url = self.public_url.trim().trim_end_matches('/');
        if let Some(blobs) = &self.blobs {
            return match blobs
                .ensure_cas_for_object(&self.artifact_bucket, blob_key)
                .await
            {
                Ok(cas) => {
                    let ct = if content_type.trim().is_empty() {
                        cas.content_type
                    } else {
                        content_type.to_owned()
                    };
                    let dl = format!("{base_url}/api/v1/runner-nodes/blobs/{}", cas.sha256);
                    Ok((cas.sha256, cas.size, ct, Some(dl)))
                }
                Err(blob::BlobError::NotFound) => {
                    Ok((String::new(), fallback_size, content_type.to_owned(), None))
                }
                Err(err) => Err(AppError::internal(err)),
            };
        }
        let maybe_sha = blob::Store::normalize_sha256_hex(blob_key).unwrap_or_default();
        // Without a store the server can't serve a non-digest key (the
        // `/resolve` route only serves run transcripts), so there is no URL.
        if maybe_sha.is_empty() {
            return Ok((String::new(), fallback_size, content_type.to_owned(), None));
        }
        let dl = format!("{base_url}/api/v1/runner-nodes/blobs/{maybe_sha}");
        Ok((maybe_sha, fallback_size, content_type.to_owned(), Some(dl)))
    }

    /// What an image_followup turn reports (the node-path counterpart of
    /// `Runner::image_followup`): each job of the turn that asked for images,
    /// with its image delivered like an attachment under
    /// `.vesper-run/attachments/generated/turn-<seq>/`, or why it failed.
    /// Nothing for a turn no image job reports to.
    async fn resolve_image_followup(
        &self,
        turn_id: Uuid,
    ) -> Result<(Vec<AttachmentDigest>, String), AppError> {
        let jobs = qij::chat_image_jobs_for_followup(&self.pool, Some(turn_id))
            .await
            .map_err(db)?;
        if jobs.is_empty() {
            return Ok((Vec::new(), String::new()));
        }
        let mut digests = Vec::new();
        let mut b = String::new();
        for (i, j) in jobs.iter().enumerate() {
            let n = i + 1;
            let (Some(path), Some(key), Some(id)) = (
                image_followup_path(n, j),
                j.attachment_blob_key.as_deref(),
                j.attachment_id,
            ) else {
                push_image_followup_entry(&mut b, n, j, None);
                continue;
            };
            let ct = j.attachment_content_type.clone().unwrap_or_default();
            let fallback = j
                .attachment_size_bytes
                .and_then(|s| u64::try_from(s).ok())
                .unwrap_or(0);
            let (sha256, size_bytes, content_type, download_url) =
                self.attachment_source(key, &ct, fallback).await?;
            if download_url.is_none() {
                push_image_followup_entry(&mut b, n, j, None);
                continue;
            }
            push_image_followup_entry(&mut b, n, j, Some(&path));
            digests.push(AttachmentDigest {
                attachment_id: id.to_string(),
                filename: j.attachment_filename.clone().unwrap_or_default(),
                disk_path: path,
                content_type,
                size_bytes,
                sha256,
                download_url,
            });
        }
        b.push_str(IMAGE_FOLLOWUP_STEPS);
        Ok((digests, b))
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
}

#[cfg(test)]
#[path = "."]
mod legacy_tests_shim {
    use super::*;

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
        pub policy_mode: RunnerPolicyMode,
        pub timeout_secs: Option<u64>,
    }

    impl From<CompileTurnInput> for super::CompileTurnInput {
        fn from(v: CompileTurnInput) -> Self {
            Self {
                run_id: v.run_id,
                turn_id: v.turn_id,
                workspace_id: v.workspace_id,
                agent_id: v.agent_id,
                chat_id: v.chat_id,
                dispatched_by_user_id: v.dispatched_by_user_id,
                seq: v.seq,
                prompt: v.prompt,
                trigger: String::new(),
                turn_started_at: None,
                harness: v.harness,
                model: v.model,
                effort: v.effort,
                system_append: v.system_append,
                resume_session_id: v.resume_session_id,
                checkpoint_branch: v.checkpoint_branch,
                hydrate_from_checkpoint_override: None,
                scopes: v.scopes,
                policy_mode: v.policy_mode,
                timeout_secs: v.timeout_secs,
            }
        }
    }

    #[path = "turn_compiler_tests.rs"]
    mod tests;
}

#[cfg(test)]
mod locality_and_hydration_tests {
    use super::*;
    use crate::localmodel::UpsertProviderInput;

    #[tokio::test]
    async fn turn_compiler_enforces_local_only_locality_and_hydration_override() {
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
                name: "PrivacyAgent".into(),
                handle: "privacy-agent".into(),
                color_index: 0,
                role: "Engineer".into(),
                specialty: "Privacy".into(),
                model: "claude-sonnet-4-6".into(),
                status: "idle".into(),
                kind: None,
            },
        )
        .await
        .unwrap();

        let chat = qc::create_chat_session(
            &db.pool,
            &qc::CreateChatSessionParams {
                workspace_id: user.workspace_id,
                created_by: user.id,
                agent_id: agent.id,
                title: "Privacy Locked Chat".into(),
                harness: "claude-code".into(),
                model: "claude-sonnet-4-6".into(),
                effort: "medium".into(),
                auto_model: false,
                persona_id: None,
                space_id: None,
                temporary: false,
                hidden: false,
            },
        )
        .await
        .unwrap()
        .unwrap();

        let lm = LocalModels::new(db.pool.clone());
        lm.set_session_local_only(user.workspace_id, chat.id, true)
            .await
            .unwrap();

        let cloud_run = qs::create_run(
            &db.pool,
            &qs::CreateRunParams {
                workspace_id: user.workspace_id,
                agent_id: agent.id,
                mode: "managed".into(),
                state: "running".into(),
                resolved_spec: serde_json::json!({
                    "harness": "claude-code",
                    "model": "claude-sonnet-4-6",
                }),
                definition_version_id: None,
                harness: "claude-code".into(),
                model: "claude-sonnet-4-6".into(),
                purpose: "chat".into(),
            },
        )
        .await
        .unwrap()
        .unwrap();

        let compiler = TurnCompiler::new(db.pool.clone(), None, "http://127.0.0.1:8080");

        // 1. Non-local cloud harness must be rejected fail-closed under `local_only`.
        let cloud_err = compiler
            .compile(CompileTurnInput {
                run_id: cloud_run.id,
                turn_id: Uuid::now_v7(),
                workspace_id: user.workspace_id,
                agent_id: Some(agent.id),
                chat_id: Some(chat.id),
                harness: "claude-code".into(),
                prompt: "Sensitive prompt".into(),
                ..CompileTurnInput::default()
            })
            .await
            .expect_err("cloud harness must be rejected for local_only chat");
        assert!(matches!(cloud_err, AppError::Conflict { .. }));

        // 2. `local` harness backed by a remote cloud `openai_compat` URL must also be rejected!
        let remote_prov_id = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO local_model_providers (
                id, workspace_id, name, kind, base_url, api_key_enc,
                default_model, fast_model, deep_model,
                enabled, auto_fallback, background_tasks_local
            ) VALUES ($1, $2, 'Remote Cloud OpenAI', 'openai_compat', 'https://api.openai.com/v1', NULL, 'gpt-4.1-mini', '', '', true, false, false)",
        )
        .bind(remote_prov_id)
        .bind(user.workspace_id)
        .execute(&db.pool)
        .await
        .unwrap();

        let local_run = qs::create_run(
            &db.pool,
            &qs::CreateRunParams {
                workspace_id: user.workspace_id,
                agent_id: agent.id,
                mode: "managed".into(),
                state: "running".into(),
                resolved_spec: serde_json::json!({
                    "harness": "local",
                    "model": "gpt-4.1-mini",
                }),
                definition_version_id: None,
                harness: "local".into(),
                model: "gpt-4.1-mini".into(),
                purpose: "chat".into(),
            },
        )
        .await
        .unwrap()
        .unwrap();

        let remote_local_err = compiler
            .compile(CompileTurnInput {
                run_id: local_run.id,
                turn_id: Uuid::now_v7(),
                workspace_id: user.workspace_id,
                agent_id: Some(agent.id),
                chat_id: Some(chat.id),
                harness: "local".into(),
                model: Some("gpt-4.1-mini".into()),
                prompt: "Sensitive local prompt".into(),
                ..CompileTurnInput::default()
            })
            .await
            .expect_err("remote openai_compat URL must be rejected for local_only chat");
        assert!(matches!(remote_local_err, AppError::Conflict { .. }));

        // 3. Switching to a loopback `127.0.0.1` Ollama provider succeeds, and
        // `hydrate_from_checkpoint_override` controls `hydrate_from_checkpoint`.
        // (A compiled turn reads its chat through the run, as production's do.)
        sqlx::query("UPDATE chat_sessions SET current_run_id = $1 WHERE id = $2")
            .bind(local_run.id)
            .bind(chat.id)
            .execute(&db.pool)
            .await
            .unwrap();
        lm.delete_provider(user.workspace_id, remote_prov_id)
            .await
            .unwrap();
        lm.upsert_provider(
            user.workspace_id,
            UpsertProviderInput {
                name: "Local Ollama".into(),
                kind: "ollama".into(),
                base_url: "http://127.0.0.1:11434/v1".into(),
                default_model: "qwen2.5-coder:7b".into(),
                enabled: Some(true),
                ..UpsertProviderInput::default()
            },
        )
        .await
        .unwrap();

        let warm_spec = compiler
            .compile(CompileTurnInput {
                run_id: local_run.id,
                turn_id: Uuid::now_v7(),
                workspace_id: user.workspace_id,
                agent_id: Some(agent.id),
                chat_id: Some(chat.id),
                harness: "local".into(),
                model: Some("qwen2.5-coder:7b".into()),
                checkpoint_branch: Some("vesper/cp/warm".into()),
                hydrate_from_checkpoint_override: Some(false),
                prompt: "Warm local turn".into(),
                ..CompileTurnInput::default()
            })
            .await
            .expect("loopback edge local model must be allowed under local_only");
        assert!(!warm_spec.hydrate_from_checkpoint);
        assert_eq!(
            warm_spec.checkpoint_branch.as_deref(),
            Some("vesper/cp/warm")
        );

        let cold_spec = compiler
            .compile(CompileTurnInput {
                run_id: local_run.id,
                turn_id: Uuid::now_v7(),
                workspace_id: user.workspace_id,
                agent_id: Some(agent.id),
                chat_id: Some(chat.id),
                harness: "local".into(),
                model: Some("qwen2.5-coder:7b".into()),
                checkpoint_branch: Some("vesper/cp/cold".into()),
                hydrate_from_checkpoint_override: Some(true),
                prompt: "Cold failover local turn".into(),
                ..CompileTurnInput::default()
            })
            .await
            .expect("cold failover compile");
        assert!(cold_spec.hydrate_from_checkpoint);

        // 4. Mesh-only model (no row in `local_model_providers`) fails closed under `local_only`
        // unless `allow_mesh_on_private_tailnet` is enabled AND the node is on a private tailnet.
        for p in lm.list_providers(user.workspace_id).await.unwrap() {
            lm.delete_provider(user.workspace_id, p.id).await.unwrap();
        }
        sqlx::query(
            "INSERT INTO runner_nodes (id, workspace_id, name, hostname, os, arch, backends, \
             capabilities, slot_limit, active_slots, power_state, ac_only, state, \
             tailscale_addrs, token_hash, last_heartbeat_at) \
             VALUES ('node-tailnet-gpu', $1, 'Tailnet GPU', 'gpu.tailnet.ts.net', 'linux', 'x86_64', \
                     ARRAY['local'], ARRAY['inference:ollama:deepseek-r1:32b'], 4, 0, 'ac', false, \
                     'active', ARRAY['100.64.10.9'], $2, now())",
        )
        .bind(user.workspace_id)
        .bind(&b"hash-tailnet-gpu"[..])
        .execute(&db.pool)
        .await
        .unwrap();

        let mesh_denied = compiler
            .compile(CompileTurnInput {
                run_id: local_run.id,
                turn_id: Uuid::now_v7(),
                workspace_id: user.workspace_id,
                agent_id: Some(agent.id),
                chat_id: Some(chat.id),
                harness: "local".into(),
                model: Some("deepseek-r1:32b".into()),
                prompt: "Mesh local prompt without tailnet opt-in".into(),
                ..CompileTurnInput::default()
            })
            .await
            .expect_err("mesh-only local model must fail closed when tailnet mesh opt-in is off");
        assert!(matches!(mesh_denied, AppError::Conflict { .. }));

        let mesh_opt_in_run = qs::create_run(
            &db.pool,
            &qs::CreateRunParams {
                workspace_id: user.workspace_id,
                agent_id: agent.id,
                mode: "managed".into(),
                state: "running".into(),
                resolved_spec: serde_json::json!({
                    "harness": "local",
                    "model": "deepseek-r1:32b",
                    "harness_options": {
                        "allow_mesh_on_private_tailnet": "true"
                    }
                }),
                definition_version_id: None,
                harness: "local".into(),
                model: "deepseek-r1:32b".into(),
                purpose: "chat".into(),
            },
        )
        .await
        .unwrap()
        .unwrap();
        sqlx::query("UPDATE chat_sessions SET current_run_id = $1 WHERE id = $2")
            .bind(mesh_opt_in_run.id)
            .bind(chat.id)
            .execute(&db.pool)
            .await
            .unwrap();

        compiler
            .compile(CompileTurnInput {
                run_id: mesh_opt_in_run.id,
                turn_id: Uuid::now_v7(),
                workspace_id: user.workspace_id,
                agent_id: Some(agent.id),
                chat_id: Some(chat.id),
                harness: "local".into(),
                model: Some("deepseek-r1:32b".into()),
                prompt: "Mesh local prompt with private tailnet opt-in".into(),
                ..CompileTurnInput::default()
            })
            .await
            .expect("private tailnet mesh model must succeed when allow_mesh_on_private_tailnet is enabled");

        db.close().await;
    }
}

#[cfg(test)]
mod execution_tests {
    use serde_json::json;

    use super::{execution_note, turn_execution};
    use crate::execution::HOST_APPROVAL_HOOK_SECS;

    #[test]
    fn turns_carry_their_runs_isolation_and_approval_wait() {
        let host = json!({"harness_options": {
            "isolation": "host", "host_node_id": "mbp", "host_approval_mode": "prompt"
        }});
        assert_eq!(
            turn_execution(&host),
            ("host".to_owned(), HOST_APPROVAL_HOOK_SECS)
        );
        assert_eq!(turn_execution(&json!({})), ("microvm".to_owned(), 0));
        assert_eq!(
            turn_execution(
                &json!({"harness_options": {"isolation": "host", "host_approval_mode": "yolo"}})
            ),
            ("host".to_owned(), HOST_APPROVAL_HOOK_SECS),
            "YOLO still waits: sudo asks there"
        );
        // A contained turn keeps its own value (the node picks the sandbox
        // from it) and waits like host.
        assert_eq!(
            turn_execution(&json!({"harness_options": {"isolation": "contained"}})),
            ("contained".to_owned(), HOST_APPROVAL_HOOK_SECS)
        );
    }

    #[test]
    fn where_you_run_note() {
        let names = vec!["Studio".to_owned()];
        let vm = execution_note("microvm", false, &names, None);
        assert!(vm.starts_with("\n\n## Where you run\n\n"));
        assert!(vm.contains("isolated microVM"));
        assert!(vm.contains("(Studio)"));
        assert!(vm.contains("`propose_execution_backend` with backend `host`"));
        assert_eq!(
            execution_note("microvm", true, &names, None),
            "\n\n## Where you run\n\nThis chat's Space never allows host access; don't propose switching.\n"
        );
        assert_eq!(execution_note("microvm", false, &[], None), "");
        let host = execution_note("host", false, &[], Some("Studio"));
        assert!(host.contains("runs directly on Studio, the person's own machine"));
        assert!(host.contains("backend `microvm` (it applies without approval)"));
        assert!(host.contains("machine's own package manager"));
        assert!(host.contains("`pnpm add -g`") && host.contains("`go install`"));
        assert!(host.contains("Vesper never runs them or types passwords"));
        assert!(!host.contains("Nix aren't set up"));
        assert!(host.contains("backend `contained`"));
        assert!(vm.contains("backend `contained`"));

        let contained = execution_note("contained", false, &[], Some("Studio"));
        assert!(contained.contains("runs on Studio, the person's own machine"));
        assert!(contained.contains("inside a sandbox"));
        assert!(contained.contains("HTTP 403"));
        assert!(contained.contains("no Docker, Keychain or local sockets"));
        assert!(contained.contains("backend `host`"));
        assert!(contained.contains("backend `microvm` (it applies without approval)"));
        assert!(!contained.contains("runs directly on"));
    }
}

#[cfg(test)]
#[path = "turn_compiler_inputs_tests.rs"]
mod inputs_tests;
