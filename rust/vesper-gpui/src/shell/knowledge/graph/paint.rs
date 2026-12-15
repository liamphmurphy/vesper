use super::*;
use std::collections::{BTreeMap, HashMap, HashSet};

pub(super) fn matches(title: &str, path: &str, query: &str) -> bool {
    query.is_empty() || title.to_lowercase().contains(query) || path.to_lowercase().contains(query)
}

pub(super) fn color(hex: &str) -> u32 {
    u32::from_str_radix(hex.trim_start_matches('#'), 16).unwrap_or(DIM)
}

pub(super) fn label(title: &str) -> String {
    let mut chars = title.chars().map(|c| if c.is_control() { ' ' } else { c });
    let mut text = chars.by_ref().take(28).collect::<String>();
    if chars.next().is_some() {
        text.pop();
        text.push('…');
    }
    text
}

pub(super) fn draw(
    s: &Snapshot,
    viewport: Viewport,
    area: Bounds<Pixels>,
    focus: Option<&str>,
    query: &str,
    w: &mut Window,
    cx: &mut App,
) {
    let (width, height) = (area.size.width.into(), area.size.height.into());
    let ppu = Viewport::pixels_per_world_unit(s.bounds, width, height, viewport.scale);
    let screen: HashMap<_, _> = s
        .nodes
        .iter()
        .map(|n| {
            let p = viewport.world_to_screen(n.x, n.y, s.bounds, width, height);
            (
                n.id.as_str(),
                (area.origin + point(px(p.x as f32), px(p.y as f32)), n),
            )
        })
        .collect();
    let focus = focus.filter(|id| screen.contains_key(id));
    let mut neighbors = HashSet::new();
    // Batch disconnected segments of the same style into one GPUI path.
    let mut paths = BTreeMap::new();
    for edge in &s.edges {
        let (Some(&(a, src)), Some(&(b, dst))) = (
            screen.get(edge.source.as_str()),
            screen.get(edge.target.as_str()),
        ) else {
            continue;
        };
        let lit = focus.is_some_and(|id| id == src.id || id == dst.id);
        let dim = focus.is_some() && !lit;
        if lit {
            neighbors.insert(src.id.as_str());
            neighbors.insert(dst.id.as_str());
        }
        let tint = if lit {
            ACCENT
        } else if dim {
            MUTED
        } else {
            src.color_hex
                .as_deref()
                .or(dst.color_hex.as_deref())
                .map(color)
                .unwrap_or(MUTED)
        };
        let path = paths
            .entry((lit, dim, edge.is_unresolved, tint))
            .or_insert_with(|| {
                let width = if lit {
                    1.6
                } else if dim {
                    0.75
                } else {
                    1.
                };
                let path = PathBuilder::stroke(px(width));
                if edge.is_unresolved {
                    path.dash_array(&[px(4.), px(3.)])
                } else {
                    path
                }
            });
        path.move_to(a);
        path.line_to(b);
    }
    for ((lit, dim, ghost, tint), path) in paths {
        let opacity = if dim {
            0.1
        } else if lit {
            0.95
        } else if ghost {
            0.4
        } else {
            0.48
        };
        if let Ok(path) = path.build() {
            w.paint_path(path, rgb(tint).opacity(opacity));
        }
    }

    let mut labels = Vec::new();
    let visible = area.dilate(px(12.));
    for node in &s.nodes {
        let (center, _) = screen[node.id.as_str()];
        if !visible.contains(&center) {
            continue;
        }
        let active = focus == Some(node.id.as_str());
        let found = matches(&node.title, &node.path, query);
        let dim = !active && (!found || (focus.is_some() && !neighbors.contains(node.id.as_str())));
        let minimum = if node.degree == 0 { 1.8 } else { 2.2 };
        let radius = px((node.radius * ppu).clamp(minimum, 9.5) as f32)
            + if active { px(1.2) } else { px(0.) };
        let circle = Bounds::new(
            center - point(radius, radius),
            size(radius * 2., radius * 2.),
        );
        let tint = node.color_hex.as_deref().map(color).unwrap_or(DIM);
        let fill_color = if node.is_unresolved { SUNKEN } else { tint };
        let mut dot =
            fill(circle, rgb(fill_color).opacity(if dim { 0.18 } else { 1. })).corner_radii(radius);
        if active {
            dot = dot.border_widths(px(1.5)).border_color(rgb(TEXT));
        }
        w.paint_quad(dot);
        if node.is_unresolved && !active {
            let mut ring = PathBuilder::stroke(px(1.1)).dash_array(&[px(2.), px(2.)]);
            let left = point(center.x - radius, center.y);
            let right = point(center.x + radius, center.y);
            ring.move_to(left);
            for end in [right, left] {
                ring.arc_to(point(radius, radius), px(0.), false, true, end);
            }
            if let Ok(path) = ring.build() {
                w.paint_path(path, rgb(DIM).opacity(if dim { 0.18 } else { 1. }));
            }
        }
        let opacity = layout::label_opacity(
            viewport.scale,
            s.nodes.len(),
            node.degree,
            active,
            found,
            !query.is_empty(),
        );
        if !dim && opacity > 0.04 {
            labels.push((active, node, center, radius, opacity));
        }
    }
    labels.sort_by_key(|(active, n, ..)| (!active, -n.degree, n.id.as_str()));
    let mut occupied: Vec<Bounds<Pixels>> = vec![];
    for (active, node, center, radius, opacity) in labels {
        let text = label(&node.title);
        let mut run = w.text_style().to_run(text.len());
        run.color = rgb(if active { TEXT } else { MUTED })
            .opacity(opacity as f32)
            .into();
        if active {
            run.font.weight = FontWeight::SEMIBOLD;
        }
        let line = w
            .text_system()
            .shape_line(text.into(), px(10.5), &[run], None);
        let origin = point(center.x - line.width * 0.5, center.y + radius + px(2.));
        let rect = Bounds::new(origin, size(line.width, px(14.))).dilate(px(2.));
        if !active && occupied.iter().any(|other| other.intersects(&rect)) {
            continue;
        }
        occupied.push(rect);
        let _ = line.paint(origin, px(14.), TextAlign::Left, None, w, cx);
    }
}
