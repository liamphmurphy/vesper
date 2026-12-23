//! Streaming markdown stabilization and progressive rich-block inspection, ported from
//! `ChatStreamingMarkdownLogic` in `macos/Sources/VesperCore/Native/Chat/ChatStreamStore.swift`.
//!
//! Keeps code fences highlighting cleanly while streaming, holds back partial opening delimiters
//! and ambiguous opener prefixes, strips silent fences (`followups`), and peeks live metadata
//! (title, subtype, byte/line counts, and milestone chips) from unclosed rich-block fences.

use std::sync::{Arc, Mutex};

mod preview;
pub use preview::{preview_csv_source, preview_source};

const RICH_FENCE_LANGUAGES: &[&str] = &[
    // Core visualization & interactive fences
    "ui",
    "chart",
    "stats",
    "forecast",
    "scoreboard",
    "diff",
    "compare",
    "timeline",
    "waterfall",
    "tree",
    "compare-images",
    "graph",
    "plot",
    "map",
    "datatable",
    "data-table",
    "code-group",
    "kv",
    "json-tree",
    "http",
    "tabs",
    "details",
    "choices",
    "recommend",
    "gallery",
    "product",
    "workflow-run",
    "space-move",
    "mermaid",
    "svg-image",
    "svg-steps",
    "app",
    "html-app",
    "canvas",
    "pdf",
    "research-plan",
    "mockup",
    "math",
    "base",
    "sheet-range",
    "sheet-chart",
    // ChatRichBlockKind (all 24 tags + hero alias)
    "run",
    "stacktrace",
    "changeset",
    "flame",
    "logs",
    "cron",
    "code-tour",
    "estimate",
    "decision",
    "positions",
    "palette",
    "gauge",
    "annotate",
    "ask",
    "quiz",
    "week",
    "workout",
    "recipe",
    "itinerary",
    "briefing",
    "hero",
    "statblock",
    "initiative",
    "handout",
    "scene",
];

/// Trailing metadata fences stripped server-side before saving. Held back silently while
/// streaming (no placeholder card, no raw fence flash) and stripped once closed.
const SILENT_FENCE_LANGUAGES: &[&str] = &["followups"];

/// Visual archetype used by streaming rich-block placeholders to draw a kind-appropriate
/// blueprint skeleton before the finished visual mounts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RbStreamingVisualCategory {
    Chart,
    Diagram,
    Table,
    Stats,
    Timeline,
    Map,
    Media,
    Code,
    Generic,
}

/// One live-detected structural milestone chip shown on a streaming rich-block placeholder
/// (for example `type: bar ✓`, `title ✓`, `nodes (4) ✓`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbStreamingRichBlockChip {
    pub id: String,
    pub label: String,
    pub is_parsed: bool,
}

/// Live metadata peeked from an in-progress (unclosed) rich visualization fence while tokens
/// stream, allowing the UI to render a stable blueprint skeleton, extracted title, parsed chips,
/// and an optional raw-source peek without flashing raw JSON into the transcript.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbStreamingPendingRichBlock {
    pub kind: String,
    pub title: Option<String>,
    pub subtype: Option<String>,
    pub byte_count: i64,
    pub line_count: i64,
    pub chips: Vec<RbStreamingRichBlockChip>,
    pub raw_body: String,
}

/// Display-safe view of a live streaming markdown reply.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbStreamingMarkdownDisplay {
    pub markdown: String,
    pub pending_rich_block: Option<RbStreamingPendingRichBlock>,
}

/// Every rich-block fence language tag recognized during streaming, including all 24
/// `ChatRichBlockKind` tags (plus the `hero` alias for `briefing`).
#[uniffi::export]
pub fn rb_streaming_rich_fence_languages() -> Vec<String> {
    RICH_FENCE_LANGUAGES
        .iter()
        .map(|s| (*s).to_string())
        .collect()
}

/// Stabilizes in-progress streaming markdown so code fences highlight live and incomplete rich
/// visualization fences (`chart`, `diff`, `mermaid`, `app`, etc.) render as a stable placeholder
/// until their closing delimiter arrives.
#[uniffi::export]
pub fn rb_streaming_prepare_for_display(raw: String) -> RbStreamingMarkdownDisplay {
    vesper_client_foundation::ffi_guard::catch_ffi_unwind(
        "rb_streaming_prepare_for_display",
        || streaming_prepare_for_display_impl(&raw),
        |_| RbStreamingMarkdownDisplay {
            markdown: raw.clone(),
            pending_rich_block: None,
        },
    )
}

fn streaming_prepare_for_display_impl(raw: &str) -> RbStreamingMarkdownDisplay {
    if raw.is_empty() {
        return RbStreamingMarkdownDisplay {
            markdown: String::new(),
            pending_rich_block: None,
        };
    }

    // Fast path: if the buffer contains no 3+ fence opener anywhere, avoid allocating `Vec<&str>`
    // and only check the final line for a 1–2 char partial fence delimiter.
    if !raw.contains("```") && !raw.contains("~~~") {
        if !raw.ends_with('\n') {
            let last_line_start = raw.rfind('\n').map_or(0, |i| i + 1);
            if is_partial_fence_delimiter_only(&raw[last_line_start..]) {
                let prefix = if last_line_start == 0 {
                    String::new()
                } else {
                    raw[..last_line_start - 1].trim_end().to_string()
                };
                return RbStreamingMarkdownDisplay {
                    markdown: prefix,
                    pending_rich_block: None,
                };
            }
        }
        return RbStreamingMarkdownDisplay {
            markdown: raw.to_string(),
            pending_rich_block: None,
        };
    }

    let lines: Vec<&str> = raw.split('\n').collect();
    let mut visible_lines: Vec<&str> = Vec::with_capacity(lines.len());
    let mut open_fence_char: Option<char> = None;
    let mut open_fence_len: usize = 0;
    let mut open_fence_line_index: usize = 0;
    let mut open_fence_visible_start: usize = 0;
    let mut open_fence_lang = String::new();
    let mut open_fence_rest = String::new();
    let mut stripped_silent_fence = false;

    for (idx, &line) in lines.iter().enumerate() {
        let trimmed = line.trim_start_matches([' ', '\t']);
        if let Some(first) = trimmed.chars().next()
            && (first == '`' || first == '~')
        {
            let run_len = trimmed.bytes().take_while(|&b| b == first as u8).count();
            if run_len >= 3 {
                let rest = trim_horizontal_whitespace(&trimmed[run_len..]);
                if let Some(active_char) = open_fence_char {
                    if first == active_char && run_len >= open_fence_len && rest.is_empty() {
                        let was_silent = is_silent_fence(&open_fence_lang);
                        if was_silent {
                            stripped_silent_fence = true;
                        } else {
                            visible_lines.push(line);
                        }
                        open_fence_char = None;
                        open_fence_len = 0;
                        open_fence_lang.clear();
                        open_fence_rest.clear();
                        continue;
                    }
                } else if !(first == '`' && rest.contains('`')) {
                    let lang = rest
                        .split_whitespace()
                        .next()
                        .map(str::to_lowercase)
                        .unwrap_or_default();
                    open_fence_char = Some(first);
                    open_fence_len = run_len;
                    open_fence_line_index = idx;
                    open_fence_visible_start = visible_lines.len();
                    open_fence_rest = rest.to_string();
                    open_fence_lang = lang;
                    if !is_silent_fence(&open_fence_lang) {
                        visible_lines.push(line);
                    }
                    continue;
                }
            }
        }
        if open_fence_char.is_none() || !is_silent_fence(&open_fence_lang) {
            visible_lines.push(line);
        }
    }

    // No 3+ char fence is open. Still hold back a trailing 1–2 backtick/tilde line (before
    // newline) so the opening delimiter of an incoming rich or silent fence never flashes ticks.
    let Some(active_char) = open_fence_char else {
        if !raw.ends_with('\n')
            && let Some(&last_line) = visible_lines.last()
            && is_partial_fence_delimiter_only(last_line)
        {
            let prefix = trimmed_prefix(&visible_lines, visible_lines.len() - 1);
            return RbStreamingMarkdownDisplay {
                markdown: prefix,
                pending_rich_block: None,
            };
        }
        if stripped_silent_fence {
            let cleaned = trimmed_prefix(&visible_lines, visible_lines.len());
            return RbStreamingMarkdownDisplay {
                markdown: cleaned,
                pending_rich_block: None,
            };
        }
        return RbStreamingMarkdownDisplay {
            markdown: raw.to_string(),
            pending_rich_block: None,
        };
    };

    if is_silent_fence(&open_fence_lang) {
        let prefix = trimmed_prefix(&visible_lines, open_fence_visible_start);
        return RbStreamingMarkdownDisplay {
            markdown: prefix,
            pending_rich_block: None,
        };
    }

    if is_rich_fence(&open_fence_lang) {
        let prefix = trimmed_prefix(&visible_lines, open_fence_visible_start);
        let raw_body = if open_fence_line_index + 1 < lines.len() {
            lines[open_fence_line_index + 1..].join("\n")
        } else {
            String::new()
        };
        let pending = inspect_pending_rich_block_impl(&open_fence_lang, &raw_body);
        return RbStreamingMarkdownDisplay {
            markdown: prefix,
            pending_rich_block: Some(pending),
        };
    }

    // Still streaming the fence opener line itself (no newline yet): hold it back while empty
    // or while the partial info tag could still complete into a rich or silent fence (e.g. ```c,
    // ```fo, ```mer). Regular languages like ```swift fall through immediately once unambiguous.
    let is_unfinished_opener_line =
        open_fence_line_index == lines.len() - 1 && !raw.ends_with('\n');
    if is_unfinished_opener_line {
        let single_token = !open_fence_rest.chars().any(char::is_whitespace);
        if open_fence_lang.is_empty()
            || (single_token && is_potential_rich_fence_prefix(&open_fence_lang))
        {
            let prefix = trimmed_prefix(&visible_lines, open_fence_visible_start);
            return RbStreamingMarkdownDisplay {
                markdown: prefix,
                pending_rich_block: None,
            };
        }
    }

    // Regular code block: auto-close so syntax highlighting streams cleanly line by line.
    let mut base = if stripped_silent_fence {
        visible_lines.join("\n")
    } else {
        raw.to_string()
    };
    if !base.ends_with('\n') {
        base.push('\n');
    }
    for _ in 0..open_fence_len {
        base.push(active_char);
    }
    RbStreamingMarkdownDisplay {
        markdown: base,
        pending_rich_block: None,
    }
}

