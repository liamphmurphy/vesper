//! A camera per projection. Pan in screen pixels, zoom around the gesture,
//! and leave graph layout and hit testing in the same coordinate space.
use super::*;
use crate::shell::viewer::Viewer;
use std::rc::Rc;
use vesper_client_knowledge::panels::canvas_scroll::{
    self, KlCanvasScrollAction, KlCanvasScrollInput,
};

#[derive(Debug)]
pub(super) struct Camera {
    pub zoom: Cell<f32>,
    pub offset: Cell<Point<Pixels>>,
    bounds: Cell<Bounds<Pixels>>,
    world: Cell<Size<Pixels>>,
    framed: Cell<Size<Pixels>>,
    reveal_at: Cell<Option<Point<Pixels>>>,
    drag: Cell<Option<(Point<Pixels>, Point<Pixels>)>>,
    pub moved: Cell<bool>,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            zoom: Cell::new(1.),
            offset: Default::default(),
            bounds: Default::default(),
            world: Default::default(),
            framed: Default::default(),
            reveal_at: Default::default(),
            drag: Default::default(),
            moved: Default::default(),
        }
    }
}

impl Camera {
    fn zoom_at(&self, local: Point<Pixels>, factor: f32) {
        let old = self.zoom.get();
        let next = (old * factor).clamp(0.05, 3.);
        self.offset
            .set(local - (local - self.offset.get()) * (next / old));
        self.zoom.set(next);
    }

    fn adjust(&self, action: &str) -> bool {
        let size = self.bounds.get().size;
        let center = point(size.width / 2., size.height / 2.);
        let pan = match action {
            "+" | "=" => {
                self.zoom_at(center, 1.25);
                return true;
            }
            "-" => {
                self.zoom_at(center, 0.8);
                return true;
            }
            "0" => {
                self.zoom.set(1.);
                self.offset.set(Point::default());
                return true;
            }
            "f" => {
                let world = self.world.get();
                if world.width <= px(0.) || world.height <= px(0.) {
                    return false;
                }
                let ratio = ((size.width - px(20.)) / world.width)
                    .min((size.height - px(20.)) / world.height);
                let zoom = (self.zoom.get() * ratio).clamp(0.05, 2.);
                let scale = zoom / self.zoom.get();
                self.offset
                    .set(center - point(world.width, world.height) * (scale * 0.5));
                self.zoom.set(zoom);
                return true;
            }
            "left" => point(px(48.), px(0.)),
            "right" => point(px(-48.), px(0.)),
            "up" => point(px(0.), px(48.)),
            "down" => point(px(0.), px(-48.)),
            _ => return false,
        };
        self.offset.set(self.offset.get() + pan);
        true
    }

    pub fn reveal(self: &Rc<Self>) -> impl IntoElement {
        let camera = self.clone();
        gpui::canvas(
            move |b, _, _| camera.reveal_at.set(Some(b.center())),
            |_, _, _, _| {},
        )
        .absolute()
        .size_full()
    }

    fn measure(&self, b: Bounds<Pixels>, w: &mut Window) {
        let viewport = self.bounds.get();
        let size = viewport.size;
        self.world.set(b.size);
        if size.width <= px(20.) || size.height <= px(20.) {
            return;
        }
        let reveal = self.reveal_at.take();
        // Frame the entire projection on entry and when the viewport changes.
        // Keep dense maps legible by centering on the requested tile instead.
        if self.framed.replace(size) != size || reveal.is_some() {
            let old = self.zoom.get();
            let ratio = ((size.width - px(20.)) / b.size.width.max(px(1.)))
                .min((size.height - px(20.)) / b.size.height.max(px(1.)));
            let zoom = (old * ratio).clamp(0.35, 1.25);
            let anchor = reveal.unwrap_or(b.center()) - b.origin;
            let center = viewport.center() - viewport.origin;
            let offset = center - anchor * (zoom / old);
            self.offset.set(point(
                if b.size.width * (zoom / old) <= size.width {
                    center.x - b.size.width * (zoom / old) * 0.5
                } else {
                    offset.x
                },
                if b.size.height * (zoom / old) <= size.height {
                    center.y - b.size.height * (zoom / old) * 0.5
                } else {
                    offset.y
                },
            ));
            self.zoom.set(zoom);
            w.on_next_frame(|w, _| w.refresh());
        }
    }
}

