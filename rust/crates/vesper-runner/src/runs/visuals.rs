//! Port of `server/internal/runs/visuals.go`: the limits on a lesson's
//! visuals. Charts match `web/lib/chat-chart.ts`, which draws them; a step
//! count matches `MAX_STEPS` in `web/lib/chat-svg.ts`.
//!
//! [`LessonVisuals`] is the implementation of the
//! [`LessonVisualChecker`](super::learning_content::LessonVisualChecker)
//! stand-in that `learning_content` takes.
//!
//! Go's `encoding/json` matches object keys case-insensitively, reads a
//! missing or `null` field as its zero value and ignores whatever follows the
//! first JSON value; [`CheckLessonChart`](check_lesson_chart) keeps all three.

use std::sync::LazyLock;

use quick_xml::XmlVersion;
use quick_xml::events::{BytesStart, Event};
use quick_xml::reader::Reader;
use regex::Regex;
use serde_json::{Map, Value};
use vesper_harness::gocompat::go_quote;

use super::learning_content::LessonVisualChecker;

const VISUAL_MAX_SOURCE: usize = 20000;
/// The most captions a step-through diagram has.
pub const VISUAL_MAX_STEPS: usize = 12;
const CHART_MAX_SERIES: usize = 8;
const CHART_MAX_SCATTER: usize = 3;
const CHART_MAX_CATEGORIES: usize = 60;
const CHART_MAX_SERIES_POINT: usize = 500;

fn re(p: &str) -> Regex {
    // The patterns are literals that compile.
    #[allow(clippy::expect_used)]
    Regex::new(p).expect("visuals pattern")
}

// Go's RE2 `\s`, `\d` and `\b` are ASCII only; the classes are spelled out.
static VIZ_TOKEN_RE: LazyLock<Regex> =
    LazyLock::new(|| re(r"var\([\t\n\f\r ]*--viz-([a-z0-9-]+)[\t\n\f\r ]*\)"));
static VIZ_NAME_RE: LazyLock<Regex> =
    LazyLock::new(|| re(r"^(surface|panel|ink|muted|line|[1-8](-soft)?)$"));
