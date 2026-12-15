//! What the decision, positions and annotate cards derive from a parsed block, and their
//! plain-markdown fallbacks.

use super::annotate::RbAnnotate;
use super::decision::{RbDecision, RbDecisionOption};
use super::positions::{RbPosition, RbPositions, RbStanceSide};
use crate::numbers::whole;

// MARK: - decision

#[uniffi::export]
impl RbDecision {
    /// The chosen option: the first marked chosen, None when the block is undecided.
    pub fn chosen_index(&self) -> Option<i64> {
        self.options.iter().position(|o| o.chosen).map(|i| i as i64)
    }

    pub fn chosen_option(&self) -> Option<RbDecisionOption> {
        self.options.iter().find(|o| o.chosen).cloned()
    }

    /// The record's name: its title, else its question, else the chosen option.
    pub fn record_title(&self) -> String {
        self.title
            .clone()
            .or_else(|| self.question.clone())
            .or_else(|| self.chosen_option().map(|o| format!("Chose {}", o.name)))
            .unwrap_or_else(|| "Decision".into())
    }

    /// The review interval the card, the page and the ledger all use: `review_in_days`, 90 by
    /// default as the ledger does, capped at the ledger's 3650.
    pub fn review_days(&self) -> i64 {
        self.review_in_days.unwrap_or(90).clamp(1, 3650)
    }

    /// "Review in 30 days", "Review tomorrow".
    pub fn review_label(&self) -> String {
        match self.review_days() {
            1 => "Review tomorrow".into(),
            days => format!("Review in {days} days"),
        }
    }
}

impl RbDecision {
    pub fn markdown_fallback(&self) -> String {
        let mut lines: Vec<String> = Vec::new();
        if let Some(title) = &self.title {
            lines.extend([format!("**{title}**"), String::new()]);
        }
        if let Some(question) = &self.question {
            lines.extend([format!("_{question}_"), String::new()]);
        }
        let chosen = self.chosen_index();
        for (i, option) in self.options.iter().enumerate() {
            let mark = if chosen == Some(i as i64) {
                " — chosen"
            } else {
                ""
            };
            lines.push(format!("- **{}**{mark}", option.name));
            lines.extend(option.pros.iter().map(|p| format!("  - + {p}")));
            lines.extend(option.cons.iter().map(|c| format!("  - − {c}")));
        }
        let decision = self
            .chosen_option()
            .map(|o| o.name)
            .unwrap_or_else(|| "Undecided".into());
        lines.extend([String::new(), format!("**Decision:** {decision}")]);
        if let Some(rationale) = &self.rationale {
            lines.extend([String::new(), format!("**Rationale:** {rationale}")]);
        }
        if let Some(confidence) = self.confidence {
            lines.extend([String::new(), format!("**Confidence:** {confidence}%")]);
        }
        lines.extend([String::new(), format!("**{}.**", self.review_label())]);
        if let Some(kill) = &self.kill_criteria {
            lines.extend([String::new(), format!("**Kill criteria:** {kill}")]);
        }
        lines.join("\n")
    }
}

// MARK: - positions

/// One segment of the positions card's tally strip.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbPositionsTally {
    pub label: String,
    pub side: RbStanceSide,
    pub count: i64,
}

#[uniffi::export]
impl RbPosition {
    /// Up to two initials for the avatar circle ("Tech Lead" → "TL").
    pub fn initials(&self) -> String {
        self.who
            .split(|c: char| c.is_whitespace() || c == '-' || c == '_')
            .filter(|w| !w.is_empty())
            .take(2)
            .filter_map(|w| w.chars().next())
            .collect::<String>()
            .to_uppercase()
    }
}

#[uniffi::export]
impl RbPositions {
    /// Counts per stance: for, against, mixed, neutral, then other phrases in the order they
    /// appear.
    pub fn tally(&self) -> Vec<RbPositionsTally> {
        let mut result: Vec<RbPositionsTally> = Vec::new();
        for position in &self.positions {
            let key = position.stance.label.to_lowercase();
            match result
                .iter_mut()
                .find(|t| t.side == position.stance.side && t.label.to_lowercase() == key)
            {
                Some(entry) => entry.count += 1,
                None => result.push(RbPositionsTally {
                    label: position.stance.label.clone(),
                    side: position.stance.side,
                    count: 1,
                }),
            }
        }
        // A stable sort keeps first-appearance order within a side.
        result.sort_by_key(|t| t.side as u8);
        result
    }