fn grid(b: Bounds<Pixels>, offset: Point<Pixels>, zoom: f32, w: &mut Window) {
    let step = (28. * zoom).clamp(18., 48.);
    let mut y = f32::from(offset.y).rem_euclid(step);
    while y < f32::from(b.size.height) {
        let mut x = f32::from(offset.x).rem_euclid(step);
        while x < f32::from(b.size.width) {
            w.paint_quad(gpui::fill(
                Bounds::new(b.origin + point(px(x), px(y)), size(px(1.5), px(1.5))),
                rgb(BORDER),
            ));
            x += step;
        }
        y += step;
    }
}

// Scale rem-based controls and text together during all three GPUI phases.
// Only the map gets this scale. The toolbar keeps the user's text size.
struct Scaled {
    rem: Pixels,
    child: AnyElement,
}
impl Element for Scaled {
    type RequestLayoutState = ();
    type PrepaintState = ();
    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        w: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (
            w.with_rem_size(Some(self.rem), |w| self.child.request_layout(w, cx)),
            (),
        )
    }
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        w: &mut Window,
        cx: &mut App,
    ) {
        w.with_rem_size(Some(self.rem), |w| {
            self.child.prepaint(w, cx);
        });
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        w: &mut Window,
        cx: &mut App,
    ) {
        w.with_rem_size(Some(self.rem), |w| self.child.paint(w, cx));
    }
}

#[derive(IntoElement)]
pub(super) struct Map {
    pub toolbar: Div,
    pub content: Div,
    pub camera: Rc<Camera>,
    pub selection: String,
}

