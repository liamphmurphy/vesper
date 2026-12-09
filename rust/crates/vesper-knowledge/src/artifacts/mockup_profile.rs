//! Port of `server/internal/artifacts/mockup_profile.go`.
//!
//! Mockup SVG profile v1 is the subset of SVG the Mac app's native renderer
//! draws completely, so a reviewed mockup means exactly one picture. The app's
//! `MockupSVGProfile` enforces the same rules; `testdata/mockup-svg` keeps the
//! two in step. XML is read with the in-crate [`super::xmltok`] decoder, so the
//! text after "isn't well-formed XML:" differs from Go's.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;
use vesper_core::error::AppError;

use super::go_quote;
use super::xmltok::{Decoder, Name, Token};

const SVG_NS: &str = "http://www.w3.org/2000/svg";
const XLINK_NS: &str = "http://www.w3.org/1999/xlink";

const MAX_MOCKUP_ELEMENTS: usize = 5000;
const MAX_MOCKUP_DEPTH: usize = 32;
/// Bounds one rejection: enough for an agent to fix a document in one try
/// without burying the first problem.
const MAX_MOCKUP_PROBLEMS: usize = 5;

const DRAWN_ELEMENTS: &[&str] = &[
    "g", "rect", "circle", "ellipse", "line", "polyline", "polygon", "path", "text", "tspan",
    "image", "use",
];
const REFERENCED_ELEMENTS: &[&str] = &[
    "defs",
    "symbol",
    "linearGradient",
    "radialGradient",
    "stop",
    "clipPath",
    "mask",
    "pattern",
    "marker",
];
const IGNORED_ELEMENTS: &[&str] = &["title", "desc", "metadata"];

/// Elements whose content the profile ignores.
pub(crate) fn is_ignored_element(local: &str) -> bool {
    IGNORED_ELEMENTS.contains(&local)
}

/// Elements an agent is likely to reach for, with what to do instead.
fn element_hint(local: &str) -> &'static str {
    match local {
        "svg" => {
            "an <svg> can only be the root; group with <g transform=…> or reuse with <symbol> and <use>"
        }
        "style" => "use presentation attributes like fill=\"#fff\" instead of CSS",
        "filter" => {
            "filters aren't drawn; fake shadows and glows with extra shapes, e.g. a semi-transparent rect offset behind"
        }
        "foreignObject" => "draw text with <text> and <tspan> instead of HTML",
        "textPath" => "position text with x, y and transform instead",
        "a" => "links aren't drawn; use a <g>",
        "switch" => "keep only the branch you want drawn",
        _ => "",
    }
}

const IGNORED_ATTRS: &[&str] = &[
    "xmlns",
    "version",
    "baseProfile",
    "xml:space",
    "xml:lang",
    "lang",
    "role",
    "focusable",
    "pointer-events",
];

/// Attributes that size a viewport. The profile table lists root, use, image,
/// rect, pattern, mask and symbol; markers have a viewBox too.
const VIEWPORT_ELEMENTS: &[&str] = &[
    "svg", "use", "image", "rect", "pattern", "mask", "symbol", "marker",
];

fn attr_hint(name: &str) -> &'static str {
    match name {
        "class" => "use presentation attributes like fill=\"#fff\"",
        "style" => "write each property as its own attribute, like fill=\"#fff\"",
        "filter" => {
            "filters aren't drawn; fake shadows and glows with extra shapes, e.g. a semi-transparent rect offset behind"
        }
        "textLength" => "position text with x, y, dx and dy",
        "rotate" => "rotate a whole <text> or <tspan> with transform=\"rotate(…)\"",
        _ => "",
    }
}

const UNITS: &[&str] = &["userSpaceOnUse", "objectBoundingBox"];

fn enum_values(name: &str) -> Option<&'static [&'static str]> {
    Some(match name {
        "fill-rule" | "clip-rule" => &["nonzero", "evenodd"],
        "stroke-linecap" => &["butt", "round", "square"],
        "stroke-linejoin" => &["miter", "round", "bevel"],
        "display" => &["inline", "block", "none"],
        "visibility" => &["visible", "hidden", "collapse"],
        "clipPathUnits"
        | "maskUnits"
        | "maskContentUnits"
        | "gradientUnits"
        | "patternUnits"
        | "patternContentUnits" => UNITS,
        "markerUnits" => &["strokeWidth", "userSpaceOnUse"],
        "spreadMethod" => &["pad", "reflect", "repeat"],
        "text-anchor" => &["start", "middle", "end"],
        "dominant-baseline" => &["auto", "alphabetic", "middle", "central", "hanging"],
        "font-style" => &["normal", "italic", "oblique"],
        "font-weight" => &[
            "normal", "bold", "bolder", "lighter", "100", "200", "300", "400", "500", "600", "700",
            "800", "900",
        ],
        "text-decoration" => &["none", "underline", "line-through"],
        _ => return None,
    })
}

// Lengths: % only where the spec allows it.
const PERCENT_LENGTHS: &[&str] = &[
    "x", "y", "width", "height", "cx", "cy", "r", "rx", "ry", "x1", "y1", "x2", "y2", "fx", "fy",
    "fr",
];
const PLAIN_LENGTHS: &[&str] = &[
    "dx",
    "dy",
    "stroke-width",
    "stroke-dashoffset",
    "font-size",
    "letter-spacing",
    "markerWidth",
    "markerHeight",
    "refX",
    "refY",
];
const NUMBER_ATTRS: &[&str] = &[
    "opacity",
    "fill-opacity",
    "stroke-opacity",
    "stop-opacity",
    "stroke-miterlimit",
];
const SINGLE_VALUE: &[&str] = &["x", "y", "dx", "dy"];
const TRANSFORM_ATTRS: &[&str] = &["transform", "gradientTransform", "patternTransform"];

fn ref_attr_kind(name: &str) -> Option<&'static str> {
    match name {
        "clip-path" => Some("clipPath"),
        "mask" => Some("mask"),
        "marker-start" | "marker-mid" | "marker-end" => Some("marker"),
        _ => None,
    }
}

