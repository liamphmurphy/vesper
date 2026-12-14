//! Library rules: tabs, hrefs, upload validation, reference image badges/choices,
//! tile captions, bulk delete batching, embed refs & URL parsing, byte/clock/audio formatting,
//! Links queue filtering & summary cleaning, and Artifact helpers.

use std::collections::HashSet;

use regex::Regex;

pub const UPLOAD_MAX_BYTES: i64 = 25 * 1024 * 1024;
pub const BULK_DELETE_LIMIT: usize = 500;
pub const SPEEDS: [f64; 5] = [0.75, 1.0, 1.25, 1.5, 2.0];

const UPLOAD_IMAGE_TYPES: [&str; 4] = ["image/png", "image/jpeg", "image/gif", "image/webp"];
const DENIED_EXTENSIONS: [&str; 19] = [
    ".exe", ".dll", ".msi", ".scr", ".com", ".pif", ".bat", ".cmd", ".vbs", ".lnk", ".app", ".apk",
    ".ipa", ".dmg", ".iso", ".img", ".vhd", ".vhdx", ".jar",
];
const PICTURE_EXTENSIONS: [&str; 5] = [".png", ".jpg", ".jpeg", ".gif", ".webp"];

pub fn source_href(source: &str) -> &'static str {
    if source == "yours" {
        "/library"
    } else {
        "/library?source=projects"
    }
}

fn percent_encode_query_value(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => {
                out.push_str(&format!("%{b:02X}"));
            }
        }
    }
    out
}

pub fn project_docs_href(
    doc_type: Option<&str>,
    q: Option<&str>,
    project: Option<&str>,
    id: Option<&str>,
) -> String {
    let mut pairs: Vec<(&str, String)> = vec![("source", "projects".to_string())];
    if let Some(t) = doc_type.filter(|s| !s.is_empty() && *s != "all") {
        pairs.push(("type", percent_encode_query_value(t)));
    }
    if let Some(qv) = q.filter(|s| !s.is_empty()) {
        pairs.push(("q", percent_encode_query_value(qv)));
    }
    if let Some(p) = project.filter(|s| !s.is_empty()) {
        pairs.push(("project", percent_encode_query_value(p)));
    }
    if let Some(i) = id.filter(|s| !s.is_empty()) {
        pairs.push(("id", percent_encode_query_value(i)));
    }
    let query = pairs
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&");
    format!("/library?{query}")
}

pub fn check_upload(name: &str, mime_type: &str, size: i64) -> Option<String> {
    let lower = name.to_lowercase();
    if DENIED_EXTENSIONS.iter().any(|ext| lower.ends_with(ext)) {
        return Some(format!(
            "{name} isn\u{2019}t kept: executables and disk images aren\u{2019}t allowed."
        ));
    }
    if PICTURE_EXTENSIONS.iter().any(|ext| lower.ends_with(ext))
        && !UPLOAD_IMAGE_TYPES.contains(&mime_type)
    {
        return Some(format!(
            "{name} isn\u{2019}t a PNG, JPEG, GIF or WebP image."
        ));
    }
    if size <= 0 {
        return Some(format!("{name} is empty."));
    }
    if size > UPLOAD_MAX_BYTES {
        return Some(format!("{name} is over 25 MB."));
    }
    None
}

pub fn reference_badge(
    reference: Option<&str>,
    persona_id: Option<&str>,
    persona_name: Option<&str>,
) -> Option<String> {
    match reference {
        Some("self") => Some("You".to_string()),
        Some("persona") if persona_id.is_some() => {
            Some(persona_name.unwrap_or("Persona").to_string())
        }
        _ => None,
    }
}

