//! Designs body schema (port of `server/internal/design/schema.go`):
//! validation, normalisation, and canonical JSON encoding.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Number, Value};
use vesper_core::error::AppError;

/// Schema version this module reads and writes.
pub const SCHEMA: u32 = 1;

/// Caps (ADR-designs §3.1).
pub const MAX_BODY: usize = 2 * 1024 * 1024;
pub const MAX_NODES: usize = 10_000;
pub const MAX_DEPTH: usize = 32;
pub const MAX_TEXT_CHARS: usize = 5_000;
pub const MAX_PAGES: usize = 50;
pub const MAX_LINKS: usize = 2_000;
pub const MAX_TOKEN_SETS: usize = 8;
pub const MAX_ASSETS: usize = 200;
pub const MAX_TOKENS: usize = 400;

pub(crate) static RE_NODE_ID: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^n_[a-z0-9_]{1,40}$").ok());
pub(crate) static RE_PAGE_ID: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^p_[a-z0-9_]{1,40}$").ok());
pub(crate) static RE_LINK_ID: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^k_[a-z0-9_]{1,40}$").ok());
pub(crate) static RE_ASSET_ID: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^a_[a-z0-9_]{1,40}$").ok());
pub(crate) static RE_KEY: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9-]{0,39}$").ok());
pub(crate) static RE_TOKEN_NAME: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9-]{0,63}$").ok());
pub(crate) static RE_COLOR: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^(#[0-9A-F]{6}([0-9A-F]{2})?|\$[a-z0-9][a-z0-9-]{0,63})$").ok());
pub(crate) static RE_HEX: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^#[0-9A-F]{6}([0-9A-F]{2})?$").ok());
pub(crate) static RE_ANY_HEX: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^#[0-9a-fA-F]{6}([0-9a-fA-F]{2})?$").ok());
pub(crate) static RE_DIMENSION: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^-?\d+(\.\d+)?px$").ok());
pub(crate) static RE_HASH: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^sha256:[0-9a-f]{64}$").ok());
pub(crate) static RE_DATE_TIME: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?(Z|[+-]\d{2}:\d{2})$").ok()
});
pub(crate) static RE_PRESET: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9-]{1,40}$").ok());
pub(crate) static RE_TICKET: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^[A-Z][A-Z0-9]{1,15}-[0-9]{1,7}$").ok());
pub(crate) static RE_PATH_REF: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^[^/\s][^\s]{0,299}$").ok());
pub(crate) static RE_PATH_D: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^[MLCQZmlcqz0-9eE.,\s-]+$").ok());

pub(crate) fn re_match(re: &LazyLock<Option<Regex>>, s: &str) -> bool {
    re.as_ref().is_some_and(|r| r.is_match(s))
}

/// Node types of schema 1.
pub const NODE_TYPES: &[&str] = &[
    "frame",
    "component",
    "group",
    "section",
    "shape",
    "path",
    "text",
    "image",
    "instance",
    "sticky",
    "connector",
];

/// Whether a node type may hold children.
pub fn is_container(node_type: &str) -> bool {
    matches!(node_type, "frame" | "component" | "group" | "section")
}

/// Shape presets (rect, roundRect, ellipse, and Slides presets).
pub const SHAPE_PRESETS: &[&str] = &[
    "rect",
    "roundRect",
    "ellipse",
    "triangle",
    "rtTriangle",
    "diamond",
    "pentagon",
    "hexagon",
    "octagon",
    "rightArrow",
    "leftArrow",
    "upArrow",
    "downArrow",
    "chevron",
    "homePlate",
    "wedgeRectCallout",
    "wedgeRoundRectCallout",
    "star5",
    "plus",
    "donut",
    "heart",
];

/// A parsed design body: generic JSON object so unknown fields are seen and refused.
pub type Doc = Map<String, Value>;

pub(crate) fn invalid(msg: impl Into<String>) -> AppError {
    AppError::invalid("body", msg)
}

/// Parses a design JSON body without validating it.
pub fn parse(body: &str) -> Result<Doc, AppError> {
    let mut stream = serde_json::Deserializer::from_str(body).into_iter::<Value>();
    let value = match stream.next() {
        Some(v) => v.map_err(|e| invalid(format!("isn't valid JSON: {e}")))?,
        None => return Err(invalid("isn't valid JSON: empty body")),
    };
    // Ensure there is no trailing data (Go's decoder.More check).
    let rest = body.get(stream.byte_offset()..).unwrap_or("").trim();
    if !rest.is_empty() {
        return Err(invalid("has data after the design"));
    }
    match value {
        Value::Object(m) => Ok(m),
        _ => Err(invalid("must be a JSON object")),
    }
}

/// Parses, normalises and validates a body and returns its canonical JSON.
pub fn normalize(body: &str) -> Result<String, AppError> {
    if body.len() > MAX_BODY {
        return Err(invalid(format!(
            "is {} KB; a design is at most {} KB",
            body.len() / 1024,
            MAX_BODY / 1024
        )));
    }
    let mut d = parse(body)?;
    finish(&mut d)
}

/// Normalises and validates a parsed design in place and encodes it.
pub fn finish(d: &mut Doc) -> Result<String, AppError> {
    if let Some(s) = d.get("schema").and_then(Value::as_f64)
        && s > f64::from(SCHEMA)
    {
        return Err(invalid(format!(
            "schema {s} is newer than this server knows ({SCHEMA})"
        )));
    }
    normalize_doc(d);
    validate(d)?;
    encode(d)
}

/// Encodes canonical JSON (sorted keys, no HTML escaping) and enforces `MAX_BODY`.
pub fn encode(d: &Doc) -> Result<String, AppError> {
    let out = serde_json::to_string(d).map_err(|e| invalid(format!("couldn't be encoded: {e}")))?;
    if out.len() > MAX_BODY {
        return Err(invalid(format!(
            "is {} KB; a design is at most {} KB",
            out.len() / 1024,
            MAX_BODY / 1024
        )));
    }
    Ok(out)
}

// ---- normalisation ----

/// Matches JavaScript's `Math.round(x*100)/100` so both sides agree.
pub(crate) fn round_f64(x: f64) -> f64 {
    let r = (x * 100.0 + 0.5).floor() / 100.0;
    if r == 0.0 { 0.0 } else { r }
}

