//! The chat scripts that read and patch canvases (the outline draft,
//! persona setup and design review scripts) and the delegate script.

use std::sync::LazyLock;

use regex::Regex;

use crate::gocompat::{cut, env, fields, sscan_int};
use crate::gojson::{Dec, J, marshal, obj, parse};
use crate::turn::Caller;

/// `delegateScript(call, env)`: the delegate calls in the JSON array `env`
/// names. A continue_run_id of "$N" is the Nth run_id this parent was given.
pub fn delegate_script(c: &Caller, var: &str) {
    let Ok(v) = parse(env(var).as_bytes(), false) else {
        return;
    };
    let list: Vec<J> = match v {
        J::Null => Vec::new(),
        J::Arr(a) if a.iter().all(|e| e.is_obj() || *e == J::Null) => a,
        _ => return,
    };
    for mut a in list {
        let ids = fields(&crate::gocompat::read_string(".vesper-run/children"));
        if let Some(v) = a.get("continue_run_id").and_then(J::as_str)
            && let Some(rest) = v.strip_prefix('$')
        {
            let n = sscan_int(rest).unwrap_or(0);
            if n >= 1 && n as usize <= ids.len() {
                a.set("continue_run_id", J::Str(ids[n as usize - 1].clone()));
            }
        }
        let out = c.call("delegate", a);
        if let Some(id) = out.get("run_id").and_then(J::as_str) {
            use std::io::Write as _;
            use std::os::unix::fs::OpenOptionsExt as _;
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .append(true)
                .create(true)
                .mode(0o600)
                .open(".vesper-run/children")
            {
                let _ = f.write_all(crate::gojson::go_bytes(&format!("{id}\n")).as_slice());
            }
        }
    }
}

/// `fakeOutlineDraft`: one slide per top-level outline line, added after
/// the deck's last slide in one canvas_patch.
pub fn fake_outline_draft(c: &Caller, prompt: &str) -> String {
    let (_, outline, _) = cut(prompt, "\n\n");
    let (outline, _, _) = cut(outline, "\n\n(Vesper:");
    let mut items: Vec<(String, Vec<String>)> = Vec::new();
    for l in outline.split('\n') {
        let t = l
            .trim()
            .trim_start_matches(['-', '*', '•'])
            .trim()
            .to_string();
        if t.is_empty() {
            continue;
        }
        if (l.starts_with(' ') || l.starts_with('\t'))
            && let Some(last) = items.last_mut()
        {
            last.1.push(t);
            continue;
        }
        items.push((t, Vec::new()));
    }
    let mut deck_id = String::new();
    if let Some(list) = c
        .call("canvas_list", J::Obj(Vec::new()))
        .get("canvases")
        .and_then(J::as_arr)
    {
        for m in list {
            if m.get("kind").and_then(J::as_str) == Some("deck") {
                deck_id = m.str_at("canvas_id");
            }
        }
    }
    if deck_id.is_empty() || items.is_empty() {
        return "I couldn't find a deck or an outline to draft from.".into();
    }
    let read = c.call("canvas_read", obj([("canvas_id", deck_id.clone().into())]));
    let version = read.get("version").and_then(J::as_f64).unwrap_or(0.0);
    let body = read.str_at("body");
    let slides: Option<Vec<String>> = (|| {
        let d_val = parse(body.as_bytes(), false).ok()?;
        let mut d = Dec::new();
        let top = match &d_val {
            J::Null => None,
            o if o.is_obj() => Some(o),
            _ => return None,
        };
        let slides = top.map(|t| d.array(t.field("slides"))).unwrap_or(&[]);
        let ids: Vec<String> = slides
            .iter()
            .map(|s| {
                d.object(Some(s))
                    .map(|s| d.string(s.field("id")))
                    .unwrap_or_default()
            })
            .collect();
        d.ok.then_some(ids)
    })();
    let Some(slides) = slides.filter(|s| !s.is_empty()) else {
        return "I couldn't read the deck.".into();
    };
    let last = slides[slides.len() - 1].clone();
    let frame = |x: i64, y: i64, w: i64, h: i64| {
        obj([
            ("x", J::Int(x)),
            ("y", J::Int(y)),
            ("w", J::Int(w)),
            ("h", J::Int(h)),
        ])
    };
    let run = |t: &str, size: i64, font: &str, color: &str, bold: bool| {
        obj([
            ("text", t.into()),
            ("size", J::Int(size)),
            ("font", font.into()),
            ("color", color.into()),
            ("bold", J::Bool(bold)),
        ])
    };
    // Inserted in reverse after the last slide, so they end up in outline order.
    let mut ops = Vec::new();
    for (title, points) in items.iter().rev() {
        let slide = if points.is_empty() {
            obj([
                ("layout", "section".into()),
                (
                    "elements",
                    J::Arr(vec![obj([
                        ("type", "text".into()),
                        ("placeholder", "title".into()),
                        ("frame", frame(160, 380, 1600, 320)),
                        ("valign", "middle".into()),
                        (
                            "paragraphs",
                            J::Arr(vec![obj([
                                ("align", "center".into()),
                                (
                                    "runs",
                                    J::Arr(vec![run(title, 128, "heading", "heading", true)]),
                                ),
                            ])]),
                        ),
                    ])]),
                ),
            ])
        } else {
            let paras: Vec<J> = points
                .iter()
                .map(|p| {
                    obj([
                        ("bullet", "disc".into()),
                        ("runs", J::Arr(vec![run(p, 44, "body", "text", false)])),
                    ])
                })
                .collect();
            obj([
                ("layout", "title-body".into()),
                (
                    "elements",
                    J::Arr(vec![
                        obj([
                            ("type", "text".into()),
                            ("placeholder", "title".into()),
                            ("frame", frame(120, 80, 1680, 160)),
                            ("valign", "middle".into()),
                            (
                                "paragraphs",
                                J::Arr(vec![obj([(
                                    "runs",
                                    J::Arr(vec![run(title, 80, "heading", "heading", true)]),
                                )])]),
                            ),
                        ]),
                        obj([
                            ("type", "text".into()),
                            ("placeholder", "body".into()),
                            ("frame", frame(120, 280, 1680, 700)),
                            ("valign", "top".into()),
                            ("paragraphs", J::Arr(paras)),
                        ]),
                    ]),
                ),
            ])
        };
        ops.push(obj([
            ("op", "insert_slide".into()),
            ("after", last.clone().into()),
            ("value", slide),
        ]));
    }
    c.call(
        "canvas_patch",
        obj([
            ("canvas_id", deck_id.into()),
            ("base_version", J::Int(version as i64)),
            ("ops", J::Arr(ops)),
            ("note", "Drafted from your outline".into()),
        ]),
    );
    format!("Drafted {} slides from your outline.", items.len())
}

