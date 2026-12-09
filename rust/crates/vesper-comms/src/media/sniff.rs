//! Audio/image header sniffing, WAV duration/peak extraction, and size limits
//! inlined from `server/internal/runs/{audio.go,attachments.go,chat_audio.go,chat_images.go,chat_videos.go}`
//! so `vesper-comms::media` has no dependency on `vesper-runner`.

pub const MAX_CHAT_ATTACHMENT_BYTES: usize = 25 << 20;
pub const MAX_GENERATED_IMAGE_STORAGE_BYTES: i64 = 1 << 30;
pub const MAX_AUDIO_METHOD_RUNES: usize = 200;
pub const MAX_CHAT_AUDIO_JOBS_PER_TURN: i64 = 3;
pub const MAX_VIDEO_ERROR_RUNES: usize = 1000;

pub const AUDIO_STAGE_RENDER: &str = "render";
pub const AUDIO_STAGE_SAVE: &str = "save";
pub const VIDEO_FAILURE_ERROR: &str = "error";
pub const VIDEO_FAILURE_STOPPED: &str = "stopped";
pub const REFERENCE_PERSONA: &str = "persona";
pub const REFERENCE_PERSON: &str = "person";

/// Waveform resolution: one byte per bucket.
pub const AUDIO_PEAK_BUCKETS: usize = 64;
/// Bounds how much audio is decoded for its waveform.
pub const MAX_AUDIO_DECODE_SECONDS: u64 = 3 * 3600;

/// Metadata extracted by [`read_audio_info`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AudioInfo {
    pub content_type: String,
    pub duration_ms: i32,
    pub peaks: Option<Vec<u8>>,
    pub codec: String,
}

/// Names the audio format `head` starts like by its magic bytes, or `""` when
/// it isn't one.
pub fn audio_type_from_head(head: &[u8]) -> &'static str {
    if head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WAVE" {
        return "audio/wav";
    }
    if head.starts_with(b"OggS") {
        return "audio/ogg";
    }
    if head.len() >= 12 && &head[4..8] == b"ftyp" {
        return "audio/mp4";
    }
    if head.starts_with(b"ID3") {
        return "audio/mpeg";
    }
    if head.len() >= 2
        && head[0] == 0xFF
        && (head[1] & 0xE0) == 0xE0
        && (head[1] & 0x18) != 0x08
        && (head[1] & 0x06) != 0
    {
        return "audio/mpeg";
    }
    ""
}

/// Content type a filename claims, or `""` for a name that isn't an audio file.
pub fn audio_name_type(name: &str) -> &'static str {
    let Some(idx) = name.rfind('.') else {
        return "";
    };
    match name[idx..].to_ascii_lowercase().as_str() {
        ".mp3" => "audio/mpeg",
        ".wav" => "audio/wav",
        ".ogg" | ".oga" => "audio/ogg",
        ".m4a" => "audio/mp4",
        _ => "",
    }
}

/// Sniffs an image produced by a generator. Only formats a browser renders
/// inline are kept: PNG, JPEG, WebP, GIF.
pub fn generated_image_type(head: &[u8]) -> Option<&'static str> {
    if head.len() >= 8 && &head[0..8] == b"\x89PNG\r\n\x1a\n" {
        return Some("image/png");
    }
    if head.len() >= 3 && head[0] == 0xFF && head[1] == 0xD8 && head[2] == 0xFF {
        return Some("image/jpeg");
    }
    if head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    if head.len() >= 6 && (&head[0..6] == b"GIF87a" || &head[0..6] == b"GIF89a") {
        return Some("image/gif");
    }
    None
}

/// Checks that `data` is the audio `name` claims and reads its length and
/// waveform peaks (for WAV).
pub fn read_audio_info(name: &str, data: &[u8]) -> Result<AudioInfo, &'static str> {
    let ct = audio_type_from_head(data);
    let want = audio_name_type(name);
    if ct.is_empty() || (!want.is_empty() && want != ct) {
        return Err("not an audio file");
    }
    let mut info = AudioInfo {
        content_type: ct.to_owned(),
        ..Default::default()
    };
    match ct {
        "audio/wav" => {
            info.codec = "PCM".to_owned();
            if decode_wav(data, &mut info).is_err() {
                info.duration_ms = 0;
                info.peaks = None;
            }
        }
        "audio/mpeg" => {
            info.codec = "MP3".to_owned();
        }
        "audio/ogg" => {
            info.codec = "Ogg".to_owned();
        }
        "audio/mp4" => {
            info.codec = "AAC".to_owned();
        }
        _ => {}
    }
    Ok(info)
}

