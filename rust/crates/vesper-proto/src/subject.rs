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
        let text = Self::strip_leading_mentions(question)
            .trim()
            .trim_end_matches(['?', '.', '!']);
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

    /// Strip leading `@Persona` handoff tokens without stripping email addresses
    /// or domain handles such as `@example.org`.
    pub fn strip_leading_mentions(mut text: &str) -> &str {
        loop {
            let trimmed = text.trim_start();
            let Some(after_at) = trimmed.strip_prefix('@') else {
                return trimmed;
            };
            let end = after_at.find(char::is_whitespace).unwrap_or(after_at.len());
            let token = after_at[..end].trim_end_matches([',', ':', ';']);
            if token.is_empty()
                || token.len() > 32
                || !token
                    .chars()
                    .all(|c| c.is_alphabetic() || matches!(c, '-' | '_'))
            {
                return trimmed;
            }
            text = &after_at[end..];
        }
    }

    fn valid(name: &str) -> bool {
        // No arbitrary text, identifiers, context markers, URLs, follow-up
        // instructions or personal qualifiers. A single noun may be lowercase,
        // and a multi-word capitalized subject may carry one `Place, Region` comma.
        let words: Vec<_> = name.split(' ').collect();
        let mut commas = 0usize;
        !(name.len() > 72
            || words.len() > 5
            || words.iter().enumerate().any(|(i, raw_word)| {
                let word = match raw_word.strip_suffix(',') {
                    Some(stem) if words.len() > 1 && i + 1 < words.len() => {
                        commas += 1;
                        stem
                    }
                    _ => raw_word,
                };
                commas > 1
                    || word.chars().count() < 2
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
                            | "or"
                            | "without"
                            | "no"
                    )
            }))
    }

    pub fn introduces(&self, markdown: &str) -> bool {
        let lead = markdown.split("\n\n").next().unwrap_or_default();
        let lead = lead.trim_start_matches([' ', '#', '*', '_']);
        let mut rest = lead
            .strip_prefix("The ")
            .unwrap_or(lead)
            .trim_start_matches(['*', '_']);
        for (i, word) in self
            .title
            .split_whitespace()
            .map(|w| w.trim_end_matches(','))
            .filter(|w| !w.is_empty())
            .enumerate()
        {
            if i > 0 {
                rest = rest.trim_start_matches(['*', '_']);
                rest = rest.strip_prefix(',').unwrap_or(rest);
                rest = rest.trim_start_matches(['*', '_']);
                let trimmed = rest.trim_start_matches(' ');
                if trimmed.len() == rest.len() {
                    return false;
                }
                rest = trimmed.trim_start_matches(['*', '_']);
            }
            let Some(head) = rest.get(..word.len()) else {
                return false;
            };
            if !head.eq_ignore_ascii_case(word) {
                return false;
            }
            rest = &rest[word.len()..];
        }
        rest.starts_with(|c: char| !c.is_alphanumeric())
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
    let no_comma = Subject::from_question("Tell me about Ashland Oregon").unwrap();
    assert_eq!(no_comma.title, "Ashland Oregon");
    assert!(no_comma.introduces("**Ashland, Oregon** is a small, arts-heavy city."));
    assert!(no_comma.introduces("**Ashland**, Oregon is in the Rogue Valley."));
    assert!(!no_comma.introduces("**Ashland, Oregonian** history begins"));
    let with_comma = Subject::from_question("@Iris Tell me about Ashland, Oregon").unwrap();
    assert_eq!(with_comma.title, "Ashland, Oregon");
    assert!(with_comma.introduces("**Ashland, Oregon** is a small, arts-heavy city."));
    assert!(with_comma.introduces("**Ashland Oregon** is a small, arts-heavy city."));
    for q in [
        "Tell me about Ashland,",
        "Tell me about Ashland, Oregon,",
        "Tell me about A, B, C",
        "Tell me about Ashland, or Medford",
    ] {
        assert_eq!(Subject::from_question(q), None, "{q}");
    }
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
