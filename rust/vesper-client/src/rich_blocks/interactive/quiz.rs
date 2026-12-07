//! `quiz`: flashcards rated again/hard/good/easy, logged to FSRS when a card has an id.

use super::json;
use crate::rich_blocks::RbError;

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbQuiz {
    pub title: Option<String>,
    pub deck: Option<String>,
    pub cards: Vec<RbQuizCard>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbQuizCard {
    pub front: String,
    pub back: String,
    /// The retention card this one reviews; None for a card that isn't saved yet.
    pub card_id: Option<String>,
}

#[uniffi::export]
pub fn parse_rb_quiz(source: String) -> Result<RbQuiz, RbError> {
    let obj = json::object(&source, "quiz")?;
    let raws = json::objects(&obj, &["cards"]);
    if raws.is_empty() {
        return Err(RbError::invalid("A quiz block needs a cards list."));
    }
    let cards: Vec<RbQuizCard> = raws
        .into_iter()
        .filter_map(|raw| {
            Some(RbQuizCard {
                front: json::string(raw, &["front", "question"])?,
                back: json::string(raw, &["back", "answer"])?,
                // Not a bare `id`: that's the persona's own numbering, not a retention card.
                card_id: json::string(raw, &["cardId", "card_id"]),
            })
        })
        .collect();
    if cards.is_empty() {
        return Err(RbError::invalid(
            "None of this quiz block's cards has both a front and a back.",
        ));
    }
    Ok(RbQuiz {
        title: json::string(&obj, &["title"]),
        deck: json::string(&obj, &["deck"]),
        cards,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = r#"{"title":"Swift concurrency","deck":"Swift","cards":[{"front":"What does @MainActor guarantee?","back":"The code runs on the main actor, so UI state is touched from one place."},{"front":"When does a Task inherit its actor?","back":"An unstructured `Task { }` inherits the caller's actor; `Task.detached` doesn't."}]}"#;

    fn quiz(code: &str) -> Result<RbQuiz, String> {
        parse_rb_quiz(code.into()).map_err(|e| e.to_string())
    }

    #[test]
    fn parses_the_playbook_example() {
        let spec = quiz(EXAMPLE).unwrap();
        assert_eq!(spec.title.as_deref(), Some("Swift concurrency"));
        assert_eq!(spec.deck.as_deref(), Some("Swift"));
        assert_eq!(spec.cards.len(), 2);
        assert!(spec.cards.iter().all(|c| c.card_id.is_none()));
        assert_eq!(spec.cards[0].front, "What does @MainActor guarantee?");
        assert!(spec.cards[1].back.contains("`Task.detached` doesn't"));
    }

    #[test]
    fn keeps_card_ids_and_skips_half_cards() {
        let spec =
            quiz(r#"{"cards":[{"front":"Q","back":"A","cardId":"c1"},{"front":"Only a front"}]}"#)
                .unwrap();
        assert_eq!(
            spec.cards,
            [RbQuizCard {
                front: "Q".into(),
                back: "A".into(),
                card_id: Some("c1".into())
            }]
        );
        assert_eq!(spec.deck, None);

        let numbered = quiz(r#"{"cards":[{"id":"q1","front":"Q","back":"A"}]}"#).unwrap();
        assert_eq!(numbered.cards[0].card_id, None);

        assert_eq!(
            quiz(r#"{"deck":"x"}"#).unwrap_err(),
            "A quiz block needs a cards list."
        );
        assert_eq!(
            quiz(r#"{"cards":[{"front":"Q"}]}"#).unwrap_err(),
            "None of this quiz block's cards has both a front and a back."
        );
    }
}
