//! Playground gateway, ported from `server/internal/playground/gateway.go`.
//!
//! Stays HTTP-framework-agnostic via [`GatewayRequest`] / [`GatewayResponse`]
//! so `vesper-http` can bridge it onto Axum/Hyper without coupling `vesper-dev`
//! to an HTTP server crate.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Utc};
use rand::RngCore as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::Mutex as AsyncMutex;
use uuid::Uuid;
use vesper_core::auth::SESSION_COOKIE;

use super::probe::{MAX_PROBED_PAGE, inject_probe_bytes, render_probe_script};
use super::spec::{RESERVED_PREFIX, Spec, under};

/// Bounds how long a signed-out browser keeps reaching a playground; spares
/// the database a lookup for every asset an app loads.
const SESSION_CACHE_TTL: Duration = Duration::from_secs(30);

/// Bounds an OpenAPI document the gateway reads.
pub const MAX_SPEC_BYTES: usize = 8 << 20;

/// Bounds the history a Logs request starts with.
const MAX_LOG_TAIL: usize = 2000;

/// How long the gateway trusts what it found on the app.
const SERVED_SPEC_TTL: Duration = Duration::from_secs(30);

/// Where apps commonly serve their OpenAPI document.
pub const WELL_KNOWN_SPEC_PATHS: [&str; 7] = [
    "/openapi.json",
    "/openapi.yaml",
    "/swagger.json",
    "/v3/api-docs",
    "/api/openapi.json",
    "/docs/openapi.json",
    "/swagger/v1/swagger.json",
];

/// Header carrying a playground's agent token.
pub const AGENT_HEADER: &str = "X-Vesper-Playground-Token";

/// Cookie carrying a playground's agent token.
pub const AGENT_COOKIE: &str = "vesper_playground";

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// One line a playground's container wrote.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogLine {
    #[serde(rename = "t")]
    pub time: DateTime<Utc>,
    pub source: String,
    pub stream: String,
    pub text: String,
}

/// Errors returned by [`Backend`] or [`Gateway`] helpers.
#[derive(Debug, thiserror::Error)]
pub enum GatewayError {
    #[error("{0}")]
    Message(String),
    #[error(transparent)]
    Reqwest(#[from] reqwest::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Yaml(#[from] serde_yaml::Error),
}

/// What the gateway needs from whoever runs the containers.
pub trait Backend: Send + Sync {
    /// Reads a workspace-relative file as the playground sees it.
    fn read_file(&self, id: Uuid, path: &str) -> BoxFuture<'_, Result<Vec<u8>, GatewayError>>;

    /// Collects the last `tail` lines of every container, oldest first.
    fn logs(
        &self,
        id: Uuid,
        tail: usize,
        follow: bool,
    ) -> BoxFuture<'_, Result<Vec<LogLine>, GatewayError>>;
}

/// Session validation callback injected by the HTTP layer.
pub trait SessionValidator: Send + Sync {
    fn validate(&self, token: &str) -> BoxFuture<'_, Result<bool, GatewayError>>;
}

/// Optional custom handler attached to a gateway port (e.g. dev-workspace PTY).
pub trait CustomHandler: Send + Sync {
    fn handle(&self, req: GatewayRequest) -> BoxFuture<'_, GatewayResponse>;
}

/// The document the API tab falls back to when the app serves none.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OpenAPIRef {
    pub path: String,
    pub inferred: bool,
    pub commit: String,
}

#[derive(Debug, Default)]
struct ServedSpec {
    at: Option<Instant>,
    path: String,
}

/// A running playground the gateway serves.
pub struct Live {
    pub id: Uuid,
    pub spec: Spec,
    /// Where each process listens, as the runner reaches it.
    pub addrs: HashMap<String, String>,
    /// Admits the agent's own requests in place of a Vesper session.
    pub token: String,
    last_used_nanos: AtomicI64,
    openapi: RwLock<OpenAPIRef>,
    served: AsyncMutex<ServedSpec>,
}

impl Live {
    pub fn new(id: Uuid, spec: Spec, addrs: HashMap<String, String>, token: String) -> Self {
        let token = if token.is_empty() {
            random_hex(24)
        } else {
            token
        };
        let initial_ref = OpenAPIRef {
            path: spec.openapi.clone(),
            inferred: spec.openapi_inferred,
            commit: spec.openapi_commit.clone(),
        };
        Self {
            id,
            spec,
            addrs,
            token,
            last_used_nanos: AtomicI64::new(now_nanos()),
            openapi: RwLock::new(initial_ref),
            served: AsyncMutex::new(ServedSpec::default()),
        }
    }

    pub fn openapi(&self) -> OpenAPIRef {
        self.openapi.read().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn set_openapi(&self, r: OpenAPIRef) {
        if let Ok(mut g) = self.openapi.write() {
            *g = r;
        }
    }

    pub fn last_used(&self) -> DateTime<Utc> {
        let nanos = self.last_used_nanos.load(Ordering::Relaxed);
        DateTime::from_timestamp_nanos(nanos)
    }

    fn touch(&self) {
        self.last_used_nanos.store(now_nanos(), Ordering::Relaxed);
    }

    fn is_agent(&self, req: &GatewayRequest) -> bool {
        let mut tok = req.header(AGENT_HEADER).unwrap_or_default().to_owned();
        if tok.is_empty()
            && let Some(c) = req.cookie(AGENT_COOKIE)
        {
            tok = c;
        }
        !tok.is_empty() && constant_time_eq(tok.as_bytes(), self.token.as_bytes())
    }
}

/// Framework-agnostic HTTP request handled by [`Gateway`].
#[derive(Debug, Clone, Default)]
pub struct GatewayRequest {
    pub method: String,
    pub path: String,
    pub query: String,
    pub host: String,
    pub is_tls: bool,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl GatewayRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn header_values(&self, name: &str) -> Vec<&str> {
        self.headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
            .collect()
    }

