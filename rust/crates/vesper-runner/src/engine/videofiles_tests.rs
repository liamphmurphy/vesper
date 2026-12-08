use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::Command;

use tokio::io::AsyncReadExt;
use vesper_guest_proto::ExecExit;

use super::*;
use crate::engine::microvm_backend::MicroVm;
use crate::engine::microvm_backend::tests::test_cfg;
use crate::engine::test_guest::{GuestReply, scripted_driver};

const TEST_VIDEO_DIR: &str = ".vesper-run/videos/0193c3d4-0000-7000-8000-000000000001";

/// A job directory with the files a renderer writes, plus what must never be
/// read: a link out of the workspace, a hidden file, an oversized frame and a
/// file the runner doesn't copy.
fn video_fixture(ws: &Path) {
    let outside = tempfile::tempdir().expect("tempdir");
    let secret = outside.path().join("secret.jpg");
    std::fs::write(&secret, "secret").expect("write");
    // The directory outlives this fn through the link's target only; keep it.
    let secret = outside.keep().join("secret.jpg");
    let dir = ws.join(TEST_VIDEO_DIR);
    for sub in ["stills", "strip"] {
        std::fs::create_dir_all(dir.join(sub)).expect("mkdir");
    }
    for (name, body) in [
        ("progress.json", r#"{"frames_done":1}"#),
        ("preview.jpg", "P"),
        ("poster.jpg", "O"),
        ("notes.txt", "N"),
        ("stills/0.png", "S0"),
        ("stills/.hidden.png", "H"),
        ("strip/3.jpg", "C3"),
    ] {
        std::fs::write(dir.join(name), body).expect("write");
    }
    std::fs::write(
        dir.join("strip/4.jpg"),
        vec![0u8; VIDEO_MAX_FRAME_BYTES as usize + 1],
    )
    .expect("write");
    symlink(&secret, dir.join("strip/5.jpg")).expect("symlink");
    std::fs::write(ws.join("render.py"), "print(1)\n").expect("write");
}

fn video_paths(files: &[VideoFile]) -> Vec<String> {
    let prefix = format!("{TEST_VIDEO_DIR}/");
    let mut out: Vec<String> = files
        .iter()
        .map(|f| f.path.strip_prefix(&prefix).unwrap_or(&f.path).to_string())
        .collect();
    out.sort();
    out
}

fn want_video_paths() -> Vec<String> {
    [
        "poster.jpg",
        "preview.jpg",
        "progress.json",
        "render.py",
        "stills/0.png",
        "strip/3.jpg",
    ]
    .map(String::from)
    .to_vec()
}

/// The host reader takes only the files a renderer reports through, never a
/// link, hidden or oversized file, and skips what it already copied.
#[tokio::test]
async fn local_read_video_files() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let l = Fake::new(tmp.path());
    let ws = std::path::PathBuf::from(Backend::workspace_dir(&l, "run"));
    std::fs::create_dir_all(&ws).expect("mkdir");
    video_fixture(&ws);
    let mut req = VideoFilesRequest {
        dir: TEST_VIDEO_DIR.into(),
        script: "render.py".into(),
        known: HashMap::new(),
    };
    let files = l.read_video_files("run", &req).expect("read");
    assert_eq!(video_paths(&files), want_video_paths());
    for f in &files {
        req.known.insert(f.path.clone(), f.stamp.clone());
    }
    let again = l.read_video_files("run", &req).expect("read");
    assert!(
        again.is_empty(),
        "re-read unchanged files {:?}",
        video_paths(&again)
    );
    // A script outside the workspace is refused by the root.
    req.script = "../../outside.py".into();
    req.known.clear();
    if let Ok(files) = l.read_video_files("run", &req) {
        assert!(
            files.iter().all(|f| f.path != "../../outside.py"),
            "read outside the workspace"
        )
    }

    std::fs::write(ws.join(TEST_VIDEO_DIR).join("video.mp4"), "MP4").expect("write");
    let (mut f, size) = l
        .open_workspace_file("run", &format!("{TEST_VIDEO_DIR}/video.mp4"), 1 << 20)
        .expect("open");
    assert_eq!(size, 3);
    let mut b = Vec::new();
    f.read_to_end(&mut b).await.expect("read");
    assert_eq!(b, b"MP4");
    let missing = l.open_workspace_file("run", &format!("{TEST_VIDEO_DIR}/missing.mp4"), 1 << 20);
    assert_eq!(
        missing.err().map(|e| e.kind()),
        Some(io::ErrorKind::NotFound)
    );
    assert!(
        l.open_workspace_file("run", &format!("{TEST_VIDEO_DIR}/video.mp4"), 2)
            .is_err(),
        "over the limit"
    );
    assert!(
        l.open_workspace_file("run", TEST_VIDEO_DIR, 1 << 20)
            .is_err(),
        "a directory isn't a regular file"
    );
}

