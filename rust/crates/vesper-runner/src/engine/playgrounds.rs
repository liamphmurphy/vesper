//! Chat playgrounds: port allocation, HTTP gateway (CORS, session/agent auth,
//! reverse proxy, preview probe, OpenAPI/logs/meta endpoints), and the runner's
//! start/reset/stop/sweep lifecycle.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, LazyLock, Mutex as StdMutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::header::{self, HeaderMap, HeaderName, HeaderValue};
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use futures_util::future::BoxFuture;
use percent_encoding::percent_decode_str;
use rand::Rng as _;
use regex::Regex;
use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;
use tokio::net::TcpListener;
use tokio::sync::{Mutex as AsyncMutex, mpsc};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;
use uuid::Uuid;
use vesper_core::error::AppError;

use super::execution::Ctx;
use super::microvm_backend::{path_clean, path_join, proxy_client};
use super::runner_lifecycle::{RunCtx, Runner};
use super::sandbox_shared::{
    PLAYGROUND_HOST, PlaygroundBackend, PlaygroundLogLine, PlaygroundRoute, PlaygroundRun,
    PlaygroundSpec, PlaygroundStartError, go_duration,
};
use crate::runs::PURPOSE_CHAT;
use crate::store::models::Playground;
use crate::store::playgrounds::{self as qp, ClaimPlaygroundParams, FailPlaygroundParams};
use crate::testenv::Recipe;

/// How long an unused playground keeps running when [`PlaygroundConfig::idle_ttl`] is zero.
pub const DEFAULT_PLAYGROUND_IDLE_TTL: Duration = Duration::from_secs(30 * 60);

/// Where the gateway serves the playground's own pages (OpenAPI, logs, meta,
/// probe, enter); the app can't route it.
pub const RESERVED_PREFIX: &str = "/__vesper";

/// Vesper's browser session cookie name.
pub const SESSION_COOKIE: &str = "vesper_session";

const AGENT_HEADER: &str = "X-Vesper-Playground-Token";
const AGENT_COOKIE: &str = "vesper_playground";
const SESSION_CACHE_TTL: Duration = Duration::from_secs(30);
const SERVED_SPEC_TTL: Duration = Duration::from_secs(30);
const MAX_LOG_TAIL: usize = 2000;
const MAX_PROBED_PAGE: usize = 8 << 20;

/// Bounds an OpenAPI document the gateway reads.
pub const MAX_SPEC_BYTES: usize = 8 << 20;

/// Where apps commonly serve their OpenAPI document.
pub const WELL_KNOWN_SPEC_PATHS: &[&str] = &[
    "/openapi.json",
    "/openapi.yaml",
    "/swagger.json",
    "/v3/api-docs",
    "/api/openapi.json",
    "/docs/openapi.json",
    "/swagger/v1/swagger.json",
];

const MAX_PROCESSES: usize = 4;
const MAX_SETUP: usize = 10;
const MAX_ROUTES: usize = 10;
const MAX_COMMAND: usize = 2000;
const MAX_ENV_VALUE: usize = 4096;
const RESERVED_NAMES: &[&str] = &["setup", "tools", "gateway", "playground", "localhost"];

static NAME_RE: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used, clippy::expect_used)]
    Regex::new(r"^[a-z][a-z0-9_-]{0,30}$").expect("valid regex")
});

static ENV_NAME_RE: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used, clippy::expect_used)]
    Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*$").expect("valid regex")
});

static COMMIT_RE: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used, clippy::expect_used)]
    Regex::new(r"^[0-9a-f]{7,64}$").expect("valid regex")
});

static HEAD_TAG_RE: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::unwrap_used, clippy::expect_used)]
    Regex::new(r"(?i)<head(\s[^>]*)?>").expect("valid regex")
});

/// How a runner serves chats' playgrounds.
#[derive(Clone, Debug, Default)]
pub struct PlaygroundConfig {
    /// Ports the gateway listens on, one playground each (`RUNNER_PLAYGROUND_PORTS`).
    /// Empty turns playgrounds off for this runner.
    pub ports: Vec<u16>,
    /// Address the ports listen on; `""` means every interface (`0.0.0.0`).
    pub host: String,
    /// Stops a playground nobody has made a request to for this long.
    /// Zero means [`DEFAULT_PLAYGROUND_IDLE_TTL`].
    pub idle_ttl: Duration,
    /// Vesper's own origins (`WEB_URL`, `PUBLIC_URL`), allowed to read a
    /// playground across origins.
    pub origins: Vec<String>,
}

/// Checks whether a Vesper browser session token is valid. Stand-in until the `auth` package is
/// ported.
pub trait PlaygroundAuth: Send + Sync {
    fn valid_session<'a>(&'a self, token: &'a str) -> BoxFuture<'a, Result<bool, AppError>>;
}

/// The document the API tab falls back to when the app serves none.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OpenApiRef {
    pub path: String,
    pub inferred: bool,
    pub commit: String,
}

#[derive(Default)]
struct ServedSpec {
    at: Option<Instant>,
    path: String,
}

/// A running playground the gateway serves.
pub struct LivePlayground {
    pub id: Uuid,
    pub spec: PlaygroundSpec,
    /// Where each process listens, as the runner reaches it.
    pub addrs: HashMap<String, String>,
    /// Admits the agent's own requests from a turn on the playground network.
    pub token: String,
    last_used: AtomicI64,
    openapi: StdMutex<OpenApiRef>,
    served: AsyncMutex<ServedSpec>,
}

impl LivePlayground {
    pub fn new(id: Uuid, spec: PlaygroundSpec, addrs: HashMap<String, String>) -> Self {
        let openapi = OpenApiRef {
            path: spec.openapi.clone(),
            inferred: spec.openapi_inferred,
            commit: spec.openapi_commit.clone(),
        };
        let now_ns = Utc::now().timestamp_nanos_opt().unwrap_or(0);
        LivePlayground {
            id,
            spec,
            addrs,
            token: random_hex(24),
            last_used: AtomicI64::new(now_ns),
            openapi: StdMutex::new(openapi),
            served: AsyncMutex::new(ServedSpec::default()),
        }
    }

    pub fn open_api(&self) -> OpenApiRef {
        self.openapi
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn set_open_api(&self, r: OpenApiRef) {
        *self.openapi.lock().unwrap_or_else(|e| e.into_inner()) = r;
    }

    pub fn last_used(&self) -> DateTime<Utc> {
        DateTime::from_timestamp_nanos(self.last_used.load(Ordering::Relaxed))
    }

    fn touch(&self) {
        if let Some(ns) = Utc::now().timestamp_nanos_opt() {
            self.last_used.store(ns, Ordering::Relaxed);
        }
    }

    fn is_agent(&self, headers: &HeaderMap) -> bool {
        let mut tok = headers
            .get(AGENT_HEADER)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        if tok.is_empty()
            && let Some(c) = cookie_value(headers, AGENT_COOKIE)
        {
            tok = c;
        }
        !tok.is_empty() && constant_time_eq(tok.as_bytes(), self.token.as_bytes())
    }
}

/// Routes each port's requests to the playground (or custom handler) served on it.
pub struct PlaygroundGateway {
    auth: Option<Arc<dyn PlaygroundAuth>>,
    origins: Vec<String>,
    backend: Arc<dyn PlaygroundBackend>,
    client: reqwest::Client,
    probe_client: reqwest::Client,
    live: StdMutex<HashMap<u16, Arc<LivePlayground>>>,
    custom: StdMutex<HashMap<u16, Router>>,
    sessions: StdMutex<HashMap<[u8; 32], Instant>>,
}

impl PlaygroundGateway {
    pub fn new(
        auth: Option<Arc<dyn PlaygroundAuth>>,
        origins: Vec<String>,
        backend: Arc<dyn PlaygroundBackend>,
    ) -> Self {
        let probe_client = reqwest::Client::builder()
            .timeout(Duration::from_secs(2))
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_default();
        PlaygroundGateway {
            auth,
            origins,
            backend,
            client: proxy_client(false),
            probe_client,
            live: StdMutex::new(HashMap::new()),
            custom: StdMutex::new(HashMap::new()),
            sessions: StdMutex::new(HashMap::new()),
        }
    }

    /// Starts routing `port`'s requests to `p`, replacing what it served.
    pub fn serve(&self, port: u16, mut p: LivePlayground) -> Arc<LivePlayground> {
        if p.token.is_empty() {
            p.token = random_hex(24);
        }
        p.set_open_api(OpenApiRef {
            path: p.spec.openapi.clone(),
            inferred: p.spec.openapi_inferred,
            commit: p.spec.openapi_commit.clone(),
        });
        p.touch();
        let live = Arc::new(p);
        self.live
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(port, Arc::clone(&live));
        live
    }

    /// Stops serving `port`.
    pub fn stop(&self, port: u16) {
        self.live
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&port);
    }

