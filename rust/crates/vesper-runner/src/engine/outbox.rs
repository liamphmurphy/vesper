//! The outbox: where an image-generating chat copies the pictures it made.
//!
//! The outbox is `.vesper-run/outbox` in the run's workspace. After each turn the runner takes what
//! it finds there, whatever the agent wrote: only regular files, within these limits, and the
//! caller sniffs their content.

use std::io::{self, Read};
use std::path::Path;

use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

use super::backend::{Backend, ExecSpec, Fake};
use super::root::Root;

pub const OUTBOX_DIR: &str = ".vesper-run/outbox";
pub const OUTBOX_MAX_FILES: usize = 8;
pub const OUTBOX_MAX_FILE_BYTES: usize = 20 << 20;

/// Server-clamped limits applied when reading a turn's outbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutboxLimits {
    pub max_files: usize,
    pub max_file_bytes: usize,
}

impl Default for OutboxLimits {
    fn default() -> Self {
        Self {
            max_files: OUTBOX_MAX_FILES,
            max_file_bytes: OUTBOX_MAX_FILE_BYTES,
        }
    }
}

impl OutboxLimits {
    pub fn clamped(self) -> Self {
        Self {
            max_files: self.max_files.clamp(
                vesper_core::space_resources::MIN_OUTBOX_MAX_FILES as usize,
                vesper_core::space_resources::MAX_OUTBOX_MAX_FILES as usize,
            ),
            max_file_bytes: self.max_file_bytes.clamp(
                (vesper_core::space_resources::MIN_OUTBOX_MAX_FILE_MB as usize) << 20,
                (vesper_core::space_resources::MAX_OUTBOX_MAX_FILE_MB as usize) << 20,
            ),
        }
    }
}

/// One regular file found directly in a run's outbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboxFile {
    pub name: String,
    pub data: Vec<u8>,
}

impl Fake {
    /// Reads the regular files directly in the outbox, by name, up to
    /// [`OUTBOX_MAX_FILES`] of at most [`OUTBOX_MAX_FILE_BYTES`] each.
    /// Anything else (links, directories, extra or oversized files) is left
    /// alone and described in the second result. The agent has finished by
    /// now, but its files are still untrusted: nothing is followed out of the
    /// workspace.
    pub fn read_outbox_files(&self, run_id: &str) -> io::Result<(Vec<OutboxFile>, Vec<String>)> {
        self.read_outbox_files_with_limits(run_id, OutboxLimits::default())
    }

    /// Reads the regular files directly in the outbox using caller-supplied
    /// server-clamped limits.
    pub fn read_outbox_files_with_limits(
        &self,
        run_id: &str,
        limits: OutboxLimits,
    ) -> io::Result<(Vec<OutboxFile>, Vec<String>)> {
        let limits = limits.clamped();
        let root = Root::open(Path::new(&self.workspace_dir(run_id)))?;
        let mut entries = match root.read_dir(Path::new(OUTBOX_DIR)) {
            Ok(e) => e,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((Vec::new(), Vec::new())),
            Err(e) => return Err(e),
        };
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        let mut files: Vec<OutboxFile> = Vec::new();
        let mut skipped = Vec::new();
        for e in entries {
            let name = e.name;
            if name.starts_with('.') {
                continue;
            }
            if !e.file_type.is_file() {
                // Entry types come from lstat: a link is not regular.
                skipped.push(format!("{name}: not a regular file"));
                continue;
            }
            if files.len() >= limits.max_files {
                skipped.push(format!(
                    "{name}: more than {} files in one turn",
                    limits.max_files
                ));
                continue;
            }
            let rel = format!("{OUTBOX_DIR}/{name}");
            let f = match root.open_file(Path::new(&rel)) {
                Ok(f) => f,
                Err(e) => {
                    skipped.push(format!("{name}: {e}"));
                    continue;
                }
            };
            let mut data = Vec::new();
            match f
                .take(limits.max_file_bytes as u64 + 1)
                .read_to_end(&mut data)
            {
                Err(e) => skipped.push(format!("{name}: {e}")),
                Ok(_) if data.len() > limits.max_file_bytes => skipped.push(format!(
                    "{name}: larger than {} MiB",
                    limits.max_file_bytes >> 20
                )),
                Ok(_) => files.push(OutboxFile { name, data }),
            }
        }
        Ok((files, skipped))
    }

    /// Deletes the named files from the outbox (those just harvested).
    pub fn remove_outbox_files(&self, run_id: &str, names: &[String]) -> io::Result<()> {
        let root = Root::open(Path::new(&self.workspace_dir(run_id)))?;
        let mut errs = Vec::new();
        for n in names {
            if n.is_empty() || n.contains('/') {
                continue;
            }
            match root.remove(Path::new(&format!("{OUTBOX_DIR}/{n}"))) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => errs.push(e.to_string()),
                _ => {}
            }
        }
        if errs.is_empty() {
            Ok(())
        } else {
            Err(io::Error::other(errs.join("\n")))
        }
    }
}

