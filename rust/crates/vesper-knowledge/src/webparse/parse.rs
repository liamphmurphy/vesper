//! SSRF-safe fetch and structured parsing for JSON, RSS/Atom feeds, CSV, HTML,
//! and plain text, ported from `server/internal/webparse/parse.go`.

use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use futures_util::StreamExt;
use quick_xml::Reader;
use quick_xml::events::Event;
use reqwest::header::{ACCEPT, CONTENT_TYPE, LOCATION, USER_AGENT};
use scraper::{Html, Node};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use url::Url;
use vesper_core::httpclient::{Blocked, SafeClientOptions, SafeHttpError, safe_client};

use super::query::{QueryOptions, filter_and_project, eval_path, parse_time_str};
use super::{WebParseError, invalid};

const FETCH_TIMEOUT: Duration = Duration::from_secs(25);
const MAX_REDIRECTS: usize = 5;
const MAX_RESPONSE_BYTES: usize = 5 << 20; // 5 MB raw download bound
pub const DEFAULT_MAX_CHARS: usize = 12_000;
pub const MAX_MAX_CHARS: usize = 40_000;
const MAX_HTML_LINKS: usize = 100;
const MAX_HTML_HEADINGS: usize = 60;
const MAX_HTML_TABLES: usize = 10;
const MAX_TABLE_ROWS: usize = 100;

/// Configures a single server-side fetch and parse operation.
#[derive(Debug, Clone, Default)]
pub struct FetchOptions {
    pub url: String,
    /// `auto | json | html | feed | csv | text`
    pub format: String,
    pub items_path: String,
    pub query: QueryOptions,
    pub max_chars: isize,
    pub include_links: bool,
    /// Tests only: allows `http://` URLs and redirects.
    pub allow_insecure: bool,
    /// Tests only: allows loopback/private IP addresses.
    pub allow_local: bool,
}

/// A resolved anchor extracted from an HTML page.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Link {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    pub url: String,
}

/// A parsed HTML table.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Table {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// Structured response returned by [`fetch_and_parse`].
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ParseResult {
    pub url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub final_url: String,
    pub status: u16,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub content_type: String,
    pub format: String,
    pub untrusted: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub body_truncated: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub canonical_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub published_at: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub open_graph: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub headings: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tables: Vec<Table>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<Link>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub json_ld: Vec<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<Vec<Value>>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub total_items: usize,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub matched_items: usize,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub returned_items: usize,
    #[serde(default, skip_serializing_if = "is_false")]
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub top_level_keys: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub hint: String,
}

