//! Persona PR quality gate preset detection, required-section parsing, and report status labels
//! (`PRGateConfigDisplay.swift`).

use std::collections::HashSet;

pub const DEFAULT_REQUIRED_SECTIONS: &[&str] = &["Problem", "Change", "Verification", "Risk"];
pub const DEFAULT_MAX_REMEDIATION_ATTEMPTS: i64 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcChatPrGatePreset {
    Off,
    Fast,
    Standard,
    Strict,
    Custom,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatPersonaPrGatesInput {
    pub pr_contract: Option<bool>,
    pub clean_worktree: Option<bool>,
    pub diff_budget: Option<bool>,
    pub test_paired: Option<bool>,
    pub no_secrets_and_patterns: Option<bool>,
    pub build: Option<bool>,
    pub lint: Option<bool>,
    pub tests: Option<bool>,
    pub codegen_sync: Option<bool>,
    pub no_unwired_exports: Option<bool>,
    pub required_sections: Option<Vec<String>>,
    pub block_auto_push: Option<bool>,
    pub require_override: Option<bool>,
    pub auto_remediate: Option<bool>,
    pub max_remediation_attempts: Option<i64>,
    pub max_title_length: Option<i64>,
    pub draft_exempt: Option<bool>,
    pub max_changed_lines: Option<i64>,
    pub max_changed_files: Option<i64>,
}

#[uniffi::export]
pub fn cc_chat_pr_gate_parse_required_sections(raw: String) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for piece in raw.split([',', '\n']) {
        let trimmed = piece.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_lowercase()) {
            out.push(trimmed.to_string());
        }
    }
    if out.is_empty() {
        DEFAULT_REQUIRED_SECTIONS
            .iter()
            .map(|s| (*s).to_string())
            .collect()
    } else {
        out
    }
}

#[uniffi::export]
pub fn cc_chat_pr_gate_format_required_sections(sections: Option<Vec<String>>) -> String {
    match sections {
        Some(list) if !list.is_empty() => list.join(", "),
        _ => DEFAULT_REQUIRED_SECTIONS.join(", "),
    }
}

#[uniffi::export]
pub fn cc_chat_pr_gate_detect_preset(g: CcChatPersonaPrGatesInput) -> CcChatPrGatePreset {
    let pr = g.pr_contract == Some(true);
    let cw = g.clean_worktree == Some(true);
    let db = g.diff_budget == Some(true);
    let tp = g.test_paired == Some(true);
    let sec = g.no_secrets_and_patterns == Some(true);
    let b = g.build == Some(true);
    let l = g.lint == Some(true);
    let t = g.tests == Some(true);
    let cg = g.codegen_sync == Some(true);
    let ue = g.no_unwired_exports == Some(true);

    if !(pr || cw || db || tp || sec || b || l || t || cg || ue) {
        return CcChatPrGatePreset::Off;
    }

    let secs: Vec<String> = match g.required_sections {
        Some(list) if !list.is_empty() => list,
        _ => DEFAULT_REQUIRED_SECTIONS
            .iter()
            .map(|s| (*s).to_string())
            .collect(),
    };
    let default_secs = secs.len() == DEFAULT_REQUIRED_SECTIONS.len()
        && secs
            .iter()
            .zip(DEFAULT_REQUIRED_SECTIONS.iter())
            .all(|(a, b)| a.eq_ignore_ascii_case(b));

    if !g.block_auto_push.unwrap_or(true) || !g.require_override.unwrap_or(true) {
        return CcChatPrGatePreset::Custom;
    }
    let auto_rem = g.auto_remediate.unwrap_or(true);
    if !auto_rem
        || g.max_remediation_attempts
            .unwrap_or(DEFAULT_MAX_REMEDIATION_ATTEMPTS)
            != DEFAULT_MAX_REMEDIATION_ATTEMPTS
    {
        return CcChatPrGatePreset::Custom;
    }
    if pr && (g.max_title_length.unwrap_or(72) != 72 || !default_secs) {
        return CcChatPrGatePreset::Custom;
    }
    if (pr || db || t) && !g.draft_exempt.unwrap_or(true) {
        return CcChatPrGatePreset::Custom;
    }
    if pr && cw && sec && !db && !tp && !b && !l && !t && !cg && !ue {
        return CcChatPrGatePreset::Fast;
    }
    let lines = g.max_changed_lines.unwrap_or(600);
    let files = g.max_changed_files.unwrap_or(15);
    if pr && cw && db && lines == 600 && files == 15 && tp && sec && b && l && t && !cg && !ue {
        return CcChatPrGatePreset::Standard;
    }
    if pr && cw && db && lines == 400 && files == 12 && tp && sec && b && l && t && cg && ue {
        return CcChatPrGatePreset::Strict;
    }
    CcChatPrGatePreset::Custom
}

