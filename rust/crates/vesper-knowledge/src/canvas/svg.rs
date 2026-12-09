//! Port of `server/internal/canvas/svg.go`: SVG canvases. Well-formed XML is
//! indexed by byte offset so edits leave the rest of the source untouched.
//!
//! Go's `encoding/xml` is replaced by `quick_xml`. Differences: duplicate
//! attributes aren't refused, and element and attribute names aren't checked
//! against XML's name rules beyond what quick-xml's tokenizer needs.

use std::collections::HashSet;
use std::sync::LazyLock;

use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};
use rand::RngCore;
use regex::Regex;
use vesper_core::error::AppError;

use super::service::Op;

pub(crate) const SVG_NS: &str = "http://www.w3.org/2000/svg";

/// Identifies an element across versions of an SVG canvas, unlike its
/// position in the tree, which shifts when an earlier sibling is added.
pub const VID_ATTR: &str = "data-vid";

/// Matches ` name="value"` or ` name='value'`; the whitespace class is
/// ASCII, as in Go's `\s`.
static ATTR_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r#"[ \t\n\x0c\r]+([^ \t\n\x0c\r=/>]+)[ \t\n\x0c\r]*=[ \t\n\x0c\r]*("[^"]*"|'[^']*')"#,
    )
    .ok()
});

pub(crate) fn is_vid(s: &str) -> bool {
    (1..=24).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// Reports whether `s` is a legal attribute name to set (`^[A-Za-z_:][\w:.-]*$`).
fn is_attr_name(s: &str) -> bool {
    let mut it = s.bytes();
    let Some(first) = it.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == b'_' || first == b':')
        && it.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b':' | b'.' | b'-'))
}

fn invalid(field: &str, msg: impl Into<String>) -> AppError {
    AppError::invalid(field, msg)
}

/// Where one element sits in a document, in byte offsets.
#[derive(Debug, Clone, Default)]
pub(crate) struct Elem {
    pub vid: String,
    pub depth: usize,
    pub start: usize,
    pub tag_end: usize,
    pub close_at: usize,
    pub end: usize,
    pub has_child: bool,
}

impl Elem {
    pub fn self_closed(&self) -> bool {
        self.close_at == self.end
    }
}

fn not_well_formed(e: impl std::fmt::Display) -> AppError {
    invalid("body", format!("not well-formed SVG: {e}"))
}

/// Checks an entity reference name (`amp`, `#38`, `#x26`) the way Go's strict
/// decoder does: the five predefined entities and character references.
fn entity_ok(name: &str) -> bool {
    if let Some(num) = name.strip_prefix('#') {
        let code = match num.strip_prefix('x') {
            Some(h) => u32::from_str_radix(h, 16),
            None => num.parse::<u32>(),
        };
        return code.ok().and_then(char::from_u32).is_some();
    }
    matches!(name, "amp" | "lt" | "gt" | "quot" | "apos")
}

fn vid_of(s: &BytesStart<'_>) -> Result<String, AppError> {
    let mut vid = String::new();
    for a in s.attributes().with_checks(false) {
        let a = a.map_err(not_well_formed)?;
        let value = a
            .normalized_value(quick_xml::XmlVersion::Implicit1_0)
            .map_err(not_well_formed)?;
        if a.key.into_inner() == VID_ATTR {
            vid = value.into_owned();
        }
    }
    Ok(vid)
}

/// Indexes well-formed XML by byte offset, in document order. Offsets, not a
/// re-serialisation, so edits leave the rest of the source untouched.
pub(crate) fn scan(body: &str) -> Result<Vec<Elem>, AppError> {
    let mut reader = Reader::from_str(body);
    let mut all: Vec<Elem> = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    loop {
        let at = pos(&reader);
        let ev = reader.read_event().map_err(not_well_formed)?;
        let after = pos(&reader);
        match ev {
            Event::Eof => break,
            Event::DocType(_) => {
                return Err(invalid(
                    "body",
                    "DOCTYPE and other directives aren't allowed",
                ));
            }
            Event::PI(_) => {
                return Err(invalid("body", "processing instructions aren't allowed"));
            }
            Event::Decl(_) | Event::Comment(_) => {}
            Event::Text(t) => {
                if stack.is_empty()
                    && !AsRef::<str>::as_ref(&t)
                        .bytes()
                        .all(|b| b.is_ascii_whitespace())
                {
                    return Err(invalid("body", "text outside the root element"));
                }
            }
            Event::CData(t) => {
                if stack.is_empty()
                    && !AsRef::<str>::as_ref(&t)
                        .bytes()
                        .all(|b| b.is_ascii_whitespace())
                {
                    return Err(invalid("body", "text outside the root element"));
                }
            }
            Event::GeneralRef(r) => {
                if stack.is_empty() {
                    return Err(invalid("body", "text outside the root element"));
                }
                let name = AsRef::<str>::as_ref(&r).to_owned();
                if !entity_ok(&name) {
                    return Err(not_well_formed(format!(
                        "invalid character entity &{name};"
                    )));
                }
            }
            Event::Start(s) => open_elem(&mut all, &mut stack, &s, at, after, false)?,
            Event::Empty(s) => open_elem(&mut all, &mut stack, &s, at, after, true)?,
            Event::End(_) => {
                let Some(i) = stack.pop() else {
                    return Err(not_well_formed("unexpected end element"));
                };
                all[i].close_at = at;
                all[i].end = after;
            }
        }
    }
    if !stack.is_empty() {
        return Err(not_well_formed("unexpected EOF"));
    }
    if all.is_empty() {
        return Err(invalid("body", "no root element"));
    }
    Ok(all)
}

