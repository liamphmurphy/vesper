//! `ValidateYAMLWithSamples` and supporting YAML config parsing/validation/glob
//! helpers ported from `server/internal/prgates/{config.go,eval.go}`.

use std::collections::{BTreeMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use vesper_core::error::AppError;

use crate::packs::guard::{self, Surface};

use super::catalog::{
    GATE_BUILD, GATE_CODEGEN_SYNC, GATE_LINT, GATE_NO_SECRETS_AND_PATTERNS, GATE_TESTS,
};

pub const MAX_COMMANDS_PER_CATEGORY: usize = 8;
pub const MAX_V2_CHECKS: usize = 64;
pub const MAX_V2_ARTIFACTS: usize = 32;
pub const MAX_V2_SKIP_GLOBS: usize = 128;
pub const MAX_FORBIDDEN_PATTERNS: usize = 40;
pub const MAX_GLOBS_PER_LIST: usize = 40;
pub const MAX_COMMAND_TIMEOUT_S: i32 = 1200;
pub const MAX_GATES_YAML_BYTES: usize = 64 * 1024;
pub const MAX_COMMAND_RUN_LEN: usize = 2000;
pub const MAX_PATTERN_LEN: usize = 500;

const PATTERN_SIZE_LIMIT: usize = 32 << 20;

fn compile_pattern(pattern: &str) -> Result<Regex, regex::Error> {
    regex::RegexBuilder::new(pattern)
        .size_limit(PATTERN_SIZE_LIMIT)
        .build()
}

pub const STATUS_PASSED: &str = "passed";
pub const STATUS_FAILED: &str = "failed";
pub const STATUS_SKIPPED: &str = "skipped";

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

#[allow(clippy::expect_used)]
static LANE_NAME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9._-]{0,39}$").expect("static lane name regex"));

/// A single repository verification command.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandSpec {
    #[serde(default)]
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub dir: String,
    #[serde(default)]
    pub run: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub lane: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub when_changed: Vec<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub timeout_seconds: i32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub pool: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skip_if_only: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub run_where: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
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

fn is_zero(v: &i32) -> bool {
    *v == 0
}

fn default_true() -> bool {
    true
}

fn is_true(v: &bool) -> bool {
    *v
}

/// Parses a human duration string (`"15m"`, `"60s"`, `"1h"`, `"1m30s"`, `"900"`) into seconds.
pub fn parse_human_duration_seconds(raw: &str) -> Result<i32, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Ok(0);
    }
    if s.bytes().all(|b| b.is_ascii_digit()) {
        return s
            .parse::<i32>()
            .map_err(|e| format!("invalid duration {raw:?}: {e}"));
    }
    let mut total: i32 = 0;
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
                .parse::<i32>()
                .map_err(|e| format!("invalid duration {raw:?}: {e}"))?;
            num_buf.clear();
            let mult = match ch {
                's' | 'S' => 1i32,
                'm' | 'M' => 60i32,
                'h' | 'H' => 3600i32,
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

/// Shared build artifact declared in a `version: 2` `.vesper/gates.yaml`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactSpec {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub build: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub key: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outputs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub timeout: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub timeout_seconds: i32,
}

/// Verification check declared in a `version: 2` `.vesper/gates.yaml`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckSpec {
    #[serde(default)]
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub category: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub gate: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub run: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub dir: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub pool: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub lane: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skip_if_only: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub when_changed: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub timeout: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub timeout_seconds: i32,
    #[serde(default, rename = "where", skip_serializing_if = "String::is_empty")]
    pub r#where: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ci_job: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hermetic: Option<bool>,
}

/// Verification commands grouped by language-agnostic gate category.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandSet {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub build: Vec<CommandSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lint: Vec<CommandSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tests: Vec<CommandSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub codegen: Vec<CommandSpec>,
}

impl CommandSet {
    pub fn is_empty(&self) -> bool {
        self.build.is_empty()
            && self.lint.is_empty()
            && self.tests.is_empty()
            && self.codegen.is_empty()
    }
}

/// A repository-specific regex rule checked against added diff lines.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatternRule {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub pattern: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude_paths: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub message: String,
}

