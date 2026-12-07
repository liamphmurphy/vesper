//! `tree`: indented, ASCII box-drawing (`├`, `└`, `│`, `─`), or bulleted hierarchical outlines
//! with inline annotations (` — `, ` -- `, ` | `, ` # `) and trailing-slash folder markers.
//!
//! Returns a flat arena (`RbTreeSpec::nodes` + `roots` indices) so it crosses UniFFI without
//! recursive structs; the Swift adapter rebuilds `ChatTreeNode`.

use super::json;
use crate::rich_blocks::RbError;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbTreeNode {
    pub id: String,
    pub label: String,
    pub annotation: Option<String>,
    pub is_folder: bool,
    /// Indices into `RbTreeSpec::nodes`.
    pub children: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbTreeSpec {
    pub title: Option<String>,
    pub nodes: Vec<RbTreeNode>,
    /// Indices of top-level root nodes in `nodes`.
    pub roots: Vec<u32>,
}

#[uniffi::export]
pub fn parse_rb_tree(source: String, info: Option<String>) -> Result<RbTreeSpec, RbError> {
    struct Entry {
        indent: i32,
        label: String,
        annotation: Option<String>,
        explicit_folder: bool,
    }

    let mut entries = Vec::new();
    for raw in source.split('\n') {
        if json::trim(raw).is_empty() {
            continue;
        }
        let (indent, cleaned) = parse_indented_line(raw);
        if cleaned.is_empty() {
            continue;
        }
        let (raw_label, annotation) = split_annotation(&cleaned);
        let explicit_folder = raw_label.ends_with('/');
        let display_label = if explicit_folder {
            &raw_label[..raw_label.len() - 1]
        } else {
            &raw_label
        };
        if display_label.is_empty() {
            continue;
        }
        entries.push(Entry {
            indent,
            label: display_label.to_string(),
            annotation,
            explicit_folder,
        });
    }

    if entries.is_empty() {
        return Err(RbError::invalid("Tree block is empty."));
    }

    let mut nodes: Vec<RbTreeNode> = Vec::with_capacity(entries.len());
    let mut stack: Vec<(i32, usize)> = Vec::new();
    let mut roots: Vec<u32> = Vec::new();

    let pop_to = |target_indent: i32,
                  stack: &mut Vec<(i32, usize)>,
                  nodes: &mut Vec<RbTreeNode>,
                  roots: &mut Vec<u32>| {
        while let Some(&(top_indent, top_idx)) = stack.last() {
            if top_indent < target_indent {
                break;
            }
            stack.pop();
            if !nodes[top_idx].children.is_empty() {
                nodes[top_idx].is_folder = true;
            }
            if let Some(&(_, parent_idx)) = stack.last() {
                nodes[parent_idx].children.push(top_idx as u32);
            } else {
                roots.push(top_idx as u32);
            }
        }
    };

    for (idx, entry) in entries.into_iter().enumerate() {
        pop_to(entry.indent, &mut stack, &mut nodes, &mut roots);
        let node_idx = nodes.len();
        nodes.push(RbTreeNode {
            id: format!("n{idx}"),
            label: entry.label,
            annotation: entry.annotation,
            is_folder: entry.explicit_folder,
            children: Vec::new(),
        });
        stack.push((entry.indent, node_idx));
    }
    pop_to(-1, &mut stack, &mut nodes, &mut roots);

    // Optional title from fence info string: ```tree Project Layout
    let meta_title = info.as_deref().and_then(|raw| {
        let trimmed = json::trim(raw);
        let space = trimmed.find(char::is_whitespace)?;
        let rest = json::trim(&trimmed[space..]);
        (!rest.is_empty()).then(|| rest.to_string())
    });

    Ok(RbTreeSpec {
        title: meta_title,
        nodes,
        roots,
    })
}

fn parse_indented_line(raw: &str) -> (i32, String) {
    let mut indent = 0i32;
    let mut byte_idx = 0usize;
    for (idx, ch) in raw.char_indices() {
        match ch {
            ' ' => {
                indent += 1;
                byte_idx = idx + ch.len_utf8();
            }
            '\t' => {
                indent += 2;
                byte_idx = idx + ch.len_utf8();
            }
            '│' | '├' | '└' | '─' => {
                indent += 1;
                byte_idx = idx + ch.len_utf8();
            }
            _ => {
                byte_idx = idx;
                break;
            }
        }
    }
    let mut rest = trim_horizontal(&raw[byte_idx..]);
    if let Some(stripped) = rest.strip_prefix("- ").or_else(|| rest.strip_prefix("* ")) {
        rest = trim_horizontal(stripped);
    }
    (indent, rest.to_string())
}

/// Trims horizontal whitespace matching Swift's `.whitespaces`.
fn trim_horizontal(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() && !matches!(c, '\n' | '\r'))
}

