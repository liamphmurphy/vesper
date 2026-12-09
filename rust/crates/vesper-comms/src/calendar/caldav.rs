//! iCalendar (RFC 5545) parsing and formatting plus the CalDAV REPORT client.
//! Ported from `server/internal/calendar/caldav.go`.
//!
//! The iCalendar parser is a line-by-line port rather than a `calcard` wrapper
//! so unusual input (folded lines, unknown `TZID`s, partial components) is
//! treated exactly as the Go server treated it.

use std::collections::HashMap;
use std::net::IpAddr;
use std::time::Duration;

use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;
use quick_xml::Reader;
use quick_xml::events::Event as XmlEvent;
use serde::{Deserialize, Serialize};
use url::Url;

use super::service::{Event, normalize_event_status};

const DEFAULT_CALDAV_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_CALDAV_BODY_BYTES: usize = 32 << 20; // 32 MiB
const MAX_REDIRECTS: usize = 10;
const ICAL_UTC_FORMAT: &str = "%Y%m%dT%H%M%SZ";

/// A calendar event participant.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Attendee {
    pub email: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub status: String,
}

/// A VEVENT extracted from an iCalendar payload.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedEvent {
    pub external_id: String,
    pub calendar_name: String,
    pub title: String,
    pub notes: String,
    pub location: String,
    pub url: String,
    pub start_at: Option<DateTime<Utc>>,
    pub end_at: Option<DateTime<Utc>>,
    pub all_day: bool,
    pub timezone: String,
    pub status: String,
    pub attendees: Vec<Attendee>,
    pub recurrence_rule: String,
}

/// A VTODO extracted from an iCalendar payload.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ParsedTodo {
    pub external_id: String,
    pub list_name: String,
    pub title: String,
    pub notes: String,
    pub due_at: Option<DateTime<Utc>>,
    pub priority: i32,
    pub completed: bool,
    pub completed_at: Option<DateTime<Utc>>,
}

/// VEVENT and VTODO components parsed from iCalendar text.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ParsedCalendar {
    pub calendar_name: String,
    pub events: Vec<ParsedEvent>,
    pub todos: Vec<ParsedTodo>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Comp {
    None,
    Calendar,
    Event,
    Todo,
    Other,
}

/// Parses an RFC 5545 iCalendar document into events and todos.
pub fn parse_icalendar(raw: &str) -> ParsedCalendar {
    let mut out = ParsedCalendar::default();
    let mut stack: Vec<Comp> = Vec::new();
    let mut cur_event: Option<ParsedEvent> = None;
    let mut cur_event_dur: Option<chrono::Duration> = None;
    let mut cur_event_has_end = false;
    let mut cur_todo: Option<ParsedTodo> = None;

    for line in unfold_ical_lines(raw) {
        if line.trim().is_empty() {
            continue;
        }
        let Some((name, params, val)) = parse_ical_line(&line) else {
            continue;
        };

        if name == "BEGIN" {
            match val.trim().to_uppercase().as_str() {
                "VCALENDAR" => stack.push(Comp::Calendar),
                "VEVENT" => {
                    stack.push(Comp::Event);
                    cur_event = Some(ParsedEvent {
                        external_id: String::new(),
                        calendar_name: out.calendar_name.clone(),
                        title: String::new(),
                        notes: String::new(),
                        location: String::new(),
                        url: String::new(),
                        start_at: None,
                        end_at: None,
                        all_day: false,
                        timezone: "UTC".to_owned(),
                        status: "confirmed".to_owned(),
                        attendees: Vec::new(),
                        recurrence_rule: String::new(),
                    });
                    cur_event_dur = None;
                    cur_event_has_end = false;
                }
                "VTODO" => {
                    stack.push(Comp::Todo);
                    cur_todo = Some(ParsedTodo {
                        list_name: out.calendar_name.clone(),
                        ..ParsedTodo::default()
                    });
                }
                _ => stack.push(Comp::Other),
            }
            continue;
        }

        if name == "END" {
            let upper = val.trim().to_uppercase();
            if upper == "VEVENT" && cur_event.is_some() {
                if let Some(mut ev) = cur_event.take() {
                    if !cur_event_has_end && let Some(start) = ev.start_at {
                        let span = match cur_event_dur {
                            Some(d) if d > chrono::Duration::zero() => d,
                            _ if ev.all_day => chrono::Duration::hours(24),
                            _ => chrono::Duration::hours(1),
                        };
                        ev.end_at = start.checked_add_signed(span);
                    }
                    if ev.calendar_name.is_empty() {
                        ev.calendar_name = out.calendar_name.clone();
                    }
                    if !ev.title.is_empty() || !ev.external_id.is_empty() {
                        out.events.push(ev);
                    }
                }
            } else if upper == "VTODO"
                && cur_todo.is_some()
                && let Some(mut td) = cur_todo.take()
            {
                if td.list_name.is_empty() {
                    td.list_name = out.calendar_name.clone();
                }
                if !td.title.is_empty() || !td.external_id.is_empty() {
                    out.todos.push(td);
                }
            }
            stack.pop();
            continue;
        }

        match stack.last().copied().unwrap_or(Comp::None) {
            Comp::Calendar => {
                if name == "X-WR-CALNAME" {
                    out.calendar_name = unescape_ical_text(&val);
                }
            }
            Comp::Event => {
                let Some(ev) = cur_event.as_mut() else {
                    continue;
                };
                match name.as_str() {
                    "UID" => ev.external_id = val.trim().to_owned(),
                    "SUMMARY" => ev.title = unescape_ical_text(&val),
                    "DESCRIPTION" => ev.notes = unescape_ical_text(&val),
                    "LOCATION" => ev.location = unescape_ical_text(&val),
                    "URL" => ev.url = val.trim().to_owned(),
                    "STATUS" => ev.status = normalize_event_status(&val).to_owned(),
                    "RRULE" => ev.recurrence_rule = val.trim().to_owned(),
                    "DTSTART" => {
                        if let Some((t, all_day, tz)) = parse_ical_time(&val, &params) {
                            ev.start_at = Some(t);
                            ev.all_day = all_day;
                            if !tz.is_empty() {
                                ev.timezone = tz;
                            }
                        }
                    }
                    "DTEND" => {
                        if let Some((t, _, _)) = parse_ical_time(&val, &params) {
                            ev.end_at = Some(t);
                            cur_event_has_end = true;
                        }
                    }
                    "DURATION" => {
                        if let Some(d) = parse_ical_duration(&val)
                            && d > chrono::Duration::zero()
                        {
                            cur_event_dur = Some(d);
                        }
                    }
                    "ATTENDEE" => {
                        if let Some(att) = parse_ical_attendee(&val, &params) {
                            ev.attendees.push(att);
                        }
                    }
                    _ => {}
                }
            }
            Comp::Todo => {
                let Some(td) = cur_todo.as_mut() else {
                    continue;
                };
                match name.as_str() {
                    "UID" => td.external_id = val.trim().to_owned(),
                    "SUMMARY" => td.title = unescape_ical_text(&val),
                    "DESCRIPTION" => td.notes = unescape_ical_text(&val),
                    "DUE" => {
                        if let Some((t, _, _)) = parse_ical_time(&val, &params) {
                            td.due_at = Some(t);
                        }
                    }
                    "COMPLETED" => {
                        if let Some((t, _, _)) = parse_ical_time(&val, &params) {
                            td.completed = true;
                            td.completed_at = Some(t);
                        }
                    }
                    "STATUS" => {
                        if val.trim().eq_ignore_ascii_case("COMPLETED") {
                            td.completed = true;
                        }
                    }
                    "PRIORITY" => {
                        if let Ok(p) = val.trim().parse::<i64>() {
                            td.priority = p.clamp(0, 9) as i32;
                        }
                    }
                    _ => {}
                }
            }
            Comp::None | Comp::Other => {}
        }
    }
    out
}

