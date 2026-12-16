//! Inline media shares one set of resolved embeds between source and preview.
//! Spacers are display rows only. They never enter Markdown, selections or undo.
use super::*;
use crate::live::media::document_resource as resource;
use gpui_component::input::{Spacer, SpacerProvider};
use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    rc::Rc,
    sync::Arc,
};
use vesper_client_knowledge::core::api_helpers::{EmbedClassifyInput, classify_embed};

#[derive(Clone, Debug, PartialEq)]
struct Slot {
    line: usize,
    offset: usize,
    bytes: Range<usize>,
    path: String,
    title: String,
    pdf: bool,
    width: Option<f32>,
    rows: usize,
}

#[derive(Default, PartialEq)]
struct Rows(Vec<Slot>);

impl SpacerProvider for Rows {
    fn spacers(&self, lines: Range<usize>, _: &App) -> Vec<Spacer> {
        let mut result: Vec<Spacer> = Vec::new();
        for slot in self.0.iter().filter(|s| lines.contains(&s.line)) {
            if let Some(last) = result.last_mut().filter(|s| s.line() == slot.line) {
                *last = Spacer::below(slot.line, last.rows() + slot.rows);
            } else {
                result.push(Spacer::below(slot.line, slot.rows));
            }
        }
        result
    }
}

enum Frame {
    Loading,
    Ready(Arc<Image>, usize, usize),
    Failed(&'static str),
}
#[derive(Default)]
pub(super) struct Pictures {
    rows: Rc<Rows>,
    concealed: RefCell<Option<gpui_component::input::TextDecorationCollection>>,
    frames: HashMap<String, Frame>,
    recent: RefCell<VecDeque<String>>,
    // Keep just the last PDF for paging. The authenticated transport caps it at 64 MiB.
    last_pdf: Option<(String, Arc<Vec<u8>>)>,
}

pub(super) fn media_path(embed: &Value) -> Option<&str> {
    if embed["available"] != true {
        return None;
    }
    let path = embed["url"].as_str()?;
    resource(path)?;
    Some(path)
}

fn layout(text: &str, page: &Value) -> Rows {
    let sources = page["embeds"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| {
            let path = media_path(e)?;
            let item: EmbedClassifyInput = serde::Deserialize::deserialize(e).ok()?;
            let kind = classify_embed(&item);
            if !kind.is_image && !kind.is_pdf {
                return None;
            }
            let desc = syntax::EmbedDescriptor {
                ref_str: item.ref_val,
                available: true,
                has_inline_preview: true,
                is_image_embed: kind.is_image,
            };
            Some((desc, path, item.title, kind.is_pdf))
        })
        .collect::<Vec<_>>();
    let descriptors = sources.iter().map(|s| s.0.clone()).collect::<Vec<_>>();
    let mut rows = Rows::default();
    let (mut byte, mut unit, mut line) = (0, 0, 0);
    for group in syntax::group_inline_embeds_by_paragraph(text, &descriptors, None) {
        let start = group.line_range.location;
        let next = byte + utf16::utf16_to_byte(&text[byte..], start - unit);
        line += text[byte..next].bytes().filter(|b| *b == b'\n').count();
        byte = next;
        unit = start;
        for p in group.placements {
            let (_, path, title, pdf) = &sources[p.embed_index];
            let width = p.target.embed_dimensions().map(|size| size.width as f32);
            rows.0.push(Slot {
                line,
                offset: p.token_range.location,
                bytes: {
                    let begin =
                        byte + utf16::utf16_to_byte(&text[byte..], p.token_range.location - unit);
                    begin..begin + p.target.raw.len()
                },
                path: (*path).into(),
                pdf: *pdf,
                title: title
                    .clone()
                    .unwrap_or_else(|| p.target.display_label(None)),
                width,
                rows: if *pdf { 21 } else { 12 },
            });
        }
    }
    rows
}

impl Pictures {
    pub(super) fn at(&self, offset: usize) -> Option<usize> {
        self.rows.0.binary_search_by_key(&offset, |s| s.offset).ok()
    }
}

impl Workspace {
    pub(in crate::shell::knowledge) fn update_media_references(&self, cx: &mut Context<Self>) {
        let k = &self.knowledge;
        let pictures = &k.edit.pictures;
        let spans: Vec<_> = pictures
            .rows
            .0
            .iter()
            .filter(|s| matches!(pictures.frames.get(&s.path), Some(Frame::Ready(..))))
            .map(|s| {
                gpui_component::input::TextDecoration::new(
                    s.bytes.clone(),
                    HighlightStyle {
                        color: Some(rgb(BG).into()),
                        ..Default::default()
                    },
                )
            })
            .collect();
        let mut concealed = pictures.concealed.borrow_mut();
        if let Some(ranges) = concealed.as_ref() {
            ranges.set(spans, cx);
        } else if !spans.is_empty() {
            *concealed = Some(
                k.editor
                    .update(cx, |s, cx| s.create_decorations_collection(spans, cx)),
            );
        }
    }
    pub(in crate::shell::knowledge) fn sync_note_media(&mut self, cx: &mut Context<Self>) {
        let k = &mut self.knowledge;
        let pictures = &mut k.edit.pictures;
        let rows = layout(&k.editor.read(cx).value(), &k.page);
        if rows == *pictures.rows {
            return;
        }
        pictures
            .frames
            .retain(|key, _| rows.0.iter().any(|s| s.path == *key));
        pictures
            .recent
            .get_mut()
            .retain(|key| pictures.frames.contains_key(key));
        if pictures
            .last_pdf
            .as_ref()
            .is_some_and(|(key, _)| !pictures.frames.contains_key(key))
        {
            pictures.last_pdf = None;
        }
        pictures.rows = Rc::new(rows);
        let provider =
            (!pictures.rows.0.is_empty()).then(|| pictures.rows.clone() as Rc<dyn SpacerProvider>);
        k.editor
            .update(cx, |s, cx| s.set_spacer_provider(provider, cx));
        self.update_media_references(cx);
    }

