//! Avatar uploads (ADR Decision 4), ported from
//! `server/internal/personas/avatar.go`. The type comes from the bytes, never
//! from the declared Content-Type or filename, and the whole file must be
//! exactly one well-formed PNG, JPEG or WebP (a JPEG may carry appended
//! JPEGs, such as an Ultra HDR gain map): trailing data, a container that
//! doesn't parse, or HTML/SVG markup anywhere in the file is refused, so a
//! polyglot can't pass as an image.
//!
//! The container walks are byte-for-byte Go's. Pixel decoding uses the
//! `image` crate instead of Go's `image/png` and `image/jpeg`, so a file
//! either decoder alone would reject can be judged differently.

use std::io::Cursor;
use std::sync::LazyLock;

use image::codecs::jpeg::JpegDecoder;
use image::codecs::png::PngDecoder;
use image::{DynamicImage, ImageDecoder};
use regex::bytes::Regex;
use uuid::Uuid;
use vesper_core::error::AppError;

use super::service::Owner;

/// 1 MB.
pub const MAX_AVATAR_BYTES: usize = 1 << 20;
/// Bounds the decoded size, so a small but highly compressed PNG or JPEG
/// can't make the server allocate gigabytes.
pub const MAX_AVATAR_SIDE: u32 = 2048;

/// The content types an avatar may have.
pub const AVATAR_TYPES: [&str; 3] = ["image/png", "image/jpeg", "image/webp"];

/// An upload refused with a specific HTTP status (413 or 415), Go's
/// `*personas.AvatarError`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{msg}")]
pub struct AvatarError {
    pub status: u16,
    pub msg: String,
}

/// Why an avatar was refused: a 422 field error ([`AppError`]) or a 413/415
/// [`AvatarError`]. Go returns both through `error`.
#[derive(Debug, thiserror::Error)]
pub enum AvatarCheckError {
    #[error(transparent)]
    App(#[from] AppError),
    #[error(transparent)]
    Refused(#[from] AvatarError),
}

impl AvatarCheckError {
    /// The HTTP status the API answers with.
    pub fn status(&self) -> u16 {
        match self {
            Self::App(e) => e.response().status,
            Self::Refused(e) => e.status,
        }
    }
}

/// The 413 for an upload over [`MAX_AVATAR_BYTES`].
pub fn avatar_too_large() -> AvatarError {
    AvatarError {
        status: 413,
        msg: "avatars are limited to 1 MB".to_owned(),
    }
}

fn unsupported(msg: impl Into<String>) -> AvatarCheckError {
    AvatarCheckError::Refused(AvatarError {
        status: 415,
        msg: msg.into(),
    })
}

/// Where an avatar's bytes live in the blob bucket. Every upload gets a new
/// key, so a replaced avatar is never served from a stale cache.
pub fn avatar_key(o: Owner, persona: Uuid) -> String {
    format!(
        "personas/{}/{}/{}/{}",
        o.workspace_id,
        o.user_id,
        persona,
        Uuid::new_v4()
    )
}

// The pattern is a literal; a failure to compile is a programming error that
// every test would catch.
#[allow(clippy::expect_used)]
fn re(p: &str) -> Regex {
    Regex::new(p).expect("static avatar regex")
}

/// Catches HTML, SVG and script in a file that otherwise parses as an image
/// (in a PNG text chunk, a JPEG comment or a WebP metadata chunk). Each token
/// is long enough that compressed pixel data won't match it by chance. It's
/// defence in depth: the real control is that avatars are only ever served
/// with an image Content-Type, nosniff and a sandbox CSP, so any new path
/// that serves these blobs must send the same headers. (Go's `\s` is ASCII.)
static MARKUP: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)<(?:script|html|svg|iframe|body|head|object|embed|style|meta|link|form|base|img|video|audio|math)[\t\n\f\r />]|<!doctype[\t\n\f\r ]+html|<\?xml-stylesheet|javascript:",
    )
});

/// The image types Go's `http.DetectContentType` can name from these
/// leading bytes, limited to the three an avatar may be: every earlier
/// signature in Go's sniff table needs a first byte none of these has.
fn sniff(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if b.starts_with(b"\xFF\xD8\xFF") {
        Some("image/jpeg")
    } else if b.len() >= 14 && &b[0..4] == b"RIFF" && &b[8..14] == b"WEBPVP" {
        Some("image/webp")
    } else {
        None
    }
}

