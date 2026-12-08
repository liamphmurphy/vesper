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