/// The script a start-only backend (Docker) runs applies the same rules.
#[test]
fn video_files_script_and_tar() {
    let ws = tempfile::tempdir().expect("tempdir");
    video_fixture(ws.path());
    let run = |known: &HashMap<String, String>| -> Vec<VideoFile> {
        let req = VideoFilesRequest {
            dir: TEST_VIDEO_DIR.into(),
            script: "render.py".into(),
            known: known.clone(),
        };
        let mut cmd = Command::new("sh");
        cmd.args([
            "-c",
            &video_files_script(),
            "video-files",
            &req.dir,
            &req.script,
        ])
        .current_dir(ws.path());
        for (p, s) in known {
            cmd.arg(format!("{p}={s}"));
        }
        let o = cmd.output().expect("run");
        let stderr = String::from_utf8_lossy(&o.stderr).into_owned();
        assert!(o.status.success(), "{stderr}");
        let mut stamps = HashMap::new();
        for line in stderr.lines() {
            let parts: Vec<&str> = line.splitn(3, '\t').collect();
            if parts.len() == 3 && parts[0] == "stamp" {
                stamps.insert(parts[1].to_string(), parts[2].to_string());
            }
        }
        parse_video_files_tar(&o.stdout, &req, &stamps).expect("parse")
    };
    let files = run(&HashMap::new());
    assert_eq!(video_paths(&files), want_video_paths());
    let mut known = HashMap::new();
    for f in &files {
        assert!(!f.stamp.is_empty(), "{} has no stamp", f.path);
        known.insert(f.path.clone(), f.stamp.clone());
    }
    let again = run(&known);
    assert!(
        again.is_empty(),
        "re-read unchanged files {:?}",
        video_paths(&again)
    );
}

/// The streamed-file script reports a missing file apart from other failures.
#[test]
fn workspace_file_script() {
    let ws = tempfile::tempdir().expect("tempdir");
    std::fs::write(ws.path().join("v.mp4"), "MP4").expect("write");
    let o = Command::new("sh")
        .args(["-c", WORKSPACE_FILE_SCRIPT, "workspace-file", "v.mp4"])
        .current_dir(ws.path())
        .output()
        .expect("run");
    assert!(o.status.success());
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert_eq!(out.split('\n').next().map(str::trim), Some("3"));
    assert!(out.ends_with("MP4"), "{out:?}");
    let o = Command::new("sh")
        .args(["-c", WORKSPACE_FILE_SCRIPT, "workspace-file", "missing.mp4"])
        .current_dir(ws.path())
        .output()
        .expect("run");
    assert_eq!(o.status.code(), Some(3));
}

