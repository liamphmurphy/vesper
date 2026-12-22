//! Select one example before retrieval adds unrelated context. Session
//! instructions can be cached on resume, so keep this fixed display reference
//! with the individual turn. The stored question stays unchanged.
const GUIDE: &str = include_str!("../../../../../../protocol/composable_replies.md");

/// The generated grammar card, for harnesses whose capabilities say they
/// compose well. Others keep the one-line hint in the rich-replies section.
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

pub fn guide_turn(prompt: &mut String, public: bool) {
    if let Some(mut reference) = example(prompt, public) {
        reference.push_str("\n## Current request\n");
        reference.push_str(prompt);
        *prompt = reference;
    }
}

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
        "no photo",
        "no picture",
        "without photo",
        "without picture",
        "no search",
        "no internet",
        "without web",
        "do not browse",
        "don't browse",
        "confidential",
        "private",
        "no graphic",
        "no visual",
        "no chart",
        "no diagram",
        "no map",
        "no timeline",
        "no ui",
        "without a chart",
        "without graphics",
        "mermaid",
        "source code",
        "pull request",
        "unit test",
        "fix the",
        "implement ",
        "refactor ",
        "debug ",
        "without image",
        "no web",
        "don't search",
        "do not search",
        "offline",
    ]) {
        return None;
    }
    let section = if word(&["timeline", "milestones", "chronology"]) {
        "For timelines"
    } else if word(&["diagram", "flowchart", "flowcharts", "diagrams"]) {
        "For diagrams"
    } else if has(&[
        "on a map",
        "on the map",
        "a map of ",
        "the map of ",
        "map showing",
        "map with ",
    ]) || q.starts_with("map ") && !q.contains(" to ")
    {
        "For maps"
    } else if word(&["chart", "charts", "scatterplot", "histogram"])
        || has(&["draw a graph", "graph the ", "plot a graph"])
    {
        "For general charts"
    } else if word(&["stepper", "toggle", "toggles", "calculator", "sliders"])
        && !word(&["invest", "investing", "investment", "savings"])
    {
        "For adjustable scenarios"
    } else if word(&["invest", "investing", "investment", "savings"])
        || has(&["compound interest", "monthly deposit"])
    {
        "For an interactive estimate"
    } else if public
        && (word(&[
            "weather", "forecast", "rain", "raining", "snow", "snowing", "snowy", "sleet", "icy",
            "storm", "storms",
        ]) || has(&["time for a walk", "temperature in", "road conditions"]))
    {
        "For local weather"
    } else if public
        && (word(&["album", "albums", "discography", "tracklist"])
            || has(&["track list", "record by", "movie poster", "book cover"])
            || (has(&["compare ", " vs "]) && has(&["’s ", "'s "]) && has(&[" and ", " vs "])))
    {
        "For album comparisons"
    } else if public
        && (word(&[
            "itinerary",
            "itineraries",
            "sightseeing",
            "attractions",
            "landmarks",
        ]) || has(&[
            "things to do in ",
            "things to see in ",
            "places to visit in ",
            "places to see in ",
            "what to see in ",
            "what to do in ",
            "where to visit in ",
            "top sights in ",
            "best sights in ",
            "must see in ",
            "weekend trip to ",
            "weekend in ",
            "day trip to ",
            "travel guide to ",
            "travel guide for ",
            "trip itinerary",
        ]))
        && !word(&["generate", "draw", "paint", "edit"])
    {
        "For places and travel"
    } else if public
        && (word(&[
            "photo",
            "photos",
            "photograph",
            "photographs",
            "pictures",
            "picture",
            "illustrated",
            "posters",
        ]) || has(&[
            "with images",
            "show images",
            "side by side",
            "visual comparison",
            "what does it look like",
        ]) || shopping(&word))
        && !word(&["generate", "draw", "paint", "edit"])
    {
        "For illustrated answers"
    } else {
        return None;
    };
    let (_, rest) = GUIDE.split_once(section)?;
    let (before, after) = rest.split_once("```ui")?;
    let (body, _) = after.split_once("```")?;
    Some(format!(
        "## Vesper display reference for this turn only\nFor the requested visual use a single fenced `ui` block and the exact component and attribute names below. Adapt the sample to the current request. Keep prose concise, avoid duplicate tables, respect opt-outs and never invent facts. Skip visuals for code, unrelated topics and simple facts.\n{section}{before}```ui{body}```\n"
    ))
}

