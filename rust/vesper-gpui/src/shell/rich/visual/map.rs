use super::*;
use charts::{RbMapCoord, RbMapPin, RbMapRoute, RbMapSpec};
use controls::{State, chip};
use gpui_kit_assets::IconName as Glyph;
use interactive::itinerary::{RbItinerary, RbItineraryDay, RbItineraryKind};

const MAP_BLUE: u32 = 0x83c5ff;

struct Snapshot {
    image: Arc<RenderImage>,
    points: Arc<Vec<(f32, f32)>>,
}

#[cfg(any(target_os = "macos", test))]
const MAX_SNAPSHOT_POINTS: usize = 6_100;

#[cfg(any(target_os = "macos", test))]
fn snapshot_request(points: &[&RbMapCoord], seam: f64) -> Option<Arc<Vec<u8>>> {
    if points.is_empty() || points.len() > MAX_SNAPSHOT_POINTS {
        return None;
    }
    // This payload has no title, labels, search queries or notes.
    let points: Vec<_> = points.iter().map(|p| [p.lat, p.lon]).collect();
    serde_json::to_vec(&serde_json::json!({ "seam": seam, "points": points }))
        .ok()
        .map(Arc::new)
}

fn inline_map(
    map: Option<&Map>,
    day: Option<usize>,
    window: &mut Window,
    cx: &mut App,
) -> (Option<Arc<Snapshot>>, Div) {
    let controls = row();
    #[cfg(target_os = "macos")]
    {
        online::inline_map(map, day, window, cx, controls)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (map, day, window, cx);
        (None, controls.child(muted("Offline map · north up".into())))
    }
}

struct Pin {
    index: usize,
    label: String,
    caption: String,
    coord: RbMapCoord,
    detail: Option<String>,
    color: Option<u32>,
}

struct Route {
    label: String,
    vertices: std::ops::Range<usize>,
    color: u32,
    km: f64,
}

pub(super) struct Map {
    pins: Vec<Pin>,
    points: Arc<Vec<(f32, f32)>>,
    #[cfg(target_os = "macos")]
    snapshot_request: Option<Arc<Vec<u8>>>,
    routes: Arc<Vec<Route>>,
    #[cfg(target_os = "macos")]
    geography: Arc<Vec<u8>>,
}

#[derive(Clone, Copy)]
struct Projection {
    seam: f64,
    mid_x: f64,
    mid_y: f64,
    x_scale: f64,
    y_scale: f64,
}
impl Projection {
    fn new(points: &[&RbMapCoord]) -> Self {
        // Cut the globe in the largest gap. Nearby points across 180° stay nearby.
        let mut longitudes: Vec<_> = points.iter().map(|p| p.lon).collect();
        longitudes.sort_by(f64::total_cmp);
        let first = longitudes.first().copied().unwrap_or(0.);
        let last = longitudes.last().copied().unwrap_or(0.);
        let (_, seam) = longitudes
            .windows(2)
            .fold((first + 360. - last, first), |best, pair| {
                let gap = pair[1] - pair[0];
                if gap > best.0 { (gap, pair[1]) } else { best }
            });
        let (west, east) = bounds(points.iter().map(|p| (p.lon - seam).rem_euclid(360.)));
        let (south, north) = bounds(points.iter().map(|p| p.lat));
        let mid_y = (south + north) / 2.;
        let aspect = mid_y.to_radians().cos().max(0.001);
        let scale = (460. / ((east - west) * aspect)).min(176. / (north - south));
        Self {
            seam,
            mid_x: (west + east) / 2.,
            mid_y,
            x_scale: scale * aspect / 640.,
            y_scale: scale / 300.,
        }
    }

    fn point(self, point: &RbMapCoord) -> (f32, f32) {
        let x = (point.lon - self.seam).rem_euclid(360.) - self.mid_x;
        (
            (0.5 + x * self.x_scale) as f32,
            (0.5 - (point.lat - self.mid_y) * self.y_scale) as f32,
        )
    }
}

fn kilometres(a: &RbMapCoord, b: &RbMapCoord) -> f64 {
    let lat = ((b.lat - a.lat).to_radians() / 2.).sin().powi(2);
    let lon = ((b.lon - a.lon).to_radians() / 2.).sin().powi(2);
    let hav = lat + lon * a.lat.to_radians().cos() * b.lat.to_radians().cos();
    2. * 6371.0088 * hav.clamp(0., 1.).sqrt().asin()
}

