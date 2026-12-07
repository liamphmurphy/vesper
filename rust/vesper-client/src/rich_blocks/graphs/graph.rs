//! `graph`: nodes (optionally grouped and sized) and edges between them.

use std::collections::HashSet;

use super::json;
use crate::rich_blocks::RbError;

/// Most nodes a graph block may list (duplicates included).
const MAX_NODES: usize = 80;
/// Most edges a graph block may list.
const MAX_EDGES: usize = 250;

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbGraphSpec {
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub nodes: Vec<RbGraphNode>,
    pub edges: Vec<RbGraphEdge>,
    /// Every group the nodes name, in order of first appearance.
    pub groups: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbGraphNode {
    pub id: String,
    /// The node's label, or its id when it has none.
    pub label: String,
    pub group: Option<String>,
    /// Relative size, clamped to 0.6…2.4 (1 by default).
    pub size: f64,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbGraphEdge {
    /// The edge's position in the block's edge list.
    pub id: u32,
    pub from: String,
    pub to: String,
    pub label: Option<String>,
    pub directed: bool,
}

#[uniffi::export]
pub fn parse_rb_graph(source: String) -> Result<RbGraphSpec, RbError> {
    let obj = json::object(&source, "graph")?;
    let raw_nodes = match obj.get("nodes").and_then(|v| v.as_array()) {
        Some(a) if !a.is_empty() && a.len() <= MAX_NODES => a,
        _ => {
            return Err(RbError::invalid(format!(
                "A graph block needs 1 to {MAX_NODES} nodes."
            )));
        }
    };

    let mut nodes = Vec::new();
    let mut node_ids = HashSet::new();
    let mut groups: Vec<String> = Vec::new();
    for (idx, raw) in raw_nodes.iter().enumerate() {
        let n = raw.as_object();
        let Some(id) = n.and_then(|n| json::trimmed_string(n.get("id"))) else {
            return Err(RbError::invalid(format!(
                "Graph node {} needs an id.",
                idx + 1
            )));
        };
        let n = n.expect("an object, since it had an id");
        let label = json::trimmed_string(n.get("label")).unwrap_or_else(|| id.clone());
        let group = json::trimmed_string(n.get("group"));
        // A repeated node still contributes its group, as the Swift spec did.
        if let Some(g) = &group
            && !groups.contains(g)
        {
            groups.push(g.clone());
        }
        let size = json::double(n.get("size")).unwrap_or(1.0).clamp(0.6, 2.4);
        if node_ids.insert(id.clone()) {
            nodes.push(RbGraphNode {
                id,
                label,
                group,
                size,
            });
        }
    }

    let mut edges = Vec::new();
    if let Some(raw_edges) = obj.get("edges").and_then(|v| v.as_array()) {
        if raw_edges.len() > MAX_EDGES {
            return Err(RbError::invalid(format!(
                "A graph block supports at most {MAX_EDGES} edges."
            )));
        }
        let default_directed = json::bool(obj.get("directed")).unwrap_or(false);
        for (idx, raw) in raw_edges.iter().enumerate() {
            let e = raw.as_object();
            let end = |keys: [&str; 2]| {
                let e = e?;
                json::trimmed_string(e.get(keys[0]))
                    .or_else(|| json::trimmed_string(e.get(keys[1])))
            };
            let (Some(from), Some(to)) = (end(["from", "source"]), end(["to", "target"])) else {
                return Err(RbError::invalid(format!(
                    "Graph edge {} needs 'from' and 'to' node ids.",
                    idx + 1
                )));
            };
            if !node_ids.contains(&from) || !node_ids.contains(&to) {
                return Err(RbError::invalid(format!(
                    "Graph edge {} references an unknown node ({from} → {to}).",
                    idx + 1
                )));
            }
            let e = e.expect("an object, since it had ends");
            edges.push(RbGraphEdge {
                id: idx as u32,
                from,
                to,
                label: json::trimmed_string(e.get("label")),
                directed: json::bool(e.get("directed")).unwrap_or(default_directed),
            });
        }
    }

    Ok(RbGraphSpec {
        title: json::trimmed_string(obj.get("title")),
        subtitle: json::trimmed_string(obj.get("subtitle")),
        nodes,
        edges,
        groups,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graph(code: &str) -> Result<RbGraphSpec, String> {
        parse_rb_graph(code.into()).map_err(|e| e.to_string())
    }

    #[test]
    fn parses_forty_nodes_with_groups_and_edges() {
        let nodes: Vec<String> = (0..40)
            .map(|i| format!(r#"{{"id":"n{i}","label":"Node {i}","group":"G{}"}}"#, i % 4))
            .collect();
        let edges: Vec<String> = (0..40)
            .map(|i| {
                format!(
                    r#"{{"from":"n{i}","to":"n{}","directed":true,"label":"e{i}"}}"#,
                    (i + 1) % 40
                )
            })
            .collect();
        let code = format!(
            r#"{{"title":"Web","nodes":[{}],"edges":[{}]}}"#,
            nodes.join(","),
            edges.join(",")
        );
        let spec = graph(&code).unwrap();
        assert_eq!(spec.title.as_deref(), Some("Web"));
        assert_eq!(spec.nodes.len(), 40);
        assert_eq!(spec.groups, ["G0", "G1", "G2", "G3"]);
        assert_eq!(spec.edges.len(), 40);
        assert_eq!(
            spec.edges[39],
            RbGraphEdge {
                id: 39,
                from: "n39".into(),
                to: "n0".into(),
                label: Some("e39".into()),
                directed: true
            }
        );
    }

    #[test]
    fn defaults_dedupes_and_clamps() {
        let spec = graph(
            r#"{"directed":true,"subtitle":"  s ","nodes":[
                {"id":" a ","size":9},{"id":"b","label":"  ","size":0.1,"group":"x"},
                {"id":"a","group":"y","label":"dup"},{"id":"c","size":"2"}],
               "edges":[{"source":"a","target":"b"},{"from":"b","to":"c","directed":false}]}"#,
        )
        .unwrap();
        assert_eq!(spec.subtitle.as_deref(), Some("s"));
        assert_eq!(spec.groups, ["x", "y"]);
        assert_eq!(
            spec.nodes,
            [
                RbGraphNode {
                    id: "a".into(),
                    label: "a".into(),
                    group: None,
                    size: 2.4
                },
                RbGraphNode {
                    id: "b".into(),
                    label: "b".into(),
                    group: Some("x".into()),
                    size: 0.6
                },
                RbGraphNode {
                    id: "c".into(),
                    label: "c".into(),
                    group: None,
                    size: 1.0
                },
            ]
        );
        assert!(spec.edges[0].directed);
        assert!(!spec.edges[1].directed);
        assert_eq!(spec.edges[1].id, 1);
    }

    #[test]
    fn rejects_bad_blocks() {
        let bad_json = "This graph block isn't valid JSON.";
        assert_eq!(graph("nope").unwrap_err(), bad_json);
        assert_eq!(graph("[1]").unwrap_err(), bad_json);
        assert_eq!(
            graph(r#"{"nodes":[]}"#).unwrap_err(),
            "A graph block needs 1 to 80 nodes."
        );
        let many = format!(r#"{{"nodes":[{}]}}"#, [r#"{"id":"a"}"#; 81].join(","));
        assert_eq!(
            graph(&many).unwrap_err(),
            "A graph block needs 1 to 80 nodes."
        );
        assert_eq!(
            graph(r#"{"nodes":[{"id":"a"},{"label":"x"}]}"#).unwrap_err(),
            "Graph node 2 needs an id."
        );
        assert_eq!(
            graph(r#"{"nodes":[{"id":"a"}],"edges":[{"from":"a","to":"missing"}]}"#).unwrap_err(),
            "Graph edge 1 references an unknown node (a → missing)."
        );
        assert_eq!(
            graph(r#"{"nodes":[{"id":"a"}],"edges":[{"from":"a"}]}"#).unwrap_err(),
            "Graph edge 1 needs 'from' and 'to' node ids."
        );
        let edges = format!(
            r#"{{"nodes":[{{"id":"a"}}],"edges":[{}]}}"#,
            [r#"{"from":"a","to":"a"}"#; 251].join(",")
        );
        assert_eq!(
            graph(&edges).unwrap_err(),
            "A graph block supports at most 250 edges."
        );
    }
}
