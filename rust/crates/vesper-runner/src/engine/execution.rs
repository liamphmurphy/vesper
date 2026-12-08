//! Execution leases: a claimed run setup or turn stays owned only while its
//! worker lives. Port of `server/internal/runner/execution.go`.
//!
//! Go threads the lease token through `context.Context` (`executionKey`);
//! here it travels in [`Ctx`] beside the cancellation token. The helpers that
//! map store results onto [`AppError`] live here too.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use futures_util::future::BoxFuture;
use sqlx::{PgConnection, Postgres, Transaction};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use vesper_core::error::AppError;

use super::chat::{idle_chat, lock_run_chat};
use super::process::CONTROL_TIMEOUT;
use super::runner_lifecycle::Runner;
use crate::store::chat as qc;
use crate::store::runner as qr;
use crate::store::runs as qs;

/// How long a claim lasts before it must be renewed.
pub const EXECUTION_TTL: Duration = Duration::from_secs(60);

/// What Go's runner carries in a `context.Context`: cancellation, and the
/// execution lease the work holds, if any.
#[derive(Clone, Debug, Default)]
pub struct Ctx {
    pub cancel: CancellationToken,
    pub execution: Option<Uuid>,
}

impl Ctx {
    pub fn new(cancel: CancellationToken) -> Ctx {
        Ctx {
            cancel,
            execution: None,
        }
    }

    /// Go's `ctx.Err() != nil`.
    pub fn is_cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    /// A context cancelled with this one or on its own (`context.WithCancel`).
    pub fn child(&self) -> Ctx {
        Ctx {
            cancel: self.cancel.child_token(),
            execution: self.execution,
        }
    }

    /// The same values, never cancelled (`context.WithoutCancel`).
    pub fn without_cancel(&self) -> Ctx {
        Ctx {
            cancel: CancellationToken::new(),
            execution: self.execution,
        }
    }
}

/// A database error as an [`AppError`].
pub(crate) fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

/// A `:one` query's row, or Go's `pgx.ErrNoRows` (see [`is_no_rows`]).
pub(crate) fn one<T>(r: sqlx::Result<Option<T>>) -> Result<T, AppError> {
    r.map_err(db)?.ok_or_else(|| db(sqlx::Error::RowNotFound))
}

/// Go's `errors.Is(err, pgx.ErrNoRows)`.
pub(crate) fn is_no_rows(e: &AppError) -> bool {
    match e {
        AppError::Internal(inner) => matches!(
            inner.downcast_ref::<sqlx::Error>(),
            Some(sqlx::Error::RowNotFound)
        ),
        _ => false,
    }
}

/// Runs `fut` until `ctx` is cancelled, as Go's context-bound calls do.
pub(crate) async fn cancellable<T>(
    ctx: &Ctx,
    fut: impl Future<Output = Result<T, AppError>>,
) -> Result<T, AppError> {
    tokio::select! {
        r = fut => r,
        () = ctx.cancel.cancelled() => Err(AppError::internal("context canceled")),
    }
}

/// Runs `fut` within Go's `controlTimeout`, or until `ctx` is cancelled.
pub(crate) async fn control<T>(
    ctx: &Ctx,
    fut: impl Future<Output = sqlx::Result<T>>,
) -> Result<T, AppError> {
    tokio::select! {
        r = tokio::time::timeout(CONTROL_TIMEOUT, fut) => match r {
            Ok(r) => r.map_err(db),
            Err(_) => Err(AppError::internal("context deadline exceeded")),
        },
        () = ctx.cancel.cancelled() => Err(AppError::internal("context canceled")),
    }
}

/// Fails when `ctx` carries a lease the run no longer holds (Go
/// `verifyExecution`).
pub async fn verify_execution(
    ctx: &Ctx,
    conn: &mut PgConnection,
    run_id: Uuid,
) -> Result<(), AppError> {
    if let Some(token) = ctx.execution {
        let owned = qr::owns_run_execution(&mut *conn, run_id, Some(token))
            .await
            .map_err(db)?;
        if !owned {
            return Err(AppError::internal("execution lease was lost"));
        }
    }
    Ok(())
}

/// When the lease guard fires: 15 seconds before `until`.
fn guard_at(until: DateTime<Utc>) -> tokio::time::Instant {
    let left = (until - chrono::Duration::seconds(15)) - Utc::now();
    tokio::time::Instant::now() + left.to_std().unwrap_or(Duration::ZERO)
}

impl Runner {
    /// Keeps a claim alive only while its worker exists. Losing the lease
    /// cancels the work before another runner may reclaim it. Releasing an
    /// unfinished claim makes it eligible for recovery even if this runner is
    /// live.
    #[allow(clippy::too_many_arguments)]
    pub async fn execute<F, Fut>(
        self: &Arc<Self>,
        ctx: &Ctx,
        id: Uuid,
        turn: bool,
        token: Option<Uuid>,
        expires: Option<DateTime<Utc>>,
        work: F,
    ) where
        F: FnOnce(Ctx) -> Fut,
        Fut: Future<Output = ()>,
    {
        let wctx = Ctx {
            cancel: ctx.cancel.child_token(),
            execution: token,
        };
        let done = CancellationToken::new();
        let guard = {
            let r = Arc::clone(self);
            let wctx = wctx.clone();
            let done = done.clone();
            tokio::spawn(async move {
                r.guard_lease(&wctx, &done, id, turn, token, expires).await;
                wctx.cancel.cancel();
            })
        };
        work(wctx.clone()).await;
        done.cancel();
        wctx.cancel.cancel();
        let _ = guard.await;
        let released = if turn {
            tokio::time::timeout(
                CONTROL_TIMEOUT,
                qr::release_turn_execution(&self.pool, id, token),
            )
            .await
        } else {
            tokio::time::timeout(
                CONTROL_TIMEOUT,
                qr::release_setup_execution(&self.pool, id, token),
            )
            .await
        };
        match released {
            Ok(Ok(())) => {}
            Ok(Err(err)) => tracing::warn!(%id, %err, "release execution lease"),
            Err(_) => {
                tracing::warn!(%id, err = "context deadline exceeded", "release execution lease")
            }
        }
    }

