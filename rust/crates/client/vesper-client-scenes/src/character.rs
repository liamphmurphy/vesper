//! Persona characters: the whitelist sanitizer for untrusted
//! persona-authored SVG, the rig vocabulary (`data-motion-*`, `data-show`, `data-pivot`,
//! `data-delay`, `data-speed`), the per-state node style resolver and the self-contained CSP page
//! the WebKit reference renders.
//!
//! The FFI is coarse: one call sanitizes a whole SVG into a tree, one call renders a whole page.
//! The shells call these when a character is built, never per frame.

mod html;
mod sanitize;
#[cfg(test)]
mod tests;
mod xml;

use std::fmt;
use std::sync::LazyLock;

use regex::Regex;

pub const SVG_NAMESPACE: &str = "http://www.w3.org/2000/svg";
pub const XLINK_NAMESPACE: &str = "http://www.w3.org/1999/xlink";

/// An error a fallible scenes export throws (Swift catches `ScError.Invalid(message:)`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Error)]
pub enum ScError {
    Invalid { message: String },
}

impl fmt::Display for ScError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ScError::Invalid { message } => f.write_str(message),
        }
    }
}

impl std::error::Error for ScError {}

/// A character's state: what the persona is doing, which picks each part's motion and
/// visibility. `StaticState` freezes every animation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum ScCharacterState {
    StaticState,
    Idle,
    Working,
    Thinking,
    Reading,
    Coding,
    Creating,
    NeedsYou,
}

impl ScCharacterState {
    /// The value the page's `data-pc-state` carries.
    fn raw_value(self) -> &'static str {
        match self {
            Self::StaticState => "static",
            Self::Idle => "idle",
            Self::Working => "working",
            Self::Thinking => "thinking",
            Self::Reading => "reading",
            Self::Coding => "coding",
            Self::Creating => "creating",
            Self::NeedsYou => "needs_you",
        }
    }

    fn is_work_state(self) -> bool {
        matches!(
            self,
            Self::Working | Self::Thinking | Self::Reading | Self::Coding | Self::Creating
        )
    }

    /// The `data-show` token that matches this state.
    fn show_token(self) -> &'static str {
        match self {
            Self::StaticState | Self::Idle => "idle",
            Self::Working => "working",
            Self::Thinking => "thinking",
            Self::Reading => "reading",
            Self::Coding => "coding",
            Self::Creating => "creating",
            Self::NeedsYou => "needs-you",
        }
    }

    fn motion_attribute_name(self) -> &'static str {
        match self {
            Self::Idle => "data-motion-idle",
            Self::Working => "data-motion-working",
            Self::Thinking => "data-motion-thinking",
            Self::Reading => "data-motion-reading",
            Self::Coding => "data-motion-coding",
            Self::Creating => "data-motion-creating",
            Self::NeedsYou => "data-motion-needs-you",
            Self::StaticState => "",
        }
    }
}

/// One attribute, as a name and its value. Lists of these are sorted by name.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ScAttr {
    pub name: String,
    pub value: String,
}

/// A sanitized element (or a `#text` node, whose `text` is set). `path` is the dotted index of
/// the node among its parent's parsed children, counting dropped ones; the root's is empty.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ScSvgNode {
    pub tag: String,
    pub attrs: Vec<ScAttr>,
    pub children: Vec<ScSvgNode>,
    pub text: Option<String>,
    pub path: String,
}

/// The sanitizer's result: the tree, or None when the SVG is rejected outright (not
/// well-formed, a DTD or entity declaration, a root that isn't an SVG-namespaced `<svg>`), and
/// how many elements it dropped.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ScSanitizedSvg {
    pub tree: Option<ScSvgNode>,
    pub skipped: i64,
}

/// How a node looks in a state. `motion` is a `CharacterMotion` raw value (never `none`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ScCharacterNodeStyle {
    pub motion: Option<String>,
    pub hidden: bool,
    /// `"Xpx Ypx"`.
    pub transform_origin: Option<String>,
    /// `"Ns"`.
    pub animation_delay: Option<String>,
    pub speed_multiplier: Option<String>,
}

// MARK: - Exports

