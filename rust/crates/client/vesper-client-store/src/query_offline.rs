//! Portable SQLite-backed `QuerySnapshotCache`, `QueryCachePolicy`, `QueryStore`
//! invalidation/generation coordinator, and `OfflineActionQueue` (`Step 3`).
//!
//! All UniFFI exports use `Qs*`/`qs_*` (QueryStore & QuerySnapshotCache) or
//! `Oq*`/`oq_*` (OfflineActionQueue) prefixes so there are zero symbol collisions
//! with `VesperCore` Swift models.

pub mod offline_queue;
pub mod policy;
pub mod query_store;
pub mod snapshot_cache;

pub use offline_queue::{
    OQ_LOCAL_ID_PREFIX, OqActionCategory, OqActionKind, OqActionRecord, OqActionStatus,
    OqFlushDecision, OqOfflineQueue, OqQueueError, OqReplayRequest, oq_action_kind_label,
    oq_action_summary, oq_action_system_image, oq_build_replay_request,
    oq_classify_http_flush_error, oq_extract_created_id, oq_is_local_id,
    oq_should_queue_http_status,
};
pub use policy::{
    QS_MAX_ENTRY_BYTES, QsSanitizeResult, qs_is_cacheable, qs_max_entry_bytes, qs_sanitize_payload,
};
pub use query_store::{
    QsFetchCompletion, QsInvalidation, QsInvalidationEffect, QsQueryCoordinator, QsQueryKey,
    QsScopedEntity, QsSessionReset, qs_invalidation_matches, qs_matches_prefix, qs_normalize_key,
    qs_split_path,
};
pub use snapshot_cache::{QsCacheError, QsCachedSnapshot, QsSnapshotCache};
