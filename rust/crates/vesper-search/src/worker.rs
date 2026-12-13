//! The background worker that keeps the index in step with the outbox.

use std::time::Duration;

use sqlx::PgPool;
use sqlx::postgres::{PgListener, PgPoolOptions};
use tokio_util::sync::CancellationToken;

const CHANNEL: &str = "search_outbox";
/// Changes arriving within this window are applied in one commit.
const BATCH_WINDOW: Duration = Duration::from_millis(250);
/// A safety net for a missed notification.
const SWEEP: Duration = Duration::from_secs(30);
const BACKOFF_MIN: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(60);

/// Opens `pool`'s index (rebuilding it if needed), then applies the outbox
/// whenever `search_outbox` is notified, until `cancel`. `LISTEN` runs on its
/// own one-connection pool so it never holds a slot of the shared one.
pub async fn run_worker(pool: PgPool, cancel: CancellationToken) {
    let mut backoff = BACKOFF_MIN;
    let idx = loop {
        let opened = tokio::select! {
            () = cancel.cancelled() => return,
            r = crate::index(&pool) => r,
        };
        match opened {
            Ok(idx) => break idx,
            Err(err) => {
                tracing::warn!(err = %err, "search index unavailable; retrying");
                tokio::select! {
                    () = cancel.cancelled() => return,
                    () = tokio::time::sleep(backoff) => {}
                }
                backoff = (backoff * 2).min(BACKOFF_MAX);
            }
        }
    };
    tracing::info!(docs = idx.num_docs(), "search index ready");

    let listener_pool = PgPoolOptions::new()
        .max_connections(1)
        .max_lifetime(None)
        .idle_timeout(None)
        .connect_lazy_with((*pool.connect_options()).clone());
    let drain = |why: &'static str| {
        let idx = idx.clone();
        let pool = pool.clone();
        async move {
            let res = match pool.acquire().await {
                Ok(mut conn) => idx.catch_up(&mut conn).await.map(|_| ()),
                Err(e) => Err(e.into()),
            };
            if let Err(err) = res {
                tracing::warn!(err = %err, why, "search outbox drain failed");
            }
        }
    };

    backoff = BACKOFF_MIN;
    while !cancel.is_cancelled() {
        let connected = tokio::select! {
            () = cancel.cancelled() => break,
            r = async {
                let mut l = PgListener::connect_with(&listener_pool).await?;
                l.eager_reconnect(false);
                l.listen(CHANNEL).await?;
                Ok::<_, sqlx::Error>(l)
            } => r,
        };
        let mut listener = match connected {
            Ok(l) => l,
            Err(err) => {
                tracing::debug!(err = %err, "search outbox LISTEN failed; backing off");
                tokio::select! {
                    () = cancel.cancelled() => break,
                    () = tokio::time::sleep(backoff) => {}
                }
                backoff = (backoff * 2).min(BACKOFF_MAX);
                continue;
            }
        };
        backoff = BACKOFF_MIN;
        // Whatever was queued before LISTEN took effect.
        drain("listen").await;
        let mut sweep = tokio::time::interval(SWEEP);
        sweep.tick().await;
        loop {
            tokio::select! {
                () = cancel.cancelled() => break,
                _ = sweep.tick() => drain("sweep").await,
                msg = listener.try_recv() => match msg {
                    Ok(Some(_)) => {
                        tokio::select! {
                            () = cancel.cancelled() => break,
                            () = tokio::time::sleep(BATCH_WINDOW) => {}
                        }
                        drain("notify").await;
                    }
                    Ok(None) | Err(_) => break,
                },
            }
        }
    }
    listener_pool.close().await;
}
