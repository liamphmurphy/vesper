//! Ephemeral per-turn credential materialization (`ZeroizingCredentialGuard`)
//! for Plane 2 Zero-DB compute nodes.
//!
//! Materializes a [`PreparedCredentialBundle`] into a `0700` per-turn scratch
//! directory (`files`, `0600` `ssh_private_key`, `known_hosts`, and merged env
//! map) and scrubs every materialized file with zero bytes, unlinks it, and
//! zeroizes in-memory strings on [`Drop`].

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};

use sha2::{Digest as _, Sha256};
use uuid::Uuid;
use vesper_harness::login_files::HARNESS_LOGIN_FILES;
use vesper_node_proto::PreparedCredentialBundle;

use crate::error::NodeError;
use crate::safe_fs;

/// Name prefix of per-turn credential scratch directories.
const TURN_CREDS_PREFIX: &str = "turn-creds-";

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
    safe_fs::create_private_dir_all(dir, 0o700)
}

/// How credential `files` are mirrored into a workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorkspaceFiles {
    /// The turn owns the workspace: write (overwrite) every file and remove
    /// them on drop.
    Own,
    /// A mid-turn job shares a live turn's workspace: leave files already
    /// there untouched (they belong to the turn) and only write, and later
    /// remove, the missing ones.
    KeepExisting,
}

fn shell_single_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Double-quotes a path for an OpenSSH `-o Option=value` argument.
///
/// OpenSSH parses `UserKnownHostsFile` as a whitespace-separated list of
/// filenames and expands `%` tokens inside it, so shell-quoting alone splits
/// paths containing spaces (such as macOS `~/Library/Application Support/...`).
fn openssh_option_path_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '%' => out.push_str("%%"),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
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
    /// Files this guard created: `(root, relative path, length)`. Only these
    /// are zeroed and unlinked on drop.
    tracked_files: Vec<(PathBuf, PathBuf, usize)>,
    materialized_paths: Vec<PathBuf>,
    /// Secret file contents (credential files, SSH key) kept for redaction.
    secret_contents: Vec<String>,
    ssh_private_key_path: Option<PathBuf>,
    known_hosts_path: Option<PathBuf>,
    env: BTreeMap<String, String>,
    /// Set by [`Self::materialize_for_warm_session`]: the SSH files live
    /// here instead of in `scratch_dir`.
    session_ssh: Option<Arc<SessionSshFiles>>,
}

impl ZeroizingCredentialGuard {
    /// Materializes `bundle` into a fresh `0700` scratch directory inside `parent_dir`.
    pub fn materialize(
        parent_dir: &Path,
        mut bundle: PreparedCredentialBundle,
    ) -> Result<Self, NodeError> {
        let empty_env = BTreeMap::new();
        let res = Self::materialize_inner(
            parent_dir,
            None,
            WorkspaceFiles::Own,
            &empty_env,
            &mut bundle,
        );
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
        let res = Self::materialize_inner(
            parent_dir,
            workspace_dir,
            WorkspaceFiles::Own,
            turn_env,
            &mut bundle,
        );
        zeroize_bundle(&mut bundle);
        res
    }

    /// Like [`Self::materialize_for_workspace`], for a mid-turn job (subagent,
    /// push stage) that shares a live turn's workspace: credential files
    /// already present there are left alone (and never removed by this
    /// guard), so dropping it can't delete the turn's own login files.
    pub fn materialize_for_shared_workspace(
        parent_dir: &Path,
        workspace_dir: Option<&Path>,
        turn_env: &BTreeMap<String, String>,
        mut bundle: PreparedCredentialBundle,
    ) -> Result<Self, NodeError> {
        let res = Self::materialize_inner(
            parent_dir,
            workspace_dir,
            WorkspaceFiles::KeepExisting,
            turn_env,
            &mut bundle,
        );
        zeroize_bundle(&mut bundle);
        res
    }