/// Performs an SSRF-safe GET request to `opts.url` and parses the body
/// according to `opts.format` (or content auto-detection).
pub async fn fetch_and_parse(opts: &FetchOptions) -> Result<ParseResult, WebParseError> {
    let mut format = opts.format.trim().to_ascii_lowercase();
    if format.is_empty() {
        format = "auto".to_string();
    }
    match format.as_str() {
        "auto" | "json" | "html" | "feed" | "csv" | "text" => {}
        _ => {
            return Err(invalid(
                "format",
                "must be auto, json, html, feed, csv, or text",
            ));
        }
    }

    if opts.max_chars < 0 || (opts.max_chars as usize) > MAX_MAX_CHARS {
        return Err(invalid(
            "max_chars",
            format!("must be between 1 and {MAX_MAX_CHARS}"),
        ));
    }
    let max_chars = if opts.max_chars == 0 {
        DEFAULT_MAX_CHARS
    } else {
        opts.max_chars as usize
    };

    let parsed_url = Url::parse(&opts.url).map_err(|e| WebParseError::Http(e.to_string()))?;

    let client = safe_client(SafeClientOptions {
        allow_local: opts.allow_local,
        timeout: Some(FETCH_TIMEOUT),
        max_redirects: MAX_REDIRECTS,
        https_only_redirects: !opts.allow_insecure,
        ..Default::default()
    })
    .map_err(map_http_err)?;

    let mut req = reqwest::Request::new(reqwest::Method::GET, parsed_url);
    req.headers_mut().insert(
        USER_AGENT,
        reqwest::header::HeaderValue::from_static("Vesper/1.0"),
    );
    req.headers_mut().insert(
        ACCEPT,
        reqwest::header::HeaderValue::from_static(
            "application/json, application/rss+xml, application/atom+xml, text/html, text/csv, text/plain;q=0.8, */*;q=0.5",
        ),
    );

    let resp = client.execute(req).await.map_err(map_http_err)?;

    // When https_only_redirects stopped a downgrade redirect, surface it as Blocked
    // matching Go's CheckRedirect error.
    if !opts.allow_insecure && resp.status().is_redirection() {
        if let Some(loc) = resp.headers().get(LOCATION).and_then(|v| v.to_str().ok())
            && let Ok(target) = resp.url().join(loc)
            && target.scheme() != "https"
        {
            return Err(WebParseError::Blocked(Blocked {
                reason: "redirect target must use https".to_string(),
            }));
        }
    }

    let status = resp.status().as_u16();
    let content_type = resp
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let final_url = resp.url().to_string();

    let (raw, body_truncated) = read_bounded_body(resp, MAX_RESPONSE_BYTES).await?;

    let mut out = ParseResult {
        url: opts.url.clone(),
        status,
        content_type: content_type.clone(),
        untrusted: true,
        body_truncated,
        ..Default::default()
    };
    if final_url != opts.url {
        out.final_url = final_url.clone();
    }

    if !(200..300).contains(&status) {
        out.format = "text".to_string();
        let (text, truncated) = clip_text(&String::from_utf8_lossy(&raw), max_chars.min(4000));
        out.text = text;
        out.truncated = truncated;
        return Ok(out);
    }

    let detected = if format == "auto" {
        detect_format(&content_type, &raw).to_string()
    } else {
        format
    };
    out.format = detected.clone();

    match detected.as_str() {
        "json" => parse_json_result(out, &raw, opts, max_chars),
        "feed" => parse_feed_result(out, &raw, opts, max_chars),
        "csv" => parse_csv_result(out, &raw, opts),
        "html" => parse_html_result(out, &raw, &final_url, opts, max_chars),
        _ => {
            let (text, truncated) = clip_text(&String::from_utf8_lossy(&raw), max_chars);
            out.text = text;
            out.truncated = truncated;
            Ok(out)
        }
    }
}

fn map_http_err(err: SafeHttpError) -> WebParseError {
    match err {
        SafeHttpError::Blocked(b) => WebParseError::Blocked(b),
        SafeHttpError::Timeout(d) => WebParseError::Timeout(d),
        other => WebParseError::Http(other.to_string()),
    }
}

async fn read_bounded_body(
    resp: reqwest::Response,
    max_bytes: usize,
) -> Result<(Vec<u8>, bool), WebParseError> {
    let mut stream = resp.bytes_stream();
    let mut buf = Vec::new();
    let mut truncated = false;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| WebParseError::Http(format!("reading response: {e}")))?;
        let remaining = max_bytes.saturating_sub(buf.len());
        if chunk.len() > remaining {
            buf.extend_from_slice(&chunk[..remaining]);
            truncated = true;
            break;
        }
        buf.extend_from_slice(&chunk);
    }
    Ok((buf, truncated))
}

pub fn detect_format(content_type: &str, raw: &[u8]) -> &'static str {
    let media_type = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let trimmed = trim_ascii_bytes(raw);

    if media_type == "application/json" || media_type.ends_with("+json") {
        return "json";
    }
    if media_type == "application/rss+xml" || media_type == "application/atom+xml" {
        return "feed";
    }
    if media_type == "text/csv" || media_type == "application/csv" {
        return "csv";
    }
    if media_type == "text/html" || media_type == "application/xhtml+xml" {
        return "html";
    }
    if media_type == "application/xml" || media_type == "text/xml" {
        if looks_like_feed(trimmed) {
            return "feed";
        }
        return "text";
    }

    if !trimmed.is_empty()
        && (trimmed[0] == b'{' || trimmed[0] == b'[')
        && serde_json::from_slice::<serde::de::IgnoredAny>(trimmed).is_ok()
    {
        return "json";
    }
    if looks_like_feed(trimmed) {
        return "feed";
    }
    let head_len = trimmed.len().min(256);
    let lower_head = String::from_utf8_lossy(&trimmed[..head_len]).to_ascii_lowercase();
    if lower_head.contains("<!doctype html") || lower_head.contains("<html") {
        return "html";
    }
    "text"
}

