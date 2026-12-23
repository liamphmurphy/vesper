//! Chat transcript context stripping, source list extraction, citation linking, `@mention`
//! parsing, single-pass segment splitting, tail-windowing, and scroll-lock policy, ported from
//! `macos/Sources/VesperCore/Native/Chat/ChatTranscriptLogic.swift`.

use std::collections::HashSet;

use vesper_client_foundation::embedded_block::{EmBlockKind, em_block_classify};
use vesper_client_rich_blocks::cards::{
    RbCalloutKind, parse_rb_callout_header, parse_rb_checklist_task_line, parse_rb_choices,
    parse_rb_gallery, parse_rb_product, parse_rb_recommend, parse_rb_research_plan,
    parse_rb_space_move, parse_rb_workflow_run, rb_strip_blockquote_prefix,
};
use vesper_client_rich_blocks::charts::parse_rb_map_canvas_overlay;

use super::{is_uuid, trim_whitespaces, trim_ws_nl};

const CITE_SCHEME: &str = "cite:";

const MARKER_LEGACY_WORK: &str = "\n\n<!-- vesper:work-context -->\n";
const MARKER_KNOWLEDGE: &str = "\n\n<!-- vesper:knowledge-context -->\n";
const MARKER_CUSTOM_APP: &str = "\n\n<!-- vesper:custom-app-context -->\n";
const MARKER_MAPS: &str = "\n\n<!-- vesper:maps-context -->\n";
const SCHEDULED_PROMPT_NOTE: &str = "\n\n(Vesper: this is a scheduled task and nobody is watching it run. Don't ask questions: do the work and end with the result, which goes to the person's Inbox.)";

const TRANSCRIPT_INITIAL_LIMIT: i64 = 30;

/// Context lines stripped from a user message body.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CsStrippedContext {
    pub typed_body: String,
    pub knowledge_context_lines: Vec<String>,
    pub custom_app_context_lines: Vec<String>,
    pub maps_context_lines: Vec<String>,
}

/// One listed source parsed from a trailing `Sources:` section.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CsListedSource {
    pub title: String,
    pub url: String,
    pub number: Option<i64>,
    pub ref_name: Option<String>,
}

/// Result of splitting a trailing `Sources:` list from markdown.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CsSplitSourceListResult {
    pub body: String,
    pub sources: Vec<CsListedSource>,
}

/// Result of stripping a trailing `Sources:` section while assistant text is still streaming.
/// Prevents raw Markdown links and partial URLs from flashing before settlement.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CsStreamingSourcesResult {
    pub body: String,
    pub sources: Vec<CsListedSource>,
    pub in_sources_horizon: bool,
}

/// One interactive checklist item parsed from a GFM task list.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CsChecklistItem {
    pub index: i64,
    pub default_checked: bool,
    pub indent_level: i64,
    pub text: String,
}

/// One typed segment produced by the single-pass transcript parser.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum CsSegment {
    Markdown {
        text: String,
    },
    Embedded {
        kind: EmBlockKind,
        source: String,
        info: Option<String>,
        index: i64,
    },
    /// One of the 23 `ChatRichBlockKind` tags (`run`, `stacktrace`, `estimate`, etc.).
    RichBlockFence {
        kind: String,
        source: String,
    },
    /// A recognized special fence (`chart`, `stats`, `diff`, `choices`, `gallery`, etc.).
    /// Optional-fallback fences (`choices`, `gallery`, `product`, `workflow-run`, `space-move`,
    /// `research-plan`) have already been validated against the Rust card parsers; invalid ones stay in markdown.
    SpecialFence {
        kind: String,
        source: String,
        info: Option<String>,
    },
    /// One or more adjacent valid `recommend` fences grouped together.
    RecommendGroup {
        sources: Vec<String>,
    },
    Canvas {
        id: String,
    },
    Pdf {
        id: String,
    },
    Callout {
        kind: RbCalloutKind,
        raw_type: String,
        title: String,
        body: String,
        collapsible: bool,
        default_collapsed: bool,
    },
    Checklist {
        items: Vec<CsChecklistItem>,
    },
}

/// Result of `cs_parse_transcript_segments`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CsParsedSegmentsResult {
    pub segments: Vec<CsSegment>,
    pub suppressed_map_count: i64,
}

/// Full parsed message bundle returned from one coarse FFI call (`cs_parse_message`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CsParsedMessage {
    pub typed_body: String,
    pub body_without_sources: String,
    pub context: CsStrippedContext,
    pub segments: Vec<CsSegment>,
    pub sources: Vec<CsListedSource>,
    pub mentions: Vec<String>,
    pub suppressed_map_count: i64,
}

/// Whether `ChatTranscriptView` should show an error, a loading skeleton, or the scroll view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CsTranscriptLoadState {
    Error,
    Loading,
    Ready,
}

/// Half-open index range `[start, end)` of visible messages in the transcript.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct CsVisibleRange {
    pub start: i64,
    pub end: i64,
}

// MARK: - Context Stripping

/// Splits appended dock context markers (`knowledge-context`, `custom-app-context`, `maps-context`,
/// legacy `work-context`) and internal scheduled prompt notes from the user's typed text.
#[uniffi::export]
pub fn cs_strip_context(body: String) -> CsStrippedContext {
    let cleaned = body.replace(SCHEDULED_PROMPT_NOTE, "");
    let markers = [
        ("work", MARKER_LEGACY_WORK),
        ("knowledge", MARKER_KNOWLEDGE),
        ("customApp", MARKER_CUSTOM_APP),
        ("maps", MARKER_MAPS),
    ];

    let mut hits: Vec<(&str, usize, usize)> = Vec::new();
    for (kind, marker) in markers {
        if let Some(start) = cleaned.find(marker) {
            hits.push((kind, start, start + marker.len()));
        }
    }

    if hits.is_empty() {
        return CsStrippedContext {
            typed_body: cleaned,
            knowledge_context_lines: Vec::new(),
            custom_app_context_lines: Vec::new(),
            maps_context_lines: Vec::new(),
        };
    }

    hits.sort_by_key(|h| h.1);

    let typed = cleaned[..hits[0].1].to_string();
    let mut knowledge = Vec::new();
    let mut custom_app = Vec::new();
    let mut maps = Vec::new();

    for (i, &(kind, _, upper)) in hits.iter().enumerate() {
        let end = if i + 1 < hits.len() {
            hits[i + 1].1
        } else {
            cleaned.len()
        };
        let lines: Vec<String> = cleaned[upper..end]
            .split('\n')
            .map(|l| trim_whitespaces(l).to_string())
            .filter(|l| !l.is_empty())
            .collect();
        match kind {
            "work" => {}
            "knowledge" => knowledge.extend(lines),
            "maps" => maps.extend(lines),
            _ => custom_app.extend(lines),
        }
    }

    CsStrippedContext {
        typed_body: typed,
        knowledge_context_lines: knowledge,
        custom_app_context_lines: custom_app,
        maps_context_lines: maps,
    }
}

// MARK: - Sources Extraction & Citations

