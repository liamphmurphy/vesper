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
            if run_cmd.starts_with("scripts/run-mac.sh ")
                && !repo_root.join("scripts/run-mac.sh").is_file()
            {
                errors.push(format!(
                    "check {cid:?}: wrapper script \"scripts/run-mac.sh\" does not exist"
                ));
            }
            let stripped_cmd = run_cmd
                .strip_prefix("mac ")
                .or_else(|| run_cmd.strip_prefix("scripts/run-mac.sh "))
                .unwrap_or(&run_cmd)
                .trim();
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

    let workflows_checked = check_github_workflows(repo_root, &mut errors)?;

    if !errors.is_empty() {
        eprintln!("PR gates / CI parity check FAILED:");
        for err in &errors {
            eprintln!("  - {err}");
        }
        return Ok(false);
    }

    println!(
        "PR gates v2 parity OK: {} checks, {} artifact(s), {} embedded Rust fixture(s), {} workflow(s) verified.",
        checks.len(),
        artifact_ids.len(),
        embedded_files.len(),
        workflows_checked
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

fn check_github_workflows(repo_root: &Path, errors: &mut Vec<String>) -> Result<usize> {
    let workflows_dir = repo_root.join(".github/workflows");
    if !workflows_dir.is_dir() {
        errors.push("missing .github/workflows directory".to_string());
        return Ok(0);
    }

    let linux_uses_mold = repo_linux_uses_mold(repo_root);
    let mut workflow_files: Vec<std::path::PathBuf> = fs::read_dir(&workflows_dir)
        .with_context(|| format!("read {}", workflows_dir.display()))?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.is_file() && matches!(p.extension().and_then(|e| e.to_str()), Some("yml" | "yaml"))
        })
        .collect();
    workflow_files.sort();

    if workflow_files.is_empty() {
        errors.push("no workflow YAML files found in .github/workflows".to_string());
        return Ok(0);
    }

    let mut checked = 0usize;
    for wf_path in &workflow_files {
        let rel = rel_posix(repo_root, wf_path);
        let raw =
            fs::read_to_string(wf_path).with_context(|| format!("read {}", wf_path.display()))?;
        validate_workflow_yaml(&rel, &raw, linux_uses_mold, errors)?;
        checked += 1;
    }

    Ok(checked)
}

fn repo_linux_uses_mold(repo_root: &Path) -> bool {
    [".cargo/config.toml", "rust/.cargo/config.toml"]
        .into_iter()
        .any(|rel| {
            fs::read_to_string(repo_root.join(rel))
                .ok()
                .is_some_and(|s| s.contains("-fuse-ld=mold"))
        })
}

