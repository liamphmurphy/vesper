//! A hand-rolled `multipart/form-data` reader for the artifact upload routes,
//! ported from Go's `readForm` (`server/internal/httpapi/artifacts.go`) on top
//! of `mime/multipart`. axum's `multipart` feature is not enabled.

use std::collections::HashMap;

use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, StatusCode, header};
use vesper_core::error::AppError;
use vesper_knowledge::artifacts::{MAX_FILE_BYTES, MAX_MARKDOWN_BYTES};
use vesper_proto::error::ErrorCode;

use crate::error::ApiError;

/// Go's `maxFieldBytes`: a text field of this many bytes is refused.
const MAX_FIELD_BYTES: usize = MAX_MARKDOWN_BYTES + 1;

/// Room for the text fields and part headers around a maximum-size file.
const BODY_SLACK: usize = 8 << 20;

/// The one uploaded file of a form (a `file` part with a filename).
pub(crate) struct UploadedFile {
    pub name: String,
    pub content_type: String,
    pub bytes: Vec<u8>,
}

/// A parsed form: its text fields and the optional file.
#[derive(Default)]
pub(crate) struct Form {
    fields: HashMap<String, String>,
    pub file: Option<UploadedFile>,
}

impl Form {
    /// Go `form.str`: a trimmed text field, `""` when absent.
    pub fn str(&self, key: &str) -> String {
        self.fields
            .get(key)
            .map(|v| v.trim().to_owned())
            .unwrap_or_default()
    }

    /// Go `form.content`: the file, else the `body_md` field, else nothing.
    pub fn content(self) -> vesper_knowledge::artifacts::Content {
        if let Some(f) = self.file {
            let size = f.bytes.len() as i64;
            return vesper_knowledge::artifacts::Content {
                body_md: None,
                file: Some(vesper_knowledge::artifacts::File {
                    name: f.name,
                    content_type: f.content_type,
                    size,
                    body: Box::new(std::io::Cursor::new(f.bytes)),
                }),
            };
        }
        match self.fields.get("body_md") {
            Some(b) => vesper_knowledge::artifacts::Content::markdown(b.clone()),
            None => Default::default(),
        }
    }
}

fn invalid(field: &str, msg: &str) -> ApiError {
    ApiError::from(AppError::invalid(field, msg))
}

fn malformed() -> ApiError {
    invalid("body", "malformed multipart form")
}

/// Go's strict handler runs `r.MultipartReader()` first; its errors are a 400
/// `invalid` with no field.
fn bad_request(msg: &str) -> ApiError {
    ApiError::new(
        StatusCode::BAD_REQUEST,
        ErrorCode::Invalid,
        format!("can't decode multipart body: {msg}"),
    )
}

/// Go `mime.ParseMediaType` over a header value: the lowercased media type
/// and its parameters (names lowercased, quoted strings unescaped).
fn parse_media_type(v: &str) -> (String, HashMap<String, String>) {
    let end = v.find(';').unwrap_or(v.len());
    let media = v[..end].trim().to_ascii_lowercase();
    let mut params = HashMap::new();
    let mut rest = v.get(end + 1..).unwrap_or("").trim_start();
    while !rest.is_empty() {
        let Some(eq) = rest.find('=') else { break };
        let key = rest[..eq].trim().to_ascii_lowercase();
        let after = rest[eq + 1..].trim_start();
        let (val, tail) = if let Some(q) = after.strip_prefix('"') {
            let mut out = String::new();
            let mut it = q.char_indices();
            let mut consumed = q.len();
            while let Some((i, c)) = it.next() {
                match c {
                    '\\' => {
                        if let Some((_, n)) = it.next() {
                            out.push(n);
                        }
                    }
                    '"' => {
                        consumed = i + 1;
                        break;
                    }
                    _ => out.push(c),
                }
            }
            (out, &q[consumed..])
        } else {
            let e = after.find(';').unwrap_or(after.len());
            (after[..e].trim().to_owned(), &after[e..])
        };
        if !key.is_empty() {
            params.entry(key).or_insert(val);
        }
        rest = tail.trim_start().trim_start_matches(';').trim_start();
    }
    (media, params)
}

fn boundary_of(headers: &HeaderMap) -> Result<String, ApiError> {
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let (media, params) = parse_media_type(ct);
    if media != "multipart/form-data" {
        return Err(bad_request(
            "request Content-Type isn't multipart/form-data",
        ));
    }
    match params.get("boundary") {
        Some(b) if !b.is_empty() => Ok(b.clone()),
        _ => Err(bad_request("no multipart boundary param in Content-Type")),
    }
}

fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || from > hay.len() || needle.len() > hay.len() - from {
        return None;
    }
    hay[from..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|i| i + from)
}

/// What follows a delimiter at `at` (just past `--boundary`): the end of the
/// form (`--`), a line end (the next part starts after it), or neither (the
/// delimiter text was only part of a body).
enum After {
    Last,
    Part(usize),
    No,
}

fn after_delim(raw: &[u8], at: usize) -> After {
    if raw[at..].starts_with(b"--") {
        return After::Last;
    }
    let mut i = at;
    while i < raw.len() && (raw[i] == b' ' || raw[i] == b'\t') {
        i += 1;
    }
    if raw[i..].starts_with(b"\r\n") {
        After::Part(i + 2)
    } else if raw[i..].starts_with(b"\n") {
        After::Part(i + 1)
    } else {
        After::No
    }
}

