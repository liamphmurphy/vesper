//! Automatic subagent tier routing and per-harness Deep / Standard / Fast model ladders
//! (`SubagentTierRulesLogic.swift`).

use std::collections::HashMap;
use std::sync::OnceLock;

use regex::Regex;

/// Harness descriptor for subagent tier rules.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetSubagentHarnessSpec {
    pub id: String,
    pub label: String,
}

/// Per-harness model ladder (`deep`, `standard`, `fast`).
#[derive(
    Debug, Clone, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize, uniffi::Record,
)]
pub struct ShSetSubagentTierModels {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deep: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub standard: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fast: Option<String>,
}

/// Returns the ordered list of supported harness specs for subagent tier rules.
#[uniffi::export]
pub fn sh_set_subagent_harnesses() -> Vec<ShSetSubagentHarnessSpec> {
    vec![
        ShSetSubagentHarnessSpec {
            id: "claude-code".into(),
            label: "Claude Code".into(),
        },
        ShSetSubagentHarnessSpec {
            id: "codex".into(),
            label: "Codex".into(),
        },
        ShSetSubagentHarnessSpec {
            id: "antigravity".into(),
            label: "Antigravity".into(),
        },
    ]
}

/// Returns the display label for a tier key (`"deep"`, `"standard"`, `"fast"`).
#[uniffi::export]
pub fn sh_set_subagent_tier_label(tier: String) -> String {
    match tier.as_str() {
        "deep" => "Deep".into(),
        "standard" => "Standard".into(),
        "fast" => "Fast".into(),
        _ => tier,
    }
}

/// Filters out orchestrator wrapper entries, returning the surviving indices.
#[uniffi::export]
pub fn sh_set_subagent_selectable_model_indices(ids: Vec<String>, labels: Vec<String>) -> Vec<u32> {
    static ORCH_RE: OnceLock<Regex> = OnceLock::new();
    let re = ORCH_RE.get_or_init(|| Regex::new(r"(?i)\borchestrator\b").unwrap());
    let len = ids.len().min(labels.len());
    (0..len)
        .filter(|&i| {
            let combined = format!("{} {}", ids[i], labels[i]);
            !re.is_match(&combined)
        })
        .map(|i| i as u32)
        .collect()
}

/// True when a configured model ID is no longer present in a loaded non-empty live catalog.
#[uniffi::export]
pub fn sh_set_subagent_is_stale_model(model_id: Option<String>, catalog_ids: Vec<String>) -> bool {
    let Some(raw) = model_id else {
        return false;
    };
    let needle = raw.trim().to_lowercase();
    if needle.is_empty() || catalog_ids.is_empty() {
        return false;
    }
    !catalog_ids
        .iter()
        .any(|id| id.trim().to_lowercase() == needle)
}

/// Reads the configured model string for `tier` from `entry`.
#[uniffi::export]
pub fn sh_set_subagent_model_for_tier(
    tier: String,
    entry: Option<ShSetSubagentTierModels>,
) -> String {
    let Some(e) = entry else {
        return String::new();
    };
    match tier.as_str() {
        "deep" => e.deep.unwrap_or_default(),
        "standard" => e.standard.unwrap_or_default(),
        "fast" => e.fast.unwrap_or_default(),
        _ => String::new(),
    }
}

/// True when at least one tier has a non-whitespace model ID configured.
#[uniffi::export]
pub fn sh_set_subagent_has_custom_rules(entry: Option<ShSetSubagentTierModels>) -> bool {
    let Some(e) = entry else {
        return false;
    };
    [e.deep, e.standard, e.fast]
        .into_iter()
        .any(|v| v.as_deref().is_some_and(|s| !s.trim().is_empty()))
}

fn clean_entry(entry: &ShSetSubagentTierModels) -> Option<ShSetSubagentTierModels> {
    let trim_opt = |v: &Option<String>| -> Option<String> {
        v.as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
    };
    let deep = trim_opt(&entry.deep);
    let standard = trim_opt(&entry.standard);
    let fast = trim_opt(&entry.fast);
    if deep.is_none() && standard.is_none() && fast.is_none() {
        None
    } else {
        Some(ShSetSubagentTierModels {
            deep,
            standard,
            fast,
        })
    }
}