/// Splits a trailing `Sources:` section from `markdown`.
#[uniffi::export]
pub fn cs_split_source_list(markdown: String) -> CsSplitSourceListResult {
    let lines: Vec<&str> = markdown.split('\n').collect();
    let mut collected: Vec<Vec<CsListedSource>> = Vec::new();

    for i in (0..lines.len()).rev() {
        let line = lines[i];
        if trim_ws_nl(line).is_empty() {
            continue;
        }
        if let Some((_, remainder)) = match_sources_heading(line) {
            let inline = line_sources(&remainder);
            if !remainder.is_empty() && inline.is_empty() {
                break;
            }
            let mut listed = inline;
            for group in collected.into_iter().rev() {
                listed.extend(group);
            }
            if listed.is_empty() {
                break;
            }
            let mut end = i;
            while end > 0
                && (trim_whitespaces(lines[end - 1]).is_empty() || is_thematic_rule(lines[end - 1]))
            {
                end -= 1;
            }
            let body = lines[..end].join("\n");
            if trim_ws_nl(&body).is_empty() {
                return CsSplitSourceListResult {
                    body: markdown,
                    sources: Vec::new(),
                };
            }
            return CsSplitSourceListResult {
                body,
                sources: listed,
            };
        }
        let found = line_sources(line);
        if found.is_empty() {
            break;
        }
        collected.push(found);
    }

    CsSplitSourceListResult {
        body: markdown,
        sources: Vec::new(),
    }
}

/// Extracts publisher URLs (`items[].url`, never direct CDN `items[].image`) from valid,
/// closed top-level `gallery` fences in `markdown`, deduplicated in appearance order.
#[uniffi::export]
pub fn cs_extract_gallery_sources(markdown: String) -> Vec<CsListedSource> {
    let lines: Vec<&str> = markdown.split('\n').collect();
    let mut out: Vec<CsListedSource> = Vec::new();
    let mut i = 0;

    while i < lines.len() {
        let Some(opener) = parse_fence_opener(lines[i]) else {
            i += 1;
            continue;
        };
        let mut j = i + 1;
        while j < lines.len() && !is_fence_closer(lines[j], opener.ch, opener.length) {
            j += 1;
        }
        if j >= lines.len() {
            break;
        }
        let info_trimmed = trim_whitespaces(opener.info);
        if first_word((!info_trimmed.is_empty()).then_some(info_trimmed)) == "gallery"
            && let Some(spec) = parse_rb_gallery(lines[i + 1..j].join("\n"))
        {
            for item in spec.items {
                let Some(url) = item.url.map(|u| trim_ws_nl(&u).to_string()) else {
                    continue;
                };
                if url.is_empty() {
                    continue;
                }
                let credit = item
                    .source
                    .map(|s| trim_ws_nl(&s).to_string())
                    .filter(|s| !s.is_empty());
                if let Some(existing) = out.iter_mut().find(|s| s.url == url) {
                    if existing.title == existing.url
                        && let Some(title) = credit
                    {
                        existing.title = title;
                    }
                    continue;
                }
                out.push(CsListedSource {
                    title: credit.unwrap_or_else(|| url.clone()),
                    url,
                    number: None,
                    ref_name: None,
                });
            }
        }
        i = j + 1;
    }

    out
}

/// Splits a trailing `Sources:` section while streaming, hiding incomplete source headings and
/// partial Markdown links/URLs outside code fences until settlement completes.
#[uniffi::export]
pub fn cs_split_streaming_source_list(markdown: String) -> CsStreamingSourcesResult {
    let lines: Vec<&str> = markdown.split('\n').collect();
    let mut fence_char: Option<char> = None;
    let mut fence_len = 0usize;
    let mut heading_idx: Option<(usize, String)> = None;

    for (i, line) in lines.iter().enumerate() {
        if let Some(ch) = fence_char {
            if is_fence_closer(line, ch, fence_len) {
                fence_char = None;
                fence_len = 0;
            }
            continue;
        }
        if let Some(opener) = parse_fence_opener(line) {
            fence_char = Some(opener.ch);
            fence_len = opener.length;
            continue;
        }
        // Scan forward for a trailing Sources heading; once seen, only accept blank lines,
        // thematic rules, complete/partial list entries, or inline URLs after it.
        if let Some((has_colon, remainder)) = match_sources_heading(line)
            && (has_colon || i + 1 < lines.len())
            && lines[i + 1..].iter().all(|tail| {
                let t = trim_whitespaces(tail);
                t.is_empty()
                    || is_thematic_rule(t)
                    || leading_list_number(t).is_some()
                    || t.starts_with("- ")
                    || t.starts_with("* ")
                    || t.starts_with('[')
                    || t.starts_with("http://")
                    || t.starts_with("https://")
                    || !line_sources(t).is_empty()
            })
        {
            heading_idx = Some((i, remainder));
            break;
        }
    }

    let Some((idx, remainder)) = heading_idx else {
        return CsStreamingSourcesResult {
            body: markdown,
            sources: Vec::new(),
            in_sources_horizon: false,
        };
    };

    let mut listed = if is_incomplete_streaming_source_line(&remainder) {
        Vec::new()
    } else {
        line_sources(&remainder)
    };
    for tail in &lines[idx + 1..] {
        if !is_incomplete_streaming_source_line(tail) {
            listed.extend(line_sources(tail));
        }
    }

    let mut end = idx;
    while end > 0
        && (trim_whitespaces(lines[end - 1]).is_empty() || is_thematic_rule(lines[end - 1]))
    {
        end -= 1;
    }
    let body = lines[..end].join("\n");
    if trim_ws_nl(&body).is_empty() {
        return CsStreamingSourcesResult {
            body: markdown,
            sources: Vec::new(),
            in_sources_horizon: false,
        };
    }

    CsStreamingSourcesResult {
        body,
        sources: listed,
        in_sources_horizon: true,
    }
}

/// Converts numeric citations (`[1]`) outside code fences and inline code into `[1](cite:1)`.
#[uniffi::export]
pub fn cs_link_citations(markdown: String, numbers: Vec<i64>) -> String {
    let known: HashSet<i64> = numbers.into_iter().collect();
    link_citations_ref(&markdown, &known)
}