/// Every attribute the profile draws.
const PROFILE_ATTRS: &[&str] = &[
    "id",
    "viewBox",
    "preserveAspectRatio",
    "x",
    "y",
    "width",
    "height",
    "rx",
    "ry",
    "cx",
    "cy",
    "r",
    "fx",
    "fy",
    "fr",
    "x1",
    "y1",
    "x2",
    "y2",
    "points",
    "d",
    "transform",
    "dx",
    "dy",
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
    "clipPathUnits",
    "maskUnits",
    "maskContentUnits",
    "gradientUnits",
    "gradientTransform",
    "spreadMethod",
    "offset",
    "stop-color",
    "stop-opacity",
    "href",
    "xlink:href",
    "patternUnits",
    "patternContentUnits",
    "patternTransform",
    "marker-start",
    "marker-mid",
    "marker-end",
    "markerWidth",
    "markerHeight",
    "markerUnits",
    "refX",
    "refY",
    "orient",
    "font-family",
    "font-size",
    "font-weight",
    "font-style",
    "text-anchor",
    "dominant-baseline",
    "letter-spacing",
    "text-decoration",
];

// What a use may show, and what paint and gradient references may point at.
const USE_TARGETS: &[&str] = &[
    "g", "rect", "circle", "ellipse", "line", "polyline", "polygon", "path", "text", "image",
    "use", "symbol",
];
const PAINT_TARGETS: &[&str] = &["linearGradient", "radialGradient", "pattern"];
const GRADIENT_TARGETS: &[&str] = &["linearGradient", "radialGradient"];

macro_rules! re {
    ($name:ident, $pat:expr) => {
        #[allow(clippy::expect_used)]
        static $name: LazyLock<Regex> =
            LazyLock::new(|| Regex::new($pat).expect(concat!(stringify!($name), " pattern")));
    };
}

re!(
    NUMBER_RE,
    r"^[+-]?([0-9]+(\.[0-9]*)?|\.[0-9]+)([eE][+-]?[0-9]+)?"
);
re!(
    URL_REF_RE,
    r#"^url\([\t\n\f\r ]*(['"]?)#([^'"()\t\n\f\r ]+)['"]?[\t\n\f\r ]*\)[\t\n\f\r ]*(.*)$"#
);
re!(
    DATA_IMAGE_RE,
    r"(?i)^data:image/(png|jpeg|gif|webp);base64,[A-Za-z0-9+/=\t\n\f\r ]*$"
);
re!(ALIGN_RE, r"^x(Min|Mid|Max)Y(Min|Mid|Max)$");
re!(
    HEX_COLOR_RE,
    r"^#([0-9a-fA-F]{3}|[0-9a-fA-F]{4}|[0-9a-fA-F]{6}|[0-9a-fA-F]{8})$"
);
re!(COLOR_FUNC_RE, r"(?i)^(rgba?|hsla?)\((.*)\)$");

fn number_prefix(s: &str) -> &str {
    NUMBER_RE.find(s).map_or("", |m| m.as_str())
}

/// An element of a mockup outside ignored content.
struct SvgNode {
    /// As written, with any prefix.
    name: String,
    local: String,
    attrs: Vec<SvgAttr>,
    parent: Option<usize>,
    children: Vec<usize>,
}

struct SvgAttr {
    /// `href`, `xlink:href` (whatever its prefix), `aria-label`.
    name: String,
    value: String,
    /// In a namespace the profile doesn't know, like `inkscape:label`.
    foreign: bool,
}

/// The element tree, stored in an arena.
struct Tree {
    nodes: Vec<SvgNode>,
}

impl Tree {
    fn attr(&self, n: usize, name: &str) -> Option<&str> {
        self.nodes[n]
            .attrs
            .iter()
            .find(|a| a.name == name)
            .map(|a| a.value.as_str())
    }

    /// The node's href, preferring the SVG 2 attribute over `xlink:href`.
    fn href(&self, n: usize) -> Option<&str> {
        self.attr(n, "href").or_else(|| self.attr(n, "xlink:href"))
    }

    /// Calls `f` on `n` and its descendants in document order.
    fn walk(&self, n: usize, f: &mut dyn FnMut(usize)) {
        f(n);
        for &c in &self.nodes[n].children {
            self.walk(c, f);
        }
    }
}

#[derive(Default)]
struct Problems(Vec<String>);

impl Problems {
    fn add(&mut self, msg: String) {
        if self.0.len() < MAX_MOCKUP_PROBLEMS {
            self.0.push(msg);
        }
    }

    fn full(&self) -> bool {
        self.0.len() >= MAX_MOCKUP_PROBLEMS
    }

    fn err(&self) -> Result<(), AppError> {
        match self.0.len() {
            0 => Ok(()),
            1 => Err(AppError::invalid("svg", self.0[0].clone())),
            n => {
                let mut b = String::from("doesn't conform to mockup SVG profile v1:");
                for (i, s) in self.0.iter().enumerate() {
                    b.push_str(&format!(" ({}) {s}", i + 1));
                    if i < n - 1 {
                        b.push(';');
                    }
                }
                Err(AppError::invalid("svg", b))
            }
        }
    }
}

/// Checks that `body` conforms to mockup SVG profile v1: the elements,
/// attributes and values the native renderer draws, with every reference
/// resolved. Run [`super::valid_svg`] first for the security rules; this only
/// narrows them. Up to five problems are reported together.
pub fn validate_mockup_profile(body: &str) -> Result<(), AppError> {
    let (tree, mut p) = parse_mockup_tree(body);
    let Some(tree) = tree else {
        return p.err();
    };
    if p.full() {
        return p.err();
    }
    let mut ids: HashMap<String, usize> = HashMap::new();
    tree.walk(0, &mut |n| {
        if let Some(id) = tree.attr(n, "id")
            && !id.is_empty()
        {
            ids.entry(id.to_owned()).or_insert(n);
        }
    });
    check_root(&tree, &mut p);
    let mut all = Vec::new();
    tree.walk(0, &mut |n| all.push(n));
    for n in all {
        if !p.full() {
            check_attrs(&tree, n, &ids, &mut p);
        }
    }
    if !p.full() {
        check_use_cycles(&tree, &ids, &mut p);
    }
    p.err()
}

struct Frame {
    name: String,
    ns: HashMap<String, String>,
}

