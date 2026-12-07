//! Browser × Vesper synergy logic: URL canonicalization, Knowledge backlink matching,
//! persistent web highlight formatting & JS injection, Space routing, and multi-tab sharing
//! (`BrowserSynergyLogic.swift`).

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::logic::{
    BrExtensionPersonaInput, BrNeverShareLists, ExtensionPersonaInput, NeverShareLists,
    display_host, redact_card_numbers, shareable_page,
};
use super::security::strip_tracking_params;
use super::url_util::{normalize_host, parse_url};

pub const MAX_COMBINED_RUNES: usize = 185_000;
pub const MAX_PER_TAB_RUNES: usize = 45_000;

pub fn canonical_page_key(raw_url: &str) -> Option<String> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return None;
    }
    let initial = parse_url(trimmed)?;
    if initial.scheme != "http" && initial.scheme != "https" {
        return None;
    }
    let orig_scheme = initial.scheme;
    let stripped = strip_tracking_params(trimmed).url;
    let mut parsed = parse_url(&stripped)?;
    let mut host = parsed.host.to_lowercase();
    if host.is_empty() {
        return None;
    }
    if let Some(s) = host.strip_prefix("www.") {
        host = s.to_string();
    }
    while host.ends_with('.') {
        host.pop();
    }
    if host.is_empty() {
        return None;
    }

    parsed.scheme = "https".to_string();
    parsed.host = host;
    parsed.fragment = None;
    if (orig_scheme == "http" && parsed.port == Some(80))
        || (orig_scheme == "https" && parsed.port == Some(443))
    {
        parsed.port = None;
    }

    while parsed.path.len() > 1 && parsed.path.ends_with('/') {
        parsed.path.pop();
    }
    if parsed.path == "/" {
        parsed.path.clear();
    }

    if let Some(q) = parsed.query.take()
        && !q.is_empty()
    {
        let mut items: Vec<(&str, &str, &str)> = q
            .split('&')
            .map(|pair| {
                let mut it = pair.splitn(2, '=');
                let k = it.next().unwrap_or("");
                let v = it.next().unwrap_or("");
                (k, v, pair)
            })
            .collect();
        items.sort_by(|a, b| a.0.cmp(b.0).then_with(|| a.1.cmp(b.1)));
        let joined = items
            .into_iter()
            .map(|(_, _, pair)| pair)
            .collect::<Vec<_>>()
            .join("&");
        parsed.query = Some(joined);
    }

    Some(parsed.to_url_string())
}

