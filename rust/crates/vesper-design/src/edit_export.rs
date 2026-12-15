//! Design tree edits, hit testing, 3-way merge, proposal review, prototype player,
//! inspect codegen (CSS / Tailwind / React), and SVG export.
//! Parity with `DesignEditReviewAndExport.swift`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::f64::consts::PI;

use serde_json::{Map, Value};

use super::layout::{DesignLayoutEngine, DrawOp, constrain};
use super::router::{Box2D, Pt2D};
use super::schema::{
    DesignDocument, DesignEndpoint, DesignLink, DesignMode, DesignNode, DesignNodeType, DesignPage,
    DesignPaint, DesignParagraph, DesignResolvedPaint, DesignRun, DesignSizing, new_id, round2,
};

// MARK: - Device Presets & Tree Edits

#[derive(Debug, Clone, PartialEq)]
pub struct DevicePreset {
    pub id: String,
    pub label: String,
    pub w: f64,
    pub h: f64,
}

pub fn device_presets() -> Vec<DevicePreset> {
    vec![
        DevicePreset {
            id: "iphone-15".to_string(),
            label: "iPhone 15".to_string(),
            w: 393.0,
            h: 852.0,
        },
        DevicePreset {
            id: "iphone-15-pro-max".to_string(),
            label: "iPhone 15 Pro Max".to_string(),
            w: 430.0,
            h: 932.0,
        },
        DevicePreset {
            id: "android".to_string(),
            label: "Android".to_string(),
            w: 412.0,
            h: 915.0,
        },
        DevicePreset {
            id: "ipad".to_string(),
            label: "iPad".to_string(),
            w: 820.0,
            h: 1180.0,
        },
        DevicePreset {
            id: "desktop".to_string(),
            label: "Desktop".to_string(),
            w: 1440.0,
            h: 900.0,
        },
        DevicePreset {
            id: "web".to_string(),
            label: "Web".to_string(),
            w: 1280.0,
            h: 800.0,
        },
    ]
}

#[derive(Debug, Clone, PartialEq)]
pub struct FoundNode {
    pub node: DesignNode,
    pub parent_id: Option<String>,
    pub page_id: String,
    pub index: usize,
    pub depth: usize,
}

pub fn find_node(d: &DesignDocument, id: &str) -> Option<FoundNode> {
    fn go(
        list: &[DesignNode],
        page_id: &str,
        parent_id: Option<&str>,
        depth: usize,
        id: &str,
    ) -> Option<FoundNode> {
        for (i, n) in list.iter().enumerate() {
            if n.id == id {
                return Some(FoundNode {
                    node: n.clone(),
                    parent_id: parent_id.map(ToOwned::to_owned),
                    page_id: page_id.to_string(),
                    index: i,
                    depth,
                });
            }
            if let Some(ref ch) = n.children
                && let Some(hit) = go(ch, page_id, Some(&n.id), depth + 1, id)
            {
                return Some(hit);
            }
        }
        None
    }
    for page in &d.pages {
        if let Some(hit) = go(&page.children, &page.id, None, 0, id) {
            return Some(hit);
        }
    }
    None
}

pub fn ancestors(d: &DesignDocument, id: &str) -> Vec<DesignNode> {
    let mut out = Vec::new();
    let mut cur = find_node(d, id);
    while let Some(pid) = cur.as_ref().and_then(|f| f.parent_id.as_deref()) {
        if let Some(parent) = find_node(d, pid) {
            out.push(parent.node.clone());
            cur = Some(parent);
        } else {
            break;
        }
    }
    out
}

pub fn map_tree<F>(d: &DesignDocument, mut f: F) -> DesignDocument
where
    F: FnMut(DesignNode) -> Option<DesignNode>,
{
    fn map_list<F>(list: &[DesignNode], f: &mut F) -> Vec<DesignNode>
    where
        F: FnMut(DesignNode) -> Option<DesignNode>,
    {
        let mut out = Vec::with_capacity(list.len());
        for n in list {
            let Some(mut m) = f(n.clone()) else {
                continue;
            };
            if let Some(ref ch) = m.children {
                m.children = Some(map_list(ch, f));
            }
            out.push(m);
        }
        out
    }
    let mut out = d.clone();
    for page in &mut out.pages {
        page.children = map_list(&page.children, &mut f);
    }
    out
}

pub fn map_node<F>(d: &DesignDocument, id: &str, mut f: F) -> DesignDocument
where
    F: FnMut(DesignNode) -> DesignNode,
{
    map_tree(d, |n| if n.id == id { Some(f(n)) } else { Some(n) })
}

pub fn map_page<F>(d: &DesignDocument, page_id: &str, mut f: F) -> DesignDocument
where
    F: FnMut(DesignPage) -> DesignPage,
{
    let mut out = d.clone();
    for page in &mut out.pages {
        if page.id == page_id {
            let cur = page.clone();
            *page = f(cur);
        }
    }
    out
}

pub fn subtree_ids(n: &DesignNode) -> HashSet<String> {
    let mut ids = HashSet::new();
    fn go(n: &DesignNode, ids: &mut HashSet<String>) {
        ids.insert(n.id.clone());
        if let Some(ref kids) = n.children {
            for c in kids {
                go(c, ids);
            }
        }
    }
    go(n, &mut ids);
    ids
}

pub fn remove_nodes(d: &DesignDocument, ids: &HashSet<String>) -> DesignDocument {
    let mut gone = HashSet::new();
    for id in ids {
        if let Some(f) = find_node(d, id) {
            gone.extend(subtree_ids(&f.node));
        }
    }
    if gone.is_empty() {
        return d.clone();
    }

    let mut changed = true;
    while changed {
        changed = false;
        fn scan(list: &[DesignNode], gone: &mut HashSet<String>, changed: &mut bool) {
            for n in list {
                if n.node_type == DesignNodeType::Instance
                    && !gone.contains(&n.id)
                    && let Some(ref comp) = n.component
                    && gone.contains(comp)
                {
                    gone.extend(subtree_ids(n));
                    *changed = true;
                }
                if let Some(ref ch) = n.children {
                    scan(ch, gone, changed);
                }
            }
        }
        for p in &d.pages {
            scan(&p.children, &mut gone, &mut changed);
        }
    }

    let mut out = map_tree(d, |mut n| {
        if gone.contains(&n.id) {
            return None;
        }
        if n.node_type == DesignNodeType::Connector
            && let (Some(f), Some(t)) = (&n.from, &n.to)
            && (gone.contains(&f.node) || gone.contains(&t.node))
        {
            return None;
        }
        if n.node_type == DesignNodeType::Instance
            && let Some(ov) = n.overrides.take()
        {
            let kept: BTreeMap<_, _> = ov.into_iter().filter(|(k, _)| !gone.contains(k)).collect();
            n.overrides = if kept.is_empty() { None } else { Some(kept) };
        }
        Some(n)
    });
    out.links
        .retain(|l| !gone.contains(&l.from) && !gone.contains(&l.to));
    out
}