fn trim_ascii_bytes(mut b: &[u8]) -> &[u8] {
    while let Some(first) = b.first() {
        if first.is_ascii_whitespace() {
            b = &b[1..];
        } else {
            break;
        }
    }
    while let Some(last) = b.last() {
        if last.is_ascii_whitespace() {
            b = &b[..b.len() - 1];
        } else {
            break;
        }
    }
    b
}

fn looks_like_feed(trimmed: &[u8]) -> bool {
    let head_len = trimmed.len().min(512);
    let head = String::from_utf8_lossy(&trimmed[..head_len]).to_ascii_lowercase();
    head.contains("<rss") || head.contains("<feed") || head.contains("<rdf:rdf")
}

fn parse_json_result(
    mut out: ParseResult,
    raw: &[u8],
    opts: &FetchOptions,
    max_chars: usize,
) -> Result<ParseResult, WebParseError> {
    let parsed: Value = match serde_json::from_slice(raw) {
        Ok(v) => v,
        Err(e) => {
            if out.body_truncated {
                return Err(WebParseError::Parse(format!(
                    "JSON response exceeded {MAX_RESPONSE_BYTES} bytes and was truncated before parsing"
                )));
            }
            return Err(WebParseError::Parse(format!("invalid JSON response: {e}")));
        }
    };

    let items_path = opts.items_path.trim();
    let target = if items_path.is_empty() {
        parsed.clone()
    } else {
        eval_path(&parsed, items_path)
    };

    if let Value::Array(arr) = target {
        let res = filter_and_project(&arr, &opts.query)?;
        out.items = Some(res.items);
        out.total_items = res.total_items;
        out.matched_items = res.matched_items;
        out.returned_items = res.returned_items;
        out.truncated = res.truncated;
        return Ok(out);
    }

    if !items_path.is_empty() {
        if target.is_null() {
            out.items = Some(Vec::new());
            if let Value::Object(m) = &parsed {
                out.top_level_keys = sorted_keys(m);
                out.hint = format!(
                    "items_path {items_path:?} matched nothing; available top-level keys: {}",
                    out.top_level_keys.join(", ")
                );
            }
            return Ok(out);
        }
        if !opts.query.fields.is_empty() {
            let res = filter_and_project(&[target], &opts.query)?;
            out.items = Some(res.items);
            out.total_items = res.total_items;
            out.matched_items = res.matched_items;
            out.returned_items = res.returned_items;
            return Ok(out);
        }
        out.data = Some(target);
        return Ok(bound_data_field(out, max_chars));
    }

    if let Value::Object(m) = &parsed {
        out.top_level_keys = sorted_keys(m);
        if !opts.query.fields.is_empty()
            || !opts.query.where_filters.is_empty()
            || !opts.query.since.is_empty()
        {
            let arr_keys: Vec<&String> = out
                .top_level_keys
                .iter()
                .filter(|k| m.get(*k).is_some_and(Value::is_array))
                .collect();
            if arr_keys.len() == 1
                && let Some(Value::Array(arr)) = m.get(arr_keys[0])
            {
                let res = filter_and_project(arr, &opts.query)?;
                out.items = Some(res.items);
                out.total_items = res.total_items;
                out.matched_items = res.matched_items;
                out.returned_items = res.returned_items;
                out.truncated = res.truncated;
                return Ok(out);
            }
        }
    }

    out.data = Some(parsed);
    Ok(bound_data_field(out, max_chars))
}

fn bound_data_field(mut out: ParseResult, max_chars: usize) -> ParseResult {
    let Some(data) = &out.data else {
        return out;
    };
    let Ok(serialized) = serde_json::to_string(data) else {
        return out;
    };
    if serialized.len() <= max_chars {
        return out;
    }
    out.data = None;
    let (text, truncated) = clip_text(&serialized, max_chars);
    out.text = text;
    out.truncated = truncated;
    out.hint = "JSON response exceeded max_chars; pass items_path, fields, where, or since to extract compact rows.".to_string();
    out
}

