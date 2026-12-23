//! Card & callout rich-block parsers: `choices`, `recommend`, `workflow-run`, `space-move`,
//! `research-plan`,
//! `gallery`, `product`, callout headers / blockquote stripping, and GFM checklist task lines.
//!
//! Mirrors the Swift adapters in `ChatCardsLogic.swift`, `ChatMediaCardsLogic.swift`, and
//! `ChatCalloutAndChecklistLogic.swift`.

mod callout_checklist;
mod choices;
mod editorial;
pub use editorial::RbGalleryLayout;
mod fence;
mod media;
mod recommend;
mod research_plan;
mod space_move;
mod workflow_run;

pub use callout_checklist::{
    RbCalloutHeader, RbCalloutKind, RbChecklistTaskLine, parse_rb_callout_header,
    parse_rb_checklist_task_line, rb_strip_blockquote_prefix,
};
pub use choices::{RbChoicesCard, RbChoicesOption, parse_rb_choices};
pub use media::{
    RbGalleryItem, RbGallerySpec, RbProductItem, RbProductSpec, parse_rb_gallery, parse_rb_product,
};
pub use recommend::{RbRecommendCard, RbVideoMoment, parse_rb_recommend, video_moment};
pub use research_plan::{
    RbResearchPlanCard, RbResearchPlanLength, RbResearchPlanQuestion, RbResearchPlanTone,
    parse_rb_research_plan,
};
pub use space_move::{RbSpaceMoveCard, parse_rb_space_move};
pub use workflow_run::{RbWorkflowRunCard, parse_rb_workflow_run};
