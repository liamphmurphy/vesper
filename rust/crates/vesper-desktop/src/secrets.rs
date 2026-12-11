//! Cross-platform secret storage for desktop shells (key files, Linux Secret Service, in-memory).

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;

use base64::Engine as _;
use rand::TryRng;
use rand::rngs::{SysError, SysRng};
use vesper_core::secrets::SecretBox;

/// Default secret account name for the local stack's `SECRETS_KEY`.
pub const SECRETS_KEY_ACCOUNT: &str = "secrets_key";

/// Default D-Bus Secret Service application/service attribute.
pub const DEFAULT_SECRET_SERVICE: &str = "dev.vesper.desktop";

#[derive(Debug, thiserror::Error)]
pub enum SecretStoreError {
    #[error("invalid secret name {name:?}")]
    InvalidName { name: String },
    #[error("stored SECRETS_KEY is invalid (expected 32-byte base64 key)")]
    InvalidKey,
    #[error("secret store backend unavailable: {0}")]
    BackendUnavailable(String),
    #[error("secret store command failed: {0}")]
    CommandFailed(String),
    #[error("secret store lock poisoned")]
    LockPoisoned,
    #[error("secret store I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("random number generation failed: {0}")]
    Random(#[from] SysError),
}

/// Cross-platform key/value secret store used by the desktop shell.
pub trait SecretStore: Send + Sync {
    fn get(&self, name: &str) -> Result<Option<String>, SecretStoreError>;
    fn set(&self, name: &str, value: &str) -> Result<(), SecretStoreError>;
    fn delete(&self, name: &str) -> Result<(), SecretStoreError>;

    /// Loads the persisted `SECRETS_KEY` or generates, validates, and stores a
    /// new 32-byte base64 key compatible with [`vesper_core::secrets::SecretBox`].
    fn load_or_generate_secrets_key(&self) -> Result<String, SecretStoreError> {
        if let Some(existing) = self.get(SECRETS_KEY_ACCOUNT)? {
            let trimmed = existing.trim().to_string();
            match SecretBox::new(&trimmed) {
                Ok(Some(_)) => return Ok(trimmed),
                Ok(None) | Err(_) => return Err(SecretStoreError::InvalidKey),
            }
        }

        let mut raw = [0u8; 32];
        SysRng.try_fill_bytes(&mut raw)?;
        let encoded = base64::engine::general_purpose::STANDARD.encode(raw);
        if !matches!(SecretBox::new(&encoded), Ok(Some(_))) {
            return Err(SecretStoreError::InvalidKey);
        }
        self.set(SECRETS_KEY_ACCOUNT, &encoded)?;
        Ok(encoded)
    }
}

fn validate_secret_name(name: &str) -> Result<(), SecretStoreError> {
    if name.is_empty()
        || name.len() > 128
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        || name.starts_with('.')
    {
        return Err(SecretStoreError::InvalidName {
            name: name.to_string(),
        });
    }
    Ok(())
}

/// File-backed secret store keeping each secret in a `0600` file inside a `0700`
/// directory, written atomically via temp file + rename.
#[derive(Debug, Clone)]
pub struct KeyFileSecretStore {
    dir: PathBuf,
}

impl KeyFileSecretStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path_for(&self, name: &str) -> Result<PathBuf, SecretStoreError> {
        validate_secret_name(name)?;
        Ok(self.dir.join(format!("{name}.secret")))
    }

    fn ensure_dir(&self) -> Result<(), SecretStoreError> {
        std::fs::create_dir_all(&self.dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(0o700))?;
        }
        Ok(())
    }
}

impl SecretStore for KeyFileSecretStore {
    fn get(&self, name: &str) -> Result<Option<String>, SecretStoreError> {
        let path = self.path_for(name)?;
        match std::fs::read_to_string(&path) {
            Ok(content) => Ok(Some(content)),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(SecretStoreError::Io(err)),
        }
    }

    fn set(&self, name: &str, value: &str) -> Result<(), SecretStoreError> {
        self.ensure_dir()?;
        let target = self.path_for(name)?;
        let mut suffix = [0u8; 8];
        SysRng.try_fill_bytes(&mut suffix)?;
        let tmp_path = self
            .dir
            .join(format!(".{name}.{}.tmp", hex::encode(suffix)));

        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }

