//! Collapsible JSON tree (`json-tree`) parser.
//!
//! The tree is returned as a post-order flat arena (`RbJsonTree::nodes`, children referenced by
//! index and always preceding their parent) so it crosses FFI without recursive types and Swift
//! rebuilds `ChatJSONTreeNode` in one linear pass.

use serde_json::Value;

use crate::rich_blocks::RbError;

use super::json::{format_json_number, info_rest, trim};

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RbJsonTreeKind {
    Object,
    Array,
    String,
    Number,
    Bool,
    Null,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbJsonTreeNode {
    pub path: String,
    pub key: Option<String>,
    pub kind: RbJsonTreeKind,
    pub scalar_display: Option<String>,
    /// Indices into `RbJsonTree::nodes`.
    pub children: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbJsonTree {
    pub nodes: Vec<RbJsonTreeNode>,
    pub root: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbJsonTreeSpec {
    pub title: Option<String>,
    pub tree: RbJsonTree,
    pub raw_source: String,
}

#[uniffi::export]
pub fn parse_rb_json_tree(source: String, info: Option<String>) -> Result<RbJsonTreeSpec, RbError> {
    parse(&source, info.as_deref())
}

fn parse(code: &str, info: Option<&str>) -> Result<RbJsonTreeSpec, RbError> {
    let trimmed = trim(code);
    let val: Value = serde_json::from_str(trimmed)
        .map_err(|_| RbError::invalid("This json-tree block isn't valid JSON."))?;
    Ok(RbJsonTreeSpec {
        title: info_rest(info),
        tree: build_tree(&val),
        raw_source: trimmed.to_string(),
    })
}

/// Builds a post-order flat arena from any `serde_json::Value`.
pub(super) fn build_tree(value: &Value) -> RbJsonTree {
    let mut nodes = Vec::new();
    let root = build_node(value, None, "$".to_string(), &mut nodes);
    RbJsonTree { nodes, root }
}

fn build_node(
    value: &Value,
    key: Option<String>,
    path: String,
    nodes: &mut Vec<RbJsonTreeNode>,
) -> u32 {
    let node = match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut children = Vec::with_capacity(keys.len());
            for k in keys {
                let child_path = format!("{path}.{k}");
                let child_idx = build_node(&map[k], Some(k.clone()), child_path, nodes);
                children.push(child_idx);
            }
            RbJsonTreeNode {
                path,
                key,
                kind: RbJsonTreeKind::Object,
                scalar_display: None,
                children,
            }
        }
        Value::Array(arr) => {
            let mut children = Vec::with_capacity(arr.len());
            for (idx, el) in arr.iter().enumerate() {
                let child_idx = build_node(
                    el,
                    Some(format!("[{idx}]")),
                    format!("{path}[{idx}]"),
                    nodes,
                );
                children.push(child_idx);
            }
            RbJsonTreeNode {
                path,
                key,
                kind: RbJsonTreeKind::Array,
                scalar_display: None,
                children,
            }
        }
        Value::String(s) => RbJsonTreeNode {
            path,
            key,
            kind: RbJsonTreeKind::String,
            scalar_display: Some(format!("\"{s}\"")),
            children: Vec::new(),
        },
        Value::Number(n) => RbJsonTreeNode {
            path,
            key,
            kind: RbJsonTreeKind::Number,
            scalar_display: Some(format_json_number(n)),
            children: Vec::new(),
        },
        Value::Bool(b) => RbJsonTreeNode {
            path,
            key,
            kind: RbJsonTreeKind::Bool,
            scalar_display: Some(if *b { "true" } else { "false" }.to_string()),
            children: Vec::new(),
        },
        Value::Null => RbJsonTreeNode {
            path,
            key,
            kind: RbJsonTreeKind::Null,
            scalar_display: Some("null".to_string()),
            children: Vec::new(),
        },
    };
    let idx = nodes.len() as u32;
    nodes.push(node);
    idx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_sorted_post_order_arena() {
        let spec = parse(
            r#"{"user":{"roles":["admin"],"name":"Judy","age":30,"active":true,"note":null}}"#,
            Some("json-tree Payload"),
        )
        .expect("valid json-tree");
        assert_eq!(spec.title.as_deref(), Some("Payload"));
        let root = &spec.tree.nodes[spec.tree.root as usize];
        assert_eq!(root.path, "$");
        assert_eq!(root.kind, RbJsonTreeKind::Object);
        assert_eq!(root.children.len(), 1);

        let user = &spec.tree.nodes[root.children[0] as usize];
        assert_eq!(user.path, "$.user");
        let child_keys: Vec<Option<&str>> = user
            .children
            .iter()
            .map(|&i| spec.tree.nodes[i as usize].key.as_deref())
            .collect();
        assert_eq!(
            child_keys,
            vec![
                Some("active"),
                Some("age"),
                Some("name"),
                Some("note"),
                Some("roles")
            ]
        );
        let name = &spec.tree.nodes[user.children[2] as usize];
        assert_eq!(name.scalar_display.as_deref(), Some("\"Judy\""));
        let roles = &spec.tree.nodes[user.children[4] as usize];
        let first_role = &spec.tree.nodes[roles.children[0] as usize];
        assert_eq!(first_role.path, "$.user.roles[0]");
        assert_eq!(first_role.key.as_deref(), Some("[0]"));
    }

    #[test]
    fn rejects_invalid_json() {
        assert_eq!(
            parse("{not json", None).unwrap_err(),
            RbError::invalid("This json-tree block isn't valid JSON.")
        );
    }
}
