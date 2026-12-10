//! Repository gate configuration: a port of `server/internal/prgates/config.go`
//! without `MarshalYAML` and `ParseGateStorage` (the API's; `runs::pr_gates`
//! reaches those through its stand-in).

use std::collections::{BTreeMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use vesper_core::error::AppError;

use super::eval::{DiffFile, GateResult, STATUS_FAILED};
use super::{GATE_BUILD, GATE_CODEGEN_SYNC, GATE_LINT, GATE_TESTS};
use crate::chatmodels::subscription::go_path_clean;

pub const GATES_FILE_PATH: &str = ".vesper/gates.yaml";
pub const MAX_COMMANDS_PER_CATEGORY: usize = 8;
pub const MAX_FORBIDDEN_PATTERNS: usize = 40;
pub const MAX_GLOBS_PER_LIST: usize = 40;
pub const DEFAULT_COMMAND_TIMEOUT_S: i64 = 300;
pub const MAX_COMMAND_TIMEOUT_S: i64 = 1200;
pub const MAX_GATES_YAML_BYTES: usize = 64 * 1024;
pub const MAX_COMMAND_RUN_LEN: usize = 2000;
pub const MAX_PATTERN_LEN: usize = 500;
pub const SOURCE_REPO_SETTINGS: &str = "repo_settings";
pub const SOURCE_CHECKED_IN_YAML: &str = ".vesper/gates.yaml";
pub const SOURCE_NONE: &str = "none";

/// Per-repository PR gate storage preference values.
pub const STORAGE_UNSET: &str = "unset";
pub const STORAGE_REPO: &str = "repo";
pub const STORAGE_INTERNAL: &str = "internal";

/// The enforced check emitted when a PR writes `.vesper/gates.yaml` in a
/// repository configured for internal-only storage.
pub const GATE_STORAGE_POLICY: &str = "gate_storage_policy";

/// A canonical storage mode, defaulting unknown or empty values to
/// [`STORAGE_UNSET`].
pub fn normalize_gate_storage(raw: &str) -> &'static str {
    match raw.trim().to_lowercase().as_str() {
        STORAGE_REPO => STORAGE_REPO,
        STORAGE_INTERNAL => STORAGE_INTERNAL,
        _ => STORAGE_UNSET,
    }
}

fn norm_path(p: &str) -> &str {
    let p = p.trim();
    p.strip_prefix("./").unwrap_or(p)
}

/// Whether a diff adds, modifies, or renames to `.vesper/gates.yaml/.yml`
/// (pure deletions are allowed so repos can migrate to internal storage).
pub fn diff_writes_gates_config(files: &[DiffFile]) -> bool {
    files.iter().any(|f| {
        let norm = norm_path(&f.path);
        (norm == ".vesper/gates.yaml" || norm == ".vesper/gates.yml")
            && !f.status.trim().eq_ignore_ascii_case("deleted")
    })
}

/// A failing blocking check when a repository is configured for
/// internal-only gate storage and the branch adds or modifies
/// `.vesper/gates.yaml/.yml`.
pub fn check_gate_storage_policy(storage: &str, files: &[DiffFile]) -> Option<GateResult> {
    if normalize_gate_storage(storage) != STORAGE_INTERNAL || !diff_writes_gates_config(files) {
        return None;
    }
    Some(GateResult {
        id: GATE_STORAGE_POLICY.into(),
        name: "Internal gate storage only".into(),
        tier: 1,
        category: "structure".into(),
        status: STATUS_FAILED.into(),
        summary: "Repository stores PR gates internally in Vesper; remove .vesper/gates.yaml from this branch".into(),
        detail: "Gate storage for this repository is set to internal-only in Vesper so the repo stays uncluttered. Remove .vesper/gates.yaml and use propose_pr_gate_settings (repo_config), or change Gate storage in Settings -> Repositories.".into(),
        source: SOURCE_REPO_SETTINGS.into(),
        blocking: true,
        ..GateResult::default()
    })
}

/// Common generated artifacts and lockfiles left out of diff-size budgets
/// and test pairing.
pub const DEFAULT_IGNORE_GLOBS: &[&str] = &[
    "**/*.gen.go",
    "**/*.gen.swift",
    "**/*.pb.go",
    "**/*.sql.go",
    "**/package-lock.json",
    "**/yarn.lock",
    "**/pnpm-lock.yaml",
    "**/Cargo.lock",
    "**/Package.resolved",
    "**/go.sum",
    "**/poetry.lock",
    "**/uv.lock",
];

