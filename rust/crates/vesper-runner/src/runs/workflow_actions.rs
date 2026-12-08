//! Port of `server/internal/runs/workflow_actions.go`: a workflow's branch
//! nodes (deterministic conditions) and action nodes (deterministic cross-app
//! effects).
//!
//! The services an action calls aren't ported yet, so each joins as a narrow
//! stand-in trait on [`WorkflowSeams`](super::workflow::WorkflowSeams):
//! [`WorkflowCalendar`] (Go `calendar.Service`), [`WorkflowMail`]
//! (`mail.Service`), [`WorkflowSheets`] (`sheets.Service`),
//! [`WorkflowCustomApps`] (`customapps.Service.QuerySQL`) and
//! [`WebhookSender`] (`usersecrets.SafeTransport` with an `http.Client`). The
//! wiki write is [`WorkflowWiki`](super::workflow::WorkflowWiki). Without an
//! implementation the action fails its step with "isn't available to this
//! process", as Go does when its service is nil.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::LazyLock;
use std::time::Duration;

use chrono::{DateTime, NaiveDate, NaiveDateTime, SecondsFormat, TimeDelta, TimeZone, Utc};
use futures_util::future::BoxFuture;
use regex::Regex;
use serde_json::{Value, json};
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::gocompat::go_quote;

use super::truncate;
use super::workflow::{WikiMode, WikiSave, WorkflowEngine, parents_output};
use super::workflow_graph::{
    NODE_GATE, WORKFLOW_CHECK_PASSED, WorkflowGraph, WorkflowNode, equal_fold,
    render_workflow_template, walk_workflow, workflow_parents,
};
use crate::store::models::{ChatSession, WorkflowRun};
use crate::store::workflows::LatestWorkflowStepsRow;

/// What an effect service learns of the automation that called it (Go
/// `AutomationCausation`, `automations.go`, not ported yet; Go carries it in
/// the context). Passed explicitly to the stand-in traits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffectCausation {
    pub depth: i32,
    pub origin_run_id: Uuid,
    pub untrusted: bool,
}

/// Go's `automationCausationForRun`.
pub(super) fn automation_causation_for_run(run: &WorkflowRun) -> EffectCausation {
    EffectCausation {
        depth: run.causation_depth.max(1),
        origin_run_id: run.id,
        untrusted: run.untrusted_input,
    }
}

/// An item an effect service created.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreatedItem {
    pub id: Uuid,
    pub title: String,
}

/// Go's `calendar.CreateReminderInput`.
#[derive(Clone, Debug)]
pub struct CreateReminderInput {
    pub list_name: String,
    pub title: String,
    pub notes: String,
    pub due_at: Option<DateTime<Utc>>,
    pub priority: i64,
}

/// Go's `calendar.CreateProposalInput`.
#[derive(Clone, Debug)]
pub struct CreateProposalInput {
    pub session_id: Option<Uuid>,
    pub kind: String,
    pub payload: Value,
    pub reason: String,
}

/// The calendar operations a workflow action calls (Go `calendar.Service`
/// `CreateReminder`, `CreateProposal`). A stand-in until that domain is
/// ported. Errors that are `AppError::Invalid` or `Conflict` fail the step;
/// any other error is retried on the next sweep.
pub trait WorkflowCalendar: Send + Sync {
    fn create_reminder<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        causation: &'a EffectCausation,
        input: CreateReminderInput,
    ) -> BoxFuture<'a, Result<CreatedItem, AppError>>;

    /// Returns the proposal's id.
    fn create_proposal<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        causation: &'a EffectCausation,
        input: CreateProposalInput,
    ) -> BoxFuture<'a, Result<Uuid, AppError>>;
}

/// Go's `mail.DraftInput`.
#[derive(Clone, Debug)]
pub struct DraftInput {
    pub session_id: Option<Uuid>,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub subject: String,
    pub body_text: String,
    pub reason: String,
}

/// The mail operation a workflow action calls (Go `mail.Service.ProposeDraft`,
/// which stages an approval-gated draft). A stand-in until that domain is
/// ported.
pub trait WorkflowMail: Send + Sync {
    fn propose_draft<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        causation: &'a EffectCausation,
        input: DraftInput,
    ) -> BoxFuture<'a, Result<CreatedItem, AppError>>;
}

/// The part of Go's `sheets.Sheet` an append reads: its name and the
/// references (like `B7`) of its cells.
#[derive(Clone, Debug, Default)]
pub struct WorkflowSheet {
    pub name: String,
    pub cell_refs: Vec<String>,
}

/// The part of Go's `sheets.WorkbookDetail` an append reads.
#[derive(Clone, Debug, Default)]
pub struct WorkflowWorkbook {
    pub title: String,
    pub version: i64,
    pub sheets: Vec<WorkflowSheet>,
}