    /// "for 1 · against 1 · mixed 1".
    pub fn tally_text(&self) -> String {
        self.tally()
            .iter()
            .map(|t| format!("{} {}", t.label, t.count))
            .collect::<Vec<_>>()
            .join(" · ")
    }
}

impl RbPositions {
    pub fn markdown_fallback(&self) -> String {
        let mut lines: Vec<String> = Vec::new();
        if let Some(title) = &self.title {
            lines.extend([format!("**{title}**"), String::new()]);
        }
        if let Some(question) = &self.question {
            lines.extend([format!("_{question}_"), String::new()]);
        }
        for position in &self.positions {
            let mut line = format!("- **{}** — {}", position.who, position.stance.label);
            if let Some(confidence) = position.confidence {
                line += &format!(" ({confidence}%)");
            }
            if let Some(summary) = &position.summary {
                line += &format!(": {summary}");
            }
            lines.push(line);
        }
        if let Some(verdict) = &self.verdict {
            lines.extend([String::new(), format!("**Verdict:** {verdict}")]);
        }
        lines.join("\n")
    }
}

// MARK: - annotate

impl RbAnnotate {
    pub fn markdown_fallback(&self) -> String {
        let mut lines: Vec<String> = Vec::new();
        if let Some(title) = &self.title {
            lines.extend([format!("**{title}**"), String::new()]);
        }
        lines.extend([format!("Image: `{}`", self.image), String::new()]);
        for (i, mark) in self.marks.iter().enumerate() {
            let position = format!("at {}%, {}%", whole(mark.x * 100.0), whole(mark.y * 100.0));
            let tag = mark
                .label
                .as_ref()
                .map(|l| format!("**{l}** "))
                .unwrap_or_default();
            lines.push(format!("{}. {tag}{} _({position})_", i + 1, mark.note));
        }
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::super::{parse_rb_annotate, parse_rb_decision, parse_rb_positions};

    #[test]
    fn decision_derives_its_record_and_fallback() {
        let spec = parse_rb_decision(
            r#"{"question":"Which DB?","options":[{"name":"SQLite","cons":["one writer"]},{"name":"Postgres","chosen":true,"pros":["scales"]}],"rationale":"Load","confidence":70,"reviewInDays":1}"#
                .into(),
        )
        .unwrap();
        assert_eq!(spec.chosen_index(), Some(1));
        assert_eq!(spec.record_title(), "Which DB?");
        assert_eq!(spec.review_label(), "Review tomorrow");
        assert_eq!(
            spec.markdown_fallback(),
            "_Which DB?_\n\n- **SQLite**\n  - − one writer\n- **Postgres** — chosen\n  - + scales\n\n**Decision:** Postgres\n\n**Rationale:** Load\n\n**Confidence:** 70%\n\n**Review tomorrow.**"
        );
        let undecided =
            parse_rb_decision(r#"{"options":[{"name":"A"},{"name":"B"}]}"#.into()).unwrap();
        assert_eq!(undecided.record_title(), "Decision");
        assert_eq!(undecided.review_days(), 90);
    }

    #[test]
    fn positions_tally_by_side_then_appearance() {
        let spec = parse_rb_positions(
            r#"{"title":"Ship it?","positions":[{"who":"Tech Lead","stance":"against","confidence":60},{"who":"pm-julia","stance":"for","summary":"Users want it"},{"who":"QA","stance":"For"}],"verdict":"Ship Friday"}"#
                .into(),
        )
        .unwrap();
        assert_eq!(spec.positions[0].initials(), "TL");
        assert_eq!(spec.positions[1].initials(), "PJ");
        assert_eq!(spec.tally_text(), "for 2 · against 1");
        assert_eq!(
            spec.markdown_fallback(),
            "**Ship it?**\n\n- **Tech Lead** — against (60%)\n- **pm-julia** — for: Users want it\n- **QA** — for\n\n**Verdict:** Ship Friday"
        );
    }

    #[test]
    fn annotate_lists_marks_with_their_positions() {
        let spec = parse_rb_annotate(
            r#"{"image":"img1","marks":[{"x":0.125,"y":0.5,"note":"Here"},{"x":0.9,"y":0.1,"label":"!","note":"There"}]}"#
                .into(),
        )
        .unwrap();
        assert_eq!(
            spec.markdown_fallback(),
            "Image: `img1`\n\n1. Here _(at 13%, 50%)_\n2. **!** There _(at 90%, 10%)_"
        );
    }
}