pub fn host_key(raw_url: &str) -> Option<String> {
    normalize_host(raw_url)
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgePageInput {
    pub id: String,
    pub title: String,
    pub path: String,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub source_site: Option<String>,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeBacklinkOut {
    pub id: String,
    pub title: String,
    pub path: String,
    /// 0 = exactURL, 1 = sameDomain
    pub match_kind: i64,
    pub source_url: Option<String>,
    pub updated_at: String,
}

fn trimmed_non_empty(raw: Option<&str>) -> Option<String> {
    let s = raw?.trim();
    if s.is_empty() {
        None
    } else {
        Some(s.to_string())
    }
}

pub fn matching_pages(url_string: &str, pages: &[KnowledgePageInput]) -> Vec<KnowledgeBacklinkOut> {
    let (Some(page_key), Some(page_host)) = (canonical_page_key(url_string), host_key(url_string))
    else {
        return Vec::new();
    };

    let mut results_by_id: HashMap<String, KnowledgeBacklinkOut> = HashMap::new();

    for page in pages {
        let source_prop = trimmed_non_empty(page.source.as_deref())
            .or_else(|| trimmed_non_empty(page.url.as_deref()));
        let site_prop = trimmed_non_empty(page.source_site.as_deref());

        let mut match_kind: Option<i64> = None;
        if let Some(ref src) = source_prop {
            if let Some(source_key) = canonical_page_key(src) {
                if source_key == page_key {
                    match_kind = Some(0);
                } else if host_key(src).as_deref() == Some(page_host.as_str()) {
                    match_kind = Some(1);
                }
            }
        } else if let Some(ref site) = site_prop
            && normalize_host(site).as_deref() == Some(page_host.as_str())
        {
            match_kind = Some(1);
        }

        let Some(kind) = match_kind else {
            continue;
        };
        let backlink = KnowledgeBacklinkOut {
            id: page.id.clone(),
            title: if page.title.is_empty() {
                page.path.clone()
            } else {
                page.title.clone()
            },
            path: page.path.clone(),
            match_kind: kind,
            source_url: source_prop,
            updated_at: page.updated_at.clone(),
        };
        if let Some(existing) = results_by_id.get(&page.id) {
            if backlink.match_kind < existing.match_kind {
                results_by_id.insert(page.id.clone(), backlink);
            }
        } else {
            results_by_id.insert(page.id.clone(), backlink);
        }
    }

    let mut out: Vec<KnowledgeBacklinkOut> = results_by_id.into_values().collect();
    out.sort_by(|lhs, rhs| {
        lhs.match_kind
            .cmp(&rhs.match_kind)
            .then_with(|| rhs.updated_at.cmp(&lhs.updated_at))
            .then_with(|| lhs.title.to_lowercase().cmp(&rhs.title.to_lowercase()))
    });
    out
}

pub fn highlight_block(
    id: &str,
    quote: &str,
    note: Option<&str>,
    color: &str,
    timestamp_iso8601: &str,
) -> String {
    let quoted = quote
        .trim()
        .split('\n')
        .map(|line| format!("> {line}"))
        .collect::<Vec<_>>()
        .join("\n");

    let mut lines = vec![quoted];
    if let Some(n) = note {
        let trimmed = n.trim();
        if !trimmed.is_empty() {
            lines.push(String::new());
            lines.push(trimmed.to_string());
        }
    }
    lines.push(format!(
        "<!-- vesper-highlight:{} color:{color} at:{timestamp_iso8601} -->",
        id.to_lowercase()
    ));
    lines.join("\n")
}

pub fn append_highlight_markdown(
    existing_body: Option<&str>,
    page_title: &str,
    page_url: &str,
    block: &str,
) -> String {
    let trimmed_existing = existing_body.unwrap_or("").trim();
    if trimmed_existing.is_empty() {
        let safe_title = page_title.trim();
        let link_title = if safe_title.is_empty() {
            page_url
        } else {
            safe_title
        };
        return format!("Source: [{link_title}]({page_url})\n\n## Highlights\n\n{block}");
    }
    if trimmed_existing.contains("## Highlights") {
        return format!("{trimmed_existing}\n\n{block}\n");
    }
    format!("{trimmed_existing}\n\n## Highlights\n\n{block}")
}

pub fn note_body_for_clip(title: &str, url: &str, selection: &str) -> String {
    let safe_title = title.trim();
    let link_title = if safe_title.is_empty() {
        url
    } else {
        safe_title
    };
    let trimmed_selection = selection.trim();
    if trimmed_selection.is_empty() {
        return format!("Source: [{link_title}]({url})\n\n## Notes\n");
    }
    let quoted = trimmed_selection
        .split('\n')
        .map(|line| format!("> {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    format!("Source: [{link_title}]({url})\n\n{quoted}\n\n## Notes\n")
}

pub const EXTRACT_SELECTION_CONTEXT_JS: &str = r#"(() => {
  const sel = window.getSelection ? window.getSelection() : null;
  if (!sel || sel.rangeCount === 0) return { quote: "", prefix: "", suffix: "" };
  const quote = (sel.toString() || "").trim();
  if (!quote) return { quote: "", prefix: "", suffix: "" };
  let prefix = "";
  let suffix = "";
  try {
    const range = sel.getRangeAt(0);
    const startText = range.startContainer && range.startContainer.nodeType === 3 ? (range.startContainer.textContent || "") : "";
    const endText = range.endContainer && range.endContainer.nodeType === 3 ? (range.endContainer.textContent || "") : "";
    prefix = startText.slice(Math.max(0, range.startOffset - 36), range.startOffset).trim();
    suffix = endText.slice(range.endOffset, Math.min(endText.length, range.endOffset + 36)).trim();
  } catch (_) {}
  return { quote, prefix, suffix };
})();"#;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HighlightScriptItem {
    pub id: String,
    pub quote: String,
    pub prefix: String,
    pub suffix: String,
    pub color: String,
}

fn highlight_bg_rgba(color: &str) -> &'static str {
    match color {
        "green" => "rgba(116, 224, 152, 0.40)",
        "blue" => "rgba(116, 185, 255, 0.40)",
        "pink" => "rgba(255, 148, 194, 0.42)",
        "purple" => "rgba(186, 148, 255, 0.40)",
        _ => "rgba(255, 224, 102, 0.45)",
    }
}

fn highlight_border_rgba(color: &str) -> &'static str {
    match color {
        "green" => "rgba(38, 166, 91, 0.68)",
        "blue" => "rgba(41, 128, 230, 0.68)",
        "pink" => "rgba(219, 68, 136, 0.68)",
        "purple" => "rgba(138, 86, 232, 0.68)",
        _ => "rgba(217, 163, 0, 0.72)",
    }
}

#[derive(Serialize)]
struct HighlightPayload {
    id: String,
    quote: String,
    prefix: String,
    suffix: String,
    bg: &'static str,
    border: &'static str,
}

