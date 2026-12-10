//! Portable pure math & algorithmic helpers for on-device neural speaker diarization.
//!
//! Keeps CoreML execution, AVAudioPCMBuffer ring buffers, and dispatch queues in Swift
//! while running settings clamping, Pyannote segmentation window analysis, clean solo
//! sample extraction, 2-speaker subspace mixture detection, vector math, and timeline
//! dominant-speaker resolution in Rust.

use std::cmp::Ordering;
use std::collections::HashMap;

const OVERLAP_SPEAKER_LABEL: &str = "Multiple";

/// Portable projection of `SpeakerDiarizationSettings` for clamping.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PeDiarizationSettings {
    pub similarity_threshold: f64,
    pub window_duration_sec: f64,
    pub hop_duration_sec: f64,
    pub new_cluster_confirmation_windows: i64,
    pub hysteresis_windows: i64,
    pub voice_activity_rms_threshold: f32,
    pub max_speakers: i64,
    pub overlap_threshold: f64,
    pub label_crosstalk_as_multiple: bool,
}

/// Frame-level powerset segmentation summary (matches `SpeakerSegmentationFrame`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PeSegFrame {
    pub silence_probability: f64,
    pub overlap_probability: f64,
    pub solo_local_speaker: Option<i64>,
    pub solo_confidence: f64,
    pub active_speaker_count: i64,
}

impl PeSegFrame {
    fn is_speech(&self) -> bool {
        (1.0 - self.silence_probability) >= 0.5
    }

    fn is_overlap(&self) -> bool {
        self.is_speech() && self.active_speaker_count >= 2
    }
}

/// Tail-window segmentation analysis result (matches `WindowSegmentationAnalysis`).
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PeWindowSegAnalysis {
    pub has_speech: bool,
    pub overlap_ratio: f64,
    pub is_heavy_overlap: bool,
    pub dominant_solo_speaker: Option<i64>,
    pub active_local_speakers: i64,
}

/// Result of 2-speaker Gram-Schmidt subspace mixture check.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PeMixtureResult {
    pub is_mixture: bool,
    pub explained_energy: f64,
}

/// Timestamped speaker label entry on the diarization timeline.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PeTimelineEntry {
    pub at_ms: i64,
    pub label: String,
}

#[uniffi::export]
pub fn pe_diarizer_clamp_settings(mut settings: PeDiarizationSettings) -> PeDiarizationSettings {
    settings.similarity_threshold = settings.similarity_threshold.max(0.15).min(0.90);
    settings.window_duration_sec = settings.window_duration_sec.max(0.75).min(3.0);
    settings.hop_duration_sec = settings
        .hop_duration_sec
        .max(0.35)
        .min(1.5)
        .min(settings.window_duration_sec);
    settings.new_cluster_confirmation_windows =
        settings.new_cluster_confirmation_windows.clamp(1, 4);
    settings.hysteresis_windows = settings.hysteresis_windows.clamp(1, 4);
    settings.voice_activity_rms_threshold =
        settings.voice_activity_rms_threshold.max(0.002).min(0.050);
    settings.max_speakers = settings.max_speakers.clamp(1, 12);
    settings.overlap_threshold = settings.overlap_threshold.max(0.15).min(0.75);
    settings
}

