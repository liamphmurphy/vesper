//! First-run Welcome Wizard state machine, copy, validation, harness setup, and draft evaluation
//! (`OnboardingLogic.swift`).

use crate::nav::nav_node::ShNavNode;
use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsOnboardingProfilePatch {
    pub emails: Option<Vec<String>>,
    pub name: String,
    pub role_title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsOnboardingHarnessGroupInput {
    pub harness: String,
    pub available: bool,
    pub model_count: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsOnboardingProposalInput {
    pub id: String,
    pub state: String,
    pub avatar_state: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsOnboardingDraftEvaluation {
    pub fresh_id: Option<String>,
    pub draft_id: Option<String>,
    pub failed: bool,
    pub waiting: bool,
    pub ready: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsOnboardingNavModel {
    pub id: String,
    pub title: String,
    pub section_title: String,
    pub items: Vec<ShNavNode>,
    pub selected_id: Option<String>,
}

fn step_meta(step: i64) -> (&'static str, &'static str) {
    match step {
        0 => ("Welcome", "star"),
        1 => ("About you", "users"),
        2 => ("Connect a harness", "agents"),
        3 => ("Tour of Vesper", "dashboard"),
        4 => ("Your first persona", "msg"),
        _ => ("Welcome", "star"),
    }
}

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
pub fn sh_ws_onboarding_setup_progress(step: i64) -> f64 {
    let total = 4.0;
    let completed = (step - 1).clamp(0, 4) as f64;
    completed / total
}

#[uniffi::export]
pub fn sh_ws_onboarding_row_state(row: i64, step: i64) -> String {
    if row < step - 1 {
        "done".to_string()
    } else if row == step - 1 {
        "current".to_string()
    } else {
        "todo".to_string()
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

#[uniffi::export]
pub fn sh_ws_onboarding_sidebar_nav_model(mode: String, step: i64) -> ShWsOnboardingNavModel {
    let steps: Vec<i64> = if mode == "harnessOnly" {
        vec![2]
    } else {
        vec![1, 2, 3, 4]
    };
    let items: Vec<ShNavNode> = steps
        .iter()
        .enumerate()
        .map(|(idx, &item_step)| {
            let state = if mode == "harnessOnly" {
                "current".to_string()
            } else {
                sh_ws_onboarding_row_state(idx as i64, step)
            };
            let (title, step_icon) = step_meta(item_step);
            let status_tone = match state.as_str() {
                "done" => Some("done".to_string()),
                "current" => Some("accent".to_string()),
                _ => None,
            };
            let trailing = match state.as_str() {
                "done" => Some("Done".to_string()),
                "current" => Some("Now".to_string()),
                _ => None,
            };
            ShNavNode {
                id: format!("step:{item_step}"),
                title: title.to_string(),
                icon: Some(if state == "done" {
                    "check".to_string()
                } else {
                    step_icon.to_string()
                }),
                status_tone,
                trailing,
                disabled: Some(state != "done"),
                ..Default::default()
            }
        })
        .collect();
    let selected_id = if steps.contains(&step) {
        Some(format!("step:{step}"))
    } else {
        None
    };
    ShWsOnboardingNavModel {
        id: "onboarding".to_string(),
        title: "Getting set up".to_string(),
        section_title: if mode == "harnessOnly" {
            "Harness required".to_string()
        } else {
            "Setup steps".to_string()
        },
        items,
        selected_id,
    }
}

#[uniffi::export]
pub fn sh_ws_onboarding_profile_patch(
    name: String,
    role: String,
    email: String,
    existing_emails: Option<Vec<String>>,
) -> ShWsOnboardingProfilePatch {
    let clean_name = name.trim().to_string();
    let clean_role = role.trim().to_string();
    let clean_email = email.trim().to_string();
    let emails = if clean_email.is_empty() {
        None
    } else {
        let mut list: Vec<String> = existing_emails
            .unwrap_or_default()
            .into_iter()
            .filter(|e| !e.eq_ignore_ascii_case(&clean_email))
            .collect();
        list.insert(0, clean_email);
        Some(list)
    };
    ShWsOnboardingProfilePatch {
        emails,
        name: clean_name,
        role_title: clean_role,
    }
}

#[uniffi::export]
pub fn sh_ws_onboarding_setup_harness(verified: Vec<String>) -> Option<String> {
    if verified.iter().any(|h| h == "claude-code") {
        Some("claude-code".to_string())
    } else {
        verified.into_iter().next()
    }
}

#[uniffi::export]
pub fn sh_ws_onboarding_harness_hint(verified: Vec<String>) -> String {
    if verified.is_empty() {
        return "Connect at least one to continue.".to_string();
    }
    let has_image = verified.iter().any(|h| h == "codex" || h == "antigravity");
    if has_image {
        String::new()
    } else {
        "Image generation stays off until Codex or Antigravity is connected.".to_string()
    }
}

#[uniffi::export]
pub fn sh_ws_onboarding_evaluate_draft(
    proposals: Vec<ShWsOnboardingProposalInput>,
    before_ids: Vec<String>,
    sent_at_epoch: Option<f64>,
    chat_running: Option<bool>,
    chat_updated_at_epoch: Option<f64>,
    proposals_updated_at_epoch: Option<f64>,
) -> ShWsOnboardingDraftEvaluation {
    let before: HashSet<&str> = before_ids.iter().map(String::as_str).collect();
    let fresh = proposals
        .iter()
        .rev()
        .find(|p| !before.contains(p.id.as_str()) && p.state == "pending");
    let draft = fresh.or_else(|| proposals.iter().rev().find(|p| p.state == "pending"));
    let settled =
        fresh.is_some() && fresh.and_then(|p| p.avatar_state.as_deref()) != Some("pending");
    let turn_over = match (sent_at_epoch, chat_running, chat_updated_at_epoch) {
        (Some(sent), Some(running), Some(updated)) => !running && updated > sent,
        _ => false,
    };
    let failed = match (
        sent_at_epoch,
        fresh,
        turn_over,
        proposals_updated_at_epoch,
        chat_updated_at_epoch,
    ) {
        (Some(_), None, true, Some(prop_upd), Some(chat_upd)) => prop_upd >= chat_upd,
        _ => false,
    };
    let waiting = sent_at_epoch.is_some() && !settled && !failed;
    let ready = draft.is_some() && draft.and_then(|p| p.avatar_state.as_deref()) != Some("pending");
    ShWsOnboardingDraftEvaluation {
        fresh_id: fresh.map(|p| p.id.clone()),
        draft_id: draft.map(|p| p.id.clone()),
        failed,
        waiting,
        ready,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wizard_mode_and_progress() {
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
        assert_eq!(sh_ws_onboarding_setup_progress(2), 0.25);
        assert_eq!(sh_ws_onboarding_setup_progress(4), 0.75);
        assert_eq!(sh_ws_onboarding_greeting(8), "Good morning");
        assert_eq!(sh_ws_onboarding_greeting(14), "Good afternoon");
        assert_eq!(sh_ws_onboarding_greeting(21), "Good evening");
    }

    #[test]
    fn sidebar_rows_mark_completed_steps_clickable() {
        let nav = sh_ws_onboarding_sidebar_nav_model("full".into(), 2);
        assert_eq!(nav.items.len(), 4);
        assert_eq!(nav.items[0].icon.as_deref(), Some("check"));
        assert_eq!(nav.items[0].disabled, Some(false));
        assert_eq!(nav.items[1].status_tone.as_deref(), Some("accent"));
        assert_eq!(nav.items[2].disabled, Some(true));
        assert_eq!(nav.selected_id.as_deref(), Some("step:2"));
    }

    #[test]
    fn profile_and_harness_helpers() {
        let patch = sh_ws_onboarding_profile_patch(
            "Ada".into(),
            "Engineer".into(),
            "ada@example.com".into(),
            Some(vec!["me@localhost".into(), "ADA@EXAMPLE.COM".into()]),
        );
        assert_eq!(
            patch.emails,
            Some(vec!["ada@example.com".into(), "me@localhost".into()])
        );
        assert_eq!(
            sh_ws_onboarding_setup_harness(vec!["codex".into(), "claude-code".into()]).as_deref(),
            Some("claude-code")
        );
        assert_eq!(
            sh_ws_onboarding_harness_hint(vec!["claude-code".into()]),
            "Image generation stays off until Codex or Antigravity is connected."
        );
        assert_eq!(
            sh_ws_onboarding_harness_hint(vec!["antigravity".into()]),
            ""
        );
    }

    #[test]
    fn draft_bullets_and_evaluation() {
        let settled = sh_ws_onboarding_evaluate_draft(
            vec![ShWsOnboardingProposalInput {
                id: "p1".into(),
                state: "pending".into(),
                avatar_state: Some("ready".into()),
            }],
            vec![],
            Some(1000.0),
            Some(false),
            Some(1005.0),
            Some(1006.0),
        );
        assert!(settled.ready && !settled.waiting && !settled.failed);
        assert_eq!(settled.fresh_id.as_deref(), Some("p1"));
    }
}
