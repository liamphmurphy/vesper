//! Cross-platform desktop application directories (macOS and Linux/XDG).

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

/// Maximum Unix domain socket path length (`sockaddr_un.sun_path`) we stay under
/// for PostgreSQL's `.s.PGSQL.<port>` socket files.
pub const MAX_PG_SOCKET_PATH_BYTES: usize = 96;

/// Reserve room for `/.s.PGSQL.65535.lock` (20 bytes) appended by PostgreSQL.
const PG_SOCKET_FILE_RESERVE_BYTES: usize = 20;

#[derive(Debug, thiserror::Error)]
pub enum PathsError {
    #[error("unable to determine home directory (HOME is not set)")]
    MissingHome,
    #[error("failed to create directory {path}: {source}")]
    CreateDir {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to set directory permissions on {path}: {source}")]
    Permissions {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// Target operating system layout for [`DesktopDirs`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopOs {
    MacOs,
    Linux,
    Other,
}

impl DesktopOs {
    pub fn current() -> Self {
        match std::env::consts::OS {
            "macos" => Self::MacOs,
            "linux" => Self::Linux,
            _ => Self::Other,
        }
    }
}

/// Resolved desktop directories for data, configuration, caches, and runtime sockets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopDirs {
    pub data_dir: PathBuf,
    pub config_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub runtime_dir: PathBuf,
}

impl DesktopDirs {
    /// Resolves directories for the current OS using process environment variables.
    pub fn resolve() -> Result<Self, PathsError> {
        let uid = current_uid();
        Self::resolve_with_env_and_uid(DesktopOs::current(), uid, |k| std::env::var(k).ok())
    }

    /// Pure resolver for unit testing across macOS and Linux/XDG environments.
    pub fn resolve_with_env<F>(os: DesktopOs, env_fn: F) -> Result<Self, PathsError>
    where
        F: Fn(&str) -> Option<String>,
    {
        Self::resolve_with_env_and_uid(os, current_uid(), env_fn)
    }