/// Serializes an event into an RFC 5545 VCALENDAR/VEVENT payload.
pub fn format_vevent(ev: &Event) -> String {
    let mut b = String::new();
    b.push_str("BEGIN:VCALENDAR\r\n");
    b.push_str("VERSION:2.0\r\n");
    b.push_str("PRODID:-//Vesper//Calendar//EN\r\n");
    b.push_str("BEGIN:VEVENT\r\n");

    let uid = ev.external_id.trim();
    if uid.is_empty() {
        b.push_str(&format!("UID:{}@vesper.local\r\n", ev.id.hyphenated()));
    } else {
        b.push_str(&format!("UID:{uid}\r\n"));
    }
    b.push_str(&format!(
        "DTSTAMP:{}\r\n",
        Utc::now().format(ICAL_UTC_FORMAT)
    ));

    if ev.all_day {
        b.push_str(&format!(
            "DTSTART;VALUE=DATE:{}\r\n",
            ev.start_at.format("%Y%m%d")
        ));
        let mut end = ev.end_at;
        if end <= ev.start_at {
            end = ev.start_at + chrono::Duration::hours(24);
        }
        b.push_str(&format!("DTEND;VALUE=DATE:{}\r\n", end.format("%Y%m%d")));
    } else {
        b.push_str(&format!(
            "DTSTART:{}\r\n",
            ev.start_at.format(ICAL_UTC_FORMAT)
        ));
        b.push_str(&format!("DTEND:{}\r\n", ev.end_at.format(ICAL_UTC_FORMAT)));
    }

    b.push_str(&format!("SUMMARY:{}\r\n", escape_ical_text(&ev.title)));
    if !ev.notes.is_empty() {
        b.push_str(&format!("DESCRIPTION:{}\r\n", escape_ical_text(&ev.notes)));
    }
    if !ev.location.is_empty() {
        b.push_str(&format!("LOCATION:{}\r\n", escape_ical_text(&ev.location)));
    }
    if !ev.url.is_empty() {
        b.push_str(&format!("URL:{}\r\n", ev.url.trim()));
    }
    b.push_str(&format!(
        "STATUS:{}\r\n",
        normalize_event_status(&ev.status).to_uppercase()
    ));
    if !ev.recurrence_rule.is_empty() {
        b.push_str(&format!("RRULE:{}\r\n", ev.recurrence_rule.trim()));
    }
    for att in &ev.attendees {
        let email = att.email.trim();
        if email.is_empty() {
            continue;
        }
        let mut line = String::from("ATTENDEE");
        if !att.name.is_empty() {
            line.push_str(&format!(";CN=\"{}\"", att.name.replace('"', "'")));
        }
        if !att.status.is_empty() {
            line.push_str(&format!(";PARTSTAT={}", att.status.trim().to_uppercase()));
        }
        line.push_str(&format!(":mailto:{email}\r\n"));
        b.push_str(&line);
    }

    b.push_str("END:VEVENT\r\n");
    b.push_str("END:VCALENDAR\r\n");
    b
}