/// Sanitizes a persona-authored character SVG: elements and attributes outside the whitelist are
/// dropped, ids and local references get `prefix`, and rig attributes are validated.
#[uniffi::export]
pub fn sanitize_persona_character_svg(svg: String, prefix: String) -> ScSanitizedSvg {
    sanitize::sanitize(&svg, &prefix)
}

/// The self-contained, strict-CSP HTML page with the web's `.persona-character` keyframes, or
/// None when the sanitizer rejects the SVG.
#[uniffi::export(default(clipped = false, reduce_motion = false))]
pub fn render_persona_character_html(
    svg: String,
    color: String,
    state: ScCharacterState,
    clipped: bool,
    reduce_motion: bool,
) -> Option<String> {
    html::render(&svg, &color, state, clipped, reduce_motion)
}

/// The motion, visibility, origin, delay and speed of a node with `attrs` in `state`.
#[uniffi::export]
pub fn resolve_persona_character_node_style(
    attrs: Vec<ScAttr>,
    state: ScCharacterState,
) -> ScCharacterNodeStyle {
    resolve_node_style(&attrs, state)
}

/// The states an SVG's rig reacts to (a `data-motion-<state>` attribute or a `data-show`
/// token), in `ScCharacterState` order.
#[uniffi::export]
pub fn detect_persona_character_states(svg: String) -> Vec<ScCharacterState> {
    detect_states(&svg)
}

/// `data-pivot="x y"` (both in 0...64) as a CSS `transform-origin`, `"Xpx Ypx"`.
#[uniffi::export]
pub fn parse_persona_character_pivot(raw: Option<String>) -> Option<String> {
    parse_pivot(raw.as_deref()?)
}

/// `data-delay` (seconds in -4...4, an optional `s`) as a CSS `animation-delay`, `"Ns"`.
#[uniffi::export]
pub fn parse_persona_character_delay(raw: Option<String>) -> Option<String> {
    parse_delay(raw.as_deref()?)
}

/// Whether `data-show` is one or more known state tokens.
#[uniffi::export]
pub fn is_valid_persona_character_show(raw: String) -> bool {
    is_valid_show(&raw)
}

// MARK: - Rig vocabulary

/// `CharacterMotion` raw values, `none` included.
const MOTIONS: &[&str] = &[
    "none", "breathe", "float", "blink", "glance", "tilt", "nod", "sway", "wag", "wag-fast", "tap",
    "type", "bounce", "wave", "scan", "orbit", "spark", "pulse", "shadow",
];

const SHOW_TOKENS: &[&str] = &[
    "idle",
    "working",
    "thinking",
    "reading",
    "coding",
    "creating",
    "needs-you",
];

const MOTION_ATTRIBUTES: &[&str] = &[
    "data-motion",
    "data-motion-idle",
    "data-motion-working",
    "data-motion-thinking",
    "data-motion-reading",
    "data-motion-coding",
    "data-motion-creating",
    "data-motion-needs-you",
];

fn is_motion(raw: &str) -> bool {
    MOTIONS.contains(&raw)
}

fn speed_multiplier(raw: &str) -> Option<Option<&'static str>> {
    match raw {
        "slow" => Some(Some("1.5")),
        "normal" => Some(None),
        "fast" => Some(Some("0.65")),
        _ => None,
    }
}

fn is_speed(raw: &str) -> bool {
    speed_multiplier(raw).is_some()
}

// MARK: - Attribute parsers

pub(crate) fn parse_pivot(raw: &str) -> Option<String> {
    let parts: Vec<&str> = raw.split_whitespace().collect();
    let [xs, ys] = parts.as_slice() else {
        return None;
    };
    let x = swift_double(xs)?;
    let y = swift_double(ys)?;
    if !(x.is_finite() && y.is_finite() && (0.0..=64.0).contains(&x) && (0.0..=64.0).contains(&y)) {
        return None;
    }
    Some(format!(
        "{}px {}px",
        format_js_number(x),
        format_js_number(y)
    ))
}

pub(crate) fn parse_delay(raw: &str) -> Option<String> {
    let mut s = raw.trim();
    if s.ends_with(['s', 'S']) {
        s = &s[..s.len() - 1];
    }
    if s.is_empty() {
        return None;
    }
    let n = swift_double(s)?;
    if !n.is_finite() || !(-4.0..=4.0).contains(&n) {
        return None;
    }
    Some(format!("{}s", format_js_number(n)))
}

