use super::manipulation::{
    CanvasTool, InspectCodeTarget, InspectorTab, ReviewViewMode, create_element_at, elements,
    find_node_by_id, find_node_by_id_mut, geom, is_text_editable_node, node_plain_text, num,
    shape_label,
};
use super::*;
use vesper_client_scenes::slides::{
    SlAlignOp, SlLayoutKind, SlReviewDecision, SlReviewDecisionEntry, SlShapeKind, SlZOrder,
};

const SWATCHES: &[(&str, &str)] = &[
    ("Violet", "#7155cf"),
    ("Blue", "#4ba3ff"),
    ("Emerald", "#34d399"),
    ("Amber", "#fbbf24"),
    ("Rose", "#f43f5e"),
    ("Slate", "#1c1c27"),
    ("Cloud", "#f0eff7"),
    ("Ink", "#0f1018"),
];

const THEME_COLOR_SLOTS: &[(&str, &str)] = &[
    ("bg", "Background"),
    ("surface", "Surface"),
    ("text", "Primary Text"),
    ("muted", "Muted Text"),
    ("accent", "Accent"),
    ("accent2", "Accent 2"),
    ("border", "Border"),
];

const SLIDE_LAYOUTS: &[(SlLayoutKind, &str, &str)] = &[
    (SlLayoutKind::Title, "title", "Title"),
    (SlLayoutKind::TitleBody, "titleBody", "Title & Body"),
    (SlLayoutKind::Section, "section", "Section"),
    (SlLayoutKind::TwoColumn, "twoCol", "Two Column"),
    (SlLayoutKind::BigNumber, "bigNumber", "Big Number"),
    (SlLayoutKind::Quote, "quote", "Quote"),
    (SlLayoutKind::Blank, "blank", "Blank"),
];

fn layer_glyph(kind: &str) -> Glyph {
    match kind {
        "frame" | "section" => Glyph::LayoutGrid,
        "text" => Glyph::Type,
        "image" => Glyph::Images,
        "group" => Glyph::Layers,
        "sticky" => Glyph::StickyNote,
        "line" | "path" | "connector" => Glyph::PenTool,
        _ => Glyph::Square,
    }
}

fn parse_hex_rgb(hex: &str) -> Option<u32> {
    let trimmed = hex.trim().trim_start_matches('#');
    if trimmed.len() == 6 {
        u32::from_str_radix(trimmed, 16).ok()
    } else {
        None
    }
}

