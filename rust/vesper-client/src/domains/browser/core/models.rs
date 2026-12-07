//! Browser persisted state sanitization, layout zoom logic, and search URL helpers
//! (`BrowserModels.swift`).

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::logic::search_url;

pub const MIN_ZOOM: f64 = 0.5;
pub const MAX_ZOOM: f64 = 2.0;
pub const MAX_HISTORY_ENTRIES: usize = 500;
pub const DEFAULT_DATA_STORE_ID: &str = "9E6F2D4A-8B7C-4D3E-A1F2-5C8B9E0A4F11";
pub const DEFAULT_PROFILE_ID: &str = "B7C1E9D0-4A32-4F8B-9C1E-2D5A8F6B3E01";

pub fn clamp_zoom(value: f64) -> f64 {
    if !value.is_finite() {
        return 1.0;
    }
    let clamped = value.clamp(MIN_ZOOM, MAX_ZOOM);
    (clamped * 100.0).round() / 100.0
}

pub fn effective_zoom(
    default_zoom: f64,
    host: Option<&str>,
    site_zooms: &BTreeMap<String, f64>,
) -> f64 {
    if let Some(h) = host
        && !h.is_empty()
    {
        let lower = h.to_lowercase();
        if let Some(&site) = site_zooms.get(&lower) {
            return site.clamp(0.3, 3.0);
        }
    }
    clamp_zoom(default_zoom)
}

// MARK: - Typed UniFFI Exports

#[uniffi::export]
pub fn br_models_search_url(engine: String, query: String) -> String {
    search_url(&engine, &query)
}

#[uniffi::export]
pub fn br_models_clamp_zoom(value: f64) -> f64 {
    clamp_zoom(value)
}

#[uniffi::export]
pub fn br_models_effective_zoom(
    default_zoom: f64,
    host: Option<String>,
    site_zooms: HashMap<String, f64>,
) -> f64 {
    let map: BTreeMap<String, f64> = site_zooms.into_iter().collect();
    effective_zoom(default_zoom, host.as_deref(), &map)
}

#[uniffi::export]
pub fn br_models_sanitize_persisted_state_json(
    state_json: String,
    max_history_entries: i64,
) -> String {
    let Ok(state) = serde_json::from_str::<Value>(&state_json) else {
        return state_json;
    };
    let max_entries = usize::try_from(max_history_entries).unwrap_or(MAX_HISTORY_ENTRIES);
    let sanitized = sanitize_persisted_state(state, max_entries);
    serde_json::to_string(&sanitized).unwrap_or(state_json)
}

fn sanitize_tabs_array(tabs: Option<&Value>, valid_groups: Option<&HashSet<String>>) -> Vec<Value> {
    let Some(arr) = tabs.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(obj) = item.as_object() else {
            continue;
        };
        if obj
            .get("isPrivate")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            continue;
        }
        let mut tab = obj.clone();
        if let Some(groups) = valid_groups {
            let orphan = tab
                .get("group_id")
                .and_then(Value::as_str)
                .is_some_and(|gid| !groups.contains(&gid.to_lowercase()));
            if orphan {
                tab.remove("group_id");
            }
        }
        out.push(Value::Object(tab));
    }
    out
}

fn first_tab_id(tabs: &[Value]) -> Option<Value> {
    tabs.first()
        .and_then(Value::as_object)
        .and_then(|o| o.get("id"))
        .cloned()
}

fn tabs_contain_id(tabs: &[Value], target: &str) -> bool {
    tabs.iter().any(|t| {
        t.as_object()
            .and_then(|o| o.get("id"))
            .and_then(Value::as_str)
            .is_some_and(|id| id.eq_ignore_ascii_case(target))
    })
}

fn cap_history(val: Option<&Value>, max_entries: usize) -> Vec<Value> {
    let Some(arr) = val.and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter().take(max_entries).cloned().collect()
}

