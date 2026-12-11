//! Linux-guest client for the host macOS build sandbox broker API (`mac.vesper.internal`),
//! ported from `server/internal/macclient/macclient.go`.

use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Component, Path};
use std::process::Stdio;
use std::time::UNIX_EPOCH;

use bytes::Bytes;
use http::{Method, Request, StatusCode, header};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper_util::client::legacy::Client as HyperClient;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use tokio::io::{AsyncRead, AsyncWriteExt};
use tokio::process::Command;
use vesper_guest_proto::{
    ExecExit, FRAME_EXEC_EXIT, FRAME_STDERR, FRAME_STDOUT, MAC_PATH_AGENT_LOG, MAC_PATH_EXEC,
    MAC_PATH_PLAN, MAC_PATH_PULL, MAC_PATH_START, MAC_PATH_UPLOAD, MacExecReq, MacFile,
    MacManifest, MacPlanResp, MacPullReq, MacStatus, clean_mac_path, read_frame,
    write_mac_manifest,
};

/// Hostname of the run's host macOS build sandbox broker inside the Linux microVM.
pub const INTERNAL_MAC_HOST: &str = "mac.vesper.internal";

/// Returned when the host has no macOS sandbox configured (HTTP 404).
pub const ERR_NOT_ENABLED_MSG: &str = "macOS builds aren't enabled on this Vesper (host sandbox-exec is disabled or unavailable; see docs/dev/microvm-architecture.md)";

/// Go's `fs.ModeSymlink` bit (`1 << (32 - 1 - 4)`).
const GO_MODE_SYMLINK: u32 = 1 << 27;

#[derive(Debug)]
pub enum MacClientError {
    NotEnabled,
    Message(String),
}

#[cfg(test)]
impl MacClientError {
    pub fn is_not_enabled(&self) -> bool {
        matches!(self, Self::NotEnabled)
    }
}