pub(crate) fn is_valid_show(raw: &str) -> bool {
    let mut tokens = raw.split_whitespace().peekable();
    tokens.peek().is_some() && tokens.all(|t| SHOW_TOKENS.contains(&t))
}

fn attr<'a>(attrs: &'a [ScAttr], name: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|a| a.name == name)
        .map(|a| a.value.as_str())
}

pub(crate) fn resolve_node_style(
    attrs: &[ScAttr],
    state: ScCharacterState,
) -> ScCharacterNodeStyle {
    let mut hidden = false;
    if let Some(show) = attr(attrs, "data-show").filter(|s| !s.is_empty()) {
        let token = state.show_token();
        let matches = show
            .split_whitespace()
            .any(|t| t == token || (state.is_work_state() && t == "working"));
        if !matches {
            hidden = true;
        }
    }

    let mut chosen = None;
    if state != ScCharacterState::StaticState && !hidden {
        chosen = match state {
            ScCharacterState::Idle => attr(attrs, "data-motion-idle"),
            ScCharacterState::Working => attr(attrs, "data-motion-working"),
            ScCharacterState::NeedsYou => {
                attr(attrs, "data-motion-needs-you").or_else(|| attr(attrs, "data-motion-working"))
            }
            _ => attr(attrs, state.motion_attribute_name())
                .or_else(|| attr(attrs, "data-motion-working")),
        };
        if chosen.is_none() {
            chosen = attr(attrs, "data-motion");
        }
    }
    let motion = chosen
        .filter(|m| *m != "none" && is_motion(m))
        .map(str::to_owned);

    let transform_origin = attr(attrs, "data-pivot").and_then(parse_pivot);
    let mut animation_delay = None;
    let mut speed = None;
    if motion.is_some() {
        animation_delay = attr(attrs, "data-delay").and_then(parse_delay);
        speed = attr(attrs, "data-speed")
            .and_then(speed_multiplier)
            .flatten()
            .map(str::to_owned);
    }
    ScCharacterNodeStyle {
        motion,
        hidden,
        transform_origin,
        animation_delay,
        speed_multiplier: speed,
    }
}

/// ICU's `\s` (`[\t\n\f\r\p{Z}]`), which `NSRegularExpression` used; Rust's `\s` also takes
/// U+000B and U+0085.
const ICU_SPACE: &str = r"[\t\n\x0C\r\p{Z}]";

static DETECT_MOTION: LazyLock<Vec<(Regex, ScCharacterState)>> = LazyLock::new(|| {
    [
        ("data-motion-idle", ScCharacterState::Idle),
        ("data-motion-working", ScCharacterState::Working),
        ("data-motion-thinking", ScCharacterState::Thinking),
        ("data-motion-reading", ScCharacterState::Reading),
        ("data-motion-coding", ScCharacterState::Coding),
        ("data-motion-creating", ScCharacterState::Creating),
        ("data-motion-needs-you", ScCharacterState::NeedsYou),
    ]
    .into_iter()
    .map(|(name, state)| {
        let re = Regex::new(&format!(r"(?i)\b{}{ICU_SPACE}*=", regex::escape(name)))
            .expect("valid pattern");
        (re, state)
    })
    .collect()
});

static DETECT_SHOW: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r#"(?i)\bdata-show{ICU_SPACE}*={ICU_SPACE}*["']([^"']*)["']"#
    ))
    .expect("valid pattern")
});

pub(crate) fn detect_states(svg: &str) -> Vec<ScCharacterState> {
    let mut found = Vec::new();
    for (re, state) in DETECT_MOTION.iter() {
        if re.is_match(svg) {
            found.push(*state);
        }
    }
    for caps in DETECT_SHOW.captures_iter(svg) {
        for tok in caps[1].split_whitespace() {
            let state = match tok {
                "needs-you" => ScCharacterState::NeedsYou,
                "idle" => ScCharacterState::Idle,
                "working" => ScCharacterState::Working,
                "thinking" => ScCharacterState::Thinking,
                "reading" => ScCharacterState::Reading,
                "coding" => ScCharacterState::Coding,
                "creating" => ScCharacterState::Creating,
                _ => continue,
            };
            found.push(state);
        }
    }
    const ORDER: [ScCharacterState; 8] = [
        ScCharacterState::StaticState,
        ScCharacterState::Idle,
        ScCharacterState::Working,
        ScCharacterState::Thinking,
        ScCharacterState::Reading,
        ScCharacterState::Coding,
        ScCharacterState::Creating,
        ScCharacterState::NeedsYou,
    ];
    ORDER.into_iter().filter(|s| found.contains(s)).collect()
}

