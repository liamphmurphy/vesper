use super::*;
use crate::live::Artwork;
use crate::shell::style as hig;
use std::sync::Arc;
use vesper_client_scenes::{designs as ds, slides as sl};
mod artwork;
mod author;
mod layout;
pub(in crate::shell) mod manipulation;
mod mockup;
mod prototype;
mod studio;

pub(in crate::shell) struct DocumentView {
    pub(in crate::shell) kind: Destination,
    pub(in crate::shell) id: String,
    seq: i64,
    source: String,
    pub(in crate::shell) json: Value,
    pub(in crate::shell) index: usize,
    images: Artwork,
    image: Option<Arc<RenderImage>>,
    presenting: bool,
    jump: String,
    shortcuts: bool,
    pub(in crate::shell) canvas: manipulation::CanvasState,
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
// The plain-text field cannot express run boundaries. Keep every existing
// paragraph and run, including unknown attributes. Refuse ambiguous edits.
fn edit_paragraphs(value: &mut Value, text: &str) -> Result<(), String> {
    let mut next = value.clone();
    let paragraphs = next.as_array_mut().ok_or("Invalid text layer")?;
    let lines = text.split('\n').collect::<Vec<_>>();
    if paragraphs.len() != lines.len() {
        if paragraphs.len() != 1
            || paragraphs[0]["runs"]
                .as_array()
                .is_none_or(|r| r.len() != 1)
        {
            return Err(
                "To preserve formatted paragraphs, edit one line at a time or use Source.".into(),
            );
        }
        paragraphs.resize(lines.len(), paragraphs[0].clone());
    }
    for (p, new) in paragraphs.iter_mut().zip(lines) {
        let runs = p["runs"].as_array_mut().ok_or("Invalid text runs")?;
        let old = runs.iter().map(|r| field(r, "text")).collect::<String>();
        if old == new {
            continue;
        }
        if runs.is_empty() {
            runs.push(json!({"text":new}));
            continue;
        }
        let start = old
            .chars()
            .zip(new.chars())
            .take_while(|(a, b)| a == b)
            .count();
        let len = old.chars().count();
        let tail = old
            .chars()
            .rev()
            .zip(new.chars().rev())
            .take((len.min(new.chars().count())) - start)
            .take_while(|(a, b)| a == b)
            .count();
        let mut offset = 0;
        let mut changed = false;
        for run in runs {
            let s = field(run, "text");
            let end = offset + s.chars().count();
            if start >= offset && start <= end && len - tail <= end {
                let before = s.chars().take(start - offset);
                let replacement = new
                    .chars()
                    .skip(start)
                    .take(new.chars().count() - start - tail);
                let after = s.chars().skip(len - tail - offset);
                run["text"] = json!(before.chain(replacement).chain(after).collect::<String>());
                changed = true;
                break;
            }
            offset = end;
        }
        if !changed {
            return Err("The change spans multiple styles. Save one styled section at a time to preserve formatting.".into());
        }
    }
    *value = next;
    Ok(())
}

#[cfg(test)]
#[core::prelude::v1::test]
fn mixed_text_preserves_attributes_and_rejects_ambiguous_changes() {
    let mut ps = json!([{"indent":2,"runs":[{"text":"A ","bold":true},{"text":"café","link":"page"}]},{"runs":[{"text":"end"}]}]);
    edit_paragraphs(&mut ps, "A cafés\nend").unwrap();
    assert_eq!(ps[0]["runs"][1], json!({"text":"cafés","link":"page"}));
    assert_eq!(ps[0]["indent"], 2);
    let before = ps.clone();
    assert!(edit_paragraphs(&mut ps, "other\nend").is_err());
    assert_eq!(before, ps);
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
fn visible_slide(body: &Value, index: usize, reverse: bool) -> Option<usize> {
    let slides = array(body, "slides");
    let visible = |i: &usize| slides[*i]["hidden"] != true;
    if reverse {
        (0..slides.len().min(index.saturating_add(1)))
            .rev()
            .find(visible)
    } else {
        (index..slides.len()).find(visible)
    }
}
impl DocumentView {
    fn show(&mut self, p: Destination, index: usize) {
        let index = if p == Slides && self.presenting {
            let reverse = index == usize::MAX || (index > 0 && index < self.index);
            let next = visible_slide(&self.json, index, reverse);
            let Some(i) = next
                .or_else(|| visible_slide(&self.json, self.index, true))
                .or_else(|| visible_slide(&self.json, 0, false))
            else {
                self.image = None;
                return;
            };
            i
        } else {
            index
        };
        if index != self.index {
            self.canvas.selected = None;
        }
        self.index = index.min(array(&self.json, page_key(p)).len().saturating_sub(1));
        self.canvas.bounds = self.canvas_bounds();
        self.image = artwork::preview(p, &self.json, self.index, &self.images)
            .map(|pixels| Arc::new(RenderImage::new(vec![image::Frame::new(pixels)])))
    }
}
impl Workspace {
    pub(in crate::shell) fn presentation_key(
        &mut self,
        e: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(Route::Page(p @ (Slides | Designs | Canvases))) = self.route() else {
            return;
        };
        if self.palette.is_some()
            || self.searching
            || self.account.showing
            || self.hub.tools.sheet.is_some()
            || self.hub.tools.form.is_some()
        {
            return;
        }
        if e.keystroke.modifiers.secondary(cx) && !e.keystroke.modifiers.alt {
            match (e.keystroke.key.as_str(), e.keystroke.modifiers.shift) {
                ("z", false) => {
                    if let Some(doc) = self
                        .hub
                        .tools
                        .pages
                        .document
                        .as_mut()
                        .filter(|d| d.kind == p && !d.presenting)
                    {
                        doc.undo_layer();
                        self.schedule_document_autosave(w, cx);
                        cx.stop_propagation();
                        cx.notify();
                    }
                    return;
                }
                ("z", true) | ("y", false) => {
                    if let Some(doc) = self
                        .hub
                        .tools
                        .pages
                        .document
                        .as_mut()
                        .filter(|d| d.kind == p && !d.presenting)
                    {
                        doc.redo_layer();
                        self.schedule_document_autosave(w, cx);
                        cx.stop_propagation();
                        cx.notify();
                    }
                    return;
                }
                _ => {}
            }
        }
        if p == Canvases || e.keystroke.modifiers != Modifiers::default() {
            return;
        }
        let Some(doc) = self
            .hub
            .tools
            .pages
            .document
            .as_mut()
            .filter(|d| d.kind == p)
        else {
            return;
        };
        if !doc.presenting {
            if self.hub.busy || self.hub.confirmation.is_some() {
                return;
            }
            let Some(i) = doc.canvas.selected else { return };
            let unit = if doc.canvas.snap { 8. } else { 1. };
            match e.keystroke.key.as_str() {
                "escape" => doc.canvas.selected = None,
                "left" => {
                    manipulation::move_layer(doc, i, false, -unit, 0.);
                    self.schedule_document_autosave(w, cx);
                }
                "right" => {
                    manipulation::move_layer(doc, i, false, unit, 0.);
                    self.schedule_document_autosave(w, cx);
                }
                "up" => {
                    manipulation::move_layer(doc, i, false, 0., -unit);
                    self.schedule_document_autosave(w, cx);
                }
                "down" => {
                    manipulation::move_layer(doc, i, false, 0., unit);
                    self.schedule_document_autosave(w, cx);
                }
                _ => return,
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if doc.canvas.playback.is_some() {
            match e.keystroke.key.as_str() {
                "escape" => {
                    doc.canvas.playback = None;
                    doc.presenting = false
                }
                "left" | "backspace" => self.prototype_go("back", cx),
                "home" => self.prototype_go("restart", cx),
                _ => return,
            }
            cx.stop_propagation();
            cx.notify();
            return;
        }
        match e.keystroke.key.as_str() {
            "left" | "up" | "pageup" => doc.show(p, doc.index.saturating_sub(1)),
            "space" | "right" | "down" | "pagedown" => doc.show(p, doc.index + 1),
            "home" => {
                if let Some(first) = visible_slide(&doc.json, 0, false) {
                    doc.show(p, first)
                }
            }
            "?" | "/" => doc.shortcuts = !doc.shortcuts,
            "escape" if doc.shortcuts => doc.shortcuts = false,
            key if key.len() == 1 && key.as_bytes()[0].is_ascii_digit() => {
                if doc.jump.len() < 4 {
                    doc.jump.push_str(key)
                }
            }
            "enter" | "return" if !doc.jump.is_empty() => {
                let target = std::mem::take(&mut doc.jump)
                    .parse::<usize>()
                    .unwrap_or(1)
                    .saturating_sub(1);
                let next = array(&doc.json, "slides")
                    .iter()
                    .enumerate()
                    .filter(|(_, v)| v["hidden"] != true)
                    .nth(target)
                    .map(|(i, _)| i);
                if let Some(i) = next {
                    doc.show(p, i)
                }
            }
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
        let staged = old.filter(|d| !d.canvas.undo.is_empty()).map(draft_json);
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
            canvas: manipulation::CanvasState::default(),
            jump: String::new(),
            shortcuts: false,
            presenting: old.map_or(self.hub.tools.pages.present, |d| d.presenting),
        };
        let key = (p, d.id.clone());
        let mut should_autosave = false;
        let pages = &mut self.hub.tools.pages;
        if let Some(saved) = staged.or_else(|| pages.recovered.remove(&key)) {
            let mine_val = &saved["body"];
            let base_str = saved["base_source"].as_str().unwrap_or("");
            let differs = if p == Canvases {
                saved["source_text"].as_str().is_some_and(|s| s != d.source)
            } else {
                *mine_val != d.json
            };
            if differs && n(&saved, "seq") != seq {
                let mine_owned = if p == Canvases {
                    saved["source_text"].as_str().unwrap_or("").to_owned()
                } else {
                    mine_val.to_string()
                };
                if let Some(merged_body) =
                    try_three_way_merge_document(p, base_str, &mine_owned, &d.source)
                {
                    d.index = n(&saved, "index") as usize;
                    if p == Canvases {
                        d.canvas
                            .undo
                            .push(manipulation::LayerEdit::Text(d.source.clone()));
                        d.source = merged_body;
                    } else if let Ok(parsed) = serde_json::from_str::<Value>(&merged_body) {
                        d.stage_structure(parsed);
                    }
                    d.presenting = false;
                    should_autosave = true;
                } else {
                    pages.incoming.insert(
                        key.clone(),
                        json!({"seq":seq,"body":if p == Canvases { json!(d.source) } else { d.json.clone() }}),
                    );
                    d.seq = n(&saved, "seq");
                    d.index = n(&saved, "index") as usize;
                    if p == Canvases {
                        if let Some(txt) = saved["source_text"].as_str() {
                            d.canvas
                                .undo
                                .push(manipulation::LayerEdit::Text(d.source.clone()));
                            d.source = txt.to_owned();
                        }
                    } else {
                        d.stage_structure(mine_val.clone());
                    }
                    d.presenting = false;
                }
            } else if differs {
                d.index = n(&saved, "index") as usize;
                if p == Canvases {
                    if let Some(txt) = saved["source_text"].as_str() {
                        d.canvas
                            .undo
                            .push(manipulation::LayerEdit::Text(d.source.clone()));
                        d.source = txt.to_owned();
                    }
                } else {
                    d.stage_structure(mine_val.clone());
                }
                d.presenting = false;
            }
        }
        d.show(p, d.index);
        let seq = d.seq;
        let keys: Vec<_> = d.json["assets"]
            .as_object()
            .into_iter()
            .flat_map(|v| v.keys().cloned())
            .collect();
        let id = d.id.clone();
        self.hub.tools.pages.document = Some(d);
        if should_autosave {
            self.hub.notice = Some("Merged server changes automatically".into());
            self.schedule_document_autosave(w, cx);
        }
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

    pub(in crate::shell::hub::tools) fn schedule_document_autosave(
        &mut self,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let Some(doc) = self.hub.tools.pages.document.as_mut() else {
            return;
        };
        if doc.canvas.undo.is_empty()
            || self
                .hub
                .tools
                .pages
                .incoming
                .contains_key(&(doc.kind, doc.id.clone()))
        {
            return;
        }
        doc.canvas.autosave_epoch = doc.canvas.autosave_epoch.wrapping_add(1);
        let epoch = doc.canvas.autosave_epoch;
        let kind = doc.kind;
        let id = doc.id.clone();
        let acct_epoch = self.account.epoch;
        cx.spawn_in(w, async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(900))
                .await;
            let _ = this.update_in(cx, |ws, w, cx| {
                if ws.account.epoch != acct_epoch || ws.hub.busy || ws.desktop.offline {
                    return;
                }
                let Some((seq, payload_str)) = ws
                    .hub
                    .tools
                    .pages
                    .document
                    .as_ref()
                    .filter(|d| {
                        d.kind == kind
                            && d.id == id
                            && d.canvas.autosave_epoch == epoch
                            && !d.canvas.undo.is_empty()
                    })
                    .map(|d| {
                        (
                            d.seq,
                            if kind == Canvases {
                                d.source.clone()
                            } else {
                                d.json.to_string()
                            },
                        )
                    })
                else {
                    return;
                };
                if !ws.hub.tools.pages.incoming.contains_key(&(kind, id)) {
                    let _ = ws.save_version(kind, seq, payload_str, w, cx);
                }
            });
        })
        .detach();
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
    pub(in crate::shell) fn export_artwork(
        &self,
        name: String,
        bytes: Vec<u8>,
        w: &mut Window,
        cx: &mut Cx,
    ) {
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
            let content = format!("/api/v1/artifacts/{id}/versions/{version}/content");
            let current_image = self.media.picture(&content).ok().flatten();
            if v["type"] == "mockup" {
                let artifact = id.to_string();
                let ver = version.to_string();
                actions = actions.child(link("edit-svg", "Edit SVG…", cx, move |s, w, cx| {
                    s.edit_svg(artifact.clone(), ver.clone(), w, cx)
                }));
                if let Some(image) = current_image.clone() {
                    let key = version.to_owned();
                    let bounds = Rc::new(std::cell::Cell::new(Bounds::<Pixels>::default()));
                    let mark = bounds.clone();
                    let dims = image::ImageReader::new(std::io::Cursor::new(&image.bytes))
                        .with_guessed_format()
                        .ok()
                        .and_then(|r| r.into_dimensions().ok());
                    let pin = self
                        .hub
                        .tools
                        .pages
                        .pin
                        .as_ref()
                        .filter(|(k, _, _)| k == version);
                    if let Some((width, height)) = dims {
                        let zoomed = self.hub.tools.pages.zoom_mockup;
                        d = d
                            .child(
                                row()
                                    .flex_wrap()
                                    .child(muted(
                                        "Click the current mockup to attach your review note.",
                                    ))
                                    .child(link(
                                        "mockup-zoom",
                                        if zoomed { "Fit" } else { "200%" },
                                        cx,
                                        |s, _, _| {
                                            s.hub.tools.pages.zoom_mockup =
                                                !s.hub.tools.pages.zoom_mockup
                                        },
                                    )),
                            )
                            .child(
                                div()
                                    .id("pin-viewport")
                                    .w_full()
                                    .max_h(px(620.))
                                    .overflow_scroll()
                                    .child(
                                        div()
                                            .relative()
                                            .id("pin-target")
                                            .flex_shrink_0()
                                            .w(relative(if zoomed { 2. } else { 1. }))
                                            .aspect_ratio(width as f32 / height as f32)
                                            .child(img(image).size_full())
                                            .child(
                                                canvas(move |b, _, _| mark.set(b), |_, _, _, _| {})
                                                    .absolute()
                                                    .inset_0(),
                                            )
                                            .when_some(pin, |d, (_, x, y)| {
                                                d.child(
                                                    div()
                                                        .absolute()
                                                        .left(relative(*x))
                                                        .top(relative(*y))
                                                        .size(px(16.))
                                                        .rounded_full()
                                                        .bg(rgb(BLUE))
                                                        .ml(px(-8.))
                                                        .mt(px(-8.))
                                                        .border_2()
                                                        .border_color(rgb(TEXT)),
                                                )
                                            })
                                            .on_click(cx.listener(
                                                move |s, e: &ClickEvent, _, cx| {
                                                    let b = bounds.get();
                                                    let pos = e.position() - b.origin;
                                                    s.hub.tools.pages.pin = Some((
                                                        key.clone(),
                                                        (f32::from(pos.x)
                                                            / f32::from(b.size.width))
                                                        .clamp(0., 1.),
                                                        (f32::from(pos.y)
                                                            / f32::from(b.size.height))
                                                        .clamp(0., 1.),
                                                    ));
                                                    cx.notify()
                                                },
                                            )),
                                    ),
                            );
                        if pin.is_some() {
                            actions =
                                actions.child(link("clear-pin", "Remove pin", cx, |s, _, _| {
                                    s.hub.tools.pages.pin = None
                                }));
                        }
                    }
                }

                for (action, label) in [
                    ("approved", "Approve…"),
                    ("changes_requested", "Request changes…"),
                ] {
                    let path = format!("artifacts/{id}/versions/{version}/review");
                    let pin = self
                        .hub
                        .tools
                        .pages
                        .pin
                        .as_ref()
                        .filter(|(k, _, _)| k == version)
                        .map(|(_, x, y)| (*x, *y));
                    let expected = version.to_string();
                    actions = actions.child(link(action, label, cx, move |s, w, cx| {
                        let path = path.clone();
                        let expected = expected.clone();
                        s.form(
                            "Review the current mockup · this may resume waiting runs",
                            "Submit review",
                            vec![area("Review note", "")],
                            w,
                            cx,
                            move |s, f, w, cx| {
                                if s.hub.data("Artifact")["current_version"]["id"] != expected {
                                    return Err(
                                        "Version changed. Review the latest version.".into()
                                    );
                                }
                                let mut data = json!({"decision":action,"note":f["Review note"]});
                                if let Some((x, y)) = pin {
                                    let text = required(&f["Review note"])?;
                                    if text.chars().count() > 500 {
                                        return Err(
                                            "Use up to 500 characters for a pinned comment.".into(),
                                        );
                                    }
                                    data["pins"] = json!([{"x":x,"y":y,"text":text}]);
                                }
                                s.hub_write(Method::POST, path.clone(), Some(data), w, cx);
                                Ok(())
                            },
                        )
                    }))
                }
            }
            d = d.child(actions);
            if let Some(image) = current_image.as_ref() {
                for older in array(v, "versions") {
                    let prev = field(older, "id");
                    if prev == version || !valid(prev) {
                        continue;
                    }
                    let path = format!("/api/v1/artifacts/{id}/versions/{prev}/content");
                    if let Ok(Some(old)) = self.media.picture(&path) {
                        d = d.child(
                            stack()
                                .id(format!("compare-{prev}"))
                                .child(muted(format!("v{}   /   current", n(older, "seq"))))
                                .child(rich::comparison(old, image.clone())),
                        );
                    }
                }
            }
            if current_image.is_none() || v["type"] != "mockup" {
                d = d.child(self.preview_card(
                    "Preview current version".into(),
                    format!("/api/v1/artifacts/{id}/versions/{version}/content"),
                    false,
                    cx,
                ))
            }
        }
        d = d.child(label("Versions"));
        for version in array(v, "versions") {
            let ver = field(version, "id");
            if valid(ver) && ver != field(current, "id") {
                let path = format!("/api/v1/artifacts/{id}/versions/{ver}/content");
                d = d.child(self.preview_card(
                    format!("Compare v{} with current", n(version, "seq")),
                    path,
                    false,
                    cx,
                ));
            }
            for pin in array(&version["review"], "pins") {
                d = d.child(muted(format!(
                    "v{} · {:.0}%, {:.0}% · {}",
                    n(version, "seq"),
                    pin["x"].as_f64().unwrap_or_default() * 100.,
                    pin["y"].as_f64().unwrap_or_default() * 100.,
                    field(pin, "text")
                )))
            }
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
            let mut top = row().flex_wrap().child(self.page_heading(p, cx));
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
                        move |s, w, cx| s.new_scene(p, w, cx),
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
            .child(chip(format!("v{seq}"), BLUE))
            .child(chat(string(v, "chat_id"), cx));
        if let Some(remote) = self.hub.tools.pages.incoming.get(&(p, id.to_string())) {
            let local = doc.json.clone();
            let incoming = remote.clone();
            let key = (p, id.to_string());
            return d.child(actions).child(card().child(label("Newer version available · local draft protected"))
                .child(link("resolve-draft","Compare versions…",cx,move|s,w,cx|{
                    let mut sh=Sheet::new("Resolve conflicting edits","Copy changes between versions before choosing. Keeping the draft stages it for an explicit save.")
                        .area("Latest version",serde_json::to_string_pretty(&incoming["body"]).unwrap(),w,cx)
                        .area("My draft",serde_json::to_string_pretty(&local).unwrap(),w,cx)
                        .action("Save draft copy…",move|s,f,w,cx|{
                            let body=editable_body(p,&f[1])?;
                            s.export_artwork(if p==Slides{"Slides draft.json"}else{"Design draft.json"}.into(),body.into_bytes(),w,cx);
                            Ok(())
                        });
                    for keep in [true,false]{
                        let incoming=incoming.clone();let key=key.clone();
                        sh=sh.action(if keep{"Keep edited draft"}else{"Discard draft and reload"},move|s,f,_,cx|{
                            let pages=&mut s.hub.tools.pages;
                            if pages.incoming.get(&key)!=Some(&incoming){return Err("Compare again with the latest version.".into())}
                            let d=pages.document.as_mut().filter(|d| d.id==key.1&&d.kind==p).ok_or("Document changed")?;
                            let body=if keep{Some(read_json(&editable_body(p,&f[1])?)?)}else{None};
                            d.seq=n(&incoming,"seq");d.json=incoming["body"].clone();d.source=d.json.to_string();d.canvas=Default::default();
                            if let Some(body)=body{d.stage_structure(body)}else{d.show(p,d.index)}
                            pages.incoming.remove(&key);s.close_sheet(cx);Ok(())
                        })
                    }
                    s.show_sheet(sh,w,cx)
                })));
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
        if !doc.presenting && matches!(p, Slides | Designs) {
            actions = actions.child(link(
                "scene-options",
                "Document tools…",
                cx,
                Self::scene_tools,
            ));
            if p == Designs {
                let settings = &v["settings"];
                actions = actions.child(muted(if settings["persona_paused"] == true {
                    "Persona paused"
                } else if settings["direct_edit"] == true {
                    "Persona can edit directly"
                } else {
                    "Persona changes need review"
                }))
            }
        }
        if !doc.presenting && p == Slides {
            actions = actions
                .child(link(
                    "arrange",
                    "Insert & arrange…",
                    cx,
                    Self::arrange_slide,
                ))
                .child(link(
                    "slide-format",
                    "Notes & layout…",
                    cx,
                    Self::slide_format,
                ))
        }
        if !doc.presenting && p == Designs {
            actions = actions
                .child(link("wire", "Interactions…", cx, Self::prototype_links))
                .child(link(
                    "layer-organizer",
                    "Organize…",
                    cx,
                    Self::organize_design,
                ))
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
                if p == Canvases {
                    s.export_artwork(format!("{name}.md"), doc.source.as_bytes().to_vec(), w, cx)
                } else {
                    s.export_studio(name.clone(), w, cx)
                }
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
        for (i, page) in pages.iter().enumerate() {
            let hidden = p == Slides && page["hidden"] == true;
            if hidden && doc.presenting {
                continue;
            }
            bar = bar.child(
                tab(
                    ("panel", i),
                    if hidden {
                        format!("{} · hidden", i + 1)
                    } else {
                        (i + 1).to_string()
                    },
                    i == idx,
                )
                .on_click(cx.listener(move |s, _, _, cx| {
                    if let Some(d) = &mut s.hub.tools.pages.document {
                        d.show(p, i)
                    }
                    cx.notify()
                })),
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
            move |s, w, cx| {
                if let Some(d) = &mut s.hub.tools.pages.document {
                    w.focus(&s.focus, cx);
                    d.presenting ^= true;
                    d.jump.clear();
                    d.shortcuts = false;
                    if p == Slides {
                        d.show(p, d.index)
                    }
                    d.canvas.playback = None;
                    if d.presenting && p == Designs {
                        s.prototype_go("restart", cx)
                    }
                }
            },
        ));
        if doc.presenting
            && let Some(play) = &doc.canvas.playback
        {
            return d.child(actions).child(play.view(width, cx));
        }
        d = d.child(actions).child(bar);
        let h = ((width - 48.) * 0.5625).clamp(200., if doc.presenting { 690. } else { 440. });
        if p == Slides && doc.presenting && visible_slide(&doc.json, 0, false).is_none() {
            return d.child(muted(
                "Every slide is hidden. Exit presentation to show a slide.",
            ));
        }
        if let Some(image) = &doc.image {
            if doc.presenting {
                if p == Slides {
                    if doc.shortcuts {
                        d=d.child(muted("Click or → to advance · ← to go back · Home / End · Number then Return to jump · Esc to exit"))
                    }
                    if !doc.jump.is_empty() {
                        d = d.child(label(format!("Go to slide {}", doc.jump)))
                    }
                    d = d.child(
                        div()
                            .id("advance-slide")
                            .cursor_pointer()
                            .on_click(cx.listener(|s, _, w, cx| {
                                w.focus(&s.focus, cx);
                                if let Some(d) = &mut s.hub.tools.pages.document {
                                    d.show(Slides, d.index + 1);
                                    cx.notify()
                                }
                            }))
                            .child(hig::preview(image.clone(), h).bg(rgb(hig::SUNKEN))),
                    )
                } else {
                    d = d.child(hig::preview(image.clone(), h).bg(rgb(hig::SUNKEN)))
                }
            } else {
                d = d.child(self.manipulate_canvas(doc, width, h, cx))
            }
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
                        .when(p == Designs, |r| {
                            let locked = element["locked"] == true;
                            r.child(link(
                                ("lock-layer", i),
                                if locked { "Unlock" } else { "Lock" },
                                cx,
                                move |s, _, cx| {
                                    if let Some(d) = &mut s.hub.tools.pages.document {
                                        let mut changed = d.json.clone();
                                        changed["pages"][idx]["children"][i]["locked"] =
                                            json!(!locked);
                                        d.stage_structure(changed);
                                        cx.notify()
                                    }
                                },
                            ))
                        })
                        .child(
                            link(("edit-layer", i), "Edit…", cx, move |s, w, cx| {
                                s.layer_form(p, idx, Some(i), w, cx)
                            })
                            .disabled(element["locked"] == true),
                        ),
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
                let proposal = proposal.clone();
                let individual = proposal.clone();
                c = c.child(link(
                    ("review-ops", i),
                    "Review changes…",
                    cx,
                    move |s, w, cx| s.review_proposal(individual.clone(), w, cx),
                ));
                for state in ["accepted", "rejected"] {
                    let decisions = array(&proposal, "ops")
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
        if existing.is_some_and(|v| v["locked"] == true) {
            return;
        }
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
                edit_paragraphs(&mut el["paragraphs"], &f["Text"])?;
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
            jump: String::new(),
            shortcuts: false,
            presenting: false,
            canvas: Default::default(),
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

    #[test]
    fn three_way_merge_and_redo_round_trip_slides_designs_and_canvases() {
        // Slides: non-overlapping edits across slides 0 and 1 auto-merge; redo restores undone edit.
        let mut base_deck = sample(Slides);
        append_page(Slides, &mut base_deck).unwrap();
        let mut mine_deck = base_deck.clone();
        mine_deck["slides"][0]["notes"] = json!("Speaker notes from local draft");
        let mut theirs_deck = base_deck.clone();
        theirs_deck["slides"][1]["notes"] = json!("Speaker notes from server");
        let merged_deck_str = try_three_way_merge_document(
            Slides,
            &base_deck.to_string(),
            &mine_deck.to_string(),
            &theirs_deck.to_string(),
        )
        .expect("non-overlapping slide edits should 3-way merge cleanly");
        let merged_deck: Value = serde_json::from_str(&merged_deck_str).unwrap();
        assert_eq!(
            merged_deck["slides"][0]["notes"],
            "Speaker notes from local draft"
        );
        assert_eq!(
            merged_deck["slides"][1]["notes"],
            "Speaker notes from server"
        );

        let mut doc_view = DocumentView {
            kind: Slides,
            id: "deck-1".into(),
            seq: 1,
            source: base_deck.to_string(),
            json: base_deck.clone(),
            index: 0,
            images: Artwork::new(),
            image: None,
            presenting: false,
            jump: String::new(),
            shortcuts: false,
            canvas: Default::default(),
        };
        doc_view.stage_structure(mine_deck.clone());
        assert_eq!(
            doc_view.json["slides"][0]["notes"],
            "Speaker notes from local draft"
        );
        doc_view.undo_layer();
        assert_eq!(
            doc_view.json["slides"][0]["notes"],
            base_deck["slides"][0]["notes"]
        );
        assert_eq!(doc_view.canvas.redo.len(), 1);
        doc_view.redo_layer();
        assert_eq!(
            doc_view.json["slides"][0]["notes"],
            "Speaker notes from local draft"
        );

        // Designs: non-overlapping node additions across pages auto-merge via ds_merge_designs.
        let mut base_design = sample(Designs);
        append_page(Designs, &mut base_design).unwrap();
        let mut mine_design = base_design.clone();
        mine_design["pages"][0]["name"] = json!("Local Page 1");
        let mut theirs_design = base_design.clone();
        theirs_design["pages"][1]["name"] = json!("Remote Page 2");
        let merged_design_str = try_three_way_merge_document(
            Designs,
            &base_design.to_string(),
            &mine_design.to_string(),
            &theirs_design.to_string(),
        )
        .expect("non-overlapping design edits should 3-way merge cleanly");
        let merged_design: Value = serde_json::from_str(&merged_design_str).unwrap();
        assert_eq!(merged_design["pages"][0]["name"], "Local Page 1");
        assert_eq!(merged_design["pages"][1]["name"], "Remote Page 2");

        // Canvases: non-overlapping Markdown sections merge cleanly; same-line conflict returns None.
        let base_md = "# Roadmap\n\nIntro line\n\n## Goals\n\nShip v1";
        let mine_md = "# Roadmap\n\nIntro edited locally\n\n## Goals\n\nShip v1";
        let theirs_md = "# Roadmap\n\nIntro line\n\n## Goals\n\nShip v1 and v1.1";
        let merged_md = try_three_way_merge_document(Canvases, base_md, mine_md, theirs_md)
            .expect("non-overlapping canvas sections should merge");
        assert!(merged_md.contains("Intro edited locally"));
        assert!(merged_md.contains("Ship v1 and v1.1"));

        let conflicting_theirs = "# Roadmap\n\nIntro edited on server\n\n## Goals\n\nShip v1";
        assert!(
            try_three_way_merge_document(Canvases, base_md, mine_md, conflicting_theirs).is_none()
        );
    }
}

fn try_three_way_merge_document(
    p: Destination,
    base_str: &str,
    mine_str: &str,
    theirs_str: &str,
) -> Option<String> {
    if base_str.is_empty() {
        return None;
    }
    match p {
        Slides => {
            let base = sl::sl_parse_deck(base_str.to_owned()).ok()?;
            let mine = sl::sl_parse_deck(mine_str.to_owned()).ok()?;
            let theirs = sl::sl_parse_deck(theirs_str.to_owned()).ok()?;
            let merged = sl::sl_merge_decks(base, mine, theirs)?;
            sl::sl_encode_deck(merged).ok()
        }
        Designs => ds::ds_merge_designs(
            base_str.to_owned(),
            mine_str.to_owned(),
            theirs_str.to_owned(),
        ),
        Canvases => match vesper_client_knowledge::core::folder_sync_three_way::kn_folder_sync_merge_markdown_three_way(
            Some(base_str.to_owned()),
            mine_str.to_owned(),
            theirs_str.to_owned(),
        ) {
            vesper_client_knowledge::core::folder_sync_three_way::KnMarkdownMergeOutcome::Clean {
                merged_content,
            } => Some(merged_content),
            _ => None,
        },
        _ => None,
    }
}

fn draft_json(d: &DocumentView) -> Value {
    json!({
        "kind": d.kind,
        "id": d.id,
        "seq": d.seq,
        "body": d.json,
        "source_text": d.source,
        "base_source": d.source,
        "index": d.index
    })
}
impl Workspace {
    pub(in crate::shell) fn creative_drafts(&self) -> Vec<Value> {
        let p = &self.hub.tools.pages;
        p.recovered
            .values()
            .cloned()
            .chain(
                p.canvas_drafts
                    .values()
                    .chain(p.document.iter())
                    .filter(|d| !d.canvas.undo.is_empty())
                    .map(draft_json),
            )
            .collect()
    }
    pub(in crate::shell) fn restore_creative(&mut self, values: Vec<Value>) {
        for v in values {
            if let Ok(kind @ (Slides | Designs | Canvases)) =
                serde_json::from_value::<Destination>(v["kind"].clone())
                && valid(field(&v, "id"))
                && (kind == Canvases || editable_body(kind, &v["body"].to_string()).is_ok())
            {
                self.hub
                    .tools
                    .pages
                    .recovered
                    .insert((kind, string(&v, "id")), v);
            }
        }
    }
}
#[core::prelude::v1::test]
fn presentation_skips_private_slides() {
    let v = json!({"slides":[{"hidden":true},{},{"hidden":true},{},{"hidden":true}]});
    assert_eq!(visible_slide(&v, 0, false), Some(1));
    assert_eq!(visible_slide(&v, 2, false), Some(3));
    assert_eq!(visible_slide(&v, 2, true), Some(1));
    assert_eq!(visible_slide(&v, usize::MAX, true), Some(3));
    assert_eq!(
        visible_slide(&json!({"slides":[{"hidden":true}]}), 0, false),
        None
    );
    // Audit #07 regression: pressing Home (index 0) from slide 3 when slide 0 is hidden
    // must jump forward to slide 1, not stay stuck on slide 3.
    let mut doc = DocumentView {
        kind: Slides,
        id: "deck-hidden".into(),
        seq: 1,
        source: v.to_string(),
        json: v,
        index: 3,
        images: Artwork::new(),
        image: None,
        presenting: true,
        jump: String::new(),
        shortcuts: false,
        canvas: Default::default(),
    };
    doc.show(Slides, 0);
    assert_eq!(doc.index, 1);
}
