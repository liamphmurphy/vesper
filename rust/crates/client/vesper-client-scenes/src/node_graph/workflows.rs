//! Portable WorkflowsLogic: palette, node labels/summaries, edge labels, graph validation,
//! diffing, gate checks, document conversion, and publish state.

use std::collections::{HashMap, HashSet};

use super::model::{NgDiffKind, NgDocument, NgEdge, NgNode, NgRect, NgShape, NgTone};

pub const NG_WORKFLOW_DEFAULT_NODE_WIDTH: f64 = 176.0;
pub const NG_WORKFLOW_DEFAULT_NODE_HEIGHT: f64 = 72.0;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct NgPaletteItem {
    pub node_type: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct NgPaletteGroup {
    pub group: String,
    pub items: Vec<NgPaletteItem>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct NgWorkflowNodeInput {
    pub id: String,
    pub title: String,
    pub node_type: String,
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub trigger_kind: Option<String>,
    pub check: Option<bool>,
    pub retry_from: Option<String>,
    pub images: Option<bool>,
    pub image_engine: Option<String>,
    pub harness_override: Option<String>,
    pub web: Option<bool>,
    pub tool_scopes: Vec<String>,
    pub condition_op: Option<String>,
    pub condition_field: Option<String>,
    pub condition_value: Option<String>,
    pub action_kind: Option<String>,
    pub requires_check: Option<String>,
    pub max_attempts: Option<i64>,
    pub show: Vec<String>,
    pub path: Option<String>,
    pub item_title: Option<String>,
    /// Canonical JSON encoding of `API.WorkflowNodeConfig` (sorted keys) for exact diff equality.
    pub config_fingerprint: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct NgWorkflowEdgeInput {
    pub from: String,
    pub to: String,
    pub label: Option<String>,
    pub condition: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct NgWorkflowGraphInput {
    pub nodes: Vec<NgWorkflowNodeInput>,
    pub edges: Vec<NgWorkflowEdgeInput>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct NgWorkflowStepInput {
    pub node_id: String,
    pub state: String,
    pub check_result: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct NgNodeDiffEntry {
    pub node_id: String,
    pub kind: NgDiffKind,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct NgWorkflowDiffResult {
    pub node_diffs: Vec<NgNodeDiffEntry>,
    pub removed_node_ids: Vec<String>,
    pub added_edges: Vec<NgWorkflowEdgeInput>,
    pub removed_edges: Vec<NgWorkflowEdgeInput>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct NgNodeStepStatus {
    pub node_id: String,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct NgWorkflowDiffOverlay {
    pub node_diffs: Vec<NgNodeDiffEntry>,
    pub removed_nodes: Vec<NgWorkflowNodeInput>,
    pub added_edges: Vec<NgWorkflowEdgeInput>,
    pub removed_edges: Vec<NgWorkflowEdgeInput>,
}

fn capitalize_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
    }
}

fn trigger_short_label(kind: &str) -> &'static str {
    match kind {
        "recording_finished" => "Recording",
        "calendar_upcoming" => "Pre-Meeting",
        "calendar_ended" => "Post-Meeting",
        "mail_matched" => "Mail Rule",
        "pr_event" => "PR / CI",
        "knowledge_updated" => "Knowledge",
        "webhook" => "Webhook",
        "schedule" => "Schedule",
        _ => "Chat",
    }
}

fn action_meta(kind: Option<&str>) -> Option<(&'static str, bool)> {
    match kind? {
        "create_reminder" => Some(("Create Reminder", false)),
        "append_sheet_row" => Some(("Append Sheet Row", false)),
        "propose_mail_draft" => Some(("Stage Mail Draft", true)),
        "propose_calendar_event" => Some(("Propose Calendar Event", true)),
        "export_knowledge" => Some(("Export Knowledge Note", false)),
        "custom_app_sql" => Some(("Custom App SQL", false)),
        "http_webhook" => Some(("HTTP Webhook", false)),
        _ => None,
    }
}

fn condition_op_label(op: &str) -> String {
    match op {
        "contains" => "Contains text".to_string(),
        "not_contains" => "Does not contain".to_string(),
        "equals" => "Equals exactly".to_string(),
        "matches" => "Regex matches".to_string(),
        "json_field" => "JSON field / switch".to_string(),
        "check_passed" => "Upstream check passed".to_string(),
        other => other.to_string(),
    }
}

#[uniffi::export]
pub fn ng_workflow_palette() -> Vec<NgPaletteGroup> {
    vec![
        NgPaletteGroup {
            group: "Steps".into(),
            items: vec![
                NgPaletteItem {
                    node_type: "enrich".into(),
                    label: "Enrich prompt".into(),
                },
                NgPaletteItem {
                    node_type: "agent".into(),
                    label: "Agent step".into(),
                },
                NgPaletteItem {
                    node_type: "branch".into(),
                    label: "Branch / condition".into(),
                },
                NgPaletteItem {
                    node_type: "gate".into(),
                    label: "Human gate".into(),
                },
            ],
        },
        NgPaletteGroup {
            group: "Actions".into(),
            items: vec![NgPaletteItem {
                node_type: "action".into(),
                label: "Deterministic action".into(),
            }],
        },
        NgPaletteGroup {
            group: "Outputs".into(),
            items: vec![
                NgPaletteItem {
                    node_type: "wiki".into(),
                    label: "Add to wiki".into(),
                },
                NgPaletteItem {
                    node_type: "library".into(),
                    label: "Add to library".into(),
                },
                NgPaletteItem {
                    node_type: "ticket".into(),
                    label: "Create ticket".into(),
                },
                NgPaletteItem {
                    node_type: "chat".into(),
                    label: "Post to chat".into(),
                },
            ],
        },
    ]
}

#[uniffi::export]
pub fn ng_workflow_node_label(node_type: String) -> String {
    match node_type.as_str() {
        "trigger" => "Trigger".into(),
        "enrich" => "Enrich".into(),
        "agent" => "Agent step".into(),
        "branch" => "Branch".into(),
        "action" => "Action".into(),
        "gate" => "Human gate".into(),
        "wiki" | "library" | "ticket" | "chat" => "Output".into(),
        other => capitalize_first(other),
    }
}

#[uniffi::export]
pub fn ng_workflow_is_output(node_type: String) -> bool {
    matches!(node_type.as_str(), "wiki" | "library" | "ticket" | "chat")
}

#[uniffi::export]
pub fn ng_workflow_image_engine_name(engine: Option<String>) -> String {
    match engine.as_deref() {
        Some("codex") => "Codex".into(),
        Some("antigravity") => "Antigravity".into(),
        Some("gemini") => "Gemini API".into(),
        Some("auto") => "Auto engine".into(),
        _ => "default engine".into(),
    }
}

#[uniffi::export]
pub fn ng_workflow_node_summary(node: NgWorkflowNodeInput) -> String {
    match node.node_type.as_str() {
        "trigger" => {
            if let Some(tk) = node.trigger_kind.as_deref()
                && !tk.is_empty()
                && tk != "chat"
            {
                return trigger_short_label(tk).to_string();
            }
            "outputs: input".to_string()
        }
        "enrich" => "Sharpens the request".to_string(),
        "agent" => {
            if node.check == Some(true) {
                if let Some(retry) = node.retry_from.as_deref().filter(|s| !s.is_empty()) {
                    return format!("Check · re-runs {retry}");
                }
                return "Check".to_string();
            }
            if node.images == Some(true) {
                return format!(
                    "Persona · images · {}",
                    ng_workflow_image_engine_name(node.image_engine)
                );
            }
            let mut parts: Vec<String> = Vec::new();
            if let Some(harness) = node.harness_override.as_deref().filter(|s| !s.is_empty()) {
                parts.push(if harness == "local" {
                    "Local".to_string()
                } else {
                    capitalize_first(harness)
                });
            } else {
                parts.push("Persona".to_string());
            }
            if node.web == Some(true) {
                parts.push("web".to_string());
            } else if !node.tool_scopes.is_empty() {
                let n = node.tool_scopes.len();
                parts.push(format!("{n} {}", if n == 1 { "tool" } else { "tools" }));
            } else {
                parts.push("read-only".to_string());
            }
            parts.join(" · ")
        }
        "branch" => {
            let op = node.condition_op.as_deref().unwrap_or("contains");
            if op == "json_field"
                && let Some(field) = node.condition_field.as_deref().filter(|s| !s.is_empty())
            {
                if let Some(val) = node.condition_value.as_deref().filter(|s| !s.is_empty()) {
                    return format!("{field} == {val}");
                }
                return format!("switch {field}");
            }
            if let Some(val) = node.condition_value.as_deref().filter(|s| !s.is_empty()) {
                return format!("{op} “{val}”");
            }
            condition_op_label(op)
        }
        "action" => {
            if let Some((label, gated)) = action_meta(node.action_kind.as_deref()) {
                return if gated {
                    format!("{label} · gated")
                } else {
                    label.to_string()
                };
            }
            "Choose action".to_string()
        }
        "gate" => {
            if let Some(req) = node.requires_check.as_deref().filter(|s| !s.is_empty()) {
                return format!("Needs {req} to pass");
            }
            if let Some(retry) = node.retry_from.as_deref().filter(|s| !s.is_empty()) {
                return format!("Can re-run {retry}");
            }
            "Approve or reject".to_string()
        }
        "wiki" => node
            .path
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "No path yet".to_string()),
        "library" | "ticket" => node
            .item_title
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "No title yet".to_string()),
        "chat" => "Posts a message".to_string(),
        _ => String::new(),
    }
}

#[uniffi::export]
pub fn ng_workflow_edge_display_label(
    label: Option<String>,
    condition: Option<String>,
) -> Option<String> {
    if let Some(l) = label {
        let trimmed = l.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    let cond = condition?;
    let trimmed = cond.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_lowercase();
    match lower.as_str() {
        "true" => Some("True".to_string()),
        "false" => Some("False".to_string()),
        "default" => Some("Else".to_string()),
        _ => {
            if lower.starts_with("match:") {
                Some(format!("= {}", &trimmed[6..]))
            } else {
                Some(trimmed.to_string())
            }
        }
    }
}

#[uniffi::export]
pub fn ng_workflow_new_node_id(existing_ids: Vec<String>, node_type: String) -> String {
    let existing: HashSet<String> = existing_ids.into_iter().collect();
    let mut i = 1usize;
    loop {
        let candidate = format!("{node_type}_{i}");
        if !existing.contains(&candidate) {
            return candidate;
        }
        i += 1;
    }
}

#[uniffi::export]
pub fn ng_workflow_ancestors(graph: NgWorkflowGraphInput, id: String) -> Vec<String> {
    let mut seen: HashSet<&str> = HashSet::new();
    let mut stack: Vec<&str> = vec![id.as_str()];
    while let Some(cur) = stack.pop() {
        for e in &graph.edges {
            if e.to == cur && !seen.contains(e.from.as_str()) {
                seen.insert(e.from.as_str());
                stack.push(e.from.as_str());
            }
        }
    }
    graph
        .nodes
        .iter()
        .filter(|n| seen.contains(n.id.as_str()))
        .map(|n| n.id.clone())
        .collect()
}

#[uniffi::export]
pub fn ng_workflow_can_connect(graph: NgWorkflowGraphInput, from: String, to: String) -> bool {
    if from == to {
        return false;
    }
    let Some(a) = graph.nodes.iter().find(|n| n.id == from) else {
        return false;
    };
    let Some(b) = graph.nodes.iter().find(|n| n.id == to) else {
        return false;
    };
    if ng_workflow_is_output(a.node_type.clone()) || b.node_type == "trigger" {
        return false;
    }
    if graph.edges.iter().any(|e| e.from == from && e.to == to) {
        return false;
    }
    !ng_workflow_ancestors(graph, from)
        .iter()
        .any(|id| id == &to)
}

#[uniffi::export]
pub fn ng_workflow_diff_graphs(
    base: NgWorkflowGraphInput,
    next: NgWorkflowGraphInput,
) -> NgWorkflowDiffResult {
    let mut node_diffs: Vec<NgNodeDiffEntry> = Vec::new();
    let base_by_id: HashMap<&str, &NgWorkflowNodeInput> =
        base.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let next_ids: HashSet<&str> = next.nodes.iter().map(|n| n.id.as_str()).collect();

    for n in &next.nodes {
        if let Some(&old) = base_by_id.get(n.id.as_str()) {
            if old.node_type != n.node_type
                || old.title != n.title
                || old.config_fingerprint != n.config_fingerprint
            {
                node_diffs.push(NgNodeDiffEntry {
                    node_id: n.id.clone(),
                    kind: NgDiffKind::Changed,
                });
            }
        } else {
            node_diffs.push(NgNodeDiffEntry {
                node_id: n.id.clone(),
                kind: NgDiffKind::Added,
            });
        }
    }

    let mut removed_node_ids = Vec::new();
    for n in &base.nodes {
        if !next_ids.contains(n.id.as_str()) {
            removed_node_ids.push(n.id.clone());
            node_diffs.push(NgNodeDiffEntry {
                node_id: n.id.clone(),
                kind: NgDiffKind::Removed,
            });
        }
    }

    let has_edge = |g: &NgWorkflowGraphInput, e: &NgWorkflowEdgeInput| {
        g.edges.iter().any(|x| x.from == e.from && x.to == e.to)
    };
    let added_edges = next
        .edges
        .iter()
        .filter(|e| !has_edge(&base, e))
        .cloned()
        .collect();
    let removed_edges = base
        .edges
        .iter()
        .filter(|e| !has_edge(&next, e))
        .cloned()
        .collect();

    NgWorkflowDiffResult {
        node_diffs,
        removed_node_ids,
        added_edges,
        removed_edges,
    }
}

#[uniffi::export]
pub fn ng_workflow_run_active(state: String) -> bool {
    matches!(state.as_str(), "running" | "waiting")
}

#[uniffi::export]
pub fn ng_workflow_run_state_label(state: String) -> String {
    match state.as_str() {
        "running" => "Running".into(),
        "waiting" => "Needs you".into(),
        "done" => "Done".into(),
        "failed" => "Failed".into(),
        "stopped" => "Stopped".into(),
        other => capitalize_first(other),
    }
}

#[uniffi::export]
pub fn ng_workflow_run_state_tone(state: String) -> String {
    match state.as_str() {
        "waiting" => "human".into(),
        "done" => "done".into(),
        "failed" => "blocked".into(),
        _ => "neutral".into(),
    }
}

#[uniffi::export]
pub fn ng_workflow_gate_sources(
    graph: NgWorkflowGraphInput,
    gate_id: String,
    gate_show: Vec<String>,
) -> Vec<String> {
    if !gate_show.is_empty() {
        return gate_show;
    }
    graph
        .edges
        .into_iter()
        .filter(|e| e.to == gate_id)
        .map(|e| e.from)
        .collect()
}

#[uniffi::export]
pub fn ng_workflow_parent_checks(graph: NgWorkflowGraphInput, id: String) -> Vec<String> {
    graph
        .nodes
        .iter()
        .filter(|n| {
            n.node_type == "agent"
                && n.check == Some(true)
                && graph.edges.iter().any(|e| e.from == n.id && e.to == id)
        })
        .map(|n| n.id.clone())
        .collect()
}

#[uniffi::export]
pub fn ng_workflow_failed_gate_check(
    requires_check: Option<String>,
    steps: Vec<NgWorkflowStepInput>,
) -> Option<String> {
    let check_id = requires_check.filter(|s| !s.is_empty())?;
    if let Some(step) = steps.iter().find(|s| s.node_id == check_id)
        && step.state == "done"
        && step.check_result == "passed"
    {
        return None;
    }
    Some(check_id)
}

#[uniffi::export]
pub fn ng_workflow_can_request_changes(
    retry_from: Option<String>,
    max_attempts: Option<i64>,
    attempt: i64,
) -> bool {
    let Some(retry) = retry_from else {
        return false;
    };
    if retry.is_empty() {
        return false;
    }
    attempt < max_attempts.unwrap_or(3)
}

#[uniffi::export]
pub fn ng_workflow_to_document(
    graph: NgWorkflowGraphInput,
    selected_node_id: Option<String>,
    selected_edge_id: Option<String>,
    step_statuses: Vec<NgNodeStepStatus>,
    diff: Option<NgWorkflowDiffOverlay>,
) -> NgDocument {
    let status_by_id: HashMap<&str, &str> = step_statuses
        .iter()
        .map(|s| (s.node_id.as_str(), s.status.as_str()))
        .collect();
    let diff_by_id: HashMap<&str, NgDiffKind> = diff
        .as_ref()
        .map(|d| {
            d.node_diffs
                .iter()
                .map(|e| (e.node_id.as_str(), e.kind))
                .collect()
        })
        .unwrap_or_default();

    let added_edge_keys: HashSet<String> = diff
        .as_ref()
        .map(|d| {
            d.added_edges
                .iter()
                .map(|e| format!("{}->{}", e.from, e.to))
                .collect()
        })
        .unwrap_or_default();
    let removed_edge_keys: HashSet<String> = diff
        .as_ref()
        .map(|d| {
            d.removed_edges
                .iter()
                .map(|e| format!("{}->{}", e.from, e.to))
                .collect()
        })
        .unwrap_or_default();

    let mut all_nodes = graph.nodes;
    let mut all_edges = graph.edges;
    if let Some(d) = &diff {
        all_nodes.extend(d.removed_nodes.iter().cloned());
        all_edges.extend(d.removed_edges.iter().cloned());
    }

    let doc_nodes: Vec<NgNode> = all_nodes
        .into_iter()
        .enumerate()
        .map(|(idx, n)| {
            let x =
                n.x.unwrap_or((idx as f64) * (NG_WORKFLOW_DEFAULT_NODE_WIDTH + 48.0) + 24.0);
            let y = n.y.unwrap_or(80.0);
            let status = status_by_id.get(n.id.as_str()).copied();
            let d = diff_by_id.get(n.id.as_str()).copied();
            let tone = match status {
                Some("running") => NgTone::Accent,
                Some("waiting") => NgTone::Human,
                Some("done") => NgTone::Done,
                Some("failed") => NgTone::Blocked,
                Some("skipped") => NgTone::Neutral,
                _ => {
                    if d == Some(NgDiffKind::Added) || d == Some(NgDiffKind::Changed) {
                        NgTone::Accent
                    } else if d == Some(NgDiffKind::Removed) {
                        NgTone::Blocked
                    } else if n.node_type == "gate" || n.node_type == "branch" {
                        NgTone::Human
                    } else if n.node_type == "action" {
                        NgTone::Done
                    } else {
                        NgTone::Neutral
                    }
                }
            };
            let diff_prefix = match d {
                Some(NgDiffKind::Added) => "+ ",
                Some(NgDiffKind::Changed) => "~ ",
                Some(NgDiffKind::Removed) => "− ",
                None => "",
            };
            let subtitle = match status {
                Some("waiting") => "Waiting for you".to_string(),
                Some("skipped") => "Skipped · branch not taken".to_string(),
                _ => ng_workflow_node_summary(n.clone()),
            };
            let label = ng_workflow_node_label(n.node_type.clone()).to_uppercase();
            let is_trigger = n.node_type == "trigger";
            let is_out = ng_workflow_is_output(n.node_type);
            NgNode {
                id: n.id,
                eyebrow: Some(format!("{diff_prefix}{label}")),
                title: if n.title.is_empty() {
                    "Untitled".to_string()
                } else {
                    n.title
                },
                subtitle,
                frame: NgRect::new(
                    x,
                    y,
                    NG_WORKFLOW_DEFAULT_NODE_WIDTH,
                    NG_WORKFLOW_DEFAULT_NODE_HEIGHT,
                ),
                shape: NgShape::Card,
                tone,
                is_live: status == Some("running"),
                is_dashed: d == Some(NgDiffKind::Added)
                    || d == Some(NgDiffKind::Removed)
                    || status == Some("skipped"),
                diff: d,
                has_input_port: !is_trigger,
                has_output_port: !is_out,
                deletable: !is_trigger,
            }
        })
        .collect();

    let doc_edges: Vec<NgEdge> = all_edges
        .into_iter()
        .map(|e| {
            let key = format!("{}->{}", e.from, e.to);
            let is_added = added_edge_keys.contains(&key);
            let is_removed = removed_edge_keys.contains(&key);
            let edge_tone = if is_added {
                NgTone::Accent
            } else if is_removed {
                NgTone::Blocked
            } else {
                match e.condition.as_deref().map(str::to_lowercase).as_deref() {
                    Some("true") => NgTone::Done,
                    Some("false") => NgTone::Blocked,
                    Some("default") => NgTone::Neutral,
                    Some(c) if c.starts_with("match:") => NgTone::Accent,
                    _ => NgTone::Neutral,
                }
            };
            let label = ng_workflow_edge_display_label(e.label, e.condition);
            NgEdge {
                id: key,
                from: e.from,
                to: e.to,
                label,
                tone: edge_tone,
                is_dashed: is_added || is_removed,
                points: Vec::new(),
            }
        })
        .collect();

    NgDocument {
        nodes: doc_nodes,
        edges: doc_edges,
        selected_node_id,
        selected_edge_id,
    }
}

#[uniffi::export]
pub fn ng_workflow_can_publish(
    issues_count: i64,
    publishing: bool,
    preview: bool,
    unpublished_changes: bool,
) -> bool {
    issues_count == 0 && !publishing && !preview && unpublished_changes
}

#[uniffi::export]
pub fn ng_workflow_publish_button_label(publishing: bool) -> String {
    if publishing {
        "Publishing…".into()
    } else {
        "Publish".into()
    }
}

#[uniffi::export]
pub fn ng_workflow_publish_help_text(
    published_version: i64,
    unpublished_changes: bool,
    first_issue: Option<String>,
    publishing: bool,
    preview: bool,
) -> String {
    if publishing {
        return "Publishing workflow…".into();
    }
    if preview {
        return "Apply or discard the suggested changes before publishing.".into();
    }
    if let Some(issue) = first_issue {
        return format!("Fix before publishing: {issue}");
    }
    if !unpublished_changes {
        return format!("Published version v{published_version} is up to date.");
    }
    if published_version == 0 {
        "Publish this draft so you can run it from chat.".into()
    } else {
        format!("Publish your draft changes as v{}.", published_version + 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str, node_type: &str) -> NgWorkflowNodeInput {
        NgWorkflowNodeInput {
            id: id.into(),
            title: id.into(),
            node_type: node_type.into(),
            x: Some(0.0),
            y: Some(0.0),
            trigger_kind: None,
            check: None,
            retry_from: None,
            images: None,
            image_engine: None,
            harness_override: None,
            web: None,
            tool_scopes: vec![],
            condition_op: None,
            condition_field: None,
            condition_value: None,
            action_kind: None,
            requires_check: None,
            max_attempts: None,
            show: vec![],
            path: None,
            item_title: None,
            config_fingerprint: "{}".into(),
        }
    }

    #[test]
    fn summaries_and_edge_labels() {
        let mut work = node("work", "agent");
        work.images = Some(true);
        work.image_engine = Some("codex".into());
        assert_eq!(ng_workflow_node_summary(work), "Persona · images · Codex");

        let mut trig = node("t", "trigger");
        trig.trigger_kind = Some("recording_finished".into());
        assert_eq!(ng_workflow_node_summary(trig), "Recording");

        let mut act = node("a", "action");
        act.action_kind = Some("propose_mail_draft".into());
        assert_eq!(ng_workflow_node_summary(act), "Stage Mail Draft · gated");

        assert_eq!(
            ng_workflow_edge_display_label(None, Some("match:expense".into())),
            Some("= expense".into())
        );
        assert_eq!(
            ng_workflow_edge_display_label(Some("Travel".into()), Some("true".into())),
            Some("Travel".into())
        );
    }

    #[test]
    fn connections_ancestors_diff_and_publish() {
        let mut check = node("check", "agent");
        check.check = Some(true);
        let graph = NgWorkflowGraphInput {
            nodes: vec![
                node("start", "trigger"),
                node("work", "agent"),
                check,
                node("ok", "gate"),
                node("page", "wiki"),
            ],
            edges: vec![
                NgWorkflowEdgeInput {
                    from: "start".into(),
                    to: "work".into(),
                    label: None,
                    condition: None,
                },
                NgWorkflowEdgeInput {
                    from: "work".into(),
                    to: "check".into(),
                    label: None,
                    condition: None,
                },
                NgWorkflowEdgeInput {
                    from: "check".into(),
                    to: "ok".into(),
                    label: None,
                    condition: None,
                },
                NgWorkflowEdgeInput {
                    from: "ok".into(),
                    to: "page".into(),
                    label: None,
                    condition: None,
                },
            ],
        };
        assert!(ng_workflow_can_connect(
            graph.clone(),
            "start".into(),
            "ok".into()
        ));
        assert!(!ng_workflow_can_connect(
            graph.clone(),
            "ok".into(),
            "work".into()
        ));
        assert!(!ng_workflow_can_connect(
            graph.clone(),
            "page".into(),
            "ok".into()
        ));
        assert!(!ng_workflow_can_connect(
            graph.clone(),
            "work".into(),
            "start".into()
        ));
        assert_eq!(
            ng_workflow_ancestors(graph.clone(), "page".into()),
            vec!["start", "work", "check", "ok"]
        );
        assert_eq!(ng_workflow_parent_checks(graph, "ok".into()), vec!["check"]);
        assert_eq!(
            ng_workflow_new_node_id(vec!["gate_1".into()], "gate".into()),
            "gate_2"
        );
        assert!(ng_workflow_can_publish(0, false, false, true));
        assert!(!ng_workflow_can_publish(1, false, false, true));
        assert!(ng_workflow_publish_help_text(2, true, None, false, false).contains("v3"));
    }
}
