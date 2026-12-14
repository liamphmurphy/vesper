//! The `flame` card's layout: the parsed profile normalized (each frame at least its children's
//! sum), flattened to preorder nodes, and placed as an icicle for a zoom, with the breadcrumb,
//! top self time and value formatting the card shows. VesperCore's `ChatFlameSpec` is
//! `RbFlameChart`; drawing stays in Swift.

use std::collections::HashMap;

use super::flame::{RbFlame, RbFlameFrame};

/// A frame flattened for drawing. Ids are preorder, so a frame's descendants are the ids
/// `id + 1 ..< subtree_end`.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbFlameNode {
    pub id: i64,
    pub name: String,
    pub value: f64,
    /// What the frame spent itself: its value less its children's.
    pub self_value: f64,
    pub depth: i64,
    /// Offset from the root's left edge, in value units.
    pub start: f64,
    pub subtree_end: i64,
    pub parent: Option<i64>,
}

/// A profile laid out for the card.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbFlameChart {
    pub title: Option<String>,
    pub unit: Option<String>,
    /// The tree with every frame raised to at least its children's sum.
    pub root: RbFlameFrame,
    pub nodes: Vec<RbFlameNode>,
    pub max_depth: i64,
    pub total: f64,
}

/// Where a node sits in the chart: `x` and `width` as fractions of the chart's width.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbFlamePlacement {
    pub id: i64,
    pub depth: i64,
    pub x: f64,
    pub width: f64,
}

/// A name's total self value across the tree.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbFlameSelfTime {
    pub name: String,
    pub value: f64,
}

fn normalized(frame: &RbFlameFrame) -> RbFlameFrame {
    let children: Vec<RbFlameFrame> = frame.children.iter().map(normalized).collect();
    let sum: f64 = children.iter().map(|c| c.value).sum();
    RbFlameFrame {
        name: frame.name.clone(),
        value: frame.value.max(sum),
        children,
    }
}

fn flatten(root: &RbFlameFrame) -> Vec<RbFlameNode> {
    fn visit(
        frame: &RbFlameFrame,
        depth: i64,
        start: f64,
        parent: Option<i64>,
        nodes: &mut Vec<RbFlameNode>,
    ) {
        let id = nodes.len();
        let child_sum: f64 = frame.children.iter().map(|c| c.value).sum();
        nodes.push(RbFlameNode {
            id: id as i64,
            name: frame.name.clone(),
            value: frame.value,
            self_value: (frame.value - child_sum).max(0.0),
            depth,
            start,
            subtree_end: id as i64 + 1,
            parent,
        });
        let mut offset = start;
        for child in &frame.children {
            visit(child, depth + 1, offset, Some(id as i64), nodes);
            offset += child.value;
        }
        nodes[id].subtree_end = nodes.len() as i64;
    }
    let mut nodes = Vec::new();
    visit(root, 0, 0.0, None, &mut nodes);
    nodes
}

/// Lays a parsed profile out (the parser cuts trees 128 frames deep).
#[uniffi::export]
pub fn rb_flame_chart(flame: RbFlame) -> RbFlameChart {
    let root = normalized(&flame.root);
    let nodes = flatten(&root);
    RbFlameChart {
        title: flame.title,
        unit: flame.unit,
        max_depth: nodes.iter().map(|n| n.depth).max().unwrap_or(0),
        total: root.value,
        root,
        nodes,
    }
}

fn zoom_target(chart: &RbFlameChart, id: i64) -> &RbFlameNode {
    usize::try_from(id)
        .ok()
        .and_then(|i| chart.nodes.get(i))
        .filter(|n| n.value > 0.0)
        .unwrap_or(&chart.nodes[0])
}

/// The node to zoom into, falling back to the root for an id that doesn't exist or is empty.
#[uniffi::export]
pub fn rb_flame_zoom_target(chart: RbFlameChart, id: i64) -> RbFlameNode {
    zoom_target(&chart, id).clone()
}

/// Where each visible node sits when zoomed into `zoom`: its ancestors span the full width, its
/// descendants scale to it, everything else is hidden. Nodes narrower than `min_width` (a
/// fraction of the chart) are left out so a big profile stays cheap to draw.
#[uniffi::export]
pub fn rb_flame_placements(
    chart: RbFlameChart,
    zoom: i64,
    min_width: f64,
) -> Vec<RbFlamePlacement> {
    let z = zoom_target(&chart, zoom);
    let mut out = Vec::new();
    let mut ancestor = z.parent;
    while let Some(a) = ancestor {
        let node = &chart.nodes[a as usize];
        out.push(RbFlamePlacement {
            id: a,
            depth: node.depth,
            x: 0.0,
            width: 1.0,
        });
        ancestor = node.parent;
    }
    for node in &chart.nodes[z.id as usize..z.subtree_end as usize] {
        let width = node.value / z.value;
        if !(width > 0.0 && width >= min_width) {
            continue;
        }
        out.push(RbFlamePlacement {
            id: node.id,
            depth: node.depth,
            x: (node.start - z.start) / z.value,
            width,
        });
    }
    out
}

