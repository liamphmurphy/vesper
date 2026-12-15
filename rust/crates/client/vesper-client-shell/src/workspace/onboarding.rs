//! First-run Welcome Wizard state machine, copy, validation, harness setup, and draft evaluation
//! (`OnboardingLogic.swift`).

use crate::nav::nav_node::ShNavNode;
use std::collections::{HashMap, HashSet};

pub const NAME_MAX: usize = 80;
pub const ROLE_MAX: usize = 80;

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
pub fn sh_ws_onboarding_initial_step(mode: String) -> i64 {
    if mode == "harnessOnly" { 2 } else { 0 }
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
pub fn sh_ws_onboarding_assistant_line(step: i64, mode: String, hour: i64) -> String {
    if mode == "harnessOnly" {
        return "Chats need a mind to run on again: connect Claude Code, Codex, Antigravity or any mix."
            .to_string();
    }
    match step {
        0 => format!(
            "{}. I\u{2019}m your Assistant. Let\u{2019}s get Vesper ready for you; it takes about a minute.",
            sh_ws_onboarding_greeting(hour)
        ),
        1 => "First, how should I address you, and what do you do? Every persona will know this from the first message.".to_string(),
        2 => "Next, I need a mind to run on. Connect Claude Code, Codex, Antigravity or any mix.".to_string(),
        3 => "Here\u{2019}s a quick tour of Vesper\u{2019}s built-in apps\u{2014}everything you can jump into from the sidebar.".to_string(),
        _ => "Lastly, who else would you like to talk to? Describe them in your own words and I\u{2019}ll draft them.".to_string(),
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
pub fn sh_ws_onboarding_step_from_nav(navigator_id: String, item_id: String) -> Option<i64> {
    if navigator_id != "onboarding" {
        return None;
    }
    let raw: i64 = item_id.strip_prefix("step:")?.parse().ok()?;
    if (0..=4).contains(&raw) {
        Some(raw)
    } else {
        None
    }
}

#[uniffi::export]
pub fn sh_ws_onboarding_initial_of(name: String) -> String {
    match name.trim().chars().next() {
        Some(ch) => ch.to_uppercase().to_string(),
        None => "?".to_string(),
    }
}

#[uniffi::export]
pub fn sh_ws_onboarding_prefill_name(name: Option<String>) -> String {
    let trimmed = name.as_deref().unwrap_or("").trim();
    if trimmed.is_empty() || trimmed == "Local user" {
        String::new()
    } else {
        trimmed.to_string()
    }
}

#[uniffi::export]
pub fn sh_ws_onboarding_prefill_email(email: Option<String>) -> String {
    let trimmed = email.as_deref().unwrap_or("").trim();
    let lower = trimmed.to_ascii_lowercase();
    if trimmed.is_empty() || lower == "me@localhost" || lower == "me@localhost.com" {
        String::new()
    } else {
        trimmed.to_string()
    }
}

#[uniffi::export]
pub fn sh_ws_onboarding_is_valid_role(role: String) -> bool {
    role.trim().chars().count() <= ROLE_MAX
}

#[uniffi::export]
pub fn sh_ws_onboarding_is_valid_name(name: String) -> bool {
    let trimmed = name.trim();
    !trimmed.is_empty() && trimmed.chars().count() <= NAME_MAX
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
pub fn sh_ws_onboarding_should_save_work_memory(
    role: String,
    previous_role: Option<String>,
) -> bool {
    let clean = role.trim();
    let prev = previous_role.as_deref().unwrap_or("").trim();
    !clean.is_empty() && clean != prev
}

#[uniffi::export]
pub fn sh_ws_onboarding_credential_placeholder(harness: String, kind: String) -> String {
    match harness.as_str() {
        "antigravity" => "Paste Antigravity login",
        "codex" => {
            if kind == "subscription" {
                "Paste auth.json"
            } else {
                "OPENAI_API_KEY"
            }
        }
        _ => {
            if kind == "subscription" {
                "Paste .credentials.json or setup-token"
            } else {
                "ANTHROPIC_API_KEY"
            }
        }
    }
    .to_string()
}

#[uniffi::export]
pub fn sh_ws_onboarding_credential_help(harness: String, kind: String) -> String {
    match harness.as_str() {
        "antigravity" => {
            "Sign in with Google Antigravity above, or paste a saved Antigravity login bundle."
        }
        "codex" => {
            if kind == "subscription" {
                "Sign in above, or run `codex login` and paste ~/.codex/auth.json."
            } else {
                "An OpenAI API key from platform.openai.com (starts with sk-)."
            }
        }
        _ => {
            if kind == "subscription" {
                "Sign in above, or paste ~/.claude/.credentials.json from `claude auth login --claudeai` or a setup-token from `claude setup-token`."
            } else {
                "An Anthropic API key from console.anthropic.com (starts with sk-ant-)."
            }
        }
    }
    .to_string()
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
pub fn sh_ws_onboarding_already_verified_harnesses(
    groups: Vec<ShWsOnboardingHarnessGroupInput>,
) -> HashMap<String, i64> {
    let mut out = HashMap::new();
    for g in groups {
        if g.available && g.model_count > 0 {
            out.insert(g.harness, g.model_count);
        }
    }
    out
}

#[uniffi::export]
pub fn sh_ws_onboarding_next_tour_index(current: i64, count: i64) -> Option<i64> {
    if count <= 0 || current + 1 >= count {
        return None;
    }
    Some((current + 1).max(0))
}

#[uniffi::export]
pub fn sh_ws_onboarding_previous_tour_index(current: i64) -> Option<i64> {
    if current > 0 { Some(current - 1) } else { None }
}

#[uniffi::export]
pub fn sh_ws_onboarding_draft_prompt(description: String) -> String {
    let trimmed = description.trim();
    format!(
        "(Vesper setup) I\u{2019}m setting up Vesper and would like a new persona to talk to. In my words: \"{trimmed}\"\n\n\
         Call propose_persona once now with a short, memorable name, a fitting tone and colour, instructions written to it in the second person \
         (three or four short sentences on how it works and what it focuses on) and a one-sentence reason. Give it a profile picture with \
         avatar_prompt only if you can make images. Then reply with one short sentence."
    )
}

#[uniffi::export]
pub fn sh_ws_onboarding_refine_prompt(change: String) -> String {
    let trimmed = change.trim();
    format!(
        "(Vesper setup) Change the draft: \"{trimmed}\"\n\nCall propose_persona again with the whole updated persona, then reply with one short sentence."
    )
}

#[uniffi::export]
pub fn sh_ws_onboarding_draft_bullets(instructions: String) -> Vec<String> {
    let raw = instructions.trim();
    if raw.is_empty() {
        return vec![];
    }
    // Split on newlines or whitespace following '.', '!', or '?'.
    let mut pieces: Vec<String> = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '\n' {
            pieces.push(std::mem::take(&mut cur));
            while i + 1 < chars.len() && chars[i + 1] == '\n' {
                i += 1;
            }
            i += 1;
            continue;
        }
        cur.push(ch);
        if matches!(ch, '.' | '!' | '?') && i + 1 < chars.len() && chars[i + 1].is_whitespace() {
            pieces.push(std::mem::take(&mut cur));
            while i + 1 < chars.len() && chars[i + 1].is_whitespace() {
                i += 1;
            }
        }
        i += 1;
    }
    if !cur.is_empty() {
        pieces.push(cur);
    }

    let mut out = Vec::new();
    for piece in pieces {
        let mut line = piece.trim();
        if let Some(rest) = line
            .strip_prefix('-')
            .or_else(|| line.strip_prefix('*'))
            .or_else(|| line.strip_prefix('•'))
        {
            line = rest.trim_start();
        }
        if let Some(stripped) = line.strip_suffix('.').or_else(|| line.strip_suffix('!')) {
            line = stripped;
        }
        line = line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line
            .strip_prefix("You ")
            .or_else(|| line.strip_prefix("you "))
        {
            line = rest.trim_start();
        }
        let mut chars_it = line.chars();
        if let Some(first) = chars_it.next() {
            let cap = format!("{}{}", first.to_uppercase(), chars_it.as_str());
            out.push(cap);
            if out.len() == 3 {
                break;
            }
        }
    }
    out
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
        assert_eq!(sh_ws_onboarding_initial_of("  ada lovelace".into()), "A");
        assert_eq!(sh_ws_onboarding_initial_of("   ".into()), "?");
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
        let bullets = sh_ws_onboarding_draft_bullets(
            "You reproduce a bug before fixing it. You lead with the answer. You push back with alternatives. You also write tests.".into(),
        );
        assert_eq!(
            bullets,
            vec![
                "Reproduce a bug before fixing it",
                "Lead with the answer",
                "Push back with alternatives",
            ]
        );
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