    /// Renews the lease every 10 seconds; returns (cancelling the work) once
    /// it's lost, can't be renewed in time, or the work is done.
    async fn guard_lease(
        &self,
        ctx: &Ctx,
        done: &CancellationToken,
        id: Uuid,
        turn: bool,
        token: Option<Uuid>,
        expires: Option<DateTime<Utc>>,
    ) {
        // A claim always carries its expiry; one without fires the guard at
        // once (Go's time.Until on a nil pointer would panic instead).
        let guard = tokio::time::sleep_until(guard_at(expires.unwrap_or_else(Utc::now)));
        tokio::pin!(guard);
        let mut tick = tokio::time::interval_at(
            tokio::time::Instant::now() + Duration::from_secs(10),
            Duration::from_secs(10),
        );
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                () = done.cancelled() => return,
                () = ctx.cancel.cancelled() => return,
                () = &mut guard => {
                    tracing::warn!(%id, "execution lease could not be renewed; stopping worker");
                    return;
                }
                _ = tick.tick() => {
                    let until = Utc::now() + chrono::Duration::seconds(EXECUTION_TTL.as_secs() as i64);
                    let renewed = if turn {
                        control(ctx, qr::renew_turn_execution(&self.pool, Some(until), id, token)).await
                    } else {
                        control(ctx, qr::renew_setup_execution(&self.pool, Some(until), id, token)).await
                    };
                    match renewed {
                        Ok(None) => {
                            tracing::warn!(%id, "execution lease was replaced; stopping worker");
                            return;
                        }
                        Ok(Some(_)) => guard.as_mut().reset(guard_at(until)),
                        Err(_) => {}
                    }
                }
            }
        }
    }

    /// Requeues work whose lease lapsed. Safe during normal polling: active
    /// execution leases are never reset, and unlike `recover` it doesn't
    /// clean up backend processes.
    pub async fn reconcile(&self, ctx: &Ctx) -> Result<(), AppError> {
        let work = async {
            let me = Some(self.cfg.id.as_str());
            qr::requeue_starting(&self.pool, me).await.map_err(db)?;
            qr::requeue_interrupted(&self.pool, me).await.map_err(db)?;
            self.resume_stranded().await?;
            let rows = qr::abandoned_chat_cancellations(&self.pool, me)
                .await
                .map_err(db)?;
            for row in rows {
                let mut tx = self.pool.begin().await.map_err(db)?;
                self.release_abandoned_chat(&mut tx, row.id, row.workspace_id)
                    .await?;
                tx.commit().await.map_err(db)?;
            }
            Ok(())
        };
        tokio::select! {
            r = tokio::time::timeout(CONTROL_TIMEOUT, work) => match r {
                Ok(r) => r,
                Err(_) => Err(AppError::internal("context deadline exceeded")),
            },
            () = ctx.cancel.cancelled() => Err(AppError::internal("context canceled")),
        }
    }

    /// Idles a paused chat whose stopped turn's lease lapsed and delivers the
    /// message that interrupted it.
    async fn release_abandoned_chat(
        &self,
        tx: &mut Transaction<'static, Postgres>,
        run_id: Uuid,
        workspace_id: Uuid,
    ) -> Result<(), AppError> {
        let chat = lock_run_chat(&mut *tx, run_id, workspace_id).await?;
        let run = one(qs::lock_run(&mut **tx, run_id).await)?;
        if run.state != "paused" {
            return Ok(());
        }
        qc::finish_unfinished_chat_turns(&mut **tx, run.id)
            .await
            .map_err(db)?;
        idle_chat(&mut *tx, &chat, &run, "idle").await?;
        self.runs_service()
            .resume_interrupted_chat(&mut *tx, chat.id, run.id, None, 0)
            .await
    }

    /// Retries a chat transaction, reusing the completed result rather than
    /// invoking the harness again. Each attempt has a deadline; exhausted
    /// attempts leave a lease that can be recovered when storage is
    /// available again.
    pub async fn retry_chat_transaction<F>(&self, ctx: &Ctx, mut f: F) -> Result<(), AppError>
    where
        F: for<'t> FnMut(
            &'t mut Transaction<'static, Postgres>,
        ) -> BoxFuture<'t, Result<(), AppError>>,
    {
        let mut last = Ok(());
        for attempt in 0..3u64 {
            let once = async {
                let mut tx = self.pool.begin().await.map_err(db)?;
                f(&mut tx).await?;
                tx.commit().await.map_err(db)
            };
            last = tokio::select! {
                r = tokio::time::timeout(CONTROL_TIMEOUT, once) => match r {
                    Ok(r) => r,
                    Err(_) => Err(AppError::internal("context deadline exceeded")),
                },
                () = ctx.cancel.cancelled() => Err(AppError::internal("context canceled")),
            };
            if last.is_ok() || ctx.is_cancelled() {
                return last;
            }
            if attempt < 2 {
                tokio::select! {
                    () = tokio::time::sleep(Duration::from_millis((attempt + 1) * 100)) => {}
                    () = ctx.cancel.cancelled() => {}
                }
            }
        }
        last
    }
}

#[cfg(test)]
#[path = "execution_tests.rs"]
mod tests;
