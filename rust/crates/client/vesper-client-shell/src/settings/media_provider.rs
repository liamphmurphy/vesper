//! Schema-driven media provider helpers (`MediaProviderHelpers.swift`).

use std::collections::{HashMap, HashSet};

/// Flattened media field descriptor for FFI.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetMediaFieldSpec {
    pub key: String,
    pub is_secret: bool,
    pub default_value: Option<String>,
    pub show_when: Option<HashMap<String, String>>,
}

/// Flattened media provider snapshot for FFI.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetMediaProviderInput {
    pub id: String,
    pub capabilities: Vec<String>,
    pub available: bool,
    pub enabled: bool,
    pub coming_soon: bool,
    pub settings: HashMap<String, String>,
    pub fields: Vec<ShSetMediaFieldSpec>,
}

/// Status badge tone and label for a media provider card.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetMediaProviderStatus {
    pub tone: String,
    pub label: String,
}

/// Resolved capability group plan (provider indices into the input array).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetMediaCapabilityGroupPlan {
    pub capability: String,
    pub label: String,
    pub provider_indices: Vec<u32>,
    pub active_index: Option<u32>,
    pub selected_id: Option<String>,
}

/// Patch payload for `PUT /media/providers/{id}`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetMediaProviderPatch {
    pub secrets: Option<HashMap<String, String>>,
    pub settings: HashMap<String, String>,
}

#[uniffi::export]
pub fn sh_set_media_capability_label(capability: String) -> String {
    match capability.as_str() {
        "image" => "Image".into(),
        "music" => "Music".into(),
        "video" => "Video".into(),
        "tts" => "Voice (TTS)".into(),
        "script" => "Podcast script".into(),
        _ => capability,
    }
}

#[uniffi::export]
pub fn sh_set_media_capability_pill_label(capability: String) -> String {
    match capability.as_str() {
        "image" => "Image".into(),
        "music" => "Music".into(),
        "video" => "Video".into(),
        "tts" => "TTS".into(),
        "script" => "Script".into(),
        _ => capability,
    }
}

#[uniffi::export]
pub fn sh_set_media_effective_settings(
    fields: Vec<ShSetMediaFieldSpec>,
    saved_settings: HashMap<String, String>,
    draft_settings: HashMap<String, String>,
) -> HashMap<String, String> {
    effective_settings_ref(&fields, &saved_settings, &draft_settings)
}

fn effective_settings_ref(
    fields: &[ShSetMediaFieldSpec],
    saved_settings: &HashMap<String, String>,
    draft_settings: &HashMap<String, String>,
) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for field in fields {
        if field.is_secret {
            continue;
        }
        if let Some(def) = field.default_value.as_deref().filter(|s| !s.is_empty()) {
            out.insert(field.key.clone(), def.to_string());
        }
    }
    for (k, v) in saved_settings {
        out.insert(k.clone(), v.clone());
    }
    for (k, v) in draft_settings {
        out.insert(k.clone(), v.clone());
    }
    out
}

#[uniffi::export]
pub fn sh_set_media_is_field_visible(
    show_when: Option<HashMap<String, String>>,
    settings: HashMap<String, String>,
) -> bool {
    is_field_visible_ref(show_when.as_ref(), &settings)
}

fn is_field_visible_ref(
    show_when: Option<&HashMap<String, String>>,
    settings: &HashMap<String, String>,
) -> bool {
    let Some(conditions) = show_when else {
        return true;
    };
    if conditions.is_empty() {
        return true;
    }
    for (key, expected) in conditions {
        let actual = settings.get(key).map(String::as_str).unwrap_or("");
        if actual != expected.as_str() {
            return false;
        }
    }
    true
}

#[uniffi::export]
pub fn sh_set_media_visible_field_indices(
    fields: Vec<ShSetMediaFieldSpec>,
    settings: HashMap<String, String>,
) -> Vec<u32> {
    fields
        .iter()
        .enumerate()
        .filter(|(_, f)| is_field_visible_ref(f.show_when.as_ref(), &settings))
        .map(|(i, _)| i as u32)
        .collect()
}

