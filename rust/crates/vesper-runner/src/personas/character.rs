//! A persona's animated 64×64 SVG character: the element and attribute
//! whitelist and the rig's `data-*` vocabulary, ported from
//! `server/internal/personas/character.go`.
//!
//! Go parses with `encoding/xml` in strict mode with no custom entities;
//! this uses quick-xml with namespace resolution configured to the same
//! effect (end tags must match, only the predefined entities and character
//! references expand). Every message is Go's except the parser detail
//! after "not well-formed SVG: ", which is quick-xml's (an unclosed element
//! at the end does use Go's "XML syntax error on line N: unexpected EOF").

use std::sync::LazyLock;

use quick_xml::XmlVersion;
use quick_xml::events::attributes::Attribute;
use quick_xml::events::{BytesStart, Event};
use quick_xml::name::ResolveResult;
use quick_xml::reader::NsReader;
use regex::Regex;
use vesper_core::error::AppError;
use vesper_harness::gocompat::go_quote;

pub const MAX_CHARACTER_SVG_BYTES: usize = 32 << 10; // 32 KB
pub const MAX_CHARACTER_ELEMENTS: usize = 160;
pub const MAX_CHARACTER_DEPTH: usize = 16;
const SVG_NAMESPACE: &str = "http://www.w3.org/2000/svg";
const XLINK_NAMESPACE: &str = "http://www.w3.org/1999/xlink";

/// The whitelisted CSS animation names a character layer may reference.
pub const CHARACTER_MOTIONS: [&str; 19] = [
    "none", "breathe", "float", "blink", "glance", "tilt", "nod", "sway", "wag", "wag-fast", "tap",
    "type", "bounce", "wave", "scan", "orbit", "spark", "pulse", "shadow",
];

/// The whitelisted visibility tokens allowed in `data-show`.
pub const CHARACTER_SHOW_STATES: [&str; 7] = [
    "idle",
    "working",
    "thinking",
    "reading",
    "coding",
    "creating",
    "needs-you",
];

/// The whitelisted speed presets allowed in `data-speed`.
pub const CHARACTER_SPEEDS: [&str; 3] = ["slow", "normal", "fast"];

const CHARACTER_MOTION_ATTRS: [&str; 8] = [
    "data-motion",
    "data-motion-idle",
    "data-motion-working",
    "data-motion-thinking",
    "data-motion-reading",
    "data-motion-coding",
    "data-motion-creating",
    "data-motion-needs-you",
];

const CHARACTER_ELEMENTS: [&str; 23] = [
    "svg",
    "g",
    "rect",
    "circle",
    "ellipse",
    "line",
    "polyline",
    "polygon",
    "path",
    "text",
    "tspan",
    "title",
    "desc",
    "defs",
    "linearGradient",
    "radialGradient",
    "stop",
    "clipPath",
    "mask",
    "pattern",
    "symbol",
    "use",
    "marker",
];

const CHARACTER_TEXT_ELEMENTS: [&str; 4] = ["text", "tspan", "title", "desc"];

const CHARACTER_ATTRS: [&str; 73] = [
    "x",
    "y",
    "x1",
    "y1",
    "x2",
    "y2",
    "cx",
    "cy",
    "r",
    "rx",
    "ry",
    "fx",
    "fy",
    "width",
    "height",
    "d",
    "points",
    "transform",
    "viewBox",
    "preserveAspectRatio",
    "fill",
    "stroke",
    "opacity",
    "stroke-width",
    "stroke-dasharray",
    "stroke-dashoffset",
    "stroke-linecap",
    "stroke-linejoin",
    "stroke-miterlimit",
    "fill-opacity",
    "stroke-opacity",
    "fill-rule",
    "clip-rule",
    "font-family",
    "font-size",
    "font-weight",
    "font-style",
    "text-anchor",
    "dominant-baseline",
    "letter-spacing",
    "offset",
    "stop-color",
    "stop-opacity",
    "gradientUnits",
    "gradientTransform",
    "spreadMethod",
    "dx",
    "dy",
    "id",
    "clip-path",
    "mask",
    "marker-start",
    "marker-mid",
    "marker-end",
    "patternUnits",
    "patternTransform",
    "clipPathUnits",
    "maskUnits",
    "markerWidth",
    "markerHeight",
    "refX",
    "refY",
    "orient",
    "href",
    "rotate",
    "display",
    "visibility",
    "aria-hidden",
    "data-part",
    "data-show",
    "data-pivot",
    "data-delay",
    "data-speed",
];

