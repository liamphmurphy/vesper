//! Read-only `list_runners` MCP tool exposing enrolled workspace runner nodes
//! (OS, arch, backend, sandbox kind, slots, CPU, memory, load, power, online)
//! including single-runner workspaces. Excludes pinned and revoked nodes.

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use uuid::Uuid;
use vesper_db::models::RunnerNode;
use vesper_runner::store::node_scheduler::{
    RunnerChoice, extract_available_disk_bytes, list_workspace_runner_nodes,
};

use crate::error::McpError;
use crate::tools::chat_scope_for;
use crate::{Deps, ToolContext, ToolDef, ToolRegistry};

pub const TOOL_NAME: &str = "list_runners";

pub fn register(reg: &mut ToolRegistry) {
    reg.register(ToolDef::new(
        TOOL_NAME,
        "List enrolled runner nodes in this workspace (OS, arch, isolation class, sandbox kind, CPU cores, memory, load, disk, slots, power state, and online status). Includes owner labels and discovered OS, architecture and sandbox labels. Use node:<id> or label:<label> in Wisp placement. Online does not imply always-on. Placement cannot grant host access.",
        json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {}
        }),
        true,
        list_runners_tool,
    ));
}

fn pinned_node_ids_for(deps: &Deps, workspace_id: Uuid) -> Vec<String> {
    deps.node_jobs
        .as_ref()
        .map(|jobs| jobs.pinned_node_ids(workspace_id))
        .unwrap_or_default()
}

/// Returns `true` when `list_runners` should be advertised for `workspace_id`.
pub async fn is_visible_for_workspace(deps: &Deps, workspace_id: Uuid) -> bool {
    let Ok(mut conn) = deps.pool.acquire().await else {
        return false;
    };
    let Ok((nodes, _)) = list_workspace_runner_nodes(&mut conn, workspace_id).await else {
        return false;
    };
    let pinned = pinned_node_ids_for(deps, workspace_id);
    nodes
        .iter()
        .any(|n| n.revoked_at.is_none() && !pinned.contains(&n.id))
}

/// Pure payload builder for `list_runners` (shared by tests and the tool handler).
#[must_use]
pub fn build_list_runners_payload(
    nodes: &[RunnerNode],
    now: DateTime<Utc>,
    pinned_node_ids: &[String],
) -> Value {
    if !nodes
        .iter()
        .any(|n| n.revoked_at.is_none() && !pinned_node_ids.contains(&n.id))
    {
        return json!({
            "visible": false,
            "runners": [],
            "note": "No eligible runners are enrolled in this workspace.",
        });
    }
    let is_pinned = |id: &str| pinned_node_ids.iter().any(|p| p.trim() == id.trim());
    let mut runners: Vec<Value> = nodes
        .iter()
        .filter(|n| n.revoked_at.is_none() && !is_pinned(&n.id))
        .map(|n| {
            let choice = RunnerChoice::from_node(n, now);
            let res = &n.resource_stats;
            json!({
                "id": choice.id,
                "name": choice.name,
                "hostname": choice.hostname,
                "os": choice.os,
                "labels":choice.labels,
                "user_labels":n.labels,
                "arch": choice.arch,
                "isolation": choice.isolation,
                "backends": n.backends,
                "sandbox_kind": choice.sandbox_kind,
                "capabilities": n.capabilities,
                "slot_limit": choice.slot_limit,
                "active_slots": choice.active_slots,
                "free_slots": choice.free_slots,
                "power_state": n.power_state,
                "ac_only": n.ac_only,
                "state": choice.state,
                "online": choice.online,
                "connected": choice.connected,
                "status": choice.status_label(),
                "cpu_cores": res.get("cpu_cores"),
                "memory_total_bytes": res.get("memory_total_bytes"),
                "memory_available_bytes": res.get("memory_available_bytes"),
                "load_1m": res.get("load_1m"),
                "available_disk_bytes": extract_available_disk_bytes(&n.disk_stats),
            })
        })
        .collect();
    runners.sort_by(|a, b| {
        let a_on = a.get("online").and_then(Value::as_bool).unwrap_or(false);
        let b_on = b.get("online").and_then(Value::as_bool).unwrap_or(false);
        let a_conn = a.get("connected").and_then(Value::as_bool).unwrap_or(false);
        let b_conn = b.get("connected").and_then(Value::as_bool).unwrap_or(false);
        let a_id = a.get("id").and_then(Value::as_str).unwrap_or("");
        let b_id = b.get("id").and_then(Value::as_str).unwrap_or("");
        b_on.cmp(&a_on)
            .then_with(|| b_conn.cmp(&a_conn))
            .then_with(|| a_id.cmp(b_id))
    });
    json!({
        "visible": true,
        "runners": runners,
    })
}

