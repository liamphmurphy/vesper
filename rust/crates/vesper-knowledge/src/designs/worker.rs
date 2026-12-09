//! Port of `server/internal/designs/worker.go`: the client of the Node design
//! worker (`design-worker/lib/designs/worker.ts`), which renders a design body
//! to a PNG and computes settled node boxes.
//!
//! Go passes a `context.Context` and returns `ctx.Err()` when it ends; Rust
//! callers cancel by dropping the future, so there is no such error here.

use std::collections::HashMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use vesper_core::error::AppError;

use crate::design;

/// Bounds one call to the worker.
pub const WORKER_TIMEOUT: Duration = Duration::from_secs(15);

/// The most of a reply the client reads.
const MAX_REPLY: usize = 64 << 20;

/// Why a worker call failed.
#[derive(Debug, thiserror::Error)]
pub enum WorkerError {
    /// The worker can't be reached or isn't configured (Go `ErrUnavailable`).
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

/// The design worker's client.
#[derive(Debug, Clone, Default)]
pub struct Worker {
    /// `DESIGN_WORKER_URL`.
    pub url: String,
    /// `DESIGN_WORKER_TOKEN`; unset means unavailable.
    pub token: String,
    /// The pause before the one retry of a busy (503) worker; zero means 400 ms.
    pub backoff: Duration,
    client: Option<reqwest::Client>,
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

/// `design_import`'s input to the worker: Mermaid or SVG text for a page of
/// the design in `body`, at (`x`, `y`) or right of the page's content.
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

impl Worker {
    pub fn new(url: impl Into<String>, token: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            token: token.into(),
            ..Self::default()
        }
    }

    /// Reports whether calls can be attempted at all: `vesper app` leaves the
    /// URL empty when it found no design worker to start.
    pub fn available(&self) -> bool {
        !self.token.is_empty() && !self.url.is_empty()
    }

    fn base(&self) -> &str {
        self.url.trim_end_matches('/')
    }

    fn http(&self) -> Result<reqwest::Client, WorkerError> {
        if let Some(c) = &self.client {
            return Ok(c.clone());
        }
        reqwest::Client::builder()
            .timeout(WORKER_TIMEOUT)
            .build()
            .map_err(|e| WorkerError::Other(AppError::internal(e)))
    }

    async fn post(&self, path: &str, input: &impl Serialize) -> Result<Reply, WorkerError> {
        if !self.available() {
            return Err(WorkerError::Unavailable(None));
        }
        let raw =
            serde_json::to_vec(input).map_err(|e| WorkerError::Other(AppError::internal(e)))?;
        let client = self.http()?;
        let backoff = if self.backoff.is_zero() {
            Duration::from_millis(400)
        } else {
            self.backoff
        };
        let mut attempt = 0;
        loop {
            let res = client
                .post(format!("{}{path}", self.base()))
                .header("Content-Type", "application/json")
                .header("Authorization", format!("Bearer {}", self.token))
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

    /// A node's Inspect output (`design-worker/lib/designs/inspect.ts`): code
    /// for `target` css, tailwind or react, with spacing, type, tokens and
    /// assets.
    pub async fn inspect(
        &self,
        body: &str,
        node: &str,
        target: &str,
    ) -> Result<Map<String, Value>, WorkerError> {
        let input = HashMap::from([("body", body), ("node", node), ("target", target)]);
        let res = self.post("/inspect", &input).await?;
        if res.status != 200 {
            return Err(failure(&res));
        }
        serde_json::from_slice(&res.body)
            .map_err(|_| WorkerError::outage("unreadable inspect reply"))
    }

    /// Turns Mermaid or SVG text into a node for the page. Text the worker
    /// can't import comes back as [`WorkerError::Rejected`] naming the problem.
    pub async fn import(&self, input: &ImportRequest) -> Result<Imported, WorkerError> {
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

/// Turns a non-200 reply into an error.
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
    // 401 (wrong token), 503 (still busy after the retry), 5xx: not the design's fault.
    WorkerError::outage(format!("worker answered {} {}", res.status, m.message))
}
