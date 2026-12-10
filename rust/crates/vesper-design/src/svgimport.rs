//! SVG → design nodes importer (exact port of `design-worker/lib/designs/svgimport.ts`).
//!
//! Imports `rect`, `circle`, `ellipse`, `line`, `polyline`, `polygon`, `path`, and `text`
//! inside `<svg>`, `<g>`, and `<a>` with `translate` transforms. Unsupported elements,
//! paints, and transforms are skipped with a warning naming them.

use std::collections::{HashMap, HashSet};

use crate::schema::{
    DesignNode, DesignNodeType, DesignPaint, DesignParagraph, DesignRun, DesignSizing, round2,
};

pub const MAX_SVG: usize = 500_000;
pub const MAX_SVG_NODES: usize = 2_000;

#[derive(Debug, Clone, thiserror::Error)]
#[error("{0}")]
pub struct SvgImportError(pub String);

#[derive(Debug, Clone)]
pub struct SvgEl {
    pub name: String,
    pub attrs: HashMap<String, String>,
    pub children: Vec<SvgEl>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PathSeg {
    pub cmd: char,
    pub pts: Vec<(f64, f64)>,
}

fn fmt_num(n: f64) -> String {
    let r = round2(n);
    if r.is_finite() && r.fract() == 0.0 && r >= (i64::MIN as f64) && r <= (i64::MAX as f64) {
        (r as i64).to_string()
    } else {
        r.to_string()
    }
}

fn is_xml_name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b':' | b'-')
}

fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'&'
            && let Some(rel_semi) = s[i + 1..].find(';')
        {
            let entity = &s[i + 1..i + 1 + rel_semi];
            let decoded: Option<String> = if let Some(rest) = entity.strip_prefix('#') {
                if let Some(hex) = rest.strip_prefix('x').or_else(|| rest.strip_prefix('X')) {
                    if !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                        u32::from_str_radix(hex, 16)
                            .ok()
                            .and_then(char::from_u32)
                            .map(|c| c.to_string())
                    } else {
                        None
                    }
                } else if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
                    rest.parse::<u32>()
                        .ok()
                        .and_then(char::from_u32)
                        .map(|c| c.to_string())
                } else {
                    None
                }
            } else {
                match entity {
                    "amp" => Some("&".to_string()),
                    "lt" => Some("<".to_string()),
                    "gt" => Some(">".to_string()),
                    "quot" => Some("\"".to_string()),
                    "apos" => Some("'".to_string()),
                    "nbsp" => Some("\u{00A0}".to_string()),
                    _ => None,
                }
            };
            if let Some(rep) = decoded {
                out.push_str(&rep);
                i = i + 1 + rel_semi + 1;
                continue;
            }
        }
        if let Some(ch) = s[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

/// Parses SVG XML into an element tree; returns `SvgImportError` on broken markup.
pub fn parse_svg(src: &str) -> Result<SvgEl, SvgImportError> {
    if src.len() > MAX_SVG {
        return Err(SvgImportError(format!(
            "the SVG is {} characters; the cap is {MAX_SVG}",
            src.len()
        )));
    }
    let mut stack: Vec<SvgEl> = vec![SvgEl {
        name: "#root".to_string(),
        attrs: HashMap::new(),
        children: Vec::new(),
        text: String::new(),
    }];

    let bytes = src.as_bytes();
    let mut at = 0usize;

    while at < bytes.len() {
        if bytes[at] != b'<' {
            let next_lt = src[at..].find('<').map_or(bytes.len(), |p| at + p);
            if let Some(top) = stack.last_mut() {
                top.text.push_str(&decode_entities(&src[at..next_lt]));
            }
            at = next_lt;
            continue;
        }

        let rest = &src[at..];
        if let Some(after) = rest.strip_prefix("<!--") {
            let Some(end) = after.find("-->") else {
                break;
            };
            at += 4 + end + 3;
            continue;
        }
        if let Some(after) = rest.strip_prefix("<![CDATA[") {
            let Some(end) = after.find("]]>") else {
                break;
            };
            if let Some(top) = stack.last_mut() {
                top.text.push_str(&after[..end]);
            }
            at += 9 + end + 3;
            continue;
        }
        if let Some(after) = rest.strip_prefix("<!") {
            let Some(end) = after.find('>') else {
                break;
            };
            at += 2 + end + 1;
            continue;
        }
        if let Some(after) = rest.strip_prefix("<?") {
            let Some(end) = after.find("?>") else {
                break;
            };
            at += 2 + end + 2;
            continue;
        }
        if rest.starts_with("</") {
            let mut p = at + 2;
            while p < bytes.len() && bytes[p].is_ascii_whitespace() {
                p += 1;
            }
            let name_start = p;
            while p < bytes.len() && is_xml_name_byte(bytes[p]) {
                p += 1;
            }
            if p == name_start {
                break;
            }
            let close_name = &src[name_start..p];
            while p < bytes.len() && bytes[p].is_ascii_whitespace() {
                p += 1;
            }
            if p >= bytes.len() || bytes[p] != b'>' {
                break;
            }
            at = p + 1;

            let top_name = stack.last().map(|e| e.name.as_str()).unwrap_or("#root");
            if top_name != close_name {
                let open = if top_name == "#root" {
                    "nothing"
                } else {
                    top_name
                };
                return Err(SvgImportError(format!("</{close_name}> closes <{open}>")));
            }
            if let Some(closed) = stack.pop()
                && let Some(parent) = stack.last_mut()
            {
                parent.children.push(closed);
            }
            continue;
        }

        // Opening or self-closing tag: <name attrs... /?>
        let mut p = at + 1;
        let name_start = p;
        while p < bytes.len() && is_xml_name_byte(bytes[p]) {
            p += 1;
        }
        if p == name_start {
            break;
        }
        let tag_name = src[name_start..p].to_string();
        let mut attrs: HashMap<String, String> = HashMap::new();
        let mut ok = false;
        let mut self_closing = false;

        loop {
            let ws_start = p;
            while p < bytes.len() && bytes[p].is_ascii_whitespace() {
                p += 1;
            }
            if p >= bytes.len() {
                break;
            }
            if bytes[p] == b'>' {
                p += 1;
                ok = true;
                break;
            }
            if bytes[p] == b'/' && p + 1 < bytes.len() && bytes[p + 1] == b'>' {
                p += 2;
                ok = true;
                self_closing = true;
                break;
            }
            // Must have whitespace before each attribute.
            if p == ws_start {
                break;
            }
            let attr_start = p;
            while p < bytes.len() && is_xml_name_byte(bytes[p]) {
                p += 1;
            }
            if p == attr_start {
                break;
            }
            let attr_name = src[attr_start..p].to_string();
            while p < bytes.len() && bytes[p].is_ascii_whitespace() {
                p += 1;
            }
            if p >= bytes.len() || bytes[p] != b'=' {
                break;
            }
            p += 1;
            while p < bytes.len() && bytes[p].is_ascii_whitespace() {
                p += 1;
            }
            if p >= bytes.len() || (bytes[p] != b'"' && bytes[p] != b'\'') {
                break;
            }
            let quote = bytes[p];
            p += 1;
            let val_start = p;
            while p < bytes.len() && bytes[p] != quote {
                p += 1;
            }
            if p >= bytes.len() {
                break;
            }
            let val = decode_entities(&src[val_start..p]);
            p += 1;
            attrs.insert(attr_name, val);
        }

        if !ok {
            break;
        }
        at = p;

        let el = SvgEl {
            name: tag_name,
            attrs,
            children: Vec::new(),
            text: String::new(),
        };
        if self_closing {
            if let Some(top) = stack.last_mut() {
                top.children.push(el);
            }
        } else {
            stack.push(el);
        }
    }

    if at != src.len() {
        let snippet: String = src[at..].chars().take(40).collect();
        return Err(SvgImportError(format!(
            "the SVG markup is broken near \"{snippet}\""
        )));
    }
    if stack.len() > 1 {
        let unclosed = stack.last().map(|e| e.name.as_str()).unwrap_or("");
        return Err(SvgImportError(format!("<{unclosed}> is never closed")));
    }

    let root = stack
        .into_iter()
        .next()
        .ok_or_else(|| SvgImportError("expected an <svg> element".to_string()))?;
    root.children
        .into_iter()
        .find(|c| c.name == "svg")
        .ok_or_else(|| SvgImportError("expected an <svg> element".to_string()))
}

fn hex2(n: f64) -> String {
    let clamped = (n.round() as i64).clamp(0, 255) as u8;
    format!("{clamped:02X}")
}

fn named_color(v: &str) -> Option<&'static str> {
    match v {
        "black" => Some("#000000"),
        "white" => Some("#FFFFFF"),
        "red" => Some("#FF0000"),
        "green" => Some("#008000"),
        "blue" => Some("#0000FF"),
        "gray" | "grey" => Some("#808080"),
        "currentcolor" => Some("#000000"),
        _ => None,
    }
}