/// Returns an updated rules map with empty strings trimmed and empty harness entries removed.
#[uniffi::export]
pub fn sh_set_subagent_setting_model(
    rules: HashMap<String, ShSetSubagentTierModels>,
    harness: String,
    tier: String,
    model_id: String,
) -> HashMap<String, ShSetSubagentTierModels> {
    let mut next = HashMap::new();
    for (k, entry) in &rules {
        if k != &harness
            && let Some(clean) = clean_entry(entry)
        {
            next.insert(k.clone(), clean);
        }
    }
    let mut current = rules.get(&harness).cloned().unwrap_or_default();
    match tier.as_str() {
        "deep" => current.deep = Some(model_id),
        "standard" => current.standard = Some(model_id),
        "fast" => current.fast = Some(model_id),
        _ => {}
    }
    if let Some(clean) = clean_entry(&current) {
        next.insert(harness, clean);
    }
    next
}

/// Returns an updated rules map with the given harness removed and remaining entries cleaned.
#[uniffi::export]
pub fn sh_set_subagent_clearing_harness(
    rules: HashMap<String, ShSetSubagentTierModels>,
    harness: String,
) -> HashMap<String, ShSetSubagentTierModels> {
    let mut next = HashMap::new();
    for (k, entry) in &rules {
        if k != &harness
            && let Some(clean) = clean_entry(entry)
        {
            next.insert(k.clone(), clean);
        }
    }
    next
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selectable_models_filters_orchestrators() {
        let ids = vec![
            "gemini-4-carbon".into(),
            "gemini-pro-orchestrator".into(),
            "gemini-4-neon".into(),
            "gemini-pro-orchestrator-neon".into(),
            "gemini-4-hydrogen".into(),
        ];
        let labels = vec![
            "Gemini 4 Carbon".into(),
            "Orchestrator (Carbon)".into(),
            "Gemini 4 Neon".into(),
            "Orchestrator (Neon)".into(),
            "Gemini 4 Hydrogen".into(),
        ];
        assert_eq!(
            sh_set_subagent_selectable_model_indices(ids, labels),
            vec![0, 2, 4]
        );
    }

    #[test]
    fn stale_model_and_rules_mutations() {
        let live = vec![
            "gemini-4-carbon".into(),
            "gemini-4-neon".into(),
            "gemini-4-hydrogen".into(),
        ];
        assert!(!sh_set_subagent_is_stale_model(
            Some("GEMINI-4-NEON".into()),
            live.clone()
        ));
        assert!(sh_set_subagent_is_stale_model(
            Some("gemini-3.8-flash".into()),
            live
        ));
        assert!(!sh_set_subagent_is_stale_model(
            Some("gemini-3.8-flash".into()),
            vec![]
        ));

        let rules = sh_set_subagent_setting_model(
            HashMap::new(),
            "antigravity".into(),
            "deep".into(),
            " gemini-4-carbon ".into(),
        );
        let rules = sh_set_subagent_setting_model(
            rules,
            "antigravity".into(),
            "standard".into(),
            "gemini-4-neon".into(),
        );
        let rules = sh_set_subagent_setting_model(
            rules,
            "antigravity".into(),
            "fast".into(),
            "gemini-4-hydrogen".into(),
        );
        assert_eq!(
            rules["antigravity"],
            ShSetSubagentTierModels {
                deep: Some("gemini-4-carbon".into()),
                standard: Some("gemini-4-neon".into()),
                fast: Some("gemini-4-hydrogen".into()),
            }
        );

        let rules = sh_set_subagent_setting_model(
            rules,
            "claude-code".into(),
            "fast".into(),
            "haiku".into(),
        );
        let rules =
            sh_set_subagent_setting_model(rules, "claude-code".into(), "fast".into(), "".into());
        assert!(!rules.contains_key("claude-code"));

        let cleared = sh_set_subagent_clearing_harness(rules, "antigravity".into());
        assert!(cleared.is_empty());
    }
}