    fn materialize_inner(
        parent_dir: &Path,
        workspace_dir: Option<&Path>,
        ws_files: WorkspaceFiles,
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
            secret_contents: Vec::new(),
            ssh_private_key_path: None,
            known_hosts_path: None,
            env: turn_env.clone(),
            session_ssh: None,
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
            guard.secret_contents.push(content.clone());
            let scratch_rel = Path::new("files").join(&rel);
            safe_fs::write_file_in_root(&scratch_dir, &scratch_rel, content.as_bytes(), 0o600)?;
            guard
                .tracked_files
                .push((scratch_dir.clone(), scratch_rel.clone(), content.len()));
            guard
                .materialized_paths
                .push(scratch_dir.join(&scratch_rel));

            // Harness login files are home-relative: mirrored into the
            // workspace they would sit in the checkout as stray live tokens.
            let is_login_file = HARNESS_LOGIN_FILES.iter().any(|f| rel == Path::new(f));
            if let Some(ws_dir) = workspace_dir.filter(|_| !is_login_file) {
                // Recorded either way: callers keep these paths out of git.
                guard.materialized_paths.push(ws_dir.join(&rel));
                if ws_files == WorkspaceFiles::KeepExisting
                    && safe_fs::regular_file_exists_in_root(ws_dir, &rel)
                {
                    continue;
                }
                // Refuses a symbolic link anywhere on the path (a repo's
                // `.claude -> docs` would otherwise land the login in a
                // tracked file); the error names the path, never the content.
                safe_fs::write_file_in_root(ws_dir, &rel, content.as_bytes(), 0o600)?;
                guard
                    .tracked_files
                    .push((ws_dir.to_path_buf(), rel.clone(), content.len()));
            }
        }

        if let Some(kh_raw) = bundle.known_hosts.as_deref().filter(|s| !s.is_empty()) {
            let mut kh_bytes = kh_raw.as_bytes().to_vec();
            if !kh_bytes.ends_with(b"\n") {
                kh_bytes.push(b'\n');
            }
            let kh_path = scratch_dir.join("known_hosts");
            safe_fs::write_file_in_root(&scratch_dir, Path::new("known_hosts"), &kh_bytes, 0o600)?;
            let len = kh_bytes.len();
            kh_bytes.fill(0);
            std::hint::black_box(kh_bytes.as_mut_slice());
            guard
                .tracked_files
                .push((scratch_dir.clone(), PathBuf::from("known_hosts"), len));
            guard.materialized_paths.push(kh_path.clone());
            guard.known_hosts_path = Some(kh_path);
        }

        if let Some(key_raw) = bundle.ssh_private_key.as_deref().filter(|s| !s.is_empty()) {
            let mut key_bytes = key_raw.as_bytes().to_vec();
            if !key_bytes.ends_with(b"\n") {
                key_bytes.push(b'\n');
            }
            let key_path = scratch_dir.join("ssh_private_key");
            safe_fs::write_file_in_root(
                &scratch_dir,
                Path::new("ssh_private_key"),
                &key_bytes,
                0o600,
            )?;
            let len = key_bytes.len();
            key_bytes.fill(0);
            std::hint::black_box(key_bytes.as_mut_slice());
            guard.secret_contents.push(key_raw.to_string());
            guard
                .tracked_files
                .push((scratch_dir.clone(), PathBuf::from("ssh_private_key"), len));
            guard.materialized_paths.push(key_path.clone());

            let ssh_cmd = git_ssh_command(&key_path, guard.known_hosts_path.as_deref());
            guard
                .env
                .entry("GIT_SSH_COMMAND".to_string())
                .or_insert(ssh_cmd);

            guard.ssh_private_key_path = Some(key_path);
        }

