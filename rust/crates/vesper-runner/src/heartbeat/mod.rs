//! The Heartbeat Digest: aggregates actionable signals (Needs You, mail, PR
//! reviews, FSRS cards, calendar), scores their urgency and interrupts the
//! person only past a threshold and outside quiet hours. Port of
//! `server/internal/heartbeat/service.go`.

mod quiet;
mod service;
pub mod store;

use chrono::{DateTime, NaiveDate, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub use service::{Clock, Notifier, Service};

/// How the Heartbeat Digest aggregates signals and decides whether urgency is
/// high enough to interrupt the person. Missing JSON fields take Go's zero
/// values.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub workspace_id: Uuid,
    pub enabled: bool,
    pub interval_minutes: i32,
    pub urgency_threshold: i32,
    pub include_needs_you: bool,
    pub include_mail: bool,
    pub include_pr_checks: bool,
    pub include_fsrs: bool,
    pub include_calendar: bool,
    pub notify_bridge: bool,
    pub quiet_hours_enabled: bool,
    pub quiet_hours_start: String,
    pub quiet_hours_end: String,
    pub updated_at: DateTime<Utc>,
}

impl Default for Config {
    /// Go's zero `Config` (not [`Config::defaults`]).
    fn default() -> Self {
        Self {
            workspace_id: Uuid::nil(),
            enabled: false,
            interval_minutes: 0,
            urgency_threshold: 0,
            include_needs_you: false,
            include_mail: false,
            include_pr_checks: false,
            include_fsrs: false,
            include_calendar: false,
            notify_bridge: false,
            quiet_hours_enabled: false,
            quiet_hours_start: String::new(),
            quiet_hours_end: String::new(),
            updated_at: go_zero_time(),
        }
    }
}

impl Config {
    /// Sensible low-noise defaults (Go's `DefaultConfig`).
    pub fn defaults(workspace_id: Uuid) -> Self {
        Self {
            workspace_id,
            enabled: true,
            interval_minutes: 60,
            urgency_threshold: 60,
            include_needs_you: true,
            include_mail: true,
            include_pr_checks: true,
            include_fsrs: true,
            include_calendar: true,
            notify_bridge: true,
            quiet_hours_enabled: true,
            quiet_hours_start: "22:00".to_owned(),
            quiet_hours_end: "07:00".to_owned(),
            updated_at: go_zero_time(),
        }
    }
}

/// Go's zero `time.Time`, which a config not yet saved reports.
fn go_zero_time() -> DateTime<Utc> {
    NaiveDate::from_ymd_opt(1, 1, 1)
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .map(|t| t.and_utc())
        .unwrap_or(DateTime::<Utc>::MIN_UTC)
}

/// One actionable feed item included in a Heartbeat pass.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Signal {
    /// `needs_you`, `mail`, `pr_checks`, `fsrs` or `calendar`.
    pub source: String,
    pub title: String,
    pub detail: String,
    /// 0–100 contribution.
    pub urgency: i32,
    pub count: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub action_url: String,
}

/// The persisted output of a single Heartbeat evaluation pass.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Digest {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub urgency_score: i32,
    pub threshold: i32,
    pub interrupted: bool,
    pub summary: String,
    pub signals: Vec<Signal>,
    pub created_at: DateTime<Utc>,
}

/// A bounded 0–100 composite urgency score (capped above only, as in Go)
/// and a concise human summary of `signals`.
pub fn score_signals(signals: &[Signal]) -> (i32, String) {
    if signals.is_empty() {
        return (
            0,
            "All quiet — nothing crosses the urgency threshold.".to_owned(),
        );
    }
    let total: i64 = signals.iter().map(|s| i64::from(s.urgency)).sum();
    let summary = signals
        .iter()
        .map(|s| s.title.as_str())
        .collect::<Vec<_>>()
        .join(" · ");
    (i32::try_from(total.min(100)).unwrap_or(i32::MIN), summary)
}

/// Whether a digest should alert the person, by score, threshold and quiet
/// hours. Quiet hours are read on `now`'s own wall clock, so pass a time in
/// the person's zone.
pub fn should_interrupt<Tz: TimeZone>(score: i32, cfg: &Config, now: &DateTime<Tz>) -> bool {
    if score < cfg.urgency_threshold {
        return false;
    }
    !(cfg.quiet_hours_enabled
        && quiet::in_quiet_hours(now, &cfg.quiet_hours_start, &cfg.quiet_hours_end))
}

