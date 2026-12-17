use super::*;
use crate::shell::hub::{Destination as HubDest, Route};
use std::{cell::RefCell, rc::Rc};

#[gpui::test]
fn slides_studio_three_pane_thumbnails_shapes_inline_text_theme_and_presenter(
    cx: &mut gpui::TestAppContext,
) {
    use gpui::{AppContext, VisualTestContext};

    cx.update(gpui_component::init);
    let mut deck = sample(Slides);
    append_page(Slides, &mut deck).unwrap();
    deck["slides"][0]["notes"] = json!("Opening hook for keynote.");
    deck["slides"][1]["notes"] = json!("Second slide talking points.");
    let deck_str = deck.to_string();

    let mut view = None;
    let handle = cx.open_window(size(px(1440.), px(900.)), |w, cx| {
        let deck_cl = deck_str.clone();
        let client = crate::live::documents_fixture(
            cx,
            move |method, path, _body| match (method, path) {
                (Method::GET, "/api/v1/slides") => json!({
                    "decks": [{"id": "deck-s1", "title": "Keynote", "chat_id": "chat-s1"}]
                }),
                (Method::GET, "/api/v1/slides/deck-s1")
                | (Method::GET, "/api/v1/canvases/deck-s1") => json!({
                    "id": "deck-s1",
                    "title": "Keynote",
                    "chat_id": "chat-s1",
                    "kind": "deck",
                    "seq": 1
                }),
                (Method::GET, "/api/v1/chats/chat-s1/canvases/deck-s1") => json!({
                    "id": "deck-s1",
                    "title": "Keynote",
                    "chat_id": "chat-s1",
                    "kind": "deck",
                    "seq": 1,
                    "body": deck_cl.clone(),
                    "versions": [{"seq": 1}]
                }),
                (Method::GET, "/api/v1/chats/chat-s1/canvases/deck-s1/versions") => json!({
                    "id": "deck-s1",
                    "seq": 1,
                    "body": deck_cl.clone(),
                    "versions": [{"seq": 1}]
                }),
                _ => json!({"chats": [], "messages": [], "has_more": false}),
            },
            |_| Vec::new(),
        );
        let ws = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.hub.appearance.still = true;
            ws.client = Some(client);
            ws
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let view = view.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();

    ui.update(|w, cx| view.update(cx, |ws, cx| ws.hub_open("/slides/deck-s1", w, cx)));
    ui.run_until_parked();

    // 1. 3-Pane Studio renders visual slide thumbnails, pan/zoom artboard, and Properties inspector.
    assert!(ui.debug_bounds("studio-3pane").is_some());
    assert!(ui.debug_bounds("slide-thumb-strip").is_some());
    assert!(ui.debug_bounds("slide-thumb-0").is_some());
    assert!(ui.debug_bounds("slide-thumb-1").is_some());
    assert!(ui.debug_bounds("studio-artboard").is_some());
    assert!(ui.debug_bounds("studio-props-panel").is_some());

    // 2. Open the 21-shape picker palette and verify it renders.
    let shapes_btn = ui
        .debug_bounds("studio-shapes-toggle")
        .expect("Shapes dropdown toggle");
    ui.simulate_click(shapes_btn.center(), Default::default());
    ui.run_until_parked();
    assert!(ui.debug_bounds("studio-shapes-palette").is_some());

    // 3. Select first text element -> verify all 8 resize handles render -> open inline text editor and commit.
    let first_el_id = ui.read(|cx| {
        let s = view.read(cx);
        let d = s.hub.tools.pages.document.as_ref().unwrap();
        d.json["slides"][0]["elements"][0]["id"]
            .as_str()
            .unwrap()
            .to_owned()
    });
    ui.update(|_w, cx| {
        view.update(cx, |ws, cx| {
            let d = ws.hub.tools.pages.document.as_mut().unwrap();
            d.canvas
                .select_single(first_el_id.clone(), &d.json, Slides, 0);
            cx.notify();
        })
    });
    ui.run_until_parked();
    for handle in manipulation::Handle8::ALL {
        assert!(
            ui.debug_bounds(handle.id()).is_some(),
            "missing resize handle {}",
            handle.id()
        );
    }

    let edit_text_btn = ui
        .debug_bounds("studio-prop-edit-text")
        .expect("Inline text edit button");
    ui.simulate_click(edit_text_btn.center(), Default::default());
    ui.run_until_parked();
    assert!(ui.debug_bounds("studio-inline-text").is_some());

    ui.update(|w, cx| {
        view.update(cx, |ws, cx| {
            let ed = ws
                .hub
                .tools
                .pages
                .document
                .as_ref()
                .unwrap()
                .canvas
                .inline_edit
                .as_ref()
                .unwrap()
                .editor
                .clone();
            ed.update(cx, |s, cx| s.set_value("Updated Keynote Title", w, cx));
            ws.commit_inline_text_edit(w, cx);
        })
    });
    ui.run_until_parked();
    assert!(ui.debug_bounds("studio-inline-text").is_none());
    ui.read(|cx| {
        let s = view.read(cx);
        let d = s.hub.tools.pages.document.as_ref().unwrap();
        assert!(d.json.to_string().contains("Updated Keynote Title"));
    });

    // 4. Switch to Theme tab -> verify 7-color Theme Editor and live contrast audit render.
    let theme_tab = ui
        .debug_bounds("studio-inspector-Theme")
        .expect("Theme inspector tab");
    ui.simulate_click(theme_tab.center(), Default::default());
    ui.run_until_parked();
    assert!(ui.debug_bounds("studio-theme-panel").is_some());
    assert!(ui.debug_bounds("studio-contrast-audit").is_some());

    // 5. Enter Presenter mode -> verify HUD, toggle Speaker Notes drawer (N) & Shortcuts (?), and jump to slide 2.
    let present_btn = ui.debug_bounds("studio-present").expect("Present button");
    ui.simulate_click(present_btn.center(), Default::default());
    ui.run_until_parked();
    assert!(ui.debug_bounds("studio-presenter").is_some());
    assert!(ui.debug_bounds("presenter-hud").is_some());

    ui.simulate_keystrokes("n");
    ui.run_until_parked();
    assert!(ui.debug_bounds("presenter-notes-drawer").is_some());

    ui.simulate_keystrokes("?");
    ui.run_until_parked();
    assert!(ui.debug_bounds("presenter-shortcuts-overlay").is_some());

    ui.simulate_keystrokes("2 enter");
    ui.run_until_parked();
    ui.read(|cx| {
        let s = view.read(cx);
        assert_eq!(s.hub.tools.pages.document.as_ref().unwrap().index, 1);
    });
}

#[gpui::test]
fn designs_studio_layer_tree_nested_select_prototype_inspect_and_review(
    cx: &mut gpui::TestAppContext,
) {
    use gpui::{AppContext, VisualTestContext};

    cx.update(gpui_component::init);
    let design = json!({
        "schema": 1,
        "assets": {},
        "mode": "dark",
        "links": [],
        "token_sets": {},
        "pages": [{
            "id": "p1",
            "name": "Checkout",
            "children": [
                {
                    "id": "frame-1",
                    "type": "frame",
                    "name": "Card Screen",
                    "x": 40, "y": 40, "w": 360, "h": 420,
                    "fill": "#1c1c27",
                    "children": [{
                        "id": "btn-1",
                        "type": "shape",
                        "shape": "rect",
                        "name": "Pay Button",
                        "x": 32, "y": 320, "w": 296, "h": 48,
                        "fill": "#7155cf",
                        "radius": 10
                    }]
                },
                {
                    "id": "frame-2",
                    "type": "frame",
                    "name": "Receipt Screen",
                    "x": 480, "y": 40, "w": 360, "h": 420,
                    "fill": "#1c1c27",
                    "children": []
                }
            ]
        }]
    });
    let design_str = design.to_string();
    let writes: Rc<RefCell<Vec<(Method, String, Value)>>> = Rc::new(RefCell::new(Vec::new()));
    let writes_cl = writes.clone();

    let mut view = None;
    let handle = cx.open_window(size(px(1440.), px(900.)), |w, cx| {
        let des_cl = design_str.clone();
        let client = crate::live::documents_fixture(
            cx,
            move |method, path, body| {
                if method != Method::GET {
                    writes_cl
                        .borrow_mut()
                        .push((method.clone(), path.to_owned(), body.clone()));
                }
                match (method, path) {
                    (Method::GET, "/api/v1/designs") => json!({
                        "designs": [{"id": "des-s1", "title": "Checkout", "seq": 1}]
                    }),
                    (Method::GET, "/api/v1/designs/des-s1") => json!({
                        "id": "des-s1",
                        "title": "Checkout",
                        "settings": {"direct_edit": false},
                        "seq": 1
                    }),
                    (Method::GET, "/api/v1/designs/des-s1/versions") => json!({
                        "versions": [{"seq": 1}]
                    }),
                    (Method::GET, "/api/v1/designs/des-s1/versions/1") => json!({
                        "seq": 1,
                        "body": des_cl.clone()
                    }),
                    (Method::GET, "/api/v1/designs/des-s1/proposals") => json!({
                        "proposals": [{
                            "id": "prop-1",
                            "status": "pending",
                            "summary": "Accent primary button",
                            "ops": [{
                                "op": "update",
                                "id": "btn-1",
                                "patch": {"fill": "#4ba3ff"}
                            }]
                        }]
                    }),
                    _ => json!({"chats": [], "messages": [], "has_more": false}),
                }
            },
            |_| Vec::new(),
        );
        let ws = cx.new(|cx| {
            let mut ws = Workspace::new(w, cx);
            ws.hub.appearance.still = true;
            ws.client = Some(client);
            ws
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let view = view.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();

    ui.update(|w, cx| view.update(cx, |ws, cx| ws.hub_open("/designs/des-s1", w, cx)));
    ui.run_until_parked();

    ui.read(|cx| {
        assert_eq!(view.read(cx).route(), Some(Route::Page(HubDest::Designs)));
    });
    assert!(ui.debug_bounds("studio-3pane").is_some());
    assert!(ui.debug_bounds("design-layer-tree").is_some());
    assert!(ui.debug_bounds("layer-tree-frame-1").is_some());
    assert!(ui.debug_bounds("layer-tree-btn-1").is_some());

    // 1. Collapse & expand parent frame in the recursive layer tree.
    let fold_btn = ui
        .debug_bounds("layer-fold-frame-1")
        .expect("Frame collapse chevron");
    ui.simulate_click(fold_btn.center(), Default::default());
    ui.run_until_parked();
    assert!(ui.debug_bounds("layer-tree-btn-1").is_none());
    let fold_btn = ui
        .debug_bounds("layer-fold-frame-1")
        .expect("Frame expand chevron");
    ui.simulate_click(fold_btn.center(), Default::default());
    ui.run_until_parked();
    assert!(ui.debug_bounds("layer-tree-btn-1").is_some());

    // 2. Toggle visibility (eye) and lock flags on nested child `btn-1`, then restore so it's selectable.
    let eye_btn = ui.debug_bounds("layer-eye-btn-1").expect("Eye toggle");
    ui.simulate_click(eye_btn.center(), Default::default());
    ui.run_until_parked();
    ui.read(|cx| {
        let d = view.read(cx).hub.tools.pages.document.as_ref().unwrap();
        assert_eq!(
            d.json["pages"][0]["children"][0]["children"][0]["visible"],
            false
        );
    });
    let eye_btn = ui.debug_bounds("layer-eye-btn-1").expect("Eye restore");
    ui.simulate_click(eye_btn.center(), Default::default());
    ui.run_until_parked();

    let lock_btn = ui.debug_bounds("layer-lock-btn-1").expect("Lock toggle");
    ui.simulate_click(lock_btn.center(), Default::default());
    ui.run_until_parked();
    ui.read(|cx| {
        let d = view.read(cx).hub.tools.pages.document.as_ref().unwrap();
        assert_eq!(
            d.json["pages"][0]["children"][0]["children"][0]["locked"],
            true
        );
    });
    let lock_btn = ui.debug_bounds("layer-lock-btn-1").expect("Lock restore");
    ui.simulate_click(lock_btn.center(), Default::default());
    ui.run_until_parked();

    // 3. Select nested `btn-1` -> verify 8 resize handles + Inspect tab CSS/Tailwind/React codegen.
    let btn_row = ui.debug_bounds("layer-tree-btn-1").expect("btn-1 row");
    ui.simulate_click(btn_row.center(), Default::default());
    ui.run_until_parked();
    assert!(ui.debug_bounds("handle-nw").is_some());
    assert!(ui.debug_bounds("handle-se").is_some());

    let inspect_tab = ui
        .debug_bounds("studio-inspector-Inspect")
        .expect("Inspect tab");
    ui.simulate_click(inspect_tab.center(), Default::default());
    ui.run_until_parked();
    assert!(ui.debug_bounds("studio-inspect-panel").is_some());
    assert!(ui.debug_bounds("studio-inspect-code").is_some());
    let tw_tab = ui
        .debug_bounds("studio-inspect-tailwind")
        .expect("Tailwind target");
    ui.simulate_click(tw_tab.center(), Default::default());
    ui.run_until_parked();
    assert!(ui.debug_bounds("studio-inspect-code").is_some());

    // 4. Switch to Prototype tab and add an interactive wire from `btn-1`.
    let proto_tab = ui
        .debug_bounds("studio-inspector-Prototype")
        .expect("Prototype tab");
    ui.simulate_click(proto_tab.center(), Default::default());
    ui.run_until_parked();
    assert!(ui.debug_bounds("studio-prototype-panel").is_some());
    let add_wire = ui
        .debug_bounds("studio-proto-add-wire")
        .expect("Add prototype wire button");
    ui.simulate_click(add_wire.center(), Default::default());
    ui.run_until_parked();
    ui.read(|cx| {
        let d = view.read(cx).hub.tools.pages.document.as_ref().unwrap();
        assert_eq!(d.json["links"].as_array().map(Vec::len), Some(1));
    });

    // 5. Switch to Review tab -> verify numbered canvas diff badge + Overlay/After/Before + Apply POST.
    let review_tab = ui
        .debug_bounds("studio-inspector-Review")
        .expect("Review tab");
    ui.simulate_click(review_tab.center(), Default::default());
    ui.run_until_parked();
    assert!(ui.debug_bounds("studio-review-panel").is_some());
    assert!(ui.debug_bounds("review-badge-1").is_some());

    let after_mode = ui
        .debug_bounds("studio-review-mode-After")
        .expect("After review mode");
    ui.simulate_click(after_mode.center(), Default::default());
    ui.run_until_parked();

    let apply_btn = ui
        .debug_bounds("studio-review-apply")
        .expect("Apply proposal review button");
    ui.simulate_click(apply_btn.center(), Default::default());
    ui.run_until_parked();
    assert!(writes.borrow().iter().any(|(m, p, _)| {
        *m == Method::POST && p == "/api/v1/designs/des-s1/proposals/prop-1/resolve"
    }));

    // 6. Switch to Chat tab inside Studio Inspector -> verify Companion Chat & Suggests/Direct toggle.
    let chat_tab = ui.debug_bounds("studio-inspector-Chat").expect("Chat tab");
    ui.simulate_click(chat_tab.center(), Default::default());
    ui.run_until_parked();
    assert!(ui.debug_bounds("document-docked-chat").is_some());
    assert!(ui.debug_bounds("design-direct-toggle").is_some());
}

#[gpui::test]
fn studio_fills_viewport_centers_unclipped_artboard_and_keeps_inspector_tabs_on_one_row(
    cx: &mut gpui::TestAppContext,
) {
    use gpui::{AppContext, VisualTestContext};

    cx.update(gpui_component::init);
    for kind in [HubDest::Slides, HubDest::Designs] {
        let mut view = None;
        let handle = cx.open_window(size(px(1440.), px(900.)), |w, cx| {
            let ws = cx.new(|cx| {
                let mut ws = Workspace::new(w, cx);
                ws.hub.appearance.still = true;
                ws.show_route(Route::Page(kind), w, cx);
                ws.document_fixture(kind);
                ws
            });
            view = Some(ws.clone());
            gpui_component::Root::new(ws, w, cx)
        });
        let _view = view.unwrap();
        let mut ui = VisualTestContext::from_window(handle.into(), cx);
        ui.run_until_parked();

        // Full-bleed viewport width (>1080 max_w card) and full viewport height (>700px).
        let studio = ui.debug_bounds("studio-3pane").expect("studio-3pane");
        assert!(
            f32::from(studio.size.width) > 1150.,
            "{kind:?} studio must be full-bleed, got width {}",
            f32::from(studio.size.width)
        );
        assert!(
            f32::from(studio.size.height) > 800.,
            "{kind:?} studio must fill viewport height, got height {}",
            f32::from(studio.size.height)
        );

        // HIG single-sidebar compliance: Slides/Layers take over the main left sidebar
        // instead of adding a duplicate second left bar next to it.
        let nav_sel = if kind == HubDest::Slides {
            "slide-thumb-strip"
        } else {
            "design-layer-tree"
        };
        let nav = ui.debug_bounds(nav_sel).expect("studio nav in sidebar");
        assert!(
            f32::from(nav.origin.x) < 40. && f32::from(nav.origin.x + nav.size.width) <= 230.,
            "{kind:?} nav must live inside the main left sidebar, got {nav:?}"
        );

        // Artboard fits strictly inside layer-stage with balanced margins (no clipping),
        // and layer-stage starts directly adjacent to the main left sidebar.
        let stage = ui.debug_bounds("layer-stage").expect("layer-stage");
        assert!(
            f32::from(stage.origin.x) < 250.,
            "{kind:?} stage should sit directly beside the main sidebar (no duplicate left bar), got {stage:?}"
        );
        let art = ui.debug_bounds("studio-artboard").expect("studio-artboard");
        assert!(
            art.origin.x >= stage.origin.x + px(16.)
                && art.origin.x + art.size.width <= stage.origin.x + stage.size.width - px(16.),
            "{kind:?} artboard horizontally clipped: art={art:?}, stage={stage:?}"
        );
        assert!(
            art.origin.y >= stage.origin.y + px(16.)
                && art.origin.y + art.size.height <= stage.origin.y + stage.size.height - px(16.),
            "{kind:?} artboard vertically clipped: art={art:?}, stage={stage:?}"
        );

        // Designs artboard aspect ratio must match the actual layout box (wide text banner, not 640x420 letterbox),
        // and all 11 icon tool buttons must render in the toolbar.
        if kind == HubDest::Designs {
            let ratio = f32::from(art.size.width) / f32::from(art.size.height).max(1.);
            assert!(
                ratio > 3.5,
                "Designs artboard aspect ratio was distorted/letterboxed: {ratio:.2} (art={art:?})"
            );
            for tool_sel in [
                "studio-tool-select",
                "studio-tool-hand",
                "studio-tool-frame",
                "studio-tool-rect",
                "studio-tool-ellipse",
                "studio-tool-line",
                "studio-tool-pen",
                "studio-tool-text",
                "studio-tool-sticky",
                "studio-tool-section",
                "studio-tool-connector",
            ] {
                assert!(
                    ui.debug_bounds(tool_sel).is_some(),
                    "missing Design tool icon button {tool_sel}"
                );
            }
        }

        // All inspector tabs stay on a single horizontal row (no wrapped Chat tab).
        let tab_selectors: &[&'static str] = if kind == HubDest::Slides {
            &[
                "studio-inspector-Properties",
                "studio-inspector-Theme",
                "studio-inspector-Review",
                "studio-inspector-Chat",
            ]
        } else {
            &[
                "studio-inspector-Properties",
                "studio-inspector-Prototype",
                "studio-inspector-Inspect",
                "studio-inspector-Review",
                "studio-inspector-Chat",
            ]
        };
        let first_y = ui
            .debug_bounds(tab_selectors[0])
            .expect("first inspector tab")
            .origin
            .y;
        for sel in &tab_selectors[1..] {
            let b = ui.debug_bounds(sel).expect("inspector tab");
            assert!(
                (f32::from(b.origin.y) - f32::from(first_y)).abs() <= 2.,
                "{kind:?} inspector tab {sel} wrapped onto another row: {b:?} vs y={first_y:?}"
            );
        }
    }
}

#[core::prelude::v1::test]
fn designs_canvas_preview_keeps_transparent_gaps_between_frames() {
    let doc = json!({
        "schema": 1,
        "assets": {},
        "mode": "dark",
        "links": [],
        "token_sets": {},
        "pages": [{
            "id": "p1",
            "name": "Mockups",
            "children": [
                {"id": "f1", "type": "frame", "name": "Left", "x": 0, "y": 0, "w": 200, "h": 200, "fill": "#14131d", "children": []},
                {"id": "f2", "type": "frame", "name": "Right", "x": 300, "y": 0, "w": 200, "h": 200, "fill": "#14131d", "children": []}
            ]
        }]
    });
    let pixels = artwork::preview(Designs, &doc, 0, &Artwork::new()).expect("preview");
    // Center pixel lies inside the 100px gap between Left (0..200) and Right (300..500).
    let gap_pixel = pixels.get_pixel(pixels.width() / 2, pixels.height() / 2).0;
    assert_eq!(
        gap_pixel[3], 0,
        "gap between Design frames must be transparent, not white: {gap_pixel:?}"
    );
    // Pixel inside Left frame must remain opaque.
    let frame_pixel = pixels.get_pixel(pixels.width() / 8, pixels.height() / 2).0;
    assert_eq!(
        frame_pixel[3], 255,
        "Design frame fill must be opaque: {frame_pixel:?}"
    );
}

#[gpui::test]
fn duplicate_during_save_survives_refresh_and_history_crosses_saves(cx: &mut gpui::TestAppContext) {
    use gpui::{AppContext, VisualTestContext};

    cx.update(gpui_component::init);
    {
        let kind = HubDest::Slides;
        let mut view = None;
        let handle = cx.open_window(size(px(1440.), px(900.)), |w, cx| {
            let ws = cx.new(|cx| {
                let mut ws = Workspace::new(w, cx);
                ws.hub.appearance.still = true;
                ws.show_route(Route::Page(kind), w, cx);
                ws.document_fixture(kind);
                ws
            });
            view = Some(ws.clone());
            gpui_component::Root::new(ws, w, cx)
        });
        let view = view.unwrap();
        let mut ui = VisualTestContext::from_window(handle.into(), cx);
        ui.run_until_parked();

        let mut sent = Value::Null;
        ui.update(|_, cx| {
            view.update(cx, |ws, cx| {
                let doc = ws.hub.tools.pages.document.as_mut().unwrap();
                sent = doc.json.clone();
                sent["slides"][0]["notes"] = json!("First edit");
                doc.stage_structure(sent.clone());
                ws.hub.busy = true;
                cx.notify()
            })
        });
        ui.run_until_parked();
        let b = ui.debug_bounds("hub-Dup").unwrap();
        ui.simulate_click(b.center(), Default::default());
        ui.run_until_parked();
        ui.update(|w, cx| {
            view.update(cx, |ws, cx| {
                let doc = ws.hub.tools.pages.document.as_ref().unwrap();
                assert_eq!(array(&doc.json, "slides").len(), 2);
                ws.hub.busy = false;
                ws.accept_version(
                    (Slides, "fixture".into(), 1, sent.clone()),
                    &json!({"seq":2}),
                    w,
                    cx,
                );
                assert_eq!(ws.creative_drafts().len(), 1);
                ws.hub.data.insert(
                    "Document version",
                    json!({"seq":2,"id":"fixture","body":sent.to_string()}),
                );
                ws.document_loaded("Document version", w, cx);
                let doc = ws.hub.tools.pages.document.as_ref().unwrap();
                assert_eq!(array(&doc.json, "slides").len(), 2);
                let latest = doc.json.clone();
                ws.accept_version(
                    (Slides, "fixture".into(), 2, latest.clone()),
                    &json!({"seq":3}),
                    w,
                    cx,
                );
                assert!(ws.creative_drafts().is_empty());
                let doc = ws.hub.tools.pages.document.as_mut().unwrap();
                doc.undo_layer();
                assert_eq!(doc.json, sent);
                assert!(doc.dirty());
                ws.accept_version(
                    (Slides, "fixture".into(), 3, sent),
                    &json!({"seq":4}),
                    w,
                    cx,
                );
                let doc = ws.hub.tools.pages.document.as_mut().unwrap();
                doc.redo_layer();
                assert_eq!(doc.json, latest);
                assert!(doc.dirty());
            })
        });
    }
}

#[gpui::test]
fn design_auto_saves_newer_edit_against_acknowledged_revision(cx: &mut gpui::TestAppContext) {
    use gpui::{AppContext, VisualTestContext};
    cx.update(gpui_component::init);
    let clock = cx.executor();
    let writes = Rc::new(RefCell::new(Vec::new()));
    let recorded = writes.clone();
    let mut view = None;
    let handle = cx.open_window(size(px(1280.), px(820.)), |w, cx| {
        let client = crate::live::documents_fixture(
            cx,
            move |method, path, body| {
                if method == Method::POST {
                    assert_eq!(path, "/api/v1/designs/fixture/versions");
                    let mut log = recorded.borrow_mut();
                    log.push(body.clone());
                    return json!({"seq":log.len()+1,"body":body["body"]});
                }
                if path == "/api/v1/designs/fixture" {
                    return json!({"id":"fixture","seq":recorded.borrow().len()+1});
                }
                if path.starts_with("/api/v1/designs/fixture/versions/") {
                    let log = recorded.borrow();
                    return json!({"seq":log.len()+1,"body":log.last().unwrap()["body"]});
                }
                json!({})
            },
            |_| vec![],
        );
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |s, cx| {
            s.hub.appearance.still = true;
            s.show_route(Route::Page(Designs), w, cx);
            s.document_fixture(Designs);
            s.client = Some(client);
            s.desktop.offline = false;
            let mut next = s.hub.tools.pages.document.as_ref().unwrap().json.clone();
            next["pages"][0]["name"] = json!("Submitted");
            s.save_version(Designs, 1, next.to_string(), w, cx).unwrap();
            next["pages"][0]["name"] = json!("Newer");
            s.hub
                .tools
                .pages
                .document
                .as_mut()
                .unwrap()
                .stage_structure(next);
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let ws = view.unwrap();
    let ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    assert_eq!(writes.borrow().len(), 1);
    clock.advance_clock(std::time::Duration::from_millis(950));
    ui.run_until_parked();
    let log = writes.borrow();
    assert_eq!(log.len(), 2);
    assert_eq!(log[1]["base_seq"], 2);
    let latest = read_json(field(&log[1], "body")).unwrap();
    assert_eq!(latest["pages"][0]["name"], "Newer");
    ui.read(|cx| {
        let doc = ws.read(cx).hub.tools.pages.document.as_ref().unwrap();
        assert_eq!(doc.seq, 3);
        assert!(!doc.dirty());
        assert_eq!(doc.canvas.undo.len(), 2);
    });
}