fn wire_color(color: Option<&str>) -> Option<u32> {
    let hex = color?.strip_prefix('#')?;
    (hex.len() == 6)
        .then(|| u32::from_str_radix(hex, 16).ok())
        .flatten()
}

pub(in crate::shell::rich) fn map(spec: RbMapSpec) -> Diagram {
    let pins = spec
        .pins
        .into_iter()
        .enumerate()
        .map(|(index, pin)| map_pin(index, pin))
        .collect();
    Diagram {
        map: Some(Arc::new(Map::new(pins, &spec.routes))),
        ..Diagram::new(spec.title, spec.subtitle, String::new())
    }
}

fn map_pin(index: usize, pin: RbMapPin) -> Pin {
    Pin {
        index,
        caption: pin.label.clone(),
        label: pin.label,
        detail: pin.detail,
        coord: RbMapCoord {
            lat: pin.lat,
            lon: pin.lon,
        },
        color: wire_color(pin.color.as_deref()),
    }
}

impl Map {
    fn new(pins: Vec<Pin>, routes: &[RbMapRoute]) -> Self {
        let points: Vec<_> = pins
            .iter()
            .map(|p| &p.coord)
            .chain(routes.iter().flat_map(|r| &r.points))
            .collect();
        let projection = Projection::new(&points);
        #[cfg(target_os = "macos")]
        let snapshot_request = snapshot_request(&points, projection.seam);
        let points = Arc::new(points.iter().map(|p| projection.point(p)).collect());
        let route_colors = routes
            .iter()
            .enumerate()
            .map(|(i, route)| {
                wire_color(route.color.as_deref())
                    .unwrap_or_else(|| if i == 0 { MAP_BLUE } else { color(i) })
            })
            .collect::<Vec<_>>();
        #[cfg(target_os = "macos")]
        let geography = Arc::new(
            serde_json::json!({
                "start": projection.seam,
                "pins": pins.iter().map(|p|serde_json::json!({
                    "lat": p.coord.lat, "lon": p.coord.lon, "label": p.label, "detail": p.detail
                })).collect::<Vec<_>>(),
                "routes": routes.iter().zip(&route_colors).map(|(route, color)|serde_json::json!({
                    "color": palette::raw(*color),
                    "points": route.points.iter().map(|p| [p.lat,p.lon]).collect::<Vec<_>>()
                })).collect::<Vec<_>>()
            })
            .to_string()
            .into_bytes(),
        );
        let mut offset = pins.len();
        let routes = routes
            .iter()
            .zip(route_colors)
            .map(|(route, color)| Route {
                label: route.label.clone(),
                color,
                vertices: {
                    let start = offset;
                    offset += route.points.len();
                    start..offset
                },
                km: route
                    .points
                    .windows(2)
                    .map(|p| kilometres(&p[0], &p[1]))
                    .sum(),
            })
            .collect();
        Self {
            pins,
            points,
            #[cfg(target_os = "macos")]
            snapshot_request,
            routes: Arc::new(routes),
            #[cfg(target_os = "macos")]
            geography,
        }
    }