static STEP_RE: LazyLock<Regex> = LazyLock::new(|| re(r"^([0-9]+)(?:-([0-9]+))?$"));
static HEX_COLOR_RE: LazyLock<Regex> = LazyLock::new(|| re(r"#[0-9a-fA-F]{3,8}(?-u:\b)"));
/// Refs within the document start with #; anything else would reach outside it.
static EXTERNAL_URL_RE: LazyLock<Regex> =
    LazyLock::new(|| re(r#"(?i)url\([\t\n\f\r ]*['"]?[^#'"\t\n\f\r ]"#));

/// Color attributes take a color, so they must use the palette for dark mode
/// to work.
const COLOR_ATTRS: [&str; 6] = [
    "fill",
    "stroke",
    "color",
    "stop-color",
    "flood-color",
    "lighting-color",
];

const BANNED_SVG_ELEMENTS: [&str; 9] = [
    "script",
    "foreignobject",
    "iframe",
    "image",
    "a",
    "animate",
    "animatetransform",
    "animatemotion",
    "set",
];

/// Checks lessons' diagrams and charts with [`check_lesson_diagram`] and
/// [`check_lesson_chart`].
#[derive(Clone, Copy, Debug, Default)]
pub struct LessonVisuals;

impl LessonVisualChecker for LessonVisuals {
    fn check_diagram(&self, source: &str, steps: usize) -> Result<(), String> {
        check_lesson_diagram(source, steps)
    }

    fn check_chart(&self, source: &str) -> Result<(), String> {
        check_lesson_chart(source)
    }
}

/// An element's attributes as `(local name, value)`.
fn attributes(e: &BytesStart<'_>) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    // Go's decoder doesn't refuse a repeated attribute.
    for a in e.attributes().with_checks(false) {
        let a = a.map_err(|err| not_well_formed(&err))?;
        let value = a
            .normalized_value(XmlVersion::Implicit1_0)
            .map_err(|err| not_well_formed(&err))?
            .into_owned();
        out.push((a.key.local_name().as_ref().to_owned(), value));
    }
    Ok(out)
}

fn not_well_formed(e: &dyn std::fmt::Display) -> String {
    format!("the SVG isn't well-formed: {e}")
}

const TEXT_OUTSIDE_ROOT: &str = "the SVG has text outside its root element";

/// Refuses an SVG that wouldn't draw well in every theme, or that isn't
/// self-contained. Lessons show diagrams through `<img>`, so this is about
/// quality and limits: nothing inside could run anyway. `steps` is the number
/// of captions, 0 for a static diagram.
pub fn check_lesson_diagram(source: &str, steps: usize) -> Result<(), String> {
    if source.len() > VISUAL_MAX_SOURCE {
        return Err(format!(
            "the SVG is over {VISUAL_MAX_SOURCE} characters: simplify it"
        ));
    }
    for m in VIZ_TOKEN_RE.captures_iter(source) {
        if !VIZ_NAME_RE.is_match(&m[1]) {
            return Err(format!("there's no palette color --viz-{}", &m[1]));
        }
    }
    if EXTERNAL_URL_RE.is_match(source) || source.to_lowercase().contains("@import") {
        return Err("the SVG can only refer to things inside itself".into());
    }
    let mut reader = Reader::from_str(source);
    let cfg = reader.config_mut();
    cfg.check_end_names = true;
    cfg.allow_unmatched_ends = false;
    cfg.allow_dangling_amp = false;
    cfg.check_comments = true;

    let (mut depth, mut roots, mut stepped) = (0usize, 0usize, 0usize);
    loop {
        match reader.read_event().map_err(|e| not_well_formed(&e))? {
            Event::Eof => break,
            Event::Decl(d) => {
                // Go refuses a declared encoding other than UTF-8 (it has no
                // charset reader).
                if let Some(Ok(enc)) = d.encoding()
                    && !enc.eq_ignore_ascii_case("utf-8")
                {
                    return Err(not_well_formed(&format!(
                        "xml: encoding {} declared but Decoder.CharsetReader is nil",
                        go_quote(&enc)
                    )));
                }
            }
            Event::End(_) => depth = depth.saturating_sub(1),
            Event::Text(t) => {
                if depth == 0 && !t.as_ref().trim().is_empty() {
                    return Err(TEXT_OUTSIDE_ROOT.into());
                }
            }
            Event::CData(t) => {
                if depth == 0 && !t.as_ref().trim().is_empty() {
                    return Err(TEXT_OUTSIDE_ROOT.into());
                }
            }
            Event::GeneralRef(r) => {
                // Only character references and the five predefined entities
                // expand, as with Go's strict decoder and no Entity map.
                let ch = r.resolve_char_ref().map_err(|e| not_well_formed(&e))?;
                let name = r.as_ref().to_owned();
                let whitespace = match ch {
                    Some(c) => c.is_whitespace(),
                    None if ["lt", "gt", "amp", "apos", "quot"].contains(&name.as_str()) => false,
                    None => {
                        return Err(not_well_formed(&format!(
                            "invalid character entity &{name};"
                        )));
                    }
                };
                if depth == 0 && !whitespace {
                    return Err(TEXT_OUTSIDE_ROOT.into());
                }
            }
            Event::Start(e) => {
                stepped += start_element(&e, depth, &mut roots, steps)?;
                depth += 1;
            }
            // An empty element is a start and an end at once.
            Event::Empty(e) => stepped += start_element(&e, depth, &mut roots, steps)?,
            Event::Comment(_) | Event::PI(_) | Event::DocType(_) => {}
        }
    }
    if depth != 0 {
        // Go's wording, with the line the input ends on.
        let line = source.matches('\n').count() + 1;
        return Err(not_well_formed(&format!(
            "XML syntax error on line {line}: unexpected EOF"
        )));
    }
    if roots == 0 {
        return Err("give exactly one <svg> root element".into());
    }
    if steps > 0 && stepped == 0 {
        return Err("a step-through needs data-step on the elements each step reveals".into());
    }
    Ok(())
}

/// Checks one start (or empty) element, returning how many `data-step`
/// attributes it had.
fn start_element(
    e: &BytesStart<'_>,
    depth: usize,
    roots: &mut usize,
    steps: usize,
) -> Result<usize, String> {
    let attrs = attributes(e)?;
    let local = e.local_name().as_ref().to_owned();
    let name = local.to_lowercase();
    if depth == 0 {
        *roots += 1;
        if name != "svg" || *roots > 1 {
            return Err("give exactly one <svg> root element".into());
        }
        if !attrs.iter().any(|(n, _)| n == "viewBox") {
            return Err("the <svg> needs a viewBox".into());
        }
    }
    if BANNED_SVG_ELEMENTS.contains(&name.as_str()) {
        return Err(format!("<{local}> isn't allowed in a diagram"));
    }
    if name == "style" {
        return Err("<style> isn't allowed: use presentation attributes".into());
    }
    check_svg_attrs(&attrs, steps)
}

/// Returns how many `data-step` attributes the element had.
fn check_svg_attrs(attrs: &[(String, String)], steps: usize) -> Result<usize, String> {
    let mut marked = 0;
    for (raw, value) in attrs {
        let name = raw.to_lowercase();
        let v = value.trim();
        if name.starts_with("on") {
            return Err(format!("event handlers like {raw} aren't allowed"));
        } else if name == "href" && !v.starts_with('#') {
            return Err("the SVG can only refer to things inside itself".into());
        } else if COLOR_ATTRS.contains(&name.as_str()) {
            if v != "none"
                && v != "transparent"
                && v != "currentColor"
                && !v.starts_with("url(#")
                && !VIZ_TOKEN_RE.is_match(v)
            {
                return Err(format!(
                    "{raw}={}: use a var(--viz-*) palette color so the diagram follows the theme",
                    go_quote(v)
                ));
            }
        } else if name == "style" && HEX_COLOR_RE.is_match(v) {
            return Err(
                "a style attribute uses a fixed color: use a var(--viz-*) palette color".into(),
            );
        } else if name == "data-step" {
            check_step(v, steps)?;
            marked += 1;
        }
    }
    Ok(marked)
}

fn check_step(v: &str, steps: usize) -> Result<(), String> {
    if steps == 0 {
        return Err("data-step needs a steps list: add one caption per step, or remove it".into());
    }
    let Some(m) = STEP_RE.captures(v) else {
        return Err(format!(
            "data-step {}: write a step like 2, or a range like 2-3",
            go_quote(v)
        ));
    };
    // Go ignores the Atoi error: a number too big for an int reads as 0 and
    // fails the range check below all the same.
    let from: usize = m[1].parse().unwrap_or(0);
    let to: usize = match m.get(2) {
        Some(t) => t.as_str().parse().unwrap_or(0),
        None => from,
    };
    if from < 1 || to < from || to > steps || from > steps {
        return Err(format!(
            "data-step {} is outside steps 1 to {steps}",
            go_quote(v)
        ));
    }
    Ok(())
}

/// What a chart spec holds that the checks look at.
#[derive(Default)]
struct Chart {
    kind: String,
    categories: usize,
    series: Vec<ChartSeries>,
}

#[derive(Default)]
struct ChartSeries {
    name: String,
    values: Vec<Option<f64>>,
    points: usize,
}

fn type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn mismatch(v: &Value, field: &str, want: &str) -> String {
    format!(
        "json: cannot unmarshal {} into Go struct field {field} of type {want}",
        type_name(v)
    )
}

/// The value of the field named `name` (Go matches keys case-insensitively),
/// refusing a key none of `known` matches (`DisallowUnknownFields`).
fn fields<'a>(
    obj: &'a Map<String, Value>,
    known: &[&'static str],
) -> Result<Vec<Option<&'a Value>>, String> {
    let mut out: Vec<Option<&Value>> = vec![None; known.len()];
    for (k, v) in obj {
        let lk = k.to_lowercase();
        match known.iter().position(|n| n.to_lowercase() == lk) {
            Some(i) => out[i] = Some(v),
            None => return Err(format!("json: unknown field {}", go_quote(k))),
        }
    }
    Ok(out)
}

fn object<'a>(v: &'a Value, field: &str) -> Result<Option<&'a Map<String, Value>>, String> {
    match v {
        Value::Null => Ok(None),
        Value::Object(m) => Ok(Some(m)),
        _ => Err(mismatch(v, field, "struct")),
    }
}