impl Workspace {
    pub(super) fn studio_toolbar(
        &self,
        doc: &DocumentView,
        v: &Value,
        compact: bool,
        cx: &Cx,
    ) -> Div {
        let p = doc.kind;
        let seq = doc.seq;
        let name = title(v);
        let zoom_pct = (doc.canvas.zoom.unwrap_or(1.0) * 100.).round() as i32;
        let active_tool = doc.canvas.tool;

        use gpui_component::menu::{DropdownMenu, PopupMenuItem};
        let owner = cx.weak_entity();
        let key = doc.id.clone();
        let overflow = Button::new("document-tools")
            .small()
            .label("Tools ▾")
            .dropdown_menu_with_anchor(Anchor::TopLeft, move |mut menu, _, _| {
                type Tool = fn(&mut Workspace, &mut Window, &mut Cx);
                let tools: [(&str, Tool); 3] = if p == Slides {
                    [
                        ("Document tools…", Self::scene_tools),
                        ("Insert & arrange…", Self::arrange_slide),
                        ("Notes & layout…", Self::slide_format),
                    ]
                } else {
                    [
                        ("Document tools…", Self::scene_tools),
                        ("Interactions…", Self::prototype_links),
                        ("Organize…", Self::organize_design),
                    ]
                };
                for (name, action) in tools {
                    let owner = owner.clone();
                    let key = key.clone();
                    menu = menu.item(PopupMenuItem::new(name).on_click(move |_, w, cx| {
                        let _ = owner.update(cx, |ws, cx| {
                            if ws.selected(p) == key {
                                action(ws, w, cx);
                            }
                        });
                    }));
                }
                menu
            });

        let mut header_left = row().flex_grow(1.).min_w(rems(10.)).flex_wrap().gap_2();
        if !self.sidebar_open {
            header_left = header_left
                .child(
                    link(
                        "back-index",
                        format!("‹ {}", p.name()),
                        cx,
                        move |s, w, cx| s.open_page(p, "", w, cx),
                    )
                    .tooltip(if p == Slides {
                        "Back to all decks"
                    } else {
                        "Back to all designs"
                    }),
                )
                .child(div().w(px(1.)).h(px(16.)).bg(rgb(hig::LINE)));
        }
        header_left = header_left
            .child(label(name.clone()).text_sm().min_w_0())
            .child(chip(format!("v{seq}"), BLUE).flex_shrink_0());
        if doc.dirty() {
            header_left = header_left
                .child(chip("Unsaved", hig::ORANGE).flex_shrink_0())
                .child(
                    link("studio-save", "Save", cx, move |s, w, cx| {
                        if let Some(d) = &s.hub.tools.pages.document
                            && let Err(e) = s.save_version(p, d.seq, d.json.to_string(), w, cx)
                        {
                            s.hub.notice = Some(e);
                        }
                    })
                    .primary()
                    .disabled(self.hub.busy),
                );
        }

        let header_right = row()
            .flex_wrap()
            .gap_1()
            .child(
                link("studio-present", "Present", cx, move |s, w, cx| {
                    if let Some(d) = &mut s.hub.tools.pages.document {
                        w.focus(&s.focus, cx);
                        d.presenting = true;
                        d.presenter_notes = false;
                        d.presenter_hud = true;
                        d.presenter_started = Some(std::time::Instant::now());
                        d.jump.clear();
                        d.shortcuts = false;
                        d.canvas.inline_edit = None;
                        if p == Slides {
                            d.show(p, d.index);
                        }
                        d.canvas.playback = None;
                        if p == Designs {
                            s.prototype_go("restart", cx);
                        }
                    }
                    cx.notify();
                })
                .icon(Icon::new(Glyph::Play).size(px(12.)))
                .debug_selector(|| "studio-present".into()),
            )
            .child(link("studio-export", "Export…", cx, move |s, w, cx| {
                let Some(d) = s.hub.tools.pages.document.as_ref() else {
                    return;
                };
                if d.images.len()
                    != d.json["assets"]
                        .as_object()
                        .map_or(0, |assets| assets.len())
                {
                    s.hub.notice =
                        Some("Images aren’t ready. Refresh before exporting the document.".into());
                    return;
                }
                s.export_studio(name.clone(), w, cx);
            }))
            .child(link("studio-source", "Source…", cx, move |s, w, cx| {
                let Some(d) = s.hub.tools.pages.document.as_ref() else {
                    return;
                };
                s.form(
                    "Edit document",
                    "Save version",
                    vec![Field("Contents", d.source.clone(), 18)],
                    w,
                    cx,
                    move |s, f, w, cx| s.save_version(p, seq, f["Contents"].clone(), w, cx),
                );
            }))
            .child(overflow)
            .child(self.tool_actions(Route::Page(p), cx));

        let heading = row()
            .w_full()
            .min_h(px(42.))
            .py(px(4.))
            .flex_wrap()
            .flex_shrink_0()
            .px_3()
            .gap_2()
            .bg(rgb(SURFACE))
            .border_b_1()
            .border_color(rgb(hig::LINE))
            .child(header_left)
            .child(header_right);

        let wrap_tools = compact || gpui_component::Theme::global(cx).font_size > px(16.);
        let mut top = row()
            .w_full()
            .min_h(px(38.))
            .flex_shrink_0()
            .gap_1()
            .when(wrap_tools, |r| r.flex_wrap())
            .px_3()
            .py(px(4.))
            .bg(rgb(BG))
            .border_b_1()
            .border_color(rgb(hig::LINE));
        if compact {
            top = top
                .child(
                    link(
                        "studio-rail",
                        if p == Slides { "Slides" } else { "Layers" },
                        cx,
                        |s, w, cx| {
                            if s.sidebar_overlays(f32::from(w.viewport_size().width)) {
                                s.overlay_sidebar ^= true;
                            } else {
                                s.sidebar_open ^= true;
                            }
                            cx.notify();
                        },
                    )
                    .tooltip(if p == Slides {
                        "Toggle slides sidebar"
                    } else {
                        "Toggle pages & layers sidebar"
                    })
                    .when(self.overlay_sidebar, |v| v.primary()),
                )
                .child(
                    link("studio-inspector", "Inspector", cx, |s, _, cx| {
                        if let Some(doc) = s.hub.tools.pages.document.as_mut() {
                            doc.canvas.compact_inspector =
                                !(doc.canvas.compact_inspector || s.doc_inspector_open);
                            doc.canvas.compact_rail = false;
                            s.doc_inspector_open = false;
                            if doc.canvas.inspector_tab == InspectorTab::Chat {
                                doc.canvas.inspector_tab = InspectorTab::Properties;
                            }
                        }
                        cx.notify();
                    })
                    .tooltip("Toggle inspector panel")
                    .when(
                        doc.canvas.compact_inspector || self.doc_inspector_open,
                        |v| v.primary(),
                    ),
                )
                .child(div().w(px(1.)).h(px(16.)).mx_1().bg(rgb(hig::LINE)));
        }
        // Undo / Redo controls.
        top = top
            .child(
                Button::new("studio-undo")
                    .ghost()
                    .small()
                    .w(px(28.))
                    .h(px(26.))
                    .icon(Icon::new(Glyph::Undo2).size(px(14.)))
                    .tooltip("Undo (⌘Z)")
                    .accessibility_label("Undo")
                    .disabled(self.hub.busy || doc.canvas.undo.is_empty())
                    .on_click(cx.listener(|s, _, w, cx| {
                        if let Some(d) = &mut s.hub.tools.pages.document {
                            d.undo_layer();
                            s.schedule_document_autosave(w, cx);
                        }
                        cx.notify();
                    })),
            )
            .child(
                Button::new("studio-redo")
                    .ghost()
                    .small()
                    .w(px(28.))
                    .h(px(26.))
                    .icon(Icon::new(Glyph::Redo2).size(px(14.)))
                    .tooltip("Redo (⇧⌘Z)")
                    .accessibility_label("Redo")
                    .disabled(self.hub.busy || doc.canvas.redo.is_empty())
                    .on_click(cx.listener(|s, _, w, cx| {
                        if let Some(d) = &mut s.hub.tools.pages.document {
                            d.redo_layer();
                            s.schedule_document_autosave(w, cx);
                        }
                        cx.notify();
                    })),
            )
            .child(div().w(px(1.)).h(px(16.)).mx_1().bg(rgb(hig::LINE)));

        // Creation tool palette.
        let mut tools_row = row().gap(px(2.)).when(wrap_tools, |r| r.flex_wrap());
        if p == Slides {
            for (id, glyph, label_txt, tip, tool) in [
                (
                    "tool-select",
                    Glyph::MousePointer2,
                    "Select",
                    "Select and move layers",
                    CanvasTool::Select,
                ),
                (
                    "tool-hand",
                    Glyph::Hand,
                    "Hand",
                    "Pan canvas",
                    CanvasTool::Hand,
                ),
                (
                    "tool-text",
                    Glyph::Type,
                    "Text",
                    "Insert text box",
                    CanvasTool::Text,
                ),
                (
                    "tool-line",
                    Glyph::Slash,
                    "Line",
                    "Insert line",
                    CanvasTool::Line,
                ),
            ] {
                let is_active = active_tool == tool;
                tools_row = tools_row.child(
                    link(id, label_txt, cx, move |s, w, cx| {
                        if let Some(d) = s.hub.tools.pages.document.as_mut() {
                            d.canvas.show_shapes_menu = false;
                            if matches!(tool, CanvasTool::Text | CanvasTool::Line) {
                                let count = array(&d.json["slides"][d.index], "elements").len();
                                let xy = 120. + 24. * (count % 8) as f32;
                                create_element_at(d, tool, xy, xy, 240., 64.);
                                s.schedule_document_autosave(w, cx);
                            } else {
                                d.canvas.tool = tool;
                            }
                        }
                        cx.notify();
                    })
                    .icon(Icon::new(glyph).size(px(13.)))
                    .tooltip(tip)
                    .debug_selector(move || format!("studio-{id}"))
                    .when(is_active, |b| b.primary()),
                );
            }
            let shapes_open = doc.canvas.show_shapes_menu;
            tools_row = tools_row
                .child(
                    link("tool-shapes", "Shapes ▾", cx, |s, _, cx| {
                        if let Some(d) = s.hub.tools.pages.document.as_mut() {
                            d.canvas.show_shapes_menu ^= true;
                        }
                        cx.notify();
                    })
                    .icon(Icon::new(Glyph::Shapes).size(px(13.)))
                    .tooltip("Insert shape")
                    .debug_selector(|| "studio-shapes-toggle".into())
                    .when(
                        shapes_open || matches!(active_tool, CanvasTool::SlideShape(_)),
                        |b| b.primary(),
                    ),
                )
                .child(
                    link("tool-image", "Image", cx, |s, w, cx| s.scene_tools(w, cx))
                        .icon(Icon::new(Glyph::Image).size(px(13.)))
                        .tooltip("Insert image"),
                );
        } else {
            use gpui_kit_assets::IconName as Glyph;
            let design_tools = [
                (
                    "tool-select",
                    Glyph::MousePointer2,
                    "Select (V)",
                    CanvasTool::Select,
                ),
                (
                    "tool-hand",
                    Glyph::Hand,
                    "Hand — pan canvas (H)",
                    CanvasTool::Hand,
                ),
                ("tool-frame", Glyph::Frame, "Frame (F)", CanvasTool::Frame),
                (
                    "tool-rect",
                    Glyph::Square,
                    "Rectangle (R)",
                    CanvasTool::Rect,
                ),
                (
                    "tool-ellipse",
                    Glyph::Circle,
                    "Ellipse (O)",
                    CanvasTool::Ellipse,
                ),
                ("tool-line", Glyph::Slash, "Line (L)", CanvasTool::Line),
                (
                    "tool-pen",
                    Glyph::PenTool,
                    "Pen / Path (P)",
                    CanvasTool::Pen,
                ),
                ("tool-text", Glyph::Type, "Text (T)", CanvasTool::Text),
                (
                    "tool-sticky",
                    Glyph::StickyNote,
                    "Sticky Note (S)",
                    CanvasTool::Sticky,
                ),
                (
                    "tool-section",
                    Glyph::SquareDashed,
                    "Section",
                    CanvasTool::Section,
                ),
                (
                    "tool-connector",
                    Glyph::Spline,
                    "Connector (C)",
                    CanvasTool::Connector,
                ),
            ];
            for (id, glyph, tip, tool) in design_tools {
                let is_active = active_tool == tool;
                tools_row = tools_row.child(
                    Button::new(id)
                        .ghost()
                        .small()
                        .w(px(28.))
                        .h(px(26.))
                        .icon(Icon::new(glyph).size(px(14.)))
                        .tooltip(tip)
                        .accessibility_label(tip)
                        .debug_selector(move || format!("studio-{id}"))
                        .when(is_active, |b| b.primary())
                        .on_click(cx.listener(move |s, _, _, cx| {
                            if let Some(d) = s.hub.tools.pages.document.as_mut() {
                                d.canvas.tool = tool;
                            }
                            cx.notify();
                        })),
                );
            }
        }
        top = top.child(tools_row);

        // Zoom + Snap controls.
        let zoom_bar = row()
            .flex_shrink_0()
            .gap_1()
            .ml_auto()
            .child(
                link("zoom-out", "−", cx, |s, _, cx| {
                    if let Some(d) = s.hub.tools.pages.document.as_mut() {
                        let cur = d.canvas.zoom.unwrap_or(1.0);
                        d.canvas.zoom = Some((cur / 1.25).clamp(0.15, 4.0));
                    }
                    cx.notify();
                })
                .tooltip("Zoom out"),
            )
            .child(
                link("zoom-fit", format!("{zoom_pct}%"), cx, |s, _, cx| {
                    if let Some(d) = s.hub.tools.pages.document.as_mut() {
                        d.canvas.zoom = Some(1.0);
                        d.canvas.pan = (0., 0.);
                    }
                    cx.notify();
                })
                .tooltip("Reset zoom and center canvas"),
            )
            .child(
                link("zoom-in", "+", cx, |s, _, cx| {
                    if let Some(d) = s.hub.tools.pages.document.as_mut() {
                        let cur = d.canvas.zoom.unwrap_or(1.0);
                        d.canvas.zoom = Some((cur * 1.25).clamp(0.15, 4.0));
                    }
                    cx.notify();
                })
                .tooltip("Zoom in"),
            )
            .child(
                link("zoom-sel", "Sel", cx, |s, _, cx| s.zoom_to_selection(cx))
                    .tooltip("Zoom to selection"),
            )
            .child(
                link("studio-snap", "Snap", cx, |s, _, cx| {
                    if let Some(d) = s.hub.tools.pages.document.as_mut() {
                        d.canvas.snap ^= true;
                    }
                    cx.notify();
                })
                .icon(Icon::new(Glyph::Magnet).size(px(12.)))
                .tooltip("Toggle smart alignment guides")
                .when(doc.canvas.snap, |b| b.primary()),
            );

        let top = stack()
            .flex_shrink_0()
            .child(heading)
            .child(top.child(zoom_bar));

        // Optional collapsible 21-shape picker strip when Shapes ▾ is open on Slides.
        if p == Slides && doc.canvas.show_shapes_menu {
            let mut shapes_bar = div()
                .debug_selector(|| "studio-shapes-palette".into())
                .flex()
                .flex_wrap()
                .gap_1()
                .px_3()
                .py_2()
                .bg(rgb(BG))
                .border_b_1()
                .border_color(rgb(hig::LINE));
            for (idx, &kind) in SlShapeKind::ALL.iter().enumerate() {
                shapes_bar = shapes_bar.child(link(
                    ("sl-shape", idx),
                    shape_label(kind),
                    cx,
                    move |s, w, cx| {
                        if let Some(d) = s.hub.tools.pages.document.as_mut() {
                            let count = array(&d.json["slides"][d.index], "elements").len();
                            let xy = 140. + 22. * (count % 8) as f32;
                            create_element_at(d, CanvasTool::SlideShape(kind), xy, xy, 180., 120.);
                            d.canvas.show_shapes_menu = false;
                            s.schedule_document_autosave(w, cx);
                        }
                        cx.notify();
                    },
                ));
            }
            return stack().child(top).child(shapes_bar);
        }

        top
    }

    pub(in crate::shell::hub) fn studio_sidebar(&self, cx: &Cx) -> Option<Stateful<Div>> {
        let Some(Route::Page(p @ (Slides | Designs))) = self.route() else {
            return None;
        };
        let selected_id = self.selected(p);
        if selected_id.is_empty() {
            return None;
        }
        let doc = self
            .hub
            .tools
            .pages
            .document
            .as_ref()
            .filter(|d| d.id == selected_id && d.kind == p)?;
        Some(self.studio_left_pane(doc, cx))
    }

