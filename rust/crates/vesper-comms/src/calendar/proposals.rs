//! Approval-gated proposals, Focus state, and the daily briefing.

use chrono::{DateTime, Duration, FixedOffset, TimeZone, Utc};
use serde::Deserialize;
use sqlx::{Postgres, QueryBuilder};
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_db::models::{CalendarEvent, CalendarProposal, FocusState, Reminder};

use super::events::{
    EVENT_COLUMNS, REMINDER_COLUMNS, complete_reminder_q, create_event_q, create_reminder_q,
    delete_event_q, update_event_q,
};
use super::service::{
    ApproveProposalResult, CreateEventInput, CreateProposalInput, CreateReminderInput,
    DEFAULT_PROPOSAL_LIMIT, DailyBriefingResult, Event, MAX_PROPOSAL_LIMIT, Service,
    SetFocusStateInput, UpdateEventInput, db_err,
};

/// A reviewed single-event move. The caller must have seen this target revision.
#[derive(Clone, Debug, Deserialize)]
pub struct ReviewedMove {
    pub start_at: DateTime<Utc>,
    pub end_at: DateTime<Utc>,
    pub expected_updated_at: DateTime<Utc>,
    #[serde(default)]
    pub allow_overlap: bool,
}

const PROPOSAL_COLUMNS: &str = "id, workspace_id, user_id, session_id, persona_id, kind, payload_json, \
    reason, status, applied_event_id, applied_reminder_id, created_at, decided_at";

/// A single proposal failure during a batch approval.
#[derive(Debug, Clone)]
pub struct BatchProposalError {
    pub id: Uuid,
    pub error: String,
}