/// Incremental fence scanner used by `CsStreamStore` and `RbStreamingDisplayBuffer` so
/// preparing streaming markdown scans only newly appended lines (O(|delta|)) rather than
/// re-splitting and scanning the entire growing reply from line 0 on every flush/tick.
#[derive(Debug, Clone, Default)]
pub struct StreamingFenceState {
    preview_revision: usize,
    scanned_bytes: usize,
    visible_prefix: String,
    has_visible_lines: bool,
    open_fence: Option<OpenFenceState>,
    stripped_silent_fence: bool,
}

#[derive(Debug, Clone)]
struct OpenFenceState {
    ch: char,
    len: usize,
    lang: String,
    visible_byte_start: usize,
    body_raw_start: usize,
}

impl OpenFenceState {
    fn media(&self) -> bool {
        matches!(
            self.lang.as_str(),
            "gallery" | "product" | "recommend" | "briefing" | "hero" | "ui"
        )
    }
}

impl StreamingFenceState {
    pub fn reset(&mut self) {
        self.preview_revision = 0;
        self.scanned_bytes = 0;
        self.visible_prefix.clear();
        self.has_visible_lines = false;
        self.open_fence = None;
        self.stripped_silent_fence = false;
    }

    fn push_visible_line(&mut self, line: &str) {
        if self.has_visible_lines {
            self.visible_prefix.push('\n');
        }
        self.visible_prefix.push_str(line);
        self.has_visible_lines = true;
    }

    /// Live status only needs the fence tag, without inspecting or copying its body.
    pub fn pending_kind(&self) -> Option<&str> {
        self.open_fence
            .as_ref()
            .map(|f| f.lang.as_str())
            .filter(|lang| is_rich_fence(lang))
    }

    /// The last completed media fence or source line. An unterminated
    /// closing delimiter may be followed by a pause before the next token.
    pub fn preview_revision(&self, raw: &str) -> usize {
        if let Some(active) = &self.open_fence
            && active.media()
            && let Some(tail) = raw.get(self.scanned_bytes..)
        {
            let line = tail.trim();
            if line.len() >= active.len && line.bytes().all(|b| b == active.ch as u8) {
                return self.scanned_bytes + active.len;
            }
        }
        self.preview_revision
    }

    pub fn advance(&mut self, raw: &str) {
        if raw.len() < self.scanned_bytes {
            self.reset();
        }
        while let Some(rel_nl) = raw[self.scanned_bytes..].find('\n') {
            let line = &raw[self.scanned_bytes..self.scanned_bytes + rel_nl];
            let next_pos = self.scanned_bytes + rel_nl + 1;
            self.process_complete_line(line, next_pos);
            self.scanned_bytes = next_pos;
        }
    }

    fn process_complete_line(&mut self, line: &str, next_pos: usize) {
        let trimmed = line.trim_start_matches([' ', '\t']);
        if let Some(first) = trimmed.chars().next()
            && (first == '`' || first == '~')
        {
            let run_len = trimmed.bytes().take_while(|&b| b == first as u8).count();
            if run_len >= 3 {
                let rest = trim_horizontal_whitespace(&trimmed[run_len..]);
                if let Some(active) = &self.open_fence {
                    if first == active.ch && run_len >= active.len && rest.is_empty() {
                        if active.media() {
                            self.preview_revision = self.scanned_bytes + active.len;
                        }
                        if is_silent_fence(&active.lang) {
                            self.stripped_silent_fence = true;
                        } else {
                            self.push_visible_line(line);
                        }
                        self.open_fence = None;
                        return;
                    }
                } else if !(first == '`' && rest.contains('`')) {
                    let lang = rest
                        .split_whitespace()
                        .next()
                        .map(str::to_lowercase)
                        .unwrap_or_default();
                    let visible_byte_start = self.visible_prefix.len();
                    if !is_silent_fence(&lang) {
                        self.push_visible_line(line);
                    }
                    self.open_fence = Some(OpenFenceState {
                        ch: first,
                        len: run_len,
                        lang,
                        visible_byte_start,
                        body_raw_start: next_pos,
                    });
                    return;
                }
            }
        }
        if (self.open_fence.is_none()
            || self
                .open_fence
                .as_ref()
                .is_some_and(|active| active.lang == "ui"))
            && (line.contains("https://") || line.contains("http://"))
        {
            self.preview_revision = next_pos;
        }
        if self
            .open_fence
            .as_ref()
            .is_none_or(|active| !is_silent_fence(&active.lang))
        {
            self.push_visible_line(line);
        }
    }