fn tar_header(name: &str, typeflag: u8, size: usize) -> Vec<u8> {
    let mut h = vec![0u8; 512];
    h[..name.len()].copy_from_slice(name.as_bytes());
    h[100..108].copy_from_slice(b"0000644\0");
    h[124..136].copy_from_slice(format!("{size:011o}\0").as_bytes());
    h[156] = typeflag;
    h[257..263].copy_from_slice(b"ustar\0");
    h[148..156].copy_from_slice(b"        ");
    let sum: u32 = h.iter().map(|&c| u32::from(c)).sum();
    h[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    h
}

fn tar_file(out: &mut Vec<u8>, name: &str, typeflag: u8, body: &[u8]) {
    out.extend(tar_header(name, typeflag, body.len()));
    out.extend(body);
    out.resize(out.len().div_ceil(512) * 512, 0);
}

/// The tar stream is untrusted: entries outside the request, links, oversize
/// files and bad headers are never returned.
#[test]
fn tar_parsing_checks_every_header_again() {
    let req = VideoFilesRequest {
        dir: "job".into(),
        script: "render.py".into(),
        known: HashMap::new(),
    };
    let mut t = Vec::new();
    tar_file(&mut t, "render.py", b'0', b"x");
    tar_file(&mut t, "job/progress.json", 0, b"{}");
    tar_file(&mut t, "job/notes.txt", b'0', b"no");
    tar_file(&mut t, "/etc/passwd", b'0', b"no");
    tar_file(&mut t, "job/preview.jpg", b'2', b"");
    tar_file(&mut t, "job/./stills/../stills/0.png", b'0', b"S");
    tar_file(&mut t, "job/stills/.h.png", b'0', b"no");
    // A GNU long name for the next entry.
    tar_file(&mut t, "././@LongLink", b'L', b"job/strip/3.jpg\0");
    tar_file(&mut t, "short", b'0', b"C");
    t.extend(vec![0u8; 1024]);
    let stamps = HashMap::from([("render.py".to_string(), "1:2".to_string())]);
    let files = parse_video_files_tar(&t, &req, &stamps).expect("parse");
    let got: Vec<(&str, &str, &[u8])> = files
        .iter()
        .map(|f| (f.path.as_str(), f.stamp.as_str(), f.data.as_slice()))
        .collect();
    assert_eq!(
        got,
        vec![
            ("render.py", "1:2", b"x".as_slice()),
            ("job/progress.json", "", b"{}".as_slice()),
            ("job/stills/0.png", "", b"S".as_slice()),
            ("job/strip/3.jpg", "", b"C".as_slice()),
        ]
    );

    let mut bad = t.clone();
    bad[10] ^= 0xff; // breaks the first header's checksum
    assert!(parse_video_files_tar(&bad, &req, &stamps).is_err());
    assert!(
        parse_video_files_tar(&t[..700], &req, &stamps).is_err(),
        "truncated"
    );
    assert!(
        parse_video_files_tar(b"", &req, &stamps)
            .expect("empty")
            .is_empty()
    );
}

/// Through the guest: the microVM backend streams a file and tells a missing
/// one from other failures.
#[tokio::test]
async fn microvm_streams_workspace_files_and_reads_video_files() {
    let drv = Arc::new(scripted_driver(|op, payload| {
        let mut r = GuestReply::ok();
        if op != vesper_guest_proto::OP_EXEC_START {
            return r;
        }
        if payload.contains("missing.mp4") {
            r.exit = Some(ExecExit {
                code: 3,
                ..ExecExit::default()
            });
        } else if payload.contains("workspace-file") {
            r.stdout = b"3\nMP4".to_vec();
        } else if payload.contains("video-files") {
            let mut t = Vec::new();
            tar_file(&mut t, "render.py", b'0', b"print(1)\n");
            t.extend(vec![0u8; 1024]);
            r.stdout = t;
            r.stderr = b"stamp\trender.py\t9:1\n".to_vec();
        }
        r
    }));
    let tmp = tempfile::tempdir().expect("tempdir");
    let b = MicroVm::new(test_cfg(drv, tmp.path()));
    let ctx = CancellationToken::new();

    let (mut f, size) = Backend::open_workspace_file(&b, &ctx, "run", "AGENTS.md", 1024)
        .await
        .expect("open");
    assert_eq!(size, 3);
    let mut data = Vec::new();
    f.read_to_end(&mut data).await.expect("read");
    assert_eq!(data, b"MP4");
    drop(f);
    assert_eq!(
        Backend::open_workspace_file(&b, &ctx, "run", "missing.mp4", 1024)
            .await
            .err()
            .map(|e| e.kind()),
        Some(io::ErrorKind::NotFound)
    );
    assert!(
        Backend::open_workspace_file(&b, &ctx, "run", "AGENTS.md", 2)
            .await
            .is_err(),
        "over the limit"
    );

    let req = VideoFilesRequest {
        dir: "video".into(),
        script: "render.py".into(),
        known: HashMap::new(),
    };
    let files = Backend::read_video_files(&b, &ctx, "run", &req)
        .await
        .expect("read");
    assert_eq!(
        files,
        vec![VideoFile {
            path: "render.py".into(),
            stamp: "9:1".into(),
            data: b"print(1)\n".to_vec()
        }]
    );
    b.close().await.expect("close");
}
