use super::*;

impl Library {
    pub(in crate::shell::hub) fn close_detail(&mut self) {
        self.detail_generation += 1;
        self.detail = None;
        self.media = Default::default();
    }
    pub(super) fn detail_index(&self) -> Option<usize> {
        let id = field(self.detail.as_ref()?, "id");
        self.visible.iter().position(|&i| self.items[i]["id"] == id)
    }
}
impl media::Media {
    fn adjust_zoom(&mut self, larger: bool) {
        let Some((width, height)) = self.dimensions else {
            return;
        };
        let viewport = self.viewport.bounds().size;
        let current = if self.zoom == 0 {
            (f32::from(viewport.width) / width as f32)
                .min(f32::from(viewport.height) / height as f32)
                * 100.
        } else {
            self.zoom as f32
        };
        self.zoom = (current * if larger { 1.25 } else { 0.8 })
            .round()
            .clamp(1., 1600.) as u32;
    }
}
impl Workspace {
    pub(super) fn library_step(&mut self, index: usize, w: &mut Window, cx: &mut Cx) {
        let l = &mut self.hub.library;
        let Some(&ix) = l.visible.get(index) else {
            return;
        };
        let item = l.items[ix].clone();
        l.selected
            .click(field(&item, "id"), &l.ids(), KlSelectionModifier::None);
        let rows = l.rows(l.cols(self.pane_width));
        l.scroll.scroll_to_item(
            rows.partition_point(|(r, _)| r.end <= index),
            ScrollStrategy::Center,
        );
        w.focus(&self.focus, cx);
        self.open_library_item(item, w, cx)
    }
    pub(super) fn toggle_media_size(&mut self, w: &mut Window, cx: &mut Cx) {
        let m = &mut self.hub.library.media;
        m.expanded ^= true;
        if m.expanded {
            m.entered_fullscreen = !w.is_fullscreen();
        }
        if m.entered_fullscreen && w.is_fullscreen() != m.expanded {
            w.toggle_fullscreen()
        }
        w.focus(&self.focus, cx);
        cx.notify()
    }
    pub(in crate::shell) fn library_fullscreen(&self, cx: &mut Cx) -> Option<Div> {
        if self.route() != Some(Route::Library)
            || !self.hub.library.media.expanded
            || self.standalone_pdf_open
        {
            return None;
        }
        let it = self.hub.library.detail.as_ref()?;
        Some(
            stack()
                .size_full()
                .bg(rgb(hig::SUNKEN))
                .child(
                    row()
                        .px_4()
                        .py_2()
                        .child(
                            button("exit-preview", "Done")
                                .on_click(cx.listener(|s, _, w, cx| s.toggle_media_size(w, cx))),
                        )
                        .child(label(title(it)).truncate().flex_1().text_center())
                        .child(div().w(px(50.))),
                )
                .child(self.library_stage(it, cx)),
        )
    }
    pub(super) fn library_info(&self, it: &Value) -> Div {
        let m = &self.hub.library.media;
        let mut info = stack()
            .gap_3()
            .child(label("Details").text_size(px(16.)))
            .child(muted(string(it, "filename")).truncate());
        let dims = m
            .dimensions
            .filter(|_| m.pages == 0)
            .or_else(|| Some((it["width"].as_u64()? as u32, it["height"].as_u64()? as u32)));
        let duration = n(it, "duration_ms");
        let size = n(it, "size_bytes");
        for (name, value) in [
            ("Format", gallery::format(it)),
            (
                "Dimensions",
                dims.map(|(w, h)| format!("{w} × {h} px"))
                    .unwrap_or_default(),
            ),
            (
                "Duration",
                if duration > 0 {
                    logic::clock(duration)
                } else {
                    String::new()
                },
            ),
            (
                "Pages",
                if m.pages > 0 {
                    m.pages.to_string()
                } else {
                    String::new()
                },
            ),
            (
                "Size",
                if size > 0 {
                    logic::format_bytes(size)
                } else {
                    String::new()
                },
            ),
            (
                "Added",
                gallery::day(it)
                    .map(|d| d.strftime("%b %-d, %Y").to_string())
                    .unwrap_or_default(),
            ),
            ("Persona", string(it, "persona_name")),
            ("Source chat", string(it, "chat_title")),
        ] {
            if !value.is_empty() {
                info = info.child(
                    row().child(muted(name)).child(
                        div()
                            .flex_1()
                            .text_size(px(13.))
                            .text_right()
                            .truncate()
                            .child(value),
                    ),
                )
            }
        }
        info.child(div().h(px(1.)).bg(rgb(hig::LINE)))
    }

