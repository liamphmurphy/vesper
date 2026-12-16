//! Reading a chat video job's files out of a run's workspace.
//!
//! A renderer reports through files in the job's directory; the runner reads them while the turn
//! runs, so they are untrusted like the outbox: only regular files, never through a link, within
//! fixed size limits. [`Fake`] reads them on the host through a [`Root`]; a start-only backend (the
//! microVM) runs [`video_files_script`] and gets the changed files back as a tar stream.
//!
//! There is no tar crate in this
//! workspace, so [`parse_video_files_tar`] reads the ustar, GNU long-name and
//! pax `path` headers `tar -cf -` can emit and fails closed on anything else.

use std::collections::HashMap;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader, ReadBuf};
use tokio_util::sync::CancellationToken;

use super::backend::{Backend, ExecSpec, Fake, Process, ProcessReader};
use super::microvm_backend::{path_clean, path_join};
use super::outbox::outbox_exec;
use super::root::Root;

const VIDEO_MAX_PROGRESS_BYTES: u64 = 64 << 10;
const VIDEO_MAX_FRAME_BYTES: u64 = 2 << 20;
const VIDEO_MAX_STILL_BYTES: u64 = 8 << 20;
const VIDEO_MAX_SCRIPT_BYTES: u64 = 1 << 20;
/// Caps a finished video.
pub const VIDEO_MAX_OUTPUT_BYTES: u64 = 512 << 20;

/// What to read for one job: `dir` is the job's directory and `script` the
/// renderer, both relative to the workspace. `known` maps each path already
/// copied to its stamp; an unchanged file is skipped.
#[derive(Debug, Clone, Default)]
pub struct VideoFilesRequest {
    pub dir: String,
    pub script: String,
    pub known: HashMap<String, String>,
}

/// One changed file: `path` is relative to the workspace, `stamp` identifies
/// this version of it (size and modification time).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoFile {
    pub path: String,
    pub stamp: String,
    pub data: Vec<u8>,
}

/// The most a candidate file may hold, by its path in the job's directory
/// (`""` for the script).
fn video_file_limit(rel: &str) -> u64 {
    if rel.is_empty() {
        VIDEO_MAX_SCRIPT_BYTES
    } else if rel == "progress.json" {
        VIDEO_MAX_PROGRESS_BYTES
    } else if rel.starts_with("stills/") {
        VIDEO_MAX_STILL_BYTES
    } else {
        VIDEO_MAX_FRAME_BYTES
    }
}

/// Whether `rel` (inside the job's directory) is a file the runner copies.
fn video_candidate(rel: &str) -> bool {
    if matches!(rel, "progress.json" | "preview.jpg" | "poster.jpg") {
        return true;
    }
    let (dir, name) = match rel.rfind('/') {
        Some(i) => rel.split_at(i + 1),
        None => ("", rel),
    };
    (dir == "stills/" || dir == "strip/") && !name.is_empty() && !name.starts_with('.')
}

fn mtime_nanos(md: &std::fs::Metadata) -> i64 {
    md.mtime()
        .saturating_mul(1_000_000_000)
        .saturating_add(md.mtime_nsec())
}

/// Reads `p` when it is a regular file within `limit` that differs from
/// `known`. A link, directory, oversized or unreadable file is left alone.
fn read_changed(
    root: &Root,
    known: &HashMap<String, String>,
    p: &str,
    limit: u64,
    out: &mut Vec<VideoFile>,
) {
    let rel = Path::new(p);
    let Ok(md) = root.lstat(rel) else { return };
    if !md.is_file() || md.size() > limit {
        return;
    }
    let Ok(f) = root.open_file(rel) else { return };
    let Ok(fi) = f.metadata() else { return };
    let stamp = format!("{}:{}", fi.len(), mtime_nanos(&fi));
    if known.get(p) == Some(&stamp) {
        return;
    }
    let mut data = Vec::new();
    if io::Read::read_to_end(&mut io::Read::take(f, limit + 1), &mut data).is_err()
        || data.len() as u64 > limit
    {
        return;
    }
    out.push(VideoFile {
        path: p.to_string(),
        stamp,
        data,
    });
}

