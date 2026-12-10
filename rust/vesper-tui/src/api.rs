//! Re-exports the shared typed Vesper API client from `vesper-app-core`.
//!
//! Keeps `TuiApi` as a compatibility alias so `vesper-tui` and future Rust
//! desktop shells share a single wire DTO and endpoint implementation.

pub use vesper_app_core::api::{
    ChatMessageItem, ChatSummary, HARNESS_CHOICES, InboxItemSummary, KnowledgePageSummary,
    PersonaSummary, PushRequestSummary, RepositorySummary, SpaceSummary, VesperApi,
};

pub type TuiApi = VesperApi;
