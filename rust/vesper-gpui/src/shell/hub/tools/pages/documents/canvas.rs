//! Text and SVG canvases share the document transport, drafts and companion chat.
//! Keep the editor's mutable text separate from the last server version.
use super::*;
use gpui_component::input::InputEvent;

// A new text canvas starts with its title as an H1. The viewer already
// displays that heading. Keep the original source intact in edits and exports.
fn preview_body<'a>(title: &str, source: &'a str) -> &'a str {
    let (first, rest) = source.split_once('\n').unwrap_or((source, ""));
    if first
        .strip_prefix("# ")
        .is_some_and(|s| s.trim() == title.trim())
    {
        rest
    } else {
        source
    }
}

impl Workspace {
    pub(super) fn new_canvas(&mut self, w: &mut Window, cx: &mut Cx) {
        self.form(
            "New canvas",
            "Create",
            vec![Field("Title", String::new(), 1)],
            w,
            cx,
            |ws, fields, w, cx| {
                let title = fields["Title"].trim();
                if title.chars().count() > 200 {
                    return Err("Use a title of 200 characters or fewer.".into());
                }
                ws.hub_write(
                    Method::POST,
                    "docs".into(),
                    Some(json!({"title":title})),
                    w,
                    cx,
                );
                Ok(())
            },
        );
    }

    pub(super) fn edit_canvas(&mut self, w: &mut Window, cx: &mut Cx) {
        let pages = &mut self.hub.tools.pages;
        let Some(doc) = pages.document.as_ref().filter(|d| d.kind == Canvases) else {
            return;
        };
        let Some(text) = doc.json.as_str() else {
            return;
        };
        let editor = cx.new(|cx| {
            TextareaState::new(w, cx)
                .rows(18)
                .default_value(text.to_owned())
        });
        cx.subscribe_in(&editor, w, |ws, editor, event: &InputEvent, _, cx| {
            let pages = &mut ws.hub.tools.pages;
            if matches!(event, InputEvent::Change)
                && pages.canvas_editor.as_ref() == Some(editor)
                && let Some(d) = pages.document.as_mut().filter(|d| d.kind == Canvases)
            {
                d.json = Value::String(editor.read(cx).value().to_string());
                cx.notify();
            }
        })
        .detach();
        editor.focus_handle(cx).focus(w, cx);
        pages.canvas_editor = Some(editor);
    }

    pub(super) fn save_canvas(&mut self, w: &mut Window, cx: &mut Cx) {
        let pages = &self.hub.tools.pages;
        let Some(d) = pages
            .document
            .as_ref()
            .filter(|d| d.kind == Canvases && d.dirty())
        else {
            return;
        };
        if pages.incoming.contains_key(&(Canvases, d.id.clone())) {
            return;
        }
        if let Err(message) = self.save_version(Canvases, d.seq, document_text(&d.json), w, cx) {
            self.hub.notice = Some(message);
            cx.notify();
        }
    }

    pub(super) fn canvas_content(
        &self,
        doc: &DocumentView,
        meta: &Value,
        mut actions: Div,
        cx: &Cx,
    ) -> Div {
        let pages = &self.hub.tools.pages;
        let svg = meta["kind"] == "svg";
        let source = doc.json.as_str().unwrap_or_default();
        let extension = if svg { "svg" } else { "md" };
        let name = format!("{}.{extension}", title(meta));
        let mut body = stack().gap_3().w_full();
        let editing = pages.canvas_editor.is_some();
        actions = actions.child(link(
            "toggle-canvas",
            if editing {
                "Preview"
            } else if svg {
                "Edit SVG"
            } else {
                "Edit"
            },
            cx,
            |s, w, cx| {
                if s.hub.tools.pages.canvas_editor.take().is_none() {
                    s.edit_canvas(w, cx);
                }
            },
        ));
        if editing || doc.dirty() {
            actions = actions.child(
                link("save-canvas", "Save version", cx, Self::save_canvas)
                    .primary()
                    .disabled(!doc.dirty() || self.hub.busy || self.client.is_none()),
            );
        }
        actions = actions
            .child(link(
                "canvas-history",
                if pages.canvas_history {
                    "Hide history"
                } else {
                    "History"
                },
                cx,
                |s, _, _| {
                    let pages = &mut s.hub.tools.pages;
                    pages.canvas_history = !pages.canvas_history;
                },
            ))
            .child(link("canvas-export", "Export…", cx, move |s, w, cx| {
                if let Some(doc) = s
                    .hub
                    .tools
                    .pages
                    .document
                    .as_ref()
                    .filter(|d| d.kind == Canvases)
                {
                    s.export_artwork(name.clone(), document_text(&doc.json).into_bytes(), w, cx);
                }
            }));
        body = body.child(actions);
        if pages.canvas_history {
            let mut history = card().child(label("Version history"));
            let versions = self.hub.data("Document version");
            if versions["id"] == doc.id {
                for (i, version) in array(versions, "versions").iter().enumerate() {
                    let seq = n(version, "seq");
                    let detail = [string(version, "note"), when(version, "created_at")]
                        .into_iter()
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(" · ");
                    history = history.child(
                        row()
                            .child(label(format!("v{seq}")))
                            .child(muted(detail).flex_1().min_w_0())
                            .when(seq > 0 && seq < doc.seq, |r| {
                                r.child(link(("older", i), "View", cx, move |s, w, cx| {
                                    s.view_canvas_version(seq, w, cx)
                                }))
                            }),
                    );
                }
            }
            body = body.child(history);
        }
        if doc.dirty() {
            body = body.child(muted("Unsaved draft"));
        }
        if let Some(editor) = &pages.canvas_editor {
            body.child(Textarea::new(editor).h(px(420.)))
        } else if svg && source.len() <= 256 * 1024 {
            body.child(rich::lesson_block("svg-image", source))
        } else if svg {
            body.child(muted(
                "This SVG is too large to preview. Edit or export its source.",
            ))
        } else {
            let preview = preview_body(&title(meta), source);
            if preview.trim().is_empty() {
                body.child(muted("Choose Edit to start writing."))
            } else {
                body.child(rich::body(700001, preview, false))
            }
        }
    }

