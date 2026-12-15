//! Pure domain logic for Scheduled tasks: counts, filtering, human-readable schedule & cron
//! descriptions, validation, run stats, and nav command decoding (`ScheduledLogic.swift`).

use crate::nav::api_date::sh_nav_parse_rfc3339;
use std::collections::{BTreeSet, HashMap};
use vesper_client_api::generated::schemas::{ScheduledRun, ScheduledRunState};

const DAY_NAMES: &[&str] = &[
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];
const SHORT_DAY_NAMES: &[&str] = &["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsScheduledCounts {
    pub all: i64,
    pub active: i64,
    pub paused: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsScheduledTaskMetaInput {
    pub id: String,
    pub enabled: bool,
    pub latest_run_state: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsScheduledCronValidation {
    pub is_valid: bool,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsScheduledMessageInput {
    pub id: String,
    pub role: String,
    pub has_scheduled_run: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsScheduledRunStats {
    pub total_runs: i64,
    pub passed_runs: i64,
    pub total_cost_micros: i64,
    pub pass_rate_percent: i64,
    pub footer_label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsScheduledDraftInput {
    pub name: String,
    pub kind: String,
    pub workflow_id: Option<String>,
    pub custom_app_slug: Option<String>,
    pub custom_app_tool: Option<String>,
    pub custom_app_args_text: String,
    pub frequency: String,
    pub weekdays: Vec<i64>,
    pub month_day: i64,
    pub cron: String,
    pub timezone: String,
    pub max_minutes: Option<i64>,
    pub max_cost_micros: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShWsScheduledValidationResult {
    pub is_valid: bool,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShWsScheduledNavAction {
    NewTask,
    SelectTask { task_id: String },
    Filter { filter: String },
}

#[uniffi::export]
pub fn sh_ws_scheduled_counts(tasks: Vec<ShWsScheduledTaskMetaInput>) -> ShWsScheduledCounts {
    let all = tasks.len() as i64;
    let active = tasks.iter().filter(|t| t.enabled).count() as i64;
    ShWsScheduledCounts {
        all,
        active,
        paused: all - active,
    }
}

#[uniffi::export]
pub fn sh_ws_scheduled_filter_ids(
    tasks: Vec<ShWsScheduledTaskMetaInput>,
    filter: String,
) -> Vec<String> {
    tasks
        .into_iter()
        .filter(|t| match filter.as_str() {
            "active" => t.enabled,
            "paused" => !t.enabled,
            _ => true,
        })
        .map(|t| t.id)
        .collect()
}

#[uniffi::export]
pub fn sh_ws_scheduled_tasks_needing_you(tasks: Vec<ShWsScheduledTaskMetaInput>) -> i64 {
    tasks
        .iter()
        .filter(|t| t.latest_run_state.as_deref() == Some("waiting"))
        .count() as i64
}

#[uniffi::export]
pub fn sh_ws_scheduled_clock_label(at_time: String) -> String {
    let parts: Vec<&str> = at_time.split(':').collect();
    if parts.len() < 2 {
        return at_time;
    }
    let (Ok(h), Ok(m)) = (parts[0].parse::<i64>(), parts[1].parse::<i64>()) else {
        return at_time;
    };
    if !(0..=23).contains(&h) || !(0..=59).contains(&m) {
        return at_time;
    }
    let hour12 = if h % 12 == 0 { 12 } else { h % 12 };
    let period = if h < 12 { "AM" } else { "PM" };
    format!("{hour12}:{m:02} {period}")
}

#[uniffi::export]
pub fn sh_ws_scheduled_ordinal(n: i64) -> String {
    let abs_n = n.unsigned_abs();
    let mod100 = abs_n % 100;
    let suffix = if (11..=13).contains(&mod100) {
        "th"
    } else {
        match abs_n % 10 {
            1 => "st",
            2 => "nd",
            3 => "rd",
            _ => "th",
        }
    };
    format!("{n}{suffix}")
}

#[uniffi::export]
pub fn sh_ws_scheduled_describe_schedule(
    frequency: String,
    weekdays: Vec<i64>,
    month_day: i64,
    at_time: String,
    cron: String,
) -> String {
    let at = sh_ws_scheduled_clock_label(at_time);
    match frequency.as_str() {
        "daily" => format!("Every day at {at}"),
        "weekly" => {
            let days: Vec<i64> = weekdays
                .into_iter()
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            if days == [1, 2, 3, 4, 5] {
                return format!("Weekdays at {at}");
            }
            if days.len() == 7 {
                return format!("Every day at {at}");
            }
            let labels: Vec<&str> = days
                .into_iter()
                .filter_map(|d| DAY_NAMES.get(usize::try_from(d).ok()?).copied())
                .collect();
            if labels.is_empty() {
                format!("Weekly at {at}")
            } else {
                format!("Every {} at {at}", labels.join(", "))
            }
        }
        "monthly" => format!(
            "{} of the month at {at}",
            sh_ws_scheduled_ordinal(month_day)
        ),
        _ => {
            let trimmed = cron.trim();
            if trimmed.is_empty() {
                "Cron".to_string()
            } else {
                format!("Cron: {trimmed}")
            }
        }
    }
}

#[uniffi::export]
pub fn sh_ws_scheduled_compact_cadence(
    frequency: String,
    weekdays: Vec<i64>,
    month_day: i64,
    at_time: String,
    cron: String,
) -> String {
    let at = sh_ws_scheduled_clock_label(at_time);
    match frequency.as_str() {
        "daily" => format!("Daily {at}"),
        "weekly" => {
            let days: Vec<i64> = weekdays
                .into_iter()
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            if days == [1, 2, 3, 4, 5] {
                return format!("Weekdays {at}");
            }
            if days == [0, 6] {
                return format!("Weekends {at}");
            }
            if days.len() == 7 {
                return format!("Daily {at}");
            }
            let labels: Vec<&str> = days
                .into_iter()
                .filter_map(|d| SHORT_DAY_NAMES.get(usize::try_from(d).ok()?).copied())
                .collect();
            if labels.is_empty() {
                format!("Weekly {at}")
            } else if labels.len() <= 3 {
                format!("{} {at}", labels.join(", "))
            } else {
                format!("Weekly {at}")
            }
        }
        "monthly" => format!("{} \u{00B7} {at}", sh_ws_scheduled_ordinal(month_day)),
        _ => {
            let trimmed = cron.trim();
            if trimmed.is_empty() {
                "Cron".to_string()
            } else {
                trimmed.to_string()
            }
        }
    }
}

#[uniffi::export]
pub fn sh_ws_scheduled_short_until(iso: Option<String>, now_epoch: f64) -> Option<String> {
    let target = sh_nav_parse_rfc3339(iso?)?;
    let secs = (target - now_epoch).round() as i64;
    if secs <= 60 {
        return Some("now".to_string());
    }
    let mins = secs / 60;
    if mins < 60 {
        return Some(format!("{mins}m"));
    }
    let hours = mins / 60;
    if hours < 48 {
        return Some(format!("{hours}h"));
    }
    let days = hours / 24;
    Some(format!("{days}d"))
}

#[uniffi::export]
pub fn sh_ws_scheduled_run_duration_label(
    started_at: String,
    finished_at: Option<String>,
    now_epoch: f64,
) -> Option<String> {
    let start = sh_nav_parse_rfc3339(started_at)?;
    let end = finished_at
        .and_then(sh_nav_parse_rfc3339)
        .unwrap_or(now_epoch);
    let secs = ((end - start).round() as i64).max(0);
    if secs < 60 {
        return Some(format!("{secs}s"));
    }
    let mins = secs / 60;
    let rem_secs = secs % 60;
    if mins < 60 {
        return Some(if rem_secs > 0 {
            format!("{mins}m {rem_secs}s")
        } else {
            format!("{mins}m")
        });
    }
    let hours = mins / 60;
    let rem_mins = mins % 60;
    Some(if rem_mins > 0 {
        format!("{hours}h {rem_mins}m")
    } else {
        format!("{hours}h")
    })
}

#[uniffi::export]
pub fn sh_ws_scheduled_trigger_label(raw_trigger: String) -> String {
    match raw_trigger.as_str() {
        "manual" => "Manual",
        "catchup" => "Catch-up",
        _ => "Scheduled",
    }
    .to_string()
}

#[uniffi::export]
pub fn sh_ws_scheduled_money_label(micros: i64) -> String {
    format!("${:.2}", (micros as f64) / 1_000_000.0)
}

#[uniffi::export]
pub fn sh_ws_scheduled_run_state_label(state: String) -> String {
    match state.as_str() {
        "running" => "Running".to_string(),
        "waiting" => "Needs you".to_string(),
        "done" => "Done".to_string(),
        "failed" => "Failed".to_string(),
        other => {
            let mut chars = other.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str().to_lowercase()),
                None => String::new(),
            }
        }
    }
}

#[uniffi::export]
pub fn sh_ws_scheduled_run_state_tone(state: String) -> String {
    match state.as_str() {
        "running" => "neutral",
        "waiting" => "human",
        "done" => "done",
        "failed" => "blocked",
        _ => "neutral",
    }
    .to_string()
}

#[uniffi::export]
pub fn sh_ws_scheduled_follow_up_counts(
    messages: Vec<ShWsScheduledMessageInput>,
) -> HashMap<String, i64> {
    let mut counts: HashMap<String, i64> = HashMap::new();
    let mut current_run_msg_id: Option<String> = None;
    for msg in messages {
        if msg.role == "user" && msg.has_scheduled_run {
            current_run_msg_id = Some(msg.id.clone());
            counts.insert(msg.id, 0);
        } else if msg.role == "user"
            && let Some(ref active) = current_run_msg_id
        {
            *counts.entry(active.clone()).or_insert(0) += 1;
        }
    }
    counts
}

#[uniffi::export]
pub fn sh_ws_scheduled_recent_run_stats(
    runs: Vec<ScheduledRun>,
    now_epoch: f64,
) -> ShWsScheduledRunStats {
    let cutoff = now_epoch - 30.0 * 86_400.0;
    let recent: Vec<&ScheduledRun> = runs
        .iter()
        .filter(|r| match sh_nav_parse_rfc3339(r.started_at.clone()) {
            Some(ts) => ts >= cutoff,
            None => true,
        })
        .collect();
    let total_runs = recent.len() as i64;
    let passed_runs = recent
        .iter()
        .filter(|r| r.state == ScheduledRunState::Done)
        .count() as i64;
    let total_cost_micros: i64 = recent.iter().map(|r| r.cost_micros.0.max(0)).sum();
    let pass_rate_percent = if total_runs > 0 {
        ((passed_runs as f64) / (total_runs as f64) * 100.0).round() as i64
    } else {
        0
    };
    let footer_label = if total_runs == 0 {
        "No runs in the last 30 days".to_string()
    } else {
        let noun = if total_runs == 1 { "run" } else { "runs" };
        let mut parts = vec![
            format!("30d: {total_runs} {noun}"),
            format!("{pass_rate_percent}% passed"),
        ];
        if total_cost_micros > 0 {
            parts.push(format!(
                "{} total",
                sh_ws_scheduled_money_label(total_cost_micros)
            ));
        }
        parts.join(" \u{00B7} ")
    };
    ShWsScheduledRunStats {
        total_runs,
        passed_runs,
        total_cost_micros,
        pass_rate_percent,
        footer_label,
    }
}

fn is_valid_cron_field(field: &str, lo_bound: i64, hi_bound: i64) -> bool {
    for token in field.split(',') {
        if token.is_empty() {
            return false;
        }
        let step_parts: Vec<&str> = token.split('/').collect();
        if step_parts.len() > 2 {
            return false;
        }
        if step_parts.len() == 2 {
            let Ok(step) = step_parts[1].parse::<i64>() else {
                return false;
            };
            if step <= 0 {
                return false;
            }
        }
        let base = step_parts[0];
        if base == "*" {
            continue;
        }
        let range_parts: Vec<&str> = base.split('-').collect();
        if range_parts.len() == 1 {
            let Ok(v) = range_parts[0].parse::<i64>() else {
                return false;
            };
            if v < lo_bound || v > hi_bound {
                return false;
            }
        } else if range_parts.len() == 2 {
            let (Ok(lo), Ok(hi)) = (range_parts[0].parse::<i64>(), range_parts[1].parse::<i64>())
            else {
                return false;
            };
            if lo < lo_bound || hi > hi_bound || lo > hi {
                return false;
            }
        } else {
            return false;
        }
    }
    true
}

fn describe_cron(fields: &[&str]) -> String {
    let (min, hour, dom, mon, dow) = (fields[0], fields[1], fields[2], fields[3], fields[4]);
    if let (Ok(m), Ok(h)) = (min.parse::<i64>(), hour.parse::<i64>())
        && dom == "*"
        && mon == "*"
    {
        let at = sh_ws_scheduled_clock_label(format!("{h:02}:{m:02}"));
        if dow == "*" {
            return format!("Every day at {at}");
        }
        if dow == "1-5" {
            return format!("Weekdays at {at}");
        }
        if dow == "0,6" || dow == "6,0" {
            return format!("Weekends at {at}");
        }
        return format!("At {at} on weekday {dow}");
    }
    if let Some(step_str) = min.strip_prefix("*/")
        && let Ok(step) = step_str.parse::<i64>()
        && hour == "*"
        && dom == "*"
        && mon == "*"
        && dow == "*"
    {
        return format!("Every {step} minutes");
    }
    if min == "0"
        && let Some(step_str) = hour.strip_prefix("*/")
        && let Ok(step) = step_str.parse::<i64>()
        && dom == "*"
        && mon == "*"
        && dow == "*"
    {
        return format!("Every {step} hours");
    }
    format!("Cron: {}", fields.join(" "))
}

#[uniffi::export]
pub fn sh_ws_scheduled_validate_cron(expression: String) -> ShWsScheduledCronValidation {
    let trimmed = expression.trim();
    if trimmed.is_empty() {
        return ShWsScheduledCronValidation {
            is_valid: false,
            summary: "Enter a 5-field cron expression (e.g. 0 9 * * 1-5).".to_string(),
        };
    }
    let fields: Vec<&str> = trimmed.split_whitespace().collect();
    if fields.len() != 5 {
        return ShWsScheduledCronValidation {
            is_valid: false,
            summary: format!(
                "Expected 5 fields (minute hour day month weekday), got {}.",
                fields.len()
            ),
        };
    }
    let bounds = [
        ("minute", 0, 59),
        ("hour", 0, 23),
        ("day of month", 1, 31),
        ("month", 1, 12),
        ("day of week", 0, 7),
    ];
    for (field, (name, lo, hi)) in fields.iter().zip(bounds.iter()) {
        if !is_valid_cron_field(field, *lo, *hi) {
            return ShWsScheduledCronValidation {
                is_valid: false,
                summary: format!("Invalid {name} field: \u{201C}{field}\u{201D}."),
            };
        }
    }
    ShWsScheduledCronValidation {
        is_valid: true,
        summary: describe_cron(&fields),
    }
}

#[uniffi::export]
pub fn sh_ws_scheduled_validate_draft(
    draft: ShWsScheduledDraftInput,
) -> ShWsScheduledValidationResult {
    let mut errors = Vec::new();
    if draft.name.trim().is_empty() {
        errors.push("Name is required.".to_string());
    }
    match draft.kind.as_str() {
        "workflow" => {
            if draft.workflow_id.as_deref().unwrap_or("").is_empty() {
                errors.push("Choose a published workflow.".to_string());
            }
        }
        "custom_app" => {
            if draft.custom_app_slug.as_deref().unwrap_or("").is_empty()
                || draft.custom_app_tool.as_deref().unwrap_or("").is_empty()
            {
                errors.push("Choose a Custom App and tool.".to_string());
            }
            let trimmed = draft.custom_app_args_text.trim();
            if !trimmed.is_empty() {
                match serde_json::from_str::<serde_json::Value>(trimmed) {
                    Ok(serde_json::Value::Object(_)) => {}
                    Ok(_) => errors.push("Arguments must be a JSON object.".to_string()),
                    Err(_) => errors.push("Enter valid JSON for arguments.".to_string()),
                }
            }
        }
        _ => {}
    }
    if draft.frequency == "weekly" && draft.weekdays.is_empty() {
        errors.push("Pick at least one weekday.".to_string());
    }
    if draft.frequency == "monthly" && !(1..=31).contains(&draft.month_day) {
        errors.push("Day of month must be between 1 and 31.".to_string());
    }
    if draft.frequency == "cron" {
        let check = sh_ws_scheduled_validate_cron(draft.cron);
        if !check.is_valid {
            errors.push(check.summary);
        }
    }
    if draft.timezone.trim().is_empty() {
        errors.push("Time zone is required.".to_string());
    }
    if let Some(max_min) = draft.max_minutes
        && !(1..=240).contains(&max_min)
    {
        errors.push("Time limit must be between 1 and 240 minutes.".to_string());
    }
    if draft.kind != "custom_app"
        && let Some(max_cost) = draft.max_cost_micros
        && max_cost < 10_000
    {
        errors.push("Cost limit must be at least $0.01.".to_string());
    }
    ShWsScheduledValidationResult {
        is_valid: errors.is_empty(),
        errors,
    }
}

#[uniffi::export]
pub fn sh_ws_scheduled_nav_action(
    command_kind: String,
    navigator_id: String,
    control_id: String,
    value: String,
) -> Option<ShWsScheduledNavAction> {
    if navigator_id != "scheduled" {
        return None;
    }
    match command_kind.as_str() {
        "navAction" if control_id == "new-task" => Some(ShWsScheduledNavAction::NewTask),
        "navActivate" => Some(ShWsScheduledNavAction::SelectTask {
            task_id: control_id,
        }),
        "navPicker"
            if control_id == "filter" && matches!(value.as_str(), "all" | "active" | "paused") =>
        {
            Some(ShWsScheduledNavAction::Filter { filter: value })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cadence_and_countdowns() {
        assert_eq!(
            sh_ws_scheduled_compact_cadence("daily".into(), vec![], 1, "08:00".into(), "".into()),
            "Daily 8:00 AM"
        );
        assert_eq!(
            sh_ws_scheduled_compact_cadence(
                "weekly".into(),
                vec![1, 2, 3, 4, 5],
                1,
                "09:30".into(),
                "".into()
            ),
            "Weekdays 9:30 AM"
        );
        assert_eq!(
            sh_ws_scheduled_compact_cadence(
                "monthly".into(),
                vec![],
                15,
                "14:00".into(),
                "".into()
            ),
            "15th \u{00B7} 2:00 PM"
        );
        let now = sh_nav_parse_rfc3339("2026-12-01T16:30:00Z".into()).unwrap();
        assert_eq!(
            sh_ws_scheduled_short_until(Some("2026-12-01T16:55:00Z".into()), now).as_deref(),
            Some("25m")
        );
        assert_eq!(
            sh_ws_scheduled_run_duration_label(
                "2026-12-01T16:00:00Z".into(),
                Some("2026-12-01T16:02:14Z".into()),
                now
            )
            .as_deref(),
            Some("2m 14s")
        );
    }

    #[test]
    fn cron_and_draft_validation() {
        let ok = sh_ws_scheduled_validate_cron("0 8 * * 1-5".into());
        assert!(ok.is_valid);
        assert_eq!(ok.summary, "Weekdays at 8:00 AM");
        assert!(!sh_ws_scheduled_validate_cron("not a cron".into()).is_valid);

        let bad = sh_ws_scheduled_validate_draft(ShWsScheduledDraftInput {
            name: "".into(),
            kind: "prompt".into(),
            workflow_id: None,
            custom_app_slug: None,
            custom_app_tool: None,
            custom_app_args_text: "".into(),
            frequency: "weekly".into(),
            weekdays: vec![],
            month_day: 1,
            cron: "".into(),
            timezone: "UTC".into(),
            max_minutes: Some(0),
            max_cost_micros: Some(5_000),
        });
        assert!(!bad.is_valid);
        assert!(bad.errors.len() >= 4);
    }

    #[test]
    fn recent_run_stats_read_api_runs_from_the_last_30_days() {
        use vesper_client_api::generated::domain_schemas::DomainInt;
        let run = |started_at: &str, state: ScheduledRunState, cost: i64| ScheduledRun {
            started_at: started_at.into(),
            state,
            cost_micros: DomainInt(cost),
            ..Default::default()
        };
        let now = sh_nav_parse_rfc3339("2026-12-15T00:00:00Z".into()).unwrap();
        let stats = sh_ws_scheduled_recent_run_stats(
            vec![
                run("2026-12-14T08:00:00Z", ScheduledRunState::Done, 1_250_000),
                run("2026-12-13T08:00:00Z", ScheduledRunState::Failed, -5),
                run(
                    "2026-12-12T08:00:00Z",
                    ScheduledRunState::Unknown("queued".into()),
                    0,
                ),
                // Older than 30 days: left out.
                run("2026-10-01T08:00:00Z", ScheduledRunState::Done, 9_000_000),
            ],
            now,
        );
        assert_eq!(stats.total_runs, 3);
        assert_eq!(stats.passed_runs, 1);
        assert_eq!(stats.total_cost_micros, 1_250_000);
        assert_eq!(stats.pass_rate_percent, 33);
        assert_eq!(
            stats.footer_label,
            "30d: 3 runs \u{00B7} 33% passed \u{00B7} $1.25 total"
        );
        assert_eq!(
            sh_ws_scheduled_recent_run_stats(vec![], now).footer_label,
            "No runs in the last 30 days"
        );
    }
}
