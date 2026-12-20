use super::*;
use crate::shell::style as hig;
use gpui_component::text::{
    MarkdownExtensions, MarkdownNode, MarkdownParseContext, MarkdownPlugin, markdown_ast::Node,
};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, LazyLock};
use vesper_client_rich_blocks::{
    RbError, cards, charts, comparisons, data, engineering, interactive, planning, streaming,
    tabletop,
};

// Keep inspection and parameter state with the document when a virtualized
// row leaves the screen. Duplicate blocks in one reply have distinct offsets.
type StateKey = (String, usize, u64);
#[derive(Default)]
pub(super) struct CardStates(
    std::cell::RefCell<std::collections::HashMap<StateKey, Entity<controls::State>>>,
);
impl CardStates {
    pub(super) fn adopt(&mut self, live: &Self, id: &str) {
        for ((_, offset, digest), state) in live.0.borrow_mut().drain() {
            self.0
                .get_mut()
                .insert((id.to_owned(), offset, digest), state);
        }
    }

    pub(super) fn retain_messages(&mut self, ids: &std::collections::HashSet<&str>) {
        self.0
            .get_mut()
            .retain(|(msg, _, _), _| ids.contains(msg.as_str()));
    }
}
mod actions;
mod briefing;
mod card;
mod checks;
mod controls;
pub(super) mod displays;
pub(super) use displays::sparkline;
mod embeds;
mod everyday;
mod frame;
mod illustration;
mod inspection;
pub(super) mod linked;
mod marks;
mod media_cards;
mod planning_cards;
mod previews;
mod progressive;
pub(super) use previews::PreviewCache;
mod plans;
pub(super) use plans::comparison;
mod references;
mod replies;
#[cfg(any(test, feature = "snapshots"))]
pub(super) mod samples;
mod source_editor;
mod special;
mod story;
mod topic_images;
mod visual;
use replies::Reply;
#[cfg(test)]
mod tests;

// Preserve a single selection surface and a stable parser revision across repaints.
static BASIC: LazyLock<MarkdownExtensions> = LazyLock::new(|| {
    MarkdownExtensions::default()
        .raw_html(false)
        .plugin(ImageLabel)
        .plugin(ShellAlias)
});
static CHAT: LazyLock<MarkdownExtensions> = LazyLock::new(|| {
    BASIC
        .clone()
        .block_parser(|node, context| {
            if let Node::List(_) = node
                && let Some(source) = context.node_source(node)
                && let Some(tasks) = checks::parse_tasks(node, source)
            {
                return Some(
                    MarkdownNode::new("chat-tasks", Arc::new(tasks)).markdown(source.to_owned()),
                );
            }
            if let Some(checks) = checks::parse(node) {
                return Some(
                    MarkdownNode::new("checks", Arc::new(checks))
                        .markdown(context.node_source(node)?.to_owned()),
                );
            }
            let Node::Code(code) = node else { return None };
            let language = code.lang.as_deref()?;
            if language.eq_ignore_ascii_case("followups") {
                return Some(MarkdownNode::new("silent", ()));
            }
            if let Some(content) = embeds::parse(language, &code.value) {
                return Some(
                    MarkdownNode::new("embed", Arc::new(content))
                        .text(code.value.clone())
                        .markdown(context.node_source(node)?.to_owned()),
                );
            }
            let card = card::parse(language, code.meta.as_deref(), &code.value)?;
            Some(
                MarkdownNode::new("vesper", Arc::new(card))
                    .text(code.value.clone())
                    .markdown(context.node_source(node).unwrap_or(&code.value).to_owned()),
            )
        })
        .block_renderer("silent", |_, _, _| div())
});

// Let the Markdown parser distinguish real code blocks from literal nested
// fences. Preserve the original Markdown when selecting or copying the reply.
struct ShellAlias;
impl MarkdownPlugin for ShellAlias {
    fn name(&self) -> &str {
        "shell-alias"
    }
    fn is_block(&self) -> bool {
        true
    }
    fn parse(&self, node: &Node, context: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let Node::Code(code) = node else { return None };
        let lang = code.lang.as_deref()?.to_ascii_lowercase();
        matches!(
            lang.as_str(),
            "shell" | "shellscript" | "console" | "zsh" | "terminal"
        )
        .then(|| {
            MarkdownNode::new(self.name(), ())
                .text(code.value.clone())
                .markdown(context.node_source(node).unwrap_or(&code.value).to_owned())
        })
    }
    fn render(&self, node: &MarkdownNode, _: &mut Window, _: &mut App) -> impl IntoElement {
        shell_command(
            ("shell-alias", node.source_range().map_or(0, |r| r.start)),
            node.as_text(),
        )
    }
}
pub(super) fn source_code(id: impl Into<ElementId>, source: &str, language: &str) -> TextView {
    markdown_view(id, controls::fenced(source, Some(language)), BASIC.clone())
}