impl fmt::Display for MacClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotEnabled => f.write_str(ERR_NOT_ENABLED_MSG),
            Self::Message(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for MacClientError {}

impl From<io::Error> for MacClientError {
    fn from(err: io::Error) -> Self {
        Self::Message(err.to_string())
    }
}

impl From<vesper_guest_proto::Error> for MacClientError {
    fn from(err: vesper_guest_proto::Error) -> Self {
        Self::Message(err.to_string())
    }
}

pub type Result<T> = std::result::Result<T, MacClientError>;

/// HTTP client talking to the run's host macOS build sandbox broker at `base_url`.
pub struct Client {
    base_url: String,
    http: HyperClient<HttpConnector, Full<Bytes>>,
}

impl Client {
    pub fn new(base_url: impl Into<String>) -> Self {
        let http = HyperClient::builder(TokioExecutor::new()).build_http();
        Self {
            base_url: base_url.into(),
            http,
        }
    }

    async fn post(
        &self,
        path: &str,
        content_type: &str,
        body: Bytes,
    ) -> Result<hyper::Response<Incoming>> {
        let url = format!("{}{}", self.base_url.trim_end_matches('/'), path);
        let req = Request::builder()
            .method(Method::POST)
            .uri(&url)
            .header(header::CONTENT_TYPE, content_type)
            .body(Full::new(body))
            .map_err(|e| MacClientError::Message(e.to_string()))?;

        let res = self
            .http
            .request(req)
            .await
            .map_err(|e| MacClientError::Message(e.to_string()))?;

        let status = res.status();
        if status == StatusCode::NOT_FOUND {
            return Err(MacClientError::NotEnabled);
        }
        if !status.is_success() {
            let body_bytes = read_limited_body(res.into_body(), 8 << 10).await?;
            let msg = String::from_utf8_lossy(&body_bytes).trim().to_owned();
            let reason = status.canonical_reason().unwrap_or("");
            let status_text = if reason.is_empty() {
                status.as_u16().to_string()
            } else {
                format!("{} {reason}", status.as_u16())
            };
            return Err(MacClientError::Message(format!("{status_text}: {msg}")));
        }
        Ok(res)
    }

    async fn post_json<T: serde::Serialize>(
        &self,
        path: &str,
        value: &T,
    ) -> Result<hyper::Response<Incoming>> {
        let body = serde_json::to_vec(value).map_err(|e| MacClientError::Message(e.to_string()))?;
        self.post(path, "application/json", Bytes::from(body)).await
    }

    /// Prepares the run's host macOS build sandbox, reporting progress lines to `status`.
    pub async fn start<W: Write + ?Sized>(&self, mut status: Option<&mut W>) -> Result<()> {
        let res = self
            .post(MAC_PATH_START, "application/json", Bytes::new())
            .await?;
        let mut body = res.into_body();
        let mut buf = Vec::new();
        while let Some(frame) = body.frame().await {
            let frame = frame.map_err(|e| MacClientError::Message(e.to_string()))?;
            let Ok(data) = frame.into_data() else {
                continue;
            };
            buf.extend_from_slice(&data);
            while let Some(nl) = buf.iter().position(|&b| b == b'\n') {
                let mut line = buf.drain(..=nl).collect::<Vec<u8>>();
                line.pop();
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                if let Some(true) = handle_status_line(&line, status.as_deref_mut())? {
                    return Ok(());
                }
            }
        }
        if !buf.is_empty()
            && let Some(true) = handle_status_line(&buf, status)?
        {
            return Ok(());
        }
        Err(MacClientError::Message(
            "the broker ended the start without saying the macOS sandbox is ready".to_owned(),
        ))
    }

    /// Returns diagnostic paths/status from the host macOS sandbox broker.
    pub async fn agent_log(&self) -> Result<String> {
        let res = self
            .post(MAC_PATH_AGENT_LOG, "application/json", Bytes::new())
            .await?;
        let bytes = read_limited_body(res.into_body(), 1 << 20).await?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Sends files in `manifest` that the macOS copy lacks or has stale, and
    /// deletes files under `manifest.root` that `manifest` no longer lists.
    pub async fn sync(&self, workspace: &Path, manifest: &MacManifest) -> Result<usize> {
        let res = self
            .post_json(MAC_PATH_PLAN, manifest)
            .await
            .map_err(|e| wrap_or_preserve("plan sync", e))?;
        let body = read_limited_body(res.into_body(), 32 << 20)
            .await
            .map_err(|e| MacClientError::Message(format!("plan sync: {e}")))?;
        let plan: MacPlanResp = serde_json::from_slice(&body)
            .map_err(|e| MacClientError::Message(format!("plan sync: {e}")))?;

        let payload = build_upload_payload(workspace, manifest, &plan.need)
            .await
            .map_err(|e| MacClientError::Message(format!("upload: {e}")))?;
        let _res = self
            .post(
                MAC_PATH_UPLOAD,
                "application/octet-stream",
                Bytes::from(payload),
            )
            .await
            .map_err(|e| wrap_or_preserve("upload", e))?;
        Ok(plan.need.len())
    }

    /// Runs `req` in the macOS sandbox, streaming output to `stdout`/`stderr`, and
    /// returns `(exit_code, optional_error)`.
    pub async fn exec<O: Write + ?Sized, E: Write + ?Sized>(
        &self,
        req: &MacExecReq,
        stdout: &mut O,
        stderr: &mut E,
    ) -> std::result::Result<i32, (i32, MacClientError)> {
        let res = self
            .post_json(MAC_PATH_EXEC, req)
            .await
            .map_err(|e| (-1, e))?;
        let mut reader = body_to_reader(res.into_body());
        read_exec_stream(&mut reader, stdout, stderr).await
    }

    /// Copies `paths` (relative to `workspace`) from the macOS sandbox into `workspace`.
    pub async fn pull<E: Write + ?Sized>(
        &self,
        workspace: &Path,
        paths: &[String],
        stderr: &mut E,
    ) -> Result<()> {
        let req = MacPullReq {
            paths: paths.to_vec(),
        };
        let res = self.post_json(MAC_PATH_PULL, &req).await?;
        let mut reader = body_to_reader(res.into_body());
        let mut archive = Vec::new();
        let code = match read_exec_stream(&mut reader, &mut archive, stderr).await {
            Ok(code) => code,
            Err((_code, err)) => return Err(err),
        };
        if code != 0 {
            return Err(MacClientError::Message(format!(
                "tar in the macOS sandbox exited {code}"
            )));
        }
        extract_tar(archive.as_slice(), workspace)
    }
}

fn wrap_or_preserve(prefix: &str, err: MacClientError) -> MacClientError {
    match err {
        MacClientError::NotEnabled => MacClientError::NotEnabled,
        MacClientError::Message(m) => MacClientError::Message(format!("{prefix}: {m}")),
    }
}

fn handle_status_line<W: Write + ?Sized>(
    line: &[u8],
    status: Option<&mut W>,
) -> Result<Option<bool>> {
    let st: MacStatus = serde_json::from_slice(line).map_err(|e| {
        MacClientError::Message(format!(
            "bad status line {:?}: {e}",
            String::from_utf8_lossy(line)
        ))
    })?;
    match st.status.as_str() {
        "ready" => Ok(Some(true)),
        "error" => Err(MacClientError::Message(st.message)),
        _ => {
            if let Some(w) = status
                && !st.message.is_empty()
            {
                let _ = writeln!(w, "mac: {}", st.message);
            }
            Ok(Some(false))
        }
    }
}

async fn read_limited_body(mut body: Incoming, max_bytes: usize) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|e| MacClientError::Message(e.to_string()))?;
        let Ok(data) = frame.into_data() else {
            continue;
        };
        let remaining = max_bytes.saturating_sub(out.len());
        if remaining == 0 {
            break;
        }
        let take = remaining.min(data.len());
        out.extend_from_slice(&data[..take]);
    }
    Ok(out)
}

