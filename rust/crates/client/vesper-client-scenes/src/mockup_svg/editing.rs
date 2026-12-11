//! Pure source-to-source mockup SVG editing operations (`MockupSVGEditing`).

use std::collections::HashSet;

use super::tree::{MsAttribute, MsNodeKind, Tree, TreeNode};
use super::values::MsRect;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum MsShapeKind {
    Rect,
    Ellipse,
    Line,
    Text,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MsEditResult {
    pub source: String,
    pub selection: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum MsEditOp {
    Translate {
        path: String,
        dx: f64,
        dy: f64,
    },
    SetAttribute {
        path: String,
        name: String,
        value: Option<String>,
    },
    SetText {
        path: String,
        text: String,
    },
    Duplicate {
        path: String,
    },
    Delete {
        path: String,
    },
    BringForward {
        path: String,
    },
    SendBackward {
        path: String,
    },
    BringToFront {
        path: String,
    },
    SendToBack {
        path: String,
    },
    Insert {
        kind: MsShapeKind,
        center_x: Option<f64>,
        center_y: Option<f64>,
    },
    Resize {
        path: String,
        old_rect: MsRect,
        new_rect: MsRect,
    },
}

pub(crate) fn format_number(value: f64, fraction_digits: u32) -> String {
    if !value.is_finite() {
        return "0".to_string();
    }
    let scale = 10f64.powi(fraction_digits as i32);
    // Past 2^53 a Double has no fraction digits, and scaling would only lose integer precision.
    let rounded = if value.abs() >= (1u64 << 53) as f64 {
        value
    } else {
        (value * scale).round() / scale
    };
    if rounded == 0.0 {
        return "0".to_string();
    }
    let mut out = format!("{:.prec$}", rounded, prec = fraction_digits as usize);
    if out.contains('.') {
        while out.ends_with('0') {
            out.pop();
        }
        if out.ends_with('.') {
            out.pop();
        }
    }
    out
}

pub(crate) fn apply_edit(source: &str, op: MsEditOp) -> Option<MsEditResult> {
    match op {
        MsEditOp::Translate { path, dx, dy } => op_translate(source, &path, dx, dy),
        MsEditOp::SetAttribute { path, name, value } => {
            op_set_attribute(source, &path, &name, value)
        }
        MsEditOp::SetText { path, text } => op_set_text(source, &path, &text),
        MsEditOp::Duplicate { path } => op_duplicate(source, &path),
        MsEditOp::Delete { path } => op_delete(source, &path),
        MsEditOp::BringForward { path } => op_reorder(source, &path, Reorder::Forward),
        MsEditOp::SendBackward { path } => op_reorder(source, &path, Reorder::Backward),
        MsEditOp::BringToFront { path } => op_reorder(source, &path, Reorder::Front),
        MsEditOp::SendToBack { path } => op_reorder(source, &path, Reorder::Back),
        MsEditOp::Insert {
            kind,
            center_x,
            center_y,
        } => {
            let center = match (center_x, center_y) {
                (Some(x), Some(y)) => Some((x, y)),
                _ => None,
            };
            op_insert(source, kind, center)
        }
        MsEditOp::Resize {
            path,
            old_rect,
            new_rect,
        } => op_resize(source, &path, old_rect, new_rect),
    }
}

enum Selection {
    Path(String),
    Cleared,
}

fn apply_tree<F>(source: &str, body: F) -> Option<MsEditResult>
where
    F: FnOnce(&mut Tree) -> Option<Selection>,
{
    let original = Tree::parse(source).ok()?;
    let mut tree = original.clone();
    let selection = body(&mut tree)?;
    if tree == original {
        return None;
    }
    let selection = match selection {
        Selection::Path(p) => Some(p),
        Selection::Cleared => None,
    };
    Some(MsEditResult {
        source: tree.serialized(),
        selection,
    })
}

fn is_element_at(tree: &Tree, path: &str) -> bool {
    tree.node(path).is_some_and(|n| n.is_element())
}

fn location_of(path: &str) -> Option<(String, usize)> {
    let parent = Tree::parent_path(path)?;
    let index = Tree::indices(path)?.last().copied()?;
    Some((parent, index))
}

fn is_whitespace_text(n: &TreeNode) -> bool {
    n.kind == MsNodeKind::Text && n.text.chars().all(|c| c.is_whitespace())
}

fn is_xml_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first == ':' || first == '_' || first.is_alphabetic()) {
        return false;
    }
    chars.all(|c| c == ':' || c == '_' || c == '-' || c == '.' || c.is_alphanumeric())
}

