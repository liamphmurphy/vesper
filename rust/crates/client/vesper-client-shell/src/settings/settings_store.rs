//! Config file playground-port normalization and JSON preservation helpers (`SettingsStore.swift`).

use std::collections::{BTreeMap, HashSet};

use serde_json::{Map, Value};

pub const DEFAULT_PLAYGROUND_PORTS: &[i64] = &[8090, 8091, 8092, 8093, 8094];

/// Returns the default playground ports (`[8090, 8091, 8092, 8093, 8094]`).
#[uniffi::export]
pub fn sh_set_default_playground_ports() -> Vec<i64> {
    DEFAULT_PLAYGROUND_PORTS.to_vec()
}

/// Normalizes a JSON array of playground ports: accepts integer numbers or numeric strings in
/// `1..=65535`, deduplicating in order and falling back to defaults when empty or invalid.
#[uniffi::export]
pub fn sh_set_normalize_playground_ports_json(raw_json: String) -> Vec<i64> {
    let Ok(val) = serde_json::from_str::<Value>(&raw_json) else {
        return DEFAULT_PLAYGROUND_PORTS.to_vec();
    };
    normalize_playground_ports_value(&val)
}

fn normalize_playground_ports_value(val: &Value) -> Vec<i64> {
    let Some(list) = val.as_array() else {
        return DEFAULT_PLAYGROUND_PORTS.to_vec();
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in list {
        let num = match item {
            Value::Number(n) => n.as_f64(),
            Value::String(s) => s.trim().parse::<f64>().ok(),
            _ => None,
        };
        let Some(d) = num else { continue };
        if !d.is_finite() || d != d.round() || !(1.0..=65535.0).contains(&d) {
            continue;
        }
        let port = d as i64;
        if seen.insert(port) {
            out.push(port);
        }
    }
    if out.is_empty() {
        DEFAULT_PLAYGROUND_PORTS.to_vec()
    } else {
        out
    }
}

fn sort_value(val: Value) -> Value {
    match val {
        Value::Object(map) => {
            let mut sorted: BTreeMap<String, Value> = BTreeMap::new();
            for (k, v) in map {
                sorted.insert(k, sort_value(v));
            }
            let mut out = Map::new();
            for (k, v) in sorted {
                out.insert(k, v);
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.into_iter().map(sort_value).collect()),
        other => other,
    }
}

/// Merges `native_json` (and optional `playground_ports`) into an existing `config.json` document,
/// preserving all other top-level keys, pretty-printed with sorted keys and a trailing newline.
#[uniffi::export]
pub fn sh_set_config_merge_json(
    existing_json: String,
    native_json: String,
    playground_ports: Option<Vec<i64>>,
) -> String {
    let mut root = match serde_json::from_str::<Value>(&existing_json) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    };
    if let Ok(native_val) = serde_json::from_str::<Value>(&native_json) {
        root.insert("native".to_string(), native_val);
    }
    if let Some(ports) = playground_ports {
        let port_vals: Vec<Value> = ports.into_iter().map(Value::from).collect();
        let normalized = normalize_playground_ports_value(&Value::Array(port_vals));
        root.insert(
            "playgroundPorts".to_string(),
            Value::Array(normalized.into_iter().map(Value::from).collect()),
        );
    }
    let sorted = sort_value(Value::Object(root));
    let mut text = serde_json::to_string_pretty(&sorted).unwrap_or_else(|_| "{}".into());
    text.push('\n');
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playground_ports_default_and_normalize() {
        assert_eq!(
            sh_set_normalize_playground_ports_json("null".into()),
            vec![8090, 8091, 8092, 8093, 8094]
        );
        assert_eq!(
            sh_set_normalize_playground_ports_json(
                r#"[8090, 8090, "8100", 0, 70000, 1.5, true]"#.into()
            ),
            vec![8090, 8100]
        );
        assert_eq!(
            sh_set_normalize_playground_ports_json("[]".into()),
            vec![8090, 8091, 8092, 8093, 8094]
        );
    }

    #[test]
    fn config_merge_preserves_other_keys() {
        let existing = r#"{"serverUrl":"http://localhost:8080","localCheckoutPath":"/x","playgroundPorts":[8090]}"#;
        let merged =
            sh_set_config_merge_json(existing.into(), r#"{"tray":{"enabled":true}}"#.into(), None);
        assert!(merged.ends_with('\n'));
        let parsed: Value = serde_json::from_str(&merged).unwrap();
        assert_eq!(parsed["serverUrl"], "http://localhost:8080");
        assert_eq!(parsed["localCheckoutPath"], "/x");
        assert_eq!(parsed["playgroundPorts"], serde_json::json!([8090]));
        assert_eq!(parsed["native"]["tray"]["enabled"], true);
    }
}
