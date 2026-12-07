//! Space Coordinator thread bucketing, budget formatting, and inbox ID parsing
//! (`SpaceCoordinatorLogic.swift`).

use crate::shell::nav::api_date::sh_nav_parse_rfc3339;
use crate::shell::workspace::spaces::sh_ws_spaces_format_tokens;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsSpaceCoordThreadInput {
    pub chat_id: String,
    pub coordinator_state: String,
    pub pending_approvals: i64,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsSpaceCoordGroupedIds {
    pub waiting_on_you: Vec<String>,
    pub working: Vec<String>,
    pub ready_for_review: Vec<String>,
    pub resolved: Vec<String>,
}

fn newest_first_cmp(
    a: &ShWsSpaceCoordThreadInput,
    b: &ShWsSpaceCoordThreadInput,
) -> std::cmp::Ordering {
    let ta = sh_nav_parse_rfc3339(a.updated_at.clone()).unwrap_or(f64::NEG_INFINITY);
    let tb = sh_nav_parse_rfc3339(b.updated_at.clone()).unwrap_or(f64::NEG_INFINITY);
    if ta != tb {
        tb.total_cmp(&ta)
    } else {
        a.chat_id.cmp(&b.chat_id)
    }
}

#[uniffi::export]
pub fn sh_ws_space_coord_group_threads(
    threads: Vec<ShWsSpaceCoordThreadInput>,
) -> ShWsSpaceCoordGroupedIds {
    let mut waiting = Vec::new();
    let mut working = Vec::new();
    let mut ready = Vec::new();
    let mut resolved = Vec::new();

    for t in threads {
        match t.coordinator_state.as_str() {
            "waiting_on_you" | "paused_budget" => waiting.push(t),
            "working" => working.push(t),
            "ready_for_review" => ready.push(t),
            "resolved" => resolved.push(t),
            _ => working.push(t),
        }
    }

    waiting.sort_by(|a, b| {
        let a_paused = i32::from(a.coordinator_state == "paused_budget");
        let b_paused = i32::from(b.coordinator_state == "paused_budget");
        if a_paused != b_paused {
            return b_paused.cmp(&a_paused);
        }
        if a.pending_approvals != b.pending_approvals {
            return b.pending_approvals.cmp(&a.pending_approvals);
        }
        newest_first_cmp(a, b)
    });
    working.sort_by(newest_first_cmp);
    ready.sort_by(newest_first_cmp);
    resolved.sort_by(newest_first_cmp);

    ShWsSpaceCoordGroupedIds {
        waiting_on_you: waiting.into_iter().map(|t| t.chat_id).collect(),
        working: working.into_iter().map(|t| t.chat_id).collect(),
        ready_for_review: ready.into_iter().map(|t| t.chat_id).collect(),
        resolved: resolved.into_iter().map(|t| t.chat_id).collect(),
    }
}

fn title_case_words(raw: &str) -> String {
    raw.split(' ')
        .map(|w| {
            let mut chars = w.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str().to_lowercase()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[uniffi::export]
pub fn sh_ws_space_coord_state_label(state: String) -> String {
    match state.as_str() {
        "working" => "Working".to_string(),
        "waiting_on_you" => "Waiting on You".to_string(),
        "ready_for_review" => "Ready for Review".to_string(),
        "paused_budget" => "Budget Paused".to_string(),
        "resolved" => "Resolved".to_string(),
        other => title_case_words(&other.replace('_', " ")),
    }
}

#[uniffi::export]
pub fn sh_ws_space_coord_tier_label(tier: String) -> String {
    match tier.as_str() {
        "auto" => "Auto".to_string(),
        "fast" => "Fast".to_string(),
        "standard" => "Standard".to_string(),
        "deep" => "Deep".to_string(),
        other => title_case_words(other),
    }
}

#[uniffi::export]
pub fn sh_ws_space_coord_budget_paused_reason_label(reason: Option<String>) -> String {
    match reason.as_deref() {
        Some("rate_limit") => "Rate limit".to_string(),
        Some("token_cap") => "Token cap".to_string(),
        _ => "Paused".to_string(),
    }
}

#[uniffi::export]
pub fn sh_ws_space_coord_budget_label(used: i64, cap: Option<i64>) -> String {
    let used_text = sh_ws_spaces_format_tokens(used.max(0), true);
    if let Some(c) = cap
        && c > 0
    {
        let cap_text = sh_ws_spaces_format_tokens(c, true);
        return format!("{used_text} / {cap_text}");
    }
    format!("{used_text} tok")
}

#[uniffi::export]
pub fn sh_ws_space_coord_budget_fraction(used: i64, cap: Option<i64>) -> Option<f64> {
    let c = cap?;
    if c <= 0 {
        return None;
    }
    Some(((used.max(0) as f64) / (c as f64)).clamp(0.0, 1.0))
}

fn is_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 36 {
        return false;
    }
    for (i, &ch) in b.iter().enumerate() {
        if matches!(i, 8 | 13 | 18 | 23) {
            if ch != b'-' {
                return false;
            }
        } else if !ch.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

fn extract_uuid_suffix(id: &str, prefix: &str) -> Option<String> {
    let suffix = id.strip_prefix(prefix)?;
    if is_uuid(suffix) {
        Some(suffix.to_string())
    } else {
        None
    }
}

#[uniffi::export]
pub fn sh_ws_space_coord_budget_paused_chat_id(inbox_item_id: String) -> Option<String> {
    extract_uuid_suffix(&inbox_item_id, "budget_paused:")
}

#[uniffi::export]
pub fn sh_ws_space_coord_memory_proposal_id(inbox_item_id: String) -> Option<String> {
    extract_uuid_suffix(&inbox_item_id, "space_memory_proposal:")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_and_prioritizes_paused_and_approvals() {
        let res = sh_ws_space_coord_group_threads(vec![
            ShWsSpaceCoordThreadInput {
                chat_id: "t-resolved".into(),
                coordinator_state: "resolved".into(),
                pending_approvals: 0,
                updated_at: "2026-12-04T05:01:00Z".into(),
            },
            ShWsSpaceCoordThreadInput {
                chat_id: "t-working".into(),
                coordinator_state: "working".into(),
                pending_approvals: 0,
                updated_at: "2026-12-04T05:02:00Z".into(),
            },
            ShWsSpaceCoordThreadInput {
                chat_id: "t-ready".into(),
                coordinator_state: "ready_for_review".into(),
                pending_approvals: 0,
                updated_at: "2026-12-04T05:03:00Z".into(),
            },
            ShWsSpaceCoordThreadInput {
                chat_id: "t-wait-1".into(),
                coordinator_state: "waiting_on_you".into(),
                pending_approvals: 1,
                updated_at: "2026-12-04T05:05:00Z".into(),
            },
            ShWsSpaceCoordThreadInput {
                chat_id: "t-wait-2".into(),
                coordinator_state: "waiting_on_you".into(),
                pending_approvals: 3,
                updated_at: "2026-12-04T05:04:00Z".into(),
            },
            ShWsSpaceCoordThreadInput {
                chat_id: "t-paused".into(),
                coordinator_state: "paused_budget".into(),
                pending_approvals: 0,
                updated_at: "2026-12-04T05:00:00Z".into(),
            },
        ]);
        assert_eq!(res.waiting_on_you, vec!["t-paused", "t-wait-2", "t-wait-1"]);
        assert_eq!(res.working, vec!["t-working"]);
        assert_eq!(res.ready_for_review, vec!["t-ready"]);
        assert_eq!(res.resolved, vec!["t-resolved"]);
    }

    #[test]
    fn budget_and_uuid_parsing() {
        assert_eq!(
            sh_ws_space_coord_budget_label(12_500, Some(50_000)),
            "12.5k / 50k"
        );
        assert_eq!(sh_ws_space_coord_budget_label(400, None), "400 tok");
        assert_eq!(
            sh_ws_space_coord_budget_fraction(25_000, Some(50_000)),
            Some(0.5)
        );
        assert_eq!(
            sh_ws_space_coord_budget_fraction(80_000, Some(50_000)),
            Some(1.0)
        );
        assert_eq!(sh_ws_space_coord_budget_fraction(1_000, None), None);

        let uuid = "01a23f77-4d27-7f3f-8fb7-edead305c7b3";
        assert_eq!(
            sh_ws_space_coord_budget_paused_chat_id(format!("budget_paused:{uuid}")).as_deref(),
            Some(uuid)
        );
        assert_eq!(
            sh_ws_space_coord_budget_paused_chat_id("budget_paused:not-a-uuid".into()),
            None
        );
        assert_eq!(
            sh_ws_space_coord_memory_proposal_id(format!("space_memory_proposal:{uuid}"))
                .as_deref(),
            Some(uuid)
        );
    }
}