fn parse_csv_result(
    mut out: ParseResult,
    raw: &[u8],
    opts: &FetchOptions,
) -> Result<ParseResult, WebParseError> {
    let mut rdr = csv::ReaderBuilder::new()
        .flexible(true)
        .has_headers(false)
        .from_reader(raw);
    let mut rows: Vec<Vec<String>> = Vec::new();
    for record in rdr.records() {
        let rec = record.map_err(|e| WebParseError::Parse(format!("invalid CSV response: {e}")))?;
        rows.push(rec.iter().map(str::to_string).collect());
    }
    if rows.is_empty() {
        out.items = Some(Vec::new());
        return Ok(out);
    }
    let headers: Vec<String> = rows[0]
        .iter()
        .map(|h| h.trim_start_matches('\u{feff}').trim().to_string())
        .collect();
    let mut items = Vec::with_capacity(rows.len().saturating_sub(1));
    for rec in &rows[1..] {
        let mut obj = Map::with_capacity(headers.len());
        for (i, h) in headers.iter().enumerate() {
            if h.is_empty() {
                continue;
            }
            let val = rec.get(i).cloned().unwrap_or_default();
            obj.insert(h.clone(), Value::String(val));
        }
        items.push(Value::Object(obj));
    }
    let res = filter_and_project(&items, &opts.query)?;
    out.items = Some(res.items);
    out.total_items = res.total_items;
    out.matched_items = res.matched_items;
    out.returned_items = res.returned_items;
    out.truncated = res.truncated;
    Ok(out)
}

#[derive(Default)]
struct RssItem {
    guid: String,
    title: String,
    link: String,
    description: String,
    author: String,
    creator: String,
    pub_date: String,
    categories: Vec<String>,
}

#[derive(Default)]
struct RssFeed {
    title: String,
    description: String,
    link: String,
    items: Vec<RssItem>,
}

#[derive(Default)]
struct AtomLink {
    href: String,
    rel: String,
}

#[derive(Default)]
struct AtomEntry {
    id: String,
    title: String,
    summary: String,
    content: String,
    author_name: String,
    published: String,
    updated: String,
    links: Vec<AtomLink>,
    categories: Vec<String>,
}

#[derive(Default)]
struct AtomFeed {
    title: String,
    subtitle: String,
    links: Vec<AtomLink>,
    entries: Vec<AtomEntry>,
}

fn parse_rss(raw: &[u8]) -> Option<RssFeed> {
    let mut reader = Reader::from_reader(raw);
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();
    let mut feed = RssFeed::default();
    let mut in_channel = false;
    let mut cur_item: Option<RssItem> = None;
    let mut cur_tag = String::new();
    let mut cur_text = String::new();
    let mut saw_rss_or_channel = false;

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let name = local_xml_name(e.name().as_ref());
                match name.as_str() {
                    "rss" => saw_rss_or_channel = true,
                    "channel" => {
                        saw_rss_or_channel = true;
                        in_channel = true;
                    }
                    "item" if in_channel => {
                        cur_item = Some(RssItem::default());
                    }
                    _ => {
                        cur_tag = name;
                        cur_text.clear();
                    }
                }
            }
            Ok(Event::Text(e)) => {
                if let Ok(t) = quick_xml::escape::unescape(e.as_ref()) {
                    cur_text.push_str(&t);
                } else {
                    cur_text.push_str(e.as_ref());
                }
            }
            Ok(Event::CData(e)) => {
                cur_text.push_str(e.as_ref());
            }
            Ok(Event::End(e)) => {
                let name = local_xml_name(e.name().as_ref());
                if name == "item" {
                    if let Some(it) = cur_item.take() {
                        feed.items.push(it);
                    }
                } else if name == "channel" {
                    in_channel = false;
                } else if !cur_tag.is_empty() && cur_tag == name {
                    if let Some(it) = cur_item.as_mut() {
                        match name.as_str() {
                            "guid" => it.guid = cur_text.clone(),
                            "title" => it.title = cur_text.clone(),
                            "link" => it.link = cur_text.clone(),
                            "description" => it.description = cur_text.clone(),
                            "author" => it.author = cur_text.clone(),
                            "creator" => it.creator = cur_text.clone(),
                            "pubDate" => it.pub_date = cur_text.clone(),
                            "category" => it.categories.push(cur_text.clone()),
                            _ => {}
                        }
                    } else if in_channel {
                        match name.as_str() {
                            "title" if feed.title.is_empty() => feed.title = cur_text.clone(),
                            "description" if feed.description.is_empty() => {
                                feed.description = cur_text.clone();
                            }
                            "link" if feed.link.is_empty() => feed.link = cur_text.clone(),
                            _ => {}
                        }
                    }
                    cur_tag.clear();
                    cur_text.clear();
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => return None,
            _ => {}
        }
        buf.clear();
    }
    if saw_rss_or_channel && (!feed.title.is_empty() || !feed.items.is_empty()) {
        Some(feed)
    } else {
        None
    }
}

