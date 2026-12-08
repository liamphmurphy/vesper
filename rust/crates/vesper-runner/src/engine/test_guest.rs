//! An in-memory guest agent for tests: keeps files in a map and answers the
//! file ops the engine modules use, standing in for the Go tests'
//! `fakeGuestFS`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use vesper_guest_proto::{
    Client, Dial, FRAME_FILE_CHUNK, FRAME_FILE_EOF, FRAME_REQ, FRAME_RESP, Frame, OP_READ_FILE,
    OP_UNLINK_PATHS, OP_WRITE_FILES, ReadFileReq, Request, Response, SyncWriter, UnlinkPathsReq,
    WriteFilesReq, read_frame, write_json_frame,
};

/// The guest's files and the paths it was asked to unlink.
#[derive(Default)]
pub struct GuestFs {
    pub files: Mutex<HashMap<String, Vec<u8>>>,
    pub unlinked: Mutex<Vec<(Vec<String>, bool)>>,
    /// Files written, in order, one entry per `write_files` call.
    pub writes: Mutex<Vec<Vec<String>>>,
}

impl GuestFs {
    pub fn file(&self, path: &str) -> Option<Vec<u8>> {
        self.files
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(path)
            .cloned()
    }
}

async fn serve(fs: Arc<GuestFs>, conn: tokio::io::DuplexStream) {
    let (mut rd, wr) = tokio::io::split(conn);
    let Ok(f) = read_frame(&mut rd).await else {
        return;
    };
    if f.frame_type != FRAME_REQ {
        return;
    }
    let Ok(req) = serde_json::from_slice::<Request>(&f.data) else {
        return;
    };
    let id = f.id;
    let sw = SyncWriter::new(wr);
    let reply = |err: String| {
        let sw = &sw;
        async move {
            let _ = write_json_frame(sw, FRAME_RESP, id, &Response { id, err, v: None }).await;
        }
    };
    let payload = req
        .v
        .as_ref()
        .map(|v| v.get().to_string())
        .unwrap_or_default();
    match req.op.as_str() {
        OP_READ_FILE => {
            let Ok(rf) = serde_json::from_str::<ReadFileReq>(&payload) else {
                return;
            };
            let data = fs.file(&rf.path);
            let Some(data) = data else {
                reply(format!("open {}: no such file or directory", rf.path)).await;
                return;
            };
            reply(String::new()).await;
            let _ = sw
                .write_frame(&Frame::new(FRAME_FILE_CHUNK, id, Bytes::from(data)))
                .await;
            let _ = sw
                .write_frame(&Frame::new(FRAME_FILE_EOF, id, Bytes::new()))
                .await;
        }
        OP_WRITE_FILES => {
            let Ok(w) = serde_json::from_str::<WriteFilesReq>(&payload) else {
                return;
            };
            let mut names = Vec::new();
            {
                let mut files = fs.files.lock().unwrap_or_else(|e| e.into_inner());
                for fw in w.files {
                    names.push(fw.path.clone());
                    files.insert(fw.path, fw.data);
                }
            }
            fs.writes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(names);
            reply(String::new()).await;
        }
        OP_UNLINK_PATHS => {
            let Ok(u) = serde_json::from_str::<UnlinkPathsReq>(&payload) else {
                return;
            };
            fs.unlinked
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push((u.paths, u.recursive));
            reply(String::new()).await;
        }
        _ => reply(String::new()).await,
    }
}

/// A client talking to a fresh in-process guest per call, over `fs`.
pub fn client(fs: Arc<GuestFs>) -> Client<impl Dial<Conn = tokio::io::DuplexStream>> {
    Client::new(move || {
        let fs = fs.clone();
        async move {
            let (host, guest) = tokio::io::duplex(1 << 20);
            tokio::spawn(serve(fs, guest));
            Ok(host)
        }
    })
}

