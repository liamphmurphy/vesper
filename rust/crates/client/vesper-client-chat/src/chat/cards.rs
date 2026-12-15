//! Interactive transcript card helpers (`ChatCardsLogic.swift`): the message a choices card
//! sends, which option a later message picked, a recommend card's summarize request, and the
//! research plan's report length and tone as the API spells them.

use vesper_client_rich_blocks::cards::{RbChoicesCard, RbResearchPlanLength, RbResearchPlanTone};

/// Characters that would turn a label into Markdown links, code or mentions in a sent message.
const PROMPT_FORBIDDEN: &[char] = &['[', ']', '`', '@', '\n'];

/// Drops [`PROMPT_FORBIDDEN`] characters and trims surrounding spaces and tabs.
fn prompt_safe(label: &str) -> String {
    let cleaned: String = label
        .chars()
        .filter(|c| !PROMPT_FORBIDDEN.contains(c))
        .collect();
    cleaned
        .trim_matches(|c: char| c == '\t' || c.is_whitespace() && !c.is_control())
        .to_string()
}

/// The message a choices card sends when the person picks `label`.
#[uniffi::export]
pub fn cc_chat_choice_prompt(label: String) -> String {
    format!("Going with: {}", prompt_safe(&label))
}

/// The option the person picked, read from the message after the card.
#[uniffi::export]
pub fn cc_chat_choices_chosen_option(
    card: RbChoicesCard,
    next_message_body: Option<String>,
) -> Option<String> {
    let next = next_message_body.filter(|b| !b.is_empty())?;
    card.options
        .into_iter()
        .find(|o| next.ends_with(&cc_chat_choice_prompt(o.label.clone())))
        .map(|o| o.label)
}

/// "Summarize this video: [Title](url)", or the bare URL when the page has no usable title.
#[uniffi::export]
pub fn cc_chat_recommend_summarize_prompt(
    url: String,
    title: Option<String>,
    is_video: bool,
) -> String {
    let name = prompt_safe(title.as_deref().unwrap_or_default());
    let target = if name.is_empty() {
        url
    } else {
        format!("[{name}]({url})")
    };
    let kind = if is_video { "video" } else { "page" };
    format!("Summarize this {kind}: {target}")
}

/// The API's `ResearchReportLength` value for a plan's length.
#[uniffi::export]
pub fn cc_chat_research_plan_length_raw(length: RbResearchPlanLength) -> String {
    match length {
        RbResearchPlanLength::Brief => "brief",
        RbResearchPlanLength::Standard => "standard",
        RbResearchPlanLength::Detailed => "detailed",
        RbResearchPlanLength::InDepth => "in_depth",
    }
    .to_string()
}

/// The API's `ResearchReportTone` value for a plan's tone.
#[uniffi::export]
pub fn cc_chat_research_plan_tone_raw(tone: RbResearchPlanTone) -> String {
    match tone {
        RbResearchPlanTone::Report => "report",
        RbResearchPlanTone::Explainer => "explainer",
        RbResearchPlanTone::Essay => "essay",
        RbResearchPlanTone::Academic => "academic",
        RbResearchPlanTone::News => "news",
    }
    .to_string()
}

/// Longest excerpt (characters) a quote carries into the composer.
const QUOTE_MAX_CHARS: usize = 1500;

/// Formats a message excerpt as a blockquote for the composer, optionally addressed to a persona.
#[uniffi::export]
pub fn cc_chat_quote_for_composer(body: String, mention: Option<String>) -> String {
    let trimmed = body.trim();
    let clipped: String = trimmed.chars().take(QUOTE_MAX_CHARS).collect();
    let quoted = clipped
        .replace("\r\n", "\n")
        .split('\n')
        .map(|line| format!("> {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    match mention.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
        Some(mention) => format!("@{mention} \n\n{quoted}\n\n"),
        None => format!("{quoted}\n\n"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vesper_client_rich_blocks::cards::RbChoicesOption;

    fn card(labels: &[&str]) -> RbChoicesCard {
        RbChoicesCard {
            question: "Which?".into(),
            options: labels
                .iter()
                .map(|l| RbChoicesOption {
                    label: (*l).into(),
                    detail: String::new(),
                })
                .collect(),
        }
    }

    #[test]
    fn choice_prompt_strips_markdown_and_mentions() {
        assert_eq!(
            cc_chat_choice_prompt("  Use [Rust] `@now`\n ".into()),
            "Going with: Use Rust now"
        );
    }

    #[test]
    fn chosen_option_matches_the_sent_prompt_suffix() {
        let c = card(&["Postgres", "SQLite"]);
        assert_eq!(
            cc_chat_choices_chosen_option(c.clone(), Some("ok. Going with: SQLite".into())),
            Some("SQLite".into())
        );
        assert_eq!(
            cc_chat_choices_chosen_option(c.clone(), Some("SQLite".into())),
            None
        );
        assert_eq!(cc_chat_choices_chosen_option(c, None), None);
    }

    #[test]
    fn summarize_prompt_links_a_clean_title() {
        assert_eq!(
            cc_chat_recommend_summarize_prompt(
                "https://a.b".into(),
                Some("A [b] talk".into()),
                true
            ),
            "Summarize this video: [A b talk](https://a.b)"
        );
        assert_eq!(
            cc_chat_recommend_summarize_prompt("https://a.b".into(), Some(" @ ".into()), false),
            "Summarize this page: https://a.b"
        );
    }

    #[test]
    fn research_plan_raw_values_match_the_api() {
        assert_eq!(
            cc_chat_research_plan_length_raw(RbResearchPlanLength::InDepth),
            "in_depth"
        );
        assert_eq!(
            cc_chat_research_plan_tone_raw(RbResearchPlanTone::News),
            "news"
        );
    }

    #[test]
    fn quote_for_composer_blockquotes_each_line() {
        assert_eq!(
            cc_chat_quote_for_composer("  one\r\ntwo\n\n".into(), None),
            "> one\n> two\n\n"
        );
        assert_eq!(
            cc_chat_quote_for_composer("hi".into(), Some(" Judy ".into())),
            "@Judy \n\n> hi\n\n"
        );
        let long = "x".repeat(QUOTE_MAX_CHARS + 10);
        assert_eq!(
            cc_chat_quote_for_composer(long, Some("  ".into())).len(),
            QUOTE_MAX_CHARS + 4
        );
    }
}
