//! Readings of a harness's plan allowance, parsed from what each CLI reports.
//!
//! A JSON `null` should leave a field at its zero value, but serde rejects
//! `null` for a non-`Option` field. Fields that decode into plain strings,
//! numbers or bools therefore go through [`nullable`] so a `null` reads as
//! the default.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use vesper_harness::agentdef::{HARNESS_ANTIGRAVITY, HARNESS_CLAUDE_CODE, HARNESS_CODEX};

/// Groups windows by length.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// A few hours (Claude's and Codex's 5h windows).
    Session,
    Weekly,
    Other,
}

impl Kind {
    fn order(self) -> u8 {
        match self {
            Kind::Session => 0,
            Kind::Weekly => 1,
            Kind::Other => 2,
        }
    }
}

/// One allowance window, as saved in `provider_usage.windows`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Window {
    pub id: String,
    pub kind: Kind,
    pub label: String,
    pub used_percent: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<DateTime<Utc>>,
}

/// One reading of a harness's allowance.
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub harness: String,
    /// The subscription's name ("max", "plus"), empty when unknown.
    pub plan: String,
    /// False when plan limits don't apply or can't be read: an API key, a
    /// login without the profile scope, or a signed-out CLI.
    pub available: bool,
    pub windows: Vec<Window>,
    pub observed_at: DateTime<Utc>,
}

impl Default for Snapshot {
    /// The zero `Snapshot`: the zero time is 0001-01-01 UTC, not the epoch.
    fn default() -> Self {
        Self::empty("", go_zero_time())
    }
}

impl Snapshot {
    /// A reading of `harness` with no plan and no windows.
    pub fn empty(harness: &str, observed_at: DateTime<Utc>) -> Self {
        Self {
            harness: harness.to_owned(),
            plan: String::new(),
            available: false,
            windows: Vec::new(),
            observed_at,
        }
    }
}

/// The zero time (0001-01-01 UTC).
fn go_zero_time() -> DateTime<Utc> {
    chrono::NaiveDate::from_ymd_opt(1, 1, 1)
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .map(|t| t.and_utc())
        .unwrap_or(DateTime::<Utc>::MIN_UTC)
}

/// Decodes `null` as the type's default for non-pointer fields.
pub(super) fn nullable<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

/// Keeps a present `null` as `Some(Value::Null)`, so "absent" and "null" stay
/// apart.
fn present<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(d).map(Some)
}

const CLAUDE_WINDOWS: [(&str, Kind, &str); 4] = [
    ("five_hour", Kind::Session, "Session"),
    ("seven_day", Kind::Weekly, "Weekly"),
    ("seven_day_opus", Kind::Weekly, "Weekly · Opus"),
    ("seven_day_sonnet", Kind::Weekly, "Weekly · Sonnet"),
];

fn claude_window(key: &str) -> Option<(Kind, &'static str)> {
    CLAUDE_WINDOWS
        .iter()
        .find(|(k, _, _)| *k == key)
        .map(|(_, kind, label)| (*kind, *label))
}

fn clamp_percent(v: f64) -> f64 {
    if !v.is_finite() {
        return 0.0;
    }
    v.clamp(0.0, 100.0)
}

/// Reads a reset time given as RFC 3339 text or Unix seconds (or
/// milliseconds, past 1e12).
fn time_value(raw: Option<&Value>) -> Option<DateTime<Utc>> {
    let n = match raw? {
        Value::String(s) => {
            if let Ok(t) = DateTime::parse_from_rfc3339(s) {
                return Some(t.with_timezone(&Utc));
            }
            // A numeric string round-trips through JSON, which rejects
            // NaN and infinities.
            s.parse::<f64>().ok().filter(|n| n.is_finite())?
        }
        Value::Number(n) => n.as_f64()?,
        _ => return None,
    };
    if n <= 0.0 {
        return None;
    }
    let secs = if n > 1e12 { n / 1000.0 } else { n };
    // Truncates toward zero, as `as` does.
    DateTime::from_timestamp(secs as i64, 0)
}

/// Reads the response of Claude Code's `get_usage` control request.
/// `utilization` there is a percentage.
pub fn parse_claude_usage(resp: &Value, now: DateTime<Utc>) -> Snapshot {
    #[derive(Deserialize)]
    struct Resp {
        #[serde(default)]
        subscription_type: Option<String>,
        #[serde(default, deserialize_with = "nullable")]
        rate_limits_available: bool,
        #[serde(default, deserialize_with = "nullable")]
        rate_limits: HashMap<String, Value>,
    }
    #[derive(Deserialize)]
    struct Win {
        #[serde(default)]
        utilization: Option<f64>,
        #[serde(default)]
        resets_at: Option<Value>,
    }
    let mut snap = Snapshot::empty(HARNESS_CLAUDE_CODE, now);
    let Ok(r) = Resp::deserialize(resp) else {
        return snap;
    };
    if let Some(plan) = r.subscription_type {
        snap.plan = plan;
    }
    if !r.rate_limits_available {
        return snap;
    }
    for (key, kind, label) in CLAUDE_WINDOWS {
        let Some(raw) = r.rate_limits.get(key) else {
            continue;
        };
        let Ok(Win {
            utilization: Some(used),
            resets_at,
        }) = Win::deserialize(raw)
        else {
            continue;
        };
        snap.windows.push(Window {
            id: key.to_owned(),
            kind,
            label: label.to_owned(),
            used_percent: clamp_percent(used),
            resets_at: time_value(resets_at.as_ref()),
        });
    }
    snap.available = true;
    snap
}