async fn list_runners_tool(ctx: ToolContext, _args: Value) -> Result<Value, McpError> {
    if chat_scope_for(&ctx.deps, &ctx.caller).await?.is_none() {
        return Err(McpError::conflict(
            "list_runners only works in a chat with a person",
        ));
    }
    let ws = ctx.caller.agent.workspace_id;
    let mut conn = ctx
        .deps
        .pool
        .acquire()
        .await
        .map_err(|e| McpError::internal(e.to_string()))?;
    let (nodes, db_now) = list_workspace_runner_nodes(&mut conn, ws)
        .await
        .map_err(|e| McpError::internal(e.to_string()))?;
    let pinned = pinned_node_ids_for(&ctx.deps, ws);
    Ok(build_list_runners_payload(&nodes, db_now, &pinned))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn node(id: &str, backends: &[&str], sandbox: &str, now: DateTime<Utc>) -> RunnerNode {
        RunnerNode {
            labels: vec![],
            id: id.into(),
            workspace_id: Uuid::nil(),
            name: id.into(),
            hostname: format!("{id}.local"),
            os: "linux".into(),
            arch: "x86_64".into(),
            backends: backends.iter().map(|s| (*s).into()).collect(),
            capabilities: vec!["docker".into()],
            slot_limit: 4,
            active_slots: 1,
            power_state: "ac".into(),
            ac_only: false,
            state: "active".into(),
            tailscale_addrs: vec![],
            disk_stats: json!({"available_bytes": 42_000_000_000_u64}),
            sandbox_kind: sandbox.into(),
            resource_stats: json!({
                "cpu_cores": 8,
                "memory_total_bytes": 17_179_869_184_u64,
                "memory_available_bytes": 8_589_934_592_u64,
                "load_1m": 0.75,
            }),
            version: "0.9.9".into(),
            token_hash: vec![0; 32],
            enrolled_at: now - Duration::minutes(10),
            last_heartbeat_at: Some(now - Duration::seconds(2)),
            revoked_at: None,
        }
    }

    #[test]
    fn shows_single_node_and_mac_two_class_profile() {
        let now = Utc::now();
        let vm = node("vm-1", &["microvm"], "vm", now);
        let mut host = node("host-1", &["host"], "none", now);
        host.os = "macos".into();
        host.labels = vec!["personal".into()];

        let single = build_list_runners_payload(std::slice::from_ref(&vm), now, &[]);
        assert_eq!(single["visible"], true);
        assert_eq!(single["runners"][0]["os"], "linux");

        let two_class = build_list_runners_payload(&[vm, host], now, &[]);
        assert_eq!(two_class["visible"], true);
        assert_eq!(two_class["runners"][0]["os"], "macos");
        assert_eq!(
            two_class["runners"][0]["labels"],
            json!(["personal", "os=macos", "arch=x86_64", "sandbox=none"])
        );
    }

    #[test]
    fn exposes_specs_for_multi_runner_class_and_excludes_pinned_or_revoked() {
        let now = Utc::now();
        let vm_a = node("vm-a", &["microvm"], "vm", now);
        let mut vm_b = node("vm-b", &["microvm"], "bwrap", now);
        vm_b.last_heartbeat_at = Some(now - Duration::seconds(120));
        let mut revoked = node("vm-r", &["microvm"], "vm", now);
        revoked.revoked_at = Some(now);
        let pinned = node("vm-p", &["microvm"], "vm", now);

        let out = build_list_runners_payload(
            &[vm_b, vm_a.clone(), revoked, pinned],
            now,
            &["vm-p".into()],
        );
        assert_eq!(out["visible"], json!(true));
        let list = out["runners"].as_array().unwrap();
        assert_eq!(list.len(), 2);
        // Online node comes first.
        assert_eq!(list[0]["id"], json!("vm-a"));
        assert_eq!(list[0]["online"], json!(true));
        assert_eq!(list[0]["sandbox_kind"], json!("vm"));
        assert_eq!(list[0]["cpu_cores"], json!(8));
        assert_eq!(list[0]["free_slots"], json!(3));
        assert_eq!(list[0]["available_disk_bytes"], json!(42_000_000_000_u64));
        assert_eq!(list[1]["id"], json!("vm-b"));
        assert_eq!(list[1]["online"], json!(false));
        assert_eq!(list[1]["connected"], json!(false));
        assert_eq!(list[1]["status"], json!("offline"));
        assert_eq!(list[1]["sandbox_kind"], json!("bwrap"));

        // Connected draining / cordoned nodes are reported distinctly from offline.
        let mut draining = node("vm-d", &["microvm"], "bwrap", now);
        draining.state = "draining".into();
        let mut cordoned = node("vm-c", &["microvm"], "bwrap", now);
        cordoned.state = "cordoned".into();
        let states_out = build_list_runners_payload(&[vm_a, draining, cordoned], now, &[]);
        let sl = states_out["runners"].as_array().unwrap();
        assert_eq!(sl[1]["id"], json!("vm-c"));
        assert_eq!(sl[1]["online"], json!(false));
        assert_eq!(sl[1]["connected"], json!(true));
        assert_eq!(sl[1]["status"], json!("cordoned"));
        assert_eq!(sl[2]["id"], json!("vm-d"));
        assert_eq!(sl[2]["online"], json!(false));
        assert_eq!(sl[2]["connected"], json!(true));
        assert_eq!(sl[2]["status"], json!("draining"));
    }

    /// A chat is told to call a tool only if it has it: a mounted chat tool
    /// whose description or schema names another registered tool (as
    /// propose_goal's placement does `list_runners`), or the turn's runner
    /// line, names one the same chat profile mounts.
    /// Descriptions that already name a tool some chat profiles lack:
    /// read tools suggesting `run_script` to chats with Code Mode off, and
    /// `write_note` (shared with agents) suggesting `propose_pattern`. Their
    /// wording is a follow-up; nothing new may join them.
    const KNOWN_STALE_POINTERS: &[(&str, &str)] = &[
        ("k8s_snapshot", "run_script"),
        ("list_home_feed", "run_script"),
        ("list_skill_mining_jobs", "run_script"),
        ("list_turn_timings", "run_script"),
        ("run_eval", "run_script"),
        ("write_note", "propose_pattern"),
    ];

    #[test]
    fn chat_tools_only_point_at_tools_the_chat_has() {
        use crate::tools::{
            PROFILE_CHAT, PROFILE_CHAT_CODE, PROFILE_CHAT_CODE_NO_SCRIPT, PROFILE_CHAT_NO_SCRIPT,
            is_tool_allowed_in_profile,
        };
        let reg = ToolRegistry::default_phase3a();
        let names: Vec<&str> = reg.all().iter().map(|t| t.name.as_str()).collect();
        let named_in = |text: &str| -> Vec<&str> {
            names
                .iter()
                .copied()
                .filter(|n| {
                    text.match_indices(n).any(|(i, _)| {
                        let word =
                            |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
                        !word(text[..i].chars().next_back())
                            && !word(text[i + n.len()..].chars().next())
                    })
                })
                .collect()
        };
        let now = Utc::now();
        let runners = vesper_runner::engine::turn_compiler::runner_summary_line(
            &[
                node("a", &["microvm"], "vm", now),
                node("b", &["claude"], "none", now),
            ],
            now,
            &[],
        )
        .expect("two runners make a choice");
        for profile in [
            PROFILE_CHAT,
            PROFILE_CHAT_CODE,
            PROFILE_CHAT_NO_SCRIPT,
            PROFILE_CHAT_CODE_NO_SCRIPT,
        ] {
            for name in named_in(&runners) {
                assert!(
                    is_tool_allowed_in_profile(name, profile),
                    "{profile}: the runner line names {name}, which the chat doesn't have"
                );
            }
            for tool in reg
                .all()
                .iter()
                .filter(|t| is_tool_allowed_in_profile(&t.name, profile))
            {
                let text = format!("{} {}", tool.description, tool.input_schema);
                for name in named_in(&text) {
                    if name == tool.name {
                        continue;
                    }
                    if KNOWN_STALE_POINTERS.contains(&(tool.name.as_str(), name)) {
                        continue;
                    }
                    assert!(
                        is_tool_allowed_in_profile(name, profile),
                        "{profile}: {} points at {name}, which the chat doesn't have",
                        tool.name
                    );
                }
            }
        }
    }
}