#[uniffi::export]
pub fn cc_chat_pr_gate_can_remediate(status_is_failed: bool, failed_count: i64) -> bool {
    status_is_failed && failed_count > 0
}

#[uniffi::export]
pub fn cc_chat_pr_gate_skipped_note(
    gates_skipped: bool,
    skip_reason: Option<String>,
) -> Option<String> {
    if !gates_skipped {
        return None;
    }
    let base =
        "Gates skipped at your request. Only the secrets scan ran, so this push waits for you.";
    match skip_reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(reason) => Some(format!("{base} You said: “{reason}”")),
        None => Some(base.to_string()),
    }
}

#[uniffi::export]
pub fn cc_chat_pr_gate_remediation_status_label(
    status_raw: String,
    remediation_attempt: Option<i64>,
    max_remediation_attempts: Option<i64>,
) -> Option<String> {
    let attempt = remediation_attempt.filter(|&a| a > 0)?;
    if let Some(max_attempts) = max_remediation_attempts.filter(|&m| m > 0) {
        if status_raw == "failed" && attempt >= max_attempts {
            return Some(format!("Auto-fix exhausted ({attempt}/{max_attempts})"));
        }
        if status_raw == "passed" {
            return Some(format!("Auto-fixed (attempt {attempt}/{max_attempts})"));
        }
        return Some(format!("Auto-fix attempt {attempt}/{max_attempts}"));
    }
    if status_raw == "passed" {
        Some(format!("Auto-fixed (attempt {attempt})"))
    } else {
        Some(format!("Auto-fix attempt {attempt}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sections_and_detects_presets() {
        assert_eq!(
            cc_chat_pr_gate_parse_required_sections("Problem, change, problem\nRisk".into()),
            vec!["Problem", "change", "Risk"]
        );
        assert_eq!(
            cc_chat_pr_gate_parse_required_sections(" , ".into()),
            vec!["Problem", "Change", "Verification", "Risk"]
        );

        let fast = CcChatPersonaPrGatesInput {
            pr_contract: Some(true),
            clean_worktree: Some(true),
            diff_budget: None,
            test_paired: None,
            no_secrets_and_patterns: Some(true),
            build: None,
            lint: None,
            tests: None,
            codegen_sync: None,
            no_unwired_exports: None,
            required_sections: None,
            block_auto_push: None,
            require_override: None,
            auto_remediate: None,
            max_remediation_attempts: None,
            max_title_length: None,
            draft_exempt: None,
            max_changed_lines: None,
            max_changed_files: None,
        };
        assert_eq!(
            cc_chat_pr_gate_detect_preset(fast),
            CcChatPrGatePreset::Fast
        );
    }

    #[test]
    fn skipped_note_and_remediation_label() {
        assert_eq!(
            cc_chat_pr_gate_skipped_note(true, Some("hotfix".into())),
            Some("Gates skipped at your request. Only the secrets scan ran, so this push waits for you. You said: “hotfix”".into())
        );
        assert_eq!(
            cc_chat_pr_gate_remediation_status_label("failed".into(), Some(2), Some(2)),
            Some("Auto-fix exhausted (2/2)".into())
        );
    }
}
