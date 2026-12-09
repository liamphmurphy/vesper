//! Request validation, CSS length parsing, and wire serialization.
//! Ported from `server/internal/pdfrender/request.go`.

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use super::document::{base_css, build_document_html};

/// Errors returned by PDF rendering.
#[derive(Debug, thiserror::Error)]
pub enum PdfRenderError {
    /// The helper can't run here (not macOS, not installed) or failed for
    /// reasons that aren't the document's fault.
    #[error("the PDF renderer is unavailable: {0}")]
    Unavailable(String),

    /// The request's fault: a message worth showing the persona.
    #[error("{0}")]
    Rejected(String),
}

impl PdfRenderError {
    pub fn is_unavailable(&self) -> bool {
        matches!(self, Self::Unavailable(_))
    }

    pub fn is_rejected(&self) -> bool {
        matches!(self, Self::Rejected(_))
    }

    pub fn rejected_message(&self) -> Option<&str> {
        match self {
            Self::Rejected(msg) => Some(msg.as_str()),
            Self::Unavailable(_) => None,
        }
    }
}

/// Margins are CSS lengths (`"0.6in"`, `"15mm"`, `"1.5cm"`, `"48pt"`, `"72px"`);
/// empty takes the default.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Margins {
    #[serde(default)]
    pub top: String,
    #[serde(default)]
    pub right: String,
    #[serde(default)]
    pub bottom: String,
    #[serde(default)]
    pub left: String,
}

/// One `render_pdf` call.
#[derive(Debug, Clone, Default)]
pub struct Request {
    pub html: String,
    pub css: String,
    /// Preset (`letter`, `a4`, `legal`, `tabloid`, `a5`, `a3`); empty is `letter`.
    /// `width_in` and `height_in`, when set, give a custom size instead.
    pub page_size: String,
    pub width_in: Option<f64>,
    pub height_in: Option<f64>,
    /// `"portrait"` (default) or `"landscape"`.
    pub orientation: String,
    pub margins: Margins,
    pub header_html: String,
    pub footer_html: String,
    /// Fills `.title` in header and footer templates.
    pub title: String,
    /// `true` when `None`.
    pub print_background: Option<bool>,
    /// 1-based pages to rasterize: `None` means `[1, 2]`, and `Some(vec![])`
    /// means none.
    pub preview_pages: Option<Vec<i32>>,
}

/// One rasterized page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preview {
    pub page: i32,
    pub width: i32,
    pub height: i32,
    pub png: Vec<u8>,
}

/// The rendered PDF.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderResult {
    pub pdf: Vec<u8>,
    pub pages: i32,
    /// e.g. `"Letter"` or `"A4 landscape"`.
    pub page_size: String,
    pub previews: Vec<Preview>,
}

pub(crate) const MAX_HTML_BYTES: usize = 40 << 20;
pub(crate) const MAX_CSS_BYTES: usize = 8 << 20;
pub(crate) const MAX_TEMPLATE_BYTES: usize = 2 << 20;
pub(crate) const MAX_PDF_BYTES: usize = 25 << 20;
pub(crate) const MAX_PREVIEW_PAGES: usize = 4;
pub(crate) const POINTS_PER_INCH: f64 = 72.0;

struct PagePreset {
    width_in: f64,
    height_in: f64,
    label: String,
}

fn lookup_preset(name: &str) -> Option<PagePreset> {
    let (w, h, label) = match name {
        "letter" => (8.5, 11.0, "Letter"),
        "a4" => (8.27, 11.69, "A4"),
        "legal" => (8.5, 14.0, "Legal"),
        "tabloid" => (11.0, 17.0, "Tabloid"),
        "a5" => (5.83, 8.27, "A5"),
        "a3" => (11.69, 16.54, "A3"),
        _ => return None,
    };
    Some(PagePreset {
        width_in: w,
        height_in: h,
        label: label.to_owned(),
    })
}