    /// The playground served on `port`, if any.
    pub fn serving(&self, port: u16) -> Option<Arc<LivePlayground>> {
        self.live
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&port)
            .cloned()
    }

    /// Attaches a dedicated handler (such as a dev-workspace WebSocket PTY) to a gateway port.
    pub fn register_custom_handler(&self, port: u16, handler: Router) {
        self.custom
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(port, handler);
    }

    /// Removes any custom handler registered on `port`.
    pub fn unregister_custom_handler(&self, port: u16) {
        self.custom
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&port);
    }

    fn custom_handler(&self, port: u16) -> Option<Router> {
        self.custom
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&port)
            .cloned()
    }

    /// Builds an [`axum::Router`] serving one gateway port.
    pub fn handler(self: &Arc<Self>, port: u16) -> Router {
        #[axum::debug_handler]
        async fn fallback_handler(
            axum::extract::State((gw, port)): axum::extract::State<(Arc<PlaygroundGateway>, u16)>,
            req: Request,
        ) -> Response {
            gw.handle(port, req).await
        }
        Router::new()
            .fallback(fallback_handler)
            .with_state((Arc::clone(self), port))
    }

    async fn handle(self: Arc<Self>, port: u16, req: Request) -> Response {
        if let Some(ch) = self.custom_handler(port) {
            return ch
                .oneshot(req)
                .await
                .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response());
        }
        let Some(p) = self.serving(port) else {
            return html_page(
                StatusCode::SERVICE_UNAVAILABLE,
                "No playground is running here",
                "Start it again from its chat in Vesper.",
            );
        };
        let path = req.uri().path().to_string();
        if path == format!("{RESERVED_PREFIX}/enter") {
            return self.handle_enter(&req, &p);
        }
        let origin = req
            .headers()
            .get(header::ORIGIN)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let vesper = !origin.is_empty() && self.origins.iter().any(|o| o == &origin);
        if vesper
            && req.method() == Method::OPTIONS
            && let Some(req_method) = req
                .headers()
                .get("access-control-request-method")
                .and_then(|v| v.to_str().ok())
        {
            let mut resp = StatusCode::NO_CONTENT.into_response();
            set_cors(resp.headers_mut(), &origin);
            if let Ok(v) = HeaderValue::from_str(req_method) {
                resp.headers_mut()
                    .insert(header::ACCESS_CONTROL_ALLOW_METHODS, v);
            }
            if let Some(req_headers) = req.headers().get("access-control-request-headers") {
                resp.headers_mut()
                    .insert(header::ACCESS_CONTROL_ALLOW_HEADERS, req_headers.clone());
            }
            resp.headers_mut().insert(
                header::ACCESS_CONTROL_MAX_AGE,
                HeaderValue::from_static("600"),
            );
            return resp;
        }
        let authed = if p.is_agent(req.headers()) {
            Ok(true)
        } else {
            self.signed_in(req.headers()).await
        };
        match authed {
            Err(err) => {
                tracing::error!(%err, "playground session check");
                let mut resp = html_page(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Couldn\u{2019}t check your Vesper session",
                    "Try again in a moment.",
                );
                if vesper {
                    set_cors(resp.headers_mut(), &origin);
                }
                return resp;
            }
            Ok(false) => {
                let mut resp = html_page(
                    StatusCode::UNAUTHORIZED,
                    "Open this playground from Vesper",
                    "It\u{2019}s served only to a browser signed in to Vesper on this host.",
                );
                if vesper {
                    set_cors(resp.headers_mut(), &origin);
                }
                return resp;
            }
            Ok(true) => {}
        }
        p.touch();
        if under(&path, RESERVED_PREFIX) {
            let query = req.uri().query().unwrap_or("").to_string();
            let mut resp = self.handle_own(&query, &p, &path).await;
            resp.headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            if vesper {
                set_cors(resp.headers_mut(), &origin);
            }
            return resp;
        }
        let Some(proc) = p.spec.route(&path) else {
            let mut resp = html_page(StatusCode::NOT_FOUND, "No process serves this path", "");
            if vesper {
                set_cors(resp.headers_mut(), &origin);
            }
            return resp;
        };
        let Some(addr) = p.addrs.get(&proc.name).filter(|a| !a.is_empty()) else {
            let mut resp = html_page(StatusCode::NOT_FOUND, "No process serves this path", "");
            if vesper {
                set_cors(resp.headers_mut(), &origin);
            }
            return resp;
        };
        let frame = req.method() == Method::GET
            && req
                .headers()
                .get("sec-fetch-dest")
                .and_then(|v| v.to_str().ok())
                == Some("iframe");
        self.proxy_to(req, addr, &proc.name, proc.port, vesper, &origin, frame)
            .await
    }

    async fn signed_in(&self, headers: &HeaderMap) -> Result<bool, AppError> {
        let Some(val) = cookie_value(headers, SESSION_COOKIE).filter(|v| !v.is_empty()) else {
            return Ok(false);
        };
        let key: [u8; 32] = Sha256::digest(val.as_bytes()).into();
        {
            let sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(&until) = sessions.get(&key)
                && Instant::now() < until
            {
                return Ok(true);
            }
        }
        let Some(auth) = self.auth.as_ref() else {
            return Ok(false);
        };
        match auth.valid_session(&val).await {
            Ok(true) => {
                self.sessions
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(key, Instant::now() + SESSION_CACHE_TTL);
                Ok(true)
            }
            Ok(false) => {
                self.sessions
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&key);
                Ok(false)
            }
            Err(err) => {
                self.sessions
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&key);
                Err(err)
            }
        }
    }

    fn handle_enter(&self, req: &Request, p: &LivePlayground) -> Response {
        let query = req.uri().query().unwrap_or("");
        let tok = query_param(query, "token").unwrap_or_default();
        if tok.is_empty() || !constant_time_eq(tok.as_bytes(), p.token.as_bytes()) {
            return html_page(
                StatusCode::UNAUTHORIZED,
                "That playground token isn\u{2019}t valid",
                "It changes every time the playground starts.",
            );
        }
        let mut next = query_param(query, "next").unwrap_or_else(|| "/".to_string());
        if !next.starts_with('/') || next.starts_with("//") || next.starts_with("/\\") {
            next = "/".to_string();
        }
        let cookie = format!("{AGENT_COOKIE}={}; Path=/; HttpOnly; SameSite=Lax", p.token);
        let mut resp = StatusCode::SEE_OTHER.into_response();
        if let Ok(v) = HeaderValue::from_str(&cookie) {
            resp.headers_mut().append(header::SET_COOKIE, v);
        }
        if let Ok(v) = HeaderValue::from_str(&next) {
            resp.headers_mut().insert(header::LOCATION, v);
        }
        resp
    }

    async fn handle_own(&self, query: &str, p: &LivePlayground, path: &str) -> Response {
        match path.strip_prefix(RESERVED_PREFIX).unwrap_or("") {
            "/openapi" => self.handle_openapi(p).await,
            "/logs" => self.handle_logs(query, p).await,
            "/meta" => self.handle_meta(p).await,
            "/probe.js" => self.handle_probe(),
            _ => html_page(StatusCode::NOT_FOUND, "Not found", ""),
        }
    }

    async fn handle_openapi(&self, p: &LivePlayground) -> Response {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::ACCESS_CONTROL_EXPOSE_HEADERS,
            HeaderValue::from_static("X-Vesper-Spec-Source"),
        );
        if let Some((served_path, doc)) = self.served_document(p).await {
            if let Ok(v) = HeaderValue::from_str(&format!("served:{served_path}")) {
                headers.insert(HeaderName::from_static("x-vesper-spec-source"), v);
            }
            headers.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
            return (StatusCode::OK, headers, doc).into_response();
        }
        let op_ref = p.open_api();
        if op_ref.path.is_empty() {
            let body = serde_json::json!({
                "message": "The app serves no OpenAPI document and the playground names none.",
                "checked": WELL_KNOWN_SPEC_PATHS,
            });
            headers.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
            return (StatusCode::NOT_FOUND, headers, body.to_string()).into_response();
        }
        let cancel = CancellationToken::new();
        let raw = match self.backend.read_file(&cancel, p.id, &op_ref.path).await {
            Ok(b) => b,
            Err(err) => {
                return json_error(
                    StatusCode::NOT_FOUND,
                    &format!("Couldn\u{2019}t read {}: {err}", op_ref.path),
                    headers,
                );
            }
        };
        let doc = match spec_json(&raw) {
            Ok(d) => d,
            Err(err) => {
                return json_error(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    &format!("{} isn\u{2019}t valid YAML or JSON: {err}", op_ref.path),
                    headers,
                );
            }
        };
        let source = if op_ref.inferred {
            format!("inferred:{}@{}", op_ref.path, op_ref.commit)
        } else {
            format!("file:{}", op_ref.path)
        };
        if let Ok(v) = HeaderValue::from_str(&source) {
            headers.insert(HeaderName::from_static("x-vesper-spec-source"), v);
        }
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        (StatusCode::OK, headers, doc).into_response()
    }

    async fn served_document(&self, p: &LivePlayground) -> Option<(String, Vec<u8>)> {
        let mut served = p.served.lock().await;
        let paths: Vec<String> = if let Some(at) = served.at
            && at.elapsed() < SERVED_SPEC_TTL
        {
            if served.path.is_empty() {
                return None;
            }
            vec![served.path.clone()]
        } else {
            WELL_KNOWN_SPEC_PATHS
                .iter()
                .map(|s| (*s).to_string())
                .collect()
        };
        served.at = Some(Instant::now());
        served.path.clear();
        for path in paths {
            let Some(proc) = p.spec.route(&path) else {
                continue;
            };
            let Some(addr) = p.addrs.get(&proc.name).filter(|a| !a.is_empty()) else {
                continue;
            };
            let Ok(resp) = self
                .probe_client
                .get(format!("http://{addr}{path}"))
                .send()
                .await
            else {
                continue;
            };
            if resp.status() != StatusCode::OK {
                continue;
            }
            let Ok(bytes) = resp.bytes().await else {
                continue;
            };
            if bytes.len() > MAX_SPEC_BYTES {
                continue;
            }
            let Ok(doc) = spec_json(&bytes) else {
                continue;
            };
            if !looks_like_spec(&doc) {
                continue;
            }
            served.path = path.clone();
            return Some((path, doc));
        }
        None
    }

    async fn handle_meta(&self, p: &LivePlayground) -> Response {
        let (branch, commit) = self.head(p).await;
        let body = serde_json::json!({"branch": branch, "commit": commit});
        (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json")],
            body.to_string(),
        )
            .into_response()
    }

    async fn head(&self, p: &LivePlayground) -> (String, String) {
        let cancel = CancellationToken::new();
        let Ok(b) = self.backend.read_file(&cancel, p.id, ".git/HEAD").await else {
            return (String::new(), String::new());
        };
        let h = String::from_utf8_lossy(&b).trim().to_string();
        let Some(git_ref) = h.strip_prefix("ref: ") else {
            return (String::new(), h);
        };
        let branch = git_ref
            .strip_prefix("refs/heads/")
            .unwrap_or(git_ref)
            .to_string();
        if let Ok(b) = self
            .backend
            .read_file(&cancel, p.id, &format!(".git/{git_ref}"))
            .await
        {
            return (branch, String::from_utf8_lossy(&b).trim().to_string());
        }
        if let Ok(b) = self
            .backend
            .read_file(&cancel, p.id, ".git/packed-refs")
            .await
        {
            for line in String::from_utf8_lossy(&b).lines() {
                if let Some((hash, name)) = line.split_once(' ')
                    && name == git_ref
                {
                    return (branch, hash.to_string());
                }
            }
        }
        (branch, String::new())
    }

    fn handle_probe(&self) -> Response {
        let origins = serde_json::to_string(&self.origins).unwrap_or_else(|_| "[]".into());
        let body = PROBE_SCRIPT.replace("%ORIGINS%", &origins);
        (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
            body,
        )
            .into_response()
    }

    async fn handle_logs(&self, query: &str, p: &LivePlayground) -> Response {
        let tail = query_param(query, "tail")
            .and_then(|s| s.parse::<usize>().ok())
            .filter(|&n| n <= MAX_LOG_TAIL)
            .unwrap_or(500);
        let follow = query_param(query, "follow").as_deref() != Some("0");
        let (tx, mut rx) = mpsc::channel::<Result<bytes::Bytes, std::io::Error>>(64);
        let backend = Arc::clone(&self.backend);
        let id = p.id;
        tokio::spawn(async move {
            let cancel = CancellationToken::new();
            let mut emit = |line: PlaygroundLogLine| -> std::io::Result<()> {
                let encoded = serde_json::to_string(&line)
                    .map_err(|e| std::io::Error::other(e.to_string()))?;
                let chunk = bytes::Bytes::from(format!("data: {encoded}\n\n"));
                tx.try_send(Ok(chunk))
                    .map_err(|_| std::io::Error::new(std::io::ErrorKind::BrokenPipe, "closed"))
            };
            if let Err(err) = backend.logs(&cancel, id, tail, follow, &mut emit).await
                && !cancel.is_cancelled()
            {
                let msg = err.to_string().replace('\n', " ");
                let _ = tx.try_send(Ok(bytes::Bytes::from(format!(
                    "event: error\ndata: {msg}\n\n"
                ))));
            }
        });
        let stream = futures_util::stream::poll_fn(move |cx| rx.poll_recv(cx));
        Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/event-stream")
            .header("x-accel-buffering", "no")
            .body(Body::from_stream(stream))
            .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
    }

    #[allow(clippy::too_many_arguments)]
    async fn proxy_to(
        &self,
        req: Request,
        addr: &str,
        proc_name: &str,
        proc_port: u16,
        vesper: bool,
        origin: &str,
        frame: bool,
    ) -> Response {
        let (mut parts, body) = req.into_parts();
        let req_id = parts
            .headers
            .get("x-request-id")
            .and_then(|v| v.to_str().ok())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| random_hex(8));
        if let Ok(v) = HeaderValue::from_str(&req_id) {
            parts
                .headers
                .insert(HeaderName::from_static("x-request-id"), v);
        }
        strip_cookies(&mut parts.headers, &[SESSION_COOKIE, AGENT_COOKIE]);
        parts.headers.remove(AGENT_HEADER);
        if frame {
            parts.headers.remove(header::ACCEPT_ENCODING);
        }
        let orig_host = parts
            .headers
            .get(header::HOST)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        if vesper && !orig_host.is_empty() {
            if let Ok(v) = HeaderValue::from_str(&format!("http://{orig_host}")) {
                parts.headers.insert(header::ORIGIN, v);
            }
            parts.headers.insert(
                HeaderName::from_static("sec-fetch-site"),
                HeaderValue::from_static("same-origin"),
            );
        }
        let path_and_query = parts
            .uri
            .path_and_query()
            .map(|pq| pq.as_str())
            .unwrap_or("/");
        let target_url = format!("http://{addr}{path_and_query}");
        let Ok(bytes) = axum::body::to_bytes(body, usize::MAX).await else {
            return html_page(
                StatusCode::BAD_GATEWAY,
                &format!("{proc_name} isn\u{2019}t answering on port {proc_port}"),
                "It may still be starting, or it stopped. Its output is in the Logs tab.",
            );
        };
        let mut rb = self.client.request(parts.method, target_url).body(bytes);
        for (k, v) in &parts.headers {
            if k != header::HOST {
                rb = rb.header(k, v);
            }
        }
        if !orig_host.is_empty() {
            rb = rb
                .header(header::HOST, &orig_host)
                .header("x-forwarded-host", &orig_host)
                .header("x-forwarded-proto", "http");
        }
        let resp = match rb.send().await {
            Ok(r) => r,
            Err(_) => {
                return html_page(
                    StatusCode::BAD_GATEWAY,
                    &format!("{proc_name} isn\u{2019}t answering on port {proc_port}"),
                    "It may still be starting, or it stopped. Its output is in the Logs tab.",
                );
            }
        };
        let status = resp.status();
        let mut out_headers = HeaderMap::new();
        for (k, v) in resp.headers() {
            if k == header::SET_COOKIE
                && let Ok(s) = v.to_str()
                && s.split('=').next().map(str::trim) == Some(SESSION_COOKIE)
            {
                continue;
            }
            if k == header::X_FRAME_OPTIONS {
                continue;
            }
            if k == header::CONTENT_SECURITY_POLICY
                && let Ok(csp) = v.to_str()
            {
                let cleaned = without_frame_ancestors(csp);
                if !cleaned.is_empty()
                    && let Ok(hv) = HeaderValue::from_str(&cleaned)
                {
                    out_headers.append(k.clone(), hv);
                }
                continue;
            }
            out_headers.append(k.clone(), v.clone());
        }
        if !out_headers.contains_key("x-request-id")
            && let Ok(v) = HeaderValue::from_str(&req_id)
        {
            out_headers.insert(HeaderName::from_static("x-request-id"), v);
        }
        let out_body = if frame && should_inject_probe(&out_headers) {
            match resp.bytes().await {
                Ok(b) => {
                    let injected = inject_probe_bytes(&b);
                    out_headers.remove(header::ETAG);
                    if let Ok(v) = HeaderValue::from_str(&injected.len().to_string()) {
                        out_headers.insert(header::CONTENT_LENGTH, v);
                    }
                    Body::from(injected)
                }
                Err(_) => Body::empty(),
            }
        } else {
            Body::from_stream(resp.bytes_stream())
        };
        if vesper {
            clear_cors(&mut out_headers);
            set_cors(&mut out_headers, origin);
            let mut names: Vec<String> =
                out_headers.keys().map(|k| k.as_str().to_string()).collect();
            names.sort();
            names.dedup();
            if let Ok(v) = HeaderValue::from_str(&names.join(", ")) {
                out_headers.insert(header::ACCESS_CONTROL_EXPOSE_HEADERS, v);
            }
        }
        let mut builder = Response::builder().status(status);
        if let Some(h) = builder.headers_mut() {
            *h = out_headers;
        }
        builder
            .body(out_body)
            .unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response())
    }
}

