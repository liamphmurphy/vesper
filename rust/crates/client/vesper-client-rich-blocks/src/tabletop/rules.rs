//! The D&D 2024 rules arithmetic the parsers need (`TabRules` in Swift, which keeps the rest for
//! the cards: modifiers, Proficiency Bonus and XP from CR, rolling).

use std::ops::RangeInclusive;

use super::json::{Json, swift_double, trim_spaces};

// The ranges numbers from a block are clamped to when parsed, so the card's arithmetic on them
// (modifiers, 10 + initiative, healing) can't overflow on a persona's typo or a hostile block.
// Swift's `TabRules` keeps the same limits for what the card adds itself.
pub(super) const SCORE_RANGE: RangeInclusive<i64> = 0..=99;
pub(super) const BONUS_RANGE: RangeInclusive<i64> = -99..=99;
pub(super) const ARMOR_CLASS_RANGE: RangeInclusive<i64> = 0..=99;
pub(super) const HIT_POINT_RANGE: RangeInclusive<i64> = 0..=1_000_000;

/// `n` pulled into `range`.
pub(super) fn clamp(n: i64, range: RangeInclusive<i64>) -> i64 {
    n.clamp(*range.start(), *range.end())
}

/// A modifier as a stat block prints it: "+2", "-1", "+0".
pub(super) fn signed(n: i64) -> String {
    if n < 0 {
        n.to_string()
    } else {
        format!("+{n}")
    }
}

/// An ability score's modifier: floor((score − 10) / 2).
pub fn ability_modifier(score: i64) -> i64 {
    (score - 10).div_euclid(2)
}

/// A Challenge Rating as a number: "1/4" is 0.25; None for anything else.
pub fn cr_value(cr: &str) -> Option<f64> {
    let t = cr.trim();
    if let Some((a, b)) = t.split_once('/') {
        let na: f64 = a.parse().ok()?;
        let nb: f64 = b.parse().ok()?;
        return (nb > 0.0).then(|| na / nb);
    }
    t.parse::<f64>().ok()
}

/// The Proficiency Bonus a Challenge Rating implies, None for one outside 0–30.
pub fn cr_proficiency_bonus(cr: &str) -> Option<i64> {
    let v = cr_value(cr)?;
    if !(0.0..=30.0).contains(&v) {
        return None;
    }
    if v < 5.0 {
        return Some(2);
    }
    Some(((v as i64) - 1) / 4 + 2)
}

const XP_TABLE: [i64; 31] = [
    10, 200, 450, 700, 1_100, 1_800, 2_300, 2_900, 3_900, 5_000, 5_900, 7_200, 8_400, 10_000,
    11_500, 13_000, 15_000, 18_000, 20_000, 22_000, 25_000, 33_000, 41_000, 50_000, 62_000, 75_000,
    90_000, 105_000, 120_000, 135_000, 155_000,
];

/// The XP a Challenge Rating is worth, None for one not on the table.
pub fn cr_experience(cr: &str) -> Option<i64> {
    let v = cr_value(cr)?;
    for (fraction, xp) in [(0.125, 25), (0.25, 50), (0.5, 100)] {
        if (v - fraction).abs() < f64::EPSILON {
            return Some(xp);
        }
    }
    if v.fract() == 0.0 && (0.0..=30.0).contains(&v) {
        XP_TABLE.get(v as usize).copied()
    } else {
        None
    }
}

/// Typographic minus and en dash read as "-", as printed stat blocks use them.
pub(super) fn normalize_minus(text: &str) -> String {
    text.replace(['−', '–'], "-")
}

/// The leading signed whole number of text like "+5", "-1", "+2 (12)" or "45 (6d8 + 18)"; nil
/// when there is none or it doesn't fit an Int.
pub(super) fn leading_int(text: &str) -> Option<i64> {
    let normalized = normalize_minus(text);
    let mut digits = String::new();
    for (i, c) in trim_spaces(&normalized).chars().enumerate() {
        if (i == 0 && (c == '+' || c == '-')) || c.is_ascii_digit() {
            digits.push(c);
        } else {
            break;
        }
    }
    digits.strip_prefix('+').unwrap_or(&digits).parse().ok()
}

