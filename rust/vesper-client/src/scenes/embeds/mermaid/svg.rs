//! Mermaid text measurement, entity decoding, style parsing, SVG builder, and polyline helpers.

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;

use super::scan::split_top_level;
use super::{EmMermaidPoint, EmMermaidRect, EmMermaidSize, EmMermaidTheme};

pub const FONT_FAMILY: &str = "system-ui, -apple-system, sans-serif";
pub const FONT_SIZE: f64 = 14.0;
pub const SMALL_SIZE: f64 = 12.0;

static BR_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)<br\s*/?>").expect("valid br regex"));
static TAG_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"</?[A-Za-z][A-Za-z0-9]*(?:\s[^<>]*)?/?>").expect("valid tag regex")
});
static ENTITY_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"([#&])(#?)([A-Za-z0-9]{1,8});").expect("valid entity regex"));

pub fn line_height(size: f64) -> f64 {
    (size * 1.3).round()
}

/// Proportional character width in em units, calibrated to SF Pro / Helvetica Neue.
fn char_width_em(ch: char) -> f64 {
    match ch {
        ' ' => 0.28,
        'i' | 'l' | '!' | '|' | '.' | ',' | ':' | ';' | '\'' | '`' => 0.28,
        'I' | 'j' | 'f' | 't' | 'r' | '(' | ')' | '[' | ']' | '{' | '}' | '/' | '\\' => 0.36,
        '-' | '"' => 0.38,
        'a' | 'c' | 'e' | 'g' | 'n' | 'o' | 's' | 'u' | 'v' | 'x' | 'z' | 'k' | 'y' => 0.54,
        'b' | 'd' | 'h' | 'p' | 'q' => 0.58,
        '0'..='9' => 0.58,
        'm' | 'w' => 0.84,
        'M' | 'W' => 0.88,
        'A'..='Z' => 0.68,
        '+' | '=' | '<' | '>' | '~' | '^' | '*' | '#' | '$' | '&' | '@' | '%' | '?' | '_' => 0.62,
        c if c.is_ascii() => 0.56,
        c if ('\u{2E80}'..='\u{9FFF}').contains(&c)
            || ('\u{AC00}'..='\u{D7AF}').contains(&c)
            || ('\u{F900}'..='\u{FAFF}').contains(&c) =>
        {
            1.0
        }
        _ => 0.62,
    }
}

pub fn text_width(text: &str, size: f64, bold: bool, _italic: bool) -> f64 {
    let t = collapse(text);
    if t.is_empty() {
        return 0.0;
    }
    let scale = if bold { 1.06 } else { 1.0 };
    let ems: f64 = t.chars().map(char_width_em).sum();
    ems * size * scale
}

pub fn lines_width(lines: &[String], size: f64, bold: bool) -> f64 {
    lines
        .iter()
        .map(|l| text_width(l, size, bold, false))
        .fold(0.0, f64::max)
}

pub fn unquote(s: &str) -> String {
    let t = s.trim();
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        t[1..t.len() - 1].to_string()
    } else {
        t.to_string()
    }
}

pub fn collapse(s: &str) -> String {
    s.split([' ', '\t', '\n', '\r'])
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn named_entity(name: &str) -> Option<&'static str> {
    match name {
        "quot" => Some("\""),
        "amp" => Some("&"),
        "lt" => Some("<"),
        "gt" => Some(">"),
        "apos" => Some("'"),
        "nbsp" => Some(" "),
        "num" => Some("#"),
        "semi" => Some(";"),
        "colon" => Some(":"),
        "lpar" => Some("("),
        "rpar" => Some(")"),
        "lsqb" => Some("["),
        "rsqb" => Some("]"),
        "lbrace" => Some("{"),
        "rbrace" => Some("}"),
        _ => None,
    }
}

