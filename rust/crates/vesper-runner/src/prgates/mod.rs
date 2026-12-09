//! PR quality gates (Go `server/internal/prgates`): the pieces the runner's
//! gate execution (`engine::pr_gates`) needs. A partial port: a persona's
//! policy is [`crate::personas::prgates_policy`]; repository configuration,
//! reports, the Tier 1 checks, skipping and remediation prompts are here.
//! Left in Go: `Infer`'s manifest heuristics (the [`infer::RepoInference`]
//! stand-in), `CheckUnwiredExports` (it needs the unported code graph),
//! `ValidateYAMLWithSamples`, `MarshalYAML`, the catalog's preset
//! descriptions and `PromptMarkdown`.

pub mod config;
pub mod eval;
pub mod infer;
pub mod remediation;
pub mod skip;

use crate::personas::prgates_policy::Policy;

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

/// One check-listable gate's name, tier and category (the parts of Go's
/// `GateDescriptor` that reports carry).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GateDescriptor {
    pub id: &'static str,
    pub name: &'static str,
    pub tier: i64,
    pub category: &'static str,
}

/// The gate catalog in canonical order (Go `Catalog().Gates`).
pub const GATES: [GateDescriptor; 10] = [
    GateDescriptor {
        id: GATE_PR_CONTRACT,
        name: "PR contract enforced",
        tier: 1,
        category: "structure",
    },
    GateDescriptor {
        id: GATE_CLEAN_WORKTREE,
        name: "Clean worktree",
        tier: 1,
        category: "structure",
    },
    GateDescriptor {
        id: GATE_DIFF_BUDGET,
        name: "Diff size budget",
        tier: 1,
        category: "structure",
    },
    GateDescriptor {
        id: GATE_TEST_PAIRED,
        name: "Test-paired code changes",
        tier: 1,
        category: "structure",
    },
    GateDescriptor {
        id: GATE_NO_SECRETS_AND_PATTERNS,
        name: "No secrets or forbidden patterns",
        tier: 1,
        category: "security",
    },
    GateDescriptor {
        id: GATE_BUILD,
        name: "Build / typecheck passes",
        tier: 2,
        category: "verification",
    },
    GateDescriptor {
        id: GATE_LINT,
        name: "Lint & format clean",
        tier: 2,
        category: "verification",
    },
    GateDescriptor {
        id: GATE_TESTS,
        name: "Tests pass",
        tier: 2,
        category: "verification",
    },
    GateDescriptor {
        id: GATE_CODEGEN_SYNC,
        name: "Codegen & lockfiles in sync",
        tier: 2,
        category: "verification",
    },
    GateDescriptor {
        id: GATE_NO_UNWIRED_EXPORTS,
        name: "No dead / unwired exports",
        tier: 2,
        category: "verification",
    },
];

/// The catalog entry for gate `id`.
pub fn gate_descriptor(id: &str) -> Option<&'static GateDescriptor> {
    GATES.iter().find(|g| g.id == id)
}

impl Policy {
    /// The enabled gate IDs in canonical execution order (Go
    /// `EnabledGateIDs`).
    pub fn enabled_gate_ids(&self) -> Vec<&'static str> {
        [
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
        ]
        .into_iter()
        .filter_map(|(on, id)| on.then_some(id))
        .collect()
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
