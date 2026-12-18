//! Events, free-slot discovery, and reminders.

use chrono::{DateTime, Duration, NaiveDate, TimeZone, Utc};
use chrono_tz::Tz;
use futures_util::future::BoxFuture;
use sqlx::{PgConnection, Postgres, QueryBuilder};
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_db::models::{CalendarEvent, Reminder};

use super::service::{
    CreateEventInput, CreateReminderInput, DEFAULT_CALENDAR_NAME, DEFAULT_COLOR,
    DEFAULT_EVENT_LIMIT, DEFAULT_MAX_FREE_SLOTS, DEFAULT_REMINDER_LIMIT, DEFAULT_REMINDER_LIST,
    DEFAULT_TIMEZONE, Event, EventFilter, FreeSlot, FreeSlotsInput, MAX_EVENT_LIMIT,
    MAX_REMINDER_LIMIT, ReminderFilter, Service, UpdateEventInput, UpdateReminderInput,
    attendees_json, db_err, normalize_event_status,
};
use super::writeback::{
    WRITEBACK_KIND_EVENT, WRITEBACK_KIND_REMINDER, queue_writeback, queue_writeback_delete,
};
use crate::recordings::ports as rp;

pub(crate) const EVENT_COLUMNS: &str = "id, workspace_id, user_id, source_id, external_id, calendar_name, calendar_color, \
    title, notes, location, location_title, location_lat, location_lng, \
    url, start_at, end_at, all_day, timezone, \
    status, attendees_json, recurrence_rule, created_at, updated_at";

pub(crate) const REMINDER_COLUMNS: &str = "id, workspace_id, user_id, source_id, external_id, list_name, \
    title, notes, due_at, priority, completed, completed_at, created_at, updated_at, meeting_ref";

impl Service {
    pub async fn event_by_id(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
    ) -> Result<Option<Event>, AppError> {
        let mut qb = QueryBuilder::<Postgres>::new(format!(
            "SELECT {EVENT_COLUMNS} FROM calendar_events WHERE workspace_id = "
        ));
        qb.push_bind(ws)
            .push(" AND user_id = ")
            .push_bind(user)
            .push(" AND id = ")
            .push_bind(id);
        Ok(qb
            .build_query_as::<CalendarEvent>()
            .fetch_optional(&self.pool)
            .await
            .map_err(db_err)?
            .map(Event::from_row))
    }
    /// Queries events matching the filter, ordered chronologically.
    pub async fn list_events(
        &self,
        ws: Uuid,
        user: Uuid,
        f: EventFilter,
    ) -> Result<Vec<Event>, AppError> {
        let limit = if f.limit <= 0 {
            DEFAULT_EVENT_LIMIT
        } else {
            f.limit.min(MAX_EVENT_LIMIT)
        };

        let mut qb = QueryBuilder::<Postgres>::new(format!(
            "SELECT {EVENT_COLUMNS} FROM calendar_events WHERE workspace_id = "
        ));
        qb.push_bind(ws).push(" AND user_id = ").push_bind(user);
        if let Some(start) = f.start {
            qb.push(" AND end_at >= ").push_bind(start);
        }
        if let Some(end) = f.end {
            qb.push(" AND start_at <= ").push_bind(end);
        }
        let cal = f.calendar_name.trim();
        if !cal.is_empty() {
            qb.push(" AND LOWER(calendar_name) = LOWER(")
                .push_bind(cal.to_owned())
                .push(")");
        }
        let q = f.query.trim();
        if !q.is_empty() {
            let pattern = format!("%{q}%");
            qb.push(" AND (title ILIKE ").push_bind(pattern.clone());
            qb.push(" OR notes ILIKE ").push_bind(pattern.clone());
            qb.push(" OR location ILIKE ").push_bind(pattern.clone());
            qb.push(" OR location_title ILIKE ")
                .push_bind(pattern)
                .push(")");
        }
        qb.push(" ORDER BY start_at ASC, id ASC LIMIT ")
            .push_bind(limit);

        let rows = qb
            .build_query_as::<CalendarEvent>()
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)?;
        Ok(rows.into_iter().map(Event::from_row).collect())
    }

    /// Inserts a new calendar event.
    pub async fn create_event(
        &self,
        ws: Uuid,
        user: Uuid,
        input: CreateEventInput,
    ) -> Result<Event, AppError> {
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        let ev = create_event_q(&mut tx, ws, user, input).await?;
        tx.commit().await.map_err(db_err)?;
        Ok(ev)
    }

    /// Applies partial updates to an existing calendar event.
    pub async fn update_event(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        input: UpdateEventInput,
    ) -> Result<Event, AppError> {
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        let ev = update_event_q(&mut tx, ws, user, id, input).await?;
        tx.commit().await.map_err(db_err)?;
        Ok(ev)
    }

    /// Removes a calendar event.
    pub async fn delete_event(&self, ws: Uuid, user: Uuid, id: Uuid) -> Result<(), AppError> {
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        delete_event_q(&mut tx, ws, user, id).await?;
        tx.commit().await.map_err(db_err)
    }
}