/// Standard test file conventions across common stacks.
pub const DEFAULT_TEST_GLOBS: &[&str] = &[
    "**/*_test.go",
    "**/*Tests.swift",
    "**/*Test.swift",
    "**/*.test.ts",
    "**/*.test.tsx",
    "**/*.test.js",
    "**/*.test.jsx",
    "**/*.spec.ts",
    "**/*.spec.tsx",
    "**/*.spec.js",
    "**/*.spec.jsx",
    "**/test_*.py",
    "**/*_test.py",
    "**/*_test.rs",
    "**/tests/**",
    "**/__tests__/**",
    "**/Tests/**",
];

fn is_zero(v: &i64) -> bool {
    *v == 0
}

/// Compiled-program size cap for repo-supplied patterns. The `regex` crate's
/// default (10 MiB) rejects some patterns Go's RE2 accepts; bounded repeats
/// like `\w{1,1000}` are the usual cause.
const PATTERN_SIZE_LIMIT: usize = 32 << 20;

/// Compiles a forbidden-pattern regex with the raised size limit; used by
/// validation and by the pattern gate so both agree on what compiles.
pub fn compile_pattern(pattern: &str) -> Result<Regex, regex::Error> {
    regex::RegexBuilder::new(pattern)
        .size_limit(PATTERN_SIZE_LIMIT)
        .build()
}

/// One YAML/JSON scalar read as text. yaml.v3 decodes any scalar (int, float,
/// bool) into a Go `string` field, so a gates.yaml with `name: 2024`,
/// `id: 1` or `command: true` must keep loading. Null is the empty string.
///
/// yaml.v3 keeps the scalar's source text; serde_yaml parses the number
/// first, so forms that don't survive that (`0x10` becomes `16`, `1.10`
/// becomes `1.1`, `1e3` becomes `1000`) come out as the parsed value. A
/// float is its shortest round-trip form.
struct Scalar(String);

impl<'de> Deserialize<'de> for Scalar {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = Scalar;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a string, number or boolean")
            }
            fn visit_str<E>(self, v: &str) -> Result<Scalar, E> {
                Ok(Scalar(v.to_string()))
            }
            fn visit_string<E>(self, v: String) -> Result<Scalar, E> {
                Ok(Scalar(v))
            }
            fn visit_bool<E>(self, v: bool) -> Result<Scalar, E> {
                Ok(Scalar(v.to_string()))
            }
            fn visit_i64<E>(self, v: i64) -> Result<Scalar, E> {
                Ok(Scalar(v.to_string()))
            }
            fn visit_u64<E>(self, v: u64) -> Result<Scalar, E> {
                Ok(Scalar(v.to_string()))
            }
            fn visit_i128<E>(self, v: i128) -> Result<Scalar, E> {
                Ok(Scalar(v.to_string()))
            }
            fn visit_u128<E>(self, v: u128) -> Result<Scalar, E> {
                Ok(Scalar(v.to_string()))
            }
            fn visit_f64<E>(self, v: f64) -> Result<Scalar, E> {
                Ok(Scalar(if v.is_nan() {
                    ".nan".to_string()
                } else if v.is_infinite() {
                    if v < 0.0 { "-.inf" } else { ".inf" }.to_string()
                } else {
                    v.to_string()
                }))
            }
            fn visit_unit<E>(self) -> Result<Scalar, E> {
                Ok(Scalar(String::new()))
            }
            fn visit_none<E>(self) -> Result<Scalar, E> {
                Ok(Scalar(String::new()))
            }
            fn visit_some<D2: serde::Deserializer<'de>>(self, d: D2) -> Result<Scalar, D2::Error> {
                d.deserialize_any(self)
            }
        }
        d.deserialize_any(V)
    }
}

/// `deserialize_with` for a `String` field: any scalar, null as empty.
fn scalar_string<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Scalar::deserialize(d).map(|s| s.0)
}

/// `deserialize_with` for a `Vec<String>` field: a list of any scalars, null
/// (the field or the list) as empty.
fn scalar_strings<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    Ok(Option::<Vec<Scalar>>::deserialize(d)?
        .unwrap_or_default()
        .into_iter()
        .map(|s| s.0)
        .collect())
}

