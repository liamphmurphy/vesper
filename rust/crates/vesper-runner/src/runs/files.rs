//! The Library's `file` kind holds anything that isn't media: code, a zip, a
//! spreadsheet, a PDF. It stores the bytes and describes them; it never
//! runs, renders or unpacks them. Downloads are attachments, a zip is only
//! listed (its central directory is read, no entry is extracted), and
//! executables and disk images are refused so the Library can't be used to
//! pass one along. Port of `server/internal/runs/files.go`.
//!
//! Go leans on its standard library here (`net/http.DetectContentType`,
//! `mime.TypeByExtension`, `archive/zip`, `encoding/csv`); the crate has no
//! equivalents, so the parts used are ported privately below, each naming
//! its Go source.

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::sync::LazyLock;

use regex::Regex;
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// How many lines of a text file a preview shows.
pub const FILE_PREVIEW_LINES: usize = 200;
/// How many rows of a table file a preview shows.
pub const FILE_PREVIEW_ROWS: usize = 20;
/// How many names of a zip are listed.
pub const FILE_PREVIEW_ENTRIES: usize = 200;
/// Bounds what a preview reads of a text or table file.
const MAX_PREVIEW_BYTES: u64 = 1 << 20;

/// Executables, installers and disk images.
const DENIED_FILE_EXTS: &[&str] = &[
    ".exe", ".dll", ".msi", ".scr", ".com", ".pif", ".bat", ".cmd", ".vbs", ".lnk", ".app", ".apk",
    ".ipa", ".dmg", ".iso", ".img", ".vhd", ".vhdx", ".jar",
];

/// The starts of files an OS runs: Windows PE, ELF, Mach-O.
const EXECUTABLE_MAGIC: &[&[u8]] = &[
    b"MZ",
    b"\x7fELF",
    &[0xfe, 0xed, 0xfa, 0xce],
    &[0xfe, 0xed, 0xfa, 0xcf],
    &[0xce, 0xfa, 0xed, 0xfe],
    &[0xcf, 0xfa, 0xed, 0xfe],
    &[0xca, 0xfe, 0xba, 0xbe],
];

/// Source and data files shown as text.
const TEXT_EXTS: &[&str] = &[
    ".txt",
    ".md",
    ".markdown",
    ".py",
    ".go",
    ".js",
    ".mjs",
    ".ts",
    ".tsx",
    ".jsx",
    ".json",
    ".yaml",
    ".yml",
    ".toml",
    ".sql",
    ".sh",
    ".bash",
    ".rb",
    ".rs",
    ".java",
    ".kt",
    ".swift",
    ".c",
    ".h",
    ".cc",
    ".cpp",
    ".hpp",
    ".cs",
    ".css",
    ".html",
    ".htm",
    ".xml",
    ".svg",
    ".log",
    ".ini",
    ".cfg",
    ".conf",
    ".env",
    ".ps1",
    ".lua",
    ".php",
    ".r",
    ".tex",
];

/// The types a few binary formats are served as.
fn known_file_type(ext: &str) -> Option<&'static str> {
    Some(match ext {
        ".pdf" => "application/pdf",
        ".zip" => "application/zip",
        ".xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        ".xls" => "application/vnd.ms-excel",
        ".docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        ".pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        ".csv" => "text/csv",
        ".tsv" => "text/tab-separated-values",
        ".mid" | ".midi" => "audio/midi",
        ".gz" => "application/gzip",
        ".tar" => "application/x-tar",
        ".7z" => "application/x-7z-compressed",
        _ => return None,
    })
}

/// Go's `path.Ext`: the suffix from the final element's last dot, or "".
pub(crate) fn go_ext(name: &str) -> &str {
    for (i, b) in name.bytes().enumerate().rev() {
        match b {
            b'/' => break,
            b'.' => return &name[i..],
            _ => {}
        }
    }
    ""
}

/// What the Library records for a file: its content type, or an error
/// naming why it's refused. Any file is stored and served as an attachment,
/// so the type only describes it; it is never rendered in the page.
pub fn file_type(name: &str, head: &[u8]) -> Result<String, String> {
    let ext = go_ext(name).to_lowercase();
    if DENIED_FILE_EXTS.contains(&ext.as_str()) {
        return Err(format!(
            "{name} isn't kept: executables and disk images aren't allowed"
        ));
    }
    if EXECUTABLE_MAGIC.iter().any(|m| head.starts_with(m)) {
        return Err(format!(
            "{name} isn't kept: it's an executable, whatever its name says"
        ));
    }
    if let Some(ct) = known_file_type(&ext) {
        return Ok(ct.to_owned());
    }
    if TEXT_EXTS.contains(&ext.as_str()) || (ext.is_empty() && looks_like_text(head)) {
        return Ok("text/plain; charset=utf-8".to_owned());
    }
    let ct = type_by_extension(&ext);
    if !ct.is_empty() && !ct.starts_with("text/html") {
        return Ok(ct);
    }
    if looks_like_text(head) {
        return Ok("text/plain; charset=utf-8".to_owned());
    }
    let ct = detect_content_type(head);
    if !ct.starts_with("text/html") {
        return Ok(ct.to_owned());
    }
    Ok("application/octet-stream".to_owned())
}

