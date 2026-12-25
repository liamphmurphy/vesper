//! Image checks shared by the server and clients. Vesper never chooses or
//! searches for photos: the model authors every picture a reply shows. These
//! only decide whether an image the reply names is safe to show (not a tiny,
//! extreme or logo-like picture) and which fence a reply wrote.

use serde::{Deserialize, Serialize};

pub const MIN_IMAGE_DIMENSION: u32 = 320;
/// The short side a poster, cover or artwork may have. English Wikipedia
/// keeps non-free posters and covers near 100,000 pixels (Easy A 220×325,
/// Poor Things 255×378, La La Land 260×385) and has no larger rendition to
/// fetch, so the photo floor rejected every film a reply pictured from it.
/// Cover kinds are drawn as thumbnails (a Shelf, a List row, a Mention).
pub const MIN_COVER_DIMENSION: u32 = 200;
pub const MAX_ASPECT_RATIO: f32 = 3.0;

/// Developer, package-registry, and local utility hosts whose OpenGraph cards
/// are typically generic text/logo banners rather than topic imagery.
const NOISY_DOMAINS: &[&str] = &[
    "github.com",
    "gitlab.com",
    "bitbucket.org",
    "stackoverflow.com",
    "stackexchange.com",
    "serverfault.com",
    "superuser.com",
    "docs.rs",
    "crates.io",
    "npmjs.com",
    "pypi.org",
    "pkg.go.dev",
    "localhost",
    "127.0.0.1",
];

/// A cached preview image candidate associated with a cited web source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TopicImageCandidate {
    /// Original cited page URL.
    pub source_url: String,
    /// Authenticated Vesper preview image path (`/api/v1/link-previews/{id}/image`).
    pub image_path: String,
    /// Optional page title for caption/lightbox display.
    pub title: String,
    /// Optional page site label returned by link previews.
    pub site: String,
    /// Natural image width in pixels, when decoded.
    pub width: Option<u32>,
    /// Natural image height in pixels, when decoded.
    pub height: Option<u32>,
}

impl TopicImageCandidate {
    /// Width / height ratio when both dimensions are valid and non-zero.
    pub fn aspect_ratio(&self) -> Option<f32> {
        let (w, h) = (self.width?, self.height?);
        if w == 0 || h == 0 {
            return None;
        }
        Some(w as f32 / h as f32)
    }

    pub fn domain(&self) -> String {
        display_domain(&self.source_url, &self.site)
    }
}

