//! The catalog of harnesses and models
//! a chat can use, how each harness's models are discovered (provider API,
//! the harness CLI, or a runner for plan logins), validation of a chat's
//! harness/model/effort selection, automatic effort and model routing, and
//! subagent model resolution. It sits below the HTTP layer and the run
//! engine and depends on neither.

mod auto;
mod catalog;
mod discovery;
mod local;
mod logins;
mod planlistings;
pub mod store;
mod subagent;
#[doc(hidden)]
pub mod subscription;

#[cfg(test)]
mod db_tests;
#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};
use vesper_harness::agentdef::{
    EFFORTS, HARNESS_ANTIGRAVITY, HARNESS_CLAUDE_CODE, HARNESS_CODEX, HARNESS_LOCAL,
};
use vesper_harness::gocompat::null_default;

pub use auto::{MODEL_AUTO, auto_effort, auto_level, auto_model, mentions_code};
pub use catalog::{
    Catalog, DiscoverFn, EFFORT_DEFAULT, LocalModelsFn, PlanModelsFn, PlanQuery, SecretReader,
    Selection, local_catalog_to_models, local_models_from_pool, local_models_refresh_from_pool,
};
pub use discovery::discover;
pub use local::{discover_local, discovery_argv, list_over_stdio, parse_agy_models};
pub use logins::{login_refreshed, login_refusal, save_refreshed_login};
pub use planlistings::{DEFAULT_LISTING_TTL, QueuedListings};
pub use subagent::{
    SubagentModelResult, SubagentTierModels, SubagentTierRules, TierRulesError,
    decode_subagent_tier_rules, normalize_subagent_tier_rules, resolve_subagent_from_models,
};
pub use subscription::{
    AntigravityAuth, ClaudeAiOauth, ClaudeAuth, CodexAuth, CodexTokens,
    MAX_ANTIGRAVITY_BUNDLE_BYTES, MAX_ANTIGRAVITY_LOGIN_FILE_BYTES, RefreshRefusal,
    antigravity_auth_expires_at, antigravity_auth_refreshed, claude_auth_refreshed,
    claude_oauth_token, claude_plan_login, clean_antigravity_rel_path, codex_auth_expires_at,
    codex_auth_refreshed, encode_antigravity_auth_bundle, parse_antigravity_auth,
    parse_claude_auth, parse_codex_auth,
};

/// Secret name for Claude OAuth/API credentials.
pub const SECRET_CLAUDE_AUTH: &str = "harness:anthropic";
/// Secret name for Codex OAuth/API credentials.
pub const SECRET_CODEX_AUTH: &str = "harness:openai";

/// The API-key secret each harness authenticates with headless; the runner injects the same
/// secrets. Antigravity's is a native login bundle from `agy acp --login`. Empty for other
/// harnesses.
pub fn key_secret(harness: &str) -> &'static str {
    match harness {
        HARNESS_CLAUDE_CODE => SECRET_CLAUDE_AUTH,
        HARNESS_CODEX => SECRET_CODEX_AUTH,
        HARNESS_ANTIGRAVITY => "harness:google",
        _ => "",
    }
}

/// A harness's display name.
pub(crate) fn label(harness: &str) -> &'static str {
    match harness {
        HARNESS_CLAUDE_CODE => "Claude Code",
        HARNESS_CODEX => "Codex",
        HARNESS_ANTIGRAVITY => "Antigravity",
        HARNESS_LOCAL => "Local",
        _ => "",
    }
}

/// The cloud/CLI harnesses a chat can use, in picker order. Configured
/// local providers are appended as `local` when present.
pub(crate) const CHAT_HARNESSES: [&str; 3] =
    [HARNESS_CLAUDE_CODE, HARNESS_CODEX, HARNESS_ANTIGRAVITY];

/// What Claude Code and Codex models offer when discovery can't say
/// (provider APIs don't report effort levels; the CLIs do). Antigravity's
/// come from `agy models` directly.
pub(crate) fn fallback_efforts(harness: &str) -> Vec<String> {
    match harness {
        HARNESS_CLAUDE_CODE | HARNESS_CODEX => EFFORTS.iter().map(|e| e.to_string()).collect(),
        _ => Vec::new(),
    }
}

/// The levels Vesper can pass to a harness, in `EFFORTS` order. Others,
/// such as Codex's "ultra" (which delegates automatically and so doesn't fit
/// a chat), are dropped.
pub(crate) fn known_efforts<S: AsRef<str>>(levels: &[S]) -> Vec<String> {
    EFFORTS
        .iter()
        .filter(|e| levels.iter().any(|l| l.as_ref() == **e))
        .map(|e| e.to_string())
        .collect()
}

/// A model a harness offers.
///
/// Its JSON (the `harness_model_listings.models` column, written by the
/// runner) uses untagged field names; keys are read case-insensitively,
/// so the lower-case spellings are accepted too.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Model {
    #[serde(
        rename = "ID",
        alias = "id",
        default,
        deserialize_with = "null_default"
    )]
    pub id: String,
    #[serde(
        rename = "Label",
        alias = "label",
        default,
        deserialize_with = "null_default"
    )]
    pub label: String,
    #[serde(
        rename = "Default",
        alias = "default",
        default,
        deserialize_with = "null_default"
    )]
    pub default: bool,
    /// The reasoning efforts the model offers, in `EFFORTS` order; empty
    /// when it has no effort control.
    #[serde(
        rename = "Efforts",
        alias = "efforts",
        default,
        deserialize_with = "null_default"
    )]
    pub efforts: Vec<String>,
    /// The model's own default effort, when the harness reports one.
    #[serde(
        rename = "DefaultEffort",
        alias = "defaultEffort",
        alias = "defaulteffort",
        default,
        deserialize_with = "null_default"
    )]
    pub default_effort: String,
}

/// One harness in the picker. Unavailable harnesses have no models and a
/// public-safe reason; `checking` means a runner hasn't answered yet.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Harness {
    pub harness: String,
    pub label: String,
    pub available: bool,
    pub checking: bool,
    pub unavailable_reason: String,
    pub models: Vec<Model>,
}

/// Shown while no runner has answered a plan login's listing yet.
pub const STILL_CHECKING_MESSAGE: &str = "Vesper is still checking which models your plan offers. Try again in a moment, and check that the runner is running.";

/// Stands in for a database failure, which the person can't act on.
pub(crate) const LISTING_UNAVAILABLE_MESSAGE: &str =
    "Vesper couldn't check which models your plan offers.";

/// Why model discovery failed. Messages may reach the person, so they are
/// fixed, public-safe text, never provider or CLI output.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DiscoverError {
    /// No runner has listed a plan login's models yet.
    #[error("{}", STILL_CHECKING_MESSAGE)]
    StillChecking,
    #[error("{0}")]
    Message(String),
}

impl DiscoverError {
    pub(crate) fn msg(m: impl Into<String>) -> Self {
        Self::Message(m.into())
    }
}