/// A Challenge Rating as a stat block writes it, from a number or text ("0.5", "½" → "1/2").
pub(super) fn cr_text(value: Option<&Json>) -> Option<String> {
    let raw = match value? {
        Json::Int(n) => n.to_string(),
        Json::Double(d) => swift_double(*d),
        Json::Str(s) => trim_spaces(s).to_string(),
        _ => return None,
    };
    let lead = raw
        .split([' ', '('])
        .find(|part| !part.is_empty())
        .unwrap_or("");
    match lead {
        "" => None,
        "⅛" | "0.125" => Some("1/8".into()),
        "¼" | "0.25" => Some("1/4".into()),
        "½" | "0.5" => Some("1/2".into()),
        _ => Some(match lead.parse::<f64>() {
            Ok(d) if d.round() == d && d.abs() < 1e15 => (d as i64).to_string(),
            _ => lead.to_string(),
        }),
    }
}

/// The 2024 conditions, in the rules' order.
const CONDITIONS: [&str; 15] = [
    "Blinded",
    "Charmed",
    "Deafened",
    "Exhaustion",
    "Frightened",
    "Grappled",
    "Incapacitated",
    "Invisible",
    "Paralyzed",
    "Petrified",
    "Poisoned",
    "Prone",
    "Restrained",
    "Stunned",
    "Unconscious",
];

/// A condition in its canonical spelling, or the text as written for anything else ("Exhaustion 2").
pub(super) fn condition(name: &str) -> String {
    let t = trim_spaces(name);
    let lower = t.to_lowercase();
    CONDITIONS
        .iter()
        .find(|c| c.to_lowercase() == lower)
        .map_or_else(|| t.to_string(), |c| c.to_string())
}

/// The average of a dice expression ("6d8 + 18" → 45, rounded down as stat blocks print it), nil
/// for text that isn't one. Mirrors Swift's `TabDiceExpression.parse(_:)?.average`, which the
/// cards keep for rolling: a bare bonus ("+5") is a d20 test, a bare number ("5") isn't a roll.
pub(super) fn dice_average(raw: &str) -> Option<i64> {
    let chars: Vec<char> = normalize_minus(raw)
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    if chars.is_empty() {
        return None;
    }
    let mut dice = 0.0_f64;
    let mut has_terms = false;
    let mut modifier: i64 = 0;
    let mut leading_sign = false;
    let mut i = 0;
    let digits = |i: &mut usize| {
        let start = *i;
        while *i < chars.len() && chars[*i].is_ascii_digit() {
            *i += 1;
        }
        chars[start..*i].iter().collect::<String>()
    };
    while i < chars.len() {
        let mut negative = false;
        if chars[i] == '+' || chars[i] == '-' {
            negative = chars[i] == '-';
            if i == 0 {
                leading_sign = true;
            }
            i += 1;
        } else if i > 0 {
            return None;
        }
        let count = digits(&mut i);
        if i < chars.len() && chars[i] == 'd' {
            i += 1;
            let sides_text = if i < chars.len() && chars[i] == '%' {
                i += 1;
                "100".to_string()
            } else {
                digits(&mut i)
            };
            let sides: i64 = sides_text.parse().ok().filter(|s| (2..=1000).contains(s))?;
            let n: i64 = if count.is_empty() {
                1
            } else {
                count.parse().unwrap_or(0)
            };
            if !(1..=100).contains(&n) {
                return None;
            }
            let sign = if negative { -1.0 } else { 1.0 };
            dice += n as f64 * (sides + 1) as f64 / 2.0 * sign;
            has_terms = true;
        } else {
            let n: i64 = count.parse().ok().filter(|n| *n <= 10_000)?;
            modifier += if negative { -n } else { n };
        }
    }
    if !has_terms {
        if !leading_sign {
            return None;
        }
        // A d20 test: 1d20 averages 10.5.
        dice = 10.5;
    }
    Some((dice + modifier as f64).floor() as i64)
}

/// Foundation's `capitalized`: each word's first letter uppercased and the rest lowercased, where
/// a word starts after any character that has no case (so "1st" → "1St", as Foundation has it),
/// and apostrophes and combining marks don't break a word.
pub(super) fn capitalized(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut after_cased = false;
    for c in s.chars() {
        if is_case_ignorable(c) {
            out.push(c);
            continue;
        }
        if after_cased {
            out.extend(c.to_lowercase());
        } else {
            out.extend(c.to_uppercase());
        }
        after_cased = c.is_lowercase() || c.is_uppercase();
    }
    out
}

