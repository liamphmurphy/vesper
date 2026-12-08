//! Tests of `zip_attachment.go` (Go `zip_attachment_test.go`), plus hostile
//! archives: unsafe paths, size bombs, encrypted and repeated entries.

use std::io::Write as _;

use super::*;

const SYMLINK: u32 = 0o120777;

/// One entry of a hand-built stored archive.
struct Entry<'a> {
    name: &'a [u8],
    body: Vec<u8>,
    /// The Unix file mode kept in the external attributes; `None` for a
    /// plain file.
    mode: Option<u32>,
    flags: u16,
}

fn entry<'a>(name: &'a str, body: &str) -> Entry<'a> {
    Entry {
        name: name.as_bytes(),
        body: body.as_bytes().to_vec(),
        mode: None,
        flags: 0,
    }
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// A stored (uncompressed) archive: lets a test repeat a name, set any mode
/// or flag, which a writer library refuses.
fn make_zip(entries: &[Entry<'_>]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for e in entries {
        let offset = out.len() as u32;
        let crc = crc32(&e.body);
        let len = e.body.len() as u32;
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&e.flags.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // stored
        out.extend_from_slice(&0u16.to_le_bytes()); // time
        out.extend_from_slice(&33u16.to_le_bytes()); // date: 1980-01-01
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(e.name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(e.name);
        out.extend_from_slice(&e.body);

        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&((3u16 << 8) | 20).to_le_bytes()); // made by Unix
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&e.flags.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&33u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&len.to_le_bytes());
        central.extend_from_slice(&len.to_le_bytes());
        central.extend_from_slice(&(e.name.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        let external = match e.mode {
            Some(m) => m << 16,
            None if e.name.ends_with(b"/") => (0o040755u32 << 16) | 0x10,
            None => 0o100644u32 << 16,
        };
        central.extend_from_slice(&external.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(e.name);
    }
    let cd_offset = out.len() as u32;
    let cd_len = central.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_len.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn names(files: &[ZipFile]) -> Vec<&str> {
    files.iter().map(|f| f.name.as_str()).collect()
}

fn reasons(c: &ZipContents) -> std::collections::HashMap<String, String> {
    c.skipped
        .iter()
        .map(|s| (s.name.clone(), s.reason.clone()))
        .collect()
}

#[test]
fn keeps_files_and_names_what_it_skips() {
    let big = "x".repeat(MAX_ZIP_FILE_BYTES + 1);
    let body = make_zip(&[
        entry("src/", ""), // directory
        entry("src/main.go", "package main"),
        entry("README.md", "# hi"),
        entry("__MACOSX/._README.md", "junk"),
        entry("docs/.DS_Store", "junk"),
        entry("../escape.txt", "no"),
        entry("/abs.txt", "no"),
        entry("a/../../up.txt", "no"),
        entry("C:/win.txt", "no"),
        entry("win\\path\\file.txt", "backslashes become folders"),
        entry("./dot/./file.txt", "cleaned"),
        Entry {
            mode: Some(SYMLINK),
            ..entry("link", "src/main.go")
        },
        entry("big.bin", &big),
        entry("./README.md", "again"), // the same name once cleaned
    ]);
    let got = read_zip(&body).unwrap();
    assert_eq!(
        names(&got.files),
        [
            "src/main.go",
            "README.md",
            "win/path/file.txt",
            "dot/file.txt"
        ]
    );
    assert_eq!(got.files[0].body, b"package main");
    let r = reasons(&got);
    for (name, reason) in [
        ("../escape.txt", "unsafe path"),
        ("/abs.txt", "unsafe path"),
        ("a/../../up.txt", "unsafe path"),
        ("C:/win.txt", "unsafe path"),
        ("link", "not a regular file"),
        ("big.bin", "over 5 MB"),
        ("README.md", "duplicate name"),
    ] {
        assert_eq!(
            r.get(name).map(String::as_str),
            Some(reason),
            "{name}: {r:?}"
        );
    }
    assert_eq!(got.skipped.len(), 7);
}

#[test]
fn stops_at_the_file_and_total_limits() {
    let many: Vec<String> = (0..MAX_ZIP_FILES + 3)
        .map(|i| {
            format!(
                "f{}{}.txt",
                (b'a' + (i % 26) as u8) as char,
                "_".repeat(i / 26)
            )
        })
        .collect();
    let entries: Vec<Entry> = many.iter().map(|n| entry(n, "x")).collect();
    let got = read_zip(&make_zip(&entries)).unwrap();
    assert_eq!(got.files.len(), MAX_ZIP_FILES);
    assert_eq!(got.skipped.len(), 3);
    assert_eq!(got.skipped[0].reason, "more than 200 files");

    let chunk = "a".repeat(MAX_ZIP_FILE_BYTES);
    let big: Vec<String> = (0..MAX_ZIP_TOTAL_BYTES / MAX_ZIP_FILE_BYTES + 2)
        .map(|i| format!("{}.txt", (b'a' + i as u8) as char))
        .collect();
    let entries: Vec<Entry> = big.iter().map(|n| entry(n, &chunk)).collect();
    let got = read_zip(&make_zip(&entries)).unwrap();
    assert_eq!(got.files.len(), MAX_ZIP_TOTAL_BYTES / MAX_ZIP_FILE_BYTES);
    assert_eq!(got.skipped.len(), 2);
    assert_eq!(got.skipped[0].reason, "over the 50 MB total");
}

#[test]
fn names_only_the_first_skips_and_counts_the_rest() {
    let names: Vec<String> = (0..MAX_ZIP_SKIPPED + 5)
        .map(|i| format!("../x{i}"))
        .collect();
    let entries: Vec<Entry> = names.iter().map(|n| entry(n, "no")).collect();
    let got = read_zip(&make_zip(&entries)).unwrap();
    assert!(got.files.is_empty());
    assert_eq!(got.skipped.len(), MAX_ZIP_SKIPPED);
    assert_eq!(got.more, 5);
}

#[test]
fn skips_encrypted_entries_without_reading_them() {
    let body = make_zip(&[
        Entry {
            flags: 1,
            ..entry("secret.txt", "not really ciphertext")
        },
        entry("ok.txt", "fine"),
    ]);
    let got = read_zip(&body).unwrap();
    assert_eq!(names(&got.files), ["ok.txt"]);
    assert_eq!(
        reasons(&got).get("secret.txt").map(String::as_str),
        Some("encrypted")
    );
}

#[test]
fn skips_control_characters_and_invalid_utf8_names() {
    let body = make_zip(&[
        entry("nul\0byte.txt", "no"),
        entry("new\nline.txt", "no"),
        Entry {
            name: b"bad\xff\xfe.txt/../x",
            ..entry("", "no")
        },
        entry("fine.txt", "yes"),
    ]);
    let got = read_zip(&body).unwrap();
    assert_eq!(names(&got.files), ["fine.txt"]);
    assert!(got.skipped.iter().all(|s| s.reason == "unsafe path"));
    assert!(
        got.skipped.iter().any(|s| s.name == "bad?.txt/../x"),
        "{:?}",
        got.skipped
    );
}

#[test]
fn a_size_bomb_is_skipped_by_its_declared_size() {
    // 6 MB of zeros deflates to a few KB; the entry is refused unread.
    let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    w.start_file("bomb.bin", opts).unwrap();
    w.write_all(&vec![0u8; MAX_ZIP_FILE_BYTES + 1024 * 1024])
        .unwrap();
    w.start_file("ok.txt", opts).unwrap();
    w.write_all(b"fine").unwrap();
    let body = w.finish().unwrap().into_inner();
    assert!(body.len() < 100_000, "{}", body.len());
    let got = read_zip(&body).unwrap();
    assert_eq!(names(&got.files), ["ok.txt"]);
    assert_eq!(got.skipped[0].reason, "over 5 MB");
}

#[test]
fn reads_compressed_entries() {
    let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    w.start_file("dir/a.txt", opts).unwrap();
    w.write_all(&b"hello ".repeat(1000)).unwrap();
    let body = w.finish().unwrap().into_inner();
    let got = read_zip(&body).unwrap();
    assert_eq!(names(&got.files), ["dir/a.txt"]);
    assert_eq!(got.files[0].body.len(), 6000);
}

#[test]
fn refuses_an_archive_that_repeats_a_raw_name() {
    let body = make_zip(&[entry("a.txt", "one"), entry("a.txt", "two")]);
    assert!(read_zip(&body).is_err());
    assert!(validate_zip(Cursor::new(&body)).is_err());
}

#[test]
fn rejects_what_is_not_a_zip() {
    assert!(read_zip(b"PK\x03\x04 but not really").is_err());
    assert!(read_zip(b"").is_err());
}

#[test]
fn validates_a_zip() {
    let ok = make_zip(&[entry("a.txt", "x")]);
    assert!(validate_zip(Cursor::new(&ok)).is_ok());
    let only_dir = make_zip(&[entry("dir/", "")]);
    assert!(validate_zip(Cursor::new(&only_dir)).is_err());
    let trunc = &ok[..ok.len() / 2];
    assert!(validate_zip(Cursor::new(trunc)).is_err());
}

#[test]
fn zip_entry_names() {
    for (raw, want) in [
        ("a/b.txt", Some("a/b.txt")),
        ("./a//b.txt", Some("a/b.txt")),
        ("a\\b\\c.txt", Some("a/b/c.txt")),
        ("a/", Some("a")),
        ("", None),
        ("/etc/passwd", None),
        ("\\windows\\x", None),
        ("a/../b", None),
        ("..", None),
        ("C:\\x", None),
        ("c:", None),
        ("tab\tname", None),
        (".", None),
        ("./", None),
    ] {
        assert_eq!(zip_entry_name(raw).as_deref(), want, "{raw:?}");
    }
    let long = format!("{}.txt", "n".repeat(300));
    let cleaned = zip_entry_name(&long).unwrap();
    assert!(cleaned.len() <= 200 && cleaned.ends_with(".txt"));
}

#[test]
fn archive_metadata_is_recognised() {
    assert!(is_archive_metadata("__MACOSX/x"));
    assert!(is_archive_metadata("a/b/.DS_Store"));
    assert!(is_archive_metadata(".DS_Store"));
    assert!(!is_archive_metadata("a/.DS_Store.txt"));
    assert!(is_zip_name("Project.ZIP"));
}