impl Fake {
    /// Reads the job's changed files on the host.
    pub fn read_video_files(
        &self,
        run_id: &str,
        req: &VideoFilesRequest,
    ) -> io::Result<Vec<VideoFile>> {
        let root = Root::open(Path::new(&Backend::workspace_dir(self, run_id)))?;
        let mut out = Vec::new();
        if !req.script.is_empty() {
            read_changed(
                &root,
                &req.known,
                &req.script,
                video_file_limit(""),
                &mut out,
            );
        }
        match root.lstat(Path::new(&req.dir)) {
            Ok(md) if md.is_dir() => {}
            _ => return Ok(out), // not started yet (or not a directory)
        }
        for name in ["progress.json", "preview.jpg", "poster.jpg"] {
            read_changed(
                &root,
                &req.known,
                &path_join(&req.dir, name),
                video_file_limit(name),
                &mut out,
            );
        }
        for sub in ["stills", "strip"] {
            let dir = path_join(&req.dir, sub);
            match root.stat(Path::new(&dir)) {
                Ok(md) if md.is_dir() => {}
                _ => continue,
            }
            let Ok(mut entries) = root.read_dir(Path::new(&dir)) else {
                continue;
            };
            entries.sort_by(|a, b| a.name.cmp(&b.name));
            for e in entries {
                let rel = format!("{sub}/{}", e.name);
                if !video_candidate(&rel) || !e.file_type.is_file() {
                    continue;
                }
                read_changed(
                    &root,
                    &req.known,
                    &path_join(&req.dir, &rel),
                    video_file_limit(&rel),
                    &mut out,
                );
            }
        }
        Ok(out)
    }

    /// Opens one regular file of the workspace for reading, with its size;
    /// `NotFound` if it isn't there.
    pub fn open_workspace_file(
        &self,
        run_id: &str,
        rel: &str,
        limit: u64,
    ) -> io::Result<(ProcessReader, u64)> {
        open_local_workspace_file(Path::new(&Backend::workspace_dir(self, run_id)), rel, limit)
    }
}

/// [`Fake::open_workspace_file`] for a workspace directory on this machine.
pub(crate) fn open_local_workspace_file(
    workspace: &Path,
    rel: &str,
    limit: u64,
) -> io::Result<(ProcessReader, u64)> {
    let root = Root::open(workspace)?;
    let md = root.lstat(Path::new(rel))?;
    if !md.is_file() {
        return Err(io::Error::other(format!("{rel} isn't a regular file")));
    }
    if md.size() > limit {
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            format!("{rel} is larger than {} MiB", limit >> 20),
        ));
    }
    let f = root.open_file(rel.as_ref())?;
    Ok((Box::new(tokio::fs::File::from_std(f)), md.size()))
}

