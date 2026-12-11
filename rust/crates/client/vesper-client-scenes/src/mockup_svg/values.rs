//! Value grammars of Mockup SVG profile v1 (`docs/dev/mockup-svg-profile.md`), shared by the
//! validator, simplifier, document inspector and Swift renderer adapter.

use std::collections::HashMap;
use std::f64::consts::PI;
use std::sync::LazyLock;

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Enum)]
pub enum MsLength {
    Number { value: f64 },
    Percent { value: f64 },
}

impl MsLength {
    pub fn resolve(self, base: f64) -> f64 {
        match self {
            MsLength::Number { value } => value,
            MsLength::Percent { value } => value / 100.0 * base,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct MsRgba {
    pub r: f64,
    pub g: f64,
    pub b: f64,
    pub a: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Enum)]
pub enum MsColor {
    Rgba { rgba: MsRgba },
    CurrentColor,
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Enum)]
pub enum MsPaintFallback {
    None,
    Color { color: MsColor },
}

#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum MsPaint {
    None,
    Color {
        color: MsColor,
    },
    Url {
        id: String,
        fallback: Option<MsPaintFallback>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct MsAspectRatio {
    pub align_x: Option<f64>,
    pub align_y: Option<f64>,
    pub slice: bool,
}

impl MsAspectRatio {
    pub fn default_ratio() -> Self {
        Self {
            align_x: Some(0.5),
            align_y: Some(0.5),
            slice: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct MsRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct MsPoint {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct MsAffineTransform {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub tx: f64,
    pub ty: f64,
}

impl MsAffineTransform {
    pub fn identity() -> Self {
        Self {
            a: 1.0,
            b: 0.0,
            c: 0.0,
            d: 1.0,
            tx: 0.0,
            ty: 0.0,
        }
    }

    pub fn translation(tx: f64, ty: f64) -> Self {
        Self {
            a: 1.0,
            b: 0.0,
            c: 0.0,
            d: 1.0,
            tx,
            ty,
        }
    }

    pub fn scale(sx: f64, sy: f64) -> Self {
        Self {
            a: sx,
            b: 0.0,
            c: 0.0,
            d: sy,
            tx: 0.0,
            ty: 0.0,
        }
    }

    pub fn rotation(rad: f64) -> Self {
        let (s, c) = rad.sin_cos();
        Self {
            a: c,
            b: s,
            c: -s,
            d: c,
            tx: 0.0,
            ty: 0.0,
        }
    }

    /// Matches CoreGraphics `self.concatenating(other)`: applies `self` first, then `other`.
    pub fn concatenating(self, other: Self) -> Self {
        Self {
            a: self.a * other.a + self.b * other.c,
            b: self.a * other.b + self.b * other.d,
            c: self.c * other.a + self.d * other.c,
            d: self.c * other.b + self.d * other.d,
            tx: self.tx * other.a + self.ty * other.c + other.tx,
            ty: self.tx * other.b + self.ty * other.d + other.ty,
        }
    }
}

/// Trims horizontal whitespace (matches Swift `.trimmingCharacters(in: .whitespaces)`).
fn trim_spaces(s: &str) -> &str {
    s.trim_matches(|c: char| c == ' ' || c == '\t' || (c.is_whitespace() && c != '\n' && c != '\r'))
}

// MARK: Numbers and lengths

pub(crate) fn parse_number(raw: &str) -> Option<f64> {
    let mut s = Scanner::new(raw);
    s.skip_space();
    let v = s.number()?;
    s.skip_space();
    if s.at_end() { Some(v) } else { None }
}

pub(crate) fn parse_length(raw: &str, percent: bool) -> Option<MsLength> {
    let mut s = Scanner::new(raw);
    s.skip_space();
    let v = s.number()?;
    let mut out = MsLength::Number { value: v };
    if s.consume_ci("px") {
        // already Number
    } else if percent && s.consume("%") {
        out = MsLength::Percent { value: v };
    }
    s.skip_space();
    if s.at_end() { Some(out) } else { None }
}

pub(crate) fn parse_number_list(raw: &str) -> Option<Vec<f64>> {
    let mut s = Scanner::new(raw);
    let mut out = Vec::new();
    s.skip_space();
    while !s.at_end() {
        let v = s.number()?;
        out.push(v);
        s.skip_comma_space();
    }
    if trim_spaces(raw).ends_with(',') {
        return None;
    }
    Some(out)
}

pub(crate) fn parse_view_box(raw: &str) -> Option<MsRect> {
    let v = parse_number_list(raw)?;
    if v.len() != 4 || v[2] < 0.0 || v[3] < 0.0 {
        return None;
    }
    Some(MsRect {
        x: v[0],
        y: v[1],
        width: v[2],
        height: v[3],
    })
}

pub(crate) fn parse_points(raw: &str) -> Option<Vec<MsPoint>> {
    let v = parse_number_list(raw)?;
    if !v.len().is_multiple_of(2) {
        return None;
    }
    Some(
        v.as_chunks::<2>()
            .0
            .iter()
            .map(|c| MsPoint { x: c[0], y: c[1] })
            .collect(),
    )
}

pub(crate) fn parse_dash_array(raw: &str) -> Option<Vec<f64>> {
    let t = trim_spaces(raw);
    if t.eq_ignore_ascii_case("none") {
        return Some(Vec::new());
    }
    let mut out = Vec::new();
    for part in t.split([',', ' ']).filter(|p| !p.is_empty()) {
        match parse_length(part, false) {
            Some(MsLength::Number { value }) if value >= 0.0 => out.push(value),
            _ => return None,
        }
    }
    if out.is_empty() || t.ends_with(',') || t.starts_with(',') {
        return None;
    }
    Some(out)
}

pub(crate) fn parse_font_weight(raw: &str) -> Option<String> {
    let k = trim_spaces(raw).to_ascii_lowercase();
    if matches!(k.as_str(), "normal" | "bold" | "bolder" | "lighter") {
        return Some(k);
    }
    let v: i32 = k.parse().ok()?;
    if (100..=900).contains(&v) && v % 100 == 0 {
        Some(k)
    } else {
        None
    }
}

pub(crate) fn parse_aspect_ratio(raw: &str) -> Option<MsAspectRatio> {
    let parts: Vec<&str> = raw.split(' ').filter(|p| !p.is_empty()).collect();
    if parts.is_empty() || parts.len() > 2 {
        return None;
    }
    let slice = if parts.len() == 2 {
        match parts[1] {
            "meet" => false,
            "slice" => true,
            _ => return None,
        }
    } else {
        false
    };
    if parts[0] == "none" {
        return Some(MsAspectRatio {
            align_x: None,
            align_y: None,
            slice,
        });
    }
    let a = parts[0];
    if a.len() != 8 || !a.starts_with('x') || !a[4..].starts_with('Y') {
        return None;
    }
    let frac = |s: &str| match s {
        "Min" => Some(0.0),
        "Mid" => Some(0.5),
        "Max" => Some(1.0),
        _ => None,
    };
    let x = frac(&a[1..4])?;
    let y = frac(&a[5..8])?;
    Some(MsAspectRatio {
        align_x: Some(x),
        align_y: Some(y),
        slice,
    })
}

// MARK: Colours and paint

pub(crate) fn parse_color(raw: &str) -> Option<MsColor> {
    let t = trim_spaces(raw);
    let lower = t.to_ascii_lowercase();
    if lower == "currentcolor" {
        return Some(MsColor::CurrentColor);
    }
    if lower == "transparent" {
        return Some(MsColor::Rgba {
            rgba: MsRgba {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            },
        });
    }
    if let Some(&hex) = NAMED_COLORS.get(lower.as_str()) {
        return Some(MsColor::Rgba { rgba: rgb24(hex) });
    }
    if let Some(rest) = lower.strip_prefix('#') {
        return hex_color(rest).map(|rgba| MsColor::Rgba { rgba });
    }
    if let (Some(open), true) = (lower.find('('), lower.ends_with(')')) {
        let fn_name = &lower[..open];
        let args = &lower[open + 1..lower.len() - 1];
        match fn_name {
            "rgb" | "rgba" => return rgb_function(args).map(|rgba| MsColor::Rgba { rgba }),
            "hsl" | "hsla" => return hsl_function(args).map(|rgba| MsColor::Rgba { rgba }),
            _ => return None,
        }
    }
    None
}

pub(crate) fn parse_paint(raw: &str) -> Option<MsPaint> {
    let t = trim_spaces(raw);
    if t.eq_ignore_ascii_case("none") {
        return Some(MsPaint::None);
    }
    if t.len() >= 4 && t[..4].eq_ignore_ascii_case("url(") {
        let close = t.find(')')?;
        let id = url_target(&t[4..close])?;
        let rest = trim_spaces(&t[close + 1..]);
        if rest.is_empty() {
            return Some(MsPaint::Url { id, fallback: None });
        }
        if rest.eq_ignore_ascii_case("none") {
            return Some(MsPaint::Url {
                id,
                fallback: Some(MsPaintFallback::None),
            });
        }
        let color = parse_color(rest)?;
        return Some(MsPaint::Url {
            id,
            fallback: Some(MsPaintFallback::Color { color }),
        });
    }
    parse_color(t).map(|color| MsPaint::Color { color })
}

pub(crate) fn parse_reference(raw: &str) -> Option<String> {
    let t = trim_spaces(raw);
    if t.eq_ignore_ascii_case("none") {
        return Some(String::new());
    }
    if t.len() >= 5 && t[..4].eq_ignore_ascii_case("url(") && t.ends_with(')') {
        return url_target(&t[4..t.len() - 1]);
    }
    None
}

pub(crate) fn parse_fragment(raw: &str) -> Option<String> {
    let t = trim_spaces(raw);
    let rest = t.strip_prefix('#')?;
    if rest.is_empty() {
        return None;
    }
    Some(rest.to_string())
}

fn url_target(inner: &str) -> Option<String> {
    let mut s = trim_spaces(inner);
    if s.len() >= 2 {
        let bytes = s.as_bytes();
        if (bytes[0] == b'"' || bytes[0] == b'\'') && bytes[bytes.len() - 1] == bytes[0] {
            s = &s[1..s.len() - 1];
        }
    }
    let rest = s.strip_prefix('#')?;
    if rest.is_empty() || rest.contains([' ', '(', ')']) {
        return None;
    }
    Some(rest.to_string())
}

fn rgb24(v: u32) -> MsRgba {
    MsRgba {
        r: ((v >> 16) & 0xFF) as f64 / 255.0,
        g: ((v >> 8) & 0xFF) as f64 / 255.0,
        b: (v & 0xFF) as f64 / 255.0,
        a: 1.0,
    }
}

fn hex_color(h: &str) -> Option<MsRgba> {
    if !matches!(h.len(), 3 | 4 | 6 | 8) || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let digits: Vec<f64> = h
        .bytes()
        .map(|b| match b {
            b'0'..=b'9' => (b - b'0') as f64,
            b'a'..=b'f' => (b - b'a' + 10) as f64,
            b'A'..=b'F' => (b - b'A' + 10) as f64,
            _ => 0.0,
        })
        .collect();
    if h.len() <= 4 {
        return Some(MsRgba {
            r: digits[0] * 17.0 / 255.0,
            g: digits[1] * 17.0 / 255.0,
            b: digits[2] * 17.0 / 255.0,
            a: if h.len() == 4 {
                digits[3] * 17.0 / 255.0
            } else {
                1.0
            },
        });
    }
    let byte = |i: usize| (digits[i] * 16.0 + digits[i + 1]) / 255.0;
    Some(MsRgba {
        r: byte(0),
        g: byte(2),
        b: byte(4),
        a: if h.len() == 8 { byte(6) } else { 1.0 },
    })
}

fn color_arguments(args: &str) -> Option<(Vec<String>, Option<String>)> {
    if args.contains(',') {
        if args.contains('/') {
            return None;
        }
        let parts: Vec<String> = args
            .split(',')
            .map(|p| trim_spaces(p).to_string())
            .collect();
        if (parts.len() != 3 && parts.len() != 4)
            || parts.iter().any(|p| p.is_empty() || p.contains(' '))
        {
            return None;
        }
        let alpha = if parts.len() == 4 {
            Some(parts[3].clone())
        } else {
            None
        };
        return Some((parts[..3].to_vec(), alpha));
    }
    let halves: Vec<&str> = args.split('/').collect();
    if halves.len() > 2 {
        return None;
    }
    let parts: Vec<String> = halves[0]
        .split(' ')
        .filter(|p| !p.is_empty())
        .map(String::from)
        .collect();
    if parts.len() != 3 {
        return None;
    }
    let alpha = if halves.len() == 2 {
        let a: Vec<&str> = halves[1].split(' ').filter(|p| !p.is_empty()).collect();
        if a.len() != 1 {
            return None;
        }
        Some(a[0].to_string())
    } else {
        None
    };
    Some((parts, alpha))
}

fn alpha_value(s: Option<&str>) -> Option<f64> {
    let Some(s) = s else { return Some(1.0) };
    match parse_length(s, true) {
        Some(MsLength::Number { value }) => Some(value.clamp(0.0, 1.0)),
        Some(MsLength::Percent { value }) => Some((value / 100.0).clamp(0.0, 1.0)),
        None => None,
    }
}

fn rgb_function(args: &str) -> Option<MsRgba> {
    let (parts, alpha_raw) = color_arguments(args)?;
    let a = alpha_value(alpha_raw.as_deref())?;
    let mut c = Vec::with_capacity(3);
    for p in &parts {
        let mut s = Scanner::new(p);
        let v = s.number()?;
        if s.consume("%") {
            c.push(v / 100.0);
        } else {
            c.push(v / 255.0);
        }
        if !s.at_end() {
            return None;
        }
    }
    Some(MsRgba {
        r: c[0].clamp(0.0, 1.0),
        g: c[1].clamp(0.0, 1.0),
        b: c[2].clamp(0.0, 1.0),
        a,
    })
}

fn hsl_function(args: &str) -> Option<MsRgba> {
    let (parts, alpha_raw) = color_arguments(args)?;
    let a = alpha_value(alpha_raw.as_deref())?;
    let commas = args.contains(',');
    let mut hs = Scanner::new(&parts[0]);
    let mut h = hs.number()?;
    let units = [
        ("deg", 1.0),
        ("grad", 0.9),
        ("rad", 180.0 / PI),
        ("turn", 360.0),
    ];
    for (unit, scale) in units {
        if hs.consume_ci(unit) {
            h *= scale;
            break;
        }
    }
    if !hs.at_end() {
        return None;
    }
    let fraction = |p: &str| -> Option<f64> {
        let mut s = Scanner::new(p);
        let v = s.number()?;
        let is_percent = s.consume("%");
        if !s.at_end() || (!is_percent && commas) {
            return None;
        }
        Some((v / 100.0).clamp(0.0, 1.0))
    };
    let sat = fraction(&parts[1])?;
    let light = fraction(&parts[2])?;
    h = ((h % 360.0) + 360.0) % 360.0 / 360.0;
    let hue = |mut t: f64, m1: f64, m2: f64| -> f64 {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t * 6.0 < 1.0 {
            return m1 + (m2 - m1) * t * 6.0;
        }
        if t * 2.0 < 1.0 {
            return m2;
        }
        if t * 3.0 < 2.0 {
            return m1 + (m2 - m1) * (2.0 / 3.0 - t) * 6.0;
        }
        m1
    };
    let m2 = if light <= 0.5 {
        light * (sat + 1.0)
    } else {
        light + sat - light * sat
    };
    let m1 = light * 2.0 - m2;
    Some(MsRgba {
        r: hue(h + 1.0 / 3.0, m1, m2),
        g: hue(h, m1, m2),
        b: hue(h - 1.0 / 3.0, m1, m2),
        a,
    })
}

// MARK: Transforms

pub(crate) fn parse_transform(raw: &str) -> Option<MsAffineTransform> {
    let mut s = Scanner::new(raw);
    let mut result = MsAffineTransform::identity();
    s.skip_space();
    let mut first = true;
    while !s.at_end() {
        if !first {
            s.skip_comma_space();
        }
        first = false;
        let name = s.identifier()?;
        s.skip_space();
        if !s.consume("(") {
            return None;
        }
        let mut args = Vec::new();
        s.skip_space();
        while !s.consume(")") {
            let v = s.number()?;
            args.push(v);
            s.skip_comma_space();
        }
        let t = match (name.as_str(), args.len()) {
            ("matrix", 6) => MsAffineTransform {
                a: args[0],
                b: args[1],
                c: args[2],
                d: args[3],
                tx: args[4],
                ty: args[5],
            },
            ("translate", 1) => MsAffineTransform::translation(args[0], 0.0),
            ("translate", 2) => MsAffineTransform::translation(args[0], args[1]),
            ("scale", 1) => MsAffineTransform::scale(args[0], args[0]),
            ("scale", 2) => MsAffineTransform::scale(args[0], args[1]),
            ("rotate", 1) => MsAffineTransform::rotation(args[0] * PI / 180.0),
            ("rotate", 3) => MsAffineTransform::translation(-args[1], -args[2])
                .concatenating(MsAffineTransform::rotation(args[0] * PI / 180.0))
                .concatenating(MsAffineTransform::translation(args[1], args[2])),
            ("skewX", 1) => MsAffineTransform {
                a: 1.0,
                b: 0.0,
                c: (args[0] * PI / 180.0).tan(),
                d: 1.0,
                tx: 0.0,
                ty: 0.0,
            },
            ("skewY", 1) => MsAffineTransform {
                a: 1.0,
                b: (args[0] * PI / 180.0).tan(),
                c: 0.0,
                d: 1.0,
                tx: 0.0,
                ty: 0.0,
            },
            _ => return None,
        };
        result = t.concatenating(result);
        s.skip_space();
    }
    Some(result)
}

// MARK: Data URIs

pub(crate) fn parse_image_data(raw: &str) -> Option<Vec<u8>> {
    let t = trim_spaces(raw);
    let prefixes = [
        "data:image/png;base64,",
        "data:image/jpeg;base64,",
        "data:image/gif;base64,",
        "data:image/webp;base64,",
    ];
    let lower = t.to_ascii_lowercase();
    let prefix = prefixes.iter().find(|p| lower.starts_with(**p))?;
    let body = &t[prefix.len()..];
    if !body
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b' '))
    {
        return None;
    }
    let mut compact: Vec<u8> = body.bytes().filter(|&b| b != b' ').collect();
    let pad = (4 - compact.len() % 4) % 4;
    compact.extend(std::iter::repeat_n(b'=', pad));
    decode_base64(&compact)
}

fn decode_base64(input: &[u8]) -> Option<Vec<u8>> {
    if !input.len().is_multiple_of(4) {
        return None;
    }
    let val = |b: u8| -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity(input.len() / 4 * 3);
    for (idx, chunk) in input.as_chunks::<4>().0.iter().enumerate() {
        let is_last = (idx + 1) * 4 == input.len();
        let b0 = val(chunk[0])?;
        let b1 = val(chunk[1])?;
        if chunk[2] == b'=' {
            if !is_last || chunk[3] != b'=' {
                return None;
            }
            out.push((b0 << 2) | (b1 >> 4));
        } else if chunk[3] == b'=' {
            if !is_last {
                return None;
            }
            let b2 = val(chunk[2])?;
            out.push((b0 << 2) | (b1 >> 4));
            out.push((b1 << 4) | (b2 >> 2));
        } else {
            let b2 = val(chunk[2])?;
            let b3 = val(chunk[3])?;
            out.push((b0 << 2) | (b1 >> 4));
            out.push((b1 << 4) | (b2 >> 2));
            out.push((b2 << 6) | b3);
        }
    }
    Some(out)
}

// MARK: Path data validation

pub(crate) fn is_valid_path_data(d: &str) -> bool {
    let mut s = Scanner::new(d);
    s.skip_space();
    let mut first = true;
    while !s.at_end() {
        s.skip_comma_space();
        let Some(c) = s.peek() else { break };
        if !c.is_ascii_alphabetic() {
            return false;
        }
        let upper = c & !0x20;
        let arity = match upper {
            b'M' | b'L' | b'T' => 2,
            b'H' | b'V' => 1,
            b'C' => 6,
            b'S' | b'Q' => 4,
            b'A' => 7,
            b'Z' => 0,
            _ => return false,
        };
        if first && upper != b'M' {
            return false;
        }
        first = false;
        s.i += 1;
        if arity == 0 {
            continue;
        }
        let mut groups = 0;
        loop {
            s.skip_comma_space();
            let Some(next) = s.peek() else { break };
            if next.is_ascii_alphabetic() && next != b'e' && next != b'E' {
                break;
            }
            for k in 0..arity {
                s.skip_comma_space();
                if upper == b'A' && (k == 3 || k == 4) {
                    if s.flag().is_none() {
                        return false;
                    }
                } else if s.number().is_none() {
                    return false;
                }
            }
            groups += 1;
        }
        if groups == 0 {
            return false;
        }
    }
    true
}

// MARK: Scanner

pub(crate) struct Scanner<'a> {
    b: &'a [u8],
    pub i: usize,
}

impl<'a> Scanner<'a> {
    pub fn new(s: &'a str) -> Self {
        Self {
            b: s.as_bytes(),
            i: 0,
        }
    }

    pub fn at_end(&self) -> bool {
        self.i >= self.b.len()
    }

    pub fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }

    fn is_space(c: u8) -> bool {
        matches!(c, 0x20 | 0x09 | 0x0A | 0x0D | 0x0C)
    }

    pub fn skip_space(&mut self) {
        while let Some(c) = self.peek() {
            if Self::is_space(c) {
                self.i += 1;
            } else {
                break;
            }
        }
    }

    pub fn skip_comma_space(&mut self) {
        self.skip_space();
        if self.peek() == Some(b',') {
            self.i += 1;
            self.skip_space();
        }
    }

    pub fn consume(&mut self, literal: &str) -> bool {
        let l = literal.as_bytes();
        if self.i + l.len() <= self.b.len() && &self.b[self.i..self.i + l.len()] == l {
            self.i += l.len();
            true
        } else {
            false
        }
    }

    pub fn consume_ci(&mut self, literal: &str) -> bool {
        let l = literal.as_bytes();
        if self.i + l.len() > self.b.len()
            || !self.b[self.i..self.i + l.len()].eq_ignore_ascii_case(l)
        {
            return false;
        }
        self.i += l.len();
        true
    }

    pub fn identifier(&mut self) -> Option<String> {
        let start = self.i;
        while let Some(c) = self.peek() {
            if c.is_ascii_alphabetic() {
                self.i += 1;
            } else {
                break;
            }
        }
        if self.i > start {
            Some(String::from_utf8_lossy(&self.b[start..self.i]).into_owned())
        } else {
            None
        }
    }

    pub fn number(&mut self) -> Option<f64> {
        let start = self.i;
        if matches!(self.peek(), Some(b'+' | b'-')) {
            self.i += 1;
        }
        let mut digits = 0usize;
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() {
                self.i += 1;
                digits += 1;
            } else {
                break;
            }
        }
        if self.peek() == Some(b'.') {
            let dot = self.i;
            self.i += 1;
            let mut frac = 0usize;
            while let Some(c) = self.peek() {
                if c.is_ascii_digit() {
                    self.i += 1;
                    frac += 1;
                } else {
                    break;
                }
            }
            if frac == 0 {
                self.i = dot;
            }
            digits += frac;
        }
        if digits == 0 {
            self.i = start;
            return None;
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            let mut k = self.i + 1;
            if k < self.b.len() && matches!(self.b[k], b'+' | b'-') {
                k += 1;
            }
            if k < self.b.len() && self.b[k].is_ascii_digit() {
                self.i = k;
                while let Some(c) = self.peek() {
                    if c.is_ascii_digit() {
                        self.i += 1;
                    } else {
                        break;
                    }
                }
            }
        }
        let s = std::str::from_utf8(&self.b[start..self.i]).ok()?;
        let v: f64 = s.parse().ok()?;
        if !v.is_finite() {
            self.i = start;
            return None;
        }
        Some(v)
    }

    pub fn flag(&mut self) -> Option<bool> {
        match self.peek() {
            Some(b'0') => {
                self.i += 1;
                Some(false)
            }
            Some(b'1') => {
                self.i += 1;
                Some(true)
            }
            _ => None,
        }
    }
}

// MARK: Named colours

static NAMED_COLORS: LazyLock<HashMap<&'static str, u32>> = LazyLock::new(|| {
    HashMap::from([
        ("aliceblue", 0xF0F8FF),
        ("antiquewhite", 0xFAEBD7),
        ("aqua", 0x00FFFF),
        ("aquamarine", 0x7FFFD4),
        ("azure", 0xF0FFFF),
        ("beige", 0xF5F5DC),
        ("bisque", 0xFFE4C4),
        ("black", 0x000000),
        ("blanchedalmond", 0xFFEBCD),
        ("blue", 0x0000FF),
        ("blueviolet", 0x8A2BE2),
        ("brown", 0xA52A2A),
        ("burlywood", 0xDEB887),
        ("cadetblue", 0x5F9EA0),
        ("chartreuse", 0x7FFF00),
        ("chocolate", 0xD2691E),
        ("coral", 0xFF7F50),
        ("cornflowerblue", 0x6495ED),
        ("cornsilk", 0xFFF8DC),
        ("crimson", 0xDC143C),
        ("cyan", 0x00FFFF),
        ("darkblue", 0x00008B),
        ("darkcyan", 0x008B8B),
        ("darkgoldenrod", 0xB8860B),
        ("darkgray", 0xA9A9A9),
        ("darkgreen", 0x006400),
        ("darkgrey", 0xA9A9A9),
        ("darkkhaki", 0xBDB76B),
        ("darkmagenta", 0x8B008B),
        ("darkolivegreen", 0x556B2F),
        ("darkorange", 0xFF8C00),
        ("darkorchid", 0x9932CC),
        ("darkred", 0x8B0000),
        ("darksalmon", 0xE9967A),
        ("darkseagreen", 0x8FBC8F),
        ("darkslateblue", 0x483D8B),
        ("darkslategray", 0x2F4F4F),
        ("darkslategrey", 0x2F4F4F),
        ("darkturquoise", 0x00CED1),
        ("darkviolet", 0x9400D3),
        ("deeppink", 0xFF1493),
        ("deepskyblue", 0x00BFFF),
        ("dimgray", 0x696969),
        ("dimgrey", 0x696969),
        ("dodgerblue", 0x1E90FF),
        ("firebrick", 0xB22222),
        ("floralwhite", 0xFFFAF0),
        ("forestgreen", 0x228B22),
        ("fuchsia", 0xFF00FF),
        ("gainsboro", 0xDCDCDC),
        ("ghostwhite", 0xF8F8FF),
        ("gold", 0xFFD700),
        ("goldenrod", 0xDAA520),
        ("gray", 0x808080),
        ("green", 0x008000),
        ("greenyellow", 0xADFF2F),
        ("grey", 0x808080),
        ("honeydew", 0xF0FFF0),
        ("hotpink", 0xFF69B4),
        ("indianred", 0xCD5C5C),
        ("indigo", 0x4B0082),
        ("ivory", 0xFFFFF0),
        ("khaki", 0xF0E68C),
        ("lavender", 0xE6E6FA),
        ("lavenderblush", 0xFFF0F5),
        ("lawngreen", 0x7CFC00),
        ("lemonchiffon", 0xFFFACD),
        ("lightblue", 0xADD8E6),
        ("lightcoral", 0xF08080),
        ("lightcyan", 0xE0FFFF),
        ("lightgoldenrodyellow", 0xFAFAD2),
        ("lightgray", 0xD3D3D3),
        ("lightgreen", 0x90EE90),
        ("lightgrey", 0xD3D3D3),
        ("lightpink", 0xFFB6C1),
        ("lightsalmon", 0xFFA07A),
        ("lightseagreen", 0x20B2AA),
        ("lightskyblue", 0x87CEFA),
        ("lightslategray", 0x778899),
        ("lightslategrey", 0x778899),
        ("lightsteelblue", 0xB0C4DE),
        ("lightyellow", 0xFFFFE0),
        ("lime", 0x00FF00),
        ("limegreen", 0x32CD32),
        ("linen", 0xFAF0E6),
        ("magenta", 0xFF00FF),
        ("maroon", 0x800000),
        ("mediumaquamarine", 0x66CDAA),
        ("mediumblue", 0x0000CD),
        ("mediumorchid", 0xBA55D3),
        ("mediumpurple", 0x9370DB),
        ("mediumseagreen", 0x3CB371),
        ("mediumslateblue", 0x7B68EE),
        ("mediumspringgreen", 0x00FA9A),
        ("mediumturquoise", 0x48D1CC),
        ("mediumvioletred", 0xC71585),
        ("midnightblue", 0x191970),
        ("mintcream", 0xF5FFFA),
        ("mistyrose", 0xFFE4E1),
        ("moccasin", 0xFFE4B5),
        ("navajowhite", 0xFFDEAD),
        ("navy", 0x000080),
        ("oldlace", 0xFDF5E6),
        ("olive", 0x808000),
        ("olivedrab", 0x6B8E23),
        ("orange", 0xFFA500),
        ("orangered", 0xFF4500),
        ("orchid", 0xDA70D6),
        ("palegoldenrod", 0xEEE8AA),
        ("palegreen", 0x98FB98),
        ("paleturquoise", 0xAFEEEE),
        ("palevioletred", 0xDB7093),
        ("papayawhip", 0xFFEFD5),
        ("peachpuff", 0xFFDAB9),
        ("peru", 0xCD853F),
        ("pink", 0xFFC0CB),
        ("plum", 0xDDA0DD),
        ("powderblue", 0xB0E0E6),
        ("purple", 0x800080),
        ("rebeccapurple", 0x663399),
        ("red", 0xFF0000),
        ("rosybrown", 0xBC8F8F),
        ("royalblue", 0x4169E1),
        ("saddlebrown", 0x8B4513),
        ("salmon", 0xFA8072),
        ("sandybrown", 0xF4A460),
        ("seagreen", 0x2E8B57),
        ("seashell", 0xFFF5EE),
        ("sienna", 0xA0522D),
        ("silver", 0xC0C0C0),
        ("skyblue", 0x87CEEB),
        ("slateblue", 0x6A5ACD),
        ("slategray", 0x708090),
        ("slategrey", 0x708090),
        ("snow", 0xFFFAFA),
        ("springgreen", 0x00FF7F),
        ("steelblue", 0x4682B4),
        ("tan", 0xD2B48C),
        ("teal", 0x008080),
        ("thistle", 0xD8BFD8),
        ("tomato", 0xFF6347),
        ("turquoise", 0x40E0D0),
        ("violet", 0xEE82EE),
        ("wheat", 0xF5DEB3),
        ("white", 0xFFFFFF),
        ("whitesmoke", 0xF5F5F5),
        ("yellow", 0xFFFF00),
        ("yellowgreen", 0x9ACD32),
    ])
});