pub fn decode_entities(s: &str) -> String {
    if !s.contains(';') {
        return s.to_string();
    }
    ENTITY_RE
        .replace_all(s, |caps: &regex::Captures| {
            let prefix = caps.get(1).unwrap().as_str();
            let hash = caps.get(2).unwrap().as_str();
            let body = caps.get(3).unwrap().as_str();
            let numeric = prefix == "#" || !hash.is_empty();
            if numeric
                && let Ok(code) = body.parse::<u32>()
                && code >= 32
                && let Some(ch) = char::from_u32(code)
            {
                return ch.to_string();
            }
            if let Some(val) = named_entity(&body.to_ascii_lowercase()) {
                return val.to_string();
            }
            caps.get(0).unwrap().as_str().to_string()
        })
        .into_owned()
}

pub fn label_lines(label: &str) -> Vec<String> {
    let mut s = unquote(label);
    if s.len() >= 2 && s.starts_with('`') && s.ends_with('`') {
        s = s[1..s.len() - 1].to_string();
    }
    s = BR_RE.replace_all(&s, "\n").into_owned();
    s = TAG_RE.replace_all(&s, "").into_owned();
    s = s.replace("**", "");
    s = decode_entities(&s);
    s.split('\n').map(collapse).collect()
}

pub fn wrap_lines(lines: &[String], max_width: f64, size: f64, bold: bool) -> Vec<String> {
    let mut out = Vec::new();
    for line in lines {
        if text_width(line, size, bold, false) <= max_width {
            out.push(line.clone());
            continue;
        }
        let mut current = String::new();
        for word in line.split(' ').filter(|w| !w.is_empty()) {
            let candidate = if current.is_empty() {
                word.to_string()
            } else {
                format!("{current} {word}")
            };
            if current.is_empty() || text_width(&candidate, size, bold, false) <= max_width {
                current = candidate;
            } else {
                out.push(current);
                current = word.to_string();
            }
        }
        out.push(current);
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MermaidMarker {
    Arrow,
    OpenArrow,
    Circle,
    Cross,
    Triangle,
    DiamondFilled,
    DiamondHollow,
    ErOne,
    ErZeroOne,
    ErOneMany,
    ErZeroMany,
}

impl MermaidMarker {
    pub fn raw_value(self) -> &'static str {
        match self {
            Self::Arrow => "arrow",
            Self::OpenArrow => "openArrow",
            Self::Circle => "circle",
            Self::Cross => "cross",
            Self::Triangle => "triangle",
            Self::DiamondFilled => "diamondFilled",
            Self::DiamondHollow => "diamondHollow",
            Self::ErOne => "erOne",
            Self::ErZeroOne => "erZeroOne",
            Self::ErOneMany => "erOneMany",
            Self::ErZeroMany => "erZeroMany",
        }
    }
}

pub fn svg_num(v: f64) -> String {
    if !v.is_finite() {
        return "0".to_string();
    }
    let r = (v * 100.0).round() / 100.0;
    if r == r.round() {
        let i = r as i64;
        return i.to_string();
    }
    let mut s = format!("{r:.2}");
    while s.ends_with('0') {
        s.pop();
    }
    s
}

pub fn svg_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        let code = ch as u32;
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ if code < 0x20 || (0xFFFE..=0xFFFF).contains(&code) => continue,
            _ => out.push(ch),
        }
    }
    out
}

