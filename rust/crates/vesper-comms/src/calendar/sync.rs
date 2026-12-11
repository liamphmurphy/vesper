//! Calendar sources, CalDAV sync, and EventKit batch ingestion.
//! Ported from `server/internal/calendar/sync.go`.

use chrono::{DateTime, Duration, Utc};
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::secrets::SecretsError;
use vesper_db::models::CalendarSource;

use super::caldav::{CalDavClient, validate_caldav_url};
use super::service::{
    DEFAULT_CALENDAR_NAME, DEFAULT_COLOR, DEFAULT_REMINDER_LIST, DEFAULT_TIMEZONE,
    EventKitSyncInput, EventKitSyncResult, PASSWORD_PACK_VERSION, Service, Source, SyncResult,
    UpsertSourceInput, attendees_json, clamp_priority, db_err, normalize_event_status,
};
use super::writeback::{
    WRITEBACK_KIND_EVENT, WRITEBACK_KIND_REMINDER, count_failed_writebacks, keep_apple_version,
    pending_apple_changes, pending_writebacks,
};

const SOURCE_COLUMNS: &str = "id, workspace_id, user_id, kind, name, caldav_url, username, password_enc, \
    color, enabled, last_synced_at, last_error, created_at, updated_at";

impl Source {
    fn from_row(row: CalendarSource) -> Self {
        Self {
            id: row.id,
            workspace_id: row.workspace_id,
            user_id: row.user_id,
            kind: row.kind,
            name: row.name,
            caldav_url: row.caldav_url,
            username: row.username,
            has_password: row.password_enc.is_some_and(|p| !p.is_empty()),
            color: row.color,
            enabled: row.enabled,
            last_synced_at: row.last_synced_at,
            last_error: row.last_error,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

// --- Password sealing helpers ---

fn password_scope(user: Uuid) -> String {
    format!("calendar:source:{}", user.hyphenated())
}

impl Service {
    fn seal_password(&self, ws: Uuid, user: Uuid, pw: &str) -> Result<Vec<u8>, AppError> {
        let sbox = self.secrets.secret_box().ok_or(SecretsError::NoKey)?;
        let sealed = sbox.seal(ws, &password_scope(user), pw.as_bytes())?;
        let nonce_len = u8::try_from(sealed.nonce.len()).map_err(|_| {
            AppError::internal(format!("unexpected nonce length {}", sealed.nonce.len()))
        })?;
        let mut packed = Vec::with_capacity(2 + sealed.nonce.len() + sealed.ciphertext.len());
        packed.push(PASSWORD_PACK_VERSION);
        packed.push(nonce_len);
        packed.extend_from_slice(&sealed.nonce);
        packed.extend_from_slice(&sealed.ciphertext);
        Ok(packed)
    }

    fn open_password(&self, ws: Uuid, user: Uuid, packed: &[u8]) -> Result<String, AppError> {
        if packed.is_empty() {
            return Ok(String::new());
        }
        let sbox = self.secrets.secret_box().ok_or(SecretsError::NoKey)?;
        if packed.len() < 3 || packed[0] != PASSWORD_PACK_VERSION {
            return Err(AppError::internal(
                "calendar password: unsupported ciphertext format",
            ));
        }
        let n_len = usize::from(packed[1]);
        if n_len == 0 || 2 + n_len >= packed.len() {
            return Err(AppError::internal(
                "calendar password: corrupted ciphertext",
            ));
        }
        let pt = sbox.open(
            ws,
            &password_scope(user),
            &packed[2..2 + n_len],
            &packed[2 + n_len..],
        )?;
        String::from_utf8(pt).map_err(|_| AppError::internal("calendar password: not valid UTF-8"))
    }

    // --- Sources ---

    /// Lists all calendar sources for the user in the workspace.
    pub async fn list_sources(&self, ws: Uuid, user: Uuid) -> Result<Vec<Source>, AppError> {
        let rows = sqlx::query_as::<_, CalendarSource>(sqlx::AssertSqlSafe(format!(
            "SELECT {SOURCE_COLUMNS}
		FROM calendar_sources
		WHERE workspace_id = $1 AND user_id = $2
		ORDER BY created_at ASC"
        )))
        .bind(ws)
        .bind(user)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(rows.into_iter().map(Source::from_row).collect())
    }

    /// Creates or updates a calendar source, encrypting the CalDAV password
    /// when provided. An update without a password keeps the stored one.
    pub async fn upsert_source(
        &self,
        ws: Uuid,
        user: Uuid,
        input: UpsertSourceInput,
    ) -> Result<Source, AppError> {
        let kind = input.kind.trim().to_lowercase();
        if kind != "eventkit" && kind != "caldav" {
            return Err(AppError::invalid("kind", "must be 'eventkit' or 'caldav'"));
        }
        let name = input.name.trim();
        if name.is_empty() {
            return Err(AppError::invalid("name", "is required"));
        }
        let caldav_url = input.caldav_url.trim();
        if kind == "caldav" {
            validate_caldav_url(caldav_url)
                .await
                .map_err(|e| AppError::invalid("caldav_url", e.to_string()))?;
        }
        let color = {
            let c = input.color.trim();
            if c.is_empty() { DEFAULT_COLOR } else { c }
        };
        let enabled = input.enabled.unwrap_or(true);
        let username = input.username.trim();

        let pw = input.password.trim();
        let pw_enc = if pw.is_empty() {
            None
        } else {
            Some(self.seal_password(ws, user, pw)?)
        };

        if let Some(id) = input.id.filter(|i| !i.is_nil()) {
            let row = if let Some(pw_enc) = pw_enc {
                sqlx::query_as::<_, CalendarSource>(sqlx::AssertSqlSafe(format!(
                    "UPDATE calendar_sources
				SET kind = $4, name = $5, caldav_url = $6, username = $7,
				    password_enc = $8, color = $9, enabled = $10, updated_at = now()
				WHERE id = $1 AND workspace_id = $2 AND user_id = $3
				RETURNING {SOURCE_COLUMNS}"
                )))
                .bind(id)
                .bind(ws)
                .bind(user)
                .bind(&kind)
                .bind(name)
                .bind(caldav_url)
                .bind(username)
                .bind(pw_enc)
                .bind(color)
                .bind(enabled)
                .fetch_optional(&self.pool)
                .await
            } else {
                sqlx::query_as::<_, CalendarSource>(sqlx::AssertSqlSafe(format!(
                    "UPDATE calendar_sources
				SET kind = $4, name = $5, caldav_url = $6, username = $7,
				    color = $8, enabled = $9, updated_at = now()
				WHERE id = $1 AND workspace_id = $2 AND user_id = $3
				RETURNING {SOURCE_COLUMNS}"
                )))
                .bind(id)
                .bind(ws)
                .bind(user)
                .bind(&kind)
                .bind(name)
                .bind(caldav_url)
                .bind(username)
                .bind(color)
                .bind(enabled)
                .fetch_optional(&self.pool)
                .await
            };
            return row
                .map_err(db_err)?
                .map(Source::from_row)
                .ok_or(AppError::NotFound);
        }

        let row = sqlx::query_as::<_, CalendarSource>(sqlx::AssertSqlSafe(format!(
            "INSERT INTO calendar_sources (workspace_id, user_id, kind, name, caldav_url, username, password_enc, color, enabled)
		VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
		RETURNING {SOURCE_COLUMNS}"
        )))
        .bind(ws)
        .bind(user)
        .bind(&kind)
        .bind(name)
        .bind(caldav_url)
        .bind(username)
        .bind(pw_enc)
        .bind(color)
        .bind(enabled)
        .fetch_one(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(Source::from_row(row))
    }

    /// Deletes a calendar source and cascades its synced events/reminders.
    pub async fn delete_source(&self, ws: Uuid, user: Uuid, id: Uuid) -> Result<(), AppError> {
        let done = sqlx::query(
            "DELETE FROM calendar_sources
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
        )
        .bind(id)
        .bind(ws)
        .bind(user)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        if done.rows_affected() == 0 {
            return Err(AppError::NotFound);
        }
        Ok(())
    }

    /// Fetches events/todos from a configured CalDAV source and upserts them.
    /// `None` bounds default to 30 days back and 180 days ahead.
    pub async fn sync_caldav_source(
        &self,
        ws: Uuid,
        user: Uuid,
        source_id: Uuid,
        start: Option<DateTime<Utc>>,
        end: Option<DateTime<Utc>>,
    ) -> Result<SyncResult, AppError> {
        let src = sqlx::query_as::<_, CalendarSource>(sqlx::AssertSqlSafe(format!(
            "SELECT {SOURCE_COLUMNS}
		FROM calendar_sources
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3"
        )))
        .bind(source_id)
        .bind(ws)
        .bind(user)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)?
        .ok_or(AppError::NotFound)?;
        if src.kind != "caldav" {
            return Err(AppError::invalid(
                "source_id",
                "source is not a CalDAV source",
            ));
        }

        let password =
            match self.open_password(ws, user, src.password_enc.as_deref().unwrap_or_default()) {
                Ok(p) => p,
                Err(e) => {
                    self.record_source_error(source_id, &e.to_string()).await;
                    return Err(e);
                }
            };

        let now = Utc::now();
        let start = start.unwrap_or(now - Duration::days(30));
        let end = end.unwrap_or(now + Duration::days(180));

        let client = CalDavClient {
            http_client: self.http_client.clone(),
        };
        let parsed = match client
            .fetch_range(
                &src.caldav_url,
                &src.username,
                &password,
                Some(start),
                Some(end),
            )
            .await
        {
            Ok(p) => p,
            Err(e) => {
                self.record_source_error(source_id, &e.to_string()).await;
                return Err(AppError::internal(e));
            }
        };

        let mut tx = self.pool.begin().await.map_err(db_err)?;

        let mut events_upserted = 0;
        let mut seen_event_ext_ids: Vec<String> = Vec::with_capacity(parsed.events.len());
        for ev in &parsed.events {
            let Some(start_at) = ev.start_at.filter(|_| !ev.external_id.is_empty()) else {
                continue;
            };
            seen_event_ext_ids.push(ev.external_id.clone());
            let cal_name = [
                ev.calendar_name.as_str(),
                src.name.as_str(),
                DEFAULT_CALENDAR_NAME,
            ]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or(DEFAULT_CALENDAR_NAME);
            let tz = if ev.timezone.is_empty() {
                DEFAULT_TIMEZONE
            } else {
                ev.timezone.as_str()
            };
            let end_at = ev.end_at.unwrap_or(start_at + Duration::hours(1));
            sqlx::query(
                "INSERT INTO calendar_events (
				workspace_id, user_id, source_id, external_id, calendar_name, calendar_color,
				title, notes, location, url, start_at, end_at, all_day, timezone,
				status, attendees_json, recurrence_rule
			) VALUES (
				$1, $2, $3, $4, $5, $6,
				$7, $8, $9, $10, $11, $12, $13, $14,
				$15, $16, $17
			)
			ON CONFLICT (workspace_id, user_id, source_id, external_id) WHERE external_id <> ''
			DO UPDATE SET
				calendar_name = EXCLUDED.calendar_name,
				calendar_color = EXCLUDED.calendar_color,
				title = EXCLUDED.title,
				notes = EXCLUDED.notes,
				location = EXCLUDED.location,
				url = EXCLUDED.url,
				start_at = EXCLUDED.start_at,
				end_at = EXCLUDED.end_at,
				all_day = EXCLUDED.all_day,
				timezone = EXCLUDED.timezone,
				status = EXCLUDED.status,
				attendees_json = EXCLUDED.attendees_json,
				recurrence_rule = EXCLUDED.recurrence_rule,
				updated_at = now()",
            )
            .bind(ws)
            .bind(user)
            .bind(source_id)
            .bind(&ev.external_id)
            .bind(cal_name)
            .bind(&src.color)
            .bind(&ev.title)
            .bind(&ev.notes)
            .bind(&ev.location)
            .bind(&ev.url)
            .bind(start_at)
            .bind(end_at)
            .bind(ev.all_day)
            .bind(tz)
            .bind(normalize_event_status(&ev.status))
            .bind(attendees_json(&ev.attendees)?)
            .bind(&ev.recurrence_rule)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
            events_upserted += 1;
        }

        let mut events_deleted = 0;
        if end > start {
            events_deleted = prune_events(
                &mut tx,
                ws,
                user,
                source_id,
                start,
                end,
                &seen_event_ext_ids,
            )
            .await?;
        }

        let mut reminders_upserted = 0;
        let mut seen_reminder_ext_ids: Vec<String> = Vec::with_capacity(parsed.todos.len());
        for td in &parsed.todos {
            if td.external_id.is_empty() {
                continue;
            }
            seen_reminder_ext_ids.push(td.external_id.clone());
            let list_name = [
                td.list_name.as_str(),
                src.name.as_str(),
                DEFAULT_REMINDER_LIST,
            ]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or(DEFAULT_REMINDER_LIST);
            upsert_reminder(
                &mut tx,
                ws,
                user,
                source_id,
                &td.external_id,
                list_name,
                &td.title,
                &td.notes,
                td.due_at,
                clamp_priority(td.priority),
                td.completed,
                td.completed_at,
            )
            .await?;
            reminders_upserted += 1;
        }

        let mut reminders_deleted = 0;
        if end > start {
            reminders_deleted = prune_reminders(
                &mut tx,
                ws,
                user,
                source_id,
                Some((start, end)),
                &seen_reminder_ext_ids,
            )
            .await?;
        }

        let synced_at = Utc::now();
        mark_synced(&mut tx, source_id, synced_at).await?;
        tx.commit().await.map_err(db_err)?;

        Ok(SyncResult {
            source_id,
            events_upserted,
            events_deleted,
            reminders_upserted,
            reminders_deleted,
            synced_at,
        })
    }

    // --- EventKit batch ingestion ---

    /// Performs an idempotent batch sync from the macOS EventKit bridge:
    /// ensures/reuses an 'eventkit' source, upserts events and reminders,
    /// prunes stale external IDs within the synced window, and returns the
    /// Vesper changes waiting to be written back to EventKit. An Apple version
    /// of an item with a Vesper change still waiting for Apple is kept only
    /// when Apple changed it later; otherwise Vesper's change stands and goes
    /// out in this response.
    ///
    /// An incoming event without a `start_at` is skipped (Go stored year 1).
    pub async fn ingest_eventkit_sync(
        &self,
        ws: Uuid,
        user: Uuid,
        input: EventKitSyncInput,
    ) -> Result<EventKitSyncResult, AppError> {
        let mut tx = self.pool.begin().await.map_err(db_err)?;

        let source_name = {
            let n = input.source_name.trim();
            if n.is_empty() {
                "Apple Calendar & Reminders"
            } else {
                n
            }
        };

        // Ensure or reuse the user's EventKit source.
        let existing = sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM calendar_sources
		WHERE workspace_id = $1 AND user_id = $2 AND kind = 'eventkit'
		ORDER BY created_at ASC
		LIMIT 1",
        )
        .bind(ws)
        .bind(user)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_err)?;
        let source_id = match existing {
            Some(id) => id,
            None => sqlx::query_scalar::<_, Uuid>(
                "INSERT INTO calendar_sources (workspace_id, user_id, kind, name, color, enabled)
			VALUES ($1, $2, 'eventkit', $3, $4, true)
			RETURNING id",
            )
            .bind(ws)
            .bind(user)
            .bind(source_name)
            .bind(DEFAULT_COLOR)
            .fetch_one(&mut *tx)
            .await
            .map_err(db_err)?,
        };

        let pending_events =
            pending_apple_changes(&mut tx, ws, user, source_id, WRITEBACK_KIND_EVENT).await?;
        let pending_reminders =
            pending_apple_changes(&mut tx, ws, user, source_id, WRITEBACK_KIND_REMINDER).await?;

        let mut events_upserted = 0;
        let mut seen_event_ext_ids: Vec<String> = Vec::with_capacity(input.events.len());
        for ev in &input.events {
            let ext_id = ev.external_id.trim();
            if ext_id.is_empty() {
                continue;
            }
            seen_event_ext_ids.push(ext_id.to_owned());
            if !keep_apple_version(&mut tx, &pending_events, ext_id, ev.last_modified_at).await? {
                continue;
            }
            let Some(start_at) = ev.start_at else {
                continue;
            };

            let or_default = |s: &str, d: &'static str| {
                let t = s.trim();
                if t.is_empty() {
                    d.to_owned()
                } else {
                    t.to_owned()
                }
            };
            let cal_name = or_default(&ev.calendar_name, DEFAULT_CALENDAR_NAME);
            let cal_color = or_default(&ev.calendar_color, DEFAULT_COLOR);
            let tz = or_default(&ev.timezone, DEFAULT_TIMEZONE);
            let end_at = ev.end_at.unwrap_or(
                start_at
                    + if ev.all_day {
                        Duration::hours(24)
                    } else {
                        Duration::hours(1)
                    },
            );

            sqlx::query(
                "INSERT INTO calendar_events (
				workspace_id, user_id, source_id, external_id, calendar_name, calendar_color,
				title, notes, location, location_title, location_lat, location_lng,
				url, start_at, end_at, all_day, timezone,
				status, attendees_json, recurrence_rule
			) VALUES (
				$1, $2, $3, $4, $5, $6,
				$7, $8, $9, $10, $11, $12,
				$13, $14, $15, $16, $17,
				$18, $19, $20
			)
			ON CONFLICT (workspace_id, user_id, source_id, external_id) WHERE external_id <> ''
			DO UPDATE SET
				calendar_name = EXCLUDED.calendar_name,
				calendar_color = EXCLUDED.calendar_color,
				title = EXCLUDED.title,
				notes = EXCLUDED.notes,
				location = EXCLUDED.location,
				location_title = CASE WHEN EXCLUDED.location_title <> '' THEN EXCLUDED.location_title ELSE calendar_events.location_title END,
				location_lat = COALESCE(EXCLUDED.location_lat, calendar_events.location_lat),
				location_lng = COALESCE(EXCLUDED.location_lng, calendar_events.location_lng),
				url = EXCLUDED.url,
				start_at = EXCLUDED.start_at,
				end_at = EXCLUDED.end_at,
				all_day = EXCLUDED.all_day,
				timezone = EXCLUDED.timezone,
				status = EXCLUDED.status,
				attendees_json = EXCLUDED.attendees_json,
				recurrence_rule = EXCLUDED.recurrence_rule,
				updated_at = now()",
            )
            .bind(ws)
            .bind(user)
            .bind(source_id)
            .bind(ext_id)
            .bind(cal_name)
            .bind(cal_color)
            .bind(&ev.title)
            .bind(&ev.notes)
            .bind(&ev.location)
            .bind(ev.location_title.trim())
            .bind(ev.location_lat)
            .bind(ev.location_lng)
            .bind(&ev.url)
            .bind(start_at)
            .bind(end_at)
            .bind(ev.all_day)
            .bind(tz)
            .bind(normalize_event_status(&ev.status))
            .bind(attendees_json(&ev.attendees)?)
            .bind(&ev.recurrence_rule)
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
            events_upserted += 1;
        }

        let mut events_deleted = 0;
        if let (Some(ws_start), Some(ws_end)) = (input.window_start, input.window_end)
            && ws_end > ws_start
        {
            events_deleted = prune_events(
                &mut tx,
                ws,
                user,
                source_id,
                ws_start,
                ws_end,
                &seen_event_ext_ids,
            )
            .await?;
        }

        let mut reminders_upserted = 0;
        let mut seen_reminder_ext_ids: Vec<String> = Vec::with_capacity(input.reminders.len());
        for r in &input.reminders {
            let ext_id = r.external_id.trim();
            if ext_id.is_empty() {
                continue;
            }
            seen_reminder_ext_ids.push(ext_id.to_owned());
            if !keep_apple_version(&mut tx, &pending_reminders, ext_id, r.last_modified_at).await? {
                continue;
            }
            let list_name = {
                let l = r.list_name.trim();
                if l.is_empty() {
                    DEFAULT_REMINDER_LIST
                } else {
                    l
                }
            };
            let completed_at = if r.completed {
                r.completed_at.or_else(|| Some(Utc::now()))
            } else {
                None
            };
            upsert_reminder(
                &mut tx,
                ws,
                user,
                source_id,
                ext_id,
                list_name,
                &r.title,
                &r.notes,
                r.due_at,
                clamp_priority(r.priority),
                r.completed,
                completed_at,
            )
            .await?;
            reminders_upserted += 1;
        }

        let mut reminders_deleted = 0;
        if input.prune_missing_reminders {
            reminders_deleted =
                prune_reminders(&mut tx, ws, user, source_id, None, &seen_reminder_ext_ids).await?;
        }

        let synced_at = Utc::now();
        mark_synced(&mut tx, source_id, synced_at).await?;
        let writebacks = pending_writebacks(&mut tx, ws, user).await?;
        let failed = count_failed_writebacks(&mut tx, ws, user).await?;
        tx.commit().await.map_err(db_err)?;

        Ok(EventKitSyncResult {
            source_id,
            events_upserted,
            events_deleted,
            reminders_upserted,
            reminders_deleted,
            writebacks,
            writebacks_failed: failed,
            synced_at,
        })
    }

    async fn record_source_error(&self, source_id: Uuid, message: &str) {
        let res = sqlx::query(
            "UPDATE calendar_sources SET last_error = $2, updated_at = now() WHERE id = $1",
        )
        .bind(source_id)
        .bind(message)
        .execute(&self.pool)
        .await;
        if let Err(err) = res {
            tracing::warn!(%source_id, %err, "record calendar source sync error");
        }
    }
}