    pub fn prepare(&self, raw: &str) -> RbStreamingMarkdownDisplay {
        if raw.is_empty() {
            return RbStreamingMarkdownDisplay {
                markdown: String::new(),
                pending_rich_block: None,
            };
        }

        let trailing = &raw[self.scanned_bytes..];
        let trimmed_trailing = trailing.trim_start_matches([' ', '\t']);
        let trailing_fence = trimmed_trailing
            .chars()
            .next()
            .filter(|&c| c == '`' || c == '~')
            .and_then(|first| {
                let run_len = trimmed_trailing
                    .bytes()
                    .take_while(|&b| b == first as u8)
                    .count();
                (run_len >= 3).then(|| {
                    let rest = trim_horizontal_whitespace(&trimmed_trailing[run_len..]);
                    (first, run_len, rest)
                })
            });

        // Case 1: A fence was already open before `trailing`.
        if let Some(active) = &self.open_fence {
            // Does `trailing` close the active fence?
            if let Some((first, run_len, rest)) = trailing_fence
                && first == active.ch
                && run_len >= active.len
                && rest.is_empty()
            {
                let was_silent = is_silent_fence(&active.lang);
                let stripped = self.stripped_silent_fence || was_silent;
                if stripped {
                    let mut out = self.visible_prefix.clone();
                    if !was_silent {
                        if self.has_visible_lines {
                            out.push('\n');
                        }
                        out.push_str(trailing);
                    }
                    return RbStreamingMarkdownDisplay {
                        markdown: out.trim_end().to_string(),
                        pending_rich_block: None,
                    };
                }
                return RbStreamingMarkdownDisplay {
                    markdown: raw.to_string(),
                    pending_rich_block: None,
                };
            }

            if is_silent_fence(&active.lang) {
                return RbStreamingMarkdownDisplay {
                    markdown: self.visible_prefix[..active.visible_byte_start]
                        .trim_end()
                        .to_string(),
                    pending_rich_block: None,
                };
            }

            if is_rich_fence(&active.lang) {
                let prefix = self.visible_prefix[..active.visible_byte_start]
                    .trim_end()
                    .to_string();
                let raw_body = &raw[active.body_raw_start..];
                let pending = inspect_pending_rich_block_impl(&active.lang, raw_body);
                return RbStreamingMarkdownDisplay {
                    markdown: prefix,
                    pending_rich_block: Some(pending),
                };
            }

            // Regular open code block: auto-close so syntax highlighting streams cleanly.
            let mut base = if self.stripped_silent_fence {
                let mut out = self.visible_prefix.clone();
                if self.has_visible_lines {
                    out.push('\n');
                }
                out.push_str(trailing);
                out
            } else {
                raw.to_string()
            };
            if !base.ends_with('\n') {
                base.push('\n');
            }
            for _ in 0..active.len {
                base.push(active.ch);
            }
            return RbStreamingMarkdownDisplay {
                markdown: base,
                pending_rich_block: None,
            };
        }

        // Case 2: No fence was open before `trailing`, check if `trailing` opens one.
        if let Some((first, run_len, rest)) = trailing_fence
            && !(first == '`' && rest.contains('`'))
        {
            let lang = rest
                .split_whitespace()
                .next()
                .map(str::to_lowercase)
                .unwrap_or_default();
            if is_silent_fence(&lang) {
                return RbStreamingMarkdownDisplay {
                    markdown: self.visible_prefix.trim_end().to_string(),
                    pending_rich_block: None,
                };
            }
            if is_rich_fence(&lang) {
                let prefix = self.visible_prefix.trim_end().to_string();
                let pending = inspect_pending_rich_block_impl(&lang, "");
                return RbStreamingMarkdownDisplay {
                    markdown: prefix,
                    pending_rich_block: Some(pending),
                };
            }
            let single_token = !rest.chars().any(char::is_whitespace);
            if lang.is_empty() || (single_token && is_potential_rich_fence_prefix(&lang)) {
                return RbStreamingMarkdownDisplay {
                    markdown: self.visible_prefix.trim_end().to_string(),
                    pending_rich_block: None,
                };
            }
            let mut base = if self.stripped_silent_fence {
                let mut out = self.visible_prefix.clone();
                if self.has_visible_lines {
                    out.push('\n');
                }
                out.push_str(trailing);
                out
            } else {
                raw.to_string()
            };
            if !base.ends_with('\n') {
                base.push('\n');
            }
            for _ in 0..run_len {
                base.push(first);
            }
            return RbStreamingMarkdownDisplay {
                markdown: base,
                pending_rich_block: None,
            };
        }

        // Case 3: No open fence anywhere.
        if !raw.ends_with('\n') && is_partial_fence_delimiter_only(trailing) {
            return RbStreamingMarkdownDisplay {
                markdown: self.visible_prefix.trim_end().to_string(),
                pending_rich_block: None,
            };
        }
        if self.stripped_silent_fence {
            let mut out = self.visible_prefix.clone();
            if self.has_visible_lines {
                out.push('\n');
            }
            out.push_str(trailing);
            return RbStreamingMarkdownDisplay {
                markdown: out.trim_end().to_string(),
                pending_rich_block: None,
            };
        }
        RbStreamingMarkdownDisplay {
            markdown: raw.to_string(),
            pending_rich_block: None,
        }
    }
}

#[derive(Default)]
struct DisplayBufferInner {
    raw: String,
    fence: StreamingFenceState,
}

/// Stateful UniFFI streaming markdown display buffer for the 40 Hz pacer.
/// Accepts appended chunks (or full resets) and scans only newly completed lines per tick.
#[derive(Default, uniffi::Object)]
pub struct RbStreamingDisplayBuffer {
    inner: Mutex<DisplayBufferInner>,
}

#[uniffi::export]
impl RbStreamingDisplayBuffer {
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn reset(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.raw.clear();
        inner.fence.reset();
    }

    pub fn append_and_prepare(&self, chunk: String) -> RbStreamingMarkdownDisplay {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !chunk.is_empty() {
            inner.raw.push_str(&chunk);
            let inner_ref = &mut *inner;
            inner_ref.fence.advance(&inner_ref.raw);
        }
        inner.fence.prepare(&inner.raw)
    }

    pub fn replace_and_prepare(&self, raw: String) -> RbStreamingMarkdownDisplay {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.raw = raw;
        inner.fence.reset();
        let inner_ref = &mut *inner;
        inner_ref.fence.advance(&inner_ref.raw);
        inner.fence.prepare(&inner.raw)
    }
}

/// Incrementally peeks structural metadata (title, subtype, byte/line counts, and progressive
/// field chips) from an unclosed rich block body. Linear-time and safe on arbitrary partial input.
#[uniffi::export]
pub fn rb_streaming_inspect_pending_rich_block(
    kind: String,
    raw_body: String,
) -> RbStreamingPendingRichBlock {
    inspect_pending_rich_block_impl(&kind, &raw_body)
}

#[uniffi::export]
pub fn rb_streaming_canonical_kind(kind: String) -> String {
    canonical_kind_str(&kind)
}

#[uniffi::export]
pub fn rb_streaming_visual_category(kind: String) -> RbStreamingVisualCategory {
    visual_category_str(&kind)
}

/// Stable target height in points for the streaming placeholder card so the transcript
/// avoids jarring scroll jumps when the finished visual mounts.
#[uniffi::export]
pub fn rb_streaming_preferred_placeholder_height(kind: String) -> f64 {
    match canonical_kind_str(&kind).as_str() {
        "forecast" => return 360.,
        "scoreboard" => return 164.,
        _ => {}
    }
    match visual_category_str(&kind) {
        RbStreamingVisualCategory::Chart
        | RbStreamingVisualCategory::Diagram
        | RbStreamingVisualCategory::Map => 228.0,
        RbStreamingVisualCategory::Table
        | RbStreamingVisualCategory::Timeline
        | RbStreamingVisualCategory::Code => 196.0,
        RbStreamingVisualCategory::Stats
        | RbStreamingVisualCategory::Media
        | RbStreamingVisualCategory::Generic => 154.0,
    }
}

#[uniffi::export]
pub fn rb_streaming_badge_label(kind: String) -> String {
    match canonical_kind_str(&kind).as_str() {
        "datatable" => "TABLE".to_string(),
        "code-group" => "CODE".to_string(),
        "json-tree" => "JSON".to_string(),
        "compare-images" => "COMPARE".to_string(),
        "svg-image" | "svg-steps" => "SVG".to_string(),
        "workflow-run" => "WORKFLOW".to_string(),
        "space-move" => "SPACE".to_string(),
        "research-plan" => "PLAN".to_string(),
        "sheet-range" => "SHEET".to_string(),
        "sheet-chart" => "CHART".to_string(),
        _ => kind.to_uppercase(),
    }
}

#[uniffi::export]
pub fn rb_streaming_placeholder_label(kind: String) -> String {
    match canonical_kind_str(&kind).as_str() {
        "chart" | "sheet-chart" => "Rendering chart…".to_string(),
        "stats" => "Building metrics…".to_string(),
        "diff" => "Preparing diff…".to_string(),
        "compare" => "Building comparison…".to_string(),
        "timeline" => "Building timeline…".to_string(),
        "tree" => "Building tree…".to_string(),
        "graph" | "mermaid" => "Drawing diagram…".to_string(),
        "plot" => "Plotting function…".to_string(),
        "map" => "Preparing map…".to_string(),
        "datatable" | "sheet-range" | "base" => "Formatting table…".to_string(),
        "code-group" => "Preparing code tabs…".to_string(),
        "kv" | "json-tree" | "http" => "Formatting inspector block…".to_string(),
        "app" => "Building interactive app…".to_string(),
        "svg-image" | "svg-steps" => "Drawing illustration…".to_string(),
        "choices" => "Preparing options…".to_string(),
        "forecast" => "Preparing hourly forecast…".to_string(),
        "scoreboard" => "Preparing scores…".to_string(),
        "gallery" | "product" => "Preparing cards…".to_string(),
        "briefing" => "Composing briefing…".to_string(),
        "mockup" => "Rendering mockup…".to_string(),
        "math" => "Typesetting math…".to_string(),
        _ => match kind.to_lowercase().as_str() {
            "run" => "Formatting command output…".to_string(),
            "stacktrace" => "Reading the stack trace…".to_string(),
            "changeset" => "Listing changes…".to_string(),
            "flame" => "Building flame graph…".to_string(),
            "logs" => "Formatting logs…".to_string(),
            "cron" => "Reading the schedule…".to_string(),
            "code-tour" => "Preparing code tour…".to_string(),
            "estimate" => "Building estimate…".to_string(),
            "decision" => "Writing up the decision…".to_string(),
            "positions" => "Lining up positions…".to_string(),
            "palette" => "Mixing palette…".to_string(),
            "gauge" => "Measuring progress…".to_string(),
            "annotate" => "Annotating image…".to_string(),
            "ask" => "Preparing questions…".to_string(),
            "quiz" => "Shuffling flashcards…".to_string(),
            "week" => "Laying out the week…".to_string(),
            "workout" => "Planning workout…".to_string(),
            "recipe" => "Writing recipe…".to_string(),
            "itinerary" => "Planning itinerary…".to_string(),
            "statblock" => "Writing stat block…".to_string(),
            "initiative" => "Rolling initiative…".to_string(),
            "handout" => "Inking the handout…".to_string(),
            "scene" => "Setting the scene…".to_string(),
            _ => format!("Preparing {kind}…"),
        },
    }
}