fn parse_rgb_fn(v: &str) -> Option<(f64, f64, f64, Option<f64>)> {
    let inner = v
        .strip_prefix("rgb(")
        .or_else(|| v.strip_prefix("rgba("))?
        .strip_suffix(')')?;
    let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
    if parts.len() != 3 && parts.len() != 4 {
        return None;
    }
    let parse_nonneg = |s: &str| -> Option<f64> {
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
            return None;
        }
        s.parse::<f64>().ok().filter(|n| n.is_finite())
    };
    let r = parse_nonneg(parts.first().copied()?)?;
    let g = parse_nonneg(parts.get(1).copied()?)?;
    let b = parse_nonneg(parts.get(2).copied()?)?;
    let a = match parts.get(3).copied() {
        Some(s) => Some(parse_nonneg(s)?),
        None => None,
    };
    Some((r, g, b, a))
}

/// An SVG paint as a design color; `None` for `none`/`transparent`/unmapped.
fn color_of(v: Option<&str>, mut opacity: f64, warn: &mut impl FnMut(String)) -> Option<String> {
    let v = v?.trim().to_ascii_lowercase();
    if v == "none" || v == "transparent" {
        return None;
    }
    let mut hex: Option<String> = None;
    if v.starts_with('#') && v.len() == 4 && v.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit) {
        let mut expanded = String::with_capacity(7);
        expanded.push('#');
        for ch in v[1..].chars() {
            expanded.push(ch);
            expanded.push(ch);
        }
        hex = Some(expanded);
    } else if v.starts_with('#')
        && (v.len() == 7 || v.len() == 9)
        && v.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit)
    {
        hex = Some(v.clone());
    } else if let Some(named) = named_color(&v) {
        hex = Some(named.to_string());
    } else if let Some((r, g, b, a)) = parse_rgb_fn(&v) {
        hex = Some(format!("#{}{}{}", hex2(r), hex2(g), hex2(b)));
        if let Some(alpha) = a {
            opacity *= alpha;
        }
    }

    let Some(mut hex) = hex else {
        warn(format!("paint {v} isn't imported"));
        return None;
    };
    hex.make_ascii_uppercase();
    if opacity < 1.0 {
        let base_alpha = if hex.len() == 9 {
            u8::from_str_radix(&hex[7..9], 16).unwrap_or(255) as f64
        } else {
            255.0
        };
        hex = format!("{}{}", &hex[..7], hex2(opacity * base_alpha));
    }
    Some(hex)
}

/// Parses a leading float prefix like JS `parseFloat` (handles suffixes like `"14px"`).
fn parse_float_prefix(s: &str) -> Option<f64> {
    let s = s.trim_start();
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    let mut i = 0;
    if bytes[i] == b'+' || bytes[i] == b'-' {
        i += 1;
    }
    let digits_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
    }
    let has_mantissa = i > digits_start && !(i == digits_start + 1 && bytes[digits_start] == b'.');
    if !has_mantissa {
        return None;
    }
    let mantissa_end = i;
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        let mut j = i + 1;
        if j < bytes.len() && (bytes[j] == b'+' || bytes[j] == b'-') {
            j += 1;
        }
        let exp_digits = j;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        if j > exp_digits {
            i = j;
        } else {
            i = mantissa_end;
        }
    }
    s[..i].parse::<f64>().ok().filter(|n| n.is_finite())
}

fn num(v: Option<&str>, default: f64) -> f64 {
    v.and_then(parse_float_prefix).unwrap_or(default)
}

fn scan_number(bytes: &[u8], start: usize) -> Option<(f64, usize)> {
    let mut i = start;
    if i < bytes.len() && bytes[i] == b'-' {
        i += 1;
    }
    let mut has_digits = false;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        has_digits = true;
        i += 1;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        let dot_pos = i;
        i += 1;
        let frac_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            has_digits = true;
            i += 1;
        }
        if !has_digits && i == frac_start {
            return None;
        }
        // `.` with digits before it is valid (`10.`), `.` with digits after is valid (`.5`).
        let _ = dot_pos;
    }
    if !has_digits {
        return None;
    }
    let mantissa_end = i;
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        let mut j = i + 1;
        if j < bytes.len() && (bytes[j] == b'+' || bytes[j] == b'-') {
            j += 1;
        }
        let exp_start = j;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        if j > exp_start {
            i = j;
        } else {
            i = mantissa_end;
        }
    }
    let s = std::str::from_utf8(&bytes[start..i]).ok()?;
    let val = s.parse::<f64>().ok()?;
    Some((val, i))
}

fn nums(s: &str) -> Vec<f64> {
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if let Some((v, next)) = scan_number(bytes, i) {
            out.push(v);
            i = next;
        } else {
            i += 1;
        }
    }
    out
}

