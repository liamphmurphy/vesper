//! Chat aside placement, grouping, count formatting, and card content logic, ported from
//! `macos/Sources/VesperCore/Native/Chat/ChatAsideLogic.swift`.

use super::parse_rfc3339_epoch;

/// Minimal aside metadata needed for window filtering and reply grouping.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CsAsideInput {
    pub created_at: String,
    pub anchor_message_id: Option<String>,
    pub second_opinion: Option<bool>,
}

/// One reply's turn window (`[since, until)`).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CsReplyTurnWindow {
    pub reply_id: String,
    pub since: Option<String>,
    pub until: Option<String>,
}

/// Matched aside indices for a single reply ID.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CsReplyAsideIndices {
    pub reply_id: String,
    pub indices: Vec<u32>,
}

/// Minimal aside message fields needed by `cs_asides_content`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CsAsideMessageInput {
    pub role_name: String,
    pub body_md: String,
}

/// Status of an aside card.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum CsAsideStatus {
    Answered { body: String },
    Failed { reason: String },
    Answering,
    Stopped,
}

/// Resolved aside card question and status.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CsAsideContent {
    pub question: String,
    pub status: CsAsideStatus,
}

/// Returns indices of generic asides asked in `[since, until)` (open-ended when `until` is `None`).
/// Threads (`anchor_message_id != None`) and second opinions (`second_opinion == Some(true)`)
/// are excluded.
#[uniffi::export]
pub fn cs_asides_in_window_indices(
    asides: Vec<CsAsideInput>,
    since: Option<String>,
    until: Option<String>,
) -> Vec<u32> {
    asides_in_window_indices_ref(&asides, since.as_deref(), until.as_deref())
}

fn asides_in_window_indices_ref(
    asides: &[CsAsideInput],
    since: Option<&str>,
    until: Option<&str>,
) -> Vec<u32> {
    if asides.is_empty() {
        return Vec::new();
    }
    let Some(from) = since.and_then(parse_rfc3339_epoch) else {
        return Vec::new();
    };
    let to = until.and_then(parse_rfc3339_epoch).unwrap_or(f64::INFINITY);

    asides
        .iter()
        .enumerate()
        .filter_map(|(idx, aside)| {
            if aside.anchor_message_id.is_some() || aside.second_opinion == Some(true) {
                return None;
            }
            let at = parse_rfc3339_epoch(&aside.created_at)?;
            (at >= from && at < to).then_some(idx as u32)
        })
        .collect()
}

/// Groups generic aside indices under each finished reply window. When `running` is true, an
/// open-ended reply window is capped at `running_since` so the live turn's asides stay below its
/// live status card.
#[uniffi::export]
pub fn cs_asides_by_reply_indices(
    asides: Vec<CsAsideInput>,
    turn_windows: Vec<CsReplyTurnWindow>,
    running: bool,
    running_since: Option<String>,
) -> Vec<CsReplyAsideIndices> {
    if asides.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for window in turn_windows {
        let effective_until = window.until.as_deref().or(if running {
            running_since.as_deref()
        } else {
            None
        });
        let indices =
            asides_in_window_indices_ref(&asides, window.since.as_deref(), effective_until);
        if !indices.is_empty() {
            out.push(CsReplyAsideIndices {
                reply_id: window.reply_id,
                indices,
            });
        }
    }
    out
}

/// Formats `"1 aside"`, `"2 asides"`, etc.
#[uniffi::export]
pub fn cs_asides_count_label(n: i64) -> String {
    if n == 1 {
        "1 aside".to_string()
    } else {
        format!("{n} asides")
    }
}

