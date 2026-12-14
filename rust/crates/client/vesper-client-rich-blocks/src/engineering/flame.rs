//! `flame`: a profile as an icicle. A JSON frame tree, or folded stacks (`main;handler;parse 70`,
//! Brendan Gregg's format) merged under an "all" root.

use std::collections::HashMap;

use super::json::{self, Obj};
use super::text;
use crate::RbError;

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbFlame {
    pub title: Option<String>,
    pub unit: Option<String>,
    /// Each frame raised to at least its children's sum.
    pub root: RbFlameFrame,
    /// The tree flattened in preorder for drawing, so a frame's descendants are the ids
    /// `id + 1 ..< subtree_end`.
    pub nodes: Vec<RbFlameNode>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbFlameFrame {
    pub name: String,
    pub value: f64,
    pub children: Vec<RbFlameFrame>,
}

/// A frame flattened for drawing.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbFlameNode {
    pub id: i64,
    pub name: String,
    pub value: f64,
    /// What the frame spent itself: its value less its children's.
    pub self_value: f64,
    pub depth: i64,
    /// Offset from the root's left edge, in value units.
    pub start: f64,
    pub subtree_end: i64,
    pub parent: Option<i64>,
}

/// Deep trees are cut here: deeper frames are never wide enough to read and would only cost time
/// drawing.
const MAX_TREE_DEPTH: usize = 128;

/// Parses a `flame` fence body.
#[uniffi::export]
pub fn parse_rb_flame(source: String) -> Result<RbFlame, RbError> {
    if !json::looks_like_json(&source) {
        return parse_folded(&source);
    }
    let obj = json::object(&source, "flame")?;
    let root_obj = match obj.get("root").and_then(|r| r.as_object()) {
        Some(root) => Some(root),
        None => obj.contains_key("children").then_some(&obj),
    };
    // Normalized first: a root that only has children takes its value from them.
    let Some(root) = root_obj
        .and_then(|r| frame_from(r, 0))
        .filter(|root| normalized_value(root) > 0.0)
    else {
        return Err(RbError::invalid(
            "A flame block needs a root frame with a name and a value.",
        ));
    };
    Ok(RbFlame::laid_out(
        json::string(&obj, &["title"]),
        json::string(&obj, &["unit"]),
        root,
    ))
}

fn frame_from(obj: &Obj, depth: usize) -> Option<RbFlameFrame> {
    let children: Vec<RbFlameFrame> = if depth >= MAX_TREE_DEPTH {
        Vec::new()
    } else {
        json::objects(obj, &["children"])
            .into_iter()
            .filter_map(|c| frame_from(c, depth + 1))
            .collect()
    };
    let value = json::number(obj, &["value", "total", "samples"]);
    if value.is_none() && children.is_empty() {
        return None;
    }
    Some(RbFlameFrame {
        name: json::string(obj, &["name", "function", "frame"])
            .unwrap_or_else(|| "(unnamed)".into()),
        value: swift_max(0.0, value.unwrap_or(0.0)),
        children,
    })
}

/// Swift's `max(a, b)`: `b >= a ? b : a`, so a NaN `b` gives `a`.
fn swift_max(a: f64, b: f64) -> f64 {
    if b >= a { b } else { a }
}

/// The frame's value raised to at least its children's (themselves raised) sum.
fn normalized_value(frame: &RbFlameFrame) -> f64 {
    let sum = frame.children.iter().map(normalized_value).sum();
    swift_max(frame.value, sum)
}

/// Raises every frame's value to at least the sum of its children's, bottom up.
fn normalized(frame: RbFlameFrame) -> RbFlameFrame {
    let children: Vec<RbFlameFrame> = frame.children.into_iter().map(normalized).collect();
    let sum = children.iter().map(|c| c.value).sum();
    RbFlameFrame {
        name: frame.name,
        value: swift_max(frame.value, sum),
        children,
    }
}

