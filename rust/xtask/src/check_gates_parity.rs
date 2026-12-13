//! Verifies `.vesper/gates.yaml` v2 integrity, embedded Rust file coverage, and CI/Makefile parity.
//!
//! Replaces `scripts/check-gates-ci-parity.py`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use regex::Regex;
use serde_yaml::Value;

use crate::glob::match_any_glob_owned;
use crate::lint_macos::{rel_posix, walk_files};

pub fn run(repo_root: &Path) -> Result<bool> {
    let gates_path = repo_root.join(".vesper/gates.yaml");
    let ci_path = repo_root.join(".github/workflows/ci.yml");
    let makefile_path = repo_root.join("Makefile");

    if !gates_path.is_file() {
        eprintln!("ERROR: missing {}", gates_path.display());
        return Ok(false);
    }
    if !ci_path.is_file() {
        eprintln!("ERROR: missing {}", ci_path.display());
        return Ok(false);
    }

    let gates_raw = fs::read_to_string(&gates_path)
        .with_context(|| format!("read {}", gates_path.display()))?;
    let cfg: Value = serde_yaml::from_str(&gates_raw)
        .with_context(|| format!("parse {}", gates_path.display()))?;
    let Some(root_map) = cfg.as_mapping() else {
        eprintln!("ERROR: .vesper/gates.yaml root must be a mapping");
        return Ok(false);
    };

    let duration_re = Regex::new(r"^(\d+|\d+[smhSMH](\d+[smhSMH])*)$")?;
    let id_re = Regex::new(r"^[a-z0-9][a-z0-9._-]{0,39}$")?;
    let submake_re = Regex::new(r"^make\s+-C\s+(\S+)\s+([A-Za-z0-9_.-]+)$")?;
    let make_re = Regex::new(r"^make\s+([A-Za-z0-9_.-]+)$")?;
    let py_re = Regex::new(r"^python3\s+(\S+)$")?;

    let mut errors: Vec<String> = Vec::new();

    if root_map.get("version").and_then(Value::as_i64) != Some(2) {
        errors.push(format!(
            ".vesper/gates.yaml: expected version: 2, got {:?}",
            root_map.get("version")
        ));
    }

    let mut paths_map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    match root_map.get("paths").and_then(Value::as_mapping) {
        Some(map) if !map.is_empty() => {
            for (k, v) in map {
                let set_name = value_to_string(k);
                if !id_re.is_match(&set_name) {
                    errors.push(format!("paths.{set_name}: invalid path-set identifier"));
                }
                match v.as_sequence() {
                    Some(seq) if !seq.is_empty() => {
                        let globs = seq.iter().map(value_to_string).collect();
                        paths_map.insert(set_name, globs);
                    }
                    _ => {
                        errors.push(format!(
                            "paths.{set_name}: must be a non-empty list of globs"
                        ));
                    }
                }
            }
        }
        _ => errors.push(".vesper/gates.yaml: expected non-empty `paths` mapping".to_string()),
    }

    let mut artifact_ids: BTreeSet<String> = BTreeSet::new();
    if let Some(arts) = root_map.get("artifacts").and_then(Value::as_sequence) {
        for art in arts {
            let art_id = art
                .get("id")
                .map(value_to_string)
                .unwrap_or_default()
                .trim()
                .to_string();
            if !id_re.is_match(&art_id) {
                errors.push(format!("artifacts: invalid id {art_id:?}"));
            } else if !artifact_ids.insert(art_id.clone()) {
                errors.push(format!("artifacts: duplicate id {art_id:?}"));
            }
            let build = art
                .get("build")
                .map(value_to_string)
                .unwrap_or_default()
                .trim()
                .to_string();
            if build.is_empty() {
                errors.push(format!("artifact {art_id:?}: requires non-empty `build`"));
            }
            let has_outputs = art
                .get("outputs")
                .and_then(Value::as_sequence)
                .is_some_and(|s| !s.is_empty());
            if !has_outputs {
                errors.push(format!("artifact {art_id:?}: requires non-empty `outputs`"));
            }
        }
    }

    let checks = match root_map.get("checks").and_then(Value::as_sequence) {
        Some(seq) if !seq.is_empty() => seq.as_slice(),
        _ => {
            errors.push(".vesper/gates.yaml: expected non-empty `checks` list".to_string());
            &[]
        }
    };

    let (ci_jobs, ci_text) = parse_ci_jobs(&ci_path)?;
    let make_targets = parse_makefile_targets(&makefile_path)?;
    let macos_makefile = repo_root.join("macos/Makefile");
    let macos_make_targets = if macos_makefile.is_file() {
        parse_makefile_targets(&macos_makefile)?
    } else {
        BTreeSet::new()
    };

    let mut check_ids: BTreeSet<String> = BTreeSet::new();
    let mut expanded_skip_by_id: BTreeMap<String, Vec<String>> = BTreeMap::new();

    for ch in checks {
        let cid = ch
            .get("id")
            .map(value_to_string)
            .unwrap_or_default()
            .trim()
            .to_string();
        if !id_re.is_match(&cid) {
            errors.push(format!("checks: invalid id {cid:?}"));
            continue;
        }
        if !check_ids.insert(cid.clone()) {
            errors.push(format!("checks: duplicate id {cid:?}"));
        }

        let gate = ch
            .get("gate")
            .or_else(|| ch.get("category"))
            .map(value_to_string)
            .unwrap_or_default()
            .trim()
            .to_string();
        if !matches!(
            gate.as_str(),
            "build" | "lint" | "tests" | "codegen" | "codegen_sync"
        ) {
            errors.push(format!(
                "check {cid:?}: invalid or missing gate/category {gate:?}"
            ));
        }

        let where_val = ch
            .get("where")
            .map(value_to_string)
            .unwrap_or_else(|| "local".to_string())
            .trim()
            .to_string();
        if !matches!(where_val.as_str(), "local" | "ci" | "both") {
            errors.push(format!("check {cid:?}: invalid where {where_val:?}"));
        }

        let run_cmd = ch
            .get("run")
            .map(value_to_string)
            .unwrap_or_default()
            .trim()
            .to_string();
        if where_val != "ci" && run_cmd.is_empty() {
            errors.push(format!("check {cid:?}: non-ci check requires `run`"));
        }

        let timeout_val = ch.get("timeout").filter(|v| !v.is_null());
        let timeout_secs = ch.get("timeout_seconds").filter(|v| !v.is_null());
        if where_val != "ci" {
            if let Some(tv) = timeout_val {
                let s = value_to_string(tv);
                if !duration_re.is_match(s.trim()) {
                    errors.push(format!("check {cid:?}: invalid timeout {s:?}"));
                }
            }
            if timeout_val.is_none() && timeout_secs.is_none() {
                errors.push(format!(
                    "check {cid:?}: explicit timeout required on local check"
                ));
            }
        }

        if let Some(needs) = ch.get("needs").and_then(Value::as_sequence) {
            for need in needs {
                let s = value_to_string(need);
                if let Some(art_ref) = s.trim().strip_prefix("artifact:")
                    && !artifact_ids.contains(art_ref)
                {
                    errors.push(format!("check {cid:?}: needs unknown artifact {art_ref:?}"));
                }
            }
        }

        let mut expanded_globs: Vec<String> = Vec::new();
        if let Some(skips) = ch.get("skip_if_only").and_then(Value::as_sequence) {
            for entry in skips {
                let entry_s = value_to_string(entry).trim().to_string();
                if let Some(globs) = paths_map.get(&entry_s) {
                    expanded_globs.extend(globs.iter().cloned());
                } else if entry_s
                    .chars()
                    .any(|c| matches!(c, '/' | '*' | '?' | '[' | '.'))
                {
                    expanded_globs.push(entry_s);
                } else {
                    errors.push(format!(
                        "check {cid:?}: skip_if_only references unknown path set {entry_s:?}"
                    ));
                }
            }
        }
        expanded_skip_by_id.insert(cid.clone(), expanded_globs);

        let ci_job = ch
            .get("ci_job")
            .map(value_to_string)
            .unwrap_or_default()
            .trim()
            .to_string();
        if ci_job.is_empty() {
            errors.push(format!("check {cid:?}: missing `ci_job`"));
        } else if !ci_jobs.contains(&ci_job) {
            let transitional_ok =
                (ci_job == "ios" && !ci_jobs.contains("ios") && ci_jobs.contains("macos"))
                    || (ci_job == "macos-e2e"
                        && !ci_jobs.contains("macos-e2e")
                        && ci_jobs.contains("macos"));
            if !transitional_ok {
                errors.push(format!(
                    "check {cid:?}: ci_job {ci_job:?} not found in .github/workflows/ci.yml jobs {ci_jobs:?}"
                ));
            }
        }

        if where_val != "ci" && !run_cmd.is_empty() {
            let stripped_cmd = run_cmd.strip_prefix("mac ").unwrap_or(&run_cmd).trim();
            if let Some(caps) = submake_re.captures(stripped_cmd) {
                let subdir = caps.get(1).map_or("", |m| m.as_str());
                let target = caps.get(2).map_or("", |m| m.as_str());
                if subdir == "macos" && !macos_make_targets.contains(target) {
                    errors.push(format!(
                        "check {cid:?}: target {target:?} not found in macos/Makefile"
                    ));
                }
                if subdir == "macos"
                    && !ci_text.contains("test-mac")
                    && !ci_text.contains(&format!("-C macos {target}"))
                {
                    errors.push(format!(
                        "check {cid:?}: macos build/test parity missing in .github/workflows/ci.yml"
                    ));
                }
            } else if let Some(caps) = make_re.captures(stripped_cmd) {
                let target = caps.get(1).map_or("", |m| m.as_str());
                if !make_targets.contains(target) {
                    errors.push(format!(
                        "check {cid:?}: Makefile target {target:?} does not exist"
                    ));
                }
                let ci_covered = ci_text.contains(target)
                    || (target == "test-mac-changed" && ci_text.contains("test-mac"))
                    || ci_equivalent(target).is_some_and(|full| ci_text.contains(full))
                    || (target == "check-rust-sql" && !ci_jobs.contains("macos-e2e"));
                if !ci_covered {
                    errors.push(format!(
                        "check {cid:?}: Makefile target {target:?} is not invoked in .github/workflows/ci.yml"
                    ));
                }
            } else if let Some(caps) = py_re.captures(stripped_cmd) {
                let script_rel = caps.get(1).map_or("", |m| m.as_str());
                if !repo_root.join(script_rel).is_file() {
                    errors.push(format!(
                        "check {cid:?}: script {script_rel:?} does not exist"
                    ));
                }
            } else if stripped_cmd.starts_with("cargo build ")
                && !ci_text.contains("cargo build")
                && !ci_text.contains("build-rust")
            {
                errors.push(format!(
                    "check {cid:?}: cargo build command not covered in .github/workflows/ci.yml"
                ));
            }
        }
    }

    let embedded_files = collect_rust_embedded_files(repo_root, &mut errors)?;
    if embedded_files.is_empty() {
        errors.push(
            "expected to discover > 0 include_str!/include_bytes! files under rust/".to_string(),
        );
    }

    let rust_check_ids: Vec<&str> = [
        "rust-lint",
        "rust-bins-build",
        "rust-tests",
        "rust-sql-check",
    ]
    .into_iter()
    .filter(|cid| expanded_skip_by_id.contains_key(*cid))
    .collect();
    if !rust_check_ids.contains(&"rust-lint") || !rust_check_ids.contains(&"rust-tests") {
        errors.push("checks must define `rust-lint` and `rust-tests`".to_string());
    }

    for cid in rust_check_ids {
        if let Some(skip_globs) = expanded_skip_by_id.get(cid)
            && !skip_globs.is_empty()
        {
            for emb in &embedded_files {
                if match_any_glob_owned(skip_globs, emb) {
                    errors.push(format!(
                        "check {cid:?}: embedded Rust dependency {emb:?} matches skip_if_only and would be erroneously skipped!"
                    ));
                }
            }
        }
    }

    if !errors.is_empty() {
        eprintln!("PR gates / CI parity check FAILED:");
        for err in &errors {
            eprintln!("  - {err}");
        }
        return Ok(false);
    }

    println!(
        "PR gates v2 parity OK: {} checks, {} artifact(s), {} embedded Rust fixture(s) verified.",
        checks.len(),
        artifact_ids.len(),
        embedded_files.len()
    );
    Ok(true)
}