fn link_citations_ref(markdown: &str, known: &HashSet<i64>) -> String {
    if known.is_empty() {
        return markdown.to_string();
    }
    let mut fence_char: Option<char> = None;
    markdown
        .split('\n')
        .map(|line| {
            if let Some(opener) = parse_fence_opener(line) {
                if fence_char.is_none() {
                    fence_char = Some(opener.ch);
                    return line.to_string();
                }
                if fence_char == Some(opener.ch) && trim_whitespaces(opener.info).is_empty() {
                    fence_char = None;
                    return line.to_string();
                }
            }
            if fence_char.is_some() {
                return line.to_string();
            }
            link_citations_in_line(line, known)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Strips trailing sources list and inline `[n]` citation markers for plain summary previews.
#[uniffi::export]
pub fn cs_summary_text(markdown: String) -> String {
    let body = cs_split_source_list(markdown).body;
    let chars: Vec<char> = body.chars().collect();
    let mut out = String::with_capacity(body.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '['
            && let Some((end_idx, _)) = match_citation_bracket(&chars, i)
        {
            let next_is_link_or_ref = end_idx + 1 < chars.len()
                && (chars[end_idx + 1] == '(' || chars[end_idx + 1] == ':');
            if !next_is_link_or_ref {
                if out.ends_with(' ') {
                    out.pop();
                }
                i = end_idx + 1;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    trim_ws_nl(&out).to_string()
}

/// Formats the source count breakdown label (`"2 in Vesper · 3 from the web"`, etc.).
#[uniffi::export]
pub fn cs_source_split_label(vesper: i64, web: i64) -> String {
    if vesper > 0 && web > 0 {
        return format!("{vesper} in Vesper · {web} from the web");
    }
    if vesper > 0 {
        "in Vesper".to_string()
    } else {
        "from the web".to_string()
    }
}

// MARK: - Message & Segment Parsing

/// Coarse single-call message parser: strips context, splits sources, extracts mentions, and
/// parses transcript segments in one pass.
#[uniffi::export]
pub fn cs_parse_message(
    raw_body: String,
    extract_sources: bool,
    known_persona_names: Vec<String>,
    interactive_checklists: Option<bool>,
    suppress_inline_maps: bool,
) -> CsParsedMessage {
    let context = cs_strip_context(raw_body);
    let (body_without_sources, sources) = if extract_sources {
        let split = cs_split_source_list(context.typed_body.clone());
        (split.body, split.sources)
    } else {
        (context.typed_body.clone(), Vec::new())
    };
    let numbered_citations: Vec<i64> = sources.iter().filter_map(|s| s.number).collect();
    let mentions = parse_mentions_ref(&body_without_sources, &known_persona_names);
    let enable_checklists = interactive_checklists.unwrap_or(extract_sources);
    let parsed = parse_segments_ref(
        &body_without_sources,
        &numbered_citations,
        enable_checklists,
        suppress_inline_maps,
    );

    CsParsedMessage {
        typed_body: context.typed_body.clone(),
        body_without_sources,
        context,
        segments: parsed.segments,
        sources,
        mentions,
        suppressed_map_count: parsed.suppressed_map_count,
    }
}

/// Single-pass linear segment parser for chat markdown.
#[uniffi::export]
pub fn cs_parse_transcript_segments(
    markdown: String,
    citation_numbers: Vec<i64>,
    interactive_checklists: bool,
    suppress_inline_maps: bool,
) -> CsParsedSegmentsResult {
    parse_segments_ref(
        &markdown,
        &citation_numbers,
        interactive_checklists,
        suppress_inline_maps,
    )
}

/// Returns `body_md` with suppressed ```` ```map ```` fences removed when inline maps are hidden.
#[uniffi::export]
pub fn cs_body_for_reply_folding(body_md: String, suppress_inline_maps: bool) -> String {
    if !suppress_inline_maps {
        return body_md;
    }
    let lines: Vec<&str> = body_md.split('\n').collect();
    let mut kept: Vec<&str> = Vec::with_capacity(lines.len());
    let mut i = 0;
    while i < lines.len() {
        if let Some(opener) = parse_fence_opener(lines[i]) {
            let mut j = i + 1;
            let mut code_lines: Vec<&str> = Vec::new();
            while j < lines.len() {
                if is_fence_closer(lines[j], opener.ch, opener.length) {
                    break;
                }
                code_lines.push(lines[j]);
                j += 1;
            }
            let next_index = if j < lines.len() { j + 1 } else { lines.len() };
            let info_trimmed = trim_whitespaces(opener.info);
            let info_opt = (!info_trimmed.is_empty()).then_some(info_trimmed);
            if first_word(info_opt) == "map"
                && parse_rb_map_canvas_overlay(code_lines.join("\n")).is_some()
            {
                i = next_index;
                continue;
            }
            kept.extend_from_slice(&lines[i..next_index]);
            i = next_index;
            continue;
        }
        kept.push(lines[i]);
        i += 1;
    }
    trim_ws_nl(&kept.join("\n")).to_string()
}

fn parse_segments_ref(
    markdown: &str,
    citation_numbers: &[i64],
    interactive_checklists: bool,
    suppress_inline_maps: bool,
) -> CsParsedSegmentsResult {
    let lines: Vec<&str> = markdown.split('\n').collect();
    let known_citations: HashSet<i64> = citation_numbers.iter().copied().collect();
    let mut segments: Vec<CsSegment> = Vec::new();
    let mut md_buffer: Vec<&str> = Vec::new();
    let mut embed_index: i64 = 0;
    let mut next_checklist_index: i64 = 0;
    let mut suppressed_map_count: i64 = 0;

    let flush_markdown = |md_buffer: &mut Vec<&str>, segments: &mut Vec<CsSegment>| {
        if md_buffer.is_empty() {
            return;
        }
        let joined = md_buffer.join("\n");
        md_buffer.clear();
        if trim_ws_nl(&joined).is_empty() {
            return;
        }
        let text = if known_citations.is_empty() {
            joined
        } else {
            link_citations_ref(&joined, &known_citations)
        };
        segments.push(CsSegment::Markdown { text });
    };

    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];

        // Standalone $$ display math block
        if trim_whitespaces(line) == "$$" {
            let mut j = i + 1;
            let mut math_lines: Vec<&str> = Vec::new();
            let mut closed = false;
            while j < lines.len() {
                if trim_whitespaces(lines[j]) == "$$" {
                    closed = true;
                    break;
                }
                math_lines.push(lines[j]);
                j += 1;
            }
            if closed {
                let source = trim_ws_nl(&math_lines.join("\n")).to_string();
                if !source.is_empty() {
                    flush_markdown(&mut md_buffer, &mut segments);
                    segments.push(CsSegment::Embedded {
                        kind: EmBlockKind::Math,
                        source,
                        info: Some("math".to_string()),
                        index: embed_index,
                    });
                    embed_index += 1;
                    i = j + 1;
                    continue;
                }
            }
        }

        if let Some(opener) = parse_fence_opener(line) {
            let mut j = i + 1;
            let mut code_lines: Vec<&str> = Vec::new();
            while j < lines.len() {
                if is_fence_closer(lines[j], opener.ch, opener.length) {
                    break;
                }
                code_lines.push(lines[j]);
                j += 1;
            }
            let code = code_lines.join("\n");
            let info_trimmed = trim_whitespaces(opener.info);
            let info_opt: Option<String> =
                (!info_trimmed.is_empty()).then(|| info_trimmed.to_string());
            let next_index = if j < lines.len() { j + 1 } else { lines.len() };
            let tag = first_word(info_opt.as_deref());

            if let Some(embed_kind) = em_block_classify(info_opt.clone()) {
                flush_markdown(&mut md_buffer, &mut segments);
                segments.push(CsSegment::Embedded {
                    kind: embed_kind,
                    source: code,
                    info: info_opt,
                    index: embed_index,
                });
                embed_index += 1;
                i = next_index;
                continue;
            }

            if let Some(canonical_kind) = canonical_rich_block_kind(&tag) {
                flush_markdown(&mut md_buffer, &mut segments);
                segments.push(CsSegment::RichBlockFence {
                    kind: canonical_kind.to_string(),
                    source: code,
                });
                i = next_index;
                continue;
            }

            if let Some(canonical_kind) = classify_strict_special_fence(&tag) {
                if canonical_kind == "map"
                    && suppress_inline_maps
                    && parse_rb_map_canvas_overlay(code.clone()).is_some()
                {
                    flush_markdown(&mut md_buffer, &mut segments);
                    suppressed_map_count += 1;
                    i = next_index;
                    continue;
                }
                flush_markdown(&mut md_buffer, &mut segments);
                segments.push(CsSegment::SpecialFence {
                    kind: canonical_kind.to_string(),
                    source: code,
                    info: info_opt,
                });
                i = next_index;
                continue;
            }

            if tag == "followups" {
                while md_buffer
                    .last()
                    .is_some_and(|l| trim_whitespaces(l).is_empty())
                {
                    md_buffer.pop();
                }
                i = next_index;
                continue;
            }

            if tag == "choices" && parse_rb_choices(code.clone()).is_some() {
                flush_markdown(&mut md_buffer, &mut segments);
                segments.push(CsSegment::SpecialFence {
                    kind: "choices".to_string(),
                    source: code,
                    info: info_opt,
                });
                i = next_index;
                continue;
            }

            if tag == "recommend" && parse_rb_recommend(code.clone()).is_some() {
                let gap_is_whitespace_only = md_buffer.iter().all(|l| trim_ws_nl(l).is_empty());
                if gap_is_whitespace_only
                    && let Some(CsSegment::RecommendGroup { sources }) = segments.last_mut()
                {
                    md_buffer.clear();
                    sources.push(code);
                    i = next_index;
                    continue;
                }
                flush_markdown(&mut md_buffer, &mut segments);
                segments.push(CsSegment::RecommendGroup {
                    sources: vec![code],
                });
                i = next_index;
                continue;
            }

            if tag == "gallery" && parse_rb_gallery(code.clone()).is_some() {
                flush_markdown(&mut md_buffer, &mut segments);
                segments.push(CsSegment::SpecialFence {
                    kind: "gallery".to_string(),
                    source: code,
                    info: info_opt,
                });
                i = next_index;
                continue;
            }

            if tag == "product" && parse_rb_product(code.clone()).is_some() {
                flush_markdown(&mut md_buffer, &mut segments);
                segments.push(CsSegment::SpecialFence {
                    kind: "product".to_string(),
                    source: code,
                    info: info_opt,
                });
                i = next_index;
                continue;
            }

            if tag == "workflow-run" && parse_rb_workflow_run(code.clone()).is_some() {
                flush_markdown(&mut md_buffer, &mut segments);
                segments.push(CsSegment::SpecialFence {
                    kind: "workflow-run".to_string(),
                    source: code,
                    info: info_opt,
                });
                i = next_index;
                continue;
            }

            if tag == "space-move" && parse_rb_space_move(code.clone()).is_some() {
                flush_markdown(&mut md_buffer, &mut segments);
                segments.push(CsSegment::SpecialFence {
                    kind: "space-move".to_string(),
                    source: code,
                    info: info_opt,
                });
                i = next_index;
                continue;
            }

            if tag == "canvas" && is_uuid(&code) {
                flush_markdown(&mut md_buffer, &mut segments);
                segments.push(CsSegment::Canvas {
                    id: trim_ws_nl(&code).to_lowercase(),
                });
                i = next_index;
                continue;
            }

            if tag == "pdf" && is_uuid(&code) {
                flush_markdown(&mut md_buffer, &mut segments);
                segments.push(CsSegment::Pdf {
                    id: trim_ws_nl(&code).to_lowercase(),
                });
                i = next_index;
                continue;
            }

            if tag == "research-plan" && parse_rb_research_plan(code.clone()).is_some() {
                flush_markdown(&mut md_buffer, &mut segments);
                segments.push(CsSegment::SpecialFence {
                    kind: "research-plan".to_string(),
                    source: code,
                    info: info_opt,
                });
                i = next_index;
                continue;
            }

            // Ordinary code fence or invalid/partial optional special fence: keep verbatim in markdown.
            md_buffer.extend_from_slice(&lines[i..next_index]);
            i = next_index;
            continue;
        }

        // GitHub/Obsidian callout blockquote: `> [!type] Title` / `> [!type]-`
        if let Some(header) = parse_rb_callout_header(line.to_string()) {
            let mut body_lines: Vec<String> = Vec::new();
            let mut j = i + 1;
            while j < lines.len() {
                if let Some(stripped) = rb_strip_blockquote_prefix(lines[j].to_string()) {
                    body_lines.push(stripped);
                    j += 1;
                } else {
                    break;
                }
            }
            let raw_body = trim_ws_nl(&body_lines.join("\n")).to_string();
            let body = if known_citations.is_empty() {
                raw_body
            } else {
                link_citations_ref(&raw_body, &known_citations)
            };
            flush_markdown(&mut md_buffer, &mut segments);
            segments.push(CsSegment::Callout {
                kind: header.kind,
                raw_type: header.raw_type,
                title: header.title,
                body,
                collapsible: header.collapsible,
                default_collapsed: header.default_collapsed,
            });
            i = j;
            continue;
        }

        // Interactive GFM task list (`- [ ]` / `- [x]`) in assistant messages
        if interactive_checklists
            && let Some(first_task) = parse_rb_checklist_task_line(line.to_string())
        {
            let mut items = vec![CsChecklistItem {
                index: next_checklist_index,
                default_checked: first_task.checked,
                indent_level: first_task.indent_level as i64,
                text: first_task.text,
            }];
            next_checklist_index += 1;
            let mut j = i + 1;
            while j < lines.len() {
                if let Some(task) = parse_rb_checklist_task_line(lines[j].to_string()) {
                    items.push(CsChecklistItem {
                        index: next_checklist_index,
                        default_checked: task.checked,
                        indent_level: task.indent_level as i64,
                        text: task.text,
                    });
                    next_checklist_index += 1;
                    j += 1;
                } else if trim_whitespaces(lines[j]).is_empty()
                    && j + 1 < lines.len()
                    && parse_rb_checklist_task_line(lines[j + 1].to_string()).is_some()
                {
                    j += 1;
                } else {
                    break;
                }
            }
            flush_markdown(&mut md_buffer, &mut segments);
            segments.push(CsSegment::Checklist { items });
            i = j;
            continue;
        }

        md_buffer.push(line);
        i += 1;
    }

    flush_markdown(&mut md_buffer, &mut segments);
    CsParsedSegmentsResult {
        segments,
        suppressed_map_count,
    }
}

// MARK: - Multi-Persona @Mention Parsing

/// Extracts `@mentions` outside code fences and inline code, matching known multi-word persona
/// names first.
#[uniffi::export(default(known_names = []))]
pub fn cs_parse_mentions(text: String, known_names: Vec<String>) -> Vec<String> {
    parse_mentions_ref(&text, &known_names)
}

fn parse_mentions_ref(text: &str, known_names: &[String]) -> Vec<String> {
    let mut sorted_known: Vec<(String, Vec<char>)> = known_names
        .iter()
        .map(|s| trim_ws_nl(s).to_string())
        .filter(|s| !s.is_empty())
        .map(|s| {
            let lower: Vec<char> = s.to_lowercase().chars().collect();
            (s, lower)
        })
        .collect();
    sorted_known.sort_by_key(|a| std::cmp::Reverse(a.0.chars().count()));

    let mut result: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut fence_char: Option<char> = None;

    for line in text.split('\n') {
        if let Some(opener) = parse_fence_opener(line) {
            if fence_char.is_none() {
                fence_char = Some(opener.ch);
                continue;
            }
            if fence_char == Some(opener.ch) && trim_whitespaces(opener.info).is_empty() {
                fence_char = None;
                continue;
            }
        }
        if fence_char.is_some() {
            continue;
        }

        let chars: Vec<char> = line.chars().collect();
        let mut idx = 0;
        let mut in_inline_code = false;
        while idx < chars.len() {
            if chars[idx] == '`' {
                in_inline_code = !in_inline_code;
                idx += 1;
                continue;
            }
            if !in_inline_code && chars[idx] == '@' {
                let prev_is_word = idx > 0
                    && (chars[idx - 1].is_alphabetic()
                        || chars[idx - 1].is_numeric()
                        || chars[idx - 1] == '_');
                if !prev_is_word {
                    let mut matched_name: Option<String> = None;
                    for (name, lower_chars) in &sorted_known {
                        let name_len = lower_chars.len();
                        if idx + 1 + name_len <= chars.len() {
                            let slice_lower: Vec<char> = chars[idx + 1..idx + 1 + name_len]
                                .iter()
                                .flat_map(|c| c.to_lowercase())
                                .collect();
                            if slice_lower == *lower_chars {
                                let after_idx = idx + 1 + name_len;
                                let boundary = after_idx >= chars.len()
                                    || !(chars[after_idx].is_alphabetic()
                                        || chars[after_idx].is_numeric()
                                        || chars[after_idx] == '_');
                                if boundary {
                                    matched_name = Some(name.clone());
                                    idx = after_idx;
                                    break;
                                }
                            }
                        }
                    }
                    if matched_name.is_none() {
                        let mut end = idx + 1;
                        if end < chars.len() && chars[end].is_alphabetic() {
                            while end < chars.len()
                                && (chars[end].is_alphabetic()
                                    || chars[end].is_numeric()
                                    || chars[end] == '_'
                                    || chars[end] == '-')
                            {
                                end += 1;
                            }
                            let token: String = chars[idx + 1..end].iter().collect();
                            matched_name = Some(token);
                            idx = end;
                        }
                    }
                    if let Some(name) = matched_name {
                        if seen.insert(name.to_lowercase()) {
                            result.push(name);
                        }
                        continue;
                    }
                }
            }
            idx += 1;
        }
    }

    result
}

// MARK: - Transcript Load State & Tail Window

#[uniffi::export]
pub fn cs_transcript_load_state(
    has_data: bool,
    has_error: bool,
    is_empty: bool,
) -> CsTranscriptLoadState {
    if has_error && is_empty {
        return CsTranscriptLoadState::Error;
    }
    if !has_data {
        return CsTranscriptLoadState::Loading;
    }
    CsTranscriptLoadState::Ready
}

#[uniffi::export]
pub fn cs_transcript_effective_limit(
    message_ids: Vec<String>,
    visible_limit: i64,
    target_message_id: Option<String>,
    context_before: i64,
) -> i64 {
    let base = TRANSCRIPT_INITIAL_LIMIT.max(visible_limit);
    let Some(target) = target_message_id.filter(|s| !s.is_empty()) else {
        return base;
    };
    let Some(index) = message_ids.iter().position(|id| id == &target) else {
        return base;
    };
    let start = (index as i64 - context_before.max(0)).max(0);
    base.max(message_ids.len() as i64 - start)
}

#[uniffi::export]
pub fn cs_transcript_visible_range(total_count: i64, visible_limit: i64) -> CsVisibleRange {
    if total_count <= 0 {
        return CsVisibleRange { start: 0, end: 0 };
    }
    let clamped = visible_limit.max(1);
    let start = (total_count - clamped).max(0);
    CsVisibleRange {
        start,
        end: total_count,
    }
}

#[uniffi::export]
pub fn cs_transcript_hidden_count(total_count: i64, visible_limit: i64) -> i64 {
    cs_transcript_visible_range(total_count, visible_limit).start
}

#[uniffi::export]
pub fn cs_transcript_expanded_limit(current_limit: i64, total_count: i64, page_size: i64) -> i64 {
    let next = TRANSCRIPT_INITIAL_LIMIT.max(current_limit) + page_size.max(1);
    total_count.max(TRANSCRIPT_INITIAL_LIMIT).min(next)
}

#[uniffi::export]
pub fn cs_transcript_adjusted_limit_for_append(
    current_limit: i64,
    previous_count: i64,
    new_count: i64,
) -> i64 {
    if current_limit <= TRANSCRIPT_INITIAL_LIMIT || new_count <= previous_count {
        return current_limit;
    }
    current_limit + (new_count - previous_count)
}

#[uniffi::export]
pub fn cs_transcript_earlier_button_label(hidden_count: i64, page_size: i64) -> String {
    if hidden_count <= 0 {
        return String::new();
    }
    let batch = hidden_count.min(page_size.max(1));
    let unit = if batch == 1 { "message" } else { "messages" };
    if hidden_count > batch {
        format!("Show {batch} earlier {unit} ({hidden_count} hidden)")
    } else {
        format!("Show {batch} earlier {unit}")
    }
}

// MARK: - Smart Scroll-Lock & Jump-to-Bottom Policy

#[uniffi::export(default(content_inset_bottom = 0.0))]
pub fn cs_scroll_distance_from_bottom(
    content_height: f64,
    container_height: f64,
    content_offset_y: f64,
    content_inset_bottom: f64,
) -> f64 {
    let total_bottom = (content_height + content_inset_bottom).max(0.0);
    let visible_bottom = content_offset_y + container_height.max(0.0);
    (total_bottom - visible_bottom).max(0.0)
}

#[uniffi::export]
pub fn cs_scroll_is_near_bottom(distance_from_bottom: f64, threshold: f64) -> bool {
    distance_from_bottom <= threshold.max(0.0)
}

#[uniffi::export(default(is_active_tab = true))]
pub fn cs_scroll_should_auto_scroll_on_new_message(
    is_near_bottom: bool,
    is_user_message: bool,
    is_active_tab: bool,
) -> bool {
    is_active_tab && (is_user_message || is_near_bottom)
}

#[uniffi::export(default(is_active_tab = true))]
pub fn cs_scroll_should_auto_scroll_on_running_start(
    is_near_bottom: bool,
    last_message_is_user: bool,
    is_active_tab: bool,
) -> bool {
    is_active_tab && (is_near_bottom || last_message_is_user)
}

#[uniffi::export(default(is_active_tab = true))]
pub fn cs_scroll_should_auto_scroll_while_streaming(
    is_near_bottom: bool,
    is_active_tab: bool,
) -> bool {
    is_active_tab && is_near_bottom
}

#[uniffi::export]
pub fn cs_scroll_jump_pill_label(unread_replies: i64, is_running: bool) -> String {
    if unread_replies > 1 {
        return format!("{unread_replies} new replies");
    }
    if unread_replies == 1 {
        return "New reply".to_string();
    }
    if is_running {
        "Follow reply".to_string()
    } else {
        "Latest".to_string()
    }
}

// MARK: - Private Helpers

struct FenceOpener<'a> {
    ch: char,
    length: usize,
    info: &'a str,
}

fn parse_fence_opener(line: &str) -> Option<FenceOpener<'_>> {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i] == b' ' && i < 3 {
        i += 1;
    }
    if i >= bytes.len() {
        return None;
    }
    let ch = bytes[i] as char;
    if ch != '`' && ch != '~' {
        return None;
    }
    let mut count = 0;
    while i < bytes.len() && bytes[i] as char == ch {
        count += 1;
        i += 1;
    }
    if count < 3 {
        return None;
    }
    let info = &line[i..];
    if ch == '`' && info.contains('`') {
        return None;
    }
    Some(FenceOpener {
        ch,
        length: count,
        info,
    })
}

fn is_fence_closer(line: &str, ch: char, min_length: usize) -> bool {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i] == b' ' && i < 3 {
        i += 1;
    }
    let mut count = 0;
    while i < bytes.len() && bytes[i] as char == ch {
        count += 1;
        i += 1;
    }
    if count < min_length {
        return false;
    }
    bytes[i..]
        .iter()
        .all(|&b| b == b' ' || b == b'\t' || b == b'\r')
}