    fn studio_left_pane(&self, doc: &DocumentView, cx: &Cx) -> Stateful<Div> {
        let p = doc.kind;
        let pages = array(&doc.json, page_key(p));
        let idx = doc.index.min(pages.len().saturating_sub(1));

        let back_row = div()
            .flex_shrink_0()
            .pb_1()
            .mb_1()
            .border_b_1()
            .border_color(rgb(hig::LINE))
            .child(
                side_item(
                    "studio-back-all",
                    if p == Slides {
                        "All decks"
                    } else {
                        "All designs"
                    },
                    false,
                )
                .icon(hig::icon(Glyph::ChevronLeft, MUTED, 14.))
                .on_click(cx.listener(move |s, _, w, cx| s.open_page(p, "", w, cx))),
            );

        let mut rail = div()
            .id("studio-left-pane")
            .debug_selector(|| "studio-left-pane".into())
            .flex()
            .flex_col()
            .w_full()
            .flex_1()
            .min_h_0()
            .child(back_row);

        if p == Slides {
            let layouts_open = doc.canvas.show_slide_layouts;
            rail = rail.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(32.))
                    .flex_shrink_0()
                    .px_1()
                    .pb_1()
                    .child(label(format!("Slides ({})", pages.len())).text_size(rems(0.8125)))
                    .child(
                        link("new-slide-menu", "+ Slide", cx, |s, _, cx| {
                            if let Some(d) = s.hub.tools.pages.document.as_mut() {
                                d.canvas.show_slide_layouts ^= true;
                            }
                            cx.notify();
                        })
                        .tooltip("Add a new slide")
                        .debug_selector(|| "studio-new-slide-btn".into())
                        .primary(),
                    ),
            );
            if layouts_open {
                let mut picker = div()
                    .debug_selector(|| "studio-slide-layout-picker".into())
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .p_2()
                    .mb_1()
                    .rounded(px(6.))
                    .bg(rgb(BG))
                    .border_1()
                    .border_color(rgb(hig::LINE));
                for (li, &(layout_kind, _, layout_name)) in SLIDE_LAYOUTS.iter().enumerate() {
                    picker = picker.child(link(
                        ("add-slide-layout", li),
                        layout_name,
                        cx,
                        move |s, w, cx| {
                            if let Some(d) = s.hub.tools.pages.document.as_mut() {
                                let mut updated = d.json.clone();
                                if let Some(arr) = updated["slides"].as_array_mut() {
                                    let new_s = json!(sl::schema::new_slide(layout_kind));
                                    let insert_at = (d.index + 1).min(arr.len());
                                    arr.insert(insert_at, new_s);
                                    d.index = insert_at;
                                    d.canvas.show_slide_layouts = false;
                                    d.stage_structure(updated);
                                    s.schedule_document_autosave(w, cx);
                                }
                            }
                            cx.notify();
                        },
                    ));
                }
                rail = rail.child(picker);
            }

            let mut strip = div()
                .id("slide-thumb-strip")
                .debug_selector(|| "slide-thumb-strip".into())
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .pt_1()
                .gap_2();