// MARK: Ops

fn op_translate(source: &str, path: &str, dx: f64, dy: f64) -> Option<MsEditResult> {
    if !dx.is_finite()
        || !dy.is_finite()
        || (format_number(dx, 2) == "0" && format_number(dy, 2) == "0")
    {
        return None;
    }
    apply_tree(source, |tree| {
        if path.is_empty() || !is_element_at(tree, path) {
            return None;
        }
        let n = tree.node_mut(path)?;
        if translate_node(n, dx, dy) {
            Some(Selection::Path(path.to_string()))
        } else {
            None
        }
    })
}

fn op_set_attribute(
    source: &str,
    path: &str,
    name: &str,
    value: Option<String>,
) -> Option<MsEditResult> {
    if !is_xml_name(name) {
        return None;
    }
    let value = value.filter(|v| !v.is_empty());
    apply_tree(source, |tree| {
        if !is_element_at(tree, path) {
            return None;
        }
        tree.node_mut(path)?.set_attribute(name, value);
        Some(Selection::Path(path.to_string()))
    })
}

fn op_set_text(source: &str, path: &str, text: &str) -> Option<MsEditResult> {
    apply_tree(source, |tree| {
        let el = tree.node(path)?;
        if !el.is_element() || !matches!(el.local_name(), "text" | "tspan") {
            return None;
        }
        let mut holder = path.to_string();
        if el.local_name() == "text"
            && let Some(i) = el
                .children
                .iter()
                .position(|c| c.is_element() && c.local_name() == "tspan")
        {
            holder = Tree::child_path(path, i);
        }
        let h = tree.node_mut(&holder)?;
        let is_text = |c: &TreeNode| matches!(c.kind, MsNodeKind::Text | MsNodeKind::Cdata);
        let first = h.children.iter().position(is_text).unwrap_or(0);
        h.children.retain(|c| !is_text(c));
        if !text.is_empty() {
            h.children.insert(first, TreeNode::text(text));
        }
        Some(Selection::Path(path.to_string()))
    })
}

fn op_duplicate(source: &str, path: &str) -> Option<MsEditResult> {
    apply_tree(source, |tree| {
        let (parent, index) = location_of(path)?;
        let mut copy = tree.node(path).filter(|n| n.is_element())?.clone();
        strip_identity(&mut copy);
        if !translate_node(&mut copy, 16.0, 16.0) {
            return None;
        }
        let p = tree.node_mut(&parent)?;
        let mut inserted = vec![copy];
        if index > 0 && is_whitespace_text(&p.children[index - 1]) {
            inserted.insert(0, p.children[index - 1].clone());
        }
        let count = inserted.len();
        for (offset, node) in inserted.into_iter().enumerate() {
            p.children.insert(index + 1 + offset, node);
        }
        let selection = Tree::child_path(&parent, index + count);
        Some(Selection::Path(selection))
    })
}