async fn mark_synced(
    tx: &mut PgConnection,
    source_id: Uuid,
    at: DateTime<Utc>,
) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE calendar_sources
		SET last_synced_at = $2, last_error = '', updated_at = now()
		WHERE id = $1",
    )
    .bind(source_id)
    .bind(at)
    .execute(tx)
    .await
    .map_err(db_err)?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn upsert_reminder(
    tx: &mut PgConnection,
    ws: Uuid,
    user: Uuid,
    source_id: Uuid,
    ext_id: &str,
    list_name: &str,
    title: &str,
    notes: &str,
    due_at: Option<DateTime<Utc>>,
    priority: i32,
    completed: bool,
    completed_at: Option<DateTime<Utc>>,
) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO reminders (
				workspace_id, user_id, source_id, external_id, list_name,
				title, notes, due_at, priority, completed, completed_at
			) VALUES (
				$1, $2, $3, $4, $5,
				$6, $7, $8, $9, $10, $11
			)
			ON CONFLICT (workspace_id, user_id, source_id, external_id) WHERE external_id <> ''
			DO UPDATE SET
				list_name = EXCLUDED.list_name,
				title = EXCLUDED.title,
				notes = EXCLUDED.notes,
				due_at = EXCLUDED.due_at,
				priority = EXCLUDED.priority,
				completed = EXCLUDED.completed,
				completed_at = EXCLUDED.completed_at,
				updated_at = now()",
    )
    .bind(ws)
    .bind(user)
    .bind(source_id)
    .bind(ext_id)
    .bind(list_name)
    .bind(title)
    .bind(notes)
    .bind(due_at)
    .bind(priority)
    .bind(completed)
    .bind(completed_at)
    .execute(tx)
    .await
    .map_err(db_err)?;
    Ok(())
}

