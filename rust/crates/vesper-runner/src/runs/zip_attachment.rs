//! Port of `server/internal/runs/zip_attachment.go`: zip attachments. A person
//! can attach an archive to a chat message and the assistant reads the files
//! inside. The server unpacks it (the assistant never runs unzip on untrusted
//! bytes) under limits that keep a small upload from filling the workspace or
//! the runner's memory.
//!
//! `IsZipName` and `ChatAttachmentZipType` live in `attachments`, where
//! `chat_upload_type` needs them; they are re-exported here.
//!
//! Go's `archive/zip` is the `zip` crate. Entry names, modes and declared
//! sizes come from the central directory without touching the data; the bytes
//! are read through a hard cap whatever the header claims. One deliberate
//! difference: the crate keys entries by raw name, so an archive that repeats
//! a raw name can't be told apart entry by entry and is refused outright (Go
//! keeps the first and reports the rest as "duplicate name"). Names that only
//! collide once cleaned (`a/b` and `./a/b`) still skip as "duplicate name".

use std::collections::HashSet;
use std::io::{Cursor, Read, Seek};

use vesper_core::error::AppError;
use zip::ZipArchive;
use zip::result::ZipError;

use super::attachments::chat_attachment_disk_name;
pub use super::attachments::{CHAT_ATTACHMENT_ZIP_TYPE, is_zip_name};

/// How many files of one archive reach the assistant.
pub const MAX_ZIP_FILES: usize = 200;
/// Bounds one unpacked file.
pub const MAX_ZIP_FILE_BYTES: usize = 5 << 20;
/// Bounds everything unpacked from one archive.
pub const MAX_ZIP_TOTAL_BYTES: usize = 50 << 20;
/// Bounds the skipped files an archive reports by name.
const MAX_ZIP_SKIPPED: usize = 20;

const S_IFMT: u32 = 0o170000;
const S_IFDIR: u32 = 0o040000;
const S_IFREG: u32 = 0o100000;

/// One unpacked file: `name` is a clean relative path using "/".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ZipFile {
    pub name: String,
    pub body: Vec<u8>,
}

/// A file left out of the unpacked archive, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ZipSkip {
    pub name: String,
    pub reason: String,
}

/// What [`read_zip`] found. `more` counts skipped files beyond the first
/// [`MAX_ZIP_SKIPPED`], which are not named.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ZipContents {
    pub files: Vec<ZipFile>,
    pub skipped: Vec<ZipSkip>,
    pub more: usize,
}

/// Opens an archive, refusing one that repeats a raw entry name.
fn open<R: Read + Seek>(r: R) -> Result<ZipArchive<R>, ZipError> {
    let zr = ZipArchive::new(r)?;
    if zr.has_duplicate_names() {
        return Err(ZipError::InvalidArchive("repeated entry name".into()));
    }
    Ok(zr)
}

/// Checks an upload really is a zip with at least one file, so a person hears
/// about a bad archive when they attach it rather than after they send. It
/// reads only the central directory.
pub fn validate_zip<R: Read + Seek>(r: R) -> Result<(), AppError> {
    let zr = open(r).map_err(|_| AppError::invalid("file", "that isn't a readable zip file"))?;
    for i in 0..zr.len() {
        let Ok(e) = zr.by_index_data(i) else {
            return Err(AppError::invalid("file", "that isn't a readable zip file"));
        };
        if !entry_is_dir(e.name_raw(), e.unix_mode()) {
            return Ok(());
        }
    }
    Err(AppError::invalid("file", "the zip has no files in it"))
}

/// Go's `FileInfo().IsDir()`: a trailing slash or a directory mode.
fn entry_is_dir(name: &[u8], mode: Option<u32>) -> bool {
    name.ends_with(b"/") || mode.is_some_and(|m| m & S_IFMT == S_IFDIR)
}

/// Go's `Mode().IsRegular()`: no file type bits (or the regular-file bit).
fn entry_is_regular(mode: Option<u32>) -> bool {
    mode.is_none_or(|m| matches!(m & S_IFMT, 0 | S_IFREG))
}

/// Go's `strings.ToValidUTF8(s, "?")`: each run of invalid bytes becomes one `?`.
fn to_valid_utf8(raw: &[u8]) -> String {
    let mut out = String::new();
    let mut after_invalid = false;
    for chunk in raw.utf8_chunks() {
        out.push_str(chunk.valid());
        if !chunk.invalid().is_empty() {
            // Consecutive invalid bytes are one run, one `?`.
            if chunk.valid().is_empty() && after_invalid {
                continue;
            }
            out.push('?');
        }
        after_invalid = !chunk.invalid().is_empty();
    }
    out
}