/// Go's `sheets.SheetOp` (always `set_cell` here).
#[derive(Clone, Debug)]
pub struct SheetOp {
    pub op: String,
    pub sheet: String,
    pub cell: String,
    pub raw: String,
}

/// The sheets operations a workflow action calls (Go `sheets.Service`
/// `ListWorkbooks`, `GetWorkbook`, `MutateWorkbook`). A stand-in until that
/// domain is ported.
pub trait WorkflowSheets: Send + Sync {
    /// The workspace's workbooks as (id, title).
    fn list_workbooks<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
    ) -> BoxFuture<'a, Result<Vec<(Uuid, String)>, AppError>>;

    fn get_workbook<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
    ) -> BoxFuture<'a, Result<WorkflowWorkbook, AppError>>;

    fn mutate_workbook<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        causation: &'a EffectCausation,
        id: Uuid,
        base_version: i64,
        ops: Vec<SheetOp>,
    ) -> BoxFuture<'a, Result<(), AppError>>;
}

/// What a Custom App SQL statement returned (Go `customapps` query result):
/// its change count and its JSON encoding.
#[derive(Clone, Debug)]
pub struct CustomAppSqlResult {
    pub changes: i64,
    pub json: Value,
}

/// The Custom Apps operation a workflow action calls (Go
/// `customapps.Service.QuerySQL`). A stand-in until that domain is ported.
pub trait WorkflowCustomApps: Send + Sync {
    fn query_sql<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        causation: &'a EffectCausation,
        slug: &'a str,
        sql: &'a str,
    ) -> BoxFuture<'a, Result<CustomAppSqlResult, AppError>>;
}

/// A webhook's response: its status and the start of its body.
#[derive(Clone, Debug)]
pub struct WebhookResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

/// Sends an `http_webhook` request (Go builds an `http.Client` over
/// `usersecrets.SafeTransport`, which refuses private addresses at dial time,
/// and refuses redirects). A stand-in until `usersecrets` is ported. An
/// implementation must refuse redirects and private destinations; the `Err`
/// text goes into the step's failure ("Webhook request failed: …").
pub trait WebhookSender: Send + Sync {
    fn send<'a>(
        &'a self,
        method: &'a str,
        url: &'a str,
        content_type: &'a str,
        user_agent: &'a str,
        body: String,
    ) -> BoxFuture<'a, Result<WebhookResponse, String>>;
}

/// Evaluates a branch node's condition deterministically against upstream
/// output or JSON dot-path fields. Returns `(out, reason)`: `out` is "true",
/// "false" or a matched value on line 1 followed by a short human-readable
/// explanation; a non-empty `reason` fails the step.
pub(super) fn evaluate_branch_node(
    run: &WorkflowRun,
    g: &WorkflowGraph,
    n: &WorkflowNode,
    vars: &HashMap<String, String>,
    rows: &[LatestWorkflowStepsRow],
) -> (String, String) {
    let c = &n.config;
    let mut op = c.condition_op.trim();
    if op.is_empty() {
        op = "contains";
    }

    // Determine the text or structured payload being inspected.
    let mut subject = parents_output(g, &n.id, rows);
    let field = c.condition_field.trim();
    if !field.is_empty()
        && op != "json_field"
        && let Some(v) = vars.get(field)
    {
        subject = v.clone();
    }
    let want = render_workflow_template(&c.condition_value, vars);

    let cmp_text = |a: &str, b: &str| -> (String, String) {
        if c.case_sensitive {
            (a.to_owned(), b.to_owned())
        } else {
            (a.to_lowercase(), b.to_lowercase())
        }
    };

    match op {
        "contains" => {
            let (a, b) = cmp_text(&subject, &want);
            let matched = !b.is_empty() && a.contains(&b);
            (
                format!("{matched}\nchecked contains({})", go_quote(&want)),
                String::new(),
            )
        }
        "not_contains" => {
            let (a, b) = cmp_text(&subject, &want);
            let matched = b.is_empty() || !a.contains(&b);
            (
                format!("{matched}\nchecked not_contains({})", go_quote(&want)),
                String::new(),
            )
        }
        "equals" => {
            let (a, b) = cmp_text(subject.trim(), want.trim());
            (
                format!("{}\nchecked equals({})", a == b, go_quote(&want)),
                String::new(),
            )
        }
        "matches" => {
            let mut pattern = want.clone();
            if !c.case_sensitive && !pattern.starts_with("(?i)") {
                pattern = format!("(?i){pattern}");
            }
            match Regex::new(&pattern) {
                Err(e) => (
                    String::new(),
                    format!("Invalid regex {}: {e}", go_quote(&want)),
                ),
                Ok(re) => (
                    format!(
                        "{}\nchecked matches({})",
                        re.is_match(&subject),
                        go_quote(&want)
                    ),
                    String::new(),
                ),
            }
        }
        "json_field" => {
            let path = c.condition_field.trim();
            let (mut val, mut found) = extract_json_dot_path(&subject, path);
            if !found {
                // Also try parsing run.Input JSON payload if parent output wasn't JSON.
                (val, found) = extract_json_dot_path(&run.input, path);
            }
            if want.is_empty() {
                // Non-empty truthy check + emit value for switch/match:<value> edges.
                let lower = val.to_lowercase();
                let truthy = found
                    && !val.trim().is_empty()
                    && lower != "false"
                    && val != "0"
                    && val != "null";
                if found && !val.trim().is_empty() && lower != "true" && lower != "false" {
                    return (
                        format!(
                            "{}\nfield {} = {}",
                            val.trim(),
                            c.condition_field,
                            go_quote(&val)
                        ),
                        String::new(),
                    );
                }
                return (
                    format!("{truthy}\nfield {} = {}", c.condition_field, go_quote(&val)),
                    String::new(),
                );
            }
            let (a, b) = cmp_text(val.trim(), want.trim());
            let matched = found && a == b;
            (
                format!(
                    "{matched}\nfield {} = {} (want {})",
                    c.condition_field,
                    go_quote(&val),
                    go_quote(&want)
                ),
                String::new(),
            )
        }
        "check_passed" => {
            let target = c.condition_field.trim();
            let passed = rows.iter().any(|r| {
                (target.is_empty() || r.node_id == target)
                    && r.check_result == WORKFLOW_CHECK_PASSED
            });
            (format!("{passed}\nchecked verdict"), String::new())
        }
        _ => (
            String::new(),
            format!("Unknown branch condition operator {}.", go_quote(op)),
        ),
    }
}