pub(crate) fn json_number(f: f64) -> Value {
    let r = round_f64(f);
    if r.fract() == 0.0 && r >= (i64::MIN as f64) && r <= (i64::MAX as f64) {
        Value::from(r as i64)
    } else {
        Number::from_f64(r).map_or(Value::Null, Value::Number)
    }
}

fn round_all(v: &mut Value) {
    match v {
        Value::Number(n) => {
            if let Some(f) = n.as_f64() {
                *v = json_number(f);
            }
        }
        Value::Object(m) => {
            for x in m.values_mut() {
                round_all(x);
            }
        }
        Value::Array(a) => {
            for x in a.iter_mut() {
                round_all(x);
            }
        }
        _ => {}
    }
}

fn upper_hex_in_place(v: &mut Value) {
    if let Value::String(s) = v
        && re_match(&RE_ANY_HEX, s)
    {
        *s = s.to_uppercase();
    }
}

fn norm_paint(m: &mut Map<String, Value>, k: &str) {
    if let Some(p) = m.get_mut(k) {
        match p {
            Value::String(_) => upper_hex_in_place(p),
            Value::Object(pm) => {
                if let Some(Value::Array(stops)) = pm.get_mut("stops") {
                    for s in stops.iter_mut() {
                        upper_hex_in_place(s);
                    }
                }
            }
            _ => {}
        }
    }
}

fn drop_default_num(m: &mut Map<String, Value>, k: &str, def: f64) {
    if m.get(k).and_then(Value::as_f64) == Some(def) {
        m.remove(k);
    }
}

fn drop_default_bool(m: &mut Map<String, Value>, k: &str, def: bool) {
    if m.get(k).and_then(Value::as_bool) == Some(def) {
        m.remove(k);
    }
}

fn norm_paragraphs(ps: Option<&mut Value>) {
    let Some(Value::Array(list)) = ps else {
        return;
    };
    for p in list.iter_mut() {
        let Some(pm) = p.as_object_mut() else {
            continue;
        };
        drop_default_num(pm, "level", 0.0);
        drop_default_num(pm, "spaceBefore", 0.0);
        drop_default_num(pm, "lineSpacing", 1.0);
        if let Some(Value::Array(runs)) = pm.get_mut("runs") {
            for r in runs.iter_mut() {
                let Some(rm) = r.as_object_mut() else {
                    continue;
                };
                if let Some(b) = rm.get("bold").and_then(Value::as_bool) {
                    rm.remove("bold");
                    if b {
                        rm.insert("weight".into(), Value::from(700));
                    }
                }
                drop_default_num(rm, "weight", 400.0);
                for k in ["italic", "underline", "strike"] {
                    drop_default_bool(rm, k, false);
                }
                for k in ["color", "highlight"] {
                    if let Some(v) = rm.get_mut(k) {
                        upper_hex_in_place(v);
                    }
                }
            }
        }
    }
}

fn norm_node(v: &mut Value) {
    let Some(n) = v.as_object_mut() else {
        return;
    };
    drop_default_num(n, "rotation", 0.0);
    drop_default_num(n, "opacity", 1.0);
    drop_default_bool(n, "visible", true);
    drop_default_bool(n, "locked", false);
    drop_default_bool(n, "absolute", false);
    norm_paint(n, "fill");
    if let Some(s) = n.get_mut("stroke") {
        upper_hex_in_place(s);
    }
    norm_paragraphs(n.get_mut("paragraphs"));
    if let Some(Value::Object(tb)) = n.get_mut("text") {
        norm_paragraphs(tb.get_mut("paragraphs"));
    }
    if let Some(Value::Object(ov)) = n.get_mut("overrides") {
        for o in ov.values_mut() {
            if let Some(om) = o.as_object_mut() {
                norm_paint(om, "fill");
            }
        }
    }
    if let Some(Value::Array(cs)) = n.get_mut("children") {
        for c in cs.iter_mut() {
            norm_node(c);
        }
    }
}

pub(crate) fn normalize_doc(d: &mut Doc) {
    for v in d.values_mut() {
        round_all(v);
    }
    if let Some(Value::Array(pages)) = d.get_mut("pages") {
        for p in pages.iter_mut() {
            let Some(pm) = p.as_object_mut() else {
                continue;
            };
            if let Some(bg) = pm.get_mut("background") {
                upper_hex_in_place(bg);
            }
            if let Some(Value::Array(cs)) = pm.get_mut("children") {
                for c in cs.iter_mut() {
                    norm_node(c);
                }
            }
        }
    }
    if let Some(Value::Object(sets)) = d.get_mut("token_sets") {
        for s in sets.values_mut() {
            if let Some(modes) = s
                .as_object_mut()
                .and_then(|sm| sm.get_mut("modes"))
                .and_then(Value::as_object_mut)
            {
                for m in modes.values_mut() {
                    if let Some(toks) = m.as_object_mut() {
                        for t in toks.values_mut() {
                            if let Some(tm) = t.as_object_mut()
                                && tm.get("kind").and_then(Value::as_str) == Some("color")
                                && let Some(val) = tm.get_mut("value")
                            {
                                upper_hex_in_place(val);
                            }
                        }
                    }
                }
            }
        }
    }
}

// ---- structural checks ----

fn at(path: &str, msg: impl Into<String>) -> AppError {
    let p = if path.is_empty() { "design" } else { path };
    invalid(format!("{p}: {}", msg.into()))
}

fn join_path(path: &str, k: &str) -> String {
    if path.is_empty() {
        k.to_owned()
    } else {
        format!("{path}.{k}")
    }
}

fn check_str(
    v: &Value,
    path: &str,
    re: Option<&LazyLock<Option<Regex>>>,
    min: usize,
    max: usize,
) -> Result<(), AppError> {
    let Some(s) = v.as_str() else {
        return Err(at(path, "must be a string"));
    };
    let n = s.chars().count();
    if n < min || (max > 0 && n > max) {
        if min > 0 {
            return Err(at(path, format!("must be {min} to {max} characters")));
        }
        return Err(at(path, format!("must be at most {max} characters")));
    }
    if let Some(re) = re
        && !re_match(re, s)
    {
        return Err(at(path, format!("{s:?} isn't in the expected form")));
    }
    Ok(())
}