fn validate_workflow_yaml(
    rel_path: &str,
    raw: &str,
    linux_uses_mold: bool,
    errors: &mut Vec<String>,
) -> Result<()> {
    let secrets_in_if_re = Regex::new(r"\bsecrets\.[A-Za-z0-9_]+")?;
    let exact_semver_or_sha_re =
        Regex::new(r"^(v\d+\.\d+\.\d+(?:[-+][A-Za-z0-9.-]+)?|[0-9a-f]{40})$")?;
    let host_cargo_re = Regex::new(
        r"(?m)(?:^|[;&|]\s*|\s)(?:cargo\s+(?:build|test|check|clippy|nextest|run)\b|make\s+(?:lint-macos|lint-vendor-agnostic|lint-gates-parity|lint-rust|test-rust|check-rust-sql|build-rust-bins)\b|scripts/build-rust-apple\.sh\b)",
    )?;

    let doc: Value = match serde_yaml::from_str(raw) {
        Ok(v) => v,
        Err(err) => {
            errors.push(format!("{rel_path}: invalid YAML: {err}"));
            return Ok(());
        }
    };
    let Some(root) = doc.as_mapping() else {
        errors.push(format!("{rel_path}: workflow root must be a YAML mapping"));
        return Ok(());
    };
    let Some(jobs) = root.get("jobs").and_then(Value::as_mapping) else {
        errors.push(format!("{rel_path}: workflow must define a `jobs` mapping"));
        return Ok(());
    };
    if jobs.is_empty() {
        errors.push(format!("{rel_path}: workflow `jobs` mapping is empty"));
        return Ok(());
    }

    for (job_key, job_val) in jobs {
        let job_id = value_to_string(job_key);
        let Some(job_map) = job_val.as_mapping() else {
            errors.push(format!("{rel_path}: job `{job_id}` must be a mapping"));
            continue;
        };

        if let Some(if_expr) = job_map.get("if").map(value_to_string)
            && secrets_in_if_re.is_match(&if_expr)
        {
            errors.push(format!(
                "{rel_path}: job `{job_id}` references `secrets.*` in `if:` (GitHub Actions rejects `secrets` in `if:` expressions)"
            ));
        }

        if let Some(matrix) = job_map
            .get("strategy")
            .and_then(Value::as_mapping)
            .and_then(|s| s.get("matrix"))
            .and_then(Value::as_mapping)
        {
            check_matrix_include_collisions(rel_path, &job_id, matrix, errors);
        }

        let runs_on_linux = job_runs_on_linux(job_map);
        let mut installs_mold = false;
        let mut runs_host_cargo = false;

        if let Some(steps) = job_map.get("steps").and_then(Value::as_sequence) {
            for (idx, step) in steps.iter().enumerate() {
                let Some(step_map) = step.as_mapping() else {
                    continue;
                };
                let step_label = step_map
                    .get("name")
                    .map(value_to_string)
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| format!("step #{}", idx + 1));

                if let Some(if_expr) = step_map.get("if").map(value_to_string)
                    && secrets_in_if_re.is_match(&if_expr)
                {
                    errors.push(format!(
                        "{rel_path}: job `{job_id}` ({step_label}) references `secrets.*` in `if:` (GitHub Actions rejects `secrets` in `if:` expressions; check the mapped env var inside `run:` instead)"
                    ));
                }

                if let Some(uses) = step_map.get("uses").map(value_to_string) {
                    if uses.starts_with("rui314/setup-mold@") {
                        installs_mold = true;
                    }
                    if let Some(ver) = uses.strip_prefix("sigstore/cosign-installer@")
                        && !exact_semver_or_sha_re.is_match(ver.trim())
                    {
                        errors.push(format!(
                            "{rel_path}: job `{job_id}` ({step_label}) uses `{uses}` — sigstore/cosign-installer does not publish floating major tags; pin an exact semver tag (e.g. `@v4.1.4`) or commit SHA"
                        ));
                    }
                }

                if let Some(run_script) = step_map.get("run").map(value_to_string)
                    && host_cargo_re.is_match(&run_script)
                {
                    runs_host_cargo = true;
                }
            }
        }

        if linux_uses_mold && runs_on_linux && runs_host_cargo && !installs_mold {
            errors.push(format!(
                "{rel_path}: Linux job `{job_id}` runs Cargo/Rust commands without `rui314/setup-mold@v1`, but .cargo/config.toml links Linux targets with `-fuse-ld=mold`"
            ));
        }
    }

    Ok(())
}

fn job_runs_on_linux(job_map: &serde_yaml::Mapping) -> bool {
    let contains_ubuntu = |v: &Value| -> bool {
        fn walk(v: &Value) -> bool {
            match v {
                Value::String(s) => s.to_ascii_lowercase().contains("ubuntu"),
                Value::Sequence(seq) => seq.iter().any(walk),
                Value::Mapping(map) => map.values().any(walk),
                _ => false,
            }
        }
        walk(v)
    };

    if let Some(runs_on) = job_map.get("runs-on") {
        if contains_ubuntu(runs_on) {
            return true;
        }
        if value_to_string(runs_on).contains("matrix.")
            && let Some(matrix) = job_map
                .get("strategy")
                .and_then(Value::as_mapping)
                .and_then(|s| s.get("matrix"))
        {
            return contains_ubuntu(matrix);
        }
    }
    false
}

