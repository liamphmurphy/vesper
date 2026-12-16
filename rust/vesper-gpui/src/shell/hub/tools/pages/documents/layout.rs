use super::*;
use sl::geometry::{self, SlAlignOp};
use sl::schema::SlideElement;
use std::collections::{HashMap, HashSet};
fn arrange(els: &mut Value, ids: &str, op: &str) -> Result<(), String> {
    let ids: HashSet<_> = ids.lines().map(str::to_owned).collect();
    let mut elements: Vec<SlideElement> =
        serde_json::from_value(els.clone()).map_err(|_| "Cannot read elements.")?;
    let frames: HashMap<_, _> = elements
        .iter()
        .filter(|e| ids.contains(e.id()))
        .map(|e| (e.id().to_string(), e.frame()))
        .collect();
    if frames.is_empty() {
        return Err("Select one or more objects.".into());
    }
    match op {
        "Group" => {
            elements = geometry::group_elements(&elements, &ids)
                .ok_or("Select at least two objects.")?
                .0
        }
        "Ungroup" => elements = geometry::ungroup_elements(&elements, &ids).0,
        _ => {
            let operation = match op {
                "Left" => SlAlignOp::Left,
                "Center" => SlAlignOp::Center,
                "Right" => SlAlignOp::Right,
                "Top" => SlAlignOp::Top,
                "Middle" => SlAlignOp::Middle,
                _ => SlAlignOp::Bottom,
            };
            let bounds = geometry::union_box(&frames.values().copied().collect::<Vec<_>>())
                .ok_or("Missing bounds")?;
            let aligned = geometry::align_frames(&frames, operation, bounds);
            for el in &mut elements {
                if let Some(f) = aligned.get(el.id()) {
                    el.set_frame(*f)
                }
            }
        }
    }
    *els = json!(elements);
    Ok(())
}
fn insert(els: &mut Value, shape: &str) -> Result<(), String> {
    let list = els.as_array_mut().ok_or("Select a slide.")?;
    let xy = 48 + 20 * (list.len() % 9);
    let mut el = if shape == "line" {
        json!({"type":"line","stroke":"#7155cf","strokeWidth":4,"frame":{"x":xy,"y":xy,"w":180,"h":1}})
    } else {
        json!({"type":"shape","shape":shape,"fill":"#7155cf","frame":{"x":xy,"y":xy,"w":160,"h":96}})
    };
    el["id"] = json!(sl::sl_new_id("e".into()));
    list.push(el);
    Ok(())
}
impl Workspace {
    pub(super) fn arrange_slide(&mut self, w: &mut Window, cx: &mut Cx) {
        let Some(doc) = &self.hub.tools.pages.document else {
            return;
        };
        let stamp = (doc.id.clone(), doc.seq, doc.index);
        let original = doc.json.clone();
        let els = array(&original["slides"][doc.index], "elements");
        let opts = els
            .iter()
            .enumerate()
            .map(|(i, o)| {
                (
                    string(o, "id"),
                    format!(
                        "{} · {}  ({}, {})",
                        i + 1,
                        field(o, "type"),
                        o["frame"]["x"],
                        o["frame"]["y"]
                    ),
                )
            })
            .collect();
        let sel = doc
            .canvas
            .selected
            .and_then(|i| els.get(i))
            .map(|o| string(o, "id"))
            .into_iter()
            .collect();
        let mut sh = Sheet::new(
            "Insert and arrange",
            "Select several objects to align them. Choose Save version to publish your edits.",
        )
        .choices(
            "New object",
            [
                ("rect", "Rectangle"),
                ("roundRect", "Rounded rectangle"),
                ("ellipse", "Ellipse"),
                ("triangle", "Triangle"),
                ("diamond", "Diamond"),
                ("rightArrow", "Arrow"),
                ("line", "Line"),
            ]
            .into_iter()
            .map(|(k, v)| (k.into(), v.into()))
            .collect(),
            vec!["rect".into()],
            false,
        )
        .choices("Objects", opts, sel, true)
        .pick(
            "Alignment",
            &["Left", "Center", "Right", "Top", "Middle", "Bottom"],
            "Left",
        );
        for op in ["Insert", "Align", "Group", "Ungroup"] {
            let original = original.clone();
            let stamp = stamp.clone();
            sh = sh.action(op, move |s, f, _, cx| {
                let mut body = original.clone();
                let els = &mut body["slides"][stamp.2]["elements"];
                if op == "Insert" {
                    insert(els, &f[0])?
                } else {
                    arrange(els, &f[1], if op == "Align" { &f[2] } else { op })?
                }
                s.stage_edit(&stamp, body, cx)
            })
        }
        self.show_sheet(sh, w, cx)
    }
    pub(super) fn prototype_links(&mut self, w: &mut Window, cx: &mut Cx) {
        let Some(d) = &self.hub.tools.pages.document else {
            return;
        };
        let body = d.json.clone();
        let index = d.index;
        let mut opts = vec![];
        studio::layer_choices(
            &body["pages"][index],
            &format!("/pages/{index}"),
            0,
            &mut opts,
        );
        let selected = d
            .canvas
            .selected
            .map(|i| format!("/pages/{index}/children/{i}"))
            .into_iter()
            .collect();
        let mut sh = Sheet::new(
            "Prototype interactions",
            "Connect a layer to a frame or edit an existing connection.",
        )
        .choices("Source layer", opts, selected, false)
        .action("Add link…", |s, f, w, cx| s.wire(&f[0], None, w, cx));
        let links = array(&body, "links");
        if !links.is_empty() {
            let options = links
                .iter()
                .enumerate()
                .map(|(i, v)| {
                    (
                        i.to_string(),
                        format!(
                            "{} → {} · {}",
                            field(v, "from"),
                            field(v, "to"),
                            field(v, "trigger")
                        ),
                    )
                })
                .collect();
            sh = sh
                .choices("Connections", options, vec!["0".into()], false)
                .action("Edit connection…", |s, f, w, cx| {
                    let i = f[1].parse().map_err(|_| "Select a connection.")?;
                    s.wire("", Some(i), w, cx)
                });
        }
        self.show_sheet(sh, w, cx)
    }
    fn wire(
        &mut self,
        path: &str,
        i: Option<usize>,
        w: &mut Window,
        cx: &mut Cx,
    ) -> Result<(), String> {
        let d = self
            .hub
            .tools
            .pages
            .document
            .as_ref()
            .ok_or("Open a design")?;
        let stamp = (d.id.clone(), d.seq, d.index);
        let mut body = d.json.clone();
        let screens = ds::ds_prototype_screens(body.to_string());
        let options = screens
            .into_iter()
            .map(|v| (v.id, format!("{} · {}", v.page_name, v.name)))
            .collect();
        let idx = if let Some(i) = i {
            if i >= array(&body, "links").len() {
                return Err("Connection changed. Reopen interactions.".into());
            }
            i
        } else {
            let source = body.pointer(required(path)?).ok_or("Select a layer.")?;
            let result = ds::ds_prototype_add_link(body.to_string(), string(source, "id"))
                .ok_or("Create a destination frame first.")?;
            body = read_json(&result.design_json)?;
            array(&body, "links")
                .iter()
                .position(|x| x["id"] == result.id)
                .ok_or("Cannot create link.")?
        };
        let v = &body["links"][idx];
        let mut sh = Sheet::new(
            "Frame connection",
            "Preview the staged design with Present.",
        )
        .choices("Destination", options, vec![string(v, "to")], false)
        .pick(
            "Trigger",
            &["click", "hover", "after-delay"],
            field(v, "trigger"),
        )
        .line(
            "Delay · ms",
            v["delay_ms"].as_i64().unwrap_or(800).to_string(),
            w,
            cx,
        )
        .pick(
            "Transition",
            &[
                "instant",
                "dissolve",
                "slide-left",
                "slide-right",
                "slide-up",
                "slide-down",
                "smart-animate",
            ],
            field(v, "transition"),
        )
        .line(
            "Duration · ms",
            v["duration_ms"].as_i64().unwrap_or(300).to_string(),
            w,
            cx,
        );
        for op in ["Apply", "Remove"] {
            if op == "Remove" && i.is_none() {
                break;
            }
            let stamp = stamp.clone();
            let body = body.clone();
            sh = sh.action(op, move |s, f, _, cx| {
                let mut body = body.clone();
                if op == "Remove" {
                    body["links"]
                        .as_array_mut()
                        .ok_or("Missing links")?
                        .remove(idx);
                } else {
                    let v = &mut body["links"][idx];
                    v["to"] = json!(required(&f[0])?);
                    v["trigger"] = json!(f[1]);
                    v["transition"] = json!(f[3]);
                    if f[1] == "after-delay" {
                        v["delay_ms"] = json!(number(&f[2], 0, 60000)?)
                    } else if let Some(obj) = v.as_object_mut() {
                        obj.remove("delay_ms");
                    }
                    v["duration_ms"] = json!(number(&f[4], 0, 5000)?);
                }
                s.stage_edit(&stamp, body, cx)
            })
        }
        self.show_sheet(sh, w, cx);
        Ok(())
    }
}
#[core::prelude::v1::test]
fn arrange_round_trip() {
    let mut elements = json!([]);
    for shape in ["roundRect", "line", "ellipse"] {
        insert(&mut elements, shape).unwrap()
    }
    let ids = elements
        .as_array()
        .unwrap()
        .iter()
        .map(|v| string(v, "id"))
        .collect::<Vec<_>>()
        .join("\n");
    arrange(&mut elements, &ids, "Left").unwrap();
    assert_eq!(elements[0]["frame"]["x"], elements[1]["frame"]["x"]);
    arrange(&mut elements, &ids, "Group").unwrap();
    assert_eq!(elements.as_array().unwrap().len(), 1);
    let group = string(&elements[0], "id");
    arrange(&mut elements, &group, "Ungroup").unwrap();
    assert_eq!(elements.as_array().unwrap().len(), 3);
}