/// Extracts the aside card's question and status from its messages, falling back to its title
/// (`"Aside: …"`) before messages load.
#[uniffi::export]
pub fn cs_asides_content(
    messages: Vec<CsAsideMessageInput>,
    title: String,
    running: bool,
    failed: bool,
    error: Option<String>,
) -> CsAsideContent {
    let question = messages
        .iter()
        .find(|m| m.role_name == "user")
        .map(|m| m.body_md.clone())
        .unwrap_or_else(|| title.strip_prefix("Aside: ").unwrap_or(&title).to_string());

    let status = if let Some(answer) = messages.iter().rev().find(|m| m.role_name == "assistant") {
        CsAsideStatus::Answered {
            body: answer.body_md.clone(),
        }
    } else if failed {
        let reason = messages
            .iter()
            .rev()
            .find(|m| m.role_name == "system")
            .map(|m| m.body_md.clone())
            .or_else(|| error.filter(|e| !e.is_empty()))
            .unwrap_or_else(|| "The aside couldn\u{2019}t answer.".to_string());
        CsAsideStatus::Failed { reason }
    } else if running {
        CsAsideStatus::Answering
    } else {
        CsAsideStatus::Stopped
    };

    CsAsideContent { question, status }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_asides() -> Vec<CsAsideInput> {
        vec![
            CsAsideInput {
                created_at: "2026-11-15T09:59:59Z".to_string(),
                anchor_message_id: None,
                second_opinion: None,
            },
            CsAsideInput {
                created_at: "2026-11-15T10:00:30.123456789Z".to_string(),
                anchor_message_id: None,
                second_opinion: None,
            },
            CsAsideInput {
                created_at: "2026-11-15T10:00:31Z".to_string(),
                anchor_message_id: Some("m2".to_string()),
                second_opinion: None,
            },
            CsAsideInput {
                created_at: "2026-11-15T10:00:32Z".to_string(),
                anchor_message_id: None,
                second_opinion: Some(true),
            },
            CsAsideInput {
                created_at: "2026-11-15T10:02:30Z".to_string(),
                anchor_message_id: None,
                second_opinion: None,
            },
            CsAsideInput {
                created_at: "2026-11-15T10:04:30Z".to_string(),
                anchor_message_id: None,
                second_opinion: None,
            },
        ]
    }

    #[test]
    fn window_filters_generic_asides_and_handles_open_ended_range() {
        let asides = sample_asides();
        assert_eq!(
            cs_asides_in_window_indices(
                asides.clone(),
                Some("2026-11-15T10:00:00Z".to_string()),
                Some("2026-11-15T10:02:00Z".to_string()),
            ),
            vec![1]
        );
        assert_eq!(
            cs_asides_in_window_indices(
                asides.clone(),
                Some("2026-11-15T10:04:00Z".to_string()),
                None,
            ),
            vec![5]
        );
        assert!(cs_asides_in_window_indices(asides, None, None).is_empty());
    }

    #[test]
    fn groups_asides_by_reply_and_respects_running_since() {
        let asides = sample_asides();
        let windows = vec![
            CsReplyTurnWindow {
                reply_id: "m2".to_string(),
                since: Some("2026-11-15T10:00:00Z".to_string()),
                until: Some("2026-11-15T10:02:00Z".to_string()),
            },
            CsReplyTurnWindow {
                reply_id: "m5".to_string(),
                since: Some("2026-11-15T10:02:00Z".to_string()),
                until: None,
            },
        ];

        let running = cs_asides_by_reply_indices(
            asides.clone(),
            windows.clone(),
            true,
            Some("2026-11-15T10:04:00Z".to_string()),
        );
        assert_eq!(running.len(), 2);
        assert_eq!(running[0].reply_id, "m2");
        assert_eq!(running[0].indices, vec![1]);
        assert_eq!(running[1].reply_id, "m5");
        assert_eq!(running[1].indices, vec![4]);

        let idle = cs_asides_by_reply_indices(asides, windows, false, None);
        assert_eq!(idle[1].indices, vec![4, 5]);
    }

    #[test]
    fn content_prefers_answer_then_failure_then_progress_and_formats_count() {
        let q = CsAsideMessageInput {
            role_name: "user".to_string(),
            body_md: "What is it doing?".to_string(),
        };
        let a = CsAsideMessageInput {
            role_name: "assistant".to_string(),
            body_md: "Running tests.".to_string(),
        };
        let s = CsAsideMessageInput {
            role_name: "system".to_string(),
            body_md: "Harness crashed".to_string(),
        };

        assert_eq!(
            cs_asides_content(
                vec![q.clone(), a],
                "Aside: x".to_string(),
                false,
                false,
                None
            ),
            CsAsideContent {
                question: "What is it doing?".to_string(),
                status: CsAsideStatus::Answered {
                    body: "Running tests.".to_string()
                }
            }
        );
        assert_eq!(
            cs_asides_content(
                vec![q.clone(), s],
                "Aside: x".to_string(),
                false,
                true,
                Some("e".to_string())
            )
            .status,
            CsAsideStatus::Failed {
                reason: "Harness crashed".to_string()
            }
        );
        assert_eq!(
            cs_asides_content(vec![], "Aside: Why so slow?".to_string(), true, false, None),
            CsAsideContent {
                question: "Why so slow?".to_string(),
                status: CsAsideStatus::Answering
            }
        );
        assert_eq!(
            cs_asides_content(vec![q], "Aside: x".to_string(), false, false, None).status,
            CsAsideStatus::Stopped
        );

        assert_eq!(cs_asides_count_label(1), "1 aside");
        assert_eq!(cs_asides_count_label(3), "3 asides");
    }
}