/// Extracts a JSON field along a dot-separated path (e.g. "receipt.category")
/// even when JSON is embedded inside a fenced markdown block or structured
/// trigger payload.
pub(super) fn extract_json_dot_path(raw: &str, dot_path: &str) -> (String, bool) {
    if dot_path.is_empty() {
        return (String::new(), false);
    }
    let doc: Value = match serde_json::from_str(raw.trim()) {
        Ok(v) => v,
        Err(_) => {
            // Try extracting the first JSON object embedded in text/markdown.
            let (Some(start), Some(end)) = (raw.find('{'), raw.rfind('}')) else {
                return (String::new(), false);
            };
            if end <= start {
                return (String::new(), false);
            }
            match serde_json::from_str(&raw[start..=end]) {
                Ok(v) => v,
                Err(_) => return (String::new(), false),
            }
        }
    };
    let mut cur = &doc;
    for seg in dot_path.split('.') {
        let seg = seg.trim();
        if seg.is_empty() {
            continue;
        }
        match cur {
            Value::Object(m) => match m.get(seg) {
                Some(next) => cur = next,
                None => return (String::new(), false),
            },
            _ => return (String::new(), false),
        }
    }
    match cur {
        Value::Null => (String::new(), false),
        Value::String(s) => (s.clone(), true),
        Value::Bool(b) => (b.to_string(), true),
        Value::Number(n) => (n.as_f64().map_or_else(|| n.to_string(), format_float), true),
        other => (go_json_marshal(other), true),
    }
}

/// Go's `strconv.FormatFloat(v, 'f', -1, 64)`.
fn format_float(v: f64) -> String {
    format!("{v}")
}

/// Go's `json.Marshal` of a decoded value: it escapes `<`, `>`, `&` and the
/// line separators.
fn go_json_marshal(v: &Value) -> String {
    let s = serde_json::to_string(v).unwrap_or_default();
    s.replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

/// Go's `fmt.Sprint` of a decoded JSON value.
fn go_sprint(v: &Value) -> String {
    match v {
        Value::Null => "<nil>".to_owned(),
        Value::Bool(b) => b.to_string(),
        Value::String(s) => s.clone(),
        Value::Number(n) => n.as_f64().map_or_else(|| n.to_string(), go_float_v),
        Value::Array(a) => {
            let parts: Vec<String> = a.iter().map(go_sprint).collect();
            format!("[{}]", parts.join(" "))
        }
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .into_iter()
                .map(|k| format!("{k}:{}", go_sprint(&m[k])))
                .collect();
            format!("map[{}]", parts.join(" "))
        }
    }
}