type Style = HashMap<String, String>;

fn style_of(el: &SvgEl, inherited: &Style) -> Style {
    let mut s = inherited.clone();
    const ATTRS: &[&str] = &[
        "fill",
        "stroke",
        "stroke-width",
        "fill-opacity",
        "stroke-opacity",
        "opacity",
        "font-size",
        "font-weight",
        "stroke-dasharray",
        "stroke-linecap",
        "stroke-linejoin",
    ];
    for &k in ATTRS {
        if let Some(v) = el.attrs.get(k) {
            s.insert(k.to_string(), v.clone());
        }
    }
    let mut has_own_opacity = el.attrs.contains_key("opacity");
    if let Some(style_attr) = el.attrs.get("style") {
        for d in style_attr.split(';') {
            if let Some(idx) = d.find(':')
                && idx > 0
            {
                let key = d[..idx].trim();
                let val = d[idx + 1..].trim();
                if key == "opacity" {
                    has_own_opacity = true;
                }
                s.insert(key.to_string(), val.to_string());
            }
        }
    }
    if !has_own_opacity {
        s.remove("opacity"); // opacity doesn't inherit
    }
    s
}

enum PathTok {
    Cmd(char),
    Num(f64),
}

fn tokenize_path(d: &str) -> Vec<PathTok> {
    let bytes = d.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_alphabetic() {
            out.push(PathTok::Cmd(bytes[i] as char));
            i += 1;
        } else if let Some((v, next)) = scan_number(bytes, i) {
            out.push(PathTok::Num(v));
            i = next;
        } else {
            i += 1;
        }
    }
    out
}

/// Absolute `M`/`L`/`C`/`Q`/`Z` segments from any SVG path data; arcs become lines (with a warning).
pub fn abs_path(d: &str, warn: &mut impl FnMut(String)) -> Result<Vec<PathSeg>, SvgImportError> {
    let toks = tokenize_path(d);
    let prefix: String = d.chars().take(40).collect();
    let mut out: Vec<PathSeg> = Vec::new();
    let mut i = 0usize;
    let mut cmd: Option<char> = None;
    let mut x = 0.0;
    let mut y = 0.0;
    let mut sx = 0.0;
    let mut sy = 0.0;
    let mut last_c: Option<(f64, f64)> = None;
    let mut last_q: Option<(f64, f64)> = None;
    let mut arc_warned = false;

    let read_num = |toks: &[PathTok], i: &mut usize| -> Result<f64, SvgImportError> {
        match toks.get(*i) {
            Some(PathTok::Num(v)) => {
                *i += 1;
                Ok(*v)
            }
            _ => Err(SvgImportError(format!(
                "path data \"{prefix}\" is cut short"
            ))),
        }
    };

    while i < toks.len() {
        match toks.get(i) {
            Some(PathTok::Cmd(c)) => {
                cmd = Some(*c);
                i += 1;
            }
            Some(PathTok::Num(_)) => {
                if cmd.is_none() {
                    return Err(SvgImportError(format!(
                        "path data \"{prefix}\" needs a command before a number"
                    )));
                }
            }
            None => break,
        }
        let Some(cur_cmd) = cmd else {
            return Err(SvgImportError(format!(
                "path data \"{prefix}\" needs a command before a number"
            )));
        };
        let rel = cur_cmd.is_ascii_lowercase() && cur_cmd != 'z';
        let ox = if rel { x } else { 0.0 };
        let oy = if rel { y } else { 0.0 };
        let upper = cur_cmd.to_ascii_uppercase();
        let mut next_c: Option<(f64, f64)> = None;
        let mut next_q: Option<(f64, f64)> = None;

        match upper {
            'M' => {
                x = ox + read_num(&toks, &mut i)?;
                y = oy + read_num(&toks, &mut i)?;
                sx = x;
                sy = y;
                out.push(PathSeg {
                    cmd: 'M',
                    pts: vec![(x, y)],
                });
                cmd = Some(if rel { 'l' } else { 'L' }); // further pairs are lines
            }
            'L' => {
                x = ox + read_num(&toks, &mut i)?;
                y = oy + read_num(&toks, &mut i)?;
                out.push(PathSeg {
                    cmd: 'L',
                    pts: vec![(x, y)],
                });
            }
            'H' => {
                x = ox + read_num(&toks, &mut i)?;
                out.push(PathSeg {
                    cmd: 'L',
                    pts: vec![(x, y)],
                });
            }
            'V' => {
                y = oy + read_num(&toks, &mut i)?;
                out.push(PathSeg {
                    cmd: 'L',
                    pts: vec![(x, y)],
                });
            }
            'C' => {
                let p1 = (ox + read_num(&toks, &mut i)?, oy + read_num(&toks, &mut i)?);
                let p2 = (ox + read_num(&toks, &mut i)?, oy + read_num(&toks, &mut i)?);
                x = ox + read_num(&toks, &mut i)?;
                y = oy + read_num(&toks, &mut i)?;
                out.push(PathSeg {
                    cmd: 'C',
                    pts: vec![p1, p2, (x, y)],
                });
                next_c = Some(p2);
            }
            'S' => {
                let p1 = match last_c {
                    Some((cx, cy)) => (2.0 * x - cx, 2.0 * y - cy),
                    None => (x, y),
                };
                let p2 = (ox + read_num(&toks, &mut i)?, oy + read_num(&toks, &mut i)?);
                x = ox + read_num(&toks, &mut i)?;
                y = oy + read_num(&toks, &mut i)?;
                out.push(PathSeg {
                    cmd: 'C',
                    pts: vec![p1, p2, (x, y)],
                });
                next_c = Some(p2);
            }
            'Q' => {
                let p1 = (ox + read_num(&toks, &mut i)?, oy + read_num(&toks, &mut i)?);
                x = ox + read_num(&toks, &mut i)?;
                y = oy + read_num(&toks, &mut i)?;
                out.push(PathSeg {
                    cmd: 'Q',
                    pts: vec![p1, (x, y)],
                });
                next_q = Some(p1);
            }
            'T' => {
                let p1 = match last_q {
                    Some((qx, qy)) => (2.0 * x - qx, 2.0 * y - qy),
                    None => (x, y),
                };
                x = ox + read_num(&toks, &mut i)?;
                y = oy + read_num(&toks, &mut i)?;
                out.push(PathSeg {
                    cmd: 'Q',
                    pts: vec![p1, (x, y)],
                });
                next_q = Some(p1);
            }
            'A' => {
                for _ in 0..5 {
                    let _ = read_num(&toks, &mut i)?;
                }
                x = ox + read_num(&toks, &mut i)?;
                y = oy + read_num(&toks, &mut i)?;
                if !arc_warned {
                    warn("arcs are imported as straight lines".to_string());
                    arc_warned = true;
                }
                out.push(PathSeg {
                    cmd: 'L',
                    pts: vec![(x, y)],
                });
            }
            'Z' => {
                x = sx;
                y = sy;
                out.push(PathSeg {
                    cmd: 'Z',
                    pts: Vec::new(),
                });
                cmd = None;
            }
            _ => {
                return Err(SvgImportError(format!("path command {cur_cmd} isn't SVG")));
            }
        }
        last_c = next_c;
        last_q = next_q;
    }
    Ok(out)
}