/// Inserts an event and, for a Vesper-own one, queues it for Apple Calendar.
pub(crate) async fn create_event_q(
    q: &mut PgConnection,
    ws: Uuid,
    user: Uuid,
    input: CreateEventInput,
) -> Result<Event, AppError> {
    let title = input.title.trim().to_owned();
    if title.is_empty() {
        return Err(AppError::invalid("title", "is required"));
    }
    let Some(start_at) = input.start_at else {
        return Err(AppError::invalid("start_at", "is required"));
    };
    let end_at = input.end_at.unwrap_or_else(|| {
        start_at
            + if input.all_day {
                Duration::hours(24)
            } else {
                Duration::hours(1)
            }
    });
    if end_at < start_at {
        return Err(AppError::invalid("end_at", "must not be before start_at"));
    }

    let non_empty = |s: &str, default: &str| {
        let t = s.trim();
        if t.is_empty() {
            default.to_owned()
        } else {
            t.to_owned()
        }
    };
    let cal_name = non_empty(&input.calendar_name, DEFAULT_CALENDAR_NAME);
    let cal_color = non_empty(&input.calendar_color, DEFAULT_COLOR);
    let tz = non_empty(&input.timezone, DEFAULT_TIMEZONE);
    let status = normalize_event_status(&input.status);
    let att_json = attendees_json(&input.attendees)?;

    let ev = sqlx::query_as::<_, CalendarEvent>(sqlx::AssertSqlSafe(format!(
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
		RETURNING {EVENT_COLUMNS}"
    )))
    .bind(ws)
    .bind(user)
    .bind(input.source_id)
    .bind(input.external_id.trim())
    .bind(cal_name)
    .bind(cal_color)
    .bind(title)
    .bind(&input.notes)
    .bind(&input.location)
    .bind(input.location_title.trim())
    .bind(input.location_lat)
    .bind(input.location_lng)
    .bind(input.url.trim())
    .bind(start_at)
    .bind(end_at)
    .bind(input.all_day)
    .bind(tz)
    .bind(status)
    .bind(att_json)
    .bind(input.recurrence_rule.trim())
    .fetch_one(&mut *q)
    .await
    .map_err(db_err)?;
    let ev = Event::from_row(ev);
    queue_writeback(
        q,
        ws,
        user,
        WRITEBACK_KIND_EVENT,
        ev.id,
        ev.source_id,
        &ev.external_id,
    )
    .await?;
    Ok(ev)
}