pub fn apply_highlights_js(items: &[HighlightScriptItem]) -> String {
    let payloads: Vec<HighlightPayload> = items
        .iter()
        .filter_map(|h| {
            let q = h.quote.trim();
            if q.is_empty() {
                return None;
            }
            Some(HighlightPayload {
                id: h.id.to_lowercase(),
                quote: q.to_string(),
                prefix: h.prefix.clone(),
                suffix: h.suffix.clone(),
                bg: highlight_bg_rgba(&h.color),
                border: highlight_border_rgba(&h.color),
            })
        })
        .collect();
    if payloads.is_empty() {
        return "0;".to_string();
    }
    let Ok(json) = serde_json::to_string(&payloads) else {
        return "0;".to_string();
    };
    let body = r#"  if (!document.body || !items.length) return 0;
  const skipTags = new Set(['SCRIPT','STYLE','NOSCRIPT','TEXTAREA','INPUT','SELECT','OPTION','MARK']);
  let applied = 0;

  function collectTextNodes() {
    const out = [];
    const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT, {
      acceptNode(node) {
        if (!node.nodeValue || !node.nodeValue.trim()) return NodeFilter.FILTER_REJECT;
        let el = node.parentElement;
        while (el) {
          if (skipTags.has(el.tagName) || el.isContentEditable) return NodeFilter.FILTER_REJECT;
          el = el.parentElement;
        }
        return NodeFilter.FILTER_ACCEPT;
      }
    });
    let n;
    while ((n = walker.nextNode())) out.push(n);
    return out;
  }

  for (const item of items) {
    if (document.querySelector('mark[data-vesper-highlight="' + item.id + '"]')) {
      applied++;
      continue;
    }
    const needle = item.quote;
    if (!needle) continue;
    const nodes = collectTextNodes();
    let best = null;
    let bestScore = -1;
    for (const node of nodes) {
      const text = node.nodeValue || '';
      let pos = text.indexOf(needle);
      while (pos !== -1) {
        let score = 0;
        if (item.prefix && text.slice(Math.max(0, pos - item.prefix.length - 8), pos).includes(item.prefix)) score += 2;
        if (item.suffix && text.slice(pos + needle.length, pos + needle.length + item.suffix.length + 8).includes(item.suffix)) score += 2;
        if (score > bestScore) {
          bestScore = score;
          best = { node, pos };
        }
        if (score === 4) break;
        pos = text.indexOf(needle, pos + needle.length);
      }
      if (bestScore === 4) break;
    }
    if (!best) continue;
    try {
      const range = document.createRange();
      range.setStart(best.node, best.pos);
      range.setEnd(best.node, best.pos + needle.length);
      const mark = document.createElement('mark');
      mark.setAttribute('data-vesper-highlight', item.id);
      mark.style.backgroundColor = item.bg;
      mark.style.borderBottom = '1.5px solid ' + item.border;
      mark.style.borderRadius = '2px';
      mark.style.padding = '0 1px';
      mark.style.color = 'inherit';
      range.surroundContents(mark);
      applied++;
    } catch (_) {}
  }
  return applied;
})();"#;
    format!("(() => {{\n  const items = {json};\n{body}")
}

pub fn scroll_to_highlight_js(id: &str) -> String {
    let token = id.to_lowercase();
    format!(
        r#"(() => {{
  const el = document.querySelector('mark[data-vesper-highlight="{token}"]');
  if (!el) return false;
  el.scrollIntoView({{ behavior: 'smooth', block: 'center' }});
  const prevOutline = el.style.outline;
  el.style.outline = '2px solid rgba(255, 149, 0, 0.9)';
  setTimeout(() => {{ el.style.outline = prevOutline || ''; }}, 1400);
  return true;
}})();"#
    )
}

