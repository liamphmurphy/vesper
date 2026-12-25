//! Portable meeting speaker-to-mic acoustic bleed suppression engine.
//!
//! Two-layer suppression for dual-channel meeting recordings:
//! 1. Audio-level energy gating (tracks recent remote linear RMS, gates low-level bleed
//!    while preserving close-mic barge-in).
//! 2. Transcript-level cross-channel near-duplicate suppression and premature `"Me"`
//!    segment retraction when the remote channel finalizes slightly afterward.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone)]
struct EnergySample {
    at_ms: i64,
    rms: f32,
}

#[derive(Debug, Clone)]
struct RemoteSegmentRecord {
    start_ms: i64,
    end_ms: i64,
    tokens: Vec<String>,
}

#[derive(Debug, Clone)]
struct RemotePartialRecord {
    at_ms: i64,
    tokens: Vec<String>,
}

#[derive(Debug, Default)]
struct BleedState {
    energy_samples: Vec<EnergySample>,
    remote_segments: Vec<RemoteSegmentRecord>,
    remote_partial: Option<RemotePartialRecord>,
}

/// Thread-safe, stateful bleed suppressor exported to Swift via UniFFI.
/// Holds no callbacks under its internal lock.
#[derive(Debug, uniffi::Object)]
pub struct PeBleedSuppressor {
    inner: Mutex<BleedState>,
    remote_active_rms_threshold: f32,
    remote_activity_window_ms: i64,
    transcript_overlap_lag_ms: i64,
    transcript_overlap_lead_ms: i64,
}

#[uniffi::export]
impl PeBleedSuppressor {
    #[uniffi::constructor]
    pub fn new(
        remote_active_rms_threshold: f32,
        remote_activity_window_ms: i64,
        transcript_overlap_lag_ms: i64,
        transcript_overlap_lead_ms: i64,
    ) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(BleedState::default()),
            remote_active_rms_threshold,
            remote_activity_window_ms: remote_activity_window_ms.max(50),
            transcript_overlap_lag_ms: transcript_overlap_lag_ms.max(500),
            transcript_overlap_lead_ms: transcript_overlap_lead_ms.max(500),
        })
    }

    pub fn reset(&self) {
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        st.energy_samples.clear();
        st.remote_segments.clear();
        st.remote_partial = None;
    }

    pub fn record_remote_final(&self, text: String, start_ms: i64, end_ms: i64) {
        let tokens = normalized_tokens(&text);
        let normalized_end = start_ms.max(end_ms);
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        st.remote_partial = None;
        if tokens.is_empty() {
            return;
        }
        st.remote_segments.push(RemoteSegmentRecord {
            start_ms,
            end_ms: normalized_end,
            tokens,
        });
        let cutoff = normalized_end.saturating_sub(20_000);
        st.remote_segments.retain(|s| s.end_ms >= cutoff);
        if st.remote_segments.len() > 32 {
            let excess = st.remote_segments.len() - 32;
            st.remote_segments.drain(..excess);
        }
    }

    pub fn should_suppress_mic_final(&self, text: String, start_ms: i64, end_ms: i64) -> bool {
        let mic_tokens = normalized_tokens(&text);
        if mic_tokens.is_empty() {
            return false;
        }
        let normalized_end = start_ms.max(end_ms);

        let st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let has_telemetry = !st.energy_samples.is_empty();
        let remote_active = remote_audio_was_active(
            &st.energy_samples,
            start_ms,
            normalized_end,
            self.remote_active_rms_threshold,
            self.remote_activity_window_ms,
        );

        // 1. Check against each overlapping finalized remote segment.
        let mut overlapping_segments: Vec<&RemoteSegmentRecord> = Vec::new();
        for seg in st.remote_segments.iter().rev() {
            if start_ms > seg.end_ms.saturating_add(self.transcript_overlap_lag_ms)
                || normalized_end < seg.start_ms.saturating_sub(self.transcript_overlap_lead_ms)
            {
                continue;
            }
            overlapping_segments.push(seg);
            if is_bleed_match(
                &mic_tokens,
                &seg.tokens,
                start_ms,
                normalized_end,
                seg.start_ms,
                seg.end_ms,
                has_telemetry,
                remote_active,
                self.transcript_overlap_lag_ms,
                self.transcript_overlap_lead_ms,
            ) {
                return true;
            }
        }

        // 2. Check against combined recent remote segments (handles one mic bleed segment
        //    spanning two consecutive remote segments).
        if overlapping_segments.len() >= 2 && mic_tokens.len() >= 3 {
            let mut combined_tokens: Vec<String> = Vec::new();
            let mut combined_start = i64::MAX;
            let mut combined_end = i64::MIN;
            for seg in overlapping_segments.iter().rev() {
                combined_tokens.extend(seg.tokens.iter().cloned());
                if seg.start_ms < combined_start {
                    combined_start = seg.start_ms;
                }
                if seg.end_ms > combined_end {
                    combined_end = seg.end_ms;
                }
            }
            if combined_start == i64::MAX {
                combined_start = start_ms;
            }
            if combined_end == i64::MIN {
                combined_end = normalized_end;
            }
            if is_bleed_match(
                &mic_tokens,
                &combined_tokens,
                start_ms,
                normalized_end,
                combined_start,
                combined_end,
                has_telemetry,
                remote_active,
                self.transcript_overlap_lag_ms,
                self.transcript_overlap_lead_ms,
            ) {
                return true;
            }
        }

        // 3. Check against the active remote partial (handles mic finalizing slightly ahead
        //    of the remote channel).
        if let Some(partial) = &st.remote_partial
            && start_ms <= partial.at_ms.saturating_add(self.transcript_overlap_lag_ms)
            && normalized_end >= partial.at_ms.saturating_sub(4_000)
            && is_bleed_match(
                &mic_tokens,
                &partial.tokens,
                start_ms,
                normalized_end,
                start_ms.min(partial.at_ms.saturating_sub(1_500)),
                partial.at_ms,
                has_telemetry,
                remote_active,
                self.transcript_overlap_lag_ms,
                self.transcript_overlap_lead_ms,
            )
        {
            return true;
        }

        false
    }
}