/// Lists a job's files inside a start-only backend (the microVM), with the
/// same rules as [`Fake::read_video_files`]: `$1` is the job's directory, `$2`
/// the script (`""` for none), then known stamps as `path=stamp`. It tars the
/// changed files and prints `stamp<TAB>path<TAB>stamp` on stderr for each.
pub(crate) fn video_files_script() -> String {
    format!(
        r#"dir=$1; script=$2; shift 2
known=$(printf '%s\n' "$@")
root=$(pwd -P)
emit() {{
  p=$1; limit=$2
  [ -f "$p" ] && [ ! -L "$p" ] || return 0
  case "$(realpath "$p" 2>/dev/null)" in "$root"/*) ;; *) return 0 ;; esac
  size=$(wc -c < "$p") || return 0
  [ "$size" -le "$limit" ] || return 0
  stamp="$size:$(stat -c %Y "$p" 2>/dev/null)"
  if printf '%s\n' "$known" | grep -qxF -- "$p=$stamp"; then return 0; fi
  printf 'stamp\t%s\t%s\n' "$p" "$stamp" >&2
  files="$files
$p"
}}
files=
[ -n "$script" ] && emit "$script" {script}
linked=0
d=$dir
while [ "$d" != "." ] && [ "$d" != "/" ]; do [ -L "$d" ] && linked=1; d=$(dirname "$d"); done
if [ "$linked" = 0 ] && [ -d "$dir" ]; then
  emit "$dir/progress.json" {progress}
  emit "$dir/preview.jpg" {frame}
  emit "$dir/poster.jpg" {frame}
  for sub in stills strip; do
    [ -d "$dir/$sub" ] && [ ! -L "$dir/$sub" ] || continue
    if [ "$sub" = stills ]; then lim={still}; else lim={frame}; fi
    for f in "$dir/$sub"/*; do
      case "${{f##*/}}" in .*|'*') continue ;; esac
      emit "$f" "$lim"
    done
  done
fi
[ -n "$files" ] || exit 0
printf '%s\n' "$files" | sed '/^$/d' | tar -cf - -T -
"#,
        script = VIDEO_MAX_SCRIPT_BYTES,
        progress = VIDEO_MAX_PROGRESS_BYTES,
        frame = VIDEO_MAX_FRAME_BYTES,
        still = VIDEO_MAX_STILL_BYTES,
    )
}

/// Reads a job's files through a start-only backend.
pub async fn read_video_files_exec(
    ctx: &CancellationToken,
    b: &dyn Backend,
    run_id: &str,
    req: &VideoFilesRequest,
) -> io::Result<Vec<VideoFile>> {
    let mut argv: Vec<String> = ["sh", "-c", &video_files_script(), "video-files"]
        .map(String::from)
        .to_vec();
    argv.push(req.dir.clone());
    argv.push(req.script.clone());
    let mut keys: Vec<&String> = req.known.keys().collect();
    keys.sort();
    for p in keys {
        argv.push(format!("{p}={}", req.known[p]));
    }
    let (out, err_out) = outbox_exec(ctx, b, run_id, argv).await?;
    let mut stamps = HashMap::new();
    for line in String::from_utf8_lossy(&err_out).lines() {
        let parts: Vec<&str> = line.splitn(3, '\t').collect();
        if parts.len() == 3 && parts[0] == "stamp" {
            stamps.insert(path_clean(parts[1]), parts[2].to_string());
        }
    }
    parse_video_files_tar(&out, req, &stamps)
}

/// Reads the regular files the script named, checking each header against
/// what was asked for again.
pub(crate) fn parse_video_files_tar(
    tar: &[u8],
    req: &VideoFilesRequest,
    stamps: &HashMap<String, String>,
) -> io::Result<Vec<VideoFile>> {
    let dir_prefix = format!("{}/", path_clean(&req.dir));
    let script = path_clean(&req.script);
    let mut out = Vec::new();
    for e in tar_entries(tar)? {
        let name = path_clean(&e.name);
        let limit = if !req.script.is_empty() && name == script {
            video_file_limit("")
        } else if let Some(rel) = name
            .strip_prefix(&dir_prefix)
            .filter(|rel| video_candidate(rel))
        {
            video_file_limit(rel)
        } else {
            continue;
        };
        if !e.regular || e.size > limit {
            continue;
        }
        out.push(VideoFile {
            stamp: stamps.get(&name).cloned().unwrap_or_default(),
            path: name,
            data: e.body.to_vec(),
        });
    }
    Ok(out)
}

struct TarEntry<'a> {
    name: String,
    regular: bool,
    size: u64,
    body: &'a [u8],
}

