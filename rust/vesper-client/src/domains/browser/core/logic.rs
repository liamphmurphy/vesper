//! Browser omnibox URL resolution, page privacy & card redaction, tab list & omnibox suggestions,
//! content blocker rules, and Knowledge clip formatting (`BrowserLogic.swift`).

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::url_util::{
    is_covered, is_ipv4_literal, normalize_host, parse_url, percent_encode_query_value,
};

pub const BLOCKED_DOMAINS: &[&str] = &[
    "doubleclick.net",
    "googlesyndication.com",
    "googleadservices.com",
    "google-analytics.com",
    "googletagmanager.com",
    "adservice.google.com",
    "pagead2.googlesyndication.com",
    "adnxs.com",
    "adsrvr.org",
    "amazon-adsystem.com",
    "criteo.com",
    "criteo.net",
    "outbrain.com",
    "taboola.com",
    "pubmatic.com",
    "rubiconproject.com",
    "openx.net",
    "casalemedia.com",
    "scorecardresearch.com",
    "quantserve.com",
    "hotjar.com",
    "fullstory.com",
    "mixpanel.com",
    "segment.io",
    "segment.com",
    "amplitude.com",
    "clarity.ms",
    "bat.bing.com",
    "connect.facebook.net",
    "analytics.tiktok.com",
    "ads.linkedin.com",
    "px.ads.linkedin.com",
    "ads-twitter.com",
    "static.ads-twitter.com",
    "moatads.com",
    "doubleverify.com",
    "adsafeprotected.com",
    "zedo.com",
    "media.net",
    "sharethrough.com",
    "revcontent.com",
    "mgid.com",
    "popads.net",
    "smartadserver.com",
    "yieldmo.com",
    "33across.com",
    "indexww.com",
    "lijit.com",
    "bidswitch.net",
    "demdex.net",
    "omtrdc.net",
    "krxd.net",
    "bluekai.com",
    "rlcdn.com",
    "tapad.com",
    "chartbeat.com",
    "chartbeat.net",
    "newrelic.com",
    "bam.nr-data.net",
    "sentry-cdn.com",
];

pub fn search_url(engine: &str, query: &str) -> String {
    let q = percent_encode_query_value(query);
    match engine {
        "kagi" => format!("https://kagi.com/search?q={q}"),
        "brave" => format!("https://search.brave.com/search?q={q}"),
        "google" => format!("https://www.google.com/search?q={q}"),
        _ => format!("https://duckduckgo.com/?q={q}"),
    }
}

fn is_local_host_like(value: &str) -> bool {
    let host_part = value.split('/').next().unwrap_or(value);
    let lower = host_part.to_lowercase();
    if lower == "localhost" || lower.starts_with("localhost:") {
        return true;
    }
    if lower.starts_with("127.0.0.1") || lower.starts_with("[::1]") {
        return true;
    }
    let bare_host = host_part.split(':').next().unwrap_or(host_part);
    is_ipv4_literal(bare_host)
}