/// Joins RFC 5545 folded lines (CRLF/LF followed by space or tab).
fn unfold_ical_lines(raw: &str) -> Vec<String> {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let mut out: Vec<String> = Vec::new();
    for line in normalized.split('\n') {
        if line.starts_with([' ', '\t']) {
            if let Some(last) = out.last_mut() {
                last.push_str(&line[1..]);
            }
            continue;
        }
        out.push(line.to_owned());
    }
    out
}

/// Splits `NAME;P1=V1;P2="V:2":VALUE` into name, params, value.
fn parse_ical_line(line: &str) -> Option<(String, HashMap<String, String>, String)> {
    let mut in_quotes = false;
    let mut colon_idx = None;
    for (i, c) in line.char_indices() {
        match c {
            '"' => in_quotes = !in_quotes,
            ':' if !in_quotes => {
                colon_idx = Some(i);
                break;
            }
            _ => {}
        }
    }
    let colon = colon_idx.filter(|i| *i > 0)?;
    let left = &line[..colon];
    let value = line[colon + 1..].to_owned();

    let parts = split_outside_quotes(left, ';');
    let name = parts.first()?.trim().to_uppercase();
    if name.is_empty() {
        return None;
    }
    let mut params = HashMap::new();
    for p in parts.iter().skip(1) {
        let Some(eq) = p.find('=').filter(|i| *i > 0) else {
            continue;
        };
        let k = p[..eq].trim().to_uppercase();
        let v = p[eq + 1..].trim().trim_matches('"').to_owned();
        params.insert(k, v);
    }
    Some((name, params, value))
}

fn split_outside_quotes(s: &str, sep: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut in_quotes = false;
    let mut start = 0;
    for (i, c) in s.char_indices() {
        if c == '"' {
            in_quotes = !in_quotes;
        } else if c == sep && !in_quotes {
            parts.push(&s[start..i]);
            start = i + sep.len_utf8();
        }
    }
    parts.push(&s[start..]);
    parts
}

fn unescape_ical_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n' | 'N') => out.push('\n'),
                Some(other) => out.push(other),
                None => out.push('\\'),
            }
            continue;
        }
        out.push(c);
    }
    out
}

fn escape_ical_text(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace("\r\n", "\\n")
        .replace('\n', "\\n")
        .replace(',', "\\,")
        .replace(';', "\\;")
}

fn load_tz(name: &str) -> Option<Tz> {
    name.parse::<Tz>().ok()
}

fn local_to_utc(tz: Option<Tz>, naive: NaiveDateTime) -> Option<DateTime<Utc>> {
    match tz {
        None => Some(Utc.from_utc_datetime(&naive)),
        Some(tz) => tz
            .from_local_datetime(&naive)
            .earliest()
            .or_else(|| tz.from_local_datetime(&naive).latest())
            .or_else(|| {
                // A wall time skipped by a DST jump: Go shifts it forward.
                tz.from_local_datetime(&(naive + chrono::Duration::hours(1)))
                    .earliest()
            })
            .map(|t| t.with_timezone(&Utc)),
    }
}

fn digits(s: &str, n: usize) -> bool {
    s.len() == n && s.bytes().all(|b| b.is_ascii_digit())
}

fn parse_compact_date(s: &str) -> Option<NaiveDate> {
    if !digits(s, 8) {
        return None;
    }
    NaiveDate::from_ymd_opt(
        s[0..4].parse().ok()?,
        s[4..6].parse().ok()?,
        s[6..8].parse().ok()?,
    )
}

fn parse_compact_datetime(s: &str) -> Option<NaiveDateTime> {
    if s.len() != 15 || s.as_bytes()[8] != b'T' || !digits(&s[..8], 8) || !digits(&s[9..], 6) {
        return None;
    }
    let date = parse_compact_date(&s[..8])?;
    let time = NaiveTime::from_hms_opt(
        s[9..11].parse().ok()?,
        s[11..13].parse().ok()?,
        s[13..15].parse().ok()?,
    )?;
    Some(date.and_time(time))
}

