//! Designs render/layout/inspect/import backend.
//!
//! Defaults to the in-process Rust engine (`vesper-design`, using `resvg` for
//! PNG rasterization and pure-Rust layout/inspect/Mermaid/SVG import). An
//! optional HTTP client mode (`Worker::new(url, token)`) remains available for
//! explicit overrides and tests.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio::sync::Semaphore;
use vesper_core::error::AppError;
use vesper_design::render::{self as design_render, ImportInput, RenderError, RenderInput};

use crate::design;

/// Bounds one call to the worker.
pub const WORKER_TIMEOUT: Duration = Duration::from_secs(15);

/// Bounds one in-process render/layout/inspect/import task.
const LOCAL_TIMEOUT: Duration = Duration::from_secs(10);

/// Maximum concurrent in-process renders (matches the former Node worker).
const LOCAL_MAX_CONCURRENT: usize = 4;

/// The most of a remote reply the client reads.
const MAX_REPLY: usize = 64 << 20;

/// Why a worker call failed.
#[derive(Debug, thiserror::Error)]
pub enum WorkerError {
    /// The worker can't be reached, is busy, or isn't configured.
    /// Callers degrade ("render unavailable") rather than fail the request.
    #[error("the design renderer is unavailable{}", .0.as_deref().map(|d| format!(": {d}")).unwrap_or_default())]
    Unavailable(Option<String>),
    /// The worker refused the request (400) or timed out (504): a message
    /// worth showing, unlike an outage.
    #[error("{}", .0.message)]
    Rejected(RejectedError),
    /// Anything else (a database or blob failure while preparing a call).
    #[error(transparent)]
    Other(#[from] AppError),
}

impl WorkerError {
    /// `errors.Is(err, ErrUnavailable)`.
    pub fn is_unavailable(&self) -> bool {
        matches!(self, Self::Unavailable(_))
    }

    fn outage(detail: impl std::fmt::Display) -> Self {
        Self::Unavailable(Some(detail.to_string()))
    }
}

/// The worker refusing a request (400) or timing out (504).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectedError {
    pub status: u16,
    pub message: String,
}

#[derive(Debug, Clone)]
enum Backend {
    Local {
        font_dir: Option<PathBuf>,
        slots: Arc<Semaphore>,
    },
    Remote {
        url: String,
        token: String,
        client: Option<reqwest::Client>,
    },
}

/// The design renderer/worker backend.
#[derive(Debug, Clone)]
pub struct Worker {
    /// Optional remote `DESIGN_WORKER_URL` (empty in local mode).
    pub url: String,
    /// Optional remote `DESIGN_WORKER_TOKEN` (empty in local mode).
    pub token: String,
    /// The pause before the one retry of a busy (503) remote worker; zero means 400 ms.
    pub backoff: Duration,
    backend: Backend,
}

impl Default for Worker {
    fn default() -> Self {
        Self::local(None)
    }
}

/// A node's box in page coordinates.
pub type Box = design::Box;

/// One page's node boxes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LaidPage {
    pub id: String,
    #[serde(default)]
    pub boxes: HashMap<String, Box>,
}

/// What to draw: the whole page or one node, at a scale, with the design's
/// images as data URIs keyed by asset id.
#[derive(Debug, Clone, Default, Serialize)]
pub struct RenderRequest {
    pub body: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub node: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub page: String,
    #[serde(skip_serializing_if = "is_zero")]
    pub scale: f64,
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    pub assets: HashMap<String, String>,
}

fn is_zero(v: &f64) -> bool {
    *v == 0.0
}

/// A PNG and its size in design pixels.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rendered {
    pub png: Vec<u8>,
    pub w: i64,
    pub h: i64,
}

/// `design_import`'s input: Mermaid or SVG text for a page of the design in
/// `body`, at (`x`, `y`) or right of the page's content.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ImportRequest {
    pub body: String,
    pub page: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub x: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub y: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mermaid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub svg: Option<String>,
}

/// The node the text became (a section or group subtree, already valid in the
/// design) and what was skipped.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Imported {
    #[serde(default)]
    pub node: Option<Map<String, Value>>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

struct Reply {
    status: u16,
    width: Option<String>,
    height: Option<String>,
    body: Vec<u8>,
}

fn map_render_err(err: RenderError) -> WorkerError {
    match err {
        RenderError::BadRequest(message) => WorkerError::Rejected(RejectedError {
            status: 400,
            message,
        }),
        RenderError::RenderFailed(msg) => WorkerError::outage(msg),
    }
}

