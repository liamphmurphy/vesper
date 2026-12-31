//! Built-in suggested MCP connector presets.

use std::collections::HashSet;

use super::{AUTH_OAUTH, AUTH_TOKEN};

/// Auth flow classification shown in Settings and chat proposal cards.
pub const AUTH_MODE_DCR: &str = "dcr";
pub const AUTH_MODE_TOKEN: &str = "token";
pub const AUTH_MODE_CUSTOM_OAUTH: &str = "custom_oauth";

/// Suggested background task paired with an official connector template.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SuggestedTask {
    pub title: String,
    pub schedule: String,
    pub prompt: String,
}

/// Describes a suggested MCP connector with known defaults and setup guidance.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Preset {
    pub id: String,
    pub name: String,
    pub url: String,
    pub auth_kind: String,
    pub auth_mode: String,
    pub category: String,
    pub description: String,
    pub setup_hint: String,
    pub docs_url: String,
    pub alt_readonly_url: String,
    pub oauth_client_required: bool,
    pub default_scopes: Vec<String>,
    pub suggested_task: Option<SuggestedTask>,
}

fn task(title: &str, schedule: &str, prompt: &str) -> Option<SuggestedTask> {
    Some(SuggestedTask {
        title: title.to_string(),
        schedule: schedule.to_string(),
        prompt: prompt.to_string(),
    })
}