fn parse_atom(raw: &[u8]) -> Option<AtomFeed> {
    let mut reader = Reader::from_reader(raw);
    reader.config_mut().trim_text(false);
    let mut buf = Vec::new();
    let mut feed = AtomFeed::default();
    let mut in_feed = false;
    let mut cur_entry: Option<AtomEntry> = None;
    let mut in_author = false;
    let mut cur_tag = String::new();
    let mut cur_text = String::new();

    let extract_link = |e: &quick_xml::events::BytesStart<'_>| -> AtomLink {
        let mut link = AtomLink::default();
        for attr in e.attributes().flatten() {
            let k = local_xml_name(attr.key.as_ref());
            let v = attr.value.into_owned();
            if k == "href" {
                link.href = v;
            } else if k == "rel" {
                link.rel = v;
            }
        }
        link
    };
    let extract_category = |e: &quick_xml::events::BytesStart<'_>| -> Option<String> {
        for attr in e.attributes().flatten() {
            if local_xml_name(attr.key.as_ref()) == "term" {
                return Some(attr.value.into_owned());
            }
        }
        None
    };

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let name = local_xml_name(e.name().as_ref());
                match name.as_str() {
                    "feed" => in_feed = true,
                    "entry" if in_feed => cur_entry = Some(AtomEntry::default()),
                    "author" if cur_entry.is_some() => in_author = true,
                    "link" => {
                        let l = extract_link(&e);
                        if let Some(en) = cur_entry.as_mut() {
                            en.links.push(l);
                        } else if in_feed {
                            feed.links.push(l);
                        }
                    }
                    "category" => {
                        if let Some(en) = cur_entry.as_mut()
                            && let Some(term) = extract_category(&e)
                        {
                            en.categories.push(term);
                        }
                    }
                    _ => {
                        cur_tag = name;
                        cur_text.clear();
                    }
                }
            }
            Ok(Event::Empty(e)) => {
                let name = local_xml_name(e.name().as_ref());
                if name == "link" {
                    let l = extract_link(&e);
                    if let Some(en) = cur_entry.as_mut() {
                        en.links.push(l);
                    } else if in_feed {
                        feed.links.push(l);
                    }
                } else if name == "category"
                    && let Some(en) = cur_entry.as_mut()
                    && let Some(term) = extract_category(&e)
                {
                    en.categories.push(term);
                }
            }
            Ok(Event::Text(e)) => {
                if let Ok(t) = quick_xml::escape::unescape(e.as_ref()) {
                    cur_text.push_str(&t);
                } else {
                    cur_text.push_str(e.as_ref());
                }
            }
            Ok(Event::CData(e)) => {
                cur_text.push_str(e.as_ref());
            }
            Ok(Event::End(e)) => {
                let name = local_xml_name(e.name().as_ref());
                if name == "entry" {
                    if let Some(en) = cur_entry.take() {
                        feed.entries.push(en);
                    }
                } else if name == "author" {
                    in_author = false;
                } else if !cur_tag.is_empty() && cur_tag == name {
                    if let Some(en) = cur_entry.as_mut() {
                        if in_author && name == "name" {
                            en.author_name = cur_text.clone();
                        } else {
                            match name.as_str() {
                                "id" => en.id = cur_text.clone(),
                                "title" => en.title = cur_text.clone(),
                                "summary" => en.summary = cur_text.clone(),
                                "content" => en.content = cur_text.clone(),
                                "published" => en.published = cur_text.clone(),
                                "updated" => en.updated = cur_text.clone(),
                                _ => {}
                            }
                        }
                    } else if in_feed {
                        match name.as_str() {
                            "title" if feed.title.is_empty() => feed.title = cur_text.clone(),
                            "subtitle" if feed.subtitle.is_empty() => {
                                feed.subtitle = cur_text.clone();
                            }
                            _ => {}
                        }
                    }
                    cur_tag.clear();
                    cur_text.clear();
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => return None,
            _ => {}
        }
        buf.clear();
    }
    if in_feed { Some(feed) } else { None }
}

fn local_xml_name(raw: &str) -> String {
    match raw.rsplit_once(':') {
        Some((_, local)) => local.to_string(),
        None => raw.to_string(),
    }
}