/// A single repository verification command (Go `CommandSpec`). Fields
/// serialize in Go's order with Go's `omitempty`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandSpec {
    #[serde(default, deserialize_with = "scalar_string")]
    pub name: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "scalar_string"
    )]
    pub dir: String,
    #[serde(default, deserialize_with = "scalar_string")]
    pub run: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "scalar_string"
    )]
    pub lane: String,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "scalar_strings"
    )]
    pub when_changed: Vec<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub timeout_seconds: i64,
}

#[allow(clippy::expect_used)] // a static pattern
static LANE_NAME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9._-]{0,39}$").expect("static lane regex"));

/// Returns whether a lowercased shell command and working directory invoke
/// Rust compilation/check tooling (`cargo`, `rustc`, Rust Makefile targets, or
/// Apple Rust FFI cross-compilation scripts).
fn is_rust_command(lower: &str, dir: &str) -> bool {
    if dir == "rust" || dir.starts_with("rust/") {
        return true;
    }
    if lower.contains("mac-rust-ffi")
        || lower.contains("build-rust")
        || lower.contains("test-rust")
        || lower.contains("lint-rust")
        || lower.contains("rust-ffi")
    {
        return true;
    }
    ["cargo", "rustc"]
        .iter()
        .any(|word| has_shell_command(lower, word))
}

fn has_shell_command(lower: &str, word: &str) -> bool {
    let bytes = lower.as_bytes();
    let wlen = word.len();
    let mut start = 0;
    while let Some(rel) = lower[start..].find(word) {
        let idx = start + rel;
        let end = idx + wlen;
        let before_ok = idx == 0
            || matches!(
                bytes[idx - 1],
                b' ' | b'\t' | b'\n' | b'\r' | b';' | b'&' | b'|' | b'(' | b'/'
            );
        let after_ok = end == bytes.len()
            || matches!(
                bytes[end],
                b' ' | b'\t' | b'\n' | b'\r' | b';' | b'&' | b'|' | b')'
            );
        if before_ok && after_ok {
            return true;
        }
        start = idx + 1;
    }
    false
}

/// The resource/concurrency lane for a verification command. Commands in
/// different lanes may run concurrently; commands in the same lane
/// serialize to avoid lock contention (such as SwiftPM's build lock between
/// `swift build` and `swift test`) and memory spikes (such as concurrent
/// `cargo`/`rustc` builds inside a single microVM).
pub fn effective_lane(cmd: &CommandSpec) -> String {
    let l = cmd.lane.trim().to_lowercase();
    if !l.is_empty() {
        return l;
    }
    let lower = cmd.run.trim().to_lowercase();
    let dir = cmd.dir.trim().to_lowercase();
    if is_rust_command(&lower, &dir) {
        "rust".into()
    } else if lower.contains("build-ios") || lower.contains("xcodebuild") {
        "ios".into()
    } else if lower.starts_with("mac ")
        || lower.contains(" mac ")
        || lower.contains("\nmac ")
        || lower.contains("swift ")
        || lower.contains("test-mac")
        || dir == "macos"
        || dir.starts_with("macos/")
    {
        "macos".into()
    } else if !dir.is_empty() {
        format!("dir:{dir}")
    } else if lower.contains("worker")
        || lower.contains("npm ")
        || lower.contains("pnpm ")
        || lower.contains("yarn ")
        || lower.contains("bun ")
    {
        "worker".into()
    } else if lower.starts_with("go ")
        || lower.contains(" go ")
        || lower.contains("build-server")
        || lower.contains("test-server")
        || lower.contains("lint-server")
    {
        "go".into()
    } else {
        "default".into()
    }
}

/// Verification commands grouped by gate category.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandSet {
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "vesper_harness::gocompat::null_default"
    )]
    pub build: Vec<CommandSpec>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "vesper_harness::gocompat::null_default"
    )]
    pub lint: Vec<CommandSpec>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "vesper_harness::gocompat::null_default"
    )]
    pub tests: Vec<CommandSpec>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "vesper_harness::gocompat::null_default"
    )]
    pub codegen: Vec<CommandSpec>,
}

/// A repository-specific regex rule checked against added diff lines.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatternRule {
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "scalar_string"
    )]
    pub id: String,
    #[serde(default, deserialize_with = "scalar_string")]
    pub name: String,
    #[serde(default, deserialize_with = "scalar_string")]
    pub pattern: String,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "scalar_strings"
    )]
    pub paths: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "scalar_strings"
    )]
    pub exclude_paths: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "scalar_string"
    )]
    pub message: String,
}

