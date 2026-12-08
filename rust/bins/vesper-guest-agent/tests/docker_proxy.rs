//! The guard end to end over real Unix sockets: its server in front, the
//! Unix-socket engine behind, and a fake dockerd that streams, upgrades
//! (attach) and advertises BuildKit.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http::{Request, Response, StatusCode};
use http_body_util::{BodyExt, Full, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use vesper_guest_agent::docker::engine::UnixEngine;
use vesper_guest_agent::docker::guard::DockerGuard;
use vesper_guest_agent::docker::server::serve;

type Body = http_body_util::combinators::UnsyncBoxBody<Bytes, Infallible>;

async fn fake_dockerd(mut req: Request<Incoming>) -> Result<Response<Body>, Infallible> {
    let path = req.uri().path().to_owned();
    let full = |s: &str| Full::new(Bytes::from(s.to_owned())).boxed_unsync();
    let res = match path.as_str() {
        "/v1.47/_ping" => Response::builder()
            .header("Builder-Version", "2")
            .header("Api-Version", "1.47")
            .body(full("OK")),
        "/containers/c1/json" => Response::builder().body(full(
            r#"{"Config":{"Labels":{"dev.vesper.proxy":"run-1"}}}"#,
        )),
        "/v1.47/containers/c1/logs" => {
            let frames = futures_util::stream::iter(
                ["one\n", "two\n", "three\n"]
                    .into_iter()
                    .map(|s| Ok::<_, Infallible>(Frame::data(Bytes::from(s)))),
            );
            Response::builder().body(StreamBody::new(frames).boxed_unsync())
        }
        "/v1.47/containers/c1/attach" => {
            assert_eq!(req.headers()["upgrade"], "tcp");
            let on = hyper::upgrade::on(&mut req);
            tokio::spawn(async move {
                let mut io = TokioIo::new(on.await.unwrap());
                let mut buf = [0u8; 64];
                loop {
                    let n = io.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    io.write_all(b"echo:").await.unwrap();
                    io.write_all(&buf[..n]).await.unwrap();
                }
            });
            Response::builder()
                .status(StatusCode::SWITCHING_PROTOCOLS)
                .header("Connection", "Upgrade")
                .header("Upgrade", "tcp")
                .header("Content-Type", "application/vnd.docker.raw-stream")
                .body(full(""))
        }
        _ => Response::builder()
            .status(404)
            .body(full(r#"{"message":"not found"}"#)),
    };
    Ok(res.unwrap())
}

async fn start_dockerd(sock: &std::path::Path) {
    let listener = UnixListener::bind(sock).unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(async move {
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service_fn(fake_dockerd))
                    .with_upgrades()
                    .await;
            });
        }
    });
}

/// Reads until the end of the response head.
async fn read_head(s: &mut UnixStream) -> String {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        assert_eq!(
            s.read(&mut byte).await.unwrap(),
            1,
            "closed mid-head: {head:?}"
        );
        head.push(byte[0]);
    }
    String::from_utf8(head).unwrap()
}

#[tokio::test]
async fn proxies_streams_and_upgrades_over_unix_sockets() {
    let dir = tempfile::tempdir().unwrap();
    let raw = dir.path().join("docker-raw.sock");
    let guard_sock = dir.path().join("turn.sock");
    start_dockerd(&raw).await;
    let guard = Arc::new(DockerGuard::new("run-1", Arc::new(UnixEngine::new(&raw))));
    tokio::spawn(serve(
        Arc::clone(&guard),
        UnixListener::bind(&guard_sock).unwrap(),
    ));

    // BuildKit is hidden: Builder-Version 2 is answered as 1.
    let mut s = UnixStream::connect(&guard_sock).await.unwrap();
    s.write_all(b"GET /v1.47/_ping HTTP/1.1\r\nHost: docker\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    assert!(out.starts_with("HTTP/1.1 200"), "{out}");
    assert!(
        out.to_ascii_lowercase().contains("builder-version: 1\r\n"),
        "{out}"
    );
    assert!(out.ends_with("OK"), "{out}");

    // A streamed (chunked) body passes through.
    let mut s = UnixStream::connect(&guard_sock).await.unwrap();
    s.write_all(b"GET /v1.47/containers/c1/logs?follow=1 HTTP/1.1\r\nHost: docker\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    for line in ["one", "two", "three"] {
        assert!(out.contains(line), "{out}");
    }

    // Attach: the guard checks ownership, then splices both directions.
    let mut s = UnixStream::connect(&guard_sock).await.unwrap();
    s.write_all(
        b"POST /v1.47/containers/c1/attach?stream=1&stdin=1 HTTP/1.1\r\nHost: docker\r\n\
          Connection: Upgrade\r\nUpgrade: tcp\r\nContent-Length: 0\r\n\r\n",
    )
    .await
    .unwrap();
    let head = read_head(&mut s).await;
    assert!(head.starts_with("HTTP/1.1 101"), "{head}");
    s.write_all(b"hello").await.unwrap();
    let mut buf = [0u8; 10];
    tokio::time::timeout(Duration::from_secs(5), s.read_exact(&mut buf))
        .await
        .expect("echo through the upgraded stream")
        .unwrap();
    assert_eq!(&buf, b"echo:hello");

    // Closing the guard cuts the spliced stream and stops accepting.
    guard.close();
    let mut rest = Vec::new();
    let n = tokio::time::timeout(Duration::from_secs(5), s.read_to_end(&mut rest))
        .await
        .expect("spliced stream closed")
        .unwrap();
    assert_eq!(n, 0);
    tokio::time::sleep(Duration::from_millis(50)).await;
    match UnixStream::connect(&guard_sock).await {
        Err(_) => {}
        Ok(mut s) => {
            // Connected to a listener nobody accepts from: nothing answers.
            let _ = s
                .write_all(b"GET /v1.47/_ping HTTP/1.1\r\nHost: docker\r\n\r\n")
                .await;
            let mut b = [0u8; 1];
            let r = tokio::time::timeout(Duration::from_millis(200), s.read(&mut b)).await;
            assert!(!matches!(r, Ok(Ok(1))), "a closed guard answered");
        }
    }
}