fn pos(r: &Reader<&[u8]>) -> usize {
    usize::try_from(r.buffer_position()).unwrap_or(usize::MAX)
}

/// Records a start tag; a self-closing tag has no end event, so its close
/// offset is its own end.
fn open_elem(
    all: &mut Vec<Elem>,
    stack: &mut Vec<usize>,
    s: &BytesStart<'_>,
    at: usize,
    after: usize,
    empty: bool,
) -> Result<(), AppError> {
    let e = Elem {
        vid: vid_of(s)?,
        depth: stack.len(),
        start: at,
        tag_end: after,
        close_at: after,
        end: after,
        has_child: false,
    };
    if let Some(&p) = stack.last() {
        all[p].has_child = true;
    }
    all.push(e);
    if !empty {
        stack.push(all.len() - 1);
    }
    Ok(())
}

/// Requires a single `<svg>` root in the SVG namespace.
fn check_root(body: &str, all: &[Elem]) -> Result<(), AppError> {
    if all.iter().skip(1).any(|e| e.depth == 0) {
        return Err(invalid("body", "more than one root element"));
    }
    let tag = &body[all[0].start..all[0].tag_end];
    let mut reader = Reader::from_str(tag);
    let ev = reader.read_event().map_err(not_well_formed)?;
    let (Event::Start(s) | Event::Empty(s)) = ev else {
        return Err(not_well_formed("no root start tag"));
    };
    let name = s.name().into_inner().to_owned();
    let local = name.rsplit(':').next().unwrap_or(&name);
    if local != "svg" {
        return Err(invalid("body", "the root element must be <svg>"));
    }
    for a in s.attributes().with_checks(false) {
        let a = a.map_err(not_well_formed)?;
        if a.key.into_inner() == "xmlns"
            && a.normalized_value(quick_xml::XmlVersion::Implicit1_0)
                .map_err(not_well_formed)?
                .as_ref()
                == SVG_NS
        {
            return Ok(());
        }
    }
    Err(invalid(
        "body",
        format!(r#"the root <svg> needs xmlns="{SVG_NS}""#),
    ))
}

/// 5 random bytes as 8 lowercase base32 characters, unpadded.
fn new_vid() -> String {
    const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
    let mut b = [0u8; 5];
    rand::thread_rng().fill_bytes(&mut b);
    let n = b.iter().fold(0u64, |n, &x| (n << 8) | u64::from(x));
    (0..8)
        .rev()
        .map(|i| char::from(ALPHABET[((n >> (5 * i)) & 31) as usize]))
        .collect()
}

pub(crate) fn name_end(tag: &str) -> usize {
    match tag.find([' ', '\t', '\r', '\n', '/', '>']) {
        Some(i) if i > 0 => i,
        _ => tag.len(),
    }
}

/// The start tag with an attribute set, or removed when `value` is `None`.
pub(crate) fn set_attr(tag: &str, name: &str, value: Option<&str>) -> String {
    let off = name_end(tag);
    let out = value.map_or_else(String::new, |v| format!(" {name}=\"{}\"", escape(v)));
    if let Some(re) = ATTR_RE.as_ref() {
        for c in re.captures_iter(&tag[off..]) {
            if let (Some(whole), Some(n)) = (c.get(0), c.get(1))
                && n.as_str() == name
            {
                return format!(
                    "{}{}{}",
                    &tag[..off + whole.start()],
                    out,
                    &tag[off + whole.end()..]
                );
            }
        }
    }
    if value.is_none() {
        return tag.to_owned();
    }
    format!("{}{}{}", &tag[..off], out, &tag[off..])
}

/// Escapes text as Go's `xml.EscapeText` does.
pub(crate) fn escape(s: &str) -> String {
    let mut b = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => b.push_str("&#34;"),
            '\'' => b.push_str("&#39;"),
            '&' => b.push_str("&amp;"),
            '<' => b.push_str("&lt;"),
            '>' => b.push_str("&gt;"),
            '\t' => b.push_str("&#x9;"),
            '\n' => b.push_str("&#xA;"),
            '\r' => b.push_str("&#xD;"),
            c if is_xml_char(c) => b.push(c),
            _ => b.push('\u{FFFD}'),
        }
    }
    b
}

