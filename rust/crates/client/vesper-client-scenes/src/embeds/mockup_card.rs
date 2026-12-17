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

/// The version a chat mockup card is showing, as the card's footer and
/// change line need it. Times arrive already formatted in the viewer's zone.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EmMockupShown {
    pub label: String,
    /// The author's note on what this version changed.
    pub note: String,
    /// The oldest version has nothing to compare against.
    pub is_first: bool,
    pub review: EmMockupReview,
    /// "you" for the signed-in person, otherwise the reviewer's name.
    pub reviewer: Option<String>,
    pub reviewed_at: Option<String>,
    pub pins: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EmMockupChange {
    pub heading: String,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct EmMockupCardText {
    pub status: EmReviewPill,
    pub change: Option<EmMockupChange>,
    pub comments: Option<String>,
}

#[uniffi::export]
pub fn em_mockup_card_text(shown: EmMockupShown) -> EmMockupCardText {
    let reviewer = shown.reviewer.filter(|v| !v.trim().is_empty());
    let reviewed_at = shown.reviewed_at.filter(|v| !v.trim().is_empty());
    let decided = |verb: &str| {
        let mut label = verb.to_string();
        if let Some(who) = &reviewer {
            label.push_str(&format!(" by {who}"));
        }
        if let Some(at) = &reviewed_at {
            label.push_str(&format!(" · {at}"));
        }
        label
    };
    let status = match shown.review {
        EmMockupReview::Pending => EmReviewPill {
            label: "Waiting for you".into(),
            tone: "review".into(),
        },
        EmMockupReview::Approved => EmReviewPill {
            label: decided("Approved"),
            tone: "done".into(),
        },
        EmMockupReview::ChangesRequested => EmReviewPill {
            label: decided("Changes requested"),
            tone: "human".into(),
        },
    };
    let note = shown.note.trim();
    let change = (!shown.is_first && !note.is_empty()).then(|| EmMockupChange {
        heading: format!("What changed in {}", shown.label),
        note: note.to_string(),
    });
    let comments = match shown.pins {
        0 => None,
        1 => Some("1 comment".into()),
        n => Some(format!("{n} comments")),
    };
    EmMockupCardText {
        status,
        change,
        comments,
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
}

#[cfg(test)]
#[path = "mockup_card_tests.rs"]
mod card_text_tests;