fn string(v: Option<&Value>, field: &str) -> Result<String, String> {
    match v {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(s)) => Ok(s.clone()),
        Some(o) => Err(mismatch(o, field, "string")),
    }
}

fn array<'a>(v: Option<&'a Value>, field: &str) -> Result<&'a [Value], String> {
    match v {
        None | Some(Value::Null) => Ok(&[]),
        Some(Value::Array(a)) => Ok(a),
        Some(o) => Err(mismatch(o, field, "slice")),
    }
}

fn number(v: &Value, field: &str) -> Result<Option<f64>, String> {
    match v {
        Value::Null => Ok(None),
        Value::Number(n) => Ok(n.as_f64()),
        o => Err(mismatch(o, field, "float64")),
    }
}

/// Decodes a chart spec the way Go's `json.Decoder` with
/// `DisallowUnknownFields` fills the spec struct.
fn decode_chart(source: &str) -> Result<Chart, String> {
    // The decoder reads one value and ignores whatever follows it.
    let value = match serde_json::Deserializer::from_str(source)
        .into_iter::<Value>()
        .next()
    {
        None => return Err("EOF".into()),
        Some(Err(e)) => return Err(e.to_string()),
        Some(Ok(v)) => v,
    };
    let mut chart = Chart::default();
    let Some(top) = object(&value, "Chart")? else {
        return Ok(chart);
    };
    let f = fields(
        top,
        &[
            "type",
            "title",
            "subtitle",
            "categories",
            "x",
            "y",
            "series",
        ],
    )?;
    chart.kind = string(f[0], "Type")?;
    string(f[1], "Title")?;
    string(f[2], "Subtitle")?;
    for c in array(f[3], "Categories")? {
        string(Some(c), "Categories")?;
        chart.categories += 1;
    }
    if let Some(x) = f[4]
        && let Some(o) = object(x, "X")?
    {
        let xf = fields(o, &["label"])?;
        string(xf[0], "X.Label")?;
    }
    if let Some(y) = f[5]
        && let Some(o) = object(y, "Y")?
    {
        let yf = fields(o, &["label", "unit"])?;
        string(yf[0], "Y.Label")?;
        string(yf[1], "Y.Unit")?;
    }
    for s in array(f[6], "Series")? {
        let mut series = ChartSeries::default();
        if let Some(o) = object(s, "Series")? {
            let sf = fields(o, &["name", "values", "points"])?;
            series.name = string(sf[0], "Series.Name")?;
            for v in array(sf[1], "Series.Values")? {
                series.values.push(number(v, "Series.Values")?);
            }
            for p in array(sf[2], "Series.Points")? {
                // A point is [2]float64: extra numbers are dropped, missing
                // ones read as zero, but each must be a number.
                match p {
                    Value::Null => {}
                    Value::Array(a) => {
                        for n in a {
                            number(n, "Series.Points")?;
                        }
                    }
                    o => return Err(mismatch(o, "Series.Points", "[2]float64")),
                }
                series.points += 1;
            }
        }
        chart.series.push(series);
    }
    Ok(chart)
}