fn check_num(v: &Value, path: &str, min: f64, max: f64) -> Result<(), AppError> {
    let Some(f) = v.as_f64() else {
        return Err(at(path, "must be a number"));
    };
    if f < min || f > max {
        return Err(at(path, format!("must be between {min} and {max}")));
    }
    Ok(())
}

fn check_int(v: &Value, path: &str, min: f64, max: f64) -> Result<(), AppError> {
    let Some(f) = v.as_f64() else {
        return Err(at(path, "must be a whole number"));
    };
    if f != f.trunc() {
        return Err(at(path, "must be a whole number"));
    }
    if f < min || f > max {
        return Err(at(path, format!("must be between {min} and {max}")));
    }
    Ok(())
}

fn check_bool(v: &Value, path: &str) -> Result<(), AppError> {
    if !v.is_boolean() {
        return Err(at(path, "must be true or false"));
    }
    Ok(())
}

fn check_str_enum(v: &Value, path: &str, vals: &[&str]) -> Result<(), AppError> {
    if let Some(s) = v.as_str()
        && vals.contains(&s)
    {
        return Ok(());
    }
    Err(at(path, format!("must be one of {}", vals.join(", "))))
}

fn check_num_enum(v: &Value, path: &str, vals: &[f64]) -> Result<(), AppError> {
    if let Some(f) = v.as_f64()
        && vals.contains(&f)
    {
        return Ok(());
    }
    let parts: Vec<String> = vals.iter().map(|x| x.to_string()).collect();
    Err(at(path, format!("must be one of {}", parts.join(", "))))
}

fn check_arr<F>(
    v: &Value,
    path: &str,
    min: usize,
    max: Option<usize>,
    mut item: F,
) -> Result<(), AppError>
where
    F: FnMut(&Value, &str) -> Result<(), AppError>,
{
    let Some(a) = v.as_array() else {
        return Err(at(path, "must be a list"));
    };
    if a.len() < min || max.is_some_and(|mx| a.len() > mx) {
        return match max {
            None => Err(at(path, format!("must have at least {min} items"))),
            Some(mx) => Err(at(path, format!("must have {min} to {mx} items"))),
        };
    }
    for (i, x) in a.iter().enumerate() {
        item(x, &format!("{path}[{i}]"))?;
    }
    Ok(())
}

fn check_unique_strings<F>(v: &Value, path: &str, max: usize, item: F) -> Result<(), AppError>
where
    F: FnMut(&Value, &str) -> Result<(), AppError>,
{
    check_arr(v, path, 0, Some(max), item)?;
    if let Some(a) = v.as_array() {
        let mut seen = HashSet::new();
        for x in a {
            if let Some(s) = x.as_str()
                && !seen.insert(s)
            {
                return Err(at(path, format!("lists {s} twice")));
            }
        }
    }
    Ok(())
}

fn check_map_of<F>(
    v: &Value,
    path: &str,
    key_re: &LazyLock<Option<Regex>>,
    max: usize,
    mut val: F,
) -> Result<(), AppError>
where
    F: FnMut(&Value, &str) -> Result<(), AppError>,
{
    let Some(m) = v.as_object() else {
        return Err(at(path, "must be an object"));
    };
    if m.len() > max {
        return Err(at(path, format!("has {} entries; at most {max}", m.len())));
    }
    let mut keys: Vec<&String> = m.keys().collect();
    keys.sort();
    for k in keys {
        if !re_match(key_re, k) {
            return Err(at(path, format!("{k:?} isn't a valid key")));
        }
        if let Some(x) = m.get(k) {
            val(x, &join_path(path, k))?;
        }
    }
    Ok(())
}

fn check_required(m: &Map<String, Value>, path: &str, required: &[&str]) -> Result<(), AppError> {
    for &k in required {
        if !m.contains_key(k) {
            return Err(at(path, format!("{k} is required")));
        }
    }
    Ok(())
}

fn check_color(v: &Value, path: &str) -> Result<(), AppError> {
    check_str(v, path, Some(&RE_COLOR), 0, 0)
}

fn check_paint(v: &Value, path: &str) -> Result<(), AppError> {
    if v.is_string() {
        return check_color(v, path);
    }
    let Some(m) = v.as_object() else {
        return Err(at(path, "must be an object"));
    };
    check_required(m, path, &["angle", "stops"])?;
    for (k, x) in m {
        let p = join_path(path, k);
        match k.as_str() {
            "angle" => check_num(x, &p, 0.0, 360.0)?,
            "stops" => check_arr(x, &p, 2, Some(2), check_color)?,
            _ => return Err(at(path, format!("unknown field {k}"))),
        }
    }
    Ok(())
}

fn check_mode(v: &Value, path: &str) -> Result<(), AppError> {
    check_str_enum(v, path, &["dark", "light"])
}

fn check_dash(v: &Value, path: &str) -> Result<(), AppError> {
    check_str_enum(v, path, &["solid", "dash", "dot", "dashDot", "longDash"])
}

fn check_token(v: &Value, path: &str) -> Result<(), AppError> {
    let Some(m) = v.as_object() else {
        return Err(at(path, "must be an object"));
    };
    match m.get("kind").and_then(Value::as_str) {
        Some("color") => {
            check_required(m, path, &["kind", "value"])?;
            for (k, x) in m {
                let p = join_path(path, k);
                match k.as_str() {
                    "kind" => {}
                    "value" => check_str(x, &p, Some(&RE_HEX), 0, 0)?,
                    _ => return Err(at(path, format!("unknown field {k}"))),
                }
            }
            Ok(())
        }
        Some("dimension") => {
            check_required(m, path, &["kind", "value"])?;
            for (k, x) in m {
                let p = join_path(path, k);
                match k.as_str() {
                    "kind" => {}
                    "value" => check_str(x, &p, Some(&RE_DIMENSION), 0, 0)?,
                    _ => return Err(at(path, format!("unknown field {k}"))),
                }
            }
            Ok(())
        }
        _ => Err(at(path, "kind must be color or dimension")),
    }
}

fn check_tokens_map(v: &Value, path: &str) -> Result<(), AppError> {
    check_map_of(v, path, &RE_TOKEN_NAME, MAX_TOKENS, check_token)
}