/// Deletes a source's events in `[start, end]` that the remote no longer
/// lists, sparing any with a writeback waiting for Apple.
async fn prune_events(
    tx: &mut PgConnection,
    ws: Uuid,
    user: Uuid,
    source_id: Uuid,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    seen: &[String],
) -> Result<usize, AppError> {
    let done = if seen.is_empty() {
        sqlx::query(
            "DELETE FROM calendar_events
				WHERE workspace_id = $1 AND user_id = $2 AND source_id = $3
				  AND external_id <> ''
				  AND end_at >= $4 AND start_at <= $5
				  AND NOT EXISTS (
					SELECT 1 FROM calendar_writebacks w
					WHERE w.workspace_id = calendar_events.workspace_id
					  AND w.user_id = calendar_events.user_id
					  AND w.item_kind = 'event'
					  AND w.item_id = calendar_events.id
				  )",
        )
        .bind(ws)
        .bind(user)
        .bind(source_id)
        .bind(start)
        .bind(end)
        .execute(tx)
        .await
    } else {
        sqlx::query(
            "DELETE FROM calendar_events
				WHERE workspace_id = $1 AND user_id = $2 AND source_id = $3
				  AND external_id <> ''
				  AND end_at >= $4 AND start_at <= $5
				  AND NOT (external_id = ANY($6))
				  AND NOT EXISTS (
					SELECT 1 FROM calendar_writebacks w
					WHERE w.workspace_id = calendar_events.workspace_id
					  AND w.user_id = calendar_events.user_id
					  AND w.item_kind = 'event'
					  AND w.item_id = calendar_events.id
				  )",
        )
        .bind(ws)
        .bind(user)
        .bind(source_id)
        .bind(start)
        .bind(end)
        .bind(seen)
        .execute(tx)
        .await
    };
    Ok(done.map_err(db_err)?.rows_affected() as usize)
}

