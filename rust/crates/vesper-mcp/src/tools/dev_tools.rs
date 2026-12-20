//! Repositories, push requests, PR gates, VM deps, and CodeGraph tools.

use std::collections::{BTreeMap, HashSet};
use std::time::{Duration, Instant};

use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value, json};
use sqlx::{FromRow, Row};
use uuid::Uuid;
use vesper_core::auth::UserEmails;
use vesper_core::error::AppError;
use vesper_harness::agentdef::Mode;
use vesper_harness::gocompat::go_quote;
use vesper_runner::agents::tokens::Caller;
use vesper_runner::personas::prgates_policy::{
    PRESET_FAST, PRESET_OFF, PRESET_STANDARD, PRESET_STRICT, Policy, TOTAL_GATES, parse_policy,
    preset_policy,
};
use vesper_runner::personas::repos::valid_work_branch;
use vesper_runner::personas::store::{get_persona, list_personas};
use vesper_runner::prgates::config::{
    CommandSpec, RepoConfig, STORAGE_UNSET, normalize_gate_storage, parse_repo_config_json,
    parse_yaml,
};
use vesper_runner::prgates::eval::{
    DiffFile, Report, STATUS_FAILED, check_pr_contract, check_secrets_and_patterns,
    match_changed_commands,
};
use vesper_runner::prgates::infer::marshal_yaml;
use vesper_runner::prgates::skip::{MAX_SKIP_REASON_LENGTH, with_gates_skipped};
use vesper_runner::prgates::{
    GATE_BUILD, GATE_CLEAN_WORKTREE, GATE_CODEGEN_SYNC, GATE_DIFF_BUDGET, GATE_LINT,
    GATE_NO_SECRETS_AND_PATTERNS, GATE_NO_UNWIRED_EXPORTS, GATE_PR_CONTRACT, GATE_TEST_PAIRED,
    GATE_TESTS,
};
use vesper_runner::repositories::{Owner as RepoOwner, setup_script};
use vesper_runner::runs::chat_personas::chat_speaker_id;
use vesper_runner::runs::coordinator::sync_coordinator_child_state;
use vesper_runner::runs::execution::ProposeExecutionBackendInput;
use vesper_runner::runs::pr_gates::PrGateProposalInput;
use vesper_runner::runs::{is_chat_purpose, spec as run_spec};
use vesper_runner::store::chat::{chat_session_for_run, get_chat_session};
use vesper_runner::store::chat_image_jobs::running_chat_turn;
use vesper_runner::store::chat_spaces::{get_chat_space, list_chat_spaces};
use vesper_runner::store::code_review::get_repository_push_policy;
use vesper_runner::store::models::{ChatRepository, ChatSession, ChatSpace, PrGateJob};
use vesper_runner::store::pr_gates::fail_pr_gate_job;
use vesper_runner::store::repositories::chat_repositories;
use vesper_runner::store::runs::get_run;
use vesper_runner::store::test_environments::get_test_environment;
use vesper_runner::testenv::{Recipe, repo_key};
use vesper_runner::vmdeps::{
    CAP_DOCKER, CAP_MAC, CAP_MODE_ALLOW, CAP_MODE_OFF, CAP_UNFREE, KIND_CAPABILITY,
    KIND_NIX_PACKAGES, KIND_SPACE_PACKAGES, MAX_PREINSTALLED_PACKAGES, MAX_REQUEST_PACKAGES,
    MAX_SPACE_PACKAGES, NIX_POLICY_AUTO, NIX_POLICY_DISABLED, PersonaConfig, RequestProgress,
    SCOPE_AUTO, SCOPE_REPO, SCOPE_SPACE, SCOPE_TOOLBOX, STATE_APPROVED, STATE_DENIED,
    STATE_EXPIRED, STATE_FAILED, STATE_INSTALLED, STATE_INSTALLING, STATE_PENDING, SpaceConfig,
    WorkspaceConfig, default_persona_config, default_space_config, normalize_nix_package_list,
    parse_persona_config, parse_space_config, parse_workspace_config, valid_capability,
};

use crate::error::McpError;
use crate::{Deps, ToolContext, ToolDef, ToolRegistry};

const MAX_OPEN_PUSH_REQUESTS: i32 = 10;
const MAX_PENDING_CHAT_VM_DEP_REQUESTS: i32 = 3;

/// Configurable polling intervals and timeouts for async runner-backed tools
/// (`code_*`, `infer_repo_gates`, `run_pr_gates`, `request_packages`).
///
/// Tests can attach an override via [`Deps::with_dev_tools_timing`] to keep polling
/// fast and deterministic.
#[derive(Clone, Copy, Debug)]
pub struct DevToolsTiming {
    pub codegraph_poll_interval: Duration,
    pub codegraph_poll_timeout: Duration,
    pub pr_gate_poll_interval: Duration,
    pub pr_gate_infer_timeout: Duration,
    pub pr_gate_run_timeout: Duration,
    pub vm_dep_poll_interval: Duration,
    pub vm_dep_approval_wait: Duration,
    pub vm_dep_install_wait: Duration,
}

impl Default for DevToolsTiming {
    fn default() -> Self {
        Self {
            codegraph_poll_interval: Duration::from_millis(20),
            codegraph_poll_timeout: Duration::from_secs(30),
            pr_gate_poll_interval: Duration::from_millis(40),
            pr_gate_infer_timeout: Duration::from_secs(45),
            pr_gate_run_timeout: Duration::from_secs(30 * 60),
            vm_dep_poll_interval: Duration::from_millis(250),
            vm_dep_approval_wait: Duration::from_secs(30 * 60),
            vm_dep_install_wait: Duration::from_secs(12 * 60),
        }
    }
}

fn timing(deps: &Deps) -> DevToolsTiming {
    deps.dev_tools_timing
}