/// A checked-in `.vesper/gates.yaml` or a per-repository override saved in
/// Vesper (`repository_push_policies.gate_config`). Go's `omitempty` never
/// drops the `commands` struct, so neither does this.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoConfig {
    #[serde(default, skip_serializing_if = "is_zero")]
    pub version: i64,
    #[serde(default, deserialize_with = "vesper_harness::gocompat::null_default")]
    pub commands: CommandSet,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "vesper_harness::gocompat::null_default"
    )]
    pub forbidden_patterns: Vec<PatternRule>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "scalar_strings"
    )]
    pub test_globs: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "scalar_strings"
    )]
    pub ignore_globs: Vec<String>,
}

/// The effective repository configuration after the 3-tier merge.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ResolvedConfig {
    pub config: RepoConfig,
    pub primary_source: String,
    #[serde(rename = "category_sources")]
    pub category_src: BTreeMap<String, String>,
}

impl RepoConfig {
    /// Whether it specifies no commands, patterns, or globs.
    pub fn is_empty(&self) -> bool {
        self.commands.build.is_empty()
            && self.commands.lint.is_empty()
            && self.commands.tests.is_empty()
            && self.commands.codegen.is_empty()
            && self.forbidden_patterns.is_empty()
            && self.test_globs.is_empty()
            && self.ignore_globs.is_empty()
    }

    /// Trims fields, checks limits, verifies regex syntax and keeps dirs
    /// inside the checkout (Go `NormalizeAndValidate`). Go walks the
    /// command categories in map order; this walks them in a fixed one.
    pub fn normalize_and_validate(&mut self) -> Result<(), AppError> {
        if self.version == 0 {
            self.version = 1;
        }
        if self.version != 1 {
            return Err(AppError::invalid(
                "gate_config.version",
                "only version 1 is supported",
            ));
        }
        for (cat, list) in [
            ("build", &mut self.commands.build),
            ("lint", &mut self.commands.lint),
            ("tests", &mut self.commands.tests),
            ("codegen", &mut self.commands.codegen),
        ] {
            let field = format!("gate_config.commands.{cat}");
            if list.len() > MAX_COMMANDS_PER_CATEGORY {
                return Err(AppError::invalid(
                    &field,
                    format!("at most {MAX_COMMANDS_PER_CATEGORY} commands per category"),
                ));
            }
            for (i, cmd) in list.iter_mut().enumerate() {
                cmd.name = cmd.name.trim().to_string();
                cmd.run = cmd.run.trim().to_string();
                cmd.dir = cmd.dir.trim().to_string();
                cmd.lane = cmd.lane.trim().to_lowercase();
                if !cmd.lane.is_empty() && !LANE_NAME_RE.is_match(&cmd.lane) {
                    return Err(AppError::invalid(
                        &field,
                        format!(
                            "lane {} must be 1–40 lowercase letters, digits, '.', '_' or '-'",
                            vesper_harness::gocompat::go_quote(&cmd.lane)
                        ),
                    ));
                }
                if cmd.run.is_empty() {
                    return Err(AppError::invalid(
                        &field,
                        format!("command #{} requires a non-empty run string", i + 1),
                    ));
                }
                if cmd.run.len() > MAX_COMMAND_RUN_LEN {
                    return Err(AppError::invalid(
                        &field,
                        format!("command #{} exceeds {MAX_COMMAND_RUN_LEN} chars", i + 1),
                    ));
                }
                if cmd.name.is_empty() {
                    cmd.name = format!("{cat} #{}", i + 1);
                }
                if cmd.name.len() > 100 {
                    return Err(AppError::invalid(
                        &field,
                        "command name at most 100 characters",
                    ));
                }
                if !cmd.dir.is_empty() {
                    let mut cleaned = go_path_clean(&cmd.dir);
                    if cleaned.starts_with('/') || cleaned == ".." || cleaned.starts_with("../") {
                        return Err(AppError::invalid(
                            &field,
                            format!(
                                "dir {} must be relative inside the repository",
                                vesper_harness::gocompat::go_quote(&cmd.dir)
                            ),
                        ));
                    }
                    if cleaned == "." {
                        cleaned.clear();
                    }
                    cmd.dir = cleaned;
                }
                if cmd.timeout_seconds < 0 || cmd.timeout_seconds > MAX_COMMAND_TIMEOUT_S {
                    return Err(AppError::invalid(
                        &field,
                        format!("timeout_seconds must be 0..{MAX_COMMAND_TIMEOUT_S}"),
                    ));
                }
                cmd.when_changed = clean_string_list(&cmd.when_changed);
                if cmd.when_changed.len() > MAX_GLOBS_PER_LIST {
                    return Err(AppError::invalid(
                        &field,
                        format!("at most {MAX_GLOBS_PER_LIST} when_changed globs"),
                    ));
                }
            }
        }

        if self.forbidden_patterns.len() > MAX_FORBIDDEN_PATTERNS {
            return Err(AppError::invalid(
                "gate_config.forbidden_patterns",
                format!("at most {MAX_FORBIDDEN_PATTERNS} forbidden patterns"),
            ));
        }
        for (i, r) in self.forbidden_patterns.iter_mut().enumerate() {
            let field = "gate_config.forbidden_patterns";
            r.id = r.id.trim().to_string();
            r.name = r.name.trim().to_string();
            r.pattern = r.pattern.trim().to_string();
            r.message = r.message.trim().to_string();
            if r.pattern.is_empty() {
                return Err(AppError::invalid(
                    field,
                    format!("rule #{} requires a regex pattern", i + 1),
                ));
            }
            if r.pattern.len() > MAX_PATTERN_LEN {
                return Err(AppError::invalid(
                    field,
                    format!(
                        "rule #{} pattern exceeds {MAX_PATTERN_LEN} characters",
                        i + 1
                    ),
                ));
            }
            if let Err(err) = compile_pattern(&r.pattern) {
                return Err(AppError::invalid(
                    field,
                    format!("rule #{} has invalid regex: {err}", i + 1),
                ));
            }
            if r.name.is_empty() {
                r.name = if r.id.is_empty() {
                    format!("pattern-{}", i + 1)
                } else {
                    r.id.clone()
                };
            }
            if r.id.is_empty() {
                r.id = slug_id(&r.name, i + 1);
            }
            r.paths = clean_string_list(&r.paths);
            r.exclude_paths = clean_string_list(&r.exclude_paths);
        }

        self.test_globs = clean_string_list(&self.test_globs);
        self.ignore_globs = clean_string_list(&self.ignore_globs);
        if self.test_globs.len() > MAX_GLOBS_PER_LIST {
            return Err(AppError::invalid(
                "gate_config.test_globs",
                format!("at most {MAX_GLOBS_PER_LIST} globs"),
            ));
        }
        if self.ignore_globs.len() > MAX_GLOBS_PER_LIST {
            return Err(AppError::invalid(
                "gate_config.ignore_globs",
                format!("at most {MAX_GLOBS_PER_LIST} globs"),
            ));
        }
        Ok(())
    }
}