/// `fakeSetupPersona`: proposes "Hackerman" (FAKE_PERSONA_NAME overrides),
/// concise at first and playful once asked for a change.
pub fn fake_setup_persona(c: &Caller, prompt: &str) -> String {
    let mut name = env("FAKE_PERSONA_NAME");
    if name.is_empty() {
        name = "Hackerman".into();
    }
    let tone = if prompt.contains("Change the draft") {
        "playful"
    } else {
        "concise"
    };
    c.call(
        "propose_persona",
        obj([
            ("name", name.clone().into()),
            ("tone", tone.into()),
            ("color", "#f2a97e".into()),
            (
                "instructions",
                "You reproduce a bug before fixing it. You lead with the answer. You push back with alternatives.".into(),
            ),
            ("reason", "An engineering partner to pair with.".into()),
        ]),
    );
    format!("Here's my draft of {name}.")
}

static CONTEXT_REF: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new("`(\\.vesper-run/context/[^`]+)`: canvas").ok());
static NODE_LINE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?m)^- (n_[a-z0-9_]+):").ok());

/// A frame child in the design outline.
struct Child {
    id: String,
    typ: String,
    name: String,
}

/// Decodes the outline's first frame (Go's struct decode, strict).
fn first_frame(outline: &J) -> Option<(String, Vec<Child>)> {
    let v = parse(marshal(outline).as_bytes(), false).ok()?;
    let mut d = Dec::new();
    let top = match &v {
        J::Null => None,
        o if o.is_obj() => Some(o),
        _ => return None,
    };
    let mut pages = Vec::new();
    for p in top.map(|t| d.array(t.field("pages"))).unwrap_or(&[]) {
        let mut frames = Vec::new();
        for f in d
            .object(Some(p))
            .map(|p| d.array(p.field("children")))
            .unwrap_or(&[])
        {
            let fo = d.object(Some(f));
            let id = fo.map(|f| d.string(f.field("id"))).unwrap_or_default();
            fo.map(|f| d.string(f.field("type")));
            let mut kids = Vec::new();
            for k in fo.map(|f| d.array(f.field("children"))).unwrap_or(&[]) {
                let ko = d.object(Some(k));
                kids.push(Child {
                    id: ko.map(|k| d.string(k.field("id"))).unwrap_or_default(),
                    typ: ko.map(|k| d.string(k.field("type"))).unwrap_or_default(),
                    name: ko.map(|k| d.string(k.field("name"))).unwrap_or_default(),
                });
            }
            frames.push((id, kids));
        }
        pages.push(frames);
    }
    if !d.ok {
        return None;
    }
    pages.into_iter().next()?.into_iter().next()
}

