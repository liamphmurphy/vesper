//! Small diagrams are constructed once when Markdown is parsed. Only numeric
//! geometry and fixed colors enter the rendered SVG. Clipboard labels are XML escaped.
use super::*;
mod explore;
use crate::shell::palette;
use crate::shell::style as hig;
use special::*;
use std::sync::Mutex;
use std::{collections::HashMap, fmt::Write as _};
use vesper_client_rich_blocks::graphs::*;
pub(super) fn color(i: usize) -> u32 {
    palette::SERIES[i % palette::SERIES.len()]
}
struct Artwork {
    revision: u64,
    isolate: Option<usize>,
    image: Arc<Image>,
}
pub(super) struct Diagram {
    body: String,
    artwork: Mutex<Option<Artwork>>,
    pub(super) axis: Option<Vec<f64>>,
    pub(super) marks: Arc<marks::Marks>,
    labels: Vec<(f64, f64, String)>,
    pub(super) plot_spec: Option<Arc<RbPlotSpec>>,
    curves: Vec<Vec<f64>>,
    connections: Vec<(usize, usize)>,
    routes: Option<usize>,
    #[cfg(target_os = "macos")]
    geography: Option<Arc<Vec<u8>>>,
    legend: Vec<(u32, String)>,
    title: Option<String>,
    subtitle: Option<String>,
}
impl Diagram {
    fn new(title: Option<String>, subtitle: Option<String>, body: String) -> Self {
        Self {
            title,
            subtitle,
            labels: vec![],
            plot_spec: None,
            curves: vec![],
            connections: vec![],
            routes: None,
            #[cfg(target_os = "macos")]
            geography: None,
            legend: vec![],
            body,
            artwork: Mutex::new(None),
            axis: None,
            marks: Default::default(),
        }
    }
    // Parsed cards can outlive a theme. Cache geometry independently from paint.
    pub(super) fn image(&self, isolate: Option<usize>) -> Arc<Image> {
        let mut cache = self.artwork.lock().unwrap_or_else(|e| e.into_inner());
        let revision = palette::revision();
        if let Some(a) = cache.as_ref()
            && a.revision == revision
            && a.isolate == isolate
        {
            return a.image.clone();
        }
        let image = svg(&self.body, isolate);
        *cache = Some(Artwork {
            revision,
            isolate,
            image: image.clone(),
        });
        image
    }
    pub(super) fn labeled_svg(&self, focus: Option<usize>) -> String {
        let image = self.image(focus);
        let svg = String::from_utf8_lossy(&image.bytes);
        let labels = self
            .legend
            .iter()
            .enumerate()
            .filter(|(i, _)| focus.is_none_or(|n| n == *i));
        let mut extra = String::new();
        let mut height = 240;
        for (i, (color, label)) in labels {
            let safe = label
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;");
            let y = height + 16;
            height += 22;
            let _ = write!(
                extra,
                "<path d='M10 {}h23' stroke='#{color:06x}' stroke-width='2' stroke-dasharray='{}'/><text x='40' y='{y}' font-family='sans-serif' font-size='12' fill='#{:06x}'>{safe}</text>",
                y - 4,
                curve_dash(i),
                crate::shell::TEXT
            );
        }
        format!(
            "{}<rect y='240' width='640' height='{}' fill='#{:06x}'/>{extra}</svg>",
            svg.trim_end_matches("</svg>")
                .replace("height='480'", &format!("height='{}'", height * 2))
                .replace("640 240'", &format!("640 {height}'")),
            height - 240,
            SURFACE
        )
    }
    pub(super) fn legend(&self, base: Div) -> Div {
        base.child(
            row().flex_wrap().children(
                self.legend
                    .iter()
                    .map(|(color, label)| pill(label.clone(), *color)),
            ),
        )
    }
    pub(super) fn render(&self, base: Div) -> Div {
        let plot = surface(&self.image(None));
        self.legend(
            title(base, &self.title)
                .children(self.subtitle.clone().map(muted))
                .child(plot),
        )
    }
}
fn svg(body: &str, isolate: Option<usize>) -> Arc<Image> {
    // Role markers are inserted by our geometry builders only. No message
    // text, title, or category label is interpolated into SVG.
    // Resolve each original marker exactly once. A custom color may itself
    // equal a different role's key.
    let mut sections = body.split('#');
    let mut body = String::from(sections.next().unwrap_or_default());
    for section in sections {
        let length = section.bytes().take_while(u8::is_ascii_hexdigit).count();
        let (marker, rest) = section.split_at(length);
        if let Ok(key) = u32::from_str_radix(marker, 16) {
            let _ = write!(body, "#{:06x}{rest}", palette::raw(key));
        } else {
            body.push('#');
            body.push_str(section);
        }
    }
    if let Some(index) = isolate {
        body = body
            .replace("<g id='series-", "<g opacity='.14' id='series-")
            .replace(
                &format!("<g opacity='.14' id='series-{index}'"),
                "<g opacity='1'",
            );
    }

    let svg = format!(
        "<svg xmlns='http://www.w3.org/2000/svg' width='1280' height='480' viewBox='0 0 640 240'>{body}</svg>"
    );
    Arc::new(Image::from_bytes(ImageFormat::Svg, svg.into_bytes()))
}
pub(super) fn surface(image: &Arc<Image>) -> Div {
    div()
        .relative()
        .rounded_lg()
        .bg(rgb(hig::SUNKEN))
        .w_full()
        .aspect_ratio(640. / 240.)
        .overflow_hidden()
        .child(inspection::Artwork(image.clone()))
}
fn grid() -> String {
    let mut path = String::new();
    for i in 1..10 {
        let _ = write!(path, "M{} 0v240 ", 64 * i);
    }
    for i in 1..6 {
        let _ = write!(path, "M0 {}h640 ", 40 * i);
    }
    format!("<path d='{path}' stroke='#{BORDER:06x}'/>")
}
pub(super) fn graph(v: RbGraphSpec) -> Diagram {
    let mut body = String::new();
    let mut positions = HashMap::new();
    let mut labels = vec![];
    let mut legend = vec![];
    for (i, node) in v.nodes.iter().enumerate() {
        let angle = std::f64::consts::TAU * i as f64 / v.nodes.len() as f64;
        let radius = if v.nodes.len() == 1 {
            0.
        } else if v.nodes.len() > 16 {
            0.45 + 0.55 * (i % 3) as f64 / 2.
        } else {
            1.
        };
        let x = 320. + 275. * angle.sin() * radius;
        let y = 120. - 90. * angle.cos() * radius;
        let group = node
            .group
            .as_ref()
            .and_then(|g| v.groups.iter().position(|s| s == g))
            .unwrap_or(i);
        positions.insert(node.id.clone(), (x, y, i));
        legend.push((color(group), format!("{} · {}", i + 1, node.label)));
        labels.push((x / 640., y / 240., (i + 1).to_string()));
    }
    let mut connections = vec![];
    for e in &v.edges {
        let (Some(&(x, y, a)), Some(&(u, w, b))) = (positions.get(&e.from), positions.get(&e.to))
        else {
            continue;
        };
        let _ = write!(
            body,
            "<path d='M{x} {y}L{u} {w}' stroke='#{MUTED:06x}' stroke-width='2'/>"
        );
        if e.directed {
            let theta = (w - y).atan2(u - x);
            let _ = write!(
                body,
                "<path d='M0 0L-10 -5V5Z' fill='#{BLUE:06x}' transform='translate({} {}) rotate({})'/>",
                u - 22. * theta.cos(),
                w - 22. * theta.sin(),
                theta.to_degrees()
            );
        }
        connections.push((a, b));
        legend.push((
            MUTED,
            format!(
                "{} {} {}  {}",
                a + 1,
                if e.directed { "→" } else { "↔" },
                b + 1,
                e.label.as_deref().unwrap_or_default()
            ),
        ));
    }
    for (i, node) in v.nodes.iter().enumerate() {
        let (x, y, _) = positions[&node.id];
        let _ = write!(
            body,
            "<circle cx='{x}' cy='{y}' r='{}' fill='#{:06x}'/>",
            14. + node.size * 3.,
            legend[i].0
        );
    }
    Diagram {
        labels,
        connections,
        legend,
        ..Diagram::new(v.title, v.subtitle, body)
    }
}
pub(super) fn map(v: charts::RbMapSpec) -> Diagram {
    let mut body = grid();
    let mut labels = vec![];
    let mut legend = vec![];
    let points = v
        .pins
        .iter()
        .map(|p| (p.lon, p.lat))
        .chain(
            v.routes
                .iter()
                .flat_map(|r| r.points.iter().map(|p| (p.lon, p.lat))),
        )
        .collect::<Vec<_>>();
    let start = explore::start_longitude(&points);
    let offset = |lon: f64| (lon - start).rem_euclid(360.);
    let (west, east) = bounds(points.iter().map(|p| offset(p.0)));
    let (south, north) = bounds(points.iter().map(|p| p.1));
    let aspect = ((south + north) / 2.).to_radians().cos().max(0.001);
    let scale = (552. / ((east - west) * aspect)).min(168. / (north - south));
    let project = |lon: f64, lat: f64| {
        (
            320. + (offset(lon) - (west + east) / 2.) * scale * aspect,
            120. - (lat - (south + north) / 2.) * scale,
        )
    };
    for (i, r) in v.routes.iter().enumerate() {
        let mut line = String::new();
        for point in &r.points {
            let (x, y) = project(point.lon, point.lat);
            let _ = write!(line, "{x:.2},{y:.2} ");
        }
        let _ = write!(
            body,
            "<g id='series-{i}'><polyline points='{line}' fill='none' stroke='#{:06x}' stroke-width='4' stroke-linejoin='round'/></g>",
            color(i)
        );
        let km: f64 = r
            .points
            .windows(2)
            .map(|p| explore::kilometres(&p[0], &p[1]))
            .sum();
        legend.push((color(i), format!("{} · {km:.2} km", r.label)));
    }
    for (i, p) in v.pins.iter().enumerate() {
        let (x, y) = project(p.lon, p.lat);
        labels.push((x / 640., y / 240., (i + 1).to_string()));
        legend.push((
            BLUE,
            format!(
                "{} · {}  {:.4}, {:.4}  {}",
                i + 1,
                p.label,
                p.lat,
                p.lon,
                p.detail.as_deref().unwrap_or_default()
            ),
        ));
    }
    Diagram {
        labels,
        routes: Some(v.routes.len()),
        #[cfg(target_os="macos")]
        geography: Some(Arc::new(serde_json::json!({
            "start":start,
            "pins":v.pins.iter().map(|p|serde_json::json!({"lat":p.lat,"lon":p.lon,"label":p.label,"detail":p.detail})).collect::<Vec<_>>(),
            "routes":v.routes.iter().enumerate().map(|(i,r)|serde_json::json!({"color":color(i),"points":r.points.iter().map(|p|[p.lat,p.lon]).collect::<Vec<_>>()})).collect::<Vec<_>>()
        }).to_string().into_bytes())),
        legend,
        ..Diagram::new(v.title, v.subtitle, body)
    }
}
fn bounds(points: impl Iterator<Item = f64>) -> (f64, f64) {
    let (lo, hi) = points
        .filter(|y| y.is_finite())
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), y| {
            (a.min(y), b.max(y))
        });
    if !lo.is_finite() {
        (-1., 1.)
    } else if lo == hi {
        (lo - 0.0001, hi + 0.0001)
    } else {
        (lo, hi)
    }
}
fn sample(
    ast: &RbMathExpression,
    x: f64,
    params: &[RbPlotParameter],
    values: &mut Vec<f64>,
) -> f64 {
    use RbMathBinaryOp::*;
    use RbMathNode::*;
    values.clear();
    for node in &ast.nodes {
        let at = |i: u32| values.get(i as usize).copied().unwrap_or(f64::NAN);
        let value = match node {
            Number { value } => *value,
            Variable { name } => match name.as_str() {
                "x" | "X" => x,
                "pi" | "π" | "PI" => std::f64::consts::PI,
                "e" | "E" => std::f64::consts::E,
                "tau" => std::f64::consts::TAU,
                _ => params
                    .iter()
                    .find(|p| p.name.eq_ignore_ascii_case(name))
                    .map_or(f64::NAN, |p| p.value),
            },
            UnaryMinus { operand } => -at(*operand),
            Binary { op, lhs, rhs } => {
                let (l, r) = (at(*lhs), at(*rhs));
                match op {
                    Add => l + r,
                    Sub => l - r,
                    Mul => l * r,
                    Div if r == 0. => f64::NAN,
                    Div => l / r,
                    Pow => l.powf(r),
                }
            }
            Call { name, args } => {
                let a = at(args[0]);
                match name.as_str() {
                    "sin" => a.sin(),
                    "cos" => a.cos(),
                    "tan" => a.tan(),
                    "asin" => a.asin(),
                    "acos" => a.acos(),
                    "atan" => a.atan(),
                    "sinh" => a.sinh(),
                    "cosh" => a.cosh(),
                    "tanh" => a.tanh(),
                    "sqrt" => a.sqrt(),
                    "abs" => a.abs(),
                    "ln" => a.ln(),
                    "log" | "log10" => a.log10(),
                    "log2" => a.log2(),
                    "exp" => a.exp(),
                    "floor" => a.floor(),
                    "ceil" => a.ceil(),
                    "round" => a.round(),
                    "sign" if a == 0. => 0.,
                    "sign" => a.signum(),
                    "min" => a.min(at(args[1])),
                    "max" => a.max(at(args[1])),
                    _ => f64::NAN,
                }
            }
        };
        values.push(value)
    }
    values[ast.root as usize]
}
fn curve_dash(i: usize) -> &'static str {
    ["none", "7 4", "2 3", "9 3 2 3"][i % 4]
}
const PLOT_STEPS: usize = 400;
fn plot_x(v: &RbPlotSpec, k: usize) -> f64 {
    v.x_min + (v.x_max - v.x_min) * (k as f64 / PLOT_STEPS as f64)
}

