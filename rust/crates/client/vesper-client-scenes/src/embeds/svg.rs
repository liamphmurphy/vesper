//! Portable VizPalette and ChatSVG (namespace injection, data URLs, theming,
//! step-through fences, and intrinsic SVG sizing).

use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;

pub const EM_SVG_NAMESPACE: &str = "http://www.w3.org/2000/svg";
pub const EM_SVG_MAX_STEPS: i64 = 12;

#[derive(Debug, Clone, PartialEq, Eq, Hash, uniffi::Record)]
pub struct EmVizPalette {
    pub surface: String,
    pub panel: String,
    pub ink: String,
    pub muted: String,
    pub line: String,
    pub grid: String,
    pub series: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EmSvgStepsFence {
    pub svg: String,
    pub captions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EmSvgStepValue {
    pub value: String,
    pub from: i64,
    pub to: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct EmSvgSize {
    pub width: f64,
    pub height: f64,
}

static TITLE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)<title[^>]*>([^<]+)</title>").expect("valid regex"));
static VIZ_TOKEN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)var\(\s*--viz-([a-z0-9-]+)\s*\)").expect("valid regex"));
static THEMED_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)var\(\s*--viz-").expect("valid regex"));
static ROOT_OPEN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)<svg\b(?:[^>"']|"[^"]*"|'[^']*')*>"#).expect("valid regex"));
static XMLNS_ATTR_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\sxmlns\s*=").expect("valid regex"));
static STEP_ATTR_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)\bdata-step\s*=\s*["']([^"']*)["']"#).expect("valid regex"));
static STEP_VALUE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\d+)(?:-(\d+))?$").expect("valid regex"));
static CAPTION_NUM_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\d+[.)]\s*").expect("valid regex"));
static SERIES_SLOT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([1-8])(-soft)?$").expect("valid regex"));

#[uniffi::export]
pub fn em_viz_palette_light() -> EmVizPalette {
    EmVizPalette {
        surface: "#FFFFFF".into(),
        panel: "#F3F1F8".into(),
        ink: "#17151F".into(),
        muted: "#55526A".into(),
        line: "#B9B6C6".into(),
        grid: "#ECE9F3".into(),
        series: vec![
            "#2A78D6".into(),
            "#EB6834".into(),
            "#1BAF7A".into(),
            "#EDA100".into(),
            "#E87BA4".into(),
            "#008300".into(),
            "#6250D6".into(),
            "#E34948".into(),
        ],
    }
}

#[uniffi::export]
pub fn em_viz_palette_dark() -> EmVizPalette {
    EmVizPalette {
        surface: "#15141F".into(),
        panel: "#1F1D2C".into(),
        ink: "#EEEDF3".into(),
        muted: "#A4A1B3".into(),
        line: "#4A4658".into(),
        grid: "#26242F".into(),
        series: vec![
            "#3987E5".into(),
            "#D95926".into(),
            "#199E70".into(),
            "#C98500".into(),
            "#D55181".into(),
            "#008300".into(),
            "#9085E9".into(),
            "#E66767".into(),
        ],
    }
}

#[uniffi::export]
pub fn em_viz_palette_fingerprint(palette: EmVizPalette) -> String {
    let mut parts = vec![
        palette.surface,
        palette.panel,
        palette.ink,
        palette.muted,
        palette.line,
        palette.grid,
    ];
    parts.extend(palette.series);
    parts
        .into_iter()
        .map(|s| s.to_lowercase())
        .collect::<Vec<_>>()
        .join(",")
}

