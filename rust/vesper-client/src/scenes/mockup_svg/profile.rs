//! Mockup SVG profile v1 validator (`docs/dev/mockup-svg-profile.md`): the subset the native
//! renderer draws completely.

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;

use super::MsError;
use super::tree::{MsAttribute, MsTree, Tree, TreeNode};
use super::values::{
    MsLength, MsPaint, is_valid_path_data, parse_aspect_ratio, parse_color, parse_dash_array,
    parse_font_weight, parse_fragment, parse_image_data, parse_length, parse_number, parse_paint,
    parse_points, parse_reference, parse_transform, parse_view_box,
};

pub(crate) const SVG_NS: &str = "http://www.w3.org/2000/svg";
pub(crate) const XLINK_NS: &str = "http://www.w3.org/1999/xlink";
const MAX_ELEMENTS: usize = 5000;
const MAX_DEPTH: usize = 32;

const DRAWN: &[&str] = &[
    "svg", "g", "rect", "circle", "ellipse", "line", "polyline", "polygon", "path", "text",
    "tspan", "image", "use",
];
const REFERENCED: &[&str] = &[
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
const IGNORED_ATTRIBUTES: &[&str] = &[
    "version",
    "baseProfile",
    "role",
    "focusable",
    "pointer-events",
    "xmlns",
];

pub(crate) fn is_ignored_element(local: &str) -> bool {
    IGNORED_ELEMENTS.contains(&local)
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum MsViolationKind {
    Document,
    Element,
    Attribute { name: String },
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MsViolation {
    pub path: String,
    pub message: String,
    pub kind: MsViolationKind,
}

pub(crate) fn violations_source(source: &str) -> Vec<MsViolation> {
    match Tree::parse(source) {
        Ok(tree) => violations_tree(&tree),
        Err(MsError::Parse { message, line }) => vec![MsViolation {
            path: String::new(),
            message: format!("Not well-formed SVG: line {line}: {message}"),
            kind: MsViolationKind::Document,
        }],
        Err(MsError::Normalize { message }) => vec![MsViolation {
            path: String::new(),
            message: format!("Not well-formed SVG: {message}"),
            kind: MsViolationKind::Document,
        }],
    }
}

pub(crate) fn violations_tree(tree: &Tree) -> Vec<MsViolation> {
    let mut checker = Checker::new(tree);
    checker.run();
    checker.problems
}

pub(crate) fn conforms_source(source: &str) -> bool {
    violations_source(source).is_empty()
}

struct RefEntry {
    path: String,
    element: String,
    attribute: String,
    written: String,
    id: String,
    kinds: Option<Vec<&'static str>>,
}

struct Checker<'a> {
    tree: &'a Tree,
    problems: Vec<MsViolation>,
    ids: HashMap<String, (String, String)>,
    refs: Vec<RefEntry>,
    elements: usize,
    reported_depth: bool,
}

impl<'a> Checker<'a> {
    fn new(tree: &'a Tree) -> Self {
        Self {
            tree,
            problems: Vec::new(),
            ids: HashMap::new(),
            refs: Vec::new(),
            elements: 0,
            reported_depth: false,
        }
    }

    fn add(&mut self, path: &str, element: &str, message: &str, kind: MsViolationKind) {
        self.problems.push(MsViolation {
            path: path.to_string(),
            message: format!("<{element}> {message}"),
            kind,
        });
    }

    fn run(&mut self) {
        self.collect_ids(&self.tree.root, "", &Namespaces::new());
        let root_ns = Namespaces::new().entering(&self.tree.root);
        if self.tree.root.local_name() != "svg"
            || root_ns.namespace(&self.tree.root.name) != Some(SVG_NS)
        {
            self.add(
                "",
                self.tree.root.local_name(),
                "must be <svg xmlns=\"http://www.w3.org/2000/svg\">",
                MsViolationKind::Document,
            );
            return;
        }
        self.check_root_size();
        self.walk(&self.tree.root, "", 1, &Namespaces::new(), true);
        if self.elements > MAX_ELEMENTS {
            let count = self.elements;
            self.add(
                "",
                "svg",
                &format!("has {count} elements; mockups are limited to {MAX_ELEMENTS}"),
                MsViolationKind::Document,
            );
        }
        self.check_refs();
        self.check_use_cycles();
    }

    fn collect_ids(&mut self, n: &TreeNode, path: &str, ns: &Namespaces) {
        let ns = ns.entering(n);
        if Self::is_ignored(n, &ns) {
            return;
        }
        if let Some(id) = n.attribute("id") {
            self.ids
                .entry(id.to_string())
                .or_insert_with(|| (path.to_string(), n.local_name().to_string()));
        }
        for (i, c) in n.children.iter().enumerate() {
            if c.is_element() {
                self.collect_ids(c, &Tree::child_path(path, i), &ns);
            }
        }
    }

    fn is_ignored(n: &TreeNode, ns: &Namespaces) -> bool {
        ns.namespace(&n.name) == Some(SVG_NS) && is_ignored_element(n.local_name())
    }

    fn check_root_size(&mut self) {
        let root = &self.tree.root;
        if let Some(vb) = root.attribute("viewBox") {
            if !parse_view_box(vb).is_some_and(|r| r.width > 0.0 && r.height > 0.0) {
                self.add(
                    "",
                    "svg",
                    &format!(
                        "viewBox \"{vb}\" needs four numbers with a positive width and height"
                    ),
                    MsViolationKind::Document,
                );
            }
            return;
        }
        let size = |v: Option<&str>| -> Option<f64> {
            match parse_length(v?, false) {
                Some(MsLength::Number { value }) if value > 0.0 => Some(value),
                _ => None,
            }
        };
        if size(root.attribute("width")).is_none() || size(root.attribute("height")).is_none() {
            self.add(
                "",
                "svg",
                "needs a viewBox such as viewBox=\"0 0 1280 800\" (or numeric width and height) so it has one size",
                MsViolationKind::Document,
            );
        }
    }

    fn walk(&mut self, n: &TreeNode, path: &str, depth: usize, parent: &Namespaces, is_root: bool) {
        self.elements += 1;
        let ns = parent.entering(n);
        let name = n.local_name();
        if depth > MAX_DEPTH && !self.reported_depth {
            self.reported_depth = true;
            self.add(
                path,
                name,
                &format!("is nested {depth} deep; mockups are limited to {MAX_DEPTH} levels"),
                MsViolationKind::Document,
            );
        }
        if ns.namespace(&n.name) != Some(SVG_NS) {
            self.add(
                path,
                name,
                "isn't an SVG element; use only SVG elements in the SVG namespace",
                MsViolationKind::Element,
            );
            return;
        }
        if is_ignored_element(name) {
            return;
        }
        if name == "svg" && !is_root {
            self.add(
                path,
                name,
                "can't be nested; use <g transform=\"translate(x y)\"> or <symbol> with <use>",
                MsViolationKind::Element,
            );
        } else if name == "style" {
            self.add(
                path,
                name,
                "isn't allowed in mockups; use presentation attributes such as fill=\"#fff\" on the elements",
                MsViolationKind::Element,
            );
        } else if !DRAWN.contains(&name) && !REFERENCED.contains(&name) {
            self.add(
                path,
                name,
                &format!("isn't supported in mockups ({})", Self::hint(name)),
                MsViolationKind::Element,
            );
        }
        for a in &n.attributes {
            self.check_attribute(a, n, path, &ns);
        }
        for (i, c) in n.children.iter().enumerate() {
            if c.is_element() {
                self.walk(c, &Tree::child_path(path, i), depth + 1, &ns, false);
            }
        }
    }

    fn hint(name: &str) -> &'static str {
        if name == "filter" || name.starts_with("fe") {
            return "filters aren't drawn; use solid fills, gradients or opacity";
        }
        if name.starts_with("animate") || name == "set" {
            return "a mockup is a still picture";
        }
        if name == "a" {
            return "links don't draw; use the shapes directly";
        }
        if name == "textPath" {
            return "put text on a straight line with <text x y>";
        }
        if name == "foreignObject" {
            return "draw it with SVG shapes and <text>";
        }
        "use only the elements listed in the mockup SVG profile"
    }

    fn check_attribute(&mut self, a: &MsAttribute, n: &TreeNode, path: &str, ns: &Namespaces) {
        let el = n.local_name();
        if a.name.starts_with("xmlns:") || a.name == "xmlns" {
            return;
        }
        if let Some(colon) = a.name.find(':') {
            let prefix = &a.name[..colon];
            let local = &a.name[colon + 1..];
            if prefix == "xml" {
                if local == "space" || local == "lang" {
                    return;
                }
                self.add(
                    path,
                    el,
                    &format!("attribute {} isn't supported", a.name),
                    MsViolationKind::Attribute {
                        name: a.name.clone(),
                    },
                );
            } else if ns.prefixes.get(prefix).map(|s| s.as_str()) == Some(XLINK_NS)
                && local == "href"
            {
                self.check_href(&a.value, &a.name, n, path);
            } else {
                self.add(
                    path,
                    el,
                    &format!("attribute {} isn't supported in mockups", a.name),
                    MsViolationKind::Attribute {
                        name: a.name.clone(),
                    },
                );
            }
            return;
        }
        let name = a.name.as_str();
        if IGNORED_ATTRIBUTES.contains(&name)
            || name.starts_with("aria-")
            || name.starts_with("data-")
        {
            return;
        }
        match name {
            "class" | "style" => {
                self.add(
                    path,
                    el,
                    &format!("attribute {name} isn't allowed in mockups; use presentation attributes such as fill=\"#fff\" or stroke-width=\"2\""),
                    MsViolationKind::Attribute {
                        name: a.name.clone(),
                    },
                );
                return;
            }
            "href" => {
                self.check_href(&a.value, &a.name, n, path);
                return;
            }
            _ => {}
        }
        let v = a.value.trim();
        match rule_for(name) {
            None => {
                self.add(
                    path,
                    el,
                    &format!("attribute {name} isn't supported in mockups"),
                    MsViolationKind::Attribute {
                        name: a.name.clone(),
                    },
                );
            }
            Some(Rule::Check(ok, hint)) => {
                if !ok(v) {
                    self.add(
                        path,
                        el,
                        &format!("{name}=\"{}\": {hint}", a.value),
                        MsViolationKind::Attribute {
                            name: a.name.clone(),
                        },
                    );
                }
            }
            Some(Rule::Enum(values, hint)) => {
                if !values.contains(&v) {
                    self.add(
                        path,
                        el,
                        &format!("{name}=\"{}\": {hint}", a.value),
                        MsViolationKind::Attribute {
                            name: a.name.clone(),
                        },
                    );
                }
            }
            Some(Rule::Paint) => match parse_paint(v) {
                None => {
                    self.add(
                        path,
                        el,
                        &format!(
                            "{name}=\"{}\": {COLOR_HINT}, none or url(#gradient)",
                            a.value
                        ),
                        MsViolationKind::Attribute {
                            name: a.name.clone(),
                        },
                    );
                }
                Some(MsPaint::Url { id, .. }) => {
                    self.refs.push(RefEntry {
                        path: path.to_string(),
                        element: el.to_string(),
                        attribute: name.to_string(),
                        written: name.to_string(),
                        id,
                        kinds: Some(vec!["linearGradient", "radialGradient", "pattern"]),
                    });
                }
                Some(_) => {}
            },
            Some(Rule::Reference(kind)) => match parse_reference(v) {
                None => {
                    self.add(
                        path,
                        el,
                        &format!(
                            "{name}=\"{}\": use none or url(#id) pointing at a <{kind}>",
                            a.value
                        ),
                        MsViolationKind::Attribute {
                            name: a.name.clone(),
                        },
                    );
                }
                Some(id) if !id.is_empty() => {
                    self.refs.push(RefEntry {
                        path: path.to_string(),
                        element: el.to_string(),
                        attribute: name.to_string(),
                        written: name.to_string(),
                        id,
                        kinds: Some(vec![kind]),
                    });
                }
                Some(_) => {}
            },
        }
    }

    fn check_href(&mut self, raw: &str, written: &str, n: &TreeNode, path: &str) {
        let el = n.local_name();
        match el {
            "image" => {
                if parse_image_data(raw).is_none() {
                    self.add(
                        path,
                        el,
                        "href must be a data:image/png, jpeg, gif or webp base64 URI",
                        MsViolationKind::Attribute {
                            name: written.to_string(),
                        },
                    );
                }
            }
            "use" => {
                if let Some(id) = parse_fragment(raw) {
                    self.refs.push(RefEntry {
                        path: path.to_string(),
                        element: el.to_string(),
                        attribute: "href".to_string(),
                        written: written.to_string(),
                        id,
                        kinds: None,
                    });
                } else {
                    self.add(
                        path,
                        el,
                        "href must point at an element in this file, like href=\"#card\"",
                        MsViolationKind::Attribute {
                            name: written.to_string(),
                        },
                    );
                }
            }
            "linearGradient" | "radialGradient" => {
                if let Some(id) = parse_fragment(raw) {
                    self.refs.push(RefEntry {
                        path: path.to_string(),
                        element: el.to_string(),
                        attribute: "href".to_string(),
                        written: written.to_string(),
                        id,
                        kinds: Some(vec!["linearGradient", "radialGradient"]),
                    });
                } else {
                    self.add(
                        path,
                        el,
                        "href must point at another gradient, like href=\"#base\"",
                        MsViolationKind::Attribute {
                            name: written.to_string(),
                        },
                    );
                }
            }
            _ => {
                self.add(
                    path,
                    el,
                    "attribute href isn't supported here; only <use>, <image> and gradients take one",
                    MsViolationKind::Attribute {
                        name: written.to_string(),
                    },
                );
            }
        }
    }

    fn check_refs(&mut self) {
        let refs = std::mem::take(&mut self.refs);
        for r in refs {
            let Some((_, target_name)) = self.ids.get(&r.id) else {
                self.add(
                    &r.path,
                    &r.element,
                    &format!(
                        "{} points at #{}, which isn't in this file",
                        r.attribute, r.id
                    ),
                    MsViolationKind::Attribute { name: r.written },
                );
                continue;
            };
            if let Some(mut kinds) = r.kinds
                && !kinds.contains(&target_name.as_str())
            {
                kinds.sort_unstable();
                let target_name = target_name.clone();
                self.add(
                    &r.path,
                    &r.element,
                    &format!(
                        "{} points at <{} id=\"{}\">, which isn't a {}",
                        r.attribute,
                        target_name,
                        r.id,
                        kinds.join(" or ")
                    ),
                    MsViolationKind::Attribute { name: r.written },
                );
            }
        }
    }

    fn check_use_cycles(&mut self) {
        let mut state: HashMap<String, u8> = HashMap::new(); // 1 active, 2 done
        let mut reported = false;
        let targets =
            |path: &str, tree: &Tree, ids: &HashMap<String, (String, String)>| -> Vec<String> {
                let Some(n) = tree.node(path) else {
                    return Vec::new();
                };
                let mut out: Vec<String> = n
                    .children
                    .iter()
                    .enumerate()
                    .filter(|(_, c)| c.is_element())
                    .map(|(i, _)| Tree::child_path(path, i))
                    .collect();
                if n.local_name() == "use" {
                    let raw = n.attribute("href").or_else(|| {
                        n.attributes
                            .iter()
                            .find(|a| a.name.ends_with(":href"))
                            .map(|a| a.value.as_str())
                    });
                    if let Some(id) = raw.and_then(parse_fragment)
                        && let Some((t_path, _)) = ids.get(&id)
                    {
                        out.push(t_path.clone());
                    }
                }
                out
            };

        let mut stack: Vec<(String, Vec<String>, usize)> =
            vec![(String::new(), targets("", self.tree, &self.ids), 0)];
        state.insert(String::new(), 1);
        while !stack.is_empty() && !reported {
            let top = stack.len() - 1;
            if stack[top].2 == stack[top].1.len() {
                let p = stack[top].0.clone();
                state.insert(p, 2);
                stack.pop();
                continue;
            }
            let child = stack[top].1[stack[top].2].clone();
            stack[top].2 += 1;
            match state.get(&child).copied() {
                Some(1) => {
                    let from = stack[top].0.clone();
                    let el_name = self
                        .tree
                        .node(&from)
                        .map(|n| n.local_name().to_string())
                        .unwrap_or_else(|| "use".to_string());
                    self.add(
                        &from,
                        &el_name,
                        "makes a cycle: it uses an element that contains it; point <use> at a separate element in <defs>",
                        MsViolationKind::Element,
                    );
                    reported = true;
                }
                Some(2) => continue,
                _ => {
                    state.insert(child.clone(), 1);
                    let next = targets(&child, self.tree, &self.ids);
                    stack.push((child, next, 0));
                }
            }
        }
    }
}

const COLOR_HINT: &str =
    "use #rgb, #rrggbb, rgb(), hsl(), a CSS colour name, transparent or currentColor";

enum Rule {
    Check(fn(&str) -> bool, &'static str),
    Enum(&'static [&'static str], &'static str),
    Paint,
    Reference(&'static str),
}

static ID_REGEX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z_][\w.:-]*$").unwrap());

fn check_id(s: &str) -> bool {
    ID_REGEX.is_match(s)
}
fn check_pct(s: &str) -> bool {
    parse_length(s, true).is_some()
}
fn check_len(s: &str) -> bool {
    parse_length(s, false).is_some()
}
fn check_num(s: &str) -> bool {
    parse_number(s).is_some()
}
fn check_xform(s: &str) -> bool {
    parse_transform(s).is_some()
}
fn check_color(s: &str) -> bool {
    parse_color(s).is_some()
}
fn check_view_box(s: &str) -> bool {
    parse_view_box(s).is_some_and(|r| r.width > 0.0 && r.height > 0.0)
}
fn check_aspect_ratio(s: &str) -> bool {
    parse_aspect_ratio(s).is_some()
}
fn check_rx_ry(s: &str) -> bool {
    s == "auto" || parse_length(s, true).is_some()
}
fn check_points(s: &str) -> bool {
    parse_points(s).is_some()
}
fn check_dash_array(s: &str) -> bool {
    parse_dash_array(s).is_some()
}
fn check_orient(s: &str) -> bool {
    s == "auto"
        || s == "auto-start-reverse"
        || parse_number(s.strip_suffix("deg").unwrap_or(s)).is_some()
}
fn check_non_empty(s: &str) -> bool {
    !s.is_empty()
}
fn check_font_weight(s: &str) -> bool {
    parse_font_weight(s).is_some()
}
fn check_letter_spacing(s: &str) -> bool {
    s == "normal" || parse_length(s, false).is_some()
}

fn rule_for(name: &str) -> Option<Rule> {
    let pct = Rule::Check(check_pct, "use a number or px (or %)");
    let len = Rule::Check(check_len, "use a number or px");
    let unit = Rule::Check(check_pct, "use a number from 0 to 1 (or a percentage)");
    let num = Rule::Check(check_num, "use a number");
    let xform = Rule::Check(
        check_xform,
        "use matrix(), translate(), scale(), rotate(), skewX() or skewY() with numbers",
    );
    let color = Rule::Check(check_color, COLOR_HINT);
    let units = Rule::Enum(
        &["userSpaceOnUse", "objectBoundingBox"],
        "use one of userSpaceOnUse, objectBoundingBox",
    );
    Some(match name {
        "id" => Rule::Check(
            check_id,
            "ids start with a letter or _ and contain letters, digits, _ . : or -",
        ),
        "viewBox" => Rule::Check(
            check_view_box,
            "use four numbers with a positive width and height, like 0 0 1280 800",
        ),
        "preserveAspectRatio" => Rule::Check(
            check_aspect_ratio,
            "use none or xMidYMid (any x/y Min/Mid/Max) with optional meet or slice",
        ),
        "rx" | "ry" => Rule::Check(check_rx_ry, "use a number, px, % or auto"),
        "dx" | "dy" | "stroke-width" | "stroke-dashoffset" | "markerWidth" | "markerHeight"
        | "refX" | "refY" | "font-size" => len,
        "x" | "y" | "width" | "height" | "cx" | "cy" | "r" | "fx" | "fy" | "fr" | "x1" | "y1"
        | "x2" | "y2" => pct,
        "points" => Rule::Check(check_points, "use pairs of numbers, like 0,0 10,20"),
        "d" => Rule::Check(
            is_valid_path_data,
            "isn't valid path data; use M L H V C S Q T A Z with their numbers",
        ),
        "transform" | "gradientTransform" | "patternTransform" => xform,
        "fill" | "stroke" => Rule::Paint,
        "fill-opacity" | "stroke-opacity" | "opacity" | "stop-opacity" | "offset" => unit,
        "fill-rule" | "clip-rule" => {
            Rule::Enum(&["nonzero", "evenodd"], "use one of nonzero, evenodd")
        }
        "stroke-dasharray" => Rule::Check(
            check_dash_array,
            "use none or a list of non-negative lengths, like 4 2",
        ),
        "stroke-linecap" => Rule::Enum(
            &["butt", "round", "square"],
            "use one of butt, round, square",
        ),
        "stroke-linejoin" => Rule::Enum(
            &["miter", "round", "bevel"],
            "use one of miter, round, bevel",
        ),
        "stroke-miterlimit" => num,
        "color" | "stop-color" => color,
        "display" => Rule::Enum(
            &["inline", "block", "none"],
            "use one of inline, block, none",
        ),
        "visibility" => Rule::Enum(
            &["visible", "hidden", "collapse"],
            "use one of visible, hidden, collapse",
        ),
        "clip-path" => Rule::Reference("clipPath"),
        "mask" => Rule::Reference("mask"),
        "marker-start" | "marker-mid" | "marker-end" => Rule::Reference("marker"),
        "clipPathUnits"
        | "maskUnits"
        | "maskContentUnits"
        | "gradientUnits"
        | "patternUnits"
        | "patternContentUnits" => units,
        "spreadMethod" => Rule::Enum(
            &["pad", "reflect", "repeat"],
            "use one of pad, reflect, repeat",
        ),
        "markerUnits" => Rule::Enum(
            &["strokeWidth", "userSpaceOnUse"],
            "use one of strokeWidth, userSpaceOnUse",
        ),
        "orient" => Rule::Check(
            check_orient,
            "use auto, auto-start-reverse or an angle in degrees",
        ),
        "font-family" => Rule::Check(
            check_non_empty,
            "name a font family, like Inter, sans-serif",
        ),
        "font-weight" => Rule::Check(
            check_font_weight,
            "use normal, bold, bolder, lighter or 100 to 900",
        ),
        "font-style" => Rule::Enum(
            &["normal", "italic", "oblique"],
            "use one of normal, italic, oblique",
        ),
        "text-anchor" => Rule::Enum(&["start", "middle", "end"], "use one of start, middle, end"),
        "dominant-baseline" => Rule::Enum(
            &["auto", "alphabetic", "middle", "central", "hanging"],
            "use one of auto, alphabetic, middle, central, hanging",
        ),
        "letter-spacing" => Rule::Check(check_letter_spacing, "use normal or a number"),
        "text-decoration" => Rule::Enum(
            &["none", "underline", "line-through"],
            "use one of none, underline, line-through",
        ),
        _ => return None,
    })
}

/// In-scope namespace declarations, enough to tell SVG elements and xlink attributes apart.
#[derive(Clone)]
pub(crate) struct Namespaces {
    pub default_ns: Option<String>,
    pub prefixes: HashMap<String, String>,
}

impl Namespaces {
    pub fn new() -> Self {
        let mut prefixes = HashMap::new();
        prefixes.insert(
            "xml".to_string(),
            "http://www.w3.org/XML/1998/namespace".to_string(),
        );
        Self {
            default_ns: None,
            prefixes,
        }
    }

    pub fn entering(&self, n: &TreeNode) -> Self {
        let mut next = self.clone();
        for a in &n.attributes {
            if a.name == "xmlns" {
                next.default_ns = Some(a.value.clone());
            } else if let Some(prefix) = a.name.strip_prefix("xmlns:") {
                next.prefixes.insert(prefix.to_string(), a.value.clone());
            }
        }
        next
    }

    pub fn namespace(&self, qualified: &str) -> Option<&str> {
        match qualified.find(':') {
            Some(colon) => self.prefixes.get(&qualified[..colon]).map(|s| s.as_str()),
            None => self.default_ns.as_deref(),
        }
    }
}

// MARK: UniFFI exports

#[uniffi::export]
pub fn ms_profile_conforms(source: String) -> bool {
    conforms_source(&source)
}

#[uniffi::export]
pub fn ms_profile_violations(source: String) -> Vec<MsViolation> {
    violations_source(&source)
}

#[uniffi::export]
pub fn ms_profile_violations_tree(tree: MsTree) -> Vec<MsViolation> {
    match Tree::from_ms_tree(&tree) {
        Some(t) => violations_tree(&t),
        None => vec![MsViolation {
            path: String::new(),
            message: "Not well-formed SVG: invalid tree".to_string(),
            kind: MsViolationKind::Document,
        }],
    }
}
