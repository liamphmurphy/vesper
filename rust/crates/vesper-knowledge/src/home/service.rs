//! The Home Screen service: lenses, the inbox and the summary cards.

use std::sync::Arc;

use chrono::{DateTime, Duration, TimeZone, Timelike, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Row};
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_db::models::HomeCard;

use super::ports::{
    CalendarEvent, CalendarFocusState, CalendarProposal, CalendarProvider, CalendarReminder,
    CustomAppsProvider, HomeFeedCard, MailProvider,
};

pub const LENS_ALL: &str = "all";
pub const LENS_PERSONAL: &str = "personal";
pub const LENS_ENGINEERING: &str = "engineering";

/// `ListInbox`, verbatim (`$1` user, `$2` project, `$3` space, `$4` workspace).
const LIST_INBOX_SQL: &str = include_str!("list_inbox.sql");

const HOME_CARD_COLS: &str = "id, workspace_id, user_id, source, source_id, source_label, source_slug, category, kind, \
     title, subtitle, metric_value, metric_delta, items_json, sparkline_json, \
     accent, href, actions_json, priority, expires_at, dismissed_at, created_at, updated_at";

/// Coerces an arbitrary query parameter into one of all|personal|engineering.
pub fn normalize_lens(raw: &str) -> &'static str {
    match raw.trim().to_lowercase().as_str() {
        LENS_PERSONAL => LENS_PERSONAL,
        LENS_ENGINEERING => LENS_ENGINEERING,
        _ => LENS_ALL,
    }
}

/// Aggregates local Postgres state for `/api/v1/home/*` and Persona MCP tools.
/// The calendar, mail, and Custom Apps providers are optional: without one,
/// that part of Home is empty.
pub struct Service {
    pool: PgPool,
    custom_apps: Option<Arc<dyn CustomAppsProvider>>,
    calendar: Option<Arc<dyn CalendarProvider>>,
    mail: Option<Arc<dyn MailProvider>>,
}

impl Service {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            custom_apps: None,
            calendar: None,
            mail: None,
        }
    }

    pub fn with_custom_apps(mut self, p: Arc<dyn CustomAppsProvider>) -> Self {
        self.custom_apps = Some(p);
        self
    }

    pub fn with_calendar(mut self, p: Arc<dyn CalendarProvider>) -> Self {
        self.calendar = Some(p);
        self
    }

    pub fn with_mail(mut self, p: Arc<dyn MailProvider>) -> Self {
        self.mail = Some(p);
        self
    }
}

fn internal(e: impl std::error::Error + Send + Sync + 'static) -> AppError {
    AppError::internal(e)
}

/// A single row inside a native Home card (list, checklist, timeline).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CardItem {
    #[serde(default)]
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done: Option<bool>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tone: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub href: String,
}

/// An optional native button on a Home card.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CardAction {
    #[serde(default)]
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub href: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub kind: String,
}

