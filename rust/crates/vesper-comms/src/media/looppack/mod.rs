//! Local video matting and seamless Animated WebP loop-packing.
//! Ported from `server/internal/media/looppack/{options.go,looppack.go}`.

pub mod matter;

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;

use image::imageops::FilterType;
use image::{ImageFormat, RgbaImage};
use tokio::process::Command;

use matter::resolve_ffmpeg;
pub use matter::{FFmpegChromaMatter, MatteResult, Matter, VisionMatter, default_matter};

pub const DEFAULT_TARGET_WIDTH: u32 = 320;
pub const DEFAULT_TARGET_HEIGHT: u32 = 480;
pub const DEFAULT_FPS: u32 = 20;
pub const DEFAULT_CROSSFADE_FRAMES: usize = 5;
pub const DEFAULT_CHROMA_COLOR: &str = "0x3a3d40";
pub const DEFAULT_CHROMA_SIMILARITY: f64 = 0.18;
pub const DEFAULT_CHROMA_BLEND: f64 = 0.08;
pub const DEFAULT_QUALITY: u8 = 82;
pub const DEFAULT_MAX_OUTPUT_BYTES: usize = 8 << 20; // 8 MiB
pub const DEFAULT_HEAD_CROP_SIZE: u32 = 256;
pub const MAX_FEATHER_BOTTOM: f64 = 0.35;

const MIN_ENCODE_QUALITY: u8 = 15;

#[derive(Debug, thiserror::Error)]
pub enum LooppackError {
    #[error("looppack: ffmpeg binary not found: {0}")]
    FfmpegNotFound(String),
    #[error("looppack: encoded WebP exceeds MaxOutputBytes: {0}")]
    OutputTooLarge(String),
    #[error("looppack: invalid input: {0}")]
    InvalidInput(String),
    #[error("{0}")]
    Other(String),
}

/// Configures video matting, loop cross-dissolve, head-crop extraction, and
/// Animated WebP encoding. Zero values receive sensible defaults.
#[derive(Clone, Default)]
pub struct Options {
    pub target_width: u32,
    pub target_height: u32,
    pub fps: u32,
    pub crossfade_frames: usize,
    /// Set true to explicitly disable crossfade (`crossfade_frames == 0` uses default).
    pub disable_crossfade: bool,
    pub feather_bottom: f64,
    pub chroma_color: String,
    pub chroma_similarity: f64,
    pub chroma_blend: f64,
    pub quality: u8,
    pub max_output_bytes: usize,
    pub head_crop_size: u32,
    pub matter: Option<Arc<dyn Matter>>,
    pub ffmpeg_bin: String,
    pub temp_dir_base: Option<PathBuf>,
}

/// Contains the packed Animated WebP, square head-crop PNG, and metadata.
#[derive(Debug, Clone)]
pub struct PackResult {
    pub webp: Vec<u8>,
    pub head_crop_png: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub frames: usize,
    pub duration_ms: usize,
    pub backend: String,
}

impl Options {
    pub(crate) fn with_defaults(&self) -> Result<Self, LooppackError> {
        let mut out = self.clone();
        if out.target_width == 0 {
            out.target_width = DEFAULT_TARGET_WIDTH;
        }
        if out.target_height == 0 {
            out.target_height = DEFAULT_TARGET_HEIGHT;
        }
        if out.fps == 0 {
            out.fps = DEFAULT_FPS;
        }
        if out.disable_crossfade {
            out.crossfade_frames = 0;
        } else if out.crossfade_frames == 0 {
            out.crossfade_frames = DEFAULT_CROSSFADE_FRAMES;
        }
        if out.feather_bottom < 0.0 {
            return Err(LooppackError::InvalidInput(format!(
                "FeatherBottom must be >= 0 (got {})",
                out.feather_bottom
            )));
        }
        if out.feather_bottom > MAX_FEATHER_BOTTOM {
            return Err(LooppackError::InvalidInput(format!(
                "FeatherBottom must be <= {MAX_FEATHER_BOTTOM:.2} (got {})",
                out.feather_bottom
            )));
        }
        if out.chroma_color.trim().is_empty() {
            out.chroma_color = DEFAULT_CHROMA_COLOR.to_owned();
        } else {
            out.chroma_color = normalize_hex_color(&out.chroma_color)?;
        }
        if out.chroma_similarity <= 0.0 {
            out.chroma_similarity = DEFAULT_CHROMA_SIMILARITY;
        }
        if out.chroma_blend < 0.0 {
            out.chroma_blend = 0.0;
        } else if out.chroma_blend == 0.0 {
            out.chroma_blend = DEFAULT_CHROMA_BLEND;
        }
        if out.quality == 0 {
            out.quality = DEFAULT_QUALITY;
        }
        if out.quality > 100 {
            out.quality = 100;
        }
        if out.max_output_bytes == 0 {
            out.max_output_bytes = DEFAULT_MAX_OUTPUT_BYTES;
        }
        if out.head_crop_size == 0 {
            out.head_crop_size = DEFAULT_HEAD_CROP_SIZE;
        }
        Ok(out)
    }
}