fn resolve_prefix(stack: &[Frame], prefix: &str) -> String {
    if prefix == "xml" {
        return "http://www.w3.org/XML/1998/namespace".to_owned();
    }
    stack
        .iter()
        .rev()
        .find_map(|f| f.ns.get(prefix).cloned())
        .unwrap_or_default()
}

fn qname(n: &Name) -> String {
    if n.space.is_empty() {
        n.local.clone()
    } else {
        format!("{}:{}", n.space, n.local)
    }
}

fn depth(tree: &[SvgNode], mut n: usize) -> usize {
    let mut d = 1;
    while let Some(p) = tree[n].parent {
        d += 1;
        n = p;
    }
    d
}

/// Reads the element tree, checking the document structure and the element
/// allowlist. Ignored elements are dropped with their content. The tree is
/// `None` when the document can't be read; the root is node 0.
fn parse_mockup_tree(body: &str) -> (Option<Tree>, Problems) {
    let mut p = Problems::default();
    let mut dec = Decoder::raw(body);
    let mut stack: Vec<Frame> = Vec::new();
    let mut nodes: Vec<SvgNode> = Vec::new();
    let mut cur: Option<usize> = None;
    let mut skip = 0usize; // depth inside ignored or rejected content
    let mut elements = 0usize; // counted outside ignored content
    let mut closed = false; // the root has ended
    loop {
        let tok = match dec.token() {
            Ok(Some(t)) => t,
            Ok(None) => break,
            Err(e) => {
                p.add(format!("isn't well-formed XML: {e}"));
                return (None, p);
            }
        };
        match tok {
            Token::Directive => {
                p.add("can't contain a DOCTYPE or entity declaration".into());
                return (None, p);
            }
            Token::Start { name, attrs } => {
                let mut f = Frame {
                    name: qname(&name),
                    ns: HashMap::new(),
                };
                for a in &attrs {
                    if a.name.space.is_empty() && a.name.local == "xmlns" {
                        f.ns.insert(String::new(), a.value.clone());
                    } else if a.name.space == "xmlns" {
                        f.ns.insert(a.name.local.clone(), a.value.clone());
                    }
                }
                let fname = f.name.clone();
                stack.push(f);
                if closed {
                    p.add(
                        "has content after the root </svg>; a mockup is one <svg> element".into(),
                    );
                    return (None, p);
                }
                if skip > 0 {
                    skip += 1;
                    continue;
                }
                let ns = resolve_prefix(&stack, &name.space);
                if nodes.is_empty() {
                    if name.local != "svg" || ns != SVG_NS {
                        p.add(format!(
                            r#"the root element must be <svg xmlns="{SVG_NS}">"#
                        ));
                        return (None, p);
                    }
                } else if ns != SVG_NS {
                    p.add(format!(
                        "<{fname}> isn't an SVG element; mockups draw only SVG"
                    ));
                    skip = 1;
                    continue;
                } else if is_ignored_element(&name.local) {
                    skip = 1;
                    continue;
                } else if !DRAWN_ELEMENTS.contains(&name.local.as_str())
                    && !REFERENCED_ELEMENTS.contains(&name.local.as_str())
                {
                    let mut hint = element_hint(&name.local);
                    if hint.is_empty()
                        && (name.local.starts_with("fe")
                            || name.local.starts_with("animate")
                            || name.local == "set")
                    {
                        hint = "mockups are static pictures; remove it";
                    }
                    if hint.is_empty() {
                        hint = "profile v1 draws svg, g, rect, circle, ellipse, line, polyline, polygon, path, text, tspan, image and use, with defs, symbol, gradients, stop, clipPath, mask, pattern and marker";
                    }
                    p.add(format!("<{fname}> isn't allowed in mockups; {hint}"));
                    if p.full() {
                        return (Some(Tree { nodes }).filter(|t| !t.nodes.is_empty()), p);
                    }
                    skip = 1;
                    continue;
                }
                elements += 1;
                if elements > MAX_MOCKUP_ELEMENTS {
                    p.add(format!(
                        "has more than {MAX_MOCKUP_ELEMENTS} elements; simplify the mockup or reuse parts with <use>"
                    ));
                    return (Some(Tree { nodes }).filter(|t| !t.nodes.is_empty()), p);
                }
                let mut n = SvgNode {
                    name: fname,
                    local: name.local.clone(),
                    attrs: Vec::new(),
                    parent: cur,
                    children: Vec::new(),
                };
                for a in &attrs {
                    let mut at = SvgAttr {
                        name: qname(&a.name),
                        value: a.value.clone(),
                        foreign: false,
                    };
                    match a.name.space.as_str() {
                        "" | "xmlns" | "xml" => {}
                        sp => {
                            if resolve_prefix(&stack, sp) == XLINK_NS {
                                at.name = format!("xlink:{}", a.name.local);
                            } else {
                                at.foreign = true;
                            }
                        }
                    }
                    n.attrs.push(at);
                }
                let idx = nodes.len();
                nodes.push(n);
                if let Some(c) = cur {
                    nodes[c].children.push(idx);
                }
                cur = Some(idx);
                if depth(&nodes, idx) > MAX_MOCKUP_DEPTH {
                    p.add(format!(
                        "nests elements more than {MAX_MOCKUP_DEPTH} deep; flatten the groups"
                    ));
                    return (Some(Tree { nodes }), p);
                }
            }
            Token::End { name } => {
                if stack.last().is_none_or(|f| f.name != qname(&name)) {
                    p.add(format!(
                        "isn't well-formed XML: unexpected </{}>",
                        qname(&name)
                    ));
                    return (None, p);
                }
                stack.pop();
                if skip > 0 {
                    skip -= 1;
                    continue;
                }
                if cur == Some(0) {
                    closed = true;
                }
                cur = cur.and_then(|c| nodes[c].parent);
            }
            _ => {}
        }
    }
    if nodes.is_empty() {
        p.add(format!(r#"must contain an <svg xmlns="{SVG_NS}"> element"#));
        return (None, p);
    }
    if !closed {
        p.add("isn't well-formed XML: <svg> isn't closed".into());
        return (None, p);
    }
    (Some(Tree { nodes }), p)
}

/// Requires a drawable size: a positive viewBox, or numeric width and height,
/// which then define it.
fn check_root(t: &Tree, p: &mut Problems) {
    if t.attr(0, "viewBox").is_some() {
        return; // a bad viewBox is reported with the root's other attributes
    }
    if let (Some(w), Some(h)) = (t.attr(0, "width"), t.attr(0, "height"))
        && is_plain_length(w)
        && is_plain_length(h)
        && positive(w)
        && positive(h)
    {
        return;
    }
    p.add(r#"the root <svg> needs a viewBox with a positive size, like viewBox="0 0 1280 800" (or numeric width and height)"#.into());
}

fn is_plain_length(v: &str) -> bool {
    let s = v.trim();
    let n = number_prefix(s).len();
    n > 0 && (s[n..].is_empty() || &s[n..] == "px")
}

fn positive(v: &str) -> bool {
    number_prefix(v.trim())
        .parse::<f64>()
        .is_ok_and(|f| f > 0.0)
}

fn check_attrs(t: &Tree, n: usize, ids: &HashMap<String, usize>, p: &mut Problems) {
    let node = &t.nodes[n];
    let mut seen: HashSet<&str> = HashSet::new();
    for a in &node.attrs {
        if p.full() {
            return;
        }
        if !seen.insert(a.name.as_str()) {
            p.add(format!(
                "<{}> has attribute {} twice; keep one",
                node.name, a.name
            ));
            continue;
        }
        if IGNORED_ATTRS.contains(&a.name.as_str())
            || a.name.starts_with("xmlns:")
            || a.name.starts_with("aria-")
            || a.name.starts_with("data-")
        {
            continue;
        }
        if a.foreign || !PROFILE_ATTRS.contains(&a.name.as_str()) {
            if a.foreign && a.name.starts_with("xlink:") {
                p.add(format!(
                    "<{}> attribute {} uses an undeclared xlink prefix; write plain href",
                    node.name, a.name
                ));
            } else if a.foreign {
                p.add(format!(
                    "<{}> attribute {} isn't allowed in mockups; remove editor-specific attributes",
                    node.name, a.name
                ));
            } else if !attr_hint(&a.name).is_empty() {
                p.add(format!(
                    "<{}> attribute {} isn't allowed in mockups; {}",
                    node.name,
                    a.name,
                    attr_hint(&a.name)
                ));
            } else {
                p.add(format!(
                    "<{}> attribute {} isn't allowed in mockups; remove it (profile v1 draws presentation attributes like fill, stroke, opacity, transform and font-size)",
                    node.name, a.name
                ));
            }
            continue;
        }
        if (a.name == "viewBox" || a.name == "preserveAspectRatio")
            && !VIEWPORT_ELEMENTS.contains(&node.local.as_str())
        {
            p.add(format!(
                "<{}> attribute {} isn't allowed in mockups; only svg, symbol, marker, pattern, use, image, rect and mask take it",
                node.name, a.name
            ));
            continue;
        }
        let hint = value_hint(t, n, a, ids);
        if !hint.is_empty() {
            p.add(format!(
                "<{}> attribute {}={} {hint}",
                node.name,
                a.name,
                go_quote(&clip(&a.value))
            ));
        }
    }
}

fn clip(v: &str) -> String {
    if v.len() > 60 {
        format!("{}…", &v[..v.floor_char_boundary(57)])
    } else {
        v.to_owned()
    }
}

/// Says what is wrong with an attribute's value and what to write instead, or
/// `""` when it conforms.
fn value_hint(t: &Tree, n: usize, a: &SvgAttr, ids: &HashMap<String, usize>) -> String {
    let v = a.value.trim();
    let name = a.name.as_str();
    let h = css_func_hint(v);
    if !h.is_empty() {
        return h.to_owned();
    }
    if SINGLE_VALUE.contains(&name) && v.split(is_sep).filter(|s| !s.is_empty()).count() > 1 {
        return format!(
            "must be a single number; mockups don't support per-glyph lists, so split the text into <tspan>s with their own {name}"
        );
    }
    if PERCENT_LENGTHS.contains(&name) {
        return length_hint(name, v, true);
    }
    if PLAIN_LENGTHS.contains(&name) {
        if name == "letter-spacing" && v == "normal" {
            return String::new();
        }
        return length_hint(name, v, false);
    }
    if NUMBER_ATTRS.contains(&name) {
        if number_prefix(v) == v && !v.is_empty() {
            return String::new();
        }
        return format!(r#"must be a plain number, like {name}="0.5""#);
    }
    if name == "offset" {
        let s = number_prefix(v);
        if !s.is_empty() && (v == s || v.strip_suffix('%') == Some(s)) {
            return String::new();
        }
        return r#"must be a number or a percentage, like offset="0.5" or offset="50%""#.into();
    }
    if let Some(values) = enum_values(name) {
        if values.contains(&v) {
            return String::new();
        }
        return format!("must be one of {}", values.join(", "));
    }
    match name {
        "orient" => {
            if v == "auto" || v == "auto-start-reverse" || (!v.is_empty() && number_prefix(v) == v)
            {
                String::new()
            } else {
                "must be a number of degrees, auto or auto-start-reverse".into()
            }
        }
        "color" | "stop-color" => {
            if valid_color(v) {
                String::new()
            } else {
                COLOR_HINT.into()
            }
        }
        "fill" | "stroke" => paint_hint(v, t, ids),
        _ if ref_attr_kind(name).is_some() => {
            let kind = ref_attr_kind(name).unwrap_or("");
            if v == "none" {
                return String::new();
            }
            match URL_REF_RE.captures(v) {
                Some(m) if m.get(3).is_none_or(|g| g.as_str().is_empty()) => ref_kind_hint(
                    t,
                    m.get(2).map_or("", |g| g.as_str()),
                    ids,
                    &[kind],
                    &format!("a <{kind}>"),
                ),
                _ => format!("must be none or url(#id) pointing at a <{kind}>"),
            }
        }
        _ if TRANSFORM_ATTRS.contains(&name) => {
            if valid_transform(v) {
                String::new()
            } else {
                r#"must be a list of matrix(), translate(), scale(), rotate() (1 or 3 numbers), skewX() or skewY() with plain numbers, like transform="translate(10 20) rotate(45)""#.into()
            }
        }
        "d" => {
            if valid_path(v) {
                String::new()
            } else {
                "isn't valid path data; start with M and use only the commands M L H V C S Q T A Z (either case) with numbers".into()
            }
        }
        "points" => match number_list(v) {
            Some(nums) if nums.len() % 2 == 0 => String::new(),
            _ => r#"must be pairs of numbers, like points="0,0 10,0 10,10""#.into(),
        },
        "viewBox" => view_box_hint(v),
        "preserveAspectRatio" => {
            let f: Vec<&str> = v.split_whitespace().collect();
            if f.len() == 1 && f[0] == "none" {
                return String::new();
            }
            if (f.len() == 1 || (f.len() == 2 && (f[1] == "meet" || f[1] == "slice")))
                && ALIGN_RE.is_match(f[0])
            {
                return String::new();
            }
            r#"must be none or xMinYMin…xMaxYMax with an optional meet or slice, like preserveAspectRatio="xMidYMid meet""#.into()
        }
        "stroke-dasharray" => {
            if v == "none" {
                return String::new();
            }
            let bad =
                || r#"must be none or a list of numbers, like stroke-dasharray="4 2""#.to_owned();
            for part in v.split(is_sep).filter(|s| !s.is_empty()) {
                if !is_plain_length(part) {
                    return bad();
                }
            }
            if v.is_empty() {
                return bad();
            }
            String::new()
        }
        "font-family" => {
            if v.is_empty() {
                r#"is empty; name a family, like font-family="system-ui, sans-serif""#.into()
            } else {
                String::new()
            }
        }
        "id" => {
            if v.is_empty() || v.contains([' ', '\t', '\n', '\r']) {
                "must be a non-empty name without spaces".into()
            } else {
                String::new()
            }
        }
        "href" | "xlink:href" => href_hint(t, n, v, ids),
        _ => String::new(),
    }
}

const COLOR_HINT: &str = "isn't a colour mockups support; use #rgb, #rrggbb, #rrggbbaa, rgb(), rgba(), hsl(), hsla(), a CSS colour name, transparent or currentColor";

fn css_func_hint(v: &str) -> &'static str {
    let l = v.to_lowercase();
    if l.contains("var(") {
        "uses var(), which mockups don't support; write the value itself, like fill=\"#2563EB\""
    } else if l.contains("calc(") {
        "uses calc(), which mockups don't support; write the computed number"
    } else {
        ""
    }
}

fn is_sep(c: char) -> bool {
    matches!(c, ',' | ' ' | '\t' | '\n' | '\r')
}

fn length_hint(name: &str, v: &str, pct: bool) -> String {
    let n = number_prefix(v).len();
    if n == 0 {
        return format!(r#"isn't a number; use a plain number of user units, like {name}="10""#);
    }
    let rest = &v[n..];
    if rest.is_empty() || rest == "px" || (rest == "%" && pct) {
        return String::new();
    }
    if rest == "%" {
        return format!(r#"can't be a percentage; use a number of user units, like {name}="2""#);
    }
    format!(
        r#"uses a unit mockups don't support; use a plain number of user units (or px), like {name}="10""#
    )
}

fn view_box_hint(v: &str) -> String {
    match number_list(v) {
        Some(nums) if nums.len() == 4 => {
            if nums[2] <= 0.0 || nums[3] <= 0.0 {
                r#"needs a positive width and height, like viewBox="0 0 1280 800""#.into()
            } else {
                String::new()
            }
        }
        _ => r#"must be four numbers, like viewBox="0 0 1280 800""#.into(),
    }
}

fn paint_hint(v: &str, t: &Tree, ids: &HashMap<String, usize>) -> String {
    if v == "none" || valid_color(v) {
        return String::new();
    }
    let Some(m) = URL_REF_RE.captures(v) else {
        if v.starts_with("url(") {
            return "must be url(#id) pointing at a gradient or pattern, with an optional fallback colour".into();
        }
        return COLOR_HINT.into();
    };
    let fb = m.get(3).map_or("", |g| g.as_str()).trim();
    if !fb.is_empty() && fb != "none" && !valid_color(fb) {
        return r#"has a fallback that isn't a colour; write url(#id) followed by a colour, like fill="url(#g) #6366F1""#.into();
    }
    ref_kind_hint(
        t,
        m.get(2).map_or("", |g| g.as_str()),
        ids,
        PAINT_TARGETS,
        "a <linearGradient>, <radialGradient> or <pattern>",
    )
}

fn ref_kind_hint(
    t: &Tree,
    id: &str,
    ids: &HashMap<String, usize>,
    kinds: &[&str],
    want: &str,
) -> String {
    let Some(&n) = ids.get(id) else {
        return format!(
            "points at #{id}, which doesn't exist; add an element with id={} or remove the reference",
            go_quote(id)
        );
    };
    let node = &t.nodes[n];
    if !kinds.contains(&node.local.as_str()) {
        return format!("points at a <{}>; it must point at {want}", node.name);
    }
    String::new()
}

fn href_hint(t: &Tree, n: usize, v: &str, ids: &HashMap<String, usize>) -> String {
    let local = t.nodes[n].local.as_str();
    if local == "image" {
        if DATA_IMAGE_RE.is_match(v) {
            return String::new();
        }
        return "must be a data:image/png|jpeg|gif|webp;base64, URI; embed the image instead of linking it".into();
    }
    if local == "use" || GRADIENT_TARGETS.contains(&local) {
        let id = v.strip_prefix('#').filter(|s| !s.is_empty());
        let Some(id) = id else {
            return "must be #id of an element in this document".into();
        };
        if local == "use" {
            return ref_kind_hint(
                t,
                id,
                ids,
                USE_TARGETS,
                "a shape, <g>, <text>, <image>, <use> or <symbol>",
            );
        }
        return ref_kind_hint(t, id, ids, GRADIENT_TARGETS, "another gradient");
    }
    "isn't allowed here; only <use>, gradients and <image> take href".into()
}

/// Rejects a use that shows itself, through its target or any use inside the
/// target, however indirectly.
fn check_use_cycles(t: &Tree, ids: &HashMap<String, usize>, p: &mut Problems) {
    let target_of = |u: usize| -> Option<usize> {
        let v = t.href(u).unwrap_or("");
        let id = v.trim().strip_prefix('#')?;
        ids.get(id).copied()
    };
    // The uses drawn when `u` is drawn, i.e. those in its target's subtree.
    let next = |u: usize| -> Vec<usize> {
        let Some(target) = target_of(u) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        t.walk(target, &mut |n| {
            if t.nodes[n].local == "use" {
                out.push(n);
            }
        });
        out
    };
    #[derive(Clone, Copy, PartialEq)]
    enum State {
        Unvisited,
        Visiting,
        Done,
    }
    fn cyclic(
        u: usize,
        state: &mut HashMap<usize, State>,
        next: &dyn Fn(usize) -> Vec<usize>,
    ) -> bool {
        match state.get(&u).copied().unwrap_or(State::Unvisited) {
            State::Visiting => return true,
            State::Done => return false,
            State::Unvisited => {}
        }
        state.insert(u, State::Visiting);
        for w in next(u) {
            if cyclic(w, state, next) {
                return true;
            }
        }
        state.insert(u, State::Done);
        false
    }
    let mut state: HashMap<usize, State> = HashMap::new();
    let mut all = Vec::new();
    t.walk(0, &mut |n| all.push(n));
    for n in all {
        if t.nodes[n].local == "use"
            && state.get(&n).copied().unwrap_or(State::Unvisited) == State::Unvisited
            && !p.full()
            && cyclic(n, &mut state, &next)
        {
            let v = t.href(n).unwrap_or("");
            p.add(format!(
                "<{}> href={} makes a reference cycle: the element it shows contains this <use>, directly or through other uses; point it at an element outside",
                t.nodes[n].name,
                go_quote(v)
            ));
        }
    }
}

/// Accepts the profile's colours (not `none`, which only paint takes).
fn valid_color(v: &str) -> bool {
    if HEX_COLOR_RE.is_match(v) {
        return true;
    }
    let l = v.to_lowercase();
    if l == "transparent" || l == "currentcolor" || CSS_NAMED_COLORS.contains(&l.as_str()) {
        return true;
    }
    let Some(m) = COLOR_FUNC_RE.captures(v) else {
        return false;
    };
    let hsl = m
        .get(1)
        .is_some_and(|g| g.as_str().to_lowercase().starts_with("hsl"));
    let args = m.get(2).map_or("", |g| g.as_str());
    let mut parts: Vec<&str>;
    let mut alpha = "";
    if args.contains(',') {
        if args.contains('/') {
            return false;
        }
        parts = args.split(',').map(str::trim).collect();
        if parts.len() == 4 {
            alpha = parts[3];
            parts.truncate(3);
        }
    } else {
        let (main, a) = match args.split_once('/') {
            Some((m, a)) => (m, Some(a)),
            None => (args, None),
        };
        parts = main.split_whitespace().collect();
        if let Some(a) = a {
            alpha = a.trim();
            if alpha.is_empty() {
                return false;
            }
        }
    }
    if parts.len() != 3 {
        return false;
    }
    for (i, s) in parts.iter().enumerate() {
        let s = if hsl && i == 0 {
            s.strip_suffix("deg").unwrap_or(s)
        } else {
            s
        };
        if !number_or_percent(s) {
            return false;
        }
    }
    alpha.is_empty() || number_or_percent(alpha)
}

fn number_or_percent(s: &str) -> bool {
    let n = number_prefix(s);
    !n.is_empty() && (s == n || s.strip_suffix('%') == Some(n))
}

/// Reads SVG number lists and path data, where separators are optional between
/// numbers that can't run together (`10-20`, `.5.5`).
struct NumScanner<'a> {
    s: &'a str,
    i: usize,
}

impl NumScanner<'_> {
    fn skip_ws(&mut self) {
        let b = self.s.as_bytes();
        while self.i < b.len() && b" \t\n\r\x0c".contains(&b[self.i]) {
            self.i += 1;
        }
    }

    /// Skips whitespace and at most one comma.
    fn skip_sep(&mut self) {
        self.skip_ws();
        if self.s.as_bytes().get(self.i) == Some(&b',') {
            self.i += 1;
            self.skip_ws();
        }
    }

    fn done(&self) -> bool {
        self.i >= self.s.len()
    }

    fn number(&mut self) -> Option<f64> {
        let m = number_prefix(&self.s[self.i..]);
        if m.is_empty() {
            return None;
        }
        self.i += m.len();
        m.parse::<f64>().ok()
    }

    fn starts_number(&self) -> bool {
        self.s
            .as_bytes()
            .get(self.i)
            .is_some_and(|c| b"+-.0123456789".contains(c))
    }
}

fn number_list(v: &str) -> Option<Vec<f64>> {
    let mut sc = NumScanner { s: v, i: 0 };
    let mut out = Vec::new();
    sc.skip_ws();
    while !sc.done() {
        out.push(sc.number()?);
        sc.skip_sep();
    }
    (!out.is_empty()).then_some(out)
}

fn path_args(c: u8) -> Option<usize> {
    Some(match c {
        b'M' | b'L' | b'T' => 2,
        b'H' | b'V' => 1,
        b'S' | b'Q' => 4,
        b'C' => 6,
        b'A' => 7,
        b'Z' => 0,
        _ => return None,
    })
}

fn valid_path(d: &str) -> bool {
    let mut sc = NumScanner { s: d, i: 0 };
    sc.skip_ws();
    let mut first = true;
    while !sc.done() {
        let c = sc.s.as_bytes()[sc.i];
        let Some(n) = path_args(c & !0x20) else {
            return false;
        };
        if first && c != b'M' && c != b'm' {
            return false;
        }
        first = false;
        sc.i += 1;
        sc.skip_ws();
        if n == 0 {
            continue;
        }
        let mut sets = 0;
        loop {
            if !sc.starts_number() {
                if sets == 0 {
                    return false;
                }
                break;
            }
            for k in 0..n {
                if k > 0 {
                    sc.skip_sep();
                }
                if n == 7 && (k == 3 || k == 4) {
                    match sc.s.as_bytes().get(sc.i) {
                        Some(b'0' | b'1') => sc.i += 1,
                        _ => return false,
                    }
                    continue;
                }
                if sc.number().is_none() {
                    return false;
                }
            }
            sc.skip_sep();
            sets += 1;
        }
    }
    true
}

fn transform_arg_counts(name: &str) -> &'static [usize] {
    match name {
        "matrix" => &[6],
        "translate" | "scale" => &[1, 2],
        "rotate" => &[1, 3],
        "skewX" | "skewY" => &[1],
        _ => &[],
    }
}

fn valid_transform(v: &str) -> bool {
    let mut sc = NumScanner { s: v, i: 0 };
    sc.skip_ws();
    while !sc.done() {
        let start = sc.i;
        let b = sc.s.as_bytes();
        while sc.i < b.len() && b[sc.i].is_ascii_alphanumeric() {
            sc.i += 1;
        }
        let name = &sc.s[start..sc.i];
        if transform_arg_counts(name).is_empty() {
            return false;
        }
        sc.skip_ws();
        if sc.done() || sc.s.as_bytes()[sc.i] != b'(' {
            return false;
        }
        sc.i += 1;
        sc.skip_ws();
        let mut n = 0;
        while !sc.done() && sc.s.as_bytes()[sc.i] != b')' {
            if n > 0 {
                sc.skip_sep();
            }
            if sc.number().is_none() {
                return false;
            }
            n += 1;
            sc.skip_ws();
        }
        if sc.done() {
            return false;
        }
        sc.i += 1; // )
        if !transform_arg_counts(name).contains(&n) {
            return false;
        }
        sc.skip_sep();
    }
    true
}

/// The 148 CSS named colours (CSS Color 4 §6.1).
const CSS_NAMED_COLORS: &[&str] = &[
    "aliceblue",
    "antiquewhite",
    "aqua",
    "aquamarine",
    "azure",
    "beige",
    "bisque",
    "black",
    "blanchedalmond",
    "blue",
    "blueviolet",
    "brown",
    "burlywood",
    "cadetblue",
    "chartreuse",
    "chocolate",
    "coral",
    "cornflowerblue",
    "cornsilk",
    "crimson",
    "cyan",
    "darkblue",
    "darkcyan",
    "darkgoldenrod",
    "darkgray",
    "darkgreen",
    "darkgrey",
    "darkkhaki",
    "darkmagenta",
    "darkolivegreen",
    "darkorange",
    "darkorchid",
    "darkred",
    "darksalmon",
    "darkseagreen",
    "darkslateblue",
    "darkslategray",
    "darkslategrey",
    "darkturquoise",
    "darkviolet",
    "deeppink",
    "deepskyblue",
    "dimgray",
    "dimgrey",
    "dodgerblue",
    "firebrick",
    "floralwhite",
    "forestgreen",
    "fuchsia",
    "gainsboro",
    "ghostwhite",
    "gold",
    "goldenrod",
    "gray",
    "green",
    "greenyellow",
    "grey",
    "honeydew",
    "hotpink",
    "indianred",
    "indigo",
    "ivory",
    "khaki",
    "lavender",
    "lavenderblush",
    "lawngreen",
    "lemonchiffon",
    "lightblue",
    "lightcoral",
    "lightcyan",
    "lightgoldenrodyellow",
    "lightgray",
    "lightgreen",
    "lightgrey",
    "lightpink",
    "lightsalmon",
    "lightseagreen",
    "lightskyblue",
    "lightslategray",
    "lightslategrey",
    "lightsteelblue",
    "lightyellow",
    "lime",
    "limegreen",
    "linen",
    "magenta",
    "maroon",
    "mediumaquamarine",
    "mediumblue",
    "mediumorchid",
    "mediumpurple",
    "mediumseagreen",
    "mediumslateblue",
    "mediumspringgreen",
    "mediumturquoise",
    "mediumvioletred",
    "midnightblue",
    "mintcream",
    "mistyrose",
    "moccasin",
    "navajowhite",
    "navy",
    "oldlace",
    "olive",
    "olivedrab",
    "orange",
    "orangered",
    "orchid",
    "palegoldenrod",
    "palegreen",
    "paleturquoise",
    "palevioletred",
    "papayawhip",
    "peachpuff",
    "peru",
    "pink",
    "plum",
    "powderblue",
    "purple",
    "rebeccapurple",
    "red",
    "rosybrown",
    "royalblue",
    "saddlebrown",
    "salmon",
    "sandybrown",
    "seagreen",
    "seashell",
    "sienna",
    "silver",
    "skyblue",
    "slateblue",
    "slategray",
    "slategrey",
    "snow",
    "springgreen",
    "steelblue",
    "tan",
    "teal",
    "thistle",
    "tomato",
    "turquoise",
    "violet",
    "wheat",
    "white",
    "whitesmoke",
    "yellow",
    "yellowgreen",
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::artifacts::test_support::{glob, read};
    use crate::artifacts::valid_svg;
    use std::path::Path;

    fn stem(p: &Path) -> String {
        p.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .trim_end_matches(".svg")
            .to_owned()
    }

    #[test]
    fn accepts_valid_corpus() {
        let files = glob("valid", ".svg");
        assert!(!files.is_empty());
        for f in files {
            let body = read(&f);
            valid_svg(&body).unwrap_or_else(|e| panic!("{}: valid_svg: {e}", f.display()));
            validate_mockup_profile(&body)
                .unwrap_or_else(|e| panic!("{}: profile: {e}", f.display()));
        }
    }

    #[test]
    fn rejects_invalid_corpus() {
        // Each fixture breaks one rule; its message must be about that rule.
        let mentions: HashMap<&str, &str> = HashMap::from([
            ("anchor-element", "<a> isn't allowed"),
            ("animate-element", "<animate> isn't allowed"),
            ("bad-color-name", r#"fill="reddish" isn't a colour"#),
            ("bad-color", r##"fill="#12345" isn't a colour"##),
            (
                "bad-enum-baseline",
                "dominant-baseline=\"mathematical\" must be one of",
            ),
            (
                "bad-enum-linecap",
                "stroke-linecap=\"pointy\" must be one of",
            ),
            ("bad-path", "isn't valid path data"),
            (
                "bad-transform",
                r#"transform="translate3d(1px, 2px, 0)" must be a list"#,
            ),
            ("calc-length", "uses calc()"),
            (
                "class-attribute",
                r##"<rect> attribute class isn't allowed in mockups; use presentation attributes like fill="#fff""##,
            ),
            ("coordinate-list", r#"x="10 20 30" must be a single number"#),
            ("filter-attribute", "<rect> attribute filter isn't allowed"),
            ("filter-element", "<filter> isn't allowed"),
            ("glyph-rotate", "<text> attribute rotate isn't allowed"),
            ("missing-reference", "points at #nope, which doesn't exist"),
            (
                "nested-svg",
                "<svg> isn't allowed in mockups; an <svg> can only be the root",
            ),
            ("no-viewbox-or-size", "the root <svg> needs a viewBox"),
            (
                "percent-size-without-viewbox",
                "the root <svg> needs a viewBox",
            ),
            (
                "percent-stroke-width",
                r#"stroke-width="10%" can't be a percentage"#,
            ),
            ("style-attribute", "<rect> attribute style isn't allowed"),
            ("style-element", "<style> isn't allowed"),
            ("switch-element", "<switch> isn't allowed"),
            ("text-length", "<text> attribute textLength isn't allowed"),
            ("text-path", "<textPath> isn't allowed"),
            ("too-deep", "more than 32 deep"),
            ("too-many-elements", "more than 5000 elements"),
            ("unit-em", r#"width="10em" uses a unit"#),
            ("unit-mm", r#"height="10mm" uses a unit"#),
            (
                "unknown-attribute",
                "<rect> attribute shape-rendering isn't allowed",
            ),
            ("use-indirect-cycle", "reference cycle"),
            ("use-self-cycle", "reference cycle"),
            ("var-color", "uses var()"),
            ("wrong-reference-kind", "points at a <clipPath>"),
            ("zero-viewbox", "needs a positive width and height"),
        ]);
        let files = glob("invalid", ".svg");
        assert!(!files.is_empty());
        for f in files {
            let name = stem(&f);
            let want = mentions
                .get(name.as_str())
                .unwrap_or_else(|| panic!("add the expected message for {name} to the table"));
            let body = read(&f);
            let err = valid_svg(&body).and_then(|()| validate_mockup_profile(&body));
            match err {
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
    fn normalized_fixtures_conform() {
        let files = glob("normalize", ".out.svg");
        assert!(!files.is_empty());
        for f in files {
            let body = read(&f);
            valid_svg(&body).unwrap_or_else(|e| panic!("{}: valid_svg: {e}", f.display()));
            validate_mockup_profile(&body)
                .unwrap_or_else(|e| panic!("{}: profile: {e}", f.display()));
        }
    }

    #[test]
    fn reports_several_problems() {
        let body = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10">
  <rect class="a" width="1em" height="1"/>
  <circle r="1" fill="url(#none)"/>
</svg>"#;
        let err = validate_mockup_profile(body)
            .expect_err("accepted")
            .to_string();
        for want in [
            "(1) <rect> attribute class",
            "(2) <rect> attribute width=\"1em\"",
            "(3) <circle> attribute fill=\"url(#none)\" points at #none",
        ] {
            assert!(err.contains(want), "{err:?} doesn't mention {want:?}");
        }
    }

    #[test]
    fn values() {
        let doc = |inner: &str| {
            format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 100 100"><defs><linearGradient id="g"/><clipPath id="c"/><marker id="m"/></defs>{inner}</svg>"##
            )
        };
        let cases: &[(&str, bool)] = &[
            (
                r#"<rect width="10" height="10" fill="hsl(210deg 50% 40%)"/>"#,
                true,
            ),
            (
                r#"<rect width="10" height="10" fill="rgb(1,2,3,4,5)"/>"#,
                false,
            ),
            (
                r##"<rect width="10" height="10" fill="url('#g') none"/>"##,
                true,
            ),
            (
                r##"<rect width="10" height="10" fill="none" stroke="url(#c)"/>"##,
                false,
            ),
            (
                r##"<rect width="10" height="10" clip-path="url(#c)"/>"##,
                true,
            ),
            (
                r##"<rect width="10" height="10" clip-path="url(#g)"/>"##,
                false,
            ),
            (r#"<path d="M0,0L10-10h5v.5.5z"/>"#, true),
            (r#"<path d="L0 0"/>"#, false),
            (r#"<path d="M0 0 A5 5 0 1 0 10 10"/>"#, true),
            (r#"<path d="M0 0 A5 5 0 2 0 10 10"/>"#, false),
            (r#"<polyline points="0 0 1"/>"#, false),
            (
                r#"<rect width="10" height="10" transform="rotate(1 2)"/>"#,
                false,
            ),
            (
                r#"<rect width="10" height="10" transform="rotate(45deg)"/>"#,
                false,
            ),
            (
                r##"<line x2="10" marker-end="url(#m)" stroke-dasharray="4, 2 1px"/>"##,
                true,
            ),
            (
                r#"<rect width="10" height="10" viewBox="0 0 1 1" preserveAspectRatio="none"/>"#,
                true,
            ),
            (r#"<g viewBox="0 0 1 1"/>"#, false),
            (
                r#"<image width="10" height="10" href="data:image/svg+xml;base64,AAAA"/>"#,
                false,
            ),
            (r##"<use href="#g"/>"##, false),
            (r##"<use xlink:href="#m2"/>"##, false),
            (
                r#"<rect width="10" height="10" inkscape:label="x" xmlns:inkscape="urn:inkscape"/>"#,
                false,
            ),
            (
                r#"<rect width="10" height="10" data-vid="r1" aria-label="x" role="img"/>"#,
                true,
            ),
            (
                r#"<title><blink class="x">ignored</blink></title><desc style="x"/>"#,
                true,
            ),
            (r#"<text x="1" y="1" font-weight="650">a</text>"#, false),
            (
                r#"<text x="1" y="1" letter-spacing="normal" font-size="12px">a</text>"#,
                true,
            ),
        ];
        for (inner, ok) in cases {
            let r = validate_mockup_profile(&doc(inner));
            assert_eq!(r.is_ok(), *ok, "{inner}: {r:?}");
        }
    }

    #[test]
    fn css_named_colors() {
        assert_eq!(CSS_NAMED_COLORS.len(), 148);
        let unique: HashSet<_> = CSS_NAMED_COLORS.iter().collect();
        assert_eq!(unique.len(), 148);
    }
}