/// Unpacks a zip held in memory. Directories and macOS metadata are dropped
/// silently; anything else it can't deliver (unsafe path, encrypted, not a
/// regular file, over a limit) is reported in `skipped`. It errors only when
/// `body` isn't a zip at all.
pub fn read_zip(body: &[u8]) -> Result<ZipContents, ZipError> {
    let mut zr = open(Cursor::new(body))?;
    let mut out = ZipContents::default();
    let mut total: usize = 0;
    let mut seen: HashSet<String> = HashSet::new();
    fn skip(out: &mut ZipContents, name: String, reason: &str) {
        if out.skipped.len() < MAX_ZIP_SKIPPED {
            out.skipped.push(ZipSkip {
                name,
                reason: reason.to_owned(),
            });
        } else {
            out.more += 1;
        }
    }
    for i in 0..zr.len() {
        // Only the central directory: nothing is decompressed until the
        // entry has passed every check below.
        let (raw, mode, encrypted, declared) = {
            let Ok(e) = zr.by_index_data(i) else {
                continue;
            };
            (
                e.name_raw().to_vec(),
                e.unix_mode(),
                e.encrypted(),
                e.size(),
            )
        };
        let lossy = String::from_utf8_lossy(&raw).into_owned();
        if entry_is_dir(&raw, mode) || is_archive_metadata(&lossy) {
            continue;
        }
        let Some(name) = zip_entry_name(&lossy) else {
            skip(&mut out, to_valid_utf8(&raw), "unsafe path");
            continue;
        };
        if seen.contains(&name) {
            skip(&mut out, name, "duplicate name");
            continue;
        }
        if !entry_is_regular(mode) {
            skip(&mut out, name, "not a regular file");
            continue;
        }
        if encrypted {
            skip(&mut out, name, "encrypted");
            continue;
        }
        if out.files.len() >= MAX_ZIP_FILES {
            skip(&mut out, name, "more than 200 files");
            continue;
        }
        if declared > MAX_ZIP_FILE_BYTES as u64 {
            skip(&mut out, name, "over 5 MB");
            continue;
        }
        if total as u64 + declared > MAX_ZIP_TOTAL_BYTES as u64 {
            skip(&mut out, name, "over the 50 MB total");
            continue;
        }
        let data = match read_zip_file(&mut zr, i) {
            Ok(d) => d,
            Err(ReadErr::TooBig) => {
                skip(&mut out, name, "over 5 MB");
                continue;
            }
            Err(ReadErr::Unreadable) => {
                skip(&mut out, name, "couldn't be read");
                continue;
            }
        };
        if total + data.len() > MAX_ZIP_TOTAL_BYTES {
            skip(&mut out, name, "over the 50 MB total");
            continue;
        }
        seen.insert(name.clone());
        total += data.len();
        out.files.push(ZipFile { name, body: data });
    }
    Ok(out)
}

enum ReadErr {
    TooBig,
    Unreadable,
}

/// Reads one entry, trusting the bytes rather than the size its header
/// declares.
fn read_zip_file<R: Read + Seek>(zr: &mut ZipArchive<R>, i: usize) -> Result<Vec<u8>, ReadErr> {
    let f = zr.by_index(i).map_err(|_| ReadErr::Unreadable)?;
    let mut data = Vec::new();
    f.take(MAX_ZIP_FILE_BYTES as u64 + 1)
        .read_to_end(&mut data)
        .map_err(|_| ReadErr::Unreadable)?;
    if data.len() > MAX_ZIP_FILE_BYTES {
        return Err(ReadErr::TooBig);
    }
    Ok(data)
}

/// The clutter macOS adds to archives.
fn is_archive_metadata(name: &str) -> bool {
    name.starts_with("__MACOSX/")
        || name.trim_end_matches('/').rsplit('/').next() == Some(".DS_Store")
}

/// Cleans an entry's path to a relative one that stays inside the folder it's
/// unpacked into, with each part short enough for a file name. It refuses
/// absolute paths, "..", drive letters and control characters.
pub fn zip_entry_name(raw: &str) -> Option<String> {
    let name = raw.replace('\\', "/");
    if name.is_empty() || name.starts_with('/') || name.chars().any(char::is_control) {
        return None;
    }
    let mut parts = Vec::new();
    for p in name.split('/') {
        match p {
            "" | "." => continue,
            ".." => return None,
            _ => {}
        }
        if p.ends_with(':') {
            // a drive letter, as in C:\
            return None;
        }
        parts.push(chat_attachment_disk_name(p));
    }
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
}

#[cfg(test)]
#[path = "zip_attachment_tests.rs"]
mod tests;
