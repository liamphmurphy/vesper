//! Port of `server/internal/runs/audio.go`: what the Library knows about an
//! audio file: its type, and for the formats the server can decode, its
//! length and the waveform its tiles draw. The server image carries no
//! ffmpeg, so only WAV is decoded; an OGG or M4A file is stored and played but
//! has no waveform ([`AudioInfo::peaks`] is `None`).
//!
//! Partial port: Go also decodes MP3 with `go-mp3`. No MP3 decoder is a
//! dependency of this crate, so an MP3 is recognised by its header and kept
//! with no length or waveform, exactly as Go keeps an MP3 it can't decode
//! (`readMP3` always fails here).

use std::io::{self, Read, Seek, SeekFrom};

/// The waveform's resolution: one byte per bucket.
pub const AUDIO_PEAK_BUCKETS: usize = 64;

/// Bounds how much audio is decoded for its waveform, so a hostile file can't
/// hold a request open.
pub const MAX_AUDIO_DECODE_SECONDS: i64 = 3 * 3600;

/// Why [`read_audio_info`] failed.
#[derive(Debug, thiserror::Error)]
pub enum AudioError {
    /// The file isn't one of the audio formats (Go `ErrNotAudio`).
    #[error("not an audio file")]
    NotAudio,
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// What [`read_audio_info`] learned about a file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AudioInfo {
    pub content_type: String,
    /// 0 when the format isn't decoded.
    pub duration_ms: i64,
    /// [`AUDIO_PEAK_BUCKETS`] bytes (0-255), or `None` when not decoded.
    pub peaks: Option<Vec<u8>>,
    pub codec: String,
}

/// Maps a filename extension to the content type it must sniff as.
fn audio_ext(ext: &str) -> &'static str {
    match ext {
        ".mp3" => "audio/mpeg",
        ".wav" => "audio/wav",
        ".ogg" | ".oga" => "audio/ogg",
        ".m4a" => "audio/mp4",
        _ => "",
    }
}

/// Names the audio format `head` starts like, by its magic bytes, or "" when
/// it isn't one.
pub fn audio_type_from_head(head: &[u8]) -> &'static str {
    if head.len() >= 12 && &head[..4] == b"RIFF" && &head[8..12] == b"WAVE" {
        "audio/wav"
    } else if head.starts_with(b"OggS") {
        "audio/ogg"
    } else if head.len() >= 12 && &head[4..8] == b"ftyp" {
        "audio/mp4"
    } else if head.starts_with(b"ID3")
        // or an MPEG audio frame header without a tag
        || (head.len() >= 2
            && head[0] == 0xFF
            && head[1] & 0xE0 == 0xE0
            && head[1] & 0x18 != 0x08
            && head[1] & 0x06 != 0)
    {
        "audio/mpeg"
    } else {
        ""
    }
}

/// The content type a filename claims, or "" for a name that isn't an audio
/// file.
pub fn audio_name_type(name: &str) -> &'static str {
    match name.rfind('.') {
        Some(i) => audio_ext(&name[i..].to_lowercase()),
        None => "",
    }
}

/// Reads until `buf` is full or the reader ends; the count read and whether it
/// stopped early (Go `io.ReadFull`).
fn read_full<R: Read + ?Sized>(r: &mut R, buf: &mut [u8]) -> (usize, bool) {
    let mut got = 0;
    while got < buf.len() {
        match r.read(&mut buf[got..]) {
            Ok(0) => return (got, true),
            Ok(n) => got += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return (got, true),
        }
    }
    (got, false)
}

/// Checks that the file is the audio its name says and reads what it can of
/// its length and waveform.
pub fn read_audio_info<R: Read + Seek + ?Sized>(
    name: &str,
    r: &mut R,
    size: i64,
) -> Result<AudioInfo, AudioError> {
    // Callers hand over a file they have just written or copied.
    r.seek(SeekFrom::Start(0))?;
    let mut head = [0u8; 16];
    // Go ignores the read error: a short file is judged by what it holds.
    let (n, _) = read_full(r, &mut head);
    r.seek(SeekFrom::Start(0))?;
    let ct = audio_type_from_head(&head[..n]);
    let want = audio_name_type(name);
    if ct.is_empty() || (!want.is_empty() && want != ct) {
        return Err(AudioError::NotAudio);
    }
    let mut info = AudioInfo {
        content_type: ct.to_string(),
        ..AudioInfo::default()
    };
    let res = match ct {
        "audio/wav" => {
            info.codec = "PCM".into();
            read_wav(r, size, &mut info)
        }
        "audio/mpeg" => {
            info.codec = "MP3".into();
            read_mp3()
        }
        "audio/ogg" => {
            info.codec = "Ogg".into();
            Ok(())
        }
        "audio/mp4" => {
            info.codec = "AAC".into();
            Ok(())
        }
        _ => Ok(()),
    };
    if res.is_err() {
        // A file we recognise but can't decode is still stored: no waveform.
        info.duration_ms = 0;
        info.peaks = None;
    }
    Ok(info)
}

/// Folds samples into [`AUDIO_PEAK_BUCKETS`] maxima once the total is known.
struct PeakBuilder {
    /// Frames expected.
    total: i64,
    max: [f64; AUDIO_PEAK_BUCKETS],
    seen: i64,
}

impl PeakBuilder {
    fn new(total: i64) -> Self {
        PeakBuilder {
            total,
            max: [0.0; AUDIO_PEAK_BUCKETS],
            seen: 0,
        }
    }

