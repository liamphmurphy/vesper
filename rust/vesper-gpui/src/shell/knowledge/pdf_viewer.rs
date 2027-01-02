//! Native in-tab GPUI PDF viewer with multi-page navigation, zoom, thumbnail rail,
//! text search, reader highlight annotations, and save-copy support.
use super::*;
use crate::live::media::document_resource;
use crate::shell::style as hig;
use gpui_component::{Icon, input::InputEvent};
use gpui_kit_assets::IconName as Glyph;
use std::{collections::HashMap, sync::Arc};

const COLORS: [(&str, &str, u32); 5] = [
    ("yellow", "Yellow", hig::ORANGE),
    ("green", "Mint", hig::GREEN),
    ("blue", "Blue", hig::BLUE),
    ("pink", "Pink", hig::PINK),
    ("purple", "Violet", hig::VIOLET),
];

#[derive(Default, PartialEq)]
struct AnnotationDraft {
    quote: String,
    note: String,
    color: &'static str,
    range: Option<std::ops::Range<usize>>,
}

impl AnnotationDraft {
    fn quote_range(&self, text: &str) -> Option<std::ops::Range<usize>> {
        let quote = self.quote.as_str();
        if quote.is_empty() {
            return None;
        }
        if let Some(range) = &self.range
            && text.get(range.clone()) == Some(quote)
        {
            return Some(range.clone());
        }
        // A typed passage can be anchored only if its location is unambiguous.
        let start = text.find(quote)?;
        (text.rfind(quote) == Some(start)).then_some(start..start + quote.len())
    }
}

pub(in crate::shell) struct InlinePdfViewer {
    pub source_path: String,
    pub title: String,
    pub bytes: Option<Arc<Vec<u8>>>,
    pub loading: bool,
    pub error: Option<String>,
    pub page: usize,
    pub page_count: usize,
    pub zoom_pct: u32,
    pub fit: bool,
    pub thumbnails_open: bool,
    pub search_open: bool,
    pub annotate_open: bool,
    pub color: &'static str,
    pub frames: HashMap<(usize, u32), Arc<Image>>,
    pub rendering: HashMap<(usize, u32), bool>,
    pub page_texts: Vec<String>,
    pub annotations: Vec<Value>,
    saving: bool,
    notes_epoch: u64,
    notes_loading: bool,
    notes_failed: bool,
    next_notes: Option<String>,
    pub search_input: Entity<InputState>,
    pub quote_input: Entity<InputState>,
    pub note_input: Entity<InputState>,
    pub generation: u64,
    drafts: HashMap<(String, usize), AnnotationDraft>,
    loaded: Option<(String, usize)>,
    passage: Entity<TextareaState>,
    range: Option<std::ops::Range<usize>>,
    position: Option<(usize, u32, bool)>,
    moved: bool,
    /// Rendered on this device, such as a print preview: nothing syncs to the server.
    pub local: bool,
    /// The page to return to when a local document is done.
    pub origin: Option<usize>,
}

impl InlinePdfViewer {
    pub(in crate::shell) fn new(w: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let search_input = cx.new(|cx| InputState::new(w, cx).placeholder("Find in PDF…"));
        let quote_input =
            cx.new(|cx| InputState::new(w, cx).placeholder("Highlighted quote or passage…"));
        let note_input = cx.new(|cx| InputState::new(w, cx).placeholder("Margin note (optional)…"));
        for input in [&search_input, &quote_input, &note_input] {
            cx.subscribe_in(input, w, |ws, entity, ev: &InputEvent, w, cx| {
                if matches!(ev, InputEvent::Change) {
                    if entity == &ws.knowledge.pdf.search_input {
                        ws.jump_pdf_first_match(cx);
                        ws.request_knowledge_pdf_frame(w, cx);
                    }
                    cx.notify();
                }
            })
            .detach();
        }
        Self {
            source_path: String::new(),
            title: String::new(),
            bytes: None,
            loading: false,
            error: None,
            page: 1,
            page_count: 1,
            zoom_pct: 100,
            fit: true,
            thumbnails_open: true,
            search_open: false,
            annotate_open: false,
            color: "yellow",
            frames: HashMap::new(),
            rendering: HashMap::new(),
            page_texts: Vec::new(),
            annotations: Vec::new(),
            saving: false,
            notes_epoch: 0,
            notes_loading: false,
            notes_failed: false,
            next_notes: None,
            search_input,
            quote_input,
            note_input,
            generation: 0,
            drafts: Default::default(),
            loaded: None,
            range: None,
            position: None,
            moved: false,
            local: false,
            origin: None,
            passage: cx.new(|cx| TextareaState::new(w, cx).rows(4)),
        }
    }

    /// Forgets the previous document before a new one loads.
    fn reset(&mut self, title: String, page: usize, w: &mut Window, cx: &mut Context<Workspace>) {
        self.generation += 1;
        self.title = if title.trim().is_empty() {
            "Document.pdf".into()
        } else {
            title
        };
        self.bytes = None;
        self.error = None;
        self.frames.clear();
        self.rendering.clear();
        self.page_texts.clear();
        self.annotations.clear();
        self.saving = false;
        self.notes_loading = false;
        self.notes_failed = false;
        self.next_notes = None;
        self.page = page.max(1);
        self.page_count = 1;
        self.position = None;
        self.zoom_pct = 100;
        self.fit = true;
        self.moved = false;
        self.search_open = false;
        self.local = false;
        self.origin = None;
        self.search_input.update(cx, |s, cx| s.set_value("", w, cx));
        self.sync_annotation(w, cx);
    }