/// Extracts a clean lowercase hostname from an `http(s)` URL.
pub fn host_of(url: &str) -> Option<String> {
    let rest = url
        .trim()
        .strip_prefix("https://")
        .or_else(|| url.trim().strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(stripped) = host_port.strip_prefix('[') {
        stripped.split(']').next().unwrap_or_default()
    } else {
        host_port.split(':').next().unwrap_or_default()
    };
    let lower = host.trim().to_ascii_lowercase();
    (!lower.is_empty()).then_some(lower)
}

/// Returns a short display domain (`en.wikipedia.org`, `rollingstone.com`).
pub fn display_domain(url: &str, site: &str) -> String {
    if let Some(host) = host_of(url) {
        return host.strip_prefix("www.").unwrap_or(&host).to_owned();
    }
    let trimmed = site.trim();
    if !trimmed.is_empty() {
        return trimmed.to_owned();
    }
    String::new()
}

/// Reports whether a cited URL belongs to a noisy developer/utility domain
/// whose OG images are generic text or logo banners, not the topic.
pub fn is_noisy_source(url: &str, site: &str) -> bool {
    let host = host_of(url).unwrap_or_else(|| site.trim().to_ascii_lowercase());
    if host.is_empty() {
        return false;
    }
    let normalized = host.strip_prefix("www.").unwrap_or(&host);
    NOISY_DOMAINS
        .iter()
        .any(|d| normalized == *d || normalized.ends_with(&format!(".{d}")))
}

/// Check the same artwork markers before fetching a page image and when
/// validating a cached preview. A marker must be a whole word.
pub fn has_artwork_marker(text: &str) -> bool {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .any(|word| {
            matches!(
                word.to_lowercase().as_str(),
                "logo" | "favicon" | "placeholder" | "watermark"
            )
        })
}

/// Whether a picture of `kind` (a composed Image's, or its template's) is
/// fit to show at all: decoded dimensions with a short side of at least
/// [`MIN_IMAGE_DIMENSION`] ([`MIN_COVER_DIMENSION`] for a
/// [cover kind](is_cover_kind)), an aspect ratio within
/// [`MAX_ASPECT_RATIO`] either way, a parseable `http(s)` page that isn't a
/// [noisy source](is_noisy_source), and no logo, favicon, placeholder or
/// watermark word in its title, page path or `evidence` (such as the image's
/// own URL). It says nothing about what the picture shows.
pub fn usable_image(item: &TopicImageCandidate, evidence: &str, kind: &str) -> bool {
    let Some((w, h)) = item.width.zip(item.height) else {
        return false;
    };
    let min = if is_cover_kind(kind) {
        MIN_COVER_DIMENSION
    } else {
        MIN_IMAGE_DIMENSION
    };
    if w.min(h) < min
        || !item
            .aspect_ratio()
            .is_some_and(|r| (1. / MAX_ASPECT_RATIO..=MAX_ASPECT_RATIO).contains(&r))
        || is_noisy_source(&item.source_url, &item.site)
    {
        return false;
    }
    let Some((_, rest)) = item
        .source_url
        .split(['?', '#'])
        .next()
        .and_then(|url| url.split_once("://"))
    else {
        return false;
    };
    let path = rest.split_once('/').map_or("", |(_, path)| path);
    !has_artwork_marker(&item.title) && !has_artwork_marker(path) && !has_artwork_marker(evidence)
}

/// Kinds pictured by a poster, cover or artwork rather than a photo.
pub fn is_cover_kind(kind: &str) -> bool {
    matches!(
        kind,
        "film" | "show" | "book" | "album" | "song" | "podcast" | "artwork"
    )
}

/// The first fenced block in `markdown` that is itself a visual (`ui`,
/// `gallery`, `briefing`, `hero` or `recommend`), ignoring fences quoted
/// inside other code blocks.
pub fn visual_fence(markdown: &str) -> Option<&'static str> {
    let mut active_fence: Option<(u8, usize)> = None;
    for raw_line in markdown.split('\n') {
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim_start();
        let leading_spaces = line.len().saturating_sub(trimmed.len());
        if leading_spaces > 3 {
            continue;
        }
        if let Some((marker, min_len)) = active_fence {
            let close_len = trimmed.bytes().take_while(|&b| b == marker).count();
            if close_len >= min_len && trimmed[close_len..].trim().is_empty() {
                active_fence = None;
            }
            continue;
        }
        let first = trimmed.as_bytes().first().copied();
        if !matches!(first, Some(b'`' | b'~')) {
            continue;
        }
        let marker = first.unwrap_or(b'`');
        let open_len = trimmed.bytes().take_while(|&b| b == marker).count();
        if open_len < 3 {
            continue;
        }
        let info = trimmed[open_len..]
            .split_whitespace()
            .next()
            .unwrap_or_default();
        match info.to_ascii_lowercase().as_str() {
            "ui" => return Some("ui"),
            "gallery" => return Some("gallery"),
            "briefing" => return Some("briefing"),
            "hero" => return Some("hero"),
            "recommend" => return Some("recommend"),
            _ => {}
        }
        active_fence = Some((marker, open_len));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(title: &str) -> TopicImageCandidate {
        TopicImageCandidate {
            source_url: "https://publisher.example/feature".into(),
            image_path: "cached".into(),
            title: title.into(),
            site: "News".into(),
            width: Some(640),
            height: Some(900),
        }
    }

    #[test]
    fn usable_images_are_large_enough_not_extreme_and_not_logos() {
        assert!(usable_image(&sample("A silver gown"), "", ""));
        for (w, h) in [
            (Some(319), Some(900)),
            (Some(2000), Some(600)),
            (None, Some(900)),
        ] {
            let item = TopicImageCandidate {
                width: w,
                height: h,
                ..sample("A silver gown")
            };
            assert!(!usable_image(&item, "", ""), "{w:?}x{h:?}");
        }
        assert!(!usable_image(&sample("Brand logo"), "", ""));
        assert!(!usable_image(
            &sample("A gown"),
            "/images/News-LOGO.png",
            ""
        ));
        assert!(usable_image(&sample("A gown"), "/images/logotype.jpg", ""));
        assert!(!usable_image(
            &sample("A gown"),
            "https://cdn.example/assets/placeholder.png",
            ""
        ));
        let at = |url: &str| TopicImageCandidate {
            source_url: url.into(),
            ..sample("A gown")
        };
        assert!(!usable_image(
            &at("https://publisher.example/watermark/1"),
            "",
            ""
        ));
        assert!(!usable_image(&at("https://github.com/x/y"), "", ""));
        assert!(!usable_image(&at("not a url"), "", ""), "a page must parse");
        // A word that merely contains a rejected one is not that word.
        assert!(usable_image(&sample("Logotype history"), "", ""));
    }

    #[test]
    fn posters_and_covers_may_be_smaller_than_photos() {
        let poster = TopicImageCandidate {
            width: Some(220),
            height: Some(325),
            ..sample("Easy A")
        };
        assert!(!usable_image(&poster, "", ""));
        assert!(!usable_image(&poster, "", "person"));
        for kind in ["film", "show", "book", "album", "artwork"] {
            assert!(usable_image(&poster, "", kind), "{kind}");
        }
        let thumb = TopicImageCandidate {
            width: Some(150),
            height: Some(220),
            ..sample("Easy A")
        };
        assert!(!usable_image(&thumb, "", "film"), "still too small");
        assert!(!usable_image(&sample("Studio logo"), "", "film"));
    }

    #[test]
    fn visual_fences_are_found_outside_quoted_code() {
        assert_eq!(visual_fence("Plain text\n\n```json\n{}\n```"), None);
        assert_eq!(
            visual_fence("Intro\n\n```gallery\n{\"items\":[]}\n```"),
            Some("gallery")
        );
        assert_eq!(visual_fence("~~~ hero\n{}\n~~~"), Some("hero"));
        assert_eq!(
            visual_fence("````md\n```gallery\n{}\n```\n````"),
            None,
            "a fence quoted inside another is an example, not a visual"
        );
    }

    #[test]
    fn noisy_hosts_and_display_domains() {
        assert!(is_noisy_source("https://www.github.com/x/y", ""));
        assert!(is_noisy_source("https://gist.github.com/x", ""));
        assert!(!is_noisy_source("https://www.vogue.com/article", ""));
        assert!(is_noisy_source("", "GitHub.com"));
        assert_eq!(display_domain("https://www.vogue.com/a", ""), "vogue.com");
        assert_eq!(display_domain("not a url", " Vogue "), "Vogue");
        assert_eq!(host_of("https://user@[::1]:8080/p"), Some("::1".into()));
    }
}