    fn plot(
        &self,
        state: &Entity<State>,
        selected_pin: Option<usize>,
        selected_route: Option<usize>,
        snapshot: Option<Arc<Snapshot>>,
    ) -> Div {
        let background = if palette::dark() { 0x203c4d } else { 0xd6e8f0 };
        let routes = self.routes.clone();
        let points = snapshot
            .as_ref()
            .map_or_else(|| self.points.clone(), |map| map.points.clone());
        let vertices = points.clone();
        let is_online = snapshot.is_some();
        let mut plot = div()
            .w_full()
            .relative()
            .when(is_online, |d| d.aspect_ratio(2.4))
            .when(!is_online, |d| {
                d.aspect_ratio(1. / 0.36).min_h(px(205.)).max_h(px(290.))
            })
            .rounded(px(12.))
            .overflow_hidden()
            .bg(gpui::rgb(background))
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        let at = |x, y| {
                            bounds.origin + point(bounds.size.width * x, bounds.size.height * y)
                        };
                        if let Some(snapshot) = &snapshot {
                            let _ = window.paint_image(
                                bounds,
                                bounds,
                                Default::default(),
                                snapshot.image.clone(),
                                0,
                                false,
                            );
                        } else {
                            let mut grid = PathBuilder::stroke(px(1.));
                            for i in 1..10 {
                                let f = i as f32 / 10.;
                                grid.move_to(at(f, 0.));
                                grid.line_to(at(f, 1.));
                            }
                            for i in 1..6 {
                                let f = i as f32 / 6.;
                                grid.move_to(at(0., f));
                                grid.line_to(at(1., f));
                            }
                            if let Ok(path) = grid.build() {
                                window.paint_path(path, gpui::rgb(0x6da2b9).opacity(0.22));
                            }
                        }
                        for (i, route) in routes.iter().enumerate() {
                            let alpha = if selected_route.is_none_or(|r| i == r) {
                                1.
                            } else {
                                0.24
                            };
                            for (width, shade) in
                                [(8., gpui::rgb(0x214f97)), (4., rgb(route.color))]
                            {
                                let mut line = PathBuilder::stroke(px(width)).with_style(
                                    PathStyle::Stroke(StrokeOptions {
                                        line_width: width,
                                        line_cap: LineCap::Round,
                                        line_join: LineJoin::Round,
                                        ..Default::default()
                                    }),
                                );
                                if let Some((&(x, y), points)) =
                                    vertices[route.vertices.clone()].split_first()
                                {
                                    line.move_to(at(x, y));
                                    for &(x, y) in points {
                                        line.line_to(at(x, y));
                                    }
                                }
                                if let Ok(path) = line.build() {
                                    window.paint_path(path, shade.opacity(alpha));
                                }
                            }
                        }
                    },
                )
                .absolute()
                .size_full(),
            );
        let captions = self.pins.len() <= 12;
        // The selected marker remains above nearby markers and their labels.
        for active in [false, true] {
            for (pin, &(x, y)) in self.pins.iter().zip(points.iter()) {
                let index = pin.index;
                if (selected_pin == Some(index)) != active {
                    continue;
                }
                let background = if active {
                    0xf98156
                } else {
                    pin.color.unwrap_or(0x1568c2)
                };
                let name = if pin.caption == pin.label {
                    pin.label.clone()
                } else {
                    format!("{} · {}", pin.label, pin.caption)
                };
                plot = plot.child(
                    div()
                        .absolute()
                        .left(relative(x))
                        .top(relative(y))
                        .ml(px(-14.5))
                        .mt(px(-14.5))
                        .size(px(29.))
                        .when(active, |d| {
                            d.child(
                                div()
                                    .absolute()
                                    .inset(px(-7.))
                                    .rounded_full()
                                    .bg(gpui::rgb(0xfc9452).opacity(0.25)),
                            )
                        })
                        .child(
                            chip(
                                ("map-pin", index),
                                (index + 1).to_string(),
                                active,
                                state,
                                move |s| {
                                    s.isolate = Some(index);
                                },
                            )
                            .toggled(active)
                            .accessibility_label(format!("Stop {} · {name}", index + 1))
                            .tooltip(name)
                            .size(px(29.))
                            .px_0()
                            .rounded(px(15.))
                            .border_2()
                            .border_color(gpui::rgb(0xffffff))
                            .bg(gpui::rgb(background))
                            .text_color(gpui::rgb(palette::foreground(background)))
                            .font_weight(FontWeight::BOLD),
                        )
                        .when(active || captions, |d| {
                            d.child(
                                div()
                                    .absolute()
                                    .top(px(31.))
                                    .left(px(-35.5))
                                    .w(px(100.))
                                    .flex()
                                    .justify_center()
                                    // Decorative duplicate of the button's accessible name.
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .truncate()
                                            .px(px(5.))
                                            .py(px(3.))
                                            .rounded(px(5.))
                                            .bg(gpui::rgb(0x171c24).opacity(0.9))
                                            .text_color(gpui::rgb(0xffffff))
                                            .child(pin.caption.clone()),
                                    ),
                            )
                        }),
                );
            }
        }
        plot
    }

    fn with_online_map(&self, bar: Div, title: Option<&str>, state: &Entity<State>) -> Div {
        #[cfg(target_os = "macos")]
        {
            let data = self.geography.clone();
            let title = title.unwrap_or("Vesper map").to_owned();
            bar.child(chip(
                "geography",
                "Open online map",
                false,
                state,
                move |_| {
                    let (data, title) = (data.clone(), title.clone());
                    std::thread::spawn(move || {
                        let _ = crate::shell::hub::reader_mode(
                            (*data).clone(),
                            title,
                            Some("--map"),
                            0,
                        );
                    });
                },
            ))
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (title, state);
            bar
        }
    }

    pub(super) fn render(
        &self,
        base: Div,
        (title, subtitle, reply): (Option<&str>, Option<&str>, Option<&Reply>),
        state: &Entity<State>,
        s: &State,
        window: &mut Window,
        cx: &mut App,
    ) -> Div {
        let count = self.pins.len();
        let focus = s.isolate.unwrap_or(0);
        let pin = (s.isolate.is_some() || s.expanded != Some(false))
            .then(|| self.pins.get(focus))
            .flatten();
        let route = s
            .isolate
            .and_then(|i| i.checked_sub(count))
            .filter(|&i| i < self.routes.len());
        let subtitle =
            subtitle
                .map(str::to_owned)
                .unwrap_or_else(|| match (count, self.routes.len()) {
                    (1, 0) => "1 stop".into(),
                    (n, 0) => format!("{n} stops"),
                    (0, 1) => "1 route".into(),
                    (0, r) => format!("{r} routes"),
                    (n, r) => format!(
                        "{n} stops · {r} {}",
                        if r == 1 { "route" } else { "routes" }
                    ),
                });
        let mut details = footer();
        if let Some(pin) = pin {
            details = details
                .child(hig::icon(Glyph::MapPin, BLUE, 16.))
                .child(
                    stack()
                        .gap(px(4.))
                        .flex_1()
                        .min_w(px(130.))
                        .debug_selector(move || format!("map-selection-{focus}"))
                        .child(strong(pin.label.clone()))
                        .children(pin.detail.clone().map(muted))
                        .child(
                            mono(format!("{:.4}, {:.4}", pin.coord.lat, pin.coord.lon))
                                .text_color(rgb(MUTED)),
                        ),
                )
                .when(count > 1, |d| {
                    d.child(
                        chip("map-previous", "", false, state, move |s| {
                            s.isolate = Some((focus + count - 1) % count);
                        })
                        .icon(IconName::ChevronLeft)
                        .tooltip("Previous stop")
                        .accessibility_label("Previous stop"),
                    )
                    .child(
                        chip("map-next", "", false, state, move |s| {
                            s.isolate = Some((focus + 1) % count);
                        })
                        .icon(IconName::ChevronRight)
                        .debug_selector(|| "map-next".into())
                        .tooltip("Next stop")
                        .accessibility_label("Next stop"),
                    )
                });
        }
        if let (Some(pin), Some(reply)) = (pin, reply) {
            let coordinates = format!("{:.6}, {:.6}", pin.coord.lat, pin.coord.lon);
            let place = pin.label.clone();
            details = details.child(
                Button::new("save-place")
                    .small()
                    .ghost()
                    .label("Draft save to Places")
                    .tooltip("Review a request to save this location before sending")
                    .on_click({
                        let reply = reply.clone();
                        move |_, w, cx| {
                            cx.stop_propagation();
                            reply.update_draft(w, cx, |d, _, w, cx| {
                                if d.add_excerpt(&place, &format!("{place} · {coordinates}")) {
                                    d.editor.update(cx, |e, cx| {
                                        let mut text = e.value().to_string();
                                        if !text.is_empty() {
                                            text.push_str("\n\n")
                                        }
                                        text.push_str("Save this location to my Places.");
                                        e.set_value(text, w, cx)
                                    })
                                }
                            });
                        }
                    }),
            );
        }
        let (snapshot, map_controls) = inline_map(Some(self), None, window, cx);
        let plot = viewport(
            self.plot(state, pin.map(|p| p.index), route, snapshot),
            if s.large { 1040. } else { 0. },
        );
        let mut actions = map_controls.when(pin.is_some() || route.is_some(), |d| {
            d.child(chip("map-reset", "Show all", false, state, |s| {
                s.isolate = None;
                s.expanded = Some(false);
            }))
        });
        actions = self.with_online_map(actions, title, state);
        let routes = row().children(self.routes.iter().enumerate().map(|(i, r)| {
            let active = route == Some(i);
            chip(
                ("map-route", i),
                format!("{} · ≈{:.2} km", r.label, r.km),
                active,
                state,
                move |s| {
                    s.isolate = (!active).then_some(count + i);
                },
            )
            .toggled(active)
        }));
        header(base, Some(title.unwrap_or("Map")), Some(&subtitle), None)
            .child(plot)
            .when(pin.is_some(), |d| d.child(details))
            .when(!self.routes.is_empty(), |d| d.child(routes))
            .child(actions)
    }
}

