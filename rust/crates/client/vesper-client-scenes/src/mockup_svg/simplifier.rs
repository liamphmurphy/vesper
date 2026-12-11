//! Best-effort conversion of an arbitrary SVG into mockup SVG profile v1 (`MockupSVGSimplifier`).

use std::collections::HashSet;

use super::normalizer::{CssCascade, remove_child, trim_ws};
use super::profile::{
    MsViolation, MsViolationKind, Namespaces, SVG_NS, conforms_source, violations_tree,
};
use super::tree::{MsAttribute, Tree, TreeNode};
use super::values::{MsLength, parse_length, parse_number, parse_transform, parse_view_box};

const MAX_ROUNDS: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct MsSimplified {
    pub svg: String,
    pub dropped: Vec<String>,
    pub is_unchanged: bool,
}

pub(crate) fn simplify_svg(source: &str) -> Option<MsSimplified> {
    if conforms_source(source) {
        return Some(MsSimplified {
            svg: source.to_string(),
            dropped: Vec::new(),
            is_unchanged: true,
        });
    }
    let mut tree = Tree::parse(source).ok()?;
    let mut css = CssCascade::new(false);
    css.apply(&mut tree).ok()?;
    let mut repair = Repair {
        dropped: css.dropped,
    };
    for _ in 0..MAX_ROUNDS {
        let violations = violations_tree(&tree);
        if violations.is_empty() {
            return Some(MsSimplified {
                svg: tree.serialized(),
                dropped: repair.dropped,
                is_unchanged: false,
            });
        }
        if !repair.run(&mut tree, &violations) {
            return None;
        }
    }
    None
}

struct Repair {
    dropped: Vec<String>,
}

impl Repair {
    fn note(&mut self, label: impl Into<String>) {
        let label = label.into();
        if !self.dropped.contains(&label) {
            self.dropped.push(label);
        }
    }

    fn run(&mut self, tree: &mut Tree, violations: &[MsViolation]) -> bool {
        let mut element_paths: Vec<String> = Vec::new();
        for v in violations {
            if v.kind == MsViolationKind::Element
                && !v.path.is_empty()
                && !element_paths.contains(&v.path)
            {
                element_paths.push(v.path.clone());
            }
        }
        let pending: HashSet<&str> = element_paths.iter().map(|s| s.as_str()).collect();
        let targets: Vec<String> = element_paths
            .iter()
            .filter(|p| {
                !Self::ancestors(p)
                    .iter()
                    .any(|anc| pending.contains(anc.as_str()))
            })
            .cloned()
            .collect();
        let mut changed = false;

        // Attributes first: changing them moves no path.
        for v in violations {
            let MsViolationKind::Attribute { name } = &v.kind else {
                continue;
            };
            if targets
                .iter()
                .any(|t| v.path == *t || v.path.starts_with(&format!("{t}.")))
            {
                continue;
            }
            let mut label: Option<String> = None;
            if let Some(n) = tree.node_mut(&v.path)
                && let Some(result) = Self::fix_attribute(n, name)
            {
                changed = true;
                label = Some(result);
            }
            if let Some(l) = label
                && !l.is_empty()
            {
                self.note(l);
            }
        }

        // Last path first, so removing one never moves another still to do.
        let mut ordered = targets;
        ordered.sort_by(|a, b| {
            let ia = Tree::indices(a).unwrap_or_default();
            let ib = Tree::indices(b).unwrap_or_default();
            ib.cmp(&ia)
        });
        for path in ordered {
            if self.fix_element(tree, &path) {
                changed = true;
            }
        }
        changed
    }

    fn ancestors(path: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut p = path.to_string();
        while let Some(parent) = Tree::parent_path(&p) {
            out.push(parent.clone());
            p = parent;
        }
        out
    }

    fn fix_attribute(n: &mut TreeNode, name: &str) -> Option<String> {
        let i = n.attributes.iter().position(|a| a.name == name)?;
        let value = n.attributes[i].value.clone();
        if name.ends_with(":href") && n.attribute("href").is_none() {
            n.attributes[i].name = "href".to_string();
            return Some(String::new());
        }
        if let Some(fixed) = Self::repaired_value(name, &value, n.local_name())
            && fixed != value
        {
            n.attributes[i].value = fixed;
            let was_list = value
                .split(|c: char| c == ',' || c.is_whitespace())
                .filter(|p| !p.is_empty())
                .count()
                > 1;
            if was_list && matches!(name, "x" | "y" | "dx" | "dy") {
                return Some(format!("per-character {name} positions"));
            }
            return Some(String::new());
        }
        n.attributes.remove(i);
        Some(name.to_string())
    }

