//! `choices`: interactive multiple-choice card (`ChatChoicesCard` in `ChatCardsLogic.swift`).

use super::fence::{strip_bullet_prefix, trim_whitespaces, trim_ws_nl};

const MIN_OPTIONS: usize = 2;
const MAX_OPTIONS: usize = 6;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbChoicesOption {
    pub label: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbChoicesCard {
    pub question: String,
    pub options: Vec<RbChoicesOption>,
}

#[uniffi::export]
pub fn parse_rb_choices(source: String) -> Option<RbChoicesCard> {
    let mut question_lines: Vec<&str> = Vec::new();
    let mut options: Vec<RbChoicesOption> = Vec::new();

    for line in source.split('\n') {
        if let Some(item) = strip_bullet_prefix(line) {
            let (raw_label, raw_detail) = match item.split_once('|') {
                Some((l, d)) => (l, d),
                None => (item, ""),
            };
            let label = trim_whitespaces(raw_label);
            let detail = trim_whitespaces(raw_detail);
            if !label.is_empty() {
                options.push(RbChoicesOption {
                    label: label.to_string(),
                    detail: detail.to_string(),
                });
            }
        } else {
            let trimmed = trim_ws_nl(line);
            if !trimmed.is_empty() && options.is_empty() {
                question_lines.push(trimmed);
            }
        }
    }

    if options.len() < MIN_OPTIONS || options.len() > MAX_OPTIONS {
        return None;
    }

    Some(RbChoicesCard {
        question: question_lines.join(" "),
        options,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_question_and_pipe_options() {
        let card = parse_rb_choices(
            "Which database?\n- Postgres | Managed relational\n- SQLite | Single file".into(),
        )
        .unwrap();
        assert_eq!(card.question, "Which database?");
        assert_eq!(
            card.options,
            vec![
                RbChoicesOption {
                    label: "Postgres".into(),
                    detail: "Managed relational".into(),
                },
                RbChoicesOption {
                    label: "SQLite".into(),
                    detail: "Single file".into(),
                },
            ]
        );
    }

    #[test]
    fn preserves_extra_pipes_in_detail_and_ignores_trailing_text() {
        let card = parse_rb_choices(
            "Line one\nLine two\n* A | first | second\n+ B\nIgnored after options".into(),
        )
        .unwrap();
        assert_eq!(card.question, "Line one Line two");
        assert_eq!(card.options[0].detail, "first | second");
        assert_eq!(card.options[1].label, "B");
        assert_eq!(card.options[1].detail, "");
    }

    #[test]
    fn enforces_option_count_bounds() {
        assert!(parse_rb_choices("Only one\n- Lone".into()).is_none());
        let seven = (1..=7)
            .map(|i| format!("- Opt {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(parse_rb_choices(seven).is_none());
        let six = (1..=6)
            .map(|i| format!("- Opt {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(parse_rb_choices(six).unwrap().options.len(), 6);
    }

    #[test]
    fn skips_empty_label_bullets() {
        let card = parse_rb_choices("-   | detail only\n- One\n- Two".into()).unwrap();
        assert_eq!(card.options.len(), 2);
        assert_eq!(card.options[0].label, "One");
    }
}