fn body_to_reader(mut body: Incoming) -> tokio::io::DuplexStream {
    let (mut writer, reader) = tokio::io::duplex(64 * 1024);
    tokio::spawn(async move {
        while let Some(Ok(frame)) = body.frame().await {
            let Ok(data) = frame.into_data() else {
                continue;
            };
            if writer.write_all(&data).await.is_err() {
                break;
            }
        }
        let _ = writer.shutdown().await;
    });
    reader
}

/// Lists tracked and non-ignored untracked files of the git checkout at `root`,
/// with paths relative to `workspace`.
pub async fn list_files(workspace: &Path, root: &Path) -> Result<MacManifest> {
    let rel_root = rel_dir(workspace, root)?;
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|e| MacClientError::Message(format!("git ls-files in {}: {e}", root.display())))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        return Err(MacClientError::Message(format!(
            "git ls-files in {}: {}: {stderr}",
            root.display(),
            output.status
        )));
    }

    let mut files = Vec::new();
    for raw in output.stdout.split(|&b| b == 0) {
        if raw.is_empty() {
            continue;
        }
        let name = String::from_utf8_lossy(raw);
        let full = root.join(name.as_ref());
        let meta = match fs::symlink_metadata(&full) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(MacClientError::from(e)),
        };
        let ft = meta.file_type();
        if !ft.is_file() && !ft.is_symlink() {
            continue;
        }
        let mut mode = meta.permissions().mode() & 0o777;
        if ft.is_symlink() {
            mode |= GO_MODE_SYMLINK;
        }
        let mtime_ns = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .and_then(|d| i64::try_from(d.as_nanos()).ok())
            .unwrap_or(0);
        let slash_name = name.replace('\\', "/");
        let rel_path = if rel_root.is_empty() {
            slash_name
        } else {
            format!("{rel_root}/{slash_name}")
        };
        let size = i64::try_from(meta.size()).unwrap_or(i64::MAX);
        files.push(MacFile {
            path: rel_path,
            size,
            mode,
            mtime_ns,
        });
    }

    Ok(MacManifest {
        root: rel_root,
        files,
    })
}

async fn build_upload_payload(
    workspace: &Path,
    manifest: &MacManifest,
    need: &[String],
) -> Result<Vec<u8>> {
    let mut payload = Vec::new();
    write_mac_manifest(&mut payload, manifest).await?;

    let ws = workspace.to_path_buf();
    let need = need.to_vec();
    let tar_bytes = tokio::task::spawn_blocking(move || -> io::Result<Vec<u8>> {
        let mut buf = Vec::new();
        {
            let mut builder = tar::Builder::new(&mut buf);
            builder.follow_symlinks(false);
            for rel in &need {
                add_to_tar(&mut builder, &ws, rel)?;
            }
            builder.finish()?;
        }
        Ok(buf)
    })
    .await
    .map_err(|e| MacClientError::Message(e.to_string()))??;

    payload.extend_from_slice(&tar_bytes);
    Ok(payload)
}

fn add_to_tar<W: Write>(
    builder: &mut tar::Builder<W>,
    workspace: &Path,
    rel: &str,
) -> io::Result<()> {
    let full = workspace.join(rel);
    let meta = fs::symlink_metadata(&full)?;
    let ft = meta.file_type();
    let mut hdr = tar::Header::new_ustar();
    hdr.set_mode(meta.permissions().mode() & 0o777);
    hdr.set_uid(0);
    hdr.set_gid(0);
    if let Ok(mtime) = meta.modified().and_then(|t| {
        t.duration_since(UNIX_EPOCH)
            .map_err(|e| io::Error::other(e.to_string()))
    }) {
        hdr.set_mtime(mtime.as_secs());
    }

    if ft.is_symlink() {
        let target = fs::read_link(&full)?;
        hdr.set_entry_type(tar::EntryType::Symlink);
        hdr.set_size(0);
        builder.append_link(&mut hdr, rel, target)?;
        return Ok(());
    }

    if ft.is_file() {
        let size = meta.len();
        hdr.set_entry_type(tar::EntryType::Regular);
        hdr.set_size(size);
        let file = File::open(&full)?;
        // Bound the copy to the header's size in case the file grew.
        builder.append_data(&mut hdr, rel, file.take(size))?;
    }
    Ok(())
}

