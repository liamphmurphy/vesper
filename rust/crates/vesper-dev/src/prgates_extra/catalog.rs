//! Catalog descriptions, presets, and `PromptMarkdown` rendering ported from
//! `server/internal/prgates/policy.go`.

use serde::{Deserialize, Serialize};

use super::yaml_preview::{CommandSpec, RepoConfig};

pub const PRESET_OFF: &str = "off";
pub const PRESET_FAST: &str = "fast";
pub const PRESET_STANDARD: &str = "standard";
pub const PRESET_STRICT: &str = "strict";
pub const PRESET_CUSTOM: &str = "custom";

pub const DEFAULT_MAX_TITLE_LENGTH: i32 = 72;
pub const DEFAULT_MAX_CHANGED_LINES: i32 = 600;
pub const DEFAULT_MAX_CHANGED_FILES: i32 = 15;
pub const DEFAULT_MAX_REMEDIATION_ATTEMPTS: i32 = 2;

pub const RUN_MODE_ALWAYS: &str = "always";
pub const RUN_MODE_ASK: &str = "ask";

pub const STORAGE_UNSET: &str = "unset";
pub const STORAGE_REPO: &str = "repo";
pub const STORAGE_INTERNAL: &str = "internal";

pub const GATE_PR_CONTRACT: &str = "pr_contract";
pub const GATE_CLEAN_WORKTREE: &str = "clean_worktree";
pub const GATE_DIFF_BUDGET: &str = "diff_budget";
pub const GATE_TEST_PAIRED: &str = "test_paired";
pub const GATE_NO_SECRETS_AND_PATTERNS: &str = "no_secrets_and_patterns";
pub const GATE_BUILD: &str = "build";
pub const GATE_LINT: &str = "lint";
pub const GATE_TESTS: &str = "tests";
pub const GATE_CODEGEN_SYNC: &str = "codegen_sync";
pub const GATE_NO_UNWIRED_EXPORTS: &str = "no_unwired_exports";

pub const DEFAULT_REQUIRED_SECTIONS: &[&str] = &["Problem", "Change", "Verification", "Risk"];
pub const VALID_PRESETS: &[&str] = &[
    PRESET_OFF,
    PRESET_FAST,
    PRESET_STANDARD,
    PRESET_STRICT,
    PRESET_CUSTOM,
];

/// Returns a canonical gate storage mode, defaulting unknown/empty to `"unset"`.
pub fn normalize_gate_storage(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        STORAGE_REPO => STORAGE_REPO,
        STORAGE_INTERNAL => STORAGE_INTERNAL,
        _ => STORAGE_UNSET,
    }
}

/// A persona's check-listable PR quality gate configuration.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Policy {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub preset: String,

    #[serde(default)]
    pub pr_contract: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_sections: Vec<String>,
    #[serde(default)]
    pub max_title_length: i32,
    #[serde(default)]
    pub clean_worktree: bool,
    #[serde(default)]
    pub diff_budget: bool,
    #[serde(default)]
    pub max_changed_lines: i32,
    #[serde(default)]
    pub max_changed_files: i32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft_exempt: Option<bool>,
    #[serde(default)]
    pub test_paired: bool,
    #[serde(default)]
    pub no_secrets_and_patterns: bool,

    #[serde(default)]
    pub build: bool,
    #[serde(default)]
    pub lint: bool,
    #[serde(default)]
    pub tests: bool,
    #[serde(default)]
    pub codegen_sync: bool,
    #[serde(default)]
    pub no_unwired_exports: bool,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block_auto_push: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub require_override: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_remediate: Option<bool>,
    #[serde(default)]
    pub max_remediation_attempts: i32,

    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub run_mode: String,
}

/// Documents one check-listable gate for settings UI and MCP tools.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateDescriptor {
    pub id: String,
    pub name: String,
    pub tier: i32,
    pub category: String,
    pub description: String,
}