/// What one `rate_limit_event` line says about a window.
#[derive(Clone, Debug, PartialEq)]
pub struct ClaudeEvent {
    pub window: Window,
    /// The request was refused for this window.
    pub limited: bool,
}

/// Reads the `rate_limit_info` of a stream-json `rate_limit_event`. Its
/// utilization mirrors the API's unified rate-limit headers, a fraction from 0
/// to 1; a value above 1 is taken as already a percentage. `None` when the
/// event names no window Vesper knows, or carries no figure.
pub fn from_claude_event(info: &Value) -> Option<ClaudeEvent> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Event {
        #[serde(default, deserialize_with = "nullable")]
        status: String,
        #[serde(default)]
        resets_at: Option<Value>,
        #[serde(default, deserialize_with = "nullable")]
        rate_limit_type: String,
        #[serde(default)]
        utilization: Option<f64>,
    }
    let e = Event::deserialize(info).ok()?;
    let (kind, label) = claude_window(&e.rate_limit_type)?;
    let limited = e.status == "rejected";
    let used = match e.utilization {
        _ if limited => 100.0,
        Some(u) if u > 1.0 => u,
        Some(u) => u * 100.0,
        // Nothing to show without a figure.
        None => return None,
    };
    Some(ClaudeEvent {
        window: Window {
            id: e.rate_limit_type,
            kind,
            label: label.to_owned(),
            used_percent: clamp_percent(used),
            resets_at: time_value(e.resets_at.as_ref()),
        },
        limited,
    })
}

fn codex_kind(minutes: i64) -> (Kind, &'static str) {
    if minutes > 0 && minutes <= 12 * 60 {
        (Kind::Session, "Session")
    } else if (6 * 1440..=8 * 1440).contains(&minutes) {
        (Kind::Weekly, "Weekly")
    } else {
        (Kind::Other, "Limit")
    }
}

#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CodexWindow {
    #[serde(default)]
    used_percent: Option<f64>,
    #[serde(default, deserialize_with = "nullable")]
    window_duration_mins: i64,
    #[serde(default)]
    resets_at: Option<Value>,
}

#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CodexLimits {
    #[serde(default, deserialize_with = "nullable")]
    limit_id: String,
    #[serde(default, deserialize_with = "nullable")]
    plan_type: String,
    #[serde(default)]
    primary: Option<CodexWindow>,
    #[serde(default)]
    secondary: Option<CodexWindow>,
}

/// Reads the result of Codex app-server's `account/rateLimits/read`: the main
/// "codex" allowance's primary and secondary windows. `usedPercent` there is
/// a percentage.
pub fn parse_codex_rate_limits(result: &Value, now: DateTime<Utc>) -> Snapshot {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Resp {
        #[serde(default)]
        rate_limits: Option<CodexLimits>,
        // A `null` entry is a zero `limits`, not a decode error.
        #[serde(default, deserialize_with = "nullable")]
        rate_limits_by_limit_id: HashMap<String, Option<CodexLimits>>,
    }
    let mut snap = Snapshot::empty(HARNESS_CODEX, now);
    let Ok(mut r) = Resp::deserialize(result) else {
        return snap;
    };
    let limits = if let Some(main) = r.rate_limits_by_limit_id.remove("codex") {
        main.unwrap_or_default()
    } else {
        match r.rate_limits {
            Some(l) if l.limit_id.is_empty() || l.limit_id.eq_ignore_ascii_case("codex") => l,
            _ => return snap,
        }
    };
    snap.plan = limits.plan_type;
    for (slot, w) in [("primary", limits.primary), ("secondary", limits.secondary)] {
        let Some(CodexWindow {
            used_percent: Some(used),
            window_duration_mins: mins,
            resets_at,
        }) = w
        else {
            continue;
        };
        let (kind, label) = codex_kind(mins);
        let id = if mins > 0 {
            format!("codex_{mins}")
        } else {
            format!("codex_{slot}")
        };
        snap.windows.push(Window {
            id,
            kind,
            label: label.to_owned(),
            used_percent: clamp_percent(used),
            resets_at: time_value(resets_at.as_ref()),
        });
    }
    sort(&mut snap.windows);
    snap.available = !snap.windows.is_empty();
    snap
}

