//! The same narrow lookup intent on either side of the chat API. Clients
//! request by message id only. The server always derives the subject again.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subject {
    pub title: String,
    pub affiliation: Option<String>,
}

impl Subject {
    pub fn from_question(question: &str) -> Option<Self> {
        if question.len() > 120 || question.contains(char::is_control) {
            return None;
        }
        let text = question.trim().trim_end_matches(['?', '.', '!']);
        let lower = text.to_ascii_lowercase();
        let start = [
            "tell me about ",
            "who is ",
            "who was ",
            "what is ",
            "show me a photo of ",
        ]
        .into_iter()
        .find(|p| lower.starts_with(p))?;
        let name = text[start.len()..].trim();
        let name = if name.to_ascii_lowercase().starts_with("the ") {
            &name[4..]
        } else {
            name
        };
        let (name, affiliation) = match name.split_once(" from ") {
            Some((person, group)) => {
                if !person.contains(' ')
                    || group.len() > 36
                    || !group.starts_with(char::is_uppercase)
                    || !Self::valid(group)
                {
                    return None;
                }
                (person, Some(group.to_owned()))
            }
            None => (name, None),
        };
        if !Self::valid(name) {
            return None;
        }
        let mut letters = name.chars();
        Some(Self {
            title: letters.next()?.to_uppercase().collect::<String>() + letters.as_str(),
            affiliation,
        })
    }

    fn valid(name: &str) -> bool {
        // No arbitrary text, identifiers, context markers, URLs, follow-up
        // instructions or personal qualifiers. A single noun may be lowercase.
        let words: Vec<_> = name.split(' ').collect();
        !(name.len() > 72
            || words.len() > 5
            || words.iter().any(|word| {
                word.chars().count() < 2
                    || !word
                        .chars()
                        .all(|c| c.is_alphabetic() || matches!(c, '-' | '’' | '\''))
                    || !word.chars().next().is_some_and(char::is_alphabetic)
                    || (words.len() > 1 && !word.starts_with(char::is_uppercase))
                    || matches!(
                        word.to_ascii_lowercase().as_str(),
                        "she"
                            | "he"
                            | "they"
                            | "it"
                            | "her"
                            | "him"
                            | "them"
                            | "this"
                            | "that"
                            | "my"
                            | "our"
                            | "your"
                            | "me"
                            | "private"
                            | "secret"
                            | "work"
                            | "home"
                            | "school"
                            | "office"
                            | "from"
                            | "internal"
                            | "confidential"
                            | "project"
                            | "and"
                            | "without"
                            | "no"
                    )
            }))
    }

    pub fn introduces(&self, markdown: &str) -> bool {
        let lead = markdown.split("\n\n").next().unwrap_or_default();
        let lead = lead.trim_start_matches([' ', '#', '*', '_']);
        let lead = lead
            .strip_prefix("The ")
            .unwrap_or(lead)
            .trim_start_matches(['*', '_']);
        lead.get(..self.title.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(&self.title))
            && lead[self.title.len()..].starts_with(|c: char| !c.is_alphanumeric())
    }
}

#[test]
fn only_standalone_subjects_and_matching_introductions() {
    for (q, title) in [
        ("Tell me about Florence Pugh", "Florence Pugh"),
        ("Who is Dua Lipa?", "Dua Lipa"),
        ("Tell me about the Amalfi Coast.", "Amalfi Coast"),
        ("Tell me about the axolotl", "Axolotl"),
    ] {
        let s = Subject::from_question(q).unwrap();
        assert_eq!(s.title, title);
        assert!(s.introduces(&format!("**{title}** is")));
        assert!(!s.introduces(&format!("I’ll look up {title}.")));
        assert!(!s.introduces(&format!("{title}son is")));
    }
    assert!(
        Subject::from_question("Tell me about the axolotl")
            .unwrap()
            .introduces("The **axolotl** is")
    );
    for q in [
        "Tell me about my client",
        "Tell me about her",
        "Who is she?",
        "Tell me about Alice\nsecret",
        "Tell me about Alice without web access",
        "Who is Alice@example.org?",
        "Tell me about Project Blue",
        "Tell me about ",
        "Explain compound interest",
    ] {
        assert_eq!(Subject::from_question(q), None);
    }
}

#[test]
fn affiliation_is_separate_from_the_introduction() {
    let subject = Subject::from_question("Tell me about Courtney Miller from Smosh").unwrap();
    assert_eq!(subject.affiliation.as_deref(), Some("Smosh"));
    assert!(subject.introduces("**Courtney Miller** joined Smosh"));
    for text in [
        "Work",
        "My Office",
        "Smosh and friends",
        "Smosh from LA",
        "a@example.com",
        "Private",
        "",
    ] {
        assert!(Subject::from_question(&format!("Who is Courtney Miller from {text}?")).is_none());
    }
}

/// Only standalone, captioned HTTPS photographs. Never turn a code example,
/// inline tracking pixel, relative path or incomplete streaming line into a URL.
pub fn markdown_photos(markdown: &str) -> impl Iterator<Item = (&str, &str)> {
    let mut fence = None;
    markdown
        .lines()
        .filter_map(move |line| {
            let trimmed = line.trim();
            if let Some((marker, n)) = fence {
                if trimmed.len() >= n && trimmed.bytes().all(|b| b == marker) {
                    fence = None;
                }
                return None;
            }
            if let Some(marker @ (b'~' | b'`')) = trimmed.bytes().next() {
                let n = trimmed.bytes().take_while(|&b| b == marker).count();
                if n >= 3 {
                    fence = Some((marker, n));
                }
                return None;
            }
            let (caption, url) = line
                .trim_end()
                .strip_prefix("![")?
                .strip_suffix(')')?
                .split_once("](")?;
            let path = url.split(['?', '#']).next()?;
            let ext = path.rsplit_once('.')?.1;
            (!caption.trim().is_empty()
                && !caption.contains(['[', ']'])
                && caption.len() <= 300
                && url.starts_with("https://")
                && url.len() <= 2048
                && !url.contains(['(', ')', ' ', '\t', '\\'])
                && matches!(
                    ext.to_ascii_lowercase().as_str(),
                    "jpg" | "jpeg" | "png" | "webp" | "avif"
                ))
            .then_some((url, caption))
        })
        .take(12)
}

#[test]
fn only_complete_standalone_photos_outside_code() {
    let md = "~~~md\n![Sample](https://example.org/photo.jpg)\n~~~\n![A](https://example.org/p.jpg?width=960)\n    ![B](https://example.org/b.jpg)\n![](https://example.org/c.jpg)\n![C](https://example.org/c.jpg";
    assert_eq!(
        markdown_photos(md).collect::<Vec<_>>(),
        [("https://example.org/p.jpg?width=960", "A")]
    );
}