/// Root to the zoomed node, for the breadcrumb.
#[uniffi::export]
pub fn rb_flame_breadcrumb(chart: RbFlameChart, zoom: i64) -> Vec<RbFlameNode> {
    let mut path = Vec::new();
    let mut current = Some(zoom_target(&chart, zoom).id);
    while let Some(id) = current {
        let node = &chart.nodes[id as usize];
        path.insert(0, node.clone());
        current = node.parent;
    }
    path
}

fn top_self_time(chart: &RbFlameChart, limit: usize) -> Vec<RbFlameSelfTime> {
    let mut totals: HashMap<&str, f64> = HashMap::new();
    let mut order: Vec<&str> = Vec::new();
    for node in chart.nodes.iter().filter(|n| n.self_value > 0.0) {
        let entry = totals.entry(node.name.as_str()).or_insert_with(|| {
            order.push(node.name.as_str());
            0.0
        });
        *entry += node.self_value;
    }
    let mut out: Vec<RbFlameSelfTime> = order
        .into_iter()
        .map(|name| RbFlameSelfTime {
            name: name.to_string(),
            value: totals[name],
        })
        .collect();
    // Stable, so equal totals keep the order their names first appear in.
    out.sort_by(|a, b| b.value.total_cmp(&a.value));
    out.truncate(limit);
    out
}

/// The names that spend the most themselves, summed across the tree.
#[uniffi::export]
pub fn rb_flame_top_self_time(chart: RbFlameChart, limit: i64) -> Vec<RbFlameSelfTime> {
    top_self_time(&chart, usize::try_from(limit).unwrap_or(0))
}

/// A number with US grouping and at most two decimals: "1,250", "40.5".
fn grouped(value: f64) -> String {
    let fixed = format!("{:.2}", value.abs());
    let (int_part, frac) = fixed.split_once('.').unwrap_or((&fixed, ""));
    let frac = frac.trim_end_matches('0');
    let digits: Vec<char> = int_part.chars().collect();
    let mut int_grouped = String::new();
    for (i, d) in digits.iter().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            int_grouped.push(',');
        }
        int_grouped.push(*d);
    }
    let negative = value < 0.0 && (int_part != "0" || !frac.is_empty());
    let sign = if negative { "-" } else { "" };
    if frac.is_empty() {
        format!("{sign}{int_grouped}")
    } else {
        format!("{sign}{int_grouped}.{frac}")
    }
}

/// "40 ms", "1,250 samples".
#[uniffi::export]
pub fn rb_flame_format_value(unit: Option<String>, value: f64) -> String {
    let number = grouped(value);
    match unit {
        Some(unit) => format!("{number} {unit}"),
        None => number,
    }
}

/// "33.3%" of the whole profile.
#[uniffi::export]
pub fn rb_flame_percent_text(total: f64, value: f64) -> String {
    if total <= 0.0 {
        return "0%".into();
    }
    let pct = value / total * 100.0;
    if pct >= 10.0 || pct == 0.0 {
        format!("{pct:.0}%")
    } else {
        format!("{pct:.1}%")
    }
}

/// A palette slot from an FNV-1a hash of the name, stable across launches, so a function keeps
/// its color.
#[uniffi::export]
pub fn rb_flame_color_index(name: String, count: i64) -> i64 {
    if count <= 0 {
        return 0;
    }
    let mut hash: u32 = 2_166_136_261;
    for byte in name.bytes() {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(16_777_619);
    }
    i64::from(hash) % count
}

/// The name cut to `max_chars` with an ellipsis, None when not even a few characters fit.
#[uniffi::export]
pub fn rb_flame_label(name: String, max_chars: i64) -> Option<String> {
    if max_chars < 3 {
        return None;
    }
    let max = max_chars as usize;
    if name.chars().count() <= max {
        return Some(name);
    }
    Some(
        name.chars()
            .take(max - 1)
            .chain(std::iter::once('…'))
            .collect(),
    )
}

