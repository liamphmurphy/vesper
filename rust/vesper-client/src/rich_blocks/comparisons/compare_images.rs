//! `compare-images`: before/after image comparison slider resolving Library UUIDs, attachment
//! UUIDs, or `/api/v1/` API paths.

use super::json;
use crate::rich_blocks::RbError;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbCompareImagesRef {
    pub raw: String,
    pub primary_path: String,
    pub fallback_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RbCompareImagesSpec {
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub before: RbCompareImagesRef,
    pub after: RbCompareImagesRef,
    pub before_label: String,
    pub after_label: String,
}

#[uniffi::export]
pub fn parse_rb_compare_images(source: String) -> Result<RbCompareImagesSpec, RbError> {
    let obj = json::object(&source, "This compare-images block isn't valid JSON.")?;

    let Some(before) = json::trimmed_string(obj.get("before")).and_then(|s| resolve_image_ref(&s))
    else {
        return Err(RbError::invalid(
            "compare-images needs a valid 'before' image reference (Library item ID, attachment ID, or /api/v1/ path).",
        ));
    };

    let Some(after) = json::trimmed_string(obj.get("after")).and_then(|s| resolve_image_ref(&s))
    else {
        return Err(RbError::invalid(
            "compare-images needs a valid 'after' image reference (Library item ID, attachment ID, or /api/v1/ path).",
        ));
    };

    let before_label = json::trimmed_string(obj.get("beforeLabel"))
        .or_else(|| json::trimmed_string(obj.get("before_label")))
        .unwrap_or_else(|| "Before".into());
    let after_label = json::trimmed_string(obj.get("afterLabel"))
        .or_else(|| json::trimmed_string(obj.get("after_label")))
        .unwrap_or_else(|| "After".into());

    Ok(RbCompareImagesSpec {
        title: json::trimmed_string(obj.get("title")),
        subtitle: json::trimmed_string(obj.get("subtitle")),
        before,
        after,
        before_label,
        after_label,
    })
}

fn resolve_image_ref(raw: &str) -> Option<RbCompareImagesRef> {
    let trimmed = json::trim(raw);
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with("/api/v1/") {
        return Some(RbCompareImagesRef {
            raw: trimmed.to_string(),
            primary_path: trimmed.to_string(),
            fallback_path: None,
        });
    }
    let lower = trimmed.to_lowercase();
    if lower.starts_with("library:") {
        let id = trimmed["library:".len()..].trim_matches(char::is_whitespace);
        if !json::is_uuid(id) {
            return None;
        }
        return Some(RbCompareImagesRef {
            raw: trimmed.to_string(),
            primary_path: format!("/api/v1/library/{}/content", id.to_lowercase()),
            fallback_path: None,
        });
    }
    if lower.starts_with("attachment:") {
        let id = trimmed["attachment:".len()..].trim_matches(char::is_whitespace);
        if !json::is_uuid(id) {
            return None;
        }
        return Some(RbCompareImagesRef {
            raw: trimmed.to_string(),
            primary_path: format!("/api/v1/chat-attachments/{}/content", id.to_lowercase()),
            fallback_path: None,
        });
    }
    if json::is_uuid(trimmed) {
        let id = trimmed.to_lowercase();
        return Some(RbCompareImagesRef {
            raw: trimmed.to_string(),
            primary_path: format!("/api/v1/library/{id}/content"),
            fallback_path: Some(format!("/api/v1/chat-attachments/{id}/content")),
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_uuid_attachment_library_and_api_paths() {
        let json = r#"{
            "title": "Redesign v1 vs v2",
            "before": "01a20488-bd7d-7ce0-836c-fdcdea552bb3",
            "after": "attachment:01a20488-bd7d-7ce0-836c-fdcdea552bb4",
            "beforeLabel": "Old",
            "afterLabel": "New"
        }"#;
        let spec = parse_rb_compare_images(json.into()).unwrap();
        assert_eq!(spec.title.as_deref(), Some("Redesign v1 vs v2"));
        assert_eq!(
            spec.before.primary_path,
            "/api/v1/library/01a20488-bd7d-7ce0-836c-fdcdea552bb3/content"
        );
        assert_eq!(
            spec.before.fallback_path.as_deref(),
            Some("/api/v1/chat-attachments/01a20488-bd7d-7ce0-836c-fdcdea552bb3/content")
        );
        assert_eq!(
            spec.after.primary_path,
            "/api/v1/chat-attachments/01a20488-bd7d-7ce0-836c-fdcdea552bb4/content"
        );
        assert_eq!(spec.after.fallback_path, None);
        assert_eq!(spec.before_label, "Old");
        assert_eq!(spec.after_label, "New");

        let json2 = r#"{
            "before": "LIBRARY:01A20488-BD7D-7CE0-836C-FDCDEA552BB3",
            "after": "/api/v1/custom/img.png",
            "before_label": "V1",
            "after_label": "V2"
        }"#;
        let spec2 = parse_rb_compare_images(json2.into()).unwrap();
        assert_eq!(
            spec2.before.primary_path,
            "/api/v1/library/01a20488-bd7d-7ce0-836c-fdcdea552bb3/content"
        );
        assert_eq!(spec2.after.primary_path, "/api/v1/custom/img.png");
        assert_eq!(spec2.before_label, "V1");
        assert_eq!(spec2.after_label, "V2");
    }

    #[test]
    fn rejects_invalid_refs_and_json() {
        assert_eq!(
            parse_rb_compare_images("not json".into()).unwrap_err(),
            RbError::invalid("This compare-images block isn't valid JSON.")
        );
        assert_eq!(
            parse_rb_compare_images(r#"{"before":"bad","after":"/api/v1/ok"}"#.into()).unwrap_err(),
            RbError::invalid(
                "compare-images needs a valid 'before' image reference (Library item ID, attachment ID, or /api/v1/ path)."
            )
        );
        assert_eq!(
            parse_rb_compare_images(r#"{"before":"/api/v1/ok","after":"bad"}"#.into()).unwrap_err(),
            RbError::invalid(
                "compare-images needs a valid 'after' image reference (Library item ID, attachment ID, or /api/v1/ path)."
            )
        );
    }
}