    pub fn cookie(&self, name: &str) -> Option<String> {
        for line in self.header_values("Cookie") {
            for part in line.split(';') {
                let part = part.trim();
                if let Some((k, v)) = part.split_once('=')
                    && k.trim() == name
                {
                    return Some(v.trim().to_owned());
                }
            }
        }
        None
    }

    pub fn query_param(&self, key: &str) -> Option<String> {
        for (k, v) in url::form_urlencoded::parse(self.query.as_bytes()) {
            if k == key {
                return Some(v.into_owned());
            }
        }
        None
    }
}

/// Framework-agnostic HTTP response returned by [`Gateway`].
#[derive(Debug, Clone, Default)]
pub struct GatewayResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl GatewayResponse {
    pub fn new(status: u16) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn header_values(&self, name: &str) -> Vec<&str> {
        self.headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
            .collect()
    }

    pub fn set_header(&mut self, name: impl Into<String>, value: impl Into<String>) {
        let name = name.into();
        self.headers.retain(|(k, _)| !k.eq_ignore_ascii_case(&name));
        self.headers.push((name, value.into()));
    }

    pub fn add_header(&mut self, name: impl Into<String>, value: impl Into<String>) {
        self.headers.push((name.into(), value.into()));
    }

    pub fn del_header(&mut self, name: &str) {
        self.headers.retain(|(k, _)| !k.eq_ignore_ascii_case(name));
    }
}

/// Routes each port's requests to the playground served on it.
pub struct Gateway {
    pub session: Option<Arc<dyn SessionValidator>>,
    pub origins: Vec<String>,
    pub backend: Option<Arc<dyn Backend>>,
    live: RwLock<HashMap<u16, Arc<Live>>>,
    custom: RwLock<HashMap<u16, Arc<dyn CustomHandler>>>,
    sessions: RwLock<HashMap<[u8; 32], Instant>>,
    direct_client: reqwest::Client,
}

impl Gateway {
    pub fn new(
        session: Option<Arc<dyn SessionValidator>>,
        origins: Vec<String>,
        backend: Option<Arc<dyn Backend>>,
    ) -> Self {
        // Direct HTTP client: never consult HTTP_PROXY/HTTPS_PROXY and never
        // follow redirects from guest processes (prevents SSRF).
        let direct_client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            session,
            origins,
            backend,
            live: RwLock::new(HashMap::new()),
            custom: RwLock::new(HashMap::new()),
            sessions: RwLock::new(HashMap::new()),
            direct_client,
        }
    }

    /// Starts routing `port`'s requests to `p`, replacing what it served.
    pub fn serve(&self, port: u16, p: Arc<Live>) {
        p.touch();
        if let Ok(mut guard) = self.live.write() {
            guard.insert(port, p);
        }
    }

    /// Stops serving `port`.
    pub fn stop(&self, port: u16) {
        if let Ok(mut guard) = self.live.write() {
            guard.remove(&port);
        }
    }

    /// Returns the playground on `port`, or `None`.
    pub fn serving(&self, port: u16) -> Option<Arc<Live>> {
        self.live.read().ok().and_then(|g| g.get(&port).cloned())
    }

    pub fn register_custom_handler(&self, port: u16, h: Arc<dyn CustomHandler>) {
        if let Ok(mut guard) = self.custom.write() {
            guard.insert(port, h);
        }
    }

    pub fn unregister_custom_handler(&self, port: u16) {
        if let Ok(mut guard) = self.custom.write() {
            guard.remove(&port);
        }
    }

    fn custom_handler(&self, port: u16) -> Option<Arc<dyn CustomHandler>> {
        self.custom.read().ok().and_then(|g| g.get(&port).cloned())
    }

    fn is_vesper_origin(&self, req: &GatewayRequest) -> bool {
        req.header("Origin")
            .is_some_and(|o| !o.is_empty() && self.origins.iter().any(|allowed| allowed == o))
    }