fn bbox_of(pts: &[(f64, f64)]) -> (f64, f64, f64, f64) {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for &(px, py) in pts {
        min_x = min_x.min(px);
        min_y = min_y.min(py);
        max_x = max_x.max(px);
        max_y = max_y.max(py);
    }
    (
        min_x,
        min_y,
        (max_x - min_x).max(1.0),
        (max_y - min_y).max(1.0),
    )
}

fn parse_translate(tr: &str) -> Option<(f64, f64)> {
    let inner = tr
        .trim()
        .strip_prefix("translate(")?
        .strip_suffix(')')?
        .trim();
    let bytes = inner.as_bytes();
    let (dx, mut i) = scan_number(bytes, 0)?;
    if i == bytes.len() {
        return Some((dx, 0.0));
    }
    let sep_start = i;
    while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b',') {
        i += 1;
    }
    if i == sep_start {
        return None;
    }
    let (dy, end) = scan_number(bytes, i)?;
    if end != bytes.len() {
        return None;
    }
    Some((dx, dy))
}

struct StyledProps {
    fill: Option<DesignPaint>,
    stroke: Option<String>,
    stroke_width: Option<f64>,
    dash: Option<String>,
}

fn apply_style(node: &mut DesignNode, props: StyledProps) {
    node.fill = props.fill;
    node.stroke = props.stroke;
    node.stroke_width = props.stroke_width;
    node.dash = props.dash;
}

