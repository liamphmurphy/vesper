//! Prototype flows graph and Mermaid export (port of `server/internal/design/flows.go`).

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use vesper_core::error::AppError;

use super::schema::{Doc, children, invalid, links, pages, str_field};

/// A screen of the prototype: a top-level frame, or the top-level node holding a hotspot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlowFrame {
    pub id: String,
    pub name: String,
    pub page: String,
    #[serde(rename = "type")]
    pub kind: String,
}

/// A prototype link, with the screen its hotspot sits on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlowLink {
    pub id: String,
    pub from: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub from_name: String,
    pub screen: String,
    pub to: String,
    pub trigger: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delay_ms: Option<i64>,
    pub transition: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
}

/// `design_flows` answer: prototype graph as JSON and Mermaid flowchart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Flows {
    pub frames: Vec<FlowFrame>,
    pub links: Vec<FlowLink>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub broken_links: Vec<String>,
    pub mermaid: String,
}

/// Builds the prototype graph of a normalised design.
pub fn flows_of<'a>(d: &'a Doc, page: &str) -> Result<Flows, AppError> {
    let mut out = Flows {
        frames: Vec::new(),
        links: Vec::new(),
        broken_links: Vec::new(),
        mermaid: String::new(),
    };
    let mut page_id = String::new();
    if !page.is_empty() {
        let mut found = false;
        for p in pages(d) {
            if str_field(p, "id") == page || str_field(p, "name") == page {
                page_id = str_field(p, "id").to_owned();
                found = true;
                break;
            }
        }
        if !found {
            return Err(invalid(format!("page {page} doesn't exist")));
        }
    }

    struct Spot<'a> {
        node: &'a Map<String, Value>,
        screen: &'a Map<String, Value>,
        page: &'a str,
    }

    let mut where_map: HashMap<&str, Spot<'_>> = HashMap::new();
    for p in pages(d) {
        let pid = str_field(p, "id");
        for top in children(p) {
            fn mark<'a>(
                n: &'a Map<String, Value>,
                top: &'a Map<String, Value>,
                pid: &'a str,
                map: &mut HashMap<&'a str, Spot<'a>>,
            ) {
                map.insert(
                    str_field(n, "id"),
                    Spot {
                        node: n,
                        screen: top,
                        page: pid,
                    },
                );
                for c in children(n) {
                    mark(c, top, pid, map);
                }
            }
            mark(top, top, pid, &mut where_map);
        }
    }

    let mut screens: HashSet<&str> = HashSet::new();
    let mut add_screen = |n: &'a Map<String, Value>, pid: &str| {
        let id = str_field(n, "id");
        if screens.insert(id) {
            out.frames.push(FlowFrame {
                id: id.to_owned(),
                name: str_field(n, "name").to_owned(),
                page: pid.to_owned(),
                kind: str_field(n, "type").to_owned(),
            });
        }
    };

    for p in pages(d) {
        let pid = str_field(p, "id");
        if !page_id.is_empty() && pid != page_id {
            continue;
        }
        for n in children(p) {
            if str_field(n, "type") == "frame" {
                add_screen(n, pid);
            }
        }
    }

    for l in links(d) {
        let id = str_field(l, "id");
        let from_spot = where_map.get(str_field(l, "from"));
        let to_spot = where_map.get(str_field(l, "to"));
        if !page_id.is_empty() && from_spot.is_none_or(|f| f.page != page_id) {
            continue;
        }
        let (Some(from), Some(to)) = (from_spot, to_spot) else {
            out.broken_links.push(id.to_owned());
            continue;
        };
        add_screen(from.screen, from.page);
        add_screen(to.node, to.page);
        out.links.push(FlowLink {
            id: id.to_owned(),
            from: str_field(l, "from").to_owned(),
            from_name: str_field(from.node, "name").to_owned(),
            screen: str_field(from.screen, "id").to_owned(),
            to: str_field(l, "to").to_owned(),
            trigger: str_field(l, "trigger").to_owned(),
            delay_ms: l.get("delay_ms").and_then(Value::as_f64).map(|f| f as i64),
            transition: str_field(l, "transition").to_owned(),
            duration_ms: l
                .get("duration_ms")
                .and_then(Value::as_f64)
                .map(|f| f as i64),
        });
    }

    out.mermaid = flows_mermaid(&out);
    Ok(out)
}

fn mermaid_text(s: &str) -> String {
    let escaped = s
        .replace('#', "#35;")
        .replace('"', "#quot;")
        .replace(['\n', '\r'], " ");
    format!("\"{escaped}\"")
}

fn flows_mermaid(f: &Flows) -> String {
    let mut b = String::from("flowchart LR\n");
    for s in &f.frames {
        let name = if s.name.is_empty() { &s.id } else { &s.name };
        let _ = writeln!(b, "  {}[{}]", s.id, mermaid_text(name));
    }
    for l in &f.links {
        let mut label = l.trigger.clone();
        if !l.from_name.is_empty() {
            label = format!("{}: {label}", l.from_name);
        }
        if l.trigger == "after-delay"
            && let Some(ms) = l.delay_ms
        {
            let _ = write!(label, " {ms} ms");
        }
        let _ = write!(label, " · {}", l.transition);
        let _ = writeln!(b, "  {} -->|{}| {}", l.screen, mermaid_text(&label), l.to);
    }
    b.trim_end_matches('\n').to_owned()
}