#[derive(Default)]
struct PlaygroundHostState {
    free: Vec<u16>,
    ports: HashMap<Uuid, u16>,
    busy: HashSet<Uuid>,
}

/// What a runner process holds of the playgrounds it serves.
pub struct PlaygroundHost {
    gateway: Arc<PlaygroundGateway>,
    st: StdMutex<PlaygroundHostState>,
}

impl PlaygroundHost {
    pub fn new(gateway: Arc<PlaygroundGateway>, free: Vec<u16>) -> Self {
        PlaygroundHost {
            gateway,
            st: StdMutex::new(PlaygroundHostState {
                free,
                ports: HashMap::new(),
                busy: HashSet::new(),
            }),
        }
    }

    pub fn gateway(&self) -> &Arc<PlaygroundGateway> {
        &self.gateway
    }

    /// Acquires (or reuses) a gateway port for `key` and registers a custom
    /// [`axum::Router`] on it.
    pub fn acquire_port(&self, key: Uuid, handler: Router) -> Option<u16> {
        if let Some(port) = self.port(key) {
            self.gateway.register_custom_handler(port, handler);
            return Some(port);
        }
        let port = self.take(key)?;
        self.done(key);
        self.gateway.register_custom_handler(port, handler);
        Some(port)
    }

    /// Unregisters the custom handler and releases the gateway port held by `key`.
    pub fn release_port(&self, key: Uuid) {
        if let Some(port) = self.port(key) {
            self.gateway.unregister_custom_handler(port);
            self.release(key);
        }
    }
}

