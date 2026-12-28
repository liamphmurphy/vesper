//! Repository gate configuration, without `MarshalYAML` and
//! `ParseGateStorage` (the API's; `runs::pr_gates`
//! reaches those through its `PrGatesEngine` port, implemented in
//! `vesper-http-base`).

use std::collections::{BTreeMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use vesper_core::error::AppError;

use super::eval::{DiffFile, GateResult, STATUS_FAILED};
use super::{GATE_BUILD, GATE_CODEGEN_SYNC, GATE_LINT, GATE_TESTS};
use crate::chatmodels::subscription::go_path_clean;

pub const MAX_COMMANDS_PER_CATEGORY: usize = 8;
pub const MAX_V2_CHECKS: usize = 64;
pub const MAX_V2_ARTIFACTS: usize = 32;
pub const MAX_V2_SKIP_GLOBS: usize = 128;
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

fn default_true() -> bool {
    true
}

fn is_true(v: &bool) -> bool {
    *v
}

/// Parses a human-friendly duration string (`"15m"`, `"60s"`, `"1h"`,
/// `"1m30s"`, or raw integer seconds `"900"`) into non-negative seconds.
pub fn parse_human_duration_seconds(raw: &str) -> Result<i64, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Ok(0);
    }
    if s.bytes().all(|b| b.is_ascii_digit()) {
        return s
            .parse::<i64>()
            .map_err(|e| format!("invalid duration {raw:?}: {e}"));
    }
    let mut total: i64 = 0;
    let mut num_buf = String::new();
    let mut saw_unit = false;
    for ch in s.chars() {
        if ch.is_ascii_digit() {
            num_buf.push(ch);
        } else {
            if num_buf.is_empty() {
                return Err(format!("invalid duration {raw:?}"));
            }
            let val = num_buf
                .parse::<i64>()
                .map_err(|e| format!("invalid duration {raw:?}: {e}"))?;
            num_buf.clear();
            let mult = match ch {
                's' | 'S' => 1i64,
                'm' | 'M' => 60i64,
                'h' | 'H' => 3600i64,
                _ => return Err(format!("unsupported duration unit {ch:?} in {raw:?}")),
            };
            total = val
                .checked_mul(mult)
                .and_then(|v| total.checked_add(v))
                .ok_or_else(|| format!("duration overflow in {raw:?}"))?;
            saw_unit = true;
        }
    }
    if !num_buf.is_empty() || !saw_unit {
        return Err(format!("invalid duration {raw:?}"));
    }
    Ok(total)
}

/// Compiled-program size cap for repo-supplied patterns. The `regex` crate's
/// default (10 MiB) rejects some patterns RE2 accepts; bounded repeats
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
/// bool) into a string field, so a gates.yaml with `name: 2024`,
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

/// `deserialize_with` for `paths`: named path-set map of scalar string lists.
fn scalar_paths_map<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<BTreeMap<String, Vec<String>>, D::Error> {
    let raw = Option::<BTreeMap<String, Option<Vec<Scalar>>>>::deserialize(d)?.unwrap_or_default();
    Ok(raw
        .into_iter()
        .map(|(k, v)| (k, v.unwrap_or_default().into_iter().map(|s| s.0).collect()))
        .collect())
}

/// A single repository verification command. Fields
/// serialize in a fixed order and omit empty values, followed by optional v2
/// execution metadata.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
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
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "scalar_string"
    )]
    pub id: String,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "scalar_strings"
    )]
    pub needs: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "scalar_string"
    )]
    pub pool: String,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "scalar_strings"
    )]
    pub skip_if_only: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "scalar_string"
    )]
    pub run_where: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "scalar_string"
    )]
    pub ci_job: String,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub hermetic: bool,
}

impl Default for CommandSpec {
    fn default() -> Self {
        Self {
            name: String::new(),
            dir: String::new(),
            run: String::new(),
            lane: String::new(),
            when_changed: Vec::new(),
            timeout_seconds: 0,
            id: String::new(),
            needs: Vec::new(),
            pool: String::new(),
            skip_if_only: Vec::new(),
            run_where: String::new(),
            ci_job: String::new(),
            hermetic: true,
        }
    }
}