fn parse_feed_result(
    mut out: ParseResult,
    raw: &[u8],
    opts: &FetchOptions,
    max_chars: usize,
) -> Result<ParseResult, WebParseError> {
    let mut items: Vec<Value> = Vec::new();
    if let Some(rss) = parse_rss(raw) {
        out.title = rss.title.trim().to_string();
        out.description = rss.description.trim().to_string();
        out.canonical_url = rss.link.trim().to_string();
        for it in rss.items {
            let author = if !it.author.trim().is_empty() {
                it.author.trim().to_string()
            } else {
                it.creator.trim().to_string()
            };
            let pub_str = normalize_date_string(&it.pub_date);
            let cats: Vec<Value> = it
                .categories
                .into_iter()
                .map(|c| c.trim().to_string())
                .filter(|c| !c.is_empty())
                .map(Value::String)
                .collect();
            let (summary, _) = clip_text(&strip_html_to_text(&it.description), 1000);
            items.push(json!({
                "id": it.guid.trim(),
                "title": it.title.trim(),
                "url": it.link.trim(),
                "summary": summary,
                "author": author,
                "published_at": pub_str,
                "categories": cats,
            }));
        }
    } else if let Some(atom) = parse_atom(raw) {
        out.title = atom.title.trim().to_string();
        out.description = atom.subtitle.trim().to_string();
        for l in &atom.links {
            if l.rel.is_empty() || l.rel == "alternate" {
                out.canonical_url = l.href.trim().to_string();
                break;
            }
        }
        for en in atom.entries {
            let mut link = String::new();
            for l in &en.links {
                if l.rel.is_empty() || l.rel == "alternate" {
                    link = l.href.trim().to_string();
                    break;
                }
            }
            if link.is_empty()
                && let Some(first) = en.links.first()
            {
                link = first.href.trim().to_string();
            }
            let body = if !en.summary.trim().is_empty() {
                &en.summary
            } else {
                &en.content
            };
            let (summary, _) = clip_text(&strip_html_to_text(body), 1000);
            let cats: Vec<Value> = en
                .categories
                .into_iter()
                .map(|c| c.trim().to_string())
                .filter(|c| !c.is_empty())
                .map(Value::String)
                .collect();
            let mut pub_str = normalize_date_string(&en.published);
            let upd_str = normalize_date_string(&en.updated);
            if pub_str.is_empty() {
                pub_str = upd_str.clone();
            }
            items.push(json!({
                "id": en.id.trim(),
                "title": en.title.trim(),
                "url": link,
                "summary": summary,
                "author": en.author_name.trim(),
                "published_at": pub_str,
                "updated_at": upd_str,
                "categories": cats,
            }));
        }
    } else {
        out.format = "text".to_string();
        let (text, truncated) = clip_text(&String::from_utf8_lossy(raw), max_chars);
        out.text = text;
        out.truncated = truncated;
        return Ok(out);
    }

    let res = filter_and_project(&items, &opts.query)?;
    out.items = Some(res.items);
    out.total_items = res.total_items;
    out.matched_items = res.matched_items;
    out.returned_items = res.returned_items;
    out.truncated = res.truncated;
    Ok(out)
}

fn parse_html_result(
    mut out: ParseResult,
    raw: &[u8],
    base_raw_url: &str,
    opts: &FetchOptions,
    max_chars: usize,
) -> Result<ParseResult, WebParseError> {
    let html_str = String::from_utf8_lossy(raw);
    let doc = Html::parse_document(&html_str);
    let base_url = Url::parse(base_raw_url).ok();

    let mut og = BTreeMap::new();
    let mut seen_links = HashSet::new();
    let root = doc.root_element();
    let main_node = find_main_node(root);

    walk_html_meta(
        root,
        base_url.as_ref(),
        opts.include_links,
        &mut out,
        &mut og,
        &mut seen_links,
    );

    if !og.is_empty() {
        if out.title.is_empty()
            && let Some(t) = og.get("title")
        {
            out.title = t.clone();
        }
        if out.description.is_empty()
            && let Some(d) = og.get("description")
        {
            out.description = d.clone();
        }
        out.open_graph = og;
    }

    let mut text_buf = String::new();
    let text_root = main_node.unwrap_or(root);
    extract_readable_text(text_root, &mut text_buf, main_node.is_none());
    let mut clean_text = normalize_paragraphs(&text_buf);
    if clean_text.is_empty() && main_node.is_some() {
        text_buf.clear();
        extract_readable_text(root, &mut text_buf, false);
        clean_text = normalize_paragraphs(&text_buf);
    }
    let (clipped, truncated) = clip_text(&clean_text, max_chars);
    out.text = clipped;
    out.truncated = truncated;

    if !opts.items_path.trim().is_empty() && !out.json_ld.is_empty() {
        let ld_val = Value::Array(out.json_ld.clone());
        let target = eval_path(&ld_val, opts.items_path.trim());
        if let Value::Array(arr) = target {
            let res = filter_and_project(&arr, &opts.query)?;
            out.items = Some(res.items);
            out.total_items = res.total_items;
            out.matched_items = res.matched_items;
            out.returned_items = res.returned_items;
            out.truncated = out.truncated || res.truncated;
        }
    }

    Ok(out)
}

