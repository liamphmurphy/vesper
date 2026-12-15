//! Render one PDF page in an isolated process. Only document bytes cross stdin.
use std::{
    io::Write,
    process::{Command, Stdio},
};

type Result<T> = std::result::Result<T, &'static str>;
const FAILED: &str = "Couldn’t render this PDF";

fn run(cmd: &mut Command, bytes: &[u8]) -> Result<Vec<u8>> {
    let mut child = cmd
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "PDF reader unavailable")?;
    // Both readers consume the input before producing the page.
    let sent = child.stdin.take().unwrap().write_all(bytes);
    let output = child.wait_with_output().map_err(|_| FAILED)?;
    if sent.is_err() || !output.status.success() {
        return Err(FAILED);
    }
    Ok(output.stdout)
}

pub(super) fn render(bytes: &[u8], page: usize) -> Result<(Vec<u8>, usize)> {
    if !bytes.starts_with(b"%PDF-") || page == 0 {
        return Err(FAILED);
    }
    let (png, count) = raster(bytes, page)?;
    if page > count || !png.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err(FAILED);
    }
    Ok((png, count))
}

#[cfg(target_os = "macos")]
fn raster(bytes: &[u8], page: usize) -> Result<(Vec<u8>, usize)> {
    let reader = std::env::current_exe()
        .map_err(|_| FAILED)?
        .with_file_name("VesperReader");
    let mut output = run(
        Command::new(reader)
            .arg("--inline-page")
            .arg(page.to_string()),
        bytes,
    )?;
    let split = output.iter().position(|b| *b == b'\n').ok_or(FAILED)?;
    let count = std::str::from_utf8(&output[..split])
        .ok()
        .and_then(|v| v.parse().ok())
        .ok_or(FAILED)?;
    Ok((output.split_off(split + 1), count))
}

#[cfg(target_os = "linux")]
fn raster(bytes: &[u8], page: usize) -> Result<(Vec<u8>, usize)> {
    let info = run(Command::new("pdfinfo").arg("-"), bytes)?;
    let count = String::from_utf8_lossy(&info)
        .lines()
        .find_map(|l| l.strip_prefix("Pages:")?.trim().parse().ok())
        .ok_or(FAILED)?;
    let png = run(
        Command::new("pdftoppm").args([
            "-singlefile",
            "-png",
            "-scale-to",
            "1440",
            "-f",
            &page.to_string(),
            "-",
        ]),
        bytes,
    )?;
    Ok((png, count))
}