/// Shared build artifact declared once in a `version: 2` `.vesper/gates.yaml`
/// and referenced by checks via `artifact:<id>` in `needs`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactSpec {
    #[serde(default, deserialize_with = "scalar_string")]
    pub id: String,
    #[serde(default, deserialize_with = "scalar_string")]
    pub build: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "scalar_string"
    )]
    pub key: String,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "scalar_strings"
    )]
    pub outputs: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "scalar_strings"
    )]
    pub needs: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "scalar_string"
    )]
    pub timeout: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub timeout_seconds: i64,
}

/// One verification check declared in a `version: 2` `.vesper/gates.yaml`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckSpec {
    #[serde(default, deserialize_with = "scalar_string")]
    pub id: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "scalar_string"
    )]
    pub name: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "scalar_string"
    )]
    pub category: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "scalar_string"
    )]
    pub gate: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "scalar_string"
    )]
    pub run: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "scalar_string"
    )]
    pub dir: String,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "scalar_strings"
    )]
    pub needs: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "scalar_string"
    )]
    pub pool: String,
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
    pub skip_if_only: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "scalar_strings"
    )]
    pub when_changed: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "scalar_string"
    )]
    pub timeout: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub timeout_seconds: i64,
    #[serde(
        default,
        rename = "where",
        skip_serializing_if = "String::is_empty",
        deserialize_with = "scalar_string"
    )]
    pub r#where: String,
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "scalar_string"
    )]
    pub ci_job: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hermetic: Option<bool>,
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
        || lower.contains("vesper_changed rust ")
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
    let p = cmd.pool.trim().to_lowercase();
    if !p.is_empty() {
        return p;
    }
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
        || lower.contains("vesper_changed js ")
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
/// Vesper (`repository_push_policies.gate_config`). The `commands` struct is
/// never dropped when empty, so it is always serialized.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoConfig {
    #[serde(default, skip_serializing_if = "is_zero")]
    pub version: i64,
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        deserialize_with = "scalar_paths_map"
    )]
    pub paths: BTreeMap<String, Vec<String>>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "vesper_harness::gocompat::null_default"
    )]
    pub artifacts: Vec<ArtifactSpec>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "vesper_harness::gocompat::null_default"
    )]
    pub checks: Vec<CheckSpec>,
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
    /// Maximum allowed size in bytes for raw non-LFS binary files added or
    /// modified in a PR. Catches agents committing oversized assets outside
    /// `.gitattributes` / Git LFS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_non_lfs_binary_bytes: Option<u64>,
    /// Path globs whose matching files must be tracked via Git LFS (`.gitattributes`).
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "scalar_strings"
    )]
    pub lfs_required_globs: Vec<String>,
}

/// The effective repository configuration after the 3-tier merge.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ResolvedConfig {
    pub config: RepoConfig,
    pub primary_source: String,
    #[serde(rename = "category_sources")]
    pub category_src: BTreeMap<String, String>,
}

fn parse_check_category_token(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "build" => Some("build"),
        "lint" => Some("lint"),
        "tests" | "test" => Some("tests"),
        "codegen" | "codegen_sync" => Some("codegen"),
        _ => None,
    }
}

fn resolve_check_category(id: &str, gate: &str, category: &str) -> Result<&'static str, String> {
    let g_trim = gate.trim();
    let c_trim = category.trim();
    match (!g_trim.is_empty(), !c_trim.is_empty()) {
        (true, true) => {
            let g = parse_check_category_token(g_trim)
                .ok_or_else(|| format!("invalid gate {g_trim:?} on check {id:?}"))?;
            let c = parse_check_category_token(c_trim)
                .ok_or_else(|| format!("invalid category {c_trim:?} on check {id:?}"))?;
            if g != c {
                return Err(format!(
                    "check {id:?} has conflicting gate {g_trim:?} and category {c_trim:?}"
                ));
            }
            Ok(g)
        }
        (true, false) => parse_check_category_token(g_trim)
            .ok_or_else(|| format!("invalid gate {g_trim:?} on check {id:?}")),
        (false, true) => parse_check_category_token(c_trim)
            .ok_or_else(|| format!("invalid category {c_trim:?} on check {id:?}")),
        (false, false) => {
            let lower = id.to_ascii_lowercase();
            if lower.contains("lint") {
                Ok("lint")
            } else if lower.contains("test") {
                Ok("tests")
            } else if lower.contains("build") {
                Ok("build")
            } else if lower.contains("codegen") {
                Ok("codegen")
            } else {
                Err(format!(
                    "check {id:?} must specify gate or category (build, lint, tests, or codegen)"
                ))
            }
        }
    }
}