    fn load_inline(&mut self, slot: Slot, page: usize, w: &mut Window, cx: &mut Context<Self>) {
        let Some(client) = &self.client else { return };
        let Some((id, library)) = resource(&slot.path) else {
            return;
        };
        let k = &mut self.knowledge;
        let pictures = &mut k.edit.pictures;
        if !pictures.rows.0.contains(&slot)
            || matches!(pictures.frames.get(&slot.path), Some(Frame::Loading))
        {
            return;
        }
        let editor = k.editor.entity_id();
        let generation = k.generation;
        let epoch = self.account.epoch;
        let path = slot.path.clone();
        // Limit concurrent decodes, especially when flinging through a large document.
        // Completion notifies the view, which requests any still-visible missing slots.
        if pictures
            .frames
            .values()
            .filter(|v| matches!(v, Frame::Loading))
            .count()
            >= 3
        {
            return;
        }
        let recent = pictures.recent.get_mut();
        if !pictures.frames.contains_key(&path) && pictures.frames.len() >= 12 {
            if let Some(pos) = recent
                .iter()
                .position(|key| !matches!(pictures.frames.get(key), Some(Frame::Loading)))
            {
                pictures.frames.remove(&recent.remove(pos).unwrap());
            } else {
                return;
            }
        }
        recent.retain(|key| key != &path);
        recent.push_back(path.clone());
        pictures.frames.insert(path.clone(), Frame::Loading);
        let cached = pictures
            .last_pdf
            .as_ref()
            .filter(|(key, _)| slot.pdf && *key == path)
            .map(|(_, data)| data.clone());
        let pdf = (slot.pdf && cached.is_none()).then(|| {
            if library {
                client.library_bytes(id.into())
            } else {
                client.asset_bytes(id.into())
            }
        });
        let image = (!slot.pdf).then(|| client.preview(path.clone()));
        cx.notify();
        cx.spawn_in(w, async move |this, cx| {
            let mut document = cached;
            let result = async {
                if let Some(rx) = pdf {
                    document = Some(Arc::new(rx.recv().await.map_err(|_| "Session ended")??));
                }
                if let Some(bytes) = document.clone() {
                    cx.background_executor()
                        .spawn(async move { super::pdf::render(&bytes, page) })
                        .await
                } else if let Some(rx) = image
                    && let crate::live::media::Preview::Png(png) =
                        rx.recv().await.map_err(|_| "Session ended")??
                {
                    Ok((png, 1))
                } else {
                    Err("Couldn’t display this image")
                }
            }
            .await;
            let _ = this.update_in(cx, |ws, _, cx| {
                let Some(k) = std::iter::once(&mut ws.knowledge)
                    .chain(ws.parked_notes.values_mut())
                    .find(|k| k.editor.entity_id() == editor)
                else {
                    return;
                };
                if ws.account.epoch != epoch
                    || k.editor.entity_id() != editor
                    || k.generation != generation
                {
                    return;
                }
                let Some(frame) = k.edit.pictures.frames.get_mut(&path) else {
                    return;
                };
                if result.is_ok()
                    && let Some(bytes) = document
                {
                    k.edit.pictures.last_pdf = Some((path, bytes));
                }
                *frame = match result {
                    Ok((png, total)) => Frame::Ready(
                        Arc::new(Image::from_bytes(ImageFormat::Png, png)),
                        page,
                        total,
                    ),
                    Err(msg) => Frame::Failed(msg),
                };
                ws.update_media_references(cx);
                cx.notify();
            });
        })
        .detach();
    }
}

fn card(owner: WeakEntity<Workspace>, index: usize, preview: bool, cx: &mut App) -> Div {
    let Some(entity) = owner.upgrade() else {
        return div();
    };
    let pictures = &entity.read(cx).knowledge.edit.pictures;
    let Some(slot) = pictures.rows.0.get(index).cloned() else {
        return div();
    };
    let frame = pictures.frames.get(&slot.path);
    let button = |label: &'static str, icon: Glyph, page: usize, enabled: bool| {
        let target = slot.clone();
        let ws = owner.clone();
        tool(label, icon)
            .w(px(26.))
            .h(px(24.))
            .disabled(!enabled)
            .on_click(move |_, w, cx| {
                let _ = ws.update(cx, |ws, cx| ws.load_inline(target.clone(), page, w, cx));
            })
    };
    let mut header = div()
        .flex()
        .items_center()
        .gap_1()
        .px_2()
        .h(px(32.))
        .flex_none()
        .text_xs()
        .text_color(rgb(MUTED))
        .child(style::icon(
            if slot.pdf {
                Glyph::FileText
            } else {
                Glyph::Image
            },
            style::BLUE,
            14.,
        ))
        .child(
            div()
                .min_w_0()
                .flex_1()
                .truncate()
                .text_color(rgb(TEXT))
                .font_weight(FontWeight::MEDIUM)
                .child(slot.title.clone()),
        );
    #[cfg(target_os = "macos")]
    if slot.pdf {
        let ws = owner.clone();
        let path = slot.path.clone();
        let title = slot.title.clone();
        header = header.child(
            tool("Open in PDF Viewer", Glyph::ExternalLink)
                .w(px(26.))
                .h(px(24.))
                .on_click(move |_, w, cx| {
                    let _ = ws.update(cx, |ws, cx| {
                        if let Some((id, library)) = resource(&path) {
                            ws.open_pdf_reader(
                                id.to_owned(),
                                library,
                                suggested_name(&title),
                                w,
                                cx,
                            );
                        }
                    });
                }),
        );
    }
    let mut body = div()
        .flex()
        .flex_1()
        .min_h_0()
        .items_center()
        .justify_center()
        .text_color(rgb(MUTED))
        .text_xs()
        .overflow_hidden()
        .rounded_md();
    match frame {
        Some(Frame::Ready(image, page, total)) => {
            if slot.pdf {
                header = header
                    .child(button(
                        "Previous PDF page",
                        Glyph::ChevronLeft,
                        page.saturating_sub(1),
                        *page > 1,
                    ))
                    .child(format!("{page} / {total}"))
                    .child(button(
                        "Next PDF page",
                        Glyph::ChevronRight,
                        page + 1,
                        page < total,
                    ));
            }
            body = body.child(
                img(image.clone())
                    .size_full()
                    .object_fit(ObjectFit::Contain)
                    .when_some(slot.width, |v, width| v.max_w(px(width))),
            );
        }
        Some(Frame::Failed(msg)) => {
            header = header.child(button("Retry preview", Glyph::RefreshCw, 1, true));
            body = body.child(*msg);
        }
        _ => {
            body = body.child("Loading…");
        }
    }
    // A Markdown preview can lay out offscreen blocks too. Start downloads only
    // when a block actually enters the scroll viewport.
    let path = slot.path.clone();
    let request = slot.clone();
    let visible = canvas(
        move |bounds, w, cx| {
            if !bounds.intersects(&w.content_mask().bounds) {
                return;
            }
            let Some(entity) = owner.upgrade() else {
                return;
            };
            let pics = &entity.read(cx).knowledge.edit.pictures;
            if pics.frames.contains_key(&path) {
                let mut recent = pics.recent.borrow_mut();
                if recent.back() != Some(&path) {
                    recent.retain(|key| key != &path);
                    recent.push_back(path);
                }
            } else {
                w.defer(cx, move |w, cx| {
                    let _ = owner.update(cx, |ws, cx| {
                        if !ws
                            .knowledge
                            .edit
                            .pictures
                            .frames
                            .contains_key(&request.path)
                        {
                            ws.load_inline(request, 1, w, cx);
                        }
                    });
                });
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0();
    div().w_full().child(
        div()
            .id((
                if preview {
                    "preview-embed"
                } else {
                    "edit-embed"
                },
                index,
            ))
            .w_full()
            .h(px(slot.rows as f32 * 23.))
            .py_1()
            .relative()
            .child(visible)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .size_full()
                    .bg(rgb(SURFACE))
                    .rounded_lg()
                    .border_1()
                    .border_color(rgb(style::LINE))
                    .child(header)
                    .child(body.mx_2().mb_2()),
            ),
    )
}

pub(super) fn preview_card(owner: WeakEntity<Workspace>, index: usize, cx: &mut App) -> Div {
    card(owner, index, true, cx)
}

impl Workspace {
    pub(super) fn note_media_layer(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let rows = self.knowledge.edit.pictures.rows.clone();
        if rows.0.is_empty() {
            return None;
        }
        let editor = self.knowledge.editor.clone();
        let owner = cx.weak_entity();
        Some(
            canvas(
                move |bounds, w, cx| {
                    let mut elements = Vec::new();
                    let state = editor.read(cx);
                    let (Some(text), Some(height)) = (state.text_bounds(), state.line_height())
                    else {
                        return elements;
                    };
                    let origin = text.origin.y + state.scroll_offset().y;
                    let mut previous = None;
                    let mut extra = 0;
                    let mut visible = vec![];
                    for (i, slot) in rows.0.iter().enumerate() {
                        let Some(range) = state
                            .display_map()
                            .buffer_line_to_display_row_range(slot.line)
                        else {
                            continue;
                        };
                        if previous != Some(slot.line) {
                            extra = 0;
                            previous = Some(slot.line);
                        }
                        let y = origin + height * (range.end + extra) as f32;
                        extra += slot.rows;
                        if y >= bounds.bottom() {
                            break;
                        }
                        if y + height * slot.rows as f32 <= bounds.top() {
                            continue;
                        }
                        visible.push((i, y));
                    }
                    for (i, y) in visible {
                        let mut item = card(owner.clone(), i, false, cx).into_any_element();
                        item.prepaint_as_root(
                            point(text.left(), y),
                            size(
                                AvailableSpace::Definite(text.size.width),
                                AvailableSpace::MaxContent,
                            ),
                            w,
                            cx,
                        );
                        elements.push(item);
                    }
                    elements
                },
                |_, elements, w, cx| {
                    for mut item in elements {
                        item.paint(w, cx);
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
    }
}

#[cfg(feature = "snapshots")]
impl Workspace {
    pub(in crate::shell::knowledge) fn check_inline(
        &mut self,
        page: usize,
        next: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let pics = &self.knowledge.edit.pictures;
        if pics.rows.0.len() != 2 {
            return false;
        }
        let slot = pics.rows.0.iter().find(|s| s.pdf).unwrap().clone();
        let image = pics.rows.0.iter().find(|s| !s.pdf).unwrap();
        if !matches!(pics.frames.get(&image.path), Some(Frame::Ready(_, 1, 1)))
            || !matches!(pics.frames.get(&slot.path),Some(Frame::Ready(_,current,2)) if *current==page)
        {
            return false;
        }
        if next {
            self.load_inline(slot, 2, w, cx);
        }
        true
    }
}

#[cfg(target_os = "macos")]
impl Workspace {
    pub(in crate::shell) fn print_images(
        &self,
        body: &str,
        remote: Option<&Value>,
    ) -> Vec<(Range<usize>, String)> {
        print_slots(body, remote.unwrap_or(&self.knowledge.page))
    }
}
#[cfg(target_os = "macos")]
fn print_slots(body: &str, page: &Value) -> Vec<(Range<usize>, String)> {
    let mut slots = layout(body, page)
        .0
        .into_iter()
        .filter(|s| !s.pdf)
        .map(|s| (s.bytes, s.path))
        .collect::<Vec<_>>();
    let mut fenced = false;
    let mut offset = 0;
    for line in body.split_inclusive('\n') {
        if line.trim_start().starts_with("```") {
            fenced = !fenced
        }
        if !fenced {
            for (start, _) in line.match_indices("![") {
                let Some((_, tail)) = line[start..].split_once("](") else {
                    continue;
                };
                let Some((path, rest)) = tail.split_once(')') else {
                    continue;
                };
                if resource(path).is_some() {
                    slots.push((
                        offset + start..offset + line.len() - rest.len(),
                        path.to_owned(),
                    ))
                }
            }
        }
        offset += line.len()
    }
    slots.sort_by_key(|(r, _)| r.start);
    slots.dedup_by_key(|(r, _)| r.start);
    slots
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn print_only_fetches_document_images_outside_code() {
        let text = "é ![plot](/api/v1/library/abc/content) ![outside](https://example.com/a.png)\n\x60\x60\x60\n![literal](/api/v1/knowledge/assets/x)\n\x60\x60\x60";
        let slots = print_slots(text, &Value::Null);
        assert_eq!(slots.len(), 1);
        assert_eq!(
            &text[slots[0].0.clone()],
            "![plot](/api/v1/library/abc/content)"
        );
    }

    #[test]
    fn repeated_and_resized_embeds_track_edits_and_ignore_code() {
        let image = "![[attachment:a/sky.png]]";
        let doc = "![[library:d/paper.pdf]]";
        let page = json!({"embeds":[
            {"ref":image,"kind":"image","available":true,"url":"/api/v1/knowledge/assets/a"},
            {"ref":doc,"kind":"file","title":"paper.PDF","available":true,"url":"/api/v1/library/d/content"}
        ]});
        let text =
            format!("🙂 雪\n{image} {doc}\n\n```\n{image}\n```\n![[attachment:a/sky.png|210]]");
        let rows = layout(&text, &page);
        assert_eq!(
            rows.0.iter().map(|s| (s.line, s.pdf)).collect::<Vec<_>>(),
            [(1, false), (1, true), (6, false)]
        );
        assert_eq!(rows.0[0].offset, utf16::utf16_len("🙂 雪\n"));
        assert_eq!(rows.0[2].width, Some(210.));
        let shifted = layout(&format!("\n{text}"), &page);
        assert_eq!(shifted.0[0].line, 2);
        assert!(layout("deleted", &page).0.is_empty());
    }

    #[test]
    fn unavailable_or_external_media_get_no_display_rows() {
        let mut embed = json!({"ref":"![[a]]","kind":"file","available":false,"content_type":"application/pdf","url":"/api/v1/library/doc/content"});
        assert!(layout("![[a]]", &json!({"embeds":[embed]})).0.is_empty());
        embed["available"] = json!(true);
        for path in [
            "/api/v1/knowledge/assets/a#b",
            "/api/v1/library/../content",
            "/api/v1/library/%2f/content",
            "https://other.invalid/file",
        ] {
            embed["url"] = json!(path);
            assert!(layout("![[a]]", &json!({"embeds":[embed]})).0.is_empty());
        }
    }
}
