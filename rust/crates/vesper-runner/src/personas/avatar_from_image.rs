//! An avatar made from an image the server already holds, ported from
//! `server/internal/personas/avatar_from_image.go`.
//!
//! Go scales with `x/image/draw`'s Catmull-Rom kernel; this uses the `image`
//! crate's Catmull-Rom filter, so the crop, output size, white background,
//! format (baseline JPEG, quality 90) and limits match but the pixels may
//! differ slightly.

use std::io::Cursor;

use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{ImageReader, Rgb, RgbImage};
use vesper_core::error::AppError;

use super::avatar::{AvatarCheckError, check_avatar};

/// The largest edge of an avatar made from an image.
pub const AVATAR_SIDE: u32 = 512;
/// Bounds the image `avatar_from_image` is given; generated images are well
/// under it.
pub const MAX_AVATAR_SOURCE_BYTES: usize = 20 << 20;
/// Bounds a source image's decoded size, so a small but highly compressed
/// file can't make the server allocate gigabytes.
const MAX_AVATAR_SOURCE_SIDE: u32 = 4096;

/// Makes an avatar from an image such as one generated in a chat: the centre
/// square, scaled down to at most [`AVATAR_SIDE`] and re-encoded as JPEG on
/// white. A generated image is often over the avatar size limit, which one
/// made this way never is; re-encoding also drops any metadata or trailing
/// data the source carried. The result passes [`check_avatar`], which is
/// checked again as defence in depth. Accepts PNG, JPEG, WebP and GIF.
pub fn avatar_from_image(src: &[u8]) -> Result<(Vec<u8>, &'static str), AvatarCheckError> {
    if src.is_empty() || src.len() > MAX_AVATAR_SOURCE_BYTES {
        return Err(AppError::invalid(
            "image",
            format!("must be 1 byte to {} MB", MAX_AVATAR_SOURCE_BYTES >> 20),
        )
        .into());
    }
    let reader = || ImageReader::new(Cursor::new(src)).with_guessed_format();
    let not_image = || AppError::invalid("image", "not a PNG, JPEG, WebP or GIF image");
    let (w, h) = reader()
        .map_err(|_| not_image())?
        .into_dimensions()
        .map_err(|_| not_image())?;
    if w < 1 || h < 1 || w > MAX_AVATAR_SOURCE_SIDE || h > MAX_AVATAR_SOURCE_SIDE {
        return Err(AppError::invalid(
            "image",
            format!("must be at most {MAX_AVATAR_SOURCE_SIDE}×{MAX_AVATAR_SOURCE_SIDE} pixels"),
        )
        .into());
    }
    let img = reader()
        .map_err(|_| not_image())?
        .decode()
        .map_err(|_| AppError::invalid("image", "not a valid image"))?;

    let (w, h) = (img.width(), img.height());
    let edge = w.min(h);
    let (x0, y0) = ((w - edge) / 2, (h - edge) / 2);
    let side = edge.min(AVATAR_SIDE);
    let crop = img.crop_imm(x0, y0, edge, edge).to_rgba8();
    let scaled = image::imageops::resize(&crop, side, side, FilterType::CatmullRom);
    // Composite over white (Go draws white, then scales with draw.Over).
    let on_white = RgbImage::from_fn(side, side, |x, y| {
        let p = scaled.get_pixel(x, y).0;
        let a = u32::from(p[3]);
        let mix = |c: u8| ((u32::from(c) * a + 255 * (255 - a) + 127) / 255) as u8;
        Rgb([mix(p[0]), mix(p[1]), mix(p[2])])
    });

    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, 90)
        .encode_image(&on_white)
        .map_err(|e| AvatarCheckError::App(AppError::internal(e)))?;
    let ct = check_avatar(&out)?;
    Ok((out, ct))
}

#[cfg(test)]
mod tests {
    use image::{GenericImageView, Rgba, RgbaImage};
    use rand::{RngCore, SeedableRng};

    use super::super::avatar::MAX_AVATAR_BYTES;
    use super::super::avatar::tests::{encode_png, gif_fixture, png_fixture, test_webp};
    use super::*;

    /// A w×h PNG of random pixels: it barely compresses, like the large
    /// images a generator returns, so it is far over the avatar limit.
    fn noisy_png(w: u32, h: u32) -> Vec<u8> {
        let mut r = rand::rngs::StdRng::seed_from_u64(1);
        let mut img = RgbaImage::new(w, h);
        r.fill_bytes(&mut img);
        encode_png(&img)
    }

    #[test]
    fn personas_avatar_from_image() {
        let big = noisy_png(1024, 1536);
        assert!(
            big.len() > MAX_AVATAR_BYTES,
            "fixture must be over the avatar limit"
        );
        // A transparent PNG lands on white, not black.
        let clear = encode_png(&RgbaImage::from_pixel(8, 8, Rgba([0, 0, 0, 0])));
        let cases: Vec<(&str, Vec<u8>, u32)> = vec![
            ("large portrait png is cropped and shrunk", big, AVATAR_SIDE),
            ("small png keeps its size", png_fixture(100, 60), 60),
            ("gif", gif_fixture(40, 30), 30),
            ("webp", test_webp(), 1),
            ("transparent png", clear, 8),
        ];
        for (name, input, side) in cases {
            let (out, ct) = avatar_from_image(&input).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(ct, "image/jpeg", "{name}");
            assert_eq!(check_avatar(&out).unwrap(), ct, "{name}");
            let img = image::load_from_memory_with_format(&out, image::ImageFormat::Jpeg).unwrap();
            assert_eq!(img.dimensions(), (side, side), "{name}");
            if name == "transparent png" {
                let p = img.get_pixel(4, 4).0;
                assert!(p[0] >= 250 && p[1] >= 250 && p[2] >= 250, "{name}: {p:?}");
            }
        }
    }

    #[test]
    fn personas_avatar_from_image_refuses() {
        let wide = png_fixture(5000, 1);
        let truncated = png_fixture(64, 64)[..60].to_vec();
        for (name, input) in [
            ("empty", vec![]),
            (
                "not image",
                b"<html><script>alert(1)</script></html>".to_vec(),
            ),
            ("too wide", wide),
            ("truncated", truncated),
        ] {
            assert!(avatar_from_image(&input).is_err(), "{name}: accepted");
        }
    }
}
