//! Multi-source Needs You aggregation, deduplication, sorting, grouping, and voice triage
//! approval resolution (`NeedsYouStore.swift`, `QuickTalkTriageView.swift`).

/// Source categories contributing to the Needs You queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, uniffi::Enum)]
pub enum ShNeedsYouKind {
    Inbox,
    Pushes,
    PrReviews,
    MailDrafts,
    Calendar,
    Knowledge,
    Decisions,
}

impl ShNeedsYouKind {}

/// Trims outcome notes and returns `None` if empty.
#[uniffi::export]
pub fn sh_needs_you_normalize_notes(notes: String) -> Option<String> {
    let trimmed = notes.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Messaging-bridge triage code mapping for voice approval lookup.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShVoiceTriageEntry {
    pub code: String,
    pub item_kind: String,
    pub item_id: String,
}

/// Pending inbox item candidate for voice approval resolution.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShVoicePendingItem {
    pub id: String,
    pub title: String,
    pub needs_you: bool,
    pub resolved: bool,
}

/// Outcome of resolving a spoken approve/decline command against pending items.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShVoiceApprovalResolution {
    Resolved {
        item_id: String,
        approval_id: String,
        title: String,
        spoken_message: String,
    },
    NonePending {
        spoken_message: String,
    },
}

/// Normalizes a spoken triage code by stripping whitespace/punctuation and uppercasing
/// alphanumeric characters. Returns `None` if no alphanumeric characters remain.
#[uniffi::export]
pub fn sh_voice_triage_parse_code(raw: String) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

/// Resolves which pending approval item a spoken approve/decline command targets.
///
/// 1. Filters `pending_items` to actionable items (`needs_you && !resolved`).
/// 2. If `spoken_code` is provided, matches case-insensitively against `triage_entries`
///    and looks up `"{item_kind}:{item_id}"` in the actionable items.
/// 3. Falls back to the first actionable item whose `id` starts with `"approval:"`.
/// 4. Returns `Resolved` with the stripped `approval_id` and confirmation phrase, or
///    `NonePending` with the spoken empty-state phrase.
#[uniffi::export]
pub fn sh_voice_triage_resolve_approval(
    pending_items: Vec<ShVoicePendingItem>,
    triage_entries: Vec<ShVoiceTriageEntry>,
    spoken_code: Option<String>,
    approve: bool,
) -> ShVoiceApprovalResolution {
    let actionable: Vec<&ShVoicePendingItem> = pending_items
        .iter()
        .filter(|item| item.needs_you && !item.resolved)
        .collect();

    let mut target: Option<&ShVoicePendingItem> = None;

    if let Some(raw_code) = spoken_code {
        let normalized = sh_voice_triage_parse_code(raw_code);
        if let Some(code) = normalized
            && let Some(entry) = triage_entries.iter().find(|entry| {
                sh_voice_triage_parse_code(entry.code.clone())
                    .is_some_and(|entry_code| entry_code == code)
            })
        {
            let composite_id = format!("{}:{}", entry.item_kind, entry.item_id);
            target = actionable
                .iter()
                .copied()
                .find(|item| item.id == composite_id);
        }
    }

    if target.is_none() {
        target = actionable
            .iter()
            .copied()
            .find(|item| item.id.starts_with("approval:"));
    }

    if let Some(item) = target
        && let Some(approval_id) = item.id.strip_prefix("approval:")
    {
        let verb = if approve { "Approved" } else { "Declined" };
        return ShVoiceApprovalResolution::Resolved {
            item_id: item.id.clone(),
            approval_id: approval_id.to_string(),
            title: item.title.clone(),
            spoken_message: format!("{verb} {}.", item.title),
        };
    }

    let verb = if approve { "approve" } else { "decline" };
    ShVoiceApprovalResolution::NonePending {
        spoken_message: format!("There are no pending approvals to {verb}."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_triage_code_parsing_and_approval_resolution() {
        assert_eq!(
            sh_voice_triage_parse_code("  a-12! ".into()),
            Some("A12".into())
        );
        assert_eq!(sh_voice_triage_parse_code("   ".into()), None);

        let pending = vec![
            ShVoicePendingItem {
                id: "approval:abc".into(),
                title: "Deploy staging".into(),
                needs_you: true,
                resolved: false,
            },
            ShVoicePendingItem {
                id: "approval:xyz".into(),
                title: "Rotate keys".into(),
                needs_you: true,
                resolved: false,
            },
        ];
        let triage = vec![ShVoiceTriageEntry {
            code: "B2".into(),
            item_kind: "approval".into(),
            item_id: "xyz".into(),
        }];

        let by_code = sh_voice_triage_resolve_approval(
            pending.clone(),
            triage.clone(),
            Some("b-2".into()),
            true,
        );
        assert_eq!(
            by_code,
            ShVoiceApprovalResolution::Resolved {
                item_id: "approval:xyz".into(),
                approval_id: "xyz".into(),
                title: "Rotate keys".into(),
                spoken_message: "Approved Rotate keys.".into(),
            }
        );

        let fallback = sh_voice_triage_resolve_approval(pending, triage, None, false);
        assert_eq!(
            fallback,
            ShVoiceApprovalResolution::Resolved {
                item_id: "approval:abc".into(),
                approval_id: "abc".into(),
                title: "Deploy staging".into(),
                spoken_message: "Declined Deploy staging.".into(),
            }
        );

        let none = sh_voice_triage_resolve_approval(vec![], vec![], None, true);
        assert_eq!(
            none,
            ShVoiceApprovalResolution::NonePending {
                spoken_message: "There are no pending approvals to approve.".into(),
            }
        );
    }

    #[test]
    fn normalize_notes_trims_or_returns_none() {
        assert_eq!(sh_needs_you_normalize_notes("  ".into()), None);
        assert_eq!(
            sh_needs_you_normalize_notes("  ship it \n".into()),
            Some("ship it".into())
        );
    }
}
