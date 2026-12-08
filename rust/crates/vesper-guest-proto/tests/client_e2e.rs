//! The client against a tiny in-process guest over tokio duplex pipes, shaped
//! like `server/cmd/vesper-guest-agent`'s handleConn: one request frame, one
//! response frame, then the op's stream.

// Test helpers outside #[test] fns (fake guest, fixtures) assert by panicking too;
// clippy's allow-*-in-tests only covers the #[test] fns themselves.
#![allow(clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use bytes::Bytes;
use tokio::io::{AsyncReadExt, DuplexStream};
use vesper_guest_proto::*;

const FILE: &[u8] = b"0123456789abcdefghij";

async fn fake_guest(conn: DuplexStream) {
    let (mut rd, wr) = tokio::io::split(conn);
    let f = read_frame(&mut rd).await.unwrap();
    assert_eq!(f.frame_type, FRAME_REQ);
    let req: Request = serde_json::from_slice(&f.data).unwrap();
    let id = f.id;
    let sw = SyncWriter::new(wr);
    let respond = |resp: Response| {
        let sw = &sw;
        async move {
            write_json_frame(sw, FRAME_RESP, id, &resp).await.unwrap();
        }
    };
    let ok = |v: Option<Vec<u8>>| Response {
        id,
        err: String::new(),
        v: v.map(|b| serde_json::from_slice(&b).unwrap()),
    };
    match req.op.as_str() {
        OP_PING => {
            let ping = PingResp {
                version: "fake".into(),
                boot_time_ns: 42,
            };
            respond(ok(Some(marshal_json(&ping).unwrap()))).await;
        }
        OP_STAT => {
            let stat: StatReq = serde_json::from_str(req.v.unwrap().get()).unwrap();
            if stat.path == "/missing" {
                respond(Response {
                    id,
                    err: "stat /missing: no such file or directory".into(),
                    v: None,
                })
                .await;
                return;
            }
            let out = StatResp {
                exists: true,
                is_regular: true,
                size: FILE.len() as i64,
                mode: 0o644,
                ..Default::default()
            };
            respond(ok(Some(marshal_json(&out).unwrap()))).await;
        }
        OP_READ_FILE => {
            let rf: ReadFileReq = serde_json::from_str(req.v.unwrap().get()).unwrap();
            respond(ok(None)).await;
            let start = rf.offset as usize;
            let end = if rf.limit > 0 {
                (start + rf.limit as usize).min(FILE.len())
            } else {
                FILE.len()
            };
            // Small chunks so the reader crosses frame boundaries.
            for chunk in FILE[start..end].chunks(7) {
                let f = Frame::new(FRAME_FILE_CHUNK, id, Bytes::copy_from_slice(chunk));
                sw.write_frame(&f).await.unwrap();
            }
            let tail = if rf.path == "/broken" {
                Frame::new(
                    FRAME_FILE_ERROR,
                    id,
                    &b"read /broken: input/output error"[..],
                )
            } else {
                Frame::new(FRAME_FILE_EOF, id, Bytes::new())
            };
            sw.write_frame(&tail).await.unwrap();
        }
        OP_EXEC_START => {
            let exec: ExecReq = serde_json::from_str(req.v.unwrap().get()).unwrap();
            assert_eq!(exec.argv, ["cat"]);
            respond(ok(None)).await;
            let mut signals = Vec::new();
            // Echo stdin to stdout until stdin EOF, then exit 3.
            loop {
                let f = read_frame(&mut rd).await.unwrap();
                match f.frame_type {
                    FRAME_STDIN => {
                        sw.write_frame(&Frame::new(FRAME_STDOUT, id, f.data))
                            .await
                            .unwrap();
                    }
                    FRAME_RESIZE => {
                        let (rows, cols) = decode_resize(&f.data).unwrap();
                        let msg = format!("resize {rows}x{cols}\n");
                        sw.write_frame(&Frame::new(FRAME_STDERR, id, msg.into_bytes()))
                            .await
                            .unwrap();
                    }
                    FRAME_SIGNAL => signals.push(decode_signal(&f.data).unwrap()),
                    FRAME_STDIN_EOF => break,
                    other => panic!("unexpected frame {other}"),
                }
            }
            let exit = ExecExit {
                code: 3,
                error: format!("signals {signals:?}"),
                ..Default::default()
            };
            write_json_frame(&sw, FRAME_EXEC_EXIT, id, &exit)
                .await
                .unwrap();
        }
        other => panic!("unexpected op {other}"),
    }
}

