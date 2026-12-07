//! `gauge`: progress toward targets, going up or coming down.

use super::json;
use crate::rich_blocks::RbError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum RbGaugeFormat {
    Number,
    Percent,
    Currency,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbGaugeItem {
    pub label: String,
    pub value: f64,
    pub target: f64,
    pub start: Option<f64>,
    pub lower_is_better: bool,
    pub unit: Option<String>,
    pub format: RbGaugeFormat,
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbGauge {
    pub title: Option<String>,
    pub items: Vec<RbGaugeItem>,
}

#[uniffi::export]
pub fn parse_rb_gauge(source: String) -> Result<RbGauge, RbError> {
    let obj = json::object(&source, "gauge")?;
    let raw = json::objects(&obj, &["items"]);
    if raw.is_empty() {
        return Err(RbError::invalid("A gauge block needs an items list."));
    }
    let items: Vec<RbGaugeItem> = raw
        .into_iter()
        .filter_map(|entry| {
            let label = json::string(entry, &["label", "name"])?;
            let value = json::number(entry, &["value", "current"])?;
            let target = json::number(entry, &["target", "goal"])?;
            let start = json::number(entry, &["start", "baseline"]);
            let format = json::string(entry, &["format"]).and_then(|f| format(&f));
            Some(RbGaugeItem {
                label,
                value,
                target,
                start,
                // A start above the target means the goal is to come down, even unstated.
                lower_is_better: json::bool(entry, &["lowerIsBetter"])
                    .unwrap_or_else(|| start.is_some_and(|s| s > target)),
                unit: json::string(entry, &["unit"]),
                format: format.unwrap_or(RbGaugeFormat::Number),
                note: json::string(entry, &["note"]),
            })
        })
        .collect();
    if items.is_empty() {
        return Err(RbError::invalid(
            "Each gauge item needs a label, a value and a target.",
        ));
    }
    Ok(RbGauge {
        title: super::title(&obj),
        items,
    })
}

fn format(raw: &str) -> Option<RbGaugeFormat> {
    match raw.to_lowercase().as_str() {
        "number" => Some(RbGaugeFormat::Number),
        "percent" => Some(RbGaugeFormat::Percent),
        "currency" => Some(RbGaugeFormat::Currency),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(source: &str) -> Result<RbGauge, String> {
        parse_rb_gauge(source.to_string()).map_err(|e| e.to_string())
    }

    #[test]
    fn parses_playbook_example() {
        let spec = parse(r#"{"title":"Goals","items":[{"label":"Emergency fund","value":18500,"target":24000,"format":"currency","unit":"USD"},{"label":"Body fat","value":18.5,"target":15,"start":22,"lowerIsBetter":true,"unit":"%"},{"label":"Chapters drafted","value":2,"target":24}]}"#).unwrap();
        assert_eq!(spec.title.as_deref(), Some("Goals"));
        assert_eq!(spec.items.len(), 3);

        let fund = &spec.items[0];
        assert_eq!(fund.format, RbGaugeFormat::Currency);
        assert_eq!((fund.value, fund.target), (18500.0, 24000.0));
        assert_eq!(fund.unit.as_deref(), Some("USD"));
        assert!(!fund.lower_is_better);

        let fat = &spec.items[1];
        assert!(fat.lower_is_better);
        assert_eq!(fat.start, Some(22.0));
        assert_eq!(fat.value, 18.5);

        let chapters = &spec.items[2];
        assert_eq!(chapters.format, RbGaugeFormat::Number);
        assert_eq!(chapters.start, None);
        assert_eq!(chapters.unit, None);
    }

    #[test]
    fn infers_lower_is_better_and_reads_formats() {
        let spec = parse(r#"{"items":[{"label":"Weight","value":"80","target":75,"start":90,"unit":"kg"},{"label":"Rate","value":12.5,"target":20,"format":"PERCENT"},{"label":"Budget","value":1200.5,"target":5000,"format":"currency","unit":"eur"},{"label":"broken"},{"name":"Up","current":1,"goal":2,"baseline":5,"lowerIsBetter":false,"format":"gauge","note":" n "}]}"#).unwrap();
        assert_eq!(spec.items.len(), 4);
        assert!(spec.items[0].lower_is_better);
        assert_eq!(spec.items[0].value, 80.0);
        assert_eq!(spec.items[1].format, RbGaugeFormat::Percent);
        assert_eq!(spec.items[2].format, RbGaugeFormat::Currency);
        assert_eq!(spec.items[2].unit.as_deref(), Some("eur"));
        // An explicit flag wins over the inference; an unknown format reads as a number.
        let up = &spec.items[3];
        assert_eq!(up.label, "Up");
        assert_eq!((up.value, up.target, up.start), (1.0, 2.0, Some(5.0)));
        assert!(!up.lower_is_better);
        assert_eq!(up.format, RbGaugeFormat::Number);
        assert_eq!(up.note.as_deref(), Some("n"));
    }

    #[test]
    fn out_of_range_number_strings_drop_the_item() {
        // Swift's `Double("1e999")` is nil (ERANGE), not infinity.
        let spec = parse(
            r#"{"items":[{"label":"a","value":"1e999","target":1},{"label":"b","value":"inf","target":1}]}"#,
        )
        .unwrap();
        assert_eq!(spec.items.len(), 1);
        assert_eq!(spec.items[0].value, f64::INFINITY);
    }

    #[test]
    fn errors() {
        assert_eq!(
            parse("{}").unwrap_err(),
            "A gauge block needs an items list."
        );
        assert_eq!(
            parse(r#"{"items":[{"label":"x","value":1}]}"#).unwrap_err(),
            "Each gauge item needs a label, a value and a target."
        );
    }
}
