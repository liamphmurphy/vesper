//! `briefing` (alias `hero`): editorial hero cards for news roundups, digests, highlights,
//! and single-item spotlights with artwork/OG image, headline, summary, metadata, and link.

use super::json::{self, Object};
use crate::rich_blocks::RbError;

const MAX_ITEMS: usize = 20;
const MAX_HIGHLIGHTS_PER_ITEM: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum RbBriefingLayout {
    Hero,
    Grid,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct RbBriefingItem {
    pub headline: String,
    pub summary: Option<String>,
    pub tag: Option<String>,
    pub source: Option<String>,
    pub url: Option<String>,
    /// Either a Library/attachment ID (UUID or `/api/v1/...`) or an `http(s)` image URL.
    pub image: Option<String>,
    /// Named accent tone (`blue`, `purple`, `teal`, `green`, `amber`, `orange`, `red`, `pink`,
    /// `indigo`, `slate`) or `#RRGGBB` hex string for fallback banner styling.
    pub accent: Option<String>,
    /// Sanitized SF Symbol name for fallback banner styling (e.g. `globe`, `cpu`, `sparkles`).
    pub icon: Option<String>,
    pub meta: Option<String>,
    pub highlights: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct RbBriefing {
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub layout: RbBriefingLayout,
    pub items: Vec<RbBriefingItem>,
}

#[uniffi::export]
pub fn parse_rb_briefing(source: String) -> Result<RbBriefing, RbError> {
    let obj = json::object(&source, "briefing")?;
    let layout = parse_layout(
        json::string(&obj, &["layout", "style", "mode"])
            .unwrap_or_default()
            .to_lowercase()
            .as_str(),
    );

    let raw_items = json::objects(&obj, &["items", "stories", "cards"]);
    if !raw_items.is_empty() {
        let items: Vec<RbBriefingItem> = raw_items
            .into_iter()
            .filter_map(parse_item)
            .take(MAX_ITEMS)
            .collect();
        if items.is_empty() {
            return Err(RbError::invalid(
                "Each briefing item needs a headline or title.",
            ));
        }
        return Ok(RbBriefing {
            title: json::string(&obj, &["title"]),
            subtitle: json::string(&obj, &["subtitle", "dek", "date"]),
            layout,
            items,
        });
    }

    // Single-item hero shorthand: top-level object carries the story directly.
    if let Some(single) = parse_item(&obj) {
        let has_distinct_headline = json::string(&obj, &["headline", "name"]).is_some();
        let card_title = if has_distinct_headline {
            json::string(&obj, &["title"])
        } else {
            json::string(&obj, &["sectionTitle", "kicker"])
        };
        return Ok(RbBriefing {
            title: card_title,
            subtitle: json::string(&obj, &["subtitle"]),
            layout,
            items: vec![single],
        });
    }

    Err(RbError::invalid(
        "A briefing block needs an items list (or a top-level headline).",
    ))
}

fn parse_item(o: &Object) -> Option<RbBriefingItem> {
    let headline = json::string(o, &["headline", "title", "name"])?;
    let summary = json::string(o, &["summary", "description", "body", "excerpt", "dek"]);
    let tag = json::string(o, &["tag", "category", "kicker", "badge"]);
    let source = json::string(o, &["source", "publisher", "site", "byline"]);
    let url = json::string(o, &["url", "link", "href"]).and_then(|s| sanitize_http_url(&s));
    let image = json::string(o, &["image", "imageUrl", "imageId", "heroImage", "src"])
        .and_then(|s| sanitize_image_ref(&s));
    let accent = json::string(o, &["accent", "color", "tone"]).and_then(|s| sanitize_accent(&s));
    let icon = json::string(o, &["icon", "symbol"]).and_then(|s| sanitize_symbol(&s));
    let meta = json::text(o, &["meta", "date", "time", "published", "publishedAt"]);
    let highlights = parse_highlights(o);

    Some(RbBriefingItem {
        headline,
        summary,
        tag,
        source,
        url,
        image,
        accent,
        icon,
        meta,
        highlights,
    })
}

fn parse_layout(name: &str) -> RbBriefingLayout {
    match name {
        "grid" | "cards" | "compact" => RbBriefingLayout::Grid,
        _ => RbBriefingLayout::Hero,
    }
}

fn parse_highlights(o: &Object) -> Vec<String> {
    for key in ["highlights", "bullets", "points"] {
        let items = json::labels(o, key);
        if !items.is_empty() {
            return items.into_iter().take(MAX_HIGHLIGHTS_PER_ITEM).collect();
        }
    }
    Vec::new()
}

fn sanitize_http_url(raw: &str) -> Option<String> {
    let trimmed = json::trim(raw);
    let lower = trimmed.to_ascii_lowercase();
    if (lower.starts_with("https://") || lower.starts_with("http://"))
        && trimmed.len() > "https://".len()
        && !trimmed.chars().any(char::is_whitespace)
    {
        Some(trimmed.to_string())
    } else {
        None
    }
}

/// Accepts either an `http(s)` URL, a Vesper `/api/v1/...` path, a prefixed Library/attachment
/// reference (`library:<uuid>`, `attachment:<uuid>`), or a bare UUID. Drops unsafe schemes such
/// as `javascript:`, `file:`, or `data:`.
fn sanitize_image_ref(raw: &str) -> Option<String> {
    let trimmed = json::trim(raw);
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    if let Some(http) = sanitize_http_url(trimmed) {
        return Some(http);
    }
    if trimmed.starts_with("/api/v1/") {
        return Some(trimmed.to_string());
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some(id) = lower
        .strip_prefix("library:")
        .or_else(|| lower.strip_prefix("attachment:"))
        && looks_like_uuid(id)
    {
        return Some(trimmed.to_string());
    }
    if looks_like_uuid(&lower) {
        return Some(trimmed.to_string());
    }
    None
}

fn looks_like_uuid(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (i, &b) in bytes.iter().enumerate() {
        if matches!(i, 8 | 13 | 18 | 23) {
            if b != b'-' {
                return false;
            }
        } else if !b.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

fn sanitize_accent(raw: &str) -> Option<String> {
    let trimmed = json::trim(raw);
    let lower = trimmed.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "blue"
            | "purple"
            | "teal"
            | "green"
            | "amber"
            | "orange"
            | "red"
            | "pink"
            | "indigo"
            | "slate"
            | "gray"
            | "accent"
            | "positive"
            | "warning"
            | "negative"
    ) {
        return Some(lower);
    }
    if let Some(hex) = trimmed.strip_prefix('#')
        && hex.bytes().all(|b| b.is_ascii_hexdigit())
    {
        if hex.len() == 6 {
            return Some(format!("#{}", hex.to_ascii_uppercase()));
        }
        if hex.len() == 3 {
            let mut expanded = String::with_capacity(7);
            expanded.push('#');
            for ch in hex.chars() {
                let up = ch.to_ascii_uppercase();
                expanded.push(up);
                expanded.push(up);
            }
            return Some(expanded);
        }
    }
    None
}

fn sanitize_symbol(raw: &str) -> Option<String> {
    let trimmed = json::trim(raw);
    if trimmed.is_empty() || trimmed.len() > 64 {
        return None;
    }
    if trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        Some(trimmed.to_string())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAYBOOK_EXAMPLE: &str = r#"{"title":"Morning briefing","subtitle":"Top stories · Dec 9","items":[{"headline":"Orbital telescope spots atmosphere on nearby rocky exoplanet","summary":"Spectroscopy confirms water vapor and nitrogen bands around a temperate world 31 light-years away.","tag":"Science","source":"Nature","meta":"2h ago","url":"https://www.nature.com/articles/example","accent":"indigo","icon":"sparkles","highlights":["First high-confidence nitrogen signature on a rocky world","Follow-up transit window opens next month"]},{"headline":"Grid-scale sodium-ion storage crosses cost parity","summary":"New utility deployments hit $58/kWh installed, easing lithium supply bottlenecks for peak-shaving plants.","tag":"Energy","source":"Reuters","meta":"4h ago","url":"https://www.reuters.com/business/energy/example","accent":"teal","icon":"bolt.fill"}]}"#;

    fn parse(code: &str) -> Result<RbBriefing, String> {
        parse_rb_briefing(code.into()).map_err(|e| e.to_string())
    }

    #[test]
    fn parses_playbook_example() {
        let spec = parse(PLAYBOOK_EXAMPLE).unwrap();
        assert_eq!(spec.title.as_deref(), Some("Morning briefing"));
        assert_eq!(spec.subtitle.as_deref(), Some("Top stories · Dec 9"));
        assert_eq!(spec.layout, RbBriefingLayout::Hero);
        assert_eq!(spec.items.len(), 2);

        let first = &spec.items[0];
        assert_eq!(
            first.headline,
            "Orbital telescope spots atmosphere on nearby rocky exoplanet"
        );
        assert_eq!(first.tag.as_deref(), Some("Science"));
        assert_eq!(first.source.as_deref(), Some("Nature"));
        assert_eq!(first.meta.as_deref(), Some("2h ago"));
        assert_eq!(
            first.url.as_deref(),
            Some("https://www.nature.com/articles/example")
        );
        assert_eq!(first.accent.as_deref(), Some("indigo"));
        assert_eq!(first.icon.as_deref(), Some("sparkles"));
        assert_eq!(first.highlights.len(), 2);
    }

    #[test]
    fn parses_single_item_hero_shorthand() {
        let spec = parse(
            r##"{"headline":"Vesper 2.0 ships native Rust core","summary":"All server routes now run directly in Rust with zero Go runtime overhead.","tag":"Release","image":"3F2504E0-4F89-11D3-9A0C-0305E82C3301","accent":"#6b4eff","url":"https://example.com/release"}"##,
        )
        .unwrap();
        assert_eq!(spec.title, None);
        assert_eq!(spec.items.len(), 1);
        let item = &spec.items[0];
        assert_eq!(item.headline, "Vesper 2.0 ships native Rust core");
        assert_eq!(
            item.image.as_deref(),
            Some("3F2504E0-4F89-11D3-9A0C-0305E82C3301")
        );
        assert_eq!(item.accent.as_deref(), Some("#6B4EFF"));
        assert_eq!(item.url.as_deref(), Some("https://example.com/release"));

        let short_hex = parse(r##"{"headline":"Short hex","accent":"#3af"}"##).unwrap();
        assert_eq!(short_hex.items[0].accent.as_deref(), Some("#33AAFF"));
    }

    #[test]
    fn parses_grid_layout_and_sanitizes_unsafe_urls_and_symbols() {
        let spec = parse(
            r#"{"layout":"grid","items":[{"title":"Safe item","url":"javascript:alert(1)","image":"file:///etc/passwd","icon":"bad icon!","accent":"neon-rainbow"},{"headline":"Library item","image":"library:3f2504e0-4f89-11d3-9a0c-0305e82c3301","url":"https://example.org/a"},{"summary":"missing headline"}]}"#,
        )
        .unwrap();
        assert_eq!(spec.layout, RbBriefingLayout::Grid);
        assert_eq!(spec.items.len(), 2);
        assert_eq!(spec.items[0].headline, "Safe item");
        assert_eq!(spec.items[0].url, None);
        assert_eq!(spec.items[0].image, None);
        assert_eq!(spec.items[0].icon, None);
        assert_eq!(spec.items[0].accent, None);
        assert_eq!(
            spec.items[1].image.as_deref(),
            Some("library:3f2504e0-4f89-11d3-9a0c-0305e82c3301")
        );
    }

    #[test]
    fn caps_items_and_rejects_empty_or_invalid_blocks() {
        let many: Vec<String> = (1..=25)
            .map(|i| format!(r#"{{"headline":"Story {i}"}}"#))
            .collect();
        let spec = parse(&format!(r#"{{"items":[{}]}}"#, many.join(","))).unwrap();
        assert_eq!(spec.items.len(), MAX_ITEMS);

        assert_eq!(
            parse(r#"{"items":[{"summary":"No title"}]}"#).unwrap_err(),
            "Each briefing item needs a headline or title."
        );
        assert_eq!(
            parse(r#"{"subtitle":"Empty"}"#).unwrap_err(),
            "A briefing block needs an items list (or a top-level headline)."
        );
        assert_eq!(parse("").unwrap_err(), "This briefing block is empty.");
    }
}
