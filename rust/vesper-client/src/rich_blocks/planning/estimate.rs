//! `estimate`: tasks with agent time, tokens, cost, risk and review time.

use serde_json::Value;

use super::json::{self, Num};
use crate::rich_blocks::RbError;

/// A time estimate: one number, or a low–high range (low ≤ high).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbEstimateRange {
    pub low: f64,
    pub high: f64,
}

impl RbEstimateRange {
    fn new(a: f64, b: f64) -> Self {
        RbEstimateRange {
            low: a.min(b),
            high: a.max(b),
        }
    }
}

/// The risk of extra iterations, lowest to highest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RbEstimateRisk {
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbEstimateItem {
    pub task: String,
    pub agent_minutes: Option<RbEstimateRange>,
    pub review_minutes: Option<RbEstimateRange>,
    pub tokens: Option<f64>,
    pub cost_usd: Option<f64>,
    pub risk: Option<RbEstimateRisk>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbEstimate {
    pub title: Option<String>,
    pub items: Vec<RbEstimateItem>,
    pub notes: Option<String>,
}

#[uniffi::export]
pub fn parse_rb_estimate(source: String) -> Result<RbEstimate, RbError> {
    let obj = json::object(&source, "estimate")?;
    let raw = json::objects(&obj, &["items"]);
    if raw.is_empty() {
        return Err(RbError::invalid("An estimate block needs an items list."));
    }
    let items: Vec<RbEstimateItem> = raw
        .into_iter()
        .filter_map(|item| {
            Some(RbEstimateItem {
                task: json::string(item, &["task", "name", "title"])?,
                agent_minutes: range(item.get("agentMinutes")),
                review_minutes: range(item.get("reviewMinutes")),
                tokens: sane(json::number(item, &["tokens"])),
                cost_usd: sane(json::number(item, &["costUsd", "cost"])),
                risk: json::string(item, &["risk"]).and_then(|r| risk(&r)),
                note: json::string(item, &["note"]),
            })
        })
        .collect();
    if items.is_empty() {
        return Err(RbError::invalid("Each estimate item needs a task."));
    }
    Ok(RbEstimate {
        title: super::title(&obj),
        items,
        notes: json::string(&obj, &["notes", "note"]),
    })
}

/// Below this a figure still fits an `Int` once scaled and summed; anything larger is a typo or
/// an attack, not an estimate.
const SANE_LIMIT: f64 = 1e12;

/// A figure the cards can format: finite, not negative and below `SANE_LIMIT`, else nil.
/// `"inf"` and `1e30` both parse, and Swift's `Int(_:)` traps on them.
fn sane(value: Option<f64>) -> Option<f64> {
    value.filter(|v| v.is_finite() && *v >= 0.0 && *v < SANE_LIMIT)
}

/// A number from a loose JSON value: an int, a double or a numeric string.
fn loose_number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => Some(match json::num(n) {
            Num::Int(i) => i as f64,
            Num::Double(d) => d,
        }),
        Value::String(s) => json::swift_double(json::trim_horizontal(s)),
        _ => None,
    }
}

/// A number, a numeric string, or a [low, high] array; nil for anything else, negatives,
/// infinities and absurdly large values.
fn range(value: Option<&Value>) -> Option<RbEstimateRange> {
    let value = value?;
    if let Some(arr) = value.as_array() {
        let mut numbers = arr.iter().filter_map(|v| sane(loose_number(v)));
        let first = numbers.next()?;
        return Some(RbEstimateRange::new(first, numbers.next().unwrap_or(first)));
    }
    sane(loose_number(value)).map(|n| RbEstimateRange::new(n, n))
}