fn first_word(info: Option<&str>) -> String {
    let Some(info) = info else {
        return String::new();
    };
    trim_ws_nl(info)
        .split(char::is_whitespace)
        .next()
        .unwrap_or("")
        .to_lowercase()
}

fn canonical_rich_block_kind(tag: &str) -> Option<&'static str> {
    match tag {
        "run" => Some("run"),
        "stacktrace" => Some("stacktrace"),
        "changeset" => Some("changeset"),
        "flame" => Some("flame"),
        "logs" => Some("logs"),
        "cron" => Some("cron"),
        "code-tour" => Some("code-tour"),
        "estimate" => Some("estimate"),
        "decision" => Some("decision"),
        "positions" => Some("positions"),
        "palette" => Some("palette"),
        "gauge" => Some("gauge"),
        "annotate" => Some("annotate"),
        "ask" => Some("ask"),
        "quiz" => Some("quiz"),
        "week" => Some("week"),
        "workout" => Some("workout"),
        "recipe" => Some("recipe"),
        "itinerary" => Some("itinerary"),
        "briefing" | "hero" => Some("briefing"),
        "statblock" => Some("statblock"),
        "initiative" => Some("initiative"),
        "handout" => Some("handout"),
        "scene" => Some("scene"),
        _ => None,
    }
}