    fn draft(&self, cx: &App) -> AnnotationDraft {
        AnnotationDraft {
            quote: self.quote_input.read(cx).value().to_string(),
            note: self.note_input.read(cx).value().to_string(),
            color: self.color,
            range: self.range.clone(),
        }
    }

    fn sync_annotation(&mut self, w: &mut Window, cx: &mut Context<Workspace>) {
        let key = (self.source_path.clone(), self.page);
        if self.loaded.as_ref() == Some(&key) {
            return;
        }
        if let Some(old) = self.loaded.take() {
            let draft = self.draft(cx);
            if !draft.quote.is_empty() || !draft.note.is_empty() {
                self.drafts.insert(old, draft);
            }
        }
        let draft = self.drafts.remove(&key);
        self.annotate_open = draft.is_some();
        let draft = draft.unwrap_or(AnnotationDraft {
            color: "yellow",
            ..Default::default()
        });
        self.color = draft.color;
        self.range = draft.range;
        self.quote_input
            .update(cx, |s, cx| s.set_value(draft.quote, w, cx));
        self.note_input
            .update(cx, |s, cx| s.set_value(draft.note, w, cx));
        self.loaded = Some(key);
        self.load_passage(w, cx);
    }

    fn load_passage(&self, w: &mut Window, cx: &mut Context<Workspace>) {
        let passage = self
            .page_texts
            .get(self.page - 1)
            .cloned()
            .unwrap_or_default();
        self.passage.update(cx, |s, cx| s.set_value(passage, w, cx));
    }

    pub(in crate::shell) fn scale_px(&self) -> u32 {
        let base = if self.fit {
            1280
        } else {
            (1280 * self.zoom_pct) / 100
        };
        base.clamp(480, 2560)
    }

    pub(in crate::shell) fn matching_pages(&self, query: &str) -> Vec<usize> {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return Vec::new();
        }
        self.page_texts
            .iter()
            .enumerate()
            .filter_map(|(idx, text)| text.to_ascii_lowercase().contains(&q).then_some(idx + 1))
            .collect()
    }
}

impl Workspace {
    pub(in crate::shell) fn ensure_knowledge_pdf(
        &mut self,
        source_path: String,
        title: String,
        initial_page: Option<usize>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let viewer = &mut self.knowledge.pdf;
        if viewer.source_path == source_path && (viewer.loading || viewer.bytes.is_some()) {
            if let Some(p) = initial_page.filter(|p| *p >= 1)
                && viewer.page != p
            {
                viewer.moved = true;
                viewer.page = if viewer.loading {
                    p
                } else {
                    p.min(viewer.page_count.max(1))
                };
                self.request_knowledge_pdf_frame(w, cx);
            }
            return;
        }
        viewer.source_path = source_path.clone();
        viewer.reset(title, initial_page.unwrap_or(1), w, cx);
        let stamp = viewer.generation;

        let Some((id, from_library)) = document_resource(&source_path) else {
            viewer.loading = false;
            viewer.error = Some("Unsupported PDF asset path.".into());
            cx.notify();
            return;
        };
        let Some(client) = self.client.clone() else {
            viewer.loading = false;
            return;
        };
        viewer.loading = true;
        let rx = if from_library {
            client.library_bytes(id.to_owned())
        } else {
            client.asset_bytes(id.to_owned())
        };
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("source_kind", "pdf")
            .append_pair("source_id", &source_path)
            .finish();
        self.note_request(
            Method::GET,
            format!("/api/v1/reader/progress?{query}"),
            None,
            w,
            cx,
            move |ws, res, w, cx| {
                let Ok(progress) = res else { return };
                let v = &mut ws.knowledge.pdf;
                if v.generation != stamp || v.moved {
                    return;
                }
                let pos = &progress["position"];
                if initial_page.is_none()
                    && let Some(n) = pos["page_index"].as_u64()
                {
                    v.page = (n as usize).saturating_add(1);
                    if v.bytes.is_some() {
                        v.page = v.page.min(v.page_count);
                    }
                }
                if let Some(zoom) = pos["zoom"].as_f64() {
                    v.zoom_pct = (zoom * 100.).round().clamp(50., 250.) as u32;
                    v.fit = pos["fit"].as_bool().unwrap_or(false);
                }
                v.position = None;
                ws.request_knowledge_pdf_frame(w, cx);
                cx.notify();
            },
        );
        self.load_knowledge_pdf_annotations(source_path, w, cx);
        self.show_pdf_bytes(
            stamp,
            async move { rx.recv().await.map_err(|_| "PDF download interrupted")? },
            w,
            cx,
        );
        cx.notify();
    }

    /// Opens a PDF made on this device, such as a print preview. It has no
    /// server source, so reading position and highlights aren't kept.
    #[cfg(any(target_os = "macos", test))]
    pub(in crate::shell) fn open_local_pdf(
        &mut self,
        title: String,
        bytes: Vec<u8>,
        origin: Option<usize>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let viewer = &mut self.knowledge.pdf;
        viewer.source_path = String::new();
        viewer.reset(title, 1, w, cx);
        viewer.local = true;
        viewer.origin = origin;
        viewer.annotate_open = false;
        viewer.loading = true;
        let stamp = viewer.generation;
        self.show_pdf_bytes(stamp, async move { Ok(bytes) }, w, cx);
        cx.notify();
    }

