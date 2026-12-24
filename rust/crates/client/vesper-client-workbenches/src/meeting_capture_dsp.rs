//! Portable DSP math, audio mixing, loudness mapping, and transcript segment
//! relabeling/normalization for `MeetingAudioCaptureEngine`.

const SOFT_LIMIT_THRESHOLD: f32 = 0.95;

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn soft_limit_preserves_below_threshold_and_compresses_above() {
        assert_eq!(wb_meeting_soft_limit(0.5), 0.5);
        assert_eq!(wb_meeting_soft_limit(-0.95), -0.95);
        assert!((wb_meeting_soft_limit(1.5) - 1.5_f32.tanh()).abs() < 1e-6);
        assert_eq!(wb_meeting_soft_limit(f32::NAN), 0.0);
    }
}