fn find_main_node<'a>(node: scraper::ElementRef<'a>) -> Option<scraper::ElementRef<'a>> {
    let name = node.value().name();
    if name == "main" || name == "article" {
        return Some(node);
    }
    for child in node.child_elements() {
        if let Some(found) = find_main_node(child) {
            return Some(found);
        }
    }
    None
}

fn walk_html_meta(
    node: scraper::ElementRef<'_>,
    base_url: Option<&Url>,
    include_links: bool,
    out: &mut ParseResult,
    og: &mut BTreeMap<String, String>,
    seen_links: &mut HashSet<String>,
) {
    let el = node.value();
    match el.name() {
        "title" => {
            if out.title.is_empty() {
                out.title = collapse_ws(&elem_text(node));
            }
            return;
        }
        "meta" => {
            let name = attr_val(el, "name").to_ascii_lowercase();
            let prop = attr_val(el, "property").to_ascii_lowercase();
            let content = attr_val(el, "content").trim().to_string();
            if !content.is_empty() {
                if name == "description" && out.description.is_empty() {
                    out.description = content.clone();
                }
                if let Some(og_key) = prop.strip_prefix("og:") {
                    og.insert(og_key.to_string(), content.clone());
                }
                if (prop == "article:published_time" || name == "date" || name == "pubdate")
                    && out.published_at.is_empty()
                {
                    out.published_at = normalize_date_string(&content);
                }
            }
            return;
        }
        "link" => {
            if attr_val(el, "rel").eq_ignore_ascii_case("canonical")
                && out.canonical_url.is_empty()
            {
                let href = resolve_href(base_url, attr_val(el, "href"));
                if !href.is_empty() {
                    out.canonical_url = href;
                }
            }
            return;
        }
        "time" => {
            if out.published_at.is_empty() {
                let dt = attr_val(el, "datetime").trim();
                if !dt.is_empty() {
                    out.published_at = normalize_date_string(dt);
                }
            }
        }
        "script" => {
            let typ = attr_val(el, "type").trim().to_ascii_lowercase();
            if typ == "application/ld+json" || typ.starts_with("application/ld+json;") {
                let body = elem_text(node);
                let body = body.trim();
                if !body.is_empty()
                    && let Ok(ld) = serde_json::from_str::<Value>(body)
                    && !ld.is_null()
                {
                    out.json_ld.push(ld);
                }
            }
            return;
        }
        "style" | "noscript" | "svg" | "template" | "iframe" => return,
        "h1" | "h2" | "h3" => {
            if out.headings.len() < MAX_HTML_HEADINGS {
                let h = collapse_ws(&elem_text(node));
                if !h.is_empty() {
                    out.headings.push(h);
                }
            }
        }
        "table" => {
            if out.tables.len() < MAX_HTML_TABLES {
                let tbl = extract_table(node);
                if !tbl.rows.is_empty() || !tbl.headers.is_empty() {
                    out.tables.push(tbl);
                }
            }
        }
        "a" => {
            if include_links && out.links.len() < MAX_HTML_LINKS {
                let href = resolve_href(base_url, attr_val(el, "href"));
                if !href.is_empty() && seen_links.insert(href.clone()) {
                    out.links.push(Link {
                        text: collapse_ws(&elem_text(node)),
                        url: href,
                    });
                }
            }
        }
        _ => {}
    }
    for child in node.child_elements() {
        walk_html_meta(child, base_url, include_links, out, og, seen_links);
    }
}

