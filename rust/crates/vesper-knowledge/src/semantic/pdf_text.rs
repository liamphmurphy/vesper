//! Port of `server/internal/semantic/pdf_text.go`: local plain-text extraction
//! from Library items for indexing.
//!
//! `unicode.IsPrint` is approximated by "a space, or neither a control nor a
//! whitespace character", and the byte-oriented HTML stripper lowercases
//! ASCII only (Go's `strings.ToLower` can shift byte offsets on a few Unicode
//! characters).

use std::io::Read;
use std::path::Path;

use flate2::read::ZlibDecoder;

/// 64 KiB cap per Library document.
const MAX_EXTRACTED_TEXT_BYTES: usize = 64 << 10;
/// 2 MiB decompression-bomb guard per stream.
const MAX_PDF_STREAM_OUTPUT_BYTES: u64 = 2 << 20;

/// Extracts locally indexable plain text from a Library item's raw bytes with
/// zero cloud egress. Supports plain text, markdown, source code,
/// JSON/YAML/CSV, HTML/SVG, and standard text-bearing PDFs (uncompressed and
/// `FlateDecode` content streams). Returns an empty string for anything else.
pub fn extract_library_text(content_type: &str, filename: &str, data: &[u8]) -> String {
    if data.is_empty() {
        return String::new();
    }
    let mut ct = content_type.trim().to_lowercase();
    if let Some(semi) = ct.find(';') {
        ct = ct[..semi].trim().to_owned();
    }
    let ext = Path::new(filename)
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy().to_lowercase()))
        .unwrap_or_default();

    if ct == "application/pdf" || ext == ".pdf" || data.starts_with(b"%PDF-") {
        return clip_extracted(&extract_pdf_text(data));
    }
    if ct == "text/html"
        || ct == "image/svg+xml"
        || ext == ".html"
        || ext == ".htm"
        || ext == ".svg"
    {
        return clip_extracted(&strip_markup(data));
    }
    if is_text_like(&ct, &ext, data) {
        return clip_extracted(&String::from_utf8_lossy(data));
    }
    String::new()
}

fn is_text_like(ct: &str, ext: &str, data: &[u8]) -> bool {
    if ct.starts_with("text/") {
        return true;
    }
    if matches!(
        ct,
        "application/json"
            | "application/xml"
            | "application/javascript"
            | "application/x-yaml"
            | "application/yaml"
            | "application/toml"
            | "application/markdown"
            | "application/x-sh"
    ) {
        return true;
    }
    if matches!(
        ext,
        ".txt"
            | ".md"
            | ".markdown"
            | ".json"
            | ".yaml"
            | ".yml"
            | ".toml"
            | ".csv"
            | ".tsv"
            | ".go"
            | ".swift"
            | ".ts"
            | ".tsx"
            | ".js"
            | ".jsx"
            | ".py"
            | ".rs"
            | ".sql"
            | ".sh"
            | ".css"
            | ".xml"
            | ".log"
            | ".ini"
            | ".cfg"
            | ".nix"
    ) {
        return true;
    }
    // Heuristic fallback for unknown content types: valid UTF-8, no NUL bytes.
    let sample = &data[..data.len().min(4096)];
    !sample.contains(&0) && std::str::from_utf8(sample).is_ok()
}

/// Index of the first `needle` in `hay`.
fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    find(hay, needle).is_some()
}

fn starts_with_ci(hay: &[u8], prefix: &[u8]) -> bool {
    hay.len() >= prefix.len() && hay[..prefix.len()].eq_ignore_ascii_case(prefix)
}

fn find_ci(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len())
        .position(|w| w.eq_ignore_ascii_case(needle))
}