impl PlaygroundHost {
    pub fn register_custom_handler(&self, port: u16, handler: Router) {
        self.gateway.register_custom_handler(port, handler);
    }

    pub fn unregister_custom_handler(&self, port: u16) {
        self.gateway.unregister_custom_handler(port);
    }

    pub(crate) fn take(&self, id: Uuid) -> Option<u16> {
        let mut st = self.st.lock().unwrap_or_else(|e| e.into_inner());
        if st.free.is_empty() {
            return None;
        }
        let port = st.free.remove(0);
        st.ports.insert(id, port);
        st.busy.insert(id);
        Some(port)
    }

    /// Gives a playground's port back; it isn't busy any more.
    pub(crate) fn release(&self, id: Uuid) {
        let mut st = self.st.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(port) = st.ports.remove(&id) {
            self.gateway.stop(port);
            st.free.push(port);
        }
        st.busy.remove(&id);
    }

    /// Marks a held playground busy unless it already is.
    pub(crate) fn claim(&self, id: Uuid) -> bool {
        let mut st = self.st.lock().unwrap_or_else(|e| e.into_inner());
        if !st.ports.contains_key(&id) || st.busy.contains(&id) {
            return false;
        }
        st.busy.insert(id);
        true
    }

    pub(crate) fn done(&self, id: Uuid) {
        self.st
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .busy
            .remove(&id);
    }

    pub(crate) fn port(&self, id: Uuid) -> Option<u16> {
        self.st
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .ports
            .get(&id)
            .copied()
    }

    fn held_snapshot(&self) -> HashMap<Uuid, u16> {
        self.st
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .ports
            .clone()
    }
}

/// Validates a [`PlaygroundSpec`] and fills its defaults (the catch-all `"/"` route).
pub fn validate_playground_spec(s: &mut PlaygroundSpec) -> Result<(), String> {
    if !s.directory.is_empty() && s.directory != "." && !relative_path(&s.directory) {
        return Err("playground: directory must stay inside the workspace".into());
    }
    if let Err(err) = vesper_harness::agentdef::validate_services(&mut s.services) {
        return Err(format!("playground: {err}"));
    }
    let mut names: HashMap<String, &'static str> = HashMap::new();
    for svc in &s.services {
        names.insert(svc.name.clone(), "service");
    }
    if s.processes.is_empty() || s.processes.len() > MAX_PROCESSES {
        return Err(format!(
            "playground: declare 1 to {MAX_PROCESSES} processes"
        ));
    }
    for p in &mut s.processes {
        p.name = p.name.trim().to_string();
        p.command = p.command.trim().to_string();
        p.dir = p.dir.trim().to_string();
        if !NAME_RE.is_match(&p.name) || RESERVED_NAMES.contains(&p.name.as_str()) {
            return Err(format!(
                "playground: process name {:?} must be lowercase letters, digits, - or _, and not {}",
                p.name,
                RESERVED_NAMES.join(", ")
            ));
        }
        if let Some(kind) = names.get(&p.name) {
            return Err(format!(
                "playground: process {:?} has the same name as a {kind}",
                p.name
            ));
        }
        names.insert(
            p.name.clone(),
            if p.background() { "process" } else { "served" },
        );
        if p.command.is_empty() || p.command.len() > MAX_COMMAND {
            return Err(format!(
                "playground: process {:?} needs a command of at most {MAX_COMMAND} characters",
                p.name
            ));
        }
        if !p.dir.is_empty() && !relative_path(&p.dir) {
            return Err(format!(
                "playground: process {:?}: dir {:?} must be a path inside the workspace",
                p.name, p.dir
            ));
        }
        valid_env(&format!("process {}", p.name), &p.env)?;
    }
    if s.setup.len() > MAX_SETUP {
        return Err(format!("playground: at most {MAX_SETUP} setup commands"));
    }
    for (i, c) in s.setup.iter_mut().enumerate() {
        let trimmed = c.trim().to_string();
        if trimmed.is_empty() || trimmed.len() > MAX_COMMAND {
            return Err(format!(
                "playground: setup command {} must be 1 to {MAX_COMMAND} characters",
                i + 1
            ));
        }
        *c = trimmed;
    }
    valid_env("env", &s.env)?;
    if s.routes.len() > MAX_ROUTES {
        return Err(format!("playground: at most {MAX_ROUTES} routes"));
    }
    let mut seen: HashSet<String> = HashSet::new();
    for r in &mut s.routes {
        let raw = r.path.trim().to_string();
        r.path = if raw.len() > 1 {
            raw.trim_end_matches('/').to_string()
        } else {
            raw.clone()
        };
        if !r.path.starts_with('/') || path_clean(&r.path) != r.path {
            return Err(format!(
                "playground: route {raw:?} must be a clean path starting with /"
            ));
        }
        if under(&r.path, RESERVED_PREFIX) {
            return Err(format!(
                "playground: route {:?}: {RESERVED_PREFIX} is the playground's own",
                r.path
            ));
        }
        match names.get(&r.process).copied() {
            Some("served") => {}
            Some("process") => {
                return Err(format!(
                    "playground: route {:?} goes to {:?}, which has no port",
                    r.path, r.process
                ));
            }
            _ => {
                return Err(format!(
                    "playground: route {:?} goes to {:?}, which isn't a process",
                    r.path, r.process
                ));
            }
        }
        if !seen.insert(r.path.clone()) {
            return Err(format!("playground: two routes for {:?}", r.path));
        }
    }
    let Some(first_served) = s.processes.iter().find(|p| !p.background()) else {
        return Err("playground: at least one process needs a port to serve".into());
    };
    if !seen.contains("/") {
        s.routes.push(PlaygroundRoute {
            path: "/".into(),
            process: first_served.name.clone(),
        });
    }
    s.openapi = s.openapi.trim().to_string();
    if !s.openapi.is_empty() {
        let lower = s.openapi.to_lowercase();
        let valid_ext =
            lower.ends_with(".yaml") || lower.ends_with(".yml") || lower.ends_with(".json");
        if !relative_path(&s.openapi) || !valid_ext {
            return Err(format!(
                "playground: openapi {:?} must be a .yaml, .yml or .json file inside the workspace",
                s.openapi
            ));
        }
    }
    s.openapi_commit = s.openapi_commit.trim().to_string();
    if !s.openapi_commit.is_empty() && !COMMIT_RE.is_match(&s.openapi_commit) {
        return Err(format!(
            "playground: openapi_commit {:?} must be a commit hash",
            s.openapi_commit
        ));
    }
    if (s.openapi_inferred || !s.openapi_commit.is_empty()) && s.openapi.is_empty() {
        return Err("playground: an inferred document needs its openapi path".into());
    }
    if !s.nix_packages.is_empty() {
        let mut rec = Recipe {
            nix_packages: s.nix_packages.clone(),
            ..Recipe::default()
        };
        if let Err(err) = rec.validate() {
            let msg = err.to_string();
            return Err(format!(
                "playground: {}",
                msg.strip_prefix("test environment: ").unwrap_or(&msg)
            ));
        }
    }
    Ok(())
}

fn valid_env(field: &str, env: &BTreeMap<String, String>) -> Result<(), String> {
    for (k, v) in env {
        if !ENV_NAME_RE.is_match(k) {
            return Err(format!(
                "playground: {field}: {k:?} isn't an environment variable name"
            ));
        }
        let upper = k.to_uppercase();
        if upper.starts_with("VESPER_") || upper.starts_with("LAZYAGENTS_") {
            return Err(format!(
                "playground: {field}: {k} is reserved for the runner"
            ));
        }
        if v.len() > MAX_ENV_VALUE {
            return Err(format!(
                "playground: {field}: {k} is longer than {MAX_ENV_VALUE} characters"
            ));
        }
    }
    Ok(())
}

fn relative_path(p: &str) -> bool {
    !p.is_empty()
        && !p.starts_with('/')
        && path_clean(p) == p
        && p != "."
        && p != ".."
        && !p.starts_with("../")
}

