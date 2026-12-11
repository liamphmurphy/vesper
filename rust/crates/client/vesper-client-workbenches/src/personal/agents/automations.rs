//! Event-Driven Automations catalog, metadata, sample payloads, and API path helpers (`AutomationsAPI.swift`).

use serde::{Deserialize, Serialize};

use super::util::{capitalize_words, percent_encode_path_segment};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FieldSpec {
    pub key: String,
    pub label: String,
    pub placeholder: String,
    pub multiline: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TriggerKindMeta {
    pub kind: String,
    pub label: String,
    pub short_label: String,
    pub icon: String,
    pub summary: String,
    pub untrusted: bool,
    pub filter_fields: Vec<FieldSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ActionKindMeta {
    pub kind: String,
    pub label: String,
    pub icon: String,
    pub summary: String,
    pub approval_gated: bool,
    pub param_fields: Vec<FieldSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ConditionOpMeta {
    pub op: String,
    pub label: String,
    pub needs_field: bool,
    pub field_label: String,
    pub field_placeholder: String,
    pub value_label: String,
    pub value_placeholder: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ToolScopeMeta {
    pub scope: String,
    pub label: String,
    pub icon: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct EventStatusMeta {
    pub label: String,
    pub tone: String,
    pub icon: String,
}

fn field(key: &str, label: &str, placeholder: &str, multiline: bool) -> FieldSpec {
    FieldSpec {
        key: key.to_string(),
        label: label.to_string(),
        placeholder: placeholder.to_string(),
        multiline,
    }
}

pub fn event_trigger_kinds() -> Vec<TriggerKindMeta> {
    vec![
        TriggerKindMeta {
            kind: "recording_finished".to_string(),
            label: "Recording Finished".to_string(),
            short_label: "Recording".to_string(),
            icon: "waveform".to_string(),
            summary: "Fires when a local meeting or voice memo finishes transcribing.".to_string(),
            untrusted: false,
            filter_fields: vec![
                field("min_duration_sec", "Min duration (sec)", "60", false),
                field("title_contains", "Title contains", "Standup", false),
                field(
                    "source_kind",
                    "Source kind",
                    "meeting, voice_memo, or session",
                    false,
                ),
            ],
        },
        TriggerKindMeta {
            kind: "calendar_upcoming".to_string(),
            label: "Meeting Starting Soon".to_string(),
            short_label: "Pre-Meeting".to_string(),
            icon: "calendar.badge.clock".to_string(),
            summary: "Fires N minutes before a scheduled calendar event starts.".to_string(),
            untrusted: false,
            filter_fields: vec![
                field("lead_minutes", "Lead minutes", "10", false),
                field("calendar_name", "Calendar name", "Work", false),
                field("title_contains", "Title contains", "1:1", false),
                field("attendee_contains", "Attendee contains", "Julia", false),
            ],
        },
        TriggerKindMeta {
            kind: "calendar_ended".to_string(),
            label: "Meeting Ended".to_string(),
            short_label: "Post-Meeting".to_string(),
            icon: "calendar.badge.checkmark".to_string(),
            summary: "Fires shortly after a calendar event concludes.".to_string(),
            untrusted: false,
            filter_fields: vec![
                field("calendar_name", "Calendar name", "Work", false),
                field("title_contains", "Title contains", "Design Review", false),
                field("attendee_contains", "Attendee contains", "Julia", false),
            ],
        },
        TriggerKindMeta {
            kind: "mail_matched".to_string(),
            label: "Mail Matched Rule".to_string(),
            short_label: "Mail Rule".to_string(),
            icon: "envelope.badge".to_string(),
            summary: "Fires when Mail Butler triages or moves a matching email (strict untrusted framing).".to_string(),
            untrusted: true,
            filter_fields: vec![
                field("folder", "Target or source folder", "Receipts", false),
                field("sender", "Sender contains", "airline.com", false),
                field("subject_contains", "Subject contains", "Receipt", false),
                field("action", "Triage action", "move or keep", false),
            ],
        },
        TriggerKindMeta {
            kind: "pr_event".to_string(),
            label: "PR / CI Event".to_string(),
            short_label: "PR / CI".to_string(),
            icon: "arrow.triangle.pull".to_string(),
            summary: "Fires on PR review comments, approvals, merges, or CI failures.".to_string(),
            untrusted: false,
            filter_fields: vec![
                field(
                    "event_type",
                    "Event type",
                    "ci_failed, review_comment, merged",
                    false,
                ),
                field("repo_contains", "Repository contains", "vesper", false),
            ],
        },
        TriggerKindMeta {
            kind: "knowledge_updated".to_string(),
            label: "Knowledge Page Saved".to_string(),
            short_label: "Knowledge".to_string(),
            icon: "doc.text.magnifyingglass".to_string(),
            summary: "Fires when a page matching a folder prefix or tag is saved.".to_string(),
            untrusted: false,
            filter_fields: vec![
                field(
                    "folder_prefix",
                    "Folder prefix",
                    "Projects/Vesper",
                    false,
                ),
                field("tag", "Tag", "decision", false),
                field("path_contains", "Path contains", "Roadmap", false),
            ],
        },
        TriggerKindMeta {
            kind: "webhook".to_string(),
            label: "Local / Tailscale Webhook".to_string(),
            short_label: "Webhook".to_string(),
            icon: "network".to_string(),
            summary: "Secret-authenticated inbound HTTP POST trigger (strict untrusted framing)."
                .to_string(),
            untrusted: true,
            filter_fields: vec![field(
                "event_type",
                "Expected event_type",
                "deploy_done",
                false,
            )],
        },
    ]
}

pub fn trigger_meta(kind: &str) -> TriggerKindMeta {
    if let Some(found) = event_trigger_kinds().into_iter().find(|t| t.kind == kind) {
        return found;
    }
    match kind {
        "schedule" => TriggerKindMeta {
            kind: "schedule".to_string(),
            label: "Schedule".to_string(),
            short_label: "Schedule".to_string(),
            icon: "clock".to_string(),
            summary: "Scheduled cron trigger.".to_string(),
            untrusted: false,
            filter_fields: Vec::new(),
        },
        _ => TriggerKindMeta {
            kind: "chat".to_string(),
            label: "Chat Message".to_string(),
            short_label: "Chat".to_string(),
            icon: "bubble.left".to_string(),
            summary: "Started from a chat message or /workflow.".to_string(),
            untrusted: false,
            filter_fields: Vec::new(),
        },
    }
}

pub fn action_kinds() -> Vec<ActionKindMeta> {
    vec![
        ActionKindMeta {
            kind: "create_reminder".to_string(),
            label: "Create Reminder".to_string(),
            icon: "checklist".to_string(),
            summary: "Creates a native Vesper/Apple Reminder immediately.".to_string(),
            approval_gated: false,
            param_fields: vec![
                field(
                    "title",
                    "Reminder title",
                    "Follow up on {{trigger.output}}",
                    false,
                ),
                field("due_at", "Due (ISO8601 or +24h)", "+24h", false),
                field("list_name", "Reminder list", "Work", false),
                field(
                    "notes",
                    "Notes (empty uses parent output)",
                    "{{summarize.output}}",
                    true,
                ),
            ],
        },
        ActionKindMeta {
            kind: "append_sheet_row".to_string(),
            label: "Append Sheet Row".to_string(),
            icon: "tablecells".to_string(),
            summary: "Appends a structured row to the next open line of a Native Sheet."
                .to_string(),
            approval_gated: false,
            param_fields: vec![
                field("workbook_title", "Workbook title", "Expenses 2026", false),
                field("sheet_name", "Sheet tab name (optional)", "Sheet 1", false),
                field(
                    "values",
                    "JSON array or CSV cells",
                    "[\"2026-11-30\", \"Delta\", \"420.00\"]",
                    true,
                ),
            ],
        },
        ActionKindMeta {
            kind: "propose_mail_draft".to_string(),
            label: "Stage Mail Draft".to_string(),
            icon: "envelope.arrow.triangle.branch".to_string(),
            summary: "Stages an approval-gated email draft in Mail (never auto-sent).".to_string(),
            approval_gated: true,
            param_fields: vec![
                field("to", "To (comma separated)", "julia@example.com", false),
                field("subject", "Subject", "Meeting follow-up", false),
                field(
                    "body",
                    "Body (empty uses parent output)",
                    "{{summarize.output}}",
                    true,
                ),
                field(
                    "reason",
                    "Approval reason",
                    "Drafted by post-meeting workflow",
                    false,
                ),
            ],
        },
        ActionKindMeta {
            kind: "propose_calendar_event".to_string(),
            label: "Propose Calendar Event".to_string(),
            icon: "calendar.badge.plus".to_string(),
            summary: "Stages an approval-gated Calendar event proposal for review.".to_string(),
            approval_gated: true,
            param_fields: vec![
                field("title", "Event title", "Flight SFO -> SEA", false),
                field("start_at", "Start (ISO8601 or +2h)", "+24h", false),
                field("end_at", "End (ISO8601 or +1h)", "+25h", false),
                field("location", "Location", "SFO Terminal 2", false),
                field(
                    "notes",
                    "Notes (empty uses parent output)",
                    "{{extract.output}}",
                    true,
                ),
            ],
        },
        ActionKindMeta {
            kind: "export_knowledge".to_string(),
            label: "Export Knowledge Note".to_string(),
            icon: "doc.badge.plus".to_string(),
            summary: "Creates or appends a permanent Markdown page in Knowledge.".to_string(),
            approval_gated: false,
            param_fields: vec![
                field("path", "Knowledge path", "Meetings/Summary", false),
                field("mode", "Mode (replace or append)", "append", false),
                field(
                    "body",
                    "Body (empty uses parent output)",
                    "{{summarize.output}}",
                    true,
                ),
            ],
        },
        ActionKindMeta {
            kind: "custom_app_sql".to_string(),
            label: "Custom App SQL".to_string(),
            icon: "cylinder.split.1x2".to_string(),
            summary: "Runs a deterministic SQL statement against one of your Custom Apps."
                .to_string(),
            approval_gated: false,
            param_fields: vec![
                field("slug", "Custom App slug", "finance-tracker", false),
                field(
                    "sql",
                    "SQL query / statement",
                    "INSERT INTO ledger (note) VALUES ('{{input}}');",
                    true,
                ),
            ],
        },
        ActionKindMeta {
            kind: "http_webhook".to_string(),
            label: "HTTP Webhook".to_string(),
            icon: "paperplane".to_string(),
            summary: "Sends a JSON POST/PUT/PATCH webhook to an HTTPS or local/Tailscale endpoint."
                .to_string(),
            approval_gated: false,
            param_fields: vec![
                field(
                    "url",
                    "Endpoint URL",
                    "https://hooks.example.com/vesper",
                    false,
                ),
                field("method", "HTTP method", "POST", false),
                field(
                    "body",
                    "JSON payload (empty uses parent output)",
                    "{\"summary\":\"{{step.output}}\"}",
                    true,
                ),
            ],
        },
    ]
}

pub fn action_meta(kind: Option<&str>) -> Option<ActionKindMeta> {
    let k = kind?;
    if k.is_empty() {
        return None;
    }
    action_kinds().into_iter().find(|a| a.kind == k)
}

pub fn condition_ops() -> Vec<ConditionOpMeta> {
    vec![
        ConditionOpMeta {
            op: "contains".to_string(),
            label: "Contains text".to_string(),
            needs_field: false,
            field_label: "Source node ID (optional)".to_string(),
            field_placeholder: "Leave blank for parent output".to_string(),
            value_label: "Contains substring".to_string(),
            value_placeholder: "ACTION ITEMS:".to_string(),
        },
        ConditionOpMeta {
            op: "not_contains".to_string(),
            label: "Does not contain".to_string(),
            needs_field: false,
            field_label: "Source node ID (optional)".to_string(),
            field_placeholder: "Leave blank for parent output".to_string(),
            value_label: "Missing substring".to_string(),
            value_placeholder: "NO ACTION ITEMS".to_string(),
        },
        ConditionOpMeta {
            op: "equals".to_string(),
            label: "Equals exactly".to_string(),
            needs_field: false,
            field_label: "Source node ID (optional)".to_string(),
            field_placeholder: "Leave blank for parent output".to_string(),
            value_label: "Expected value".to_string(),
            value_placeholder: "urgent".to_string(),
        },
        ConditionOpMeta {
            op: "matches".to_string(),
            label: "Regex matches".to_string(),
            needs_field: false,
            field_label: "Source node ID (optional)".to_string(),
            field_placeholder: "Leave blank for parent output".to_string(),
            value_label: "Regular expression".to_string(),
            value_placeholder: "(flight|hotel|receipt)".to_string(),
        },
        ConditionOpMeta {
            op: "json_field".to_string(),
            label: "JSON field / switch".to_string(),
            needs_field: true,
            field_label: "JSON dot-path".to_string(),
            field_placeholder: "kind or receipt.category".to_string(),
            value_label: "Expected value (blank = switch value)".to_string(),
            value_placeholder: "travel".to_string(),
        },
        ConditionOpMeta {
            op: "check_passed".to_string(),
            label: "Upstream check passed".to_string(),
            needs_field: true,
            field_label: "Check node ID (optional)".to_string(),
            field_placeholder: "check_1".to_string(),
            value_label: "Unused".to_string(),
            value_placeholder: String::new(),
        },
    ]
}

pub fn condition_op_label(op: Option<&str>) -> String {
    if let Some(code) = op
        && let Some(found) = condition_ops().into_iter().find(|c| c.op == code)
    {
        return found.label;
    }
    op.unwrap_or("contains").to_string()
}

pub fn tool_scopes() -> Vec<ToolScopeMeta> {
    vec![
        ToolScopeMeta {
            scope: "knowledge".to_string(),
            label: "Knowledge".to_string(),
            icon: "doc.text".to_string(),
        },
        ToolScopeMeta {
            scope: "workspace_search".to_string(),
            label: "Context Fabric".to_string(),
            icon: "sparkles".to_string(),
        },
        ToolScopeMeta {
            scope: "calendar".to_string(),
            label: "Calendar".to_string(),
            icon: "calendar".to_string(),
        },
        ToolScopeMeta {
            scope: "reminders".to_string(),
            label: "Reminders".to_string(),
            icon: "checklist".to_string(),
        },
        ToolScopeMeta {
            scope: "mail_read".to_string(),
            label: "Mail (Read)".to_string(),
            icon: "envelope".to_string(),
        },
        ToolScopeMeta {
            scope: "recordings".to_string(),
            label: "Recordings".to_string(),
            icon: "waveform".to_string(),
        },
        ToolScopeMeta {
            scope: "sheets".to_string(),
            label: "Sheets".to_string(),
            icon: "tablecells".to_string(),
        },
        ToolScopeMeta {
            scope: "custom_apps".to_string(),
            label: "Custom Apps".to_string(),
            icon: "app.dashed".to_string(),
        },
        ToolScopeMeta {
            scope: "connectors".to_string(),
            label: "MCP Connectors".to_string(),
            icon: "puzzlepiece.extension".to_string(),
        },
    ]
}

pub fn event_status_meta(status: &str) -> EventStatusMeta {
    let (label, tone, icon) = match status {
        "fired" => ("Fired".to_string(), "done", "bolt.fill"),
        "dry_run" => ("Dry Run".to_string(), "accent", "flask"),
        "filtered" => (
            "Filtered".to_string(),
            "neutral",
            "line.3.horizontal.decrease.circle",
        ),
        "deduped" => ("Deduped".to_string(), "neutral", "doc.on.doc"),
        "rate_limited" => (
            "Rate Limited".to_string(),
            "human",
            "gauge.with.dots.needle.33percent",
        ),
        "loop_blocked" => ("Loop Guard".to_string(), "blocked", "hand.raised.fill"),
        "error" => (
            "Error".to_string(),
            "blocked",
            "exclamationmark.triangle.fill",
        ),
        other => (capitalize_words(other), "neutral", "circle"),
    };
    EventStatusMeta {
        label,
        tone: tone.to_string(),
        icon: icon.to_string(),
    }
}

pub fn default_sample_payload_json(kind: &str) -> &'static str {
    match kind {
        "recording_finished" => {
            "{\n  \"title\": \"Weekly Architecture Sync\",\n  \"source_kind\": \"meeting\",\n  \"duration_sec\": 1800,\n  \"summary\": \"Agreed to ship Automations v1 and follow up with Julia on Q4 milestones.\"\n}"
        }
        "calendar_upcoming" | "calendar_ended" => {
            "{\n  \"title\": \"Design Review with Julia\",\n  \"calendar_name\": \"Work\",\n  \"attendees\": \"Julia, Liam\",\n  \"notes\": \"Review Q4 roadmap and open action items\"\n}"
        }
        "mail_matched" => {
            "{\n  \"from_email\": \"receipts@airline.test\",\n  \"from_name\": \"Airline Receipts\",\n  \"subject\": \"Flight confirmation SFO -> SEA\",\n  \"source_folder\": \"INBOX\",\n  \"target_folder\": \"Receipts\",\n  \"action\": \"move\",\n  \"reason\": \"Travel receipt detected\"\n}"
        }
        "pr_event" => {
            "{\n  \"event_type\": \"ci_failed\",\n  \"repo\": \"liamphmurphy/vesper\",\n  \"pr_number\": 758,\n  \"title\": \"feat: automations and context fabric\"\n}"
        }
        "knowledge_updated" => {
            "{\n  \"path\": \"Projects/Vesper/Roadmap\",\n  \"title\": \"Roadmap\",\n  \"tags\": \"roadmap, priority\"\n}"
        }
        _ => {
            "{\n  \"event_type\": \"custom\",\n  \"source\": \"dry-run\",\n  \"message\": \"Sample webhook payload\"\n}"
        }
    }
}

pub fn api_route_path(route: &str, id: Option<&str>) -> Result<String, String> {
    let escaped = percent_encode_path_segment(id.unwrap_or_default());
    match route {
        "triggers" => Ok("/automations/triggers".to_string()),
        "trigger" => Ok(format!("/automations/triggers/{escaped}")),
        "rotate_secret" => Ok(format!("/automations/triggers/{escaped}/rotate-secret")),
        "test_trigger" => Ok(format!("/automations/triggers/{escaped}/test")),
        "events" => Ok("/automations/events".to_string()),
        "templates" => Ok("/automations/templates".to_string()),
        "install_template" => Ok(format!("/automations/templates/{escaped}/install")),
        other => Err(format!("unknown automations route: {other}")),
    }
}

#[derive(Deserialize)]
struct KindReq {
    kind: String,
}

#[derive(Deserialize)]
struct OptKindReq {
    kind: Option<String>,
}

#[derive(Deserialize)]
struct OptOpReq {
    op: Option<String>,
}

#[derive(Deserialize)]
struct StatusReq {
    status: String,
}

#[derive(Deserialize)]
struct RouteReq {
    route: String,
    #[serde(default)]
    id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PeAutoFieldSpec {
    pub key: String,
    pub label: String,
    pub placeholder: String,
    pub multiline: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PeAutoTriggerKindMeta {
    pub kind: String,
    pub label: String,
    pub short_label: String,
    pub icon: String,
    pub summary: String,
    pub untrusted: bool,
    pub filter_fields: Vec<PeAutoFieldSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PeAutoActionKindMeta {
    pub kind: String,
    pub label: String,
    pub icon: String,
    pub summary: String,
    pub approval_gated: bool,
    pub param_fields: Vec<PeAutoFieldSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PeAutoConditionOpMeta {
    pub op: String,
    pub label: String,
    pub needs_field: bool,
    pub field_label: String,
    pub field_placeholder: String,
    pub value_label: String,
    pub value_placeholder: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PeAutoToolScopeMeta {
    pub scope: String,
    pub label: String,
    pub icon: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PeAutoEventStatusMeta {
    pub label: String,
    pub tone: String,
    pub icon: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PeAutoCatalog {
    pub event_trigger_kinds: Vec<PeAutoTriggerKindMeta>,
    pub action_kinds: Vec<PeAutoActionKindMeta>,
    pub condition_ops: Vec<PeAutoConditionOpMeta>,
    pub tool_scopes: Vec<PeAutoToolScopeMeta>,
}

fn to_pe_auto_field(f: FieldSpec) -> PeAutoFieldSpec {
    PeAutoFieldSpec {
        key: f.key,
        label: f.label,
        placeholder: f.placeholder,
        multiline: f.multiline,
    }
}

fn to_pe_auto_trigger(t: TriggerKindMeta) -> PeAutoTriggerKindMeta {
    PeAutoTriggerKindMeta {
        kind: t.kind,
        label: t.label,
        short_label: t.short_label,
        icon: t.icon,
        summary: t.summary,
        untrusted: t.untrusted,
        filter_fields: t.filter_fields.into_iter().map(to_pe_auto_field).collect(),
    }
}

fn to_pe_auto_action(a: ActionKindMeta) -> PeAutoActionKindMeta {
    PeAutoActionKindMeta {
        kind: a.kind,
        label: a.label,
        icon: a.icon,
        summary: a.summary,
        approval_gated: a.approval_gated,
        param_fields: a.param_fields.into_iter().map(to_pe_auto_field).collect(),
    }
}

#[uniffi::export]
pub fn pe_auto_route_path(route: String, id: Option<String>) -> Option<String> {
    api_route_path(&route, id.as_deref()).ok()
}

#[uniffi::export]
pub fn pe_auto_catalog() -> PeAutoCatalog {
    PeAutoCatalog {
        event_trigger_kinds: event_trigger_kinds()
            .into_iter()
            .map(to_pe_auto_trigger)
            .collect(),
        action_kinds: action_kinds().into_iter().map(to_pe_auto_action).collect(),
        condition_ops: condition_ops()
            .into_iter()
            .map(|c| PeAutoConditionOpMeta {
                op: c.op,
                label: c.label,
                needs_field: c.needs_field,
                field_label: c.field_label,
                field_placeholder: c.field_placeholder,
                value_label: c.value_label,
                value_placeholder: c.value_placeholder,
            })
            .collect(),
        tool_scopes: tool_scopes()
            .into_iter()
            .map(|s| PeAutoToolScopeMeta {
                scope: s.scope,
                label: s.label,
                icon: s.icon,
            })
            .collect(),
    }
}

#[uniffi::export]
pub fn pe_auto_trigger_meta(kind: String) -> PeAutoTriggerKindMeta {
    to_pe_auto_trigger(trigger_meta(&kind))
}

#[uniffi::export]
pub fn pe_auto_action_meta(kind: Option<String>) -> Option<PeAutoActionKindMeta> {
    action_meta(kind.as_deref()).map(to_pe_auto_action)
}

#[uniffi::export]
pub fn pe_auto_condition_op_label(op: Option<String>) -> String {
    condition_op_label(op.as_deref())
}

#[uniffi::export]
pub fn pe_auto_event_status_meta(status: String) -> PeAutoEventStatusMeta {
    let m = event_status_meta(&status);
    PeAutoEventStatusMeta {
        label: m.label,
        tone: m.tone,
        icon: m.icon,
    }
}

#[uniffi::export]
pub fn pe_auto_sample_payload_json(kind: String) -> String {
    default_sample_payload_json(&kind).to_string()
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "automations.catalog" => serde_json::to_string(&serde_json::json!({
            "eventTriggerKinds": event_trigger_kinds(),
            "actionKinds": action_kinds(),
            "conditionOps": condition_ops(),
            "toolScopes": tool_scopes(),
        }))
        .map_err(|e| e.to_string()),
        "automations.trigger_meta" => {
            let req: KindReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&trigger_meta(&req.kind)).map_err(|e| e.to_string())
        }
        "automations.action_meta" => {
            let req: OptKindReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({
                "meta": action_meta(req.kind.as_deref())
            }))
            .map_err(|e| e.to_string())
        }
        "automations.condition_op_label" => {
            let req: OptOpReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({
                "label": condition_op_label(req.op.as_deref())
            }))
            .map_err(|e| e.to_string())
        }
        "automations.event_status_meta" => {
            let req: StatusReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&event_status_meta(&req.status)).map_err(|e| e.to_string())
        }
        "automations.sample_payload" => {
            let req: KindReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({
                "json": default_sample_payload_json(&req.kind)
            }))
            .map_err(|e| e.to_string())
        }
        "automations.route_path" => {
            let req: RouteReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let path = api_route_path(&req.route, req.id.as_deref())?;
            serde_json::to_string(&serde_json::json!({ "path": path })).map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown automations op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exposes_complete_catalog_and_fallbacks() {
        assert_eq!(event_trigger_kinds().len(), 7);
        assert_eq!(action_kinds().len(), 7);
        assert_eq!(condition_ops().len(), 6);
        assert_eq!(tool_scopes().len(), 9);

        assert!(trigger_meta("webhook").untrusted);
        assert_eq!(trigger_meta("schedule").label, "Schedule");
        assert_eq!(trigger_meta("unknown").kind, "chat");

        assert!(
            action_meta(Some("propose_mail_draft"))
                .unwrap()
                .approval_gated
        );
        assert!(action_meta(Some("")).is_none());
        assert!(action_meta(None).is_none());

        assert_eq!(condition_op_label(Some("matches")), "Regex matches");
        assert_eq!(condition_op_label(Some("custom")), "custom");
        assert_eq!(condition_op_label(None), "contains");

        let fired = event_status_meta("fired");
        assert_eq!(fired.label, "Fired");
        assert_eq!(fired.tone, "done");
        assert_eq!(event_status_meta("loop_blocked").label, "Loop Guard");
        assert_eq!(event_status_meta("queued").label, "Queued");

        let payload: serde_json::Value =
            serde_json::from_str(default_sample_payload_json("pr_event")).unwrap();
        assert_eq!(payload["pr_number"], 758);
    }
}
