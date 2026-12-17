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
mod displays;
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
mod plans;
pub(super) use plans::comparison;
mod references;
mod replies;
#[cfg(any(test, feature = "snapshots"))]
pub(super) mod samples;
mod source_editor;
mod special;
mod story;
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
    linked_view(id, text, extensions, None)
}
fn linked_view(
    id: impl Into<ElementId>,
    text: String,
    extensions: MarkdownExtensions,
    preview: Option<Entity<Option<i64>>>,
) -> TextView {
    let cites = preview.is_some();
    TextView::markdown(id, text)
        .style(
            text_style(),
        )
        .selectable(true)
        .markdown_extensions(extensions)
        .image_source(|_| ImageSource::Custom(Arc::new(|_, _| None)))
        .link(move |link, _| (safe_link(&link.url)|| (cites && link.url.starts_with("cite:"))).then(|| link.clone()))
        .link_tooltip(|url, window, cx| {
            gpui_component::tooltip::Tooltip::new(url.clone()).build(window, cx)
        })
        .on_link_click(move |url, _, w, cx| {
            if let Some(state)=&preview && let Some(number)=url.strip_prefix("cite:").and_then(|v|v.parse().ok()) {
                state.update(cx,|v,_| *v=if *v==Some(number){None}else{Some(number)});
                w.refresh();return;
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
    Body {
        id,
        markdown: markdown.to_owned(),
        streaming,
    }
}

#[derive(IntoElement)]
struct Body {
    id: usize,
    markdown: String,
    streaming: bool,
}

impl RenderOnce for Body {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            id,
            markdown,
            streaming,
        } = self;
        let (mut text, pending) = if streaming {
            prepare(&markdown, true)
        } else {
            (markdown, None)
        };
        let reply =
            if streaming || !(text.contains("~~~") || text.contains("```") || text.contains('[')) {
                None
            } else {
                Reply::for_body(id, &text, window, cx)
            };
        let references = references::strip(&mut text, id, streaming, window, cx);
        let checklist = reply
            .as_ref()
            .and_then(|r| r.checklist(&mut text, window, cx))
            .map(Arc::new);
        let task_target = reply.clone();
        let tasks = checklist.clone();
        let target = reply.clone();
        let extensions = CHAT
            .clone()
            .block_renderer("chat-tasks", move |node, window, cx| {
                let offset = node.source_range().map_or(0, |r| r.start);
                div()
                    .id(("chat-tasks", offset))
                    .children(node.data::<Arc<checks::TaskList>>().map(|list| {
                        checks::task_view(
                            frame::base(f32::from(window.viewport_size().width), false),
                            list,
                            offset,
                            tasks.clone(),
                            task_target.as_ref(),
                            window,
                            cx,
                        )
                    }))
            })
            .block_renderer("checks", |node, _, _| {
                div()
                    .id(("checklist", node.source_range().map_or(0, |r| r.start)))
                    .children(
                        node.data::<Arc<checks::Checks>>()
                            .map(|v| checks::render(v, node.as_markdown().to_string())),
                    )
            })
            .block_renderer("embed", move |node, _, _| {
                let mut hash = DefaultHasher::new();
                (&target, node.source_range(), node.as_markdown()).hash(&mut hash);
                let block = div().id(("chat-embed", hash.finish() as usize)).min_w_0();
                match (&target, node.data::<Arc<embeds::Content>>()) {
                    (Some(reply), Some(content)) => {
                        block.child(embeds::View(content.clone(), reply.clone()))
                    }
                    _ => block.child(source_code("source", node.as_text(), "text")),
                }
            })
            .block_renderer("vesper", move |node, _, _| {
                let offset = node.source_range().map_or(0, |r| r.start);
                let mut hash = DefaultHasher::new();
                (&reply, offset, node.as_markdown()).hash(&mut hash);
                div()
                    .id(("fence", hash.finish() as usize))
                    .min_w_0()
                    .children(node.data::<Arc<card::Card>>().cloned().map(|card| {
                        card::View(
                            card,
                            reply.clone().map(|mut r| {
                                r.offset = offset;
                                r
                            }),
                        )
                    }))
            });
        div()
            .flex()
            .flex_col()
            .min_w_0()
            .gap_2()
            .when(!text.is_empty(), |v| {
                let view = linked_view(
                    ("message", id),
                    text,
                    extensions,
                    references.as_ref().map(|(_, v)| v.clone()),
                )
                .stream_fade(streaming);
                v.child(if let Some(tasks) = checklist {
                    view.on_task_toggle(move |event, w, cx| {
                        cx.stop_propagation();
                        tasks.toggle(event.marker_range().start, event.checked(), w, cx);
                    })
                } else {
                    view
                })
            })
            .children(references.map(|(card, _)| card))
            .children(pending.map(|p| {
                let label = streaming::rb_streaming_placeholder_label(p.kind);
                panel()
                    .child(hig::card_header(
                        gpui_kit_assets::IconName::Sparkles,
                        hig::VIOLET,
                        label,
                        format!("{} lines", p.line_count),
                    ))
                    .children(p.title)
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