// The patterns are literals; a failure to compile is a programming error that
// every test would catch.
#[allow(clippy::expect_used)]
fn re(p: &str) -> Regex {
    Regex::new(p).expect("static character regex")
}

// Go's `\w` and `\s` are ASCII-only; the classes are spelled out to match.
static SVG_ID_RE: LazyLock<Regex> = LazyLock::new(|| re(r"^[A-Za-z_][A-Za-z0-9_.:-]*$"));
static SVG_URL_RE: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)^url\([\t\n\f\r ]*#([A-Za-z_][A-Za-z0-9_.:-]*)[\t\n\f\r ]*\)$"));
static PART_NAME_RE: LazyLock<Regex> = LazyLock::new(|| re(r"^[a-z0-9-]{1,32}$"));
static SPLIT_WS_RE: LazyLock<Regex> = LazyLock::new(|| re(r"[\t\n\f\r ,]+"));

fn char_invalid(msg: impl Into<String>) -> AppError {
    AppError::invalid("character_svg", msg)
}

/// A name as Go's `encoding/xml` reports it: the resolved namespace URL (or
/// the unresolved prefix) and the local part.
struct XmlName {
    space: String,
    local: String,
}

fn space_of(r: ResolveResult<'_>) -> String {
    match r {
        ResolveResult::Bound(ns) => ns.as_ref().to_owned(),
        ResolveResult::Unbound => String::new(),
        ResolveResult::Unknown(prefix) => prefix,
    }
}

/// Validates a persona's animated SVG character against the 64×64 rig
/// specification and the element/attribute whitelist, returning it trimmed.
pub fn check_character_svg(raw: &str) -> Result<String, AppError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(char_invalid("character SVG cannot be empty"));
    }
    if trimmed.len() > MAX_CHARACTER_SVG_BYTES {
        return Err(char_invalid(format!(
            "character SVG must be at most {MAX_CHARACTER_SVG_BYTES} bytes"
        )));
    }

    let mut reader = NsReader::from_str(trimmed);
    let cfg = reader.config_mut();
    cfg.check_end_names = true;
    cfg.allow_unmatched_ends = false;
    cfg.allow_dangling_amp = false;
    cfg.check_comments = true;

    let mut stack: Vec<String> = Vec::new();
    let mut elements = 0usize;
    let mut roots = 0usize;
    let malformed = |e: &dyn std::fmt::Display| char_invalid(format!("not well-formed SVG: {e}"));

    loop {
        let (ns, event) = reader.read_resolved_event().map_err(|e| malformed(&e))?;
        let ns = space_of(ns);
        match event {
            Event::Eof => break,
            Event::DocType(_) => {
                return Err(char_invalid("DOCTYPE and directives aren't allowed"));
            }
            Event::PI(pi) => {
                if pi.target() != "xml" {
                    return Err(char_invalid("processing instructions aren't allowed"));
                }
            }
            Event::Decl(_) | Event::Comment(_) => {}
            Event::Text(t) => {
                let text = t.as_ref().to_owned();
                if text.trim().is_empty() {
                    continue;
                }
                check_text_parent(&stack)?;
            }
            Event::CData(t) => {
                if t.as_ref().trim().is_empty() {
                    continue;
                }
                check_text_parent(&stack)?;
            }
            Event::GeneralRef(r) => {
                // Only character references and the five predefined entities
                // expand, as with Go's strict decoder and no Entity map.
                let ch = match r.resolve_char_ref() {
                    Ok(Some(c)) => Some(c),
                    Ok(None) => None,
                    Err(e) => return Err(malformed(&e)),
                };
                let name = r.as_ref().to_owned();
                let whitespace = match ch {
                    Some(c) => c.is_whitespace(),
                    None if ["lt", "gt", "amp", "apos", "quot"].contains(&name.as_str()) => false,
                    None => {
                        return Err(malformed(&format!("invalid character entity &{name};")));
                    }
                };
                if !whitespace {
                    check_text_parent(&stack)?;
                }
            }
            Event::Start(e) => {
                let name = start_element(&reader, &e, ns, &stack, &mut elements, &mut roots)?;
                stack.push(name);
            }
            Event::Empty(e) => {
                start_element(&reader, &e, ns, &stack, &mut elements, &mut roots)?;
            }
            Event::End(_) => {
                stack.pop();
            }
        }
    }
    if !stack.is_empty() {
        // Go's wording, with the line the input ends on.
        let line = trimmed.matches('\n').count() + 1;
        return Err(malformed(&format!(
            "XML syntax error on line {line}: unexpected EOF"
        )));
    }
    if roots == 0 {
        return Err(char_invalid("missing root <svg> element"));
    }
    Ok(trimmed.to_owned())
}