/// Updates an event and queues the change for Apple Calendar.
pub(crate) async fn update_event_q(
    q: &mut PgConnection,
    ws: Uuid,
    user: Uuid,
    id: Uuid,
    input: UpdateEventInput,
) -> Result<Event, AppError> {
    let row = sqlx::query_as::<_, CalendarEvent>(sqlx::AssertSqlSafe(format!(
        "SELECT {EVENT_COLUMNS}
		FROM calendar_events
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3 FOR UPDATE"
    )))
    .bind(id)
    .bind(ws)
    .bind(user)
    .fetch_optional(&mut *q)
    .await
    .map_err(db_err)?
    .ok_or(AppError::NotFound)?;
    let mut cur = Event::from_row(row);
    if let Some(revision) = input.expected_updated_at {
        if cur.updated_at != revision {
            return Err(AppError::conflict(
                "The event changed. Refresh before restoring its time.",
            ));
        }
        if sqlx::query_scalar::<_,bool>("SELECT EXISTS (SELECT 1 FROM calendar_events WHERE workspace_id=$1 AND user_id=$2 AND id<>$3 AND status<>'cancelled' AND start_at<$4 AND end_at>$5)")
            .bind(ws).bind(user).bind(id).bind(input.end_at.unwrap_or(cur.end_at)).bind(input.start_at.unwrap_or(cur.start_at))
            .fetch_one(&mut *q).await.map_err(db_err)? {
            return Err(AppError::conflict("The original time is no longer free."));
        }
    }

    let or_default = |s: &str, default: &str| {
        let t = s.trim();
        if t.is_empty() {
            default.to_owned()
        } else {
            t.to_owned()
        }
    };
    if let Some(v) = &input.calendar_name {
        cur.calendar_name = or_default(v, DEFAULT_CALENDAR_NAME);
    }
    if let Some(v) = &input.calendar_color {
        cur.calendar_color = or_default(v, DEFAULT_COLOR);
    }
    if let Some(v) = &input.title {
        let t = v.trim();
        if t.is_empty() {
            return Err(AppError::invalid("title", "cannot be empty"));
        }
        cur.title = t.to_owned();
    }
    if let Some(v) = input.notes {
        cur.notes = v;
    }
    if let Some(v) = input.location {
        cur.location = v;
    }
    if let Some(v) = &input.location_title {
        cur.location_title = v.trim().to_owned();
    }
    if input.clear_coords {
        cur.location_lat = None;
        cur.location_lng = None;
    } else {
        if input.location_lat.is_some() {
            cur.location_lat = input.location_lat;
        }
        if input.location_lng.is_some() {
            cur.location_lng = input.location_lng;
        }
    }
    if let Some(v) = &input.url {
        cur.url = v.trim().to_owned();
    }
    if let Some(v) = input.start_at {
        cur.start_at = v;
    }
    if let Some(v) = input.end_at {
        cur.end_at = v;
    }
    if cur.end_at < cur.start_at {
        return Err(AppError::invalid("end_at", "must not be before start_at"));
    }
    if let Some(v) = input.all_day {
        cur.all_day = v;
    }
    if let Some(v) = &input.timezone {
        cur.timezone = or_default(v, DEFAULT_TIMEZONE);
    }
    if let Some(v) = &input.status {
        cur.status = normalize_event_status(v).to_owned();
    }
    if let Some(v) = input.attendees {
        cur.attendees = v;
    }
    if let Some(v) = &input.recurrence_rule {
        cur.recurrence_rule = v.trim().to_owned();
    }

    let att_json = attendees_json(&cur.attendees)?;
    let row = sqlx::query_as::<_, CalendarEvent>(sqlx::AssertSqlSafe(format!(
        "UPDATE calendar_events
		SET calendar_name = $4, calendar_color = $5, title = $6, notes = $7,
		    location = $8, location_title = $9, location_lat = $10, location_lng = $11,
		    url = $12, start_at = $13, end_at = $14, all_day = $15,
		    timezone = $16, status = $17, attendees_json = $18, recurrence_rule = $19,
		    updated_at = now()
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3
		RETURNING {EVENT_COLUMNS}"
    )))
    .bind(id)
    .bind(ws)
    .bind(user)
    .bind(&cur.calendar_name)
    .bind(&cur.calendar_color)
    .bind(&cur.title)
    .bind(&cur.notes)
    .bind(&cur.location)
    .bind(&cur.location_title)
    .bind(cur.location_lat)
    .bind(cur.location_lng)
    .bind(&cur.url)
    .bind(cur.start_at)
    .bind(cur.end_at)
    .bind(cur.all_day)
    .bind(&cur.timezone)
    .bind(&cur.status)
    .bind(att_json)
    .bind(&cur.recurrence_rule)
    .fetch_one(&mut *q)
    .await
    .map_err(db_err)?;
    let ev = Event::from_row(row);
    queue_writeback(
        q,
        ws,
        user,
        WRITEBACK_KIND_EVENT,
        ev.id,
        ev.source_id,
        &ev.external_id,
    )
    .await?;
    Ok(ev)
}