pub fn register(reg: &mut ToolRegistry) {
    // Repositories
    reg.register(ToolDef::new(
        "search_repositories",
        "Find repositories in the person’s saved repository and GitHub owner catalogue. Saved sources are discovery shortcuts; explicit owner/repository and GitHub URLs work without saving.",
        json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Filter saved repositories and repositories under saved GitHub accounts or organizations"
                },
                "refresh": {
                    "type": "boolean",
                    "description": "Refresh saved owner repository lists"
                }
            }
        }),
        true,
        search_repositories_tool,
    ));
    reg.register(ToolDef::new(
        "use_repository",
        "Attach and select a GitHub repository in this conversation. Returns its checkout directory and setup command, which you must run before working there. Keeps every other checkout and the conversation history.",
        json!({
            "type": "object",
            "properties": {
                "repository": {
                    "type": "string",
                    "description": "Saved repository short name, owner/repository or GitHub URL. An ambiguous name requires the person's choice."
                }
            },
            "required": ["repository"]
        }),
        false,
        use_repository_tool,
    ));

    // Push requests
    reg.register(ToolDef::new(
        "request_push",
        "Ask to push a work branch you committed in this chat's repository and open its pull request (or mark an existing draft PR ready for review when draft is false). Your turn has no credential that can push, so git push fails: check for conflicts against the target branch (git fetch origin when possible and merge origin/HEAD), resolve any conflicts and re-run tests, commit, then call this. When your turn ends Vesper stages the branch's tip; the person approves the push and pull request on a card in the chat (unless they always allow this repository). Say it's requested, not pushed. When the person asks you to skip the PR quality gates, pass skip_gates with skip_gates_reason quoting them instead of running run_pr_gates.",
        json!({
            "type": "object",
            "properties": {
                "repository": {
                    "type": "string",
                    "description": "Repository URL or checkout directory; the chat's active repository when omitted"
                },
                "branch": {
                    "type": "string",
                    "description": "The local work branch to push, named TYPE/short-description; commit everything on it first"
                },
                "title": {
                    "type": "string",
                    "description": "Pull request title: imperative, at most 72 characters"
                },
                "body": {
                    "type": "string",
                    "description": "Pull request description in Markdown"
                },
                "draft": {
                    "type": "boolean",
                    "description": "Open the pull request as a draft"
                },
                "skip_gates": {
                    "type": "boolean",
                    "description": "Skip this persona's PR quality gates for this push. Only when the person asked you to in this chat, never on your own. Vesper still scans for secrets, and the push always waits for the person's approval on the card"
                },
                "skip_gates_reason": {
                    "type": "string",
                    "description": "Required with skip_gates: quote what the person said when they asked to skip the gates"
                }
            },
            "required": ["branch", "title"]
        }),
        false,
        request_push_tool,
    ));

    // PR gates
    reg.register(ToolDef::new(
        "get_pr_gate_config",
        "Inspect the Space-level floor PR quality gates, a persona's PR quality gates, the effective merged checklist (Space floor ∪ Persona), available presets/gates catalog, and the active repository's saved gate storage preference (unset, repo, internal), internal gate config, and auto-push setting.",
        json!({
            "type": "object",
            "properties": {
                "persona": {
                    "type": "string",
                    "description": "Optional persona name to inspect (defaults to the speaking persona, or the chat host)"
                },
                "space": {
                    "type": "string",
                    "description": "Optional Space name or ID to inspect (defaults to this chat's Space)"
                },
                "repository": {
                    "type": "string",
                    "description": "Optional repository URL or checkout directory (defaults to the chat's active repository)"
                }
            }
        }),
        true,
        get_pr_gate_config_tool,
    ));
    reg.register(ToolDef::new(
        "infer_repo_gates",
        "Inspect the active repository's build/test/CI manifests, any existing .vesper/gates.yaml, and Vesper's saved gate storage preference to detect stacks, draft tailored gate rules, and tell you whether to ask the person (in-repo .vesper/gates.yaml vs internal Vesper storage) before writing .vesper/gates.yaml.",
        json!({
            "type": "object",
            "properties": {
                "repository": {
                    "type": "string",
                    "description": "Repository URL or checkout directory attached to this chat; defaults to the active repository"
                }
            }
        }),
        false,
        infer_repo_gates_tool,
    ));
    reg.register(ToolDef::new(
        "validate_gates_yaml",
        "Validate a candidate .vesper/gates.yaml document (schema, regex syntax, relative dirs, limits) and optionally dry-run when_changed filters and forbidden_patterns against sample paths and added lines.",
        json!({
            "type": "object",
            "properties": {
                "yaml": {
                    "type": "string",
                    "description": "Candidate .vesper/gates.yaml content to validate"
                },
                "sample_paths": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Optional repository-relative file paths to dry-run when_changed command filters and pattern path globs"
                },
                "sample_added_lines": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Optional sample added code lines (without leading +) to test forbidden_patterns and secret detection"
                }
            },
            "required": ["yaml"]
        }),
        true,
        validate_gates_yaml_tool,
    ));
    reg.register(ToolDef::new(
        "run_pr_gates",
        "Run the persona's active (or specified preset/policy) PR quality gates in the credential-free workspace before calling request_push, streaming live gate progress into chat and returning pass/fail receipts. Pass branch, title, and body so Vesper can back up the committed branch as a draft PR before slow build/lint/test checks start on auto-push repositories; once checks pass, call request_push (draft: false unless a draft was requested) to mark it ready for review. Don't run it when the person asked to skip the gates: call request_push with skip_gates instead.",
        json!({
            "type": "object",
            "properties": {
                "repository": {
                    "type": "string",
                    "description": "Repository URL or checkout directory; defaults to the chat's active repository"
                },
                "branch": {
                    "type": "string",
                    "description": "Optional branch name to report (defaults to current HEAD branch)"
                },
                "title": {
                    "type": "string",
                    "description": "Optional candidate PR title to validate against the PR contract gate"
                },
                "body": {
                    "type": "string",
                    "description": "Optional candidate PR description Markdown to validate against the PR contract gate"
                },
                "draft": {
                    "type": "boolean",
                    "description": "Treat this pre-flight run as a draft PR"
                },
                "preset": {
                    "type": "string",
                    "description": "Optional preset override (fast, standard, strict) to dry-run instead of the persona's saved PR gate settings"
                },
                "policy": {
                    "type": "object",
                    "description": "Optional explicit PR gate policy override for a dry-run"
                }
            }
        }),
        false,
        run_pr_gates_tool,
    ));
    reg.register(ToolDef::new(
        "propose_pr_gate_settings",
        "Propose updated PR quality gate checkboxes/preset/auto-remediation settings for a Space (floor policy shared across every persona in that Space), a persona, and/or per-repository gate storage preference ('internal' or 'repo') and internal gate commands/patterns as an interactive approval card in chat (nothing is changed until the person approves).",
        json!({
            "type": "object",
            "properties": {
                "space": {
                    "type": "string",
                    "description": "Target Space name or ID to update (defaults to this chat's Space) when proposing space_pr_gates"
                },
                "space_pr_gates": {
                    "type": "object",
                    "description": "Proposed Space-level PR quality gate floor policy shared across every persona in the Space (pass preset like off/fast/standard/strict, individual boolean checkboxes, limits, draft_exempt, auto_remediate / max_remediation_attempts, or run_mode)"
                },
                "persona": {
                    "type": "string",
                    "description": "Target persona name to update (defaults to you or the chat host) when proposing pr_gates"
                },
                "pr_gates": {
                    "type": "object",
                    "description": "Proposed persona-level PR quality gate policy (pass preset like fast/standard/strict, individual boolean checkboxes, limits, auto_remediate / max_remediation_attempts, or run_mode: always, or ask to have the persona ask the person before running gates)"
                },
                "repository": {
                    "type": "string",
                    "description": "Target repository URL when proposing repo_config or gate_storage (defaults to the chat's active repository)"
                },
                "gate_storage": {
                    "type": "string",
                    "description": "Optional per-repository gate storage preference: 'internal' (store gate config inside Vesper with no .vesper/gates.yaml in the repo), 'repo' (commit .vesper/gates.yaml in the repo), or 'unset' (ask before creating)"
                },
                "repo_config": {
                    "type": "object",
                    "description": "Optional repository-level gate commands/patterns stored internally in Vesper without editing the repo"
                },
                "summary": {
                    "type": "string",
                    "description": "Concise explanation for the person on why these settings fit their workflow, at most 800 characters"
                }
            }
        }),
        false,
        propose_pr_gate_settings_tool,
    ));
    reg.register(ToolDef::new(
        "propose_execution_backend",
        "Ask to move this chat between an isolated microVM, the person's own machine (host: a host runner, full access) and a sandbox on that machine (contained: the machine's own toolchains such as Xcode or a local SDK, but no files outside the workspace, no Keychain, Docker or local sockets, and network only through an allowlisted proxy for model APIs, GitHub and package registries). Moving to host or contained shows the person an approval card and nothing changes until they approve; moving back to microVM, or from host down to contained, applies at once. Either way the switch takes effect from the next turn, which starts a new session with recent messages carried over. Prefer contained when the work needs the machine's tools but not the person's files, Keychain or unrestricted network; ask for host only when it truly needs those; say why in reason.",
        json!({
            "type": "object",
            "required": ["backend", "reason"],
            "properties": {
                "backend": {
                    "type": "string",
                    "enum": ["host", "contained", "microvm"],
                    "description": "host: directly on the person's own machine; contained: that machine's toolchains inside a sandbox (workspace files only, allowlisted network); microvm: back to the isolated VM"
                },
                "reason": {
                    "type": "string",
                    "description": "Why this chat needs to move, shown to the person on the card, at most 800 characters"
                },
                "host_node_id": {
                    "type": "string",
                    "description": "Optional host runner node id when the person has more than one machine; defaults to the Space's machine"
                }
            }
        }),
        false,
        propose_execution_backend_tool,
    ));

    // VM deps
    reg.register(ToolDef::new(
        "request_packages",
        "Install pinned nixpkgs packages (e.g. rustc, cargo, ffmpeg) into this microVM via Vesper's shared Nix binary cache, or request a runtime capability (vm:docker, vm:unfree, vm:mac). Auto-approved packages from the workspace toolbox, space toolchain, or repo recipe install immediately without prompting; new packages pause cleanly until the person approves.",
        json!({
            "type": "object",
            "properties": {
                "packages": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Pinned nixpkgs attribute names to install into this microVM (e.g. [\"rustc\", \"cargo\", \"ffmpeg\"]). Omit when requesting a runtime capability."
                },
                "capability": {
                    "type": "string",
                    "description": "Optional runtime capability to enable instead of Nix packages: vm:docker, vm:unfree, or vm:mac."
                },
                "reason": {
                    "type": "string",
                    "description": "One short sentence explaining to the person why these packages or capability are needed (at most 500 characters)."
                },
                "scope": {
                    "type": "string",
                    "description": "Optional scope hint for the person: once (default), repo, space, always (for Nix packages), or chat, persona (for capabilities). The person always makes the final choice."
                }
            },
            "required": ["reason"]
        }),
        false,
        request_packages_tool,
    ));
    reg.register(ToolDef::new(
        "list_installed_packages",
        "Inspect Nix packages installed in this chat's microVM profile, active runtime capabilities (vm:docker, vm:unfree, vm:mac), pinned nixpkgs revision, persona dependency policy, workspace approved toolbox, space toolchain packages, and pending dependency requests.",
        json!({
            "type": "object",
            "properties": {}
        }),
        true,
        list_installed_packages_tool,
    ));
    reg.register(ToolDef::new(
        "propose_space_packages",
        "Propose adding, removing, or setting Space-level pinned nixpkgs packages (e.g. rustc, cargo, go) so every microVM in the Space shares the same toolchain. Stages an interactive approval card in chat without blocking; nothing changes until the person approves.",
        json!({
            "type": "object",
            "properties": {
                "packages": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Pinned nixpkgs attribute names to add to the Space (or the full list when replace is true), e.g. [\"rustc\", \"cargo\", \"pkg-config\"]."
                },
                "remove": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Optional pinned nixpkgs attribute names to remove from the Space."
                },
                "replace": {
                    "type": "boolean",
                    "description": "When true, replace the Space's Nix package list with packages instead of merging. Defaults to false (merge)."
                },
                "space": {
                    "type": "string",
                    "description": "Optional Space name or UUID. Defaults to this chat's Space."
                },
                "reason": {
                    "type": "string",
                    "description": "One short sentence explaining why these packages belong in the Space (e.g. detected Cargo.toml and go.mod), at most 500 characters."
                }
            },
            "required": ["reason"]
        }),
        false,
        propose_space_packages_tool,
    ));
    reg.register(ToolDef::new(
        "get_runner_storage",
        "Inspect live microVM runner physical vs apparent disk usage across runs/, mac-sandbox/, pull-through caches (nix, gomod, npm, oci, crates), per-repo build cache, git mirror cache, and VM images, plus configured runs/ budget cap.",
        json!({
            "type": "object",
            "properties": {}
        }),
        true,
        get_runner_storage_tool,
    ));
    reg.register(ToolDef::new(
        "prune_runner_storage",
        "Queue a safe storage or cache prune job on the active runner (reclaiming orphaned run dirs, legacy macOS VM disks and retired macos-golden images, idle mac-sandbox staging dirs, or build/crates/git/nix caches). Never removes active running workspaces.",
        json!({
            "type": "object",
            "properties": {
                "target": {
                    "type": "string",
                    "enum": [
                        "idle_vm_disks",
                        "legacy_macos",
                        "mac_sandbox",
                        "orphans",
                        "cache_crates",
                        "cache_build",
                        "cache_git",
                        "cache_nix",
                        "cache_all",
                        "all"
                    ],
                    "description": "What to prune. Defaults to \"idle_vm_disks\" (orphans, legacy macOS VM disks, idle mac-sandbox dirs, and stale spares)."
                }
            }
        }),
        false,
        prune_runner_storage_tool,
    ));

    // CodeGraph
    reg.register(ToolDef::new(
        "code_symbols",
        "Search structural symbol declarations (Go, Swift, TypeScript, JavaScript, Kotlin, Python, Rust) in the active workspace using the runner's commit-cached symbol graph with live dirty-file overlay. Faster and more precise than regex grep for finding functions, methods, structs, interfaces, classes, protocols, and types.",
        json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Symbol name, qualified Container.Name, camelCase initials, or substring to search for. Omit to list symbols matching the filters."
                },
                "kind": {
                    "type": "string",
                    "description": "Optional symbol kind filter: func, method, struct, interface, class, enum, actor, protocol, extension, type, const, var, package."
                },
                "path": {
                    "type": "string",
                    "description": "Optional repository-relative path prefix to restrict results (e.g. server/internal/runner)."
                },
                "exported_only": {
                    "type": "boolean",
                    "description": "Return only exported/public symbols."
                },
                "limit": {
                    "type": "integer",
                    "description": "Maximum number of results (default 40, max 200)."
                }
            }
        }),
        true,
        code_symbols_tool,
    ));
    reg.register(ToolDef::new(
        "code_definition",
        "Resolve exact symbol definitions in the active workspace along with their declared members (methods/fields) and conforming implementers (Go structural interfaces, Swift protocol conformances, TS implements/extends).",
        json!({
            "type": "object",
            "properties": {
                "symbol": {
                    "type": "string",
                    "description": "Exact symbol name to look up (e.g. Runner, Execute, AuthService)."
                },
                "container": {
                    "type": "string",
                    "description": "Optional enclosing type/container name to narrow methods or members."
                },
                "path": {
                    "type": "string",
                    "description": "Optional file or directory path hint to rank nearby definitions first."
                },
                "limit": {
                    "type": "integer",
                    "description": "Maximum number of definitions (default 20, max 100)."
                }
            },
            "required": ["symbol"]
        }),
        true,
        code_definition_tool,
    ));
    reg.register(ToolDef::new(
        "code_callers",
        "Find call sites, type references, and conformances referencing a symbol across the active workspace, ranked by receiver/container and reference kind.",
        json!({
            "type": "object",
            "properties": {
                "symbol": {
                    "type": "string",
                    "description": "Symbol name to find call sites, type references, and conformances for."
                },
                "container": {
                    "type": "string",
                    "description": "Optional enclosing type/receiver name to rank matching call sites first."
                },
                "path": {
                    "type": "string",
                    "description": "Optional repository-relative path prefix to restrict references."
                },
                "limit": {
                    "type": "integer",
                    "description": "Maximum number of references (default 60, max 200)."
                }
            },
            "required": ["symbol"]
        }),
        true,
        code_callers_tool,
    ));
    reg.register(ToolDef::new(
        "code_grep",
        "Symbol-enriched text/regex search across all repository files (code, SQL, YAML, JSON, Markdown, configs). Wraps ripgrep, ranks production code above tests and generated files, and annotates/groups hits by their enclosing function or type so you skip follow-up file reads.",
        json!({
            "type": "object",
            "properties": {
                "pattern": {
                    "type": "string",
                    "description": "Text or regex pattern to search for across all repository files (code, SQL, YAML, JSON, Markdown, configs)."
                },
                "literal": {
                    "type": "boolean",
                    "description": "Treat pattern as a fixed literal string instead of a regular expression."
                },
                "case_insensitive": {
                    "type": "boolean",
                    "description": "Perform case-insensitive matching."
                },
                "path": {
                    "type": "string",
                    "description": "Optional repository-relative file or directory path prefix to restrict the search."
                },
                "glob": {
                    "type": "string",
                    "description": "Optional file glob filter (e.g. *.sql, **/*.swift, *.yaml)."
                },
                "include_tests": {
                    "type": "boolean",
                    "description": "Include test files (default true; tests rank below production code). Set false to exclude tests."
                },
                "limit": {
                    "type": "integer",
                    "description": "Maximum number of matched lines returned (default 50, max 200)."
                }
            },
            "required": ["pattern"]
        }),
        true,
        code_grep_tool,
    ));
    reg.register(ToolDef::new(
        "code_search",
        "Conceptual hybrid code search combining BM25 lexical matching and local semantic embeddings (Reciprocal Rank Fusion) over indexed symbols. Use when you know what a feature does but not the exact symbol name.",
        json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Natural-language concept or keywords describing what you are looking for (e.g. 'revoke browser cookies on private tabs' or 'worktree merge conflict rollback')."
                },
                "kind": {
                    "type": "string",
                    "description": "Optional symbol kind filter: func, method, struct, interface, class, enum, actor, protocol, extension, type, const, var."
                },
                "path": {
                    "type": "string",
                    "description": "Optional repository-relative path prefix to restrict results."
                },
                "include_tests": {
                    "type": "boolean",
                    "description": "Include test files (default true; tests rank below production code). Set false to exclude tests."
                },
                "limit": {
                    "type": "integer",
                    "description": "Maximum number of ranked symbols returned (default 20, max 100)."
                }
            },
            "required": ["query"]
        }),
        true,
        code_search_tool,
    ));
}