/// Sanitizes a JSON-encoded `BrowserPersistedState` object:
/// - Strips private tabs across top-level and all profiles
/// - Removes orphan `group_id` references on tabs
/// - Repairs `active_tab_id`, `split_tab_id`, and clamps `split_ratio` to `[0.2, 0.8]`
/// - Caps `history` to `max_history_entries`
/// - Ensures at least one profile (creating Personal if empty)
/// - Mirrors the active profile's fields back into legacy top-level properties
pub fn sanitize_persisted_state(mut state: Value, max_history_entries: usize) -> Value {
    let Some(root) = state.as_object_mut() else {
        return state;
    };

    let top_tabs = sanitize_tabs_array(root.get("tabs"), None);
    let mut top_active = root.get("active_tab_id").cloned();
    if let Some(active_str) = top_active.as_ref().and_then(Value::as_str)
        && !tabs_contain_id(&top_tabs, active_str)
    {
        top_active = first_tab_id(&top_tabs);
    }
    let top_history = cap_history(root.get("history"), max_history_entries);
    root.insert("tabs".to_string(), Value::Array(top_tabs.clone()));
    match top_active.clone() {
        Some(v) => {
            root.insert("active_tab_id".to_string(), v);
        }
        None => {
            root.remove("active_tab_id");
        }
    }
    root.insert("history".to_string(), Value::Array(top_history.clone()));

    let existing_profiles = root
        .get("profiles")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let sanitized_profiles: Vec<Value> = if existing_profiles.is_empty() {
        let mut personal = Map::new();
        personal.insert(
            "id".to_string(),
            Value::String(DEFAULT_PROFILE_ID.to_string()),
        );
        personal.insert("name".to_string(), Value::String("Personal".to_string()));
        personal.insert(
            "icon".to_string(),
            Value::String("person.crop.circle".to_string()),
        );
        personal.insert("color".to_string(), Value::String("blue".to_string()));
        personal.insert(
            "data_store_id".to_string(),
            Value::String(DEFAULT_DATA_STORE_ID.to_string()),
        );
        personal.insert("tabs".to_string(), Value::Array(top_tabs));
        if let Some(active) = top_active {
            personal.insert("active_tab_id".to_string(), active);
        }
        personal.insert("split_ratio".to_string(), Value::from(0.5));
        personal.insert(
            "bookmarks".to_string(),
            root.get("bookmarks")
                .cloned()
                .unwrap_or_else(|| Value::Array(Vec::new())),
        );
        personal.insert("history".to_string(), Value::Array(top_history));
        personal.insert(
            "ad_block_disabled_hosts".to_string(),
            root.get("ad_block_disabled_hosts")
                .cloned()
                .unwrap_or_else(|| Value::Array(Vec::new())),
        );
        personal.insert(
            "site_zooms".to_string(),
            root.get("site_zooms")
                .cloned()
                .unwrap_or_else(|| Value::Object(Map::new())),
        );
        root.insert(
            "active_profile_id".to_string(),
            Value::String(DEFAULT_PROFILE_ID.to_string()),
        );
        vec![Value::Object(personal)]
    } else {
        let mut out_profiles = Vec::with_capacity(existing_profiles.len());
        for profile in existing_profiles {
            let Some(mut p) = profile.as_object().cloned() else {
                continue;
            };
            let group_ids: HashSet<String> = p
                .get("tab_groups")
                .and_then(Value::as_array)
                .map(|groups| {
                    groups
                        .iter()
                        .filter_map(|g| g.get("id").and_then(Value::as_str))
                        .map(|s| s.to_lowercase())
                        .collect()
                })
                .unwrap_or_default();

            let p_tabs = sanitize_tabs_array(p.get("tabs"), Some(&group_ids));
            let mut p_active = p.get("active_tab_id").cloned();
            if let Some(active_str) = p_active.as_ref().and_then(Value::as_str)
                && !tabs_contain_id(&p_tabs, active_str)
            {
                p_active = first_tab_id(&p_tabs);
            }

            let mut p_split = p.get("split_tab_id").cloned();
            if let Some(split_str) = p_split.as_ref().and_then(Value::as_str) {
                let same_as_active = p_active
                    .as_ref()
                    .and_then(Value::as_str)
                    .is_some_and(|a| a.eq_ignore_ascii_case(split_str));
                if same_as_active || !tabs_contain_id(&p_tabs, split_str) {
                    p_split = None;
                }
            }

            let ratio = p
                .get("split_ratio")
                .and_then(Value::as_f64)
                .unwrap_or(0.5)
                .clamp(0.2, 0.8);
            let p_history = cap_history(p.get("history"), max_history_entries);

            p.insert("tabs".to_string(), Value::Array(p_tabs));
            match p_active {
                Some(v) => {
                    p.insert("active_tab_id".to_string(), v);
                }
                None => {
                    p.remove("active_tab_id");
                }
            }
            match p_split {
                Some(v) => {
                    p.insert("split_tab_id".to_string(), v);
                }
                None => {
                    p.remove("split_tab_id");
                }
            }
            p.insert("split_ratio".to_string(), Value::from(ratio));
            p.insert("history".to_string(), Value::Array(p_history));

            out_profiles.push(Value::Object(p));
        }

        let active_pid = root
            .get("active_profile_id")
            .and_then(Value::as_str)
            .map(str::to_string);
        let active_valid = active_pid.as_deref().is_some_and(|aid| {
            out_profiles.iter().any(|p| {
                p.get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| id.eq_ignore_ascii_case(aid))
            })
        });
        if !active_valid {
            if let Some(first_id) = out_profiles.first().and_then(|p| p.get("id")).cloned() {
                root.insert("active_profile_id".to_string(), first_id);
            } else {
                root.remove("active_profile_id");
            }
        }
        out_profiles
    };

    // Mirror active profile fields into top-level legacy keys.
    let active_id_str = root
        .get("active_profile_id")
        .and_then(Value::as_str)
        .map(str::to_string);
    let active_profile = active_id_str
        .as_deref()
        .and_then(|aid| {
            sanitized_profiles.iter().find(|p| {
                p.get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| id.eq_ignore_ascii_case(aid))
            })
        })
        .or_else(|| sanitized_profiles.first());

    if let Some(ap) = active_profile.and_then(Value::as_object) {
        if let Some(v) = ap.get("tabs") {
            root.insert("tabs".to_string(), v.clone());
        }
        match ap.get("active_tab_id") {
            Some(v) if !v.is_null() => {
                root.insert("active_tab_id".to_string(), v.clone());
            }
            _ => {
                root.remove("active_tab_id");
            }
        }
        if let Some(v) = ap.get("bookmarks") {
            root.insert("bookmarks".to_string(), v.clone());
        }
        if let Some(v) = ap.get("history") {
            root.insert("history".to_string(), v.clone());
        }
        if let Some(v) = ap.get("ad_block_disabled_hosts") {
            root.insert("ad_block_disabled_hosts".to_string(), v.clone());
        }
        if let Some(v) = ap.get("site_zooms") {
            root.insert("site_zooms".to_string(), v.clone());
        }
    }

    root.insert("profiles".to_string(), Value::Array(sanitized_profiles));
    state
}

