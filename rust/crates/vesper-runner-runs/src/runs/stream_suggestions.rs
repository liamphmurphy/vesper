//! Grounded background-task suggestions for a Persona Stream.
//!
//! Suggestions are derived purely from the persona's capabilities and the
//! person's connected workspace sources (Mail, Calendar, Reminders, GitHub
//! repositories, Spaces, Connectors, Knowledge) and deduplicated against
//! already-active background tasks so personas offer concrete, transparent
//! watches rather than generic filler.

use serde::Serialize;
use uuid::Uuid;
use vesper_core::error::AppError;

use crate::personas::store::{Persona, get_persona};
use crate::repositories::store::list_repository_sources;
use crate::runs::Service;
use crate::store::{chat_spaces, goal_wakes as qw};

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PersonaStreamPersonaSummary {
    pub id: Uuid,
    pub name: String,
    pub tone: String,
    pub can_code: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PersonaTaskSuggestion {
    pub id: String,
    pub title: String,
    pub description: String,
    pub why: String,
    pub trigger: String,
    pub permissions: String,
    pub budget_cap: String,
    pub prompt: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PersonaStreamSuggestionsResponse {
    pub persona: PersonaStreamPersonaSummary,
    pub connected_sources: Vec<String>,
    pub tasks_enabled: bool,
    pub suggestions: Vec<PersonaTaskSuggestion>,
}

/// Workspace and persona facts used to synthesize grounded task ideas.
#[derive(Debug, Clone, Default)]
pub struct StreamSuggestionContext {
    pub persona_name: String,
    pub can_code: bool,
    pub has_mail: bool,
    pub has_calendar: bool,
    pub has_reminders: bool,
    pub repos: Vec<String>,
    pub spaces: Vec<String>,
    pub connectors: Vec<String>,
    pub active_task_titles: Vec<String>,
}

fn short_repo_name(raw: &str) -> String {
    raw.trim()
        .trim_end_matches('/')
        .trim_end_matches(".git")
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(raw.trim())
        .to_owned()
}

fn overlaps_existing(existing_lower: &[String], keywords: &[&str]) -> bool {
    existing_lower
        .iter()
        .any(|title| keywords.iter().all(|kw| title.contains(kw)))
}

/// Builds the list of connected sources and up to 4 grounded, non-duplicate
/// background task suggestions for a Persona Stream.
pub fn build_stream_suggestions(
    ctx: &StreamSuggestionContext,
) -> (Vec<String>, Vec<PersonaTaskSuggestion>) {
    let mut sources = Vec::new();
    if ctx.has_mail {
        sources.push("Mail".to_owned());
    }
    if ctx.has_calendar {
        sources.push("Calendar".to_owned());
    }
    if ctx.has_reminders {
        sources.push("Reminders".to_owned());
    }
    if !ctx.repos.is_empty() {
        let primary = short_repo_name(&ctx.repos[0]);
        if ctx.repos.len() == 1 {
            sources.push(format!("GitHub ({primary})"));
        } else {
            sources.push(format!("GitHub ({primary} +{})", ctx.repos.len() - 1));
        }
    }
    for space in ctx.spaces.iter().take(2) {
        let trimmed = space.trim();
        if !trimmed.is_empty() {
            sources.push(format!("Space: {trimmed}"));
        }
    }
    for conn in ctx.connectors.iter().take(2) {
        let trimmed = conn.trim();
        if !trimmed.is_empty() {
            sources.push(trimmed.to_owned());
        }
    }
    sources.push("Knowledge".to_owned());

    let existing_lower: Vec<String> = ctx
        .active_task_titles
        .iter()
        .map(|t| t.to_lowercase())
        .collect();

    let mut out = Vec::new();
    let push_if_new =
        |out: &mut Vec<PersonaTaskSuggestion>, keywords: &[&str], item: PersonaTaskSuggestion| {
            if out.len() < 4 && !overlaps_existing(&existing_lower, keywords) {
                out.push(item);
            }
        };

    // Engineering / repository watches first for coding personas (or when repos are attached).
    if ctx.can_code && !ctx.repos.is_empty() {
        let primary = short_repo_name(&ctx.repos[0]);
        push_if_new(
            &mut out,
            &["pr", "ci"],
            PersonaTaskSuggestion {
                id: "github-pr-watch".into(),
                title: format!("Watch open PRs on {primary}"),
                description:
                    "Ping this stream only when a check fails or a review comment needs your reply."
                        .into(),
                why: format!("Connected: GitHub · {primary}"),
                trigger: "Trigger: pr_event".into(),
                permissions: "Read-only".into(),
                budget_cap: "$1.50 / wk".into(),
                prompt: format!(
                    "Set up a background task to watch my open pull requests on {primary} for failing CI checks or new review comments, staying quiet unless something needs my attention."
                ),
            },
        );
        push_if_new(
            &mut out,
            &["main", "health"],
            PersonaTaskSuggestion {
                id: "repo-main-health".into(),
                title: format!("Morning {primary} main-branch health check"),
                description:
                    "Check overnight CI runs at 9:00 AM; stay quiet if green, summarize the first failing commit if red."
                        .into(),
                why: format!("Connected: GitHub · {primary}"),
                trigger: "Weekdays · 9:00 AM".into(),
                permissions: "Read-only".into(),
                budget_cap: "$0.80 / wk".into(),
                prompt: format!(
                    "Set up a weekday 9:00 AM background check on {primary}'s main branch CI status. Stay quiet when green, and notify me with the first failing commit if red."
                ),
            },
        );
    }

    // Calendar & Reminders daily briefing.
    if ctx.has_calendar || ctx.has_reminders {
        let why = match (ctx.has_calendar, ctx.has_reminders) {
            (true, true) => "Connected: Calendar & Reminders",
            (true, false) => "Connected: Calendar",
            (false, true) => "Connected: Reminders",
            (false, false) => "Built-in",
        };
        push_if_new(
            &mut out,
            &["daily", "brief"],
            PersonaTaskSuggestion {
                id: "daily-stream-briefing".into(),
                title: "8:00 AM daily stream briefing".into(),
                description:
                    "One compact morning update with today's schedule, focus blocks, and due reminders."
                        .into(),
                why: why.into(),
                trigger: "Weekdays · 8:00 AM".into(),
                permissions: "Read-only".into(),
                budget_cap: "$0.60 / wk".into(),
                prompt: "Set up a weekday 8:00 AM background task that posts a concise daily briefing of my calendar events, open focus blocks, and due reminders into this stream."
                    .into(),
            },
        );
    }

    // Mail watches.
    if ctx.has_mail {
        push_if_new(
            &mut out,
            &["unanswered", "mail"],
            PersonaTaskSuggestion {
                id: "mail-unanswered-followup".into(),
                title: "Nudge on unanswered threads after 48h".into(),
                description:
                    "Watch important sent threads and surface a suggested follow-up when nobody replies within two business days."
                        .into(),
                why: "Connected: Mail".into(),
                trigger: "Weekdays · 10:00 AM".into(),
                permissions: "Read-only (draft on approval)".into(),
                budget_cap: "$1.00 / wk".into(),
                prompt: "Set up a background task to check my mail once each weekday morning for important threads waiting over 48 hours for a reply, and notify me here with a suggested follow-up."
                    .into(),
            },
        );
        push_if_new(
            &mut out,
            &["travel", "delivery"],
            PersonaTaskSuggestion {
                id: "mail-urgent-logistics".into(),
                title: "Watch travel & delivery disruptions".into(),
                description:
                    "Catch flight changes, appointment updates, or shipping delays in Mail and stay quiet otherwise."
                        .into(),
                why: "Connected: Mail".into(),
                trigger: "Trigger: mail_matched".into(),
                permissions: "Read-only".into(),
                budget_cap: "$1.00 / wk".into(),
                prompt: "Set up a read-only background task watching my inbox for flight changes, appointment reschedules, or delivery delays, notifying me here only when action is needed."
                    .into(),
            },
        );
    }

    // Space watch when spaces exist and room remains.
    if let Some(space) = ctx
        .spaces
        .first()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        push_if_new(
            &mut out,
            &["space", "digest"],
            PersonaTaskSuggestion {
                id: "space-weekly-pulse".into(),
                title: format!("Weekly pulse on Space: {space}"),
                description:
                    "Summarize open tasks, recent decisions, and loose ends every Friday afternoon."
                        .into(),
                why: format!("Connected: Space · {space}"),
                trigger: "Fridays · 4:00 PM".into(),
                permissions: "Read-only".into(),
                budget_cap: "$0.60 / wk".into(),
                prompt: format!(
                    "Set up a Friday 4:00 PM background task summarizing open tasks, recent progress, and loose ends in Space \"{space}\"."
                ),
            },
        );
    }

    // Universal Knowledge / Week-ahead fallback so even a fresh workspace gets grounded ideas.
    push_if_new(
        &mut out,
        &["week", "prep"],
        PersonaTaskSuggestion {
            id: "knowledge-week-ahead".into(),
            title: "Sunday evening week-ahead prep".into(),
            description:
                "Review recent Knowledge notes and open commitments into a short 5-bullet checklist for Monday."
                    .into(),
            why: "Built-in: Knowledge".into(),
            trigger: "Sundays · 6:00 PM".into(),
            permissions: "Read-only".into(),
            budget_cap: "$0.50 / wk".into(),
            prompt: "Set up a Sunday 6:00 PM background task that reviews my recent Knowledge notes and open tasks, posting a concise 5-bullet week-ahead checklist into this stream."
                .into(),
        },
    );

    if ctx.can_code {
        push_if_new(
            &mut out,
            &["stale", "pr"],
            PersonaTaskSuggestion {
                id: "coding-stale-branches".into(),
                title: "Flag stale drafts and forgotten branches".into(),
                description:
                    "Weekly Friday check for unfinished work or PRs sitting untouched for more than 5 days."
                        .into(),
                why: "Persona: Engineering".into(),
                trigger: "Fridays · 3:30 PM".into(),
                permissions: "Read-only".into(),
                budget_cap: "$0.50 / wk".into(),
                prompt: "Set up a Friday afternoon read-only background task to flag any draft PRs or open branches that have been untouched for more than 5 days."
                    .into(),
            },
        );
    } else {
        push_if_new(
            &mut out,
            &["knowledge", "review"],
            PersonaTaskSuggestion {
                id: "knowledge-inbox-tidy".into(),
                title: "Weekly Knowledge inbox review".into(),
                description:
                    "Surface unfiled captures and stale drafts in Knowledge once a week so nothing gets buried."
                        .into(),
                why: "Built-in: Knowledge".into(),
                trigger: "Saturdays · 10:00 AM".into(),
                permissions: "Read-only".into(),
                budget_cap: "$0.40 / wk".into(),
                prompt: "Set up a weekly Saturday morning read-only background task that checks my Knowledge inbox for unfiled captures and drafts needing review."
                    .into(),
            },
        );
    }

    (sources, out)
}

fn summarize_persona(p: &Persona) -> PersonaStreamPersonaSummary {
    PersonaStreamPersonaSummary {
        id: p.id,
        name: p.name.clone(),
        tone: p.tone.clone(),
        can_code: p.can_code,
    }
}

impl Service {
    /// Returns connected workspace sources and grounded background-task
    /// suggestions tailored to `persona_id`'s Persona Stream.
    pub async fn persona_stream_suggestions(
        &self,
        workspace_id: Uuid,
        user_id: Uuid,
        persona_id: Uuid,
    ) -> Result<PersonaStreamSuggestionsResponse, AppError> {
        let persona = get_persona(&self.pool, persona_id, workspace_id, user_id)
            .await
            .map_err(AppError::internal)?
            .ok_or(AppError::NotFound)?;

        let (tasks_enabled, _, _) = qw::wisp_settings(&self.pool, workspace_id, user_id)
            .await
            .map_err(AppError::internal)?;

        let has_mail: bool = sqlx::query_scalar(
            "SELECT EXISTS (
               SELECT 1 FROM mail_accounts
               WHERE workspace_id = $1 AND user_id = $2 AND enabled = true
             )",
        )
        .bind(workspace_id)
        .bind(user_id)
        .fetch_one(&self.pool)
        .await
        .map_err(AppError::internal)?;

        let has_calendar: bool = sqlx::query_scalar(
            "SELECT EXISTS (
               SELECT 1 FROM calendar_events
               WHERE workspace_id = $1 AND user_id = $2
             )",
        )
        .bind(workspace_id)
        .bind(user_id)
        .fetch_one(&self.pool)
        .await
        .map_err(AppError::internal)?;

        let has_reminders: bool = sqlx::query_scalar(
            "SELECT EXISTS (
               SELECT 1 FROM reminders
               WHERE workspace_id = $1 AND user_id = $2
             )",
        )
        .bind(workspace_id)
        .bind(user_id)
        .fetch_one(&self.pool)
        .await
        .map_err(AppError::internal)?;

        let connectors: Vec<String> = sqlx::query_scalar(
            "SELECT name FROM connectors
             WHERE workspace_id = $1 AND user_id = $2 AND status = 'connected'
             ORDER BY lower(name)
             LIMIT 4",
        )
        .bind(workspace_id)
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(AppError::internal)?;

        let mut repos: Vec<String> = persona.repos.clone();
        if repos.is_empty() {
            let repo_sources = list_repository_sources(&self.pool, workspace_id, user_id)
                .await
                .map_err(AppError::internal)?;
            repos.extend(repo_sources.into_iter().map(|r| r.name));
        }

        let spaces: Vec<String> = chat_spaces::list_chat_spaces(&self.pool, workspace_id, user_id)
            .await
            .map_err(AppError::internal)?
            .into_iter()
            .map(|s| s.name)
            .collect();

        let active_tasks =
            qw::list_standing_goal_runs(&self.pool, workspace_id, user_id, false, 100)
                .await
                .map_err(AppError::internal)?;
        let active_task_titles: Vec<String> = active_tasks
            .into_iter()
            .filter(|g| g.worker_persona_id == Some(persona.id))
            .map(|g| g.title)
            .collect();

        let ctx = StreamSuggestionContext {
            persona_name: persona.name.clone(),
            can_code: persona.can_code,
            has_mail,
            has_calendar,
            has_reminders,
            repos,
            spaces,
            connectors,
            active_task_titles,
        };
        let (connected_sources, suggestions) = build_stream_suggestions(&ctx);
        Ok(PersonaStreamSuggestionsResponse {
            persona: summarize_persona(&persona),
            connected_sources,
            tasks_enabled,
            suggestions,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coding_persona_with_repos_prioritizes_pr_and_main_health() {
        let ctx = StreamSuggestionContext {
            persona_name: "Judy".into(),
            can_code: true,
            repos: vec!["https://github.com/liamphmurphy/vesper.git".into()],
            spaces: vec!["Vesper".into()],
            ..Default::default()
        };
        let (sources, ideas) = build_stream_suggestions(&ctx);
        assert!(sources.iter().any(|s| s == "GitHub (vesper)"));
        assert!(sources.iter().any(|s| s == "Space: Vesper"));
        assert_eq!(ideas[0].id, "github-pr-watch");
        assert!(ideas[0].title.contains("vesper"));
        assert_eq!(ideas[1].id, "repo-main-health");
        assert!(ideas.len() <= 4);
    }

    #[test]
    fn personal_persona_grounds_ideas_in_mail_and_calendar_and_deduplicates() {
        let ctx = StreamSuggestionContext {
            persona_name: "Iris".into(),
            can_code: false,
            has_mail: true,
            has_calendar: true,
            has_reminders: true,
            active_task_titles: vec!["My daily brief at 8am".into()],
            ..Default::default()
        };
        let (sources, ideas) = build_stream_suggestions(&ctx);
        assert!(sources.contains(&"Mail".to_owned()));
        assert!(sources.contains(&"Calendar".to_owned()));
        assert!(sources.contains(&"Reminders".to_owned()));
        assert!(
            !ideas.iter().any(|i| i.id == "daily-stream-briefing"),
            "already-active daily brief should be deduplicated"
        );
        assert!(ideas.iter().any(|i| i.id == "mail-unanswered-followup"));
        assert!(ideas.iter().any(|i| i.id == "mail-urgent-logistics"));
    }

    #[test]
    fn fresh_workspace_still_gets_grounded_knowledge_ideas() {
        let ctx = StreamSuggestionContext {
            persona_name: "Sloane".into(),
            ..Default::default()
        };
        let (sources, ideas) = build_stream_suggestions(&ctx);
        assert_eq!(sources, vec!["Knowledge"]);
        assert!(ideas.len() >= 2);
        assert!(
            ideas
                .iter()
                .all(|i| !i.prompt.is_empty() && !i.budget_cap.is_empty())
        );
    }
}
