//! Evals workbench formatting, tone, and API path helpers (`EvalsAPI.swift`).

use serde::Deserialize;

use super::util::{capitalize_words, percent_encode_path_segment};

pub const AVAILABLE_HARNESSES: &[&str] =
    &["claude-code", "codex", "antigravity", "local", "dry-run"];

pub const AVAILABLE_EFFORTS: &[&str] = &["", "low", "medium", "high"];

pub const ASSERTION_KINDS: &[&str] = &[
    "contains",
    "not_contains",
    "regex",
    "exact",
    "json_valid",
    "json_path_equals",
    "max_latency_ms",
    "max_tokens",
    "min_length",
    "max_length",
    "word_count_range",
    "rubric",
];

pub fn format_percent(ratio: f64) -> String {
    if !ratio.is_finite() {
        return "0.0%".to_string();
    }
    let clamped = ratio.clamp(0.0, 1.0);
    format!("{:.1}%", clamped * 100.0)
}

pub fn format_delta_percent(delta: f64) -> String {
    if !delta.is_finite() {
        return "0.0%".to_string();
    }
    let pct = delta * 100.0;
    if pct.abs() < 0.05 {
        return "0.0%".to_string();
    }
    if pct > 0.0 {
        format!("+{pct:.1}%")
    } else {
        format!("{pct:.1}%")
    }
}

pub fn format_latency(ms: i64) -> String {
    let abs_ms: u64 = ms.unsigned_abs();
    let sign = if ms < 0 { "-" } else { "" };
    if abs_ms < 1000 {
        format!("{sign}{abs_ms}ms")
    } else {
        format!("{sign}{:.2}s", (abs_ms as f64) / 1000.0)
    }
}

pub fn format_delta_latency(ms: i64) -> String {
    if ms == 0 {
        return "0ms".to_string();
    }
    let prefix = if ms > 0 { "+" } else { "" };
    format!("{prefix}{}", format_latency(ms))
}

pub fn format_cost_usd(cost: f64) -> String {
    if !cost.is_finite() {
        return "$0.0000".to_string();
    }
    if cost < 0.0 {
        format!("-${:.4}", cost.abs())
    } else {
        format!("${cost:.4}")
    }
}

pub fn format_delta_cost_usd(delta: f64) -> String {
    if !delta.is_finite() || delta.abs() < 0.00005 {
        return "$0.0000".to_string();
    }
    if delta > 0.0 {
        format!("+${delta:.4}")
    } else {
        format!("-${:.4}", delta.abs())
    }
}

pub fn comparison_tone(status: &str) -> &'static str {
    match status.trim().to_lowercase().as_str() {
        "improved" => "done",
        "regressed" => "blocked",
        "new_case" => "accent",
        _ => "muted",
    }
}

pub fn assertion_kind_label(kind: &str) -> String {
    match kind.trim().to_lowercase().as_str() {
        "contains" => "Contains".to_string(),
        "not_contains" => "Not Contains".to_string(),
        "regex" => "Regex".to_string(),
        "exact" => "Exact Match".to_string(),
        "json_valid" => "Valid JSON".to_string(),
        "json_path_equals" => "JSON Path".to_string(),
        "max_latency_ms" => "Max Latency".to_string(),
        "max_tokens" => "Max Tokens".to_string(),
        "min_length" => "Min Length".to_string(),
        "max_length" => "Max Length".to_string(),
        "word_count_range" => "Word Count".to_string(),
        "rubric" => "LLM Rubric".to_string(),
        _ => {
            let replaced = kind.replace('_', " ");
            let cleaned = replaced.trim();
            if cleaned.is_empty() {
                "Assertion".to_string()
            } else {
                capitalize_words(cleaned)
            }
        }
    }
}