    /// Parses and renders the first page off the main thread, for the document
    /// generation that asked.
    fn show_pdf_bytes(
        &mut self,
        stamp: u64,
        fetched: impl std::future::Future<Output = Result<Vec<u8>, &'static str>> + 'static,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let epoch = self.account.epoch;
        let slot = self.note_slot;
        cx.spawn_in(w, async move |this, cx| {
            let processed = match fetched.await {
                Ok(bytes) if bytes.starts_with(b"%PDF-") => {
                    let arc = Arc::new(bytes);
                    let clone = arc.clone();
                    let parsed = cx
                        .background_executor()
                        .spawn(async move {
                            let texts = super::editor::pdf::extract_text_pages(&clone);
                            let first = super::editor::pdf::render_scaled(&clone, 1, 1280);
                            (texts, first)
                        })
                        .await;
                    Ok((arc, parsed.0, parsed.1))
                }
                Err(e) => Err(e),
                Ok(_) => Err("Invalid PDF document bytes"),
            };
            let _ = this.update_in(cx, |ws, w, cx| {
                if ws.account.epoch != epoch || ws.note_slot != slot {
                    return;
                }
                let v = &mut ws.knowledge.pdf;
                if v.generation != stamp {
                    return;
                }
                v.loading = false;
                match processed {
                    Ok((bytes, texts, Ok((png, count)))) => {
                        v.page_count = count.max(1);
                        v.page = v.page.clamp(1, v.page_count);
                        v.page_texts = texts;
                        v.load_passage(w, cx);
                        v.bytes = Some(bytes);
                        v.frames.insert(
                            (1, 1280),
                            Arc::new(Image::from_bytes(ImageFormat::Png, png)),
                        );
                        ws.request_knowledge_pdf_frame(w, cx);
                    }
                    Ok((bytes, texts, Err(e))) => {
                        v.page_count = super::editor::pdf::estimate_page_count(&bytes);
                        v.page_texts = texts;
                        v.load_passage(w, cx);
                        v.bytes = Some(bytes);
                        v.error = Some(e.into());
                    }
                    Err(e) => {
                        v.error = Some(e.into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(in crate::shell) fn jump_pdf_first_match(&mut self, cx: &App) {
        if !self.knowledge.pdf.search_open {
            return;
        }
        let query = self.knowledge.pdf.search_input.read(cx).value().to_string();
        let matches = self.knowledge.pdf.matching_pages(&query);
        if let Some(&first) = matches.first()
            && !matches.contains(&self.knowledge.pdf.page)
        {
            self.knowledge.pdf.page = first;
        }
    }

    pub(in crate::shell) fn request_knowledge_pdf_frame(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let v = &mut self.knowledge.pdf;
        v.sync_annotation(w, cx);
        let Some(bytes) = v.bytes.clone() else {
            return;
        };
        let position = (v.page, v.zoom_pct, v.fit);
        if v.position
            .replace(position)
            .is_some_and(|last| last != position)
            && !v.local
        {
            v.moved = true;
            let stamp = v.generation;
            let data = json!({"source_kind":"pdf","source_id":v.source_path,"percent":100.*v.page as f64/v.page_count.max(1) as f64,
                "position":{"page_index":v.page-1,"total_pages":v.page_count,"zoom":v.zoom_pct as f64/100.,"fit":v.fit}});
            self.note_request(
                Method::PUT,
                "/api/v1/reader/progress".into(),
                Some(data),
                w,
                cx,
                move |ws, res, _, cx| {
                    if res.is_err() && ws.knowledge.pdf.generation == stamp {
                        ws.knowledge.pdf.error = Some("Reading position couldn’t be saved.".into());
                        cx.notify();
                    }
                },
            );
        }
        let v = &mut self.knowledge.pdf;
        let key = (v.page, v.scale_px());
        if v.frames.contains_key(&key) || v.rendering.contains_key(&key) {
            return;
        }
        v.rendering.insert(key, true);
        let stamp = v.generation;
        let slot = self.note_slot;
        let epoch = self.account.epoch;
        cx.spawn_in(w, async move |this, cx| {
            let rendered = cx
                .background_executor()
                .spawn(async move { super::editor::pdf::render_scaled(&bytes, key.0, key.1) })
                .await;
            let _ = this.update_in(cx, |ws, _, cx| {
                if ws.account.epoch != epoch || ws.note_slot != slot {
                    return;
                }
                let v = &mut ws.knowledge.pdf;
                if v.generation != stamp {
                    return;
                }
                v.rendering.remove(&key);
                match rendered {
                    Ok((png, count)) => {
                        v.page_count = count.max(v.page_count);
                        v.frames
                            .insert(key, Arc::new(Image::from_bytes(ImageFormat::Png, png)));
                    }
                    Err(e) => {
                        v.error = Some(e.into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn load_knowledge_pdf_annotations(
        &mut self,
        source_path: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.annotation_page(source_path, None, w, cx)
    }
    fn annotation_page(
        &mut self,
        source_path: String,
        before: Option<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let v = &mut self.knowledge.pdf;
        v.notes_epoch += 1;
        let token = v.notes_epoch;
        v.notes_loading = true;
        v.notes_failed = false;
        if before.is_none() {
            v.annotations.clear();
            v.next_notes = None;
        }
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        if let Some(key) = before {
            query.append_pair("before", &key);
        }
        let encoded = query
            .append_pair("source_kind", "pdf")
            .append_pair("source_id", &source_path)
            .append_pair("limit", "200")
            .finish();
        let stamp = self.knowledge.pdf.generation;
        self.note_request(
            Method::GET,
            format!("/api/v1/reader/annotations?{encoded}"),
            None,
            w,
            cx,
            move |ws, res, _, cx| {
                let v = &mut ws.knowledge.pdf;
                if v.generation != stamp || v.notes_epoch != token {
                    return;
                }
                v.notes_loading = false;
                if let Ok(val) = res
                    && let Some(items) = val["annotations"]
                        .as_array()
                        .or_else(|| val["items"].as_array())
                {
                    v.annotations.extend_from_slice(items);
                    v.next_notes = val["next"].as_str().map(str::to_owned);
                } else {
                    v.notes_failed = true;
                }
                cx.notify();
            },
        );
    }

    /// With `flashcard`, the saved highlight opens the New flashcard sheet: the
    /// note is the question and the passage the answer, as the study reader did.
    fn save_knowledge_pdf_annotation(
        &mut self,
        flashcard: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let v = &self.knowledge.pdf;
        if v.saving {
            return;
        }
        let draft = v.draft(cx);
        let quote = draft.quote.as_str();
        let note = draft.note.trim();
        let mut locator = json!({"page_index":v.page-1});
        if !quote.is_empty() {
            let text = v
                .page_texts
                .get(v.page - 1)
                .map(String::as_str)
                .unwrap_or("");
            let Some(range) = draft.quote_range(text) else {
                self.knowledge.pdf.error=Some("Select the exact passage from the page text, or clear the quote to save a page note.".into());
                cx.notify();
                return;
            };
            locator["start_byte"] = json!(range.start);
            locator["end_byte"] = json!(range.end);
        }
        if quote.is_empty() && note.is_empty() {
            return;
        }
        let source = self.knowledge.pdf.source_path.clone();
        let title = self.knowledge.pdf.title.clone();
        let page = self.knowledge.pdf.page;
        let color = self.knowledge.pdf.color;
        let stamp = self.knowledge.pdf.generation;
        let payload = json!({
            "source_kind": "pdf",
            "source_id": source,
            "source_url": source,
            "source_title": title,
            "locator":locator,
            "color": color,
            "quote": if quote.is_empty() { format!("Page {page}") } else { quote.to_owned() },
            "note": note,
        });
        self.knowledge.pdf.saving = true;
        cx.notify();
        let sent = payload.clone();
        self.note_request(
            Method::POST,
            "/api/v1/reader/annotations".into(),
            Some(payload),
            w,
            cx,
            move |ws, res, w, cx| {
                if ws.knowledge.pdf.generation != stamp {
                    return;
                }
                ws.knowledge.pdf.saving = false;
                match res {
                    Ok(mark) => {
                        if flashcard {
                            ws.study_card(flashcard_source(sent, &mark), w, cx);
                        }
                        let v = &mut ws.knowledge.pdf;
                        if v.page != page || v.draft(cx) != draft {
                            let key = (source.clone(), page);
                            if v.drafts.get(&key) == Some(&draft) {
                                v.drafts.remove(&key);
                            }
                            ws.load_knowledge_pdf_annotations(source, w, cx);
                            return;
                        }
                        v.range = None;
                        ws.knowledge
                            .pdf
                            .quote_input
                            .update(cx, |s, cx| s.set_value("", w, cx));
                        ws.knowledge
                            .pdf
                            .note_input
                            .update(cx, |s, cx| s.set_value("", w, cx));
                        ws.knowledge.pdf.annotate_open = false;
                        let src = ws.knowledge.pdf.source_path.clone();
                        ws.load_knowledge_pdf_annotations(src, w, cx);
                    }
                    Err(e) => ws.knowledge.pdf.error = Some(e.into()),
                }
                cx.notify();
            },
        );
    }

    fn save_knowledge_pdf_copy(&self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(bytes) = self.knowledge.pdf.bytes.clone() else {
            return;
        };
        let mut name = assets::download::suggested_name(&self.knowledge.pdf.title);
        if !name.to_ascii_lowercase().ends_with(".pdf") {
            name.push_str(".pdf");
        }
        let pick = cx.prompt_for_new_path(
            &std::env::home_dir().unwrap_or_else(std::env::temp_dir),
            Some(&name),
        );
        cx.spawn_in(w, async move |this, cx| {
            if let Ok(Ok(Some(path))) = pick.await
                && let Err(e) = cx
                    .background_executor()
                    .spawn(async move { assets::download::write_copy(&path, &bytes) })
                    .await
            {
                let _ = this.update_in(cx, |ws, _, cx| {
                    ws.knowledge.pdf.error = Some(e.into());
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(in crate::shell) fn render_knowledge_pdf(
        &self,
        standalone: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let v = &self.knowledge.pdf;
        // Highlights and notes are Reader's, flashcards Learn's.
        let highlights = self.feature_on(crate::shell::features::READER);
        let cards = self.feature_on(crate::shell::features::LEARNING);
        let query = if v.search_open {
            v.search_input.read(cx).value().to_string()
        } else {
            String::new()
        };
        let matches = v.matching_pages(&query);
        let key = (v.page, v.scale_px());
        let current_frame = v
            .frames
            .get(&key)
            .or_else(|| v.frames.get(&(v.page, 1280)))
            .cloned();

        let zoom_label = if v.fit {
            "Fit".to_owned()
        } else {
            format!("{}%", v.zoom_pct)
        };

        let header = div()
            .flex()
            .items_center()
            .gap_2()
            .px_4()
            .h(px(44.))
            .flex_shrink_0()
            .bg(rgb(SURFACE))
            .border_b_1()
            .border_color(rgb(hig::LINE))
            .child(
                Button::new("pdf-thumbs-toggle")
                    .ghost()
                    .small()
                    .icon(Icon::new(Glyph::PanelLeft).size(px(14.)))
                    .tooltip("Toggle pages & highlights")
                    .accessibility_label("Toggle pages & highlights")
                    .on_click(cx.listener(|ws, _, _, cx| {
                        ws.knowledge.pdf.thumbnails_open ^= true;
                        cx.notify();
                    })),
            )
            .child(
                Icon::new(Glyph::FileText)
                    .size(px(14.))
                    .text_color(rgb(MUTED)),
            )
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .truncate()
                    .max_w(px(260.))
                    .child(v.title.clone()),
            )
            .child(div().flex_1())
            .child(
                hig::chevron("pdf-prev", false, "Previous page")
                    .disabled(v.page <= 1)
                    .on_click(cx.listener(|ws, _, w, cx| {
                        if ws.knowledge.pdf.page > 1 {
                            ws.knowledge.pdf.page -= 1;
                            ws.request_knowledge_pdf_frame(w, cx);
                            cx.notify();
                        }
                    })),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(format!("Page {} of {}", v.page, v.page_count)),
            )
            .child(
                hig::chevron("pdf-next", true, "Next page")
                    .disabled(v.page >= v.page_count)
                    .on_click(cx.listener(|ws, _, w, cx| {
                        if ws.knowledge.pdf.page < ws.knowledge.pdf.page_count {
                            ws.knowledge.pdf.page += 1;
                            ws.request_knowledge_pdf_frame(w, cx);
                            cx.notify();
                        }
                    })),
            )
            .child(div().w(px(1.)).h(px(16.)).bg(rgb(BORDER)))
            .child(
                Button::new("pdf-zoom-out")
                    .ghost()
                    .small()
                    .label("−")
                    .on_click(cx.listener(|ws, _, w, cx| {
                        ws.knowledge.pdf.fit = false;
                        ws.knowledge.pdf.zoom_pct =
                            ws.knowledge.pdf.zoom_pct.saturating_sub(25).max(50);
                        ws.request_knowledge_pdf_frame(w, cx);
                        cx.notify();
                    })),
            )
            .child(
                Button::new("pdf-zoom-fit")
                    .ghost()
                    .small()
                    .label(zoom_label)
                    .on_click(cx.listener(|ws, _, w, cx| {
                        ws.knowledge.pdf.fit ^= true;
                        if !ws.knowledge.pdf.fit {
                            ws.knowledge.pdf.zoom_pct = 100;
                        }
                        ws.request_knowledge_pdf_frame(w, cx);
                        cx.notify();
                    })),
            )
            .child(
                Button::new("pdf-zoom-in")
                    .ghost()
                    .small()
                    .label("+")
                    .on_click(cx.listener(|ws, _, w, cx| {
                        ws.knowledge.pdf.fit = false;
                        ws.knowledge.pdf.zoom_pct = (ws.knowledge.pdf.zoom_pct + 25).min(250);
                        ws.request_knowledge_pdf_frame(w, cx);
                        cx.notify();
                    })),
            )
            .child(div().w(px(1.)).h(px(16.)).bg(rgb(BORDER)))
            .child(
                Button::new("pdf-search-toggle")
                    .ghost()
                    .small()
                    .icon(Icon::new(Glyph::Search).size(px(14.)))
                    .tooltip("Find in PDF")
                    .accessibility_label("Find in PDF")
                    .on_click(cx.listener(|ws, _, w, cx| {
                        ws.knowledge.pdf.search_open ^= true;
                        if ws.knowledge.pdf.search_open {
                            ws.knowledge
                                .pdf
                                .search_input
                                .update(cx, |s, cx| s.focus(w, cx));
                        }
                        cx.notify();
                    })),
            )
            .when(!v.local && highlights, |bar| {
                let toggle = Button::new("pdf-annotate-toggle")
                    .ghost()
                    .small()
                    .label("Highlight or note")
                    .on_click(cx.listener(|ws, _, w, cx| {
                        ws.knowledge.pdf.annotate_open ^= true;
                        if ws.knowledge.pdf.annotate_open {
                            ws.knowledge
                                .pdf
                                .note_input
                                .update(cx, |s, cx| s.focus(w, cx));
                        }
                        cx.notify();
                    }));
                #[cfg(all(test, feature = "snapshots"))]
                let toggle = toggle.debug_selector(|| "pdf-annotate-toggle".into());
                bar.child(toggle)
            })
            .child(
                Button::new("pdf-save-copy")
                    .ghost()
                    .small()
                    .label("Save copy…")
                    .disabled(v.bytes.is_none())
                    .on_click(cx.listener(|ws, _, w, cx| ws.save_knowledge_pdf_copy(w, cx))),
            )
            .child(
                Button::new("pdf-print")
                    .ghost()
                    .small()
                    .label("Print…")
                    .disabled(v.bytes.is_none())
                    .on_click(cx.listener(|ws, _, w, cx| {
                        if let Some(bytes) = ws.knowledge.pdf.bytes.clone() {
                            let title = ws.knowledge.pdf.title.clone();
                            ws.print_pdf_bytes(bytes, title, w, cx)
                        }
                    })),
            )
            .when(!standalone, |bar| {
                let src = v.source_path.clone();
                let title = v.title.clone();
                let page = v.page;
                bar.child(
                    Button::new("pdf-open-standalone")
                        .ghost()
                        .small()
                        .label("Open in PDF Viewer")
                        .on_click(cx.listener(move |ws, _, w, cx| {
                            let qs = url::form_urlencoded::Serializer::new(String::new())
                                .append_pair("src", &src)
                                .append_pair("title", &title)
                                .append_pair("page", &page.to_string())
                                .finish();
                            ws.hub_open(&format!("/pdf?{qs}"), w, cx);
                        })),
                )
            });

        let mut left_rail = div()
            .id("pdf-left-rail")
            .w(px(210.))
            .flex_shrink_0()
            .h_full()
            .overflow_y_scroll()
            .bg(rgb(SIDE))
            .border_r_1()
            .border_color(rgb(hig::LINE))
            .p_2()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(MUTED))
                    .px_2()
                    .py_1()
                    .child(format!("PAGES ({})", v.page_count)),
            );

        for p_idx in 1..=v.page_count {
            let active = p_idx == v.page;
            let matched = matches.contains(&p_idx);
            let snippet = v
                .page_texts
                .get(p_idx - 1)
                .map(|s| s.chars().take(42).collect::<String>())
                .unwrap_or_default();
            left_rail = left_rail.child(
                div()
                    .id(("pdf-thumb", p_idx))
                    .px_2()
                    .py(px(6.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(active, |d| d.bg(rgb(hig::SELECTED)))
                    .when(!active, |d| d.hover(|h| h.bg(rgb(hig::HOVER))))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_xs()
                            .font_weight(if active {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .child(format!("Page {p_idx}"))
                            .when(matched, |r| {
                                r.child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(rgb(hig::ORANGE))
                                        .child("match"),
                                )
                            }),
                    )
                    .when(!snippet.is_empty(), |d| {
                        d.child(
                            div()
                                .text_size(px(12.))
                                .text_color(rgb(MUTED))
                                .truncate()
                                .child(snippet),
                        )
                    })
                    .on_click(cx.listener(move |ws, _, w, cx| {
                        ws.knowledge.pdf.page = p_idx;
                        ws.request_knowledge_pdf_frame(w, cx);
                        cx.notify();
                    })),
            );
        }

        if highlights && (v.notes_loading || v.notes_failed || v.next_notes.is_some()) {
            left_rail = left_rail.child(
                Button::new("pdf-more-notes")
                    .small()
                    .disabled(v.notes_loading)
                    .label(if v.notes_loading {
                        "Loading highlights…"
                    } else if v.notes_failed {
                        "Retry highlights"
                    } else {
                        "Older highlights"
                    })
                    .on_click(cx.listener(|ws, _, w, cx| {
                        let v = &ws.knowledge.pdf;
                        if !v.notes_loading {
                            ws.annotation_page(v.source_path.clone(), v.next_notes.clone(), w, cx);
                        }
                    })),
            );
        }
        if highlights && !v.annotations.is_empty() {
            left_rail = left_rail.child(
                div()
                    .mt_2()
                    .text_size(px(12.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(MUTED))
                    .px_2()
                    .py_1()
                    .child(format!("HIGHLIGHTS ({})", v.annotations.len())),
            );
            for (i, ann) in v.annotations.iter().enumerate() {
                let ann_page = ann["locator"]["page_index"]
                    .as_u64()
                    .map(|p| p.saturating_add(1))
                    .or_else(|| ann["page"].as_u64())
                    .unwrap_or(1)
                    .max(1) as usize;
                let range = ann["locator"]["start_byte"]
                    .as_u64()
                    .zip(ann["locator"]["end_byte"].as_u64());
                let quote = ann["quote"].as_str().unwrap_or("").to_owned();
                let note = ann["note"].as_str().unwrap_or("").to_owned();
                let color_name = ann["color"].as_str().unwrap_or("yellow");
                let badge_color = COLORS
                    .iter()
                    .find(|(k, _, _)| *k == color_name)
                    .map(|(_, _, c)| *c)
                    .unwrap_or(hig::ORANGE);
                left_rail = left_rail.child(
                    div()
                        .id(("pdf-ann", i))
                        .p_2()
                        .rounded(px(6.))
                        .bg(rgb(SURFACE))
                        .border_1()
                        .border_color(rgb(hig::LINE))
                        .cursor_pointer()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .text_size(px(12.))
                                .text_color(rgb(badge_color))
                                .child(div().size(px(6.)).rounded_full().bg(rgb(badge_color)))
                                .child(format!("Page {ann_page}")),
                        )
                        .when(!quote.is_empty(), |d| {
                            d.child(div().text_xs().truncate().child(quote))
                        })
                        .when(!note.is_empty(), |d| {
                            d.child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(MUTED))
                                    .truncate()
                                    .child(note),
                            )
                        })
                        .on_click(cx.listener(move |ws, _, w, cx| {
                            ws.knowledge.pdf.page =
                                ann_page.min(ws.knowledge.pdf.page_count.max(1));
                            ws.request_knowledge_pdf_frame(w, cx);
                            let v = &mut ws.knowledge.pdf;
                            if let Some((start, end)) = range
                                && start < end
                                && v.passage
                                    .read(cx)
                                    .value()
                                    .get(start as usize..end as usize)
                                    .is_some()
                            {
                                v.annotate_open = true;
                                v.passage.update(cx, |s, cx| {
                                    s.focus(w, cx);
                                    s.set_selected_range(start as usize..end as usize, cx);
                                });
                            }
                            cx.notify();
                        })),
                );
            }
        }

        let stage_width = if v.fit {
            760.
        } else {
            (760. * (v.zoom_pct as f32) / 100.).clamp(380., 1900.)
        };

        let stage = div()
            .id("pdf-canvas-scroll")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_scroll()
            .bg(rgb(hig::SUNKEN))
            .p_4()
            .flex()
            .flex_col()
            .items_center()
            .child(if v.loading {
                div()
                    .p_6()
                    .text_color(rgb(MUTED))
                    .child("Loading PDF document…")
            } else if let Some(image) = current_frame {
                div()
                    .w(px(stage_width))
                    .rounded(px(6.))
                    .overflow_hidden()
                    .border_1()
                    .border_color(rgb(hig::LINE))
                    .bg(gpui::white())
                    .child(img(image).w_full())
            } else if v.rendering.contains_key(&key) {
                div()
                    .p_6()
                    .text_color(rgb(MUTED))
                    .child(format!("Rendering page {}…", v.page))
            } else {
                div()
                    .p_6()
                    .text_color(rgb(MUTED))
                    .child("Select a page to render.")
            });

        div()
            .debug_selector(|| "native-pdf-viewer".into())
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(rgb(BG))
            .text_color(rgb(TEXT))
            .child(header)
            .when_some(v.error.clone(), |d, err| {
                d.child(
                    div()
                        .px_4()
                        .py_2()
                        .bg(rgb(hig::NEGATIVE))
                        .text_xs()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(err)
                        .child(
                            Button::new("pdf-err-dismiss")
                                .ghost()
                                .small()
                                .label("Dismiss")
                                .on_click(cx.listener(|ws, _, _, cx| {
                                    ws.knowledge.pdf.error = None;
                                    cx.notify();
                                })),
                        ),
                )
            })
            .when(v.search_open, |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_4()
                        .py_2()
                        .bg(rgb(SURFACE))
                        .border_b_1()
                        .border_color(rgb(hig::LINE))
                        .child(div().w(px(280.)).child(Input::new(&v.search_input).small()))
                        .child(div().text_xs().text_color(rgb(MUTED)).child(
                            if query.trim().is_empty() {
                                "Type to find pages".to_owned()
                            } else if matches.is_empty() {
                                "No matching pages".to_owned()
                            } else {
                                format!("{} matching page(s)", matches.len())
                            },
                        ))
                        .children(matches.iter().take(8).copied().map(|m_page| {
                            Button::new(("pdf-match-jump", m_page))
                                .ghost()
                                .small()
                                .label(format!("p.{m_page}"))
                                .on_click(cx.listener(move |ws, _, w, cx| {
                                    ws.knowledge.pdf.page = m_page;
                                    ws.request_knowledge_pdf_frame(w, cx);
                                    cx.notify();
                                }))
                        })),
                )
            })
            .when(v.annotate_open && highlights, |d| {
                let active_color = v.color;
                d.when(!v.passage.read(cx).value().is_empty(), |d| {
                    d.child(
                        div()
                            .px_3()
                            .child(Textarea::new(&v.passage).readonly(true).h(px(90.))),
                    )
                    .child(
                        Button::new("pdf-select-quote")
                            .small()
                            .label("Use selected text")
                            .on_click(cx.listener(|ws, _, w, cx| {
                                let v = &mut ws.knowledge.pdf;
                                let passage = v.passage.read(cx);
                                let range = passage.selected_range();
                                if let Some(text) = passage
                                    .value()
                                    .get(range.clone())
                                    .filter(|t| !t.trim().is_empty())
                                    .map(str::to_owned)
                                {
                                    v.range = Some(range);
                                    v.quote_input.update(cx, |s, cx| s.set_value(text, w, cx));
                                    cx.notify();
                                }
                            })),
                    )
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap_2()
                        .px_4()
                        .py_2()
                        .bg(rgb(SURFACE))
                        .border_b_1()
                        .border_color(rgb(hig::LINE))
                        .children(
                            COLORS
                                .iter()
                                .enumerate()
                                .map(|(c_idx, &(id, label, swatch))| {
                                    let selected = active_color == id;
                                    Button::new(("pdf-color", c_idx))
                                        .small()
                                        .when(!selected, |b| b.ghost())
                                        .label(label)
                                        .text_color(rgb(swatch))
                                        .on_click(cx.listener(move |ws, _, _, cx| {
                                            ws.knowledge.pdf.color = id;
                                            cx.notify();
                                        }))
                                }),
                        )
                        .child(
                            div()
                                .min_w(px(180.))
                                .flex_1()
                                .child(Input::new(&v.quote_input).small()),
                        )
                        .child(
                            div()
                                .min_w(px(160.))
                                .flex_1()
                                .child(Input::new(&v.note_input).small()),
                        )
                        .when(cards, |d| {
                            d.child(
                                Button::new("pdf-ann-card")
                                    .disabled(
                                        v.saving
                                            || (v.quote_input.read(cx).value().is_empty()
                                                && v.note_input.read(cx).value().trim().is_empty()),
                                    )
                                    .small()
                                    .label("Flashcard…")
                                    .on_click(cx.listener(|ws, _, w, cx| {
                                        ws.save_knowledge_pdf_annotation(true, w, cx)
                                    })),
                            )
                        })
                        .child(
                            Button::new("pdf-ann-save")
                                .disabled(v.saving)
                                .small()
                                .primary()
                                .label(if v.quote_input.read(cx).value().is_empty() {
                                    "Save page note"
                                } else {
                                    "Save highlight"
                                })
                                .on_click(cx.listener(|ws, _, w, cx| {
                                    ws.save_knowledge_pdf_annotation(false, w, cx)
                                })),
                        ),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .flex()
                    .overflow_hidden()
                    .when(v.thumbnails_open, |row| row.child(left_rail))
                    .child(stage),
            )
    }
}

/// The card links back to the saved highlight, falling back to what was sent
/// for any field the server's reply leaves out.
fn flashcard_source(mut sent: Value, mark: &Value) -> Value {
    if let Some(saved) = mark.as_object() {
        for (key, value) in saved {
            sent[key] = value.clone();
        }
    }
    sent
}

#[cfg(test)]
#[test]
fn flashcards_keep_the_saved_highlight_and_what_was_sent() {
    let sent = json!({"source_kind":"pdf","source_id":"/api/v1/library/a/content",
        "source_title":"Paper","quote":"Cells divide","note":"What happens?","locator":{"page_index":2}});
    let card = flashcard_source(sent, &json!({"id":"mark-1","quote":"Cells divide"}));
    assert_eq!(card["id"], "mark-1");
    assert_eq!(card["note"], "What happens?");
    assert_eq!(card["locator"]["page_index"], 2);
    assert_eq!(card["source_title"], "Paper");
}

#[cfg(test)]
#[test]
fn quote_anchors_use_the_selected_occurrence_and_utf8_byte_offsets() {
    let text = "café café";
    let mut draft = AnnotationDraft {
        quote: "café".into(),
        ..Default::default()
    };
    assert_eq!(draft.quote_range(text), None);
    draft.range = Some(6..11);
    assert_eq!(draft.quote_range(text), Some(6..11));
    assert_eq!(draft.quote_range("café"), Some(0..5));
    draft.quote = "aa".into();
    assert_eq!(draft.quote_range("aaa"), None);
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn save_once_with_supported_color(cx: &mut gpui::TestAppContext) {
    use gpui::{AppContext, VisualTestContext};
    cx.update(gpui_component::init);
    let writes = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let out = writes.clone();
    let h = cx.open_window(size(px(1000.), px(740.)), |w, cx| {
        let client = crate::live::documents_fixture(
            cx,
            move |m, p, b| {
                if m == Method::POST && p.ends_with("reader/annotations") {
                    out.borrow_mut().push(b);
                }
                json!({"annotations":[]})
            },
            |_| vec![],
        );
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |s, cx| {
            s.client = Some(client);
            let v = &mut s.knowledge.pdf;
            v.source_path = "sample.pdf".into();
            v.note_input
                .update(cx, |s, cx| s.set_value("First note", w, cx));
            v.color = COLORS
                .iter()
                .find(|(_, label, _)| *label == "Mint")
                .unwrap()
                .0;
            s.save_knowledge_pdf_annotation(false, w, cx);
            s.knowledge.pdf.color = "yellow";
            s.save_knowledge_pdf_annotation(false, w, cx);
            s.save_knowledge_pdf_annotation(false, w, cx);
        });
        gpui_component::Root::new(ws, w, cx)
    });
    let ui = VisualTestContext::from_window(h.into(), cx);
    ui.run_until_parked();
    let got = writes.borrow();

    assert_eq!(got.len(), 1);
    assert_eq!(got[0]["color"], "green");
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn flashcard_saves_the_highlight_then_links_the_card_to_it(cx: &mut gpui::TestAppContext) {
    use gpui::{AppContext, VisualTestContext};
    cx.update(gpui_component::init);
    let writes = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let out = writes.clone();
    let mut view = None;
    let h = cx.open_window(size(px(1000.), px(740.)), |w, cx| {
        let client = crate::live::documents_fixture(
            cx,
            move |m, p, b| {
                if m == Method::POST {
                    out.borrow_mut().push((p.to_owned(), b));
                }
                if m == Method::POST && p.ends_with("reader/annotations") {
                    return json!({"id":"mark-1","quote":"Page 1","source_kind":"pdf"});
                }
                json!({"annotations":[]})
            },
            |_| vec![],
        );
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |s, cx| {
            s.client = Some(client);
            let v = &mut s.knowledge.pdf;
            v.source_path = "/api/v1/library/item/content".into();
            v.title = "Paper.pdf".into();
            v.note_input
                .update(cx, |s, cx| s.set_value("Why do cells divide?", w, cx));
            s.save_knowledge_pdf_annotation(true, w, cx);
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let mut ui = VisualTestContext::from_window(h.into(), cx);
    ui.run_until_parked();
    let ws = view.unwrap();
    assert!(
        ui.read(|cx| ws.read(cx).sheet_open()),
        "the card sheet opens"
    );
    ui.update(|w, cx| ws.update(cx, |s, cx| s.submit_sheet(0, w, cx)));
    ui.run_until_parked();
    let got = writes.borrow();
    let card = &got
        .iter()
        .find(|(p, _)| p.ends_with("retention/cards"))
        .expect("the card is created")
        .1;
    assert_eq!(card["front"], "Why do cells divide?");
    assert_eq!(card["annotation_id"], "mark-1");
    assert_eq!(card["hint"], "Page 1");
    assert!(got[0].0.ends_with("reader/annotations"), "highlight first");
}
