//! Binary split-pane tree operations and 2D spatial focus navigation (`SplitPaneTree.swift`).

use std::collections::HashMap;

/// Split orientation of a binary shell pane divider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ShNavSplitAxis {
    Horizontal,
    Vertical,
}

/// Cardinal direction for spatial focus movement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ShNavSplitDirection {
    Left,
    Down,
    Up,
    Right,
}

/// Normalized rectangle inside `[0, 1] × [0, 1]`.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct ShNavSplitPaneRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl ShNavSplitPaneRect {
    fn min_x(self) -> f64 {
        self.x
    }
    fn max_x(self) -> f64 {
        self.x + self.width
    }
    fn min_y(self) -> f64 {
        self.y
    }
    fn max_y(self) -> f64 {
        self.y + self.height
    }
    fn mid_x(self) -> f64 {
        self.x + self.width * 0.5
    }
    fn mid_y(self) -> f64 {
        self.y + self.height * 0.5
    }
}

/// Flat arena node for a binary split tree (leaf content is referenced by index).
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum ShNavSplitFlatNode {
    Leaf {
        id: String,
        content_idx: u32,
    },
    Split {
        id: String,
        axis: ShNavSplitAxis,
        ratio: f64,
        first: u32,
        second: u32,
    },
}

/// Arena-encoded binary split tree.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ShNavSplitTree {
    pub nodes: Vec<ShNavSplitFlatNode>,
    pub root: u32,
}

/// Complete split-pane layout state.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ShNavSplitLayoutState {
    pub tree: ShNavSplitTree,
    pub focused_pane_id: String,
    pub zoomed_pane_id: Option<String>,
}

/// Pane ID paired with its normalized rectangle.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ShNavPaneRectEntry {
    pub pane_id: String,
    pub rect: ShNavSplitPaneRect,
}

/// Mutation result for split layout operations.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ShNavSplitLayoutResult {
    pub state: ShNavSplitLayoutState,
    pub changed: bool,
    pub removed_content_idx: Option<u32>,
    pub focused_pane_id: Option<String>,
}

const MAX_PANES: usize = 4;

/// Clamps a split divider ratio into `[0.2, 0.8]`.
#[uniffi::export]
pub fn sh_nav_split_clamp_ratio(ratio: f64) -> f64 {
    ratio.clamp(0.2, 0.8)
}

fn collect_panes(tree: &ShNavSplitTree, idx: u32, out: &mut Vec<(String, u32)>) {
    let Some(node) = tree.nodes.get(idx as usize) else {
        return;
    };
    match node {
        ShNavSplitFlatNode::Leaf { id, content_idx } => out.push((id.clone(), *content_idx)),
        ShNavSplitFlatNode::Split { first, second, .. } => {
            collect_panes(tree, *first, out);
            collect_panes(tree, *second, out);
        }
    }
}

fn collect_rects(
    tree: &ShNavSplitTree,
    idx: u32,
    bounds: ShNavSplitPaneRect,
    out: &mut Vec<ShNavPaneRectEntry>,
) {
    let Some(node) = tree.nodes.get(idx as usize) else {
        return;
    };
    match node {
        ShNavSplitFlatNode::Leaf { id, .. } => {
            out.push(ShNavPaneRectEntry {
                pane_id: id.clone(),
                rect: bounds,
            });
        }
        ShNavSplitFlatNode::Split {
            axis,
            ratio,
            first,
            second,
            ..
        } => {
            let r = sh_nav_split_clamp_ratio(*ratio);
            let (b1, b2) = match axis {
                ShNavSplitAxis::Horizontal => {
                    let w1 = bounds.width * r;
                    (
                        ShNavSplitPaneRect {
                            x: bounds.x,
                            y: bounds.y,
                            width: w1,
                            height: bounds.height,
                        },
                        ShNavSplitPaneRect {
                            x: bounds.x + w1,
                            y: bounds.y,
                            width: bounds.width - w1,
                            height: bounds.height,
                        },
                    )
                }
                ShNavSplitAxis::Vertical => {
                    let h1 = bounds.height * r;
                    (
                        ShNavSplitPaneRect {
                            x: bounds.x,
                            y: bounds.y,
                            width: bounds.width,
                            height: h1,
                        },
                        ShNavSplitPaneRect {
                            x: bounds.x,
                            y: bounds.y + h1,
                            width: bounds.width,
                            height: bounds.height - h1,
                        },
                    )
                }
            };
            collect_rects(tree, *first, b1, out);
            collect_rects(tree, *second, b2, out);
        }
    }
}

