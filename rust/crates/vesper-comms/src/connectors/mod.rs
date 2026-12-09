//! Port of `server/internal/connectors`.

#[allow(clippy::module_inception)]
pub mod connectors;
pub mod oauth;
pub mod presets;

pub use connectors::{
    AUTH_NONE, AUTH_OAUTH, AUTH_TOKEN, CallToolResult, CreateInput, HttpRequest, HttpResponse,
    HttpTransport, POLICY_ALLOW, POLICY_ASK, POLICY_OFF, Probe, ReqwestTransport, STATUS_CONNECTED,
    STATUS_NEEDS_LOGIN, STATUS_OFFLINE, Service, Tool, slug, tools, validate_url,
};
pub use oauth::{CALLBACK_PATH, OAuthConfigInfo, oauth_config};
pub use presets::{Preset, normalize_scopes, preset_for_url, presets};