/// Summarizes the tail `window_samples` of a segmentation result to decide between non-speech,
/// heavy overlapping crosstalk, or a clean dominant solo speaker.
#[uniffi::export]
pub fn pe_diarizer_analyze_segmentation_window(
    frames: Vec<PeSegFrame>,
    samples_per_frame: f64,
    window_samples: i64,
    overlap_threshold: f64,
) -> PeWindowSegAnalysis {
    let empty = PeWindowSegAnalysis {
        has_speech: false,
        overlap_ratio: 0.0,
        is_heavy_overlap: false,
        dominant_solo_speaker: None,
        active_local_speakers: 0,
    };
    if frames.is_empty() || !samples_per_frame.is_finite() || samples_per_frame <= 0.0 {
        return empty;
    }

    let raw_eval = (window_samples as f64 / samples_per_frame).round();
    let eval_frame_count = if raw_eval.is_finite() {
        (raw_eval as isize).clamp(1, frames.len() as isize) as usize
    } else {
        frames.len()
    };
    let start_idx = frames.len() - eval_frame_count;
    let eval_frames = &frames[start_idx..];

    let mut speech_frames: usize = 0;
    let mut overlap_frames: usize = 0;
    let mut solo_counts: HashMap<i64, usize> = HashMap::new();
    let mut solo_last_index: HashMap<i64, usize> = HashMap::new();
    let mut max_simultaneous: i64 = 0;

    for (offset, frame) in eval_frames.iter().enumerate() {
        if frame.active_speaker_count > max_simultaneous {
            max_simultaneous = frame.active_speaker_count;
        }
        if !frame.is_speech() {
            continue;
        }
        speech_frames += 1;
        if frame.is_overlap() {
            overlap_frames += 1;
        } else if let Some(solo) = frame.solo_local_speaker {
            *solo_counts.entry(solo).or_insert(0) += 1;
            solo_last_index.insert(solo, offset);
        }
    }

    let speech_fraction = speech_frames as f64 / eval_frames.len() as f64;
    if speech_frames == 0 || speech_fraction < 0.12 {
        return empty;
    }

    let overlap_ratio = overlap_frames as f64 / speech_frames as f64;
    let is_heavy_overlap = overlap_ratio >= overlap_threshold;

    // Pick the solo local speaker with the most frames in this window; if a second speaker
    // spoke almost as much (>= 75% as many frames) and spoke *more recently*, prefer the more
    // recent speaker so rapid turn handoffs switch promptly.
    let mut dominant_solo: Option<i64> = None;
    if let Some(&top_count) = solo_counts.values().max()
        && top_count > 0
    {
        let contender_floor = ((top_count as f64 * 0.75).floor() as usize).max(1);
        dominant_solo = solo_counts
            .iter()
            .filter(|&(_, &count)| count >= contender_floor)
            .max_by(|&(&l_key, &l_count), &(&r_key, &r_count)| {
                let l_last = solo_last_index.get(&l_key).copied();
                let r_last = solo_last_index.get(&r_key).copied();
                match l_last.cmp(&r_last) {
                    Ordering::Equal => match l_count.cmp(&r_count) {
                        Ordering::Equal => l_key.cmp(&r_key),
                        other => other,
                    },
                    other => other,
                }
            })
            .map(|(&key, _)| key);
    }

    let estimated_speakers = if is_heavy_overlap {
        2_i64.max(max_simultaneous)
    } else {
        let solo_est = if solo_counts.len() > 1 || dominant_solo.is_some() {
            1
        } else {
            0
        };
        solo_est.max(1_i64.min(max_simultaneous))
    };

    PeWindowSegAnalysis {
        has_speech: true,
        overlap_ratio,
        is_heavy_overlap,
        dominant_solo_speaker: dominant_solo,
        active_local_speakers: estimated_speakers,
    }
}

