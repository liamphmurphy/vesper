//! Google API 429 quota details (`google.rpc.QuotaFailure` / `RetryInfo`) and
//! midnight Pacific reset calculation.
//! Ported from `server/internal/media/providers/gemini/quota.go`.

use std::time::Duration;

use chrono::{DateTime, NaiveTime, TimeZone, Utc};
use chrono_tz::America::Los_Angeles;
use serde_json::Value;

/// What a Google API 429 says about the quota that ran out.
#[derive(Debug, Clone, Default)]
pub(crate) struct GoogleQuota {
    pub(crate) daily: bool,
    pub(crate) per_minute: bool,
    pub(crate) limit: String,
    pub(crate) model: String,
    pub(crate) retry_delay: Duration,
}

pub(crate) fn parse_quota_details(details: &[Value]) -> GoogleQuota {
    let mut q = GoogleQuota::default();
    for d in details {
        let Some(t) = d.get("@type").and_then(Value::as_str) else {
            continue;
        };
        if t.ends_with("google.rpc.QuotaFailure") {
            if let Some(violations) = d.get("violations").and_then(Value::as_array) {
                for v in violations {
                    let Some(id) = v.get("quotaId").and_then(Value::as_str) else {
                        continue;
                    };
                    if id.contains("PerDay") {
                        q.daily = true;
                    } else if id.contains("PerMinute") {
                        q.per_minute = true;
                    } else {
                        continue;
                    }
                    if let Some(limit) = v.get("quotaValue").and_then(Value::as_str) {
                        q.limit = limit.to_owned();
                    }
                    if let Some(model) = v
                        .get("quotaDimensions")
                        .and_then(|dims| dims.get("model"))
                        .and_then(Value::as_str)
                    {
                        q.model = model.to_owned();
                    }
                }
            }
        } else if t.ends_with("google.rpc.RetryInfo")
            && let Some(s) = d.get("retryDelay").and_then(Value::as_str)
            && let Some(delay) = parse_google_duration(s)
            && !delay.is_zero()
        {
            let secs = delay.as_secs_f64().ceil() as u64;
            q.retry_delay = Duration::from_secs(secs);
        }
    }
    q
}

/// Parses a protobuf JSON duration like `"12s"` or `"12.4s"`.
fn parse_google_duration(s: &str) -> Option<Duration> {
    let s = s.trim();
    if let Some(secs_str) = s.strip_suffix('s')
        && let Ok(secs) = secs_str.parse::<f64>()
        && secs.is_finite()
        && secs > 0.0
    {
        return Some(Duration::from_secs_f64(secs));
    }
    None
}

/// How long until Gemini's per-day quotas reset (midnight America/Los_Angeles).
pub(crate) fn until_daily_reset(now: DateTime<Utc>) -> Duration {
    let local = now.with_timezone(&Los_Angeles);
    let next_date = local
        .date_naive()
        .succ_opt()
        .unwrap_or_else(|| local.date_naive());
    let midnight = next_date.and_time(NaiveTime::MIN);
    let reset_at = Los_Angeles
        .from_local_datetime(&midnight)
        .earliest()
        .or_else(|| Los_Angeles.from_local_datetime(&midnight).latest());
    match reset_at {
        Some(target) => {
            let diff = target.signed_duration_since(local);
            diff.to_std().unwrap_or(Duration::from_secs(60))
        }
        None => Duration::from_secs(3600),
    }
}

impl GoogleQuota {
    pub(crate) fn message(&self) -> String {
        let mut what = if !self.limit.is_empty() {
            format!("Gemini's daily limit of {} requests", self.limit)
        } else {
            "Gemini's daily request limit".to_owned()
        };
        if !self.model.is_empty() {
            what.push_str(" for ");
            what.push_str(&self.model);
        }
        if self.daily {
            return format!("{what} is used up. It resets at midnight Pacific time.");
        }
        if !self.retry_delay.is_zero() {
            return format!(
                "Gemini's per-minute request limit was reached; try again in {}s.",
                self.retry_delay.as_secs()
            );
        }
        "Gemini's per-minute request limit was reached; try again shortly.".to_owned()
    }
}