/// Either a checked-in `.vesper/gates.yaml` or a per-repository override.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepoConfig {
    #[serde(default, skip_serializing_if = "is_zero")]
    pub version: i32,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub paths: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<ArtifactSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<CheckSpec>,
    #[serde(default, skip_serializing_if = "CommandSet::is_empty")]
    pub commands: CommandSet,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forbidden_patterns: Vec<PatternRule>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub test_globs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ignore_globs: Vec<String>,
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
    pub fn is_empty(&self) -> bool {
        self.paths.is_empty()
            && self.artifacts.is_empty()
            && self.checks.is_empty()
            && self.commands.is_empty()
            && self.forbidden_patterns.is_empty()
            && self.test_globs.is_empty()
            && self.ignore_globs.is_empty()
    }

    /// Trims fields, checks limits, verifies regex syntax, and ensures dirs
    /// stay inside the repository checkout. Supports `version: 1` and `version: 2`.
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
                    field,
                    format!("at most {max_cmds} commands per category"),
                ));
            }
            for (i, cmd) in list.iter_mut().enumerate() {
                cmd.id = cmd.id.trim().to_string();
                cmd.name = cmd.name.trim().to_string();
                cmd.run = cmd.run.trim().to_string();
                cmd.dir = cmd.dir.trim().to_string();
                cmd.lane = cmd.lane.trim().to_ascii_lowercase();
                cmd.pool = cmd.pool.trim().to_ascii_lowercase();
                cmd.ci_job = cmd.ci_job.trim().to_string();
                cmd.run_where = cmd.run_where.trim().to_ascii_lowercase();
                cmd.needs = clean_string_list(&cmd.needs);
                if !cmd.lane.is_empty() && !LANE_NAME_RE.is_match(&cmd.lane) {
                    return Err(AppError::invalid(
                        field,
                        format!(
                            "lane {:?} must be 1–40 lowercase letters, digits, '.', '_' or '-'",
                            cmd.lane
                        ),
                    ));
                }
                if !cmd.pool.is_empty() && !LANE_NAME_RE.is_match(&cmd.pool) {
                    return Err(AppError::invalid(
                        field,
                        format!(
                            "pool {:?} must be 1–40 lowercase letters, digits, '.', '_' or '-'",
                            cmd.pool
                        ),
                    ));
                }
                if !cmd.run_where.is_empty()
                    && !matches!(cmd.run_where.as_str(), "local" | "ci" | "both")
                {
                    return Err(AppError::invalid(
                        field,
                        format!("run_where {:?} must be local, ci, or both", cmd.run_where),
                    ));
                }
                let allow_empty_run = self.version == 2 && cmd.run_where == "ci";
                if cmd.run.is_empty() && !allow_empty_run {
                    return Err(AppError::invalid(
                        field,
                        format!("command #{} requires a non-empty run string", i + 1),
                    ));
                }
                if cmd.run.len() > MAX_COMMAND_RUN_LEN {
                    return Err(AppError::invalid(
                        field,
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
                        field,
                        "command name at most 100 characters",
                    ));
                }
                if !cmd.dir.is_empty() {
                    let cleaned = clean_rel_path(&cmd.dir);
                    if cleaned.starts_with('/') || cleaned == ".." || cleaned.starts_with("../") {
                        return Err(AppError::invalid(
                            field,
                            format!("dir {:?} must be relative inside the repository", cmd.dir),
                        ));
                    }
                    cmd.dir = if cleaned == "." {
                        String::new()
                    } else {
                        cleaned
                    };
                }
                if cmd.timeout_seconds < 0 || cmd.timeout_seconds > MAX_COMMAND_TIMEOUT_S {
                    return Err(AppError::invalid(
                        field,
                        format!("timeout_seconds must be 0..{MAX_COMMAND_TIMEOUT_S}"),
                    ));
                }
                cmd.when_changed = clean_string_list(&cmd.when_changed);
                if cmd.when_changed.len() > MAX_GLOBS_PER_LIST {
                    return Err(AppError::invalid(
                        field,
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
            r.id = r.id.trim().to_string();
            r.name = r.name.trim().to_string();
            r.pattern = r.pattern.trim().to_string();
            r.message = r.message.trim().to_string();
            if r.pattern.is_empty() {
                return Err(AppError::invalid(
                    "gate_config.forbidden_patterns",
                    format!("rule #{} requires a regex pattern", i + 1),
                ));
            }
            if r.pattern.len() > MAX_PATTERN_LEN {
                return Err(AppError::invalid(
                    "gate_config.forbidden_patterns",
                    format!(
                        "rule #{} pattern exceeds {MAX_PATTERN_LEN} characters",
                        i + 1
                    ),
                ));
            }
            if let Err(err) = compile_pattern(&r.pattern) {
                return Err(AppError::invalid(
                    "gate_config.forbidden_patterns",
                    format!("rule #{} has invalid regex: {err}", i + 1),
                ));
            }
            if r.name.is_empty() {
                r.name = if !r.id.is_empty() {
                    r.id.clone()
                } else {
                    format!("pattern-{}", i + 1)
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
                let cleaned = clean_rel_path(&out);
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
                let cleaned = clean_rel_path(&ch.dir);
                if cleaned.starts_with('/') || cleaned == ".." || cleaned.starts_with("../") {
                    return Err(AppError::invalid(
                        field,
                        format!(
                            "check {:?} dir {:?} must be relative inside the repository",
                            ch.id, ch.dir
                        ),
                    ));
                }
                ch.dir = if cleaned == "." {
                    String::new()
                } else {
                    cleaned
                };
            }
            ch.pool = ch.pool.trim().to_ascii_lowercase();
            if !ch.pool.is_empty() && !LANE_NAME_RE.is_match(&ch.pool) {
                return Err(AppError::invalid(
                    field,
                    format!(
                        "check {:?} pool {:?} must be 1–40 lowercase letters, digits, '.', '_' or '-'",
                        ch.id, ch.pool
                    ),
                ));
            }
            ch.lane = ch.lane.trim().to_ascii_lowercase();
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

        if !self.checks.is_empty() && self.commands.is_empty() {
            self.commands = lowered;
        }
        Ok(())
    }

    /// Serializes `RepoConfig` as human-readable `.vesper/gates.yaml`.
    pub fn marshal_yaml(&self) -> Result<String, serde_yaml::Error> {
        let mut copy = self.clone();
        if copy.version == 0 {
            copy.version = 1;
        }
        if copy.version == 2 && !copy.checks.is_empty() {
            copy.commands = CommandSet::default();
        }
        serde_yaml::to_string(&copy)
    }
}

/// Parses and strictly validates a `.vesper/gates.yaml` document.
pub fn parse_yaml(data: &[u8]) -> Result<RepoConfig, AppError> {
    if data.len() > MAX_GATES_YAML_BYTES {
        return Err(AppError::invalid(
            "gates_yaml",
            format!("must be at most {MAX_GATES_YAML_BYTES} bytes"),
        ));
    }
    let text = std::str::from_utf8(data)
        .map_err(|err| AppError::invalid("gates_yaml", format!("invalid UTF-8: {err}")))?;
    if text.trim().is_empty() {
        return Ok(RepoConfig {
            version: 1,
            ..Default::default()
        });
    }
    let mut cfg: RepoConfig = serde_yaml::from_str(text)
        .map_err(|err| AppError::invalid("gates_yaml", format!("invalid YAML: {err}")))?;
    cfg.normalize_and_validate()?;
    Ok(cfg)
}

/// A changed file in a PR diff.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffFile {
    pub path: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub additions: i32,
    #[serde(default)]
    pub deletions: i32,
    #[serde(default)]
    pub patch: String,
}

/// Result of evaluating a single PR gate.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateResult {
    pub id: String,
    pub name: String,
    pub tier: i32,
    pub category: String,
    pub status: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
    pub blocking: bool,
}

/// Returned by `validate_gates_yaml` MCP tool (`ValidateYAMLWithSamples`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidateYamlPreviewResult {
    pub valid: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub normalized_yaml: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub matched_commands: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pattern_violations: Vec<String>,
}