/// Whether `b` is UTF-8 text with no NUL bytes.
fn looks_like_text(b: &[u8]) -> bool {
    if b.is_empty() || b.contains(&0) {
        return false;
    }
    // A cut in the middle of a character isn't binary.
    (0..4.min(b.len())).any(|i| std::str::from_utf8(&b[..b.len() - i]).is_ok())
}

/// One name in a zip.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileEntry {
    pub name: String,
    pub size: i64,
}

/// What a file's dialog shows: lines of text, rows of a table, or a zip's
/// entries. `kind` is "none" for a file with nothing to show.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FilePreview {
    /// text, table, zip or none
    pub kind: String,
    pub lines: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub entries: Vec<FileEntry>,
    /// Lines, rows or entries in the whole file.
    pub total: usize,
    pub truncated: bool,
}

impl FilePreview {
    fn none() -> Self {
        FilePreview {
            kind: "none".to_owned(),
            ..FilePreview::default()
        }
    }
}

fn preview_kind(name: &str, head: &[u8]) -> &'static str {
    let ext = go_ext(name).to_lowercase();
    match ext.as_str() {
        ".zip" => "zip",
        ".csv" | ".tsv" => "table",
        ".pdf" | ".xlsx" | ".xls" | ".docx" | ".pptx" | ".gz" | ".tar" | ".7z" | ".mid"
        | ".midi" => "none",
        e if TEXT_EXTS.contains(&e) || looks_like_text(head) => "text",
        _ => "none",
    }
}

/// Describes the file in `r` (`size` bytes). It reads at most a megabyte of
/// text, streams a table to count its rows, and for a zip reads only the
/// directory. (Go takes an `io.ReaderAt`; a seekable reader stands in.)
pub fn build_file_preview<R: Read + Seek>(
    name: &str,
    r: &mut R,
    size: u64,
) -> io::Result<FilePreview> {
    let mut head = vec![0; size.min(512) as usize];
    read_at(r, 0, &mut head)?;
    match preview_kind(name, &head) {
        "zip" => zip_preview(r, size),
        "table" => {
            r.seek(SeekFrom::Start(0))?;
            table_preview(name, BufReader::new(r.take(size)))
        }
        "text" => {
            r.seek(SeekFrom::Start(0))?;
            text_preview(r.take(size), size)
        }
        _ => Ok(FilePreview::none()),
    }
}

