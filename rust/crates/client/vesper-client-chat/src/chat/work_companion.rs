//! Docked companion welcome starters and Knowledge / Maps context block builders
//! (`WorkCompanionLogic.swift`).

pub const KNOWLEDGE_CONTEXT_MARKER: &str = "\n\n<!-- vesper:knowledge-context -->\n";

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatDockedStarter {
    pub id: String,
    pub icon: String,
    pub title: String,
    pub prompt: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcChatDockedWelcome {
    pub where_text: String,
    pub intro: String,
    pub starters: Vec<CcChatDockedStarter>,
}

fn starter(icon: &str, title: &str, prompt: &str) -> CcChatDockedStarter {
    CcChatDockedStarter {
        id: title.to_string(),
        icon: icon.to_string(),
        title: title.to_string(),
        prompt: prompt.to_string(),
    }
}

#[uniffi::export]
pub fn cc_chat_work_companion_welcome() -> CcChatDockedWelcome {
    CcChatDockedWelcome {
        where_text: "beside this page".into(),
        intro: "One chat that follows you around Vesper.".into(),
        starters: vec![starter(
            "magnifyingglass",
            "What needs me?",
            "What needs me right now, most urgent first?",
        )],
    }
}

#[uniffi::export(default(unsaved_draft = None, saved_body = None))]
pub fn cc_chat_work_companion_knowledge_context_body(
    body: String,
    page_path: Option<String>,
    page_title: Option<String>,
    screen: Option<String>,
    unsaved_draft: Option<String>,
    saved_body: Option<String>,
) -> String {
    let mut blocks: Vec<String> = Vec::new();
    if let Some(title) = page_title.as_deref().filter(|s| !s.is_empty()) {
        let path_or_title = page_path
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(title);
        let label = format!("[[{path_or_title}]]");
        blocks.push(format!("Currently viewing Knowledge page {label}."));
        if let Some(draft) = unsaved_draft
            && draft.trim() != saved_body.as_deref().unwrap_or("").trim()
        {
            let quoted = draft
                .split('\n')
                .map(|line| format!("> {line}"))
                .collect::<Vec<_>>()
                .join("\n");
            blocks.push(format!(
                "Current editor text of {label} (includes unsaved edits; use this over the saved page):\n{quoted}"
            ));
        }
    } else if let Some(screen_name) = screen.as_deref().filter(|s| !s.is_empty()) {
        blocks.push(format!(
            "On the Knowledge {screen_name} screen, not viewing a page."
        ));
    }
    if blocks.is_empty() {
        return body;
    }
    let suffix = format!("{KNOWLEDGE_CONTEXT_MARKER}{}", blocks.join("\n\n"));
    if body.ends_with(&suffix) {
        body
    } else {
        format!("{body}{suffix}")
    }
}

#[uniffi::export]
pub fn cc_chat_work_companion_knowledge_welcome(
    page_title: Option<String>,
    screen: Option<String>,
) -> CcChatDockedWelcome {
    if let Some(title) = page_title.as_deref().filter(|s| !s.is_empty()) {
        return CcChatDockedWelcome {
            where_text: format!("on \u{201C}{title}\u{201D}"),
            intro: "I can read this page, link it and suggest edits you accept or reject.".into(),
            starters: vec![
                starter(
                    "doc.text",
                    "Summarise this page",
                    "Summarise this page in three lines, and suggest adding it as a TL;DR at the top.",
                ),
                starter(
                    "link",
                    "Suggest links",
                    "Find mentions of other pages in this one that aren't linked yet, and propose links.",
                ),
                starter(
                    "magnifyingglass",
                    "Find related pages",
                    "Which of my pages are related to this one? Group them by how they relate.",
                ),
                starter(
                    "pencil",
                    "Tidy tags and properties",
                    "Suggest tags and properties for this page that match the pages beside it.",
                ),
            ],
        };
    }
    let where_text = match screen.as_deref() {
        Some(s) if s != "Home" => format!("in Knowledge \u{00B7} {s}"),
        _ => "in Knowledge".to_string(),
    };
    CcChatDockedWelcome {
        where_text,
        intro: "Ask about your notes. I can search, link, tag and write pages with you.".into(),
        starters: vec![
            starter(
                "tray",
                "File my inbox",
                "Look at the captures in my Inbox and suggest a folder or page for each. Don't move anything until I say.",
            ),
            starter(
                "point.3.connected.trianglepath.dotted",
                "Connect orphan pages",
                "Find pages nothing links to and propose links to them from related pages.",
            ),
            starter(
                "clock",
                "What did I write this week?",
                "Summarise the pages I created or edited this week.",
            ),
            starter(
                "pencil",
                "Start today's note",
                "Start today's daily note, carrying over anything still open from my last one.",
            ),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knowledge_context_includes_page_and_unsaved_draft() {
        let body = cc_chat_work_companion_knowledge_context_body(
            "Check this".into(),
            Some("Notes/Design".into()),
            Some("Design".into()),
            None,
            Some("Draft line 1\nDraft line 2".into()),
            Some("Saved text".into()),
        );
        assert!(body.contains(KNOWLEDGE_CONTEXT_MARKER));
        assert!(body.contains("Currently viewing Knowledge page [[Notes/Design]]."));
        assert!(body.contains("> Draft line 1\n> Draft line 2"));

        let screen = cc_chat_work_companion_knowledge_context_body(
            "What's new?".into(),
            None,
            None,
            Some("Graph".into()),
            None,
            None,
        );
        assert!(screen.contains("On the Knowledge Graph screen, not viewing a page."));
    }
}