pub(super) fn shell_command(id: impl Into<ElementId>, command: &str) -> TextView {
    source_code(id, command, "bash")
}

struct ImageLabel;
impl MarkdownPlugin for ImageLabel {
    fn name(&self) -> &str {
        "image-label"
    }
    fn parse(&self, node: &Node, context: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let alt = match node {
            Node::Image(image) => &image.alt,
            Node::ImageReference(image) => &image.alt,
            _ => return None,
        };
        Some(
            MarkdownNode::new(self.name(), ())
                .text(if alt.is_empty() {
                    "[Image]".to_owned()
                } else {
                    format!("[Image · {alt}]")
                })
                .markdown(context.node_source(node).unwrap_or_default().to_owned()),
        )
    }
}

fn safe_link(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once("://") else {
        return false;
    };
    if !matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https")
        || url.chars().any(|c| {
            c.is_control()
                || c.is_whitespace()
                || matches!(c, '\\' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
    {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    // Reuse the transport's URL parser for host/port validation only.
    !authority.is_empty()
        && !authority.contains(['@', '%'])
        && vesper_transport::http_to_ws_url(url).is_ok()
}

pub(super) fn copy(id: impl Into<ElementId>, label: &'static str, value: String) -> Button {
    Button::new(id)
        .small()
        .ghost()
        .icon(IconName::Copy)
        .accessibility_label(label)
        .tooltip(label)
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            cx.write_to_clipboard(ClipboardItem::new_string(value.clone()));
        })
}

pub(super) fn text_style() -> gpui_component::text::TextViewStyle {
    gpui_component::text::TextViewStyle {
        is_dark: crate::shell::palette::dark(),
        highlight_theme: if crate::shell::palette::dark() {
            gpui_component::highlighter::HighlightTheme::default_dark()
        } else {
            gpui_component::highlighter::HighlightTheme::default_light()
        },
        ..Default::default()
    }
    .table_head(
        StyleRefinement::default()
            .bg(rgb(hig::RAISED))
            .text_color(rgb(TEXT))
            .font_weight(FontWeight::SEMIBOLD),
    )
}

// Attached data can only use read-only, authenticated Knowledge queries.
// Imported notes never inherit Chat actions, arbitrary URLs or HTML execution.
pub(super) fn note_extensions() -> MarkdownExtensions {
    MarkdownExtensions::default()
        .raw_html(false)
        .block_parser(|node, ctx| {
            let Node::Code(code) = node else { return None };
            let language = code.lang.as_deref()?;
            if matches!(language, "sheet-range" | "sheet-chart" | "base") {
                return Some(
                    MarkdownNode::new("note-data", (language.to_owned(), code.value.clone()))
                        .text(code.value.clone())
                        .markdown(ctx.node_source(node)?.to_owned()),
                );
            }
            let kind = streaming::rb_streaming_canonical_kind(language.to_owned());
            if !matches!(
                kind.as_str(),
                "math"
                    | "mermaid"
                    | "svg-image"
                    | "svg-steps"
                    | "chart"
                    | "graph"
                    | "plot"
                    | "map"
                    | "timeline"
                    | "datatable"
                    | "stats"
                    | "gauge"
                    | "palette"
                    | "diff"
                    | "kv"
                    | "json-tree"
                    | "http"
                    | "run"
                    | "logs"
                    | "changeset"
                    | "stacktrace"
                    | "flame"
                    | "code-tour"
                    | "cron"
                    | "decision"
                    | "positions"
                    | "estimate"
                    | "recipe"
                    | "itinerary"
                    | "workout"
                    | "briefing"
                    | "week"
                    | "quiz"
                    | "statblock"
                    | "initiative"
                    | "handout"
                    | "scene"
                    | "tree"
                    | "compare"
                    | "compare-images"
                    | "code-group"
                    | "tabs"
                    | "details"
            ) {
                return None;
            }
            let card = card::parse(language, code.meta.as_deref(), &code.value)?;
            Some(
                MarkdownNode::new("note-visual", Arc::new(card))
                    .text(code.value.clone())
                    .markdown(ctx.node_source(node)?.to_owned()),
            )
        })
        .block_renderer("note-visual", |node, _, _| {
            let mut hash = DefaultHasher::new();
            (node.source_range(), node.as_markdown()).hash(&mut hash);
            div()
                .id(("note-visual", hash.finish() as usize))
                .min_w_0()
                .children(
                    node.data::<Arc<card::Card>>()
                        .cloned()
                        .map(|card| card::View(card, None)),
                )
        })
}
fn markdown_view(
    id: impl Into<ElementId>,
    text: String,
    extensions: MarkdownExtensions,
) -> TextView {
    linked_view(TextView::markdown(id, text), extensions, None)
}

// `gpui-base`'s `TextViewState` parses full replacements above 4 KiB on a
// background thread, returning empty blocks on the first layout pass. When a
// settled chat message sits just above the viewport in `List`'s leading
// overdraw, `List` caches that stub height and later jumps to the top of the
// message once the real height lands. Split safe top-level blocks into <= 4 KiB
// chunks so every chunk parses synchronously on frame 1.
const MAX_SYNC_MARKDOWN_BYTES: usize = 4 * 1024;

fn has_reference_link_def(markdown: &str) -> bool {
    let mut open_fence: Option<(u8, usize)> = None;
    for line in markdown.lines() {
        let trimmed = line.trim_start_matches([' ', '\t']);
        let leading = line.len() - trimmed.len();
        if let Some((fc, flen)) = open_fence {
            if leading <= 3 && trimmed.as_bytes().first() == Some(&fc) {
                let run = trimmed.bytes().take_while(|&b| b == fc).count();
                if run >= flen && trimmed[run..].trim().is_empty() {
                    open_fence = None;
                }
            }
            continue;
        }
        if leading <= 3
            && let Some(&fc) = trimmed.as_bytes().first()
            && matches!(fc, b'`' | b'~')
        {
            let run = trimmed.bytes().take_while(|&b| b == fc).count();
            if run >= 3 {
                open_fence = Some((fc, run));
                continue;
            }
        }
        if leading <= 3 && trimmed.starts_with('[') && trimmed.contains("]:") {
            return true;
        }
    }
    false
}

fn split_sync_markdown_chunks(markdown: &str, max_bytes: usize) -> Vec<(usize, String)> {
    if markdown.len() <= max_bytes || markdown.contains("[^") || has_reference_link_def(markdown) {
        return vec![(0, markdown.to_owned())];
    }
    let mut boundaries = Vec::new();
    let mut open_fence: Option<(u8, usize)> = None;
    let mut prev_blank = false;
    let mut pos = 0usize;
    while pos < markdown.len() {
        let line_start = pos;
        let line_end = markdown[pos..]
            .find('\n')
            .map_or(markdown.len(), |rel| pos + rel);
        let line = markdown[line_start..line_end].trim_end_matches('\r');
        pos = (line_end + 1).min(markdown.len());
        let trimmed = line.trim_start_matches([' ', '\t']);
        let leading = line.len() - trimmed.len();
        if let Some((fc, flen)) = open_fence {
            if leading <= 3 && trimmed.as_bytes().first() == Some(&fc) {
                let run = trimmed.bytes().take_while(|&b| b == fc).count();
                if run >= flen && trimmed[run..].trim().is_empty() {
                    open_fence = None;
                }
            }
            prev_blank = false;
            continue;
        }
        if leading <= 3
            && let Some(&fc) = trimmed.as_bytes().first()
            && matches!(fc, b'`' | b'~')
        {
            let run = trimmed.bytes().take_while(|&b| b == fc).count();
            if run >= 3 {
                if prev_blank && line_start > 0 {
                    boundaries.push(line_start);
                }
                open_fence = Some((fc, run));
                prev_blank = false;
                continue;
            }
        }
        if trimmed.is_empty() {
            prev_blank = true;
            continue;
        }
        if prev_blank && line_start > 0 && leading == 0 {
            boundaries.push(line_start);
        }
        prev_blank = false;
    }
    if boundaries.is_empty() {
        return vec![(0, markdown.to_owned())];
    }
    let mut chunks = Vec::new();
    let mut start = 0usize;
    let mut last_fit = None;
    for b in boundaries {
        if b - start <= max_bytes {
            last_fit = Some(b);
            continue;
        }
        if let Some(split) = last_fit.take() {
            let chunk = markdown[start..split].trim_end();
            if !chunk.is_empty() {
                chunks.push((start, chunk.to_owned()));
            }
            start = split;
            if b - start <= max_bytes {
                last_fit = Some(b);
            } else {
                // Single oversized block (e.g. long code fence): keep intact.
                let chunk = markdown[start..b].trim_end();
                if !chunk.is_empty() {
                    chunks.push((start, chunk.to_owned()));
                }
                start = b;
            }
        } else {
            let chunk = markdown[start..b].trim_end();
            if !chunk.is_empty() {
                chunks.push((start, chunk.to_owned()));
            }
            start = b;
        }
    }
    if markdown.len() - start > max_bytes
        && let Some(split) = last_fit
    {
        let chunk = markdown[start..split].trim_end();
        if !chunk.is_empty() {
            chunks.push((start, chunk.to_owned()));
        }
        start = split;
    }
    let tail = markdown[start..].trim_end();
    if !tail.is_empty() {
        chunks.push((start, tail.to_owned()));
    }
    if chunks.is_empty() {
        vec![(0, markdown.to_owned())]
    } else {
        chunks
    }
}

fn linked_view(
    view: TextView,
    extensions: MarkdownExtensions,
    preview: Option<Entity<Option<i64>>>,
) -> TextView {
    let cites = preview.is_some();
    view
        .style(
            text_style(),
        )
        .selectable(true)
        .markdown_extensions(extensions)
        .image_source(|_| ImageSource::Custom(Arc::new(|_, _| None)))
        .link(move |link, _| {
            (safe_link(&link.url)
                || (cites
                    && (link.url.starts_with("cite:")
                        || references::decode_wiki_link(&link.url).is_some())))
            .then(|| link.clone())
        })
        .link_tooltip(|url, window, cx| {
            let label = references::decode_wiki_link(url)
                .map(|target| target.ref_str.into())
                .unwrap_or_else(|| url.clone());
            gpui_component::tooltip::Tooltip::new(label).build(window, cx)
        })
        .on_link_click(move |url, _, w, cx| {
            if let Some(state)=&preview && let Some(number)=url.strip_prefix("cite:").and_then(|v|v.parse().ok()) {
                state.update(cx,|v,_| *v=if *v==Some(number){None}else{Some(number)});
                w.refresh();return;
            }
            if cites
                && let Some(target) = references::decode_wiki_link(url)
                && let Some(root) = w.root::<gpui_component::Root>().flatten()
                && let Ok(workspace) = root.read(cx).view().clone().downcast::<Workspace>()
            {
                let new_tab = workspace.read(cx).wants_tab(w, cx);
                workspace.update(cx, |ws, cx| {
                    ws.open_chat_wiki_link(target.ref_str, new_tab, w, cx);
                });
                return;
            }
            if safe_link(url) {
                if !w.modifiers().alt && let Some(path)=vesper_client_workbenches::engineering::pr::workbench::en_pr_wb_path_from_github_url(url.to_string())
                    && let Some(root)=w.root::<gpui_component::Root>().flatten()
                    && let Ok(workspace)=root.read(cx).view().clone().downcast::<Workspace>()
                    && workspace.read(cx).desktop.preferences["deepLinks"]["openGitHubPRsInWorkbench"]==true {
                    workspace.update(cx,|ws,cx|ws.hub_open(&path,w,cx));
                    return;
                }
                cx.open_url(url);
            }
        })
        .code_block_actions(|block, _, _| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .text_xs()
                .text_color(rgb(MUTED))
                .children(block.lang())
                .child(copy("code", "Copy code", block.code().to_string()))
        })
        .table_actions(|table, _, _| copy("table", "Copy Markdown table", table.markdown.clone()))
}

fn nested(text: String) -> TextView {
    // Rich content cannot recursively install more interactive fences.
    markdown_view("content", text, BASIC.clone())
}

fn panel() -> Div {
    div()
        .flex()
        .flex_col()
        .gap_2()
        .min_w_0()
        .rounded(px(13.))
        .border_1()
        .border_color(rgb(BORDER))
        .bg(rgb(SURFACE))
        .p_3()
        .text_size(px(14.))
}

fn muted(text: String) -> Div {
    div().text_color(rgb(MUTED)).text_size(px(12.)).child(text)
}

fn prepare(
    markdown: &str,
    streaming: bool,
) -> (String, Option<streaming::RbStreamingPendingRichBlock>) {
    if streaming {
        let display = streaming::rb_streaming_prepare_for_display(markdown.to_owned());
        (display.markdown, display.pending_rich_block)
    } else {
        (markdown.to_owned(), None)
    }
}

pub(super) fn lesson_block(kind: &str, source: &str) -> Div {
    match card::parse(kind, None, source) {
        Some(card) => div().child(card::View(Arc::new(card), None)),
        None => div().child(muted("Lesson visual unavailable".into())),
    }
}
pub(super) fn body(id: usize, markdown: &str, streaming: bool) -> impl IntoElement + use<> {
    let (markdown, pending) = prepare(markdown, streaming);
    Body {
        timing: None,
        id,
        markdown,
        pending,
        streaming,
        cards: None,
        writing: false,
        still: true,
    }
}

pub(super) struct Live {
    pub timing: Option<session::ReplyTiming>,
    pub cards: Option<Entity<CardStates>>,
    pub display: Option<streaming::RbStreamingMarkdownDisplay>,
    pub writing: bool,
    pub has_header: bool,
    pub still: bool,
}

pub(super) fn message_body(id: usize, text: &str, live: Option<Live>) -> impl IntoElement + use<> {
    let timing = live.as_ref().and_then(|l| l.timing.clone());
    let streaming = live.is_some();
    let writing = live.as_ref().is_some_and(|v| v.writing);
    let still = live.as_ref().is_none_or(|v| v.still);
    let cards = live.as_ref().and_then(|v| v.cards.clone());
    let (markdown, pending) = live.and_then(|v| v.display).map_or_else(
        || (text.to_owned(), None),
        |v| (v.markdown, v.pending_rich_block),
    );
    Body {
        timing,
        id,
        markdown,
        pending,
        streaming,
        cards,
        writing,
        still,
    }
}

#[derive(IntoElement)]
struct Body {
    timing: Option<session::ReplyTiming>,
    id: usize,
    markdown: String,
    pending: Option<streaming::RbStreamingPendingRichBlock>,
    streaming: bool,
    cards: Option<Entity<CardStates>>,
    writing: bool,
    still: bool,
}

impl RenderOnce for Body {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            timing,
            id,
            markdown: mut text,
            mut pending,
            cards,
            streaming,
            writing,
            still,
        } = self;
        let reply = if streaming
            || !(text.contains("~~~")
                || text.contains("```")
                || text.contains('[')
                || text.contains("https://")
                || text.contains("http://"))
        {
            None
        } else {
            Reply::for_body(id, &text, window, cx)
        };
        let live = streaming
            .then(|| Reply::for_stream(id, window, cx))
            .flatten();
        let topic_strip = reply
            .as_ref()
            .or(live.as_ref())
            .filter(|_| {
                !streaming
                    || pending.as_ref().is_none_or(|p| {
                        !matches!(
                            p.kind.as_str(),
                            "gallery" | "hero" | "briefing" | "recommend"
                        )
                    })
            })
            .and_then(|r| topic_images::render(&text, id, r, window, cx));
        let references = references::strip(&mut text, id, streaming, window, cx);
        let checklist = reply
            .as_ref()
            .and_then(|r| r.checklist(&mut text, window, cx))
            .map(Arc::new);
        // The Markdown parser commits appends asynchronously. Keep the
        // placeholder until the parsed document reaches the closed fence.
        // Otherwise the row briefly shrinks and re-engages tail following.
        let hold = streaming.then(|| {
            window.use_keyed_state(("pending-card", id), cx, |_, _| {
                None::<(usize, streaming::RbStreamingPendingRichBlock)>
            })
        });
        if let (Some(hold), Some(block)) = (&hold, &mut pending) {
            if matches!(
                block.kind.as_str(),
                "stats"
                    | "gallery"
                    | "timeline"
                    | "waterfall"
                    | "datatable"
                    | "data-table"
                    | "chart"
            ) {
                block
                    .raw_body
                    .truncate(block.raw_body.floor_char_boundary(64 * 1024));
            } else {
                block.raw_body = String::new();
            }
            hold.update(cx, |last, _| *last = Some((text.len(), block.clone())));
        }
        let task_target = reply.clone();
        let tasks = checklist.clone();
        let base_chat = CHAT
            .clone()
            .block_renderer("chat-tasks", move |node, window, cx| {
                let offset = node.source_range().map_or(0, |r| r.start);
                div()
                    .id(("chat-tasks", offset))
                    .children(node.data::<Arc<checks::TaskList>>().map(|list| {
                        checks::task_view(
                            frame::surface(frame::Presentation::Contained),
                            list,
                            offset,
                            tasks.clone(),
                            task_target.as_ref(),
                            window,
                            cx,
                        )
                    }))
            });
        let make_extensions = |base_offset: usize| {
            let target = reply.clone().or_else(|| live.clone());
            let streaming_target = live.clone();
            let card_reply = reply.clone();
            let card_states = cards.clone();
            base_chat
                .clone()
                .block_renderer("checks", move |node, _, _| {
                    let offset = base_offset + node.source_range().map_or(0, |r| r.start);
                    div().id(("checklist", offset)).children(
                        node.data::<Arc<checks::Checks>>()
                            .map(|v| checks::render(v, node.as_markdown().to_string())),
                    )
                })
                .block_renderer("embed", move |node, _, _| {
                    let mut hash = DefaultHasher::new();
                    (
                        &target,
                        base_offset,
                        node.source_range(),
                        node.as_markdown(),
                    )
                        .hash(&mut hash);
                    let block = div().id(("chat-embed", hash.finish() as usize)).min_w_0();
                    match (&target, node.data::<Arc<embeds::Content>>()) {
                        (Some(reply), Some(content)) => {
                            block.child(embeds::View(content.clone(), reply.clone()))
                        }
                        _ => block.child(source_code("source", node.as_text(), "text")),
                    }
                })
                .block_renderer("vesper", move |node, _, _| {
                    let offset = base_offset + node.source_range().map_or(0, |r| r.start);
                    let mut hash = DefaultHasher::new();
                    (&card_reply, offset, node.as_markdown()).hash(&mut hash);
                    div()
                        .id(("fence", hash.finish() as usize))
                        .min_w_0()
                        .children(node.data::<Arc<card::Card>>().cloned().map(|card| {
                            card::View(
                                card,
                                card_reply
                                    .clone()
                                    .map(|mut r| {
                                        r.offset = offset;
                                        card::Target::Stored(r)
                                    })
                                    .or_else(|| {
                                        card_states.clone().map(|c| {
                                            card::Target::Streaming(
                                                c,
                                                offset,
                                                streaming_target.clone(),
                                            )
                                        })
                                    }),
                            )
                        }))
                })
        };
        let preview = references.as_ref().map(|(_, v)| v.clone());
        let split_chunks = (!streaming && checklist.is_none())
            .then(|| split_sync_markdown_chunks(&text, MAX_SYNC_MARKDOWN_BYTES))
            .filter(|chunks| chunks.len() > 1);
        let toggle_tasks = checklist.clone();
        let pending_offset = text.len();
        div()
            .flex()
            .flex_col()
            .min_w_0()
            .gap_2()
            .children(topic_strip)
            .when(!text.is_empty(), |v| {
                if let Some(chunks) = split_chunks {
                    let mut group = div().flex().flex_col().min_w_0().gap_2();
                    for (chunk_ix, (base_offset, chunk)) in chunks.into_iter().enumerate() {
                        let view = linked_view(
                            TextView::markdown(
                                SharedString::from(format!("message-{id}-{chunk_ix}")),
                                chunk,
                            ),
                            make_extensions(base_offset),
                            preview.clone(),
                        );
                        group = group.child(view);
                    }
                    return v.relative().child(group);
                }
                let mut cursor = None;
                let view = if streaming {
                    use gpui_base::text::{TextViewMotion, TextViewState};
                    let state = window.use_keyed_state(("response", id), cx, |_, cx| {
                        TextViewState::markdown("", cx).hit_testable(true)
                    });
                    let mut motion = TextViewMotion::default();
                    if writing && !still {
                        motion = motion
                            .with_stream_fade(std::time::Duration::from_millis(90))
                            .with_stream_fade_stagger(std::time::Duration::from_millis(4))
                            .with_stream_fade_easing(gpui_base::Easing::EaseOut);
                    }
                    state.update(cx, |s, cx| {
                        s.set_motion(motion);
                        s.set_text(&text, cx);
                    });
                    if let Some(hold) = &hold
                        && pending.is_none()
                    {
                        let rendered = state.read(cx).rendered_text();
                        hold.update(cx, |last, _| {
                            if let Some((start, block)) = last
                                && rendered.source().len() <= *start
                                && text.len() > *start
                                && text.starts_with(rendered.source())
                            {
                                pending = Some(block.clone());
                            } else {
                                *last = None;
                            }
                        });
                    }
                    if writing && pending.is_none() {
                        cursor = Some(state.clone());
                    }
                    TextView::new(&state)
                } else {
                    TextView::markdown(("message", id), text)
                };
                let view = linked_view(view, make_extensions(0), preview);
                let view = if let Some(tasks) = toggle_tasks {
                    view.on_task_toggle(move |event, w, cx| {
                        cx.stop_propagation();
                        tasks.toggle(event.marker_range().start, event.checked(), w, cx);
                    })
                } else {
                    view
                };
                v.relative()
                    .child(view)
                    .children(cursor.map(|state| stream_cursor(state, timing)))
            })
            .children(references.and_then(|(card, _)| card))
            .children(pending.map(|p| {
                if let Some(view) = window.with_id(("progressive", id), |w| {
                    w.with_id(pending_offset, |w| progressive::preview(&p, w, cx))
                }) {
                    return view;
                }
                let chart = streaming::rb_streaming_visual_category(p.kind.clone())
                    == streaming::RbStreamingVisualCategory::Chart;
                let height = if chart {
                    307.
                } else {
                    streaming::rb_streaming_preferred_placeholder_height(p.kind.clone()) as f32
                };
                let label = streaming::rb_streaming_placeholder_label(p.kind);
                panel()
                    .min_h(px(height))
                    .debug_selector(|| "pending-visual".into())
                    .child(hig::card_header(
                        gpui_kit_assets::IconName::Sparkles,
                        hig::VIOLET,
                        label,
                        if p.line_count == 1 {
                            "1 line".to_owned()
                        } else {
                            format!("{} lines", p.line_count)
                        },
                    ))
                    .children(p.title)
                    .when(chart, |v| {
                        v.child(div().flex().gap_3().items_end().flex_1().px_4().children(
                            [0.4, 0.6, 0.5, 0.8, 0.65, 0.9].map(|ratio| {
                                div()
                                    .flex_1()
                                    .h(px(118. * ratio))
                                    .rounded_md()
                                    .bg(rgb(BORDER))
                            }),
                        ))
                    })
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .children(p.chips.into_iter().map(|chip| {
                                muted(chip.label)
                                    .rounded_md()
                                    .bg(rgb(BG))
                                    .px_2()
                                    .when(chip.is_parsed, |v| v.text_color(rgb(hig::GREEN)))
                            })),
                    )
            }))
    }
}

