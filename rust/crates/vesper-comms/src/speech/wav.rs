//! 16-bit mono PCM WAV parsing and encoding.
//! Ported from `server/internal/speech/wav.go`.

/// Sample rate of Gemini TTS 16-bit mono PCM when no explicit rate parameter is
/// carried in the MIME type or WAV header.
pub const DEFAULT_PCM_RATE: u32 = 24_000;

/// Returns the `data` chunk and sample rate of a 16-bit mono WAV, skipping
/// every other chunk (such as provenance/C2PA trailers). Returns `None` when
/// `bytes` is not such a WAV.
pub fn wav_data(bytes: &[u8]) -> Option<(&[u8], u32)> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut rate = DEFAULT_PCM_RATE;
    let mut off = 12usize;
    while off + 8 <= bytes.len() {
        let id = &bytes[off..off + 4];
        let size = u32::from_le_bytes([
            bytes[off + 4],
            bytes[off + 5],
            bytes[off + 6],
            bytes[off + 7],
        ]) as usize;
        let body = off + 8;
        let end = body.saturating_add(size).min(bytes.len());
        match id {
            b"fmt " => {
                if end - body >= 16 {
                    let channels = u16::from_le_bytes([bytes[body + 2], bytes[body + 3]]);
                    let bits = u16::from_le_bytes([bytes[body + 14], bytes[body + 15]]);
                    if channels != 1 || bits != 16 {
                        return None;
                    }
                    rate = u32::from_le_bytes([
                        bytes[body + 4],
                        bytes[body + 5],
                        bytes[body + 6],
                        bytes[body + 7],
                    ]);
                }
            }
            b"data" => {
                return Some((&bytes[body..end], rate));
            }
            _ => {}
        }
        // Chunks are word-aligned.
        off = end.saturating_add(size % 2);
    }
    None
}

/// Wraps 16-bit signed little-endian mono PCM in a RIFF/WAVE header.
pub fn wav_from_pcm(pcm: &[u8], rate: u32) -> Vec<u8> {
    let rate = if rate == 0 { DEFAULT_PCM_RATE } else { rate };
    let data_len = u32::try_from(pcm.len()).unwrap_or(u32::MAX);
    let riff_size = 36u32.saturating_add(data_len);
    let byte_rate = rate.saturating_mul(2);

    let mut out = Vec::with_capacity(44 + pcm.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // fmt chunk size
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&rate.to_le_bytes()); // sample rate
    out.extend_from_slice(&byte_rate.to_le_bytes()); // byte rate
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.extend_from_slice(pcm);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_round_trip_and_skips_extra_chunks() {
        let pcm = [1u8, 2, 3, 4, 5, 6];
        let wav = wav_from_pcm(&pcm, 24_000);
        assert_eq!(wav.len(), 44 + pcm.len());
        let (got_pcm, rate) = wav_data(&wav).expect("valid wav");
        assert_eq!(got_pcm, &pcm);
        assert_eq!(rate, 24_000);

        // Append a trailing provenance chunk; wav_data still extracts data.
        let mut with_trailer = wav.clone();
        with_trailer.extend_from_slice(b"JUNK");
        with_trailer.extend_from_slice(&4u32.to_le_bytes());
        with_trailer.extend_from_slice(b"c2pa");
        let (got_pcm, rate) = wav_data(&with_trailer).expect("with trailer");
        assert_eq!(got_pcm, &pcm);
        assert_eq!(rate, 24_000);

        assert!(wav_data(b"not a wav").is_none());
    }
}