/// Go `Part.FileName` (the base of the `filename` parameter).
fn base_name(name: &str) -> String {
    if name.is_empty() {
        return String::new();
    }
    let t = name.trim_end_matches('/');
    if t.is_empty() {
        return "/".to_owned();
    }
    t.rsplit('/').next().unwrap_or(t).to_owned()
}

/// Go `form.sniff`: the part's type unless it is absent or octet-stream, then
/// the extension's, then the bytes'.
fn sniff(part_type: Option<&str>, filename: &str, head: &[u8]) -> String {
    if let Some(ct) = part_type
        && !ct.is_empty()
        && ct != "application/octet-stream"
    {
        return ct.to_owned();
    }
    let ext = filename
        .rfind('.')
        .map(|i| filename[i..].to_lowercase())
        .unwrap_or_default();
    let ct = vesper_runner::runs::files::type_by_extension(&ext);
    if !ct.is_empty() {
        return ct;
    }
    vesper_runner::runs::files::detect_content_type(&head[..head.len().min(512)]).to_owned()
}

/// Go `readForm`: text fields (each under 2 MiB + 1) and at most one `file`
/// part (25 MiB).
pub(crate) async fn read_form(headers: &HeaderMap, body: Body) -> Result<Form, ApiError> {
    let boundary = boundary_of(headers)?;
    let raw = to_bytes(body, MAX_FILE_BYTES as usize + BODY_SLACK)
        .await
        .map_err(|_| invalid("file", "files are limited to 25 MB"))?;
    parse(&raw, &boundary)
}

fn parse(raw: &[u8], boundary: &str) -> Result<Form, ApiError> {
    let delim = format!("--{boundary}").into_bytes();
    let nl_delim = [b"\n".as_slice(), &delim].concat();
    let mut form = Form::default();

    // The first delimiter starts the body or a line (anything before is a preamble).
    let mut at = if raw.starts_with(&delim) {
        Some(delim.len())
    } else {
        None
    };
    let mut search = 0;
    while at.is_none() {
        let Some(i) = find(raw, &nl_delim, search) else {
            return Err(malformed());
        };
        let end = i + nl_delim.len();
        if !matches!(after_delim(raw, end), After::No) {
            at = Some(end);
        }
        search = i + 1;
    }
    let mut at = at.unwrap_or(0);

    loop {
        let start = match after_delim(raw, at) {
            After::Last => return Ok(form),
            After::Part(s) => s,
            After::No => return Err(malformed()),
        };
        // Part headers end at a blank line.
        let (hdr_end, data_start) = if raw[start..].starts_with(b"\r\n") {
            (start, start + 2)
        } else if raw[start..].starts_with(b"\n") {
            (start, start + 1)
        } else if let Some(i) = find(raw, b"\r\n\r\n", start) {
            (i, i + 4)
        } else if let Some(i) = find(raw, b"\n\n", start) {
            (i, i + 2)
        } else {
            return Err(malformed());
        };
        let hdr_text = String::from_utf8_lossy(&raw[start..hdr_end]).into_owned();
        let mut disposition = None;
        let mut part_type = None;
        for line in hdr_text.lines() {
            if let Some((k, v)) = line.split_once(':') {
                let k = k.trim();
                if k.eq_ignore_ascii_case("content-disposition") && disposition.is_none() {
                    disposition = Some(v.trim().to_owned());
                } else if k.eq_ignore_ascii_case("content-type") && part_type.is_none() {
                    part_type = Some(v.trim().to_owned());
                }
            }
        }
        let (name, filename) = match disposition.as_deref().map(parse_media_type) {
            Some((m, p)) if m == "form-data" => (
                p.get("name").cloned().unwrap_or_default(),
                base_name(p.get("filename").map_or("", String::as_str)),
            ),
            _ => (String::new(), String::new()),
        };

        // The body runs to the next delimiter line.
        // (An empty body is directly followed by the delimiter, so the line
        // break that ends the headers can open it.)
        let mut s = data_start - 1;
        let (body_end, next_at) = loop {
            let Some(i) = find(raw, &nl_delim, s) else {
                return Err(malformed());
            };
            let end = i + nl_delim.len();
            if !matches!(after_delim(raw, end), After::No) {
                let be = if i > data_start && raw[i - 1] == b'\r' {
                    i - 1
                } else {
                    i
                };
                break (be, end);
            }
            s = i + 1;
        };
        let data = &raw[data_start..body_end.max(data_start)];

        if name == "file" && !filename.is_empty() {
            if form.file.is_some() {
                return Err(invalid("file", "send one file per request"));
            }
            if data.len() as i64 > MAX_FILE_BYTES {
                return Err(invalid("file", "files are limited to 25 MB"));
            }
            form.file = Some(UploadedFile {
                content_type: sniff(part_type.as_deref(), &filename, data),
                name: filename,
                bytes: data.to_vec(),
            });
        } else {
            if data.len() >= MAX_FIELD_BYTES {
                return Err(invalid(&name, "is too large"));
            }
            form.fields
                .insert(name, String::from_utf8_lossy(data).into_owned());
        }
        at = next_at;
    }
}
