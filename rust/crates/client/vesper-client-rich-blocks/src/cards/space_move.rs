//! `space-move`: proposal to move the current chat into a Space (the backend's
//! `propose_chat_move` tool writes it). Line 1 is a Space UUID or `new: <name>`;
//! the remaining lines are an optional reason.

use super::fence::{is_uuid, trim_ws_nl};

/// Longest Space name the proposal may carry, in characters.
const MAX_NAME_CHARS: usize = 80;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbSpaceMoveCard {
    /// Lowercase UUID of an existing Space. Exactly one of `space_id` and
    /// `new_space_name` is set.
    pub space_id: Option<String>,
    /// Name of a Space to create, trimmed, 1 to 80 characters.
    pub new_space_name: Option<String>,
    pub reason: String,
}

#[uniffi::export]
pub fn parse_rb_space_move(source: String) -> Option<RbSpaceMoveCard> {
    let trimmed = trim_ws_nl(&source);
    let mut lines = trimmed.split('\n');
    let first = trim_ws_nl(lines.next()?);
    let (space_id, new_space_name) = if is_uuid(first) {
        (Some(first.to_ascii_lowercase()), None)
    } else {
        let prefix = first.get(..4)?;
        if !prefix.eq_ignore_ascii_case("new:") {
            return None;
        }
        let name = trim_ws_nl(&first[4..]);
        let count = name.chars().count();
        if count == 0 || count > MAX_NAME_CHARS || name.chars().any(char::is_control) {
            return None;
        }
        (None, Some(name.to_owned()))
    };
    let rest: Vec<&str> = lines.collect();
    let reason = trim_ws_nl(&rest.join("\n")).to_string();
    Some(RbSpaceMoveCard {
        space_id,
        new_space_name,
        reason,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_an_existing_space_and_lowercases_its_id() {
        let card = parse_rb_space_move(
            "01A1BC65-D1CF-748A-8632-82B3F8BA9C9C\nRepository work like this belongs in a Space.\n"
                .into(),
        )
        .unwrap();
        assert_eq!(
            card,
            RbSpaceMoveCard {
                space_id: Some("01a1bc65-d1cf-748a-8632-82b3f8ba9c9c".into()),
                new_space_name: None,
                reason: "Repository work like this belongs in a Space.".into(),
            }
        );
    }

    #[test]
    fn parses_a_new_space_with_a_case_insensitive_prefix() {
        let card = parse_rb_space_move(
            "NEW:   Car shopping  \nKeeping the shortlist together.\n\n  and price alerts.  "
                .into(),
        )
        .unwrap();
        assert_eq!(card.space_id, None);
        assert_eq!(card.new_space_name.as_deref(), Some("Car shopping"));
        assert_eq!(
            card.reason,
            "Keeping the shortlist together.\n\n  and price alerts."
        );
        let plain = parse_rb_space_move("new: Trips".into()).unwrap();
        assert_eq!(plain.new_space_name.as_deref(), Some("Trips"));
        assert_eq!(plain.reason, "");
    }

    #[test]
    fn accepts_eighty_characters_counted_as_chars() {
        let name = "é".repeat(80);
        let card = parse_rb_space_move(format!("new: {name}")).unwrap();
        assert_eq!(card.new_space_name.as_deref(), Some(name.as_str()));
        assert!(parse_rb_space_move(format!("new: {}", "é".repeat(81))).is_none());
    }

    #[test]
    fn rejects_malformed_proposals() {
        for source in [
            "",
            "   \n  ",
            "new:",
            "new:   \nreason",
            "new: bad\u{7}name",
            "news: Car shopping",
            "Car shopping",
            "01a1bc65-d1cf-748a-8632-82b3f8ba9c9",
            "01a1bc65-d1cf-748a-8632-82b3f8ba9c9cz",
            "not-a-uuid\nreason",
            "né",
        ] {
            assert!(parse_rb_space_move(source.into()).is_none(), "{source:?}");
        }
    }
}
