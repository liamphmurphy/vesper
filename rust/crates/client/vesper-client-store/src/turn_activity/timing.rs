//! Timestamp parsing, split-phase turn timing, liveness evaluation, and duration formatting.

use super::fold::TaTurnOutcome;

pub const DEFAULT_AMBER_SECONDS: i64 = 90;
pub const DEFAULT_RED_SECONDS: i64 = 300;
pub const LONG_TURN_USAGE_REFRESH_INTERVAL_MS: i64 = 60_000;

/// Coarse timing phase of a turn, used to reset the live timer across transitions and
/// accumulate pure thinking time separately from tool execution and reply streaming.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum TaTurnTimingPhase {
    Thinking,
    Tool,
    WritingReply,
}

/// Two-tier heartbeat liveness state derived from real command output timestamps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, uniffi::Enum)]
pub enum TaGateLiveness {
    Active { seconds_ago: i64 },
    QuietAmber { seconds_ago: i64 },
    StuckRed { seconds_ago: i64 },
}

#[uniffi::export]
impl TaGateLiveness {
    pub fn seconds_ago(&self) -> i64 {
        match *self {
            Self::Active { seconds_ago }
            | Self::QuietAmber { seconds_ago }
            | Self::StuckRed { seconds_ago } => seconds_ago,
        }
    }

    pub fn is_quiet(&self) -> bool {
        !matches!(self, Self::Active { .. })
    }

    pub fn is_stuck(&self) -> bool {
        matches!(self, Self::StuckRed { .. })
    }

    pub fn badge_label(&self) -> String {
        liveness_badge_label(*self)
    }
}

pub fn evaluate_liveness(
    last_activity_epoch: Option<f64>,
    now_epoch: f64,
    amber_seconds: i64,
    red_seconds: i64,
) -> Option<TaGateLiveness> {
    let last = last_activity_epoch?;
    if last <= 0.0 || !last.is_finite() {
        return None;
    }
    let ago = ((now_epoch - last).floor() as i64).max(0);
    if ago >= red_seconds {
        Some(TaGateLiveness::StuckRed { seconds_ago: ago })
    } else if ago >= amber_seconds {
        Some(TaGateLiveness::QuietAmber { seconds_ago: ago })
    } else {
        Some(TaGateLiveness::Active { seconds_ago: ago })
    }
}

pub fn liveness_badge_label(liveness: TaGateLiveness) -> String {
    let seconds_ago = liveness.seconds_ago();
    let span = format_span(seconds_ago * 1000);
    match liveness {
        TaGateLiveness::Active { .. } => {
            if seconds_ago <= 2 {
                "Active · live".to_string()
            } else {
                format!("Active · output {span} ago")
            }
        }
        TaGateLiveness::QuietAmber { .. } => format!("Quiet {span} · still running"),
        TaGateLiveness::StuckRed { .. } => format!("Quiet {span} · may be stuck"),
    }
}

/// Formats a millisecond span as `"42s"`, `"2m 14s"`, or `"1h 05m"`.
pub fn format_span(ms: i64) -> String {
    let s = ms.max(0) / 1000;
    if s < 60 {
        return format!("{s}s");
    }
    let m = s / 60;
    if m < 60 {
        return format!("{m}m {:02}s", s % 60);
    }
    format!("{}h {:02}m", m / 60, m % 60)
}

/// Formats a USD cost as `"< $0.001"`, `"$0.042"`, or `"$1.25"`.
pub fn reply_cost(cost: Option<f64>) -> Option<String> {
    let cost = cost?;
    if !cost.is_finite() || cost <= 0.0 {
        return None;
    }
    if cost < 0.001 {
        return Some("< $0.001".to_string());
    }
    if cost < 1.0 {
        Some(format!("${cost:.3}"))
    } else {
        Some(format!("${cost:.2}"))
    }
}

/// Summary line for a finished working card ("Worked for 2m 14s · Thought for 32s · 7 steps").
pub fn finished_summary(
    outcome: TaTurnOutcome,
    step_count: i64,
    duration_ms: Option<i64>,
    thinking_duration_ms: Option<i64>,
) -> String {
    let verb = match outcome {
        TaTurnOutcome::Done => "Worked for",
        TaTurnOutcome::Failed => "Failed after",
        TaTurnOutcome::Stopped => "Stopped after",
    };
    let lead = match duration_ms {
        Some(ms) if ms >= 1000 => format!("{verb} {}", format_span(ms)),
        _ => verb.split(' ').next().unwrap_or(verb).to_string(),
    };
    let mut parts = vec![lead];
    if let Some(thinking) = thinking_duration_ms
        && thinking >= 1000
    {
        parts.push(format!("Thought for {}", format_span(thinking)));
    }
    let noun = if step_count == 1 { "step" } else { "steps" };
    parts.push(format!("{step_count} {noun}"));
    parts.join(" · ")
}

