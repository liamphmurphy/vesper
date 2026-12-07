//! Knowledge API path/query/embed/review/attachment helper logic.
//! Mirrors helper logic in `macos/Sources/VesperCore/Native/KnowledgeAPI.swift`.

use crate::domains::knowledge::core::types::{
    KnowledgeEmbedWire, QueryItemDto, percent_encode_unreserved,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

// MARK: - Audience & Page Kind Normalization

pub fn normalize_audience(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "shared" => "shared",
        "agent" => "agent",
        _ => "private",
    }
}

pub fn normalize_page_kind(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "sheet" => "sheet",
        "deck" => "deck",
        "design" => "design",
        _ => "document",
    }
}

// MARK: - Embed Classification

#[derive(Debug, Clone, Deserialize)]
pub struct EmbedClassifyInput {
    #[serde(rename = "ref")]
    pub ref_val: String,
    pub kind: String,
    pub title: Option<String>,
    pub markdown: Option<String>,
    pub url: Option<String>,
    pub content_type: Option<String>,
    pub available: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EmbedClassificationOutput {
    pub is_image: bool,
    pub is_video: bool,
    pub is_audio: bool,
    pub is_pdf: bool,
    pub is_file: bool,
    pub has_inline_preview: bool,
}

fn path_extension_lower(s: &str) -> String {
    let last_seg = s.rsplit('/').next().unwrap_or(s);
    // Strip trailing dots/whitespace? NSString.pathExtension finds the last '.' not at index 0.
    let trimmed = last_seg.trim_end_matches('/');
    if let Some(dot) = trimmed.rfind('.')
        && dot > 0
        && dot + 1 < trimmed.len()
    {
        return trimmed[dot + 1..].to_ascii_lowercase();
    }
    String::new()
}

fn lowercase_filename_extension(embed: &EmbedClassifyInput) -> String {
    let candidate = match embed.title.as_deref() {
        Some(t) if !t.is_empty() => t,
        _ => embed.ref_val.as_str(),
    };
    let base = candidate.split('#').next().unwrap_or(candidate);
    let ext = path_extension_lower(base);
    if !ext.is_empty() {
        return ext;
    }
    if let Some(url) = embed.url.as_deref() {
        return path_extension_lower(url);
    }
    String::new()
}

pub fn classify_embed(embed: &EmbedClassifyInput) -> EmbedClassificationOutput {
    let has_url = embed.available && embed.url.as_deref().is_some_and(|u| !u.is_empty());
    let ct = embed
        .content_type
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase();
    let kind_lower = embed.kind.to_ascii_lowercase();
    let ext = lowercase_filename_extension(embed);

    let is_image = has_url
        && (ct.starts_with("image/")
            || kind_lower == "image"
            || matches!(
                ext.as_str(),
                "png"
                    | "jpg"
                    | "jpeg"
                    | "gif"
                    | "webp"
                    | "svg"
                    | "heic"
                    | "heif"
                    | "avif"
                    | "bmp"
                    | "tiff"
                    | "tif"
                    | "ico"
            ));

    let is_video = has_url
        && (ct.starts_with("video/")
            || kind_lower == "video"
            || matches!(ext.as_str(), "mp4" | "mov" | "m4v" | "webm" | "mkv" | "avi"));

    let is_audio = has_url
        && (ct.starts_with("audio/")
            || kind_lower == "audio"
            || matches!(
                ext.as_str(),
                "mp3" | "m4a" | "m4b" | "wav" | "flac" | "ogg" | "opus" | "aac" | "aiff" | "aif"
            ));

    let is_pdf = has_url && (ct.contains("pdf") || ext == "pdf");
    let is_file = has_url && kind_lower == "file";

    let has_inline_preview = is_image
        || is_video
        || is_audio
        || is_pdf
        || is_file
        || (embed.available && embed.markdown.as_deref().is_some_and(|m| !m.is_empty()));

    EmbedClassificationOutput {
        is_image,
        is_video,
        is_audio,
        is_pdf,
        is_file,
        has_inline_preview,
    }
}

// MARK: - Pending Review Change Indices

#[derive(Debug, Clone, Deserialize)]
pub struct PendingChangeIndicesInput {
    pub changes: Vec<Value>,
}

pub fn pending_change_indices(changes: &[Value]) -> Vec<i64> {
    changes
        .iter()
        .enumerate()
        .filter_map(|(offset, change)| {
            let state = change
                .get("state")
                .and_then(Value::as_str)
                .unwrap_or("pending")
                .to_ascii_lowercase();
            if state != "pending" {
                return None;
            }
            let idx = change
                .get("index")
                .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
                .unwrap_or(offset as i64);
            Some(idx)
        })
        .collect()
}

// MARK: - Attachment & Asset Helpers

pub fn attachment_usage_summary(usage_count: i64) -> String {
    match usage_count {
        0 => "Orphaned".to_string(),
        1 => "Used in 1 doc".to_string(),
        n => format!("Used in {n} docs"),
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct AttachmentEmbedInput {
    #[serde(rename = "ref")]
    pub ref_val: String,
    pub filename: String,
    pub title: String,
    pub url: String,
    pub content_type: String,
}

pub fn attachment_as_embed(input: &AttachmentEmbedInput) -> KnowledgeEmbedWire {
    let title = if input.filename.is_empty() {
        input.title.clone()
    } else {
        input.filename.clone()
    };
    KnowledgeEmbedWire {
        ref_val: format!("![[{}]]", input.ref_val),
        kind: "file".to_string(),
        title: Some(title),
        markdown: None,
        url: Some(input.url.clone()),
        content_type: Some(input.content_type.clone()),
        available: true,
        data: None,
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct UploadedAssetEmbedInput {
    #[serde(rename = "ref")]
    pub ref_val: String,
    pub filename: Option<String>,
    pub url: String,
    pub content_type: Option<String>,
}

pub fn uploaded_asset_as_embed(input: &UploadedAssetEmbedInput) -> KnowledgeEmbedWire {
    KnowledgeEmbedWire {
        ref_val: format!("![[{}]]", input.ref_val),
        kind: "file".to_string(),
        title: Some(
            input
                .filename
                .clone()
                .unwrap_or_else(|| input.ref_val.clone()),
        ),
        markdown: None,
        url: Some(input.url.clone()),
        content_type: input.content_type.clone(),
        available: true,
        data: None,
    }
}

// MARK: - Query & Path Builders

#[derive(Debug, Clone, Deserialize)]
pub struct ListPagesQueryInput {
    pub q: Option<String>,
    pub tag: Option<String>,
    pub folder: Option<String>,
    pub audience: Option<String>,
    #[serde(default)]
    pub include_agent: bool,
    #[serde(default)]
    pub orphans: bool,
    #[serde(default)]
    pub unresolved: bool,
    pub kind: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

pub fn build_list_pages_query(input: &ListPagesQueryInput) -> Vec<QueryItemDto> {
    let mut query = Vec::new();
    if let Some(q) = input.q.as_deref()
        && !q.is_empty()
    {
        query.push(QueryItemDto {
            name: "q".to_string(),
            value: q.to_string(),
        });
    }
    if let Some(tag) = input.tag.as_deref()
        && !tag.is_empty()
    {
        query.push(QueryItemDto {
            name: "tag".to_string(),
            value: tag.to_string(),
        });
    }
    if let Some(folder) = input.folder.as_deref()
        && !folder.is_empty()
    {
        query.push(QueryItemDto {
            name: "folder".to_string(),
            value: folder.to_string(),
        });
    }
    if let Some(audience) = input.audience.as_deref()
        && !audience.is_empty()
    {
        query.push(QueryItemDto {
            name: "audience".to_string(),
            value: audience.to_string(),
        });
    }
    if input.include_agent {
        query.push(QueryItemDto {
            name: "include_agent".to_string(),
            value: "true".to_string(),
        });
    }
    if input.orphans {
        query.push(QueryItemDto {
            name: "orphans".to_string(),
            value: "true".to_string(),
        });
    }
    if input.unresolved {
        query.push(QueryItemDto {
            name: "unresolved".to_string(),
            value: "true".to_string(),
        });
    }
    if let Some(kind) = input.kind.as_deref()
        && !kind.is_empty()
    {
        query.push(QueryItemDto {
            name: "kind".to_string(),
            value: kind.to_string(),
        });
    }
    if let Some(limit) = input.limit {
        query.push(QueryItemDto {
            name: "limit".to_string(),
            value: limit.to_string(),
        });
    }
    if let Some(offset) = input.offset
        && offset > 0
    {
        query.push(QueryItemDto {
            name: "offset".to_string(),
            value: offset.to_string(),
        });
    }
    query
}

#[derive(Debug, Clone, Deserialize)]
pub struct BuildPathInput {
    pub route: String,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub version_id: Option<String>,
}

pub fn build_api_path(input: &BuildPathInput) -> Option<String> {
    let esc_id = || {
        input
            .id
            .as_deref()
            .map(percent_encode_unreserved)
            .unwrap_or_default()
    };
    let esc_ver = || {
        input
            .version_id
            .as_deref()
            .map(percent_encode_unreserved)
            .unwrap_or_default()
    };

    let path = match input.route.as_str() {
        "page" => format!("/api/v1/knowledge/pages/{}", esc_id()),
        "page_controls" => format!("/api/v1/knowledge/pages/{}/controls", esc_id()),
        "page_chat" => format!("/api/v1/knowledge/pages/{}/chat", esc_id()),
        "page_review_resolve" => format!(
            "/api/v1/knowledge/pages/{}/reviews/{}/resolve",
            esc_id(),
            esc_ver()
        ),
        "page_restore" => format!("/api/v1/knowledge/pages/{}/restore/{}", esc_id(), esc_ver()),
        "page_file" => format!("/api/v1/knowledge/pages/{}/file", esc_id()),
        "page_saved_query" => format!("/api/v1/knowledge/pages/{}/query", esc_id()),
        "attachment" => format!("/api/v1/knowledge/attachments/{}", esc_id()),
        "import" => format!("/api/v1/knowledge/imports/{}", esc_id()),
        "import_confirm" => format!("/api/v1/knowledge/imports/{}/confirm", esc_id()),
        "import_cancel" => format!("/api/v1/knowledge/imports/{}/cancel", esc_id()),
        "import_undo" => format!("/api/v1/knowledge/imports/{}/undo", esc_id()),
        _ => return None,
    };
    Some(path)
}

// MARK: - Typed UniFFI exports

#[derive(Debug, Clone, uniffi::Record)]
pub struct KnApiEmbedClassifyInput {
    pub ref_val: String,
    pub kind: String,
    pub title: Option<String>,
    pub markdown: Option<String>,
    pub url: Option<String>,
    pub content_type: Option<String>,
    pub available: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KnApiEmbedClassification {
    pub is_image: bool,
    pub is_video: bool,
    pub is_audio: bool,
    pub is_pdf: bool,
    pub is_file: bool,
    pub has_inline_preview: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KnApiPendingChange {
    pub state: Option<String>,
    pub index: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KnApiEmbed {
    pub ref_val: String,
    pub kind: String,
    pub title: Option<String>,
    pub markdown: Option<String>,
    pub url: Option<String>,
    pub content_type: Option<String>,
    pub available: bool,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct KnApiListPagesQueryInput {
    pub q: Option<String>,
    pub tag: Option<String>,
    pub folder: Option<String>,
    pub audience: Option<String>,
    pub include_agent: bool,
    pub orphans: bool,
    pub unresolved: bool,
    pub kind: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KnApiQueryItem {
    pub name: String,
    pub value: String,
}

#[uniffi::export]
pub fn kn_api_normalize_audience(raw: String) -> String {
    normalize_audience(&raw).to_string()
}

#[uniffi::export]
pub fn kn_api_normalize_page_kind(raw: String) -> String {
    normalize_page_kind(&raw).to_string()
}

#[uniffi::export]
pub fn kn_api_classify_embed(input: KnApiEmbedClassifyInput) -> KnApiEmbedClassification {
    let out = classify_embed(&EmbedClassifyInput {
        ref_val: input.ref_val,
        kind: input.kind,
        title: input.title,
        markdown: input.markdown,
        url: input.url,
        content_type: input.content_type,
        available: input.available,
    });
    KnApiEmbedClassification {
        is_image: out.is_image,
        is_video: out.is_video,
        is_audio: out.is_audio,
        is_pdf: out.is_pdf,
        is_file: out.is_file,
        has_inline_preview: out.has_inline_preview,
    }
}

#[uniffi::export]
pub fn kn_api_pending_change_indices(changes: Vec<KnApiPendingChange>) -> Vec<i64> {
    changes
        .iter()
        .enumerate()
        .filter_map(|(offset, change)| {
            let state = change
                .state
                .as_deref()
                .unwrap_or("pending")
                .to_ascii_lowercase();
            if state != "pending" {
                return None;
            }
            Some(change.index.unwrap_or(offset as i64))
        })
        .collect()
}

#[uniffi::export]
pub fn kn_api_attachment_usage_summary(usage_count: i64) -> String {
    attachment_usage_summary(usage_count)
}

#[uniffi::export]
pub fn kn_api_attachment_as_embed(
    ref_val: String,
    filename: String,
    title: String,
    url: String,
    content_type: String,
) -> KnApiEmbed {
    let wire = attachment_as_embed(&AttachmentEmbedInput {
        ref_val,
        filename,
        title,
        url,
        content_type,
    });
    KnApiEmbed {
        ref_val: wire.ref_val,
        kind: wire.kind,
        title: wire.title,
        markdown: wire.markdown,
        url: wire.url,
        content_type: wire.content_type,
        available: wire.available,
    }
}

#[uniffi::export]
pub fn kn_api_uploaded_asset_as_embed(
    ref_val: String,
    filename: Option<String>,
    url: String,
    content_type: Option<String>,
) -> KnApiEmbed {
    let wire = uploaded_asset_as_embed(&UploadedAssetEmbedInput {
        ref_val,
        filename,
        url,
        content_type,
    });
    KnApiEmbed {
        ref_val: wire.ref_val,
        kind: wire.kind,
        title: wire.title,
        markdown: wire.markdown,
        url: wire.url,
        content_type: wire.content_type,
        available: wire.available,
    }
}

#[uniffi::export]
pub fn kn_api_list_pages_query(input: KnApiListPagesQueryInput) -> Vec<KnApiQueryItem> {
    build_list_pages_query(&ListPagesQueryInput {
        q: input.q,
        tag: input.tag,
        folder: input.folder,
        audience: input.audience,
        include_agent: input.include_agent,
        orphans: input.orphans,
        unresolved: input.unresolved,
        kind: input.kind,
        limit: input.limit,
        offset: input.offset,
    })
    .into_iter()
    .map(|item| KnApiQueryItem {
        name: item.name,
        value: item.value,
    })
    .collect()
}

#[uniffi::export]
pub fn kn_api_build_path(
    route: String,
    id: Option<String>,
    version_id: Option<String>,
) -> Option<String> {
    build_api_path(&BuildPathInput {
        route,
        id,
        version_id,
    })
}

#[derive(Debug, Deserialize)]
struct RawInput {
    raw: String,
}

#[derive(Debug, Deserialize)]
struct UsageCountInput {
    usage_count: i64,
}

#[derive(Debug, Serialize)]
struct StringOut {
    value: String,
}

#[derive(Debug, Serialize)]
struct IndicesOut {
    indices: Vec<i64>,
}

#[derive(Debug, Serialize)]
struct QueryItemsOut {
    items: Vec<QueryItemDto>,
}

pub fn handle(op: &str, input_json: &str) -> Option<String> {
    match op {
        "api.normalize_audience" => {
            let input: RawInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringOut {
                value: normalize_audience(&input.raw).to_string(),
            })
            .ok()
        }
        "api.normalize_page_kind" => {
            let input: RawInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringOut {
                value: normalize_page_kind(&input.raw).to_string(),
            })
            .ok()
        }
        "api.embed_classify" => {
            let input: EmbedClassifyInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&classify_embed(&input)).ok()
        }
        "api.pending_change_indices" => {
            let input: PendingChangeIndicesInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&IndicesOut {
                indices: pending_change_indices(&input.changes),
            })
            .ok()
        }
        "api.attachment_usage_summary" => {
            let input: UsageCountInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&StringOut {
                value: attachment_usage_summary(input.usage_count),
            })
            .ok()
        }
        "api.attachment_as_embed" => {
            let input: AttachmentEmbedInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&attachment_as_embed(&input)).ok()
        }
        "api.uploaded_asset_as_embed" => {
            let input: UploadedAssetEmbedInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&uploaded_asset_as_embed(&input)).ok()
        }
        "api.list_pages_query" => {
            let input: ListPagesQueryInput = serde_json::from_str(input_json).ok()?;
            serde_json::to_string(&QueryItemsOut {
                items: build_list_pages_query(&input),
            })
            .ok()
        }
        "api.build_path" => {
            let input: BuildPathInput = serde_json::from_str(input_json).ok()?;
            let value = build_api_path(&input)?;
            serde_json::to_string(&StringOut { value }).ok()
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_normalize_audience_and_kind() {
        assert_eq!(normalize_audience(" SHARED "), "shared");
        assert_eq!(normalize_audience("Agent"), "agent");
        assert_eq!(normalize_audience("unknown"), "private");

        assert_eq!(normalize_page_kind("DECK"), "deck");
        assert_eq!(normalize_page_kind(" sheet "), "sheet");
        assert_eq!(normalize_page_kind("design"), "design");
        assert_eq!(normalize_page_kind("other"), "document");
    }

    #[test]
    fn test_embed_media_classification() {
        let img = classify_embed(&EmbedClassifyInput {
            ref_val: "![[attachment:1/photo.heic]]".into(),
            kind: "file".into(),
            title: Some("photo.heic".into()),
            markdown: None,
            url: Some("/api/v1/knowledge/assets/1".into()),
            content_type: Some("image/heic".into()),
            available: true,
        });
        assert!(img.is_image);
        assert!(!img.is_video);
        assert!(!img.is_audio);
        assert!(!img.is_pdf);
        assert!(img.has_inline_preview);

        let vid = classify_embed(&EmbedClassifyInput {
            ref_val: "![[attachment:2/demo.mov]]".into(),
            kind: "file".into(),
            title: Some("demo.mov".into()),
            markdown: None,
            url: Some("/api/v1/knowledge/assets/2".into()),
            content_type: Some("video/quicktime".into()),
            available: true,
        });
        assert!(vid.is_video);
        assert!(!vid.is_image);
        assert!(vid.has_inline_preview);

        let aud = classify_embed(&EmbedClassifyInput {
            ref_val: "![[attachment:3/memo.m4a]]".into(),
            kind: "file".into(),
            title: Some("memo.m4a".into()),
            markdown: None,
            url: Some("/api/v1/knowledge/assets/3".into()),
            content_type: Some("audio/mp4".into()),
            available: true,
        });
        assert!(aud.is_audio);
        assert!(!aud.is_video);
        assert!(aud.has_inline_preview);

        let pdf = classify_embed(&EmbedClassifyInput {
            ref_val: "![[attachment:4/spec.pdf]]".into(),
            kind: "file".into(),
            title: Some("spec.pdf".into()),
            markdown: None,
            url: Some("/api/v1/knowledge/assets/4".into()),
            content_type: Some("application/pdf".into()),
            available: true,
        });
        assert!(pdf.is_pdf);
        assert!(pdf.has_inline_preview);

        let unavailable = classify_embed(&EmbedClassifyInput {
            ref_val: "![[attachment:6/missing.mp4]]".into(),
            kind: "unresolved".into(),
            title: Some("missing.mp4".into()),
            markdown: None,
            url: None,
            content_type: Some("video/mp4".into()),
            available: false,
        });
        assert!(!unavailable.has_inline_preview);
    }

    #[test]
    fn test_pending_change_indices_and_usage_summary() {
        let changes = vec![
            json!({"state": "pending", "index": 3}),
            json!({"state": "accepted", "index": 4}),
            json!({"kind": "patch"}),
        ];
        assert_eq!(pending_change_indices(&changes), vec![3, 2]);

        assert_eq!(attachment_usage_summary(0), "Orphaned");
        assert_eq!(attachment_usage_summary(1), "Used in 1 doc");
        assert_eq!(attachment_usage_summary(5), "Used in 5 docs");
    }

    #[test]
    fn test_list_pages_query_and_paths() {
        let items = build_list_pages_query(&ListPagesQueryInput {
            q: Some("design+notes".into()),
            tag: Some("arch".into()),
            folder: Some("Projects/Vesper".into()),
            audience: Some("shared".into()),
            include_agent: true,
            orphans: false,
            unresolved: false,
            kind: None,
            limit: Some(200),
            offset: Some(200),
        });
        assert_eq!(items.len(), 7);
        assert_eq!(items[0].name, "q");
        assert_eq!(items[0].value, "design+notes");
        assert_eq!(items[6].name, "offset");
        assert_eq!(items[6].value, "200");

        let path = build_api_path(&BuildPathInput {
            route: "page_review_resolve".into(),
            id: Some("a/b".into()),
            version_id: Some("v 1".into()),
        });
        assert_eq!(
            path.as_deref(),
            Some("/api/v1/knowledge/pages/a%2Fb/reviews/v%201/resolve")
        );
    }
}