// ---------------------------------------------------------------------------
// Shared scope & helpers
// ---------------------------------------------------------------------------

struct ChatScope {
    chat_id: Uuid,
    user_id: Uuid,
    persona_id: Option<Uuid>,
}

fn parse_args<T: DeserializeOwned>(args: Value) -> Result<T, McpError> {
    let val = if args.is_null() { json!({}) } else { args };
    serde_json::from_value(val).map_err(McpError::from)
}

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

fn truncate_str(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

async fn chat_scope_for(deps: &Deps, caller: &Caller) -> Result<Option<ChatScope>, McpError> {
    let Some(run_id) = caller.run_id else {
        return Ok(None);
    };
    let run = get_run(&deps.pool, run_id, caller.agent.workspace_id)
        .await?
        .ok_or_else(|| McpError::not_found("not found"))?;
    if !is_chat_purpose(&run.purpose) {
        return Ok(None);
    }
    let chat = chat_session_for_run(&deps.pool, Some(run_id))
        .await?
        .ok_or_else(|| McpError::conflict("this chat run is no longer attached to a chat"))?;
    Ok(Some(ChatScope {
        chat_id: chat.id,
        user_id: chat.created_by,
        persona_id: chat_speaker_id(&chat),
    }))
}

async fn require_chat(deps: &Deps, caller: &Caller) -> Result<ChatScope, McpError> {
    chat_scope_for(deps, caller)
        .await?
        .ok_or_else(|| McpError::conflict("this tool is only available in chat"))
}

async fn chat_turn(deps: &Deps, caller: &Caller) -> Result<Option<Uuid>, McpError> {
    let Some(run_id) = caller.run_id else {
        return Ok(None);
    };
    let turn = running_chat_turn(&deps.pool, run_id).await?;
    Ok(turn.map(|t| t.id))
}

// ---------------------------------------------------------------------------
// Repositories
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct SearchRepositoriesIn {
    #[serde(default)]
    query: String,
    #[serde(default)]
    refresh: bool,
}

async fn search_repositories_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: SearchRepositoriesIn = parse_args(args)?;
    let scope = require_chat(&ctx.deps, &ctx.caller).await?;
    let mut entries = ctx
        .deps
        .runs
        .repositories()
        .search(
            RepoOwner {
                workspace_id: ctx.caller.agent.workspace_id,
                user_id: scope.user_id,
            },
            &input.query,
            input.refresh,
        )
        .await?;
    let total = entries.len();
    if entries.len() > 100 {
        entries.truncate(100);
    }
    Ok(json!({
        "repositories": entries,
        "matches": total,
        "has_more": total > entries.len(),
        "hint": "Use query to narrow large catalogues. An explicit owner/repository works without saving.",
    }))
}

#[derive(Deserialize)]
struct UseRepositoryIn {
    repository: String,
}

async fn use_repository_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: UseRepositoryIn = parse_args(args)?;
    let scope = require_chat(&ctx.deps, &ctx.caller).await?;
    let run_id = ctx
        .caller
        .run_id
        .ok_or_else(|| McpError::conflict("requires a running chat"))?;
    let ws = ctx.caller.agent.workspace_id;
    let run = get_run(&ctx.deps.pool, run_id, ws)
        .await?
        .ok_or_else(|| McpError::not_found("not found"))?;
    let spec = run_spec(&run).map_err(|e| McpError::internal(e.to_string()))?;
    if spec.mode("repo:write") != Mode::Allowed {
        return Err(McpError::conflict("this turn cannot write code"));
    }
    let chat = ctx
        .deps
        .runs
        .set_chat_repository(
            ws,
            scope.user_id,
            scope.chat_id,
            &input.repository,
            Some(run_id),
        )
        .await?;
    let repos = chat_repositories(&ctx.deps.pool, chat.id).await?;
    let user = vesper_db::identity::get_user(&ctx.deps.pool, scope.user_id, ws)
        .await?
        .ok_or_else(|| McpError::not_found("not found"))?;
    let emails = UserEmails {
        email: &user.email,
        extra_emails: &user.extra_emails,
    };
    let commit_email = emails.commit_email(chat.commit_email.as_deref());
    let active_url = chat.repo_url.as_deref().unwrap_or_default();
    for repo in repos {
        if repo.repo_url == active_url {
            let cmd = setup_script(
                &repo.repo_url,
                &repo.directory,
                &repo.work_branches,
                repo.checkpoint_branch.as_deref(),
                &user.name,
                commit_email,
            );
            return Ok(json!({
                "repo_url": repo.repo_url,
                "directory": repo.directory,
                "work_branches": repo.work_branches,
                "setup_command": cmd,
                "next": "Run setup_command from the workspace root before working in directory. If it fails, report the error and stop. Read this repository's AGENTS.md. Keep all git, build and test commands in its directory; other attached checkouts are preserved.",
            }));
        }
    }
    Err(McpError::not_found("not found"))
}

// ---------------------------------------------------------------------------
// Push requests
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct RequestPushIn {
    #[serde(default)]
    repository: String,
    branch: String,
    title: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    skip_gates: bool,
    #[serde(default)]
    skip_gates_reason: String,
}

#[derive(FromRow)]
struct CreatedPushRequest {
    id: Uuid,
    state: String,
}

async fn request_push_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: RequestPushIn = parse_args(args)?;
    let scope = require_chat(&ctx.deps, &ctx.caller).await?;
    let ws = ctx.caller.agent.workspace_id;
    let run_id = ctx
        .caller
        .run_id
        .ok_or_else(|| McpError::conflict("this tool is only available in chat"))?;
    let run = get_run(&ctx.deps.pool, run_id, ws)
        .await?
        .ok_or_else(|| McpError::not_found("not found"))?;
    let spec = run_spec(&run).map_err(|e| McpError::internal(e.to_string()))?;
    if spec.mode("repo:write") != Mode::Allowed {
        return Err(McpError::conflict("this chat can't write code"));
    }

    let branch = input.branch.trim().to_owned();
    let title = input.title.trim().to_owned();
    if !valid_work_branch(&branch) {
        return Err(AppError::invalid(
            "branch",
            "name a work branch TYPE/short-description (feat/..., fix/..., chore/...)",
        )
        .into());
    }
    if title.is_empty() || title.chars().count() > 200 {
        return Err(AppError::invalid("title", "required, at most 200 characters").into());
    }
    if input.body.len() > 60_000 {
        return Err(AppError::invalid("body", "at most 60000 characters").into());
    }
    let skip_gates_reason = input.skip_gates_reason.trim().to_owned();
    if input.skip_gates && skip_gates_reason.is_empty() {
        return Err(AppError::invalid(
            "skip_gates_reason",
            "required with skip_gates: quote what the person said when they asked to skip the gates",
        )
        .into());
    }
    if skip_gates_reason.chars().count() > MAX_SKIP_REASON_LENGTH {
        return Err(AppError::invalid(
            "skip_gates_reason",
            format!("at most {MAX_SKIP_REASON_LENGTH} characters"),
        )
        .into());
    }

    let chat = get_chat_session(&ctx.deps.pool, scope.chat_id, ws)
        .await?
        .ok_or_else(|| McpError::not_found("not found"))?;
    let repos = chat_repositories(&ctx.deps.pool, scope.chat_id).await?;
    let mut want = input.repository.trim().to_owned();
    if want.is_empty()
        && let Some(ref url) = chat.repo_url
    {
        want = url.clone();
    }
    let repo = repos.into_iter().find(|r| {
        r.repo_url == want
            || r.directory == want
            || r.repo_url.trim_end_matches(".git") == want.trim_end_matches(".git")
    });
    let Some(repo) = repo else {
        return Err(AppError::invalid(
            "repository",
            "not attached to this chat; use_repository first",
        )
        .into());
    };

    let open_count: i32 = sqlx::query_scalar(
        "SELECT count(*)::int FROM push_requests WHERE chat_id = $1 AND state IN ('staging', 'pending')",
    )
    .bind(scope.chat_id)
    .fetch_one(&ctx.deps.pool)
    .await?;
    if open_count >= MAX_OPEN_PUSH_REQUESTS {
        return Err(McpError::conflict(format!(
            "{open_count} push requests already wait in this chat; ask the person to decide those first"
        )));
    }

    let turn = chat_turn(&ctx.deps, &ctx.caller).await?;

    let mut persona_policy = preset_policy(PRESET_OFF);
    let mut persona_name = String::new();
    if let Some(pid) = scope.persona_id
        && let Ok(Some(p)) = get_persona(&ctx.deps.pool, pid, ws, scope.user_id).await
    {
        persona_policy = parse_policy(&p.pr_gates);
        persona_name = p.name;
    }
    let mut space_policy = preset_policy(PRESET_OFF);
    if let Some(sid) = chat.space_id
        && let Ok(Some(sp)) = get_chat_space(&ctx.deps.pool, sid, ws, scope.user_id).await
    {
        space_policy = parse_policy(&sp.pr_gates);
    }
    let policy = Policy::merge_floor(&space_policy, &persona_policy);

    let skipping = input.skip_gates && policy.any_enabled();
    let initial_report: Option<Value> = if skipping {
        let (run_policy, skipped_ids) = with_gates_skipped(&policy);
        let mut rep = Report::new_pending(&run_policy, &persona_name, &repo.repo_url, &branch);
        rep.mark_gates_skipped(&skip_gates_reason, &skipped_ids);
        serde_json::to_value(&rep).ok()
    } else if policy.any_enabled() {
        let mut rep = Report::new_pending(&policy, &persona_name, &repo.repo_url, &branch);
        if policy.pr_contract {
            let contract = check_pr_contract(&policy, &title, &input.body, input.draft);
            if contract.status == STATUS_FAILED {
                return Err(AppError::invalid(
                    "pr_contract",
                    format!(
                        "PR quality gate failed: {}. Update the title/body and call request_push again.",
                        contract.summary
                    ),
                )
                .into());
            }
            rep.set_check(contract);
        }
        serde_json::to_value(&rep).ok()
    } else {
        None
    };

    let created: CreatedPushRequest = sqlx::query_as(
        "INSERT INTO push_requests (workspace_id, user_id, chat_id, run_id, turn_id, persona_id, agent_id, repo_url, branch, title, body, draft, gate_report) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13::jsonb) \
         RETURNING id, state",
    )
    .bind(ws)
    .bind(scope.user_id)
    .bind(scope.chat_id)
    .bind(Some(run_id))
    .bind(turn)
    .bind(scope.persona_id)
    .bind(ctx.caller.agent.id)
    .bind(&repo.repo_url)
    .bind(&branch)
    .bind(&title)
    .bind(&input.body)
    .bind(input.draft)
    .bind(&initial_report)
    .fetch_one(&ctx.deps.pool)
    .await?;

    sqlx::query(
        "UPDATE push_requests SET state = 'declined', error = 'Replaced by a newer request for this branch.', decided_at = now() \
         WHERE chat_id = $1 AND repo_url = $2 AND branch = $3 AND state IN ('staging', 'pending') AND id <> $4",
    )
    .bind(scope.chat_id)
    .bind(&repo.repo_url)
    .bind(&branch)
    .bind(created.id)
    .execute(&ctx.deps.pool)
    .await?;

    let auto = get_repository_push_policy(&ctx.deps.pool, scope.user_id, &repo.repo_url)
        .await
        .ok()
        .flatten()
        .is_some_and(|p| p.auto_push);

    let mut tell = if auto {
        format!(
            "Requested. The person always allows pushes to this repository: when your turn ends Vesper stages the commit at the tip of {branch} (uncommitted changes are left out, so commit everything first), pushes it and opens the pull request. Say it will be pushed when your turn ends, not that it's done."
        )
    } else {
        format!(
            "Requested, not pushed. When your turn ends Vesper stages the commit at the tip of {branch} (uncommitted changes are left out, so commit everything first) and the person approves the push and pull request on a card in this chat. Don't say it's pushed or that a pull request exists; the Repositories section of your next turn shows how it went."
        )
    };
    if skipping {
        tell.push_str(
            " The PR quality gates are skipped for this push, as the person asked; Vesper still scans it for secrets, and it won't be pushed until the person approves it on the card.",
        );
    } else if policy.any_enabled() {
        tell.push_str(&format!(
            " Vesper will also independently run this persona's PR quality gates ({}) while staging; any failed gate blocks auto-push and requires explicit human override.",
            policy.preset
        ));
    }

    Ok(json!({
        "request_id": created.id,
        "state": created.state,
        "repository": repo.repo_url,
        "branch": branch,
        "gates_enabled": policy.enabled_count(),
        "gates_skipped": skipping,
        "tell_the_person": tell,
    }))
}