/// Computes normalized leaf rectangles for every pane in `tree`.
#[uniffi::export]
pub fn sh_nav_split_leaf_rects(
    tree: ShNavSplitTree,
    bounds: ShNavSplitPaneRect,
) -> Vec<ShNavPaneRectEntry> {
    let mut out = Vec::new();
    collect_rects(&tree, tree.root, bounds, &mut out);
    out
}

fn split_node(
    tree: &mut ShNavSplitTree,
    idx: u32,
    pane_id: &str,
    axis: ShNavSplitAxis,
    new_leaf_id: &str,
    new_content_idx: u32,
    split_id: &str,
) -> u32 {
    let Some(node) = tree.nodes.get(idx as usize).cloned() else {
        return idx;
    };
    match node {
        ShNavSplitFlatNode::Leaf { id, content_idx } => {
            if id != pane_id {
                return idx;
            }
            let first_idx = tree.nodes.len() as u32;
            tree.nodes
                .push(ShNavSplitFlatNode::Leaf { id, content_idx });
            let second_idx = tree.nodes.len() as u32;
            tree.nodes.push(ShNavSplitFlatNode::Leaf {
                id: new_leaf_id.to_string(),
                content_idx: new_content_idx,
            });
            let new_split_idx = tree.nodes.len() as u32;
            tree.nodes.push(ShNavSplitFlatNode::Split {
                id: split_id.to_string(),
                axis,
                ratio: 0.5,
                first: first_idx,
                second: second_idx,
            });
            new_split_idx
        }
        ShNavSplitFlatNode::Split {
            id,
            axis: ax,
            ratio,
            first,
            second,
        } => {
            let nf = split_node(
                tree,
                first,
                pane_id,
                axis,
                new_leaf_id,
                new_content_idx,
                split_id,
            );
            let ns = split_node(
                tree,
                second,
                pane_id,
                axis,
                new_leaf_id,
                new_content_idx,
                split_id,
            );
            if nf == first && ns == second {
                return idx;
            }
            let new_idx = tree.nodes.len() as u32;
            tree.nodes.push(ShNavSplitFlatNode::Split {
                id,
                axis: ax,
                ratio,
                first: nf,
                second: ns,
            });
            new_idx
        }
    }
}

fn remove_node(tree: &mut ShNavSplitTree, idx: u32, pane_id: &str) -> Option<u32> {
    let node = tree.nodes.get(idx as usize)?.clone();
    match node {
        ShNavSplitFlatNode::Leaf { id, .. } => {
            if id == pane_id {
                None
            } else {
                Some(idx)
            }
        }
        ShNavSplitFlatNode::Split {
            id,
            axis,
            ratio,
            first,
            second,
        } => {
            let nf = remove_node(tree, first, pane_id);
            let ns = remove_node(tree, second, pane_id);
            match (nf, ns) {
                (None, None) => None,
                (Some(rem), None) | (None, Some(rem)) => Some(rem),
                (Some(f), Some(s)) => {
                    if f == first && s == second {
                        Some(idx)
                    } else {
                        let new_idx = tree.nodes.len() as u32;
                        tree.nodes.push(ShNavSplitFlatNode::Split {
                            id,
                            axis,
                            ratio,
                            first: f,
                            second: s,
                        });
                        Some(new_idx)
                    }
                }
            }
        }
    }
}

fn replace_content(tree: &mut ShNavSplitTree, pane_id: &str, new_content_idx: u32) {
    for node in &mut tree.nodes {
        if let ShNavSplitFlatNode::Leaf { id, content_idx } = node
            && id == pane_id
        {
            *content_idx = new_content_idx;
        }
    }
}