// MARK: - Attribute value cleaning

/// A whitelisted attribute's value as the sanitizer keeps it, or None to drop the attribute.
pub(crate) fn clean_attribute_value(key: &str, raw: &str, prefix: &str) -> Option<String> {
    let stripped: String = raw
        .chars()
        .filter(|c| !c.is_whitespace() && u32::from(*c) > 0x1F)
        .collect::<String>()
        .to_lowercase();
    if stripped.contains("javascript:") {
        return None;
    }

    if key == "id" {
        return is_valid_svg_identifier(raw).then(|| format!("{prefix}{raw}"));
    }
    if key == "href" {
        let target = raw.strip_prefix('#')?;
        return is_valid_svg_identifier(target).then(|| format!("#{prefix}{target}"));
    }
    if raw.to_ascii_lowercase().contains("url(") {
        let id = extract_url_fragment(raw.trim())?;
        return Some(format!("url(#{prefix}{id})"));
    }
    if MOTION_ATTRIBUTES.contains(&key) {
        return is_motion(raw).then(|| raw.to_owned());
    }
    match key {
        "data-part" => is_valid_part_name(raw).then(|| raw.to_owned()),
        "data-show" => is_valid_show(raw).then(|| raw.trim().to_owned()),
        "data-pivot" => parse_pivot(raw).map(|_| raw.trim().to_owned()),
        "data-delay" => parse_delay(raw).map(|_| raw.trim().to_owned()),
        "data-speed" => is_speed(raw).then(|| raw.to_owned()),
        _ => Some(raw.to_owned()),
    }
}

/// `#rrggbb`, or the slate fallback.
pub(crate) fn safe_hex_color(raw: &str) -> String {
    let trimmed = raw.trim();
    let valid = trimmed.len() == 7
        && trimmed.starts_with('#')
        && trimmed[1..].bytes().all(|b| b.is_ascii_hexdigit());
    if valid {
        trimmed.to_owned()
    } else {
        "#64748b".to_owned()
    }
}

fn is_valid_svg_identifier(raw: &str) -> bool {
    let mut chars = raw.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && raw
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '-'))
}