/// Extracts up to `max_samples` of pure single-speaker audio for `local_speaker` from the
/// continuous buffer, walking backwards from the most recent frame.
#[uniffi::export]
pub fn pe_diarizer_extract_clean_solo_samples(
    continuous_samples: Vec<f32>,
    frames: Vec<PeSegFrame>,
    samples_per_frame: f64,
    local_speaker: i64,
    max_samples: i64,
) -> Vec<f32> {
    if continuous_samples.is_empty()
        || frames.is_empty()
        || !samples_per_frame.is_finite()
        || samples_per_frame <= 0.0
        || max_samples <= 0
    {
        return Vec::new();
    }

    let total_samples = continuous_samples.len();
    let max_samples_usize = max_samples as usize;
    let mut ranges: Vec<std::ops::Range<usize>> = Vec::new();
    let mut collected: usize = 0;

    for (frame_idx, frame) in frames.iter().enumerate().rev() {
        if !frame.is_speech()
            || frame.is_overlap()
            || frame.solo_local_speaker != Some(local_speaker)
        {
            continue;
        }
        let raw_start = ((frame_idx as f64 * samples_per_frame).floor() as isize).max(0) as usize;
        let raw_end = ((((frame_idx + 1) as f64 * samples_per_frame).ceil() as isize).max(0)
            as usize)
            .min(total_samples);
        if raw_end <= raw_start {
            continue;
        }

        let needed = max_samples_usize - collected;
        let range_start = if (raw_end - raw_start) > needed {
            raw_end - needed
        } else {
            raw_start
        };
        let range = range_start..raw_end;
        if let Some(last) = ranges.last_mut()
            && range.end == last.start
        {
            *last = range.start..last.end;
        } else {
            ranges.push(range.clone());
        }
        collected += range.len();
        if collected >= max_samples_usize {
            break;
        }
    }

    if collected == 0 {
        return Vec::new();
    }

    let mut out = Vec::with_capacity(collected);
    for range in ranges.into_iter().rev() {
        out.extend_from_slice(&continuous_samples[range]);
    }
    out
}

/// Checks whether an unmatched embedding sits tightly inside the 2-speaker linear subspace
/// spanned by the two closest known speaker centroids with meaningful similarity to both.
#[uniffi::export]
pub fn pe_diarizer_is_likely_two_speaker_mixture(
    vector: Vec<f64>,
    centroids: Vec<Vec<f64>>,
) -> PeMixtureResult {
    let no_mix = PeMixtureResult {
        is_mixture: false,
        explained_energy: 0.0,
    };
    if centroids.len() < 2 {
        return no_mix;
    }

    let mut scored: Vec<(usize, f64)> = centroids
        .iter()
        .enumerate()
        .map(|(idx, c)| (idx, cosine_similarity(&vector, c)))
        .collect();
    scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(Ordering::Equal));

    let top1 = scored[0];
    let top2 = scored[1];
    if top1.1 < 0.22 || top2.1 < 0.22 {
        return no_mix;
    }

    let u1 = &centroids[top1.0];
    let c2 = &centroids[top2.0];
    if u1.len() != vector.len() || c2.len() != vector.len() {
        return no_mix;
    }

    let dot12 = dot_product(u1, c2);
    let orth: Vec<f64> = c2
        .iter()
        .zip(u1.iter())
        .map(|(&c2_i, &u1_i)| c2_i - dot12 * u1_i)
        .collect();
    let Some(u2) = l2_normalize(&orth) else {
        return no_mix;
    };

    let p1 = dot_product(&vector, u1);
    let p2 = dot_product(&vector, &u2);
    let explained_energy = (p1 * p1 + p2 * p2).max(0.0).min(1.0);
    PeMixtureResult {
        is_mixture: explained_energy >= 0.65,
        explained_energy,
    }
}

#[uniffi::export]
pub fn pe_diarizer_l2_normalize(vector: Vec<f64>) -> Option<Vec<f64>> {
    l2_normalize(&vector)
}

#[uniffi::export]
pub fn pe_diarizer_cosine_similarity(a: Vec<f64>, b: Vec<f64>) -> f64 {
    cosine_similarity(&a, &b)
}

