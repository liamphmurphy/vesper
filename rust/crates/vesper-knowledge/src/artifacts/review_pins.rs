//! Review pins: comments anchored to a point on a mockup version.

use serde::{Deserialize, Serialize};
use vesper_core::error::AppError;

/// A comment a reviewer pinned on a mockup version. `x` and `y` are fractions
/// of the drawing's width and height, so a pin stays put at any zoom.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewPin {
    pub x: f64,
    pub y: f64,
    pub text: String,
}

/// Limits on pinned review comments.
pub const MAX_REVIEW_PINS: usize = 50;
pub const MAX_REVIEW_PIN_TEXT: usize = 500;

/// Trims each pin's text and rejects too many pins, empty or overlong
/// comments, and positions off the drawing.
pub fn clean_review_pins(pins: &[ReviewPin]) -> Result<Vec<ReviewPin>, AppError> {
    if pins.len() > MAX_REVIEW_PINS {
        return Err(AppError::invalid(
            "pins",
            format!("at most {MAX_REVIEW_PINS} pinned comments"),
        ));
    }
    let mut out = Vec::with_capacity(pins.len());
    for (i, p) in pins.iter().enumerate() {
        let mut p = p.clone();
        p.text = p.text.trim().to_owned();
        if p.text.is_empty() {
            return Err(AppError::invalid(
                "pins",
                format!("pin {} has no comment", i + 1),
            ));
        }
        if p.text.chars().count() > MAX_REVIEW_PIN_TEXT {
            return Err(AppError::invalid(
                "pins",
                format!(
                    "pin {} is longer than {MAX_REVIEW_PIN_TEXT} characters",
                    i + 1
                ),
            ));
        }
        // Also rejects NaN.
        if !((0.0..=1.0).contains(&p.x) && (0.0..=1.0).contains(&p.y)) {
            return Err(AppError::invalid(
                "pins",
                format!("pin {} is off the drawing", i + 1),
            ));
        }
        out.push(p);
    }
    Ok(out)
}

/// Appends the pins to the reviewer's note as a numbered list, each with its
/// position in percent, so anything that reads `review_note` (the waiting
/// agent, the ticket's mockup gate) sees them.
pub fn gather_review_note(note: &str, pins: &[ReviewPin]) -> String {
    if pins.is_empty() {
        return note.to_owned();
    }
    let mut b = String::new();
    if !note.is_empty() {
        b.push_str(note);
        b.push_str("\n\n");
    }
    b.push_str("Pinned comments (% across, % down the drawing):");
    for (i, p) in pins.iter().enumerate() {
        let text = p.text.split_whitespace().collect::<Vec<_>>().join(" ");
        b.push_str(&format!(
            "\n{}. ({}%, {}%) {}",
            i + 1,
            (p.x * 100.0).round() as i64,
            (p.y * 100.0).round() as i64,
            text
        ));
    }
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pin(x: f64, y: f64, text: &str) -> ReviewPin {
        ReviewPin {
            x,
            y,
            text: text.into(),
        }
    }

    fn is_pins_error(r: Result<Vec<ReviewPin>, AppError>) -> bool {
        matches!(r, Err(AppError::Invalid { field, .. }) if field == "pins")
    }

    #[test]
    fn clean_review_pins_validates() {
        assert_eq!(clean_review_pins(&[]).expect("nil"), vec![]);
        let got = clean_review_pins(&[pin(0.0, 1.0, "  Rename the button  ")]).expect("trim");
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].text, "Rename the button");

        let too_many = vec![pin(0.5, 0.5, "x"); MAX_REVIEW_PINS + 1];
        let cases: Vec<(&str, Vec<ReviewPin>)> = vec![
            ("empty text", vec![pin(0.5, 0.5, "   ")]),
            (
                "too long",
                vec![pin(0.5, 0.5, &"é".repeat(MAX_REVIEW_PIN_TEXT + 1))],
            ),
            ("x off right", vec![pin(1.01, 0.5, "x")]),
            ("y negative", vec![pin(0.5, -0.1, "x")]),
            ("NaN", vec![pin(f64::NAN, 0.5, "x")]),
            ("too many", too_many),
        ];
        for (name, pins) in cases {
            assert!(is_pins_error(clean_review_pins(&pins)), "{name}");
        }
        let at_limit = [pin(0.5, 0.5, &"é".repeat(MAX_REVIEW_PIN_TEXT))];
        assert!(clean_review_pins(&at_limit).is_ok());
    }

    #[test]
    fn gather_review_note_formats_pins() {
        assert_eq!(gather_review_note("Looks good", &[]), "Looks good");
        let pins = [
            pin(0.424, 0.176, "Rename to\n“New ticket”"),
            pin(1.0, 0.0, "Add a count"),
        ];
        assert_eq!(
            gather_review_note("Move the filters up", &pins),
            "Move the filters up\n\nPinned comments (% across, % down the drawing):\n1. (42%, 18%) Rename to “New ticket”\n2. (100%, 0%) Add a count"
        );
        assert_eq!(
            gather_review_note("", &pins[1..]),
            "Pinned comments (% across, % down the drawing):\n1. (100%, 0%) Add a count"
        );
    }
}
