//! Background duplicate-memory consolidation, ported from
//! `server/internal/memory/consolidate.go`.

use std::collections::HashSet;
use std::future::Future;
use std::time::Duration;

use chrono::{DateTime, Utc};
use sqlx::PgPool;
use tracing::{info, warn};
use uuid::Uuid;
use vesper_core::error::AppError;

use super::{MAX_REASON, Owner, Service, truncate};

/// Consolidation thresholds. Stricter than `Save`'s near-duplicate check:
/// nobody confirms what the pass merges, so it only retires entries that are
/// clearly the same thing.
const CONSOLIDATE_TITLE: f64 = 0.75;
const CONSOLIDATE_SUMMARY: f64 = 0.85;
const CONSOLIDATE_BATCH: i64 = 500;

/// One entry the consolidation pass retired in favour of another.
#[derive(Debug, Clone, PartialEq)]
pub struct Merge {
    pub owner: Owner,
    pub retired_id: Uuid,
    pub kept_id: Uuid,
    /// Titles, for the log.
    pub retired: String,
    pub kept: String,
    pub score: f64,
}

#[derive(Debug, sqlx::FromRow)]
struct DuplicatePairRow {
    workspace_id: Uuid,
    user_id: Uuid,
    persona_id: Option<Uuid>,
    keep_id: Uuid,
    keep_title: String,
    retire_id: Uuid,
    retire_title: String,
    retire_updated_at: DateTime<Utc>,
    score: f64,
}

/// Joined error returned when one or more rows failed during consolidation.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct JoinedErrors(String);

impl Service {
    /// Merges each person's duplicate memories: of two live entries of the
    /// same memory (the person's own, or one persona's; moments never merge)
    /// and type with a near-identical title or summary, the older one is
    /// retired in favour of the more recently changed one.
    ///
    /// Returns the merges completed along with any non-fatal errors encountered.
    pub async fn consolidate(&self) -> (Vec<Merge>, Option<AppError>) {
        let mut out = Vec::new();
        let mut errs: Vec<String> = Vec::new();
        loop {
            let pairs: Vec<DuplicatePairRow> = match sqlx::query_as(
                "SELECT a.workspace_id, a.user_id, a.persona_id,
                        a.id AS keep_id, a.title AS keep_title,
                        b.id AS retire_id, b.title AS retire_title, b.updated_at AS retire_updated_at,
                        greatest(
                          similarity(lower(a.title), lower(b.title)),
                          CASE WHEN a.summary <> '' AND b.summary <> ''
                               THEN similarity(lower(a.summary), lower(b.summary))
                               ELSE 0 END
                        )::float8 AS score
                 FROM memories a
                 JOIN memories b
                   ON b.workspace_id = a.workspace_id
                  AND b.user_id = a.user_id
                  AND b.persona_id IS NOT DISTINCT FROM a.persona_id
                  AND b.space_id IS NOT DISTINCT FROM a.space_id
                  AND b.type = a.type
                  AND (b.updated_at, b.id) < (a.updated_at, a.id)
                  AND b.superseded_by IS NULL
                  AND NOT b.consolidation_exempt
                 WHERE a.superseded_by IS NULL
                   AND NOT a.consolidation_exempt
                   AND a.type <> 'moment'
                   AND (similarity(lower(a.title), lower(b.title)) >= $1::float8
                        OR (a.summary <> '' AND b.summary <> ''
                            AND similarity(lower(a.summary), lower(b.summary)) >= $2::float8))
                 ORDER BY a.workspace_id, a.user_id, a.updated_at DESC, a.id DESC, score DESC
                 LIMIT $3",
            )
            .bind(CONSOLIDATE_TITLE)
            .bind(CONSOLIDATE_SUMMARY)
            .bind(CONSOLIDATE_BATCH)
            .fetch_all(&self.pool)
            .await
            {
                Ok(p) => p,
                Err(e) => {
                    errs.push(e.to_string());
                    return (out, join_errors(errs));
                }
            };

            let mut n = 0usize;
            let mut retired: HashSet<Uuid> = HashSet::new();
            for p in &pairs {
                if retired.contains(&p.keep_id) || retired.contains(&p.retire_id) {
                    continue;
                }
                let reason = truncate(
                    &format!(
                        "Merged into \u{201c}{}\u{201d} by memory consolidation (duplicate)",
                        p.keep_title
                    ),
                    MAX_REASON,
                );
                let res: Result<Option<(Uuid,)>, sqlx::Error> = sqlx::query_as(
                    "UPDATE memories m
                     SET superseded_by = $2, retired_reason = $6::text, retired_at = now(), updated_at = now()
                     WHERE m.id = $1 AND m.workspace_id = $3 AND m.user_id = $4
                       AND m.superseded_by IS NULL AND m.updated_at = $5
                       AND EXISTS (
                         SELECT 1 FROM memories n
                         WHERE n.id = $2 AND n.workspace_id = $3 AND n.user_id = $4
                           AND n.persona_id IS NOT DISTINCT FROM m.persona_id
                           AND n.space_id IS NOT DISTINCT FROM m.space_id
                           AND n.superseded_by IS NULL
                         FOR SHARE
                       )
                     RETURNING m.id",
                )
                .bind(p.retire_id)
                .bind(p.keep_id)
                .bind(p.workspace_id)
                .bind(p.user_id)
                .bind(p.retire_updated_at)
                .bind(&reason)
                .fetch_optional(&self.pool)
                .await;

                match res {
                    Ok(None) => continue, // changed, retired or deleted since pairs were read
                    Ok(Some(_)) => {
                        retired.insert(p.retire_id);
                        n += 1;
                        out.push(Merge {
                            owner: Owner {
                                workspace_id: p.workspace_id,
                                user_id: p.user_id,
                                persona_id: p.persona_id,
                                ..Owner::default()
                            },
                            retired_id: p.retire_id,
                            kept_id: p.keep_id,
                            retired: p.retire_title.clone(),
                            kept: p.keep_title.clone(),
                            score: p.score,
                        });
                    }
                    Err(e) => {
                        errs.push(format!("retire {} into {}: {e}", p.retire_id, p.keep_id));
                    }
                }
            }

            if (pairs.len() as i64) < CONSOLIDATE_BATCH || n == 0 {
                return (out, join_errors(errs));
            }
        }
    }
}

fn join_errors(errs: Vec<String>) -> Option<AppError> {
    if errs.is_empty() {
        None
    } else {
        Some(AppError::internal(JoinedErrors(errs.join("\n"))))
    }
}

/// Consolidates every `interval` until `shutdown` resolves, logging each merge.
pub async fn run_consolidation<F: Future<Output = ()>>(
    pool: PgPool,
    interval: Duration,
    shutdown: F,
) {
    let svc = Service::new(pool);
    let mut ticker = tokio::time::interval(interval);
    // First tick fires immediately; consume it since we run immediately below.
    ticker.tick().await;
    tokio::pin!(shutdown);
    loop {
        let (merges, err) = svc.consolidate().await;
        for m in &merges {
            info!(
                user = %m.owner.user_id,
                retired = %m.retired_id,
                kept = %m.kept_id,
                score = m.score,
                "memory consolidation: merged duplicate"
            );
        }
        if let Some(err) = err {
            warn!(err = %err, "memory consolidation");
        }
        tokio::select! {
            _ = &mut shutdown => return,
            _ = ticker.tick() => {}
        }
    }
}
