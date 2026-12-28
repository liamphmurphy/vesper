//! Plane 1 `TurnCompiler` & Just-in-Time `SecretBroker`: compiles self-contained
//! [`vesper_node_proto::PreparedTurnSpec`] payloads so compute nodes
//! execute turns without `PgPool` or `SECRETS_KEY`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use chrono::Utc;
use futures_util::future::BoxFuture;
use sqlx::PgPool;
use tokio::io::AsyncReadExt;
use uuid::Uuid;
use vesper_core::blob;
use vesper_core::error::AppError;
use vesper_core::secrets::SecretBox;
use vesper_harness::agentdef::{
    HarnessKind, Mode, OPTION_IMAGE_GENERATION, OPTION_PLAN_MODE, OPTION_SUBAGENT_TIER_ROUTING,
    OPTION_VESPER_WEB_SEARCH, OPTION_WEB_SEARCH, Resolved, Skill,
};
pub mod composition;
use vesper_harness::instructions::{AGENTS_SECTION_PATH, instruction_files, persona_agents_md};
use vesper_harness::skills::{SKILLS_EXCLUDE_FILE, merge_skills, skill_files_for};
use vesper_node_proto::RunnerPolicyMode;
use vesper_node_proto::{
    AttachmentDigest, ISOLATION_CONTAINED, ISOLATION_HOST, ISOLATION_MICROVM, McpServerSpec,
    PreparedCredentialBundle, PreparedTurnSpec, RepoCheckoutSpec, RulesFileSpec,
};

use super::autorag::{AutoRagTurn, TurnRecall, auto_rag_for_turn};
use super::chat_image_worker::BlobStoreAdapter;
use super::chat_images::{IMAGE_FOLLOWUP_STEPS, image_followup_path, push_image_followup_entry};
use super::chat_references::{
    codex_chat_reference_prompt, engine_reference_hint, load_chat_references_from,
    read_attachment_from, reference_ext,
};
use super::execution::db;
use super::prepare::{
    ChatContextSources, MAX_CHAT_ATTACHMENT_TURN_BYTES, chat_commit_author, chat_instructions,
    chat_space_files, message_context, populate_harness_credentials_into, write_zip_attachment,
};
use super::runner_lifecycle::{AttachmentStore, PURPOSE_WORKFLOW, short_id};
use super::vm_deps::load_chat_vm_deps;
use super::workflow_images::{WORKFLOW_IMAGE_DIR, WorkflowGemini};
use crate::agents::tokens::{TOKEN_KIND_RUN, issue_token};
pub use crate::chatmodels::SecretReader;
use crate::execution::{HOST_APPROVAL_HOOK_SECS, is_host_class, run_host_node, run_isolation};
use crate::localmodel::locality::{
    LocalModelLocality, discover_mesh_local_models, is_private_tailnet_url,
    validate_local_only_privacy_target, validate_local_only_provider,
};
use crate::localmodel::{Provider as LocalProvider, Service as LocalModels};
use crate::repositories::canonical;
use crate::runs::attachments::{
    CHAT_ATTACHMENT_ZIP_TYPE, MAX_CHAT_ATTACHMENT_BYTES, chat_attachment_disk_name,
    chat_attachment_name,
};
use crate::runs::chat_images::TRIGGER_IMAGE_FOLLOWUP;
use crate::runs::chat_personas::chat_speaker_id;
use crate::runs::chatrefs::ChatRefs;
use crate::runs::execution::resolve_execution_settings;
use crate::runs::goals::{TRIGGER_GOAL_VERIFIER, TRIGGER_GOAL_WORKER};
use crate::runs::pr_gates::TRIGGER_PR_GATE_REMEDIATION;
use crate::runs::workflow_images::workflow_step_input_images;
use crate::runs::{PURPOSE_CHAT, PURPOSE_SPACE_COORDINATOR, is_chat_purpose};
use crate::store::chat_spaces::list_chat_space_repositories;
use crate::store::execution as qe;
use crate::store::models::{ChatSession, Run, RunTurn};
use crate::store::workflows as qw;
use crate::store::{
    chat as qc, chat_image_jobs as qij, repositories as qrepo, runner as qr, runs as qs,
};
use crate::vmdeps;

// Archive members and reference photos are files the model can open on demand.
const FILE_ONLY_TYPE: &str = "application/octet-stream";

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

