//! Port of `server/internal/artifacts/mockup_normalize.go`.
//!
//! Ported to `macos/.../MockupSVGNormalizer.swift` as well;
//! `testdata/mockup-svg/normalize` keeps all three in step. XML is read with
//! the in-crate [`super::xmltok`] decoder, so the byte spans it reports match
//! Go's `Decoder.InputOffset`.

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;
use vesper_core::error::AppError;

use super::go_quote;
use super::mockup_profile::is_ignored_element;
use super::xmltok::{Decoder, Token};

/// The CSS properties normalization can turn into presentation attributes. The
/// order is the order new attributes are appended in.
const MOCKUP_PRESENTATION_PROPS: &[&str] = &[
    "fill",
    "fill-opacity",
    "fill-rule",
    "stroke",
    "stroke-width",
    "stroke-opacity",
    "stroke-dasharray",
    "stroke-dashoffset",
    "stroke-linecap",
    "stroke-linejoin",
    "stroke-miterlimit",
    "opacity",
    "color",
    "display",
    "visibility",
    "clip-path",
    "clip-rule",
    "mask",
    "marker-start",
    "marker-mid",
    "marker-end",
    "stop-color",
    "stop-opacity",
    "font-family",
    "font-size",
    "font-weight",
    "font-style",
    "text-anchor",
    "dominant-baseline",
    "letter-spacing",
    "text-decoration",
];

#[allow(clippy::expect_used)]
static CSS_IMPORTANT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)![\t\n\f\r ]*important[\t\n\f\r ]*$").expect("important"));

fn css_invalid(msg: String) -> AppError {
    AppError::invalid("svg", msg)
}

/// Rewrites simple CSS (`<style>` rules with type, class, id and `*`
/// selectors, and style attributes) into presentation attributes, then removes
/// every `<style>` element and class and style attribute. Only rewritten start
/// tags and removed `<style>` elements differ from `body`; a body with no CSS
/// comes back unchanged. A body the XML reader can't parse is returned as is so
/// the validators that run next report it. CSS with no single conversion
/// (combinators, pseudo-classes, at-rules, unknown properties, `var()`,
/// `calc()`) is an invalid-`svg` error naming the rule.
pub fn normalize_mockup_svg(body: &str) -> Result<String, AppError> {
    let Some(doc) = scan_mockup_css_doc(body) else {
        return Ok(body.to_owned());
    };
    if doc.styles.is_empty() && !doc.has_class_or_style {
        return Ok(body.to_owned());
    }

    let mut rules: Vec<CssRule> = Vec::new();
    let mut order = 0i64;
    for s in &doc.styles {
        rules.extend(parse_stylesheet(&s.text, &mut order)?);
    }

    let mut edits: Vec<Splice> = Vec::new();
    for s in &doc.styles {
        edits.push(style_removal(body, s.start, s.end));
    }
    for el in &doc.elements {
        let values = cascade_element(el, &rules, &mut order)?;
        let raw = &body[el.start..el.end];
        if let Some(tag) = rewrite_start_tag(raw, el, &values) {
            edits.push(Splice {
                start: el.start,
                end: el.end,
                text: tag,
            });
        }
    }

    edits.sort_by_key(|e| e.start);
    let mut b = String::with_capacity(body.len());
    let mut pos = 0;
    for e in edits {
        b.push_str(&body[pos..e.start]);
        b.push_str(&e.text);
        pos = e.end;
    }
    b.push_str(&body[pos..]);
    Ok(b)
}

struct Splice {
    start: usize,
    end: usize,
    text: String,
}

struct CssElement {
    /// Byte span of the start tag.
    start: usize,
    end: usize,
    local: String,
    id: String,
    classes: Vec<String>,
    style: String,
    has_style: bool,
    /// Unprefixed attributes, decoded.
    attrs: HashMap<String, String>,
}

struct CssStyleBlock {
    /// Byte span from `<style>` through `</style>`.
    start: usize,
    end: usize,
    text: String,
}

#[derive(Default)]
struct CssDoc {
    elements: Vec<CssElement>,
    styles: Vec<CssStyleBlock>,
    has_class_or_style: bool,
}

