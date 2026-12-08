//! The mac API: how `mac` in a run's Linux VM reaches the host's macOS guest
//! broker, over HTTP at `mac.vesper.internal`. A call is:
//!
//! 1. POST [`MAC_PATH_START`]: boot the run's macOS VM if it isn't running.
//!    The response is NDJSON [`MacStatus`] lines, ending in "ready" or "error".
//! 2. POST [`MAC_PATH_PLAN`] with a [`MacPlanReq`]: the files that changed
//!    since the last sync. Read-only.
//! 3. POST [`MAC_PATH_UPLOAD`]: the [`MacManifest`] framed by
//!    [`write_mac_manifest`] (`[len u32 BE][JSON]`), then a tar of the files
//!    the plan asked for. Files in the last manifest but not this one are
//!    deleted.
//! 4. POST [`MAC_PATH_EXEC`] with a [`MacExecReq`]: the response streams the
//!    command's output as `FRAME_STDOUT`, `FRAME_STDERR` and a final
//!    `FRAME_EXEC_EXIT`.
//! 5. POST [`MAC_PATH_PULL`] with a [`MacPullReq`] (optional): a tar of those
//!    paths, streamed as `FRAME_STDOUT` chunks, then `FRAME_EXEC_EXIT`.
//!
//! POST [`MAC_PATH_AGENT_LOG`], on its own, returns the end of the macOS guest
//! agent's log and the start of the guest's newest kernel panic report as
//! text, for when the guest itself misbehaves.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};

use crate::error::{Error, Result};
use crate::json::{marshal, null_as_default};
use crate::proto::read_full;

pub const MAC_PATH_START: &str = "/v1/start";
pub const MAC_PATH_PLAN: &str = "/v1/sync/plan";
pub const MAC_PATH_UPLOAD: &str = "/v1/sync/upload";
pub const MAC_PATH_EXEC: &str = "/v1/exec";
pub const MAC_PATH_PULL: &str = "/v1/pull";
pub const MAC_PATH_AGENT_LOG: &str = "/v1/agent-log";

/// Where launchd writes the macOS guest agent's stderr (StandardErrorPath in
/// deploy/microvm/macos-golden.sh).
pub const MAC_AGENT_LOG_PATH: &str = "/var/log/vesper-guest-agent.log";

/// Where macOS saves kernel panic reports, written on the boot after the
/// panic. `mac --agent-log` shows the newest.
pub const MAC_PANIC_REPORT_DIRS: &[&str] = &[
    "/Library/Logs/DiagnosticReports",
    "/private/var/db/PanicReporter",
];

/// Bounds a manifest: about 200k files of typical path length.
pub const MAC_MAX_MANIFEST_BYTES: usize = 32 << 20;

/// One synced file, keyed by its slash-separated path relative to the synced
/// tree's root.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MacFile {
    #[serde(rename = "p")]
    pub path: String,
    #[serde(rename = "s")]
    pub size: i64,
    #[serde(rename = "m")]
    pub mode: u32,
    #[serde(rename = "t")]
    pub mtime_ns: i64,
}

/// Every file under `root`, a directory relative to the synced tree's root
/// ("" for all of it). A run with several checkouts syncs each on its own, so
/// an upload only deletes files under its root.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MacManifest {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub root: String,
    #[serde(deserialize_with = "null_as_default")]
    pub files: Vec<MacFile>,
}

/// Asks which of these files the macOS copy lacks or has stale.
pub type MacPlanReq = MacManifest;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MacPlanResp {
    #[serde(deserialize_with = "null_as_default")]
    pub need: Vec<String>,
}

/// One NDJSON line of the start response.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MacStatus {
    /// "waiting" (no macOS VM slot free), "booting", "ready" or "error".
    pub status: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MacExecReq {
    #[serde(deserialize_with = "null_as_default")]
    pub argv: Vec<String>,
    /// Relative to the synced tree's root; "" is the root.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub dir: String,
    #[serde(
        skip_serializing_if = "BTreeMap::is_empty",
        deserialize_with = "null_as_default"
    )]
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MacPullReq {
    /// Relative to the synced tree's root.
    #[serde(deserialize_with = "null_as_default")]
    pub paths: Vec<String>,
}

/// Returns `p` as a clean relative path inside the synced tree, or an error
/// for an absolute path, one that leaves the tree, or the root itself unless
/// `allow_root` (which then yields "").
pub fn clean_mac_path(p: &str, allow_root: bool) -> Result<String> {
    if p.contains('\0') || p.contains('\\') {
        return Err(Error::MacInvalidPath(p.to_owned()));
    }
    if p.starts_with('/') {
        return Err(Error::MacAbsolutePath(p.to_owned()));
    }
    let c = clean_slash_path(p);
    if c == ".." || c.starts_with("../") {
        return Err(Error::MacPathEscapes(p.to_owned()));
    }
    if c == "." {
        return if allow_root {
            Ok(String::new())
        } else {
            Err(Error::MacPathIsRoot)
        };
    }
    Ok(c)
}

