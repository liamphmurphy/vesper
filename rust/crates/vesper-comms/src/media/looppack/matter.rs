//! Video matting backends (`VisionMatter` on macOS, `FFmpegChromaMatter` fallback).
//! Ported from `server/internal/media/looppack/matter.go`.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use futures_util::future::BoxFuture;
use tokio::process::Command;

use super::{LooppackError, Options, parse_rgb};

/// Describes the matted RGBA PNG frame sequence produced by a [`Matter`].
#[derive(Debug, Clone)]
pub struct MatteResult {
    pub frames_dir: PathBuf,
    pub frame_count: usize,
    pub head_crop_png: Vec<u8>,
    pub backend: String,
}

/// Extracts foreground frames with an alpha channel from an input MP4 into a
/// sequence of 1-indexed RGBA PNGs (`frame_%05d.png`) in `out_dir`.
pub trait Matter: Send + Sync {
    fn name(&self) -> &str;
    fn available(&self) -> bool;
    fn matte<'a>(
        &'a self,
        input_mp4: &'a Path,
        out_dir: &'a Path,
        opts: &'a Options,
    ) -> BoxFuture<'a, Result<MatteResult, LooppackError>>;
}

/// Returns [`VisionMatter`] on macOS when the native `vesper-matte` helper is
/// available, falling back to [`FFmpegChromaMatter`] otherwise.
pub fn default_matter() -> Box<dyn Matter> {
    let vm = VisionMatter::default();
    if vm.available() {
        Box::new(vm)
    } else {
        Box::new(FFmpegChromaMatter::default())
    }
}

/// Invokes the native Apple Silicon `vesper-matte` Swift CLI helper.
#[derive(Debug, Clone, Default)]
pub struct VisionMatter {
    pub bin_path: String,
}

impl VisionMatter {
    pub fn resolve_bin(&self) -> Option<String> {
        if !self.bin_path.trim().is_empty() {
            return is_executable_file(Path::new(&self.bin_path)).then(|| self.bin_path.clone());
        }
        if let Ok(env_bin) = std::env::var("VESPER_MATTE_BIN") {
            let trimmed = env_bin.trim();
            if !trimmed.is_empty() && is_executable_file(Path::new(trimmed)) {
                return Some(trimmed.to_owned());
            }
        }
        if let Ok(exe) = std::env::current_exe()
            && let Some(dir) = exe.parent()
        {
            let adj = dir.join("vesper-matte");
            if is_executable_file(&adj) {
                return Some(adj.to_string_lossy().into_owned());
            }
        }
        for rel in [
            Path::new("macos")
                .join("staged")
                .join("bin")
                .join("vesper-matte"),
            Path::new("..")
                .join("macos")
                .join("staged")
                .join("bin")
                .join("vesper-matte"),
        ] {
            if is_executable_file(&rel) {
                return Some(rel.to_string_lossy().into_owned());
            }
        }
        look_path("vesper-matte")
    }
}

impl Matter for VisionMatter {
    fn name(&self) -> &str {
        "vision"
    }

    fn available(&self) -> bool {
        if !self.bin_path.trim().is_empty() {
            return is_executable_file(Path::new(&self.bin_path));
        }
        if !cfg!(target_os = "macos") {
            return false;
        }
        self.resolve_bin().is_some()
    }

    fn matte<'a>(
        &'a self,
        input_mp4: &'a Path,
        out_dir: &'a Path,
        opts: &'a Options,
    ) -> BoxFuture<'a, Result<MatteResult, LooppackError>> {
        Box::pin(async move {
            let bin = self.resolve_bin().ok_or_else(|| {
                LooppackError::Other("looppack: vesper-matte binary not found".to_owned())
            })?;
            let head_crop_path = out_dir.parent().unwrap_or(out_dir).join("head_crop.png");

            let mut args: Vec<String> = vec![
                "--input".into(),
                input_mp4.to_string_lossy().into_owned(),
                "--out-dir".into(),
                out_dir.to_string_lossy().into_owned(),
                "--fps".into(),
                opts.fps.to_string(),
                "--width".into(),
                opts.target_width.to_string(),
                "--height".into(),
                opts.target_height.to_string(),
                "--head-crop".into(),
                head_crop_path.to_string_lossy().into_owned(),
                "--head-crop-size".into(),
                opts.head_crop_size.to_string(),
            ];
            if opts.feather_bottom > 0.0 {
                args.push("--feather-bottom".into());
                args.push(format!("{:.4}", opts.feather_bottom));
            }
            if !opts.chroma_color.is_empty() {
                args.push("--chroma-despill".into());
                args.push(opts.chroma_color.clone());
            }

            let output = Command::new(&bin)
                .args(&args)
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .output()
                .await
                .map_err(|e| LooppackError::Other(format!("looppack: vesper-matte failed: {e}")))?;

            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
                return Err(LooppackError::Other(format!(
                    "looppack: vesper-matte failed: {}: {stderr}",
                    output.status
                )));
            }

            let count = count_frame_pngs(out_dir)?;
            if count == 0 {
                return Err(LooppackError::Other(
                    "looppack: vesper-matte produced 0 frames".to_owned(),
                ));
            }
            let head_crop_png = std::fs::read(&head_crop_path).unwrap_or_default();
            Ok(MatteResult {
                frames_dir: out_dir.to_path_buf(),
                frame_count: count,
                head_crop_png,
                backend: self.name().to_owned(),
            })
        })
    }
}

