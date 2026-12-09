//! Shared fixtures for the calendar tests: a seeded database, a `Service`
//! with a secrets key, and a tiny HTTP server standing in for a CalDAV host.

use std::collections::HashMap;
use std::sync::Arc;

use base64::Engine as _;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use uuid::Uuid;
use vesper_core::secrets::SecretBox;

use super::Service;

pub(crate) struct TestEnv {
    pub db: vesper_db::testdb::TestDb,
    pub ws: Uuid,
    pub user: Uuid,
    pub svc: Service,
}

impl TestEnv {
    pub(crate) async fn close(self) {
        self.db.close().await;
    }
}

/// `None` when `TEST_DATABASE_URL` is unset and nothing requires database tests.
pub(crate) async fn new_env() -> Option<TestEnv> {
    let db = match vesper_db::testdb::new().await {
        Ok(db) => db,
        Err(e) if e.is_skip() => return None,
        Err(e) => panic!("testdb: {e}"),
    };
    vesper_db::seed::run(&db.pool, &vesper_db::seed::Options::default(), |_| {
        Ok::<_, std::convert::Infallible>("$test-hash".to_owned())
    })
    .await
    .expect("seed");
    let user = vesper_db::identity::get_local_user(&db.pool)
        .await
        .expect("local user")
        .expect("user exists");
    let key: Vec<u8> = (1..=32u8).collect();
    let b64 = base64::engine::general_purpose::STANDARD.encode(key);
    let sbox = SecretBox::new(&b64).expect("key").expect("non-empty key");
    let secrets = vesper_db::secrets::Service::new(db.pool.clone(), Some(Arc::new(sbox)));
    let svc = Service::new(db.pool.clone(), secrets);
    Some(TestEnv {
        ws: user.workspace_id,
        user: user.id,
        svc,
        db,
    })
}

/// One request a [`spawn_server`] handler saw.
#[derive(Debug, Clone, Default)]
pub(crate) struct Captured {
    pub method: String,
    /// Header names are lower-cased.
    pub headers: HashMap<String, String>,
    pub body: String,
}

impl Captured {
    /// The `(user, password)` of a Basic `Authorization` header.
    pub(crate) fn basic_auth(&self) -> Option<(String, String)> {
        let v = self.headers.get("authorization")?.strip_prefix("Basic ")?;
        let raw = base64::engine::general_purpose::STANDARD.decode(v).ok()?;
        let text = String::from_utf8(raw).ok()?;
        let (u, p) = text.split_once(':')?;
        Some((u.to_owned(), p.to_owned()))
    }
}

/// Serves `handler`'s `(status, body)` on a loopback port and returns its base URL.
pub(crate) async fn spawn_server<F>(handler: F) -> String
where
    F: Fn(&Captured) -> (u16, String) + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let handler = Arc::new(handler);
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let handler = Arc::clone(&handler);
            tokio::spawn(async move {
                let mut buf: Vec<u8> = Vec::new();
                let mut chunk = [0u8; 8192];
                let head_end = loop {
                    let n = stream.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break i + 4;
                    }
                };
                let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
                let mut lines = head.split("\r\n");
                let method = lines
                    .next()
                    .and_then(|l| l.split_whitespace().next())
                    .unwrap_or_default()
                    .to_owned();
                let headers: HashMap<String, String> = lines
                    .filter_map(|l| l.split_once(':'))
                    .map(|(k, v)| (k.trim().to_lowercase(), v.trim().to_owned()))
                    .collect();
                let want: usize = headers
                    .get("content-length")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
                while buf.len() < head_end + want {
                    let n = stream.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }
                let body = String::from_utf8_lossy(&buf[head_end..]).into_owned();
                let (status, reply) = handler(&Captured {
                    method,
                    headers,
                    body,
                });
                let resp = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    format!("http://{addr}")
}