fn op_delete(source: &str, path: &str) -> Option<MsEditResult> {
    apply_tree(source, |tree| {
        let (parent, index) = location_of(path)?;
        let removed = tree.node(path).filter(|n| n.is_element())?.clone();
        let p = tree.node_mut(&parent)?;
        p.children.remove(index);
        if index > 0 && is_whitespace_text(&p.children[index - 1]) {
            p.children.remove(index - 1);
        }
        let mut ids = HashSet::new();
        collect_ids(&removed, &mut ids);
        let mut refs = HashSet::new();
        collect_references(&tree.root, &mut refs);
        if ids.is_disjoint(&refs) {
            Some(Selection::Cleared)
        } else {
            None
        }
    })
}

fn strip_identity(n: &mut TreeNode) {
    if !n.is_element() {
        return;
    }
    n.set_attribute("id", None);
    n.set_attribute("data-vid", None);
    for c in &mut n.children {
        strip_identity(c);
    }
}

fn collect_ids(n: &TreeNode, ids: &mut HashSet<String>) {
    if let Some(id) = n.attribute("id") {
        ids.insert(id.to_string());
    }
    for c in &n.children {
        if c.is_element() {
            collect_ids(c, ids);
        }
    }
}

fn collect_references(n: &TreeNode, refs: &mut HashSet<String>) {
    for a in &n.attributes {
        if matches!(a.name.as_str(), "href" | "xlink:href")
            && let Some(id) = a.value.strip_prefix('#')
        {
            refs.insert(id.to_string());
        }
        let mut rest = a.value.as_str();
        while let Some(open) = rest.find("url(") {
            let after_open = &rest[open + 4..];
            let Some(close) = after_open.find(')') else {
                break;
            };
            let target =
                after_open[..close].trim_matches(|c| matches!(c, ' ' | '\t' | '\n' | '"' | '\''));
            if let Some(id) = target.strip_prefix('#') {
                refs.insert(id.to_string());
            }
            rest = &after_open[close + 1..];
        }
    }
    for c in &n.children {
        if c.is_element() {
            collect_references(c, refs);
        }
    }
}

// MARK: Reordering

#[derive(Clone, Copy, PartialEq, Eq)]
enum Reorder {
    Forward,
    Backward,
    Front,
    Back,
}

fn op_reorder(source: &str, path: &str, mode: Reorder) -> Option<MsEditResult> {
    apply_tree(source, |tree| {
        let (parent, index) = location_of(path)?;
        if !is_element_at(tree, path) {
            return None;
        }
        let p = tree.node_mut(&parent)?;
        let moved = move_child(&mut p.children, index, mode)?;
        Some(Selection::Path(Tree::child_path(&parent, moved)))
    })
}

fn unit_start(c: &[TreeNode], index: usize) -> usize {
    let mut s = index;
    while s > 0 && (c[s - 1].kind == MsNodeKind::Comment || is_whitespace_text(&c[s - 1])) {
        s -= 1;
    }
    s
}

fn move_child(c: &mut Vec<TreeNode>, index: usize, mode: Reorder) -> Option<usize> {
    let elements: Vec<usize> = c
        .iter()
        .enumerate()
        .filter(|(_, n)| n.is_element())
        .map(|(i, _)| i)
        .collect();
    let pos = elements.iter().position(|&i| i == index)?;
    let mut target = match mode {
        Reorder::Forward | Reorder::Front => {
            if pos + 1 >= elements.len() {
                return None;
            }
            let next = if mode == Reorder::Forward {
                elements[pos + 1]
            } else {
                elements[elements.len() - 1]
            };
            next + 1
        }
        Reorder::Backward | Reorder::Back => {
            if pos == 0 {
                return None;
            }
            let prev = if mode == Reorder::Backward {
                elements[pos - 1]
            } else {
                elements[0]
            };
            unit_start(c, prev)
        }
    };
    let start = unit_start(c, index);
    let unit: Vec<TreeNode> = c.drain(start..=index).collect();
    let unit_len = unit.len();
    if target > index {
        target -= unit_len;
    }
    for (offset, node) in unit.into_iter().enumerate() {
        c.insert(target + offset, node);
    }
    Some(target + unit_len - 1)
}