fn fill_with_limits(template: &str, limits: OutboxLimits) -> String {
    let limits = limits.clamped();
    template
        .replace("@DIR@", OUTBOX_DIR)
        .replace("@MAXFILES@", &limits.max_files.to_string())
        .replace("@MAXBYTES@", &limits.max_file_bytes.to_string())
        .replace("@MAXMIB@", &(limits.max_file_bytes >> 20).to_string())
}

fn fill(template: &str) -> String {
    fill_with_limits(template, OutboxLimits::default())
}

/// The script a backend that can only start processes (the microVM) runs: it
/// tars the outbox's regular files, applying the same limits as
/// [`Fake::read_outbox_files`] with the shell's own tests (which don't follow
/// links), and reports what it skipped on stderr as "skip<TAB>name<TAB>reason".
/// The tar's headers are checked again by [`parse_outbox_tar`].
pub fn outbox_script() -> String {
    outbox_script_with_limits(OutboxLimits::default())
}

pub fn outbox_script_with_limits(limits: OutboxLimits) -> String {
    fill_with_limits(
        r#"if [ -L .vesper-run ] || [ -L @DIR@ ]; then exit 0; fi
cd @DIR@ 2>/dev/null || exit 0
n=0
set --
for f in ./*; do
  [ -e "$f" ] || [ -L "$f" ] || continue
  name=${f#./}
  if [ -L "$f" ] || [ ! -f "$f" ]; then printf 'skip\t%s\tnot a regular file\n' "$name" >&2; continue; fi
  if [ "$n" -ge @MAXFILES@ ]; then printf 'skip\t%s\tmore than @MAXFILES@ files in one turn\n' "$name" >&2; continue; fi
  size=$(wc -c < "$f")
  if [ "$size" -gt @MAXBYTES@ ]; then printf 'skip\t%s\tlarger than @MAXMIB@ MiB\n' "$name" >&2; continue; fi
  n=$((n + 1))
  set -- "$@" "$f"
done
[ "$#" -gt 0 ] || exit 0
exec tar -cf - -- "$@"
"#,
        limits,
    )
}

/// Copies the images a Codex thread saved (`$1` is the thread id) from Codex's
/// own folder into the outbox, under the limits the outbox reader applies:
/// regular image files only, no links followed at either end, nothing
/// overwritten. Codex saves every image it makes to
/// `$CODEX_HOME/generated_images/<thread id>/` (codex-cli 0.167.0), so this
/// hands the image over without the step's model having to phrase a copy the
/// policy hook accepts.
pub fn collect_script() -> String {
    fill(
        r#"thread=$1
case "$thread" in ""|.*|*/*) exit 2 ;; esac
src=${CODEX_HOME:-$HOME/.codex}/generated_images
if [ -L "$src" ] || [ ! -d "$src" ] || [ -L "$src/$thread" ] || [ ! -d "$src/$thread" ]; then exit 0; fi
if [ -L .vesper-run ] || [ -L @DIR@ ]; then exit 0; fi
mkdir -p @DIR@ || exit 1
n=0
for f in "$src/$thread"/*; do
  [ -f "$f" ] && [ ! -L "$f" ] || continue
  name=${f##*/}
  case "$name" in .*|-*) continue ;; esac
  case "$(printf '%s' "$name" | tr 'A-Z' 'a-z')" in *.png|*.jpg|*.jpeg|*.webp|*.gif) ;; *) continue ;; esac
  [ "$n" -lt @MAXFILES@ ] || break
  [ "$(wc -c < "$f")" -le @MAXBYTES@ ] || continue
  [ -e "@DIR@/$name" ] && continue
  cp -- "$f" "@DIR@/$name" || exit 1
  n=$((n + 1))
done
"#,
    )
}

/// Copies the images an Antigravity conversation saved into the outbox, with
/// [`collect_script`]'s limits. `$1` is the conversation id and the rest are
/// image paths its tools said they saved. Antigravity keeps a conversation's
/// artifacts under its own home (`~/.gemini/…/<conversation id>/`; the exact
/// layout isn't documented), so both ways in are confined to that folder: a
/// path must lie under `$HOME/.gemini` with no `..` and the conversation
/// directories are found by name inside it. Links are never followed. Files
/// are named `agy-<conversation>-<name>` so two jobs' `image.png` don't
/// collide.
pub fn collect_antigravity_script() -> String {
    collect_antigravity_script_with_limits(OutboxLimits::default())
}