fn under(p: &str, prefix: &str) -> bool {
    if prefix == "/" {
        return true;
    }
    p == prefix || p.strip_prefix(prefix).is_some_and(|r| r.starts_with('/'))
}

/// Logs how long each step of a playground's start took, and the whole start, so a slow one shows
/// where its time went.
pub struct StepTimer {
    now: Box<dyn Fn() -> DateTime<Utc> + Send>,
    emit: Box<dyn FnMut(StepLogEvent) + Send>,
    began: DateTime<Utc>,
    current: String,
    since: DateTime<Utc>,
}

/// One structured log line emitted by [`StepTimer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepLogEvent {
    Step { step: String, took: Duration },
    Started { took: Duration },
    Failed { at: String, took: Duration },
}

impl StepTimer {
    pub fn new(playground: Uuid) -> Self {
        let now_fn = Box::new(Utc::now);
        let began = now_fn();
        let emit = Box::new(move |ev: StepLogEvent| match ev {
            StepLogEvent::Step { step, took } => {
                tracing::info!(%playground, %step, took = %go_duration(took), "playground step");
            }
            StepLogEvent::Started { took } => {
                tracing::info!(%playground, took = %go_duration(took), "playground started");
            }
            StepLogEvent::Failed { at, took } => {
                tracing::info!(%playground, %at, took = %go_duration(took), "playground start failed");
            }
        });
        StepTimer {
            now: now_fn,
            emit,
            began,
            current: String::new(),
            since: began,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_hooks(
        now: Box<dyn Fn() -> DateTime<Utc> + Send>,
        emit: Box<dyn FnMut(StepLogEvent) + Send>,
    ) -> Self {
        let began = now();
        StepTimer {
            now,
            emit,
            began,
            current: String::new(),
            since: began,
        }
    }

    pub fn step(&mut self, name: &str) {
        self.finish_step();
        self.current = name.to_string();
        self.since = (self.now)();
    }

    fn finish_step(&mut self) {
        if !self.current.is_empty() {
            let took = round_ms((self.now)() - self.since);
            let step = std::mem::take(&mut self.current);
            (self.emit)(StepLogEvent::Step { step, took });
        }
    }

    /// Ends the last step and logs the start as a whole.
    pub fn done(&mut self, failed: bool) {
        let failed_at = self.current.clone();
        self.finish_step();
        let took = round_ms((self.now)() - self.began);
        if failed {
            (self.emit)(StepLogEvent::Failed {
                at: failed_at,
                took,
            });
        } else {
            (self.emit)(StepLogEvent::Started { took });
        }
    }
}

fn round_ms(delta: chrono::Duration) -> Duration {
    let ms = delta.num_milliseconds().max(0) as u64;
    Duration::from_millis(ms)
}

impl Runner {
    /// Returns the active [`PlaygroundHost`] once [`Runner::serve_playgrounds`] has bound ports.
    pub fn playground_host(&self) -> Option<Arc<PlaygroundHost>> {
        self.playgrounds
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn playground_backend(&self) -> Option<(Arc<dyn PlaygroundBackend>, Arc<PlaygroundHost>)> {
        let pb = self.caps.playground.clone()?;
        let h = self.playground_host()?;
        Some((pb, h))
    }

    fn playground_idle_ttl(&self) -> Duration {
        if self.cfg.playgrounds.idle_ttl.is_zero() {
            DEFAULT_PLAYGROUND_IDLE_TTL
        } else {
            self.cfg.playgrounds.idle_ttl
        }
    }

    /// Serves the gateway's ports until `ctx` ends, and marks what an earlier runner process of
    /// this install held as stopped. `run` calls it after `recover`.
    pub async fn serve_playgrounds(self: &Arc<Self>, ctx: &Ctx) {
        let Some(pb) = self.caps.playground.clone() else {
            return;
        };
        if self.cfg.playgrounds.ports.is_empty() {
            return;
        }
        let stack = pb.stack_name();
        if let Err(err) = qp::stop_stack_playgrounds(
            &self.pool,
            "Vesper's runner restarted",
            Some(stack.as_str()),
        )
        .await
        {
            tracing::warn!(%err, "playgrounds: mark the previous runner's stopped");
        }
        let gw = Arc::new(PlaygroundGateway::new(
            self.playground_auth.clone(),
            self.cfg.playgrounds.origins.clone(),
            Arc::clone(&pb),
        ));
        let host_addr = if self.cfg.playgrounds.host.is_empty() {
            "0.0.0.0"
        } else {
            self.cfg.playgrounds.host.as_str()
        };
        let mut free = Vec::new();
        for &port in &self.cfg.playgrounds.ports {
            let bind_addr = format!("{host_addr}:{port}");
            let ln = match TcpListener::bind(&bind_addr).await {
                Ok(ln) => ln,
                Err(err) => {
                    tracing::warn!(port, %err, "playgrounds: can't serve port");
                    continue;
                }
            };
            let router = gw.handler(port);
            let cancel = ctx.cancel.clone();
            tokio::spawn(async move {
                let _ = axum::serve(ln, router)
                    .with_graceful_shutdown(async move { cancel.cancelled().await })
                    .await;
            });
            free.push(port);
        }
        if !free.is_empty() {
            let ports_log = free.clone();
            let host = Arc::new(PlaygroundHost::new(gw, free));
            *self.playgrounds.lock().unwrap_or_else(|e| e.into_inner()) = Some(host);
            tracing::info!(ports = ?ports_log, "playgrounds served");
            self.wg.add();
            let r = Arc::clone(self);
            let ctx = ctx.clone();
            tokio::spawn(async move {
                r.pull_playground_images(&ctx, pb.as_ref()).await;
                r.wg.done();
            });
        }
    }

    /// Pulls, in the background, the service images recent playgrounds used that aren't here yet.
    pub async fn pull_playground_images(&self, ctx: &Ctx, pb: &dyn PlaygroundBackend) {
        let images = match qp::recent_playground_images(&self.pool, &pb.stack_name()).await {
            Ok(i) => i,
            Err(err) => {
                if !ctx.is_cancelled() {
                    tracing::warn!(%err, "playgrounds: list recent images");
                }
                return;
            }
        };
        for image in images {
            match pb.pull_missing(&ctx.cancel, &image).await {
                _ if ctx.is_cancelled() => return,
                Err(err) => {
                    tracing::warn!(%image, %err, "playgrounds: pull a recent image");
                }
                Ok(true) => {
                    tracing::info!(%image, "playgrounds: pulled a recent image");
                }
                Ok(false) => {}
            }
        }
    }

    /// Carries out what was asked of held playgrounds, then claims waiting ones whose workspace is
    /// here.
    pub async fn tick_playgrounds(self: &Arc<Self>, ctx: &Ctx) {
        let Some((pb, h)) = self.playground_backend() else {
            return;
        };
        let held = match qp::held_playgrounds(&self.pool, Some(&self.cfg.id)).await {
            Ok(rows) => rows,
            Err(err) => {
                if !ctx.is_cancelled() {
                    tracing::error!(%err, "playgrounds: list held");
                }
                return;
            }
        };
        for pg in held {
            self.refresh_playground_openapi(&h, &pg);
            if pg.action.is_some() && h.claim(pg.id) {
                self.wg.add();
                let r = Arc::clone(self);
                let pb = Arc::clone(&pb);
                let h = Arc::clone(&h);
                let ctx = ctx.clone();
                tokio::spawn(async move {
                    r.playground_action(&ctx, pb.as_ref(), &h, &pg).await;
                    r.wg.done();
                });
            }
        }
        let waiting = match qp::starting_playgrounds(&self.pool).await {
            Ok(rows) => rows,
            Err(err) => {
                if !ctx.is_cancelled() {
                    tracing::error!(%err, "playgrounds: list waiting");
                }
                return;
            }
        };
        for pg in waiting {
            let Some(run_id) = pg.run_id else {
                continue;
            };
            match self
                .backend
                .has_workspace(&ctx.cancel, &run_id.to_string())
                .await
            {
                Ok(true) => {}
                _ => continue,
            }
            let Some(port) = h.take(pg.id) else {
                let msg = format!(
                    "Every playground this runner can serve is in use ({}). Stop one in its chat, then start this one again.",
                    self.cfg.playgrounds.ports.len()
                );
                if let Err(err) = qp::refuse_playground(&self.pool, Some(&msg), pg.id).await
                    && !ctx.is_cancelled()
                {
                    tracing::warn!(playground = %pg.id, %err, "playgrounds: refuse");
                }
                continue;
            };
            let idle_s = (self.playground_idle_ttl().as_secs() as i32).max(1);
            let claim_params = ClaimPlaygroundParams {
                id: pg.id,
                runner_id: Some(self.cfg.id.clone()),
                stack: Some(pb.stack_name()),
                port: Some(i32::from(port)),
                idle_ttl_s: Some(idle_s),
            };
            let claimed = match qp::claim_playground(&self.pool, &claim_params).await {
                Ok(Some(c)) => c,
                Ok(None) => {
                    h.release(pg.id);
                    continue;
                }
                Err(err) => {
                    h.release(pg.id);
                    if !ctx.is_cancelled() {
                        tracing::warn!(playground = %pg.id, %err, "playgrounds: claim");
                    }
                    continue;
                }
            };
            self.wg.add();
            let r = Arc::clone(self);
            let pb = Arc::clone(&pb);
            let h = Arc::clone(&h);
            let ctx = ctx.clone();
            tokio::spawn(async move {
                r.run_playground(&ctx, pb.as_ref(), &h, &claimed, port, false)
                    .await;
                h.done(claimed.id);
                r.wg.done();
            });
        }
    }

    /// Starts a held playground fresh and serves it. `reset` keeps `started_at`
    /// and the branch: only the data is new.
    async fn run_playground(
        &self,
        ctx: &Ctx,
        pb: &dyn PlaygroundBackend,
        h: &PlaygroundHost,
        pg: &Playground,
        port: u16,
        reset: bool,
    ) {
        let mut spec: PlaygroundSpec = match serde_json::from_value(pg.spec.clone()) {
            Ok(s) => s,
            Err(err) => {
                self.fail_playground(ctx, pb, h, pg, err.to_string(), String::new())
                    .await;
                return;
            }
        };
        if let Err(err) = validate_playground_spec(&mut spec) {
            self.fail_playground(ctx, pb, h, pg, err, String::new())
                .await;
            return;
        }
        let Some(run_id) = pg.run_id else {
            self.fail_playground(
                ctx,
                pb,
                h,
                pg,
                "playground has no run workspace".into(),
                String::new(),
            )
            .await;
            return;
        };
        h.gateway.stop(port);
        let timer = Arc::new(StdMutex::new(StepTimer::new(pg.id)));
        let step_cb = {
            let timer = Arc::clone(&timer);
            let pool = self.pool.clone();
            let runner_id = self.cfg.id.clone();
            let pg_id = pg.id;
            let cancel = ctx.cancel.clone();
            move |s: &str| {
                timer.lock().unwrap_or_else(|e| e.into_inner()).step(s);
                let pool = pool.clone();
                let runner_id = runner_id.clone();
                let cancel = cancel.clone();
                let s = s.to_string();
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    handle.spawn(async move {
                        if let Err(err) =
                            qp::set_playground_step(&pool, &s, pg_id, Some(&runner_id)).await
                            && !cancel.is_cancelled()
                        {
                            tracing::warn!(playground = %pg_id, %err, "playgrounds: step");
                        }
                    });
                }
            }
        };
        let pg_run = PlaygroundRun {
            id: pg.id,
            run_id: run_id.to_string(),
            spec: spec.clone(),
        };
        let started = pb.start_playground(&ctx.cancel, pg_run, &step_cb).await;
        timer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .done(started.is_err());
        let addrs = match started {
            Ok(a) => a,
            Err(PlaygroundStartError::Playground(perr)) => {
                self.fail_playground(ctx, pb, h, pg, perr.msg, perr.log)
                    .await;
                return;
            }
            Err(PlaygroundStartError::Other(err)) => {
                self.fail_playground(ctx, pb, h, pg, err.to_string(), String::new())
                    .await;
                return;
            }
        };
        if reset {
            if let Err(err) =
                qp::set_playground_data_reset(&self.pool, pg.id, Some(&self.cfg.id)).await
            {
                tracing::warn!(playground = %pg.id, %err, "playgrounds: mark running");
            }
        } else {
            let branch = self
                .playground_branch_in(ctx, &run_id.to_string(), &spec.directory)
                .await;
            match qp::set_playground_running(&self.pool, &branch, pg.id, Some(&self.cfg.id)).await {
                Ok(Some(_)) => {}
                Ok(None) => {
                    // Stopped or failed by someone else meanwhile.
                    let _ = pb.stop_playground(&ctx.cancel, pg.id).await;
                    h.release(pg.id);
                    return;
                }
                Err(err) => {
                    tracing::warn!(playground = %pg.id, %err, "playgrounds: mark running");
                }
            }
        }
        if !spec.openapi.is_empty() {
            spec.openapi = path_join(&spec.directory, &spec.openapi);
        }
        h.gateway
            .serve(port, LivePlayground::new(pg.id, spec, addrs));
    }

    async fn playground_action(
        &self,
        ctx: &Ctx,
        pb: &dyn PlaygroundBackend,
        h: &PlaygroundHost,
        pg: &Playground,
    ) {
        let Some(action) = pg.action.as_deref() else {
            h.done(pg.id);
            return;
        };
        if action == "stop" {
            self.stop_playground(ctx, pb, h, pg.id, "Stopped").await;
            h.done(pg.id);
            return;
        }
        let Some(port) = h.port(pg.id) else {
            h.done(pg.id);
            return;
        };
        if action == "reset"
            && let Err(err) =
                qp::set_playground_step(&self.pool, "Resetting data", pg.id, Some(&self.cfg.id))
                    .await
            && !ctx.is_cancelled()
        {
            tracing::warn!(playground = %pg.id, %err, "playgrounds: step");
        }
        self.run_playground(ctx, pb, h, pg, port, action == "reset")
            .await;
        if let Err(err) =
            qp::clear_playground_action(&self.pool, pg.id, Some(&self.cfg.id), Some(action)).await
            && !ctx.is_cancelled()
        {
            tracing::warn!(playground = %pg.id, %err, "playgrounds: clear action");
        }
        h.done(pg.id);
    }

    /// Launches (or resets) a chat's playground on behalf of a Node Link `ManageWorkload`
    /// (`vesper app` runs no `Runner::run` loop, so nothing else would start it). Serves the
    /// gateway ports on first use, then runs the same claim/`run_playground` path the legacy
    /// tick used, and returns the gateway port only once the playground is recorded running.
    /// On failure the row is left `failed` with the error (as `fail_playground` does) and
    /// the message is returned. `ctx` must outlive the call: it also owns the port listeners.
    pub async fn launch_playground_for_node(
        self: &Arc<Self>,
        ctx: &Ctx,
        workspace_id: Uuid,
        chat_id: Uuid,
        reset: bool,
    ) -> Result<u16, String> {
        let (pb, h) = self.ensure_playground_host(ctx).await?;
        let pg = qp::get_chat_playground(&self.pool, chat_id, workspace_id)
            .await
            .map_err(|e| format!("load playground: {e}"))?
            .ok_or_else(|| "playground not found".to_owned())?;
        let (pg, port) = if let Some(port) = h.port(pg.id) {
            if !h.claim(pg.id) {
                return Err("playground is busy; try again in a moment".to_owned());
            }
            (pg, port)
        } else {
            if reset {
                return Err("playground isn't running here; start it first".to_owned());
            }
            if pg.state == "running" || (pg.state == "starting" && pg.runner_id.is_some()) {
                return Err("playground is held by another runner".to_owned());
            }
            let Some(run_id) = pg.run_id else {
                return Err("playground has no run workspace".to_owned());
            };
            if pg.state != "starting" {
                qp::restart_stopped_playground(&self.pool, Some(run_id), chat_id, workspace_id)
                    .await
                    .map_err(|e| format!("restart playground: {e}"))?;
            }
            match self
                .backend
                .has_workspace(&ctx.cancel, &run_id.to_string())
                .await
            {
                Ok(true) => {}
                _ => {
                    let msg = "The chat's workspace isn't on this node.".to_owned();
                    let _ = qp::refuse_playground(&self.pool, Some(&msg), pg.id).await;
                    return Err(msg);
                }
            }
            let Some(port) = h.take(pg.id) else {
                let msg = format!(
                    "Every playground this runner can serve is in use ({}). Stop one in its chat, then start this one again.",
                    self.cfg.playgrounds.ports.len()
                );
                let _ = qp::refuse_playground(&self.pool, Some(&msg), pg.id).await;
                return Err(msg);
            };
            let idle_s = (self.playground_idle_ttl().as_secs() as i32).max(1);
            let claim = ClaimPlaygroundParams {
                id: pg.id,
                runner_id: Some(self.cfg.id.clone()),
                stack: Some(pb.stack_name()),
                port: Some(i32::from(port)),
                idle_ttl_s: Some(idle_s),
            };
            match qp::claim_playground(&self.pool, &claim).await {
                Ok(Some(claimed)) => (claimed, port),
                Ok(None) => {
                    h.release(pg.id);
                    return Err("playground changed state while starting".to_owned());
                }
                Err(err) => {
                    h.release(pg.id);
                    return Err(format!("claim playground: {err}"));
                }
            }
        };
        self.run_playground(ctx, pb.as_ref(), &h, &pg, port, reset)
            .await;
        h.done(pg.id);
        match qp::get_chat_playground(&self.pool, chat_id, workspace_id).await {
            Ok(Some(after)) if after.state == "running" => Ok(port),
            Ok(Some(after)) => Err(after
                .error
                .filter(|e| !e.is_empty())
                .unwrap_or_else(|| format!("playground ended up {}", after.state))),
            Ok(None) => Err("playground not found".to_owned()),
            Err(err) => Err(format!("load playground: {err}")),
        }
    }

    /// Stops a chat's playground held by this runner (a node-driven `Stop`): frees its gateway
    /// port, removes its containers and marks it stopped. Nothing held is a no-op.
    pub async fn stop_playground_for_node(
        self: &Arc<Self>,
        ctx: &Ctx,
        workspace_id: Uuid,
        chat_id: Uuid,
    ) -> Result<(), String> {
        let Some((pb, h)) = self.playground_backend() else {
            return Ok(());
        };
        let pg = qp::get_chat_playground(&self.pool, chat_id, workspace_id)
            .await
            .map_err(|e| format!("load playground: {e}"))?;
        if let Some(pg) = pg
            && h.port(pg.id).is_some()
        {
            self.stop_playground(ctx, pb.as_ref(), &h, pg.id, "Stopped")
                .await;
        }
        Ok(())
    }

    /// The backend and host, serving the gateway ports first if nothing has yet.
    async fn ensure_playground_host(
        self: &Arc<Self>,
        ctx: &Ctx,
    ) -> Result<(Arc<dyn PlaygroundBackend>, Arc<PlaygroundHost>), String> {
        if self.caps.playground.is_none() {
            return Err("this node has no playground backend".to_owned());
        }
        let _init = self.playgrounds_init.lock().await;
        if self.playground_host().is_none() {
            self.serve_playgrounds(ctx).await;
        }
        self.playground_backend()
            .ok_or_else(|| "no playground ports are available on this node".to_owned())
    }

    async fn stop_playground(
        &self,
        ctx: &Ctx,
        pb: &dyn PlaygroundBackend,
        h: &PlaygroundHost,
        id: Uuid,
        reason: &str,
    ) {
        if let Some(port) = h.port(id) {
            h.gateway.stop(port);
        }
        if let Err(err) = pb.stop_playground(&ctx.cancel, id).await {
            tracing::warn!(playground = %id, %err, "playgrounds: remove containers");
        }
        if let Err(err) = qp::stop_playground(&self.pool, reason, id, Some(&self.cfg.id)).await {
            tracing::warn!(playground = %id, %err, "playgrounds: mark stopped");
        }
        h.release(id);
    }

    async fn fail_playground(
        &self,
        ctx: &Ctx,
        pb: &dyn PlaygroundBackend,
        h: &PlaygroundHost,
        pg: &Playground,
        msg: String,
        log: String,
    ) {
        if let Err(err) = pb.stop_playground(&ctx.cancel, pg.id).await {
            tracing::warn!(playground = %pg.id, %err, "playgrounds: remove containers");
        }
        let p = FailPlaygroundParams {
            id: pg.id,
            runner_id: Some(self.cfg.id.clone()),
            error: Some(msg),
            error_log: log,
        };
        if let Err(err) = qp::fail_playground(&self.pool, &p).await {
            tracing::warn!(playground = %pg.id, %err, "playgrounds: mark failed");
        }
        h.release(pg.id);
    }

    async fn playground_branch_in(&self, ctx: &Ctx, run_id: &str, dir: &str) -> String {
        let rel = path_join(dir, ".git/HEAD");
        let Ok((mut rc, _)) = self
            .backend
            .open_workspace_file(&ctx.cancel, run_id, &rel, 1024)
            .await
        else {
            return String::new();
        };
        let mut buf = Vec::new();
        let _ = (&mut rc).take(1024).read_to_end(&mut buf).await;
        let text = String::from_utf8_lossy(&buf);
        text.trim()
            .strip_prefix("ref: refs/heads/")
            .unwrap_or("")
            .to_string()
    }

    /// Records when each served playground was last used, stops those idle past the TTL, and
    /// removes containers of playgrounds this process doesn't hold.
    pub async fn sweep_playgrounds(&self, ctx: &Ctx) {
        let Some((pb, h)) = self.playground_backend() else {
            return;
        };
        let ttl = self.playground_idle_ttl();
        let held = h.held_snapshot();
        for (&id, &port) in &held {
            let Some(live) = h.gateway.serving(port) else {
                continue; // still starting
            };
            if live.id != id {
                continue;
            }
            let used = live.last_used();
            if let Err(err) = qp::touch_playgrounds(&self.pool, Some(used), &[id]).await
                && !ctx.is_cancelled()
            {
                tracing::warn!(playground = %id, %err, "playgrounds: record use");
            }
            let idle_for = (Utc::now() - used).to_std().unwrap_or(Duration::ZERO);
            if idle_for > ttl && h.claim(id) {
                let mins = (ttl.as_secs() / 60).max(1);
                let reason = format!("Stopped after {mins} min unused");
                self.stop_playground(ctx, pb.as_ref(), &h, id, &reason)
                    .await;
            }
        }
        let Ok(running) = pb.running_playgrounds(&ctx.cancel).await else {
            return;
        };
        for id in running {
            if !held.contains_key(&id)
                && let Err(err) = pb.stop_playground(&ctx.cancel, id).await
            {
                tracing::warn!(playground = %id, %err, "playgrounds: remove orphan");
            }
        }
    }

    fn refresh_playground_openapi(&self, h: &PlaygroundHost, pg: &Playground) {
        let Some(port) = h.port(pg.id) else {
            return;
        };
        let Some(live) = h.gateway.serving(port) else {
            return;
        };
        if live.id != pg.id {
            return;
        }
        let Ok(mut spec) = serde_json::from_value::<PlaygroundSpec>(pg.spec.clone()) else {
            return;
        };
        if !spec.openapi.is_empty() {
            spec.openapi = path_join(&spec.directory, &spec.openapi);
        }
        let new_ref = OpenApiRef {
            path: spec.openapi,
            inferred: spec.openapi_inferred,
            commit: spec.openapi_commit,
        };
        if new_ref != live.open_api() {
            live.set_open_api(new_ref);
        }
    }

    /// Puts a chat's turn on its running playground's network, injecting `PLAYGROUND_URL`,
    /// `PLAYGROUND_TOKEN` and `PLAYGROUND_ENTER_URL` into `env` and redacting `PLAYGROUND_TOKEN`
    /// via `sensitive`.
    pub async fn turn_playground(
        &self,
        _ctx: &Ctx,
        c: &RunCtx,
        env: &mut HashMap<String, String>,
        sensitive: &mut HashMap<String, String>,
    ) -> Vec<String> {
        let Some((pb, h)) = self.playground_backend() else {
            return Vec::new();
        };
        if c.run.purpose != PURPOSE_CHAT {
            return Vec::new();
        }
        let pgs = match qp::playgrounds_for_run(&self.pool, Some(c.run.id)).await {
            Ok(p) => p,
            Err(err) => {
                tracing::warn!(run = %c.run.id, %err, "playgrounds: for the turn");
                return Vec::new();
            }
        };
        for pg in pgs {
            let Some(port) = h.port(pg.id) else {
                continue;
            };
            if pg.state != "running" {
                continue;
            }
            let Some(live) = h.gateway.serving(port) else {
                continue;
            };
            if live.id != pg.id {
                continue;
            }
            let base = format!("http://{PLAYGROUND_HOST}:{port}");
            env.insert("PLAYGROUND_URL".into(), base.clone());
            env.insert("PLAYGROUND_TOKEN".into(), live.token.clone());
            env.insert(
                "PLAYGROUND_ENTER_URL".into(),
                format!("{base}{RESERVED_PREFIX}/enter?token={}", live.token),
            );
            sensitive.insert("PLAYGROUND_TOKEN".into(), live.token.clone());
            return vec![pb.playground_network(pg.id)];
        }
        Vec::new()
    }

    /// Stops the playgrounds running a workspace about to be removed.
    pub async fn stop_run_playgrounds(&self, ctx: &Ctx, run_id: Uuid) {
        let Some((pb, h)) = self.playground_backend() else {
            return;
        };
        let Ok(pgs) = qp::playgrounds_for_run(&self.pool, Some(run_id)).await else {
            return;
        };
        for pg in pgs {
            if h.port(pg.id).is_some() {
                self.stop_playground(
                    ctx,
                    pb.as_ref(),
                    &h,
                    pg.id,
                    "The chat went idle and its workspace was cleaned up",
                )
                .await;
            }
        }
    }
}

// --- Gateway helpers ---

fn random_hex(n_bytes: usize) -> String {
    let mut b = vec![0u8; n_bytes];
    rand::rng().fill_bytes(&mut b);
    hex::encode(b)
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    for line in headers.get_all(header::COOKIE) {
        let Ok(s) = line.to_str() else { continue };
        for part in s.split(';') {
            let trimmed = part.trim();
            if let Some((k, v)) = trimmed.split_once('=')
                && k.trim() == name
            {
                return Some(v.trim().to_string());
            }
        }
    }
    None
}

fn strip_cookies(headers: &mut HeaderMap, names: &[&str]) {
    let mut kept = Vec::new();
    for line in headers.get_all(header::COOKIE) {
        let Ok(s) = line.to_str() else { continue };
        let mut parts = Vec::new();
        for part in s.split(';') {
            let trimmed = part.trim();
            if trimmed.is_empty() {
                continue;
            }
            let name = trimmed.split('=').next().unwrap_or("").trim();
            if !names.contains(&name) {
                parts.push(trimmed.to_string());
            }
        }
        if !parts.is_empty() {
            kept.push(parts.join("; "));
        }
    }
    headers.remove(header::COOKIE);
    if !kept.is_empty()
        && let Ok(v) = HeaderValue::from_str(&kept.join("; "))
    {
        headers.insert(header::COOKIE, v);
    }
}

fn query_param(query: &str, name: &str) -> Option<String> {
    for pair in query.split('&') {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        if k == name {
            let plus_as_space = v.replace('+', " ");
            return Some(
                percent_decode_str(&plus_as_space)
                    .decode_utf8_lossy()
                    .into_owned(),
            );
        }
    }
    None
}

fn set_cors(h: &mut HeaderMap, origin: &str) {
    if let Ok(v) = HeaderValue::from_str(origin) {
        h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, v);
    }
    h.insert(
        header::ACCESS_CONTROL_ALLOW_CREDENTIALS,
        HeaderValue::from_static("true"),
    );
    h.append(header::VARY, HeaderValue::from_static("Origin"));
}

fn clear_cors(h: &mut HeaderMap) {
    let to_remove: Vec<HeaderName> = h
        .keys()
        .filter(|k| k.as_str().starts_with("access-control-"))
        .cloned()
        .collect();
    for k in to_remove {
        h.remove(k);
    }
}

fn without_frame_ancestors(csp: &str) -> String {
    let kept: Vec<&str> = csp
        .split(';')
        .map(str::trim)
        .filter(|d| !d.is_empty() && !d.to_lowercase().starts_with("frame-ancestors"))
        .collect();
    kept.join("; ")
}

fn should_inject_probe(headers: &HeaderMap) -> bool {
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_lowercase();
    if !ct.starts_with("text/html") {
        return false;
    }
    if headers.contains_key(header::CONTENT_ENCODING) {
        return false;
    }
    if let Some(len) = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<usize>().ok())
        && len > MAX_PROBED_PAGE
    {
        return false;
    }
    true
}