// MARK: Insertion

fn op_insert(source: &str, kind: MsShapeKind, center: Option<(f64, f64)>) -> Option<MsEditResult> {
    if let Some((x, y)) = center
        && (!x.is_finite() || !y.is_finite())
    {
        return None;
    }
    apply_tree(source, |tree| {
        let vb = view_box_of(&tree.root);
        let cx = center
            .map(|(x, _)| x)
            .unwrap_or_else(|| (vb.x + vb.width / 2.0 + 0.5).floor());
        let cy = center
            .map(|(_, y)| y)
            .unwrap_or_else(|| (vb.y + vb.height / 2.0 + 0.5).floor());
        let element = new_shape(kind, cx, cy);
        let children = &tree.root.children;
        let mut indent = "\n  ".to_string();
        if let Some(last) = children.iter().rposition(|c| c.is_element())
            && last > 0
            && is_whitespace_text(&children[last - 1])
        {
            indent = children[last - 1].text.clone();
        }
        let mut at = children.len();
        if children.last().is_some_and(is_whitespace_text) {
            at -= 1;
        }
        tree.root.children.insert(at, TreeNode::text(indent));
        tree.root.children.insert(at + 1, element);
        Some(Selection::Path(Tree::child_path("", at + 1)))
    })
}

fn new_shape(kind: MsShapeKind, cx: f64, cy: f64) -> TreeNode {
    let a = |name: &str, value: String| MsAttribute {
        name: name.to_string(),
        value,
    };
    match kind {
        MsShapeKind::Rect => TreeNode::element_with(
            "rect",
            vec![
                a("x", format_number(cx - 80.0, 2)),
                a("y", format_number(cy - 50.0, 2)),
                a("width", "160".to_string()),
                a("height", "100".to_string()),
                a("rx", "6".to_string()),
                a("fill", "#F3F4F6".to_string()),
                a("stroke", "#9CA3AF".to_string()),
            ],
            Vec::new(),
        ),
        MsShapeKind::Ellipse => TreeNode::element_with(
            "ellipse",
            vec![
                a("cx", format_number(cx, 2)),
                a("cy", format_number(cy, 2)),
                a("rx", "80".to_string()),
                a("ry", "50".to_string()),
                a("fill", "#F3F4F6".to_string()),
                a("stroke", "#9CA3AF".to_string()),
            ],
            Vec::new(),
        ),
        MsShapeKind::Line => TreeNode::element_with(
            "line",
            vec![
                a("x1", format_number(cx - 80.0, 2)),
                a("y1", format_number(cy, 2)),
                a("x2", format_number(cx + 80.0, 2)),
                a("y2", format_number(cy, 2)),
                a("stroke", "#9CA3AF".to_string()),
                a("stroke-width", "2".to_string()),
            ],
            Vec::new(),
        ),
        MsShapeKind::Text => TreeNode::element_with(
            "text",
            vec![
                a("x", format_number(cx - 24.0, 2)),
                a("y", format_number(cy, 2)),
                a("fill", "#111827".to_string()),
                a("font-size", "16".to_string()),
                a("font-family", "sans-serif".to_string()),
            ],
            vec![TreeNode::text("Text")],
        ),
    }
}

fn view_box_of(root: &TreeNode) -> MsRect {
    let parts: Vec<f64> = root
        .attribute("viewBox")
        .unwrap_or("")
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|p| !p.is_empty())
        .filter_map(|p| p.parse::<f64>().ok())
        .collect();
    if parts.len() == 4 && parts.iter().all(|v| v.is_finite()) && parts[2] > 0.0 && parts[3] > 0.0 {
        return MsRect {
            x: parts[0],
            y: parts[1],
            width: parts[2],
            height: parts[3],
        };
    }
    let side = |name: &str, fallback: f64| -> f64 {
        match root.attribute(name).and_then(parse_length_simple) {
            Some((v, false)) if v > 0.0 => v,
            _ => fallback,
        }
    };
    MsRect {
        x: 0.0,
        y: 0.0,
        width: side("width", 1280.0),
        height: side("height", 800.0),
    }
}