/// What the helper reads on stdin (`RenderRequest` in
/// `macos/Sources/VesperPDF/RenderRequest.swift`). Lengths are PDF points.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct WireRequest {
    pub(crate) html: String,
    pub(crate) base_css: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) header_html: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) footer_html: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) title: String,
    pub(crate) paper_width_pt: f64,
    pub(crate) paper_height_pt: f64,
    pub(crate) margin_top_pt: f64,
    pub(crate) margin_right_pt: f64,
    pub(crate) margin_bottom_pt: f64,
    pub(crate) margin_left_pt: f64,
    pub(crate) print_background: bool,
    pub(crate) preview_pages: Vec<i32>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) fonts_dir: String,
    pub(crate) out_dir: String,
}

/// Validates a request and assembles what the helper renders, plus the page
/// size label for the result.
pub(crate) fn prepare(in_req: &Request) -> Result<(WireRequest, String), PdfRenderError> {
    if in_req.html.trim().is_empty() {
        return Err(PdfRenderError::Rejected("html: is required".to_owned()));
    }
    if in_req.html.len() > MAX_HTML_BYTES {
        return Err(PdfRenderError::Rejected(
            "html: is too large (max 40 MB)".to_owned(),
        ));
    }
    if in_req.css.len() > MAX_CSS_BYTES {
        return Err(PdfRenderError::Rejected(
            "css: is too large (max 8 MB)".to_owned(),
        ));
    }
    if in_req.header_html.len() > MAX_TEMPLATE_BYTES {
        return Err(PdfRenderError::Rejected(
            "header_html: is too large".to_owned(),
        ));
    }
    if in_req.footer_html.len() > MAX_TEMPLATE_BYTES {
        return Err(PdfRenderError::Rejected(
            "footer_html: is too large".to_owned(),
        ));
    }

    let landscape = match in_req.orientation.trim() {
        "" | "portrait" => false,
        "landscape" => true,
        _ => {
            return Err(PdfRenderError::Rejected(
                "orientation: use portrait or landscape".to_owned(),
            ));
        }
    };

    let size = resolve_page_size(&in_req.page_size, in_req.width_in, in_req.height_in)?;
    let (mut width_in, mut height_in) = (size.width_in, size.height_in);
    let mut label = size.label;
    if landscape {
        std::mem::swap(&mut width_in, &mut height_in);
        label.push_str(" landscape");
    }

    let has_header = !in_req.header_html.trim().is_empty();
    let has_footer = !in_req.footer_html.trim().is_empty();
    let (top, right, bottom, left) = resolve_margins(&in_req.margins, has_header, has_footer)?;
    if left + right >= width_in || top + bottom >= height_in {
        return Err(PdfRenderError::Rejected(format!(
            "margins: leave no room on a {label} page"
        )));
    }

    let previews = resolve_preview_pages(in_req.preview_pages.as_deref())?;
    let print_background = in_req.print_background.unwrap_or(true);

    let wire = WireRequest {
        html: build_document_html(&in_req.html, &in_req.css),
        base_css: base_css(),
        header_html: if has_header {
            in_req.header_html.clone()
        } else {
            String::new()
        },
        footer_html: if has_footer {
            in_req.footer_html.clone()
        } else {
            String::new()
        },
        title: in_req.title.clone(),
        paper_width_pt: width_in * POINTS_PER_INCH,
        paper_height_pt: height_in * POINTS_PER_INCH,
        margin_top_pt: top * POINTS_PER_INCH,
        margin_right_pt: right * POINTS_PER_INCH,
        margin_bottom_pt: bottom * POINTS_PER_INCH,
        margin_left_pt: left * POINTS_PER_INCH,
        print_background,
        preview_pages: previews,
        fonts_dir: String::new(),
        out_dir: String::new(),
    };
    Ok((wire, label))
}

#[allow(clippy::expect_used)]
static DIM_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^\s*(\d+(?:\.\d+)?)\s*(in|mm|cm|pt|px)?\s*$").expect("re"));

/// Reads a CSS length (a bare number is inches) and checks it's within
/// `[min_in, max_in]`.
pub(crate) fn parse_inches(
    value: &str,
    field: &str,
    min_in: f64,
    max_in: f64,
) -> Result<f64, PdfRenderError> {
    let Some(caps) = DIM_RE.captures(value) else {
        return Err(PdfRenderError::Rejected(format!(
            "{field}: use a length like \"0.6in\", \"15mm\", \"1.5cm\" or \"48pt\""
        )));
    };
    let num_str = caps.get(1).map_or("", |m| m.as_str());
    let n: f64 = num_str
        .parse()
        .map_err(|e| PdfRenderError::Rejected(format!("{field}: {e}")))?;
    let unit = caps.get(2).map_or("", |m| m.as_str()).to_ascii_lowercase();
    let inches = match unit.as_str() {
        "" | "in" => n,
        "mm" => n / 25.4,
        "cm" => n / 2.54,
        "pt" => n / 72.0,
        "px" => n / 96.0,
        _ => n,
    };
    check_inches(inches, field, min_in, max_in)
}

