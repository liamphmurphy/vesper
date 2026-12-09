//! Capability-gated host RPC broker for polyglot Custom App Nix processes,
//! ported from `server/internal/customapps/rpc_broker.go`.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, RwLock};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::{Mutex, oneshot};
use uuid::Uuid;

use crate::customapps::manifest::ApprovalRequiredError;

/// Reserved AF_VSOCK-routed host RPC endpoint inside Custom App microVMs.
pub const INTERNAL_APP_RPC_URL: &str = "http://app-rpc.vesper.internal/rpc";

const MAX_APP_RPC_REQUEST_BYTES: usize = 4 << 20;

/// Error returned by an [`AppRpcHandler`].
#[derive(Debug, thiserror::Error)]
pub enum AppRpcError {
    #[error(transparent)]
    ApprovalRequired(#[from] ApprovalRequiredError),
    #[error("{0}")]
    Message(String),
}

pub type AppRpcFuture = Pin<Box<dyn Future<Output = Result<Value, AppRpcError>> + Send>>;

/// Dispatches one capability-gated host RPC call on behalf of a Nix process.
pub type AppRpcHandler = Arc<dyn Fn(String, Value) -> AppRpcFuture + Send + Sync>;

fn is_allowed_nix_rpc_method(method: &str) -> bool {
    matches!(
        method,
        "sql" | "sql_batch" | "api" | "http_fetch" | "secret_fetch"
    )
}

#[derive(Debug, Deserialize)]
struct AppRpcRequest {
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppRpcResponse {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_required: Option<ApprovalRequiredError>,
}

#[derive(Default)]
struct LoopbackState {
    url: Option<String>,
    shutdown: Option<oneshot::Sender<()>>,
}

/// Serves capability-gated host RPC calls authenticated with per-job bearer tokens.
#[derive(Clone, Default)]
pub struct AppRpcBroker {
    handlers: Arc<RwLock<HashMap<String, AppRpcHandler>>>,
    loopback: Arc<Mutex<LoopbackState>>,
}

impl std::fmt::Debug for AppRpcBroker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppRpcBroker").finish_non_exhaustive()
    }
}

impl AppRpcBroker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Binds `handler` to a fresh 256-bit random bearer token and returns the
    /// token alongside an idempotent revoke handle.
    pub fn register(&self, handler: AppRpcHandler) -> (String, RpcTokenRevoker) {
        // Generate 256 bits of high-entropy token using two v4 UUIDs hashed with SHA-256.
        let u1 = Uuid::new_v4();
        let u2 = Uuid::new_v4();
        let mut h = Sha256::new();
        h.update(u1.as_bytes());
        h.update(u2.as_bytes());
        let tok = hex::encode(h.finalize());

        let mut map = self.handlers.write().unwrap_or_else(|e| e.into_inner());
        map.insert(tok.clone(), handler);
        drop(map);

        (
            tok.clone(),
            RpcTokenRevoker {
                handlers: Arc::clone(&self.handlers),
                token: Some(tok),
            },
        )
    }

    /// Dispatches one HTTP-equivalent RPC request and returns `(status_code, response)`.
    pub async fn handle_request(
        &self,
        path: &str,
        method: &str,
        authorization: Option<&str>,
        body: &[u8],
    ) -> (u16, AppRpcResponse) {
        if path != "/rpc" {
            return (
                404,
                AppRpcResponse {
                    ok: false,
                    result: None,
                    error: "not found".to_string(),
                    approval_required: None,
                },
            );
        }
        if !method.eq_ignore_ascii_case("POST") {
            return (
                405,
                AppRpcResponse {
                    ok: false,
                    result: None,
                    error: "method must be POST".to_string(),
                    approval_required: None,
                },
            );
        }
        let tok = authorization
            .map(str::trim)
            .and_then(|a| a.strip_prefix("Bearer "))
            .map(str::trim)
            .unwrap_or("");
        if tok.is_empty() {
            return (
                401,
                AppRpcResponse {
                    ok: false,
                    result: None,
                    error: "missing bearer token".to_string(),
                    approval_required: None,
                },
            );
        }

        let handler = {
            let map = self.handlers.read().unwrap_or_else(|e| e.into_inner());
            map.get(tok).cloned()
        };
        let Some(handler) = handler else {
            return (
                401,
                AppRpcResponse {
                    ok: false,
                    result: None,
                    error: "invalid or expired RPC token".to_string(),
                    approval_required: None,
                },
            );
        };

        if body.len() > MAX_APP_RPC_REQUEST_BYTES {
            return (
                413,
                AppRpcResponse {
                    ok: false,
                    result: None,
                    error: "RPC request body exceeds 4 MB limit".to_string(),
                    approval_required: None,
                },
            );
        }

        let req: AppRpcRequest = match serde_json::from_slice(body) {
            Ok(r) => r,
            Err(e) => {
                return (
                    400,
                    AppRpcResponse {
                        ok: false,
                        result: None,
                        error: format!("invalid JSON: {e}"),
                        approval_required: None,
                    },
                );
            }
        };

        let rpc_method = req.method.trim();
        if !is_allowed_nix_rpc_method(rpc_method) {
            return (
                403,
                AppRpcResponse {
                    ok: false,
                    result: None,
                    error: format!("RPC method {rpc_method:?} is not allowed from Nix jobs"),
                    approval_required: None,
                },
            );
        }
        let params = if req.params.is_null() {
            Value::Object(serde_json::Map::new())
        } else {
            req.params
        };

        match handler(rpc_method.to_string(), params).await {
            Ok(res) => (
                200,
                AppRpcResponse {
                    ok: true,
                    result: Some(res),
                    error: String::new(),
                    approval_required: None,
                },
            ),
            Err(AppRpcError::ApprovalRequired(app_req)) => (
                403,
                AppRpcResponse {
                    ok: false,
                    result: None,
                    error: app_req.to_string(),
                    approval_required: Some(app_req),
                },
            ),
            Err(AppRpcError::Message(msg)) => (
                400,
                AppRpcResponse {
                    ok: false,
                    result: None,
                    error: msg,
                    approval_required: None,
                },
            ),
        }
    }

    /// Lazily starts an ephemeral loopback HTTP/1.1 server serving this broker
    /// for host-mode Nix jobs and tests.
    pub async fn loopback_url(&self) -> Result<String, String> {
        let mut guard = self.loopback.lock().await;
        if let Some(ref url) = guard.url {
            return Ok(url.clone());
        }
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| format!("listen app RPC loopback: {e}"))?;
        let addr = listener
            .local_addr()
            .map_err(|e| format!("app RPC loopback addr: {e}"))?;
        let url = format!("http://{addr}/rpc");
        let (tx, mut rx) = oneshot::channel::<()>();
        let broker = self.clone();

        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut rx => break,
                    accept = listener.accept() => {
                        let Ok((stream, _)) = accept else { break };
                        let b = broker.clone();
                        tokio::spawn(async move {
                            let _ = serve_one_http_conn(stream, b).await;
                        });
                    }
                }
            }
        });

        guard.url = Some(url.clone());
        guard.shutdown = Some(tx);
        Ok(url)
    }

    /// Revokes all active tokens and shuts down any loopback listener.
    pub async fn close(&self) {
        {
            let mut map = self.handlers.write().unwrap_or_else(|e| e.into_inner());
            map.clear();
        }
        let mut guard = self.loopback.lock().await;
        guard.url = None;
        if let Some(tx) = guard.shutdown.take() {
            let _ = tx.send(());
        }
    }
}