/// Cross-platform fallback that uses ffmpeg's RGB `colorkey`, optional
/// `despill`, and optional bottom-edge alpha feather via `geq`.
#[derive(Debug, Clone, Default)]
pub struct FFmpegChromaMatter {
    pub ffmpeg_bin: String,
}

impl Matter for FFmpegChromaMatter {
    fn name(&self) -> &str {
        "ffmpeg-chroma"
    }

    fn available(&self) -> bool {
        let bin = if self.ffmpeg_bin.trim().is_empty() {
            "ffmpeg"
        } else {
            self.ffmpeg_bin.trim()
        };
        resolve_ffmpeg(bin).is_ok()
    }

    fn matte<'a>(
        &'a self,
        input_mp4: &'a Path,
        out_dir: &'a Path,
        opts: &'a Options,
    ) -> BoxFuture<'a, Result<MatteResult, LooppackError>> {
        Box::pin(async move {
            let bin_name = if !opts.ffmpeg_bin.is_empty() {
                opts.ffmpeg_bin.as_str()
            } else {
                self.ffmpeg_bin.as_str()
            };
            let ffmpeg_path = resolve_ffmpeg(bin_name)?;
            std::fs::create_dir_all(out_dir)
                .map_err(|e| LooppackError::Other(format!("looppack: create frames dir: {e}")))?;

            let vf = build_chroma_filter_graph(opts);
            let out_pattern = out_dir.join("frame_%05d.png");
            let output = Command::new(&ffmpeg_path)
                .args([
                    "-hide_banner",
                    "-loglevel",
                    "error",
                    "-y",
                    "-i",
                    &input_mp4.to_string_lossy(),
                    "-vf",
                    &vf,
                    "-pix_fmt",
                    "rgba",
                    &out_pattern.to_string_lossy(),
                ])
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .output()
                .await
                .map_err(|e| {
                    LooppackError::Other(format!("looppack: ffmpeg chroma matting failed: {e}"))
                })?;

            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
                return Err(LooppackError::Other(format!(
                    "looppack: ffmpeg chroma matting failed: {}: {stderr}",
                    output.status
                )));
            }

            let count = count_frame_pngs(out_dir)?;
            if count == 0 {
                return Err(LooppackError::Other(
                    "looppack: ffmpeg chroma matting produced 0 frames".to_owned(),
                ));
            }
            Ok(MatteResult {
                frames_dir: out_dir.to_path_buf(),
                frame_count: count,
                head_crop_png: Vec::new(),
                backend: self.name().to_owned(),
            })
        })
    }
}

pub(crate) fn build_chroma_filter_graph(opts: &Options) -> String {
    let mut filters = vec![
        format!("fps={}", opts.fps),
        format!(
            "scale={}:{}:force_original_aspect_ratio=increase:flags=lanczos",
            opts.target_width, opts.target_height
        ),
        format!("crop={}:{}", opts.target_width, opts.target_height),
        "format=rgba".to_owned(),
        format!(
            "colorkey={}:{:.4}:{:.4}",
            opts.chroma_color, opts.chroma_similarity, opts.chroma_blend
        ),
    ];

    let (r, g, b) = parse_rgb(&opts.chroma_color);
    if i32::from(g) > i32::from(r) + 40 && i32::from(g) > i32::from(b) + 40 {
        filters.push("despill=type=green".to_owned());
    } else if i32::from(b) > i32::from(r) + 40 && i32::from(b) > i32::from(g) + 40 {
        filters.push("despill=type=blue".to_owned());
    }

    if opts.feather_bottom > 0.0 {
        filters.push(format!(
            "geq=r='r(X,Y)':g='g(X,Y)':b='b(X,Y)':a='if(gt(Y,H*(1-{:.4})),alpha(X,Y)*max(0,(H-Y)/(H*{:.4})),alpha(X,Y))'",
            opts.feather_bottom, opts.feather_bottom
        ));
    }

    filters.join(",")
}

pub(crate) fn resolve_ffmpeg(override_bin: &str) -> Result<String, LooppackError> {
    let bin = override_bin.trim();
    let bin = if bin.is_empty() { "ffmpeg" } else { bin };
    let path = Path::new(bin);
    if bin.contains('/') || bin.contains('\\') {
        if is_executable_file(path) {
            return Ok(bin.to_owned());
        }
        return Err(LooppackError::FfmpegNotFound(format!(
            "\"{bin}\" not found or not executable"
        )));
    }
    look_path(bin).ok_or_else(|| {
        LooppackError::FfmpegNotFound(format!(
            "\"{bin}\" not found in PATH (install ffmpeg with libwebp support)"
        ))
    })
}

fn look_path(bin: &str) -> Option<String> {
    let path_env = std::env::var("PATH").ok()?;
    for dir in std::env::split_paths(&path_env) {
        let cand = dir.join(bin);
        if is_executable_file(&cand) {
            return Some(cand.to_string_lossy().into_owned());
        }
    }
    None
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if meta.is_dir() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

pub(crate) fn count_frame_pngs(dir: &Path) -> Result<usize, LooppackError> {
    let entries = std::fs::read_dir(dir)
        .map_err(|e| LooppackError::Other(format!("looppack: read frames dir: {e}")))?;
    let mut count = 0usize;
    for entry in entries.flatten() {
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(true);
        let name = entry.file_name().to_string_lossy().into_owned();
        if !is_dir && name.starts_with("frame_") && name.ends_with(".png") {
            count += 1;
        }
    }
    Ok(count)
}