fn tar_err(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

fn tar_cstr(b: &[u8]) -> String {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf8_lossy(&b[..end]).into_owned()
}

fn tar_number(b: &[u8]) -> io::Result<u64> {
    if b[0] & 0x80 != 0 {
        // Base-256: big-endian, the top bit a marker.
        let mut v: u64 = u64::from(b[0] & 0x7f);
        for &c in &b[1..] {
            v = v
                .checked_mul(256)
                .and_then(|v| v.checked_add(u64::from(c)))
                .ok_or_else(|| tar_err("tar: size overflows"))?;
        }
        return Ok(v);
    }
    let s = tar_cstr(b);
    let s = s.trim_matches(|c| c == ' ' || c == '\0');
    if s.is_empty() {
        return Ok(0);
    }
    u64::from_str_radix(s, 8).map_err(|_| tar_err("tar: invalid number"))
}

/// The `path` record of a pax extended header (`"<len> key=value\n"` records).
fn pax_path(mut b: &[u8]) -> io::Result<Option<String>> {
    let mut path = None;
    while !b.is_empty() {
        let sp = b
            .iter()
            .position(|&c| c == b' ')
            .ok_or_else(|| tar_err("tar: invalid pax record"))?;
        let len: usize = std::str::from_utf8(&b[..sp])
            .ok()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| tar_err("tar: invalid pax record"))?;
        if len <= sp + 1 || len > b.len() {
            return Err(tar_err("tar: invalid pax record"));
        }
        let rec = &b[sp + 1..len];
        let rec = rec.strip_suffix(b"\n").unwrap_or(rec);
        if let Some(v) = rec.strip_prefix(b"path=") {
            path = Some(String::from_utf8_lossy(v).into_owned());
        }
        b = &b[len..];
    }
    Ok(path)
}

fn tar_entries(buf: &[u8]) -> io::Result<Vec<TarEntry<'_>>> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    let mut long_name: Option<String> = None;
    loop {
        if pos == buf.len() {
            return Ok(out);
        }
        let Some(h) = buf.get(pos..pos + 512) else {
            return Err(io::ErrorKind::UnexpectedEof.into());
        };
        pos += 512;
        if h.iter().all(|&c| c == 0) {
            // The end marker is two zero blocks.
            return match buf.get(pos..pos + 512) {
                Some(n) if n.iter().all(|&c| c == 0) => Ok(out),
                None if pos == buf.len() => Ok(out),
                _ => Err(tar_err("tar: invalid header")),
            };
        }
        let stored = tar_number(&h[148..156])?;
        let unsigned: u64 = h
            .iter()
            .enumerate()
            .map(|(i, &c)| {
                if (148..156).contains(&i) {
                    32
                } else {
                    u64::from(c)
                }
            })
            .sum();
        let signed: i64 = h
            .iter()
            .enumerate()
            .map(|(i, &c)| {
                if (148..156).contains(&i) {
                    32
                } else {
                    i64::from(c as i8)
                }
            })
            .sum();
        if stored != unsigned && i64::try_from(stored).ok() != Some(signed) {
            return Err(tar_err("tar: invalid header"));
        }
        let size = tar_number(&h[124..136])?;
        let typeflag = h[156];
        let mut name = tar_cstr(&h[0..100]);
        if &h[257..263] == b"ustar\0" {
            let prefix = tar_cstr(&h[345..500]);
            if !prefix.is_empty() {
                name = format!("{prefix}/{name}");
            }
        }
        let padded = usize::try_from(size.div_ceil(512).saturating_mul(512))
            .map_err(|_| tar_err("tar: size overflows"))?;
        let size_usize = usize::try_from(size).map_err(|_| tar_err("tar: size overflows"))?;
        let end = pos
            .checked_add(padded)
            .filter(|&e| e <= buf.len())
            .ok_or_else(|| io::Error::from(io::ErrorKind::UnexpectedEof))?;
        let body = &buf[pos..pos + size_usize];
        pos = end;
        match typeflag {
            b'L' => long_name = Some(tar_cstr(body)),
            b'x' => {
                if let Some(p) = pax_path(body)? {
                    long_name = Some(p);
                }
            }
            b'g' => {}
            _ => {
                let name = long_name.take().unwrap_or(name);
                out.push(TarEntry {
                    regular: (typeflag == b'0' || typeflag == 0) && !name.ends_with('/'),
                    name,
                    size,
                    body,
                });
            }
        }
    }
}

