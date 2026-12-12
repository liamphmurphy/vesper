//! Portable 24 kHz PCM framing/chunking, RMS energy metering, VAD barge-in tick evaluation,
//! and microphone/reopen session state transitions for Live Voice (macOS & iOS).

use crate::companion::live_voice::{
    CcCompLiveVoicePhase, cc_comp_live_voice_barge_in_should_interrupt,
    cc_comp_live_voice_utterance_ended,
};

/// Default server PCM sample rate when `X-Speech-Sample-Rate` is absent or invalid.
pub const LV_DEFAULT_SAMPLE_RATE: u32 = 24_000;
/// 16-bit mono PCM uses 2 bytes per sample.
pub const LV_PCM_BYTES_PER_SAMPLE: u32 = 2;
/// Default streaming batch duration in milliseconds (50 ms at 24 kHz = 2,400 bytes).
pub const LV_DEFAULT_BATCH_MS: u32 = 50;
/// Default bytes per batch handed to the audio player.
pub const LV_DEFAULT_BATCH_BYTES: u32 = 2_400;
/// Maximum error response body bytes to read from a failed speech stream.
pub const LV_MAX_ERROR_BYTES: u32 = 16 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum LvStreamStartKind {
    Audio,
    Limited,
    Refused,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct LvStreamStartDecision {
    pub kind: LvStreamStartKind,
    pub sample_rate: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct LvPcmFrameResult {
    pub chunks: Vec<Vec<u8>>,
    pub remainder: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum LvReopenAction {
    Cancel,
    Schedule,
    Keep,
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct LvReopenDecision {
    pub action: LvReopenAction,
    pub delay_secs: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum LvTickAction {
    None,
    EndUtterance,
    Interrupt,
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct LvTickDecision {
    pub action: LvTickAction,
    pub peak_level: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct LvMicInput {
    pub ready: bool,
    pub muted: bool,
    pub suspended: bool,
    pub has_problem: bool,
    pub phase: CcCompLiveVoicePhase,
    pub cooling_down: bool,
    pub speaking: bool,
    pub revealing: bool,
    pub allow_barge_in: bool,
}

/// Computes the 2-byte-aligned PCM16 batch size in bytes for `sample_rate` Hz and `frame_ms` ms.
/// Falls back to `LV_DEFAULT_SAMPLE_RATE` / `LV_DEFAULT_BATCH_MS` when inputs are 0.
#[uniffi::export]
pub fn lv_pcm_batch_bytes(sample_rate: u32, frame_ms: u32) -> u32 {
    let rate = if sample_rate == 0 {
        LV_DEFAULT_SAMPLE_RATE
    } else {
        sample_rate
    };
    let ms = if frame_ms == 0 {
        LV_DEFAULT_BATCH_MS
    } else {
        frame_ms
    };
    let raw = ((rate as u64) * (ms as u64) * (LV_PCM_BYTES_PER_SAMPLE as u64)) / 1000;
    let aligned = (raw / (LV_PCM_BYTES_PER_SAMPLE as u64)) * (LV_PCM_BYTES_PER_SAMPLE as u64);
    aligned
        .max(LV_PCM_BYTES_PER_SAMPLE as u64)
        .min(u32::MAX as u64) as u32
}

/// Appends `incoming` bytes to `pending`, slices out 2-byte-aligned `batch_bytes` PCM16 chunks,
/// and flushes any remaining bytes when `flush` is true.
#[uniffi::export]
pub fn lv_pcm_chunk_bytes(
    mut pending: Vec<u8>,
    incoming: Vec<u8>,
    batch_bytes: u32,
    flush: bool,
) -> LvPcmFrameResult {
    let step = {
        let requested = if batch_bytes == 0 {
            LV_DEFAULT_BATCH_BYTES
        } else {
            batch_bytes
        };
        let aligned = (requested / LV_PCM_BYTES_PER_SAMPLE) * LV_PCM_BYTES_PER_SAMPLE;
        aligned.max(LV_PCM_BYTES_PER_SAMPLE) as usize
    };

    pending.extend_from_slice(&incoming);

    let mut chunks = Vec::new();
    let mut offset = 0usize;
    while pending.len().saturating_sub(offset) >= step {
        chunks.push(pending[offset..offset + step].to_vec());
        offset += step;
    }

    let mut remainder = if offset == 0 {
        pending
    } else {
        pending[offset..].to_vec()
    };

    if flush && !remainder.is_empty() {
        chunks.push(std::mem::take(&mut remainder));
    }

    LvPcmFrameResult { chunks, remainder }
}

/// Computes normalized RMS energy in `[0.0, 1.0]` from little-endian 16-bit signed mono PCM bytes.
/// Any trailing odd byte is ignored.
#[uniffi::export]
pub fn lv_pcm16_rms_level(pcm_bytes: Vec<u8>) -> f32 {
    let sample_count = pcm_bytes.len() / 2;
    if sample_count == 0 {
        return 0.0;
    }
    let mut sum_sq: f64 = 0.0;
    for pair in pcm_bytes.as_chunks::<2>().0 {
        let sample = i16::from_le_bytes([pair[0], pair[1]]) as f64 / 32768.0;
        sum_sq += sample * sample;
    }
    let rms = (sum_sq / (sample_count as f64)).sqrt();
    if rms.is_finite() {
        (rms as f32).clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Classifies the HTTP response headers of the speech stream endpoint.
#[uniffi::export]
pub fn lv_speech_stream_classify_response(
    status_code: u16,
    sample_rate_header: Option<String>,
) -> LvStreamStartDecision {
    match status_code {
        200 => {
            let parsed = sample_rate_header
                .as_deref()
                .and_then(|raw| raw.trim().parse::<u32>().ok())
                .filter(|&rate| rate > 0)
                .unwrap_or(LV_DEFAULT_SAMPLE_RATE);
            LvStreamStartDecision {
                kind: LvStreamStartKind::Audio,
                sample_rate: parsed,
            }
        }
        429 => LvStreamStartDecision {
            kind: LvStreamStartKind::Limited,
            sample_rate: LV_DEFAULT_SAMPLE_RATE,
        },
        409 => LvStreamStartDecision {
            kind: LvStreamStartKind::Refused,
            sample_rate: LV_DEFAULT_SAMPLE_RATE,
        },
        _ => LvStreamStartDecision {
            kind: LvStreamStartKind::Failed,
            sample_rate: LV_DEFAULT_SAMPLE_RATE,
        },
    }
}

/// Determines whether the microphone should be open for the current Live Voice session state.
///
/// When `allow_barge_in` is true (iOS full-duplex with echo cancellation), the mic also stays
/// open while `phase == Replying && speaking` so the user can talk over the persona.
#[uniffi::export]
pub fn lv_should_mic_be_open(input: LvMicInput) -> bool {
    let available = input.ready && !input.muted && !input.suspended && !input.has_problem;
    if !available {
        return false;
    }
    let persons_turn = input.phase == CcCompLiveVoicePhase::Listening
        && !input.cooling_down
        && !input.speaking
        && !input.revealing;
    let over_answer =
        input.allow_barge_in && input.phase == CcCompLiveVoicePhase::Replying && input.speaking;
    persons_turn || over_answer
}

/// Evaluates whether the echo-cooldown reopen timer should be cancelled, scheduled, or kept.
#[uniffi::export]
pub fn lv_reopen_decision(
    prev_phase: CcCompLiveVoicePhase,
    current_phase: CcCompLiveVoicePhase,
    resume_cooldown: f64,
    speaking: bool,
    revealing: bool,
) -> LvReopenDecision {
    if current_phase != CcCompLiveVoicePhase::Listening || speaking || revealing {
        return LvReopenDecision {
            action: LvReopenAction::Cancel,
            delay_secs: 0.0,
        };
    }
    if prev_phase != CcCompLiveVoicePhase::Listening && resume_cooldown > 0.0 {
        return LvReopenDecision {
            action: LvReopenAction::Schedule,
            delay_secs: resume_cooldown,
        };
    }
    LvReopenDecision {
        action: LvReopenAction::Keep,
        delay_secs: 0.0,
    }
}

/// Evaluates one Live Voice polling tick: end-of-utterance detection while listening, and
/// RMS/energy VAD barge-in detection while replying (when `allow_barge_in` is true).
#[allow(clippy::too_many_arguments)]
#[uniffi::export]
pub fn lv_tick_decision(
    phase: CcCompLiveVoicePhase,
    transcript: String,
    last_change_epoch_secs: f64,
    now_epoch_secs: f64,
    settled: bool,
    mic_level: f32,
    peak_level: f32,
    allow_barge_in: bool,
) -> LvTickDecision {
    match phase {
        CcCompLiveVoicePhase::Listening => {
            let ended = cc_comp_live_voice_utterance_ended(
                transcript,
                last_change_epoch_secs,
                now_epoch_secs,
                settled,
            );
            LvTickDecision {
                action: if ended {
                    LvTickAction::EndUtterance
                } else {
                    LvTickAction::None
                },
                peak_level,
            }
        }
        CcCompLiveVoicePhase::Replying if allow_barge_in => {
            let next_peak = if mic_level.is_finite() {
                peak_level.max(mic_level)
            } else {
                peak_level
            };
            let interrupt = cc_comp_live_voice_barge_in_should_interrupt(transcript, next_peak);
            LvTickDecision {
                action: if interrupt {
                    LvTickAction::Interrupt
                } else {
                    LvTickAction::None
                },
                peak_level: next_peak,
            }
        }
        CcCompLiveVoicePhase::Replying
        | CcCompLiveVoicePhase::Sending
        | CcCompLiveVoicePhase::Waiting => LvTickDecision {
            action: LvTickAction::None,
            peak_level,
        },
    }
}

/// Returns the active audio meter level for the Live Voice orb/indicator.
#[uniffi::export]
pub fn lv_display_level(
    phase: CcCompLiveVoicePhase,
    voice_level: f32,
    mic_level: f32,
    listening: bool,
) -> f32 {
    if phase == CcCompLiveVoicePhase::Replying {
        voice_level
    } else if listening {
        mic_level
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pcm_batch_bytes_computes_24khz_50ms_and_aligns() {
        assert_eq!(lv_pcm_batch_bytes(24_000, 50), 2_400);
        assert_eq!(lv_pcm_batch_bytes(0, 0), 2_400);
        assert_eq!(lv_pcm_batch_bytes(16_000, 50), 1_600);
        // Always even (2-byte sample aligned) and at least 2 bytes.
        assert_eq!(lv_pcm_batch_bytes(100, 1) % 2, 0);
        assert!(lv_pcm_batch_bytes(100, 1) >= 2);
    }

    #[test]
    fn pcm_chunk_bytes_frames_and_flushes() {
        let first = lv_pcm_chunk_bytes(vec![], vec![1, 2, 3, 4, 5], 4, false);
        assert_eq!(first.chunks, vec![vec![1, 2, 3, 4]]);
        assert_eq!(first.remainder, vec![5]);

        let second = lv_pcm_chunk_bytes(first.remainder, vec![6, 7, 8, 9, 10], 4, false);
        assert_eq!(second.chunks, vec![vec![5, 6, 7, 8]]);
        assert_eq!(second.remainder, vec![9, 10]);

        let flushed = lv_pcm_chunk_bytes(second.remainder, vec![], 4, true);
        assert_eq!(flushed.chunks, vec![vec![9, 10]]);
        assert!(flushed.remainder.is_empty());
    }

    #[test]
    fn pcm16_rms_level_handles_silence_and_full_scale() {
        assert_eq!(lv_pcm16_rms_level(vec![]), 0.0);
        assert_eq!(lv_pcm16_rms_level(vec![0, 0, 0, 0]), 0.0);

        let full_scale: Vec<u8> = [i16::MAX, i16::MIN]
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect();
        let rms = lv_pcm16_rms_level(full_scale);
        assert!(rms > 0.99 && rms <= 1.0, "expected ~1.0, got {rms}");
    }

    #[test]
    fn speech_stream_classify_response_maps_status_and_rate() {
        assert_eq!(
            lv_speech_stream_classify_response(200, Some("48000".to_string())),
            LvStreamStartDecision {
                kind: LvStreamStartKind::Audio,
                sample_rate: 48_000,
            }
        );
        assert_eq!(
            lv_speech_stream_classify_response(200, Some("invalid".to_string())),
            LvStreamStartDecision {
                kind: LvStreamStartKind::Audio,
                sample_rate: 24_000,
            }
        );
        assert_eq!(
            lv_speech_stream_classify_response(429, None).kind,
            LvStreamStartKind::Limited
        );
        assert_eq!(
            lv_speech_stream_classify_response(409, None).kind,
            LvStreamStartKind::Refused
        );
        assert_eq!(
            lv_speech_stream_classify_response(503, None).kind,
            LvStreamStartKind::Failed
        );
    }

    #[test]
    fn mic_gate_distinguishes_macos_and_ios_barge_in() {
        let base = LvMicInput {
            ready: true,
            muted: false,
            suspended: false,
            has_problem: false,
            phase: CcCompLiveVoicePhase::Replying,
            cooling_down: false,
            speaking: true,
            revealing: false,
            allow_barge_in: false,
        };
        assert!(!lv_should_mic_be_open(base));
        assert!(lv_should_mic_be_open(LvMicInput {
            allow_barge_in: true,
            ..base
        }));
        assert!(!lv_should_mic_be_open(LvMicInput {
            muted: true,
            allow_barge_in: true,
            ..base
        }));
        assert!(lv_should_mic_be_open(LvMicInput {
            phase: CcCompLiveVoicePhase::Listening,
            speaking: false,
            ..base
        }));
    }

    #[test]
    fn reopen_decision_schedules_cancels_and_keeps() {
        assert_eq!(
            lv_reopen_decision(
                CcCompLiveVoicePhase::Replying,
                CcCompLiveVoicePhase::Listening,
                0.35,
                false,
                false
            ),
            LvReopenDecision {
                action: LvReopenAction::Schedule,
                delay_secs: 0.35,
            }
        );
        assert_eq!(
            lv_reopen_decision(
                CcCompLiveVoicePhase::Listening,
                CcCompLiveVoicePhase::Listening,
                0.35,
                false,
                false
            )
            .action,
            LvReopenAction::Keep
        );
        assert_eq!(
            lv_reopen_decision(
                CcCompLiveVoicePhase::Replying,
                CcCompLiveVoicePhase::Listening,
                0.35,
                true,
                false
            )
            .action,
            LvReopenAction::Cancel
        );
    }

    #[test]
    fn tick_decision_handles_end_utterance_and_barge_in() {
        let end = lv_tick_decision(
            CcCompLiveVoicePhase::Listening,
            "hello world".to_string(),
            100.0,
            101.0,
            true,
            0.1,
            0.0,
            true,
        );
        assert_eq!(end.action, LvTickAction::EndUtterance);

        let barge = lv_tick_decision(
            CcCompLiveVoicePhase::Replying,
            "wait stop".to_string(),
            100.0,
            100.2,
            false,
            0.5,
            0.2,
            true,
        );
        assert_eq!(barge.action, LvTickAction::Interrupt);
        assert_eq!(barge.peak_level, 0.5);

        let no_barge = lv_tick_decision(
            CcCompLiveVoicePhase::Replying,
            "wait stop".to_string(),
            100.0,
            100.2,
            false,
            0.5,
            0.2,
            false,
        );
        assert_eq!(no_barge.action, LvTickAction::None);
    }
}