pub fn collect_antigravity_script_with_limits(limits: OutboxLimits) -> String {
    fill_with_limits(
        r#"conv=$1; shift
case "$conv" in ""|.*|*/*) exit 2 ;; esac
root=${HOME:-/nonexistent}/.gemini
root_ok=0
if [ ! -L "$root" ] && [ -d "$root" ]; then root_ok=1; fi
if [ -L .vesper-run ] || [ -L @DIR@ ]; then exit 0; fi
mkdir -p @DIR@ || exit 1
n=0
tag=$(printf '%s' "$conv" | cut -c1-8)
tmp_base=${TMPDIR:-}
tmp_base=${tmp_base%/}
take() {
  f=$1
  [ -f "$f" ] && [ ! -L "$f" ] || return 0
  name=${f##*/}
  case "$name" in .*|-*) return 0 ;; esac
  case "$(printf '%s' "$name" | tr 'A-Z' 'a-z')" in *.png|*.jpg|*.jpeg|*.webp|*.gif) ;; *) return 0 ;; esac
  [ "$n" -lt @MAXFILES@ ] || return 0
  [ "$(wc -c < "$f")" -le @MAXBYTES@ ] || return 0
  dest=@DIR@/agy-$tag-$name
  [ -e "$dest" ] && return 0
  cp -- "$f" "$dest" || return 1
  n=$((n + 1))
}
for src in "$@"; do
  case "/$src/" in *"/../"*|*"/./"*) continue ;; esac
  case "$src" in
    "$root"/*)
      [ "$root_ok" -eq 1 ] && { take "$src" || exit 1; }
      ;;
    */vesper-agy-home-*/.gemini/*)
      rest=${src#*/vesper-agy-home-}
      tag_part=${rest%%/.gemini/*}
      case "$tag_part" in ""|*/*) continue ;; esac
      rel=${rest#*/.gemini/}
      before=$n
      if [ "$root_ok" -eq 1 ]; then
        take "$root/$rel" || exit 1
      fi
      if [ "$n" -eq "$before" ]; then
        iso_dir=${src%%/.gemini/*}
        iso_parent=${iso_dir%/*}
        iso_ok=0
        case "$iso_parent" in
          /tmp|/var/tmp|/usr/tmp|/private/tmp|/private/var/tmp) iso_ok=1 ;;
          "$tmp_base"|"/private$tmp_base"|"${tmp_base#/private}") [ -n "$tmp_base" ] && iso_ok=1 ;;
        esac
        if [ "$iso_ok" -eq 1 ] && [ -d "$iso_dir" ] && [ ! -L "$iso_dir" ]; then
          take "$src" || exit 1
        fi
      fi
      ;;
  esac
done
if [ "$n" -eq 0 ] && [ "$root_ok" -eq 1 ]; then
  for d in $(find "$root" -maxdepth 6 -type d -name "$conv" 2>/dev/null | head -n 4); do
    [ -L "$d" ] && continue
    for f in "$d"/* "$d"/*/*; do take "$f" || exit 1; done
  done
fi
"#,
        limits,
    )
}

/// Matches what Codex reports as a thread id (and agy as a conversation id),
/// so it can name a directory without escaping it:
/// `^[A-Za-z0-9][A-Za-z0-9_-]*$`.
pub fn valid_generated_image_id(s: &str) -> bool {
    let mut chars = s.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// Runs [`collect_script`] in the run's workspace, through the backend so it
/// sees the same home the step's Codex wrote to.
pub async fn collect_generated_images(
    ctx: &CancellationToken,
    b: &dyn Backend,
    run_id: &str,
    thread: &str,
) -> io::Result<()> {
    if !valid_generated_image_id(thread) {
        return Err(io::Error::other(format!(
            "runner: bad Codex thread id {thread:?}"
        )));
    }
    let argv = ["sh", "-c", &collect_script(), "sh", thread]
        .map(String::from)
        .to_vec();
    outbox_exec(ctx, b, run_id, argv).await.map(|_| ())
}

/// Runs [`collect_antigravity_script`] in the run's workspace, through the
/// backend so it sees the home the step's agy wrote to.
pub async fn collect_antigravity_images(
    ctx: &CancellationToken,
    b: &dyn Backend,
    run_id: &str,
    conversation: &str,
    paths: &[String],
) -> io::Result<()> {
    collect_antigravity_images_with_limits(
        ctx,
        b,
        run_id,
        conversation,
        paths,
        OutboxLimits::default(),
    )
    .await
}

/// Runs [`collect_antigravity_script_with_limits`] in the run's workspace using
/// explicit server-clamped limits.
pub async fn collect_antigravity_images_with_limits(
    ctx: &CancellationToken,
    b: &dyn Backend,
    run_id: &str,
    conversation: &str,
    paths: &[String],
    limits: OutboxLimits,
) -> io::Result<()> {
    if !valid_generated_image_id(conversation) {
        return Err(io::Error::other(format!(
            "runner: bad Antigravity conversation id {conversation:?}"
        )));
    }
    let mut argv: Vec<String> = [
        "sh",
        "-c",
        &collect_antigravity_script_with_limits(limits),
        "sh",
        conversation,
    ]
    .map(String::from)
    .to_vec();
    argv.extend(paths.iter().cloned());
    outbox_exec_with_limit(ctx, b, run_id, argv, limits)
        .await
        .map(|_| ())
}

fn tar_err() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "archive/tar: invalid tar header",
    )
}