fn scan_mockup_css_doc(body: &str) -> Option<CssDoc> {
    let mut doc = CssDoc::default();
    let mut d = Decoder::strict(body);
    let mut style_depth = 0usize; // >0 while inside a <style> element
    let mut ignore_depth = 0usize; // >0 inside title, desc or metadata
    let mut cur_start = 0usize;
    let mut text = String::new();
    loop {
        let before = d.offset();
        let tok = match d.token() {
            Ok(Some(t)) => t,
            Ok(None) => break,
            Err(_) => return None,
        };
        let after = d.offset();
        match tok {
            Token::Start { name, attrs } => {
                if style_depth > 0 {
                    style_depth += 1;
                    continue;
                }
                if ignore_depth > 0 || is_ignored_element(&name.local) {
                    ignore_depth += 1;
                    continue;
                }
                if name.local == "style" {
                    style_depth = 1;
                    cur_start = before;
                    text.clear();
                    continue;
                }
                let mut el = CssElement {
                    start: before,
                    end: after,
                    local: name.local.clone(),
                    id: String::new(),
                    classes: Vec::new(),
                    style: String::new(),
                    has_style: false,
                    attrs: HashMap::new(),
                };
                for a in attrs {
                    if !a.name.space.is_empty() {
                        continue;
                    }
                    match a.name.local.as_str() {
                        "id" => el.id = a.value.clone(),
                        "class" => {
                            el.classes = a.value.split_whitespace().map(str::to_owned).collect();
                            doc.has_class_or_style = true;
                        }
                        "style" => {
                            el.style = a.value.clone();
                            el.has_style = true;
                            doc.has_class_or_style = true;
                        }
                        _ => {}
                    }
                    el.attrs.insert(a.name.local, a.value);
                }
                doc.elements.push(el);
            }
            Token::End { .. } => {
                if ignore_depth > 0 {
                    ignore_depth -= 1;
                    continue;
                }
                if style_depth > 0 {
                    style_depth -= 1;
                    if style_depth == 0 {
                        doc.styles.push(CssStyleBlock {
                            start: cur_start,
                            end: after,
                            text: std::mem::take(&mut text),
                        });
                    }
                }
            }
            Token::CharData(t) if style_depth == 1 => text.push_str(&t),
            _ => {}
        }
    }
    Some(doc)
}

/// Removes a `<style>` element, and its whole line when nothing else shares
/// it, so no blank line is left behind.
fn style_removal(body: &str, start: usize, end: usize) -> Splice {
    let plain = Splice {
        start,
        end,
        text: String::new(),
    };
    let line_start = body[..start].rfind('\n').map_or(0, |i| i + 1);
    if !body[line_start..start].trim_matches([' ', '\t']).is_empty() {
        return plain;
    }
    let rest = &body[end..];
    let line_end = rest.find('\n').map_or(rest.len(), |i| i + 1);
    if !rest[..line_end]
        .trim_end_matches([' ', '\t', '\r', '\n'])
        .is_empty()
    {
        return plain;
    }
    Splice {
        start: line_start,
        end: end + line_end,
        text: String::new(),
    }
}

// --- CSS parsing ---

#[derive(Debug, Clone)]
struct CssDecl {
    prop: String,
    value: String,
    important: bool,
    order: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct CssCompound {
    /// `""` or `*` match any element.
    typ: String,
    ids: Vec<String>,
    classes: Vec<String>,
}

impl CssCompound {
    fn specificity(&self) -> [usize; 3] {
        let types = usize::from(!self.typ.is_empty() && self.typ != "*");
        [self.ids.len(), self.classes.len(), types]
    }

