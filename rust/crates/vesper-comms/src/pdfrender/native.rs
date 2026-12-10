//! Native `vesper-pdf` subprocess runner.
//! Ported from `server/internal/pdfrender/native.go`.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::Semaphore;

use super::document::BUNDLED_FONTS;
use super::request::{MAX_PDF_BYTES, PdfRenderError, Preview, RenderResult, Request, prepare};

/// Bounds one render, header and footer bands and previews included.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(40);

/// Concurrent renders allowed at once; each is a WebKit content process.
const MAX_CONCURRENT: usize = 2;

/// Maximum tail bytes kept from helper stderr.
const MAX_STDERR_TAIL: usize = 64 << 10;

/// Runs the `vesper-pdf` helper bundled in `Vesper.app`.
#[derive(Debug, Clone)]
pub struct Native {
    /// Pins the helper; empty resolves it (see [`Self::resolve_bin`]).
    pub bin_path: String,
    /// Holds the bundled TTFs (`designs/`, `slides/`); empty resolves it (see
    /// [`Self::resolve_fonts_dir`]).
    pub fonts_dir: String,
    /// Bounds one render; `None` or zero uses [`DEFAULT_TIMEOUT`].
    pub timeout: Option<Duration>,

    slots: Arc<Semaphore>,
}

impl Default for Native {
    fn default() -> Self {
        Self {
            bin_path: String::new(),
            fonts_dir: String::new(),
            timeout: None,
            slots: Arc::new(Semaphore::new(MAX_CONCURRENT)),
        }
    }
}

impl Native {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_bin(bin_path: impl Into<String>) -> Self {
        Self {
            bin_path: bin_path.into(),
            ..Self::default()
        }
    }

    /// Finds the helper: `bin_path`, then `VESPER_PDF_BIN`, then beside the
    /// running executable (`Vesper.app`'s `Resources/bin`), then the staged Mac
    /// resources of a checkout, then `PATH`. Only macOS has one unless
    /// `bin_path` or `VESPER_PDF_BIN` names it.
    pub fn resolve_bin(&self) -> Option<String> {
        if !self.bin_path.trim().is_empty() {
            return is_executable(Path::new(&self.bin_path)).then(|| self.bin_path.clone());
        }
        if let Ok(env) = std::env::var("VESPER_PDF_BIN") {
            let trimmed = env.trim();
            if !trimmed.is_empty() {
                return is_executable(Path::new(trimmed)).then(|| trimmed.to_owned());
            }
        }
        if !cfg!(target_os = "macos") {
            return None;
        }
        if let Ok(exe) = std::env::current_exe()
            && let Some(dir) = exe.parent()
        {
            let adj = dir.join("vesper-pdf");
            if is_executable(&adj) {
                return Some(adj.to_string_lossy().into_owned());
            }
        }
        for rel in [
            Path::new("macos")
                .join("staged")
                .join("bin")
                .join("vesper-pdf"),
            Path::new("..")
                .join("macos")
                .join("staged")
                .join("bin")
                .join("vesper-pdf"),
        ] {
            if is_executable(&rel) {
                return Some(rel.to_string_lossy().into_owned());
            }
        }
        if let Ok(path_env) = std::env::var("PATH") {
            for dir in std::env::split_paths(&path_env) {
                let cand = dir.join("vesper-pdf");
                if is_executable(&cand) {
                    return Some(cand.to_string_lossy().into_owned());
                }
            }
        }
        None
    }

