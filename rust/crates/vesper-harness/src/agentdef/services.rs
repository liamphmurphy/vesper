use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use super::{NAME_RE, ValidationError, invalid, re};
use crate::gocompat::{go_quote, null_default};

/// A container a run's turns can reach by `name`, such as the database a
/// repository's tests need. The runner starts it next to each turn on a
/// network of that turn's own, sandboxed like the turn, and removes it when
/// the turn ends: nothing persists between turns.
///
/// Services are declared on a project by a person and frozen into the run's
/// resolved definition at dispatch, so an agent can't change what it gets.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Service {
    /// The hostname turns use; lowercase letters, digits, - or _.
    #[serde(default, deserialize_with = "null_default")]
    pub name: String,
    /// Pulled if missing.
    #[serde(default, deserialize_with = "null_default")]
    pub image: String,
    /// Replaces the image's default command.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_default"
    )]
    pub command: Vec<String>,
    /// Runs the container as this user; empty keeps the image's.
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        deserialize_with = "null_default"
    )]
    pub user: String,
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        deserialize_with = "null_default"
    )]
    pub env: BTreeMap<String, String>,
    /// Writable scratch directories (data directories, sockets).
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_default"
    )]
    pub tmpfs: Vec<String>,
    /// A Docker healthcheck test, e.g. ["CMD", "pg_isready"]. Turns start
    /// once it passes; without one, once the container runs.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "null_default"
    )]
    pub healthcheck: Vec<String>,
    /// Environment variables set in each turn, typically how to reach the
    /// service.
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        deserialize_with = "null_default"
    )]
    pub expose: BTreeMap<String, String>,
}

/// Bounds how many services a run starts next to each turn.
pub const MAX_SERVICES: usize = 5;

static ENV_NAME_RE: LazyLock<Regex> = LazyLock::new(|| re(r"^[A-Za-z_][A-Za-z0-9_]*$"));
static IMAGE_RE: LazyLock<Regex> = LazyLock::new(|| re(r"^[A-Za-z0-9][A-Za-z0-9._/:@-]*$"));

/// Variables the runner sets for every turn; a service can't replace the
/// turn's token or run identity.
const RESERVED_ENV_PREFIXES: [&str; 11] = [
    "VESPER_",
    "LAZYAGENTS_",
    "ANTHROPIC_",
    "OPENAI_",
    "CLAUDE_",
    "CODEX_",
    "GEMINI_",
    "AGY_",
    "GH_",
    "GITHUB_",
    "GIT_",
];

/// Whether `p` is a clean absolute path (unchanged by lexical cleaning): no empty, `.` or `..`
/// elements and no trailing slash.
fn is_clean_abs(p: &str) -> bool {
    let Some(rest) = p.strip_prefix('/') else {
        return false;
    };
    !rest.is_empty()
        && rest
            .split('/')
            .all(|e| !e.is_empty() && e != "." && e != "..")
}

pub(crate) fn validate_services_field(
    field: &str,
    services: &mut [Service],
) -> Result<(), ValidationError> {
    if services.len() > MAX_SERVICES {
        return Err(invalid(field, format!("at most {MAX_SERVICES} services")));
    }
    let mut seen = BTreeSet::new();
    let mut exposed: BTreeMap<String, String> = BTreeMap::new();
    for s in services.iter_mut() {
        s.name = s.name.trim().to_string();
        s.image = s.image.trim().to_string();
        s.user = s.user.trim().to_string();
        let name = go_quote(&s.name);
        if !NAME_RE.is_match(&s.name) {
            return Err(invalid(
                field,
                format!("service name {name} must be lowercase letters, digits, - or _"),
            ));
        }
        if !seen.insert(s.name.clone()) {
            return Err(invalid(field, format!("duplicate service {name}")));
        }
        if !IMAGE_RE.is_match(&s.image) {
            return Err(invalid(
                field,
                format!("service {name} needs an image like postgres:17-alpine"),
            ));
        }
        if let Some(k) = s.env.keys().find(|k| !ENV_NAME_RE.is_match(k)) {
            return Err(invalid(
                field,
                format!(
                    "service {name}: {} isn't an environment variable name",
                    go_quote(k)
                ),
            ));
        }
        if let Some(p) = s.tmpfs.iter().find(|p| !is_clean_abs(p)) {
            return Err(invalid(
                field,
                format!(
                    "service {name}: tmpfs {} must be an absolute directory",
                    go_quote(p)
                ),
            ));
        }
        for k in s.expose.keys() {
            if !ENV_NAME_RE.is_match(k) {
                return Err(invalid(
                    field,
                    format!(
                        "service {name}: {} isn't an environment variable name",
                        go_quote(k)
                    ),
                ));
            }
            let upper = k.to_uppercase();
            if RESERVED_ENV_PREFIXES.iter().any(|p| upper.starts_with(p)) {
                return Err(invalid(
                    field,
                    format!("service {name}: {k} is reserved for the runner"),
                ));
            }
            if let Some(other) = exposed.get(k) {
                return Err(invalid(
                    field,
                    format!("services {} and {name} both set {k}", go_quote(other)),
                ));
            }
            exposed.insert(k.clone(), s.name.clone());
        }
    }
    Ok(())
}

/// Checks services declared outside a project override, such as a
/// repository's learned test environment, by the same rules.
pub fn validate_services(services: &mut [Service]) -> Result<(), ValidationError> {
    validate_services_field("services", services)
}