/// Refuses a chart spec the renderer couldn't draw. Numbers go through as
/// JSON, so NaN and Infinity can't get in.
pub fn check_lesson_chart(source: &str) -> Result<(), String> {
    if source.len() > VISUAL_MAX_SOURCE {
        return Err(format!(
            "the chart is over {VISUAL_MAX_SOURCE} characters: simplify it"
        ));
    }
    let c = decode_chart(source).map_err(|e| format!("the chart isn't a valid spec: {e}"))?;
    let mut max_series = CHART_MAX_SERIES;
    match c.kind.as_str() {
        "scatter" => max_series = CHART_MAX_SCATTER,
        "bar" | "line" => {
            if c.categories == 0 || c.categories > CHART_MAX_CATEGORIES {
                return Err(format!(
                    "a {} chart needs 1 to {CHART_MAX_CATEGORIES} categories",
                    c.kind
                ));
            }
        }
        _ => return Err("a chart's type must be bar, line or scatter".into()),
    }
    if c.series.is_empty() || c.series.len() > max_series {
        return Err(format!("a {} chart needs 1 to {max_series} series", c.kind));
    }
    for s in &c.series {
        if s.name.trim().is_empty() && c.series.len() > 1 {
            return Err("each series needs a name".into());
        }
        if c.kind == "scatter" {
            if s.points == 0 || s.points > CHART_MAX_SERIES_POINT {
                return Err(format!(
                    "series {} needs 1 to {CHART_MAX_SERIES_POINT} points",
                    go_quote(&s.name)
                ));
            }
            continue;
        }
        let numbers = s.values.iter().filter(|v| v.is_some()).count();
        if s.values.len() != c.categories || numbers == 0 {
            return Err(format!(
                "series {} needs one value per category",
                go_quote(&s.name)
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "visuals_tests.rs"]
mod tests;