/// Decodes a stored JSON repository override (Go `ParseRepoConfigJSON`):
/// empty for nothing, `{}`, `null` or undecodable input.
pub fn parse_repo_config_json(raw: &serde_json::Value) -> RepoConfig {
    match raw {
        serde_json::Value::Null => RepoConfig::default(),
        serde_json::Value::Object(m) if m.is_empty() => RepoConfig::default(),
        v => serde_json::from_value(v.clone()).unwrap_or_default(),
    }
}

/// The keys yaml.v3's `KnownFields(true)` accepts at each level.
const CONFIG_KEYS: &[&str] = &[
    "version",
    "commands",
    "forbidden_patterns",
    "test_globs",
    "ignore_globs",
];
const COMMAND_SET_KEYS: &[&str] = &["build", "lint", "tests", "codegen"];
const COMMAND_KEYS: &[&str] = &[
    "name",
    "dir",
    "run",
    "lane",
    "when_changed",
    "timeout_seconds",
];
const PATTERN_KEYS: &[&str] = &["id", "name", "pattern", "paths", "exclude_paths", "message"];

fn known_fields(v: &serde_yaml::Value, keys: &[&str], at: &str) -> Result<(), String> {
    let Some(m) = v.as_mapping() else {
        return Ok(());
    };
    for k in m.keys() {
        let name = k.as_str().unwrap_or_default();
        if !keys.contains(&name) {
            return Err(format!("field {name} not found in type {at}"));
        }
    }
    Ok(())
}

