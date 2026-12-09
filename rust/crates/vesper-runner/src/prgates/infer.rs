//! Repository stack inference: a partial port of
//! `server/internal/prgates/infer.go`. The files scanned
//! ([`CANDIDATE_GLOBS`]), the result's shape and its storage-state and label
//! helpers are here; `Infer` itself (the manifest heuristics) isn't ported
//! yet and is reached through the [`RepoInference`] stand-in.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use vesper_harness::gocompat::{is_false, null_default};

use super::config::{
    RepoConfig, STORAGE_INTERNAL, STORAGE_REPO, STORAGE_UNSET, normalize_gate_storage,
};

/// The repository files scanned for stack inference and existing
/// `.vesper/gates.yaml` discovery.
pub const CANDIDATE_GLOBS: &[&str] = &[
    ".vesper/gates.yaml",
    ".vesper/gates.yml",
    "go.mod",
    "*/go.mod",
    "package.json",
    "*/package.json",
    "pnpm-lock.yaml",
    "*/pnpm-lock.yaml",
    "yarn.lock",
    "*/yarn.lock",
    "bun.lock",
    "bun.lockb",
    "*/bun.lock",
    "*/bun.lockb",
    "Package.swift",
    "*/Package.swift",
    "Cargo.toml",
    "*/Cargo.toml",
    "pyproject.toml",
    "*/pyproject.toml",
    "pytest.ini",
    "Makefile",
    ".github/workflows/*.yml",
    ".github/workflows/*.yaml",
];

/// Detected stacks, any existing `.vesper/gates.yaml`, the saved storage
/// preference and recommended gate settings for a repository (Go
/// `InferenceResult`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InferenceResult {
    #[serde(default, deserialize_with = "null_default")]
    pub stacks: Vec<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub evidence: Vec<String>,
    #[serde(default)]
    pub has_existing_yaml: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub existing_path: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub existing_valid: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub existing_error: String,
    /// Go's `omitempty` never drops a struct.
    #[serde(default)]
    pub existing_config: RepoConfig,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub gate_storage: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub has_internal_config: bool,
    #[serde(default)]
    pub internal_config: RepoConfig,
    #[serde(default)]
    pub ask_storage_location: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub storage_guidance: String,
    #[serde(default)]
    pub suggested_config: RepoConfig,
    #[serde(default)]
    pub suggested_yaml: String,
    #[serde(default)]
    pub recommended_preset: String,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_default"
    )]
    pub notes: Vec<String>,
}

impl InferenceResult {
    /// Adds the saved per-repo storage preference and internal gate config,
    /// telling personas whether to ask before creating `.vesper/gates.yaml`.
    pub fn apply_storage_state(&mut self, storage: &str, internal: RepoConfig) {
        self.gate_storage = normalize_gate_storage(storage).to_string();
        self.has_internal_config = !internal.is_empty();
        self.internal_config = if self.has_internal_config {
            internal
        } else {
            RepoConfig::default()
        };
        self.ask_storage_location = self.gate_storage == STORAGE_UNSET
            && !self.has_existing_yaml
            && !self.has_internal_config;
        let guidance = if self.ask_storage_location {
            "No .vesper/gates.yaml or internal Vesper gate config exists for this repository yet. Ask the person BEFORE creating .vesper/gates.yaml whether to (1) store it in the repository (.vesper/gates.yaml, shared and versioned with the repo) or (2) save it internally in Vesper (no files added to the repo — ideal for shared/work repos where teammates don't use Vesper). Wait for their choice, then either commit .vesper/gates.yaml or call propose_pr_gate_settings with gate_storage=\"internal\" and repo_config."
        } else if self.gate_storage == STORAGE_INTERNAL {
            "Gate storage for this repository is set to internal in Vesper. Do NOT create or modify .vesper/gates.yaml in the repository; propose updates via propose_pr_gate_settings with repo_config instead."
        } else if self.gate_storage == STORAGE_REPO || self.has_existing_yaml {
            "Gate config for this repository is stored in the repository (.vesper/gates.yaml)."
        } else if self.has_internal_config {
            "This repository already has an internal Vesper gate config saved (propose_pr_gate_settings). Confirm with the person before adding .vesper/gates.yaml to the repository."
        } else {
            return;
        };
        self.storage_guidance = guidance.to_string();
    }

    /// A readable label like `inferred (go.mod, package.json)`.
    pub fn inferred_source_label(&self) -> String {
        if self.evidence.is_empty() {
            return "inferred".into();
        }
        let mut clean: Vec<&str> = Vec::new();
        for e in self.evidence.iter().take(3) {
            if !clean.contains(&e.as_str()) {
                clean.push(e);
            }
        }
        format!("inferred ({})", clean.join(", "))
    }
}

/// Go's `prgates.Infer`: analyzes repository manifest and CI files to detect
/// stacks and suggest a configuration. A stand-in until infer.go's
/// heuristics are ported; without one, nothing is inferred.
pub trait RepoInference: Send + Sync {
    fn infer(&self, files: &BTreeMap<String, Vec<u8>>) -> InferenceResult;
}