    /// Handles one HTTP request arriving on `port`.
    pub async fn handle(&self, port: u16, req: GatewayRequest) -> GatewayResponse {
        if let Some(ch) = self.custom_handler(port) {
            return ch.handle(req).await;
        }
        let Some(p) = self.serving(port) else {
            return html_page(
                503,
                "No playground is running here",
                "Start it again from its chat in Vesper.",
            );
        };
        if req.path == format!("{RESERVED_PREFIX}/enter") {
            return self.enter(&req, &p);
        }
        let vesper = self.is_vesper_origin(&req);
        let origin = req.header("Origin").unwrap_or_default().to_owned();
        if vesper
            && req.method.eq_ignore_ascii_case("OPTIONS")
            && let Some(acrm) = req.header("Access-Control-Request-Method")
            && !acrm.is_empty()
        {
            let mut res = GatewayResponse::new(204);
            set_cors(&mut res, &origin);
            res.set_header("Access-Control-Allow-Methods", acrm);
            if let Some(acrh) = req.header("Access-Control-Request-Headers")
                && !acrh.is_empty()
            {
                res.set_header("Access-Control-Allow-Headers", acrh);
            }
            res.set_header("Access-Control-Max-Age", "600");
            return res;
        }

        let mut ok = p.is_agent(&req);
        if !ok {
            match self.signed_in(&req).await {
                Ok(v) => ok = v,
                Err(err) => {
                    tracing::error!(error = %err, "playground session check");
                    let mut res = html_page(
                        500,
                        "Couldn’t check your Vesper session",
                        "Try again in a moment.",
                    );
                    if vesper {
                        set_cors(&mut res, &origin);
                    }
                    return res;
                }
            }
        }
        if !ok {
            let mut res = html_page(
                401,
                "Open this playground from Vesper",
                "It’s served only to a browser signed in to Vesper on this host.",
            );
            if vesper {
                set_cors(&mut res, &origin);
            }
            return res;
        }

        p.touch();
        if under(&req.path, RESERVED_PREFIX) {
            let mut res = self.own(&req, &p).await;
            if vesper {
                set_cors(&mut res, &origin);
            }
            return res;
        }

        let Some(proc) = p.spec.route(&req.path) else {
            return html_page(404, "No process serves this path", "");
        };
        let Some(addr) = p.addrs.get(&proc.name) else {
            return html_page(404, "No process serves this path", "");
        };

        let rid = req
            .header("X-Request-Id")
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| random_hex(8));
        let frame = req.method.eq_ignore_ascii_case("GET")
            && req.header("Sec-Fetch-Dest") == Some("iframe");