    fn matches(&self, el: &CssElement) -> bool {
        if !self.typ.is_empty() && self.typ != "*" && self.typ != el.local {
            return false;
        }
        if self.ids.iter().any(|id| el.id != *id) {
            return false;
        }
        self.classes.iter().all(|want| el.classes.contains(want))
    }
}

struct CssRule {
    selectors: Vec<CssCompound>,
    decls: Vec<CssDecl>,
}

fn strip_css_comments(css: &str) -> Result<String, AppError> {
    let mut b = String::new();
    let mut css = css;
    loop {
        let Some(i) = css.find("/*") else {
            b.push_str(css);
            return Ok(b);
        };
        b.push_str(&css[..i]);
        let Some(j) = css[i + 2..].find("*/") else {
            return Err(css_invalid(
                "a <style> element has an unterminated /* comment".into(),
            ));
        };
        b.push(' ');
        css = &css[i + 2 + j + 2..];
    }
}

fn parse_stylesheet(css: &str, order: &mut i64) -> Result<Vec<CssRule>, AppError> {
    // Escapes are refused rather than decoded: valid_svg's checks for
    // external URLs read the attributes this CSS becomes, not the CSS.
    if css.contains('\\') {
        return Err(css_invalid(
            "a <style> element uses a CSS escape (\\), which can't be converted; write the characters themselves".into(),
        ));
    }
    let stripped = strip_css_comments(css)?;
    let mut css: &str = &stripped;
    let mut rules = Vec::new();
    const WS: [char; 5] = [' ', '\t', '\r', '\n', '\x0c'];
    loop {
        css = css.trim_start_matches(WS);
        // HTML comment markers are allowed around a stylesheet and mean nothing.
        css = css.strip_prefix("<!--").unwrap_or(css);
        css = css.strip_prefix("-->").unwrap_or(css);
        css = css.trim_start_matches(WS);
        if css.is_empty() {
            return Ok(rules);
        }
        if css.starts_with('@') {
            let name = match css.find([' ', '\t', '\r', '\n', '\x0c', '{', ';', '(']) {
                Some(k) if k > 0 => &css[..k],
                _ => css,
            };
            return Err(css_invalid(format!(
                "the <style> at-rule {} can't be converted; mockups can't use at-rules, so put the properties on the elements instead",
                go_quote(name)
            )));
        }
        let Some(open) = css.find('{') else {
            return Err(css_invalid(format!(
                "the <style> text {} isn't a rule (selectors {{ declarations }})",
                go_quote(&collapse_space(css))
            )));
        };
        let sel_text = collapse_space(&css[..open]);
        if sel_text.contains(['}', ';']) {
            return Err(css_invalid(format!(
                "the <style> text {} isn't a rule (selectors {{ declarations }})",
                go_quote(&sel_text)
            )));
        }
        let close = find_block_end(css, open + 1, &sel_text)?;
        let selectors = parse_selector_list(&sel_text)?;
        let context = format!("the <style> rule {}", quote_css(&sel_text));
        let decls = parse_declarations(&css[open + 1..close], &context, order)?;
        rules.push(CssRule { selectors, decls });
        css = &css[close + 1..];
    }
}

/// The index of the `}` closing the block opened before `i`, skipping quoted
/// strings and refusing nested blocks.
fn find_block_end(css: &str, i: usize, sel_text: &str) -> Result<usize, AppError> {
    let b = css.as_bytes();
    let mut i = i;
    let mut quote = 0u8;
    while i < b.len() {
        let c = b[i];
        if quote != 0 {
            if c == b'\\' {
                i += 1;
            } else if c == quote {
                quote = 0;
            }
        } else if c == b'"' || c == b'\'' {
            quote = c;
        } else if c == b'{' {
            return Err(css_invalid(format!(
                "the <style> rule {} nests rules, which can't be converted; write each rule at the top level with a simple selector",
                go_quote(sel_text)
            )));
        } else if c == b'}' {
            return Ok(i);
        }
        i += 1;
    }
    Err(css_invalid(format!(
        "the <style> rule {} is missing its closing }}",
        go_quote(sel_text)
    )))
}

fn parse_selector_list(list: &str) -> Result<Vec<CssCompound>, AppError> {
    let mut out = Vec::new();
    for part in split_outside(list, b',') {
        let sel = collapse_space(part);
        if sel.is_empty() {
            return Err(css_invalid(format!(
                "the <style> rule {} has an empty selector",
                go_quote(list)
            )));
        }
        out.push(parse_compound(&sel)?);
    }
    Ok(out)
}

fn is_css_ident_byte(c: u8) -> bool {
    c == b'-' || c == b'_' || c >= 0x80 || c.is_ascii_alphanumeric()
}

fn parse_compound(sel: &str) -> Result<CssCompound, AppError> {
    const FIX: &str = "which can't be converted; put the properties on the elements instead";
    let b = sel.as_bytes();
    let mut c = CssCompound::default();
    let mut i = 0;
    let ident = |i: &mut usize| -> String {
        let mut j = *i;
        while j < b.len() && is_css_ident_byte(b[j]) {
            j += 1;
        }
        let s = sel[*i..j].to_owned();
        *i = j;
        s
    };
    if i < b.len() && b[i] == b'*' {
        c.typ = "*".into();
        i += 1;
    } else if i < b.len() && is_css_ident_byte(b[i]) {
        c.typ = ident(&mut i);
    }
    while i < b.len() {
        let ch = b[i];
        match ch {
            b'.' | b'#' => {
                i += 1;
                let name = ident(&mut i);
                if name.is_empty() {
                    return Err(css_invalid(format!(
                        "the <style> rule {} has a malformed selector",
                        go_quote(sel)
                    )));
                }
                if ch == b'.' {
                    c.classes.push(name);
                } else {
                    c.ids.push(name);
                }
            }
            b' ' => {
                let rest = sel[i..].trim_start_matches(' ');
                if rest.starts_with(['>', '+', '~']) {
                    i += sel[i..].len() - rest.len();
                    continue;
                }
                return Err(css_invalid(format!(
                    "the <style> rule {} uses a descendant selector, {FIX}",
                    go_quote(sel)
                )));
            }
            b'>' => {
                return Err(css_invalid(format!(
                    "the <style> rule {} uses a child combinator (>), {FIX}",
                    go_quote(sel)
                )));
            }
            b'+' | b'~' => {
                return Err(css_invalid(format!(
                    "the <style> rule {} uses a sibling combinator ({}), {FIX}",
                    go_quote(sel),
                    ch as char
                )));
            }
            b':' => {
                let mut j = i + 1;
                let mut kind = "pseudo-class";
                if j < b.len() && b[j] == b':' {
                    j += 1;
                    kind = "pseudo-element";
                }
                while j < b.len() && is_css_ident_byte(b[j]) {
                    j += 1;
                }
                return Err(css_invalid(format!(
                    "the <style> rule {} uses the {kind} {}, {FIX}",
                    go_quote(sel),
                    go_quote(&sel[i..j])
                )));
            }
            b'[' => {
                return Err(css_invalid(format!(
                    "the <style> rule {} uses an attribute selector, {FIX}",
                    go_quote(sel)
                )));
            }
            b'&' => {
                return Err(css_invalid(format!(
                    "the <style> rule {} uses nesting (&), {FIX}",
                    go_quote(sel)
                )));
            }
            b'|' => {
                return Err(css_invalid(format!(
                    "the <style> rule {} uses a namespace selector, {FIX}",
                    go_quote(sel)
                )));
            }
            _ => {
                return Err(css_invalid(format!(
                    "the <style> rule {} has a selector that can't be converted; use a type, .class, #id or * selector",
                    go_quote(sel)
                )));
            }
        }
    }
    if c.typ.is_empty() && c.ids.is_empty() && c.classes.is_empty() {
        return Err(css_invalid(format!(
            "the <style> rule {} has a malformed selector",
            go_quote(sel)
        )));
    }
    Ok(c)
}

/// Parses `prop: value; …`. `context` names where the declarations came from,
/// for error messages. Each kept declaration takes the next source order from
/// `order`.
fn parse_declarations(
    block: &str,
    context: &str,
    order: &mut i64,
) -> Result<Vec<CssDecl>, AppError> {
    if block.contains('\\') {
        return Err(css_invalid(format!(
            "{context} uses a CSS escape (\\), which can't be converted; write the characters themselves"
        )));
    }
    let mut out = Vec::new();
    for raw in split_outside(block, b';') {
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        let Some(colon) = raw.find(':') else {
            return Err(css_invalid(format!(
                "{context} has a declaration {} without a colon",
                go_quote(raw)
            )));
        };
        let prop = raw[..colon].trim().to_lowercase();
        let mut value = raw[colon + 1..].trim().to_owned();
        let mut important = false;
        if let Some(m) = CSS_IMPORTANT.find(&value) {
            important = true;
            value = value[..m.start()].trim().to_owned();
        }
        if ignored_css_prop(&prop) {
            continue;
        }
        if prop != "marker" && !MOCKUP_PRESENTATION_PROPS.contains(&prop.as_str()) {
            return Err(css_invalid(format!(
                "{context} sets the property {}, which isn't a mockup SVG presentation attribute and can't be converted; use properties like fill, stroke, opacity or font-size",
                go_quote(&prop)
            )));
        }
        if value.is_empty() {
            return Err(css_invalid(format!(
                "{context} gives the property {} no value",
                go_quote(&prop)
            )));
        }
        let lower = value.to_lowercase();
        for f in ["var(", "calc("] {
            if lower.contains(f) {
                return Err(css_invalid(format!(
                    "{context} sets {} to {}, which uses {f}) and can't be converted; write the value itself",
                    go_quote(&prop),
                    go_quote(&value)
                )));
            }
        }
        let props: Vec<String> = if prop == "marker" {
            vec![
                "marker-start".into(),
                "marker-mid".into(),
                "marker-end".into(),
            ]
        } else {
            vec![prop]
        };
        *order += 1;
        for p in props {
            out.push(CssDecl {
                prop: p,
                value: value.clone(),
                important,
                order: *order,
            });
        }
    }
    Ok(out)
}

fn ignored_css_prop(prop: &str) -> bool {
    matches!(prop, "cursor" | "pointer-events" | "user-select")
        || prop.starts_with("transition")
        || prop.starts_with("-webkit-")
        || prop.starts_with("-moz-")
}

/// Splits `s` on `sep`, ignoring separators inside quotes or parentheses
/// (`url(data:…;base64,…)`, `rgb(1, 2, 3)`).
fn split_outside(s: &str, sep: u8) -> Vec<&str> {
    let b = s.as_bytes();
    let mut parts = Vec::new();
    let (mut depth, mut start) = (0usize, 0usize);
    let mut quote = 0u8;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if quote != 0 {
            if c == b'\\' {
                i += 1;
            } else if c == quote {
                quote = 0;
            }
        } else if c == b'"' || c == b'\'' {
            quote = c;
        } else if c == b'(' {
            depth += 1;
        } else if c == b')' {
            depth = depth.saturating_sub(1);
        } else if c == sep && depth == 0 {
            parts.push(&s[start..i]);
            start = i + 1;
        }
        i += 1;
    }
    parts.push(&s[start.min(s.len())..]);
    parts
}

