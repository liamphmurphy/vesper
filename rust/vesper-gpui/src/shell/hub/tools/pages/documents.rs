use super::*;
use crate::live::Artwork;
use crate::shell::style as hig;
use std::sync::Arc;
use vesper_client_scenes::{designs as ds, slides as sl};
mod artwork;

pub(super) struct DocumentView {
    kind: Destination,
    id: String,
    seq: i64,
    source: String,
    json: Value,
    index: usize,
    images: Artwork,
    image: Option<Arc<RenderImage>>,
    presenting: bool,
}
fn export_pptx(mut deck: sl::SlDeck, images: &Artwork) -> Vec<u8> {
    let assets = images
        .iter()
        .map(|(id, img)| {
            if let Some(meta) = deck.assets.get_mut(id) {
                meta.mime = if img.jpeg { "image/jpeg" } else { "image/png" }.into();
            }
            sl::SlAssetBytes {
                asset_id: id.clone(),
                bytes: img.bytes.as_ref().clone(),
            }
        })
        .collect();
    sl::sl_export_pptx_zip(deck, assets)
}
fn page_key(p: Destination) -> &'static str {
    if p == Slides { "slides" } else { "pages" }
}
fn version_path(p: Destination, v: &Value) -> Option<String> {
    let id = field(v, "id");
    if !valid(id) {
        return None;
    }
    if p == Designs {
        let seq = n(v, "seq");
        return (seq > 0).then(|| format!("designs/{id}/versions/{seq}"));
    }
    let chat = field(v, "chat_id");
    valid(chat).then(|| format!("chats/{chat}/canvases/{id}"))
}
fn save_path(p: Destination, v: &Value) -> Option<String> {
    if p == Designs {
        return valid(field(v, "id")).then(|| format!("designs/{}/versions", field(v, "id")));
    }
    version_path(p, v).map(|s| format!("{s}/versions"))
}
fn editable_body(p: Destination, body: &str) -> Result<String, String> {
    match p {
        Designs => ds::ds_canonicalize_document(body.into())
            .map_err(|_| "Check the design structure.".into()),
        Slides => {
            sl::sl_parse_deck(body.into()).map_err(|_| "Check the slide deck structure.")?;
            Ok(body.into())
        }
        _ => Ok(body.into()),
    }
}
fn version_payload(seq: i64, body: String) -> Value {
    // The chat canvas handler reads base_version. Designs and the published
    // ChatCanvasSave schema read base_seq. Neither save can omit the base.
    json!({"base_seq":seq,"base_version":seq,"body":body,"note":"Edited in Vesper GPUI"})
}
fn append_page(p: Destination, doc: &mut Value) -> Result<usize, String> {
    let page = if p == Slides {
        serde_json::to_value(sl::schema::new_slide(sl::SlLayoutKind::TitleBody))
            .map_err(|e| e.to_string())?
    } else {
        json!({"id":ds::ds_new_id("p".into()),"name":format!("Page {}",array(doc,"pages").len()+1),"children":[]})
    };
    let pages = doc[page_key(p)]
        .as_array_mut()
        .ok_or("Expected a document with pages.")?;
    pages.push(page);
    Ok(pages.len() - 1)
}
impl DocumentView {
    fn show(&mut self, p: Destination, index: usize) {
        self.index = index.min(array(&self.json, page_key(p)).len().saturating_sub(1));
        self.image = artwork::preview(p, &self.json, self.index, &self.images)
            .map(|pixels| Arc::new(RenderImage::new(vec![image::Frame::new(pixels)])))
    }
}
impl Workspace {
    pub(in crate::shell) fn presentation_key(
        &mut self,
        e: &KeyDownEvent,
        _w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(Route::Page(p @ (Slides | Designs))) = self.route() else {
            return;
        };
        if self.palette.is_some()
            || self.searching
            || self.account.showing
            || self.hub.tools.form.is_some()
            || e.keystroke.modifiers != Modifiers::default()
        {
            return;
        }
        let Some(doc) = self
            .hub
            .tools
            .pages
            .document
            .as_mut()
            .filter(|d| d.kind == p && d.presenting)
        else {
            return;
        };
        match e.keystroke.key.as_str() {
            "left" | "up" | "pageup" => doc.show(p, doc.index.saturating_sub(1)),
            "space" | "right" | "down" | "pagedown" => doc.show(p, doc.index + 1),
            "home" => doc.show(p, 0),
            "end" => doc.show(p, usize::MAX),
            "escape" => doc.presenting = false,
            _ => return,
        }
        cx.stop_propagation();
        cx.notify()
    }
    fn meta(&self, p: Destination) -> &Value {
        self.hub
            .data(if p == Designs { "Design" } else { "Canvas" })
    }
    pub(in crate::shell::hub::tools) fn document_loaded(
        &mut self,
        key: &str,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(Route::Page(p @ (Slides | Designs | Canvases))) = self.route() else {
            return;
        };
        let meta = self.meta(p);
        let id = string(meta, "id");
        if id != self.selected(p) || !valid(&id) {
            return;
        }
        if key != "Document version" {
            if (p == Designs) != (key == "Design") {
                return;
            }
            if let Some(path) = version_path(p, meta) {
                self.fetch_hub("Document version", path, w, cx)
            }
            return;
        }
        let v = self.hub.data(key);
        let seq = n(v, "seq");
        if seq <= 0 || (p == Designs && seq != n(meta, "seq")) || (p != Designs && v["id"] != id) {
            return;
        }
        let old = self
            .hub
            .tools
            .pages
            .document
            .as_ref()
            .filter(|d| d.id == id && d.kind == p);
        let index = old.map_or(0, |d| d.index);
        if old.is_some_and(|d| d.seq == seq) {
            return;
        }
        let source = string(v, "body");
        let json = if matches!(p, Slides | Designs) {
            serde_json::from_str(&source).unwrap_or_default()
        } else {
            Value::Null
        };
        let mut d = DocumentView {
            kind: p,
            id,
            seq,
            source,
            json,
            index,
            images: Artwork::new(),
            image: None,
            presenting: old.map_or(self.hub.tools.pages.present, |d| d.presenting),
        };
        d.show(p, index);
        let keys: Vec<_> = d.json["assets"]
            .as_object()
            .into_iter()
            .flat_map(|v| v.keys().cloned())
            .collect();
        let id = d.id.clone();
        self.hub.tools.pages.document = Some(d);
        if keys.is_empty() {
            return;
        }
        let Some(client) = &self.client else { return };
        let rx = client.artwork(p == Slides, id.clone(), keys);
        let epoch = self.account.epoch;
        cx.spawn_in(w, async move |this, cx| {
            let result = rx.recv().await.unwrap_or(Err("Image download interrupted"));
            let _ = this.update_in(cx, |s, _, cx| {
                if s.account.epoch != epoch {
                    return;
                }
                let Some(doc) = s
                    .hub
                    .tools
                    .pages
                    .document
                    .as_mut()
                    .filter(|d| d.kind == p && d.id == id && d.seq == seq)
                else {
                    return;
                };
                match result {
                    Ok(images) => {
                        doc.images = images;
                        doc.show(p, doc.index)
                    }
                    Err(e) => s.hub.notice = Some(e.into()),
                }
                cx.notify();
            });
        })
        .detach()
    }
    fn save_version(
        &mut self,
        p: Destination,
        seq: i64,
        body: String,
        w: &mut Window,
        cx: &mut Cx,
    ) -> Result<(), String> {
        let meta = self.meta(p);
        if meta["id"] != self.selected(p)
            || self
                .hub
                .tools
                .pages
                .document
                .as_ref()
                .is_none_or(|d| d.kind != p || d.seq != seq || meta["id"] != d.id)
        {
            return Err("This document changed. Reopen the latest version.".into());
        }
        let path = save_path(p, meta).ok_or("Missing document reference")?;
        let data = version_payload(seq, editable_body(p, &body)?);
        self.hub_write(Method::POST, path, Some(data), w, cx);
        Ok(())
    }
    pub(in crate::shell::hub::tools) fn add_doc_page(
        &mut self,
        p: Destination,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(doc) = self.hub.tools.pages.document.as_mut() else {
            return;
        };
        let mut data = doc.json.clone();
        let seq = doc.seq;
        match append_page(p, &mut data) {
            Ok(index) => {
                doc.index = index;
                if let Err(e) = self.save_version(p, seq, data.to_string(), w, cx) {
                    self.hub.notice = Some(e)
                }
            }
            Err(e) => self.hub.notice = Some(e),
        }
    }
    fn export_artwork(&self, name: String, bytes: Vec<u8>, w: &mut Window, cx: &mut Cx) {
        let dir = std::env::home_dir().unwrap_or_else(std::env::temp_dir);
        let pick = cx.prompt_for_new_path(&dir, Some(&knowledge::suggested_name(&name)));
        let epoch = self.account.epoch;
        cx.spawn_in(w, async move |this, cx| {
            if let Ok(Ok(Some(path))) = pick.await
                && this
                    .update_in(cx, |s, _, _| s.account.epoch == epoch)
                    .unwrap_or(false)
            {
                let copy = path.clone();
                let result = cx
                    .background_executor()
                    .spawn(async move { knowledge::write_copy(&copy, &bytes) })
                    .await;
                let _ = this.update_in(cx, |s, _, cx| {
                    match result {
                        Ok(()) => cx.reveal_path(&path),
                        Err(e) => s.hub.notice = Some(e.into()),
                    }
                    cx.notify()
                });
            }
        })
        .detach()
    }
    fn artifact_detail(&self, cx: &Cx) -> Div {
        let v = self.hub.data("Artifact");
        let id = self.selected(Artifacts);
        if v["id"] != id {
            return stack().child(muted("Loading artifact…"));
        }
        let mut d = stack()
            .gap_3()
            .child(heading(title(v)))
            .child(muted(string(v, "summary")));
        let source = string(v, "body_md");
        if !source.is_empty() {
            d = d.child(rich::body(710000, &source, false))
        }
        let current = &v["current_version"];
        let version = field(current, "id");
        if valid(version) {
            let mut actions = row().flex_wrap();
            if v["type"] == "mockup" {
                for (action, label) in [
                    ("approved", "Approve…"),
                    ("changes_requested", "Request changes…"),
                ] {
                    let path = format!("artifacts/{id}/versions/{version}/review");
                    actions = actions.child(link(action, label, cx, move |s, w, cx| {
                        let path = path.clone();
                        s.form(
                            "Review the current mockup · this may resume waiting runs",
                            "Submit review",
                            vec![area("Review note", "")],
                            w,
                            cx,
                            move |s, f, w, cx| {
                                s.hub_write(
                                    Method::POST,
                                    path.clone(),
                                    Some(json!({"decision":action,"note":f["Review note"]})),
                                    w,
                                    cx,
                                );
                                Ok(())
                            },
                        )
                    }))
                }
            }
            d = d.child(actions).child(self.preview_card(
                "Preview current version".into(),
                format!("/api/v1/artifacts/{id}/versions/{version}/content"),
                false,
                cx,
            ))
        }
        d = d.child(label("Versions"));
        for version in array(v, "versions") {
            d = d.child(
                card()
                    .child(label(format!(
                        "v{}   {}",
                        n(version, "seq"),
                        field(version, "label")
                    )))
                    .child(muted(string(version, "note"))),
            )
        }
        d
    }
    pub(super) fn document_page(&self, p: Destination, width: f32, cx: &Cx) -> Div {
        let id = self.selected(p);
        if id.is_empty() {
            let root = p.index().1;
            let mut top = row().flex_wrap().child(heading(p.name()));
            if matches!(p, Slides | Designs) {
                top = top.child(
                    link(
                        "new",
                        if p == Slides {
                            "+ New deck"
                        } else {
                            "+ New design"
                        },
                        cx,
                        move |s, w, cx| {
                            s.form(
                                "New document",
                                "Create",
                                vec![item("Title", "")],
                                w,
                                cx,
                                move |s, f, w, cx| {
                                    s.hub_write(
                                        Method::POST,
                                        root.into(),
                                        Some(json!({"title":required(&f["Title"])?})),
                                        w,
                                        cx,
                                    );
                                    Ok(())
                                },
                            )
                        },
                    )
                    .primary(),
                )
            }
            return stack().gap_3().child(top).child(self.index_cards(p, cx));
        }
        if p == Artifacts {
            return self.artifact_detail(cx);
        }
        let v = self.meta(p);
        let Some(doc) = self
            .hub
            .tools
            .pages
            .document
            .as_ref()
            .filter(|d| d.id == id && d.kind == p && v["id"] == id)
        else {
            return stack().child(muted(if self.hub.failed.contains(&"Document version") {
                "Could not open the document. Refresh to retry."
            } else {
                "Loading document…"
            }));
        };
        let seq = doc.seq;
        let mut d = stack().gap_3();
        let mut actions = row()
            .flex_wrap()
            .child(heading(title(v)).truncate())
            .child(chip(format!("v{seq}"), BLUE));
        if valid(field(v, "chat_id")) {
            actions = actions.child(chat(string(v, "chat_id"), cx))
        }
        if p == Canvases && matches!(field(v, "kind"), "deck" | "design") {
            let kind = if v["kind"] == "deck" { Slides } else { Designs };
            let key = id.to_owned();
            return d.child(actions).child(
                link("edit", "Open visual editor", cx, move |s, w, cx| {
                    s.open_page(kind, &key, w, cx)
                })
                .primary(),
            );
        }
        if !doc.presenting {
            actions = actions.child(link(
                "source",
                if p == Canvases {
                    "Edit…"
                } else {
                    "Source…"
                },
                cx,
                move |s, w, cx| {
                    let Some(doc) = s.hub.tools.pages.document.as_ref() else {
                        return;
                    };
                    s.form(
                        "Edit document",
                        "Save version",
                        vec![Field("Contents", doc.source.clone(), 18)],
                        w,
                        cx,
                        move |s, f, w, cx| s.save_version(p, seq, f["Contents"].clone(), w, cx),
                    )
                },
            ));
            let name = title(v);
            actions = actions.child(link("export", "Export…", cx, move |s, w, cx| {
                let Some(doc) = s.hub.tools.pages.document.as_ref() else {
                    return;
                };
                if doc.images.len()
                    != doc.json["assets"]
                        .as_object()
                        .map_or(0, |assets| assets.len())
                {
                    s.hub.notice =
                        Some("Images aren’t ready. Refresh before exporting the document.".into());
                    return;
                }
                let (ext, data) = match p {
                    Slides => {
                        let Ok(deck) = sl::sl_parse_deck(doc.source.clone()) else {
                            return;
                        };
                        ("pptx", export_pptx(deck, &doc.images))
                    }
                    Designs => {
                        let Some(svg) = artwork::render(p, &doc.json, doc.index, &doc.images)
                        else {
                            return;
                        };
                        ("svg", svg.into_bytes())
                    }
                    _ => ("md", doc.source.as_bytes().to_vec()),
                };
                s.export_artwork(format!("{name}.{ext}"), data, w, cx)
            }));
        }
        if p == Canvases {
            d = d
                .child(actions)
                .child(rich::body(700001, &doc.source, false))
                .child(label("Version history"));
            let path = version_path(p, v).unwrap_or_default();
            for (i, version) in self
                .hub
                .rows("Document version", "versions")
                .iter()
                .enumerate()
            {
                let ver = n(version, "seq");
                d = d.child(
                    row()
                        .child(label(format!("v{ver}")))
                        .child(muted(string(version, "note")).flex_1())
                        .when(ver < seq, |r| {
                            r.child(change(
                                ("restore", i),
                                "Restore…",
                                cx,
                                format!("Restore version {ver} as the latest version?"),
                                Method::POST,
                                format!("{path}/restore"),
                                Some(json!({"version":ver})),
                            ))
                        }),
                )
            }
            return d;
        }
        let pages = array(&doc.json, page_key(p));
        let idx = doc.index.min(pages.len().saturating_sub(1));
        let mut bar = row().flex_wrap();
        for (i, _) in pages.iter().enumerate() {
            bar = bar.child(
                tab(("panel", i), (i + 1).to_string(), i == idx).on_click(cx.listener(
                    move |s, _, _, cx| {
                        if let Some(d) = &mut s.hub.tools.pages.document {
                            d.show(p, i)
                        }
                        cx.notify()
                    },
                )),
            )
        }
        if !doc.presenting {
            for (direction, label) in [(-1isize, "Move earlier"), (1, "Move later")] {
                let target = idx
                    .checked_add_signed(direction)
                    .filter(|&v| v < pages.len());
                bar = bar.child(
                    link(label, label, cx, move |s, w, cx| {
                        let Some(dest) = target else { return };
                        let Some(current) =
                            s.hub.tools.pages.document.as_mut().filter(|d| d.seq == seq)
                        else {
                            return;
                        };
                        let mut updated = current.json.clone();
                        if let Some(pages) = updated[page_key(p)].as_array_mut() {
                            pages.swap(idx, dest);
                            current.index = dest;
                            if let Err(e) = s.save_version(p, seq, updated.to_string(), w, cx) {
                                s.hub.notice = Some(e)
                            }
                        }
                    })
                    .disabled(target.is_none() || self.hub.busy),
                )
            }
            bar = bar.child(link(
                "add-page",
                if p == Slides { "+ Slide" } else { "+ Page" },
                cx,
                move |s, w, cx| s.add_doc_page(p, w, cx),
            ))
        }
        bar = bar.child(link(
            "present",
            if doc.presenting {
                "Exit presentation"
            } else {
                "Present"
            },
            cx,
            |s, w, cx| {
                if let Some(d) = &mut s.hub.tools.pages.document {
                    w.focus(&s.focus, cx);
                    d.presenting ^= true
                }
            },
        ));
        d = d.child(actions).child(bar);
        let h = ((width - 48.) * 0.5625).clamp(200., if doc.presenting { 690. } else { 440. });
        if let Some(image) = &doc.image {
            d = d.child(
                div().w_full().h(px(h)).bg(rgb(hig::SUNKEN)).child(
                    img(image.clone())
                        .size_full()
                        .object_fit(ObjectFit::Contain),
                ),
            )
        } else {
            d = d.child(card().child(muted(
                "Empty page or unsupported preview. Use the layer controls or Source.",
            )))
        }
        if doc.presenting {
            return d;
        }
        if let Some(page) = pages.get(idx) {
            let key = if p == Slides { "elements" } else { "children" };
            let items = array(page, key);
            d = d.child(row().child(label("Layers").flex_1()).child(link(
                "new-layer",
                "+ Text",
                cx,
                move |s, w, cx| s.layer_form(p, idx, None, w, cx),
            )));
            for (i, element) in items.iter().enumerate() {
                let name = ds::ds_plain_text(element["paragraphs"].to_string());
                d = d.child(
                    row()
                        .child(muted(string(element, "type")))
                        .child(
                            label(if name.trim().is_empty() {
                                title(element)
                            } else {
                                name
                            })
                            .flex_1()
                            .truncate(),
                        )
                        .child(link(("edit-layer", i), "Edit…", cx, move |s, w, cx| {
                            s.layer_form(p, idx, Some(i), w, cx)
                        })),
                )
            }
        }
        if p == Designs {
            for (i, proposal) in self.hub.rows("Proposals", "proposals").iter().enumerate() {
                let key = field(proposal, "id");
                if !valid(key) || proposal["status"] != "pending" {
                    continue;
                }
                let mut c = card().child(label(string(proposal, "summary")));
                for state in ["accepted", "rejected"] {
                    let decisions = array(proposal, "ops")
                        .iter()
                        .enumerate()
                        .map(|(i, _)| json!({"i":i,"state":state}))
                        .collect::<Vec<_>>();
                    c = c.child(change(
                        (state, i),
                        if state == "accepted" {
                            "Accept all…"
                        } else {
                            "Reject all…"
                        },
                        cx,
                        format!("Mark every change in this proposal {state}?"),
                        Method::POST,
                        format!("designs/{id}/proposals/{key}/resolve"),
                        Some(json!({"decisions":decisions})),
                    ))
                }
                d = d.child(c)
            }
        }
        d
    }
    pub(in crate::shell::hub::tools) fn layer_form(
        &mut self,
        p: Destination,
        index: usize,
        layer: Option<usize>,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(doc) = self.hub.tools.pages.document.as_ref() else {
            return;
        };
        let seq = doc.seq;
        let original = doc.json.clone();
        let key = if p == Slides { "elements" } else { "children" };
        let existing = layer.and_then(|i| array(&original[page_key(p)][index], key).get(i));
        let v = existing.unwrap_or(&Value::Null);
        let frame = if p == Slides { &v["frame"] } else { v };
        let is_text = existing.is_none() || v["type"] == "text";
        let mut fields = vec![];
        if is_text {
            fields.push(area("Text", ds::ds_plain_text(v["paragraphs"].to_string())))
        }
        let geometry = [
            ("X", "x", 80.),
            ("Y", "y", 90.),
            ("Width", "w", 600.),
            ("Height", "h", 120.),
        ];
        for (name, k, default) in geometry {
            fields.push(item(name, frame[k].as_f64().unwrap_or(default).to_string()))
        }
        self.form("Edit layer", "Save version", fields, w, cx, move |s, f, w, cx| {
            let mut doc = original.clone();
            let items = doc[page_key(p)][index][key].as_array_mut().ok_or("Page has no layers")?;
            let el = if let Some(i) = layer {
                items.get_mut(i).ok_or("Layer not found")?
            } else {
                items.push(json!({"type":"text","id":if p==Slides{sl::sl_new_id("e".into())}else{ds::ds_new_id("n".into())},"paragraphs":[{"runs":[{"text":"","size":36,"color":if p==Slides{"text"}else{"#242629"}}]}]}));
                items.last_mut().unwrap()
            };
            if is_text && ds::ds_plain_text(el["paragraphs"].to_string()) != f["Text"] {
                let style = el["paragraphs"][0]["runs"][0].clone();
                el["paragraphs"] = Value::Array(
                    f["Text"]
                        .split('\n')
                        .map(|t| {
                            let mut r = if style.is_object() { style.clone() } else { json!({"size":32}) };
                            r["text"] = json!(t);
                            json!({"runs":[r]})
                        })
                        .collect(),
                );
            }
            for (name, k, _) in geometry {
                let value = f[name]
                    .parse::<f64>()
                    .ok()
                    .filter(|v| v.is_finite() && v.abs() <= 100000. && (!matches!(k, "w" | "h") || *v > 0.))
                    .ok_or("Use finite coordinates and positive dimensions.")?;
                if p == Slides { el["frame"][k] = json!(value) } else { el[k] = json!(value) }
            }
            s.save_version(p, seq, doc.to_string(), w, cx)
        })
    }
}

