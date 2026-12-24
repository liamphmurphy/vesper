//! Lenient parsing for Quick Capture & send picker options (`Model/CaptureOptions.swift`).

use serde_json::Value;

use super::common::is_uuid;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShBrPersonaSummary {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShBrPersonaList {
    pub personas: Vec<ShBrPersonaSummary>,
    pub default_persona_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShBrChatSummary {
    pub id: String,
    pub title: String,
}

/// Parses `GET /api/v1/personas` JSON bytes leniently.
#[uniffi::export]
pub fn sh_br_capture_options_parse_personas(data: Vec<u8>) -> ShBrPersonaList {
    let Ok(val) = serde_json::from_slice::<Value>(&data) else {
        return ShBrPersonaList {
            personas: vec![],
            default_persona_id: String::new(),
        };
    };
    let Some(root) = val.as_object() else {
        return ShBrPersonaList {
            personas: vec![],
            default_persona_id: String::new(),
        };
    };
    let personas: Vec<ShBrPersonaSummary> = root
        .get("personas")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let obj = item.as_object()?;
                    let id = obj.get("id")?.as_str()?;
                    let name = obj.get("name")?.as_str()?;
                    if !is_uuid(id) || name.trim().is_empty() {
                        return None;
                    }
                    Some(ShBrPersonaSummary {
                        id: id.to_string(),
                        name: name.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let def = root
        .get("default_persona_id")
        .and_then(Value::as_str)
        .unwrap_or("");
    let default_persona_id = if personas.iter().any(|p| p.id == def) {
        def.to_string()
    } else {
        String::new()
    };

    ShBrPersonaList {
        personas,
        default_persona_id,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_personas_leniently() {
        let id = "11111111-1111-4111-8111-111111111111";
        let raw_p = format!(
            r#"{{"personas":[{{"id":"{id}","name":"Ada"}},{{"id":"bad","name":"x"}}],"default_persona_id":"{id}"}}"#
        );
        let list = sh_br_capture_options_parse_personas(raw_p.into_bytes());
        assert_eq!(
            list.personas,
            vec![ShBrPersonaSummary {
                id: id.into(),
                name: "Ada".into()
            }]
        );
        assert_eq!(list.default_persona_id, id);
    }
}