/// Deletes an event and queues its deletion from Apple Calendar.
pub(crate) async fn delete_event_q(
    q: &mut PgConnection,
    ws: Uuid,
    user: Uuid,
    id: Uuid,
) -> Result<(), AppError> {
    let (source_id, external_id) = sqlx::query_as::<_, (Option<Uuid>, String)>(
        "DELETE FROM calendar_events
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3
		RETURNING source_id, external_id",
    )
    .bind(id)
    .bind(ws)
    .bind(user)
    .fetch_optional(&mut *q)
    .await
    .map_err(db_err)?
    .ok_or(AppError::NotFound)?;
    queue_writeback_delete(
        q,
        ws,
        user,
        WRITEBACK_KIND_EVENT,
        id,
        source_id,
        &external_id,
    )
    .await
}

// --- Free slots ---

#[derive(Clone, Copy)]
struct Interval {
    start: DateTime<Utc>,
    end: DateTime<Utc>,
}

/// The instant `hour`:00 on `date` in `tz` (24 means the next midnight). A
/// wall time a DST jump skips moves forward.
fn local_at(tz: Tz, date: NaiveDate, hour: u32) -> Option<DateTime<Utc>> {
    let (date, hour) = if hour >= 24 {
        (date.succ_opt()?, 0)
    } else {
        (date, hour)
    };
    let naive = date.and_hms_opt(hour, 0, 0)?;
    tz.from_local_datetime(&naive)
        .earliest()
        .or_else(|| {
            tz.from_local_datetime(&(naive + Duration::hours(1)))
                .earliest()
        })
        .map(|t| t.with_timezone(&Utc))
}

/// The zone calendar tools read dates in: an IANA name, or the calendar
/// default (UTC) when blank.
pub fn parse_timezone(name: &str) -> Result<Tz, AppError> {
    let name = name.trim();
    let name = if name.is_empty() {
        DEFAULT_TIMEZONE
    } else {
        name
    };
    name.parse()
        .map_err(|_| AppError::invalid("timezone", format!("invalid IANA timezone {name:?}")))
}

/// Reads an RFC3339 instant as written, or a bare `YYYY-MM-DD` as the
/// midnight that starts that day in `tz` (not UTC midnight, which is the
/// previous afternoon west of Greenwich). The flag says it was a bare date,
/// so an end bound can widen to cover the whole day. `None` when `raw` is
/// neither.
pub fn parse_date_or_time(raw: &str, tz: Tz) -> Option<(DateTime<Utc>, bool)> {
    let raw = raw.trim();
    if let Ok(ts) = DateTime::parse_from_rfc3339(raw) {
        return Some((ts.with_timezone(&Utc), false));
    }
    let day = NaiveDate::parse_from_str(raw, "%Y-%m-%d").ok()?;
    local_at(tz, day, 0).map(|t| (t, true))
}

/// The midnight that ends the day `t` falls on in `tz`: the exclusive end of
/// a range given as that bare date.
pub fn end_of_local_day(t: DateTime<Utc>, tz: Tz) -> Option<DateTime<Utc>> {
    local_at(tz, t.with_timezone(&tz).date_naive(), 24)
}

/// The midnight that starts today in `tz`.
pub fn start_of_local_day(now: DateTime<Utc>, tz: Tz) -> Option<DateTime<Utc>> {
    local_at(tz, now.with_timezone(&tz).date_naive(), 0)
}