/// One quota entry in `agy`'s usage report, which spells its keys both in
/// snake_case and camelCase across versions.
#[derive(Default, Deserialize)]
struct AgyUsageEntry {
    #[serde(default, deserialize_with = "nullable")]
    id: String,
    #[serde(default, deserialize_with = "nullable")]
    name: String,
    #[serde(default, deserialize_with = "nullable")]
    label: String,
    #[serde(default, deserialize_with = "nullable")]
    display_name: String,
    #[serde(default, deserialize_with = "nullable", rename = "displayName")]
    display_name_camel: String,
    #[serde(default, deserialize_with = "nullable")]
    window: String,
    #[serde(default, deserialize_with = "nullable")]
    refresh_window_label: String,
    #[serde(default, deserialize_with = "nullable", rename = "refreshWindowLabel")]
    refresh_window_camel: String,
    #[serde(default, deserialize_with = "nullable")]
    description: String,
    #[serde(default)]
    remaining_fraction: Option<f64>,
    #[serde(default, rename = "remainingFraction")]
    remaining_frac_camel: Option<f64>,
    #[serde(default)]
    remaining_percentage: Option<f64>,
    #[serde(default, rename = "remainingPercentage")]
    remaining_pct_camel: Option<f64>,
    #[serde(default)]
    used_percent: Option<f64>,
    #[serde(default, rename = "usedPercent")]
    used_percent_camel: Option<f64>,
    #[serde(default)]
    used_percentage: Option<f64>,
    #[serde(default, rename = "usedPercentage")]
    used_percentage_camel: Option<f64>,
    #[serde(default)]
    reset_time: Option<Value>,
    #[serde(default, rename = "resetTime")]
    reset_time_camel: Option<Value>,
    #[serde(default)]
    resets_at: Option<Value>,
    #[serde(default, rename = "resetsAt")]
    resets_at_camel: Option<Value>,
    #[serde(default, deserialize_with = "nullable")]
    disabled: bool,
}

#[derive(Deserialize)]
struct AgyGroup {
    #[serde(flatten)]
    entry: AgyUsageEntry,
    #[serde(default, deserialize_with = "nullable")]
    buckets: Vec<AgyUsageEntry>,
    #[serde(default, deserialize_with = "nullable")]
    models: Vec<AgyUsageEntry>,
}

fn first_text<'a>(vals: &[&'a str]) -> &'a str {
    vals.iter()
        .map(|v| v.trim())
        .find(|s| !s.is_empty())
        .unwrap_or("")
}

fn first_raw<'a>(vals: &[&'a Option<Value>]) -> Option<&'a Value> {
    vals.iter()
        .filter_map(|v| v.as_ref())
        .find(|v| !v.is_null())
}

fn agy_used_percent(e: &AgyUsageEntry) -> Option<f64> {
    if let Some(p) = [
        e.used_percent,
        e.used_percent_camel,
        e.used_percentage,
        e.used_percentage_camel,
    ]
    .into_iter()
    .flatten()
    .next()
    {
        return Some(clamp_percent(p));
    }
    if let Some(p) = [e.remaining_percentage, e.remaining_pct_camel]
        .into_iter()
        .flatten()
        .next()
    {
        return Some(clamp_percent(100.0 - p));
    }
    [e.remaining_fraction, e.remaining_frac_camel]
        .into_iter()
        .flatten()
        .next()
        .map(|f| clamp_percent((1.0 - f.clamp(0.0, 1.0)) * 100.0))
}

fn agy_window_kind(hint: &str) -> Kind {
    let s = hint.to_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|n| s.contains(n));
    if has(&["week", "7d", "7 day"]) {
        Kind::Weekly
    } else if has(&["5h", "5 hour", "session", "daily", "24h", "hour"]) {
        Kind::Session
    } else {
        Kind::Other
    }
}

fn agy_window_id(raw: &str, fallback: &str) -> String {
    let mut b = String::new();
    let mut prev_underscore = false;
    for r in raw.trim().to_lowercase().chars() {
        if r.is_ascii_lowercase() || r.is_ascii_digit() {
            b.push(r);
            prev_underscore = false;
        } else if !prev_underscore && !b.is_empty() {
            b.push('_');
            prev_underscore = true;
        }
    }
    let s = b.trim_matches('_');
    if s.is_empty() {
        fallback.to_owned()
    } else {
        format!("agy_{s}")
    }
}

/// Unicode case-insensitive equality, close to simple case folding.
fn equal_fold(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

fn strip_suffix_ci<'a>(s: &'a str, suffix: &str) -> Option<&'a str> {
    let split = s.len().checked_sub(suffix.len())?;
    (s.is_char_boundary(split) && s[split..].eq_ignore_ascii_case(suffix)).then_some(&s[..split])
}