fn is_xml_char(c: char) -> bool {
    matches!(c, '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..='\u{10FFFF}')
}

/// Gives every element below the root a unique `data-vid`, keeping valid
/// ones. A repeated id (an agent copying an element) is replaced on the later
/// element, and anything else in the source is left byte for byte.
pub fn stamp(body: &str) -> Result<String, AppError> {
    let all = scan(body)?;
    check_root(body, &all)?;
    let mut seen: HashSet<String> = HashSet::new();
    let mut b = String::with_capacity(body.len());
    let mut last = 0;
    for e in &all[1..] {
        if is_vid(&e.vid) && !seen.contains(&e.vid) {
            seen.insert(e.vid.clone());
            continue;
        }
        let vid = new_vid();
        seen.insert(vid.clone());
        b.push_str(&body[last..e.start]);
        b.push_str(&set_attr(&body[e.start..e.tag_end], VID_ATTR, Some(&vid)));
        last = e.tag_end;
    }
    b.push_str(&body[last..]);
    Ok(b)
}

pub(crate) fn find<'a>(all: &'a [Elem], vid: &str) -> Option<&'a Elem> {
    all.iter().skip(1).find(|e| e.vid == vid)
}

/// Checks `markup` is a single well-formed element and returns its span.
fn one_element(markup: &str) -> Result<Elem, AppError> {
    let open = format!(r#"<svg xmlns="{SVG_NS}">"#);
    let wrapped = format!("{open}{markup}</svg>");
    let all = scan(&wrapped).map_err(|e| match e {
        AppError::Invalid { message, .. } => {
            invalid("markup", format!("not well-formed: {message}"))
        }
        other => other,
    })?;
    let top: Vec<&Elem> = all.iter().filter(|e| e.depth == 1).collect();
    let last_depth = all.last().map_or(0, |e| e.depth);
    if last_depth == 0 || top.len() != 1 {
        return Err(invalid("markup", "provide exactly one element"));
    }
    let t = top[0];
    Ok(Elem {
        start: t.start - open.len(),
        tag_end: t.tag_end - open.len(),
        vid: t.vid.clone(),
        ..Elem::default()
    })
}

pub(crate) fn apply_svg_op(body: &str, all: &[Elem], op: &Op) -> Result<String, AppError> {
    let target = find(all, &op.vid);
    if target.is_none() && !(op.op == "insert" && op.position == "append" && op.vid.is_empty()) {
        return Err(invalid(
            "vid",
            format!("no element {:?} in this version", op.vid),
        ));
    }
    let splice = |from: usize, to: usize, s: &str| format!("{}{}{}", &body[..from], s, &body[to..]);
    match op.op.as_str() {
        "set_attrs" => {
            let Some(t) = target else {
                return Err(invalid("vid", "no such element"));
            };
            if op.attrs.is_empty() {
                return Err(invalid("attrs", "set at least one attribute"));
            }
            let mut tag = body[t.start..t.tag_end].to_owned();
            // BTreeMap iterates in sorted key order, as Go's slices.Sorted(maps.Keys).
            for (name, v) in &op.attrs {
                if !is_attr_name(name) || name == VID_ATTR {
                    return Err(invalid("attrs", format!("can't set {name:?}")));
                }
                let value = if v.is_empty() { None } else { Some(v.as_str()) };
                tag = set_attr(&tag, name, value);
            }
            Ok(splice(t.start, t.tag_end, &tag))
        }
        "set_text" => {
            let Some(t) = target else {
                return Err(invalid("vid", "no such element"));
            };
            if t.has_child || t.self_closed() {
                return Err(invalid(
                    "vid",
                    "set_text needs an element holding only text; use replace",
                ));
            }
            Ok(splice(t.tag_end, t.close_at, &escape(&op.text)))
        }
        "remove" => {
            let Some(t) = target else {
                return Err(invalid("vid", "no such element"));
            };
            Ok(splice(t.start, t.end, ""))
        }
        "replace" => {
            let Some(t) = target else {
                return Err(invalid("vid", "no such element"));
            };
            let e = one_element(&op.markup)?;
            // The replacement is still the same element, so comments stay on it.
            let tag = set_attr(&op.markup[e.start..e.tag_end], VID_ATTR, Some(&op.vid));
            let replacement = format!(
                "{}{}{}",
                &op.markup[..e.start],
                tag,
                &op.markup[e.tag_end..]
            );
            Ok(splice(t.start, t.end, &replacement))
        }
        "insert" => {
            one_element(&op.markup)?;
            match op.position.as_str() {
                "before" => target
                    .map(|t| splice(t.start, t.start, &op.markup))
                    .ok_or_else(|| invalid("vid", "no such element")),
                "after" => target
                    .map(|t| splice(t.end, t.end, &op.markup))
                    .ok_or_else(|| invalid("vid", "no such element")),
                "append" => {
                    let parent = target.unwrap_or(&all[0]);
                    if parent.self_closed() {
                        return Err(invalid(
                            "vid",
                            "can't append to an empty self-closed element; use replace",
                        ));
                    }
                    Ok(splice(parent.close_at, parent.close_at, &op.markup))
                }
                _ => Err(invalid("position", "use before, after or append")),
            }
        }
        other => Err(invalid("op", format!("unknown SVG op {other:?}"))),
    }
}
