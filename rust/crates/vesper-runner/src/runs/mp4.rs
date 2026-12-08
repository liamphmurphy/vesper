//! Port of `server/internal/runs/mp4.go`: what Vesper reads from a finished
//! video's MP4 boxes, for the card and the Library: no decoder or ffprobe
//! needed.
//!
//! Go's `io.ReaderAt` is [`ReadAt`] here: it fills the whole buffer or fails.
//! One deliberate difference: a box whose end would overflow `i64` is refused
//! as running past its parent (Go's offset arithmetic wraps).

use std::io;

/// A source readable at any offset (Go `io.ReaderAt`), implemented for byte
/// slices and files.
pub trait ReadAt {
    /// Fills `buf` from `off`, failing when the source holds fewer bytes.
    fn read_exact_at(&self, buf: &mut [u8], off: i64) -> io::Result<()>;
}

impl ReadAt for [u8] {
    fn read_exact_at(&self, buf: &mut [u8], off: i64) -> io::Result<()> {
        let short = || io::Error::from(io::ErrorKind::UnexpectedEof);
        let start = usize::try_from(off).map_err(|_| short())?;
        let end = start.checked_add(buf.len()).ok_or_else(short)?;
        buf.copy_from_slice(self.get(start..end).ok_or_else(short)?);
        Ok(())
    }
}

impl ReadAt for Vec<u8> {
    fn read_exact_at(&self, buf: &mut [u8], off: i64) -> io::Result<()> {
        self.as_slice().read_exact_at(buf, off)
    }
}

#[cfg(unix)]
impl ReadAt for std::fs::File {
    fn read_exact_at(&self, buf: &mut [u8], off: i64) -> io::Result<()> {
        let off = u64::try_from(off).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        std::os::unix::fs::FileExt::read_exact_at(self, buf, off)
    }
}

/// What Vesper reads from a finished video's MP4 boxes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VideoInfo {
    pub duration_ms: i64,
    pub width: i64,
    pub height: i64,
    /// The video track's sample entry, named for people (H.264, H.265, AV1,
    /// VP9, MPEG-4), or its four-character code.
    pub codec: String,
}

/// Why an MP4 couldn't be read.
#[derive(Debug, thiserror::Error)]
pub enum Mp4Error {
    /// The file doesn't start with an ftyp box (Go `ErrNotMP4`).
    #[error("not an MP4 file")]
    NotMp4,
    #[error("mp4: {0}")]
    Invalid(&'static str),
    #[error(transparent)]
    Io(#[from] io::Error),
}

fn codec_name(code: &str) -> Option<&'static str> {
    Some(match code {
        "avc1" | "avc3" => "H.264",
        "hvc1" | "hev1" => "H.265",
        "av01" => "AV1",
        "vp09" => "VP9",
        "mp4v" => "MPEG-4",
        _ => return None,
    })
}

#[derive(Clone, Debug)]
struct Mp4Box {
    typ: [u8; 4],
    /// The payload, after the header.
    start: i64,
    end: i64,
}

fn be32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

fn be64(b: &[u8]) -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[..8]);
    u64::from_be_bytes(a)
}

/// Lists the boxes between `start` and `end`; on failure the boxes found so
/// far come back with the error, as in Go.
fn mp4_boxes<R: ReadAt + ?Sized>(
    r: &R,
    start: i64,
    end: i64,
) -> (Vec<Mp4Box>, Result<(), Mp4Error>) {
    let mut out = Vec::new();
    let mut off = start;
    while off + 8 <= end {
        let mut h = [0u8; 16];
        if let Err(e) = r.read_exact_at(&mut h[..8], off) {
            return (out, Err(e.into()));
        }
        let (mut size, mut hdr) = (be32(&h[..4]) as i64, 8i64);
        match size {
            0 => size = end - off,
            1 => {
                if let Err(e) = r.read_exact_at(&mut h[8..16], off + 8) {
                    return (out, Err(e.into()));
                }
                size = be64(&h[8..16]) as i64;
                hdr = 16;
            }
            _ => {}
        }
        let box_end = off.checked_add(size);
        match box_end {
            Some(e) if size >= hdr && e <= end => {}
            _ => return (out, Err(Mp4Error::Invalid("box runs past its parent"))),
        }
        let mut typ = [0u8; 4];
        typ.copy_from_slice(&h[4..8]);
        out.push(Mp4Box {
            typ,
            start: off + hdr,
            end: off + size,
        });
        off += size;
        if out.len() > 4096 {
            return (out, Err(Mp4Error::Invalid("too many boxes")));
        }
    }
    (out, Ok(()))
}

