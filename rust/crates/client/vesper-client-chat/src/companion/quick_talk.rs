//! Hands-free "Quick Talk" voice triage command parsing and spoken readout formatting
//! (`QuickTalkTriageLogic.swift`).

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum CcCompQuickTalkCommand {
    ListNeedsYou,
    Approve { code: Option<String> },
    Decline { code: Option<String> },
    Reminder { title: String },
    CaptureNote { text: String },
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcCompQuickTalkInboxItem {
    pub title: String,
    pub summary: String,
    pub needs_you: bool,
    pub resolved: bool,
    pub read: bool,
}

#[uniffi::export]
pub fn cc_comp_quick_talk_parse(raw: String) -> Option<CcCompQuickTalkCommand> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_lowercase();

    // 1. Spoken "what's waiting on me?" / Needs You readout
    if lower.contains("waiting on me")
        || lower.contains("needs me")
        || lower.contains("needs you")
        || lower == "pending"
        || lower.starts_with("check pending")
        || lower.starts_with("any approvals")
        || lower.starts_with("what's pending")
        || lower.starts_with("whats pending")
    {
        return Some(CcCompQuickTalkCommand::ListNeedsYou);
    }

    // 2. Spoken approve / confirm
    if lower == "approve"
        || lower == "yes"
        || lower == "confirm"
        || lower.starts_with("approve ")
        || lower.starts_with("confirm ")
        || lower.starts_with("yes approve")
        || lower.starts_with("go ahead")
    {
        return Some(CcCompQuickTalkCommand::Approve {
            code: extract_code(trimmed),
        });
    }

    // 3. Spoken decline / reject / deny
    if lower == "reject"
        || lower == "decline"
        || lower == "deny"
        || lower == "no"
        || lower.starts_with("reject ")
        || lower.starts_with("decline ")
        || lower.starts_with("deny ")
    {
        return Some(CcCompQuickTalkCommand::Decline {
            code: extract_code(trimmed),
        });
    }

    // 4. Reminder phrasing
    const REMINDER_PREFIXES: &[&str] = &[
        "remind me to ",
        "remind me ",
        "set a reminder to ",
        "set reminder to ",
        "create a reminder to ",
        "reminder: ",
        "reminder ",
    ];
    for prefix in REMINDER_PREFIXES {
        if lower.starts_with(prefix) {
            let body: String = trimmed.chars().skip(prefix.chars().count()).collect();
            let body = body.trim();
            if !body.is_empty() {
                return Some(CcCompQuickTalkCommand::Reminder {
                    title: body.to_string(),
                });
            }
        }
    }

    // 5. Explicit note/capture prefix or default fallback
    const CAPTURE_PREFIXES: &[&str] = &["capture ", "note ", "save note ", "take a note "];
    for prefix in CAPTURE_PREFIXES {
        if lower.starts_with(prefix) {
            let body: String = trimmed.chars().skip(prefix.chars().count()).collect();
            let body = body.trim();
            if !body.is_empty() {
                return Some(CcCompQuickTalkCommand::CaptureNote {
                    text: body.to_string(),
                });
            }
        }
    }

    Some(CcCompQuickTalkCommand::CaptureNote {
        text: trimmed.to_string(),
    })
}

#[uniffi::export]
pub fn cc_comp_quick_talk_spoken_summary(items: Vec<CcCompQuickTalkInboxItem>) -> String {
    let pending: Vec<&CcCompQuickTalkInboxItem> = items
        .iter()
        .filter(|i| i.needs_you && !i.resolved && !i.read)
        .collect();
    if pending.is_empty() {
        return "Nothing is waiting on you right now. Say a note or reminder to capture it."
            .to_string();
    }
    let count_label = if pending.len() == 1 {
        "1 item".to_string()
    } else {
        format!("{} items", pending.len())
    };
    let listed: Vec<String> = pending
        .iter()
        .take(3)
        .enumerate()
        .map(|(idx, item)| {
            let title = item.title.trim();
            let label = if title.is_empty() {
                item.summary.as_str()
            } else {
                title
            };
            format!("{}: {label}.", ordinal(idx + 1))
        })
        .collect();
    format!(
        "You have {count_label} waiting on you. {} Say approve, decline, or capture a note.",
        listed.join(" ")
    )
}

