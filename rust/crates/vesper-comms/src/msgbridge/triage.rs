//! Deterministic 0-LLM-token inbound triage command parser and Crockford Base32 code generator.
//! Ported from `server/internal/msgbridge/triage.go`.

use std::time::Duration;

use rand::Rng as _;
use serde::{Deserialize, Serialize};

/// Excludes I, L, O, U so triage codes are unambiguous on a phone keyboard.
const CROCKFORD_ALPHABET: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// Generates a 4-character Crockford Base32 code (e.g. `"A14K"`).
pub fn generate_triage_code() -> String {
    let mut rng = rand::thread_rng();
    let mut out = String::with_capacity(4);
    for _ in 0..4 {
        let idx = rng.gen_range(0..CROCKFORD_ALPHABET.len());
        out.push(CROCKFORD_ALPHABET[idx] as char);
    }
    out
}

/// Classifies an inbound message parsed with 0 LLM tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandKind {
    Pending,
    Approve,
    Confirm,
    Reject,
    Snooze,
    Chat,
}

impl std::fmt::Display for CommandKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            Self::Pending => "pending",
            Self::Approve => "approve",
            Self::Confirm => "confirm",
            Self::Reject => "reject",
            Self::Snooze => "snooze",
            Self::Chat => "chat",
        };
        f.write_str(s)
    }
}

/// Deterministic result of parsing an inbound message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedCommand {
    pub kind: CommandKind,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<Duration>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub space_slug: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub persona: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub prompt_text: String,
}

/// Deterministically parses fast-path triage commands with 0 LLM tokens.
/// Any non-command text falls back to [`CommandKind::Chat`] with optional
/// `#space` and `@persona` prefix routing.
pub fn parse_inbound(raw: &str) -> ParsedCommand {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return ParsedCommand {
            kind: CommandKind::Pending,
            code: String::new(),
            duration: None,
            space_slug: String::new(),
            persona: String::new(),
            prompt_text: String::new(),
        };
    }
    let fields: Vec<&str> = trimmed.split_whitespace().collect();
    let verb = fields[0].to_ascii_lowercase();

    match verb.as_str() {
        "pending" | "list" | "inbox" if fields.len() == 1 => {
            return ParsedCommand {
                kind: CommandKind::Pending,
                code: String::new(),
                duration: None,
                space_slug: String::new(),
                persona: String::new(),
                prompt_text: String::new(),
            };
        }
        "approve" | "yes" | "ok" if fields.len() >= 2 => {
            return ParsedCommand {
                kind: CommandKind::Approve,
                code: normalize_code(fields[1]),
                duration: None,
                space_slug: String::new(),
                persona: String::new(),
                prompt_text: String::new(),
            };
        }
        "confirm" if fields.len() >= 2 => {
            return ParsedCommand {
                kind: CommandKind::Confirm,
                code: normalize_code(fields[1]),
                duration: None,
                space_slug: String::new(),
                persona: String::new(),
                prompt_text: String::new(),
            };
        }
        "reject" | "no" | "deny" | "decline" if fields.len() >= 2 => {
            return ParsedCommand {
                kind: CommandKind::Reject,
                code: normalize_code(fields[1]),
                duration: None,
                space_slug: String::new(),
                persona: String::new(),
                prompt_text: String::new(),
            };
        }
        "snooze" if fields.len() >= 2 => {
            let dur = fields
                .get(2)
                .and_then(|s| parse_snooze_duration(s))
                .unwrap_or(Duration::from_secs(3600));
            return ParsedCommand {
                kind: CommandKind::Snooze,
                code: normalize_code(fields[1]),
                duration: Some(dur),
                space_slug: String::new(),
                persona: String::new(),
                prompt_text: String::new(),
            };
        }
        _ => {}
    }

    let mut space_slug = String::new();
    let mut persona = String::new();
    let mut idx = 0;
    while idx < fields.len() {
        let tok = fields[idx];
        if let Some(rest) = tok.strip_prefix('#')
            && !rest.is_empty()
            && space_slug.is_empty()
        {
            space_slug = rest.to_ascii_lowercase();
            idx += 1;
            continue;
        }
        if let Some(rest) = tok.strip_prefix('@')
            && !rest.is_empty()
            && persona.is_empty()
        {
            persona = rest.to_string();
            idx += 1;
            continue;
        }
        break;
    }
    let prompt_joined = fields[idx..].join(" ");
    let prompt = if prompt_joined.trim().is_empty() {
        trimmed.to_string()
    } else {
        prompt_joined.trim().to_string()
    };
    ParsedCommand {
        kind: CommandKind::Chat,
        code: String::new(),
        duration: None,
        space_slug,
        persona,
        prompt_text: prompt,
    }
}

fn normalize_code(code: &str) -> String {
    code.trim()
        .trim_matches(|c: char| {
            matches!(c, '[' | ']' | '(' | ')' | '.' | ',' | '!' | '?' | ':' | ';')
        })
        .to_ascii_uppercase()
}

pub(crate) fn parse_snooze_duration(s: &str) -> Option<Duration> {
    let lower = s.trim().to_ascii_lowercase();
    match lower.as_str() {
        "tomorrow" => return Some(Duration::from_secs(24 * 3600)),
        "tonight" => return Some(Duration::from_secs(6 * 3600)),
        _ => {}
    }
    if let Some(days_str) = lower.strip_suffix('d')
        && let Ok(days) = days_str.parse::<f64>()
        && days > 0.0
        && days.is_finite()
    {
        return Some(Duration::from_secs_f64(days * 86_400.0));
    }
    parse_go_duration(&lower)
}

/// Parses simple Go-style durations (`30m`, `2h`, `1h30m`, `90s`).
fn parse_go_duration(s: &str) -> Option<Duration> {
    if s.is_empty() {
        return None;
    }
    let mut total_secs = 0.0f64;
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let num_start = i;
        while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
            i += 1;
        }
        if i == num_start {
            return None;
        }
        let val: f64 = s[num_start..i].parse().ok()?;
        let unit_start = i;
        while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
            i += 1;
        }
        let unit = &s[unit_start..i];
        let mult = match unit {
            "s" => 1.0,
            "m" => 60.0,
            "h" => 3600.0,
            "ms" => 0.001,
            _ => return None,
        };
        total_secs += val * mult;
    }
    if total_secs > 0.0 && total_secs.is_finite() {
        Some(Duration::from_secs_f64(total_secs))
    } else {
        None
    }
}