pub fn insert_nodes(
    d: &DesignDocument,
    parent: &str,
    nodes: &[DesignNode],
    index: Option<usize>,
) -> DesignDocument {
    let put = |list: &[DesignNode]| -> Vec<DesignNode> {
        let mut res = list.to_vec();
        let i = index.map_or(res.len(), |idx| idx.min(res.len()));
        res.splice(i..i, nodes.iter().cloned());
        res
    };
    if d.pages.iter().any(|p| p.id == parent) {
        return map_page(d, parent, |mut p| {
            p.children = put(&p.children);
            p
        });
    }
    map_node(d, parent, |mut n| {
        if let Some(ref ch) = n.children {
            n.children = Some(put(ch));
        }
        n
    })
}

pub fn clone_fresh(n: &DesignNode) -> DesignNode {
    let mut id_map: HashMap<String, String> = HashMap::new();
    fn assign(m: &DesignNode, id_map: &mut HashMap<String, String>) {
        id_map.insert(m.id.clone(), new_id("n"));
        if let Some(ref ch) = m.children {
            for c in ch {
                assign(c, id_map);
            }
        }
    }
    assign(n, &mut id_map);

    fn copy(m: &DesignNode, id_map: &HashMap<String, String>) -> DesignNode {
        let mut c = m.clone();
        c.id = id_map.get(&m.id).cloned().unwrap_or_else(|| new_id("n"));
        if let Some(ref ch) = m.children {
            c.children = Some(ch.iter().map(|k| copy(k, id_map)).collect());
        }
        if c.node_type == DesignNodeType::Connector {
            if let Some(ref mut f) = c.from
                && let Some(mapped) = id_map.get(&f.node)
            {
                f.node = mapped.clone();
            }
            if let Some(ref mut t) = c.to
                && let Some(mapped) = id_map.get(&t.node)
            {
                t.node = mapped.clone();
            }
        }
        c
    }
    copy(n, &id_map)
}

pub fn duplicate_nodes(
    d: &DesignDocument,
    ids: &[String],
    offset: f64,
) -> (DesignDocument, Vec<String>) {
    let mut out = d.clone();
    let mut made = Vec::new();
    for id in ids {
        let Some(f) = find_node(&out, id) else {
            continue;
        };
        if f.node.node_type == DesignNodeType::Connector {
            continue;
        }
        let mut c = clone_fresh(&f.node);
        let parent_in_auto_layout = f
            .parent_id
            .as_deref()
            .and_then(|pid| find_node(&out, pid))
            .is_some_and(|pf| pf.node.auto_layout.is_some());
        if !parent_in_auto_layout {
            c.x += offset;
            c.y += offset;
        }
        let cid = c.id.clone();
        let target_parent = f.parent_id.as_deref().unwrap_or(&f.page_id);
        out = insert_nodes(&out, target_parent, &[c], Some(f.index + 1));
        made.push(cid);
    }
    (out, made)
}

pub fn reorder_nodes(d: &DesignDocument, ids: &HashSet<String>, op: &str) -> DesignDocument {
    let reorder_list = |list: &[DesignNode]| -> Vec<DesignNode> {
        let mut out = list.to_vec();
        match op {
            "front" => {
                let mut rest: Vec<_> = list
                    .iter()
                    .filter(|n| !ids.contains(&n.id))
                    .cloned()
                    .collect();
                rest.extend(list.iter().filter(|n| ids.contains(&n.id)).cloned());
                out = rest;
            }
            "back" => {
                let mut front: Vec<_> = list
                    .iter()
                    .filter(|n| ids.contains(&n.id))
                    .cloned()
                    .collect();
                front.extend(list.iter().filter(|n| !ids.contains(&n.id)).cloned());
                out = front;
            }
            "forward" => {
                if out.len() >= 2 {
                    for i in (0..=out.len() - 2).rev() {
                        if ids.contains(&out[i].id) && !ids.contains(&out[i + 1].id) {
                            out.swap(i, i + 1);
                        }
                    }
                }
            }
            "backward" if out.len() >= 2 => {
                for i in 1..out.len() {
                    if ids.contains(&out[i].id) && !ids.contains(&out[i - 1].id) {
                        out.swap(i, i - 1);
                    }
                }
            }
            _ => {}
        }
        out
    };

    let mut out = d.clone();
    for page in &mut out.pages {
        page.children = reorder_list(&page.children);
    }
    map_tree(&out, |mut n| {
        if let Some(ref ch) = n.children {
            n.children = Some(reorder_list(ch));
        }
        Some(n)
    })
}

pub fn resize_node(n: &DesignNode, b: Box2D) -> DesignNode {
    if n.node_type == DesignNodeType::Connector {
        return n.clone();
    }
    let nw = round2(b.w).max(1.0);
    let nh = round2(b.h).max(1.0);
    let mut out = n.clone();
    out.x = round2(b.x);
    out.y = round2(b.y);
    out.w = nw;
    out.h = nh;
    if nw != n.w || nh != n.h {
        if out.node_type == DesignNodeType::Group && n.w > 0.0 && n.h > 0.0 {
            if let Some(ref kids) = n.children {
                let kx = nw / n.w;
                let ky = nh / n.h;
                out.children = Some(
                    kids.iter()
                        .map(|c| {
                            if c.node_type == DesignNodeType::Connector {
                                c.clone()
                            } else {
                                resize_node(c, Box2D::new(c.x * kx, c.y * ky, c.w * kx, c.h * ky))
                            }
                        })
                        .collect(),
                );
            }
        } else if n.node_type.is_board()
            && n.auto_layout.is_none()
            && let Some(ref kids) = n.children
        {
            out.children = Some(
                kids.iter()
                    .map(|c| constrain(c, n.w, n.h, nw, nh))
                    .collect(),
            );
        }
        if let Some(mut sz) = out.sizing.take() {
            if nw != n.w && sz.w.as_deref() == Some("hug") {
                sz.w = None;
            }
            if nh != n.h && sz.h.as_deref() == Some("hug") {
                sz.h = None;
            }
            out.sizing = if sz.w.is_some() || sz.h.is_some() {
                Some(sz)
            } else {
                None
            };
        }
    }
    out
}

pub fn group_nodes(d: &DesignDocument, ids: &[String]) -> Option<(DesignDocument, String)> {
    let settled = DesignLayoutEngine::settle(d);
    let mut fs: Vec<FoundNode> = ids
        .iter()
        .filter_map(|id| find_node(&settled, id))
        .filter(|f| f.node.node_type != DesignNodeType::Connector)
        .collect();
    if fs.len() < 2 {
        return None;
    }
    let parent = fs[0]
        .parent_id
        .clone()
        .unwrap_or_else(|| fs[0].page_id.clone());
    if !fs
        .iter()
        .all(|f| f.parent_id.as_deref().unwrap_or(&f.page_id) == parent)
    {
        return None;
    }
    fs.sort_by_key(|f| f.index);
    let l = fs.iter().map(|f| f.node.x).fold(f64::INFINITY, f64::min);
    let t = fs.iter().map(|f| f.node.y).fold(f64::INFINITY, f64::min);
    let r = fs
        .iter()
        .map(|f| f.node.x + f.node.w)
        .fold(f64::NEG_INFINITY, f64::max);
    let b = fs
        .iter()
        .map(|f| f.node.y + f.node.h)
        .fold(f64::NEG_INFINITY, f64::max);
    let last_index = fs.last()?.index;
    let gid = new_id("n");
    let children: Vec<DesignNode> = fs
        .iter()
        .map(|f| {
            let mut c = f.node.clone();
            c.x -= l;
            c.y -= t;
            c
        })
        .collect();
    let mut group = DesignNode::empty(gid.clone(), DesignNodeType::Group);
    group.name = Some("Group".to_string());
    group.x = l;
    group.y = t;
    group.w = r - l;
    group.h = b - t;
    group.children = Some(children);

    let top_idx = last_index.saturating_sub(fs.len() - 1);
    let id_set: HashSet<&str> = ids.iter().map(String::as_str).collect();
    let stripped = map_tree(&settled, |n| {
        if id_set.contains(n.id.as_str()) && n.node_type != DesignNodeType::Connector {
            None
        } else {
            Some(n)
        }
    });
    Some((
        insert_nodes(&stripped, &parent, &[group], Some(top_idx)),
        gid,
    ))
}