/// Summarizes a built-in strictness preset.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresetInfo {
    pub id: String,
    pub name: String,
    pub description: String,
    pub policy: Policy,
}

/// Full set of available gates and presets.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogData {
    pub gates: Vec<GateDescriptor>,
    pub presets: Vec<PresetInfo>,
}

/// Returns the canonical policy for a named preset (`off`, `fast`, `standard`, `strict`).
pub fn preset_policy(preset: &str) -> Policy {
    let default_sections = || -> Vec<String> {
        DEFAULT_REQUIRED_SECTIONS
            .iter()
            .map(|s| (*s).to_string())
            .collect()
    };
    match preset.trim().to_ascii_lowercase().as_str() {
        PRESET_FAST => Policy {
            preset: PRESET_FAST.into(),
            pr_contract: true,
            required_sections: default_sections(),
            max_title_length: DEFAULT_MAX_TITLE_LENGTH,
            clean_worktree: true,
            max_changed_lines: DEFAULT_MAX_CHANGED_LINES,
            max_changed_files: DEFAULT_MAX_CHANGED_FILES,
            draft_exempt: Some(true),
            no_secrets_and_patterns: true,
            block_auto_push: Some(true),
            require_override: Some(true),
            auto_remediate: Some(true),
            max_remediation_attempts: DEFAULT_MAX_REMEDIATION_ATTEMPTS,
            ..Default::default()
        },
        PRESET_STANDARD => Policy {
            preset: PRESET_STANDARD.into(),
            pr_contract: true,
            required_sections: default_sections(),
            max_title_length: DEFAULT_MAX_TITLE_LENGTH,
            clean_worktree: true,
            diff_budget: true,
            max_changed_lines: DEFAULT_MAX_CHANGED_LINES,
            max_changed_files: DEFAULT_MAX_CHANGED_FILES,
            draft_exempt: Some(true),
            test_paired: true,
            no_secrets_and_patterns: true,
            build: true,
            lint: true,
            tests: true,
            block_auto_push: Some(true),
            require_override: Some(true),
            auto_remediate: Some(true),
            max_remediation_attempts: DEFAULT_MAX_REMEDIATION_ATTEMPTS,
            ..Default::default()
        },
        PRESET_STRICT => Policy {
            preset: PRESET_STRICT.into(),
            pr_contract: true,
            required_sections: default_sections(),
            max_title_length: DEFAULT_MAX_TITLE_LENGTH,
            clean_worktree: true,
            diff_budget: true,
            max_changed_lines: 400,
            max_changed_files: 12,
            draft_exempt: Some(true),
            test_paired: true,
            no_secrets_and_patterns: true,
            build: true,
            lint: true,
            tests: true,
            codegen_sync: true,
            no_unwired_exports: true,
            block_auto_push: Some(true),
            require_override: Some(true),
            auto_remediate: Some(true),
            max_remediation_attempts: DEFAULT_MAX_REMEDIATION_ATTEMPTS,
            ..Default::default()
        },
        _ => Policy {
            preset: PRESET_OFF.into(),
            required_sections: default_sections(),
            max_title_length: DEFAULT_MAX_TITLE_LENGTH,
            max_changed_lines: DEFAULT_MAX_CHANGED_LINES,
            max_changed_files: DEFAULT_MAX_CHANGED_FILES,
            draft_exempt: Some(true),
            block_auto_push: Some(true),
            require_override: Some(true),
            auto_remediate: Some(true),
            max_remediation_attempts: DEFAULT_MAX_REMEDIATION_ATTEMPTS,
            ..Default::default()
        },
    }
}

