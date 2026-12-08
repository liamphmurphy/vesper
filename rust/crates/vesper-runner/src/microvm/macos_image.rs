//! macOS golden image loader (Tart VM directory layout).
//!
//! Ported from `server/internal/runner/microvm/macos_image.go`.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use serde::Deserialize;

/// Installed macOS disk image filename inside a golden image directory.
pub const MACOS_DISK_FILE: &str = "disk.img";
/// Auxiliary storage (NVRAM) filename inside a golden image directory.
pub const MACOS_AUX_FILE: &str = "nvram.bin";
/// Tart VM configuration JSON filename inside a golden image directory.
pub const MACOS_CONFIG_FILE: &str = "config.json";

/// A prepared macOS golden image that macOS guest VMs clone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MacOsImage {
    pub dir: PathBuf,
    pub disk_path: PathBuf,
    pub aux_path: PathBuf,
    /// `VZMacHardwareModel`'s data representation.
    pub hardware_model: Vec<u8>,
}

/// Errors returned by [`load_macos_image`].
#[derive(Debug, thiserror::Error)]
pub enum MacOsImageError {
    #[error("microvm: no macOS image directory")]
    NoDir,
    #[error("microvm: macOS image {}: {source}", dir.display())]
    ReadConfig {
        dir: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("microvm: macOS image {}: {MACOS_CONFIG_FILE}: {source}", dir.display())]
    InvalidConfigJson {
        dir: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    #[error(
        "microvm: macOS image {}: {MACOS_CONFIG_FILE}: invalid hardwareModel base64: {source}",
        dir.display()
    )]
    InvalidHardwareModelBase64 {
        dir: PathBuf,
        #[source]
        source: base64::DecodeError,
    },
    #[error("microvm: macOS image {} is a {os:?} VM, not darwin", dir.display())]
    WrongOs { dir: PathBuf, os: String },
    #[error(
        "microvm: macOS image {} is for {arch:?}; Apple silicon needs arm64",
        dir.display()
    )]
    WrongArch { dir: PathBuf, arch: String },
    #[error("microvm: macOS image {}: {MACOS_CONFIG_FILE} has no hardwareModel", dir.display())]
    MissingHardwareModel { dir: PathBuf },
    #[error("microvm: macOS image {}: {}: {message}", dir.display(), path.display())]
    BrokenImageFile {
        dir: PathBuf,
        path: PathBuf,
        message: String,
    },
    #[error("microvm: macOS image {}: {file} isn't a file", dir.display())]
    NotRegularFile { dir: PathBuf, file: String },
}

#[derive(Deserialize)]
struct MacOsImageConfig {
    #[serde(default)]
    os: String,
    #[serde(default)]
    arch: String,
    /// Base64-encoded bytes (matching Go's `[]byte` JSON marshaling).
    #[serde(default, rename = "hardwareModel")]
    hardware_model: Option<String>,
}

/// Reads the golden image in `dir`.
///
/// Returns an error for which [`is_macos_image_missing`] is `true` when `dir`
/// is empty or has no `config.json`, so callers can treat "not set up" as macOS
/// guests being disabled. A half-copied image (missing `disk.img` or
/// `nvram.bin`) returns a non-missing error.
pub fn load_macos_image(dir: impl AsRef<Path>) -> Result<MacOsImage, MacOsImageError> {
    let dir = dir.as_ref();
    if dir.as_os_str().is_empty() {
        return Err(MacOsImageError::NoDir);
    }
    let dir_buf = dir.to_path_buf();
    let raw =
        fs::read(dir.join(MACOS_CONFIG_FILE)).map_err(|source| MacOsImageError::ReadConfig {
            dir: dir_buf.clone(),
            source,
        })?;
    let cfg: MacOsImageConfig =
        serde_json::from_slice(&raw).map_err(|source| MacOsImageError::InvalidConfigJson {
            dir: dir_buf.clone(),
            source,
        })?;
    if !cfg.os.is_empty() && cfg.os != "darwin" {
        return Err(MacOsImageError::WrongOs {
            dir: dir_buf,
            os: cfg.os,
        });
    }
    if !cfg.arch.is_empty() && cfg.arch != "arm64" {
        return Err(MacOsImageError::WrongArch {
            dir: dir_buf,
            arch: cfg.arch,
        });
    }
    let hw_b64 = cfg
        .hardware_model
        .ok_or_else(|| MacOsImageError::MissingHardwareModel {
            dir: dir_buf.clone(),
        })?;
    let hardware_model = BASE64_STANDARD.decode(&hw_b64).map_err(|source| {
        MacOsImageError::InvalidHardwareModelBase64 {
            dir: dir_buf.clone(),
            source,
        }
    })?;
    if hardware_model.is_empty() {
        return Err(MacOsImageError::MissingHardwareModel { dir: dir_buf });
    }

    let disk_path = dir.join(MACOS_DISK_FILE);
    let aux_path = dir.join(MACOS_AUX_FILE);
    for (name, path) in [(MACOS_DISK_FILE, &disk_path), (MACOS_AUX_FILE, &aux_path)] {
        let meta = fs::metadata(path).map_err(|e| MacOsImageError::BrokenImageFile {
            dir: dir_buf.clone(),
            path: path.clone(),
            message: e.to_string(),
        })?;
        if !meta.is_file() {
            return Err(MacOsImageError::NotRegularFile {
                dir: dir_buf,
                file: name.to_owned(),
            });
        }
    }

    Ok(MacOsImage {
        dir: dir_buf,
        disk_path,
        aux_path,
        hardware_model,
    })
}

