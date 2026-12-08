//! Tests of `mp4.go` (Go `mp4_test.go`).

use super::*;

fn mp4_box(typ: &str, payload: &[&[u8]]) -> Vec<u8> {
    let n = 8 + payload.iter().map(|p| p.len()).sum::<usize>();
    let mut b = (n as u32).to_be_bytes().to_vec();
    b.extend_from_slice(typ.as_bytes());
    for p in payload {
        b.extend_from_slice(p);
    }
    b
}

fn u32b(v: u32) -> Vec<u8> {
    v.to_be_bytes().to_vec()
}

fn cat(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

/// An MP4's box skeleton: an audio track first, then the video track, with
/// mdat before moov (no faststart) when `late` is set.
fn test_mp4(codec: &str, mvhd_v1: bool, late: bool) -> Vec<u8> {
    let mut mvhd = if mvhd_v1 {
        let mut m = vec![1, 0, 0, 0];
        m.extend_from_slice(&[0; 16]);
        m.extend(u32b(600));
        m.extend_from_slice(&[0; 4]);
        m.extend(u32b(9000)); // 15 s
        m
    } else {
        cat(&[&[0; 12], &u32b(1000), &u32b(15000)])
    };
    mvhd.extend_from_slice(&[0; 80]);
    let trak = |handler: &str, w: u32, h: u32, fourcc: &str| {
        let tkhd = cat(&[&[0; 76], &u32b(w << 16), &u32b(h << 16)]);
        let hdlr = cat(&[&[0; 8], handler.as_bytes(), &[0; 13]]);
        let stsd = cat(&[&[0; 4], &u32b(1), &mp4_box(fourcc, &[&[0; 78]])]);
        mp4_box(
            "trak",
            &[
                &mp4_box("tkhd", &[&tkhd]),
                &mp4_box(
                    "mdia",
                    &[
                        &mp4_box("hdlr", &[&hdlr]),
                        &mp4_box("minf", &[&mp4_box("stbl", &[&mp4_box("stsd", &[&stsd])])]),
                    ],
                ),
            ],
        )
    };
    let moov = mp4_box(
        "moov",
        &[
            &mp4_box("mvhd", &[&mvhd]),
            &trak("soun", 0, 0, "mp4a"),
            &trak("vide", 1920, 1080, codec),
        ],
    );
    let ftyp = mp4_box("ftyp", &[b"isom", &u32b(512), b"isomavc1"]);
    let mdat = mp4_box("mdat", &[&[0; 100]]);
    if late {
        cat(&[&ftyp, &mdat, &moov])
    } else {
        cat(&[&ftyp, &moov, &mdat])
    }
}

#[test]
fn reads_video_info() {
    for (name, file, codec) in [
        ("faststart h264", test_mp4("avc1", false, false), "H.264"),
        (
            "moov at the end, mvhd v1",
            test_mp4("hvc1", true, true),
            "H.265",
        ),
        (
            "unknown codec keeps its code",
            test_mp4("abcd", false, false),
            "abcd",
        ),
    ] {
        let info = read_video_info(&file, file.len() as i64).unwrap();
        assert_eq!(info.codec, codec, "{name}");
        assert_eq!(info.duration_ms, 15000, "{name}");
        assert_eq!((info.width, info.height), (1920, 1080), "{name}");
    }
    assert!(matches!(
        read_video_info(&b"\x1aE\xdf\xa3 webm"[..], 9),
        Err(Mp4Error::NotMp4)
    ));
    // A box claiming more than the file holds is an error, not a panic.
    let mut bad = test_mp4("avc1", false, false);
    let at = bad.len() - 108;
    bad[at..at + 4].copy_from_slice(&(1u32 << 30).to_be_bytes());
    assert!(read_video_info(&bad, bad.len() as i64).is_err());
}

#[test]
fn hostile_box_sizes_are_errors() {
    // A 64-bit size that overflows i64 must not wrap into a valid box.
    let mut f = mp4_box("ftyp", &[b"isom", &u32b(0)]);
    f.extend_from_slice(&1u32.to_be_bytes());
    f.extend_from_slice(b"moov");
    f.extend_from_slice(&u64::MAX.to_be_bytes());
    assert!(read_video_info(&f, f.len() as i64).is_err());
    // A file ending mid-header.
    let short = mp4_box("ftyp", &[b"isom", &u32b(0)]);
    let mut cut = short.clone();
    cut.extend_from_slice(&[0, 0, 0, 9, b'm']);
    assert!(read_video_info(&cut, cut.len() as i64).is_err());
    // No moov at all.
    assert!(matches!(
        read_video_info(&short, short.len() as i64),
        Err(Mp4Error::Invalid(_))
    ));
}