fn extract_readable_text(node: scraper::ElementRef<'_>, buf: &mut String, skip_chrome: bool) {
    let el = node.value();
    match el.name() {
        "script" | "style" | "noscript" | "svg" | "template" | "iframe" | "head" => return,
        "nav" | "footer" | "aside" if skip_chrome => return,
        "p" | "div" | "section" | "article" | "li" | "tr" | "br" | "h1" | "h2" | "h3" | "h4"
        | "h5" | "h6" | "blockquote" | "pre" => {
            if buf.bytes().last().is_some_and(|b| b != b'\n') {
                buf.push('\n');
            }
        }
        _ => {}
    }

    for child in node.children() {
        if let Node::Text(t) = child.value() {
            let collapsed = collapse_ws(&t.text);
            if !collapsed.is_empty() {
                if let Some(last) = buf.bytes().last()
                    && last != b'\n'
                    && last != b' '
                {
                    buf.push(' ');
                }
                buf.push_str(&collapsed);
            }
        } else if let Some(child_el) = scraper::ElementRef::wrap(child) {
            extract_readable_text(child_el, buf, skip_chrome);
        }
    }

    if matches!(
        el.name(),
        "p" | "li" | "tr" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "blockquote" | "pre"
    ) && buf.bytes().last().is_some_and(|b| b != b'\n')
    {
        buf.push('\n');
    }
}

fn extract_table(tbl: scraper::ElementRef<'_>) -> Table {
    let mut out = Table::default();
    fn walk_rows(node: scraper::ElementRef<'_>, out: &mut Table) {
        if node.value().name() == "tr" {
            let mut cells = Vec::new();
            let mut all_th = true;
            for c in node.child_elements() {
                let name = c.value().name();
                if name == "th" || name == "td" {
                    if name != "th" {
                        all_th = false;
                    }
                    cells.push(collapse_ws(&elem_text(c)));
                }
            }
            if !cells.is_empty() {
                if all_th && out.headers.is_empty() && out.rows.is_empty() {
                    out.headers = cells;
                } else if out.rows.len() < MAX_TABLE_ROWS {
                    out.rows.push(cells);
                }
            }
            return;
        }
        for c in node.child_elements() {
            walk_rows(c, out);
        }
    }
    walk_rows(tbl, &mut out);
    out
}

fn strip_html_to_text(s: &str) -> String {
    if !s.contains('<') {
        return collapse_ws(s);
    }
    let doc = Html::parse_document(s);
    let mut buf = String::new();
    extract_readable_text(doc.root_element(), &mut buf, false);
    normalize_paragraphs(&buf)
}

fn attr_val<'a>(el: &'a scraper::node::Element, key: &str) -> &'a str {
    for (k, v) in el.attrs() {
        if k.eq_ignore_ascii_case(key) {
            return v;
        }
    }
    ""
}

fn elem_text(node: scraper::ElementRef<'_>) -> String {
    node.text().collect::<String>()
}

fn resolve_href(base: Option<&Url>, raw: &str) -> String {
    let raw = raw.trim();
    let lower = raw.to_ascii_lowercase();
    if raw.is_empty()
        || raw.starts_with('#')
        || lower.starts_with("javascript:")
        || lower.starts_with("mailto:")
    {
        return String::new();
    }
    let mut u = match base {
        Some(b) => match b.join(raw) {
            Ok(u) => u,
            Err(_) => return String::new(),
        },
        None => match Url::parse(raw) {
            Ok(u) => u,
            Err(_) => return String::new(),
        },
    };
    if u.scheme() != "http" && u.scheme() != "https" {
        return String::new();
    }
    u.set_fragment(None);
    u.to_string()
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn normalize_paragraphs(s: &str) -> String {
    s.split('\n')
        .map(collapse_ws)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn normalize_date_string(raw: &str) -> String {
    let raw = raw.trim();
    if raw.is_empty() {
        return String::new();
    }
    if let Some(dt) = parse_time_str(raw) {
        return dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    }
    raw.to_string()
}

fn clip_text(s: &str, max_chars: usize) -> (String, bool) {
    let mut iter = s.char_indices();
    if let Some((idx, _)) = iter.nth(max_chars) {
        (s[..idx].to_string(), true)
    } else {
        (s.to_string(), false)
    }
}

fn sorted_keys(m: &Map<String, Value>) -> Vec<String> {
    let mut keys: Vec<String> = m.keys().cloned().collect();
    keys.sort();
    keys
}