fn is_rich_fence(lang: &str) -> bool {
    RICH_FENCE_LANGUAGES.contains(&lang)
}

fn is_silent_fence(lang: &str) -> bool {
    SILENT_FENCE_LANGUAGES.contains(&lang)
}

fn is_horizontal_whitespace(c: char) -> bool {
    c.is_whitespace()
        && !matches!(
            c,
            '\n' | '\r' | '\u{000B}' | '\u{000C}' | '\u{0085}' | '\u{2028}' | '\u{2029}'
        )
}

fn trim_horizontal_whitespace(s: &str) -> &str {
    s.trim_matches(is_horizontal_whitespace)
}

/// True when a standalone trailing line contains only 1–2 fence characters (`` ` `` or `~`) plus
/// optional leading indentation — e.g. the first tokens of an incoming ```` ```chart ```` line.
fn is_partial_fence_delimiter_only(line: &str) -> bool {
    let trimmed = line.trim_start_matches([' ', '\t']);
    let Some(first) = trimmed.chars().next() else {
        return false;
    };
    if first != '`' && first != '~' {
        return false;
    }
    let run_len = trimmed.bytes().take_while(|&b| b == first as u8).count();
    (1..3).contains(&run_len) && run_len == trimmed.len()
}

fn is_potential_rich_fence_prefix(partial_lang: &str) -> bool {
    if partial_lang.is_empty() {
        return true;
    }
    RICH_FENCE_LANGUAGES
        .iter()
        .any(|lang| lang.starts_with(partial_lang))
        || SILENT_FENCE_LANGUAGES
            .iter()
            .any(|lang| lang.starts_with(partial_lang))
}

fn trimmed_prefix(lines: &[&str], before: usize) -> String {
    if before == 0 {
        return String::new();
    }
    lines[..before].join("\n").trim_end().to_string()
}

fn canonical_kind_str(kind: &str) -> String {
    let lower = kind.to_lowercase();
    match lower.as_str() {
        "data-table" => "datatable".to_string(),
        "waterfall" => "timeline".to_string(),
        "html-app" => "app".to_string(),
        "hero" => "briefing".to_string(),
        _ => lower,
    }
}

fn visual_category_str(kind: &str) -> RbStreamingVisualCategory {
    match canonical_kind_str(kind).as_str() {
        "chart" | "plot" | "sheet-chart" | "flame" | "gauge" => RbStreamingVisualCategory::Chart,
        "graph" | "mermaid" | "tree" | "svg-image" | "svg-steps" => {
            RbStreamingVisualCategory::Diagram
        }
        "datatable" | "compare" | "kv" | "json-tree" | "http" | "base" | "sheet-range"
        | "positions" | "decision" | "initiative" | "statblock" => RbStreamingVisualCategory::Table,
        "stats" | "estimate" => RbStreamingVisualCategory::Stats,
        "timeline" | "cron" | "week" | "itinerary" => RbStreamingVisualCategory::Timeline,
        "map" => RbStreamingVisualCategory::Map,
        "gallery" | "product" | "compare-images" | "recommend" | "pdf" | "mockup" | "palette"
        | "annotate" | "briefing" => RbStreamingVisualCategory::Media,
        "diff" | "code-group" | "app" | "math" | "run" | "stacktrace" | "changeset" | "logs"
        | "code-tour" => RbStreamingVisualCategory::Code,
        _ => RbStreamingVisualCategory::Generic,
    }
}

fn inspect_pending_rich_block_impl(kind: &str, raw_body: &str) -> RbStreamingPendingRichBlock {
    let non_empty_line_count = raw_body
        .split('\n')
        .filter(|line| !line.trim().is_empty())
        .count();
    let canonical = canonical_kind_str(kind);
    let title = extract_title(raw_body, &canonical);
    let subtype = extract_subtype(raw_body, &canonical);
    let chips = build_chips(
        &canonical,
        raw_body,
        title.as_deref(),
        subtype.as_deref(),
        non_empty_line_count,
    );
    RbStreamingPendingRichBlock {
        kind: kind.to_string(),
        title,
        subtype,
        byte_count: raw_body.len() as i64,
        line_count: non_empty_line_count as i64,
        chips,
        raw_body: raw_body.to_string(),
    }
}

fn strip_ascii_prefix_case_insensitive<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    if head.eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn extract_title(body: &str, canonical_kind: &str) -> Option<String> {
    if body.is_empty() {
        return None;
    }
    if canonical_kind == "mermaid" {
        for raw_line in body.split('\n') {
            let line = trim_horizontal_whitespace(raw_line);
            if let Some(idx) = line.find("%%") {
                let comment = trim_horizontal_whitespace(&line[idx + 2..]);
                if let Some(rest) = strip_ascii_prefix_case_insensitive(comment, "title:") {
                    let candidate = trim_horizontal_whitespace(rest);
                    if !candidate.is_empty() {
                        return Some(candidate.to_string());
                    }
                }
            } else if let Some(rest) = strip_ascii_prefix_case_insensitive(line, "title ") {
                let candidate = trim_horizontal_whitespace(rest);
                if !candidate.is_empty() {
                    return Some(candidate.to_string());
                }
            }
        }
        return None;
    }
    if let Some(json_title) = extract_json_string_value("title", body)
        && !json_title.is_empty()
    {
        return Some(json_title);
    }
    if canonical_kind == "briefing"
        && let Some(headline) = extract_json_string_value("headline", body)
        && !headline.is_empty()
    {
        return Some(headline);
    }
    if canonical_kind == "details"
        && let Some(summary) = extract_json_string_value("summary", body)
        && !summary.is_empty()
    {
        return Some(summary);
    }
    if canonical_kind == "http"
        && let Some(url) = extract_json_string_value("url", body)
        && !url.is_empty()
    {
        return Some(url);
    }
    if canonical_kind == "base" || canonical_kind == "kv" {
        for raw_line in body.split('\n') {
            let line = trim_horizontal_whitespace(raw_line);
            if let Some(rest) = strip_ascii_prefix_case_insensitive(line, "title:") {
                let val = rest
                    .trim_matches(|c: char| is_horizontal_whitespace(c) || c == '"' || c == '\'');
                if !val.is_empty() {
                    return Some(val.to_string());
                }
            }
        }
    }
    None
}

fn extract_subtype(body: &str, canonical_kind: &str) -> Option<String> {
    if body.is_empty() {
        return None;
    }
    if canonical_kind == "mermaid" {
        const KEYWORDS: &[&str] = &[
            "flowchart",
            "sequenceDiagram",
            "stateDiagram-v2",
            "stateDiagram",
            "classDiagram",
            "erDiagram",
            "xychart-beta",
            "graph",
        ];
        for raw_line in body.split('\n') {
            let line = trim_horizontal_whitespace(raw_line);
            if line.is_empty() || line.starts_with("%%") {
                continue;
            }
            for &kw in KEYWORDS {
                if line.starts_with(kw) {
                    return Some(kw.to_string());
                }
            }
            break;
        }
        return None;
    }
    if canonical_kind == "chart" {
        return extract_json_string_value("type", body);
    }
    if canonical_kind == "diff" {
        return extract_json_string_value("mode", body)
            .or_else(|| extract_json_string_value("language", body));
    }
    if canonical_kind == "http" {
        return extract_json_string_value("method", body);
    }
    None
}

fn chip(id: &str, label: impl Into<String>, is_parsed: bool) -> RbStreamingRichBlockChip {
    RbStreamingRichBlockChip {
        id: id.to_string(),
        label: label.into(),
        is_parsed,
    }
}

