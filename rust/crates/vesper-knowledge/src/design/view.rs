//! Persona-facing design views: outline, read, describe (port of `server/internal/design/view.go`).

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use vesper_core::error::AppError;

use super::ops::{find_node_path, find_page_idx, node_ref};
use super::schema::{Doc, RE_COLOR, children, each_run, links, pages, parse, re_match, str_field};

/// A node's bounding box `{x, y, w, h}`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Box {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// One row of `design_outline`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OutlineNode {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub r#box: Option<Box>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<OutlineNode>,
    pub child_count: usize,
}

/// A page with its top-level outline nodes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OutlinePage {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<OutlineNode>,
    pub child_count: usize,
}

fn fnum(m: &Map<String, Value>, k: &str) -> f64 {
    m.get(k).and_then(Value::as_f64).unwrap_or(0.0)
}

/// Names a node for a person: its name, else (text, sticky) its first words.
pub fn label(n: &Map<String, Value>) -> String {
    let name = str_field(n, "name");
    if !name.is_empty() {
        return name.to_owned();
    }
    let mut b = String::new();
    let t = str_field(n, "text");
    if !t.is_empty() {
        b.push_str(t);
    } else {
        each_run(n, |r| {
            let s = str_field(r, "text");
            if !s.is_empty() && b.len() < 60 {
                b.push_str(s);
            }
        });
    }
    let joined = b.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = joined.chars().collect();
    if chars.len() > 40 {
        let mut s: String = chars[..40].iter().collect();
        s.push('…');
        s
    } else {
        joined
    }
}

/// Compact tree of a design (or one page), down to `depth` levels below the page.
pub fn outline(
    body: &str,
    page: &str,
    depth: usize,
    boxes: &HashMap<String, Box>,
) -> Result<Vec<OutlinePage>, AppError> {
    let d = parse(body)?;
    let max_depth = if depth < 1 { 3 } else { depth };

    fn conv(
        n: &Map<String, Value>,
        ox: f64,
        oy: f64,
        level: usize,
        max_depth: usize,
        boxes: &HashMap<String, Box>,
    ) -> OutlineNode {
        let id = str_field(n, "id").to_owned();
        let kind = str_field(n, "type").to_owned();
        let kids = children(n);
        let child_count = kids.len();
        let x = ox + fnum(n, "x");
        let y = oy + fnum(n, "y");
        let b = if let Some(&settled) = boxes.get(&id) {
            Some(settled)
        } else if kind != "connector" {
            Some(Box {
                x,
                y,
                w: fnum(n, "w"),
                h: fnum(n, "h"),
            })
        } else {
            None
        };
        let out_children = if level < max_depth {
            kids.into_iter()
                .map(|c| conv(c, x, y, level + 1, max_depth, boxes))
                .collect()
        } else {
            Vec::new()
        };
        OutlineNode {
            id,
            kind,
            name: label(n),
            r#box: b,
            children: out_children,
            child_count,
        }
    }

    let mut out = Vec::new();
    for p in pages(&d) {
        let pid = str_field(p, "id");
        if !page.is_empty() && pid != page {
            continue;
        }
        let kids = children(p);
        let child_count = kids.len();
        let out_children = kids
            .into_iter()
            .map(|c| conv(c, 0.0, 0.0, 1, max_depth, boxes))
            .collect();
        out.push(OutlinePage {
            id: pid.to_owned(),
            name: str_field(p, "name").to_owned(),
            children: out_children,
            child_count,
        });
    }
    if !page.is_empty() && out.is_empty() {
        return Err(AppError::invalid(
            "page",
            format!("no page {page} in this design"),
        ));
    }
    Ok(out)
}

/// Maximum nodes returned by one `design_read`.
pub const MAX_READ_NODES: usize = 500;

/// How a `$token` shows up in a read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TokenValue {
    pub token: String,
    pub value: Value,
}

/// `design_read` result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Read {
    pub mode: String,
    pub nodes: Vec<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub truncated: Vec<String>,
}

fn lookup_token<'a>(d: &'a Doc, mode: &str, name: &str) -> Option<&'a Value> {
    let ref_obj = d.get("tokens_ref")?.as_object()?;
    let set_name = str_field(ref_obj, "set");
    let modes = d
        .get("token_sets")?
        .as_object()?
        .get(set_name)?
        .as_object()?
        .get("modes")?
        .as_object()?;
    for m in [mode, "dark"] {
        if let Some(val) = modes
            .get(m)
            .and_then(Value::as_object)
            .and_then(|toks| toks.get(name))
            .and_then(Value::as_object)
            .and_then(|t| t.get("value"))
        {
            return Some(val);
        }
    }
    None
}

fn resolve_tokens(v: &Value, mode: &str, d: &Doc) -> Value {
    match v {
        Value::String(s) if s.starts_with('$') && re_match(&RE_COLOR, s) => {
            let val = lookup_token(d, mode, &s[1..])
                .cloned()
                .unwrap_or(Value::Null);
            let mut m = Map::new();
            m.insert("token".into(), Value::String(s.clone()));
            m.insert("value".into(), val);
            Value::Object(m)
        }
        Value::Object(m) => {
            let mut out = Map::new();
            for (k, e) in m {
                out.insert(k.clone(), resolve_tokens(e, mode, d));
            }
            Value::Object(out)
        }
        Value::Array(a) => Value::Array(a.iter().map(|e| resolve_tokens(e, mode, d)).collect()),
        other => other.clone(),
    }
}