impl Service {
    /// Computes conflict-free availability windows within working hours,
    /// skipping confirmed and tentative events (with optional buffer padding).
    pub async fn find_free_slots(
        &self,
        ws: Uuid,
        user: Uuid,
        input: FreeSlotsInput,
    ) -> Result<Vec<FreeSlot>, AppError> {
        if input.end <= input.start {
            return Err(AppError::invalid("range", "end must be after start"));
        }
        let dur_mins = if input.duration_mins <= 0 {
            30
        } else {
            input.duration_mins
        };
        let (mut work_start, mut work_end) = (input.work_start_hour, input.work_end_hour);
        if work_start == 0 && work_end == 0 {
            work_start = 9;
            work_end = 17;
        }
        if !(0..=23).contains(&work_start) {
            return Err(AppError::invalid(
                "work_start_hour",
                "must be between 0 and 23",
            ));
        }
        if work_end <= work_start || work_end > 24 {
            return Err(AppError::invalid(
                "work_end_hour",
                "must be greater than work_start_hour and at most 24",
            ));
        }
        if input.buffer_mins < 0 {
            return Err(AppError::invalid("buffer_mins", "must be non-negative"));
        }
        let tz = parse_timezone(&input.timezone)?;
        let max_slots = if input.max_slots == 0 {
            DEFAULT_MAX_FREE_SLOTS
        } else {
            input.max_slots
        };

        let buffer = Duration::minutes(input.buffer_mins);
        let min_dur = Duration::minutes(dur_mins);

        let rows = sqlx::query_as::<_, (DateTime<Utc>, DateTime<Utc>)>(
            "SELECT start_at, end_at
		FROM calendar_events
		WHERE workspace_id = $1 AND user_id = $2
		  AND status IN ('confirmed', 'tentative')
		  AND end_at >= $3 AND start_at <= $4
		ORDER BY start_at ASC",
        )
        .bind(ws)
        .bind(user)
        .bind(input.start - buffer)
        .bind(input.end + buffer)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;

        let mut busy: Vec<Interval> = rows
            .into_iter()
            .filter(|(st, en)| en > st)
            .map(|(st, en)| Interval {
                start: st - buffer,
                end: en + buffer,
            })
            .collect();
        busy.sort_by_key(|iv| iv.start);
        let mut merged: Vec<Interval> = Vec::new();
        for iv in busy {
            match merged.last_mut() {
                Some(last) if iv.start <= last.end => {
                    if iv.end > last.end {
                        last.end = iv.end;
                    }
                }
                _ => merged.push(iv),
            }
        }

        let mut cur_day = input.start.with_timezone(&tz).date_naive();
        let last_day = input.end.with_timezone(&tz).date_naive();
        let slot = |start: DateTime<Utc>, end: DateTime<Utc>| FreeSlot {
            start_at: start,
            end_at: end,
            duration_mins: (end - start).num_minutes() as i32,
        };

        let mut slots: Vec<FreeSlot> = Vec::new();
        while cur_day <= last_day && slots.len() < max_slots {
            let (Some(mut win_start), Some(mut win_end)) = (
                local_at(tz, cur_day, work_start as u32),
                local_at(tz, cur_day, work_end as u32),
            ) else {
                break;
            };
            if win_start < input.start {
                win_start = input.start;
            }
            if win_end > input.end {
                win_end = input.end;
            }

            if win_end > win_start {
                let mut cursor = win_start;
                for b in &merged {
                    if b.end <= cursor {
                        continue;
                    }
                    if b.start >= win_end {
                        break;
                    }
                    if b.start > cursor {
                        let gap_end = b.start.min(win_end);
                        if gap_end - cursor >= min_dur {
                            slots.push(slot(cursor, gap_end));
                            if slots.len() >= max_slots {
                                break;
                            }
                        }
                    }
                    if b.end > cursor {
                        cursor = b.end;
                    }
                    if cursor >= win_end {
                        break;
                    }
                }
                if slots.len() < max_slots && win_end - cursor >= min_dur {
                    slots.push(slot(cursor, win_end));
                }
            }
            let Some(next) = cur_day.succ_opt() else {
                break;
            };
            cur_day = next;
        }
        Ok(slots)
    }
}

