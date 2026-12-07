//! `positions`: where each persona stands on a question.

use super::json;
use crate::rich_blocks::RbError;

/// The side a stance falls on, for color and the tally; `Other` keeps the persona's phrase.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RbStanceSide {
    ForSide,
    Against,
    Mixed,
    Neutral,
    Other,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbStance {
    /// What the pill says: the normalized word, or the persona's own phrase.
    pub label: String,
    pub side: RbStanceSide,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbPosition {
    pub who: String,
    pub stance: RbStance,
    pub summary: Option<String>,
    pub confidence: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbPositions {
    pub title: Option<String>,
    pub question: Option<String>,
    pub positions: Vec<RbPosition>,
    pub verdict: Option<String>,
}

#[uniffi::export]
pub fn parse_rb_positions(source: String) -> Result<RbPositions, RbError> {
    let obj = json::object(&source, "positions")?;
    let raw = json::objects(&obj, &["positions"]);
    if raw.is_empty() {
        return Err(RbError::invalid(
            "A positions block needs a positions list.",
        ));
    }
    let positions: Vec<RbPosition> = raw
        .into_iter()
        .filter_map(|entry| {
            let who = json::string(entry, &["who", "name"])?;
            let stance = json::string(entry, &["stance"])?;
            Some(RbPosition {
                who,
                stance: normalize(&stance),
                summary: json::string(entry, &["summary"]),
                confidence: super::confidence(entry),
            })
        })
        .collect();
    if positions.is_empty() {
        return Err(RbError::invalid("Each position needs who and stance."));
    }
    Ok(RbPositions {
        title: super::title(&obj),
        question: json::string(&obj, &["question"]),
        positions,
        verdict: json::string(&obj, &["verdict"]),
    })
}

/// for/support/yes read as "for", against/oppose/no as "against"; mixed and neutral as
/// themselves; any other phrase is kept as written.
fn normalize(raw: &str) -> RbStance {
    let trimmed = raw.trim();
    let (label, side) = match trimmed.to_lowercase().as_str() {
        "for" | "support" | "supports" | "supportive" | "yes" | "pro" | "in favor"
        | "in favour" | "agree" => ("for", RbStanceSide::ForSide),
        "against" | "oppose" | "opposes" | "opposed" | "no" | "con" | "disagree" => {
            ("against", RbStanceSide::Against)
        }
        "mixed" | "split" | "partial" | "partly" => ("mixed", RbStanceSide::Mixed),
        "neutral" | "undecided" | "abstain" | "unsure" => ("neutral", RbStanceSide::Neutral),
        _ => (trimmed, RbStanceSide::Other),
    };
    RbStance {
        label: label.to_string(),
        side,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(source: &str) -> Result<RbPositions, String> {
        parse_rb_positions(source.to_string()).map_err(|e| e.to_string())
    }

    fn stance(label: &str, side: RbStanceSide) -> RbStance {
        RbStance {
            label: label.to_string(),
            side,
        }
    }

    #[test]
    fn parses_playbook_example() {
        let spec = parse(r#"{"title":"Persist block state on the server?","question":"Should interactive cards save their state per message?","positions":[{"who":"Judy","stance":"against","summary":"Not yet: it needs a migration and an API, and in-memory state covers a session.","confidence":70},{"who":"Tech Lead","stance":"for","summary":"Workout ticks lost on restart will annoy people.","confidence":60},{"who":"Iris","stance":"mixed","summary":"Persist only workout and initiative.","confidence":50}],"verdict":"Ship in-memory first; persist workout and initiative next."}"#).unwrap();
        assert_eq!(spec.positions.len(), 3);
        assert_eq!(
            spec.positions[0].stance,
            stance("against", RbStanceSide::Against)
        );
        assert_eq!(spec.positions[1].who, "Tech Lead");
        assert_eq!(
            spec.positions[1].stance,
            stance("for", RbStanceSide::ForSide)
        );
        assert_eq!(
            spec.positions[2].stance,
            stance("mixed", RbStanceSide::Mixed)
        );
        assert_eq!(spec.positions[0].confidence, Some(70));
        assert_eq!(spec.positions[2].confidence, Some(50));
        assert!(
            spec.positions[0]
                .summary
                .as_deref()
                .unwrap()
                .starts_with("Not yet")
        );
        assert_eq!(
            spec.verdict.as_deref(),
            Some("Ship in-memory first; persist workout and initiative next.")
        );
    }

    // From the Swift `testStanceNormalization`.
    #[test]
    fn stance_normalization() {
        assert_eq!(normalize("Support").side, RbStanceSide::ForSide);
        assert_eq!(normalize("yes").label, "for");
        assert_eq!(normalize(" Oppose ").side, RbStanceSide::Against);
        assert_eq!(normalize("no").label, "against");
        assert_eq!(normalize("MIXED").side, RbStanceSide::Mixed);
        assert_eq!(normalize("neutral").side, RbStanceSide::Neutral);
        assert_eq!(normalize("In Favour"), stance("for", RbStanceSide::ForSide));
        assert_eq!(
            normalize("for, with a budget cap"),
            stance("for, with a budget cap", RbStanceSide::Other)
        );
    }

    #[test]
    fn other_phrases_keep_their_case_and_entries_need_who_and_stance() {
        let spec = parse(r#"{"positions":[{"who":"A","stance":"later"},{"who":"B","stance":"no"},{"who":"C","stance":"yes"},{"who":"D","stance":"Later"},{"who":"E"},{"name":"F","stance":"x","confidence":0.5}]}"#).unwrap();
        let labels: Vec<_> = spec
            .positions
            .iter()
            .map(|p| p.stance.label.as_str())
            .collect();
        assert_eq!(labels, ["later", "against", "for", "Later", "x"]);
        assert_eq!(spec.positions[4].who, "F");
        assert_eq!(spec.positions[4].confidence, Some(50));
    }

    #[test]
    fn errors() {
        assert_eq!(
            parse("{}").unwrap_err(),
            "A positions block needs a positions list."
        );
        assert_eq!(
            parse(r#"{"positions":[{"who":"A"}]}"#).unwrap_err(),
            "Each position needs who and stance."
        );
    }
}
