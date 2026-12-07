//! `stats`: KPI stat tiles with optional unit formatting, deltas, tones, and sparklines.

use serde_json::Value;

use super::json::{self, Object};
use crate::rich_blocks::RbError;

const MAX_STATS_ITEMS: usize = 12;

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbStatsTile {
    pub id: u32,
    pub label: String,
    pub value: String,
    pub delta: Option<String>,
    pub tone: Option<String>,
    pub subtitle: Option<String>,
    pub sparkline: Vec<f64>,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RbStatsSpec {
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub items: Vec<RbStatsTile>,
}

#[uniffi::export]
pub fn parse_rb_stats(source: String) -> Result<RbStatsSpec, RbError> {
    let root: Value = serde_json::from_str(&source)
        .map_err(|_| RbError::invalid("This stats block isn't valid JSON."))?;
    let empty = Object::new();
    let obj = root.as_object().unwrap_or(&empty);

    let raw_items: &[Value] = if let Some(arr) = obj.get("items").and_then(|v| v.as_array()) {
        arr
    } else if let Some(arr) = obj.get("tiles").and_then(|v| v.as_array()) {
        arr
    } else if let Some(arr) = root.as_array() {
        arr
    } else {
        &[]
    };

    if raw_items.is_empty() || raw_items.len() > MAX_STATS_ITEMS {
        return Err(RbError::invalid("A stats block needs 1 to 12 items."));
    }

    let mut tiles = Vec::with_capacity(raw_items.len());
    for (idx, raw) in raw_items.iter().enumerate() {
        let item = raw.as_object().unwrap_or(&empty);
        let Some(label) = json::trimmed_string(item.get("label")) else {
            return Err(RbError::invalid(format!(
                "Stat item {} needs a label.",
                idx + 1
            )));
        };
        let value_str = if let Some(v) = item.get("value") {
            let s = json::trim(&json::stringify_json(v)).to_string();
            if s.is_empty() || s == "null" {
                return Err(RbError::invalid(format!(
                    "Stat item \"{label}\" needs a value."
                )));
            }
            let unit = json::trimmed_string(item.get("unit"));
            json::with_unit(&s, unit.as_deref())
        } else {
            return Err(RbError::invalid(format!(
                "Stat item \"{label}\" needs a value."
            )));
        };

        let sparkline = item
            .get("sparkline")
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(|v| json::double(Some(v))).collect())
            .unwrap_or_default();

        tiles.push(RbStatsTile {
            id: idx as u32,
            label,
            value: value_str,
            delta: json::trimmed_string(item.get("delta")),
            tone: json::trimmed_string(item.get("tone")),
            subtitle: json::trimmed_string(item.get("subtitle")),
            sparkline,
        });
    }

    Ok(RbStatsSpec {
        title: json::trimmed_string(obj.get("title")),
        subtitle: json::trimmed_string(obj.get("subtitle")),
        items: tiles,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stats(code: &str) -> Result<RbStatsSpec, String> {
        parse_rb_stats(code.into()).map_err(|e| e.to_string())
    }

    #[test]
    fn parses_items_tiles_and_top_level_array() {
        let spec = stats(
            r#"{"title":"Weekly KPIs","subtitle":"Prod","items":[{"label":"Latency p95","value":42,"unit":"ms","delta":"-14%","tone":"positive","sparkline":[55,50,48,42]},{"label":"Errors","value":"0.1%","delta":"+0.02%","tone":"negative"}]}"#,
        )
        .unwrap();
        assert_eq!(spec.title.as_deref(), Some("Weekly KPIs"));
        assert_eq!(spec.subtitle.as_deref(), Some("Prod"));
        assert_eq!(spec.items.len(), 2);
        assert_eq!(spec.items[0].id, 0);
        assert_eq!(spec.items[0].value, "42 ms");
        assert_eq!(spec.items[0].sparkline, [55.0, 50.0, 48.0, 42.0]);
        assert_eq!(spec.items[1].id, 1);
        assert_eq!(spec.items[1].value, "0.1%");

        let from_tiles = stats(r#"{"tiles":[{"label":"MRR","value":-1200,"unit":"$"}]}"#).unwrap();
        assert_eq!(from_tiles.items[0].value, "-$1200");

        let from_array = stats(r#"[{"label":"Uptime","value":99.9,"unit":"%"}]"#).unwrap();
        assert_eq!(from_array.title, None);
        assert_eq!(from_array.items[0].value, "99.9%");
    }

    #[test]
    fn rejects_invalid_stats_blocks() {
        assert_eq!(
            stats("{bad").unwrap_err(),
            "This stats block isn't valid JSON."
        );
        assert_eq!(
            stats(r#"{"items":[]}"#).unwrap_err(),
            "A stats block needs 1 to 12 items."
        );
        let too_many = format!("[{}]", [r#"{"label":"A","value":1}"#; 13].join(","));
        assert_eq!(
            stats(&too_many).unwrap_err(),
            "A stats block needs 1 to 12 items."
        );
        assert_eq!(
            stats(r#"[{"value":1}]"#).unwrap_err(),
            "Stat item 1 needs a label."
        );
        assert_eq!(
            stats(r#"[{"label":"A","value":null}]"#).unwrap_err(),
            "Stat item \"A\" needs a value."
        );
        assert_eq!(
            stats(r#"[{"label":"A"}]"#).unwrap_err(),
            "Stat item \"A\" needs a value."
        );
    }
}