fn check_matrix_include_collisions(
    rel_path: &str,
    job_id: &str,
    matrix: &serde_yaml::Mapping,
    errors: &mut Vec<String>,
) {
    let primary_keys: BTreeSet<String> = matrix
        .keys()
        .map(value_to_string)
        .filter(|k| !k.is_empty() && k != "include" && k != "exclude")
        .collect();
    if primary_keys.is_empty() {
        return;
    }

    let Some(includes) = matrix.get("include").and_then(Value::as_sequence) else {
        return;
    };

    let mut unmatched_keys_seen: BTreeSet<String> = BTreeSet::new();
    for entry in includes {
        let Some(entry_map) = entry.as_mapping() else {
            continue;
        };
        let entry_keys: BTreeSet<String> = entry_map
            .keys()
            .map(value_to_string)
            .filter(|k| !k.is_empty())
            .collect();
        let matches_primary = entry_keys.iter().any(|k| primary_keys.contains(k));
        if matches_primary {
            continue;
        }
        for key in &entry_keys {
            if !unmatched_keys_seen.insert(key.clone()) {
                errors.push(format!(
                    "{rel_path}: job `{job_id}` matrix.include has multiple entries omitting primary key(s) {primary_keys:?} that both set `{key}` — in GitHub Actions the later include overwrites the earlier one on every matrix combination"
                ));
                return;
            }
        }
    }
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
    fn workflow_lint_rejects_secrets_in_step_if() {
        let wf = r#"
name: broken
on: push
jobs:
  release:
    runs-on: macos-26
    steps:
      - name: Sign
        if: ${{ secrets.SIGN_KEY != '' }}
        run: echo sign
"#;
        let mut errors = Vec::new();
        validate_workflow_yaml(".github/workflows/broken.yml", wf, true, &mut errors).unwrap();
        assert!(
            errors.iter().any(|e| e.contains("secrets.*")),
            "expected secrets-in-if error, got {errors:?}"
        );
    }

    #[test]
    fn workflow_lint_rejects_linux_cargo_job_without_mold() {
        let wf = r#"
name: probes
on: push
jobs:
  probes:
    runs-on: ubuntu-24.04-arm
    steps:
      - uses: actions/checkout@v7
      - run: cargo test --manifest-path rust/Cargo.toml -p vesper-harness
"#;
        let mut errors = Vec::new();
        validate_workflow_yaml(".github/workflows/probes.yml", wf, true, &mut errors).unwrap();
        assert!(
            errors.iter().any(|e| e.contains("setup-mold")),
            "expected missing setup-mold error, got {errors:?}"
        );
    }

    #[test]
    fn workflow_lint_rejects_floating_cosign_installer_major_tag() {
        let wf = r#"
name: containers
on: push
jobs:
  sign:
    runs-on: ubuntu-24.04
    steps:
      - uses: sigstore/cosign-installer@v4
"#;
        let mut errors = Vec::new();
        validate_workflow_yaml(".github/workflows/containers.yml", wf, true, &mut errors).unwrap();
        assert!(
            errors.iter().any(|e| e.contains("cosign-installer")),
            "expected cosign-installer semver pin error, got {errors:?}"
        );
    }

    #[test]
    fn workflow_lint_rejects_colliding_matrix_include_overwrite() {
        let wf = r#"
name: containers
on: push
jobs:
  build:
    runs-on: ${{ matrix.os }}
    strategy:
      matrix:
        image: [vesper, vesper-runner]
        include:
          - platform: linux/amd64
            os: ubuntu-24.04
          - platform: linux/arm64
            os: ubuntu-24.04-arm
    steps:
      - run: echo ok
"#;
        let mut errors = Vec::new();
        validate_workflow_yaml(".github/workflows/containers.yml", wf, true, &mut errors).unwrap();
        assert!(
            errors.iter().any(|e| e.contains("overwrites")),
            "expected matrix.include overwrite error, got {errors:?}"
        );
    }

    #[test]
    fn current_repo_gates_parity_passes() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .unwrap();
        assert!(run(root).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn host_gate_wrappers_behave_on_darwin_and_without_test_db() {
        use std::os::unix::fs::PermissionsExt;
        use std::process::Command;

        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .unwrap();
        let run_mac = root.join("scripts/run-mac.sh");
        let with_db = root.join("scripts/with-test-db.sh");

        let tmp = tempfile::tempdir().unwrap();
        let empty_bin = tmp.path().join("empty-bin");
        std::fs::create_dir_all(&empty_bin).unwrap();

        // 1. run-mac.sh runs directly on Darwin when `mac` is not on PATH.
        let out = Command::new(&run_mac)
            .env("VESPER_FORCE_UNAME_S", "Darwin")
            .env("PATH", "/usr/bin:/bin")
            .args(["echo", "direct-ok"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "direct-ok");

        // 2. run-mac.sh delegates to `mac` when present on PATH.
        let fake_mac_dir = tmp.path().join("mac-bin");
        std::fs::create_dir_all(&fake_mac_dir).unwrap();
        let fake_mac = fake_mac_dir.join("mac");
        std::fs::write(&fake_mac, "#!/bin/sh\necho \"bridged:$*\"\n").unwrap();
        std::fs::set_permissions(&fake_mac, std::fs::Permissions::from_mode(0o755)).unwrap();
        let out = Command::new(&run_mac)
            .env("VESPER_FORCE_UNAME_S", "Linux")
            .env("PATH", format!("{}:/usr/bin:/bin", fake_mac_dir.display()))
            .args(["make", "build-ios"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            String::from_utf8_lossy(&out.stdout).trim(),
            "bridged:make build-ios"
        );

        // 3. run-mac.sh exits 2 with no args.
        let out = Command::new(&run_mac).output().unwrap();
        assert_eq!(out.status.code(), Some(2));

        // 4. with-test-db.sh passes straight through when TEST_DATABASE_URL is already set.
        let out = Command::new(&with_db)
            .env("TEST_DATABASE_URL", "postgres://preset/db")
            .env("TEST_PG_BIN", &empty_bin)
            .args(["/bin/sh", "-c", "printf '%s' \"$TEST_DATABASE_URL\""])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(String::from_utf8_lossy(&out.stdout), "postgres://preset/db");

        // 5. with-test-db.sh fails clearly when TEST_DATABASE_URL is unset and TEST_PG_BIN is invalid.
        let out = Command::new(&with_db)
            .env_remove("TEST_DATABASE_URL")
            .env("TEST_PG_BIN", &empty_bin)
            .args(["echo", "nope"])
            .output()
            .unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("TEST_PG_BIN="));

        // 6. with-test-db.sh initializes, starts, exports TEST_DATABASE_URL, stops, and cleans up even on failure.
        let pg_bin = tmp.path().join("pg-bin");
        let events = tmp.path().join("events.log");
        std::fs::create_dir_all(&pg_bin).unwrap();
        let initdb = pg_bin.join("initdb");
        std::fs::write(
            &initdb,
            format!(
                "#!/bin/sh\necho initdb >> \"{}\"\nwhile [ $# -gt 0 ]; do if [ \"$1\" = \"-D\" ]; then mkdir -p \"$2\"; break; fi; shift; done\n",
                events.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&initdb, std::fs::Permissions::from_mode(0o755)).unwrap();
        let pg_ctl = pg_bin.join("pg_ctl");
        std::fs::write(
            &pg_ctl,
            format!(
                "#!/bin/sh\ndir=\"\"; act=\"\"\nwhile [ $# -gt 0 ]; do case \"$1\" in -D) dir=\"$2\"; shift 2;; start|stop) act=\"$1\"; shift;; *) shift;; esac; done\necho \"pg_ctl:$act:$dir\" >> \"{}\"\nif [ \"$act\" = \"start\" ]; then touch \"$dir/postmaster.pid\"; elif [ \"$act\" = \"stop\" ]; then rm -f \"$dir/postmaster.pid\"; fi\n",
                events.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&pg_ctl, std::fs::Permissions::from_mode(0o755)).unwrap();

        let out = Command::new(&with_db)
            .env_remove("TEST_DATABASE_URL")
            .env("TEST_PG_BIN", &pg_bin)
            .env("TEST_PG_PORT", "55432")
            .args([
                "/bin/sh",
                "-c",
                "printf '%s' \"$TEST_DATABASE_URL\"; exit 7",
            ])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(7));
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "postgres://vesper:vesper@127.0.0.1:55432/postgres?sslmode=disable"
        );
        let log = std::fs::read_to_string(&events).unwrap();
        assert!(log.contains("initdb"), "{log}");
        assert!(log.contains("pg_ctl:start:"), "{log}");
        assert!(log.contains("pg_ctl:stop:"), "{log}");
        let pgdata = log
            .lines()
            .find_map(|l| l.strip_prefix("pg_ctl:start:"))
            .expect("start line");
        assert!(
            !Path::new(pgdata).exists(),
            "ephemeral pgdata must be removed on exit: {pgdata}"
        );
    }
}
