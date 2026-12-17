use super::*;
use crate::shell::rich::frame::ink as rgb;
use controls::{State, chip};
use std::collections::{HashMap, VecDeque};

const NODE_HEIGHT: f32 = 34.;

pub(super) struct Graph {
    nodes: Vec<RbGraphNode>,
    edges: Vec<Edge>,
    centers: Vec<(f32, f32)>,
    columns: usize,
    rows: usize,
}
struct Edge {
    from: usize,
    to: usize,
    label: Option<String>,
    directed: bool,
}

pub(in crate::shell::rich) fn graph(spec: RbGraphSpec) -> Diagram {
    let ids: HashMap<_, _> = spec
        .nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (&n.id, i))
        .collect();
    let edges = spec
        .edges
        .into_iter()
        .map(|edge| Edge {
            from: ids[&edge.from],
            to: ids[&edge.to],
            label: edge.label,
            directed: edge.directed,
        })
        .collect::<Vec<_>>();
    let (centers, columns, rows) = layout(spec.nodes.len(), &edges);
    Diagram {
        graph: Some(Arc::new(Graph {
            nodes: spec.nodes,
            edges,
            centers,
            columns,
            rows,
        })),
        ..Diagram::new(spec.title, spec.subtitle, String::new())
    }
}

// Columns represent distance from a root. For a component with no candidate
// root, start at its first node. Each column keeps source order.
fn layout(count: usize, edges: &[Edge]) -> (Vec<(f32, f32)>, usize, usize) {
    let mut incoming = vec![false; count];
    let mut adjacency = vec![vec![]; count];
    for edge in edges.iter().filter(|e| e.from != e.to) {
        adjacency[edge.from].push(edge.to);
        adjacency[edge.to].push(edge.from);
        incoming[edge.to] = true;
    }
    let mut ranks = vec![None; count];
    if edges.is_empty() {
        let columns = (count as f32).sqrt().ceil().max(1.) as usize;
        for (i, rank) in ranks.iter_mut().enumerate() {
            *rank = Some(i % columns);
        }
    }
    for seed in (0..count).filter(|&i| !incoming[i]).chain(0..count) {
        if ranks[seed].is_some() {
            continue;
        }
        ranks[seed] = Some(0);
        let mut frontier = VecDeque::from([seed]);
        while let Some(node) = frontier.pop_front() {
            let rank = ranks[node].unwrap();
            for &other in &adjacency[node] {
                if ranks[other].is_none() {
                    ranks[other] = Some(rank + 1);
                    frontier.push_back(other);
                }
            }
        }
    }
    let columns = ranks.iter().flatten().max().copied().unwrap_or(0) + 1;
    let mut buckets = vec![vec![]; columns];
    for (i, rank) in ranks.into_iter().enumerate() {
        buckets[rank.unwrap()].push(i);
    }
    let rows = buckets.iter().map(Vec::len).max().unwrap_or(0);
    let mut centers = vec![(0.5, 0.5); count];
    for (column, bucket) in buckets.iter().enumerate() {
        let x = (column as f32 + 0.5) / columns as f32;
        for (row, &i) in bucket.iter().enumerate() {
            let y = if bucket.len() == 1 {
                0.5
            } else {
                0.2 + 0.6 * row as f32 / (bucket.len() - 1) as f32
            };
            centers[i] = (x, y);
        }
    }
    (centers, columns, rows)
}

fn node_width(node: &RbGraphNode) -> f32 {
    (86. * node.size.sqrt() as f32).clamp(68., 112.)
}

impl Edge {
    fn touches(&self, i: usize) -> bool {
        self.from == i || self.to == i
    }
}