/// Go's `path.Clean`: the shortest equivalent slash path, purely lexically.
fn clean_slash_path(p: &str) -> String {
    if p.is_empty() {
        return ".".to_owned();
    }
    let src = p.as_bytes();
    let rooted = src[0] == b'/';
    let n = src.len();
    let mut out: Vec<u8> = Vec::with_capacity(n);
    let mut r = 0;
    // `dotdot` is where `..` may no longer backtrack past.
    let mut dotdot = 0;
    if rooted {
        out.push(b'/');
        r = 1;
        dotdot = 1;
    }
    while r < n {
        // An empty element or a `.` element.
        if src[r] == b'/' || (src[r] == b'.' && (r + 1 == n || src[r + 1] == b'/')) {
            r += 1;
        } else if src[r] == b'.' && src[r + 1] == b'.' && (r + 2 == n || src[r + 2] == b'/') {
            r += 2;
            if out.len() > dotdot {
                let mut w = out.len() - 1;
                while w > dotdot && out[w] != b'/' {
                    w -= 1;
                }
                out.truncate(w);
            } else if !rooted {
                if !out.is_empty() {
                    out.push(b'/');
                }
                out.extend_from_slice(b"..");
                dotdot = out.len();
            }
        } else {
            if (rooted && out.len() != 1) || (!rooted && !out.is_empty()) {
                out.push(b'/');
            }
            while r < n && src[r] != b'/' {
                out.push(src[r]);
                r += 1;
            }
        }
    }
    if out.is_empty() {
        return ".".to_owned();
    }
    // Only ASCII '/' and '.' bytes were added or removed at char boundaries
    // of a valid &str, so this never replaces anything.
    String::from_utf8_lossy(&out).into_owned()
}

/// Writes `m` length-prefixed (`[len u32 BE][JSON]`), ahead of the upload's tar.
pub async fn write_mac_manifest<W: AsyncWrite + Unpin + ?Sized>(
    w: &mut W,
    m: &MacManifest,
) -> Result<()> {
    let b = marshal(m)?;
    if b.len() > MAC_MAX_MANIFEST_BYTES {
        return Err(Error::MacManifestTooManyFiles(m.files.len()));
    }
    // Bounded by MAC_MAX_MANIFEST_BYTES (32 MiB) above, so it fits in u32.
    w.write_all(&(b.len() as u32).to_be_bytes()).await?;
    w.write_all(&b).await?;
    w.flush().await?;
    Ok(())
}

/// Reads a manifest written by [`write_mac_manifest`], leaving `r` at the
/// start of the tar.
pub async fn read_mac_manifest<R: AsyncRead + Unpin + ?Sized>(r: &mut R) -> Result<MacManifest> {
    let stage = |stage: &'static str| {
        move |e: Error| Error::MacManifest {
            stage,
            source: Box::new(e),
        }
    };
    let mut hdr = [0u8; 4];
    read_full(r, &mut hdr)
        .await
        .map_err(stage("read manifest length"))?;
    let n = u32::from_be_bytes(hdr);
    if n as usize > MAC_MAX_MANIFEST_BYTES {
        return Err(Error::MacManifestTooLarge(n));
    }
    let mut b = vec![0u8; n as usize];
    read_full(r, &mut b).await.map_err(stage("read manifest"))?;
    serde_json::from_slice(&b).map_err(|e| stage("decode manifest")(Error::from(e)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_mac_path_matches_go() {
        // Expectations captured from Go's CleanMacPath(p, true).
        let cases: &[(&str, Option<&str>)] = &[
            ("a/../b", Some("b")),
            ("./x//y/", Some("x/y")),
            ("..", None),
            ("../a", None),
            ("a/..", Some("")),
            (".", Some("")),
            ("", Some("")),
            ("a/b/../../..", None),
            ("x/./y/../z", Some("x/z")),
        ];
        for (input, want) in cases {
            let got = clean_mac_path(input, true).ok();
            assert_eq!(got.as_deref(), *want, "clean_mac_path({input:?})");
        }
        assert!(matches!(
            clean_mac_path(".", false),
            Err(Error::MacPathIsRoot)
        ));
        assert!(matches!(
            clean_mac_path("/etc", true),
            Err(Error::MacAbsolutePath(_))
        ));
        assert!(matches!(
            clean_mac_path("a\\b", true),
            Err(Error::MacInvalidPath(_))
        ));
        assert!(matches!(
            clean_mac_path("a\0b", true),
            Err(Error::MacInvalidPath(_))
        ));
    }

    #[test]
    fn clean_slash_path_rooted() {
        assert_eq!(clean_slash_path("/../a//b/./c/.."), "/a/b");
        assert_eq!(clean_slash_path("/"), "/");
        assert_eq!(clean_slash_path("../../x"), "../../x");
    }

    #[tokio::test]
    async fn manifest_round_trip_and_limits() {
        let m = MacManifest {
            root: "app".into(),
            files: vec![MacFile {
                path: "a/b.swift".into(),
                size: 10,
                mode: 0o644,
                mtime_ns: 99,
            }],
        };
        let mut buf = Vec::new();
        write_mac_manifest(&mut buf, &m).await.unwrap();
        buf.extend_from_slice(b"TAR");
        let mut r = buf.as_slice();
        assert_eq!(read_mac_manifest(&mut r).await.unwrap(), m);
        assert_eq!(r, b"TAR", "reader is left at the start of the tar");

        let too_big = ((MAC_MAX_MANIFEST_BYTES as u32) + 1).to_be_bytes();
        assert!(matches!(
            read_mac_manifest(&mut &too_big[..]).await,
            Err(Error::MacManifestTooLarge(_))
        ));
        let err = read_mac_manifest(&mut &[0u8, 0][..]).await.unwrap_err();
        assert_eq!(err.to_string(), "mac: read manifest length: unexpected EOF");
    }
}