/// Returns all supported check-listable gates and built-in presets with
/// descriptions (Go `prgates.Catalog`).
pub fn catalog() -> CatalogData {
    CatalogData {
        gates: vec![
            GateDescriptor {
                id: GATE_PR_CONTRACT.into(),
                name: "PR contract enforced".into(),
                tier: 1,
                category: "structure".into(),
                description: "Requires an imperative title within the character limit and structured PR body sections (Problem, Change, Verification, Risk).".into(),
            },
            GateDescriptor {
                id: GATE_CLEAN_WORKTREE.into(),
                name: "Clean worktree".into(),
                tier: 1,
                category: "structure".into(),
                description: "Fails if uncommitted edits or stray untracked files are left behind outside .vesper-run/.".into(),
            },
            GateDescriptor {
                id: GATE_DIFF_BUDGET.into(),
                name: "Diff size budget".into(),
                tier: 1,
                category: "structure".into(),
                description: "Caps changed lines and files (excluding generated/lock files) to prevent mega-PR sweeps.".into(),
            },
            GateDescriptor {
                id: GATE_TEST_PAIRED.into(),
                name: "Test-paired code changes".into(),
                tier: 1,
                category: "structure".into(),
                description: "When production source files change, requires at least one test file addition or update.".into(),
            },
            GateDescriptor {
                id: GATE_NO_SECRETS_AND_PATTERNS.into(),
                name: "No secrets or forbidden patterns".into(),
                tier: 1,
                category: "security".into(),
                description: "Scans added diff lines for embedded secrets, prompt-injection markers, and repo-defined forbidden regex rules.".into(),
            },
            GateDescriptor {
                id: GATE_BUILD.into(),
                name: "Build / typecheck passes".into(),
                tier: 2,
                category: "verification".into(),
                description: "Independently runs the repository's configured or inferred build/typecheck commands in a credential-free workspace.".into(),
            },
            GateDescriptor {
                id: GATE_LINT.into(),
                name: "Lint & format clean".into(),
                tier: 2,
                category: "verification".into(),
                description: "Independently runs the repository's configured or inferred lint and formatting checks.".into(),
            },
            GateDescriptor {
                id: GATE_TESTS.into(),
                name: "Tests pass".into(),
                tier: 2,
                category: "verification".into(),
                description: "Independently runs the repository's configured or inferred test commands with VESPER_CHANGED_FILES.".into(),
            },
            GateDescriptor {
                id: GATE_CODEGEN_SYNC.into(),
                name: "Codegen & lockfiles in sync".into(),
                tier: 2,
                category: "verification".into(),
                description: "Runs the repository's generated-code sync check when relevant source files changed.".into(),
            },
            GateDescriptor {
                id: GATE_NO_UNWIRED_EXPORTS.into(),
                name: "No dead / unwired exports".into(),
                tier: 2,
                category: "verification".into(),
                description: "Uses Vesper's code-graph index (Go, Swift, TS, JS) to flag newly added exported symbols with zero non-test callers.".into(),
            },
        ],
        presets: vec![
            PresetInfo {
                id: PRESET_OFF.into(),
                name: "Off".into(),
                description: "No PR quality gates enforced; standard branch validation only.".into(),
                policy: preset_policy(PRESET_OFF),
            },
            PresetInfo {
                id: PRESET_FAST.into(),
                name: "Fast".into(),
                description: "Instant structural guardrails: PR contract, clean worktree, and secret/pattern scanning.".into(),
                policy: preset_policy(PRESET_FAST),
            },
            PresetInfo {
                id: PRESET_STANDARD.into(),
                name: "Standard".into(),
                description: "Balanced default for daily engineering: structural gates, diff budget, test pairing, plus runner build, lint, and tests.".into(),
                policy: preset_policy(PRESET_STANDARD),
            },
            PresetInfo {
                id: PRESET_STRICT.into(),
                name: "Strict".into(),
                description: "Maximum rigor: tighter 400-line / 12-file diff budget, all Tier 1 & Tier 2 checks including codegen sync and unwired export detection.".into(),
                policy: preset_policy(PRESET_STRICT),
            },
        ],
    }
}

pub const fn total_gates() -> usize {
    10
}