        let write_result = (|| -> Result<(), SecretStoreError> {
            let mut file = opts.open(&tmp_path)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
            }
            file.write_all(value.as_bytes())?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&tmp_path, &target)?;
            Ok(())
        })();

        if write_result.is_err() {
            let _ = std::fs::remove_file(&tmp_path);
        }
        write_result
    }

    fn delete(&self, name: &str) -> Result<(), SecretStoreError> {
        let path = self.path_for(name)?;
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(SecretStoreError::Io(err)),
        }
    }
}

/// Linux freedesktop.org Secret Service adapter backed by `secret-tool`.
#[derive(Debug, Clone)]
pub struct SecretToolStore {
    binary: PathBuf,
    service: String,
}

impl SecretToolStore {
    pub fn new(service: impl Into<String>) -> Self {
        Self {
            binary: PathBuf::from("secret-tool"),
            service: service.into(),
        }
    }

    pub fn with_binary(binary: impl Into<PathBuf>, service: impl Into<String>) -> Self {
        Self {
            binary: binary.into(),
            service: service.into(),
        }
    }

    fn map_spawn_err(err: std::io::Error) -> SecretStoreError {
        if err.kind() == std::io::ErrorKind::NotFound {
            SecretStoreError::BackendUnavailable("secret-tool binary not found".into())
        } else {
            SecretStoreError::BackendUnavailable(err.to_string())
        }
    }
}

impl Default for SecretToolStore {
    fn default() -> Self {
        Self::new(DEFAULT_SECRET_SERVICE)
    }
}

impl SecretStore for SecretToolStore {
    fn get(&self, name: &str) -> Result<Option<String>, SecretStoreError> {
        validate_secret_name(name)?;
        let output = Command::new(&self.binary)
            .args(["lookup", "service", &self.service, "account", name])
            .output()
            .map_err(Self::map_spawn_err)?;

        if output.status.success() {
            let val = String::from_utf8_lossy(&output.stdout).into_owned();
            if val.is_empty() {
                Ok(None)
            } else {
                Ok(Some(val))
            }
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            // `secret-tool lookup` exits 1 with empty stderr when the entry is simply absent.
            if output.status.code() == Some(1) && stderr.is_empty() {
                Ok(None)
            } else {
                Err(SecretStoreError::BackendUnavailable(if stderr.is_empty() {
                    format!("secret-tool lookup exited with {}", output.status)
                } else {
                    stderr
                }))
            }
        }
    }

    fn set(&self, name: &str, value: &str) -> Result<(), SecretStoreError> {
        validate_secret_name(name)?;
        let label = format!("Vesper ({name})");
        let mut child = Command::new(&self.binary)
            .args([
                "store",
                "--label",
                &label,
                "service",
                &self.service,
                "account",
                name,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(Self::map_spawn_err)?;

        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(value.as_bytes())?;
        }
        let output = child.wait_with_output()?;
        if output.status.success() {
            Ok(())
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            Err(SecretStoreError::BackendUnavailable(if stderr.is_empty() {
                format!("secret-tool store exited with {}", output.status)
            } else {
                stderr
            }))
        }
    }

    fn delete(&self, name: &str) -> Result<(), SecretStoreError> {
        validate_secret_name(name)?;
        let output = Command::new(&self.binary)
            .args(["clear", "service", &self.service, "account", name])
            .output()
            .map_err(Self::map_spawn_err)?;
        if output.status.success() {
            Ok(())
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            Err(SecretStoreError::BackendUnavailable(if stderr.is_empty() {
                format!("secret-tool clear exited with {}", output.status)
            } else {
                stderr
            }))
        }
    }
}

/// Chains a primary [`SecretStore`] (e.g. [`SecretToolStore`]) with a local
/// fallback (e.g. [`KeyFileSecretStore`]) for headless or container Linux hosts.
#[derive(Debug, Clone)]
pub struct FallbackSecretStore<P, F> {
    primary: P,
    fallback: F,
}

impl<P, F> FallbackSecretStore<P, F> {
    pub fn new(primary: P, fallback: F) -> Self {
        Self { primary, fallback }
    }
}

fn is_fallback_error(err: &SecretStoreError) -> bool {
    matches!(
        err,
        SecretStoreError::BackendUnavailable(_) | SecretStoreError::CommandFailed(_)
    )
}

impl<P: SecretStore, F: SecretStore> SecretStore for FallbackSecretStore<P, F> {
    fn get(&self, name: &str) -> Result<Option<String>, SecretStoreError> {
        match self.primary.get(name) {
            Ok(Some(v)) => Ok(Some(v)),
            Ok(None) => self.fallback.get(name),
            Err(err) if is_fallback_error(&err) => self.fallback.get(name),
            Err(err) => Err(err),
        }
    }