fn is_inline_glob_or_path(s: &str) -> bool {
    s.contains('/') || s.contains('*') || s.contains('?') || s.contains('[') || s.contains('.')
}

fn expand_skip_if_only(
    entries: &[String],
    paths: &BTreeMap<String, Vec<String>>,
    owner: &str,
    field: &str,
) -> Result<Vec<String>, AppError> {
    let mut expanded = Vec::new();
    for entry in clean_string_list(entries) {
        if let Some(set_globs) = paths.get(&entry) {
            expanded.extend(set_globs.iter().cloned());
        } else if is_inline_glob_or_path(&entry) {
            expanded.push(entry);
        } else {
            return Err(AppError::invalid(
                field,
                format!("{owner} skip_if_only references unknown path set {entry:?}"),
            ));
        }
    }
    let out = clean_string_list(&expanded);
    if out.len() > MAX_V2_SKIP_GLOBS {
        return Err(AppError::invalid(
            field,
            format!("at most {MAX_V2_SKIP_GLOBS} expanded skip_if_only globs"),
        ));
    }
    Ok(out)
}

impl RepoConfig {
    /// Whether it specifies no commands, v2 checks/artifacts/paths, patterns, or globs.
    pub fn is_empty(&self) -> bool {
        self.paths.is_empty()
            && self.artifacts.is_empty()
            && self.checks.is_empty()
            && self.commands.build.is_empty()
            && self.commands.lint.is_empty()
            && self.commands.tests.is_empty()
            && self.commands.codegen.is_empty()
            && self.forbidden_patterns.is_empty()
            && self.test_globs.is_empty()
            && self.ignore_globs.is_empty()
            && self.max_non_lfs_binary_bytes.is_none()
            && self.lfs_required_globs.is_empty()
    }

