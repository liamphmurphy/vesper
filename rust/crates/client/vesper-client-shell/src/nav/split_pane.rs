//! Binary split-pane tree operations and 2D spatial focus navigation (`SplitPaneTree.swift`).

/// Split orientation of a binary shell pane divider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ShNavSplitAxis {
    Horizontal,
    Vertical,
}

/// Normalized rectangle inside `[0, 1] × [0, 1]`.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct ShNavSplitPaneRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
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

/// Clamps a split divider ratio into `[0.2, 0.8]`.
#[uniffi::export]
pub fn sh_nav_split_clamp_ratio(ratio: f64) -> f64 {
    ratio.clamp(0.2, 0.8)
}
