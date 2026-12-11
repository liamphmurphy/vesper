//! Two-way Apple sync. Ported from `server/internal/calendar/writeback.go`.
//!
//! Changes made in Vesper to items Apple should hold are queued in
//! `calendar_writebacks`; the Mac app's EventKit bridge receives them with each
//! sync, applies them through EventKit, and acknowledges. Apple's own changes
//! keep arriving through `Service::ingest_eventkit_sync`.
//!
//! Apple holds an item when the person connected EventKit and the item is
//! either Vesper's own (no source yet: it is created in Apple, then linked to
//! Apple's identifier) or came from Apple. Items from a CalDAV source stay put.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_db::models::{CalendarEvent, CalendarWriteback, Reminder};

use super::events::{EVENT_COLUMNS, REMINDER_COLUMNS};
use super::service::{Event, Service, db_err};

pub(crate) const WRITEBACK_KIND_EVENT: &str = "event";
pub(crate) const WRITEBACK_KIND_REMINDER: &str = "reminder";

const WRITEBACK_OP_CREATE: &str = "create";
const WRITEBACK_OP_UPDATE: &str = "update";
const WRITEBACK_OP_DELETE: &str = "delete";

/// Stops redelivering a change Apple keeps refusing.
const MAX_WRITEBACK_ATTEMPTS: i32 = 5;
/// Bounds one sync response.
pub(crate) const MAX_WRITEBACKS_PER_SYNC: i64 = 100;
const MAX_WRITEBACK_ERROR_LEN: usize = 500;

/// One Vesper change for the EventKit bridge to apply to Apple. `event` or
/// `reminder` carries the item's current state for creates and updates.
#[derive(Debug, Clone)]
pub struct Writeback {
    pub id: Uuid,
    pub item_kind: String,
    pub op: String,
    pub external_id: String,
    /// Echoed back in the acknowledgement, so a change made while Apple was
    /// applying this one isn't lost.
    pub queued_at: DateTime<Utc>,
    pub event: Option<Event>,
    pub reminder: Option<Reminder>,
}

/// How applying one [`Writeback`] went.
#[derive(Debug, Clone, Deserialize)]
pub struct WritebackAck {
    pub id: Uuid,
    pub ok: bool,
    pub queued_at: DateTime<Utc>,
    /// Apple's identifier for a created item, or the updated identifier when
    /// an update changes it (e.g. moving a recurring occurrence).
    #[serde(default)]
    pub external_id: String,
    /// The Apple calendar or list a created or updated item landed in.
    #[serde(default)]
    pub calendar_name: String,
    #[serde(default)]
    pub error: String,
}

/// The body of an acknowledgement batch.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct WritebackAckInput {
    #[serde(default)]
    pub results: Vec<WritebackAck>,
}

/// How a batch of acknowledgements was applied.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct WritebackAckResult {
    pub applied: usize,
    pub failed: usize,
}

/// The person's EventKit source, or `None` when they haven't connected Apple
/// Calendar & Reminders.
async fn eventkit_source_id(
    q: &mut PgConnection,
    ws: Uuid,
    user: Uuid,
) -> Result<Option<Uuid>, AppError> {
    sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM calendar_sources
		WHERE workspace_id = $1 AND user_id = $2 AND kind = 'eventkit' AND enabled
		ORDER BY created_at ASC
		LIMIT 1",
    )
    .bind(ws)
    .bind(user)
    .fetch_optional(q)
    .await
    .map_err(db_err)
}

/// Records that Vesper created or changed an item. A Vesper-own item is
/// created in Apple; an Apple item is updated there. A pending create or
/// update absorbs a later change, since the payload is read at delivery.
pub(crate) async fn queue_writeback(
    q: &mut PgConnection,
    ws: Uuid,
    user: Uuid,
    kind: &str,
    item_id: Uuid,
    source_id: Option<Uuid>,
    external_id: &str,
) -> Result<(), AppError> {
    let Some(ek) = eventkit_source_id(q, ws, user).await? else {
        return Ok(());
    };
    let op = match source_id {
        None => WRITEBACK_OP_CREATE,
        Some(s) if s == ek && !external_id.is_empty() => WRITEBACK_OP_UPDATE,
        Some(_) => return Ok(()),
    };
    sqlx::query(
        "INSERT INTO calendar_writebacks (workspace_id, user_id, item_kind, op, item_id, external_id)
		VALUES ($1, $2, $3, $4, $5, $6)
		ON CONFLICT (item_kind, item_id) WHERE op <> 'delete'
		DO UPDATE SET queued_at = now(), attempts = 0, last_error = ''",
    )
    .bind(ws)
    .bind(user)
    .bind(kind)
    .bind(op)
    .bind(item_id)
    .bind(external_id)
    .execute(q)
    .await
    .map_err(db_err)?;
    Ok(())
}