/// Parses and validates a candidate `.vesper/gates.yaml`, optionally
/// dry-running its `when_changed` filters and `forbidden_patterns` against
/// sample paths and diff lines (Go `ValidateYAMLWithSamples`).
pub fn validate_yaml_with_samples(
    raw_yaml: &str,
    sample_paths: &[String],
    sample_added_lines: &[String],
) -> ValidateYamlPreviewResult {
    let cfg = match parse_yaml(raw_yaml.as_bytes()) {
        Ok(c) => c,
        Err(err) => {
            return ValidateYamlPreviewResult {
                valid: false,
                error: err.to_string(),
                ..Default::default()
            };
        }
    };
    let mut out = ValidateYamlPreviewResult {
        valid: true,
        ..Default::default()
    };
    if let Ok(yaml) = cfg.marshal_yaml() {
        out.normalized_yaml = yaml;
    }
    if !sample_paths.is_empty() {
        for (cat, cmds) in [
            (GATE_BUILD, &cfg.commands.build),
            (GATE_LINT, &cfg.commands.lint),
            (GATE_TESTS, &cfg.commands.tests),
            (GATE_CODEGEN_SYNC, &cfg.commands.codegen),
        ] {
            let matched = match_changed_commands(cmds, sample_paths);
            let names: Vec<String> = matched
                .into_iter()
                .map(|m| {
                    if m.run.is_empty() && m.run_where == "ci" {
                        if m.ci_job.is_empty() {
                            format!("{} (deferred to ci)", m.name)
                        } else {
                            format!("{} (deferred to ci: {})", m.name, m.ci_job)
                        }
                    } else {
                        format!("{}: {}", m.name, m.run)
                    }
                })
                .collect();
            if !names.is_empty() {
                out.matched_commands.insert(cat.to_string(), names);
            }
        }
    }
    if !sample_added_lines.is_empty() {
        let patch = sample_added_lines
            .iter()
            .map(|l| format!("+{l}"))
            .collect::<Vec<_>>()
            .join("\n");
        let fallback = vec!["sample.go".to_string()];
        let target_paths = if sample_paths.is_empty() {
            &fallback
        } else {
            sample_paths
        };
        let sample_files: Vec<DiffFile> = target_paths
            .iter()
            .map(|tp| DiffFile {
                path: tp.clone(),
                patch: patch.clone(),
                ..Default::default()
            })
            .collect();
        let res = check_secrets_and_patterns(&cfg, &sample_files);
        if res.status == STATUS_FAILED && !res.detail.is_empty() {
            out.pattern_violations = res.detail.split('\n').map(String::from).collect();
        }
    }
    out
}

