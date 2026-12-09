//! YouTube video ID extraction, ported from `server/internal/transcript/youtube.go`
//! (`VideoID`) and `server/internal/transcript/cache.go` (`VideoIDs`).
//!
//! Lives in `vesper-core` so `vesper-comms::transcript`,
//! `vesper-knowledge::linkpreview`, and `vesper-knowledge::retention` share it
//! without a cross-crate cycle.

use std::sync::LazyLock;

use regex::Regex;
use url::Url;

use crate::error::AppError;

#[allow(clippy::expect_used)]
static VIDEO_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_-]{11}$").expect("static video id regex"));

#[allow(clippy::expect_used)]
static LINK_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"https?://[^\s<>()]+|(?:www\.)?(?:youtube\.com|youtu\.be)/[^\s<>()]+")
        .expect("static youtube link regex")
});

const YT_HOSTS: &[&str] = &[
    "youtube.com",
    "www.youtube.com",
    "m.youtube.com",
    "music.youtube.com",
    "youtube-nocookie.com",
    "www.youtube-nocookie.com",
];

/// Extracts the 11-character id from a YouTube link (`watch`, `shorts`,
/// `embed`, `live`, `v`, `youtu.be`) or a bare id.
pub fn video_id(raw: &str) -> Result<String, AppError> {
    let raw = raw.trim();
    if VIDEO_ID_RE.is_match(raw) {
        return Ok(raw.to_string());
    }
    let parsed = match Url::parse(raw) {
        Ok(u) => u,
        Err(_) => Url::parse(&format!("https://{raw}")).map_err(|_| {
            AppError::invalid(
                "url",
                "give a YouTube link, e.g. https://www.youtube.com/watch?v=…",
            )
        })?,
    };
    if parsed.scheme() != "https" && parsed.scheme() != "http" {
        return Err(AppError::invalid(
            "url",
            "give a YouTube link, e.g. https://www.youtube.com/watch?v=…",
        ));
    }
    let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
    let mut id = String::new();
    if host == "youtu.be" || host == "www.youtu.be" {
        let trimmed = parsed.path().trim_start_matches('/');
        id = trimmed.split('/').next().unwrap_or("").to_string();
    } else if YT_HOSTS.contains(&host.as_str()) {
        let parts: Vec<&str> = parsed.path().trim_matches('/').split('/').collect();
        match parts.as_slice() {
            ["watch", ..] => {
                if let Some((_, v)) = parsed.query_pairs().find(|(k, _)| k == "v") {
                    id = v.into_owned();
                }
            }
            ["shorts" | "embed" | "live" | "v", second, ..] => {
                id = (*second).to_string();
            }
            _ => {}
        }
    }
    if !VIDEO_ID_RE.is_match(&id) {
        return Err(AppError::invalid("url", "that isn't a YouTube video link"));
    }
    Ok(id)
}

/// Extracts up to `limit` unique YouTube video IDs from free-form text.
pub fn video_ids(text: &str, limit: usize) -> Vec<String> {
    let mut ids = Vec::new();
    if limit == 0 {
        return ids;
    }
    for m in LINK_RE.find_iter(text) {
        let raw = m
            .as_str()
            .trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '}', '*', '`']);
        if let Ok(id) = video_id(raw)
            && !ids.contains(&id)
        {
            ids.push(id);
            if ids.len() == limit {
                break;
            }
        }
    }
    ids
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_all_youtube_url_shapes() {
        let id = "dQw4w9WgXcQ";
        for raw in [
            id,
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=42",
            "http://m.youtube.com/watch?v=dQw4w9WgXcQ",
            "https://youtu.be/dQw4w9WgXcQ?si=abc",
            "https://www.youtube.com/shorts/dQw4w9WgXcQ",
            "https://www.youtube.com/embed/dQw4w9WgXcQ",
            "https://www.youtube.com/live/dQw4w9WgXcQ",
            "youtube.com/watch?v=dQw4w9WgXcQ",
        ] {
            assert_eq!(video_id(raw).unwrap(), id, "failed for {raw}");
        }
        assert!(video_id("https://example.com/watch?v=dQw4w9WgXcQ").is_err());
        assert!(video_id("not-a-link").is_err());
    }

    #[test]
    fn extracts_unique_video_ids_up_to_limit() {
        let text = "watch https://youtu.be/dQw4w9WgXcQ. and https://youtube.com/watch?v=dQw4w9WgXcQ and https://www.youtube.com/shorts/abcdefghijk!";
        assert_eq!(
            video_ids(text, 2),
            vec!["dQw4w9WgXcQ".to_string(), "abcdefghijk".to_string()]
        );
        assert_eq!(video_ids(text, 1), vec!["dQw4w9WgXcQ".to_string()]);
    }
}