#[cfg(test)]
mod tests {
    use chrono::{FixedOffset, Local, Offset};

    use super::*;

    fn signal(source: &str, title: &str, urgency: i32) -> Signal {
        Signal {
            source: source.into(),
            title: title.into(),
            urgency,
            ..Signal::default()
        }
    }

    #[test]
    fn score_and_threshold_interruption() {
        let mut cfg = Config::defaults(Uuid::new_v4());
        cfg.urgency_threshold = 60;
        cfg.quiet_hours_enabled = true;
        cfg.quiet_hours_start = "22:00".into();
        cfg.quiet_hours_end = "07:00".into();

        let daytime = Utc.with_ymd_and_hms(2026, 12, 3, 14, 0, 0).unwrap();
        let nighttime = Utc.with_ymd_and_hms(2026, 12, 3, 23, 30, 0).unwrap();

        let (low, _) = score_signals(&[signal("fsrs", "3 due FSRS cards", 15)]);
        assert!(!should_interrupt(low, &cfg, &daytime));

        let (high, summary) = score_signals(&[
            signal("needs_you", "2 Needs You items", 50),
            signal("calendar", "1 meeting in 30m", 40),
        ]);
        assert_eq!(high, 90);
        assert_eq!(summary, "2 Needs You items · 1 meeting in 30m");
        assert!(should_interrupt(high, &cfg, &daytime));
        assert!(!should_interrupt(high, &cfg, &nighttime));
    }

    #[test]
    fn score_caps_at_100() {
        let (s, _) = score_signals(&[signal("a", "a", 70), signal("b", "b", 70)]);
        assert_eq!(s, 100);
        assert_eq!(score_signals(&[]).0, 0);
    }

    #[test]
    fn quiet_hours_respect_local_timezone() {
        // The default clock is the host's local time, not UTC.
        let svc = Service::new(None, None);
        let now = (svc.now)();
        assert_eq!(
            now.offset().fix(),
            Local.offset_from_utc_datetime(&now.naive_utc()).fix()
        );

        let pdt = FixedOffset::west_opt(7 * 3600).unwrap();

        // 23:00 local (-07:00) == 06:00 UTC: with quiet hours 22:00-05:30,
        // local 23:00 is suppressed even though UTC 06:00 is daytime.
        let mut early_end = Config::defaults(Uuid::new_v4());
        early_end.quiet_hours_start = "22:00".into();
        early_end.quiet_hours_end = "05:30".into();
        let local2300 = pdt.with_ymd_and_hms(2026, 12, 3, 23, 0, 0).unwrap();
        assert!(!should_interrupt(90, &early_end, &local2300));
        assert!(should_interrupt(
            90,
            &early_end,
            &local2300.with_timezone(&Utc)
        ));

        // 16:00 local (-07:00) == 23:00 UTC: interrupts in local time.
        let defaults = Config::defaults(Uuid::new_v4());
        let local1600 = pdt.with_ymd_and_hms(2026, 12, 3, 16, 0, 0).unwrap();
        assert!(should_interrupt(90, &defaults, &local1600));
        assert!(!should_interrupt(
            90,
            &defaults,
            &local1600.with_timezone(&Utc)
        ));

        // 00:30 local (-07:00) == 07:30 UTC: suppressed in local time.
        let local0030 = pdt.with_ymd_and_hms(2026, 12, 4, 0, 30, 0).unwrap();
        assert!(!should_interrupt(90, &defaults, &local0030));
        assert!(should_interrupt(
            90,
            &defaults,
            &local0030.with_timezone(&Utc)
        ));
    }

    #[test]
    fn json_shapes() {
        let cfg: Config =
            serde_json::from_str(r#"{"enabled":true,"urgency_threshold":75}"#).unwrap();
        assert!(cfg.enabled && cfg.urgency_threshold == 75 && cfg.interval_minutes == 0);
        let v = serde_json::to_value(Config::defaults(Uuid::nil())).unwrap();
        assert_eq!(v["updated_at"], "0001-01-01T00:00:00Z");
        assert_eq!(v["quiet_hours_start"], "22:00");
        let s = serde_json::to_value(signal("mail", "t", 1)).unwrap();
        assert!(s.get("action_url").is_none(), "{s}");
    }
}