pub fn ungroup_nodes(d: &DesignDocument, ids: &[String]) -> (DesignDocument, Vec<String>) {
    let mut out = d.clone();
    let mut freed = Vec::new();
    for id in ids {
        let Some(f) = find_node(&out, id) else {
            continue;
        };
        if f.node.node_type != DesignNodeType::Group {
            continue;
        }
        let g = f.node;
        let ch: Vec<DesignNode> = g
            .children
            .unwrap_or_default()
            .into_iter()
            .map(|mut c| {
                if c.node_type != DesignNodeType::Connector {
                    c.x += g.x;
                    c.y += g.y;
                }
                c
            })
            .collect();
        freed.extend(ch.iter().map(|c| c.id.clone()));
        out = map_tree(&out, |n| if n.id == *id { None } else { Some(n) });
        let parent = f.parent_id.as_deref().unwrap_or(&f.page_id);
        out = insert_nodes(&out, parent, &ch, Some(f.index));
    }
    (out, freed)
}

pub fn connect_nodes(d: &DesignDocument, from: &str, to: &str) -> Option<(DesignDocument, String)> {
    if from == to {
        return None;
    }
    let a = find_node(d, from)?;
    let b = find_node(d, to)?;
    if a.page_id != b.page_id
        || a.node.node_type == DesignNodeType::Connector
        || b.node.node_type == DesignNodeType::Connector
    {
        return None;
    }
    let b_up: HashSet<String> = ancestors(d, to).into_iter().map(|n| n.id).collect();
    let mut container = a.page_id.clone();
    for anc in ancestors(d, from) {
        if b_up.contains(&anc.id) {
            container = anc.id;
            break;
        }
    }
    while container != a.page_id {
        if let Some(cf) = find_node(d, &container)
            && cf.node.node_type == DesignNodeType::Group
        {
            container = cf.parent_id.unwrap_or_else(|| a.page_id.clone());
            continue;
        }
        break;
    }
    let cid = new_id("n");
    let mut conn = DesignNode::empty(cid.clone(), DesignNodeType::Connector);
    conn.from = Some(DesignEndpoint {
        node: from.to_string(),
        anchor: None,
    });
    conn.to = Some(DesignEndpoint {
        node: to.to_string(),
        anchor: None,
    });
    Some((insert_nodes(d, &container, &[conn], None), cid))
}

pub fn path_from_points(points: &[Pt2D], closed: bool, name: &str) -> Option<DesignNode> {
    if points.len() < 2 {
        return None;
    }
    let x = points.iter().map(|p| p.x).fold(f64::INFINITY, f64::min);
    let y = points.iter().map(|p| p.y).fold(f64::INFINITY, f64::min);
    let max_x = points.iter().map(|p| p.x).fold(f64::NEG_INFINITY, f64::max);
    let max_y = points.iter().map(|p| p.y).fold(f64::NEG_INFINITY, f64::max);
    let w = (max_x - x).max(1.0);
    let h = (max_y - y).max(1.0);
    let mut d = points
        .iter()
        .enumerate()
        .map(|(i, p)| {
            format!(
                "{}{} {}",
                if i == 0 { "M" } else { "L" },
                round2(p.x - x),
                round2(p.y - y)
            )
        })
        .collect::<Vec<_>>()
        .join(" ");
    if closed {
        d.push_str(" Z");
    }
    let mut node = DesignNode::empty(new_id("n"), DesignNodeType::Path);
    node.name = Some(name.to_string());
    node.x = round2(x);
    node.y = round2(y);
    node.w = round2(w);
    node.h = round2(h);
    node.fill = if closed {
        Some(DesignPaint::Color("#D9D9E3".to_string()))
    } else {
        None
    };
    node.stroke = Some("#16161D".to_string());
    node.stroke_width = Some(2.0);
    node.d = Some(d);
    node.cap = Some("round".to_string());
    node.join = Some("round".to_string());
    Some(node)
}