fn collapse_space(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn quote_css(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\\\""))
}

// --- cascade ---

/// Orders competing declarations: level (0 stylesheet, 1 style attribute,
/// 2 stylesheet `!important`, 3 style attribute `!important`), then
/// specificity (ids, classes, types), then source order.
type CssWeight = (u8, [usize; 3], i64);

/// The winning value of every property some CSS sets on `el`. Presentation
/// attributes rank below all CSS, so any CSS value wins.
fn cascade_element(
    el: &CssElement,
    rules: &[CssRule],
    order: &mut i64,
) -> Result<HashMap<String, String>, AppError> {
    let mut best: HashMap<String, (CssWeight, String)> = HashMap::new();
    let mut offer = |d: &CssDecl, w: CssWeight| {
        if best.get(&d.prop).is_none_or(|(cur, _)| *cur < w) {
            best.insert(d.prop.clone(), (w, d.value.clone()));
        }
    };
    for r in rules {
        let mut spec = [0usize; 3];
        let mut matched = false;
        for s in &r.selectors {
            if !s.matches(el) {
                continue;
            }
            // A selector list's specificity for an element is its most
            // specific matching selector.
            let sp = s.specificity();
            if !matched || spec < sp {
                spec = sp;
            }
            matched = true;
        }
        if !matched {
            continue;
        }
        for d in &r.decls {
            let level = if d.important { 2 } else { 0 };
            offer(d, (level, spec, d.order));
        }
    }
    if el.has_style {
        let decls = parse_declarations(
            &el.style,
            &format!("the style attribute on <{}>", el.local),
            order,
        )?;
        for d in &decls {
            let level = if d.important { 3 } else { 1 };
            offer(d, (level, [0; 3], d.order));
        }
    }
    Ok(best.into_iter().map(|(p, (_, v))| (p, v)).collect())
}