fn compact_tree(tree: &ShNavSplitTree) -> ShNavSplitTree {
    fn copy(src: &ShNavSplitTree, idx: u32, dst: &mut Vec<ShNavSplitFlatNode>) -> u32 {
        match &src.nodes[idx as usize] {
            ShNavSplitFlatNode::Leaf { id, content_idx } => {
                let i = dst.len() as u32;
                dst.push(ShNavSplitFlatNode::Leaf {
                    id: id.clone(),
                    content_idx: *content_idx,
                });
                i
            }
            ShNavSplitFlatNode::Split {
                id,
                axis,
                ratio,
                first,
                second,
            } => {
                let f = copy(src, *first, dst);
                let s = copy(src, *second, dst);
                let i = dst.len() as u32;
                dst.push(ShNavSplitFlatNode::Split {
                    id: id.clone(),
                    axis: *axis,
                    ratio: *ratio,
                    first: f,
                    second: s,
                });
                i
            }
        }
    }
    if tree.nodes.is_empty() {
        return tree.clone();
    }
    let mut nodes = Vec::new();
    let root = copy(tree, tree.root, &mut nodes);
    ShNavSplitTree { nodes, root }
}

/// Splits the focused pane along `axis` with `new_content_idx`.
#[uniffi::export]
pub fn sh_nav_split_focused(
    mut state: ShNavSplitLayoutState,
    axis: ShNavSplitAxis,
    new_content_idx: u32,
    new_pane_id: String,
    split_id: String,
) -> ShNavSplitLayoutResult {
    let mut panes = Vec::new();
    collect_panes(&state.tree, state.tree.root, &mut panes);
    if panes.len() >= MAX_PANES {
        return ShNavSplitLayoutResult {
            state,
            changed: false,
            removed_content_idx: None,
            focused_pane_id: None,
        };
    }
    if let Some((existing_id, _)) = panes.iter().find(|(_, c)| *c == new_content_idx) {
        state.focused_pane_id = existing_id.clone();
        state.zoomed_pane_id = None;
        return ShNavSplitLayoutResult {
            state,
            changed: false,
            removed_content_idx: None,
            focused_pane_id: None,
        };
    }
    let focused = state.focused_pane_id.clone();
    let root = state.tree.root;
    let new_root = split_node(
        &mut state.tree,
        root,
        &focused,
        axis,
        &new_pane_id,
        new_content_idx,
        &split_id,
    );
    state.tree.root = new_root;
    state.tree = compact_tree(&state.tree);
    state.focused_pane_id = new_pane_id;
    state.zoomed_pane_id = None;
    ShNavSplitLayoutResult {
        state,
        changed: true,
        removed_content_idx: None,
        focused_pane_id: None,
    }
}

/// Closes `pane_id`, promoting its sibling and updating focus/zoom.
#[uniffi::export]
pub fn sh_nav_split_close_pane(
    mut state: ShNavSplitLayoutState,
    pane_id: String,
) -> ShNavSplitLayoutResult {
    let mut panes = Vec::new();
    collect_panes(&state.tree, state.tree.root, &mut panes);
    if panes.len() <= 1 {
        return ShNavSplitLayoutResult {
            state,
            changed: false,
            removed_content_idx: None,
            focused_pane_id: None,
        };
    }
    let Some(closed_idx) = panes.iter().position(|(id, _)| *id == pane_id) else {
        return ShNavSplitLayoutResult {
            state,
            changed: false,
            removed_content_idx: None,
            focused_pane_id: None,
        };
    };
    let removed_content = panes[closed_idx].1;
    let root = state.tree.root;
    let Some(next_root) = remove_node(&mut state.tree, root, &pane_id) else {
        return ShNavSplitLayoutResult {
            state,
            changed: false,
            removed_content_idx: None,
            focused_pane_id: None,
        };
    };
    state.tree.root = next_root;
    state.tree = compact_tree(&state.tree);
    let mut remaining = Vec::new();
    collect_panes(&state.tree, state.tree.root, &mut remaining);
    if state.focused_pane_id == pane_id && !remaining.is_empty() {
        let next_idx = closed_idx.min(remaining.len() - 1);
        state.focused_pane_id = remaining[next_idx].0.clone();
    }
    if state.zoomed_pane_id.as_deref() == Some(pane_id.as_str()) || remaining.len() <= 1 {
        state.zoomed_pane_id = None;
    }
    ShNavSplitLayoutResult {
        state,
        changed: true,
        removed_content_idx: Some(removed_content),
        focused_pane_id: None,
    }
}

