//! Port of `worker_test.go` (`TestWorkerClient`).
//!
//! `TestWorkerLiveDesignWorkerE2E` isn't ported: it needs `node` and an
//! installed `design-worker/node_modules`, and skips without them in Go too.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::worker::{RenderRequest, Worker, WorkerError};

/// Answers each request with the fake design worker's reply for its path.
fn reply(path: &str, auth: Option<&str>, busy: &AtomicI32) -> String {
    let resp = |status: &str, headers: &str, body: &str| {
        format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n{body}",
            body.len()
        )
    };
    if auth != Some("Bearer tok") {
        return resp("401 Unauthorized", "", "");
    }
    match path {
        "/render" => {
            if busy.fetch_sub(1, Ordering::SeqCst) > 0 {
                return resp("503 Service Unavailable", "", "");
            }
            resp(
                "200 OK",
                "X-Design-Width: 10\r\nX-Design-Height: 20\r\n",
                "png",
            )
        }
        "/layout" => resp(
            "200 OK",
            "Content-Type: application/json\r\n",
            r#"{"pages":[{"id":"p_a","boxes":{"n_a":{"x":1,"y":2,"w":3,"h":4}}}]}"#,
        ),
        _ => resp("400 Bad Request", "", r#"{"message":"nope"}"#),
    }
}

async fn serve(busy: Arc<AtomicI32>) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let busy = busy.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let head_end = loop {
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break i + 4;
                    }
                    match sock.read(&mut tmp).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&tmp[..n]),
                    }
                };
                let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                let mut lines = head.split("\r\n");
                let path = lines
                    .next()
                    .and_then(|l| l.split(' ').nth(1))
                    .unwrap_or("/")
                    .to_owned();
                let mut auth = None;
                let mut len = 0usize;
                for l in lines {
                    if let Some((k, v)) = l.split_once(':') {
                        match k.trim().to_ascii_lowercase().as_str() {
                            "authorization" => auth = Some(v.trim().to_owned()),
                            "content-length" => len = v.trim().parse().unwrap_or(0),
                            _ => {}
                        }
                    }
                }
                // Drain the request body so the client never sees a reset.
                while buf.len() < head_end + len {
                    match sock.read(&mut tmp).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => buf.extend_from_slice(&tmp[..n]),
                    }
                }
                let out = reply(&path, auth.as_deref(), &busy);
                let _ = sock.write_all(out.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    addr
}

fn render_req() -> RenderRequest {
    RenderRequest {
        body: "{}".into(),
        ..RenderRequest::default()
    }
}

#[tokio::test]
async fn worker_client() {
    let busy = Arc::new(AtomicI32::new(0));
    let url = format!("http://{}", serve(busy.clone()).await);
    let mut w = Worker::new(url.clone(), "tok");
    w.backoff = Duration::from_millis(1);

    busy.store(1, Ordering::SeqCst); // one 503, then it renders: the client retries once
    let r = w.render(&render_req()).await.expect("render");
    assert_eq!((r.png.as_slice(), r.w, r.h), (b"png".as_slice(), 10, 20));

    busy.store(2, Ordering::SeqCst); // still busy after the retry: unavailable
    let err = w.render(&render_req()).await.expect_err("busy twice");
    assert!(err.is_unavailable(), "busy twice: {err:?}");

    let pages = w.layout("{}", "").await.expect("layout");
    assert_eq!(pages[0].boxes["n_a"].w, 3.0);

    let wrong = Worker::new(url.clone(), "wrong");
    let err = wrong.layout("{}", "").await.expect_err("wrong token");
    assert!(
        err.is_unavailable(),
        "a refused token is an outage, not the design's fault: {err:?}"
    );

    let no_token = Worker::new(url.clone(), "");
    assert!(!no_token.available());
    let err = no_token.layout("{}", "").await.expect_err("no token");
    assert!(err.is_unavailable(), "no token: {err:?}");

    let unreachable = Worker::new("http://127.0.0.1:1", "tok");
    let err = unreachable.layout("{}", "").await.expect_err("unreachable");
    assert!(err.is_unavailable(), "unreachable: {err:?}");

    let bad = Worker::new(format!("{url}/x"), "tok");
    match bad.layout("{}", "").await {
        Err(WorkerError::Rejected(rej)) => assert_eq!(rej.message, "nope"),
        other => panic!("a 400 carries the worker's message: {other:?}"),
    }
}
