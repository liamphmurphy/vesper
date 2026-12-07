//! Pure Rust port of `MarkdownLinks.swift`:
//! URL link target decoding, resolved link state formatting, heading anchor slugs, and MarkdownFind.

use serde::{Deserialize, Serialize};

use crate::domains::knowledge::editor::markdown_source::{
    CITE_SCHEME, WIKI_LINK_SCHEME, percent_decode, wiki_refs,
};
use crate::domains::knowledge::editor::utf16::{KeUtf16Range, Utf16Range, find_ranges_utf16};

pub const ACTION_SCHEME: &str = "vesper-markdown";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum LinkTarget {
    Path { path: String },
    External { url: String },
    Anchor { anchor: String },
    Ghost { target: String },
    Citation { index: i64 },
    Footnote { index: i64 },
    FootnoteReference { index: i64 },
    CopyCode { index: i64 },
    ToggleCode { index: i64 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum LinkStateResult {
    Resolved { href: String, title: String },
    Unresolved,
}

pub fn decode_link_target(url_string: &str, scheme: Option<&str>) -> Option<LinkTarget> {
    if url_string.starts_with('/') && !url_string.starts_with("//") {
        return Some(LinkTarget::Path {
            path: url_string.to_string(),
        });
    }
    if let Some(rest) = url_string.strip_prefix('#') {
        let decoded = percent_decode(rest).unwrap_or_else(|| rest.to_string());
        return Some(LinkTarget::Anchor { anchor: decoded });
    }

    let derived_scheme = scheme.map(|s| s.to_ascii_lowercase()).or_else(|| {
        url_string
            .find(':')
            .map(|i| url_string[..i].to_ascii_lowercase())
    });

    match derived_scheme.as_deref() {
        Some("http" | "https" | "mailto") => Some(LinkTarget::External {
            url: url_string.to_string(),
        }),
        Some("cite") => {
            let rest = url_string.get(CITE_SCHEME.len()..)?;
            let n: i64 = rest.parse().ok()?;
            Some(LinkTarget::Citation { index: n })
        }
        Some("wikilink") => {
            let raw_ref = url_string.get(WIKI_LINK_SCHEME.len()..).unwrap_or("");
            let decoded = percent_decode(raw_ref).unwrap_or_default();
            let wrapped = format!("[[{decoded}]]");
            let target = wiki_refs(&wrapped)
                .into_iter()
                .next()
                .map(|r| r.target)
                .unwrap_or(decoded);
            Some(LinkTarget::Ghost { target })
        }
        Some(ACTION_SCHEME) => {
            let rest = url_string.get(ACTION_SCHEME.len() + 1..)?;
            let parts: Vec<&str> = rest.split('/').filter(|p| !p.is_empty()).collect();
            if parts.len() != 2 {
                return None;
            }
            let n: i64 = parts[1].parse().ok()?;
            match parts[0] {
                "copy" => Some(LinkTarget::CopyCode { index: n }),
                "toggle" => Some(LinkTarget::ToggleCode { index: n }),
                "footnote" => Some(LinkTarget::Footnote { index: n }),
                "fnref" => Some(LinkTarget::FootnoteReference { index: n }),
                _ => None,
            }
        }
        _ => None,
    }
}

pub fn resolve_link_state(
    kind: &str,
    artifact_type: Option<&str>,
    href: Option<&str>,
    display_id: Option<&str>,
    title: &str,
) -> LinkStateResult {
    if kind == "unresolved" {
        return LinkStateResult::Unresolved;
    }
    let Some(href) = href.filter(|h| !h.is_empty()) else {
        return LinkStateResult::Unresolved;
    };
    let kind_label = match kind {
        "artifact" | "section" => {
            if artifact_type == Some("note") {
                "Page".to_string()
            } else {
                artifact_type.unwrap_or("").to_uppercase()
            }
        }
        "ticket" => "Ticket".to_string(),
        "agent" => "Agent".to_string(),
        "epic" => "Epic".to_string(),
        _ => String::new(),
    };
    let parts: Vec<&str> = [kind_label.as_str(), display_id.unwrap_or(""), title]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect();
    LinkStateResult::Resolved {
        href: href.to_string(),
        title: parts.join(" · "),
    }
}

pub fn slug(s: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for ch in s.to_lowercase().chars() {
        if ch.is_alphabetic() || ch.is_numeric() {
            if dash && !out.is_empty() {
                out.push('-');
            }
            out.push(ch);
            dash = false;
        } else {
            dash = true;
        }
    }
    if out.is_empty() {
        "section".to_string()
    } else {
        out
    }
}

pub fn find_ranges(query: &str, text: &str, case_sensitive: bool) -> Vec<Utf16Range> {
    if query.is_empty() {
        return Vec::new();
    }
    find_ranges_utf16(query, text, case_sensitive)
}

// MARK: - UniFFI Exports

#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum KeLinkTarget {
    Path { path: String },
    External { url: String },
    Anchor { anchor: String },
    Ghost { target: String },
    Citation { index: i64 },
    Footnote { index: i64 },
    FootnoteReference { index: i64 },
    CopyCode { index: i64 },
    ToggleCode { index: i64 },
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum KeLinkState {
    Resolved { href: String, title: String },
    Unresolved,
}

#[uniffi::export]
pub fn ke_markdown_links_decode_link_target(
    url_string: String,
    scheme: Option<String>,
) -> Option<KeLinkTarget> {
    decode_link_target(&url_string, scheme.as_deref()).map(|t| match t {
        LinkTarget::Path { path } => KeLinkTarget::Path { path },
        LinkTarget::External { url } => KeLinkTarget::External { url },
        LinkTarget::Anchor { anchor } => KeLinkTarget::Anchor { anchor },
        LinkTarget::Ghost { target } => KeLinkTarget::Ghost { target },
        LinkTarget::Citation { index } => KeLinkTarget::Citation { index },
        LinkTarget::Footnote { index } => KeLinkTarget::Footnote { index },
        LinkTarget::FootnoteReference { index } => KeLinkTarget::FootnoteReference { index },
        LinkTarget::CopyCode { index } => KeLinkTarget::CopyCode { index },
        LinkTarget::ToggleCode { index } => KeLinkTarget::ToggleCode { index },
    })
}

#[uniffi::export]
pub fn ke_markdown_links_resolve_link_state(
    kind: String,
    artifact_type: Option<String>,
    href: Option<String>,
    display_id: Option<String>,
    title: String,
) -> KeLinkState {
    match resolve_link_state(
        &kind,
        artifact_type.as_deref(),
        href.as_deref(),
        display_id.as_deref(),
        &title,
    ) {
        LinkStateResult::Resolved { href, title } => KeLinkState::Resolved { href, title },
        LinkStateResult::Unresolved => KeLinkState::Unresolved,
    }
}

#[uniffi::export]
pub fn ke_markdown_links_slug(text: String) -> String {
    slug(&text)
}

#[uniffi::export]
pub fn ke_markdown_links_find_ranges(
    query: String,
    text: String,
    case_sensitive: bool,
) -> Vec<KeUtf16Range> {
    find_ranges(&query, &text, case_sensitive)
        .into_iter()
        .map(KeUtf16Range::from)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_all_link_target_variants() {
        assert_eq!(
            decode_link_target("/tickets/PAY-1", None),
            Some(LinkTarget::Path {
                path: "/tickets/PAY-1".into()
            })
        );
        assert_eq!(
            decode_link_target("https://example.com", Some("https")),
            Some(LinkTarget::External {
                url: "https://example.com".into()
            })
        );
        assert_eq!(
            decode_link_target("#goals", None),
            Some(LinkTarget::Anchor {
                anchor: "goals".into()
            })
        );
        assert_eq!(
            decode_link_target(
                "wikilink:notes%2FPlan%23Goals%7Cthe%20plan",
                Some("wikilink")
            ),
            Some(LinkTarget::Ghost {
                target: "notes/Plan".into()
            })
        );
        assert_eq!(
            decode_link_target("vesper-markdown:copy/2", Some("vesper-markdown")),
            Some(LinkTarget::CopyCode { index: 2 })
        );
        assert_eq!(
            decode_link_target("javascript:alert(1)", Some("javascript")),
            None
        );
    }

    #[test]
    fn slug_and_link_state_match_web() {
        assert_eq!(slug("Hello, World 2!"), "hello-world-2");
        assert_eq!(slug("¿?"), "section");
        assert_eq!(
            resolve_link_state(
                "ticket",
                None,
                Some("/tickets/PAY-1"),
                Some("PAY-1"),
                "Fix it"
            ),
            LinkStateResult::Resolved {
                href: "/tickets/PAY-1".into(),
                title: "Ticket · PAY-1 · Fix it".into(),
            }
        );
    }
}
