//! Call proximity detection, 30-minute deduplication, ±10-minute Calendar event matching,
//! and recorder deep-link builder (`CallDetectorWatcher.swift`).

use std::collections::HashSet;

const DEDUP_WINDOW_SECS: f64 = 30.0 * 60.0;
const CALENDAR_WINDOW_SECS: f64 = 10.0 * 60.0;

const MEETING_APPS: [(&str, &str); 6] = [
    ("us.zoom.xos", "Zoom"),
    ("com.microsoft.teams2", "Microsoft Teams"),
    ("com.microsoft.teams", "Microsoft Teams"),
    ("com.apple.FaceTime", "FaceTime"),
    ("com.cisco.webexmeetingsapp", "Webex"),
    ("com.tinyspeck.slackmacgap", "Slack"),
];

/// Recognized video/audio meeting application.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShCallMeetingApp {
    pub bundle_id: String,
    pub display_name: String,
}

/// Start/end epoch window for querying nearby Calendar events (±10 minutes).
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct ShCallTimeWindow {
    pub start_epoch_secs: f64,
    pub end_epoch_secs: f64,
}

/// Candidate Calendar event returned for the ±10-minute window.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ShCallCalendarCandidate {
    pub id: String,
    pub title: String,
    pub start_epoch_secs: Option<f64>,
    pub all_day: bool,
    pub status: String,
}

/// Dedup entry tracking when a call key was last prompted.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ShCallDedupEntry {
    pub key: String,
    pub prompted_at_epoch_secs: f64,
}

/// Result of evaluating a call-detector poll tick.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct ShCallEvaluation {
    pub should_prompt: bool,
    pub clear_active_call: bool,
    pub matched_app: Option<ShCallMeetingApp>,
    pub matched_event_id: Option<String>,
    pub suggested_title: String,
    pub dedup_key: String,
    pub updated_dedup_entries: Vec<ShCallDedupEntry>,
}

/// Returns the highest-priority recognized meeting app currently running, if any.
#[uniffi::export]
pub fn sh_call_detect_meeting_app(running_bundle_ids: Vec<String>) -> Option<ShCallMeetingApp> {
    let running: HashSet<&str> = running_bundle_ids.iter().map(String::as_str).collect();
    for (bundle_id, display_name) in MEETING_APPS {
        if running.contains(bundle_id) {
            return Some(ShCallMeetingApp {
                bundle_id: bundle_id.to_string(),
                display_name: display_name.to_string(),
            });
        }
    }
    None
}

/// Returns the ±10-minute Calendar query window around `now_epoch_secs`.
#[uniffi::export]
pub fn sh_call_calendar_window(now_epoch_secs: f64) -> ShCallTimeWindow {
    ShCallTimeWindow {
        start_epoch_secs: now_epoch_secs - CALENDAR_WINDOW_SECS,
        end_epoch_secs: now_epoch_secs + CALENDAR_WINDOW_SECS,
    }
}

/// Evaluates meeting app presence, mic state, 30-minute dedup pruning/checking, and
/// ±10-minute Calendar event matching.
#[uniffi::export]
pub fn sh_call_evaluate(
    running_bundle_ids: Vec<String>,
    mic_running: bool,
    now_epoch_secs: f64,
    candidates: Vec<ShCallCalendarCandidate>,
    dedup_entries: Vec<ShCallDedupEntry>,
) -> ShCallEvaluation {
    let mut active_dedup: Vec<ShCallDedupEntry> = dedup_entries
        .into_iter()
        .filter(|entry| (now_epoch_secs - entry.prompted_at_epoch_secs) < DEDUP_WINDOW_SECS)
        .collect();

    let Some(app) = sh_call_detect_meeting_app(running_bundle_ids) else {
        return ShCallEvaluation {
            should_prompt: false,
            clear_active_call: true,
            matched_app: None,
            matched_event_id: None,
            suggested_title: String::new(),
            dedup_key: String::new(),
            updated_dedup_entries: active_dedup,
        };
    };

    if !mic_running {
        return ShCallEvaluation {
            should_prompt: false,
            clear_active_call: true,
            matched_app: Some(app),
            matched_event_id: None,
            suggested_title: String::new(),
            dedup_key: String::new(),
            updated_dedup_entries: active_dedup,
        };
    }

    // Prefer non-all-day, non-cancelled events closest to `now_epoch_secs`.
    let matched_event = candidates
        .iter()
        .filter(|event| !event.all_day && !event.status.eq_ignore_ascii_case("cancelled"))
        .min_by(|lhs, rhs| {
            let ld = lhs
                .start_epoch_secs
                .map_or(f64::INFINITY, |t| (t - now_epoch_secs).abs());
            let rd = rhs
                .start_epoch_secs
                .map_or(f64::INFINITY, |t| (t - now_epoch_secs).abs());
            ld.total_cmp(&rd)
        });

    let event_id = matched_event.map(|e| e.id.clone());
    let dedup_key = format!("{}|{}", app.display_name, event_id.as_deref().unwrap_or(""));

    let already_prompted = active_dedup.iter().any(|entry| {
        entry.key == dedup_key
            && (now_epoch_secs - entry.prompted_at_epoch_secs) < DEDUP_WINDOW_SECS
    });

    if already_prompted {
        return ShCallEvaluation {
            should_prompt: false,
            clear_active_call: false,
            matched_app: Some(app),
            matched_event_id: event_id,
            suggested_title: String::new(),
            dedup_key,
            updated_dedup_entries: active_dedup,
        };
    }

    let suggested_title = matched_event
        .map(|e| e.title.trim())
        .filter(|t| !t.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| format!("{} Call", app.display_name));

    active_dedup.retain(|entry| entry.key != dedup_key);
    active_dedup.push(ShCallDedupEntry {
        key: dedup_key.clone(),
        prompted_at_epoch_secs: now_epoch_secs,
    });

    ShCallEvaluation {
        should_prompt: true,
        clear_active_call: false,
        matched_app: Some(app),
        matched_event_id: event_id,
        suggested_title,
        dedup_key,
        updated_dedup_entries: active_dedup,
    }
}

