//! Security boundaries for the Messaging Bridge: secret scrubbing, sender
//! normalization, allowlist checks, quiet hours, and alert coalescing.
//! Ported from `server/internal/msgbridge/security.go`.

use std::sync::Mutex;
use std::time::Duration;

use chrono::{DateTime, Timelike, Utc};
pub use vesper_core::secretscan::scrub_secrets;

use super::bridge::{AlertPayload, format_alert_text};

/// Canonicalizes phone numbers (E.164), Apple IDs, or Signal UUIDs.
pub fn normalize_sender(s: &str) -> String {
    let trimmed = s.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.contains('@') {
        return trimmed;
    }
    let is_phone = trimmed.starts_with('+');
    let mut out = String::with_capacity(trimmed.len());
    for (i, ch) in trimmed.chars().enumerate() {
        if ch == '+' && i == 0 {
            out.push(ch);
        } else if ch.is_ascii_digit() {
            out.push(ch);
        } else if !is_phone && (('a'..='f').contains(&ch) || ch == '-') {
            out.push(ch);
        }
    }
    out
}

/// Reports whether `sender` matches an exact normalized entry in `allowlist`.
pub fn is_allowlisted<S: AsRef<str>>(sender: &str, allowlist: &[S]) -> bool {
    let norm = normalize_sender(sender);
    if norm.is_empty() {
        return false;
    }
    allowlist
        .iter()
        .any(|allowed| normalize_sender(allowed.as_ref()) == norm)
}

/// Checks whether `now` (HH:MM in local/UTC time of the timestamp) falls within
/// `[start_hhmm, end_hhmm)`. Supports overnight windows such as `22:00` -> `07:00`.
pub fn in_quiet_hours(now: DateTime<Utc>, start_hhmm: &str, end_hhmm: &str) -> bool {
    let (Some(start_min), Some(end_min)) = (parse_hhmm(start_hhmm), parse_hhmm(end_hhmm)) else {
        return false;
    };
    if start_min == end_min {
        return false;
    }
    let cur = now.hour() * 60 + now.minute();
    if start_min < end_min {
        cur >= start_min && cur < end_min
    } else {
        cur >= start_min || cur < end_min
    }
}

fn parse_hhmm(s: &str) -> Option<u32> {
    let trimmed = s.trim();
    let (h_str, m_str) = trimmed.split_once(':')?;
    let h: u32 = h_str.trim().parse().ok()?;
    let m: u32 = m_str.trim().parse().ok()?;
    if h > 23 || m > 59 {
        return None;
    }
    Some(h * 60 + m)
}

struct CoalescerState {
    pending: Vec<AlertPayload>,
    last_at: Option<DateTime<Utc>>,
}

/// Batches bursty alerts within a window into a single digest message.
pub struct Coalescer {
    window: Duration,
    state: Mutex<CoalescerState>,
}

impl Coalescer {
    pub fn new(window: Duration) -> Self {
        let window = if window.is_zero() {
            Duration::from_secs(45)
        } else {
            window
        };
        Self {
            window,
            state: Mutex::new(CoalescerState {
                pending: Vec::new(),
                last_at: None,
            }),
        }
    }

    /// Enqueues an alert.
    pub fn add(&self, payload: AlertPayload, now: DateTime<Utc>) {
        let Ok(mut st) = self.state.lock() else {
            return;
        };
        if st.pending.is_empty() {
            st.last_at = Some(now);
        }
        st.pending.push(payload);
    }

    /// Returns a coalesced [`AlertPayload`] if the window has elapsed (or `force` is true).
    pub fn flush(&self, now: DateTime<Utc>, force: bool) -> Option<AlertPayload> {
        let Ok(mut st) = self.state.lock() else {
            return None;
        };
        if st.pending.is_empty() {
            return None;
        }
        if !force
            && let Some(last_at) = st.last_at
            && let Ok(elapsed) = (now - last_at).to_std()
            && elapsed < self.window
        {
            return None;
        }
        let items = std::mem::take(&mut st.pending);
        st.last_at = None;
        if items.len() == 1 {
            return items.into_iter().next();
        }
        let recipient = items
            .first()
            .map(|it| it.recipient.clone())
            .unwrap_or_default();
        let count = items.len();
        let lines: Vec<String> = items
            .iter()
            .map(|it| format!("• {}", format_alert_text(it)))
            .collect();
        Some(AlertPayload {
            recipient,
            title: format!("Vesper ({count} updates)"),
            body: lines.join("\n"),
            triage_code: String::new(),
            high_risk: false,
        })
    }
}