async fn run_local<T, F>(slots: &Arc<Semaphore>, f: F) -> Result<T, WorkerError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, RenderError> + Send + 'static,
{
    let permit = Arc::clone(slots)
        .try_acquire_owned()
        .map_err(|_| WorkerError::outage("the renderer is busy; try again shortly"))?;
    let task = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        f()
    });
    match tokio::time::timeout(LOCAL_TIMEOUT, task).await {
        Ok(Ok(Ok(val))) => Ok(val),
        Ok(Ok(Err(err))) => Err(map_render_err(err)),
        Ok(Err(join_err)) => Err(WorkerError::outage(join_err)),
        Err(_) => Err(WorkerError::Rejected(RejectedError {
            status: 504,
            message: "the render took too long".to_owned(),
        })),
    }
}

impl Worker {
    /// Creates an in-process Rust design engine backed by `vesper-design`.
    pub fn local(font_dir: Option<PathBuf>) -> Self {
        Self {
            url: String::new(),
            token: String::new(),
            backoff: Duration::ZERO,
            backend: Backend::Local {
                font_dir,
                slots: Arc::new(Semaphore::new(LOCAL_MAX_CONCURRENT)),
            },
        }
    }

    /// Creates a remote HTTP design worker client.
    pub fn new(url: impl Into<String>, token: impl Into<String>) -> Self {
        let url = url.into();
        let token = token.into();
        Self {
            url: url.clone(),
            token: token.clone(),
            backoff: Duration::ZERO,
            backend: Backend::Remote {
                url,
                token,
                client: None,
            },
        }
    }

    /// Reports whether calls can be attempted at all.
    pub fn available(&self) -> bool {
        match &self.backend {
            Backend::Local { .. } => true,
            Backend::Remote { url, token, .. } => !token.is_empty() && !url.is_empty(),
        }
    }

    fn http(client: &Option<reqwest::Client>) -> Result<reqwest::Client, WorkerError> {
        if let Some(c) = client {
            return Ok(c.clone());
        }
        reqwest::Client::builder()
            .timeout(WORKER_TIMEOUT)
            .build()
            .map_err(|e| WorkerError::Other(AppError::internal(e)))
    }