#[uniffi::export]
pub fn rb_flame_markdown_fallback(chart: RbFlameChart) -> String {
    fn visit(frame: &RbFlameFrame, depth: usize, chart: &RbFlameChart, tree: &mut Vec<String>) {
        if depth >= 12 {
            return;
        }
        tree.push(format!(
            "{}- `{}`: {} ({})",
            "  ".repeat(depth),
            frame.name,
            rb_flame_format_value(chart.unit.clone(), frame.value),
            rb_flame_percent_text(chart.total, frame.value)
        ));
        let mut children: Vec<&RbFlameFrame> = frame.children.iter().collect();
        children.sort_by(|a, b| b.value.total_cmp(&a.value));
        for child in children {
            visit(child, depth + 1, chart, tree);
        }
    }
    let mut out = Vec::new();
    if let Some(title) = &chart.title {
        out.push(format!("**{title}**"));
    }
    let mut tree = Vec::new();
    visit(&chart.root, 0, &chart, &mut tree);
    out.push(tree.join("\n"));
    let top = top_self_time(&chart, 5);
    if !top.is_empty() {
        let items: Vec<String> = top
            .iter()
            .map(|t| {
                format!(
                    "`{}` {}",
                    t.name,
                    rb_flame_format_value(chart.unit.clone(), t.value)
                )
            })
            .collect();
        out.push(format!("Top self time: {}", items.join(", ")));
    }
    out.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(name: &str, value: f64, children: Vec<RbFlameFrame>) -> RbFlameFrame {
        RbFlameFrame {
            name: name.into(),
            value,
            children,
        }
    }

    fn chart() -> RbFlameChart {
        rb_flame_chart(RbFlame {
            title: Some("CPU".into()),
            unit: Some("ms".into()),
            root: frame(
                "main",
                10.0,
                vec![
                    frame("parse", 30.0, vec![frame("lex", 20.0, vec![])]),
                    frame("render", 10.0, vec![]),
                ],
            ),
        })
    }

    #[test]
    fn layout_normalizes_and_flattens_in_preorder() {
        let c = chart();
        assert_eq!(c.total, 40.0);
        assert_eq!(c.max_depth, 2);
        let names: Vec<&str> = c.nodes.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, vec!["main", "parse", "lex", "render"]);
        assert_eq!(c.nodes[1].subtree_end, 3);
        assert_eq!(c.nodes[1].self_value, 10.0);
        assert_eq!(c.nodes[3].start, 30.0);
        assert_eq!(c.nodes[3].parent, Some(0));
    }

    #[test]
    fn zoomed_placements_span_ancestors_and_scale_descendants() {
        let c = chart();
        let p = rb_flame_placements(c.clone(), 2, 0.0);
        assert_eq!(p.len(), 3);
        assert_eq!((p[0].id, p[0].width), (1, 1.0));
        assert_eq!((p[1].id, p[1].width), (0, 1.0));
        assert_eq!((p[2].id, p[2].x, p[2].width), (2, 0.0, 1.0));
        assert_eq!(rb_flame_placements(c.clone(), 0, 0.3).len(), 3);
        assert_eq!(rb_flame_zoom_target(c.clone(), 99).id, 0);
        let crumbs: Vec<i64> = rb_flame_breadcrumb(c, 2).iter().map(|n| n.id).collect();
        assert_eq!(crumbs, vec![0, 1, 2]);
    }

    #[test]
    fn formats_values_and_percentages() {
        assert_eq!(
            rb_flame_format_value(Some("samples".into()), 1250.0),
            "1,250 samples"
        );
        assert_eq!(rb_flame_format_value(None, 40.5), "40.5");
        assert_eq!(rb_flame_format_value(None, 1_234_567.125), "1,234,567.12");
        assert_eq!(rb_flame_percent_text(40.0, 10.0), "25%");
        assert_eq!(rb_flame_percent_text(300.0, 10.0), "3.3%");
        assert_eq!(rb_flame_percent_text(0.0, 10.0), "0%");
        assert_eq!(
            rb_flame_label("render_frame".into(), 6).as_deref(),
            Some("rende…")
        );
        assert_eq!(rb_flame_label("abc".into(), 2), None);
        assert!(rb_flame_color_index("main".into(), 8) < 8);
    }

    #[test]
    fn fallback_lists_the_tree_and_top_self_time() {
        assert_eq!(
            rb_flame_markdown_fallback(chart()),
            "**CPU**\n\n- `main`: 40 ms (100%)\n  - `parse`: 30 ms (75%)\n    - `lex`: 20 ms (50%)\n  - `render`: 10 ms (25%)\n\nTop self time: `lex` 20 ms, `parse` 10 ms, `render` 10 ms"
        );
    }
}
