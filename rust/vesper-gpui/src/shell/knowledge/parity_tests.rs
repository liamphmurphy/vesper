use super::*;
use crate::shell::hub::{Destination as HubDest, Route};
use std::{cell::RefCell, rc::Rc};

fn minimal_two_page_pdf() -> Vec<u8> {
    b"%PDF-1.4\n\
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
2 0 obj << /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >> endobj\n\
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 5 0 R >> endobj\n\
4 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 6 0 R >> endobj\n\
5 0 obj << /Length 41 >> stream\nBT /F1 18 Tf 72 700 Td (Alpha Guide) Tj ET\nendstream endobj\n\
6 0 obj << /Length 40 >> stream\nBT /F1 18 Tf 72 700 Td (Beta Notes) Tj ET\nendstream endobj\n\
%%EOF\n"
        .to_vec()
}

#[gpui::test]
fn knowledge_opens_decks_designs_canvases_sheets_and_pdfs_in_native_gpui_editors(
    cx: &mut gpui::TestAppContext,
) {
    use gpui::{AppContext, VisualTestContext};

    cx.update(gpui_component::init);
    let pdf_bytes = minimal_two_page_pdf();
    let mut view = None;
    let handle = cx.open_window(size(px(1360.), px(860.)), |w, cx| {
        let client = crate::live::documents_fixture(
            cx,
            |method, path, _body| match (method, path) {
                (Method::GET, "/api/v1/knowledge/pages/page-deck") => json!({
                    "id": "page-deck",
                    "kind": "deck",
                    "canvas_id": "deck-1",
                    "title": "Launch Deck",
                    "path": "Decks/Launch Deck",
                    "version_id": "v1"
                }),
                (Method::GET, "/api/v1/knowledge/pages/page-design") => json!({
                    "id": "page-design",
                    "kind": "design",
                    "canvas_id": "design-1",
                    "title": "Checkout Flow",
                    "path": "Designs/Checkout Flow",
                    "version_id": "v1"
                }),
                (Method::GET, "/api/v1/knowledge/pages/page-canvas") => json!({
                    "id": "page-canvas",
                    "kind": "canvas",
                    "canvas_id": "canvas-1",
                    "title": "Architecture Draft",
                    "path": "Canvases/Architecture Draft",
                    "version_id": "v1"
                }),
                (Method::GET, "/api/v1/knowledge/pages/page-sheet") => json!({
                    "id": "page-sheet",
                    "kind": "sheet",
                    "sheet_workbook_id": "wb-1",
                    "title": "Q4 Forecast",
                    "path": "Sheets/Q4 Forecast",
                    "version_id": "v1"
                }),
                (Method::GET, "/api/v1/knowledge/pages/page-pdf") => json!({
                    "id": "page-pdf",
                    "kind": "document",
                    "title": "Field Manual",
                    "path": "Docs/Field Manual",
                    "version_id": "v1",
                    "body_md": "![[attachment:asset1/Manual.pdf]]",
                    "embeds": [{
                        "ref": "attachment:asset1/Manual.pdf",
                        "available": true,
                        "content_type": "application/pdf",
                        "url": "/api/v1/knowledge/assets/asset1",
                        "title": "Manual.pdf"
                    }]
                }),
                (Method::GET, "/api/v1/slides") => json!({
                    "decks": [{"id": "deck-1", "title": "Launch Deck", "chat_id": "chat-d1"}]
                }),
                (Method::GET, "/api/v1/canvases/deck-1") => json!({
                    "id": "deck-1",
                    "title": "Launch Deck",
                    "chat_id": "chat-d1",
                    "kind": "slides",
                    "current_seq": 1
                }),
                (Method::GET, "/api/v1/chats/chat-d1/canvases/deck-1/versions") => {
                    json!({ "versions": [{"seq": 1}] })
                }
                (Method::GET, "/api/v1/chats/chat-d1/canvases/deck-1") => json!({
                    "id":"deck-1",
                    "seq": 1,
                    "body": serde_json::to_string(&json!({
                        "v": 1,
                        "theme": "dark",
                        "size": {"w": 1600, "h": 900},
                        "slides": [{"id": "s1", "layout": "title", "elements": []}]
                    })).unwrap()
                }),
                (Method::GET, "/api/v1/designs") => json!({
                    "designs": [{"id": "design-1", "title": "Checkout Flow"}]
                }),
                (Method::GET, "/api/v1/designs/design-1") => json!({
                    "id": "design-1",
                    "title": "Checkout Flow",
                    "seq": 1
                }),
                (Method::GET, "/api/v1/designs/design-1/versions") => {
                    json!({ "versions": [{"seq": 1}] })
                }
                (Method::GET, "/api/v1/designs/design-1/versions/1") => json!({
                    "seq": 1,
                    "body": serde_json::to_string(&json!({
                        "v": 1,
                        "pages": [{"id": "p1", "name": "Flow", "children": []}]
                    })).unwrap()
                }),
                (Method::GET, "/api/v1/canvases") => json!({
                    "canvases": [{"id": "canvas-1", "title": "Architecture Draft", "chat_id": "chat-c1", "kind": "markdown"}]
                }),
                (Method::GET, "/api/v1/canvases/canvas-1") => json!({
                    "id": "canvas-1",
                    "title": "Architecture Draft",
                    "chat_id": "chat-c1",
                    "kind": "markdown",
                    "current_seq": 1
                }),
                (Method::GET, "/api/v1/chats/chat-c1/canvases/canvas-1/versions") => {
                    json!({ "versions": [{"seq": 1}] })
                }
                (Method::GET, "/api/v1/chats/chat-c1/canvases/canvas-1") => json!({
                    "id":"canvas-1",
                    "seq": 1,
                    "body": "# Architecture Draft\n\nLive canvas content."
                }),
                (Method::GET, "/api/v1/sheets") => json!({
                    "workbooks": [{"id": "wb-1", "title": "Q4 Forecast", "version": 1}]
                }),
                (Method::POST,"/api/v1/sheets/wb-1/mutate")=>json!({"workbook":{"id":"wb-1","title":"Q4 Forecast","version":2,"sheets":[{"id":"sh-1","name":"Forecast","cells":{"A1":{"raw":"Changed"},"B1":{"raw":"=40+2"}}}]}}),
                (Method::GET, "/api/v1/sheets/wb-1") => json!({
                    "workbook": {
                        "id": "wb-1",
                        "title": "Q4 Forecast",
                        "version": 1,
                        "sheets": [{
                            "id": "sh-1",
                            "name": "Forecast",
                            "cells": {
                                "A1": {"raw": "Revenue", "display": "Revenue"},
                                "B1": {"raw": "=40+2", "display": "42"}
                            }
                        }]
                    }
                }),
                (Method::GET, "/api/v1/sheets/wb-1/proposals") => json!({ "proposals": [] }),
                _ => json!({}),
            },
            move |_asset_id| pdf_bytes.clone(),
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

    // 1. Knowledge Deck page -> native Slides editor + prefilled Companion Chat brief.
    ui.update(|w, cx| {
        view.update(cx, |ws, cx| {
            ws.hub_open("/knowledge/page-deck?brief=Ship%20launch%20slides", w, cx);
        })
    });
    ui.run_until_parked();
    ui.read(|cx| {
        let s = view.read(cx);
        assert_eq!(s.route(), Some(Route::Page(HubDest::Slides)));
        assert_eq!(s.selected(HubDest::Slides), "deck-1");
        assert_eq!(s.doc_chat.active_chat_id.as_deref(), Some("chat-d1"));
        assert_eq!(
            s.doc_chat.composer.read(cx).value().as_ref(),
            "Ship launch slides"
        );
        assert!(s.doc_inspector_open);
    });
    assert!(ui.debug_bounds("document-docked-chat").is_some());

    // 2. Knowledge Design page -> native Designs editor.
    ui.update(|w, cx| view.update(cx, |ws, cx| ws.hub_open("/knowledge/page-design", w, cx)));
    ui.run_until_parked();
    ui.read(|cx| {
        let s = view.read(cx);
        assert_eq!(s.route(), Some(Route::Page(HubDest::Designs)));
        assert_eq!(s.selected(HubDest::Designs), "design-1");
    });

    // 3. Knowledge Canvas page -> native Canvases editor.
    ui.update(|w, cx| view.update(cx, |ws, cx| ws.hub_open("/knowledge/page-canvas", w, cx)));
    ui.run_until_parked();
    ui.read(|cx| {
        let s = view.read(cx);
        assert_eq!(s.route(), Some(Route::Page(HubDest::Canvases)));
        assert_eq!(s.selected(HubDest::Canvases), "canvas-1");
    });

    // 4. Knowledge Sheet page -> native GPUI Sheets workbook editor (with formula bar).
    ui.update(|w, cx| view.update(cx, |ws, cx| ws.hub_open("/knowledge/page-sheet", w, cx)));
    ui.run_until_parked();
    ui.read(|cx| {
        let s = view.read(cx);
        assert_eq!(s.route(), Some(Route::Page(HubDest::Sheets)));
        assert_eq!(s.selected(HubDest::Sheets), "wb-1");
    });
    assert!(ui.debug_bounds("native-sheets-editor").is_some());

    let formula = ui.update(|w, cx| view.update(cx, |ws, cx| ws.exercise_sheet_drafts(w, cx)));
    ui.run_until_parked();
    ui.read(|cx| assert_eq!(formula.read(cx).value().as_ref(), "B1 in progress"));

    // 5. Knowledge standalone PDF page -> native inline PDF viewer inside Knowledge.
    ui.update(|w, cx| view.update(cx, |ws, cx| ws.hub_open("/knowledge/page-pdf", w, cx)));
    ui.run_until_parked();
    ui.read(|cx| {
        let s = view.read(cx);
        assert_eq!(s.nav.current(), NOTE);
        assert!(s.knowledge.pdf_target.is_some());
        assert_eq!(s.knowledge.pdf.page_count, 2);
        assert!(
            s.knowledge
                .pdf
                .page_texts
                .iter()
                .any(|t| t.contains("Alpha Guide"))
        );
    });
    assert!(ui.debug_bounds("native-pdf-viewer").is_some());

    // 6. Direct /pdf?src=...&page=2 -> in-tab native PDF viewer opened at page 2.
    ui.update(|w, cx| {
        view.update(cx, |ws, cx| {
            ws.hub_open(
                "/pdf?src=/api/v1/knowledge/assets/asset1&title=Manual.pdf&page=2",
                w,
                cx,
            );
        })
    });
    ui.run_until_parked();
    ui.read(|cx| {
        let s = view.read(cx);
        assert_eq!(s.knowledge.pdf.page, 2);
    });
    ui.update(|w, cx| {
        view.update(cx, |ws, cx| {
            ws.knowledge.pdf.annotate_open = true;
            ws.knowledge
                .pdf
                .note_input
                .update(cx, |s, cx| s.set_value("Note for first PDF", w, cx));
            ws.hub_open(
                "/pdf?src=/api/v1/knowledge/assets/asset2&title=Other.pdf&page=1",
                w,
                cx,
            );
            assert!(!ws.knowledge.pdf.annotate_open);
            assert!(ws.knowledge.pdf.note_input.read(cx).value().is_empty());
            ws.hub_open(
                "/pdf?src=/api/v1/knowledge/assets/asset1&title=Manual.pdf&page=1",
                w,
                cx,
            );
            assert!(ws.knowledge.pdf.note_input.read(cx).value().is_empty());
            ws.hub_open(
                "/pdf?src=/api/v1/knowledge/assets/asset1&title=Manual.pdf&page=2",
                w,
                cx,
            );
        })
    });
    ui.run_until_parked();
    ui.read(|cx| {
        assert_eq!(
            view.read(cx)
                .knowledge
                .pdf
                .note_input
                .read(cx)
                .value()
                .as_ref(),
            "Note for first PDF"
        )
    });
    assert!(ui.debug_bounds("native-pdf-viewer").is_some());
}

#[gpui::test]
fn start_pages_switch_kinds_and_create_decks_designs_canvases_sheets_and_docs(
    cx: &mut gpui::TestAppContext,
) {
    use gpui::{AppContext, VisualTestContext};

    cx.update(gpui_component::init);
    let recorded: Rc<RefCell<Vec<(Method, String, Value)>>> = Rc::new(RefCell::new(Vec::new()));
    let recorded_cl = recorded.clone();
    let mut view = None;
    let handle = cx.open_window(size(px(1360.), px(860.)), |w, cx| {
        let client = crate::live::documents_fixture(
            cx,
            move |method, path, body| {
                if method != Method::GET {
                    recorded_cl
                        .borrow_mut()
                        .push((method.clone(), path.to_owned(), body.clone()));
                }
                match (method, path) {
                    (Method::GET, "/api/v1/slide-starters") => json!({
                        "starters": [{"key": "pitch", "name": "Pitch Deck", "slide_count": 6}]
                    }),
                    (Method::GET, "/api/v1/canvases") => json!({
                        "canvases": [{"id": "cv-existing", "title": "Existing Canvas", "kind": "markdown"}]
                    }),
                    (Method::GET, "/api/v1/sheets") => json!({
                        "workbooks": [{"id": "wb-existing", "title": "Existing Sheet", "version": 1}]
                    }),
                    (Method::POST, "/api/v1/slides") => json!({
                        "id": "deck-created",
                        "canvas_id": "deck-created",
                        "title": "Q1 Kickoff"
                    }),
                    (Method::POST, "/api/v1/designs") => json!({
                        "id": "design-created",
                        "canvas_id": "design-created",
                        "title": "Onboarding Flow"
                    }),
                    (Method::POST, "/api/v1/canvases") => json!({
                        "canvas": {"id": "canvas-created", "title": "RFC Draft"}
                    }),
                    (Method::POST, "/api/v1/sheets") => json!({
                        "workbook": {"id": "wb-created", "title": "Team Budget", "version": 1}
                    }),
                    (Method::GET, "/api/v1/sheets/wb-created") => json!({
                        "workbook": {
                            "id": "wb-created",
                            "title": "Team Budget",
                            "version": 1,
                            "sheets": [{"id": "s1", "name": "Budget", "cells": {}}]
                        }
                    }),
                    (Method::GET, "/api/v1/sheets/wb-created/proposals") => {
                        json!({ "proposals": [] })
                    }
                    _ => json!({"rows": [], "has_more": false, "nodes": [], "links": []}),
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

    // Navigate to `/knowledge?kind=document` -> Start Page with Kind Switcher.
    ui.update(|w, cx| {
        view.update(cx, |ws, cx| {
            ws.hub_open("/knowledge?kind=document", w, cx);
        })
    });
    ui.run_until_parked();
    assert!(ui.debug_bounds("knowledge-kind-start").is_some());

    // Switch to Decks Start Page via UI click and create a deck with a brief.
    let decks_tab = ui.debug_bounds("kn-kind-Decks").expect("Decks kind button");
    ui.simulate_click(decks_tab.center(), Default::default());
    ui.run_until_parked();
    ui.update(|w, cx| {
        view.update(cx, |ws, cx| {
            ws.knowledge.home.deck_title.update(cx, |s, cx| {
                s.set_value(
                    "Build a 6-slide customer launch keynote covering roadmap and pricing",
                    w,
                    cx,
                )
            });
        })
    });
    ui.run_until_parked();
    let new_deck_btn = ui
        .debug_bounds("kn-start-new-deck")
        .expect("New deck button");
    ui.simulate_click(new_deck_btn.center(), Default::default());
    ui.run_until_parked();
    ui.read(|cx| {
        let s = view.read(cx);
        assert_eq!(s.route(), Some(Route::Page(HubDest::Slides)));
        assert_eq!(s.selected(HubDest::Slides), "deck-created");
    });

    // Open Designs Start Page and create a design.
    ui.update(|w, cx| view.update(cx, |ws, cx| ws.hub_open("/knowledge?kind=design", w, cx)));
    ui.run_until_parked();
    ui.update(|w, cx| {
        view.update(cx, |ws, cx| {
            ws.knowledge
                .home
                .design_prompt
                .update(cx, |s, cx| s.set_value("Onboarding Flow", w, cx));
        })
    });
    ui.run_until_parked();
    let new_design_btn = ui
        .debug_bounds("kn-start-new-design")
        .expect("New design button");
    ui.simulate_click(new_design_btn.center(), Default::default());
    ui.run_until_parked();
    ui.read(|cx| {
        let s = view.read(cx);
        assert_eq!(s.route(), Some(Route::Page(HubDest::Designs)));
        assert_eq!(s.selected(HubDest::Designs), "design-created");
    });

    // Open Canvases Start Page: verify listed canvas opens in Canvases editor, and Draft Canvas prefills Chat.
    ui.update(|w, cx| view.update(cx, |ws, cx| ws.hub_open("/knowledge?kind=canvas", w, cx)));
    ui.run_until_parked();
    let existing_canvas_row = ui
        .debug_bounds("kn-canvas-row-0")
        .expect("Existing canvas row on Canvases Start Page");
    ui.simulate_click(existing_canvas_row.center(), Default::default());
    ui.run_until_parked();
    ui.read(|cx| {
        let s = view.read(cx);
        assert_eq!(s.route(), Some(Route::Page(HubDest::Canvases)));
        assert_eq!(s.selected(HubDest::Canvases), "cv-existing");
    });
    ui.update(|w, cx| view.update(cx, |ws, cx| ws.hub_open("/knowledge?kind=canvas", w, cx)));
    ui.run_until_parked();
    let new_canvas_btn = ui
        .debug_bounds("kn-start-new-canvas")
        .expect("Draft canvas button");
    ui.simulate_click(new_canvas_btn.center(), Default::default());
    ui.run_until_parked();
    ui.read(|cx| {
        let s = view.read(cx);
        let idx = s.nav.current();
        assert!(
            s.pages[idx]
                .editor
                .read(cx)
                .value()
                .contains("Create a collaborative markdown canvas")
        );
    });

    // Open Sheets Start Page and create a workbook -> lands in Native Sheets editor.
    ui.update(|w, cx| view.update(cx, |ws, cx| ws.hub_open("/knowledge?kind=sheet", w, cx)));
    ui.run_until_parked();
    let new_sheet_btn = ui
        .debug_bounds("kn-start-new-sheet")
        .expect("New sheet button");
    ui.simulate_click(new_sheet_btn.center(), Default::default());
    ui.run_until_parked();
    ui.read(|cx| {
        let s = view.read(cx);
        assert_eq!(s.route(), Some(Route::Page(HubDest::Sheets)));
        assert_eq!(s.selected(HubDest::Sheets), "wb-created");
    });
    assert!(ui.debug_bounds("native-sheets-editor").is_some());

    let writes = recorded.borrow();
    assert!(
        writes
            .iter()
            .any(|(m, p, _)| *m == Method::POST && p == "/api/v1/slides")
    );
    assert!(
        writes
            .iter()
            .any(|(m, p, _)| *m == Method::POST && p == "/api/v1/designs")
    );
    assert!(
        writes
            .iter()
            .any(|(m, p, _)| *m == Method::POST && p == "/api/v1/sheets")
    );
}

#[gpui::test]
fn docked_companion_chat_links_knowledge_and_documents_with_context_and_design_mode(
    cx: &mut gpui::TestAppContext,
) {
    use gpui::{AppContext, VisualTestContext};

    cx.update(gpui_component::init);
    let writes: Rc<RefCell<Vec<(Method, String, Value)>>> = Rc::new(RefCell::new(Vec::new()));
    let writes_cl = writes.clone();
    let mut view = None;
    let handle = cx.open_window(size(px(1400.), px(860.)), |w, cx| {
        let client = crate::live::documents_fixture(
            cx,
            move |method, path, body| {
                if method != Method::GET {
                    writes_cl
                        .borrow_mut()
                        .push((method.clone(), path.to_owned(), body.clone()));
                }
                match (method, path) {
                    (Method::POST, "/api/v1/chats") if body["title"] == "Failed creation" => json!({"chat": {}}),
                    (Method::POST, "/api/v1/chats") => json!({
                        "chat": {"id": if body["title"]=="Checkout" {"chat-linked-2"}else{"chat-linked-1"}, "title": "Companion"}
                    }),
                    (Method::GET, "/api/v1/designs") => json!({
                        "designs": [{"id": "des-1", "title": "Checkout", "agent_direct_edit": false}]
                    }),
                    (Method::GET, "/api/v1/designs/des-1") => json!({
                        "id": "des-1",
                        "title": "Checkout",
                        "settings": {"direct_edit": false},
                        "seq": 1
                    }),
                    (Method::GET, "/api/v1/designs/des-1/versions") => {
                        json!({ "versions": [{"seq": 1}] })
                    }
                    (Method::GET, "/api/v1/designs/des-1/versions/1") => json!({
                        "seq": 1,
                        "body": serde_json::to_string(&json!({
                            "v": 1,
                            "pages": [{
                                "id": "page-flow",
                                "name": "Main Flow",
                                "children": [{
                                    "id": "node-btn",
                                    "type": "frame",
                                    "name": "Pay Button",
                                    "x": 40,
                                    "y": 60,
                                    "w": 200,
                                    "h": 52,
                                    "children": []
                                }]
                            }]
                        })).unwrap()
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
            ws.nav.visit(NOTE);
            ws.knowledge.id = Some("page-42".into());
            ws.knowledge.page = json!({
                "id": "page-42",
                "title": "Release Plan",
                "path": "Product/Release Plan",
                "version_id": "v1",
                "body_md": "# Release Plan\n\nSaved baseline."
            });
            ws.knowledge.base_body = "# Release Plan\n\nSaved baseline.".into();
            ws.knowledge.panel = true;
            ws
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let view = view.unwrap();
    let mut ui = VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();

    // Mark the Knowledge editor dirty with an unsaved draft, switch to Chat tab, and send a prompt.
    ui.update(|w, cx| {
        view.update(cx, |ws, cx| {
            ws.knowledge.editor.update(cx, |s, cx| {
                s.set_value("# Release Plan\n\nUnsaved local draft line.", w, cx)
            });
            ws.knowledge.dirty = true;
        })
    });
    let chat_btn = ui
        .debug_bounds("knowledge-panel-Chat")
        .expect("Knowledge Chat panel tab");
    ui.simulate_click(chat_btn.center(), Default::default());
    ui.run_until_parked();
    assert!(ui.debug_bounds("knowledge-docked-chat").is_some());

    for linked in [Some("chat-existing-99"), None] {
        ui.update(|w, cx| {
            view.update(cx, |ws, cx| {
                let editor = ws.knowledge.dock_chat.composer.clone();
                editor.update(cx, |s, cx| s.set_value("Only page A", w, cx));
                ws.submit_knowledge_dock_chat(None, w, cx);
                ws.knowledge.id = Some("page-99".into());
                ws.knowledge.page =
                    json!({"id":"page-99","title":"Different document","chat_id":linked});
                ws.sync_knowledge_dock_chat(w, cx);
                assert!(editor.read(cx).value().is_empty());
            })
        });
        ui.run_until_parked();
        assert!(
            !writes
                .borrow()
                .iter()
                .any(|(_, path, _)| path.ends_with("/messages") || path.ends_with("/chat"))
        );
        if linked.is_some() {
            for role in ["user", "assistant"] {
                ui.update(|_,cx|view.update(cx,|ws,cx|{
                    let page=ws.visible_chat();
                    assert_ne!(page,NOTE);
                    let d=&mut ws.pages[page];
                    let transcript=crate::live::Transcript::parse(&json!({"messages":[
                        {"id":"row","role":role,"body_md":"Read the benchmark [4].\n\nSources:\n4. [Report](https://example.org)"}
                    ]})).unwrap();
                    d.meta=transcript.meta;d.items=transcript.items;d.rebuild();cx.notify();
                }));
                ui.run_until_parked();
                assert_eq!(
                    ui.debug_bounds("sources-pill").is_some(),
                    role == "assistant"
                );
            }
        }
        ui.update(|w,cx|view.update(cx,|ws,cx|{
            assert_eq!(ws.knowledge.dock_chat.active_chat_id.as_deref(),linked);
            ws.knowledge.id=Some("page-42".into());
            ws.knowledge.page=json!({"id":"page-42","title":"Release Plan","path":"Product/Release Plan","version_id":"v1"});
            ws.sync_knowledge_dock_chat(w,cx);
            assert_eq!(ws.knowledge.dock_chat.composer.read(cx).value().as_ref(),"Only page A");
        }));
    }
    ui.update(|w, cx| {
        view.update(cx, |ws, cx| {
            ws.knowledge.page["title"] = json!("Failed creation");
            ws.submit_knowledge_dock_chat(None, w, cx);
        })
    });
    ui.run_until_parked();
    assert!(
        !writes
            .borrow()
            .iter()
            .any(|(_, path, _)| path.ends_with("/messages") || path.ends_with("/chat"))
    );
    ui.update(|w, cx| {
        view.update(cx, |ws, cx| {
            let dock = &ws.knowledge.dock_chat;
            assert!(dock.error.is_some() && !dock.creating);
            assert_eq!(dock.composer.read(cx).value().as_ref(), "Only page A");
            ws.knowledge.page["title"] = json!("Release Plan");
            ws.submit_knowledge_dock_chat(Some("Tighten the summary".into()), w, cx);
        })
    });
    ui.run_until_parked();

    ui.read(|cx| {
        assert_eq!(
            view.read(cx)
                .knowledge
                .dock_chat
                .composer
                .read(cx)
                .value()
                .as_ref(),
            "Only page A"
        )
    });
    // Verify Knowledge chat creation, page pin PUT, and unsaved draft injection in outbound message.
    {
        let log = writes.borrow();
        assert!(
            log.iter().any(|(m, p, _)| {
                *m == Method::PUT && p == "/api/v1/knowledge/pages/page-42/chat"
            })
        );
        let msg = log
            .iter()
            .find(|(m, p, _)| *m == Method::POST && p == "/api/v1/chats/chat-linked-1/messages")
            .expect("sent knowledge dock chat message");
        let sent_body = msg.2["body"].as_str().unwrap_or("");
        assert!(sent_body.contains("<!-- vesper:knowledge-context -->"));
        assert!(sent_body.contains("Unsaved local draft line."));
        assert_eq!(msg.2["context_refs"][0]["id"], "page-42");
    }

    // Now open Design `des-1`, select node 0 (`node-btn`), open Companion Chat, toggle Direct mode, and send.
    ui.update(|w, cx| view.update(cx, |ws, cx| ws.hub_open("/designs/des-1", w, cx)));
    ui.run_until_parked();
    ui.update(|w, cx| {
        view.update(cx, |ws, cx| {
            if let Some(doc) = ws.hub.tools.pages.document.as_mut() {
                doc.canvas.selected = Some(0);
            }
            if !ws.doc_inspector_open {
                ws.toggle_doc_inspector(w, cx);
            }
        })
    });
    ui.run_until_parked();
    assert!(ui.debug_bounds("document-docked-chat").is_some());

    let mode_btn = ui
        .debug_bounds("design-direct-toggle")
        .expect("Design Suggests/Direct mode toggle");
    ui.simulate_click(mode_btn.center(), Default::default());
    ui.run_until_parked();

    ui.update(|w, cx| {
        view.update(cx, |ws, cx| {
            ws.submit_document_dock_chat(Some("Make this button primary".into()), w, cx);
        })
    });
    ui.run_until_parked();

    let log = writes.borrow();
    assert!(log.iter().any(|(m, p, b)| {
        *m == Method::PATCH && p == "/api/v1/designs/des-1/settings" && b["direct_edit"] == true
    }));
    let design_msg = log
        .iter()
        .rev()
        .find(|(m, p, _)| *m == Method::POST && p == "/api/v1/chats/chat-linked-2/messages")
        .expect("sent design dock chat message");
    assert_eq!(design_msg.2["context_refs"][0]["kind"], "canvas");
    assert_eq!(design_msg.2["context_refs"][0]["id"], "des-1");
    assert_eq!(
        design_msg.2["context_refs"][0]["selection"]["page"],
        "page-flow"
    );
    assert_eq!(
        design_msg.2["context_refs"][0]["selection"]["nodes"][0],
        "node-btn"
    );
}

#[gpui::test]
fn knowledge_undo_redo_and_three_way_merge_recover_clean_and_conflicting_edits(
    cx: &mut gpui::TestAppContext,
) {
    use gpui::{AppContext, VisualTestContext};

    cx.update(gpui_component::init);
    let server_page: Rc<RefCell<Value>> = Rc::new(RefCell::new(json!({
        "id": "note-1",
        "title": "Architecture",
        "path": "Architecture",
        "version_id": "v1",
        "seq": 1,
        "body_md": "# Architecture\n\nIntro paragraph.\n\n## Details\n\nOriginal details."
    })));
    let server_cl = server_page.clone();
    let mut view = None;
    let handle = cx.open_window(size(px(1280.), px(800.)), |w, cx| {
        let client = crate::live::documents_fixture(
            cx,
            move |method, path, body| match (method, path) {
                (Method::GET, "/api/v1/knowledge/pages/note-1") => server_cl.borrow().clone(),
                (Method::PUT, "/api/v1/knowledge/pages/note-1") => {
                    let mut p = server_cl.borrow_mut();
                    let next_seq = p["seq"].as_i64().unwrap_or(1) + 1;
                    p["seq"] = json!(next_seq);
                    p["version_id"] = json!(format!("v{next_seq}"));
                    if let Some(md) = body["body_md"].as_str() {
                        p["body_md"] = json!(md);
                    }
                    p.clone()
                }
                _ => json!({}),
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

    // Load v1 of `note-1`.
    ui.update(|w, cx| view.update(cx, |ws, cx| ws.hub_open("/knowledge/note-1", w, cx)));
    ui.run_until_parked();

    // Verify unified undo/redo stack across consecutive edits.
    ui.update(|w, cx| {
        view.update(cx, |ws, cx| {
            ws.set_note_markdown(
                "# Architecture\n\nIntro edited locally.\n\n## Details\n\nOriginal details.".into(),
                w,
                cx,
            );
        })
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        view.update(cx, |ws, cx| {
            assert!(ws.step_note_history(false, w, cx));
            assert!(
                ws.knowledge
                    .editor
                    .read(cx)
                    .value()
                    .contains("Intro paragraph.")
            );
            assert!(ws.step_note_history(true, w, cx));
            assert!(
                ws.knowledge
                    .editor
                    .read(cx)
                    .value()
                    .contains("Intro edited locally.")
            );
        })
    });

    // Case 1: Non-overlapping concurrent server edit in `## Details` auto-merges cleanly!
    *server_page.borrow_mut() = json!({
        "id": "note-1",
        "title": "Architecture",
        "path": "Architecture",
        "version_id": "v2",
        "seq": 2,
        "body_md": "# Architecture\n\nIntro paragraph.\n\n## Details\n\nServer expanded details."
    });
    ui.update(|w, cx| view.update(cx, |ws, cx| ws.hub_open("/knowledge/note-1", w, cx)));
    ui.run_until_parked();
    ui.read(|cx| {
        let s = view.read(cx);
        assert!(s.knowledge.conflict.is_none());
        let merged = s.knowledge.editor.read(cx).value();
        assert!(merged.contains("Intro edited locally."));
        assert!(merged.contains("Server expanded details."));
    });

    // Case 2: Overlapping edit on the SAME line raises conflict banner & "3-Way Merge…" sheet.
    ui.update(|w, cx| {
        view.update(cx, |ws, cx| {
            ws.set_note_markdown(
                "# Architecture\n\nLocal conflicting intro.\n\n## Details\n\nServer expanded details."
                    .into(),
                w,
                cx,
            );
        })
    });
    *server_page.borrow_mut() = json!({
        "id": "note-1",
        "title": "Architecture",
        "path": "Architecture",
        "version_id": "v3",
        "seq": 3,
        "body_md": "# Architecture\n\nRemote conflicting intro.\n\n## Details\n\nServer expanded details."
    });
    ui.update(|w, cx| view.update(cx, |ws, cx| ws.hub_open("/knowledge/note-1", w, cx)));
    ui.run_until_parked();
    ui.read(|cx| {
        assert!(view.read(cx).knowledge.conflict.is_some());
    });
    let merge_btn = ui
        .debug_bounds("kn-conflict-3way")
        .expect("3-Way Merge button on conflict banner");
    ui.simulate_click(merge_btn.center(), Default::default());
    ui.run_until_parked();
}
