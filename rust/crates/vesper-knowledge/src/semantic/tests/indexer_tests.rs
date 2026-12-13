//! The change-driven indexer (`indexer.rs`): writes reach the semantic index
//! through the search outbox's change feed, with no poll interval or sweep.

use std::sync::Arc;
use std::time::Duration;

use sqlx::PgPool;
use uuid::Uuid;

use super::super::test_support::{Fx, setup};
use super::super::*;
use crate::memory::{Input, Owner, Source};

const HOUR: Duration = Duration::from_secs(3600);

/// Fast debounce; no catch-up passes, sweeps or polling within the test.
fn config() -> IndexerConfig {
    IndexerConfig {
        startup_delay: Duration::ZERO,
        quiet: Duration::from_millis(50),
        max_delay: Duration::from_millis(200),
        quiet_throttled: Duration::from_millis(50),
        budget: 100_000,
        budget_throttled: 100_000,
        catch_up: HOUR,
        catch_up_throttled: HOUR,
        sweep: HOUR,
        retry: Duration::from_millis(200),
    }
}

async fn remember(fx: &Fx, title: &str, summary: &str) -> Uuid {
    let owner = Owner {
        workspace_id: fx.ws,
        user_id: fx.me,
        ..Owner::default()
    };
    let src = Source {
        label: "test".into(),
        ..Source::default()
    };
    fx.memories()
        .save(
            &owner,
            Input {
                title: title.into(),
                summary: summary.into(),
                r#type: "work".into(),
                ..Input::default()
            },
            &src,
        )
        .await
        .expect("save memory")
        .memory
        .id
}

async fn chunks_of(pool: &PgPool, id: Uuid) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM semantic_embeddings WHERE source_id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .expect("count embeddings")
}

/// Waits up to 2 minutes (the startup pass embeds the seeded help pages; slow in debug builds under load) for `id`'s embedding count to satisfy `ok`.
async fn wait_for(pool: &PgPool, id: Uuid, what: &str, ok: impl Fn(i64) -> bool) {
    for _ in 0..2400 {
        if ok(chunks_of(pool, id).await) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{what}: timed out (chunks = {})", chunks_of(pool, id).await);
}

/// Applies the outbox the way the server's search worker does, which
/// broadcasts the changes to the semantic indexer.
async fn drain(pool: &PgPool) {
    let idx = vesper_search::index(pool).await.expect("search index");
    let mut conn = pool.acquire().await.expect("conn");
    idx.catch_up(&mut conn).await.expect("catch up");
}

#[tokio::test]
async fn changes_reach_the_semantic_index_without_waiting_for_a_poll() {
    let Some(fx) = setup().await else { return };
    let pool = fx.pool().clone();

    // Indexed by the startup full pass. Its outbox row is applied before the
    // indexer subscribes, so only the full pass can embed it.
    let before = remember(&fx, "Garden irrigation schedule", "Water the beds at dawn.").await;
    drain(&pool).await;

    let svc = Arc::new(Service::new(
        pool.clone(),
        Some(Arc::new(LocalConceptEmbedder)),
    ));
    let task = tokio::spawn({
        let svc = Arc::clone(&svc);
        async move { svc.run_change_indexer_with(config()).await }
    });
    wait_for(&pool, before, "startup full pass", |n| n > 0).await;

    // A new memory: no sweep or catch-up pass is due for an hour, so only the
    // change feed can get it embedded.
    let after = remember(
        &fx,
        "Quarterly tax filing",
        "Send receipts to the accountant.",
    )
    .await;
    assert_eq!(chunks_of(&pool, after).await, 0);
    drain(&pool).await;
    wait_for(&pool, after, "new memory from the change feed", |n| n > 0).await;

    // A deleted memory's change has no workspace; the cache places it and
    // the re-index drops its orphaned embedding.
    sqlx::query("DELETE FROM memories WHERE id = $1")
        .bind(after)
        .execute(&pool)
        .await
        .expect("delete memory");
    drain(&pool).await;
    wait_for(&pool, after, "deleted memory leaves the index", |n| n == 0).await;
    assert!(chunks_of(&pool, before).await > 0, "others stay indexed");

    task.abort();
    let _ = task.await;
}