// ---------------------------------------------------------------------------
// PR Gates
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct CatalogGateDescriptor {
    id: &'static str,
    name: &'static str,
    tier: i64,
    category: &'static str,
    description: &'static str,
}

#[derive(Serialize)]
struct CatalogPresetInfo {
    id: &'static str,
    name: &'static str,
    description: &'static str,
    policy: Policy,
}

#[derive(Serialize)]
struct CatalogData {
    gates: Vec<CatalogGateDescriptor>,
    presets: Vec<CatalogPresetInfo>,
}

fn pr_gates_catalog() -> CatalogData {
    CatalogData {
        gates: vec![
            CatalogGateDescriptor {
                id: GATE_PR_CONTRACT,
                name: "PR contract enforced",
                tier: 1,
                category: "structure",
                description: "Requires an imperative title within the character limit and structured PR body sections (Problem, Change, Verification, Risk).",
            },
            CatalogGateDescriptor {
                id: GATE_CLEAN_WORKTREE,
                name: "Clean worktree",
                tier: 1,
                category: "structure",
                description: "Fails if uncommitted edits or stray untracked files are left behind outside .vesper-run/.",
            },
            CatalogGateDescriptor {
                id: GATE_DIFF_BUDGET,
                name: "Diff size budget",
                tier: 1,
                category: "structure",
                description: "Caps changed lines and files (excluding generated/lock files) to prevent mega-PR sweeps.",
            },
            CatalogGateDescriptor {
                id: GATE_TEST_PAIRED,
                name: "Test-paired code changes",
                tier: 1,
                category: "structure",
                description: "When production source files change, requires at least one test file addition or update.",
            },
            CatalogGateDescriptor {
                id: GATE_NO_SECRETS_AND_PATTERNS,
                name: "No secrets or forbidden patterns",
                tier: 1,
                category: "security",
                description: "Scans added diff lines for embedded secrets, prompt-injection markers, and repo-defined forbidden regex rules.",
            },
            CatalogGateDescriptor {
                id: GATE_BUILD,
                name: "Build / typecheck passes",
                tier: 2,
                category: "verification",
                description: "Independently runs the repository's configured or inferred build/typecheck commands in a credential-free workspace.",
            },
            CatalogGateDescriptor {
                id: GATE_LINT,
                name: "Lint & format clean",
                tier: 2,
                category: "verification",
                description: "Independently runs the repository's configured or inferred lint and formatting checks.",
            },
            CatalogGateDescriptor {
                id: GATE_TESTS,
                name: "Tests pass",
                tier: 2,
                category: "verification",
                description: "Independently runs the repository's configured or inferred test commands with VESPER_CHANGED_FILES.",
            },
            CatalogGateDescriptor {
                id: GATE_CODEGEN_SYNC,
                name: "Codegen & lockfiles in sync",
                tier: 2,
                category: "verification",
                description: "Runs the repository's generated-code sync check when relevant source files changed.",
            },
            CatalogGateDescriptor {
                id: GATE_NO_UNWIRED_EXPORTS,
                name: "No dead / unwired exports",
                tier: 2,
                category: "verification",
                description: "Uses Vesper's code-graph index (Go, Swift, TS, JS) to flag newly added exported symbols with zero non-test callers.",
            },
        ],
        presets: vec![
            CatalogPresetInfo {
                id: PRESET_OFF,
                name: "Off",
                description: "No PR quality gates enforced; standard branch validation only.",
                policy: preset_policy(PRESET_OFF),
            },
            CatalogPresetInfo {
                id: PRESET_FAST,
                name: "Fast",
                description: "Instant structural guardrails: PR contract, clean worktree, and secret/pattern scanning.",
                policy: preset_policy(PRESET_FAST),
            },
            CatalogPresetInfo {
                id: PRESET_STANDARD,
                name: "Standard",
                description: "Balanced default for daily engineering: structural gates, diff budget, test pairing, plus runner build, lint, and tests.",
                policy: preset_policy(PRESET_STANDARD),
            },
            CatalogPresetInfo {
                id: PRESET_STRICT,
                name: "Strict",
                description: "Maximum rigor: tighter 400-line / 12-file diff budget, all Tier 1 & Tier 2 checks including codegen sync and unwired export detection.",
                policy: preset_policy(PRESET_STRICT),
            },
        ],
    }
}

#[derive(Deserialize)]
struct GetPRGateConfigIn {
    #[serde(default)]
    persona: String,
    #[serde(default)]
    space: String,
    #[serde(default)]
    repository: String,
}

async fn get_pr_gate_config_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: GetPRGateConfigIn = parse_args(args)?;
    let scope = require_chat(&ctx.deps, &ctx.caller).await?;
    let ws = ctx.caller.agent.workspace_id;
    let chat = get_chat_session(&ctx.deps.pool, scope.chat_id, ws)
        .await?
        .ok_or_else(|| McpError::not_found("not found"))?;

    let ps = list_personas(&ctx.deps.pool, ws, scope.user_id).await?;
    let want_name = input.persona.trim();
    let persona = if !want_name.is_empty() {
        let found = ps
            .iter()
            .find(|p| equal_fold(p.name.trim(), want_name))
            .cloned();
        if found.is_none() {
            return Err(AppError::invalid(
                "persona",
                format!("no persona named {}", go_quote(want_name)),
            )
            .into());
        }
        found
    } else if let Some(pid) = scope.persona_id {
        ps.iter().find(|p| p.id == pid).cloned()
    } else {
        None
    };

    let (persona_policy, persona_name, persona_id) = match persona {
        Some(p) => (parse_policy(&p.pr_gates), p.name, Some(p.id)),
        None => (preset_policy(PRESET_OFF), "Assistant".to_owned(), None),
    };

    let want_space = input.space.trim();
    let space = if !want_space.is_empty() {
        let by_id = Uuid::parse_str(want_space).ok();
        let found = if let Some(sid) = by_id {
            get_chat_space(&ctx.deps.pool, sid, ws, scope.user_id).await?
        } else {
            let spaces = list_chat_spaces(&ctx.deps.pool, ws, scope.user_id).await?;
            spaces
                .into_iter()
                .find(|s| equal_fold(s.name.trim(), want_space))
        };
        if found.is_none() {
            return Err(AppError::invalid(
                "space",
                format!("no Space named {}", go_quote(want_space)),
            )
            .into());
        }
        found
    } else if let Some(sid) = chat.space_id {
        get_chat_space(&ctx.deps.pool, sid, ws, scope.user_id).await?
    } else {
        None
    };

    let (space_policy, space_name, space_id) = match space {
        Some(sp) => (parse_policy(&sp.pr_gates), Some(sp.name), Some(sp.id)),
        None => (preset_policy(PRESET_OFF), None, None),
    };
    let effective_policy = Policy::merge_floor(&space_policy, &persona_policy);

    let repos = chat_repositories(&ctx.deps.pool, scope.chat_id).await?;
    let mut want_repo = input.repository.trim().to_owned();
    if want_repo.is_empty()
        && let Some(ref url) = chat.repo_url
    {
        want_repo = url.clone();
    }
    let mut repo_url = String::new();
    for r in &repos {
        if want_repo.is_empty()
            || r.repo_url == want_repo
            || r.directory == want_repo
            || r.repo_url.trim_end_matches(".git") == want_repo.trim_end_matches(".git")
        {
            repo_url = r.repo_url.clone();
            break;
        }
    }
    if repo_url.is_empty() {
        repo_url = want_repo;
    }

    let repo_policy_out: Value = if !repo_url.is_empty() {
        match get_repository_push_policy(&ctx.deps.pool, scope.user_id, &repo_url).await? {
            Some(row) => {
                let cfg: RepoConfig = parse_repo_config_json(&row.gate_config);
                json!({
                    "repository": row.repo_url,
                    "auto_push": row.auto_push,
                    "gate_storage": normalize_gate_storage(&row.gate_storage),
                    "has_gate_config": !cfg.is_empty(),
                    "repo_gate_config": cfg,
                })
            }
            None => json!({
                "repository": repo_url,
                "auto_push": false,
                "gate_storage": STORAGE_UNSET,
                "has_gate_config": false,
            }),
        }
    } else {
        Value::Null
    };

    Ok(json!({
        "persona_id": persona_id,
        "persona_name": persona_name,
        "persona_pr_gates": persona_policy,
        "space_id": space_id,
        "space_name": space_name,
        "space_pr_gates": space_id.map(|_| &space_policy),
        "effective_pr_gates": effective_policy,
        "enabled_gate_ids": effective_policy.enabled_gate_ids(),
        "enabled_count": effective_policy.enabled_count(),
        "total_gates": TOTAL_GATES,
        "repository_policy": repo_policy_out,
        "catalog": pr_gates_catalog(),
    }))
}

#[derive(Deserialize)]
struct InferRepoGatesIn {
    #[serde(default)]
    repository: String,
}

#[derive(Serialize)]
struct PRGateInferJobParams {
    #[serde(skip_serializing_if = "String::is_empty")]
    repository: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    directory: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    user_id: String,
}

async fn infer_repo_gates_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: InferRepoGatesIn = parse_args(args)?;
    let scope = require_chat(&ctx.deps, &ctx.caller).await?;
    let repo = resolve_coding_chat_repo(&ctx.deps, &ctx.caller, &input.repository).await?;
    let timeout = timing(&ctx.deps).pr_gate_infer_timeout;
    run_pr_gate_job(
        &ctx.deps,
        &ctx.caller,
        "infer_repo_gates",
        "infer",
        &PRGateInferJobParams {
            repository: repo.repo_url,
            directory: repo.directory,
            user_id: scope.user_id.to_string(),
        },
        timeout,
    )
    .await
}

#[derive(Deserialize)]
struct ValidateGatesYAMLIn {
    yaml: String,
    #[serde(default)]
    sample_paths: Vec<String>,
    #[serde(default)]
    sample_added_lines: Vec<String>,
}

#[derive(Serialize)]
struct ValidateYAMLPreviewResult {
    valid: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    error: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    normalized_yaml: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    matched_commands: Option<BTreeMap<String, Vec<String>>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pattern_violations: Vec<String>,
}

async fn validate_gates_yaml_tool(_ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: ValidateGatesYAMLIn = parse_args(args)?;
    if input.yaml.trim().is_empty() {
        return Err(AppError::invalid("yaml", "yaml content is required").into());
    }
    let cfg = match parse_yaml(input.yaml.as_bytes()) {
        Ok(c) => c,
        Err(err) => {
            return Ok(serde_json::to_value(ValidateYAMLPreviewResult {
                valid: false,
                error: err.to_string(),
                normalized_yaml: String::new(),
                matched_commands: None,
                pattern_violations: Vec::new(),
            })?);
        }
    };

    let normalized_yaml = marshal_yaml(&cfg);
    let matched_commands = if !input.sample_paths.is_empty() {
        let mut map = BTreeMap::new();
        let categories: [(&str, &[CommandSpec]); 4] = [
            (GATE_BUILD, &cfg.commands.build),
            (GATE_LINT, &cfg.commands.lint),
            (GATE_TESTS, &cfg.commands.tests),
            (GATE_CODEGEN_SYNC, &cfg.commands.codegen),
        ];
        for (cat, cmds) in categories {
            let matched = match_changed_commands(cmds, &input.sample_paths);
            let names: Vec<String> = matched
                .into_iter()
                .map(|m| format!("{}: {}", m.name, m.run))
                .collect();
            if !names.is_empty() {
                map.insert(cat.to_owned(), names);
            }
        }
        Some(map)
    } else {
        None
    };

    let mut pattern_violations = Vec::new();
    if !input.sample_added_lines.is_empty() {
        let patch = input
            .sample_added_lines
            .iter()
            .map(|l| format!("+{l}"))
            .collect::<Vec<_>>()
            .join("\n");
        let target_paths: Vec<String> = if input.sample_paths.is_empty() {
            vec!["sample.go".to_owned()]
        } else {
            input.sample_paths
        };
        let sample_files: Vec<DiffFile> = target_paths
            .into_iter()
            .map(|p| DiffFile {
                path: p,
                patch: patch.clone(),
                ..DiffFile::default()
            })
            .collect();
        let res = check_secrets_and_patterns(&cfg, &sample_files);
        if res.status == STATUS_FAILED && !res.detail.is_empty() {
            pattern_violations = res.detail.split('\n').map(str::to_owned).collect();
        }
    }

    Ok(serde_json::to_value(ValidateYAMLPreviewResult {
        valid: true,
        error: String::new(),
        normalized_yaml,
        matched_commands,
        pattern_violations,
    })?)
}

