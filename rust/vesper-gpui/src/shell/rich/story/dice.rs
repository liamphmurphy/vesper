use ring::rand::{SecureRandom, SystemRandom};
use std::ops::Range;

pub(super) fn die(sides: u32) -> Option<i64> {
    let random = SystemRandom::new();
    // Rejection sampling keeps every face equally likely.
    let threshold = sides.wrapping_neg() % sides;
    loop {
        let mut bytes = [0; 4];
        random.fill(&mut bytes).ok()?;
        let sample = u32::from_ne_bytes(bytes);
        if sample >= threshold {
            return Some(i64::from(sample % sides + 1));
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Dice {
    count: u8,
    sides: u32,
    modifier: i64,
}

impl Dice {
    pub(super) fn check(modifier: i64) -> Self {
        Self {
            count: 1,
            sides: 20,
            modifier,
        }
    }

    pub(super) fn label(&self) -> String {
        let count = if self.count == 1 && self.sides == 20 {
            String::new()
        } else {
            self.count.to_string()
        };
        let suffix = match self.modifier.signum() {
            -1 => format!(" − {}", self.modifier.unsigned_abs()),
            1 => format!(" + {}", self.modifier),
            _ => String::new(),
        };
        format!("{count}d{}{suffix}", self.sides)
    }

    pub(super) fn result(&self) -> Option<String> {
        self.result_with(die)
    }

    fn result_with(&self, mut roll: impl FnMut(u32) -> Option<i64>) -> Option<String> {
        let mut total = 0;
        for _ in 0..self.count {
            total += roll(self.sides)?;
        }
        Some(format!(
            "{total} {} {} = {}",
            if self.modifier < 0 { "−" } else { "+" },
            self.modifier.unsigned_abs(),
            total + self.modifier,
        ))
    }
}

/// Find ordinary damage expressions such as "2d6 + 3" and attack bonuses such as "+5 to hit".
pub(super) fn rolls(text: &str) -> Vec<(Range<usize>, Dice)> {
    // Keep the client's existing dependency surface. The scanner only needs ASCII digits and
    // literal attack suffixes, and keeps indices in the original text for inline rendering.
    let mut rolls = Vec::new();
    let mut i = 0;
    while i < text.len() {
        let ch = text[i..].chars().next().expect("character boundary");
        let boundary = text[..i]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric() && c != '_');
        if boundary && let Some((end, dice)) = expression(text, i) {
            rolls.push((i..end, dice));
            i = end;
        } else {
            i += ch.len_utf8();
        }
    }
    rolls
}

fn expression(text: &str, start: usize) -> Option<(usize, Dice)> {
    fn digits(text: &str, from: usize) -> usize {
        from + text[from..].bytes().take_while(u8::is_ascii_digit).count()
    }
    fn spaces(text: &str, from: usize) -> usize {
        text.len() - text[from..].trim_start_matches([' ', '\t']).len()
    }
    fn sign(text: &str, at: usize) -> Option<(i64, usize)> {
        match text[at..].chars().next()? {
            '+' => Some((1, at + 1)),
            '-' => Some((-1, at + 1)),
            '−' | '–' => Some((-1, at + 3)),
            _ => None,
        }
    }
    if let Some((polarity, number)) = sign(text, start) {
        let number = spaces(text, number);
        let end = digits(text, number);
        let bonus = text[number..end].parse::<i64>().ok()?;
        let suffix = text.get(end..)?;
        let prefix = text[..start].trim_end().trim_end_matches(['*', '_']);
        let attack = "attack roll:";
        let is_attack = prefix
            .get(prefix.len().saturating_sub(attack.len())..)
            .is_some_and(|s| s.eq_ignore_ascii_case(attack))
            && suffix.chars().next().is_none_or(|c| !c.is_alphanumeric());
        if bonus <= 999
            && (is_attack
                || [" to hit", " to attack"].iter().any(|s| {
                    suffix
                        .get(..s.len())
                        .is_some_and(|t| t.eq_ignore_ascii_case(s))
                        && suffix
                            .get(s.len()..)
                            .and_then(|t| t.chars().next())
                            .is_none_or(|c| !c.is_alphanumeric())
                }))
        {
            return Some((end, Dice::check(polarity * bonus)));
        }
        return None;
    }
    let split = digits(text, start);
    if !matches!(text.as_bytes().get(split), Some(b'd' | b'D')) {
        return None;
    }
    let count = if start == split {
        1
    } else {
        text[start..split].parse::<u8>().ok()?
    };
    let end = digits(text, split + 1);
    let sides = text[split + 1..end].parse::<u32>().ok()?;
    if !(1..=100).contains(&count) || !(2..=1_000).contains(&sides) {
        return None;
    }

    let (mut end, mut modifier) = (end, 0);
    if let Some((polarity, after)) = sign(text, spaces(text, end)) {
        let number = spaces(text, after);
        let number_end = digits(text, number);
        if let Ok(value) = text[number..number_end].parse::<i64>() {
            if value > 999 {
                return None;
            }
            modifier = polarity * value;
            end = number_end;
        }
    }
    if text[end..]
        .chars()
        .next()
        .is_some_and(|c| c.is_alphanumeric() || c == '_')
    {
        return None;
    }
    Some((
        end,
        Dice {
            count,
            sides,
            modifier,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_rolls_use_source_ranges_and_signed_totals() {
        let text = "Clapper — +5 to hit. Hit 7 (1d8 − 3) bludgeoning.";
        let found = rolls(text);
        assert_eq!(
            found
                .iter()
                .map(|(r, _)| &text[r.clone()])
                .collect::<Vec<_>>(),
            ["+5", "1d8 − 3"]
        );
        assert_eq!(found[0].1.label(), "d20 + 5");
        assert_eq!(
            found[1].1.result_with(|sides| Some(i64::from(sides))),
            Some("8 − 3 = 5".into())
        );
    }

    #[test]
    fn attack_rolls_follow_the_2024_statblock_format() {
        let text = "*Melee Attack Roll:* +5, reach 5 ft. *Hit:* 7 (1d8 + 3) Necrotic.";
        let dice = rolls(text);
        assert_eq!(dice.len(), 2);
        assert_eq!(dice[0].1.label(), "d20 + 5");
        assert_eq!(&text[dice[0].0.clone()], "+5");
        assert!(rolls("Damage Roll: +3 radiant").is_empty());
    }

    #[test]
    fn ignores_non_rolls_and_caps_untrusted_dice() {
        assert!(rolls("AC 14, DC 15, add +3 damage, x2d6, 255d6, 3d0, 2d6bad").is_empty());
        let text = "(2D6 + 4) fire";
        assert_eq!(
            rolls(text)[0].1.result_with(|_| Some(4)),
            Some("8 + 4 = 12".into())
        );
    }
}