fn percent_encode_query_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        let unreserved = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~');
        if unreserved {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Builds a deep-link route into `/recorder` that pre-fills title + Calendar event link and
/// triggers recording automatically.
#[uniffi::export]
pub fn sh_call_recorder_href(suggested_title: String, calendar_event_id: Option<String>) -> String {
    let mut params = vec![format!(
        "auto_title={}",
        percent_encode_query_value(&suggested_title)
    )];
    if let Some(event_id) = calendar_event_id
        && !event_id.is_empty()
    {
        params.push(format!(
            "calendar_event_id={}",
            percent_encode_query_value(&event_id)
        ));
    }
    params.push("auto_start=1".to_string());
    format!("/recorder?{}", params.join("&"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_priority_meeting_app() {
        let app = sh_call_detect_meeting_app(vec![
            "com.tinyspeck.slackmacgap".into(),
            "us.zoom.xos".into(),
        ]);
        assert_eq!(
            app,
            Some(ShCallMeetingApp {
                bundle_id: "us.zoom.xos".into(),
                display_name: "Zoom".into(),
            })
        );
    }

    #[test]
    fn evaluates_calendar_match_and_30m_dedup() {
        let now = 10_000.0;
        let candidates = vec![
            ShCallCalendarCandidate {
                id: "allday".into(),
                title: "Holiday".into(),
                start_epoch_secs: Some(now),
                all_day: true,
                status: "confirmed".into(),
            },
            ShCallCalendarCandidate {
                id: "cancelled".into(),
                title: "Cancelled Sync".into(),
                start_epoch_secs: Some(now + 10.0),
                all_day: false,
                status: "CANCELLED".into(),
            },
            ShCallCalendarCandidate {
                id: "far".into(),
                title: "Later".into(),
                start_epoch_secs: Some(now + 400.0),
                all_day: false,
                status: "confirmed".into(),
            },
            ShCallCalendarCandidate {
                id: "near".into(),
                title: "  Design Review ".into(),
                start_epoch_secs: Some(now - 60.0),
                all_day: false,
                status: "confirmed".into(),
            },
        ];

        let first = sh_call_evaluate(
            vec!["us.zoom.xos".into()],
            true,
            now,
            candidates.clone(),
            vec![],
        );
        assert!(first.should_prompt);
        assert_eq!(first.matched_event_id.as_deref(), Some("near"));
        assert_eq!(first.suggested_title, "Design Review");
        assert_eq!(first.dedup_key, "Zoom|near");

        // Within 30 minutes for the same event -> suppressed.
        let second = sh_call_evaluate(
            vec!["us.zoom.xos".into()],
            true,
            now + 60.0,
            candidates.clone(),
            first.updated_dedup_entries.clone(),
        );
        assert!(!second.should_prompt);
        assert!(!second.clear_active_call);

        // After 30 minutes -> prompts again.
        let third = sh_call_evaluate(
            vec!["us.zoom.xos".into()],
            true,
            now + 1801.0,
            candidates,
            second.updated_dedup_entries,
        );
        assert!(third.should_prompt);
    }

    #[test]
    fn builds_recorder_href_with_encoding() {
        let href = sh_call_recorder_href("Q4 Sync & Plan".into(), Some("evt/1".into()));
        assert_eq!(
            href,
            "/recorder?auto_title=Q4%20Sync%20%26%20Plan&calendar_event_id=evt%2F1&auto_start=1"
        );
        let no_evt = sh_call_recorder_href("Zoom Call".into(), None);
        assert_eq!(no_evt, "/recorder?auto_title=Zoom%20Call&auto_start=1");
    }
}
