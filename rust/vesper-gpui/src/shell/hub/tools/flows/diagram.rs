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
        let mut paths = vec![];
        let mut labels = vec![];
        for edge in document.edges {
            if let (Some(&(x, y)), Some(&(u, v))) = (points.get(&edge.from), points.get(&edge.to)) {
                paths.push((
                    x + 176.,
                    y + 36.,
                    u,
                    v + 36.,
                    selected == edge.from || selected == edge.to,
                ));
                if let Some(name) = edge.label {
                    labels.push(
                        muted(name)
                            .absolute()
                            .left(px((x + u + 176.) * 0.5 - 12.))
                            .top(px((y + v) * 0.5 + 13.))
                            .bg(rgb(hig::SUNKEN)),
                    )
                }
            }
        }
        let origin = Rc::new(Cell::new(Point::default()));
        let bounds = origin.clone();
        let plot = canvas(
            move |a, _, _| bounds.set(a.origin),
            move |a, _, w, _| {
                for (x, y, u, v, highlight) in paths {
                    let mut path = PathBuilder::stroke(px(1.6));
                    let pt = |x: f32, y: f32| a.origin + point(px(x), px(y));
                    let bend = ((u - x).abs() * 0.45).max(25.);
                    path.move_to(pt(x, y));
                    path.cubic_bezier_to(pt(u, v), pt(x + bend, y), pt(u - bend, v));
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
            .w(px(width))
            .h(px(height))
            .flex_shrink_0()
            .child(plot)
            .children(labels);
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
            let content = stack()
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(176.))
                .h(px(72.))
                .justify_center()
                .px_3()
                .rounded_lg()
                .border_1()
                .border_color(rgb(if active { BLUE } else { BORDER }))
                .bg(rgb(if active { hig::SELECTED } else { SURFACE }))
                .child(muted(eyebrow).text_color(rgb(tint)).truncate())
                .child(label(node.title.clone()).truncate())
                .child(muted(node.subtitle).truncate())
                .id(("node", i))
                .cursor_pointer()
                .on_click(cx.listener(move |s, _, _, cx| {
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
            .h(px(height.min(350.)))
            .w_full()
            .flex_shrink_0()
            .overflow_scroll()
            .rounded_lg()
            .bg(rgb(hig::SUNKEN))
            .child(diagram)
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
                        node["x"] = json!((f64::from(p.x) - 16. + minx).max(0.));
                        node["y"] = json!((f64::from(p.y) - 32. + miny).max(0.));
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
            .child(frame)
            .when(editable, |d| {
                d.child(muted(
                    "Select a step to edit connections. Drag a step to save its position.",
                ))
            })
    }
}
