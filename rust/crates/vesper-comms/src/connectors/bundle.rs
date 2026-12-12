//! Content-hash-pinned source bundles for managed MCP plugins.
//!
//! Provides canonical SHA-256 hashing, unified-style file diffs for approval UIs,
//! and tamper-checked materialization onto disk.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};
use uuid::Uuid;
use vesper_core::error::AppError;

use super::connectors::LaunchSpec;

const MAX_DIFF_BYTES: usize = 16 * 1024;
const MAX_LCS_CELLS: usize = 200_000;
const DIFF_CONTEXT_LINES: usize = 3;

/// Computes the canonical SHA-256 lowercase hex digest of a plugin launch spec
/// and its source files.
///
/// Format fed into SHA-256:
/// - `"vesper-mcp-bundle-v1\n"`
/// - For each `(path, content)` in UTF-8 key order:
///   `"file:" + path + "\n" + content.len().to_string() + "\n" + content + "\n"`
/// - `"command:" + spec.command + "\n"`
/// - `"args:" + spec.args.join("\0") + "\n"`
/// - `"flake_ref:" + spec.flake_ref.as_deref().unwrap_or("") + "\n"`
/// - `"package_spec:" + spec.package_spec.as_deref().unwrap_or("") + "\n"`
pub fn compute_bundle_sha256(spec: &LaunchSpec, files: &BTreeMap<String, String>) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"vesper-mcp-bundle-v1\n");
    for (path, content) in files {
        hasher.update(b"file:");
        hasher.update(path.as_bytes());
        hasher.update(b"\n");
        hasher.update(content.len().to_string().as_bytes());
        hasher.update(b"\n");
        hasher.update(content.as_bytes());
        hasher.update(b"\n");
    }
    hasher.update(b"command:");
    hasher.update(spec.command.as_bytes());
    hasher.update(b"\n");
    hasher.update(b"args:");
    hasher.update(spec.args.join("\0").as_bytes());
    hasher.update(b"\n");
    hasher.update(b"flake_ref:");
    hasher.update(spec.flake_ref.as_deref().unwrap_or("").as_bytes());
    hasher.update(b"\n");
    hasher.update(b"package_spec:");
    hasher.update(spec.package_spec.as_deref().unwrap_or("").as_bytes());
    hasher.update(b"\n");

    hex::encode(hasher.finalize())
}