    pub(super) fn library_viewer(
        &self,
        it: &Value,
        content: Div,
        inspector: Div,
        cx: &mut Cx,
    ) -> Div {
        let l = &self.hub.library;
        let narrow = self.pane_width < 740.;
        let show = l.inspector.unwrap_or(!narrow);
        let index = l.detail_index();
        let mut header = row()
            .h(px(52.))
            .px_4()
            .flex_shrink_0()
            .border_b_1()
            .border_color(rgb(hig::LINE))
            .child(
                button("library-back", format!("‹ {}", l.heading()))
                    .text_color(rgb(BLUE))
                    .on_click(cx.listener(|s, _, w, cx| {
                        s.hub.library.close_detail();
                        s.hub.confirmation = None;
                        w.focus(&s.focus, cx);
                        cx.notify()
                    })),
            )
            .child(
                label(title(it))
                    .text_size(rems(16. / 16.))
                    .flex_1()
                    .min_w_0()
                    .truncate(),
            );
        if let Some(i) = index
            && l.visible.len() > 1
        {
            header = header
                .child(
                    Button::new("library-prev")
                        .small()
                        .ghost()
                        .icon(Glyph::ChevronLeft)
                        .tooltip("Previous item")
                        .accessibility_label("Previous item")
                        .disabled(i == 0)
                        .on_click(cx.listener(move |s, _, w, cx| {
                            s.library_step(i.saturating_sub(1), w, cx)
                        })),
                )
                .when(self.pane_width > 470., |d| {
                    d.child(muted(format!("{} of {}", i + 1, l.visible.len())))
                })
                .child(
                    Button::new("library-next")
                        .small()
                        .ghost()
                        .icon(Glyph::ChevronRight)
                        .tooltip("Next item")
                        .accessibility_label("Next item")
                        .disabled(i + 1 >= l.visible.len())
                        .on_click(cx.listener(move |s, _, w, cx| s.library_step(i + 1, w, cx))),
                );
        }
        header = header.child(
            Button::new("library-info")
                .small()
                .ghost()
                .icon(hig::icon(
                    Glyph::PanelRight,
                    if show { BLUE } else { MUTED },
                    16.,
                ))
                .tooltip(if show { "Hide details" } else { "Show details" })
                .accessibility_label(if show { "Hide details" } else { "Show details" })
                .on_click(cx.listener(move |s, _, _, cx| {
                    if narrow && !show {
                        s.pause_library();
                    }
                    s.hub.library.inspector = Some(!show);
                    cx.notify()
                })),
        );
        let mut viewer = stack().flex_1().px_4().pb_4().gap_3().child(content);
        if let Some(i) = index
            && l.visible.len() > 1
            && self.pane_height > 460.
        {
            let width = self.pane_width - if show { 292. } else { 0. };
            let count = (((width - 36.) / 86.).floor().max(1.) as usize).min(l.visible.len());
            let start = i.saturating_sub(count / 2).min(l.visible.len() - count);
            let mut strip = row().justify_center().flex_shrink_0();
            for j in start..start + count {
                let item = &l.items[l.visible[j]];
                strip = strip.child(
                    div()
                        .id(("library-strip", j))
                        .tab_index(0)
                        .cursor_pointer()
                        .role(Role::Button)
                        .aria_label(title(item))
                        .focus(|v| v.border_2().border_color(rgb(BLUE)))
                        .p(px(2.))
                        .rounded(px(8.))
                        .border_2()
                        .border_color(if i == j {
                            rgb(BLUE).into()
                        } else {
                            gpui::transparent_black()
                        })
                        .hover(|d| d.bg(rgb(hig::HOVER)))
                        .child(l.thumbnail_tile(item, true).w(px(70.)).h(px(44.)))
                        .on_click(cx.listener(move |s, _, w, cx| s.library_step(j, w, cx))),
                )
            }
            viewer = viewer.child(strip);
        }
        let mut layout = div().flex().flex_1().min_h_0().min_w_0();
        if !narrow || !show {
            layout = layout.child(viewer)
        }
        if show {
            layout = layout.child(
                stack()
                    .when(narrow, |d| d.flex_1())
                    .when(!narrow, |d| d.w(px(292.)).flex_none())
                    .bg(rgb(hig::CHROME))
                    .border_l_1()
                    .border_color(rgb(hig::LINE))
                    .child(
                        div()
                            .id("asset-details")
                            .flex_1()
                            .overflow_y_scroll()
                            .child(inspector.p_5()),
                    ),
            )
        }
        stack().flex_1().child(header).child(layout)
    }