/// Drops tags (and `<script>`/`<style>` bodies), replacing each tag with a
/// space.
fn strip_markup(s: &[u8]) -> String {
    let mut out: Vec<u8> = Vec::with_capacity(s.len().min(MAX_EXTRACTED_TEXT_BYTES));
    let mut in_tag = false;
    let mut i = 0;
    while i < s.len() && out.len() < MAX_EXTRACTED_TEXT_BYTES {
        let c = s[i];
        if c == b'<' {
            let rest = &s[i..];
            let mut skipped = false;
            for (open, close) in [
                (&b"<script"[..], &b"</script>"[..]),
                (&b"<style"[..], &b"</style>"[..]),
            ] {
                if starts_with_ci(rest, open)
                    && let Some(end) = find_ci(rest, close)
                {
                    i += end + close.len();
                    skipped = true;
                    break;
                }
            }
            if skipped {
                continue;
            }
            in_tag = true;
            out.push(b' ');
        } else if c == b'>' {
            in_tag = false;
        } else if !in_tag {
            out.push(c);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Scans PDF content streams (both uncompressed and `FlateDecode`) for
/// `BT ... ET` text operators (`Tj`, `TJ`, `'`, `"`) and joins readable
/// strings.
fn extract_pdf_text(data: &[u8]) -> String {
    let mut out = String::new();
    let stream_tag = b"stream";
    let end_tag = b"endstream";

    let mut pos = 0usize;
    while pos < data.len() && out.len() < MAX_EXTRACTED_TEXT_BYTES {
        let Some(idx) = find(&data[pos..], stream_tag) else {
            break;
        };
        let mut start = pos + idx + stream_tag.len();
        // PDF spec: "stream" is followed by CRLF or LF (a lone CR is
        // tolerated).
        if start < data.len() && data[start] == b'\r' {
            start += 1;
        }
        if start < data.len() && data[start] == b'\n' {
            start += 1;
        } else {
            pos = pos + idx + stream_tag.len();
            continue;
        }

        let Some(end_rel) = find(&data[start..], end_tag) else {
            break;
        };
        let raw_stream = &data[start..start + end_rel];
        pos = start + end_rel + end_tag.len();

        // Look back up to 512 bytes for the stream dictionary to detect
        // FlateDecode.
        let dict_end = start.saturating_sub(stream_tag.len());
        let dict_start = start.saturating_sub(stream_tag.len() + 512);
        let dict = &data[dict_start..dict_end];
        let mut stream_bytes: Vec<u8> = raw_stream.to_vec();
        if contains(dict, b"/FlateDecode") {
            let mut dec = Vec::new();
            let mut zr = ZlibDecoder::new(raw_stream).take(MAX_PDF_STREAM_OUTPUT_BYTES);
            // A corrupt stream keeps whatever decoded before the error.
            let _ = zr.read_to_end(&mut dec);
            if !dec.is_empty() {
                stream_bytes = dec;
            }
        }

        if contains(&stream_bytes, b"BT")
            && (contains(&stream_bytes, b"Tj") || contains(&stream_bytes, b"TJ"))
        {
            extract_pdf_content_stream(&stream_bytes, &mut out);
        }
    }
    out
}

#[allow(clippy::collapsible_match)]
fn extract_pdf_content_stream(stream: &[u8], out: &mut String) {
    let n = stream.len();
    let mut in_bt = false;
    let mut i = 0usize;
    while i < n && out.len() < MAX_EXTRACTED_TEXT_BYTES {
        if !in_bt {
            if i + 2 <= n
                && stream[i] == b'B'
                && stream[i + 1] == b'T'
                && is_pdf_delim(stream, i as isize - 1)
                && is_pdf_delim(stream, (i + 2) as isize)
            {
                in_bt = true;
                i += 1;
            }
            i += 1;
            continue;
        }
        if i + 2 <= n
            && stream[i] == b'E'
            && stream[i + 1] == b'T'
            && is_pdf_delim(stream, i as isize - 1)
            && is_pdf_delim(stream, (i + 2) as isize)
        {
            in_bt = false;
            out.push('\n');
            i += 2;
            continue;
        }
        match stream[i] {
            b'(' => {
                let (txt, next) = read_pdf_literal_string(stream, i);
                if !txt.is_empty() {
                    append_readable(out, &txt);
                }
                i = next;
            }
            b'<' => {
                if i + 1 < n && stream[i + 1] == b'<' {
                    i += 2;
                    continue;
                }
                let (txt, next) = read_pdf_hex_string(stream, i);
                if !txt.is_empty() {
                    append_readable(out, &txt);
                }
                i = next;
            }
            b'T' => {
                if i + 1 < n && matches!(stream[i + 1], b'd' | b'D' | b'*' | b'L') {
                    out.push(' ');
                }
            }
            _ => {}
        }
        i += 1;
    }
}

fn is_pdf_delim(b: &[u8], idx: isize) -> bool {
    if idx < 0 || idx as usize >= b.len() {
        return true;
    }
    matches!(
        b[idx as usize],
        b' ' | b'\t'
            | b'\r'
            | b'\n'
            | 0x0c
            | 0
            | b'('
            | b')'
            | b'<'
            | b'>'
            | b'['
            | b']'
            | b'{'
            | b'}'
            | b'/'
            | b'%'
    )
}

/// Reads a `( ... )` literal string starting at `b[start]`; returns the text
/// and the index of its closing parenthesis.
fn read_pdf_literal_string(b: &[u8], start: usize) -> (String, usize) {
    let mut buf: Vec<u8> = Vec::new();
    let mut depth = 1;
    let mut i = start + 1;
    while i < b.len() && depth > 0 {
        let c = b[i];
        if c == b'\\' && i + 1 < b.len() {
            i += 1;
            match b[i] {
                b'n' => buf.push(b'\n'),
                b'r' => buf.push(b'\r'),
                b't' => buf.push(b'\t'),
                b'b' => buf.push(0x08),
                b'f' => buf.push(0x0c),
                b'(' | b')' | b'\\' => buf.push(b[i]),
                b'\r' => {
                    if i + 1 < b.len() && b[i + 1] == b'\n' {
                        i += 1;
                    }
                }
                b'\n' => {} // escaped line continuation
                d if (b'0'..=b'7').contains(&d) => {
                    let end = b.len().min(i + 3);
                    let digits = b[i..end]
                        .iter()
                        .take_while(|c| (b'0'..=b'7').contains(c))
                        .count();
                    let oct = std::str::from_utf8(&b[i..i + digits]).unwrap_or("");
                    if let Ok(v) = u8::from_str_radix(oct, 8) {
                        buf.push(v);
                    }
                    i += digits - 1;
                }
                other => buf.push(other),
            }
            i += 1;
            continue;
        }
        if c == b'(' {
            depth += 1;
            buf.push(c);
        } else if c == b')' {
            depth -= 1;
            if depth > 0 {
                buf.push(c);
            }
        } else {
            buf.push(c);
        }
        i += 1;
    }
    (
        String::from_utf8_lossy(&buf).into_owned(),
        i.saturating_sub(1),
    )
}

/// Reads a `< ... >` hex string starting at `b[start]`; returns the text and
/// the index of its closing `>`.
#[allow(clippy::chunks_exact_to_as_chunks)]
fn read_pdf_hex_string(b: &[u8], start: usize) -> (String, usize) {
    let Some(end) = b[start + 1..].iter().position(|&c| c == b'>') else {
        return (String::new(), start);
    };
    let raw = &b[start + 1..start + 1 + end];
    let mut hex_digits: Vec<u8> = raw.iter().copied().filter(u8::is_ascii_hexdigit).collect();
    if hex_digits.len() % 2 == 1 {
        hex_digits.push(b'0');
    }
    let out: Vec<u8> = hex_digits
        .chunks_exact(2)
        .filter_map(|p| {
            std::str::from_utf8(p)
                .ok()
                .and_then(|s| u8::from_str_radix(s, 16).ok())
        })
        .collect();
    // UTF-16BE BOM (0xFE 0xFF) used by many modern PDF generators.
    if out.len() >= 2 && out[0] == 0xFE && out[1] == 0xFF {
        let mut sb = String::new();
        let mut j = 2;
        while j + 1 < out.len() {
            let unit = (u32::from(out[j]) << 8) | u32::from(out[j + 1]);
            if let Some(r) = char::from_u32(unit)
                && (is_print(r) || r.is_whitespace())
            {
                sb.push(r);
            }
            j += 2;
        }
        return (sb, start + 1 + end);
    }
    (String::from_utf8_lossy(&out).into_owned(), start + 1 + end)
}

fn is_print(r: char) -> bool {
    r == ' ' || (!r.is_control() && !r.is_whitespace())
}

fn append_readable(out: &mut String, s: &str) {
    let mut wrote = false;
    for r in s.chars() {
        if out.len() >= MAX_EXTRACTED_TEXT_BYTES {
            return;
        }
        if matches!(r, '\n' | '\r' | '\t') || is_print(r) {
            out.push(r);
            wrote = true;
        }
    }
    if wrote && out.len() < MAX_EXTRACTED_TEXT_BYTES {
        out.push(' ');
    }
}

/// Collapses excessive whitespace (keeping line breaks) and caps the text at
/// 64 KiB.
fn clip_extracted(s: &str) -> String {
    let s = s.trim();
    if s.is_empty() {
        return String::new();
    }
    let normalized = s.replace("\r\n", "\n");
    let mut cleaned: Vec<String> = Vec::new();
    let mut total = 0usize;
    for line in normalized.split('\n') {
        let norm = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if norm.is_empty() {
            continue;
        }
        if total + norm.len() + 1 > MAX_EXTRACTED_TEXT_BYTES {
            let rem = MAX_EXTRACTED_TEXT_BYTES - total;
            if rem > 32 {
                let mut cut = rem.min(norm.len());
                while !norm.is_char_boundary(cut) {
                    cut -= 1;
                }
                cleaned.push(norm[..cut].to_owned());
            }
            break;
        }
        total += norm.len() + 1;
        cleaned.push(norm);
    }
    cleaned.join("\n")
}

#[cfg(test)]
pub(crate) mod tests {
    use std::io::Write;

    use flate2::Compression;
    use flate2::write::ZlibEncoder;

    use super::*;

    /// Port of `makeTestFlatePDF`.
    pub(crate) fn make_test_flate_pdf(text: &str) -> Vec<u8> {
        let content = format!("BT /F1 12 Tf 72 720 Td ({text}) Tj ET\n");
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(content.as_bytes()).expect("deflate");
        let compressed = enc.finish().expect("finish");
        let mut pdf = Vec::new();
        pdf.extend_from_slice(b"%PDF-1.4\n1 0 obj\n<< /Length ");
        pdf.extend_from_slice(compressed.len().to_string().as_bytes());
        pdf.extend_from_slice(b" /Filter /FlateDecode >>\nstream\n");
        pdf.extend_from_slice(&compressed);
        pdf.extend_from_slice(b"\nendstream\nendobj\n%%EOF\n");
        pdf
    }

    /// Port of `TestExtractLibraryTextPDFAndMarkup`.
    #[test]
    fn extract_library_text_pdf_and_markup() {
        let pdf = make_test_flate_pdf("Quantum propulsion orbital transfer protocol");
        let got = extract_library_text("application/pdf", "propulsion.pdf", &pdf);
        assert!(
            got.contains("Quantum propulsion orbital transfer protocol"),
            "PDF extraction failed, got {got:?}"
        );

        let html = extract_library_text(
            "text/html",
            "doc.html",
            b"<html><script>bad()</script><body><h1>Umbra Campaign</h1><p>Shadowfell lore</p></body></html>",
        );
        assert!(
            html.contains("Umbra Campaign") && !html.contains("bad()"),
            "{html:?}"
        );

        let md = extract_library_text(
            "text/markdown",
            "notes.md",
            b"# Checklist\nDeploy Postgres 17",
        );
        assert!(md.contains("Deploy Postgres 17"), "{md:?}");
    }

    #[test]
    fn extract_library_text_other_shapes() {
        assert_eq!(extract_library_text("", "x.bin", b""), "");
        // Binary with NUL is not text.
        assert_eq!(
            extract_library_text("application/octet-stream", "x.bin", &[1, 0, 2]),
            ""
        );
        // Uncompressed PDF with literal escapes, nesting and a hex string.
        let pdf = b"%PDF-1.4\nstream\nBT (Hello \\(w\\)orld \\101 (nested)) Tj <48 69> Tj ET\nendstream\n";
        let got = extract_library_text("", "a.pdf", pdf);
        assert!(got.contains("Hello (w)orld A (nested)"), "{got:?}");
        assert!(got.contains("Hi"), "{got:?}");
        // UTF-16BE hex string.
        let pdf16 = b"stream\nBT <FEFF00480069> Tj ET\nendstream\n";
        assert!(extract_library_text("application/pdf", "", pdf16).contains("Hi"));
        // Whitespace collapse across lines.
        assert_eq!(
            extract_library_text("text/plain", "", b"a   b\n\n\n  c  "),
            "a b\nc"
        );
        // Style blocks are dropped.
        let html = extract_library_text("", "x.svg", b"<STYLE>x{}</STYLE><text>kept</text>");
        assert!(html.contains("kept") && !html.contains("x{}"), "{html:?}");
    }
}