/// Produces a clean unified-style line diff across added, removed, and modified
/// bundle files, capped at ~16 KB for UI readability.
pub fn diff_bundle_files(
    old_files: &BTreeMap<String, String>,
    new_files: &BTreeMap<String, String>,
) -> String {
    let mut keys: BTreeSet<&str> = BTreeSet::new();
    for k in old_files.keys() {
        keys.insert(k.as_str());
    }
    for k in new_files.keys() {
        keys.insert(k.as_str());
    }

    let mut out = String::new();
    for path in keys {
        if out.len() >= MAX_DIFF_BYTES {
            break;
        }
        match (old_files.get(path), new_files.get(path)) {
            (None, Some(new_content)) => {
                out.push_str(&format!("--- /dev/null\n+++ b/{path}\n"));
                let lines: Vec<&str> = new_content.lines().collect();
                out.push_str(&format!("@@ -0,0 +1,{} @@\n", lines.len()));
                for line in lines {
                    out.push('+');
                    out.push_str(line);
                    out.push('\n');
                }
            }
            (Some(old_content), None) => {
                out.push_str(&format!("--- a/{path}\n+++ /dev/null\n"));
                let lines: Vec<&str> = old_content.lines().collect();
                out.push_str(&format!("@@ -1,{} +0,0 @@\n", lines.len()));
                for line in lines {
                    out.push('-');
                    out.push_str(line);
                    out.push('\n');
                }
            }
            (Some(old_content), Some(new_content)) if old_content != new_content => {
                out.push_str(&format!("--- a/{path}\n+++ b/{path}\n"));
                append_unified_file_diff(&mut out, old_content, new_content);
            }
            _ => {}
        }
    }

    if out.len() > MAX_DIFF_BYTES {
        let mut cutoff = MAX_DIFF_BYTES;
        while cutoff > 0 && !out.is_char_boundary(cutoff) {
            cutoff -= 1;
        }
        out.truncate(cutoff);
        out.push_str("\n... (diff truncated)\n");
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DiffOp<'a> {
    Equal(&'a str),
    Delete(&'a str),
    Insert(&'a str),
}

fn append_unified_file_diff(out: &mut String, old_content: &str, new_content: &str) {
    let old_lines: Vec<&str> = old_content.lines().collect();
    let new_lines: Vec<&str> = new_content.lines().collect();

    if old_lines.len().saturating_mul(new_lines.len()) > MAX_LCS_CELLS {
        out.push_str(&format!(
            "@@ -1,{} +1,{} @@\n",
            old_lines.len(),
            new_lines.len()
        ));
        for line in old_lines {
            out.push('-');
            out.push_str(line);
            out.push('\n');
        }
        for line in new_lines {
            out.push('+');
            out.push_str(line);
            out.push('\n');
        }
        return;
    }

    let ops = compute_lcs_diff(&old_lines, &new_lines);
    let mut change_indices = Vec::new();
    for (idx, op) in ops.iter().enumerate() {
        if !matches!(op, DiffOp::Equal(_)) {
            change_indices.push(idx);
        }
    }
    if change_indices.is_empty() {
        return;
    }

    // Group nearby changes into hunks with DIFF_CONTEXT_LINES of context.
    let mut hunks: Vec<(usize, usize)> = Vec::new();
    for idx in change_indices {
        let start = idx.saturating_sub(DIFF_CONTEXT_LINES);
        let end = (idx + DIFF_CONTEXT_LINES + 1).min(ops.len());
        if let Some(last) = hunks.last_mut()
            && start <= last.1
        {
            last.1 = last.1.max(end);
            continue;
        }
        hunks.push((start, end));
    }

    for (h_start, h_end) in hunks {
        let mut old_start = 1usize;
        let mut new_start = 1usize;
        for op in &ops[..h_start] {
            match op {
                DiffOp::Equal(_) => {
                    old_start += 1;
                    new_start += 1;
                }
                DiffOp::Delete(_) => old_start += 1,
                DiffOp::Insert(_) => new_start += 1,
            }
        }
        let mut old_count = 0usize;
        let mut new_count = 0usize;
        for op in &ops[h_start..h_end] {
            match op {
                DiffOp::Equal(_) => {
                    old_count += 1;
                    new_count += 1;
                }
                DiffOp::Delete(_) => old_count += 1,
                DiffOp::Insert(_) => new_count += 1,
            }
        }
        out.push_str(&format!(
            "@@ -{old_start},{old_count} +{new_start},{new_count} @@\n"
        ));
        for op in &ops[h_start..h_end] {
            match op {
                DiffOp::Equal(line) => {
                    out.push(' ');
                    out.push_str(line);
                    out.push('\n');
                }
                DiffOp::Delete(line) => {
                    out.push('-');
                    out.push_str(line);
                    out.push('\n');
                }
                DiffOp::Insert(line) => {
                    out.push('+');
                    out.push_str(line);
                    out.push('\n');
                }
            }
        }
    }
}

fn compute_lcs_diff<'a>(old_lines: &[&'a str], new_lines: &[&'a str]) -> Vec<DiffOp<'a>> {
    let m = old_lines.len();
    let n = new_lines.len();
    let mut dp = vec![vec![0u32; n + 1]; m + 1];
    for i in (0..m).rev() {
        for j in (0..n).rev() {
            if old_lines[i] == new_lines[j] {
                dp[i][j] = dp[i + 1][j + 1] + 1;
            } else {
                dp[i][j] = dp[i + 1][j].max(dp[i][j + 1]);
            }
        }
    }

    let mut ops = Vec::with_capacity(m + n);
    let mut i = 0;
    let mut j = 0;
    while i < m && j < n {
        if old_lines[i] == new_lines[j] {
            ops.push(DiffOp::Equal(old_lines[i]));
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            ops.push(DiffOp::Delete(old_lines[i]));
            i += 1;
        } else {
            ops.push(DiffOp::Insert(new_lines[j]));
            j += 1;
        }
    }
    while i < m {
        ops.push(DiffOp::Delete(old_lines[i]));
        i += 1;
    }
    while j < n {
        ops.push(DiffOp::Insert(new_lines[j]));
        j += 1;
    }
    ops
}

/// Validates a relative bundle file path to prevent path traversal.
fn validate_bundle_rel_path(rel_path: &str) -> Result<PathBuf, AppError> {
    if rel_path.is_empty() || rel_path.contains('\0') {
        return Err(AppError::invalid(
            "bundle_files",
            "bundle file path must be non-empty",
        ));
    }
    if rel_path.starts_with('/') || rel_path.starts_with('\\') {
        return Err(AppError::invalid(
            "bundle_files",
            format!("bundle file path must be relative: {rel_path}"),
        ));
    }
    let path = Path::new(rel_path);
    if path.is_absolute() {
        return Err(AppError::invalid(
            "bundle_files",
            format!("bundle file path must be relative: {rel_path}"),
        ));
    }
    let mut clean = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Normal(seg) => clean.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(AppError::invalid(
                    "bundle_files",
                    format!("bundle file path contains disallowed traversal: {rel_path}"),
                ));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(AppError::invalid(
            "bundle_files",
            format!("invalid bundle file path: {rel_path}"),
        ));
    }
    Ok(clean)
}

/// Verifies `sha256` against [`compute_bundle_sha256`], rejects path traversal,
/// and writes bundle files into `base_dir/<connector_id>/<sha256>/`.
pub fn materialize_bundle(
    base_dir: &Path,
    connector_id: Uuid,
    sha256: &str,
    spec: &LaunchSpec,
    files: &BTreeMap<String, String>,
) -> Result<PathBuf, AppError> {
    if sha256.is_empty() || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(AppError::invalid(
            "bundle_sha256",
            "bundle sha256 must be a valid hex digest",
        ));
    }
    let computed = compute_bundle_sha256(spec, files);
    if computed != sha256 {
        return Err(AppError::conflict(format!(
            "bundle sha256 mismatch: expected {sha256}, computed {computed}"
        )));
    }

    // Validate all paths before writing anything to disk.
    let mut validated: Vec<(PathBuf, &str)> = Vec::with_capacity(files.len());
    for (rel_path, content) in files {
        let clean = validate_bundle_rel_path(rel_path)?;
        validated.push((clean, content.as_str()));
    }

    let dest_dir = base_dir.join(connector_id.to_string()).join(sha256);
    std::fs::create_dir_all(&dest_dir).map_err(AppError::internal)?;

    for (rel_path, content) in validated {
        let full_path = dest_dir.join(&rel_path);
        if let Some(parent) = full_path.parent() {
            std::fs::create_dir_all(parent).map_err(AppError::internal)?;
        }
        std::fs::write(&full_path, content.as_bytes()).map_err(AppError::internal)?;
        #[cfg(unix)]
        if content.starts_with("#!") {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&full_path)
                .map_err(AppError::internal)?
                .permissions();
            perms.set_mode(0o755);
            let _ = std::fs::set_permissions(&full_path, perms);
        }
    }

    Ok(dest_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_spec() -> LaunchSpec {
        LaunchSpec {
            command: "python3".to_string(),
            args: vec!["server.py".to_string(), "--stdio".to_string()],
            env: std::collections::HashMap::new(),
            flake_ref: None,
            package_spec: None,
            working_dir: None,
            idle_timeout_sec: Some(300),
            requested_capabilities: vec![],
        }
    }

    #[test]
    fn compute_sha256_is_deterministic_and_tamper_evident() {
        let spec = sample_spec();
        let mut files = BTreeMap::new();
        files.insert("server.py".to_string(), "print('hello')\n".to_string());
        files.insert("lib/util.py".to_string(), "X = 1\n".to_string());

        let h1 = compute_bundle_sha256(&spec, &files);
        let h2 = compute_bundle_sha256(&spec, &files);
        assert_eq!(h1, h2);
        assert_eq!(h1.len(), 64);
        assert!(
            h1.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        );

        // Mutating file content changes hash.
        let mut tampered_files = files.clone();
        tampered_files.insert("server.py".to_string(), "print('pwned')\n".to_string());
        assert_ne!(h1, compute_bundle_sha256(&spec, &tampered_files));

        // Mutating args changes hash.
        let mut tampered_spec = spec.clone();
        tampered_spec.args.push("--extra".to_string());
        assert_ne!(h1, compute_bundle_sha256(&tampered_spec, &files));
    }

    #[test]
    fn materialize_verifies_hash_and_rejects_traversal() {
        let dir = tempfile::tempdir().unwrap();
        let spec = sample_spec();
        let cid = Uuid::now_v7();

        let mut files = BTreeMap::new();
        files.insert(
            "server.py".to_string(),
            "#!/usr/bin/env python3\nprint('ok')\n".to_string(),
        );
        files.insert("nested/helper.py".to_string(), "VAL = 42\n".to_string());
        let sha = compute_bundle_sha256(&spec, &files);

        // Tampered hash fails.
        assert!(materialize_bundle(dir.path(), cid, &"0".repeat(64), &spec, &files).is_err());

        // Valid bundle materializes cleanly.
        let out = materialize_bundle(dir.path(), cid, &sha, &spec, &files).unwrap();
        assert_eq!(out, dir.path().join(cid.to_string()).join(&sha));
        assert_eq!(
            std::fs::read_to_string(out.join("nested/helper.py")).unwrap(),
            "VAL = 42\n"
        );

        // Traversal path rejected.
        let mut evil = BTreeMap::new();
        evil.insert("../escape.sh".to_string(), "echo bad".to_string());
        let evil_sha = compute_bundle_sha256(&spec, &evil);
        assert!(materialize_bundle(dir.path(), cid, &evil_sha, &spec, &evil).is_err());

        // Absolute path rejected.
        let mut abs = BTreeMap::new();
        abs.insert("/etc/passwd".to_string(), "nope".to_string());
        let abs_sha = compute_bundle_sha256(&spec, &abs);
        assert!(materialize_bundle(dir.path(), cid, &abs_sha, &spec, &abs).is_err());
    }

    #[test]
    fn diff_bundle_files_covers_add_remove_modify_and_cap() {
        let mut old_files = BTreeMap::new();
        old_files.insert("keep.txt".to_string(), "same\n".to_string());
        old_files.insert("remove.txt".to_string(), "bye\n".to_string());
        old_files.insert("edit.txt".to_string(), "a\nb\nc\n".to_string());

        let mut new_files = BTreeMap::new();
        new_files.insert("keep.txt".to_string(), "same\n".to_string());
        new_files.insert("add.txt".to_string(), "hello\nworld\n".to_string());
        new_files.insert("edit.txt".to_string(), "a\nB\nc\n".to_string());

        let diff = diff_bundle_files(&old_files, &new_files);
        assert!(diff.contains("--- /dev/null\n+++ b/add.txt\n"));
        assert!(diff.contains("+hello\n+world\n"));
        assert!(diff.contains("--- a/remove.txt\n+++ /dev/null\n"));
        assert!(diff.contains("-bye\n"));
        assert!(diff.contains("--- a/edit.txt\n+++ b/edit.txt\n"));
        assert!(diff.contains("-b\n+B\n"));
        assert!(!diff.contains("keep.txt"));

        // Large diff is capped around 16KB.
        let mut big = BTreeMap::new();
        big.insert("huge.txt".to_string(), "line\n".repeat(10_000));
        let capped = diff_bundle_files(&BTreeMap::new(), &big);
        assert!(capped.len() <= MAX_DIFF_BYTES + 64);
        assert!(capped.contains("(diff truncated)"));
    }
}