fn risk(raw: &str) -> Option<RbEstimateRisk> {
    match json::trim_horizontal(raw).to_lowercase().as_str() {
        "low" | "l" | "minor" => Some(RbEstimateRisk::Low),
        "medium" | "med" | "m" | "moderate" => Some(RbEstimateRisk::Medium),
        "high" | "h" | "major" => Some(RbEstimateRisk::High),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(source: &str) -> Result<RbEstimate, String> {
        parse_rb_estimate(source.to_string()).map_err(|e| e.to_string())
    }

    fn span(low: f64, high: f64) -> Option<RbEstimateRange> {
        Some(RbEstimateRange { low, high })
    }

    const EXAMPLE: &str = r#"{"title":"Rich blocks","items":[{"task":"Spec parsers and tests","agentMinutes":[8,12],"tokens":150000,"risk":"low","reviewMinutes":5},{"task":"SwiftUI cards, light and dark","agentMinutes":[15,25],"tokens":300000,"costUsd":4.5,"risk":"medium","reviewMinutes":15,"note":"visual QA in the app"}],"notes":"Assumes the macOS VM is warm."}"#;

    #[test]
    fn parses_playbook_example() {
        let spec = parse(EXAMPLE).unwrap();
        assert_eq!(spec.title.as_deref(), Some("Rich blocks"));
        assert_eq!(spec.items.len(), 2);
        assert_eq!(spec.items[0].task, "Spec parsers and tests");
        assert_eq!(spec.items[0].agent_minutes, span(8.0, 12.0));
        assert_eq!(spec.items[0].tokens, Some(150_000.0));
        assert_eq!(spec.items[0].risk, Some(RbEstimateRisk::Low));
        assert_eq!(spec.items[0].review_minutes, span(5.0, 5.0));
        assert_eq!(spec.items[0].cost_usd, None);
        assert_eq!(spec.items[1].cost_usd, Some(4.5));
        assert_eq!(spec.items[1].risk, Some(RbEstimateRisk::Medium));
        assert_eq!(spec.items[1].note.as_deref(), Some("visual QA in the app"));
        assert_eq!(spec.notes.as_deref(), Some("Assumes the macOS VM is warm."));
    }

    #[test]
    fn mixes_numbers_and_ranges() {
        let spec = parse(
            r#"{"items":[{"task":"A","agentMinutes":10,"risk":"HIGH"},{"task":"B","agentMinutes":[20,5]},{"task":"C","agentMinutes":"7"},{"note":"no task"},"junk"]}"#,
        )
        .unwrap();
        let tasks: Vec<_> = spec.items.iter().map(|i| i.task.as_str()).collect();
        assert_eq!(tasks, ["A", "B", "C"]);
        assert_eq!(spec.items[0].agent_minutes, span(10.0, 10.0));
        assert_eq!(spec.items[0].risk, Some(RbEstimateRisk::High));
        assert_eq!(spec.items[1].agent_minutes, span(5.0, 20.0));
        assert_eq!(spec.items[2].agent_minutes, span(7.0, 7.0));
        assert!(spec.items.iter().all(|i| i.tokens.is_none()));
    }

    #[test]
    fn partial_figures_are_kept_per_item() {
        let spec = parse(
            r#"{"items":[{"task":"A","agentMinutes":10,"tokens":1000,"reviewMinutes":5},{"task":"B","tokens":500}]}"#,
        )
        .unwrap();
        assert_eq!(spec.items[1].agent_minutes, None);
        assert_eq!(spec.items[1].review_minutes, None);
        assert_eq!(spec.items[1].tokens, Some(500.0));
    }

    #[test]
    fn drops_non_finite_and_huge_numbers() {
        let spec = parse(
            r#"{"items":[{"task":"x","tokens":1e30,"costUsd":"inf","agentMinutes":"1e999","reviewMinutes":[60,1e25]},{"task":"y","agentMinutes":["nan",5],"tokens":"-inf"}]}"#,
        )
        .unwrap();
        assert_eq!(spec.items[0].tokens, None);
        assert_eq!(spec.items[0].cost_usd, None);
        assert_eq!(spec.items[0].agent_minutes, None);
        assert_eq!(spec.items[0].review_minutes, span(60.0, 60.0));
        assert_eq!(spec.items[1].agent_minutes, span(5.0, 5.0));
        assert_eq!(spec.items[1].tokens, None);
    }

    #[test]
    fn falls_back_to_cost_only_past_an_unreadable_cost_usd() {
        let spec = parse(
            r#"{"items":[{"task":"a","costUsd":"n/a","cost":2},{"task":"b","costUsd":-1,"cost":2},{"task":"c","risk":" Moderate "}]}"#,
        )
        .unwrap();
        assert_eq!(spec.items[0].cost_usd, Some(2.0));
        // A number stops the search, even one the sanity check then drops.
        assert_eq!(spec.items[1].cost_usd, None);
        assert_eq!(spec.items[2].risk, Some(RbEstimateRisk::Medium));
    }

    #[test]
    fn errors() {
        assert_eq!(
            parse("{}").unwrap_err(),
            "An estimate block needs an items list."
        );
        assert_eq!(
            parse(r#"{"items":[{"note":"x"}]}"#).unwrap_err(),
            "Each estimate item needs a task."
        );
        assert_eq!(parse("").unwrap_err(), "This estimate block is empty.");
        assert_eq!(
            parse("[]").unwrap_err(),
            "A estimate block must be a JSON object."
        );
    }
}