fn strip_limit_suffix(raw: &str) -> String {
    let mut s = raw.trim();
    loop {
        let next = strip_suffix_ci(s, " remaining")
            .or_else(|| strip_suffix_ci(s, " limit"))
            .or_else(|| strip_suffix_ci(s, " allowance"))
            .or_else(|| strip_suffix_ci(s, " quota"));
        match next {
            Some(trimmed) => s = trimmed.trim(),
            None => return s.to_owned(),
        }
    }
}

fn is_agy_window_phrase(part: &str) -> bool {
    let cleaned = strip_limit_suffix(part).to_ascii_lowercase();
    matches!(
        cleaned.as_str(),
        "" | "session"
            | "weekly"
            | "daily"
            | "5h"
            | "7d"
            | "24h"
            | "limit"
            | "quota"
            | "5 hour"
            | "5-hour"
            | "five hour"
            | "five-hour"
            | "7 day"
            | "7-day"
            | "seven day"
            | "seven-day"
            | "24 hour"
            | "24-hour"
    )
}

/// Shortens an Antigravity model pool name to match Claude's terse labels:
/// `"Gemini Models"` -> `"Gemini"`, `"Claude and GPT models"` -> `"Claude/GPT"`,
/// `"Claude / GPT"` -> `"Claude/GPT"`.
fn shorten_agy_group(raw: &str) -> String {
    let mut s = raw.trim();
    loop {
        let next = strip_suffix_ci(s, " models").or_else(|| strip_suffix_ci(s, " model"));
        match next {
            Some(trimmed) => s = trimmed.trim(),
            None => break,
        }
    }
    let mut parts: Vec<String> = Vec::new();
    let mut cur: Vec<&str> = Vec::new();
    for tok in s.split_whitespace() {
        if tok.eq_ignore_ascii_case("and") || tok == "&" || tok == "/" {
            if !cur.is_empty() {
                parts.push(cur.join(" "));
                cur.clear();
            }
            continue;
        }
        if tok.contains('/') {
            let mut sub = tok.split('/').peekable();
            while let Some(piece) = sub.next() {
                if !piece.is_empty() {
                    cur.push(piece);
                }
                if sub.peek().is_some() && !cur.is_empty() {
                    parts.push(cur.join(" "));
                    cur.clear();
                }
            }
        } else {
            cur.push(tok);
        }
    }
    if !cur.is_empty() {
        parts.push(cur.join(" "));
    }
    parts.join("/")
}

/// Shortens an Antigravity usage window label to match Claude's compact
/// `<Window> · <Pool>` wording (e.g. `"Session · Gemini"`,
/// `"Weekly · Claude/GPT"`). Idempotent so both newly parsed and previously
/// stored `provider_usage` rows format identically.
pub fn normalize_antigravity_window_label(kind: Kind, raw_label: &str) -> String {
    let mut group: Option<String> = None;
    let mut extra: Option<String> = None;
    for raw_part in raw_label.split('·') {
        let part = raw_part.trim();
        if part.is_empty() || is_agy_window_phrase(part) {
            continue;
        }
        let cleaned = strip_limit_suffix(part);
        if cleaned.is_empty() || is_agy_window_phrase(&cleaned) {
            continue;
        }
        let shortened = shorten_agy_group(&cleaned);
        if shortened.is_empty() {
            continue;
        }
        if group.is_none() {
            group = Some(shortened);
        } else if extra.is_none() {
            extra = Some(shortened);
        }
    }
    let window = match kind {
        Kind::Session => Some("Session"),
        Kind::Weekly => Some("Weekly"),
        Kind::Other => None,
    };
    match (window, group, extra) {
        (Some(w), Some(g), _) => format!("{w} · {g}"),
        (Some(w), None, _) => w.to_owned(),
        (None, Some(g), Some(e)) => format!("{g} · {e}"),
        (None, Some(g), None) => g,
        (None, None, _) => {
            let trimmed = strip_limit_suffix(raw_label);
            if trimmed.is_empty() {
                "Quota".to_owned()
            } else {
                trimmed
            }
        }
    }
}

