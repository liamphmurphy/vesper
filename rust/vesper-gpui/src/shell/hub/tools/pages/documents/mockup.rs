use super::*;
use vesper_client_scenes::mockup_svg::{document::*, editing::*};

#[derive(Clone)]
struct Editor {
    id: String,
    version: String,
    source: Rc<String>,
    selected: Option<String>,
    past: Vec<Rc<String>>,
    future: Vec<Rc<String>>,
}
impl Editor {
    fn apply(&mut self, op: MsEditOp) -> Result<(), String> {
        let edit = ms_apply_edit((*self.source).clone(), op)
            .ok_or("This change is unavailable on this layer.")?;
        self.past.push(self.source.clone());
        if self.past.len() > 32 {
            self.past.remove(0);
        }
        self.future.clear();
        self.selected = edit.selection;
        self.source = Rc::new(edit.source);
        Ok(())
    }
    fn history(&mut self, undo: bool) {
        let (from, to) = if undo {
            (&mut self.past, &mut self.future)
        } else {
            (&mut self.future, &mut self.past)
        };
        if let Some(next) = from.pop() {
            to.push(std::mem::replace(&mut self.source, next));
            self.selected = None
        }
    }
}
impl Workspace {
    pub(super) fn edit_svg(&mut self, id: String, version: String, w: &mut Window, cx: &mut Cx) {
        self.show_sheet(Sheet::new("Edit mockup", "Loading original SVG…"), w, cx);
        self.svg_request(id, version, None, w, cx)
    }
    fn svg_request(
        &mut self,
        id: String,
        version: String,
        source: Option<String>,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        if self.hub.tools.sheet.is_none() {
            return;
        }
        if self.hub.data("Artifact")["current_version"]["id"] != version {
            return self.sheet_error("Refresh to edit the current version.", cx);
        }
        let Some(client) = &self.client else { return };
        let sh = self.hub.tools.sheet.as_mut().unwrap();
        let token = sh.token.clone();
        sh.busy = true;
        let saving = source.is_some();
        let rx = client.mockup(id.clone(), version.clone(), source);
        cx.spawn_in(w, async move |weak, cx| {
            let result = rx.recv().await.unwrap_or(Err("Session ended"));
            let _ = weak.update_in(cx, |s, w, cx| {
                let Some(sh) = s
                    .hub
                    .tools
                    .sheet
                    .as_mut()
                    .filter(|sh| Rc::ptr_eq(&sh.token, &token))
                else {
                    return;
                };
                sh.busy = false;
                match result {
                    Ok(_) if saving => {
                        s.close_sheet(cx);
                        s.refresh_hub(w, cx)
                    }
                    Ok(Value::String(raw)) => s.svg_editor(
                        Editor {
                            id,
                            version,
                            source: Rc::new(raw),
                            selected: None,
                            past: vec![],
                            future: vec![],
                        },
                        w,
                        cx,
                    ),
                    _ => s.sheet_error(
                        "Could not load or save the SVG. Check the artifact version.",
                        cx,
                    ),
                }
            });
        })
        .detach()
    }
    fn svg_editor(&mut self, ed: Editor, w: &mut Window, cx: &mut Cx) {
        let MsDocumentParseResult::Ok { document } = ms_parse_document((*ed.source).clone()) else {
            return self.sheet_error("This file is outside the editable SVG profile.", cx);
        };
        let opts = document
            .meta
            .drawable_paths
            .iter()
            .map(|path| {
                let mut node = document.tree.nodes.get(document.tree.root as usize);
                for part in path.split('.') {
                    node = part
                        .parse::<usize>()
                        .ok()
                        .and_then(|i| node?.children.get(i))
                        .and_then(|idx| document.tree.nodes.get(*idx as usize))
                }
                (
                    path.clone(),
                    format!("{} · {path}", node.map_or("Object", |n| &n.name)),
                )
            })
            .collect();
        let mut sh = Sheet::new(
            "Edit mockup",
            "Save creates a version. Review and approval are separate.",
        )
        .choices(
            "Objects",
            opts,
            ed.selected.clone().into_iter().collect(),
            false,
        )
        .line("Text or fill color", "", w, cx)
        .pick("Insert shape", &["Rect", "Ellipse", "Text", "Line"], "Rect");
        if let Ok(crate::live::media::Preview::Png(bytes)) =
            crate::live::media::mockup(ed.source.as_bytes())
            && let Ok(image) = image::load_from_memory(&bytes)
        {
            let mut rgba = image.to_rgba8();
            for p in rgba.pixels_mut() {
                p.0.swap(0, 2)
            }
            sh.image = Some(Arc::new(RenderImage::new(vec![image::Frame::new(rgba)])));
        }
        for name in [
            "Insert",
            "Set text",
            "Set fill",
            "Duplicate",
            "Forward",
            "Backward",
            "Remove",
            "Undo",
            "Redo",
            "Save version",
        ] {
            if name == "Undo" && ed.past.is_empty() || name == "Redo" && ed.future.is_empty() {
                continue;
            }
            let ed = ed.clone();
            sh = sh.action(name, move |s, f, w, cx| {
                let mut next = ed.clone();
                if name == "Save version" {
                    s.svg_request(
                        ed.id.clone(),
                        ed.version.clone(),
                        Some((*ed.source).clone()),
                        w,
                        cx,
                    );
                    return Ok(());
                }
                if name == "Undo" || name == "Redo" {
                    next.history(name == "Undo")
                } else {
                    let path = f[0].clone();
                    if name != "Insert" {
                        required(&path)?;
                    }
                    let op = match name {
                        "Insert" => MsEditOp::Insert {
                            kind: match f[2].as_str() {
                                "Text" => MsShapeKind::Text,
                                "Line" => MsShapeKind::Line,
                                "Ellipse" => MsShapeKind::Ellipse,
                                _ => MsShapeKind::Rect,
                            },
                            center_x: None,
                            center_y: None,
                        },
                        "Set text" => MsEditOp::SetText {
                            path,
                            text: f[1].clone(),
                        },
                        "Set fill" => {
                            let color = required(&f[1])?;
                            if !color.starts_with('#')
                                || color.len() != 7
                                || !color[1..].bytes().all(|c| c.is_ascii_hexdigit())
                            {
                                return Err("Use a color like #8D77FF.".into());
                            }
                            MsEditOp::SetAttribute {
                                path,
                                name: "fill".into(),
                                value: Some(color.into()),
                            }
                        }
                        "Duplicate" => MsEditOp::Duplicate { path },
                        "Forward" => MsEditOp::BringForward { path },
                        "Backward" => MsEditOp::SendBackward { path },
                        _ => MsEditOp::Delete { path },
                    };
                    next.apply(op)?
                }
                s.svg_editor(next, w, cx);
                Ok(())
            });
        }
        self.show_sheet(sh, w, cx)
    }
}

#[core::prelude::v1::test]
fn svg_undo_and_redo_do_not_change_the_review_target() {
    let mut ed=Editor{id:"a".into(),version:"one".into(),source:Rc::new(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 200 150"><rect x="0" y="0" width="10" height="20"/></svg>"#.into()),selected:None,past:vec![],future:vec![]};
    ed.apply(MsEditOp::Duplicate { path: "0".into() }).unwrap();
    let first = ed.source.clone();
    ed.apply(MsEditOp::Translate {
        path: "1".into(),
        dx: 5.,
        dy: 10.,
    })
    .unwrap();
    let second = ed.source.clone();
    assert_ne!(first, second);
    ed.history(true);
    assert_eq!(ed.source, first);
    ed.history(false);
    assert_eq!(ed.source, second);
    assert_eq!(ed.version, "one");
}
