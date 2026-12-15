//! `compare`: weighted decision matrix comparing 2 to 10 options across 1 to 40 criteria rows.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use super::json;
use crate::RbError;

const MIN_OPTIONS: usize = 2;
const MAX_OPTIONS: usize = 10;
const MAX_CRITERIA: usize = 40;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbCompareMatrixOption {
    pub id: String,
    pub name: String,
    pub subtitle: Option<String>,
    pub recommended: bool,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbCompareCriterion {
    pub id: u32,
    pub name: String,
    pub weight: Option<f64>,
    pub dealbreaker: bool,
    pub winner: Option<String>,
    pub values: HashMap<String, String>,
    pub scores: HashMap<String, f64>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbCompareSpec {
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub options: Vec<RbCompareMatrixOption>,
    pub criteria: Vec<RbCompareCriterion>,
}

#[uniffi::export]
pub fn parse_rb_compare(source: String) -> Result<RbCompareSpec, RbError> {
    let obj = json::object(&source, "This compare block isn't valid JSON.")?;

    let raw_options = match obj.get("options").and_then(|v| v.as_array()) {
        Some(a) if a.len() >= MIN_OPTIONS && a.len() <= MAX_OPTIONS => a,
        _ => {
            return Err(RbError::invalid("A compare block needs 2 to 10 options."));
        }
    };

    let mut options = Vec::new();
    let mut seen_option_ids = HashSet::new();
    for (idx, raw) in raw_options.iter().enumerate() {
        match raw {
            Value::String(name) => {
                let clean = json::trim(name);
                if clean.is_empty() {
                    return Err(RbError::invalid(format!(
                        "Option {} needs a name.",
                        idx + 1
                    )));
                }
                let id = clean.to_string();
                if seen_option_ids.insert(id.clone()) {
                    options.push(RbCompareMatrixOption {
                        id,
                        name: clean.to_string(),
                        subtitle: None,
                        recommended: false,
                    });
                }
            }
            Value::Object(dict) => {
                let name = json::string_trimmed(dict.get("name")).unwrap_or_default();
                let id = json::string_trimmed(dict.get("id")).unwrap_or_else(|| name.clone());
                if name.is_empty() || id.is_empty() {
                    return Err(RbError::invalid(format!(
                        "Option {} needs a name.",
                        idx + 1
                    )));
                }
                if seen_option_ids.insert(id.clone()) {
                    options.push(RbCompareMatrixOption {
                        id,
                        name,
                        subtitle: json::string_trimmed(dict.get("subtitle")),
                        recommended: json::bool(dict.get("recommended")).unwrap_or(false),
                    });
                }
            }
            _ => {}
        }
    }

    if options.len() < MIN_OPTIONS {
        return Err(RbError::invalid(
            "A compare block needs at least 2 distinct options.",
        ));
    }

    let raw_criteria = match obj.get("criteria").and_then(|v| v.as_array()) {
        Some(a) if !a.is_empty() && a.len() <= MAX_CRITERIA => a,
        _ => {
            return Err(RbError::invalid(
                "A compare block needs 1 to 40 criteria rows.",
            ));
        }
    };

    let mut criteria = Vec::with_capacity(raw_criteria.len());
    for (idx, raw) in raw_criteria.iter().enumerate() {
        let Some(dict) = raw.as_object() else {
            return Err(RbError::invalid(format!(
                "Criterion {} needs a name.",
                idx + 1
            )));
        };
        let Some(name) = json::trimmed_string(dict.get("name")) else {
            return Err(RbError::invalid(format!(
                "Criterion {} needs a name.",
                idx + 1
            )));
        };
        let weight = json::double(dict.get("weight"));
        let dealbreaker = json::bool(dict.get("dealbreaker")).unwrap_or(false);
        let winner = json::trimmed_string(dict.get("winner"));

        let mut values = HashMap::new();
        if let Some(val_map) = dict.get("values").and_then(|v| v.as_object()) {
            for (k, v) in val_map {
                values.insert(k.clone(), stringify_scalar(v));
            }
        }

        let mut scores = HashMap::new();
        if let Some(score_map) = dict.get("scores").and_then(|v| v.as_object()) {
            for (k, v) in score_map {
                if let Some(d) = json::double(Some(v)) {
                    scores.insert(k.clone(), d);
                }
            }
        }

        criteria.push(RbCompareCriterion {
            id: idx as u32,
            name,
            weight,
            dealbreaker,
            winner,
            values,
            scores,
        });
    }

    Ok(RbCompareSpec {
        title: json::string_trimmed(obj.get("title")),
        subtitle: json::string_trimmed(obj.get("subtitle")),
        options,
        criteria,
    })
}

#[uniffi::export]
impl RbCompareSpec {
    /// True when any criterion carries scores, so the card can show weights and totals.
    pub fn has_weights_and_scores(&self) -> bool {
        self.criteria.iter().any(|c| !c.scores.is_empty())
    }

    /// The first option the spec marks as recommended, which the card pins left.
    pub fn recommended_option(&self) -> Option<RbCompareMatrixOption> {
        self.options.iter().find(|o| o.recommended).cloned()
    }

    /// Weighted average score per option id. `weights` holds the person's slider overrides by
    /// criterion id; a criterion without one uses its own weight, or 1. Negative weights count as 0.
    pub fn weighted_totals(&self, weights: HashMap<u32, f64>) -> HashMap<String, f64> {
        let mut totals: HashMap<String, f64> =
            self.options.iter().map(|o| (o.id.clone(), 0.0)).collect();
        let mut weight_sum = 0.0;
        for c in self.criteria.iter().filter(|c| !c.scores.is_empty()) {
            let w = weights
                .get(&c.id)
                .copied()
                .or(c.weight)
                .unwrap_or(1.0)
                .max(0.0);
            weight_sum += w;
            for opt in &self.options {
                if let Some(score) = c.scores.get(&opt.id) {
                    *totals.entry(opt.id.clone()).or_default() += score * w;
                }
            }
        }
        if weight_sum > 0.0 {
            for total in totals.values_mut() {
                *total /= weight_sum;
            }
        }
        totals
    }
}

fn stringify_scalar(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else if let Some(f) = n.as_f64() {
                json::compact_number(f)
            } else {
                String::new()
            }
        }
        Value::Bool(b) => {
            if *b {
                "Yes".into()
            } else {
                "No".into()
            }
        }
        Value::Null => "—".into(),
        Value::Array(_) | Value::Object(_) => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weighted_totals_average_scores_with_overrides() {
        let json = r#"{
            "options": [{"id": "a", "name": "A", "recommended": true}, {"id": "b", "name": "B"}],
            "criteria": [
                {"name": "Cost", "weight": 3, "values": {"a": "1"}, "scores": {"a": 9, "b": 5}},
                {"name": "Speed", "values": {"a": "1"}, "scores": {"a": 3, "b": 7}},
                {"name": "Notes", "values": {"a": "x", "b": "y"}}
            ]
        }"#;
        let spec = parse_rb_compare(json.into()).unwrap();
        assert!(spec.has_weights_and_scores());
        assert_eq!(spec.recommended_option().map(|o| o.id), Some("a".into()));

        let totals = spec.weighted_totals(HashMap::new());
        assert_eq!(totals["a"], (9.0 * 3.0 + 3.0) / 4.0);
        assert_eq!(totals["b"], (5.0 * 3.0 + 7.0) / 4.0);

        let cost_id = spec.criteria[0].id;
        let totals = spec.weighted_totals(HashMap::from([(cost_id, -2.0)]));
        assert_eq!(totals["a"], 3.0);
        assert_eq!(totals["b"], 7.0);
    }

    #[test]
    fn parses_weighted_compare_matrix() {
        let json = r#"{
            "title": "Database Pick",
            "options": [
                {"id": "pg", "name": "Postgres", "recommended": true},
                {"id": "sq", "name": "SQLite"}
            ],
            "criteria": [
                {
                    "name": "Concurrency",
                    "weight": 3,
                    "dealbreaker": true,
                    "winner": "pg",
                    "values": {"pg": "MVCC", "sq": "Single writer"},
                    "scores": {"pg": 10, "sq": 4}
                },
                {
                    "name": "Scalars",
                    "values": {"pg": true, "sq": null},
                    "scores": {"pg": 6.5, "sq": 10}
                }
            ]
        }"#;
        let spec = parse_rb_compare(json.into()).unwrap();
        assert_eq!(spec.title.as_deref(), Some("Database Pick"));
        assert_eq!(spec.options.len(), 2);
        assert!(spec.options[0].recommended);
        assert_eq!(spec.criteria.len(), 2);
        assert_eq!(spec.criteria[0].weight, Some(3.0));
        assert!(spec.criteria[0].dealbreaker);
        assert_eq!(spec.criteria[0].winner.as_deref(), Some("pg"));
        assert_eq!(
            spec.criteria[1].values.get("pg").map(String::as_str),
            Some("Yes")
        );
        assert_eq!(
            spec.criteria[1].values.get("sq").map(String::as_str),
            Some("—")
        );
        assert_eq!(spec.criteria[1].scores.get("pg"), Some(&6.5));
    }

    #[test]
    fn supports_string_options_and_deduplicates_ids() {
        let json = r#"{
            "options": ["Alpha", "Beta", "Alpha"],
            "criteria": [{"name": "Cost", "values": {"Alpha": 1500.5, "Beta": 42}}]
        }"#;
        let spec = parse_rb_compare(json.into()).unwrap();
        assert_eq!(spec.options.len(), 2);
        assert_eq!(
            spec.criteria[0].values.get("Alpha").map(String::as_str),
            Some("1.5K")
        );
        assert_eq!(
            spec.criteria[0].values.get("Beta").map(String::as_str),
            Some("42")
        );
    }

    #[test]
    fn rejects_invalid_compare_specs() {
        assert_eq!(
            parse_rb_compare("not json".into()).unwrap_err(),
            RbError::invalid("This compare block isn't valid JSON.")
        );
        assert_eq!(
            parse_rb_compare(
                r#"{"options":[{"name":"OnlyOne"}],"criteria":[{"name":"A"}]}"#.into()
            )
            .unwrap_err(),
            RbError::invalid("A compare block needs 2 to 10 options.")
        );
        assert_eq!(
            parse_rb_compare(r#"{"options":["Dup","Dup"],"criteria":[{"name":"A"}]}"#.into())
                .unwrap_err(),
            RbError::invalid("A compare block needs at least 2 distinct options.")
        );
        assert_eq!(
            parse_rb_compare(r#"{"options":["A","B"],"criteria":[]}"#.into()).unwrap_err(),
            RbError::invalid("A compare block needs 1 to 40 criteria rows.")
        );
        assert_eq!(
            parse_rb_compare(r#"{"options":["A","B"],"criteria":[{"name":"  "}]}"#.into())
                .unwrap_err(),
            RbError::invalid("Criterion 1 needs a name.")
        );
    }
}