fn parse_octal(field: &[u8]) -> io::Result<u64> {
    if field.first().is_some_and(|b| b & 0x80 != 0) {
        // base-256 (GNU) number
        let mut v: u64 = u64::from(field[0] & 0x7f);
        for b in &field[1..] {
            v = v.checked_mul(256).ok_or_else(tar_err)? | u64::from(*b);
        }
        return Ok(v);
    }
    let s: Vec<u8> = field.iter().copied().take_while(|b| *b != 0).collect();
    let s = String::from_utf8_lossy(&s);
    let s = s.trim();
    if s.is_empty() {
        return Ok(0);
    }
    u64::from_str_radix(s, 8).map_err(|_| tar_err())
}

fn cstr(field: &[u8]) -> String {
    let end = field.iter().position(|b| *b == 0).unwrap_or(field.len());
    String::from_utf8_lossy(&field[..end]).into_owned()
}

fn pax_records(data: &[u8]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = data;
    while !rest.is_empty() {
        let Some(sp) = rest.iter().position(|b| *b == b' ') else {
            break;
        };
        let Ok(len) = String::from_utf8_lossy(&rest[..sp]).parse::<usize>() else {
            break;
        };
        if len <= sp + 1 || len > rest.len() {
            break;
        }
        let rec = &rest[sp + 1..len];
        let rec = rec.strip_suffix(b"\n").unwrap_or(rec);
        let rec = String::from_utf8_lossy(rec).into_owned();
        if let Some((k, v)) = rec.split_once('=') {
            out.push((k.to_string(), v.to_string()));
        }
        rest = &rest[len..];
    }
    out
}

/// Lexically cleans the slash-separated names of a tar.
fn path_clean(p: &str) -> String {
    if p.is_empty() {
        return ".".into();
    }
    let rooted = p.starts_with('/');
    let mut out: Vec<&str> = Vec::new();
    for part in p.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if out.last().is_some_and(|l| *l != "..") {
                    out.pop();
                } else if !rooted {
                    out.push("..");
                }
            }
            other => out.push(other),
        }
    }
    let joined = out.join("/");
    match (rooted, joined.is_empty()) {
        (true, _) => format!("/{joined}"),
        (false, true) => ".".into(),
        (false, false) => joined,
    }
}

/// The last element of a slash-separated path.
pub(crate) fn path_base(p: &str) -> String {
    if p.is_empty() {
        return ".".into();
    }
    let t = p.trim_end_matches('/');
    if t.is_empty() {
        return "/".into();
    }
    t.rsplit('/').next().unwrap_or(t).to_string()
}

/// Reads the regular files directly named in the script's tar.
pub fn parse_outbox_tar(data: &[u8]) -> io::Result<Vec<OutboxFile>> {
    parse_outbox_tar_with_limits(data, OutboxLimits::default())
}

/// Reads the regular files directly named in the script's tar using explicit
/// server-clamped limits.
pub fn parse_outbox_tar_with_limits(
    data: &[u8],
    limits: OutboxLimits,
) -> io::Result<Vec<OutboxFile>> {
    let limits = limits.clamped();
    let mut out: Vec<OutboxFile> = Vec::new();
    let mut pos = 0usize;
    let mut pax_path: Option<String> = None;
    let mut pax_size: Option<u64> = None;
    let mut long_name: Option<String> = None;
    loop {
        if pos + 512 > data.len() {
            return Ok(out);
        }
        let hdr = &data[pos..pos + 512];
        if hdr.iter().all(|b| *b == 0) {
            return Ok(out);
        }
        pos += 512;
        // The checksum counts the checksum field as spaces.
        let want = parse_octal(&hdr[148..156])?;
        let sum: u64 = hdr
            .iter()
            .enumerate()
            .map(|(i, b)| {
                if (148..156).contains(&i) {
                    32
                } else {
                    u64::from(*b)
                }
            })
            .sum();
        if sum != want {
            return Err(tar_err());
        }
        let mut size = parse_octal(&hdr[124..136])?;
        let typeflag = hdr[156];
        let mut name = cstr(&hdr[0..100]);
        if &hdr[257..262] == b"ustar" {
            let prefix = cstr(&hdr[345..500]);
            if !prefix.is_empty() {
                name = format!("{prefix}/{name}");
            }
        }
        let padded = |n: u64| -> usize { (n as usize).div_ceil(512) * 512 };
        let take_body = |pos: &mut usize, n: u64| -> io::Result<&[u8]> {
            let n_us = usize::try_from(n).map_err(|_| tar_err())?;
            let end = pos.checked_add(n_us).ok_or_else(tar_err)?;
            if end > data.len() {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "unexpected EOF",
                ));
            }
            let body = &data[*pos..end];
            *pos = (*pos + padded(n)).min(data.len());
            Ok(body)
        };
        match typeflag {
            b'x' => {
                let body = take_body(&mut pos, size)?;
                for (k, v) in pax_records(body) {
                    match k.as_str() {
                        "path" => pax_path = Some(v),
                        "size" => pax_size = v.parse().ok(),
                        _ => {}
                    }
                }
                continue;
            }
            b'g' => {
                take_body(&mut pos, size)?;
                continue;
            }
            b'L' => {
                let body = take_body(&mut pos, size)?;
                long_name = Some(cstr(body));
                continue;
            }
            b'K' => {
                take_body(&mut pos, size)?;
                continue;
            }
            _ => {}
        }
        if let Some(p) = pax_path.take() {
            name = p;
        } else if let Some(l) = long_name.take() {
            name = l;
        }
        if let Some(s) = pax_size.take() {
            size = s;
        }
        let regular = typeflag == b'0' || (typeflag == 0 && !name.ends_with('/'));
        let has_body = matches!(typeflag, b'0' | 0 | b'7');
        let clean = path_clean(&name);
        let keep = regular
            && size <= limits.max_file_bytes as u64
            && clean == path_base(&clean)
            && !clean.starts_with('.')
            && out.len() < limits.max_files;
        if !keep {
            if has_body {
                take_body(&mut pos, size)?;
            }
            continue;
        }
        let body = take_body(&mut pos, size)?;
        out.push(OutboxFile {
            name: clean,
            data: body.to_vec(),
        });
    }
}