// MARK: UniFFI exports

#[uniffi::export]
pub fn ms_parse_number(raw: String) -> Option<f64> {
    parse_number(&raw)
}

#[uniffi::export]
pub fn ms_parse_length(raw: String, percent: bool) -> Option<MsLength> {
    parse_length(&raw, percent)
}

#[uniffi::export]
pub fn ms_parse_number_list(raw: String) -> Option<Vec<f64>> {
    parse_number_list(&raw)
}

#[uniffi::export]
pub fn ms_parse_view_box(raw: String) -> Option<MsRect> {
    parse_view_box(&raw)
}

#[uniffi::export]
pub fn ms_parse_points(raw: String) -> Option<Vec<MsPoint>> {
    parse_points(&raw)
}

#[uniffi::export]
pub fn ms_parse_dash_array(raw: String) -> Option<Vec<f64>> {
    parse_dash_array(&raw)
}

#[uniffi::export]
pub fn ms_parse_font_weight(raw: String) -> Option<String> {
    parse_font_weight(&raw)
}

#[uniffi::export]
pub fn ms_parse_aspect_ratio(raw: String) -> Option<MsAspectRatio> {
    parse_aspect_ratio(&raw)
}

#[uniffi::export]
pub fn ms_parse_color(raw: String) -> Option<MsColor> {
    parse_color(&raw)
}

#[uniffi::export]
pub fn ms_parse_paint(raw: String) -> Option<MsPaint> {
    parse_paint(&raw)
}

#[uniffi::export]
pub fn ms_parse_reference(raw: String) -> Option<String> {
    parse_reference(&raw)
}

#[uniffi::export]
pub fn ms_parse_fragment(raw: String) -> Option<String> {
    parse_fragment(&raw)
}

#[uniffi::export]
pub fn ms_parse_transform(raw: String) -> Option<MsAffineTransform> {
    parse_transform(&raw)
}

#[uniffi::export]
pub fn ms_parse_image_data(raw: String) -> Option<Vec<u8>> {
    parse_image_data(&raw)
}

#[uniffi::export]
pub fn ms_is_valid_path_data(d: String) -> bool {
    is_valid_path_data(&d)
}