fn check_text_parent(stack: &[String]) -> Result<(), AppError> {
    match stack.last() {
        Some(top) if CHARACTER_TEXT_ELEMENTS.contains(&top.as_str()) => Ok(()),
        _ => Err(char_invalid(
            "unexpected text outside <text>, <tspan>, <title>, or <desc>",
        )),
    }
}

/// Checks one start (or empty) element and returns its local name.
fn start_element(
    reader: &NsReader<&[u8]>,
    e: &BytesStart<'_>,
    space: String,
    stack: &[String],
    elements: &mut usize,
    roots: &mut usize,
) -> Result<String, AppError> {
    *elements += 1;
    if *elements > MAX_CHARACTER_ELEMENTS {
        return Err(char_invalid(format!(
            "character SVG has too many elements (max {MAX_CHARACTER_ELEMENTS})"
        )));
    }
    if stack.len() + 1 > MAX_CHARACTER_DEPTH {
        return Err(char_invalid(format!(
            "character SVG nesting is too deep (max {MAX_CHARACTER_DEPTH})"
        )));
    }
    let name = e.local_name().as_ref().to_owned();
    let attrs = attributes(reader, e)?;
    if stack.is_empty() {
        *roots += 1;
        if *roots > 1 {
            return Err(char_invalid("character SVG must have a single <svg> root"));
        }
        if name != "svg" {
            return Err(char_invalid("the root element must be <svg>"));
        }
        if space != SVG_NAMESPACE {
            return Err(char_invalid(format!(
                r#"the root <svg> needs xmlns="{SVG_NAMESPACE}""#
            )));
        }
        check_root_view_box(&attrs)?;
    } else {
        if name == "svg" {
            return Err(char_invalid("nested <svg> elements aren't allowed"));
        }
        if !space.is_empty() && space != SVG_NAMESPACE {
            return Err(char_invalid(format!(
                "foreign element <{name}> isn't allowed"
            )));
        }
        check_allowed_element(&name)?;
    }
    for (attr_name, value) in &attrs {
        check_character_attr(&name, attr_name, value)?;
    }
    Ok(name)
}

/// The element's attributes as Go reports them: `xmlns="…"` is
/// `{"", "xmlns"}`, `xmlns:p="…"` is `{"xmlns", "p"}`, and a prefixed name
/// has its namespace resolved.
fn attributes(
    reader: &NsReader<&[u8]>,
    e: &BytesStart<'_>,
) -> Result<Vec<(XmlName, String)>, AppError> {
    let mut out = Vec::new();
    for a in e.attributes() {
        let a: Attribute<'_> =
            a.map_err(|err| char_invalid(format!("not well-formed SVG: {err}")))?;
        let value = a
            .normalized_value(XmlVersion::Implicit1_0)
            .map_err(|err| char_invalid(format!("not well-formed SVG: {err}")))?
            .into_owned();
        let key = a.key.as_ref().to_owned();
        let name = if key == "xmlns" {
            XmlName {
                space: String::new(),
                local: key,
            }
        } else if let Some(prefix) = key.strip_prefix("xmlns:") {
            XmlName {
                space: "xmlns".to_owned(),
                local: prefix.to_owned(),
            }
        } else {
            let (ns, local) = reader.resolver().resolve_attribute(a.key);
            XmlName {
                space: space_of(ns),
                local: local.as_ref().to_owned(),
            }
        };
        out.push((name, value));
    }
    Ok(out)
}

fn check_allowed_element(name: &str) -> Result<(), AppError> {
    if CHARACTER_ELEMENTS.contains(&name) {
        return Ok(());
    }
    Err(match name {
        "style" => char_invalid(
            "<style> isn't allowed; use presentation attributes and data-motion-* animations instead",
        ),
        "animate" | "animateTransform" | "animateMotion" | "set" => char_invalid(format!(
            "<{name}> isn't allowed; use data-motion-* and data-show attributes instead"
        )),
        _ => char_invalid(format!("element <{name}> isn't allowed in character SVGs")),
    })
}