    async fn post(&self, path: &str, input: &impl Serialize) -> Result<Reply, WorkerError> {
        let Backend::Remote { url, token, client } = &self.backend else {
            return Err(WorkerError::Unavailable(None));
        };
        if token.is_empty() || url.is_empty() {
            return Err(WorkerError::Unavailable(None));
        }
        let raw =
            serde_json::to_vec(input).map_err(|e| WorkerError::Other(AppError::internal(e)))?;
        let client = Self::http(client)?;
        let backoff = if self.backoff.is_zero() {
            Duration::from_millis(400)
        } else {
            self.backoff
        };
        let base = url.trim_end_matches('/');
        let mut attempt = 0;
        loop {
            let res = client
                .post(format!("{base}{path}"))
                .header("Content-Type", "application/json")
                .header("Authorization", format!("Bearer {token}"))
                .body(raw.clone())
                .send()
                .await
                .map_err(WorkerError::outage)?;
            let status = res.status().as_u16();
            let header = |n: &str| {
                res.headers()
                    .get(n)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_owned)
            };
            let (width, height) = (header("X-Design-Width"), header("X-Design-Height"));
            let body = res.bytes().await.map_err(WorkerError::outage)?;
            let body = body.get(..MAX_REPLY).unwrap_or(&body).to_vec();
            if status == 503 && attempt == 0 {
                attempt += 1;
                tokio::time::sleep(backoff).await;
                continue;
            }
            return Ok(Reply {
                status,
                width,
                height,
                body,
            });
        }
    }

    /// Draws a design, a page or one node as a PNG.
    pub async fn render(&self, input: &RenderRequest) -> Result<Rendered, WorkerError> {
        if let Backend::Local { font_dir, slots } = &self.backend {
            let req = RenderInput {
                body: input.body.clone(),
                node: (!input.node.is_empty()).then(|| input.node.clone()),
                page: (!input.page.is_empty()).then(|| input.page.clone()),
                scale: input.scale,
                assets: input.assets.clone(),
            };
            let font_dir = font_dir.clone();
            let out = run_local(slots, move || {
                design_render::render_png(&req, font_dir.as_deref())
            })
            .await?;
            return Ok(Rendered {
                png: out.png,
                w: i64::from(out.width),
                h: i64::from(out.height),
            });
        }
        let res = self.post("/render", input).await?;
        if res.status != 200 {
            return Err(failure(&res));
        }
        let atoi = |s: &Option<String>| s.as_deref().and_then(|s| s.parse().ok()).unwrap_or(0);
        Ok(Rendered {
            w: atoi(&res.width),
            h: atoi(&res.height),
            png: res.body,
        })
    }

    /// Computes settled node boxes in page coordinates, for every page or for
    /// one.
    pub async fn layout(&self, body: &str, page: &str) -> Result<Vec<LaidPage>, WorkerError> {
        if let Backend::Local { slots, .. } = &self.backend {
            let body = body.to_owned();
            let page = (!page.is_empty()).then(|| page.to_owned());
            let pages = run_local(slots, move || {
                design_render::layout_boxes(&body, page.as_deref())
            })
            .await?;
            return Ok(pages
                .into_iter()
                .map(|p| LaidPage {
                    id: p.id,
                    boxes: p
                        .boxes
                        .into_iter()
                        .map(|(k, b)| {
                            (
                                k,
                                design::Box {
                                    x: b.x,
                                    y: b.y,
                                    w: b.w,
                                    h: b.h,
                                },
                            )
                        })
                        .collect(),
                })
                .collect());
        }
        let mut input = HashMap::from([("body", body)]);
        if !page.is_empty() {
            input.insert("page", page);
        }
        let res = self.post("/layout", &input).await?;
        if res.status != 200 {
            return Err(failure(&res));
        }
        #[derive(Deserialize)]
        struct Out {
            pages: Vec<LaidPage>,
        }
        serde_json::from_slice::<Out>(&res.body)
            .map(|o| o.pages)
            .map_err(|_| WorkerError::outage("unreadable layout reply"))
    }

    /// A node's Inspect output (`vesper-design::inspect`): code for `target`
    /// css, tailwind or react, with spacing, type, tokens and assets.
    pub async fn inspect(
        &self,
        body: &str,
        node: &str,
        target: &str,
    ) -> Result<Map<String, Value>, WorkerError> {
        if let Backend::Local { slots, .. } = &self.backend {
            let body = body.to_owned();
            let node = node.to_owned();
            let target = target.to_owned();
            return run_local(slots, move || {
                design_render::inspect_node(&body, &node, &target)
            })
            .await;
        }
        let input = HashMap::from([("body", body), ("node", node), ("target", target)]);
        let res = self.post("/inspect", &input).await?;
        if res.status != 200 {
            return Err(failure(&res));
        }
        serde_json::from_slice(&res.body)
            .map_err(|_| WorkerError::outage("unreadable inspect reply"))
    }

    /// Turns Mermaid or SVG text into a node for the page. Text the renderer
    /// can't import comes back as [`WorkerError::Rejected`] naming the problem.
    pub async fn import(&self, input: &ImportRequest) -> Result<Imported, WorkerError> {
        if let Backend::Local { slots, .. } = &self.backend {
            let req = ImportInput {
                body: input.body.clone(),
                page: input.page.clone(),
                x: input.x,
                y: input.y,
                mermaid: input.mermaid.clone(),
                svg: input.svg.clone(),
            };
            let out = run_local(slots, move || design_render::import_node(&req)).await?;
            return Ok(Imported {
                node: Some(out.node),
                warnings: out.warnings,
            });
        }
        let res = self.post("/import", input).await?;
        if res.status != 200 {
            return Err(failure(&res));
        }
        match serde_json::from_slice::<Imported>(&res.body) {
            Ok(out) if out.node.is_some() => Ok(out),
            _ => Err(WorkerError::outage("unreadable import reply")),
        }
    }
}

/// Turns a non-200 remote reply into an error.
fn failure(res: &Reply) -> WorkerError {
    #[derive(Deserialize, Default)]
    struct Msg {
        #[serde(default)]
        message: String,
    }
    let mut m: Msg = serde_json::from_slice(&res.body).unwrap_or_default();
    if matches!(res.status, 400 | 504) {
        if m.message.is_empty() {
            m.message = "the renderer couldn't draw this design".to_owned();
        }
        return WorkerError::Rejected(RejectedError {
            status: res.status,
            message: m.message,
        });
    }
    WorkerError::outage(format!("worker answered {} {}", res.status, m.message))
}
