//! `decision`: options with pros and cons, the choice, and what the Decision Ledger records.

use super::json;
use crate::rich_blocks::RbError;

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbDecisionOption {
    pub name: String,
    pub chosen: bool,
    pub pros: Vec<String>,
    pub cons: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbDecision {
    pub title: Option<String>,
    pub question: Option<String>,
    pub options: Vec<RbDecisionOption>,
    pub rationale: Option<String>,
    /// 1–99, the Decision Ledger's calibration range.
    pub confidence: Option<i64>,
    /// As the block gave it, when positive; the card caps it.
    pub review_in_days: Option<i64>,
    pub kill_criteria: Option<String>,
    pub path: Option<String>,
    /// The trimmed fence body, so "Save as page only" keeps the block.
    pub raw_source: String,
}

#[uniffi::export]
pub fn parse_rb_decision(source: String) -> Result<RbDecision, RbError> {
    let obj = json::object(&source, "decision")?;
    let raw = json::objects(&obj, &["options"]);
    if raw.is_empty() {
        return Err(RbError::invalid("A decision block needs an options list."));
    }
    let options: Vec<RbDecisionOption> = raw
        .into_iter()
        .filter_map(|option| {
            Some(RbDecisionOption {
                name: json::string(option, &["name", "option", "title"])?,
                chosen: json::bool(option, &["chosen", "selected"]).unwrap_or(false),
                pros: json::strings(option, &["pros"]),
                cons: json::strings(option, &["cons"]),
            })
        })
        .collect();
    if options.len() < 2 {
        return Err(RbError::invalid(
            "A decision block needs at least two named options.",
        ));
    }
    Ok(RbDecision {
        title: super::title(&obj),
        question: json::string(&obj, &["question"]),
        options,
        rationale: json::string(&obj, &["rationale"]),
        confidence: super::confidence(&obj).map(|c| c.clamp(1, 99)),
        review_in_days: json::int(&obj, &["reviewInDays"]).filter(|d| *d > 0),
        kill_criteria: json::string(&obj, &["killCriteria"]),
        path: json::string(&obj, &["path"]),
        raw_source: source.trim().to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(source: &str) -> Result<RbDecision, String> {
        parse_rb_decision(source.to_string()).map_err(|e| e.to_string())
    }

    const EXAMPLE: &str = r#"{"title":"Rich blocks share one transcript segment","question":"How should 23 new block kinds reach the transcript?","options":[{"name":"One .richBlock segment","chosen":true,"pros":["Each platform's switch changes once","New kinds touch three files"],"cons":["One more level of dispatch"]},{"name":"A segment per kind","pros":["Mirrors the older blocks"],"cons":["23 new cases in every exhaustive switch, iOS included"]}],"rationale":"Keeps iOS compiling with a single fallback while the Mac gets native cards.","confidence":80,"reviewInDays":30,"killCriteria":"A kind needs segment-level behavior the shared case can't express."}"#;

    #[test]
    fn parses_playbook_example() {
        let spec = parse(&format!("\n  {EXAMPLE}\n\n")).unwrap();
        assert_eq!(
            spec.title.as_deref(),
            Some("Rich blocks share one transcript segment")
        );
        assert_eq!(spec.options.len(), 2);
        assert!(spec.options[0].chosen);
        assert!(!spec.options[1].chosen);
        assert_eq!(spec.options[0].pros.len(), 2);
        assert_eq!(
            spec.options[1].cons,
            ["23 new cases in every exhaustive switch, iOS included"]
        );
        assert_eq!(spec.confidence, Some(80));
        assert_eq!(spec.review_in_days, Some(30));
        assert_eq!(
            spec.rationale.as_deref(),
            Some("Keeps iOS compiling with a single fallback while the Mac gets native cards.")
        );
        assert!(spec.kill_criteria.unwrap().starts_with("A kind needs"));
        assert_eq!(spec.raw_source, EXAMPLE);
    }

    #[test]
    fn chosen_selection_and_paths() {
        let undecided =
            parse(r#"{"question":"Which?","options":[{"name":"A"},{"name":"B"},{"nope":1}]}"#)
                .unwrap();
        assert_eq!(undecided.options.len(), 2);
        assert!(undecided.options.iter().all(|o| !o.chosen));
        assert_eq!(undecided.question.as_deref(), Some("Which?"));

        let several = parse(r#"{"title":"A/B","options":[{"name":"A"},{"name":"B","chosen":true},{"name":"C","selected":true}],"confidence":100,"path":"Team/ADRs/"}"#).unwrap();
        let chosen: Vec<_> = several.options.iter().map(|o| o.chosen).collect();
        assert_eq!(chosen, [false, true, true]);
        assert_eq!(several.confidence, Some(99));
        assert_eq!(several.review_in_days, None);
        assert_eq!(several.path.as_deref(), Some("Team/ADRs/"));
    }

    #[test]
    fn review_interval_and_confidence() {
        let defaulted = parse(r#"{"title":"T","options":[{"name":"A","chosen":true},{"name":"B"}],"confidence":0,"reviewInDays":0}"#).unwrap();
        assert_eq!(defaulted.confidence, Some(1));
        assert_eq!(defaulted.review_in_days, None);

        let long = parse(r#"{"title":"T","options":[{"name":"A"},{"name":"B"}],"reviewInDays":5000,"confidence":0.42}"#).unwrap();
        // The card caps the interval at the ledger's 3650; the record keeps what was written.
        assert_eq!(long.review_in_days, Some(5000));
        assert_eq!(long.confidence, Some(42));

        let loose = parse(
            r#"{"options":[{"name":"A"},{"name":"B"}],"reviewInDays":" 14 ","confidence":"77.5"}"#,
        )
        .unwrap();
        assert_eq!(loose.review_in_days, Some(14));
        assert_eq!(loose.confidence, Some(78));
        assert_eq!(loose.title, None);
    }

    #[test]
    fn errors() {
        assert_eq!(
            parse(r#"{"question":"q"}"#).unwrap_err(),
            "A decision block needs an options list."
        );
        assert_eq!(
            parse(r#"{"options":[{"name":"Only"}]}"#).unwrap_err(),
            "A decision block needs at least two named options."
        );
    }
}