/// Parses an iCalendar date/date-time; returns the instant, whether it was a
/// date-only value, and the timezone name to record.
fn parse_ical_time(
    val: &str,
    params: &HashMap<String, String>,
) -> Option<(DateTime<Utc>, bool, String)> {
    let v = val.trim();
    if v.is_empty() {
        return None;
    }
    let mut tz_name = params
        .get("TZID")
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    let is_date_only = params
        .get("VALUE")
        .is_some_and(|s| s.eq_ignore_ascii_case("DATE"))
        || (v.len() == 8 && !v.contains('T'));
    if is_date_only {
        let tz = if tz_name.is_empty() {
            None
        } else {
            load_tz(&tz_name)
        };
        let date = parse_compact_date(v)?;
        let t = local_to_utc(tz, date.and_hms_opt(0, 0, 0)?)?;
        if tz_name.is_empty() {
            tz_name = "UTC".to_owned();
        }
        return Some((t, true, tz_name));
    }
    if v.ends_with(['Z', 'z']) {
        let naive = parse_compact_datetime(&v[..v.len() - 1])?;
        return Some((Utc.from_utc_datetime(&naive), false, "UTC".to_owned()));
    }
    let tz = if tz_name.is_empty() {
        tz_name = "UTC".to_owned();
        None
    } else {
        load_tz(&tz_name)
    };
    let naive = parse_compact_datetime(v)?;
    Some((local_to_utc(tz, naive)?, false, tz_name))
}

fn parse_ical_duration(val: &str) -> Option<chrono::Duration> {
    let upper = val.trim().to_uppercase();
    let s = upper.strip_prefix('+').unwrap_or(&upper);
    let s = s.strip_prefix('P')?;
    let mut total: i64 = 0;
    let mut in_time = false;
    let mut num: i64 = 0;
    let mut has_num = false;
    for c in s.chars() {
        if c == 'T' {
            in_time = true;
            continue;
        }
        if let Some(d) = c.to_digit(10) {
            num = num.saturating_mul(10).saturating_add(i64::from(d));
            has_num = true;
            continue;
        }
        if !has_num {
            return None;
        }
        let secs = match c {
            'W' => num.saturating_mul(7 * 24 * 3600),
            'D' => num.saturating_mul(24 * 3600),
            'H' => num.saturating_mul(3600),
            'M' if in_time => num.saturating_mul(60),
            'M' => 0,
            'S' => num,
            _ => return None,
        };
        total = total.saturating_add(secs);
        num = 0;
        has_num = false;
    }
    chrono::Duration::try_seconds(total)
}

fn parse_ical_attendee(val: &str, params: &HashMap<String, String>) -> Option<Attendee> {
    let mut v = val.trim();
    if v.len() >= 7 && v.is_char_boundary(7) && v[..7].eq_ignore_ascii_case("mailto:") {
        v = v[7..].trim();
    }
    if v.is_empty() {
        return None;
    }
    Some(Attendee {
        email: v.to_owned(),
        name: params
            .get("CN")
            .map(|s| s.trim().to_owned())
            .unwrap_or_default(),
        status: params
            .get("PARTSTAT")
            .map(|s| s.trim().to_lowercase())
            .unwrap_or_default(),
    })
}

/// Why a CalDAV URL was refused or a CalDAV request failed.
#[derive(Debug, thiserror::Error)]
pub enum CalDavError {
    #[error("caldav: {0}")]
    Invalid(String),
    #[error("caldav: build request: {0}")]
    Build(String),
    #[error("caldav: request failed: {0}")]
    Request(String),
    #[error("caldav: read response: {0}")]
    Read(String),
    #[error("caldav: server returned HTTP {status}: {body}")]
    Status { status: u16, body: String },
    #[error("caldav: parse multistatus XML: {0}")]
    Xml(String),
}

/// Enforces SSRF protections on CalDAV endpoints.
///
/// HTTPS is required for non-loopback hosts; loopback (`localhost`,
/// `127.0.0.1`, `::1`) is allowed on HTTP or HTTPS for local development and
/// tests. Private LAN, link-local, and cloud metadata addresses are rejected,
/// as are hostnames that resolve to them.
pub async fn validate_caldav_url(raw_url: &str) -> Result<Url, CalDavError> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return Err(CalDavError::Invalid("URL is required".to_owned()));
    }
    let parsed = Url::parse(trimmed)
        .map_err(|_| CalDavError::Invalid(format!("invalid URL {raw_url:?}")))?;
    let Some(host) = parsed.host() else {
        return Err(CalDavError::Invalid(format!("invalid URL {raw_url:?}")));
    };

    let (host_name, ip, is_loopback) = match host {
        url::Host::Domain(d) => {
            let d = d.to_lowercase();
            let local = d == "localhost";
            (d, None, local)
        }
        url::Host::Ipv4(a) => (a.to_string(), Some(IpAddr::V4(a)), a.is_loopback()),
        url::Host::Ipv6(a) => (
            a.to_string(),
            Some(IpAddr::V6(a)),
            a.to_canonical().is_loopback(),
        ),
    };
    if host_name.is_empty() {
        return Err(CalDavError::Invalid("URL missing hostname".to_owned()));
    }
    if let Some(ip) = ip
        && !is_loopback
        && is_blocked_addr(ip)
    {
        return Err(CalDavError::Invalid(format!(
            "blocked non-public IP \"{host_name}\""
        )));
    }

    match parsed.scheme() {
        "https" => {}
        "http" => {
            if !is_loopback {
                return Err(CalDavError::Invalid(format!(
                    "HTTPS is required for non-loopback host \"{host_name}\""
                )));
            }
        }
        other => {
            return Err(CalDavError::Invalid(format!(
                "unsupported scheme \"{other}\""
            )));
        }
    }

    // A hostname must not resolve to private, link-local, or loopback ranges.
    if !is_loopback
        && ip.is_none()
        && let Ok(addrs) = tokio::net::lookup_host((host_name.as_str(), 0)).await
    {
        for addr in addrs {
            let ip = addr.ip().to_canonical();
            if ip.is_loopback() || is_blocked_addr(ip) {
                return Err(CalDavError::Invalid(format!(
                    "host \"{host_name}\" resolves to blocked address {ip}"
                )));
            }
        }
    }
    Ok(parsed)
}