fn inject_probe_bytes(body: &[u8]) -> Vec<u8> {
    if body.len() > MAX_PROBED_PAGE {
        return body.to_vec();
    }
    let probe_tag = format!("<script src=\"{RESERVED_PREFIX}/probe.js\"></script>");
    let text = String::from_utf8_lossy(body);
    if let Some(m) = HEAD_TAG_RE.find(&text) {
        let mut out = Vec::with_capacity(body.len() + probe_tag.len());
        out.extend_from_slice(&text.as_bytes()[..m.end()]);
        out.extend_from_slice(probe_tag.as_bytes());
        out.extend_from_slice(&text.as_bytes()[m.end()..]);
        out
    } else {
        let mut out = Vec::with_capacity(body.len() + probe_tag.len());
        out.extend_from_slice(probe_tag.as_bytes());
        out.extend_from_slice(body);
        out
    }
}

fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

fn html_page(status: StatusCode, title: &str, detail: &str) -> Response {
    let mut body = String::new();
    let t = html_escape(title);
    let d = html_escape(detail);
    let _ = write!(
        body,
        "<!doctype html><meta charset=\"utf-8\"><title>{t}</title>\
         <body style=\"font:14px/1.5 system-ui,sans-serif;margin:0;display:grid;place-items:center;min-height:100vh;background:#0E0D15;color:#EEEDF3\">\
         <div style=\"max-width:420px;padding:24px;text-align:center\">\
         <h1 style=\"font-size:16px;margin:0 0 8px\">{t}</h1>\
         <p style=\"margin:0;color:#A4A1B3\">{d}</p></div>"
    );
    (
        status,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        body,
    )
        .into_response()
}