fn built_in_presets() -> Vec<Preset> {
    vec![
        Preset {
            id: "github".to_string(),
            name: "GitHub".to_string(),
            url: "https://api.githubcopilot.com/mcp/".to_string(),
            auth_kind: AUTH_TOKEN.to_string(),
            auth_mode: AUTH_MODE_TOKEN.to_string(),
            category: "dev".to_string(),
            description: "Repositories, PRs, CI failures, issues, and code search.".to_string(),
            setup_hint: "Create a fine-grained personal access token in GitHub Developer settings."
                .to_string(),
            docs_url: "https://docs.github.com/en/copilot/how-tos/provide-context/use-the-github-mcp-server".to_string(),
            alt_readonly_url: String::new(),
            oauth_client_required: false,
            default_scopes: Vec::new(),
            suggested_task: task(
                "Watch failing PR checks on active branches",
                "Every 30 min · active PRs",
                "Check my open GitHub pull requests and notify me only when a CI check fails or a review requests changes.",
            ),
        },
        Preset {
            id: "notion".to_string(),
            name: "Notion".to_string(),
            url: "https://mcp.notion.com/mcp".to_string(),
            auth_kind: AUTH_OAUTH.to_string(),
            auth_mode: AUTH_MODE_DCR.to_string(),
            category: "docs".to_string(),
            description: "Search and update Notion docs, wikis, and databases.".to_string(),
            setup_hint: String::new(),
            docs_url: "https://developers.notion.com/docs/mcp".to_string(),
            alt_readonly_url: String::new(),
            oauth_client_required: false,
            default_scopes: Vec::new(),
            suggested_task: task(
                "Daily digest of updated project specs",
                "Weekdays 9:00 AM",
                "Summarize Notion project specs updated in the last 24 hours and highlight open questions or decisions assigned to me.",
            ),
        },
        Preset {
            id: "linear".to_string(),
            name: "Linear".to_string(),
            url: "https://mcp.linear.app/mcp".to_string(),
            auth_kind: AUTH_OAUTH.to_string(),
            auth_mode: AUTH_MODE_DCR.to_string(),
            category: "planning".to_string(),
            description: "Triage issues, inspect cycles, and draft status updates.".to_string(),
            setup_hint: String::new(),
            docs_url: "https://linear.app/docs/mcp".to_string(),
            alt_readonly_url: "https://mcp.linear.app/mcp/readonly".to_string(),
            oauth_client_required: false,
            default_scopes: Vec::new(),
            suggested_task: task(
                "Morning Linear triage",
                "Weekdays 8:30 AM",
                "Check Linear for urgent unowned bugs or blockers in the current cycle and notify me only when something needs triage.",
            ),
        },
        Preset {
            id: "atlassian".to_string(),
            name: "Atlassian".to_string(),
            url: "https://mcp.atlassian.com/v2/mcp".to_string(),
            auth_kind: AUTH_OAUTH.to_string(),
            auth_mode: AUTH_MODE_DCR.to_string(),
            category: "planning".to_string(),
            description: "Jira issues, Confluence pages, and Rovo v2 search.".to_string(),
            setup_hint: String::new(),
            docs_url: "https://support.atlassian.com/atlassian-rovo-mcp-server/docs/getting-started-with-the-atlassian-remote-mcp-server/".to_string(),
            alt_readonly_url: String::new(),
            oauth_client_required: false,
            default_scopes: Vec::new(),
            suggested_task: task(
                "Surface blockers waiting on your review",
                "Weekdays 9:00 AM",
                "Look for Jira issues or Confluence pages waiting on my review or marked blocked, and summarize only actionable items.",
            ),
        },
        Preset {
            id: "sentry".to_string(),
            name: "Sentry".to_string(),
            url: "https://mcp.sentry.dev/mcp".to_string(),
            auth_kind: AUTH_OAUTH.to_string(),
            auth_mode: AUTH_MODE_DCR.to_string(),
            category: "observability".to_string(),
            description: "Production errors, stack traces, and issue regressions.".to_string(),
            setup_hint: String::new(),
            docs_url: "https://docs.sentry.io/product/sentry-mcp/".to_string(),
            alt_readonly_url: String::new(),
            oauth_client_required: false,
            default_scopes: Vec::new(),
            suggested_task: task(
                "Prod error spikes",
                "Every 30 min",
                "Watch Sentry for new high-volume production errors or regressions since the last check. Stay quiet on low-volume noise.",
            ),
        },
        Preset {
            id: "stripe".to_string(),
            name: "Stripe".to_string(),
            url: "https://mcp.stripe.com".to_string(),
            auth_kind: AUTH_OAUTH.to_string(),
            auth_mode: AUTH_MODE_DCR.to_string(),
            category: "payments".to_string(),
            description: "Charges, failed payments, refunds, and subscription churn.".to_string(),
            setup_hint: String::new(),
            docs_url: "https://docs.stripe.com/mcp".to_string(),
            alt_readonly_url: String::new(),
            oauth_client_required: false,
            default_scopes: Vec::new(),
            suggested_task: task(
                "Flag failed charges and refund spikes",
                "Daily 8:00 AM",
                "Check Stripe for failed charges, disputes, or unusual refund volume over the last 24 hours and notify me only if action is needed.",
            ),
        },
        Preset {
            id: "supabase".to_string(),
            name: "Supabase".to_string(),
            url: "https://mcp.supabase.com/mcp".to_string(),
            auth_kind: AUTH_OAUTH.to_string(),
            auth_mode: AUTH_MODE_DCR.to_string(),
            category: "dev".to_string(),
            description: "Projects, SQL inspection, logs, and database advisors.".to_string(),
            setup_hint: String::new(),
            docs_url: "https://supabase.com/docs/guides/getting-started/mcp".to_string(),
            alt_readonly_url: String::new(),
            oauth_client_required: false,
            default_scopes: Vec::new(),
            suggested_task: task(
                "Watch database errors and advisor warnings",
                "Daily 9:00 AM",
                "Inspect Supabase logs and security/performance advisors for new high-severity issues since the previous check.",
            ),
        },
        Preset {
            id: "cloudflare".to_string(),
            name: "Cloudflare".to_string(),
            url: "https://mcp.cloudflare.com/mcp".to_string(),
            auth_kind: AUTH_TOKEN.to_string(),
            auth_mode: AUTH_MODE_TOKEN.to_string(),
            category: "dev".to_string(),
            description: "Workers, DNS, R2, and account diagnostics via API token.".to_string(),
            setup_hint: "Create a Cloudflare API token with the minimum permissions for the products you want Vesper to inspect.".to_string(),
            docs_url: "https://developers.cloudflare.com/agents/model-context-protocol/mcp-servers-for-cloudflare/".to_string(),
            alt_readonly_url: String::new(),
            oauth_client_required: false,
            default_scopes: Vec::new(),
            suggested_task: task(
                "Alert on Worker error spikes and deploy failures",
                "Every 1 h",
                "Check Cloudflare Workers and recent deployments for elevated error rates or failed rollouts and alert only on anomalies.",
            ),
        },
        Preset {
            id: "google-drive".to_string(),
            name: "Google Drive".to_string(),
            url: "https://drivemcp.googleapis.com/mcp/v1".to_string(),
            auth_kind: AUTH_OAUTH.to_string(),
            auth_mode: AUTH_MODE_CUSTOM_OAUTH.to_string(),
            category: "docs".to_string(),
            description: "Search, read and create files in Google Drive.".to_string(),
            setup_hint: "Enable the Google Drive API and Drive MCP API in Google Cloud, then create an OAuth 2.0 Web Client with this callback URL and \"Use this client for an AI-powered agent\" enabled.".to_string(),
            docs_url: "https://developers.google.com/workspace/drive/api/guides/about-sdk".to_string(),
            alt_readonly_url: String::new(),
            oauth_client_required: true,
            default_scopes: vec![
                "https://www.googleapis.com/auth/drive.readonly".to_string(),
                "https://www.googleapis.com/auth/drive.file".to_string(),
            ],
            suggested_task: None,
        },
    ]
}

