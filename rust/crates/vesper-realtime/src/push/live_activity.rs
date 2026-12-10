//! ActivityKit Live Activity token storage, APNs start/update/end delivery,
//! and run-status formatting (port of `server/internal/push/live_activity.go`).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use uuid::Uuid;

use crate::companion::CompanionDevice;

use super::dispatcher::Dispatcher;
use super::service::{DeliveryResult, DynNotifier, Service};
use super::{
    DeviceTarget, LIVE_ACTIVITY_EVENT_END, LIVE_ACTIVITY_EVENT_START, LIVE_ACTIVITY_EVENT_UPDATE,
    LiveActivityAttributes, LiveActivityContentState, LiveActivityPush, PushError, clip_text,
    validate_device_token, validate_environment,
};

/// Keep ended Live Activities on the Lock Screen briefly so the person can see
/// the outcome before iOS auto-dismisses them.
const LIVE_ACTIVITY_END_DISMISSAL_DELAY: Duration = Duration::minutes(5);

/// Chat runs with zero tool calls wait briefly before pushing a Live Activity
/// so 1-second conversational replies don't flicker Dynamic Island.
const LIVE_ACTIVITY_CHAT_GRACE_PERIOD: Duration = Duration::seconds(4);

/// Throttle pure tool-call counter increments to preserve APNs Live Activity
/// budget.
const LIVE_ACTIVITY_MIN_COUNTER_INTERVAL: Duration = Duration::seconds(5);

/// A `companion_live_activity_tokens` row.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct CompanionLiveActivityToken {
    pub device_id: Uuid,
    pub run_id: Uuid,
    pub push_token: String,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, sqlx::FromRow)]
struct UserRunLiveActivityToken {
    device_id: Uuid,
    push_token: String,
    device_name: String,
    apns_environment: String,
}

impl Service {
    /// Stores the iOS ActivityKit push-to-start token on an active paired
    /// companion device.
    pub async fn register_live_activity_start_token(
        &self,
        device_id: Uuid,
        raw_token: &str,
        raw_env: &str,
    ) -> Result<CompanionDevice, PushError> {
        let token = validate_device_token(raw_token)
            .map_err(|e| PushError::invalid("token", e.to_string()))?;
        let env = validate_environment(raw_env)
            .map_err(|e| PushError::invalid("environment", e.to_string()))?;
        let dev = sqlx::query_as::<_, CompanionDevice>(
            "UPDATE companion_devices
             SET live_activity_start_token = $2,
                 apns_environment = $3,
                 live_activity_start_updated_at = now()
             WHERE id = $1 AND revoked_at IS NULL
             RETURNING id, user_id, name, platform, token_hash, created_at, last_used_at, revoked_at,
                       apns_token, apns_environment, apns_updated_at,
                       live_activity_start_token, live_activity_start_updated_at",
        )
        .bind(device_id)
        .bind(&token)
        .bind(env)
        .fetch_optional(self.pool())
        .await?;
        dev.ok_or(PushError::NotFound)
    }