fn classify_strict_special_fence(tag: &str) -> Option<&'static str> {
    match tag {
        "chart" => Some("chart"),
        "stats" => Some("stats"),
        "diff" => Some("diff"),
        "compare" => Some("compare"),
        "timeline" | "waterfall" => Some("timeline"),
        "tree" => Some("tree"),
        "compare-images" => Some("compare-images"),
        "graph" => Some("graph"),
        "plot" => Some("plot"),
        "map" => Some("map"),
        "datatable" | "data-table" => Some("datatable"),
        "code-group" => Some("code-group"),
        "kv" => Some("kv"),
        "json-tree" => Some("json-tree"),
        "http" => Some("http"),
        "tabs" => Some("tabs"),
        "details" => Some("details"),
        _ => None,
    }
}

fn is_thematic_rule(line: &str) -> bool {
    let t = trim_whitespaces(line);
    let mut chars = t.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if first != '-' && first != '*' && first != '_' {
        return false;
    }
    let mut count = 1;
    for c in chars {
        if c != first {
            return false;
        }
        count += 1;
    }
    count >= 3
}

fn match_sources_heading(line: &str) -> Option<(bool, String)> {
    let mut s = trim_whitespaces(line);
    s = s.trim_start_matches('#');
    s = trim_whitespaces(s);
    s = s.trim_start_matches(['*', '_']);
    let lower = s.to_lowercase();
    let prefixes = [
        "web sources",
        "web source",
        "web references",
        "web links",
        "web urls",
        "sources",
        "source",
        "references",
        "reference",
        "links",
        "link",
        "urls",
        "url",
    ];
    let matched = prefixes.iter().find(|&&p| lower.starts_with(p))?;
    // All prefixes are ASCII, so byte length == char length.
    let mut rest = trim_whitespaces(&s[matched.len()..]);
    for ext in ["i used", "i consulted", "used", "consulted"] {
        if rest.to_lowercase().starts_with(ext) {
            rest = trim_whitespaces(&rest[ext.len()..]);
            break;
        }
    }
    rest = rest.trim_start_matches(['*', '_']);
    rest = trim_whitespaces(rest);
    let has_colon = rest.starts_with(':');
    if has_colon {
        rest = &rest[1..];
    }
    rest = rest.trim_start_matches(['*', '_']);
    rest = trim_whitespaces(rest);
    if !rest.is_empty() && !has_colon {
        return None;
    }
    Some((has_colon, rest.to_string()))
}

