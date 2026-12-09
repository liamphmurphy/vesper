//! Port of the `Service` type from `server/internal/wiki/notes.go`.
//!
//! Go's `Service.tx` runs a closure in a transaction that first takes the
//! note-path namespace lock. Here [`Service::begin`] returns that
//! transaction; callers use `&mut *tx` wherever Go passes `q`, then
//! `tx.commit()`. A dropped transaction rolls back, as `pgx.BeginFunc` does
//! on error.
//!
//! Go's `Objects VaultObjects` override is dropped: the Rust blob store is a
//! concrete type, so vault storage is always `artifacts.blobs` (see
//! [`Service::vault_objects`]).

use std::sync::Arc;

use futures_util::future::BoxFuture;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;
use vesper_core::blob;
use vesper_core::error::AppError;

use super::queries::{db, lock_paths};
use crate::artifacts;

/// Emitted after a Knowledge page is saved by a person.
#[derive(Debug, Clone)]
pub struct PageSavedEvent {
    pub workspace_id: Uuid,
    pub user_id: Uuid,
    pub page_id: Uuid,
    pub version_id: Uuid,
    pub path: String,
    pub title: String,
    pub tags: Vec<String>,
    pub note: String,
}

/// Go's `OnPageSaved func(ctx, PageSavedEvent)`.
pub type PageSavedHook = Arc<dyn Fn(PageSavedEvent) -> BoxFuture<'static, ()> + Send + Sync>;

#[derive(Clone)]
pub struct Service {
    pub pool: PgPool,
    pub artifacts: artifacts::Service,
    pub on_page_saved: Option<PageSavedHook>,
}

impl Service {
    pub fn new(pool: PgPool, artifacts: artifacts::Service) -> Self {
        Self {
            pool,
            artifacts,
            on_page_saved: None,
        }
    }

    /// Namespace lock precedes row locks for every wiki write. This keeps path
    /// allocation and alias replacement atomic without reversing lock order.
    pub async fn begin(&self, ws: Uuid) -> Result<Transaction<'static, Postgres>, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        lock_paths(&mut tx, ws).await?;
        Ok(tx)
    }

    /// Go `vaultObjects`: the object store and bucket for vault archives and
    /// assets; a conflict when none is configured.
    pub fn vault_objects(&self) -> Result<(Arc<blob::Store>, String), AppError> {
        match &self.artifacts.blobs {
            Some(b) => Ok((b.clone(), self.artifacts.bucket.clone())),
            None => Err(AppError::conflict("vault storage is unavailable")),
        }
    }
}