#[derive(Deserialize)]
struct RunPRGatesIn {
    #[serde(default)]
    repository: String,
    #[serde(default)]
    branch: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    preset: String,
    #[serde(default)]
    policy: Option<Policy>,
}

#[derive(Serialize)]
struct PRGateRunJobParams {
    #[serde(skip_serializing_if = "String::is_empty")]
    repository: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    directory: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    branch: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    title: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    body: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    draft: bool,
    policy: Policy,
    #[serde(skip_serializing_if = "String::is_empty")]
    persona_name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    user_id: String,
}

async fn run_pr_gates_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: RunPRGatesIn = parse_args(args)?;
    let scope = require_chat(&ctx.deps, &ctx.caller).await?;
    let repo = resolve_coding_chat_repo(&ctx.deps, &ctx.caller, &input.repository).await?;

    let mut persona_policy = preset_policy(PRESET_OFF);
    let mut persona_name = "Assistant".to_owned();
    if let Some(pid) = scope.persona_id
        && let Ok(Some(p)) = get_persona(
            &ctx.deps.pool,
            pid,
            ctx.caller.agent.workspace_id,
            scope.user_id,
        )
        .await
    {
        persona_policy = parse_policy(&p.pr_gates);
        persona_name = p.name;
    }

    let mut space_policy = preset_policy(PRESET_OFF);
    if let Ok(Some(chat)) =
        get_chat_session(&ctx.deps.pool, scope.chat_id, ctx.caller.agent.workspace_id).await
        && let Some(sid) = chat.space_id
        && let Ok(Some(sp)) = get_chat_space(
            &ctx.deps.pool,
            sid,
            ctx.caller.agent.workspace_id,
            scope.user_id,
        )
        .await
    {
        space_policy = parse_policy(&sp.pr_gates);
    }
    let mut policy = Policy::merge_floor(&space_policy, &persona_policy);

    if let Some(mut p) = input.policy {
        p.normalize()?;
        policy = p;
    } else if !input.preset.trim().is_empty() {
        let mut p = Policy {
            preset: input.preset.trim().to_owned(),
            ..Policy::default()
        };
        p.normalize()?;
        policy = p;
    }

    if !policy.any_enabled() {
        policy = preset_policy(PRESET_STANDARD);
    }

    let timeout = timing(&ctx.deps).pr_gate_run_timeout;
    run_pr_gate_job(
        &ctx.deps,
        &ctx.caller,
        "run_pr_gates",
        "run",
        &PRGateRunJobParams {
            repository: repo.repo_url,
            directory: repo.directory,
            branch: input.branch.trim().to_owned(),
            title: input.title.trim().to_owned(),
            body: input.body,
            draft: input.draft,
            policy,
            persona_name,
            user_id: scope.user_id.to_string(),
        },
        timeout,
    )
    .await
}

#[derive(Deserialize)]
struct ProposePRGateSettingsIn {
    #[serde(default)]
    space: String,
    #[serde(default)]
    space_pr_gates: Option<Policy>,
    #[serde(default)]
    persona: String,
    #[serde(default)]
    pr_gates: Option<Policy>,
    #[serde(default)]
    repository: String,
    #[serde(default)]
    gate_storage: String,
    #[serde(default)]
    repo_config: Option<Value>,
    #[serde(default)]
    summary: String,
}

async fn propose_execution_backend_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: ProposeExecutionBackendInput = parse_args(args)?;
    let scope = chat_scope_for(&ctx.deps, &ctx.caller).await?;
    if scope.is_none() {
        return Err(McpError::conflict(
            "propose_execution_backend only works in a chat with a person",
        ));
    }
    let run_id = ctx.caller.run_id.ok_or_else(|| {
        McpError::conflict("propose_execution_backend only works in a chat with a person")
    })?;
    let out = ctx
        .deps
        .runs
        .propose_execution_backend(
            ctx.caller.agent.workspace_id,
            run_id,
            // The service attributes the card to the chat's speaker.
            None,
            input,
        )
        .await?;
    serde_json::to_value(out).map_err(|e| McpError::internal(e.to_string()))
}

async fn propose_pr_gate_settings_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: ProposePRGateSettingsIn = parse_args(args)?;
    let scope = chat_scope_for(&ctx.deps, &ctx.caller).await?;
    if scope.is_none() {
        return Err(McpError::conflict(
            "propose_pr_gate_settings only works in a chat with a person",
        ));
    }
    let run_id = ctx.caller.run_id.ok_or_else(|| {
        McpError::conflict("propose_pr_gate_settings only works in a chat with a person")
    })?;
    let (prop, target, target_space) = ctx
        .deps
        .runs
        .propose_pr_gate_settings(
            ctx.caller.agent.workspace_id,
            run_id,
            PrGateProposalInput {
                persona_name: input.persona,
                pr_gates: input.pr_gates,
                space_name: input.space,
                space_pr_gates: input.space_pr_gates,
                repository: input.repository,
                repo_config: input.repo_config,
                gate_storage: input.gate_storage,
                summary: input.summary,
            },
        )
        .await?;

    let mut target_desc = Vec::new();
    if let Some(ref sp) = target_space {
        target_desc.push(format!("Space {}", sp.name));
    }
    if let Some(ref t) = target {
        target_desc.push(format!("persona {}", t.name));
    }
    if let Some(ref r) = prop.repository
        && !r.is_empty()
    {
        target_desc.push(format!("repository {r}"));
    }
    let tell = format!(
        "Proposed PR quality gate settings for {}. The person sees an interactive approval card in chat with Apply settings and Decline; nothing changes until they approve.",
        target_desc.join(" and ")
    );
    let mut out = Map::new();
    out.insert("proposal_id".to_owned(), json!(prop.id));
    out.insert("state".to_owned(), json!(prop.state));
    out.insert("tell_the_person".to_owned(), json!(tell));
    if let Some(sp) = target_space {
        out.insert("target_space".to_owned(), json!(sp.name));
    }
    if let Some(t) = target {
        out.insert("target_persona".to_owned(), json!(t.name));
    }
    if let Some(r) = prop.repository {
        out.insert("repository".to_owned(), json!(r));
    }
    if let Some(gs) = prop.proposed_gate_storage {
        out.insert("gate_storage".to_owned(), json!(gs));
    }
    Ok(Value::Object(out))
}

async fn resolve_coding_chat_repo(
    deps: &Deps,
    caller: &Caller,
    want: &str,
) -> Result<ChatRepository, McpError> {
    let scope = require_chat(deps, caller).await?;
    let ws = caller.agent.workspace_id;
    let run_id = caller
        .run_id
        .ok_or_else(|| McpError::conflict("this tool is only available in chat"))?;
    let run = get_run(&deps.pool, run_id, ws)
        .await?
        .ok_or_else(|| McpError::not_found("not found"))?;
    let spec = run_spec(&run).map_err(|e| McpError::internal(e.to_string()))?;
    if spec.mode("repo:read") == Mode::Denied {
        return Err(McpError::conflict("this chat cannot inspect repositories"));
    }
    let chat = get_chat_session(&deps.pool, scope.chat_id, ws)
        .await?
        .ok_or_else(|| McpError::not_found("not found"))?;
    let repos = chat_repositories(&deps.pool, scope.chat_id).await?;
    let mut want = want.trim().to_owned();
    if want.is_empty()
        && let Some(ref url) = chat.repo_url
    {
        want = url.clone();
    }
    for r in repos {
        if want.is_empty()
            || r.repo_url == want
            || r.directory == want
            || r.repo_url.trim_end_matches(".git") == want.trim_end_matches(".git")
        {
            return Ok(r);
        }
    }
    Err(AppError::invalid(
        "repository",
        "no matching repository attached to this chat; call use_repository first",
    )
    .into())
}