/// Reads `vesper-guest-proto` stdout/stderr frames until `FRAME_EXEC_EXIT`.
pub async fn read_exec_stream<R, O, E>(
    r: &mut R,
    stdout: &mut O,
    stderr: &mut E,
) -> std::result::Result<i32, (i32, MacClientError)>
where
    R: AsyncRead + Unpin + ?Sized,
    O: Write + ?Sized,
    E: Write + ?Sized,
{
    loop {
        let frame = match read_frame(r).await {
            Ok(f) => f,
            Err(vesper_guest_proto::Error::Eof) => {
                return Err((
                    -1,
                    MacClientError::Message(
                        "the macOS sandbox connection ended before the command did".to_owned(),
                    ),
                ));
            }
            Err(vesper_guest_proto::Error::Io(e))
                if matches!(
                    e.kind(),
                    io::ErrorKind::UnexpectedEof | io::ErrorKind::BrokenPipe
                ) =>
            {
                return Err((
                    -1,
                    MacClientError::Message(
                        "the macOS sandbox connection ended before the command did".to_owned(),
                    ),
                ));
            }
            Err(e) => return Err((-1, MacClientError::from(e))),
        };
        match frame.frame_type {
            FRAME_STDOUT => {
                if let Err(e) = stdout.write_all(&frame.data) {
                    return Err((-1, MacClientError::from(e)));
                }
            }
            FRAME_STDERR => {
                if let Err(e) = stderr.write_all(&frame.data) {
                    return Err((-1, MacClientError::from(e)));
                }
            }
            FRAME_EXEC_EXIT => {
                let ex: ExecExit = serde_json::from_slice(&frame.data)
                    .map_err(|e| (-1, MacClientError::Message(e.to_string())))?;
                let code = i32::try_from(ex.code).unwrap_or(1);
                if !ex.error.is_empty() {
                    return Err((code, MacClientError::Message(ex.error)));
                }
                return Ok(code);
            }
            other => {
                return Err((
                    -1,
                    MacClientError::Message(format!("unexpected frame type {other}")),
                ));
            }
        }
    }
}

/// Safely extracts regular files, directories, and symlinks from `r` strictly
/// inside `workspace`, rejecting path traversal or symlink escapes.
pub fn extract_tar<R: Read>(r: R, workspace: &Path) -> Result<()> {
    let ws_canon = fs::canonicalize(workspace)?;
    let mut archive = tar::Archive::new(r);
    let entries = archive.entries()?;
    for entry in entries {
        let mut entry = entry?;
        let raw_path = entry.path()?.to_string_lossy().into_owned();
        let trimmed = raw_path.strip_prefix("./").unwrap_or(&raw_path);
        let name = clean_mac_path(trimmed, true)?;
        if name.is_empty() {
            continue;
        }
        let mode = entry.header().mode().unwrap_or(0o644) & 0o777;
        let entry_type = entry.header().entry_type();
        match entry_type {
            tar::EntryType::Directory => {
                ensure_confined_dir(&ws_canon, Path::new(&name))?;
            }
            tar::EntryType::Regular => {
                let rel = Path::new(&name);
                if let Some(parent) = rel.parent()
                    && !parent.as_os_str().is_empty()
                {
                    ensure_confined_dir(&ws_canon, parent)?;
                }
                let target = ws_canon.join(rel);
                reject_if_parent_escapes(&ws_canon, &target)?;
                let _ = fs::remove_file(&target);
                let mut file = File::create(&target)?;
                io::copy(&mut entry, &mut file)?;
                fs::set_permissions(&target, fs::Permissions::from_mode(mode | 0o200))?;
            }
            tar::EntryType::Symlink => {
                let rel = Path::new(&name);
                if let Some(parent) = rel.parent()
                    && !parent.as_os_str().is_empty()
                {
                    ensure_confined_dir(&ws_canon, parent)?;
                }
                let target = ws_canon.join(rel);
                reject_if_parent_escapes(&ws_canon, &target)?;
                let _ = fs::remove_file(&target);
                if let Some(link_target) = entry.link_name()? {
                    symlink(link_target.as_ref(), &target)?;
                }
            }
            _ => {
                // Devices, hard links and the like aren't build outputs.
            }
        }
    }
    Ok(())
}

