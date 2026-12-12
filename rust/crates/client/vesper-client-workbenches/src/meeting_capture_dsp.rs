//! Portable DSP math, audio mixing, loudness mapping, and transcript segment
//! relabeling/normalization for `MeetingAudioCaptureEngine`.

use std::collections::HashSet;

const OVERLAP_SPEAKER_LABEL: &str = "Multiple";
const RELABEL_WINDOW_PAD_MS: i64 = 250;
const SOFT_LIMIT_THRESHOLD: f32 = 0.95;
const MIC_LEVEL_DECAY: f32 = 0.78;

/// Capture channel source matching `MeetingAudioCaptureEngine.CaptureChannelSource`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum WbCaptureChannelSource {
    Mic,
    Remote,
}

/// Lightweight transcript segment projection for retroactive speaker relabeling.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct WbTranscriptSegmentRef {
    pub id: String,
    pub start_ms: i64,
    pub end_ms: i64,
    pub speaker: String,
    pub source: Option<WbCaptureChannelSource>,
}

/// Result of planning retroactive speaker relabeling across live transcript segments.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct WbRelabelPlan {
    pub relabel_indices: Vec<u32>,
    pub changed: bool,
}

/// Clamped non-negative, monotonic transcript segment timestamps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct WbNormalizedTimestamp {
    pub start_ms: i64,
    pub end_ms: i64,
}

/// Maps linear RMS amplitude from roughly `-50...0 dBFS` into `0...1`.
#[uniffi::export]
pub fn wb_meeting_rms_loudness(linear_rms: f32) -> f32 {
    if !linear_rms.is_finite() || linear_rms <= 0.0 {
        return 0.0;
    }
    ((20.0 * linear_rms.log10() + 50.0) / 50.0).clamp(0.0, 1.0)
}

/// Computes exponential decay smoothing for the microphone level meter.
#[uniffi::export]
pub fn wb_meeting_smooth_mic_level(current_level: f32, new_level: f32) -> f32 {
    let cur = if current_level.is_finite() {
        current_level.max(0.0)
    } else {
        0.0
    };
    let next = if new_level.is_finite() {
        new_level.max(0.0)
    } else {
        0.0
    };
    next.max(cur * MIC_LEVEL_DECAY)
}

/// Computes linear RMS energy for a slice of mono float PCM samples.
#[uniffi::export]
pub fn wb_meeting_linear_rms(samples: Vec<f32>) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f64 = samples
        .iter()
        .filter(|s| s.is_finite())
        .map(|&s| {
            let v = f64::from(s);
            v * v
        })
        .sum();
    (sum_sq / samples.len() as f64).sqrt() as f32
}

/// Computes cosine similarity between two speaker embedding vectors, returning `0.0` on empty
/// or zero-norm inputs.
#[uniffi::export]
pub fn wb_meeting_cosine_similarity(a: Vec<f32>, b: Vec<f32>) -> f32 {
    let len = a.len().min(b.len());
    if len == 0 {
        return 0.0;
    }
    let mut dot = 0.0_f64;
    let mut norm_a = 0.0_f64;
    let mut norm_b = 0.0_f64;
    for i in 0..len {
        let va = f64::from(a[i]);
        let vb = f64::from(b[i]);
        if !va.is_finite() || !vb.is_finite() {
            continue;
        }
        dot += va * vb;
        norm_a += va * va;
        norm_b += vb * vb;
    }
    let denom = norm_a.sqrt() * norm_b.sqrt();
    if denom <= 0.0 || !denom.is_finite() {
        return 0.0;
    }
    (dot / denom).clamp(-1.0, 1.0) as f32
}

/// Soft-limits a summed PCM sample above `0.95` full scale using `tanh` to prevent digital clipping.
#[uniffi::export]
pub fn wb_meeting_soft_limit(sample: f32) -> f32 {
    if !sample.is_finite() {
        return 0.0;
    }
    if sample.abs() <= SOFT_LIMIT_THRESHOLD {
        sample
    } else {
        sample.tanh()
    }
}

