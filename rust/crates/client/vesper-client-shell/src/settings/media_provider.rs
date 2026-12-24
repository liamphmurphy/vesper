//! Schema-driven media provider helpers (`MediaProviderHelpers.swift`).

use std::collections::HashMap;

/// Flattened media field descriptor for FFI.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetMediaFieldSpec {
    pub key: String,
    pub is_secret: bool,
    pub default_value: Option<String>,
    pub show_when: Option<HashMap<String, String>>,
}

/// Patch payload for `PUT /media/providers/{id}`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetMediaProviderPatch {
    pub secrets: Option<HashMap<String, String>>,
    pub settings: HashMap<String, String>,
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
    fn builds_provider_patch() {
        let fields = gemini_fields();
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
}