/// Diff-scoped local Makefile targets and the full-workspace target CI runs instead.
fn ci_equivalent(target: &str) -> Option<&'static str> {
    match target {
        "test-rust-changed" => Some("test-rust"),
        "lint-rust-changed" => Some("lint-rust"),
        "build-rust-bins-changed" => Some("build-rust-bins"),
        "check-rust-sql-changed" => Some("check-rust-sql"),
        _ => None,
    }
}

fn value_to_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        _ => String::new(),
    }
}

fn collect_rust_embedded_files(
    repo_root: &Path,
    errors: &mut Vec<String>,
) -> Result<BTreeSet<String>> {
    let mut embedded: BTreeSet<String> = collect_rust_embedders(repo_root, errors)?
        .into_keys()
        .collect();
    let md_fixtures = repo_root.join("protocol/markdown");
    if md_fixtures.is_dir() {
        for fx in walk_files(&md_fixtures, &[])? {
            embedded.insert(rel_posix(repo_root, &fx));
        }
    }
    Ok(embedded)
}

/// Maps each `include_str!`/`include_bytes!` target (repo-relative) to the set of
/// `.rs` files (repo-relative) that embed it.
pub(crate) fn collect_rust_embedders(
    repo_root: &Path,
    errors: &mut Vec<String>,
) -> Result<BTreeMap<String, BTreeSet<String>>> {
    let include_re = Regex::new(r#"(?s)include_(?:str|bytes)!\s*\(\s*"([^"]+)"\s*\)"#)?;
    let canon_root = repo_root
        .canonicalize()
        .unwrap_or_else(|_| repo_root.to_path_buf());
    let mut embedded: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    let rust_dir = repo_root.join("rust");
    if rust_dir.is_dir() {
        for rs_file in walk_files(&rust_dir, &["target"])? {
            if rs_file.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let bytes =
                fs::read(&rs_file).with_context(|| format!("read {}", rs_file.display()))?;
            let content = String::from_utf8_lossy(&bytes);
            for caps in include_re.captures_iter(&content) {
                let raw_target = caps.get(1).map_or("", |m| m.as_str());
                if raw_target.contains('{') || raw_target.contains('$') {
                    continue;
                }
                let parent = rs_file.parent().unwrap_or(repo_root);
                let joined = parent.join(raw_target);
                let Ok(resolved) = joined.canonicalize() else {
                    errors.push(format!(
                        "{}: embedded file {:?} does not exist",
                        rel_posix(repo_root, &rs_file),
                        raw_target
                    ));
                    continue;
                };
                match resolved.strip_prefix(&canon_root) {
                    Ok(rel) => {
                        embedded
                            .entry(rel.to_string_lossy().replace('\\', "/"))
                            .or_default()
                            .insert(rel_posix(repo_root, &rs_file));
                    }
                    Err(_) => {
                        errors.push(format!(
                            "{}: embedded file {:?} escapes repo root",
                            rel_posix(repo_root, &rs_file),
                            raw_target
                        ));
                    }
                }
            }
        }
    }

    Ok(embedded)
}

fn parse_ci_jobs(ci_path: &Path) -> Result<(BTreeSet<String>, String)> {
    let text =
        fs::read_to_string(ci_path).with_context(|| format!("read {}", ci_path.display()))?;
    let jobs_re = Regex::new(r"^jobs:\s*(#.*)?$")?;
    let top_key_re = Regex::new(r"^[A-Za-z0-9_-]+:\s*")?;
    let job_re = Regex::new(r"^  ([A-Za-z0-9_-]+):\s*(#.*)?$")?;

    let mut jobs = BTreeSet::new();
    let mut in_jobs = false;
    for line in text.lines() {
        if jobs_re.is_match(line) {
            in_jobs = true;
            continue;
        }
        if in_jobs {
            if top_key_re.is_match(line) {
                in_jobs = false;
                continue;
            }
            if let Some(caps) = job_re.captures(line)
                && let Some(m) = caps.get(1)
            {
                jobs.insert(m.as_str().to_string());
            }
        }
    }
    Ok((jobs, text))
}

fn parse_makefile_targets(makefile_path: &Path) -> Result<BTreeSet<String>> {
    let text = fs::read_to_string(makefile_path)
        .with_context(|| format!("read {}", makefile_path.display()))?;
    let target_re = Regex::new(r"^([A-Za-z0-9_.-]+)\s*:(?:[^=]|$)")?;
    let mut targets = BTreeSet::new();
    for line in text.lines() {
        if let Some(caps) = target_re.captures(line)
            && let Some(m) = caps.get(1)
        {
            let name = m.as_str();
            if name != ".PHONY" {
                targets.insert(name.to_string());
            }
        }
    }
    Ok(targets)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ci_equivalent_maps_scoped_targets() {
        assert_eq!(ci_equivalent("test-rust-changed"), Some("test-rust"));
        assert_eq!(ci_equivalent("lint-rust-changed"), Some("lint-rust"));
        assert_eq!(
            ci_equivalent("build-rust-bins-changed"),
            Some("build-rust-bins")
        );
        assert_eq!(
            ci_equivalent("check-rust-sql-changed"),
            Some("check-rust-sql")
        );
        assert_eq!(ci_equivalent("test-rust"), None);
    }

    #[test]
    fn current_repo_gates_parity_passes() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .unwrap();
        assert!(run(root).unwrap());
    }
}
