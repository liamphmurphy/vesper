//! Pure Rust port of `MarkdownSource.swift`:
//! outside-fence wiki ref extraction, default labels, JS-compatible `encodeURIComponent`,
//! and code fence language/label helpers.

use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

pub const WIKI_LINK_SCHEME: &str = "wikilink:";
pub const CITE_SCHEME: &str = "cite:";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WikiRef {
    #[serde(rename = "ref")]
    pub ref_str: String,
    pub target: String,
    pub anchor: String,
    pub display: String,
    pub embed: bool,
}

fn fence_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^ {0,3}(```|~~~)").unwrap())
}

fn code_span_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"`+[^`\n]*`+").unwrap())
}

fn wiki_link_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(!?)\[\[([^\[\]\n]+?)\]\]").unwrap())
}

fn split_inner(inner: &str) -> (String, String, String) {
    let normalized = inner.replace("\\|", "|");
    let mut rest = normalized.as_str();
    let mut display = String::new();
    let mut anchor = String::new();

    if let Some(bar) = rest.find('|') {
        display = rest[bar + 1..].trim().to_string();
        rest = &rest[..bar];
    }
    if let Some(hash) = rest.find('#') {
        anchor = rest[hash + 1..].trim().to_string();
        rest = &rest[..hash];
    }
    (rest.trim().to_string(), anchor, display)
}

/// Every `[[link]]` outside fenced code and inline code spans, in order.
pub fn wiki_refs(md: &str) -> Vec<WikiRef> {
    let mut out = Vec::new();
    let mut open = String::new();

    for line in md.split('\n') {
        if let Some(caps) = fence_re().captures(line) {
            let marker = caps.get(1).map(|m| m.as_str()).unwrap_or("");
            if open.is_empty() {
                open = marker.to_string();
            } else if open == marker {
                open.clear();
            }
            continue;
        }
        if !open.is_empty() {
            continue;
        }

        // Blank out inline code spans with spaces of the same byte length (preserving UTF-8 boundaries).
        let mut scan_bytes = line.as_bytes().to_vec();
        for m in code_span_re().find_iter(line) {
            for b in &mut scan_bytes[m.start()..m.end()] {
                *b = b' ';
            }
        }
        let scan = String::from_utf8(scan_bytes).unwrap_or_else(|_| line.to_string());

        for caps in wiki_link_re().captures_iter(&scan) {
            let full_m = caps.get(0).unwrap();
            let bang_len = caps.get(1).map(|m| m.as_str().len()).unwrap_or(0);
            let raw = &line[full_m.start()..full_m.end()];
            let inner = &raw[bang_len + 2..raw.len() - 2];
            let (target, anchor, display) = split_inner(inner);
            if target.is_empty() && anchor.is_empty() {
                continue;
            }
            out.push(WikiRef {
                ref_str: inner.replace("\\|", "|"),
                target,
                anchor,
                display,
                embed: bang_len > 0,
            });
        }
    }

    out
}

pub fn default_label(target: &str, anchor: &str, display: &str) -> String {
    if !display.is_empty() {
        return display.to_string();
    }
    if target.is_empty() {
        return anchor.to_string();
    }
    let title = target.split('/').next_back().unwrap_or(target);
    if anchor.is_empty() {
        title.to_string()
    } else {
        format!("{title} › {anchor}")
    }
}

/// JavaScript's `encodeURIComponent`: everything except `A-Z a-z 0-9 - _ . ! ~ * ' ( )` as `%XX`.
pub fn encode_uri_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            )
        {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

pub fn language_from_fence(info: &str) -> Option<String> {
    let word = info
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let lang = match word.as_str() {
        "ts" | "typescript" => "typescript",
        "tsx" => "tsx",
        "js" | "javascript" => "javascript",
        "jsx" => "jsx",
        "json" => "json",
        "go" | "golang" => "go",
        "py" | "python" => "python",
        "rb" | "ruby" => "ruby",
        "rs" | "rust" => "rust",
        "java" => "java",
        "kt" | "kotlin" => "kotlin",
        "swift" => "swift",
        "c" => "c",
        "cpp" | "c++" => "cpp",
        "cs" | "csharp" => "csharp",
        "php" => "php",
        "sh" | "bash" | "shell" | "zsh" => "shellscript",
        "yaml" | "yml" => "yaml",
        "toml" => "toml",
        "md" | "markdown" => "markdown",
        "html" => "html",
        "css" => "css",
        "scss" => "scss",
        "sql" => "sql",
        "dockerfile" => "docker",
        "make" | "makefile" => "make",
        _ => return None,
    };
    Some(lang.to_string())
}

pub fn fence_label(info: &str) -> String {
    info.split_whitespace()
        .next()
        .map(|s| s.to_string())
        .unwrap_or_else(|| "text".to_string())
}

// MARK: - UniFFI Exports

#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct KeWikiRef {
    pub r#ref: String,
    pub target: String,
    pub anchor: String,
    pub display: String,
    pub embed: bool,
}

#[uniffi::export]
pub fn ke_markdown_source_wiki_refs(md: String) -> Vec<KeWikiRef> {
    wiki_refs(&md)
        .into_iter()
        .map(|r| KeWikiRef {
            r#ref: r.ref_str,
            target: r.target,
            anchor: r.anchor,
            display: r.display,
            embed: r.embed,
        })
        .collect()
}

#[uniffi::export]
pub fn ke_markdown_source_default_label(target: String, anchor: String, display: String) -> String {
    default_label(&target, &anchor, &display)
}

#[uniffi::export]
pub fn ke_markdown_source_encode_uri_component(text: String) -> String {
    encode_uri_component(&text)
}

#[uniffi::export]
pub fn ke_markdown_source_language_from_fence(info: String) -> Option<String> {
    language_from_fence(&info)
}

#[uniffi::export]
pub fn ke_markdown_source_fence_label(info: String) -> String {
    fence_label(&info)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wiki_refs_and_encode_uri_component() {
        let refs = wiki_refs("![[a/b#c|d]] and [[x\\|y]] and [[|]]");
        assert_eq!(
            refs,
            vec![
                WikiRef {
                    ref_str: "a/b#c|d".into(),
                    target: "a/b".into(),
                    anchor: "c".into(),
                    display: "d".into(),
                    embed: true,
                },
                WikiRef {
                    ref_str: "x|y".into(),
                    target: "x".into(),
                    anchor: String::new(),
                    display: "y".into(),
                    embed: false,
                },
            ]
        );
        assert_eq!(
            encode_uri_component("a b/c#d|é!*'()~"),
            "a%20b%2Fc%23d%7C%C3%A9!*'()~"
        );
        assert_eq!(
            language_from_fence("TS title=x").as_deref(),
            Some("typescript")
        );
        assert_eq!(fence_label(""), "text");
    }
}