fn is_valid_part_name(raw: &str) -> bool {
    !raw.is_empty()
        && raw.chars().count() <= 32
        && raw
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn extract_url_fragment(trimmed: &str) -> Option<&str> {
    if !trimmed.to_lowercase().starts_with("url(") || !trimmed.ends_with(')') {
        return None;
    }
    // The first four characters are ASCII (`url(` in any case), so byte 4 is a boundary.
    let inner = trimmed.get(4..trimmed.len() - 1)?.trim();
    let id = inner.strip_prefix('#')?;
    is_valid_svg_identifier(id).then_some(id)
}

// MARK: - Numbers as Swift read and printed them

/// Swift's `Double(String)`: `strtod` in the C locale over the whole string (up to a NUL), no
/// leading whitespace, nil when the result overflows or underflows to zero (`ERANGE`).
pub(crate) fn swift_double(text: &str) -> Option<f64> {
    let s = text.split('\0').next().unwrap_or("");
    if s.is_empty() || matches!(s.as_bytes()[0], 9..=13 | 32) {
        return None;
    }
    let (negative, body) = match s.as_bytes()[0] {
        b'-' => (true, &s[1..]),
        b'+' => (false, &s[1..]),
        _ => (false, s),
    };
    let sign = if negative { -1.0 } else { 1.0 };
    let lower = body.to_ascii_lowercase();
    if lower == "inf" || lower == "infinity" {
        return Some(sign * f64::INFINITY);
    }
    if lower == "nan"
        || lower == "snan"
        || (lower.starts_with("nan(") && is_nan_payload(&lower[4..]))
    {
        return Some(f64::NAN);
    }
    let (magnitude, nonzero_digit) = if lower.starts_with("0x") {
        parse_hex_float(&body[2..])?
    } else {
        parse_decimal(body)?
    };
    if magnitude.is_infinite() || (magnitude == 0.0 && nonzero_digit) {
        return None; // ERANGE
    }
    Some(sign * magnitude)
}

fn is_nan_payload(rest: &str) -> bool {
    rest.strip_suffix(')')
        .is_some_and(|p| p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
}

fn parse_decimal(body: &str) -> Option<(f64, bool)> {
    let b = body.as_bytes();
    let mut i = 0;
    let mut digits = 0;
    let mut nonzero = false;
    while i < b.len() && b[i].is_ascii_digit() {
        nonzero |= b[i] != b'0';
        digits += 1;
        i += 1;
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
        while i < b.len() && b[i].is_ascii_digit() {
            nonzero |= b[i] != b'0';
            digits += 1;
            i += 1;
        }
    }
    if digits == 0 {
        return None;
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        i += 1;
        if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
            i += 1;
        }
        let start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == start {
            return None; // strtod stops before the `e`, short of the end
        }
    }
    if i != b.len() {
        return None;
    }
    Some((body.parse::<f64>().ok()?, nonzero))
}

fn parse_hex_float(body: &str) -> Option<(f64, bool)> {
    let b = body.as_bytes();
    let mut i = 0;
    let mut mantissa = 0.0f64;
    let mut exp: i64 = 0;
    let mut digits = 0;
    let mut nonzero = false;
    while i < b.len() && b[i].is_ascii_hexdigit() {
        let d = (b[i] as char).to_digit(16)?;
        nonzero |= d != 0;
        mantissa = mantissa * 16.0 + f64::from(d);
        digits += 1;
        i += 1;
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
        while i < b.len() && b[i].is_ascii_hexdigit() {
            let d = (b[i] as char).to_digit(16)?;
            nonzero |= d != 0;
            mantissa = mantissa * 16.0 + f64::from(d);
            exp -= 4;
            digits += 1;
            i += 1;
        }
    }
    if digits == 0 {
        return None;
    }
    if i < b.len() && (b[i] == b'p' || b[i] == b'P') {
        i += 1;
        let mut neg = false;
        if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
            neg = b[i] == b'-';
            i += 1;
        }
        let start = i;
        let mut e: i64 = 0;
        while i < b.len() && b[i].is_ascii_digit() {
            e = (e * 10 + i64::from(b[i] - b'0')).min(100_000);
            i += 1;
        }
        if i == start {
            return None;
        }
        exp += if neg { -e } else { e };
    }
    if i != b.len() {
        return None;
    }
    let exp = exp.clamp(-100_000, 100_000) as i32;
    // Scale in steps so a large mantissa with a small exponent doesn't overflow midway.
    let mut v = mantissa;
    let mut e = exp;
    while e > 0 {
        let step = e.min(1000);
        v *= 2f64.powi(step);
        e -= step;
    }
    while e < 0 {
        let step = e.max(-1000);
        v *= 2f64.powi(step);
        e -= step;
    }
    Some((v, nonzero))
}

/// The Swift `formatJSNumber`: an integer as one, else `%.6g` with trailing zeros trimmed after
/// a `.` (which, like the Swift, also trims a zero ending the exponent of `1.5e-10`).
pub(crate) fn format_js_number(v: f64) -> String {
    if v == v.round() {
        return format!("{}", v as i64);
    }
    let mut s = format_g6(v);
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
    }
    s
}

/// C's `%.6g`.
fn format_g6(v: f64) -> String {
    let sci = format!("{v:.5e}");
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let trim = |s: &str| -> String {
        let mut s = s.to_owned();
        if s.contains('.') {
            while s.ends_with('0') {
                s.pop();
            }
            if s.ends_with('.') {
                s.pop();
            }
        }
        s
    };
    if !(-4..6).contains(&exp) {
        let sign = if exp < 0 { '-' } else { '+' };
        format!("{}e{sign}{:02}", trim(mantissa), exp.abs())
    } else {
        let decimals = usize::try_from(5 - exp).unwrap_or(0);
        trim(&format!("{v:.decimals$}"))
    }
}
