//! Comparison and timeline rich blocks: `diff`, `compare`, `timeline`/`waterfall`, `tree`, and
//! `compare-images`, backing `ChatDiffAndCompareLogic.swift` and
//! `ChatTimelineTreeImageLogic.swift`.

mod compare;
mod compare_images;
mod diff;
mod json;
mod timeline;
mod tree;

pub use compare::{RbCompareCriterion, RbCompareMatrixOption, RbCompareSpec, parse_rb_compare};
pub use compare_images::{RbCompareImagesRef, RbCompareImagesSpec, parse_rb_compare_images};
pub use diff::{
    RbDiffChunk, RbDiffLine, RbDiffLineKind, RbDiffMode, RbDiffSidePair, RbDiffSpec,
    RbDiffWordSpan, parse_rb_diff, rb_diff_collapsed_chunks, rb_diff_side_by_side_pairs,
};
pub use timeline::{RbTimelineAxisMode, RbTimelineItem, RbTimelineSpec, parse_rb_timeline};
pub use tree::{RbTreeNode, RbTreeSpec, parse_rb_tree};