fn find_box(boxes: &[Mp4Box], typ: &[u8; 4]) -> Option<Mp4Box> {
    boxes.iter().find(|b| &b.typ == typ).cloned()
}

fn read_at<R: ReadAt + ?Sized, const N: usize>(r: &R, off: i64) -> io::Result<[u8; N]> {
    let mut b = [0u8; N];
    r.read_exact_at(&mut b, off)?;
    Ok(b)
}

/// The first video track's sample entry, named for people.
fn video_codec<R: ReadAt + ?Sized>(r: &R, m: &[Mp4Box]) -> Option<String> {
    let minf = find_box(m, b"minf")?;
    let (mi, e) = mp4_boxes(r, minf.start, minf.end);
    e.ok()?;
    let stbl = find_box(&mi, b"stbl")?;
    let (st, e) = mp4_boxes(r, stbl.start, stbl.end);
    e.ok()?;
    let stsd = find_box(&st, b"stsd")?;
    // version/flags (4), entry count (4), then the first entry's size (4) and format (4).
    let f: [u8; 4] = read_at(r, stsd.start + 12).ok()?;
    // Go's string(bytes) keeps arbitrary bytes; here they're made lossy UTF-8.
    let code = String::from_utf8_lossy(&f).into_owned();
    Some(codec_name(&code).map(str::to_owned).unwrap_or(code))
}

/// Reads an MP4 (or QuickTime) file's duration, the first video track's size
/// and its codec. A file without ftyp is [`Mp4Error::NotMp4`]; one whose moov
/// can't be read is an error.
pub fn read_video_info<R: ReadAt + ?Sized>(r: &R, size: i64) -> Result<VideoInfo, Mp4Error> {
    let mut info = VideoInfo::default();
    let (top, err) = mp4_boxes(r, 0, size);
    if top.is_empty() || &top[0].typ != b"ftyp" {
        return Err(Mp4Error::NotMp4);
    }
    err?;
    let moov = find_box(&top, b"moov").ok_or(Mp4Error::Invalid("no moov box"))?;
    let (kids, err) = mp4_boxes(r, moov.start, moov.end);
    err?;
    if let Some(mvhd) = find_box(&kids, b"mvhd")
        && let Ok(v) = read_at::<_, 32>(r, mvhd.start)
    {
        let (scale, dur) = if v[0] == 1 {
            (be32(&v[20..24]) as u128, be64(&v[24..32]) as u128)
        } else {
            (be32(&v[12..16]) as u128, be32(&v[16..20]) as u128)
        };
        // A zero timescale leaves the duration 0. Go multiplies in uint64 and
        // may wrap; this saturates.
        if let Some(ms) = (dur * 1000).checked_div(scale) {
            info.duration_ms = ms.min(i64::MAX as u128) as i64;
        }
    }
    for t in kids.iter().filter(|t| &t.typ == b"trak") {
        let (parts, e) = mp4_boxes(r, t.start, t.end);
        if e.is_err() {
            continue;
        }
        let Some(mdia) = find_box(&parts, b"mdia") else {
            continue;
        };
        let (m, e) = mp4_boxes(r, mdia.start, mdia.end);
        if e.is_err() {
            continue;
        }
        let Some(hdlr) = find_box(&m, b"hdlr") else {
            continue;
        };
        match read_at::<_, 4>(r, hdlr.start + 8) {
            Ok(h) if &h == b"vide" => {}
            _ => continue,
        }
        if let Some(tkhd) = find_box(&parts, b"tkhd")
            && tkhd.end - tkhd.start >= 8
            && let Ok(wh) = read_at::<_, 8>(r, tkhd.end - 8)
        {
            info.width = (be32(&wh[..4]) >> 16) as i64;
            info.height = (be32(&wh[4..]) >> 16) as i64;
        }
        if let Some(c) = video_codec(r, &m) {
            info.codec = c;
        }
        break;
    }
    Ok(info)
}

#[cfg(test)]
#[path = "mp4_tests.rs"]
mod tests;