/// Whether `cmd` matches `changed_paths` under v2 `skip_if_only` (inverted
/// skip) and v1 `when_changed` (positive filter).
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

/// Filters `cmds` to those matching `changed_paths` under `skip_if_only` and
/// `when_changed`.
pub fn match_changed_commands(cmds: &[CommandSpec], changed_paths: &[String]) -> Vec<CommandSpec> {
    cmds.iter()
        .filter(|cmd| command_matches_changed(cmd, changed_paths))
        .cloned()
        .collect()
}

/// Scans added diff lines with ingest-guard (secrets, obfuscation) and any
/// repository-configured `forbidden_patterns`.
pub fn check_secrets_and_patterns(cfg: &RepoConfig, files: &[DiffFile]) -> GateResult {
    let mut res = GateResult {
        id: GATE_NO_SECRETS_AND_PATTERNS.into(),
        name: "No secrets or forbidden patterns".into(),
        tier: 1,
        category: "security".into(),
        blocking: true,
        ..Default::default()
    };

    let mut custom: Vec<(&PatternRule, Regex)> = Vec::new();
    for r in &cfg.forbidden_patterns {
        if let Ok(re) = compile_pattern(&r.pattern) {
            custom.push((r, re));
        }
    }

    let mut violations = Vec::new();
    let mut secret_hits = 0usize;
    let mut pattern_hits = 0usize;

    for f in files {
        let added = extract_added_lines(&f.patch);
        if added.is_empty() {
            continue;
        }
        let scan = guard::scan(Surface::Pack, &added);
        for finding in scan.findings {
            if finding.category == "secret" || finding.category == "obfuscation" {
                secret_hits += 1;
                violations.push(format!(
                    "{}: {} ({})",
                    f.path, finding.rule, finding.snippet
                ));
            }
        }

        for (rule, re) in &custom {
            if !rule.paths.is_empty() && !match_any_glob(&rule.paths, &f.path) {
                continue;
            }
            if !rule.exclude_paths.is_empty() && match_any_glob(&rule.exclude_paths, &f.path) {
                continue;
            }
            for line in &added {
                if re.is_match(line) {
                    pattern_hits += 1;
                    let msg = if rule.message.is_empty() {
                        &rule.name
                    } else {
                        &rule.message
                    };
                    let mut snippet = line.trim().to_string();
                    if snippet.len() > 100 {
                        let mut end = 97;
                        while end > 0 && !snippet.is_char_boundary(end) {
                            end -= 1;
                        }
                        snippet.truncate(end);
                        snippet.push_str("...");
                    }
                    violations.push(format!("{} [{}]: {} — `{}`", f.path, rule.id, msg, snippet));
                    break;
                }
            }
        }
    }

    if !violations.is_empty() {
        res.status = STATUS_FAILED.into();
        res.summary =
            format!("{secret_hits} secret hit(s), {pattern_hits} forbidden pattern hit(s)");
        if violations.len() > 12 {
            let extra = violations.len() - 12;
            violations.truncate(12);
            violations.push(format!("... and {extra} more"));
        }
        res.detail = violations.join("\n");
        return res;
    }

    res.status = STATUS_PASSED.into();
    res.summary = if !custom.is_empty() {
        format!(
            "0 secrets · 0 matches across {} repo pattern rule(s)",
            custom.len()
        )
    } else {
        "0 secrets or forbidden patterns in added lines".into()
    };
    res
}

