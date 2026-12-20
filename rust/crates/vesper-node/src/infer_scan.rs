//! Raw inputs for PR-gate stack inference on a remote node.
//!
//! The inference heuristics live in `vesper-runner-base`, which a node must not
//! depend on. A node therefore reads the manifest and CI files the heuristics
//! look at (the same set as `CANDIDATE_GLOBS` there) and returns them as
//! `{"infer_files": {path: text}}`; the control plane runs `infer` on them when
//! it settles the job. Keep [`ROOT_AND_NESTED`] and [`WORKFLOW_DIR`] in step with
//! `CANDIDATE_GLOBS`.

use std::collections::BTreeMap;
use std::path::Path;

/// Files read at the repo root and one directory down (`*/name`).
const ROOT_AND_NESTED: &[&str] = &[
    "go.mod",
    "package.json",
    "pnpm-lock.yaml",
    "yarn.lock",
    "bun.lock",
    "bun.lockb",
    "Package.swift",
    "Cargo.toml",
    "pyproject.toml",
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
    "settings.gradle",
    "settings.gradle.kts",
];
/// Read at the repo root only.
const ROOT_ONLY: &[&str] = &[
    ".vesper/gates.yaml",
    ".vesper/gates.yml",
    "pytest.ini",
    "Makefile",
];
const WORKFLOW_DIR: &str = ".github/workflows";
/// Directories never descended into for `*/name` files.
const SKIP_DIRS: &[&str] = &["node_modules", "target"];

pub const MAX_SCAN_FILES: usize = 32;
pub const MAX_FILE_BYTES: usize = 65536;
pub const MAX_TOTAL_BYTES: usize = 512 * 1024;

struct Budget {
    files: BTreeMap<String, String>,
    total: usize,
}

impl Budget {
    fn add(&mut self, root: &Path, rel: &str) {
        if self.files.len() >= MAX_SCAN_FILES || self.files.contains_key(rel) {
            return;
        }
        let path = root.join(rel);
        // Regular files only: a symlink could point outside the checkout.
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            return;
        };
        if !meta.is_file() || meta.len() > MAX_FILE_BYTES as u64 {
            return;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            return;
        };
        if bytes.len() > MAX_FILE_BYTES || self.total + bytes.len() > MAX_TOTAL_BYTES {
            return;
        }
        self.total += bytes.len();
        self.files.insert(
            rel.to_string(),
            String::from_utf8_lossy(&bytes).into_owned(),
        );
    }
}

/// Reads the inference inputs under `repo_dir`, bounded by file count and bytes.
#[must_use]
pub fn scan_infer_files(repo_dir: &Path) -> BTreeMap<String, String> {
    let mut b = Budget {
        files: BTreeMap::new(),
        total: 0,
    };
    for name in ROOT_ONLY.iter().take(2) {
        b.add(repo_dir, name);
    }
    for name in ROOT_AND_NESTED {
        b.add(repo_dir, name);
    }
    let mut subdirs: Vec<String> = std::fs::read_dir(repo_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| !n.starts_with('.') && !SKIP_DIRS.contains(&n.as_str()))
        .collect();
    subdirs.sort();
    for name in ROOT_AND_NESTED {
        for dir in &subdirs {
            b.add(repo_dir, &format!("{dir}/{name}"));
        }
    }
    for name in &ROOT_ONLY[2..] {
        b.add(repo_dir, name);
    }
    let mut workflows: Vec<String> = std::fs::read_dir(repo_dir.join(WORKFLOW_DIR))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.ends_with(".yml") || n.ends_with(".yaml"))
        .collect();
    workflows.sort();
    for n in workflows {
        b.add(repo_dir, &format!("{WORKFLOW_DIR}/{n}"));
    }
    b.files
}

/// Python 3 that prints the same JSON object as [`scan_infer_files`] for the
/// current directory, for executors that read the checkout through a guest shell.
#[must_use]
pub fn scan_script() -> String {
    let names = |l: &[&str]| serde_json::to_string(l).unwrap_or_else(|_| "[]".into());
    format!(
        r#"import json, os
names, root_only, wf = {nested}, {root}, {wf:?}
skip = {skip}
files, total = {{}}, 0
def add(rel):
    global total
    if rel in files or len(files) >= {max_files}:
        return
    if os.path.islink(rel) or not os.path.isfile(rel):
        return
    try:
        b = open(rel, 'rb').read({max_bytes} + 1)
    except OSError:
        return
    if len(b) > {max_bytes} or total + len(b) > {max_total}:
        return
    files[rel] = b.decode('utf-8', 'replace')
    total += len(b)
for n in root_only[:2] + names:
    add(n)
dirs = sorted(d for d in os.listdir('.') if os.path.isdir(d) and not os.path.islink(d) and not d.startswith('.') and d not in skip)
for n in names:
    for d in dirs:
        add(d + '/' + n)
for n in root_only[2:]:
    add(n)
if os.path.isdir(wf):
    for n in sorted(os.listdir(wf)):
        if n.endswith(('.yml', '.yaml')):
            add(wf + '/' + n)
print(json.dumps({{'infer_files': files}}, separators=(',', ':')), flush=True)
"#,
        nested = names(ROOT_AND_NESTED),
        root = names(ROOT_ONLY),
        wf = WORKFLOW_DIR,
        skip = names(SKIP_DIRS),
        max_files = MAX_SCAN_FILES,
        max_bytes = MAX_FILE_BYTES,
        max_total = MAX_TOTAL_BYTES,
    )
}