fn check_token_set(v: &Value, path: &str) -> Result<(), AppError> {
    let Some(m) = v.as_object() else {
        return Err(at(path, "must be an object"));
    };
    check_required(m, path, &["name", "modes"])?;
    for (k, x) in m {
        let p = join_path(path, k);
        match k.as_str() {
            "name" => check_str(x, &p, None, 1, 80)?,
            "source" => {
                if !x.is_null() {
                    check_str(x, &p, None, 0, 200)?;
                }
            }
            "modes" => {
                let Some(mm) = x.as_object() else {
                    return Err(at(&p, "must be an object"));
                };
                check_required(mm, &p, &["dark"])?;
                for (mk, mx) in mm {
                    let mp = join_path(&p, mk);
                    match mk.as_str() {
                        "dark" | "light" => check_tokens_map(mx, &mp)?,
                        _ => return Err(at(&p, format!("unknown field {mk}"))),
                    }
                }
            }
            _ => return Err(at(path, format!("unknown field {k}"))),
        }
    }
    Ok(())
}

fn check_asset(v: &Value, path: &str) -> Result<(), AppError> {
    let Some(m) = v.as_object() else {
        return Err(at(path, "must be an object"));
    };
    check_required(m, path, &["mime", "w", "h"])?;
    for (k, x) in m {
        let p = join_path(path, k);
        match k.as_str() {
            "mime" => check_str_enum(x, &p, &["image/png", "image/jpeg"])?,
            "w" | "h" => check_int(x, &p, 1.0, 8192.0)?,
            "alt" => check_str(x, &p, None, 0, 500)?,
            "file" => check_str(x, &p, None, 0, 0)?,
            _ => return Err(at(path, format!("unknown field {k}"))),
        }
    }
    Ok(())
}

fn check_link(v: &Value, path: &str) -> Result<(), AppError> {
    let Some(m) = v.as_object() else {
        return Err(at(path, "must be an object"));
    };
    check_required(m, path, &["id", "from", "to", "trigger", "transition"])?;
    for (k, x) in m {
        let p = join_path(path, k);
        match k.as_str() {
            "id" => check_str(x, &p, Some(&RE_LINK_ID), 0, 0)?,
            "from" | "to" => check_str(x, &p, Some(&RE_NODE_ID), 0, 0)?,
            "trigger" => check_str_enum(x, &p, &["click", "hover", "after-delay"])?,
            "delay_ms" => check_int(x, &p, 0.0, 60_000.0)?,
            "transition" => check_str_enum(
                x,
                &p,
                &[
                    "instant",
                    "dissolve",
                    "slide-left",
                    "slide-right",
                    "slide-up",
                    "slide-down",
                    "smart-animate",
                ],
            )?,
            "duration_ms" => check_int(x, &p, 0.0, 5_000.0)?,
            _ => return Err(at(path, format!("unknown field {k}"))),
        }
    }
    Ok(())
}

fn check_run(v: &Value, path: &str) -> Result<(), AppError> {
    let Some(m) = v.as_object() else {
        return Err(at(path, "must be an object"));
    };
    check_required(m, path, &["text", "size"])?;
    for (k, x) in m {
        let p = join_path(path, k);
        match k.as_str() {
            "text" => check_str(x, &p, None, 0, MAX_TEXT_CHARS)?,
            "size" => check_num(x, &p, 4.0, 400.0)?,
            "weight" => check_num_enum(x, &p, &[400.0, 500.0, 600.0, 700.0])?,
            "bold" | "italic" | "underline" | "strike" => check_bool(x, &p)?,
            "color" | "highlight" => check_color(x, &p)?,
            _ => return Err(at(path, format!("unknown field {k}"))),
        }
    }
    Ok(())
}

fn check_paragraph(v: &Value, path: &str) -> Result<(), AppError> {
    let Some(m) = v.as_object() else {
        return Err(at(path, "must be an object"));
    };
    check_required(m, path, &["runs"])?;
    for (k, x) in m {
        let p = join_path(path, k);
        match k.as_str() {
            "runs" => check_arr(x, &p, 1, None, check_run)?,
            "align" => check_str_enum(x, &p, &["left", "center", "right", "justify"])?,
            "bullet" => check_str_enum(x, &p, &["disc", "number"])?,
            "level" => check_int(x, &p, 0.0, 4.0)?,
            "spaceBefore" => check_num(x, &p, 0.0, 1000.0)?,
            "lineSpacing" => check_num(x, &p, 0.8, 3.0)?,
            _ => return Err(at(path, format!("unknown field {k}"))),
        }
    }
    Ok(())
}

fn check_paragraphs(v: &Value, path: &str) -> Result<(), AppError> {
    check_arr(v, path, 1, None, check_paragraph)
}

fn check_valign(v: &Value, path: &str) -> Result<(), AppError> {
    check_str_enum(v, path, &["top", "middle", "bottom"])
}

fn check_text_box(v: &Value, path: &str) -> Result<(), AppError> {
    let Some(m) = v.as_object() else {
        return Err(at(path, "must be an object"));
    };
    check_required(m, path, &["paragraphs"])?;
    for (k, x) in m {
        let p = join_path(path, k);
        match k.as_str() {
            "paragraphs" => check_paragraphs(x, &p)?,
            "valign" => check_valign(x, &p)?,
            _ => return Err(at(path, format!("unknown field {k}"))),
        }
    }
    Ok(())
}

fn check_endpoint(v: &Value, path: &str) -> Result<(), AppError> {
    let Some(m) = v.as_object() else {
        return Err(at(path, "must be an object"));
    };
    check_required(m, path, &["node"])?;
    for (k, x) in m {
        let p = join_path(path, k);
        match k.as_str() {
            "node" => check_str(x, &p, Some(&RE_NODE_ID), 0, 0)?,
            "anchor" => check_str_enum(x, &p, &["auto", "top", "right", "bottom", "left"])?,
            _ => return Err(at(path, format!("unknown field {k}"))),
        }
    }
    Ok(())
}

fn check_override(v: &Value, path: &str) -> Result<(), AppError> {
    let Some(m) = v.as_object() else {
        return Err(at(path, "must be an object"));
    };
    if m.is_empty() {
        return Err(at(path, "must set text, fill or visible"));
    }
    for (k, x) in m {
        let p = join_path(path, k);
        match k.as_str() {
            "text" => check_str(x, &p, None, 0, MAX_TEXT_CHARS)?,
            "fill" => check_paint(x, &p)?,
            "visible" => check_bool(x, &p)?,
            _ => return Err(at(path, format!("unknown field {k}"))),
        }
    }
    Ok(())
}

