//! `ask`: several questions answered together and sent back as one reply.

use serde_json::Value;

use super::json;
use crate::rich_blocks::RbError;

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbAsk {
    pub title: Option<String>,
    pub fields: Vec<RbAskField>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbAskField {
    pub id: String,
    pub label: String,
    pub kind: RbAskFieldKind,
    pub options: Vec<String>,
    pub default_answer: Option<RbAskAnswer>,
    pub placeholder: Option<String>,
    pub help: Option<String>,
    pub required: bool,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub step: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RbAskFieldKind {
    Single,
    Multi,
    Text,
    Longtext,
    Number,
    Slider,
    Date,
    Toggle,
}

/// A field's default. Single and multi picks are both `Choices`; a date is yyyy-MM-dd.
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum RbAskAnswer {
    Text { value: String },
    Choices { values: Vec<String> },
    Number { value: f64 },
    Date { value: String },
    Toggle { value: bool },
}

#[uniffi::export]
pub fn parse_rb_ask(source: String) -> Result<RbAsk, RbError> {
    let obj = json::object(&source, "ask")?;
    let raws = json::objects(&obj, &["fields", "questions"]);
    if raws.is_empty() {
        return Err(RbError::invalid("An ask block needs a fields list."));
    }
    let mut seen: Vec<String> = Vec::new();
    let mut fields = Vec::new();
    for raw in raws {
        let Some(id) = json::string(raw, &["id", "name"]) else {
            continue;
        };
        if seen.contains(&id) {
            continue;
        }
        // An unknown type is a text field, so a persona's own name for one still asks something.
        let kind = kind(
            &json::string(raw, &["type"])
                .unwrap_or_default()
                .to_lowercase(),
        );
        let options = json::labels(raw, "options");
        if matches!(kind, RbAskFieldKind::Single | RbAskFieldKind::Multi) && options.is_empty() {
            continue;
        }
        seen.push(id.clone());
        let mut field = RbAskField {
            label: json::string(raw, &["label", "question"]).unwrap_or_else(|| id.clone()),
            id,
            kind,
            options,
            default_answer: None,
            placeholder: json::string(raw, &["placeholder"]),
            help: json::string(raw, &["help"]),
            required: json::bool(raw, &["required"]).unwrap_or(false),
            min: json::number(raw, &["min"]),
            max: json::number(raw, &["max"]),
            step: json::number(raw, &["step"]),
        };
        field.default_answer = raw.get("default").and_then(|v| default_answer(v, &field));
        fields.push(field);
    }
    if fields.is_empty() {
        return Err(RbError::invalid(
            "None of this ask block's fields can be shown: each needs an id, a label and a type (single and multi need options).",
        ));
    }
    Ok(RbAsk {
        title: json::string(&obj, &["title"]),
        fields,
    })
}

fn kind(name: &str) -> RbAskFieldKind {
    match name {
        "single" => RbAskFieldKind::Single,
        "multi" => RbAskFieldKind::Multi,
        "longtext" => RbAskFieldKind::Longtext,
        "number" => RbAskFieldKind::Number,
        "slider" => RbAskFieldKind::Slider,
        "date" => RbAskFieldKind::Date,
        "toggle" => RbAskFieldKind::Toggle,
        _ => RbAskFieldKind::Text,
    }
}

/// Swift's `min(a, b)` and `max(a, b)`, whose NaN handling `f64::min`/`max` don't share.
fn swift_min(a: f64, b: f64) -> f64 {
    if b < a { b } else { a }
}

fn swift_max(a: f64, b: f64) -> f64 {
    if b >= a { b } else { a }
}

/// The slider's range as `ChatAskSpec.Field.sliderRange` computes it: the block's bounds, else
/// 0–100, and never empty.
fn slider_range(field: &RbAskField) -> (f64, f64) {
    let lo = field.min.unwrap_or(0.0);
    let hi = field.max.unwrap_or_else(|| swift_max(lo + 1.0, 100.0));
    if hi > lo { (lo, hi) } else { (lo, lo + 1.0) }
}

/// Case-insensitive equality closer to Foundation's `caseInsensitiveCompare` than a plain
/// lowercase: folding through uppercase first makes "ß" match "SS".
fn fold(s: &str) -> String {
    s.to_uppercase().to_lowercase()
}

/// A field's `default`, kept only when it fits the field's type and options.
fn default_answer(value: &Value, field: &RbAskField) -> Option<RbAskAnswer> {
    let option = |v: &Value| -> Option<String> {
        let s = fold(&json::value_text(v)?);
        field.options.iter().find(|o| fold(o) == s).cloned()
    };
    match field.kind {
        RbAskFieldKind::Single => option(value).map(|o| RbAskAnswer::Choices { values: vec![o] }),
        RbAskFieldKind::Multi => {
            let picks: Vec<String> = match value {
                Value::Array(arr) => arr.iter().filter_map(option).collect(),
                _ => option(value).into_iter().collect(),
            };
            if picks.is_empty() {
                return None;
            }
            // In the options' order, however the default lists them.
            let values = field
                .options
                .iter()
                .filter(|o| picks.contains(o))
                .cloned()
                .collect();
            Some(RbAskAnswer::Choices { values })
        }
        RbAskFieldKind::Text | RbAskFieldKind::Longtext => {
            json::value_text(value).map(|value| RbAskAnswer::Text { value })
        }
        RbAskFieldKind::Number => {
            json::value_number(value).map(|value| RbAskAnswer::Number { value })
        }
        RbAskFieldKind::Slider => {
            let n = json::value_number(value)?;
            let (lo, hi) = slider_range(field);
            Some(RbAskAnswer::Number {
                value: swift_min(hi, swift_max(lo, n)),
            })
        }
        RbAskFieldKind::Date => {
            let s = json::trimmed_string(value)?;
            json::is_day(&s).then_some(RbAskAnswer::Date { value: s })
        }
        RbAskFieldKind::Toggle => {
            if let Some(b) = value.as_bool() {
                return Some(RbAskAnswer::Toggle { value: b });
            }
            match json::trimmed_string(value)?.to_lowercase().as_str() {
                "yes" | "true" | "on" => Some(RbAskAnswer::Toggle { value: true }),
                "no" | "false" | "off" => Some(RbAskAnswer::Toggle { value: false }),
                _ => None,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = r#"{"title":"Before I scaffold it","fields":[{"id":"platforms","label":"Platforms","type":"multi","options":["macOS","iOS","Web"],"default":["macOS"]},{"id":"persist","label":"Save state on the server?","type":"single","options":["Yes","Not yet"],"required":true},{"id":"budget","label":"Agent budget (minutes)","type":"slider","min":10,"max":120,"step":10,"default":40},{"id":"due","label":"Needed by","type":"date"},{"id":"notes","label":"Anything else?","type":"longtext","placeholder":"Optional"}]}"#;

    fn ask(code: &str) -> RbAsk {
        parse_rb_ask(code.into()).unwrap()
    }

    fn error(code: &str) -> String {
        parse_rb_ask(code.into()).unwrap_err().to_string()
    }

    #[test]
    fn parses_the_playbook_example() {
        let spec = ask(EXAMPLE);
        assert_eq!(spec.title.as_deref(), Some("Before I scaffold it"));
        let ids: Vec<_> = spec.fields.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(ids, ["platforms", "persist", "budget", "due", "notes"]);
        let kinds: Vec<_> = spec.fields.iter().map(|f| f.kind).collect();
        use RbAskFieldKind::*;
        assert_eq!(kinds, [Multi, Single, Slider, Date, Longtext]);
        assert_eq!(
            spec.fields[0].default_answer,
            Some(RbAskAnswer::Choices {
                values: vec!["macOS".into()]
            })
        );
        assert!(spec.fields[1].required);
        assert_eq!(slider_range(&spec.fields[2]), (10.0, 120.0));
        assert_eq!(spec.fields[2].step, Some(10.0));
        assert_eq!(
            spec.fields[2].default_answer,
            Some(RbAskAnswer::Number { value: 40.0 })
        );
        assert_eq!(spec.fields[4].placeholder.as_deref(), Some("Optional"));
        assert_eq!(spec.fields[0].options, ["macOS", "iOS", "Web"]);
    }

    #[test]
    fn keeps_date_toggle_and_number_defaults() {
        let spec = ask(
            r#"{"fields":[{"id":"d","label":"When","type":"date","default":"2026-12-24"},{"id":"t","label":"Remote","type":"toggle","default":true},{"id":"n","label":"Seats","type":"number","min":1,"max":10}]}"#,
        );
        assert_eq!(
            spec.fields[0].default_answer,
            Some(RbAskAnswer::Date {
                value: "2026-12-24".into()
            })
        );
        assert_eq!(
            spec.fields[1].default_answer,
            Some(RbAskAnswer::Toggle { value: true })
        );
        assert_eq!(spec.fields[2].kind, RbAskFieldKind::Number);
        assert_eq!(spec.fields[2].min, Some(1.0));
        assert_eq!(spec.fields[2].max, Some(10.0));
        assert_eq!(spec.fields[2].default_answer, None);
    }

    #[test]
    fn treats_unknown_types_as_text_and_drops_unusable_fields() {
        let spec = ask(
            r#"{"fields":[{"id":"a","label":"A","type":"colour"},{"id":"b","label":"B","type":"single"},{"id":"a","label":"Again","type":"text"},{"label":"No id","type":"text"}]}"#,
        );
        assert_eq!(spec.fields.len(), 1);
        assert_eq!(spec.fields[0].id, "a");
        assert_eq!(spec.fields[0].kind, RbAskFieldKind::Text);

        assert_eq!(
            error(r#"{"title":"x"}"#),
            "An ask block needs a fields list."
        );
        assert!(
            parse_rb_ask(r#"{"fields":[{"id":"b","label":"B","type":"multi"}]}"#.into()).is_err()
        );
    }

    #[test]
    fn drops_duplicate_options_and_matches_defaults_loosely() {
        let spec = ask(
            r#"{"fields":[{"id":"pick","label":"Pick","type":"single","options":["A","A","B"],"default":"a"},{"id":"m","type":"multi","options":["x",{"label":"y"},2],"default":["2","Y","nope"]},{"id":"s","type":"slider","min":5,"default":"500"},{"id":"t","type":"toggle","default":" Off "},{"id":"d","type":"date","default":"2026-02-30"}]}"#,
        );
        assert_eq!(spec.fields[0].options, ["A", "B"]);
        assert_eq!(
            spec.fields[0].default_answer,
            Some(RbAskAnswer::Choices {
                values: vec!["A".into()]
            })
        );
        assert_eq!(
            spec.fields[1].label, "m",
            "the id stands in for a missing label"
        );
        assert_eq!(
            spec.fields[1].default_answer,
            Some(RbAskAnswer::Choices {
                values: vec!["y".into(), "2".into()]
            })
        );
        assert_eq!(
            spec.fields[2].default_answer,
            Some(RbAskAnswer::Number { value: 100.0 }),
            "clamped to the default range's top"
        );
        assert_eq!(
            spec.fields[3].default_answer,
            Some(RbAskAnswer::Toggle { value: false })
        );
        assert_eq!(spec.fields[4].default_answer, None);
    }

    #[test]
    fn reports_bad_json() {
        assert_eq!(error("  \n"), "This ask block is empty.");
        assert_eq!(error("{"), "This ask block isn't valid JSON.");
        assert_eq!(error("[1]"), "A ask block must be a JSON object.");
    }
}