async fn run_pr_gate_job<T: Serialize>(
    deps: &Deps,
    caller: &Caller,
    tool_name: &str,
    op: &str,
    params: &T,
    timeout: Duration,
) -> Result<Value, McpError> {
    let run_id = caller
        .run_id
        .ok_or_else(|| McpError::conflict(format!("{tool_name} requires a running turn")))?;
    let run = get_run(&deps.pool, run_id, caller.agent.workspace_id)
        .await?
        .ok_or_else(|| McpError::not_found("not found"))?;
    if run.state != "running" {
        return Err(McpError::conflict("run is not running"));
    }
    let raw_params = serde_json::to_value(params)?;
    let job_id: Uuid = sqlx::query_scalar(
        "INSERT INTO pr_gate_jobs (run_id, op, params) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(run.id)
    .bind(op)
    .bind(&raw_params)
    .fetch_one(&deps.pool)
    .await?;

    let poll_interval = timing(deps).pr_gate_poll_interval;
    let deadline = Instant::now() + timeout;
    loop {
        let cur: PrGateJob = sqlx::query_as(
            "SELECT id, run_id, op, params, status, result, error, created_at, completed_at \
             FROM pr_gate_jobs WHERE id = $1",
        )
        .bind(job_id)
        .fetch_one(&deps.pool)
        .await?;

        match cur.status.as_str() {
            "completed" => {
                return Ok(cur.result.unwrap_or(Value::Null));
            }
            "failed" | "canceled" => {
                // Zero-DB remote nodes mark a gate run with failing checks as
                // `ok: false` while populating `result.checks` with each check's
                // exit code and output. Return those receipts like the embedded
                // path's failed Report so the caller can read why the check failed.
                if cur.status == "failed"
                    && op == "run"
                    && let Some(receipts) = cur.result.filter(|v| v.get("checks").is_some())
                {
                    return Ok(receipts);
                }
                let msg = if cur.error.is_empty() {
                    format!("PR gate job {}", cur.status)
                } else {
                    cur.error
                };
                return Err(McpError::conflict(format!(
                    "{tool_name} {}: {msg}",
                    cur.status
                )));
            }
            _ => {}
        }

        if Instant::now() >= deadline {
            let fail_msg = format!("{tool_name} timed out waiting for the runner");
            let _ = fail_pr_gate_job(&deps.pool, &fail_msg, job_id).await;
            return Err(McpError::conflict(fail_msg));
        }

        tokio::time::sleep(poll_interval).await;
    }
}

// ---------------------------------------------------------------------------
// VM Dependencies
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct RequestPackagesIn {
    #[serde(default)]
    packages: Vec<String>,
    #[serde(default)]
    capability: String,
    reason: String,
    #[serde(default)]
    #[allow(dead_code)]
    scope: String,
}

#[derive(Deserialize)]
struct ProposeSpacePackagesIn {
    #[serde(default)]
    packages: Vec<String>,
    #[serde(default)]
    remove: Vec<String>,
    #[serde(default)]
    replace: bool,
    #[serde(default)]
    space: String,
    reason: String,
}

#[derive(Serialize)]
struct InstalledPackageEntry {
    name: String,
    scope: String,
    granted_at: DateTime<Utc>,
}

#[derive(Serialize)]
struct ListInstalledPackagesOut {
    installed_packages: Vec<InstalledPackageEntry>,
    active_capabilities: Vec<String>,
    persona_policy: PersonaConfig,
    pinned_nixpkgs: BTreeMap<String, String>,
    approved_toolbox: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    space_packages: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    space_name: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    repo_packages: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    repo_key: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pending_requests: Vec<Value>,
}

#[derive(FromRow)]
struct ChatVmGrantRow {
    kind: String,
    value: String,
    scope: String,
    granted_at: DateTime<Utc>,
}

#[derive(FromRow)]
struct VmDependencyRequestRow {
    id: Uuid,
    kind: String,
    packages: Vec<String>,
    capability: String,
    flake_ref: String,
    reason: String,
    state: String,
    decision_scope: String,
    progress: Value,
}

struct ChatVmDepsContext {
    scope: ChatScope,
    #[allow(dead_code)]
    chat: ChatSession,
    ws: Uuid,
    ws_cfg: WorkspaceConfig,
    persona_cfg: PersonaConfig,
    space_id: Option<Uuid>,
    space_name: String,
    space_cfg: SpaceConfig,
    repo_key: String,
    repo_pkgs: Vec<String>,
    grants: Vec<ChatVmGrantRow>,
    granted_pkg: HashSet<String>,
    granted_cap: HashSet<String>,
}

async fn load_chat_vm_deps_context(
    deps: &Deps,
    caller: &Caller,
) -> Result<ChatVmDepsContext, McpError> {
    let scope = require_chat(deps, caller).await?;
    let ws = caller.agent.workspace_id;
    let chat = get_chat_session(&deps.pool, scope.chat_id, ws)
        .await?
        .ok_or_else(|| McpError::not_found("not found"))?;

    let raw_ws_cfg: Value =
        sqlx::query_scalar("SELECT vm_deps_config FROM workspaces WHERE id = $1")
            .bind(ws)
            .fetch_one(&deps.pool)
            .await?;
    let ws_cfg_bytes = serde_json::to_vec(&raw_ws_cfg).unwrap_or_default();
    let ws_cfg = parse_workspace_config(&ws_cfg_bytes);

    let mut persona_cfg = default_persona_config(true);
    if let Some(pid) = scope.persona_id
        && let Some(p) = get_persona(&deps.pool, pid, ws, scope.user_id).await?
    {
        let raw = serde_json::to_vec(&p.vm_deps).unwrap_or_default();
        persona_cfg = parse_persona_config(&raw, p.can_code);
    }

    let repos = chat_repositories(&deps.pool, scope.chat_id).await?;
    let repo_url = if let Some(ref u) = chat.repo_url
        && !u.trim().is_empty()
    {
        u.trim().to_owned()
    } else if let Some(first) = repos.first() {
        first.repo_url.trim().to_owned()
    } else {
        String::new()
    };
    let r_key = if repo_url.is_empty() {
        String::new()
    } else {
        repo_key(&repo_url)
    };

    let mut repo_pkgs = Vec::new();
    if !r_key.is_empty()
        && let Some(te) = get_test_environment(&deps.pool, ws, &r_key).await?
        && let Ok(rec) = serde_json::from_value::<Recipe>(te.recipe)
        && let Ok(clean) = normalize_nix_package_list(&rec.nix_packages, MAX_PREINSTALLED_PACKAGES)
    {
        repo_pkgs = clean;
    }

    let grants: Vec<ChatVmGrantRow> = sqlx::query_as(
        "SELECT kind, value, scope, granted_at FROM chat_vm_grants \
         WHERE chat_id = $1 ORDER BY kind, value",
    )
    .bind(scope.chat_id)
    .fetch_all(&deps.pool)
    .await?;

    let mut granted_pkg = HashSet::with_capacity(grants.len());
    let mut granted_cap = HashSet::with_capacity(grants.len());
    for g in &grants {
        match g.kind.as_str() {
            "nix_package" => {
                granted_pkg.insert(g.value.clone());
            }
            "capability" => {
                granted_cap.insert(g.value.clone());
            }
            _ => {}
        }
    }

    let mut space_cfg = default_space_config();
    let mut space_name = String::new();
    if let Some(sid) = chat.space_id
        && let Some(sp) = get_chat_space(&deps.pool, sid, ws, scope.user_id).await?
    {
        space_name = sp.name;
        let raw = serde_json::to_vec(&sp.vm_deps).unwrap_or_default();
        space_cfg = parse_space_config(&raw);
    }

    let space_id = chat.space_id;
    Ok(ChatVmDepsContext {
        scope,
        chat,
        ws,
        ws_cfg,
        persona_cfg,
        space_id,
        space_name,
        space_cfg,
        repo_key: r_key,
        repo_pkgs,
        grants,
        granted_pkg,
        granted_cap,
    })
}

async fn list_installed_packages_tool(ctx: ToolContext, _args: Value) -> Result<Value, McpError> {
    let info = load_chat_vm_deps_context(&ctx.deps, &ctx.caller).await?;

    let installed: Vec<InstalledPackageEntry> = info
        .grants
        .iter()
        .filter(|g| g.kind == "nix_package")
        .map(|g| InstalledPackageEntry {
            name: g.value.clone(),
            scope: g.scope.clone(),
            granted_at: g.granted_at,
        })
        .collect();

    let mut active_caps = Vec::with_capacity(3);
    for cap_name in [CAP_DOCKER, CAP_UNFREE, CAP_MAC] {
        if info.granted_cap.contains(cap_name)
            || info.persona_cfg.capability_mode_for(cap_name) == CAP_MODE_ALLOW
        {
            active_caps.push(cap_name.to_owned());
        }
    }

    let reqs: Vec<VmDependencyRequestRow> = sqlx::query_as(
        "SELECT id, kind, packages, capability, flake_ref, reason, state, decision_scope, progress \
         FROM vm_dependency_requests WHERE chat_id = $1 ORDER BY created_at DESC, id DESC LIMIT 30",
    )
    .bind(info.scope.chat_id)
    .fetch_all(&ctx.deps.pool)
    .await?;

    let pending: Vec<Value> = reqs
        .into_iter()
        .filter(|r| {
            matches!(
                r.state.as_str(),
                STATE_PENDING | STATE_APPROVED | STATE_INSTALLING
            )
        })
        .map(|r| {
            json!({
                "id": r.id,
                "kind": r.kind,
                "packages": r.packages,
                "capability": r.capability,
                "state": r.state,
                "reason": r.reason,
            })
        })
        .collect();

    let mut pinned = BTreeMap::new();
    pinned.insert("channel".to_owned(), info.ws_cfg.nixpkgs_channel.clone());
    pinned.insert("rev".to_owned(), info.ws_cfg.nixpkgs_rev.clone());
    pinned.insert("short_rev".to_owned(), info.ws_cfg.short_rev().to_owned());
    pinned.insert("flake_ref".to_owned(), info.ws_cfg.flake_ref());
    pinned.insert(
        "auto_update".to_owned(),
        info.ws_cfg.auto_update.to_string(),
    );
    pinned.insert(
        "refresh_interval_days".to_owned(),
        info.ws_cfg.refresh_interval_days.to_string(),
    );
    if let Some(pinned_at) = info.ws_cfg.pinned_at {
        pinned.insert(
            "pinned_at".to_owned(),
            pinned_at.to_rfc3339_opts(SecondsFormat::Secs, true),
        );
    }
    let prev_short = info.ws_cfg.previous_short_rev();
    if !prev_short.is_empty() {
        pinned.insert("previous_short_rev".to_owned(), prev_short.to_owned());
    }

    Ok(serde_json::to_value(ListInstalledPackagesOut {
        installed_packages: installed,
        active_capabilities: active_caps,
        persona_policy: info.persona_cfg,
        pinned_nixpkgs: pinned,
        approved_toolbox: info.ws_cfg.approved_toolbox,
        space_packages: info.space_cfg.nix_packages,
        space_name: info.space_name,
        repo_packages: info.repo_pkgs,
        repo_key: info.repo_key,
        pending_requests: pending,
    })?)
}

async fn request_packages_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: RequestPackagesIn = parse_args(args)?;
    let info = load_chat_vm_deps_context(&ctx.deps, &ctx.caller).await?;

    let reason = truncate_str(input.reason.trim(), 500).to_owned();
    if reason.is_empty() {
        return Err(AppError::invalid(
            "reason",
            "explain briefly why the packages or capability are needed",
        )
        .into());
    }

    let cap_name = input.capability.trim().to_owned();
    let pkgs = normalize_nix_package_list(&input.packages, MAX_REQUEST_PACKAGES)?;
    if pkgs.is_empty() && cap_name.is_empty() {
        return Err(AppError::invalid(
            "packages",
            "provide at least one nixpkgs attribute in packages, or specify capability (vm:docker, vm:unfree, vm:mac)",
        )
        .into());
    }
    if !pkgs.is_empty() && !cap_name.is_empty() {
        return Err(AppError::invalid(
            "capability",
            "request either Nix packages or a runtime capability per call, not both",
        )
        .into());
    }

    if !cap_name.is_empty() {
        return request_capability(&ctx.deps, &ctx.caller, &info, &cap_name, &reason).await;
    }
    request_nix_packages(&ctx.deps, &ctx.caller, &info, &pkgs, &reason).await
}

async fn request_capability(
    deps: &Deps,
    caller: &Caller,
    info: &ChatVmDepsContext,
    cap_name: &str,
    reason: &str,
) -> Result<Value, McpError> {
    if !valid_capability(cap_name) {
        return Err(
            AppError::invalid("capability", "must be one of vm:docker, vm:unfree, vm:mac").into(),
        );
    }
    if info.granted_cap.contains(cap_name)
        || info.persona_cfg.capability_mode_for(cap_name) == CAP_MODE_ALLOW
    {
        return Ok(json!({
            "status": "already_active",
            "capability": cap_name,
            "message": format!("{cap_name} is already enabled for this chat."),
        }));
    }
    if info.persona_cfg.capability_mode_for(cap_name) == CAP_MODE_OFF {
        return Err(McpError::conflict(format!(
            "capability {cap_name} is disabled for this persona; the person can enable it in Settings -> Personas -> Work"
        )));
    }

    let pending_count = count_pending_chat_vm_dep_requests(deps, info.scope.chat_id).await?;
    if pending_count >= MAX_PENDING_CHAT_VM_DEP_REQUESTS {
        return Err(McpError::conflict(
            "too many pending dependency approvals in this chat; wait for the person to decide",
        ));
    }

    let req_id = create_vm_dependency_request(
        deps,
        CreateVmDepRequestParams {
            workspace_id: info.ws,
            user_id: info.scope.user_id,
            chat_id: info.scope.chat_id,
            run_id: caller.run_id,
            persona_id: info.scope.persona_id,
            space_id: info.space_id,
            kind: KIND_CAPABILITY,
            packages: &[],
            remove_packages: &[],
            replace_packages: false,
            capability: cap_name,
            flake_ref: "",
            repo_key: &info.repo_key,
            reason,
            state: STATE_PENDING,
            decision_scope: "",
        },
    )
    .await?;

    sync_coordinator_child_state_pool(
        &deps.pool,
        info.scope.chat_id,
        "sync coordinator child state on vm capability request",
    )
    .await;

    await_vm_dependency_outcome(deps, req_id, info.scope.chat_id, true).await
}

