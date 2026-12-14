//! Zero-DB Plane 2 compute runner execution & outbound WebSocket Node Link client.

pub mod blobs;
pub mod contained;
pub mod credentials;
pub mod enroll;
pub mod error;
pub mod executor;
pub mod git;
pub mod inference;
pub mod jobs;
pub mod link;
mod redact;
mod safe_fs;
mod sandbox;
pub mod timing;
pub mod turn_common;

#[cfg(test)]
mod tests;

pub const CRATE_NAME: &str = "vesper-node";

pub use blobs::{NodeCasBlobClient, NodeCasBlobConfig, UploadedCasBlob, normalize_sha256_hex};
pub use credentials::{
    ZeroizingCredentialGuard, sweep_stale_turn_scratch, zeroize_bundle, zeroize_string,
};
pub use enroll::{
    EnrollNodeRequest, EnrolledNodeCredentials, NODE_KEY_FILENAME, NODE_METADATA_FILENAME,
    NodeDrainStatus, PersistedNodeMetadata, default_node_backends, detect_hostname, enroll_node,
    load_node_credentials, request_node_drain, validate_node_token, wait_for_node_drained,
};
pub use error::NodeError;
pub use executor::{ContextTracker, NodeSandboxMode, SubagentJobPayload, stored_run_event};
pub use git::{
    DEFAULT_GIT_AUTHOR_EMAIL, DEFAULT_GIT_AUTHOR_NAME, IsolatedSubagentWorktree,
    ShadowCheckpointOutcome, SubagentWorktreeMergeOutcome, capture_and_push_shadow_checkpoint,
    prepare_repo_checkouts, resolve_repo_target_dir,
};
pub use jobs::{
    BoxNodeFuture, NodeConfigHandler, NodeJobContext, NodeJobHandler, NodeJobRegistry,
    WorkloadHandler, WorkloadStatusOutcome,
};
pub use link::{
    BoxTurnFuture, NodeLinkClient, NodeLinkConfig, ProcessTurnExecutor, ProcessTurnExecutorConfig,
    TurnExecutionContext, TurnExecutor, TurnSettlement, WorkloadEntry, WorkloadRegistry,
    build_node_ws_url, decode_tunnel_binary_frame, detect_host_power_state,
    encode_tunnel_binary_frame, is_loopback_target_host,
};
pub use timing::TurnTimer;
pub use turn_common::{
    GitAuthor, HarnessOutputPump, TurnRedactor, add_invocation_files, harness_usage,
    main_turn_resolved, map_harness_event, merge_exclude_lists, settled_session_id, steered_event,
    transcript_key, turn_workspace_files, upload_transcript,
};
