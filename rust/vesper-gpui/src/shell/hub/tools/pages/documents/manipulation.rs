use super::*;
use std::cell::Cell;

pub(in crate::shell::hub::tools::pages) enum LayerEdit {
    Structure(Value),
    Text(String),
    Geometry(
        usize,
        &'static str,
        Option<Value>,
        &'static str,
        Option<Value>,
    ),
}
#[derive(Default)]
pub(in crate::shell) struct CanvasState {
    pub(in crate::shell) selected: Option<usize>,
    pub(in crate::shell::hub::tools::pages) undo: Vec<LayerEdit>,
    pub(in crate::shell::hub::tools::pages) redo: Vec<(Value, String)>,
    pub(in crate::shell::hub::tools::pages) autosave_epoch: u64,
    pub(in crate::shell) bounds: Option<(f32, f32, f32, f32)>,
    pub(in crate::shell) zoom: Option<f32>,
    pub(super) playback: Option<super::prototype::Playback>,
    pub(super) snap: bool,
}
#[derive(Clone)]
struct DragLayer {
    id: String,
    seq: i64,
    page: usize,
    layer: usize,
    resize: bool,
    offset: Point<Pixels>,
}
impl Render for DragLayer {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        chip(if self.resize { "Resize" } else { "Move" }, BLUE)
    }
}
fn geom(item: &Value, p: Destination) -> &Value {
    if p == Slides { &item["frame"] } else { item }
}
fn elements(p: Destination) -> &'static str {
    if p == Slides { "elements" } else { "children" }
}
fn num(v: &Value, k: &str) -> f32 {
    v[k].as_f64().unwrap_or_default() as f32
}
pub(super) fn move_layer(doc: &mut DocumentView, i: usize, resize: bool, dx: f32, dy: f32) {
    let p = doc.kind;
    let page = doc.index;
    let items = &doc.json[page_key(p)][page][elements(p)];
    let Some(item) = items.get(i) else { return };
    if item["locked"] == true {
        return;
    }
    let frame = geom(item, p);
    let [a, b] = if resize { ["w", "h"] } else { ["x", "y"] };
    let round = |v: f32| {
        if doc.canvas.snap {
            (v / 8.).round() * 8.
        } else {
            v.round()
        }
    };
    let x = if dx == 0. {
        num(frame, a)
    } else {
        round(num(frame, a) + dx)
    };
    let y = if dy == 0. {
        num(frame, b)
    } else {
        round(num(frame, b) + dy)
    };
    if !x.is_finite() || !y.is_finite() {
        return;
    }
    // Keep the draft separate until Save, so intermediate drags never write versions.
    if doc.canvas.undo.len() >= 128 {
        doc.canvas.undo.remove(1);
    }
    doc.canvas.redo.clear();
    doc.canvas.undo.push(LayerEdit::Geometry(
        i,
        a,
        frame.get(a).cloned(),
        b,
        frame.get(b).cloned(),
    ));
    let item = &mut doc.json[page_key(p)][page][elements(p)][i];
    let frame = if p == Slides {
        &mut item["frame"]
    } else {
        item
    };
    frame[a] = json!(if resize { x.max(1.) } else { x });
    frame[b] = json!(if resize { y.max(1.) } else { y });
    doc.canvas.selected = Some(i);
    doc.show(p, page)
}
impl DocumentView {
    pub(super) fn canvas_bounds(&self) -> Option<(f32, f32, f32, f32)> {
        if self.kind == Slides {
            let size = &self.json["size"];
            Some((0., 0., num(size, "w"), num(size, "h")))
        } else if self.kind == Designs {
            let page = &self.json[page_key(self.kind)][self.index];
            let b = ds::ds_layout_page(self.json.to_string(), page.to_string())
                .ok()?
                .box_rect;
            Some((b.x as f32, b.y as f32, b.w as f32, b.h as f32))
        } else {
            None
        }
    }
    pub(super) fn undo_layer(&mut self) {
        let current_snapshot = (self.json.clone(), self.source.clone());
        let (i, a, x, b, y) = match self.canvas.undo.pop() {
            Some(LayerEdit::Structure(previous)) => {
                self.canvas.redo.push(current_snapshot);
                self.json = previous;
                self.canvas.selected = None;
                self.show(self.kind, self.index);
                return;
            }
            Some(LayerEdit::Text(previous_text)) => {
                self.canvas.redo.push(current_snapshot);
                self.source = previous_text;
                return;
            }
            Some(LayerEdit::Geometry(i, a, x, b, y)) => (i, a, x, b, y),
            None => return,
        };
        self.canvas.redo.push(current_snapshot);
        if self.canvas.undo.is_empty() {
            if let Ok(original) = serde_json::from_str(&self.source) {
                self.json = original
            }
        } else {
            let item = &mut self.json[page_key(self.kind)][self.index][elements(self.kind)][i];
            let frame = if self.kind == Slides {
                &mut item["frame"]
            } else {
                item
            };
            if let Some(frame) = frame.as_object_mut() {
                for (key, prev) in [(a, x), (b, y)] {
                    if let Some(prev) = prev {
                        frame.insert(key.into(), prev);
                    } else {
                        frame.remove(key);
                    }
                }
            }
        }
        self.canvas.selected = Some(i);
        self.show(self.kind, self.index)
    }
    pub(super) fn redo_layer(&mut self) {
        let Some((next_json, next_source)) = self.canvas.redo.pop() else {
            return;
        };
        if self.kind == Canvases {
            let prev = std::mem::replace(&mut self.source, next_source);
            self.canvas.undo.push(LayerEdit::Text(prev));
        } else {
            let prev = std::mem::replace(&mut self.json, next_json);
            self.canvas.undo.push(LayerEdit::Structure(prev));
            self.show(self.kind, self.index);
        }
    }
}

