//! Select one example before retrieval adds unrelated context. The same
//! instructions reach file-based and system-prompt harnesses, including
//! models without a skill reader. Never interpolate the person's text.
const GUIDE: &str = include_str!("../../../../../../protocol/composable_replies.md");

/// The live evaluation uses exactly the same fixed playbook as chat turns.
pub fn example(prompt: &str, public: bool) -> Option<String> {
    if prompt.len() > 1600 || prompt.contains("```") {
        return None;
    }
    let q = prompt.to_lowercase().replace('-', " ");
    let has = |words: &[&str]| words.iter().any(|w| q.contains(w));
    let word = |words: &[&str]| {
        q.split(|c: char| !c.is_alphanumeric())
            .any(|w| words.contains(&w))
    };
    if has(&[
        "text only",
        "plain text",
        "just text",
        "no image",
        "no graphic",
        "no visual",
        "no chart",
        "without image",
        "no web",
        "don't search",
        "do not search",
        "offline",
    ]) {
        return None;
    }
    let section = if word(&["invest", "investing", "investment", "savings"])
        || has(&["compound interest", "monthly deposit"])
    {
        "For an interactive estimate"
    } else if public
        && (word(&["weather", "forecast", "rain", "raining"])
            || has(&["time for a walk", "temperature in"]))
    {
        "For local weather"
    } else if public
        && (word(&["album", "albums", "discography", "tracklist"])
            || has(&["track list", "record by", "movie poster", "book cover"])
            || (has(&["compare ", " vs "]) && has(&["’s ", "'s "]) && has(&[" and ", " vs "])))
    {
        "For album comparisons"
    } else {
        return None;
    };
    let (_, rest) = GUIDE.split_once(section)?;
    let (before, after) = rest.split_once("```ui")?;
    let (body, _) = after.split_once("```")?;
    Some(format!(
        "\n\n## Native reply example\nWhen relevant to this specific request, include one fenced `ui` block using only supported components. Adapt this example to the question. Keep prose concise, avoid duplicate tables, obey opt-outs and never invent facts. Skip it for code, unrelated topics or simple facts.\n{section}{before}```ui{body}```\n"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_relevant_examples_reach_each_harness() {
        for name in vesper_harness::agentdef::HARNESSES {
            for (q, tag) in [
                ("Weather in Portland oregon", "<Weather"),
                ("Compare two albums", "<Row>"),
                ("Invest $500 a month", "<Slider"),
            ] {
                let rules = example(q, true).unwrap();
                let files = super::super::build_rules_files(name, &rules);
                assert!(
                    files.iter().any(|file| file.content.contains(tag)),
                    "{name}: {q}"
                );
            }
        }
        assert!(example("Weather in Portland", false).is_none());
        assert!(example("Just text. Compare her albums", true).is_none());
        assert!(
            example(
                "Compare Dua Lipa’s Future Nostalgia and Radical Optimism.",
                true
            )
            .unwrap()
            .contains("<Image")
        );
        for prompt in [
            "Investigate this change",
            "Compare the two pull requests",
            "Take a train in Italy",
            "Fix this function",
        ] {
            assert!(example(prompt, true).is_none(), "{prompt}");
        }
    }
}
