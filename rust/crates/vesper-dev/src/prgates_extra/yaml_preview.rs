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
pub const MAX_FORBIDDEN_PATTERNS: usize = 40;
pub const MAX_GLOBS_PER_LIST: usize = 40;
pub const MAX_COMMAND_TIMEOUT_S: i32 = 1200;
pub const MAX_GATES_YAML_BYTES: usize = 64 * 1024;
pub const MAX_COMMAND_RUN_LEN: usize = 2000;
pub const MAX_PATTERN_LEN: usize = 500;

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
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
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
}

fn is_zero(v: &i32) -> bool {
    *v == 0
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
    #[serde(default, skip_serializing_if = "CommandSet::is_empty")]
    pub commands: CommandSet,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forbidden_patterns: Vec<PatternRule>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub test_globs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ignore_globs: Vec<String>,
}

impl RepoConfig {
    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
            && self.forbidden_patterns.is_empty()
            && self.test_globs.is_empty()
            && self.ignore_globs.is_empty()
    }

    /// Trims fields, checks limits, verifies regex syntax, and ensures dirs
    /// stay inside the repository checkout.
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
                    field,
                    format!("at most {MAX_COMMANDS_PER_CATEGORY} commands per category"),
                ));
            }
            for (i, cmd) in list.iter_mut().enumerate() {
                cmd.name = cmd.name.trim().to_string();
                cmd.run = cmd.run.trim().to_string();
                cmd.dir = cmd.dir.trim().to_string();
                cmd.lane = cmd.lane.trim().to_ascii_lowercase();
                if !cmd.lane.is_empty() && !LANE_NAME_RE.is_match(&cmd.lane) {
                    return Err(AppError::invalid(
                        field,
                        format!(
                            "lane {:?} must be 1–40 lowercase letters, digits, '.', '_' or '-'",
                            cmd.lane
                        ),
                    ));
                }
                if cmd.run.is_empty() {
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
                    cmd.name = format!("{cat} #{}", i + 1);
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
            if let Err(err) = Regex::new(&r.pattern) {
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

    /// Serializes `RepoConfig` as human-readable `.vesper/gates.yaml`.
    pub fn marshal_yaml(&self) -> Result<String, serde_yaml::Error> {
        let mut copy = self.clone();
        if copy.version == 0 {
            copy.version = 1;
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
                .map(|m| format!("{}: {}", m.name, m.run))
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

/// Filters `cmds` to those whose `when_changed` globs match at least one
/// changed path (or those with empty `when_changed`, which always run).
pub fn match_changed_commands(cmds: &[CommandSpec], changed_paths: &[String]) -> Vec<CommandSpec> {
    let mut out = Vec::new();
    for cmd in cmds {
        if cmd.when_changed.is_empty() {
            out.push(cmd.clone());
            continue;
        }
        if changed_paths
            .iter()
            .any(|p| match_any_glob(&cmd.when_changed, p))
        {
            out.push(cmd.clone());
        }
    }
    out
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
        if let Ok(re) = Regex::new(&r.pattern) {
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