/// Reads the JSON payload from `agy -p /usage --output-format stream-json`,
/// accepting a `command_result` line, a `result` line, or the inner
/// `command.data` object.
pub fn parse_antigravity_usage(raw: &Value, now: DateTime<Utc>) -> Snapshot {
    // `event` and `name` are unused but typed, so a malformed value
    // fails the envelope the same way.
    #[derive(Deserialize)]
    struct CommandPayload {
        #[serde(default, deserialize_with = "nullable", rename = "name")]
        _name: String,
        #[serde(default, deserialize_with = "present")]
        data: Option<Value>,
    }
    #[derive(Deserialize)]
    struct ResultPayload {
        #[serde(default, deserialize_with = "nullable")]
        plan_name: String,
        #[serde(default)]
        command: Option<CommandPayload>,
    }
    #[derive(Deserialize)]
    struct Envelope {
        #[serde(default, deserialize_with = "nullable", rename = "event")]
        _event: String,
        #[serde(default)]
        command: Option<CommandPayload>,
        #[serde(default)]
        result: Option<ResultPayload>,
    }
    #[derive(Deserialize)]
    struct Quota {
        #[serde(default, deserialize_with = "nullable")]
        plan_name: String,
        #[serde(default, deserialize_with = "nullable")]
        plan: String,
        #[serde(default, deserialize_with = "nullable")]
        tier_display_name: String,
        #[serde(default, deserialize_with = "nullable")]
        groups: Vec<AgyGroup>,
    }

    let mut snap = Snapshot::empty(HARNESS_ANTIGRAVITY, now);
    let mut data = raw.clone();
    if let Ok(env) = Envelope::deserialize(raw) {
        match (env.command, env.result) {
            (
                Some(CommandPayload {
                    data: Some(inner), ..
                }),
                _,
            ) => data = inner,
            (_, Some(result)) => {
                if !result.plan_name.is_empty() {
                    snap.plan = result.plan_name;
                }
                if let Some(CommandPayload {
                    data: Some(inner), ..
                }) = result.command
                {
                    data = inner;
                }
            }
            _ => {}
        }
    }
    // A JSON `null` decodes into the zero struct without error.
    let quota = if data.is_null() {
        Ok(Quota {
            plan_name: String::new(),
            plan: String::new(),
            tier_display_name: String::new(),
            groups: Vec::new(),
        })
    } else {
        Quota::deserialize(&data)
    };
    let Ok(quota) = quota else {
        return snap;
    };
    if snap.plan.is_empty() {
        snap.plan =
            first_text(&[&quota.plan_name, &quota.plan, &quota.tier_display_name]).to_owned();
    }

    let mut seen_id: HashMap<String, usize> = HashMap::new();
    let mut add_entry = |e: &AgyUsageEntry, group_label: &str, fallback_id: &str| {
        if e.disabled {
            return;
        }
        let Some(used) = agy_used_percent(e) else {
            return;
        };
        let mut label = first_text(&[
            &e.display_name,
            &e.display_name_camel,
            &e.label,
            &e.name,
            &e.refresh_window_label,
            &e.refresh_window_camel,
            &e.window,
            group_label,
        ])
        .to_owned();
        if !group_label.is_empty()
            && !label.is_empty()
            && !equal_fold(group_label, &label)
            && !label.to_lowercase().contains(&group_label.to_lowercase())
        {
            label = format!("{group_label} · {label}");
        }
        if label.is_empty() {
            label = "Quota".to_owned();
        }
        let hint = first_text(&[
            &e.refresh_window_label,
            &e.refresh_window_camel,
            &e.window,
            &e.description,
            &label,
        ])
        .to_owned();
        let kind = agy_window_kind(&hint);
        let label = normalize_antigravity_window_label(kind, &label);
        let mut id = agy_window_id(first_text(&[&e.id, &label]), fallback_id);
        // The counter is bumped under the suffixed id, so a third
        // duplicate gets the same suffix as the second.
        if let Some(&n) = seen_id.get(&id).filter(|n| **n > 0) {
            id = format!("{id}_{}", n + 1);
        }
        *seen_id.entry(id.clone()).or_default() += 1;
        let resets = time_value(first_raw(&[
            &e.reset_time,
            &e.reset_time_camel,
            &e.resets_at,
            &e.resets_at_camel,
        ]));
        snap.windows.push(Window {
            id,
            kind,
            label,
            used_percent: used,
            resets_at: resets,
        });
    };
    for (gi, g) in quota.groups.iter().enumerate() {
        if g.entry.disabled {
            continue;
        }
        let e = &g.entry;
        let group_label = first_text(&[
            &e.display_name,
            &e.display_name_camel,
            &e.label,
            &e.name,
            &e.refresh_window_label,
            &e.refresh_window_camel,
            &e.window,
        ]);
        let children = if g.buckets.is_empty() {
            &g.models
        } else {
            &g.buckets
        };
        if children.is_empty() {
            add_entry(e, "", &format!("agy_{gi}"));
        } else {
            for (i, child) in children.iter().enumerate() {
                add_entry(child, group_label, &format!("agy_{gi}_{i}"));
            }
        }
    }
    sort(&mut snap.windows);
    snap.available = !snap.windows.is_empty();
    snap
}