pub fn remove_highlight_js(id: &str) -> String {
    let token = id.to_lowercase();
    format!(
        r#"(() => {{
  const marks = document.querySelectorAll('mark[data-vesper-highlight="{token}"]');
  marks.forEach((mark) => {{
    const parent = mark.parentNode;
    if (!parent) return;
    while (mark.firstChild) parent.insertBefore(mark.firstChild, mark);
    parent.removeChild(mark);
    parent.normalize();
  }});
  return marks.length;
}})();"#
    )
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpaceSummaryInput {
    pub id: String,
    pub name: String,
    pub persona_id: Option<String>,
    pub default_knowledge_folder: Option<String>,
    pub first_knowledge_folder: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TabGroupSpaceInput {
    pub id: String,
    pub space_id: Option<String>,
}

pub fn resolved_space_id(
    tab_group_id: Option<&str>,
    tab_groups: &[TabGroupSpaceInput],
    profile_space_id: Option<&str>,
) -> Option<String> {
    if let Some(gid) = tab_group_id
        && let Some(group) = tab_groups.iter().find(|g| g.id.eq_ignore_ascii_case(gid))
        && let Some(gs) = trimmed_non_empty(group.space_id.as_deref())
    {
        return Some(gs);
    }
    trimmed_non_empty(profile_space_id)
}

fn trimmed_folder(raw: Option<&str>) -> Option<String> {
    let s = raw?.trim_matches(|c: char| matches!(c, '/' | ' ' | '\t' | '\n' | '\r'));
    if s.is_empty() {
        None
    } else {
        Some(s.to_string())
    }
}

pub fn safe_folder_segment(raw: &str) -> String {
    let filtered: String = raw
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '-' | '_' | ' ') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let collapsed = filtered.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim_matches(|c| c == '-' || c == ' ');
    let prefix: String = trimmed.chars().take(48).collect();
    if prefix.is_empty() {
        "Space".to_string()
    } else {
        prefix
    }
}

pub fn clip_folder(space: Option<&SpaceSummaryInput>) -> String {
    let Some(sp) = space else {
        return "Clippings".to_string();
    };
    if let Some(def) = trimmed_folder(sp.default_knowledge_folder.as_deref()) {
        return def;
    }
    if let Some(first) = trimmed_folder(sp.first_knowledge_folder.as_deref()) {
        return first;
    }
    format!("Spaces/{}/Clippings", safe_folder_segment(&sp.name))
}

pub fn clip_properties(
    url: &str,
    title: &str,
    host: &str,
    space: Option<&SpaceSummaryInput>,
    clipped_from: &str,
) -> serde_json::Map<String, serde_json::Value> {
    let mut props = serde_json::Map::new();
    props.insert(
        "type".to_string(),
        serde_json::Value::String("literature".to_string()),
    );
    props.insert(
        "source".to_string(),
        serde_json::Value::String(url.to_string()),
    );
    props.insert(
        "source_title".to_string(),
        serde_json::Value::String(title.to_string()),
    );
    props.insert(
        "source_site".to_string(),
        serde_json::Value::String(host.to_string()),
    );
    props.insert(
        "clipped_from".to_string(),
        serde_json::Value::String(clipped_from.to_string()),
    );
    if let Some(sp) = space {
        props.insert(
            "space".to_string(),
            serde_json::Value::String(sp.name.clone()),
        );
        props.insert(
            "space_id".to_string(),
            serde_json::Value::String(sp.id.clone()),
        );
    }
    props
}

pub fn default_share_target(
    space: Option<&SpaceSummaryInput>,
    companion_chat_id: Option<&str>,
    personas: &[ExtensionPersonaInput],
) -> String {
    if companion_chat_id.is_some() {
        return "companion".to_string();
    }
    if let Some(pid) = space.and_then(|s| s.persona_id.as_deref())
        && personas.iter().any(|p| p.id == pid)
    {
        return format!("persona:{pid}");
    }
    "companion".to_string()
}