fn styled_props(s: &Style, warn: &mut dyn FnMut(String)) -> StyledProps {
    let op = num(s.get("opacity").map(String::as_str), 1.0);
    let fill_str = s.get("fill").map(String::as_str).unwrap_or("black");
    let fill = color_of(
        Some(fill_str),
        num(s.get("fill-opacity").map(String::as_str), 1.0) * op,
        &mut |msg| warn(msg),
    )
    .map(DesignPaint::Color);
    let stroke = color_of(
        s.get("stroke").map(String::as_str),
        num(s.get("stroke-opacity").map(String::as_str), 1.0) * op,
        &mut |msg| warn(msg),
    );
    let sw = num(s.get("stroke-width").map(String::as_str), 1.0);
    let stroke_width = stroke.as_ref().map(|_| round2(sw.clamp(0.0, 1000.0)));
    let dash = if stroke.is_some()
        && s.get("stroke-dasharray")
            .is_some_and(|d| !d.is_empty() && d != "none")
    {
        Some("dash".to_string())
    } else {
        None
    };
    StyledProps {
        fill,
        stroke,
        stroke_width,
        dash,
    }
}

fn make_path_node(
    pts: &[PathSeg],
    s: &Style,
    node_name: String,
    t: (f64, f64),
    next_id: &mut dyn FnMut() -> String,
    warn: &mut dyn FnMut(String),
) -> Option<DesignNode> {
    let all: Vec<(f64, f64)> = pts
        .iter()
        .flat_map(|seg| seg.pts.iter().map(|&(px, py)| (px + t.0, py + t.1)))
        .collect();
    if all.len() < 2 {
        return None;
    }
    let (bx, by, bw, bh) = bbox_of(&all);
    let mut k = 0usize;
    let d = pts
        .iter()
        .map(|seg| {
            let mut part = String::new();
            part.push(seg.cmd);
            let coords: Vec<String> = seg
                .pts
                .iter()
                .filter_map(|_| {
                    let pt = all.get(k).copied()?;
                    k += 1;
                    Some(format!("{} {}", fmt_num(pt.0 - bx), fmt_num(pt.1 - by)))
                })
                .collect();
            part.push_str(&coords.join(" "));
            part
        })
        .collect::<Vec<_>>()
        .join(" ");

    let mut node = DesignNode::empty(next_id(), DesignNodeType::Path);
    node.name = Some(node_name);
    node.x = round2(bx);
    node.y = round2(by);
    node.w = round2(bw);
    node.h = round2(bh);
    node.d = Some(d);
    apply_style(&mut node, styled_props(s, warn));
    if let Some(cap) = s.get("stroke-linecap").map(String::as_str)
        && matches!(cap, "round" | "square")
    {
        node.cap = Some(cap.to_string());
    }
    if let Some(join) = s.get("stroke-linejoin").map(String::as_str)
        && matches!(join, "round" | "bevel")
    {
        node.join = Some(join.to_string());
    }
    Some(node)
}