        self.proxy_request(
            addr, &proc.name, proc.port, &req, vesper, &origin, &rid, frame,
        )
        .await
    }

    async fn signed_in(&self, req: &GatewayRequest) -> Result<bool, GatewayError> {
        let Some(val) = req.cookie(SESSION_COOKIE) else {
            return Ok(false);
        };
        if val.is_empty() {
            return Ok(false);
        }
        let key: [u8; 32] = Sha256::digest(val.as_bytes()).into();
        if let Ok(guard) = self.sessions.read()
            && let Some(until) = guard.get(&key)
            && Instant::now() < *until
        {
            return Ok(true);
        }
        let Some(validator) = &self.session else {
            return Ok(false);
        };
        let ok = validator.validate(&val).await?;
        if !ok {
            if let Ok(mut guard) = self.sessions.write() {
                guard.remove(&key);
            }
            return Ok(false);
        }
        if let Ok(mut guard) = self.sessions.write() {
            guard.insert(key, Instant::now() + SESSION_CACHE_TTL);
        }
        Ok(true)
    }

    #[allow(clippy::too_many_arguments)]
    async fn proxy_request(
        &self,
        addr: &str,
        proc_name: &str,
        proc_port: i32,
        req: &GatewayRequest,
        vesper: bool,
        origin: &str,
        request_id: &str,
        frame: bool,
    ) -> GatewayResponse {
        let mut target_url = format!("http://{addr}{}", req.path);
        if !req.query.is_empty() {
            target_url.push('?');
            target_url.push_str(&req.query);
        }
        let Ok(method) = reqwest::Method::from_bytes(req.method.as_bytes()) else {
            return html_page(400, "Invalid HTTP method", "");
        };
        let mut builder = self.direct_client.request(method, &target_url);

        // Rebuild headers, stripping Vesper's cookies and agent token header.
        let mut out_headers: Vec<(String, String)> = Vec::with_capacity(req.headers.len() + 4);
        for (k, v) in &req.headers {
            if k.eq_ignore_ascii_case("Cookie")
                || k.eq_ignore_ascii_case(AGENT_HEADER)
                || k.eq_ignore_ascii_case("Host")
                || (frame && k.eq_ignore_ascii_case("Accept-Encoding"))
                || (vesper
                    && (k.eq_ignore_ascii_case("Origin")
                        || k.eq_ignore_ascii_case("Sec-Fetch-Site")))
            {
                continue;
            }
            out_headers.push((k.clone(), v.clone()));
        }
        let kept_cookies = strip_cookies(
            &req.header_values("Cookie"),
            &[SESSION_COOKIE, AGENT_COOKIE],
        );
        if let Some(c) = kept_cookies {
            out_headers.push(("Cookie".to_owned(), c));
        }
        if !req.host.is_empty() {
            out_headers.push(("Host".to_owned(), req.host.clone()));
        }
        if !out_headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("X-Request-Id"))
        {
            out_headers.push(("X-Request-Id".to_owned(), request_id.to_owned()));
        }
        if vesper {
            let scheme = if req.is_tls { "https" } else { "http" };
            out_headers.push(("Origin".to_owned(), format!("{scheme}://{}", req.host)));
            out_headers.push(("Sec-Fetch-Site".to_owned(), "same-origin".to_owned()));
        }

        for (k, v) in out_headers {
            builder = builder.header(&k, &v);
        }
        if !req.body.is_empty() {
            builder = builder.body(req.body.clone());
        }

        let upstream_res = match builder.send().await {
            Ok(r) => r,
            Err(_) => {
                return html_page(
                    502,
                    &format!("{proc_name} isn’t answering on port {proc_port}"),
                    "It may still be starting, or it stopped. Its output is in the Logs tab.",
                );
            }
        };

        let mut res = GatewayResponse::new(upstream_res.status().as_u16());
        for (k, v) in upstream_res.headers() {
            let name = k.as_str();
            let val = v.to_str().unwrap_or_default();
            if name.eq_ignore_ascii_case("Set-Cookie") {
                let cookie_name = val.split_once('=').map_or(val, |(n, _)| n).trim();
                if cookie_name == SESSION_COOKIE {
                    continue;
                }
            }
            if name.eq_ignore_ascii_case("X-Frame-Options") {
                continue;
            }
            if name.eq_ignore_ascii_case("Content-Security-Policy") {
                let cleaned = without_frame_ancestors(val);
                if !cleaned.is_empty() {
                    res.add_header("Content-Security-Policy", cleaned);
                }
                continue;
            }
            res.add_header(name, val);
        }
        if res.header("X-Request-Id").is_none() {
            res.set_header("X-Request-Id", request_id);
        }

        let mut body = upstream_res
            .bytes()
            .await
            .map(|b| b.to_vec())
            .unwrap_or_default();

        if frame {
            let ct = res
                .header("Content-Type")
                .unwrap_or_default()
                .to_lowercase();
            let ce = res.header("Content-Encoding").unwrap_or_default();
            if ct.starts_with("text/html") && ce.is_empty() && body.len() <= MAX_PROBED_PAGE {
                body = inject_probe_bytes(&body);
                res.set_header("Content-Length", body.len().to_string());
                res.del_header("ETag");
            }
        }

        if vesper {
            clear_cors(&mut res);
            set_cors(&mut res, origin);
            let mut names: Vec<String> = res.headers.iter().map(|(k, _)| k.clone()).collect();
            names.sort();
            names.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
            res.set_header("Access-Control-Expose-Headers", names.join(", "));
        }

        res.body = body;
        res
    }

    async fn own(&self, req: &GatewayRequest, p: &Live) -> GatewayResponse {
        let mut res = match req.path.strip_prefix(RESERVED_PREFIX).unwrap_or_default() {
            "/openapi" => self.open_api(p).await,
            "/logs" => self.logs(req, p).await,
            "/meta" => self.meta(p).await,
            "/probe.js" => {
                let mut r = GatewayResponse::new(200);
                r.set_header("Content-Type", "text/javascript; charset=utf-8");
                r.body = render_probe_script(&self.origins).into_bytes();
                r
            }
            _ => html_page(404, "Not found", ""),
        };
        res.set_header("Cache-Control", "no-store");
        res
    }

    async fn open_api(&self, p: &Live) -> GatewayResponse {
        if let Some((path, doc)) = self.served_document(p).await {
            let mut r = GatewayResponse::new(200);
            r.set_header("Access-Control-Expose-Headers", "X-Vesper-Spec-Source");
            r.set_header("X-Vesper-Spec-Source", format!("served:{path}"));
            r.set_header("Content-Type", "application/json");
            r.body = doc;
            return r;
        }
        let open_ref = p.openapi();
        if open_ref.path.is_empty() {
            let mut r = GatewayResponse::new(404);
            r.set_header("Access-Control-Expose-Headers", "X-Vesper-Spec-Source");
            r.set_header("Content-Type", "application/json");
            r.body = serde_json::to_vec(&serde_json::json!({
                "message": "The app serves no OpenAPI document and the playground names none.",
                "checked": WELL_KNOWN_SPEC_PATHS,
            }))
            .unwrap_or_default();
            return r;
        }
        let Some(backend) = &self.backend else {
            return json_error(404, &format!("Couldn’t read {}: no backend", open_ref.path));
        };
        let bytes = match backend.read_file(p.id, &open_ref.path).await {
            Ok(b) => b,
            Err(err) => {
                return json_error(404, &format!("Couldn’t read {}: {err}", open_ref.path));
            }
        };
        let doc = match spec_json(&bytes) {
            Ok(d) => d,
            Err(err) => {
                return json_error(
                    422,
                    &format!("{} isn’t valid YAML or JSON: {err}", open_ref.path),
                );
            }
        };
        let source = if open_ref.inferred {
            format!("inferred:{}@{}", open_ref.path, open_ref.commit)
        } else {
            format!("file:{}", open_ref.path)
        };
        let mut r = GatewayResponse::new(200);
        r.set_header("Access-Control-Expose-Headers", "X-Vesper-Spec-Source");
        r.set_header("X-Vesper-Spec-Source", source);
        r.set_header("Content-Type", "application/json");
        r.body = doc;
        r
    }

    async fn served_document(&self, p: &Live) -> Option<(String, Vec<u8>)> {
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
                .map(|s| (*s).to_owned())
                .collect()
        };
        served.at = Some(Instant::now());
        served.path.clear();

        for path in paths {
            let Some(proc) = p.spec.route(&path) else {
                continue;
            };
            let Some(addr) = p.addrs.get(&proc.name) else {
                continue;
            };
            if addr.is_empty() {
                continue;
            }
            let url = format!("http://{addr}{path}");
            let Ok(resp) = self
                .direct_client
                .get(&url)
                .timeout(Duration::from_secs(2))
                .send()
                .await
            else {
                continue;
            };
            if resp.status().as_u16() != 200 {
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

    async fn meta(&self, p: &Live) -> GatewayResponse {
        let (branch, commit) = self.head(p).await;
        let mut r = GatewayResponse::new(200);
        r.set_header("Content-Type", "application/json");
        r.body = serde_json::to_vec(&serde_json::json!({
            "branch": branch,
            "commit": commit,
        }))
        .unwrap_or_default();
        r
    }

    async fn head(&self, p: &Live) -> (String, String) {
        let Some(backend) = &self.backend else {
            return (String::new(), String::new());
        };
        let Ok(b) = backend.read_file(p.id, ".git/HEAD").await else {
            return (String::new(), String::new());
        };
        let h = String::from_utf8_lossy(&b).trim().to_owned();
        let Some(git_ref) = h.strip_prefix("ref: ") else {
            return (String::new(), h);
        };
        let branch = git_ref
            .strip_prefix("refs/heads/")
            .unwrap_or(git_ref)
            .to_owned();
        if let Ok(ref_bytes) = backend.read_file(p.id, &format!(".git/{git_ref}")).await {
            return (
                branch,
                String::from_utf8_lossy(&ref_bytes).trim().to_owned(),
            );
        }
        if let Ok(packed) = backend.read_file(p.id, ".git/packed-refs").await {
            let text = String::from_utf8_lossy(&packed);
            for line in text.lines() {
                if let Some((hash, name)) = line.split_once(' ')
                    && name == git_ref
                {
                    return (branch, hash.to_owned());
                }
            }
        }
        (branch, String::new())
    }

    async fn logs(&self, req: &GatewayRequest, p: &Live) -> GatewayResponse {
        let tail = req
            .query_param("tail")
            .and_then(|s| s.parse::<usize>().ok())
            .filter(|&n| n <= MAX_LOG_TAIL)
            .unwrap_or(500);
        let follow = req.query_param("follow").as_deref() != Some("0");

        let mut r = GatewayResponse::new(200);
        r.set_header("Content-Type", "text/event-stream");
        r.set_header("X-Accel-Buffering", "no");
        let Some(backend) = &self.backend else {
            return r;
        };
        match backend.logs(p.id, tail, follow).await {
            Ok(lines) => {
                let mut out = String::new();
                for l in lines {
                    if let Ok(j) = serde_json::to_string(&l) {
                        out.push_str("data: ");
                        out.push_str(&j);
                        out.push_str("\n\n");
                    }
                }
                r.body = out.into_bytes();
            }
            Err(err) => {
                let msg = err.to_string().replace('\n', " ");
                r.body = format!("event: error\ndata: {msg}\n\n").into_bytes();
            }
        }
        r
    }

    fn enter(&self, req: &GatewayRequest, p: &Live) -> GatewayResponse {
        let tok = req.query_param("token").unwrap_or_default();
        if tok.is_empty() || !constant_time_eq(tok.as_bytes(), p.token.as_bytes()) {
            return html_page(
                401,
                "That playground token isn’t valid",
                "It changes every time the playground starts.",
            );
        }
        let mut next = req.query_param("next").unwrap_or_default();
        if !next.starts_with('/') || next.starts_with("//") || next.starts_with("/\\") {
            next = "/".to_owned();
        }
        let mut r = GatewayResponse::new(303);
        r.add_header(
            "Set-Cookie",
            format!("{AGENT_COOKIE}={}; Path=/; HttpOnly; SameSite=Lax", p.token),
        );
        r.set_header("Location", next);
        r
    }
}

/// Converts an OpenAPI document in YAML or JSON into JSON bytes.
pub fn spec_json(b: &[u8]) -> Result<Vec<u8>, GatewayError> {
    if b.len() > MAX_SPEC_BYTES {
        return Err(GatewayError::Message(format!(
            "larger than {} MB",
            MAX_SPEC_BYTES >> 20
        )));
    }
    let yaml_val: serde_yaml::Value = serde_yaml::from_slice(b)?;
    let json_val = yaml_to_json(yaml_val);
    if !json_val.is_object() {
        return Err(GatewayError::Message("not an object".to_owned()));
    }
    Ok(serde_json::to_vec(&json_val)?)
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
                    .map(serde_json::Value::Number)
                    .unwrap_or(serde_json::Value::Null)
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
                    serde_yaml::Value::Null => "null".to_owned(),
                    other => serde_yaml::to_string(&other)
                        .unwrap_or_default()
                        .trim()
                        .to_owned(),
                };
                obj.insert(key, yaml_to_json(val));
            }
            serde_json::Value::Object(obj)
        }
        serde_yaml::Value::Tagged(t) => yaml_to_json(t.value),
    }
}