/// The job result a node returns for `op == "infer"`.
#[must_use]
pub fn infer_job_result(repo_dir: &Path) -> serde_json::Value {
    serde_json::json!({ "infer_files": scan_infer_files(repo_dir) })
}

/// Returns the ordered glob patterns [`scan_infer_files`] covers, in the same
/// order as `vesper_runner_base::prgates::infer::CANDIDATE_GLOBS`.
#[must_use]
pub fn candidate_globs() -> Vec<String> {
    let mut globs = Vec::new();
    for name in ROOT_ONLY.iter().take(2) {
        globs.push((*name).to_string());
    }
    for name in ROOT_AND_NESTED {
        if *name == "bun.lock" {
            globs.push("bun.lock".to_string());
            globs.push("bun.lockb".to_string());
            globs.push("*/bun.lock".to_string());
            globs.push("*/bun.lockb".to_string());
            continue;
        }
        if *name == "bun.lockb" {
            continue;
        }
        if *name == "build.gradle" {
            globs.push("build.gradle".to_string());
            globs.push("build.gradle.kts".to_string());
            globs.push("*/build.gradle".to_string());
            globs.push("*/build.gradle.kts".to_string());
            continue;
        }
        if *name == "build.gradle.kts" {
            continue;
        }
        if *name == "settings.gradle" {
            globs.push("settings.gradle".to_string());
            globs.push("settings.gradle.kts".to_string());
            globs.push("*/settings.gradle".to_string());
            globs.push("*/settings.gradle.kts".to_string());
            continue;
        }
        if *name == "settings.gradle.kts" {
            continue;
        }
        globs.push((*name).to_string());
        globs.push(format!("*/{name}"));
        if *name == "pyproject.toml" {
            globs.push("pytest.ini".to_string());
        }
    }
    globs.push("Makefile".to_string());
    globs.push(format!("{WORKFLOW_DIR}/*.yml"));
    globs.push(format!("{WORKFLOW_DIR}/*.yaml"));
    globs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_manifests_and_skips_vendored_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        std::fs::write(p.join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
        std::fs::create_dir_all(p.join("web")).unwrap();
        std::fs::write(p.join("web/package.json"), "{}").unwrap();
        std::fs::create_dir_all(p.join("node_modules/dep")).unwrap();
        std::fs::write(p.join("node_modules/package.json"), "{}").unwrap();
        std::fs::create_dir_all(p.join(".github/workflows")).unwrap();
        std::fs::write(p.join(".github/workflows/ci.yml"), "on: push\n").unwrap();
        std::fs::write(p.join("README.md"), "ignored").unwrap();
        std::fs::write(p.join("go.mod"), vec![b'a'; MAX_FILE_BYTES + 1]).unwrap();

        let v = infer_job_result(p);
        let files = v["infer_files"].as_object().unwrap();
        let keys: Vec<&str> = files.keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            vec![".github/workflows/ci.yml", "Cargo.toml", "web/package.json"]
        );
        assert_eq!(files["Cargo.toml"], "[package]\nname = \"x\"\n");
    }

    #[test]
    fn guest_script_matches_the_rust_scan() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        std::fs::write(p.join("Cargo.toml"), "[package]\n").unwrap();
        std::fs::create_dir_all(p.join("web")).unwrap();
        std::fs::write(p.join("web/package.json"), "{}").unwrap();
        std::fs::create_dir_all(p.join(".github/workflows")).unwrap();
        std::fs::write(p.join(".github/workflows/ci.yml"), "on: push\n").unwrap();
        let Ok(out) = std::process::Command::new("python3")
            .arg("-c")
            .arg(scan_script())
            .current_dir(p)
            .output()
        else {
            return;
        };
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let got: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(got, infer_job_result(p));
    }
}