/// Runs `argv` in the run's workspace on a start-only backend and returns its
/// stdout and stderr.
pub async fn outbox_exec(
    ctx: &CancellationToken,
    b: &dyn Backend,
    run_id: &str,
    argv: Vec<String>,
) -> io::Result<(Vec<u8>, Vec<u8>)> {
    outbox_exec_with_limit(ctx, b, run_id, argv, OutboxLimits::default()).await
}

async fn outbox_exec_with_limit(
    ctx: &CancellationToken,
    b: &dyn Backend,
    run_id: &str,
    argv: Vec<String>,
    limits: OutboxLimits,
) -> io::Result<(Vec<u8>, Vec<u8>)> {
    let limits = limits.clamped();
    let short = &uuid::Uuid::new_v4().to_string()[..8];
    let proc = b
        .start(
            ctx,
            run_id,
            ExecSpec {
                name: format!("vesper-outbox-{run_id}-{short}"),
                argv,
                ..ExecSpec::default()
            },
        )
        .await?;
    // Bounded: the script already limits what it emits, this stops anything else.
    let limit: u64 = (limits.max_files as u64)
        .saturating_mul((limits.max_file_bytes as u64).saturating_add(1024))
        .saturating_add(1 << 20);
    let stdout = proc.take_stdout();
    let stderr = proc.take_stderr();
    let read = |r: Option<super::backend::ProcessReader>, limit: u64| async move {
        let mut buf = Vec::new();
        if let Some(r) = r {
            let _ = r.take(limit).read_to_end(&mut buf).await;
        }
        buf
    };
    let (out_b, err_b) = tokio::join!(read(stdout, limit), read(stderr, 1 << 20));
    let waited = proc.wait().await;
    proc.close();
    let code = waited?;
    if code != 0 {
        return Err(io::Error::other(format!(
            "exit {code}: {}",
            String::from_utf8_lossy(&err_b).trim()
        )));
    }
    Ok((out_b, err_b))
}

/// Reads the outbox through a start-only backend.
pub async fn read_outbox_exec(
    ctx: &CancellationToken,
    b: &dyn Backend,
    run_id: &str,
) -> io::Result<(Vec<OutboxFile>, Vec<String>)> {
    read_outbox_exec_with_limits(ctx, b, run_id, OutboxLimits::default()).await
}

/// Reads the outbox through a start-only backend using explicit server-clamped
/// limits.
pub async fn read_outbox_exec_with_limits(
    ctx: &CancellationToken,
    b: &dyn Backend,
    run_id: &str,
    limits: OutboxLimits,
) -> io::Result<(Vec<OutboxFile>, Vec<String>)> {
    let limits = limits.clamped();
    let argv = ["sh", "-c", &outbox_script_with_limits(limits)]
        .map(String::from)
        .to_vec();
    let (out, err_out) = outbox_exec_with_limit(ctx, b, run_id, argv, limits).await?;
    let mut skipped = Vec::new();
    for line in String::from_utf8_lossy(&err_out).lines() {
        let parts: Vec<&str> = line.splitn(3, '\t').collect();
        if parts.len() == 3 && parts[0] == "skip" {
            skipped.push(format!("{}: {}", parts[1], parts[2]));
        }
    }
    let files = parse_outbox_tar_with_limits(&out, limits)?;
    Ok((files, skipped))
}