/// The common Unicode Case_Ignorable characters: apostrophes, the word-internal punctuation and
/// the combining diacritical marks.
fn is_case_ignorable(c: char) -> bool {
    matches!(
        c,
        '\'' | '.'
            | ':'
            | '^'
            | '`'
            | '\u{AD}'
            | '\u{B7}'
            | '\u{2018}'
            | '\u{2019}'
            | '\u{2024}'
            | '\u{2027}'
            | '\u{0300}'..='\u{036F}'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leading_ints() {
        assert_eq!(leading_int("+5"), Some(5));
        assert_eq!(leading_int("-1"), Some(-1));
        assert_eq!(
            leading_int("−3"),
            Some(-3),
            "a typographic minus reads as minus"
        );
        assert_eq!(leading_int(" +2 (12)"), Some(2));
        assert_eq!(leading_int("45 (6d8 + 18)"), Some(45));
        assert_eq!(leading_int("+"), None);
        assert_eq!(leading_int("x5"), None);
        assert_eq!(
            leading_int("99999999999999999999"),
            None,
            "past Int is no number"
        );
    }

    // TabRules.crText's cases from testProficiencyBonusAndXPFromCR, which moved here with it.
    #[test]
    fn cr_text_from_numbers_and_text() {
        assert_eq!(cr_text(Some(&Json::Double(0.25))).as_deref(), Some("1/4"));
        assert_eq!(cr_text(Some(&Json::Double(0.125))).as_deref(), Some("1/8"));
        assert_eq!(cr_text(Some(&Json::Int(5))).as_deref(), Some("5"));
        assert_eq!(
            cr_text(Some(&Json::Str("½".into()))).as_deref(),
            Some("1/2")
        );
        assert_eq!(
            cr_text(Some(&Json::Str("3 (XP 700)".into()))).as_deref(),
            Some("3")
        );
        assert_eq!(
            cr_text(Some(&Json::Str("3.0".into()))).as_deref(),
            Some("3")
        );
        assert_eq!(
            cr_text(Some(&Json::Double(1e300))).as_deref(),
            Some("1e+300")
        );
        assert_eq!(cr_text(Some(&Json::Str("  ".into()))), None);
        assert_eq!(cr_text(Some(&Json::Bool(true))), None);
    }

    #[test]
    fn dice_averages() {
        assert_eq!(dice_average("6d8 + 18"), Some(45));
        assert_eq!(dice_average("7d10 + 21"), Some(59));
        assert_eq!(dice_average("1d10 + 3"), Some(8));
        assert_eq!(dice_average("2d6 − 1"), Some(6));
        assert_eq!(dice_average("d20"), Some(10));
        assert_eq!(dice_average("+5"), Some(15), "a bare bonus is a d20 test");
        assert_eq!(dice_average("2d6 - 1d4"), Some(4));
        assert_eq!(dice_average("1d%"), Some(50));
        assert_eq!(dice_average("5"), None, "a bare number isn't a roll");
        assert_eq!(dice_average("fireball"), None);
        assert_eq!(dice_average("2d"), None);
        assert_eq!(dice_average("1d20 1d6"), None);
        assert_eq!(dice_average("101d6"), None);
        assert_eq!(dice_average(""), None);
    }

    #[test]
    fn conditions_take_their_canonical_spelling() {
        assert_eq!(condition(" prone "), "Prone");
        assert_eq!(condition("exhaustion 2"), "exhaustion 2");
        assert_eq!(CONDITIONS.len(), 15);
    }

    #[test]
    fn capitalized_like_foundation() {
        assert_eq!(capitalized("fly"), "Fly");
        assert_eq!(capitalized("burrowSpeed"), "Burrowspeed");
        assert_eq!(capitalized("climb hover"), "Climb Hover");
        assert_eq!(capitalized("1st"), "1St");
        assert_eq!(capitalized("don't"), "Don't");
    }

    #[test]
    fn signs() {
        assert_eq!(signed(2), "+2");
        assert_eq!(signed(0), "+0");
        assert_eq!(signed(-1), "-1");
        assert_eq!(signed(i64::MIN), i64::MIN.to_string());
    }
}