    /// Finds the bundled fonts: `fonts_dir`, then `VESPER_PDF_FONTS_DIR`, then
    /// `VESPER_FONTS_DIR`, then a checkout's `assets/fonts`. Empty means
    /// documents fall back to system fonts.
    pub fn resolve_fonts_dir(&self) -> String {
        let mut candidates: Vec<PathBuf> = Vec::new();
        if !self.fonts_dir.is_empty() {
            candidates.push(PathBuf::from(&self.fonts_dir));
        }
        for var in ["VESPER_PDF_FONTS_DIR", "VESPER_FONTS_DIR"] {
            if let Ok(env) = std::env::var(var) {
                let trimmed = env.trim();
                if !trimmed.is_empty() {
                    candidates.push(PathBuf::from(trimmed));
                }
            }
        }
        candidates.push(PathBuf::from("assets").join("fonts"));
        candidates.push(PathBuf::from("..").join("assets").join("fonts"));

        let first_font = BUNDLED_FONTS.first().map_or("", |f| f.path);
        for dir in candidates {
            if dir.join(first_font).exists()
                && let Ok(abs) = std::fs::canonicalize(&dir)
            {
                return abs.to_string_lossy().into_owned();
            }
        }
        String::new()
    }

    /// Reports whether a render can be attempted.
    pub fn available(&self) -> bool {
        self.resolve_bin().is_some()
    }

    /// Validates the request, runs the helper on it and reads back the PDF and
    /// previews.
    pub async fn render_pdf(&self, req: &Request) -> Result<RenderResult, PdfRenderError> {
        let (mut wire, label) = prepare(req)?;
        let bin = self.resolve_bin().ok_or_else(|| {
            PdfRenderError::Unavailable(
                "vesper-pdf isn't installed (it ships with the Mac app)".to_owned(),
            )
        })?;

        let _permit = self
            .slots
            .acquire()
            .await
            .map_err(|_| PdfRenderError::Unavailable("semaphore closed".to_owned()))?;

        let out_dir = TempDirGuard::create("vesper-pdf-")?;
        wire.out_dir = out_dir.path().to_string_lossy().into_owned();
        wire.fonts_dir = self.resolve_fonts_dir();
        let stdin_bytes = serde_json::to_vec(&wire)
            .map_err(|e| PdfRenderError::Unavailable(format!("marshal request: {e}")))?;

        let timeout = self
            .timeout
            .filter(|d| !d.is_zero())
            .unwrap_or(DEFAULT_TIMEOUT);

        let mut cmd = Command::new(&bin);
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = cmd
            .spawn()
            .map_err(|e| PdfRenderError::Unavailable(format!("spawn vesper-pdf: {e}")))?;

        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(&stdin_bytes).await;
            let _ = stdin.shutdown().await;
        }

        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();

        let run_future = async {
            let stdout_task = async {
                let mut buf = Vec::new();
                if let Some(mut pipe) = stdout_pipe {
                    let _ = pipe.read_to_end(&mut buf).await;
                }
                buf
            };
            let stderr_task = async {
                let mut tb = TailBuffer::new(MAX_STDERR_TAIL);
                if let Some(mut pipe) = stderr_pipe {
                    let mut chunk = [0u8; 4096];
                    while let Ok(n) = pipe.read(&mut chunk).await {
                        if n == 0 {
                            break;
                        }
                        tb.write(&chunk[..n]);
                    }
                }
                tb.into_string()
            };
            let (status, stdout, stderr) = tokio::join!(child.wait(), stdout_task, stderr_task);
            (status, stdout, stderr)
        };

        let (status, stdout, stderr) = match tokio::time::timeout(timeout, run_future).await {
            Ok(res) => res,
            Err(_) => {
                let _ = child.kill().await;
                return Err(PdfRenderError::Rejected(format!(
                    "PDF render timed out after {timeout:?}; simplify the document or split it"
                )));
            }
        };

        let status =
            status.map_err(|e| PdfRenderError::Unavailable(format!("wait vesper-pdf: {e}")))?;
        if !status.success() {
            let msg = helper_message(&stderr);
            if status.code() == Some(2) {
                return Err(PdfRenderError::Rejected(msg));
            }
            return Err(PdfRenderError::Unavailable(format!(
                "vesper-pdf failed: {status}: {msg}"
            )));
        }

        let sum: Summary = serde_json::from_slice(&stdout)
            .map_err(|_| PdfRenderError::Unavailable("unreadable vesper-pdf output".to_owned()))?;
        if sum.pdf.is_empty() {
            return Err(PdfRenderError::Unavailable(
                "unreadable vesper-pdf output".to_owned(),
            ));
        }

