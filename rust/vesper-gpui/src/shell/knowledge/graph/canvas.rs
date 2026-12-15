use super::*;
use vesper_client_knowledge::panels::canvas_scroll::{
    self, KlCanvasScrollAction, KlCanvasScrollInput,
};

pub(super) struct Drag {
    start: Point<Pixels>,
    viewport: Viewport,
    node: Option<String>,
    moved: bool,
}

pub(super) fn hit(
    snapshot: &Snapshot,
    viewport: Viewport,
    bounds: Bounds<Pixels>,
    pos: Point<Pixels>,
) -> Option<layout::KlGraphRenderNode> {
    let p = pos - bounds.origin;
    let (width, height) = (bounds.size.width.into(), bounds.size.height.into());
    let world = viewport.screen_to_world(p.x.into(), p.y.into(), snapshot.bounds, width, height);
    let ppu = Viewport::pixels_per_world_unit(snapshot.bounds, width, height, viewport.scale);
    layout::hit_test(world.x, world.y, &snapshot.nodes, 12. / ppu)
}

impl Graph {
    fn hit(&self, pos: Point<Pixels>) -> Option<layout::KlGraphRenderNode> {
        hit(&self.snapshot, self.viewport, self.bounds.get(), pos)
    }

    fn zoom_at(&mut self, pos: Point<Pixels>, factor: f64) {
        let bounds = self.bounds.get();
        let p = pos - bounds.origin;
        self.viewport = self.viewport.zoomed_around(
            factor,
            p.x.into(),
            p.y.into(),
            self.snapshot.bounds,
            bounds.size.width.into(),
            bounds.size.height.into(),
        );
        self.hover = self.hit(pos).map(|n| n.id);
    }

    fn pointer_move(&mut self, event: &MouseMoveEvent, cx: &mut Cx) {
        if !event.dragging() {
            self.drag = None;
        }
        let Some(drag) = &mut self.drag else {
            let node = self.hit(event.position).map(|n| n.id);
            if node != self.hover {
                self.hover = node;
                cx.notify();
            }
            return;
        };
        let delta = event.position - drag.start;
        if !drag.moved && f32::from(delta.x).hypot(delta.y.into()) < 3. {
            return;
        }
        drag.moved = true;
        let bounds = self.bounds.get();
        let (width, height) = (bounds.size.width.into(), bounds.size.height.into());
        if let Some(id) = &drag.node {
            let p = event.position - bounds.origin;
            let s = Rc::make_mut(&mut self.snapshot);
            let world =
                self.viewport
                    .screen_to_world(p.x.into(), p.y.into(), s.bounds, width, height);
            if let Some(node) = s.nodes.iter_mut().find(|n| n.id == *id) {
                node.x = world.x;
                node.y = world.y;
                layout::relax_step(&mut s.nodes, &s.edges, Some(id), 0.45);
            }
        } else {
            self.viewport = drag.viewport.panned(
                delta.x.into(),
                delta.y.into(),
                width,
                height,
                self.snapshot.bounds,
            );
        }
        cx.notify();
    }