fn check_auto_layout(v: &Value, path: &str) -> Result<(), AppError> {
    let Some(m) = v.as_object() else {
        return Err(at(path, "must be an object"));
    };
    check_required(m, path, &["direction"])?;
    for (k, x) in m {
        let p = join_path(path, k);
        match k.as_str() {
            "direction" => check_str_enum(x, &p, &["horizontal", "vertical"])?,
            "gap" => check_num(x, &p, 0.0, 10_000.0)?,
            "padding" => check_arr(x, &p, 4, Some(4), |e, ep| check_num(e, ep, 0.0, 10_000.0))?,
            "align" => check_str_enum(x, &p, &["start", "center", "end"])?,
            "justify" => check_str_enum(x, &p, &["start", "center", "end", "space-between"])?,
            _ => return Err(at(path, format!("unknown field {k}"))),
        }
    }
    Ok(())
}

fn check_sizing(v: &Value, path: &str) -> Result<(), AppError> {
    let Some(m) = v.as_object() else {
        return Err(at(path, "must be an object"));
    };
    for (k, x) in m {
        let p = join_path(path, k);
        match k.as_str() {
            "w" | "h" => check_str_enum(x, &p, &["fixed", "hug", "fill"])?,
            _ => return Err(at(path, format!("unknown field {k}"))),
        }
    }
    Ok(())
}

fn check_constraints(v: &Value, path: &str) -> Result<(), AppError> {
    let Some(m) = v.as_object() else {
        return Err(at(path, "must be an object"));
    };
    for (k, x) in m {
        let p = join_path(path, k);
        match k.as_str() {
            "h" => check_str_enum(x, &p, &["left", "right", "left-right", "center", "scale"])?,
            "v" => check_str_enum(x, &p, &["top", "bottom", "top-bottom", "center", "scale"])?,
            _ => return Err(at(path, format!("unknown field {k}"))),
        }
    }
    Ok(())
}

fn check_crop(v: &Value, path: &str) -> Result<(), AppError> {
    let Some(m) = v.as_object() else {
        return Err(at(path, "must be an object"));
    };
    check_required(m, path, &["l", "t", "r", "b"])?;
    for (k, x) in m {
        let p = join_path(path, k);
        match k.as_str() {
            "l" | "t" | "r" | "b" => check_num(x, &p, 0.0, 0.99)?,
            _ => return Err(at(path, format!("unknown field {k}"))),
        }
    }
    Ok(())
}

fn check_box_field(k: &str, x: &Value, p: &str) -> Option<Result<(), AppError>> {
    match k {
        "id" => Some(check_str(x, p, Some(&RE_NODE_ID), 0, 0)),
        "type" => Some(Ok(())),
        "name" => Some(check_str(x, p, None, 0, 100)),
        "x" | "y" => Some(check_num(x, p, -1_000_000.0, 1_000_000.0)),
        "w" | "h" => Some(check_num(x, p, 0.0, 100_000.0)),
        "rotation" => Some(check_num(x, p, -360.0, 360.0)),
        "opacity" => Some(check_num(x, p, 0.0, 1.0)),
        "visible" | "locked" | "absolute" => Some(check_bool(x, p)),
        "sizing" => Some(check_sizing(x, p)),
        "constraints" => Some(check_constraints(x, p)),
        _ => None,
    }
}

fn check_styled_field(k: &str, x: &Value, p: &str) -> Option<Result<(), AppError>> {
    match k {
        "fill" => Some(check_paint(x, p)),
        "stroke" => Some(check_color(x, p)),
        "stroke_width" => Some(check_num(x, p, 0.0, 1000.0)),
        "dash" => Some(check_dash(x, p)),
        _ => None,
    }
}

