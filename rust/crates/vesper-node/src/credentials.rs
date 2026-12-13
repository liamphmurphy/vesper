//! Ephemeral per-turn credential materialization (`ZeroizingCredentialGuard`)
//! for Plane 2 Zero-DB compute nodes.
//!
//! Materializes a [`PreparedCredentialBundle`] into a `0700` per-turn scratch
//! directory (`files`, `0600` `ssh_private_key`, `known_hosts`, and merged env
//! map) and scrubs every materialized file with zero bytes, unlinks it, and
//! zeroizes in-memory strings on [`Drop`].

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};

use uuid::Uuid;
use vesper_harness::login_files::HARNESS_LOGIN_FILES;
use vesper_proto::runner_node::PreparedCredentialBundle;

use crate::error::NodeError;

/// Scrubs a `String`'s underlying heap allocation with zero bytes without
/// reallocating or using `unsafe`, preventing dead-store elision via `black_box`.
pub fn zeroize_string(s: &mut String) {
    let mut bytes = std::mem::take(s).into_bytes();
    bytes.fill(0);
    std::hint::black_box(bytes.as_mut_slice());
    bytes.clear();
}

/// Zeroizes every string inside a [`PreparedCredentialBundle`].
pub fn zeroize_bundle(bundle: &mut PreparedCredentialBundle) {
    let env_entries = std::mem::take(&mut bundle.env);
    for (mut k, mut v) in env_entries {
        zeroize_string(&mut k);
        zeroize_string(&mut v);
    }
    let file_entries = std::mem::take(&mut bundle.files);
    for (mut k, mut v) in file_entries {
        zeroize_string(&mut k);
        zeroize_string(&mut v);
    }
    if let Some(mut key) = bundle.ssh_private_key.take() {
        zeroize_string(&mut key);
    }
    if let Some(mut kh) = bundle.known_hosts.take() {
        zeroize_string(&mut kh);
    }
    if let Some(mut name) = bundle.git_author_name.take() {
        zeroize_string(&mut name);
    }
    if let Some(mut email) = bundle.git_author_email.take() {
        zeroize_string(&mut email);
    }
}

/// Validates and normalizes a relative path so it cannot escape its base directory.
pub(crate) fn validate_safe_relative_path(raw: &str) -> Result<PathBuf, NodeError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(NodeError::InvalidInput(
            "relative file path must not be empty".into(),
        ));
    }
    let candidate = Path::new(trimmed);
    let mut clean = PathBuf::new();
    for comp in candidate.components() {
        match comp {
            Component::Normal(seg) => clean.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(NodeError::InvalidInput(format!(
                    "unsafe relative credential path: {trimmed:?}"
                )));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(NodeError::InvalidInput(format!(
            "empty normalized credential path: {trimmed:?}"
        )));
    }
    Ok(clean)
}

fn create_dir_0700_all(dir: &Path) -> Result<(), NodeError> {
    fs::create_dir_all(dir)?;
    set_mode(dir, 0o700)?;
    Ok(())
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> Result<(), NodeError> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    Ok(())
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) -> Result<(), NodeError> {
    Ok(())
}

