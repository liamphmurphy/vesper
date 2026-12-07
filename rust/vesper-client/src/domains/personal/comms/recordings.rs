//! Portable recording duration, timestamp, speaker extraction, transcript merging,
//! summarize-prompt construction, and audio URL helpers (`RecordingsAPI.swift`).

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use super::date_util::{build_api_url, percent_encode_path_segment};

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SegmentInput {
    pub id: String,
    pub start_ms: i64,
    pub end_ms: i64,
    pub speaker: String,
    pub text: String,
}

/// Formats a millisecond duration as `MM:SS` or `H:MM:SS` when at least one hour.
pub fn format_duration(ms: i64) -> String {
    let clamped = ms.max(0);
    let total_sec = clamped / 1000;
    let hours = total_sec / 3600;
    let minutes = (total_sec % 3600) / 60;
    let secs = total_sec % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes:02}:{secs:02}")
    }
}

/// Formats a millisecond offset as `[MM:SS]`.
pub fn format_timestamp(ms: i64) -> String {
    let clamped = ms.max(0);
    let total_sec = clamped / 1000;
    let mins = total_sec / 60;
    let secs = total_sec % 60;
    format!("[{mins:02}:{secs:02}]")
}

/// Returns unique non-empty speaker labels in first-seen order.
pub fn unique_speakers(segments: &[SegmentInput]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for seg in segments {
        let trimmed = seg.speaker.trim();
        if trimmed.is_empty() {
            continue;
        }
        if seen.insert(trimmed.to_string()) {
            result.push(trimmed.to_string());
        }
    }
    result
}