/// Private, link-local, multicast, and unspecified addresses (Go `isBlockedAddr`).
fn is_blocked_addr(addr: IpAddr) -> bool {
    match addr.to_canonical() {
        IpAddr::V4(a) => {
            a.is_private() || a.is_link_local() || a.is_multicast() || a.is_unspecified()
        }
        IpAddr::V6(a) => {
            let first = a.segments()[0];
            (first & 0xfe00) == 0xfc00 // unique local
                || (first & 0xffc0) == 0xfe80 // link-local unicast
                || a.is_multicast()
                || a.is_unspecified()
        }
    }
}

/// Fetches calendar events and todos via WebDAV REPORT calendar-query.
#[derive(Debug, Clone, Default)]
pub struct CalDavClient {
    pub http_client: Option<reqwest::Client>,
}

impl CalDavClient {
    /// Issues a CalDAV REPORT calendar-query for `[start, end]` and parses all
    /// returned calendar-data payloads.
    pub async fn fetch_range(
        &self,
        raw_url: &str,
        username: &str,
        password: &str,
        start: Option<DateTime<Utc>>,
        end: Option<DateTime<Utc>>,
    ) -> Result<ParsedCalendar, CalDavError> {
        let parsed = validate_caldav_url(raw_url).await?;
        let allowed_host = parsed.host_str().unwrap_or_default().to_lowercase();

        let client = match &self.http_client {
            Some(c) => c.clone(),
            None => reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(DEFAULT_CALDAV_TIMEOUT)
                .build()
                .map_err(|e| CalDavError::Build(e.to_string()))?,
        };

        let report_body = build_calendar_query_xml(start, end);
        let report = reqwest::Method::from_bytes(b"REPORT")
            .map_err(|e| CalDavError::Build(e.to_string()))?;
        let mut method = report;
        let mut body = Some(report_body);
        let mut target = parsed;
        let mut hops = 0;
        let resp = loop {
            let mut req = client.request(method.clone(), target.clone());
            if let Some(b) = &body {
                req = req
                    .header("Depth", "1")
                    .header("Content-Type", "application/xml; charset=utf-8")
                    .body(b.clone());
            }
            // Credentials only go to the configured host (or iCloud siblings),
            // so a redirect can never leak them.
            let host = target.host_str().unwrap_or_default().to_lowercase();
            if (!username.is_empty() || !password.is_empty()) && host_allowed(&allowed_host, &host)
            {
                req = req.basic_auth(username, Some(password));
            }
            let resp = req
                .send()
                .await
                .map_err(|e| CalDavError::Request(e.to_string()))?;
            let status = resp.status();
            if !status.is_redirection() {
                break resp;
            }
            let location = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|l| target.join(l).ok());
            let Some(next) = location else {
                break resp;
            };
            hops += 1;
            if hops > MAX_REDIRECTS {
                return Err(CalDavError::Request(
                    "stopped after 10 redirects".to_owned(),
                ));
            }
            // Like Go: 301/302/303 become a body-less GET; 307/308 replay.
            if matches!(status.as_u16(), 301..=303) {
                method = reqwest::Method::GET;
                body = None;
            }
            target = next;
        };

        let status = resp.status();
        let mut resp = resp;
        let mut data: Vec<u8> = Vec::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| CalDavError::Read(e.to_string()))?
        {
            let room = MAX_CALDAV_BODY_BYTES - data.len();
            if chunk.len() >= room {
                data.extend_from_slice(&chunk[..room]);
                break;
            }
            data.extend_from_slice(&chunk);
        }
        if !status.is_success() {
            let text = String::from_utf8_lossy(&data);
            let mut msg = text.trim().to_owned();
            if msg.len() > 200 {
                let mut cut = 200;
                while !msg.is_char_boundary(cut) {
                    cut -= 1;
                }
                msg.truncate(cut);
            }
            return Err(CalDavError::Status {
                status: status.as_u16(),
                body: msg,
            });
        }

        let cal_datas = extract_calendar_data_xml(&data).map_err(CalDavError::Xml)?;
        let mut merged = ParsedCalendar::default();
        for raw_ics in cal_datas {
            let cal = parse_icalendar(&raw_ics);
            if merged.calendar_name.is_empty() && !cal.calendar_name.is_empty() {
                merged.calendar_name = cal.calendar_name;
            }
            merged.events.extend(cal.events);
            merged.todos.extend(cal.todos);
        }
        Ok(merged)
    }
}

