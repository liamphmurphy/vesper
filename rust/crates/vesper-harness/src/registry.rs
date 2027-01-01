//! `harness.For` / `harness.ForConfigured`: the adapter for a resolved
//! harness name.

use std::path::{Path, PathBuf};

use crate::agentdef::{HARNESS_ANTIGRAVITY, HARNESS_CLAUDE_CODE, HARNESS_CODEX};
use crate::antigravity::{self, Antigravity};
use crate::claude::ClaudeCode;
use crate::codex::Codex;
use crate::core::{Harness, HarnessError, PriceTable, Usage};

/// Collects generated images from a harness's own home directory for harnesses
/// whose [`ImageDelivery`](crate::agentdef::ImageDelivery) is `Collected`.
/// Returns an empty list for harnesses that write directly to the outbox.
pub fn collect_generated_images(
    harness: &str,
    home: &Path,
    extra_tmp_dirs: &[PathBuf],
    session_id: &str,
    reported_paths: &[String],
    max_files: usize,
    max_file_bytes: usize,
) -> Vec<(String, Vec<u8>)> {
    match harness {
        HARNESS_ANTIGRAVITY => antigravity::collect_generated_images(
            home,
            extra_tmp_dirs,
            session_id,
            reported_paths,
            max_files,
            max_file_bytes,
        ),
        _ => Vec::new(),
    }
}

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
        _ => Err(HarnessError::UnknownHarness(name.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_resolved_harness_has_an_adapter() {
        for name in crate::agentdef::HARNESSES {
            assert_eq!(for_name(name).unwrap().name(), name);
        }
    }

    #[test]
    fn desktop_chat_cases_cover_each_registered_harness_once() {
        let catalog: Vec<serde_json::Value> =
            serde_json::from_str(include_str!("../../../../protocol/chat-harnesses.json")).unwrap();
        let mut cases: Vec<_> = catalog
            .iter()
            .map(|row| row["harness"].as_str().unwrap())
            .collect();
        let mut names = crate::agentdef::HARNESSES;
        cases.sort_unstable();
        names.sort_unstable();
        assert_eq!(
            cases, names,
            "update protocol/chat-harnesses.json for the GPUI tests"
        );
    }

    /// A blank model (a goal verifier left on "the harness default") must
    /// leave the model flag out on every harness: `claude --model ""` fails.
    #[test]
    fn every_harness_omits_the_model_flag_for_a_blank_model() {
        use crate::core::{Turn, Workspace};
        let ws = Workspace {
            dir: "/workspace".into(),
            mcp_url: "http://api:8000/mcp".into(),
            token: "tok".into(),
            ..Workspace::default()
        };
        let model_flag = |argv: &[String]| {
            argv.iter()
                .position(|a| a == "--model" || a == "-m")
                .map(|i| argv.get(i + 1).cloned().unwrap_or_default())
        };
        for name in crate::agentdef::HARNESSES {
            let h = for_name(name).unwrap();
            for model in ["", "  "] {
                let mut turn = Turn {
                    prompt: "hi".into(),
                    config_tag: "t1".into(),
                    ..Turn::default()
                };
                turn.spec.model = model.into();
                let inv = h.invocation(&ws, &turn).unwrap();
                assert_eq!(
                    model_flag(&inv.argv),
                    None,
                    "{name} {model:?}: {:?}",
                    inv.argv
                );
            }
            let mut turn = Turn {
                prompt: "hi".into(),
                config_tag: "t1".into(),
                ..Turn::default()
            };
            turn.spec.model = "some-model".into();
            let inv = h.invocation(&ws, &turn).unwrap();
            assert!(
                model_flag(&inv.argv).is_some_and(|m| !m.is_empty()),
                "{name} should pass a set model: {:?}",
                inv.argv
            );
        }
    }

    #[test]
    fn unknown_names_fail_like_go() {
        let err = for_name("gpt-cli").err().unwrap();
        assert_eq!(err.to_string(), r#"harness: unknown harness "gpt-cli""#);
    }
}