/// A request to recommend or buy something physical, which reads better
/// with photos ("what cars would you recommend?"). Software picks don't.
fn shopping(word: &impl Fn(&[&str]) -> bool) -> bool {
    word(&[
        "recommend",
        "recommendation",
        "recommendations",
        "buy",
        "buying",
        "shopping",
    ]) && !word(&[
        "crate",
        "crates",
        "library",
        "libraries",
        "package",
        "packages",
        "framework",
        "frameworks",
        "sdk",
        "api",
        "plugin",
        "plugins",
        "extension",
        "extensions",
        "app",
        "apps",
        "software",
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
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

    #[test]
    fn only_relevant_examples_reach_each_harness() {
        for name in vesper_harness::agentdef::HARNESSES {
            for (q, tag) in [
                ("Weather in Portland oregon", "<Weather"),
                ("Compare two albums", "<Row>"),
                ("Compare three sports cars with photos", "<Image url="),
                ("Show me pictures of the Colosseum", "find_photos"),
                ("Invest $500 a month", "<Slider"),
                ("Build a ticket calculator", "<Toggle"),
                ("Show a timeline of my milestones", "<Timeline"),
                ("Draw a request diagram", "<Diagram"),
                ("Show Portland on a map", "<Map"),
                ("Draw a bar chart", "<Series"),
                (
                    "Plan a 2-day weekend itinerary for Ashland, Oregon",
                    "<Itinerary",
                ),
                (
                    "What are the best things to see in Ashland, Oregon?",
                    "find_photos",
                ),
            ] {
                let mut rules = q.to_owned();
                guide_turn(&mut rules, true);
                assert!(rules.ends_with(q));
                assert_eq!(rules.matches("```ui").count(), 1);
                let files = super::super::build_rules_files(name, &rules);
                assert!(
                    files.iter().any(|file| file.content.contains(tag)),
                    "{name}: {q}"
                );
            }
        }
        assert!(example("Weather in Portland", false).is_none());
        assert!(example("Compare cars with photos", false).is_none());
        assert!(example("Plan a weekend itinerary for Ashland", false).is_none());
        let guide = example("Show me photos of the Alps", true).unwrap();
        assert!(
            guide.contains("native web search")
                && guide.contains("ui_image")
                && guide.contains("grounding-api-redirect")
        );
        let sample = guide
            .split_once("```ui")
            .unwrap()
            .1
            .split_once("```")
            .unwrap()
            .0;
        vesper_proto::composition::parse(sample, false).unwrap();
        let travel = example("Plan a 2-day itinerary for Ashland, Oregon", true).unwrap();
        assert!(travel.contains("find_photos") && travel.contains("<Itinerary"));
        let travel_sample = travel
            .split_once("```ui")
            .unwrap()
            .1
            .split_once("```")
            .unwrap()
            .0;
        vesper_proto::composition::parse(travel_sample, false).unwrap();
        assert!(
            example("Show a timeline", false)
                .unwrap()
                .contains("<Event")
        );
        assert!(example("Just text, no chart", true).is_none());
        assert!(example("Just text. Compare her albums", true).is_none());
        assert!(
            example(
                "Compare Dua Lipa’s Future Nostalgia and Radical Optimism.",
                true
            )
            .unwrap()
            .contains("<Image")
        );
        // Real chats that got no display reference: a drive planned around
        // snow, and a car recommendation that came back without photos.
        let drive = "I plan to drive from Portland OR to Ashland OR today for the holidays, \
            my plan is to leave Portland around 11am so I can hit the Sexton Pass at 3pm to \
            avoid any snow/ice. Is that a good plan for today?";
        assert!(example(drive, true).unwrap().contains("<Weather"));
        let cars = "I have a 2015 Honda Fit and love it. If I wanted to buy a new car (or a \
            used car no older than 5 years old), what cars would you recommend?";
        let guide = example(cars, true).unwrap();
        assert!(guide.contains("For illustrated answers") && guide.contains("find_photos"));
        assert!(example(cars, false).is_none());
        for prompt in [
            "Which crate would you recommend for parsing TOML?",
            "Should I buy this app or use the free plugin?",
            "Let's brainstorm names for the release",
        ] {
            assert!(example(prompt, true).is_none(), "{prompt}");
        }
        for prompt in [
            "Investigate this change",
            "Fix the graph renderer",
            "Map each field to a column",
            "Draw a Mermaid diagram",
            "Implement a chart widget",
            "Show a roadmap of changes",
            "No diagram please",
            "Compare the two pull requests",
            "Take a train in Italy",
            "Fix this function",
            "Compare sports cars, no photos",
            "No web. Show me pictures",
            "Generate a picture of a dragon",
            "Edit my photo",
        ] {
            assert!(example(prompt, true).is_none(), "{prompt}");
        }
    }
}
