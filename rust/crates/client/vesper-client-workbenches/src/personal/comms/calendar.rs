//! Portable Calendar, Reminders, Proposal & Event Draft logic (`CalendarAPI.swift`).

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::date_util::{
    capitalize_words, days_from_civil, format_day_key, format_eee_mmm_d, format_iso8601_utc,
    format_mmm_d, format_time_12h, month_short, parse_day_key, parse_rfc3339, weekday_short,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SplitOccurrenceRes {
    pub base_id: String,
    pub occurrence_start_epoch: Option<i64>,
}

/// Splits `<eventIdentifier>@<unixSeconds>` into `(baseId, Some(seconds))`.
pub fn split_occurrence_external_id(external_id: &str) -> SplitOccurrenceRes {
    let Some(at) = external_id.rfind('@') else {
        return SplitOccurrenceRes {
            base_id: external_id.to_string(),
            occurrence_start_epoch: None,
        };
    };
    let base = &external_id[..at];
    let suffix = &external_id[at + 1..];
    if base.is_empty() {
        return SplitOccurrenceRes {
            base_id: external_id.to_string(),
            occurrence_start_epoch: None,
        };
    }
    match suffix.parse::<i64>() {
        Ok(secs) => SplitOccurrenceRes {
            base_id: base.to_string(),
            occurrence_start_epoch: Some(secs),
        },
        Err(_) => SplitOccurrenceRes {
            base_id: external_id.to_string(),
            occurrence_start_epoch: None,
        },
    }
}

/// Formats an event time range (e.g. `"9:00 AM \u{2013} 10:30 AM"` or `"All day"`).
pub fn format_time_range(
    start_iso: &str,
    end_iso: &str,
    all_day: bool,
    start_tz_offset_secs: i64,
    end_tz_offset_secs: i64,
) -> String {
    if all_day {
        return "All day".to_string();
    }
    let Some(start) = parse_rfc3339(start_iso) else {
        return if start_iso.is_empty() {
            "\u{2014}".to_string()
        } else {
            start_iso.to_string()
        };
    };
    let start_text = format_time_12h(start.floor() as i64, start_tz_offset_secs);
    if let Some(end) = parse_rfc3339(end_iso)
        && end > start
    {
        let end_text = format_time_12h(end.floor() as i64, end_tz_offset_secs);
        return format!("{start_text} \u{2013} {end_text}");
    }
    start_text
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupEventInput {
    pub start_at: String,
    pub all_day: bool,
    pub title: String,
    pub tz_offset_secs: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DayGroupOut {
    pub day_key: String,
    pub indices: Vec<usize>,
}

/// Groups event indices by local calendar day key (`YYYY-MM-DD`), sorted chronologically.
/// Within each day, all-day events appear first, followed by timed events sorted by start time.
pub fn group_events_by_day(events: &[GroupEventInput]) -> Vec<DayGroupOut> {
    let mut buckets: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let epochs: Vec<f64> = events
        .iter()
        .map(|ev| parse_rfc3339(&ev.start_at).unwrap_or(0.0))
        .collect();

    for (idx, ev) in events.iter().enumerate() {
        let key = if let Some(epoch) = parse_rfc3339(&ev.start_at) {
            format_day_key(epoch.floor() as i64, ev.tz_offset_secs)
        } else if ev.start_at.chars().count() >= 10 {
            ev.start_at.chars().take(10).collect()
        } else {
            "Undated".to_string()
        };
        buckets.entry(key).or_default().push(idx);
    }

    buckets
        .into_iter()
        .map(|(day_key, mut indices)| {
            indices.sort_by(|&a, &b| {
                let ea = events.get(a);
                let eb = events.get(b);
                match (ea, eb) {
                    (Some(lhs), Some(rhs)) => {
                        if lhs.all_day != rhs.all_day {
                            return rhs.all_day.cmp(&lhs.all_day);
                        }
                        let lt = epochs.get(a).copied().unwrap_or(0.0);
                        let rt = epochs.get(b).copied().unwrap_or(0.0);
                        if (lt - rt).abs() > f64::EPSILON {
                            return lt.total_cmp(&rt);
                        }
                        lhs.title.to_lowercase().cmp(&rhs.title.to_lowercase())
                    }
                    _ => a.cmp(&b),
                }
            });
            DayGroupOut { day_key, indices }
        })
        .collect()
}

/// Formats a `YYYY-MM-DD` day key into a friendly section heading (e.g. `"Today \u{00B7} Sun, Nov 29"`).
pub fn format_day_header(day_key: &str, now_epoch_secs: i64, now_tz_offset_secs: i64) -> String {
    let Some((year, month, day)) = parse_day_key(day_key) else {
        return day_key.to_string();
    };
    let target_days = days_from_civil(year, month, day);
    let now_days = (now_epoch_secs + now_tz_offset_secs).div_euclid(86_400);
    let formatted = format!(
        "{}, {} {day}",
        weekday_short(target_days),
        month_short(month)
    );

    if target_days == now_days {
        format!("Today \u{00B7} {formatted}")
    } else if target_days == now_days + 1 {
        format!("Tomorrow \u{00B7} {formatted}")
    } else if target_days == now_days - 1 {
        format!("Yesterday \u{00B7} {formatted}")
    } else {
        formatted
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KnownCalendarEventInput {
    pub calendar_name: String,
    pub calendar_color: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KnownCalendarSourceInput {
    pub kind: String,
    pub name: String,
    pub color: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KnownCalendarOut {
    pub name: String,
    pub color: String,
}

pub fn known_calendars(
    events: &[KnownCalendarEventInput],
    sources: &[KnownCalendarSourceInput],
) -> Vec<KnownCalendarOut> {
    let mut by_lower: HashMap<String, KnownCalendarOut> = HashMap::new();
    for ev in events {
        let trimmed_name = ev.calendar_name.trim();
        let effective_name = if trimmed_name.is_empty() {
            "Calendar"
        } else {
            trimmed_name
        };
        let key = effective_name.to_lowercase();
        let trimmed_color = ev.calendar_color.trim();
        by_lower.entry(key).or_insert_with(|| KnownCalendarOut {
            name: effective_name.to_string(),
            color: if trimmed_color.is_empty() {
                "#6366F1".to_string()
            } else {
                trimmed_color.to_string()
            },
        });
    }
    for src in sources {
        if src.kind == "eventkit" {
            continue;
        }
        let name = src.name.trim();
        if name.is_empty() {
            continue;
        }
        let key = name.to_lowercase();
        let color = src.color.trim();
        by_lower.entry(key).or_insert_with(|| KnownCalendarOut {
            name: name.to_string(),
            color: if color.is_empty() {
                "#6366F1".to_string()
            } else {
                color.to_string()
            },
        });
    }
    let mut out: Vec<KnownCalendarOut> = by_lower.into_values().collect();
    out.sort_by_key(|a| a.name.to_lowercase());
    out
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReminderPartitionInput {
    pub due_at: Option<String>,
    pub priority: i64,
    pub completed: bool,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReminderPartitionOut {
    pub overdue: Vec<usize>,
    pub today: Vec<usize>,
    pub upcoming: Vec<usize>,
    pub no_due: Vec<usize>,
}

fn priority_sort_rank(priority: i64) -> i64 {
    if priority == 0 { 100 } else { priority }
}

pub fn partition_reminders(
    reminders: &[ReminderPartitionInput],
    now_epoch: f64,
    start_of_tomorrow_epoch: f64,
) -> ReminderPartitionOut {
    let mut overdue = Vec::new();
    let mut today = Vec::new();
    let mut upcoming = Vec::new();
    let mut no_due = Vec::new();

    let due_epochs: Vec<Option<f64>> = reminders
        .iter()
        .map(|r| r.due_at.as_deref().and_then(parse_rfc3339))
        .collect();

    for (idx, rem) in reminders.iter().enumerate() {
        let Some(due) = due_epochs.get(idx).copied().flatten() else {
            no_due.push(idx);
            continue;
        };
        if !rem.completed && due < now_epoch {
            overdue.push(idx);
        } else if due < start_of_tomorrow_epoch {
            today.push(idx);
        } else {
            upcoming.push(idx);
        }
    }

    let sort_by_due = |a: &usize, b: &usize| match (reminders.get(*a), reminders.get(*b)) {
        (Some(lhs), Some(rhs)) => {
            if lhs.completed != rhs.completed {
                return lhs.completed.cmp(&rhs.completed);
            }
            let lt = due_epochs.get(*a).copied().flatten().unwrap_or(0.0);
            let rt = due_epochs.get(*b).copied().flatten().unwrap_or(0.0);
            if (lt - rt).abs() > f64::EPSILON {
                return lt.total_cmp(&rt);
            }
            let lp = priority_sort_rank(lhs.priority);
            let rp = priority_sort_rank(rhs.priority);
            if lp != rp {
                return lp.cmp(&rp);
            }
            lhs.title.to_lowercase().cmp(&rhs.title.to_lowercase())
        }
        _ => a.cmp(b),
    };

    overdue.sort_by(sort_by_due);
    today.sort_by(sort_by_due);
    upcoming.sort_by(sort_by_due);
    no_due.sort_by(|a, b| match (reminders.get(*a), reminders.get(*b)) {
        (Some(lhs), Some(rhs)) => {
            if lhs.completed != rhs.completed {
                return lhs.completed.cmp(&rhs.completed);
            }
            let lp = priority_sort_rank(lhs.priority);
            let rp = priority_sort_rank(rhs.priority);
            if lp != rp {
                return lp.cmp(&rp);
            }
            lhs.title.to_lowercase().cmp(&rhs.title.to_lowercase())
        }
        _ => a.cmp(b),
    });

    ReminderPartitionOut {
        overdue,
        today,
        upcoming,
        no_due,
    }
}

pub fn proposal_kind_label(kind: &str) -> String {
    match kind {
        "create_event" => "New Event".to_string(),
        "update_event" => "Update Event".to_string(),
        "delete_event" => "Delete Event".to_string(),
        "create_reminder" => "New Reminder".to_string(),
        "complete_reminder" => "Complete Reminder".to_string(),
        _ => capitalize_words(&kind.replace('_', " ")),
    }
}

fn payload_trimmed_str(payload: &Map<String, Value>, key: &str) -> Option<String> {
    let raw = payload.get(key)?.as_str()?.trim();
    if raw.is_empty() {
        None
    } else {
        Some(raw.to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProposalSummaryOut {
    pub title: String,
    pub detail: String,
}

pub fn proposal_summary(
    kind: &str,
    payload: &Map<String, Value>,
    reason: &str,
    start_tz_offset_secs: i64,
    end_tz_offset_secs: i64,
    due_tz_offset_secs: i64,
) -> ProposalSummaryOut {
    let title = payload_trimmed_str(payload, "title").unwrap_or_else(|| match kind {
        "create_event" => "New Calendar Event".to_string(),
        "update_event" => "Update Calendar Event".to_string(),
        "delete_event" => "Delete Calendar Event".to_string(),
        "create_reminder" => "New Reminder".to_string(),
        "complete_reminder" => "Complete Reminder".to_string(),
        _ => capitalize_words(&kind.replace('_', " ")),
    });

    let mut parts = Vec::new();
    match kind {
        "create_event" | "update_event" => {
            let start_iso = payload
                .get("start_at")
                .and_then(Value::as_str)
                .unwrap_or("");
            let end_iso = payload.get("end_at").and_then(Value::as_str).unwrap_or("");
            let all_day = payload
                .get("all_day")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if !start_iso.is_empty() {
                let range = format_time_range(
                    start_iso,
                    end_iso,
                    all_day,
                    start_tz_offset_secs,
                    end_tz_offset_secs,
                );
                if let Some(start_epoch) = parse_rfc3339(start_iso) {
                    let date_str = format_mmm_d(start_epoch.floor() as i64, start_tz_offset_secs);
                    parts.push(format!("{date_str} \u{00B7} {range}"));
                } else {
                    parts.push(range);
                }
            }
            if let Some(loc) = payload_trimmed_str(payload, "location") {
                parts.push(loc);
            }
            if let Some(cal) = payload_trimmed_str(payload, "calendar_name") {
                parts.push(cal);
            }
        }
        "create_reminder" => {
            if let Some(list) = payload_trimmed_str(payload, "list_name") {
                parts.push(list);
            }
            if let Some(due_iso) = payload.get("due_at").and_then(Value::as_str)
                && let Some(due_epoch) = parse_rfc3339(due_iso)
            {
                let secs = due_epoch.floor() as i64;
                let d_str = format_mmm_d(secs, due_tz_offset_secs);
                let t_str = format_time_12h(secs, due_tz_offset_secs);
                parts.push(format!("Due {d_str}, {t_str}"));
            }
        }
        "delete_event" => {
            parts.push("Removes event from calendar".to_string());
        }
        "complete_reminder" => {
            parts.push("Marks reminder complete".to_string());
        }
        _ => {}
    }

    let trimmed_reason = reason.trim();
    if !trimmed_reason.is_empty() {
        parts.push(trimmed_reason.to_string());
    }

    let detail = if parts.is_empty() {
        capitalize_words(&kind.replace('_', " "))
    } else {
        parts.join(" \u{00B7} ")
    };

    ProposalSummaryOut { title, detail }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProposalDetailsOut {
    pub title: String,
    pub kind_label: String,
    pub date_time_text: Option<String>,
    pub calendar_name: Option<String>,
    pub location: Option<String>,
    pub notes: Option<String>,
    pub reason: Option<String>,
    pub is_all_day: bool,
}

pub fn proposal_details(
    kind: &str,
    payload: &Map<String, Value>,
    reason: &str,
    start_tz_offset_secs: i64,
    end_tz_offset_secs: i64,
    due_tz_offset_secs: i64,
) -> ProposalDetailsOut {
    let kind_label = proposal_kind_label(kind);
    let title = payload_trimmed_str(payload, "title").unwrap_or_else(|| kind_label.clone());
    let is_all_day = payload
        .get("all_day")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let date_time_text = match kind {
        "create_event" | "update_event" => {
            let start_iso = payload
                .get("start_at")
                .and_then(Value::as_str)
                .unwrap_or("");
            let end_iso = payload.get("end_at").and_then(Value::as_str).unwrap_or("");
            if start_iso.is_empty() {
                None
            } else {
                let range = format_time_range(
                    start_iso,
                    end_iso,
                    is_all_day,
                    start_tz_offset_secs,
                    end_tz_offset_secs,
                );
                if let Some(start_epoch) = parse_rfc3339(start_iso) {
                    let date_str =
                        format_eee_mmm_d(start_epoch.floor() as i64, start_tz_offset_secs);
                    Some(format!("{date_str} \u{00B7} {range}"))
                } else {
                    Some(range)
                }
            }
        }
        "create_reminder" => payload
            .get("due_at")
            .and_then(Value::as_str)
            .and_then(parse_rfc3339)
            .map(|due_epoch| {
                let secs = due_epoch.floor() as i64;
                let d_str = format_eee_mmm_d(secs, due_tz_offset_secs);
                let t_str = format_time_12h(secs, due_tz_offset_secs);
                format!("Due {d_str}, {t_str}")
            }),
        _ => None,
    };

    let cal_key = if kind == "create_reminder" {
        "list_name"
    } else {
        "calendar_name"
    };
    let calendar_name = payload_trimmed_str(payload, cal_key);
    let location = payload_trimmed_str(payload, "location");
    let notes = payload_trimmed_str(payload, "notes");
    let trimmed_reason = reason.trim();
    let reason_out = if trimmed_reason.is_empty() {
        None
    } else {
        Some(trimmed_reason.to_string())
    };

    ProposalDetailsOut {
        title,
        kind_label,
        date_time_text,
        calendar_name,
        location,
        notes,
        reason: reason_out,
        is_all_day,
    }
}

pub fn adjusted_end_date(
    old_start_epoch: f64,
    new_start_epoch: f64,
    current_end_epoch: f64,
    all_day: bool,
) -> f64 {
    if current_end_epoch > new_start_epoch {
        return current_end_epoch;
    }
    let prior = current_end_epoch - old_start_epoch;
    let fallback = if all_day { 86_400.0 } else { 3600.0 };
    let duration = if prior > 0.0 { prior } else { fallback };
    new_start_epoch + duration
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DateRangeOut {
    pub start_epoch: f64,
    pub end_epoch: f64,
}

pub fn default_time_range(
    is_same_day: bool,
    now_hour_base_epoch: f64,
    now_minute: i64,
    now_second: i64,
    anchor_nine_am_epoch: f64,
) -> DateRangeOut {
    if is_same_day {
        let add_minutes: i64 = if now_minute == 0 && now_second == 0 {
            0
        } else if now_minute < 30 || (now_minute == 30 && now_second == 0) {
            30
        } else {
            60
        };
        let start = now_hour_base_epoch + (add_minutes * 60) as f64;
        DateRangeOut {
            start_epoch: start,
            end_epoch: start + 3600.0,
        }
    } else {
        DateRangeOut {
            start_epoch: anchor_nine_am_epoch,
            end_epoch: anchor_nine_am_epoch + 3600.0,
        }
    }
}

pub fn normalize_all_day_toggle(
    all_day: bool,
    start_epoch: f64,
    end_epoch: f64,
    day_start_epoch: f64,
    next_day_epoch: f64,
    end_day_start_epoch: f64,
    nine_am_epoch: f64,
) -> DateRangeOut {
    if all_day {
        let normalized_end = if end_day_start_epoch >= next_day_epoch {
            end_day_start_epoch
        } else {
            next_day_epoch
        };
        DateRangeOut {
            start_epoch: day_start_epoch,
            end_epoch: normalized_end,
        }
    } else {
        let span = end_epoch - start_epoch;
        if span >= 23.0 * 3600.0 || span <= 0.0 {
            DateRangeOut {
                start_epoch: nine_am_epoch,
                end_epoch: nine_am_epoch + 3600.0,
            }
        } else {
            DateRangeOut {
                start_epoch,
                end_epoch,
            }
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MakeUpdateBodyReq {
    pub title: String,
    pub calendar_name: String,
    pub calendar_color: String,
    pub location: String,
    pub location_title: String,
    pub location_lat: Option<f64>,
    pub location_lng: Option<f64>,
    pub url: String,
    pub notes: String,
    pub all_day: bool,
    pub start_epoch: f64,
    pub end_epoch: f64,
    pub timezone: String,
    pub fallback_timezone: String,
    pub original_had_coords: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MakeUpdateBodyRes {
    pub calendar_name: String,
    pub calendar_color: String,
    pub title: String,
    pub notes: String,
    pub location: String,
    pub location_title: String,
    pub location_lat: Option<f64>,
    pub location_lng: Option<f64>,
    pub clear_coords: Option<bool>,
    pub url: String,
    pub start_at: String,
    pub end_at: String,
    pub all_day: bool,
    pub timezone: String,
}

pub fn make_update_body(req: &MakeUpdateBodyReq) -> MakeUpdateBodyRes {
    let trimmed_cal = req.calendar_name.trim();
    let trimmed_color = req.calendar_color.trim();
    let trimmed_tz = req.timezone.trim();

    let has_coords = req.location_lat.is_some() && req.location_lng.is_some();
    let clear_coords = if req.original_had_coords && !has_coords {
        Some(true)
    } else {
        None
    };

    let effective_end = if req.end_epoch > req.start_epoch {
        req.end_epoch
    } else {
        req.start_epoch + if req.all_day { 86_400.0 } else { 3600.0 }
    };

    MakeUpdateBodyRes {
        calendar_name: if trimmed_cal.is_empty() {
            "Calendar".to_string()
        } else {
            trimmed_cal.to_string()
        },
        calendar_color: if trimmed_color.is_empty() {
            "#6366F1".to_string()
        } else {
            trimmed_color.to_string()
        },
        title: req.title.trim().to_string(),
        notes: req.notes.trim().to_string(),
        location: req.location.trim().to_string(),
        location_title: req.location_title.trim().to_string(),
        location_lat: if has_coords { req.location_lat } else { None },
        location_lng: if has_coords { req.location_lng } else { None },
        clear_coords,
        url: req.url.trim().to_string(),
        start_at: format_iso8601_utc(req.start_epoch.floor() as i64),
        end_at: format_iso8601_utc(effective_end.floor() as i64),
        all_day: req.all_day,
        timezone: if trimmed_tz.is_empty() {
            req.fallback_timezone.clone()
        } else {
            trimmed_tz.to_string()
        },
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SplitOccReq {
    external_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IsoReq {
    epoch_secs: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FormatTimeRangeReq {
    start_iso: String,
    end_iso: String,
    all_day: bool,
    start_tz_offset_secs: i64,
    end_tz_offset_secs: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GroupEventsReq {
    events: Vec<GroupEventInput>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FormatDayHeaderReq {
    day_key: String,
    now_epoch_secs: i64,
    now_tz_offset_secs: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ParseDayKeyReq {
    day_key: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ParseDayKeyRes {
    valid: bool,
    year: Option<i64>,
    month: Option<u32>,
    day: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct KnownCalendarsReq {
    events: Vec<KnownCalendarEventInput>,
    sources: Vec<KnownCalendarSourceInput>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PartitionRemindersReq {
    reminders: Vec<ReminderPartitionInput>,
    now_epoch: f64,
    start_of_tomorrow_epoch: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct KindReq {
    kind: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProposalReq {
    kind: String,
    #[serde(default)]
    payload: Map<String, Value>,
    #[serde(default)]
    reason: String,
    start_tz_offset_secs: i64,
    end_tz_offset_secs: i64,
    due_tz_offset_secs: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AdjustedEndReq {
    old_start_epoch: f64,
    new_start_epoch: f64,
    current_end_epoch: f64,
    all_day: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EpochRes {
    epoch: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DefaultTimeRangeReq {
    is_same_day: bool,
    now_hour_base_epoch: f64,
    now_minute: i64,
    now_second: i64,
    anchor_nine_am_epoch: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NormalizeAllDayReq {
    all_day: bool,
    start_epoch: f64,
    end_epoch: f64,
    day_start_epoch: f64,
    next_day_epoch: f64,
    end_day_start_epoch: f64,
    nine_am_epoch: f64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TextRes {
    text: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct PeCalSplitOccurrence {
    pub base_id: String,
    pub occurrence_start_epoch: Option<i64>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct PeCalGroupEventInput {
    pub start_at: String,
    pub all_day: bool,
    pub title: String,
    pub tz_offset_secs: i64,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct PeCalDayGroup {
    pub day_key: String,
    pub indices: Vec<u32>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct PeCalDayKeyParts {
    pub year: i64,
    pub month: u32,
    pub day: u32,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct PeCalKnownEventInput {
    pub calendar_name: String,
    pub calendar_color: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct PeCalKnownSourceInput {
    pub kind: String,
    pub name: String,
    pub color: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct PeCalKnownCalendar {
    pub name: String,
    pub color: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct PeCalReminderInput {
    pub due_at: Option<String>,
    pub priority: i64,
    pub completed: bool,
    pub title: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct PeCalReminderPartition {
    pub overdue: Vec<u32>,
    pub today: Vec<u32>,
    pub upcoming: Vec<u32>,
    pub no_due: Vec<u32>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct PeCalProposalPayload {
    pub title: Option<String>,
    pub start_at: Option<String>,
    pub end_at: Option<String>,
    pub all_day: Option<bool>,
    pub location: Option<String>,
    pub calendar_name: Option<String>,
    pub list_name: Option<String>,
    pub due_at: Option<String>,
    pub notes: Option<String>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct PeCalProposalSummary {
    pub title: String,
    pub detail: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct PeCalProposalDetails {
    pub title: String,
    pub kind_label: String,
    pub date_time_text: Option<String>,
    pub calendar_name: Option<String>,
    pub location: Option<String>,
    pub notes: Option<String>,
    pub reason: Option<String>,
    pub is_all_day: bool,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct PeCalDateRange {
    pub start_epoch: f64,
    pub end_epoch: f64,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct PeCalUpdateBodyInput {
    pub title: String,
    pub calendar_name: String,
    pub calendar_color: String,
    pub location: String,
    pub location_title: String,
    pub location_lat: Option<f64>,
    pub location_lng: Option<f64>,
    pub url: String,
    pub notes: String,
    pub all_day: bool,
    pub start_epoch: f64,
    pub end_epoch: f64,
    pub timezone: String,
    pub fallback_timezone: String,
    pub original_had_coords: bool,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct PeCalUpdateBody {
    pub calendar_name: String,
    pub calendar_color: String,
    pub title: String,
    pub notes: String,
    pub location: String,
    pub location_title: String,
    pub location_lat: Option<f64>,
    pub location_lng: Option<f64>,
    pub clear_coords: Option<bool>,
    pub url: String,
    pub start_at: String,
    pub end_at: String,
    pub all_day: bool,
    pub timezone: String,
}

fn proposal_payload_to_map(p: PeCalProposalPayload) -> Map<String, Value> {
    let mut map = Map::new();
    if let Some(v) = p.title {
        map.insert("title".to_string(), Value::String(v));
    }
    if let Some(v) = p.start_at {
        map.insert("start_at".to_string(), Value::String(v));
    }
    if let Some(v) = p.end_at {
        map.insert("end_at".to_string(), Value::String(v));
    }
    if let Some(v) = p.all_day {
        map.insert("all_day".to_string(), Value::Bool(v));
    }
    if let Some(v) = p.location {
        map.insert("location".to_string(), Value::String(v));
    }
    if let Some(v) = p.calendar_name {
        map.insert("calendar_name".to_string(), Value::String(v));
    }
    if let Some(v) = p.list_name {
        map.insert("list_name".to_string(), Value::String(v));
    }
    if let Some(v) = p.due_at {
        map.insert("due_at".to_string(), Value::String(v));
    }
    if let Some(v) = p.notes {
        map.insert("notes".to_string(), Value::String(v));
    }
    map
}

fn usize_vec_to_u32(v: Vec<usize>) -> Vec<u32> {
    v.into_iter()
        .filter_map(|i| u32::try_from(i).ok())
        .collect()
}

#[uniffi::export]
pub fn pe_cal_split_occurrence_external_id(external_id: String) -> PeCalSplitOccurrence {
    let res = split_occurrence_external_id(&external_id);
    PeCalSplitOccurrence {
        base_id: res.base_id,
        occurrence_start_epoch: res.occurrence_start_epoch,
    }
}

#[uniffi::export]
pub fn pe_cal_iso_string(epoch_secs: i64) -> String {
    format_iso8601_utc(epoch_secs)
}

#[uniffi::export]
pub fn pe_cal_format_time_range(
    start_iso: String,
    end_iso: String,
    all_day: bool,
    start_tz_offset_secs: i64,
    end_tz_offset_secs: i64,
) -> String {
    format_time_range(
        &start_iso,
        &end_iso,
        all_day,
        start_tz_offset_secs,
        end_tz_offset_secs,
    )
}

#[uniffi::export]
pub fn pe_cal_group_events_by_day(events: Vec<PeCalGroupEventInput>) -> Vec<PeCalDayGroup> {
    let inputs: Vec<GroupEventInput> = events
        .into_iter()
        .map(|e| GroupEventInput {
            start_at: e.start_at,
            all_day: e.all_day,
            title: e.title,
            tz_offset_secs: e.tz_offset_secs,
        })
        .collect();
    group_events_by_day(&inputs)
        .into_iter()
        .map(|g| PeCalDayGroup {
            day_key: g.day_key,
            indices: usize_vec_to_u32(g.indices),
        })
        .collect()
}

#[uniffi::export]
pub fn pe_cal_format_day_header(
    day_key: String,
    now_epoch_secs: i64,
    now_tz_offset_secs: i64,
) -> String {
    format_day_header(&day_key, now_epoch_secs, now_tz_offset_secs)
}

#[uniffi::export]
pub fn pe_cal_parse_day_key(day_key: String) -> Option<PeCalDayKeyParts> {
    parse_day_key(&day_key).map(|(year, month, day)| PeCalDayKeyParts { year, month, day })
}

#[uniffi::export]
pub fn pe_cal_known_calendars(
    events: Vec<PeCalKnownEventInput>,
    sources: Vec<PeCalKnownSourceInput>,
) -> Vec<PeCalKnownCalendar> {
    let evs: Vec<KnownCalendarEventInput> = events
        .into_iter()
        .map(|e| KnownCalendarEventInput {
            calendar_name: e.calendar_name,
            calendar_color: e.calendar_color,
        })
        .collect();
    let srcs: Vec<KnownCalendarSourceInput> = sources
        .into_iter()
        .map(|s| KnownCalendarSourceInput {
            kind: s.kind,
            name: s.name,
            color: s.color,
        })
        .collect();
    known_calendars(&evs, &srcs)
        .into_iter()
        .map(|c| PeCalKnownCalendar {
            name: c.name,
            color: c.color,
        })
        .collect()
}

#[uniffi::export]
pub fn pe_cal_partition_reminders(
    reminders: Vec<PeCalReminderInput>,
    now_epoch: f64,
    start_of_tomorrow_epoch: f64,
) -> PeCalReminderPartition {
    let rems: Vec<ReminderPartitionInput> = reminders
        .into_iter()
        .map(|r| ReminderPartitionInput {
            due_at: r.due_at,
            priority: r.priority,
            completed: r.completed,
            title: r.title,
        })
        .collect();
    let res = partition_reminders(&rems, now_epoch, start_of_tomorrow_epoch);
    PeCalReminderPartition {
        overdue: usize_vec_to_u32(res.overdue),
        today: usize_vec_to_u32(res.today),
        upcoming: usize_vec_to_u32(res.upcoming),
        no_due: usize_vec_to_u32(res.no_due),
    }
}

#[uniffi::export]
pub fn pe_cal_proposal_summary(
    kind: String,
    payload: PeCalProposalPayload,
    reason: String,
    start_tz_offset_secs: i64,
    end_tz_offset_secs: i64,
    due_tz_offset_secs: i64,
) -> PeCalProposalSummary {
    let map = proposal_payload_to_map(payload);
    let res = proposal_summary(
        &kind,
        &map,
        &reason,
        start_tz_offset_secs,
        end_tz_offset_secs,
        due_tz_offset_secs,
    );
    PeCalProposalSummary {
        title: res.title,
        detail: res.detail,
    }
}

#[uniffi::export]
pub fn pe_cal_proposal_kind_label(kind: String) -> String {
    proposal_kind_label(&kind)
}

#[uniffi::export]
pub fn pe_cal_proposal_details(
    kind: String,
    payload: PeCalProposalPayload,
    reason: String,
    start_tz_offset_secs: i64,
    end_tz_offset_secs: i64,
    due_tz_offset_secs: i64,
) -> PeCalProposalDetails {
    let map = proposal_payload_to_map(payload);
    let res = proposal_details(
        &kind,
        &map,
        &reason,
        start_tz_offset_secs,
        end_tz_offset_secs,
        due_tz_offset_secs,
    );
    PeCalProposalDetails {
        title: res.title,
        kind_label: res.kind_label,
        date_time_text: res.date_time_text,
        calendar_name: res.calendar_name,
        location: res.location,
        notes: res.notes,
        reason: res.reason,
        is_all_day: res.is_all_day,
    }
}

#[uniffi::export]
pub fn pe_cal_adjusted_end_date(
    old_start_epoch: f64,
    new_start_epoch: f64,
    current_end_epoch: f64,
    all_day: bool,
) -> f64 {
    adjusted_end_date(old_start_epoch, new_start_epoch, current_end_epoch, all_day)
}

#[uniffi::export]
pub fn pe_cal_default_time_range(
    is_same_day: bool,
    now_hour_base_epoch: f64,
    now_minute: i64,
    now_second: i64,
    anchor_nine_am_epoch: f64,
) -> PeCalDateRange {
    let res = default_time_range(
        is_same_day,
        now_hour_base_epoch,
        now_minute,
        now_second,
        anchor_nine_am_epoch,
    );
    PeCalDateRange {
        start_epoch: res.start_epoch,
        end_epoch: res.end_epoch,
    }
}

#[uniffi::export]
pub fn pe_cal_normalize_all_day_toggle(
    all_day: bool,
    start_epoch: f64,
    end_epoch: f64,
    day_start_epoch: f64,
    next_day_epoch: f64,
    end_day_start_epoch: f64,
    nine_am_epoch: f64,
) -> PeCalDateRange {
    let res = normalize_all_day_toggle(
        all_day,
        start_epoch,
        end_epoch,
        day_start_epoch,
        next_day_epoch,
        end_day_start_epoch,
        nine_am_epoch,
    );
    PeCalDateRange {
        start_epoch: res.start_epoch,
        end_epoch: res.end_epoch,
    }
}

#[uniffi::export]
pub fn pe_cal_make_update_body(input: PeCalUpdateBodyInput) -> PeCalUpdateBody {
    let req = MakeUpdateBodyReq {
        title: input.title,
        calendar_name: input.calendar_name,
        calendar_color: input.calendar_color,
        location: input.location,
        location_title: input.location_title,
        location_lat: input.location_lat,
        location_lng: input.location_lng,
        url: input.url,
        notes: input.notes,
        all_day: input.all_day,
        start_epoch: input.start_epoch,
        end_epoch: input.end_epoch,
        timezone: input.timezone,
        fallback_timezone: input.fallback_timezone,
        original_had_coords: input.original_had_coords,
    };
    let res = make_update_body(&req);
    PeCalUpdateBody {
        calendar_name: res.calendar_name,
        calendar_color: res.calendar_color,
        title: res.title,
        notes: res.notes,
        location: res.location,
        location_title: res.location_title,
        location_lat: res.location_lat,
        location_lng: res.location_lng,
        clear_coords: res.clear_coords,
        url: res.url,
        start_at: res.start_at,
        end_at: res.end_at,
        all_day: res.all_day,
        timezone: res.timezone,
    }
}

pub fn dispatch(op: &str, input_json: &str) -> Result<String, String> {
    match op {
        "calendar.split_occurrence_external_id" => {
            let req: SplitOccReq = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let res = split_occurrence_external_id(&req.external_id);
            serde_json::to_string(&res).map_err(|e| e.to_string())
        }
        "calendar.iso_string" => {
            let req: IsoReq = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let text = format_iso8601_utc(req.epoch_secs);
            serde_json::to_string(&TextRes { text }).map_err(|e| e.to_string())
        }
        "calendar.format_time_range" => {
            let req: FormatTimeRangeReq =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let text = format_time_range(
                &req.start_iso,
                &req.end_iso,
                req.all_day,
                req.start_tz_offset_secs,
                req.end_tz_offset_secs,
            );
            serde_json::to_string(&TextRes { text }).map_err(|e| e.to_string())
        }
        "calendar.group_events_by_day" => {
            let req: GroupEventsReq =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let groups = group_events_by_day(&req.events);
            serde_json::to_string(&groups).map_err(|e| e.to_string())
        }
        "calendar.format_day_header" => {
            let req: FormatDayHeaderReq =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let text = format_day_header(&req.day_key, req.now_epoch_secs, req.now_tz_offset_secs);
            serde_json::to_string(&TextRes { text }).map_err(|e| e.to_string())
        }
        "calendar.parse_day_key" => {
            let req: ParseDayKeyReq =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let res = match parse_day_key(&req.day_key) {
                Some((year, month, day)) => ParseDayKeyRes {
                    valid: true,
                    year: Some(year),
                    month: Some(month),
                    day: Some(day),
                },
                None => ParseDayKeyRes {
                    valid: false,
                    year: None,
                    month: None,
                    day: None,
                },
            };
            serde_json::to_string(&res).map_err(|e| e.to_string())
        }
        "calendar.known_calendars" => {
            let req: KnownCalendarsReq =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let list = known_calendars(&req.events, &req.sources);
            serde_json::to_string(&list).map_err(|e| e.to_string())
        }
        "calendar.partition_reminders" => {
            let req: PartitionRemindersReq =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let res =
                partition_reminders(&req.reminders, req.now_epoch, req.start_of_tomorrow_epoch);
            serde_json::to_string(&res).map_err(|e| e.to_string())
        }
        "calendar.proposal_kind_label" => {
            let req: KindReq = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let text = proposal_kind_label(&req.kind);
            serde_json::to_string(&TextRes { text }).map_err(|e| e.to_string())
        }
        "calendar.proposal_summary" => {
            let req: ProposalReq = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let res = proposal_summary(
                &req.kind,
                &req.payload,
                &req.reason,
                req.start_tz_offset_secs,
                req.end_tz_offset_secs,
                req.due_tz_offset_secs,
            );
            serde_json::to_string(&res).map_err(|e| e.to_string())
        }
        "calendar.proposal_details" => {
            let req: ProposalReq = serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let res = proposal_details(
                &req.kind,
                &req.payload,
                &req.reason,
                req.start_tz_offset_secs,
                req.end_tz_offset_secs,
                req.due_tz_offset_secs,
            );
            serde_json::to_string(&res).map_err(|e| e.to_string())
        }
        "calendar.adjusted_end_date" => {
            let req: AdjustedEndReq =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let epoch = adjusted_end_date(
                req.old_start_epoch,
                req.new_start_epoch,
                req.current_end_epoch,
                req.all_day,
            );
            serde_json::to_string(&EpochRes { epoch }).map_err(|e| e.to_string())
        }
        "calendar.default_time_range" => {
            let req: DefaultTimeRangeReq =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let res = default_time_range(
                req.is_same_day,
                req.now_hour_base_epoch,
                req.now_minute,
                req.now_second,
                req.anchor_nine_am_epoch,
            );
            serde_json::to_string(&res).map_err(|e| e.to_string())
        }
        "calendar.normalize_all_day_toggle" => {
            let req: NormalizeAllDayReq =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let res = normalize_all_day_toggle(
                req.all_day,
                req.start_epoch,
                req.end_epoch,
                req.day_start_epoch,
                req.next_day_epoch,
                req.end_day_start_epoch,
                req.nine_am_epoch,
            );
            serde_json::to_string(&res).map_err(|e| e.to_string())
        }
        "calendar.make_update_body" => {
            let req: MakeUpdateBodyReq =
                serde_json::from_str(input_json).map_err(|e| e.to_string())?;
            let res = make_update_body(&req);
            serde_json::to_string(&res).map_err(|e| e.to_string())
        }
        _ => Err(format!("unknown calendar op: {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_occurrence_cases() {
        let s = split_occurrence_external_id("ABC-123:XYZ@1764500400");
        assert_eq!(s.base_id, "ABC-123:XYZ");
        assert_eq!(s.occurrence_start_epoch, Some(1_764_500_400));

        assert_eq!(
            split_occurrence_external_id("plain-id").occurrence_start_epoch,
            None
        );
        assert_eq!(
            split_occurrence_external_id("user@example.com").base_id,
            "user@example.com"
        );
        assert_eq!(
            split_occurrence_external_id("@123").occurrence_start_epoch,
            None
        );
    }

    #[test]
    fn format_time_range_utc_and_offset() {
        assert_eq!(
            format_time_range("2026-11-29T09:00:00Z", "2026-11-29T10:30:00Z", true, 0, 0),
            "All day"
        );
        assert_eq!(
            format_time_range("2026-11-29T09:00:00Z", "2026-11-29T10:30:00Z", false, 0, 0),
            "9:00 AM \u{2013} 10:30 AM"
        );
        assert_eq!(
            format_time_range("2026-11-29T14:15:00Z", "", false, 0, 0),
            "2:15 PM"
        );
        assert_eq!(format_time_range("", "", false, 0, 0), "\u{2014}");
        // PST (-8h): 17:00 UTC -> 9:00 AM
        assert_eq!(
            format_time_range(
                "2026-11-29T17:00:00Z",
                "2026-11-29T18:30:00Z",
                false,
                -28_800,
                -28_800
            ),
            "9:00 AM \u{2013} 10:30 AM"
        );
    }

    #[test]
    fn day_headers_and_grouping() {
        let now = parse_rfc3339("2026-11-29T12:00:00Z").unwrap() as i64;
        assert_eq!(
            format_day_header("2026-11-29", now, 0),
            "Today \u{00B7} Sun, Nov 29"
        );
        assert_eq!(
            format_day_header("2026-11-30", now, 0),
            "Tomorrow \u{00B7} Mon, Nov 30"
        );
        assert_eq!(
            format_day_header("2026-11-28", now, 0),
            "Yesterday \u{00B7} Sat, Nov 28"
        );
        assert_eq!(format_day_header("2026-12-03", now, 0), "Thu, Dec 3");

        let grouped = group_events_by_day(&[
            GroupEventInput {
                start_at: "2026-11-29T15:00:00Z".to_string(),
                all_day: false,
                title: "Afternoon".to_string(),
                tz_offset_secs: 0,
            },
            GroupEventInput {
                start_at: "2026-11-29T00:00:00Z".to_string(),
                all_day: true,
                title: "Offsite".to_string(),
                tz_offset_secs: 0,
            },
            GroupEventInput {
                start_at: "2026-11-29T09:00:00Z".to_string(),
                all_day: false,
                title: "Standup".to_string(),
                tz_offset_secs: 0,
            },
        ]);
        assert_eq!(grouped.len(), 1);
        assert_eq!(grouped[0].day_key, "2026-11-29");
        assert_eq!(grouped[0].indices, vec![1, 2, 0]);
    }

    #[test]
    fn proposal_summary_and_details() {
        let mut payload = Map::new();
        payload.insert("title".to_string(), Value::String("Roadmap".to_string()));
        payload.insert(
            "start_at".to_string(),
            Value::String("2026-12-06T14:00:00Z".to_string()),
        );
        payload.insert(
            "end_at".to_string(),
            Value::String("2026-12-06T15:30:00Z".to_string()),
        );
        payload.insert("all_day".to_string(), Value::Bool(false));
        payload.insert(
            "calendar_name".to_string(),
            Value::String("Work".to_string()),
        );

        let det = proposal_details("create_event", &payload, "In chat", 0, 0, 0);
        assert_eq!(det.title, "Roadmap");
        assert_eq!(det.kind_label, "New Event");
        assert_eq!(
            det.date_time_text.as_deref(),
            Some("Sun, Dec 6 \u{00B7} 2:00 PM \u{2013} 3:30 PM")
        );
        assert_eq!(det.calendar_name.as_deref(), Some("Work"));
        assert_eq!(det.reason.as_deref(), Some("In chat"));

        let sum = proposal_summary("create_event", &payload, "In chat", 0, 0, 0);
        assert!(
            sum.detail
                .contains("Dec 6 \u{00B7} 2:00 PM \u{2013} 3:30 PM")
        );
    }

    #[test]
    fn known_calendars_and_reminders_partition() {
        let known = known_calendars(
            &[
                KnownCalendarEventInput {
                    calendar_name: "Work".to_string(),
                    calendar_color: "#10B981".to_string(),
                },
                KnownCalendarEventInput {
                    calendar_name: "work".to_string(),
                    calendar_color: "#EF4444".to_string(),
                },
            ],
            &[
                KnownCalendarSourceInput {
                    kind: "caldav".to_string(),
                    name: "Family".to_string(),
                    color: "#F59E0B".to_string(),
                },
                KnownCalendarSourceInput {
                    kind: "eventkit".to_string(),
                    name: "Apple".to_string(),
                    color: "#6366F1".to_string(),
                },
            ],
        );
        assert_eq!(known.len(), 2);
        assert_eq!(known[0].name, "Family");
        assert_eq!(known[1].name, "Work");
        assert_eq!(known[1].color, "#10B981");

        let now = parse_rfc3339("2026-11-29T14:00:00Z").unwrap();
        let tomorrow = parse_rfc3339("2026-11-30T00:00:00Z").unwrap();
        let part = partition_reminders(
            &[
                ReminderPartitionInput {
                    due_at: Some("2026-11-29T10:00:00Z".to_string()),
                    priority: 5,
                    completed: false,
                    title: "Dentist".to_string(),
                },
                ReminderPartitionInput {
                    due_at: None,
                    priority: 0,
                    completed: false,
                    title: "Desk".to_string(),
                },
                ReminderPartitionInput {
                    due_at: None,
                    priority: 1,
                    completed: false,
                    title: "Passport".to_string(),
                },
            ],
            now,
            tomorrow,
        );
        assert_eq!(part.overdue, vec![0]);
        assert_eq!(part.no_due, vec![2, 1]);
    }
}