fn write_secret_file_0600(path: &Path, bytes: &[u8]) -> Result<(), NodeError> {
    if let Some(parent) = path.parent() {
        create_dir_0700_all(parent)?;
    }
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(path)?;
    set_mode(path, 0o600)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

fn shell_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// RAII guard owning a per-turn `0700` credential scratch directory and merged
/// turn environment variables.
///
/// On [`Drop`], every materialized file is overwritten with zero bytes, synced,
/// and unlinked, the scratch directory is removed, and all in-memory credential
/// strings are zeroized.
#[derive(Debug)]
pub struct ZeroizingCredentialGuard {
    scratch_dir: PathBuf,
    tracked_files: Vec<(PathBuf, usize)>,
    materialized_paths: Vec<PathBuf>,
    ssh_private_key_path: Option<PathBuf>,
    known_hosts_path: Option<PathBuf>,
    env: BTreeMap<String, String>,
}

impl ZeroizingCredentialGuard {
    /// Materializes `bundle` into a fresh `0700` scratch directory inside `parent_dir`.
    pub fn materialize(
        parent_dir: &Path,
        mut bundle: PreparedCredentialBundle,
    ) -> Result<Self, NodeError> {
        let empty_env = BTreeMap::new();
        let res = Self::materialize_inner(parent_dir, None, &empty_env, &mut bundle);
        zeroize_bundle(&mut bundle);
        res
    }

    /// Materializes `bundle` into a fresh `0700` scratch directory inside `parent_dir`,
    /// mirroring relative `bundle.files` into `workspace_dir` (when provided; never a
    /// harness login file) and
    /// merging `turn_env` with `bundle.env`, git author variables, and `GIT_SSH_COMMAND`.
    pub fn materialize_for_workspace(
        parent_dir: &Path,
        workspace_dir: Option<&Path>,
        turn_env: &BTreeMap<String, String>,
        mut bundle: PreparedCredentialBundle,
    ) -> Result<Self, NodeError> {
        let res = Self::materialize_inner(parent_dir, workspace_dir, turn_env, &mut bundle);
        zeroize_bundle(&mut bundle);
        res
    }

    fn materialize_inner(
        parent_dir: &Path,
        workspace_dir: Option<&Path>,
        turn_env: &BTreeMap<String, String>,
        bundle: &mut PreparedCredentialBundle,
    ) -> Result<Self, NodeError> {
        create_dir_0700_all(parent_dir)?;
        let scratch_dir = parent_dir.join(format!("turn-creds-{}", Uuid::new_v4()));
        create_dir_0700_all(&scratch_dir)?;

        // Build the guard progressively so that if an error occurs partway through,
        // `Drop` still zeroizes and unlinks everything written so far!
        let mut guard = Self {
            scratch_dir: scratch_dir.clone(),
            tracked_files: Vec::new(),
            materialized_paths: Vec::new(),
            ssh_private_key_path: None,
            known_hosts_path: None,
            env: turn_env.clone(),
        };

        for (k, v) in &bundle.env {
            guard.env.insert(k.clone(), v.clone());
        }

        if let Some(name) = bundle
            .git_author_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            guard
                .env
                .entry("GIT_AUTHOR_NAME".to_string())
                .or_insert_with(|| name.to_string());
            guard
                .env
                .entry("GIT_COMMITTER_NAME".to_string())
                .or_insert_with(|| name.to_string());
        }

        if let Some(email) = bundle
            .git_author_email
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            guard
                .env
                .entry("GIT_AUTHOR_EMAIL".to_string())
                .or_insert_with(|| email.to_string());
            guard
                .env
                .entry("GIT_COMMITTER_EMAIL".to_string())
                .or_insert_with(|| email.to_string());
        }

        for (rel_raw, content) in &bundle.files {
            let rel = validate_safe_relative_path(rel_raw)?;
            let scratch_target = scratch_dir.join("files").join(&rel);
            write_secret_file_0600(&scratch_target, content.as_bytes())?;
            guard
                .tracked_files
                .push((scratch_target.clone(), content.len()));
            guard.materialized_paths.push(scratch_target);

            // Harness login files are home-relative: mirrored into the
            // workspace they would sit in the checkout as stray live tokens.
            let is_login_file = HARNESS_LOGIN_FILES.iter().any(|f| rel == Path::new(f));
            if let Some(ws_dir) = workspace_dir.filter(|_| !is_login_file) {
                let ws_target = ws_dir.join(&rel);
                if let Some(ws_parent) = ws_target.parent() {
                    fs::create_dir_all(ws_parent)?;
                }
                write_secret_file_0600(&ws_target, content.as_bytes())?;
                guard.tracked_files.push((ws_target.clone(), content.len()));
                guard.materialized_paths.push(ws_target);
            }
        }

        if let Some(kh_raw) = bundle.known_hosts.as_deref().filter(|s| !s.is_empty()) {
            let mut kh_bytes = kh_raw.as_bytes().to_vec();
            if !kh_bytes.ends_with(b"\n") {
                kh_bytes.push(b'\n');
            }
            let kh_path = scratch_dir.join("known_hosts");
            write_secret_file_0600(&kh_path, &kh_bytes)?;
            let len = kh_bytes.len();
            kh_bytes.fill(0);
            std::hint::black_box(kh_bytes.as_mut_slice());
            guard.tracked_files.push((kh_path.clone(), len));
            guard.materialized_paths.push(kh_path.clone());
            guard.known_hosts_path = Some(kh_path);
        }

        if let Some(key_raw) = bundle.ssh_private_key.as_deref().filter(|s| !s.is_empty()) {
            let mut key_bytes = key_raw.as_bytes().to_vec();
            if !key_bytes.ends_with(b"\n") {
                key_bytes.push(b'\n');
            }
            let key_path = scratch_dir.join("ssh_private_key");
            write_secret_file_0600(&key_path, &key_bytes)?;
            let len = key_bytes.len();
            key_bytes.fill(0);
            std::hint::black_box(key_bytes.as_mut_slice());
            guard.tracked_files.push((key_path.clone(), len));
            guard.materialized_paths.push(key_path.clone());

            let ssh_cmd = if let Some(kh_path) = &guard.known_hosts_path {
                format!(
                    "ssh -i {} -o IdentitiesOnly=yes -o UserKnownHostsFile={} -o StrictHostKeyChecking=yes",
                    shell_single_quote(&key_path.to_string_lossy()),
                    shell_single_quote(&kh_path.to_string_lossy()),
                )
            } else {
                format!(
                    "ssh -i {} -o IdentitiesOnly=yes -o StrictHostKeyChecking=accept-new",
                    shell_single_quote(&key_path.to_string_lossy()),
                )
            };
            guard
                .env
                .entry("GIT_SSH_COMMAND".to_string())
                .or_insert(ssh_cmd);

            guard.ssh_private_key_path = Some(key_path);
        }

        Ok(guard)
    }

    /// Path to the `0700` per-turn credential scratch directory.
    #[must_use]
    pub fn scratch_dir(&self) -> &Path {
        &self.scratch_dir
    }

    /// Merged turn environment map including credential env vars, git author vars,
    /// and `GIT_SSH_COMMAND` (when `ssh_private_key` was provided).
    #[must_use]
    pub fn env(&self) -> &BTreeMap<String, String> {
        &self.env
    }

    /// Path to the `0600` materialized SSH private key file, if present.
    #[must_use]
    pub fn ssh_private_key_path(&self) -> Option<&Path> {
        self.ssh_private_key_path.as_deref()
    }

    /// Path to the `0600` materialized `known_hosts` file, if present.
    #[must_use]
    pub fn known_hosts_path(&self) -> Option<&Path> {
        self.known_hosts_path.as_deref()
    }

    /// All secret file paths materialized by this guard.
    #[must_use]
    pub fn materialized_files(&self) -> &[PathBuf] {
        &self.materialized_paths
    }
}