fn decode_wav(data: &[u8], info: &mut AudioInfo) -> Result<(), &'static str> {
    if data.len() < 12 {
        return Err("wav: truncated");
    }
    let mut format = 0u16;
    let mut channels = 0u16;
    let mut bits = 0u16;
    let mut rate = 0u32;
    let mut have_fmt = false;

    let mut off = 12usize;
    while off + 8 <= data.len() {
        let id = &data[off..off + 4];
        let chunk_len =
            u32::from_le_bytes([data[off + 4], data[off + 5], data[off + 6], data[off + 7]])
                as usize;
        let body_start = off + 8;
        let body_end = body_start.saturating_add(chunk_len).min(data.len());
        match id {
            b"fmt " => {
                if body_end - body_start < 16 {
                    return Err("wav: short fmt chunk");
                }
                let b = &data[body_start..body_end];
                format = u16::from_le_bytes([b[0], b[1]]);
                channels = u16::from_le_bytes([b[2], b[3]]);
                rate = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
                bits = u16::from_le_bytes([b[14], b[15]]);
                if format == 0xFFFE && b.len() >= 26 {
                    format = u16::from_le_bytes([b[24], b[25]]);
                }
                have_fmt = true;
            }
            b"data" => {
                if !have_fmt || channels == 0 || rate == 0 || bits == 0 || !bits.is_multiple_of(8) {
                    return Err("wav: data before usable fmt chunk");
                }
                if (format != 1 && format != 3) || (format == 3 && bits != 32 && bits != 64) {
                    return Err("wav: unsupported encoding");
                }
                let width = usize::from(bits / 8);
                let frame = usize::from(channels) * width;
                let avail = data.len().saturating_sub(body_start);
                let n = if chunk_len == 0 || chunk_len > avail {
                    avail
                } else {
                    chunk_len
                };
                let frames = n / frame;
                let rate_u64 = u64::from(rate);
                if frames == 0 || (frames as u64) / rate_u64 > MAX_AUDIO_DECODE_SECONDS {
                    return Err("wav: empty or too long");
                }
                info.duration_ms = ((frames as u64) * 1000 / rate_u64) as i32;
                let mut peaks = [0.0f64; AUDIO_PEAK_BUCKETS];
                let pcm = &data[body_start..body_start + frames * frame];
                let is_float = format == 3;
                for f_idx in 0..frames {
                    let f_off = f_idx * frame;
                    let mut level = 0.0f64;
                    for c in 0..usize::from(channels) {
                        let s_off = f_off + c * width;
                        level = level.max(sample_at(&pcm[s_off..s_off + width], is_float).abs());
                    }
                    let bucket = (f_idx * AUDIO_PEAK_BUCKETS / frames).min(AUDIO_PEAK_BUCKETS - 1);
                    if level > peaks[bucket] {
                        peaks[bucket] = level;
                    }
                }
                let top = peaks.iter().copied().fold(0.0f64, f64::max);
                let mut out = vec![0u8; AUDIO_PEAK_BUCKETS];
                if top > 0.0 {
                    for (dst, &v) in out.iter_mut().zip(peaks.iter()) {
                        *dst = (v / top * 255.0).round().clamp(0.0, 255.0) as u8;
                    }
                }
                info.peaks = Some(out);
                return Ok(());
            }
            _ => {}
        }
        off = body_end.saturating_add(chunk_len % 2);
    }
    Err("wav: no data chunk")
}

fn sample_at(b: &[u8], is_float: bool) -> f64 {
    match (is_float, b.len()) {
        (true, 4) => f64::from(f32::from_le_bytes([b[0], b[1], b[2], b[3]])),
        (true, 8) => f64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]),
        (false, 1) => (f64::from(b[0]) - 128.0) / 128.0,
        (false, 2) => f64::from(i16::from_le_bytes([b[0], b[1]])) / 32768.0,
        (false, 3) => {
            let v = i32::from(b[0]) | (i32::from(b[1]) << 8) | (i32::from(b[2] as i8) << 16);
            f64::from(v) / 8_388_608.0
        }
        (false, 4) => f64::from(i32::from_le_bytes([b[0], b[1], b[2], b[3]])) / 2_147_483_648.0,
        _ => 0.0,
    }
}