/// Fills `buf` from `off`, stopping short at the end of the file like
/// `ReadAt` with `io.EOF`.
fn read_at<R: Read + Seek>(r: &mut R, off: u64, buf: &mut [u8]) -> io::Result<usize> {
    r.seek(SeekFrom::Start(off))?;
    let mut n = 0;
    while n < buf.len() {
        match r.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

fn text_preview<R: Read>(mut r: R, size: u64) -> io::Result<FilePreview> {
    let mut data = Vec::new();
    (&mut r).take(MAX_PREVIEW_BYTES).read_to_end(&mut data)?;
    if std::str::from_utf8(&data).is_err() && !looks_like_text(&data) {
        return Ok(FilePreview::none());
    }
    let text = String::from_utf8_lossy(&data).replace("\r\n", "\n");
    let all: Vec<&str> = text.trim_end_matches('\n').split('\n').collect();
    let mut out = FilePreview {
        kind: "text".to_owned(),
        total: all.len(),
        truncated: (data.len() as u64) < size || all.len() > FILE_PREVIEW_LINES,
        ..FilePreview::default()
    };
    if data.len() as u64 == MAX_PREVIEW_BYTES && size > MAX_PREVIEW_BYTES {
        // Only the first megabyte is read; count the rest of the lines
        // without keeping them. The cut may fall mid-line, so count
        // newlines, not the pieces of the split.
        let (rest, last) = count_newlines(&mut r)?;
        out.total = data.iter().filter(|&&b| b == b'\n').count() + rest;
        if last != b'\n' {
            out.total += 1; // the final line has no newline after it
        }
    }
    out.lines = all
        .iter()
        .take(FILE_PREVIEW_LINES)
        .map(|l| (*l).to_owned())
        .collect();
    Ok(out)
}

/// Counts the newlines left in `r`, streaming, and returns the last byte read.
fn count_newlines<R: Read>(r: &mut R) -> io::Result<(usize, u8)> {
    let mut buf = vec![0; 64 << 10];
    let (mut n, mut last) = (0, 0);
    loop {
        match r.read(&mut buf) {
            Ok(0) => return Ok((n, last)),
            Ok(k) => {
                n += buf[..k].iter().filter(|&&b| b == b'\n').count();
                last = buf[k - 1];
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

fn table_preview<R: BufRead>(name: &str, r: R) -> io::Result<FilePreview> {
    let comma = if go_ext(name).eq_ignore_ascii_case(".tsv") {
        b'\t'
    } else {
        b','
    };
    let mut cr = CsvReader { r, comma };
    let mut out = FilePreview {
        kind: "table".to_owned(),
        ..FilePreview::default()
    };
    loop {
        match cr.read_record() {
            Ok(None) => break,
            Ok(Some(rec)) => {
                if out.rows.len() < FILE_PREVIEW_ROWS {
                    out.rows.push(rec);
                }
                out.total += 1;
            }
            Err(_) => {
                // A malformed row ends the count; what was read still previews.
                out.truncated = true;
                break;
            }
        }
    }
    out.truncated = out.truncated || out.total > out.rows.len();
    Ok(out)
}

/// Go's `encoding/csv.Reader` with `LazyQuotes`, `FieldsPerRecord = -1` and
/// no comment character: the only settings `tablePreview` uses. With lazy
/// quotes a record can't be malformed, so only I/O errors are returned.
struct CsvReader<R> {
    r: R,
    comma: u8,
}

impl<R: BufRead> CsvReader<R> {
    /// One line, `\r\n` normalized to `\n` and a trailing `\r` dropped at
    /// end of file (Go `readLine`); empty at end of file.
    fn read_line(&mut self) -> io::Result<Vec<u8>> {
        let mut line = Vec::new();
        self.r.read_until(b'\n', &mut line)?;
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        let n = line.len();
        if n >= 2 && line[n - 2] == b'\r' && line[n - 1] == b'\n' {
            line[n - 2] = b'\n';
            line.pop();
        }
        Ok(line)
    }

    /// The next record, or `None` at end of file (Go `readRecord`).
    fn read_record(&mut self) -> io::Result<Option<Vec<String>>> {
        // Skip empty lines.
        let mut line = loop {
            let line = self.read_line()?;
            if line.is_empty() {
                return Ok(None);
            }
            if line != b"\n" {
                break line;
            }
        };
        let nl = |l: &[u8]| usize::from(l.last() == Some(&b'\n'));
        let mut fields = Vec::new();
        let mut pos = 0;
        'field: loop {
            let rest = &line[pos..];
            if rest.first() != Some(&b'"') {
                // Unquoted field.
                match rest.iter().position(|&b| b == self.comma) {
                    Some(i) => {
                        fields.push(String::from_utf8_lossy(&rest[..i]).into_owned());
                        pos += i + 1;
                        continue 'field;
                    }
                    None => {
                        let end = rest.len() - nl(rest);
                        fields.push(String::from_utf8_lossy(&rest[..end]).into_owned());
                        break 'field;
                    }
                }
            }
            // Quoted field.
            pos += 1;
            let mut field = Vec::new();
            loop {
                let rest = &line[pos..];
                if let Some(i) = rest.iter().position(|&b| b == b'"') {
                    field.extend_from_slice(&rest[..i]);
                    pos += i + 1;
                    let rest = &line[pos..];
                    match rest.first() {
                        Some(b'"') => {
                            // `""`: a quote.
                            field.push(b'"');
                            pos += 1;
                        }
                        Some(&c) if c == self.comma => {
                            // `",`: end of field.
                            pos += 1;
                            fields.push(String::from_utf8_lossy(&field).into_owned());
                            continue 'field;
                        }
                        _ if nl(rest) == rest.len() => {
                            // `"\n`: end of line.
                            fields.push(String::from_utf8_lossy(&field).into_owned());
                            break 'field;
                        }
                        // A bare quote, kept with lazy quotes.
                        _ => field.push(b'"'),
                    }
                } else if !rest.is_empty() {
                    // End of line inside the quotes: carry on with the next.
                    field.extend_from_slice(rest);
                    line = self.read_line()?;
                    pos = 0;
                } else {
                    // Abrupt end of file: lazy quotes keep the field.
                    fields.push(String::from_utf8_lossy(&field).into_owned());
                    break 'field;
                }
            }
        }
        Ok(Some(fields))
    }
}

fn zip_preview<R: Read + Seek>(r: &mut R, size: u64) -> io::Result<FilePreview> {
    // Not a readable zip: stored, nothing to list.
    let Some(files) = zip_directory(r, size)? else {
        return Ok(FilePreview::none());
    };
    let mut out = FilePreview {
        kind: "zip".to_owned(),
        ..FilePreview::default()
    };
    for f in files.iter().filter(|f| !f.is_dir()) {
        out.total += 1;
        if out.entries.len() < FILE_PREVIEW_ENTRIES {
            out.entries.push(FileEntry {
                name: f.name.clone(),
                size: f.uncompressed_size as i64,
            });
        }
    }
    out.truncated = out.total > out.entries.len();
    Ok(out)
}

/// One central directory record, as far as the preview reads it.
struct ZipFile {
    name: String,
    uncompressed_size: u64,
    creator_version: u16,
    external_attrs: u32,
}

impl ZipFile {
    /// Go's `FileInfo().IsDir()`: a trailing slash, or directory mode bits
    /// for archives made on Unix, macOS or DOS/Windows.
    fn is_dir(&self) -> bool {
        if self.name.ends_with('/') {
            return true;
        }
        match self.creator_version >> 8 {
            3 | 19 => (self.external_attrs >> 16) & 0o170000 == 0o040000,
            0 | 11 | 14 => self.external_attrs & 0x10 != 0,
            _ => false,
        }
    }
}

const DIRECTORY_END_LEN: usize = 22;

/// The central directory, the way Go's `zip.NewReader` reads it: `None` for
/// anything it would reject as malformed (`archive/zip/reader.go`).
fn zip_directory<R: Read + Seek>(r: &mut R, size: u64) -> io::Result<Option<Vec<ZipFile>>> {
    // readDirectoryEnd: the end record is in the last 1 KiB, or 65 KiB.
    let mut found = None;
    for (i, want) in [1024u64, 65 * 1024].into_iter().enumerate() {
        let len = want.min(size);
        let mut buf = vec![0; len as usize];
        read_at(r, size - len, &mut buf)?;
        if let Some(p) = find_signature_in_block(&buf) {
            found = Some((buf[p..].to_vec(), size - len + p as u64));
            break;
        }
        if i == 1 || len == size {
            return Ok(None);
        }
    }
    let Some((end, mut end_offset)) = found else {
        return Ok(None);
    };
    let mut b = ZipBuf(&end[4..]);
    let (_disk, _dir_disk) = (b.u16(), b.u16());
    let _records_this_disk = b.u16();
    let mut records = u64::from(b.u16());
    let mut dir_size = u64::from(b.u32());
    let mut dir_offset = u64::from(b.u32());
    let comment_len = usize::from(b.u16());
    if comment_len > b.0.len() {
        return Ok(None);
    }
    if records == 0xffff || dir_size == 0xffff || dir_offset == 0xffff_ffff {
        // zip64 (Go findDirectory64End, readDirectory64End): a missing or
        // foreign locator leaves the 32-bit values in place.
        if let Some(loc_offset) = end_offset.checked_sub(20) {
            let mut loc = [0u8; 20];
            if read_at(r, loc_offset, &mut loc)? < loc.len() {
                return Ok(None);
            }
            let mut lb = ZipBuf(&loc);
            let sig = lb.u32();
            let disk = lb.u32();
            let p = lb.u64();
            let disks = lb.u32();
            if sig == 0x0706_4b50 && disk == 0 && disks == 1 {
                let mut rec = [0u8; 56];
                if read_at(r, p, &mut rec)? < rec.len() {
                    return Ok(None);
                }
                let mut eb = ZipBuf(&rec);
                if eb.u32() != 0x0606_4b50 {
                    return Ok(None);
                }
                eb.skip(12); // record size, versions
                eb.skip(8); // this disk, the directory's disk
                let _records_this_disk = eb.u64();
                records = eb.u64();
                dir_size = eb.u64();
                dir_offset = eb.u64();
                end_offset = p;
            }
        }
    }
    let max = i64::MAX as u64;
    if dir_size > max || dir_offset > max {
        return Ok(None);
    }
    let mut base = end_offset as i64 - dir_size as i64 - dir_offset as i64;
    let start = base + dir_offset as i64;
    if start < 0 || start as u64 >= size {
        return Ok(None);
    }
    if base > 0 {
        // A directory where the end record says, with no base offset, wins.
        r.seek(SeekFrom::Start(dir_offset))?;
        let mut probe = BufReader::new((&mut *r).take(size.saturating_sub(dir_offset)));
        if matches!(read_directory_header(&mut probe)?, Header::File(_)) {
            base = 0;
        }
    }
    let start = (base + dir_offset as i64) as u64;
    r.seek(SeekFrom::Start(start))?;
    let mut dir = BufReader::new((&mut *r).take(size - start));
    let mut files = Vec::new();
    loop {
        match read_directory_header(&mut dir)? {
            Header::File(f) => files.push(f),
            Header::Bad => break,
            // Go returns io.EOF from NewReader: the archive is unreadable.
            Header::Eof => return Ok(None),
        }
    }
    // Only the low 16 bits of the count are compared, as in Go.
    if files.len() as u16 != records as u16 {
        return Ok(None);
    }
    Ok(Some(files))
}

/// Go's `findSignatureInBlock`.
fn find_signature_in_block(b: &[u8]) -> Option<usize> {
    if b.len() < DIRECTORY_END_LEN {
        return None;
    }
    for i in (0..=b.len() - DIRECTORY_END_LEN).rev() {
        if b[i..i + 4] == *b"PK\x05\x06" {
            let n = usize::from(b[i + DIRECTORY_END_LEN - 2])
                | usize::from(b[i + DIRECTORY_END_LEN - 1]) << 8;
            // A truncated comment isn't a directory end.
            return (n + DIRECTORY_END_LEN + i <= b.len()).then_some(i);
        }
    }
    None
}

enum Header {
    File(ZipFile),
    /// `ErrFormat` or an unexpected end: the directory stops here.
    Bad,
    /// Nothing left to read (Go `io.EOF`), which fails the whole reader.
    Eof,
}

/// Go's `readDirectoryHeader`, keeping the fields the preview uses.
fn read_directory_header<R: Read>(r: &mut R) -> io::Result<Header> {
    let mut hdr = [0u8; 46];
    match read_full(r, &mut hdr)? {
        Full::Yes => {}
        Full::Short => return Ok(Header::Bad),
        Full::Empty => return Ok(Header::Eof),
    }
    let mut b = ZipBuf(&hdr);
    if b.u32() != 0x0201_4b50 {
        return Ok(Header::Bad);
    }
    let creator_version = b.u16();
    b.skip(14); // reader version, flags, method, time, date, CRC-32
    let compressed = b.u32();
    let uncompressed = b.u32();
    let name_len = usize::from(b.u16());
    let extra_len = usize::from(b.u16());
    let comment_len = usize::from(b.u16());
    b.skip(4); // disk number, internal attributes
    let external_attrs = b.u32();
    let offset = b.u32();
    let mut rest = vec![0; name_len + extra_len + comment_len];
    match read_full(r, &mut rest)? {
        Full::Yes => {}
        Full::Short => return Ok(Header::Bad),
        Full::Empty => return Ok(Header::Eof),
    }
    let name = String::from_utf8_lossy(&rest[..name_len]).into_owned();
    let extra = &rest[name_len..name_len + extra_len];
    let mut size = u64::from(uncompressed);
    let mut need_size = uncompressed == u32::MAX;
    let mut need_compressed = compressed == u32::MAX;
    let mut need_offset = offset == u32::MAX;
    let mut eb = ZipBuf(extra);
    while eb.0.len() >= 4 {
        let tag = eb.u16();
        let len = usize::from(eb.u16());
        if eb.0.len() < len {
            return Ok(Header::Bad);
        }
        let mut field = ZipBuf(&eb.0[..len]);
        eb.skip(len);
        if tag != 0x0001 {
            continue;
        }
        // The zip64 extra holds only the values maxed out above, in order.
        if need_size {
            need_size = false;
            if field.0.len() < 8 {
                return Ok(Header::Bad);
            }
            size = field.u64();
        }
        for need in [&mut need_compressed, &mut need_offset] {
            if *need {
                *need = false;
                if field.0.len() < 8 {
                    return Ok(Header::Bad);
                }
                field.skip(8);
            }
        }
    }
    // An uncompressed size of 2³²-1 without zip64 is accepted (42.zip).
    if need_compressed || need_offset {
        return Ok(Header::Bad);
    }
    Ok(Header::File(ZipFile {
        name,
        uncompressed_size: size,
        creator_version,
        external_attrs,
    }))
}

/// How much of a buffer [`read_full`] filled (Go `io.ReadFull`'s nil,
/// `ErrUnexpectedEOF` and `EOF`).
enum Full {
    Yes,
    Short,
    Empty,
}

fn read_full<R: Read>(r: &mut R, buf: &mut [u8]) -> io::Result<Full> {
    let mut n = 0;
    while n < buf.len() {
        match r.read(&mut buf[n..]) {
            Ok(0) => return Ok(if n == 0 { Full::Empty } else { Full::Short }),
            Ok(k) => n += k,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(Full::Yes)
}

/// Little-endian reads over a slice the caller has sized (Go `readBuf`).
struct ZipBuf<'a>(&'a [u8]);

impl ZipBuf<'_> {
    fn take<const N: usize>(&mut self) -> [u8; N] {
        let mut out = [0; N];
        let n = N.min(self.0.len());
        out[..n].copy_from_slice(&self.0[..n]);
        self.0 = &self.0[n..];
        out
    }
    fn skip(&mut self, n: usize) {
        self.0 = &self.0[n.min(self.0.len())..];
    }
    fn u16(&mut self) -> u16 {
        u16::from_le_bytes(self.take())
    }
    fn u32(&mut self) -> u32 {
        u32::from_le_bytes(self.take())
    }
    fn u64(&mut self) -> u64 {
        u64::from_le_bytes(self.take())
    }
}

/// The tile's one line under the name: "18 files", "112 lines", "1,204 rows
/// · 6 columns". Empty when there's nothing to say beyond the size.
pub fn file_detail(p: &FilePreview) -> String {
    match p.kind.as_str() {
        "zip" => plural(p.total, "file"),
        "text" if p.total > 0 => plural(p.total, "line"),
        "table" => {
            let cols = p.rows.iter().map(Vec::len).max().unwrap_or(0);
            format!("{} · {}", plural(p.total, "row"), plural(cols, "column"))
        }
        _ => String::new(),
    }
}

fn plural(n: usize, noun: &str) -> String {
    let mut s = format!("{} {noun}", commas(n));
    if n != 1 {
        s.push('s');
    }
    s
}

fn commas(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Addresses an export by its content and source, so saving the same bytes
/// of the same source again finds the copy already made.
pub fn export_key(ws: Uuid, user: Uuid, source: Uuid, data: &[u8]) -> String {
    format!(
        "library-exports/{ws}/{user}/{source}-{}",
        hex::encode(Sha256::digest(data))
    )
}

/// A letter or decimal digit (Go `unicode.IsLetter || unicode.IsDigit`).
#[allow(clippy::expect_used)]
static LETTER_OR_DIGIT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\p{L}\p{Nd}]").expect("static regex"));

/// "412 words" for the text, the line an exported document shows.
pub fn count_words(text: &str) -> String {
    // Markdown marks (#, -, >, ---) stand alone and aren't words.
    let n = text
        .split_whitespace()
        .filter(|w| LETTER_OR_DIGIT.is_match(w))
        .count();
    plural(n, "word")
}

/// "14 slides" for `n` of `noun`.
pub fn count_of(n: usize, noun: &str) -> String {
    plural(n, noun)
}

// ---- Go's net/http.DetectContentType (net/http/sniff.go) ----

enum Sig {
    Html(&'static [u8]),
    Masked {
        mask: &'static [u8],
        pat: &'static [u8],
        skip_ws: bool,
        ct: &'static str,
    },
    Exact(&'static [u8], &'static str),
    Mp4,
    Text,
}

const fn masked(mask: &'static [u8], pat: &'static [u8], ct: &'static str) -> Sig {
    Sig::Masked {
        mask,
        pat,
        skip_ws: false,
        ct,
    }
}

const SNIFF_SIGNATURES: &[Sig] = &[
    Sig::Html(b"<!DOCTYPE HTML"),
    Sig::Html(b"<HTML"),
    Sig::Html(b"<HEAD"),
    Sig::Html(b"<SCRIPT"),
    Sig::Html(b"<IFRAME"),
    Sig::Html(b"<H1"),
    Sig::Html(b"<DIV"),
    Sig::Html(b"<FONT"),
    Sig::Html(b"<TABLE"),
    Sig::Html(b"<A"),
    Sig::Html(b"<STYLE"),
    Sig::Html(b"<TITLE"),
    Sig::Html(b"<B"),
    Sig::Html(b"<BODY"),
    Sig::Html(b"<BR"),
    Sig::Html(b"<P"),
    Sig::Html(b"<!--"),
    Sig::Masked {
        mask: b"\xFF\xFF\xFF\xFF\xFF",
        pat: b"<?xml",
        skip_ws: true,
        ct: "text/xml; charset=utf-8",
    },
    Sig::Exact(b"%PDF-", "application/pdf"),
    Sig::Exact(b"%!PS-Adobe-", "application/postscript"),
    // UTF BOMs.
    masked(b"\xFF\xFF\x00\x00", b"\xFE\xFF\x00\x00", "text/plain; charset=utf-16be"),
    masked(b"\xFF\xFF\x00\x00", b"\xFF\xFE\x00\x00", "text/plain; charset=utf-16le"),
    masked(b"\xFF\xFF\xFF\x00", b"\xEF\xBB\xBF\x00", "text/plain; charset=utf-8"),
    // Images.
    Sig::Exact(b"\x00\x00\x01\x00", "image/x-icon"),
    Sig::Exact(b"\x00\x00\x02\x00", "image/x-icon"),
    Sig::Exact(b"BM", "image/bmp"),
    Sig::Exact(b"GIF87a", "image/gif"),
    Sig::Exact(b"GIF89a", "image/gif"),
    masked(
        b"\xFF\xFF\xFF\xFF\x00\x00\x00\x00\xFF\xFF\xFF\xFF\xFF\xFF",
        b"RIFF\x00\x00\x00\x00WEBPVP",
        "image/webp",
    ),
    Sig::Exact(b"\x89PNG\x0D\x0A\x1A\x0A", "image/png"),
    Sig::Exact(b"\xFF\xD8\xFF", "image/jpeg"),
    // Audio and video.
    masked(b"\xFF\xFF\xFF\xFF", b".snd", "audio/basic"),
    masked(
        b"\xFF\xFF\xFF\xFF\x00\x00\x00\x00\xFF\xFF\xFF\xFF",
        b"FORM\x00\x00\x00\x00AIFF",
        "audio/aiff",
    ),
    masked(b"\xFF\xFF\xFF", b"ID3", "audio/mpeg"),
    masked(b"\xFF\xFF\xFF\xFF\xFF", b"OggS\x00", "application/ogg"),
    masked(
        b"\xFF\xFF\xFF\xFF\xFF\xFF\xFF\xFF",
        b"MThd\x00\x00\x00\x06",
        "audio/midi",
    ),
    masked(
        b"\xFF\xFF\xFF\xFF\x00\x00\x00\x00\xFF\xFF\xFF\xFF",
        b"RIFF\x00\x00\x00\x00AVI ",
        "video/avi",
    ),
    masked(
        b"\xFF\xFF\xFF\xFF\x00\x00\x00\x00\xFF\xFF\xFF\xFF",
        b"RIFF\x00\x00\x00\x00WAVE",
        "audio/wave",
    ),
    Sig::Mp4,
    Sig::Exact(b"\x1A\x45\xDF\xA3", "video/webm"),
    // Fonts: 34 NUL bytes then "LP".
    masked(
        b"\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\xFF\xFF",
        b"\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00LP",
        "application/vnd.ms-fontobject",
    ),
    Sig::Exact(b"\x00\x01\x00\x00", "font/ttf"),
    Sig::Exact(b"OTTO", "font/otf"),
    Sig::Exact(b"ttcf", "font/collection"),
    Sig::Exact(b"wOFF", "font/woff"),
    Sig::Exact(b"wOF2", "font/woff2"),
    // Archives.
    Sig::Exact(b"\x1F\x8B\x08", "application/x-gzip"),
    Sig::Exact(b"PK\x03\x04", "application/zip"),
    Sig::Exact(b"Rar!\x1A\x07\x00", "application/x-rar-compressed"),
    Sig::Exact(b"Rar!\x1A\x07\x01\x00", "application/x-rar-compressed"),
    Sig::Exact(b"\x00\x61\x73\x6D", "application/wasm"),
    Sig::Text, // last
];

impl Sig {
    fn matches(&self, data: &[u8], first_non_ws: usize) -> Option<&'static str> {
        match self {
            Sig::Html(h) => {
                let data = &data[first_non_ws..];
                if data.len() < h.len() + 1 {
                    return None;
                }
                for (i, &b) in h.iter().enumerate() {
                    let mut db = data[i];
                    if b.is_ascii_uppercase() {
                        db &= 0xDF;
                    }
                    if b != db {
                        return None;
                    }
                }
                // The next byte must end the tag.
                matches!(data[h.len()], b' ' | b'>').then_some("text/html; charset=utf-8")
            }
            Sig::Masked {
                mask,
                pat,
                skip_ws,
                ct,
            } => {
                let data = if *skip_ws {
                    &data[first_non_ws..]
                } else {
                    data
                };
                if pat.len() != mask.len() || data.len() < pat.len() {
                    return None;
                }
                pat.iter()
                    .zip(mask.iter())
                    .zip(data)
                    .all(|((p, m), d)| d & m == *p)
                    .then_some(*ct)
            }
            Sig::Exact(sig, ct) => data.starts_with(sig).then_some(*ct),
            Sig::Mp4 => {
                if data.len() < 12 {
                    return None;
                }
                let box_size = u32::from_be_bytes([data[0], data[1], data[2], data[3]]) as usize;
                if data.len() < box_size || !box_size.is_multiple_of(4) || &data[4..8] != b"ftyp" {
                    return None;
                }
                (8..box_size)
                    .step_by(4)
                    // The four bytes at 12 are the major brand's version.
                    .any(|st| st != 12 && &data[st..st + 3] == b"mp4")
                    .then_some("video/mp4")
            }
            Sig::Text => data[first_non_ws..]
                .iter()
                .all(|&b| !matches!(b, 0x00..=0x08 | 0x0B | 0x0E..=0x1A | 0x1C..=0x1F))
                .then_some("text/plain; charset=utf-8"),
        }
    }
}

/// Go's `http.DetectContentType`: the WHATWG sniffing algorithm over at most
/// the first 512 bytes, falling back to `application/octet-stream`.
pub(crate) fn detect_content_type(data: &[u8]) -> &'static str {
    let data = &data[..data.len().min(512)];
    let first_non_ws = data
        .iter()
        .position(|b| !matches!(b, b'\t' | b'\n' | b'\x0c' | b'\r' | b' '))
        .unwrap_or(data.len());
    SNIFF_SIGNATURES
        .iter()
        .find_map(|sig| sig.matches(data, first_non_ws))
        .unwrap_or("application/octet-stream")
}

// ---- Go's mime.TypeByExtension (mime/type.go, mime/type_unix.go) ----

/// Go's built-in table, before the system's files are read.
const BUILTIN_MIME_TYPES: &[(&str, &str)] = &[
    (".avif", "image/avif"),
    (".css", "text/css; charset=utf-8"),
    (".gif", "image/gif"),
    (".htm", "text/html; charset=utf-8"),
    (".html", "text/html; charset=utf-8"),
    (".jpeg", "image/jpeg"),
    (".jpg", "image/jpeg"),
    (".js", "text/javascript; charset=utf-8"),
    (".json", "application/json"),
    (".mjs", "text/javascript; charset=utf-8"),
    (".pdf", "application/pdf"),
    (".png", "image/png"),
    (".svg", "image/svg+xml"),
    (".wasm", "application/wasm"),
    (".webp", "image/webp"),
    (".xml", "text/xml; charset=utf-8"),
];

const MIME_GLOBS: &[&str] = &["/usr/local/share/mime/globs2", "/usr/share/mime/globs2"];
const MIME_TYPE_FILES: &[&str] = &[
    "/etc/mime.types",
    "/etc/apache2/mime.types",
    "/etc/apache/mime.types",
    "/etc/httpd/conf/mime.types",
];

#[derive(Default)]
struct MimeTable {
    exact: HashMap<String, String>,
    lower: HashMap<String, String>,
}

impl MimeTable {
    /// Go's `setExtensionType`: a text type without a charset gets UTF-8.
    fn set(&mut self, ext: &str, mime: &str) {
        let mut mime = mime.to_owned();
        if mime.starts_with("text/") && !mime.to_lowercase().contains("charset=") {
            mime = format!("{}; charset=utf-8", mime.to_lowercase());
        }
        self.exact.insert(ext.to_owned(), mime.clone());
        self.lower.insert(ext.to_lowercase(), mime);
    }

    /// Go's `loadMimeGlobsFile`; false when the file can't be read.
    fn load_globs(&mut self, path: &str) -> bool {
        let Ok(text) = std::fs::read_to_string(path) else {
            return false;
        };
        for line in text.lines() {
            // weight:mimetype:glob[:morefields...]
            let fields: Vec<&str> = line.split(':').collect();
            if fields.len() < 3 || fields[0].is_empty() || fields[2].len() < 3 {
                continue;
            }
            if fields[0].starts_with('#') || !fields[2].starts_with("*.") {
                continue;
            }
            let ext = &fields[2][1..];
            if ext.contains(['?', '*', '[']) || self.exact.contains_key(ext) {
                // A glob, not a bare extension; or seen already (the file
                // is in weight order, so the first entry wins).
                continue;
            }
            self.set(ext, fields[1]);
        }
        true
    }

    /// Go's `loadMimeFile`: later entries override earlier ones.
    fn load_types(&mut self, path: &str) {
        let Ok(text) = std::fs::read_to_string(path) else {
            return;
        };
        for line in text.lines() {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() <= 1 || fields[0].starts_with('#') {
                continue;
            }
            for ext in &fields[1..] {
                if ext.starts_with('#') {
                    break;
                }
                self.set(&format!(".{ext}"), fields[0]);
            }
        }
    }
}

static MIME_TABLE: LazyLock<MimeTable> = LazyLock::new(|| {
    let mut t = MimeTable::default();
    for (ext, mime) in BUILTIN_MIME_TYPES {
        t.exact.insert((*ext).to_owned(), (*mime).to_owned());
        t.lower.insert((*ext).to_owned(), (*mime).to_owned());
    }
    if !MIME_GLOBS.iter().any(|p| t.load_globs(p)) {
        for p in MIME_TYPE_FILES {
            t.load_types(p);
        }
    }
    t
});

/// Go's `mime.TypeByExtension`, including the host's MIME database: "" when
/// the extension is unknown.
fn type_by_extension(ext: &str) -> String {
    let t = &*MIME_TABLE;
    t.exact
        .get(ext)
        .or_else(|| t.lower.get(&ext.to_lowercase()))
        .cloned()
        .unwrap_or_default()
}

#[cfg(test)]
#[path = "files_tests.rs"]
mod tests;