    fn set(&self, name: &str, value: &str) -> Result<(), SecretStoreError> {
        match self.primary.set(name, value) {
            Ok(()) => Ok(()),
            Err(err) if is_fallback_error(&err) => self.fallback.set(name, value),
            Err(err) => Err(err),
        }
    }

    fn delete(&self, name: &str) -> Result<(), SecretStoreError> {
        let primary_res = self.primary.delete(name);
        let fallback_res = self.fallback.delete(name);
        match primary_res {
            Ok(()) => fallback_res,
            Err(err) if is_fallback_error(&err) => fallback_res,
            Err(err) => Err(err),
        }
    }
}

/// In-memory secret store for tests.
#[derive(Debug, Default)]
pub struct InMemorySecretStore {
    values: Mutex<HashMap<String, String>>,
}

impl InMemorySecretStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl SecretStore for InMemorySecretStore {
    fn get(&self, name: &str) -> Result<Option<String>, SecretStoreError> {
        validate_secret_name(name)?;
        let guard = self
            .values
            .lock()
            .map_err(|_| SecretStoreError::LockPoisoned)?;
        Ok(guard.get(name).cloned())
    }

    fn set(&self, name: &str, value: &str) -> Result<(), SecretStoreError> {
        validate_secret_name(name)?;
        let mut guard = self
            .values
            .lock()
            .map_err(|_| SecretStoreError::LockPoisoned)?;
        guard.insert(name.to_string(), value.to_string());
        Ok(())
    }

    fn delete(&self, name: &str) -> Result<(), SecretStoreError> {
        validate_secret_name(name)?;
        let mut guard = self
            .values
            .lock()
            .map_err(|_| SecretStoreError::LockPoisoned)?;
        guard.remove(name);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyfile_store_roundtrip_permissions_and_secrets_key() {
        let tmp = tempfile::tempdir().unwrap();
        let store = KeyFileSecretStore::new(tmp.path().join("secrets"));

        assert_eq!(store.get("api_token").unwrap(), None);
        store.set("api_token", "super-secret").unwrap();
        assert_eq!(
            store.get("api_token").unwrap().as_deref(),
            Some("super-secret")
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir_mode = std::fs::metadata(store.dir()).unwrap().permissions().mode() & 0o777;
            let file_mode = std::fs::metadata(store.dir().join("api_token.secret"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700);
            assert_eq!(file_mode, 0o600);
        }

        // Generate and reload SECRETS_KEY, verifying compatibility with SecretBox.
        let key1 = store.load_or_generate_secrets_key().unwrap();
        let key2 = store.load_or_generate_secrets_key().unwrap();
        assert_eq!(key1, key2);
        assert!(matches!(SecretBox::new(&key1), Ok(Some(_))));

        store.delete("api_token").unwrap();
        assert_eq!(store.get("api_token").unwrap(), None);
    }

    #[test]
    fn rejects_invalid_secret_names_and_corrupted_key() {
        let store = InMemorySecretStore::new();
        assert!(matches!(
            store.set("../escape", "x"),
            Err(SecretStoreError::InvalidName { .. })
        ));
        assert!(matches!(
            store.set(".hidden", "x"),
            Err(SecretStoreError::InvalidName { .. })
        ));

        store.set(SECRETS_KEY_ACCOUNT, "not-a-valid-key").unwrap();
        assert!(matches!(
            store.load_or_generate_secrets_key(),
            Err(SecretStoreError::InvalidKey)
        ));
    }

    #[test]
    fn fallback_store_uses_keyfile_when_secret_tool_missing() {
        let tmp = tempfile::tempdir().unwrap();
        let primary = SecretToolStore::with_binary(
            tmp.path().join("definitely-missing-secret-tool"),
            DEFAULT_SECRET_SERVICE,
        );
        let fallback = KeyFileSecretStore::new(tmp.path().join("secrets"));
        let chained = FallbackSecretStore::new(primary, fallback);

        let key = chained.load_or_generate_secrets_key().unwrap();
        assert_eq!(chained.load_or_generate_secrets_key().unwrap(), key);
        assert!(matches!(SecretBox::new(&key), Ok(Some(_))));
    }
}