/// Imports an SVG string into a `Group` `DesignNode` at `(x, y)` plus deduplicated warnings.
pub fn import_svg(
    src: &str,
    mut next_id: impl FnMut() -> String,
    x: f64,
    y: f64,
    name: Option<&str>,
) -> Result<(DesignNode, Vec<String>), SvgImportError> {
    let svg = parse_svg(src)?;
    let mut warnings: Vec<String> = Vec::new();
    let mut warn_once: HashSet<String> = HashSet::new();

    let mut warn = |s: String| {
        if warn_once.insert(s.clone()) {
            warnings.push(s);
        }
    };

    let vb = nums(svg.attrs.get("viewBox").map(String::as_str).unwrap_or(""));
    let origin = if vb.len() == 4 {
        (-vb[0], -vb[1])
    } else {
        (0.0, 0.0)
    };

    let mut out: Vec<DesignNode> = Vec::new();
    let mut count = 0usize;

    fn visit(
        el: &SvgEl,
        inherited: &Style,
        mut t: (f64, f64),
        count: &mut usize,
        out: &mut Vec<DesignNode>,
        next_id: &mut dyn FnMut() -> String,
        warn: &mut dyn FnMut(String),
    ) -> Result<(), SvgImportError> {
        *count += 1;
        if *count > MAX_SVG_NODES {
            return Err(SvgImportError(format!(
                "the SVG has more than {MAX_SVG_NODES} elements"
            )));
        }
        let s = style_of(el, inherited);
        if let Some(tr) = el.attrs.get("transform")
            && !tr.is_empty()
        {
            let Some((dx, dy)) = parse_translate(tr) else {
                let snippet: String = tr.chars().take(40).collect();
                warn(format!(
                    "<{}> with transform \"{snippet}\" is skipped (only translate is imported)",
                    el.name
                ));
                return Ok(());
            };
            t = (t.0 + dx, t.1 + dy);
        }
        if s.get("display").map(String::as_str) == Some("none")
            || s.get("visibility").map(String::as_str) == Some("hidden")
        {
            return Ok(());
        }
        let a = &el.attrs;
        match el.name.as_str() {
            "svg" | "g" | "a" => {
                for c in &el.children {
                    visit(c, &s, t, count, out, next_id, warn)?;
                }
            }
            "title" | "desc" | "metadata" => {}
            "rect" => {
                let w = num(a.get("width").map(String::as_str), 0.0);
                let h = num(a.get("height").map(String::as_str), 0.0);
                if !(w > 0.0 && h > 0.0) {
                    return Ok(());
                }
                let ry = num(a.get("ry").map(String::as_str), 0.0);
                let rx = num(a.get("rx").map(String::as_str), ry);
                let mut node = DesignNode::empty(next_id(), DesignNodeType::Shape);
                node.shape = Some(if rx > 0.0 { "roundRect" } else { "rect" }.to_string());
                node.name = Some(
                    a.get("id")
                        .cloned()
                        .unwrap_or_else(|| "Rectangle".to_string()),
                );
                node.x = round2(num(a.get("x").map(String::as_str), 0.0) + t.0);
                node.y = round2(num(a.get("y").map(String::as_str), 0.0) + t.1);
                node.w = round2(w);
                node.h = round2(h);
                if rx > 0.0 {
                    node.radius = Some(round2(rx.min(w / 2.0).min(h / 2.0)));
                }
                apply_style(&mut node, styled_props(&s, warn));
                out.push(node);
            }
            "circle" | "ellipse" => {
                let (rx, ry) = if el.name == "circle" {
                    let r = num(a.get("r").map(String::as_str), 0.0);
                    (r, r)
                } else {
                    (
                        num(a.get("rx").map(String::as_str), 0.0),
                        num(a.get("ry").map(String::as_str), 0.0),
                    )
                };
                if !(rx > 0.0 && ry > 0.0) {
                    return Ok(());
                }
                let mut node = DesignNode::empty(next_id(), DesignNodeType::Shape);
                node.shape = Some("ellipse".to_string());
                node.name = Some(
                    a.get("id")
                        .cloned()
                        .unwrap_or_else(|| "Ellipse".to_string()),
                );
                node.x = round2(num(a.get("cx").map(String::as_str), 0.0) - rx + t.0);
                node.y = round2(num(a.get("cy").map(String::as_str), 0.0) - ry + t.1);
                node.w = round2(2.0 * rx);
                node.h = round2(2.0 * ry);
                apply_style(&mut node, styled_props(&s, warn));
                out.push(node);
            }
            "line" => {
                let segs = vec![
                    PathSeg {
                        cmd: 'M',
                        pts: vec![(
                            num(a.get("x1").map(String::as_str), 0.0),
                            num(a.get("y1").map(String::as_str), 0.0),
                        )],
                    },
                    PathSeg {
                        cmd: 'L',
                        pts: vec![(
                            num(a.get("x2").map(String::as_str), 0.0),
                            num(a.get("y2").map(String::as_str), 0.0),
                        )],
                    },
                ];
                let mut line_style = s.clone();
                line_style.insert("fill".to_string(), "none".to_string());
                let node_name = a.get("id").cloned().unwrap_or_else(|| "Line".to_string());
                if let Some(n) = make_path_node(&segs, &line_style, node_name, t, next_id, warn) {
                    out.push(n);
                }
            }
            "polyline" | "polygon" => {
                let v = nums(a.get("points").map(String::as_str).unwrap_or(""));
                let mut segs: Vec<PathSeg> = Vec::new();
                let mut k = 0;
                while k + 1 < v.len() {
                    segs.push(PathSeg {
                        cmd: if k == 0 { 'M' } else { 'L' },
                        pts: vec![(v[k], v[k + 1])],
                    });
                    k += 2;
                }
                if el.name == "polygon" {
                    segs.push(PathSeg {
                        cmd: 'Z',
                        pts: Vec::new(),
                    });
                }
                let mut poly_style = s.clone();
                if el.name == "polyline" && !poly_style.contains_key("fill") {
                    poly_style.insert("fill".to_string(), "none".to_string());
                }
                let default_name = if el.name == "polygon" {
                    "Polygon"
                } else {
                    "Polyline"
                };
                let node_name = a
                    .get("id")
                    .cloned()
                    .unwrap_or_else(|| default_name.to_string());
                if let Some(n) = make_path_node(&segs, &poly_style, node_name, t, next_id, warn) {
                    out.push(n);
                }
            }
            "path" => {
                if let Some(d) = a.get("d")
                    && !d.is_empty()
                {
                    let segs = abs_path(d, &mut |msg| warn(msg))?;
                    let node_name = a.get("id").cloned().unwrap_or_else(|| "Path".to_string());
                    if let Some(n) = make_path_node(&segs, &s, node_name, t, next_id, warn) {
                        out.push(n);
                    }
                }
            }
            "text" => {
                let mut raw = el.text.clone();
                for c in &el.children {
                    raw.push_str(&c.text);
                }
                let text = raw.split_whitespace().collect::<Vec<_>>().join(" ");
                if text.is_empty() {
                    return Ok(());
                }
                if a.get("text-anchor")
                    .is_some_and(|ta| !ta.is_empty() && ta != "start")
                {
                    warn("text-anchor is imported as start".to_string());
                }
                let size = num(s.get("font-size").map(String::as_str), 16.0).clamp(1.0, 400.0);
                let wt = if s.get("font-weight").map(String::as_str) == Some("bold") {
                    700.0
                } else {
                    (num(s.get("font-weight").map(String::as_str), 400.0) / 100.0).round() * 100.0
                };
                let weight = [400i32, 500, 600, 700].into_iter().fold(400i32, |b, c| {
                    if (c as f64 - wt).abs() < (b as f64 - wt).abs() {
                        c
                    } else {
                        b
                    }
                });
                let fill_str = s.get("fill").map(String::as_str).unwrap_or("black");
                let color = color_of(
                    Some(fill_str),
                    num(s.get("fill-opacity").map(String::as_str), 1.0)
                        * num(s.get("opacity").map(String::as_str), 1.0),
                    &mut |msg| warn(msg),
                );
                let x0 = num(
                    a.get("x")
                        .or_else(|| el.children.first().and_then(|c| c.attrs.get("x")))
                        .map(String::as_str),
                    0.0,
                );
                let y0 = num(
                    a.get("y")
                        .or_else(|| el.children.first().and_then(|c| c.attrs.get("y")))
                        .map(String::as_str),
                    0.0,
                );
                // SVG's y is the baseline; a text node's box starts at the line's top.
                let mut node = DesignNode::empty(next_id(), DesignNodeType::Text);
                node.name = Some(text.chars().take(40).collect());
                node.x = round2(x0 + t.0);
                node.y = round2(y0 - size * 0.97 + t.1);
                node.w = 1.0;
                node.h = round2(size * 1.2);
                node.sizing = Some(DesignSizing {
                    w: Some("hug".to_string()),
                    h: Some("hug".to_string()),
                });
                node.paragraphs = Some(vec![DesignParagraph {
                    runs: vec![DesignRun {
                        text: text.chars().take(5000).collect(),
                        size: round2(size),
                        weight: if weight != 400 { Some(weight) } else { None },
                        bold: None,
                        italic: None,
                        underline: None,
                        strike: None,
                        color,
                        highlight: None,
                    }],
                    align: None,
                    bullet: None,
                    level: None,
                    space_before: None,
                    line_spacing: None,
                }]);
                out.push(node);
            }
            _ => {
                warn(format!("<{}> isn't imported", el.name));
            }
        }
        Ok(())
    }

    visit(
        &svg,
        &HashMap::new(),
        origin,
        &mut count,
        &mut out,
        &mut next_id,
        &mut warn,
    )?;

    if out.is_empty() {
        return Err(SvgImportError(
            "the SVG has nothing that can be imported (rect, circle, ellipse, line, polyline, polygon, path or text)"
                .to_string(),
        ));
    }

    // The group's box is its children's; children are relative to it.
    let mut x0 = f64::INFINITY;
    let mut y0 = f64::INFINITY;
    let mut x1 = f64::NEG_INFINITY;
    let mut y1 = f64::NEG_INFINITY;
    for n in &out {
        let (nx, ny, nw, nh) = if n.node_type == DesignNodeType::Connector {
            (0.0, 0.0, 0.0, 0.0)
        } else {
            (n.x, n.y, n.w, n.h)
        };
        x0 = x0.min(nx);
        y0 = y0.min(ny);
        x1 = x1.max(nx + nw);
        y1 = y1.max(ny + nh);
    }

    for n in &mut out {
        if n.node_type != DesignNodeType::Connector {
            n.x = round2(n.x - x0);
            n.y = round2(n.y - y0);
        }
    }

    let mut group = DesignNode::empty(next_id(), DesignNodeType::Group);
    group.name = Some(name.unwrap_or("Imported SVG").to_string());
    group.x = round2(x);
    group.y = round2(y);
    group.w = round2((x1 - x0).max(1.0));
    group.h = round2((y1 - y0).max(1.0));
    group.children = Some(out);

    Ok((group, warnings))
}
