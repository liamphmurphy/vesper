//! Video and audio renders (Go's video.go and audio.go): walk a file through
//! the tools' stages as a renderer would, writing the stand-in files Vesper
//! sniffs.

use crate::gocompat::{dir, go_panic, join, mkdir_all, write_file};
use crate::gojson::{J, fmt_v, marshal, obj};
use crate::turn::Caller;

fn must(r: Result<(), String>) {
    if let Err(e) = r {
        go_panic(&e);
    }
}

fn write_under(base: &str, rel: &str, b: &[u8]) {
    let p = join(&[base, rel]);
    must(mkdir_all(&dir(&p), 0o755));
    must(write_file(&p, b, 0o644));
}

fn fake_png() -> Vec<u8> {
    let mut b = b"\x89PNG\r\n\x1a\n".to_vec();
    b.extend([0u8; 64]);
    b
}

fn fake_jpeg() -> Vec<u8> {
    let mut b = b"\xff\xd8\xff\xe0".to_vec();
    b.extend([0u8; 64]);
    b
}

fn checks(items: &[(&str, Option<bool>)]) -> J {
    J::Arr(
        items
            .iter()
            .map(|(label, passed)| {
                let mut m = obj([("label", (*label).into())]);
                if let Some(p) = passed {
                    m.set("passed", J::Bool(*p));
                }
                m
            })
            .collect(),
    )
}

/// `fakeVideo(call, title, step)`: ok, fail, unfinished or empty.
pub fn fake_video(c: &Caller, title: &str, step: &str) -> String {
    let start = c.call(
        "start_video",
        obj([
            ("title", title.into()),
            ("width", J::Int(640)),
            ("height", J::Int(360)),
            ("fps", J::Int(30)),
            ("duration_seconds", J::Int(2)),
            ("script", "render.py".into()),
        ]),
    );
    let id = start.str_at("video_id");
    if id.is_empty() {
        return format!("start_video failed: {}", fmt_v(&start.at("error")));
    }
    let base = join(&[".vesper-run", "videos", &id]);
    must(write_file(
        "render.py",
        b"import numpy as np\n\ndef render_frame(t):\n    return t\n\nif __name__ == '__main__':\n    main()\n",
        0o644,
    ));
    let vid = || J::Str(id.clone());
    if step == "fail" {
        c.call(
            "update_video",
            obj([("video_id", vid()), ("stage", "render".into())]),
        );
        let out = c.call(
            "fail_video",
            obj([
                ("video_id", vid()),
                ("error", "ffmpeg isn't installed in this workspace.".into()),
                ("log", "sh: 1: ffmpeg: not found".into()),
            ]),
        );
        return format!("Video failed ({})", fmt_v(&out.at("state")));
    }
    write_under(&base, "stills/0.png", &fake_png());
    write_under(&base, "stills/30.png", &fake_png());
    c.call(
        "update_video",
        obj([
            ("video_id", vid()),
            ("stage", "stills".into()),
            (
                "checks",
                checks(&[
                    ("Paws stay planted", None),
                    ("Rain falls along its slant", None),
                ]),
            ),
        ]),
    );
    c.call(
        "update_video",
        obj([
            ("video_id", vid()),
            ("stage", "stills".into()),
            (
                "checks",
                checks(&[
                    ("Paws stay planted", Some(true)),
                    ("Rain falls along its slant", Some(true)),
                ]),
            ),
        ]),
    );
    c.call(
        "update_video",
        obj([("video_id", vid()), ("stage", "render".into())]),
    );
    let progress = obj([
        ("frames_done", J::Int(60)),
        ("frames_total", J::Int(60)),
        ("stage", "encode".into()),
        ("note", "H.264 (libx264, CRF 18)".into()),
    ]);
    write_under(&base, "progress.json", marshal(&progress).as_bytes());
    write_under(&base, "preview.jpg", &fake_jpeg());
    write_under(&base, "strip/0.jpg", &fake_jpeg());
    write_under(&base, "strip/29.jpg", &fake_jpeg());
    write_under(&base, "poster.jpg", &fake_jpeg());
    if step == "unfinished" {
        return "Rendering…".into();
    }
    if step != "empty" {
        write_under(&base, "video.mp4", &fake_mp4(640, 360, 2000));
    }
    let out = c.call("finish_video", obj([("video_id", vid())]));
    format!("Here's the render ({}).", fmt_v(&out.at("stage")))
}

fn mp4_box(typ: &str, payload: &[&[u8]]) -> Vec<u8> {
    let n = 8 + payload.iter().map(|p| p.len()).sum::<usize>();
    let mut b = Vec::with_capacity(n);
    b.extend((n as u32).to_be_bytes());
    b.extend(typ.as_bytes());
    for p in payload {
        b.extend_from_slice(p);
    }
    b
}