fn check_root_view_box(attrs: &[(XmlName, String)]) -> Result<(), AppError> {
    let wrong = || char_invalid(r#"viewBox must be "0 0 64 64""#);
    let Some((_, value)) = attrs
        .iter()
        .find(|(n, _)| n.space.is_empty() && n.local == "viewBox")
    else {
        return Err(char_invalid(r#"root <svg> requires viewBox="0 0 64 64""#));
    };
    let fields: Vec<&str> = SPLIT_WS_RE.split(value.trim()).collect();
    if fields.len() != 4 {
        return Err(wrong());
    }
    let mut vals = [0f64; 4];
    for (slot, f) in vals.iter_mut().zip(&fields) {
        *slot = parse_finite(f).ok_or_else(wrong)?;
    }
    if vals != [0.0, 0.0, 64.0, 64.0] {
        return Err(wrong());
    }
    Ok(())
}

/// Go's `strconv.ParseFloat` followed by a NaN/Inf check.
fn parse_finite(s: &str) -> Option<f64> {
    s.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn check_character_attr(elem: &str, a: &XmlName, value: &str) -> Result<(), AppError> {
    if a.space == "xmlns" || (a.space.is_empty() && a.local == "xmlns") {
        if elem == "svg" && (value == SVG_NAMESPACE || value == XLINK_NAMESPACE) {
            return Ok(());
        }
        return Err(char_invalid(format!(
            "namespace attribute isn't allowed on <{elem}>"
        )));
    }
    let name = a.local.as_str();
    if !a.space.is_empty() && !(a.space == XLINK_NAMESPACE && name == "href") {
        return Err(char_invalid(format!(
            "attribute {} isn't allowed",
            go_quote(name)
        )));
    }
    if !CHARACTER_ATTRS.contains(&name) && !CHARACTER_MOTION_ATTRS.contains(&name) {
        return Err(char_invalid(format!(
            "attribute {} isn't allowed",
            go_quote(name)
        )));
    }
    check_attr_value(name, value)
}

fn has_unsafe_script_ref(raw: &str) -> bool {
    let clean: String = raw
        .chars()
        .filter(|&r| r > '\u{20}' && r != '\u{7f}')
        .collect::<String>()
        .to_lowercase();
    clean.contains("javascript:") || clean.contains("expression(")
}

fn check_attr_value(name: &str, val: &str) -> Result<(), AppError> {
    let q = go_quote;
    if has_unsafe_script_ref(val) {
        return Err(char_invalid(format!(
            "unsafe value in attribute {}",
            q(name)
        )));
    }
    if name == "id" {
        if !SVG_ID_RE.is_match(val) {
            return Err(char_invalid(format!("invalid id {}", q(val))));
        }
        return Ok(());
    }
    if name == "href" {
        let local = val.strip_prefix('#');
        if !local.is_some_and(|id| SVG_ID_RE.is_match(id)) {
            return Err(char_invalid(format!(
                "href must reference a local #id, got {}",
                q(val)
            )));
        }
        return Ok(());
    }
    if val.to_lowercase().contains("url(") && !SVG_URL_RE.is_match(val.trim()) {
        return Err(char_invalid(format!(
            "url(...) references must target a local #id in {}",
            q(name)
        )));
    }
    if CHARACTER_MOTION_ATTRS.contains(&name) {
        if !CHARACTER_MOTIONS.contains(&val) {
            return Err(char_invalid(format!(
                "{name}={} isn't a supported motion",
                q(val)
            )));
        }
        return Ok(());
    }
    match name {
        "data-part" => {
            if !PART_NAME_RE.is_match(val) {
                return Err(char_invalid(format!(
                    "data-part {} must be 1–32 lowercase letters, digits, or hyphens",
                    q(val)
                )));
            }
        }
        "data-show" => {
            let toks: Vec<&str> = val.split_whitespace().collect();
            if toks.is_empty() {
                return Err(char_invalid("data-show cannot be empty"));
            }
            if let Some(tok) = toks.iter().find(|t| !CHARACTER_SHOW_STATES.contains(t)) {
                return Err(char_invalid(format!(
                    "data-show token {} isn't supported",
                    q(tok)
                )));
            }
        }
        "data-pivot" => {
            let fields: Vec<&str> = val.split_whitespace().collect();
            if fields.len() != 2 {
                return Err(char_invalid(r#"data-pivot must be "x y" within 0..64"#));
            }
            for f in fields {
                if !parse_finite(f).is_some_and(|v| (0.0..=64.0).contains(&v)) {
                    return Err(char_invalid(format!(
                        "data-pivot coordinates must be numbers in [0, 64], got {}",
                        q(val)
                    )));
                }
            }
        }
        "data-delay" => {
            let s = val.trim();
            let s = s.strip_suffix('s').unwrap_or(s);
            if !parse_finite(s).is_some_and(|v| (-4.0..=4.0).contains(&v)) {
                return Err(char_invalid(format!(
                    "data-delay must be a number of seconds in [-4, 4], got {}",
                    q(val)
                )));
            }
        }
        "data-speed" if !CHARACTER_SPEEDS.contains(&val) => {
            return Err(char_invalid(format!(
                "data-speed must be slow, normal, or fast, got {}",
                q(val)
            )));
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_CHARACTER_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64" fill="none">
  <title>Meow</title>
  <ellipse data-part="shadow" data-motion="shadow" cx="32" cy="58" rx="14" ry="3" fill="#000" opacity="0.2"/>
  <g data-part="body" data-motion-idle="breathe" data-motion-working="tap" data-motion-coding="type" data-pivot="32 34" data-speed="normal">
    <circle cx="32" cy="34" r="16" fill="currentColor"/>
    <g data-part="eyes" data-motion="blink" data-delay="-0.5">
      <circle cx="26" cy="32" r="2" fill="#18181b"/>
      <circle cx="38" cy="32" r="2" fill="#18181b"/>
    </g>
    <path data-show="coding creating" data-motion="spark" d="M48 16l2 4 4 2-4 2-2 4-2-4-4-2 4-2z" fill="#ffd6a0"/>
  </g>
</svg>"##;

    #[test]
    fn personas_check_character_svg_valid() {
        let got = check_character_svg(&format!("  {VALID_CHARACTER_SVG}\n")).unwrap();
        assert!(
            got.starts_with("<svg") && got.ends_with("</svg>"),
            "{got:?}"
        );

        // Internal gradient + use href references are permitted.
        let with_defs = r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 64 64">
	  <defs>
	    <linearGradient id="coat" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#fff"/><stop offset="1" stop-color="#000"/></linearGradient>
	    <circle id="ear" cx="20" cy="18" r="5"/>
	  </defs>
	  <circle cx="32" cy="32" r="20" fill="url(#coat)"/>
	  <use xlink:href="#ear"/>
	</svg>"##;
        check_character_svg(with_defs).unwrap();

        // An XML declaration, comments and predefined entities in text are fine.
        check_character_svg(
            r#"<?xml version="1.0"?><!-- hi --><svg xmlns="http://www.w3.org/2000/svg" viewBox="0,0,64,64"><title>A &amp; B&#33;</title></svg>"#,
        )
        .unwrap();
    }

    #[test]
    fn personas_check_character_svg_rejects_unsafe_or_invalid() {
        const H: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64">"#;
        let many = r#"<rect x="1" y="1" width="1" height="1"/>"#.repeat(MAX_CHARACTER_ELEMENTS + 1);
        let deep_open = "<g>".repeat(MAX_CHARACTER_DEPTH);
        let deep_close = "</g>".repeat(MAX_CHARACTER_DEPTH);
        let cases: Vec<(&str, String)> = vec![
            ("empty", "   ".into()),
            (
                "oversize",
                format!("{H}{}</svg>", " ".repeat(MAX_CHARACTER_SVG_BYTES)),
            ),
            ("not xml", format!("{H}<rect>")),
            (
                "doctype",
                r#"<!DOCTYPE svg><svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"/>"#
                    .into(),
            ),
            (
                "missing xmlns",
                r#"<svg viewBox="0 0 64 64"><circle cx="32" cy="32" r="10"/></svg>"#.into(),
            ),
            (
                "wrong root",
                r#"<g xmlns="http://www.w3.org/2000/svg"/>"#.into(),
            ),
            (
                "wrong viewBox",
                r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"/>"#.into(),
            ),
            (
                "missing viewBox",
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"/>"#.into(),
            ),
            (
                "nested svg",
                format!(r#"{H}<svg viewBox="0 0 10 10"/></svg>"#),
            ),
            ("script", format!("{H}<script>alert(1)</script></svg>")),
            ("style", format!("{H}<style>rect{{fill:red}}</style></svg>")),
            (
                "foreignObject",
                format!("{H}<foreignObject><div/></foreignObject></svg>"),
            ),
            (
                "image",
                format!(r#"{H}<image href="https://example.com/a.png"/></svg>"#),
            ),
            (
                "animate",
                format!(
                    r#"{H}<circle cx="32" cy="32" r="5"><animate attributeName="r" values="5;8"/></circle></svg>"#
                ),
            ),
            (
                "onclick",
                format!(r#"{H}<circle cx="32" cy="32" r="5" onclick="alert(1)"/></svg>"#),
            ),
            (
                "inline style",
                format!(r#"{H}<circle cx="32" cy="32" r="5" style="fill:red"/></svg>"#),
            ),
            (
                "external href",
                format!(r#"{H}<use href="https://evil.example/a.svg#x"/></svg>"#),
            ),
            (
                "external url fill",
                format!(
                    r#"{H}<rect width="10" height="10" fill="url(https://evil.example/g)"/></svg>"#
                ),
            ),
            (
                "bad motion",
                format!(r#"{H}<g data-motion="explode"/></svg>"#),
            ),
            (
                "bad action motion",
                format!(r#"{H}<g data-motion-coding="flip"/></svg>"#),
            ),
            ("bad show", format!(r#"{H}<g data-show="sleeping"/></svg>"#)),
            (
                "bad pivot range",
                format!(r#"{H}<g data-pivot="32 90"/></svg>"#),
            ),
            ("bad delay", format!(r#"{H}<g data-delay="12"/></svg>"#)),
            ("bad speed", format!(r#"{H}<g data-speed="turbo"/></svg>"#)),
            (
                "bad part",
                format!(r#"{H}<g data-part="Bad Name!"/></svg>"#),
            ),
            ("too many elements", format!("{H}{many}</svg>")),
            (
                "too deep",
                format!(r#"{H}{deep_open}<rect width="1" height="1"/>{deep_close}</svg>"#),
            ),
            ("stray text", format!("{H}hello</svg>")),
            // Beyond the Go table: entities, PIs, foreign namespaces, scripts in values.
            ("custom entity", format!("{H}<title>&nbsp;</title></svg>")),
            (
                "stylesheet pi",
                format!(r#"<?xml-stylesheet href="a.css"?>{H}</svg>"#),
            ),
            (
                "foreign element",
                format!(r#"{H}<h:div xmlns:h="http://www.w3.org/1999/xhtml"/></svg>"#),
            ),
            (
                "xmlns on child",
                format!(r#"{H}<g xmlns="http://www.w3.org/2000/svg"/></svg>"#),
            ),
            (
                "javascript href",
                format!(r#"{H}<use href="java&#x09;script:alert(1)"/></svg>"#),
            ),
            ("two roots", format!("{H}</svg>{H}</svg>")),
            ("mismatched end", format!("{H}<g></rect></svg>")),
        ];
        for (name, svg) in cases {
            match check_character_svg(&svg) {
                Err(AppError::Invalid { field, .. }) if field == "character_svg" => {}
                other => panic!("{name}: expected a character_svg validation error, got {other:?}"),
            }
        }
    }

    #[test]
    fn personas_character_error_messages_match_go() {
        let err = |svg: &str| check_character_svg(svg).unwrap_err().to_string();
        assert_eq!(
            err(
                r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><g data-show="sleeping"/></svg>"#
            ),
            r#"character_svg: data-show token "sleeping" isn't supported"#
        );
        assert_eq!(
            err(
                r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><circle onclick="x"/></svg>"#
            ),
            r#"character_svg: attribute "onclick" isn't allowed"#
        );
        assert_eq!(
            err(r#"<svg viewBox="0 0 64 64"/>"#),
            r#"character_svg: the root <svg> needs xmlns="http://www.w3.org/2000/svg""#
        );
        assert_eq!(
            err("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 64 64\">\n<g>"),
            "character_svg: not well-formed SVG: XML syntax error on line 2: unexpected EOF"
        );
    }
}
