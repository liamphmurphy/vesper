//! Rendering a design's pages to images through the design worker.

use std::collections::HashMap;
use std::sync::Arc;

use base64::Engine as _;
use serde_json::{Map, Value};
use tokio::io::AsyncReadExt as _;
use uuid::Uuid;
use vesper_core::blob::BlobError;
use vesper_core::error::AppError;

use super::queries;
use super::service::Service;
use super::worker::{ImportRequest, Imported, RenderRequest, Rendered, Worker, WorkerError};
use crate::design;

/// Caps the images posted with one render (the worker accepts 48 MB of
/// request; base64 adds a third).
const MAX_RENDER_ASSET_BYTES: usize = 30 << 20;

impl Service {
    /// The worker, when one is configured and usable.
    fn renderer(&self) -> Result<&Arc<Worker>, WorkerError> {
        match &self.worker {
            Some(w) if w.available() => Ok(w),
            _ => Err(WorkerError::Unavailable(None)),
        }
    }

    /// Loads a design's images from the blob store as data URIs keyed by asset
    /// id. An image whose bytes are gone is left out; the worker draws a
    /// placeholder for it.
    async fn asset_uris(
        &self,
        canvas_id: Uuid,
        body: &str,
    ) -> Result<HashMap<String, String>, AppError> {
        let d = design::parse(body)?;
        let used = match d.get("assets") {
            Some(Value::Object(m)) if !m.is_empty() => m,
            _ => return Ok(HashMap::new()),
        };
        let Some(blobs) = self.blobs.as_ref() else {
            return Ok(HashMap::new());
        };
        let mut conn = self.pool.acquire().await.map_err(AppError::internal)?;
        let mut out = HashMap::new();
        let mut total = 0usize;
        // Sorted, so the images kept under the size cap don't vary between renders.
        let mut ids: Vec<&String> = used.keys().collect();
        ids.sort();
        for id in ids {
            let Ok(Some(a)) = queries::get_design_asset(&mut conn, canvas_id, id).await else {
                continue;
            };
            let mut obj = match blobs.get(&self.bucket, &a.blob_key).await {
                Ok(o) => o,
                Err(BlobError::NotFound) => continue,
                Err(e) => return Err(AppError::internal(e)),
            };
            let mut raw = Vec::new();
            (&mut obj.body)
                .take(MAX_RENDER_ASSET_BYTES as u64 + 1)
                .read_to_end(&mut raw)
                .await
                .map_err(AppError::internal)?;
            total += raw.len();
            if total > MAX_RENDER_ASSET_BYTES {
                break;
            }
            out.insert(
                id.clone(),
                format!(
                    "data:{};base64,{}",
                    a.mime,
                    base64::engine::general_purpose::STANDARD.encode(&raw)
                ),
            );
        }
        Ok(out)
    }

    /// Draws a design body (a page, or a node) through the worker, posting the
    /// design's images with it. [`WorkerError::Unavailable`] means no renderer.
    pub async fn render(
        &self,
        canvas_id: Uuid,
        body: &str,
        node: &str,
        page: &str,
        scale: f64,
    ) -> Result<Rendered, WorkerError> {
        let worker = self.renderer()?;
        let assets = self.asset_uris(canvas_id, body).await?;
        worker
            .render(&RenderRequest {
                body: body.to_owned(),
                node: node.to_owned(),
                page: page.to_owned(),
                scale,
                assets,
            })
            .await
    }

    /// Asks the worker for settled node boxes (page coordinates), by node id.
    pub async fn boxes(
        &self,
        body: &str,
        page: &str,
    ) -> Result<HashMap<String, design::Box>, WorkerError> {
        let pages = self.renderer()?.layout(body, page).await?;
        let mut out = HashMap::new();
        for p in pages {
            out.extend(p.boxes);
        }
        Ok(out)
    }

    /// A node's Inspect output through the worker.
    pub async fn inspect(
        &self,
        body: &str,
        node: &str,
        target: &str,
    ) -> Result<Map<String, Value>, WorkerError> {
        self.renderer()?.inspect(body, node, target).await
    }

    /// Asks the worker to turn Mermaid or SVG text into a node for a page.
    pub async fn import(&self, input: &ImportRequest) -> Result<Imported, WorkerError> {
        self.renderer()?.import(input).await
    }
}