// --- start-tag rewriting ---

struct RawAttr {
    name: String,
    /// Whitespace before the name through the closing quote.
    seg_start: usize,
    seg_end: usize,
    /// Inside the quotes.
    value_start: usize,
    value_end: usize,
    quote: u8,
}

/// Splits a well-formed start tag into the tag name's end, its attributes and
/// the offset of the tail (whitespace, optional `/`, `>`).
fn scan_raw_start_tag(tag: &str) -> (usize, Vec<RawAttr>, usize) {
    let b = tag.as_bytes();
    let is_space = |c: u8| matches!(c, b' ' | b'\t' | b'\n' | b'\r');
    let mut i = 1;
    while i < b.len() && !is_space(b[i]) && b[i] != b'/' && b[i] != b'>' {
        i += 1;
    }
    let name_end = i;
    let mut attrs = Vec::new();
    loop {
        let seg = i;
        while i < b.len() && is_space(b[i]) {
            i += 1;
        }
        if i >= b.len() || b[i] == b'/' || b[i] == b'>' {
            return (name_end, attrs, seg);
        }
        let n = i;
        while i < b.len() && !is_space(b[i]) && b[i] != b'=' {
            i += 1;
        }
        let name = tag[n..i].to_owned();
        while i < b.len() && b[i] != b'"' && b[i] != b'\'' {
            i += 1;
        }
        if i >= b.len() {
            return (name_end, attrs, seg);
        }
        let quote = b[i];
        let value_start = i + 1;
        let Some(end) = tag[value_start..].find(quote as char) else {
            return (name_end, attrs, seg);
        };
        let value_end = value_start + end;
        let seg_end = value_end + 1;
        i = seg_end;
        attrs.push(RawAttr {
            name,
            seg_start: seg,
            seg_end,
            value_start,
            value_end,
            quote,
        });
    }
}