/// Returns the built-in suggested MCP connectors in display order.
pub fn presets() -> Vec<Preset> {
    built_in_presets()
}

/// Returns the preset matching the given template slug (case-insensitive).
pub fn preset_for_id(raw_id: &str) -> Option<Preset> {
    let want = raw_id.trim().to_ascii_lowercase();
    if want.is_empty() {
        return None;
    }
    built_in_presets().into_iter().find(|p| p.id == want)
}

fn normalize_preset_url(raw: &str) -> String {
    raw.trim()
        .to_ascii_lowercase()
        .trim_end_matches('/')
        .to_string()
}

/// Returns the preset whose standard or read-only server URL matches `raw_url`.
pub fn preset_for_url(raw_url: &str) -> Option<Preset> {
    let want = normalize_preset_url(raw_url);
    if want.is_empty() {
        return None;
    }
    built_in_presets().into_iter().find(|p| {
        normalize_preset_url(&p.url) == want
            || (!p.alt_readonly_url.is_empty() && normalize_preset_url(&p.alt_readonly_url) == want)
    })
}

/// Splits whitespace- or comma-separated scopes and deduplicates them in order.
pub fn normalize_scopes<S: AsRef<str>>(input: &[S]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in input {
        for part in item.as_ref().split(|c: char| c == ',' || c.is_whitespace()) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shipped_catalog_contains_selected_templates_only() {
        let all = presets();
        let ids: Vec<&str> = all.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "github",
                "notion",
                "linear",
                "atlassian",
                "sentry",
                "stripe",
                "supabase",
                "cloudflare",
                "google-drive",
            ]
        );
        assert!(!ids.contains(&"slack"));
        assert!(!ids.contains(&"figma"));
        assert!(!ids.contains(&"vercel"));

        let dcr_count = all
            .iter()
            .filter(|p| p.auth_mode == AUTH_MODE_DCR && !p.oauth_client_required)
            .count();
        assert_eq!(dcr_count, 6);

        let token_count = all
            .iter()
            .filter(|p| p.auth_mode == AUTH_MODE_TOKEN)
            .count();
        assert_eq!(token_count, 2);

        for p in &all {
            assert!(p.url.starts_with("https://"), "{} must use https", p.id);
            assert!(
                p.docs_url.starts_with("https://"),
                "{} must link https docs",
                p.id
            );
            assert_eq!(preset_for_id(&p.id.to_ascii_uppercase()), Some(p.clone()));
            assert_eq!(preset_for_url(&p.url), Some(p.clone()));
        }
    }

    #[test]
    fn linear_readonly_url_resolves_to_linear_preset() {
        let linear = preset_for_id("linear").expect("linear preset");
        assert_eq!(
            linear.alt_readonly_url,
            "https://mcp.linear.app/mcp/readonly"
        );
        assert_eq!(
            preset_for_url("https://mcp.linear.app/mcp/readonly/").map(|p| p.id),
            Some("linear".to_string())
        );
    }

    #[test]
    fn unknown_preset_ids_and_urls_return_none() {
        assert!(preset_for_id("").is_none());
        assert!(preset_for_id("slack").is_none());
        assert!(preset_for_url("").is_none());
        assert!(preset_for_url("https://mcp.example.com/mcp").is_none());
    }
}