// --- Reminders ---

impl Service {
    /// Queries reminders matching the filter.
    pub async fn list_reminders(
        &self,
        ws: Uuid,
        user: Uuid,
        f: ReminderFilter,
    ) -> Result<Vec<Reminder>, AppError> {
        let limit = if f.limit <= 0 {
            DEFAULT_REMINDER_LIMIT
        } else {
            f.limit.min(MAX_REMINDER_LIMIT)
        };

        let mut qb = QueryBuilder::<Postgres>::new(format!(
            "SELECT {REMINDER_COLUMNS} FROM reminders WHERE workspace_id = "
        ));
        qb.push_bind(ws).push(" AND user_id = ").push_bind(user);
        if let Some(completed) = f.completed {
            qb.push(" AND completed = ").push_bind(completed);
        }
        let list_name = f.list_name.trim();
        if !list_name.is_empty() {
            qb.push(" AND LOWER(list_name) = LOWER(")
                .push_bind(list_name.to_owned())
                .push(")");
        }
        if let Some(due) = f.due_before {
            qb.push(" AND due_at IS NOT NULL AND due_at <= ")
                .push_bind(due);
        }
        let q = f.query.trim();
        if !q.is_empty() {
            let pattern = format!("%{q}%");
            qb.push(" AND (title ILIKE ").push_bind(pattern.clone());
            qb.push(" OR notes ILIKE ").push_bind(pattern).push(")");
        }
        qb.push(
            " ORDER BY completed ASC, due_at ASC NULLS LAST, priority DESC, created_at DESC LIMIT ",
        )
        .push_bind(limit);

        qb.build_query_as::<Reminder>()
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)
    }

    /// Inserts a new reminder.
    pub async fn create_reminder(
        &self,
        ws: Uuid,
        user: Uuid,
        input: CreateReminderInput,
    ) -> Result<Reminder, AppError> {
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        let r = create_reminder_q(&mut tx, ws, user, input).await?;
        tx.commit().await.map_err(db_err)?;
        Ok(r)
    }

    /// Applies partial updates to a reminder.
    pub async fn update_reminder(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        input: UpdateReminderInput,
    ) -> Result<Reminder, AppError> {
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        let r = update_reminder_q(&mut tx, ws, user, id, input).await?;
        tx.commit().await.map_err(db_err)?;
        Ok(r)
    }

    /// Marks a reminder completed or incomplete.
    pub async fn complete_reminder(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        completed: bool,
    ) -> Result<Reminder, AppError> {
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        let r = complete_reminder_q(&mut tx, ws, user, id, completed).await?;
        tx.commit().await.map_err(db_err)?;
        Ok(r)
    }

    /// Deletes a reminder.
    pub async fn delete_reminder(&self, ws: Uuid, user: Uuid, id: Uuid) -> Result<(), AppError> {
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        let (source_id, external_id) = sqlx::query_as::<_, (Option<Uuid>, String)>(
            "DELETE FROM reminders
			WHERE id = $1 AND workspace_id = $2 AND user_id = $3
			RETURNING source_id, external_id",
        )
        .bind(id)
        .bind(ws)
        .bind(user)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_err)?
        .ok_or(AppError::NotFound)?;
        queue_writeback_delete(
            &mut tx,
            ws,
            user,
            WRITEBACK_KIND_REMINDER,
            id,
            source_id,
            &external_id,
        )
        .await?;
        tx.commit().await.map_err(db_err)
    }
}

/// Queues a reminder just written for Apple.
async fn queued_reminder(
    q: &mut PgConnection,
    ws: Uuid,
    user: Uuid,
    r: Reminder,
) -> Result<Reminder, AppError> {
    queue_writeback(
        q,
        ws,
        user,
        WRITEBACK_KIND_REMINDER,
        r.id,
        r.source_id,
        &r.external_id,
    )
    .await?;
    Ok(r)
}