    /// Clears the ActivityKit push-to-start token from a companion device.
    pub async fn clear_live_activity_start_token(&self, device_id: Uuid) -> Result<(), PushError> {
        sqlx::query(
            "UPDATE companion_devices
             SET live_activity_start_token = '', live_activity_start_updated_at = NULL
             WHERE id = $1",
        )
        .bind(device_id)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    /// Binds an iOS ActivityKit per-run push update token to a paired companion
    /// device and a run belonging to the device's workspace.
    pub async fn register_live_activity_token(
        &self,
        device_id: Uuid,
        run_id: Uuid,
        raw_token: &str,
    ) -> Result<CompanionLiveActivityToken, PushError> {
        let token = validate_device_token(raw_token)
            .map_err(|e| PushError::invalid("token", e.to_string()))?;
        let row = sqlx::query_as::<_, CompanionLiveActivityToken>(
            "INSERT INTO companion_live_activity_tokens (device_id, run_id, push_token, updated_at)
             SELECT cd.id, r.id, $3::text, now()
             FROM companion_devices cd
             JOIN users u ON u.id = cd.user_id
             JOIN runs r ON r.id = $2::uuid AND r.workspace_id = u.workspace_id
             WHERE cd.id = $1::uuid AND cd.revoked_at IS NULL
             ON CONFLICT (device_id, run_id) DO UPDATE SET
                 push_token = EXCLUDED.push_token,
                 updated_at = now()
             RETURNING device_id, run_id, push_token, updated_at",
        )
        .bind(device_id)
        .bind(run_id)
        .bind(&token)
        .fetch_optional(self.pool())
        .await?;
        row.ok_or(PushError::NotFound)
    }

    /// Removes a device's ActivityKit push update token for one run.
    pub async fn clear_live_activity_token(
        &self,
        device_id: Uuid,
        run_id: Uuid,
    ) -> Result<(), PushError> {
        sqlx::query(
            "DELETE FROM companion_live_activity_tokens
             WHERE device_id = $1 AND run_id = $2",
        )
        .bind(device_id)
        .bind(run_id)
        .execute(self.pool())
        .await?;
        Ok(())
    }

    async fn live_activity_notifier_for(
        &self,
        workspace_id: Uuid,
    ) -> Result<Option<(Arc<dyn DynNotifier>, String)>, PushError> {
        let (notifier, default_env) = self.notifier_for(workspace_id).await?;
        if !notifier.supports_live_activity() {
            return Ok(None);
        }
        Ok(Some((notifier, default_env)))
    }

    async fn list_live_activity_start_devices(
        &self,
        user_id: Uuid,
    ) -> Result<Vec<CompanionDevice>, PushError> {
        let rows = sqlx::query_as::<_, CompanionDevice>(
            "SELECT id, user_id, name, platform, token_hash, created_at, last_used_at, revoked_at,
                    apns_token, apns_environment, apns_updated_at,
                    live_activity_start_token, live_activity_start_updated_at
             FROM companion_devices
             WHERE user_id = $1 AND revoked_at IS NULL AND live_activity_start_token <> ''
             ORDER BY last_used_at DESC",
        )
        .bind(user_id)
        .fetch_all(self.pool())
        .await?;
        Ok(rows)
    }

    async fn list_live_activity_tokens_for_user_run(
        &self,
        user_id: Uuid,
        run_id: Uuid,
    ) -> Result<Vec<UserRunLiveActivityToken>, PushError> {
        let rows = sqlx::query_as::<_, UserRunLiveActivityToken>(
            "SELECT t.device_id, t.push_token, cd.name AS device_name, cd.apns_environment
             FROM companion_live_activity_tokens t
             JOIN companion_devices cd ON cd.id = t.device_id
             WHERE cd.user_id = $1 AND cd.revoked_at IS NULL AND t.run_id = $2
             ORDER BY t.updated_at DESC",
        )
        .bind(user_id)
        .bind(run_id)
        .fetch_all(self.pool())
        .await?;
        Ok(rows)
    }

    /// Sends an APNs push-to-start Live Activity payload to every active paired
    /// device for `user_id` that has a push-to-start token and does not already
    /// track `run_id` locally.
    pub async fn start_live_activity_for_user(
        &self,
        workspace_id: Uuid,
        user_id: Uuid,
        run_id: Uuid,
        attrs: LiveActivityAttributes,
        state: LiveActivityContentState,
    ) -> Result<Vec<DeliveryResult>, PushError> {
        let Some((notifier, default_env)) = self.live_activity_notifier_for(workspace_id).await?
        else {
            return Ok(Vec::new());
        };
        let devices = self.list_live_activity_start_devices(user_id).await?;
        if devices.is_empty() {
            return Ok(Vec::new());
        }

        let existing_tokens = self
            .list_live_activity_tokens_for_user_run(user_id, run_id)
            .await?;
        let already_tracked: HashSet<Uuid> = existing_tokens.iter().map(|t| t.device_id).collect();

        let now = Utc::now();
        let agent = if attrs.agent_name.trim().is_empty() {
            "Vesper"
        } else {
            attrs.agent_name.as_str()
        };
        let alert_title = format!("{} started working", clip_text(agent, 40));
        let alert_body = clip_text(&attrs.title, 120);

        let la_push = LiveActivityPush {
            event: LIVE_ACTIVITY_EVENT_START.to_owned(),
            timestamp: Some(now),
            dismissal_date: None,
            attributes: Some(attrs),
            content_state: state,
            alert_title,
            alert_body,
            priority: 10,
        };

        let mut results = Vec::with_capacity(devices.len());
        for d in devices {
            if already_tracked.contains(&d.id) {
                continue;
            }
            let env = if d.apns_environment.is_empty() {
                default_env.clone()
            } else {
                d.apns_environment
            };
            let target = DeviceTarget {
                device_id: d.id,
                device_name: d.name.clone(),
                token: d.live_activity_start_token,
                environment: env.clone(),
            };
            let mut res = DeliveryResult {
                device_id: d.id,
                device_name: d.name.clone(),
                environment: env,
                sent: false,
                error: String::new(),
            };
            match notifier.send_live_activity_push(&target, &la_push).await {
                Ok(()) => res.sent = true,
                Err(err) => {
                    res.error = err.to_string();
                    if err.is_unregistered() {
                        tracing::info!(
                            device_id = %d.id,
                            device_name = %d.name,
                            "clearing unregistered live activity start token"
                        );
                        let _ = self.clear_live_activity_start_token(d.id).await;
                    } else {
                        tracing::warn!(
                            device_id = %d.id,
                            run_id = %run_id,
                            error = %err,
                            "APNs live activity start failed"
                        );
                    }
                }
            }
            results.push(res);
        }
        Ok(results)
    }

    /// Sends an APNs Live Activity content-state update to every paired device
    /// tracking `run_id`.
    pub async fn update_live_activity_for_user(
        &self,
        workspace_id: Uuid,
        user_id: Uuid,
        run_id: Uuid,
        state: LiveActivityContentState,
        high_priority: bool,
    ) -> Result<Vec<DeliveryResult>, PushError> {
        let Some((notifier, default_env)) = self.live_activity_notifier_for(workspace_id).await?
        else {
            return Ok(Vec::new());
        };
        let tokens = self
            .list_live_activity_tokens_for_user_run(user_id, run_id)
            .await?;
        if tokens.is_empty() {
            return Ok(Vec::new());
        }

        let la_push = LiveActivityPush {
            event: LIVE_ACTIVITY_EVENT_UPDATE.to_owned(),
            timestamp: Some(Utc::now()),
            dismissal_date: None,
            attributes: None,
            content_state: state,
            alert_title: String::new(),
            alert_body: String::new(),
            priority: if high_priority { 10 } else { 5 },
        };

        let mut results = Vec::with_capacity(tokens.len());
        for t in tokens {
            let env = if t.apns_environment.is_empty() {
                default_env.clone()
            } else {
                t.apns_environment
            };
            let target = DeviceTarget {
                device_id: t.device_id,
                device_name: t.device_name.clone(),
                token: t.push_token,
                environment: env.clone(),
            };
            let mut res = DeliveryResult {
                device_id: t.device_id,
                device_name: t.device_name,
                environment: env,
                sent: false,
                error: String::new(),
            };
            match notifier.send_live_activity_push(&target, &la_push).await {
                Ok(()) => res.sent = true,
                Err(err) => {
                    res.error = err.to_string();
                    if err.is_unregistered() {
                        let _ = self.clear_live_activity_token(t.device_id, run_id).await;
                    } else {
                        tracing::warn!(
                            device_id = %t.device_id,
                            run_id = %run_id,
                            error = %err,
                            "APNs live activity update failed"
                        );
                    }
                }
            }
            results.push(res);
        }
        Ok(results)
    }

    /// Sends an APNs Live Activity `end` push (with a short dismissal grace
    /// period so the outcome stays glanceable on the Lock Screen) and cleans up
    /// stored per-run update tokens.
    pub async fn end_live_activity_for_user(
        &self,
        workspace_id: Uuid,
        user_id: Uuid,
        run_id: Uuid,
        state: LiveActivityContentState,
    ) -> Result<Vec<DeliveryResult>, PushError> {
        let Some((notifier, default_env)) = self.live_activity_notifier_for(workspace_id).await?
        else {
            return Ok(Vec::new());
        };
        let tokens = self
            .list_live_activity_tokens_for_user_run(user_id, run_id)
            .await?;
        if tokens.is_empty() {
            return Ok(Vec::new());
        }

        let now = Utc::now();
        let la_push = LiveActivityPush {
            event: LIVE_ACTIVITY_EVENT_END.to_owned(),
            timestamp: Some(now),
            dismissal_date: Some(now + LIVE_ACTIVITY_END_DISMISSAL_DELAY),
            attributes: None,
            content_state: state,
            alert_title: String::new(),
            alert_body: String::new(),
            priority: 10,
        };

        let mut results = Vec::with_capacity(tokens.len());
        for t in tokens {
            let env = if t.apns_environment.is_empty() {
                default_env.clone()
            } else {
                t.apns_environment
            };
            let target = DeviceTarget {
                device_id: t.device_id,
                device_name: t.device_name.clone(),
                token: t.push_token,
                environment: env.clone(),
            };
            let mut res = DeliveryResult {
                device_id: t.device_id,
                device_name: t.device_name,
                environment: env,
                sent: false,
                error: String::new(),
            };
            match notifier.send_live_activity_push(&target, &la_push).await {
                Ok(()) => res.sent = true,
                Err(err) => {
                    res.error = err.to_string();
                    tracing::warn!(
                        device_id = %t.device_id,
                        run_id = %run_id,
                        error = %err,
                        "APNs live activity end failed"
                    );
                }
            }
            let _ = self.clear_live_activity_token(t.device_id, run_id).await;
            results.push(res);
        }
        Ok(results)
    }
}

/// Produces the human-readable status label mirrored by VesperCore's
/// `CompanionActivityLogic.stateLabel`.
pub fn format_run_status_label(state: &str, wait_reason: &str) -> String {
    match state {
        "starting" => "Starting".to_owned(),
        "running" => "Working".to_owned(),
        "queued" => "Queued".to_owned(),
        "waiting_for_quota" => "Waiting for quota".to_owned(),
        "paused" => "Paused".to_owned(),
        "completed" => "Completed".to_owned(),
        "failed" => "Failed".to_owned(),
        "cancelled" => "Cancelled".to_owned(),
        "waiting" => match wait_reason {
            "approval" => "Waiting for approval",
            "human_reply" => "Waiting for reply",
            "mockup_review" => "Waiting for mockup review",
            "delegation" => "Waiting on subagent",
            "checks" => "Running checks",
            "pause" => "Paused",
            _ => "Waiting",
        }
        .to_owned(),
        "" => "Working".to_owned(),
        other => {
            let mut chars = other.chars();
            match chars.next() {
                None => "Working".to_owned(),
                Some(first) => {
                    let mut out = first.to_uppercase().to_string();
                    out.push_str(&chars.as_str().replace('_', " "));
                    out
                }
            }
        }
    }
}

/// Reports whether a run is paused or waiting for human input.
pub fn run_needs_attention(state: &str, wait_reason: &str) -> bool {
    if state != "waiting" && state != "paused" {
        return false;
    }
    if wait_reason.is_empty() {
        return state == "paused";
    }
    wait_reason != "delegation" && wait_reason != "checks"
}

pub(crate) fn is_run_terminal(state: &str) -> bool {
    matches!(state, "completed" | "failed" | "cancelled")
}

pub(crate) fn is_run_live(state: &str) -> bool {
    matches!(
        state,
        "queued" | "starting" | "running" | "waiting" | "paused" | "waiting_for_quota"
    )
}

#[derive(Debug, sqlx::FromRow)]
pub(crate) struct LiveActivityRunSnapshot {
    pub(crate) run_id: Uuid,
    pub(crate) state: String,
    pub(crate) wait_reason: String,
    pub(crate) harness: String,
    pub(crate) purpose: String,
    pub(crate) agent_name: String,
    pub(crate) ticket_key: String,
    pub(crate) chat_id: String,
    pub(crate) title: String,
    pub(crate) started_at: DateTime<Utc>,
    pub(crate) tool_calls: i32,
    pub(crate) steps_done: i32,
    pub(crate) steps_total: i32,
    pub(crate) current_step: String,
}

impl LiveActivityRunSnapshot {
    fn attributes(&self) -> LiveActivityAttributes {
        let mut title = self.title.trim().to_owned();
        if title.is_empty() && !self.ticket_key.trim().is_empty() {
            title = self.ticket_key.clone();
        }
        if title.is_empty() {
            let purpose = if self.purpose.is_empty() {
                "agent"
            } else {
                self.purpose.as_str()
            };
            let mut chars = purpose.chars();
            if let Some(first) = chars.next() {
                title = format!("{}{} run", first.to_uppercase(), chars.as_str());
            } else {
                title = "Agent run".to_owned();
            }
        }
        LiveActivityAttributes {
            run_id: self.run_id.to_string(),
            title: clip_text(&title, 90),
            harness: self.harness.clone(),
            agent_name: clip_text(&self.agent_name, 40),
            purpose: self.purpose.clone(),
            ticket_key: self.ticket_key.clone(),
            chat_id: self.chat_id.clone(),
            started_at_epoch: self.started_at.timestamp(),
        }
    }