/// Tells an OpenAPI or Swagger document from any other JSON a path happens to serve.
pub fn looks_like_spec(doc: &[u8]) -> bool {
    #[derive(Deserialize)]
    struct Head {
        #[serde(default)]
        openapi: String,
        #[serde(default)]
        swagger: String,
        #[serde(default)]
        paths: Option<serde_json::Value>,
    }
    let Ok(head) = serde_json::from_slice::<Head>(doc) else {
        return false;
    };
    (!head.openapi.is_empty() || !head.swagger.is_empty())
        && head.paths.is_some_and(|p| !p.is_null())
}

/// Removes `names` from `Cookie` header values.
pub fn strip_cookies(cookie_headers: &[&str], names: &[&str]) -> Option<String> {
    let mut kept: Vec<String> = Vec::new();
    for line in cookie_headers {
        let mut parts: Vec<&str> = Vec::new();
        for part in line.split(';') {
            let trimmed = part.trim();
            if trimmed.is_empty() {
                continue;
            }
            let name = trimmed.split_once('=').map_or(trimmed, |(n, _)| n);
            if !names.contains(&name) {
                parts.push(trimmed);
            }
        }
        if !parts.is_empty() {
            kept.push(parts.join("; "));
        }
    }
    if kept.is_empty() {
        None
    } else {
        Some(kept.join("; "))
    }
}