/// Orders windows session first, then weekly, keeping the account-wide
/// weekly window ahead of per-model ones (shorter labels first; stable).
pub fn sort(ws: &mut [Window]) {
    ws.sort_by_key(|w| (w.kind.order(), w.label.len()));
}

/// Drops windows that renewed since they were read: their figure says nothing
/// about the window now, and inventing zero would hide work already spent in
/// the new one.
pub fn current(ws: &[Window], now: DateTime<Utc>) -> Vec<Window> {
    ws.iter()
        .filter(|w| w.resets_at.is_none_or(|t| t > now))
        .cloned()
        .collect()
}

/// Lays newer windows over older ones by ID, keeping the older windows a
/// passive reading didn't mention.
pub fn merge(old: &[Window], newer: &[Window], now: DateTime<Utc>) -> Vec<Window> {
    let mut by_id: HashMap<&str, &Window> = HashMap::new();
    let mut order: Vec<&str> = Vec::new();
    for w in old.iter().chain(newer) {
        if by_id.insert(&w.id, w).is_none() {
            order.push(&w.id);
        }
    }
    let merged: Vec<Window> = order
        .iter()
        .filter_map(|id| by_id.get(id).map(|w| (*w).clone()))
        .collect();
    let mut out = current(&merged, now);
    sort(&mut out);
    out
}

#[cfg(test)]
mod tests {
    use chrono::{Duration, TimeZone};
    use serde_json::json;

