//! Built-in suggested MCP connector presets, ported from `server/internal/connectors/presets.go`.

use std::collections::HashSet;

use super::{AUTH_OAUTH, AUTH_TOKEN};

/// Describes a suggested MCP connector with known defaults and setup guidance.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Preset {
    pub id: String,
    pub name: String,
    pub url: String,
    pub auth_kind: String,
    pub description: String,
    pub setup_hint: String,
    pub oauth_client_required: bool,
    pub default_scopes: Vec<String>,
}

fn built_in_presets() -> Vec<Preset> {
    vec![
        Preset {
            id: "google-drive".to_string(),
            name: "Google Drive".to_string(),
            url: "https://drivemcp.googleapis.com/mcp/v1".to_string(),
            auth_kind: AUTH_OAUTH.to_string(),
            description: "Search, read and create files in Google Drive.".to_string(),
            setup_hint: "Enable the Google Drive API and Drive MCP API in Google Cloud, then create an OAuth 2.0 Web Client with this callback URL and \"Use this client for an AI-powered agent\" enabled.".to_string(),
            oauth_client_required: true,
            default_scopes: vec![
                "https://www.googleapis.com/auth/drive.readonly".to_string(),
                "https://www.googleapis.com/auth/drive.file".to_string(),
            ],
        },
        Preset {
            id: "github".to_string(),
            name: "GitHub".to_string(),
            url: "https://api.githubcopilot.com/mcp/".to_string(),
            auth_kind: AUTH_TOKEN.to_string(),
            description: "Repositories, pull requests, issues and code search.".to_string(),
            setup_hint: "Create a fine-grained personal access token in GitHub Developer settings.".to_string(),
            oauth_client_required: false,
            default_scopes: Vec::new(),
        },
        Preset {
            id: "notion".to_string(),
            name: "Notion".to_string(),
            url: "https://mcp.notion.com/mcp".to_string(),
            auth_kind: AUTH_OAUTH.to_string(),
            description: "Search and update Notion pages and databases.".to_string(),
            setup_hint: String::new(),
            oauth_client_required: false,
            default_scopes: Vec::new(),
        },
    ]
}

/// Returns the built-in suggested MCP connectors in display order.
pub fn presets() -> Vec<Preset> {
    built_in_presets()
}

fn normalize_preset_url(raw: &str) -> String {
    raw.trim()
        .to_ascii_lowercase()
        .trim_end_matches('/')
        .to_string()
}

/// Returns the preset whose server URL matches `raw_url`, if any.
pub fn preset_for_url(raw_url: &str) -> Option<Preset> {
    let want = normalize_preset_url(raw_url);
    if want.is_empty() {
        return None;
    }
    built_in_presets()
        .into_iter()
        .find(|p| normalize_preset_url(&p.url) == want)
}

/// Splits whitespace- or comma-separated scopes and deduplicates them in order.
pub fn normalize_scopes<S: AsRef<str>>(input: &[S]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in input {
        for part in item
            .as_ref()
            .split(|c: char| c == ',' || c.is_whitespace())
        {
            if part.is_empty() {
                continue;
            }
            if seen.insert(part.to_string()) {
                out.push(part.to_string());
            }
        }
    }
    out
}