        Ok(guard)
    }

    /// Like [`Self::materialize_for_workspace`], for a turn whose CLI may
    /// stay warm for the chat's next turn. The SSH key and `known_hosts` go
    /// in `run_id`'s [`SessionSshFiles`] instead of this turn's scratch dir,
    /// so the `GIT_SSH_COMMAND` a warm process keeps stays valid (and keeps
    /// the same value, which the warm session's fingerprint includes) after
    /// this guard is dropped.
    pub fn materialize_for_warm_session(
        parent_dir: &Path,
        workspace_dir: Option<&Path>,
        turn_env: &BTreeMap<String, String>,
        mut bundle: PreparedCredentialBundle,
        sessions: &SessionSshRegistry,
        run_id: &str,
    ) -> Result<Self, NodeError> {
        let res = Self::materialize_warm_inner(
            parent_dir,
            workspace_dir,
            turn_env,
            &mut bundle,
            sessions,
            run_id,
        );
        zeroize_bundle(&mut bundle);
        res
    }

    fn materialize_warm_inner(
        parent_dir: &Path,
        workspace_dir: Option<&Path>,
        turn_env: &BTreeMap<String, String>,
        bundle: &mut PreparedCredentialBundle,
        sessions: &SessionSshRegistry,
        run_id: &str,
    ) -> Result<Self, NodeError> {
        // Without a key nothing names `known_hosts`: it stays in the
        // bundle and goes in the turn's scratch dir, as for any turn.
        let key = bundle.ssh_private_key.take().filter(|s| !s.is_empty());
        let known_hosts = key.as_ref().and_then(|_| bundle.known_hosts.take());
        let session_ssh = match &key {
            Some(key) => Some(sessions.for_run(
                parent_dir,
                run_id,
                key,
                known_hosts.as_deref().filter(|s| !s.is_empty()),
            )?),
            None => None,
        };
        let mut guard = Self::materialize_inner(
            parent_dir,
            workspace_dir,
            WorkspaceFiles::Own,
            turn_env,
            bundle,
        )?;
        if let (Some(mut key), Some(ssh)) = (key, session_ssh) {
            guard.secret_contents.push(key.clone());
            zeroize_string(&mut key);
            guard
                .env
                .entry("GIT_SSH_COMMAND".to_string())
                .or_insert_with(|| ssh.ssh_command.clone());
            guard.materialized_paths.push(ssh.key_path.clone());
            guard
                .materialized_paths
                .extend(ssh.known_hosts_path.iter().cloned());
            guard.ssh_private_key_path = Some(ssh.key_path.clone());
            guard.known_hosts_path.clone_from(&ssh.known_hosts_path);
            guard.session_ssh = Some(ssh);
        }
        if let Some(mut kh) = known_hosts {
            zeroize_string(&mut kh);
        }
        Ok(guard)
    }

    /// The warm-session SSH files this turn uses, if any: a warm CLI keeps
    /// a clone so they outlive the turn while it can still run git.
    #[must_use]
    pub fn session_ssh(&self) -> Option<&Arc<SessionSshFiles>> {
        self.session_ssh.as_ref()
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

    /// All secret file paths materialized by this guard (workspace paths
    /// included even when a shared-workspace guard left an existing file).
    #[must_use]
    pub fn materialized_files(&self) -> &[PathBuf] {
        &self.materialized_paths
    }

    /// Secret file contents (credential files, SSH private key) to redact
    /// from agent output; env values are in [`Self::env`].
    #[must_use]
    pub fn secret_file_contents(&self) -> &[String] {
        &self.secret_contents
    }
}

