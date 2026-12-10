//! Capability profiles unifying tool-prefix policies, ticket edit rules, and
//! Knowledge page controls for Spaces, Triggers, and Messaging Bridges.
//! Ported from `server/internal/capprofile/profiles.go`.

use serde::{Deserialize, Serialize};

pub const READ_ONLY: &str = "read_only";
pub const PROPOSE_ONLY: &str = "propose_only";
pub const SANDBOXED_REPO: &str = "sandboxed_repo";
pub const FULL_WORKBENCH: &str = "full_workbench";

/// Unifies tool-prefix policies, ticket edit rules, and Knowledge page
/// controls into a single auditable capability tier.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub summary: String,
    /// 1 = most restrictive, 4 = full workbench.
    pub rank: i32,
    pub ticket_edits: String,
    pub page_control: String,
    pub allow_shell: bool,
    pub allow_external_writes: bool,
    pub blocked_prefixes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_prefixes: Vec<String>,
}

fn catalog() -> Vec<Profile> {
    vec![
        Profile {
            id: READ_ONLY.into(),
            name: "Read-Only".into(),
            summary: "Inspect, search, and read only. Blocks all mutations, pushes, and external side effects.".into(),
            rank: 1,
            ticket_edits: "off".into(),
            page_control: "paused".into(),
            allow_shell: false,
            allow_external_writes: false,
            allowed_prefixes: [
                "read_", "list_", "get_", "search_", "query_", "code_", "codegraph_",
                "db_inspect_", "db_run_readonly_", "page_outline", "knowledge_graph",
                "find_free_slots", "whoami", "recall_context", "playground_status",
                "browser_snapshot", "browser_observe", "desktop_observe", "desktop_screenshot",
                "mail_list_", "mail_read_",
                "mail_search", "sheet_list", "sheet_read", "sheet_evaluate_",
                "design_list", "design_read", "design_outline", "design_inspect",
                "canvas_list", "canvas_read", "http_list_", "http_get_",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            blocked_prefixes: [
                "create_", "update_", "delete_", "write_", "patch_", "move_",
                "propose_", "request_push", "request_packages", "custom_app_sql", "send_",
                "mail_move_", "mail_create_", "mail_delete_", "browser_act", "desktop_act", "run_", "prune_",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
        },
        Profile {
            id: PROPOSE_ONLY.into(),
            name: "Propose-Only".into(),
            summary: "Read/search plus human-gated proposals, inbox captures, and drafts. No direct destructive writes or pushes.".into(),
            rank: 2,
            ticket_edits: "ask".into(),
            page_control: "review".into(),
            allow_shell: false,
            allow_external_writes: false,
            allowed_prefixes: Vec::new(),
            blocked_prefixes: [
                "delete_", "move_", "request_push", "request_packages", "custom_app_sql",
                "mail_move_", "mail_delete_", "mail_create_rule", "mail_create_mailbox",
                "send_channel_notification", "browser_act", "desktop_act", "start_playground",
                "sync_custom_app_nix_profile", "update_custom_app", "create_custom_app",
                "prune_runner_storage",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
        },
        Profile {
            id: SANDBOXED_REPO.into(),
            name: "Sandboxed Repo".into(),
            summary: "Full coding, tests, and approval-gated pushes inside sandboxed workspaces; blocks outbound mail/channel mutations.".into(),
            rank: 3,
            ticket_edits: "ask".into(),
            page_control: "review".into(),
            allow_shell: true,
            allow_external_writes: false,
            allowed_prefixes: Vec::new(),
            blocked_prefixes: [
                "mail_move_", "mail_delete_", "delete_custom_app",
                "delete_folder", "delete_page", "send_channel_notification",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
        },
        Profile {
            id: FULL_WORKBENCH.into(),
            name: "Full Workbench".into(),
            summary: "All workspace tools enabled under normal per-page and persona approval gates.".into(),
            rank: 4,
            ticket_edits: "allow".into(),
            page_control: "direct".into(),
            allow_shell: true,
            allow_external_writes: true,
            allowed_prefixes: Vec::new(),
            blocked_prefixes: Vec::new(),
        },
    ]
}

/// Returns all built-in capability profiles in ascending permissiveness order.
pub fn list() -> Vec<Profile> {
    catalog()
}

/// Resolves a profile by ID (case-insensitive).
pub fn lookup(id: &str) -> Option<Profile> {
    let norm = id.trim().to_ascii_lowercase();
    catalog().into_iter().find(|p| p.id == norm)
}

/// Reports whether `id` is a recognized capability profile ID.
pub fn valid(id: &str) -> bool {
    lookup(id).is_some()
}

/// Composes multiple capability profile layers (e.g., Space + Trigger +
/// Messaging Bridge) and returns the most restrictive profile. Unrecognized or
/// empty IDs are ignored; if none are valid, `full_workbench` is returned.
pub fn effective_profile<S: AsRef<str>>(ids: &[S]) -> Profile {
    let mut best = catalog()
        .into_iter()
        .find(|p| p.id == FULL_WORKBENCH)
        .unwrap_or_else(|| Profile {
            id: FULL_WORKBENCH.into(),
            name: "Full Workbench".into(),
            summary: String::new(),
            rank: 4,
            ticket_edits: "allow".into(),
            page_control: "direct".into(),
            allow_shell: true,
            allow_external_writes: true,
            allowed_prefixes: Vec::new(),
            blocked_prefixes: Vec::new(),
        });
    for raw in ids {
        if let Some(p) = lookup(raw.as_ref())
            && p.rank < best.rank
        {
            best = p;
        }
    }
    best
}

/// Checks whether `tool_name` is permitted under `profile_id`.
/// Returns `Ok(())` when allowed or `Err(reason)` when blocked.
pub fn allows_tool(profile_id: &str, tool_name: &str) -> Result<(), String> {
    let Some(p) = lookup(profile_id) else {
        return Ok(());
    };
    let tool = tool_name.trim().to_ascii_lowercase();
    if tool.is_empty() {
        return Ok(());
    }
    for prefix in &p.blocked_prefixes {
        if tool.starts_with(prefix.as_str()) || tool == *prefix {
            return Err(format!(
                "tool {:?} is blocked by capability profile {:?} ({})",
                tool_name, p.name, p.id
            ));
        }
    }
    if !p.allowed_prefixes.is_empty() {
        for prefix in &p.allowed_prefixes {
            if tool.starts_with(prefix.as_str()) || tool == *prefix {
                return Ok(());
            }
        }
        return Err(format!(
            "tool {:?} is not permitted by capability profile {:?} ({})",
            tool_name, p.name, p.id
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effective_profile_takes_most_restrictive() {
        let eff = effective_profile(&["full_workbench", "sandboxed_repo", "propose_only"]);
        assert_eq!(eff.id, PROPOSE_ONLY);
        let eff2 = effective_profile(&["propose_only", "read_only"]);
        assert_eq!(eff2.id, READ_ONLY);
        let eff3 = effective_profile(&["unknown", ""]);
        assert_eq!(eff3.id, FULL_WORKBENCH);
    }

    #[test]
    fn allows_tool_enforcement() {
        assert!(allows_tool("read_only", "search_knowledge").is_ok());
        assert!(allows_tool("read_only", "write_note").is_err());
        assert!(allows_tool("propose_only", "propose_skill").is_ok());
        assert!(allows_tool("propose_only", "request_push").is_err());
        assert!(allows_tool("sandboxed_repo", "request_push").is_ok());
        assert!(allows_tool("sandboxed_repo", "send_channel_notification").is_err());
        assert!(allows_tool("full_workbench", "send_channel_notification").is_ok());
    }

    #[test]
    fn list_and_valid() {
        let all = list();
        assert_eq!(all.len(), 4);
        assert_eq!(all[0].id, READ_ONLY);
        assert_eq!(all[3].id, FULL_WORKBENCH);
        assert!(valid("READ_ONLY"));
        assert!(!valid("bogus"));
    }
}