/// Mixes a single microphone channel with a mono remote audio slice, applying `wb_meeting_soft_limit`
/// to summed samples and preserving trailing mic samples when `remote_mono` is shorter.
#[uniffi::export]
pub fn wb_meeting_mix_mono_channel(mic_samples: Vec<f32>, remote_mono: Vec<f32>) -> Vec<f32> {
    let frame_count = mic_samples.len();
    let mix_count = frame_count.min(remote_mono.len());
    let mut out = Vec::with_capacity(frame_count);
    for i in 0..mix_count {
        out.push(wb_meeting_soft_limit(mic_samples[i] + remote_mono[i]));
    }
    if mix_count < frame_count {
        out.extend_from_slice(&mic_samples[mix_count..]);
    }
    out
}

/// Computes the bounded remote FIFO capacity (~2 seconds, minimum 16,000 samples).
#[uniffi::export]
pub fn wb_meeting_max_queued_remote_samples(sample_rate: f64) -> u64 {
    let rate = if sample_rate.is_finite() && sample_rate > 0.0 {
        sample_rate
    } else {
        48_000.0
    };
    let two_seconds = (rate * 2.0).round();
    (two_seconds.max(16_000.0)) as u64
}

/// Maps a local recording file extension to its upload MIME type.
#[uniffi::export]
pub fn wb_meeting_audio_mime_type(extension: String) -> String {
    match extension.to_ascii_lowercase().as_str() {
        "m4a" | "mp4" => "audio/mp4".to_string(),
        "wav" => "audio/wav".to_string(),
        "mp3" => "audio/mpeg".to_string(),
        "ogg" => "audio/ogg".to_string(),
        "webm" => "audio/webm".to_string(),
        "aac" => "audio/aac".to_string(),
        _ => "audio/mp4".to_string(),
    }
}

/// Normalizes transcript segment timestamps to be non-negative and monotonic (`end_ms >= start_ms`).
#[uniffi::export]
pub fn wb_meeting_normalize_segment_timestamps(
    start_ms: i64,
    end_ms: i64,
) -> WbNormalizedTimestamp {
    let normalized_start = start_ms.max(0);
    let normalized_end = end_ms.max(normalized_start);
    WbNormalizedTimestamp {
        start_ms: normalized_start,
        end_ms: normalized_end,
    }
}

/// Plans which indices in `segments` should be retroactively relabeled to `new_label` for a
/// confirmed speaker cluster covering `[from_ms, to_ms]` on `source`.
#[uniffi::export]
pub fn wb_meeting_plan_relabel_segments(
    segments: Vec<WbTranscriptSegmentRef>,
    source: WbCaptureChannelSource,
    from_ms: i64,
    to_ms: i64,
    new_label: String,
) -> WbRelabelPlan {
    let low = from_ms.min(to_ms).saturating_sub(RELABEL_WINDOW_PAD_MS);
    let high = from_ms.max(to_ms).saturating_add(RELABEL_WINDOW_PAD_MS);
    let mut relabel_indices = Vec::new();

    for (idx, seg) in segments.iter().enumerate() {
        if let Some(recorded_source) = seg.source
            && recorded_source != source
        {
            continue;
        }
        if source == WbCaptureChannelSource::Remote && seg.speaker.eq_ignore_ascii_case("Me") {
            continue;
        }
        if seg.speaker.eq_ignore_ascii_case(OVERLAP_SPEAKER_LABEL) {
            continue;
        }
        if seg.end_ms < low || seg.start_ms > high {
            continue;
        }
        if seg.speaker == new_label {
            continue;
        }
        if let Ok(index_u32) = u32::try_from(idx) {
            relabel_indices.push(index_u32);
        }
    }

    let changed = !relabel_indices.is_empty();
    WbRelabelPlan {
        relabel_indices,
        changed,
    }
}