/// Go's `%v` of a `float64` (`%g` with the shortest representation, switching
/// to an exponent below 1e-4 and from 1e21).
fn go_float_v(f: f64) -> String {
    if f == 0.0 {
        return "0".to_owned();
    }
    let sci = format!("{f:e}");
    let (mant, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    if !(-4..21).contains(&exp) {
        let sign = if exp < 0 { '-' } else { '+' };
        return format!("{mant}e{sign}{:02}", exp.abs());
    }
    format!("{f}")
}

/// Whether a deterministic action mutates workspace data directly or sends
/// data to an external endpoint without its own approval-staging mechanism.
pub(super) fn is_dangerous_action_kind(kind: &str) -> bool {
    matches!(
        kind.trim(),
        "export_knowledge" | "custom_app_sql" | "append_sheet_row" | "http_webhook"
    )
}

/// Whether `node_id` has an ancestor human gate that has completed with an
/// "approved" decision in this run.
fn has_approved_ancestor_gate(
    g: &WorkflowGraph,
    node_id: &str,
    rows: &[LatestWorkflowStepsRow],
) -> bool {
    let ancestors = walk_workflow(&workflow_parents(g), node_id);
    let approved: HashSet<&str> = rows
        .iter()
        .filter(|r| r.state == "done" && r.decision == "approved")
        .map(|r| r.node_id.as_str())
        .collect();
    g.nodes.iter().any(|o| {
        o.typ == NODE_GATE && ancestors.contains(&o.id) && approved.contains(o.id.as_str())
    })
}

/// What an effect that failed means for the step: a problem with what the
/// workflow asked for fails it (the reason), anything else is an outage
/// retried on the next sweep (Go `workflowEffectError` and `workflowInternal`).
pub(super) fn effect_failure(what: &str, err: AppError) -> Result<(String, String), AppError> {
    if matches!(err, AppError::Invalid { .. } | AppError::Conflict { .. }) {
        Ok((String::new(), format!("Couldn't create {what}: {err}")))
    } else {
        Err(err)
    }
}

/// A reason that fails the step: `("", reason)`.
fn fail(reason: impl Into<String>) -> Result<(String, String), AppError> {
    Ok((String::new(), reason.into()))
}

static CELL_ROW_RE: LazyLock<Regex> = LazyLock::new(|| {
    // The pattern is a literal that compiles.
    #[allow(clippy::expect_used)]
    Regex::new(r"^[A-Za-z]+(\d+)$").expect("cell row pattern")
});

impl WorkflowEngine {
    /// Runs a deterministic non-LLM cross-app action node. Returns
    /// `(result, reason)`; a non-empty reason fails the step.
    pub(super) async fn execute_action_node(
        &self,
        chat: &ChatSession,
        run: &WorkflowRun,
        g: &WorkflowGraph,
        n: &WorkflowNode,
        vars: &HashMap<String, String>,
        rows: &[LatestWorkflowStepsRow],
    ) -> Result<(String, String), AppError> {
        let action_kind = n.config.action_kind.trim();
        if run.untrusted_input
            && is_dangerous_action_kind(action_kind)
            && !has_approved_ancestor_gate(g, &n.id, rows)
        {
            return fail(format!(
                "Action {} requires an approved human gate on runs triggered by untrusted input.",
                go_quote(action_kind)
            ));
        }
        let causation = automation_causation_for_run(run);

        let param = |key: &str| -> String {
            n.config
                .action_params
                .get(key)
                .map_or_else(String::new, |v| {
                    render_workflow_template(v, vars).trim().to_owned()
                })
        };
        let mut parent_text = parents_output(g, &n.id, rows).trim().to_owned();
        if !n.config.prompt.trim().is_empty() {
            parent_text = render_workflow_template(&n.config.prompt, vars)
                .trim()
                .to_owned();
        }
        let ws = run.workspace_id;
        let user = run.user_id;
        let title_template = || {
            render_workflow_template(&n.config.title, vars)
                .trim()
                .to_owned()
        };

        match action_kind {
            "create_reminder" => {
                let mut title = param("title");
                if title.is_empty() {
                    title = title_template();
                }
                if title.is_empty() {
                    return fail("Reminder title came out empty.");
                }
                let mut notes = param("notes");
                if notes.is_empty() {
                    notes = parent_text;
                }
                let list_name = param("list_name");
                let mut due_at = None;
                let raw_due = param("due_at");
                if !raw_due.is_empty()
                    && let Some(parsed) = parse_action_time(&raw_due, Utc::now())
                {
                    due_at = Some(parsed);
                }
                // Go ignores Atoi's error: an unreadable priority is 0.
                let mut priority: i64 = param("priority").parse().unwrap_or(0);
                if !(0..=9).contains(&priority) {
                    priority = 0;
                }
                let Some(cal) = &self.seams.calendar else {
                    return fail("Calendar isn't available to this process.");
                };
                match cal
                    .create_reminder(
                        ws,
                        user,
                        &causation,
                        CreateReminderInput {
                            list_name,
                            title: truncate(&title, 300),
                            notes: truncate(&notes, 4000),
                            due_at,
                            priority,
                        },
                    )
                    .await
                {
                    Ok(rem) => Ok((
                        format!("Created reminder {} ({})", go_quote(&rem.title), rem.id),
                        String::new(),
                    )),
                    Err(e) => effect_failure("the reminder", e),
                }
            }

            "append_sheet_row" => {
                let Some(sheets) = &self.seams.sheets else {
                    return fail("Sheets aren't available to this process.");
                };
                let raw_title = param("workbook_title");
                let wb_id = match resolve_action_workbook_id(
                    sheets.as_ref(),
                    ws,
                    user,
                    &param("workbook_id"),
                    &raw_title,
                )
                .await?
                {
                    Ok(id) => id,
                    Err(reason) => return fail(reason),
                };
                let detail = match sheets.get_workbook(ws, user, wb_id).await {
                    Ok(d) => d,
                    Err(e) => return effect_failure("the sheet workbook", e),
                };
                let mut sheet_name = param("sheet_name");
                if sheet_name.is_empty()
                    && let Some(first) = detail.sheets.first()
                {
                    sheet_name = first.name.clone();
                }
                if sheet_name.is_empty() {
                    return fail("The workbook has no sheets to append to.");
                }
                let Some(target) = detail
                    .sheets
                    .iter()
                    .find(|s| equal_fold(&s.name, &sheet_name))
                else {
                    return fail(format!(
                        "Sheet {} wasn't found in workbook {}.",
                        go_quote(&sheet_name),
                        go_quote(&detail.title)
                    ));
                };
                let sheet_name = target.name.clone();
                let vals = parse_action_row_values(&param("values"), &parent_text);
                if vals.is_empty() {
                    return fail("No row values were provided to append.");
                }
                let next_row = next_empty_sheet_row(target);
                let ops: Vec<SheetOp> = vals
                    .iter()
                    .enumerate()
                    .map(|(i, v)| SheetOp {
                        op: "set_cell".to_owned(),
                        sheet: sheet_name.clone(),
                        cell: format!("{}{next_row}", sheet_col_name(i)),
                        raw: v.clone(),
                    })
                    .collect();
                if let Err(e) = sheets
                    .mutate_workbook(ws, user, &causation, wb_id, detail.version, ops)
                    .await
                {
                    return effect_failure("the sheet row", e);
                }
                Ok((
                    format!(
                        "Appended row {next_row} to {} / {sheet_name} ({} cells)",
                        detail.title,
                        vals.len()
                    ),
                    String::new(),
                ))
            }

            "propose_mail_draft" => {
                let mut subject = param("subject");
                if subject.is_empty() {
                    subject = title_template();
                }
                if subject.is_empty() {
                    return fail("Mail draft subject came out empty.");
                }
                let mut body = param("body");
                if body.is_empty() {
                    body = parent_text;
                }
                let to = split_addresses(&param("to"));
                let cc = split_addresses(&param("cc"));
                let mut reason = param("reason");
                if reason.is_empty() {
                    reason = format!("Staged by automation workflow: {}", run.name);
                }
                let Some(mail) = &self.seams.mail else {
                    return fail("Mail isn't available to this process.");
                };
                match mail
                    .propose_draft(
                        ws,
                        user,
                        &causation,
                        DraftInput {
                            session_id: Some(chat.id),
                            to,
                            cc,
                            subject: truncate(&subject, 240),
                            body_text: body,
                            reason,
                        },
                    )
                    .await
                {
                    Ok(draft) => Ok((
                        format!(
                            "Staged approval-gated mail draft {} ({})",
                            go_quote(&draft.title),
                            draft.id
                        ),
                        String::new(),
                    )),
                    Err(e) => effect_failure("the mail draft", e),
                }
            }

            "propose_calendar_event" => {
                let mut title = param("title");
                if title.is_empty() {
                    title = title_template();
                }
                if title.is_empty() {
                    return fail("Proposed calendar event title came out empty.");
                }
                let now = Utc::now();
                let mut start_at = truncate_to(now + TimeDelta::hours(1), 15 * 60);
                let raw_start = param("start_at");
                if !raw_start.is_empty()
                    && let Some(parsed) = parse_action_time(&raw_start, now)
                {
                    start_at = parsed;
                }
                let mut end_at = start_at + TimeDelta::minutes(30);
                let raw_end = param("end_at");
                if !raw_end.is_empty()
                    && let Some(parsed) = parse_action_time(&raw_end, start_at)
                    && parsed > start_at
                {
                    end_at = parsed;
                }
                let mut notes = param("notes");
                if notes.is_empty() {
                    notes = parent_text;
                }
                let payload = json!({
                    "title": truncate(&title, 240),
                    "start_at": start_at.to_rfc3339_opts(SecondsFormat::Secs, true),
                    "end_at": end_at.to_rfc3339_opts(SecondsFormat::Secs, true),
                    "location": param("location"),
                    "notes": truncate(&notes, 4000),
                    "calendar_name": param("calendar_name"),
                });
                let mut reason = param("reason");
                if reason.is_empty() {
                    reason = format!("Proposed by automation workflow: {}", run.name);
                }
                let Some(cal) = &self.seams.calendar else {
                    return fail("Calendar isn't available to this process.");
                };
                match cal
                    .create_proposal(
                        ws,
                        user,
                        &causation,
                        CreateProposalInput {
                            session_id: Some(chat.id),
                            kind: "create_event".to_owned(),
                            payload,
                            reason,
                        },
                    )
                    .await
                {
                    Ok(id) => Ok((
                        format!(
                            "Staged approval-gated calendar proposal {} ({id})",
                            go_quote(&title)
                        ),
                        String::new(),
                    )),
                    Err(e) => effect_failure("the calendar event proposal", e),
                }
            }

            "export_knowledge" => {
                let Some(wiki) = &self.seams.wiki else {
                    return fail("Knowledge isn't available to this process.");
                };
                let mut page_path = param("path");
                if page_path.is_empty() {
                    page_path = render_workflow_template(&n.config.path, vars)
                        .trim()
                        .to_owned();
                }
                if page_path.is_empty() {
                    return fail("Knowledge export path came out empty.");
                }
                let mut body = param("body");
                if body.is_empty() {
                    body = parent_text;
                }
                if body.trim().is_empty() {
                    return fail("There was nothing to export to Knowledge.");
                }
                let mode = if equal_fold(&param("mode"), "append")
                    || equal_fold(&n.config.mode, "append")
                {
                    WikiMode::Append
                } else {
                    WikiMode::Replace
                };
                match wiki
                    .save_as_user(
                        ws,
                        user,
                        &causation,
                        WikiSave {
                            path: page_path,
                            body,
                            mode,
                            note: format!("Automation: {}", run.name),
                        },
                    )
                    .await
                {
                    Ok(path) => Ok((format!("Exported Knowledge page {path}"), String::new())),
                    Err(e) => effect_failure("the Knowledge page", e),
                }
            }

            "custom_app_sql" => {
                let Some(apps) = &self.seams.custom_apps else {
                    return fail("Custom Apps aren't available to this process.");
                };
                let slug = param("slug");
                let sql_stmt = param("sql");
                if slug.is_empty() || sql_stmt.is_empty() {
                    return fail("custom_app_sql requires both slug and sql.");
                }
                match apps.query_sql(ws, user, &causation, &slug, &sql_stmt).await {
                    Ok(res) => {
                        // Go ignores the marshal error: a decoded value always encodes.
                        let out = go_json_marshal(&res.json);
                        Ok((
                            format!(
                                "Executed SQL on {slug} ({} changes)\n{}",
                                res.changes,
                                truncate(&out, 2000)
                            ),
                            String::new(),
                        ))
                    }
                    Err(e) => effect_failure("the Custom App SQL action", e),
                }
            }

            "http_webhook" => {
                let raw_url = param("url");
                if let Err(msg) = validate_action_webhook_url(&raw_url) {
                    return fail(msg);
                }
                let mut method = param("method").to_uppercase();
                if method.is_empty() {
                    method = "POST".to_owned();
                }
                if method != "POST" && method != "PUT" && method != "PATCH" {
                    return fail("http_webhook method must be POST, PUT, or PATCH.");
                }
                let mut payload_body = param("body");
                if payload_body.is_empty() {
                    payload_body = json!({
                        "workflow": run.name,
                        "run_id": run.id,
                        "node_id": n.id,
                        "output": parent_text,
                    })
                    .to_string();
                }
                let mut content_type = param("content_type");
                if content_type.is_empty() {
                    content_type = "application/json".to_owned();
                }
                let Some(sender) = &self.seams.webhook else {
                    return fail("Webhooks aren't available to this process.");
                };
                let sent = tokio::time::timeout(
                    Duration::from_secs(15),
                    sender.send(
                        &method,
                        &raw_url,
                        &content_type,
                        "Vesper-Automations/1.0",
                        payload_body,
                    ),
                )
                .await;
                let resp = match sent {
                    Ok(Ok(r)) => r,
                    Ok(Err(e)) => return fail(format!("Webhook request failed: {e}")),
                    Err(_) => {
                        return fail("Webhook request failed: context deadline exceeded");
                    }
                };
                let limit = resp.body.len().min(2048);
                let resp_text = String::from_utf8_lossy(&resp.body[..limit]);
                let resp_text = resp_text.trim();
                if resp.status >= 400 {
                    return fail(format!(
                        "Webhook returned HTTP {}: {resp_text}",
                        resp.status
                    ));
                }
                Ok((
                    format!("Webhook HTTP {}: {}", resp.status, truncate(resp_text, 500)),
                    String::new(),
                ))
            }

            _ => fail(format!(
                "Unsupported action kind {}.",
                go_quote(&n.config.action_kind)
            )),
        }
    }
}

/// Resolves a workbook by id, else by title. The inner `Err` is a reason that
/// fails the step.
async fn resolve_action_workbook_id(
    svc: &dyn WorkflowSheets,
    ws: Uuid,
    user: Uuid,
    raw_id: &str,
    raw_title: &str,
) -> Result<Result<Uuid, String>, AppError> {
    if !raw_id.is_empty() {
        return Ok(match Uuid::parse_str(raw_id) {
            Ok(id) => Ok(id),
            Err(_) => Err(format!("Invalid workbook_id {}.", go_quote(raw_id))),
        });
    }
    let list = svc.list_workbooks(ws, user).await?;
    for (id, title) in list {
        if equal_fold(title.trim(), raw_title.trim()) {
            return Ok(Ok(id));
        }
    }
    Ok(Err(format!(
        "No sheet workbook named {} was found.",
        go_quote(raw_title)
    )))
}

fn parse_action_row_values(raw_values: &str, fallback: &str) -> Vec<String> {
    let mut s = raw_values.trim();
    if s.is_empty() {
        s = fallback.trim();
    }
    if s.is_empty() {
        return Vec::new();
    }
    if s.starts_with('[')
        && let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(s)
    {
        return arr
            .iter()
            .map(|v| {
                if v.is_null() {
                    String::new()
                } else {
                    go_sprint(v)
                }
            })
            .collect();
    }
    let sep = if s.contains('|') { '|' } else { ',' };
    s.split(sep).map(|p| p.trim().to_owned()).collect()
}

fn next_empty_sheet_row(sh: &WorkflowSheet) -> i64 {
    let mut max_row = 0;
    for r in &sh.cell_refs {
        if let Some(m) = CELL_ROW_RE.captures(r)
            && let Ok(row) = m[1].parse::<i64>()
            && row > max_row
        {
            max_row = row;
        }
    }
    max_row + 1
}

fn sheet_col_name(idx: usize) -> String {
    let mut idx = idx + 1;
    let mut out: Vec<u8> = Vec::new();
    while idx > 0 {
        idx -= 1;
        out.insert(0, b'A' + (idx % 26) as u8);
        idx /= 26;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn split_addresses(raw: &str) -> Vec<String> {
    raw.split([',', ';', '\n'])
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Rounds `t` down to a multiple of `secs` seconds since the epoch (Go
/// `time.Truncate`, for durations that divide a day).
fn truncate_to(t: DateTime<Utc>, secs: i64) -> DateTime<Utc> {
    let ts = t.timestamp();
    Utc.timestamp_opt(ts - ts.rem_euclid(secs), 0)
        .single()
        .unwrap_or(t)
}

/// Go's `time.ParseDuration`.
fn parse_go_duration(s: &str) -> Option<TimeDelta> {
    let mut rest = s;
    let mut neg = false;
    if let Some(r) = rest.strip_prefix('-') {
        neg = true;
        rest = r;
    } else if let Some(r) = rest.strip_prefix('+') {
        rest = r;
    }
    if rest == "0" {
        return Some(TimeDelta::zero());
    }
    if rest.is_empty() {
        return None;
    }
    let mut total_ns: f64 = 0.0;
    while !rest.is_empty() {
        let num_len = rest
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(rest.len());
        if num_len == 0 {
            return None;
        }
        let num: f64 = rest[..num_len].parse().ok()?;
        rest = &rest[num_len..];
        let unit_len = rest
            .find(|c: char| c.is_ascii_digit() || c == '.')
            .unwrap_or(rest.len());
        if unit_len == 0 {
            return None;
        }
        let unit = &rest[..unit_len];
        rest = &rest[unit_len..];
        let mult = match unit {
            "ns" => 1.0,
            "us" | "µs" | "μs" => 1e3,
            "ms" => 1e6,
            "s" => 1e9,
            "m" => 60e9,
            "h" => 3600e9,
            _ => return None,
        };
        total_ns += num * mult;
    }
    let ns = if neg { -total_ns } else { total_ns };
    if !ns.is_finite() || ns.abs() > i64::MAX as f64 {
        return None;
    }
    Some(TimeDelta::nanoseconds(ns as i64))
}

/// Reads a time a workflow parameter gave: relative to `base` ("+2d",
/// "+90m"), RFC 3339, "2006-01-02 15:04" or a date.
fn parse_action_time(raw: &str, base: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    if let Some(rest) = raw.strip_prefix('+') {
        if let Some(days) = rest.strip_suffix('d')
            && let Ok(days) = days.parse::<i64>()
            && days >= 0
        {
            return base.checked_add_signed(TimeDelta::try_days(days)?);
        }
        if let Some(d) = parse_go_duration(rest) {
            return base.checked_add_signed(d);
        }
    }
    if let Ok(t) = DateTime::parse_from_rfc3339(raw) {
        return Some(t.with_timezone(&Utc));
    }
    if let Ok(t) = NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M") {
        return Some(t.and_utc());
    }
    if let Ok(d) = NaiveDate::parse_from_str(raw, "%Y-%m-%d") {
        return d.and_hms_opt(0, 0, 0).map(|t| t.and_utc());
    }
    None
}

/// Checks an `http_webhook` destination; the error is the reason shown to
/// the person.
pub(super) fn validate_action_webhook_url(raw: &str) -> Result<(), String> {
    let invalid = || "http_webhook url must be a valid https:// URL".to_owned();
    let u = url::Url::parse(raw.trim()).map_err(|_| invalid())?;
    let Some(host) = u.host() else {
        return Err(invalid());
    };
    if u.scheme() != "https" {
        return Err("http_webhook requires an https:// URL".to_owned());
    }
    if !u.username().is_empty() || u.password().is_some() {
        return Err("http_webhook url must not contain credentials".to_owned());
    }
    match host {
        url::Host::Domain(d) => {
            let d = d.to_lowercase();
            let d = d.trim_end_matches('.');
            if d.is_empty() {
                return Err("http_webhook url must include a host".to_owned());
            }
            if d == "localhost"
                || d.ends_with(".localhost")
                || d.ends_with(".local")
                || d.ends_with(".internal")
                || d.ends_with(".ts.net")
                || d == "host.docker.internal"
            {
                return Err(format!(
                    "http_webhook cannot target local or private host {}",
                    go_quote(d)
                ));
            }
            Ok(())
        }
        url::Host::Ipv4(ip) => blocked_ip_result(IpAddr::V4(ip), &ip.to_string()),
        url::Host::Ipv6(ip) => blocked_ip_result(IpAddr::V6(ip), &ip.to_string()),
    }
}

fn blocked_ip_result(ip: IpAddr, text: &str) -> Result<(), String> {
    if is_blocked_webhook_ip(ip) {
        Err(format!(
            "http_webhook cannot target private, loopback, or reserved IP {}",
            go_quote(text)
        ))
    } else {
        Ok(())
    }
}

/// Go's `isBlockedWebhookIP`: loopback, private, link-local, unspecified,
/// multicast, Tailscale and reserved ranges.
pub(super) fn is_blocked_webhook_ip(ip: IpAddr) -> bool {
    // Go's net.IP methods treat an IPv4-mapped IPv6 address as the IPv4 one.
    let (v4, v6): (Option<Ipv4Addr>, Option<Ipv6Addr>) = match ip {
        IpAddr::V4(a) => (Some(a), None),
        IpAddr::V6(a) => match a.to_ipv4_mapped() {
            Some(m) => (Some(m), None),
            None => (None, Some(a)),
        },
    };
    if let Some(a) = v4 {
        let o = a.octets();
        return a.is_loopback()
            || a.is_private()
            || a.is_link_local()
            || a.is_unspecified()
            || a.is_multicast()
            // Tailscale's 100.64.0.0/10.
            || (o[0] == 100 && (64..=127).contains(&o[1]))
            || o[0] == 0 // 0.0.0.0/8
            || (o[0] == 192 && o[1] == 0 && o[2] == 0) // 192.0.0.0/24
            || (o[0] == 198 && (o[1] == 18 || o[1] == 19)) // 198.18.0.0/15
            || o[0] >= 240; // 240.0.0.0/4
    }
    if let Some(a) = v6 {
        let s = a.segments();
        // Multicast (ff00::/8) covers the link- and interface-local scopes too.
        return a.is_loopback()
            || a.is_unspecified()
            || (s[0] & 0xfe00) == 0xfc00 // unique local (IsPrivate)
            || (s[0] & 0xffc0) == 0xfe80 // link-local unicast
            || (s[0] >> 8) == 0xff;
    }
    false
}

#[cfg(test)]
#[path = "workflow_actions_tests.rs"]
mod tests;
