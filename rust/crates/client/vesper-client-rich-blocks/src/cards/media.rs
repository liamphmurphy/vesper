//! `gallery` and `product`: web & article image/product cards (`ChatGallerySpec`,
//! `ChatProductSpec` in `ChatMediaCardsLogic.swift`).

use serde_json::{Map, Value};

use super::fence::{clean_text, safe_http_url};

const MAX_GALLERY_ITEMS: usize = 12;
const MAX_PRODUCT_ITEMS: usize = 8;
const MAX_PRODUCT_SPECS: usize = 8;
const MAX_PRODUCT_SVG_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbGalleryItem {
    pub image: Option<String>,
    pub url: Option<String>,
    pub caption: Option<String>,
    pub source: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbGallerySpec {
    pub layout: Option<super::RbGalleryLayout>,
    pub subtitle: Option<String>,
    pub title: Option<String>,
    pub items: Vec<RbGalleryItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbProductItem {
    pub name: String,
    pub brand: Option<String>,
    pub msrp: Option<String>,
    pub url: Option<String>,
    pub image: Option<String>,
    pub svg: Option<String>,
    pub price: Option<String>,
    pub rating: Option<String>,
    pub badge: Option<String>,
    pub description: Option<String>,
    pub specs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbProductSpec {
    pub subtitle: Option<String>,
    pub title: Option<String>,
    pub items: Vec<RbProductItem>,
}

type JsonObject = Map<String, Value>;

fn parse_object_with_item_objects(source: &str) -> Option<(JsonObject, Vec<JsonObject>)> {
    let Value::Object(obj) = serde_json::from_str::<Value>(source).ok()? else {
        return None;
    };
    let raw_items = obj.get("items")?.as_array()?;
    let entries: Vec<JsonObject> = raw_items
        .iter()
        .map(|v| v.as_object().cloned())
        .collect::<Option<Vec<_>>>()?;
    Some((obj, entries))
}

#[uniffi::export]
pub fn parse_rb_gallery(source: String) -> Option<RbGallerySpec> {
    let (obj, entries) = parse_object_with_item_objects(&source)?;
    let mut items = Vec::new();
    for entry in &entries {
        let image = safe_http_url(entry.get("image").and_then(Value::as_str));
        let url = safe_http_url(entry.get("url").and_then(Value::as_str));
        if image.is_none() && url.is_none() {
            continue;
        }
        let caption_raw = entry
            .get("caption")
            .and_then(Value::as_str)
            .or_else(|| entry.get("title").and_then(Value::as_str));
        let caption = clean_text(caption_raw, 200);
        let source = clean_text(entry.get("source").and_then(Value::as_str), 80);
        items.push(RbGalleryItem {
            image,
            url,
            caption,
            source,
        });
        if items.len() >= MAX_GALLERY_ITEMS {
            break;
        }
    }
    if items.is_empty() {
        return None;
    }
    Some(RbGallerySpec {
        layout: obj
            .get("layout")
            .and_then(Value::as_str)
            .and_then(super::RbGalleryLayout::parse),
        subtitle: clean_text(obj.get("subtitle").and_then(Value::as_str), 160),
        title: clean_text(obj.get("title").and_then(Value::as_str), 120),
        items,
    })
}

fn clean_product_svg(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_PRODUCT_SVG_BYTES {
        return None;
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let after_open = lower.strip_prefix("<svg")?;
    if !after_open
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_whitespace() || c == '>')
    {
        return None;
    }
    if !lower.ends_with("</svg>") {
        return None;
    }
    for forbidden in [
        "<script",
        "<foreignobject",
        "<iframe",
        "<object",
        "<embed",
        "javascript:",
        "vbscript:",
    ] {
        if lower.contains(forbidden) {
            return None;
        }
    }
    // Allow standard SVG/XLink XML namespaces while refusing any external URLs.
    let without_xmlns = lower
        .replace("http://www.w3.org/2000/svg", "")
        .replace("https://www.w3.org/2000/svg", "")
        .replace("http://www.w3.org/1999/xlink", "")
        .replace("https://www.w3.org/1999/xlink", "");
    if without_xmlns.contains("http://") || without_xmlns.contains("https://") {
        return None;
    }
    Some(trimmed.to_owned())
}

#[uniffi::export]
pub fn parse_rb_product(source: String) -> Option<RbProductSpec> {
    let (obj, entries) = parse_object_with_item_objects(&source)?;
    let mut items = Vec::new();
    for entry in &entries {
        let name_raw = entry
            .get("name")
            .and_then(Value::as_str)
            .or_else(|| entry.get("title").and_then(Value::as_str));
        let Some(name) = clean_text(name_raw, 140) else {
            continue;
        };
        let specs: Vec<String> = entry
            .get("specs")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| clean_text(v.as_str(), 60))
                    .take(MAX_PRODUCT_SPECS)
                    .collect()
            })
            .unwrap_or_default();
        items.push(RbProductItem {
            name,
            brand: clean_text(entry.get("brand").and_then(Value::as_str), 80),
            msrp: clean_text(entry.get("msrp").and_then(Value::as_str), 40),
            url: safe_http_url(entry.get("url").and_then(Value::as_str)),
            image: safe_http_url(entry.get("image").and_then(Value::as_str)),
            svg: clean_product_svg(entry.get("svg").and_then(Value::as_str)),
            price: clean_text(entry.get("price").and_then(Value::as_str), 40),
            rating: clean_text(entry.get("rating").and_then(Value::as_str), 32),
            badge: clean_text(entry.get("badge").and_then(Value::as_str), 40),
            description: clean_text(entry.get("description").and_then(Value::as_str), 220),
            specs,
        });
        if items.len() >= MAX_PRODUCT_ITEMS {
            break;
        }
    }
    if items.is_empty() {
        return None;
    }
    Some(RbProductSpec {
        subtitle: clean_text(obj.get("subtitle").and_then(Value::as_str), 160),
        title: clean_text(obj.get("title").and_then(Value::as_str), 120),
        items,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_gallery_and_filters_unsafe_urls() {
        let json = r#"{
          "title": "Article Stills",
          "items": [
            {"image": "https://cdn.example/a.png", "url": "https://news.example/a", "caption": "Main view", "source": "News"},
            {"image": "javascript:alert(1)", "url": "ftp://bad.example/file"},
            {"image": "https://user:pass@cdn.example/b.png"},
            {"url": "https://example.com/only-link", "title": "Fallback title"}
          ]
        }"#;
        let spec = parse_rb_gallery(json.into()).unwrap();
        assert_eq!(spec.title.as_deref(), Some("Article Stills"));
        assert_eq!(spec.items.len(), 2);
        assert_eq!(
            spec.items[0].image.as_deref(),
            Some("https://cdn.example/a.png")
        );
        assert_eq!(spec.items[0].caption.as_deref(), Some("Main view"));
        assert_eq!(spec.items[1].caption.as_deref(), Some("Fallback title"));
    }

    #[test]
    fn gallery_caps_at_12_and_rejects_non_object_items() {
        let many = format!(
            r#"{{"items":[{}]}}"#,
            (0..15)
                .map(|i| format!(r#"{{"image":"https://cdn.example/{i}.png"}}"#))
                .collect::<Vec<_>>()
                .join(",")
        );
        assert_eq!(parse_rb_gallery(many).unwrap().items.len(), 12);
        assert!(parse_rb_gallery(r#"{"items":["not-an-object"]}"#.into()).is_none());
        assert!(parse_rb_gallery(r#"{"items":[]}"#.into()).is_none());
    }

    #[test]
    fn parses_product_and_caps_specs_and_items() {
        let json = r#"{
          "title": "Top Docks",
          "subtitle": "December 2026",
          "items": [
            {
              "name": "CalDigit TS4",
              "brand": "CalDigit",
              "msrp": "$449",
              "url": "https://shop.example/ts4",
              "image": "https://cdn.example/ts4.jpg",
              "price": "$399",
              "rating": "4.8/5",
              "badge": "Best overall",
              "description": "Great\n  dock",
              "specs": ["18 ports", "98W charging", 123, "  "]
            },
            {
              "title": "Fallback Name"
            },
            {
              "price": "$10"
            }
          ]
        }"#;
        let spec = parse_rb_product(json.into()).unwrap();
        assert_eq!(spec.title.as_deref(), Some("Top Docks"));
        assert_eq!(spec.items.len(), 2);
        assert_eq!(spec.subtitle.as_deref(), Some("December 2026"));
        assert_eq!(spec.items[0].brand.as_deref(), Some("CalDigit"));
        assert_eq!(spec.items[0].msrp.as_deref(), Some("$449"));
        assert_eq!(spec.items[1].msrp, None);
        assert_eq!(spec.items[0].name, "CalDigit TS4");
        assert_eq!(spec.items[0].description.as_deref(), Some("Great dock"));
        assert_eq!(spec.items[0].specs, vec!["18 ports", "98W charging"]);
        assert_eq!(spec.items[1].name, "Fallback Name");

        let many = format!(
            r#"{{"items":[{}]}}"#,
            (0..10)
                .map(|i| format!(
                    r#"{{"name":"Item {i}","specs":["1","2","3","4","5","6","7","8","9"]}}"#
                ))
                .collect::<Vec<_>>()
                .join(",")
        );
        let capped = parse_rb_product(many).unwrap();
        assert_eq!(capped.items.len(), 8);
        assert_eq!(capped.items[0].specs.len(), 8);
    }

    #[test]
    fn parses_product_svg_fallback_and_rejects_unsafe_or_oversized_markup() {
        let valid_plain = "<svg viewBox='0 0 240 160'><rect x='20' y='20' width='200' height='120' rx='12'/></svg>";
        let valid_xmlns = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 240 160'><circle cx='120' cy='80' r='40'/></svg>";
        let oversized = format!(
            "<svg viewBox='0 0 10 10'>{}</svg>",
            "a".repeat(MAX_PRODUCT_SVG_BYTES + 1)
        );
        let json = serde_json::json!({
            "items": [
                {"name": "Plain SVG", "svg": format!("  {valid_plain}  ")},
                {"name": "XMLNS SVG", "svg": valid_xmlns},
                {"name": "Script SVG", "svg": "<svg viewBox='0 0 10 10'><script>alert(1)</script></svg>"},
                {"name": "ForeignObject SVG", "svg": "<svg viewBox='0 0 10 10'><foreignObject/></svg>"},
                {"name": "External URL SVG", "svg": "<svg viewBox='0 0 10 10'><image href='https://evil.example/a.png'/></svg>"},
                {"name": "JS URL SVG", "svg": "<svg viewBox='0 0 10 10'><a href='javascript:alert(1)'/></svg>"},
                {"name": "Non-SVG", "svg": "<div>nope</div>"},
                {"name": "Oversized", "svg": oversized}
            ]
        });
        let spec = parse_rb_product(json.to_string()).unwrap();
        assert_eq!(spec.items.len(), 8);
        assert_eq!(spec.items[0].svg.as_deref(), Some(valid_plain));
        assert_eq!(spec.items[1].svg.as_deref(), Some(valid_xmlns));
        for item in &spec.items[2..] {
            assert_eq!(item.svg, None, "expected svg rejection for {}", item.name);
        }
    }
}