/// Validates and normalizes `#RRGGBB`, `0xRRGGBB`, or `RRGGBB` to `0xrrggbb`.
pub(crate) fn normalize_hex_color(raw: &str) -> Result<String, LooppackError> {
    let s = raw.trim();
    let s = s
        .strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .or_else(|| s.strip_prefix('#'))
        .unwrap_or(s);
    if s.len() != 6 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(LooppackError::InvalidInput(format!(
            "invalid hex color \"{raw}\": expected 6 hex digits"
        )));
    }
    Ok(format!("0x{}", s.to_ascii_lowercase()))
}

pub(crate) fn parse_rgb(hex_color: &str) -> (u8, u8, u8) {
    let Ok(norm) = normalize_hex_color(hex_color) else {
        return (0, 0, 0);
    };
    let val = u32::from_str_radix(&norm[2..], 16).unwrap_or(0);
    (
        ((val >> 16) & 0xff) as u8,
        ((val >> 8) & 0xff) as u8,
        (val & 0xff) as u8,
    )
}

/// Mattes an input MP4 video, applies a seamless multi-frame loop-seam
/// cross-dissolve, encodes to Animated WebP with alpha transparency, extracts
/// a square head-crop PNG, and enforces `max_output_bytes`.
pub async fn pack(mp4_bytes: &[u8], opts: &Options) -> Result<PackResult, LooppackError> {
    if mp4_bytes.is_empty() {
        return Err(LooppackError::InvalidInput("empty MP4 input".to_owned()));
    }
    let norm = opts.with_defaults()?;
    let ffmpeg_path = resolve_ffmpeg(&norm.ffmpeg_bin)?;

    let base_dir = norm
        .temp_dir_base
        .clone()
        .unwrap_or_else(std::env::temp_dir);
    let tmp_dir = base_dir.join(format!("vesper-looppack-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&tmp_dir)
        .map_err(|e| LooppackError::Other(format!("looppack: create temp dir: {e}")))?;
    let _guard = TempDirGuard(tmp_dir.clone());

    let input_path = tmp_dir.join("input.mp4");
    std::fs::write(&input_path, mp4_bytes)
        .map_err(|e| LooppackError::Other(format!("looppack: write input mp4: {e}")))?;

    let frames_dir = tmp_dir.join("frames");
    std::fs::create_dir_all(&frames_dir)
        .map_err(|e| LooppackError::Other(format!("looppack: create frames dir: {e}")))?;

    let matte_res = if let Some(ref m) = norm.matter {
        m.matte(&input_path, &frames_dir, &norm).await?
    } else {
        let m = default_matter();
        m.matte(&input_path, &frames_dir, &norm).await?
    };

    if matte_res.frame_count == 0 {
        return Err(LooppackError::Other(format!(
            "looppack: matter \"{}\" produced 0 frames",
            matte_res.backend
        )));
    }

    let head_crop_png = if matte_res.head_crop_png.is_empty() {
        let first_frame = frames_dir.join("frame_00001.png");
        extract_fallback_head_crop(&first_frame, norm.head_crop_size)?
    } else {
        matte_res.head_crop_png
    };

    let final_frames =
        apply_loop_crossfade(&frames_dir, matte_res.frame_count, norm.crossfade_frames)?;
    let webp = encode_animated_webp_with_budget(&ffmpeg_path, &frames_dir, &tmp_dir, &norm).await?;
    let duration_ms = (final_frames * 1000) / (norm.fps as usize);

    Ok(PackResult {
        webp,
        head_crop_png,
        width: norm.target_width,
        height: norm.target_height,
        frames: final_frames,
        duration_ms,
        backend: matte_res.backend,
    })
}

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Blends the last `K` frames over the first `K` frames in premultiplied-alpha
/// space and removes the trailing `K` frames so the loop wraps cleanly.
pub(crate) fn apply_loop_crossfade(
    frames_dir: &Path,
    total_frames: usize,
    crossfade_frames: usize,
) -> Result<usize, LooppackError> {
    if crossfade_frames == 0 || total_frames < 3 {
        return Ok(total_frames);
    }
    let k = crossfade_frames.min((total_frames - 1) / 2);
    if k == 0 {
        return Ok(total_frames);
    }

    for i in 0..k {
        let head_path = frames_dir.join(format!("frame_{:05}.png", i + 1));
        let tail_path = frames_dir.join(format!("frame_{:05}.png", total_frames - k + i + 1));

        let head_img = image::open(&head_path)
            .map_err(|e| LooppackError::Other(format!("looppack: read head frame {}: {e}", i + 1)))?
            .to_rgba8();
        let tail_img = image::open(&tail_path)
            .map_err(|e| {
                LooppackError::Other(format!(
                    "looppack: read tail frame {}: {e}",
                    total_frames - k + i + 1
                ))
            })?
            .to_rgba8();

        let w_head = ((i + 1) as f64) / ((k + 1) as f64);
        let blended = blend_rgba(&head_img, &tail_img, w_head);
        blended
            .save_with_format(&head_path, ImageFormat::Png)
            .map_err(|e| {
                LooppackError::Other(format!("looppack: write blended frame {}: {e}", i + 1))
            })?;
    }

    for i in (total_frames - k + 1)..=total_frames {
        let tail_path = frames_dir.join(format!("frame_{i:05}.png"));
        if let Err(e) = std::fs::remove_file(&tail_path)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return Err(LooppackError::Other(format!(
                "looppack: remove tail frame {i}: {e}"
            )));
        }
    }

    Ok(total_frames - k)
}

/// Blends `a` (weight `wa`) and `b` (weight `1 - wa`) in premultiplied alpha
/// space so transparent regions do not bleed dark fringes into edges.
pub(crate) fn blend_rgba(a: &RgbaImage, b: &RgbaImage, wa: f64) -> RgbaImage {
    let (w, h) = a.dimensions();
    let wb = 1.0 - wa;
    let mut out = RgbaImage::new(w, h);

    for y in 0..h {
        for x in 0..w {
            let pa = a.get_pixel(x, y).0;
            let pb = b.get_pixel(x, y).0;
            let aa = f64::from(pa[3]) / 255.0;
            let ba = f64::from(pb[3]) / 255.0;
            let out_a = wa * aa + wb * ba;
            if out_a <= 1e-6 {
                out.put_pixel(x, y, image::Rgba([0, 0, 0, 0]));
                continue;
            }
            let r_pre = wa * f64::from(pa[0]) * aa + wb * f64::from(pb[0]) * ba;
            let g_pre = wa * f64::from(pa[1]) * aa + wb * f64::from(pb[1]) * ba;
            let b_pre = wa * f64::from(pa[2]) * aa + wb * f64::from(pb[2]) * ba;
            out.put_pixel(
                x,
                y,
                image::Rgba([
                    clamp_u8(r_pre / out_a),
                    clamp_u8(g_pre / out_a),
                    clamp_u8(b_pre / out_a),
                    clamp_u8(out_a * 255.0),
                ]),
            );
        }
    }
    out
}

fn clamp_u8(v: f64) -> u8 {
    v.round().clamp(0.0, 255.0) as u8
}

pub(crate) fn extract_fallback_head_crop(
    frame_path: &Path,
    size: u32,
) -> Result<Vec<u8>, LooppackError> {
    let src = image::open(frame_path)
        .map_err(|e| LooppackError::Other(format!("looppack: read frame 1 for head crop: {e}")))?
        .to_rgba8();
    let (w, h) = src.dimensions();
    let side = w.min(h);
    let x0 = (w - side) / 2;
    let cropped = image::imageops::crop_imm(&src, x0, 0, side, side).to_image();
    let resized = image::imageops::resize(&cropped, size, size, FilterType::CatmullRom);
    let mut buf = Cursor::new(Vec::new());
    resized
        .write_to(&mut buf, ImageFormat::Png)
        .map_err(|e| LooppackError::Other(format!("looppack: encode head crop PNG: {e}")))?;
    Ok(buf.into_inner())
}

async fn encode_animated_webp_with_budget(
    ffmpeg_path: &str,
    frames_dir: &Path,
    tmp_dir: &Path,
    opts: &Options,
) -> Result<Vec<u8>, LooppackError> {
    let mut quality = opts.quality;
    let out_path = tmp_dir.join("loop.webp");

    loop {
        run_ffmpeg_webp_encode(ffmpeg_path, frames_dir, &out_path, opts.fps, quality).await?;
        let data = std::fs::read(&out_path)
            .map_err(|e| LooppackError::Other(format!("looppack: read encoded WebP: {e}")))?;
        if data.len() <= opts.max_output_bytes {
            return Ok(data);
        }
        if quality <= MIN_ENCODE_QUALITY {
            return Err(LooppackError::OutputTooLarge(format!(
                "{} bytes at minimum quality {} exceeds limit of {} bytes",
                data.len(),
                quality,
                opts.max_output_bytes
            )));
        }
        quality = quality.saturating_sub(15).max(MIN_ENCODE_QUALITY);
    }
}

async fn run_ffmpeg_webp_encode(
    ffmpeg_path: &str,
    frames_dir: &Path,
    out_path: &Path,
    fps: u32,
    quality: u8,
) -> Result<(), LooppackError> {
    let in_pattern = frames_dir.join("frame_%05d.png");
    let output = Command::new(ffmpeg_path)
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-framerate",
            &fps.to_string(),
            "-i",
            &in_pattern.to_string_lossy(),
            "-c:v",
            "libwebp_anim",
            "-lossless",
            "0",
            "-quality",
            &quality.to_string(),
            "-loop",
            "0",
            "-pix_fmt",
            "yuva420p",
            &out_path.to_string_lossy(),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .await
        .map_err(|e| {
            LooppackError::Other(format!("looppack: ffmpeg libwebp_anim encode failed: {e}"))
        })?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(LooppackError::Other(format!(
            "looppack: ffmpeg libwebp_anim encode failed: {}: {stderr}",
            output.status
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_defaults_and_color_normalization() {
        let norm = Options::default().with_defaults().expect("defaults");
        assert_eq!(norm.target_width, DEFAULT_TARGET_WIDTH);
        assert_eq!(norm.target_height, DEFAULT_TARGET_HEIGHT);
        assert_eq!(norm.fps, DEFAULT_FPS);
        assert_eq!(norm.crossfade_frames, DEFAULT_CROSSFADE_FRAMES);
        assert_eq!(norm.chroma_color, DEFAULT_CHROMA_COLOR);

        assert_eq!(normalize_hex_color("#00FF00").unwrap(), "0x00ff00");
        assert_eq!(normalize_hex_color("0X112233").unwrap(), "0x112233");
        assert_eq!(normalize_hex_color("abcdef").unwrap(), "0xabcdef");
        assert!(normalize_hex_color("xyz").is_err());

        let fg = matter::build_chroma_filter_graph(
            &Options {
                chroma_color: "#00ff00".into(),
                feather_bottom: 0.15,
                ..Default::default()
            }
            .with_defaults()
            .unwrap(),
        );
        assert!(fg.contains("despill=type=green"));
        assert!(fg.contains("geq="));
    }

    #[test]
    fn blend_rgba_and_crossfade_and_head_crop() {
        let dir = tempfile::tempdir().expect("tempdir");
        for i in 1..=6 {
            let mut img = RgbaImage::new(8, 12);
            let r = (i * 40) as u8;
            for p in img.pixels_mut() {
                *p = image::Rgba([r, 100, 50, 255]);
            }
            img.save_with_format(
                dir.path().join(format!("frame_{i:05}.png")),
                ImageFormat::Png,
            )
            .expect("save");
        }
        let crop =
            extract_fallback_head_crop(&dir.path().join("frame_00001.png"), 32).expect("head crop");
        assert!(crop.starts_with(b"\x89PNG"));

        let remaining = apply_loop_crossfade(dir.path(), 6, 2).expect("crossfade");
        assert_eq!(remaining, 4);
        assert!(!dir.path().join("frame_00005.png").exists());
        assert!(!dir.path().join("frame_00006.png").exists());
    }
}
