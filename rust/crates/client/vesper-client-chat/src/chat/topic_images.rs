//! Portable selection and adaptive layout planning for topic images pulled
//! from an assistant reply's web citations.
//!
//! Keeps filtering rules, mixed-ratio clamping, and layout breakpoints shared
//! and testable across desktop and mobile shells.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub const MIN_IMAGE_DIMENSION: u32 = 200;
pub const MAX_ASPECT_RATIO: f32 = 3.0;
pub const COMPACT_WIDTH_THRESHOLD: f32 = 520.0;
pub const SINGLE_BANNER_MIN_HEIGHT: f32 = 140.0;
pub const SINGLE_BANNER_MAX_HEIGHT: f32 = 240.0;
pub const SINGLE_PORTRAIT_THUMB_WIDTH: f32 = 96.0;
pub const SINGLE_PORTRAIT_THUMB_HEIGHT: f32 = 118.0;
pub const PAIR_HEIGHT: f32 = 200.0;
pub const BENTO_HEIGHT: f32 = 236.0;
pub const BENTO_LEAD_FRACTION: f32 = 0.58;
pub const COMPACT_STRIP_HEIGHT: f32 = 180.0;
pub const TILE_GAP: f32 = 6.0;
pub const MAX_TOPIC_IMAGES: usize = 12;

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

    pub fn is_portrait(&self) -> bool {
        self.aspect_ratio().is_some_and(|r| r < 1.0)
    }

    pub fn pixel_area(&self) -> u64 {
        match (self.width, self.height) {
            (Some(w), Some(h)) => u64::from(w) * u64::from(h),
            _ => 0,
        }
    }

    pub fn domain(&self) -> String {
        display_domain(&self.source_url, &self.site)
    }
}

/// Adaptive presentation plan for a reply's qualifying topic images.
#[derive(Debug, Clone, PartialEq)]
pub enum TopicImageLayout {
    Empty,
    /// Single portrait image framed side-by-side so it never grows into a tall slab.
    SinglePortraitFeature {
        image: TopicImageCandidate,
    },
    /// Single landscape/square image capped at [`SINGLE_BANNER_MAX_HEIGHT`].
    SingleBanner {
        image: TopicImageCandidate,
        height: f32,
    },
    /// Two images sharing a fixed height with aspect-ratio-weighted widths clamped to 40–60%.
    Pair {
        left: TopicImageCandidate,
        right: TopicImageCandidate,
        left_fraction: f32,
        height: f32,
        gap: f32,
    },
    /// Three-tile hero bento (lead left + two stacked right), with optional `+N` overflow badge.
    Bento {
        lead: TopicImageCandidate,
        top_right: TopicImageCandidate,
        bottom_right: TopicImageCandidate,
        overflow: usize,
        lead_fraction: f32,
        height: f32,
        gap: f32,
    },
    /// Narrow-width horizontal scrolling strip with peeking next tile.
    CompactStrip {
        images: Vec<TopicImageCandidate>,
        height: f32,
        gap: f32,
    },
}

/// Reads pixel dimensions from a PNG's `IHDR` header without decoding pixels.
pub fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    const SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if bytes.len() < 24 || &bytes[..8] != SIG || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    (width > 0 && height > 0).then_some((width, height))
}

/// Suppresses automatic topic images when a reply already renders an explicit
/// visual fence (`gallery`, `briefing`, `hero`, or `recommend`). Fences nested
/// inside outer code blocks are ignored.
pub fn should_show_topic_images(markdown: &str) -> bool {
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
        if matches!(
            info.to_ascii_lowercase().as_str(),
            "gallery" | "briefing" | "hero" | "recommend"
        ) {
            return false;
        }
        active_fence = Some((marker, open_len));
    }
    true
}