fn check_node(v: &Value, path: &str) -> Result<(), AppError> {
    let Some(m) = v.as_object() else {
        return Err(at(path, "must be an object"));
    };
    let t = m.get("type").and_then(Value::as_str).unwrap_or("");
    if !NODE_TYPES.contains(&t) {
        return Err(at(
            &join_path(path, "type"),
            format!("must be one of {}", NODE_TYPES.join(", ")),
        ));
    }
    if t == "connector" {
        check_required(m, path, &["id", "type", "from", "to"])?;
    } else {
        check_required(m, path, &["id", "type", "x", "y", "w", "h"])?;
        match t {
            "frame" | "component" | "group" | "section" => check_required(m, path, &["children"])?,
            "shape" => check_required(m, path, &["shape"])?,
            "path" => check_required(m, path, &["d"])?,
            "text" => check_required(m, path, &["paragraphs"])?,
            "image" => check_required(m, path, &["asset"])?,
            "instance" => check_required(m, path, &["component"])?,
            "sticky" => check_required(m, path, &["text"])?,
            _ => {}
        }
    }
    for (k, x) in m {
        let p = join_path(path, k);
        match t {
            "frame" | "component" => {
                if let Some(res) =
                    check_box_field(k, x, &p).or_else(|| check_styled_field(k, x, &p))
                {
                    res?;
                } else {
                    match k.as_str() {
                        "children" => check_arr(x, &p, 0, None, check_node)?,
                        "radius" => check_num(x, &p, 0.0, 10_000.0)?,
                        "clip" => check_bool(x, &p)?,
                        "mode" => check_mode(x, &p)?,
                        "auto_layout" => check_auto_layout(x, &p)?,
                        "preset" => check_str(x, &p, Some(&RE_PRESET), 0, 0)?,
                        "linked_tickets" => check_unique_strings(x, &p, 20, |e, ep| {
                            check_str(e, ep, Some(&RE_TICKET), 0, 0)
                        })?,
                        "linked_paths" => check_unique_strings(x, &p, 20, |e, ep| {
                            check_str(e, ep, Some(&RE_PATH_REF), 0, 0)
                        })?,
                        _ => return Err(at(path, format!("unknown field {k}"))),
                    }
                }
            }
            "group" => {
                if let Some(res) = check_box_field(k, x, &p) {
                    res?;
                } else if k == "children" {
                    check_arr(x, &p, 1, None, check_node)?;
                } else {
                    return Err(at(path, format!("unknown field {k}")));
                }
            }
            "section" => {
                if let Some(res) = check_box_field(k, x, &p) {
                    res?;
                } else {
                    match k.as_str() {
                        "children" => check_arr(x, &p, 0, None, check_node)?,
                        "fill" => check_color(x, &p)?,
                        _ => return Err(at(path, format!("unknown field {k}"))),
                    }
                }
            }
            "shape" => {
                if let Some(res) =
                    check_box_field(k, x, &p).or_else(|| check_styled_field(k, x, &p))
                {
                    res?;
                } else {
                    match k.as_str() {
                        "shape" => check_str_enum(x, &p, SHAPE_PRESETS)?,
                        "radius" => check_num(x, &p, 0.0, 10_000.0)?,
                        "text" => check_text_box(x, &p)?,
                        _ => return Err(at(path, format!("unknown field {k}"))),
                    }
                }
            }
            "path" => {
                if let Some(res) =
                    check_box_field(k, x, &p).or_else(|| check_styled_field(k, x, &p))
                {
                    res?;
                } else {
                    match k.as_str() {
                        "d" => check_str(x, &p, Some(&RE_PATH_D), 3, 20_000)?,
                        "cap" => check_str_enum(x, &p, &["butt", "round", "square"])?,
                        "join" => check_str_enum(x, &p, &["miter", "round", "bevel"])?,
                        _ => return Err(at(path, format!("unknown field {k}"))),
                    }
                }
            }
            "text" => {
                if let Some(res) = check_box_field(k, x, &p) {
                    res?;
                } else {
                    match k.as_str() {
                        "paragraphs" => check_paragraphs(x, &p)?,
                        "valign" => check_valign(x, &p)?,
                        _ => return Err(at(path, format!("unknown field {k}"))),
                    }
                }
            }
            "image" => {
                if let Some(res) = check_box_field(k, x, &p) {
                    res?;
                } else {
                    match k.as_str() {
                        "asset" => check_str(x, &p, Some(&RE_ASSET_ID), 0, 0)?,
                        "fit" => check_str_enum(x, &p, &["cover", "contain", "fill"])?,
                        "crop" => check_crop(x, &p)?,
                        "radius" => check_num(x, &p, 0.0, 10_000.0)?,
                        "alt" => check_str(x, &p, None, 0, 500)?,
                        _ => return Err(at(path, format!("unknown field {k}"))),
                    }
                }
            }
            "instance" => {
                if let Some(res) = check_box_field(k, x, &p) {
                    res?;
                } else {
                    match k.as_str() {
                        "component" => check_str(x, &p, Some(&RE_NODE_ID), 0, 0)?,
                        "overrides" => check_map_of(x, &p, &RE_NODE_ID, 200, check_override)?,
                        _ => return Err(at(path, format!("unknown field {k}"))),
                    }
                }
            }
            "sticky" => {
                if let Some(res) = check_box_field(k, x, &p) {
                    res?;
                } else {
                    match k.as_str() {
                        "text" => check_str(x, &p, None, 0, 2000)?,
                        "color" => check_str_enum(
                            x,
                            &p,
                            &["yellow", "pink", "green", "blue", "violet", "grey"],
                        )?,
                        "author" => check_str(x, &p, None, 0, 80)?,
                        _ => return Err(at(path, format!("unknown field {k}"))),
                    }
                }
            }
            "connector" => match k.as_str() {
                "id" => check_str(x, &p, Some(&RE_NODE_ID), 0, 0)?,
                "type" => {}
                "name" => check_str(x, &p, None, 0, 100)?,
                "from" | "to" => check_endpoint(x, &p)?,
                "route" => check_str_enum(x, &p, &["orthogonal", "straight"])?,
                "label" => check_str(x, &p, None, 0, 200)?,
                "stroke" => check_color(x, &p)?,
                "stroke_width" => check_num(x, &p, 0.5, 50.0)?,
                "dash" => check_dash(x, &p)?,
                "start_arrow" | "end_arrow" => check_str_enum(x, &p, &["none", "arrow", "dot"])?,
                "visible" => check_bool(x, &p)?,
                "points" => check_arr(x, &p, 0, Some(64), |pt, pp| {
                    check_arr(pt, pp, 2, Some(2), |c, cp| {
                        check_num(c, cp, -1_000_000.0, 1_000_000.0)
                    })
                })?,
                _ => return Err(at(path, format!("unknown field {k}"))),
            },
            _ => {}
        }
    }
    Ok(())
}

fn check_page(v: &Value, path: &str) -> Result<(), AppError> {
    let Some(m) = v.as_object() else {
        return Err(at(path, "must be an object"));
    };
    check_required(m, path, &["id", "name", "children"])?;
    for (k, x) in m {
        let p = join_path(path, k);
        match k.as_str() {
            "id" => check_str(x, &p, Some(&RE_PAGE_ID), 0, 0)?,
            "name" => check_str(x, &p, None, 1, 100)?,
            "background" => check_color(x, &p)?,
            "children" => check_arr(x, &p, 0, None, check_node)?,
            _ => return Err(at(path, format!("unknown field {k}"))),
        }
    }
    Ok(())
}

pub(crate) fn check_design(d: &Doc) -> Result<(), AppError> {
    check_required(
        d,
        "",
        &["schema", "mode", "pages", "assets", "links", "token_sets"],
    )?;
    for (k, x) in d {
        let p = join_path("", k);
        match k.as_str() {
            "schema" => check_num_enum(x, &p, &[1.0])?,
            "mode" => check_mode(x, &p)?,
            "tokens_ref" => {
                let Some(m) = x.as_object() else {
                    return Err(at(&p, "must be an object"));
                };
                check_required(m, &p, &["set", "hash", "synced_at"])?;
                for (rk, rx) in m {
                    let rp = join_path(&p, rk);
                    match rk.as_str() {
                        "set" => check_str(rx, &rp, Some(&RE_KEY), 0, 0)?,
                        "source" => check_str(rx, &rp, None, 0, 200)?,
                        "hash" => check_str(rx, &rp, Some(&RE_HASH), 0, 0)?,
                        "synced_at" => check_str(rx, &rp, Some(&RE_DATE_TIME), 0, 0)?,
                        _ => return Err(at(&p, format!("unknown field {rk}"))),
                    }
                }
            }
            "token_sets" => check_map_of(x, &p, &RE_KEY, MAX_TOKEN_SETS, check_token_set)?,
            "assets" => check_map_of(x, &p, &RE_ASSET_ID, MAX_ASSETS, check_asset)?,
            "pages" => check_arr(x, &p, 1, Some(MAX_PAGES), check_page)?,
            "links" => check_arr(x, &p, 0, Some(MAX_LINKS), check_link)?,
            _ => return Err(at("", format!("unknown field {k}"))),
        }
    }
    Ok(())
}