/// Reports whether `err` means there is no image configured/present to load.
pub fn is_macos_image_missing(err: &MacOsImageError) -> bool {
    match err {
        MacOsImageError::NoDir => true,
        MacOsImageError::ReadConfig { source, .. } => source.kind() == io::ErrorKind::NotFound,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_macos_image(dir: &Path, config: &str) {
        for (name, data) in [
            (MACOS_DISK_FILE, "disk"),
            (MACOS_AUX_FILE, "nvram"),
            (MACOS_CONFIG_FILE, config),
        ] {
            fs::write(dir.join(name), data.as_bytes()).unwrap();
        }
    }

    #[test]
    fn load_macos_image_reads_tart_layout() {
        let dir = tempfile::tempdir().unwrap();
        write_macos_image(
            dir.path(),
            r#"{"version":1,"os":"darwin","arch":"arm64","cpuCount":4,"memorySize":8589934592,"hardwareModel":"aHctbW9kZWw=","ecid":"ZWNpZA=="}"#,
        );
        let img = load_macos_image(dir.path()).unwrap();
        assert_eq!(img.hardware_model, b"hw-model");
        assert_eq!(img.disk_path, dir.path().join(MACOS_DISK_FILE));
        assert_eq!(img.aux_path, dir.path().join(MACOS_AUX_FILE));
    }

    #[test]
    fn load_macos_image_missing_dir_is_not_exist() {
        let tmp = tempfile::tempdir().unwrap();
        let err = load_macos_image(tmp.path().join("none")).unwrap_err();
        assert!(is_macos_image_missing(&err), "err = {err}");

        let err = load_macos_image("").unwrap_err();
        assert!(is_macos_image_missing(&err), "empty dir err = {err}");
    }

    #[test]
    fn load_macos_image_rejects_bad_images() {
        let cases = [
            (
                "linux",
                r#"{"os":"linux","arch":"arm64","hardwareModel":"aHc="}"#,
            ),
            (
                "intel",
                r#"{"os":"darwin","arch":"amd64","hardwareModel":"aHc="}"#,
            ),
            ("no hardware", r#"{"os":"darwin","arch":"arm64"}"#),
            ("not json", "{"),
            (
                "bad base64",
                r#"{"os":"darwin","arch":"arm64","hardwareModel":"!!!not-b64!!!"}"#,
            ),
        ];
        for (name, cfg) in cases {
            let dir = tempfile::tempdir().unwrap();
            write_macos_image(dir.path(), cfg);
            let err = load_macos_image(dir.path()).unwrap_err();
            assert!(
                !is_macos_image_missing(&err),
                "case {name}: err = {err}, want bad-image error"
            );
        }

        // Half-copied image (missing disk.img) is broken, not missing.
        let dir = tempfile::tempdir().unwrap();
        write_macos_image(
            dir.path(),
            r#"{"os":"darwin","arch":"arm64","hardwareModel":"aHc="}"#,
        );
        fs::remove_file(dir.path().join(MACOS_DISK_FILE)).unwrap();
        let err = load_macos_image(dir.path()).unwrap_err();
        assert!(!is_macos_image_missing(&err), "err = {err}");
        assert!(
            err.to_string().contains(MACOS_DISK_FILE),
            "err = {err}, want missing {MACOS_DISK_FILE}"
        );
    }
}