    fn is_length_attribute(name: &str) -> bool {
        matches!(
            name,
            "x" | "y"
                | "width"
                | "height"
                | "cx"
                | "cy"
                | "r"
                | "rx"
                | "ry"
                | "fx"
                | "fy"
                | "fr"
                | "x1"
                | "y1"
                | "x2"
                | "y2"
                | "dx"
                | "dy"
                | "stroke-width"
                | "stroke-dashoffset"
                | "font-size"
                | "letter-spacing"
                | "markerWidth"
                | "markerHeight"
                | "refX"
                | "refY"
        )
    }

    fn repaired_value(name: &str, value: &str, element: &str) -> Option<String> {
        let v = trim_ws(value);
        if matches!(name, "transform" | "gradientTransform" | "patternTransform") {
            let fixed = v.replace("px", "").replace("deg", "");
            return parse_transform(&fixed).map(|_| fixed);
        }
        if !Self::is_length_attribute(name) {
            return None;
        }
        if matches!(name, "x" | "y" | "dx" | "dy") && matches!(element, "text" | "tspan") {
            let items: Vec<&str> = v
                .split(|c: char| c == ',' || c.is_whitespace())
                .filter(|p| !p.is_empty())
                .collect();
            if items.len() > 1 && parse_length(items[0], true).is_some() {
                return Some(items[0].to_string());
            }
        }
        Self::pixels(v).map(Self::format_num)
    }

    fn pixels(v: &str) -> Option<f64> {
        let units = [
            ("rem", 16.0),
            ("em", 16.0),
            ("pt", 4.0 / 3.0),
            ("pc", 16.0),
            ("mm", 96.0 / 25.4),
            ("cm", 96.0 / 2.54),
            ("in", 96.0),
            ("q", 96.0 / 101.6),
        ];
        let lower = v.to_ascii_lowercase();
        for (unit, scale) in units {
            if let Some(prefix) = lower.strip_suffix(unit) {
                let n = parse_number(prefix)?;
                return Some(n * scale);
            }
        }
        None
    }

    fn format_num(v: f64) -> String {
        let rounded = (v * 1000.0).round() / 1000.0;
        if rounded == 0.0 {
            return "0".to_string();
        }
        if rounded == rounded.round() {
            format!("{}", rounded as i64)
        } else {
            format!("{rounded}")
        }
    }

    fn fix_element(&mut self, tree: &mut Tree, path: &str) -> bool {
        let Some(n) = tree.node(path).cloned() else {
            return false;
        };
        let Some(parent_path) = Tree::parent_path(path) else {
            return false;
        };
        let Some(index) = Tree::indices(path).and_then(|v| v.last().copied()) else {
            return false;
        };
        let is_svg = Self::namespace_of(path, tree).as_deref() == Some(SVG_NS);
        let key = if is_svg { n.local_name() } else { "" };
        match key {
            "a" => {
                self.note("<a> links");
                if let Some(node) = tree.node_mut(path) {
                    Self::rename(node, "g");
                    node.attributes.retain(|a| {
                        a.name != "href"
                            && !a.name.ends_with(":href")
                            && !matches!(
                                a.name.as_str(),
                                "target"
                                    | "download"
                                    | "rel"
                                    | "hreflang"
                                    | "type"
                                    | "referrerpolicy"
                                    | "ping"
                            )
                    });
                    return true;
                }
                false
            }
            "switch" => {
                self.note("<switch>");
                if let Some(node) = tree.node_mut(path) {
                    Self::rename(node, "g");
                    node.attributes.retain(|a| {
                        !matches!(
                            a.name.as_str(),
                            "requiredFeatures" | "requiredExtensions" | "systemLanguage"
                        )
                    });
                    if let Some(first) = node.children.iter().position(|c| c.is_element()) {
                        let mut i = 0;
                        node.children.retain(|c| {
                            let keep = !c.is_element() || i == first;
                            i += 1;
                            keep
                        });
                    }
                    return true;
                }
                false
            }
            "svg" => {
                self.note("nested <svg> clipping");
                if let Some(node) = tree.node_mut(path) {
                    Self::flatten_nested_svg(node);
                    return true;
                }
                false
            }
            "textPath" => {
                self.note("<textPath>");
                if let Some(node) = tree.node_mut(path) {
                    let content = node.text_content();
                    *node = TreeNode::text(content);
                    return true;
                }
                false
            }
            "animate" | "set" => {
                Self::freeze(&n, tree, &parent_path);
                self.note(format!("<{}>", n.local_name()));
                if let Some(parent) = tree.node_mut(&parent_path) {
                    remove_child(index, parent);
                    return true;
                }
                false
            }
            _ => {
                self.note(if is_svg {
                    format!("<{}>", n.local_name())
                } else {
                    format!("<{}>", n.name)
                });
                if let Some(parent) = tree.node_mut(&parent_path) {
                    remove_child(index, parent);
                    return true;
                }
                false
            }
        }
    }