fn check_inches(inches: f64, field: &str, min_in: f64, max_in: f64) -> Result<f64, PdfRenderError> {
    if inches.is_nan() || inches.is_infinite() || inches < min_in || inches > max_in {
        return Err(PdfRenderError::Rejected(format!(
            "{field}: must be between {min_in}in and {max_in}in"
        )));
    }
    Ok(inches)
}

fn resolve_page_size(
    preset: &str,
    width_in: Option<f64>,
    height_in: Option<f64>,
) -> Result<PagePreset, PdfRenderError> {
    if width_in.is_some() || height_in.is_some() {
        let (Some(w), Some(h)) = (width_in, height_in) else {
            return Err(PdfRenderError::Rejected(
                "page_size: give both width_in and height_in".to_owned(),
            ));
        };
        let w = check_inches(w, "page_size.width_in", 2.0, 24.0)?;
        let h = check_inches(h, "page_size.height_in", 2.0, 24.0)?;
        return Ok(PagePreset {
            width_in: w,
            height_in: h,
            label: format!("{}×{}in", trim_float(w), trim_float(h)),
        });
    }
    let name = preset.trim().to_ascii_lowercase();
    if name.is_empty() {
        return Ok(PagePreset {
            width_in: 8.5,
            height_in: 11.0,
            label: "Letter".to_owned(),
        });
    }
    lookup_preset(&name).ok_or_else(|| {
        PdfRenderError::Rejected(format!(
            "page_size: unknown preset \"{preset}\" (use letter, a4, legal, tabloid, a5, a3 or width_in/height_in)"
        ))
    })
}

/// Prints at most two decimals without trailing zeros: `8.5`, `4`, `3.33`.
fn trim_float(v: f64) -> String {
    let rounded = (v * 100.0).round() / 100.0;
    let s = format!("{rounded:.2}");
    let s = s.trim_end_matches('0');
    let s = s.trim_end_matches('.');
    s.to_owned()
}

fn resolve_margins(
    m: &Margins,
    has_header: bool,
    has_footer: bool,
) -> Result<(f64, f64, f64, f64), PdfRenderError> {
    const SIDE: f64 = 0.6;
    let mut top = if has_header { 0.8 } else { SIDE };
    let mut right = SIDE;
    let mut bottom = if has_footer { 0.8 } else { SIDE };
    let mut left = SIDE;

    if !m.top.trim().is_empty() {
        top = parse_inches(&m.top, "margins.top", 0.0, 4.0)?;
    }
    if !m.right.trim().is_empty() {
        right = parse_inches(&m.right, "margins.right", 0.0, 4.0)?;
    }
    if !m.bottom.trim().is_empty() {
        bottom = parse_inches(&m.bottom, "margins.bottom", 0.0, 4.0)?;
    }
    if !m.left.trim().is_empty() {
        left = parse_inches(&m.left, "margins.left", 0.0, 4.0)?;
    }
    Ok((top, right, bottom, left))
}

fn resolve_preview_pages(pages: Option<&[i32]>) -> Result<Vec<i32>, PdfRenderError> {
    let Some(pages) = pages else {
        return Ok(vec![1, 2]);
    };
    if pages.len() > MAX_PREVIEW_PAGES {
        return Err(PdfRenderError::Rejected(format!(
            "preview_pages: at most {MAX_PREVIEW_PAGES} pages per render"
        )));
    }
    let mut out = Vec::with_capacity(pages.len());
    for &p in pages {
        if !(1..=500).contains(&p) {
            return Err(PdfRenderError::Rejected(
                "preview_pages: each entry must be an integer between 1 and 500".to_owned(),
            ));
        }
        if !out.contains(&p) {
            out.push(p);
        }
    }
    Ok(out)
}