/// The unified native SwiftUI card representation for both stored `home_cards`
/// (Persona MCP / pushed Custom App cards) and live-evaluated Custom App
/// `manifest.home_feed` cards.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Card {
    pub id: String,
    /// `persona` | `custom_app` | `system`
    pub source: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source_id: String,
    pub source_label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source_slug: String,
    /// `personal` | `engineering` | `general`
    pub category: String,
    /// `metric` | `list` | `timeline` | `alert` | `checklist`
    pub kind: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub subtitle: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub metric_value: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub metric_delta: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<CardItem>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sparkline: Vec<f64>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub accent: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub href: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<CardAction>,
    pub priority: i32,
    pub dismissible: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Creates or updates an ephemeral native card on Home.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PostCardInput {
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub source_id: String,
    #[serde(default)]
    pub source_label: String,
    #[serde(default)]
    pub source_slug: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub subtitle: String,
    #[serde(default)]
    pub metric_value: String,
    #[serde(default)]
    pub metric_delta: String,
    #[serde(default)]
    pub items: Vec<CardItem>,
    #[serde(default)]
    pub sparkline: Vec<f64>,
    #[serde(default)]
    pub accent: String,
    #[serde(default)]
    pub href: String,
    #[serde(default)]
    pub actions: Vec<CardAction>,
    #[serde(default)]
    pub priority: i32,
    #[serde(default)]
    pub ttl_hours: Option<f64>,
    #[serde(default)]
    pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Greeting {
    pub date_kicker: String,
    pub headline: String,
    pub tail: String,
    /// `neutral` | `accent` | `warning`
    pub tail_tone: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FocusSummary {
    pub active: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Counts {
    pub approvals: i32,
    pub mail_followups: i32,
    pub overdue_reminders: i32,
    pub today_reminders: i32,
    pub knowledge_reviews: i32,
    pub calendar_proposals: i32,
    pub active_runs: i32,
    pub pending_pushes: i32,
    pub total_waiting: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActiveRun {
    pub chat_id: Uuid,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub branch: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub repo_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub persona_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub harness: String,
    pub state: String,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingPush {
    pub id: Uuid,
    pub chat_id: Uuid,
    pub chat_title: String,
    pub title: String,
    pub branch: String,
    pub draft: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr_number: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pr_url: Option<String>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitingItem {
    pub id: String,
    /// `push_request` | `knowledge_review` | `reminder` | `mail_followup` | `calendar_proposal` | `inbox`
    pub kind: String,
    /// `personal` | `engineering` | `general`
    pub category: String,
    pub title: String,
    pub subtitle: String,
    /// `warning` | `danger` | `accent` | `info` | `neutral`
    pub tone: String,
    pub href: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub action_label: String,
    /// `open` | `complete_reminder`
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub action_kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub target_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventSummary {
    pub id: Uuid,
    pub title: String,
    pub start_at: DateTime<Utc>,
    pub end_at: DateTime<Utc>,
    pub all_day: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub location: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub calendar_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub calendar_color: String,
    pub is_next: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReminderSummary {
    pub id: Uuid,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_at: Option<DateTime<Utc>>,
    pub overdue: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub list_name: String,
    pub priority: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecentChat {
    pub chat_id: Uuid,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub persona_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub repo_label: String,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HomeAppSummary {
    pub slug: String,
    pub name: String,
    pub category: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub accent: String,
    pub href: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Summary {
    pub lens: String,
    pub generated_at: DateTime<Utc>,
    pub greeting: Greeting,
    pub focus: FocusSummary,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_event: Option<EventSummary>,
    pub counts: Counts,
    pub active_runs: Vec<ActiveRun>,
    pub pending_pushes: Vec<PendingPush>,
    pub waiting_items: Vec<WaitingItem>,
    pub today_events: Vec<EventSummary>,
    pub today_reminders: Vec<ReminderSummary>,
    pub cards: Vec<Card>,
    pub recent_coding_chats: Vec<RecentChat>,
    pub home_apps: Vec<HomeAppSummary>,
}

fn rune_count(s: &str) -> usize {
    s.chars().count()
}

impl Service {
    /// Inserts (or updates by source+source_id) an active native Home card.
    pub async fn post_card(
        &self,
        ws: Uuid,
        user_id: Uuid,
        input: PostCardInput,
    ) -> Result<Card, AppError> {
        let mut source = input.source.trim().to_lowercase();
        if source.is_empty() {
            source = "persona".to_string();
        }
        if !matches!(source.as_str(), "persona" | "custom_app" | "system") {
            return Err(AppError::invalid(
                "source",
                "must be persona, custom_app, or system",
            ));
        }

        let mut category = input.category.trim().to_lowercase();
        if category.is_empty() {
            category = "general".to_string();
        }
        if !matches!(category.as_str(), "personal" | "engineering" | "general") {
            return Err(AppError::invalid(
                "category",
                "must be personal, engineering, or general",
            ));
        }

        let mut kind = input.kind.trim().to_lowercase();
        if kind.is_empty() {
            kind = if input.items.is_empty() {
                "metric"
            } else {
                "list"
            }
            .to_string();
        }
        if !matches!(
            kind.as_str(),
            "metric" | "list" | "timeline" | "alert" | "checklist"
        ) {
            return Err(AppError::invalid(
                "kind",
                "must be metric, list, timeline, alert, or checklist",
            ));
        }

        let title = input.title.trim().to_string();
        if title.is_empty() {
            return Err(AppError::invalid("title", "title is required"));
        }
        if rune_count(&title) > 160 {
            return Err(AppError::invalid("title", "title exceeds 160 characters"));
        }
        let subtitle = input.subtitle.trim().to_string();
        if rune_count(&subtitle) > 320 {
            return Err(AppError::invalid(
                "subtitle",
                "subtitle exceeds 320 characters",
            ));
        }

        let accent = input.accent.trim().to_lowercase();
        if !accent.is_empty()
            && !matches!(
                accent.as_str(),
                "accent" | "green" | "blue" | "amber" | "orange" | "pink" | "teal" | "red"
            )
        {
            return Err(AppError::invalid("accent", "invalid accent color"));
        }

        let href = input.href.trim().to_string();
        if !href.is_empty() && !href.starts_with('/') {
            return Err(AppError::invalid(
                "href",
                "href must be an internal path starting with /",
            ));
        }

        let mut priority = input.priority;
        if priority == 0 {
            priority = 50;
        }
        if !(0..=100).contains(&priority) {
            return Err(AppError::invalid(
                "priority",
                "priority must be between 0 and 100",
            ));
        }

        let mut items = input.items;
        items.truncate(8);
        let mut sparkline = input.sparkline;
        if sparkline.len() > 24 {
            sparkline = sparkline.split_off(sparkline.len() - 24);
        }
        let mut actions = input.actions;
        actions.truncate(3);

        let now = Utc::now();
        let expires_at = if let Some(t) = input.expires_at {
            Some(t)
        } else if let Some(h) = input.ttl_hours {
            (h > 0.0).then(|| now + Duration::milliseconds((h * 3_600_000.0) as i64))
        } else if source == "persona" {
            // Default 24h TTL on persona-posted cards so Home stays fresh and never rots.
            Some(now + Duration::hours(24))
        } else {
            None
        };

        let items_json = serde_json::to_value(&items).map_err(internal)?;
        let spark_json = serde_json::to_value(&sparkline).map_err(internal)?;
        let actions_json = serde_json::to_value(&actions).map_err(internal)?;

        let source_id = input.source_id.trim().to_string();
        let source_label = input.source_label.trim().to_string();
        let source_slug = input.source_slug.trim().to_string();
        let metric_value = input.metric_value.trim().to_string();
        let metric_delta = input.metric_delta.trim().to_string();

        // If a stable source_id is given, update the existing active card in place
        // rather than piling up duplicates across recurring runs.
        if !source_id.is_empty() {
            let existing: Option<Uuid> = sqlx::query_scalar(
                "SELECT id FROM home_cards
			WHERE workspace_id = $1 AND user_id = $2 AND source = $3 AND source_id = $4 AND dismissed_at IS NULL
			ORDER BY updated_at DESC LIMIT 1",
            )
            .bind(ws)
            .bind(user_id)
            .bind(&source)
            .bind(&source_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
            if let Some(existing_id) = existing {
                let row = sqlx::query_as::<_, HomeCard>(sqlx::AssertSqlSafe(format!(
                    "UPDATE home_cards
				SET source_label = $2,
				    source_slug = $3,
				    category = $4,
				    kind = $5,
				    title = $6,
				    subtitle = $7,
				    metric_value = $8,
				    metric_delta = $9,
				    items_json = $10,
				    sparkline_json = $11,
				    accent = $12,
				    href = $13,
				    actions_json = $14,
				    priority = $15,
				    expires_at = $16,
				    updated_at = now()
				WHERE id = $1
				RETURNING {HOME_CARD_COLS}"
                )))
                .bind(existing_id)
                .bind(&source_label)
                .bind(&source_slug)
                .bind(&category)
                .bind(&kind)
                .bind(&title)
                .bind(&subtitle)
                .bind(&metric_value)
                .bind(&metric_delta)
                .bind(&items_json)
                .bind(&spark_json)
                .bind(&accent)
                .bind(&href)
                .bind(&actions_json)
                .bind(priority)
                .bind(expires_at)
                .fetch_one(&self.pool)
                .await
                .map_err(internal)?;
                return Ok(stored_card(row));
            }
        }

        let row = sqlx::query_as::<_, HomeCard>(sqlx::AssertSqlSafe(format!(
            "INSERT INTO home_cards (
			workspace_id, user_id, source, source_id, source_label, source_slug,
			category, kind, title, subtitle, metric_value, metric_delta,
			items_json, sparkline_json, accent, href, actions_json, priority, expires_at
		) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19)
		RETURNING {HOME_CARD_COLS}"
        )))
        .bind(ws)
        .bind(user_id)
        .bind(&source)
        .bind(&source_id)
        .bind(&source_label)
        .bind(&source_slug)
        .bind(&category)
        .bind(&kind)
        .bind(&title)
        .bind(&subtitle)
        .bind(&metric_value)
        .bind(&metric_delta)
        .bind(&items_json)
        .bind(&spark_json)
        .bind(&accent)
        .bind(&href)
        .bind(&actions_json)
        .bind(priority)
        .bind(expires_at)
        .fetch_one(&self.pool)
        .await
        .map_err(internal)?;
        Ok(stored_card(row))
    }

    /// Permanently deletes a stored Home card so it no longer appears on /home.
    pub async fn dismiss_card(
        &self,
        ws: Uuid,
        user_id: Uuid,
        card_id: Uuid,
    ) -> Result<(), AppError> {
        let res = sqlx::query(
            "DELETE FROM home_cards
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
        )
        .bind(card_id)
        .bind(ws)
        .bind(user_id)
        .execute(&self.pool)
        .await
        .map_err(internal)?;
        if res.rows_affected() == 0 {
            return Err(AppError::not_found());
        }
        Ok(())
    }

    /// Active (non-dismissed, non-expired) stored Home cards merged with
    /// live-evaluated Custom App `manifest.home_feed` cards, filtered by lens.
    pub async fn list_cards(
        &self,
        ws: Uuid,
        user_id: Uuid,
        lens: &str,
    ) -> Result<(Vec<Card>, Vec<HomeAppSummary>), AppError> {
        let lens = normalize_lens(lens);
        let stored = self.list_stored_cards(ws, user_id).await?;

        let mut home_apps: Vec<HomeAppSummary> = Vec::new();
        // Keyed by slug; a later card for the same slug replaces the earlier one.
        let mut live: Vec<(String, Card)> = Vec::new();
        if let Some(custom_apps) = &self.custom_apps {
            let (app_cards, enabled_apps) = custom_apps.evaluate_home_feed(ws, user_id).await?;
            for app in enabled_apps {
                let (mut cat, mut accent) = ("general".to_string(), String::new());
                if let Some(hf) = &app.home_feed {
                    if !hf.category.is_empty() {
                        cat = hf.category.clone();
                    }
                    accent = hf.accent.clone();
                }
                home_apps.push(HomeAppSummary {
                    href: format!("/apps/{}", app.slug),
                    slug: app.slug,
                    name: app.name,
                    category: cat,
                    accent,
                });
            }
            for ac in app_cards {
                let card = live_card(ac);
                match live.iter_mut().find(|(s, _)| *s == card.source_slug) {
                    Some(slot) => slot.1 = card,
                    None => live.push((card.source_slug.clone(), card)),
                }
            }
        }

        let mut merged: Vec<Card> = Vec::with_capacity(stored.len() + live.len());
        merged.extend(
            stored
                .into_iter()
                .filter(|c| category_matches_lens(&c.category, lens)),
        );
        merged.extend(
            live.into_iter()
                .map(|(_, c)| c)
                .filter(|c| category_matches_lens(&c.category, lens)),
        );
        merged.sort_by(|a, b| {
            b.priority
                .cmp(&a.priority)
                .then_with(|| b.updated_at.cmp(&a.updated_at))
        });
        Ok((merged, home_apps))
    }

    /// Builds the full instant-paint `/api/v1/home/summary` payload from local
    /// Postgres. `now` is the person's local time.
    pub async fn summary<Z: TimeZone>(
        &self,
        ws: Uuid,
        user_id: Uuid,
        user_name: &str,
        lens: &str,
        now: DateTime<Z>,
    ) -> Result<Summary, AppError>
    where
        Z::Offset: std::fmt::Display,
    {
        let lens = normalize_lens(lens);
        let mut out = Summary {
            lens: lens.to_string(),
            generated_at: now.with_timezone(&Utc),
            greeting: Greeting::default(),
            focus: FocusSummary::default(),
            next_event: None,
            counts: Counts::default(),
            active_runs: vec![],
            pending_pushes: vec![],
            waiting_items: vec![],
            today_events: vec![],
            today_reminders: vec![],
            cards: vec![],
            recent_coding_chats: vec![],
            home_apps: vec![],
        };

        let (day_start, day_end) = day_bounds(&now)
            .ok_or_else(|| AppError::invalid("timezone", "cannot resolve local day"))?;
        let now_utc = now.with_timezone(&Utc);

        let chats_fut = self.load_chats(ws, user_id);
        let pushes_fut = async {
            sqlx::query(
                "SELECT p.id, p.chat_id, p.branch, p.title, p.draft, p.pr_number, p.pr_url, p.created_at, c.title AS chat_title
FROM push_requests p
JOIN chat_sessions c ON c.id = p.chat_id
WHERE p.workspace_id = $1 AND p.user_id = $2 AND p.state IN ('staging', 'pending', 'pushing')
ORDER BY p.created_at DESC, p.id DESC
LIMIT 100",
            )
            .bind(ws)
            .bind(user_id)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)
        };
        let inbox_fut = async {
            sqlx::query(LIST_INBOX_SQL)
                .bind(user_id)
                .bind(Option::<String>::None)
                .bind(Option::<Uuid>::None)
                .bind(ws)
                .fetch_all(&self.pool)
                .await
                .map_err(internal)
        };
        let reviews_fut = async {
            sqlx::query(
                "SELECT v.id, v.artifact_id, v.note, a.title AS page_title
FROM artifact_versions v
JOIN artifacts a ON a.id = v.artifact_id
WHERE a.workspace_id = $1
  AND a.type = 'note'
  AND a.audience <> 'agent'
  AND artifact_visible(a.audience, a.owner_user_id, $2::uuid)
  AND (v.state = 'suggested' OR (v.created_by_type = 'agent' AND v.review_state = 'pending'))
ORDER BY v.created_at DESC, v.id DESC
LIMIT 100",
            )
            .bind(ws)
            .bind(Some(user_id))
            .fetch_all(&self.pool)
            .await
            .map_err(internal)
        };
        let mail_fut = async {
            if let Some(mail) = &self.mail {
                mail.list_due_followups(ws, user_id, 20).await.map(Some)
            } else {
                Ok(None)
            }
        };
        let calendar_fut = async {
            if let Some(calendar) = &self.calendar {
                let (events, reminders, proposals, focus) = tokio::try_join!(
                    calendar.list_events(ws, user_id, day_start, day_end, 30),
                    calendar.list_open_reminders(ws, user_id, 50),
                    calendar.list_proposals(ws, user_id, "pending", 20),
                    calendar.get_focus_state(ws, user_id),
                )?;
                Ok(Some((events, reminders, proposals, focus)))
            } else {
                Ok(None)
            }
        };
        let cards_fut = self.list_cards(ws, user_id, lens);

        let (
            (active_runs, recent_chats),
            pushes,
            inbox_rows,
            reviews,
            mail_followups,
            calendar_data,
            (cards, home_apps),
        ) = tokio::try_join!(
            chats_fut,
            pushes_fut,
            inbox_fut,
            reviews_fut,
            mail_fut,
            calendar_fut,
            cards_fut,
        )?;

        // 1. Active runs + recent coding chats
        out.counts.active_runs = active_runs.len() as i32;
        if lens != LENS_PERSONAL {
            out.active_runs = active_runs;
            out.recent_coding_chats = recent_chats;
        }

        // 2. Pending PR push requests
        out.counts.pending_pushes = pushes.len() as i32;
        if lens != LENS_PERSONAL {
            for row in &pushes {
                let p = PendingPush {
                    id: row.try_get("id").map_err(internal)?,
                    chat_id: row.try_get("chat_id").map_err(internal)?,
                    chat_title: row.try_get("chat_title").map_err(internal)?,
                    title: row.try_get("title").map_err(internal)?,
                    branch: row.try_get("branch").map_err(internal)?,
                    draft: row.try_get("draft").map_err(internal)?,
                    pr_number: row.try_get("pr_number").map_err(internal)?,
                    pr_url: row.try_get("pr_url").map_err(internal)?,
                    created_at: row.try_get("created_at").map_err(internal)?,
                };
                out.waiting_items.push(WaitingItem {
                    id: format!("push:{}", p.id),
                    kind: "push_request".into(),
                    category: "engineering".into(),
                    title: format!("Approve push: {}", p.title),
                    subtitle: format!("Branch {} · {}", p.branch, p.chat_title),
                    tone: "warning".into(),
                    href: format!("/chat/{}", p.chat_id),
                    action_label: "Review".into(),
                    action_kind: "open".into(),
                    target_id: p.id.to_string(),
                });
                out.pending_pushes.push(p);
            }
        }

        // 3. Open Inbox items (approvals, failures, coordinator pauses, mentions)
        for row in &inbox_rows {
            let resolved: bool = row.try_get("resolved").map_err(internal)?;
            let read: bool = row.try_get("read").map_err(internal)?;
            if resolved || read {
                continue;
            }
            let row_kind: String = row.try_get("kind").map_err(internal)?;
            let id: String = row.try_get("id").map_err(internal)?;
            let cat = classify_inbox_category(&row_kind);
            if is_approval_kind(&row_kind) {
                out.counts.approvals += 1;
            }
            if !category_matches_lens(cat, lens) {
                continue;
            }
            let mut href: String = row.try_get::<String, _>("href").map_err(internal)?;
            href = href.trim().to_string();
            if href.is_empty() {
                href = "/mission".to_string();
            }
            out.waiting_items.push(WaitingItem {
                id: format!("inbox:{id}"),
                kind: "inbox".into(),
                category: cat.into(),
                title: row.try_get("title").map_err(internal)?,
                subtitle: row.try_get("summary").map_err(internal)?,
                tone: inbox_tone(&row_kind).into(),
                href,
                action_label: "Open".into(),
                action_kind: "open".into(),
                target_id: id,
            });
        }
        out.counts.approvals += pushes.len() as i32;

        // 4. Pending Knowledge reviews
        out.counts.knowledge_reviews = reviews.len() as i32;
        for rv in &reviews {
            if !category_matches_lens("general", lens) {
                continue;
            }
            let id: Uuid = rv.try_get("id").map_err(internal)?;
            let artifact_id: Uuid = rv.try_get("artifact_id").map_err(internal)?;
            let page_title: String = rv.try_get("page_title").map_err(internal)?;
            let note: String = rv.try_get("note").map_err(internal)?;
            let title = match page_title.trim() {
                "" => "Knowledge review".to_string(),
                t => t.to_string(),
            };
            let sub = match note.trim() {
                "" => "Pending Knowledge review".to_string(),
                n => n.to_string(),
            };
            out.waiting_items.push(WaitingItem {
                id: format!("review:{id}"),
                kind: "knowledge_review".into(),
                category: "general".into(),
                title,
                subtitle: sub,
                tone: "accent".into(),
                href: format!("/knowledge/{artifact_id}"),
                action_label: "Review".into(),
                action_kind: "open".into(),
                target_id: id.to_string(),
            });
        }

        // 5. Due Mail follow-ups
        if let Some(followups) = mail_followups {
            out.counts.mail_followups = followups.len() as i32;
            if lens != LENS_ENGINEERING {
                for fu in followups {
                    let subj = match fu.subject.trim() {
                        "" => "Mail follow-up due".to_string(),
                        s => s.to_string(),
                    };
                    out.waiting_items.push(WaitingItem {
                        id: format!("mail:{}", fu.id),
                        kind: "mail_followup".into(),
                        category: "personal".into(),
                        title: subj,
                        subtitle: "Mail Butler follow-up due".into(),
                        tone: "info".into(),
                        href: "/mail".into(),
                        action_label: "Reply".into(),
                        action_kind: "open".into(),
                        target_id: fu.id.to_string(),
                    });
                }
            }
        }

        // 6. Calendar: Today's events, Reminders, Proposals, and Focus state
        if let Some((events, reminders, proposals, focus)) = calendar_data {
            apply_calendar_section(
                events, reminders, proposals, focus, day_start, day_end, now_utc, lens, &mut out,
            );
        }

        // Cap waiting items for glanceable Home (full list lives in Mission Control)
        out.counts.total_waiting = out.waiting_items.len() as i32;
        out.waiting_items.truncate(8);

        // 7. Native cards (stored persona/custom_app cards + live-evaluated Custom App home_feed)
        out.cards = cards;
        out.home_apps = home_apps;

        // 8. Instant deterministic editorial greeting
        out.greeting = build_greeting(user_name, now, lens, out.next_event.as_ref(), &out.counts);
        Ok(out)
    }

    async fn list_stored_cards(&self, ws: Uuid, user_id: Uuid) -> Result<Vec<Card>, AppError> {
        let rows = sqlx::query_as::<_, HomeCard>(sqlx::AssertSqlSafe(format!(
            "SELECT {HOME_CARD_COLS}
		FROM home_cards
		WHERE workspace_id = $1 AND user_id = $2
		  AND dismissed_at IS NULL
		  AND (expires_at IS NULL OR expires_at > now())
		ORDER BY priority DESC, updated_at DESC
		LIMIT 40"
        )))
        .bind(ws)
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;
        Ok(rows.into_iter().map(stored_card).collect())
    }

    async fn load_chats(
        &self,
        ws: Uuid,
        user_id: Uuid,
    ) -> Result<(Vec<ActiveRun>, Vec<RecentChat>), AppError> {
        let rows = sqlx::query(
            "SELECT c.id, c.title, COALESCE(c.repo_url, '') AS repo_url, COALESCE(c.harness, '') AS harness,
		       c.state,
		       COALESCE(p.name, '') AS persona_name, COALESCE(c.last_message_at, c.updated_at) AS updated_at,
		       COALESCE(c.work_branches, ARRAY[]::text[]) AS branches
		FROM chat_sessions c
		LEFT JOIN personas p ON p.id = c.persona_id
		WHERE c.workspace_id = $1 AND c.created_by = $2
		  AND NOT c.archived AND NOT c.hidden
		  AND (c.state = 'running' OR COALESCE(c.repo_url, '') <> '' OR c.current_run_id IS NOT NULL)
		ORDER BY (c.state = 'running') DESC, COALESCE(c.last_message_at, c.updated_at) DESC
		LIMIT 12",
        )
        .bind(ws)
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;

        let mut active = Vec::new();
        let mut recent: Vec<RecentChat> = Vec::new();
        for row in &rows {
            let chat_id: Uuid = row.try_get("id").map_err(internal)?;
            let mut title: String = row.try_get("title").map_err(internal)?;
            let repo_url: String = row.try_get("repo_url").map_err(internal)?;
            let harness: String = row.try_get("harness").map_err(internal)?;
            let state: String = row.try_get("state").map_err(internal)?;
            let persona_name: String = row.try_get("persona_name").map_err(internal)?;
            let updated_at: DateTime<Utc> = row.try_get("updated_at").map_err(internal)?;
            let branches: Vec<String> = row.try_get("branches").map_err(internal)?;
            let branch = first_work_branch(&branches);
            if title.is_empty() {
                title = "Untitled chat".to_string();
            }
            if state == "running" {
                active.push(ActiveRun {
                    chat_id,
                    title: title.clone(),
                    branch: branch.clone(),
                    repo_url: repo_url.clone(),
                    persona_name: persona_name.clone(),
                    harness,
                    state,
                    updated_at,
                });
            }
            if recent.len() < 6 {
                recent.push(RecentChat {
                    chat_id,
                    title,
                    persona_name,
                    repo_label: short_repo_label(&repo_url, &branch),
                    updated_at,
                });
            }
        }
        Ok((active, recent))
    }
}

fn stored_card(c: HomeCard) -> Card {
    Card {
        id: c.id.to_string(),
        source: c.source,
        source_id: c.source_id,
        source_label: c.source_label,
        source_slug: c.source_slug,
        category: c.category,
        kind: c.kind,
        title: c.title,
        subtitle: c.subtitle,
        metric_value: c.metric_value,
        metric_delta: c.metric_delta,
        items: serde_json::from_value(c.items_json).unwrap_or_default(),
        sparkline: serde_json::from_value(c.sparkline_json).unwrap_or_default(),
        accent: c.accent,
        href: c.href,
        actions: serde_json::from_value(c.actions_json).unwrap_or_default(),
        priority: c.priority,
        dismissible: true,
        expires_at: c.expires_at,
        created_at: c.created_at,
        updated_at: c.updated_at,
    }
}

fn live_card(ac: HomeFeedCard) -> Card {
    Card {
        id: ac.id,
        source: "custom_app".into(),
        source_id: ac.app_id.to_string(),
        source_label: ac.app_name,
        source_slug: ac.slug,
        category: ac.category,
        kind: ac.kind,
        title: ac.title,
        subtitle: ac.subtitle,
        metric_value: ac.metric_value,
        metric_delta: ac.metric_delta,
        items: ac
            .items
            .into_iter()
            .map(|it| CardItem {
                label: it.label,
                detail: it.detail,
                done: it.done,
                tone: it.tone,
                href: it.href,
            })
            .collect(),
        sparkline: ac.sparkline,
        accent: ac.accent,
        href: ac.href,
        actions: ac
            .actions
            .into_iter()
            .map(|a| CardAction {
                label: a.label,
                href: a.href,
                kind: a.kind,
            })
            .collect(),
        priority: ac.priority,
        dismissible: false,
        expires_at: None,
        created_at: ac.updated_at,
        updated_at: ac.updated_at,
    }
}

/// Decides whether a card/item category belongs in the given lens.
pub fn category_matches_lens(category: &str, lens: &str) -> bool {
    let lens = normalize_lens(lens);
    if lens == LENS_ALL {
        return true;
    }
    let category = category.trim().to_lowercase();
    category.is_empty() || category == "general" || category == lens
}

/// Crafts the calm 2-line editorial headline deterministically from local
/// Postgres state (zero LLM latency on Home paint).
#[allow(clippy::too_many_arguments)]
fn apply_calendar_section(
    events: Vec<CalendarEvent>,
    reminders: Vec<CalendarReminder>,
    proposals: Vec<CalendarProposal>,
    focus: CalendarFocusState,
    day_start: DateTime<Utc>,
    day_end: DateTime<Utc>,
    now_utc: DateTime<Utc>,
    lens: &str,
    out: &mut Summary,
) {
    let next_idx = events
        .iter()
        .position(|ev| !ev.all_day && ev.end_at > now_utc);
    for (i, ev) in events.into_iter().enumerate() {
        let es = EventSummary {
            id: ev.id,
            title: ev.title,
            start_at: ev.start_at,
            end_at: ev.end_at,
            all_day: ev.all_day,
            location: ev.location,
            calendar_name: ev.calendar_name,
            calendar_color: ev.calendar_color,
            is_next: Some(i) == next_idx,
        };
        if es.is_next {
            out.next_event = Some(es.clone());
        }
        out.today_events.push(es);
    }

    for rem in reminders {
        let overdue = rem.due_at.is_some_and(|d| d < day_start);
        let due_today = rem.due_at.is_some_and(|d| d >= day_start && d < day_end);
        if overdue {
            out.counts.overdue_reminders += 1;
        }
        if due_today {
            out.counts.today_reminders += 1;
        }
        if overdue || due_today || rem.due_at.is_none() {
            out.today_reminders.push(ReminderSummary {
                id: rem.id,
                title: rem.title.clone(),
                due_at: rem.due_at,
                overdue,
                list_name: rem.list_name.clone(),
                priority: rem.priority,
            });
        }
        if (overdue || due_today) && lens != LENS_ENGINEERING {
            let (mut sub, tone) = if overdue {
                ("Reminder · Overdue".to_string(), "danger")
            } else {
                ("Reminder · Due today".to_string(), "warning")
            };
            if !rem.list_name.is_empty() {
                sub.push_str(" · ");
                sub.push_str(&rem.list_name);
            }
            out.waiting_items.push(WaitingItem {
                id: format!("reminder:{}", rem.id),
                kind: "reminder".into(),
                category: "personal".into(),
                title: rem.title,
                subtitle: sub,
                tone: tone.into(),
                href: "/calendar".into(),
                action_label: "Done".into(),
                action_kind: "complete_reminder".into(),
                target_id: rem.id.to_string(),
            });
        }
    }

    out.counts.calendar_proposals = proposals.len() as i32;
    if lens != LENS_ENGINEERING {
        for prop in &proposals {
            out.waiting_items.push(WaitingItem {
                id: format!("calprop:{}", prop.id),
                kind: "calendar_proposal".into(),
                category: "personal".into(),
                title: proposal_title(prop),
                subtitle: "Calendar proposal".into(),
                tone: "info".into(),
                href: "/calendar".into(),
                action_label: "Review".into(),
                action_kind: "open".into(),
                target_id: prop.id.to_string(),
            });
        }
    }

    out.focus = FocusSummary {
        active: focus.active,
        name: focus.mode,
    };
}

// Resolve both midnights independently. Some local days are 23 or 25 hours,
// and a clock jump at midnight can make the first local minute nonexistent.
pub(super) fn day_bounds<Z: TimeZone>(now: &DateTime<Z>) -> Option<(DateTime<Utc>, DateTime<Utc>)> {
    let zone = now.timezone();
    let start = |date: chrono::NaiveDate| {
        let midnight = date.and_time(chrono::NaiveTime::MIN);
        (0..=1440).find_map(|minute| {
            let time = midnight.checked_add_signed(Duration::minutes(minute))?;
            zone.from_local_datetime(&time)
                .earliest()
                .map(|t| t.to_utc())
        })
    };
    let today = now.date_naive();
    Some((start(today)?, start(today.succ_opt()?)?))
}

pub fn build_greeting<Z: TimeZone>(
    user_name: &str,
    now: DateTime<Z>,
    lens: &str,
    next_event: Option<&EventSummary>,
    counts: &Counts,
) -> Greeting
where
    Z::Offset: std::fmt::Display,
{
    let first_name = first_word(user_name);
    let mut salutation = match now.hour() {
        12..=16 => "Good afternoon",
        17..=23 | 0..=3 => "Good evening",
        _ => "Good morning",
    }
    .to_string();
    if !first_name.is_empty() {
        salutation.push_str(", ");
        salutation.push_str(&first_name);
    }

    let mut date_kicker = now
        .format("%A, %-d %B  ·  %H:%M")
        .to_string()
        .to_uppercase();
    match lens {
        LENS_PERSONAL => date_kicker.push_str("  ·  PERSONAL"),
        LENS_ENGINEERING => date_kicker.push_str("  ·  SHIP MODE"),
        _ => {}
    }
    let start_hm = |ev: &EventSummary| {
        ev.start_at
            .with_timezone(&now.timezone())
            .format("%H:%M")
            .to_string()
    };

    match lens {
        LENS_ENGINEERING => {
            let mut headline = "Ready to ship".to_string();
            if !first_name.is_empty() {
                headline.push_str(", ");
                headline.push_str(&first_name);
            }
            headline.push('.');
            if counts.active_runs > 0 {
                headline.push_str(&format!(
                    " {} active,",
                    pluralize(counts.active_runs, "run", "runs")
                ));
            } else {
                headline.push_str(" Queue is clear,");
            }
            let mut parts: Vec<String> = Vec::new();
            let mut tone = "neutral";
            if counts.pending_pushes > 0 {
                parts.push(format!(
                    "{} awaiting push",
                    pluralize(counts.pending_pushes, "PR", "PRs")
                ));
                tone = "warning";
            }
            if counts.approvals > counts.pending_pushes {
                parts.push(format!(
                    "{} waiting",
                    pluralize(
                        counts.approvals - counts.pending_pushes,
                        "approval",
                        "approvals"
                    )
                ));
            }
            let tail = if parts.is_empty() {
                "all clear for your next branch.".to_string()
            } else {
                format!("{}.", parts.join(", and "))
            };
            Greeting {
                date_kicker,
                headline,
                tail,
                tail_tone: tone.into(),
            }
        }
        LENS_PERSONAL => {
            let mut headline = format!("{salutation}.");
            let rem = counts.overdue_reminders + counts.today_reminders;
            if let Some(ev) = next_event {
                headline.push_str(&format!(" {} at {}", ev.title, start_hm(ev)));
                let mut tail = "is next".to_string();
                if rem > 0 {
                    tail.push_str(&format!(
                        ", with {} due.",
                        pluralize(rem, "reminder", "reminders")
                    ));
                } else {
                    tail.push_str(", and the rest is clear.");
                }
                return Greeting {
                    date_kicker,
                    headline,
                    tail,
                    tail_tone: "neutral".into(),
                };
            }
            let tail = if rem > 0 {
                format!("{} due today.", pluralize(rem, "reminder", "reminders"))
            } else {
                "nothing urgent waiting on you.".to_string()
            };
            Greeting {
                date_kicker,
                headline: format!("{headline} Clear schedule ahead,"),
                tail,
                tail_tone: "neutral".into(),
            }
        }
        _ => {
            // All (activity-adaptive)
            let mut headline = format!("{salutation}.");
            if let Some(ev) = next_event {
                headline.push_str(&format!(" {} at {}", ev.title, start_hm(ev)));
            }
            let mut tail_parts: Vec<String> = Vec::new();
            let mut tone = "neutral";
            if next_event.is_some() {
                tail_parts.push("is next".into());
            }
            if counts.active_runs > 0 {
                tail_parts.push(format!(
                    "{} active",
                    pluralize(counts.active_runs, "run is", "runs are")
                ));
                tone = "accent";
            }
            if counts.total_waiting > 0 {
                tail_parts.push(format!(
                    "{} need you",
                    pluralize(counts.total_waiting, "item", "items")
                ));
                if counts.pending_pushes > 0 || counts.overdue_reminders > 0 {
                    tone = "warning";
                }
            }
            let tail = match tail_parts.len() {
                0 => "Everything looks calm today.".to_string(),
                1 => format!("{}.", tail_parts[0]),
                2 => format!("{}, and {}.", tail_parts[0], tail_parts[1]),
                n => format!(
                    "{}, and {}.",
                    tail_parts[..n - 1].join(", "),
                    tail_parts[n - 1]
                ),
            };
            Greeting {
                date_kicker,
                headline,
                tail,
                tail_tone: tone.into(),
            }
        }
    }
}

fn proposal_title(p: &CalendarProposal) -> String {
    if !p.payload.is_empty()
        && let Ok(v) = serde_json::from_slice::<serde_json::Value>(&p.payload)
        && let Some(t) = v.get("title").and_then(|t| t.as_str())
        && !t.trim().is_empty()
    {
        return t.trim().to_string();
    }
    if !p.reason.trim().is_empty() {
        return p.reason.trim().to_string();
    }
    "Calendar proposal".to_string()
}

fn first_work_branch(branches: &[String]) -> String {
    branches
        .iter()
        .map(|b| b.trim())
        .find(|b| !b.is_empty())
        .unwrap_or("")
        .to_string()
}

fn short_repo_label(repo_url: &str, branch: &str) -> String {
    if !branch.is_empty() {
        return branch.to_string();
    }
    let s = repo_url.trim();
    let s = s.strip_suffix(".git").unwrap_or(s);
    match s.rfind('/') {
        Some(idx) if idx + 1 < s.len() => s[idx + 1..].to_string(),
        _ => String::new(),
    }
}

fn first_word(name: &str) -> String {
    let fields: Vec<&str> = name.split_whitespace().collect();
    let Some(first) = fields.first() else {
        return String::new();
    };
    if first.eq_ignore_ascii_case("Local")
        && fields.len() == 2
        && fields[1].eq_ignore_ascii_case("user")
    {
        return String::new();
    }
    (*first).to_string()
}

fn pluralize(n: i32, singular: &str, plural: &str) -> String {
    if n == 1 {
        format!("{n} {singular}")
    } else {
        format!("{n} {plural}")
    }
}

fn classify_inbox_category(kind: &str) -> &'static str {
    let k = kind.trim().to_lowercase();
    let has = |s: &str| k.contains(s);
    if has("push")
        || has("pr")
        || has("run")
        || has("tool")
        || has("vm")
        || has("coordinator")
        || has("gate")
        || has("ticket")
        || has("workflow")
    {
        "engineering"
    } else if has("mail") || has("calendar") || has("reminder") {
        "personal"
    } else {
        "general"
    }
}

fn is_approval_kind(kind: &str) -> bool {
    let k = kind.trim().to_lowercase();
    k.contains("approval") || k.contains("push") || k.contains("proposal") || k.contains("review")
}

fn inbox_tone(kind: &str) -> &'static str {
    let k = kind.trim().to_lowercase();
    if k.contains("fail") || k.contains("error") || k.contains("block") {
        "danger"
    } else if k.contains("approval") || k.contains("push") || k.contains("pause") {
        "warning"
    } else {
        "accent"
    }
}
