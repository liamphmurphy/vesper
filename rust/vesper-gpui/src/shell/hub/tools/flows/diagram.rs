use super::*;
use crate::shell::style as hig;
use std::cell::Cell;
#[derive(Clone)]
struct MoveNode {
    workflow: String,
    id: String,
    title: String,
    offset: Point<Pixels>,
}
impl Render for MoveNode {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        card().w(px(176.)).child(label(self.title.clone()))
    }
}
// Keep sibling order stable while laying out each dependency layer.
fn auto_layout(mut g: Value) -> Result<Value, String> {
    let mut depths = HashMap::<String, usize>::new();
    let nodes = array(&g, "nodes");
    while depths.len() < nodes.len() {
        let before = depths.len();
        for node in nodes {
            let id = field(node, "id");
            if depths.contains_key(id) {
                continue;
            }
            let mut depth = Some(0);
            for edge in array(&g, "edges").iter().filter(|e| e["to"] == id) {
                let Some(parent) = depths.get(field(edge, "from")) else {
                    depth = None;
                    break;
                };
                depth = depth.map(|d| d.max(parent + 1));
            }
            if let Some(layer) = depth {
                depths.insert(id.to_owned(), layer);
            }
        }
        if before == depths.len() {
            return Err("Resolve cycles or missing connections before arranging steps.".into());
        }
    }
    let mut rows = HashMap::new();
    if let Some(nodes) = g["nodes"].as_array_mut() {
        for node in nodes {
            let column = depths[field(node, "id")];
            let row = rows.entry(column).or_insert(0);
            node["x"] = json!(24 + column * 292);
            node["y"] = json!(48 + *row * 136);
            *row += 1;
        }
    }
    Ok(g)
}