impl Graph {
    pub(super) fn render(
        self: &Arc<Self>,
        base: Div,
        title: Option<&str>,
        subtitle: Option<&str>,
        state: &Entity<State>,
        s: &State,
    ) -> Div {
        let focus = s
            .isolate
            .or_else(|| (s.expanded != Some(false)).then_some(0))
            .filter(|&i| i < self.nodes.len());
        let paint = self.clone();
        let mut plot = div()
            .relative()
            .w_full()
            .h(px(
                256_f32.max((self.rows.saturating_sub(1) as f32) * 46. / 0.6)
            ))
            .rounded(px(10.))
            .border_1()
            .border_color(rgb(BORDER))
            .bg(rgb(hig::SUNKEN))
            .overflow_hidden()
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| paint.paint(bounds, focus, window),
                )
                .absolute()
                .size_full(),
            );
        for (i, node) in self.nodes.iter().enumerate() {
            let selected = focus == Some(i);
            let neighbor = focus.is_some_and(|f| {
                self.edges
                    .iter()
                    .any(|edge| edge.touches(i) && edge.touches(f))
            });
            let role = if selected {
                BLUE
            } else if neighbor {
                GREEN
            } else {
                VIOLET
            };
            let width = node_width(node);
            let tint = rgb(role);
            let (x, y) = self.centers[i];
            let description = node.group.as_ref().map_or_else(
                || node.label.clone(),
                |group| format!("{} · {group}", node.label),
            );
            plot = plot.child(
                div()
                    .absolute()
                    .left(relative(x))
                    .top(relative(y))
                    .ml(px(-width / 2.))
                    .mt(px(-NODE_HEIGHT / 2.))
                    .size(px(width))
                    .h(px(NODE_HEIGHT))
                    .when(selected, |d| {
                        d.rounded(px(8.)).child(
                            div()
                                .absolute()
                                .inset(px(-5.))
                                .rounded(px(12.))
                                .bg(tint.opacity(0.15)),
                        )
                    })
                    .child(
                        chip(
                            ("graph-node", i),
                            node.label.clone(),
                            selected,
                            state,
                            move |s| {
                                s.isolate = (!selected).then_some(i);
                                s.expanded = Some(!selected);
                            },
                        )
                        .toggled(selected)
                        .accessibility_label(description.clone())
                        .tooltip(description)
                        .w_full()
                        .h_full()
                        .rounded(px(8.))
                        .text_size(px(12.))
                        .bg(if selected { tint } else { rgb(hig::RAISED) })
                        .border_color(tint.opacity(0.55))
                        .text_color(if selected {
                            gpui::rgb(palette::foreground(palette::raw(role)))
                        } else {
                            tint
                        }),
                    ),
            );
        }

        let widest = self.nodes.iter().map(node_width).fold(0f32, f32::max);
        let width = self.columns as f32 * (widest + 14.);
        let width = if s.large {
            (width * 1.35).max(1040.)
        } else {
            width
        };
        let subtitle = subtitle.map(str::to_owned).unwrap_or_else(|| {
            format!(
                "{} nodes · {} connections",
                self.nodes.len(),
                self.edges.len()
            )
        });
        let mut details = footer();
        if let Some(i) = focus {
            let node = &self.nodes[i];
            let neighbors = self.nodes.iter().enumerate().filter(|&(j, _)| {
                j != i
                    && self
                        .edges
                        .iter()
                        .any(|edge| edge.touches(i) && edge.touches(j))
            });
            details = details
                .child(strong(node.label.clone()))
                .children(node.group.clone().map(muted));
            let mut neighbors = neighbors.peekable();
            if neighbors.peek().is_some() {
                details = details
                    .child(muted("connects to".into()))
                    .children(neighbors.map(|(j, neighbor)| {
                        chip(
                            ("graph-neighbor", j),
                            neighbor.label.clone(),
                            false,
                            state,
                            move |s| {
                                s.isolate = Some(j);
                            },
                        )
                    }));
            }
        }
        let mut edges = self
            .edges
            .iter()
            .filter(|edge| {
                focus.is_none_or(|i| edge.touches(i))
                    && (focus.is_none()
                        || edge.label.is_some()
                        || edge.directed
                        || edge.from == edge.to)
            })
            .map(|edge| {
                let arrow = if edge.directed { "→" } else { "↔" };
                let names = format!(
                    "{} {arrow} {}",
                    self.nodes[edge.from].label, self.nodes[edge.to].label
                );
                pill(
                    edge.label
                        .as_ref()
                        .map_or_else(|| names.clone(), |label| format!("{names} · {label}")),
                    MUTED,
                )
            })
            .peekable();
        header(
            base,
            Some(title.unwrap_or("Graph")),
            Some(&subtitle),
            Some(controls::card_pill("Interactive", VIOLET)),
        )
        .child(viewport(plot, width))
        .child(
            details
                .when(focus.is_some(), |d| {
                    d.child(chip("graph-reset", "Show all", false, state, |s| {
                        s.isolate = None;
                        s.expanded = Some(false);
                    }))
                })
                .child(chip(
                    "graph-zoom",
                    if s.large { "Fit" } else { "Enlarge" },
                    false,
                    state,
                    |s| s.large = !s.large,
                )),
        )
        .when(edges.peek().is_some(), |d| d.child(row().children(edges)))
    }

    fn paint(&self, bounds: Bounds<Pixels>, focus: Option<usize>, window: &mut Window) {
        let at = |i: usize| {
            let (x, y) = self.centers[i];
            bounds.origin + point(bounds.size.width * x, bounds.size.height * y)
        };
        for highlighted in [false, true] {
            for edge in self
                .edges
                .iter()
                .filter(|edge| highlighted == focus.is_some_and(|i| edge.touches(i)))
            {
                let from = at(edge.from);
                let to = at(edge.to);
                let half_width = node_width(&self.nodes[edge.to]) / 2.;
                let mut path = PathBuilder::stroke(px(2.));
                if edge.from == edge.to {
                    let a = from + point(px(-14.), px(-NODE_HEIGHT / 2.));
                    let b = from + point(px(14.), px(-NODE_HEIGHT / 2.));
                    path.move_to(a);
                    path.cubic_bezier_to(
                        b,
                        a + point(px(-24.), px(-33.)),
                        b + point(px(24.), px(-33.)),
                    );
                    if edge.directed {
                        arrow(&mut path, b, (-0.6, 0.8));
                    }
                } else {
                    path.move_to(from);
                    if edge.directed {
                        let dx = f32::from(to.x - from.x);
                        let dy = f32::from(to.y - from.y);
                        let len = dx.hypot(dy);
                        let stop = (half_width / dx.abs()).min((NODE_HEIGHT / 2.) / dy.abs());
                        let tip = to - point(px(dx * stop), px(dy * stop));
                        path.line_to(tip);
                        arrow(&mut path, tip, (dx / len, dy / len));
                    } else {
                        path.line_to(to);
                    }
                }
                if let Ok(path) = path.build() {
                    window.paint_path(
                        path,
                        if highlighted {
                            rgb(BLUE)
                        } else {
                            rgb(MUTED).opacity(0.38)
                        },
                    );
                }
            }
        }
    }
}

fn arrow(path: &mut PathBuilder, tip: Point<Pixels>, (x, y): (f32, f32)) {
    path.move_to(tip - point(px(8. * x + 4. * y), px(8. * y - 4. * x)));
    path.line_to(tip);
    path.line_to(tip - point(px(8. * x - 4. * y), px(8. * y + 4. * x)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graph_layers_follow_connections_and_handle_cycles() {
        let edge = |from, to| Edge {
            from,
            to,
            label: None,
            directed: true,
        };
        let (centers, columns, rows) = layout(
            6,
            &[
                edge(0, 1),
                edge(0, 2),
                edge(1, 3),
                edge(2, 4),
                edge(3, 5),
                edge(1, 5),
                edge(5, 4),
            ],
        );
        assert_eq!((columns, rows), (3, 3));
        assert!(centers[0].0 < centers[1].0 && centers[1].0 < centers[3].0);
        assert_eq!(centers[1].0, centers[2].0);
        assert!(centers[1].1 < centers[2].1);
        let (cycle, _, _) = layout(4, &[edge(0, 1), edge(1, 0), edge(2, 2)]);
        for (i, &p) in cycle.iter().enumerate() {
            assert!(!cycle[..i].contains(&p));
        }
    }
}