/// Returns full nodes for `design_read`: those named by `ids`, or a page's top-level nodes.
pub fn read_nodes(body: &str, ids: &[String], page: &str) -> Result<Read, AppError> {
    let d = parse(body)?;
    if ids.is_empty() == page.is_empty() {
        return Err(AppError::invalid(
            "node_ids",
            "give node_ids or a page, not both and not neither",
        ));
    }
    let design_mode = str_field(&d, "mode").to_owned();
    let mut out = Read {
        mode: design_mode.clone(),
        nodes: Vec::new(),
        links: Vec::new(),
        truncated: Vec::new(),
    };
    let mut budget = MAX_READ_NODES as isize;
    let mut touched: HashSet<String> = HashSet::new();

    fn emit(
        n: &Map<String, Value>,
        mode: &str,
        d: &Doc,
        budget: &mut isize,
        touched: &mut HashSet<String>,
        truncated: &mut Vec<String>,
    ) -> Map<String, Value> {
        *budget -= 1;
        let id = str_field(n, "id").to_owned();
        touched.insert(id.clone());
        let own_mode = str_field(n, "mode");
        let cur_mode = if own_mode.is_empty() { mode } else { own_mode };
        let mut cp = Map::new();
        for (k, v) in n {
            if k != "children" {
                cp.insert(k.clone(), resolve_tokens(v, cur_mode, d));
            }
        }
        let kids = children(n);
        if kids.is_empty() {
            return cp;
        }
        if *budget < kids.len() as isize {
            cp.insert("child_count".into(), Value::from(kids.len()));
            truncated.push(id);
            return cp;
        }
        let list: Vec<Value> = kids
            .into_iter()
            .map(|c| Value::Object(emit(c, cur_mode, d, budget, touched, truncated)))
            .collect();
        cp.insert("children".into(), Value::Array(list));
        cp
    }

    fn mode_at(d: &Doc, target_id: &str, design_mode: &str) -> String {
        fn visit(n: &Map<String, Value>, target_id: &str, mode: &str) -> Option<String> {
            let own = str_field(n, "mode");
            let m = if own.is_empty() { mode } else { own };
            if str_field(n, "id") == target_id {
                return Some(m.to_owned());
            }
            for c in children(n) {
                if let Some(r) = visit(c, target_id, m) {
                    return Some(r);
                }
            }
            None
        }
        for p in pages(d) {
            for c in children(p) {
                if let Some(r) = visit(c, target_id, design_mode) {
                    return r;
                }
            }
        }
        design_mode.to_owned()
    }

    if !page.is_empty() {
        let mut found = false;
        for p in pages(&d) {
            if str_field(p, "id") != page {
                continue;
            }
            found = true;
            for c in children(p) {
                out.nodes.push(emit(
                    c,
                    &design_mode,
                    &d,
                    &mut budget,
                    &mut touched,
                    &mut out.truncated,
                ));
            }
        }
        if !found {
            return Err(AppError::invalid(
                "page",
                format!("no page {page} in this design"),
            ));
        }
    } else {
        if ids.len() > 50 {
            return Err(AppError::invalid(
                "node_ids",
                "read at most 50 nodes at once",
            ));
        }
        for id in ids {
            let Some(np) = find_node_path(&d, id) else {
                return Err(AppError::invalid(
                    "node_ids",
                    format!("no node {id} in this design"),
                ));
            };
            let Some(n) = node_ref(&d, &np) else {
                return Err(AppError::invalid(
                    "node_ids",
                    format!("no node {id} in this design"),
                ));
            };
            let m = mode_at(&d, id, &design_mode);
            out.nodes.push(emit(
                n,
                &m,
                &d,
                &mut budget,
                &mut touched,
                &mut out.truncated,
            ));
        }
    }

    for l in links(&d) {
        if touched.contains(str_field(l, "from")) || touched.contains(str_field(l, "to")) {
            out.links.push(l.clone());
        }
    }
    Ok(out)
}

/// Summary of a node for a selection context doc.
#[derive(Debug, Clone, PartialEq)]
pub struct NodeSummary {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub r#box: Option<Box>,
    pub found: bool,
}

/// Looks a node up by id, with its box in page coordinates computed from stored boxes.
pub fn describe(body: &str, id: &str) -> Result<NodeSummary, AppError> {
    let d = parse(body)?;
    fn visit(n: &Map<String, Value>, id: &str, ox: f64, oy: f64) -> Option<NodeSummary> {
        let x = ox + fnum(n, "x");
        let y = oy + fnum(n, "y");
        if str_field(n, "id") == id {
            let kind = str_field(n, "type").to_owned();
            let b = if kind != "connector" {
                Some(Box {
                    x,
                    y,
                    w: fnum(n, "w"),
                    h: fnum(n, "h"),
                })
            } else {
                None
            };
            return Some(NodeSummary {
                id: id.to_owned(),
                kind,
                name: label(n),
                r#box: b,
                found: true,
            });
        }
        for c in children(n) {
            if let Some(found) = visit(c, id, x, y) {
                return Some(found);
            }
        }
        None
    }
    for p in pages(&d) {
        for c in children(p) {
            if let Some(found) = visit(c, id, 0.0, 0.0) {
                return Ok(found);
            }
        }
    }
    Ok(NodeSummary {
        id: id.to_owned(),
        kind: String::new(),
        name: String::new(),
        r#box: None,
        found: false,
    })
}

/// Reports whether a node id is in the body.
pub fn has_node(body: &str, id: &str) -> bool {
    parse(body).is_ok_and(|d| find_node_path(&d, id).is_some())
}

/// Reports whether a page id is in the body.
pub fn has_page(body: &str, id: &str) -> bool {
    parse(body).is_ok_and(|d| find_page_idx(&d, id).is_some())
}

/// Returns a node of the body by id.
pub fn node_of(body: &str, id: &str) -> Option<Map<String, Value>> {
    let d = parse(body).ok()?;
    let np = find_node_path(&d, id)?;
    node_ref(&d, &np).cloned()
}