// MARK: Transforms

struct TransformItem {
    name: String,
    args: Vec<f64>,
    start: usize,
    end: usize,
}

fn parse_transform_items(s: &str) -> Option<Vec<TransformItem>> {
    let mut items = Vec::new();
    let mut i = 0usize;
    let skip = |i: &mut usize, commas: bool| {
        while let Some(ch) = s[*i..].chars().next() {
            if ch.is_whitespace() || (commas && ch == ',') {
                *i += ch.len_utf8();
            } else {
                break;
            }
        }
    };
    loop {
        skip(&mut i, true);
        if i >= s.len() {
            return Some(items);
        }
        let start = i;
        while let Some(ch) = s[i..].chars().next() {
            if ch.is_alphabetic() {
                i += ch.len_utf8();
            } else {
                break;
            }
        }
        let name = s[start..i].to_string();
        skip(&mut i, false);
        if name.is_empty() || !s[i..].starts_with('(') {
            return None;
        }
        let close_rel = s[i..].find(')')?;
        let close = i + close_rel;
        let raw: Vec<&str> = s[i + 1..close]
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|p| !p.is_empty())
            .collect();
        let mut args = Vec::with_capacity(raw.len());
        for token in &raw {
            let v: f64 = token.parse().ok()?;
            args.push(v);
        }
        i = close + 1;
        items.push(TransformItem {
            name,
            args,
            start,
            end: i,
        });
    }
}

fn trim_separators(s: &str) -> String {
    s.trim_matches(|c: char| c.is_whitespace() || c == ',')
        .to_string()
}

fn translate_node(n: &mut TreeNode, dx: f64, dy: f64) -> bool {
    let current = n.attribute("transform").unwrap_or("").to_string();
    let Some(items) = parse_transform_items(&current) else {
        return false;
    };
    let mut tx = dx;
    let mut ty = dy;
    let mut rest = trim_separators(&current);
    if let Some(first) = items.first()
        && first.name == "translate"
        && (1..=2).contains(&first.args.len())
    {
        tx += first.args[0];
        ty += if first.args.len() == 2 {
            first.args[1]
        } else {
            0.0
        };
        rest = trim_separators(&current[first.end..]);
    }
    let sx = format_number(tx, 2);
    let sy = format_number(ty, 2);
    let lead = if sx == "0" && sy == "0" {
        String::new()
    } else {
        format!("translate({sx} {sy})")
    };
    let next = [lead, rest]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    n.set_attribute("transform", if next.is_empty() { None } else { Some(next) });
    true
}

fn append_scale(n: &mut TreeNode, map: &AxisMap) -> bool {
    let current = n.attribute("transform").unwrap_or("").to_string();
    let Some(items) = parse_transform_items(&current) else {
        return false;
    };
    let mut m = [map.sx, 0.0, 0.0, map.sy, map.ex, map.ey];
    let mut prefix = trim_separators(&current);
    if let Some(last) = items.last()
        && last.name == "matrix"
        && last.args.len() == 6
    {
        let p = &last.args;
        m = [
            p[0] * m[0],
            p[1] * m[0],
            p[2] * m[3],
            p[3] * m[3],
            p[0] * m[4] + p[2] * m[5] + p[4],
            p[1] * m[4] + p[3] * m[5] + p[5],
        ];
        prefix = trim_separators(&current[..last.start]);
    }
    let linear: Vec<String> = m[0..4].iter().map(|&v| format_number(v, 4)).collect();
    let offset: Vec<String> = m[4..6].iter().map(|&v| format_number(v, 2)).collect();
    let identity = linear == ["1", "0", "0", "1"] && offset == ["0", "0"];
    let matrix = if identity {
        String::new()
    } else {
        let mut all = linear;
        all.extend(offset);
        format!("matrix({})", all.join(" "))
    };
    let next = [prefix, matrix]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    n.set_attribute("transform", if next.is_empty() { None } else { Some(next) });
    true
}

