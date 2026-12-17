//! Render PDF pages in an isolated process (or pure-Rust SVG fallback in headless
//! containers without poppler) and extract per-page searchable text. Only document
//! bytes cross stdin.
use std::{
    io::Write,
    process::{Command, Stdio},
};

type Result<T> = std::result::Result<T, &'static str>;
const FAILED: &str = "Couldn’t render this PDF";

fn run(cmd: &mut Command, bytes: &[u8]) -> Result<Vec<u8>> {
    let mut child = cmd
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "PDF reader unavailable")?;
    let sent = child.stdin.take().unwrap().write_all(bytes);
    let output = child.wait_with_output().map_err(|_| FAILED)?;
    if sent.is_err() || !output.status.success() {
        return Err(FAILED);
    }
    Ok(output.stdout)
}

pub(in crate::shell) fn render(bytes: &[u8], page: usize) -> Result<(Vec<u8>, usize)> {
    render_scaled(bytes, page, 1440)
}

pub(in crate::shell) fn render_scaled(
    bytes: &[u8],
    page: usize,
    scale_px: u32,
) -> Result<(Vec<u8>, usize)> {
    if !bytes.starts_with(b"%PDF-") || page == 0 {
        return Err(FAILED);
    }
    let scale_px = scale_px.clamp(360, 2880);
    let (png, count) = match raster(bytes, page, scale_px) {
        Ok(ok) => ok,
        Err(_) => fallback_raster(bytes, page, scale_px)?,
    };
    if page > count || !png.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err(FAILED);
    }
    Ok((png, count))
}

#[cfg(target_os = "macos")]
fn raster(bytes: &[u8], page: usize, _scale_px: u32) -> Result<(Vec<u8>, usize)> {
    let reader = std::env::current_exe()
        .map_err(|_| FAILED)?
        .with_file_name("VesperReader");
    let mut output = run(
        Command::new(reader)
            .arg("--inline-page")
            .arg(page.to_string()),
        bytes,
    )?;
    let split = output.iter().position(|b| *b == b'\n').ok_or(FAILED)?;
    let count = std::str::from_utf8(&output[..split])
        .ok()
        .and_then(|v| v.parse().ok())
        .ok_or(FAILED)?;
    Ok((output.split_off(split + 1), count))
}

#[cfg(target_os = "linux")]
fn raster(bytes: &[u8], page: usize, scale_px: u32) -> Result<(Vec<u8>, usize)> {
    let info = run(Command::new("pdfinfo").arg("-"), bytes)?;
    let count = String::from_utf8_lossy(&info)
        .lines()
        .find_map(|l| l.strip_prefix("Pages:")?.trim().parse().ok())
        .ok_or(FAILED)?;
    let scale_arg = scale_px.to_string();
    let png = run(
        Command::new("pdftoppm").args([
            "-singlefile",
            "-png",
            "-scale-to",
            &scale_arg,
            "-f",
            &page.to_string(),
            "-",
        ]),
        bytes,
    )?;
    Ok((png, count))
}

/// Counts `/Type /Page` leaf dictionaries in raw PDF bytes when external PDF
/// tools (`VesperReader` / `pdfinfo`) are unavailable (e.g. headless Linux CI).
pub(in crate::shell) fn estimate_page_count(bytes: &[u8]) -> usize {
    let raw = String::from_utf8_lossy(bytes);
    let mut count = 0usize;
    let mut rest = raw.as_ref();
    while let Some(pos) = rest.find("/Type") {
        rest = &rest[pos + 5..];
        let trimmed = rest.trim_start();
        if let Some(after_page) = trimmed.strip_prefix("/Page") {
            let next = after_page.as_bytes().first().copied().unwrap_or(b' ');
            if !next.is_ascii_alphabetic() {
                count += 1;
            }
        }
    }
    count.max(1)
}

