//! Portable meeting speaker-to-mic acoustic bleed suppression engine.
//!
//! Two-layer suppression for dual-channel meeting recordings:
//! 1. Audio-level energy gating (tracks recent remote linear RMS, gates low-level bleed
//!    while preserving close-mic barge-in).
//! 2. Transcript-level cross-channel near-duplicate suppression and premature `"Me"`
//!    segment retraction when the remote channel finalizes slightly afterward.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Minimal transcript segment projection passed across FFI for premature `"Me"` retraction.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct PeBleedSegment {
    pub id: String,
    pub speaker: String,
    pub text: String,
    pub start_ms: i64,
    pub end_ms: i64,
}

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
    bleed_ratio_threshold: f32,
    barge_in_mic_rms_threshold: f32,
    transcript_overlap_lag_ms: i64,
    transcript_overlap_lead_ms: i64,
}

#[uniffi::export]
impl PeBleedSuppressor {
    #[uniffi::constructor]
    pub fn new(
        remote_active_rms_threshold: f32,
        remote_activity_window_ms: i64,
        bleed_ratio_threshold: f32,
        barge_in_mic_rms_threshold: f32,
        transcript_overlap_lag_ms: i64,
        transcript_overlap_lead_ms: i64,
    ) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(BleedState::default()),
            remote_active_rms_threshold,
            remote_activity_window_ms: remote_activity_window_ms.max(50),
            bleed_ratio_threshold,
            barge_in_mic_rms_threshold,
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

    /// Records the linear RMS energy (`0...1`) of an incoming remote system-audio PCM buffer.
    pub fn record_remote_audio_rms(&self, rms: f32, at_ms: i64) {
        if !rms.is_finite() {
            return;
        }
        let clamped = rms.max(0.0);
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(last) = st.energy_samples.last_mut()
            && at_ms >= last.at_ms
            && at_ms.saturating_sub(last.at_ms) < 40
        {
            last.rms = last.rms.max(clamped);
            last.at_ms = at_ms;
        } else {
            st.energy_samples.push(EnergySample {
                at_ms,
                rms: clamped,
            });
        }

        let cutoff = at_ms.saturating_sub(12_000);
        if st.energy_samples.len() > 64
            && let Some(first_keep) = st.energy_samples.iter().position(|s| s.at_ms >= cutoff)
            && first_keep > 0
        {
            st.energy_samples.drain(..first_keep);
        }
    }

    /// Returns `true` when the microphone buffer's energy looks like low-level speaker bleed
    /// during active remote playback and should be muted before reaching the mic speech analyzer.
    pub fn should_gate_mic_buffer(&self, rms: f32, at_ms: i64) -> bool {
        if !rms.is_finite() || rms < 0.002 || rms >= self.barge_in_mic_rms_threshold {
            return false;
        }
        let peak_remote_rms = {
            let st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let mut peak: f32 = 0.0;
            for sample in st.energy_samples.iter().rev() {
                let age = at_ms.saturating_sub(sample.at_ms);
                if age > self.remote_activity_window_ms {
                    break;
                }
                if age >= -100 && sample.rms > peak {
                    peak = sample.rms;
                }
            }
            peak
        };
        if peak_remote_rms < self.remote_active_rms_threshold {
            return false;
        }
        rms < peak_remote_rms * self.bleed_ratio_threshold
    }

