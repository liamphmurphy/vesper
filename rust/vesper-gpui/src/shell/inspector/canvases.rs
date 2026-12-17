use super::*;
mod preview;

#[derive(Default)]
pub(super) struct Selection {
    id: String,
    version: Option<u64>,
    loaded: Option<Preview>,
}

struct Preview {
    latest: u64,
    viewing: u64,
    note: String,
    newer: Option<u64>,
    older: Option<u64>,
    lines: Vec<preview::Line>,
}

fn version(v: &Value) -> Option<u64> {
    v.as_u64().filter(|n| (1..=i32::MAX as u64).contains(n))
}

impl Workspace {
    pub(in crate::shell) fn open_chat_canvas(
        &mut self,
        id: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let i = self.nav.current();
        if !valid(id) || !self.pages[i].canvases.iter().any(|c| c["id"] == id) {
            return;
        }
        self.inspect_chat(false, w, cx);
        let r = &mut self.pages[i].review;
        if r.panel == Outline && !r.sending && r.prompt.is_none() {
            r.canvas = Some(Selection {
                id: id.into(),
                ..Default::default()
            });
        }
    }
}
impl Review {
    pub(super) fn summaries(&self) -> &[Value] {
        list(self.get("canvases"), "canvases")
    }

    pub(super) fn canvas_path(&mut self) -> Option<String> {
        let selected = self.canvas.as_ref()?;
        let Some(summary) = self
            .summaries()
            .iter()
            .find(|c| field(c, "id") == selected.id)
        else {
            self.canvas = None;
            self.notice = Some("This canvas is no longer available.");
            return None;
        };
        let Some(latest) = version(&summary["seq"]) else {
            self.canvas = None;
            return None;
        };
        if !valid(&self.chat)
            || !valid(&selected.id)
            || selected.loaded.as_ref().is_some_and(|p| p.latest == latest)
        {
            return None;
        }
        let mut path = format!("/api/v1/chats/{}/canvases/{}", self.chat, selected.id);
        if let Some(seq) = selected.version {
            if !(1..=latest).contains(&seq) {
                self.canvas = None;
                return None;
            }
            path.push_str(&format!("?seq={seq}"));
        }
        self.canvas.as_mut()?.loaded = None;
        Some(path)
    }

    pub(super) fn finish_canvas(&mut self) {
        let Some(detail) = self.data.remove("canvas") else {
            return;
        };
        let Some(selected) = &self.canvas else { return };
        let Some(summary) = self
            .summaries()
            .iter()
            .find(|c| field(c, "id") == selected.id)
        else {
            return;
        };
        let (Some(latest), Some(viewing)) =
            (version(&summary["seq"]), version(&detail["viewing_seq"]))
        else {
            self.errors.insert("canvas", "Invalid canvas version.");
            return;
        };
        if field(&detail, "id") != selected.id
            || detail["kind"] != summary["kind"]
            || detail["seq"] != summary["seq"]
            || viewing != selected.version.unwrap_or(latest)
            || !detail["body"].is_string()
        {
            self.errors
                .insert("canvas", "Canvas changed or unavailable. Refresh to retry.");
            return;
        }
        let versions = list(&detail, "versions");
        let numbers = versions.iter().filter_map(|v| version(&v["seq"]));
        let note = versions
            .iter()
            .find(|v| v["seq"] == viewing)
            .map(|v| short(field(v, "note"), 200))
            .unwrap_or_default();
        let loaded = Preview {
            latest,
            viewing,
            note,
            newer: numbers
                .clone()
                .filter(|&n| n > viewing && n <= latest)
                .min(),
            older: numbers.filter(|&n| n < viewing).max(),
            lines: preview::parse(field(&detail, "kind"), field(&detail, "body")),
        };
        if let Some(selection) = &mut self.canvas {
            selection.loaded = Some(loaded);
        }
    }

