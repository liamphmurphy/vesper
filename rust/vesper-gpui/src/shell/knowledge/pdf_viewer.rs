//! Native in-tab GPUI PDF viewer with multi-page navigation, zoom, thumbnail rail,
//! text search, reader highlight annotations, and save-copy support.
use super::*;
use crate::live::media::document_resource;
use crate::shell::style as hig;
use gpui_component::{Icon, input::InputEvent};
use gpui_kit_assets::IconName as Glyph;
use std::{collections::HashMap, sync::Arc};

const COLORS: [(&str, &str, u32); 4] = [
    ("yellow", "Yellow", hig::ORANGE),
    ("mint", "Mint", hig::GREEN),
    ("blue", "Blue", hig::BLUE),
    ("pink", "Violet", hig::VIOLET),
];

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
    pub search_input: Entity<InputState>,
    pub quote_input: Entity<InputState>,
    pub note_input: Entity<InputState>,
    pub generation: u64,
}

impl InlinePdfViewer {
    pub(in crate::shell) fn new(w: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let search_input = cx.new(|cx| InputState::new(w, cx).placeholder("Find in PDF…"));
        let quote_input =
            cx.new(|cx| InputState::new(w, cx).placeholder("Highlighted quote or passage…"));
        let note_input = cx.new(|cx| InputState::new(w, cx).placeholder("Margin note (optional)…"));
        for input in [&search_input, &quote_input, &note_input] {
            cx.subscribe_in(input, w, |ws, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    ws.jump_pdf_first_match(cx);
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
            search_input,
            quote_input,
            note_input,
            generation: 0,
        }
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
                viewer.page = p.min(viewer.page_count.max(1));
                self.request_knowledge_pdf_frame(w, cx);
            }
            return;
        }
        viewer.generation += 1;
        let stamp = viewer.generation;
        viewer.source_path = source_path.clone();
        viewer.title = if title.trim().is_empty() {
            "Document.pdf".into()
        } else {
            title
        };
        viewer.bytes = None;
        viewer.error = None;
        viewer.frames.clear();
        viewer.rendering.clear();
        viewer.page_texts.clear();
        viewer.annotations.clear();
        viewer.page = initial_page.unwrap_or(1).max(1);
        viewer.page_count = 1;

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
        let epoch = self.account.epoch;
        let slot = self.note_slot;
        self.load_knowledge_pdf_annotations(source_path, w, cx);
        cx.spawn_in(w, async move |this, cx| {
            let fetched = rx.recv().await.map_err(|_| "PDF download interrupted");
            let processed = match fetched {
                Ok(Ok(bytes)) if bytes.starts_with(b"%PDF-") => {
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
                Ok(Err(e)) => Err(e),
                Err(e) => Err(e),
                _ => Err("Invalid PDF document bytes"),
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
        cx.notify();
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
        let Some(bytes) = v.bytes.clone() else {
            return;
        };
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
        &self,
        source_path: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let encoded = url::form_urlencoded::Serializer::new(String::new())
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
                if ws.knowledge.pdf.generation != stamp {
                    return;
                }
                if let Ok(val) = res
                    && let Some(items) = val["annotations"]
                        .as_array()
                        .or_else(|| val["items"].as_array())
                {
                    ws.knowledge.pdf.annotations = items.clone();
                    cx.notify();
                }
            },
        );
    }

    fn save_knowledge_pdf_annotation(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let quote = self
            .knowledge
            .pdf
            .quote_input
            .read(cx)
            .value()
            .trim()
            .to_owned();
        let note = self
            .knowledge
            .pdf
            .note_input
            .read(cx)
            .value()
            .trim()
            .to_owned();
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
            "kind": "highlight",
            "color": color,
            "page": page,
            "quote": if quote.is_empty() { format!("Page {page}") } else { quote },
            "note": note,
        });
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
                match res {
                    Ok(_) => {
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
                Button::new("pdf-prev")
                    .ghost()
                    .small()
                    .label("‹")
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
                Button::new("pdf-next")
                    .ghost()
                    .small()
                    .label("›")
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
            .child(
                Button::new("pdf-annotate-toggle")
                    .ghost()
                    .small()
                    .label("Highlight")
                    .on_click(cx.listener(|ws, _, w, cx| {
                        ws.knowledge.pdf.annotate_open ^= true;
                        if ws.knowledge.pdf.annotate_open {
                            let sample = ws
                                .knowledge
                                .pdf
                                .page_texts
                                .get(ws.knowledge.pdf.page.saturating_sub(1))
                                .map(|t| t.chars().take(120).collect::<String>())
                                .unwrap_or_default();
                            ws.knowledge.pdf.quote_input.update(cx, |s, cx| {
                                if s.value().is_empty() && !sample.is_empty() {
                                    s.set_value(sample, w, cx);
                                }
                                s.focus(w, cx);
                            });
                        }
                        cx.notify();
                    })),
            )
            .child(
                Button::new("pdf-save-copy")
                    .ghost()
                    .small()
                    .label("Save copy…")
                    .disabled(v.bytes.is_none())
                    .on_click(cx.listener(|ws, _, w, cx| ws.save_knowledge_pdf_copy(w, cx))),
            )
            .when(!standalone, |bar| {
                let src = v.source_path.clone();
                let title = v.title.clone();
                let page = v.page;
                bar.child(
                    Button::new("pdf-open-standalone")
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
                    .text_size(px(11.))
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
                                        .text_size(px(10.))
                                        .text_color(rgb(hig::ORANGE))
                                        .child("match"),
                                )
                            }),
                    )
                    .when(!snippet.is_empty(), |d| {
                        d.child(
                            div()
                                .text_size(px(11.))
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

        if !v.annotations.is_empty() {
            left_rail = left_rail.child(
                div()
                    .mt_2()
                    .text_size(px(11.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(MUTED))
                    .px_2()
                    .py_1()
                    .child(format!("HIGHLIGHTS ({})", v.annotations.len())),
            );
            for (i, ann) in v.annotations.iter().enumerate() {
                let ann_page = ann["page"].as_u64().unwrap_or(1).max(1) as usize;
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
                                .text_size(px(10.))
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
                                    .text_size(px(11.))
                                    .text_color(rgb(MUTED))
                                    .truncate()
                                    .child(note),
                            )
                        })
                        .on_click(cx.listener(move |ws, _, w, cx| {
                            ws.knowledge.pdf.page =
                                ann_page.min(ws.knowledge.pdf.page_count.max(1));
                            ws.request_knowledge_pdf_frame(w, cx);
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
            .when(v.annotate_open, |d| {
                let active_color = v.color;
                d.child(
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
                        .child(
                            Button::new("pdf-ann-save")
                                .small()
                                .primary()
                                .label("Save highlight")
                                .on_click(cx.listener(|ws, _, w, cx| {
                                    ws.save_knowledge_pdf_annotation(w, cx)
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
