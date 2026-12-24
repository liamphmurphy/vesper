//! Memory UI, Persona UI, Provider/API Secrets, Workspace Setup, and Dev Workspace helpers
//! (`SettingsHelpers.swift`).

use std::collections::HashSet;

// MARK: - Memory helpers

/// A parsed memory import entry.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetMemoryImportEntry {
    pub body: String,
    pub summary: String,
    pub tags: Vec<String>,
    pub title: String,
    pub kind: String,
}

/// `"a, B ,a,,c"` -> `["a", "b", "c"]`: lowercase, trimmed, `#` stripped, deduped, <=40 chars, max 12.
#[uniffi::export]
pub fn sh_set_memory_parse_tags(text: String) -> Vec<String> {
    let mut out = Vec::new();
    for raw in text.split(',') {
        let trimmed = raw.trim().trim_start_matches('#').trim().to_lowercase();
        if !trimmed.is_empty() && trimmed.chars().count() <= 40 && !out.contains(&trimmed) {
            out.push(trimmed);
            if out.len() >= 12 {
                break;
            }
        }
    }
    out
}

// MARK: - Persona helpers

// MARK: - Provider & API Secrets helpers

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetProviderConnection {
    pub name: String,
    pub label: String,
    pub symbol_name: String,
    pub unlocks: Vec<String>,
    pub without: String,
    pub required: bool,
    pub sign_in: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShSetSignInViewState {
    Starting,
    Open {
        url: String,
        code: String,
        paste_back: bool,
    },
    Verifying,
    Done,
    Failed {
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetApiSecretOAuthPreset {
    pub value: String,
    pub label: String,
    pub authorize_url: String,
    pub token_url: String,
    pub hosts: Vec<String>,
    pub scopes_hint: String,
    pub scopes_required: bool,
}

fn connections_list() -> Vec<ShSetProviderConnection> {
    vec![
        ShSetProviderConnection {
            name: "harness:anthropic".into(),
            label: "Anthropic".into(),
            symbol_name: "key".into(),
            unlocks: vec!["Claude Code".into()],
            without: "Claude Code runs fail at start.".into(),
            required: true,
            sign_in: Some("claude".into()),
        },
        ShSetProviderConnection {
            name: "harness:openai".into(),
            label: "OpenAI".into(),
            symbol_name: "key".into(),
            unlocks: vec!["Codex".into()],
            without: "Codex runs fail at start.".into(),
            required: true,
            sign_in: Some("codex".into()),
        },
        ShSetProviderConnection {
            name: "harness:google".into(),
            label: "Google (Antigravity)".into(),
            symbol_name: "key".into(),
            unlocks: vec!["Antigravity".into()],
            without: "Optional. Antigravity runs and its image generation stay off.".into(),
            required: false,
            sign_in: Some("antigravity".into()),
        },
        ShSetProviderConnection {
            name: "git:ssh".into(),
            label: "GitHub SSH key".into(),
            symbol_name: "key".into(),
            unlocks: vec!["Clone & push over SSH".into()],
            without: "Runs can’t clone or push space repositories.".into(),
            required: false,
            sign_in: None,
        },
        ShSetProviderConnection {
            name: "git:pat".into(),
            label: "GitHub token".into(),
            symbol_name: "chevron.left.forwardslash.chevron.right".into(),
            unlocks: vec!["gh pull requests".into()],
            without: "Optional with SSH. Without it agents push but can’t open PRs.".into(),
            required: false,
            sign_in: Some("github".into()),
        },
    ]
}

#[uniffi::export]
pub fn sh_set_provider_sign_in_step(provider: String) -> Option<String> {
    let s = match provider.as_str() {
        "claude" => "Sign in to Claude, then paste the code it shows below.",
        "codex" => "Sign in to ChatGPT and enter this code.",
        "antigravity" => {
            "Sign in with Google, then paste the authorization code or callback URL below."
        }
        "github" => "Sign in to GitHub and enter this code. Vesper stores the token as git:pat.",
        _ => return None,
    };
    Some(s.to_string())
}

#[uniffi::export]
pub fn sh_set_provider_missing_connection_names(present_names: Vec<String>) -> Vec<String> {
    let present: HashSet<String> = present_names.into_iter().collect();
    connections_list()
        .into_iter()
        .filter(|c| c.required && !present.contains(&c.name))
        .map(|c| c.name)
        .collect()
}

#[uniffi::export]
pub fn sh_set_provider_sign_in_view(
    status: String,
    error: String,
    url: String,
    user_code: String,
    needs_code: bool,
) -> ShSetSignInViewState {
    match status.as_str() {
        "done" => return ShSetSignInViewState::Done,
        "failed" => {
            return ShSetSignInViewState::Failed {
                message: if error.is_empty() {
                    "The sign-in didn’t finish.".into()
                } else {
                    error
                },
            };
        }
        "cancelled" => {
            return ShSetSignInViewState::Failed {
                message: "The sign-in was cancelled.".into(),
            };
        }
        "verifying" => return ShSetSignInViewState::Verifying,
        _ => {}
    }
    if url.is_empty() {
        return ShSetSignInViewState::Starting;
    }
    if status == "running" && user_code.is_empty() && !needs_code {
        return ShSetSignInViewState::Verifying;
    }
    ShSetSignInViewState::Open {
        url,
        code: user_code,
        paste_back: needs_code,
    }
}

/// Parses an RFC-3339 / ISO-8601 timestamp (`YYYY-MM-DDTHH:MM:SS(.frac)?(Z|[+-]HH:MM)`) into Unix seconds.
pub(crate) fn parse_iso8601_epoch(raw: &str) -> Option<f64> {
    let s = raw.trim();
    if s.len() < 20 {
        return None;
    }
    let bytes = s.as_bytes();
    if bytes[4] != b'-' || bytes[7] != b'-' || (bytes[10] != b'T' && bytes[10] != b't') {
        return None;
    }
    let year: i64 = s[0..4].parse().ok()?;
    let month: i64 = s[5..7].parse().ok()?;
    let day: i64 = s[8..10].parse().ok()?;
    if bytes[13] != b':' || bytes[16] != b':' {
        return None;
    }
    let hour: i64 = s[11..13].parse().ok()?;
    let minute: i64 = s[14..16].parse().ok()?;
    let second: i64 = s[17..19].parse().ok()?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=60).contains(&second)
    {
        return None;
    }
    let rest = &s[19..];
    let (frac_secs, tz_part) = if let Some(after_dot) = rest.strip_prefix('.') {
        let digits_len = after_dot.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits_len == 0 {
            return None;
        }
        let frac_str = format!("0.{}", &after_dot[..digits_len]);
        let frac: f64 = frac_str.parse().ok()?;
        (frac, &after_dot[digits_len..])
    } else {
        (0.0, rest)
    };
    let tz_offset_secs: i64 = if tz_part == "Z" || tz_part == "z" {
        0
    } else if tz_part.len() == 6
        && (tz_part.starts_with('+') || tz_part.starts_with('-'))
        && tz_part.as_bytes()[3] == b':'
    {
        let sign: i64 = if tz_part.starts_with('+') { 1 } else { -1 };
        let th: i64 = tz_part[1..3].parse().ok()?;
        let tm: i64 = tz_part[4..6].parse().ok()?;
        sign * (th * 3600 + tm * 60)
    } else {
        return None;
    };
    let days = days_from_civil(year, month, day);
    let secs = days * 86_400 + hour * 3600 + minute * 60 + second - tz_offset_secs;
    Some(secs as f64 + frac_secs)
}

/// Howard Hinnant's civil-to-days algorithm (days since 1970-01-01).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

// MARK: - Workspace Setup & Image Engine helpers

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetImageEngineOptionInput {
    pub engine: String,
    pub label: String,
    pub available: bool,
    pub model: Option<String>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetImageEngineChoice {
    pub value: String,
    pub label: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetHarnessModelHealthInput {
    pub label: String,
    pub available: bool,
    pub checking: bool,
    pub unavailable_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetHarnessHealth {
    pub ready: bool,
    pub checking: bool,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetRunnerSlotInput {
    pub backend: String,
    pub max_concurrent: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetSetupChecklistItem {
    pub id: String,
    pub label: String,
    pub href: String,
    pub link_label: String,
    pub done: bool,
    pub detail: String,
}

#[uniffi::export]
pub fn sh_set_image_engine_choices(
    options: Vec<ShSetImageEngineOptionInput>,
) -> Vec<ShSetImageEngineChoice> {
    let connected: Vec<&str> = options
        .iter()
        .filter(|o| o.available)
        .map(|o| o.label.as_str())
        .collect();
    let auto_detail = if connected.is_empty() {
        "No image engine is connected yet. Connect Codex, Antigravity, or Gemini API first."
            .to_string()
    } else {
        format!("Use the first connected: {}.", connected.join(", then "))
    };
    let mut out = vec![ShSetImageEngineChoice {
        value: "auto".into(),
        label: "Auto".into(),
        detail: auto_detail,
    }];
    for opt in options {
        let detail = if opt.available {
            if let Some(m) = opt.model.as_deref().filter(|s| !s.is_empty()) {
                format!("Connected · {m}")
            } else {
                "Connected".into()
            }
        } else if let Some(r) = opt.reason.as_deref().filter(|s| !s.is_empty()) {
            format!("Not connected: {r}")
        } else {
            "Not connected".into()
        };
        out.push(ShSetImageEngineChoice {
            value: opt.engine,
            label: opt.label,
            detail,
        });
    }
    out
}

#[uniffi::export]
pub fn sh_set_harness_health(groups: Vec<ShSetHarnessModelHealthInput>) -> ShSetHarnessHealth {
    let reasons = groups
        .iter()
        .filter(|g| !g.available)
        .map(|g| {
            format!(
                "{}: {}",
                g.label,
                g.unavailable_reason.as_deref().unwrap_or("not configured")
            )
        })
        .collect();
    ShSetHarnessHealth {
        ready: groups.iter().any(|g| g.available),
        checking: groups.iter().any(|g| g.checking),
        reasons,
    }
}

#[uniffi::export]
pub fn sh_set_setup_checklist(
    repos_count: i64,
    first_work_space_id: Option<String>,
    harness_secret_set: bool,
    harness_models: Vec<ShSetHarnessModelHealthInput>,
    runner_online: bool,
    runner_starting: bool,
    runners: Vec<ShSetRunnerSlotInput>,
) -> Vec<ShSetSetupChecklistItem> {
    let health = sh_set_harness_health(harness_models);
    let secret_done = harness_secret_set || health.ready;
    let mut backends = Vec::new();
    for r in &runners {
        if !backends.contains(&r.backend) {
            backends.push(r.backend.clone());
        }
    }
    let slots: i64 = runners.iter().map(|r| r.max_concurrent).sum();
    let repo_href = first_work_space_id
        .map(|id| format!("/spaces/{id}"))
        .unwrap_or_else(|| "/spaces/new?work=1".into());
    let repo_detail = if repos_count > 0 {
        format!(
            "{repos_count} {} a repository",
            if repos_count == 1 {
                "space has"
            } else {
                "spaces have"
            }
        )
    } else {
        "Without one, coding chats start in an empty workspace and can’t push.".into()
    };
    let secret_detail = if secret_done {
        "A harness can run agents".into()
    } else if health.reasons.is_empty() {
        "No harness is available.".into()
    } else {
        health.reasons.join(" · ")
    };
    let runner_detail = if runner_online {
        format!(
            "{} {} online · {} · {} {}",
            runners.len(),
            if runners.len() == 1 {
                "runner"
            } else {
                "runners"
            },
            backends.join(", "),
            slots,
            if slots == 1 { "slot" } else { "slots" }
        )
    } else if runner_starting {
        "Runner is starting…".into()
    } else {
        "No runner online. Active chats wait until a runner connects.".into()
    };

    vec![
        ShSetSetupChecklistItem {
            id: "repo".into(),
            label: "Connect a repository to a space".into(),
            href: repo_href,
            link_label: "Spaces".into(),
            done: repos_count > 0,
            detail: repo_detail,
        },
        ShSetSetupChecklistItem {
            id: "secret".into(),
            label: "Add at least one provider credential".into(),
            href: "/settings#secrets".into(),
            link_label: "Provider credentials".into(),
            done: secret_done,
            detail: secret_detail,
        },
        ShSetSetupChecklistItem {
            id: "runner".into(),
            label: "Check the runner backend".into(),
            href: "/settings#runners".into(),
            link_label: "Runner backends".into(),
            done: runner_online,
            detail: runner_detail,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_tags_normalize_and_cap() {
        assert_eq!(
            sh_set_memory_parse_tags(" a, #B ,a,,c , #Foo ".into()),
            vec!["a", "b", "c", "foo"]
        );
        let many = (1..=20)
            .map(|i| format!("t{i}"))
            .collect::<Vec<_>>()
            .join(",");
        assert_eq!(sh_set_memory_parse_tags(many).len(), 12);
    }

    #[test]
    fn provider_missing_connection_names() {
        assert_eq!(
            sh_set_provider_missing_connection_names(vec!["harness:anthropic".into()]),
            vec!["harness:openai"]
        );
    }
}