async fn request_nix_packages(
    deps: &Deps,
    caller: &Caller,
    info: &ChatVmDepsContext,
    pkgs: &[String],
    reason: &str,
) -> Result<Value, McpError> {
    if info.persona_cfg.nix_policy == NIX_POLICY_DISABLED {
        return Err(McpError::conflict(
            "Nix package installation is disabled for this persona; the person can enable it in Settings -> Personas -> Work",
        ));
    }

    let mut missing = Vec::new();
    let mut already = Vec::new();
    for p in pkgs {
        if info.granted_pkg.contains(p) {
            already.push(p.clone());
        } else {
            missing.push(p.clone());
        }
    }
    if missing.is_empty() {
        return Ok(json!({
            "status": "already_installed",
            "packages": already,
            "flake_ref": info.ws_cfg.flake_ref(),
            "message": "All requested packages are already installed in this chat's microVM profile.",
        }));
    }

    let auto_scope = if info.persona_cfg.nix_policy == NIX_POLICY_AUTO {
        SCOPE_AUTO
    } else if all_in_allowed_sets(
        &missing,
        &[
            &info.ws_cfg.approved_toolbox,
            &info.persona_cfg.preinstalled_packages,
        ],
    ) {
        SCOPE_TOOLBOX
    } else if all_in_allowed_sets(
        &missing,
        &[
            &info.ws_cfg.approved_toolbox,
            &info.persona_cfg.preinstalled_packages,
            &info.space_cfg.nix_packages,
        ],
    ) {
        SCOPE_SPACE
    } else if all_in_allowed_sets(
        &missing,
        &[
            &info.ws_cfg.approved_toolbox,
            &info.persona_cfg.preinstalled_packages,
            &info.space_cfg.nix_packages,
            &info.repo_pkgs,
        ],
    ) {
        SCOPE_REPO
    } else {
        ""
    };

    let flake_ref = info.ws_cfg.flake_ref();
    if !auto_scope.is_empty() {
        let req_id = create_vm_dependency_request(
            deps,
            CreateVmDepRequestParams {
                workspace_id: info.ws,
                user_id: info.scope.user_id,
                chat_id: info.scope.chat_id,
                run_id: caller.run_id,
                persona_id: info.scope.persona_id,
                space_id: info.space_id,
                kind: KIND_NIX_PACKAGES,
                packages: &missing,
                remove_packages: &[],
                replace_packages: false,
                capability: "",
                flake_ref: &flake_ref,
                repo_key: &info.repo_key,
                reason,
                state: STATE_APPROVED,
                decision_scope: auto_scope,
            },
        )
        .await?;
        return await_vm_dependency_outcome(deps, req_id, info.scope.chat_id, false).await;
    }

    let pending_count = count_pending_chat_vm_dep_requests(deps, info.scope.chat_id).await?;
    if pending_count >= MAX_PENDING_CHAT_VM_DEP_REQUESTS {
        return Err(McpError::conflict(
            "too many pending dependency approvals in this chat; wait for the person to decide",
        ));
    }

    let req_id = create_vm_dependency_request(
        deps,
        CreateVmDepRequestParams {
            workspace_id: info.ws,
            user_id: info.scope.user_id,
            chat_id: info.scope.chat_id,
            run_id: caller.run_id,
            persona_id: info.scope.persona_id,
            space_id: info.space_id,
            kind: KIND_NIX_PACKAGES,
            packages: &missing,
            remove_packages: &[],
            replace_packages: false,
            capability: "",
            flake_ref: &flake_ref,
            repo_key: &info.repo_key,
            reason,
            state: STATE_PENDING,
            decision_scope: "",
        },
    )
    .await?;

    sync_coordinator_child_state_pool(
        &deps.pool,
        info.scope.chat_id,
        "sync coordinator child state on vm package request",
    )
    .await;

    await_vm_dependency_outcome(deps, req_id, info.scope.chat_id, true).await
}

async fn propose_space_packages_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: ProposeSpacePackagesIn = parse_args(args)?;
    let info = load_chat_vm_deps_context(&ctx.deps, &ctx.caller).await?;

    let reason = truncate_str(input.reason.trim(), 500).to_owned();
    if reason.is_empty() {
        return Err(AppError::invalid(
            "reason",
            "explain briefly why these packages belong in the space",
        )
        .into());
    }

    let add_pkgs = normalize_nix_package_list(&input.packages, MAX_SPACE_PACKAGES)?;
    let remove_pkgs = normalize_nix_package_list(&input.remove, MAX_SPACE_PACKAGES)?;
    if add_pkgs.is_empty() && remove_pkgs.is_empty() && !input.replace {
        return Err(AppError::invalid(
            "packages",
            "provide at least one nixpkgs attribute to add or remove, or set replace=true",
        )
        .into());
    }

    let target_space = resolve_target_space_for_vm_deps(&ctx.deps, &info, &input.space).await?;
    let current_raw = serde_json::to_vec(&target_space.vm_deps).unwrap_or_default();
    let current_cfg = parse_space_config(&current_raw);
    let (next_cfg, _added, changed) =
        current_cfg.apply_patch(&add_pkgs, &remove_pkgs, input.replace)?;
    if !changed {
        return Ok(json!({
            "status": "no_changes",
            "space_id": target_space.id,
            "space_name": target_space.name,
            "current_packages": current_cfg.nix_packages,
            "message": format!("Space {} already has the exact requested Nix packages configured.", go_quote(&target_space.name)),
        }));
    }

    let pending_count = count_pending_chat_vm_dep_requests(&ctx.deps, info.scope.chat_id).await?;
    if pending_count >= MAX_PENDING_CHAT_VM_DEP_REQUESTS {
        return Err(McpError::conflict(
            "too many pending dependency approvals in this chat; wait for the person to decide",
        ));
    }

    let flake_ref = info.ws_cfg.flake_ref();
    let req_id = create_vm_dependency_request(
        &ctx.deps,
        CreateVmDepRequestParams {
            workspace_id: info.ws,
            user_id: info.scope.user_id,
            chat_id: info.scope.chat_id,
            run_id: ctx.caller.run_id,
            persona_id: info.scope.persona_id,
            space_id: Some(target_space.id),
            kind: KIND_SPACE_PACKAGES,
            packages: &add_pkgs,
            remove_packages: &remove_pkgs,
            replace_packages: input.replace,
            capability: "",
            flake_ref: &flake_ref,
            repo_key: &info.repo_key,
            reason: &reason,
            state: STATE_PENDING,
            decision_scope: "",
        },
    )
    .await?;

    sync_coordinator_child_state_pool(
        &ctx.deps.pool,
        info.scope.chat_id,
        "sync coordinator child state on space package proposal",
    )
    .await;

    Ok(json!({
        "request_id": req_id,
        "state": STATE_PENDING,
        "space_id": target_space.id,
        "space_name": target_space.name,
        "flake_ref": flake_ref,
        "current_packages": current_cfg.nix_packages,
        "proposed_packages": next_cfg.nix_packages,
        "tell_the_person": format!(
            "Proposed Space Nix package changes for {}. The person sees an interactive approval card in chat with Save to space and Decline; nothing changes until they approve.",
            target_space.name
        ),
    }))
}

async fn get_runner_storage_tool(ctx: ToolContext, _args: Value) -> Result<Value, McpError> {
    let rows = sqlx::query(
        "SELECT id, backend, heartbeat_at, cache_stats \
         FROM runners \
         WHERE heartbeat_at > now() - interval '45 seconds' \
         ORDER BY heartbeat_at DESC",
    )
    .fetch_all(&ctx.deps.pool)
    .await
    .map_err(McpError::from)?;

    let mut runners_out = Vec::new();
    let mut primary_storage: Option<Value> = None;
    for row in rows {
        let id: String = row.try_get("id").unwrap_or_default();
        let backend: String = row.try_get("backend").unwrap_or_default();
        let heartbeat_at: DateTime<Utc> =
            row.try_get("heartbeat_at").unwrap_or_else(|_| Utc::now());
        let cache_stats: Value = row.try_get("cache_stats").unwrap_or_else(|_| json!({}));
        let storage = cache_stats.get("storage").cloned();
        if primary_storage.is_none()
            && let Some(st) = &storage
        {
            primary_storage = Some(st.clone());
        }
        runners_out.push(json!({
            "id": id,
            "backend": backend,
            "heartbeat_at": heartbeat_at,
            "storage": storage,
        }));
    }

    let summary = primary_storage.unwrap_or_else(|| {
        json!({
            "total_physical_bytes": 0,
            "total_apparent_bytes": 0,
            "runs_budget_bytes": 0,
            "runs_over_budget": false,
            "categories": [],
        })
    });

    Ok(json!({
        "online_runners": runners_out.len(),
        "total_physical_bytes": summary.get("total_physical_bytes").cloned().unwrap_or(json!(0)),
        "total_apparent_bytes": summary.get("total_apparent_bytes").cloned().unwrap_or(json!(0)),
        "runs_budget_bytes": summary.get("runs_budget_bytes").cloned().unwrap_or(json!(0)),
        "runs_over_budget": summary.get("runs_over_budget").cloned().unwrap_or(json!(false)),
        "categories": summary.get("categories").cloned().unwrap_or(json!([])),
        "runners": runners_out,
    }))
}

#[derive(Deserialize, Default)]
struct PruneRunnerStorageInput {
    #[serde(default)]
    target: String,
}

async fn prune_runner_storage_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let ws = ctx.caller.agent.workspace_id;
    let input: PruneRunnerStorageInput = if args.is_null() {
        PruneRunnerStorageInput::default()
    } else {
        serde_json::from_value(args)
            .map_err(|e| AppError::invalid("args", format!("invalid arguments: {e}")))?
    };
    let target = match input.target.trim().to_ascii_lowercase().as_str() {
        "" => "idle_vm_disks".to_owned(),
        t @ ("idle_vm_disks" | "legacy_macos" | "mac_sandbox" | "orphans" | "cache_crates"
        | "cache_build" | "cache_git" | "cache_nix" | "cache_all" | "all") => t.to_owned(),
        other => {
            return Err(AppError::invalid(
                "target",
                format!(
                    "unsupported prune target {}; expected idle_vm_disks, legacy_macos, mac_sandbox, orphans, cache_crates, cache_build, cache_git, cache_nix, cache_all, or all",
                    go_quote(other)
                ),
            )
            .into());
        }
    };

    let row = sqlx::query(
        "INSERT INTO runner_cache_jobs (workspace_id, op, target, flake_ref) \
         VALUES ($1, $2, $3, $4) \
         RETURNING id, op, target, status, created_at",
    )
    .bind(ws)
    .bind("prune_storage")
    .bind(&target)
    .bind("")
    .fetch_one(&ctx.deps.pool)
    .await
    .map_err(McpError::from)?;

    let job_id: Uuid = row.try_get("id").unwrap_or_default();
    let status: String = row.try_get("status").unwrap_or_default();
    let created_at: DateTime<Utc> = row.try_get("created_at").unwrap_or_else(|_| Utc::now());

    Ok(json!({
        "job_id": job_id,
        "op": "prune_storage",
        "target": target,
        "status": status,
        "created_at": created_at,
        "note": "Queued storage prune job on the active runner. Call get_runner_storage shortly to observe updated disk totals.",
    }))
}

async fn resolve_target_space_for_vm_deps(
    deps: &Deps,
    info: &ChatVmDepsContext,
    reference: &str,
) -> Result<ChatSpace, McpError> {
    let trimmed = reference.trim();
    if trimmed.is_empty() {
        let sid = info.space_id.ok_or_else(|| {
            AppError::invalid(
                "space",
                "this chat is not in a Space; pass a space name or UUID",
            )
        })?;
        return get_chat_space(&deps.pool, sid, info.ws, info.scope.user_id)
            .await?
            .ok_or_else(|| McpError::not_found("not found"));
    }
    if let Ok(id) = Uuid::parse_str(trimmed) {
        return get_chat_space(&deps.pool, id, info.ws, info.scope.user_id)
            .await?
            .ok_or_else(|| {
                AppError::invalid("space", format!("unknown space {}", go_quote(trimmed))).into()
            });
    }
    let spaces = list_chat_spaces(&deps.pool, info.ws, info.scope.user_id).await?;
    for sp in spaces {
        if equal_fold(&sp.name, trimmed) {
            return Ok(sp);
        }
    }
    Err(AppError::invalid("space", format!("unknown space {}", go_quote(trimmed))).into())
}

fn all_in_allowed_sets(pkgs: &[String], sets: &[&[String]]) -> bool {
    pkgs.iter()
        .all(|p| sets.iter().any(|s| s.iter().any(|item| item == p)))
}

struct CreateVmDepRequestParams<'a> {
    workspace_id: Uuid,
    user_id: Uuid,
    chat_id: Uuid,
    run_id: Option<Uuid>,
    persona_id: Option<Uuid>,
    space_id: Option<Uuid>,
    kind: &'a str,
    packages: &'a [String],
    remove_packages: &'a [String],
    replace_packages: bool,
    capability: &'a str,
    flake_ref: &'a str,
    repo_key: &'a str,
    reason: &'a str,
    state: &'a str,
    decision_scope: &'a str,
}

async fn create_vm_dependency_request(
    deps: &Deps,
    p: CreateVmDepRequestParams<'_>,
) -> Result<Uuid, McpError> {
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO vm_dependency_requests ( \
            workspace_id, user_id, chat_id, run_id, persona_id, space_id, \
            kind, packages, remove_packages, replace_packages, capability, flake_ref, repo_key, reason, \
            state, decision_scope, progress, decided_at \
         ) VALUES ( \
            $1, $2, $3, $4, $5, $6, \
            $7, $8::text[], $9::text[], $10, $11, $12, $13, $14, \
            $15, $16, '{}'::jsonb, CASE WHEN $15 <> 'pending' THEN now() ELSE NULL END \
         ) RETURNING id",
    )
    .bind(p.workspace_id)
    .bind(p.user_id)
    .bind(p.chat_id)
    .bind(p.run_id)
    .bind(p.persona_id)
    .bind(p.space_id)
    .bind(p.kind)
    .bind(p.packages)
    .bind(p.remove_packages)
    .bind(p.replace_packages)
    .bind(p.capability)
    .bind(p.flake_ref)
    .bind(p.repo_key)
    .bind(p.reason)
    .bind(p.state)
    .bind(p.decision_scope)
    .fetch_one(&deps.pool)
    .await?;
    Ok(id)
}