/// Inserts a reminder and, for a Vesper-own one, queues it for Apple Reminders.
pub(crate) async fn create_reminder_q(
    q: &mut PgConnection,
    ws: Uuid,
    user: Uuid,
    input: CreateReminderInput,
) -> Result<Reminder, AppError> {
    let (row, _) = insert_reminder_q(q, ws, user, input).await?;
    Ok(row)
}
fn meeting_marker(notes: &str) -> Option<&str> {
    let last = notes.lines().last()?.trim();
    let (id, key) = last
        .strip_prefix("[Meeting ")?
        .strip_suffix(']')?
        .split_once('/')?;
    Uuid::parse_str(id).ok()?;
    (!key.is_empty() && !key.contains(']')).then_some(last)
}
async fn insert_reminder_q(
    q: &mut PgConnection,
    ws: Uuid,
    user: Uuid,
    input: CreateReminderInput,
) -> Result<(Reminder, bool), AppError> {
    let title = input.title.trim().to_owned();
    if title.is_empty() {
        return Err(AppError::invalid("title", "is required"));
    }
    if !(0..=9).contains(&input.priority) {
        return Err(AppError::invalid("priority", "must be between 0 and 9"));
    }
    let list_name = {
        let t = input.list_name.trim();
        if t.is_empty() {
            DEFAULT_REMINDER_LIST.to_owned()
        } else {
            t.to_owned()
        }
    };
    let completed_at = input.completed.then(Utc::now);
    let marker = meeting_marker(&input.notes);

    let r = sqlx::query_as::<_, Reminder>(sqlx::AssertSqlSafe(format!(
        "INSERT INTO reminders (
			workspace_id, user_id, source_id, external_id, list_name,
			title, notes, due_at, priority, completed, completed_at, meeting_ref
		) VALUES (
			$1, $2, $3, $4, $5,
			$6, $7, $8, $9, $10, $11, $12
        ) ON CONFLICT (workspace_id,user_id,meeting_ref) WHERE meeting_ref IS NOT NULL DO NOTHING
        RETURNING {REMINDER_COLUMNS}"
    )))
    .bind(ws)
    .bind(user)
    .bind(input.source_id)
    .bind(input.external_id.trim())
    .bind(list_name)
    .bind(title)
    .bind(&input.notes)
    .bind(input.due_at)
    .bind(input.priority)
    .bind(input.completed)
    .bind(completed_at)
    .bind(marker)
    .fetch_optional(&mut *q)
    .await
    .map_err(db_err)?;
    if let Some(r) = r {
        return Ok((queued_reminder(q, ws, user, r).await?, true));
    }
    let existing=sqlx::query_as::<_, Reminder>(sqlx::AssertSqlSafe(format!("SELECT {REMINDER_COLUMNS} FROM reminders WHERE workspace_id=$1 AND user_id=$2 AND meeting_ref=$3")))
        .bind(ws).bind(user).bind(marker).fetch_one(&mut *q).await.map_err(db_err)?;
    Ok((existing, false))
}