fn looks_like_domain(value: &str) -> bool {
    let authority = value
        .split('/')
        .next()
        .unwrap_or(value)
        .split('?')
        .next()
        .unwrap_or(value)
        .split('#')
        .next()
        .unwrap_or(value);
    if authority.contains('@') {
        return false;
    }
    let host = authority.split(':').next().unwrap_or(authority);
    if !host.contains('.') || host.starts_with('.') || host.ends_with('.') || host.contains("..") {
        return false;
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    let Some(tld) = labels.last() else {
        return false;
    };
    if tld.chars().count() < 2 || !tld.chars().all(|c| c.is_alphabetic()) {
        return false;
    }
    host.chars()
        .all(|c| c.is_alphanumeric() || c == '.' || c == '-')
}

pub fn resolve_url(raw: &str, search_engine: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    if let Some(scheme_pos) = trimmed.find("://") {
        let scheme = trimmed[..scheme_pos].to_lowercase();
        if (scheme == "http" || scheme == "https")
            && parse_url(trimmed).is_some_and(|u| u.is_web_url())
        {
            return Some(trimmed.to_string());
        }
        return Some(search_url(search_engine, trimmed));
    }

    let lower = trimmed.to_lowercase();
    if lower.starts_with("javascript:")
        || lower.starts_with("data:")
        || lower.starts_with("file:")
        || lower.starts_with("about:")
    {
        return Some(search_url(search_engine, trimmed));
    }

    if trimmed.chars().any(|c| c.is_whitespace()) {
        return Some(search_url(search_engine, trimmed));
    }

    if is_local_host_like(trimmed) {
        return Some(format!("http://{trimmed}"));
    }

    if looks_like_domain(trimmed) {
        let candidate = format!("https://{trimmed}");
        if parse_url(&candidate).is_some_and(|u| u.is_web_url()) {
            return Some(candidate);
        }
    }

    Some(search_url(search_engine, trimmed))
}

pub fn is_web_url(url_string: &str) -> bool {
    parse_url(url_string).is_some_and(|u| u.is_web_url())
}

pub fn display_host(url_string: &str) -> String {
    let Some(parsed) = parse_url(url_string) else {
        return String::new();
    };
    if parsed.host.is_empty() {
        return String::new();
    }
    let cleaned = if parsed.host.to_lowercase().starts_with("www.") {
        &parsed.host[4..]
    } else {
        &parsed.host
    };
    if let Some(port) = parsed.port {
        format!("{cleaned}:{port}")
    } else {
        cleaned.to_string()
    }
}

pub fn display_address(url_string: &str) -> String {
    let Some(parsed) = parse_url(url_string) else {
        return url_string.to_string();
    };
    if parsed.host.is_empty() {
        return url_string.to_string();
    }
    let clean_host = display_host(url_string);
    let mut path = parsed.path;
    // Match Swift's URL.path behavior (drops trailing slash for non-root paths).
    if path == "/" {
        path.clear();
    } else if path.len() > 1 && path.ends_with('/') {
        while path.len() > 1 && path.ends_with('/') {
            path.pop();
        }
    }
    format!("{clean_host}{path}")
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NeverShareLists {
    #[serde(default)]
    pub builtin: Vec<String>,
    #[serde(default)]
    pub mine: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageShareCheck {
    pub ok: bool,
    pub host: Option<String>,
    pub is_user_blocked: bool,
    pub reason: Option<String>,
}

pub fn shareable_page(
    url_string: &str,
    is_private: bool,
    never_share: &NeverShareLists,
) -> PageShareCheck {
    if is_private {
        return PageShareCheck {
            ok: false,
            host: None,
            is_user_blocked: false,
            reason: Some("Private tabs are never shared.".to_string()),
        };
    }
    let Some(parsed) = parse_url(url_string) else {
        return PageShareCheck {
            ok: false,
            host: None,
            is_user_blocked: false,
            reason: Some("This isn't a web page.".to_string()),
        };
    };
    if parsed.scheme != "http" && parsed.scheme != "https" {
        return PageShareCheck {
            ok: false,
            host: None,
            is_user_blocked: false,
            reason: Some("Only web pages can be shared.".to_string()),
        };
    }
    if parsed.userinfo.is_some() {
        return PageShareCheck {
            ok: false,
            host: None,
            is_user_blocked: false,
            reason: Some("Addresses with a password in them are never shared.".to_string()),
        };
    }
    let Some(host) = normalize_host(&parsed.host) else {
        return PageShareCheck {
            ok: false,
            host: None,
            is_user_blocked: false,
            reason: Some("This isn't a web page.".to_string()),
        };
    };
    if never_share.builtin.iter().any(|e| is_covered(&host, e)) {
        return PageShareCheck {
            ok: false,
            host: Some(host.clone()),
            is_user_blocked: false,
            reason: Some(format!(
                "{host} is on Vesper's never-share list (passwords, sign-in and payments)."
            )),
        };
    }
    if never_share.mine.iter().any(|e| is_covered(&host, e)) {
        return PageShareCheck {
            ok: false,
            host: Some(host.clone()),
            is_user_blocked: true,
            reason: Some(format!("You set {host} to never share.")),
        };
    }
    PageShareCheck {
        ok: true,
        host: Some(host),
        is_user_blocked: false,
        reason: None,
    }
}

pub fn same_page(a: &str, b: &str) -> bool {
    let (Some(mut pa), Some(mut pb)) = (parse_url(a), parse_url(b)) else {
        return false;
    };
    pa.fragment = None;
    pb.fragment = None;
    pa.to_url_string() == pb.to_url_string()
}

pub fn passes_luhn(digits: &str) -> bool {
    let len = digits.len();
    if !(13..=19).contains(&len) {
        return false;
    }
    let mut sum = 0u32;
    for (i, ch) in digits.chars().rev().enumerate() {
        let Some(mut d) = ch.to_digit(10) else {
            return false;
        };
        if i % 2 == 1 {
            d *= 2;
            if d > 9 {
                d -= 9;
            }
        }
        sum += d;
    }
    sum.is_multiple_of(10)
}

/// Replaces 13–19 digit sequences (with optional space or `-` separators) passing Luhn
/// with `[card number removed]`, respecting `(?<![\d-])` and `(?![\d-])` boundaries.
pub fn redact_card_numbers(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let n = chars.len();
    let mut out = String::with_capacity(text.len());
    let mut last_copied = 0usize;
    let mut i = 0usize;

    while i < n {
        let (start_byte, ch) = chars[i];
        if !ch.is_ascii_digit() {
            i += 1;
            continue;
        }
        // Negative lookbehind (?<![\d-])
        if i > 0 {
            let prev = chars[i - 1].1;
            if prev.is_ascii_digit() || prev == '-' {
                i += 1;
                continue;
            }
        }

        // Scan greedily up to 19 digits separated by at most one space or '-'
        let mut j = i + 1;
        let mut digits = String::with_capacity(19);
        digits.push(ch);
        let mut last_digit_idx = i;

        while j < n && digits.len() < 19 {
            let c = chars[j].1;
            if c.is_ascii_digit() {
                digits.push(c);
                last_digit_idx = j;
                j += 1;
            } else if (c == ' ' || c == '-') && j + 1 < n && chars[j + 1].1.is_ascii_digit() {
                digits.push(chars[j + 1].1);
                last_digit_idx = j + 1;
                j += 2;
            } else {
                break;
            }
        }

        // Negative lookahead (?![\d-])
        let next_idx = last_digit_idx + 1;
        let next_blocked = next_idx < n && {
            let nxt = chars[next_idx].1;
            nxt.is_ascii_digit() || nxt == '-'
        };

        if !next_blocked && (13..=19).contains(&digits.len()) && passes_luhn(&digits) {
            out.push_str(&text[last_copied..start_byte]);
            out.push_str("[card number removed]");
            let end_byte = if next_idx < n {
                chars[next_idx].0
            } else {
                text.len()
            };
            last_copied = end_byte;
            i = next_idx;
        } else {
            i += 1;
        }
    }

    if last_copied == 0 {
        return text.to_string();
    }
    out.push_str(&text[last_copied..]);
    out
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtensionPersonaInput {
    pub id: String,
    pub name: String,
    #[serde(default, rename = "is_default")]
    pub is_default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SiteAction {
    pub id: String,
    pub label: String,
    pub persona_id: Option<String>,
    pub prompt: String,
}

pub fn site_actions(url_string: &str, personas: &[ExtensionPersonaInput]) -> Vec<SiteAction> {
    let Some(parsed) = parse_url(url_string) else {
        return Vec::new();
    };
    if parsed.host.is_empty() {
        return Vec::new();
    }
    let lower_host = parsed.host.to_lowercase();
    let host = lower_host.strip_prefix("www.").unwrap_or(&lower_host);
    let fallback = personas.iter().find(|p| p.is_default).or(personas.first());
    let mut out = Vec::new();

    if host == "github.com" {
        let parts: Vec<&str> = parsed.path.split('/').filter(|s| !s.is_empty()).collect();
        if parts.len() >= 4
            && (parts[2] == "pull" || parts[2] == "issues")
            && parts[3].parse::<i64>().is_ok()
        {
            if parts[2] == "pull" {
                let reviewer = personas
                    .iter()
                    .find(|p| p.name.trim().to_lowercase() == "code reviewer");
                let label = match reviewer {
                    Some(r) => format!("Review with {}", r.name),
                    None => "Review this pull request".to_string(),
                };
                out.push(SiteAction {
                    id: "review-pr".to_string(),
                    label,
                    persona_id: reviewer.or(fallback).map(|p| p.id.clone()),
                    prompt: "Review this pull request: read it on GitHub, then give me your findings, most severe first.".to_string(),
                });
                out.push(SiteAction {
                    id: "ticket-from-pr".to_string(),
                    label: "Make a ticket from this".to_string(),
                    persona_id: fallback.map(|p| p.id.clone()),
                    prompt: "Make a Vesper ticket from this pull request: a clear title, what it changes and acceptance criteria. Ask me which project if it isn't clear.".to_string(),
                });
            } else {
                out.push(SiteAction {
                    id: "ticket-from-issue".to_string(),
                    label: "Make a ticket from this".to_string(),
                    persona_id: fallback.map(|p| p.id.clone()),
                    prompt: "Make a Vesper ticket from this GitHub issue: a clear title, the problem and acceptance criteria. Ask me which project if it isn't clear.".to_string(),
                });
            }
        }
    }

    let has_v_param = parsed.query.as_deref().is_some_and(|q| {
        q.split('&').any(|pair| {
            let mut it = pair.splitn(2, '=');
            let k = it.next().unwrap_or("");
            let v = it.next().unwrap_or("");
            k == "v" && !v.is_empty()
        })
    });
    let is_youtube_watch = (host == "youtube.com" || host == "m.youtube.com")
        && parsed.path == "/watch"
        && has_v_param;
    let is_youtu_be = host == "youtu.be" && parsed.path.len() > 1;
    if is_youtube_watch || is_youtu_be {
        out.push(SiteAction {
            id: "video-notes".to_string(),
            label: "Take notes on this video".to_string(),
            persona_id: fallback.map(|p| p.id.clone()),
            prompt: "Take notes on this video: read its transcript with get_video_transcript, then save the notes as a Knowledge source note for it.".to_string(),
        });
    }

    out
}

pub fn display_order_indices(pinned_flags: &[bool]) -> Vec<usize> {
    let mut pinned = Vec::new();
    let mut unpinned = Vec::new();
    for (idx, &is_pinned) in pinned_flags.iter().enumerate() {
        if is_pinned {
            pinned.push(idx);
        } else {
            unpinned.push(idx);
        }
    }
    pinned.extend(unpinned);
    pinned
}

pub fn index_for_numbered_shortcut(number: i64, count: i64) -> Option<i64> {
    if count <= 0 || !(1..=9).contains(&number) {
        return None;
    }
    if number == 9 {
        return Some(count - 1);
    }
    let idx = number - 1;
    if idx < count { Some(idx) } else { None }
}

pub fn next_index(current: Option<i64>, count: i64) -> Option<i64> {
    if count <= 0 {
        return None;
    }
    match current {
        Some(c) if (0..count).contains(&c) => Some((c + 1) % count),
        _ => Some(0),
    }
}

pub fn previous_index(current: Option<i64>, count: i64) -> Option<i64> {
    if count <= 0 {
        return None;
    }
    match current {
        Some(c) if (0..count).contains(&c) => Some((c - 1 + count) % count),
        _ => Some(count - 1),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntryWire {
    pub id: String,
    pub url: String,
    pub title: String,
    pub visited_at: f64,
    pub visit_count: i64,
}

pub fn record_visit(
    url: &str,
    title: &str,
    visited_at: f64,
    new_id: &str,
    history: &[HistoryEntryWire],
    limit: usize,
) -> Vec<HistoryEntryWire> {
    if !is_web_url(url) {
        return history.to_vec();
    }
    let cleaned_title = title.trim();
    let final_title = if cleaned_title.is_empty() {
        display_host(url)
    } else {
        cleaned_title.to_string()
    };

    let mut updated = history.to_vec();
    if let Some(idx) = updated.iter().position(|e| e.url == url) {
        let mut existing = updated.remove(idx);
        existing.title = final_title;
        existing.visited_at = visited_at;
        existing.visit_count += 1;
        updated.insert(0, existing);
    } else {
        updated.insert(
            0,
            HistoryEntryWire {
                id: new_id.to_string(),
                url: url.to_string(),
                title: final_title,
                visited_at,
                visit_count: 1,
            },
        );
    }
    if updated.len() > limit {
        updated.truncate(limit);
    }
    updated
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SuggestionTabWire {
    pub id: String,
    pub url: String,
    pub title: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SuggestionBookmarkWire {
    pub id: String,
    pub url: String,
    pub title: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SuggestionSavedLinkWire {
    pub id: String,
    pub title: String,
    pub url: String,
    pub site: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SuggestionHistoryWire {
    pub id: String,
    pub url: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OmniboxSuggestion {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub url: String,
    pub subtitle: String,
    pub tab_id: Option<String>,
}

pub fn suggestions(
    query: &str,
    open_tabs: &[SuggestionTabWire],
    bookmarks: &[SuggestionBookmarkWire],
    saved_links: &[SuggestionSavedLinkWire],
    history: &[SuggestionHistoryWire],
    limit: usize,
) -> Vec<OmniboxSuggestion> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() || limit == 0 {
        return Vec::new();
    }

    let mut results = Vec::new();
    let mut seen_urls = HashSet::new();

    let matches = |title: &str, url: &str| -> bool {
        title.to_lowercase().contains(&needle) || url.to_lowercase().contains(&needle)
    };

    for tab in open_tabs {
        if !tab.url.is_empty() && matches(&tab.title, &tab.url) {
            let host = display_host(&tab.url);
            results.push(OmniboxSuggestion {
                id: format!("tab:{}", tab.id),
                kind: "openTab".to_string(),
                title: if tab.title.is_empty() {
                    host.clone()
                } else {
                    tab.title.clone()
                },
                url: tab.url.clone(),
                subtitle: format!("Switch to tab · {host}"),
                tab_id: Some(tab.id.clone()),
            });
            seen_urls.insert(tab.url.clone());
            if results.len() >= limit {
                return results;
            }
        }
    }

    for bm in bookmarks {
        if !seen_urls.contains(&bm.url) && matches(&bm.title, &bm.url) {
            let host = display_host(&bm.url);
            results.push(OmniboxSuggestion {
                id: format!("bm:{}", bm.id),
                kind: "bookmark".to_string(),
                title: bm.title.clone(),
                url: bm.url.clone(),
                subtitle: format!("Bookmark · {host}"),
                tab_id: None,
            });
            seen_urls.insert(bm.url.clone());
            if results.len() >= limit {
                return results;
            }
        }
    }

    for link in saved_links {
        if !seen_urls.contains(&link.url) && matches(&link.title, &link.url) {
            let host = match link.site.as_deref() {
                Some(s) if !s.is_empty() => s.to_string(),
                _ => display_host(&link.url),
            };
            results.push(OmniboxSuggestion {
                id: format!("saved:{}", link.id),
                kind: "savedLink".to_string(),
                title: link.title.clone(),
                url: link.url.clone(),
                subtitle: format!("Saved link · {host}"),
                tab_id: None,
            });
            seen_urls.insert(link.url.clone());
            if results.len() >= limit {
                return results;
            }
        }
    }

    for entry in history {
        if !seen_urls.contains(&entry.url) && matches(&entry.title, &entry.url) {
            let host = display_host(&entry.url);
            results.push(OmniboxSuggestion {
                id: format!("hist:{}", entry.id),
                kind: "history".to_string(),
                title: entry.title.clone(),
                url: entry.url.clone(),
                subtitle: host,
                tab_id: None,
            });
            seen_urls.insert(entry.url.clone());
            if results.len() >= limit {
                return results;
            }
        }
    }

    results
}

pub fn content_blocker_rule_list_json(disabled_hosts: &[String]) -> String {
    let escaped_hosts = BLOCKED_DOMAINS
        .iter()
        .map(|d| d.replace('.', "\\."))
        .collect::<Vec<_>>()
        .join("|");
    let url_filter = format!("^https?://([^/]+\\.)?({escaped_hosts})([/:?]|$)");

    let mut trigger = Map::new();
    trigger.insert(
        "load-type".to_string(),
        Value::Array(vec![Value::String("third-party".to_string())]),
    );
    let normalized_exclusions: Vec<Value> = disabled_hosts
        .iter()
        .filter_map(|h| normalize_host(h))
        .map(|h| Value::String(format!("*{h}")))
        .collect();
    if !normalized_exclusions.is_empty() {
        trigger.insert(
            "unless-domain".to_string(),
            Value::Array(normalized_exclusions),
        );
    }
    trigger.insert("url-filter".to_string(), Value::String(url_filter));

    let mut action = Map::new();
    action.insert("type".to_string(), Value::String("block".to_string()));

    let mut rule = Map::new();
    rule.insert("action".to_string(), Value::Object(action));
    rule.insert("trigger".to_string(), Value::Object(trigger));

    serde_json::to_string(&Value::Array(vec![Value::Object(rule)]))
        .unwrap_or_else(|_| "[]".to_string())
}

pub fn is_ad_block_active(
    global_enabled: bool,
    host: Option<&str>,
    disabled_hosts: &[String],
) -> bool {
    if !global_enabled {
        return false;
    }
    let Some(raw_host) = host else {
        return true;
    };
    let Some(normalized) = normalize_host(raw_host) else {
        return true;
    };
    !disabled_hosts.iter().any(|e| is_covered(&normalized, e))
}

pub fn screenshot_note_body(
    title: &str,
    url: &str,
    asset_ref: &str,
    caption: Option<&str>,
) -> String {
    let clean_title = title.trim();
    let mut lines: Vec<String> = Vec::new();
    if !clean_title.is_empty() {
        lines.push(format!("Captured from [{clean_title}]({url})"));
    } else if !url.is_empty() {
        lines.push(format!("Captured from <{url}>"));
    }
    if let Some(cap) = caption {
        let trimmed = cap.trim();
        if !trimmed.is_empty() {
            lines.push(String::new());
            lines.push(trimmed.to_string());
        }
    }
    lines.push(String::new());
    lines.push(format!("![[{asset_ref}]]"));
    lines.join("\n")
}

pub fn markdown_quote(selection: &str, title: &str, url: &str) -> String {
    let trimmed = selection.trim();
    let label = if title.trim().is_empty() {
        display_host(url)
    } else {
        title.trim().to_string()
    };
    if trimmed.is_empty() {
        return format!("[{label}]({url})");
    }
    let normalized = trimmed.replace("\r\n", "\n").replace('\r', "\n");
    let quoted = normalized
        .split('\n')
        .map(|line| format!("> {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    format!("{quoted}\n\n— [{label}]({url})")
}

// MARK: - Typed UniFFI Exports

#[derive(Debug, Clone, Default, PartialEq, Eq, uniffi::Record)]
pub struct BrNeverShareLists {
    pub builtin: Vec<String>,
    pub mine: Vec<String>,
}

impl From<BrNeverShareLists> for NeverShareLists {
    fn from(v: BrNeverShareLists) -> Self {
        Self {
            builtin: v.builtin,
            mine: v.mine,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BrPageShareCheck {
    pub ok: bool,
    pub host: Option<String>,
    pub is_user_blocked: bool,
    pub reason: Option<String>,
}

impl From<PageShareCheck> for BrPageShareCheck {
    fn from(v: PageShareCheck) -> Self {
        Self {
            ok: v.ok,
            host: v.host,
            is_user_blocked: v.is_user_blocked,
            reason: v.reason,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BrSiteAction {
    pub id: String,
    pub label: String,
    pub persona_id: Option<String>,
    pub prompt: String,
}

impl From<SiteAction> for BrSiteAction {
    fn from(v: SiteAction) -> Self {
        Self {
            id: v.id,
            label: v.label,
            persona_id: v.persona_id,
            prompt: v.prompt,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BrExtensionPersonaInput {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

impl From<BrExtensionPersonaInput> for ExtensionPersonaInput {
    fn from(v: BrExtensionPersonaInput) -> Self {
        Self {
            id: v.id,
            name: v.name,
            is_default: v.is_default,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum BrOmniboxSuggestionKind {
    OpenTab,
    Bookmark,
    SavedLink,
    History,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BrOmniboxSuggestion {
    pub id: String,
    pub kind: BrOmniboxSuggestionKind,
    pub title: String,
    pub url: String,
    pub subtitle: String,
    pub raw_tab_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct BrHistoryEntryWire {
    pub id: String,
    pub url: String,
    pub title: String,
    pub visited_at: f64,
    pub visit_count: i64,
}

impl From<BrHistoryEntryWire> for HistoryEntryWire {
    fn from(v: BrHistoryEntryWire) -> Self {
        Self {
            id: v.id,
            url: v.url,
            title: v.title,
            visited_at: v.visited_at,
            visit_count: v.visit_count,
        }
    }
}

impl From<HistoryEntryWire> for BrHistoryEntryWire {
    fn from(v: HistoryEntryWire) -> Self {
        Self {
            id: v.id,
            url: v.url,
            title: v.title,
            visited_at: v.visited_at,
            visit_count: v.visit_count,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct BrSuggestionItemInput {
    pub id: String,
    pub url: String,
    pub title: String,
    pub site: Option<String>,
}

#[uniffi::export]
pub fn br_logic_resolve_url(raw: String, search_engine: String) -> Option<String> {
    resolve_url(&raw, &search_engine)
}

#[uniffi::export]
pub fn br_logic_is_web_url(url: String) -> bool {
    is_web_url(&url)
}

#[uniffi::export]
pub fn br_logic_display_host(url_string: String) -> String {
    display_host(&url_string)
}

#[uniffi::export]
pub fn br_logic_display_address(url_string: String) -> String {
    display_address(&url_string)
}

#[uniffi::export]
pub fn br_logic_normalize_host(raw: String) -> Option<String> {
    normalize_host(&raw)
}

#[uniffi::export]
pub fn br_logic_is_covered(host: String, entry: String) -> bool {
    is_covered(&host, &entry)
}

#[uniffi::export]
pub fn br_logic_shareable_page(
    url: String,
    is_private: bool,
    never_share: BrNeverShareLists,
) -> BrPageShareCheck {
    let lists: NeverShareLists = never_share.into();
    shareable_page(&url, is_private, &lists).into()
}

#[uniffi::export]
pub fn br_logic_same_page(a: String, b: String) -> bool {
    same_page(&a, &b)
}

#[uniffi::export]
pub fn br_logic_redact_card_numbers(text: String) -> String {
    redact_card_numbers(&text)
}

#[uniffi::export]
pub fn br_logic_passes_luhn(digits: String) -> bool {
    passes_luhn(&digits)
}

#[uniffi::export]
pub fn br_logic_site_actions(
    url: String,
    personas: Vec<BrExtensionPersonaInput>,
) -> Vec<BrSiteAction> {
    let internal: Vec<ExtensionPersonaInput> = personas.into_iter().map(Into::into).collect();
    site_actions(&url, &internal)
        .into_iter()
        .map(Into::into)
        .collect()
}

#[uniffi::export]
pub fn br_logic_tab_display_order(pinned_flags: Vec<bool>) -> Vec<i64> {
    display_order_indices(&pinned_flags)
        .into_iter()
        .map(|i| i64::try_from(i).unwrap_or(0))
        .collect()
}

#[uniffi::export]
pub fn br_logic_index_for_numbered_shortcut(number: i64, count: i64) -> Option<i64> {
    index_for_numbered_shortcut(number, count)
}

#[uniffi::export]
pub fn br_logic_next_index(current: Option<i64>, count: i64) -> Option<i64> {
    next_index(current, count)
}

#[uniffi::export]
pub fn br_logic_previous_index(current: Option<i64>, count: i64) -> Option<i64> {
    previous_index(current, count)
}

#[uniffi::export]
pub fn br_logic_record_visit(
    url: String,
    title: String,
    visited_at: f64,
    new_id: String,
    history: Vec<BrHistoryEntryWire>,
    limit: i64,
) -> Vec<BrHistoryEntryWire> {
    let internal: Vec<HistoryEntryWire> = history.into_iter().map(Into::into).collect();
    let lim = usize::try_from(limit).unwrap_or(500);
    record_visit(&url, &title, visited_at, &new_id, &internal, lim)
        .into_iter()
        .map(Into::into)
        .collect()
}

#[uniffi::export]
pub fn br_logic_suggestions(
    query: String,
    open_tabs: Vec<BrSuggestionItemInput>,
    bookmarks: Vec<BrSuggestionItemInput>,
    saved_links: Vec<BrSuggestionItemInput>,
    history: Vec<BrSuggestionItemInput>,
    limit: i64,
) -> Vec<BrOmniboxSuggestion> {
    let tabs: Vec<SuggestionTabWire> = open_tabs
        .into_iter()
        .map(|t| SuggestionTabWire {
            id: t.id,
            url: t.url,
            title: t.title,
        })
        .collect();
    let bms: Vec<SuggestionBookmarkWire> = bookmarks
        .into_iter()
        .map(|b| SuggestionBookmarkWire {
            id: b.id,
            url: b.url,
            title: b.title,
        })
        .collect();
    let saved: Vec<SuggestionSavedLinkWire> = saved_links
        .into_iter()
        .map(|s| SuggestionSavedLinkWire {
            id: s.id,
            title: s.title,
            url: s.url,
            site: s.site,
        })
        .collect();
    let hist: Vec<SuggestionHistoryWire> = history
        .into_iter()
        .map(|h| SuggestionHistoryWire {
            id: h.id,
            url: h.url,
            title: h.title,
        })
        .collect();
    let lim = usize::try_from(limit).unwrap_or(8);
    suggestions(&query, &tabs, &bms, &saved, &hist, lim)
        .into_iter()
        .filter_map(|s| {
            let kind = match s.kind.as_str() {
                "openTab" => BrOmniboxSuggestionKind::OpenTab,
                "bookmark" => BrOmniboxSuggestionKind::Bookmark,
                "savedLink" => BrOmniboxSuggestionKind::SavedLink,
                "history" => BrOmniboxSuggestionKind::History,
                _ => return None,
            };
            Some(BrOmniboxSuggestion {
                id: s.id,
                kind,
                title: s.title,
                url: s.url,
                subtitle: s.subtitle,
                raw_tab_id: s.tab_id,
            })
        })
        .collect()
}

#[uniffi::export]
pub fn br_logic_content_blocker_rule_list_json(disabled_hosts: Vec<String>) -> String {
    content_blocker_rule_list_json(&disabled_hosts)
}

#[uniffi::export]
pub fn br_logic_is_ad_block_active(
    global_enabled: bool,
    host: Option<String>,
    disabled_hosts: Vec<String>,
) -> bool {
    is_ad_block_active(global_enabled, host.as_deref(), &disabled_hosts)
}

#[uniffi::export]
pub fn br_logic_screenshot_note_body(
    title: String,
    url: String,
    asset_ref: String,
    caption: Option<String>,
) -> String {
    screenshot_note_body(&title, &url, &asset_ref, caption.as_deref())
}

#[uniffi::export]
pub fn br_logic_markdown_quote(selection: String, title: String, url: String) -> String {
    markdown_quote(&selection, &title, &url)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResolveUrlReq {
    raw: String,
    search_engine: String,
}

#[derive(Deserialize)]
struct StringReq {
    value: String,
}

#[derive(Deserialize)]
struct TwoStringsReq {
    a: String,
    b: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ShareablePageReq {
    url: String,
    is_private: bool,
    never_share: NeverShareLists,
}

#[derive(Deserialize)]
struct SiteActionsReq {
    url: String,
    personas: Vec<ExtensionPersonaInput>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DisplayOrderReq {
    pinned_flags: Vec<bool>,
}

#[derive(Deserialize)]
struct ShortcutReq {
    number: i64,
    count: i64,
}

#[derive(Deserialize)]
struct StepIndexReq {
    current: Option<i64>,
    count: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecordVisitReq {
    url: String,
    title: String,
    visited_at: f64,
    new_id: String,
    history: Vec<HistoryEntryWire>,
    limit: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SuggestionsReq {
    query: String,
    open_tabs: Vec<SuggestionTabWire>,
    bookmarks: Vec<SuggestionBookmarkWire>,
    saved_links: Vec<SuggestionSavedLinkWire>,
    history: Vec<SuggestionHistoryWire>,
    limit: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DisabledHostsReq {
    disabled_hosts: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AdBlockActiveReq {
    global_enabled: bool,
    host: Option<String>,
    disabled_hosts: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ScreenshotNoteReq {
    title: String,
    url: String,
    asset_ref: String,
    caption: Option<String>,
}

#[derive(Deserialize)]
struct MarkdownQuoteReq {
    selection: String,
    title: String,
    url: String,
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
struct OptIntResp {
    value: Option<i64>,
}

#[derive(Serialize)]
struct IndicesResp {
    indices: Vec<usize>,
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "logic.resolve_url" => {
            let req: ResolveUrlReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&OptStringResp {
                value: resolve_url(&req.raw, &req.search_engine),
            })
            .map_err(|e| e.to_string())
        }
        "logic.is_web_url" => {
            let req: StringReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&BoolResp {
                value: is_web_url(&req.value),
            })
            .map_err(|e| e.to_string())
        }
        "logic.display_host" => {
            let req: StringReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: display_host(&req.value),
            })
            .map_err(|e| e.to_string())
        }
        "logic.display_address" => {
            let req: StringReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: display_address(&req.value),
            })
            .map_err(|e| e.to_string())
        }
        "logic.normalize_host" => {
            let req: StringReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&OptStringResp {
                value: normalize_host(&req.value),
            })
            .map_err(|e| e.to_string())
        }
        "logic.is_covered" => {
            let req: TwoStringsReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&BoolResp {
                value: is_covered(&req.a, &req.b),
            })
            .map_err(|e| e.to_string())
        }
        "logic.shareable_page" => {
            let req: ShareablePageReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&shareable_page(&req.url, req.is_private, &req.never_share))
                .map_err(|e| e.to_string())
        }
        "logic.same_page" => {
            let req: TwoStringsReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&BoolResp {
                value: same_page(&req.a, &req.b),
            })
            .map_err(|e| e.to_string())
        }
        "logic.redact_card_numbers" => {
            let req: StringReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: redact_card_numbers(&req.value),
            })
            .map_err(|e| e.to_string())
        }
        "logic.passes_luhn" => {
            let req: StringReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&BoolResp {
                value: passes_luhn(&req.value),
            })
            .map_err(|e| e.to_string())
        }
        "logic.site_actions" => {
            let req: SiteActionsReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&site_actions(&req.url, &req.personas)).map_err(|e| e.to_string())
        }
        "logic.tab_display_order" => {
            let req: DisplayOrderReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&IndicesResp {
                indices: display_order_indices(&req.pinned_flags),
            })
            .map_err(|e| e.to_string())
        }
        "logic.index_for_numbered_shortcut" => {
            let req: ShortcutReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&OptIntResp {
                value: index_for_numbered_shortcut(req.number, req.count),
            })
            .map_err(|e| e.to_string())
        }
        "logic.next_index" => {
            let req: StepIndexReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&OptIntResp {
                value: next_index(req.current, req.count),
            })
            .map_err(|e| e.to_string())
        }
        "logic.previous_index" => {
            let req: StepIndexReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&OptIntResp {
                value: previous_index(req.current, req.count),
            })
            .map_err(|e| e.to_string())
        }
        "logic.record_visit" => {
            let req: RecordVisitReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&record_visit(
                &req.url,
                &req.title,
                req.visited_at,
                &req.new_id,
                &req.history,
                req.limit,
            ))
            .map_err(|e| e.to_string())
        }
        "logic.suggestions" => {
            let req: SuggestionsReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&suggestions(
                &req.query,
                &req.open_tabs,
                &req.bookmarks,
                &req.saved_links,
                &req.history,
                req.limit,
            ))
            .map_err(|e| e.to_string())
        }
        "logic.content_blocker_rule_list_json" => {
            let req: DisabledHostsReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: content_blocker_rule_list_json(&req.disabled_hosts),
            })
            .map_err(|e| e.to_string())
        }
        "logic.is_ad_block_active" => {
            let req: AdBlockActiveReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&BoolResp {
                value: is_ad_block_active(
                    req.global_enabled,
                    req.host.as_deref(),
                    &req.disabled_hosts,
                ),
            })
            .map_err(|e| e.to_string())
        }
        "logic.screenshot_note_body" => {
            let req: ScreenshotNoteReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: screenshot_note_body(
                    &req.title,
                    &req.url,
                    &req.asset_ref,
                    req.caption.as_deref(),
                ),
            })
            .map_err(|e| e.to_string())
        }
        "logic.markdown_quote" => {
            let req: MarkdownQuoteReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: markdown_quote(&req.selection, &req.title, &req.url),
            })
            .map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown logic op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_urls_and_blocks_dangerous_schemes() {
        assert_eq!(
            resolve_url("github.com/liamphmurphy/vesper", "duckduckgo").as_deref(),
            Some("https://github.com/liamphmurphy/vesper")
        );
        assert_eq!(
            resolve_url("localhost:3000/api", "duckduckgo").as_deref(),
            Some("http://localhost:3000/api")
        );
        assert_eq!(
            resolve_url("swift wkwebview snapshot", "duckduckgo").as_deref(),
            Some("https://duckduckgo.com/?q=swift%20wkwebview%20snapshot")
        );
        assert_eq!(
            resolve_url("vesper", "kagi").as_deref(),
            Some("https://kagi.com/search?q=vesper")
        );
        assert_eq!(resolve_url("   \n\t ", "duckduckgo"), None);
        assert!(
            resolve_url("javascript:alert(1)", "duckduckgo")
                .unwrap()
                .starts_with("https://duckduckgo.com/")
        );
    }

    #[test]
    fn display_host_and_address_match_swift() {
        assert_eq!(display_host("https://www.github.com/a/b"), "github.com");
        assert_eq!(
            display_host("http://localhost:8080/health"),
            "localhost:8080"
        );
        assert_eq!(display_address("https://www.example.com/"), "example.com");
        assert_eq!(
            display_address("https://docs.swift.org/swift-book/"),
            "docs.swift.org/swift-book"
        );
    }

    #[test]
    fn redacts_luhn_cards_only() {
        let input = "Pay 4111 1111 1111 1111 or ref 1234567890123456.";
        assert_eq!(
            redact_card_numbers(input),
            "Pay [card number removed] or ref 1234567890123456."
        );
    }

    #[test]
    fn content_blocker_and_markdown_quote() {
        let json = content_blocker_rule_list_json(&["www.Example.com".to_string()]);
        let parsed: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed[0]["trigger"]["unless-domain"][0], "*example.com");

        assert_eq!(
            markdown_quote("Line 1\nLine 2", "Docs", "https://example.com"),
            "> Line 1\n> Line 2\n\n— [Docs](https://example.com)"
        );
    }
}