#[derive(Deserialize)]
struct SearchUrlReq {
    engine: String,
    query: String,
}

#[derive(Deserialize)]
struct ClampZoomReq {
    value: Option<f64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EffectiveZoomReq {
    default_zoom: f64,
    host: Option<String>,
    site_zooms: BTreeMap<String, f64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SanitizeReq {
    state: Value,
    #[serde(default = "default_max_history")]
    max_history_entries: usize,
}

fn default_max_history() -> usize {
    MAX_HISTORY_ENTRIES
}

#[derive(Serialize)]
struct StringResp {
    value: String,
}

#[derive(Serialize)]
struct FloatResp {
    value: f64,
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "models.search_url" => {
            let req: SearchUrlReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            serde_json::to_string(&StringResp {
                value: search_url(&req.engine, &req.query),
            })
            .map_err(|e| e.to_string())
        }
        "models.clamp_zoom" => {
            let req: ClampZoomReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let value = req.value.map(clamp_zoom).unwrap_or(1.0);
            serde_json::to_string(&FloatResp { value }).map_err(|e| e.to_string())
        }
        "models.effective_zoom" => {
            let req: EffectiveZoomReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let value = effective_zoom(req.default_zoom, req.host.as_deref(), &req.site_zooms);
            serde_json::to_string(&FloatResp { value }).map_err(|e| e.to_string())
        }
        "models.sanitize_persisted_state" => {
            let req: SanitizeReq =
                serde_json::from_str(input_json).map_err(|e| format!("invalid input: {e}"))?;
            let sanitized = sanitize_persisted_state(req.state, req.max_history_entries);
            serde_json::to_string(&sanitized).map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown models op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_clamping_and_effective_zoom() {
        assert_eq!(clamp_zoom(0.1), MIN_ZOOM);
        assert_eq!(clamp_zoom(5.0), MAX_ZOOM);
        assert_eq!(clamp_zoom(f64::NAN), 1.0);
        assert_eq!(clamp_zoom(0.9), 0.9);

        let mut map = BTreeMap::new();
        map.insert("github.com".to_string(), 1.15);
        assert_eq!(effective_zoom(0.9, Some("GitHub.com"), &map), 1.15);
        assert_eq!(effective_zoom(0.9, Some("example.com"), &map), 0.9);
        assert_eq!(effective_zoom(0.9, None, &map), 0.9);
    }

    #[test]
    fn sanitize_strips_private_tabs_and_orphan_groups() {
        let raw = serde_json::json!({
            "profiles": [
                {
                    "id": "p1",
                    "name": "Work",
                    "tab_groups": [{ "id": "g1", "name": "Docs" }],
                    "tabs": [
                        { "id": "t1", "isPrivate": false, "group_id": "g1" },
                        { "id": "t2", "isPrivate": false, "group_id": "orphan" },
                        { "id": "t3", "isPrivate": true }
                    ],
                    "active_tab_id": "t3",
                    "split_tab_id": "t3",
                    "split_ratio": 0.95,
                    "history": []
                }
            ],
            "active_profile_id": "p1"
        });
        let sanitized = sanitize_persisted_state(raw, 500);
        let p = &sanitized["profiles"][0];
        assert_eq!(p["tabs"].as_array().unwrap().len(), 2);
        assert_eq!(p["tabs"][0]["group_id"], "g1");
        assert!(p["tabs"][1].get("group_id").is_none());
        assert_eq!(p["active_tab_id"], "t1");
        assert!(p.get("split_tab_id").is_none());
        assert_eq!(p["split_ratio"], 0.8);
    }
}
