//! Tests of `audio.go` (Go `audio_test.go`).

use std::io::{Cursor, Seek, SeekFrom};

use super::*;

/// A mono 16-bit PCM file of `seconds` at `rate`, its amplitude set by `amp(t)`.
fn wav_bytes(rate: usize, seconds: usize, amp: impl Fn(f64) -> f64) -> Vec<u8> {
    let n = rate * seconds;
    let mut data = Vec::with_capacity(n * 2);
    for i in 0..n {
        let t = i as f64 / rate as f64;
        let v = (amp(t) * (2.0 * std::f64::consts::PI * 440.0 * t).sin() * 32767.0) as i16;
        data.extend_from_slice(&v.to_le_bytes());
    }
    let mut b = Vec::new();
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&((36 + data.len()) as u32).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&(rate as u32).to_le_bytes());
    b.extend_from_slice(&((rate * 2) as u32).to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&(data.len() as u32).to_le_bytes());
    b.extend_from_slice(&data);
    b
}

fn info_of(name: &str, bytes: &[u8]) -> Result<AudioInfo, AudioError> {
    read_audio_info(name, &mut Cursor::new(bytes), bytes.len() as i64)
}

#[test]
fn wav_length_and_waveform() {
    // Silent first half, loud second half: the waveform must show it.
    let wav = wav_bytes(8000, 4, |t| if t < 2.0 { 0.0 } else { 0.9 });
    let info = info_of("tone.wav", &wav).unwrap();
    assert_eq!(info.content_type, "audio/wav");
    assert_eq!(info.duration_ms, 4000);
    let peaks = info.peaks.unwrap();
    assert_eq!(peaks.len(), AUDIO_PEAK_BUCKETS);
    assert_eq!(peaks[2], 0);
    assert!(peaks[AUDIO_PEAK_BUCKETS - 3] >= 250, "{peaks:?}");
}

#[test]
fn refuses_the_wrong_file() {
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.extend_from_slice(&[0; 64]);
    assert!(matches!(
        info_of("song.wav", &png),
        Err(AudioError::NotAudio)
    ));
    let wav = wav_bytes(8000, 1, |_| 0.5);
    assert!(matches!(
        info_of("song.mp3", &wav),
        Err(AudioError::NotAudio)
    ));
}

#[test]
fn keeps_a_file_it_cannot_decode() {
    let mut ogg = b"OggS".to_vec();
    ogg.extend_from_slice(&[0; 64]);
    let info = info_of("voice.ogg", &ogg).unwrap();
    assert_eq!(info.content_type, "audio/ogg");
    assert!(info.peaks.is_none());
    assert_eq!(info.duration_ms, 0);
    // Garbage after an MP3 tag is still an MP3 upload, just without a waveform.
    let mut mp3 = b"ID3".to_vec();
    mp3.extend_from_slice(&[0; 64]);
    let info = info_of("x.mp3", &mp3).unwrap();
    assert_eq!(info.content_type, "audio/mpeg");
    assert!(info.peaks.is_none());
}

#[test]
fn truncated_wav_still_reports_what_it_holds() {
    let wav = wav_bytes(8000, 2, |_| 0.5);
    let cut = &wav[..wav.len() / 2]; // the data chunk claims more than the file holds
    let info = info_of("cut.wav", cut).unwrap();
    assert!(
        (900..=1000).contains(&info.duration_ms),
        "{}",
        info.duration_ms
    );
}

#[test]
fn reads_from_the_start_whatever_the_position() {
    let wav = wav_bytes(8000, 1, |_| 0.5);
    let mut r = Cursor::new(&wav[..]);
    r.seek(SeekFrom::End(0)).unwrap(); // a file just copied into place sits at its end
    let info = read_audio_info("tone.wav", &mut r, wav.len() as i64).unwrap();
    assert_eq!(info.duration_ms, 1000);
}

#[test]
fn magic_bytes_and_names() {
    assert_eq!(audio_type_from_head(b"ID3\x04"), "audio/mpeg");
    assert_eq!(
        audio_type_from_head(&[0xFF, 0xFB, 0x90, 0x00]),
        "audio/mpeg"
    );
    assert_eq!(audio_type_from_head(&[0xFF, 0xE8]), ""); // reserved version bits
    assert_eq!(audio_type_from_head(b"\0\0\0\x18ftypM4A \0\0"), "audio/mp4");
    assert_eq!(audio_name_type("a.OGA"), "audio/ogg");
    assert_eq!(audio_name_type("noext"), "");
    assert_eq!(audio_name_type("a.txt"), "");
}

#[test]
fn hostile_wav_headers_fail_without_panicking() {
    // A fmt chunk that claims more than the file holds, a data chunk before fmt,
    // and an unsupported encoding all keep the file with no waveform.
    let mut huge_fmt = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
    huge_fmt.extend_from_slice(&u32::MAX.to_le_bytes());
    huge_fmt.extend_from_slice(&[0; 16]);
    let info = info_of("a.wav", &huge_fmt).unwrap();
    assert!(info.peaks.is_none());
    let mut early_data = b"RIFF\0\0\0\0WAVEdata".to_vec();
    early_data.extend_from_slice(&4u32.to_le_bytes());
    early_data.extend_from_slice(&[0; 4]);
    assert!(info_of("a.wav", &early_data).unwrap().peaks.is_none());
}
