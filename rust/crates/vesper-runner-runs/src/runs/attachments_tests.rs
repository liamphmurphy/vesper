use super::*;

#[test]
fn chat_attachment_name_strips_directories_and_controls() {
    let long = format!("{}.txt", "x".repeat(300));
    let long_want = format!("{}.txt", "x".repeat(251));
    for (input, want) in [
        ("report.pdf", "report.pdf"),
        ("../../etc/passwd", "passwd"),
        (r"C:\Users\me\a b.csv", "a b.csv"),
        (" notes\x00.md ", "notes.md"),
        ("..", ""),
        ("dir/", "dir"),
        (long.as_str(), long_want.as_str()),
    ] {
        assert_eq!(chat_attachment_name(input), want, "{input:?}");
    }
}

#[test]
fn chat_attachment_type_checks_extension_and_bytes() {
    let png: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR";
    let pdf: &[u8] = b"%PDF-1.7\n";
    let cases: &[(&str, i64, &[u8], &str)] = &[
        ("a.png", 10, png, "image/png"),
        ("a.PDF", 10, pdf, "application/pdf"),
        ("a.csv", 10, b"a,b\n1,2\n", "text/csv; charset=utf-8"),
        (
            "a.md",
            10,
            "# Hi ünïcode".as_bytes(),
            "text/markdown; charset=utf-8",
        ),
        (
            "README.md",
            10,
            br#"<p align="center">logo</p>"#,
            "text/markdown; charset=utf-8",
        ),
        ("cut.txt", 10, b"ab\xc3", "text/plain; charset=utf-8"), // cut at the sniff limit
        ("a.json", 10, br#"{"a":1}"#, "application/json"),
        ("a.png", 10, pdf, ""),                    // renamed PDF
        ("a.txt", 10, &[0, 1, 2, 0xff, 0xfe], ""), // binary as text
        ("a.zip", 10, b"PK\x03\x04", ""),
        ("bad.txt", 10, b"ab\xff\xfe", ""),
        ("a.svg", 10, b"<svg/>", ""),
        ("a.txt", 0, b"", ""),
        ("a.txt", MAX_CHAT_ATTACHMENT_BYTES + 1, b"x", ""),
        ("", 10, b"x", ""),
    ];
    for (name, size, head, want) in cases {
        let got = chat_attachment_type(name, *size, head);
        if want.is_empty() {
            assert!(got.is_err(), "{name} ({size} bytes) accepted as {got:?}");
        } else {
            assert_eq!(got.ok(), Some(*want), "{name}");
        }
    }
}

#[test]
fn chat_upload_type_takes_zips() {
    assert_eq!(
        chat_upload_type("a.ZIP", 10, b"PK\x03\x04rest").ok(),
        Some(CHAT_ATTACHMENT_ZIP_TYPE)
    );
    assert!(chat_upload_type("a.zip", 10, b"not a zip").is_err());
    assert!(chat_upload_type("a.zip", 0, b"PK\x03\x04").is_err());
}

#[test]
fn chat_attachment_disk_name_keeps_extension_and_boundaries() {
    let long = format!("{}.pdf", "é".repeat(150)); // 304 bytes
    let got = chat_attachment_disk_name(&long);
    assert!(
        got.len() <= 200 && got.ends_with(".pdf"),
        "got {} bytes {got:?}",
        got.len()
    );
    assert_eq!(chat_attachment_disk_name("a.txt"), "a.txt");
}

#[test]
fn check_chat_attachment_quota_refuses_past_the_cap() {
    assert!(check_chat_attachment_quota(MAX_CHAT_ATTACHMENT_STORAGE_BYTES - 10, 10).is_ok());
    match check_chat_attachment_quota(MAX_CHAT_ATTACHMENT_STORAGE_BYTES - 10, 11) {
        Err(AppError::Invalid { field, .. }) => assert_eq!(field, "file"),
        other => panic!("over the cap: {other:?}"),
    }
}

#[test]
fn generated_image_type_keeps_inline_formats_only() {
    assert_eq!(
        generated_image_type(b"\x89PNG\r\n\x1a\n"),
        Some("image/png")
    );
    assert_eq!(generated_image_type(b"GIF89a..."), Some("image/gif"));
    assert_eq!(generated_image_type(b"%PDF-1.7"), None);
}

#[test]
fn chat_attachment_key_is_scoped_to_workspace_and_user() {
    let (ws, user) = (Uuid::new_v4(), Uuid::new_v4());
    let key = chat_attachment_key(ws, user);
    assert!(key.starts_with(&format!("chat-attachments/{ws}/{user}/")));
    assert_ne!(key, chat_attachment_key(ws, user));
}