fn build_chips(
    canonical_kind: &str,
    body: &str,
    title: Option<&str>,
    subtype: Option<&str>,
    non_empty_lines: usize,
) -> Vec<RbStreamingRichBlockChip> {
    match canonical_kind {
        "chart" => {
            let has_categories = contains_json_key("categories", body)
                || contains_json_key("nodes", body)
                || contains_json_key("xLabels", body)
                || contains_json_key("days", body)
                || contains_json_key("items", body);
            let has_series = contains_json_key("series", body)
                || contains_json_key("values", body)
                || contains_json_key("links", body)
                || contains_json_key("matrix", body);
            let subtype_lower = subtype.map(str::to_lowercase);
            let data_label = match subtype_lower.as_deref() {
                Some("sankey") => "nodes",
                Some("waterfall") => "items",
                Some("heatmap") => "axes",
                Some("calendar-heatmap") => "days",
                _ => "categories",
            };
            let series_label = match subtype_lower.as_deref() {
                Some("sankey") => "links",
                Some("histogram" | "sparkline") => "values",
                Some("heatmap") => "matrix",
                _ => "series",
            };
            let type_label = match subtype {
                Some(s) => format!("type: {s}"),
                None => "type".to_string(),
            };
            vec![
                chip("type", type_label, subtype.is_some()),
                chip("title", "title", title.is_some()),
                chip("data", data_label, has_categories),
                chip("series", series_label, has_series),
            ]
        }
        "graph" => {
            let has_nodes = contains_json_key("nodes", body);
            let has_edges = contains_json_key("edges", body);
            let node_count = count_occurrences("\"id\"", body);
            let edge_count = count_occurrences("\"from\"", body);
            vec![
                chip("title", "title", title.is_some()),
                chip(
                    "nodes",
                    if node_count > 0 {
                        format!("nodes ({node_count})")
                    } else {
                        "nodes".to_string()
                    },
                    has_nodes,
                ),
                chip(
                    "edges",
                    if edge_count > 0 {
                        format!("edges ({edge_count})")
                    } else {
                        "edges".to_string()
                    },
                    has_edges,
                ),
            ]
        }
        "mermaid" => {
            let has_connections = body.contains("-->")
                || body.contains("->>")
                || body.contains("->")
                || body.contains("---");
            let has_steps = non_empty_lines >= 2;
            vec![
                chip("diagram", subtype.unwrap_or("diagram"), subtype.is_some()),
                chip(
                    "nodes",
                    if has_steps {
                        format!("steps ({})", (non_empty_lines - 1).max(1))
                    } else {
                        "steps".to_string()
                    },
                    has_steps,
                ),
                chip("edges", "connections", has_connections),
            ]
        }
        "stats" => {
            let has_items = contains_json_key("items", body);
            let count = count_occurrences("\"value\"", body);
            vec![
                chip("title", "title", title.is_some()),
                chip(
                    "items",
                    if count > 0 {
                        format!("metrics ({count})")
                    } else {
                        "metrics".to_string()
                    },
                    has_items && count > 0,
                ),
                chip("deltas", "deltas", contains_json_key("delta", body)),
            ]
        }
        "datatable" => {
            let has_columns = contains_json_key("columns", body);
            let has_rows = contains_json_key("rows", body);
            let col_count = count_occurrences("\"key\"", body);
            vec![
                chip("title", "title", title.is_some()),
                chip(
                    "columns",
                    if col_count > 0 {
                        format!("columns ({col_count})")
                    } else {
                        "columns".to_string()
                    },
                    has_columns,
                ),
                chip("rows", "rows", has_rows),
            ]
        }
        "timeline" => {
            let has_items = contains_json_key("items", body);
            let count = count_occurrences("\"label\"", body);
            vec![
                chip("title", "title", title.is_some()),
                chip(
                    "items",
                    if count > 0 {
                        format!("items ({count})")
                    } else {
                        "items".to_string()
                    },
                    has_items && count > 0,
                ),
                chip(
                    "dates",
                    "schedule",
                    contains_json_key("start", body) || contains_json_key("at", body),
                ),
            ]
        }
        "compare" => {
            let has_options = contains_json_key("options", body);
            let has_criteria = contains_json_key("criteria", body);
            vec![
                chip("title", "title", title.is_some()),
                chip("options", "options", has_options),
                chip("criteria", "criteria", has_criteria),
            ]
        }
        "map" => {
            let has_pins = contains_json_key("pins", body);
            let pin_count = count_occurrences("\"lat\"", body);
            vec![
                chip("title", "title", title.is_some()),
                chip(
                    "pins",
                    if pin_count > 0 {
                        format!("pins ({pin_count})")
                    } else {
                        "pins".to_string()
                    },
                    has_pins && pin_count > 0,
                ),
                chip("routes", "routes", contains_json_key("routes", body)),
            ]
        }
        "plot" => {
            let has_domain = contains_json_key("xDomain", body);
            let has_functions = contains_json_key("functions", body);
            let fn_count = count_occurrences("\"expr\"", body);
            vec![
                chip("title", "title", title.is_some()),
                chip("domain", "domain", has_domain),
                chip(
                    "functions",
                    if fn_count > 0 {
                        format!("functions ({fn_count})")
                    } else {
                        "functions".to_string()
                    },
                    has_functions,
                ),
            ]
        }
        "app" => {
            let lower = body.to_lowercase();
            vec![
                chip(
                    "markup",
                    "markup",
                    lower.contains("<html") || lower.contains("<body") || lower.contains("<div"),
                ),
                chip("styles", "styles", lower.contains("<style")),
                chip("script", "script", lower.contains("<script")),
            ]
        }
        "briefing" => {
            let has_items = contains_json_key("items", body)
                || contains_json_key("stories", body)
                || contains_json_key("headline", body);
            let story_count = count_occurrences("\"headline\"", body);
            vec![
                chip("title", "title", title.is_some()),
                chip(
                    "items",
                    if story_count > 0 {
                        format!("stories ({story_count})")
                    } else {
                        "stories".to_string()
                    },
                    has_items,
                ),
                chip(
                    "links",
                    "links",
                    contains_json_key("url", body) || contains_json_key("image", body),
                ),
            ]
        }
        "svg-image" | "svg-steps" => {
            let lower = body.to_lowercase();
            vec![
                chip("canvas", "svg", lower.contains("<svg")),
                chip(
                    "shapes",
                    "shapes",
                    lower.contains("<path")
                        || lower.contains("<rect")
                        || lower.contains("<circle")
                        || lower.contains("<g"),
                ),
                chip("labels", "labels", lower.contains("<text")),
            ]
        }
        _ => vec![
            chip(
                "title",
                if title.is_some() { "title" } else { "header" },
                title.is_some() || non_empty_lines >= 1,
            ),
            chip(
                "spec",
                if non_empty_lines > 0 {
                    format!("{non_empty_lines} lines")
                } else {
                    "spec".to_string()
                },
                non_empty_lines > 0,
            ),
        ],
    }
}

fn contains_json_key(key: &str, text: &str) -> bool {
    let needle = format!("\"{key}\"");
    text.contains(&needle)
}

fn count_occurrences(needle: &str, haystack: &str) -> usize {
    if needle.is_empty() || haystack.is_empty() {
        return 0;
    }
    haystack.matches(needle).count()
}