/// Summarizes a multi-proposal approval request.
#[derive(Debug, Clone, Default)]
pub struct BatchApproveProposalsResult {
    pub approved: Vec<ApproveProposalResult>,
    pub failed: Vec<BatchProposalError>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct UpdateEventPayload {
    event_id: Option<Uuid>,
    #[serde(flatten)]
    update: UpdateEventInput,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct DeleteEventPayload {
    event_id: Option<Uuid>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct CompleteReminderPayload {
    reminder_id: Option<Uuid>,
    completed: Option<bool>,
}

fn payload_err(kind: &str, e: serde_json::Error) -> AppError {
    AppError::invalid("payload", format!("invalid {kind} payload: {e}"))
}

fn require_id(id: Option<Uuid>, field: &str, kind: &str) -> Result<Uuid, AppError> {
    id.filter(|i| !i.is_nil())
        .ok_or_else(|| AppError::invalid(field, format!("is required in {kind} payload")))
}

impl Service {
    /// Records a pending approval-gated calendar/reminder mutation.
    pub async fn create_proposal(
        &self,
        ws: Uuid,
        user: Uuid,
        input: CreateProposalInput,
    ) -> Result<CalendarProposal, AppError> {
        let kind = input.kind.trim();
        if !matches!(
            kind,
            "create_event"
                | "update_event"
                | "delete_event"
                | "create_reminder"
                | "complete_reminder"
        ) {
            return Err(AppError::invalid(
                "kind",
                format!("unsupported proposal kind {kind:?}"),
            ));
        }
        let payload = match input.payload {
            None | Some(serde_json::Value::Null) => serde_json::json!({}),
            Some(v) => v,
        };
        sqlx::query_as::<_, CalendarProposal>(sqlx::AssertSqlSafe(format!(
            "INSERT INTO calendar_proposals (workspace_id, user_id, session_id, persona_id, kind, payload_json, reason)
		VALUES ($1, $2, $3, $4, $5, $6, $7)
		RETURNING {PROPOSAL_COLUMNS}"
        )))
        .bind(ws)
        .bind(user)
        .bind(input.session_id)
        .bind(input.persona_id)
        .bind(kind)
        .bind(payload)
        .bind(input.reason.trim())
        .fetch_one(&self.pool)
        .await
        .map_err(db_err)
    }

    /// Lists proposals optionally filtered by status ('pending', 'approved', 'rejected').
    pub async fn list_proposals(
        &self,
        ws: Uuid,
        user: Uuid,
        status: &str,
        limit: i64,
    ) -> Result<Vec<CalendarProposal>, AppError> {
        self.list_proposals_for_session(ws, user, status, None, limit)
            .await
    }

    /// Lists proposals optionally filtered by status and chat session.
    pub async fn list_proposals_for_session(
        &self,
        ws: Uuid,
        user: Uuid,
        status: &str,
        session_id: Option<Uuid>,
        limit: i64,
    ) -> Result<Vec<CalendarProposal>, AppError> {
        self.list_proposals_scoped(ws, user, status, session_id, None, limit)
            .await
    }

    pub async fn list_proposals_scoped(
        &self,
        ws: Uuid,
        user: Uuid,
        status: &str,
        session_id: Option<Uuid>,
        space_id: Option<Uuid>,
        limit: i64,
    ) -> Result<Vec<CalendarProposal>, AppError> {
        let limit = if limit <= 0 {
            DEFAULT_PROPOSAL_LIMIT
        } else {
            limit.min(MAX_PROPOSAL_LIMIT)
        };
        let mut qb = QueryBuilder::<Postgres>::new(format!(
            "SELECT {PROPOSAL_COLUMNS} FROM calendar_proposals WHERE workspace_id = "
        ));
        qb.push_bind(ws).push(" AND user_id = ").push_bind(user);
        let st = status.trim().to_lowercase();
        if !st.is_empty() {
            qb.push(" AND status = ").push_bind(st);
        }
        if let Some(sid) = session_id.filter(|s| !s.is_nil()) {
            qb.push(" AND session_id = ").push_bind(sid);
        }
        if let Some(space) = space_id {
            qb.push(" AND session_id IN (SELECT id FROM chat_sessions WHERE space_id=")
                .push_bind(space)
                .push(" AND workspace_id=")
                .push_bind(ws)
                .push(" AND created_by=")
                .push_bind(user)
                .push(" AND NOT hidden AND NOT temporary)");
        }
        qb.push(" ORDER BY created_at DESC LIMIT ").push_bind(limit);
        qb.build_query_as::<CalendarProposal>()
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)
    }

    /// Approves each requested pending proposal in order. Individual failures
    /// (for example, a proposal already decided elsewhere) are captured in
    /// `failed` rather than rolling back earlier approvals.
    pub async fn approve_proposals_batch(
        &self,
        ws: Uuid,
        user: Uuid,
        ids: &[Uuid],
    ) -> Result<BatchApproveProposalsResult, AppError> {
        if ids.is_empty() {
            return Err(AppError::invalid(
                "ids",
                "at least one proposal id is required",
            ));
        }
        if ids.len() as i64 > MAX_PROPOSAL_LIMIT {
            return Err(AppError::invalid(
                "ids",
                format!("at most {MAX_PROPOSAL_LIMIT} proposals may be approved at once"),
            ));
        }
        let mut res = BatchApproveProposalsResult::default();
        let mut seen = std::collections::HashSet::new();
        for id in ids {
            if id.is_nil() || !seen.insert(*id) {
                continue;
            }
            match self.approve_proposal(ws, user, *id).await {
                Ok(approved) => res.approved.push(approved),
                Err(e) => res.failed.push(BatchProposalError {
                    id: *id,
                    error: e.to_string(),
                }),
            }
        }
        Ok(res)
    }

    /// Atomically executes a pending proposal's mutation and marks it approved.
    pub async fn approve_proposal(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
    ) -> Result<ApproveProposalResult, AppError> {
        self.approve_reviewed(ws, user, id, None).await
    }

    pub async fn approve_reviewed(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        choice: Option<ReviewedMove>,
    ) -> Result<ApproveProposalResult, AppError> {
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        let mut p = sqlx::query_as::<_, CalendarProposal>(sqlx::AssertSqlSafe(format!(
            "SELECT {PROPOSAL_COLUMNS}
		FROM calendar_proposals
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3
		FOR UPDATE"
        )))
        .bind(id)
        .bind(ws)
        .bind(user)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_err)?
        .ok_or(AppError::NotFound)?;
        if p.status != "pending" {
            return Err(AppError::conflict(format!(
                "proposal is already {}",
                p.status
            )));
        }

        if let Some(choice) = choice {
            if p.kind != "update_event" {
                return Err(AppError::conflict("Only meeting moves can be rescheduled"));
            }
            let raw: UpdateEventPayload = serde_json::from_value(p.payload_json.clone())
                .map_err(|e| payload_err("update_event", e))?;
            let event = require_id(raw.event_id, "event_id", "update_event")?;
            let (Some(start), Some(end)) = (raw.update.start_at, raw.update.end_at) else {
                return Err(AppError::conflict("Refresh the meeting times"));
            };
            if end <= start
                || choice.end_at - choice.start_at != end - start
                || raw.update.all_day == Some(true)
                || raw
                    .update
                    .recurrence_rule
                    .as_deref()
                    .is_some_and(|s| !s.is_empty())
            {
                return Err(AppError::conflict(
                    "Review the meeting duration and recurrence",
                ));
            }
            // Serialize overlapping decisions for this calendar, then re-read both
            // the original meeting and availability within the approval transaction.
            sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
                .bind(user.to_string())
                .execute(&mut *tx)
                .await
                .map_err(db_err)?;
            sqlx::query("SELECT id FROM calendar_events WHERE id=$1 AND workspace_id=$2 AND user_id=$3
                AND updated_at=$4 AND NOT all_day AND recurrence_rule='' AND status<>'cancelled' FOR UPDATE")
                .bind(event).bind(ws).bind(user).bind(choice.expected_updated_at)
                .fetch_optional(&mut *tx).await.map_err(db_err)?.ok_or_else(||AppError::conflict("The meeting changed. Refresh before reviewing."))?;
            if (!choice.allow_overlap || choice.start_at!=start) && sqlx::query_scalar::<_,bool>("SELECT EXISTS (SELECT 1 FROM calendar_events
                 WHERE workspace_id=$1 AND user_id=$2 AND id<>$3 AND status<>'cancelled' AND start_at<$4 AND end_at>$5)")
                 .bind(ws).bind(user).bind(event).bind(choice.end_at).bind(choice.start_at).fetch_one(&mut *tx).await.map_err(db_err)? {
                return Err(AppError::conflict("That time is now busy. Refresh and choose another time."))
            }
            p.payload_json["start_at"] = serde_json::json!(choice.start_at);
            p.payload_json["end_at"] = serde_json::json!(choice.end_at);
        }

        let mut applied_event_id: Option<Uuid> = None;
        let mut applied_reminder_id: Option<Uuid> = None;
        let mut created_event: Option<Event> = None;
        let mut created_reminder: Option<Reminder> = None;

        match p.kind.as_str() {
            "create_event" => {
                let input: CreateEventInput = serde_json::from_value(p.payload_json.clone())
                    .map_err(|e| payload_err("create_event", e))?;
                let ev = create_event_q(&mut tx, ws, user, input).await?;
                applied_event_id = Some(ev.id);
                created_event = Some(ev);
            }
            "update_event" => {
                let raw: UpdateEventPayload = serde_json::from_value(p.payload_json.clone())
                    .map_err(|e| payload_err("update_event", e))?;
                let event_id = require_id(raw.event_id, "event_id", "update_event")?;
                let ev = update_event_q(&mut tx, ws, user, event_id, raw.update).await?;
                applied_event_id = Some(ev.id);
                created_event = Some(ev);
            }
            "delete_event" => {
                let raw: DeleteEventPayload = serde_json::from_value(p.payload_json.clone())
                    .map_err(|e| payload_err("delete_event", e))?;
                let event_id = require_id(raw.event_id, "event_id", "delete_event")?;
                delete_event_q(&mut tx, ws, user, event_id).await?;
                applied_event_id = Some(event_id);
            }
            "create_reminder" => {
                let input: CreateReminderInput = serde_json::from_value(p.payload_json.clone())
                    .map_err(|e| payload_err("create_reminder", e))?;
                let r = create_reminder_q(&mut tx, ws, user, input).await?;
                applied_reminder_id = Some(r.id);
                created_reminder = Some(r);
            }
            "complete_reminder" => {
                let raw: CompleteReminderPayload =
                    serde_json::from_value(p.payload_json.clone())
                        .map_err(|e| payload_err("complete_reminder", e))?;
                let reminder_id = require_id(raw.reminder_id, "reminder_id", "complete_reminder")?;
                let r = complete_reminder_q(
                    &mut tx,
                    ws,
                    user,
                    reminder_id,
                    raw.completed.unwrap_or(true),
                )
                .await?;
                applied_reminder_id = Some(r.id);
                created_reminder = Some(r);
            }
            other => {
                return Err(AppError::invalid(
                    "kind",
                    format!("unsupported proposal kind {other:?}"),
                ));
            }
        }

        let updated = sqlx::query_as::<_, CalendarProposal>(sqlx::AssertSqlSafe(format!(
            "UPDATE calendar_proposals
		SET status = 'approved', applied_event_id = $4, applied_reminder_id = $5, decided_at = now(), payload_json=$6
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3
		RETURNING {PROPOSAL_COLUMNS}"
        )))
        .bind(id)
        .bind(ws)
        .bind(user)
        .bind(applied_event_id)
        .bind(applied_reminder_id)
        .bind(&p.payload_json)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_err)?;
        tx.commit().await.map_err(db_err)?;

        Ok(ApproveProposalResult {
            proposal: updated,
            event: created_event,
            reminder: created_reminder,
        })
    }

    /// Marks a pending proposal as rejected.
    pub async fn reject_proposal(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
    ) -> Result<CalendarProposal, AppError> {
        let rejected = sqlx::query_as::<_, CalendarProposal>(sqlx::AssertSqlSafe(format!(
            "UPDATE calendar_proposals
		SET status = 'rejected', decided_at = now()
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3 AND status = 'pending'
		RETURNING {PROPOSAL_COLUMNS}"
        )))
        .bind(id)
        .bind(ws)
        .bind(user)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)?;
        if let Some(p) = rejected {
            return Ok(p);
        }
        // Distinguish missing vs already decided.
        let cur = sqlx::query_scalar::<_, String>(
            "SELECT status FROM calendar_proposals
			WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
        )
        .bind(id)
        .bind(ws)
        .bind(user)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)?
        .ok_or(AppError::NotFound)?;
        Err(AppError::conflict(format!("proposal is already {cur}")))
    }

    /// Returns the user's current Focus state (inactive default if never set).
    pub async fn get_focus_state(&self, ws: Uuid, user: Uuid) -> Result<FocusState, AppError> {
        let row = sqlx::query_as::<_, FocusState>(
            "SELECT workspace_id, user_id, mode, active, suppress_notifications, updated_at
		FROM focus_state
		WHERE workspace_id = $1 AND user_id = $2",
        )
        .bind(ws)
        .bind(user)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(row.unwrap_or(FocusState {
            workspace_id: ws,
            user_id: user,
            mode: String::new(),
            active: false,
            suppress_notifications: false,
            // The epoch is the closest non-null value.
            updated_at: DateTime::<Utc>::UNIX_EPOCH,
        }))
    }

    /// Upserts the user's Focus state.
    pub async fn set_focus_state(
        &self,
        ws: Uuid,
        user: Uuid,
        input: SetFocusStateInput,
    ) -> Result<FocusState, AppError> {
        sqlx::query_as::<_, FocusState>(
            "INSERT INTO focus_state (workspace_id, user_id, mode, active, suppress_notifications, updated_at)
		VALUES ($1, $2, $3, $4, $5, now())
		ON CONFLICT (workspace_id, user_id)
		DO UPDATE SET
			mode = EXCLUDED.mode,
			active = EXCLUDED.active,
			suppress_notifications = EXCLUDED.suppress_notifications,
			updated_at = now()
		RETURNING workspace_id, user_id, mode, active, suppress_notifications, updated_at",
        )
        .bind(ws)
        .bind(user)
        .bind(input.mode.trim())
        .bind(input.active)
        .bind(input.suppress_notifications)
        .fetch_one(&self.pool)
        .await
        .map_err(db_err)
    }

    /// Aggregates the day's non-cancelled events, overdue and due-today
    /// reminders, pending proposals count, and current Focus state. The day is
    /// the calendar date of `day` in its own UTC offset; `None` is today (UTC).
    pub async fn daily_briefing(
        &self,
        ws: Uuid,
        user: Uuid,
        day: Option<DateTime<FixedOffset>>,
    ) -> Result<DailyBriefingResult, AppError> {
        let day = day.unwrap_or_else(|| Utc::now().fixed_offset());
        let offset = *day.offset();
        let date = day.date_naive();
        let day_start = offset
            .from_local_datetime(&date.and_hms_opt(0, 0, 0).unwrap_or_default())
            .single()
            .unwrap_or(day)
            .with_timezone(&Utc);
        let day_end = day_start + Duration::hours(24);

        let events = sqlx::query_as::<_, CalendarEvent>(sqlx::AssertSqlSafe(format!(
            "SELECT {EVENT_COLUMNS}
		FROM calendar_events
		WHERE workspace_id = $1 AND user_id = $2
		  AND status <> 'cancelled'
		  AND end_at > $3 AND start_at < $4
		ORDER BY start_at ASC, id ASC"
        )))
        .bind(ws)
        .bind(user)
        .bind(day_start)
        .bind(day_end)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?
        .into_iter()
        .map(Event::from_row)
        .collect();

        let reminders = sqlx::query_as::<_, Reminder>(sqlx::AssertSqlSafe(format!(
            "SELECT {REMINDER_COLUMNS}
		FROM reminders
		WHERE workspace_id = $1 AND user_id = $2
		  AND completed = false
		  AND due_at IS NOT NULL AND due_at < $3
		ORDER BY due_at ASC, priority DESC"
        )))
        .bind(ws)
        .bind(user)
        .bind(day_end)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        let (overdue, due_today): (Vec<_>, Vec<_>) = reminders
            .into_iter()
            .partition(|r| r.due_at.is_some_and(|d| d < day_start));

        let pending: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM calendar_proposals
		WHERE workspace_id = $1 AND user_id = $2 AND status = 'pending'",
        )
        .bind(ws)
        .bind(user)
        .fetch_one(&self.pool)
        .await
        .map_err(db_err)?;

        let focus = self.get_focus_state(ws, user).await?;

        Ok(DailyBriefingResult {
            date: date.format("%Y-%m-%d").to_string(),
            events,
            overdue_reminders: overdue,
            due_today_reminders: due_today,
            pending_proposals_count: pending,
            focus,
        })
    }
}
