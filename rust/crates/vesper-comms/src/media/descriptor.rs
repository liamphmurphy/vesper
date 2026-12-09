//! Media provider descriptor and configuration schema types.
//! Ported from `server/internal/media/descriptor.go`.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::provider::Capability;

/// One selectable choice for a `select` or `segmented` field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldOption {
    pub value: String,
    pub label: String,
}

impl FieldOption {
    pub fn new(value: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            label: label.into(),
        }
    }
}

/// Describes one configuration input so Settings can render providers
/// dynamically without hardcoding vendor forms.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldSpec {
    pub key: String,
    pub label: String,
    /// `"text"` | `"secret"` | `"select"` | `"segmented"`.
    pub kind: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub required: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub default: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub placeholder: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub help: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<FieldOption>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub show_when: HashMap<String, String>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// Advertises a registered media provider's identity, capabilities, and
/// configuration schema.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Descriptor {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub capabilities: Vec<Capability>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub coming_soon: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<FieldSpec>,
}

impl Descriptor {
    /// Reports whether the provider advertises `cap`.
    pub fn supports(&self, cap: Capability) -> bool {
        self.capabilities.contains(&cap)
    }
}

/// Carries decrypted configuration into a provider factory.
#[derive(Debug, Clone, Default)]
pub struct ResolvedConfig {
    pub settings: HashMap<String, String>,
    pub secrets: HashMap<String, String>,
}

impl ResolvedConfig {
    /// Returns the configured value for `key`, or the field's default.
    pub fn setting(&self, desc: &Descriptor, key: &str) -> String {
        if let Some(v) = self.settings.get(key)
            && !v.is_empty()
        {
            return v.clone();
        }
        for f in &desc.fields {
            if f.key == key {
                return f.default.clone();
            }
        }
        String::new()
    }
}