    fn content_state(&self, now: DateTime<Utc>) -> LiveActivityContentState {
        LiveActivityContentState {
            state: self.state.clone(),
            status_label: format_run_status_label(&self.state, &self.wait_reason),
            current_step: clip_text(&self.current_step, 90),
            tool_calls: i64::from(self.tool_calls),
            steps_done: i64::from(self.steps_done),
            steps_total: i64::from(self.steps_total),
            needs_attention: run_needs_attention(&self.state, &self.wait_reason),
            updated_at_epoch: now.timestamp(),
        }
    }

    fn eligible_for_start(&self, now: DateTime<Utc>) -> bool {
        if !is_run_live(&self.state) {
            return false;
        }
        if self.purpose != "chat" && self.purpose != "space_coordinator" {
            return true;
        }
        self.tool_calls > 0
            || self.steps_total > 0
            || run_needs_attention(&self.state, &self.wait_reason)
            || (now - self.started_at) >= LIVE_ACTIVITY_CHAT_GRACE_PERIOD
    }
}

#[derive(Debug, Clone)]
pub(crate) struct TrackedLiveRun {
    pub(crate) last_state: LiveActivityContentState,
    pub(crate) last_push_at: DateTime<Utc>,
}

fn content_state_major_changed(
    prev: &LiveActivityContentState,
    next: &LiveActivityContentState,
) -> bool {
    prev.state != next.state
        || prev.status_label != next.status_label
        || prev.current_step != next.current_step
        || prev.steps_done != next.steps_done
        || prev.steps_total != next.steps_total
        || prev.needs_attention != next.needs_attention
}

struct StartOp {
    run_id: Uuid,
    attrs: LiveActivityAttributes,
    state: LiveActivityContentState,
}

struct UpdateOp {
    run_id: Uuid,
    state: LiveActivityContentState,
    high_priority: bool,
}

struct EndOp {
    run_id: Uuid,
    state: LiveActivityContentState,
}

impl Dispatcher {
    /// Reconciles active and recently finished top-level runs for one user and
    /// sends ActivityKit start, update, and end APNs pushes as runs progress.
    pub async fn sync_live_activities_user(
        &self,
        workspace_id: Uuid,
        user_id: Uuid,
    ) -> Result<(), PushError> {
        let now = Utc::now();

        let token_run_ids: Vec<Uuid> = sqlx::query_scalar(
            "SELECT DISTINCT t.run_id
             FROM companion_live_activity_tokens t
             JOIN companion_devices cd ON cd.id = t.device_id
             WHERE cd.user_id = $1 AND cd.revoked_at IS NULL",
        )
        .bind(user_id)
        .fetch_all(self.pool())
        .await?;

        let (baseline_done, extra_ids) = {
            let mut st = self.lock_state();
            let baseline_done = st
                .live_baseline_done
                .get(&user_id)
                .copied()
                .unwrap_or(false);
            let user_runs = st.tracked_runs.entry(user_id).or_default();
            let mut extra_set: HashSet<Uuid> = user_runs.keys().copied().collect();
            extra_set.extend(token_run_ids.iter().copied());
            (baseline_done, extra_set.into_iter().collect::<Vec<_>>())
        };

        let snapshots = self
            .query_live_activity_runs(workspace_id, &extra_ids)
            .await?;

        let token_run_set: HashSet<Uuid> = token_run_ids.into_iter().collect();
        let mut starts = Vec::new();
        let mut updates = Vec::new();
        let mut ends = Vec::new();

        {
            let mut st = self.lock_state();
            let user_runs: &mut HashMap<Uuid, TrackedLiveRun> =
                st.tracked_runs.entry(user_id).or_default();

            for snap in &snapshots {
                let state = snap.content_state(now);
                let has_token = token_run_set.contains(&snap.run_id);
                let tracked = user_runs.contains_key(&snap.run_id);

                if is_run_terminal(&snap.state) {
                    if tracked || has_token {
                        ends.push(EndOp {
                            run_id: snap.run_id,
                            state,
                        });
                        user_runs.remove(&snap.run_id);
                    }
                    continue;
                }
                if !is_run_live(&snap.state) {
                    continue;
                }

                if !baseline_done {
                    user_runs.insert(
                        snap.run_id,
                        TrackedLiveRun {
                            last_state: state,
                            last_push_at: now,
                        },
                    );
                    continue;
                }

                if !tracked {
                    if has_token {
                        user_runs.insert(
                            snap.run_id,
                            TrackedLiveRun {
                                last_state: state,
                                last_push_at: now,
                            },
                        );
                        continue;
                    }
                    if !snap.eligible_for_start(now) {
                        continue;
                    }
                    user_runs.insert(
                        snap.run_id,
                        TrackedLiveRun {
                            last_state: state.clone(),
                            last_push_at: now,
                        },
                    );
                    starts.push(StartOp {
                        run_id: snap.run_id,
                        attrs: snap.attributes(),
                        state,
                    });
                    continue;
                }

                if let Some(prev) = user_runs.get_mut(&snap.run_id) {
                    let major = content_state_major_changed(&prev.last_state, &state);
                    let counter_changed = prev.last_state.tool_calls != state.tool_calls;
                    if major
                        || (counter_changed
                            && (now - prev.last_push_at) >= LIVE_ACTIVITY_MIN_COUNTER_INTERVAL)
                    {
                        prev.last_state = state.clone();
                        prev.last_push_at = now;
                        if has_token {
                            updates.push(UpdateOp {
                                run_id: snap.run_id,
                                high_priority: major || state.needs_attention,
                                state,
                            });
                        }
                    }
                }
            }
            st.live_baseline_done.insert(user_id, true);
        }

        for op in starts {
            self.service()
                .start_live_activity_for_user(workspace_id, user_id, op.run_id, op.attrs, op.state)
                .await?;
        }
        for op in updates {
            self.service()
                .update_live_activity_for_user(
                    workspace_id,
                    user_id,
                    op.run_id,
                    op.state,
                    op.high_priority,
                )
                .await?;
        }
        for op in ends {
            self.service()
                .end_live_activity_for_user(workspace_id, user_id, op.run_id, op.state)
                .await?;
        }
        Ok(())
    }

