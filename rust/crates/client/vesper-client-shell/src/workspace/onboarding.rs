//! First-run Welcome Wizard state machine, copy, validation, harness setup, and draft evaluation
//! (`OnboardingLogic.swift`).

#[uniffi::export]
pub fn sh_ws_onboarding_wizard_mode(
    has_user: bool,
    onboarded_at: Option<String>,
    harness_connected: Option<bool>,
    force_setup: bool,
) -> Option<String> {
    if force_setup {
        return Some("full".to_string());
    }
    if !has_user {
        return None;
    }
    let is_onboarded = onboarded_at
        .as_deref()
        .map(|s| !s.is_empty())
        .unwrap_or(false);
    if !is_onboarded {
        return Some("full".to_string());
    }
    if harness_connected == Some(false) {
        Some("harnessOnly".to_string())
    } else {
        None
    }
}

#[uniffi::export]
pub fn sh_ws_onboarding_greeting(hour: i64) -> String {
    if (5..12).contains(&hour) {
        "Good morning".to_string()
    } else if (12..18).contains(&hour) {
        "Good afternoon".to_string()
    } else {
        "Good evening".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wizard_mode_and_greeting() {
        assert_eq!(sh_ws_onboarding_wizard_mode(false, None, None, false), None);
        assert_eq!(
            sh_ws_onboarding_wizard_mode(false, None, None, true).as_deref(),
            Some("full")
        );
        assert_eq!(
            sh_ws_onboarding_wizard_mode(
                true,
                Some("2026-11-20T00:00:00Z".into()),
                Some(false),
                false
            )
            .as_deref(),
            Some("harnessOnly")
        );
        assert_eq!(
            sh_ws_onboarding_wizard_mode(
                true,
                Some("2026-11-20T00:00:00Z".into()),
                Some(true),
                false
            ),
            None
        );
        assert_eq!(sh_ws_onboarding_greeting(8), "Good morning");
        assert_eq!(sh_ws_onboarding_greeting(14), "Good afternoon");
        assert_eq!(sh_ws_onboarding_greeting(21), "Good evening");
    }
}
