//! Quick Look filename sanitization and index clamping (`QuickLookLogic.swift`).

const GENERIC_CONTENT_LEAF: &str = "content";

/// Clamps an optional preview index into `[0, count - 1]`, or `0` when empty/none.
#[uniffi::export]
pub fn sh_nav_quicklook_clamp_index(index: Option<i64>, count: i64) -> i64 {
    if count <= 0 {
        return 0;
    }
    let Some(idx) = index else {
        return 0;
    };
    idx.clamp(0, count - 1)
}

fn sanitize_component(raw: Option<&str>) -> Option<String> {
    let raw = raw?;
    let normalized = raw.replace('\\', "/");
    let leaf = normalized.split('/').rfind(|s| !s.is_empty()).unwrap_or("");
    let stripped: String = leaf
        .replace(':', "-")
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    let trimmed = stripped.trim().trim_matches('.');
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn path_extension(name: &str) -> &str {
    match name.rfind('.') {
        Some(dot) if dot > 0 && dot + 1 < name.len() => &name[dot + 1..],
        _ => "",
    }
}

fn sanitize_extension(raw: &str) -> String {
    raw.chars().filter(|c| c.is_ascii_alphanumeric()).collect()
}

/// Produces a safe local filename for a Quick Look preview item.
#[uniffi::export]
pub fn sh_nav_quicklook_safe_filename(
    filename: Option<String>,
    fallback_title: String,
    url_path_component: Option<String>,
    preferred_extension: Option<String>,
) -> String {
    let leaf = match url_path_component.as_deref() {
        Some(GENERIC_CONTENT_LEAF) => None,
        other => other,
    };
    let candidates = [filename.as_deref(), leaf, Some(fallback_title.as_str())];
    let mut base = String::new();
    for cand in candidates {
        if let Some(sanitized) = sanitize_component(cand) {
            base = sanitized;
            break;
        }
    }
    if base.is_empty() {
        base = "Preview".to_string();
    }

    if path_extension(&base).is_empty()
        && let Some(ext) = preferred_extension
    {
        let trimmed = ext.trim_matches(|c| c == '.' || c == ' ');
        if !trimmed.is_empty() {
            base.push('.');
            base.push_str(&sanitize_extension(trimmed));
        }
    }
    base.chars().take(180).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_and_safe_filename() {
        assert_eq!(sh_nav_quicklook_clamp_index(None, 5), 0);
        assert_eq!(sh_nav_quicklook_clamp_index(Some(9), 5), 4);
        assert_eq!(sh_nav_quicklook_clamp_index(Some(-2), 5), 0);
        assert_eq!(sh_nav_quicklook_clamp_index(Some(1), 0), 0);

        assert_eq!(
            sh_nav_quicklook_safe_filename(
                None,
                "Design Spec".into(),
                Some("content".into()),
                Some(".pdf".into())
            ),
            "Design Spec.pdf"
        );
        assert_eq!(
            sh_nav_quicklook_safe_filename(
                Some("../dir/a:b.png".into()),
                "Fallback".into(),
                None,
                Some("jpg".into())
            ),
            "a-b.png"
        );
    }
}