/// Validates an uploaded avatar and returns its sniffed content type. Empty
/// is a 422 on `file`, over 1 MB a 413, anything that isn't a clean PNG, JPEG
/// or WebP a 415.
pub fn check_avatar(b: &[u8]) -> Result<&'static str, AvatarCheckError> {
    if b.is_empty() {
        return Err(AppError::invalid("file", "the file is empty").into());
    }
    if b.len() > MAX_AVATAR_BYTES {
        return Err(avatar_too_large().into());
    }
    let ct = sniff(b).ok_or_else(|| unsupported("avatars must be PNG, JPEG or WebP images"))?;
    match ct {
        "image/png" => check_png(b)?,
        "image/jpeg" => check_jpeg(b)?,
        _ => check_webp(b)?,
    }
    if MARKUP.is_match(b) {
        return Err(unsupported(
            "the image contains markup or script; export it again as a plain PNG, JPEG or WebP",
        ));
    }
    Ok(ct)
}

fn malformed(kind: &str) -> AvatarCheckError {
    unsupported(format!("the file isn't a valid {kind} image"))
}

fn trailing(kind: &str) -> AvatarCheckError {
    unsupported(format!("the file has extra data after the {kind} image"))
}

fn be32(b: &[u8], at: usize) -> u32 {
    let mut w = [0u8; 4];
    w.copy_from_slice(&b[at..at + 4]);
    u32::from_be_bytes(w)
}

fn le32(b: &[u8], at: usize) -> u32 {
    let mut w = [0u8; 4];
    w.copy_from_slice(&b[at..at + 4]);
    u32::from_le_bytes(w)
}

/// Decodes the pixels after checking the dimensions, so the image is real
/// and its decode is bounded.
fn check_decoded<D: ImageDecoder>(
    kind: &str,
    decoder: image::ImageResult<D>,
) -> Result<(), AvatarCheckError> {
    let decoder = decoder.map_err(|_| malformed(kind))?;
    let (w, h) = decoder.dimensions();
    if w < 1 || h < 1 || w > MAX_AVATAR_SIDE || h > MAX_AVATAR_SIDE {
        return Err(AppError::invalid(
            "file",
            format!("avatars are limited to {MAX_AVATAR_SIDE}×{MAX_AVATAR_SIDE} pixels"),
        )
        .into());
    }
    DynamicImage::from_decoder(decoder).map_err(|_| malformed(kind))?;
    Ok(())
}

/// Walks the chunks (lengths and CRCs) from IHDR to an IEND that ends the
/// file, then decodes the image.
fn check_png(b: &[u8]) -> Result<(), AvatarCheckError> {
    const SIG: &[u8] = b"\x89PNG\r\n\x1a\n";
    if !b.starts_with(SIG) {
        return Err(malformed("PNG"));
    }
    let mut p = SIG.len();
    let mut first = true;
    loop {
        if b.len() - p < 12 {
            return Err(malformed("PNG"));
        }
        let n = be32(b, p) as usize;
        if n > b.len() - p - 12 {
            return Err(malformed("PNG"));
        }
        let typ = &b[p + 4..p + 8];
        let data = p + 8 + n;
        if crc32(&b[p + 4..data]) != be32(b, data) {
            return Err(malformed("PNG"));
        }
        if first && typ != b"IHDR" {
            return Err(malformed("PNG"));
        }
        first = false;
        p = data + 4;
        if typ == b"IEND" {
            break;
        }
    }
    if p != b.len() {
        return Err(trailing("PNG"));
    }
    check_decoded("PNG", PngDecoder::new(Cursor::new(b)))
}

/// Walks the marker segments and entropy-coded data from SOI to EOI, then
/// decodes the image. Anything after that EOI must itself be one or more
/// complete JPEGs: Ultra HDR and gain-map photos append a second image there.
fn check_jpeg(b: &[u8]) -> Result<(), AvatarCheckError> {
    let end = walk_jpeg(b)?;
    let mut p = end;
    while p < b.len() {
        if b.len() - p < 2 || b[p] != 0xFF || b[p + 1] != 0xD8 {
            return Err(trailing("JPEG"));
        }
        let n = walk_jpeg(&b[p..]).map_err(|_| trailing("JPEG"))?;
        p += n;
    }
    check_decoded("JPEG", JpegDecoder::new(Cursor::new(b)))
}

