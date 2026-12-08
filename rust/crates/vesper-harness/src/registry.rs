//! `harness.For` / `harness.ForConfigured`: the adapter for a resolved
//! harness name.

use crate::agentdef::{HARNESS_ANTIGRAVITY, HARNESS_CLAUDE_CODE, HARNESS_CODEX, HARNESS_LOCAL};
use crate::antigravity::Antigravity;
use crate::claude::ClaudeCode;
use crate::codex::Codex;
use crate::core::{Harness, HarnessError, PriceTable, Usage};
use crate::local::LocalHarness;

/// The adapter for `name` with no price overrides and no session baseline.
pub fn for_name(name: &str) -> Result<Box<dyn Harness>, HarnessError> {
    for_configured(name, &PriceTable::default(), &Usage::default())
}

/// The adapter for `name`, configured with the operator's model price
/// overrides and the session's cumulative usage so far. Each adapter takes
/// only what its CLI needs: Claude reports its own cost (baseline only),
/// Antigravity reports no session totals (prices only).
pub fn for_configured(
    name: &str,
    prices: &PriceTable,
    baseline: &Usage,
) -> Result<Box<dyn Harness>, HarnessError> {
    match name {
        HARNESS_CLAUDE_CODE => Ok(Box::new(ClaudeCode {
            baseline: baseline.clone(),
        })),
        HARNESS_CODEX => Ok(Box::new(Codex {
            prices: prices.clone(),
            baseline: baseline.clone(),
        })),
        HARNESS_ANTIGRAVITY => Ok(Box::new(Antigravity {
            prices: prices.clone(),
        })),
        HARNESS_LOCAL => Ok(Box::new(LocalHarness::default())),
        _ => Err(HarnessError::UnknownHarness(name.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_resolved_harness_has_an_adapter() {
        for name in [
            HARNESS_CLAUDE_CODE,
            HARNESS_CODEX,
            HARNESS_ANTIGRAVITY,
            HARNESS_LOCAL,
        ] {
            assert_eq!(for_name(name).unwrap().name(), name);
        }
    }

    #[test]
    fn unknown_names_fail_like_go() {
        let err = for_name("gpt-cli").err().unwrap();
        assert_eq!(err.to_string(), r#"harness: unknown harness "gpt-cli""#);
    }
}
