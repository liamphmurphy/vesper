//! The generated grammar card for harnesses that compose well, delivered at
//! the head of the `vesper-ui-composition` reference. Display guidance is
//! standing (see the rich-replies section of the assistant prompt); nothing
//! here reads the person's message.

/// The generated grammar card, for harnesses whose capabilities say they
/// compose well. Others get the worked examples alone.
pub fn schema_card(harness: &str) -> Option<String> {
    vesper_harness::agentdef::caps_of(harness)
        .ui_schema_card
        .then(|| {
            format!(
                "

{}",
                vesper_proto::composition::schema_card()
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const GUIDE: &str = include_str!("../../../../../../protocol/composable_replies.md");

    #[test]
    fn every_guide_example_parses_without_notes() {
        let mut count = 0;
        for block in GUIDE.split("```ui").skip(1) {
            let body = block.split_once("```").unwrap().0;
            let doc = vesper_proto::composition::parse(body, false).unwrap();
            assert!(doc.notes.is_empty(), "{:?}\n{body}", doc.notes);
            count += 1;
        }
        assert!(count >= 10, "{count}");
    }

    #[test]
    fn the_card_follows_the_ui_schema_capability() {
        let mut with_card = 0;
        for name in vesper_harness::agentdef::HARNESSES {
            let card = schema_card(name);
            assert_eq!(
                card.is_some(),
                vesper_harness::agentdef::caps_of(name).ui_schema_card,
                "{name}"
            );
            if let Some(card) = card {
                assert!(
                    card.contains("<Box ") && card.contains("check_ui"),
                    "{name}"
                );
                with_card += 1;
            }
        }
        // Claude Code, Codex and Antigravity compose; Local keeps the hint.
        assert_eq!(with_card, 3);
    }
}