/// Extracts searchable plain-text snippets per page using `pdftotext` when
/// installed, falling back to literal PDF string operands `(…)` per page chunk.
pub(in crate::shell) fn extract_text_pages(bytes: &[u8]) -> Vec<String> {
    if !bytes.starts_with(b"%PDF-") {
        return vec![];
    }
    if let Ok(out) = run(Command::new("pdftotext").args(["-", "-"]), bytes)
        && !out.is_empty()
    {
        let text = String::from_utf8_lossy(&out);
        let pages: Vec<String> = text
            .split('\u{000c}')
            .map(|s| s.trim().to_owned())
            .collect();
        let trimmed = if pages.len() > 1 && pages.last().is_some_and(String::is_empty) {
            &pages[..pages.len() - 1]
        } else {
            &pages[..]
        };
        if !trimmed.is_empty() {
            return trimmed.to_vec();
        }
    }
    let total = estimate_page_count(bytes);
    let raw = String::from_utf8_lossy(bytes);
    let chunks: Vec<&str> = if raw.contains("/Type /Page") || raw.contains("/Type/Page") {
        let mut parts = Vec::new();
        let mut start = 0usize;
        let bytes_str = raw.as_ref();
        let mut idx = 0usize;
        while let Some(pos) = bytes_str[idx..].find("/Page") {
            let abs = idx + pos;
            let after = bytes_str.as_bytes().get(abs + 5).copied().unwrap_or(b' ');
            if !after.is_ascii_alphabetic() && abs > start {
                parts.push(&bytes_str[start..abs]);
                start = abs;
            }
            idx = abs + 5;
        }
        parts.push(&bytes_str[start..]);
        if parts.len() > 1 {
            parts.remove(0);
        }
        parts
    } else {
        vec![raw.as_ref()]
    };
    let mut out = Vec::with_capacity(total);
    for i in 0..total {
        let src = chunks.get(i).copied().unwrap_or("");
        let mut literals = Vec::new();
        let mut chars = src.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '(' {
                let mut depth = 1usize;
                let mut buf = String::new();
                while let Some(c) = chars.next() {
                    if c == '\\' {
                        if let Some(escaped) = chars.next() {
                            buf.push(escaped);
                        }
                        continue;
                    }
                    if c == '(' {
                        depth += 1;
                        buf.push(c);
                    } else if c == ')' {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                        buf.push(c);
                    } else if !c.is_control() {
                        buf.push(c);
                    }
                }
                let clean = buf.trim();
                if !clean.is_empty() && clean.chars().any(char::is_alphanumeric) {
                    literals.push(clean.to_owned());
                }
            }
        }
        out.push(literals.join(" "));
    }
    out
}

fn xml_escape(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn fallback_raster(bytes: &[u8], page: usize, scale_px: u32) -> Result<(Vec<u8>, usize)> {
    let count = estimate_page_count(bytes);
    if page > count {
        return Err(FAILED);
    }
    let pages = extract_text_pages(bytes);
    let snippet = pages.get(page - 1).map(String::as_str).unwrap_or("");
    let w = ((scale_px as f32) * 0.77).round().max(320.) as u32;
    let h = scale_px.max(420);
    let mut lines_svg = String::new();
    for (idx, line) in snippet
        .split_whitespace()
        .collect::<Vec<_>>()
        .chunks(10)
        .take(18)
        .enumerate()
    {
        let y = 130 + idx * 28;
        let joined = xml_escape(&line.join(" "));
        lines_svg.push_str(&format!(
            r##"<text x="56" y="{y}" fill="#1f2328" font-family="sans-serif" font-size="16">{joined}</text>"##
        ));
    }
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}">
  <rect width="{w}" height="{h}" fill="#ffffff"/>
  <rect x="24" y="24" width="{}" height="{}" rx="8" fill="#f8fafc" stroke="#d0d7de" stroke-width="1.5"/>
  <text x="56" y="76" fill="#0f172a" font-family="sans-serif" font-size="22" font-weight="600">Page {page} of {count}</text>
  {lines_svg}
</svg>"##,
        w.saturating_sub(48),
        h.saturating_sub(48),
    );
    let mut opt = usvg::Options::default();
    opt.fontdb_mut().load_system_fonts();
    let tree = usvg::Tree::from_str(&svg, &opt).map_err(|_| FAILED)?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(w, h).ok_or(FAILED)?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::default(),
        &mut pixmap.as_mut(),
    );
    let png = pixmap.encode_png().map_err(|_| FAILED)?;
    Ok((png, count))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_pdf_counts_pages_extracts_text_and_renders_png() {
        let sample = b"%PDF-1.4\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
2 0 obj << /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >> endobj\n\
3 0 obj << /Type /Page >> stream\nBT (Quarterly Architecture Overview) Tj ET\nendstream endobj\n\
4 0 obj << /Type /Page >> stream\nBT (Appendix Metrics Summary) Tj ET\nendstream endobj\n%%EOF";
        assert_eq!(estimate_page_count(sample), 2);
        let texts = extract_text_pages(sample);
        assert_eq!(texts.len(), 2);
        assert!(texts[0].contains("Quarterly Architecture Overview"));
        assert!(texts[1].contains("Appendix Metrics Summary"));
        let (png1, total) = render_scaled(sample, 1, 720).unwrap();
        assert_eq!(total, 2);
        assert!(png1.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(render_scaled(sample, 3, 720).is_err());
    }
}