pub fn api_route_path(route: &str, id: Option<&str>) -> Result<String, String> {
    let escaped = percent_encode_path_segment(id.unwrap_or_default());
    match route {
        "suites" => Ok("/evals/suites".to_string()),
        "suite" => Ok(format!("/evals/suites/{escaped}")),
        "capture_chat" => Ok(format!("/evals/suites/{escaped}/capture-chat")),
        "suite_runs" => Ok(format!("/evals/suites/{escaped}/runs")),
        "run" => Ok(format!("/evals/runs/{escaped}")),
        "compare" => Ok("/evals/compare".to_string()),
        other => Err(format!("unknown evals route: {other}")),
    }
}

#[derive(Deserialize)]
struct FloatReq {
    value: Option<f64>,
}

#[derive(Deserialize)]
struct IntReq {
    ms: i64,
}

#[derive(Deserialize)]
struct StrReq {
    value: String,
}

#[derive(Deserialize)]
struct RouteReq {
    route: String,
    #[serde(default)]
    id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PeEvalCatalog {
    pub available_harnesses: Vec<String>,
    pub available_efforts: Vec<String>,
    pub assertion_kinds: Vec<String>,
}

#[uniffi::export]
pub fn pe_eval_route_path(route: String, id: Option<String>) -> Option<String> {
    api_route_path(&route, id.as_deref()).ok()
}

#[uniffi::export]
pub fn pe_eval_catalog() -> PeEvalCatalog {
    PeEvalCatalog {
        available_harnesses: AVAILABLE_HARNESSES
            .iter()
            .map(|s| (*s).to_string())
            .collect(),
        available_efforts: AVAILABLE_EFFORTS.iter().map(|s| (*s).to_string()).collect(),
        assertion_kinds: ASSERTION_KINDS.iter().map(|s| (*s).to_string()).collect(),
    }
}

#[uniffi::export]
pub fn pe_eval_format_percent(ratio: f64) -> String {
    format_percent(ratio)
}

#[uniffi::export]
pub fn pe_eval_format_delta_percent(delta: f64) -> String {
    format_delta_percent(delta)
}

#[uniffi::export]
pub fn pe_eval_format_latency(ms: i64) -> String {
    format_latency(ms)
}

#[uniffi::export]
pub fn pe_eval_format_delta_latency(ms: i64) -> String {
    format_delta_latency(ms)
}

#[uniffi::export]
pub fn pe_eval_format_cost_usd(cost: f64) -> String {
    format_cost_usd(cost)
}

#[uniffi::export]
pub fn pe_eval_format_delta_cost_usd(delta: f64) -> String {
    format_delta_cost_usd(delta)
}

#[uniffi::export]
pub fn pe_eval_comparison_tone(status: String) -> String {
    comparison_tone(&status).to_string()
}

#[uniffi::export]
pub fn pe_eval_assertion_kind_label(kind: String) -> String {
    assertion_kind_label(&kind)
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "evals.catalog" => serde_json::to_string(&serde_json::json!({
            "availableHarnesses": AVAILABLE_HARNESSES,
            "availableEfforts": AVAILABLE_EFFORTS,
            "assertionKinds": ASSERTION_KINDS,
        }))
        .map_err(|e| e.to_string()),
        "evals.format_percent" => {
            let req: FloatReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let text = req
                .value
                .map(format_percent)
                .unwrap_or_else(|| "0.0%".to_string());
            serde_json::to_string(&serde_json::json!({ "text": text })).map_err(|e| e.to_string())
        }
        "evals.format_delta_percent" => {
            let req: FloatReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let text = req
                .value
                .map(format_delta_percent)
                .unwrap_or_else(|| "0.0%".to_string());
            serde_json::to_string(&serde_json::json!({ "text": text })).map_err(|e| e.to_string())
        }
        "evals.format_latency" => {
            let req: IntReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({ "text": format_latency(req.ms) }))
                .map_err(|e| e.to_string())
        }
        "evals.format_delta_latency" => {
            let req: IntReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({ "text": format_delta_latency(req.ms) }))
                .map_err(|e| e.to_string())
        }
        "evals.format_cost_usd" => {
            let req: FloatReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let text = req
                .value
                .map(format_cost_usd)
                .unwrap_or_else(|| "$0.0000".to_string());
            serde_json::to_string(&serde_json::json!({ "text": text })).map_err(|e| e.to_string())
        }
        "evals.format_delta_cost_usd" => {
            let req: FloatReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let text = req
                .value
                .map(format_delta_cost_usd)
                .unwrap_or_else(|| "$0.0000".to_string());
            serde_json::to_string(&serde_json::json!({ "text": text })).map_err(|e| e.to_string())
        }
        "evals.comparison_tone" => {
            let req: StrReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({ "tone": comparison_tone(&req.value) }))
                .map_err(|e| e.to_string())
        }
        "evals.assertion_kind_label" => {
            let req: StrReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&serde_json::json!({
                "label": assertion_kind_label(&req.value)
            }))
            .map_err(|e| e.to_string())
        }
        "evals.route_path" => {
            let req: RouteReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let path = api_route_path(&req.route, req.id.as_deref())?;
            serde_json::to_string(&serde_json::json!({ "path": path })).map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown evals op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_percentages_latencies_and_costs() {
        assert_eq!(format_percent(0.875), "87.5%");
        assert_eq!(format_percent(0.0), "0.0%");
        assert_eq!(format_percent(1.0), "100.0%");
        assert_eq!(format_percent(1.5), "100.0%");
        assert_eq!(format_percent(-0.2), "0.0%");
        assert_eq!(format_percent(f64::NAN), "0.0%");

        assert_eq!(format_delta_percent(0.125), "+12.5%");
        assert_eq!(format_delta_percent(-0.05), "-5.0%");
        assert_eq!(format_delta_percent(0.0), "0.0%");
        assert_eq!(format_delta_percent(-0.0001), "0.0%");
        assert_eq!(format_delta_percent(f64::INFINITY), "0.0%");

        assert_eq!(format_latency(0), "0ms");
        assert_eq!(format_latency(420), "420ms");
        assert_eq!(format_latency(999), "999ms");
        assert_eq!(format_latency(1000), "1.00s");
        assert_eq!(format_latency(1420), "1.42s");
        assert_eq!(format_delta_latency(120), "+120ms");
        assert_eq!(format_delta_latency(-1250), "-1.25s");
        assert_eq!(format_delta_latency(0), "0ms");

        assert_eq!(format_cost_usd(0.0), "$0.0000");
        assert_eq!(format_cost_usd(0.0142), "$0.0142");
        assert_eq!(format_cost_usd(-0.0025), "-$0.0025");
        assert_eq!(format_cost_usd(f64::NAN), "$0.0000");
        assert_eq!(format_delta_cost_usd(0.0042), "+$0.0042");
        assert_eq!(format_delta_cost_usd(-0.001), "-$0.0010");
        assert_eq!(format_delta_cost_usd(0.0), "$0.0000");
    }

    #[test]
    fn maps_tones_and_assertion_labels() {
        assert_eq!(comparison_tone("improved"), "done");
        assert_eq!(comparison_tone("regressed"), "blocked");
        assert_eq!(comparison_tone("new_case"), "accent");
        assert_eq!(comparison_tone("unchanged"), "muted");
        assert_eq!(comparison_tone("unknown"), "muted");

        assert_eq!(assertion_kind_label("contains"), "Contains");
        assert_eq!(assertion_kind_label("not_contains"), "Not Contains");
        assert_eq!(assertion_kind_label("json_valid"), "Valid JSON");
        assert_eq!(assertion_kind_label("rubric"), "LLM Rubric");
        assert_eq!(assertion_kind_label("custom_check"), "Custom Check");
        assert_eq!(assertion_kind_label(""), "Assertion");
    }
}