impl RbFlame {
    fn laid_out(title: Option<String>, unit: Option<String>, root: RbFlameFrame) -> Self {
        let root = normalized(root);
        let mut nodes = Vec::new();
        flatten(&root, 0, 0.0, None, &mut nodes);
        RbFlame {
            title,
            unit,
            root,
            nodes,
        }
    }
}

fn flatten(
    frame: &RbFlameFrame,
    depth: i64,
    start: f64,
    parent: Option<i64>,
    nodes: &mut Vec<RbFlameNode>,
) {
    let id = nodes.len();
    let child_sum: f64 = frame.children.iter().map(|c| c.value).sum();
    nodes.push(RbFlameNode {
        id: id as i64,
        name: frame.name.clone(),
        value: frame.value,
        self_value: swift_max(0.0, frame.value - child_sum),
        depth,
        start,
        subtree_end: id as i64 + 1,
        parent,
    });
    let mut offset = start;
    for child in &frame.children {
        flatten(child, depth + 1, offset, Some(id as i64), nodes);
        offset += child.value;
    }
    nodes[id].subtree_end = nodes.len() as i64;
}

/// Folded stacks merged into one tree under an "all" root; a stack that appears twice adds up.
fn parse_folded(code: &str) -> Result<RbFlame, RbError> {
    let mut names = vec!["all".to_string()];
    let mut values = vec![0.0];
    let mut children: Vec<Vec<usize>> = vec![Vec::new()];
    let mut child_by_name: Vec<HashMap<String, usize>> = vec![HashMap::new()];
    for line in text::lines(code) {
        let Some(m) = regex!(r"^\s*(.+?)\s+(\d+(?:\.\d+)?)\s*$").captures(&line) else {
            continue;
        };
        let Some(count) = text::swift_double(&m[2]).filter(|c| *c > 0.0) else {
            continue;
        };
        let stack: Vec<String> = m[1]
            .split(';')
            .filter(|s| !s.is_empty())
            .map(text::trimmed)
            .filter(|s| !s.is_empty())
            .take(MAX_TREE_DEPTH)
            .collect();
        if stack.is_empty() {
            continue;
        }
        let mut node = 0;
        values[0] += count;
        for name in stack {
            node = match child_by_name[node].get(&name) {
                Some(&next) => next,
                None => {
                    let id = names.len();
                    names.push(name.clone());
                    values.push(0.0);
                    children.push(Vec::new());
                    child_by_name.push(HashMap::new());
                    children[node].push(id);
                    child_by_name[node].insert(name, id);
                    id
                }
            };
            values[node] += count;
        }
    }
    if values[0] <= 0.0 {
        return Err(RbError::invalid(
            "A flame block needs a root frame, or folded stacks like `main;handler 70`.",
        ));
    }
    fn build(id: usize, names: &[String], values: &[f64], children: &[Vec<usize>]) -> RbFlameFrame {
        RbFlameFrame {
            name: names[id].clone(),
            value: values[id],
            children: children[id]
                .iter()
                .map(|&c| build(c, names, values, children))
                .collect(),
        }
    }
    Ok(RbFlame::laid_out(
        None,
        None,
        build(0, &names, &values, &children),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(source: &str) -> RbFlame {
        parse_rb_flame(source.into()).unwrap()
    }

    fn names(frames: &[RbFlameFrame]) -> Vec<&str> {
        frames.iter().map(|f| f.name.as_str()).collect()
    }

    #[test]
    fn parses_the_playbook_example() {
        let spec = parse(
            r#"{"title":"CPU: POST /api/v1/chats/{id}/messages","unit":"ms","root":{"name":"handler","value":120,"children":[{"name":"parseSegments","value":70,"children":[{"name":"JSONDecoder.decode","value":40},{"name":"flushMarkdown","value":12}]},{"name":"render","value":35}]}}"#,
        );
        assert_eq!(
            spec.title.as_deref(),
            Some("CPU: POST /api/v1/chats/{id}/messages")
        );
        assert_eq!(spec.unit.as_deref(), Some("ms"));
        assert_eq!(spec.root.value, 120.0);
        assert_eq!(names(&spec.root.children), ["parseSegments", "render"]);
        assert_eq!(
            names(&spec.root.children[0].children),
            ["JSONDecoder.decode", "flushMarkdown"]
        );
    }

    #[test]
    fn frames_without_a_value_take_their_childrens() {
        let spec = parse(
            r#"{"root":{"name":"root","value":10,"children":[{"name":"a","value":8},{"name":"b","children":[{"name":"c","value":7}]}]}}"#,
        );
        assert_eq!(spec.root.value, 15.0);
        assert_eq!(spec.root.children[1].value, 7.0);
        let flat: Vec<(&str, f64, f64, i64, f64, i64)> = spec
            .nodes
            .iter()
            .map(|n| {
                (
                    n.name.as_str(),
                    n.value,
                    n.self_value,
                    n.depth,
                    n.start,
                    n.subtree_end,
                )
            })
            .collect();
        assert_eq!(
            flat,
            [
                ("root", 15.0, 0.0, 0, 0.0, 4),
                ("a", 8.0, 8.0, 1, 0.0, 2),
                ("b", 7.0, 0.0, 1, 8.0, 4),
                ("c", 7.0, 7.0, 2, 8.0, 4),
            ]
        );
        assert_eq!(spec.nodes[3].parent, Some(2));
    }

    #[test]
    fn root_with_only_children_takes_their_sum() {
        let spec = parse(
            r#"{"root":{"name":"handler","children":[{"name":"parse","value":70},{"name":"render","value":35}]}}"#,
        );
        assert_eq!(normalized_value(&spec.root), 105.0);
        // A body that is the root itself.
        let bare = parse(r#"{"name":"h","children":[{"value":"5"}]}"#);
        assert_eq!(bare.root.name, "h");
        assert_eq!(bare.root.children[0].name, "(unnamed)");
        assert_eq!(bare.root.children[0].value, 5.0);
    }

    #[test]
    fn merges_folded_stacks() {
        let spec = parse(
            "main;handler;parse 70\nmain;handler;render 35\nmain;handler;parse 5\nmain;idle 10\nnot a stack line",
        );
        assert_eq!(spec.root.name, "all");
        assert_eq!(spec.root.value, 120.0);
        let main = &spec.root.children[0];
        assert_eq!(main.name, "main");
        assert_eq!(main.value, 120.0);
        assert_eq!(names(&main.children), ["handler", "idle"]);
        assert_eq!(names(&main.children[0].children), ["parse", "render"]);
        let values: Vec<_> = main.children[0].children.iter().map(|f| f.value).collect();
        assert_eq!(values, [75.0, 35.0]);
    }

    #[test]
    fn cuts_deep_trees() {
        let deep = (0..200)
            .map(|i| format!("f{i}"))
            .collect::<Vec<_>>()
            .join(";")
            + " 1";
        let mut frame = &parse(&deep).root;
        let mut depth = 0;
        while let Some(child) = frame.children.first() {
            frame = child;
            depth += 1;
        }
        assert_eq!(depth, MAX_TREE_DEPTH);
    }

    #[test]
    fn errors() {
        let err = |s: &str| parse_rb_flame(s.into()).unwrap_err().to_string();
        assert_eq!(
            err(r#"{"unit":"ms"}"#),
            "A flame block needs a root frame with a name and a value."
        );
        assert_eq!(
            err(r#"{"root":{"name":"x","value":0}}"#),
            "A flame block needs a root frame with a name and a value."
        );
        assert_eq!(
            err("no stacks here"),
            "A flame block needs a root frame, or folded stacks like `main;handler 70`."
        );
    }
}