fn build_calendar_query_xml(start: Option<DateTime<Utc>>, end: Option<DateTime<Utc>>) -> String {
    let time_range = match (start, end) {
        (Some(s), Some(e)) => format!(
            "<c:time-range start=\"{}\" end=\"{}\"/>",
            s.format(ICAL_UTC_FORMAT),
            e.format(ICAL_UTC_FORMAT)
        ),
        _ => String::new(),
    };
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\
         <c:calendar-query xmlns:d=\"DAV:\" xmlns:c=\"urn:ietf:params:xml:ns:caldav\">\
         <d:prop><d:getetag/><c:calendar-data/></d:prop>\
         <c:filter><c:comp-filter name=\"VCALENDAR\">\
         <c:comp-filter name=\"VEVENT\">{time_range}</c:comp-filter>\
         </c:comp-filter></c:filter>\
         </c:calendar-query>"
    )
}

/// Extracts all `<calendar-data>` element texts regardless of XML namespace
/// prefix (e.g. `C:calendar-data`, `cal:calendar-data`, `calendar-data`).
fn extract_calendar_data_xml(data: &[u8]) -> Result<Vec<String>, String> {
    let input = String::from_utf8_lossy(data);
    let mut reader = Reader::from_str(&input);
    reader.config_mut().trim_text(false);
    let mut out = Vec::new();
    // Text of the open calendar-data element and its nesting depth.
    let mut active: Option<(String, usize)> = None;
    loop {
        match reader.read_event().map_err(|e| e.to_string())? {
            XmlEvent::Start(e) => {
                if let Some((_, depth)) = active.as_mut() {
                    *depth += 1;
                } else if e
                    .local_name()
                    .as_ref()
                    .eq_ignore_ascii_case("calendar-data")
                {
                    active = Some((String::new(), 0));
                }
            }
            XmlEvent::Empty(_) => {}
            XmlEvent::End(_) => {
                if let Some((text, depth)) = active.as_mut() {
                    if *depth == 0 {
                        if !text.trim().is_empty() {
                            out.push(std::mem::take(text));
                        }
                        active = None;
                    } else {
                        *depth -= 1;
                    }
                }
            }
            XmlEvent::Text(t) => {
                if let Some((text, _)) = active.as_mut() {
                    text.push_str(t.as_ref());
                }
            }
            XmlEvent::CData(t) => {
                if let Some((text, _)) = active.as_mut() {
                    text.push_str(t.as_ref());
                }
            }
            XmlEvent::GeneralRef(r) => {
                if let Some((text, _)) = active.as_mut() {
                    let name: &str = r.as_ref();
                    match xml_entity(name) {
                        Some(c) => text.push(c),
                        None => return Err(format!("unresolved entity &{name};")),
                    }
                }
            }
            XmlEvent::Eof => break,
            _ => {}
        }
    }
    Ok(out)
}

fn xml_entity(name: &str) -> Option<char> {
    match name {
        "lt" => Some('<'),
        "gt" => Some('>'),
        "amp" => Some('&'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        _ => {
            let num = name.strip_prefix('#')?;
            let code = match num.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                None => num.parse().ok()?,
            };
            char::from_u32(code)
        }
    }
}