fn escape_attr_value(v: &str, quote: u8) -> String {
    let v = v.replace('&', "&amp;").replace('<', "&lt;");
    if quote == b'\'' {
        v.replace('\'', "&apos;")
    } else {
        v.replace('"', "&quot;")
    }
}

/// Drops class and style, sets the cascaded values and keeps everything else
/// (name, attribute order, quoting, spacing) as written. `None` when nothing
/// changed.
fn rewrite_start_tag(
    tag: &str,
    el: &CssElement,
    values: &HashMap<String, String>,
) -> Option<String> {
    let (name_end, attrs, tail) = scan_raw_start_tag(tag);
    let mut changed = false;
    let mut done: Vec<&str> = Vec::new();
    let mut b = String::new();
    b.push_str(&tag[..name_end]);
    for a in &attrs {
        if a.name == "class" || a.name == "style" {
            changed = true;
            continue;
        }
        let Some(v) = values.get(&a.name) else {
            b.push_str(&tag[a.seg_start..a.seg_end]);
            continue;
        };
        done.push(&a.name);
        if el.attrs.get(&a.name) == Some(v) {
            b.push_str(&tag[a.seg_start..a.seg_end]);
            continue;
        }
        changed = true;
        b.push_str(&tag[a.seg_start..a.value_start]);
        b.push_str(&escape_attr_value(v, a.quote));
        b.push_str(&tag[a.value_end..a.seg_end]);
    }
    for p in MOCKUP_PRESENTATION_PROPS {
        let Some(v) = values.get(*p) else { continue };
        if done.contains(p) {
            continue;
        }
        changed = true;
        b.push_str(&format!(" {p}=\"{}\"", escape_attr_value(v, b'"')));
    }
    b.push_str(&tag[tail..]);
    changed.then_some(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::artifacts::test_support::{glob, read};
    use std::path::Path;

    #[test]
    fn normalize_fixtures() {
        let ins = glob("normalize", ".in.svg");
        assert!(!ins.is_empty(), "no normalize fixtures");
        for input in ins {
            let name = input.to_string_lossy().into_owned();
            let want = read(Path::new(&name.replace(".in.svg", ".out.svg")));
            let got = normalize_mockup_svg(&read(&input)).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(got, want, "{name}");
            for bad in ["<style", " class=", " style="] {
                assert!(!got.contains(bad), "{name}: output still contains {bad:?}");
            }
        }
    }

    #[test]
    fn normalize_rejects() {
        // Each fixture's error must name the offending rule or property.
        let mentions: HashMap<&str, &str> = HashMap::from([
            (
                "attribute-selector",
                r#""rect[width]" uses an attribute selector"#,
            ),
            ("child-combinator", r#""g > rect" uses a child combinator"#),
            (
                "descendant-selector",
                r#""g rect" uses a descendant selector"#,
            ),
            ("media-query", r#"at-rule "@media""#),
            (
                "pseudo-class",
                r#""rect:hover" uses the pseudo-class ":hover""#,
            ),
            ("unknown-property", r#"the property "filter""#),
            ("var-value", r#""var(--accent)""#),
        ]);
        let files = glob("normalize-reject", ".svg");
        assert!(!files.is_empty(), "no normalize-reject fixtures");
        for f in files {
            let name = f
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .trim_end_matches(".svg")
                .to_owned();
            let want = mentions
                .get(name.as_str())
                .unwrap_or_else(|| panic!("add the expected message for {name} to the table"));
            match normalize_mockup_svg(&read(&f)) {
                Err(AppError::Invalid { field, message }) => {
                    assert_eq!(field, "svg", "{name}");
                    assert!(
                        message.contains(want),
                        "{name}: {message:?} doesn't mention {want:?}"
                    );
                }
                other => panic!("{name}: err = {other:?}, want an invalid error on svg"),
            }
        }
    }

    #[test]
    fn normalize_pass_through() {
        for (name, body) in [
            (
                "no css",
                r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1 1"><rect  width='1'   height="1"/></svg>"#,
            ),
            (
                "malformed",
                r#"<svg xmlns="http://www.w3.org/2000/svg"><style>g rect{}</style><rect class="x">"#,
            ),
        ] {
            assert_eq!(
                normalize_mockup_svg(body).as_deref().ok(),
                Some(body),
                "{name}"
            );
        }
    }

    fn compound(typ: &str, classes: &[&str], ids: &[&str]) -> CssCompound {
        CssCompound {
            typ: typ.into(),
            classes: classes.iter().map(|s| (*s).into()).collect(),
            ids: ids.iter().map(|s| (*s).into()).collect(),
        }
    }

    #[test]
    fn parse_selector_list_cases() {
        let got = parse_selector_list("rect.card#a, .a.b ,*, #x, text").expect("parse");
        let want = vec![
            compound("rect", &["card"], &["a"]),
            compound("", &["a", "b"], &[]),
            compound("*", &[], &[]),
            compound("", &[], &["x"]),
            compound("text", &[], &[]),
        ];
        assert_eq!(got, want);
        let specs = [[1, 1, 1], [0, 2, 0], [0, 0, 0], [1, 0, 0], [0, 0, 1]];
        for (c, s) in got.iter().zip(specs) {
            assert_eq!(c.specificity(), s, "{c:?}");
        }
        for (sel, want) in [
            ("g rect", "descendant selector"),
            ("g>rect", "child combinator"),
            ("a + b", "sibling combinator (+)"),
            ("a ~ b", "sibling combinator (~)"),
            ("rect::before", r#"pseudo-element "::before""#),
            ("a:not(.b)", r#"pseudo-class ":not""#),
            (".a[x=y]", "attribute selector"),
            ("&.a", "nesting"),
            ("svg|rect", "namespace selector"),
            (".", "malformed selector"),
            ("rect,", "empty selector"),
        ] {
            match parse_selector_list(sel) {
                Err(e) => assert!(e.to_string().contains(want), "{sel}: {e}"),
                Ok(v) => panic!("{sel}: parsed as {v:?}, want an error mentioning {want:?}"),
            }
        }
    }

    #[test]
    fn parse_stylesheet_errors() {
        for (css, want) in [
            ("@import url(a.css);", r#"at-rule "@import""#),
            ("@font-face { font-family: x }", r#"at-rule "@font-face""#),
            (".a { .b { fill: red } }", "nests rules"),
            (".a { fill: red", "missing its closing }"),
            (".a { fill: calc(1 + 2) }", "calc()"),
            (".a { --accent: red }", r#"the property "--accent""#),
            (".a { fill }", "without a colon"),
            (".a { fill: }", "no value"),
            ("/* open", "unterminated /* comment"),
        ] {
            let mut order = 0;
            match parse_stylesheet(css, &mut order) {
                Err(e) => assert!(e.to_string().contains(want), "{css}: {e}"),
                Ok(_) => panic!("{css}: parsed, want an error mentioning {want:?}"),
            }
        }
    }

    #[test]
    fn cascade_order() {
        let svg = |css: &str, attrs: &str| {
            format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1 1"><style>{css}</style><rect id="r" class="c" {attrs}/></svg>"#
            )
        };
        let cases: &[(&str, &str, &str, &str)] = &[
            (
                "css beats presentation attribute",
                "rect{fill:red}",
                r#"fill="blue""#,
                r#"fill="red""#,
            ),
            (
                "class beats type",
                ".c{fill:red} rect{fill:blue}",
                "",
                r#"fill="red""#,
            ),
            (
                "id beats class",
                "#r{fill:red} .c{fill:blue}",
                "",
                r#"fill="red""#,
            ),
            (
                "compound beats single",
                ".c{fill:blue} rect.c{fill:red}",
                "",
                r#"fill="red""#,
            ),
            (
                "later rule wins at equal specificity",
                ".c{fill:blue} .c{fill:red}",
                "",
                r#"fill="red""#,
            ),
            (
                "later declaration in a rule wins",
                ".c{fill:blue;fill:red}",
                "",
                r#"fill="red""#,
            ),
            (
                "most specific matching selector of a list",
                "#r, rect{fill:red} .c{fill:blue}",
                "",
                r#"fill="red""#,
            ),
            (
                "style beats id",
                "#r{fill:blue}",
                r#"style="fill:red""#,
                r#"fill="red""#,
            ),
            (
                "sheet important beats style",
                "rect{fill:red!important}",
                r#"style="fill:blue""#,
                r#"fill="red""#,
            ),
            (
                "important type beats id",
                "rect{fill:red !IMPORTANT} #r{fill:blue}",
                "",
                r#"fill="red""#,
            ),
            (
                "style important beats sheet important",
                "#r{fill:blue!important}",
                r#"style="fill:red!important""#,
                r#"fill="red""#,
            ),
            (
                "later style declaration wins",
                "",
                r#"style="fill:blue;fill:red""#,
                r#"fill="red""#,
            ),
            ("universal applies", "*{fill:red}", "", r#"fill="red""#),
            (
                "value escaped",
                r#"rect{font-family:"A&lt;B"&amp;x}"#,
                "",
                r#"font-family="&quot;A&lt;B&quot;&amp;x""#,
            ),
        ];
        for (name, css, attrs, want) in cases {
            let got =
                normalize_mockup_svg(&svg(css, attrs)).unwrap_or_else(|e| panic!("{name}: {e}"));
            let rect = &got[got.find("<rect").unwrap_or(0)..];
            let rect = rect[..rect.find('>').unwrap_or(rect.len())]
                .trim_end_matches('/')
                .trim();
            assert_eq!(rect, format!(r#"<rect id="r" {want}"#), "{name}");
        }
    }
}