/// Idempotent token revoker returned by [`AppRpcBroker::register`].
pub struct RpcTokenRevoker {
    handlers: Arc<RwLock<HashMap<String, AppRpcHandler>>>,
    token: Option<String>,
}

impl RpcTokenRevoker {
    pub fn revoke(&mut self) {
        if let Some(tok) = self.token.take() {
            let mut map = self.handlers.write().unwrap_or_else(|e| e.into_inner());
            map.remove(&tok);
        }
    }
}

impl Drop for RpcTokenRevoker {
    fn drop(&mut self) {
        self.revoke();
    }
}

async fn serve_one_http_conn(
    stream: tokio::net::TcpStream,
    broker: AppRpcBroker,
) -> std::io::Result<()> {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);

    let mut req_line = String::new();
    if reader.read_line(&mut req_line).await? == 0 {
        return Ok(());
    }
    let parts: Vec<&str> = req_line.split_whitespace().collect();
    let method = parts.first().copied().unwrap_or("");
    let raw_target = parts.get(1).copied().unwrap_or("/");
    let path = raw_target.split('?').next().unwrap_or(raw_target);

    let mut content_length: usize = 0;
    let mut authorization: Option<String> = None;
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).await?;
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim();
            let val = v.trim();
            if key.eq_ignore_ascii_case("content-length") {
                content_length = val.parse().unwrap_or(0);
            } else if key.eq_ignore_ascii_case("authorization") {
                authorization = Some(val.to_string());
            }
        }
    }

    let capped = content_length.min(MAX_APP_RPC_REQUEST_BYTES + 1);
    let mut body = vec![0u8; capped];
    if capped > 0 {
        reader.read_exact(&mut body).await?;
    }

    let (status, resp) = broker
        .handle_request(path, method, authorization.as_deref(), &body)
        .await;
    let json_bytes = serde_json::to_vec(&resp).unwrap_or_else(|_| b"{}".to_vec());
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        _ => "Error",
    };
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        json_bytes.len()
    );
    write_half.write_all(header.as_bytes()).await?;
    write_half.write_all(&json_bytes).await?;
    write_half.flush().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn broker_auth_dispatch_approval_and_revoke() {
        let broker = AppRpcBroker::new();
        let url = broker.loopback_url().await.unwrap();
        let client = reqwest::Client::new();

        let (tok, mut revoker) = broker.register(Arc::new(|method, params| {
            Box::pin(async move {
                if method == "secret_fetch" {
                    return Err(AppRpcError::ApprovalRequired(ApprovalRequiredError {
                        capability: "secret:stripe".to_string(),
                        summary: "approve stripe".to_string(),
                    }));
                }
                Ok(json!({ "echo_method": method, "params": params }))
            })
        }));

        // Missing token -> 401
        let r = client
            .post(&url)
            .json(&json!({"method": "sql", "params": {}}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 401);

        // Disallowed method -> 403
        let r = client
            .post(&url)
            .bearer_auth(&tok)
            .json(&json!({"method": "nix_exec", "params": {}}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 403);

        // Allowed method -> 200
        let r = client
            .post(&url)
            .bearer_auth(&tok)
            .json(&json!({"method": "sql", "params": {"query": "SELECT 1"}}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
        let body: AppRpcResponse = r.json().await.unwrap();
        assert!(body.ok);
        assert_eq!(body.result.unwrap()["echo_method"], "sql");

        // Approval required -> 403 with approval_required payload
        let r = client
            .post(&url)
            .bearer_auth(&tok)
            .json(&json!({"method": "secret_fetch", "params": {}}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 403);
        let body: AppRpcResponse = r.json().await.unwrap();
        assert!(!body.ok);
        assert_eq!(body.approval_required.unwrap().capability, "secret:stripe");

        // Revoked token -> 401
        revoker.revoke();
        let r = client
            .post(&url)
            .bearer_auth(&tok)
            .json(&json!({"method": "sql", "params": {}}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 401);

        broker.close().await;
    }
}