// Paint after Markdown layout. The cursor never becomes part of the source,
// selection or clipboard, and cannot wrap a full line onto another row.
fn stream_cursor(
    state: Entity<gpui_base::text::TextViewState>,
    timing: Option<session::ReplyTiming>,
) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            let view = state.read(cx);
            let end = view.rendered_text().source().trim_end().len();
            if let Some(at) =
                view.bounds_for_source_offset(end, gpui_base::text::CaretAffinity::Upstream)
                && at.size.height <= px(48.)
            {
                if let Some(timing) = &timing
                    && end > 0
                    && !view.rendered_text().source().trim().is_empty()
                    && window.content_mask().bounds.intersects(&at)
                {
                    timing.painted();
                }
                let height = at.size.height * 0.75;
                let x = (at.left() + px(2.)).min(bounds.right() - px(3.));
                let origin = point(x, at.center().y - height * 0.5);
                window.paint_quad(
                    fill(Bounds::new(origin, size(px(3.), height)), rgb(hig::VIOLET))
                        .corner_radii(px(1.5)),
                );
            }
        },
    )
    .absolute()
    .inset_0()
}

pub(super) fn event_map(lat: f64, lon: f64) -> Div {
    visual::map(charts::RbMapSpec {
        title: None,
        subtitle: None,
        pins: vec![charts::RbMapPin {
            id: "event".into(),
            label: "Event".into(),
            lat,
            lon,
            detail: None,
            color: None,
        }],
        routes: vec![],
    })
    .render(div().flex().flex_col().max_w(px(310.)).w_full())
}