/// Extracts a clean lowercase hostname from an `http(s)` URL.
fn host_of(url: &str) -> Option<String> {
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
/// whose OG images should not be auto-promoted into a topic strip.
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

/// Filters, deduplicates, caps, and orders preview images for display.
///
/// When 3 or more images qualify, the lead slot prefers a portrait photo (for
/// people/entity subjects) and breaks ties by highest pixel area so the bento's
/// tall left cell stays sharp and well-framed.
pub fn select_topic_images(candidates: &[TopicImageCandidate]) -> Vec<TopicImageCandidate> {
    let mut seen_paths = HashSet::new();
    let mut out = Vec::new();
    for item in candidates {
        if item.image_path.trim().is_empty() {
            continue;
        }
        if is_noisy_source(&item.source_url, &item.site) {
            continue;
        }
        if let (Some(w), Some(h)) = (item.width, item.height) {
            if w < MIN_IMAGE_DIMENSION || h < MIN_IMAGE_DIMENSION {
                continue;
            }
            let ratio = w as f32 / h as f32;
            if ratio > MAX_ASPECT_RATIO || ratio < 1.0 / MAX_ASPECT_RATIO {
                continue;
            }
        }
        if !seen_paths.insert(item.image_path.trim().to_owned()) {
            continue;
        }
        out.push(item.clone());
        if out.len() >= MAX_TOPIC_IMAGES {
            break;
        }
    }

    if out.len() >= 3
        && let Some((lead_ix, _)) = out.iter().enumerate().max_by_key(|(ix, item)| {
            (
                u8::from(item.is_portrait()),
                item.pixel_area(),
                std::cmp::Reverse(*ix),
            )
        })
        && lead_ix != 0
    {
        let lead = out.remove(lead_ix);
        out.insert(0, lead);
    }

    out
}

/// Computes the adaptive layout for a pre-filtered slice of topic images at
/// `container_width` logical points.
pub fn plan_topic_image_layout(
    images: &[TopicImageCandidate],
    container_width: f32,
) -> TopicImageLayout {
    if images.is_empty() {
        return TopicImageLayout::Empty;
    }
    if images.len() == 1 {
        let image = images[0].clone();
        if image.is_portrait() {
            return TopicImageLayout::SinglePortraitFeature { image };
        }
        let height = match image.aspect_ratio() {
            Some(ratio) if container_width > 0.0 => {
                (container_width / ratio).clamp(SINGLE_BANNER_MIN_HEIGHT, SINGLE_BANNER_MAX_HEIGHT)
            }
            _ => PAIR_HEIGHT,
        };
        return TopicImageLayout::SingleBanner { image, height };
    }
    if container_width < COMPACT_WIDTH_THRESHOLD {
        return TopicImageLayout::CompactStrip {
            images: images.to_vec(),
            height: COMPACT_STRIP_HEIGHT,
            gap: TILE_GAP,
        };
    }
    if images.len() == 2 {
        let r0 = images[0].aspect_ratio().unwrap_or(1.33);
        let r1 = images[1].aspect_ratio().unwrap_or(1.33);
        let sum = r0 + r1;
        let left_fraction = if sum > 0.0 {
            (r0 / sum).clamp(0.40, 0.60)
        } else {
            0.50
        };
        return TopicImageLayout::Pair {
            left: images[0].clone(),
            right: images[1].clone(),
            left_fraction,
            height: PAIR_HEIGHT,
            gap: TILE_GAP,
        };
    }
    TopicImageLayout::Bento {
        lead: images[0].clone(),
        top_right: images[1].clone(),
        bottom_right: images[2].clone(),
        overflow: images.len().saturating_sub(3),
        lead_fraction: BENTO_LEAD_FRACTION,
        height: BENTO_HEIGHT,
        gap: TILE_GAP,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn img(url: &str, path: &str, w: Option<u32>, h: Option<u32>) -> TopicImageCandidate {
        TopicImageCandidate {
            source_url: url.into(),
            image_path: path.into(),
            title: "Sample".into(),
            site: String::new(),
            width: w,
            height: h,
        }
    }

    #[test]
    fn png_dimensions_parses_valid_ihdr_and_rejects_bad_bytes() {
        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&640u32.to_be_bytes());
        png.extend_from_slice(&960u32.to_be_bytes());
        assert_eq!(png_dimensions(&png), Some((640, 960)));

        assert_eq!(png_dimensions(&png[..12]), None);
        assert_eq!(png_dimensions(b"not a png at all 12345678"), None);

        let mut zero = png.clone();
        zero[16..20].copy_from_slice(&0u32.to_be_bytes());
        assert_eq!(png_dimensions(&zero), None);
    }

    #[test]
    fn should_show_suppresses_explicit_visual_fences_but_ignores_nested_fences() {
        assert!(should_show_topic_images(
            "Dua Lipa is a singer.\n\nSources:\n1. [Wiki](https://en.wikipedia.org/wiki/Dua_Lipa)"
        ));
        assert!(!should_show_topic_images(
            "Overview\n\n```gallery\n{\"items\":[]}\n```"
        ));
        assert!(!should_show_topic_images(
            "Overview\n\n~~~RECOMMEND\nhttps://example.com\nNice\n~~~"
        ));
        assert!(!should_show_topic_images(
            "Overview\n\n```briefing\n{\"items\":[]}\n```"
        ));
        assert!(should_show_topic_images(
            "Example syntax:\n\n````markdown\n```gallery\n{\"items\":[]}\n```\n````\n"
        ));
    }

    #[test]
    fn select_filters_tiny_extreme_noisy_and_duplicate_images() {
        let candidates = vec![
            img(
                "https://github.com/org/repo",
                "/api/v1/link-previews/gh/image",
                Some(1200),
                Some(630),
            ),
            img(
                "https://docs.rs/tokio",
                "/api/v1/link-previews/docs/image",
                Some(800),
                Some(400),
            ),
            img(
                "https://example.com/favicon",
                "/api/v1/link-previews/tiny/image",
                Some(64),
                Some(64),
            ),
            img(
                "https://example.com/banner",
                "/api/v1/link-previews/wide/image",
                Some(1200),
                Some(300),
            ),
            img(
                "https://rollingstone.com/dua-stage",
                "/api/v1/link-previews/stage/image",
                Some(1200),
                Some(675),
            ),
            img(
                "https://en.wikipedia.org/wiki/Dua_Lipa",
                "/api/v1/link-previews/wiki/image",
                Some(600),
                Some(800),
            ),
            img(
                "https://spotify.com/artist/dua",
                "/api/v1/link-previews/stage/image", // duplicate path
                Some(1200),
                Some(675),
            ),
            img(
                "https://spotify.com/artist/dua-album",
                "/api/v1/link-previews/album/image",
                Some(800),
                Some(800),
            ),
        ];

        let selected = select_topic_images(&candidates);
        assert_eq!(selected.len(), 3);
        // Portrait image should be promoted to the bento lead slot.
        assert_eq!(selected[0].image_path, "/api/v1/link-previews/wiki/image");
        assert_eq!(selected[1].image_path, "/api/v1/link-previews/stage/image");
        assert_eq!(selected[2].image_path, "/api/v1/link-previews/album/image");
    }

    #[test]
    fn layout_adapts_across_counts_ratios_and_compact_width() {
        assert_eq!(plan_topic_image_layout(&[], 680.0), TopicImageLayout::Empty);

        let portrait = img(
            "https://en.wikipedia.org/wiki/Dua_Lipa",
            "/api/v1/link-previews/1/image",
            Some(600),
            Some(900),
        );
        assert!(matches!(
            plan_topic_image_layout(std::slice::from_ref(&portrait), 680.0),
            TopicImageLayout::SinglePortraitFeature { .. }
        ));

        let wide = img(
            "https://example.com/a",
            "/api/v1/link-previews/2/image",
            Some(1600),
            Some(900),
        );
        match plan_topic_image_layout(std::slice::from_ref(&wide), 680.0) {
            TopicImageLayout::SingleBanner { height, .. } => {
                assert!((140.0..=SINGLE_BANNER_MAX_HEIGHT).contains(&height));
            }
            other => panic!("expected SingleBanner, got {other:?}"),
        }

        // Pair clamps aspect-weighted split to [0.40, 0.60].
        match plan_topic_image_layout(&[portrait.clone(), wide.clone()], 680.0) {
            TopicImageLayout::Pair { left_fraction, .. } => {
                assert!((0.40..=0.60).contains(&left_fraction));
                assert_eq!(left_fraction, 0.40);
            }
            other => panic!("expected Pair, got {other:?}"),
        }

        // Compact width collapses multi-image replies into a horizontal strip.
        assert!(matches!(
            plan_topic_image_layout(&[portrait.clone(), wide.clone()], 480.0),
            TopicImageLayout::CompactStrip { .. }
        ));

        // 4+ images use the 3-tile bento plus exact overflow count.
        let extra = img(
            "https://example.com/b",
            "/api/v1/link-previews/3/image",
            Some(800),
            Some(600),
        );
        let fourth = img(
            "https://example.com/c",
            "/api/v1/link-previews/4/image",
            Some(800),
            Some(600),
        );
        match plan_topic_image_layout(&[portrait, wide, extra, fourth], 680.0) {
            TopicImageLayout::Bento {
                overflow,
                lead_fraction,
                height,
                ..
            } => {
                assert_eq!(overflow, 1);
                assert_eq!(lead_fraction, BENTO_LEAD_FRACTION);
                assert_eq!(height, BENTO_HEIGHT);
            }
            other => panic!("expected Bento, got {other:?}"),
        }
    }

    #[test]
    fn display_domain_strips_www_and_falls_back_to_site() {
        assert_eq!(
            display_domain("https://www.rollingstone.com/music/dua", ""),
            "rollingstone.com"
        );
        assert_eq!(
            display_domain("https://en.wikipedia.org/wiki/Dua_Lipa", "Wikipedia"),
            "en.wikipedia.org"
        );
        assert_eq!(display_domain("not-a-url", "Spotify"), "Spotify");
    }
}