fn active_provider_index_ref(
    capability: &str,
    providers: &[ShSetMediaProviderInput],
    defaults: &HashMap<String, String>,
) -> Option<u32> {
    let matching: Vec<(usize, &ShSetMediaProviderInput)> = providers
        .iter()
        .enumerate()
        .filter(|(_, p)| p.capabilities.iter().any(|c| c == capability))
        .collect();
    if let Some(def_id) = defaults.get(capability).filter(|s| !s.is_empty())
        && let Some((idx, _)) = matching
            .iter()
            .find(|(_, p)| p.id == *def_id && p.available && p.enabled && !p.coming_soon)
    {
        return Some(*idx as u32);
    }
    matching
        .iter()
        .find(|(_, p)| p.available && p.enabled && !p.coming_soon)
        .map(|(idx, _)| *idx as u32)
}

#[uniffi::export]
pub fn sh_set_media_active_provider_index(
    capability: String,
    providers: Vec<ShSetMediaProviderInput>,
    defaults: HashMap<String, String>,
) -> Option<u32> {
    active_provider_index_ref(&capability, &providers, &defaults)
}

#[uniffi::export]
pub fn sh_set_media_capability_groups(
    known_capabilities: Vec<String>,
    providers: Vec<ShSetMediaProviderInput>,
    defaults: HashMap<String, String>,
) -> Vec<ShSetMediaCapabilityGroupPlan> {
    let mut seen = HashSet::new();
    let mut ordered = Vec::new();
    for cap in known_capabilities {
        if seen.insert(cap.clone()) {
            ordered.push(cap);
        }
    }
    for p in &providers {
        for cap in &p.capabilities {
            if seen.insert(cap.clone()) {
                ordered.push(cap.clone());
            }
        }
    }
    let mut out = Vec::new();
    for cap in ordered {
        let provider_indices: Vec<u32> = providers
            .iter()
            .enumerate()
            .filter(|(_, p)| p.capabilities.iter().any(|c| c == &cap))
            .map(|(i, _)| i as u32)
            .collect();
        if provider_indices.is_empty() {
            continue;
        }
        let active_index = active_provider_index_ref(&cap, &providers, &defaults);
        let explicit = defaults.get(&cap).filter(|s| !s.is_empty()).cloned();
        let selected_id =
            explicit.or_else(|| active_index.map(|i| providers[i as usize].id.clone()));
        out.push(ShSetMediaCapabilityGroupPlan {
            label: sh_set_media_capability_label(cap.clone()),
            capability: cap,
            provider_indices,
            active_index,
            selected_id,
        });
    }
    out
}

#[uniffi::export]
pub fn sh_set_media_provider_status(
    available: bool,
    enabled: bool,
    coming_soon: bool,
) -> ShSetMediaProviderStatus {
    if coming_soon {
        return ShSetMediaProviderStatus {
            tone: "neutral".into(),
            label: "Coming soon".into(),
        };
    }
    if !enabled {
        return ShSetMediaProviderStatus {
            tone: "neutral".into(),
            label: "Disabled".into(),
        };
    }
    if available {
        return ShSetMediaProviderStatus {
            tone: "done".into(),
            label: "Connected".into(),
        };
    }
    ShSetMediaProviderStatus {
        tone: "human".into(),
        label: "Not configured".into(),
    }
}

#[uniffi::export]
pub fn sh_set_media_has_dirty_changes(
    fields: Vec<ShSetMediaFieldSpec>,
    saved_settings: HashMap<String, String>,
    draft_settings: HashMap<String, String>,
    draft_secrets: HashMap<String, String>,
) -> bool {
    if draft_secrets.values().any(|v| !v.trim().is_empty()) {
        return true;
    }
    if draft_settings.is_empty() {
        return false;
    }
    let empty = HashMap::new();
    let saved = effective_settings_ref(&fields, &saved_settings, &empty);
    let current = effective_settings_ref(&fields, &saved_settings, &draft_settings);
    for field in &fields {
        if field.is_secret {
            continue;
        }
        let a = current.get(&field.key).map(String::as_str).unwrap_or("");
        let b = saved.get(&field.key).map(String::as_str).unwrap_or("");
        if a != b {
            return true;
        }
    }
    false
}

