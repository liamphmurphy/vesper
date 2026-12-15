//! Turn Inspector "Scripts" section logic: timing chart, parallelism, labels, and JSON result tree
//! (`ChatScriptInspectorLogic.swift`).

use std::collections::HashSet;

use serde_json::Value;
use vesper_client_store::turn_activity::TaScriptRun;

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CcChatScriptTimingRow {
    pub id: i64,
    pub tool: String,
    pub start: f64,
    pub width: f64,
    pub duration_ms: Option<i64>,
    pub untrusted: bool,
    pub failed: bool,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CcChatScriptTimingChart {
    pub rows: Vec<CcChatScriptTimingRow>,
    pub total_ms: i64,
    pub mid_tick_ms: Option<i64>,
    pub peak_parallel: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcChatJsonScalarKind {
    String,
    Number,
    Bool,
    Null,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum CcChatJsonTreeContent {
    Container {
        summary: String,
        expanded: bool,
    },
    Scalar {
        text: String,
        kind: CcChatJsonScalarKind,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatJsonTreeRow {
    pub id: String,
    pub depth: i64,
    pub key: Option<String>,
    pub content: CcChatJsonTreeContent,
}

#[uniffi::export]
pub fn cc_chat_script_default_expanded_id(
    script_ids: Vec<String>,
    focus_id: Option<String>,
) -> Option<String> {
    if let Some(focus) = focus_id
        && script_ids.iter().any(|id| id == &focus)
    {
        return Some(focus);
    }
    script_ids.last().cloned()
}

/// "4 tool calls · 450 ms" for the section header.
#[uniffi::export]
pub fn cc_chat_script_header_summary(scripts: Vec<TaScriptRun>, now_epoch: f64) -> String {
    let total_calls = scripts.iter().map(|s| s.calls.len() as i64).sum::<i64>();
    let total_ms = scripts
        .iter()
        .map(|s| s.elapsed_ms(now_epoch).unwrap_or(0))
        .sum::<i64>();
    format!(
        "{total_calls} tool {} · {}",
        if total_calls == 1 { "call" } else { "calls" },
        format_ms(total_ms)
    )
}

/// "412 ms · 4 calls" on a card's header.
#[uniffi::export]
pub fn cc_chat_script_card_meta(script: TaScriptRun, now_epoch: f64) -> String {
    let call_count = script.calls.len() as i64;
    let calls = format!(
        "{call_count} {}",
        if call_count == 1 { "call" } else { "calls" }
    );
    match script.elapsed_ms(now_epoch) {
        Some(ms) => format!("{} · {calls}", format_ms(ms)),
        None => calls,
    }
}

#[uniffi::export]
pub fn cc_chat_script_parallelism_label(peak_parallel: i64, max_parallel: Option<i64>) -> String {
    let mut parts = vec![if peak_parallel > 1 {
        format!("{peak_parallel} in parallel")
    } else {
        "one at a time".to_string()
    }];
    if let Some(cap) = max_parallel {
        parts.push(format!("cap {cap}"));
    }
    parts.join(" · ")
}

#[uniffi::export]
pub fn cc_chat_script_result_label(result_bytes: Option<i64>, truncated: bool) -> String {
    let mut parts = Vec::new();
    if let Some(bytes) = result_bytes {
        parts.push(format_bytes(bytes));
    }
    parts.push(if truncated {
        "truncated".to_string()
    } else {
        "not truncated".to_string()
    });
    parts.join(" · ")
}

#[uniffi::export]
pub fn cc_chat_script_logs_label(count: i64) -> String {
    format!("{count} {}", if count == 1 { "line" } else { "lines" })
}

#[uniffi::export]
pub fn cc_chat_script_nice_tick(near: i64) -> Option<i64> {
    if near < 1 {
        return None;
    }
    let mut step = 1i64;
    while step.saturating_mul(10) <= near {
        step *= 10;
    }
    Some((near / step) * step)
}

/// The script's tool calls as bars over its run, as fractions of the chart's span.
#[uniffi::export]
pub fn cc_chat_script_timing_chart(script: TaScriptRun, now_epoch: f64) -> CcChatScriptTimingChart {
    let elapsed_ms = script.elapsed_ms(now_epoch);
    let calls = &script.calls;
    let latest_end = calls
        .iter()
        .map(|c| c.started_ms + c.duration_ms.unwrap_or(0))
        .max()
        .unwrap_or(0);
    let total_ms = 1i64.max(elapsed_ms.unwrap_or(0)).max(latest_end);
    let span = total_ms as f64;
    let mut intervals: Vec<(i64, i64)> = Vec::with_capacity(calls.len());
    let rows: Vec<CcChatScriptTimingRow> = calls
        .iter()
        .map(|call| {
            let start = call.started_ms.clamp(0, total_ms);
            let end = match call.duration_ms {
                Some(d) => (start + d.max(0)).min(total_ms),
                None => total_ms,
            };
            intervals.push((start, end));
            CcChatScriptTimingRow {
                id: call.id,
                tool: bare_tool(&call.tool),
                untrusted: script.is_untrusted(call.tool.clone()),
                start: (start as f64) / span,
                width: ((end - start) as f64) / span,
                duration_ms: call.duration_ms,
                failed: call.done && !call.ok,
            }
        })
        .collect();

    CcChatScriptTimingChart {
        rows,
        total_ms,
        mid_tick_ms: cc_chat_script_nice_tick(total_ms / 2),
        peak_parallel: peak_overlap(&intervals),
    }
}

#[uniffi::export]
pub fn cc_chat_script_json_tree_rows(
    json_text: String,
    expanded_ids: Vec<String>,
) -> Vec<CcChatJsonTreeRow> {
    let Ok(value) = serde_json::from_str::<Value>(&json_text) else {
        return Vec::new();
    };
    let expanded: HashSet<String> = expanded_ids.into_iter().collect();
    let mut rows = Vec::new();
    if let Some(members) = json_children(&value)
        && !members.is_empty()
    {
        append_json_children(&members, "$", 0, &expanded, &mut rows);
    } else {
        rows.push(json_row("$", 0, None, &value, &expanded));
    }
    rows
}

fn format_ms(ms: i64) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else {
        format!("{:.1} s", (ms as f64) / 1000.0)
    }
}

fn format_bytes(bytes: i64) -> String {
    let b = bytes.max(0);
    if b < 1024 {
        format!("{b} B")
    } else if b < 1024 * 1024 {
        format!("{:.1} KB", (b as f64) / 1024.0)
    } else {
        format!("{:.1} MB", (b as f64) / (1024.0 * 1024.0))
    }
}

fn bare_tool(tool: &str) -> String {
    if let Some(stripped) = tool.strip_prefix("mcp__")
        && let Some((_, name)) = stripped.split_once("__")
    {
        return name.to_string();
    }
    tool.to_string()
}

fn peak_overlap(intervals: &[(i64, i64)]) -> i64 {
    let mut edges: Vec<(i64, i64)> = Vec::with_capacity(intervals.len() * 2);
    for &(start, end) in intervals {
        edges.push((start, 1));
        edges.push((end.max(start + 1), -1));
    }
    edges.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let mut open = 0i64;
    let mut peak = 0i64;
    for (_, delta) in edges {
        open += delta;
        peak = peak.max(open);
    }
    peak
}

fn container_summary_val(value: &Value) -> Option<String> {
    match value {
        Value::Array(items) => Some(if items.len() == 1 {
            "[1 item]".to_string()
        } else {
            format!("[{} items]", items.len())
        }),
        Value::Object(fields) => Some(if fields.len() == 1 {
            "{1 key}".to_string()
        } else {
            format!("{{{} keys}}", fields.len())
        }),
        _ => None,
    }
}

fn json_children(value: &Value) -> Option<Vec<(String, &Value)>> {
    match value {
        Value::Array(items) => Some(
            items
                .iter()
                .enumerate()
                .map(|(i, v)| (format!("[{i}]"), v))
                .collect(),
        ),
        Value::Object(fields) => {
            let mut pairs: Vec<(String, &Value)> =
                fields.iter().map(|(k, v)| (k.clone(), v)).collect();
            pairs.sort_by(|a, b| a.0.cmp(&b.0));
            Some(pairs)
        }
        _ => None,
    }
}

fn append_json_children(
    members: &[(String, &Value)],
    parent_id: &str,
    depth: i64,
    expanded: &HashSet<String>,
    rows: &mut Vec<CcChatJsonTreeRow>,
) {
    for (key, val) in members {
        let id = format!("{parent_id}\u{1F}{key}");
        let row = json_row(&id, depth, Some(key.clone()), val, expanded);
        let is_expanded = matches!(
            row.content,
            CcChatJsonTreeContent::Container { expanded: true, .. }
        );
        rows.push(row);
        if is_expanded && let Some(grandchildren) = json_children(val) {
            append_json_children(&grandchildren, &id, depth + 1, expanded, rows);
        }
    }
}

fn json_row(
    id: &str,
    depth: i64,
    key: Option<String>,
    value: &Value,
    expanded: &HashSet<String>,
) -> CcChatJsonTreeRow {
    let content = match value {
        Value::Array(items) if items.is_empty() => CcChatJsonTreeContent::Scalar {
            text: "[]".into(),
            kind: CcChatJsonScalarKind::Null,
        },
        Value::Object(fields) if fields.is_empty() => CcChatJsonTreeContent::Scalar {
            text: "{}".into(),
            kind: CcChatJsonScalarKind::Null,
        },
        Value::Array(_) | Value::Object(_) => CcChatJsonTreeContent::Container {
            summary: container_summary_val(value).unwrap_or_default(),
            expanded: expanded.contains(id),
        },
        Value::String(s) => CcChatJsonTreeContent::Scalar {
            text: quoted_str(s),
            kind: CcChatJsonScalarKind::String,
        },
        Value::Number(n) => CcChatJsonTreeContent::Scalar {
            text: n.to_string(),
            kind: CcChatJsonScalarKind::Number,
        },
        Value::Bool(b) => CcChatJsonTreeContent::Scalar {
            text: if *b { "true" } else { "false" }.into(),
            kind: CcChatJsonScalarKind::Bool,
        },
        Value::Null => CcChatJsonTreeContent::Scalar {
            text: "null".into(),
            kind: CcChatJsonScalarKind::Null,
        },
    };
    CcChatJsonTreeRow {
        id: id.to_string(),
        depth,
        key,
        content,
    }
}

fn quoted_str(s: &str) -> String {
    let escaped = s
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n");
    format!("\"{escaped}\"")
}

#[cfg(test)]
mod tests {
    use super::*;
    use vesper_client_store::turn_activity::{TaScriptCall, TaScriptStatus};

    #[test]
    fn timing_chart_computes_bars_mid_tick_and_parallelism() {
        let script = script(
            vec![
                call(1, "mcp__vesper__get_pr_diff", 0, Some(140), true),
                call(2, "list_pr_checks", 103, Some(206), false),
            ],
            Some(412),
        );
        let chart = cc_chat_script_timing_chart(script.clone(), 0.0);
        assert_eq!(chart.total_ms, 412);
        assert_eq!(chart.mid_tick_ms, Some(200));
        assert_eq!(chart.peak_parallel, 2);
        assert_eq!(chart.rows[0].tool, "get_pr_diff");
        assert!(chart.rows[0].untrusted);
        assert!(!chart.rows[1].untrusted);
        assert!(chart.rows[1].failed);
        assert_eq!(
            cc_chat_script_card_meta(script.clone(), 0.0),
            "412 ms · 2 calls"
        );
        assert_eq!(
            cc_chat_script_header_summary(vec![script.clone(), script], 0.0),
            "4 tool calls · 824 ms"
        );
    }

    fn call(
        id: i64,
        tool: &str,
        started_ms: i64,
        duration_ms: Option<i64>,
        ok: bool,
    ) -> TaScriptCall {
        TaScriptCall {
            id,
            tool: tool.into(),
            args: None,
            started_ms,
            duration_ms,
            done: true,
            ok,
            error: None,
        }
    }

    fn script(calls: Vec<TaScriptCall>, duration_ms: Option<i64>) -> TaScriptRun {
        TaScriptRun {
            id: "s1".into(),
            code: String::new(),
            status: TaScriptStatus::Ok,
            calls,
            started_at: None,
            duration_ms,
            timeout_ms: None,
            max_tool_calls: None,
            max_parallel: None,
            error: None,
            tainted: true,
            taint_sources: vec!["get_pr_diff".into()],
            truncated: false,
            logs: vec![],
            result_json: None,
            result_preview: None,
            result_bytes: None,
        }
    }

    #[test]
    fn json_tree_expands_and_formats_scalars() {
        let json = r#"{"failing":["lint \"vendor\""],"z":null}"#;
        let collapsed = cc_chat_script_json_tree_rows(json.into(), vec![]);
        assert_eq!(collapsed.len(), 2);
        let id = collapsed[0].id.clone();
        let expanded = cc_chat_script_json_tree_rows(json.into(), vec![id]);
        assert_eq!(expanded.len(), 3);
        assert_eq!(expanded[1].depth, 1);
        assert_eq!(
            expanded[1].content,
            CcChatJsonTreeContent::Scalar {
                text: "\"lint \\\"vendor\\\"\"".into(),
                kind: CcChatJsonScalarKind::String,
            }
        );
    }
}