/// Case-insensitively deduplicates remote and mic speaker cluster labels, preserving remote-first order.
#[uniffi::export]
pub fn wb_meeting_dedupe_cluster_labels(
    remote_labels: Vec<String>,
    mic_labels: Vec<String>,
) -> Vec<String> {
    let mut result = Vec::with_capacity(remote_labels.len() + mic_labels.len());
    let mut seen = HashSet::new();
    for label in remote_labels.into_iter().chain(mic_labels) {
        let key = label.to_lowercase();
        if seen.insert(key) {
            result.push(label);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rms_loudness_maps_db_range() {
        assert_eq!(wb_meeting_rms_loudness(0.0), 0.0);
        assert_eq!(wb_meeting_rms_loudness(-0.5), 0.0);
        assert_eq!(wb_meeting_rms_loudness(f32::NAN), 0.0);
        assert!((wb_meeting_rms_loudness(1.0) - 1.0).abs() < 1e-5);
        // -25 dBFS ~= 0.05623 -> 0.5
        let mid = wb_meeting_rms_loudness(10.0_f32.powf(-25.0 / 20.0));
        assert!((mid - 0.5).abs() < 1e-3);
    }

    #[test]
    fn smooth_mic_level_decays_and_peaks() {
        assert!((wb_meeting_smooth_mic_level(1.0, 0.2) - 0.78).abs() < 1e-5);
        assert!((wb_meeting_smooth_mic_level(0.5, 0.9) - 0.9).abs() < 1e-5);
    }

    #[test]
    fn soft_limit_preserves_below_threshold_and_compresses_above() {
        assert_eq!(wb_meeting_soft_limit(0.5), 0.5);
        assert_eq!(wb_meeting_soft_limit(-0.95), -0.95);
        assert!((wb_meeting_soft_limit(1.5) - 1.5_f32.tanh()).abs() < 1e-6);
        assert_eq!(wb_meeting_soft_limit(f32::NAN), 0.0);
    }

    #[test]
    fn mix_mono_channel_sums_and_preserves_tail() {
        let mixed = wb_meeting_mix_mono_channel(vec![0.3, 0.8, 0.2], vec![0.2, 0.8]);
        assert_eq!(mixed.len(), 3);
        assert!((mixed[0] - 0.5).abs() < 1e-6);
        assert!((mixed[1] - 1.6_f32.tanh()).abs() < 1e-6);
        assert!((mixed[2] - 0.2).abs() < 1e-6);
    }

    #[test]
    fn cosine_similarity_and_linear_rms_work() {
        let sim = wb_meeting_cosine_similarity(vec![1.0, 0.0], vec![1.0, 0.0]);
        assert!((sim - 1.0).abs() < 1e-6);
        let orth = wb_meeting_cosine_similarity(vec![1.0, 0.0], vec![0.0, 1.0]);
        assert!(orth.abs() < 1e-6);
        assert_eq!(wb_meeting_cosine_similarity(vec![], vec![]), 0.0);

        let rms = wb_meeting_linear_rms(vec![0.5, -0.5, 0.5, -0.5]);
        assert!((rms - 0.5).abs() < 1e-6);
    }

    #[test]
    fn plan_relabel_segments_respects_source_me_overlap_and_window() {
        let segments = vec![
            WbTranscriptSegmentRef {
                id: "1".into(),
                start_ms: 1000,
                end_ms: 2000,
                speaker: "Speaker 1".into(),
                source: Some(WbCaptureChannelSource::Remote),
            },
            WbTranscriptSegmentRef {
                id: "2".into(),
                start_ms: 1100,
                end_ms: 1900,
                speaker: "Me".into(),
                source: Some(WbCaptureChannelSource::Remote),
            },
            WbTranscriptSegmentRef {
                id: "3".into(),
                start_ms: 1200,
                end_ms: 1800,
                speaker: "Multiple".into(),
                source: Some(WbCaptureChannelSource::Remote),
            },
            WbTranscriptSegmentRef {
                id: "4".into(),
                start_ms: 1200,
                end_ms: 1800,
                speaker: "Speaker 1".into(),
                source: Some(WbCaptureChannelSource::Mic),
            },
            WbTranscriptSegmentRef {
                id: "5".into(),
                start_ms: 5000,
                end_ms: 6000,
                speaker: "Speaker 1".into(),
                source: Some(WbCaptureChannelSource::Remote),
            },
        ];

        let plan = wb_meeting_plan_relabel_segments(
            segments,
            WbCaptureChannelSource::Remote,
            1500,
            2000,
            "Speaker 2".into(),
        );
        assert!(plan.changed);
        assert_eq!(plan.relabel_indices, vec![0]);
    }

    #[test]
    fn audio_mime_and_dedupe_labels() {
        assert_eq!(wb_meeting_audio_mime_type("WAV".into()), "audio/wav");
        assert_eq!(wb_meeting_audio_mime_type("m4a".into()), "audio/mp4");
        assert_eq!(wb_meeting_audio_mime_type("unknown".into()), "audio/mp4");

        let deduped = wb_meeting_dedupe_cluster_labels(
            vec!["Speaker 1".into(), "Speaker 2".into()],
            vec!["speaker 1".into(), "Speaker 3".into()],
        );
        assert_eq!(deduped, vec!["Speaker 1", "Speaker 2", "Speaker 3"]);
    }
}