impl Workspace {
    pub(super) fn flow_graph(
        &self,
        graph: &Value,
        run: Option<&Value>,
        editable: bool,
        cx: &Cx,
    ) -> Div {
        let selected = self.hub.tools.flow.node.clone();
        let states = run.map(|r| array(r, "steps")).unwrap_or_default();
        let document = ng_workflow_to_document(
            as_graph(graph),
            Some(selected.clone()),
            None,
            states
                .iter()
                .map(|s| NgNodeStepStatus {
                    node_id: string(s, "node_id"),
                    status: string(s, "state"),
                })
                .collect(),
            None,
        );
        let minx = document
            .nodes
            .iter()
            .map(|n| n.frame.min_x())
            .fold(0., f64::min);
        let miny = document
            .nodes
            .iter()
            .map(|n| n.frame.min_y())
            .fold(120., f64::min);
        let mut width = 460f32;
        let mut height = 160f32;
        let mut points = HashMap::new();
        for node in &document.nodes {
            let x = (node.frame.min_x() - minx).clamp(0., 100_000.) as f32 + 16.;
            let y = (node.frame.min_y() - miny).clamp(0., 100_000.) as f32 + 32.;
            width = width.max(x + 204.);
            height = height.max(y + 124.);
            points.insert(node.id.clone(), (x, y));
        }
        let flow = &self.hub.tools.flow;
        let selected = if run.is_some() && flow.follow {
            states
                .last()
                .map(|v| string(v, "node_id"))
                .unwrap_or_default()
        } else {
            selected
        };
        let unit = self.interface_scale.max(1.);
        let zoom = flow.zoom.unwrap_or_else(|| {
            ((self.pane_width - 72.).max(220.) / width)
                .min(350. / height)
                .clamp(0.3, 1.)
        });
        let scale = zoom * unit;
        let mut navigator = row().flex_wrap();
        for (id, name, factor) in [
            ("fit-flow", "Fit", 0.),
            ("smaller-flow", "−", 0.8),
            ("reset-flow", "100%", 1.),
            ("larger-flow", "+", 1.25),
        ] {
            navigator = navigator.child(link(id, name, cx, move |s, _, cx| {
                let f = &mut s.hub.tools.flow;
                let viewport = f.graph_scroll.bounds().size;
                let z = if factor == 0. {
                    (f32::from(viewport.width) / (width * unit))
                        .min(350. / (height * unit))
                        .min(1.)
                } else if factor == 1. {
                    1.
                } else {
                    zoom * factor
                };
                f.zoom = Some(z.clamp(0.05, 2.));
                f.graph_scroll.set_offset(Point::default());
                cx.notify();
            }));
        }
        if let Some(&(x, y)) = points.get(&selected) {
            navigator = navigator.child(link("focus-node", "Zoom to step", cx, move |s, _, _| {
                let f = &mut s.hub.tools.flow;
                let size = f.graph_scroll.bounds().size;
                f.zoom = Some(1.25);
                f.graph_scroll.set_offset(point(
                    size.width * 0.5 - px((x + 88.) * 1.25 * unit),
                    size.height * 0.5 - px((y + 36.) * 1.25 * unit),
                ));
            }));
        }
        if run.is_some() {
            navigator = navigator.child(link(
                "follow-flow",
                if flow.follow {
                    "Following live"
                } else {
                    "Follow live"
                },
                cx,
                |s, _, _| {
                    let f = &mut s.hub.tools.flow;
                    f.follow = !f.follow;
                },
            ))
        }

        if editable && !document.nodes.is_empty() {
            let index = document.nodes.iter().position(|n| n.id == selected);
            navigator = navigator.child(muted(match index {
                Some(i) => format!("Step {} of {}", i + 1, document.nodes.len()),
                None => format!("{} steps", document.nodes.len()),
            }));
            for (name, icon, at) in [
                (
                    "Previous step",
                    Glyph::ChevronLeft,
                    index.and_then(|i| i.checked_sub(1)),
                ),
                (
                    "Next step",
                    Glyph::ChevronRight,
                    Some(index.map_or(0, |i| i + 1)),
                ),
            ] {
                let target = at
                    .and_then(|i| document.nodes.get(i))
                    .map(|n| (n.id.clone(), points[&n.id]));
                navigator = navigator.child(
                    tool(name, hig::icon(icon, MUTED, 15.))
                        .debug_selector(move || name.to_owned())
                        .disabled(target.is_none())
                        .on_click(cx.listener(move |ws, _, _, cx| {
                            if let Some((id, (x, y))) = &target {
                                let flow = &mut ws.hub.tools.flow;
                                flow.node = id.clone();
                                let size = flow.graph_scroll.bounds().size;
                                flow.graph_scroll.set_offset(point(
                                    size.width * 0.5 - px((*x + 88.) * scale),
                                    size.height * 0.5 - px((*y + 36.) * scale),
                                ));
                                cx.notify();
                            }
                        })),
                );
            }
        }
        if editable {
            let original = graph.clone();
            let id = self.hub.tools.flow.workflow.clone().unwrap_or_default();
            navigator = navigator.child(link("auto-layout", "Auto-layout", cx, move |s, w, cx| {
                match auto_layout(original.clone())
                    .and_then(|next| s.save_graph(&id, &original, next, w, cx))
                {
                    Ok(()) => {
                        s.hub.tools.flow.zoom = None;
                        s.hub.tools.flow.graph_scroll.set_offset(Point::default());
                    }
                    Err(msg) => s.hub.notice = Some(msg),
                }
            }));
        }
        let mut paths = vec![];
        let mut labels = vec![];
        let mut routes = row().flex_wrap().gap_1();
        let mut lane = 0;
        for edge in document.edges {
            if let (Some(&(x, y)), Some(&(u, v))) = (points.get(&edge.from), points.get(&edge.to)) {
                // Jump over intermediate steps in the gutter, including joins
                // where a branch skips a human gate. Keep route names outside
                // the zoomed content so they remain legible at Fit.
                let bypass = u <= x + 176.
                    || points.values().any(|&(a, b)| {
                        a > x && a < u && b + 72. >= y.min(v) && b <= y.max(v) + 72.
                    });
                let track = bypass.then(|| {
                    let level = 8. + (lane % 4) as f32 * 6.;
                    lane += 1;
                    level
                });
                paths.push((
                    x + 176.,
                    y + 36.,
                    u,
                    v + 36.,
                    selected == edge.from || selected == edge.to,
                    track,
                ));
                if let Some(name) = edge.label.filter(|s| !s.trim().is_empty()) {
                    let id = edge.from.clone();
                    let route = array(graph, "edges")
                        .iter()
                        .find(|e| e["from"] == edge.from && e["to"] == edge.to);
                    let condition = route
                        .filter(|e| !field(e, "label").is_empty())
                        .map(|e| field(e, "condition"))
                        .unwrap_or_default();
                    let caption = if !condition.is_empty() && !name.eq_ignore_ascii_case(condition)
                    {
                        format!("{condition} · {name} → {}", step_name(graph, &edge.to))
                    } else {
                        format!("{name} → {}", step_name(graph, &edge.to))
                    };
                    routes = routes.child(
                        tab(("route-label", paths.len()), caption, selected == id).on_click(
                            cx.listener(move |s, _, _, cx| {
                                s.hub.tools.flow.follow = false;
                                s.hub.tools.flow.node = id.clone();
                                cx.notify();
                            }),
                        ),
                    );
                    if scale >= 0.9 && track.is_none() && u - x > 270. {
                        labels.push(
                            muted(name)
                                .absolute()
                                .left(px((x + 181.) * scale))
                                .top(px((y + v) * 0.5 * scale + 7.))
                                .w(px((u - x - 186.) * scale))
                                .truncate()
                                .bg(rgb(hig::SUNKEN)),
                        );
                    }
                }
            }
        }
        let origin = Rc::new(Cell::new(Point::default()));
        let bounds = origin.clone();
        let plot = canvas(
            move |a, _, _| bounds.set(a.origin),
            move |a, _, w, _| {
                for (x, y, u, v, highlight, track) in paths {
                    let mut path = PathBuilder::stroke(px(1.6));
                    let pt = |x: f32, y: f32| a.origin + point(px(x * scale), px(y * scale));
                    let bend = ((u - x).abs() * 0.45).max(25.);
                    path.move_to(pt(x, y));
                    if let Some(level) = track {
                        for (a, b) in [
                            (x + 16., y),
                            (x + 16., level),
                            (u - 16., level),
                            (u - 16., v),
                            (u, v),
                        ] {
                            path.line_to(pt(a, b));
                        }
                    } else {
                        path.cubic_bezier_to(pt(u, v), pt(x + bend, y), pt(u - bend, v));
                    }
                    path.move_to(pt(u - 7., v - 5.));
                    path.line_to(pt(u, v));
                    path.line_to(pt(u - 7., v + 5.));
                    if let Ok(p) = path.build() {
                        w.paint_path(p, rgb(if highlight { BLUE } else { hig::SOFT }));
                    }
                }
            },
        )
        .absolute()
        .size_full();
        let key = self.hub.tools.flow.workflow.clone().unwrap_or_default();
        let mut diagram = div()
            .relative()
            .w(px(width * scale))
            .h(px(height * scale))
            .flex_shrink_0()
            .child(plot)
            .children(labels);
        let mut description = None;
        for (i, node) in document.nodes.into_iter().enumerate() {
            let (x, y) = points[&node.id];
            let active = node.id == selected;
            let state = states.iter().rev().find(|v| v["node_id"] == node.id);
            let tint = match state.map(|v| field(v, "state")) {
                Some("done") => GREEN,
                Some("failed") => RED,
                Some("waiting") => GOLD,
                _ => BLUE,
            };
            let id = node.id.clone();
            let eyebrow = state
                .map(|s| string(s, "state").to_uppercase())
                .or(node.eyebrow)
                .unwrap_or_default();
            let detail = format!("{} · {}", node.title, node.subtitle);
            if active {
                let mut summary = stack().child(label(detail.clone()).text_size(rems(1.)));
                for edge in array(graph, "edges")
                    .iter()
                    .filter(|e| e["from"] == node.id)
                {
                    let rule = ["condition", "label"]
                        .into_iter()
                        .map(|k| field(edge, k))
                        .find(|v| !v.is_empty())
                        .unwrap_or("Next");
                    summary = summary.child(
                        muted(format!("{rule} → {}", step_name(graph, field(edge, "to"))))
                            .text_size(rems(0.875)),
                    );
                }
                description = Some(summary);
            }
            let content = stack()
                .absolute()
                .left(px(x * scale))
                .top(px(y * scale))
                .w(px(176. * scale))
                .h(px(72. * scale))
                .overflow_hidden()
                .justify_center()
                .px(px(10. * scale))
                .rounded_md()
                .border_1()
                .border_color(rgb(if active { BLUE } else { BORDER }))
                .bg(rgb(if active { hig::SELECTED } else { SURFACE }))
                .when(scale >= 0.84, |v| {
                    v.child(
                        muted(eyebrow)
                            .text_size(px(12. * scale))
                            .text_color(rgb(tint))
                            .truncate(),
                    )
                })
                .child(
                    label(node.title.clone())
                        .text_size(px((14. * scale).max(10.)))
                        .truncate(),
                )
                .when(scale >= 0.9, |v| {
                    v.child(muted(node.subtitle).text_size(px(12. * scale)).truncate())
                })
                .id(("node", i))
                .debug_selector(move || format!("workflow-step-{i}"))
                .tab_index(0)
                .role(Role::Button)
                .aria_label(detail.clone())
                .tooltip(move |w, cx| {
                    gpui_component::tooltip::Tooltip::new(detail.clone()).build(w, cx)
                })
                .focus(|d| d.border_color(rgb(BLUE)))
                .cursor_pointer()
                .on_click(cx.listener(move |s, _, _, cx| {
                    s.hub.tools.flow.follow = false;
                    s.hub.tools.flow.node = id.clone();
                    cx.notify()
                }))
                .when(editable, |b| {
                    b.on_drag(
                        MoveNode {
                            workflow: key.clone(),
                            id: node.id,
                            title: node.title,
                            offset: Point::default(),
                        },
                        |m, offset, _, cx| {
                            cx.new(|_| MoveNode {
                                offset,
                                ..m.clone()
                            })
                        },
                    )
                });
            diagram = diagram.child(content)
        }
        let frame = div()
            .id("flow-graph")
            .h(px((height * scale).clamp(150., 350.)))
            .w_full()
            .flex_shrink_0()
            .overflow_scroll()
            .rounded_lg()
            .bg(rgb(hig::SUNKEN))
            .child(diagram)
            .track_scroll(&self.hub.tools.flow.graph_scroll)
            .on_scroll(cx.listener(|ws, _, _, cx| {
                if ws.hub.tools.flow.follow {
                    ws.hub.tools.flow.follow = false;
                    cx.notify()
                }
            }))
            .when(editable, |d| {
                d.on_drop(cx.listener(move |s, drag: &MoveNode, w, cx| {
                    if drag.workflow != key || s.hub.busy {
                        return;
                    }
                    let Some(flow) = s
                        .hub
                        .rows("Automation", "workflows")
                        .iter()
                        .find(|v| v["id"] == key)
                    else {
                        return;
                    };
                    let original = flow["draft"].clone();
                    let mut g = original.clone();
                    if let Some(node) = g["nodes"]
                        .as_array_mut()
                        .and_then(|nodes| nodes.iter_mut().find(|v| v["id"] == drag.id))
                    {
                        let p = w.mouse_position() - origin.get() - drag.offset;
                        node["x"] = json!((f64::from(p.x) / f64::from(scale) - 16. + minx).max(0.));
                        node["y"] = json!((f64::from(p.y) / f64::from(scale) - 32. + miny).max(0.));
                        s.hub.tools.flow.node = drag.id.clone();
                        if let Err(e) = s.save_graph(&key, &original, g, w, cx) {
                            s.hub.notice = Some(e)
                        }
                    }
                }))
            });
        stack()
            .flex_shrink_0()
            .gap_1()
            .child(navigator)
            .children(description)
            .child(frame)
            .child(routes)
            .when(editable, |d| {
                d.child(muted("Select a step to edit. Drag to reposition."))
            })
    }
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn step_navigation_reveals_the_last_step_in_a_narrow_editor(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let mut view = None;
    let window = cx.open_window(size(px(760.), px(760.)), |w, cx| {
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |ws, cx| {
            ws.show_route(Route::Workflows, w, cx);
            ws.tool_fixture(Route::Workflows, 0, cx);
        });
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let mut ui = gpui::VisualTestContext::from_window(window.into(), cx);
    ui.run_until_parked();
    for _ in 0..2 {
        let next = ui.debug_bounds("Next step").unwrap();
        ui.simulate_click(next.center(), Default::default());
        ui.run_until_parked();
    }
    let end = ui.debug_bounds("workflow-step-3").unwrap();
    ui.read(|cx| {
        let flow = &view.as_ref().unwrap().read(cx).hub.tools.flow;
        assert_eq!(flow.node, "post");
        let frame = flow.graph_scroll.bounds();
        assert!(end.right() <= frame.right() && end.left() >= frame.left());
    });
}

#[core::prelude::v1::test]
fn layout_handles_out_of_order_steps_and_preserves_branch_rules() {
    let g = json!({"nodes":[{"id":"end"},{"id":"b"},{"id":"a"}],"edges":[{"from":"a","to":"end","condition":"ok"},{"from":"a","to":"b"},{"from":"b","to":"end"}]});
    let mut out = auto_layout(g.clone()).unwrap();
    assert_eq!(out["edges"], g["edges"]);
    assert!(n(&out["nodes"][0], "x") > n(&out["nodes"][1], "x"));
    out["edges"][1]["from"] = json!("end");
    assert!(auto_layout(out).is_err());
}