pub fn rounded_path(pts: &[EmMermaidPoint], radius: f64) -> String {
    let Some(first) = pts.first() else {
        return String::new();
    };
    let mut d = format!("M{},{}", svg_num(first.x), svg_num(first.y));
    if pts.len() <= 2 {
        if pts.len() == 2 {
            d.push_str(&format!(" L{},{}", svg_num(pts[1].x), svg_num(pts[1].y)));
        }
        return d;
    }
    for i in 1..(pts.len() - 1) {
        let p = pts[i];
        let a = pts[i - 1];
        let b = pts[i + 1];
        let la = (p.x - a.x).hypot(p.y - a.y);
        let lb = (b.x - p.x).hypot(b.y - p.y);
        let r = radius.min(la / 2.0).min(lb / 2.0);
        if r <= 0.5 {
            d.push_str(&format!(" L{},{}", svg_num(p.x), svg_num(p.y)));
            continue;
        }
        let p1 = EmMermaidPoint {
            x: p.x - (p.x - a.x) / la * r,
            y: p.y - (p.y - a.y) / la * r,
        };
        let p2 = EmMermaidPoint {
            x: p.x + (b.x - p.x) / lb * r,
            y: p.y + (b.y - p.y) / lb * r,
        };
        d.push_str(&format!(
            " L{},{} Q{},{} {},{}",
            svg_num(p1.x),
            svg_num(p1.y),
            svg_num(p.x),
            svg_num(p.y),
            svg_num(p2.x),
            svg_num(p2.y)
        ));
    }
    let last = pts[pts.len() - 1];
    d.push_str(&format!(" L{},{}", svg_num(last.x), svg_num(last.y)));
    d
}

/// Moves an edge end that layout attached to a node's bounding box onto the node's real outline.
pub fn clip_polyline(pts: &mut [EmMermaidPoint], at_end: bool, outline: &[EmMermaidPoint]) {
    if pts.len() < 2 || outline.len() < 3 {
        return;
    }
    let (i, j) = if at_end {
        (pts.len() - 1, pts.len() - 2)
    } else {
        (0, 1)
    };
    let p = pts[i];
    let q = pts[j];
    let len = (p.x - q.x).hypot(p.y - q.y);
    if len <= 0.0 {
        return;
    }
    let dir_x = (p.x - q.x) / len;
    let dir_y = (p.y - q.y) / len;
    let mut best: Option<f64> = None;
    for k in 0..outline.len() {
        let a = outline[k];
        let b = outline[(k + 1) % outline.len()];
        let ex = b.x - a.x;
        let ey = b.y - a.y;
        let den = dir_x * ey - dir_y * ex;
        if den.abs() <= 1e-9 {
            continue;
        }
        let t = ((a.x - p.x) * ey - (a.y - p.y) * ex) / den;
        let u = ((a.x - p.x) * dir_y - (a.y - p.y) * dir_x) / den;
        if t >= -0.01 && (-0.0001..=1.0001).contains(&u) && best.is_none_or(|b_t| t < b_t) {
            best = Some(t);
        }
    }
    if let Some(t) = best
        && t > 0.01
        && t < 400.0
    {
        pts[i] = EmMermaidPoint {
            x: p.x + dir_x * t,
            y: p.y + dir_y * t,
        };
    }
}

pub struct SvgBuilder {
    body: String,
    defs: String,
    markers: HashMap<String, String>,
    pub texts: Vec<String>,
    pub theme: EmMermaidTheme,
}

impl SvgBuilder {
    pub fn new(theme: EmMermaidTheme) -> Self {
        Self {
            body: String::new(),
            defs: String::new(),
            markers: HashMap::new(),
            texts: Vec::new(),
            theme,
        }
    }

    fn write_attrs(out: &mut String, attrs: &[(&str, Option<String>)]) {
        for (k, v) in attrs {
            if let Some(val) = v {
                out.push(' ');
                out.push_str(k);
                out.push_str("=\"");
                out.push_str(&svg_escape(val));
                out.push('"');
            }
        }
    }

    pub fn add(&mut self, name: &str, attrs: &[(&str, Option<String>)]) {
        self.body.push('<');
        self.body.push_str(name);
        Self::write_attrs(&mut self.body, attrs);
        self.body.push_str("/>");
    }

    pub fn open(&mut self, name: &str, attrs: &[(&str, Option<String>)]) {
        self.body.push('<');
        self.body.push_str(name);
        Self::write_attrs(&mut self.body, attrs);
        self.body.push('>');
    }

    pub fn close(&mut self, name: &str) {
        self.body.push_str("</");
        self.body.push_str(name);
        self.body.push('>');
    }

