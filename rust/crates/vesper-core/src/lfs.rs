//! Shared Git LFS pointer parsing, validation, staging manifest types, and
//! size constants used across the proxy, push staging, approval shipping, and
//! PR quality gate layers.

use serde::{Deserialize, Serialize};

/// Required first line prefix of every Git LFS v1 pointer file.
pub const LFS_POINTER_PREFIX: &str = "version https://git-lfs.github.com/spec/v1";

/// Maximum byte length of a Git LFS pointer blob (spec recommends < 1024 bytes).
pub const LFS_POINTER_MAX_BYTES: usize = 1024;

/// Maximum size of a single Git LFS object accepted by the host proxy or push
/// staging (512 MiB).
pub const MAX_LFS_OBJECT_BYTES: u64 = 512 << 20;

/// Maximum combined size of all newly staged Git LFS objects in a single push
/// request (2 GiB).
pub const MAX_LFS_PUSH_TOTAL_BYTES: u64 = 2 << 30;

/// Default cap for the host pull-through Git LFS object cache (`16` GiB).
pub const DEFAULT_LFS_CACHE_MAX_GB: u64 = 16;

/// Default size threshold above which non-LFS raw binary files are flagged when
/// a repository uses Git LFS (`5` MiB).
pub const DEFAULT_MAX_NON_LFS_BINARY_BYTES: u64 = 5 << 20;

/// Per-Space or per-turn Git LFS activation policy.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LfsMode {
    /// Activate trusted `git-lfs` filter binding automatically when the
    /// repository declares `filter=lfs` in `.gitattributes` and the runner has
    /// a verified `git-lfs` binary.
    #[default]
    Auto,
    /// Always bind the trusted `git-lfs` binary into the turn git environment
    /// when available.
    Enabled,
    /// Never bind `git-lfs` filters in the turn environment.
    Disabled,
}

impl LfsMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Enabled => "enabled",
            Self::Disabled => "disabled",
        }
    }

    pub fn parse_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "enabled" => Some(Self::Enabled),
            "disabled" => Some(Self::Disabled),
            _ => None,
        }
    }
}

/// Parsed Git LFS v1 pointer metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LfsPointer {
    /// Lowercase 64-hex SHA-256 object ID.
    pub oid: String,
    /// Uncompressed payload size in bytes.
    pub size: u64,
}

/// Entry written by guest-side staging into `.vesper-run/push/<id>.lfs.json`
/// before host verification and upload into the `lfs-staging` blob bucket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuestLfsObject {
    pub oid: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
}

/// Verified Git LFS object staged in Vesper's `lfs-staging` blob bucket,
/// persisted in `push_requests.lfs_objects` until push approval/auto-ship or
/// rejection cleanup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedLfsObject {
    pub oid: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    pub blob_key: String,
}

/// Returns `true` when `s` is a valid 64-character lowercase hex SHA-256 OID.
pub fn is_valid_lfs_oid(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Parses a Git LFS v1 pointer blob. Returns `None` if `raw` exceeds
/// [`LFS_POINTER_MAX_BYTES`], is not valid UTF-8, lacks the required version
/// header, or does not contain a valid `oid sha256:<hex>` and `size <u64>`.
pub fn parse_lfs_pointer(raw: &[u8]) -> Option<LfsPointer> {
    if raw.is_empty() || raw.len() > LFS_POINTER_MAX_BYTES {
        return None;
    }
    let text = std::str::from_utf8(raw).ok()?;
    parse_lfs_pointer_str(text)
}

/// Parses a Git LFS v1 pointer from UTF-8 text.
pub fn parse_lfs_pointer_str(text: &str) -> Option<LfsPointer> {
    if text.len() > LFS_POINTER_MAX_BYTES {
        return None;
    }
    let mut lines = text.lines();
    let first = lines.next()?.trim_end_matches('\r');
    if first != LFS_POINTER_PREFIX {
        return None;
    }
    let mut oid: Option<String> = None;
    let mut size: Option<u64> = None;
    for raw_line in lines {
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("oid sha256:") {
            if !is_valid_lfs_oid(rest) {
                return None;
            }
            oid = Some(rest.to_owned());
        } else if let Some(rest) = line.strip_prefix("size ") {
            size = Some(rest.parse::<u64>().ok()?);
        }
    }
    Some(LfsPointer {
        oid: oid?,
        size: size?,
    })
}

/// Formats a byte count into a concise IEC size label (e.g. `4.2 MiB`).
pub fn format_lfs_size(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.1} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

/// Formats a compact human-readable LFS pointer badge (e.g.
/// `[Git LFS · 4.2 MiB · sha256:9f3a1b2c…]`).
pub fn format_lfs_badge(ptr: &LfsPointer) -> String {
    let short = ptr.oid.get(..8).unwrap_or(&ptr.oid);
    format!(
        "[Git LFS · {} · sha256:{short}…]",
        format_lfs_size(ptr.size)
    )
}

/// Parses a `push_requests.lfs_objects` JSONB value into verified entries.
pub fn parse_staged_lfs_objects(raw: &serde_json::Value) -> Vec<StagedLfsObject> {
    serde_json::from_value::<Vec<StagedLfsObject>>(raw.clone())
        .unwrap_or_default()
        .into_iter()
        .filter(|o| is_valid_lfs_oid(&o.oid) && !o.blob_key.trim().is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_valid_and_invalid_lfs_pointers() {
        let oid = "9f3a1b2c0000000000000000000000000000000000000000000000000000abcd";
        let ptr_text =
            format!("version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize 4404019\n");
        let parsed = parse_lfs_pointer(ptr_text.as_bytes()).expect("valid pointer");
        assert_eq!(parsed.oid, oid);
        assert_eq!(parsed.size, 4_404_019);
        assert_eq!(
            format_lfs_badge(&parsed),
            "[Git LFS · 4.2 MiB · sha256:9f3a1b2c…]"
        );

        // Uppercase hex OID is invalid per Git LFS spec.
        let bad_oid = ptr_text.replace("abcd", "ABCD");
        assert!(parse_lfs_pointer(bad_oid.as_bytes()).is_none());

        // Missing header or oversized blob fails.
        assert!(parse_lfs_pointer(b"oid sha256:aaa\nsize 10\n").is_none());
        let big = format!("{ptr_text}{}", "x".repeat(2000));
        assert!(parse_lfs_pointer(big.as_bytes()).is_none());
    }

    #[test]
    fn lfs_mode_roundtrip() {
        assert_eq!(LfsMode::default(), LfsMode::Auto);
        for (raw, want) in [
            ("auto", LfsMode::Auto),
            ("ENABLED", LfsMode::Enabled),
            ("disabled", LfsMode::Disabled),
        ] {
            assert_eq!(LfsMode::parse_str(raw), Some(want));
        }
        assert_eq!(LfsMode::parse_str("bogus"), None);
    }
}