/// Strips `frame-ancestors` directives from a `Content-Security-Policy` header.
pub fn without_frame_ancestors(csp: &str) -> String {
    csp.split(';')
        .map(str::trim)
        .filter(|d| !d.is_empty() && !d.to_lowercase().starts_with("frame-ancestors"))
        .collect::<Vec<_>>()
        .join("; ")
}

fn set_cors(res: &mut GatewayResponse, origin: &str) {
    res.set_header("Access-Control-Allow-Origin", origin);
    res.set_header("Access-Control-Allow-Credentials", "true");
    res.add_header("Vary", "Origin");
}

fn clear_cors(res: &mut GatewayResponse) {
    res.headers
        .retain(|(k, _)| !k.to_lowercase().starts_with("access-control-"));
}

fn json_error(status: u16, msg: &str) -> GatewayResponse {
    let mut r = GatewayResponse::new(status);
    r.set_header("Content-Type", "application/json");
    r.body = serde_json::to_vec(&serde_json::json!({ "message": msg })).unwrap_or_default();
    r
}

fn html_page(status: u16, title: &str, detail: &str) -> GatewayResponse {
    let mut r = GatewayResponse::new(status);
    r.set_header("Content-Type", "text/html; charset=utf-8");
    r.set_header("Cache-Control", "no-store");
    let t = html_escape(title);
    let d = html_escape(detail);
    r.body = format!(
        r#"<!doctype html><meta charset="utf-8"><title>{t}</title><body style="font:14px/1.5 system-ui,sans-serif;margin:0;display:grid;place-items:center;min-height:100vh;background:#0E0D15;color:#EEEDF3"><div style="max-width:420px;padding:24px;text-align:center"><h1 style="font-size:16px;margin:0 0 8px">{t}</h1><p style="margin:0;color:#A4A1B3">{d}</p></div>"#
    )
    .into_bytes();
    r
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let diff = a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y));
    std::hint::black_box(diff) == 0
}

fn random_hex(n: usize) -> String {
    let mut buf = vec![0u8; n];
    rand::rngs::OsRng.fill_bytes(&mut buf);
    hex::encode(buf)
}

