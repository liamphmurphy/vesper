//! Zero-DB Plane 2 compute runner execution & outbound WebSocket Node Link client.

pub mod blobs;
pub mod credentials;
pub mod enroll;
pub mod error;
pub mod executor;
pub mod link;

#[cfg(test)]
mod tests;

pub const CRATE_NAME: &str = "vesper-node";

pub use blobs::{NodeCasBlobClient, NodeCasBlobConfig, UploadedCasBlob, normalize_sha256_hex};
pub use credentials::{ZeroizingCredentialGuard, zeroize_bundle, zeroize_string};
pub use enroll::{
    EnrollNodeRequest, EnrolledNodeCredentials, NODE_KEY_FILENAME, NODE_METADATA_FILENAME,
    NodeDrainStatus, PersistedNodeMetadata, default_node_backends, detect_hostname, enroll_node,
    load_node_credentials, request_node_drain, validate_node_token, wait_for_node_drained,
};
pub use error::NodeError;
pub use link::{
    BoxTurnFuture, NodeLinkClient, NodeLinkConfig, ProcessTurnExecutor, ProcessTurnExecutorConfig,
    TurnExecutionContext, TurnExecutor, TurnSettlement, build_node_ws_url,
    decode_tunnel_binary_frame, encode_tunnel_binary_frame, is_loopback_target_host,
};