#[uniffi::export]
pub fn sh_set_media_build_provider_patch(
    fields: Vec<ShSetMediaFieldSpec>,
    saved_settings: HashMap<String, String>,
    draft_settings: HashMap<String, String>,
    draft_secrets: HashMap<String, String>,
) -> ShSetMediaProviderPatch {
    let merged = effective_settings_ref(&fields, &saved_settings, &draft_settings);
    let mut settings = HashMap::new();
    let mut secrets = HashMap::new();
    for field in &fields {
        if field.is_secret {
            let trimmed = draft_secrets
                .get(&field.key)
                .map(|s| s.trim())
                .unwrap_or("");
            if !trimmed.is_empty() {
                secrets.insert(field.key.clone(), trimmed.to_string());
            }
        } else if let Some(val) = merged.get(&field.key) {
            settings.insert(field.key.clone(), val.clone());
        }
    }
    ShSetMediaProviderPatch {
        secrets: if secrets.is_empty() {
            None
        } else {
            Some(secrets)
        },
        settings,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gemini_fields() -> Vec<ShSetMediaFieldSpec> {
        vec![
            ShSetMediaFieldSpec {
                key: "backend".into(),
                is_secret: false,
                default_value: Some("gemini_api".into()),
                show_when: None,
            },
            ShSetMediaFieldSpec {
                key: "api_key".into(),
                is_secret: true,
                default_value: None,
                show_when: Some(HashMap::from([("backend".into(), "gemini_api".into())])),
            },
            ShSetMediaFieldSpec {
                key: "project".into(),
                is_secret: false,
                default_value: None,
                show_when: Some(HashMap::from([("backend".into(), "vertex_ai".into())])),
            },
            ShSetMediaFieldSpec {
                key: "location".into(),
                is_secret: false,
                default_value: Some("us-central1".into()),
                show_when: Some(HashMap::from([("backend".into(), "vertex_ai".into())])),
            },
            ShSetMediaFieldSpec {
                key: "model".into(),
                is_secret: false,
                default_value: Some("auto".into()),
                show_when: None,
            },
        ]
    }

    #[test]
    fn effective_settings_visibility_and_dirty_patch() {
        let fields = gemini_fields();
        let eff = sh_set_media_effective_settings(fields.clone(), HashMap::new(), HashMap::new());
        assert_eq!(eff["backend"], "gemini_api");
        assert_eq!(eff["location"], "us-central1");
        assert_eq!(
            sh_set_media_visible_field_indices(fields.clone(), eff),
            vec![0, 1, 4]
        );

        let vertex = sh_set_media_effective_settings(
            fields.clone(),
            HashMap::new(),
            HashMap::from([("backend".into(), "vertex_ai".into())]),
        );
        assert_eq!(
            sh_set_media_visible_field_indices(fields.clone(), vertex),
            vec![0, 2, 3, 4]
        );

        assert!(!sh_set_media_has_dirty_changes(
            fields.clone(),
            HashMap::new(),
            HashMap::from([("model".into(), "auto".into())]),
            HashMap::from([("api_key".into(), "   ".into())]),
        ));
        assert!(sh_set_media_has_dirty_changes(
            fields.clone(),
            HashMap::new(),
            HashMap::new(),
            HashMap::from([("api_key".into(), "AIza-123".into())]),
        ));

        let patch = sh_set_media_build_provider_patch(
            fields,
            HashMap::new(),
            HashMap::from([("model".into(), "lyria-3.5".into())]),
            HashMap::from([("api_key".into(), "  AIza-123  ".into())]),
        );
        assert_eq!(patch.settings["model"], "lyria-3.5");
        assert_eq!(
            patch.secrets,
            Some(HashMap::from([("api_key".into(), "AIza-123".into())]))
        );
    }

    #[test]
    fn active_provider_and_status() {
        let providers = vec![
            ShSetMediaProviderInput {
                id: "gemini".into(),
                capabilities: vec!["music".into(), "video".into()],
                available: true,
                enabled: true,
                coming_soon: false,
                settings: HashMap::new(),
                fields: vec![],
            },
            ShSetMediaProviderInput {
                id: "local-mlx".into(),
                capabilities: vec!["music".into()],
                available: false,
                enabled: false,
                coming_soon: true,
                settings: HashMap::new(),
                fields: vec![],
            },
        ];
        let defaults = HashMap::from([("music".into(), "local-mlx".into())]);
        assert_eq!(
            sh_set_media_active_provider_index("music".into(), providers.clone(), defaults.clone()),
            Some(0)
        );
        let groups = sh_set_media_capability_groups(
            vec!["image".into(), "music".into(), "video".into()],
            providers,
            defaults,
        );
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].capability, "music");
        assert_eq!(groups[0].provider_indices, vec![0, 1]);
        assert_eq!(
            sh_set_media_provider_status(false, false, true).label,
            "Coming soon"
        );
    }
}