/// Delay (ms) before the first mid-turn usage/quota refresh should fire for a running turn.
pub fn long_turn_usage_refresh_delay_ms(
    since_epoch_ms: Option<i64>,
    now_epoch_ms: i64,
    interval_ms: i64,
) -> i64 {
    if interval_ms <= 0 {
        return 0;
    }
    let Some(since) = since_epoch_ms else {
        return interval_ms;
    };
    let elapsed = (now_epoch_ms - since).max(0);
    if elapsed < interval_ms {
        interval_ms - elapsed
    } else {
        0
    }
}

/// Tracks split-phase timing transitions across a turn's event stream.
#[derive(Debug, Clone, Default)]
pub struct TimingTracker {
    pub timing_phase: Option<TaTurnTimingPhase>,
    pub phase_start: Option<f64>,
    pub closed_thinking_ms: i64,
}

impl TimingTracker {
    pub fn new(since_epoch: Option<f64>) -> Self {
        match since_epoch {
            Some(epoch) => Self {
                timing_phase: Some(TaTurnTimingPhase::Thinking),
                phase_start: Some(epoch),
                closed_thinking_ms: 0,
            },
            None => Self::default(),
        }
    }

    pub fn ensure_started(&mut self, at: f64) {
        if self.timing_phase.is_none() {
            self.timing_phase = Some(TaTurnTimingPhase::Thinking);
            self.phase_start = Some(at);
        }
    }

    pub fn transition(&mut self, next: TaTurnTimingPhase, at: f64, reset_if_same: bool) {
        let Some(current) = self.timing_phase else {
            self.timing_phase = Some(next);
            self.phase_start = Some(at);
            return;
        };
        if current == next {
            if reset_if_same {
                self.phase_start = Some(at);
            }
            return;
        }
        if current == TaTurnTimingPhase::Thinking
            && let Some(start) = self.phase_start
        {
            self.closed_thinking_ms += (((at - start) * 1000.0).round() as i64).max(0);
        }
        self.timing_phase = Some(next);
        self.phase_start = Some(at);
    }
}

/// Parses an RFC 3339 timestamp into seconds since 1970-01-01T00:00:00Z, or `0.0` if unparsable.
/// Mirrors `APIDate.epoch` (truncating fractional seconds to milliseconds).
pub fn parse_epoch(raw: Option<&str>) -> f64 {
    let Some(s) = raw else { return 0.0 };
    parse_rfc3339(s).unwrap_or(0.0)
}

pub fn parse_rfc3339(s: &str) -> Option<f64> {
    let b = s.as_bytes();
    if b.len() < 20 {
        return None;
    }
    if b[4] != b'-'
        || b[7] != b'-'
        || !(b[10] == b'T' || b[10] == b't' || b[10] == b' ')
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let year = parse_digits(b, 0, 4)?;
    let month = parse_digits(b, 5, 2)?;
    let day = parse_digits(b, 8, 2)?;
    let hour = parse_digits(b, 11, 2)?;
    let minute = parse_digits(b, 14, 2)?;
    let second = parse_digits(b, 17, 2)?;
    if !(1..=12).contains(&month)
        || day < 1
        || day > days_in_month(month, year)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }

    let mut i = 19;
    let mut millis = 0i64;
    if i < b.len() && b[i] == b'.' {
        i += 1;
        let start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            if i - start < 3 {
                millis = millis * 10 + (b[i] - b'0') as i64;
            }
            i += 1;
        }
        let count = i - start;
        if count == 0 {
            return None;
        }
        for _ in count..3 {
            millis *= 10;
        }
    }

    if i >= b.len() {
        return None;
    }
    let offset = match b[i] {
        b'Z' | b'z' => {
            i += 1;
            0i64
        }
        b'+' | b'-' => {
            let sign = if b[i] == b'-' { -1 } else { 1 };
            let (oh, om, adv) = if b.len() == i + 6 && b[i + 3] == b':' {
                (parse_digits(b, i + 1, 2)?, parse_digits(b, i + 4, 2)?, 6)
            } else if b.len() == i + 5 {
                (parse_digits(b, i + 1, 2)?, parse_digits(b, i + 3, 2)?, 5)
            } else {
                return None;
            };
            if oh > 23 || om > 59 {
                return None;
            }
            i += adv;
            sign * (oh * 3600 + om * 60)
        }
        _ => return None,
    };
    if i != b.len() {
        return None;
    }

    let seconds =
        days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second - offset;
    Some(seconds as f64 + (millis as f64) / 1000.0)
}

fn parse_digits(b: &[u8], at: usize, count: usize) -> Option<i64> {
    if at + count > b.len() {
        return None;
    }
    let mut val = 0i64;
    for &ch in &b[at..at + count] {
        if !ch.is_ascii_digit() {
            return None;
        }
        val = val * 10 + (ch - b'0') as i64;
    }
    Some(val)
}

fn days_in_month(month: i64, year: i64) -> i64 {
    match month {
        2 => {
            if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 {
                29
            } else {
                28
            }
        }
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since 1970-01-01 in the proleptic Gregorian calendar (Hinnant's `days_from_civil`).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * m + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}