/// Displays `content_idx` in the focused pane, or focuses its existing pane if already tiled.
#[uniffi::export]
pub fn sh_nav_split_select_or_replace_focused(
    mut state: ShNavSplitLayoutState,
    content_idx: u32,
) -> ShNavSplitLayoutState {
    let mut panes = Vec::new();
    collect_panes(&state.tree, state.tree.root, &mut panes);
    if let Some((existing_id, _)) = panes.iter().find(|(_, c)| *c == content_idx) {
        state.focused_pane_id = existing_id.clone();
        if state.zoomed_pane_id.is_some() {
            state.zoomed_pane_id = Some(existing_id.clone());
        }
        return state;
    }
    let focused = state.focused_pane_id.clone();
    replace_content(&mut state.tree, &focused, content_idx);
    state
}

/// Moves focus spatially in `direction` using 2D pane geometry.
#[uniffi::export]
pub fn sh_nav_split_focus_direction(
    mut state: ShNavSplitLayoutState,
    direction: ShNavSplitDirection,
) -> ShNavSplitLayoutResult {
    let mut panes = Vec::new();
    collect_panes(&state.tree, state.tree.root, &mut panes);
    if panes.len() <= 1 || state.zoomed_pane_id.is_some() {
        return ShNavSplitLayoutResult {
            state,
            changed: false,
            removed_content_idx: None,
            focused_pane_id: None,
        };
    }
    let rects = sh_nav_split_leaf_rects(
        state.tree.clone(),
        ShNavSplitPaneRect {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
        },
    );
    let rect_map: HashMap<String, ShNavSplitPaneRect> =
        rects.into_iter().map(|e| (e.pane_id, e.rect)).collect();
    let Some(&current) = rect_map.get(&state.focused_pane_id) else {
        return ShNavSplitLayoutResult {
            state,
            changed: false,
            removed_content_idx: None,
            focused_pane_id: None,
        };
    };

    let eps = 0.001;
    let mut best_id: Option<String> = None;
    let mut best_score = f64::MAX;

    for (candidate_id, _) in &panes {
        if *candidate_id == state.focused_pane_id {
            continue;
        }
        let Some(&rect) = rect_map.get(candidate_id) else {
            continue;
        };
        let (is_in_dir, primary_gap, ortho_overlap, center_dist) = match direction {
            ShNavSplitDirection::Left => (
                rect.max_x() <= current.min_x() + eps,
                (current.min_x() - rect.max_x()).max(0.0),
                (current.max_y().min(rect.max_y()) - current.min_y().max(rect.min_y())).max(0.0),
                (current.mid_y() - rect.mid_y()).abs(),
            ),
            ShNavSplitDirection::Right => (
                rect.min_x() >= current.max_x() - eps,
                (rect.min_x() - current.max_x()).max(0.0),
                (current.max_y().min(rect.max_y()) - current.min_y().max(rect.min_y())).max(0.0),
                (current.mid_y() - rect.mid_y()).abs(),
            ),
            ShNavSplitDirection::Up => (
                rect.max_y() <= current.min_y() + eps,
                (current.min_y() - rect.max_y()).max(0.0),
                (current.max_x().min(rect.max_x()) - current.min_x().max(rect.min_x())).max(0.0),
                (current.mid_x() - rect.mid_x()).abs(),
            ),
            ShNavSplitDirection::Down => (
                rect.min_y() >= current.max_y() - eps,
                (rect.min_y() - current.max_y()).max(0.0),
                (current.max_x().min(rect.max_x()) - current.min_x().max(rect.min_x())).max(0.0),
                (current.mid_x() - rect.mid_x()).abs(),
            ),
        };
        if !is_in_dir {
            continue;
        }
        let overlap_penalty = if ortho_overlap > eps { 0.0 } else { 10.0 };
        let score = primary_gap * 100.0 + overlap_penalty + center_dist;
        if score < best_score {
            best_score = score;
            best_id = Some(candidate_id.clone());
        }
    }

    if let Some(id) = best_id {
        state.focused_pane_id = id.clone();
        ShNavSplitLayoutResult {
            state,
            changed: true,
            removed_content_idx: None,
            focused_pane_id: Some(id),
        }
    } else {
        ShNavSplitLayoutResult {
            state,
            changed: false,
            removed_content_idx: None,
            focused_pane_id: None,
        }
    }
}