impl RenderOnce for Map {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        let viewer = Viewer::new(w, cx);
        let camera = self.camera;
        let zoom = camera.zoom.get();
        let offset = camera.offset.get();
        let mut controls = row().gap_1().flex_wrap();
        for (key, title, help) in [
            ("-", "−".to_string(), "Zoom out (−)"),
            (
                "0",
                format!("{:.0}%", zoom * 100.),
                "Reset zoom and position (0)",
            ),
            ("+", "+".into(), "Zoom in (+)"),
            ("f", "Fit".into(), "Fit all resources (F)"),
        ] {
            let c = camera.clone();
            controls = controls.child(
                button(key, title)
                    .tooltip(help)
                    .accessibility_label(help)
                    .on_click(move |_, w, _| {
                        c.adjust(key);
                        w.refresh()
                    }),
            );
        }
        let v = viewer.clone();
        controls = controls
            .child(
                button(
                    "expand-map",
                    if viewer.full { "Restore" } else { "Enlarge" },
                )
                .icon(if viewer.full {
                    Glyph::Minimize
                } else {
                    Glyph::Maximize
                })
                .on_click(move |_, w, cx| v.toggle(w, cx)),
            )
            .child(
                meta(if viewer.full {
                    self.selection
                } else {
                    "Drag to pan · Pinch to zoom".into()
                })
                .truncate(),
            );
        let measure = camera.clone();
        let world = camera.clone();
        let down = camera.clone();
        let drag = camera.clone();
        let up = camera.clone();
        let out = camera.clone();
        let pinch = camera.clone();
        let scroll = camera.clone();
        let keyboard = camera.clone();
        let surface = div()
            .id("topology-surface")
            .debug_selector(|| "topology-surface".into())
            .relative()
            .overflow_hidden()
            .w_full()
            .bg(rgb(hig::SUNKEN))
            .rounded(px(10.))
            .border_1()
            .border_color(rgb(BORDER))
            .when(viewer.full, |d| d.flex_1().min_h_0())
            .when(!viewer.full, |d| {
                d.h(rems(24.))
                    .max_h(px(390.))
                    .flex_none()
                    .focusable()
                    .tab_index(0)
                    .focus_visible(|s| s.border_color(rgb(BLUE)))
                    .on_key_down(move |e, w, cx| {
                        if !e.keystroke.modifiers.modified() && keyboard.adjust(&e.keystroke.key) {
                            cx.stop_propagation();
                            w.refresh();
                        }
                    })
            })
            .cursor_grab()
            .when(camera.drag.get().is_some(), |d| d.cursor_grabbing())
            .on_mouse_down(MouseButton::Left, move |e, _, _| {
                down.drag.set(Some((e.position, down.offset.get())));
                down.moved.set(false);
            })
            .on_mouse_move(move |e, w, cx| {
                if let Some((start, origin)) = drag.drag.get()
                    && e.dragging()
                {
                    let delta = e.position - start;
                    if drag.moved.get() || delta.x.abs() + delta.y.abs() > px(4.) {
                        drag.moved.set(true);
                        drag.offset.set(origin + delta);
                        cx.stop_propagation();
                        w.refresh();
                    }
                }
            })
            .on_mouse_up(MouseButton::Left, move |_, w, _| {
                if up.drag.take().is_some() {
                    w.refresh()
                }
            })
            .on_mouse_up_out(MouseButton::Left, move |_, w, _| {
                if out.drag.take().is_some() {
                    w.refresh()
                }
            })
            .on_pinch(move |e, w, cx| {
                pinch.zoom_at(e.position - pinch.bounds.get().origin, 1. + e.delta);
                cx.stop_propagation();
                w.refresh();
            })
            .on_scroll(move |e, w, cx| {
                let delta = e.delta.pixel_delta(px(1.));
                let p = e.position - scroll.bounds.get().origin;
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
                    KlCanvasScrollAction::Zoom { factor, .. } => scroll.zoom_at(p, factor as f32),
                    KlCanvasScrollAction::Pan { dx, dy } => scroll
                        .offset
                        .set(scroll.offset.get() + point(px(dx as f32), px(dy as f32))),
                    KlCanvasScrollAction::Ignore => return,
                }
                cx.stop_propagation();
                w.refresh();
            })
            .child(
                gpui::canvas(
                    move |b, _, _| measure.bounds.set(b),
                    move |b, _, w, _| grid(b, offset, zoom, w),
                )
                .absolute()
                .size_full(),
            )
            .child(Scaled {
                rem: w.rem_size() * zoom,
                child: self
                    .content
                    .absolute()
                    .left(offset.x)
                    .top(offset.y)
                    .child(
                        gpui::canvas(move |b, w, _| world.measure(b, w), |_, _, _, _| {})
                            .absolute()
                            .size_full(),
                    )
                    .into_any_element(),
            });
        let body = stack()
            .gap_2()
            .when(viewer.full, |d| d.h(viewer.size.height).p_3())
            .child(self.toolbar)
            .child(controls)
            .child(surface);
        viewer.wrap_keys(body, cx, move |key, w, cx| {
            if camera.adjust(key) {
                cx.stop_propagation();
                w.refresh()
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn zoom_keeps_pointer_over_the_same_world_position_and_fit_recenters() {
        let camera = Camera::default();
        camera.offset.set(point(px(-50.), px(20.)));
        let cursor = point(px(130.), px(92.));
        let anchor = cursor - camera.offset.get();
        camera.zoom_at(cursor, 1.5);
        assert_eq!(camera.offset.get() + anchor * camera.zoom.get(), cursor);
        camera
            .bounds
            .set(Bounds::new(Point::default(), size(px(420.), px(300.))));
        camera.world.set(size(px(1200.), px(300.)));
        assert!(camera.adjust("f"));
        assert_eq!(camera.zoom.get(), 0.5);
        assert_eq!(camera.offset.get(), point(px(10.), px(100.)));
        assert!(camera.adjust("right"));
        assert_eq!(camera.offset.get().x, px(-38.));
        assert!(camera.adjust("0"));
        assert_eq!(camera.zoom.get(), 1.);
        assert_eq!(camera.offset.get(), Point::default());
    }
}