/// `fakeDesignReview`: the persona in the Designs UI e2e.
pub fn fake_design_review(c: &Caller, prompt: &str) -> String {
    if let (_, fb, true) = cut(prompt, "Review of your design suggestion") {
        let notes: Vec<&str> = fb
            .split('\n')
            .filter_map(|l| l.trim().strip_prefix("- "))
            .filter(|t| !t.starts_with('`'))
            .collect();
        return format!("Noted: {}", notes.join("; "));
    }
    let mut design_id = String::new();
    let mut version = 0.0;
    let listed = c.call("design_list", J::Obj(Vec::new()));
    if let Some(first) = listed
        .get("designs")
        .and_then(J::as_arr)
        .and_then(|l| l.first())
    {
        design_id = first.str_at("canvas_id");
        version = first.get("version").and_then(J::as_f64).unwrap_or(0.0);
    }
    if design_id.is_empty() {
        return "I can't find a design in this chat.".into();
    }
    let patch = |summary: &str, ops: Vec<J>| {
        c.call(
            "design_patch",
            obj([
                ("canvas_id", design_id.clone().into()),
                ("base_version", J::Int(version as i64)),
                ("summary", summary.into()),
                ("ops", J::Arr(ops)),
            ]),
        );
    };
    // A selection: the ref's context file lists the nodes as "- n_…: type name box…".
    let mut selected = Vec::new();
    if let (Some(re), Some(node_re)) = (CONTEXT_REF.as_ref(), NODE_LINE.as_ref()) {
        for m in re.captures_iter(prompt) {
            let Ok(raw) = std::fs::read(&m[1]) else {
                continue;
            };
            let raw = crate::gojson::go_string(&raw);
            let Some((_, nodes)) = raw.split_once("## Selected nodes") else {
                continue;
            };
            for id in node_re.captures_iter(nodes) {
                selected.push(id[1].to_string());
            }
        }
    }
    if let Some(first) = selected.first() {
        patch(
            "Adjust the selection",
            vec![obj([
                ("op", "set_node".into()),
                ("id", first.clone().into()),
                ("fields", obj([("opacity", J::Float(0.8))])),
                ("why", "Acting on your selection".into()),
            ])],
        );
        return format!("You selected {}", selected.join(", "));
    }
    let outline = c.call(
        "design_outline",
        obj([
            ("canvas_id", design_id.clone().into()),
            ("depth", J::Int(3)),
        ]),
    );
    let Some((frame_id, kids)) = first_frame(&outline) else {
        return "The design is empty.".into();
    };
    let (mut button, mut second_text, mut texts) = (String::new(), String::new(), 0);
    for k in &kids {
        if k.typ == "shape" && k.name == "Button" {
            button = k.id.clone();
        } else if k.typ == "text" {
            texts += 1;
            if texts == 2 {
                second_text = k.id.clone();
            }
        }
    }
    if button.is_empty() || second_text.is_empty() {
        return "This isn't the mobile-flow starter.".into();
    }
    patch(
        "Tidy the Start screen",
        vec![
            obj([
                ("op", "add_node".into()),
                ("parent", frame_id.into()),
                ("why", "Add a promo code field".into()),
                (
                    "node",
                    obj([
                        ("type", "text".into()),
                        ("name", "Promo code".into()),
                        ("x", J::Int(0)),
                        ("y", J::Int(0)),
                        ("w", J::Int(345)),
                        ("h", J::Float(19.2)),
                        ("sizing", obj([("h", "hug".into())])),
                        (
                            "paragraphs",
                            J::Arr(vec![obj([(
                                "runs",
                                J::Arr(vec![obj([
                                    ("text", "Promo code".into()),
                                    ("size", J::Int(16)),
                                ])]),
                            )])]),
                        ),
                    ]),
                ),
            ]),
            obj([
                ("op", "set_node".into()),
                ("id", button.into()),
                ("fields", obj([("fill", "#2F6BFF".into())])),
                ("why", "Make the button stand out".into()),
            ]),
            obj([
                ("op", "remove_node".into()),
                ("id", second_text.into()),
                ("why", "Remove the placeholder copy".into()),
            ]),
        ],
    );
    "I suggested 3 changes.".into()
}