impl Workspace {
    pub(super) fn manipulate_canvas(&self, doc: &DocumentView, width: f32, h: f32, cx: &Cx) -> Div {
        let Some(image) = doc.image.clone() else {
            return muted("Preview unavailable");
        };
        let p = doc.kind;
        let page = &doc.json[page_key(p)][doc.index];
        let Some((left, top, w0, h0)) = doc.canvas.bounds else {
            return hig::preview(image, h);
        };
        if w0 <= 0. || h0 <= 0. {
            return hig::preview(image, h);
        }
        let scale = ((width - 76.).max(120.) / w0).min(h / h0) * doc.canvas.zoom.unwrap_or(1.);
        let origin = Rc::new(Cell::new(Point::default()));
        let mark = origin.clone();
        let mut canvas_area = div()
            .relative()
            .w(px(w0 * scale))
            .h(px(h0 * scale))
            .flex_shrink_0()
            .child(
                canvas(move |b, _, _| mark.set(b.origin), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .child(hig::preview(image, h0 * scale));
        for (i, item) in array(page, elements(p)).iter().enumerate() {
            let f = geom(item, p);
            if num(f, "w") <= 0.
                || num(f, "h") <= 0.
                || item["locked"] == true
                || item["hidden"] == true
            {
                continue;
            }
            let active = doc.canvas.selected == Some(i);
            let drag = DragLayer {
                id: doc.id.clone(),
                seq: doc.seq,
                page: doc.index,
                layer: i,
                resize: false,
                offset: Point::default(),
            };
            let handle = DragLayer {
                resize: true,
                ..drag.clone()
            };
            let hit = div()
                .id(("move-layer", i))
                .absolute()
                .left(px((num(f, "x") - left) * scale))
                .top(px((num(f, "y") - top) * scale))
                .w(px(num(f, "w") * scale))
                .h(px(num(f, "h") * scale))
                .border_1()
                .border_color(gpui::transparent_black())
                .hover(|v| v.border_color(rgb(BLUE)))
                .cursor_pointer()
                .on_click(cx.listener(move |s, _, _, cx| {
                    if let Some(d) = s.hub.tools.pages.document.as_mut() {
                        d.canvas.selected = Some(i);
                        cx.notify()
                    }
                }))
                .on_drag(drag, |d, o, _, cx| {
                    cx.new(|_| DragLayer {
                        offset: o,
                        ..d.clone()
                    })
                })
                .when(active, |v| {
                    v.border_color(rgb(BLUE)).child(
                        div()
                            .id(("handle", i))
                            .absolute()
                            .bottom_0()
                            .right_0()
                            .size(px(13.))
                            .bg(rgb(BLUE))
                            .on_drag(handle, |d, o, _, cx| {
                                cx.new(|_| DragLayer {
                                    offset: o,
                                    ..d.clone()
                                })
                            }),
                    )
                });
            canvas_area = canvas_area.child(hit);
        }
        let stage = div()
            .id("layer-stage")
            .w_full()
            .h(px(h))
            .overflow_scroll()
            .bg(rgb(hig::SUNKEN))
            .child(canvas_area)
            .on_drop(cx.listener(move |s, d: &DragLayer, w, cx| {
                if s.hub.busy {
                    return;
                }
                let Some(doc) = s
                    .hub
                    .tools
                    .pages
                    .document
                    .as_mut()
                    .filter(|v| v.id == d.id && v.seq == d.seq && v.index == d.page)
                else {
                    return;
                };
                let Some(item) = doc.json[page_key(p)][d.page][elements(p)].get(d.layer) else {
                    return;
                };
                let f = geom(item, p);
                let pos = w.mouse_position() - origin.get() - d.offset;
                let delta = |x: Pixels, offset: f32, start: f32, len: f32| {
                    (f32::from(x) + if d.resize { 13. } else { 0. }) / scale + offset
                        - start
                        - if d.resize { len } else { 0. }
                };
                move_layer(
                    doc,
                    d.layer,
                    d.resize,
                    delta(pos.x, left, num(f, "x"), num(f, "w")),
                    delta(pos.y, top, num(f, "y"), num(f, "h")),
                );
                s.schedule_document_autosave(w, cx);
                cx.notify()
            }));
        let mut bar = row().flex_wrap();
        for (label, z) in [("Fit", 1.), ("2×", 2.), ("½×", 0.5)] {
            bar = bar.child(link(label, label, cx, move |s, _, _| {
                if let Some(doc) = &mut s.hub.tools.pages.document {
                    doc.canvas.zoom = Some(z)
                }
            }));
        }
        bar = bar.child(link(
            "snap",
            if doc.canvas.snap {
                "✓ Snap 8 px"
            } else {
                "Snap 8 px"
            },
            cx,
            |s, _, _| {
                if let Some(d) = &mut s.hub.tools.pages.document {
                    d.canvas.snap ^= true
                }
            },
        ));
        if let Some(i) = doc.canvas.selected {
            for (label, x, y) in [("←", -1., 0.), ("↑", 0., -1.), ("↓", 0., 1.), ("→", 1., 0.)]
            {
                bar = bar.child(
                    link(label, label, cx, move |s, w, cx| {
                        if let Some(d) = &mut s.hub.tools.pages.document {
                            let a = if d.canvas.snap { 8. } else { 1. };
                            move_layer(d, i, false, x * a, y * a);
                            s.schedule_document_autosave(w, cx);
                        }
                    })
                    .disabled(self.hub.busy),
                );
            }
            if doc.canvas.undo.is_empty() {
                let index = doc.index;
                bar = bar.child(link(
                    "edit-selected",
                    "Edit layer…",
                    cx,
                    move |s, w, cx| s.layer_form(p, index, Some(i), w, cx),
                ))
            }
        }
        if !doc.canvas.undo.is_empty() || !doc.canvas.redo.is_empty() {
            bar = bar
                .child(
                    link("undo-layer", "Undo", cx, |s, w, cx| {
                        if let Some(d) = &mut s.hub.tools.pages.document {
                            d.undo_layer();
                            s.schedule_document_autosave(w, cx);
                        }
                    })
                    .disabled(self.hub.busy || doc.canvas.undo.is_empty()),
                )
                .child(
                    link("redo-layer", "Redo", cx, |s, w, cx| {
                        if let Some(d) = &mut s.hub.tools.pages.document {
                            d.redo_layer();
                            s.schedule_document_autosave(w, cx);
                        }
                    })
                    .disabled(self.hub.busy || doc.canvas.redo.is_empty()),
                )
                .when(!doc.canvas.undo.is_empty(), |b| {
                    b.child(
                        link("save-layer", "Save version", cx, move |s, w, cx| {
                            if let Some(doc) = &s.hub.tools.pages.document
                                && let Err(e) =
                                    s.save_version(p, doc.seq, doc.json.to_string(), w, cx)
                            {
                                s.hub.notice = Some(e)
                            }
                        })
                        .primary()
                        .disabled(self.hub.busy),
                    )
                });
        }
        stack().gap_2().child(bar).child(stage).child(muted(
            "Select a layer to move it. Drag its lower-right handle to resize.",
        ))
    }
}

#[cfg(all(test, feature = "snapshots"))]
#[core::prelude::v1::test]
fn slide_and_design_geometry_round_trip_without_touching_other_fields() {
    for kind in [Slides, Designs] {
        let original = sample(kind);
        let mut doc = DocumentView {
            kind,
            id: "sample".into(),
            seq: 3,
            source: original.to_string(),
            json: original.clone(),
            index: 0,
            images: Artwork::new(),
            image: None,
            presenting: false,
            jump: String::new(),
            shortcuts: false,
            canvas: CanvasState::default(),
        };
        let mut locked = original.clone();
        locked[page_key(kind)][0][elements(kind)][0]["locked"] = json!(true);
        doc.stage_structure(locked.clone());
        move_layer(&mut doc, 0, false, 10., -5.);
        move_layer(&mut doc, 0, true, 20., 12.);
        assert_eq!(doc.json, locked);
        assert_eq!(doc.canvas.undo.len(), 1);
        doc.undo_layer();
        assert_eq!(doc.json, original);
        move_layer(&mut doc, 0, false, 10., -5.);
        let moved = doc.json.clone();
        assert_ne!(moved, original);
        move_layer(&mut doc, 0, true, 20., 12.);
        assert_ne!(doc.json, moved);
        doc.undo_layer();
        assert_eq!(doc.json, moved);
        doc.undo_layer();
        assert_eq!(doc.json, original);
        assert!(doc.canvas.undo.is_empty());
    }
}
