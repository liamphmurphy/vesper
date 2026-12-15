use super::*;
use gpui_component::text::MarkdownExtensions;
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock},
};
use vesper_client_knowledge::editor::{
    markdown_links::slug,
    markdown_source::{encode_uri_component, percent_decode},
};

static MARKDOWN: LazyLock<MarkdownExtensions> =
    LazyLock::new(|| MarkdownExtensions::default().raw_html(false));

#[derive(Default)]
pub(super) struct Pictures {
    // Only resolved, visible page embeds are eligible for authenticated loads.
    by_path: HashMap<String, Option<Arc<Image>>>,
}

pub(super) fn image_path(embed: &Value) -> Option<&str> {
    if embed["available"] != true || !embed["content_type"].as_str()?.starts_with("image/") {
        return None;
    }
    let path = embed["url"].as_str()?;
    let id = path.strip_prefix("/api/v1/knowledge/assets/").or_else(|| {
        path.strip_prefix("/api/v1/library/")?
            .strip_suffix("/content")
    })?;
    (!id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')).then_some(path)
}

pub(super) struct Preview {
    pub(super) rendered: SharedString,
    source: SharedString,
    tables: HashMap<usize, usize>,
    // Unchanged preview spans and where they start in the Markdown buffer.
    unchanged: Vec<(Range<usize>, usize)>,
}

fn escaped_label(label: &str) -> String {
    let mut escaped = String::new();
    for c in label.chars() {
        if c.is_ascii_punctuation() {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    escaped
}

impl Preview {
    pub(super) fn build(source: SharedString, page: &Value, pictures: &Pictures) -> Self {
        let mut rendered = String::with_capacity(source.len());
        let mut unchanged = Vec::new();
        let (mut start, mut unit) = (0, 0);
        for token in syntax::scan(&source) {
            let target = match token.kind {
                SyntaxKind::WikiLink { target } | SyntaxKind::Embed { target } => target,
                _ => continue,
            };
            if token.range.location < unit {
                continue;
            }
            // Tokens are ordered. Only walk the intervening text once.
            let offset =
                start + utf16::utf16_to_byte(&source[start..], token.range.location - unit);
            let end = offset + target.raw.len();
            if source.get(offset..end) != Some(target.raw.as_str()) {
                continue;
            }
            let before = rendered.len();
            rendered.push_str(&source[start..offset]);
            unchanged.push((before..rendered.len(), start));
            let label = escaped_label(&target.display_label(None));
            if target.is_embed {
                let resolved = page["embeds"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|e| e["ref"].as_str() == Some(target.raw.as_str()));
                if let Some(path) = resolved.and_then(image_path)
                    && pictures.by_path.get(path).is_some_and(Option::is_some)
                {
                    rendered.push_str(&format!("![{label}]({path})"));
                } else if let Some(body) = resolved.and_then(|e| e["markdown"].as_str()) {
                    rendered.push_str(&format!("\n\n> **{label}**\n"));
                    for line in body.lines() {
                        rendered.push_str(&format!("> {line}\n"));
                    }
                    rendered.push('\n');
                } else {
                    rendered.push_str(&format!("**{label}**"));
                }
            } else {
                rendered.push_str(&format!(
                    "[{label}](wikilink:{})",
                    encode_uri_component(&target.ref_str)
                        .replace('(', "%28")
                        .replace(')', "%29")
                ));
            }
            start = end;
            unit = token.range.end();
        }
        let before = rendered.len();
        rendered.push_str(&source[start..]);
        unchanged.push((before..rendered.len(), start));
        let mut result = Self {
            source,
            rendered: rendered.into(),
            unchanged,
            tables: HashMap::new(),
        };
        result.tables = result.table_offsets();
        result
    }

    pub(super) fn table_offsets(&self) -> HashMap<usize, usize> {
        if !self.source.contains('|') {
            return HashMap::new();
        }
        vesper_client_knowledge::editor::table::parse_tables(&self.source)
            .into_iter()
            .filter_map(|table| {
                let offset = table.utf8_byte_start;
                self.unchanged.iter().find_map(|(r, start)| {
                    let delta = offset.checked_sub(*start)?;
                    (delta < r.len()).then_some((r.start + delta, offset))
                })
            })
            .collect()
    }

    // Task markers inside transcluded notes aren't editable in the host.
    pub(super) fn task_offset(&self, marker: Range<usize>) -> Option<usize> {
        let (span, start) = self
            .unchanged
            .iter()
            .find(|(r, _)| r.start <= marker.start && marker.end <= r.end)?;
        let offset = *start + (marker.start - span.start);
        matches!(
            self.source.get(offset..offset + 3),
            Some("[ ]" | "[x]" | "[X]")
        )
        .then_some(offset + 1)
    }
}

pub(super) enum Destination {
    Wiki(syntax::WikiTarget),
    External,
}

pub(super) fn destination(url: &str) -> Option<Destination> {
    if let Some(raw) = url.strip_prefix("wikilink:") {
        return syntax::parse_wiki_target(&format!("[[{}]]", percent_decode(raw)?))
            .map(Destination::Wiki);
    }
    if let Some(anchor) = url.strip_prefix('#') {
        return syntax::parse_wiki_target(&format!("[[#{}]]", percent_decode(anchor)?))
            .map(Destination::Wiki);
    }
    if url.chars().any(|c| {
        c.is_whitespace()
            || c.is_control()
            || matches!(c, '\\' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    }) {
        return None;
    }
    let parsed = url::Url::parse(url).ok()?;
    if matches!(parsed.scheme(), "http" | "https") {
        let authority = url.split_once("://")?.1.split(['/', '?', '#']).next()?;
        if authority.is_empty() || authority.contains(['@', '%']) {
            return None;
        }
    }
    match parsed.scheme() {
        "http" | "https"
            if parsed.has_host() && parsed.username().is_empty() && parsed.password().is_none() =>
        {
            Some(Destination::External)
        }
        "mailto" if parsed.path().contains('@') => Some(Destination::External),
        _ => None,
    }
}

pub(super) fn anchor_range(text: &str, anchor: &str) -> Option<Range<usize>> {
    syntax::scan(text).into_iter().find_map(|token| {
        let matched = match token.kind {
            SyntaxKind::Heading { .. } if !anchor.starts_with('^') => {
                let title = utf16::utf16_slice(text, token.content_range).trim();
                title == anchor || (!slug(anchor).is_empty() && slug(title) == slug(anchor))
            }
            SyntaxKind::BlockId { id } => anchor.strip_prefix('^') == Some(id.as_str()),
            _ => false,
        };
        matched.then(|| byte_range(text, token.content_range))
    })
}

impl Workspace {
    pub(super) fn note_follow_target(
        &mut self,
        target: syntax::WikiTarget,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if target.target.is_empty()
            && let Some(anchor) = target.anchor
        {
            self.jump_note_anchor(anchor, w, cx);
        } else {
            self.follow_wiki(target.ref_str, w, cx);
        }
    }
    pub(in crate::shell::knowledge) fn jump_note_anchor(
        &mut self,
        anchor: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = self.knowledge.editor.read(cx).value();
        if let Some(range) = anchor_range(&text, &anchor) {
            if self.knowledge.edit.mode == Mode::Preview {
                self.knowledge.edit.mode = Mode::Edit;
                self.knowledge.edit.preview = None;
            }
            self.knowledge.editor.update(cx, |state, cx| {
                state.focus(w, cx);
                state.set_selected_range(range, cx);
            });
        } else {
            self.knowledge.error = Some(format!("Couldn’t find “{anchor}” on this page."));
        }
        cx.notify();
    }

    pub(super) fn refresh_note_preview(&mut self, cx: &mut Context<Self>) {
        let note = &mut self.knowledge;
        note.edit.preview = (note.edit.mode != Mode::Edit).then(|| {
            Preview::build(
                note.editor.read(cx).value(),
                &note.page,
                &note.edit.pictures,
            )
        });
    }

    pub(super) fn load_note_images(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(client) = &self.client else { return };
        let note = &mut self.knowledge;
        let generation = note.generation;
        for path in note.page["embeds"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(image_path)
        {
            let cache = &mut note.edit.pictures.by_path;
            if cache.contains_key(path) || cache.len() >= 12 {
                continue;
            }
            let path = path.to_owned();
            cache.insert(path.clone(), None);
            let rx = client.preview(path.clone());
            cx.spawn_in(w, async move |this, cx| {
                let Ok(Ok(crate::live::media::Preview::Png(bytes))) = rx.recv().await else {
                    return;
                };
                let _ = this.update_in(cx, |this, _, cx| {
                    if this.knowledge.generation != generation {
                        return;
                    }
                    let image = Arc::new(Image::from_bytes(ImageFormat::Png, bytes));
                    this.knowledge
                        .edit
                        .pictures
                        .by_path
                        .insert(path, Some(image));
                    this.refresh_note_preview(cx);
                    cx.notify();
                });
            })
            .detach();
        }
    }

    pub(super) fn note_preview_view(
        &self,
        preview: &Preview,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let generation = self.knowledge.generation;
        let links = cx.weak_entity();
        let tasks = links.clone();
        let tables = links.clone();
        let offsets = preview.tables.clone();
        let task_source = preview.source.clone();
        let pictures = self.knowledge.edit.pictures.by_path.clone();
        let text = TextView::markdown(
            ("note-rendered", generation as usize),
            preview.rendered.clone(),
        )
        .markdown_extensions(MARKDOWN.clone())
        .selectable(true)
        .image_source(move |uri| {
            pictures
                .get(&uri.to_string())
                .and_then(Clone::clone)
                .map(ImageSource::Image)
                .unwrap_or_else(|| ImageSource::Custom(Arc::new(|_, _| None)))
        })
        .link(|link, _| destination(&link.url).map(|_| link.clone()))
        .link_tooltip(|url, window, cx| {
            let label = match destination(url) {
                Some(Destination::Wiki(target)) => target.ref_str,
                _ => url.to_string(),
            };
            gpui_component::tooltip::Tooltip::new(label).build(window, cx)
        })
        .on_link_click(move |url, _, w, cx| match destination(url) {
            Some(Destination::External) => cx.open_url(url),
            Some(Destination::Wiki(target)) => {
                let _ = links.update(cx, |this, cx| {
                    if this.knowledge.generation == generation {
                        this.note_follow_target(target, w, cx);
                    }
                });
            }
            None => {}
        })
        .table_actions(move |table, _, _| {
            let owner = tables.clone();
            let offset = table
                .span
                .as_ref()
                .and_then(|span| offsets.get(&span.start).copied());
            div().when_some(offset, |v, offset| {
                v.child(
                    Button::new("note-edit-table")
                        .small()
                        .ghost()
                        .label("Edit table")
                        .on_click(move |_, w, cx| {
                            let _ = owner.update(cx, |this, cx| {
                                if this.knowledge.generation == generation {
                                    this.edit_note_table(offset, w, cx);
                                }
                            });
                        }),
                )
            })
        })
        .on_task_toggle(move |event, w, cx| {
            let _ = tasks.update(cx, |this, cx| {
                let note = &this.knowledge;
                if note.generation != generation {
                    return;
                }
                let Some(preview) = &note.edit.preview else {
                    return;
                };
                if preview.source != task_source {
                    return;
                }
                let Some(offset) = preview.task_offset(event.marker_range()) else {
                    return;
                };
                note.editor.update(cx, |state, cx| {
                    if state.value() != preview.source {
                        return;
                    }
                    let selected = state.selected_range();
                    let reversed = state.is_selection_reversed();
                    state.set_selected_range(offset..offset + 1, cx);
                    state.replace(if event.checked() { "x" } else { " " }, w, cx);
                    state.set_selected_range_with_direction(selected, reversed, cx);
                });
            });
        });
        div()
            .id(("note-preview", generation as usize))
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll()
            .px(px(28.))
            .py(px(24.))
            .text_size(px(15.))
            .line_height(px(23.))
            .child(div().w_full().max_w(px(740.)).mx_auto().child(text))
    }
}