/// Deletes a source's reminders the remote no longer lists, sparing any with a
/// writeback waiting for Apple. With a window (CalDAV), only reminders due in
/// it, or undated, are considered; without one (EventKit), all of them.
async fn prune_reminders(
    tx: &mut PgConnection,
    ws: Uuid,
    user: Uuid,
    source_id: Uuid,
    window: Option<(DateTime<Utc>, DateTime<Utc>)>,
    seen: &[String],
) -> Result<usize, AppError> {
    let done = match (window, seen.is_empty()) {
        (Some((start, end)), true) => {
            sqlx::query(
                "DELETE FROM reminders
				WHERE workspace_id = $1 AND user_id = $2 AND source_id = $3
				  AND external_id <> ''
				  AND (due_at IS NULL OR (due_at >= $4 AND due_at <= $5))
				  AND NOT EXISTS (
					SELECT 1 FROM calendar_writebacks w
					WHERE w.workspace_id = reminders.workspace_id
					  AND w.user_id = reminders.user_id
					  AND w.item_kind = 'reminder'
					  AND w.item_id = reminders.id
				  )",
            )
            .bind(ws)
            .bind(user)
            .bind(source_id)
            .bind(start)
            .bind(end)
            .execute(tx)
            .await
        }
        (Some((start, end)), false) => {
            sqlx::query(
                "DELETE FROM reminders
				WHERE workspace_id = $1 AND user_id = $2 AND source_id = $3
				  AND external_id <> ''
				  AND (due_at IS NULL OR (due_at >= $4 AND due_at <= $5))
				  AND NOT (external_id = ANY($6))
				  AND NOT EXISTS (
					SELECT 1 FROM calendar_writebacks w
					WHERE w.workspace_id = reminders.workspace_id
					  AND w.user_id = reminders.user_id
					  AND w.item_kind = 'reminder'
					  AND w.item_id = reminders.id
				  )",
            )
            .bind(ws)
            .bind(user)
            .bind(source_id)
            .bind(start)
            .bind(end)
            .bind(seen)
            .execute(tx)
            .await
        }
        (None, true) => {
            sqlx::query(
                "DELETE FROM reminders
				WHERE workspace_id = $1 AND user_id = $2 AND source_id = $3
				  AND external_id <> ''
				  AND NOT EXISTS (
					SELECT 1 FROM calendar_writebacks w
					WHERE w.workspace_id = reminders.workspace_id
					  AND w.user_id = reminders.user_id
					  AND w.item_kind = 'reminder'
					  AND w.item_id = reminders.id
				  )",
            )
            .bind(ws)
            .bind(user)
            .bind(source_id)
            .execute(tx)
            .await
        }
        (None, false) => {
            sqlx::query(
                "DELETE FROM reminders
				WHERE workspace_id = $1 AND user_id = $2 AND source_id = $3
				  AND external_id <> ''
				  AND NOT (external_id = ANY($4))
				  AND NOT EXISTS (
					SELECT 1 FROM calendar_writebacks w
					WHERE w.workspace_id = reminders.workspace_id
					  AND w.user_id = reminders.user_id
					  AND w.item_kind = 'reminder'
					  AND w.item_id = reminders.id
				  )",
            )
            .bind(ws)
            .bind(user)
            .bind(source_id)
            .bind(seen)
            .execute(tx)
            .await
        }
    };
    Ok(done.map_err(db_err)?.rows_affected() as usize)
}