/// Records that Vesper deleted an item. Pending changes to it are dropped; an
/// item Apple holds is deleted there too.
pub(crate) async fn queue_writeback_delete(
    q: &mut PgConnection,
    ws: Uuid,
    user: Uuid,
    kind: &str,
    item_id: Uuid,
    source_id: Option<Uuid>,
    external_id: &str,
) -> Result<(), AppError> {
    sqlx::query(
        "DELETE FROM calendar_writebacks
		WHERE item_kind = $1 AND item_id = $2 AND op <> 'delete'",
    )
    .bind(kind)
    .bind(item_id)
    .execute(&mut *q)
    .await
    .map_err(db_err)?;
    let Some(source_id) = source_id else {
        return Ok(());
    };
    if external_id.is_empty() {
        return Ok(());
    }
    match eventkit_source_id(q, ws, user).await? {
        Some(ek) if ek == source_id => {}
        _ => return Ok(()),
    }
    sqlx::query(
        "INSERT INTO calendar_writebacks (workspace_id, user_id, item_kind, op, item_id, external_id)
		VALUES ($1, $2, $3, 'delete', $4, $5)",
    )
    .bind(ws)
    .bind(user)
    .bind(kind)
    .bind(item_id)
    .bind(external_id)
    .execute(q)
    .await
    .map_err(db_err)?;
    Ok(())
}

/// An outbox row that changes Apple's copy of an item, so an incoming Apple
/// version must be weighed against it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PendingWriteback {
    pub id: Uuid,
    pub queued_at: DateTime<Utc>,
}