fn extract_code(text: &str) -> Option<String> {
    const STOP_WORDS: &[&str] = &[
        "YES", "NO", "AND", "THE", "FOR", "NOW", "ONE", "TOP", "ALL", "THIS", "THAT",
    ];
    let upper = text.to_uppercase();
    for word in upper.split(|c: char| !c.is_alphanumeric()) {
        if word.is_empty() || STOP_WORDS.contains(&word) {
            continue;
        }
        let len = word.len();
        if (3..=4).contains(&len)
            && word.bytes().all(is_crockford_char)
            && word.bytes().any(|b| b.is_ascii_digit())
        {
            return Some(word.to_string());
        }
    }
    None
}

fn is_crockford_char(b: u8) -> bool {
    matches!(b, b'0'..=b'9' | b'A'..=b'H' | b'J'..=b'K' | b'M'..=b'N' | b'P'..=b'T' | b'V'..=b'Z')
}

fn ordinal(n: usize) -> String {
    match n {
        1 => "First".to_string(),
        2 => "Second".to_string(),
        3 => "Third".to_string(),
        _ => format!("Item {n}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_command_categories() {
        assert_eq!(
            cc_comp_quick_talk_parse("What's waiting on me?".to_string()),
            Some(CcCompQuickTalkCommand::ListNeedsYou)
        );
        assert_eq!(
            cc_comp_quick_talk_parse("any approvals".to_string()),
            Some(CcCompQuickTalkCommand::ListNeedsYou)
        );
        assert_eq!(
            cc_comp_quick_talk_parse("approve A14".to_string()),
            Some(CcCompQuickTalkCommand::Approve {
                code: Some("A14".to_string())
            })
        );
        assert_eq!(
            cc_comp_quick_talk_parse("approve".to_string()),
            Some(CcCompQuickTalkCommand::Approve { code: None })
        );
        assert_eq!(
            cc_comp_quick_talk_parse("decline B07".to_string()),
            Some(CcCompQuickTalkCommand::Decline {
                code: Some("B07".to_string())
            })
        );
        assert_eq!(
            cc_comp_quick_talk_parse("reject".to_string()),
            Some(CcCompQuickTalkCommand::Decline { code: None })
        );
        assert_eq!(
            cc_comp_quick_talk_parse("Remind me to rotate the APNs key".to_string()),
            Some(CcCompQuickTalkCommand::Reminder {
                title: "rotate the APNs key".to_string()
            })
        );
        assert_eq!(
            cc_comp_quick_talk_parse("Capture test the new rollback flow".to_string()),
            Some(CcCompQuickTalkCommand::CaptureNote {
                text: "test the new rollback flow".to_string()
            })
        );
        assert_eq!(
            cc_comp_quick_talk_parse("Check the NixOS flake tonight".to_string()),
            Some(CcCompQuickTalkCommand::CaptureNote {
                text: "Check the NixOS flake tonight".to_string()
            })
        );
        assert_eq!(cc_comp_quick_talk_parse("   ".to_string()), None);
    }

    #[test]
    fn spoken_summary_formats_empty_and_pending() {
        assert!(cc_comp_quick_talk_spoken_summary(vec![]).contains("Nothing is waiting on you"));
        let items = vec![
            CcCompQuickTalkInboxItem {
                title: "Push feat/demo".to_string(),
                summary: "Push branch".to_string(),
                needs_you: true,
                resolved: false,
                read: false,
            },
            CcCompQuickTalkInboxItem {
                title: "Cleared item".to_string(),
                summary: "Already cleared".to_string(),
                needs_you: true,
                resolved: false,
                read: true,
            },
            CcCompQuickTalkInboxItem {
                title: "PR merged".to_string(),
                summary: "Done".to_string(),
                needs_you: false,
                resolved: false,
                read: false,
            },
        ];
        let spoken = cc_comp_quick_talk_spoken_summary(items);
        assert!(spoken.contains("1 item waiting on you"));
        assert!(spoken.contains("First: Push feat/demo"));
        assert!(!spoken.contains("Cleared item"));
        assert!(!spoken.contains("PR merged"));
    }
}