    pub fn update_remote_partial(&self, text: String, at_ms: i64) {
        let tokens = normalized_tokens(&text);
        let mut st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if tokens.is_empty() {
            st.remote_partial = None;
        } else {
            st.remote_partial = Some(RemotePartialRecord { at_ms, tokens });
        }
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

    pub fn should_suppress_mic_partial(&self, text: String, at_ms: i64) -> bool {
        let mic_tokens = normalized_tokens(&text);
        if mic_tokens.is_empty() {
            return false;
        }

        let st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let has_telemetry = !st.energy_samples.is_empty();
        let remote_active = remote_audio_was_active(
            &st.energy_samples,
            at_ms,
            at_ms,
            self.remote_active_rms_threshold,
            self.remote_activity_window_ms,
        );

        if let Some(partial) = &st.remote_partial
            && at_ms.abs_diff(partial.at_ms) <= 4_000
            && is_bleed_match(
                &mic_tokens,
                &partial.tokens,
                at_ms,
                at_ms,
                partial.at_ms.saturating_sub(1_500),
                partial.at_ms,
                has_telemetry,
                remote_active,
                self.transcript_overlap_lag_ms,
                self.transcript_overlap_lead_ms,
            )
        {
            return true;
        }

        for seg in st.remote_segments.iter().rev() {
            if at_ms > seg.end_ms.saturating_add(self.transcript_overlap_lag_ms) {
                continue;
            }
            if is_bleed_match(
                &mic_tokens,
                &seg.tokens,
                at_ms,
                at_ms,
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

        false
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

    /// Identifies recent `"Me"` segments in `segments` that were prematurely emitted from speaker
    /// bleed before the remote channel finalized the same utterance.
    pub fn retractable_mic_segment_ids(
        &self,
        remote_text: String,
        start_ms: i64,
        end_ms: i64,
        segments: Vec<PeBleedSegment>,
    ) -> Vec<String> {
        let remote_tokens = normalized_tokens(&remote_text);
        if remote_tokens.is_empty() {
            return Vec::new();
        }
        let normalized_end = start_ms.max(end_ms);

        let energy_snapshot = {
            let st = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            st.energy_samples.clone()
        };
        let has_telemetry = !energy_snapshot.is_empty();

        let mut ids = Vec::new();
        let stop_before = start_ms
            .saturating_sub(self.transcript_overlap_lead_ms)
            .saturating_sub(2_000);
        for seg in segments.iter().rev() {
            if seg.end_ms < stop_before {
                break;
            }
            if !seg.speaker.trim().eq_ignore_ascii_case("me") {
                continue;
            }
            if seg.start_ms > normalized_end.saturating_add(self.transcript_overlap_lag_ms)
                || seg.end_ms < start_ms.saturating_sub(self.transcript_overlap_lead_ms)
            {
                continue;
            }

            let mic_tokens = normalized_tokens(&seg.text);
            if mic_tokens.is_empty() {
                continue;
            }

            let remote_active = remote_audio_was_active(
                &energy_snapshot,
                seg.start_ms,
                seg.end_ms,
                self.remote_active_rms_threshold,
                self.remote_activity_window_ms,
            );

            if is_bleed_match(
                &mic_tokens,
                &remote_tokens,
                seg.start_ms,
                seg.end_ms,
                start_ms,
                normalized_end,
                has_telemetry,
                remote_active,
                self.transcript_overlap_lag_ms,
                self.transcript_overlap_lead_ms,
            ) {
                ids.push(seg.id.clone());
            }
        }
        ids
    }
}

/// Unicode alphanumeric tokenization stripping straight and curly apostrophes,
/// matching Swift's `CharacterSet.alphanumerics` tokenization.
#[uniffi::export]
pub fn pe_bleed_normalized_tokens(text: String) -> Vec<String> {
    normalized_tokens(&text)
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
        PeBleedSuppressor::new(0.015, 450, 0.65, 0.14, 3_500, 2_500)
    }

    #[test]
    fn normalized_tokens_strips_apostrophes_and_splits_unicode() {
        assert_eq!(
            pe_bleed_normalized_tokens("Let's ship it—don\u{2019}t wait! Café 2026.".to_string()),
            vec!["lets", "ship", "it", "dont", "wait", "café", "2026"]
        );
        assert!(pe_bleed_normalized_tokens("   ... — '' ".to_string()).is_empty());
    }

    #[test]
    fn layer1_gating_barge_in_and_window_expiry() {
        let sup = default_suppressor();

        // Remote audio actively playing (~0.14 RMS at t=1000ms).
        sup.record_remote_audio_rms(0.14, 1_000);
        // Coalescing within 40ms keeps max RMS.
        sup.record_remote_audio_rms(0.05, 1_020);

        // Low-level bleed is gated.
        assert!(sup.should_gate_mic_buffer(0.045, 1_080));
        // Below noise floor (0.002) is not gated.
        assert!(!sup.should_gate_mic_buffer(0.001, 1_080));
        // Strong close-mic barge-in (>= 0.14) passes through.
        assert!(!sup.should_gate_mic_buffer(0.18, 1_080));
        // Non-finite values are safely ignored.
        assert!(!sup.should_gate_mic_buffer(f32::NAN, 1_080));
        // After activity window expires (450ms), quiet local speech passes through.
        assert!(!sup.should_gate_mic_buffer(0.03, 1_700));
    }

    #[test]
    fn layer1_energy_pruning_caps_stale_samples() {
        let sup = default_suppressor();
        for i in 0..80 {
            sup.record_remote_audio_rms(0.10, i * 200);
        }
        // Latest is at t = 15_800; cutoff is 3_800. Old samples pruned, recent still gates.
        assert!(sup.should_gate_mic_buffer(0.03, 15_900));
        sup.reset();
        assert!(!sup.should_gate_mic_buffer(0.03, 15_900));
    }

    #[test]
    fn layer2_suppresses_mic_partials_and_finals_when_remote_leads() {
        let sup = default_suppressor();
        sup.record_remote_audio_rms(0.16, 10_200);

        sup.update_remote_partial("We should ship the migration script".to_string(), 11_500);
        assert!(sup.should_suppress_mic_partial(
            "we should ship the migration script".to_string(),
            11_650
        ));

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
    fn layer2_suppresses_mic_final_matching_active_remote_partial() {
        let sup = default_suppressor();
        sup.update_remote_partial(
            "Let's review the deployment checklist together".to_string(),
            7_200,
        );
        assert!(sup.should_suppress_mic_final(
            "lets review the deployment checklist together".to_string(),
            5_100,
            7_350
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
        sup.record_remote_audio_rms(0.15, 40_500);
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
        sup.record_remote_audio_rms(0.001, 45_200);
        assert!(!sup.should_suppress_mic_final("Okay".to_string(), 45_000, 45_400));

        // Short "Okay" spoken directly during active remote speech -> suppressed.
        assert!(sup.should_suppress_mic_final("Okay".to_string(), 40_200, 40_600));
    }

    #[test]
    fn layer2_retracts_premature_me_segment_on_late_remote_final() {
        let sup = default_suppressor();
        let segments = vec![
            PeBleedSegment {
                id: "seg-old".to_string(),
                speaker: "Me".to_string(),
                text: "Can you walk us through the API benchmarks?".to_string(),
                start_ms: 1_000,
                end_ms: 3_000,
            },
            PeBleedSegment {
                id: "seg-other".to_string(),
                speaker: "Speaker 1".to_string(),
                text: "Can you walk us through the API benchmarks?".to_string(),
                start_ms: 20_000,
                end_ms: 22_500,
            },
            PeBleedSegment {
                id: "seg-me-bleed".to_string(),
                speaker: " Me ".to_string(),
                text: "Can you walk us through the API benchmarks?".to_string(),
                start_ms: 20_000,
                end_ms: 22_800,
            },
        ];

        let retracted = sup.retractable_mic_segment_ids(
            "Can you walk us through the API benchmarks?".to_string(),
            20_100,
            23_000,
            segments,
        );
        assert_eq!(retracted, vec!["seg-me-bleed".to_string()]);
    }
}