    async fn query_live_activity_runs(
        &self,
        workspace_id: Uuid,
        extra_run_ids: &[Uuid],
    ) -> Result<Vec<LiveActivityRunSnapshot>, PushError> {
        let rows = sqlx::query_as::<_, LiveActivityRunSnapshot>(
            "SELECT
                r.id AS run_id,
                r.state,
                coalesce(r.wait_reason, '')::text AS wait_reason,
                r.harness,
                r.purpose,
                coalesce(a.name, '')::text AS agent_name,
                ''::text AS ticket_key,
                coalesce(cs.chat_id::text, wr.chat_id::text, rj.chat_id::text, lc.chat_id::text, '')::text AS chat_id,
                coalesce(
                    nullif(trim(wr.name), ''),
                    nullif(trim(rj.title), ''),
                    nullif(trim(lc.topic), ''),
                    nullif(trim(cs.title), ''),
                    ''
                )::text AS title,
                r.started_at,
                r.tool_calls,
                0::int AS steps_done,
                0::int AS steps_total,
                ''::text AS current_step
             FROM runs r
             LEFT JOIN agents a ON a.id = r.agent_id
             LEFT JOIN LATERAL (
                SELECT w.name, w.chat_id
                FROM workflow_steps ws
                JOIN workflow_runs w ON w.id = ws.run_id
                WHERE ws.agent_run_id = r.id
                LIMIT 1
             ) wr ON true
             LEFT JOIN LATERAL (
                SELECT j.title, j.chat_id
                FROM research_tasks rt
                JOIN research_jobs j ON j.id = rt.job_id
                WHERE rt.run_id = r.id
                LIMIT 1
             ) rj ON true
             LEFT JOIN LATERAL (
                SELECT c.topic, c.chat_id
                FROM learning_runs lr
                JOIN learning_courses c ON c.id = lr.course_id
                WHERE lr.run_id = r.id
                LIMIT 1
             ) lc ON true
             LEFT JOIN LATERAL (
                SELECT c.id AS chat_id, c.title
                FROM chat_sessions c
                WHERE r.purpose IN ('chat', 'space_coordinator') AND (
                    c.current_run_id = r.id
                    OR c.id IN (SELECT m.session_id FROM chat_messages m WHERE m.run_id = r.id)
                )
                ORDER BY (c.current_run_id = r.id) DESC
                LIMIT 1
             ) cs ON true
             WHERE r.workspace_id = $1
               AND (
                r.state IN ('queued', 'starting', 'running', 'waiting', 'paused', 'waiting_for_quota')
                OR r.id = ANY($2::uuid[])
               )
             ORDER BY r.started_at DESC
             LIMIT 25",
        )
        .bind(workspace_id)
        .bind(extra_run_ids)
        .fetch_all(self.pool())
        .await?;
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_run_status_label_and_needs_attention() {
        assert_eq!(
            format_run_status_label("waiting", "approval"),
            "Waiting for approval"
        );
        assert_eq!(format_run_status_label("running", ""), "Working");
        assert_eq!(format_run_status_label("", ""), "Working");
        assert_eq!(format_run_status_label("custom_state", ""), "Custom state");
        assert!(run_needs_attention("waiting", "approval"));
        assert!(!run_needs_attention("waiting", "delegation"));
        assert!(!run_needs_attention("waiting", "checks"));
        assert!(run_needs_attention("paused", ""));
        assert!(!run_needs_attention("running", ""));
    }
}