    /// Trims fields, checks limits, verifies regex syntax and keeps dirs
    /// inside the checkout. Supports both
    /// `version: 1` (`commands`) and `version: 2` (`paths`, `artifacts`,
    /// `checks` lowered into `commands`).
    pub fn normalize_and_validate(&mut self) -> Result<(), AppError> {
        if self.version == 0 {
            self.version = 1;
        }
        if self.version != 1 && self.version != 2 {
            return Err(AppError::invalid(
                "gate_config.version",
                "only version 1 or 2 is supported",
            ));
        }
        if self.version == 1
            && (!self.paths.is_empty() || !self.artifacts.is_empty() || !self.checks.is_empty())
        {
            return Err(AppError::invalid(
                "gate_config.version",
                "paths, artifacts, and checks require version: 2",
            ));
        }

        if self.version == 2 {
            self.normalize_and_validate_v2()?;
        }

        let max_cmds = if self.version == 1 {
            MAX_COMMANDS_PER_CATEGORY
        } else {
            MAX_V2_CHECKS
        };
        for (cat, list) in [
            ("build", &mut self.commands.build),
            ("lint", &mut self.commands.lint),
            ("tests", &mut self.commands.tests),
            ("codegen", &mut self.commands.codegen),
        ] {
            let field = format!("gate_config.commands.{cat}");
            if list.len() > max_cmds {
                return Err(AppError::invalid(
                    &field,
                    format!("at most {max_cmds} commands per category"),
                ));
            }
            for (i, cmd) in list.iter_mut().enumerate() {
                cmd.id = cmd.id.trim().to_string();
                cmd.name = cmd.name.trim().to_string();
                cmd.run = cmd.run.trim().to_string();
                cmd.dir = cmd.dir.trim().to_string();
                cmd.lane = cmd.lane.trim().to_lowercase();
                cmd.pool = cmd.pool.trim().to_lowercase();
                cmd.ci_job = cmd.ci_job.trim().to_string();
                cmd.run_where = cmd.run_where.trim().to_lowercase();
                cmd.needs = clean_string_list(&cmd.needs);
                if !cmd.lane.is_empty() && !LANE_NAME_RE.is_match(&cmd.lane) {
                    return Err(AppError::invalid(
                        &field,
                        format!(
                            "lane {} must be 1–40 lowercase letters, digits, '.', '_' or '-'",
                            vesper_harness::gocompat::go_quote(&cmd.lane)
                        ),
                    ));
                }
                if !cmd.pool.is_empty() && !LANE_NAME_RE.is_match(&cmd.pool) {
                    return Err(AppError::invalid(
                        &field,
                        format!(
                            "pool {} must be 1–40 lowercase letters, digits, '.', '_' or '-'",
                            vesper_harness::gocompat::go_quote(&cmd.pool)
                        ),
                    ));
                }
                if !cmd.run_where.is_empty()
                    && !matches!(cmd.run_where.as_str(), "local" | "ci" | "both")
                {
                    return Err(AppError::invalid(
                        &field,
                        format!(
                            "run_where {} must be local, ci, or both",
                            vesper_harness::gocompat::go_quote(&cmd.run_where)
                        ),
                    ));
                }
                let allow_empty_run = self.version == 2 && cmd.run_where == "ci";
                if cmd.run.is_empty() && !allow_empty_run {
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
                    cmd.name = if !cmd.id.is_empty() {
                        cmd.id.clone()
                    } else {
                        format!("{cat} #{}", i + 1)
                    };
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
                if !cmd.skip_if_only.is_empty() {
                    cmd.skip_if_only = expand_skip_if_only(
                        &cmd.skip_if_only,
                        &self.paths,
                        &format!("command {:?}", cmd.name),
                        &field,
                    )?;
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
        if let Some(limit) = self.max_non_lfs_binary_bytes
            && limit == 0
        {
            return Err(AppError::invalid(
                "gate_config.max_non_lfs_binary_bytes",
                "must be a positive byte count when set",
            ));
        }
        self.lfs_required_globs = clean_string_list(&self.lfs_required_globs);
        if self.lfs_required_globs.len() > MAX_GLOBS_PER_LIST {
            return Err(AppError::invalid(
                "gate_config.lfs_required_globs",
                format!("at most {MAX_GLOBS_PER_LIST} globs"),
            ));
        }
        Ok(())
    }

    fn normalize_and_validate_v2(&mut self) -> Result<(), AppError> {
        let mut cleaned_paths = BTreeMap::new();
        for (raw_name, raw_globs) in &self.paths {
            let name = raw_name.trim().to_string();
            if name.is_empty() || !LANE_NAME_RE.is_match(&name) {
                return Err(AppError::invalid(
                    "gate_config.paths",
                    format!("path set name {raw_name:?} must match ^[a-z0-9][a-z0-9._-]{{0,39}}$"),
                ));
            }
            let globs = clean_string_list(raw_globs);
            if globs.is_empty() {
                return Err(AppError::invalid(
                    "gate_config.paths",
                    format!("path set {name:?} must contain at least one glob"),
                ));
            }
            if globs.len() > MAX_GLOBS_PER_LIST {
                return Err(AppError::invalid(
                    "gate_config.paths",
                    format!("path set {name:?} exceeds {MAX_GLOBS_PER_LIST} globs"),
                ));
            }
            cleaned_paths.insert(name, globs);
        }
        self.paths = cleaned_paths;

        if self.artifacts.len() > MAX_V2_ARTIFACTS {
            return Err(AppError::invalid(
                "gate_config.artifacts",
                format!("at most {MAX_V2_ARTIFACTS} artifacts"),
            ));
        }
        let mut artifact_ids = HashSet::new();
        for (i, art) in self.artifacts.iter_mut().enumerate() {
            let field = "gate_config.artifacts";
            art.id = art.id.trim().to_string();
            if art.id.is_empty() || !LANE_NAME_RE.is_match(&art.id) {
                return Err(AppError::invalid(
                    field,
                    format!(
                        "artifact #{} id {:?} must match ^[a-z0-9][a-z0-9._-]{{0,39}}$",
                        i + 1,
                        art.id
                    ),
                ));
            }
            if !artifact_ids.insert(art.id.clone()) {
                return Err(AppError::invalid(
                    field,
                    format!("duplicate artifact id {:?}", art.id),
                ));
            }
            art.build = art.build.trim().to_string();
            if art.build.is_empty() {
                return Err(AppError::invalid(
                    field,
                    format!("artifact {:?} requires a non-empty build command", art.id),
                ));
            }
            if art.build.len() > MAX_COMMAND_RUN_LEN {
                return Err(AppError::invalid(
                    field,
                    format!(
                        "artifact {:?} build exceeds {MAX_COMMAND_RUN_LEN} chars",
                        art.id
                    ),
                ));
            }
            art.key = art.key.trim().to_string();
            if art.key.len() > MAX_COMMAND_RUN_LEN {
                return Err(AppError::invalid(
                    field,
                    format!(
                        "artifact {:?} key exceeds {MAX_COMMAND_RUN_LEN} chars",
                        art.id
                    ),
                ));
            }
            let raw_outputs = clean_string_list(&art.outputs);
            if raw_outputs.is_empty() {
                return Err(AppError::invalid(
                    field,
                    format!("artifact {:?} requires at least one output path", art.id),
                ));
            }
            let mut cleaned_outputs = Vec::with_capacity(raw_outputs.len());
            for out in raw_outputs {
                let cleaned = go_path_clean(&out);
                if cleaned.is_empty()
                    || cleaned == "."
                    || cleaned.starts_with('/')
                    || cleaned == ".."
                    || cleaned.starts_with("../")
                {
                    return Err(AppError::invalid(
                        field,
                        format!(
                            "artifact {:?} output {out:?} must be a relative path inside the repository",
                            art.id
                        ),
                    ));
                }
                cleaned_outputs.push(cleaned);
            }
            art.outputs = cleaned_outputs;
            art.needs = clean_string_list(&art.needs);
            art.timeout = art.timeout.trim().to_string();
            if !art.timeout.is_empty() {
                let secs = parse_human_duration_seconds(&art.timeout)
                    .map_err(|e| AppError::invalid(field, format!("artifact {:?}: {e}", art.id)))?;
                if art.timeout_seconds != 0 && art.timeout_seconds != secs {
                    return Err(AppError::invalid(
                        field,
                        format!(
                            "artifact {:?} has conflicting timeout ({}) and timeout_seconds ({})",
                            art.id, art.timeout, art.timeout_seconds
                        ),
                    ));
                }
                art.timeout_seconds = secs;
            }
            if art.timeout_seconds < 0 || art.timeout_seconds > MAX_COMMAND_TIMEOUT_S {
                return Err(AppError::invalid(
                    field,
                    format!(
                        "artifact {:?} timeout_seconds must be 0..{MAX_COMMAND_TIMEOUT_S}",
                        art.id
                    ),
                ));
            }
        }

        if self.checks.len() > MAX_V2_CHECKS {
            return Err(AppError::invalid(
                "gate_config.checks",
                format!("at most {MAX_V2_CHECKS} checks"),
            ));
        }
        let mut check_ids = HashSet::new();
        let mut lowered = CommandSet::default();
        for (i, ch) in self.checks.iter_mut().enumerate() {
            let field = "gate_config.checks";
            ch.id = ch.id.trim().to_string();
            if ch.id.is_empty() || !LANE_NAME_RE.is_match(&ch.id) {
                return Err(AppError::invalid(
                    field,
                    format!(
                        "check #{} id {:?} must match ^[a-z0-9][a-z0-9._-]{{0,39}}$",
                        i + 1,
                        ch.id
                    ),
                ));
            }
            if !check_ids.insert(ch.id.clone()) {
                return Err(AppError::invalid(
                    field,
                    format!("duplicate check id {:?}", ch.id),
                ));
            }
            let cat = resolve_check_category(&ch.id, &ch.gate, &ch.category)
                .map_err(|msg| AppError::invalid(field, msg))?;
            ch.category = cat.to_string();
            ch.gate = ch.gate.trim().to_ascii_lowercase();
            ch.name = ch.name.trim().to_string();
            if ch.name.is_empty() {
                ch.name = ch.id.clone();
            }
            if ch.name.len() > 100 {
                return Err(AppError::invalid(
                    field,
                    format!("check {:?} name at most 100 characters", ch.id),
                ));
            }
            ch.r#where = ch.r#where.trim().to_ascii_lowercase();
            if ch.r#where.is_empty() {
                ch.r#where = "local".to_string();
            }
            if !matches!(ch.r#where.as_str(), "local" | "ci" | "both") {
                return Err(AppError::invalid(
                    field,
                    format!(
                        "check {:?} where {:?} must be local, ci, or both",
                        ch.id, ch.r#where
                    ),
                ));
            }
            ch.run = ch.run.trim().to_string();
            if ch.r#where != "ci" && ch.run.is_empty() {
                return Err(AppError::invalid(
                    field,
                    format!(
                        "check {:?} requires a non-empty run string unless where is \"ci\"",
                        ch.id
                    ),
                ));
            }
            if ch.run.len() > MAX_COMMAND_RUN_LEN {
                return Err(AppError::invalid(
                    field,
                    format!("check {:?} run exceeds {MAX_COMMAND_RUN_LEN} chars", ch.id),
                ));
            }
            ch.dir = ch.dir.trim().to_string();
            if !ch.dir.is_empty() {
                let mut cleaned = go_path_clean(&ch.dir);
                if cleaned.starts_with('/') || cleaned == ".." || cleaned.starts_with("../") {
                    return Err(AppError::invalid(
                        field,
                        format!(
                            "check {:?} dir {:?} must be relative inside the repository",
                            ch.id, ch.dir
                        ),
                    ));
                }
                if cleaned == "." {
                    cleaned.clear();
                }
                ch.dir = cleaned;
            }
            ch.pool = ch.pool.trim().to_lowercase();
            if !ch.pool.is_empty() && !LANE_NAME_RE.is_match(&ch.pool) {
                return Err(AppError::invalid(
                    field,
                    format!(
                        "check {:?} pool {:?} must be 1–40 lowercase letters, digits, '.', '_' or '-'",
                        ch.id, ch.pool
                    ),
                ));
            }
            ch.lane = ch.lane.trim().to_lowercase();
            if !ch.lane.is_empty() && !LANE_NAME_RE.is_match(&ch.lane) {
                return Err(AppError::invalid(
                    field,
                    format!(
                        "check {:?} lane {:?} must be 1–40 lowercase letters, digits, '.', '_' or '-'",
                        ch.id, ch.lane
                    ),
                ));
            }
            ch.ci_job = ch.ci_job.trim().to_string();
            ch.needs = clean_string_list(&ch.needs);
            for need in &ch.needs {
                if let Some(art_id) = need.strip_prefix("artifact:")
                    && (art_id.is_empty() || !artifact_ids.contains(art_id))
                {
                    return Err(AppError::invalid(
                        field,
                        format!("check {:?} needs unknown artifact {art_id:?}", ch.id),
                    ));
                }
            }
            ch.when_changed = clean_string_list(&ch.when_changed);
            if ch.when_changed.len() > MAX_GLOBS_PER_LIST {
                return Err(AppError::invalid(
                    field,
                    format!(
                        "check {:?} exceeds {MAX_GLOBS_PER_LIST} when_changed globs",
                        ch.id
                    ),
                ));
            }
            ch.skip_if_only = clean_string_list(&ch.skip_if_only);
            let expanded_skip = expand_skip_if_only(
                &ch.skip_if_only,
                &self.paths,
                &format!("check {:?}", ch.id),
                field,
            )?;

            ch.timeout = ch.timeout.trim().to_string();
            if !ch.timeout.is_empty() {
                let secs = parse_human_duration_seconds(&ch.timeout)
                    .map_err(|e| AppError::invalid(field, format!("check {:?}: {e}", ch.id)))?;
                if ch.timeout_seconds != 0 && ch.timeout_seconds != secs {
                    return Err(AppError::invalid(
                        field,
                        format!(
                            "check {:?} has conflicting timeout ({}) and timeout_seconds ({})",
                            ch.id, ch.timeout, ch.timeout_seconds
                        ),
                    ));
                }
                ch.timeout_seconds = secs;
            }
            if ch.timeout_seconds < 0 || ch.timeout_seconds > MAX_COMMAND_TIMEOUT_S {
                return Err(AppError::invalid(
                    field,
                    format!(
                        "check {:?} timeout_seconds must be 0..{MAX_COMMAND_TIMEOUT_S}",
                        ch.id
                    ),
                ));
            }

            let lowered_spec = CommandSpec {
                id: ch.id.clone(),
                name: ch.name.clone(),
                dir: ch.dir.clone(),
                run: ch.run.clone(),
                lane: ch.lane.clone(),
                when_changed: ch.when_changed.clone(),
                timeout_seconds: ch.timeout_seconds,
                needs: ch.needs.clone(),
                pool: ch.pool.clone(),
                skip_if_only: expanded_skip,
                run_where: ch.r#where.clone(),
                ci_job: ch.ci_job.clone(),
                hermetic: ch.hermetic.unwrap_or(true),
            };
            match cat {
                "build" => lowered.build.push(lowered_spec),
                "lint" => lowered.lint.push(lowered_spec),
                "tests" => lowered.tests.push(lowered_spec),
                "codegen" => lowered.codegen.push(lowered_spec),
                _ => {}
            }
        }

        let commands_empty = self.commands.build.is_empty()
            && self.commands.lint.is_empty()
            && self.commands.tests.is_empty()
            && self.commands.codegen.is_empty();
        if !self.checks.is_empty() && commands_empty {
            self.commands = lowered;
        }
        Ok(())
    }
}

/// Decodes a stored JSON repository override:
/// empty for nothing, `{}`, `null` or undecodable input.
pub fn parse_repo_config_json(raw: &serde_json::Value) -> RepoConfig {
    match raw {
        serde_json::Value::Null => RepoConfig::default(),
        serde_json::Value::Object(m) if m.is_empty() => RepoConfig::default(),
        v => serde_json::from_value(v.clone()).unwrap_or_default(),
    }
}

/// The keys yaml.v3's `KnownFields(true)` accepts at each level.
const CONFIG_KEYS_V1: &[&str] = &[
    "version",
    "commands",
    "forbidden_patterns",
    "test_globs",
    "ignore_globs",
    "max_non_lfs_binary_bytes",
    "lfs_required_globs",
];
const CONFIG_KEYS_V2: &[&str] = &[
    "version",
    "paths",
    "artifacts",
    "checks",
    "commands",
    "forbidden_patterns",
    "test_globs",
    "ignore_globs",
    "max_non_lfs_binary_bytes",
    "lfs_required_globs",
];
const COMMAND_SET_KEYS: &[&str] = &["build", "lint", "tests", "codegen"];
const COMMAND_KEYS_V1: &[&str] = &[
    "name",
    "dir",
    "run",
    "lane",
    "when_changed",
    "timeout_seconds",
    "hermetic",
];
const COMMAND_KEYS_V2: &[&str] = &[
    "id",
    "name",
    "dir",
    "run",
    "lane",
    "when_changed",
    "timeout_seconds",
    "needs",
    "pool",
    "skip_if_only",
    "run_where",
    "ci_job",
    "hermetic",
];
const ARTIFACT_KEYS: &[&str] = &[
    "id",
    "build",
    "key",
    "outputs",
    "needs",
    "timeout",
    "timeout_seconds",
];
const CHECK_KEYS: &[&str] = &[
    "id",
    "name",
    "category",
    "gate",
    "run",
    "dir",
    "needs",
    "pool",
    "lane",
    "skip_if_only",
    "when_changed",
    "timeout",
    "timeout_seconds",
    "where",
    "ci_job",
    "hermetic",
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
    let is_v2 = doc.get("version").and_then(|v| v.as_i64()) == Some(2);
    let cfg_keys = if is_v2 {
        CONFIG_KEYS_V2
    } else {
        CONFIG_KEYS_V1
    };
    let cmd_keys = if is_v2 {
        COMMAND_KEYS_V2
    } else {
        COMMAND_KEYS_V1
    };
    known_fields(doc, cfg_keys, "prgates.RepoConfig")?;
    if let Some(cmds) = doc.get("commands") {
        known_fields(cmds, COMMAND_SET_KEYS, "prgates.CommandSet")?;
        for cat in COMMAND_SET_KEYS {
            if let Some(list) = cmds.get(*cat).and_then(|l| l.as_sequence()) {
                for c in list {
                    known_fields(c, cmd_keys, "prgates.CommandSpec")?;
                }
            }
        }
    }
    if is_v2 {
        if let Some(list) = doc.get("artifacts").and_then(|l| l.as_sequence()) {
            for a in list {
                known_fields(a, ARTIFACT_KEYS, "prgates.ArtifactSpec")?;
            }
        }
        if let Some(list) = doc.get("checks").and_then(|l| l.as_sequence()) {
            for ch in list {
                known_fields(ch, CHECK_KEYS, "prgates.CheckSpec")?;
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

/// Parses and strictly validates a `.vesper/gates.yaml` document. An empty
/// document is version 1 with nothing configured.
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
    let resolved_version = [over, checked_in, inferred]
        .into_iter()
        .filter(|c| !c.is_empty())
        .map(|c| c.version)
        .max()
        .unwrap_or(1)
        .max(1);
    let mut res = ResolvedConfig {
        config: RepoConfig {
            version: resolved_version,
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

    // Carry forward v2 named path sets, artifacts, and checks (repo settings
    // override checked-in definitions by name/id).
    for tier in [inferred, checked_in, over] {
        for (k, v) in &tier.paths {
            res.config.paths.insert(k.clone(), v.clone());
        }
    }
    let mut seen_art = HashSet::new();
    for art in over.artifacts.iter().chain(&checked_in.artifacts) {
        if seen_art.insert(art.id.clone()) {
            res.config.artifacts.push(art.clone());
        }
    }
    for (cat_gate, cat_name) in [
        (GATE_BUILD, "build"),
        (GATE_LINT, "lint"),
        (GATE_TESTS, "tests"),
        (GATE_CODEGEN_SYNC, "codegen"),
    ] {
        let src = res
            .category_src
            .get(cat_gate)
            .map(String::as_str)
            .unwrap_or_default();
        let tier_checks = match src {
            SOURCE_REPO_SETTINGS => &over.checks,
            SOURCE_CHECKED_IN_YAML => &checked_in.checks,
            _ => &inferred.checks,
        };
        for ch in tier_checks {
            if ch.category == cat_name
                || resolve_check_category(&ch.id, &ch.gate, &ch.category).ok() == Some(cat_name)
            {
                res.config.checks.push(ch.clone());
            }
        }
    }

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
    res.config.max_non_lfs_binary_bytes = over
        .max_non_lfs_binary_bytes
        .or(checked_in.max_non_lfs_binary_bytes)
        .or(inferred.max_non_lfs_binary_bytes);
    res.config.lfs_required_globs = merge_unique_strings(&[
        &over.lfs_required_globs,
        &checked_in.lfs_required_globs,
        &inferred.lfs_required_globs,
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

/// Whether `cmd` should run given `changed_paths`.
///
/// - `skip_if_only` (v2 inverted skip): skips (`false`) **only** when
///   `changed_paths` is non-empty and **every** changed path matches at least
///   one glob in `cmd.skip_if_only`. Any unknown new file or directory fails
///   the `.all(...)` test and runs the check by default.
/// - `when_changed` (v1 positive filter): when non-empty, requires at least one
///   changed path to match `cmd.when_changed`.
pub fn command_matches_changed(cmd: &CommandSpec, changed_paths: &[String]) -> bool {
    if !cmd.skip_if_only.is_empty()
        && !changed_paths.is_empty()
        && changed_paths
            .iter()
            .all(|p| match_any_glob(&cmd.skip_if_only, p))
    {
        return false;
    }
    if !cmd.when_changed.is_empty()
        && !changed_paths
            .iter()
            .any(|p| match_any_glob(&cmd.when_changed, p))
    {
        return false;
    }
    true
}

/// Matches a glob against one path segment (`path.Match` semantics): `None`
/// for a malformed pattern, which callers treat as "no match".
///
/// The chunk algorithm (`scan_chunk`, `match_chunk`, `get_esc`) keeps
/// matching polynomial: a `*` only retries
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

/// Leading stars, then the pattern up to the next `*`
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

/// Matches `chunk` at the start of `s`, returning what is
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

/// One (possibly escaped) class character. A class has to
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