    pub(super) fn canvas_view(&self, cx: &mut Cx) -> Div {
        let bounds = self.bounds.clone();
        let snapshot = self.snapshot.clone();
        let viewport = self.viewport;
        let query = self.search.read(cx).value().trim().to_lowercase();
        let focus = self.hover.clone().or_else(|| {
            if self.filter.scope == Scope::Local {
                self.filter.focus_page_id.clone()
            } else {
                None
            }
        });
        let plot = gpui::canvas(
            move |area, _, _| bounds.set(area),
            move |area, _, w, cx| {
                paint::draw(&snapshot, viewport, area, focus.as_deref(), &query, w, cx);
            },
        )
        .size_full();
        let surface = div()
            .id("knowledge-graph-plot")
            .size_full()
            .overflow_hidden()
            .when(self.hover.is_some(), |d| d.cursor_pointer())
            .on_hover(cx.listener(|ws, inside: &bool, _, cx| {
                let g = &mut ws.knowledge.graph;
                if !inside && g.hover.take().is_some() {
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|ws, e: &MouseDownEvent, w, cx| {
                    let g = &mut ws.knowledge.graph;
                    if let Some(node) = g.hit(e.position) {
                        if node.is_unresolved {
                            ws.show_connections(Some(node.title), w, cx);
                        } else {
                            g.focus(node.id, cx);
                        }
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|ws, e: &MouseDownEvent, _, cx| {
                    let g = &mut ws.knowledge.graph;
                    g.animation += 1;
                    g.hover = g.hit(e.position).map(|n| n.id);
                    g.drag = Some(Drag {
                        start: e.position,
                        viewport: g.viewport,
                        node: g.hover.clone(),
                        moved: false,
                    });
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|ws, e, _, cx| ws.knowledge.graph.pointer_move(e, cx)))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|ws, e: &MouseUpEvent, w, cx| ws.release_graph(e.position, w, cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|ws, _, _, cx| {
                    if ws.knowledge.graph.drag.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .on_pinch(cx.listener(|ws, e: &PinchEvent, _, cx| {
                ws.knowledge
                    .graph
                    .zoom_at(e.position, 1. + f64::from(e.delta));
                cx.stop_propagation();
                cx.notify();
            }))
            .on_scroll(cx.listener(|ws, e: &ScrollEvent, _, cx| {
                let g = &mut ws.knowledge.graph;
                let delta = e.delta.pixel_delta(px(1.));
                let b = g.bounds.get();
                let p = e.position - b.origin;
                let input = KlCanvasScrollInput {
                    delta_x: delta.x.into(),
                    delta_y: delta.y.into(),
                    has_precise_deltas: e.delta.precise(),
                    is_momentum: false,
                    command: e.modifiers.platform,
                    control: e.modifiers.control,
                    shift: e.modifiers.shift,
                    location_x: p.x.into(),
                    location_y: p.y.into(),
                };
                match canvas_scroll::interpret_scroll(
                    &input,
                    canvas_scroll::DEFAULT_ZOOM_SENSITIVITY,
                ) {
                    KlCanvasScrollAction::Zoom { factor, .. } => g.zoom_at(e.position, factor),
                    KlCanvasScrollAction::Pan { dx, dy } => {
                        g.viewport = g.viewport.panned(
                            dx,
                            dy,
                            b.size.width.into(),
                            b.size.height.into(),
                            g.snapshot.bounds,
                        );
                        g.hover = g.hit(e.position).map(|n| n.id);
                    }
                    KlCanvasScrollAction::Ignore => return,
                }
                cx.stop_propagation();
                cx.notify();
            }))
            .child(plot);
        div().min_w_0().min_h_0().flex_1().child(surface)
    }
}

impl Workspace {
    fn release_graph(&mut self, pos: Point<Pixels>, w: &mut Window, cx: &mut Cx) {
        let g = &mut self.knowledge.graph;
        let Some(drag) = g.drag.take() else { return };
        if drag.moved {
            if drag.node.is_some() && !cx.reduce_motion() {
                Self::settle_graph(g.animation, 0, w, cx);
            }
            return;
        }
        let Some(node) = g.hit(pos).filter(|n| Some(&n.id) == drag.node.as_ref()) else {
            return;
        };
        if node.is_unresolved {
            self.show_connections(Some(node.title), w, cx);
        } else if g.filter.scope == Scope::Local
            && !g
                .snapshot
                .nodes
                .iter()
                .any(|n| Some(&n.id) == g.filter.focus_page_id.as_ref())
        {
            g.focus(node.id, cx);
        } else {
            self.open_note(node.id, w, cx);
        }
    }

    fn settle_graph(animation: u64, frame: u32, w: &mut Window, cx: &mut Cx) {
        cx.on_next_frame(w, move |ws, w, cx| {
            let g = &mut ws.knowledge.graph;
            if !ws.knowledge.graph_open || animation != g.animation {
                return;
            }
            let s = Rc::make_mut(&mut g.snapshot);
            let alpha = 0.35 * (1. - f64::from(frame) / 36.);
            let displacement = layout::relax_step(&mut s.nodes, &s.edges, None, alpha);
            cx.notify();
            if frame < 35 && displacement >= 0.05 {
                Self::settle_graph(animation, frame + 1, w, cx);
            }
        });
    }
}