pub fn plain_text(ps: &[DesignParagraph]) -> String {
    ps.iter()
        .map(|p| p.runs.iter().map(|r| r.text.as_str()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn with_plain_text(ps: &[DesignParagraph], text: &str) -> Vec<DesignParagraph> {
    let fallback = DesignParagraph {
        runs: vec![DesignRun {
            text: String::new(),
            size: 16.0,
            weight: None,
            bold: None,
            italic: None,
            underline: None,
            strike: None,
            color: None,
            highlight: None,
        }],
        align: None,
        bullet: None,
        level: None,
        space_before: None,
        line_spacing: None,
    };
    text.split('\n')
        .enumerate()
        .map(|(i, line)| {
            let src = if ps.is_empty() {
                &fallback
            } else {
                &ps[i.min(ps.len() - 1)]
            };
            let mut r = src.runs.first().cloned().unwrap_or_else(|| DesignRun {
                text: String::new(),
                size: 16.0,
                weight: None,
                bold: None,
                italic: None,
                underline: None,
                strike: None,
                color: None,
                highlight: None,
            });
            r.text = line.to_string();
            let mut p = src.clone();
            p.runs = vec![r];
            p
        })
        .collect()
}

pub fn label_of(n: &DesignNode) -> String {
    if let Some(ref name) = n.name
        && !name.is_empty()
    {
        return name.clone();
    }
    if n.node_type == DesignNodeType::Text {
        let txt: String = plain_text(n.paragraphs.as_deref().unwrap_or(&[]))
            .chars()
            .take(40)
            .collect();
        return if txt.is_empty() {
            "Text".to_string()
        } else {
            txt
        };
    }
    if n.node_type == DesignNodeType::Shape {
        return if n.shape.as_deref() == Some("ellipse") {
            "Ellipse".to_string()
        } else {
            "Rectangle".to_string()
        };
    }
    if n.node_type == DesignNodeType::Sticky {
        return match n.author.as_deref() {
            Some(a) => format!("Sticky \u{00B7} {a}"),
            None => "Sticky".to_string(),
        };
    }
    capitalize_ascii(n.node_type.as_str())
}

fn capitalize_ascii(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

pub fn new_frame(b: Box2D, preset: Option<String>, name: &str) -> DesignNode {
    let mut n = DesignNode::empty(new_id("n"), DesignNodeType::Frame);
    n.name = Some(name.to_string());
    n.x = b.x;
    n.y = b.y;
    n.w = b.w;
    n.h = b.h;
    n.fill = Some(DesignPaint::Color("#FFFFFF".to_string()));
    n.children = Some(Vec::new());
    n.clip = Some(true);
    n.preset = preset;
    n
}

pub fn new_shape(shape: &str, b: Box2D) -> DesignNode {
    let mut n = DesignNode::empty(new_id("n"), DesignNodeType::Shape);
    n.name = Some(
        if shape == "ellipse" {
            "Ellipse"
        } else {
            "Rectangle"
        }
        .to_string(),
    );
    n.x = b.x;
    n.y = b.y;
    n.w = b.w;
    n.h = b.h;
    n.fill = Some(DesignPaint::Color("#D9D9E3".to_string()));
    n.shape = Some(shape.to_string());
    n
}

pub fn new_text(x: f64, y: f64, text: &str, size: f64) -> DesignNode {
    let mut n = DesignNode::empty(new_id("n"), DesignNodeType::Text);
    n.name = Some("Text".to_string());
    n.x = x;
    n.y = y;
    n.w = 60.0_f64.max(text.chars().count() as f64 * size * 0.6);
    n.h = size * 1.4;
    n.sizing = Some(DesignSizing {
        w: Some("hug".to_string()),
        h: Some("hug".to_string()),
    });
    n.paragraphs = Some(vec![DesignParagraph {
        runs: vec![DesignRun {
            text: text.to_string(),
            size,
            weight: None,
            bold: None,
            italic: None,
            underline: None,
            strike: None,
            color: None,
            highlight: None,
        }],
        align: None,
        bullet: None,
        level: None,
        space_before: None,
        line_spacing: None,
    }]);
    n
}

pub fn new_sticky(x: f64, y: f64, text: &str, author: Option<String>) -> DesignNode {
    let mut n = DesignNode::empty(new_id("n"), DesignNodeType::Sticky);
    n.x = x;
    n.y = y;
    n.w = 200.0;
    n.h = 200.0;
    n.sticky_text = Some(text.to_string());
    n.sticky_color = Some("yellow".to_string());
    n.author = author;
    n
}

pub fn new_section(mode: DesignMode, b: Box2D, name: &str) -> DesignNode {
    let fill = if mode == DesignMode::Dark {
        "#1B1A27"
    } else {
        "#F6F5FA"
    };
    let mut n = DesignNode::empty(new_id("n"), DesignNodeType::Section);
    n.name = Some(name.to_string());
    n.x = b.x;
    n.y = b.y;
    n.w = b.w;
    n.h = b.h;
    n.fill = Some(DesignPaint::Color(fill.to_string()));
    n.children = Some(Vec::new());
    n
}

// MARK: - Hit Testing

pub fn hit_path(
    page: &DesignPage,
    boxes: &HashMap<String, Box2D>,
    x: f64,
    y: f64,
    slop: f64,
) -> Vec<DesignNode> {
    let inside = |b: Box2D, s: f64| -> bool {
        x >= b.x - s && x <= b.x + b.w + s && y >= b.y - s && y <= b.y + b.h + s
    };
    fn go(
        list: &[DesignNode],
        boxes: &HashMap<String, Box2D>,
        slop: f64,
        inside: &impl Fn(Box2D, f64) -> bool,
    ) -> Vec<DesignNode> {
        for n in list.iter().rev() {
            if n.node_type == DesignNodeType::Connector
                || n.visible == Some(false)
                || n.locked == Some(true)
            {
                continue;
            }
            let Some(&b) = boxes.get(&n.id) else {
                continue;
            };
            let s = if n.node_type == DesignNodeType::Path {
                slop.max(4.0)
            } else {
                slop
            };
            if !inside(b, s) {
                continue;
            }
            let deeper = if n.node_type == DesignNodeType::Instance {
                Vec::new()
            } else {
                go(n.children.as_deref().unwrap_or(&[]), boxes, slop, inside)
            };
            if !deeper.is_empty() || n.node_type != DesignNodeType::Group {
                let mut res = Vec::with_capacity(1 + deeper.len());
                res.push(n.clone());
                res.extend(deeper);
                return res;
            }
        }
        Vec::new()
    }
    go(&page.children, boxes, slop, &inside)
}

pub fn pick_hit(
    path: &[DesignNode],
    selected: &[String],
    deeper: bool,
    deep: bool,
) -> Option<DesignNode> {
    if path.is_empty() {
        return None;
    }
    if deep {
        return path.last().cloned();
    }
    if deeper && let Some(idx) = path.iter().position(|n| selected.contains(&n.id)) {
        return Some(path[(idx + 1).min(path.len() - 1)].clone());
    }
    if let Some(sel) = path.iter().find(|n| selected.contains(&n.id)) {
        return Some(sel.clone());
    }
    if path[0].node_type.is_board() && path.len() > 1 {
        Some(path[1].clone())
    } else {
        Some(path[0].clone())
    }
}

pub fn connect_target(path: &[DesignNode]) -> Option<DesignNode> {
    path.iter()
        .rev()
        .find(|n| n.node_type != DesignNodeType::Section && n.node_type != DesignNodeType::Group)
        .or_else(|| path.last())
        .cloned()
}

// MARK: - 3-Way Merge

pub fn merge_designs(
    base: &DesignDocument,
    mine: &DesignDocument,
    theirs: &DesignDocument,
) -> Option<DesignDocument> {
    let b_s = DesignLayoutEngine::settle(base);
    let m_s = DesignLayoutEngine::settle(mine);
    let t_s = DesignLayoutEngine::settle(theirs);

    if m_s.mode != b_s.mode && t_s.mode != b_s.mode && m_s.mode != t_s.mode {
        return None;
    }
    if m_s.token_sets != b_s.token_sets
        && t_s.token_sets != b_s.token_sets
        && m_s.token_sets != t_s.token_sets
    {
        return None;
    }

    let mut b_pages: HashMap<&str, &DesignPage> = HashMap::new();
    for p in &b_s.pages {
        b_pages.insert(&p.id, p);
    }
    let mut m_pages: HashMap<&str, &DesignPage> = HashMap::new();
    for p in &m_s.pages {
        m_pages.insert(&p.id, p);
    }
    let mut t_pages: HashMap<&str, &DesignPage> = HashMap::new();
    for p in &t_s.pages {
        t_pages.insert(&p.id, p);
    }

    let mut all_page_ids: Vec<&str> = t_s.pages.iter().map(|p| p.id.as_str()).collect();
    for p in &m_s.pages {
        if !t_pages.contains_key(p.id.as_str()) {
            all_page_ids.push(&p.id);
        }
    }

    let mut merged_pages = Vec::new();
    for pid in all_page_ids {
        let bp = b_pages.get(pid).copied();
        let mp = m_pages.get(pid).copied();
        let tp = t_pages.get(pid).copied();
        if mp == tp || mp == bp {
            if let Some(p) = tp {
                merged_pages.push(p.clone());
            }
        } else if tp == bp {
            if let Some(p) = mp {
                merged_pages.push(p.clone());
            }
        } else if let (Some(bp), Some(mp), Some(tp)) = (bp, mp, tp) {
            let merged_kids = merge_node_list(&bp.children, &mp.children, &tp.children)?;
            merged_pages.push(DesignPage {
                id: pid.to_string(),
                name: if mp.name != bp.name {
                    mp.name.clone()
                } else {
                    tp.name.clone()
                },
                background: if mp.background != bp.background {
                    mp.background.clone()
                } else {
                    tp.background.clone()
                },
                children: merged_kids,
            });
        } else {
            return None;
        }
    }

    if merged_pages.is_empty() {
        return None;
    }

    let mut assets = t_s.assets.clone();
    for (k, v) in m_s.assets {
        assets.insert(k, v);
    }
    let mut links = t_s.links.clone();
    for l in m_s.links {
        if !links.iter().any(|x| x.id == l.id) {
            links.push(l);
        }
    }

    Some(DesignLayoutEngine::settle(&DesignDocument {
        schema: t_s.schema,
        mode: if m_s.mode != b_s.mode {
            m_s.mode
        } else {
            t_s.mode
        },
        tokens_ref: if m_s.tokens_ref != b_s.tokens_ref {
            m_s.tokens_ref
        } else {
            t_s.tokens_ref
        },
        token_sets: if m_s.token_sets != b_s.token_sets {
            m_s.token_sets
        } else {
            t_s.token_sets
        },
        assets,
        pages: merged_pages,
        links,
    }))
}

fn merge_node_list(
    base: &[DesignNode],
    mine: &[DesignNode],
    theirs: &[DesignNode],
) -> Option<Vec<DesignNode>> {
    let mut b_map: HashMap<&str, &DesignNode> = HashMap::new();
    for n in base {
        b_map.insert(&n.id, n);
    }
    let mut m_map: HashMap<&str, &DesignNode> = HashMap::new();
    for n in mine {
        m_map.insert(&n.id, n);
    }
    let mut t_map: HashMap<&str, &DesignNode> = HashMap::new();
    for n in theirs {
        t_map.insert(&n.id, n);
    }

    let mut order: Vec<&str> = theirs.iter().map(|n| n.id.as_str()).collect();
    for n in mine {
        if !t_map.contains_key(n.id.as_str()) {
            order.push(&n.id);
        }
    }

    let mut out = Vec::new();
    for id in order {
        let bn = b_map.get(id).copied();
        let mn = m_map.get(id).copied();
        let tn = t_map.get(id).copied();
        if mn == tn || mn == bn {
            if let Some(n) = tn {
                out.push(n.clone());
            }
        } else if tn == bn {
            if let Some(n) = mn {
                out.push(n.clone());
            }
        } else {
            return None;
        }
    }
    Some(out)
}

// MARK: - Design Proposal Review

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewChangeKind {
    Added,
    Changed,
    Removed,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReviewChange {
    pub id: usize,
    pub kind: ReviewChangeKind,
    pub title: String,
    pub why: String,
    pub target: Option<String>,
    pub page: Option<String>,
    pub box_: Option<Box2D>,
    pub needs: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpDecision {
    pub state: String, // "accepted" | "rejected"
    pub reason: Option<String>,
}

pub fn review_creates(op: &Map<String, Value>) -> Vec<String> {
    let mut out = Vec::new();
    fn collect(val: &Value, out: &mut Vec<String>) {
        if let Value::Object(o) = val {
            if let Some(Value::String(id)) = o.get("id") {
                out.push(id.clone());
            }
            if let Some(Value::Array(arr)) = o.get("children") {
                for item in arr {
                    collect(item, out);
                }
            }
        }
    }
    match op.get("op").and_then(Value::as_str).unwrap_or("") {
        "add_node" => {
            if let Some(n) = op.get("node") {
                collect(n, &mut out);
            }
        }
        "add_page" => {
            if let Some(p) = op.get("page") {
                collect(p, &mut out);
            }
        }
        "connect" | "add_sticky" | "instantiate" | "add_link" => {
            if let Some(Value::String(id)) = op.get("id") {
                out.push(id.clone());
            }
        }
        _ => {}
    }
    out
}

pub fn review_dependencies(ops: &[Map<String, Value>]) -> Vec<Vec<usize>> {
    const REF_KEYS: &[&str] = &[
        "id",
        "parent",
        "after",
        "before",
        "page",
        "from",
        "to",
        "component",
        "node",
    ];
    let mut created_by: HashMap<String, usize> = HashMap::new();
    let mut result = Vec::with_capacity(ops.len());
    for (j, op) in ops.iter().enumerate() {
        let made = review_creates(op);
        let mut needs = Vec::new();
        for &k in REF_KEYS {
            if let Some(r) = op.get(k).and_then(Value::as_str)
                && !made.iter().any(|m| m == r)
                && let Some(&i) = created_by.get(r)
                && !needs.contains(&i)
            {
                needs.push(i);
            }
        }
        for id in made {
            created_by.insert(id, j);
        }
        result.push(needs);
    }
    result
}

pub fn review_decide(
    deps: &[Vec<usize>],
    decisions: &BTreeMap<usize, OpDecision>,
    index: usize,
    state: &str,
    reason: Option<&str>,
) -> BTreeMap<usize, OpDecision> {
    let mut out = decisions.clone();
    fn closure<F>(start: usize, next: &F) -> HashSet<usize>
    where
        F: Fn(usize) -> Vec<usize>,
    {
        let mut seen = HashSet::new();
        fn go<F>(x: usize, next: &F, seen: &mut HashSet<usize>)
        where
            F: Fn(usize) -> Vec<usize>,
        {
            for k in next(x) {
                if seen.insert(k) {
                    go(k, next, seen);
                }
            }
        }
        go(start, next, &mut seen);
        seen
    }

    if state == "accepted" {
        out.insert(
            index,
            OpDecision {
                state: "accepted".to_string(),
                reason: None,
            },
        );
        for k in closure(index, &|x| {
            if x < deps.len() {
                deps[x].clone()
            } else {
                Vec::new()
            }
        }) {
            out.insert(
                k,
                OpDecision {
                    state: "accepted".to_string(),
                    reason: None,
                },
            );
        }
    } else {
        let trimmed = reason.map(str::trim).filter(|s| !s.is_empty());
        out.insert(
            index,
            OpDecision {
                state: "rejected".to_string(),
                reason: trimmed.map(ToOwned::to_owned),
            },
        );
        for k in closure(index, &|x| {
            deps.iter()
                .enumerate()
                .filter_map(|(idx, d)| if d.contains(&x) { Some(idx) } else { None })
                .collect()
        }) {
            out.insert(
                k,
                OpDecision {
                    state: "rejected".to_string(),
                    reason: None,
                },
            );
        }
    }
    out
}

fn apply_op(d: &DesignDocument, op: &Map<String, Value>) -> Option<DesignDocument> {
    let kind = op.get("op").and_then(Value::as_str).unwrap_or("");
    let id = op.get("id").and_then(Value::as_str).unwrap_or("");
    match kind {
        "add_node" => {
            let parent = op.get("parent").and_then(Value::as_str)?;
            let node_val = op.get("node")?;
            let node: DesignNode = serde_json::from_value(node_val.clone()).ok()?;
            Some(insert_nodes(d, parent, &[node], None))
        }
        "remove_node" => {
            let mut ids = HashSet::new();
            ids.insert(id.to_string());
            Some(remove_nodes(d, &ids))
        }
        "set_text" => {
            let text = op.get("text").and_then(Value::as_str)?;
            Some(map_node(d, id, |mut n| {
                if n.node_type == DesignNodeType::Text {
                    n.paragraphs = Some(with_plain_text(
                        n.paragraphs.as_deref().unwrap_or(&[]),
                        text,
                    ));
                }
                n
            }))
        }
        "move_node" => Some(map_node(d, id, |mut n| {
            if let Some(xv) = op.get("x").and_then(Value::as_f64) {
                n.x = xv;
            }
            if let Some(yv) = op.get("y").and_then(Value::as_f64) {
                n.y = yv;
            }
            n
        })),
        "add_sticky" => {
            let page_id = op.get("page").and_then(Value::as_str)?;
            let text = op.get("text").and_then(Value::as_str)?;
            let mut node = DesignNode::empty(
                if id.is_empty() {
                    new_id("n")
                } else {
                    id.to_string()
                },
                DesignNodeType::Sticky,
            );
            node.x = op.get("x").and_then(Value::as_f64).unwrap_or(0.0);
            node.y = op.get("y").and_then(Value::as_f64).unwrap_or(0.0);
            node.w = 160.0;
            node.h = 120.0;
            node.sticky_text = Some(text.to_string());
            node.sticky_color = Some(
                op.get("color")
                    .and_then(Value::as_str)
                    .unwrap_or("yellow")
                    .to_string(),
            );
            node.author = op
                .get("author")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            Some(insert_nodes(d, page_id, &[node], None))
        }
        _ => None,
    }
}

pub fn review_apply_ops(
    d: &DesignDocument,
    ops: &[Map<String, Value>],
    keep_indices: Option<&HashSet<usize>>,
) -> DesignDocument {
    let mut cur = d.clone();
    for (i, op) in ops.iter().enumerate() {
        if let Some(keep) = keep_indices
            && !keep.contains(&i)
        {
            continue;
        }
        if let Some(next) = apply_op(&cur, op) {
            cur = next;
        }
    }
    DesignLayoutEngine::settle(&cur)
}

pub fn review_classify(
    before: &DesignDocument,
    ops: &[Map<String, Value>],
    deps: Option<&[Vec<usize>]>,
) -> Vec<ReviewChange> {
    let computed_deps;
    let resolved_deps: &[Vec<usize>] = match deps {
        Some(d) => d,
        None => {
            computed_deps = review_dependencies(ops);
            &computed_deps
        }
    };
    let after = review_apply_ops(before, ops, None);

    let all_boxes = |doc: &DesignDocument| -> HashMap<String, (Box2D, String)> {
        let mut map = HashMap::new();
        let mut eng = DesignLayoutEngine::new(doc);
        for p in &doc.pages {
            let laid = eng.layout_page(p);
            for (id, b) in laid.boxes {
                map.insert(id, (b, p.id.clone()));
            }
        }
        map
    };

    let now_boxes = all_boxes(before);
    let after_boxes = all_boxes(&after);

    ops.iter()
        .enumerate()
        .map(|(i, op)| {
            let op_name = op.get("op").and_then(Value::as_str).unwrap_or("change");
            let id = op.get("id").and_then(Value::as_str);
            let (kind, title, target) = match op_name {
                "add_node" => {
                    let node_obj = op.get("node");
                    let label = node_obj
                        .and_then(|o| o.get("name"))
                        .and_then(Value::as_str)
                        .or_else(|| node_obj.and_then(|o| o.get("type")).and_then(Value::as_str))
                        .unwrap_or("layer");
                    let target = node_obj
                        .and_then(|o| o.get("id"))
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned);
                    (ReviewChangeKind::Added, format!("Add {label}"), target)
                }
                "remove_node" => {
                    let lbl = id
                        .and_then(|nid| find_node(before, nid))
                        .map(|f| label_of(&f.node))
                        .unwrap_or_else(|| "layer".to_string());
                    (
                        ReviewChangeKind::Removed,
                        format!("Remove \u{201C}{lbl}\u{201D}"),
                        id.map(ToOwned::to_owned),
                    )
                }
                "set_text" => {
                    let lbl = id
                        .and_then(|nid| find_node(before, nid))
                        .map(|f| label_of(&f.node))
                        .unwrap_or_else(|| "text".to_string());
                    (
                        ReviewChangeKind::Changed,
                        format!("Edit text \u{201C}{lbl}\u{201D}"),
                        id.map(ToOwned::to_owned),
                    )
                }
                "add_sticky" => (
                    ReviewChangeKind::Added,
                    "Add sticky note".to_string(),
                    id.map(ToOwned::to_owned),
                ),
                "connect" => (
                    ReviewChangeKind::Added,
                    "Connect nodes".to_string(),
                    id.or_else(|| op.get("from").and_then(Value::as_str))
                        .map(ToOwned::to_owned),
                ),
                _ => {
                    let lbl = id
                        .and_then(|nid| find_node(before, nid))
                        .map(|f| label_of(&f.node));
                    let pretty = title_case_words(&op_name.replace('_', " "));
                    let title = match lbl {
                        Some(l) => format!("{pretty} \u{201C}{l}\u{201D}"),
                        None => pretty,
                    };
                    (ReviewChangeKind::Changed, title, id.map(ToOwned::to_owned))
                }
            };
            let loc = target.as_deref().and_then(|t| {
                if kind == ReviewChangeKind::Removed {
                    now_boxes.get(t).or_else(|| after_boxes.get(t))
                } else {
                    after_boxes.get(t).or_else(|| now_boxes.get(t))
                }
            });
            ReviewChange {
                id: i,
                kind,
                title,
                why: op
                    .get("why")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                target,
                page: loc.map(|(_, p)| p.clone()).or_else(|| {
                    op.get("page")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned)
                }),
                box_: loc.map(|(b, _)| *b),
                needs: resolved_deps.get(i).cloned().unwrap_or_default(),
            }
        })
        .collect()
}

fn title_case_words(s: &str) -> String {
    s.split(' ')
        .map(capitalize_ascii)
        .collect::<Vec<_>>()
        .join(" ")
}

// MARK: - Prototype Logic

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrototypeScreen {
    pub id: String,
    pub name: String,
    pub page_id: String,
    pub page_name: String,
}

pub fn prototype_screens(d: &DesignDocument) -> Vec<PrototypeScreen> {
    let mut out = Vec::new();
    for p in &d.pages {
        for n in &p.children {
            if n.node_type == DesignNodeType::Frame {
                out.push(PrototypeScreen {
                    id: n.id.clone(),
                    name: n.name.clone().unwrap_or_else(|| "Frame".to_string()),
                    page_id: p.id.clone(),
                    page_name: p.name.clone(),
                });
            }
        }
    }
    out
}

pub fn prototype_screen_of(d: &DesignDocument, node_id: &str) -> Option<DesignNode> {
    let f = find_node(d, node_id)?;
    ancestors(d, node_id).pop().or(Some(f.node))
}

pub fn prototype_start_screen(
    d: &DesignDocument,
    wanted: Option<&str>,
    page_id: Option<&str>,
) -> Option<PrototypeScreen> {
    let all = prototype_screens(d);
    if let Some(w) = wanted {
        if let Some(exact) = all.iter().find(|s| s.id == w) {
            return Some(exact.clone());
        }
        if let Some(owner) = prototype_screen_of(d, w)
            && let Some(hit) = all.iter().find(|s| s.id == owner.id)
        {
            return Some(hit.clone());
        }
    }
    if let Some(pid) = page_id
        && let Some(hit) = all.iter().find(|s| s.page_id == pid)
    {
        return Some(hit.clone());
    }
    all.into_iter().next()
}

pub fn prototype_hotspots_of(d: &DesignDocument, frame_id: &str) -> Vec<DesignLink> {
    let frame_ids: HashSet<String> = prototype_screens(d).into_iter().map(|s| s.id).collect();
    d.links
        .iter()
        .filter(|l| {
            frame_ids.contains(&l.to)
                && prototype_screen_of(d, &l.from).is_some_and(|owner| owner.id == frame_id)
        })
        .cloned()
        .collect()
}

pub fn prototype_add_link(d: &DesignDocument, from: &str) -> Option<(DesignDocument, String)> {
    let all = prototype_screens(d);
    let own = prototype_screen_of(d, from).map(|n| n.id);
    let to = all
        .iter()
        .find(|s| own.as_deref() != Some(s.id.as_str()))
        .or_else(|| all.first())?;
    let id = new_id("k");
    let mut out = d.clone();
    out.links.push(DesignLink {
        id: id.clone(),
        from: from.to_string(),
        to: to.id.clone(),
        trigger: "click".to_string(),
        delay_ms: None,
        transition: "dissolve".to_string(),
        duration_ms: Some(300),
    });
    Some((out, id))
}

// MARK: - Inspect Codegen (CSS / Tailwind / React)

pub fn generate_inspect_code(
    design: &DesignDocument,
    node: &DesignNode,
    b: Box2D,
    target: &str,
) -> String {
    let eng = DesignLayoutEngine::new(design);
    let name = label_of(node);

    let cls = slugify_css(&name);
    let comp_name = pascal_case_ident(&name);

    let mut css_lines = vec![
        format!("width: {}px;", round2(b.w)),
        format!("height: {}px;", round2(b.h)),
    ];
    let mut tw_classes = vec![
        format!("w-[{}px]", b.w.round() as i64),
        format!("h-[{}px]", b.h.round() as i64),
    ];

    if let Some(ref al) = node.auto_layout {
        css_lines.push("display: flex;".to_string());
        css_lines.push(format!(
            "flex-direction: {};",
            if al.direction == "horizontal" {
                "row"
            } else {
                "column"
            }
        ));
        tw_classes.push("flex".to_string());
        tw_classes.push(
            if al.direction == "horizontal" {
                "flex-row"
            } else {
                "flex-col"
            }
            .to_string(),
        );
        if let Some(gap) = al.gap
            && gap > 0.0
        {
            css_lines.push(format!("gap: {}px;", gap as i64));
            tw_classes.push(format!("gap-[{}px]", gap as i64));
        }
        if let Some(ref p) = al.padding
            && p.len() == 4
            && p.iter().any(|&v| v > 0.0)
        {
            css_lines.push(format!(
                "padding: {}px {}px {}px {}px;",
                p[0] as i64, p[1] as i64, p[2] as i64, p[3] as i64
            ));
            tw_classes.push(format!(
                "pt-[{}px] pr-[{}px] pb-[{}px] pl-[{}px]",
                p[0] as i64, p[1] as i64, p[2] as i64, p[3] as i64
            ));
        }
    }

    if let Some(ref fill) = node.fill {
        match fill {
            DesignPaint::Color(c) => {
                let val = if let Some(tok) = c.strip_prefix('$') {
                    format!("var(--{tok})")
                } else {
                    eng.resolve_color(Some(c), design.mode)
                        .unwrap_or_else(|| c.clone())
                };
                css_lines.push(format!("background: {val};"));
                tw_classes.push(format!("bg-[{val}]"));
            }
            DesignPaint::Gradient(g) => {
                let s0 = g.stops.first().map(String::as_str).unwrap_or("#FFFFFF");
                let s1 = g.stops.get(1).map(String::as_str).unwrap_or(s0);
                css_lines.push(format!(
                    "background: linear-gradient({}deg, {s0}, {s1});",
                    g.angle as i64
                ));
            }
        }
    }

    if let Some(ref stroke) = node.stroke {
        let sw = node.stroke_width.unwrap_or(1.0).round() as i64;
        let val = if let Some(tok) = stroke.strip_prefix('$') {
            format!("var(--{tok})")
        } else {
            stroke.clone()
        };
        css_lines.push(format!("border: {sw}px solid {val};"));
        tw_classes.push(format!("border border-[{val}]"));
    }

    if let Some(r) = node.radius
        && r > 0.0
    {
        css_lines.push(format!("border-radius: {}px;", r as i64));
        tw_classes.push(format!("rounded-[{}px]", r as i64));
    }

    if node.node_type == DesignNodeType::Text
        && let Some(r0) = node
            .paragraphs
            .as_deref()
            .and_then(|ps| ps.first())
            .and_then(|p| p.runs.first())
    {
        css_lines.push("font-family: Inter, sans-serif;".to_string());
        css_lines.push(format!("font-size: {}px;", r0.size as i64));
        css_lines.push(format!("font-weight: {};", r0.effective_weight()));
        tw_classes.push(format!("text-[{}px]", r0.size as i64));
    }

    match target {
        "css" => {
            let selector = if cls.is_empty() { "node" } else { &cls };
            let body = css_lines
                .iter()
                .map(|l| format!("  {l}"))
                .collect::<Vec<_>>()
                .join("\n");
            format!(".{selector} {{\n{body}\n}}")
        }
        "tailwind" => {
            let content = if node.node_type == DesignNodeType::Text {
                plain_text(node.paragraphs.as_deref().unwrap_or(&[]))
            } else {
                String::new()
            };
            format!("<div class=\"{}\">{content}</div>", tw_classes.join(" "))
        }
        _ => {
            let fn_name = if comp_name.is_empty() {
                "DesignNode"
            } else {
                &comp_name
            };
            let content = if node.node_type == DesignNodeType::Text {
                plain_text(node.paragraphs.as_deref().unwrap_or(&[]))
            } else {
                String::new()
            };
            format!(
                "export function {fn_name}() {{\n  return (\n    <div className=\"{}\">{content}</div>\n  );\n}}",
                tw_classes.join(" ")
            )
        }
    }
}

fn slugify_css(name: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in name.to_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            prev_dash = false;
        } else if !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    out.trim_matches('-').to_string()
}

fn pascal_case_ident(name: &str) -> String {
    name.split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(capitalize_ascii)
        .collect()
}

// MARK: - Standalone SVG Exporter

pub fn export_svg(b: Box2D, ops: &[DrawOp], background: Option<&str>) -> String {
    export_svg_with_images(b, ops, background, |_| None)
}

/// Resolve image layers only through the caller's asset cache. Existing exports
/// stay vector-only. Source rectangles are in the original image's pixel space.
pub fn export_svg_with_images(
    b: Box2D,
    ops: &[DrawOp],
    background: Option<&str>,
    resolve: impl Fn(&str) -> Option<(String, u32, u32)>,
) -> String {
    fn esc(s: &str) -> String {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
    }

    let mut defs: Vec<String> = Vec::new();
    let mut body: Vec<String> = Vec::new();
    let mut grad_count = 0usize;
    let mut clip_count = 0usize;

    if let Some(bg) = background {
        body.push(format!(
            "<rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\" fill=\"{bg}\"/>",
            b.x, b.y, b.w, b.h
        ));
    }

    fn paint_attr(
        fill: Option<&DesignResolvedPaint>,
        grad_count: &mut usize,
        defs: &mut Vec<String>,
    ) -> String {
        let Some(fill) = fill else {
            return "none".to_string();
        };
        match fill {
            DesignResolvedPaint::Color(c) => c.clone(),
            DesignResolvedPaint::Gradient { angle, start, end } => {
                *grad_count += 1;
                let gid = format!("g{grad_count}");
                let rad = angle * PI / 180.0;
                let x1 = 0.5 - rad.cos() / 2.0;
                let y1 = 0.5 - rad.sin() / 2.0;
                let x2 = 0.5 + rad.cos() / 2.0;
                let y2 = 0.5 + rad.sin() / 2.0;
                defs.push(format!(
                    "<linearGradient id=\"{gid}\" x1=\"{x1}\" y1=\"{y1}\" x2=\"{x2}\" y2=\"{y2}\"><stop offset=\"0\" stop-color=\"{start}\"/><stop offset=\"1\" stop-color=\"{end}\"/></linearGradient>"
                ));
                format!("url(#{gid})")
            }
        }
    }

    for op in ops {
        match op {
            DrawOp::Clip { x, y, w, h, r } => {
                clip_count += 1;
                let cid = format!("c{clip_count}");
                defs.push(format!(
                    "<clipPath id=\"{cid}\"><rect x=\"{x}\" y=\"{y}\" width=\"{w}\" height=\"{h}\" rx=\"{r}\"/></clipPath>"
                ));
                body.push(format!("<g clip-path=\"url(#{cid})\">"));
            }
            DrawOp::Unclip | DrawOp::Unrotate => {
                body.push("</g>".to_string());
            }
            DrawOp::Rotate { deg, cx, cy } => {
                body.push(format!("<g transform=\"rotate({deg} {cx} {cy})\">"));
            }
            DrawOp::Rect {
                x,
                y,
                w,
                h,
                r,
                fill,
                stroke,
                sw,
                dash,
                opacity,
                ..
            } => {
                let st = stroke
                    .as_deref()
                    .map(|s| format!(" stroke=\"{s}\" stroke-width=\"{sw}\""))
                    .unwrap_or_default();
                let da = if dash.is_empty() {
                    String::new()
                } else {
                    let s = dash
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join(" ");
                    format!(" stroke-dasharray=\"{s}\"")
                };
                let f = paint_attr(fill.as_ref(), &mut grad_count, &mut defs);
                body.push(format!(
                    "<rect x=\"{x}\" y=\"{y}\" width=\"{w}\" height=\"{h}\" rx=\"{r}\" fill=\"{f}\"{st}{da} opacity=\"{opacity}\"/>"
                ));
            }
            DrawOp::Ellipse {
                x,
                y,
                w,
                h,
                fill,
                stroke,
                sw,
                opacity,
                ..
            } => {
                let st = stroke
                    .as_deref()
                    .map(|s| format!(" stroke=\"{s}\" stroke-width=\"{sw}\""))
                    .unwrap_or_default();
                let f = paint_attr(fill.as_ref(), &mut grad_count, &mut defs);
                body.push(format!(
                    "<ellipse cx=\"{}\" cy=\"{}\" rx=\"{}\" ry=\"{}\" fill=\"{f}\"{st} opacity=\"{opacity}\"/>",
                    x + w / 2.0,
                    y + h / 2.0,
                    w / 2.0,
                    h / 2.0
                ));
            }
            DrawOp::Path {
                d,
                fill,
                stroke,
                sw,
                opacity,
                ..
            } => {
                let st = stroke
                    .as_deref()
                    .map(|s| format!(" stroke=\"{s}\" stroke-width=\"{sw}\""))
                    .unwrap_or_default();
                let f = paint_attr(fill.as_ref(), &mut grad_count, &mut defs);
                body.push(format!(
                    "<path d=\"{}\" fill=\"{f}\"{st} opacity=\"{opacity}\"/>",
                    esc(d)
                ));
            }
            DrawOp::Polyline {
                points,
                stroke,
                sw,
                opacity,
                ..
            } => {
                let p_str = points
                    .iter()
                    .map(|p| format!("{},{}", p.x, p.y))
                    .collect::<Vec<_>>()
                    .join(" ");
                body.push(format!(
                    "<polyline points=\"{p_str}\" fill=\"none\" stroke=\"{stroke}\" stroke-width=\"{sw}\" opacity=\"{opacity}\"/>"
                ));
            }
            DrawOp::Text {
                x,
                y,
                text,
                weight,
                italic,
                size,
                fill,
                opacity,
                ..
            } => {
                let style = if *italic { "italic" } else { "normal" };
                body.push(format!(
                    "<text x=\"{x}\" y=\"{y}\" font-family=\"Inter, sans-serif\" font-size=\"{size}\" font-weight=\"{weight}\" font-style=\"{style}\" fill=\"{fill}\" opacity=\"{opacity}\">{}</text>",
                    esc(text)
                ));
            }
            DrawOp::Image {
                asset,
                x,
                y,
                w,
                h,
                src,
                r,
                opacity,
                ..
            } => {
                let Some((href, iw, ih)) = resolve(asset) else {
                    continue;
                };
                if src.w <= 0.0 || src.h <= 0.0 {
                    continue;
                }
                clip_count += 1;
                let cid = format!("c{clip_count}");
                defs.push(format!(r#"<clipPath id="{cid}"><rect x="{x}" y="{y}" width="{w}" height="{h}" rx="{r}"/></clipPath>"#));
                let sx = w / src.w;
                let sy = h / src.h;
                body.push(format!(
                    r#"<image xmlns:xlink="http://www.w3.org/1999/xlink" xlink:href="{}" x="{}" y="{}" width="{}" height="{}" opacity="{opacity}" preserveAspectRatio="none" clip-path="url(#{cid})"/>"#,
                    esc(&href), x - src.x * sx, y - src.y * sy, f64::from(iw) * sx, f64::from(ih) * sy
                ));
            }
        }
    }

    let defs_block = if defs.is_empty() {
        String::new()
    } else {
        format!("<defs>{}</defs>", defs.join(""))
    };
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"{} {} {} {}\" width=\"{}\" height=\"{}\">{defs_block}{}</svg>",
        b.x,
        b.y,
        b.w,
        b.h,
        b.w,
        b.h,
        body.join("")
    )
}
