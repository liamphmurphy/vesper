//! Chat attachments (LAZYAGENTS-72): files a person uploads in the assistant
//! conversation. The extension decides the stored type; the bytes must
//! agree. Port of `server/internal/runs/attachments.go`.

use uuid::Uuid;
use vesper_core::error::AppError;

use super::files::{detect_content_type, go_ext};

/// The largest upload.
pub const MAX_CHAT_ATTACHMENT_BYTES: i64 = 25 << 20;
/// Matches the contract's `maxItems` for `attachment_ids`.
pub const MAX_CHAT_ATTACHMENTS: usize = 5;
/// Caps what one person keeps in uploads, sent or not (unsent ones are swept
/// after a day).
pub const MAX_CHAT_ATTACHMENT_STORAGE_BYTES: i64 = 500 << 20;
/// Caps the images an assistant has generated for one person in a
/// workspace, separately from their uploads.
pub const MAX_GENERATED_IMAGE_STORAGE_BYTES: i64 = 1 << 30;

/// The stored content type of a zip upload (Go `ChatAttachmentZipType`,
/// `zip_attachment.go`, not otherwise ported yet).
pub const CHAT_ATTACHMENT_ZIP_TYPE: &str = "application/zip";

/// Whether `name` has the `.zip` extension (Go `IsZipName`,
/// `zip_attachment.go`).
pub fn is_zip_name(name: &str) -> bool {
    go_ext(name).eq_ignore_ascii_case(".zip")
}

/// Refuses an upload of `size` that would take a person holding `stored`
/// bytes past [`MAX_CHAT_ATTACHMENT_STORAGE_BYTES`] (a 422 on `file`).
pub fn check_chat_attachment_quota(stored: i64, size: i64) -> Result<(), AppError> {
    if stored.saturating_add(size) > MAX_CHAT_ATTACHMENT_STORAGE_BYTES {
        return Err(AppError::invalid(
            "file",
            "you've reached the 500 MB limit for uploaded files: delete chats with attachments you no longer need",
        ));
    }
    Ok(())
}

/// Where an attachment's bytes live in the artifact bucket: uploads and the
/// images an assistant generates share the scheme.
pub fn chat_attachment_key(ws: Uuid, user: Uuid) -> String {
    format!("chat-attachments/{ws}/{user}/{}", Uuid::new_v4())
}

/// Sniffs an image the assistant produced. Only formats a browser renders
/// inline are kept, whatever the file is called.
pub fn generated_image_type(head: &[u8]) -> Option<&'static str> {
    match detect_content_type(head) {
        ct @ ("image/png" | "image/jpeg" | "image/webp" | "image/gif") => Some(ct),
        _ => None,
    }
}

/// Maps a supported extension to the stored content type.
fn chat_attachment_type_for(ext: &str) -> Option<&'static str> {
    Some(match ext {
        ".pdf" => "application/pdf",
        ".png" => "image/png",
        ".jpg" | ".jpeg" => "image/jpeg",
        ".gif" => "image/gif",
        ".webp" => "image/webp",
        ".txt" => "text/plain; charset=utf-8",
        ".md" | ".markdown" => "text/markdown; charset=utf-8",
        ".csv" => "text/csv; charset=utf-8",
        ".json" => "application/json",
        _ => return None,
    })
}

/// Strips any directory part and control characters from an uploaded file's
/// name and bounds it to 255 characters.
pub fn chat_attachment_name(name: &str) -> String {
    let slashed = name.replace('\\', "/");
    let base = go_base(&slashed);
    let cleaned: String = base.chars().filter(|c| !c.is_control()).collect();
    let mut name = cleaned.trim().to_owned();
    if name == "." || name == "/" || name == ".." {
        name.clear();
    }
    let count = name.chars().count();
    if count > 255 {
        name = name.chars().skip(count - 255).collect();
    }
    name
}

/// Go's `path.Base`.
fn go_base(path: &str) -> &str {
    if path.is_empty() {
        return ".";
    }
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return "/";
    }
    match trimmed.rfind('/') {
        Some(i) => &trimmed[i + 1..],
        None => trimmed,
    }
}

