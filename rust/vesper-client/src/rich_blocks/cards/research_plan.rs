//! `research-plan`: structured deep-research plan card (`ChatResearchPlanCard` in
//! `ChatCardsLogic.swift`).

use super::fence::{strip_bullet_prefix, trim_whitespaces, trim_ws_nl};

const MAX_QUESTIONS: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbResearchPlanQuestion {
    pub label: String,
    pub question: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RbResearchPlanLength {
    Brief,
    Standard,
    Detailed,
    InDepth,
}

impl RbResearchPlanLength {
    fn parse(raw: &str) -> Option<Self> {
        let norm = trim_ws_nl(raw).to_lowercase().replace(['-', ' '], "_");
        match norm.as_str() {
            "brief" => Some(Self::Brief),
            "standard" => Some(Self::Standard),
            "detailed" => Some(Self::Detailed),
            "in_depth" => Some(Self::InDepth),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RbResearchPlanTone {
    Report,
    Explainer,
    Essay,
    Academic,
    News,
}

impl RbResearchPlanTone {
    fn parse(raw: &str) -> Option<Self> {
        let norm = trim_ws_nl(raw).to_lowercase();
        match norm.as_str() {
            "report" => Some(Self::Report),
            "explainer" => Some(Self::Explainer),
            "essay" => Some(Self::Essay),
            "academic" => Some(Self::Academic),
            "news" | "news article" => Some(Self::News),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbResearchPlanCard {
    pub title: String,
    pub questions: Vec<RbResearchPlanQuestion>,
    pub length: Option<RbResearchPlanLength>,
    pub tone: Option<RbResearchPlanTone>,
}

#[uniffi::export]
pub fn parse_rb_research_plan(source: String) -> Option<RbResearchPlanCard> {
    let mut title = String::new();
    let mut length: Option<RbResearchPlanLength> = None;
    let mut tone: Option<RbResearchPlanTone> = None;
    let mut questions: Vec<RbResearchPlanQuestion> = Vec::new();

    for line in source.split('\n') {
        let trimmed = trim_ws_nl(line);
        if !title.is_empty()
            && let Some((raw_key, raw_val)) = trimmed.split_once(':')
        {
            let key = trim_whitespaces(raw_key).to_lowercase();
            let val = trim_whitespaces(raw_val);
            if key == "length" && !val.is_empty() {
                length = RbResearchPlanLength::parse(val).or(length);
                continue;
            }
            if key == "tone" && !val.is_empty() {
                tone = RbResearchPlanTone::parse(val).or(tone);
                continue;
            }
        }
        if let Some(bullet) = strip_bullet_prefix(line) {
            let (raw_label, raw_rest) = match bullet.split_once('|') {
                Some((l, r)) => (l, r),
                None => (bullet, ""),
            };
            let label = trim_whitespaces(raw_label);
            let rest = trim_whitespaces(raw_rest);
            if !label.is_empty() {
                if !rest.is_empty() {
                    questions.push(RbResearchPlanQuestion {
                        label: label.to_string(),
                        question: rest.to_string(),
                    });
                } else {
                    let short_label: String = label.chars().take(40).collect();
                    questions.push(RbResearchPlanQuestion {
                        label: short_label,
                        question: label.to_string(),
                    });
                }
            }
        } else if !trimmed.is_empty() && title.is_empty() {
            title = trimmed.to_string();
        }
    }

    if title.is_empty() || questions.is_empty() || questions.len() > MAX_QUESTIONS {
        return None;
    }

    Some(RbResearchPlanCard {
        title,
        questions,
        length,
        tone,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plan_with_metadata_and_questions() {
        let card = parse_rb_research_plan(
            "Local LLM Benchmarks\nlength: in-depth\ntone: news article\n- Throughput | Tokens per second on M5 Pro\n- Memory | Peak RSS under 4-bit quant"
                .into(),
        )
        .unwrap();
        assert_eq!(card.title, "Local LLM Benchmarks");
        assert_eq!(card.length, Some(RbResearchPlanLength::InDepth));
        assert_eq!(card.tone, Some(RbResearchPlanTone::News));
        assert_eq!(card.questions.len(), 2);
        assert_eq!(card.questions[0].label, "Throughput");
        assert_eq!(card.questions[0].question, "Tokens per second on M5 Pro");
    }

    #[test]
    fn truncates_unlabeled_question_at_40_chars() {
        let long_q = "How does speculative decoding perform across varying draft model sizes?";
        let card = parse_rb_research_plan(format!("Title\n- {long_q}")).unwrap();
        assert_eq!(card.questions[0].label.chars().count(), 40);
        assert_eq!(card.questions[0].question, long_q);
    }

    #[test]
    fn invalid_length_or_tone_preserves_prior_value() {
        let card = parse_rb_research_plan(
            "Title\nlength: brief\nlength: unknown\ntone: essay\ntone: bogus\n- Q1 | What?".into(),
        )
        .unwrap();
        assert_eq!(card.length, Some(RbResearchPlanLength::Brief));
        assert_eq!(card.tone, Some(RbResearchPlanTone::Essay));
    }

    #[test]
    fn rejects_missing_title_or_out_of_range_questions() {
        assert!(parse_rb_research_plan("- Q1 | No title".into()).is_none());
        assert!(parse_rb_research_plan("Title only".into()).is_none());
        let six = format!(
            "Title\n{}",
            (1..=6)
                .map(|i| format!("- Q{i} | Question {i}"))
                .collect::<Vec<_>>()
                .join("\n")
        );
        assert!(parse_rb_research_plan(six).is_none());
    }
}
