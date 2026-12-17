//! Portable ChatMockupCard fence parsing, UUID validation, version standing, and review rules.

use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EmMockupCard {
    pub artifact_id: String,
    pub version_id: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EmMockupVersion {
    pub id: String,
    pub label: String,
    pub review: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum EmMockupReview {
    Pending,
    Approved,
    ChangesRequested,
}

impl EmMockupReview {
    fn from_state(state: Option<&str>) -> Self {
        match state {
            Some("approved") => Self::Approved,
            Some("changes_requested") => Self::ChangesRequested,
            _ => Self::Pending,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum EmMockupStanding {
    Current {
        label: String,
        review: EmMockupReview,
    },
    Superseded {
        label: String,
        current_label: String,
    },
    Missing,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EmReviewPill {
    pub label: String,
    pub tone: String,
}

#[derive(Deserialize)]
struct RawBody {
    artifact_id: String,
    version_id: String,
    title: Option<String>,
}

fn parse_uuid_lowercased(s: &str) -> Option<String> {
    let b = s.as_bytes();
    if b.len() != 36 {
        return None;
    }
    for (i, &ch) in b.iter().enumerate() {
        if matches!(i, 8 | 13 | 18 | 23) {
            if ch != b'-' {
                return None;
            }
        } else if !ch.is_ascii_hexdigit() {
            return None;
        }
    }
    Some(s.to_ascii_lowercase())
}

#[uniffi::export]
pub fn em_mockup_parse(body: String) -> Option<EmMockupCard> {
    let trimmed = body.trim();
    let decoded: RawBody = serde_json::from_str(trimmed).ok()?;
    let artifact_id = parse_uuid_lowercased(&decoded.artifact_id)?;
    let version_id = parse_uuid_lowercased(&decoded.version_id)?;
    let title = decoded.title.unwrap_or_default().trim().to_string();
    Some(EmMockupCard {
        artifact_id,
        version_id,
        title,
    })
}

#[uniffi::export]
pub fn em_mockup_standing(
    card_version_id: String,
    current_version_id: String,
    versions: Vec<EmMockupVersion>,
) -> EmMockupStanding {
    let current = versions.iter().find(|v| v.id == current_version_id);
    let Some(shown) = versions.iter().find(|v| v.id == card_version_id) else {
        return EmMockupStanding::Missing;
    };
    if card_version_id != current_version_id {
        return EmMockupStanding::Superseded {
            label: shown.label.clone(),
            current_label: current.map(|c| c.label.clone()).unwrap_or_default(),
        };
    }
    EmMockupStanding::Current {
        label: shown.label.clone(),
        review: EmMockupReview::from_state(shown.review.as_deref()),
    }
}

#[uniffi::export]
pub fn em_mockup_review_pill(review: EmMockupReview) -> EmReviewPill {
    match review {
        EmMockupReview::Pending => EmReviewPill {
            label: "Awaiting review".into(),
            tone: "review".into(),
        },
        EmMockupReview::Approved => EmReviewPill {
            label: "Approved".into(),
            tone: "done".into(),
        },
        EmMockupReview::ChangesRequested => EmReviewPill {
            label: "Changes requested".into(),
            tone: "human".into(),
        },
    }
}

#[uniffi::export]
pub fn em_mockup_can_send(changes_requested: bool, note: String) -> bool {
    !changes_requested || !note.trim().is_empty()
}

/// The card footer's status pill: "Waiting for you", "Approved by you · 2:14 PM",
/// or "Superseded by v3" for a version that is no longer the current one.
/// `reviewer` is "you" when the person reviewed it; `when` is already formatted.
#[uniffi::export]
pub fn em_mockup_status_label(
    review: EmMockupReview,
    superseded_by: Option<String>,
    reviewer: String,
    when: String,
) -> String {
    let decided = |verb: &str| {
        let mut label = verb.to_string();
        if !reviewer.trim().is_empty() {
            label = format!("{label} by {}", reviewer.trim());
        }
        if !when.trim().is_empty() {
            label = format!("{label} · {}", when.trim());
        }
        label
    };
    match (review, superseded_by.filter(|l| !l.trim().is_empty())) {
        (EmMockupReview::Approved, _) => decided("Approved"),
        (EmMockupReview::ChangesRequested, _) => decided("Changes requested"),
        (EmMockupReview::Pending, Some(current)) => format!("Superseded by {}", current.trim()),
        (EmMockupReview::Pending, None) => "Waiting for you".into(),
    }
}

/// "1 comment", "3 comments", or nothing when no comments are pinned.
#[uniffi::export]
pub fn em_mockup_comment_count(count: u32) -> String {
    match count {
        0 => String::new(),
        1 => "1 comment".into(),
        n => format!("{n} comments"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_standing_and_rules() {
        let a = "0193a1c2-7d4e-7f00-8a11-2b3c4d5e6f70";
        let v = "0193a1c2-7d4e-7f00-8a11-2b3c4d5e6f71";
        let body = format!(
            r#"{{"artifact_id":"{a}","version_id":"{}","title":" Checkout "}}"#,
            v.to_uppercase()
        );
        assert_eq!(
            em_mockup_parse(body),
            Some(EmMockupCard {
                artifact_id: a.into(),
                version_id: v.into(),
                title: "Checkout".into(),
            })
        );
        assert_eq!(
            em_mockup_parse(format!(
                r#"{{"artifact_id":"../inbox","version_id":"{v}"}}"#
            )),
            None
        );

        let versions = vec![
            EmMockupVersion {
                id: "v2".into(),
                label: "v2".into(),
                review: Some("pending".into()),
            },
            EmMockupVersion {
                id: "v1".into(),
                label: "v1".into(),
                review: Some("changes_requested".into()),
            },
        ];
        assert_eq!(
            em_mockup_standing("v2".into(), "v2".into(), versions.clone()),
            EmMockupStanding::Current {
                label: "v2".into(),
                review: EmMockupReview::Pending
            }
        );
        assert_eq!(
            em_mockup_standing("v1".into(), "v2".into(), versions),
            EmMockupStanding::Superseded {
                label: "v1".into(),
                current_label: "v2".into()
            }
        );
        assert!(em_mockup_can_send(false, String::new()));
        assert!(!em_mockup_can_send(true, "  \n".into()));
        assert!(em_mockup_can_send(true, "Bigger button".into()));
    }

    #[test]
    fn footer_status_and_comment_count() {
        let label = |review, superseded: Option<&str>, who: &str, when: &str| {
            em_mockup_status_label(review, superseded.map(Into::into), who.into(), when.into())
        };
        assert_eq!(
            label(EmMockupReview::Pending, None, "", ""),
            "Waiting for you"
        );
        assert_eq!(
            label(EmMockupReview::Approved, None, "you", "2:14 PM"),
            "Approved by you · 2:14 PM"
        );
        assert_eq!(
            label(EmMockupReview::ChangesRequested, None, " ", "Dec 16"),
            "Changes requested · Dec 16"
        );
        assert_eq!(
            label(EmMockupReview::Pending, Some("v3"), "", ""),
            "Superseded by v3"
        );
        // A decision stays visible on an older version.
        assert_eq!(
            label(EmMockupReview::Approved, Some("v3"), "Sam", ""),
            "Approved by Sam"
        );
        assert_eq!(em_mockup_comment_count(0), "");
        assert_eq!(em_mockup_comment_count(1), "1 comment");
        assert_eq!(em_mockup_comment_count(4), "4 comments");
    }
}