/// Prints a regular file's size on its own line, then the file.
pub(crate) const WORKSPACE_FILE_SCRIPT: &str = r#"p=$1
[ -f "$p" ] && [ ! -L "$p" ] || { echo "missing" >&2; exit 3; }
root=$(pwd -P)
case "$(realpath "$p")" in "$root"/*) ;; *) echo "outside the workspace" >&2; exit 4 ;; esac
wc -c < "$p"
exec cat -- "$p"
"#;

/// A file streamed out of a start-only backend. Dropping it kills the process.
struct ExecFile {
    r: BufReader<ProcessReader>,
    proc: Option<Arc<dyn Process>>,
}

impl AsyncRead for ExecFile {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.r).poll_read(cx, buf)
    }
}

impl Drop for ExecFile {
    fn drop(&mut self) {
        if let Some(p) = self.proc.take() {
            let _ = p.kill();
            // Reaping needs a runtime; without one the sandbox's own teardown
            // cleans the process up.
            if let Ok(h) = tokio::runtime::Handle::try_current() {
                h.spawn(async move {
                    let _ = p.wait().await;
                    p.close();
                });
            }
        }
    }
}

/// Streams a workspace file out of a start-only backend.
pub async fn open_workspace_file_exec(
    ctx: &CancellationToken,
    b: &dyn Backend,
    run_id: &str,
    rel: &str,
    limit: u64,
) -> io::Result<(ProcessReader, u64)> {
    let short = &uuid::Uuid::new_v4().to_string()[..8];
    let proc: Arc<dyn Process> = Arc::from(
        b.start(
            ctx,
            run_id,
            ExecSpec {
                name: format!("vesper-file-{run_id}-{short}"),
                argv: ["sh", "-c", WORKSPACE_FILE_SCRIPT, "workspace-file", rel]
                    .map(String::from)
                    .to_vec(),
                ..ExecSpec::default()
            },
        )
        .await?,
    );
    if let Some(stderr) = proc.take_stderr() {
        tokio::spawn(async move {
            let _ = tokio::io::copy(&mut stderr.take(1 << 20), &mut tokio::io::sink()).await;
        });
    }
    let Some(stdout) = proc.take_stdout() else {
        let f = ExecFile {
            r: BufReader::new(Box::new(tokio::io::empty())),
            proc: Some(proc),
        };
        drop(f);
        return Err(io::Error::other(format!("{rel} couldn't be read")));
    };
    let mut f = ExecFile {
        r: BufReader::new(stdout),
        proc: Some(proc.clone()),
    };
    let mut line = String::new();
    let got = f.r.read_line(&mut line).await;
    if !matches!(got, Ok(n) if n > 0 && line.ends_with('\n')) {
        let _ = proc.kill();
        let code = proc.wait().await.unwrap_or(0);
        proc.close();
        if code == 3 {
            return Err(io::ErrorKind::NotFound.into());
        }
        return Err(io::Error::other(format!(
            "{rel} couldn't be read (exit {code})"
        )));
    }
    let size = match line.trim().parse::<u64>() {
        Ok(s) => s,
        Err(_) => return Err(io::Error::other(format!("{rel} couldn't be read"))),
    };
    if size > limit {
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            format!("{rel} is larger than {} MiB", limit >> 20),
        ));
    }
    Ok((Box::new(f), size))
}

#[cfg(test)]
#[path = "videofiles_tests.rs"]
mod tests;