fn day_pins(day: &RbItineraryDay) -> Vec<Pin> {
    day.items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| {
            let (lat, lon) = (item.lat?, item.lon?);
            if !(-90. ..=90.).contains(&lat) || !(-180. ..=180.).contains(&lon) {
                return None;
            }
            Some(Pin {
                index,
                label: item.title.clone(),
                caption: item.place.clone().unwrap_or_else(|| item.title.clone()),
                coord: RbMapCoord { lat, lon },
                detail: item.note.clone(),
                color: None,
            })
        })
        .collect()
}

fn itinerary_route(pins: &[Pin]) -> Option<RbMapRoute> {
    (pins.len() > 1).then(|| RbMapRoute {
        id: "stop-order".into(),
        label: "Stop order".into(),
        color: None,
        points: pins.iter().map(|pin| pin.coord.clone()).collect(),
    })
}

pub(in crate::shell::rich) fn itinerary(
    base: Div,
    v: &RbItinerary,
    state: &Entity<State>,
    s: &State,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let day_index = if s.index < v.days.len() { s.index } else { 0 };
    let Some(day) = v.days.get(day_index) else {
        return base;
    };
    let tabs = row()
        .gap(px(2.))
        .p(px(3.))
        .rounded(px(10.))
        .border_1()
        .border_color(rgb(BORDER))
        .bg(rgb(hig::SUNKEN))
        .children(v.days.iter().enumerate().map(|(i, _)| {
            let active = i == day_index;
            chip(
                ("itinerary-day", i),
                v.heading(i as i64),
                active,
                state,
                move |s| {
                    if s.index != i {
                        s.index = i;
                        s.isolate = None;
                    }
                },
            )
            .toggled(active)
            .rounded(px(6.))
            .border_0()
            .text_size(px(12.))
            .bg(rgb(if active { hig::HOVER } else { hig::SUNKEN }))
            .text_color(rgb(if active { TEXT } else { MUTED }))
        }));
    let subtitle = format!(
        "{} {}",
        v.days.len(),
        if v.days.len() == 1 { "day" } else { "days" }
    );
    let mut base = header(
        base,
        Some(v.title.as_deref().unwrap_or("Itinerary")),
        Some(&subtitle),
        Some(tabs),
    );
    let pins = day_pins(day);
    let selected = s.isolate.filter(|&i| i < day.items.len()).unwrap_or(0);
    let mapped: Vec<_> = pins.iter().map(|p| p.index).collect();
    let map = (!pins.is_empty()).then(|| {
        let routes = itinerary_route(&pins);
        Map::new(pins, routes.as_slice())
    });
    let (snapshot, controls) = inline_map(map.as_ref(), Some(day_index), window, cx);
    if let Some(map) = &map {
        base = base
            .child(map.plot(state, Some(selected), None, snapshot))
            .child(map.with_online_map(controls, v.title.as_deref(), state));
    }
    let rows = stack()
        .gap_0()
        .children(day.items.iter().enumerate().map(|(i, item)| {
            let active = i == selected;
            let has_pin = mapped.contains(&i);
            let kind =
                (item.kind != RbItineraryKind::Other).then(|| pill(item.kind.wire_name(), BLUE));
            let detail = if active {
                item.note.as_ref().or(item.place.as_ref())
            } else {
                item.place.as_ref()
            };
            let label = [
                item.time.as_deref(),
                Some(item.title.as_str()),
                item.place.as_deref(),
                item.note.as_deref(),
                item.confirmation.as_deref(),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
            chip(("itinerary-stop", i), "", active, state, move |s| {
                s.isolate = Some(i)
            })
            .toggled(active)
            .accessibility_label(label)
            .w_full()
            .h_auto()
            .min_h(px(44.))
            .rounded(px(8.))
            .p(px(9.))
            .border_1()
            .justify_start()
            .bg(rgb(if active { hig::SELECTED } else { SURFACE }))
            .border_color(if active {
                rgb(BLUE).opacity(0.45)
            } else {
                gpui::rgb(0).opacity(0.)
            })
            .text_color(rgb(TEXT))
            .child(
                mono(item.time.clone().unwrap_or_default())
                    .w(px(48.))
                    .flex_none(),
            )
            .child(
                div()
                    .size(px(23.))
                    .rounded_full()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(12.))
                    .text_color(rgb(BLUE))
                    .bg(rgb(BLUE).opacity(0.16))
                    .child((i + 1).to_string()),
            )
            .child(
                stack()
                    .flex_1()
                    .items_start()
                    .gap(px(3.))
                    .child(row().child(strong(item.title.clone())).children(kind))
                    .children(detail.cloned().map(muted))
                    .when(active, |d| {
                        d.children(
                            item.place
                                .as_ref()
                                .filter(|p| Some(*p) != detail)
                                .cloned()
                                .map(muted),
                        )
                        .children(item.confirmation.clone().map(mono))
                    }),
            )
            .when(has_pin, |b| b.child(hig::icon(Glyph::MapPin, BLUE, 15.)))
        }));
    base.child(rows)
}

