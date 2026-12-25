//! Persona PR quality gate preset detection, required-section parsing, and report status labels
//! (`PRGateConfigDisplay.swift`).

pub const DEFAULT_REQUIRED_SECTIONS: &[&str] = &["Problem", "Change", "Verification", "Risk"];
pub const DEFAULT_MAX_REMEDIATION_ATTEMPTS: i64 = 2;

#[uniffi::export]
pub fn cc_chat_pr_gate_can_remediate(status_is_failed: bool, failed_count: i64) -> bool {
    status_is_failed && failed_count > 0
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
    fn remediation_status_label() {
        assert_eq!(
            cc_chat_pr_gate_remediation_status_label("failed".into(), Some(2), Some(2)),
            Some("Auto-fix exhausted (2/2)".into())
        );
    }
}
