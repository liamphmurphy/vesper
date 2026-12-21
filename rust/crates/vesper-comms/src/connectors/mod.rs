//! Connectors plus the managed MCP plugin runtime.

pub mod bundle;
#[allow(clippy::module_inception)]
pub mod connectors;
pub mod desktop_bridge;
pub mod oauth;
pub mod presets;
pub mod stdio;

pub use bundle::{compute_bundle_sha256, diff_bundle_files, materialize_bundle};
pub use connectors::{
    AUTH_NONE, AUTH_OAUTH, AUTH_TOKEN, ApproveProposalInput, CallToolResult, ConnectorLogs,
    CreateInput, HttpRequest, HttpResponse, HttpTransport, KIND_DESKTOP_STDIO, KIND_REMOTE_HTTP,
    KIND_SERVER_STDIO, LaunchSpec, POLICY_ALLOW, POLICY_ASK, POLICY_OFF, PROPOSAL_INSTALL,
    PROPOSAL_UPDATE, Probe, ProbeSpecInput, ReqwestTransport, SOURCE_CUSTOM_APP,
    SOURCE_LOCAL_BINARY, SOURCE_NIX_FLAKE, SOURCE_NPX_UVX, SOURCE_SCRIPTED_BUNDLE,
    STATUS_CONNECTED, STATUS_NEEDS_LOGIN, STATUS_OFFLINE, Service, Tool, interpolate_vars,
    parse_launch_spec, slug, tools, validate_launch_spec, validate_url,
};
pub use desktop_bridge::{
    ConnectedHostInfo, DesktopClientFrame, DesktopPluginBridge, DesktopPluginState,
    DesktopServerFrame,
};
pub use oauth::{CALLBACK_PATH, OAuthConfigInfo, oauth_config};
pub use presets::{
    AUTH_MODE_CUSTOM_OAUTH, AUTH_MODE_DCR, AUTH_MODE_TOKEN, Preset, SuggestedWisp,
    normalize_scopes, preset_for_id, preset_for_url, presets,
};
pub use stdio::{LogLine, ProcessRuntimeStatus, StdioSupervisor};