pub fn reference_caption(
    reference: Option<&str>,
    persona_id: Option<&str>,
    persona_name: Option<&str>,
) -> Option<String> {
    let who = reference_badge(reference, persona_id, persona_name)?;
    if who == "You" {
        Some("Your reference".to_string())
    } else {
        Some(format!("{who}'s reference"))
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct KlLibraryPersonaPair {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KlLibraryReferenceChoice {
    pub key: String,
    pub label: String,
    pub role: String,
    pub persona_id: Option<String>,
}

pub fn reference_choices(
    reference: Option<&str>,
    reference_persona_id: Option<&str>,
    personas: &[KlLibraryPersonaPair],
) -> Vec<KlLibraryReferenceChoice> {
    let mut out = Vec::new();
    if reference != Some("self") {
        out.push(KlLibraryReferenceChoice {
            key: "self".to_string(),
            label: "Use as my reference".to_string(),
            role: "self".to_string(),
            persona_id: None,
        });
    }
    for p in personas {
        if reference == Some("persona") && reference_persona_id == Some(p.id.as_str()) {
            continue;
        }
        out.push(KlLibraryReferenceChoice {
            key: format!("persona:{}", p.id),
            label: format!("Use as {}'s reference", p.name),
            role: "persona".to_string(),
            persona_id: Some(p.id.clone()),
        });
    }
    out
}

pub fn noun(kind: &str) -> &'static str {
    match kind {
        "diagram" => "diagram",
        "video" => "video",
        "audio" => "audio file",
        "file" => "file",
        "export" => "export",
        "document" => "document",
        "link" => "link",
        _ => "image",
    }
}

pub fn remove_explanation(source: Option<&str>) -> Option<&'static str> {
    if source == Some("upload") {
        None
    } else {
        Some("It stays in its chat while that chat exists.")
    }
}

pub fn bulk_delete_batches(ids: &[String], max_batch_size: usize) -> Vec<Vec<String>> {
    let limit = max_batch_size.max(1);
    let mut seen: HashSet<&str> = HashSet::new();
    let unique: Vec<String> = ids
        .iter()
        .filter(|id| !id.is_empty() && seen.insert(id.as_str()))
        .cloned()
        .collect();
    if unique.is_empty() {
        return Vec::new();
    }
    unique.chunks(limit).map(|c| c.to_vec()).collect()
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct KlLibraryRemoveItem {
    pub kind: String,
    pub source: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KlLibraryConfirmation {
    pub title: String,
    pub body: Option<String>,
}

pub fn remove_confirmation(items: &[KlLibraryRemoveItem]) -> Option<KlLibraryConfirmation> {
    let first = items.first()?;
    if items.len() == 1 {
        return Some(KlLibraryConfirmation {
            title: format!("Remove this {} from your Library?", noun(&first.kind)),
            body: remove_explanation(first.source.as_deref()).map(String::from),
        });
    }
    let has_chat_item = items
        .iter()
        .any(|it| it.source.as_deref() != Some("upload"));
    Some(KlLibraryConfirmation {
        title: format!("Remove {} items from your Library?", items.len()),
        body: if has_chat_item {
            Some("Items from chats stay in their chats while those chats exist.".to_string())
        } else {
            None
        },
    })
}

pub fn delete_moments_confirmation(count: i64) -> Option<KlLibraryConfirmation> {
    if count <= 0 {
        return None;
    }
    if count == 1 {
        return Some(KlLibraryConfirmation {
            title: "Delete this moment?".to_string(),
            body: Some("Its persona will no longer remember it.".to_string()),
        });
    }
    Some(KlLibraryConfirmation {
        title: format!("Delete {count} moments?"),
        body: Some("Their personas will no longer remember them.".to_string()),
    })
}

pub fn type_badge(filename: &str) -> String {
    let ext = if filename.contains('.') {
        filename.rsplit('.').next().unwrap_or("")
    } else {
        ""
    };
    let chosen = if ext.is_empty() { "FILE" } else { ext };
    chosen.chars().take(4).collect::<String>().to_uppercase()
}

pub fn format_bytes(n: i64) -> String {
    if n < 1024 {
        return format!("{n} B");
    }
    if n < 1024 * 1024 {
        return format!("{} KB", ((n as f64) / 1024.0).round() as i64);
    }
    format!("{:.1} MB", (n as f64) / 1024.0 / 1024.0)
}

pub fn file_meta(detail: Option<&str>, size_bytes: i64) -> String {
    let bytes = format_bytes(size_bytes);
    match detail.filter(|d| !d.is_empty()) {
        Some(d) => format!("{d} · {bytes}"),
        None => bytes,
    }
}

pub fn empty_text(kind: &str) -> &'static str {
    match kind {
        "document" => "Workflows with an Add to library step save their results here.",
        "video" => {
            "When a persona that can code renders a video in a chat, it\u{2019}s added here once it\u{2019}s finished."
        }
        "file" => {
            "No files yet. When a persona that can code hands you a file (a script, a zip, a spreadsheet), it\u{2019}s kept here. You can also upload one."
        }
        "export" => {
            "No exports yet. Export a deck, design or document and choose Save to Library to keep the copy here."
        }
        "audio" => {
            "When a persona that can code renders audio in a chat, it\u{2019}s added here once it\u{2019}s finished. You can also upload an MP3, WAV, OGG or M4A file, like a voice memo."
        }
        "diagram" => {
            "When a persona draws an SVG diagram in a chat, choose Save to Library on it to keep it here."
        }
        _ => {
            "When a persona that can generate images makes one in a chat, it\u{2019}s added here. You can also upload your own, like a photo of yourself to use as your reference."
        }
    }
}

pub fn export_app(kind: &str) -> (&'static str, &'static str) {
    match kind {
        "slides" => ("Slides", "/apps/slides"),
        "designs" => ("Designs", "/apps/designs"),
        _ => ("Docs", "/apps/docs"),
    }
}

pub fn export_source_note(status: &str) -> &'static str {
    match status {
        "changed" => "edited since",
        "deleted" => "source deleted",
        _ => "up to date",
    }
}

pub fn is_pdf(content_type: Option<&str>) -> bool {
    content_type
        .unwrap_or("")
        .split(';')
        .next()
        .map(|s| s.trim().to_lowercase())
        .as_deref()
        == Some("application/pdf")
}

pub fn is_knowledge_embeddable(kind: &str, content_type: Option<&str>) -> bool {
    match kind {
        "image" | "video" => true,
        "file" | "export" | "document" => is_pdf(content_type),
        _ => false,
    }
}

pub fn sanitized_embed_label(raw: &str) -> String {
    let replaced: String = raw
        .chars()
        .map(|c| {
            if matches!(c, '[' | ']' | '#' | '|' | '^' | '`' | '/' | '\r' | '\n') {
                ' '
            } else {
                c
            }
        })
        .collect();
    replaced.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn embed_ref(id: &str, title: Option<&str>, filename: Option<&str>) -> String {
    let candidate = title
        .filter(|t| !t.trim().is_empty())
        .or(filename)
        .unwrap_or("");
    let clean = sanitized_embed_label(candidate);
    if clean.is_empty() {
        format!("library:{id}")
    } else {
        format!("library:{id}/{clean}")
    }
}

pub fn embed_markdown(id: &str, title: Option<&str>, filename: Option<&str>) -> String {
    format!("![[{}]]", embed_ref(id, title, filename))
}

fn is_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 36 {
        return false;
    }
    for (i, &c) in b.iter().enumerate() {
        if matches!(i, 8 | 13 | 18 | 23) {
            if c != b'-' {
                return false;
            }
        } else if !c.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

pub fn library_item_id_from_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    let without_frag = trimmed.split('#').next().unwrap_or(trimmed);
    let (before_query, query_opt) = match without_frag.split_once('?') {
        Some((l, r)) => (l, Some(r)),
        None => (without_frag, None),
    };
    let path = if let Some((scheme, rest)) = before_query.split_once("://") {
        let low = scheme.to_lowercase();
        if !matches!(low.as_str(), "http" | "https" | "vesper") {
            return None;
        }
        match rest.find('/') {
            Some(idx) => &rest[idx..],
            None => "",
        }
    } else if before_query.contains(':') && !before_query.starts_with('/') {
        return None;
    } else {
        before_query
    };

    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if segments.len() >= 4
        && segments[0] == "api"
        && segments[1] == "v1"
        && segments[2] == "library"
        && (segments.len() == 4 || (segments.len() == 5 && segments[4] == "content"))
        && is_uuid(segments[3])
    {
        return Some(segments[3].to_string());
    }
    if segments == ["library"]
        && let Some(q) = query_opt
    {
        for pair in q.split('&') {
            if let Some((k, v)) = pair.split_once('=')
                && k == "item"
                && is_uuid(v)
            {
                return Some(v.to_string());
            }
        }
    }
    None
}

pub fn content_path(id: &str, download: bool) -> String {
    if download {
        format!("/api/v1/library/{id}/content?download=true")
    } else {
        format!("/api/v1/library/{id}/content")
    }
}

pub fn poster_path(id: &str) -> String {
    format!("/api/v1/library/{id}/poster")
}

pub fn clock(ms: i64) -> String {
    let s = (ms / 1000).max(0);
    let h = s / 3600;
    let m = (s % 3600) / 60;
    let secs = s % 60;
    if h > 0 {
        format!("{h}:{m:02}:{secs:02}")
    } else {
        format!("{m}:{secs:02}")
    }
}

pub fn audio_format(content_type: &str, filename: &str) -> String {
    if filename.contains('.')
        && let Some(ext) = filename.rsplit('.').next()
    {
        let up = ext.to_uppercase();
        if up.chars().count() <= 4 {
            return up;
        }
    }
    content_type
        .strip_prefix("audio/")
        .unwrap_or(content_type)
        .to_uppercase()
}

pub fn wave_bars(peaks: Option<&[i64]>, count: usize) -> Vec<f64> {
    let Some(peaks) = peaks.filter(|p| !p.is_empty()) else {
        return vec![0.08; count];
    };
    if count == 0 {
        return Vec::new();
    }
    (0..count)
        .map(|i| {
            let from = i * peaks.len() / count;
            let to = (from + 1)
                .max((i + 1) * peaks.len() / count)
                .min(peaks.len());
            let top = peaks[from..to].iter().copied().max().unwrap_or(0);
            ((top as f64) / 255.0).max(0.08)
        })
        .collect()
}

pub fn next_speed(rate: f64) -> f64 {
    let idx = SPEEDS
        .iter()
        .position(|&s| (s - rate).abs() < 1e-9)
        .map(|i| (i + 1) % SPEEDS.len())
        .unwrap_or(0);
    SPEEDS[idx]
}

pub fn summary_text(markdown: &str) -> String {
    let mut lines: Vec<&str> = markdown.split('\n').collect();
    let heading_re = Regex::new(
        r"(?i)^\s*(?:#{1,6}\s+)?[*_]*(?:web\s+)?(?:sources?|references?|links?|urls?)(?:\s+(?:i\s+)?(?:used|consulted))?[*_]*\s*:?\s*[*_]*\s*$",
    )
    .unwrap();
    let hr_re = Regex::new(r"^\s*(?:-{3,}|\*{3,}|_{3,})\s*$").unwrap();

    if let Some(start) = lines.iter().rposition(|l| heading_re.is_match(l)) {
        let rest: Vec<&str> = lines[start + 1..]
            .iter()
            .copied()
            .filter(|l| !l.trim().is_empty())
            .collect();
        let body = lines[..start].join("\n");
        if !rest.is_empty()
            && rest
                .iter()
                .all(|l| l.contains("http://") || l.contains("https://") || l.contains("[["))
            && !body.trim().is_empty()
        {
            lines.truncate(start);
            while let Some(&last) = lines.last() {
                if last.trim().is_empty() || hr_re.is_match(last) {
                    lines.pop();
                } else {
                    break;
                }
            }
        }
    }

    let joined = lines.join("\n");
    // Strip ` ?[\d{1,2}]` when NOT followed by `(` or `:`
    let cite_re = fancy_regex::Regex::new(r" ?\[\d{1,2}\](?![(:])").unwrap();
    cite_re.replace_all(&joined, "").trim().to_string()
}

pub fn host(url: &str) -> String {
    let Some((_, rest)) = url.split_once("://") else {
        return url.to_string();
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let h = host_port.split(':').next().unwrap_or(host_port);
    if h.is_empty() {
        return url.to_string();
    }
    h.strip_prefix("www.").unwrap_or(h).to_string()
}

pub fn artifact_title(title: &str, display_id: Option<&str>) -> String {
    match display_id.filter(|d| !d.is_empty()) {
        Some(d) => format!("{d} · {title}"),
        None => title.to_string(),
    }
}

pub fn file_kind(content_type: &str, filename: Option<&str>) -> String {
    if let Some(fname) = filename
        && fname.contains('.')
        && let Some(ext) = fname.rsplit('.').next()
        && !ext.is_empty()
    {
        return ext.to_uppercase();
    }
    let subtype = content_type.split('/').nth(1).unwrap_or("file");
    subtype
        .split(['+', ';'])
        .next()
        .unwrap_or("file")
        .to_uppercase()
}

#[allow(clippy::too_many_arguments)]
pub fn artifact_meta(
    content_kind: &str,
    content_type: &str,
    filename: Option<&str>,
    size_bytes: i64,
    sections: i64,
    artifact_type: &str,
    author_type: &str,
    version_label: Option<&str>,
) -> String {
    let what = if content_kind == "file" {
        format!(
            "{} · {}",
            file_kind(content_type, filename),
            format_bytes(size_bytes)
        )
    } else {
        format!(
            "{sections} {}",
            if sections == 1 { "section" } else { "sections" }
        )
    };
    let version = if artifact_type == "report" && author_type == "agent" {
        Some("Generated")
    } else {
        version_label.filter(|v| !v.is_empty())
    };
    match version {
        Some(v) => format!("{v} · {what}"),
        None => what,
    }
}

pub fn guess_type(name: &str, mime: &str) -> &'static str {
    let n = name.to_lowercase();
    let prd_re = Regex::new(r"\bprd\b|requirements").unwrap();
    let adr_re = Regex::new(r"\badr\b|decision").unwrap();
    let rep_re = Regex::new(r"report|summary|analysis").unwrap();
    let des_re = Regex::new(r"\.(fig|sketch|pdf)$").unwrap();
    if prd_re.is_match(&n) {
        return "prd";
    }
    if adr_re.is_match(&n) {
        return "adr";
    }
    if rep_re.is_match(&n) {
        return "report";
    }
    if mime.starts_with("image/") || des_re.is_match(&n) {
        return "design";
    }
    "spec"
}

pub fn is_svg_file(name: &str, mime: &str) -> bool {
    mime == "image/svg+xml" || name.to_lowercase().ends_with(".svg")
}

fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub fn blank_wireframe(title: &str) -> String {
    let trimmed = title.trim();
    let t = escape_xml(if trimmed.is_empty() {
        "Untitled mockup"
    } else {
        trimmed
    });
    let bar = |x: i32, y: i32, w: i32| {
        format!(
            "    <rect x=\"{x}\" y=\"{y}\" width=\"{w}\" height=\"12\" rx=\"6\" fill=\"#D9DCE3\"/>"
        )
    };
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"1280\" height=\"800\" viewBox=\"0 0 1280 800\" font-family=\"Inter, Helvetica, Arial, sans-serif\">\n  <rect width=\"1280\" height=\"800\" fill=\"#F6F7F9\"/>\n  <!-- Header -->\n  <rect width=\"1280\" height=\"64\" fill=\"#FFFFFF\"/>\n  <line x1=\"0\" y1=\"64\" x2=\"1280\" y2=\"64\" stroke=\"#D9DCE3\"/>\n  <text x=\"24\" y=\"40\" font-size=\"20\" font-weight=\"600\" fill=\"#1F2430\">{t}</text>\n  <rect x=\"1124\" y=\"18\" width=\"132\" height=\"28\" rx=\"6\" fill=\"#4547C9\"/>\n  <!-- Sidebar -->\n  <rect y=\"65\" width=\"240\" height=\"735\" fill=\"#FFFFFF\"/>\n  <line x1=\"240\" y1=\"65\" x2=\"240\" y2=\"800\" stroke=\"#D9DCE3\"/>\n  <g>\n{}\n{}\n{}\n{}\n  </g>\n  <!-- Content -->\n  <rect x=\"272\" y=\"96\" width=\"420\" height=\"28\" rx=\"6\" fill=\"#C5C9D3\"/>\n  <rect x=\"272\" y=\"156\" width=\"480\" height=\"180\" rx=\"12\" fill=\"#FFFFFF\" stroke=\"#D9DCE3\"/>\n  <rect x=\"776\" y=\"156\" width=\"480\" height=\"180\" rx=\"12\" fill=\"#FFFFFF\" stroke=\"#D9DCE3\"/>\n  <rect x=\"272\" y=\"360\" width=\"984\" height=\"400\" rx=\"12\" fill=\"#FFFFFF\" stroke=\"#D9DCE3\"/>\n  <g>\n{}\n{}\n{}\n  </g>\n</svg>\n",
        bar(24, 96, 140),
        bar(24, 132, 110),
        bar(24, 168, 150),
        bar(24, 204, 100),
        bar(296, 392, 360),
        bar(296, 432, 520),
        bar(296, 472, 440),
    )
}

// MARK: - UniFFI Exports

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct KlLibraryExportApp {
    pub label: String,
    pub href: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct KlLibraryArtifactMetaInput {
    pub content_kind: String,
    pub content_type: String,
    pub filename: Option<String>,
    pub size_bytes: i64,
    pub sections: i64,
    pub artifact_type: String,
    pub author_type: String,
    pub version_label: Option<String>,
}

#[uniffi::export]
pub fn kl_library_source_href(source: String) -> String {
    source_href(&source).to_string()
}

#[uniffi::export]
pub fn kl_library_project_docs_href(
    doc_type: Option<String>,
    q: Option<String>,
    project: Option<String>,
    id: Option<String>,
) -> String {
    project_docs_href(
        doc_type.as_deref(),
        q.as_deref(),
        project.as_deref(),
        id.as_deref(),
    )
}

#[uniffi::export]
pub fn kl_library_check_upload(name: String, mime_type: String, size: i64) -> Option<String> {
    check_upload(&name, &mime_type, size)
}

#[uniffi::export]
pub fn kl_library_reference_badge(
    reference: Option<String>,
    persona_id: Option<String>,
    persona_name: Option<String>,
) -> Option<String> {
    reference_badge(
        reference.as_deref(),
        persona_id.as_deref(),
        persona_name.as_deref(),
    )
}

#[uniffi::export]
pub fn kl_library_reference_caption(
    reference: Option<String>,
    persona_id: Option<String>,
    persona_name: Option<String>,
) -> Option<String> {
    reference_caption(
        reference.as_deref(),
        persona_id.as_deref(),
        persona_name.as_deref(),
    )
}

#[uniffi::export]
pub fn kl_library_reference_choices(
    reference: Option<String>,
    persona_id: Option<String>,
    personas: Vec<KlLibraryPersonaPair>,
) -> Vec<KlLibraryReferenceChoice> {
    reference_choices(reference.as_deref(), persona_id.as_deref(), &personas)
}

#[uniffi::export]
pub fn kl_library_noun(kind: String) -> String {
    noun(&kind).to_string()
}

#[uniffi::export]
pub fn kl_library_remove_explanation(source: Option<String>) -> Option<String> {
    remove_explanation(source.as_deref()).map(String::from)
}

#[uniffi::export]
pub fn kl_library_bulk_delete_batches(ids: Vec<String>, max_batch_size: u32) -> Vec<Vec<String>> {
    bulk_delete_batches(&ids, max_batch_size as usize)
}

#[uniffi::export]
pub fn kl_library_remove_confirmation(
    items: Vec<KlLibraryRemoveItem>,
) -> Option<KlLibraryConfirmation> {
    remove_confirmation(&items)
}

#[uniffi::export]
pub fn kl_library_delete_moments_confirmation(count: i64) -> Option<KlLibraryConfirmation> {
    delete_moments_confirmation(count)
}

#[uniffi::export]
pub fn kl_library_type_badge(filename: String) -> String {
    type_badge(&filename)
}

#[uniffi::export]
pub fn kl_library_file_meta(detail: Option<String>, size_bytes: i64) -> String {
    file_meta(detail.as_deref(), size_bytes)
}

#[uniffi::export]
pub fn kl_library_empty_text(kind: String) -> String {
    empty_text(&kind).to_string()
}

#[uniffi::export]
pub fn kl_library_export_app(kind: String) -> KlLibraryExportApp {
    let (label, href) = export_app(&kind);
    KlLibraryExportApp {
        label: label.to_string(),
        href: href.to_string(),
    }
}

#[uniffi::export]
pub fn kl_library_export_source_note(status: String) -> String {
    export_source_note(&status).to_string()
}

#[uniffi::export]
pub fn kl_library_is_pdf(content_type: Option<String>) -> bool {
    is_pdf(content_type.as_deref())
}

#[uniffi::export]
pub fn kl_library_is_knowledge_embeddable(kind: String, content_type: Option<String>) -> bool {
    is_knowledge_embeddable(&kind, content_type.as_deref())
}

#[uniffi::export]
pub fn kl_library_sanitized_embed_label(raw: String) -> String {
    sanitized_embed_label(&raw)
}

#[uniffi::export(default(title = None, filename = None))]
pub fn kl_library_embed_ref(id: String, title: Option<String>, filename: Option<String>) -> String {
    embed_ref(&id, title.as_deref(), filename.as_deref())
}

#[uniffi::export(default(title = None, filename = None))]
pub fn kl_library_embed_markdown(
    id: String,
    title: Option<String>,
    filename: Option<String>,
) -> String {
    embed_markdown(&id, title.as_deref(), filename.as_deref())
}

#[uniffi::export]
pub fn kl_library_item_id_from_url(raw: String) -> Option<String> {
    library_item_id_from_url(&raw)
}

#[uniffi::export(default(download = false))]
pub fn kl_library_content_path(id: String, download: bool) -> String {
    content_path(&id, download)
}

#[uniffi::export]
pub fn kl_library_poster_path(id: String) -> String {
    poster_path(&id)
}

#[uniffi::export]
pub fn kl_library_format_bytes(n: i64) -> String {
    format_bytes(n)
}

#[uniffi::export]
pub fn kl_library_clock(ms: i64) -> String {
    clock(ms)
}

#[uniffi::export]
pub fn kl_library_audio_format(content_type: String, filename: String) -> String {
    audio_format(&content_type, &filename)
}

#[uniffi::export]
pub fn kl_library_wave_bars(peaks: Option<Vec<i64>>, count: u32) -> Vec<f64> {
    wave_bars(peaks.as_deref(), count as usize)
}

#[uniffi::export]
pub fn kl_library_next_speed(rate: f64) -> f64 {
    next_speed(rate)
}

#[uniffi::export]
pub fn kl_library_summary_text(markdown: String) -> String {
    summary_text(&markdown)
}

#[uniffi::export]
pub fn kl_library_host(url: String) -> String {
    host(&url)
}

#[uniffi::export]
pub fn kl_library_artifact_title(title: String, display_id: Option<String>) -> String {
    artifact_title(&title, display_id.as_deref())
}

#[uniffi::export]
pub fn kl_library_file_kind(content_type: String, filename: Option<String>) -> String {
    file_kind(&content_type, filename.as_deref())
}

#[uniffi::export]
pub fn kl_library_artifact_meta(input: KlLibraryArtifactMetaInput) -> String {
    artifact_meta(
        &input.content_kind,
        &input.content_type,
        input.filename.as_deref(),
        input.size_bytes,
        input.sections,
        &input.artifact_type,
        &input.author_type,
        input.version_label.as_deref(),
    )
}

#[uniffi::export]
pub fn kl_library_guess_type(name: String, mime: String) -> String {
    guess_type(&name, &mime).to_string()
}

#[uniffi::export]
pub fn kl_library_is_svg_file(name: String, mime: String) -> bool {
    is_svg_file(&name, &mime)
}

#[uniffi::export]
pub fn kl_library_blank_wireframe(title: String) -> String {
    blank_wireframe(&title)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_validation_and_formatting() {
        assert_eq!(check_upload("me.jpg", "image/jpeg", 1000), None);
        assert!(
            check_upload("setup.exe", "", 10)
                .unwrap()
                .contains("executables and disk images")
        );
        assert!(
            check_upload("me.png", "image/bmp", 10)
                .unwrap()
                .contains("PNG, JPEG, GIF or WebP")
        );
        assert!(
            check_upload("big.png", "image/png", UPLOAD_MAX_BYTES + 1)
                .unwrap()
                .contains("25 MB")
        );
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(17 * 1024), "17 KB");
        assert_eq!(format_bytes(1_258_291), "1.2 MB");
        assert_eq!(clock(42_900), "0:42");
        assert_eq!(clock(3_723_000), "1:02:03");
    }

    #[test]
    fn summary_text_host_and_url_parsing() {
        assert_eq!(host("https://www.youtube.com/watch?v=1"), "youtube.com");
        assert_eq!(host("not a url"), "not a url");
        assert_eq!(
            summary_text(
                "It scales [1] well [2].\n\n---\n\n**Sources:**\n1. [Docs](https://a.dev)\n2. https://b.dev"
            ),
            "It scales well."
        );
        let id = "11111111-2222-4333-8444-555555555555";
        assert_eq!(
            library_item_id_from_url(&format!(
                "http://localhost:8000/api/v1/library/{id}/content"
            ))
            .as_deref(),
            Some(id)
        );
        assert_eq!(
            library_item_id_from_url(&format!(
                "http://localhost:8000/library?tab=images&item={id}"
            ))
            .as_deref(),
            Some(id)
        );
        assert_eq!(
            embed_markdown(id, Some("Harbour [Map] / v2"), None),
            format!("![[library:{id}/Harbour Map v2]]")
        );
    }

    #[test]
    fn artifact_helpers_and_wireframe() {
        assert_eq!(guess_type("Ledger PRD.md", ""), "prd");
        assert_eq!(guess_type("adr-12 decision.md", ""), "adr");
        assert_eq!(guess_type("flows.pdf", ""), "design");
        let svg = blank_wireframe(" Settings <beta> ");
        assert!(svg.contains(">Settings &lt;beta&gt;</text>"));
        assert!(svg.ends_with("</svg>\n"));
    }
}