// ---- tree traversal helpers ----

pub(crate) fn pages(d: &Doc) -> Vec<&Map<String, Value>> {
    d.get("pages")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_object).collect())
        .unwrap_or_default()
}

pub(crate) fn children(n: &Map<String, Value>) -> Vec<&Map<String, Value>> {
    n.get("children")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_object).collect())
        .unwrap_or_default()
}

pub(crate) fn links(d: &Doc) -> Vec<&Map<String, Value>> {
    d.get("links")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_object).collect())
        .unwrap_or_default()
}

pub(crate) fn str_field<'a>(m: &'a Map<String, Value>, k: &str) -> &'a str {
    m.get(k).and_then(Value::as_str).unwrap_or("")
}

pub(crate) fn each_run<F>(n: &Map<String, Value>, mut f: F)
where
    F: FnMut(&Map<String, Value>),
{
    let ps = n.get("paragraphs").and_then(Value::as_array).or_else(|| {
        n.get("text")
            .and_then(Value::as_object)
            .and_then(|tb| tb.get("paragraphs"))
            .and_then(Value::as_array)
    });
    if let Some(ps) = ps {
        for p in ps {
            if let Some(runs) = p
                .as_object()
                .and_then(|pm| pm.get("runs"))
                .and_then(Value::as_array)
            {
                for r in runs {
                    if let Some(rm) = r.as_object() {
                        f(rm);
                    }
                }
            }
        }
    }
}

/// Visits every node in paint order, parents first.
pub fn walk<'a, F>(d: &'a Doc, mut f: F)
where
    F: FnMut(&'a Map<String, Value>, Option<&'a Map<String, Value>>, &'a Map<String, Value>, usize),
{
    fn visit<'a, F>(
        n: &'a Map<String, Value>,
        parent: Option<&'a Map<String, Value>>,
        page: &'a Map<String, Value>,
        depth: usize,
        f: &mut F,
    ) where
        F: FnMut(
            &'a Map<String, Value>,
            Option<&'a Map<String, Value>>,
            &'a Map<String, Value>,
            usize,
        ),
    {
        f(n, parent, page, depth);
        for c in children(n) {
            visit(c, Some(n), page, depth + 1, f);
        }
    }
    for p in pages(d) {
        for n in children(p) {
            visit(n, None, p, 1, &mut f);
        }
    }
}

// ---- semantic checks ----

struct Place<'a> {
    node: &'a Map<String, Value>,
    page_id: &'a str,
}

fn has_value(m: &Map<String, Value>, v: &str) -> bool {
    m.values().any(|x| x.as_str() == Some(v))
}

