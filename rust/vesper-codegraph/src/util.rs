use std::collections::HashSet;

use tree_sitter::Node;

use crate::protocol::Reference;

pub const MAX_DOC_CHARS: usize = 240;
pub const MAX_SNIPPET_CHARS: usize = 180;
pub const MAX_SIG_CHARS: usize = 200;

pub fn split_lines(content: &str) -> Vec<&str> {
    content.lines().collect()
}

pub fn line_snippet(lines: &[&str], line_1_based: usize) -> String {
    if line_1_based == 0 || line_1_based > lines.len() {
        return String::new();
    }
    clip_runes(lines[line_1_based - 1].trim(), MAX_SNIPPET_CHARS)
}

pub fn clip_runes(s: &str, max: usize) -> String {
    let trimmed = s.trim();
    if max == 0 || trimmed.chars().count() <= max {
        return trimmed.to_string();
    }
    let mut out = String::with_capacity(max + 3);
    for (i, ch) in trimmed.chars().enumerate() {
        if i + 1 >= max {
            break;
        }
        out.push(ch);
    }
    out.push('…');
    out
}

pub fn collapse_spaces(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn format_doc_lines(raw_lines: &[String]) -> String {
    let mut kept: Vec<&str> = Vec::with_capacity(2);
    for line in raw_lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if !kept.is_empty() {
                break;
            }
            continue;
        }
        kept.push(trimmed);
        if kept.len() == 2 {
            break;
        }
    }
    if kept.is_empty() {
        return String::new();
    }
    clip_runes(&kept.join(" "), MAX_DOC_CHARS)
}

pub fn node_text<'a>(node: Node<'_>, src: &'a str) -> &'a str {
    node.utf8_text(src.as_bytes()).unwrap_or("")
}

pub fn first_line_signature(node: Node<'_>, src: &str) -> String {
    let raw = node_text(node, src);
    let head = raw.split('{').next().unwrap_or(raw);
    clip_runes(&collapse_spaces(head), MAX_SIG_CHARS)
}

/// Extracts up to 2 lines of leading doc comments directly preceding `node`
/// (ignoring attributes/annotations on adjacent lines).
pub fn leading_doc_comment(node: Node<'_>, lines: &[&str]) -> String {
    let start_line = node.start_position().row; // 0-based
    if start_line == 0 {
        return String::new();
    }
    let mut cur = start_line;
    // Skip attribute/annotation/decorator lines directly above the declaration.
    while cur > 0 {
        let prev = lines.get(cur - 1).copied().unwrap_or("").trim();
        if prev.starts_with('@') || prev.starts_with("#[") {
            cur -= 1;
        } else {
            break;
        }
    }
    let mut collected_rev: Vec<String> = Vec::new();
    let mut in_block = false;
    while cur > 0 {
        cur -= 1;
        let trimmed = lines.get(cur).copied().unwrap_or("").trim();
        if !in_block {
            if let Some(rest) = trimmed.strip_prefix("///") {
                collected_rev.push(rest.trim().to_string());
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix("//!") {
                collected_rev.push(rest.trim().to_string());
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix("//") {
                collected_rev.push(rest.trim().to_string());
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix('#')
                && !trimmed.starts_with("#[")
            {
                collected_rev.push(rest.trim().to_string());
                continue;
            }
            if trimmed.ends_with("*/") {
                in_block = true;
                let inner = trimmed
                    .strip_suffix("*/")
                    .unwrap_or(trimmed)
                    .trim_start_matches("/**")
                    .trim_start_matches("/*")
                    .trim_start_matches('*')
                    .trim();
                if !inner.is_empty() {
                    collected_rev.push(inner.to_string());
                }
                if trimmed.starts_with("/*") {
                    break;
                }
                continue;
            }
            break;
        } else {
            let is_start = trimmed.starts_with("/*");
            let inner = trimmed
                .trim_start_matches("/**")
                .trim_start_matches("/*")
                .trim_start_matches('*')
                .trim();
            if !inner.is_empty() {
                collected_rev.push(inner.to_string());
            }
            if is_start {
                break;
            }
        }
    }
    if collected_rev.is_empty() {
        return String::new();
    }
    collected_rev.reverse();
    format_doc_lines(&collected_rev)
}

#[derive(Hash, PartialEq, Eq)]
struct RefKey {
    symbol: String,
    container: String,
    line: usize,
    kind: String,
    caller: String,
}

pub struct RefCollector {
    seen: HashSet<RefKey>,
    pub refs: Vec<Reference>,
}

impl RefCollector {
    pub fn new() -> Self {
        Self {
            seen: HashSet::new(),
            refs: Vec::new(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add(
        &mut self,
        symbol: &str,
        container: &str,
        file: &str,
        line: usize,
        caller: &str,
        kind: &str,
        lines: &[&str],
    ) {
        let sym = symbol.trim();
        if sym.is_empty() || sym == "_" || line == 0 {
            return;
        }
        let key = RefKey {
            symbol: sym.to_string(),
            container: container.to_string(),
            line,
            kind: kind.to_string(),
            caller: caller.to_string(),
        };
        if !self.seen.insert(key) {
            return;
        }
        self.refs.push(Reference {
            symbol: sym.to_string(),
            container: container.to_string(),
            file: file.to_string(),
            line,
            caller: caller.to_string(),
            kind: kind.to_string(),
            snippet: line_snippet(lines, line),
        });
    }
}

pub fn push_unique(vec: &mut Vec<String>, val: String) {
    if !val.is_empty() && !vec.iter().any(|existing| existing == &val) {
        vec.push(val);
    }
}

pub fn strip_generic_type_name(raw: &str) -> String {
    let trimmed = raw
        .trim()
        .trim_start_matches('&')
        .trim_start_matches('*')
        .trim();
    let base = trimmed
        .split(['<', '[', '(', '{', ' '])
        .next()
        .unwrap_or(trimmed);
    // Keep the trailing identifier after package/module qualifiers like `foo::Bar` or `pkg.Bar`.
    let base = base.rsplit("::").next().unwrap_or(base);
    let base = base.rsplit('.').next().unwrap_or(base);
    base.trim().to_string()
}
