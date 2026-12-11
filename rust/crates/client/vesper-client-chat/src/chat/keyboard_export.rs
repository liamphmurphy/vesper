//! Keyboard-first transcript navigation and Markdown / print chat export formatting
//! (`ChatKeyboardAndExportLogic.swift`).

use std::sync::OnceLock;

use regex::Regex;

use super::followup::CcChatMessageRole;

pub const UP_ARROW_KEY_CODE: u16 = 126;
pub const DOWN_ARROW_KEY_CODE: u16 = 125;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcChatKeyboardAction {
    JumpPreviousTurn,
    JumpNextTurn,
    CopyLastReply,
    ToggleOutline,
    OpenContextCompact,
    ToggleLiveVoice,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatTurnNavMessageInput {
    pub id: String,
    pub role: CcChatMessageRole,
    pub body_md: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatExportStepInput {
    pub title: String,
    pub is_failed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatExportMessageInput {
    pub speaker: String,
    pub is_assistant: bool,
    pub model: Option<String>,
    pub body_md: String,
    pub attachment_filenames: Vec<String>,
    pub tool_steps: Vec<CcChatExportStepInput>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatExportDocumentInput {
    pub title: String,
    pub persona_name: String,
    pub space_name: Option<String>,
    pub model: String,
    pub messages: Vec<CcChatExportMessageInput>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatPrintDocumentParts {
    pub meta_line: String,
    pub body_md: String,
}

fn slug_non_alnum_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[^a-z0-9]+").expect("valid regex"))
}

#[uniffi::export]
pub fn cc_chat_keyboard_resolve_action(
    key_code: u16,
    characters_ignoring_modifiers: Option<String>,
    command: bool,
    shift: bool,
    option: bool,
    control: bool,
) -> Option<CcChatKeyboardAction> {
    if option && !command && !shift && !control {
        if key_code == UP_ARROW_KEY_CODE {
            return Some(CcChatKeyboardAction::JumpPreviousTurn);
        }
        if key_code == DOWN_ARROW_KEY_CODE {
            return Some(CcChatKeyboardAction::JumpNextTurn);
        }
        return None;
    }
    let ch = characters_ignoring_modifiers?.to_ascii_lowercase();
    // ⇧⌘K is the app's Search Current View (scoped command palette); the
    // chat monitor runs before the menu, so claiming it here would hide that.
    if command && option && !shift && !control {
        return (ch == "k").then_some(CcChatKeyboardAction::OpenContextCompact);
    }
    if command && shift && !option && !control {
        return match ch.as_str() {
            "c" => Some(CcChatKeyboardAction::CopyLastReply),
            "o" => Some(CcChatKeyboardAction::ToggleOutline),
            "l" => Some(CcChatKeyboardAction::ToggleLiveVoice),
            _ => None,
        };
    }
    None
}

#[uniffi::export]
pub fn cc_chat_keyboard_step_turn_id(
    messages: Vec<CcChatTurnNavMessageInput>,
    current_id: Option<String>,
    direction: i64,
) -> Option<String> {
    let turns: Vec<&CcChatTurnNavMessageInput> = messages
        .iter()
        .filter(|m| {
            matches!(
                m.role,
                CcChatMessageRole::User | CcChatMessageRole::Assistant
            )
        })
        .collect();
    if turns.is_empty() || direction == 0 {
        return None;
    }
    let Some(cur) = current_id else {
        return if direction < 0 {
            turns.last().map(|m| m.id.clone())
        } else {
            turns.first().map(|m| m.id.clone())
        };
    };
    let Some(idx) = turns.iter().position(|m| m.id == cur) else {
        return if direction < 0 {
            turns.last().map(|m| m.id.clone())
        } else {
            turns.first().map(|m| m.id.clone())
        };
    };
    let delta: isize = if direction < 0 { -1 } else { 1 };
    let next_idx = ((idx as isize) + delta).clamp(0, (turns.len() - 1) as isize) as usize;
    Some(turns[next_idx].id.clone())
}

#[uniffi::export]
pub fn cc_chat_keyboard_last_assistant_reply_body(
    messages: Vec<CcChatTurnNavMessageInput>,
) -> Option<String> {
    messages
        .into_iter()
        .rev()
        .find(|m| m.role == CcChatMessageRole::Assistant && !m.body_md.trim().is_empty())
        .map(|m| m.body_md)
}

#[uniffi::export]
pub fn cc_chat_export_markdown(doc: CcChatExportDocumentInput) -> String {
    let mut lines: Vec<String> = vec![format!("# {}", doc.title), String::new()];

    let mut meta: Vec<String> = Vec::new();
    if !doc.persona_name.is_empty() {
        meta.push(format!("Persona: {}", doc.persona_name));
    }
    if let Some(space) = doc.space_name.as_deref().filter(|s| !s.is_empty()) {
        meta.push(format!("Space: {space}"));
    }
    if !doc.model.is_empty() {
        meta.push(format!("Model: {}", doc.model));
    }
    let count = doc.messages.len();
    meta.push(format!(
        "{count} {}",
        if count == 1 { "message" } else { "messages" }
    ));
    lines.push(format!("*{}*", meta.join(" · ")));
    lines.push(String::new());
    lines.push("---".into());
    lines.push(String::new());

    for msg in &doc.messages {
        let mut heading = format!("## {}", msg.speaker);
        if msg.is_assistant
            && let Some(model) = msg.model.as_deref().filter(|m| !m.is_empty())
        {
            heading.push_str(&format!(" (`{model}`)"));
        }
        lines.push(heading);
        lines.push(String::new());

        if !msg.tool_steps.is_empty() {
            let step_count = msg.tool_steps.len();
            lines.push("<details>".into());
            lines.push(format!(
                "<summary>Tool trace ({step_count} {})</summary>",
                if step_count == 1 { "step" } else { "steps" }
            ));
            lines.push(String::new());
            for step in &msg.tool_steps {
                let icon = if step.is_failed { "✗" } else { "✓" };
                lines.push(format!("- {icon} {}", step.title));
            }
            lines.push(String::new());
            lines.push("</details>".into());
            lines.push(String::new());
        }

        let body = msg.body_md.trim();
        if !body.is_empty() {
            lines.push(body.to_string());
            lines.push(String::new());
        }
        if !msg.attachment_filenames.is_empty() {
            lines.push(format!(
                "*Attachments: {}*",
                msg.attachment_filenames.join(", ")
            ));
            lines.push(String::new());
        }
    }

    format!("{}\n", lines.join("\n").trim())
}

#[uniffi::export]
pub fn cc_chat_export_print_parts(doc: CcChatExportDocumentInput) -> CcChatPrintDocumentParts {
    let mut meta_parts: Vec<String> = Vec::new();
    if !doc.persona_name.is_empty() {
        meta_parts.push(doc.persona_name.clone());
    }
    if !doc.model.is_empty() {
        meta_parts.push(doc.model.clone());
    }
    meta_parts.push(format!("{} messages", doc.messages.len()));

    let mut sections: Vec<String> = Vec::new();
    for msg in &doc.messages {
        let mut section = format!("### {}\n\n", msg.speaker);
        if !msg.tool_steps.is_empty() {
            let trace: Vec<String> = msg
                .tool_steps
                .iter()
                .map(|s| format!("> - {}", s.title))
                .collect();
            section.push_str("> **Steps**\n>\n");
            section.push_str(&trace.join("\n"));
            section.push_str("\n\n");
        }
        section.push_str(msg.body_md.trim());
        sections.push(section);
    }

    CcChatPrintDocumentParts {
        meta_line: meta_parts.join(" · "),
        body_md: sections.join("\n\n---\n\n"),
    }
}

#[uniffi::export]
pub fn cc_chat_export_default_filename(title: String, ext: String) -> String {
    let lower = title.to_lowercase();
    let replaced = slug_non_alnum_re().replace_all(&lower, "-");
    let slug = replaced.trim_matches('-');
    let base: String = if slug.is_empty() {
        "vesper-chat".into()
    } else {
        slug.chars().take(64).collect()
    };
    format!("{base}.{ext}")
}

#[uniffi::export]
pub fn cc_chat_export_summarize_to_knowledge_prompt(chat_title: String) -> String {
    let title = chat_title.trim();
    let label = if title.is_empty() {
        "this conversation".to_string()
    } else {
        format!("\"{title}\"")
    };
    format!(
        "Summarize the key decisions, takeaways, and open items from {label} into a clean, well-structured Knowledge page using `create_page` (or `patch_page` if an existing page fits better), and link the page in your reply."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_shortcuts_and_steps_turns() {
        assert_eq!(
            cc_chat_keyboard_resolve_action(UP_ARROW_KEY_CODE, None, false, false, true, false),
            Some(CcChatKeyboardAction::JumpPreviousTurn)
        );
        assert_eq!(
            cc_chat_keyboard_resolve_action(0, Some("C".into()), true, true, false, false),
            Some(CcChatKeyboardAction::CopyLastReply)
        );
        let msgs = vec![
            CcChatTurnNavMessageInput {
                id: "u1".into(),
                role: CcChatMessageRole::User,
                body_md: "hi".into(),
            },
            CcChatTurnNavMessageInput {
                id: "a1".into(),
                role: CcChatMessageRole::Assistant,
                body_md: "hello".into(),
            },
        ];
        assert_eq!(
            cc_chat_keyboard_step_turn_id(msgs.clone(), Some("u1".into()), 1),
            Some("a1".into())
        );
        assert_eq!(
            cc_chat_keyboard_last_assistant_reply_body(msgs),
            Some("hello".into())
        );
    }

    #[test]
    fn leaves_shift_command_k_to_the_scoped_command_palette() {
        assert_eq!(
            cc_chat_keyboard_resolve_action(40, Some("K".into()), true, true, false, false),
            None
        );
        assert_eq!(
            cc_chat_keyboard_resolve_action(40, Some("k".into()), true, false, true, false),
            Some(CcChatKeyboardAction::OpenContextCompact)
        );
        assert_eq!(
            cc_chat_keyboard_resolve_action(40, Some("k".into()), true, true, true, false),
            None
        );
    }

    #[test]
    fn exports_markdown_and_filename() {
        assert_eq!(
            cc_chat_export_default_filename("My Chat: Plan!".into(), "md".into()),
            "my-chat-plan.md"
        );
        assert_eq!(
            cc_chat_export_default_filename("   ".into(), "pdf".into()),
            "vesper-chat.pdf"
        );
        let md = cc_chat_export_markdown(CcChatExportDocumentInput {
            title: "Design Review".into(),
            persona_name: "Judy".into(),
            space_name: Some("Eng".into()),
            model: "opus".into(),
            messages: vec![CcChatExportMessageInput {
                speaker: "Judy".into(),
                is_assistant: true,
                model: Some("opus".into()),
                body_md: "Looks good.".into(),
                attachment_filenames: vec!["spec.pdf".into()],
                tool_steps: vec![CcChatExportStepInput {
                    title: "Read spec".into(),
                    is_failed: false,
                }],
            }],
        });
        assert!(md.contains("# Design Review"));
        assert!(md.contains("<summary>Tool trace (1 step)</summary>"));
        assert!(md.contains("*Attachments: spec.pdf*"));
    }
}