impl Drop for ZeroizingCredentialGuard {
    fn drop(&mut self) {
        for (root, rel, recorded_len) in self.tracked_files.drain(..) {
            safe_fs::scrub_and_unlink_in_root(&root, &rel, recorded_len);
        }
        self.materialized_paths.clear();
        for mut c in self.secret_contents.drain(..) {
            zeroize_string(&mut c);
        }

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

/// `GIT_SSH_COMMAND` for a materialized key: host keys pinned when
/// `known_hosts` came with it, else trusted on first use.
fn git_ssh_command(key_path: &Path, known_hosts_path: Option<&Path>) -> String {
    let key = shell_single_quote(&key_path.to_string_lossy());
    match known_hosts_path {
        Some(kh_path) => {
            let kh_opt = format!(
                "UserKnownHostsFile={}",
                openssh_option_path_quote(&kh_path.to_string_lossy()),
            );
            format!(
                "ssh -i {key} -o IdentitiesOnly=yes -o {} -o StrictHostKeyChecking=yes",
                shell_single_quote(&kh_opt),
            )
        }
        None => format!("ssh -i {key} -o IdentitiesOnly=yes -o StrictHostKeyChecking=accept-new"),
    }
}

/// A chat's git SSH key and `known_hosts` in a `0700` `turn-creds-*` dir of
/// their own, shared by the chat's turns and its warm CLI (whose
/// environment names the key) for as long as any of them holds it. Dropping
/// the last holder zeroes and unlinks the files and removes the dir; the
/// node's startup sweep removes it after a crash.
#[derive(Debug)]
pub struct SessionSshFiles {
    dir: PathBuf,
    /// What was written, so a changed key or `known_hosts` gets new files.
    digest: [u8; 32],
    /// Files written: `(name in dir, length)`.
    tracked: Vec<(PathBuf, usize)>,
    key_path: PathBuf,
    known_hosts_path: Option<PathBuf>,
    ssh_command: String,
}

impl SessionSshFiles {
    fn digest(key: &str, known_hosts: Option<&str>) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(key.as_bytes());
        h.update([0]);
        if let Some(kh) = known_hosts {
            h.update([1]);
            h.update(kh.as_bytes());
        }
        h.finalize().into()
    }

    fn materialize(
        parent_dir: &Path,
        key: &str,
        known_hosts: Option<&str>,
    ) -> Result<Self, NodeError> {
        create_dir_0700_all(parent_dir)?;
        let dir = parent_dir.join(format!("{TURN_CREDS_PREFIX}{}", Uuid::new_v4()));
        create_dir_0700_all(&dir)?;
        // Built up in place, so `Drop` scrubs whatever was written if a
        // later write fails.
        let mut files = Self {
            key_path: dir.join("ssh_private_key"),
            known_hosts_path: None,
            dir,
            digest: Self::digest(key, known_hosts),
            tracked: Vec::new(),
            ssh_command: String::new(),
        };
        if let Some(kh) = known_hosts {
            let len = files.write("known_hosts", kh)?;
            files.known_hosts_path = Some(files.dir.join("known_hosts"));
            files.tracked.push(("known_hosts".into(), len));
        }
        let len = files.write("ssh_private_key", key)?;
        files.tracked.push(("ssh_private_key".into(), len));
        files.ssh_command = git_ssh_command(&files.key_path, files.known_hosts_path.as_deref());
        Ok(files)
    }

    /// Writes `content` (newline-terminated) as `0600` `name`; returns its length.
    fn write(&self, name: &str, content: &str) -> Result<usize, NodeError> {
        let mut bytes = content.as_bytes().to_vec();
        if !bytes.ends_with(b"\n") {
            bytes.push(b'\n');
        }
        let res = safe_fs::write_file_in_root(&self.dir, Path::new(name), &bytes, 0o600);
        let len = bytes.len();
        bytes.fill(0);
        std::hint::black_box(bytes.as_mut_slice());
        res.map(|()| len)
    }

    /// The `0700` dir holding the files (mounted read-only into a sandbox).
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

impl Drop for SessionSshFiles {
    fn drop(&mut self) {
        for (rel, len) in self.tracked.drain(..) {
            safe_fs::scrub_and_unlink_in_root(&self.dir, &rel, len);
        }
        zeroize_string(&mut self.ssh_command);
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// Each run's live [`SessionSshFiles`], so a follow-up turn names the same
/// key path its warm CLI already has.
#[derive(Debug, Default, Clone)]
pub struct SessionSshRegistry(Arc<Mutex<HashMap<String, Weak<SessionSshFiles>>>>);

impl SessionSshRegistry {
    /// `run_id`'s files while something still holds them and they match
    /// `key` and `known_hosts`; otherwise new ones in a new dir (a warm
    /// session holding the old ones then no longer matches, and ends).
    pub fn for_run(
        &self,
        parent_dir: &Path,
        run_id: &str,
        key: &str,
        known_hosts: Option<&str>,
    ) -> Result<Arc<SessionSshFiles>, NodeError> {
        let mut runs = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        runs.retain(|_, files| files.strong_count() > 0);
        let digest = SessionSshFiles::digest(key, known_hosts);
        if let Some(files) = runs.get(run_id).and_then(Weak::upgrade)
            && files.digest == digest
        {
            return Ok(files);
        }
        let files = Arc::new(SessionSshFiles::materialize(parent_dir, key, known_hosts)?);
        runs.insert(run_id.to_owned(), Arc::downgrade(&files));
        Ok(files)
    }
}

/// Zeroes and removes `turn-creds-*` scratch directories under
/// `scratch_root` left behind by a crash (no guard dropped them). Call at
/// node startup, before any turn runs. Returns how many were removed.
pub fn sweep_stale_turn_scratch(scratch_root: &Path) -> usize {
    let Ok(entries) = fs::read_dir(scratch_root) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().starts_with(TURN_CREDS_PREFIX) {
            continue;
        }
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if ft.is_dir() {
            scrub_tree(&path, Path::new(""));
            let _ = fs::remove_dir_all(&path);
        } else {
            let _ = fs::remove_file(&path);
        }
        removed += 1;
    }
    removed
}

/// Zero-fills every regular file below `root/rel` without following links.
fn scrub_tree(root: &Path, rel: &Path) {
    let Ok(entries) = fs::read_dir(root.join(rel)) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let child = rel.join(entry.file_name());
        if ft.is_dir() {
            scrub_tree(root, &child);
        } else if ft.is_file() {
            safe_fs::scrub_and_unlink_in_root(root, &child, 0);
        }
    }
}

/// Opens `path` read-only for tests/callers inspecting permissions.
#[cfg(test)]
pub(crate) fn open_readonly(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::File::open(path)
}