/// Extracts the first complete JSON string literal value for `"key": "..."`, unescaping common
/// sequences without allocating regexes or failing on incomplete JSON tails.
fn extract_json_string_value(key: &str, text: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let mut search_start = 0;
    while let Some(rel) = text[search_start..].find(&needle) {
        let after_key = search_start + rel + needle.len();
        let mut chars = text[after_key..].chars().peekable();
        while chars.peek().is_some_and(|c| c.is_whitespace()) {
            chars.next();
        }
        if chars.next() != Some(':') {
            search_start = after_key;
            continue;
        }
        while chars.peek().is_some_and(|c| c.is_whitespace()) {
            chars.next();
        }
        if chars.next() != Some('"') {
            search_start = after_key;
            continue;
        }
        let mut out = String::new();
        let mut escaped = false;
        for ch in chars {
            if escaped {
                match ch {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    '/' => out.push('/'),
                    'n' | 't' => out.push(' '),
                    other => out.push(other),
                }
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                return Some(out.trim().to_string());
            } else {
                out.push(ch);
            }
        }
        // Value string is still streaming (unclosed quote); wait until the closing quote arrives.
        return None;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn display(raw: &str) -> RbStreamingMarkdownDisplay {
        rb_streaming_prepare_for_display(raw.to_string())
    }

    fn inspect(kind: &str, body: &str) -> RbStreamingPendingRichBlock {
        rb_streaming_inspect_pending_rich_block(kind.to_string(), body.to_string())
    }

    #[test]
    fn preview_requests_follow_closed_media_and_complete_url_lines() {
        let mut scanner = StreamingFenceState::default();
        let mut text = "~~~gallery\nhttps://example.org/photo\n~~".to_owned();
        scanner.advance(&text);
        assert_eq!(scanner.preview_revision(&text), 0);
        text.push('~');
        scanner.advance(&text);
        let closed = scanner.preview_revision(&text);
        assert!(closed > 0);
        text.push_str("\n\n~~~stats\n[]\n~~~\nSources:\n1. https://example.org/");
        scanner.advance(&text);
        assert_eq!(scanner.preview_revision(&text), closed);
        text.push_str("page\n");
        scanner.advance(&text);
        assert_eq!(scanner.preview_revision(&text), text.len());
        scanner.reset();
        assert_eq!(scanner.preview_revision(""), 0);
    }

    #[test]
    fn empty_and_plain_markdown() {
        let empty = display("");
        assert_eq!(empty.markdown, "");
        assert!(empty.pending_rich_block.is_none());

        let plain = display("Hello world");
        assert_eq!(plain.markdown, "Hello world");
        assert!(plain.pending_rich_block.is_none());

        // Inline backtick mid-sentence must NOT be stripped.
        let inline = display("Check `ChatStreamStore");
        assert_eq!(inline.markdown, "Check `ChatStreamStore");
        assert!(inline.pending_rich_block.is_none());
    }

    #[test]
    fn stabilizes_rich_and_code_fences() {
        let partial_chart = "Here is revenue:\n\n```chart\n{\"type\":\"bar\",\"title\":\"Q4";
        let chart_display = display(partial_chart);
        assert_eq!(chart_display.markdown, "Here is revenue:");
        assert_eq!(
            chart_display
                .pending_rich_block
                .as_ref()
                .map(|p| p.kind.as_str()),
            Some("chart")
        );

        let closed_chart = format!("{partial_chart}\"}}\n```\nDone.");
        let closed_display = display(&closed_chart);
        assert_eq!(closed_display.markdown, closed_chart);
        assert!(closed_display.pending_rich_block.is_none());

        let partial_code = "Example:\n```swift\nlet x = 1";
        let code_display = display(partial_code);
        assert_eq!(code_display.markdown, "Example:\n```swift\nlet x = 1\n```");
        assert!(code_display.pending_rich_block.is_none());

        // Trailing newline avoids doubling the newline before closing fence.
        let trailing_nl = "Example:\n~~~rust\nfn main() {}\n";
        let trailing_display = display(trailing_nl);
        assert_eq!(
            trailing_display.markdown,
            "Example:\n~~~rust\nfn main() {}\n~~~"
        );
    }

    #[test]
    fn fence_opening_and_closing_rules() {
        // Backtick info string containing backticks is not a fence opener (CommonMark rule).
        let inline_ticks = "Line:\n```not `a` fence";
        let res = display(inline_ticks);
        assert_eq!(res.markdown, inline_ticks);
        assert!(res.pending_rich_block.is_none());

        // 4-backtick fence cannot be closed by 3 backticks; requires >= 4 backticks.
        let four_open = "Intro\n````chart\n```\n{\"title\":\"Still open\"}";
        let res = display(four_open);
        assert_eq!(res.markdown, "Intro");
        assert_eq!(
            res.pending_rich_block
                .as_ref()
                .and_then(|p| p.title.as_deref()),
            Some("Still open")
        );

        // Leading spaces and tabs before fence opener/closer.
        let indented = "Intro\n  \t```chart\n{\"title\":\"Indented\"}\n\t```";
        let res = display(indented);
        assert_eq!(res.markdown, indented);
        assert!(res.pending_rich_block.is_none());

        // Tilde fence with closing tilde of same length.
        let tilde_open = "Intro\n\n~~~mermaid\nflowchart LR";
        let res = display(tilde_open);
        assert_eq!(res.markdown, "Intro");
        assert_eq!(
            res.pending_rich_block.as_ref().map(|p| p.kind.as_str()),
            Some("mermaid")
        );
    }

    #[test]
    fn holds_partial_delimiters_and_ambiguous_opener_prefixes() {
        for partial in [
            "Here is the chart:\n\n`",
            "Here is the chart:\n\n``",
            "Here is the chart:\n\n~",
            "Here is the chart:\n\n~~",
            "Here is the chart:\n\n  ``",
            "Here is the chart:\n\n```",
            "Here is the chart:\n\n```c",
            "Here is the chart:\n\n```ch",
            "Here is the chart:\n\n```fo",
            "Here is the chart:\n\n```mer",
            "Here is the chart:\n\n```data-",
        ] {
            let res = display(partial);
            assert_eq!(res.markdown, "Here is the chart:", "failed for {partial:?}");
            assert!(res.pending_rich_block.is_none(), "failed for {partial:?}");
        }

        // Complete rich tag even before trailing newline enters pending state immediately.
        let complete = display("Here is the chart:\n\n```chart");
        assert_eq!(complete.markdown, "Here is the chart:");
        assert_eq!(
            complete
                .pending_rich_block
                .as_ref()
                .map(|p| p.kind.as_str()),
            Some("chart")
        );

        // Unambiguous non-rich language falls through immediately and auto-closes.
        let swift = display("Code:\n```swift");
        assert_eq!(swift.markdown, "Code:\n```swift\n```");
        assert!(swift.pending_rich_block.is_none());

        // Partial opener with trailing space (multi-token) is no longer a potential rich prefix.
        let multi = display("Code:\n```c title=demo");
        assert_eq!(multi.markdown, "Code:\n```c title=demo\n```");
        assert!(multi.pending_rich_block.is_none());
    }

    #[test]
    fn strips_silent_followups_fence_while_streaming_and_when_closed() {
        let streaming = "All done!\n\n```followups\n- Next | detail | send";
        let res = display(streaming);
        assert_eq!(res.markdown, "All done!");
        assert!(res.pending_rich_block.is_none());

        let closed = "All done!\n\n```followups\n- Next | detail | send\n```\n";
        let res = display(closed);
        assert_eq!(res.markdown, "All done!");
        assert!(res.pending_rich_block.is_none());

        // Silent fence followed by an unclosed regular code block keeps stripped base.
        let after_silent = "Intro\n```followups\n- A\n```\n```swift\nlet y = 2";
        let res = display(after_silent);
        assert_eq!(res.markdown, "Intro\n```swift\nlet y = 2\n```");
        assert!(res.pending_rich_block.is_none());
    }

    #[test]
    fn character_by_character_never_flashes_rich_block_syntax() {
        let full = "Look at this:\n\n```chart\n{\"type\":\"bar\",\"title\":\"Q4\",\"categories\":[\"A\"],\"series\":[{\"name\":\"S\",\"values\":[1]}]}\n```\nAll done.";
        let mut prefix = String::new();
        let mut saw_pending = false;
        for ch in full.chars() {
            prefix.push(ch);
            let is_closed = prefix.ends_with("\n```") || prefix.contains("\n```\n");
            let res = display(&prefix);
            if !is_closed {
                if res.pending_rich_block.as_ref().map(|p| p.kind.as_str()) == Some("chart") {
                    saw_pending = true;
                }
                assert!(
                    !res.markdown.contains("```"),
                    "flashed backticks at prefix: {prefix:?}"
                );
                assert!(
                    !res.markdown.contains("{\"type\""),
                    "leaked JSON at prefix: {prefix:?}"
                );
            } else {
                assert!(res.pending_rich_block.is_none());
            }
        }
        assert!(saw_pending);
    }

    #[test]
    fn rich_fence_languages_includes_all_24_rich_block_kinds_and_aliases() {
        let langs = rb_streaming_rich_fence_languages();
        assert_eq!(langs.len(), 66);
        assert!(langs.iter().any(|s| s == "forecast"));
        assert!(langs.iter().any(|s| s == "scoreboard"));
        for kind in [
            "run",
            "stacktrace",
            "changeset",
            "flame",
            "logs",
            "cron",
            "code-tour",
            "estimate",
            "decision",
            "positions",
            "palette",
            "gauge",
            "annotate",
            "ask",
            "quiz",
            "week",
            "workout",
            "recipe",
            "itinerary",
            "briefing",
            "hero",
            "statblock",
            "initiative",
            "handout",
            "scene",
            "data-table",
            "waterfall",
            "html-app",
            "mockup",
            "math",
            "base",
            "sheet-range",
            "sheet-chart",
        ] {
            assert!(
                langs.iter().any(|l| l == kind),
                "missing rich fence tag: {kind}"
            );
            let raw = format!("Summary:\n\n```{kind}\n{{\"title\":\"Test\"");
            let res = display(&raw);
            assert_eq!(res.markdown, "Summary:", "tag {kind}");
            assert_eq!(
                res.pending_rich_block.as_ref().map(|p| p.kind.as_str()),
                Some(kind)
            );
        }
    }

    #[test]
    fn canonical_kind_visual_category_height_badge_and_placeholder_labels() {
        assert_eq!(
            rb_streaming_canonical_kind("data-table".into()),
            "datatable"
        );
        assert_eq!(rb_streaming_canonical_kind("WATERFALL".into()), "timeline");
        assert_eq!(rb_streaming_canonical_kind("html-app".into()), "app");
        assert_eq!(rb_streaming_canonical_kind("Chart".into()), "chart");

        assert_eq!(
            rb_streaming_visual_category("chart".into()),
            RbStreamingVisualCategory::Chart
        );
        assert_eq!(
            rb_streaming_visual_category("flame".into()),
            RbStreamingVisualCategory::Chart
        );
        assert_eq!(
            rb_streaming_visual_category("mermaid".into()),
            RbStreamingVisualCategory::Diagram
        );
        assert_eq!(
            rb_streaming_visual_category("data-table".into()),
            RbStreamingVisualCategory::Table
        );
        assert_eq!(
            rb_streaming_visual_category("statblock".into()),
            RbStreamingVisualCategory::Table
        );
        assert_eq!(
            rb_streaming_visual_category("estimate".into()),
            RbStreamingVisualCategory::Stats
        );
        assert_eq!(
            rb_streaming_visual_category("waterfall".into()),
            RbStreamingVisualCategory::Timeline
        );
        assert_eq!(
            rb_streaming_visual_category("map".into()),
            RbStreamingVisualCategory::Map
        );
        assert_eq!(
            rb_streaming_visual_category("palette".into()),
            RbStreamingVisualCategory::Media
        );
        assert_eq!(
            rb_streaming_visual_category("code-tour".into()),
            RbStreamingVisualCategory::Code
        );
        assert_eq!(
            rb_streaming_visual_category("unknown-thing".into()),
            RbStreamingVisualCategory::Generic
        );

        assert_eq!(
            rb_streaming_preferred_placeholder_height("chart".into()),
            228.0
        );
        assert_eq!(
            rb_streaming_preferred_placeholder_height("map".into()),
            228.0
        );
        assert_eq!(
            rb_streaming_preferred_placeholder_height("datatable".into()),
            196.0
        );
        assert_eq!(
            rb_streaming_preferred_placeholder_height("diff".into()),
            196.0
        );
        assert_eq!(
            rb_streaming_preferred_placeholder_height("stats".into()),
            154.0
        );
        assert_eq!(
            rb_streaming_preferred_placeholder_height("quiz".into()),
            154.0
        );

        assert_eq!(rb_streaming_badge_label("data-table".into()), "TABLE");
        assert_eq!(rb_streaming_badge_label("code-group".into()), "CODE");
        assert_eq!(rb_streaming_badge_label("json-tree".into()), "JSON");
        assert_eq!(rb_streaming_badge_label("compare-images".into()), "COMPARE");
        assert_eq!(rb_streaming_badge_label("svg-steps".into()), "SVG");
        assert_eq!(rb_streaming_badge_label("workflow-run".into()), "WORKFLOW");
        assert_eq!(rb_streaming_badge_label("space-move".into()), "SPACE");
        assert_eq!(rb_streaming_badge_label("research-plan".into()), "PLAN");
        assert_eq!(rb_streaming_badge_label("sheet-range".into()), "SHEET");
        assert_eq!(rb_streaming_badge_label("sheet-chart".into()), "CHART");
        assert_eq!(rb_streaming_badge_label("waterfall".into()), "WATERFALL");
        assert_eq!(rb_streaming_badge_label("html-app".into()), "HTML-APP");

        // All 23 ChatRichBlockKind placeholder labels + core labels + fallback.
        let expected_labels = [
            ("chart", "Rendering chart…"),
            ("sheet-chart", "Rendering chart…"),
            ("stats", "Building metrics…"),
            ("diff", "Preparing diff…"),
            ("compare", "Building comparison…"),
            ("waterfall", "Building timeline…"),
            ("tree", "Building tree…"),
            ("graph", "Drawing diagram…"),
            ("mermaid", "Drawing diagram…"),
            ("plot", "Plotting function…"),
            ("map", "Preparing map…"),
            ("data-table", "Formatting table…"),
            ("base", "Formatting table…"),
            ("code-group", "Preparing code tabs…"),
            ("http", "Formatting inspector block…"),
            ("html-app", "Building interactive app…"),
            ("svg-image", "Drawing illustration…"),
            ("choices", "Preparing options…"),
            ("gallery", "Preparing cards…"),
            ("mockup", "Rendering mockup…"),
            ("math", "Typesetting math…"),
            ("run", "Formatting command output…"),
            ("stacktrace", "Reading the stack trace…"),
            ("changeset", "Listing changes…"),
            ("flame", "Building flame graph…"),
            ("logs", "Formatting logs…"),
            ("cron", "Reading the schedule…"),
            ("code-tour", "Preparing code tour…"),
            ("estimate", "Building estimate…"),
            ("decision", "Writing up the decision…"),
            ("positions", "Lining up positions…"),
            ("palette", "Mixing palette…"),
            ("gauge", "Measuring progress…"),
            ("annotate", "Annotating image…"),
            ("ask", "Preparing questions…"),
            ("quiz", "Shuffling flashcards…"),
            ("week", "Laying out the week…"),
            ("workout", "Planning workout…"),
            ("recipe", "Writing recipe…"),
            ("itinerary", "Planning itinerary…"),
            ("statblock", "Writing stat block…"),
            ("initiative", "Rolling initiative…"),
            ("handout", "Inking the handout…"),
            ("scene", "Setting the scene…"),
            ("custom-widget", "Preparing custom-widget…"),
        ];
        for (kind, label) in expected_labels {
            assert_eq!(
                rb_streaming_placeholder_label(kind.into()),
                label,
                "placeholder label mismatch for {kind}"
            );
        }
    }

    #[test]
    fn json_string_extraction_handles_escapes_and_unclosed_quotes() {
        let body = r#"{"title": "Q4 \"Net\"\nRevenue\t(A/B)\\ok"}"#;
        let p = inspect("chart", body);
        assert_eq!(p.title.as_deref(), Some("Q4 \"Net\" Revenue (A/B)\\ok"));

        // Unclosed quote returns None.
        let unclosed = r#"{"title": "Halfway"#;
        assert_eq!(inspect("chart", unclosed).title, None);

        // Key appearing inside another value before the real key-value pair.
        let skipped = r#"{"note": "see \"title\" below", "title": "Real"}"#;
        assert_eq!(inspect("chart", skipped).title.as_deref(), Some("Real"));
    }

    #[test]
    fn inspects_chart_variants() {
        let bar = "{\n  \"type\": \"bar\",\n  \"title\": \"Q4 \\\"Net\\\" Revenue\",\n  \"categories\": [\"Oct\"],\n  \"series\": [{\"name\": \"ARR\", \"values\": [12";
        let p = inspect("chart", bar);
        assert_eq!(p.title.as_deref(), Some("Q4 \"Net\" Revenue"));
        assert_eq!(p.subtype.as_deref(), Some("bar"));
        assert_eq!(p.byte_count, bar.len() as i64);
        assert_eq!(p.line_count, 5);
        assert_eq!(
            p.chips,
            vec![
                chip("type", "type: bar", true),
                chip("title", "title", true),
                chip("data", "categories", true),
                chip("series", "series", true),
            ]
        );

        let sankey = r#"{"type":"sankey","nodes":[],"links":[]}"#;
        let p = inspect("chart", sankey);
        assert_eq!(p.chips[2], chip("data", "nodes", true));
        assert_eq!(p.chips[3], chip("series", "links", true));

        let heatmap = r#"{"type":"heatmap","xLabels":[],"matrix":[]}"#;
        let p = inspect("chart", heatmap);
        assert_eq!(p.chips[2], chip("data", "axes", true));
        assert_eq!(p.chips[3], chip("series", "matrix", true));

        let cal = r#"{"type":"calendar-heatmap","days":[]}"#;
        assert_eq!(inspect("chart", cal).chips[2], chip("data", "days", true));

        let spark = r#"{"type":"sparkline","values":[1,2]}"#;
        assert_eq!(
            inspect("chart", spark).chips[3],
            chip("series", "values", true)
        );
    }

    #[test]
    fn inspects_graph_mermaid_stats_datatable_timeline() {
        let graph = inspect(
            "graph",
            r#"{"title":"Sync Flow","nodes":[{"id":"a"},{"id":"b"},{"id":"c"}],"edges":[{"from":"a","to":"b""#,
        );
        assert_eq!(graph.title.as_deref(), Some("Sync Flow"));
        assert_eq!(graph.chips[1], chip("nodes", "nodes (3)", true));
        assert_eq!(graph.chips[2], chip("edges", "edges (1)", true));

        let mermaid = inspect(
            "mermaid",
            "flowchart LR\n  %% title: Token Pipeline\n  A[SSE] --> B[Pacer]",
        );
        assert_eq!(mermaid.title.as_deref(), Some("Token Pipeline"));
        assert_eq!(mermaid.subtype.as_deref(), Some("flowchart"));
        assert_eq!(mermaid.chips[0], chip("diagram", "flowchart", true));
        assert_eq!(mermaid.chips[1], chip("nodes", "steps (2)", true));
        assert_eq!(mermaid.chips[2], chip("edges", "connections", true));

        let mermaid_title_line = inspect(
            "mermaid",
            "%% comment\nsequenceDiagram\ntitle Auth Flow\nA->>B: hi",
        );
        assert_eq!(mermaid_title_line.title.as_deref(), Some("Auth Flow"));
        assert_eq!(
            mermaid_title_line.subtype.as_deref(),
            Some("sequenceDiagram")
        );

        let stats = inspect(
            "stats",
            r#"{"title":"KPIs","items":[{"value":"42","delta":"+5%"},{"value":"99"}]}"#,
        );
        assert_eq!(stats.chips[1], chip("items", "metrics (2)", true));
        assert_eq!(stats.chips[2], chip("deltas", "deltas", true));

        let dt = inspect(
            "data-table",
            r#"{"title":"Users","columns":[{"key":"name"},{"key":"role"}],"rows":[["A","B"]]}"#,
        );
        assert_eq!(dt.chips[1], chip("columns", "columns (2)", true));
        assert_eq!(dt.chips[2], chip("rows", "rows", true));

        let tl = inspect(
            "waterfall",
            r#"{"title":"Launch","items":[{"label":"Alpha","start":"2026-01-01"},{"label":"Beta"}]}"#,
        );
        assert_eq!(tl.chips[1], chip("items", "items (2)", true));
        assert_eq!(tl.chips[2], chip("dates", "schedule", true));
    }

    #[test]
    fn inspects_compare_map_plot_app_svg_details_http_base_kv_and_generic() {
        let cmp = inspect("compare", r#"{"title":"DBs","options":[],"criteria":[]}"#);
        assert_eq!(cmp.chips[1], chip("options", "options", true));
        assert_eq!(cmp.chips[2], chip("criteria", "criteria", true));

        let map = inspect(
            "map",
            r#"{"title":"Trip","pins":[{"lat":37.7},{"lat":34.0}],"routes":[]}"#,
        );
        assert_eq!(map.chips[1], chip("pins", "pins (2)", true));
        assert_eq!(map.chips[2], chip("routes", "routes", true));

        let plot = inspect(
            "plot",
            r#"{"title":"Curves","xDomain":[-5,5],"functions":[{"expr":"sin(x)"},{"expr":"cos(x)"}]}"#,
        );
        assert_eq!(plot.chips[1], chip("domain", "domain", true));
        assert_eq!(plot.chips[2], chip("functions", "functions (2)", true));

        let app = inspect("html-app", "<HTML><style>body{}</style><script>1</script>");
        assert_eq!(
            app.chips,
            vec![
                chip("markup", "markup", true),
                chip("styles", "styles", true),
                chip("script", "script", true),
            ]
        );

        let svg = inspect("svg-image", "<svg><path d='M0 0'/><text>Hi</text></svg>");
        assert_eq!(
            svg.chips,
            vec![
                chip("canvas", "svg", true),
                chip("shapes", "shapes", true),
                chip("labels", "labels", true),
            ]
        );

        let details = inspect("details", r#"{"summary":"Click to expand"}"#);
        assert_eq!(details.title.as_deref(), Some("Click to expand"));

        let http = inspect(
            "http",
            r#"{"method":"POST","url":"https://api.example.com/v1"}"#,
        );
        assert_eq!(http.title.as_deref(), Some("https://api.example.com/v1"));
        assert_eq!(http.subtype.as_deref(), Some("POST"));

        let diff = inspect("diff", r#"{"language":"rust"}"#);
        assert_eq!(diff.subtype.as_deref(), Some("rust"));

        let base = inspect("base", "title: \"Sprint Board\"\ncolumns: 3");
        assert_eq!(base.title.as_deref(), Some("Sprint Board"));

        let kv = inspect("kv", "Title: 'Server Config'\nhost: localhost");
        assert_eq!(kv.title.as_deref(), Some("Server Config"));

        // Generic / rich-block kind (e.g. `decision`)
        let generic_empty = inspect("decision", "");
        assert_eq!(
            generic_empty.chips,
            vec![chip("title", "header", false), chip("spec", "spec", false)]
        );
        let generic_body = inspect("decision", "{\"title\":\"Use Rust\"}\nline2");
        assert_eq!(
            generic_body.chips,
            vec![chip("title", "title", true), chip("spec", "2 lines", true)]
        );

        let hero = inspect(
            "hero",
            r#"{"headline":"Top headline","url":"https://example.com"}"#,
        );
        assert_eq!(hero.title.as_deref(), Some("Top headline"));
        assert_eq!(
            rb_streaming_canonical_kind("hero".into()),
            "briefing".to_string()
        );
        assert_eq!(
            rb_streaming_placeholder_label("hero".into()),
            "Composing briefing…"
        );
        assert_eq!(
            rb_streaming_visual_category("briefing".into()),
            RbStreamingVisualCategory::Media
        );
        assert_eq!(hero.chips[1], chip("items", "stories (1)", true));
        assert_eq!(hero.chips[2], chip("links", "links", true));
    }

    #[test]
    fn live_activity_identifies_only_the_current_rich_fence() {
        let mut state = StreamingFenceState::default();
        let mut text = String::from("~~~mock");
        state.advance(&text);
        assert_eq!(state.pending_kind(), None);
        text.push_str("up\n{\"title\":");
        state.advance(&text);
        assert_eq!(state.pending_kind(), Some("mockup"));
        text.push_str("\"preview\"}\n~~~\n");
        state.advance(&text);
        assert_eq!(state.pending_kind(), None);
        state.reset();
        state.advance("~~~rust\n```mockup\n");
        assert_eq!(state.pending_kind(), None);

        // `ui` fences bump `preview_revision` mid-fence when an `<Image url="https://..."/>`
        // line completes, and again when the closing delimiter arrives.
        state.reset();
        let mut ui_stream = String::from("```ui\n<Row>\n");
        state.advance(&ui_stream);
        assert_eq!(state.preview_revision(&ui_stream), 0);
        ui_stream
            .push_str("  <Image url=\"https://example.org/lithia.jpg\" query=\"Lithia Park\" />\n");
        state.advance(&ui_stream);
        let mid_rev = state.preview_revision(&ui_stream);
        assert!(
            mid_rev > 0,
            "completed Image url line inside ui fence should bump preview_revision"
        );
        ui_stream.push_str("</Row>\n```");
        state.advance(&ui_stream);
        let close_rev = state.preview_revision(&ui_stream);
        assert!(
            close_rev > mid_rev,
            "closing delimiter on ui fence should bump preview_revision"
        );
    }

    #[test]
    fn incremental_display_buffer_matches_full_prepare_character_by_character() {
        let cases = [
            "Hello world\n\nSecond paragraph with `inline` code.",
            "Intro line\n```swift\nlet x = 1\n```\nAfter code",
            "Intro\n```chart\n{\"type\":\"bar\",\"title\":\"Sales\"}\n```\nDone",
            "Answer body\n\n```followups\n- Next | detail | prompt\n```\n",
            "Before\n```followups\n- A | b | c\n```\nMiddle\n~~~rust\nfn main() {}\n~~~\nEnd",
            "Partial fence\n``",
            "Ambiguous opener\n```ch",
        ];
        for sample in cases {
            let buf = RbStreamingDisplayBuffer::new();
            let mut prefix = String::new();
            for ch in sample.chars() {
                prefix.push(ch);
                let mut chunk = String::new();
                chunk.push(ch);
                let got = buf.append_and_prepare(chunk);
                let want = rb_streaming_prepare_for_display(prefix.clone());
                assert_eq!(got, want, "mismatch on prefix: {prefix:?}");
            }
        }
    }
}