fn client(dials: Arc<AtomicUsize>) -> Client<impl Dial<Conn = DuplexStream>> {
    Client::new(move || {
        dials.fetch_add(1, Ordering::SeqCst);
        async move {
            let (host, guest) = tokio::io::duplex(4096);
            tokio::spawn(fake_guest(guest));
            Ok(host)
        }
    })
}

#[tokio::test]
async fn unary_calls_use_one_connection_each() {
    let dials = Arc::new(AtomicUsize::new(0));
    let c = client(Arc::clone(&dials));

    let ping = c.ping().await.unwrap();
    assert_eq!((ping.version.as_str(), ping.boot_time_ns), ("fake", 42));

    let stat = c.stat("/workspace/a").await.unwrap();
    assert!(stat.exists && stat.is_regular);
    assert_eq!(stat.size, FILE.len() as i64);

    let err = c.stat("/missing").await.unwrap_err();
    assert_eq!(err.to_string(), "stat /missing: no such file or directory");

    // Empty batches never dial, like Go.
    c.write_files(Vec::new()).await.unwrap();
    c.unlink_paths(Vec::new(), true).await.unwrap();

    assert_eq!(dials.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn read_file_streams_chunks_and_honours_limit() {
    let c = client(Arc::new(AtomicUsize::new(0)));
    assert_eq!(c.read_file("/f", 0).await.unwrap(), FILE);
    assert_eq!(c.read_file("/f", 12).await.unwrap(), &FILE[..12]);

    let mut f = c.open_file("/f", 5, 4).await.unwrap();
    let mut out = Vec::new();
    f.read_to_end(&mut out).await.unwrap();
    assert_eq!(out, &FILE[5..9]);

    let err = c.read_file("/broken", 0).await.unwrap_err();
    assert!(
        matches!(err, Error::FileRead(ref m) if m == "read /broken: input/output error"),
        "{err:?}"
    );
}

#[tokio::test]
async fn exec_echoes_stdin_and_reports_exit_code() {
    let c = client(Arc::new(AtomicUsize::new(0)));
    let req = ExecReq {
        argv: vec!["cat".into()],
        ..Default::default()
    };
    let mut rp = c.start_exec(&req).await.unwrap();
    let mut stdout = rp.take_stdout().unwrap();
    let mut stderr = rp.take_stderr().unwrap();
    assert!(rp.take_stdout().is_none());

    let mut stdin = rp.stdin();
    stdin.write_all(b"hello ").await.unwrap();
    rp.resize(24, 80).await.unwrap();
    rp.signal(2).await.unwrap();
    // Larger than one stdin frame, so it is chunked.
    let big = vec![b'x'; 70 << 10];
    let reader = tokio::spawn(async move {
        let mut out = Vec::new();
        stdout.read_to_end(&mut out).await.unwrap();
        out
    });
    stdin.write_all(&big).await.unwrap();
    stdin.close().await.unwrap();
    stdin.close().await.unwrap();
    assert!(matches!(
        stdin.write_all(b"late").await,
        Err(Error::ClosedPipe)
    ));

    let exit = rp.wait().await.unwrap();
    assert_eq!(exit.code, 3);
    assert_eq!(exit.error, "signals [2]");
    // A second wait sees the same outcome.
    assert_eq!(rp.wait().await.unwrap(), exit);

    let out = reader.await.unwrap();
    assert_eq!(&out[..6], b"hello ");
    assert_eq!(out.len(), 6 + big.len());
    let mut err = String::new();
    stderr.read_to_string(&mut err).await.unwrap();
    assert_eq!(err, "resize 24x80\n");

    // The stream is closed once the exit is in.
    assert!(rp.signal(15).await.is_err());
}
