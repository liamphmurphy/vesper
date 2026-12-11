//! iOS Companion chat message card logic: attachment media kind, cache filenames,
//! generated media polling, workflow run matching, and live entity destinations
//! (`CompanionChatCardsLogic.swift`).

use super::share::path_extension;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CcCompMediaKind {
    Image,
    Audio,
    Video,
    Pdf,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum CcCompEntityDestination {
    KnowledgePage { id: String },
    Run { id: String },
    Chat { id: String },
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcCompWorkflowRunMatchInput {
    pub workflow_id: Option<String>,
    pub message_id: Option<String>,
}

const AUDIO_EXTENSIONS: &[&str] = &[
    "mp3", "m4a", "aac", "wav", "aif", "aiff", "caf", "flac", "ogg", "opus",
];
const VIDEO_EXTENSIONS: &[&str] = &["mp4", "m4v", "mov", "webm"];

fn clean_mime(content_type: &str) -> String {
    content_type
        .to_ascii_lowercase()
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_string()
}

#[uniffi::export]
pub fn cc_comp_chat_cards_media_kind(content_type: String, filename: String) -> CcCompMediaKind {
    let mime = clean_mime(&content_type);
    if mime.starts_with("image/") {
        return CcCompMediaKind::Image;
    }
    if mime.starts_with("audio/") {
        return CcCompMediaKind::Audio;
    }
    if mime.starts_with("video/") {
        return CcCompMediaKind::Video;
    }
    if mime == "application/pdf" {
        return CcCompMediaKind::Pdf;
    }
    let ext = path_extension(&filename).to_ascii_lowercase();
    if AUDIO_EXTENSIONS.contains(&ext.as_str()) {
        return CcCompMediaKind::Audio;
    }
    if VIDEO_EXTENSIONS.contains(&ext.as_str()) {
        return CcCompMediaKind::Video;
    }
    if ext == "pdf" {
        return CcCompMediaKind::Pdf;
    }
    CcCompMediaKind::Other
}

#[uniffi::export]
pub fn cc_comp_chat_cards_media_symbol(kind: CcCompMediaKind) -> String {
    match kind {
        CcCompMediaKind::Image => "photo".to_string(),
        CcCompMediaKind::Audio => "waveform".to_string(),
        CcCompMediaKind::Video => "film".to_string(),
        CcCompMediaKind::Pdf => "doc.richtext.fill".to_string(),
        CcCompMediaKind::Other => "doc.fill".to_string(),
    }
}

#[uniffi::export]
pub fn cc_comp_chat_cards_local_filename(
    filename: String,
    fallback_stem: String,
    content_type: String,
) -> String {
    let mut replaced = String::with_capacity(filename.len());
    for ch in filename.chars() {
        if matches!(ch, '/' | '\\' | ':' | '\0' | '\n' | '\r') || ch.is_control() {
            replaced.push('_');
        } else {
            replaced.push(ch);
        }
    }
    let mut cleaned = replaced.trim().to_string();
    while cleaned.starts_with('.') {
        cleaned.remove(0);
    }
    if cleaned.is_empty() {
        cleaned = if fallback_stem.is_empty() {
            "file".to_string()
        } else {
            fallback_stem
        };
    }
    if path_extension(&cleaned).is_empty()
        && let Some(ext) = default_extension(&content_type)
    {
        cleaned.push('.');
        cleaned.push_str(ext);
    }
    cleaned.chars().take(120).collect()
}

fn default_extension(content_type: &str) -> Option<&'static str> {
    match clean_mime(content_type).as_str() {
        "application/pdf" => Some("pdf"),
        "audio/mpeg" => Some("mp3"),
        "audio/mp4" | "audio/x-m4a" | "audio/aac" => Some("m4a"),
        "audio/wav" | "audio/x-wav" | "audio/wave" => Some("wav"),
        "video/mp4" => Some("mp4"),
        "video/quicktime" => Some("mov"),
        "video/webm" => Some("webm"),
        "image/png" => Some("png"),
        "image/jpeg" => Some("jpg"),
        "text/plain" => Some("txt"),
        "text/markdown" => Some("md"),
        "text/csv" => Some("csv"),
        "application/json" => Some("json"),
        _ => None,
    }
}

#[uniffi::export]
pub fn cc_comp_chat_cards_is_media_in_progress(state: String) -> bool {
    matches!(
        state.to_ascii_lowercase().as_str(),
        "pending" | "queued" | "running"
    )
}

#[uniffi::export]
pub fn cc_comp_chat_cards_media_refresh_due(
    last_loaded_epoch_secs: Option<f64>,
    now_epoch_secs: f64,
    any_in_progress: bool,
    interval_secs: f64,
    poll_interval_secs: f64,
) -> bool {
    let Some(last_loaded) = last_loaded_epoch_secs else {
        return true;
    };
    let age = now_epoch_secs - last_loaded;
    age >= if any_in_progress {
        poll_interval_secs
    } else {
        interval_secs
    }
}

#[uniffi::export]
pub fn cc_comp_chat_cards_matching_workflow_run_index(
    runs: Vec<CcCompWorkflowRunMatchInput>,
    workflow_id: String,
    message_id: String,
) -> Option<i64> {
    let wanted = workflow_id.to_lowercase();
    let of_workflow: Vec<(usize, &CcCompWorkflowRunMatchInput)> = runs
        .iter()
        .enumerate()
        .filter(|(_, r)| {
            r.workflow_id
                .as_deref()
                .map(|w| w.to_lowercase() == wanted)
                .unwrap_or(false)
        })
        .collect();
    if let Some((idx, _)) = of_workflow
        .iter()
        .find(|(_, r)| r.message_id.as_deref() == Some(message_id.as_str()))
    {
        return Some(*idx as i64);
    }
    of_workflow.first().map(|(idx, _)| *idx as i64)
}

#[uniffi::export]
pub fn cc_comp_chat_cards_entity_destination(
    kind: String,
    id: Option<String>,
    href: Option<String>,
) -> Option<CcCompEntityDestination> {
    if let Some(h) = href.as_deref()
        && let Some(dest) = destination_from_href(h)
    {
        return Some(dest);
    }
    let id = id?;
    if id.is_empty() {
        return None;
    }
    match kind.as_str() {
        "artifact" => Some(CcCompEntityDestination::KnowledgePage { id }),
        "run" => Some(CcCompEntityDestination::Run { id }),
        "chat" => Some(CcCompEntityDestination::Chat { id }),
        _ => None,
    }
}

fn destination_from_href(href: &str) -> Option<CcCompEntityDestination> {
    let path_only = href.split(['?', '#']).next().unwrap_or(href);
    let parts: Vec<&str> = path_only.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() != 2 || parts[1].is_empty() {
        return None;
    }
    match parts[0] {
        "knowledge" | "artifacts" => Some(CcCompEntityDestination::KnowledgePage {
            id: parts[1].to_string(),
        }),
        "runs" => Some(CcCompEntityDestination::Run {
            id: parts[1].to_string(),
        }),
        "chat" => Some(CcCompEntityDestination::Chat {
            id: parts[1].to_string(),
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_kind_prefers_content_type_then_extension() {
        assert_eq!(
            cc_comp_chat_cards_media_kind("image/png".to_string(), "a.pdf".to_string()),
            CcCompMediaKind::Image
        );
        assert_eq!(
            cc_comp_chat_cards_media_kind("video/mp4; codecs=avc1".to_string(), "x".to_string()),
            CcCompMediaKind::Video
        );
        assert_eq!(
            cc_comp_chat_cards_media_kind(
                "application/octet-stream".to_string(),
                "Talk.M4A".to_string()
            ),
            CcCompMediaKind::Audio
        );
        assert_eq!(
            cc_comp_chat_cards_media_kind("".to_string(), "paper.pdf".to_string()),
            CcCompMediaKind::Pdf
        );
        assert_eq!(
            cc_comp_chat_cards_media_kind("text/csv".to_string(), "data.csv".to_string()),
            CcCompMediaKind::Other
        );
    }

    #[test]
    fn local_filename_strips_separators_and_keeps_extension() {
        assert_eq!(
            cc_comp_chat_cards_local_filename(
                "../../etc/passwd".to_string(),
                "a1".to_string(),
                "application/x-unknown".to_string()
            ),
            "_.._etc_passwd"
        );
        assert_eq!(
            cc_comp_chat_cards_local_filename(
                "  ".to_string(),
                "a1".to_string(),
                "audio/mpeg".to_string()
            ),
            "a1.mp3"
        );
        assert_eq!(
            cc_comp_chat_cards_local_filename(
                ".hidden".to_string(),
                "a1".to_string(),
                "video/mp4".to_string()
            ),
            "hidden.mp4"
        );
    }

    #[test]
    fn entity_destination_reads_href_then_kind() {
        assert_eq!(
            cc_comp_chat_cards_entity_destination(
                "section".to_string(),
                Some("s1".to_string()),
                Some("/knowledge/p1#intro".to_string())
            ),
            Some(CcCompEntityDestination::KnowledgePage {
                id: "p1".to_string()
            })
        );
        assert_eq!(
            cc_comp_chat_cards_entity_destination(
                "artifact".to_string(),
                Some("a1".to_string()),
                Some("/wiki/Team/Notes".to_string())
            ),
            Some(CcCompEntityDestination::KnowledgePage {
                id: "a1".to_string()
            })
        );
        assert_eq!(
            cc_comp_chat_cards_entity_destination(
                "chat".to_string(),
                None,
                Some("/chat/c1?message=m1".to_string())
            ),
            Some(CcCompEntityDestination::Chat {
                id: "c1".to_string()
            })
        );
        assert_eq!(
            cc_comp_chat_cards_entity_destination(
                "ticket".to_string(),
                Some("t1".to_string()),
                Some("/tickets/LA-1".to_string())
            ),
            None
        );
    }
}
