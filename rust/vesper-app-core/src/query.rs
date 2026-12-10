//! Async stale-while-revalidate query engine backed by `vesper-client`'s
//! `QsQueryCoordinator`, optional SQLite `QsSnapshotCache`, and
//! `se_live_update_invalidation` SSE routing.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;
use tokio::sync::broadcast;
use tracing::debug;
use vesper_client::store::query_offline::{
    QsInvalidation, QsInvalidationEffect, QsQueryCoordinator, QsQueryKey, QsScopedEntity,
    QsSessionReset, QsSnapshotCache, qs_normalize_key,
};
use vesper_client::store::sse_monitors::live_updates::{
    SeQueryInvalidation, se_live_update_invalidation,
};
use vesper_client::store::sse_monitors::sse::SeServerEvent;
use vesper_transport::{Method, VesperHttpClient};

use crate::error::Result;

const DEFAULT_STALE_AFTER_MS: i64 = 15_000;
const DEFAULT_GC_IDLE_MS: i64 = 5 * 60 * 1_000;
const INVALIDATION_CHANNEL_CAPACITY: usize = 128;

/// Outcome of a cached query fetch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryFetchResult<T> {
    pub key: QsQueryKey,
    pub value: T,
    /// `true` when returned from the local SQLite snapshot cache without a live refresh.
    pub from_cache: bool,
    /// `true` when a live refresh failed and a stale cached snapshot was served instead.
    pub stale: bool,
    /// `true` when the network response was accepted by the coordinator's generation guard.
    pub accepted_live_write: bool,
}

/// Broadcast notification emitted whenever an SSE hint or explicit invalidation
/// marks tracked queries stale.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryInvalidationNotice {
    pub event_type: String,
    pub effect: QsInvalidationEffect,
}

/// Shared async query coordinator and optional local snapshot cache.
#[derive(Clone)]
pub struct QueryEngine {
    http: VesperHttpClient,
    coordinator: Arc<QsQueryCoordinator>,
    cache: Option<Arc<QsSnapshotCache>>,
    invalidation_tx: broadcast::Sender<QueryInvalidationNotice>,
    gc_idle_ms: i64,
}

impl QueryEngine {
    pub fn new(
        http: VesperHttpClient,
        stale_after_ms: i64,
        cache: Option<Arc<QsSnapshotCache>>,
    ) -> Self {
        let (invalidation_tx, _) = broadcast::channel(INVALIDATION_CHANNEL_CAPACITY);
        Self {
            http,
            coordinator: QsQueryCoordinator::new(stale_after_ms.max(0)),
            cache,
            invalidation_tx,
            gc_idle_ms: DEFAULT_GC_IDLE_MS,
        }
    }

    pub fn with_defaults(http: VesperHttpClient, cache: Option<Arc<QsSnapshotCache>>) -> Self {
        Self::new(http, DEFAULT_STALE_AFTER_MS, cache)
    }

    pub fn coordinator(&self) -> &Arc<QsQueryCoordinator> {
        &self.coordinator
    }

    pub fn cache(&self) -> Option<&Arc<QsSnapshotCache>> {
        self.cache.as_ref()
    }

    /// Subscribes to live invalidation notices triggered by `/events` SSE hints
    /// or explicit invalidations.
    pub fn subscribe_invalidations(&self) -> broadcast::Receiver<QueryInvalidationNotice> {
        self.invalidation_tx.subscribe()
    }

    /// Reads the raw cached bytes for a normalized query key, if present.
    pub fn read_cached_bytes(&self, path: &str, template: &str, query: &str) -> Option<Vec<u8>> {
        let key = qs_normalize_key(path.to_string(), template.to_string(), query.to_string());
        self.cache
            .as_ref()?
            .load_for_key(key.canonical, key.segments)
            .map(|snap| snap.data)
    }

    /// Executes a GET query with `QsQueryCoordinator` generation gating and
    /// optional `QsSnapshotCache` stale-while-revalidate persistence.
    ///
    /// - When a fresh (non-stale, non-invalidated) cached entry exists and
    ///   `force_refresh` is `false`, returns it immediately without hitting the network.
    /// - When a live network fetch succeeds, persists sanitized bytes via
    ///   `QsSnapshotCache::save_with_policy` unless a concurrent local write
    ///   bumped the entry's generation.
    /// - When a live network fetch fails and a cached snapshot is available,
    ///   falls back to the stale cached snapshot (`stale = true`).
    pub async fn fetch_bytes(
        &self,
        path: &str,
        template: &str,
        query: &str,
        force_refresh: bool,
    ) -> Result<QueryFetchResult<Vec<u8>>> {
        let now_ms = unix_now_ms();
        let key = qs_normalize_key(path.to_string(), template.to_string(), query.to_string());
        let cached = self
            .cache
            .as_ref()
            .and_then(|c| c.load_for_key(key.canonical.clone(), key.segments.clone()));

        self.coordinator.register_entry(
            key.canonical.clone(),
            key.segments.clone(),
            key.resources.clone(),
            now_ms,
            cached.is_some(),
        );
        self.coordinator.touch_entry(key.canonical.clone(), now_ms);

        let should_fetch = force_refresh
            || cached.is_none()
            || self.coordinator.needs_fetch(key.canonical.clone(), now_ms);

        if !should_fetch && let Some(snap) = cached {
            return Ok(QueryFetchResult {
                key,
                value: snap.data,
                from_cache: true,
                stale: false,
                accepted_live_write: false,
            });
        }

        let api_path = if query.is_empty() {
            path.to_string()
        } else {
            format!("{path}?{query}")
        };
        let fetch_gen = self.coordinator.begin_fetch(key.canonical.clone(), now_ms);

        match self
            .http
            .request_bytes(Method::GET, &api_path, Option::<&()>::None, &[])
            .await
        {
            Ok(bytes) => {
                let completion =
                    self.coordinator
                        .complete_fetch(key.canonical.clone(), fetch_gen, true, false);
                if completion.accepted
                    && let Some(cache) = &self.cache
                    && let Err(err) = cache.save_with_policy(
                        key.canonical.clone(),
                        "GET".to_string(),
                        key.segments.clone(),
                        bytes.clone(),
                        unix_now_ms(),
                    )
                {
                    debug!(key = %key.canonical, error = %err, "snapshot cache write skipped");
                }
                Ok(QueryFetchResult {
                    key,
                    value: bytes,
                    from_cache: false,
                    stale: false,
                    accepted_live_write: completion.accepted,
                })
            }
            Err(err) => {
                let _ =
                    self.coordinator
                        .complete_fetch(key.canonical.clone(), fetch_gen, false, false);
                if let Some(snap) = cached {
                    Ok(QueryFetchResult {
                        key,
                        value: snap.data,
                        from_cache: true,
                        stale: true,
                        accepted_live_write: false,
                    })
                } else {
                    Err(err.into())
                }
            }
        }
    }