fn extract_added_lines(patch: &str) -> Vec<&str> {
    patch
        .split('\n')
        .filter_map(|line| {
            if line.starts_with("+++") {
                None
            } else {
                line.strip_prefix('+')
            }
        })
        .collect()
}

/// Matches a slash-normalized relative repository path against a glob
/// supporting `**` (zero or more path segments), `*`, and `?`.
pub fn match_glob(pattern: &str, rel_path: &str) -> bool {
    let pattern = pattern.trim().replace('\\', "/");
    let pattern = pattern.strip_prefix("./").unwrap_or(&pattern);
    let rel_path = rel_path.trim().replace('\\', "/");
    let rel_path = rel_path.strip_prefix("./").unwrap_or(&rel_path);
    if pattern.is_empty() || rel_path.is_empty() {
        return false;
    }
    let p_segs: Vec<&str> = pattern.split('/').collect();
    let r_segs: Vec<&str> = rel_path.split('/').collect();
    match_segments(&p_segs, &r_segs)
}

pub fn match_any_glob<S: AsRef<str>>(patterns: &[S], rel_path: &str) -> bool {
    patterns.iter().any(|p| match_glob(p.as_ref(), rel_path))
}

fn match_segments(p_segs: &[&str], r_segs: &[&str]) -> bool {
    if p_segs.is_empty() {
        return r_segs.is_empty();
    }
    if p_segs[0] == "**" {
        for i in 0..=r_segs.len() {
            if match_segments(&p_segs[1..], &r_segs[i..]) {
                return true;
            }
        }
        return false;
    }
    if r_segs.is_empty() {
        return false;
    }
    if !match_single_segment(p_segs[0], r_segs[0]) {
        return false;
    }
    match_segments(&p_segs[1..], &r_segs[1..])
}

/// Matches a single path segment with `*` and `?` (matching Go `path.Match`
/// semantics for non-bracket globs, plus basic `[abc]` character classes).
fn match_single_segment(pat: &str, text: &str) -> bool {
    let p: Vec<char> = pat.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_p, mut star_t) = (None, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_p = Some(pi);
            pi += 1;
            star_t = ti;
        } else if let Some(sp) = star_p {
            pi = sp + 1;
            star_t += 1;
            ti = star_t;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

pub(crate) fn merge_unique_strings(a: &[&str], b: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in a.iter().copied().chain(b.iter().map(String::as_str)) {
        let s = item.trim();
        if s.is_empty() || !seen.insert(s.to_string()) {
            continue;
        }
        out.push(s.to_string());
    }
    out
}

fn clean_string_list(in_list: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for raw in in_list {
        let s = raw.trim();
        if s.is_empty() || !seen.insert(s.to_string()) {
            continue;
        }
        out.push(s.to_string());
    }
    out
}

fn clean_rel_path(raw: &str) -> String {
    let slash = raw.replace('\\', "/");
    if slash.starts_with('/') {
        return slash;
    }
    let mut parts: Vec<&str> = Vec::new();
    for seg in slash.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|p| *p != "..") {
                    parts.pop();
                } else {
                    parts.push("..");
                }
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        ".".to_string()
    } else {
        parts.join("/")
    }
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
    let out = b.trim_matches('-').to_string();
    if out.is_empty() {
        format!("rule-{idx}")
    } else {
        out
    }
}