    use super::*;

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 9, 18, 0, 0).unwrap()
    }

    fn parse(s: &str) -> Value {
        serde_json::from_str(s).unwrap()
    }

    #[test]
    fn parse_claude_usage_reads_windows() {
        let resp = parse(
            r#"{"session":{},"subscription_type":"max","rate_limits_available":true,"rate_limits":{
            "five_hour":{"utilization":38.4,"resets_at":"2026-11-09T21:20:00Z"},
            "seven_day":{"utilization":61,"resets_at":"2026-11-12T08:00:00Z"},
            "seven_day_oauth_apps":null,
            "seven_day_opus":{"utilization":54,"resets_at":null},
            "seven_day_sonnet":null}}"#,
        );
        let s = parse_claude_usage(&resp, now());
        assert!(
            s.available && s.plan == "max" && s.harness == "claude-code",
            "{s:?}"
        );
        assert_eq!(s.windows.len(), 3, "{:?}", s.windows);
        let w = &s.windows[0];
        assert_eq!(w.id, "five_hour");
        assert_eq!(w.kind, Kind::Session);
        assert_eq!(w.label, "Session");
        assert_eq!(w.used_percent, 38.4);
        assert_eq!(
            w.resets_at,
            Some(Utc.with_ymd_and_hms(2026, 11, 9, 21, 20, 0).unwrap())
        );
        assert_eq!(s.windows[2].label, "Weekly · Opus");
        assert_eq!(s.windows[2].resets_at, None);
    }

    #[test]
    fn parse_claude_usage_signed_out() {
        // What claude 2.1.316 answered in a container with no plan login.
        let resp = parse(
            r#"{"session":{"total_cost_usd":0,"total_api_duration_ms":0,"total_duration_ms":121,"total_lines_added":0,"total_lines_removed":0,"model_usage":{}},"subscription_type":null,"rate_limits_available":false,"rate_limits":null,"behaviors":null}"#,
        );
        let s = parse_claude_usage(&resp, now());
        assert!(
            !s.available && s.plan.is_empty() && s.windows.is_empty(),
            "{s:?}"
        );
    }

    #[test]
    fn from_claude_event_cases() {
        let cases: [(&str, Value, bool, f64, bool); 6] = [
            (
                "fraction",
                json!({"status":"allowed_warning","resetsAt":1794266400,"rateLimitType":"five_hour","utilization":0.82}),
                true,
                82.0,
                false,
            ),
            (
                "percent",
                json!({"status":"allowed","rateLimitType":"seven_day","utilization":45}),
                true,
                45.0,
                false,
            ),
            (
                "rejected",
                json!({"status":"rejected","resetsAt":1794266400,"rateLimitType":"five_hour"}),
                true,
                100.0,
                true,
            ),
            (
                "no figure",
                json!({"status":"allowed","rateLimitType":"five_hour"}),
                false,
                0.0,
                false,
            ),
            (
                "unknown window",
                json!({"status":"allowed","rateLimitType":"overage","utilization":0.1}),
                false,
                0.0,
                false,
            ),
            ("garbage", json!([1]), false, 0.0, false),
        ];
        for (name, info, ok, used, limited) in cases {
            let ev = from_claude_event(&info);
            assert_eq!(ev.is_some(), ok, "{name}");
            if let Some(ev) = ev {
                assert!(
                    (ev.window.used_percent - used).abs() < 1e-9 && ev.limited == limited,
                    "{name}: {ev:?}"
                );
            }
        }
        let ev = from_claude_event(&json!({"status":"allowed","resetsAt":1794266400,"rateLimitType":"five_hour","utilization":0.5})).unwrap();
        assert_eq!(ev.window.resets_at.map(|t| t.timestamp()), Some(1794266400));
    }

    #[test]
    fn parse_codex_rate_limits_reads_main_allowance() {
        let result = parse(
            r#"{"rateLimits":{"limitId":"codex","planType":"plus","primary":{"usedPercent":46,"windowDurationMins":300,"resetsAt":1794266400},"secondary":{"usedPercent":72,"windowDurationMins":10080,"resetsAt":1794405600}},
            "rateLimitsByLimitId":{"codex":{"limitId":"codex","planType":"plus","primary":{"usedPercent":46,"windowDurationMins":300,"resetsAt":1794266400},"secondary":{"usedPercent":72,"windowDurationMins":10080,"resetsAt":1794405600}},
            "codex_other":{"limitId":"codex_other","primary":{"usedPercent":3,"windowDurationMins":300}}}}"#,
        );
        let s = parse_codex_rate_limits(&result, now());
        assert!(
            s.available && s.plan == "plus" && s.windows.len() == 2,
            "{s:?}"
        );
        assert_eq!(
            (
                s.windows[0].id.as_str(),
                s.windows[0].kind,
                s.windows[0].used_percent
            ),
            ("codex_300", Kind::Session, 46.0)
        );
        assert_eq!(
            (
                s.windows[1].id.as_str(),
                s.windows[1].kind,
                s.windows[1].used_percent
            ),
            ("codex_10080", Kind::Weekly, 72.0)
        );
        // An older Codex sends only rateLimits.
        let s = parse_codex_rate_limits(
            &json!({"rateLimits":{"primary":{"usedPercent":120,"windowDurationMins":300}}}),
            now(),
        );
        assert!(
            s.available && s.windows.len() == 1 && s.windows[0].used_percent == 100.0,
            "{s:?}"
        );
        // Another allowance's bucket alone is not the main one.
        let s = parse_codex_rate_limits(
            &json!({"rateLimits":{"limitId":"codex_other","primary":{"usedPercent":1,"windowDurationMins":300}}}),
            now(),
        );
        assert!(!s.available, "{s:?}");
    }

    #[test]
    fn merge_and_current() {
        let (past, future) = (now() - Duration::minutes(1), now() + Duration::hours(1));
        let win = |id: &str, kind, label: &str, used, resets_at| Window {
            id: id.into(),
            kind,
            label: label.into(),
            used_percent: used,
            resets_at,
        };
        let old = [
            win("seven_day", Kind::Weekly, "Weekly", 60.0, Some(future)),
            win("five_hour", Kind::Session, "Session", 90.0, Some(past)),
            win("seven_day_opus", Kind::Weekly, "Weekly · Opus", 10.0, None),
        ];
        let got = merge(
            &old,
            &[win("seven_day", Kind::Weekly, "Weekly", 64.0, Some(future))],
            now(),
        );
        assert!(
            got.len() == 2
                && got[0].id == "seven_day"
                && got[0].used_percent == 64.0
                && got[1].id == "seven_day_opus",
            "{got:?}"
        );
        let got = merge(
            &got,
            &[win(
                "five_hour",
                Kind::Session,
                "Session",
                5.0,
                Some(future),
            )],
            now(),
        );
        assert_eq!(got[0].id, "five_hour", "{got:?}");
    }

    #[test]
    fn parse_antigravity_usage_reads_groups_and_buckets() {
        let line = parse(concat!(
            r#"{"event":"command_result","command":{"name":"usage","data":{"plan_name":"Pro","groups":["#,
            r#"{"display_name":"Gemini","refresh_window_label":"5h","remaining_fraction":0.62,"reset_time":"2026-11-09T21:20:00Z"},"#,
            r#"{"display_name":"Claude / GPT","buckets":[{"label":"Weekly","remaining_percentage":25,"reset_time":"2026-11-12T08:00:00Z"}]}"#,
            r#"]}}}"#
        ));
        let s = parse_antigravity_usage(&line, now());
        assert!(
            s.available
                && s.harness == HARNESS_ANTIGRAVITY
                && s.plan == "Pro"
                && s.windows.len() == 2,
            "{s:?}"
        );
        assert!(
            s.windows[0].kind == Kind::Session
                && s.windows[0].label == "Session · Gemini"
                && (s.windows[0].used_percent + 0.5) as i64 == 38,
            "{:?}",
            s.windows[0]
        );
        assert!(
            s.windows[1].kind == Kind::Weekly
                && s.windows[1].label == "Weekly · Claude/GPT"
                && s.windows[1].used_percent == 75.0,
            "{:?}",
            s.windows[1]
        );
        let empty = parse_antigravity_usage(
            &json!({"event":"command_result","command":{"name":"usage","data":{"groups":[]}}}),
            now(),
        );
        assert!(!empty.available && empty.windows.is_empty(), "{empty:?}");
    }

    #[test]
    fn parse_antigravity_usage_shortens_verbose_cli_labels_like_claude() {
        let payload = parse(concat!(
            r#"{"event":"command_result","command":{"name":"usage","data":{"groups":["#,
            r#"{"name":"Gemini Models","buckets":["#,
            r#"{"id":"gemini-weekly","name":"Weekly Limit Remaining","window":"weekly","remaining_fraction":0.91,"reset_time":"2026-12-23T05:10:11Z"},"#,
            r#"{"id":"gemini-5h","name":"Five Hour Limit Remaining","window":"5h","remaining_fraction":0.97,"reset_time":"2026-12-17T10:50:15Z"}"#,
            r#"]},"#,
            r#"{"name":"Claude and GPT models","buckets":["#,
            r#"{"id":"3p-weekly","name":"Weekly Limit Remaining","window":"weekly","remaining_fraction":1},"#,
            r#"{"id":"3p-5h","name":"Five Hour Limit Remaining","window":"5h","remaining_fraction":1}"#,
            r#"]}]}}}"#,
        ));
        let s = parse_antigravity_usage(&payload, now());
        assert!(s.available, "{s:?}");
        let got: Vec<(&str, Kind, &str)> = s
            .windows
            .iter()
            .map(|w| (w.id.as_str(), w.kind, w.label.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("agy_gemini_5h", Kind::Session, "Session · Gemini"),
                ("agy_3p_5h", Kind::Session, "Session · Claude/GPT"),
                ("agy_gemini_weekly", Kind::Weekly, "Weekly · Gemini"),
                ("agy_3p_weekly", Kind::Weekly, "Weekly · Claude/GPT"),
            ]
        );
        // Normalization is idempotent and upgrades legacy verbose stored labels.
        for (kind, legacy, want) in [
            (
                Kind::Session,
                "Gemini Models · Five Hour Limit Remaining",
                "Session · Gemini",
            ),
            (
                Kind::Session,
                "Claude and GPT models · Five Hour Limit Remaining",
                "Session · Claude/GPT",
            ),
            (
                Kind::Weekly,
                "Gemini Models · Weekly Limit Remaining",
                "Weekly · Gemini",
            ),
            (
                Kind::Weekly,
                "Claude and GPT models · Weekly Limit Remaining",
                "Weekly · Claude/GPT",
            ),
            (Kind::Session, "Five Hour Limit Remaining", "Session"),
            (Kind::Weekly, "Weekly Limit Remaining", "Weekly"),
        ] {
            assert_eq!(normalize_antigravity_window_label(kind, legacy), want);
            assert_eq!(normalize_antigravity_window_label(kind, want), want);
        }
    }

    #[test]
    fn agy_duplicate_ids_get_go_suffixes() {
        let data = json!({"groups":[
            {"id":"x","used_percent":1},{"id":"x","used_percent":2},{"id":"x","used_percent":3}
        ]});
        let s = parse_antigravity_usage(&data, now());
        let ids: Vec<_> = s.windows.iter().map(|w| w.id.as_str()).collect();
        assert_eq!(ids, ["agy_x", "agy_x_2", "agy_x_2"]);
    }

    #[test]
    fn time_value_forms() {
        let t = |v: Value| time_value(Some(&v)).map(|t| t.timestamp());
        assert_eq!(t(json!(1794266400)), Some(1794266400));
        assert_eq!(t(json!(1794266400123_i64)), Some(1794266400));
        assert_eq!(t(json!("1794266400")), Some(1794266400));
        assert_eq!(t(json!("2026-11-09T21:20:00+02:00")), Some(1794252000));
        assert_eq!(t(json!(0)), None);
        assert_eq!(t(json!("NaN")), None);
        assert_eq!(t(json!("soon")), None);
        assert_eq!(t(Value::Null), None);
        assert_eq!(time_value(None), None);
    }

    #[test]
    fn window_json_shape() {
        let w = Window {
            id: "five_hour".into(),
            kind: Kind::Session,
            label: "Session".into(),
            used_percent: 12.0,
            resets_at: None,
        };
        // resets_at is omitted when unknown.
        assert_eq!(
            serde_json::to_value(&w).unwrap(),
            json!({"id":"five_hour","kind":"session","label":"Session","used_percent":12.0})
        );
        let back: Window = serde_json::from_value(
            json!({"id":"x","kind":"weekly","label":"L","used_percent":5,"resets_at":"2026-11-09T21:20:00Z"}),
        )
        .unwrap();
        assert_eq!(back.kind, Kind::Weekly);
        assert!(back.resets_at.is_some());
    }
}
