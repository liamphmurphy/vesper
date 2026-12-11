//! iOS Share Extension URL filtering, content normalization, saved-link request construction,
//! and upload filename sanitization (`CompanionShareLogic.swift`).

use std::collections::HashSet;

use super::live_activity::CcCompApiCall;

const MAX_TITLE: usize = 120;

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcCompSharedContent {
    pub urls: Vec<String>,
    pub text: String,
    pub title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum CcCompSavedLinkResult {
    Ok { call: CcCompApiCall },
    Err { message: String },
}

pub(crate) fn is_http_url(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

/// Extracts the host portion of an `http://` or `https://` URL, if non-empty.
pub(crate) fn extract_http_host(raw: &str) -> Option<String> {
    let rest = if raw.len() >= 8 && raw[..8].eq_ignore_ascii_case("https://") {
        &raw[8..]
    } else if raw.len() >= 7 && raw[..7].eq_ignore_ascii_case("http://") {
        &raw[7..]
    } else {
        return None;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority.rsplit('@').next().unwrap_or("");
    if host_port.is_empty() {
        return None;
    }
    let host = if let Some(bracketed) = host_port.strip_prefix('[') {
        bracketed.split(']').next().unwrap_or("")
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    if host.is_empty() {
        None
    } else {
        Some(host.to_string())
    }
}

#[uniffi::export]
pub fn cc_comp_share_web_urls(urls: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for url in urls {
        if is_http_url(&url) && seen.insert(url.clone()) {
            out.push(url);
        }
    }
    out
}

#[uniffi::export]
pub fn cc_comp_share_normalize(content: CcCompSharedContent) -> CcCompSharedContent {
    let mut result = CcCompSharedContent {
        urls: cc_comp_share_web_urls(content.urls),
        text: content.text,
        title: content.title,
    };
    let trimmed = result.text.trim();
    if result.urls.is_empty()
        && !trimmed.chars().any(|c| c.is_whitespace())
        && is_http_url(trimmed)
        && extract_http_host(trimmed).is_some()
    {
        result.urls = vec![trimmed.to_string()];
        result.text = String::new();
    }
    result
}

#[uniffi::export]
pub fn cc_comp_share_prefilled_text(content: CcCompSharedContent) -> String {
    let mut parts: Vec<String> = Vec::new();
    let text = content.text.trim();
    if !text.is_empty() {
        parts.push(text.to_string());
    }
    for url in cc_comp_share_web_urls(content.urls) {
        if !text.contains(&url) {
            parts.push(url);
        }
    }
    parts.join("\n\n")
}

#[uniffi::export]
pub fn cc_comp_share_suggested_link_title(content: CcCompSharedContent) -> String {
    if let Some(title) = content.title.as_deref() {
        let trimmed = title.trim();
        if !trimmed.is_empty() {
            return trimmed.chars().take(MAX_TITLE).collect();
        }
    }
    let web = cc_comp_share_web_urls(content.urls);
    let Some(first) = web.first() else {
        return String::new();
    };
    let host = extract_http_host(first).unwrap_or_else(|| first.clone());
    host.strip_prefix("www.").unwrap_or(&host).to_string()
}

#[uniffi::export]
pub fn cc_comp_share_saved_link_request(
    url: String,
    title: String,
    comment: String,
) -> CcCompSavedLinkResult {
    if !is_http_url(&url) {
        return CcCompSavedLinkResult::Err {
            message: "Only web links can be saved.".to_string(),
        };
    }
    let trimmed_title = title.trim();
    let fallback_title = extract_http_host(&url).unwrap_or_else(|| url.clone());
    let note_title: String = if trimmed_title.is_empty() {
        fallback_title
    } else {
        trimmed_title.to_string()
    }
    .chars()
    .take(MAX_TITLE)
    .collect();

    let label = note_title.replace('[', "(").replace(']', ")");
    let mut body = format!("[{label}]({url})");
    let note = comment.trim();
    if !note.is_empty() {
        body.push_str("\n\n");
        body.push_str(note);
    }

    let payload = serde_json::json!({
        "title": note_title,
        "body_md": body,
        "properties": { "url": url },
    });
    CcCompSavedLinkResult::Ok {
        call: CcCompApiCall {
            method: "POST".to_string(),
            path: "/api/v1/knowledge/capture".to_string(),
            body_json: payload.to_string(),
        },
    }
}

#[uniffi::export]
pub fn cc_comp_share_sanitized_upload_filename(
    preferred_name: String,
    original_file_name: String,
    mime: String,
) -> String {
    let trimmed = preferred_name.trim();
    if trimmed.is_empty() {
        return original_file_name;
    }
    let safe = trimmed.replace(['/', '\\'], "-");
    let safe = safe.trim();
    if safe.is_empty() || safe.chars().all(|c| c == '.') {
        return original_file_name;
    }
    let ext = preferred_upload_extension(&original_file_name, &mime);
    if ext.is_empty() {
        return safe.to_string();
    }
    let lower = safe.to_ascii_lowercase();
    if (ext == "jpg" || ext == "jpeg") && (lower.ends_with(".jpg") || lower.ends_with(".jpeg")) {
        return safe.to_string();
    }
    if lower.ends_with(&format!(".{ext}")) {
        return safe.to_string();
    }
    format!("{safe}.{ext}")
}

#[uniffi::export]
pub fn cc_comp_share_jpeg_filename(base_name: String) -> String {
    let trimmed = base_name.trim().replace('/', "-");
    let stem = deleting_path_extension(&trimmed);
    if stem.is_empty() {
        "photo.jpg".to_string()
    } else {
        format!("{stem}.jpg")
    }
}

pub(crate) fn path_extension(path: &str) -> &str {
    let file_name = path.rsplit('/').next().unwrap_or(path);
    match file_name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => ext,
        _ => "",
    }
}

fn deleting_path_extension(name: &str) -> &str {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => stem,
        _ => name,
    }
}

fn preferred_upload_extension(original_file_name: &str, mime: &str) -> String {
    let from_name = path_extension(original_file_name)
        .trim()
        .to_ascii_lowercase();
    if !from_name.is_empty() {
        return from_name;
    }
    match mime.trim().to_ascii_lowercase().as_str() {
        "image/jpeg" | "image/jpg" => "jpg".to_string(),
        "image/png" => "png".to_string(),
        "image/heic" => "heic".to_string(),
        "image/heif" => "heif".to_string(),
        "image/webp" => "webp".to_string(),
        "image/gif" => "gif".to_string(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefilled_text_adds_links_not_already_in_text() {
        assert_eq!(
            cc_comp_share_prefilled_text(CcCompSharedContent {
                urls: vec![
                    "https://example.com/a".to_string(),
                    "file:///tmp/x.png".to_string(),
                ],
                text: " Worth reading ".to_string(),
                title: None,
            }),
            "Worth reading\n\nhttps://example.com/a"
        );
        assert_eq!(
            cc_comp_share_prefilled_text(CcCompSharedContent {
                urls: vec!["https://example.com/a".to_string()],
                text: "see https://example.com/a".to_string(),
                title: None,
            }),
            "see https://example.com/a"
        );
    }

    #[test]
    fn normalized_treats_bare_link_as_link() {
        let shared = cc_comp_share_normalize(CcCompSharedContent {
            urls: vec![],
            text: " https://example.com/x \n".to_string(),
            title: None,
        });
        assert_eq!(shared.urls, vec!["https://example.com/x".to_string()]);
        assert_eq!(shared.text, "");

        let prose = cc_comp_share_normalize(CcCompSharedContent {
            urls: vec!["file:///tmp/a".to_string()],
            text: "read https://example.com".to_string(),
            title: None,
        });
        assert!(prose.urls.is_empty());
        assert_eq!(prose.text, "read https://example.com");
    }

    #[test]
    fn suggested_link_title_and_saved_link_request() {
        assert_eq!(
            cc_comp_share_suggested_link_title(CcCompSharedContent {
                urls: vec!["https://www.example.com/a".to_string()],
                text: String::new(),
                title: Some("  A Page ".to_string()),
            }),
            "A Page"
        );
        assert_eq!(
            cc_comp_share_suggested_link_title(CcCompSharedContent {
                urls: vec!["https://www.example.com/a".to_string()],
                text: String::new(),
                title: None,
            }),
            "example.com"
        );

        let res = cc_comp_share_saved_link_request(
            "https://example.com/post?id=1".to_string(),
            "A [great] post".to_string(),
            " later ".to_string(),
        );
        match res {
            CcCompSavedLinkResult::Ok { call } => {
                assert_eq!(call.path, "/api/v1/knowledge/capture");
                let body: serde_json::Value = serde_json::from_str(&call.body_json).unwrap();
                assert_eq!(body["title"], "A [great] post");
                assert_eq!(
                    body["body_md"],
                    "[A (great) post](https://example.com/post?id=1)\n\nlater"
                );
                assert_eq!(body["properties"]["url"], "https://example.com/post?id=1");
            }
            CcCompSavedLinkResult::Err { .. } => panic!("expected ok"),
        }

        assert!(matches!(
            cc_comp_share_saved_link_request(
                "file:///etc/hosts".to_string(),
                String::new(),
                String::new()
            ),
            CcCompSavedLinkResult::Err { .. }
        ));
    }

    #[test]
    fn sanitized_upload_filename_and_jpeg_filename() {
        assert_eq!(
            cc_comp_share_sanitized_upload_filename(
                " whiteboard/notes ".to_string(),
                "photo-20261206-120000.jpg".to_string(),
                "image/jpeg".to_string(),
            ),
            "whiteboard-notes.jpg"
        );
        assert_eq!(
            cc_comp_share_sanitized_upload_filename(
                "diagram\\v2".to_string(),
                "capture.png".to_string(),
                "image/png".to_string(),
            ),
            "diagram-v2.png"
        );
        assert_eq!(
            cc_comp_share_sanitized_upload_filename(
                "receipt.jpeg".to_string(),
                "photo.jpg".to_string(),
                "image/jpeg".to_string(),
            ),
            "receipt.jpeg"
        );
        assert_eq!(
            cc_comp_share_sanitized_upload_filename(
                "sketch".to_string(),
                "untitled".to_string(),
                "image/heic".to_string(),
            ),
            "sketch.heic"
        );
        assert_eq!(
            cc_comp_share_sanitized_upload_filename(
                "...".to_string(),
                "photo-1.jpg".to_string(),
                "image/jpeg".to_string(),
            ),
            "photo-1.jpg"
        );
        assert_eq!(
            cc_comp_share_jpeg_filename("IMG_1.HEIC".to_string()),
            "IMG_1.jpg"
        );
        assert_eq!(cc_comp_share_jpeg_filename(" ".to_string()), "photo.jpg");
    }
}