    /// Pure resolver with explicit OS, UID, and environment lookup.
    pub fn resolve_with_env_and_uid<F>(
        os: DesktopOs,
        uid: u32,
        env_fn: F,
    ) -> Result<Self, PathsError>
    where
        F: Fn(&str) -> Option<String>,
    {
        let non_empty = |key: &str| -> Option<String> {
            env_fn(key)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        let abs_env = |key: &str| -> Option<PathBuf> {
            non_empty(key)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
        };
        let home = non_empty("HOME").map(PathBuf::from);
        let require_home = || home.clone().ok_or(PathsError::MissingHome);

        let user_data_override = non_empty("VESPER_USER_DATA_DIR").map(PathBuf::from);

        match os {
            DesktopOs::MacOs => {
                let h = require_home()?;
                let data_dir = user_data_override
                    .unwrap_or_else(|| h.join("Library/Application Support/Vesper"));
                let config_dir = h.join("Library/Preferences/Vesper");
                let cache_dir = h.join("Library/Caches/Vesper");
                let runtime_dir = abs_env("TMPDIR")
                    .unwrap_or_else(|| PathBuf::from("/tmp"))
                    .join(format!("vesper-{uid}"));
                Ok(Self {
                    data_dir,
                    config_dir,
                    cache_dir,
                    runtime_dir,
                })
            }
            DesktopOs::Linux | DesktopOs::Other => {
                let data_dir = if let Some(override_dir) = user_data_override {
                    override_dir
                } else if let Some(xdg) = abs_env("XDG_DATA_HOME") {
                    xdg.join("vesper")
                } else {
                    require_home()?.join(".local/share/vesper")
                };

                let config_dir = if let Some(xdg) = abs_env("XDG_CONFIG_HOME") {
                    xdg.join("vesper")
                } else {
                    require_home()?.join(".config/vesper")
                };

                let cache_dir = if let Some(xdg) = abs_env("XDG_CACHE_HOME") {
                    xdg.join("vesper")
                } else {
                    require_home()?.join(".cache/vesper")
                };

                let runtime_dir = if let Some(xdg) = abs_env("XDG_RUNTIME_DIR") {
                    xdg.join("vesper")
                } else {
                    PathBuf::from(format!("/tmp/vesper-{uid}"))
                };

                Ok(Self {
                    data_dir,
                    config_dir,
                    cache_dir,
                    runtime_dir,
                })
            }
        }
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.data_dir.join("logs")
    }

    pub fn log_file(&self) -> PathBuf {
        self.logs_dir().join("vesper-app.log")
    }

    pub fn secrets_dir(&self) -> PathBuf {
        self.config_dir.join("secrets")
    }

    pub fn instance_lock_path(&self) -> PathBuf {
        self.runtime_dir.join("instance.lock")
    }

    pub fn deep_link_socket_path(&self) -> PathBuf {
        self.runtime_dir.join("deep-link.sock")
    }

    /// Returns a directory for PostgreSQL Unix domain sockets that is guaranteed
    /// to keep `<dir>/.s.PGSQL.<port>.lock` strictly under [`MAX_PG_SOCKET_PATH_BYTES`].
    pub fn postgres_socket_dir(&self) -> PathBuf {
        let data_candidate = self.data_dir.join("pg-sock");
        if fits_pg_socket_limit(&data_candidate) {
            return data_candidate;
        }
        let runtime_candidate = self.runtime_dir.join("pg-sock");
        if fits_pg_socket_limit(&runtime_candidate) {
            return runtime_candidate;
        }
        let mut hasher = Sha256::new();
        hasher.update(self.data_dir.as_os_str().as_encoded_bytes());
        let digest = hex::encode(hasher.finalize());
        let short = &digest[..12];
        PathBuf::from(format!("/tmp/vesper-pg-{short}"))
    }

    /// Creates all desktop directories on disk, restricting `config_dir` and
    /// `runtime_dir` to owner-only (`0700`) on Unix.
    pub fn ensure_dirs(&self) -> Result<(), PathsError> {
        for (dir, private) in [
            (&self.data_dir, false),
            (&self.config_dir, true),
            (&self.cache_dir, false),
            (&self.runtime_dir, true),
        ] {
            std::fs::create_dir_all(dir).map_err(|source| PathsError::CreateDir {
                path: dir.clone(),
                source,
            })?;
            #[cfg(unix)]
            if private {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).map_err(
                    |source| PathsError::Permissions {
                        path: dir.clone(),
                        source,
                    },
                )?;
            }
        }
        Ok(())
    }
}

fn fits_pg_socket_limit(dir: &Path) -> bool {
    let len = dir.as_os_str().as_encoded_bytes().len();
    len + PG_SOCKET_FILE_RESERVE_BYTES < MAX_PG_SOCKET_PATH_BYTES
}

#[cfg(unix)]
fn current_uid() -> u32 {
    // SAFETY: `geteuid` is a thread-safe POSIX syscall with no preconditions.
    unsafe { libc::geteuid() }
}

#[cfg(not(unix))]
fn current_uid() -> u32 {
    0
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn env_map(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |k| map.get(k).cloned()
    }

    #[test]
    fn resolves_macos_standard_dirs() {
        let dirs = DesktopDirs::resolve_with_env_and_uid(
            DesktopOs::MacOs,
            501,
            env_map(&[("HOME", "/Users/alice"), ("TMPDIR", "/var/folders/ab/cd/")]),
        )
        .unwrap();

        assert_eq!(
            dirs.data_dir,
            PathBuf::from("/Users/alice/Library/Application Support/Vesper")
        );
        assert_eq!(
            dirs.config_dir,
            PathBuf::from("/Users/alice/Library/Preferences/Vesper")
        );
        assert_eq!(
            dirs.cache_dir,
            PathBuf::from("/Users/alice/Library/Caches/Vesper")
        );
        assert_eq!(
            dirs.runtime_dir,
            PathBuf::from("/var/folders/ab/cd/vesper-501")
        );
    }

    #[test]
    fn resolves_linux_xdg_overrides() {
        let dirs = DesktopDirs::resolve_with_env_and_uid(
            DesktopOs::Linux,
            1000,
            env_map(&[
                ("XDG_DATA_HOME", "/srv/data"),
                ("XDG_CONFIG_HOME", "/srv/config"),
                ("XDG_CACHE_HOME", "/srv/cache"),
                ("XDG_RUNTIME_DIR", "/run/user/1000"),
            ]),
        )
        .unwrap();

        assert_eq!(dirs.data_dir, PathBuf::from("/srv/data/vesper"));
        assert_eq!(dirs.config_dir, PathBuf::from("/srv/config/vesper"));
        assert_eq!(dirs.cache_dir, PathBuf::from("/srv/cache/vesper"));
        assert_eq!(dirs.runtime_dir, PathBuf::from("/run/user/1000/vesper"));
    }

    #[test]
    fn resolves_linux_defaults_and_ignores_relative_xdg() {
        let dirs = DesktopDirs::resolve_with_env_and_uid(
            DesktopOs::Linux,
            1000,
            env_map(&[
                ("HOME", "/home/bob"),
                ("XDG_DATA_HOME", "relative/path"),
                ("XDG_RUNTIME_DIR", "not/abs"),
            ]),
        )
        .unwrap();

        assert_eq!(
            dirs.data_dir,
            PathBuf::from("/home/bob/.local/share/vesper")
        );
        assert_eq!(dirs.config_dir, PathBuf::from("/home/bob/.config/vesper"));
        assert_eq!(dirs.cache_dir, PathBuf::from("/home/bob/.cache/vesper"));
        assert_eq!(dirs.runtime_dir, PathBuf::from("/tmp/vesper-1000"));
    }

    #[test]
    fn honors_vesper_user_data_dir_override() {
        let dirs = DesktopDirs::resolve_with_env_and_uid(
            DesktopOs::Linux,
            1000,
            env_map(&[
                ("HOME", "/home/bob"),
                ("VESPER_USER_DATA_DIR", "/tmp/custom-vesper"),
            ]),
        )
        .unwrap();

        assert_eq!(dirs.data_dir, PathBuf::from("/tmp/custom-vesper"));
    }

    #[test]
    fn errors_when_home_missing_and_needed() {
        let err = DesktopDirs::resolve_with_env_and_uid(DesktopOs::Linux, 1000, env_map(&[]))
            .unwrap_err();
        assert!(matches!(err, PathsError::MissingHome));
    }

    #[test]
    fn postgres_socket_dir_respects_sun_path_limit() {
        // Short data_dir uses <data_dir>/pg-sock directly.
        let short = DesktopDirs {
            data_dir: PathBuf::from("/tmp/v"),
            config_dir: PathBuf::from("/tmp/c"),
            cache_dir: PathBuf::from("/tmp/ca"),
            runtime_dir: PathBuf::from("/run/user/1000/vesper"),
        };
        assert_eq!(short.postgres_socket_dir(), PathBuf::from("/tmp/v/pg-sock"));

        // Long data_dir falls back to runtime_dir if short enough.
        let long_data = PathBuf::from(
            "/home/very-long-username/Library/Application Support/Vesper/nested/workspace/profile",
        );
        let fallback_runtime = DesktopDirs {
            data_dir: long_data.clone(),
            config_dir: PathBuf::from("/tmp/c"),
            cache_dir: PathBuf::from("/tmp/ca"),
            runtime_dir: PathBuf::from("/run/user/1000/vesper"),
        };
        let rt_sock = fallback_runtime.postgres_socket_dir();
        assert_eq!(rt_sock, PathBuf::from("/run/user/1000/vesper/pg-sock"));
        assert!(
            rt_sock.to_string_lossy().len() + PG_SOCKET_FILE_RESERVE_BYTES
                < MAX_PG_SOCKET_PATH_BYTES
        );

        // When both data_dir and runtime_dir are too long, falls back to /tmp/vesper-pg-<hash>.
        let fallback_tmp = DesktopDirs {
            data_dir: long_data.clone(),
            config_dir: PathBuf::from("/tmp/c"),
            cache_dir: PathBuf::from("/tmp/ca"),
            runtime_dir: long_data,
        };
        let tmp_sock = fallback_tmp.postgres_socket_dir();
        let tmp_str = tmp_sock.to_string_lossy();
        assert!(tmp_str.starts_with("/tmp/vesper-pg-"));
        assert!(tmp_str.len() + PG_SOCKET_FILE_RESERVE_BYTES < MAX_PG_SOCKET_PATH_BYTES);
    }
}