    #[allow(clippy::too_many_arguments)]
    pub fn rect(
        &mut self,
        r: EmMermaidRect,
        rx: f64,
        fill: &str,
        stroke: Option<&str>,
        stroke_width: Option<f64>,
        dash: Option<&str>,
        fill_opacity: Option<f64>,
    ) {
        self.add(
            "rect",
            &[
                ("x", Some(svg_num(r.x))),
                ("y", Some(svg_num(r.y))),
                ("width", Some(svg_num(r.width))),
                ("height", Some(svg_num(r.height))),
                ("rx", (rx > 0.0).then(|| svg_num(rx))),
                ("fill", Some(fill.to_string())),
                ("fill-opacity", fill_opacity.map(svg_num)),
                ("stroke", stroke.map(ToOwned::to_owned)),
                ("stroke-width", stroke_width.map(svg_num)),
                ("stroke-dasharray", dash.map(ToOwned::to_owned)),
            ],
        );
    }

    pub fn line(
        &mut self,
        a: EmMermaidPoint,
        b: EmMermaidPoint,
        stroke: &str,
        width: f64,
        dash: Option<&str>,
    ) {
        self.add(
            "line",
            &[
                ("x1", Some(svg_num(a.x))),
                ("y1", Some(svg_num(a.y))),
                ("x2", Some(svg_num(b.x))),
                ("y2", Some(svg_num(b.y))),
                ("stroke", Some(stroke.to_string())),
                ("stroke-width", Some(svg_num(width))),
                ("stroke-dasharray", dash.map(ToOwned::to_owned)),
            ],
        );
    }