fn is_incomplete_streaming_source_line(line: &str) -> bool {
    let mut rest = line;
    while let Some(pos) = rest.find("](") {
        let after = &rest[pos + 2..];
        let Some(close) = after.find(')') else {
            return true;
        };
        rest = &after[close + 1..];
    }
    let mut rest = line;
    while let Some(pos) = rest.find("[[") {
        let after = &rest[pos + 2..];
        let Some(close) = after.find("]]") else {
            return true;
        };
        rest = &after[close + 2..];
    }
    false
}

fn line_sources(line: &str) -> Vec<CsListedSource> {
    let mut out: Vec<CsListedSource> = Vec::new();
    let trimmed = trim_whitespaces(line);
    let number = leading_list_number(trimmed);

    let mut idx = 0;
    while idx < line.len() {
        let rest = &line[idx..];
        if rest.starts_with('[')
            && let Some(rel_close_bracket) = rest.find(']')
        {
            let after_bracket = idx + rel_close_bracket + 1;
            if after_bracket < line.len()
                && line.as_bytes()[after_bracket] == b'('
                && let Some(rel_close_paren) = line[after_bracket..].find(')')
            {
                let url_start = after_bracket + 1;
                let url_end = after_bracket + rel_close_paren;
                let url = &line[url_start..url_end];
                if url.starts_with("http://") || url.starts_with("https://") {
                    let title =
                        trim_whitespaces(&line[idx + 1..idx + rel_close_bracket]).to_string();
                    out.push(CsListedSource {
                        title,
                        url: url.to_string(),
                        number: None,
                        ref_name: None,
                    });
                    idx = url_end + 1;
                    continue;
                }
            }
        }
        if rest.starts_with("https://") || rest.starts_with("http://") {
            let mut end = idx;
            for ch in rest.chars() {
                if ch.is_whitespace() || matches!(ch, '<' | '>' | '(' | ')' | '[' | ']') {
                    break;
                }
                end += ch.len_utf8();
            }
            let raw_url = line[idx..end]
                .trim_matches(|c| {
                    matches!(
                        c,
                        '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '"' | '*' | '_'
                    )
                })
                .to_string();
            let title = if out.is_empty() {
                strip_list_prefix(&line[..idx])
                    .replace(['*', '_', '`'], "")
                    .trim_matches(|c| {
                        matches!(
                            c,
                            ' ' | '\t' | ':' | '|' | '(' | '\u{2013}' | '\u{2014}' | '-'
                        )
                    })
                    .to_string()
            } else {
                String::new()
            };
            out.push(CsListedSource {
                title,
                url: raw_url,
                number: None,
                ref_name: None,
            });
            idx = end;
            continue;
        }
        let ch = rest.chars().next().unwrap();
        idx += ch.len_utf8();
    }

    if let Some(n) = number {
        if !out.is_empty() {
            out[0].number = Some(n);
        } else if let Some(start) = line.find("[[") {
            let after_open = start + 2;
            if let Some(rel_end) = line[after_open..].find("]]") {
                let inner = &line[after_open..after_open + rel_end];
                let ref_str = inner.split_once('|').map_or(inner, |(first, _)| first);
                let ref_trimmed = trim_whitespaces(ref_str);
                if !ref_trimmed.is_empty() {
                    out.push(CsListedSource {
                        title: String::new(),
                        url: String::new(),
                        number: Some(n),
                        ref_name: Some(ref_trimmed.to_string()),
                    });
                }
            }
        }
    }

    out
}