#[cfg(any(test, feature = "snapshots"))]
fn sample(p: Destination) -> Value {
    let layer = json!({"id":"n_5pv1zgeem9","type":"text","x":80,"y":100,"w":850,"h":160,
 "paragraphs":[{"runs":[{"text":"Release planning","color":"#235389","bold":true,"size":64}]}]});
    if p == Designs {
        return json!({"schema":1,"assets":{},"mode":"light","links":[],"token_sets":{},"pages":[{"id":"p_2ckb6tb667","name":"Design","children":[layer]}]});
    }
    let mut page = serde_json::to_value(sl::schema::new_slide(sl::SlLayoutKind::Title)).unwrap();
    page["elements"][0]["paragraphs"] = layer["paragraphs"].clone();
    page["elements"][1]["paragraphs"] =
        json!([{"runs":[{"text":"December   /   Studio review","size":44,"color":"muted"}]}]);
    json!({"schema":1,"size":{"w":1920,"h":1080},"theme":{"name":"Light","fonts":{"body":"sans","heading":"sans"},"colors":{"accent":"#3B6FE0","accent2":"#E8A33D","background":"#F4F7FF","heading":"#111418","muted":"#5F6673","surface":"#F3F5F9","text":"#1F2328"}},"assets":{},"slides":[page]})
}
#[cfg(feature = "snapshots")]
impl Workspace {
    pub(in crate::shell::hub::tools) fn presentation_open(&self) -> bool {
        self.hub
            .tools
            .pages
            .document
            .as_ref()
            .is_some_and(|d| d.presenting)
    }
    pub(super) fn document_fixture(&mut self, p: Destination) {
        let v = json!({"id":"fixture","title":"Release planning","seq":1});
        let (key, _, list) = p.index();
        self.hub.data.insert(key, json!({(list):[v]}));
        self.hub
            .data
            .insert(if p == Slides { "Canvas" } else { "Design" }, v);
        self.set_page_id(p, "fixture");
        let data = sample(p);
        let mut doc = DocumentView {
            kind: p,
            id: "fixture".into(),
            seq: 1,
            source: data.to_string(),
            json: data,
            index: 0,
            presenting: false,
            images: Artwork::new(),
            image: None,
        };
        doc.show(p, 0);
        self.hub.tools.pages.document = Some(doc)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn slide_media_survives_preview_svg_and_powerpoint_export() {
        let mut doc = sample(Slides);
        doc["assets"] = json!({"a_test":{"mime":"image/png","w":4,"h":4}});
        doc["slides"][0]["elements"] = json!([{"type":"image","id":"img","asset":"a_test","frame":{"x":0,"y":0,"w":400,"h":400}}]);
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(4, 4, image::Rgba([255, 0, 0, 255]))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let bytes = Arc::new(png.into_inner());
        let images = Artwork::from([(
            "a_test".to_owned(),
            crate::live::Raster {
                bytes: bytes.clone(),
                jpeg: false,
                width: 4,
                height: 4,
            },
        )]);
        let svg = artwork::render(Slides, &doc, 0, &images).unwrap();
        assert!(svg.contains("data:image/png"));
        let pixels = artwork::preview(Slides, &doc, 0, &images).unwrap();
        assert_eq!(pixels.get_pixel(100, 100).0, [0, 0, 255, 255]);
        assert_ne!(pixels.get_pixel(500, 500).0, [0, 0, 255, 255]);
        let pptx = export_pptx(sl::sl_parse_deck(doc.to_string()).unwrap(), &images);
        assert!(pptx.windows(bytes.len()).any(|b| b == bytes.as_slice()));
    }
    #[test]
    fn scenes_render_and_round_trip() {
        for p in [Slides, Designs] {
            let mut doc = sample(p);
            assert!(
                artwork::render(p, &doc, 0, &Artwork::new())
                    .unwrap()
                    .contains("<path")
            );
            let pixels = artwork::preview(p, &doc, 0, &Artwork::new()).unwrap();
            assert!(pixels.pixels().filter(|v| v[2] < 150 && v[3] > 0).count() > 1000);
            assert!(artwork::render(p, &doc, 7, &Artwork::new()).is_none());
            assert_eq!(append_page(p, &mut doc).unwrap(), 1);
            assert!(editable_body(p, &doc.to_string()).is_ok());
            assert!(editable_body(p, "{").is_err());
        }
    }
    #[test]
    fn versioned_writes_require_valid_document_keys() {
        let v = json!({"chat_id":"chat","id":"abc"});
        assert_eq!(
            save_path(Slides, &v).unwrap(),
            "chats/chat/canvases/abc/versions"
        );
        assert_eq!(save_path(Designs, &v).unwrap(), "designs/abc/versions");
        assert!(save_path(Designs, &json!({"id":"../other"})).is_none());
        let data = version_payload(4, "draft".into());
        assert_eq!(data["base_seq"], 4);
        assert_eq!(data["base_version"], 4);
    }
}