/// Removes the named files through a start-only backend.
pub async fn remove_outbox_exec(
    ctx: &CancellationToken,
    b: &dyn Backend,
    run_id: &str,
    names: &[String],
) -> io::Result<()> {
    let safe: Vec<&String> = names
        .iter()
        .filter(|n| !n.is_empty() && !n.contains('/'))
        .collect();
    if safe.is_empty() {
        return Ok(());
    }
    let mut argv = vec![
        "sh".to_string(),
        "-c".to_string(),
        format!(r#"cd {OUTBOX_DIR} && for f in "$@"; do rm -f -- "./$f"; done"#),
        "sh".to_string(),
    ];
    argv.extend(safe.into_iter().cloned());
    outbox_exec(ctx, b, run_id, argv).await.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::Arc;

    #[must_use]
    fn outbox_fixture(dir: &Path) -> tempfile::TempDir {
        let outside = tempfile::tempdir().expect("tempdir");
        let secret = outside.path().join("secret.png");
        fs::write(&secret, "secret").expect("write");
        let ob = dir.join(".vesper-run/outbox");
        fs::create_dir_all(ob.join("adir")).expect("mkdir");
        for (name, body) in [("a.png", "A"), ("b.png", "B"), (".hidden.png", "H")] {
            fs::write(ob.join(name), body).expect("write");
        }
        symlink(&secret, ob.join("escape.png")).expect("link");
        outside
    }

    fn names(files: &[OutboxFile]) -> String {
        files
            .iter()
            .map(|f| format!("{}={}", f.name, String::from_utf8_lossy(&f.data)))
            .collect::<Vec<_>>()
            .join(",")
    }

    #[tokio::test]
    async fn local_read_outbox() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let l = Fake::new(tmp.path());
        let ctx = CancellationToken::new();
        l.ensure_workspace(&ctx, "run").await.expect("ensure");
        let (files, skipped) = l.read_outbox(&ctx, "run").await.expect("read");
        assert!(files.is_empty() && skipped.is_empty());
        let _outside = outbox_fixture(Path::new(&l.workspace_dir("run")));
        let (files, skipped) = l.read_outbox(&ctx, "run").await.expect("read");
        assert_eq!(names(&files), "a.png=A,b.png=B");
        let s = skipped.join("|");
        assert!(
            s.contains("adir: not a regular file") && s.contains("escape.png: not a regular file"),
            "{s}"
        );
        let rm = ["a.png", "../../escape", "missing.png"].map(String::from);
        l.remove_outbox(&ctx, "run", &rm).await.expect("remove");
        assert!(
            !Path::new(&l.workspace_dir("run"))
                .join(".vesper-run/outbox/a.png")
                .exists()
        );
    }

    #[tokio::test]
    async fn local_read_outbox_linked_directory() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let l = Fake::new(tmp.path());
        let ctx = CancellationToken::new();
        l.ensure_workspace(&ctx, "run").await.expect("ensure");
        let outside = tempfile::tempdir().expect("tempdir");
        fs::write(outside.path().join("x.png"), "x").expect("write");
        let ws = PathBuf::from(l.workspace_dir("run"));
        fs::create_dir_all(ws.join(".vesper-run")).expect("mkdir");
        symlink(outside.path(), ws.join(".vesper-run/outbox")).expect("link");
        assert!(
            l.read_outbox(&ctx, "run").await.is_err(),
            "followed a link out of the workspace"
        );
    }

    fn run_script(dir: &Path) -> (bool, Vec<u8>, String) {
        let o = Command::new("sh")
            .args(["-c", &outbox_script()])
            .current_dir(dir)
            .output()
            .expect("sh");
        (
            o.status.success(),
            o.stdout,
            String::from_utf8_lossy(&o.stderr).into_owned(),
        )
    }

    #[test]
    fn outbox_script_and_tar() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dir = tmp.path();
        let _outside = outbox_fixture(dir);
        let ob = dir.join(".vesper-run/outbox");
        for n in ["c", "d", "e", "f", "g", "h", "i", "j"] {
            fs::write(ob.join(format!("{n}.png")), n).expect("write");
        }
        let (ok, stdout, stderr) = run_script(dir);
        assert!(ok, "{stderr}");
        let files = parse_outbox_tar(&stdout).expect("tar");
        assert!(
            files.len() == OUTBOX_MAX_FILES && files[0].name == "a.png" && files[1].name == "b.png",
            "{}",
            names(&files)
        );
        for f in &files {
            assert!(
                f.name != "escape.png" && !f.name.starts_with('.'),
                "took {}",
                f.name
            );
        }
        for want in [
            "skip\tadir\tnot a regular file",
            "skip\tescape.png\tnot a regular file",
            "files in one turn",
        ] {
            assert!(stderr.contains(want), "stderr missing {want:?}:\n{stderr}");
        }
        let empty = tempfile::tempdir().expect("tempdir");
        let (ok, out, _) = run_script(empty.path());
        assert!(ok && out.is_empty());
    }

    #[test]
    fn outbox_script_linked_directories() {
        let outside = tempfile::tempdir().expect("tempdir");
        fs::write(outside.path().join("x.png"), "x").expect("write");
        let (ws1, ws2) = (
            tempfile::tempdir().expect("t"),
            tempfile::tempdir().expect("t"),
        );
        symlink(outside.path(), ws1.path().join(".vesper-run")).expect("link");
        fs::create_dir_all(ws2.path().join(".vesper-run")).expect("mkdir");
        symlink(outside.path(), ws2.path().join(".vesper-run/outbox")).expect("link");
        fs::create_dir(outside.path().join("outbox")).expect("mkdir");
        fs::write(outside.path().join("outbox/y.png"), "y").expect("write");
        for dir in [ws1.path(), ws2.path()] {
            let (ok, out, _) = run_script(dir);
            assert!(
                ok && out.is_empty(),
                "{}: read through a link: {:?}",
                dir.display(),
                out
            );
        }
    }

    fn fake_with_codex_home(dir: &Path, home: &Path) -> Fake {
        let mut l = Fake::new(dir);
        let home = format!("CODEX_HOME={}", home.display());
        l.env = Some(Arc::new(move || vec![home.clone()]));
        l
    }

    fn write_file(p: &Path, body: &str) {
        fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
        fs::write(p, body).expect("write");
    }

    #[tokio::test]
    async fn collect_generated_images_takes_only_the_threads_images() {
        let home = tempfile::tempdir().expect("tempdir");
        let tmp = tempfile::tempdir().expect("tempdir");
        let l = fake_with_codex_home(tmp.path(), home.path());
        let ctx = CancellationToken::new();
        l.ensure_workspace(&ctx, "run").await.expect("ensure");
        let gen_dir = home.path().join("generated_images");
        let thread = gen_dir.join("thread-1");
        let secret_dir = tempfile::tempdir().expect("tempdir");
        let secret = secret_dir.path().join("secret.png");
        write_file(&secret, "secret");
        write_file(&thread.join("ig_1.png"), "IMG");
        write_file(&thread.join("UPPER.JPG"), "JPG");
        write_file(&thread.join("notes.txt"), "txt");
        write_file(&thread.join(".hidden.png"), "hidden");
        write_file(&thread.join("-flag.png"), "flag");
        write_file(&thread.join("kept.png"), "new");
        write_file(&gen_dir.join("thread-2/other.png"), "other thread");
        symlink(&secret, thread.join("link.png")).expect("link");
        fs::create_dir(thread.join("sub.png")).expect("mkdir");
        write_file(
            &Path::new(&l.workspace_dir("run"))
                .join(OUTBOX_DIR)
                .join("kept.png"),
            "old",
        );

        collect_generated_images(&ctx, &l, "run", "thread-1")
            .await
            .expect("collect");
        let (files, _) = l.read_outbox(&ctx, "run").await.expect("read");
        assert_eq!(names(&files), "UPPER.JPG=JPG,ig_1.png=IMG,kept.png=old");

        symlink(gen_dir.join("thread-2"), gen_dir.join("linked")).expect("link");
        for id in ["linked", "missing"] {
            collect_generated_images(&ctx, &l, "run", id)
                .await
                .unwrap_or_else(|e| panic!("{id}: {e}"));
        }
        let (files, _) = l.read_outbox(&ctx, "run").await.expect("read");
        assert_eq!(files.len(), 3, "collected through {}", names(&files));
        for id in ["", ".", "..", "../thread-2", "a/b", "-r", "$(id)"] {
            assert!(
                collect_generated_images(&ctx, &l, "run", id).await.is_err(),
                "accepted thread id {id:?}"
            );
        }
    }

    #[tokio::test]
    async fn collect_generated_images_linked_outbox() {
        let home = tempfile::tempdir().expect("tempdir");
        write_file(&home.path().join("generated_images/t1/a.png"), "a");
        let tmp = tempfile::tempdir().expect("tempdir");
        let l = fake_with_codex_home(tmp.path(), home.path());
        let ctx = CancellationToken::new();
        l.ensure_workspace(&ctx, "run").await.expect("ensure");
        let outside = tempfile::tempdir().expect("tempdir");
        let ws = PathBuf::from(l.workspace_dir("run"));
        fs::create_dir_all(ws.join(".vesper-run")).expect("mkdir");
        symlink(outside.path(), ws.join(OUTBOX_DIR)).expect("link");
        collect_generated_images(&ctx, &l, "run", "t1")
            .await
            .expect("collect");
        assert_eq!(
            fs::read_dir(outside.path()).expect("dir").count(),
            0,
            "wrote through the link"
        );
    }

    #[tokio::test]
    async fn exec_roundtrip_through_a_start_only_backend() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let l = Fake::new(tmp.path());
        let ctx = CancellationToken::new();
        l.ensure_workspace(&ctx, "run").await.expect("ensure");
        let _outside = outbox_fixture(Path::new(&l.workspace_dir("run")));
        let (files, skipped) = read_outbox_exec(&ctx, &l, "run").await.expect("read");
        assert_eq!(names(&files), "a.png=A,b.png=B");
        assert_eq!(skipped.len(), 2, "{skipped:?}");
        remove_outbox_exec(&ctx, &l, "run", &["a.png".to_string(), "x/y".to_string()])
            .await
            .expect("rm");
        let (files, _) = read_outbox_exec(&ctx, &l, "run").await.expect("read");
        assert_eq!(names(&files), "b.png=B");
    }

    #[test]
    fn tar_headers_are_rechecked() {
        // A directory entry, a nested name and a bad checksum are not taken.
        let mut blk = vec![0u8; 512];
        blk[..4].copy_from_slice(b"a/b\0");
        assert!(parse_outbox_tar(&blk).is_err());
        assert!(parse_outbox_tar(&[0u8; 1024]).expect("empty").is_empty());
        assert_eq!(path_base("a/b/"), "b");
        assert_eq!(path_clean("./a//b/../c"), "a/c");
    }

    #[tokio::test]
    async fn custom_outbox_limits_collect_20_frame_spritesheet_batch() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let l = Fake::new(tmp.path());
        let ctx = CancellationToken::new();
        l.ensure_workspace(&ctx, "run").await.expect("ensure");
        let outbox = Path::new(&l.workspace_dir("run")).join(OUTBOX_DIR);
        fs::create_dir_all(&outbox).expect("mkdir");
        for i in 0..20 {
            fs::write(outbox.join(format!("frame_{i:02}.png")), format!("F{i}")).expect("write");
        }

        // Default limit (8) skips frames beyond 8.
        let (default_files, default_skipped) =
            read_outbox_exec(&ctx, &l, "run").await.expect("default");
        assert_eq!(default_files.len(), OUTBOX_MAX_FILES);
        assert_eq!(default_skipped.len(), 20 - OUTBOX_MAX_FILES);

        // Space override (32) collects all 20 frames cleanly across both direct and exec paths.
        let limits = OutboxLimits {
            max_files: 32,
            max_file_bytes: OUTBOX_MAX_FILE_BYTES,
        };
        let (exec_files, exec_skipped) = read_outbox_exec_with_limits(&ctx, &l, "run", limits)
            .await
            .expect("exec 20");
        assert_eq!(exec_files.len(), 20);
        assert!(exec_skipped.is_empty(), "{exec_skipped:?}");

        let (direct_files, direct_skipped) = l
            .read_outbox_files_with_limits("run", limits)
            .expect("direct 20");
        assert_eq!(direct_files.len(), 20);
        assert!(direct_skipped.is_empty(), "{direct_skipped:?}");
    }

    #[tokio::test]
    async fn collect_antigravity_images_handles_isolated_home_and_fallback() {
        let home = tempfile::tempdir().expect("home");
        let tmp_base = tempfile::tempdir().expect("tmp_base");
        let ws_tmp = tempfile::tempdir().expect("ws_tmp");
        let mut l = Fake::new(ws_tmp.path());
        let env_home = format!("HOME={}", home.path().display());
        let env_tmp = format!("TMPDIR={}", tmp_base.path().display());
        l.env = Some(Arc::new(move || vec![env_home.clone(), env_tmp.clone()]));
        let ctx = CancellationToken::new();
        l.ensure_workspace(&ctx, "run").await.expect("ensure");

        let parent_conv = "11111111-2222-3333-4444-555555555555";
        let sub_conv = "99999999-8888-7777-6666-555555555555";
        let iso = tmp_base.path().join("vesper-agy-home-abc12345");

        // Subagent image persisted under real $HOME/.gemini/.../brain/<sub_conv>,
        // reported via the isolated home path.
        let real_brain = home
            .path()
            .join(".gemini/state/brain")
            .join(sub_conv)
            .join("tower.png");
        write_file(&real_brain, "BRAIN");
        let reported_brain = iso
            .join(".gemini/state/brain")
            .join(sub_conv)
            .join("tower.png");

        // Artifact saved only inside the isolated home.
        let iso_artifact = iso
            .join(".gemini/state/artifacts")
            .join(parent_conv)
            .join("map.png");
        write_file(&iso_artifact, "ISO");

        // Untrusted path outside $HOME/.gemini and outside TMPDIR must be ignored.
        let outside = tempfile::tempdir().expect("outside");
        let secret = outside
            .path()
            .join("vesper-agy-home-evil/.gemini/state/artifacts/c/secret.png");
        write_file(&secret, "SECRET");

        collect_antigravity_images_with_limits(
            &ctx,
            &l,
            "run",
            parent_conv,
            &[
                reported_brain.to_string_lossy().into_owned(),
                iso_artifact.to_string_lossy().into_owned(),
                secret.to_string_lossy().into_owned(),
            ],
            OutboxLimits::default(),
        )
        .await
        .expect("collect reported");
        let (files, _) = l.read_outbox(&ctx, "run").await.expect("read");
        assert_eq!(
            names(&files),
            "agy-11111111-map.png=ISO,agy-11111111-tower.png=BRAIN"
        );

        // Fallback find by conversation directory when no paths were reported.
        l.remove_outbox(
            &ctx,
            "run",
            &[
                "agy-11111111-map.png".into(),
                "agy-11111111-tower.png".into(),
            ],
        )
        .await
        .expect("clear");
        let fallback_img = home
            .path()
            .join(".gemini/state/brain")
            .join(parent_conv)
            .join("fallback.png");
        write_file(&fallback_img, "FALLBACK");
        collect_antigravity_images(&ctx, &l, "run", parent_conv, &[])
            .await
            .expect("collect fallback");
        let (files, _) = l.read_outbox(&ctx, "run").await.expect("read fallback");
        assert_eq!(names(&files), "agy-11111111-fallback.png=FALLBACK");
    }
}