    fn view_canvas_version(&mut self, version: i64, w: &mut Window, cx: &mut Cx) {
        let meta = self.meta(Canvases);
        let Some(path) = version_path(Canvases, meta) else {
            return;
        };
        let id = string(meta, "id");
        self.inspect_resource(
            "Canvas history",
            format!("/api/v1/{path}?seq={version}"),
            w,
            cx,
            move |s, v, w, cx| {
                if v["id"] != id || n(&v, "viewing_seq") != version || !v["body"].is_string() {
                    s.sheet_error("Could not verify this version.", cx);
                    return;
                }
                let sheet = Sheet::new(
                    format!("Version {version}"),
                    "Restore as a new version. Earlier versions will remain available.",
                )
                .area("Contents", string(&v, "body"), w, cx)
                .action("Save as new version", move |s, fields, w, cx| {
                    let Some(d) = s.hub.tools.pages.document.as_mut().filter(|d| {
                        d.kind == Canvases && d.id == id && d.seq == n(&v, "seq") && !d.dirty()
                    }) else {
                        return Err(
                            "Save your draft or refresh the canvas before restoring.".into()
                        );
                    };
                    if s.hub.busy {
                        return Err("Wait for the previous save to finish.".into());
                    }
                    if d.json == fields[0] {
                        return Err("These contents already match the latest version.".into());
                    }
                    d.json = Value::String(fields[0].clone());
                    s.hub.tools.pages.canvas_editor = None;
                    s.close_sheet(cx);
                    s.save_canvas(w, cx);
                    Ok(())
                });
                s.show_sheet(sheet, w, cx);
            },
        );
    }
}

#[cfg(test)]
#[core::prelude::v1::test]
fn canvas_preview_omits_only_a_repeated_title() {
    assert_eq!(preview_body("Plan", "# Plan\nNext steps"), "Next steps");
    assert_eq!(
        preview_body("Plan", "# Goals\nNext steps"),
        "# Goals\nNext steps"
    );
    assert_eq!(preview_body("Plan", "## Plan"), "## Plan");
}