/// Updates a reminder and queues the change for Apple.
pub(crate) async fn update_reminder_q(
    q: &mut PgConnection,
    ws: Uuid,
    user: Uuid,
    id: Uuid,
    input: UpdateReminderInput,
) -> Result<Reminder, AppError> {
    let mut cur = sqlx::query_as::<_, Reminder>(sqlx::AssertSqlSafe(format!(
        "SELECT {REMINDER_COLUMNS}
		FROM reminders
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3"
    )))
    .bind(id)
    .bind(ws)
    .bind(user)
    .fetch_optional(&mut *q)
    .await
    .map_err(db_err)?
    .ok_or(AppError::NotFound)?;

    if let Some(v) = &input.list_name {
        let t = v.trim();
        cur.list_name = if t.is_empty() {
            DEFAULT_REMINDER_LIST.to_owned()
        } else {
            t.to_owned()
        };
    }
    if let Some(v) = &input.title {
        let t = v.trim();
        if t.is_empty() {
            return Err(AppError::invalid("title", "cannot be empty"));
        }
        cur.title = t.to_owned();
    }
    if let Some(v) = input.notes {
        cur.notes = v;
    }
    if input.clear_due {
        cur.due_at = None;
    } else if let Some(v) = input.due_at {
        cur.due_at = Some(v);
    }
    if let Some(p) = input.priority {
        if !(0..=9).contains(&p) {
            return Err(AppError::invalid("priority", "must be between 0 and 9"));
        }
        cur.priority = p;
    }
    if let Some(done) = input.completed {
        cur.completed = done;
        if done {
            if cur.completed_at.is_none() {
                cur.completed_at = Some(Utc::now());
            }
        } else {
            cur.completed_at = None;
        }
    }

    let r = sqlx::query_as::<_, Reminder>(sqlx::AssertSqlSafe(format!(
        "UPDATE reminders
		SET list_name = $4, title = $5, notes = $6, due_at = $7,
		    priority = $8, completed = $9, completed_at = $10, updated_at = now()
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3
		RETURNING {REMINDER_COLUMNS}"
    )))
    .bind(id)
    .bind(ws)
    .bind(user)
    .bind(&cur.list_name)
    .bind(&cur.title)
    .bind(&cur.notes)
    .bind(cur.due_at)
    .bind(cur.priority)
    .bind(cur.completed)
    .bind(cur.completed_at)
    .fetch_one(&mut *q)
    .await
    .map_err(db_err)?;
    queued_reminder(q, ws, user, r).await
}

/// Marks a reminder done or not and queues it for Apple.
pub(crate) async fn complete_reminder_q(
    q: &mut PgConnection,
    ws: Uuid,
    user: Uuid,
    id: Uuid,
    completed: bool,
) -> Result<Reminder, AppError> {
    let completed_at = completed.then(Utc::now);
    let r = sqlx::query_as::<_, Reminder>(sqlx::AssertSqlSafe(format!(
        "UPDATE reminders
		SET completed = $4, completed_at = $5, updated_at = now()
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3
		RETURNING {REMINDER_COLUMNS}"
    )))
    .bind(id)
    .bind(ws)
    .bind(user)
    .bind(completed)
    .bind(completed_at)
    .fetch_optional(&mut *q)
    .await
    .map_err(db_err)?
    .ok_or(AppError::NotFound)?;
    queued_reminder(q, ws, user, r).await
}

/// Lets `recordings` use this service as its reminder syncer.
impl rp::ReminderSyncer for Service {
    fn create_once<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        input: rp::CreateReminderInput,
    ) -> BoxFuture<'a, Result<Option<Reminder>, AppError>> {
        Box::pin(async move {
            let mut tx = self.pool.begin().await.map_err(db_err)?;
            let (r, created) = insert_reminder_q(
                &mut tx,
                ws,
                user,
                CreateReminderInput {
                    list_name: input.list_name,
                    title: input.title,
                    notes: input.notes,
                    priority: input.priority,
                    ..Default::default()
                },
            )
            .await?;
            tx.commit().await.map_err(db_err)?;
            Ok(created.then_some(r))
        })
    }
    fn list_reminders<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        filter: rp::ReminderFilter,
    ) -> BoxFuture<'a, Result<Vec<Reminder>, AppError>> {
        Box::pin(async move {
            Service::list_reminders(
                self,
                ws,
                user,
                ReminderFilter {
                    completed: filter.completed,
                    list_name: filter.list_name,
                    limit: i64::try_from(filter.limit).unwrap_or(i64::MAX),
                    ..ReminderFilter::default()
                },
            )
            .await
        })
    }

    fn create_reminder<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        input: rp::CreateReminderInput,
    ) -> BoxFuture<'a, Result<Reminder, AppError>> {
        Box::pin(async move {
            Service::create_reminder(
                self,
                ws,
                user,
                CreateReminderInput {
                    list_name: input.list_name,
                    title: input.title,
                    notes: input.notes,
                    priority: input.priority,
                    ..CreateReminderInput::default()
                },
            )
            .await
        })
    }
}