/// The offset just past the EOI of the JPEG that starts `b`.
fn walk_jpeg(b: &[u8]) -> Result<usize, AvatarCheckError> {
    if b.len() < 4 || b[0] != 0xFF || b[1] != 0xD8 {
        return Err(malformed("JPEG"));
    }
    let mut p = 2;
    loop {
        if p >= b.len() || b[p] != 0xFF {
            return Err(malformed("JPEG"));
        }
        while p < b.len() && b[p] == 0xFF {
            p += 1; // fill bytes
        }
        if p >= b.len() {
            return Err(malformed("JPEG"));
        }
        let m = b[p];
        p += 1;
        match m {
            0xD9 => return Ok(p),           // EOI
            0x01 | 0xD0..=0xD7 => continue, // TEM, RSTn: no length
            0x00 | 0xD8 => return Err(malformed("JPEG")),
            _ => {}
        }
        if b.len() - p < 2 {
            return Err(malformed("JPEG"));
        }
        let n = usize::from(u16::from_be_bytes([b[p], b[p + 1]]));
        if n < 2 || n > b.len() - p {
            return Err(malformed("JPEG"));
        }
        p += n;
        if m == 0xDA {
            // SOS: skip entropy-coded data up to the next real marker.
            while p < b.len() - 1
                && (b[p] != 0xFF || b[p + 1] == 0x00 || (0xD0..=0xD7).contains(&b[p + 1]))
            {
                p += 1;
            }
            if p >= b.len() - 1 {
                return Err(malformed("JPEG"));
            }
        }
    }
}

/// Walks the RIFF chunks: the RIFF size must match the file and the chunks
/// must tile it exactly, starting with an image chunk. The server never
/// decodes a WebP avatar; the browser does.
fn check_webp(b: &[u8]) -> Result<(), AvatarCheckError> {
    if b.len() < 20 || &b[0..4] != b"RIFF" || &b[8..12] != b"WEBP" {
        return Err(malformed("WebP"));
    }
    let size = u64::from(le32(b, 4));
    let len = b.len() as u64;
    if size + 8 != len {
        if size + 8 < len {
            return Err(trailing("WebP"));
        }
        return Err(malformed("WebP"));
    }
    let mut p = 12usize;
    let mut first = true;
    while p < b.len() {
        if b.len() - p < 8 {
            return Err(malformed("WebP"));
        }
        let fourcc = &b[p..p + 4];
        let n = u64::from(le32(b, p + 4));
        if first && fourcc != b"VP8 " && fourcc != b"VP8L" && fourcc != b"VP8X" {
            return Err(malformed("WebP"));
        }
        first = false;
        let end = p as u64 + 8 + n + (n & 1);
        if end > len {
            return Err(malformed("WebP"));
        }
        // end <= len, which is a usize.
        p = usize::try_from(end).map_err(|_| malformed("WebP"))?;
    }
    Ok(())
}

/// CRC-32 (IEEE), as PNG chunks use and Go's `crc32.ChecksumIEEE` computes.
pub(crate) fn crc32(data: &[u8]) -> u32 {
    static TABLE: LazyLock<[u32; 256]> = LazyLock::new(|| {
        let mut t = [0u32; 256];
        for (i, slot) in t.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
            *slot = c;
        }
        t
    });
    let mut c = !0u32;
    for &byte in data {
        c = TABLE[((c ^ u32::from(byte)) & 0xFF) as usize] ^ (c >> 8);
    }
    !c
}

#[cfg(test)]
pub(crate) mod tests {
    use base64::Engine as _;
    use image::{ImageEncoder, Rgba, RgbaImage};

    use super::*;

    pub(crate) fn test_image(w: u32, h: u32) -> RgbaImage {
        RgbaImage::from_fn(w, h, |x, y| Rgba([(x * 7) as u8, (y * 13) as u8, 90, 255]))
    }