/// Validates an upload by its name, size and first bytes and returns the
/// content type to store. Errors are 422s on field `file`.
pub fn chat_attachment_type(name: &str, size: i64, head: &[u8]) -> Result<&'static str, AppError> {
    if name.is_empty() {
        return Err(AppError::invalid("file", "the file needs a name"));
    }
    if size <= 0 {
        return Err(AppError::invalid("file", "the file is empty"));
    }
    if size > MAX_CHAT_ATTACHMENT_BYTES {
        return Err(AppError::invalid("file", "files are limited to 25 MB"));
    }
    let ext = go_ext(name).to_lowercase();
    let Some(ct) = chat_attachment_type_for(&ext) else {
        return Err(AppError::invalid(
            "file",
            format!(
                "{name} isn't supported: attach PDF, images (PNG, JPEG, GIF, WebP), text, Markdown, CSV or JSON"
            ),
        ));
    };
    if ct.starts_with("text/") || ct == "application/json" {
        // Text must be UTF-8 text: reject binaries renamed to .txt or .csv.
        // (Not the sniffer: it calls Markdown starting with <p> or <!-- HTML.)
        if !is_text(head) {
            return Err(AppError::invalid(
                "file",
                format!("{name} isn't a text file"),
            ));
        }
    } else if detect_content_type(head) != ct {
        return Err(AppError::invalid(
            "file",
            format!(
                "{name} doesn't look like a {} file",
                ext.strip_prefix('.').unwrap_or(&ext)
            ),
        ));
    }
    Ok(ct)
}

/// [`chat_attachment_type`] for chat messages, which also take zip
/// archives. Spaces and the library keep the narrower rule: only a chat turn
/// unpacks an archive for the assistant.
pub fn chat_upload_type(name: &str, size: i64, head: &[u8]) -> Result<&'static str, AppError> {
    if !is_zip_name(name) {
        return chat_attachment_type(name, size, head);
    }
    if size <= 0 {
        return Err(AppError::invalid("file", "the file is empty"));
    }
    if size > MAX_CHAT_ATTACHMENT_BYTES {
        return Err(AppError::invalid("file", "files are limited to 25 MB"));
    }
    if !head.starts_with(b"PK\x03\x04") {
        return Err(AppError::invalid(
            "file",
            format!("{name} doesn't look like a zip file"),
        ));
    }
    Ok(CHAT_ATTACHMENT_ZIP_TYPE)
}

/// UTF-8 without NUL bytes. `head` may end mid-character where the sniffed
/// prefix was cut, so up to three trailing bytes may be partial.
fn is_text(head: &[u8]) -> bool {
    if head.contains(&0) {
        return false;
    }
    for cut in 0..4usize.min(head.len() + 1) {
        let b = &head[..head.len() - cut];
        if std::str::from_utf8(b).is_ok() {
            // Only a final character that's merely incomplete may be dropped.
            return cut == 0 || !full_rune(&head[b.len()..]);
        }
    }
    false
}

/// Go's `utf8.FullRune`: whether `p` begins with a full UTF-8 encoding of a
/// character. An invalid encoding counts as full (it decodes as one error
/// character).
fn full_rune(p: &[u8]) -> bool {
    let Some(&b0) = p.first() else {
        return false;
    };
    // (encoded length, accepted range of the second byte) per Go's tables.
    let (size, lo, hi) = match b0 {
        0x00..=0x7f | 0x80..=0xc1 | 0xf5..=0xff => return true,
        0xc2..=0xdf => (2, 0x80, 0xbf),
        0xe0 => (3, 0xa0, 0xbf),
        0xed => (3, 0x80, 0x9f),
        0xe1..=0xef => (3, 0x80, 0xbf),
        0xf0 => (4, 0x90, 0xbf),
        0xf4 => (4, 0x80, 0x8f),
        0xf1..=0xf3 => (4, 0x80, 0xbf),
    };
    if p.len() >= size {
        return true;
    }
    if p.len() > 1 && !(lo..=hi).contains(&p[1]) {
        return true;
    }
    p.len() > 2 && !(0x80..=0xbf).contains(&p[2])
}

/// Bounds an attachment's name for its workspace file: at most 200 bytes,
/// keeping the extension, cut on a character boundary.
pub fn chat_attachment_disk_name(name: &str) -> String {
    const MAX: usize = 200;
    if name.len() <= MAX {
        return name.to_owned();
    }
    let mut ext = go_ext(name);
    if ext.len() > 20 {
        ext = "";
    }
    let stem = &name[..name.len() - ext.len()];
    let mut n = MAX - ext.len();
    while n > 0 && !stem.is_char_boundary(n) {
        n -= 1;
    }
    format!("{}{ext}", &stem[..n])
}

#[cfg(test)]
#[path = "attachments_tests.rs"]
mod tests;