fn normalized_tokens(text: &str) -> Vec<String> {
    let stripped = text.to_lowercase().replace(['\'', '\u{2019}'], "");
    let mut tokens = Vec::new();
    let mut current = String::new();
    for ch in stripped.chars() {
        if ch.is_alphanumeric() {
            current.push(ch);
        } else if !current.is_empty() {
            tokens.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

fn remote_audio_was_active(
    samples: &[EnergySample],
    start_ms: i64,
    end_ms: i64,
    threshold: f32,
    pad_ms: i64,
) -> bool {
    let low = start_ms.saturating_sub(pad_ms);
    let high = end_ms.saturating_add(pad_ms);
    for sample in samples.iter().rev() {
        if sample.at_ms < low {
            break;
        }
        if sample.at_ms <= high && sample.rms >= threshold {
            return true;
        }
    }
    false
}

fn multiset_intersection_count(a: &[String], b: &[String]) -> usize {
    let mut counts: HashMap<&str, usize> = HashMap::with_capacity(b.len());
    for token in b {
        *counts.entry(token.as_str()).or_insert(0) += 1;
    }
    let mut common = 0;
    for token in a {
        if let Some(remaining) = counts.get_mut(token.as_str())
            && *remaining > 0
        {
            common += 1;
            *remaining -= 1;
        }
    }
    common
}

#[allow(clippy::too_many_arguments)]
fn is_bleed_match(
    mic_tokens: &[String],
    remote_tokens: &[String],
    mic_start_ms: i64,
    mic_end_ms: i64,
    remote_start_ms: i64,
    remote_end_ms: i64,
    has_audio_telemetry: bool,
    remote_audio_active: bool,
    lag_ms: i64,
    lead_ms: i64,
) -> bool {
    if mic_tokens.is_empty() || remote_tokens.is_empty() {
        return false;
    }
    if mic_start_ms > remote_end_ms.saturating_add(lag_ms)
        || mic_end_ms < remote_start_ms.saturating_sub(lead_ms)
    {
        return false;
    }

    let common = multiset_intersection_count(mic_tokens, remote_tokens);
    if common == 0 {
        return false;
    }

    let containment = common as f64 / mic_tokens.len() as f64;
    let dice = (2.0 * common as f64) / (mic_tokens.len() + remote_tokens.len()) as f64;

    // Short 1–2 word utterances (e.g. "okay", "yeah") need full token containment AND tight
    // temporal overlap (or confirmed active remote audio) so genuine user backchannels spoken
    // during pauses aren't swallowed.
    if mic_tokens.len() <= 2 {
        if containment < 1.0 {
            return false;
        }
        let direct_overlap = mic_start_ms <= remote_end_ms.saturating_add(500)
            && mic_end_ms >= remote_start_ms.saturating_sub(500);
        if remote_tokens.len() > 2 {
            return direct_overlap || (has_audio_telemetry && remote_audio_active);
        }
        if has_audio_telemetry {
            return direct_overlap || remote_audio_active;
        }
        return mic_start_ms <= remote_end_ms.saturating_add(750)
            && mic_end_ms >= remote_start_ms.saturating_sub(750);
    }

    containment >= 0.72 || dice >= 0.65
}

#[cfg(test)]
mod tests {
    use super::*;

    fn default_suppressor() -> Arc<PeBleedSuppressor> {
        PeBleedSuppressor::new(0.015, 450, 3_500, 2_500)
    }

    #[test]
    fn layer2_suppresses_mic_finals_when_remote_leads() {
        let sup = default_suppressor();

        sup.record_remote_final(
            "We should ship the migration script by Friday.".to_string(),
            10_000,
            13_200,
        );
        // Noisy/clipped bleed final matches by Dice/containment.
        assert!(sup.should_suppress_mic_final(
            "we should shift the migration script by friday".to_string(),
            10_250,
            13_500
        ));
        // Substring bleed final matches by containment.
        assert!(sup.should_suppress_mic_final(
            "migration script by friday".to_string(),
            11_400,
            13_600
        ));
    }

    #[test]
    fn layer2_suppresses_merged_bleed_across_two_remote_segments() {
        let sup = default_suppressor();
        sup.record_remote_final(
            "First we need to update the schema".to_string(),
            30_000,
            32_000,
        );
        sup.record_remote_final(
            "and then run the backfill job tonight.".to_string(),
            32_100,
            34_500,
        );
        assert!(sup.should_suppress_mic_final(
            "First we need to update the schema and then run the backfill job tonight".to_string(),
            30_200,
            34_800
        ));
    }

    #[test]
    fn layer2_preserves_genuine_speech_and_post_pause_backchannels() {
        let sup = default_suppressor();
        sup.record_remote_final(
            "Okay, let's ship the migration script by Friday.".to_string(),
            40_000,
            43_000,
        );

        // Different content overlapping remote speech -> preserved.
        assert!(!sup.should_suppress_mic_final(
            "Wait, I still need to benchmark the Postgres index first.".to_string(),
            41_800,
            44_200
        ));

        // Short backchannel "Okay" spoken after a pause when remote is silent -> preserved.
        assert!(!sup.should_suppress_mic_final("Okay".to_string(), 45_000, 45_400));

        // Short "Okay" spoken directly during active remote speech -> suppressed.
        assert!(sup.should_suppress_mic_final("Okay".to_string(), 40_200, 40_600));
    }
}