fn split_annotation(text: &str) -> (String, Option<String>) {
    for sep in [" — ", " -- ", " | ", " # "] {
        if let Some(pos) = text.find(sep) {
            let lhs = trim_horizontal(&text[..pos]);
            let rhs = trim_horizontal(&text[pos + sep.len()..]);
            if !lhs.is_empty() && !rhs.is_empty() {
                return (lhs.to_string(), Some(rhs.to_string()));
            }
        }
    }
    (text.to_string(), None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_indented_outline_with_annotations_and_folders() {
        let outline = "\
macos/ — Native Swift app
  Sources/
    VesperCore/ # shared logic
      ChatChartSpec.swift — chart parser
  README.md";
        let spec = parse_rb_tree(outline.into(), Some("tree Repo layout".into())).unwrap();
        assert_eq!(spec.title.as_deref(), Some("Repo layout"));
        assert_eq!(spec.roots, vec![0]);

        let root = &spec.nodes[0];
        assert_eq!(root.id, "n0");
        assert_eq!(root.label, "macos");
        assert_eq!(root.annotation.as_deref(), Some("Native Swift app"));
        assert!(root.is_folder);
        assert_eq!(root.children, vec![1, 4]);

        let sources = &spec.nodes[1];
        assert!(sources.is_folder);
        assert_eq!(sources.children, vec![2]);

        let core = &spec.nodes[2];
        assert_eq!(core.annotation.as_deref(), Some("shared logic"));
        assert_eq!(core.children, vec![3]);

        let chart = &spec.nodes[3];
        assert_eq!(chart.label, "ChatChartSpec.swift");
        assert_eq!(chart.annotation.as_deref(), Some("chart parser"));
        assert!(!chart.is_folder);

        let readme = &spec.nodes[4];
        assert_eq!(readme.label, "README.md");
        assert!(!readme.is_folder);
    }

    #[test]
    fn parses_box_drawing_and_bullet_trees() {
        let box_tree = "\
project
├── src -- source code
│   └── main.rs | entrypoint
└── Cargo.toml";
        let spec = parse_rb_tree(box_tree.into(), None).unwrap();
        assert_eq!(spec.roots, vec![0]);
        assert!(spec.nodes[0].is_folder);
        assert_eq!(spec.nodes[0].children, vec![1, 3]);
        assert_eq!(spec.nodes[1].label, "src");
        assert_eq!(spec.nodes[1].annotation.as_deref(), Some("source code"));
        assert!(spec.nodes[1].is_folder);
        assert_eq!(spec.nodes[1].children, vec![2]);
        assert_eq!(spec.nodes[2].label, "main.rs");
        assert_eq!(spec.nodes[2].annotation.as_deref(), Some("entrypoint"));

        let bullets = "- root\n\t* child";
        let bspec = parse_rb_tree(bullets.into(), None).unwrap();
        assert_eq!(bspec.nodes[0].label, "root");
        assert_eq!(bspec.nodes[0].children, vec![1]);
        assert_eq!(bspec.nodes[1].label, "child");
    }

    #[test]
    fn rejects_empty_tree() {
        assert_eq!(
            parse_rb_tree("   \n  \t ".into(), None).unwrap_err(),
            RbError::invalid("Tree block is empty.")
        );
    }
}