impl Policy {
    pub fn enabled_gate_ids(&self) -> Vec<&'static str> {
        let mut ids = Vec::new();
        for (on, id) in [
            (self.pr_contract, GATE_PR_CONTRACT),
            (self.clean_worktree, GATE_CLEAN_WORKTREE),
            (self.diff_budget, GATE_DIFF_BUDGET),
            (self.test_paired, GATE_TEST_PAIRED),
            (self.no_secrets_and_patterns, GATE_NO_SECRETS_AND_PATTERNS),
            (self.build, GATE_BUILD),
            (self.lint, GATE_LINT),
            (self.tests, GATE_TESTS),
            (self.codegen_sync, GATE_CODEGEN_SYNC),
            (self.no_unwired_exports, GATE_NO_UNWIRED_EXPORTS),
        ] {
            if on {
                ids.push(id);
            }
        }
        ids
    }

    pub fn enabled_count(&self) -> usize {
        self.enabled_gate_ids().len()
    }

    pub fn any_enabled(&self) -> bool {
        self.enabled_count() > 0
    }

    pub fn is_draft_exempt(&self) -> bool {
        self.draft_exempt.unwrap_or(true)
    }

    pub fn blocks_auto_push(&self) -> bool {
        self.block_auto_push.unwrap_or(true)
    }

    pub fn auto_remediates(&self) -> bool {
        self.auto_remediate.unwrap_or(true)
    }

    pub fn asks_before_running(&self) -> bool {
        self.run_mode == RUN_MODE_ASK
    }

    pub fn effective_max_remediation_attempts(&self) -> i32 {
        if self.max_remediation_attempts <= 0 {
            DEFAULT_MAX_REMEDIATION_ATTEMPTS
        } else {
            self.max_remediation_attempts
        }
    }

    /// Renders the active PR quality gates for injection into a coding turn's
    /// Repositories section (Go `Policy.PromptMarkdown`).
    pub fn prompt_markdown(
        &self,
        persona_name: &str,
        repo_override: Option<&RepoConfig>,
        gate_storage: &str,
    ) -> String {
        if !self.any_enabled() {
            return String::new();
        }
        let mut b = String::new();
        let who = persona_name.trim();
        let who = if who.is_empty() { "this persona" } else { who };
        b.push_str(&format!(
            "\n### PR Quality Gates ({who} — {}, {}/{} active)\n",
            self.preset,
            self.enabled_count(),
            total_gates()
        ));
        b.push_str("Vesper enforces these checked gates automatically on request_push and independently in a credential-free workspace when staging your branch. ");
        let run_verb = if self.asks_before_running() {
            b.push_str("**Ask first:** before running `run_pr_gates`, ask the person whether to run the gates or skip them for this push (a choices block), unless they already said which in this chat. If they choose to run them, ");
            "run"
        } else {
            "Run"
        };
        b.push_str(run_verb);
        b.push_str(" `run_pr_gates` before `request_push`; if any gate fails, fix the root cause, commit, and re-run `run_pr_gates` until all checks pass before calling `request_push`. ");
        b.push_str("**When the person tells you to skip the gates**, don't run `run_pr_gates`: call `request_push` with `skip_gates: true` and `skip_gates_reason` quoting what they said. Vesper then skips every gate except the secrets scan and the push always waits for their approval on the card. Never skip the gates unless the person asked:\n");

        if self.pr_contract {
            let secs: Vec<&str> = if self.required_sections.is_empty() {
                DEFAULT_REQUIRED_SECTIONS.to_vec()
            } else {
                self.required_sections.iter().map(String::as_str).collect()
            };
            let max_title = if self.max_title_length <= 0 {
                DEFAULT_MAX_TITLE_LENGTH
            } else {
                self.max_title_length
            };
            b.push_str(&format!(
                "- **PR contract (synchronous on request_push):** Imperative title ≤ {max_title} chars and body containing sections: {}.\n",
                secs.join(", ")
            ));
        }
        if self.clean_worktree {
            b.push_str("- **Clean worktree:** Commit or remove all changes before calling request_push (no uncommitted edits or stray untracked files).\n");
        }
        if self.diff_budget {
            let max_l = if self.max_changed_lines <= 0 {
                DEFAULT_MAX_CHANGED_LINES
            } else {
                self.max_changed_lines
            };
            let max_f = if self.max_changed_files <= 0 {
                DEFAULT_MAX_CHANGED_FILES
            } else {
                self.max_changed_files
            };
            let extra = if self.is_draft_exempt() {
                " (draft PRs are exempt)"
            } else {
                ""
            };
            b.push_str(&format!(
                "- **Diff size budget:** Keep changes ≤ {max_l} lines and ≤ {max_f} files excluding generated/lock files{extra}.\n"
            ));
        }
        if self.test_paired {
            b.push_str("- **Test-paired changes:** Production source changes must include matching test updates.\n");
        }
        if self.no_secrets_and_patterns {
            b.push_str("- **No secrets or forbidden diff patterns:** Added lines are scanned for credentials, injection tokens, and repo-specific deny rules.\n");
        }

        let mut t2 = Vec::new();
        if self.build {
            t2.push("build/typecheck");
        }
        if self.lint {
            t2.push("lint/format");
        }
        if self.tests {
            t2.push("tests");
        }
        if self.codegen_sync {
            t2.push("codegen sync");
        }
        if self.no_unwired_exports {
            t2.push("no dead/unwired exports");
        }
        if !t2.is_empty() {
            b.push_str(&format!(
                "- **Independent runner checks:** {} (commands resolved from repo overrides → `.vesper/gates.yaml` on the base branch → auto-inference).\n",
                t2.join(", ")
            ));
        }

        let has_command_gates = self.build || self.lint || self.tests || self.codegen_sync;
        let mut configured_cmd_lines = Vec::new();
        if let Some(ov) = repo_override {
            let mut add_cmd_line = |enabled: bool, label: &str, cmds: &[CommandSpec]| {
                if !enabled || cmds.is_empty() {
                    return;
                }
                let formatted: Vec<String> = cmds
                    .iter()
                    .filter_map(|cmd| {
                        let s = format_prompt_command_spec(cmd);
                        if s.is_empty() { None } else { Some(s) }
                    })
                    .collect();
                if !formatted.is_empty() {
                    configured_cmd_lines.push(format!("  - {label}: {}\n", formatted.join("; ")));
                }
            };
            add_cmd_line(self.build, "build", &ov.commands.build);
            add_cmd_line(self.lint, "lint", &ov.commands.lint);
            add_cmd_line(self.tests, "tests", &ov.commands.tests);
            add_cmd_line(self.codegen_sync, "codegen", &ov.commands.codegen);
        }
        if !configured_cmd_lines.is_empty() {
            b.push_str("- **Configured repo gate commands (already run by `run_pr_gates`):**\n");
            for line in &configured_cmd_lines {
                b.push_str(line);
            }
        }

        let storage = normalize_gate_storage(gate_storage);
        if has_command_gates {
            let hint = if storage != STORAGE_INTERNAL && configured_cmd_lines.is_empty() {
                " (check `.vesper/gates.yaml` if present)"
            } else {
                ""
            };
            b.push_str(&format!(
                "- **Avoid duplicate runs:** While iterating, use `codegraph_blast_radius` (`suggested_test_commands`) and run only the narrowest affected tests for the exact code you changed. **Never** manually run full build, lint, test, or codegen suites (such as `go test ./...`, `make test-server`, `swift test` without `--filter`, or full `npm test`) when already covered by your active gates{hint} — commit cleanly and run `run_pr_gates` once before `request_push` (Tier 2 gates run in parallel across lanes, staging reuses passing clean-worktree gate results for the same commit, and remediation turns reuse passing commands whose `when_changed` inputs did not change).\n"
            ));
            b.push_str("- **Merge first, then gate:** Merge the target branch (`git merge origin/HEAD`) and make every other commit *before* `run_pr_gates`, and don't move HEAD after it passes. Staging reuses slow gate results only on the exact commit `run_pr_gates` verified, so a later merge or commit re-runs every gate (the push card shows why).\n");
            b.push_str("- **Draft-first backup & ready promotion:** Pass `branch`, `title`, and `body` to `run_pr_gates` once committed. On auto-push repositories, Vesper backs up the committed branch as a draft PR before slow build/lint/test gates start (once fast secret/pattern checks pass) so no work is lost if checks fail or stall; once `run_pr_gates` passes, call `request_push` (`draft: false` unless the person asked for a draft) to mark the PR ready for review.\n");
        }

        match storage {
            STORAGE_INTERNAL => {
                b.push_str("- **Gate storage:** Internal in Vesper — do NOT create or commit `.vesper/gates.yaml` in this repository; propose updates via `propose_pr_gate_settings` (`repo_config`).\n");
            }
            STORAGE_REPO => {
                b.push_str("- **Gate storage:** In-repo (`.vesper/gates.yaml`).\n");
            }
            _ => {
                if repo_override.is_none_or(RepoConfig::is_empty) {
                    b.push_str("- **First-time gate setup:** Before creating `.vesper/gates.yaml` in a repo that doesn't already have one, ask the person whether to commit `.vesper/gates.yaml` in the repo or save it internally in Vesper (`propose_pr_gate_settings` with `gate_storage: \"internal\"` and `repo_config`, keeping the repo uncluttered).\n");
                }
            }
        }

        if let Some(ov) = repo_override
            && !ov.is_empty()
            && (configured_cmd_lines.is_empty()
                || !ov.forbidden_patterns.is_empty()
                || !ov.test_globs.is_empty()
                || !ov.ignore_globs.is_empty())
        {
            b.push_str(
                "- This repository has custom Vesper gate command/pattern overrides configured.\n",
            );
        }
        if self.blocks_auto_push() {
            b.push_str("- Failing any gate (or modifying `.vesper/gates.yaml`) blocks auto-push and requires explicit human approval.\n");
        }
        if self.auto_remediates() {
            b.push_str(&format!(
                "- **Automatic remediation:** If staging still catches a failed gate after `request_push`, Vesper automatically starts up to {} follow-up remediation turn(s) so you can fix the failure and re-submit (skipped if `.vesper/gates.yaml` was modified or gate storage policy was violated).\n",
                self.effective_max_remediation_attempts()
            ));
        }
        b
    }
}

fn format_prompt_command_spec(cmd: &CommandSpec) -> String {
    let run = compact_prompt_command(&cmd.run);
    if run.is_empty() {
        return String::new();
    }
    let mut b = String::new();
    b.push('`');
    b.push_str(&run);
    b.push('`');
    let name = cmd.name.trim();
    if !name.is_empty() && name != run {
        b.push_str(&format!(" ({name})"));
    }
    let dir = cmd.dir.trim();
    if !dir.is_empty() && dir != "." {
        b.push_str(&format!(" [dir: {dir}]"));
    }
    b
}

fn compact_prompt_command(raw: &str) -> String {
    const MAX_RUNES: usize = 100;
    let mut first = String::new();
    let mut multi = false;
    for line in raw.split('\n') {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if first.is_empty() {
            first = trimmed.to_string();
        } else {
            multi = true;
            break;
        }
    }
    if first.is_empty() {
        return String::new();
    }
    first = first.replace('`', "'");
    if multi {
        first.push_str(" …");
    }
    let chars: Vec<char> = first.chars().collect();
    if chars.len() > MAX_RUNES {
        let prefix: String = chars[..MAX_RUNES - 1].iter().collect();
        first = format!("{}…", prefix.trim());
    }
    first
}