fn now_nanos() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_nanos()).ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::AtomicUsize;

    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;

    use super::*;
    use crate::playground::probe::PROBE_TAG;
    use crate::playground::spec::Process;
    use crate::playground::spec::tests::vesper_spec;

    const VESPER_ORIGIN: &str = "http://localhost:3000";

    struct FakeSession;
    impl SessionValidator for FakeSession {
        fn validate(&self, token: &str) -> BoxFuture<'_, Result<bool, GatewayError>> {
            let ok = token == "good";
            Box::pin(async move { Ok(ok) })
        }
    }

    struct FakeBackend {
        files: Mutex<HashMap<String, String>>,
        lines: Mutex<Vec<LogLine>>,
    }

    impl FakeBackend {
        fn new() -> Self {
            Self {
                files: Mutex::new(HashMap::new()),
                lines: Mutex::new(Vec::new()),
            }
        }
    }

    impl Backend for FakeBackend {
        fn read_file(&self, _id: Uuid, path: &str) -> BoxFuture<'_, Result<Vec<u8>, GatewayError>> {
            let res = self
                .files
                .lock()
                .expect("lock")
                .get(path)
                .cloned()
                .map(String::into_bytes)
                .ok_or_else(|| GatewayError::Message("not found".to_owned()));
            Box::pin(async move { res })
        }

        fn logs(
            &self,
            _id: Uuid,
            _tail: usize,
            _follow: bool,
        ) -> BoxFuture<'_, Result<Vec<LogLine>, GatewayError>> {
            let lines = self.lines.lock().expect("lock").clone();
            Box::pin(async move { Ok(lines) })
        }
    }

    #[derive(Debug, Clone)]
    struct SeenReq {
        path: String,
        headers: HashMap<String, String>,
    }

    async fn spawn_mock_http(
        handler: impl Fn(SeenReq) -> (u16, Vec<(String, String)>, String) + Send + Sync + 'static,
    ) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local_addr").to_string();
        let handler = Arc::new(handler);
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let handler = Arc::clone(&handler);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    let raw = String::from_utf8_lossy(&buf[..n]);
                    let mut lines = raw.split("\r\n");
                    let req_line = lines.next().unwrap_or_default();
                    let path = req_line.split_whitespace().nth(1).unwrap_or("/").to_owned();
                    let mut headers = HashMap::new();
                    for line in lines {
                        if line.is_empty() {
                            break;
                        }
                        if let Some((k, v)) = line.split_once(':') {
                            headers.insert(k.trim().to_lowercase(), v.trim().to_owned());
                        }
                    }
                    let (status, resp_headers, body) = handler(SeenReq { path, headers });
                    let mut resp = format!("HTTP/1.1 {status} OK\r\n");
                    for (k, v) in resp_headers {
                        resp.push_str(&format!("{k}: {v}\r\n"));
                    }
                    resp.push_str(&format!(
                        "Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    ));
                    let _ = stream.write_all(resp.as_bytes()).await;
                });
            }
        });
        addr
    }

    fn signed_in_req(method: &str, path: &str) -> GatewayRequest {
        let (p, q) = path.split_once('?').unwrap_or((path, ""));
        GatewayRequest {
            method: method.to_owned(),
            path: p.to_owned(),
            query: q.to_owned(),
            host: "localhost:8091".to_owned(),
            headers: vec![(
                "Cookie".to_owned(),
                format!("{SESSION_COOKIE}=good; app_session=abc"),
            )],
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn gateway_serves_only_signed_in_browser_and_routes() {
        let seen = Arc::new(Mutex::new(Vec::<SeenReq>::new()));
        let seen_api = Arc::clone(&seen);
        let api_addr = spawn_mock_http(move |req| {
            seen_api.lock().expect("lock").push(req);
            (
                200,
                vec![
                    (
                        "Set-Cookie".to_owned(),
                        format!("{SESSION_COOKIE}=planted; Path=/"),
                    ),
                    (
                        "Set-Cookie".to_owned(),
                        "app_session=new; Path=/".to_owned(),
                    ),
                    ("X-Frame-Options".to_owned(), "DENY".to_owned()),
                    (
                        "Content-Security-Policy".to_owned(),
                        "default-src 'self'; frame-ancestors 'none'".to_owned(),
                    ),
                ],
                "api".to_owned(),
            )
        })
        .await;
        let web_addr = spawn_mock_http(|_| (200, vec![], "web".to_owned())).await;

        let backend = Arc::new(FakeBackend::new());
        let g = Gateway::new(
            Some(Arc::new(FakeSession)),
            vec![VESPER_ORIGIN.to_owned()],
            Some(backend),
        );
        let mut spec = vesper_spec();
        spec.validate().expect("valid");
        g.serve(
            8091,
            Arc::new(Live::new(
                Uuid::new_v4(),
                spec,
                HashMap::from([("api".to_owned(), api_addr), ("web".to_owned(), web_addr)]),
                String::new(),
            )),
        );

        // Unauthorized without cookie or with bad cookie.
        let r0 = g
            .handle(
                8091,
                GatewayRequest {
                    method: "GET".to_owned(),
                    path: "/".to_owned(),
                    ..Default::default()
                },
            )
            .await;
        assert_eq!(r0.status, 401);

        let r1 = g.handle(8091, signed_in_req("GET", "/api/v1/runs")).await;
        assert_eq!(r1.status, 200);
        assert_eq!(String::from_utf8_lossy(&r1.body), "api");
        let last = seen.lock().expect("lock").pop().expect("seen");
        let cookie = last.headers.get("cookie").cloned().unwrap_or_default();
        assert!(!cookie.contains(SESSION_COOKIE));
        assert!(cookie.contains("app_session=abc"));
        assert_eq!(
            last.headers.get("host").map(String::as_str),
            Some("localhost:8091")
        );

        let set_cookies = r1.header_values("Set-Cookie");
        assert_eq!(set_cookies.len(), 1);
        assert!(set_cookies[0].starts_with("app_session="));
        assert!(r1.header("X-Frame-Options").is_none());
        assert!(
            !r1.header("Content-Security-Policy")
                .unwrap_or_default()
                .contains("frame-ancestors")
        );

        let r2 = g.handle(8091, signed_in_req("GET", "/chat/1")).await;
        assert_eq!(String::from_utf8_lossy(&r2.body), "web");
    }

    #[tokio::test]
    async fn gateway_cors_openapi_logs_probe_token_and_meta() {
        let html_page = r#"<!doctype html><html><HEAD lang="en"><title>Acme</title></head><body>hi</body></html>"#;
        let app_addr = spawn_mock_http(move |req| match req.path.as_str() {
            "/" => (
                200,
                vec![(
                    "Content-Type".to_owned(),
                    "text/html; charset=utf-8".to_owned(),
                )],
                html_page.to_owned(),
            ),
            "/v3/api-docs" => (
                200,
                vec![("Content-Type".to_owned(), "application/json".to_owned())],
                r#"{"openapi":"3.0.1","paths":{"/served":{}}}"#.to_owned(),
            ),
            _ => (404, vec![], "not found".to_owned()),
        })
        .await;

        let backend = Arc::new(FakeBackend::new());
        backend.files.lock().expect("lock").insert(
            ".git/HEAD".to_owned(),
            "ref: refs/heads/feat/x\n".to_owned(),
        );
        backend.files.lock().expect("lock").insert(
            ".git/packed-refs".to_owned(),
            "# pack-refs\n0123456789abcdef0123456789abcdef01234567 refs/heads/feat/x\n".to_owned(),
        );
        backend.lines.lock().expect("lock").push(LogLine {
            time: Utc::now(),
            source: "api".to_owned(),
            stream: "stderr".to_owned(),
            text: "hello".to_owned(),
        });

        let g = Gateway::new(
            Some(Arc::new(FakeSession)),
            vec![VESPER_ORIGIN.to_owned()],
            Some(backend),
        );
        let mut spec = Spec {
            processes: vec![Process {
                name: "web".to_owned(),
                command: "x".to_owned(),
                port: 3000,
                ..Default::default()
            }],
            ..Default::default()
        };
        spec.validate().expect("valid");
        let live = Arc::new(Live::new(
            Uuid::new_v4(),
            spec,
            HashMap::from([("web".to_owned(), app_addr)]),
            String::new(),
        ));
        g.serve(8091, Arc::clone(&live));

        // Framed HTML gets probe injected.
        let mut framed_req = signed_in_req("GET", "/");
        framed_req
            .headers
            .push(("Sec-Fetch-Dest".to_owned(), "iframe".to_owned()));
        let framed = g.handle(8091, framed_req).await;
        let body = String::from_utf8_lossy(&framed.body);
        assert!(body.contains(&format!(r#"<HEAD lang="en">{PROBE_TAG}<title>"#)));

        // Unframed HTML does not get probe.
        let top = g.handle(8091, signed_in_req("GET", "/")).await;
        assert!(!String::from_utf8_lossy(&top.body).contains("probe.js"));

        // probe.js endpoint.
        let script = g
            .handle(8091, signed_in_req("GET", "/__vesper/probe.js"))
            .await;
        assert_eq!(script.status, 200);
        assert!(String::from_utf8_lossy(&script.body).contains(VESPER_ORIGIN));

        // Served OpenAPI preferred.
        let spec_res = g
            .handle(8091, signed_in_req("GET", "/__vesper/openapi"))
            .await;
        assert_eq!(spec_res.status, 200);
        assert_eq!(
            spec_res.header("X-Vesper-Spec-Source"),
            Some("served:/v3/api-docs")
        );

        // Meta reads .git/HEAD + packed-refs.
        let meta = g.handle(8091, signed_in_req("GET", "/__vesper/meta")).await;
        let meta_val: serde_json::Value = serde_json::from_slice(&meta.body).expect("json");
        assert_eq!(meta_val["branch"], "feat/x");
        assert_eq!(
            meta_val["commit"],
            "0123456789abcdef0123456789abcdef01234567"
        );

        // Logs streams SSE.
        let logs = g
            .handle(
                8091,
                signed_in_req("GET", "/__vesper/logs?tail=10&follow=0"),
            )
            .await;
        assert_eq!(logs.header("Content-Type"), Some("text/event-stream"));
        assert!(String::from_utf8_lossy(&logs.body).starts_with("data: "));

        // Agent token + enter endpoint.
        let enter = g
            .handle(
                8091,
                GatewayRequest {
                    method: "GET".to_owned(),
                    path: "/__vesper/enter".to_owned(),
                    query: format!("token={}&next=/settings", live.token),
                    ..Default::default()
                },
            )
            .await;
        assert_eq!(enter.status, 303);
        assert_eq!(enter.header("Location"), Some("/settings"));

        let bad_next = g
            .handle(
                8091,
                GatewayRequest {
                    method: "GET".to_owned(),
                    path: "/__vesper/enter".to_owned(),
                    query: format!("token={}&next=//evil.example", live.token),
                    ..Default::default()
                },
            )
            .await;
        assert_eq!(bad_next.header("Location"), Some("/"));

        // Empty port returns 503.
        let empty = g.handle(8092, signed_in_req("GET", "/")).await;
        assert_eq!(empty.status, 503);
    }

    #[tokio::test]
    async fn served_document_does_not_follow_redirects() {
        let target_hits = Arc::new(AtomicUsize::new(0));
        let target_hits_c = Arc::clone(&target_hits);
        let target_addr = spawn_mock_http(move |_| {
            target_hits_c.fetch_add(1, Ordering::SeqCst);
            (
                200,
                vec![("Content-Type".to_owned(), "application/json".to_owned())],
                r#"{"openapi":"3.0.3","paths":{"/secret":{}}}"#.to_owned(),
            )
        })
        .await;

        let guest_addr = spawn_mock_http(move |_| {
            (
                302,
                vec![(
                    "Location".to_owned(),
                    format!("http://{target_addr}/openapi.json"),
                )],
                String::new(),
            )
        })
        .await;

        let g = Gateway::new(
            Some(Arc::new(FakeSession)),
            vec![VESPER_ORIGIN.to_owned()],
            Some(Arc::new(FakeBackend::new())),
        );
        let mut spec = Spec {
            processes: vec![Process {
                name: "web".to_owned(),
                command: "x".to_owned(),
                port: 3000,
                ..Default::default()
            }],
            ..Default::default()
        };
        spec.validate().expect("valid");
        g.serve(
            8091,
            Arc::new(Live::new(
                Uuid::new_v4(),
                spec,
                HashMap::from([("web".to_owned(), guest_addr)]),
                String::new(),
            )),
        );

        let res = g
            .handle(8091, signed_in_req("GET", "/__vesper/openapi"))
            .await;
        assert_eq!(res.status, 404);
        assert_eq!(target_hits.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn spec_json_converts_yaml_numeric_keys() {
        let yaml = b"openapi: 3.0.3\npaths:\n  /runs:\n    get:\n      responses:\n        200: { description: ok }\n";
        let bytes = spec_json(yaml).expect("spec_json");
        let v: serde_json::Value = serde_json::from_slice(&bytes).expect("json");
        assert_eq!(
            v["paths"]["/runs"]["get"]["responses"]["200"]["description"],
            "ok"
        );
    }
}