pub(super) fn plot(v: RbPlotSpec) -> Diagram {
    let mut values = vec![];
    let mut body = grid();
    let mut legend = vec![];
    let curves = v
        .functions
        .iter()
        .enumerate()
        .map(|(i, f)| {
            legend.push((
                color(i),
                if let Some(e) = &f.error {
                    format!("{} · {e}", f.label)
                } else if f.label == f.expr {
                    f.label.clone()
                } else {
                    format!("{} · {}", f.label, f.expr)
                },
            ));
            let Some(ast) = &f.ast else { return vec![] };
            (0..=PLOT_STEPS)
                .map(|k| sample(ast, plot_x(&v, k), &v.parameters, &mut values))
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let (lo, hi) = bounds(curves.iter().flatten().copied());
    let (lo, hi) = (v.y_min.unwrap_or(lo), v.y_max.unwrap_or(hi));
    let scale = |y: f64| 228. - 216. * (y - lo) / (hi - lo);
    let mut hits = marks::Marks::default();
    for i in 0..=4 {
        let frac = i as f64 / 4.;
        hits.x.push((
            20. + 600. * frac,
            format!("{:.2}", v.x_min + (v.x_max - v.x_min) * frac),
        ));
        hits.y
            .push((228. - 216. * frac, format!("{:.2}", lo + (hi - lo) * frac)));
    }
    let y = scale(0.);
    let x = 20. - 600. * v.x_min / (v.x_max - v.x_min);
    let _ = write!(
        body,
        "<path d='M0 {y}h640 M{x} 0v240' stroke='#{MUTED:06x}'/>"
    );
    for (i, curve) in curves.iter().enumerate() {
        let mut path = String::new();
        let mut previous = None;
        for (k, value) in curve.iter().enumerate() {
            let y = scale(*value);
            if !y.is_finite() || !(-240.0..480.0).contains(&y) {
                previous = None;
                continue;
            }
            if (0.0..=240.).contains(&y) {
                let x = plot_x(&v, k);
                hits.add(
                    20. + 1.5 * k as f64,
                    y,
                    format!(
                        "{}   x = {x:.3}   y = {value:.3}",
                        v.functions[i].label.chars().take(64).collect::<String>()
                    ),
                );
            }
            let command = if previous.is_some_and(|last: f64| (last - y).abs() < 210.) {
                'L'
            } else {
                'M'
            };
            let _ = write!(path, "{command}{} {y:.2}", 20. + 1.5 * k as f64);
            previous = Some(y)
        }
        let _ = write!(
            body,
            "<path d='{path}' fill='none' stroke='#{:06x}' stroke-width='2.5' stroke-dasharray='{}'/>",
            color(i),
            curve_dash(i)
        );
    }
    Diagram {
        legend,
        marks: Arc::new(hits),
        curves,
        plot_spec: Some(Arc::new(v.clone())),
        ..Diagram::new(v.title, v.subtitle, body)
    }
}
pub(super) fn timeline(base: Div, v: &comparisons::RbTimelineSpec) -> Div {
    let mut base = title(base, &v.title)
        .children(v.subtitle.clone().map(muted))
        .child(
            row()
                .justify_between()
                .children(v.axis_ticks(4).into_iter().map(|t| muted(t.label))),
        );
    for (i, lane) in v.lanes.iter().enumerate() {
        if !lane.is_empty() {
            base = base.child(strong(lane.clone()))
        }
        for item in v.items.iter().filter(|event| event.lane == *lane) {
            let start = v.fraction(item.start);
            let end = v.fraction(item.end.unwrap_or(item.start));
            base = base.child(
                stack()
                    .gap_1()
                    .child(
                        row()
                            .child(item.label.clone())
                            .children(item.annotation.clone().map(muted)),
                    )
                    .child(
                        div().relative().h(px(9.)).bg(rgb(BG)).rounded_full().child(
                            div()
                                .absolute()
                                .left(relative(start.min(0.985) as f32))
                                .w(relative((end - start).max(0.015) as f32))
                                .h_full()
                                .rounded_full()
                                .bg(rgb(color(i))),
                        ),
                    ),
            );
        }
    }
    base
}
// Precompute the dense geometry so scrolling never re-samples the data.
pub(super) fn chart(v: &charts::RbChartSpec) -> Option<Diagram> {
    use charts::RbChartType::*;
    let mut body = grid();
    let mut axis = None;
    let mut marks = marks::Marks::default();
    let mut legend = vec![];
    match v.chart_type {
        Scatter => {
            let points = || v.series.iter().flat_map(|s| &s.points);
            let (left, right) = bounds(points().map(|p| p.x));
            let (lo, hi) = bounds(points().map(|p| p.y));
            body.clear();
            for i in 0..=4 {
                let f = i as f64 / 4.;
                let _ = write!(
                    body,
                    "<path d='M{} 18v204 M18 {}h604' stroke='#{BORDER:06x}'/>",
                    18. + 604. * f,
                    222. - 204. * f
                );
                marks.x.push((
                    18. + 604. * f,
                    charts::rb_chart_format_value(left + (right - left) * f, v.x.unit.clone()),
                ));
                marks
                    .y
                    .push((222. - 204. * f, v.formatted_value(lo + (hi - lo) * f)));
            }
            for (i, s) in v.series.iter().enumerate() {
                legend.push((color(i), s.name.clone()));
                for p in &s.points {
                    let x = 18. + 604. * (p.x - left) / (right - left);
                    let y = 222. - 204. * (p.y - lo) / (hi - lo);
                    marks.add(
                        x,
                        y,
                        format!(
                            "{}  ·  {} {}  ·  {} {}",
                            s.name,
                            v.x.label.as_deref().unwrap_or("x"),
                            charts::rb_chart_format_value(p.x, v.x.unit.clone()),
                            v.y.label.as_deref().unwrap_or("y"),
                            v.formatted_value(p.y)
                        ),
                    );
                    let _ = write!(
                        body,
                        "<circle cx='{x:.2}' cy='{y:.2}' r='4' fill='#{:06x}' opacity='.84'/>",
                        color(i)
                    );
                }
            }
        }
        Histogram => {
            let max = v.histogram_bins.iter().map(|b| b.count).max()?.max(1);
            let step = 620. / v.histogram_bins.len() as f64;
            body.clear();
            for i in 0..=max.min(4) {
                let count = (i as f64 * max as f64 / max.min(4) as f64).round();
                let _ = write!(
                    body,
                    "<path d='M10 {}h620' stroke='#{BORDER:06x}'/>",
                    228. - 212. * count / max as f64
                );
                marks
                    .y
                    .push((228. - 212. * count / max as f64, count.to_string()));
            }
            for (i, b) in v.histogram_bins.iter().enumerate() {
                let h = 212. * f64::from(b.count) / f64::from(max);
                let mid = 10. + step * (i as f64 + 0.47);
                marks.x.push((mid, b.label.clone()));
                marks.add(
                    mid,
                    228. - h,
                    format!("{}  ·  {} observations", b.label, b.count),
                );
                let _ = write!(
                    body,
                    "<rect x='{}' y='{}' width='{}' height='{h}' rx='2' fill='#{BLUE:06x}'/>",
                    10. + i as f64 * step,
                    228. - h,
                    step * 0.94
                );
            }
            legend.push((
                BLUE,
                format!(
                    "{} … {}   ·   Peak {max}",
                    v.histogram_bins.first()?.lower,
                    v.histogram_bins.last()?.upper
                ),
            ));
        }
        Heatmap | CalendarHeatmap => {
            body.clear();
            let mut cell = |i: usize, j: usize, cols: usize, rows: usize, strength: f64| {
                let w = 636. / cols as f64;
                let h = 236. / rows as f64;
                let _ = write!(
                    body,
                    "<rect x='{}' y='{}' width='{}' height='{}' rx='2' fill='#{GREEN:06x}' opacity='{}'/>",
                    2. + i as f64 * w,
                    2. + j as f64 * h,
                    w * 0.93,
                    h * 0.93,
                    0.12 + 0.88 * strength.clamp(0., 1.)
                );
            };
            let range = if let Some(m) = &v.heatmap {
                let cols = m.x_labels.len().max(1);
                let rows = m.y_labels.len().max(1);
                marks.stride = cols;
                let x = |i: usize| 2. + 636. * (i as f64 + 0.465) / cols as f64;
                let y = |j: usize| 2. + 236. * (j as f64 + 0.465) / rows as f64;
                marks.x = m
                    .x_labels
                    .iter()
                    .enumerate()
                    .map(|(i, t)| (x(i), t.clone()))
                    .collect();
                marks.y = m
                    .y_labels
                    .iter()
                    .enumerate()
                    .map(|(i, t)| (y(i), t.clone()))
                    .collect();
                for (j, r) in m.matrix.iter().enumerate() {
                    for (i, n) in r.iter().enumerate() {
                        marks.add(
                            x(i),
                            y(j),
                            format!(
                                "{} · {}    {}",
                                m.y_labels.get(j)?,
                                m.x_labels.get(i)?,
                                n.map(|v0| v.formatted_value(v0))
                                    .unwrap_or_else(|| "No data".into())
                            ),
                        );
                        if let Some(n) = n {
                            cell(
                                i,
                                j,
                                r.len(),
                                m.matrix.len(),
                                (n - m.min_value) / (m.max_value - m.min_value).max(f64::EPSILON),
                            )
                        }
                    }
                }
                (m.min_value, m.max_value)
            } else {
                let mut dates = v
                    .calendar_days
                    .iter()
                    .filter_map(|d| Some((d.date.parse::<jiff::civil::Date>().ok()?, d.value)))
                    .collect::<Vec<_>>();
                dates.sort_by_key(|d| d.0);
                let start = dates.first()?.0;
                let end = dates.last()?.0;
                let pos = |d: jiff::civil::Date| {
                    ((d - start).get_days() as usize)
                        + start.weekday().to_monday_zero_offset() as usize
                };
                let (lo, hi) = bounds(dates.iter().map(|d| d.1));
                marks.y = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]
                    .into_iter()
                    .enumerate()
                    .map(|(i, t)| (2. + 236. * (i as f64 + 0.465) / 7., t.into()))
                    .collect();
                let cols = 1 + pos(end) / 7;
                let mut month = None;
                for (date, n) in dates {
                    let x = 2. + 636. * ((pos(date) / 7) as f64 + 0.465) / cols as f64;
                    let y = 2. + 236. * ((pos(date) % 7) as f64 + 0.465) / 7.;
                    if month != Some((date.year(), date.month())) {
                        marks.x.push((x, date.strftime("%b %Y").to_string()));
                        month = Some((date.year(), date.month()));
                    }
                    marks.add(
                        x,
                        y,
                        format!(
                            "{} · {}",
                            date.strftime("%a, %b %d, %Y"),
                            v.formatted_value(n)
                        ),
                    );
                    cell(
                        pos(date) / 7,
                        pos(date) % 7,
                        1 + pos(end) / 7,
                        7,
                        (n - lo) / (hi - lo),
                    )
                }
                legend.push((MUTED, format!("{start} → {end}   ·   Mon – Sun")));
                (lo, hi)
            };
            legend.push((
                GREEN,
                format!(
                    "{} … {}",
                    v.formatted_value(range.0),
                    v.formatted_value(range.1)
                ),
            ));
        }
        Waterfall => {
            let (lo, hi) = bounds(
                v.waterfall_items
                    .iter()
                    .flat_map(|e| [e.start_y, e.end_y])
                    .chain([0.]),
            );
            let step = 620. / v.waterfall_items.len() as f64;
            let y = |n: f64| 228. - 216. * (n - lo) / (hi - lo);
            body.clear();
            for i in 0..=4 {
                let value = lo + (hi - lo) * i as f64 / 4.;
                marks.y.push((y(value), v.formatted_value(value)));
                let _ = write!(
                    body,
                    "<path d='M10 {}h620' stroke='#{BORDER:06x}'/>",
                    y(value)
                );
            }
            for (i, e) in v.waterfall_items.iter().enumerate() {
                let color = if e.kind != charts::RbChartWaterfallKind::Delta {
                    BLUE
                } else if e.value < 0. {
                    RED
                } else {
                    GREEN
                };
                let x = 10. + i as f64 * step;
                let (from, to) = (y(e.start_y), y(e.end_y));
                let mid = x + step * 0.4;
                marks.x.push((mid, e.label.clone()));
                let label = match e.kind {
                    charts::RbChartWaterfallKind::Delta => format!(
                        "{} · Change {} · Running total {}",
                        e.label,
                        v.formatted_value(e.value),
                        v.formatted_value(e.end_y)
                    ),
                    charts::RbChartWaterfallKind::Start => {
                        format!("{} · Start {}", e.label, v.formatted_value(e.end_y))
                    }
                    charts::RbChartWaterfallKind::Total => {
                        format!("{} · Total {}", e.label, v.formatted_value(e.end_y))
                    }
                };
                marks.add(mid, to, label);
                let _ = write!(
                    body,
                    "<rect x='{x}' y='{}' width='{}' height='{}' fill='#{color:06x}' rx='2'/>",
                    from.min(to),
                    step * 0.8,
                    (from - to).abs().max(1.)
                );
                if i + 1 < v.waterfall_items.len() {
                    let _ = write!(
                        body,
                        "<path d='M{} {to}h{}' stroke='#{MUTED:06x}'/>",
                        x + 0.8 * step,
                        0.2 * step
                    );
                }
                legend.push((
                    color,
                    format!("{} · {}", e.label, v.formatted_value(e.value)),
                ));
            }
        }
        Radar => {
            body.clear();
            let n = v.categories.len();
            let polar = |i: usize, r: f64| {
                let a = std::f64::consts::TAU * i as f64 / n as f64;
                format!(
                    "{:.2},{:.2} ",
                    320. + 111. * a.sin() * r,
                    120. - 111. * a.cos() * r
                )
            };
            for ring in 1..=4 {
                let poly = (0..n)
                    .map(|i| polar(i, ring as f64 / 4.))
                    .collect::<String>();
                let _ = write!(
                    body,
                    "<polygon points='{poly}' stroke='#{BORDER:06x}' fill='none'/>"
                );
            }
            let max = v
                .radar_max
                .unwrap_or_else(|| {
                    v.series
                        .iter()
                        .flat_map(|s| s.values.iter().flatten().copied())
                        .fold(0., f64::max)
                })
                .max(f64::EPSILON);
            for (i, label) in v.categories.iter().enumerate() {
                let angle = std::f64::consts::TAU * i as f64 / n as f64;
                let detail = v
                    .series
                    .iter()
                    .map(|series| {
                        format!(
                            "{} {}",
                            series.name,
                            series
                                .values
                                .get(i)
                                .copied()
                                .flatten()
                                .map(|n| v.formatted_value(n))
                                .unwrap_or_else(|| "—".into())
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("  ·  ");
                marks.add(
                    320. + 111. * angle.sin(),
                    120. - 111. * angle.cos(),
                    format!("{label}  ·  {detail}"),
                );
            }
            legend.push((MUTED, format!("Outer ring · {}", v.formatted_value(max))));
            for (j, s) in v.series.iter().enumerate() {
                let poly = s
                    .values
                    .iter()
                    .enumerate()
                    .map(|(i, n)| polar(i, n.unwrap_or_default() / max))
                    .collect::<String>();
                let c = color(j);
                let _ = write!(
                    body,
                    "<polygon points='{poly}' stroke='#{c:06x}' stroke-width='2' fill='#{c:06x}' fill-opacity='.18'/>"
                );
                legend.push((c, s.name.clone()))
            }
            legend.push((MUTED, format!("Clockwise · {}", v.categories.join(" · "))));
        }
        Line | Area | StackedArea | StackedBar | Bar => {
            let n = v.categories.len();
            if n == 0 {
                return None;
            }
            let stack = matches!(v.chart_type, StackedArea | StackedBar);
            let mut pos = vec![0.; n];
            let mut neg = pos.clone();
            let layers = v
                .series
                .iter()
                .map(|s| {
                    s.values
                        .iter()
                        .enumerate()
                        .map(|(i, value)| {
                            let value = (*value)?;
                            let sum = if value < 0. {
                                neg.get_mut(i)?
                            } else {
                                pos.get_mut(i)?
                            };
                            let start = if stack { *sum } else { 0. };
                            *sum = start + value;
                            Some((start, *sum))
                        })
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>();
            let (lo, hi) = if v.chart_type == Line {
                bounds(layers.iter().flatten().flatten().map(|p| p.1))
            } else {
                bounds(layers.iter().flatten().flatten().flat_map(|p| [p.0, p.1]))
            };
            let mut ticks = charts::rb_nice_ticks(lo, hi, 5);
            if ticks.len() < 2 || ticks.windows(2).any(|w| w[0] >= w[1]) {
                ticks = vec![lo, hi];
            }
            let (lo, hi) = (ticks[0], ticks[ticks.len() - 1]);
            let y = |value: f64| 224. - 208. * (value - lo) / (hi - lo);
            body.clear();
            for &tick in &ticks {
                let y = y(tick);
                let _ = write!(body, "<path d='M0 {y}h640' stroke='#{BORDER:06x}'/>");
            }
            axis = Some(ticks);
            if lo < 0. && hi > 0. {
                let _ = write!(body, "<path d='M0 {}h640' stroke='#{MUTED:06x}'/>", y(0.));
            }
            let step = 620. / n as f64;
            for (j, layer) in layers.iter().enumerate() {
                let c = color(j);
                legend.push((c, v.series[j].name.clone()));
                let _ = write!(body, "<g id='series-{j}'>");
                let dash = if j % 2 == 1 {
                    "stroke-dasharray='6 4'"
                } else {
                    ""
                };
                if matches!(v.chart_type, StackedBar | Bar) {
                    let width = step * 0.78 / if stack { 1. } else { layers.len() as f64 };
                    for (i, part) in layer.iter().enumerate() {
                        let Some((a, b)) = part else { continue };
                        let x = 10.
                            + step * (i as f64 + 0.11)
                            + if stack { 0. } else { width * j as f64 };
                        let _ = write!(
                            body,
                            "<rect x='{x}' y='{}' width='{}' height='{}' rx='1' fill='#{c:06x}'/>",
                            y(a.max(*b)),
                            width * 0.96,
                            (y(*a) - y(*b)).abs()
                        );
                    }
                } else {
                    let mut previous = None;
                    for (i, part) in layer.iter().enumerate() {
                        let Some((a, b)) = part else {
                            previous = None;
                            continue;
                        };
                        let x = 10. + step * (i as f64 + 0.5);
                        let (top, bottom) = (y(*b), y(*a));
                        if let Some((u, w, z)) = previous {
                            if v.chart_type != Line {
                                let _ = write!(
                                    body,
                                    "<path d='M{u} {w}L{x} {top}V{bottom}L{u} {z}Z' fill='#{c:06x}' opacity='.38'/>"
                                );
                            }
                            let _ = write!(
                                body,
                                "<path d='M{u} {w}L{x} {top}' stroke='#{c:06x}' stroke-width='2.6' {dash}/>"
                            );
                        }
                        let _ = write!(body, "<circle cx='{x}' cy='{top}' r='3' fill='#{c:06x}'/>");
                        previous = Some((x, top, bottom));
                    }
                }
                body.push_str("</g>");
            }
        }
        _ => return None,
    }
    Some(Diagram {
        marks: Arc::new(marks),
        axis,
        legend,
        ..Diagram::new(None, None, body)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn curves_use_the_parsed_arena_and_break_at_poles() {
        let ast = parse_rb_math_expression("sin(pi/2)+2x^2".into()).unwrap();
        assert_eq!(sample(&ast, 3., &[], &mut vec![]), 19.);
        let pole = parse_rb_math_expression("1/x".into()).unwrap();
        assert!(sample(&pole, 0., &[], &mut vec![]).is_nan());
    }
}
