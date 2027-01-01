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
        card().w(px(192.)).child(label(self.title.clone()))
    }
}

pub(super) fn node_visual(node: &Value) -> (u32, &'static str, Glyph) {
    let cfg = &node["config"];
    match field(node, "type") {
        "trigger" => (hig::SOFT, "TRIGGER", Glyph::Zap),
        "agent" if cfg["images"] == true => (BLUE, "AGENT · IMAGE", Glyph::Image),
        "agent" | "enrich" => (hig::VIOLET, "AGENT", Glyph::Sparkles),
        "gate" => (GOLD, "APPROVAL GATE", Glyph::ShieldCheck),
        "branch" => (hig::VIOLET, "BRANCH", Glyph::GitBranch),
        "action" => (BLUE, "ACTION", Glyph::Zap),
        "library" => (GREEN, "LIBRARY", Glyph::BookOpen),
        "chat" => (GREEN, "CHAT", Glyph::MessageSquare),
        "wiki" => (GREEN, "KNOWLEDGE", Glyph::BookOpen),
        _ => (BLUE, "STEP", Glyph::Workflow),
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
        fill_height: bool,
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
        let node_w = 192f32;
        let node_h = 76f32;
        let mut width = 520f32;
        let mut height = 240f32;
        let mut points = HashMap::new();
        for node in &document.nodes {
            let x = (node.frame.min_x() - minx).clamp(0., 100_000.) as f32 + 24.;
            let y = (node.frame.min_y() - miny).clamp(0., 100_000.) as f32 + 40.;
            width = width.max(x + node_w + 40.);
            height = height.max(y + node_h + 64.);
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
        let available_w = if fill_height {
            (self.pane_width - 390.).max(320.)
        } else {
            (self.pane_width - 72.).max(240.)
        };
        let available_h = if fill_height { 480. } else { 340. };
        let zoom = flow.zoom.unwrap_or_else(|| {
            (available_w / width)
                .min(available_h / height)
                .clamp(0.45, 1.)
        });
        let scale = zoom * unit;
        let zoom_pct = format!("{}%", (zoom * 100.).round() as i32);

        // Floating canvas zoom & step navigation pill.
        let mut nav_pill = row()
            .gap_1()
            .px_2()
            .py_1()
            .rounded(px(10.))
            .bg(rgb(hig::RAISED))
            .border_1()
            .border_color(rgb(BORDER));
        for (id, name, factor) in [
            ("fit-flow", "Fit", 0.),
            ("smaller-flow", "−", 0.8),
            ("reset-flow", zoom_pct.as_str(), 1.),
            ("larger-flow", "+", 1.25),
        ] {
            nav_pill = nav_pill.child(link(id, name.to_owned(), cx, move |s, _, cx| {
                let f = &mut s.hub.tools.flow;
                let viewport = f.graph_scroll.bounds().size;
                let z = if factor == 0. {
                    let vw = f32::from(viewport.width).max(240.);
                    let vh = f32::from(viewport.height).max(240.);
                    (vw / (width * unit)).min(vh / (height * unit)).min(1.)
                } else if factor == 1. {
                    1.
                } else {
                    zoom * factor
                };
                f.zoom = Some(z.clamp(0.2, 2.));
                f.graph_scroll.set_offset(Point::default());
                cx.notify();
            }));
        }
        if editable {
            let original = graph.clone();
            let id = self.hub.tools.flow.workflow.clone().unwrap_or_default();
            nav_pill = nav_pill
                .child(div().w(px(1.)).h(px(16.)).bg(rgb(BORDER)))
                .child(link(
                    "auto-layout",
                    "Auto-layout",
                    cx,
                    move |s, w, cx| match auto_layout(original.clone())
                        .and_then(|next| s.save_graph(&id, &original, next, w, cx))
                    {
                        Ok(()) => {
                            s.hub.tools.flow.zoom = None;
                            s.hub.tools.flow.graph_scroll.set_offset(Point::default());
                        }
                        Err(msg) => s.hub.notice = Some(msg),
                    },
                ));
        }
        if editable && !document.nodes.is_empty() {
            let index = document.nodes.iter().position(|n| n.id == selected);
            nav_pill = nav_pill
                .child(div().w(px(1.)).h(px(16.)).bg(rgb(BORDER)))
                .child(muted(match index {
                    Some(i) => format!("{}/{}", i + 1, document.nodes.len()),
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
                nav_pill = nav_pill.child(
                    tool(name, hig::icon(icon, MUTED, 15.))
                        .debug_selector(move || name.to_owned())
                        .disabled(target.is_none())
                        .on_click(cx.listener(move |ws, _, _, cx| {
                            if let Some((id, (x, y))) = &target {
                                let flow = &mut ws.hub.tools.flow;
                                flow.node = id.clone();
                                let size = flow.graph_scroll.bounds().size;
                                flow.graph_scroll.set_offset(point(
                                    size.width * 0.5 - px((*x + node_w * 0.5) * scale),
                                    size.height * 0.5 - px((*y + node_h * 0.5) * scale),
                                ));
                                cx.notify();
                            }
                        })),
                );
            }
        }
        if let Some(&(x, y)) = points.get(&selected) {
            nav_pill = nav_pill.child(link("focus-node", "Center", cx, move |s, _, _| {
                let f = &mut s.hub.tools.flow;
                let size = f.graph_scroll.bounds().size;
                f.zoom = Some(1.0);
                f.graph_scroll.set_offset(point(
                    size.width * 0.5 - px((x + node_w * 0.5) * unit),
                    size.height * 0.5 - px((y + node_h * 0.5) * unit),
                ));
            }));
        }
        if run.is_some() {
            nav_pill = nav_pill.child(link(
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
            ));
        }

        // Quick-add step palette pill (shown in editable builder mode).
        let key = self.hub.tools.flow.workflow.clone().unwrap_or_default();
        let add_pill = editable.then(|| {
            let mut bar = row()
                .flex_wrap()
                .gap_1()
                .px_2()
                .py_1()
                .rounded(px(10.))
                .bg(rgb(hig::RAISED))
                .border_1()
                .border_color(rgb(BORDER))
                .child(
                    div()
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(MUTED))
                        .px_1()
                        .child("ADD"),
                );
            for (i, step) in ng_workflow_palette()
                .into_iter()
                .flat_map(|g| g.items)
                .enumerate()
            {
                let key = key.clone();
                let accent = match step.node_type.as_str() {
                    "gate" => GOLD,
                    "library" | "chat" | "wiki" => GREEN,
                    "branch" | "agent" | "enrich" => hig::VIOLET,
                    _ => BLUE,
                };
                bar = bar.child(
                    link(
                        ("add-step", i),
                        format!("+ {}", step.label),
                        cx,
                        move |s, w, cx| {
                            if let Some(v) = s
                                .hub
                                .rows("Automation", "workflows")
                                .iter()
                                .find(|a| a["id"] == key)
                                .cloned()
                            {
                                let nodes = array(&v["draft"], "nodes");
                                let id = ng_workflow_new_node_id(
                                    nodes.iter().map(|n| string(n, "id")).collect(),
                                    step.node_type.clone(),
                                );
                                s.edit_node(
                                    &v,
                                    json!({
                                        "id": id,
                                        "title": step.label,
                                        "type": step.node_type,
                                        "x": 40 + nodes.len() * 260,
                                        "y": 160,
                                        "config": {}
                                    }),
                                    true,
                                    w,
                                    cx,
                                )
                            }
                        },
                    )
                    .bg(rgb(SURFACE))
                    .text_color(rgb(accent)),
                );
            }
            bar
        });

        let mut paths = vec![];
        let mut retry_paths = vec![];
        let mut labels = vec![];
        let mut routes = row().flex_wrap().gap_1();
        let mut has_routes = false;
        let mut lane = 0;
        for edge in document.edges {
            if let (Some(&(x, y)), Some(&(u, v))) = (points.get(&edge.from), points.get(&edge.to)) {
                let bypass = u <= x + node_w
                    || points.values().any(|&(a, b)| {
                        a > x && a < u && b + node_h >= y.min(v) && b <= y.max(v) + node_h
                    });
                let track = bypass.then(|| {
                    let level = 12. + (lane % 4) as f32 * 8.;
                    lane += 1;
                    level
                });
                paths.push((
                    x + node_w,
                    y + node_h * 0.5,
                    u,
                    v + node_h * 0.5,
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
                    has_routes = true;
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
                                .left(px((x + node_w + 6.) * scale))
                                .top(px((y + v) * 0.5 * scale + 10.))
                                .w(px((u - x - node_w - 12.) * scale))
                                .truncate()
                                .bg(rgb(hig::SUNKEN)),
                        );
                    }
                }
            }
        }
        // Visualize human-gate retry loops (`config.retry_from`) as distinct amber return paths.
        for raw_node in array(graph, "nodes") {
            if field(raw_node, "type") != "gate" {
                continue;
            }
            let from_id = field(raw_node, "id");
            let retry_to = field(&raw_node["config"], "retry_from");
            if !retry_to.is_empty()
                && let (Some(&(gx, gy)), Some(&(tx, ty))) =
                    (points.get(from_id), points.get(retry_to))
            {
                let bottom = gy.max(ty) + node_h + 26.;
                height = height.max(bottom + 24.);
                retry_paths.push((
                    gx + node_w * 0.5,
                    gy + node_h,
                    tx + node_w * 0.5,
                    ty + node_h,
                    bottom,
                ));
            }
        }

        let origin = Rc::new(Cell::new(Point::default()));
        let bounds = origin.clone();
        let plot = canvas(
            move |a, _, _| bounds.set(a.origin),
            move |a, _, w, _| {
                // Subtle dot-grid background across the diagram surface.
                let spacing = 24.0f32;
                let cols = (f32::from(a.size.width) / spacing).ceil() as i32;
                let rows = (f32::from(a.size.height) / spacing).ceil() as i32;
                let dot_color = rgb(hig::LINE).opacity(0.65);
                for r in 0..rows.min(120) {
                    for c in 0..cols.min(160) {
                        let pt = a.origin
                            + point(px(c as f32 * spacing + 8.), px(r as f32 * spacing + 8.));
                        w.paint_quad(gpui::fill(
                            Bounds::new(pt, size(px(1.5), px(1.5))),
                            dot_color,
                        ));
                    }
                }
                for (x, y, u, v, highlight, track) in paths {
                    let mut path = PathBuilder::stroke(px(if highlight { 2.0 } else { 1.6 }));
                    let pt = |x: f32, y: f32| a.origin + point(px(x * scale), px(y * scale));
                    let bend = ((u - x).abs() * 0.45).max(28.);
                    path.move_to(pt(x, y));
                    if let Some(level) = track {
                        for (px_x, px_y) in [
                            (x + 16., y),
                            (x + 16., level),
                            (u - 16., level),
                            (u - 16., v),
                            (u, v),
                        ] {
                            path.line_to(pt(px_x, px_y));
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
                // Paint amber retry return paths beneath the nodes.
                for (gx, gy, tx, ty, bottom) in retry_paths {
                    let mut path = PathBuilder::stroke(px(1.6));
                    let pt = |x: f32, y: f32| a.origin + point(px(x * scale), px(y * scale));
                    path.move_to(pt(gx, gy));
                    path.line_to(pt(gx, bottom));
                    path.line_to(pt(tx, bottom));
                    path.line_to(pt(tx, ty + 2.));
                    path.move_to(pt(tx - 5., ty + 9.));
                    path.line_to(pt(tx, ty + 2.));
                    path.line_to(pt(tx + 5., ty + 9.));
                    if let Ok(p) = path.build() {
                        w.paint_path(p, rgb(GOLD).opacity(0.85));
                    }
                }
            },
        )
        .absolute()
        .size_full();

        let mut diagram = div()
            .relative()
            .w(px(width * scale))
            .h(px(height * scale))
            .min_w_full()
            .min_h_full()
            .flex_shrink_0()
            .child(plot)
            .children(labels);

        for (i, node) in document.nodes.into_iter().enumerate() {
            let (x, y) = points[&node.id];
            let active = node.id == selected;
            let raw_node = array(graph, "nodes")
                .iter()
                .find(|v| v["id"] == node.id)
                .unwrap_or(&Value::Null);
            let (type_accent, type_eyebrow, _) = node_visual(raw_node);
            let state = states.iter().rev().find(|v| v["node_id"] == node.id);
            let accent = match state.map(|v| field(v, "state")) {
                Some("done") => GREEN,
                Some("failed" | "error") => RED,
                Some("waiting") => GOLD,
                Some("running") => BLUE,
                _ => type_accent,
            };
            let id = node.id.clone();
            let eyebrow = state
                .map(|s| string(s, "state").to_uppercase())
                .unwrap_or_else(|| type_eyebrow.to_owned());
            let detail = format!("{} · {}", node.title, node.subtitle);
            let content = stack()
                .absolute()
                .left(px(x * scale))
                .top(px(y * scale))
                .w(px(node_w * scale))
                .h(px(node_h * scale))
                .overflow_hidden()
                .justify_center()
                .pl(px(14. * scale))
                .pr(px(10. * scale))
                .rounded(px(10.))
                .when(active, |d| d.border_2().border_color(rgb(BLUE)))
                .when(!active, |d| d.border_1().border_color(rgb(BORDER)))
                .bg(rgb(if active { hig::SELECTED } else { SURFACE }))
                // Left vertical type accent bar
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .top(px(8. * scale))
                        .bottom(px(8. * scale))
                        .w(px(3.5))
                        .rounded_full()
                        .bg(rgb(accent)),
                )
                .when(scale >= 0.78, |v| {
                    v.child(
                        muted(eyebrow)
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(accent))
                            .truncate(),
                    )
                })
                .child(label(node.title.clone()).text_size(px(14.)).truncate())
                .when(scale >= 0.84, |v| {
                    v.child(muted(node.subtitle).text_size(px(12.)).truncate())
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
                    s.hub.tools.flow.connect_open = false;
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
            diagram = diagram.child(content);
        }

        let frame = div()
            .id("flow-graph")
            .w_full()
            .when(fill_height, |d| d.flex_1().min_h(px(360.)))
            .when(!fill_height, |d| {
                d.h(px((height * scale).clamp(200., 380.))).flex_shrink_0()
            })
            .overflow_scroll()
            .bg(rgb(BG))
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
                        node["x"] = json!((f64::from(p.x) / f64::from(scale) - 24. + minx).max(0.));
                        node["y"] = json!((f64::from(p.y) / f64::from(scale) - 40. + miny).max(0.));
                        s.hub.tools.flow.node = drag.id.clone();
                        if let Err(e) = s.save_graph(&key, &original, g, w, cx) {
                            s.hub.notice = Some(e)
                        }
                    }
                }))
            });

        let bottom_bar = row()
            .flex_wrap()
            .justify_between()
            .gap_2()
            .px_3()
            .py_2()
            .bg(rgb(hig::CHROME))
            .border_t_1()
            .border_color(rgb(BORDER))
            .child(nav_pill)
            .children(add_pill);

        stack()
            .when(fill_height, |s| s.flex_1().min_h_0())
            .when(!fill_height, |s| {
                s.flex_shrink_0()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .overflow_hidden()
            })
            .child(frame)
            .when(has_routes, |s| {
                s.child(
                    div()
                        .px_3()
                        .py_2()
                        .bg(rgb(hig::SUNKEN))
                        .border_t_1()
                        .border_color(rgb(hig::LINE))
                        .child(routes),
                )
            })
            .child(bottom_bar)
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