/// The unknown-key check yaml.v3's `KnownFields(true)` makes.
fn check_known_fields(doc: &serde_yaml::Value) -> Result<(), String> {
    known_fields(doc, CONFIG_KEYS, "prgates.RepoConfig")?;
    if let Some(cmds) = doc.get("commands") {
        known_fields(cmds, COMMAND_SET_KEYS, "prgates.CommandSet")?;
        for cat in COMMAND_SET_KEYS {
            if let Some(list) = cmds.get(*cat).and_then(|l| l.as_sequence()) {
                for c in list {
                    known_fields(c, COMMAND_KEYS, "prgates.CommandSpec")?;
                }
            }
        }
    }
    if let Some(list) = doc.get("forbidden_patterns").and_then(|l| l.as_sequence()) {
        for r in list {
            known_fields(r, PATTERN_KEYS, "prgates.PatternRule")?;
        }
    }
    Ok(())
}

/// Parses and strictly validates a `.vesper/gates.yaml` document (Go
/// `ParseYAML`). An empty document is version 1 with nothing configured.
pub fn parse_yaml(data: &[u8]) -> Result<RepoConfig, AppError> {
    if data.len() > MAX_GATES_YAML_BYTES {
        return Err(AppError::invalid(
            "gates_yaml",
            format!("must be at most {MAX_GATES_YAML_BYTES} bytes"),
        ));
    }
    let invalid = |e: String| AppError::invalid("gates_yaml", format!("invalid YAML: {e}"));
    let doc: serde_yaml::Value =
        serde_yaml::from_slice(data).map_err(|e| invalid(e.to_string()))?;
    if doc.is_null() {
        return Ok(RepoConfig {
            version: 1,
            ..RepoConfig::default()
        });
    }
    check_known_fields(&doc).map_err(invalid)?;
    let mut cfg: RepoConfig = serde_yaml::from_value(doc).map_err(|e| invalid(e.to_string()))?;
    cfg.normalize_and_validate()?;
    Ok(cfg)
}

/// Merges the 3 config tiers: per-repository settings stored in Vesper
/// (highest), the checked-in `.vesper/gates.yaml` from the base branch, then
/// commands inferred from repository manifests.
pub fn resolve(
    over: &RepoConfig,
    checked_in: &RepoConfig,
    inferred: &RepoConfig,
    inferred_label: &str,
) -> ResolvedConfig {
    let inferred_label = if inferred_label.is_empty() {
        "inferred"
    } else {
        inferred_label
    };
    let mut res = ResolvedConfig {
        config: RepoConfig {
            version: 1,
            ..RepoConfig::default()
        },
        ..ResolvedConfig::default()
    };
    let mut pick = |cat: &str, ov: &[CommandSpec], ci: &[CommandSpec], inf: &[CommandSpec]| {
        let (src, cmds) = if !ov.is_empty() {
            (SOURCE_REPO_SETTINGS, ov)
        } else if !ci.is_empty() {
            (SOURCE_CHECKED_IN_YAML, ci)
        } else if !inf.is_empty() {
            (inferred_label, inf)
        } else {
            (SOURCE_NONE, &[][..])
        };
        res.category_src.insert(cat.to_string(), src.to_string());
        cmds.to_vec()
    };
    let build = pick(
        GATE_BUILD,
        &over.commands.build,
        &checked_in.commands.build,
        &inferred.commands.build,
    );
    let lint = pick(
        GATE_LINT,
        &over.commands.lint,
        &checked_in.commands.lint,
        &inferred.commands.lint,
    );
    let tests = pick(
        GATE_TESTS,
        &over.commands.tests,
        &checked_in.commands.tests,
        &inferred.commands.tests,
    );
    let codegen = pick(
        GATE_CODEGEN_SYNC,
        &over.commands.codegen,
        &checked_in.commands.codegen,
        &inferred.commands.codegen,
    );
    res.config.commands = CommandSet {
        build,
        lint,
        tests,
        codegen,
    };

    // Forbidden patterns combine checked-in rules and per-repo overrides
    // (deduped by ID).
    let mut seen = HashSet::new();
    for r in &over.forbidden_patterns {
        seen.insert(r.id.clone());
        res.config.forbidden_patterns.push(r.clone());
    }
    for r in &checked_in.forbidden_patterns {
        if !r.id.is_empty() && seen.contains(&r.id) {
            continue;
        }
        res.config.forbidden_patterns.push(r.clone());
    }

    // Globs accumulate across layers so custom patterns extend rather than
    // wipe defaults.
    res.config.test_globs = merge_unique_strings(&[
        &over.test_globs,
        &checked_in.test_globs,
        &inferred.test_globs,
    ]);
    res.config.ignore_globs = merge_unique_strings(&[
        &over.ignore_globs,
        &checked_in.ignore_globs,
        &inferred.ignore_globs,
    ]);

    res.primary_source = if !over.is_empty() {
        SOURCE_REPO_SETTINGS
    } else if !checked_in.is_empty() {
        SOURCE_CHECKED_IN_YAML
    } else if !inferred.is_empty() {
        inferred_label
    } else {
        SOURCE_NONE
    }
    .to_string();
    res
}

