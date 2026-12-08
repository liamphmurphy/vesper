use std::io::Cursor;

use super::*;

/// A stored (uncompressed) zip holding `contents of <name>` per name, the
/// way Go's `zip.Writer` lays one out; names ending in `/` are directories.
fn zip_of(names: &[String]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for name in names {
        let data = if name.ends_with('/') {
            Vec::new()
        } else {
            format!("contents of {name}").into_bytes()
        };
        let offset = out.len() as u32;
        let len = data.len() as u32;
        out.extend_from_slice(b"PK\x03\x04");
        out.extend_from_slice(&[20, 0, 0, 0, 0, 0, 0, 0, 0, 0]); // version, flags, method, time, date
        out.extend_from_slice(&0u32.to_le_bytes()); // CRC-32 (unchecked here)
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&data);

        central.extend_from_slice(b"PK\x01\x02");
        central.extend_from_slice(&[20, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0]); // made by, needed, flags, method, time, date
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&len.to_le_bytes());
        central.extend_from_slice(&len.to_le_bytes());
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&[0; 8]); // extra, comment, disk, internal attrs
        central.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let dir_offset = out.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(b"PK\x05\x06");
    out.extend_from_slice(&[0; 4]);
    let n = (names.len() as u16).to_le_bytes();
    out.extend_from_slice(&n);
    out.extend_from_slice(&n);
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&dir_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

fn preview(name: &str, data: &[u8]) -> FilePreview {
    build_file_preview(name, &mut Cursor::new(data), data.len() as u64).unwrap()
}

#[test]
fn file_type_refuses_executables_by_name_and_by_content() {
    let cases: &[(&str, &[u8])] = &[
        ("setup.exe", b"whatever"),
        ("disk.iso", b"x"),
        ("app.dmg", b"x"),
        ("tool.jar", b"x"),
        ("notes.txt", b"MZ\x90\x00\x03"), // a Windows executable renamed
        ("data.bin", b"\x7fELF\x02\x01\x01"), // ELF
        ("photo.png", &[0xcf, 0xfa, 0xed, 0xfe, 7]), // Mach-O
    ];
    for (name, head) in cases {
        assert!(file_type(name, head).is_err(), "{name} was accepted");
    }
}

#[test]
fn file_type_keeps_code_data_and_office_files() {
    for (name, want) in [
        ("render.py", "text/plain; charset=utf-8"),
        ("run.sh", "text/plain; charset=utf-8"), // a script is code, not an installer
        ("q3.csv", "text/csv"),
        (
            "a.xlsx",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        ),
        ("deck.pdf", "application/pdf"),
        ("proj.zip", "application/zip"),
        ("README", "text/plain; charset=utf-8"),
        ("weird.xyz12", "application/octet-stream"),
    ] {
        let head: &[u8] = if name == "weird.xyz12" {
            &[1, 2, 3, 0, 4]
        } else {
            b"print('hi')\n"
        };
        assert_eq!(file_type(name, head).as_deref(), Ok(want), "{name}");
    }
}

/// An uploaded .html must never come back as a page: it's described as text
/// and served as a download.
#[test]
fn file_type_never_calls_anything_html() {
    let got = file_type("page.html", b"<script>alert(1)</script>").unwrap();
    assert!(!got.contains("html"), "{got}");
    let got = file_type("page.bin", b"<!DOCTYPE html><html>").unwrap();
    assert!(!got.contains("html"), "sniffed HTML survived: {got}");
}

#[test]
fn zip_preview_lists_entries_without_extracting() {
    let p = preview("proj.zip", &zip_of(&names(&["a.py", "src/b.py", "docs/"])));
    assert_eq!(p.kind, "zip");
    assert_eq!((p.total, p.entries.len()), (2, 2));
    assert_eq!(p.entries[1].name, "src/b.py");
    assert_eq!(file_detail(&p), "2 files");
    assert_eq!(p.entries[0].size, "contents of a.py".len() as i64);
}

#[test]
fn zip_preview_caps_the_list_but_counts_everything() {
    let list: Vec<String> = (0..FILE_PREVIEW_ENTRIES + 30)
        .map(|i| format!("f{i:03}.txt"))
        .collect();
    let p = preview("big.zip", &zip_of(&list));
    assert_eq!(p.total, list.len());
    assert_eq!(p.entries.len(), FILE_PREVIEW_ENTRIES);
    assert!(p.truncated);
}

#[test]
fn a_corrupt_zip_is_stored_with_nothing_to_list() {
    let p = preview("broken.zip", b"PK\x03\x04 not really");
    assert_eq!(p.kind, "none");
    assert_eq!(file_detail(&p), "");
}