/// Basic Auth goes only to the configured CalDAV host or `*.icloud.com`
/// subdomains so redirects can never leak credentials.
pub(crate) fn host_allowed(allowed_host: &str, host: &str) -> bool {
    if host.is_empty() {
        return false;
    }
    if host == allowed_host {
        return true;
    }
    if allowed_host.ends_with(".icloud.com") || allowed_host == "icloud.com" {
        return host == "icloud.com" || host.ends_with(".icloud.com");
    }
    false
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use chrono::{TimeZone, Timelike};
    use uuid::Uuid;

    use super::*;
    use crate::calendar::testenv::{Captured, spawn_server};

    #[test]
    fn parse_icalendar_vevent_and_vtodo() {
        let raw = [
            "BEGIN:VCALENDAR",
            "VERSION:2.0",
            "X-WR-CALNAME:Work\\, Team",
            "BEGIN:VEVENT",
            "UID:evt-utc-1",
            "DTSTART:20261201T140000Z",
            "DTEND:20261201T153000Z",
            "SUMMARY:Design Review\\, Q4",
            "DESCRIPTION:Line one\\nLine two with \\; semicolon and ",
            " folded continuation\\\\end",
            "LOCATION:Room 4B\\, HQ",
            "URL:https://meet.example.com/abc",
            "STATUS:TENTATIVE",
            "RRULE:FREQ=WEEKLY;BYDAY=TU",
            r#"ATTENDEE;CN="Alice, Eng";PARTSTAT=ACCEPTED:mailto:alice@example.com"#,
            r"ATTENDEE;CN=Bob;PARTSTAT=NEEDS-ACTION:mailto:bob@example.com",
            "END:VEVENT",
            "BEGIN:VEVENT",
            "UID:evt-tz-2",
            "DTSTART;TZID=America/New_York:20261202T090000",
            "DTEND;TZID=America/New_York:20261202T100000",
            "SUMMARY:NYC Standup",
            "END:VEVENT",
            "BEGIN:VEVENT",
            "UID:evt-allday-3",
            "DTSTART;VALUE=DATE:20261225",
            "DTEND;VALUE=DATE:20261226",
            "SUMMARY:Holiday",
            "END:VEVENT",
            "BEGIN:VTODO",
            "UID:todo-1",
            "SUMMARY:Submit expenses",
            "DESCRIPTION:Attach receipts\\nBefore Friday",
            "DUE:20261204T170000Z",
            "PRIORITY:1",
            "STATUS:COMPLETED",
            "COMPLETED:20261203T120000Z",
            "END:VTODO",
            "END:VCALENDAR",
        ]
        .join("\r\n");

        let cal = parse_icalendar(&raw);
        assert_eq!(cal.calendar_name, "Work, Team");
        assert_eq!(cal.events.len(), 3);

        let ev1 = &cal.events[0];
        assert_eq!(ev1.external_id, "evt-utc-1");
        assert_eq!(ev1.title, "Design Review, Q4");
        assert_eq!(
            ev1.notes,
            "Line one\nLine two with ; semicolon and folded continuation\\end"
        );
        assert_eq!(ev1.location, "Room 4B, HQ");
        assert_eq!(ev1.url, "https://meet.example.com/abc");
        assert_eq!(ev1.status, "tentative");
        assert_eq!(ev1.recurrence_rule, "FREQ=WEEKLY;BYDAY=TU");
        assert_eq!(ev1.attendees.len(), 2);
        assert_eq!(ev1.attendees[0].email, "alice@example.com");
        assert_eq!(ev1.attendees[0].name, "Alice, Eng");
        assert_eq!(ev1.attendees[0].status, "accepted");

        let ev2 = &cal.events[1];
        assert_eq!(ev2.timezone, "America/New_York");
        // 09:00 EST (UTC-5 in December) == 14:00 UTC.
        assert_eq!(ev2.start_at.map(|t| t.hour()), Some(14));
        assert_eq!(ev2.end_at.map(|t| t.hour()), Some(15));

        let ev3 = &cal.events[2];
        assert!(ev3.all_day);
        assert_eq!(
            ev3.start_at,
            Some(Utc.with_ymd_and_hms(2026, 12, 25, 0, 0, 0).unwrap())
        );
        assert_eq!(
            ev3.end_at,
            Some(Utc.with_ymd_and_hms(2026, 12, 26, 0, 0, 0).unwrap())
        );

        assert_eq!(cal.todos.len(), 1);
        let td = &cal.todos[0];
        assert_eq!(td.external_id, "todo-1");
        assert_eq!(td.title, "Submit expenses");
        assert_eq!(td.priority, 1);
        assert!(td.completed);
        assert!(td.due_at.is_some() && td.completed_at.is_some());
    }

    #[test]
    fn parse_icalendar_defaults_end_from_duration_or_kind() {
        let raw = "BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:a\nDTSTART:20261201T100000Z\nDURATION:PT90M\nSUMMARY:A\nEND:VEVENT\n\
                   BEGIN:VEVENT\nUID:b\nDTSTART:20261201T100000Z\nSUMMARY:B\nEND:VEVENT\n\
                   BEGIN:VEVENT\nUID:c\nDTSTART;VALUE=DATE:20261201\nSUMMARY:C\nEND:VEVENT\nEND:VCALENDAR";
        let cal = parse_icalendar(raw);
        let span = |i: usize| cal.events[i].end_at.unwrap() - cal.events[i].start_at.unwrap();
        assert_eq!(span(0), chrono::Duration::minutes(90));
        assert_eq!(span(1), chrono::Duration::hours(1));
        assert_eq!(span(2), chrono::Duration::hours(24));
    }

    #[test]
    fn format_vevent_round_trip() {
        let now = Utc::now();
        let ev = Event {
            id: Uuid::new_v4(),
            workspace_id: Uuid::nil(),
            user_id: Uuid::nil(),
            source_id: None,
            external_id: "roundtrip-uid-1".to_owned(),
            calendar_name: String::new(),
            calendar_color: String::new(),
            title: "1:1, Sync; Notes".to_owned(),
            notes: "Agenda:\n- Roadmap\n- Hiring".to_owned(),
            location: "Cafe, Floor 2".to_owned(),
            location_title: String::new(),
            location_lat: None,
            location_lng: None,
            url: "https://vesper.local/meetings/1".to_owned(),
            start_at: Utc.with_ymd_and_hms(2026, 12, 5, 16, 0, 0).unwrap(),
            end_at: Utc.with_ymd_and_hms(2026, 12, 5, 16, 45, 0).unwrap(),
            all_day: false,
            timezone: String::new(),
            status: "confirmed".to_owned(),
            attendees: vec![Attendee {
                email: "jane@example.com".to_owned(),
                name: "Jane Doe".to_owned(),
                status: "accepted".to_owned(),
            }],
            recurrence_rule: "FREQ=WEEKLY".to_owned(),
            created_at: now,
            updated_at: now,
        };

        let parsed = parse_icalendar(&format_vevent(&ev));
        assert_eq!(parsed.events.len(), 1);
        let got = &parsed.events[0];
        assert_eq!(got.external_id, ev.external_id);
        assert_eq!(got.title, ev.title);
        assert_eq!(got.notes, ev.notes);
        assert_eq!(got.location, ev.location);
        assert_eq!(got.url, ev.url);
        assert_eq!(got.recurrence_rule, ev.recurrence_rule);
        assert_eq!(got.start_at, Some(ev.start_at));
        assert_eq!(got.end_at, Some(ev.end_at));
        assert_eq!(got.attendees.len(), 1);
        assert_eq!(got.attendees[0].email, "jane@example.com");
        assert_eq!(got.attendees[0].name, "Jane Doe");
    }

    #[tokio::test]
    async fn validate_caldav_url_ssrf() {
        for u in [
            "https://caldav.icloud.com/12345/calendars/",
            "http://127.0.0.1:8080/dav",
            "http://localhost:8080/dav",
            "https://127.0.0.1:8443/dav",
        ] {
            assert!(
                validate_caldav_url(u).await.is_ok(),
                "{u} should be allowed"
            );
        }
        for u in [
            "",
            "ftp://caldav.icloud.com/dav",
            "http://example.com/dav",
            "https://169.254.169.254/latest/meta-data/",
            "https://10.0.0.1/dav",
            "https://192.168.1.10/dav",
            "https://172.16.5.1/dav",
            "https://[fe80::1]/dav",
        ] {
            assert!(
                validate_caldav_url(u).await.is_err(),
                "{u} should be blocked"
            );
        }
    }

    #[tokio::test]
    async fn caldav_client_fetch_range() {
        let seen: Arc<Mutex<Vec<Captured>>> = Arc::default();
        let log = Arc::clone(&seen);
        let base = spawn_server(move |req| {
            log.lock().unwrap().push(req.clone());
            (
                207,
                r#"<?xml version="1.0" encoding="utf-8"?>
<D:multistatus xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav">
  <D:response>
    <D:href>/cal/evt1.ics</D:href>
    <D:propstat>
      <D:prop>
        <D:getetag>"etag-1"</D:getetag>
        <C:calendar-data>BEGIN:VCALENDAR
VERSION:2.0
BEGIN:VEVENT
UID:caldav-evt-1
DTSTART:20261210T100000Z
DTEND:20261210T110000Z
SUMMARY:Architecture Sync &amp; Plan
END:VEVENT
END:VCALENDAR</C:calendar-data>
      </D:prop>
      <D:status>HTTP/1.1 200 OK</D:status>
    </D:propstat>
  </D:response>
  <D:response>
    <D:href>/cal/todo1.ics</D:href>
    <D:propstat>
      <D:prop>
        <C:calendar-data>BEGIN:VCALENDAR
VERSION:2.0
BEGIN:VTODO
UID:caldav-todo-1
SUMMARY:Review RFC
PRIORITY:2
END:VTODO
END:VCALENDAR</C:calendar-data>
      </D:prop>
      <D:status>HTTP/1.1 200 OK</D:status>
    </D:propstat>
  </D:response>
</D:multistatus>"#
                    .to_owned(),
            )
        })
        .await;

        let client = CalDavClient::default();
        let start = Utc.with_ymd_and_hms(2026, 12, 1, 0, 0, 0).unwrap();
        let end = Utc.with_ymd_and_hms(2026, 12, 31, 0, 0, 0).unwrap();
        let cal = client
            .fetch_range(
                &format!("{base}/cal/"),
                "alice@icloud.com",
                "app-pass-123",
                Some(start),
                Some(end),
            )
            .await
            .expect("fetch_range");

        let reqs = seen.lock().unwrap();
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].method, "REPORT");
        assert_eq!(reqs[0].headers.get("depth").map(String::as_str), Some("1"));
        assert_eq!(
            reqs[0].basic_auth(),
            Some(("alice@icloud.com".to_owned(), "app-pass-123".to_owned()))
        );
        assert!(reqs[0].body.contains("calendar-query"));
        assert!(reqs[0].body.contains("20261201T000000Z"));

        assert_eq!(cal.events.len(), 1);
        assert_eq!(cal.events[0].external_id, "caldav-evt-1");
        assert_eq!(cal.events[0].title, "Architecture Sync & Plan");
        assert_eq!(cal.todos.len(), 1);
        assert_eq!(cal.todos[0].external_id, "caldav-todo-1");
        assert_eq!(cal.todos[0].priority, 2);
    }

    #[tokio::test]
    async fn caldav_client_reports_http_errors() {
        let base = spawn_server(|_| (500, "upstream failure".to_owned())).await;
        let err = CalDavClient::default()
            .fetch_range(&format!("{base}/cal/"), "u", "p", None, None)
            .await
            .expect_err("500 must fail");
        assert_eq!(
            err.to_string(),
            "caldav: server returned HTTP 500: upstream failure"
        );
    }

    #[test]
    fn scoped_basic_auth_host_allowed() {
        let allowed = "p123-caldav.icloud.com";
        assert!(
            host_allowed(allowed, "p123-caldav.icloud.com"),
            "exact host"
        );
        assert!(
            host_allowed(allowed, "p999-caldav.icloud.com"),
            "*.icloud.com"
        );
        assert!(!host_allowed(allowed, "evil-icloud.com"), "unrelated host");
        assert!(!host_allowed("example.com", "p1.icloud.com"));
    }
}
