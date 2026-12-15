//! The prototype keeps drafts, history and sample messages in memory.
#[cfg(test)]
use vesper_client_markdown::{MdBlock, parse_markdown};

pub const NOTE: usize = 1;

pub struct Page {
    pub title: String,
    pub messages: Vec<Message>,
}

pub struct Message {
    pub author: String,
    pub body: String,
}

impl Page {
    pub fn chat(title: &str) -> Self {
        Self {
            title: title.into(),
            messages: vec![],
        }
    }

    pub fn post(&mut self, text: &str) -> bool {
        if text.trim().is_empty() {
            return false;
        }
        if self.messages.is_empty() {
            self.title = text
                .trim()
                .lines()
                .next()
                .unwrap()
                .chars()
                .take(32)
                .collect();
        }
        self.messages.push(Message {
            author: "You".into(),
            body: text.to_owned(),
        });
        true
    }

    #[cfg(test)]
    pub fn code_blocks(&self) -> usize {
        self.messages
            .iter()
            .flat_map(|m| parse_markdown(m.body.clone(), true, vec![]).blocks)
            .filter(|b| matches!(b, MdBlock::Code { .. }))
            .count()
    }
}

pub fn samples() -> Vec<Page> {
    let mut chat = Page::chat("Desktop prototype");
    chat.messages = vec![
        Message { author: "You".into(), body: "How do I run the new desktop prototype on my Mac?".into() },
        Message { author: "Judy".into(), body: "Open the **GPUI prototype** from the root of the Vesper checkout. Use the installed stable Rust toolchain.\n\n```sh\ncd rust/vesper-gpui\ncargo +stable run --locked\n```\n\nTry switching to **Knowledge** while you have a draft open. Your draft stays in this tab until you close the window.".into() },
    ];
    vec![chat, Page::chat("Knowledge")]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whitespace_does_not_create_a_message_or_rename_a_tab() {
        let mut page = Page::chat("New chat");
        assert!(!page.post(" \n "));
        assert_eq!(page.title, "New chat");
        assert!(page.post("試験 🚀\n\n```rust\nlet x = 2;\n```"));
        assert_eq!(page.title, "試験 🚀");
        assert_eq!(page.code_blocks(), 1);
        assert_eq!(page.messages.len(), 1);
    }
}
