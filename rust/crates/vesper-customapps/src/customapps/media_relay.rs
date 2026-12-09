//! Local LAN byte-range media relay helpers (AirPlay / remote playback),
//! ported from `server/internal/customapps/media_relay.go`.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::AtomicI64;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const MAX_MEDIA_RELAYS_PER_APP: usize = 4;
pub const MAX_MEDIA_RELAYS_TOTAL: usize = 16;

pub type MediaRangeFuture = Pin<Box<dyn Future<Output = Result<Vec<u8>, String>> + Send>>;

/// Opens a whole media file (`partial = false`) or inclusive byte range
/// `[start, end]` (`partial = true`).
pub type MediaRangeOpener = Arc<dyn Fn(i64, i64, bool) -> MediaRangeFuture + Send + Sync>;

/// Public metadata for an active LAN relay of a downloaded custom-app media file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayedMedia {
    pub id: Uuid,
    pub media_id: Uuid,
    pub lan_url: String,
    pub loopback_url: String,
    pub content_type: String,
    pub created_at: DateTime<Utc>,
}

pub(crate) struct RelayMediaEntry {
    pub id: Uuid,
    pub token: String,
    pub app_id: Uuid,
    pub media_id: Uuid,
    pub open: MediaRangeOpener,
    pub content_type: String,
    pub size: i64,
    pub ext: String,
    pub created_at: DateTime<Utc>,
    pub last_access_ns: AtomicI64,
}

/// Parses an HTTP `Range: bytes=...` header into `(start, end, partial, ok)`.
pub fn parse_relay_byte_range(header: &str, size: i64) -> (i64, i64, bool, bool) {
    let Some(spec) = header.trim().strip_prefix("bytes=") else {
        return (0, size - 1, false, true);
    };
    if spec.contains(',') {
        return (0, size - 1, false, true);
    }
    if size <= 0 {
        return (0, 0, false, false);
    }
    let Some((first, last)) = spec.trim().split_once('-') else {
        return (0, size - 1, false, true);
    };
    if first.is_empty() {
        let Ok(mut n) = last.parse::<i64>() else {
            return (0, 0, false, false);
        };
        if n <= 0 {
            return (0, 0, false, false);
        }
        if n > size {
            n = size;
        }
        return (size - n, size - 1, true, true);
    }
    let Ok(a) = first.parse::<i64>() else {
        return (0, 0, false, false);
    };
    if a < 0 || a >= size {
        return (0, 0, false, false);
    }
    let mut b = size - 1;
    if !last.is_empty() {
        let Ok(parsed_b) = last.parse::<i64>() else {
            return (0, 0, false, false);
        };
        if parsed_b < a {
            return (0, 0, false, false);
        }
        b = parsed_b.min(size - 1);
    }
    (a, b, true, true)
}

pub fn media_extension_for_content_type(content_type: &str) -> &'static str {
    let mt = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match mt.as_str() {
        "video/mp4" => ".mp4",
        "video/quicktime" => ".mov",
        "video/x-m4v" => ".m4v",
        "video/webm" => ".webm",
        "video/ogg" => ".ogv",
        "video/mp2t" => ".ts",
        "video/x-matroska" => ".mkv",
        _ => ".mp4",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_range_parsing() {
        assert_eq!(parse_relay_byte_range("", 100), (0, 99, false, true));
        assert_eq!(parse_relay_byte_range("bytes=0-9", 100), (0, 9, true, true));
        assert_eq!(
            parse_relay_byte_range("bytes=50-", 100),
            (50, 99, true, true)
        );
        assert_eq!(
            parse_relay_byte_range("bytes=-10", 100),
            (90, 99, true, true)
        );
        assert_eq!(
            parse_relay_byte_range("bytes=200-300", 100),
            (0, 0, false, false)
        );
        assert_eq!(
            parse_relay_byte_range("bytes=20-10", 100),
            (0, 0, false, false)
        );
    }
}