    pub fn polygon(
        &mut self,
        pts: &[EmMermaidPoint],
        fill: &str,
        stroke: Option<&str>,
        stroke_width: Option<f64>,
        dash: Option<&str>,
    ) {
        let points = pts
            .iter()
            .map(|p| format!("{},{}", svg_num(p.x), svg_num(p.y)))
            .collect::<Vec<_>>()
            .join(" ");
        self.add(
            "polygon",
            &[
                ("points", Some(points)),
                ("fill", Some(fill.to_string())),
                ("stroke", stroke.map(ToOwned::to_owned)),
                ("stroke-width", stroke_width.map(svg_num)),
                ("stroke-dasharray", dash.map(ToOwned::to_owned)),
                ("stroke-linejoin", stroke.map(|_| "round".to_string())),
            ],
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn path(
        &mut self,
        d: &str,
        fill: &str,
        stroke: Option<&str>,
        stroke_width: Option<f64>,
        dash: Option<&str>,
        start: Option<String>,
        end: Option<String>,
    ) {
        self.add(
            "path",
            &[
                ("d", Some(d.to_string())),
                ("fill", Some(fill.to_string())),
                ("stroke", stroke.map(ToOwned::to_owned)),
                ("stroke-width", stroke_width.map(svg_num)),
                ("stroke-dasharray", dash.map(ToOwned::to_owned)),
                ("stroke-linejoin", stroke.map(|_| "round".to_string())),
                ("marker-start", start),
                ("marker-end", end),
            ],
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn text(
        &mut self,
        s: &str,
        x: f64,
        y: f64,
        anchor: &str,
        size: f64,
        bold: bool,
        italic: bool,
        underline: bool,
        fill: Option<&str>,
    ) {
        let t = collapse(s);
        if t.is_empty() {
            return;
        }
        self.texts.push(t.clone());
        let fill_color = fill.unwrap_or(&self.theme.text).to_string();
        let mut tag = String::from("<text");
        Self::write_attrs(
            &mut tag,
            &[
                ("x", Some(svg_num(x))),
                ("y", Some(svg_num(y))),
                ("text-anchor", Some(anchor.to_string())),
                ("dominant-baseline", Some("central".to_string())),
                ("fill", Some(fill_color)),
                ("font-size", (size != FONT_SIZE).then(|| svg_num(size))),
                ("font-weight", bold.then(|| "bold".to_string())),
                ("font-style", italic.then(|| "italic".to_string())),
                (
                    "text-decoration",
                    underline.then(|| "underline".to_string()),
                ),
            ],
        );
        tag.push('>');
        tag.push_str(&svg_escape(&t));
        tag.push_str("</text>");
        self.body.push_str(&tag);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn lines(
        &mut self,
        lines: &[String],
        x: f64,
        top: f64,
        anchor: &str,
        size: f64,
        bold: bool,
        fill: Option<&str>,
    ) {
        let lh = line_height(size);
        for (i, l) in lines.iter().enumerate() {
            self.text(
                l,
                x,
                top + lh * (i as f64 + 0.5),
                anchor,
                size,
                bold,
                false,
                false,
                fill,
            );
        }
    }

    pub fn marker(&mut self, kind: MermaidMarker, color: &str) -> String {
        let key = format!("{}|{color}", kind.raw_value());
        if let Some(id) = self.markers.get(&key) {
            return format!("url(#{id})");
        }
        let id = format!("m{}", self.markers.len() + 1);
        self.markers.insert(key, id.clone());
        let bg = svg_escape(&self.theme.background);
        let c = svg_escape(color);
        let (w, h, ref_x, ref_y, content) = match kind {
            MermaidMarker::Arrow => (
                10.0,
                10.0,
                10.0,
                5.0,
                format!("<path d=\"M0,0 L10,5 L0,10 Z\" fill=\"{c}\"/>"),
            ),
            MermaidMarker::OpenArrow => (
                11.0,
                12.0,
                10.0,
                6.0,
                format!(
                    "<path d=\"M1,1 L10,6 L1,11\" fill=\"none\" stroke=\"{c}\" stroke-width=\"1.5\" stroke-linejoin=\"round\"/>"
                ),
            ),
            MermaidMarker::Circle => (
                10.0,
                10.0,
                9.0,
                5.0,
                format!(
                    "<circle cx=\"5\" cy=\"5\" r=\"4\" fill=\"{bg}\" stroke=\"{c}\" stroke-width=\"1.5\"/>"
                ),
            ),
            MermaidMarker::Cross => (
                10.0,
                10.0,
                9.0,
                5.0,
                format!("<path d=\"M1,1 L9,9 M9,1 L1,9\" stroke=\"{c}\" stroke-width=\"2\"/>"),
            ),
            MermaidMarker::Triangle => (
                18.0,
                18.0,
                17.0,
                9.0,
                format!(
                    "<path d=\"M1,1 L17,9 L1,17 Z\" fill=\"{bg}\" stroke=\"{c}\" stroke-width=\"1.5\" stroke-linejoin=\"round\"/>"
                ),
            ),
            MermaidMarker::DiamondFilled => (
                20.0,
                14.0,
                19.0,
                7.0,
                format!(
                    "<path d=\"M1,7 L10,1 L19,7 L10,13 Z\" fill=\"{c}\" stroke=\"{c}\" stroke-width=\"1\"/>"
                ),
            ),
            MermaidMarker::DiamondHollow => (
                20.0,
                14.0,
                19.0,
                7.0,
                format!(
                    "<path d=\"M1,7 L10,1 L19,7 L10,13 Z\" fill=\"{bg}\" stroke=\"{c}\" stroke-width=\"1.5\" stroke-linejoin=\"round\"/>"
                ),
            ),
            MermaidMarker::ErOne => (
                22.0,
                18.0,
                22.0,
                9.0,
                format!(
                    "<path d=\"M13,2 L13,16 M18,2 L18,16\" stroke=\"{c}\" stroke-width=\"1.5\"/>"
                ),
            ),
            MermaidMarker::ErZeroOne => (
                22.0,
                18.0,
                22.0,
                9.0,
                format!(
                    "<path d=\"M18,2 L18,16\" stroke=\"{c}\" stroke-width=\"1.5\"/><circle cx=\"9\" cy=\"9\" r=\"4\" fill=\"{bg}\" stroke=\"{c}\" stroke-width=\"1.5\"/>"
                ),
            ),
            MermaidMarker::ErOneMany => (
                22.0,
                18.0,
                22.0,
                9.0,
                format!(
                    "<path d=\"M12,9 L22,2 M12,9 L22,16 M7,2 L7,16\" stroke=\"{c}\" stroke-width=\"1.5\" fill=\"none\"/>"
                ),
            ),
            MermaidMarker::ErZeroMany => (
                22.0,
                18.0,
                22.0,
                9.0,
                format!(
                    "<path d=\"M12,9 L22,2 M12,9 L22,16\" stroke=\"{c}\" stroke-width=\"1.5\" fill=\"none\"/><circle cx=\"6\" cy=\"9\" r=\"4\" fill=\"{bg}\" stroke=\"{c}\" stroke-width=\"1.5\"/>"
                ),
            ),
        };
        self.defs.push_str(&format!(
            "<marker id=\"{id}\" markerWidth=\"{}\" markerHeight=\"{}\" refX=\"{}\" refY=\"{}\" markerUnits=\"userSpaceOnUse\" orient=\"auto-start-reverse\">{content}</marker>",
            svg_num(w),
            svg_num(h),
            svg_num(ref_x),
            svg_num(ref_y)
        ));
        format!("url(#{id})")
    }

    pub fn begin_diagram(
        &mut self,
        content: EmMermaidSize,
        title: Option<&str>,
        margin: f64,
    ) -> EmMermaidSize {
        let title_size = 16.0;
        let title_height = if title.is_some() {
            line_height(title_size) + 10.0
        } else {
            0.0
        };
        let title_width = title
            .map(|t| text_width(t, title_size, true, false))
            .unwrap_or(0.0);
        let width = content.width.max(title_width) + margin * 2.0;
        let height = content.height + title_height + margin * 2.0;
        if let Some(t) = title {
            self.text(
                t,
                width / 2.0,
                margin + line_height(title_size) / 2.0,
                "middle",
                title_size,
                true,
                false,
                false,
                None,
            );
        }
        let dx = margin + (width - margin * 2.0 - content.width) / 2.0;
        self.open(
            "g",
            &[(
                "transform",
                Some(format!(
                    "translate({} {})",
                    svg_num(dx),
                    svg_num(margin + title_height)
                )),
            )],
        );
        EmMermaidSize { width, height }
    }

    pub fn end_diagram(&mut self) {
        self.close("g");
    }

    pub fn edge(
        &mut self,
        pts: &[EmMermaidPoint],
        stroke: &str,
        width: f64,
        dash: Option<&str>,
        start: Option<MermaidMarker>,
        end: Option<MermaidMarker>,
    ) {
        if pts.len() < 2 {
            return;
        }
        let s = start.map(|m| self.marker(m, stroke));
        let e = end.map(|m| self.marker(m, stroke));
        let d = rounded_path(pts, 6.0);
        self.path(&d, "none", Some(stroke), Some(width), dash, s, e);
    }

    pub fn edge_label(
        &mut self,
        lines: &[String],
        rect: EmMermaidRect,
        color: Option<&str>,
        size: f64,
    ) {
        if lines.is_empty() {
            return;
        }
        let bg = self.theme.edge_label_background.clone();
        self.rect(rect, 3.0, &bg, None, None, None, None);
        let h = line_height(size) * lines.len() as f64;
        self.lines(
            lines,
            rect.mid_x(),
            rect.mid_y() - h / 2.0,
            "middle",
            size,
            false,
            color,
        );
    }

    pub fn document(&self, size: EmMermaidSize, title: Option<&str>) -> String {
        let w = svg_num(size.width.ceil());
        let h = svg_num(size.height.ceil());
        let mut s = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\" viewBox=\"0 0 {w} {h}\">"
        );
        if let Some(t) = title {
            s.push_str(&format!("<title>{}</title>", svg_escape(t)));
        }
        if !self.defs.is_empty() {
            s.push_str(&format!("<defs>{}</defs>", self.defs));
        }
        s.push_str(&format!(
            "<rect x=\"0\" y=\"0\" width=\"{w}\" height=\"{h}\" fill=\"{}\"/>",
            svg_escape(&self.theme.background)
        ));
        s.push_str(&format!(
            "<g font-family=\"{}\" font-size=\"{}\">{}</g></svg>",
            svg_escape(FONT_FAMILY),
            svg_num(FONT_SIZE),
            self.body
        ));
        s
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct MermaidStyle {
    pub fill: Option<String>,
    pub stroke: Option<String>,
    pub stroke_width: Option<f64>,
    pub dash: Option<String>,
    pub color: Option<String>,
    pub bold: bool,
}

impl MermaidStyle {
    pub fn parse_css(css: &str) -> Self {
        let mut s = Self::default();
        for decl in split_top_level(css, &[',', ';']) {
            let Some((k, v)) = decl.split_once(':') else {
                continue;
            };
            let key = k.trim().to_ascii_lowercase();
            let value = v.replace("!important", "").trim().to_string();
            match key.as_str() {
                "fill" | "background" | "background-color" => {
                    if is_valid_css_color(&value) {
                        s.fill = Some(value);
                    }
                }
                "stroke" | "border-color" => {
                    if is_valid_css_color(&value) {
                        s.stroke = Some(value);
                    }
                }
                "color" => {
                    if is_valid_css_color(&value) {
                        s.color = Some(value);
                    }
                }
                "stroke-width" => {
                    if let Ok(n) = value.replace("px", "").trim().parse::<f64>()
                        && (0.0..=20.0).contains(&n)
                    {
                        s.stroke_width = Some(n);
                    }
                }
                "stroke-dasharray" => {
                    let nums: Vec<f64> = value
                        .split([' ', ','])
                        .filter_map(|p| p.replace("px", "").trim().parse::<f64>().ok())
                        .collect();
                    if !nums.is_empty() {
                        s.dash = Some(nums.into_iter().map(svg_num).collect::<Vec<_>>().join(" "));
                    }
                }
                "font-weight" => {
                    s.bold = value == "bold" || value.parse::<i64>().unwrap_or(400) >= 600;
                }
                _ => {}
            }
        }
        s
    }

    pub fn merged_over(&self, base: &Self) -> Self {
        Self {
            fill: self.fill.clone().or_else(|| base.fill.clone()),
            stroke: self.stroke.clone().or_else(|| base.stroke.clone()),
            stroke_width: self.stroke_width.or(base.stroke_width),
            dash: self.dash.clone().or_else(|| base.dash.clone()),
            color: self.color.clone().or_else(|| base.color.clone()),
            bold: self.bold || base.bold,
        }
    }
}

fn is_valid_css_color(v: &str) -> bool {
    let t = v.trim();
    if let Some(hex) = t.strip_prefix('#') {
        return matches!(hex.len(), 3 | 4 | 6 | 8) && hex.chars().all(|c| c.is_ascii_hexdigit());
    }
    let lower = t.to_ascii_lowercase();
    if lower.starts_with("rgb(") || lower.starts_with("rgba(") {
        return lower.ends_with(')');
    }
    matches!(
        lower.as_str(),
        "black"
            | "white"
            | "red"
            | "green"
            | "blue"
            | "yellow"
            | "orange"
            | "purple"
            | "pink"
            | "gray"
            | "grey"
            | "cyan"
            | "magenta"
            | "brown"
            | "navy"
            | "teal"
            | "olive"
            | "maroon"
            | "silver"
            | "lime"
            | "aqua"
            | "fuchsia"
            | "transparent"
            | "none"
    )
}