/// Resolves the dominant speaker label observed during `[start_ms, end_ms]` (with ±250 ms pad).
#[uniffi::export]
pub fn pe_diarizer_dominant_speaker_label(
    timeline: Vec<PeTimelineEntry>,
    start_ms: i64,
    end_ms: i64,
    overlap_threshold: f64,
    label_crosstalk_as_multiple: bool,
    current_label: String,
    last_real_speaker_label: String,
) -> String {
    let low = start_ms.min(end_ms).saturating_sub(250);
    let high = start_ms.max(end_ms).saturating_add(250);
    if timeline.is_empty() {
        return current_label;
    }

    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut last_seen: HashMap<String, i64> = HashMap::new();
    let mut total: usize = 0;
    let mut overlap_count: usize = 0;

    for entry in timeline.iter().rev() {
        if entry.at_ms < low {
            break;
        }
        if entry.at_ms <= high {
            total += 1;
            if is_overlap_label(&entry.label) {
                overlap_count += 1;
            }
            *counts.entry(entry.label.clone()).or_insert(0) += 1;
            last_seen.entry(entry.label.clone()).or_insert(entry.at_ms);
        }
    }

    if total == 0 {
        return current_label;
    }

    if label_crosstalk_as_multiple && overlap_count > 0 {
        let overlap_share = overlap_count as f64 / total as f64;
        if overlap_share >= overlap_threshold.max(0.35) {
            return OVERLAP_SPEAKER_LABEL.to_string();
        }
    }

    let chosen = counts
        .iter()
        .filter(|(label, _)| label_crosstalk_as_multiple || !is_overlap_label(label))
        .max_by(
            |(l_key, l_count), (r_key, r_count)| match l_count.cmp(r_count) {
                Ordering::Equal => {
                    let l_ts = last_seen.get(*l_key).copied().unwrap_or(0);
                    let r_ts = last_seen.get(*r_key).copied().unwrap_or(0);
                    match l_ts.cmp(&r_ts) {
                        Ordering::Equal => l_key.cmp(r_key),
                        other => other,
                    }
                }
                other => other,
            },
        )
        .map(|(label, _)| label.clone());

    if let Some(chosen) = chosen {
        return chosen;
    }
    if label_crosstalk_as_multiple {
        current_label
    } else {
        last_real_speaker_label
    }
}

fn is_overlap_label(label: &str) -> bool {
    label.trim().eq_ignore_ascii_case(OVERLAP_SPEAKER_LABEL)
}

fn dot_product(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b.iter()).map(|(&x, &y)| x * y).sum()
}

fn l2_normalize(vector: &[f64]) -> Option<Vec<f64>> {
    let mut norm_sq = 0.0_f64;
    for &v in vector {
        if !v.is_finite() {
            return None;
        }
        norm_sq += v * v;
    }
    if norm_sq <= 1e-12 {
        return None;
    }
    let inv_norm = 1.0 / norm_sq.sqrt();
    Some(vector.iter().map(|&v| v * inv_norm).collect())
}