/// Swaps the focused pane's content with the next pane in traversal order.
#[uniffi::export]
pub fn sh_nav_split_swap_focused_with_next(
    mut state: ShNavSplitLayoutState,
) -> ShNavSplitLayoutResult {
    let mut panes = Vec::new();
    collect_panes(&state.tree, state.tree.root, &mut panes);
    if panes.len() <= 1 {
        return ShNavSplitLayoutResult {
            state,
            changed: false,
            removed_content_idx: None,
            focused_pane_id: None,
        };
    }
    let Some(idx) = panes
        .iter()
        .position(|(id, _)| *id == state.focused_pane_id)
    else {
        return ShNavSplitLayoutResult {
            state,
            changed: false,
            removed_content_idx: None,
            focused_pane_id: None,
        };
    };
    let next_idx = (idx + 1) % panes.len();
    let (a_id, a_content) = panes[idx].clone();
    let (b_id, b_content) = panes[next_idx].clone();
    replace_content(&mut state.tree, &a_id, b_content);
    replace_content(&mut state.tree, &b_id, a_content);
    state.focused_pane_id = b_id.clone();
    if state.zoomed_pane_id.is_some() {
        state.zoomed_pane_id = Some(b_id);
    }
    ShNavSplitLayoutResult {
        state,
        changed: true,
        removed_content_idx: None,
        focused_pane_id: None,
    }
}

/// Toggles zooming the focused pane to 100% and back.
#[uniffi::export]
pub fn sh_nav_split_toggle_zoom(mut state: ShNavSplitLayoutState) -> ShNavSplitLayoutResult {
    let mut panes = Vec::new();
    collect_panes(&state.tree, state.tree.root, &mut panes);
    if panes.len() <= 1 {
        state.zoomed_pane_id = None;
        return ShNavSplitLayoutResult {
            state,
            changed: false,
            removed_content_idx: None,
            focused_pane_id: None,
        };
    }
    if state.zoomed_pane_id.is_some() {
        state.zoomed_pane_id = None;
    } else {
        state.zoomed_pane_id = Some(state.focused_pane_id.clone());
    }
    let is_zoomed = state.zoomed_pane_id.is_some();
    ShNavSplitLayoutResult {
        state,
        changed: is_zoomed,
        removed_content_idx: None,
        focused_pane_id: None,
    }
}

/// Updates the ratio of `split_id` (clamped to `[0.2, 0.8]`).
#[uniffi::export]
pub fn sh_nav_split_set_ratio(
    mut tree: ShNavSplitTree,
    split_id: String,
    ratio: f64,
) -> ShNavSplitTree {
    let clamped = sh_nav_split_clamp_ratio(ratio);
    for node in &mut tree.nodes {
        if let ShNavSplitFlatNode::Split { id, ratio: r, .. } = node
            && *id == split_id
        {
            *r = clamped;
        }
    }
    tree
}

#[cfg(test)]
mod tests {
    use super::*;

    fn single_state() -> ShNavSplitLayoutState {
        ShNavSplitLayoutState {
            tree: ShNavSplitTree {
                nodes: vec![ShNavSplitFlatNode::Leaf {
                    id: "p1".into(),
                    content_idx: 0,
                }],
                root: 0,
            },
            focused_pane_id: "p1".into(),
            zoomed_pane_id: None,
        }
    }

    #[test]
    fn split_navigate_swap_zoom_and_close() {
        let r1 = sh_nav_split_focused(
            single_state(),
            ShNavSplitAxis::Horizontal,
            1,
            "p2".into(),
            "s1".into(),
        );
        assert!(r1.changed);
        assert_eq!(r1.state.focused_pane_id, "p2");

        let left = sh_nav_split_focus_direction(r1.state, ShNavSplitDirection::Left);
        assert_eq!(left.focused_pane_id.as_deref(), Some("p1"));

        let swapped = sh_nav_split_swap_focused_with_next(left.state);
        assert!(swapped.changed);
        assert_eq!(swapped.state.focused_pane_id, "p2");

        let zoomed = sh_nav_split_toggle_zoom(swapped.state);
        assert!(zoomed.changed);
        assert_eq!(zoomed.state.zoomed_pane_id.as_deref(), Some("p2"));

        let closed = sh_nav_split_close_pane(zoomed.state, "p2".into());
        assert!(closed.changed);
        assert_eq!(closed.removed_content_idx, Some(0));
        assert_eq!(closed.state.focused_pane_id, "p1");
        assert_eq!(closed.state.zoomed_pane_id, None);
    }
}