/// Creates every component of `rel` inside `root`, refusing to traverse any
/// existing symlink component that could redirect writes outside `root`.
fn ensure_confined_dir(root: &Path, rel: &Path) -> Result<()> {
    let mut cur = root.to_path_buf();
    for comp in rel.components() {
        match comp {
            Component::Normal(seg) => {
                cur.push(seg);
                match fs::symlink_metadata(&cur) {
                    Ok(meta) => {
                        if meta.file_type().is_symlink() {
                            return Err(MacClientError::Message(format!(
                                "refusing to traverse symlink {} while extracting",
                                cur.display()
                            )));
                        }
                        if !meta.is_dir() {
                            return Err(MacClientError::Message(format!(
                                "path {} exists and is not a directory",
                                cur.display()
                            )));
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {
                        fs::create_dir(&cur)?;
                        fs::set_permissions(&cur, fs::Permissions::from_mode(0o755))?;
                    }
                    Err(e) => return Err(MacClientError::from(e)),
                }
            }
            Component::CurDir => {}
            _ => {
                return Err(MacClientError::Message(format!(
                    "path {:?} leaves the workspace",
                    rel
                )));
            }
        }
    }
    Ok(())
}

fn reject_if_parent_escapes(ws_canon: &Path, target: &Path) -> Result<()> {
    let Some(parent) = target.parent() else {
        return Err(MacClientError::Message(
            "invalid extraction target".to_owned(),
        ));
    };
    let canon_parent = fs::canonicalize(parent)?;
    if !canon_parent.starts_with(ws_canon) {
        return Err(MacClientError::Message(format!(
            "path {} leaves the workspace",
            target.display()
        )));
    }
    Ok(())
}

/// Returns `dir` relative to `workspace`, slash-separated (`""` for the root).
pub fn rel_dir(workspace: &Path, dir: &Path) -> Result<String> {
    let rel = dir.strip_prefix(workspace).map_err(|_| {
        MacClientError::Message(format!(
            "{} isn't inside the workspace {}",
            dir.display(),
            workspace.display()
        ))
    })?;
    let mut parts = Vec::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(seg) => parts.push(seg.to_string_lossy().into_owned()),
            Component::CurDir => {}
            _ => {
                return Err(MacClientError::Message(format!(
                    "{} isn't inside the workspace {}",
                    dir.display(),
                    workspace.display()
                )));
            }
        }
    }
    Ok(parts.join("/"))
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;
    use std::future::Future;
    use std::net::SocketAddr;
    use std::path::PathBuf;
    use std::pin::Pin;
    use std::sync::{Arc, Mutex};

    use http::{Response, StatusCode};
    use hyper::server::conn::http1;
    use hyper::service::service_fn;
    use hyper_util::rt::TokioIo;
    use tokio::net::TcpListener;
    use vesper_guest_proto::{Frame, read_mac_manifest, write_frame};

    use super::*;

    type BoxHandler = Arc<
        dyn Fn(Request<Incoming>) -> Pin<Box<dyn Future<Output = Response<Full<Bytes>>> + Send>>
            + Send
            + Sync,
    >;

    async fn spawn_server(handler: BoxHandler) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr: SocketAddr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let h = Arc::clone(&handler);
                tokio::spawn(async move {
                    let io = TokioIo::new(stream);
                    let svc = service_fn(move |req| {
                        let h = Arc::clone(&h);
                        async move { Ok::<_, Infallible>(h(req).await) }
                    });
                    let _ = http1::Builder::new().serve_connection(io, svc).await;
                });
            }
        });
        format!("http://{addr}")
    }

    async fn write_exec_frames(stdout: &[u8], stderr: &[u8], exit: Option<&ExecExit>) -> Vec<u8> {
        let mut buf = Vec::new();
        if !stdout.is_empty() {
            write_frame(&mut buf, &Frame::new(FRAME_STDOUT, 0, stdout.to_vec()))
                .await
                .unwrap();
        }
        if !stderr.is_empty() {
            write_frame(&mut buf, &Frame::new(FRAME_STDERR, 0, stderr.to_vec()))
                .await
                .unwrap();
        }
        if let Some(ex) = exit {
            let data = serde_json::to_vec(ex).unwrap();
            write_frame(&mut buf, &Frame::new(FRAME_EXEC_EXIT, 0, data))
                .await
                .unwrap();
        }
        buf
    }

    #[test]
    fn test_rel_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("ws");
        assert_eq!(rel_dir(&base, &base).unwrap(), "");
        assert_eq!(
            rel_dir(&base, &base.join("sub").join("pkg")).unwrap(),
            "sub/pkg"
        );
        assert!(rel_dir(&base, tmp.path()).is_err());
        assert!(rel_dir(&base, &tmp.path().join("other")).is_err());
    }

    #[tokio::test]
    async fn test_start_variants() {
        // Streams progress lines until ready.
        let url = spawn_server(Arc::new(|req| {
            Box::pin(async move {
                assert_eq!(req.uri().path(), MAC_PATH_START);
                assert_eq!(req.method(), Method::POST);
                let mut body = String::new();
                for st in [
                    MacStatus {
                        status: "waiting".into(),
                        message: "waiting for slot".into(),
                    },
                    MacStatus {
                        status: "booting".into(),
                        message: String::new(),
                    },
                    MacStatus {
                        status: "booting".into(),
                        message: "booting macOS VM".into(),
                    },
                    MacStatus {
                        status: "ready".into(),
                        message: String::new(),
                    },
                ] {
                    body.push_str(&serde_json::to_string(&st).unwrap());
                    body.push('\n');
                }
                Response::new(Full::new(Bytes::from(body)))
            })
        }))
        .await;
        let mut status = Vec::new();
        Client::new(format!("{url}/"))
            .start(Some(&mut status))
            .await
            .unwrap();
        assert_eq!(
            String::from_utf8(status).unwrap(),
            "mac: waiting for slot\nmac: booting macOS VM\n"
        );

        // Broker error status.
        let url_err = spawn_server(Arc::new(|_| {
            Box::pin(async {
                Response::new(Full::new(Bytes::from(
                    "{\"status\":\"error\",\"message\":\"golden image corrupt\"}\n",
                )))
            })
        }))
        .await;
        let err = Client::new(url_err)
            .start::<Vec<u8>>(None)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("golden image corrupt"), "{err}");

        // 404 -> NotEnabled.
        let url_404 = spawn_server(Arc::new(|_| {
            Box::pin(async {
                Response::builder()
                    .status(StatusCode::NOT_FOUND)
                    .body(Full::new(Bytes::new()))
                    .unwrap()
            })
        }))
        .await;
        let err = Client::new(url_404)
            .start::<Vec<u8>>(None)
            .await
            .unwrap_err();
        assert!(err.is_not_enabled(), "{err}");

        // 503 includes status and trimmed body.
        let url_503 = spawn_server(Arc::new(|_| {
            Box::pin(async {
                Response::builder()
                    .status(StatusCode::SERVICE_UNAVAILABLE)
                    .body(Full::new(Bytes::from("vm pool exhausted\n")))
                    .unwrap()
            })
        }))
        .await;
        let err = Client::new(url_503)
            .start::<Vec<u8>>(None)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("503"), "{err}");
        assert!(err.to_string().contains("vm pool exhausted"), "{err}");

        // Malformed JSON line fails.
        let url_bad = spawn_server(Arc::new(|_| {
            Box::pin(async { Response::new(Full::new(Bytes::from("not-json\n"))) })
        }))
        .await;
        let err = Client::new(url_bad)
            .start::<Vec<u8>>(None)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("bad status line"), "{err}");

        // Stream ending without ready fails.
        let url_eof = spawn_server(Arc::new(|_| {
            Box::pin(async {
                Response::new(Full::new(Bytes::from(
                    "{\"status\":\"booting\",\"message\":\"starting\"}\n",
                )))
            })
        }))
        .await;
        let err = Client::new(url_eof)
            .start::<Vec<u8>>(None)
            .await
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("without saying the macOS sandbox is ready"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn test_agent_log() {
        let url = spawn_server(Arc::new(|req| {
            Box::pin(async move {
                if req.uri().path() != MAC_PATH_AGENT_LOG {
                    return Response::builder()
                        .status(StatusCode::NOT_FOUND)
                        .body(Full::new(Bytes::new()))
                        .unwrap();
                }
                Response::new(Full::new(Bytes::from("guestd ready\n")))
            })
        }))
        .await;
        let got = Client::new(url).agent_log().await.unwrap();
        assert_eq!(got, "guestd ready\n");

        let url_404 = spawn_server(Arc::new(|_| {
            Box::pin(async {
                Response::builder()
                    .status(StatusCode::NOT_FOUND)
                    .body(Full::new(Bytes::new()))
                    .unwrap()
            })
        }))
        .await;
        assert!(
            Client::new(url_404)
                .agent_log()
                .await
                .unwrap_err()
                .is_not_enabled()
        );
    }

    fn run_git(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[tokio::test]
    async fn test_list_files() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path();
        let repo = ws.join("repos/app");
        fs::create_dir_all(repo.join("sub")).unwrap();
        run_git(&repo, &["init", "-q"]);
        fs::write(repo.join(".gitignore"), "ignored.log\n").unwrap();
        fs::write(repo.join("tracked.txt"), "hello").unwrap();
        fs::write(repo.join("deleted.txt"), "gone soon").unwrap();
        run_git(&repo, &["add", ".gitignore", "tracked.txt", "deleted.txt"]);
        run_git(&repo, &["commit", "-q", "-m", "init"]);

        fs::write(repo.join("sub/untracked.txt"), "new").unwrap();
        fs::write(repo.join("ignored.log"), "secret").unwrap();
        fs::remove_file(repo.join("deleted.txt")).unwrap();
        symlink("tracked.txt", repo.join("link.txt")).unwrap();

        let m = list_files(ws, &repo).await.unwrap();
        assert_eq!(m.root, "repos/app");
        let mut paths: Vec<String> = m.files.iter().map(|f| f.path.clone()).collect();
        paths.sort();
        assert_eq!(
            paths,
            vec![
                "repos/app/.gitignore",
                "repos/app/link.txt",
                "repos/app/sub/untracked.txt",
                "repos/app/tracked.txt",
            ]
        );

        assert!(list_files(&repo, ws).await.is_err());

        let non_git = ws.join("plain");
        fs::create_dir_all(&non_git).unwrap();
        assert!(list_files(ws, &non_git).await.is_err());
    }

    #[tokio::test]
    async fn test_sync() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path();
        fs::create_dir_all(ws.join("pkg")).unwrap();
        fs::write(ws.join("pkg/hello.txt"), "hello world").unwrap();
        symlink("hello.txt", ws.join("pkg/alias.txt")).unwrap();

        let manifest = MacManifest {
            root: "pkg".into(),
            files: vec![
                MacFile {
                    path: "pkg/hello.txt".into(),
                    size: 11,
                    mode: 0o644,
                    mtime_ns: 0,
                },
                MacFile {
                    path: "pkg/alias.txt".into(),
                    size: 0,
                    mode: GO_MODE_SYMLINK | 0o777,
                    mtime_ns: 0,
                },
            ],
        };

        type CapturedUpload = (MacManifest, Vec<(String, String)>, Vec<(String, String)>);
        let captured: Arc<Mutex<Option<CapturedUpload>>> = Arc::new(Mutex::new(None));
        let cap_clone = Arc::clone(&captured);

        let url = spawn_server(Arc::new(move |req| {
            let cap = Arc::clone(&cap_clone);
            Box::pin(async move {
                let path = req.uri().path().to_owned();
                let body = req.into_body().collect().await.unwrap().to_bytes();
                match path.as_str() {
                    MAC_PATH_PLAN => {
                        let _req: MacManifest = serde_json::from_slice(&body).unwrap();
                        let resp = MacPlanResp {
                            need: vec!["pkg/hello.txt".into(), "pkg/alias.txt".into()],
                        };
                        Response::new(Full::new(Bytes::from(serde_json::to_vec(&resp).unwrap())))
                    }
                    MAC_PATH_UPLOAD => {
                        let mut slice = body.as_ref();
                        let got_m = read_mac_manifest(&mut slice).await.unwrap();
                        let mut archive = tar::Archive::new(slice);
                        let mut files = Vec::new();
                        let mut links = Vec::new();
                        for entry in archive.entries().unwrap() {
                            let mut entry = entry.unwrap();
                            let name = entry.path().unwrap().to_string_lossy().into_owned();
                            match entry.header().entry_type() {
                                tar::EntryType::Regular => {
                                    let mut text = String::new();
                                    entry.read_to_string(&mut text).unwrap();
                                    files.push((name, text));
                                }
                                tar::EntryType::Symlink => {
                                    let target = entry
                                        .link_name()
                                        .unwrap()
                                        .unwrap()
                                        .to_string_lossy()
                                        .into_owned();
                                    links.push((name, target));
                                }
                                _ => {}
                            }
                        }
                        *cap.lock().unwrap() = Some((got_m, files, links));
                        Response::new(Full::new(Bytes::new()))
                    }
                    _ => Response::builder()
                        .status(StatusCode::NOT_FOUND)
                        .body(Full::new(Bytes::new()))
                        .unwrap(),
                }
            })
        }))
        .await;

        let sent = Client::new(url).sync(ws, &manifest).await.unwrap();
        assert_eq!(sent, 2);
        let (got_m, files, links) = captured.lock().unwrap().take().unwrap();
        assert_eq!(got_m.root, "pkg");
        assert_eq!(got_m.files.len(), 2);
        assert_eq!(files, vec![("pkg/hello.txt".into(), "hello world".into())]);
        assert_eq!(links, vec![("pkg/alias.txt".into(), "hello.txt".into())]);
    }

    #[tokio::test]
    async fn test_exec_and_stream_errors() {
        let frames = write_exec_frames(
            b"ok\n",
            b"warn\n",
            Some(&ExecExit {
                code: 0,
                ..Default::default()
            }),
        )
        .await;
        let url = spawn_server(Arc::new(move |req| {
            let frames = frames.clone();
            Box::pin(async move {
                let body = req.into_body().collect().await.unwrap().to_bytes();
                let exec_req: MacExecReq = serde_json::from_slice(&body).unwrap();
                assert_eq!(exec_req.argv, vec!["swift", "test"]);
                assert_eq!(exec_req.dir, "macos");
                Response::new(Full::new(Bytes::from(frames)))
            })
        }))
        .await;

        let mut out = Vec::new();
        let mut err_buf = Vec::new();
        let code = Client::new(url)
            .exec(
                &MacExecReq {
                    argv: vec!["swift".into(), "test".into()],
                    dir: "macos".into(),
                    ..Default::default()
                },
                &mut out,
                &mut err_buf,
            )
            .await
            .unwrap();
        assert_eq!(code, 0);
        assert_eq!(String::from_utf8(out).unwrap(), "ok\n");
        assert_eq!(String::from_utf8(err_buf).unwrap(), "warn\n");

        // Non-zero exit with error message.
        let err_frames = write_exec_frames(
            b"",
            b"",
            Some(&ExecExit {
                code: 42,
                error: "command killed".into(),
                ..Default::default()
            }),
        )
        .await;
        let url_err = spawn_server(Arc::new(move |_| {
            let frames = err_frames.clone();
            Box::pin(async move { Response::new(Full::new(Bytes::from(frames))) })
        }))
        .await;
        let (code, err) = Client::new(url_err)
            .exec(
                &MacExecReq {
                    argv: vec!["false".into()],
                    ..Default::default()
                },
                &mut io::sink(),
                &mut io::sink(),
            )
            .await
            .unwrap_err();
        assert_eq!(code, 42);
        assert!(err.to_string().contains("command killed"), "{err}");

        // Truncated stream.
        let truncated = write_exec_frames(b"partial", b"", None).await;
        let mut slice = truncated.as_slice();
        let (code, err) = read_exec_stream(&mut slice, &mut io::sink(), &mut io::sink())
            .await
            .unwrap_err();
        assert_eq!(code, -1);
        assert!(
            err.to_string().contains("ended before the command did"),
            "{err}"
        );

        // Unexpected frame type.
        let mut bad = Vec::new();
        write_frame(&mut bad, &Frame::new(99, 0, b"x".to_vec()))
            .await
            .unwrap();
        let mut slice = bad.as_slice();
        let (code, err) = read_exec_stream(&mut slice, &mut io::sink(), &mut io::sink())
            .await
            .unwrap_err();
        assert_eq!(code, -1);
        assert!(err.to_string().contains("unexpected frame type"), "{err}");
    }

    fn make_tar_archive(build: impl FnOnce(&mut tar::Builder<&mut Vec<u8>>)) -> Vec<u8> {
        let mut buf = Vec::new();
        {
            let mut tb = tar::Builder::new(&mut buf);
            build(&mut tb);
            tb.finish().unwrap();
        }
        buf
    }

    #[tokio::test]
    async fn test_pull_variants() {
        // Extracts files, dirs, symlinks and overwrites existing files.
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path();
        fs::create_dir_all(ws.join("out")).unwrap();
        fs::write(ws.join("out/report.txt"), "stale").unwrap();

        let archive = make_tar_archive(|tb| {
            let mut dir_hdr = tar::Header::new_gnu();
            dir_hdr.set_entry_type(tar::EntryType::Directory);
            dir_hdr.set_mode(0o755);
            dir_hdr.set_size(0);
            tb.append_data(&mut dir_hdr, "./out/empty-dir", io::empty())
                .unwrap();

            let body = b"fresh build artifact";
            let mut file_hdr = tar::Header::new_gnu();
            file_hdr.set_entry_type(tar::EntryType::Regular);
            file_hdr.set_mode(0o644);
            file_hdr.set_size(body.len() as u64);
            tb.append_data(&mut file_hdr, "./out/report.txt", &body[..])
                .unwrap();

            let mut link_hdr = tar::Header::new_gnu();
            link_hdr.set_entry_type(tar::EntryType::Symlink);
            link_hdr.set_mode(0o777);
            link_hdr.set_size(0);
            tb.append_link(&mut link_hdr, "out/latest.txt", "report.txt")
                .unwrap();
        });

        let frames = write_exec_frames(
            &archive,
            b"tar notice\n",
            Some(&ExecExit {
                code: 0,
                ..Default::default()
            }),
        )
        .await;
        let url = spawn_server(Arc::new(move |req| {
            let frames = frames.clone();
            Box::pin(async move {
                let body = req.into_body().collect().await.unwrap().to_bytes();
                let pull_req: MacPullReq = serde_json::from_slice(&body).unwrap();
                assert_eq!(pull_req.paths, vec!["out"]);
                Response::new(Full::new(Bytes::from(frames)))
            })
        }))
        .await;

        let mut err_buf = Vec::new();
        Client::new(url)
            .pull(ws, &["out".into()], &mut err_buf)
            .await
            .unwrap();
        assert_eq!(String::from_utf8(err_buf).unwrap(), "tar notice\n");
        assert_eq!(
            fs::read_to_string(ws.join("out/report.txt")).unwrap(),
            "fresh build artifact"
        );
        assert!(fs::metadata(ws.join("out/empty-dir")).unwrap().is_dir());
        assert_eq!(
            fs::read_link(ws.join("out/latest.txt")).unwrap(),
            PathBuf::from("report.txt")
        );

        // Rejects path traversal.
        let bad_tmp = tempfile::tempdir().unwrap();
        let bad_archive = make_tar_archive(|tb| {
            let body = b"pwned";
            let mut hdr = tar::Header::new_gnu();
            hdr.set_entry_type(tar::EntryType::Regular);
            hdr.set_mode(0o644);
            hdr.set_size(body.len() as u64);
            hdr.set_path("escape.txt").unwrap();
            // Rewrite raw header name bytes to "../escape.txt" since tar::Header::set_path rejects `..`.
            let name_bytes = b"../escape.txt";
            let raw = hdr.as_old_mut();
            raw.name.fill(0);
            raw.name[..name_bytes.len()].copy_from_slice(name_bytes);
            hdr.set_cksum();
            tb.append(&hdr, &body[..]).unwrap();
        });
        let bad_frames = write_exec_frames(
            &bad_archive,
            b"",
            Some(&ExecExit {
                code: 0,
                ..Default::default()
            }),
        )
        .await;
        let url_bad = spawn_server(Arc::new(move |_| {
            let frames = bad_frames.clone();
            Box::pin(async move { Response::new(Full::new(Bytes::from(frames))) })
        }))
        .await;
        let err = Client::new(url_bad)
            .pull(bad_tmp.path(), &["out".into()], &mut io::sink())
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("leaves the workspace"),
            "unexpected err: {err}"
        );

        // Non-zero remote tar exit.
        let fail_frames = write_exec_frames(
            b"",
            b"tar: missing path\n",
            Some(&ExecExit {
                code: 2,
                ..Default::default()
            }),
        )
        .await;
        let url_fail = spawn_server(Arc::new(move |_| {
            let frames = fail_frames.clone();
            Box::pin(async move { Response::new(Full::new(Bytes::from(frames))) })
        }))
        .await;
        let err = Client::new(url_fail)
            .pull(bad_tmp.path(), &["missing".into()], &mut io::sink())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("exited 2"), "{err}");
    }
}
