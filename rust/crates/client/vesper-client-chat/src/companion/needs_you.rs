//! iOS Companion Needs You tab grouping, filtering, sorting, bulk-clear summary,
//! approval eligibility, and link routing (`CompanionNeedsYouLogic.swift`).

use std::collections::HashSet;

use super::push::notification_decision_request;
use super::share::is_http_url;
use super::time::rfc3339_epoch_or_zero;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcCompNeedsYouKind {
    Inbox,
    Pushes,
    PrReviews,
    MailDrafts,
    Calendar,
    Knowledge,
    Decisions,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcCompNeedsYouSectionCount {
    pub kind: CcCompNeedsYouKind,
    pub count: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcCompNeedsYouSortableItem {
    pub id: String,
    pub timestamp: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcCompNeedsYouInboxInput {
    pub id: String,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum CcCompNeedsYouDestination {
    Chat { id: String },
    Run { id: String },
    External { url: String },
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum CcCompNeedsYouKnowledgeResolution {
    Changes { indices: Vec<i64>, accept: bool },
    Suggestion { accept: bool },
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcCompNeedsYouPrCommentInput {
    pub review_id: String,
    pub status: String,
}

const ALL_KINDS: [CcCompNeedsYouKind; 7] = [
    CcCompNeedsYouKind::Inbox,
    CcCompNeedsYouKind::Pushes,
    CcCompNeedsYouKind::PrReviews,
    CcCompNeedsYouKind::MailDrafts,
    CcCompNeedsYouKind::Calendar,
    CcCompNeedsYouKind::Knowledge,
    CcCompNeedsYouKind::Decisions,
];

#[uniffi::export]
pub fn cc_comp_needs_you_kind_label(kind: CcCompNeedsYouKind) -> String {
    match kind {
        CcCompNeedsYouKind::Inbox => "Inbox",
        CcCompNeedsYouKind::Pushes => "Pushes",
        CcCompNeedsYouKind::PrReviews => "PR Reviews",
        CcCompNeedsYouKind::MailDrafts => "Mail Drafts",
        CcCompNeedsYouKind::Calendar => "Calendar",
        CcCompNeedsYouKind::Knowledge => "Knowledge",
        CcCompNeedsYouKind::Decisions => "Decision Reviews",
    }
    .to_string()
}

#[uniffi::export]
pub fn cc_comp_needs_you_kind_symbol(kind: CcCompNeedsYouKind) -> String {
    match kind {
        CcCompNeedsYouKind::Inbox => "tray",
        CcCompNeedsYouKind::Pushes => "arrow.up.circle",
        CcCompNeedsYouKind::PrReviews => "checklist",
        CcCompNeedsYouKind::MailDrafts => "envelope",
        CcCompNeedsYouKind::Calendar => "calendar",
        CcCompNeedsYouKind::Knowledge => "books.vertical",
        CcCompNeedsYouKind::Decisions => "scalemass",
    }
    .to_string()
}

/// Filters out inbox `suggestion:<id>` items that already appear under actionable Knowledge reviews.
#[uniffi::export]
pub fn cc_comp_needs_you_dedup_inbox_indices(
    items: Vec<CcCompNeedsYouInboxInput>,
    actionable_knowledge_ids: Vec<String>,
) -> Vec<i64> {
    let knowledge_set: HashSet<&str> = actionable_knowledge_ids
        .iter()
        .map(|s| s.as_str())
        .collect();
    items
        .iter()
        .enumerate()
        .filter(|(_, item)| {
            if item.kind == "suggestion"
                && let Some(version_id) = item.id.strip_prefix("suggestion:")
                && !version_id.is_empty()
                && knowledge_set.contains(version_id)
            {
                return false;
            }
            true
        })
        .map(|(i, _)| i as i64)
        .collect()
}

/// Orders items oldest-first by timestamp, breaking ties by id.
#[uniffi::export]
pub fn cc_comp_needs_you_sort_older_first_indices(
    items: Vec<CcCompNeedsYouSortableItem>,
) -> Vec<i64> {
    let mut indexed: Vec<(usize, &CcCompNeedsYouSortableItem, f64)> = items
        .iter()
        .enumerate()
        .map(|(i, item)| (i, item, rfc3339_epoch_or_zero(Some(&item.timestamp))))
        .collect();

    indexed.sort_by(|(_, a, ta), (_, b, tb)| {
        if ta != tb {
            return ta.partial_cmp(tb).unwrap_or(std::cmp::Ordering::Equal);
        }
        a.id.cmp(&b.id)
    });

    indexed.into_iter().map(|(i, _, _)| i as i64).collect()
}

/// Given counts in `ALL_KINDS` order (7 elements), returns non-empty sections in display order.
#[uniffi::export]
pub fn cc_comp_needs_you_sections(counts: Vec<i64>) -> Vec<CcCompNeedsYouSectionCount> {
    ALL_KINDS
        .iter()
        .enumerate()
        .filter_map(|(i, &kind)| {
            let count = *counts.get(i).unwrap_or(&0);
            if count > 0 {
                Some(CcCompNeedsYouSectionCount { kind, count })
            } else {
                None
            }
        })
        .collect()
}

#[uniffi::export]
pub fn cc_comp_needs_you_total(counts: Vec<i64>) -> i64 {
    counts.into_iter().sum()
}

#[uniffi::export]
pub fn cc_comp_needs_you_can_decide(kind: String, item_id: String) -> bool {
    kind == "approval" && notification_decision_request(&item_id, &kind, true).is_some()
}

#[uniffi::export]
pub fn cc_comp_needs_you_can_reply() -> bool {
    false
}

#[uniffi::export]
pub fn cc_comp_needs_you_destination(href: String) -> Option<CcCompNeedsYouDestination> {
    if is_http_url(&href) {
        return Some(CcCompNeedsYouDestination::External { url: href });
    }
    let clean = href
        .split_once('#')
        .map(|(p, _)| p)
        .unwrap_or(&href)
        .split_once('?')
        .map(|(p, _)| p)
        .unwrap_or(&href);
    let parts: Vec<&str> = clean.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() == 2 && !parts[1].is_empty() {
        if parts[0] == "chat" {
            return Some(CcCompNeedsYouDestination::Chat {
                id: parts[1].to_string(),
            });
        }
        if parts[0] == "runs" {
            return Some(CcCompNeedsYouDestination::Run {
                id: parts[1].to_string(),
            });
        }
    }
    None
}

#[uniffi::export]
pub fn cc_comp_needs_you_is_knowledge_actionable(
    pending_change_indices: Vec<i64>,
    state: String,
) -> bool {
    !pending_change_indices.is_empty() || state == "suggested"
}

#[uniffi::export]
pub fn cc_comp_needs_you_knowledge_resolution(
    pending_change_indices: Vec<i64>,
    state: String,
    accept: bool,
) -> Option<CcCompNeedsYouKnowledgeResolution> {
    if !pending_change_indices.is_empty() {
        return Some(CcCompNeedsYouKnowledgeResolution::Changes {
            indices: pending_change_indices,
            accept,
        });
    }
    if state == "suggested" {
        return Some(CcCompNeedsYouKnowledgeResolution::Suggestion { accept });
    }
    None
}

#[uniffi::export]
pub fn cc_comp_needs_you_staged_comment_indices(
    comments: Vec<CcCompNeedsYouPrCommentInput>,
    review_id: String,
) -> Vec<i64> {
    comments
        .iter()
        .enumerate()
        .filter(|(_, c)| {
            c.review_id == review_id && (c.status == "draft" || c.status == "promoted")
        })
        .map(|(i, _)| i as i64)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dedup_inbox_drops_matching_wiki_suggestions() {
        let items = vec![
            CcCompNeedsYouInboxInput {
                id: "suggestion:v1".to_string(),
                kind: "suggestion".to_string(),
            },
            CcCompNeedsYouInboxInput {
                id: "suggestion:v9".to_string(),
                kind: "suggestion".to_string(),
            },
        ];
        assert_eq!(
            cc_comp_needs_you_dedup_inbox_indices(items, vec!["v1".to_string()]),
            vec![1]
        );
    }

    #[test]
    fn sort_older_first_and_sections() {
        let items = vec![
            CcCompNeedsYouSortableItem {
                id: "new".to_string(),
                timestamp: "2026-12-01T11:00:00Z".to_string(),
            },
            CcCompNeedsYouSortableItem {
                id: "old".to_string(),
                timestamp: "2026-12-01T09:00:00Z".to_string(),
            },
        ];
        assert_eq!(
            cc_comp_needs_you_sort_older_first_indices(items),
            vec![1, 0]
        );
        let sections = cc_comp_needs_you_sections(vec![0, 0, 0, 2, 0, 0, 0]);
        assert_eq!(
            sections,
            vec![CcCompNeedsYouSectionCount {
                kind: CcCompNeedsYouKind::MailDrafts,
                count: 2
            }]
        );
        assert_eq!(cc_comp_needs_you_total(vec![1, 1, 1, 1, 1, 1, 1]), 7);
    }

    #[test]
    fn can_decide_destination_and_staged_comments() {
        let uuid = "6f1c1a52-6d1e-4c1f-9d55-0b9a2b3c4d5e";
        assert!(cc_comp_needs_you_can_decide(
            "approval".to_string(),
            format!("approval:{uuid}")
        ));
        assert!(!cc_comp_needs_you_can_decide(
            "connector_approval".to_string(),
            format!("connector_approval:{uuid}")
        ));
        assert!(!cc_comp_needs_you_can_decide(
            "approval".to_string(),
            "approval:not-a-uuid".to_string()
        ));

        assert_eq!(
            cc_comp_needs_you_destination("/chat/abc?m=1".to_string()),
            Some(CcCompNeedsYouDestination::Chat {
                id: "abc".to_string()
            })
        );
        assert_eq!(
            cc_comp_needs_you_destination("/runs/r-1".to_string()),
            Some(CcCompNeedsYouDestination::Run {
                id: "r-1".to_string()
            })
        );
        assert_eq!(
            cc_comp_needs_you_destination("https://github.com/o/r/pull/1".to_string()),
            Some(CcCompNeedsYouDestination::External {
                url: "https://github.com/o/r/pull/1".to_string()
            })
        );
        assert_eq!(
            cc_comp_needs_you_destination("/tickets/VES-1".to_string()),
            None
        );

        let comments = vec![
            CcCompNeedsYouPrCommentInput {
                review_id: "r".to_string(),
                status: "draft".to_string(),
            },
            CcCompNeedsYouPrCommentInput {
                review_id: "r".to_string(),
                status: "promoted".to_string(),
            },
            CcCompNeedsYouPrCommentInput {
                review_id: "r".to_string(),
                status: "dismissed".to_string(),
            },
            CcCompNeedsYouPrCommentInput {
                review_id: "other".to_string(),
                status: "draft".to_string(),
            },
        ];
        assert_eq!(
            cc_comp_needs_you_staged_comment_indices(comments, "r".to_string()),
            vec![0, 1]
        );
    }
}