async fn count_pending_chat_vm_dep_requests(deps: &Deps, chat_id: Uuid) -> Result<i32, McpError> {
    let n: i32 = sqlx::query_scalar(
        "SELECT count(*)::int FROM vm_dependency_requests WHERE chat_id = $1 AND state = 'pending'",
    )
    .bind(chat_id)
    .fetch_one(&deps.pool)
    .await?;
    Ok(n)
}

async fn sync_coordinator_child_state_pool(pool: &sqlx::PgPool, chat_id: Uuid, msg: &str) {
    match pool.acquire().await {
        Ok(mut conn) => {
            if let Err(err) = sync_coordinator_child_state(&mut conn, chat_id).await {
                tracing::warn!(chat_id = %chat_id, err = %err, "{msg}");
            }
        }
        Err(err) => {
            tracing::warn!(chat_id = %chat_id, err = %err, "{msg}");
        }
    }
}

async fn expire_vm_dependency_request(deps: &Deps, id: Uuid) {
    if let Err(err) = sqlx::query(
        "UPDATE vm_dependency_requests SET state = 'expired', decided_at = now(), completed_at = now() \
         WHERE id = $1 AND state = 'pending'",
    )
    .bind(id)
    .execute(&deps.pool)
    .await
    {
        tracing::warn!(id = %id, err = %err, "expire vm dependency request");
    }
}

async fn await_vm_dependency_outcome(
    deps: &Deps,
    req_id: Uuid,
    chat_id: Uuid,
    needs_approval: bool,
) -> Result<Value, McpError> {
    let cfg = timing(deps);
    let approval_deadline = Instant::now() + cfg.vm_dep_approval_wait;
    let mut approved_seen = !needs_approval;
    let mut install_deadline = Instant::now() + cfg.vm_dep_install_wait;

    loop {
        let cur: Result<VmDependencyRequestRow, sqlx::Error> = sqlx::query_as(
            "SELECT id, kind, packages, capability, flake_ref, reason, state, decision_scope, progress \
             FROM vm_dependency_requests WHERE id = $1",
        )
        .bind(req_id)
        .fetch_one(&deps.pool)
        .await;

        if let Ok(cur) = cur {
            match cur.state.as_str() {
                STATE_INSTALLED => {
                    let prog: RequestProgress =
                        serde_json::from_value(cur.progress).unwrap_or_default();
                    let mut out = Map::new();
                    out.insert("status".to_owned(), json!("installed"));
                    out.insert("request_id".to_owned(), json!(cur.id));
                    out.insert("kind".to_owned(), json!(cur.kind));
                    out.insert("decision_scope".to_owned(), json!(cur.decision_scope));
                    out.insert("duration_ms".to_owned(), json!(prog.duration_ms));
                    out.insert("message".to_owned(), json!(prog.message));
                    if cur.kind == KIND_NIX_PACKAGES {
                        out.insert("packages".to_owned(), json!(cur.packages));
                        out.insert("flake_ref".to_owned(), json!(cur.flake_ref));
                        out.insert("package_results".to_owned(), json!(prog.packages));
                    } else {
                        out.insert("capability".to_owned(), json!(cur.capability));
                    }
                    return Ok(Value::Object(out));
                }
                STATE_DENIED => {
                    return Ok(json!({
                        "status": "denied",
                        "request_id": cur.id,
                        "kind": cur.kind,
                        "packages": cur.packages,
                        "capability": cur.capability,
                        "message": "The person denied this request. Do not retry it.",
                    }));
                }
                STATE_EXPIRED => {
                    return Ok(json!({
                        "status": "expired",
                        "request_id": cur.id,
                        "message": "This approval timed out before the person responded.",
                    }));
                }
                STATE_FAILED => {
                    let prog: RequestProgress =
                        serde_json::from_value(cur.progress).unwrap_or_default();
                    let msg = if prog.error.is_empty() {
                        "installation failed in microVM".to_owned()
                    } else {
                        prog.error
                    };
                    return Err(McpError::conflict(format!(
                        "dependency request failed: {msg}"
                    )));
                }
                STATE_APPROVED | STATE_INSTALLING if !approved_seen => {
                    approved_seen = true;
                    install_deadline = Instant::now() + cfg.vm_dep_install_wait;
                }
                _ => {}
            }
        }

        let now = Instant::now();
        if !approved_seen && now >= approval_deadline {
            expire_vm_dependency_request(deps, req_id).await;
            sync_coordinator_child_state_pool(
                &deps.pool,
                chat_id,
                "sync coordinator child state on vm dep expire",
            )
            .await;
            return Ok(json!({
                "status": "expired",
                "request_id": req_id,
                "message": "The person didn't approve this in time. Tell them it's still needed.",
            }));
        }
        if approved_seen && now >= install_deadline {
            return Err(McpError::conflict(
                "timed out waiting for the runner to finish installing the approved dependency",
            ));
        }

        tokio::time::sleep(cfg.vm_dep_poll_interval).await;
    }
}

// ---------------------------------------------------------------------------
// CodeGraph
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct CodeSymbolsIn {
    #[serde(default)]
    query: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    path: String,
    #[serde(default)]
    exported_only: bool,
    #[serde(default)]
    limit: i64,
}

#[derive(Serialize)]
struct SymbolsQuery {
    #[serde(skip_serializing_if = "String::is_empty")]
    query: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    kind: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    path_prefix: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    exported_only: bool,
    #[serde(skip_serializing_if = "is_zero")]
    limit: i64,
}

#[derive(Deserialize)]
struct CodeDefinitionIn {
    symbol: String,
    #[serde(default)]
    container: String,
    #[serde(default)]
    path: String,
    #[serde(default)]
    limit: i64,
}

#[derive(Serialize)]
struct DefinitionQuery {
    symbol: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    container: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    path_hint: String,
    #[serde(skip_serializing_if = "is_zero")]
    limit: i64,
}

#[derive(Deserialize)]
struct CodeCallersIn {
    symbol: String,
    #[serde(default)]
    container: String,
    #[serde(default)]
    path: String,
    #[serde(default)]
    limit: i64,
}

#[derive(Serialize)]
struct CallersQuery {
    symbol: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    container: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    path_prefix: String,
    #[serde(skip_serializing_if = "is_zero")]
    limit: i64,
}

#[derive(Deserialize)]
struct CodeGrepIn {
    pattern: String,
    #[serde(default)]
    literal: bool,
    #[serde(default)]
    case_insensitive: bool,
    #[serde(default)]
    path: String,
    #[serde(default)]
    glob: String,
    #[serde(default)]
    include_tests: Option<bool>,
    #[serde(default)]
    limit: i64,
}

#[derive(Serialize)]
struct GrepQuery {
    pattern: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    literal: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    case_insensitive: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    path_prefix: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    glob: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    include_tests: Option<bool>,
    #[serde(skip_serializing_if = "is_zero")]
    limit: i64,
}

#[derive(Deserialize)]
struct CodeSearchIn {
    query: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    path: String,
    #[serde(default)]
    include_tests: Option<bool>,
    #[serde(default)]
    limit: i64,
}

#[derive(Serialize)]
struct SearchQuery {
    query: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    kind: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    path_prefix: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    include_tests: Option<bool>,
    #[serde(skip_serializing_if = "is_zero")]
    limit: i64,
}

fn is_zero(v: &i64) -> bool {
    *v == 0
}

#[derive(FromRow)]
struct CodeGraphQueryRow {
    status: String,
    result: Value,
    error: String,
}

async fn run_codegraph_tool<T: Serialize>(
    deps: &Deps,
    caller: &Caller,
    tool_name: &str,
    op: &str,
    params: &T,
) -> Result<Value, McpError> {
    let run_id = caller
        .run_id
        .ok_or_else(|| McpError::conflict(format!("{tool_name} requires a running turn")))?;
    let run = get_run(&deps.pool, run_id, caller.agent.workspace_id)
        .await?
        .ok_or_else(|| McpError::not_found("not found"))?;
    if run.state != "running" {
        return Err(McpError::conflict("run is not running"));
    }

    let raw_params = serde_json::to_value(params)?;
    let query_id: Uuid = sqlx::query_scalar(
        "INSERT INTO codegraph_queries (run_id, op, params) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(run.id)
    .bind(op)
    .bind(&raw_params)
    .fetch_one(&deps.pool)
    .await?;

    let cfg = timing(deps);
    let deadline = Instant::now() + cfg.codegraph_poll_timeout;
    loop {
        let cur: CodeGraphQueryRow =
            sqlx::query_as("SELECT status, result, error FROM codegraph_queries WHERE id = $1")
                .bind(query_id)
                .fetch_one(&deps.pool)
                .await?;

        match cur.status.as_str() {
            "completed" => return Ok(cur.result),
            "failed" | "canceled" => {
                let msg = if cur.error.is_empty() {
                    format!("codegraph query {}", cur.status)
                } else {
                    cur.error
                };
                return Err(McpError::conflict(format!(
                    "{tool_name} {}: {msg}",
                    cur.status
                )));
            }
            _ => {}
        }

        if Instant::now() >= deadline {
            return Err(McpError::conflict(format!(
                "{tool_name} timed out waiting for the runner"
            )));
        }

        tokio::time::sleep(cfg.codegraph_poll_interval).await;
    }
}

async fn code_symbols_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: CodeSymbolsIn = parse_args(args)?;
    run_codegraph_tool(
        &ctx.deps,
        &ctx.caller,
        "code_symbols",
        "symbols",
        &SymbolsQuery {
            query: input.query.trim().to_owned(),
            kind: input.kind.trim().to_owned(),
            path_prefix: input.path.trim().to_owned(),
            exported_only: input.exported_only,
            limit: input.limit,
        },
    )
    .await
}

async fn code_definition_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: CodeDefinitionIn = parse_args(args)?;
    let sym = input.symbol.trim().to_owned();
    if sym.is_empty() {
        return Err(AppError::invalid("symbol", "symbol is required").into());
    }
    run_codegraph_tool(
        &ctx.deps,
        &ctx.caller,
        "code_definition",
        "definition",
        &DefinitionQuery {
            symbol: sym,
            container: input.container.trim().to_owned(),
            path_hint: input.path.trim().to_owned(),
            limit: input.limit,
        },
    )
    .await
}

async fn code_callers_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: CodeCallersIn = parse_args(args)?;
    let sym = input.symbol.trim().to_owned();
    if sym.is_empty() {
        return Err(AppError::invalid("symbol", "symbol is required").into());
    }
    run_codegraph_tool(
        &ctx.deps,
        &ctx.caller,
        "code_callers",
        "callers",
        &CallersQuery {
            symbol: sym,
            container: input.container.trim().to_owned(),
            path_prefix: input.path.trim().to_owned(),
            limit: input.limit,
        },
    )
    .await
}

async fn code_grep_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: CodeGrepIn = parse_args(args)?;
    if input.pattern.trim().is_empty() {
        return Err(AppError::invalid("pattern", "pattern is required").into());
    }
    run_codegraph_tool(
        &ctx.deps,
        &ctx.caller,
        "code_grep",
        "grep",
        &GrepQuery {
            pattern: input.pattern,
            literal: input.literal,
            case_insensitive: input.case_insensitive,
            path_prefix: input.path.trim().to_owned(),
            glob: input.glob.trim().to_owned(),
            include_tests: input.include_tests,
            limit: input.limit,
        },
    )
    .await
}

async fn code_search_tool(ctx: ToolContext, args: Value) -> Result<Value, McpError> {
    let input: CodeSearchIn = parse_args(args)?;
    let q = input.query.trim().to_owned();
    if q.is_empty() {
        return Err(AppError::invalid("query", "query is required").into());
    }
    run_codegraph_tool(
        &ctx.deps,
        &ctx.caller,
        "code_search",
        "search",
        &SearchQuery {
            query: q,
            kind: input.kind.trim().to_owned(),
            path_prefix: input.path.trim().to_owned(),
            include_tests: input.include_tests,
            limit: input.limit,
        },
    )
    .await
}