            for (i, slide) in pages.iter().enumerate() {
                let active = i == idx;
                let hidden = slide["hidden"] == true;
                let has_notes = !field(slide, "notes").trim().is_empty();
                let thumb_img = doc.thumbs.get(i).and_then(|t| t.clone());
                let count = pages.len();

                let mut card_div = div()
                    .id(("slide-thumb", i))
                    .debug_selector(move || format!("slide-thumb-{i}"))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .rounded(px(8.))
                    .bg(if active { rgb(hig::SELECTED) } else { rgb(BG) })
                    .border_1()
                    .border_color(if active { rgb(BLUE) } else { rgb(BORDER) })
                    .cursor_pointer()
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if let Some(d) = &mut s.hub.tools.pages.document {
                            d.canvas.inline_edit = None;
                            d.show(Slides, i);
                        }
                        cx.notify();
                    }))
                    .child(
                        row()
                            .justify_between()
                            .child(
                                row()
                                    .gap_1()
                                    .child(label(format!("{}", i + 1)))
                                    .when(hidden, |r| r.child(muted("Hidden")))
                                    .when(has_notes, |r| r.child(muted("Notes"))),
                            )
                            .child(
                                row()
                                    .gap_1()
                                    .when(i > 0, |r| {
                                        r.child(link(("sl-up", i), "↑", cx, move |s, w, cx| {
                                            s.reorder_slide(i, i - 1, w, cx)
                                        }))
                                    })
                                    .when(i + 1 < count, |r| {
                                        r.child(link(("sl-dn", i), "↓", cx, move |s, w, cx| {
                                            s.reorder_slide(i, i + 1, w, cx)
                                        }))
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(96.))
                            .rounded(px(5.))
                            .overflow_hidden()
                            .bg(rgb(hig::SUNKEN))
                            .when(hidden, |v| v.opacity(0.45))
                            .when_some(thumb_img, |v, img| v.child(hig::preview(img, 96.)))
                            .when(doc.thumbs.get(i).and_then(|t| t.as_ref()).is_none(), |v| {
                                v.flex()
                                    .items_center()
                                    .justify_center()
                                    .child(muted(format!("Slide {}", i + 1)))
                            }),
                    );

                if active {
                    card_div = card_div.child(
                        row()
                            .gap_1()
                            .child(link(("sl-dup", i), "Dup", cx, move |s, w, cx| {
                                s.duplicate_slide_at(i, w, cx)
                            }))
                            .child(link(
                                ("sl-hide", i),
                                if hidden { "Show" } else { "Hide" },
                                cx,
                                move |s, w, cx| s.toggle_slide_hidden(i, w, cx),
                            ))
                            .when(count > 1, |r| {
                                r.child(link(("sl-del", i), "Del", cx, move |s, w, cx| {
                                    s.delete_slide_at(i, w, cx)
                                }))
                            }),
                    );
                }
                strip = strip.child(card_div);
            }
            return rail.child(strip);
        }

        // Designs Sidebar Content: Pages switcher + Recursive Collapsible Layer Tree.
        let mut page_bar = div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap_1()
            .px_1()
            .pb_2()
            .border_b_1()
            .border_color(rgb(hig::LINE))
            .child(
                row()
                    .justify_between()
                    .child(label(format!("Pages ({})", pages.len())).text_size(rems(0.8125)))
                    .child(
                        link("des-add-page", "+ Page", cx, |s, w, cx| {
                            s.add_doc_page(Designs, w, cx)
                        })
                        .tooltip("Add a new page"),
                    ),
            );
        let mut page_chips = row().flex_wrap().gap_1();
        for (i, pg) in pages.iter().enumerate() {
            let pg_name = {
                let n = field(pg, "name");
                if n.is_empty() {
                    format!("Page {}", i + 1)
                } else {
                    n.to_owned()
                }
            };
            page_chips = page_chips.child(tab(("des-page", i), pg_name, i == idx).on_click(
                cx.listener(move |s, _, _, cx| {
                    if let Some(d) = &mut s.hub.tools.pages.document {
                        d.canvas.inline_edit = None;
                        d.show(Designs, i);
                    }
                    cx.notify();
                }),
            ));
        }
        page_bar = page_bar.child(page_chips);

        let mut tree = div()
            .id("design-layer-tree")
            .debug_selector(|| "design-layer-tree".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .pt_2()
            .gap(px(2.))
            .child(
                muted("LAYERS")
                    .px_1()
                    .pb_1()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD),
            );

        if let Some(page) = pages.get(idx) {
            let mut row_seq = 0usize;
            self.render_layer_tree_items(
                doc,
                array(page, "children"),
                0,
                &mut row_seq,
                &mut tree,
                cx,
            );
        }

        rail.child(page_bar).child(tree)
    }

    fn render_layer_tree_items(
        &self,
        doc: &DocumentView,
        items: &[Value],
        depth: usize,
        row_seq: &mut usize,
        out: &mut Stateful<Div>,
        cx: &Cx,
    ) {
        let p = doc.kind;
        for (i, item) in items.iter().enumerate() {
            let seq = *row_seq;
            *row_seq += 1;
            let id = string(item, "id");
            let kind = field(item, "type");
            let children = item["children"].as_array();
            let has_children = children.is_some_and(|c| !c.is_empty());
            let collapsed = doc.canvas.collapsed_layers.contains(&id);
            let hidden = item["hidden"] == true || item["visible"] == false;
            let locked = item["locked"] == true;
            let selected = doc.canvas.is_selected(&id, (depth == 0).then_some(i));
            let label_txt = {
                let n = field(item, "name");
                if !n.is_empty() {
                    n.to_owned()
                } else {
                    let pt = node_plain_text(p, item);
                    if !pt.trim().is_empty() {
                        pt.chars().take(24).collect()
                    } else {
                        kind.to_owned()
                    }
                }
            };

            let id_click = id.clone();
            let id_collapse = id.clone();
            let id_eye = id.clone();
            let id_lock = id.clone();

            let row_el = div()
                .id(("layer-row", seq))
                .debug_selector({
                    let id = id.clone();
                    move || format!("layer-tree-{id}")
                })
                .flex()
                .items_center()
                .gap_1()
                .pl(px((depth as f32 * 14. + 6.).min(84.)))
                .pr_1()
                .py(px(4.))
                .rounded(px(6.))
                .when(selected, |v| v.bg(rgb(hig::SELECTED)))
                .hover(|v| v.bg(rgb(hig::HOVER)))
                .cursor_pointer()
                .when(hidden, |v| v.opacity(0.5))
                .on_click(cx.listener(move |s, ev: &ClickEvent, w, cx| {
                    if let Some(d) = s.hub.tools.pages.document.as_mut() {
                        if ev.modifiers().shift {
                            d.canvas
                                .toggle_selection(id_click.clone(), &d.json, d.kind, d.index);
                        } else {
                            d.canvas
                                .select_single(id_click.clone(), &d.json, d.kind, d.index);
                        }
                        if ev.click_count() >= 2 {
                            s.start_inline_text_edit(id_click.clone(), w, cx);
                            return;
                        }
                    }
                    cx.notify();
                }))
                .child(if has_children {
                    div()
                        .id(("layer-fold", seq))
                        .debug_selector({
                            let id = id.clone();
                            move || format!("layer-fold-{id}")
                        })
                        .w(px(16.))
                        .text_xs()
                        .text_color(rgb(MUTED))
                        .child(if collapsed { "▸" } else { "▾" })
                        .on_click(cx.listener(move |s, _, _, cx| {
                            cx.stop_propagation();
                            if let Some(d) = s.hub.tools.pages.document.as_mut()
                                && !d.canvas.collapsed_layers.remove(&id_collapse)
                            {
                                d.canvas.collapsed_layers.insert(id_collapse.clone());
                            }
                            cx.notify();
                        }))
                        .into_any_element()
                } else {
                    div().w(px(12.)).into_any_element()
                })
                .child(
                    Icon::new(layer_glyph(kind))
                        .size(px(12.))
                        .text_color(rgb(if selected { BLUE } else { MUTED })),
                )
                .child(
                    div()
                        .flex_1()
                        .truncate()
                        .text_size(rems(0.8125))
                        .child(label_txt),
                )
                .child(
                    div()
                        .id(("layer-eye", seq))
                        .debug_selector({
                            let id = id.clone();
                            move || format!("layer-eye-{id}")
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(20.))
                        .h(px(20.))
                        .rounded(px(4.))
                        .hover(|v| v.bg(rgb(hig::HOVER)))
                        .child(
                            Icon::new(if hidden { Glyph::EyeOff } else { Glyph::Eye })
                                .size(px(12.))
                                .text_color(rgb(if hidden { hig::ORANGE } else { MUTED })),
                        )
                        .on_click(cx.listener(move |s, _, w, cx| {
                            cx.stop_propagation();
                            s.toggle_node_flag(&id_eye, "hidden", w, cx);
                        })),
                )
                .child(
                    div()
                        .id(("layer-lock", seq))
                        .debug_selector({
                            let id = id.clone();
                            move || format!("layer-lock-{id}")
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(20.))
                        .h(px(20.))
                        .rounded(px(4.))
                        .hover(|v| v.bg(rgb(hig::HOVER)))
                        .child(
                            Icon::new(if locked { Glyph::Lock } else { Glyph::LockOpen })
                                .size(px(12.))
                                .text_color(rgb(if locked { hig::ORANGE } else { MUTED })),
                        )
                        .on_click(cx.listener(move |s, _, w, cx| {
                            cx.stop_propagation();
                            s.toggle_node_flag(&id_lock, "locked", w, cx);
                        })),
                );

            *out = std::mem::replace(out, div().id("tmp")).child(row_el);
            if has_children
                && !collapsed
                && let Some(kids) = children
            {
                self.render_layer_tree_items(doc, kids, depth + 1, row_seq, out, cx);
            }
        }
    }

    pub(super) fn toggle_node_flag(
        &mut self,
        node_id: &str,
        flag: &'static str,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(doc) = self.hub.tools.pages.document.as_mut() else {
            return;
        };
        let p = doc.kind;
        let idx = doc.index;
        let mut updated = doc.json.clone();
        if let Some(items) = updated[page_key(p)][idx][elements(p)].as_array_mut()
            && let Some(node) = find_node_by_id_mut(items, node_id)
        {
            if flag == "hidden" && p == Designs {
                let currently_hidden = node["visible"] == false || node["hidden"] == true;
                node["visible"] = json!(currently_hidden);
                if let Some(obj) = node.as_object_mut() {
                    obj.remove("hidden");
                }
            } else {
                let next = !(node[flag] == true);
                node[flag] = json!(next);
            }
            doc.stage_structure(updated);
            self.schedule_document_autosave(w, cx);
            cx.notify();
        }
    }

    fn reorder_slide(&mut self, from: usize, to: usize, w: &mut Window, cx: &mut Cx) {
        let Some(doc) = self.hub.tools.pages.document.as_mut() else {
            return;
        };
        let mut updated = doc.json.clone();
        if let Some(arr) = updated["slides"].as_array_mut()
            && from < arr.len()
            && to < arr.len()
        {
            arr.swap(from, to);
            doc.index = to;
            doc.stage_structure(updated);
            self.schedule_document_autosave(w, cx);
            cx.notify();
        }
    }

    fn duplicate_slide_at(&mut self, idx: usize, w: &mut Window, cx: &mut Cx) {
        let Some(doc) = self.hub.tools.pages.document.as_mut() else {
            return;
        };
        let mut updated = doc.json.clone();
        if author::duplicate_slide(&mut updated, idx).is_ok() {
            doc.index = idx + 1;
            doc.stage_structure(updated);
            self.schedule_document_autosave(w, cx);
            cx.notify();
        }
    }

    fn toggle_slide_hidden(&mut self, idx: usize, w: &mut Window, cx: &mut Cx) {
        let Some(doc) = self.hub.tools.pages.document.as_mut() else {
            return;
        };
        let mut updated = doc.json.clone();
        if let Some(slide) = updated["slides"].get_mut(idx) {
            let next = !(slide["hidden"] == true);
            slide["hidden"] = json!(next);
            doc.stage_structure(updated);
            self.schedule_document_autosave(w, cx);
            cx.notify();
        }
    }

    fn delete_slide_at(&mut self, idx: usize, w: &mut Window, cx: &mut Cx) {
        let Some(doc) = self.hub.tools.pages.document.as_mut() else {
            return;
        };
        let mut updated = doc.json.clone();
        if let Some(arr) = updated["slides"].as_array_mut()
            && arr.len() > 1
            && idx < arr.len()
        {
            arr.remove(idx);
            doc.index = idx.min(arr.len() - 1);
            doc.stage_structure(updated);
            self.schedule_document_autosave(w, cx);
            cx.notify();
        }
    }

    pub(super) fn studio_right_inspector(&self, doc: &DocumentView, cx: &mut Cx) -> Stateful<Div> {
        let p = doc.kind;
        let active_tab = if self.doc_inspector_open {
            InspectorTab::Chat
        } else {
            doc.canvas.inspector_tab
        };

        let tabs: &[(&str, InspectorTab)] = if p == Slides {
            &[
                ("Properties", InspectorTab::Properties),
                ("Theme", InspectorTab::Theme),
                ("Review", InspectorTab::Review),
                ("Chat", InspectorTab::Chat),
            ]
        } else {
            &[
                ("Properties", InspectorTab::Properties),
                ("Prototype", InspectorTab::Prototype),
                ("Inspect", InspectorTab::Inspect),
                ("Review", InspectorTab::Review),
                ("Chat", InspectorTab::Chat),
            ]
        };

        let mut tab_bar = div()
            .flex()
            .items_center()
            .min_h(rems(2.25))
            .py(px(4.))
            .when(gpui_component::Theme::global(cx).font_size > px(16.), |r| {
                r.flex_wrap()
            })
            .flex_shrink_0()
            .gap(px(2.))
            .px_2()
            .border_b_1()
            .border_color(rgb(hig::LINE))
            .bg(rgb(SURFACE));

        for (i, &(label_txt, t)) in tabs.iter().enumerate() {
            let is_active = active_tab == t;
            tab_bar = tab_bar.child(
                div()
                    .id(("insp-tab", i))
                    .debug_selector(move || format!("studio-inspector-{label_txt}"))
                    .flex_grow(1.)
                    .min_h(rems(1.5))
                    .px(px(2.))
                    .rounded(px(5.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .text_xs()
                    .when(is_active, |v| {
                        v.bg(rgb(hig::SELECTED))
                            .text_color(rgb(hig::BLUE))
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .when(!is_active, |v| {
                        v.text_color(rgb(MUTED))
                            .hover(|h| h.bg(rgb(hig::HOVER)).text_color(rgb(TEXT)))
                    })
                    .child(label_txt)
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if let Some(d) = s.hub.tools.pages.document.as_mut() {
                            d.canvas.inspector_tab = t;
                            d.canvas.compact_inspector = true;
                        }
                        if t == InspectorTab::Chat {
                            s.doc_inspector_open = true;
                            let brief = s.hub.tools.pages.pending_brief.take();
                            s.sync_document_dock_chat(brief, w, cx);
                        } else {
                            s.doc_inspector_open = false;
                            if t == InspectorTab::Review && p == Slides {
                                s.load_slide_review_baseline(w, cx);
                            }
                        }
                        cx.notify();
                    })),
            );
        }

        let body = match active_tab {
            InspectorTab::Chat => self.render_dock_chat(false, cx).into_any_element(),
            InspectorTab::Properties => self.inspector_properties_tab(doc, cx).into_any_element(),
            InspectorTab::Theme => self.inspector_theme_tab(doc, cx).into_any_element(),
            InspectorTab::Prototype => self.inspector_prototype_tab(doc, cx).into_any_element(),
            InspectorTab::Inspect => self.inspector_code_tab(doc, cx).into_any_element(),
            InspectorTab::Review => self.inspector_review_tab(doc, cx).into_any_element(),
        };

        div()
            .id("studio-right-inspector")
            .debug_selector(|| "studio-right-inspector".into())
            .flex()
            .flex_col()
            .w(px(STUDIO_INSPECTOR_W))
            .flex_shrink_0()
            .h_full()
            .min_h_0()
            .bg(rgb(SURFACE))
            .border_l_1()
            .border_color(rgb(hig::LINE))
            .child(tab_bar)
            .child(div().flex_1().min_h_0().flex().flex_col().child(body))
    }

    fn inspector_properties_tab(&self, doc: &DocumentView, cx: &Cx) -> Stateful<Div> {
        let p = doc.kind;
        let idx = doc.index;
        let selected_ids = doc.canvas.effective_selected_ids(&doc.json, p, idx);
        let mut panel = div()
            .id("studio-props-scroll")
            .debug_selector(|| "studio-props-panel".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_3()
            .gap_3();

        if selected_ids.is_empty() {
            if p == Slides {
                let slide = &doc.json["slides"][idx];
                let current_layout = field(slide, "layout");
                let notes = field(slide, "notes").to_owned();
                let hidden = slide["hidden"] == true;
                let mut layout_chips = row().flex_wrap().gap_1();
                for (li, &(lkind, lkey, lname)) in SLIDE_LAYOUTS.iter().enumerate() {
                    layout_chips = layout_chips.child(
                        link(("prop-layout", li), lname, cx, move |s, w, cx| {
                            if let Some(d) = s.hub.tools.pages.document.as_mut() {
                                let mut updated = d.json.clone();
                                if let Ok(sl_slide) =
                                    serde_json::from_value(updated["slides"][d.index].clone())
                                {
                                    let relaid = sl::schema::relayout(&sl_slide, lkind);
                                    updated["slides"][d.index] = json!(relaid);
                                    d.stage_structure(updated);
                                    s.schedule_document_autosave(w, cx);
                                }
                            }
                            cx.notify();
                        })
                        .when(current_layout == lkey, |b| b.primary()),
                    );
                }
                panel = panel
                    .child(label(format!("Slide {} Settings", idx + 1)))
                    .child(
                        stack()
                            .flex_shrink_0()
                            .gap_1()
                            .child(muted("LAYOUT"))
                            .child(layout_chips),
                    )
                    .child(
                        row()
                            .flex_wrap()
                            .flex_shrink_0()
                            .justify_between()
                            .child(muted("VISIBILITY"))
                            .child(link(
                                "prop-slide-hide",
                                if hidden {
                                    "Hidden in Presenter"
                                } else {
                                    "Visible"
                                },
                                cx,
                                move |s, w, cx| s.toggle_slide_hidden(idx, w, cx),
                            )),
                    )
                    .child(
                        stack()
                            .flex_shrink_0()
                            .gap_1()
                            .child(muted("SPEAKER NOTES"))
                            .child(
                                card()
                                    .p_2()
                                    .gap_2()
                                    .child(muted(if notes.trim().is_empty() {
                                        "No speaker notes yet."
                                    } else {
                                        &notes
                                    }))
                                    .child(row().child(link(
                                        "prop-edit-notes",
                                        "Edit Notes…",
                                        cx,
                                        Self::slide_format,
                                    ))),
                            ),
                    );
            } else {
                let page_name = field(&doc.json["pages"][idx], "name");
                panel = panel
                    .child(label(if page_name.is_empty() {
                        format!("Page {}", idx + 1)
                    } else {
                        page_name.to_owned()
                    }))
                    .child(muted(
                        "Click any layer on the canvas or in the layer tree to inspect geometry, fills, strokes, typography, auto-layout, and constraints.",
                    ));
            }
            return panel;
        }

        // Arrange / Group / Z-Order bar whenever 1+ layers are selected.
        let mut arrange = stack()
            .gap_1()
            .child(muted(format!("ARRANGE ({} SELECTED)", selected_ids.len())));
        let mut align_row = row().flex_wrap().gap_1();
        for (aid, alabel, aop) in [
            ("al-l", "L", SlAlignOp::Left),
            ("al-c", "C", SlAlignOp::Center),
            ("al-r", "R", SlAlignOp::Right),
            ("al-t", "T", SlAlignOp::Top),
            ("al-m", "M", SlAlignOp::Middle),
            ("al-b", "B", SlAlignOp::Bottom),
        ] {
            align_row = align_row.child(link(aid, alabel, cx, move |s, w, cx| {
                s.align_or_distribute_selected(Some(aop), None, w, cx)
            }));
        }
        if selected_ids.len() >= 3 {
            align_row = align_row
                .child(link("dist-h", "Dist H", cx, |s, w, cx| {
                    s.align_or_distribute_selected(None, Some(true), w, cx)
                }))
                .child(link("dist-v", "Dist V", cx, |s, w, cx| {
                    s.align_or_distribute_selected(None, Some(false), w, cx)
                }));
        }
        let z_row = row()
            .flex_wrap()
            .gap_1()
            .child(link("z-front", "Front", cx, |s, w, cx| {
                s.reorder_selected_layers(SlZOrder::Front, w, cx)
            }))
            .child(link("z-back", "Back", cx, |s, w, cx| {
                s.reorder_selected_layers(SlZOrder::Back, w, cx)
            }))
            .when(selected_ids.len() >= 2, |r| {
                r.child(link("grp-sel", "Group", cx, |s, w, cx| {
                    s.group_selected_layers(false, w, cx)
                }))
            })
            .child(link("ungrp-sel", "Ungroup", cx, |s, w, cx| {
                s.group_selected_layers(true, w, cx)
            }))
            .child(link("dup-sel", "Dup", cx, |s, w, cx| {
                s.duplicate_selected_layers(w, cx)
            }))
            .child(link("del-sel", "Delete", cx, |s, w, cx| {
                s.delete_selected_layers(w, cx)
            }));
        arrange = arrange.child(align_row).child(z_row);
        panel = panel.child(arrange);

        // Single-selection live Geometry, Fill/Stroke/Radius, Typography, Auto-Layout & Constraints.
        let primary_id = selected_ids[0].clone();
        let Some(node) =
            find_node_by_id(array(&doc.json[page_key(p)][idx], elements(p)), &primary_id)
        else {
            return panel;
        };
        let f = geom(node, p);
        let x = num(f, "x").round() as i32;
        let y = num(f, "y").round() as i32;
        let w_val = num(f, "w").round() as i32;
        let h_val = num(f, "h").round() as i32;
        let rot = f["rot"]
            .as_f64()
            .or_else(|| node["rotation"].as_f64())
            .unwrap_or(0.)
            .round() as i32;
        let radius = node["radius"].as_f64().unwrap_or(0.).round() as i32;
        let opacity_pct = (node["opacity"].as_f64().unwrap_or(1.0) * 100.).round() as i32;
        let stroke_w = node["strokeWidth"].as_f64().unwrap_or(0.).round() as i32;

        // Geometry steppers.
        let geom_stepper = |field_key: &'static str, lbl: &'static str, val: i32, step: f32| {
            let id_dn = primary_id.clone();
            let id_up = primary_id.clone();
            row()
                .gap_1()
                .child(muted(lbl).w(px(28.)))
                .child(link((field_key, 0usize), "−", cx, move |s, w, cx| {
                    s.nudge_node_number(&id_dn, field_key, -step, w, cx)
                }))
                .child(div().w(px(42.)).text_center().child(val.to_string()))
                .child(link((field_key, 1usize), "+", cx, move |s, w, cx| {
                    s.nudge_node_number(&id_up, field_key, step, w, cx)
                }))
        };
        panel = panel.child(
            stack().gap_1().child(muted("GEOMETRY")).child(
                row()
                    .flex_wrap()
                    .gap_2()
                    .child(geom_stepper("x", "X", x, 8.))
                    .child(geom_stepper("y", "Y", y, 8.))
                    .child(geom_stepper("w", "W", w_val, 8.))
                    .child(geom_stepper("h", "H", h_val, 8.))
                    .child(geom_stepper("rot", "Rot", rot, 15.)),
            ),
        );

        // Inline text edit trigger when text-editable.
        if is_text_editable_node(p, node) {
            let id_edit = primary_id.clone();
            panel = panel.child(
                row().justify_between().child(muted("TEXT")).child(
                    link(
                        "prop-inline-text",
                        "Edit text on canvas",
                        cx,
                        move |s, w, cx| {
                            s.start_inline_text_edit(id_edit.clone(), w, cx);
                        },
                    )
                    .debug_selector(|| "studio-prop-edit-text".into())
                    .primary(),
                ),
            );
        }

        // Fill swatches + Opacity + Radius + Stroke width.
        let mut swatch_row = row().flex_wrap().gap_1();
        for (si, &(_sname, hex)) in SWATCHES.iter().enumerate() {
            let id_f = primary_id.clone();
            let color_u32 = parse_hex_rgb(hex).unwrap_or(0x7155cf);
            swatch_row = swatch_row.child(
                div()
                    .id(("fill-sw", si))
                    .size(px(20.))
                    .rounded(px(4.))
                    .bg(rgb(color_u32))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .cursor_pointer()
                    .on_click(cx.listener(move |s, _, w, cx| {
                        s.set_node_prop(&id_f, "fill", json!(hex), w, cx);
                    })),
            );
        }
        panel = panel.child(
            stack()
                .gap_1()
                .child(muted("APPEARANCE"))
                .child(swatch_row)
                .child(
                    row()
                        .flex_wrap()
                        .gap_2()
                        .child(geom_stepper("radius", "Rad", radius, 4.))
                        .child(geom_stepper("strokeWidth", "Str", stroke_w, 1.))
                        .child(muted(format!("Opacity {opacity_pct}%")))
                        .child({
                            let id_op = primary_id.clone();
                            link("op-dn", "−10%", cx, move |s, w, cx| {
                                s.nudge_node_number(&id_op, "opacity", -0.1, w, cx)
                            })
                        })
                        .child({
                            let id_op = primary_id.clone();
                            link("op-up", "+10%", cx, move |s, w, cx| {
                                s.nudge_node_number(&id_op, "opacity", 0.1, w, cx)
                            })
                        }),
                ),
        );

        // Design Auto-Layout & Constraints section.
        if p == Designs {
            let layout_dir = node["layout"].as_str().unwrap_or("none");
            let gap = node["gap"].as_f64().unwrap_or(0.).round() as i32;
            let pad = node["padding"].as_f64().unwrap_or(0.).round() as i32;
            let mut al_row = row().gap_1();
            for (li, (dir_val, dir_lbl)) in [("none", "None"), ("row", "Row"), ("col", "Col")]
                .into_iter()
                .enumerate()
            {
                let id_l = primary_id.clone();
                al_row = al_row.child(
                    link(("des-al", li), dir_lbl, cx, move |s, w, cx| {
                        let val = if dir_val == "none" {
                            Value::Null
                        } else {
                            json!(dir_val)
                        };
                        s.set_node_prop(&id_l, "layout", val, w, cx);
                    })
                    .when(layout_dir == dir_val, |b| b.primary()),
                );
            }
            let h_con = node["constraints"]["h"]
                .as_str()
                .unwrap_or("left")
                .to_owned();
            let v_con = node["constraints"]["v"]
                .as_str()
                .unwrap_or("top")
                .to_owned();
            let id_hc = primary_id.clone();
            let id_vc = primary_id.clone();
            panel = panel
                .child(
                    stack()
                        .gap_1()
                        .child(muted("AUTO-LAYOUT"))
                        .child(al_row)
                        .child(
                            row()
                                .gap_2()
                                .child(geom_stepper("gap", "Gap", gap, 4.))
                                .child(geom_stepper("padding", "Pad", pad, 4.)),
                        ),
                )
                .child(
                    stack().gap_1().child(muted("CONSTRAINTS")).child(
                        row()
                            .gap_2()
                            .child({
                                let h_lbl = format!("H: {h_con}");
                                link("con-h", h_lbl, cx, move |s, w, cx| {
                                    let next = match h_con.as_str() {
                                        "left" => "right",
                                        "right" => "stretch",
                                        "stretch" => "center",
                                        _ => "left",
                                    };
                                    s.set_node_constraint(&id_hc, "h", next, w, cx);
                                })
                            })
                            .child({
                                let v_lbl = format!("V: {v_con}");
                                link("con-v", v_lbl, cx, move |s, w, cx| {
                                    let next = match v_con.as_str() {
                                        "top" => "bottom",
                                        "bottom" => "stretch",
                                        "stretch" => "center",
                                        _ => "top",
                                    };
                                    s.set_node_constraint(&id_vc, "v", next, w, cx);
                                })
                            }),
                    ),
                );
        }

        panel
    }

    fn nudge_node_number(
        &mut self,
        node_id: &str,
        key: &'static str,
        delta: f32,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(doc) = self.hub.tools.pages.document.as_mut() else {
            return;
        };
        let p = doc.kind;
        let idx = doc.index;
        let mut updated = doc.json.clone();
        if let Some(items) = updated[page_key(p)][idx][elements(p)].as_array_mut()
            && let Some(node) = find_node_by_id_mut(items, node_id)
        {
            if node["locked"] == true {
                return;
            }
            match key {
                "x" | "y" | "w" | "h" | "rot" => {
                    let target = if p == Slides {
                        &mut node["frame"]
                    } else {
                        node
                    };
                    let field_name = if key == "rot" && p == Designs {
                        "rotation"
                    } else {
                        key
                    };
                    let cur = target[field_name].as_f64().unwrap_or(0.) as f32;
                    let min = if matches!(key, "w" | "h") {
                        16.
                    } else {
                        -4000.
                    };
                    target[field_name] = json!((cur + delta).clamp(min, 8000.).round());
                }
                "opacity" => {
                    let cur = node["opacity"].as_f64().unwrap_or(1.0) as f32;
                    let next = ((cur + delta) * 100.).round() / 100.;
                    node["opacity"] = json!(next.clamp(0.05, 1.0));
                }
                _ => {
                    let cur = node[key].as_f64().unwrap_or(0.) as f32;
                    node[key] = json!((cur + delta).clamp(0., 256.).round());
                }
            }
            doc.stage_structure(updated);
            self.schedule_document_autosave(w, cx);
            cx.notify();
        }
    }

    fn set_node_prop(
        &mut self,
        node_id: &str,
        key: &'static str,
        val: Value,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(doc) = self.hub.tools.pages.document.as_mut() else {
            return;
        };
        let p = doc.kind;
        let idx = doc.index;
        let mut updated = doc.json.clone();
        if let Some(items) = updated[page_key(p)][idx][elements(p)].as_array_mut()
            && let Some(node) = find_node_by_id_mut(items, node_id)
        {
            if node["locked"] == true {
                return;
            }
            if val.is_null() {
                if let Some(obj) = node.as_object_mut() {
                    obj.remove(key);
                }
            } else {
                node[key] = val;
            }
            doc.stage_structure(updated);
            self.schedule_document_autosave(w, cx);
            cx.notify();
        }
    }

    fn set_node_constraint(
        &mut self,
        node_id: &str,
        axis: &'static str,
        value: &'static str,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(doc) = self.hub.tools.pages.document.as_mut() else {
            return;
        };
        let p = doc.kind;
        let idx = doc.index;
        let mut updated = doc.json.clone();
        if let Some(items) = updated[page_key(p)][idx][elements(p)].as_array_mut()
            && let Some(node) = find_node_by_id_mut(items, node_id)
        {
            if !node["constraints"].is_object() {
                node["constraints"] = json!({"h": "left", "v": "top"});
            }
            node["constraints"][axis] = json!(value);
            doc.stage_structure(updated);
            self.schedule_document_autosave(w, cx);
            cx.notify();
        }
    }

    fn inspector_theme_tab(&self, doc: &DocumentView, cx: &Cx) -> Stateful<Div> {
        let mut panel = div()
            .id("studio-theme-scroll")
            .debug_selector(|| "studio-theme-panel".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_3()
            .gap_3();

        let themes = sl::sl_built_in_themes();
        let active_name = doc.json["theme"]["name"]
            .as_str()
            .or_else(|| doc.json["theme"].as_str())
            .unwrap_or("dark")
            .to_owned();

        let mut presets = row().flex_wrap().gap_1();
        for (i, tname) in sl::sl_theme_order().into_iter().enumerate() {
            let selected = active_name.eq_ignore_ascii_case(&tname);
            let t_cl = tname.clone();
            presets = presets.child(
                link(("theme-preset", i), tname, cx, move |s, w, cx| {
                    if let Some(d) = s.hub.tools.pages.document.as_mut()
                        && let Some(theme) = sl::sl_built_in_themes().get(&t_cl)
                    {
                        let mut updated = d.json.clone();
                        updated["theme"] = json!(theme);
                        d.stage_structure(updated);
                        s.schedule_document_autosave(w, cx);
                    }
                    cx.notify();
                })
                .when(selected, |b| b.primary()),
            );
        }
        panel = panel.child(stack().gap_1().child(muted("THEME PRESETS")).child(presets));

        // 7-color Theme Palette Editor.
        let mut color_rows = stack().gap_2().child(muted("7-COLOR PALETTE"));
        for (slot_i, &(slot_key, slot_label)) in THEME_COLOR_SLOTS.iter().enumerate() {
            let cur_hex = doc.json["theme"]["colors"][slot_key]
                .as_str()
                .unwrap_or("#7155cf")
                .to_owned();
            let cur_rgb = parse_hex_rgb(&cur_hex).unwrap_or(0x7155cf);
            let mut swatches = row().gap_1();
            for (sw_i, &(_, hex)) in SWATCHES.iter().take(6).enumerate() {
                let sw_rgb = parse_hex_rgb(hex).unwrap_or(0x7155cf);
                swatches = swatches.child(
                    div()
                        .id(("th-sw", slot_i * 16 + sw_i))
                        .size(px(15.))
                        .rounded(px(3.))
                        .bg(rgb(sw_rgb))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .cursor_pointer()
                        .on_click(cx.listener(move |s, _, w, cx| {
                            s.set_slide_theme_color(slot_key, hex, w, cx);
                        })),
                );
            }
            color_rows = color_rows.child(
                row()
                    .justify_between()
                    .child(
                        row()
                            .gap_1()
                            .child(
                                div()
                                    .size(px(14.))
                                    .rounded(px(3.))
                                    .bg(rgb(cur_rgb))
                                    .border_1()
                                    .border_color(rgb(BORDER)),
                            )
                            .child(div().text_size(px(12.)).child(slot_label)),
                    )
                    .child(swatches),
            );
        }
        panel = panel.child(color_rows);

        // Live `sl_contrast_issues` accessibility audit.
        if let Ok(deck) = sl::sl_parse_deck(doc.json.to_string()) {
            let issues = sl::sl_contrast_issues(deck.theme);
            let mut audit = stack()
                .gap_1()
                .debug_selector(|| "studio-contrast-audit".into())
                .child(muted(if issues.is_empty() {
                    "CONTRAST · WCAG AA PASS"
                } else {
                    "CONTRAST WARNINGS"
                }));
            if issues.is_empty() {
                audit = audit.child(chip("All theme pairs pass contrast", GREEN));
            } else {
                for issue in issues {
                    audit = audit.child(card().p_2().child(
                        div().text_xs().text_color(rgb(hig::ORANGE)).child(format!(
                            "{:?} on {:?}: {:.1}:1 (low contrast)",
                            issue.fg, issue.bg, issue.ratio
                        )),
                    ));
                }
            }
            panel = panel.child(audit);
        }
        let _ = themes;
        panel
    }

    fn set_slide_theme_color(
        &mut self,
        slot: &'static str,
        hex: &'static str,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(doc) = self.hub.tools.pages.document.as_mut() else {
            return;
        };
        let mut updated = doc.json.clone();
        if !updated["theme"].is_object() {
            let fallback = sl::sl_built_in_themes()
                .get("dark")
                .cloned()
                .map(|t| json!(t))
                .unwrap_or_else(|| json!({"name": "dark", "colors": {}}));
            updated["theme"] = fallback;
        }
        updated["theme"]["colors"][slot] = json!(hex);
        doc.stage_structure(updated);
        self.schedule_document_autosave(w, cx);
        cx.notify();
    }

    fn inspector_prototype_tab(&self, doc: &DocumentView, cx: &Cx) -> Stateful<Div> {
        let design_str = doc.json.to_string();
        let screens = ds::ds_prototype_screens(design_str.clone());
        let links = array(&doc.json, "links");
        let selected_id = doc.canvas.primary_id(&doc.json, doc.kind, doc.index);

        let mut panel = div()
            .id("studio-proto-scroll")
            .debug_selector(|| "studio-prototype-panel".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_3()
            .gap_3()
            .child(
                row().justify_between().child(label("Prototype")).child(
                    link("proto-play", "▶ Play", cx, |s, w, cx| {
                        if let Some(d) = s.hub.tools.pages.document.as_mut() {
                            w.focus(&s.focus, cx);
                            d.presenting = true;
                            d.canvas.playback = None;
                            s.prototype_go("restart", cx);
                        }
                        cx.notify();
                    })
                    .primary(),
                ),
            );

        // Screens summary.
        let mut screen_list = stack()
            .gap_1()
            .child(muted(format!("SCREENS ({})", screens.len())));
        for (i, sc) in screens.iter().enumerate() {
            let sc_id = sc.id.clone();
            screen_list = screen_list.child(
                row()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(12.))
                            .truncate()
                            .child(format!("{} · {}", sc.page_name, sc.name)),
                    )
                    .child(link(("proto-sel-sc", i), "Select", cx, move |s, _, cx| {
                        if let Some(d) = s.hub.tools.pages.document.as_mut() {
                            d.canvas
                                .select_single(sc_id.clone(), &d.json, d.kind, d.index);
                        }
                        cx.notify();
                    })),
            );
        }
        panel = panel.child(screen_list);

        // Add wire from selected node.
        if let Some(from_id) = selected_id {
            let from_cl = from_id.clone();
            panel = panel.child(
                link(
                    "proto-add-wire",
                    format!("+ Add Interaction from {from_id}"),
                    cx,
                    move |s, w, cx| {
                        if let Some(d) = s.hub.tools.pages.document.as_mut()
                            && let Some(res) =
                                ds::ds_prototype_add_link(d.json.to_string(), from_cl.clone())
                            && let Ok(parsed) = serde_json::from_str::<Value>(&res.design_json)
                        {
                            d.stage_structure(parsed);
                            s.schedule_document_autosave(w, cx);
                        }
                        cx.notify();
                    },
                )
                .debug_selector(|| "studio-proto-add-wire".into())
                .primary(),
            );
        } else {
            panel = panel.child(muted("Select a layer to add a prototype interaction."));
        }

        // Interactive wire cards.
        let mut wire_list = stack()
            .gap_2()
            .child(muted(format!("INTERACTIONS ({})", links.len())));
        for (i, wire) in links.iter().enumerate() {
            let from = string(wire, "from");
            let to = string(wire, "to");
            let trig = field(wire, "trigger").to_owned();
            let trans = field(wire, "transition").to_owned();
            wire_list = wire_list.child(
                card()
                    .p_2()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("{from} → {to}")),
                    )
                    .child(
                        row()
                            .flex_wrap()
                            .gap_1()
                            .child(link(
                                ("wire-trig", i),
                                format!("Trigger: {trig}"),
                                cx,
                                move |s, w, cx| {
                                    let next = match trig.as_str() {
                                        "click" => "hover",
                                        "hover" => "after-delay",
                                        _ => "click",
                                    };
                                    s.update_prototype_wire(i, "trigger", next, w, cx);
                                },
                            ))
                            .child(link(
                                ("wire-trans", i),
                                format!("Anim: {trans}"),
                                cx,
                                move |s, w, cx| {
                                    let next = match trans.as_str() {
                                        "instant" => "dissolve",
                                        "dissolve" => "slide-left",
                                        "slide-left" => "smart-animate",
                                        _ => "instant",
                                    };
                                    s.update_prototype_wire(i, "transition", next, w, cx);
                                },
                            ))
                            .child(link(("wire-rm", i), "Remove", cx, move |s, w, cx| {
                                s.remove_prototype_wire(i, w, cx);
                            })),
                    ),
            );
        }
        panel.child(wire_list)
    }

    fn update_prototype_wire(
        &mut self,
        index: usize,
        field_key: &'static str,
        val: &'static str,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(doc) = self.hub.tools.pages.document.as_mut() else {
            return;
        };
        let mut updated = doc.json.clone();
        if let Some(link_obj) = updated["links"].get_mut(index) {
            link_obj[field_key] = json!(val);
            doc.stage_structure(updated);
            self.schedule_document_autosave(w, cx);
            cx.notify();
        }
    }

    fn remove_prototype_wire(&mut self, index: usize, w: &mut Window, cx: &mut Cx) {
        let Some(doc) = self.hub.tools.pages.document.as_mut() else {
            return;
        };
        let mut updated = doc.json.clone();
        if let Some(arr) = updated["links"].as_array_mut()
            && index < arr.len()
        {
            arr.remove(index);
            doc.stage_structure(updated);
            self.schedule_document_autosave(w, cx);
            cx.notify();
        }
    }

    fn inspector_code_tab(&self, doc: &DocumentView, cx: &Cx) -> Stateful<Div> {
        let target = doc.canvas.inspect_target;
        let mut panel = div()
            .id("studio-inspect-scroll")
            .debug_selector(|| "studio-inspect-panel".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_3()
            .gap_3();

        let mut target_bar = row().gap_1();
        for (i, t) in [
            InspectCodeTarget::Css,
            InspectCodeTarget::Tailwind,
            InspectCodeTarget::React,
        ]
        .into_iter()
        .enumerate()
        {
            target_bar = target_bar.child(
                tab(("inspect-tgt", i), t.label(), target == t)
                    .debug_selector(move || format!("studio-inspect-{}", t.as_str()))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if let Some(d) = s.hub.tools.pages.document.as_mut() {
                            d.canvas.inspect_target = t;
                        }
                        cx.notify();
                    })),
            );
        }
        panel = panel.child(target_bar);

        let Some(node_id) = doc.canvas.primary_id(&doc.json, doc.kind, doc.index) else {
            return panel.child(muted(
                "Select any Design node to inspect CSS, Tailwind, or React code.",
            ));
        };
        let Some(node) =
            find_node_by_id(array(&doc.json["pages"][doc.index], "children"), &node_id)
        else {
            return panel.child(muted("Selected node is not on the current page."));
        };
        let (bx, by, bw, bh) = doc.canvas.world_boxes.get(&node_id).copied().unwrap_or((
            num(node, "x"),
            num(node, "y"),
            num(node, "w"),
            num(node, "h"),
        ));
        let code = ds::ds_inspect_generate_code(
            doc.json.to_string(),
            node.to_string(),
            ds::DsBox {
                x: f64::from(bx),
                y: f64::from(by),
                w: f64::from(bw),
                h: f64::from(bh),
            },
            target.as_str().into(),
        )
        .unwrap_or_else(|e| format!("/* Could not generate code: {e:?} */"));
        let copy_code = code.clone();

        panel
            .child(
                row()
                    .justify_between()
                    .child(label(format!("{} · {}", field(node, "type"), node_id)))
                    .child(link("inspect-copy", "Copy", cx, move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copy_code.clone()));
                    })),
            )
            .child(
                div()
                    .debug_selector(|| "studio-inspect-code".into())
                    .p_2()
                    .rounded(px(8.))
                    .bg(rgb(BG))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .font_family("Menlo")
                    .text_xs()
                    .child(code),
            )
    }

    pub(super) fn load_slide_review_baseline(&mut self, w: &mut Window, cx: &mut Cx) {
        let Some(d) = self.hub.tools.pages.document.as_ref() else {
            return;
        };
        if d.kind != Slides || d.seq <= 1 {
            return;
        }
        let meta = self.meta(Slides);
        let reviewed = n(meta, "reviewed_seq").max(1);
        if d.canvas
            .slide_review_base
            .as_ref()
            .is_some_and(|(seq, _)| *seq == reviewed)
        {
            return;
        }
        let Some(vpath) = version_path(Slides, meta) else {
            return;
        };
        self.request(
            Method::GET,
            format!("/api/v1/{vpath}?seq={reviewed}"),
            None,
            w,
            cx,
            move |s, res, _, cx| {
                if let Ok(val) = res
                    && let Some(body) = val["body"].as_str()
                    && let Some(d) = s.hub.tools.pages.document.as_mut()
                {
                    d.canvas.slide_review_base = Some((reviewed, body.to_owned()));
                    cx.notify();
                }
            },
        );
    }

    pub(super) fn review_canvas_badges(&self, doc: &DocumentView) -> Vec<(usize, f32, f32, u32)> {
        if doc.kind == Designs {
            let proposals = self.hub.rows("Proposals", "proposals");
            let active = doc
                .canvas
                .review_proposal_id
                .as_deref()
                .and_then(|pid| proposals.iter().find(|p| field(p, "id") == pid))
                .or_else(|| proposals.iter().find(|p| p["status"] == "pending"));
            let Some(prop) = active else {
                return Vec::new();
            };
            let page_id = field(&doc.json["pages"][doc.index], "id");
            let deps = ds::ds_review_dependencies(prop["ops"].to_string());
            let Ok(changes) =
                ds::ds_review_classify(doc.json.to_string(), prop["ops"].to_string(), Some(deps))
            else {
                return Vec::new();
            };
            let mut badges = Vec::new();
            for (i, ch) in changes.into_iter().enumerate() {
                if ch.page.as_deref().is_some_and(|pg| pg != page_id) {
                    continue;
                }
                if let Some(b) = ch.box_rect {
                    let color = match ch.kind.as_str() {
                        "added" => GREEN,
                        "removed" => RED,
                        _ => hig::ORANGE,
                    };
                    badges.push((i + 1, b.x as f32, b.y as f32, color));
                }
            }
            return badges;
        }
        // Slides review overlay badges for changes on the active slide.
        let Some((_, base_body)) = &doc.canvas.slide_review_base else {
            return Vec::new();
        };
        let (Ok(before), Ok(head)) = (
            sl::sl_parse_deck(base_body.clone()),
            sl::sl_parse_deck(doc.json.to_string()),
        ) else {
            return Vec::new();
        };
        let active_slide_id = doc.json["slides"]
            .get(doc.index)
            .and_then(|s| s["id"].as_str())
            .unwrap_or("");
        let mut badges = Vec::new();
        for (i, ch) in sl::sl_deck_changes(before, head).into_iter().enumerate() {
            if ch.slide_id.as_deref() == Some(active_slide_id) {
                let color = match ch.kind {
                    sl::SlReviewChangeKind::Added => GREEN,
                    sl::SlReviewChangeKind::Removed => RED,
                    sl::SlReviewChangeKind::Modified
                    | sl::SlReviewChangeKind::Moved
                    | sl::SlReviewChangeKind::Theme => hig::ORANGE,
                };
                badges.push((i + 1, 24. + (i as f32 * 36.), 24., color));
            }
        }
        badges
    }

    pub(super) fn review_preview_image(&self, doc: &DocumentView) -> Option<Arc<RenderImage>> {
        if doc.canvas.inspector_tab != InspectorTab::Review
            || doc.canvas.review_mode == ReviewViewMode::Overlay
        {
            return None;
        }
        if doc.kind == Designs {
            let proposals = self.hub.rows("Proposals", "proposals");
            let active = doc
                .canvas
                .review_proposal_id
                .as_deref()
                .and_then(|pid| proposals.iter().find(|p| field(p, "id") == pid))
                .or_else(|| proposals.iter().find(|p| p["status"] == "pending"))?;
            if doc.canvas.review_mode == ReviewViewMode::Before {
                return doc.image.clone();
            }
            // After mode: apply currently accepted ops.
            let ops_len = array(active, "ops").len();
            let keep: Vec<i32> = (0..ops_len as i32)
                .filter(|idx| {
                    doc.canvas
                        .review_decisions
                        .get(idx)
                        .is_none_or(|d| d.state != "rejected")
                })
                .collect();
            let after_str = ds::ds_review_apply_ops(
                doc.json.to_string(),
                active["ops"].to_string(),
                Some(keep),
            )
            .ok()?;
            let after_val: Value = serde_json::from_str(&after_str).ok()?;
            let pixels = artwork::preview(Designs, &after_val, doc.index, &doc.images)?;
            return Some(Arc::new(RenderImage::new(vec![image::Frame::new(pixels)])));
        }
        if doc.kind == Slides && doc.canvas.review_mode == ReviewViewMode::Before {
            let (_, base_body) = doc.canvas.slide_review_base.as_ref()?;
            let before_val: Value = serde_json::from_str(base_body).ok()?;
            let pixels = artwork::preview(Slides, &before_val, doc.index, &doc.images)?;
            return Some(Arc::new(RenderImage::new(vec![image::Frame::new(pixels)])));
        }
        None
    }

    fn inspector_review_tab(&self, doc: &DocumentView, cx: &Cx) -> Stateful<Div> {
        let p = doc.kind;
        let mode = doc.canvas.review_mode;
        let mut mode_bar = row().gap_1();
        for (i, m) in [
            ReviewViewMode::Overlay,
            ReviewViewMode::After,
            ReviewViewMode::Before,
        ]
        .into_iter()
        .enumerate()
        {
            mode_bar = mode_bar.child(
                tab(("rev-mode", i), m.label(), mode == m)
                    .debug_selector(move || format!("studio-review-mode-{}", m.label()))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if let Some(d) = s.hub.tools.pages.document.as_mut() {
                            d.canvas.review_mode = m;
                        }
                        cx.notify();
                    })),
            );
        }

        let mut panel = div()
            .id("studio-review-scroll")
            .debug_selector(|| "studio-review-panel".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_3()
            .gap_3()
            .child(mode_bar);

        if p == Designs {
            let proposals: Vec<Value> = self
                .hub
                .rows("Proposals", "proposals")
                .iter()
                .filter(|pr| valid(field(pr, "id")) && pr["status"] == "pending")
                .cloned()
                .collect();
            if proposals.is_empty() {
                return panel.child(muted("No pending design proposals to review."));
            }
            let active = doc
                .canvas
                .review_proposal_id
                .as_deref()
                .and_then(|pid| proposals.iter().find(|pr| field(pr, "id") == pid))
                .unwrap_or(&proposals[0])
                .clone();
            let prop_id = string(&active, "id");
            let ops_json = active["ops"].to_string();
            let deps = ds::ds_review_dependencies(ops_json.clone());
            let changes =
                ds::ds_review_classify(doc.json.to_string(), ops_json.clone(), Some(deps.clone()))
                    .unwrap_or_default();

            let prop_for_sheet = active.clone();
            panel = panel.child(
                row()
                    .justify_between()
                    .child(label(string(&active, "summary")))
                    .child(link(
                        "rev-detail-sheet",
                        "Details…",
                        cx,
                        move |s, w, cx| s.review_proposal(prop_for_sheet.clone(), w, cx),
                    )),
            );
            let accept_all_ops = changes.len();
            let prop_id_apply = prop_id.clone();
            let doc_id = doc.id.clone();
            panel = panel.child(
                row()
                    .gap_1()
                    .child(link("rev-acc-all", "Accept All", cx, move |s, _, cx| {
                        if let Some(d) = s.hub.tools.pages.document.as_mut() {
                            for i in 0..accept_all_ops as i32 {
                                d.canvas.review_decisions.insert(
                                    i,
                                    ds::DsOpDecision {
                                        state: "accepted".into(),
                                        reason: None,
                                    },
                                );
                            }
                        }
                        cx.notify();
                    }))
                    .child(link("rev-rej-all", "Reject All", cx, move |s, _, cx| {
                        if let Some(d) = s.hub.tools.pages.document.as_mut() {
                            for i in 0..accept_all_ops as i32 {
                                d.canvas.review_decisions.insert(
                                    i,
                                    ds::DsOpDecision {
                                        state: "rejected".into(),
                                        reason: None,
                                    },
                                );
                            }
                        }
                        cx.notify();
                    }))
                    .child(
                        link("rev-submit", "Apply", cx, move |s, w, cx| {
                            let decisions: Vec<Value> = {
                                let Some(d) = s.hub.tools.pages.document.as_ref() else {
                                    return;
                                };
                                (0..accept_all_ops as i32)
                                    .map(|i| {
                                        let state = d
                                            .canvas
                                            .review_decisions
                                            .get(&i)
                                            .map(|dec| dec.state.as_str())
                                            .unwrap_or("accepted");
                                        json!({"i": i, "state": state, "reason": ""})
                                    })
                                    .collect()
                            };
                            s.hub_write(
                                Method::POST,
                                format!("designs/{doc_id}/proposals/{prop_id_apply}/resolve"),
                                Some(json!({"decisions": decisions})),
                                w,
                                cx,
                            );
                        })
                        .debug_selector(|| "studio-review-apply".into())
                        .primary(),
                    ),
            );

            for (i, ch) in changes.iter().enumerate() {
                let op_idx = ch.id;
                let state = doc
                    .canvas
                    .review_decisions
                    .get(&op_idx)
                    .map(|d| d.state.as_str())
                    .unwrap_or("accepted");
                let deps_a = deps.clone();
                let deps_r = deps.clone();
                let kind_color = match ch.kind.as_str() {
                    "added" => GREEN,
                    "removed" => RED,
                    _ => hig::ORANGE,
                };
                panel = panel.child(
                    card()
                        .p_2()
                        .gap_1()
                        .child(
                            row()
                                .gap_1()
                                .child(chip(format!("#{} {}", i + 1, ch.kind), kind_color))
                                .child(
                                    div()
                                        .flex_1()
                                        .truncate()
                                        .text_size(px(12.))
                                        .child(ch.title.clone()),
                                ),
                        )
                        .when(!ch.why.is_empty(), |c| c.child(muted(ch.why.clone())))
                        .child(
                            row()
                                .gap_1()
                                .child(
                                    link(("rev-op-acc", i), "Accept", cx, move |s, _, cx| {
                                        if let Some(d) = s.hub.tools.pages.document.as_mut() {
                                            d.canvas.review_decisions = ds::ds_review_decide(
                                                deps_a.clone(),
                                                d.canvas.review_decisions.clone(),
                                                op_idx,
                                                "accepted".into(),
                                                None,
                                            );
                                        }
                                        cx.notify();
                                    })
                                    .when(state == "accepted", |b| b.primary()),
                                )
                                .child(
                                    link(("rev-op-rej", i), "Reject", cx, move |s, _, cx| {
                                        if let Some(d) = s.hub.tools.pages.document.as_mut() {
                                            d.canvas.review_decisions = ds::ds_review_decide(
                                                deps_r.clone(),
                                                d.canvas.review_decisions.clone(),
                                                op_idx,
                                                "rejected".into(),
                                                None,
                                            );
                                        }
                                        cx.notify();
                                    })
                                    .when(state == "rejected", |b| b.primary()),
                                ),
                        ),
                );
            }
            return panel;
        }

        // Slides Review tab (diff against `reviewed_seq` baseline).
        let Some((base_seq, base_body)) = doc.canvas.slide_review_base.clone() else {
            return panel
                .child(muted(
                    "Compare current deck against the last reviewed revision.",
                ))
                .child(link("sl-rev-load", "Load baseline diff", cx, |s, w, cx| {
                    s.load_slide_review_baseline(w, cx)
                }));
        };
        let (Ok(before), Ok(head)) = (
            sl::sl_parse_deck(base_body),
            sl::sl_parse_deck(doc.json.to_string()),
        ) else {
            return panel.child(muted("Could not parse slide deck revisions."));
        };
        let changes = sl::sl_deck_changes(before.clone(), head.clone());
        panel = panel.child(label(format!(
            "v{base_seq} → v{} ({} changes)",
            doc.seq,
            changes.len()
        )));
        if changes.is_empty() {
            return panel.child(muted("No differences from baseline."));
        }
        let before_apply = before.clone();
        let head_apply = head.clone();
        let changes_apply = changes.clone();
        let doc_id = doc.id.clone();
        let doc_seq = doc.seq;
        panel = panel.child(
            row()
                .gap_1()
                .child(
                    link("sl-rev-apply", "Apply Choices", cx, move |s, w, cx| {
                        let Some(d) = s.hub.tools.pages.document.as_mut() else {
                            return;
                        };
                        let decisions: Vec<SlReviewDecisionEntry> = changes_apply
                            .iter()
                            .map(|c| {
                                let accepted = d
                                    .canvas
                                    .slide_review_decisions
                                    .get(&c.id_raw)
                                    .copied()
                                    .unwrap_or(true);
                                SlReviewDecisionEntry {
                                    id: c.id_raw,
                                    decision: if accepted {
                                        SlReviewDecision::Accept
                                    } else {
                                        SlReviewDecision::Reject
                                    },
                                }
                            })
                            .collect();
                        let resolved = sl::sl_resolve_deck(
                            before_apply.clone(),
                            head_apply.clone(),
                            changes_apply.clone(),
                            decisions,
                        );
                        if let Ok(encoded) = sl::sl_encode_deck(resolved)
                            && let Ok(parsed) = serde_json::from_str::<Value>(&encoded)
                        {
                            d.stage_structure(parsed);
                            s.schedule_document_autosave(w, cx);
                        }
                        cx.notify();
                    })
                    .primary(),
                )
                .child(link("sl-rev-mark", "Mark Reviewed", cx, move |s, w, cx| {
                    s.hub_write(
                        Method::POST,
                        format!("docs/{doc_id}/reviewed"),
                        Some(json!({"seq": doc_seq})),
                        w,
                        cx,
                    );
                })),
        );
        for (i, ch) in changes.iter().enumerate() {
            let cid = ch.id_raw;
            let accepted = doc
                .canvas
                .slide_review_decisions
                .get(&cid)
                .copied()
                .unwrap_or(true);
            panel = panel.child(
                card()
                    .p_2()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("#{} {}", i + 1, ch.title)),
                    )
                    .when(!ch.details.is_empty(), |c| {
                        c.child(muted(ch.details.join(" · ")))
                    })
                    .child(
                        row()
                            .gap_1()
                            .child(
                                link(("sl-ch-acc", i), "Keep", cx, move |s, _, cx| {
                                    if let Some(d) = s.hub.tools.pages.document.as_mut() {
                                        d.canvas.slide_review_decisions.insert(cid, true);
                                    }
                                    cx.notify();
                                })
                                .when(accepted, |b| b.primary()),
                            )
                            .child(
                                link(("sl-ch-rej", i), "Revert", cx, move |s, _, cx| {
                                    if let Some(d) = s.hub.tools.pages.document.as_mut() {
                                        d.canvas.slide_review_decisions.insert(cid, false);
                                    }
                                    cx.notify();
                                })
                                .when(!accepted, |b| b.primary()),
                            ),
                    ),
            );
        }
        panel
    }
}