fn overwrite_with_zeros_and_unlink(path: &Path, recorded_len: usize) {
    let file_len = fs::metadata(path)
        .ok()
        .and_then(|m| usize::try_from(m.len()).ok())
        .unwrap_or(0);
    let scrub_len = recorded_len.max(file_len);
    if let Ok(mut file) = OpenOptions::new().write(true).open(path) {
        let _ = file.seek(SeekFrom::Start(0));
        if scrub_len > 0 {
            let chunk = [0u8; 4096];
            let mut remaining = scrub_len;
            while remaining > 0 {
                let to_write = remaining.min(chunk.len());
                if file.write_all(&chunk[..to_write]).is_err() {
                    break;
                }
                remaining -= to_write;
            }
        }
        let _ = file.sync_all();
    }
    let _ = fs::remove_file(path);
}

impl Drop for ZeroizingCredentialGuard {
    fn drop(&mut self) {
        for (path, recorded_len) in self.tracked_files.drain(..) {
            overwrite_with_zeros_and_unlink(&path, recorded_len);
        }
        self.materialized_paths.clear();

        if let Some(mut p) = self.ssh_private_key_path.take() {
            let mut s = p.as_mut_os_string().to_string_lossy().into_owned();
            zeroize_string(&mut s);
        }
        if let Some(mut p) = self.known_hosts_path.take() {
            let mut s = p.as_mut_os_string().to_string_lossy().into_owned();
            zeroize_string(&mut s);
        }

        let env_entries = std::mem::take(&mut self.env);
        for (mut k, mut v) in env_entries {
            zeroize_string(&mut k);
            zeroize_string(&mut v);
        }

        let _ = fs::remove_dir_all(&self.scratch_dir);
    }
}

/// Opens `path` read-only for tests/callers inspecting permissions.
#[cfg(test)]
pub(crate) fn open_readonly(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::File::open(path)
}
