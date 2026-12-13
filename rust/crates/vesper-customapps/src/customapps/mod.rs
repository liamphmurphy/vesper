//! Custom Apps: manifests, bundling, microVM and Nix runtimes, per-app SQLite,
//! media relays, home feeds and the lifecycle service.

pub mod bundler;
pub mod bundler_vm;
pub mod hls_relay;
pub mod home_feed;
pub mod manifest;
pub mod mcp_worker;
pub mod media;
pub mod media_relay;
pub mod nix;
pub mod nix_profile;
pub mod rpc_broker;
pub mod service;
pub mod sqlite;
pub mod sqlite_guard;
pub mod starters;
pub mod vm;

pub use bundler::{AppBundler, DefaultBundler, builtin_packages, bundle, bundle_mcp_server};
pub use bundler_vm::{BundleUiOptions, bundle_ui, needs_vm_build};
pub use hls_relay::{HlsRelay, HlsRelaySpec, HlsStream, HlsToolCaller, hls_play_url};
pub use home_feed::{HomeFeedAction, HomeFeedCard, HomeFeedItem};
pub use manifest::{
    ApprovalRequiredError, Capabilities, FileEdit, HomeFeedSpec, MAX_SQLITE_BYTES,
    MAX_STORED_VERSIONS, Manifest, McpToolSpec, MountRequest, Mounts, NavItem, TOOL_SCOPE_APP_ONLY,
    TOOL_SCOPE_CHATS, apply_edits, default_capabilities, mode_for, normalize_capabilities,
    normalize_dependencies, normalize_files, normalize_home_feed_spec, normalize_manifest,
    normalize_mounts, valid_capability_key, valid_slug,
};
pub use mcp_worker::{
    ExtractMcpToolsOptions, McpCallContext, OutboundHttpRequest, OutboundHttpResponse,
    UserSecretsProvider, call_mcp_tool, check_worker_capability, dispatch_worker_rpc,
    extract_mcp_tools, extract_mcp_tools_with_options,
};
pub use media::{Media, MediaBlobs, MediaItem, media_play_url};
pub use media_relay::{MediaRangeOpener, RelayedMedia};
pub use nix::{Nix, NixFile, NixJob, NixStartInput};
pub use nix_profile::{NixProfileStatus, nix_profile_hash, partition_nix_packages};
pub use rpc_broker::{AppRpcBroker, AppRpcError, AppRpcHandler, AppRpcResponse, RpcTokenRevoker};
pub use service::{
    AppDetail, AppSummary, CreateInput, McpServerApp, Service, UpdateInput, Version,
    VersionSummary, downgrade_privileged_capabilities,
};
pub use sqlite::{
    MAX_BATCH_STATEMENTS, MAX_SQL_ROWS, SchemaObject, SqlBatchResult, SqlResult, SqlStatement,
    SqliteCache, classify_sql, classify_sql_batch, exec_sqlite_bytes, schema_summary_bytes,
};
pub use sqlite_guard::{
    HardenedSqliteOptions, harden_connection, is_safe_authorizer_pragma, open_hardened_sqlite,
    open_hardened_sqlite_in_memory,
};
pub use starters::{Starter, starter_for};
pub use vm::{VmAppSpec, VmBackend, VmExecRequest, VmFileWrite, VmProcess, VmState, VmStatus};
