//! Starter designs (port of `server/internal/design/starters.go`).

use serde_json::{Map, Value, json};
use vesper_core::error::AppError;

use super::ops::new_id;
use super::schema::{Doc, finish, str_field};

/// Starters a new design can start from, in chooser order.
pub const STARTERS: &[&str] = &["blank", "mobile-flow", "web-flow", "diagram", "wireframe"];

fn text_node(t: &str, size: f64, weight: f64, w: f64) -> Value {
    let mut run = Map::new();
    run.insert("text".into(), Value::String(t.to_owned()));
    run.insert("size".into(), json!(size));
    if weight != 400.0 {
        run.insert("weight".into(), json!(weight));
    }
    json!({
        "id": new_id("n"),
        "type": "text",
        "x": 0.0,
        "y": 0.0,
        "w": w,
        "h": size * 1.2,
        "sizing": {"h": "hug"},
        "paragraphs": [{"runs": [Value::Object(run)]}]
    })
}

fn frame_node(name: &str, preset: &str, x: f64, w: f64, h: f64, kids: Vec<Value>) -> Value {
    let mut f = Map::new();
    f.insert("id".into(), Value::String(new_id("n")));
    f.insert("type".into(), Value::String("frame".into()));
    f.insert("name".into(), Value::String(name.to_owned()));
    f.insert("x".into(), json!(x));
    f.insert("y".into(), json!(0.0));
    f.insert("w".into(), json!(w));
    f.insert("h".into(), json!(h));
    f.insert("fill".into(), Value::String("#FFFFFF".into()));
    f.insert("clip".into(), Value::Bool(true));
    f.insert("children".into(), Value::Array(kids));
    f.insert(
        "auto_layout".into(),
        json!({"direction": "vertical", "gap": 16.0, "padding": [24.0, 24.0, 24.0, 24.0]}),
    );
    if !preset.is_empty() {
        f.insert("preset".into(), Value::String(preset.to_owned()));
    }
    Value::Object(f)
}

fn box_node(name: &str, w: f64, h: f64) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("id".into(), Value::String(new_id("n")));
    m.insert("type".into(), Value::String("shape".into()));
    m.insert("shape".into(), Value::String("roundRect".into()));
    m.insert("name".into(), Value::String(name.to_owned()));
    m.insert("x".into(), json!(0.0));
    m.insert("y".into(), json!(0.0));
    m.insert("w".into(), json!(w));
    m.insert("h".into(), json!(h));
    m.insert("radius".into(), json!(8.0));
    m.insert("fill".into(), Value::String("#E8E8EE".into()));
    m
}

fn flow_frames(preset: &str, w: f64, h: f64) -> Vec<Value> {
    ["Start", "Details", "Done"]
        .into_iter()
        .enumerate()
        .map(|(i, n)| {
            frame_node(
                n,
                preset,
                (i as f64) * (w + 120.0),
                w,
                h,
                vec![
                    text_node(n, 28.0, 700.0, w - 48.0),
                    text_node("Describe this step.", 16.0, 400.0, w - 48.0),
                    Value::Object(box_node("Button", w - 48.0, 48.0)),
                ],
            )
        })
        .collect()
}

fn links_between(frames: &[Value]) -> Vec<Value> {
    let mut out = Vec::new();
    for pair in frames.windows(2) {
        if let (Some(a), Some(b)) = (pair[0].as_object(), pair[1].as_object()) {
            out.push(json!({
                "id": new_id("k"),
                "from": str_field(a, "id"),
                "to": str_field(b, "id"),
                "trigger": "click",
                "transition": "slide-left"
            }));
        }
    }
    out
}

/// Builds a starter design with fresh ids; `""` is `"blank"`.
pub fn starter(name: &str) -> Result<String, AppError> {
    let mut page = Map::new();
    page.insert("id".into(), Value::String(new_id("p")));
    page.insert("name".into(), Value::String("Page 1".into()));
    page.insert("children".into(), Value::Array(Vec::new()));

    let mut d = Doc::new();
    d.insert("schema".into(), Value::from(1));
    d.insert("mode".into(), Value::String("light".into()));
    d.insert("token_sets".into(), Value::Object(Map::new()));
    d.insert("assets".into(), Value::Object(Map::new()));
    d.insert("links".into(), Value::Array(Vec::new()));

    match name {
        "" | "blank" => {}
        "mobile-flow" => {
            let fs = flow_frames("iphone-15", 393.0, 852.0);
            let ls = links_between(&fs);
            page.insert("name".into(), Value::String("Flow".into()));
            page.insert("children".into(), Value::Array(fs));
            d.insert("links".into(), Value::Array(ls));
        }
        "web-flow" => {
            let fs = flow_frames("web", 1280.0, 800.0);
            let ls = links_between(&fs);
            page.insert("name".into(), Value::String("Flow".into()));
            page.insert("children".into(), Value::Array(fs));
            d.insert("links".into(), Value::Array(ls));
        }
        "diagram" => {
            let mut a = box_node("Start", 160.0, 64.0);
            let mut b = box_node("Decide", 160.0, 64.0);
            let mut c = box_node("Finish", 160.0, 64.0);
            b.insert("shape".into(), Value::String("diamond".into()));
            b.insert("x".into(), json!(280.0));
            c.insert("x".into(), json!(560.0));
            for s in [&mut a, &mut b, &mut c] {
                let sname = str_field(s, "name").to_owned();
                s.insert(
                    "text".into(),
                    json!({
                        "valign": "middle",
                        "paragraphs": [{"align": "center", "runs": [{"text": sname, "size": 16.0}]}]
                    }),
                );
                let cur_x = s.get("x").and_then(Value::as_f64).unwrap_or(0.0);
                s.insert("y".into(), json!(88.0));
                s.insert("x".into(), json!(cur_x + 40.0));
            }
            let conn = |x: &Map<String, Value>, y: &Map<String, Value>| {
                json!({
                    "id": new_id("n"),
                    "type": "connector",
                    "from": {"node": str_field(x, "id")},
                    "to": {"node": str_field(y, "id")},
                    "route": "orthogonal",
                    "end_arrow": "arrow"
                })
            };
            let c1 = conn(&a, &b);
            let c2 = conn(&b, &c);
            let section = json!({
                "id": new_id("n"),
                "type": "section",
                "name": "Diagram",
                "x": 0.0,
                "y": 0.0,
                "w": 800.0,
                "h": 240.0,
                "children": [Value::Object(a), Value::Object(b), Value::Object(c), c1, c2]
            });
            page.insert("name".into(), Value::String("Diagram".into()));
            page.insert("children".into(), Value::Array(vec![section]));
        }
        "wireframe" => {
            page.insert("name".into(), Value::String("Wireframe".into()));
            page.insert(
                "children".into(),
                Value::Array(vec![frame_node(
                    "Home",
                    "desktop",
                    0.0,
                    1440.0,
                    900.0,
                    vec![
                        Value::Object(box_node("Header", 1392.0, 64.0)),
                        Value::Object(box_node("Hero", 1392.0, 360.0)),
                        Value::Object(box_node("Content", 1392.0, 280.0)),
                    ],
                )]),
            );
        }
        _ => {
            return Err(AppError::invalid(
                "starter",
                "use one of blank, mobile-flow, web-flow, diagram or wireframe",
            ));
        }
    }

    d.insert("pages".into(), Value::Array(vec![Value::Object(page)]));
    finish(&mut d)
}