fn leading_list_number(s: &str) -> Option<i64> {
    let mut digits = String::new();
    let mut idx = 0;
    for ch in s.chars() {
        if ch.is_ascii_digit() && digits.len() < 2 {
            digits.push(ch);
            idx += ch.len_utf8();
        } else {
            break;
        }
    }
    if digits.is_empty() || idx >= s.len() {
        return None;
    }
    let sep = s[idx..].chars().next()?;
    if sep != '.' && sep != ')' {
        return None;
    }
    let after = idx + sep.len_utf8();
    let next_ch = s[after..].chars().next()?;
    if !next_ch.is_whitespace() {
        return None;
    }
    digits.parse::<i64>().ok()
}

fn strip_list_prefix(s: &str) -> String {
    let t = trim_whitespaces(s);
    if let Some(first) = t.chars().next()
        && (first == '-' || first == '*' || first == '+')
    {
        return trim_whitespaces(&t[first.len_utf8()..]).to_string();
    }
    if leading_list_number(t).is_some()
        && let Some(sep_idx) = t.find(['.', ')'])
    {
        return trim_whitespaces(&t[sep_idx + 1..]).to_string();
    }
    t.to_string()
}

fn link_citations_in_line(line: &str, known: &HashSet<i64>) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    let mut in_code = false;
    while i < chars.len() {
        if chars[i] == '`' {
            in_code = !in_code;
            out.push(chars[i]);
            i += 1;
            continue;
        }
        if !in_code && chars[i] == '[' {
            let prev = if i > 0 { Some(chars[i - 1]) } else { None };
            if !matches!(prev, Some('[') | Some('\\') | Some('!'))
                && let Some((end_idx, n)) = match_citation_bracket(&chars, i)
            {
                let next_is_link_or_ref = end_idx + 1 < chars.len()
                    && (chars[end_idx + 1] == '(' || chars[end_idx + 1] == ':');
                if known.contains(&n) && !next_is_link_or_ref {
                    out.push_str(&format!("[{n}]({CITE_SCHEME}{n})"));
                    i = end_idx + 1;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn match_citation_bracket(chars: &[char], start: usize) -> Option<(usize, i64)> {
    let mut j = start + 1;
    let mut digits = String::new();
    while j < chars.len() && chars[j].is_ascii_digit() && digits.len() < 2 {
        digits.push(chars[j]);
        j += 1;
    }
    if digits.is_empty() || j >= chars.len() || chars[j] != ']' {
        return None;
    }
    let n = digits.parse::<i64>().ok()?;
    Some((j, n))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_work_knowledge_custom_app_and_maps_context_markers() {
        let body = format!(
            "Please review this{MARKER_LEGACY_WORK}Viewing legacy work.{MARKER_KNOWLEDGE}Viewing page Architecture/Chat.md{MARKER_MAPS}Pin: Coffee{SCHEDULED_PROMPT_NOTE}"
        );
        let stripped = cs_strip_context(body);
        assert_eq!(stripped.typed_body, "Please review this");
        assert_eq!(
            stripped.knowledge_context_lines,
            vec!["Viewing page Architecture/Chat.md"]
        );
        assert_eq!(stripped.maps_context_lines, vec!["Pin: Coffee"]);
        assert!(stripped.custom_app_context_lines.is_empty());
    }

    #[test]
    fn splits_sources_links_citations_and_summarizes() {
        let md = "Answer [1] and `[1]` and [9].\n\n```\narray[1]\n```\n\nSources:\n1. [Vesper Docs](https://example.com/docs)\n2. [[Architecture ADR]]";
        let split = cs_split_source_list(md.to_string());
        assert_eq!(split.sources.len(), 2);
        assert_eq!(split.sources[0].title, "Vesper Docs");
        assert_eq!(split.sources[0].url, "https://example.com/docs");
        assert_eq!(split.sources[0].number, Some(1));
        assert_eq!(
            split.sources[1].ref_name.as_deref(),
            Some("Architecture ADR")
        );
        assert_eq!(split.sources[1].number, Some(2));

        let linked = cs_link_citations(split.body, vec![1]);
        assert!(linked.contains("Answer [1](cite:1) and `[1]` and [9]."));
        assert!(linked.contains("array[1]"));

        assert_eq!(
            cs_summary_text("Answer [1].\n\nSources:\n1. https://example.com".to_string()),
            "Answer."
        );
        assert_eq!(cs_source_split_label(2, 3), "2 in Vesper · 3 from the web");
    }

    #[test]
    fn extracts_deduped_gallery_publisher_urls_without_cdn_or_nested_fences() {
        let md = "\
Two premiere looks:

```gallery
{
  \"title\": \"Dune: Part Three looks\",
  \"items\": [
    {\"image\": \"https://cdn.example.com/look1.jpg\", \"url\": \"https://www.wmagazine.com/fashion/florence-pugh-dune-part-3-red-carpet-looks-photos\", \"caption\": \"Look 1\"},
    {\"image\": \"https://cdn.example.com/look2.jpg\", \"url\": \"https://www.wmagazine.com/fashion/florence-pugh-dune-part-3-red-carpet-looks-photos\", \"caption\": \"Look 2\", \"source\": \"W Magazine\"},
    {\"image\": \"https://cdn.example.com/orphan.jpg\", \"caption\": \"CDN only\"},
    {\"image\": \"https://cdn.example.com/vogue.jpg\", \"url\": \"https://www.vogue.com/article/example\", \"caption\": \"Look 3\", \"source\": \"Vogue\"}
  ]
}
```

````markdown
```gallery
{\"items\":[{\"url\":\"https://nested.example.com/ignored\",\"source\":\"Nested\"}]}
```
````

[Source — W Magazine](https://www.wmagazine.com/fashion/florence-pugh-dune-part-3-red-carpet-looks-photos)";

        let sources = cs_extract_gallery_sources(md.to_string());
        assert_eq!(sources.len(), 2);
        assert_eq!(
            sources[0].url,
            "https://www.wmagazine.com/fashion/florence-pugh-dune-part-3-red-carpet-looks-photos"
        );
        assert_eq!(sources[0].title, "W Magazine");
        assert_eq!(sources[0].number, None);
        assert_eq!(sources[1].url, "https://www.vogue.com/article/example");
        assert_eq!(sources[1].title, "Vogue");

        // Unclosed fence and invalid JSON are ignored.
        assert!(
            cs_extract_gallery_sources(
                "```gallery\n{\"items\":[{\"url\":\"https://example.com\"}]}".to_string()
            )
            .is_empty()
        );
        assert!(cs_extract_gallery_sources("~~~gallery\nnot-json\n~~~".to_string()).is_empty());
    }

    #[test]
    fn parses_mentions_ignoring_emails_inline_code_and_fences() {
        let text = "Hey @Tech Lead and @Meow, check foo@bar.com and `@Dr. Mara`!\n```\n@IgnoredInFence\n```\nAlso ping @Dr. Mara please.";
        let mentions = cs_parse_mentions(
            text.to_string(),
            vec![
                "Tech Lead".to_string(),
                "Dr. Mara".to_string(),
                "Meow".to_string(),
            ],
        );
        assert_eq!(mentions, vec!["Tech Lead", "Meow", "Dr. Mara"]);
    }

    #[test]
    fn parses_segments_callouts_checklists_and_fallbacks() {
        let md = "\
Intro [1].

> [!warning]- Collapsed
> Body [1]

- [ ] First
- [x] Second

```chart
not valid json
```

```choices
Only one
- Lone
```

```canvas
not-a-uuid
```

```recommend
https://example.com/a
First rec
```

```recommend
https://example.com/b
Second rec
```

```followups
- Next | detail | send
```

Sources:
1. [Doc](https://example.com)
";
        let parsed = cs_parse_message(md.to_string(), true, vec![], Some(true), false);
        assert_eq!(parsed.sources.len(), 1);
        // Segments: markdown("Intro [1](cite:1)."), callout, checklist, SpecialFence(chart),
        //           markdown(choices+canvas fallback merged), RecommendGroup(2)
        assert_eq!(parsed.segments.len(), 6);
        assert!(matches!(
            &parsed.segments[0],
            CsSegment::Markdown { text } if text.contains("[1](cite:1)")
        ));
        assert!(matches!(
            &parsed.segments[1],
            CsSegment::Callout {
                kind: RbCalloutKind::Warning,
                collapsible: true,
                default_collapsed: true,
                body,
                ..
            } if body == "Body [1](cite:1)"
        ));
        assert!(matches!(
            &parsed.segments[2],
            CsSegment::Checklist { items } if items.len() == 2 && items[0].index == 0 && items[1].default_checked
        ));
        assert!(matches!(
            &parsed.segments[3],
            CsSegment::SpecialFence { kind, .. } if kind == "chart"
        ));
        assert!(matches!(
            &parsed.segments[4],
            CsSegment::Markdown { text } if text.contains("Only one") && text.contains("not-a-uuid")
        ));
        assert!(matches!(
            &parsed.segments[5],
            CsSegment::RecommendGroup { sources } if sources.len() == 2
        ));
    }

    #[test]
    fn transcript_window_and_scroll_lock_rules() {
        assert_eq!(
            cs_transcript_load_state(false, false, true),
            CsTranscriptLoadState::Loading
        );
        assert_eq!(
            cs_transcript_load_state(false, true, true),
            CsTranscriptLoadState::Error
        );
        assert_eq!(
            cs_transcript_load_state(true, false, true),
            CsTranscriptLoadState::Ready
        );
        assert_eq!(
            cs_transcript_visible_range(100, 30),
            CsVisibleRange {
                start: 70,
                end: 100
            }
        );
        assert_eq!(cs_transcript_hidden_count(100, 30), 70);
        assert_eq!(cs_transcript_expanded_limit(30, 100, 30), 60);
        assert_eq!(cs_transcript_adjusted_limit_for_append(60, 80, 82), 62);
        assert_eq!(
            cs_transcript_earlier_button_label(70, 30),
            "Show 30 earlier messages (70 hidden)"
        );
        assert_eq!(
            cs_scroll_distance_from_bottom(2000.0, 600.0, 900.0, 40.0),
            540.0
        );
        assert_eq!(cs_scroll_jump_pill_label(3, true), "3 new replies");
        assert_eq!(cs_scroll_jump_pill_label(0, true), "Follow reply");
    }

    #[test]
    fn valid_space_move_fences_become_cards_and_invalid_ones_stay_markdown() {
        let md = "Intro\n\n```space-move\nnew: Car shopping\nKeep it together.\n```\n\n```space-move\nnew:\n```";
        let parsed = cs_parse_transcript_segments(md.into(), vec![], false, false);
        assert_eq!(parsed.segments.len(), 3);
        assert!(matches!(
            &parsed.segments[1],
            CsSegment::SpecialFence { kind, source, .. }
                if kind == "space-move" && source.starts_with("new: Car shopping")
        ));
        assert!(matches!(
            &parsed.segments[2],
            CsSegment::Markdown { text } if text.contains("```space-move")
        ));
    }

    #[test]
    fn normalizes_hero_alias_to_briefing_rich_block_segment() {
        let md = "Intro\n\n```hero\n{\"headline\":\"Spotlight\"}\n```\n\n```briefing\n{\"items\":[{\"headline\":\"One\"}]}\n```";
        let parsed = cs_parse_transcript_segments(md.into(), vec![], false, false);
        assert_eq!(parsed.segments.len(), 3);
        assert!(matches!(
            &parsed.segments[1],
            CsSegment::RichBlockFence { kind, .. } if kind == "briefing"
        ));
        assert!(matches!(
            &parsed.segments[2],
            CsSegment::RichBlockFence { kind, .. } if kind == "briefing"
        ));
    }

    #[test]
    fn streaming_source_horizon_hides_partial_links_and_respects_code_fences() {
        // Heading just arrived: hide heading immediately and enter horizon mode.
        let r1 = cs_split_streaming_source_list("Ready with one caveat.\n\nSources:".into());
        assert!(r1.in_sources_horizon);
        assert_eq!(r1.body, "Ready with one caveat.");
        assert!(r1.sources.is_empty());

        // Partial second link mid-token: keep complete source #1, hide incomplete source #2.
        let r2 = cs_split_streaming_source_list(
            "Ready with one caveat.\n\nSources:\n1. [Checklist](https://example.com/a)\n2. [PR #1155](https://github.com/liam".into(),
        );
        assert!(r2.in_sources_horizon);
        assert_eq!(r2.body, "Ready with one caveat.");
        assert_eq!(r2.sources.len(), 1);
        assert_eq!(r2.sources[0].title, "Checklist");
        assert_eq!(r2.sources[0].number, Some(1));

        // Mention inside an open code fence must never trigger the Sources horizon.
        let fenced = "Example:\n```md\nSources:\n1. [Fake](https://example.com)\n".into();
        let r3 = cs_split_streaming_source_list(fenced);
        assert!(!r3.in_sources_horizon);
        assert!(r3.sources.is_empty());

        // Heading followed by regular prose must stay literal.
        let prose = "Intro\n\nSources:\nWe should double-check the timestamp guard next.".into();
        let r4 = cs_split_streaming_source_list(prose);
        assert!(!r4.in_sources_horizon);
        assert!(r4.sources.is_empty());
    }
}