    /// Typed JSON convenience wrapper over [`Self::fetch_bytes`].
    pub async fn fetch_json<T: DeserializeOwned>(
        &self,
        path: &str,
        template: &str,
        query: &str,
        force_refresh: bool,
    ) -> Result<QueryFetchResult<T>> {
        let raw = self
            .fetch_bytes(path, template, query, force_refresh)
            .await?;
        let value = serde_json::from_slice(&raw.value)?;
        Ok(QueryFetchResult {
            key: raw.key,
            value,
            from_cache: raw.from_cache,
            stale: raw.stale,
            accepted_live_write: raw.accepted_live_write,
        })
    }

    /// Marks an entry as having an active UI observer (so invalidation includes
    /// it in `refetch_keys`).
    pub fn add_observer(&self, canonical_key: &str, active: bool) {
        self.coordinator
            .add_observer(canonical_key.to_string(), active);
    }

    /// Decrements observer count for a previously observed query key.
    pub fn remove_observer(&self, canonical_key: &str, active: bool) {
        self.coordinator
            .remove_observer(canonical_key.to_string(), active);
    }

    /// Bumps the entry's generation counter after an optimistic local write so
    /// any earlier in-flight fetch cannot overwrite newer local state.
    pub fn record_local_write(&self, canonical_key: &str) -> u64 {
        self.coordinator
            .record_local_write(canonical_key.to_string())
    }

    /// Routes one server SSE event through `se_live_update_invalidation` ->
    /// `QsQueryCoordinator::invalidate`, prunes affected cache entries, and
    /// broadcasts the invalidation notice to subscribers.
    pub fn apply_sse_event(&self, ev: &SeServerEvent) -> QueryInvalidationNotice {
        let se_inv = se_live_update_invalidation(ev.event_type.clone(), ev.ids.clone());
        let qs_inv = convert_invalidation(se_inv);
        self.apply_invalidation(&ev.event_type, qs_inv)
    }

    /// Applies an explicit [`QsInvalidation`] and notifies subscribers.
    pub fn apply_invalidation(
        &self,
        event_type: &str,
        invalidation: QsInvalidation,
    ) -> QueryInvalidationNotice {
        let now_ms = unix_now_ms();
        let effect = self
            .coordinator
            .invalidate(invalidation.clone(), now_ms, self.gc_idle_ms);

        if let Some(cache) = &self.cache {
            for key in &effect.invalidated_keys {
                let _ = cache.remove(key.clone());
            }
            for prefix in &invalidation.prefixes {
                if !prefix.is_empty() {
                    let prefix_path = format!("/{}", prefix.join("/"));
                    let _ = cache.remove_prefix(prefix_path);
                }
            }
        }

        let notice = QueryInvalidationNotice {
            event_type: event_type.to_string(),
            effect,
        };
        if !notice.effect.invalidated_keys.is_empty() || !notice.effect.refetch_keys.is_empty() {
            let _ = self.invalidation_tx.send(notice.clone());
        }
        notice
    }

    /// Marks all tracked entries stale on reconnect or cold start and returns
    /// keys that should be refetched immediately.
    pub fn reconcile_cold_start(&self) -> Vec<String> {
        self.coordinator.reconcile_cold_start()
    }

    /// Resets query generations and switches cache namespace on logout/profile change.
    pub fn reset_session(&self, next_namespace: Option<&str>) -> QsSessionReset {
        if let (Some(cache), Some(ns)) = (&self.cache, next_namespace) {
            cache.switch_namespace(ns.to_string());
        }
        self.coordinator
            .reset_for_session_switch(unix_now_ms(), true)
    }
}

fn convert_invalidation(se: SeQueryInvalidation) -> QsInvalidation {
    let scoped_entities = se
        .scoped_entities
        .into_iter()
        .map(|(entity, ids)| QsScopedEntity { entity, ids })
        .collect();
    QsInvalidation {
        resources: se.resources,
        prefixes: se.prefixes,
        scoped_entities,
    }
}

pub(crate) fn unix_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