        let pdf = read_output(out_dir.path(), &sum.pdf)?;
        if pdf.is_empty() {
            return Err(PdfRenderError::Unavailable(
                "vesper-pdf wrote an empty PDF".to_owned(),
            ));
        }
        if pdf.len() > MAX_PDF_BYTES {
            return Err(PdfRenderError::Rejected(
                "rendered PDF is over the 25 MB limit".to_owned(),
            ));
        }

        let mut previews = Vec::with_capacity(sum.previews.len());
        for p in sum.previews {
            let png = read_output(out_dir.path(), &p.file)?;
            previews.push(Preview {
                page: p.page,
                width: p.width,
                height: p.height,
                png,
            });
        }

        Ok(RenderResult {
            pdf,
            pages: sum.pages.max(1),
            page_size: label,
            previews,
        })
    }
}

#[derive(Debug, Deserialize)]
struct Summary {
    #[serde(default)]
    pages: i32,
    #[serde(default)]
    pdf: String,
    #[serde(default)]
    previews: Vec<SummaryPreview>,
}

#[derive(Debug, Deserialize)]
struct SummaryPreview {
    #[serde(default)]
    page: i32,
    #[serde(default)]
    width: i32,
    #[serde(default)]
    height: i32,
    #[serde(default)]
    file: String,
}

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn create(prefix: &str) -> Result<Self, PdfRenderError> {
        let dir = std::env::temp_dir().join(format!("{prefix}{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir)
            .map_err(|e| PdfRenderError::Unavailable(format!("create temp dir: {e}")))?;
        Ok(Self(dir))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Reads a file the helper named, refusing anything but a plain name inside
/// `out_dir`.
fn read_output(out_dir: &Path, name: &str) -> Result<Vec<u8>, PdfRenderError> {
    let valid_base = Path::new(name)
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|base| base == name);
    if name.is_empty()
        || !valid_base
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
    {
        return Err(PdfRenderError::Unavailable(format!(
            "vesper-pdf named an unexpected file \"{name}\""
        )));
    }
    std::fs::read(out_dir.join(name))
        .map_err(|e| PdfRenderError::Unavailable(format!("read {name}: {e}")))
}

/// Extracts the helper's own error line, without system log noise WebKit and
/// AppKit write to stderr around it.
pub(crate) fn helper_message(stderr: &str) -> String {
    let lines: Vec<&str> = stderr.trim().split('\n').collect();
    for line in lines.iter().rev() {
        if let Some(msg) = line.trim().strip_prefix("vesper-pdf: ") {
            return msg.to_owned();
        }
    }
    if let Some(last) = lines.last()
        && !last.trim().is_empty()
    {
        return last.trim().to_owned();
    }
    "no error message".to_owned()
}

/// Keeps roughly the last `max` bytes of a stream: the helper's error is its
/// last line, after whatever WebKit logged, and a chatty WebKit mustn't grow
/// memory without bound.
pub(crate) struct TailBuffer {
    buf: Vec<u8>,
    max: usize,
}

impl TailBuffer {
    pub(crate) fn new(max: usize) -> Self {
        Self {
            buf: Vec::new(),
            max,
        }
    }

    pub(crate) fn write(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
        let over = self.buf.len().saturating_sub(self.max);
        if over > self.max {
            self.buf.drain(..over);
        }
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.buf.len()
    }

    pub(crate) fn into_string(self) -> String {
        String::from_utf8_lossy(&self.buf).into_owned()
    }
}

fn is_executable(path: &Path) -> bool {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdfrender::document::build_document_html;
    use crate::pdfrender::request::{
        MAX_CSS_BYTES, MAX_TEMPLATE_BYTES, Margins, WireRequest, parse_inches, prepare,
    };

    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    #[test]
    fn parse_inches_converts_units_and_rejects_out_of_range() {
        for (input, want) in [
            ("0.6in", 0.6),
            ("1", 1.0),
            ("25.4mm", 1.0),
            ("2.54cm", 1.0),
            ("72pt", 1.0),
            ("96px", 1.0),
            (" 0.5 IN ", 0.5),
        ] {
            let got = parse_inches(input, "m", 0.0, 4.0).expect(input);
            assert!(
                near(got, want),
                "parse_inches({input:?}) = {got}, want {want}"
            );
        }
        for input in ["5in", "-1in", "1em", "abc", ""] {
            let err = parse_inches(input, "margins.top", 0.0, 4.0).expect_err(input);
            assert!(
                err.rejected_message()
                    .is_some_and(|m| m.starts_with("margins.top")),
                "parse_inches({input:?}) = {err:?}"
            );
        }
    }

    #[test]
    fn prepare_resolves_page_size_orientation_and_margins() {
        let (w, label) = prepare(&Request {
            html: "<p>x</p>".into(),
            ..Default::default()
        })
        .expect("defaults");
        assert_eq!(label, "Letter");
        assert_eq!(w.paper_width_pt, 612.0);
        assert_eq!(w.paper_height_pt, 792.0);
        assert!(near(w.margin_top_pt, 43.2));
        assert!(w.print_background);
        assert_eq!(w.preview_pages, vec![1, 2]);

        let (w, label) = prepare(&Request {
            html: "x".into(),
            page_size: "A4".into(),
            orientation: "landscape".into(),
            margins: Margins {
                top: "15mm".into(),
                ..Default::default()
            },
            header_html: "<b>h</b>".into(),
            footer_html: "  ".into(),
            print_background: Some(false),
            preview_pages: Some(vec![]),
            ..Default::default()
        })
        .expect("a4 landscape");
        assert_eq!(label, "A4 landscape");
        assert!(near(w.paper_width_pt, 11.69 * 72.0));
        assert!(near(w.paper_height_pt, 8.27 * 72.0));
        assert!(near(w.margin_top_pt, 15.0 / 25.4 * 72.0));
        assert!(near(w.margin_bottom_pt, 43.2));
        assert_eq!(w.header_html, "<b>h</b>");
        assert_eq!(w.footer_html, "");
        assert!(!w.print_background);
        assert!(w.preview_pages.is_empty());

        let (w, _) = prepare(&Request {
            html: "x".into(),
            footer_html: "<span class=\"pageNumber\"></span>".into(),
            ..Default::default()
        })
        .expect("footer default");
        assert!(near(w.margin_bottom_pt, 0.8 * 72.0));
        assert!(near(w.margin_top_pt, 43.2));

        let (_, label) = prepare(&Request {
            html: "x".into(),
            width_in: Some(4.0),
            height_in: Some(6.333),
            ..Default::default()
        })
        .expect("custom size");
        assert_eq!(label, "4×6.33in");

        let (w, _) = prepare(&Request {
            html: "x".into(),
            preview_pages: Some(vec![2, 2, 1]),
            ..Default::default()
        })
        .expect("duplicate previews");
        assert_eq!(w.preview_pages, vec![2, 1]);
    }

    #[test]
    fn prepare_rejects_bad_input() {
        let cases: Vec<(&str, Request)> = vec![
            (
                "empty html",
                Request {
                    html: "  ".into(),
                    ..Default::default()
                },
            ),
            (
                "preset",
                Request {
                    html: "x".into(),
                    page_size: "b5".into(),
                    ..Default::default()
                },
            ),
            (
                "orientation",
                Request {
                    html: "x".into(),
                    orientation: "sideways".into(),
                    ..Default::default()
                },
            ),
            (
                "tiny page",
                Request {
                    html: "x".into(),
                    width_in: Some(1.0),
                    height_in: Some(5.0),
                    ..Default::default()
                },
            ),
            (
                "half custom",
                Request {
                    html: "x".into(),
                    width_in: Some(5.0),
                    ..Default::default()
                },
            ),
            (
                "huge margin",
                Request {
                    html: "x".into(),
                    margins: Margins {
                        left: "5in".into(),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            ),
            (
                "no room",
                Request {
                    html: "x".into(),
                    width_in: Some(2.0),
                    height_in: Some(5.0),
                    margins: Margins {
                        left: "1in".into(),
                        right: "1in".into(),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            ),
            (
                "many previews",
                Request {
                    html: "x".into(),
                    preview_pages: Some(vec![1, 2, 3, 4, 5]),
                    ..Default::default()
                },
            ),
            (
                "preview zero",
                Request {
                    html: "x".into(),
                    preview_pages: Some(vec![0]),
                    ..Default::default()
                },
            ),
            (
                "huge css",
                Request {
                    html: "x".into(),
                    css: "a".repeat(MAX_CSS_BYTES + 1),
                    ..Default::default()
                },
            ),
            (
                "huge header",
                Request {
                    html: "x".into(),
                    header_html: "a".repeat(MAX_TEMPLATE_BYTES + 1),
                    ..Default::default()
                },
            ),
            (
                "unparsable margin",
                Request {
                    html: "x".into(),
                    margins: Margins {
                        top: "wide".into(),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            ),
        ];
        for (name, req) in cases {
            let err = prepare(&req).expect_err(name);
            assert!(err.is_rejected(), "{name}: got {err:?}, want Rejected");
        }
    }

    #[test]
    fn build_document_html_wraps_fragments_and_keeps_full_documents() {
        let frag = build_document_html("<h1>Hi</h1>", "h1{color:red}</style><script>");
        assert!(frag.starts_with("<!doctype html>"));
        assert!(frag.contains("<body>\n<h1>Hi</h1>"));
        assert!(
            frag.find("data-vesper-pdf-base").unwrap() < frag.find("data-vesper-pdf-user").unwrap()
        );
        assert!(!frag.contains("red}</style><script>"));
        assert!(frag.contains(r"red}<\/style><script>"));
        assert!(frag.contains(r#"src:url("vesper-pdf://fonts/designs/Inter-Regular.ttf")"#));

        let full = build_document_html(
            r#"<!DOCTYPE html><html lang="en"><head><title>T</title><style>p{}</style></head><body>b</body></html>"#,
            "p{margin:0}",
        );
        let head = full.find("<head>").unwrap();
        let base = full.find("data-vesper-pdf-base").unwrap();
        let doc = full.find("<style>p{}").unwrap();
        let user = full.find("data-vesper-pdf-user").unwrap();
        let head_end = full.find("</head>").unwrap();
        assert!(head < base && base < doc && doc < user && user < head_end);

        let no_head = build_document_html("<html><body>b</body></html>", "");
        assert!(no_head.contains("<html>\n<head><meta charset=\"utf-8\">"));
        assert!(!no_head.contains("data-vesper-pdf-user"));
    }

    fn stub_helper(dir: &Path, script: &str) -> String {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("vesper-pdf");
        std::fs::write(&path, format!("#!/bin/sh\n{script}")).expect("write helper");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
            .expect("chmod helper");
        path.to_string_lossy().into_owned()
    }

    #[tokio::test]
    async fn native_runs_helper_and_reads_output() {
        let dir = tempfile::tempdir().expect("tempdir");
        let req_copy = dir.path().join("req.json");
        let bin = stub_helper(
            dir.path(),
            &format!(
                r#"
cat > {req}
out=$(sed -n 's/.*"out_dir":"\([^"]*\)".*/\1/p' {req})
printf '%%PDF-1.7 fake' > "$out/document.pdf"
printf 'png1' > "$out/page-1.png"
echo "some WebKit log line" >&2
echo '{{"pages":3,"pdf":"document.pdf","previews":[{{"page":1,"width":900,"height":1165,"file":"page-1.png"}}]}}'
"#,
                req = req_copy.display()
            ),
        );
        let fonts = tempfile::tempdir().expect("fonts");
        std::fs::create_dir_all(fonts.path().join("designs")).expect("mkdir");
        std::fs::write(fonts.path().join("designs/Inter-Regular.ttf"), b"ttf").expect("ttf");

        let n = Native {
            bin_path: bin,
            fonts_dir: fonts.path().to_string_lossy().into_owned(),
            ..Default::default()
        };
        let res = n
            .render_pdf(&Request {
                html: "<p>hi</p>".into(),
                page_size: "a4".into(),
                title: "Q4".into(),
                ..Default::default()
            })
            .await
            .expect("render");
        assert_eq!(res.pdf, b"%PDF-1.7 fake");
        assert_eq!(res.pages, 3);
        assert_eq!(res.page_size, "A4");
        assert_eq!(res.previews.len(), 1);
        assert_eq!(res.previews[0].png, b"png1");
        assert_eq!(res.previews[0].width, 900);

        let raw = std::fs::read(&req_copy).expect("read req");
        let sent: WireRequest = serde_json::from_slice(&raw).expect("unmarshal");
        assert_eq!(
            sent.fonts_dir,
            std::fs::canonicalize(fonts.path())
                .unwrap()
                .to_string_lossy()
        );
        assert_eq!(sent.title, "Q4");
        assert!(near(sent.paper_width_pt, 8.27 * 72.0));
        assert!(sent.html.contains("<p>hi</p>"));
        assert!(!sent.base_css.is_empty());
        assert!(!Path::new(&sent.out_dir).exists());
    }

    #[tokio::test]
    async fn native_maps_helper_failures() {
        let req = Request {
            html: "<p>x</p>".into(),
            ..Default::default()
        };

        let d1 = tempfile::tempdir().unwrap();
        let rejected = Native::with_bin(stub_helper(
            d1.path(),
            r#"cat >/dev/null; echo "WebKit noise" >&2; echo "vesper-pdf: header_html or footer_html is too tall for its margin" >&2; exit 2"#,
        ));
        let err = rejected.render_pdf(&req).await.expect_err("exit 2");
        assert_eq!(
            err.rejected_message(),
            Some("header_html or footer_html is too tall for its margin")
        );

        let d2 = tempfile::tempdir().unwrap();
        let broken = Native::with_bin(stub_helper(
            d2.path(),
            r#"cat >/dev/null; echo "vesper-pdf: WebKit didn't produce a PDF" >&2; exit 1"#,
        ));
        let err = broken.render_pdf(&req).await.expect_err("exit 1");
        assert!(err.is_unavailable());
        assert!(err.to_string().contains("WebKit didn't produce a PDF"));

        let d3 = tempfile::tempdir().unwrap();
        let escaping = Native::with_bin(stub_helper(
            d3.path(),
            r#"cat >/dev/null; echo '{"pages":1,"pdf":"../../etc/passwd","previews":[]}'"#,
        ));
        let err = escaping.render_pdf(&req).await.expect_err("escape");
        assert!(err.is_unavailable());

        let d4 = tempfile::tempdir().unwrap();
        let slow = Native {
            bin_path: stub_helper(d4.path(), "cat >/dev/null; exec sleep 10"),
            timeout: Some(Duration::from_millis(200)),
            ..Default::default()
        };
        let start = std::time::Instant::now();
        let err = slow.render_pdf(&req).await.expect_err("timeout");
        assert!(err.is_rejected());
        assert!(err.to_string().contains("timed out"));
        assert!(start.elapsed() < Duration::from_secs(5));

        let d5 = tempfile::tempdir().unwrap();
        let missing = Native::with_bin(d5.path().join("nope").to_string_lossy().into_owned());
        assert!(!missing.available());
        let err = missing.render_pdf(&req).await.expect_err("missing");
        assert!(err.is_unavailable());

        // Validation runs before the helper.
        let err = missing
            .render_pdf(&Request {
                html: String::new(),
                ..Default::default()
            })
            .await
            .expect_err("empty html");
        assert!(err.is_rejected());
    }

    #[test]
    fn tail_buffer_keeps_the_end() {
        let mut tb = TailBuffer::new(64);
        for _ in 0..100 {
            tb.write(b"noise noise noise\n");
        }
        tb.write(b"vesper-pdf: the real error\n");
        assert!(tb.len() <= 3 * 64);
        let s = tb.into_string();
        assert!(s.contains("vesper-pdf: the real error"));
        assert_eq!(helper_message(&s), "the real error");
    }
}