#[cfg(test)]
#[core::prelude::v1::test]
fn artifact_and_canvas_filters_match_metadata() {
    let entry = json!({"display_id":"ADR-012", "summary":"Café launch", "type":"adr"});
    assert!(matches_document_filter(&entry, "adr-012"));
    assert!(matches_document_filter(&entry, "cafe"));
    assert!(!matches_document_filter(&entry, "unrelated"));
    assert!(matches_document_filter(
        &json!({"chat_title":"Spring plan"}),
        "spring"
    ));
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn home_artifacts_and_canvas_create_edit_save_and_restore(cx: &mut gpui::TestAppContext) {
    cx.update(gpui_component::init);
    let mut view = None;
    let handle = cx.open_window(size(px(1280.), px(850.)), |w, cx| {
        let mut versions = vec!["# Untitled".to_owned()];
        let canvas = json!({"id":"draft","kind":"text","title":"Untitled","chat_id":"chat"});
        let client = crate::live::documents_fixture(
            cx,
            move |method, path, body| {
                let seq = versions.len();
                match (method, path) {
                    (Method::GET, "/api/v1/artifacts") => json!({"artifacts":[
                        {"type":"note","id":"note"},
                        {"type":"adr","id":"decision","title":"Rollback"}
                    ]}),
                    (Method::GET, "/api/v1/artifacts/decision") => {
                        json!({"id":"decision","title":"Rollback","body_md":"Steps"})
                    }
                    (Method::GET, "/api/v1/canvases") => json!({"canvases":[canvas]}),
                    (Method::POST, "/api/v1/docs") | (Method::GET, "/api/v1/canvases/draft") => {
                        canvas.clone()
                    }
                    (Method::GET, "/api/v1/chats/chat/canvases/draft") => {
                        let history = (1..=seq)
                            .rev()
                            .map(|i| json!({"seq":i}))
                            .collect::<Vec<_>>();
                        json!({"id":"draft","seq":seq,"body":versions.last(),"versions":history})
                    }
                    (Method::GET, "/api/v1/chats/chat/canvases/draft?seq=1") => {
                        json!({"id":"draft","seq":seq,"viewing_seq":1,"body":versions[0]})
                    }
                    (Method::POST, "/api/v1/chats/chat/canvases/draft/versions") => {
                        assert_eq!(body["base_version"], seq);
                        versions.push(string(&body, "body"));
                        json!({"seq":seq+1,"body":versions.last()})
                    }
                    _ => json!({}),
                }
            },
            |_| Vec::new(),
        );
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |s, cx| {
            s.client = Some(client);
            s.hub.appearance.still = true;
            s.show_route(Route::Home, w, cx);
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let view = view.unwrap();
    let mut ui = gpui::VisualTestContext::from_window(handle.into(), cx);
    ui.run_until_parked();
    let click = |ui: &mut gpui::VisualTestContext, name: &'static str| {
        let bounds = ui
            .debug_bounds(name)
            .unwrap_or_else(|| panic!("Missing {name}"));
        ui.simulate_click(bounds.center(), Default::default());
        ui.run_until_parked();
    };
    click(&mut ui, "home-artifacts");
    click(&mut ui, "artifacts-item-0");
    ui.read(|cx| assert_eq!(view.read(cx).selected(Artifacts), "decision"));
    ui.update(|w, cx| view.update(cx, |ws, cx| ws.show_route(Route::Home, w, cx)));
    ui.run_until_parked();
    click(&mut ui, "home-canvases");
    click(&mut ui, "hub-New canvas");
    click(&mut ui, "hub-Create");
    ui.read(|cx| assert_eq!(view.read(cx).selected(Canvases), "draft"));
    ui.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-a"
    } else {
        "ctrl-a"
    });
    ui.simulate_input("Edited");
    ui.run_until_parked();
    ui.read(|cx| {
        let drafts = view.read(cx).creative_drafts();
        assert_eq!(drafts[0]["base_source"], "# Untitled");
        assert_eq!(drafts[0]["body"], "Edited");
    });
    click(&mut ui, "hub-Preview");
    // Leaving a canvas with an unsaved draft must keep it available.
    ui.update(|w, cx| view.update(cx, |ws, cx| ws.hub_open("/canvases", w, cx)));
    ui.run_until_parked();
    click(&mut ui, "canvases-item-0");
    click(&mut ui, "hub-Save version");
    ui.read(|cx| {
        let ws = view.read(cx);
        let d = ws.hub.tools.pages.document.as_ref().unwrap();
        assert_eq!(d.seq, 2);
        assert_eq!(d.source, "Edited");
        assert!(!d.dirty());
    });
    click(&mut ui, "hub-History");
    click(&mut ui, "hub-View");
    ui.update(|w, cx| view.update(cx, |ws, cx| ws.submit_sheet(0, w, cx)));
    ui.run_until_parked();
    ui.read(|cx| {
        let d = view.read(cx).hub.tools.pages.document.as_ref().unwrap();
        assert_eq!(d.seq, 3);
        assert_eq!(d.source, "# Untitled");
        assert!(!d.dirty());
    });

    // A concurrent edit to the same line must never replace the local text
    // or turn it into a JSON string literal during conflict resolution.
    ui.update(|w, cx| {
        view.update(cx, |ws, cx| {
            ws.hub.tools.pages.document.as_mut().unwrap().json = json!("My draft");
            ws.hub.data.insert(
                "Document version",
                json!({"id":"draft","seq":4,"body":"Shared draft"}),
            );
            ws.document_loaded("Document version", w, cx);
            cx.notify();
        })
    });
    ui.run_until_parked();
    click(&mut ui, "hub-Compare versions…");
    ui.update(|w, cx| view.update(cx, |ws, cx| ws.submit_sheet(1, w, cx)));
    ui.run_until_parked();
    ui.read(|cx| {
        let d = view.read(cx).hub.tools.pages.document.as_ref().unwrap();
        assert_eq!(d.seq, 4);
        assert_eq!(d.source, "Shared draft");
        assert_eq!(d.json, "My draft");
        assert!(d.dirty());
    });
}
