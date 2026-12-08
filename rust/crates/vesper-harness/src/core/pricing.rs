//! Computed cost for harnesses that report token counts without USD cost.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};

use super::Usage;
use crate::agentdef::cut_effort_suffix;
use crate::gocompat::go_f64;

/// USD per million tokens.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Price {
    #[serde(rename = "input_per_million", serialize_with = "go_f64")]
    pub input: f64,
    #[serde(rename = "cached_input_per_million", serialize_with = "go_f64")]
    pub cached_input: f64,
    #[serde(rename = "output_per_million", serialize_with = "go_f64")]
    pub output: f64,
}

/// Operator model price overrides, by model name.
pub type PriceTable = BTreeMap<String, Price>;

const fn price(input: f64, cached_input: f64, output: f64) -> Price {
    Price {
        input,
        cached_input,
        output,
    }
}

/// The default model_prices table for harnesses without native USD cost
/// (Codex and Antigravity). Unknown models leave cost unset rather than
/// guessing; operator overrides win.
pub static PRICES: LazyLock<PriceTable> = LazyLock::new(|| {
    [
        // OpenAI / Codex models
        ("gpt-5", price(1.25, 0.125, 10.0)),
        ("gpt-5-codex", price(1.25, 0.125, 10.0)),
        ("gpt-5-mini", price(0.25, 0.025, 2.0)),
        ("gpt-5.1-codex", price(1.25, 0.125, 10.0)),
        ("gpt-5.2", price(1.75, 0.175, 14.0)),
        ("gpt-5.2-codex", price(1.75, 0.175, 14.0)),
        ("gpt-5.3-codex", price(1.75, 0.175, 14.0)),
        ("gpt-5.4", price(2.50, 0.25, 15.0)),
        ("gpt-5.4-mini", price(0.75, 0.075, 4.50)),
        ("gpt-5.4-nano", price(0.20, 0.02, 1.25)),
        ("gpt-5.4-codex", price(2.50, 0.25, 15.0)),
        ("gpt-6-codex", price(2.50, 0.25, 15.0)),
        ("gpt-6-codex-mini", price(0.75, 0.075, 4.50)),
        // Google / Antigravity Gemini models
        ("gemini-2.5-pro", price(1.25, 0.125, 10.0)),
        ("gemini-2.5-flash", price(0.30, 0.03, 2.50)),
        ("gemini-2.5-flash-lite", price(0.10, 0.01, 0.40)),
        ("gemini-3-pro", price(2.00, 0.20, 12.0)),
        ("gemini-3-flash", price(0.50, 0.05, 3.00)),
        ("gemini-3.5-pro", price(2.00, 0.20, 12.0)),
        ("gemini-3.5-flash", price(0.50, 0.05, 3.00)),
        ("gemini-3.8-flash", price(0.50, 0.05, 3.00)),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect()
});

/// The price for model: an override, the default table, then the same two for
/// the model without its "-<effort>" suffix.
pub fn lookup_price(model: &str, overrides: &PriceTable) -> Option<Price> {
    let find = |m: &str| overrides.get(m).or_else(|| PRICES.get(m)).copied();
    find(model).or_else(|| cut_effort_suffix(model).and_then(|(base, _)| find(base)))
}

/// Prices usage for a model from the default table; `None` for unknown models.
pub fn compute_cost(model: &str, u: &Usage) -> Option<f64> {
    compute_cost_with(model, u, &PriceTable::new())
}

/// `compute_cost` with operator overrides.
pub fn compute_cost_with(model: &str, u: &Usage, overrides: &PriceTable) -> Option<f64> {
    let pr = lookup_price(model, overrides)?;
    let uncached = (u.input_tokens - u.cached_tokens).max(0);
    Some(
        (uncached as f64 * pr.input
            + u.cached_tokens as f64 * pr.cached_input
            + u.output_tokens as f64 * pr.output)
            / 1e6,
    )
}

/// Prices `u` from overrides/`PRICES` for harnesses without native cost
/// reporting, setting `cost_source` to "computed" or "unknown". When cached
/// tokens are discounted and the cache counter is missing or inconsistent,
/// cost stays unknown instead of guessing.
pub fn apply_computed_cost(model: &str, u: &mut Usage, overrides: &PriceTable) -> bool {
    u.cost_source = "unknown".into();
    let Some(pr) = lookup_price(model, overrides) else {
        return false;
    };
    if u.cached_tokens > u.input_tokens {
        return false;
    }
    if u.cache_reported_input_tokens < u.input_tokens && pr.input != pr.cached_input {
        return false;
    }
    let Some(cost) = compute_cost_with(model, u, overrides) else {
        return false;
    };
    u.cost_usd = cost;
    u.cost_source = "computed".into();
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computed_cost() {
        let mut u = Usage {
            input_tokens: 1_000_000,
            cached_tokens: 200_000,
            cache_reported_input_tokens: 1_000_000,
            output_tokens: 100_000,
            ..Usage::default()
        };
        assert!(apply_computed_cost("gpt-5", &mut u, &PriceTable::new()));
        assert!((u.cost_usd - (0.8 * 1.25 + 0.2 * 0.125 + 0.1 * 10.0)).abs() < 1e-12);
        assert_eq!(u.cost_source, "computed");
        // An effort suffix falls back to the base model's price.
        assert!(lookup_price("gpt-5-high", &PriceTable::new()).is_some());
        // An override wins over the table.
        let overrides = PriceTable::from([("gpt-5".to_string(), price(1.0, 1.0, 1.0))]);
        assert_eq!(
            lookup_price("gpt-5", &overrides),
            Some(price(1.0, 1.0, 1.0))
        );
        // A missing cache counter with discounted caching stays unknown.
        let mut missing = Usage {
            input_tokens: 10,
            ..Usage::default()
        };
        assert!(!apply_computed_cost(
            "gpt-5",
            &mut missing,
            &PriceTable::new()
        ));
        assert_eq!(missing.cost_source, "unknown");
        // Unknown models stay unknown.
        assert_eq!(compute_cost("mystery", &Usage::default()), None);
    }

    #[test]
    fn price_json_matches_go() {
        let golden: Vec<&str> = include_str!("../../testdata/golden/json.txt")
            .lines()
            .collect();
        assert_eq!(serde_json::to_string(&PRICES["gpt-5"]).unwrap(), golden[4]);
    }
}