/// Sorts transcript segments deterministically by `start_ms` and renders `[MM:SS] Speaker: text` lines.
pub fn merge_transcript_text(segments: &[SegmentInput]) -> String {
    let mut non_empty: Vec<&SegmentInput> = segments
        .iter()
        .filter(|s| !s.text.trim().is_empty())
        .collect();
    if non_empty.is_empty() {
        return String::new();
    }
    non_empty.sort_by(|a, b| {
        a.start_ms
            .cmp(&b.start_ms)
            .then_with(|| a.end_ms.cmp(&b.end_ms))
            .then_with(|| a.id.cmp(&b.id))
    });
    non_empty
        .into_iter()
        .map(|seg| {
            let speaker = seg.speaker.trim();
            let label = if speaker.is_empty() {
                "Speaker"
            } else {
                speaker
            };
            let text = seg.text.trim();
            format!("{} {label}: {text}", format_timestamp(seg.start_ms))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn source_kind_label(source_kind: &str) -> &'static str {
    match source_kind {
        "voice_memo" => "Voice Memo",
        "session" => "D&D Session",
        _ => "Meeting",
    }
}

/// Builds a structured handoff prompt for asking a Persona in Chat to summarize a recording
/// and extract structured action items.
pub fn summarize_prompt(
    id: &str,
    title: &str,
    source_kind: &str,
    duration_ms: i64,
    transcript_text: &str,
    segments: &[SegmentInput],
) -> String {
    let trimmed_title = title.trim();
    let display_title = if trimmed_title.is_empty() {
        "Untitled Recording"
    } else {
        trimmed_title
    };
    let speakers = unique_speakers(segments);
    let duration = format_duration(duration_ms);
    let transcript = if !segments.is_empty() {
        merge_transcript_text(segments)
    } else {
        transcript_text.trim().to_string()
    };

    let speaker_part = if speakers.is_empty() {
        String::new()
    } else {
        format!(" \u{00B7} Speakers: {}", speakers.join(", "))
    };

    let mut lines = vec![
        format!("Please summarize the recording \"{display_title}\" (Recording ID: `{id}`)."),
        format!(
            "- Source: {} \u{00B7} Duration: {duration}{speaker_part}",
            source_kind_label(source_kind)
        ),
        "Provide:".to_string(),
        "1. A concise executive summary and key decisions.".to_string(),
        "2. Action items with owners (if clear).".to_string(),
        "3. Open questions or follow-ups.".to_string(),
    ];

    if !transcript.is_empty() {
        const MAX_CHARS: usize = 12_000;
        let body = if transcript.chars().count() > MAX_CHARS {
            let prefix: String = transcript.chars().take(MAX_CHARS).collect();
            format!("{prefix}\n\u{2026} (transcript truncated)")
        } else {
            transcript
        };
        lines.push(String::new());
        lines.push("Transcript:".to_string());
        lines.push(body);
    }

    lines.join("\n")
}

pub fn audio_url(base_url: &str, id: &str) -> String {
    let encoded_path = format!(
        "/api/v1/recordings/{}/audio",
        percent_encode_path_segment(id)
    );
    build_api_url(base_url, &encoded_path)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MsReq {
    ms: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SegmentsReq {
    segments: Vec<SegmentInput>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SummarizeReq {
    id: String,
    title: String,
    source_kind: String,
    duration_ms: i64,
    transcript_text: String,
    segments: Vec<SegmentInput>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AudioUrlReq {
    base_url: String,
    id: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TextRes {
    text: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SpeakersRes {
    speakers: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UrlRes {
    url: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct PeRecSegment {
    pub id: String,
    pub start_ms: i64,
    pub end_ms: i64,
    pub speaker: String,
    pub text: String,
}

impl From<PeRecSegment> for SegmentInput {
    fn from(s: PeRecSegment) -> Self {
        Self {
            id: s.id,
            start_ms: s.start_ms,
            end_ms: s.end_ms,
            speaker: s.speaker,
            text: s.text,
        }
    }
}

#[uniffi::export]
pub fn pe_rec_format_duration(ms: i64) -> String {
    format_duration(ms)
}

#[uniffi::export]
pub fn pe_rec_format_timestamp(ms: i64) -> String {
    format_timestamp(ms)
}

#[uniffi::export]
pub fn pe_rec_unique_speakers(segments: Vec<PeRecSegment>) -> Vec<String> {
    let segs: Vec<SegmentInput> = segments.into_iter().map(Into::into).collect();
    unique_speakers(&segs)
}

#[uniffi::export]
pub fn pe_rec_merge_transcript(segments: Vec<PeRecSegment>) -> String {
    let segs: Vec<SegmentInput> = segments.into_iter().map(Into::into).collect();
    merge_transcript_text(&segs)
}

#[uniffi::export]
pub fn pe_rec_summarize_prompt(
    id: String,
    title: String,
    source_kind: String,
    duration_ms: i64,
    transcript_text: String,
    segments: Vec<PeRecSegment>,
) -> String {
    let segs: Vec<SegmentInput> = segments.into_iter().map(Into::into).collect();
    summarize_prompt(
        &id,
        &title,
        &source_kind,
        duration_ms,
        &transcript_text,
        &segs,
    )
}

#[uniffi::export]
pub fn pe_rec_audio_url(base_url: String, id: String) -> String {
    audio_url(&base_url, &id)
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "recordings.format_duration" => {
            let req: MsReq = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let text = format_duration(req.ms);
            serde_json::to_string(&TextRes { text }).map_err(|e| e.to_string())
        }
        "recordings.format_timestamp" => {
            let req: MsReq = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let text = format_timestamp(req.ms);
            serde_json::to_string(&TextRes { text }).map_err(|e| e.to_string())
        }
        "recordings.unique_speakers" => {
            let req: SegmentsReq = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let speakers = unique_speakers(&req.segments);
            serde_json::to_string(&SpeakersRes { speakers }).map_err(|e| e.to_string())
        }
        "recordings.merge_transcript" => {
            let req: SegmentsReq = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let text = merge_transcript_text(&req.segments);
            serde_json::to_string(&TextRes { text }).map_err(|e| e.to_string())
        }
        "recordings.summarize_prompt" => {
            let req: SummarizeReq = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let text = summarize_prompt(
                &req.id,
                &req.title,
                &req.source_kind,
                req.duration_ms,
                &req.transcript_text,
                &req.segments,
            );
            serde_json::to_string(&TextRes { text }).map_err(|e| e.to_string())
        }
        "recordings.audio_url" => {
            let req: AudioUrlReq = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let url = audio_url(&req.base_url, &req.id);
            serde_json::to_string(&UrlRes { url }).map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown recordings op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duration_and_timestamp_formatting() {
        assert_eq!(format_duration(-5_000), "00:00");
        assert_eq!(format_duration(0), "00:00");
        assert_eq!(format_duration(9_999), "00:09");
        assert_eq!(format_duration(65_000), "01:05");
        assert_eq!(format_duration(3_600_000), "1:00:00");
        assert_eq!(format_duration(3_725_000), "1:02:05");

        assert_eq!(format_timestamp(-100), "[00:00]");
        assert_eq!(format_timestamp(65_000), "[01:05]");
        assert_eq!(format_timestamp(3_665_000), "[61:05]");
    }

    #[test]
    fn speakers_merge_and_prompt() {
        let segs = vec![
            SegmentInput {
                id: "b".to_string(),
                start_ms: 65_000,
                end_ms: 70_000,
                speaker: "  Remote  ".to_string(),
                text: "Ship it tomorrow.".to_string(),
            },
            SegmentInput {
                id: "a".to_string(),
                start_ms: 5_000,
                end_ms: 10_000,
                speaker: "Me".to_string(),
                text: "Let's review.".to_string(),
            },
            SegmentInput {
                id: "c".to_string(),
                start_ms: 125_000,
                end_ms: 130_000,
                speaker: "".to_string(),
                text: "Sounds good.".to_string(),
            },
        ];
        assert_eq!(unique_speakers(&segs), vec!["Remote", "Me"]);
        assert_eq!(
            merge_transcript_text(&segs),
            "[00:05] Me: Let's review.\n[01:05] Remote: Ship it tomorrow.\n[02:05] Speaker: Sounds good."
        );

        let prompt = summarize_prompt("rec-1", "Sync", "meeting", 185_000, "", &segs);
        assert!(prompt.contains("rec-1"));
        assert!(prompt.contains("03:05"));
        assert!(prompt.contains("Remote, Me"));
        assert!(prompt.contains("[00:05] Me: Let's review."));
    }

    #[test]
    fn audio_url_builder() {
        assert_eq!(
            audio_url("http://127.0.0.1:8080", "rec-42"),
            "http://127.0.0.1:8080/api/v1/recordings/rec-42/audio"
        );
    }
}