/// What a [`scripted_driver`] guest answers to one request.
#[derive(Default)]
pub struct GuestReply {
    /// The response's error text.
    pub err: String,
    /// The response's payload.
    pub v: Option<serde_json::Value>,
    /// Output an `exec_start` writes before it exits.
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// What an `exec_start` exits with; `None` keeps the process running
    /// until `release` is notified (or forever).
    pub exit: Option<vesper_guest_proto::ExecExit>,
    /// Holds an `exec_start`'s exit back until notified.
    pub release: Option<Arc<tokio::sync::Notify>>,
}

impl GuestReply {
    /// A reply that succeeds and, for an exec, exits 0.
    pub fn ok() -> Self {
        GuestReply {
            exit: Some(vesper_guest_proto::ExecExit::default()),
            ..GuestReply::default()
        }
    }
}

/// A [`vesper_runner::microvm::MemDriver`](crate::microvm::MemDriver) whose guest
/// answers every request with `f(op, payload_json)`, standing in for the Go
/// tests' `MemDriver{Handler: ...}`.
pub fn scripted_driver<F>(f: F) -> crate::microvm::MemDriver
where
    F: Fn(&str, &str) -> GuestReply + Send + Sync + 'static,
{
    let f = Arc::new(f);
    crate::microvm::MemDriver::with_handler(Arc::new(move |conn| {
        let f = f.clone();
        tokio::spawn(async move { serve_scripted(f, conn).await });
    }))
}

async fn serve_scripted<F>(f: Arc<F>, conn: Box<dyn crate::microvm::ByteStream>)
where
    F: Fn(&str, &str) -> GuestReply + Send + Sync + 'static,
{
    use vesper_guest_proto::{FRAME_EXEC_EXIT, FRAME_STDERR, FRAME_STDOUT, OP_EXEC_START};
    let (mut rd, wr) = tokio::io::split(conn);
    let Ok(fr) = read_frame(&mut rd).await else {
        return;
    };
    let Ok(req) = serde_json::from_slice::<Request>(&fr.data) else {
        return;
    };
    let payload = req
        .v
        .as_ref()
        .map(|v| v.get().to_string())
        .unwrap_or_default();
    let reply = f(&req.op, &payload);
    let id = fr.id;
    let sw = SyncWriter::new(wr);
    let v = reply
        .v
        .as_ref()
        .and_then(|v| serde_json::value::to_raw_value(v).ok());
    let _ = write_json_frame(
        &sw,
        FRAME_RESP,
        id,
        &Response {
            id,
            err: reply.err.clone(),
            v,
        },
    )
    .await;
    if !reply.err.is_empty() {
        return;
    }
    if req.op == OP_READ_FILE {
        let _ = sw
            .write_frame(&Frame::new(FRAME_FILE_CHUNK, id, Bytes::from(reply.stdout)))
            .await;
        let _ = sw
            .write_frame(&Frame::new(FRAME_FILE_EOF, id, Bytes::new()))
            .await;
        return;
    }
    if req.op != OP_EXEC_START {
        return;
    }
    if !reply.stdout.is_empty() {
        let _ = sw
            .write_frame(&Frame::new(FRAME_STDOUT, id, Bytes::from(reply.stdout)))
            .await;
    }
    if !reply.stderr.is_empty() {
        let _ = sw
            .write_frame(&Frame::new(FRAME_STDERR, id, Bytes::from(reply.stderr)))
            .await;
    }
    if let Some(r) = &reply.release {
        r.notified().await;
    }
    match &reply.exit {
        Some(ex) => {
            let _ = write_json_frame(&sw, FRAME_EXEC_EXIT, id, ex).await;
            // Keep the connection until the host hangs up.
            let mut sink = Vec::new();
            let _ = tokio::io::AsyncReadExt::read_to_end(&mut rd, &mut sink).await;
        }
        None => {
            let mut sink = Vec::new();
            let _ = tokio::io::AsyncReadExt::read_to_end(&mut rd, &mut sink).await;
        }
    }
}