#[cfg(target_os = "macos")]
mod online {
    use super::*;
    use std::{
        collections::VecDeque,
        io::{Cursor, ErrorKind, Read, Write},
        net::Shutdown,
        os::{fd::OwnedFd, unix::net::UnixStream},
        process::{Child, Command, Stdio},
        time::{Duration, Instant},
    };

    const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
    const CACHE_SIZE: usize = 6;

    #[derive(Clone, PartialEq)]
    struct Key {
        day: Option<usize>,
        dark: bool,
        request: Arc<Vec<u8>>,
    }

    #[derive(Default)]
    struct Cache {
        active: Option<Key>,
        pending: Option<Task<()>>,
        failed: bool,
        images: VecDeque<(Key, Arc<Snapshot>)>,
    }

    impl Cache {
        fn select(&mut self, key: Option<Key>) {
            if self.active != key {
                self.pending = None;
                self.failed = false;
                self.active = key;
            }
        }

        fn store(&mut self, key: Key, image: Arc<Snapshot>) {
            if self.images.len() == CACHE_SIZE {
                self.images.pop_front();
            }
            self.images.push_back((key, image));
        }
    }

    pub(super) fn inline_map(
        map: Option<&Map>,
        day: Option<usize>,
        window: &mut Window,
        cx: &mut App,
        controls: Div,
    ) -> (Option<Arc<Snapshot>>, Div) {
        let request = map.and_then(|map| {
            let key = Key {
                day,
                dark: palette::dark(),
                request: map.snapshot_request.clone()?,
            };
            Some((key, map.points.len()))
        });
        let key = request.as_ref().map(|(key, _)| key);
        let cache = window.use_keyed_state("inline-map", cx, |_, _| Cache::default());
        if cache.read(cx).active.as_ref() != key {
            cache.update(cx, |cache, _| cache.select(key.cloned()));
        }
        let offline = "Offline map · north up";
        let Some((key, expected_points)) = request else {
            return (None, controls.child(muted(offline.into())));
        };
        let model = cache.read(cx);
        if let Some((_, image)) = model.images.iter().find(|(entry, _)| *entry == key) {
            return (
                Some(image.clone()),
                controls.child(muted("Apple Maps".into())),
            );
        }
        if model.pending.is_some() {
            return (
                None,
                controls.child(muted("Loading Apple Maps…".into())).child(
                    Button::new("cancel-inline-map")
                        .small()
                        .label("Cancel")
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            cache.update(cx, |cache, _| cache.pending = None);
                            window.refresh();
                        }),
                ),
            );
        }
        let status = if model.failed {
            "Apple Maps unavailable · offline map"
        } else {
            offline
        };
        (
            None,
            controls.child(muted(status.into())).child(
                Button::new("load-inline-map")
                    .small()
                    .label(if model.failed {
                        "Retry Apple Maps"
                    } else {
                        "Load Apple Maps"
                    })
                    .tooltip("Use Apple Maps to load this area using its geographic coordinates")
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        let key = key.clone();
                        cache.update(cx, |cache, cx| {
                            if cache.active.as_ref() != Some(&key)
                                || cache.pending.is_some()
                                || cache.images.iter().any(|(entry, _)| *entry == key)
                            {
                                return;
                            }
                            cache.failed = false;
                            let executor = cx.background_executor().clone();
                            let load = executor.spawn(load_snapshot(
                                key.clone(),
                                expected_points,
                                executor.clone(),
                            ));
                            cache.pending = Some(cx.spawn_in(window, async move |this, cx| {
                                let image = load.await;
                                let _ = this.update_in(cx, |cache, window, _| {
                                    cache.pending = None;
                                    if let Some(image) = image {
                                        cache.store(key, Arc::new(image));
                                    } else {
                                        cache.failed = true;
                                    }
                                    window.refresh();
                                });
                            }));
                        });
                        window.refresh();
                    }),
            ),
        )
    }

    // A dropped task (Cancel, day change or card disposal) also reaps the helper.
    struct SnapshotChild(Child);

    impl Drop for SnapshotChild {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    async fn load_snapshot(
        key: Key,
        expected_points: usize,
        executor: gpui::BackgroundExecutor,
    ) -> Option<Snapshot> {
        // A duplex socket gives both streams bounded, nonblocking I/O on the
        // parent side without leaving a reader thread behind on cancellation.
        let (mut stream, helper) = UnixStream::pair().ok()?;
        stream.set_nonblocking(true).ok()?;
        let input: OwnedFd = helper.try_clone().ok()?.into();
        let output: OwnedFd = helper.into();
        let executable = std::env::current_exe().ok()?.with_file_name("VesperReader");
        let mut child = SnapshotChild(
            Command::new(executable)
                .arg("--map-snapshot")
                .arg(if key.dark { "dark" } else { "light" })
                .stdin(input)
                .stdout(output)
                .stderr(Stdio::null())
                .spawn()
                .ok()?,
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut remaining = key.request.as_slice();
        let mut response = Vec::new();
        let mut buffer = [0_u8; 16 * 1024];
        let mut eof = false;
        while Instant::now() < deadline {
            if !remaining.is_empty() {
                match stream.write(remaining) {
                    Ok(0) => return None,
                    Ok(n) => {
                        remaining = &remaining[n..];
                        if remaining.is_empty() {
                            stream.shutdown(Shutdown::Write).ok()?;
                        }
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                    Err(_) => return None,
                }
            }
            if !eof {
                match stream.read(&mut buffer) {
                    Ok(0) => eof = true,
                    Ok(n) => {
                        if response.len() + n > MAX_RESPONSE_BYTES {
                            return None;
                        }
                        response.extend_from_slice(&buffer[..n]);
                        continue;
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                    Err(_) => return None,
                }
            }
            if let Some(status) = child.0.try_wait().ok()? {
                if !status.success() {
                    return None;
                }
                if eof {
                    return decode_snapshot(&response, expected_points);
                }
            }
            executor.timer(Duration::from_millis(20)).await;
        }
        None
    }

    fn decode_snapshot(response: &[u8], expected_points: usize) -> Option<Snapshot> {
        let split = response.iter().position(|&b| b == b'\n')?;
        let points: Vec<(f32, f32)> = serde_json::from_slice(&response[..split]).ok()?;
        if points.len() != expected_points
            || points
                .iter()
                .any(|(x, y)| !(0. ..=1.).contains(x) || !(0. ..=1.).contains(y))
        {
            return None;
        }
        let mut reader = image::ImageReader::with_format(
            Cursor::new(&response[split + 1..]),
            image::ImageFormat::Png,
        );
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(2400);
        limits.max_image_height = Some(1000);
        reader.limits(limits);
        let mut pixels = reader.decode().ok()?.into_rgba8();
        for pixel in pixels.pixels_mut() {
            pixel.0.swap(0, 2);
        }
        Some(Snapshot {
            image: Arc::new(RenderImage::new(vec![image::Frame::new(pixels)])),
            points: Arc::new(points),
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn validates_projection_before_using_the_basemap() {
            let png = resvg::tiny_skia::Pixmap::new(12, 5)
                .unwrap()
                .encode_png()
                .unwrap();
            let wire = |points: &[u8]| [points, b"\n", png.as_slice()].concat();
            let tile = decode_snapshot(&wire(b"[[0.25,0.75],[0.5,0.5]]"), 2).unwrap();
            assert_eq!(tile.points.as_slice(), &[(0.25, 0.75), (0.5, 0.5)]);
            assert!(decode_snapshot(&wire(b"[[0.25,0.75]]"), 2).is_none());
            assert!(decode_snapshot(&wire(b"[[1.25,0.75]]"), 1).is_none());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use interactive::itinerary::parse_rb_itinerary;

    #[test]
    fn date_line_projects_the_short_arc_north_up() {
        let west = RbMapCoord {
            lat: 0.,
            lon: 179.9,
        };
        let east = RbMapCoord {
            lat: 0.,
            lon: -179.9,
        };
        let north = RbMapCoord {
            lat: 0.05,
            lon: 180.,
        };
        let p = Projection::new(&[&west, &east, &north]);
        assert_eq!(p.seam, 179.9);
        assert!(p.point(&east).0 - p.point(&west).0 > 0.5);
        assert!(p.point(&north).1 < p.point(&west).1);
        assert!((kilometres(&west, &east) - 22.24).abs() < 0.01);
    }

    #[test]
    fn itinerary_routes_follow_the_located_stops_in_row_order() {
        let itinerary = parse_rb_itinerary(
            r#"{"days":[{"items":[
                {"title":"First","lat":0,"lon":179.9},
                {"title":"No location"},
                {"title":"Last","lat":0,"lon":-179.9}
            ]}]}"#
                .into(),
        )
        .unwrap();
        let pins = day_pins(&itinerary.days[0]);
        let route = itinerary_route(&pins).unwrap();
        assert_eq!(route.points, [pins[0].coord.clone(), pins[1].coord.clone()]);
        let map = Map::new(pins, &[route]);
        assert_eq!(map.pins[1].index, 2);
        assert_eq!(map.routes[0].vertices, 2..4);
        assert_eq!(&map.points[..2], &map.points[2..]);
        assert!((map.routes[0].km - 22.24).abs() < 0.01);
    }

    #[test]
    fn snapshot_request_keeps_projection_order_and_omits_chat_text() {
        let pins = vec![Pin {
            index: 0,
            label: "private title".into(),
            caption: "private place".into(),
            detail: Some("private note".into()),
            coord: RbMapCoord {
                lat: 0.,
                lon: 179.9,
            },
            color: None,
        }];
        let route = RbMapRoute {
            id: "private route id".into(),
            label: "private route name".into(),
            color: None,
            points: vec![
                pins[0].coord.clone(),
                RbMapCoord {
                    lat: 1.,
                    lon: -179.9,
                },
            ],
        };
        let points: Vec<_> = pins
            .iter()
            .map(|pin| &pin.coord)
            .chain(&route.points)
            .collect();
        let seam = Projection::new(&points).seam;
        let request = snapshot_request(&points, seam).unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&request).unwrap(),
            serde_json::json!({ "seam": 179.9, "points": [[0., 179.9], [0., 179.9], [1., -179.9]] })
        );
        let map = Map::new(pins, &[route]);
        assert_eq!(map.routes[0].vertices, 1..3);
        assert_eq!(map.points[0], map.points[1]);
        assert!(map.points[2].0 > map.points[1].0);
    }

    #[test]
    fn itinerary_pins_keep_their_own_day_and_original_row_indices() {
        let itinerary = parse_rb_itinerary(
            r#"{"days":[{"items":[
            {"title":"Missing","lat":0},
            {"title":"Bad","lat":91,"lon":0},
            {"title":"Stop","place":"Venue","lat":1,"lon":2}
        ]},{"items":[{"title":"Next day","lat":0,"lon":0}]}]}"#
                .into(),
        )
        .unwrap();
        let pins = day_pins(&itinerary.days[0]);
        assert_eq!(pins.len(), 1);
        assert_eq!(pins[0].index, 2);
        assert_eq!(pins[0].caption, "Venue");
        let pins = day_pins(&itinerary.days[1]);
        assert_eq!(pins.len(), 1);
        assert_eq!(pins[0].index, 0);
        assert_eq!(pins[0].label, "Next day");
    }
}
