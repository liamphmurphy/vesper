//! Companion HTTPS listener for paired LAN/Tailscale devices, mirroring
//! `companionServer` in `server/cmd/vesper/app.go`.
//!
//! Intentionally omits `loopback_host_only` because companion clients connect
//! over LAN/Tailscale IP or MagicDNS and authenticate via TLS + paired bearer
//! token or session cookie.

use std::io;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use axum::Router;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::server::TlsStream;
use tokio_util::sync::CancellationToken;
use vesper_realtime::companion::load_or_create_cert;
use vesper_realtime::hub::Hub;

use crate::serve;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(10);

/// `axum::serve::Listener` backed by a `TcpListener` + `tokio_rustls::TlsAcceptor`.
///
/// TLS handshakes run in short-lived per-connection tasks so a stalled client
/// cannot block accepting subsequent connections.
struct TlsListener {
    rx: mpsc::Receiver<(TlsStream<TcpStream>, SocketAddr)>,
    local_addr: SocketAddr,
    accept_task: JoinHandle<()>,
}

impl TlsListener {
    fn new(tcp: TcpListener, acceptor: TlsAcceptor) -> io::Result<Self> {
        let local_addr = tcp.local_addr()?;
        let (tx, rx) = mpsc::channel(64);
        let accept_task = tokio::spawn(async move {
            loop {
                let (stream, peer) = match tcp.accept().await {
                    Ok(pair) => pair,
                    Err(err) => {
                        tracing::debug!(err = %err, "companion tcp accept error");
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        continue;
                    }
                };
                let acceptor = acceptor.clone();
                let tx = tx.clone();
                tokio::spawn(async move {
                    match tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(stream)).await {
                        Ok(Ok(tls_stream)) => {
                            let _ = tx.send((tls_stream, peer)).await;
                        }
                        Ok(Err(err)) => {
                            tracing::debug!(peer = %peer, err = %err, "companion tls handshake failed");
                        }
                        Err(_) => {
                            tracing::debug!(peer = %peer, "companion tls handshake timed out");
                        }
                    }
                });
            }
        });
        Ok(Self {
            rx,
            local_addr,
            accept_task,
        })
    }
}

impl Drop for TlsListener {
    fn drop(&mut self) {
        self.accept_task.abort();
    }
}

impl axum::serve::Listener for TlsListener {
    type Io = TlsStream<TcpStream>;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.rx.recv().await {
            Some(pair) => pair,
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        Ok(self.local_addr)
    }
}

fn local_hostname() -> String {
    if let Ok(raw) = std::fs::read_to_string("/etc/hostname") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    if let Ok(raw) = std::env::var("HOSTNAME") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    String::new()
}

fn tls_provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

/// Running companion HTTPS server handle.
pub struct CompanionTlsServer {
    local_addr: SocketAddr,
    fingerprint_sha256: String,
    cancel: CancellationToken,
    task: JoinHandle<()>,
}

impl CompanionTlsServer {
    /// Loads or creates the self-signed TLS certificate in `companion_dir`,
    /// binds `addr`, and starts serving `router` over TLS until `cancel` fires.
    pub async fn start(
        addr: &str,
        companion_dir: &Path,
        router: Router,
        hub: Hub,
        cancel: CancellationToken,
    ) -> anyhow::Result<Self> {
        let cert_dir = companion_dir.to_path_buf();
        let host_name = local_hostname();
        let mat = tokio::task::spawn_blocking(move || load_or_create_cert(&cert_dir, &host_name))
            .await
            .context("join companion cert task")?
            .context("companion tls cert")?;

        let provider = tls_provider();
        let cert = CertificateDer::from(mat.cert_der);
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(mat.key_pkcs8_der));
        let mut server_cfg = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .context("companion tls protocol versions")?
            .with_no_client_auth()
            .with_single_cert(vec![cert], key)
            .context("companion tls server config")?;
        server_cfg.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];

        let tcp = serve::bind(addr)
            .await
            .with_context(|| format!("companion listen {addr}"))?;
        let tls_listener = TlsListener::new(tcp, TlsAcceptor::from(Arc::new(server_cfg)))
            .context("companion tls listener")?;
        let local_addr = tls_listener.local_addr;
        let fingerprint_sha256 = mat.fingerprint_sha256;

        let task_cancel = cancel.clone();
        let task = tokio::spawn(async move {
            let server = axum::serve(tls_listener, router).with_graceful_shutdown(async move {
                task_cancel.cancelled().await;
                hub.close();
            });
            if let Err(err) = server.await {
                tracing::error!(err = %err, "companion listener stopped");
            }
        });

        tracing::info!(
            addr = %local_addr,
            fingerprint = %fingerprint_sha256,
            "companion TLS listener ready"
        );

        Ok(Self {
            local_addr,
            fingerprint_sha256,
            cancel,
            task,
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn fingerprint_sha256(&self) -> &str {
        &self.fingerprint_sha256
    }

    pub async fn stop(self) {
        self.cancel.cancel();
        let _ = tokio::time::timeout(SHUTDOWN_TIMEOUT, self.task).await;
    }
}

#[cfg(test)]
mod tests {
    use axum::routing::get;
    use rustls::pki_types::ServerName;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio_rustls::TlsConnector;

    use super::*;

    #[tokio::test]
    async fn serves_https_with_non_loopback_host_and_shuts_down_cleanly() {
        let tmp = tempfile::tempdir().unwrap();
        let companion_dir = tmp.path().join("companion");
        let app = Router::new().route("/ping", get(|| async { "pong" }));
        let hub = Hub::new();
        let cancel = CancellationToken::new();

        let srv = CompanionTlsServer::start("127.0.0.1:0", &companion_dir, app, hub, cancel)
            .await
            .expect("start companion tls");
        assert_eq!(srv.fingerprint_sha256().len(), 64);

        // Trust the freshly generated self-signed cert in a test RootCertStore.
        let mat = load_or_create_cert(&companion_dir, "").unwrap();
        assert_eq!(mat.fingerprint_sha256, srv.fingerprint_sha256());
        let mut roots = rustls::RootCertStore::empty();
        roots
            .add(CertificateDer::from(mat.cert_der))
            .expect("add self-signed root");
        let client_cfg = rustls::ClientConfig::builder_with_provider(tls_provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();

        let tcp = TcpStream::connect(srv.local_addr()).await.unwrap();
        let connector = TlsConnector::from(Arc::new(client_cfg));
        let server_name = ServerName::try_from("localhost").unwrap();
        let mut tls = connector.connect(server_name, tcp).await.unwrap();
        assert_eq!(
            tls.get_ref()
                .1
                .negotiated_key_exchange_group()
                .map(|g| g.name()),
            Some(rustls::NamedGroup::X25519MLKEM768),
            "companion TLS 1.3 should negotiate hybrid post-quantum X25519MLKEM768"
        );

        // Companion listener intentionally accepts non-loopback Host headers (e.g. Tailscale MagicDNS).
        tls.write_all(
            b"GET /ping HTTP/1.1\r\nHost: my-mac.tailnet.ts.net:8443\r\nConnection: close\r\n\r\n",
        )
        .await
        .unwrap();
        let mut resp = String::new();
        tls.read_to_string(&mut resp).await.unwrap();
        assert!(resp.starts_with("HTTP/1.1 200 OK"), "resp={resp}");
        assert!(resp.ends_with("pong"), "resp={resp}");

        srv.stop().await;
    }
}