fn clean_string_list(input: &[String]) -> Vec<String> {
    merge_unique_strings(&[input])
}

/// The trimmed, non-empty, first-seen-unique items of `lists` in order.
pub fn merge_unique_strings<S: AsRef<str>>(lists: &[&[S]]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for l in lists {
        for item in *l {
            let s = item.as_ref().trim();
            if s.is_empty() || !seen.insert(s.to_string()) {
                continue;
            }
            out.push(s.to_string());
        }
    }
    out
}

fn slug_id(name: &str, idx: usize) -> String {
    let mut b = String::new();
    let mut prev_dash = false;
    for r in name.to_lowercase().chars() {
        if r.is_ascii_lowercase() || r.is_ascii_digit() {
            b.push(r);
            prev_dash = false;
        } else if !prev_dash && !b.is_empty() {
            b.push('-');
            prev_dash = true;
        }
    }
    let out = b.trim_matches('-');
    if out.is_empty() {
        format!("rule-{idx}")
    } else {
        out.to_string()
    }
}

/// Matches a slash-normalized relative repository path against a glob
/// supporting `**` (zero or more path segments), `*`, `?` and classes.
pub fn match_glob(pattern: &str, rel_path: &str) -> bool {
    let pattern = norm_path(pattern);
    let rel_path = norm_path(rel_path);
    if pattern.is_empty() || rel_path.is_empty() {
        return false;
    }
    let p: Vec<&str> = pattern.split('/').collect();
    let r: Vec<&str> = rel_path.split('/').collect();
    match_segments(&p, &r)
}

fn match_segments(p: &[&str], r: &[&str]) -> bool {
    let Some((first, rest)) = p.split_first() else {
        return r.is_empty();
    };
    if *first == "**" {
        return (0..=r.len()).any(|i| match_segments(rest, r.get(i..).unwrap_or_default()));
    }
    let Some((seg, r_rest)) = r.split_first() else {
        return false;
    };
    path_match(first, seg) == Some(true) && match_segments(rest, r_rest)
}

/// Whether `rel_path` matches at least one of `patterns`.
pub fn match_any_glob<S: AsRef<str>>(patterns: &[S], rel_path: &str) -> bool {
    patterns.iter().any(|p| match_glob(p.as_ref(), rel_path))
}

/// Go's `path.Match` for one path segment: `None` for a malformed pattern
/// (`ErrBadPattern`, which the Go caller treats as "no match").
///
/// A line-for-line port of Go's chunk algorithm (`Match`, `scanChunk`,
/// `matchChunk`, `getEsc`), so matching is polynomial: a `*` only retries
/// its own chunk at each skip position, never the whole remaining pattern.
pub fn path_match(pattern: &str, name: &str) -> Option<bool> {
    let mut pattern: &[char] = &pattern.chars().collect::<Vec<_>>();
    let mut name: &[char] = &name.chars().collect::<Vec<_>>();
    while !pattern.is_empty() {
        let (star, chunk, rest) = scan_chunk(pattern);
        pattern = rest;
        if star && chunk.is_empty() {
            // Trailing * matches the rest of the name unless it has a /.
            return Some(!name.contains(&'/'));
        }
        // Look for a match at the current position.
        let first = match_chunk(chunk, name);
        // The last chunk must exhaust the name, else a star may still match.
        if let Ok(Some(t)) = first
            && (t.is_empty() || !pattern.is_empty())
        {
            name = t;
            continue;
        }
        first.ok()?;
        if star {
            // Look for a match skipping i+1 chars; a star cannot skip `/`.
            let mut i = 0;
            let mut advanced = false;
            while i < name.len() && name.get(i) != Some(&'/') {
                let tail = name.get(i + 1..).unwrap_or_default();
                match match_chunk(chunk, tail) {
                    Ok(Some(t)) => {
                        if pattern.is_empty() && !t.is_empty() {
                            i += 1;
                            continue;
                        }
                        name = t;
                        advanced = true;
                        break;
                    }
                    Ok(None) => {}
                    Err(()) => return None,
                }
                i += 1;
            }
            if advanced {
                continue;
            }
        }
        // Before returning false, the rest of the pattern must be well-formed.
        while !pattern.is_empty() {
            let (_, chunk, rest) = scan_chunk(pattern);
            pattern = rest;
            match_chunk(chunk, &[]).ok()?;
        }
        return Some(false);
    }
    Some(name.is_empty())
}

