//! Shared async/reactive client runtime for multi-platform Rust shells
//! (`vesper-tui`, future Linux GUI, and headless tools).
//!
//! Bridges `vesper-transport` (HTTP/SSE/WS) with `vesper-client`'s pure-sync
//! engines (`QsQueryCoordinator`, `QsSnapshotCache`, `OqOfflineQueue`,
//! `CsStreamStore`, `TaTurnActivity`, and `se_live_update_invalidation`).

pub mod api;
pub mod chat;
pub mod error;
pub mod offline;
pub mod query;
pub mod runtime;

pub use api::{
    ChatMessageItem, ChatSummary, HARNESS_CHOICES, InboxItemSummary, KnowledgePageSummary,
    PersonaSummary, PushRequestSummary, RepositorySummary, SpaceSummary, VesperApi,
};
pub use chat::{LiveChatController, LiveChatSnapshot, RuntimeConnectionState};
pub use error::{AppCoreError, Result};
pub use offline::{FlushReport, OfflineMutationOutcome, OfflineQueueWorker};
pub use query::{QueryEngine, QueryFetchResult, QueryInvalidationNotice};
pub use runtime::{AppRuntimeConfig, VesperAppRuntime};
pub use vesper_proto::subject::{Subject, markdown_photos};