    fn add(&mut self, level: f64) {
        if self.total <= 0 {
            return;
        }
        let b = (self.seen * AUDIO_PEAK_BUCKETS as i64 / self.total).clamp(0, 63) as usize;
        if level > self.max[b] {
            self.max[b] = level;
        }
        self.seen += 1;
    }

    /// Scales the buckets so the loudest fills the range: a quiet file still
    /// draws a readable waveform.
    fn bytes(&self) -> Vec<u8> {
        let top = self.max.iter().copied().fold(0.0, f64::max);
        if top == 0.0 {
            return vec![0; AUDIO_PEAK_BUCKETS];
        }
        self.max
            .iter()
            .map(|v| (v / top * 255.0).round() as u8)
            .collect()
    }
}

fn le16(b: &[u8]) -> u16 {
    u16::from_le_bytes([b[0], b[1]])
}

fn le32(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

fn read_wav<R: Read + Seek + ?Sized>(r: &mut R, size: i64, info: &mut AudioInfo) -> io::Result<()> {
    let mut riff = [0u8; 12];
    r.read_exact(&mut riff)?;
    let (mut format, mut channels, mut bits, mut rate) = (0u16, 0u16, 0u16, 0u32);
    let mut have_fmt = false;
    loop {
        let mut ch = [0u8; 8];
        if read_full(r, &mut ch).1 {
            return Err(bad("wav: no data chunk"));
        }
        let id = &ch[..4];
        let n = le32(&ch[4..]) as i64;
        match id {
            b"fmt " => {
                if n < 16 {
                    return Err(bad("wav: short fmt chunk"));
                }
                // The chunk is read in full, as Go does (a `fmt ` chunk
                // claiming gigabytes only fails once the file runs out).
                let mut buf = Vec::new();
                r.take(n as u64).read_to_end(&mut buf)?;
                if (buf.len() as i64) < n {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                format = le16(&buf[0..]);
                channels = le16(&buf[2..]);
                rate = le32(&buf[4..]);
                bits = le16(&buf[14..]);
                if format == 0xFFFE && n >= 26 {
                    // extensible: the real format leads the sub-format GUID
                    format = le16(&buf[24..]);
                }
                have_fmt = true;
            }
            b"data" => {
                if !have_fmt || channels == 0 || rate == 0 || bits == 0 || bits % 8 != 0 {
                    return Err(bad("wav: data before a usable fmt chunk"));
                }
                if (format != 1 && format != 3) || (format == 3 && bits != 32 && bits != 64) {
                    return Err(bad("wav: unsupported encoding"));
                }
                let pos = r.stream_position()? as i64;
                return wav_data(
                    r,
                    n,
                    size - pos,
                    channels as i64,
                    (bits / 8) as i64,
                    rate as i64,
                    format == 3,
                    info,
                );
            }
            _ => {
                r.seek(SeekFrom::Current(n + (n & 1)))?;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn wav_data<R: Read + ?Sized>(
    r: &mut R,
    mut n: i64,
    avail: i64,
    channels: i64,
    width: i64,
    rate: i64,
    float: bool,
    info: &mut AudioInfo,
) -> io::Result<()> {
    let frame = channels * width;
    if n <= 0 || n > avail {
        // a streamed or truncated file claims more than it holds
        n = avail;
    }
    let frames = n / frame;
    if frames == 0 || frames / rate > MAX_AUDIO_DECODE_SECONDS {
        return Err(bad("wav: empty or too long"));
    }
    info.duration_ms = frames * 1000 / rate;
    let mut pk = PeakBuilder::new(frames);
    // Go reads 4096 frames at a time; never more than the file holds.
    let chunk_frames = 4096.min(frames);
    let mut buf = vec![0u8; (frame * chunk_frames) as usize];
    let (frame_u, width_u) = (frame as usize, width as usize);
    let mut left = frames;
    while left > 0 {
        let want = (buf.len() as i64).min(left * frame) as usize;
        let (got, err) = read_full(r, &mut buf[..want]);
        let mut off = 0;
        while off + frame_u <= got {
            let mut level = 0.0f64;
            for c in 0..channels as usize {
                level = level.max(sample_at(&buf[off + c * width_u..], width_u, float).abs());
            }
            pk.add(level);
            off += frame_u;
        }
        left -= got as i64 / frame;
        if err {
            break;
        }
    }
    info.peaks = Some(pk.bytes());
    Ok(())
}

/// Reads one little-endian sample as -1…1.
fn sample_at(b: &[u8], width: usize, float: bool) -> f64 {
    if float && width == 4 {
        f32::from_bits(le32(b)) as f64
    } else if float {
        let mut a = [0u8; 8];
        a.copy_from_slice(&b[..8]);
        f64::from_bits(u64::from_le_bytes(a))
    } else if width == 1 {
        (b[0] as f64 - 128.0) / 128.0 // 8-bit WAV is unsigned
    } else if width == 2 {
        le16(b) as i16 as f64 / 32768.0
    } else if width == 3 {
        let v = b[0] as i32 | (b[1] as i32) << 8 | (b[2] as i8 as i32) << 16;
        v as f64 / 8388608.0
    } else {
        le32(b) as i32 as f64 / 2147483648.0
    }
}

/// Go decodes MP3 here; see the module docs: no decoder is available, so the
/// file keeps no waveform.
fn read_mp3() -> io::Result<()> {
    Err(bad("mp3: no decoder available"))
}

#[cfg(test)]
#[path = "audio_tests.rs"]
mod tests;