    pub(super) fn library_stage(&self, it: &Value, cx: &mut Cx) -> Div {
        let l = &self.hub.library;
        let m = &l.media;
        let mut stage = stack()
            .flex_1()
            .bg(rgb(hig::SUNKEN))
            .rounded_lg()
            .overflow_hidden();
        if let Some(error) = m.error {
            let page = m.page;
            return stage
                .items_center()
                .justify_center()
                .gap_2()
                .child(hig::icon(Glyph::Images, MUTED, 32.))
                .child(label("Couldn’t load this preview"))
                .child(muted(error))
                .child(
                    button("library-retry", "Retry")
                        .primary()
                        .on_click(cx.listener(move |s, _, w, cx| s.load_media(page, false, w, cx))),
                );
        }
        #[cfg(target_os = "macos")]
        if let Some(player) = &m.player {
            return stage.when(
                self.palette.is_none()
                    && !self.overlay_sidebar
                    && !self.searching
                    && !self.account.showing
                    && self.hub.confirmation.is_none()
                    && !self.native_covered(),
                |d| d.child(player.view.clone()),
            );
        }
        let Some(frame) = &m.frame else {
            return stage
                .items_center()
                .justify_center()
                .gap_2()
                .when_some(
                    l.thumbnail(field(it, "id")).and_then(|p| p.as_ref().ok()),
                    |d, thumb| {
                        d.child(
                            img(thumb.clone())
                                .size_full()
                                .flex_1()
                                .object_fit(ObjectFit::Contain),
                        )
                    },
                )
                .child(muted("Loading preview…").p_2());
        };
        let picture = img(frame.clone()).object_fit(ObjectFit::Contain);
        let viewport = stack()
            .id("media-stage")
            .flex_1()
            .overflow_scroll()
            .track_scroll(&m.viewport);
        let viewport = if m.zoom == 0 {
            viewport.child(picture.w_full().flex_1().min_h_0())
        } else {
            let (width, height) = m.dimensions.unwrap_or_default();
            let scale = m.zoom as f32 / 100.;
            viewport.child(
                div()
                    .flex()
                    .flex_none()
                    .min_w_full()
                    .min_h_full()
                    .items_center()
                    .justify_center()
                    .w(px(width as f32 * scale))
                    .h(px(height as f32 * scale))
                    .child(
                        picture
                            .flex_none()
                            .w(px(width as f32 * scale))
                            .h(px(height as f32 * scale)),
                    ),
            )
        };
        stage = stage.child(viewport);
        let mut controls = row().flex_wrap().justify_center().py_2().flex_shrink_0();
        if m.pages > 0 {
            let page = m.page;
            controls = controls
                .child(
                    hig::chevron("previous-page", false, "Previous page")
                        .disabled(page <= 1)
                        .on_click(
                            cx.listener(move |s, _, w, cx| s.load_media(page - 1, false, w, cx)),
                        ),
                )
                .child(muted(format!("{page} of {}", m.pages)))
                .child(
                    hig::chevron("next-page", true, "Next page")
                        .disabled(page >= m.pages)
                        .on_click(
                            cx.listener(move |s, _, w, cx| s.load_media(page + 1, false, w, cx)),
                        ),
                )
        }
        let zoom = m.zoom;
        controls = controls
            .child(
                button("image-smaller", "−")
                    .tooltip("Zoom out")
                    .disabled(zoom == 1)
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.hub.library.media.adjust_zoom(false);
                        cx.notify()
                    })),
            )
            .child(
                button(
                    "image-fit",
                    if zoom == 0 {
                        "Fit".to_owned()
                    } else {
                        format!("{zoom}%")
                    },
                )
                .tooltip("Toggle fit and actual size")
                .on_click(cx.listener(move |s, _, _, cx| {
                    s.hub.library.media.zoom = if zoom == 0 { 100 } else { 0 };
                    cx.notify()
                })),
            )
            .child(
                button("image-larger", "+")
                    .tooltip("Zoom in")
                    .disabled(zoom >= 1600)
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.hub.library.media.adjust_zoom(true);
                        cx.notify()
                    })),
            )
            .child(
                Button::new("image-full")
                    .small()
                    .ghost()
                    .icon(Glyph::Maximize)
                    .tooltip("Toggle full screen")
                    .on_click(cx.listener(|s, _, w, cx| s.toggle_media_size(w, cx))),
            );
        stage.child(controls)
    }
}