/// `fakeMP4`: the box skeleton of an H.264 MP4 with no media data.
pub fn fake_mp4(width: u32, height: u32, ms: u32) -> Vec<u8> {
    let u32b = |v: u32| v.to_be_bytes().to_vec();
    let mut mvhd = vec![0u8; 12];
    mvhd.extend(u32b(1000));
    mvhd.extend(u32b(ms));
    mvhd.extend([0u8; 80]);
    let mut tkhd = vec![0u8; 76];
    tkhd.extend(u32b(width << 16));
    tkhd.extend(u32b(height << 16));
    let mut hdlr = vec![0u8; 8];
    hdlr.extend(b"vide");
    hdlr.extend([0u8; 13]);
    let mut stsd = vec![0u8; 4];
    stsd.extend(u32b(1));
    stsd.extend(mp4_box("avc1", &[&[0u8; 78]]));
    let stbl = mp4_box("stbl", &[&mp4_box("stsd", &[&stsd])]);
    let minf = mp4_box("minf", &[&stbl]);
    let mdia = mp4_box("mdia", &[&mp4_box("hdlr", &[&hdlr]), &minf]);
    let trak = mp4_box("trak", &[&mp4_box("tkhd", &[&tkhd]), &mdia]);
    let mut out = mp4_box("ftyp", &[b"isom", &u32b(512), b"isomavc1"]);
    out.extend(mp4_box("moov", &[&mp4_box("mvhd", &[&mvhd]), &trak]));
    out
}

/// `fakeAudio(call, title, step)`: ok, ogg, fail, unfinished or empty.
pub fn fake_audio(c: &Caller, title: &str, step: &str) -> String {
    let start = c.call(
        "start_audio",
        obj([
            ("title", title.into()),
            ("duration_seconds", J::Int(2)),
            ("method", "numpy sine sweep".into()),
            ("script", "tone.py".into()),
        ]),
    );
    let id = start.str_at("audio_id");
    if id.is_empty() {
        return format!("start_audio failed: {}", fmt_v(&start.at("error")));
    }
    let base = join(&[".vesper-run", "audio", &id]);
    let aid = || J::Str(id.clone());
    must(write_file("tone.py", b"import numpy as np\n", 0o644));
    c.call(
        "update_audio",
        obj([("audio_id", aid()), ("stage", "render".into())]),
    );
    if step == "fail" {
        let out = c.call(
            "fail_audio",
            obj([
                ("audio_id", aid()),
                (
                    "error",
                    "fluidsynth isn't installed in this workspace.".into(),
                ),
                ("log", "sh: 1: fluidsynth: not found".into()),
            ]),
        );
        return format!("Audio failed ({})", fmt_v(&out.at("state")));
    }
    let progress = obj([
        ("percent", J::Int(80)),
        ("note", "Rendering MIDI with FluidSynth".into()),
    ]);
    write_under(&base, "progress.json", marshal(&progress).as_bytes());
    c.call(
        "update_audio",
        obj([
            ("audio_id", aid()),
            ("stage", "check".into()),
            (
                "checks",
                checks(&[
                    ("Peak stays under -1 dBFS", Some(true)),
                    ("No silence over 1 s", Some(true)),
                ]),
            ),
        ]),
    );
    if step == "unfinished" {
        return "Rendering…".into();
    }
    match step {
        "empty" => {}
        "ogg" => {
            let mut b = b"OggS".to_vec();
            b.extend([0u8; 64]);
            write_under(&base, "audio.ogg", &b);
        }
        _ => write_under(&base, "audio.wav", &fake_wav(8000, 2)),
    }
    let out = c.call("finish_audio", obj([("audio_id", aid())]));
    format!("Here's the audio ({}).", fmt_v(&out.at("stage")))
}

/// `fakeWAV`: a mono 16-bit 440 Hz tone that fades in over its length.
pub fn fake_wav(rate: u32, seconds: u32) -> Vec<u8> {
    let n = rate * seconds;
    let mut data = Vec::with_capacity(n as usize * 2);
    for i in 0..n {
        let t = f64::from(i) / f64::from(rate);
        // Same operation order as Go; the int16 conversion truncates.
        let v = (0.9 * f64::from(i) / f64::from(n)
            * (2.0 * std::f64::consts::PI * 440.0 * t).sin()
            * 32767.0) as i16;
        data.extend(v.to_le_bytes());
    }
    let mut b = Vec::with_capacity(44 + data.len());
    b.extend(b"RIFF");
    b.extend((36 + data.len() as u32).to_le_bytes());
    b.extend(b"WAVEfmt ");
    b.extend(16u32.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(rate.to_le_bytes());
    b.extend((rate * 2).to_le_bytes());
    b.extend(2u16.to_le_bytes());
    b.extend(16u16.to_le_bytes());
    b.extend(b"data");
    b.extend((data.len() as u32).to_le_bytes());
    b.extend(data);
    b
}
