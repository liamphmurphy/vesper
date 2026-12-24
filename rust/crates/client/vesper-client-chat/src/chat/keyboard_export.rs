//! Keyboard-first transcript navigation and Markdown / print chat export formatting
//! (`ChatKeyboardAndExportLogic.swift`).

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
    fn exports_markdown_and_filename() {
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