/// Restores the line breaks of a private key stored on one line with spaces
/// in their place. `ssh` refuses such a key ("invalid format"); a Mac falls
/// back to its agent, but a node without one can't fetch over SSH at all.
/// Base64 has no whitespace, so splitting the body on it loses nothing. A key
/// with any non-base64 body token (PEM `Proc-Type:` headers) is left alone.
fn repair_ssh_key_line_breaks(raw: String) -> String {
    const MARK: &str = "-----";
    let one_line = raw.trim();
    if one_line.contains('\n') {
        return raw;
    }
    let Some((label, after_header)) = one_line
        .strip_prefix("-----BEGIN ")
        .and_then(|rest| rest.split_once(MARK))
    else {
        return raw;
    };
    if !label.ends_with("PRIVATE KEY") {
        return raw;
    }
    let footer = format!("-----END {label}-----");
    let Some(body) = after_header.strip_suffix(footer.as_str()) else {
        return raw;
    };
    let is_base64 = |t: &str| {
        t.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
    };
    let lines: Vec<&str> = body.split_whitespace().collect();
    if lines.is_empty() || !lines.iter().all(|t| is_base64(t)) {
        return raw;
    }
    format!("-----BEGIN {label}-----\n{}\n{footer}\n", lines.join("\n"))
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
                bundle.ssh_private_key = Some(repair_ssh_key_line_breaks(key));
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
    pub hydrate_from_checkpoint_override: Option<bool>,
    /// A native CLI session ID belongs to the previous node.
    pub node_changed: bool,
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
            harness: String::new(),
            model: None,
            effort: None,
            system_append: None,
            resume_session_id: None,
            checkpoint_branch: None,
            hydrate_from_checkpoint_override: None,
            node_changed: false,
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
            harness: run.harness.clone(),
            model,
            effort,
            system_append: None,
            resume_session_id: run.harness_session_id.clone(),
            checkpoint_branch: run.checkpoint_branch.clone(),
            hydrate_from_checkpoint_override: None,
            node_changed: false,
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

/// Adds `skills` as SKILL.md files where `backend`'s harness loads them, and
/// lists them in the turn's exclude file so they never show as untracked
/// changes in a chat's repository.
pub fn add_skill_files(rules_files: &mut Vec<RulesFileSpec>, skills: &[Skill], backend: &str) {
    if skills.is_empty() {
        return;
    }
    let harness = normalize_backend(backend);
    for (path, body) in skill_files_for(skills, &harness) {
        let content = String::from_utf8_lossy(&body).into_owned();
        if path == SKILLS_EXCLUDE_FILE {
            match rules_files
                .iter_mut()
                .find(|r| r.path == SKILLS_EXCLUDE_FILE)
            {
                Some(existing) => {
                    let mut lines: Vec<&str> = existing
                        .content
                        .lines()
                        .chain(content.lines())
                        .filter(|l| !l.trim().is_empty())
                        .collect();
                    lines.sort_unstable();
                    lines.dedup();
                    existing.content = format!("{}\n", lines.join("\n"));
                }
                None => rules_files.push(RulesFileSpec {
                    path,
                    content,
                    executable: false,
                }),
            }
            continue;
        }
        rules_files.retain(|r| r.path != path);
        rules_files.push(RulesFileSpec {
            path,
            content,
            executable: false,
        });
    }
}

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
    let loads_workspace_rules = vesper_harness::registry::for_name(&backend)
        .is_ok_and(|h| h.capabilities().loads_workspace_rules);
    let system_append = params.system_append.or_else(|| {
        if loads_workspace_rules {
            return None;
        }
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
        instant_chat: false,
        warm_prompt: None,
        turn_id: params.turn_id.to_string(),
        run_id: params.run_id.to_string(),
        workspace_id: params.workspace_id.to_string(),
        chat_id: params.chat_id.map(|c| c.to_string()),
        seq: params.seq.max(1),
        backend,
        model: params.model.filter(|m| !m.trim().is_empty()),
        effort: params.effort.filter(|e| !e.trim().is_empty()),
        // `compile` sets these from the run's resolved spec.
        harness_options: BTreeMap::new(),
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
        // `compile` sets it for an aside whose parent's run is live.
        parent_workspace_run_id: None,
        // `compile` sets this when the chat's Space declares resource overrides.
        resource_limits: None,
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

/// Harness options the node must hear from the run's resolved spec: the
/// chat's web search grant and inline image generation. Without them a
/// node launches Claude Code with WebSearch and WebFetch disallowed and
/// Codex with search and image generation off, while the instructions
/// (built here from the full spec) still promise those tools.
///
/// Plan mode crosses too: the segment keeps its writable sandbox, so only the
/// node can narrow the launch (`vesper_node::turn_common::harness_options`).
pub const FORWARDED_HARNESS_OPTIONS: &[&str] = &[
    OPTION_WEB_SEARCH,
    OPTION_VESPER_WEB_SEARCH,
    OPTION_IMAGE_GENERATION,
    OPTION_PLAN_MODE,
];

/// The [`FORWARDED_HARNESS_OPTIONS`] a run's resolved spec sets.
pub fn prepared_harness_options(resolved: &Resolved) -> BTreeMap<String, String> {
    FORWARDED_HARNESS_OPTIONS
        .iter()
        .filter_map(|&key| {
            let value = resolved.option(key);
            (!value.is_empty()).then(|| (key.to_owned(), value.to_owned()))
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

/// Compact one-line summary of workspace runner nodes appended to
/// `## Where you run` only when any isolation class has ≥2 enrolled non-pinned
/// nodes.
#[must_use]
pub fn runner_summary_line(
    nodes: &[vesper_db::models::RunnerNode],
    now: chrono::DateTime<chrono::Utc>,
    pinned_node_ids: &[String],
) -> Option<String> {
    use vesper_runner_base::store::node_scheduler::{RunnerChoice, has_multi_runner_choice};

    if !has_multi_runner_choice(nodes, pinned_node_ids) {
        return None;
    }
    let is_pinned = |id: &str| pinned_node_ids.iter().any(|p| p.trim() == id.trim());
    let mut items: Vec<RunnerChoice> = nodes
        .iter()
        .filter(|n| n.revoked_at.is_none() && !is_pinned(&n.id))
        .map(|n| RunnerChoice::from_node(n, now))
        .collect();
    items.sort_by(|a, b| {
        b.online
            .cmp(&a.online)
            .then_with(|| b.connected.cmp(&a.connected))
            .then_with(|| a.id.cmp(&b.id))
    });
    let summary: Vec<String> = items
        .iter()
        .map(|r| {
            let status = r.status_label();
            let kind = if r.sandbox_kind.is_empty() || r.sandbox_kind == "unknown" {
                r.isolation.as_str()
            } else {
                r.sandbox_kind.as_str()
            };
            format!(
                "{} ({}, {}, {}, {}, {status}, {}/{} free)",
                r.name,
                r.isolation,
                kind,
                r.os,
                r.labels.join(", "),
                r.free_slots,
                r.slot_limit
            )
        })
        .collect();
    Some(format!(
        "Available runners (call `list_runners` for full specs): {}.",
        summary.join(", ")
    ))
}

/// Tells a chat turn that the previous turn's work couldn't be saved
/// (`runs.checkpoint_error`, cleared by the next saved checkpoint), so the
/// agent says what is missing instead of carrying on as if its commits and
/// edits were still there. `None` when the last checkpoint was saved.
pub fn unsaved_work_note(checkpoint_error: Option<&str>) -> Option<String> {
    let err = checkpoint_error.map(str::trim).filter(|e| !e.is_empty())?;
    let err: String = err.chars().take(400).collect();
    Some(format!(
        "\n\n## Unsaved work\nThe last turn's work in this chat couldn't be saved ({err}). \
         If this checkout is missing commits or edits from earlier turns, tell the person \
         what was lost before going on; don't redo it silently.\n"
    ))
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
            "This turn runs in an isolated microVM. The person can let this chat run on their own machine ({name}), which reaches their files, apps and Keychain. If the task truly needs that, call `propose_execution_backend` with backend `host` and a one-sentence reason, then end your turn; if it only needs that machine's toolchains (Xcode, a local SDK), propose backend `contained`, the same machine in a sandbox. Never claim you switched: the person approves it on a card."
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
    instant: Option<Arc<SessionTokens>>,
    pool: PgPool,
    broker: JitSecretBroker,
    public_url: String,
    blobs: Option<Arc<blob::Store>>,
    artifact_bucket: String,
    chat_refs: ChatRefs,
    /// The person's memory index, personas' memory, learned skills and the PR
    /// gate prompt, which live in crates this one doesn't depend on. Without
    /// them a chat's instructions leave those parts out.
    chat_sources: Option<Arc<dyn ChatContextSources>>,
    /// Auto-RAG for chat turns; off without one.
    recall: Option<Arc<dyn TurnRecall>>,
    /// Draws Gemini-engine workflow image steps, which never go to a node.
    workflow_gemini: Option<Arc<WorkflowGemini>>,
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

// The CLI reads its MCP bearer at startup. Only reuse an existing run
// grant on the same assignment, after checking it is still valid. Never
// extend its expiry, persist plaintext or transfer a grant between nodes.
type SessionTokens = std::sync::Mutex<HashMap<Uuid, SessionToken>>;
struct SessionToken {
    scope: [u8; 32],
    last_used: tokio::time::Instant,
    token: zeroize::Zeroizing<String>,
    expires: tokio::time::Instant,
}

impl TurnCompiler {
    #[must_use]
    pub fn with_instant_chat(mut self, enabled: bool) -> Self {
        self.instant = enabled.then(Arc::default);
        self
    }

    #[must_use]
    pub fn new(
        pool: PgPool,
        secrets: Option<Arc<dyn SecretReader>>,
        public_url: impl Into<String>,
    ) -> Self {
        Self {
            pool,
            instant: None,
            broker: JitSecretBroker::new(secrets),
            public_url: public_url.into(),
            blobs: None,
            artifact_bucket: "artifacts".to_owned(),
            chat_refs: ChatRefs::default(),
            chat_sources: None,
            recall: None,
            workflow_gemini: None,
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

    /// Enables the same canvas references accepted at message submission.
    #[must_use]
    pub fn with_chat_refs(mut self, refs: ChatRefs) -> Self {
        self.chat_refs = refs;
        self
    }

    /// Gives chat turns the person's memory index, personas' memory, learned
    /// skills and PR gate prompt.
    #[must_use]
    pub fn with_chat_sources(mut self, sources: Arc<dyn ChatContextSources>) -> Self {
        self.chat_sources = Some(sources);
        self
    }

    /// Lets the control plane draw Gemini-engine workflow image steps itself.
    #[must_use]
    pub fn with_workflow_gemini(mut self, gemini: Arc<WorkflowGemini>) -> Self {
        self.workflow_gemini = Some(gemini);
        self
    }

    /// The control-plane runner of Gemini workflow image steps, if configured.
    #[must_use]
    pub fn workflow_gemini(&self) -> Option<&Arc<WorkflowGemini>> {
        self.workflow_gemini.as_ref()
    }

    /// Turns on Auto-RAG for chat turns.
    #[must_use]
    pub fn with_recall(mut self, recall: Arc<dyn TurnRecall>) -> Self {
        self.recall = Some(recall);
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
    /// - Enforces fail-closed `local_only` locality locks before minting tokens or revealing secrets
    /// - Mints or revalidates a scoped `vsp_…` run token (`TOKEN_KIND_RUN`)
    /// - Resolves attached repositories into `Vec<RepoCheckoutSpec>`
    /// - Resolves turn attachments into `Vec<AttachmentDigest>` (with SHA-256 CAS digests)
    /// - Generates `.agents/rules/vesper-01.md` rules and checkpoint hydration flags
    /// - Brokers turn-scoped credentials via [`JitSecretBroker`] without `SECRETS_KEY`.
    pub async fn compile(
        &self,
        input: impl Into<CompileTurnInput>,
    ) -> Result<PreparedTurnSpec, TurnCompileError> {
        let input = input.into();
        let turn = qr::get_turn(&self.pool, input.turn_id).await.map_err(db)?;
        self.compile_with_versions(input, turn.as_ref().map(|t| t.trigger.as_str()))
            .await
            .map(|(spec, _)| spec)
    }

    /// Same authority and workspace as dispatch, without a submitted turn,
    /// retrieval, attachments, or a prompt.
    pub async fn prepare_chat(
        &self,
        input: CompileTurnInput,
    ) -> Result<PreparedTurnSpec, TurnCompileError> {
        // An already warm run should keep its live process and grant.
        if self.instant.as_ref().is_none_or(|cache| {
            cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&input.run_id)
                .is_some_and(|e| e.last_used.elapsed().as_secs() < 120)
        }) {
            return Err(AppError::conflict("chat is already warm"));
        }
        let (mut spec, _) = self
            .compile_with_versions(input, Some("prepare_chat"))
            .await?;
        spec.prompt.clear();
        spec.warm_prompt = None;
        Ok(spec)
    }

    /// Keep delivered page versions on the control plane until assignment succeeds.
    pub async fn compile_for_dispatch(
        &self,
        mut input: CompileTurnInput,
        run: &Run,
        turn: &RunTurn,
    ) -> Result<(PreparedTurnSpec, Vec<Uuid>), TurnCompileError> {
        let is_goal_turn = matches!(
            turn.trigger.as_str(),
            TRIGGER_GOAL_WORKER | TRIGGER_GOAL_VERIFIER
        );
        if is_goal_turn {
            // Goal mode runs every worker iteration and verifier pass in a fresh context.
            input.resume_session_id = None;
            if turn.trigger == TRIGGER_GOAL_VERIFIER
                && let Some(chat) = match input.chat_id {
                    Some(cid) => qc::get_chat_session(&self.pool, cid, input.workspace_id)
                        .await
                        .map_err(db)?,
                    None => qs::chat_session_of_run(&self.pool, input.run_id)
                        .await
                        .map_err(db)?,
                }
                && let Some(goal) =
                    crate::store::goals::get_active_goal_run_for_chat(&self.pool, chat.id)
                        .await
                        .map_err(db)?
            {
                if !goal.verifier_harness.trim().is_empty() {
                    input.harness = goal.verifier_harness.clone();
                }
                // A blank verifier model means the verifier harness's default.
                // Say so with an explicit empty model: `None` would let
                // `compile_with_versions` fall back to the worker run's model,
                // which may belong to another harness. `assemble_turn_spec`
                // turns the blank back into no model.
                input.model = Some(goal.verifier_model.trim().to_string());
                if !goal.verifier_effort.trim().is_empty() {
                    input.effort = Some(goal.verifier_effort.clone());
                }
            }
        }
        let (mut spec, versions) = self
            .compile_with_versions(input, Some(&turn.trigger))
            .await?;
        if is_goal_turn {
            spec.resume_session_id = None;
        }
        if run.rollover_requested {
            use super::rollover::plan_step_prompt;
            qr::consume_plan_rollover(
                &self.pool,
                turn,
                &plan_step_prompt(&turn.input_message),
                run.context_tokens,
            )
            .await
            .map_err(db)?;
            spec.resume_session_id = None;
            spec.prompt = plan_step_prompt(&spec.prompt);
        }
        Ok((spec, versions))
    }

    async fn compile_with_versions(
        &self,
        mut input: CompileTurnInput,
        trigger: Option<&str>,
    ) -> Result<(PreparedTurnSpec, Vec<Uuid>), TurnCompileError> {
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

        let mut chat_session = match input.chat_id {
            Some(cid) => qc::get_chat_session(&self.pool, cid, input.workspace_id)
                .await
                .map_err(db)?,
            None => qs::chat_session_of_run(&self.pool, input.run_id)
                .await
                .map_err(db)?,
        };
        let mut plan_only = false;
        if matches!(trigger, Some(TRIGGER_GOAL_WORKER | TRIGGER_GOAL_VERIFIER))
            && let Some(chat) = chat_session.as_mut()
            && let Some(wisp) =
                crate::store::goal_wakes::wisp_turn(&self.pool, chat.id, input.turn_id)
                    .await
                    .map_err(db)?
        {
            plan_only = wisp.plan_only;
            if trigger == Some(TRIGGER_GOAL_WORKER) {
                chat.speaker_persona_id = wisp.worker_persona_id.or(chat.speaker_persona_id);
                if wisp.effort.is_some() {
                    input.effort = wisp.effort;
                }
            }
        }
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
        // A draft job uses its owner's privacy settings without inheriting
        // chat context, repositories, connectors or a resumable session.
        let wisp_draft = loaded_run.as_ref().is_some_and(|r| {
            r.purpose == "workflow" && r.resolved_spec["control_plane_job"]["kind"] == "wisp_draft"
        });
        let draft_chat = if wisp_draft {
            let id: Uuid = sqlx::query_scalar(
                "SELECT chat_id FROM wisp_drafts WHERE run_id=$1 AND workspace_id=$2",
            )
            .bind(input.run_id)
            .bind(input.workspace_id)
            .fetch_one(&self.pool)
            .await
            .map_err(db)?;
            Some(
                qc::get_chat_session(&self.pool, id, input.workspace_id)
                    .await
                    .map_err(db)?
                    .ok_or(AppError::NotFound)?,
            )
        } else {
            None
        };
        let privacy_chat = draft_chat.as_ref().or(chat_session.as_ref());
        let space_id = privacy_chat.and_then(|c| c.space_id);
        let session_id = privacy_chat.map(|c| c.id);
        let speaker_persona_id = privacy_chat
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

        // Scope the MCP grant to the final assignment (after resolving
        // identity, policy, workspace instructions and credentials).
        let user = input.dispatched_by_user_id;
        // 2. Resolve attached repositories.
        // A chat outside every Space gets no checkout: no code to work on,
        // and no repository AGENTS.md loaded into a quick answer. Its
        // attached repositories come back once it moves into a Space.
        let repo_checkouts = if vesper_harness::agentdef::outside_space(&resolved_spec) {
            Vec::new()
        } else {
            self.resolve_repositories(
                chat_session.as_ref(),
                input.checkpoint_branch.as_deref(),
                repo_writable,
            )
            .await?
        };

        // 3. Explicit references and uploads share the same user message.
        let mut context_files = Vec::new();
        let mut context_versions = Vec::new();
        let mut message_seq = None;
        let mut paths = Vec::new();
        let mut attachment_digests = Vec::new();
        if let Some(msg) = qc::chat_message_for_turn(&self.pool, Some(input.turn_id))
            .await
            .map_err(db)?
        {
            message_seq = Some(msg.seq);
            let seq = input.seq.max(1);
            let mut context_note = String::new();
            if is_chat_purpose(&run_purpose) {
                let mut conn = self.pool.acquire().await.map_err(db)?;
                let (files, note, versions) =
                    message_context(&mut conn, &self.chat_refs, input.workspace_id, &msg, seq)
                        .await?;
                paths.extend(files.iter().map(|f| f.path.clone()));
                context_files = files;
                context_versions = versions;
                context_note = note;
            }
            let (digests, note) = self
                .resolve_turn_attachments(msg.id, seq, &mut paths)
                .await?;
            attachment_digests = digests;
            input.prompt.push_str(&context_note);
            input.prompt.push_str(&note);
        }
        // 3b. An image_followup turn carries what the previous turn's
        // generate_image jobs made (or why they failed).
        let (followup_digests, followup_note) = self.resolve_image_followup(input.turn_id).await?;
        input.prompt.push_str(&followup_note);
        paths.extend(followup_digests.iter().map(|a| a.disk_path.clone()));
        attachment_digests.extend(followup_digests);

        // These images stay outside the chat instructions' context inventory.
        let chat = is_chat_purpose(&run_purpose) && chat_session.is_some();
        let workflow = run_purpose == PURPOSE_WORKFLOW;
        let automatic = matches!(
            trigger,
            Some(
                TRIGGER_IMAGE_FOLLOWUP
                    | TRIGGER_PR_GATE_REMEDIATION
                    | TRIGGER_GOAL_WORKER
                    | TRIGGER_GOAL_VERIFIER
            )
        );
        // Frozen at chat creation, only for a harness that draws images
        // itself; every other chat draws through generate_image.
        let draws_inline = resolved_spec.option(OPTION_IMAGE_GENERATION) == "true";
        let generate = draws_inline && (workflow || (chat && !automatic));
        if workflow {
            attachment_digests.extend(self.workflow_images(input.run_id).await?);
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
        let (instructions_markdown, turn_skills) = self
            .build_instructions_markdown(
                &run_purpose,
                &resolved_spec,
                chat_session.as_ref(),
                &paths,
                input.run_id,
                input.workspace_id,
            )
            .await?;
        // 5a. Auto-RAG: the person's relevant memories and pages for this
        // message, appended to the prompt like the legacy runner did.
        if let (Some(recall), Some(trigger)) = (&self.recall, trigger)
            && trigger != "prepare_chat"
        {
            self.append_auto_rag(recall.as_ref(), &mut input, &run_purpose, trigger)
                .await;
        }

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

        if plan_only && !super::prepare::uses_plan(&credentials) {
            return Err(AppError::conflict(
                "Wisp checks paused. Sign in with a plan or set a spending limit.",
            ));
        }

        // 5b. Tell a chat turn where it runs (appended to the instructions,
        // which become the rules file and, for chat turns, the system
        // append).
        let mut instructions_markdown = instructions_markdown;
        let mut system_append = input.system_append.take();
        // Coordinator chats always run in a microVM and have no
        // `propose_execution_backend`, so they get no note.
        if let (Some(chat), Some(run)) = (chat_session.as_ref(), loaded_run.as_ref())
            && run.purpose == PURPOSE_CHAT
        {
            let mut note = self.execution_note_for(chat, run).await?;
            if let Some(unsaved) = unsaved_work_note(run.checkpoint_error.as_deref()) {
                note.push_str(&unsaved);
            }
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
            mcp_token: String::new(),
            scopes,
            repo_checkouts,
            attachment_digests,
            credentials,
            env: BTreeMap::new(),
            policy_mode: input.policy_mode,
            timeout_secs,
        });
        if generate {
            spec.rules_files.push(RulesFileSpec {
                path: ".vesper-run/outbox/.keep".into(),
                content: String::new(),
                executable: false,
            });
        }
        if chat {
            self.add_chat_references(&mut spec, input.run_id, draws_inline, generate, automatic)
                .await;
        }
        for file in context_files {
            spec.rules_files.push(RulesFileSpec {
                path: file.path,
                content: String::from_utf8(file.body).map_err(AppError::internal)?,
                executable: false,
            });
        }
        if let Some(val) = hydrate_override {
            spec.hydrate_from_checkpoint = val && spec.checkpoint_branch.is_some();
        }
        // When no prior checkpoint ref exists yet (`hydrate_from_checkpoint` is
        // already `false`), mint the run's hidden checkpoint ref for writable
        // primary checkouts so the node captures and pushes dirty + untracked
        // work at turn end for cold failover.
        if spec.checkpoint_branch.is_none()
            && trigger != Some("prepare_chat")
            && let Some(primary) = spec.repo_checkouts.first()
            && primary.writable
        {
            use sha2::{Digest as _, Sha256};
            let digest = hex::encode(Sha256::digest(primary.clone_url.as_bytes()));
            let key = format!("chat/{}", digest.get(..16).unwrap_or(&digest));
            spec.checkpoint_branch = Some(super::checkpoint::checkpoint_ref(&key, input.run_id));
        }
        // Connectors, `vesper_secrets` and Custom App servers the run was
        // resolved with: the node writes them into the harness config.
        spec.mcp_servers = prepared_mcp_servers(&resolved_spec);
        spec.harness_options = prepared_harness_options(&resolved_spec);
        // An aside reads the checkout its parent chat's run is working in.
        if let Some(chat) = chat_session.as_ref() {
            spec.parent_workspace_run_id = self
                .aside_parent_workspace_run(chat, input.run_id, &spec.backend)
                .await?
                .map(|id| id.to_string());
        }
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
        // Resolve Space resource overrides into the turn spec so nodes honor
        // Space-configured outbox, audio, bundle, and desktop overlay caps.
        if let Some(space_id) = chat_session.as_ref().and_then(|c| c.space_id)
            && let Ok(Some(sp)) =
                crate::store::chat_spaces::get_chat_space_by_id(&self.pool, space_id).await
        {
            let overrides = vesper_core::space_resources::SpaceResourceOverrides::parse_clamped(
                &sp.resource_overrides,
            );
            if !overrides.is_empty() {
                let eff = overrides
                    .resolve(vesper_core::space_resources::server_default_desktop_overlay_gb());
                spec.resource_limits = Some(vesper_node_proto::TurnResourceLimits {
                    desktop_overlay_bytes: Some(eff.desktop_overlay_bytes),
                    outbox_max_files: Some(eff.outbox_max_files),
                    outbox_max_file_bytes: Some(eff.outbox_max_file_bytes),
                    audio_max_output_bytes: Some(eff.audio_max_output_bytes as u64),
                    max_host_bundle_bytes: Some(eff.max_host_bundle_bytes),
                    lfs_mode: overrides.lfs_mode.map(|m| m.as_str().to_string()),
                });
            }
        }
        // The run's own skills plus a chat's playbooks and learned skills,
        // written where the harness loads them.
        let skills = merge_skills(&[&resolved_spec.skills, &turn_skills]);
        add_skill_files(&mut spec.rules_files, &skills, &spec.backend);
        // A chat Space's sources, at the paths its Space section lists.
        if let Some(chat) = chat_session.as_ref()
            && matches!(
                run_purpose.as_str(),
                PURPOSE_CHAT | PURPOSE_SPACE_COORDINATOR
            )
        {
            self.add_space_sources(&mut spec, chat).await?;
        }
        let instant_run = loaded_run.as_ref().filter(|run| {
            self.instant.is_some()
                && chat
                && run.purpose == PURPOSE_CHAT
                && matches!(trigger, Some("comment" | "prepare_chat"))
                && !run.rollover_requested
                && run.assigned_node_id.is_some()
                && vesper_harness::registry::for_name(&spec.backend)
                    .is_ok_and(|a| a.capabilities().persistent_sessions)
        });
        let streaming = instant_run
            .filter(|_| !spec.hydrate_from_checkpoint && spec.attachment_digests.is_empty());
        spec.instant_chat = streaming.is_some();
        // Contained turns get bidirectional streaming, but their proxy and
        // login files are turn-scoped. Never reuse their bearer.
        let assignment = streaming.filter(|_| spec.isolation != ISOLATION_CONTAINED);
        let needs_cold_handoff = input.node_changed
            || vesper_harness::registry::for_name(&spec.backend)
                .is_ok_and(|a| !a.capabilities().restores_session);
        if chat
            && spec.seq > 1
            && spec.resume_session_id.is_some()
            && trigger != Some("prepare_chat")
            && !loaded_run.as_ref().is_some_and(|r| r.rollover_requested)
            && needs_cold_handoff
            && let Some(chat) = &chat_session
        {
            use crate::runs::handoff::{HandoffMessage, HandoffOptions, render_handoff_with};
            let rows = qc::list_recent_chat_messages(&self.pool, 8000, chat.id, 41)
                .await
                .map_err(db)?;
            let history: Vec<_> = rows
                .into_iter()
                .filter(|m| message_seq.is_none_or(|seq| m.seq < seq))
                .take(40)
                .map(|m| HandoffMessage {
                    seq: m.seq,
                    role: m.role,
                    body: m.body_md,
                    harness: m.harness.unwrap_or_default(),
                    model: m.model.unwrap_or_default(),
                    persona: m.persona_name,
                })
                .collect();
            if !history.is_empty() {
                let cold = render_handoff_with(
                    &history,
                    history.len(),
                    0,
                    &Default::default(),
                    &HandoffOptions {
                        lead:
                            "This chat resumed in a new session. Prior messages are context only."
                                .into(),
                        ..Default::default()
                    },
                    &spec.prompt,
                );
                let submitted = std::mem::replace(&mut spec.prompt, cold);
                if !input.node_changed && spec.instant_chat {
                    spec.warm_prompt = Some(submitted);
                }
            }
        }
        // A node that did not run earlier turns never has the harness CLI's
        // local session files on disk, whether this turn is instant chat,
        // one-shot chat, an automatic follow-up, or a non-chat run.
        if input.node_changed {
            spec.resume_session_id = None;
        }
        if wisp_draft {
            spec.policy_mode = RunnerPolicyMode::NoTools;
            spec.mcp_token = None;
            spec.mcp_servers.clear();
            spec.scopes.clear();
            spec.harness_options.clear();
            spec.effort = Some("low".into());
            spec.timeout_secs = Some(30);
            spec.resume_session_id = None;
            return Ok((spec, context_versions));
        }
        if matches!(trigger, Some(TRIGGER_GOAL_WORKER | TRIGGER_GOAL_VERIFIER))
            && crate::store::goal_wakes::restricted_wisp_turn(&self.pool, input.turn_id, None)
                .await
                .map_err(db)?
        {
            if spec.isolation != vesper_node_proto::ISOLATION_MICROVM {
                return Err(AppError::conflict("Read-only Wisps require a microVM."));
            }
            spec.policy_mode = RunnerPolicyMode::WispReadOnly;
            spec.mcp_servers.clear();
            spec.scopes.retain(|s| s.ends_with(":read"));
            spec.resume_session_id = None;
            for repo in &mut spec.repo_checkouts {
                repo.writable = false;
            }
        }
        spec.mcp_token = Some(
            self.run_grant(
                &spec,
                assignment,
                input.run_id,
                agent_id,
                user,
                trigger == Some("prepare_chat"),
            )
            .await?,
        );
        Ok((spec, context_versions))
    }

    async fn run_grant(
        &self,
        spec: &PreparedTurnSpec,
        assignment: Option<&Run>,
        run_id: Uuid,
        agent: Uuid,
        user: Option<Uuid>,
        preparing: bool,
    ) -> Result<String, TurnCompileError> {
        use sha2::{Digest as _, Sha256};
        use tokio::time::{Duration, Instant};
        let mut conn = self.pool.acquire().await.map_err(db)?;
        let scope = if let Some(run) = assignment {
            let bytes = zeroize::Zeroizing::new(
                serde_json::to_vec(&(
                    agent,
                    user,
                    &run.assigned_node_id,
                    &run.resolved_spec,
                    &run.chat_tool_names,
                    &spec.workspace_id,
                    &spec.chat_id,
                    &spec.backend,
                    &spec.model,
                    &spec.effort,
                    &spec.scopes,
                    &spec.isolation,
                    &spec.policy_mode,
                    &spec.credentials,
                    &spec.mcp_servers,
                    &spec.mcp_url,
                ))
                .map_err(AppError::internal)?,
            );
            Some(<[u8; 32]>::from(Sha256::digest(&*bytes)))
        } else {
            None
        };
        use crate::agents::tokens::{TOKEN_KIND_PREPARATION, resolve_discovery_token};
        if preparing
            && (scope.is_none()
                || spec.isolation != ISOLATION_MICROVM
                || !spec.repo_checkouts.is_empty())
        {
            return Err(AppError::conflict("chat cannot be prepared"));
        }
        let previous = self
            .instant
            .as_ref()
            .filter(|_| !preparing)
            .and_then(|cache| {
                cache
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&run_id)
            });
        if let (Some(cache), Some(scope), Some(mut entry)) = (&self.instant, scope, previous)
            && entry.scope == scope
            && entry.expires > Instant::now()
            && (spec.resume_session_id.is_some() || spec.seq == 1)
            && let Ok(c) = resolve_discovery_token(&mut conn, &entry.token).await
            && c.agent.id == agent && c.run_id == Some(run_id)
            && (c.kind == TOKEN_KIND_RUN || (c.kind == TOKEN_KIND_PREPARATION &&
                sqlx::query("UPDATE agent_tokens SET preparation_only=false, kind='run', expires_at=now()+interval '24 hours'
                        WHERE id=$1 AND kind='policy' AND preparation_only AND created_at > now()-interval '2 minutes' AND revoked_at IS NULL AND expires_at > now() AND EXISTS (SELECT 1 FROM run_turns WHERE id=$2 AND run_id=$3)")
                    .bind(c.token_id).bind(Uuid::parse_str(&spec.turn_id).map_err(AppError::internal)?).bind(run_id)
                    .execute(&mut *conn).await.map_err(db)?.rows_affected() == 1))
        {
            entry.last_used = Instant::now();
            let token = entry.token.to_string();
            cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(run_id, entry);
            return Ok(token);
        }
        let label = format!("run {} turn {}", short_id(run_id), spec.seq);
        use sqlx::Acquire as _;
        let mut tx = conn.begin().await.map_err(db)?;
        let (token, row) = issue_token(
            &mut tx,
            agent,
            // A server from before chat preparation rejects policy tokens
            // at every tool execution endpoint during a rolling upgrade.
            if preparing {
                crate::agents::tokens::TOKEN_KIND_POLICY
            } else {
                TOKEN_KIND_RUN
            },
            &label,
            Some(run_id),
            user,
            Some(
                Utc::now()
                    + if preparing {
                        chrono::Duration::minutes(2)
                    } else {
                        chrono::Duration::hours(24)
                    },
            ),
        )
        .await?;
        if preparing {
            sqlx::query("UPDATE agent_tokens SET preparation_only=true WHERE id=$1")
                .bind(row.id)
                .execute(&mut *tx)
                .await
                .map_err(db)?;
        }
        tx.commit().await.map_err(db)?;
        if let (Some(cache), Some(scope)) = (&self.instant, scope) {
            let expires = Instant::now() + Duration::from_secs(900);
            let mut entries = cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if entries.len() < 512 {
                entries.insert(
                    run_id,
                    SessionToken {
                        scope,
                        last_used: Instant::now(),
                        token: zeroize::Zeroizing::new(token.clone()),
                        expires,
                    },
                );
                let weak = Arc::downgrade(cache);
                tokio::spawn(async move {
                    tokio::time::sleep_until(expires).await;
                    if let Some(cache) = weak.upgrade() {
                        let mut entries = cache
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        if entries
                            .get(&run_id)
                            .is_some_and(|v| v.expires <= Instant::now())
                        {
                            entries.remove(&run_id);
                        }
                    }
                });
            }
        }
        Ok(token)
    }

    /// Appends Auto-RAG's `<relevant_context>` to a chat turn's prompt and
    /// records its `context_recalled` event. Never fails the turn.
    async fn append_auto_rag(
        &self,
        recall: &dyn TurnRecall,
        input: &mut CompileTurnInput,
        purpose: &str,
        trigger: &str,
    ) {
        let Some(res) = auto_rag_for_turn(
            &self.pool,
            recall,
            AutoRagTurn {
                run_id: input.run_id,
                turn_id: input.turn_id,
                purpose,
                harness: &input.harness,
                trigger,
            },
        )
        .await
        else {
            return;
        };
        if let Err(err) = qs::add_run_event(&self.pool, input.run_id, "lifecycle", &res.event).await
        {
            tracing::warn!(run = %input.run_id, err = %db(err), "auto-rag event");
        }
        input.prompt.push_str(&res.prompt);
    }

    /// Delivers a chat Space's sources: text inline with the rule files,
    /// stored files as attachments the node downloads. A source whose bytes
    /// are gone is left out, as on the legacy path.
    async fn add_space_sources(
        &self,
        spec: &mut PreparedTurnSpec,
        chat: &ChatSession,
    ) -> Result<(), AppError> {
        let mut conn = self.pool.acquire().await.map_err(db)?;
        let (_, files) = chat_space_files(&mut conn, chat).await?;
        drop(conn);
        for f in files {
            let Some(key) = f
                .source
                .blob_key
                .as_deref()
                .filter(|k| !k.trim().is_empty())
            else {
                spec.rules_files.push(RulesFileSpec {
                    path: f.path,
                    content: f.source.body,
                    executable: false,
                });
                continue;
            };
            let (sha256, size_bytes, content_type, download_url) = self
                .attachment_source(key, &f.source.content_type, 0)
                .await?;
            if sha256.is_empty() || download_url.is_none() {
                tracing::warn!(source = %f.source.id, "skipping space source whose blob is unavailable");
                continue;
            }
            spec.attachment_digests.push(AttachmentDigest {
                attachment_id: f.source.id.to_string(),
                filename: f.source.filename.clone().unwrap_or_default(),
                disk_path: f.path,
                content_type,
                size_bytes,
                sha256,
                download_url,
            });
        }
        Ok(())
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
        let mut base = if is_host_class(iso) {
            let this = run
                .assigned_node_id
                .as_deref()
                .and_then(name_of)
                .or_else(|| run_host_node(&run.resolved_spec).and_then(name_of));
            execution_note(iso, resolved.locked, &[], this.as_deref())
        } else {
            let names: Vec<String> = match resolved.host_node_id.as_deref().and_then(name_of) {
                Some(n) => vec![n],
                None => nodes.iter().map(|n| n.name.clone()).collect(),
            };
            execution_note(iso, resolved.locked, &names, None)
        };
        if let Ok(mut conn) = self.pool.acquire().await
            && let Ok((all_nodes, db_now)) =
                vesper_runner_base::store::node_scheduler::list_workspace_runner_nodes(
                    &mut conn,
                    chat.workspace_id,
                )
                .await
            && let Some(line) = runner_summary_line(&all_nodes, db_now, &[])
        {
            if base.is_empty() {
                base = format!("\n\n## Where you run\n\n{line}\n");
            } else {
                base.push_str(&format!("\n{line}\n"));
            }
        }
        Ok(base)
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

    async fn resolve_turn_attachments(
        &self,
        message_id: Uuid,
        seq: i32,
        paths: &mut Vec<String>,
    ) -> Result<(Vec<AttachmentDigest>, String), AppError> {
        let attachments = qc::list_chat_attachments_for_messages(&self.pool, &[message_id])
            .await
            .map_err(db)?;
        if attachments.is_empty() {
            return Ok((Vec::new(), String::new()));
        }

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

            let (sha256, size_bytes, content_type, download_url) = self
                .attachment_source(&att.blob_key, &att.content_type, fallback_size)
                .await?;

            if download_url.is_none() || sha256.is_empty() {
                // Never emit an empty digest: the node would fail the whole
                // turn trying to fetch it.
                tracing::warn!(
                    attachment_id = %att.id,
                    blob_key = %att.blob_key,
                    "skipping chat attachment whose blob is unavailable"
                );
                note.push_str(&format!(
                    "- {:?}: attachment unavailable (the stored file is missing)\n",
                    att.filename
                ));
                continue;
            }
            if att.content_type == CHAT_ATTACHMENT_ZIP_TYPE
                && let Some(store) = &self.blobs
            {
                if size_bytes > MAX_CHAT_ATTACHMENT_BYTES as u64 {
                    note.push_str(&format!("- {:?}: archive too large\n", att.filename));
                    continue;
                }
                let mut body = Vec::new();
                store
                    .get_cas(&sha256)
                    .await
                    .map_err(AppError::internal)?
                    .body
                    .take(MAX_CHAT_ATTACHMENT_BYTES as u64 + 1)
                    .read_to_end(&mut body)
                    .await
                    .map_err(AppError::internal)?;
                let filename = att.filename.clone();
                let (inventory, files) = tokio::task::spawn_blocking(move || {
                    let mut files = HashMap::new();
                    let mut inventory = String::new();
                    write_zip_attachment(&mut inventory, &mut files, &disk_path, &filename, &body);
                    (inventory, BTreeMap::from_iter(files))
                })
                .await
                .map_err(AppError::internal)?;
                note.push_str(&inventory);
                for (path, data) in files {
                    let hash = store
                        .put_cas_bytes(&data, FILE_ONLY_TYPE)
                        .await
                        .map_err(AppError::internal)?;
                    let base = self.public_url.trim().trim_end_matches('/');
                    digests.push(AttachmentDigest {
                        attachment_id: att.id.to_string(),
                        filename: path.rsplit('/').next().unwrap_or(&path).to_owned(),
                        disk_path: path,
                        content_type: FILE_ONLY_TYPE.into(),
                        size_bytes: data.len() as u64,
                        download_url: Some(format!("{base}/api/v1/runner-nodes/blobs/{hash}")),
                        sha256: hash,
                    });
                }
                continue;
            }
            note.push_str(&format!(
                "- `{disk_path}`: {:?} ({content_type})\n",
                att.filename
            ));
            paths.push(disk_path.clone());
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

    /// The run whose workspace an aside's turn may read: its parent chat's
    /// current run while that run is live, when the turn's harness reads
    /// files with tools of its own (Local has only Vesper MCP, so its asides
    /// keep the branch-diff snapshot). `None` for every other turn.
    async fn aside_parent_workspace_run(
        &self,
        chat: &ChatSession,
        own_run_id: Uuid,
        harness: &str,
    ) -> Result<Option<Uuid>, TurnCompileError> {
        let Some(parent_id) = chat.parent_chat_id else {
            return Ok(None);
        };
        if !vesper_harness::agentdef::caps_of(harness).native_file_tools {
            return Ok(None);
        }
        let Some(parent) = qc::get_chat_session(&self.pool, parent_id, chat.workspace_id)
            .await
            .map_err(db)?
        else {
            return Ok(None);
        };
        let Some(run_id) = parent.current_run_id.filter(|id| *id != own_run_id) else {
            return Ok(None);
        };
        let live = qs::get_run(&self.pool, run_id, chat.workspace_id)
            .await
            .map_err(db)?
            .is_some_and(|run| !matches!(run.state.as_str(), "completed" | "failed" | "cancelled"));
        Ok(live.then_some(run_id))
    }

    async fn add_chat_references(
        &self,
        spec: &mut PreparedTurnSpec,
        run_id: Uuid,
        inline: bool,
        generate: bool,
        automatic: bool,
    ) {
        let store = self.blobs.clone().map(BlobStoreAdapter);
        // With no eligible reader the loader still blanks every old role/extension.
        let reader = store
            .as_ref()
            .filter(|_| inline && generate)
            .map(|s| s as &dyn AttachmentStore);
        let mut refs =
            load_chat_references_from(&self.pool, reader, &self.artifact_bucket, run_id, None)
                .await;
        for (role, path) in refs.paths.clone() {
            let Some(body) = refs.files.get(&path) else {
                continue;
            };
            match self.image_digest(&role, &path, FILE_ONLY_TYPE, body).await {
                Ok(digest) => {
                    spec.attachment_digests.push(digest);
                    refs.files.remove(&path);
                }
                Err(_) => {
                    refs.paths.remove(&role);
                    tracing::warn!(%run_id, "could not cache reference image");
                }
            }
        }
        // The session key covers every rule file. Iteration order of the
        // reference map must not make identical assignments look different.
        let mut paths: Vec<_> = std::mem::take(&mut refs.files).into_keys().collect();
        paths.sort_unstable();
        for path in paths {
            spec.rules_files.push(RulesFileSpec {
                path,
                content: String::new(),
                executable: false,
            });
        }
        if inline {
            spec.prompt.push_str(&codex_chat_reference_prompt(&refs));
        } else if !automatic && let Some(hint) = engine_reference_hint(&self.pool, run_id).await {
            spec.prompt.push_str(&hint);
        }
    }

    async fn workflow_images(&self, run_id: Uuid) -> Result<Vec<AttachmentDigest>, AppError> {
        let images = {
            let mut conn = self.pool.acquire().await.map_err(db)?;
            // A control-plane job (mail triage, skill mining, chat suggestions)
            // has the workflow purpose but no workflow run or step: it has no
            // earlier steps to show images from.
            if qw::workflow_step_for_agent_run(&mut *conn, Some(run_id))
                .await
                .map_err(db)?
                .is_none()
            {
                return Ok(Vec::new());
            }
            workflow_step_input_images(&mut conn, run_id).await?
        };
        let mut digests = Vec::with_capacity(images.len());
        let mut remaining = MAX_CHAT_ATTACHMENT_TURN_BYTES;
        let store = self.blobs.clone().map(BlobStoreAdapter);
        for (index, image) in images.iter().enumerate() {
            let ext = reference_ext(&image.content_type);
            if ext.is_empty() {
                return Err(AppError::internal(
                    "An image from an earlier step has an unsupported type.",
                ));
            }
            let unavailable = || AppError::internal("Couldn't load the images from earlier steps.");
            let body = read_attachment_from(
                store.as_ref().ok_or_else(unavailable)?,
                &self.artifact_bucket,
                &image.blob_key,
            )
            .await
            .map_err(|_| unavailable())?;
            if body.is_empty() {
                return Err(unavailable());
            }
            let size = body.len() as i64;
            if size > MAX_CHAT_ATTACHMENT_BYTES || size > remaining {
                return Err(AppError::internal(
                    "The images from earlier steps are too large to attach.",
                ));
            }
            remaining -= size;
            let path = format!("{WORKFLOW_IMAGE_DIR}{}{ext}", index + 1);
            digests.push(
                self.image_digest(&image.id.to_string(), &path, &image.content_type, &body)
                    .await?,
            );
        }
        Ok(digests)
    }

    async fn image_digest(
        &self,
        id: &str,
        path: &str,
        content_type: &str,
        body: &[u8],
    ) -> Result<AttachmentDigest, AppError> {
        let store = self.blobs.as_ref().ok_or(AppError::NotFound)?;
        let sha256 = store
            .put_cas_bytes(body, content_type)
            .await
            .map_err(AppError::internal)?;
        let base = self.public_url.trim().trim_end_matches('/');
        Ok(AttachmentDigest {
            attachment_id: id.into(),
            filename: path.rsplit('/').next().unwrap_or(path).into(),
            disk_path: path.into(),
            content_type: content_type.into(),
            size_bytes: body.len() as u64,
            download_url: Some(format!("{base}/api/v1/runner-nodes/blobs/{sha256}")),
            sha256,
        })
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

    /// The turn's AGENTS.md section and the skills a chat adds for this turn
    /// only. Chat and coordinator turns get the same section the legacy
    /// runner built ([`chat_instructions`]): memory index, persona, group
    /// note, Space section, repositories and feature playbooks.
    async fn build_instructions_markdown(
        &self,
        purpose: &str,
        spec: &Resolved,
        chat: Option<&ChatSession>,
        paths: &[String],
        run_id: Uuid,
        workspace_id: Uuid,
    ) -> Result<(String, Vec<Skill>), AppError> {
        if let Some(chat) = chat
            && matches!(purpose, PURPOSE_CHAT | PURPOSE_SPACE_COORDINATOR)
        {
            let mut base_spec = spec.clone();
            if let Ok(Some(cfg)) = qr::workspace_runner_settings(&self.pool, workspace_id).await
                && !cfg.subagent_tier_routing
            {
                base_spec.harness_options.insert(
                    OPTION_SUBAGENT_TIER_ROUTING.to_string(),
                    "false".to_string(),
                );
            }
            return chat_instructions(
                &self.pool,
                self.chat_sources.as_deref(),
                purpose,
                chat,
                base_spec,
                paths,
            )
            .await
            .map_err(|(outcome, err)| {
                tracing::warn!(run = %run_id, %err, "{outcome}");
                err
            });
        }
        if matches!(purpose, "research" | "workflow" | "learning")
            && !spec.instructions.trim().is_empty()
        {
            return Ok((spec.instructions.clone(), Vec::new()));
        }
        let label = format!("run-{}", short_id(run_id));
        Ok((
            persona_agents_md("", spec, &[], &label, false, None, 0),
            Vec::new(),
        ))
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
                harness: v.harness,
                model: v.model,
                effort: v.effort,
                system_append: v.system_append,
                resume_session_id: v.resume_session_id,
                checkpoint_branch: v.checkpoint_branch,
                hydrate_from_checkpoint_override: None,
                node_changed: false,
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

    use super::{execution_note, prepared_harness_options, turn_execution};
    use crate::execution::HOST_APPROVAL_HOOK_SECS;

    // Only the options a node can't derive cross the wire: placement and
    // sandboxing stay with the frozen spec and the policy mode.
    #[test]
    fn turns_carry_their_chats_web_and_image_options_only() {
        let resolved = serde_json::from_value(json!({"harness_options": {
            "web_search": "true", "vesper_web_search": "true", "image_generation": "true",
            "plan_mode": "true",
            "readonly": "true", "sandbox": "read-only", "isolation": "host", "effort": "high"
        }}))
        .unwrap();
        let sent = prepared_harness_options(&resolved);
        assert_eq!(
            sent.keys().map(String::as_str).collect::<Vec<_>>(),
            [
                "image_generation",
                "plan_mode",
                "vesper_web_search",
                "web_search"
            ]
        );
        assert!(prepared_harness_options(&Default::default()).is_empty());
    }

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

    #[test]
    fn runner_summary_line_respects_multi_runner_gate() {
        use super::runner_summary_line;
        let now = chrono::Utc::now();
        let make = |id: &str, backend: &str, sandbox: &str| vesper_db::models::RunnerNode {
            labels: vec![],
            id: id.into(),
            workspace_id: uuid::Uuid::nil(),
            name: id.into(),
            hostname: format!("{id}.local"),
            os: "linux".into(),
            arch: "x86_64".into(),
            backends: vec![backend.into()],
            capabilities: vec![],
            slot_limit: 2,
            active_slots: 1,
            power_state: "ac".into(),
            ac_only: false,
            state: "active".into(),
            tailscale_addrs: vec![],
            disk_stats: json!({}),
            sandbox_kind: sandbox.into(),
            resource_stats: json!({}),
            version: "0.9.9".into(),
            token_hash: vec![0; 32],
            enrolled_at: now,
            last_heartbeat_at: Some(now),
            revoked_at: None,
        };
        let vm_a = make("mac-m5", "microvm", "vm");
        let host_a = make("mac-host", "host", "none");
        let vm_b = make("gke-0", "microvm", "bwrap");

        assert_eq!(
            runner_summary_line(std::slice::from_ref(&vm_a), now, &[]),
            None
        );
        assert_eq!(runner_summary_line(&[vm_a.clone(), host_a], now, &[]), None);

        let line =
            runner_summary_line(&[vm_a.clone(), vm_b], now, &[]).expect("two microvm runners");
        assert!(line.contains("`list_runners`"));
        assert!(line.contains(
            "mac-m5 (microvm, vm, linux, os=linux, arch=x86_64, sandbox=vm, online, 1/2 free)"
        ));
        assert!(line.contains(
            "gke-0 (microvm, bwrap, linux, os=linux, arch=x86_64, sandbox=bwrap, online, 1/2 free)"
        ));

        let mut draining = make("gke-1", "microvm", "bwrap");
        draining.state = "draining".into();
        let mut cordoned = make("gke-2", "microvm", "bwrap");
        cordoned.state = "cordoned".into();
        let states_line =
            runner_summary_line(&[vm_a, draining, cordoned], now, &[]).expect("multi runners");
        assert!(states_line.contains("gke-1 (microvm, bwrap, linux, os=linux, arch=x86_64, sandbox=bwrap, draining, 1/2 free)"));
        assert!(states_line.contains("gke-2 (microvm, bwrap, linux, os=linux, arch=x86_64, sandbox=bwrap, cordoned, 1/2 free)"));
    }
}