/// Go's `scanChunk`: leading stars, then the pattern up to the next `*`
/// outside a class.
fn scan_chunk(mut pattern: &[char]) -> (bool, &[char], &[char]) {
    let mut star = false;
    while pattern.first() == Some(&'*') {
        pattern = pattern.get(1..).unwrap_or_default();
        star = true;
    }
    let mut in_range = false;
    let mut i = 0;
    while let Some(&c) = pattern.get(i) {
        match c {
            // A trailing backslash is reported by `match_chunk`.
            '\\' => {
                if i + 1 < pattern.len() {
                    i += 1;
                }
            }
            '[' => in_range = true,
            ']' => in_range = false,
            '*' if !in_range => break,
            _ => {}
        }
        i += 1;
    }
    let (chunk, rest) = pattern.split_at(i.min(pattern.len()));
    (star, chunk, rest)
}

/// Go's `matchChunk`: matches `chunk` at the start of `s`, returning what is
/// left of `s`. After a mismatch the chunk is still read to the end so a
/// malformed pattern is reported (`Err`) whether or not `s` ran out.
fn match_chunk<'a>(mut chunk: &[char], mut s: &'a [char]) -> Result<Option<&'a [char]>, ()> {
    let mut failed = false;
    while let Some(&c) = chunk.first() {
        if !failed && s.is_empty() {
            failed = true;
        }
        match c {
            '[' => {
                let mut r = '\0';
                if !failed && let Some((&ch, tail)) = s.split_first() {
                    r = ch;
                    s = tail;
                }
                chunk = chunk.get(1..).unwrap_or_default();
                let negated = chunk.first() == Some(&'^');
                if negated {
                    chunk = chunk.get(1..).unwrap_or_default();
                }
                let mut matched = false;
                let mut nrange = 0;
                loop {
                    if chunk.first() == Some(&']') && nrange > 0 {
                        chunk = chunk.get(1..).unwrap_or_default();
                        break;
                    }
                    let (lo, next) = get_esc(chunk)?;
                    chunk = next;
                    let mut hi = lo;
                    if chunk.first() == Some(&'-') {
                        let (h, next) = get_esc(chunk.get(1..).unwrap_or_default())?;
                        hi = h;
                        chunk = next;
                    }
                    if lo <= r && r <= hi {
                        matched = true;
                    }
                    nrange += 1;
                }
                if matched == negated {
                    failed = true;
                }
            }
            '?' => {
                if !failed && let Some((&ch, tail)) = s.split_first() {
                    if ch == '/' {
                        failed = true;
                    }
                    s = tail;
                }
                chunk = chunk.get(1..).unwrap_or_default();
            }
            _ => {
                if c == '\\' {
                    chunk = chunk.get(1..).unwrap_or_default();
                    if chunk.is_empty() {
                        return Err(());
                    }
                }
                if !failed && let Some((&ch, tail)) = s.split_first() {
                    if chunk.first() != Some(&ch) {
                        failed = true;
                    }
                    s = tail;
                }
                chunk = chunk.get(1..).unwrap_or_default();
            }
        }
    }
    Ok(if failed { None } else { Some(s) })
}

/// Go's `getEsc`: one (possibly escaped) class character. A class has to
/// be terminated, so running out of pattern after it is an error too.
fn get_esc(mut chunk: &[char]) -> Result<(char, &[char]), ()> {
    match chunk.first() {
        None | Some('-') | Some(']') => return Err(()),
        Some('\\') => {
            chunk = chunk.get(1..).unwrap_or_default();
        }
        _ => {}
    }
    let (&r, rest) = chunk.split_first().ok_or(())?;
    if rest.is_empty() {
        return Err(());
    }
    Ok((r, rest))
}