pub fn is_auto_follow_eligible(
    url_string: &str,
    is_private: bool,
    is_companion_open: bool,
    never_share: &NeverShareLists,
) -> bool {
    if !is_companion_open || is_private || url_string.is_empty() {
        return false;
    }
    shareable_page(url_string, is_private, never_share).ok
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MultiTabInput {
    pub tab_id: String,
    pub url: String,
    pub title: String,
    pub text: String,
    #[serde(default)]
    pub is_private: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MultiTabBundleOut {
    pub primary_url: String,
    pub title: String,
    pub combined_text: String,
    pub included_count: usize,
    pub skipped_count: usize,
    pub included_tab_ids: Vec<String>,
}

fn cleaned_tab_title(raw: &str, fallback_url: &str) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if !collapsed.is_empty() {
        return collapsed;
    }
    let host = display_host(fallback_url);
    if host.is_empty() {
        fallback_url.to_string()
    } else {
        host
    }
}

fn clip_text(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let prefix: String = trimmed.chars().take(max_chars).collect();
    format!("{prefix}\n\n[Truncated to fit multi-tab budget]")
}

pub fn build_multi_tab_bundle(
    tabs: &[MultiTabInput],
    group_name: Option<&str>,
    never_share: &NeverShareLists,
) -> Option<MultiTabBundleOut> {
    let mut shareable: Vec<&MultiTabInput> = Vec::new();
    let mut skipped = 0usize;

    for tab in tabs {
        if shareable_page(&tab.url, tab.is_private, never_share).ok {
            shareable.push(tab);
        } else {
            skipped += 1;
        }
    }

    let first = *shareable.first()?;
    let count = shareable.len();
    let per_tab_budget = (MAX_COMBINED_RUNES / count.max(1)).clamp(2_000, MAX_PER_TAB_RUNES);

    let mut header_lines: Vec<String> = Vec::new();
    let clean_group = trimmed_non_empty(group_name);
    if let Some(ref g) = clean_group {
        header_lines.push(format!("# Shared Browser Tabs ({count} tabs — Group: {g})"));
    } else {
        header_lines.push(format!("# Shared Browser Tabs ({count} tabs)"));
    }
    if skipped > 0 {
        let plural = if skipped == 1 { "" } else { "s" };
        header_lines.push(format!(
            "_{skipped} private or protected tab{plural} excluded._"
        ));
    }
    header_lines.push(String::new());
    for (idx, tab) in shareable.iter().enumerate() {
        let title = cleaned_tab_title(&tab.title, &tab.url);
        header_lines.push(format!("{}. [{title}]({})", idx + 1, tab.url));
    }

    let mut sections: Vec<String> = vec![header_lines.join("\n")];
    for (idx, tab) in shareable.iter().enumerate() {
        let title = cleaned_tab_title(&tab.title, &tab.url);
        let redacted = redact_card_numbers(&tab.text);
        let clipped = clip_text(&redacted, per_tab_budget);
        sections.push(format!(
            "---\n## Tab {} of {count}: {title}\nURL: {}\n\n{clipped}",
            idx + 1,
            tab.url
        ));
    }

    let summary_title = if let Some(g) = clean_group {
        format!("{g} ({count} tabs)")
    } else if count == 1 {
        cleaned_tab_title(&first.title, &first.url)
    } else {
        let preview = shareable
            .iter()
            .take(2)
            .map(|t| cleaned_tab_title(&t.title, &t.url))
            .collect::<Vec<_>>()
            .join(", ");
        let extra = if count > 2 {
            format!(" +{}", count - 2)
        } else {
            String::new()
        };
        format!("{count} Tabs: {preview}{extra}")
    };

    Some(MultiTabBundleOut {
        primary_url: first.url.clone(),
        title: summary_title.chars().take(240).collect(),
        combined_text: sections.join("\n\n"),
        included_count: count,
        skipped_count: skipped,
        included_tab_ids: shareable.iter().map(|t| t.tab_id.clone()).collect(),
    })
}

// MARK: - Typed UniFFI Exports

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BrKnowledgePageInput {
    pub id: String,
    pub title: String,
    pub path: String,
    pub source: Option<String>,
    pub url: Option<String>,
    pub source_site: Option<String>,
    pub updated_at: String,
}

impl From<BrKnowledgePageInput> for KnowledgePageInput {
    fn from(v: BrKnowledgePageInput) -> Self {
        Self {
            id: v.id,
            title: v.title,
            path: v.path,
            source: v.source,
            url: v.url,
            source_site: v.source_site,
            updated_at: v.updated_at,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BrKnowledgeBacklink {
    pub id: String,
    pub title: String,
    pub path: String,
    pub raw_match_kind: i64,
    pub source_url: Option<String>,
    pub updated_at: String,
}

impl From<KnowledgeBacklinkOut> for BrKnowledgeBacklink {
    fn from(v: KnowledgeBacklinkOut) -> Self {
        Self {
            id: v.id,
            title: v.title,
            path: v.path,
            raw_match_kind: v.match_kind,
            source_url: v.source_url,
            updated_at: v.updated_at,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BrHighlightScriptItem {
    pub id: String,
    pub quote: String,
    pub prefix: String,
    pub suffix: String,
    pub color: String,
}

impl From<BrHighlightScriptItem> for HighlightScriptItem {
    fn from(v: BrHighlightScriptItem) -> Self {
        Self {
            id: v.id,
            quote: v.quote,
            prefix: v.prefix,
            suffix: v.suffix,
            color: v.color,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BrSpaceSummary {
    pub id: String,
    pub name: String,
    pub persona_id: Option<String>,
    pub default_knowledge_folder: Option<String>,
    pub first_knowledge_folder: Option<String>,
}

impl From<BrSpaceSummary> for SpaceSummaryInput {
    fn from(v: BrSpaceSummary) -> Self {
        Self {
            id: v.id,
            name: v.name,
            persona_id: v.persona_id,
            default_knowledge_folder: v.default_knowledge_folder,
            first_knowledge_folder: v.first_knowledge_folder,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BrTabGroupSpaceInput {
    pub id: String,
    pub space_id: Option<String>,
}

impl From<BrTabGroupSpaceInput> for TabGroupSpaceInput {
    fn from(v: BrTabGroupSpaceInput) -> Self {
        Self {
            id: v.id,
            space_id: v.space_id,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BrMultiTabInput {
    pub raw_tab_id: String,
    pub url: String,
    pub title: String,
    pub text: String,
    pub is_private: bool,
}

impl From<BrMultiTabInput> for MultiTabInput {
    fn from(v: BrMultiTabInput) -> Self {
        Self {
            tab_id: v.raw_tab_id,
            url: v.url,
            title: v.title,
            text: v.text,
            is_private: v.is_private,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BrMultiTabBundle {
    pub primary_url: String,
    pub title: String,
    pub combined_text: String,
    pub raw_included_count: i64,
    pub raw_skipped_count: i64,
    pub raw_included_tab_ids: Vec<String>,
}

impl From<MultiTabBundleOut> for BrMultiTabBundle {
    fn from(v: MultiTabBundleOut) -> Self {
        Self {
            primary_url: v.primary_url,
            title: v.title,
            combined_text: v.combined_text,
            raw_included_count: i64::try_from(v.included_count).unwrap_or(0),
            raw_skipped_count: i64::try_from(v.skipped_count).unwrap_or(0),
            raw_included_tab_ids: v.included_tab_ids,
        }
    }
}

#[uniffi::export]
pub fn br_synergy_canonical_page_key(raw_url: String) -> Option<String> {
    canonical_page_key(&raw_url)
}

#[uniffi::export]
pub fn br_synergy_host_key(raw_url: String) -> Option<String> {
    host_key(&raw_url)
}

#[uniffi::export]
pub fn br_synergy_matching_pages(
    url_string: String,
    pages: Vec<BrKnowledgePageInput>,
) -> Vec<BrKnowledgeBacklink> {
    let internal: Vec<KnowledgePageInput> = pages.into_iter().map(Into::into).collect();
    matching_pages(&url_string, &internal)
        .into_iter()
        .map(Into::into)
        .collect()
}

#[uniffi::export]
pub fn br_synergy_highlight_block(
    id: String,
    quote: String,
    note: Option<String>,
    color: String,
    timestamp_iso8601: String,
) -> String {
    highlight_block(&id, &quote, note.as_deref(), &color, &timestamp_iso8601)
}

#[allow(clippy::too_many_arguments)]
#[uniffi::export]
pub fn br_synergy_append_highlight_markdown(
    existing_body: Option<String>,
    page_title: String,
    page_url: String,
    id: String,
    quote: String,
    note: Option<String>,
    color: String,
    timestamp_iso8601: String,
) -> String {
    let block = highlight_block(&id, &quote, note.as_deref(), &color, &timestamp_iso8601);
    append_highlight_markdown(existing_body.as_deref(), &page_title, &page_url, &block)
}

#[uniffi::export]
pub fn br_synergy_note_body_for_clip(title: String, url: String, selection: String) -> String {
    note_body_for_clip(&title, &url, &selection)
}

#[uniffi::export]
pub fn br_synergy_extract_selection_context_js() -> String {
    EXTRACT_SELECTION_CONTEXT_JS.to_string()
}

#[uniffi::export]
pub fn br_synergy_apply_highlights_js(highlights: Vec<BrHighlightScriptItem>) -> String {
    let internal: Vec<HighlightScriptItem> = highlights.into_iter().map(Into::into).collect();
    apply_highlights_js(&internal)
}

#[uniffi::export]
pub fn br_synergy_scroll_to_highlight_js(id: String) -> String {
    scroll_to_highlight_js(&id)
}

#[uniffi::export]
pub fn br_synergy_remove_highlight_js(id: String) -> String {
    remove_highlight_js(&id)
}

#[uniffi::export]
pub fn br_synergy_resolved_space_id(
    tab_group_id: Option<String>,
    tab_groups: Vec<BrTabGroupSpaceInput>,
    profile_space_id: Option<String>,
) -> Option<String> {
    let internal: Vec<TabGroupSpaceInput> = tab_groups.into_iter().map(Into::into).collect();
    resolved_space_id(
        tab_group_id.as_deref(),
        &internal,
        profile_space_id.as_deref(),
    )
}

#[uniffi::export]
pub fn br_synergy_clip_folder(space: Option<BrSpaceSummary>) -> String {
    let internal: Option<SpaceSummaryInput> = space.map(Into::into);
    clip_folder(internal.as_ref())
}

#[uniffi::export]
pub fn br_synergy_clip_properties(
    url: String,
    title: String,
    host: String,
    space: Option<BrSpaceSummary>,
    clipped_from: String,
) -> HashMap<String, String> {
    let internal: Option<SpaceSummaryInput> = space.map(Into::into);
    clip_properties(&url, &title, &host, internal.as_ref(), &clipped_from)
        .into_iter()
        .filter_map(|(k, v)| v.as_str().map(|s| (k, s.to_string())))
        .collect()
}

#[uniffi::export]
pub fn br_synergy_default_share_target(
    space: Option<BrSpaceSummary>,
    companion_chat_id: Option<String>,
    personas: Vec<BrExtensionPersonaInput>,
) -> String {
    let internal_space: Option<SpaceSummaryInput> = space.map(Into::into);
    let internal_personas: Vec<ExtensionPersonaInput> =
        personas.into_iter().map(Into::into).collect();
    default_share_target(
        internal_space.as_ref(),
        companion_chat_id.as_deref(),
        &internal_personas,
    )
}

#[uniffi::export]
pub fn br_synergy_safe_folder_segment(raw: String) -> String {
    safe_folder_segment(&raw)
}

#[uniffi::export]
pub fn br_synergy_is_auto_follow_eligible(
    url_string: String,
    is_private: bool,
    is_companion_open: bool,
    never_share: BrNeverShareLists,
) -> bool {
    let lists: NeverShareLists = never_share.into();
    is_auto_follow_eligible(&url_string, is_private, is_companion_open, &lists)
}

#[uniffi::export]
pub fn br_synergy_build_multi_tab_bundle(
    tabs: Vec<BrMultiTabInput>,
    group_name: Option<String>,
    never_share: BrNeverShareLists,
) -> Option<BrMultiTabBundle> {
    let internal_tabs: Vec<MultiTabInput> = tabs.into_iter().map(Into::into).collect();
    let lists: NeverShareLists = never_share.into();
    build_multi_tab_bundle(&internal_tabs, group_name.as_deref(), &lists).map(Into::into)
}

#[derive(Deserialize)]
struct StringReq {
    value: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MatchingPagesReq {
    url_string: String,
    pages: Vec<KnowledgePageInput>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HighlightBlockReq {
    id: String,
    quote: String,
    note: Option<String>,
    color: String,
    timestamp_iso8601: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AppendHighlightReq {
    existing_body: Option<String>,
    page_title: String,
    page_url: String,
    id: String,
    quote: String,
    note: Option<String>,
    color: String,
    timestamp_iso8601: String,
}

#[derive(Deserialize)]
struct NoteBodyClipReq {
    title: String,
    url: String,
    selection: String,
}

#[derive(Deserialize)]
struct ApplyHighlightsReq {
    highlights: Vec<HighlightScriptItem>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResolvedSpaceReq {
    tab_group_id: Option<String>,
    tab_groups: Vec<TabGroupSpaceInput>,
    profile_space_id: Option<String>,
}

#[derive(Deserialize)]
struct ClipFolderReq {
    space: Option<SpaceSummaryInput>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClipPropsReq {
    url: String,
    title: String,
    host: String,
    space: Option<SpaceSummaryInput>,
    clipped_from: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DefaultShareTargetReq {
    space: Option<SpaceSummaryInput>,
    companion_chat_id: Option<String>,
    personas: Vec<ExtensionPersonaInput>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AutoFollowReq {
    url_string: String,
    is_private: bool,
    is_companion_open: bool,
    never_share: NeverShareLists,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BuildBundleReq {
    tabs: Vec<MultiTabInput>,
    group_name: Option<String>,
    #[serde(default)]
    never_share: NeverShareLists,
}

#[derive(Serialize)]
struct OptStringResp {
    value: Option<String>,
}

#[derive(Serialize)]
struct StringResp {
    value: String,
}

#[derive(Serialize)]
struct BoolResp {
    value: bool,
}

#[derive(Serialize)]
struct BundleResp {
    bundle: Option<MultiTabBundleOut>,
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "synergy.canonical_page_key" => {
            let req: StringReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&OptStringResp {
                value: canonical_page_key(&req.value),
            })
            .map_err(|e| e.to_string())
        }
        "synergy.host_key" => {
            let req: StringReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&OptStringResp {
                value: host_key(&req.value),
            })
            .map_err(|e| e.to_string())
        }
        "synergy.matching_pages" => {
            let req: MatchingPagesReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&matching_pages(&req.url_string, &req.pages))
                .map_err(|e| e.to_string())
        }
        "synergy.highlight_block" => {
            let req: HighlightBlockReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: highlight_block(
                    &req.id,
                    &req.quote,
                    req.note.as_deref(),
                    &req.color,
                    &req.timestamp_iso8601,
                ),
            })
            .map_err(|e| e.to_string())
        }
        "synergy.append_highlight_markdown" => {
            let req: AppendHighlightReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let block = highlight_block(
                &req.id,
                &req.quote,
                req.note.as_deref(),
                &req.color,
                &req.timestamp_iso8601,
            );
            serde_json::to_string(&StringResp {
                value: append_highlight_markdown(
                    req.existing_body.as_deref(),
                    &req.page_title,
                    &req.page_url,
                    &block,
                ),
            })
            .map_err(|e| e.to_string())
        }
        "synergy.note_body_for_clip" => {
            let req: NoteBodyClipReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: note_body_for_clip(&req.title, &req.url, &req.selection),
            })
            .map_err(|e| e.to_string())
        }
        "synergy.extract_selection_context_js" => serde_json::to_string(&StringResp {
            value: EXTRACT_SELECTION_CONTEXT_JS.to_string(),
        })
        .map_err(|e| e.to_string()),
        "synergy.apply_highlights_js" => {
            let req: ApplyHighlightsReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: apply_highlights_js(&req.highlights),
            })
            .map_err(|e| e.to_string())
        }
        "synergy.scroll_to_highlight_js" => {
            let req: StringReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: scroll_to_highlight_js(&req.value),
            })
            .map_err(|e| e.to_string())
        }
        "synergy.remove_highlight_js" => {
            let req: StringReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: remove_highlight_js(&req.value),
            })
            .map_err(|e| e.to_string())
        }
        "synergy.resolved_space_id" => {
            let req: ResolvedSpaceReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&OptStringResp {
                value: resolved_space_id(
                    req.tab_group_id.as_deref(),
                    &req.tab_groups,
                    req.profile_space_id.as_deref(),
                ),
            })
            .map_err(|e| e.to_string())
        }
        "synergy.clip_folder" => {
            let req: ClipFolderReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: clip_folder(req.space.as_ref()),
            })
            .map_err(|e| e.to_string())
        }
        "synergy.clip_properties" => {
            let req: ClipPropsReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&clip_properties(
                &req.url,
                &req.title,
                &req.host,
                req.space.as_ref(),
                &req.clipped_from,
            ))
            .map_err(|e| e.to_string())
        }
        "synergy.default_share_target" => {
            let req: DefaultShareTargetReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: default_share_target(
                    req.space.as_ref(),
                    req.companion_chat_id.as_deref(),
                    &req.personas,
                ),
            })
            .map_err(|e| e.to_string())
        }
        "synergy.safe_folder_segment" => {
            let req: StringReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: safe_folder_segment(&req.value),
            })
            .map_err(|e| e.to_string())
        }
        "synergy.is_auto_follow_eligible" => {
            let req: AutoFollowReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&BoolResp {
                value: is_auto_follow_eligible(
                    &req.url_string,
                    req.is_private,
                    req.is_companion_open,
                    &req.never_share,
                ),
            })
            .map_err(|e| e.to_string())
        }
        "synergy.build_multi_tab_bundle" => {
            let req: BuildBundleReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&BundleResp {
                bundle: build_multi_tab_bundle(
                    &req.tabs,
                    req.group_name.as_deref(),
                    &req.never_share,
                ),
            })
            .map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown synergy op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonicalizes_urls_for_backlinks() {
        let a =
            canonical_page_key("https://www.Docs.Example.com/guide/?utm_source=hn&b=2&a=1#intro");
        let b = canonical_page_key("http://docs.example.com/guide?a=1&b=2&fbclid=xyz");
        assert_eq!(a, b);
        assert_eq!(a.as_deref(), Some("https://docs.example.com/guide?a=1&b=2"));
        assert_eq!(canonical_page_key("about:blank"), None);
    }

    #[test]
    fn builds_multi_tab_bundle_and_redacts_cards() {
        let never = NeverShareLists {
            builtin: vec!["1password.com".to_string()],
            mine: vec!["bank.local".to_string()],
        };
        let tabs = vec![
            MultiTabInput {
                tab_id: "t1".to_string(),
                url: "https://example.com/a".to_string(),
                title: "Spec A".to_string(),
                text: "Card 4111-1111-1111-1111".to_string(),
                is_private: false,
            },
            MultiTabInput {
                tab_id: "t2".to_string(),
                url: "https://my.bank.local/x".to_string(),
                title: "Bank".to_string(),
                text: "Secret".to_string(),
                is_private: false,
            },
        ];
        let bundle = build_multi_tab_bundle(&tabs, Some("RFC"), &never).unwrap();
        assert_eq!(bundle.included_count, 1);
        assert_eq!(bundle.skipped_count, 1);
        assert!(!bundle.combined_text.contains("4111-1111-1111-1111"));
        assert!(bundle.combined_text.contains("[card number removed]"));
    }
}