fn cosine_similarity(a: &[f64], b: &[f64]) -> f64 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let mut dot = 0.0_f64;
    let mut norm_a = 0.0_f64;
    let mut norm_b = 0.0_f64;
    for (&x, &y) in a.iter().zip(b.iter()) {
        dot += x * y;
        norm_a += x * x;
        norm_b += y * y;
    }
    if norm_a <= 0.0 || norm_b <= 0.0 {
        return 0.0;
    }
    dot / (norm_a.sqrt() * norm_b.sqrt())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solo_frame(speaker: i64) -> PeSegFrame {
        PeSegFrame {
            silence_probability: 0.05,
            overlap_probability: 0.0,
            solo_local_speaker: Some(speaker),
            solo_confidence: 0.95,
            active_speaker_count: 1,
        }
    }

    fn silence_frame() -> PeSegFrame {
        PeSegFrame {
            silence_probability: 0.95,
            overlap_probability: 0.0,
            solo_local_speaker: None,
            solo_confidence: 0.0,
            active_speaker_count: 0,
        }
    }

    fn overlap_frame() -> PeSegFrame {
        PeSegFrame {
            silence_probability: 0.05,
            overlap_probability: 0.9,
            solo_local_speaker: None,
            solo_confidence: 0.0,
            active_speaker_count: 2,
        }
    }

    #[test]
    fn clamp_settings_enforces_all_bounds_and_hop_vs_window() {
        let clamped = pe_diarizer_clamp_settings(PeDiarizationSettings {
            similarity_threshold: 0.01,
            window_duration_sec: 0.5, // clamps to 0.75
            hop_duration_sec: 1.2,    // clamps to window_duration_sec (0.75)
            new_cluster_confirmation_windows: 0,
            hysteresis_windows: 9,
            voice_activity_rms_threshold: 0.5,
            max_speakers: 50,
            overlap_threshold: 0.99,
            label_crosstalk_as_multiple: false,
        });
        assert_eq!(clamped.similarity_threshold, 0.15);
        assert_eq!(clamped.window_duration_sec, 0.75);
        assert_eq!(clamped.hop_duration_sec, 0.75);
        assert_eq!(clamped.new_cluster_confirmation_windows, 1);
        assert_eq!(clamped.hysteresis_windows, 4);
        assert_eq!(clamped.voice_activity_rms_threshold, 0.050);
        assert_eq!(clamped.max_speakers, 12);
        assert_eq!(clamped.overlap_threshold, 0.75);
        assert!(!clamped.label_crosstalk_as_multiple);
    }

    #[test]
    fn analyze_window_detects_non_speech_heavy_overlap_and_recent_contender() {
        // Non-speech (< 12% speech frames).
        let mut mostly_silence = vec![silence_frame(); 19];
        mostly_silence.push(solo_frame(0));
        let non_speech =
            pe_diarizer_analyze_segmentation_window(mostly_silence, 100.0, 2_000, 0.35);
        assert!(!non_speech.has_speech);
        assert_eq!(non_speech.active_local_speakers, 0);

        // Heavy overlap (>= 35% of speech frames).
        let mut mixed = vec![solo_frame(0); 6];
        mixed.extend(vec![overlap_frame(); 4]);
        let heavy = pe_diarizer_analyze_segmentation_window(mixed, 100.0, 1_000, 0.35);
        assert!(heavy.has_speech);
        assert!(heavy.is_heavy_overlap);
        assert!((heavy.overlap_ratio - 0.4).abs() < 1e-9);
        assert_eq!(heavy.active_local_speakers, 2);

        // Recent contender tiebreak: speaker 0 has 10 frames earlier, speaker 1 has 8 frames
        // (>= 75% of 10 = 7) more recently -> speaker 1 wins.
        let mut handoff = vec![solo_frame(0); 10];
        handoff.extend(vec![solo_frame(1); 8]);
        let res = pe_diarizer_analyze_segmentation_window(handoff, 100.0, 1_800, 0.35);
        assert!(res.has_speech);
        assert!(!res.is_heavy_overlap);
        assert_eq!(res.dominant_solo_speaker, Some(1));
        assert_eq!(res.active_local_speakers, 1);
    }

    #[test]
    fn extract_clean_solo_samples_walks_backwards_and_skips_overlap_and_silence() {
        // 5 frames of 4 samples each = 20 samples: [0..4, 4..8, 8..12, 12..16, 16..20]
        let samples: Vec<f32> = (0..20).map(|i| i as f32).collect();
        let frames = vec![
            solo_frame(0),   // 0..4
            overlap_frame(), // 4..8 (skipped)
            solo_frame(0),   // 8..12
            silence_frame(), // 12..16 (skipped)
            solo_frame(0),   // 16..20
        ];
        // Request max 6 samples -> gets full frame 4 (16..20) + tail 2 of frame 2 (10..12)
        // in chronological order: [10, 11, 16, 17, 18, 19].
        let extracted = pe_diarizer_extract_clean_solo_samples(samples, frames, 4.0, 0, 6);
        assert_eq!(extracted, vec![10.0, 11.0, 16.0, 17.0, 18.0, 19.0]);
    }

    #[test]
    fn two_speaker_mixture_detects_subspace_combination_and_rejects_third_speaker() {
        let c1 = vec![1.0, 0.0, 0.0, 0.0];
        let c2 = vec![0.0, 1.0, 0.0, 0.0];
        // Equal mixture of c1 and c2: cosine = 0.707 to each, explained energy = 1.0.
        let mix = pe_diarizer_l2_normalize(vec![1.0, 1.0, 0.0, 0.0]).unwrap();
        let res = pe_diarizer_is_likely_two_speaker_mixture(mix, vec![c1.clone(), c2.clone()]);
        assert!(res.is_mixture);
        assert!((res.explained_energy - 1.0).abs() < 1e-9);

        // Orthogonal 3rd speaker: cosine = 0 to both -> not a mixture.
        let c3 = vec![0.0, 0.0, 1.0, 0.0];
        let res3 = pe_diarizer_is_likely_two_speaker_mixture(c3, vec![c1, c2]);
        assert!(!res3.is_mixture);
        assert_eq!(res3.explained_energy, 0.0);
    }

    #[test]
    fn l2_normalize_and_cosine_similarity_handle_edge_cases() {
        assert_eq!(pe_diarizer_l2_normalize(vec![0.0, 0.0]), None);
        assert_eq!(pe_diarizer_l2_normalize(vec![1.0, f64::NAN]), None);
        let norm = pe_diarizer_l2_normalize(vec![3.0, 4.0]).unwrap();
        assert!((norm[0] - 0.6).abs() < 1e-9);
        assert!((norm[1] - 0.8).abs() < 1e-9);

        assert!((pe_diarizer_cosine_similarity(vec![1.0, 0.0], vec![1.0, 0.0]) - 1.0).abs() < 1e-9);
        assert_eq!(
            pe_diarizer_cosine_similarity(vec![1.0], vec![1.0, 0.0]),
            0.0
        );
        assert_eq!(pe_diarizer_cosine_similarity(vec![], vec![]), 0.0);
    }

    #[test]
    fn dominant_speaker_label_handles_crosstalk_tiebreak_and_fallback() {
        let timeline = vec![
            PeTimelineEntry {
                at_ms: 1_000,
                label: "Speaker 1".to_string(),
            },
            PeTimelineEntry {
                at_ms: 1_200,
                label: "Multiple".to_string(),
            },
            PeTimelineEntry {
                at_ms: 1_400,
                label: "Multiple".to_string(),
            },
            PeTimelineEntry {
                at_ms: 1_600,
                label: "Speaker 2".to_string(),
            },
        ];

        // 2/4 = 0.50 >= max(0.35, 0.35) -> "Multiple" when enabled.
        assert_eq!(
            pe_diarizer_dominant_speaker_label(
                timeline.clone(),
                1_000,
                1_600,
                0.35,
                true,
                "Speaker 2".to_string(),
                "Speaker 2".to_string(),
            ),
            "Multiple"
        );

        // When crosstalk labeling is disabled, "Multiple" is filtered out; Speaker 1 & Speaker 2
        // tie at 1 each, so more recently seen Speaker 2 (1_600 > 1_000) wins.
        assert_eq!(
            pe_diarizer_dominant_speaker_label(
                timeline,
                1_000,
                1_600,
                0.35,
                false,
                "Multiple".to_string(),
                "Speaker 1".to_string(),
            ),
            "Speaker 2"
        );

        // Only "Multiple" entries with label_crosstalk_as_multiple == false -> falls back to last_real_speaker_label.
        let only_overlap = vec![PeTimelineEntry {
            at_ms: 2_000,
            label: "Multiple".to_string(),
        }];
        assert_eq!(
            pe_diarizer_dominant_speaker_label(
                only_overlap,
                1_900,
                2_100,
                0.35,
                false,
                "Multiple".to_string(),
                "Speaker 1".to_string(),
            ),
            "Speaker 1"
        );
    }
}