// MARK: Resize & Geometry

fn standardize(r: MsRect) -> MsRect {
    let (x, width) = if r.width < 0.0 {
        (r.x + r.width, -r.width)
    } else {
        (r.x, r.width)
    };
    let (y, height) = if r.height < 0.0 {
        (r.y + r.height, -r.height)
    } else {
        (r.y, r.height)
    };
    MsRect {
        x,
        y,
        width,
        height,
    }
}

struct AxisMap {
    sx: f64,
    sy: f64,
    ex: f64,
    ey: f64,
}

impl AxisMap {
    fn new(old: MsRect, new: MsRect) -> Self {
        let sx = if old.width > 0.0 {
            new.width / old.width
        } else {
            1.0
        };
        let sy = if old.height > 0.0 {
            new.height / old.height
        } else {
            1.0
        };
        let ex = new.x - old.x * sx;
        let ey = new.y - old.y * sy;
        Self { sx, sy, ex, ey }
    }

    fn x(&self, v: f64) -> f64 {
        v * self.sx + self.ex
    }

    fn y(&self, v: f64) -> f64 {
        v * self.sy + self.ey
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Axis {
    X,
    Y,
    Diagonal,
}

fn parse_length_simple(raw: &str) -> Option<(f64, bool)> {
    let mut s = raw.trim_matches(|c: char| c == ' ' || c == '\t');
    let mut percent = false;
    if let Some(prefix) = s.strip_suffix('%') {
        percent = true;
        s = prefix;
    } else if let Some(prefix) = s.strip_suffix("px") {
        s = prefix;
    }
    let v: f64 = s.parse().ok()?;
    if !v.is_finite() {
        return None;
    }
    Some((v, percent))
}

fn length_attr(n: &TreeNode, name: &str, axis: Axis, vb: MsRect) -> Option<f64> {
    let Some(raw) = n.attribute(name) else {
        return Some(0.0);
    };
    let (value, percent) = parse_length_simple(raw)?;
    if !percent {
        return Some(value);
    }
    let base = match axis {
        Axis::X => vb.width,
        Axis::Y => vb.height,
        Axis::Diagonal => ((vb.width * vb.width + vb.height * vb.height) / 2.0).sqrt(),
    };
    Some(value / 100.0 * base)
}

fn set_length(n: &mut TreeNode, name: &str, value: f64, axis: Axis, vb: MsRect) {
    if let Some(current) = length_attr(n, name, axis, vb)
        && format_number(current, 2) == format_number(value, 2)
    {
        return;
    }
    n.set_attribute(name, Some(format_number(value, 2)));
}

fn op_resize(source: &str, path: &str, old: MsRect, new: MsRect) -> Option<MsEditResult> {
    let o = standardize(old);
    let n = standardize(new);
    if ![o.x, o.y, o.width, o.height, n.x, n.y, n.width, n.height]
        .iter()
        .all(|v| v.is_finite())
    {
        return None;
    }
    let map = AxisMap::new(o, n);
    apply_tree(source, |tree| {
        if path.is_empty() || !is_element_at(tree, path) {
            return None;
        }
        let vb = view_box_of(&tree.root);
        let node = tree.node_mut(path)?;
        if resize_node(node, &map, n, vb) {
            Some(Selection::Path(path.to_string()))
        } else {
            None
        }
    })
}

fn resize_node(n: &mut TreeNode, map: &AxisMap, to: MsRect, vb: MsRect) -> bool {
    let (x, y, w, h) = (to.x, to.y, to.width, to.height);
    match n.local_name() {
        "rect" | "image" => {
            set_box(n, x, y, w, h, vb);
        }
        "use" if n.attribute("width").is_some() || n.attribute("height").is_some() => {
            set_box(n, x, y, w, h, vb);
        }
        "ellipse" => {
            set_length(n, "cx", x + w / 2.0, Axis::X, vb);
            set_length(n, "cy", y + h / 2.0, Axis::Y, vb);
            set_length(n, "rx", w / 2.0, Axis::X, vb);
            set_length(n, "ry", h / 2.0, Axis::Y, vb);
        }
        "circle" => {
            set_length(n, "cx", x + w / 2.0, Axis::X, vb);
            set_length(n, "cy", y + h / 2.0, Axis::Y, vb);
            set_length(n, "r", w.min(h) / 2.0, Axis::Diagonal, vb);
        }
        "line" => {
            for (px, py) in [("x1", "y1"), ("x2", "y2")] {
                let (Some(ox), Some(oy)) = (
                    length_attr(n, px, Axis::X, vb),
                    length_attr(n, py, Axis::Y, vb),
                ) else {
                    return false;
                };
                set_length(n, px, map.x(ox), Axis::X, vb);
                set_length(n, py, map.y(oy), Axis::Y, vb);
            }
        }
        "polyline" | "polygon" => {
            let raw: Vec<&str> = n
                .attribute("points")
                .unwrap_or("")
                .split(|c: char| c.is_whitespace() || c == ',')
                .filter(|p| !p.is_empty())
                .collect();
            let values: Vec<f64> = raw.iter().filter_map(|p| p.parse::<f64>().ok()).collect();
            if values.len() != raw.len() || !values.len().is_multiple_of(2) {
                return false;
            }
            let pts: Vec<String> = values
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| {
                    format!(
                        "{},{}",
                        format_number(map.x(c[0]), 2),
                        format_number(map.y(c[1]), 2)
                    )
                })
                .collect();
            n.set_attribute("points", Some(pts.join(" ")));
        }
        "text"
            if n.attribute("font-size")
                .and_then(parse_length_simple)
                .is_some_and(|(_, pct)| !pct) =>
        {
            return resize_text(n, map, vb, true);
        }
        _ => return append_scale(n, map),
    }
    true
}

fn set_box(n: &mut TreeNode, x: f64, y: f64, w: f64, h: f64, vb: MsRect) {
    set_length(n, "x", x, Axis::X, vb);
    set_length(n, "y", y, Axis::Y, vb);
    set_length(n, "width", w, Axis::X, vb);
    set_length(n, "height", h, Axis::Y, vb);
}

fn resize_text(n: &mut TreeNode, map: &AxisMap, vb: MsRect, is_root: bool) -> bool {
    for (name, axis) in [("x", Axis::X), ("y", Axis::Y)] {
        if is_root || n.attribute(name).is_some() {
            let Some(v) = length_attr(n, name, axis, vb) else {
                return false;
            };
            let mapped = if axis == Axis::X { map.x(v) } else { map.y(v) };
            set_length(n, name, mapped, axis, vb);
        }
    }
    for (name, scale) in [("dx", map.sx), ("dy", map.sy), ("font-size", map.sy)] {
        if n.attribute(name).is_some() {
            let Some((v, false)) = n.attribute(name).and_then(parse_length_simple) else {
                return false;
            };
            set_length(n, name, v * scale, Axis::X, vb);
        }
    }
    for c in &mut n.children {
        if c.is_element() && c.local_name() == "tspan" && !resize_text(c, map, vb, false) {
            return false;
        }
    }
    true
}

// MARK: UniFFI exports

#[uniffi::export]
pub fn ms_apply_edit(source: String, op: MsEditOp) -> Option<MsEditResult> {
    apply_edit(&source, op)
}

#[uniffi::export]
pub fn ms_format_number(value: f64, fraction_digits: u32) -> String {
    format_number(value, fraction_digits)
}