/// Maps the Apple identifiers of a source's items to the Vesper update or
/// delete still waiting to reach Apple.
pub(crate) async fn pending_apple_changes(
    q: &mut PgConnection,
    ws: Uuid,
    user: Uuid,
    source_id: Uuid,
    kind: &str,
) -> Result<HashMap<String, PendingWriteback>, AppError> {
    let table = if kind == WRITEBACK_KIND_REMINDER {
        "reminders"
    } else {
        "calendar_events"
    };
    let sql = format!(
        "SELECT w.id, w.queued_at, w.external_id
		FROM calendar_writebacks w
		WHERE w.workspace_id = $1 AND w.user_id = $2 AND w.item_kind = $3
		  AND w.op = 'delete' AND w.external_id <> ''
		UNION ALL
		SELECT w.id, w.queued_at, i.external_id
		FROM calendar_writebacks w
		JOIN {table} i ON i.id = w.item_id
		WHERE w.workspace_id = $1 AND w.user_id = $2 AND w.item_kind = $3
		  AND w.op = 'update' AND i.source_id = $4 AND i.external_id <> ''"
    );
    let rows =
        sqlx::query_as::<_, (Uuid, DateTime<Utc>, String)>(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(ws)
            .bind(user)
            .bind(kind)
            .bind(source_id)
            .fetch_all(q)
            .await
            .map_err(db_err)?;
    Ok(rows
        .into_iter()
        .map(|(id, queued_at, ext)| (ext, PendingWriteback { id, queued_at }))
        .collect())
}

/// Decides a conflict between an incoming Apple version and a Vesper change
/// still waiting to reach Apple: the later change wins. With no modification
/// date from Apple, Vesper's queued change wins.
pub(crate) fn apple_wins(
    apple_modified: Option<DateTime<Utc>>,
    pending: &PendingWriteback,
) -> bool {
    apple_modified.is_some_and(|m| m > pending.queued_at)
}

/// Whether an incoming Apple version of an item should be stored. With a
/// Vesper change to it still waiting for Apple, the later change wins: a newer
/// Apple version drops the queued Vesper change.
pub(crate) async fn keep_apple_version(
    q: &mut PgConnection,
    pending: &HashMap<String, PendingWriteback>,
    ext_id: &str,
    apple_modified: Option<DateTime<Utc>>,
) -> Result<bool, AppError> {
    let Some(p) = pending.get(ext_id) else {
        return Ok(true);
    };
    if !apple_wins(apple_modified, p) {
        return Ok(false);
    }
    sqlx::query("DELETE FROM calendar_writebacks WHERE id = $1")
        .bind(p.id)
        .execute(q)
        .await
        .map_err(db_err)?;
    Ok(true)
}

/// Lists the changes waiting for Apple, with each item's current state,
/// dropping changes whose item has since disappeared.
pub(crate) async fn pending_writebacks(
    q: &mut PgConnection,
    ws: Uuid,
    user: Uuid,
) -> Result<Vec<Writeback>, AppError> {
    let all = sqlx::query_as::<_, CalendarWriteback>(
        "SELECT id, workspace_id, user_id, item_kind, op, item_id, external_id, queued_at, attempts, last_error, created_at
		FROM calendar_writebacks
		WHERE workspace_id = $1 AND user_id = $2 AND attempts < $3
		ORDER BY created_at ASC
		LIMIT $4",
    )
    .bind(ws)
    .bind(user)
    .bind(MAX_WRITEBACK_ATTEMPTS)
    .bind(MAX_WRITEBACKS_PER_SYNC)
    .fetch_all(&mut *q)
    .await
    .map_err(db_err)?;

    let mut out = Vec::with_capacity(all.len());
    for w in all {
        let mut wb = Writeback {
            id: w.id,
            item_kind: w.item_kind.clone(),
            op: w.op.clone(),
            external_id: w.external_id.clone(),
            queued_at: w.queued_at,
            event: None,
            reminder: None,
        };
        if w.op != WRITEBACK_OP_DELETE {
            let found = match w.item_kind.as_str() {
                WRITEBACK_KIND_EVENT => {
                    let row = sqlx::query_as::<_, CalendarEvent>(sqlx::AssertSqlSafe(format!(
                        "SELECT {EVENT_COLUMNS} FROM calendar_events WHERE id = $1 AND workspace_id = $2 AND user_id = $3"
                    )))
                    .bind(w.item_id)
                    .bind(ws)
                    .bind(user)
                    .fetch_optional(&mut *q)
                    .await
                    .map_err(db_err)?;
                    row.map(|r| {
                        wb.external_id = r.external_id.clone();
                        wb.event = Some(Event::from_row(r));
                    })
                    .is_some()
                }
                WRITEBACK_KIND_REMINDER => {
                    let row = sqlx::query_as::<_, Reminder>(sqlx::AssertSqlSafe(format!(
                        "SELECT {REMINDER_COLUMNS} FROM reminders WHERE id = $1 AND workspace_id = $2 AND user_id = $3"
                    )))
                    .bind(w.item_id)
                    .bind(ws)
                    .bind(user)
                    .fetch_optional(&mut *q)
                    .await
                    .map_err(db_err)?;
                    row.map(|r| {
                        wb.external_id = r.external_id.clone();
                        wb.reminder = Some(r);
                    })
                    .is_some()
                }
                // Go leaves an unknown kind delivered without a payload.
                _ => true,
            };
            if !found {
                sqlx::query("DELETE FROM calendar_writebacks WHERE id = $1")
                    .bind(w.id)
                    .execute(&mut *q)
                    .await
                    .map_err(db_err)?;
                continue;
            }
        }
        out.push(wb);
    }
    Ok(out)
}

/// Counts the changes Apple refused too often to retry.
pub(crate) async fn count_failed_writebacks(
    q: &mut PgConnection,
    ws: Uuid,
    user: Uuid,
) -> Result<i64, AppError> {
    sqlx::query_scalar::<_, i32>(
        "SELECT count(*)::int FROM calendar_writebacks
		WHERE workspace_id = $1 AND user_id = $2 AND attempts >= $3",
    )
    .bind(ws)
    .bind(user)
    .bind(MAX_WRITEBACK_ATTEMPTS)
    .fetch_one(q)
    .await
    .map(i64::from)
    .map_err(db_err)
}

fn table_and_name_col(kind: &str) -> (&'static str, &'static str) {
    if kind == WRITEBACK_KIND_REMINDER {
        ("reminders", "list_name")
    } else {
        ("calendar_events", "calendar_name")
    }
}

impl Service {
    /// Records how the EventKit bridge applied a batch of writebacks. A
    /// created item is linked to Apple's identifier so its Apple copy updates
    /// it instead of arriving as a duplicate. A change Vesper made after the
    /// delivery stays queued.
    pub async fn ack_eventkit_writebacks(
        &self,
        ws: Uuid,
        user: Uuid,
        input: WritebackAckInput,
    ) -> Result<WritebackAckResult, AppError> {
        if input.results.len() as i64 > MAX_WRITEBACKS_PER_SYNC {
            return Err(AppError::invalid(
                "results",
                format!("at most {MAX_WRITEBACKS_PER_SYNC} results"),
            ));
        }
        let mut res = WritebackAckResult::default();
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        let ek = eventkit_source_id(&mut tx, ws, user).await?;
        for a in &input.results {
            let row = sqlx::query_as::<_, (String, String, Uuid, DateTime<Utc>)>(
                "SELECT item_kind, op, item_id, queued_at FROM calendar_writebacks
				WHERE id = $1 AND workspace_id = $2 AND user_id = $3
				FOR UPDATE",
            )
            .bind(a.id)
            .bind(ws)
            .bind(user)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_err)?;
            let Some((kind, op, item_id, queued_at)) = row else {
                continue;
            };
            if !a.ok {
                res.failed += 1;
                let trimmed = a.error.trim();
                let msg: String = trimmed.chars().take(MAX_WRITEBACK_ERROR_LEN).collect();
                sqlx::query("UPDATE calendar_writebacks SET attempts = attempts + 1, last_error = $2 WHERE id = $1")
                    .bind(a.id)
                    .bind(msg)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_err)?;
                continue;
            }
            res.applied += 1;
            let changed_since = queued_at > a.queued_at;
            let ext = a.external_id.trim();
            let cal_name = a.calendar_name.trim();
            match op.as_str() {
                WRITEBACK_OP_CREATE => {
                    let Some(ek) = ek.filter(|_| !ext.is_empty()) else {
                        return Err(AppError::invalid(
                            "external_id",
                            "a created item needs Apple's identifier",
                        ));
                    };
                    link_created_item(&mut tx, ws, user, ek, &kind, item_id, ext, cal_name).await?;
                    if changed_since {
                        // The person changed it again while Apple created it.
                        sqlx::query(
                            "UPDATE calendar_writebacks SET op = 'update', external_id = $2, attempts = 0, last_error = ''
							WHERE id = $1",
                        )
                        .bind(a.id)
                        .bind(ext)
                        .execute(&mut *tx)
                        .await
                        .map_err(db_err)?;
                        continue;
                    }
                }
                WRITEBACK_OP_UPDATE => {
                    if let (false, Some(ek)) = (ext.is_empty(), ek) {
                        link_created_item(&mut tx, ws, user, ek, &kind, item_id, ext, cal_name)
                            .await?;
                        if changed_since {
                            sqlx::query(
                                "UPDATE calendar_writebacks SET external_id = $2 WHERE id = $1",
                            )
                            .bind(a.id)
                            .bind(ext)
                            .execute(&mut *tx)
                            .await
                            .map_err(db_err)?;
                            continue;
                        }
                    } else if !cal_name.is_empty() {
                        let (table, name_col) = table_and_name_col(&kind);
                        sqlx::query(sqlx::AssertSqlSafe(format!(
                            "UPDATE {table}
							SET {name_col} = $4, updated_at = now()
							WHERE id = $1 AND workspace_id = $2 AND user_id = $3"
                        )))
                        .bind(item_id)
                        .bind(ws)
                        .bind(user)
                        .bind(cal_name)
                        .execute(&mut *tx)
                        .await
                        .map_err(db_err)?;
                        if changed_since {
                            continue;
                        }
                    } else if changed_since {
                        continue;
                    }
                }
                _ => {
                    if changed_since {
                        continue;
                    }
                }
            }
            sqlx::query("DELETE FROM calendar_writebacks WHERE id = $1")
                .bind(a.id)
                .execute(&mut *tx)
                .await
                .map_err(db_err)?;
        }
        tx.commit().await.map_err(db_err)?;
        Ok(res)
    }
}

/// Points a Vesper-own item at the Apple copy just created from it, removing a
/// copy a sync may already have imported under that ID.
#[allow(clippy::too_many_arguments)]
async fn link_created_item(
    tx: &mut PgConnection,
    ws: Uuid,
    user: Uuid,
    ek: Uuid,
    kind: &str,
    item_id: Uuid,
    ext: &str,
    calendar_name: &str,
) -> Result<(), AppError> {
    let (table, name_col) = table_and_name_col(kind);
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DELETE FROM {table}
		WHERE workspace_id = $1 AND user_id = $2 AND source_id = $3 AND external_id = $4 AND id <> $5"
    )))
    .bind(ws)
    .bind(user)
    .bind(ek)
    .bind(ext)
    .bind(item_id)
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE {table}
		SET source_id = $4, external_id = $5,
		    {name_col} = CASE WHEN $6::text <> '' THEN $6::text ELSE {name_col} END,
		    updated_at = now()
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3"
    )))
    .bind(item_id)
    .bind(ws)
    .bind(user)
    .bind(ek)
    .bind(ext)
    .bind(calendar_name)
    .execute(&mut *tx)
    .await
    .map_err(db_err)?;
    Ok(())
}