/// Checks a normalised design: structure first, then cross-reference rules.
pub fn validate(d: &Doc) -> Result<(), AppError> {
    check_design(d)?;

    let mut ids: HashMap<&str, Place<'_>> = HashMap::new();
    let mut seen: HashSet<&str> = HashSet::new();
    let mut first_err: Option<AppError> = None;

    let mut fail = |msg: String| {
        if first_err.is_none() {
            first_err = Some(invalid(msg));
        }
    };

    for p in pages(d) {
        let id = str_field(p, "id");
        if !seen.insert(id) {
            fail(format!("duplicate id {id}"));
        }
    }
    for l in links(d) {
        let id = str_field(l, "id");
        if !seen.insert(id) {
            fail(format!("duplicate id {id}"));
        }
    }

    let assets = d.get("assets").and_then(Value::as_object);
    let mut count = 0usize;

    walk(d, |n, parent, page, depth| {
        let id = str_field(n, "id");
        if !seen.insert(id) {
            fail(format!("duplicate id {id}"));
        }
        ids.insert(
            id,
            Place {
                node: n,
                page_id: str_field(page, "id"),
            },
        );
        count += 1;
        let t = str_field(n, "type");
        if depth > MAX_DEPTH {
            fail(format!(
                "{id} is nested {depth} deep; the cap is {MAX_DEPTH}"
            ));
        }
        if let Some(par) = parent {
            let pt = str_field(par, "type");
            if !is_container(pt) {
                fail(format!("{id}: a {pt} can't have children"));
            }
            if t == "connector" && pt == "group" {
                fail(format!("{id}: connectors can't sit in a group"));
            }
        }
        let mut chars = 0usize;
        each_run(n, |r| {
            chars += str_field(r, "text").chars().count();
        });
        if chars > MAX_TEXT_CHARS {
            fail(format!(
                "{id} has {chars} characters of text; the cap is {MAX_TEXT_CHARS}"
            ));
        }
        if t == "image" {
            let asset = str_field(n, "asset");
            if assets.is_none_or(|a| !a.contains_key(asset)) {
                fail(format!("{id}: asset {asset} isn't in assets"));
            }
            if let Some(c) = n.get("crop").and_then(Value::as_object) {
                let l = c.get("l").and_then(Value::as_f64).unwrap_or(0.0);
                let r = c.get("r").and_then(Value::as_f64).unwrap_or(0.0);
                let top = c.get("t").and_then(Value::as_f64).unwrap_or(0.0);
                let b = c.get("b").and_then(Value::as_f64).unwrap_or(0.0);
                if l + r >= 1.0 || top + b >= 1.0 {
                    fail(format!("{id}: crop leaves nothing of the image"));
                }
            }
        }
        if let Some(sz) = n.get("sizing").and_then(Value::as_object) {
            if has_value(sz, "fill") && parent.is_none_or(|par| !par.contains_key("auto_layout")) {
                fail(format!("{id}: fill sizing needs a parent with auto layout"));
            }
            if has_value(sz, "hug")
                && t != "text"
                && t != "instance"
                && !n.contains_key("auto_layout")
            {
                fail(format!(
                    "{id}: hug sizing needs text, an instance or auto layout"
                ));
            }
        }
    });

    if let Some(err) = first_err {
        return Err(err);
    }
    if count > MAX_NODES {
        return Err(invalid(format!(
            "has {count} nodes; the cap is {MAX_NODES}"
        )));
    }

    // Tokens.
    let sets = d.get("token_sets").and_then(Value::as_object);
    let mut set_name = "(no token set)";
    let mut active_set: Option<&Map<String, Value>> = None;
    if let Some(ref_obj) = d.get("tokens_ref").and_then(Value::as_object) {
        set_name = str_field(ref_obj, "set");
        let Some(s) = sets
            .and_then(|ss| ss.get(set_name))
            .and_then(Value::as_object)
        else {
            return Err(invalid(format!(
                "tokens_ref.set {set_name} isn't in token_sets"
            )));
        };
        active_set = Some(s);
    }

    let is_color_token = |name: &str| -> bool {
        active_set
            .and_then(|s| s.get("modes"))
            .and_then(Value::as_object)
            .and_then(|m| m.get("dark"))
            .and_then(Value::as_object)
            .and_then(|dark| dark.get(name))
            .and_then(Value::as_object)
            .and_then(|t| t.get("kind"))
            .and_then(Value::as_str)
            == Some("color")
    };

    let check_color_ref = |v: Option<&Value>, where_id: &str| -> Result<(), AppError> {
        let Some(v) = v else { return Ok(()) };
        let mut cs: Vec<&str> = Vec::new();
        match v {
            Value::String(s) => cs.push(s.as_str()),
            Value::Object(m) => {
                if let Some(stops) = m.get("stops").and_then(Value::as_array) {
                    for s in stops {
                        if let Some(ss) = s.as_str() {
                            cs.push(ss);
                        }
                    }
                }
            }
            _ => {}
        }
        for c in cs {
            if let Some(tok) = c.strip_prefix('$')
                && !is_color_token(tok)
            {
                return Err(invalid(format!(
                    "{where_id}: token {c} isn't a colour in {set_name}"
                )));
            }
        }
        Ok(())
    };

    for p in pages(d) {
        check_color_ref(p.get("background"), str_field(p, "id"))?;
    }

    let mut err: Option<AppError> = None;
    walk(d, |n, _, _, _| {
        if err.is_some() {
            return;
        }
        let id = str_field(n, "id");
        for k in ["fill", "stroke"] {
            if err.is_none()
                && let Err(e) = check_color_ref(n.get(k), id)
            {
                err = Some(e);
            }
        }
        each_run(n, |r| {
            for k in ["color", "highlight"] {
                if err.is_none()
                    && let Err(e) = check_color_ref(r.get(k), id)
                {
                    err = Some(e);
                }
            }
        });
        if let Some(ov) = n.get("overrides").and_then(Value::as_object) {
            let mut keys: Vec<&String> = ov.keys().collect();
            keys.sort();
            for k in keys {
                if err.is_none()
                    && let Some(om) = ov.get(k).and_then(Value::as_object)
                    && let Err(e) = check_color_ref(om.get("fill"), id)
                {
                    err = Some(e);
                }
            }
        }
    });
    if let Some(e) = err {
        return Err(e);
    }

    // References, in paint order.
    walk(d, |n, _, page, _| {
        if err.is_some() {
            return;
        }
        let id = str_field(n, "id");
        match str_field(n, "type") {
            "instance" => {
                let comp = str_field(n, "component");
                let Some(main) = ids.get(comp) else {
                    err = Some(invalid(format!("{id}: component {comp} isn't a component")));
                    return;
                };
                if str_field(main.node, "type") != "component" {
                    err = Some(invalid(format!("{id}: component {comp} isn't a component")));
                    return;
                }
                let mut in_main: HashSet<&str> = HashSet::new();
                fn mark<'a>(m: &'a Map<String, Value>, set: &mut HashSet<&'a str>) {
                    set.insert(str_field(m, "id"));
                    for c in children(m) {
                        mark(c, set);
                    }
                }
                mark(main.node, &mut in_main);
                if in_main.contains(id) {
                    err = Some(invalid(format!(
                        "{id}: a component can't contain an instance of itself"
                    )));
                    return;
                }
                if let Some(ov) = n.get("overrides").and_then(Value::as_object) {
                    let mut keys: Vec<&String> = ov.keys().collect();
                    keys.sort();
                    for k in keys {
                        if !in_main.contains(k.as_str()) || k.as_str() == comp {
                            err = Some(invalid(format!("{id}: override {k} isn't inside {comp}")));
                            return;
                        }
                    }
                }
            }
            "connector" => {
                let page_id = str_field(page, "id");
                for end in ["from", "to"] {
                    let target = n
                        .get(end)
                        .and_then(Value::as_object)
                        .map(|m| str_field(m, "node"))
                        .unwrap_or("");
                    match ids.get(target) {
                        None => {
                            err = Some(invalid(format!("{id}: endpoint {target} doesn't exist")));
                            return;
                        }
                        Some(t) if t.page_id != page_id => {
                            err = Some(invalid(format!(
                                "{id}: endpoint {target} is on another page"
                            )));
                            return;
                        }
                        Some(t) if str_field(t.node, "type") == "connector" => {
                            err = Some(invalid(format!("{id}: can't connect to a connector")));
                            return;
                        }
                        Some(_) => {}
                    }
                }
            }
            _ => {}
        }
    });
    if let Some(e) = err {
        return Err(e);
    }

    let mut top: HashSet<&str> = HashSet::new();
    for p in pages(d) {
        for n in children(p) {
            if str_field(n, "type") == "frame" {
                top.insert(str_field(n, "id"));
            }
        }
    }
    for l in links(d) {
        let id = str_field(l, "id");
        let from = str_field(l, "from");
        let to = str_field(l, "to");
        if !ids.contains_key(from) {
            return Err(invalid(format!("link {id}: from {from} doesn't exist")));
        }
        if ids.contains_key(to) && !top.contains(to) {
            return Err(invalid(format!(
                "link {id}: to {to} isn't a top-level frame"
            )));
        }
        if str_field(l, "trigger") == "after-delay" && !l.contains_key("delay_ms") {
            return Err(invalid(format!("link {id}: after-delay needs delay_ms")));
        }
    }

    Ok(())
}