    pub(crate) fn encode_png(img: &RgbaImage) -> Vec<u8> {
        let mut out = Vec::new();
        image::codecs::png::PngEncoder::new(&mut out)
            .write_image(
                img.as_raw(),
                img.width(),
                img.height(),
                image::ExtendedColorType::Rgba8,
            )
            .unwrap();
        out
    }

    pub(crate) fn png_fixture(w: u32, h: u32) -> Vec<u8> {
        encode_png(&test_image(w, h))
    }

    pub(crate) fn gif_fixture(w: u32, h: u32) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut enc = image::codecs::gif::GifEncoder::new(&mut out);
            enc.encode(
                test_image(w, h).as_raw(),
                w,
                h,
                image::ExtendedColorType::Rgba8,
            )
            .unwrap();
        }
        out
    }

    fn jpeg_fixture() -> Vec<u8> {
        let img = DynamicImage::ImageRgba8(test_image(16, 16)).to_rgb8();
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 75)
            .encode_image(&img)
            .unwrap();
        out
    }

    /// A 1×1 lossless WebP.
    pub(crate) fn test_webp() -> Vec<u8> {
        base64::engine::general_purpose::STANDARD
            .decode("UklGRhoAAABXRUJQVlA4TA0AAAAvAAAAEAcQERGIiP4HAA==")
            .unwrap()
    }

    /// Inserts a valid chunk right after IHDR.
    fn with_png_chunk(img: &[u8], typ: &str, data: &[u8]) -> Vec<u8> {
        let ihdr_end = 8 + 12 + be32(img, 8) as usize;
        let mut c = Vec::new();
        c.extend_from_slice(&(data.len() as u32).to_be_bytes());
        c.extend_from_slice(typ.as_bytes());
        c.extend_from_slice(data);
        let mut crc_in = typ.as_bytes().to_vec();
        crc_in.extend_from_slice(data);
        c.extend_from_slice(&crc32(&crc_in).to_be_bytes());
        [&img[..ihdr_end], &c, &img[ihdr_end..]].concat()
    }

    /// Inserts a COM segment right after SOI.
    fn with_jpeg_comment(img: &[u8], text: &str) -> Vec<u8> {
        let mut seg = vec![0xFF, 0xFE];
        seg.extend_from_slice(&((text.len() + 2) as u16).to_be_bytes());
        [&img[..2], &seg, text.as_bytes(), &img[2..]].concat()
    }

    fn status(r: &Result<&'static str, AvatarCheckError>) -> u16 {
        match r {
            Ok(_) => 200,
            Err(e) => e.status(),
        }
    }

    fn cat(parts: &[&[u8]]) -> Vec<u8> {
        parts.concat()
    }

    #[test]
    fn personas_crc32_matches_ieee() {
        assert_eq!(crc32(b"IEND"), 0xAE42_6082);
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn personas_check_avatar() {
        let png_img = png_fixture(8, 8);
        let jpeg_img = jpeg_fixture();
        let webp = test_webp();
        let gif = gif_fixture(4, 4);
        let html: &[u8] = b"<html><body><script>alert(document.cookie)</script></body></html>";
        // A WebP with a metadata chunk carrying script.
        let mut webp_xss = webp.clone();
        let meta = b"<svg onload=alert(1)>";
        webp_xss.extend_from_slice(b"XMP ");
        webp_xss.extend_from_slice(&(meta.len() as u32).to_le_bytes());
        webp_xss.extend_from_slice(meta);
        if meta.len() % 2 == 1 {
            webp_xss.push(0);
        }
        let riff = (webp_xss.len() - 8) as u32;
        webp_xss[4..8].copy_from_slice(&riff.to_le_bytes());
        // A big PNG past MAX_AVATAR_SIDE that compresses tiny.
        let bomb = {
            let img = image::GrayImage::new(MAX_AVATAR_SIDE + 1, 1);
            let mut out = Vec::new();
            image::codecs::png::PngEncoder::new(&mut out)
                .write_image(img.as_raw(), img.width(), 1, image::ExtendedColorType::L8)
                .unwrap();
            out
        };
        let mut bad_crc = png_img.clone();
        bad_crc[30] ^= 0xFF;

        let cases: Vec<(&str, Vec<u8>, u16, &str)> = vec![
            ("png", png_img.clone(), 200, "image/png"),
            ("jpeg", jpeg_img.clone(), 200, "image/jpeg"),
            ("webp", webp.clone(), 200, "image/webp"),
            ("empty", vec![], 422, ""),
            ("over 1 MB", vec![0; MAX_AVATAR_BYTES + 1], 413, ""),
            ("svg", br#"<svg xmlns="http://www.w3.org/2000/svg" onload="alert(1)"><circle r="4"/></svg>"#.to_vec(), 415, ""),
            ("svg with xml prolog", br#"<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg"/>"#.to_vec(), 415, ""),
            ("html", html.to_vec(), 415, ""),
            ("gif", gif, 415, ""),
            ("text", b"just some text".to_vec(), 415, ""),
            ("png then html", cat(&[&png_img, html]), 415, ""),
            ("png with script in a text chunk", with_png_chunk(&png_img, "tEXt", &cat(&[b"Comment\x00", html])), 415, ""),
            ("png with a bad chunk crc", bad_crc, 415, ""),
            ("truncated png", png_img[..png_img.len() - 12].to_vec(), 415, ""),
            ("png header only", png_img[..40].to_vec(), 415, ""),
            ("jpeg then html", cat(&[&jpeg_img, html]), 415, ""),
            ("jpeg then html then eoi", cat(&[&jpeg_img, html, &[0xFF, 0xD9]]), 415, ""),
            ("jpeg with script in a comment", with_jpeg_comment(&jpeg_img, std::str::from_utf8(html).unwrap()), 415, ""),
            ("truncated jpeg", jpeg_img[..jpeg_img.len() / 2].to_vec(), 415, ""),
            ("jpeg with an appended jpeg (ultra hdr)", cat(&[&jpeg_img, &jpeg_img]), 200, "image/jpeg"),
            ("jpeg, jpeg, then html", cat(&[&jpeg_img, &jpeg_img, html]), 415, ""),
            ("jpeg then a truncated jpeg", cat(&[&jpeg_img, &jpeg_img[..jpeg_img.len() / 2]]), 415, ""),
            ("png with an img onerror chunk", with_png_chunk(&png_img, "tEXt", b"c\x00<img src=x onerror=alert(1)>"), 415, ""),
            ("webp then html", cat(&[&webp, html]), 415, ""),
            ("webp with script in a chunk", webp_xss, 415, ""),
            ("png over the size cap", bomb, 422, ""),
        ];
        for (name, b, code, ct) in cases {
            let got = check_avatar(&b);
            assert!(
                status(&got) == code && got.as_ref().map_or("", |c| *c) == ct,
                "{name}: check_avatar = {got:?}, want {ct:?} {code}"
            );
        }
        // A plain JPEG comment (no markup) is fine.
        check_avatar(&with_jpeg_comment(&jpeg_img, "taken on holiday")).unwrap();
    }

    #[test]
    fn personas_avatar_error_texts_match_go() {
        let err = |b: &[u8]| check_avatar(b).unwrap_err().to_string();
        assert_eq!(err(b""), "file: the file is empty");
        assert_eq!(
            err(&[0; MAX_AVATAR_BYTES + 1]),
            "avatars are limited to 1 MB"
        );
        assert_eq!(err(b"GIF89a"), "avatars must be PNG, JPEG or WebP images");
        let png = png_fixture(2, 2);
        assert_eq!(
            err(&cat(&[&png, b"x"])),
            "the file has extra data after the PNG image"
        );
        assert_eq!(err(&png[..20]), "the file isn't a valid PNG image");
    }

    #[test]
    fn personas_avatar_key_is_fresh_per_upload() {
        let o = Owner {
            workspace_id: Uuid::new_v4(),
            user_id: Uuid::new_v4(),
        };
        let p = Uuid::new_v4();
        let (a, b) = (avatar_key(o, p), avatar_key(o, p));
        let prefix = format!("personas/{}/{}/{}/", o.workspace_id, o.user_id, p);
        assert!(a.starts_with(&prefix) && b.starts_with(&prefix) && a != b);
    }
}