fn json_error(status: StatusCode, msg: &str, mut headers: HeaderMap) -> Response {
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    let body = serde_json::json!({"message": msg}).to_string();
    (status, headers, body).into_response()
}

/// Turns an OpenAPI document in YAML or JSON into JSON.
pub fn spec_json(b: &[u8]) -> Result<Vec<u8>, String> {
    if b.len() > MAX_SPEC_BYTES {
        return Err(format!("larger than {} MB", MAX_SPEC_BYTES >> 20));
    }
    let val: serde_yaml::Value = serde_yaml::from_slice(b).map_err(|e| e.to_string())?;
    let json = yaml_to_json(val);
    if !json.is_object() {
        return Err("not an object".into());
    }
    serde_json::to_vec(&json).map_err(|e| e.to_string())
}

fn yaml_to_json(v: serde_yaml::Value) -> serde_json::Value {
    match v {
        serde_yaml::Value::Null => serde_json::Value::Null,
        serde_yaml::Value::Bool(b) => serde_json::Value::Bool(b),
        serde_yaml::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                serde_json::Value::Number(i.into())
            } else if let Some(u) = n.as_u64() {
                serde_json::Value::Number(u.into())
            } else if let Some(f) = n.as_f64() {
                serde_json::Number::from_f64(f)
                    .map_or(serde_json::Value::Null, serde_json::Value::Number)
            } else {
                serde_json::Value::Null
            }
        }
        serde_yaml::Value::String(s) => serde_json::Value::String(s),
        serde_yaml::Value::Sequence(seq) => {
            serde_json::Value::Array(seq.into_iter().map(yaml_to_json).collect())
        }
        serde_yaml::Value::Mapping(map) => {
            let mut obj = serde_json::Map::with_capacity(map.len());
            for (k, val) in map {
                let key = match k {
                    serde_yaml::Value::String(s) => s,
                    serde_yaml::Value::Number(n) => n.to_string(),
                    serde_yaml::Value::Bool(b) => b.to_string(),
                    serde_yaml::Value::Null => "null".into(),
                    other => serde_yaml::to_string(&other)
                        .unwrap_or_default()
                        .trim()
                        .to_string(),
                };
                obj.insert(key, yaml_to_json(val));
            }
            serde_json::Value::Object(obj)
        }
        serde_yaml::Value::Tagged(t) => yaml_to_json(t.value),
    }
}

