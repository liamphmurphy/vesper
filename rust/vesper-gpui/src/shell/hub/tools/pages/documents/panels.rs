use super::manipulation::{
    CanvasTool, InspectCodeTarget, InspectorTab, ReviewViewMode, find_node_by_id,
    find_node_by_id_mut, is_text_editable_node, node_plain_text, num,
};
use super::*;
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
            .ghost()
            .small()
            .label("Tools")
            .icon(Icon::new(Glyph::Wrench).size(px(13.)))
            .tooltip("Document tools & actions")
            .accessibility_label("Document tools")
            .dropdown_menu_with_anchor(Anchor::TopLeft, move |mut menu, _, _| {
                type Tool = fn(&mut Workspace, &mut Window, &mut Cx);
                let tools: [(&str, Tool); 3] = [
                    ("Document tools…", Self::scene_tools),
                    ("Interactions…", Self::prototype_links),
                    ("Organize…", Self::organize_design),
                ];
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
                    .tooltip("Back to all designs"),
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
                        d.canvas.inline_edit = None;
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
                    link("studio-rail", "Layers", cx, |s, w, cx| {
                        if s.sidebar_overlays(f32::from(w.viewport_size().width)) {
                            s.overlay_sidebar ^= true;
                        } else {
                            s.sidebar_open ^= true;
                        }
                        cx.notify();
                    })
                    .tooltip("Toggle pages & layers sidebar")
                    .when(self.overlay_sidebar, |v| {
                        v.bg(rgb(hig::SELECTED))
                            .border_1()
                            .border_color(rgb(BORDER))
                            .text_color(rgb(TEXT))
                            .font_weight(FontWeight::SEMIBOLD)
                    }),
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
                        |v| {
                            v.bg(rgb(hig::SELECTED))
                                .border_1()
                                .border_color(rgb(BORDER))
                                .text_color(rgb(TEXT))
                                .font_weight(FontWeight::SEMIBOLD)
                        },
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
        {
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
                        .when(is_active, |b| {
                            b.bg(rgb(hig::SELECTED))
                                .border_1()
                                .border_color(rgb(BORDER))
                                .text_color(rgb(BLUE))
                        })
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
                .when(doc.canvas.snap, |b| {
                    b.bg(rgb(hig::SELECTED))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .text_color(rgb(TEXT))
                        .font_weight(FontWeight::SEMIBOLD)
                }),
            );

        stack()
            .flex_shrink_0()
            .child(heading)
            .child(top.child(zoom_bar))
    }

    pub(in crate::shell::hub) fn studio_sidebar(&self, cx: &Cx) -> Option<Stateful<Div>> {
        let Some(Route::Page(p @ Designs)) = self.route() else {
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
        let pages = array(&doc.json, "pages");
        let idx = doc.index.min(pages.len().saturating_sub(1));

        let back_row = div()
            .flex_shrink_0()
            .pb_1()
            .mb_1()
            .border_b_1()
            .border_color(rgb(hig::LINE))
            .child(
                side_item("studio-back-all", "All designs", false)
                    .icon(hig::icon(Glyph::ChevronLeft, MUTED, 14.))
                    .on_click(cx.listener(move |s, _, w, cx| s.open_page(p, "", w, cx))),
            );

        let rail = div()
            .id("studio-left-pane")
            .debug_selector(|| "studio-left-pane".into())
            .flex()
            .flex_col()
            .w_full()
            .flex_1()
            .min_h_0()
            .child(back_row);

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
                    let pt = node_plain_text(item);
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
                .tab_index(0)
                .role(Role::Button)
                .aria_label(format!("Layer {label_txt}"))
                .focus(|v| v.border_2().border_color(rgb(BLUE)))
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
                                .toggle_selection(id_click.clone(), &d.json, d.index);
                        } else {
                            d.canvas.select_single(id_click.clone(), &d.json, d.index);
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
                        .tab_index(0)
                        .role(Role::Button)
                        .aria_label(if collapsed {
                            "Expand layer children"
                        } else {
                            "Collapse layer children"
                        })
                        .focus(|v| v.border_2().border_color(rgb(BLUE)))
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
                        .tab_index(0)
                        .role(Role::Button)
                        .aria_label(if hidden { "Show layer" } else { "Hide layer" })
                        .focus(|v| v.border_2().border_color(rgb(BLUE)))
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
                        .tab_index(0)
                        .role(Role::Button)
                        .aria_label(if locked { "Unlock layer" } else { "Lock layer" })
                        .focus(|v| v.border_2().border_color(rgb(BLUE)))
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
        if let Some(items) = updated["pages"][idx]["children"].as_array_mut()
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

    pub(super) fn studio_right_inspector(&self, doc: &DocumentView, cx: &mut Cx) -> Stateful<Div> {
        let active_tab = if self.doc_inspector_open {
            InspectorTab::Chat
        } else {
            doc.canvas.inspector_tab
        };

        let tabs: &[(&str, InspectorTab)] = &[
            ("Properties", InspectorTab::Properties),
            ("Prototype", InspectorTab::Prototype),
            ("Inspect", InspectorTab::Inspect),
            ("Review", InspectorTab::Review),
            ("Chat", InspectorTab::Chat),
        ];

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
                        }
                        cx.notify();
                    })),
            );
        }

        let body = match active_tab {
            InspectorTab::Chat => self.render_dock_chat(false, cx).into_any_element(),
            InspectorTab::Properties => self.inspector_properties_tab(doc, cx).into_any_element(),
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
        let selected_ids = doc.canvas.effective_selected_ids(&doc.json, idx);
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
            return panel;
        }

        // Arrange / Group / Z-Order bar whenever 1+ layers are selected.
        let mut arrange = stack()
            .gap_1()
            .child(muted(format!("ARRANGE ({} SELECTED)", selected_ids.len())));
        let mut align_row = row().flex_wrap().gap_1();
        for (aid, alabel, aop) in [
            ("al-l", "L", ar::ArAlignOp::Left),
            ("al-c", "C", ar::ArAlignOp::Center),
            ("al-r", "R", ar::ArAlignOp::Right),
            ("al-t", "T", ar::ArAlignOp::Top),
            ("al-m", "M", ar::ArAlignOp::Middle),
            ("al-b", "B", ar::ArAlignOp::Bottom),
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
                s.reorder_selected_layers(ar::ArZOrder::Front, w, cx)
            }))
            .child(link("z-back", "Back", cx, |s, w, cx| {
                s.reorder_selected_layers(ar::ArZOrder::Back, w, cx)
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
        let Some(node) = find_node_by_id(array(&doc.json["pages"][idx], "children"), &primary_id)
        else {
            return panel;
        };
        let f = node;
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
        if is_text_editable_node(node) {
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
                    .when(layout_dir == dir_val, |b| {
                        b.bg(rgb(hig::SELECTED))
                            .border_1()
                            .border_color(rgb(BORDER))
                            .text_color(rgb(TEXT))
                            .font_weight(FontWeight::SEMIBOLD)
                    }),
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
        if let Some(items) = updated["pages"][idx]["children"].as_array_mut()
            && let Some(node) = find_node_by_id_mut(items, node_id)
        {
            if node["locked"] == true {
                return;
            }
            match key {
                "x" | "y" | "w" | "h" | "rot" => {
                    let target = node;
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
        let idx = doc.index;
        let mut updated = doc.json.clone();
        if let Some(items) = updated["pages"][idx]["children"].as_array_mut()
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
        let idx = doc.index;
        let mut updated = doc.json.clone();
        if let Some(items) = updated["pages"][idx]["children"].as_array_mut()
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

    fn inspector_prototype_tab(&self, doc: &DocumentView, cx: &Cx) -> Stateful<Div> {
        let design_str = doc.json.to_string();
        let screens = ds::ds_prototype_screens(design_str.clone());
        let links = array(&doc.json, "links");
        let selected_id = doc.canvas.primary_id(&doc.json, doc.index);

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
                            d.canvas.select_single(sc_id.clone(), &d.json, d.index);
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

        let Some(node_id) = doc.canvas.primary_id(&doc.json, doc.index) else {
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
        Vec::new()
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
                                    .when(
                                        state == "accepted",
                                        |b| {
                                            b.bg(rgb(hig::POSITIVE))
                                                .border_1()
                                                .border_color(rgb(GREEN).opacity(0.4))
                                                .text_color(rgb(GREEN))
                                                .font_weight(FontWeight::SEMIBOLD)
                                        },
                                    ),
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
                                    .when(
                                        state == "rejected",
                                        |b| {
                                            b.bg(rgb(hig::NEGATIVE))
                                                .border_1()
                                                .border_color(rgb(RED).opacity(0.4))
                                                .text_color(rgb(RED))
                                                .font_weight(FontWeight::SEMIBOLD)
                                        },
                                    ),
                                ),
                        ),
                );
            }
            return panel;
        }

        panel
    }
}