#[test]
fn table_preview_shows_the_first_rows_and_counts_all() {
    let mut b = String::from("id,name,amount\n");
    for i in 1..=1204 {
        b.push_str(&format!("{i},\"Name, {i}\",{i}.50\n"));
    }
    let p = preview("payouts.csv", b.as_bytes());
    assert_eq!(p.kind, "table");
    assert_eq!((p.total, p.rows.len()), (1205, FILE_PREVIEW_ROWS));
    assert!(p.truncated);
    assert_eq!(
        p.rows[1][1], "Name, 1",
        "quoted comma split: {:?}",
        p.rows[1]
    );
    assert_eq!(file_detail(&p), "1,205 rows · 3 columns");
}

#[test]
fn tsv_and_ragged_rows_still_preview() {
    let p = preview("t.tsv", b"a\tb\n1\t2\t3\n");
    assert_eq!(p.kind, "table");
    assert_eq!(p.total, 2);
    assert_eq!(p.rows[1].len(), 3);
}

#[test]
fn csv_follows_go_lazy_quotes() {
    let p = preview(
        "q.csv",
        b"a \"b\" c,\"x\"\"y\",\"z\"w\"\n\n\"multi\nline\",end\r\n\"open",
    );
    assert_eq!(
        p.rows,
        vec![
            vec!["a \"b\" c".to_owned(), "x\"y".to_owned(), "z\"w".to_owned()],
            vec!["multi\nline".to_owned(), "end".to_owned()],
            vec!["open".to_owned()],
        ]
    );
    assert!(!p.truncated);
}

#[test]
fn text_preview_shows_the_first_lines_and_counts_all() {
    let b: String = (1..=312).map(|i| format!("line {i}\r\n")).collect();
    let p = preview("render.py", b.as_bytes());
    assert_eq!(p.kind, "text");
    assert_eq!((p.total, p.lines.len()), (312, FILE_PREVIEW_LINES));
    assert!(p.truncated);
    assert_eq!(p.lines[0], "line 1");
    assert_eq!(file_detail(&p), "312 lines");
}

/// A text file bigger than the preview still reports its true line count.
#[test]
fn text_preview_counts_lines_past_the_read_limit() {
    let line = format!("{}\n", "x".repeat(99));
    let n = (MAX_PREVIEW_BYTES / 100) as usize + 5000;
    let p = preview("big.log", line.repeat(n).as_bytes());
    assert_eq!(p.total, n);
    assert!(p.truncated);
}

#[test]
fn binary_and_office_files_have_no_preview() {
    for name in ["a.xlsx", "d.pdf", "x.bin"] {
        let p = preview(name, &[0, 1, 2, 0, 3]);
        assert_eq!(p.kind, "none", "{name}");
        assert_eq!(file_detail(&p), "", "{name}");
    }
    let p = preview("empty.txt", &[]);
    assert!(p.kind == "none" || p.total <= 1, "empty file: {p:?}");
}

#[test]
fn count_words_ignores_markdown_marks() {
    for (text, want) in [
        ("", "0 words"),
        ("# Launch notes\n", "2 words"),
        ("- one\n- two\n---\n> three", "3 words"),
        ("word", "1 word"),
    ] {
        assert_eq!(count_words(text), want, "{text:?}");
    }
    assert_eq!(count_of(14, "slide"), "14 slides");
}

#[test]
fn export_key_addresses_content_and_source() {
    let (ws, user, source) = (Uuid::nil(), Uuid::nil(), Uuid::nil());
    let key = export_key(ws, user, source, b"abc");
    assert_eq!(
        key,
        format!(
            "library-exports/{ws}/{user}/{source}-ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        )
    );
}

#[test]
fn detect_content_type_follows_go_sniffing() {
    for (data, want) in [
        (&b"  <HTML><body>"[..], "text/html; charset=utf-8"),
        (b"<?xml version", "text/xml; charset=utf-8"),
        (b"%PDF-1.4", "application/pdf"),
        (b"\x89PNG\r\n\x1a\nxxxx", "image/png"),
        (b"RIFF\x00\x00\x00\x00WEBPVP8 ", "image/webp"),
        (
            b"\x00\x00\x00\x18ftypmp42\x00\x00\x00\x00mp42isom",
            "video/mp4",
        ),
        (b"PK\x03\x04", "application/zip"),
        (b"plain words", "text/plain; charset=utf-8"),
        (b"\x01\x02", "application/octet-stream"),
        (b"", "text/plain; charset=utf-8"),
    ] {
        assert_eq!(detect_content_type(data), want, "{data:?}");
    }
}

#[test]
fn go_ext_takes_the_final_elements_suffix() {
    assert_eq!(go_ext("a/b.tar.gz"), ".gz");
    assert_eq!(go_ext("dir.d/file"), "");
    assert_eq!(go_ext("README"), "");
}