    fn namespace_of(path: &str, tree: &Tree) -> Option<String> {
        let indices = Tree::indices(path)?;
        let mut ns = Namespaces::new().entering(&tree.root);
        let mut n = &tree.root;
        for i in indices {
            n = n.children.get(i)?;
            ns = ns.entering(n);
        }
        ns.namespace(&n.name).map(String::from)
    }

    fn rename(n: &mut TreeNode, local: &str) {
        if let Some(colon) = n.name.rfind(':') {
            n.name = format!("{}{}", &n.name[..=colon], local);
        } else {
            n.name = local.to_string();
        }
    }

    fn freeze(animation: &TreeNode, tree: &mut Tree, parent_path: &str) {
        if animation.attribute("fill") != Some("freeze")
            || animation.attribute("repeatCount") == Some("indefinite")
        {
            return;
        }
        let Some(attribute) = animation.attribute("attributeName") else {
            return;
        };
        if attribute.contains(':') {
            return;
        }
        let final_val = animation.attribute("to").map(String::from).or_else(|| {
            animation
                .attribute("values")
                .and_then(|v| v.split(';').next_back())
                .map(|s| trim_ws(s).to_string())
        });
        let Some(final_val) = final_val else {
            return;
        };
        if final_val.is_empty() {
            return;
        }
        if let Some(parent) = tree.node_mut(parent_path) {
            parent.set_attribute(attribute, Some(final_val));
        }
    }

    fn flatten_nested_svg(n: &mut TreeNode) {
        let num = |n: &TreeNode, name: &str| -> Option<f64> {
            match parse_length(n.attribute(name)?, false) {
                Some(MsLength::Number { value }) => Some(value),
                _ => None,
            }
        };
        let mut transforms: Vec<String> = n
            .attribute("transform")
            .map(|t| vec![t.to_string()])
            .unwrap_or_default();
        let x = num(n, "x").unwrap_or(0.0);
        let y = num(n, "y").unwrap_or(0.0);
        if x != 0.0 || y != 0.0 {
            transforms.push(format!(
                "translate({} {})",
                Self::format_num(x),
                Self::format_num(y)
            ));
        }
        if let Some(vb) = n.attribute("viewBox").and_then(parse_view_box)
            && vb.width > 0.0
            && vb.height > 0.0
        {
            let w = num(n, "width").unwrap_or(vb.width);
            let h = num(n, "height").unwrap_or(vb.height);
            let mut sx = w / vb.width;
            let mut sy = h / vb.height;
            let mut tx = 0.0;
            let mut ty = 0.0;
            let is_none = n
                .attribute("preserveAspectRatio")
                .is_some_and(|v| trim_ws(v).starts_with("none"));
            if !is_none {
                let s = sx.min(sy);
                sx = s;
                sy = s;
                tx = (w - vb.width * s) / 2.0;
                ty = (h - vb.height * s) / 2.0;
            }
            let e = tx - vb.x * sx;
            let f = ty - vb.y * sy;
            if sx != 1.0 || sy != 1.0 || e != 0.0 || f != 0.0 {
                transforms.push(format!(
                    "matrix({} 0 0 {} {} {})",
                    Self::format_num(sx),
                    Self::format_num(sy),
                    Self::format_num(e),
                    Self::format_num(f)
                ));
            }
        }
        n.attributes.retain(|a| {
            !matches!(
                a.name.as_str(),
                "x" | "y" | "width" | "height" | "viewBox" | "preserveAspectRatio" | "transform"
            )
        });
        if !transforms.is_empty() {
            n.attributes.push(MsAttribute {
                name: "transform".to_string(),
                value: transforms.join(" "),
            });
        }
        Self::rename(n, "g");
    }
}

// MARK: UniFFI exports

#[uniffi::export]
pub fn ms_simplify_svg(source: String) -> Option<MsSimplified> {
    simplify_svg(&source)
}