    fn canvas_action(
        &self,
        id: &str,
        seq: Option<u64>,
        close: bool,
        cx: &mut Context<Workspace>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + use<> {
        let id = id.to_owned();
        let generation = self.generation.clone();
        let view = cx.weak_entity();
        move |_: &ClickEvent, w: &mut Window, cx: &mut App| {
            let _ = view.update(cx, |ws, cx| {
                let i = ws.nav.current();
                let r = &mut ws.pages[i].review;
                if !Rc::ptr_eq(&generation, &r.generation) {
                    return;
                }
                r.canvas = (!close).then(|| Selection {
                    id: id.clone(),
                    version: seq,
                    loaded: None,
                });
                // An in-flight read belongs to the previous selection. Restart that
                // generation, otherwise only the selected canvas needs a request.
                if r.pending > 0 {
                    ws.refresh_inspector(i, w, cx);
                    return;
                }
                r.errors.remove("canvas");
                if let Some(path) = r.canvas_path() {
                    r.generation = Rc::new(());
                    let generation = r.generation.clone();
                    r.pending = 1;
                    ws.read_inspector(i, generation, "canvas", path, w, cx);
                }
                cx.notify();
            });
        }
    }

    pub(super) fn canvases(&self, query: &str, cx: &mut Context<Workspace>) -> Div {
        let mut v = stack().child(section(format!("Canvases ({})", self.summaries().len())));
        if self.errors.contains_key("canvases") {
            return v;
        }
        if !self.data.contains_key("canvases") {
            return v.child(muted("Loading canvases…"));
        }
        if !self.get("canvases")["canvases"].is_array() {
            return v.child(muted("Canvas list unavailable. Refresh to retry."));
        }
        if self.summaries().is_empty() {
            return v.child(muted("No canvases in this chat."));
        }
        let mut matched = false;
        for (i, c) in self.summaries().iter().enumerate() {
            let id = field(c, "id");
            let name = field(c, "title").trim();
            let kind = field(c, "kind");
            if !query.is_empty()
                && ![name, kind]
                    .iter()
                    .any(|s| s.to_lowercase().contains(query))
            {
                continue;
            }
            matched = true;
            let selected = self.canvas.as_ref().filter(|s| s.id == id);
            let mut item = entry()
                .child(title(if name.is_empty() {
                    "Untitled canvas".into()
                } else {
                    short(name, 160)
                }))
                .child(muted(format!(
                    "{kind} · v{} · {}",
                    c["seq"],
                    when(field(c, "updated_at"))
                )))
                .child(
                    button(
                        ("canvas", i),
                        if selected.is_some() {
                            "Close preview"
                        } else {
                            "Preview"
                        },
                    )
                    .disabled(!valid(id) || version(&c["seq"]).is_none())
                    .on_click(self.canvas_action(
                        id,
                        None,
                        selected.is_some(),
                        cx,
                    )),
                );
            if valid(id) {
                let route = match kind {
                    "deck" => "apps/slides",
                    "design" => "apps/designs",
                    _ => "canvases",
                };
                let path = format!("/{route}/{id}");
                item = item.child(
                    button(("open-canvas", i), "Open editor")
                        .on_click(cx.listener(move |s, _, w, cx| s.hub_open(&path, w, cx))),
                );
            }
            if let Some(s) = selected {
                if let Some(p) = &s.loaded {
                    let mut nav = row().child(title(format!("Version {}", p.viewing)));
                    for (label, seq) in [("Older", p.older), ("Newer", p.newer)] {
                        if let Some(n) = seq {
                            nav = nav.child(button(label, label).on_click(self.canvas_action(
                                id,
                                (n != p.latest).then_some(n),
                                false,
                                cx,
                            )));
                        }
                    }
                    item = item.child(nav);
                    if !p.note.is_empty() {
                        item = item.child(muted(p.note.clone()));
                    }
                    item = item.children(p.lines.iter().map(preview::Line::render));
                } else if self.errors.contains_key("canvas") {
                    item = item.child(muted("Preview unavailable. Refresh to retry."));
                } else {
                    item = item.child(muted("Loading preview…"));
                }
            }
            v = v.child(item);
        }
        if !matched {
            v = v.child(muted("No matching canvases."));
        }
        v
    }
}

impl Review {
    pub(super) fn target_canvas(&mut self, id: &str) {
        self.canvas = Some(Selection {
            id: id.into(),
            ..Default::default()
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn selected() -> Review {
        let mut r = Review {
            chat: "chat-1".into(),
            canvas: Some(Selection {
                id: "doc_1".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        r.data.insert(
            "canvases",
            json!({"canvases":[{"id":"doc_1","seq":3,"kind":"text"}]}),
        );
        r
    }

    #[test]
    fn only_listed_safe_ids_and_valid_versions_are_read() {
        let mut r = selected();
        assert_eq!(
            r.canvas_path().as_deref(),
            Some("/api/v1/chats/chat-1/canvases/doc_1")
        );
        r.canvas.as_mut().unwrap().version = Some(4);
        assert!(r.canvas_path().is_none());
        let mut r = selected();
        r.canvas.as_mut().unwrap().id = "../bad".into();
        r.data.get_mut("canvases").unwrap()["canvases"][0]["id"] = json!("../bad");
        assert!(r.canvas_path().is_none());
        r.data.insert("canvases", json!({"canvases":[]}));
        assert!(r.canvas_path().is_none());
        assert!(r.canvas.is_none());
    }

    #[test]
    fn historical_details_require_matching_identity_and_version() {
        let mut r = selected();
        r.canvas.as_mut().unwrap().version = Some(2);
        assert_eq!(
            r.canvas_path().as_deref(),
            Some("/api/v1/chats/chat-1/canvases/doc_1?seq=2")
        );
        let detail = json!({"id":"doc_1","kind":"text","seq":3,"viewing_seq":2,"body":"# Report",
            "versions":[{"seq":3},{"seq":2,"note":"Draft"},{"seq":1}]});
        for (key, value) in [
            ("id", json!("other")),
            ("viewing_seq", json!(3)),
            ("seq", json!(4)),
            ("kind", json!("svg")),
        ] {
            let mut bad = detail.clone();
            bad[key] = value;
            r.data.insert("canvas", bad);
            r.finish_canvas();
            assert!(r.canvas.as_ref().unwrap().loaded.is_none());
            assert!(r.errors.remove("canvas").is_some());
        }
        r.data.insert("canvas", detail);
        r.finish_canvas();
        let p = r.canvas.as_ref().unwrap().loaded.as_ref().unwrap();
        assert_eq!((p.older, p.newer), (Some(1), Some(3)));
        assert_eq!(p.note, "Draft");
        assert!(r.canvas_path().is_none());
        r.data.get_mut("canvases").unwrap()["canvases"][0]["seq"] = json!(4);
        assert!(r.canvas_path().is_some());
        assert!(r.canvas.unwrap().loaded.is_none());
    }

    #[test]
    fn markdown_links_and_images_become_inert_labels() {
        use preview::Line::{Heading, Text};
        assert_eq!(
            preview::parse(
                "text",
                "# Report\n\n[read](https://example.invalid) ![chart](https://example.invalid/image)"
            ),
            [Heading("Report".into()), Text("read [Image: chart]".into())]
        );
    }

    #[test]
    fn scene_previews_use_local_data_and_fall_back_to_bounded_source() {
        use preview::Line::{Heading, Source, Text};
        use vesper_client_scenes::slides::schema;
        let mut slide = schema::new_slide(schema::SlLayoutKind::Title);
        slide.notes = Some("Presenter".into());
        let deck = schema::SlideDeck {
            schema: 1,
            size: schema::SlideDeckSize { w: 1280., h: 720. },
            theme: schema::built_in_themes().remove("light").unwrap(),
            assets: Default::default(),
            slides: vec![slide],
        };
        let lines = preview::parse("deck", &schema::encode_deck(&deck).unwrap());
        assert!(lines.contains(&Text("Title".into())));
        assert_eq!(
            preview::parse("design", r#"{"pages":[{"id":"a","name":"Overview"}]}"#),
            [Heading("Overview".into())]
        );
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><text x="5" y="20">Hello</text></svg>"#;
        assert!(preview::parse("svg", svg).contains(&Text("Hello".into())));
        for kind in ["deck", "design", "svg", "html"] {
            let lines = preview::parse(kind, &"λ".repeat(7000));
            assert!(matches!(&lines[1],Source(s) if s.chars().count()==6001));
        }
    }
}
