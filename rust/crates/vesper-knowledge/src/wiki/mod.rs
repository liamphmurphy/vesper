//! Port of `server/internal/wiki`: the team wiki and agent memory. Notes
//! (artifacts of type `note` addressed by path), saving and renaming them,
//! agent write permissions and suggestions, backlinks, the link graph,
//! knowledge search and the memory a run starts with; vault import/export,
//! assets, folder sync and bases.
//!
//! One Rust file per Go file. Go's `*store.Queries` becomes
//! `&mut PgConnection`; the viewer comes from [`vesper_core::pageview`].

pub mod adrs;
pub mod assets;
pub mod backlinks;
pub mod bases;
pub mod canvas_move;
pub mod capture;
pub mod embeds;
pub mod folder_sync;
pub mod folders;
pub mod graph;
pub mod librarian;
pub mod memory;
pub mod notes;
pub mod pages;
pub mod patterns;
pub mod persona_actions;
pub(crate) mod queries;
pub mod reviews;
pub mod service;
pub mod vault;
pub mod vault_conflicts;
pub mod vault_jobs;
pub mod vault_plan;

#[cfg(test)]
mod page_tests;
#[cfg(test)]
mod properties_tests;
#[cfg(test)]
mod sheet_tests;
#[cfg(test)]
pub(crate) mod test_support;
#[cfg(test)]
mod wiki_tests;

pub use service::{PageSavedEvent, PageSavedHook, Service};

pub use bases::{
    BASE_VIEW_BOARD, BASE_VIEW_GALLERY, BASE_VIEW_TABLE, BaseBoardGroup, BaseColumn, BaseFilter,
    BaseInput, BasePropertyUpdate, BaseQueryResult, BaseRow, BaseSort, BaseSpec, KnowledgeBase,
    bulk_update_base_properties_as_user, evaluate_base, parse_base_spec,
};
pub use folder_sync::{
    CONFLICT_POLICY_KEEP_BOTH, CONFLICT_POLICY_LOCAL_WINS, CONFLICT_POLICY_VESPER_WINS,
    FolderSyncConflictView, FolderSyncCreateInput, FolderSyncReport, FolderSyncService,
    FolderSyncUpdateInput, FolderSyncView, SYNC_DIRECTION_BIDIRECTIONAL, SYNC_DIRECTION_PULL_ONLY,
    SYNC_DIRECTION_PUSH_ONLY,
};
pub use notes::{MODE_APPEND, MODE_CREATE, MODE_REPLACE, Save, SaveResult};
pub use pages::{open_page, open_page_for_review};
pub use vault::{ImportResult, export, split_frontmatter};
pub use vault_jobs::vault_upload_limit;
pub use vault_plan::{MAX_VAULT_UPLOAD, VaultEntry, VaultPlan, plan_vault};
