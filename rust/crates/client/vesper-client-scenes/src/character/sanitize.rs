//! The whitelist sanitizer (`character: true`): what the Swift `XMLParserDelegate` did, over the
//! events of [`super::xml`].

use std::sync::LazyLock;

use regex::Regex;

use super::xml::{self, Attr, Sink};
use super::{
    MOTION_ATTRIBUTES, SVG_NAMESPACE, ScAttr, ScSanitizedSvg, ScSvgNode, XLINK_NAMESPACE,
    clean_attribute_value,
};

const ALLOWED_ELEMENTS: &[&str] = &[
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

const TEXTY_ELEMENTS: &[&str] = &["text", "tspan", "title", "desc"];

const ALLOWED_BASE_ATTRIBUTES: &[&str] = &[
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
    "stroke-linecap",
    "stroke-linejoin",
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
    "data-vid",
    "href",
    "rotate",
    "display",
    "visibility",
];

/// The rig attributes on top of the base set (the motion attributes are in `MOTION_ATTRIBUTES`).
const ALLOWED_CHARACTER_ATTRIBUTES: &[&str] = &[
    "stroke-dashoffset",
    "stroke-miterlimit",
    "aria-hidden",
    "data-part",
    "data-show",
    "data-pivot",
    "data-delay",
    "data-speed",
];

static DTD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)<!(?:DOCTYPE|ENTITY)\b").expect("valid pattern"));

pub(crate) fn sanitize(svg: &str, prefix: &str) -> ScSanitizedSvg {
    let trimmed = svg.trim();
    // Reject DTDs and entity declarations up front (XXE, entity expansion), anywhere in the text.
    if trimmed.is_empty() || DTD.is_match(trimmed) {
        return ScSanitizedSvg {
            tree: None,
            skipped: 0,
        };
    }
    let mut delegate = Delegate {
        prefix,
        stack: Vec::new(),
        skip_depth: 0,
        root: None,
        skipped: 0,
    };
    let ok = xml::parse(trimmed, &mut delegate);
    ScSanitizedSvg {
        tree: if ok { delegate.root } else { None },
        skipped: delegate.skipped,
    }
}

struct Frame {
    tag: String,
    attrs: Vec<ScAttr>,
    path: String,
    raw_child_count: usize,
    children: Vec<ScSvgNode>,
}

struct Delegate<'p> {
    prefix: &'p str,
    stack: Vec<Frame>,
    skip_depth: usize,
    root: Option<ScSvgNode>,
    skipped: i64,
}

fn child_path(parent: &str, index: usize) -> String {
    if parent.is_empty() {
        index.to_string()
    } else {
        format!("{parent}.{index}")
    }
}

impl Delegate<'_> {
    fn skip(&mut self) -> bool {
        self.skip_depth = 1;
        self.skipped += 1;
        true
    }

    fn clean_attrs(&self, mut raw: Vec<Attr>) -> Vec<ScAttr> {
        let mut out: Vec<ScAttr> = Vec::new();
        let mut has_plain_href = false;
        // Deterministic order, as the Swift sorted the attribute dictionary by key.
        raw.sort_by(|a, b| a.qname.cmp(&b.qname));
        for a in raw {
            let key = if a.prefixed {
                if a.ns.as_deref() != Some(XLINK_NAMESPACE) || a.local != "href" {
                    continue;
                }
                "href"
            } else {
                a.qname.as_str()
            };
            let allowed = ALLOWED_BASE_ATTRIBUTES.contains(&key)
                || ALLOWED_CHARACTER_ATTRIBUTES.contains(&key)
                || MOTION_ATTRIBUTES.contains(&key);
            if !allowed || (a.prefixed && has_plain_href) {
                continue;
            }
            if !a.prefixed && key == "href" {
                out.retain(|x| x.name != "href");
                has_plain_href = true;
            }
            if let Some(clean) = clean_attribute_value(key, &a.value, self.prefix) {
                match out.iter_mut().find(|x| x.name == key) {
                    Some(x) => x.value = clean,
                    None => out.push(ScAttr {
                        name: key.to_owned(),
                        value: clean,
                    }),
                }
            }
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }
}

impl Sink for Delegate<'_> {
    fn start(&mut self, ns: Option<&str>, local: &str, attrs: Vec<Attr>) -> bool {
        if self.skip_depth > 0 {
            self.skip_depth += 1;
            self.skipped += 1;
            return true;
        }
        if self.stack.is_empty() && self.root.is_none() {
            if local != "svg" || ns != Some(SVG_NAMESPACE) {
                return false;
            }
            let attrs = self.clean_attrs(attrs);
            self.stack.push(Frame {
                tag: "svg".to_owned(),
                attrs,
                path: String::new(),
                raw_child_count: 0,
                children: Vec::new(),
            });
            return true;
        }
        let Some(parent) = self.stack.last_mut() else {
            return self.skip();
        };
        let index = parent.raw_child_count;
        parent.raw_child_count += 1;
        let path = child_path(&parent.path, index);

        let allowed = ns == Some(SVG_NAMESPACE)
            && ALLOWED_ELEMENTS.contains(&local)
            && local != "image"
            && local != "svg";
        if !allowed {
            return self.skip();
        }
        let attrs = self.clean_attrs(attrs);
        self.stack.push(Frame {
            tag: local.to_owned(),
            attrs,
            path,
            raw_child_count: 0,
            children: Vec::new(),
        });
        true
    }

    fn text(&mut self, text: &str) {
        if self.skip_depth > 0 || text.is_empty() {
            return;
        }
        let Some(top) = self.stack.last_mut() else {
            return;
        };
        if !TEXTY_ELEMENTS.contains(&top.tag.as_str()) {
            return;
        }
        // Text right after text (even across a dropped element) joins it, as it did in Swift.
        if let Some(prev) = top.children.last_mut().filter(|c| c.tag == "#text") {
            prev.text.get_or_insert_with(String::new).push_str(text);
            return;
        }
        let index = top.raw_child_count;
        top.raw_child_count += 1;
        let path = child_path(&top.path, index);
        top.children.push(ScSvgNode {
            tag: "#text".to_owned(),
            attrs: Vec::new(),
            children: Vec::new(),
            text: Some(text.to_owned()),
            path,
        });
    }

    fn end(&mut self) {
        if self.skip_depth > 0 {
            self.skip_depth -= 1;
            return;
        }
        let Some(frame) = self.stack.pop() else {
            return;
        };
        let node = ScSvgNode {
            tag: frame.tag,
            attrs: frame.attrs,
            children: frame.children,
            text: None,
            path: frame.path,
        };
        match self.stack.last_mut() {
            Some(parent) => parent.children.push(node),
            None => self.root = Some(node),
        }
    }
}