fn parse_hex_rgb(hex: &str) -> Option<(f64, f64, f64)> {
    let h = hex.trim().strip_prefix('#')?;
    let (r, g, b) = match h.len() {
        3 | 4 => {
            let r = u8::from_str_radix(&h[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&h[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&h[2..3], 16).ok()? * 17;
            (r, g, b)
        }
        6 | 8 => {
            let r = u8::from_str_radix(&h[0..2], 16).ok()?;
            let g = u8::from_str_radix(&h[2..4], 16).ok()?;
            let b = u8::from_str_radix(&h[4..6], 16).ok()?;
            (r, g, b)
        }
        _ => return None,
    };
    Some((r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0))
}

fn luminance(hex: &str) -> f64 {
    let prefix: String = hex.chars().take(7).collect();
    let Some((r, g, b)) = parse_hex_rgb(&prefix) else {
        return 0.0;
    };
    let lin = |n: f64| {
        if n <= 0.04045 {
            n / 12.92
        } else {
            ((n + 0.055) / 1.055).powf(2.4)
        }
    };
    lin(r) * 0.2126 + lin(g) * 0.7152 + lin(b) * 0.0722
}

#[uniffi::export]
pub fn em_viz_contrast(a: String, b: String) -> f64 {
    let x = luminance(&a);
    let y = luminance(&b);
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

#[uniffi::export]
pub fn em_viz_palette_is_dark(palette: EmVizPalette) -> bool {
    em_viz_contrast(palette.surface.clone(), "#ffffff".into())
        > em_viz_contrast(palette.surface, "#000000".into())
}

#[uniffi::export]
pub fn em_svg_document(source: String) -> String {
    let trimmed = source.trim();
    let Some(root) = ROOT_OPEN_RE.find(trimmed) else {
        return trimmed.to_string();
    };
    if XMLNS_ATTR_RE.is_match(root.as_str()) {
        return trimmed.to_string();
    }
    // Replace the leading `<svg` (4 bytes) inside the matched root tag.
    let start = root.start();
    let mut out = String::with_capacity(trimmed.len() + 36);
    out.push_str(&trimmed[..start]);
    out.push_str(&format!("<svg xmlns=\"{EM_SVG_NAMESPACE}\""));
    out.push_str(&trimmed[start + 4..]);
    out
}

#[uniffi::export]
pub fn em_svg_encode_uri_component(s: String) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.as_bytes() {
        let ok = b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            );
        if ok {
            out.push(*b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

#[uniffi::export]
pub fn em_svg_data_url(source: String) -> String {
    format!(
        "data:image/svg+xml;charset=utf-8,{}",
        em_svg_encode_uri_component(em_svg_document(source))
    )
}

#[uniffi::export]
pub fn em_svg_title(source: String) -> Option<String> {
    let caps = TITLE_RE.captures(&source)?;
    let t = caps.get(1)?.as_str().trim();
    if t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}

#[uniffi::export]
pub fn em_svg_is_themed(source: String) -> bool {
    THEMED_RE.is_match(&source)
}

fn viz_color(p: &EmVizPalette, name: &str) -> Option<String> {
    if let Some(caps) = SERIES_SLOT_RE.captures(name) {
        let slot: usize = caps.get(1)?.as_str().parse::<usize>().ok()? - 1;
        let base = p.series.get(slot)?;
        return if caps.get(2).is_some() {
            Some(format!("{base}26"))
        } else {
            Some(base.clone())
        };
    }
    match name {
        "surface" => Some(p.surface.clone()),
        "panel" => Some(p.panel.clone()),
        "ink" => Some(p.ink.clone()),
        "muted" => Some(p.muted.clone()),
        "line" => Some(p.line.clone()),
        _ => None,
    }
}

#[uniffi::export]
pub fn em_svg_theme(source: String, palette: EmVizPalette) -> String {
    let mut out = String::with_capacity(source.len());
    let mut last = 0usize;
    for caps in VIZ_TOKEN_RE.captures_iter(&source) {
        let m = caps.get(0).unwrap();
        out.push_str(&source[last..m.start()]);
        let name = caps.get(1).unwrap().as_str().to_ascii_lowercase();
        if let Some(color) = viz_color(&palette, &name) {
            out.push_str(&color);
        } else {
            out.push_str(m.as_str());
        }
        last = m.end();
    }
    out.push_str(&source[last..]);
    out
}

fn with_style(doc: &str, css: &str) -> String {
    let Some(root) = ROOT_OPEN_RE.find(doc) else {
        return doc.to_string();
    };
    if root.as_str().ends_with("/>") {
        return doc.to_string();
    }
    let at = root.end();
    format!("{}<style>{css}</style>{}", &doc[..at], &doc[at..])
}

#[uniffi::export]
pub fn em_svg_export(source: String, palette: EmVizPalette) -> String {
    if !em_svg_is_themed(source.clone()) {
        return em_svg_document(source);
    }
    let surface = palette.surface.clone();
    let themed = em_svg_document(em_svg_theme(source, palette));
    with_style(&themed, &format!(":root{{background:{surface}}}"))
}

#[uniffi::export]
pub fn em_svg_parse_steps_fence(code: String) -> EmSvgStepsFence {
    let lower = code.to_ascii_lowercase();
    let Some(idx) = lower.rfind("</svg>") else {
        return EmSvgStepsFence {
            svg: code,
            captions: Vec::new(),
        };
    };
    let end = idx + "</svg>".len();
    let svg = code[..end].to_string();
    let captions: Vec<String> = code[end..]
        .split('\n')
        .filter_map(|line| {
            let trimmed = line.trim();
            let caption = CAPTION_NUM_RE.replace(trimmed, "");
            if caption.is_empty() {
                None
            } else {
                Some(caption.into_owned())
            }
        })
        .collect();
    EmSvgStepsFence { svg, captions }
}

#[uniffi::export]
pub fn em_svg_step_values(source: String) -> Vec<EmSvgStepValue> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for caps in STEP_ATTR_RE.captures_iter(&source) {
        let value = caps.get(1).unwrap().as_str().trim().to_string();
        if !seen.insert(value.clone()) {
            continue;
        }
        let Some(v) = STEP_VALUE_RE.captures(&value) else {
            continue;
        };
        let Ok(from) = v.get(1).unwrap().as_str().parse::<i64>() else {
            continue;
        };
        let to = v.get(2).and_then(|m| m.as_str().parse::<i64>().ok());
        out.push(EmSvgStepValue { value, from, to });
    }
    out
}

#[uniffi::export]
pub fn em_svg_step_count(source: String, captions: Vec<String>) -> i64 {
    let max_step = em_svg_step_values(source)
        .into_iter()
        .map(|s| s.from)
        .max()
        .unwrap_or(0);
    let count = (captions.len() as i64).max(max_step).max(0);
    count.min(EM_SVG_MAX_STEPS)
}

#[uniffi::export]
pub fn em_svg_step_frame(source: String, step: i64) -> String {
    let hidden: Vec<String> = em_svg_step_values(source.clone())
        .into_iter()
        .filter(|s| step < s.from || s.to.is_some_and(|to| step > to))
        .map(|s| format!("[data-step=\"{}\"]", s.value))
        .collect();
    if hidden.is_empty() {
        source
    } else {
        with_style(&source, &format!("{}{{display:none}}", hidden.join(",")))
    }
}

fn svg_attribute(name: &str, tag: &str) -> Option<String> {
    let pattern = format!(r#"\s{name}\s*=\s*(?:"([^"]*)"|'([^']*)')"#);
    let re = Regex::new(&pattern).ok()?;
    let caps = re.captures(tag)?;
    caps.get(1)
        .or_else(|| caps.get(2))
        .map(|m| m.as_str().to_string())
}

fn parse_length(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    let num_str = if trimmed.len() >= 2 && trimmed[trimmed.len() - 2..].eq_ignore_ascii_case("px") {
        &trimmed[..trimmed.len() - 2]
    } else {
        trimmed
    };
    let v: f64 = num_str.parse().ok()?;
    if v.is_finite() && v > 0.0 {
        Some(v)
    } else {
        None
    }
}

#[uniffi::export]
pub fn em_svg_intrinsic_size(source: String, limit: f64) -> EmSvgSize {
    let mut width: Option<f64> = None;
    let mut height: Option<f64> = None;
    let mut vbox: Option<(f64, f64)> = None;

    if let Some(root) = ROOT_OPEN_RE.find(&source) {
        let tag = root.as_str();
        width = svg_attribute("width", tag).and_then(|s| parse_length(&s));
        height = svg_attribute("height", tag).and_then(|s| parse_length(&s));
        if let Some(vb) = svg_attribute("viewBox", tag) {
            let parts: Vec<f64> = vb
                .split([' ', ',', '\n', '\r', '\t'])
                .filter(|s| !s.is_empty())
                .filter_map(|s| s.parse::<f64>().ok())
                .collect();
            if parts.len() == 4 && parts[2] > 0.0 && parts[3] > 0.0 {
                vbox = Some((parts[2], parts[3]));
            }
        }
    }

    let (w, h) = match (width, height, vbox) {
        (Some(w), Some(h), _) => (w, h),
        (Some(w), None, Some((bw, bh))) => (w, w * bh / bw),
        (None, Some(h), Some((bw, bh))) => (h * bw / bh, h),
        (None, None, Some(b)) => b,
        (Some(w), None, None) => (w, 150.0),
        (None, Some(h), None) => (300.0, h),
        (None, None, None) => (300.0, 150.0),
    };
    let scale = (limit / w.max(h).max(1.0)).min(1.0);
    EmSvgSize {
        width: (w * scale).round().max(1.0),
        height: (h * scale).round().max(1.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_theming_export_and_data_url() {
        assert!(em_viz_palette_is_dark(em_viz_palette_dark()));
        assert!(!em_viz_palette_is_dark(em_viz_palette_light()));
        assert_eq!(
            em_svg_theme(
                r#"<rect fill="var(--viz-2-soft)" stroke="var( --viz-INK )" x="var(--viz-grid)"/>"#
                    .into(),
                em_viz_palette_dark()
            ),
            r##"<rect fill="#D9592626" stroke="#EEEDF3" x="var(--viz-grid)"/>"##
        );
        assert_eq!(
            em_svg_export(
                r#"<svg viewBox="0 0 1 1"><rect fill="var(--viz-panel)"/></svg>"#.into(),
                em_viz_palette_dark()
            ),
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1 1"><style>:root{background:#15141F}</style><rect fill="#1F1D2C"/></svg>"##
        );
        assert_eq!(
            em_svg_data_url(r#"<svg>é & "x" (a)*~!'</svg>"#.into()),
            "data:image/svg+xml;charset=utf-8,%3Csvg%20xmlns%3D%22http%3A%2F%2Fwww.w3.org%2F2000%2Fsvg%22%3E%C3%A9%20%26%20%22x%22%20(a)*~!'%3C%2Fsvg%3E"
        );
    }

    #[test]
    fn steps_and_intrinsic_size() {
        let fence = r#"<svg viewBox="0 0 10 10"><title> Build up </title><rect data-step="1"/><circle data-step="2-3"/><path data-step='3'/><g data-step="x"/></svg>
1. First
2) Second

Third"#;
        let parsed = em_svg_parse_steps_fence(fence.into());
        assert_eq!(parsed.captions, vec!["First", "Second", "Third"]);
        assert_eq!(em_svg_step_count(parsed.svg.clone(), parsed.captions), 3);
        assert_eq!(
            em_svg_step_frame(parsed.svg.clone(), 1),
            r#"<svg viewBox="0 0 10 10"><style>[data-step="2-3"],[data-step="3"]{display:none}</style><title> Build up </title><rect data-step="1"/><circle data-step="2-3"/><path data-step='3'/><g data-step="x"/></svg>"#
        );
        assert_eq!(em_svg_title(parsed.svg), Some("Build up".into()));
        assert_eq!(
            em_svg_intrinsic_size(r#"<svg width="340" viewBox="0,0,680,340"/>"#.into(), 4096.0),
            EmSvgSize {
                width: 340.0,
                height: 170.0
            }
        );
        assert_eq!(
            em_svg_intrinsic_size(r#"<svg viewBox="0 0 100000 1000"/>"#.into(), 4096.0),
            EmSvgSize {
                width: 4096.0,
                height: 41.0
            }
        );
    }
}
