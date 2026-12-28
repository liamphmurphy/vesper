//! Zero-DB Plane 2 compute runner execution & outbound WebSocket Node Link client.

pub mod blobs;
pub mod classifier;
pub mod contained;
pub mod credentials;
pub mod enroll;
pub mod error;
pub mod executor;
pub mod git;
pub mod helm;
pub mod host_facts;
pub mod images;
pub mod infer_scan;
pub mod instant;
pub mod jobs;
pub mod k8s_snapshot;
pub mod link;
pub mod plan_guard;
mod redact;
mod safe_fs;
mod sandbox;
pub mod timing;
pub mod turn_code;
pub mod turn_common;
pub mod workspace_cleanup;

#[cfg(test)]
mod tests;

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
pub use executor::{
    ContextTracker, MAX_GATE_CHECK_OUTPUT_BYTES, NodeSandboxMode, PrGateCheckSpec,
    PrGateJobPayload, PushStageJobPayload, SubagentJobPayload, deferred_gate_receipt,
    gate_check_deferral, not_applicable_gate_receipt, parse_checks_from_gates_yaml,
    parse_checks_from_gates_yaml_filtered, stored_run_event,
};
pub use git::{
    DEFAULT_GIT_AUTHOR_EMAIL, DEFAULT_GIT_AUTHOR_NAME, IsolatedSubagentWorktree,
    ShadowCheckpointOutcome, SubagentWorktreeMergeOutcome, capture_and_push_shadow_checkpoint,
    prepare_repo_checkouts, resolve_repo_target_dir,
};
pub use host_facts::{collect_host_resources, detect_node_sandbox_kind};
pub use jobs::{
    BoxNodeFuture, NodeConfigHandler, NodeJobContext, NodeJobHandler, NodeJobRegistry,
    ProcessReadWorkspaceFileHandler, WorkloadHandler, WorkloadStatusOutcome,
};
pub use k8s_snapshot::{
    KubectlSnapshotConfig, KubectlSnapshotHandler, RUNNER_KUBECTL_BIN_ENV,
    discover_kubeconfig_contexts, reduce_kubectl_list,
};
pub use link::{
    BoxTurnFuture, NodeLinkClient, NodeLinkConfig, ProcessTurnExecutor, ProcessTurnExecutorConfig,
    TurnExecutionContext, TurnExecutor, TurnSettlement, WorkloadEntry, WorkloadRegistry,
    build_node_ws_url, decode_tunnel_binary_frame, detect_host_power_state,
    encode_tunnel_binary_frame, is_loopback_target_host,
};
pub use timing::TurnTimer;
pub use turn_common::{
    GitAuthor, HarnessOutputPump, TurnRedactor, harness_usage, map_harness_event,
    settled_session_id, steered_event, transcript_key, upload_transcript,
};
pub use workspace_cleanup::{
    ProcessStoragePruneHandler, ProcessWorkspaceCleanupHandler, ProcessWorkspaceReleaseHandler,
    RunWorkspaceLocks, RunWorkspaceRemoval, RunWorkspaceUse, unsaved_work,
};