fn looks_like_spec(doc: &[u8]) -> bool {
    #[derive(serde::Deserialize)]
    struct Head {
        #[serde(default)]
        openapi: String,
        #[serde(default)]
        swagger: String,
        #[serde(default)]
        paths: Option<serde_json::Value>,
    }
    let Ok(h) = serde_json::from_slice::<Head>(doc) else {
        return false;
    };
    (!h.openapi.is_empty() || !h.swagger.is_empty()) && h.paths.is_some_and(|p| !p.is_null())
}

const PROBE_SCRIPT: &str = r#"(() => {
  if (window.top === window || window.__vesperProbe) return;
  window.__vesperProbe = true;
  const origins = %ORIGINS%;
  const send = (m) => { for (const o of origins) { try { parent.postMessage(Object.assign({ vesperProbe: 1 }, m), o); } catch (_) {} } };
  const clip = (s) => { s = String(s); return s.length > 2000 ? s.slice(0, 2000) + "…" : s; };
  const fmt = (v) => {
    if (v instanceof Error) return clip(v.stack ? v.stack.split("\n").slice(0, 3).join("\n") : v.message);
    if (typeof v === "string") return clip(v);
    try { return clip(JSON.stringify(v)); } catch (_) { return clip(v); }
  };
  const where = () => send({ type: "location", path: location.pathname + location.search + location.hash, title: document.title });
  for (const m of ["pushState", "replaceState"]) {
    const orig = history[m];
    history[m] = function () { const r = orig.apply(this, arguments); where(); return r; };
  }
  addEventListener("popstate", where);
  addEventListener("hashchange", where);
  if (document.readyState === "loading") addEventListener("DOMContentLoaded", where); else where();
  const err = console.error;
  console.error = function () { send({ type: "console", text: Array.from(arguments).map(fmt).join(" ") }); return err.apply(this, arguments); };
  addEventListener("error", (e) => { if (e.message) send({ type: "console", text: clip(e.message + (e.filename ? " (" + e.filename + ":" + e.lineno + ")" : "")) }); });
  addEventListener("unhandledrejection", (e) => send({ type: "console", text: "Unhandled rejection: " + fmt(e.reason) }));
  const failed = (method, url, status, id, error) => send({ type: "request", method: String(method || "GET").toUpperCase(), url: clip(url), status, id: id || "", error: error || "" });
  const f = window.fetch;
  if (f) window.fetch = async function (input, init) {
    const method = (init && init.method) || (input && input.method) || "GET";
    const url = (input && input.url) || String(input);
    try {
      const r = await f.apply(this, arguments);
      if (r.status >= 400) failed(method, url, r.status, r.headers.get("X-Request-Id"));
      return r;
    } catch (e) { failed(method, url, 0, "", fmt(e)); throw e; }
  };
  const open = XMLHttpRequest.prototype.open;
  XMLHttpRequest.prototype.open = function (method, url) {
    this.addEventListener("loadend", () => { if (this.status === 0 || this.status >= 400) failed(method, url, this.status, this.getResponseHeader("X-Request-Id"), this.status === 0 ? "network error" : ""); });
    return open.apply(this, arguments);
  };
  addEventListener("message", (e) => {
    if (!origins.includes(e.origin) || !e.data || !e.data.vesperProbe) return;
    if (e.data.type === "back") history.back();
    if (e.data.type === "forward") history.forward();
  });
})();
"#;

#[cfg(test)]
#[path = "playgrounds_tests.rs"]
mod tests;
