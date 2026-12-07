//! Memory UI, Persona UI, Provider/API Secrets, Workspace Setup, and Dev Workspace helpers
//! (`SettingsHelpers.swift`).

use std::collections::HashSet;
use std::sync::OnceLock;

use regex::Regex;
use serde_json::Value;

use super::palette_tokens::{
    sh_set_palette_contrast, sh_set_palette_is_opaque_hex, sh_set_palette_readable,
};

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

/// Result of parsing pasted memory import text.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetMemoryImportResult {
    pub entries: Vec<ShSetMemoryImportEntry>,
    pub skipped: i64,
    pub error: Option<String>,
}

/// Flattened memory record for markdown export.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetMemoryExportItem {
    pub id: String,
    pub title: String,
    pub summary: String,
    pub body: String,
    pub kind: String,
    pub tags: Vec<String>,
    pub source: String,
    pub created_at: String,
    pub updated_at: String,
    pub persona_id: Option<String>,
    pub superseded_by: Option<String>,
}

const MEMORY_TYPES: &[&str] = &[
    "preference",
    "fact",
    "project",
    "person",
    "work",
    "life",
    "other",
];
const MEMORY_IMPORT_MAX: usize = 200;

const MEMORY_IMPORT_PROMPT: &str = "\
I'm moving to a new personal assistant called Vesper and want to bring over what you know about me. List everything you remember about me from our conversations and your saved memory: my preferences, facts about me, the people in my life, my work and projects, and anything else a personal assistant should know. Leave out passwords, API keys, tokens and other secrets.

Reply with only one JSON code block in exactly this shape, one object per distinct thing:

```json
{\"memories\": [
  {\"title\": \"Prefers metric units\", \"summary\": \"Uses kilometres and Celsius, not miles or Fahrenheit.\", \"body\": \"\", \"type\": \"preference\", \"tags\": [\"units\"]}
]}
```

Rules:
- title: a short name, under 80 characters.
- summary: one sentence saying what to remember.
- body: extra detail only when the summary isn't enough, otherwise \"\".
- type: one of preference, fact, project, person, work, life, other.
- tags: 1 to 4 lowercase keywords.
- Keep unrelated things in separate entries. Don't invent anything.";

#[uniffi::export]
pub fn sh_set_memory_types() -> Vec<String> {
    MEMORY_TYPES.iter().map(|s| (*s).to_string()).collect()
}

#[uniffi::export]
pub fn sh_set_memory_persona_types() -> Vec<String> {
    let mut out = sh_set_memory_types();
    out.push("moment".to_string());
    out
}

#[uniffi::export]
pub fn sh_set_memory_import_prompt() -> String {
    MEMORY_IMPORT_PROMPT.to_string()
}

#[uniffi::export]
pub fn sh_set_memory_type_label(t: String) -> String {
    let mut chars = t.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => "Other".to_string(),
    }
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

#[uniffi::export]
pub fn sh_set_memory_export_markdown(
    memories: Vec<ShSetMemoryExportItem>,
    exported_at: String,
) -> String {
    let mut lines = vec![
        "# Assistant memory".to_string(),
        String::new(),
        format!("Exported {exported_at}. {} entries.", memories.len()),
        String::new(),
    ];
    for m in memories {
        let retired = if m.superseded_by.is_some() {
            " (retired)"
        } else {
            ""
        };
        lines.push(format!("## {}{}", m.title, retired));
        lines.push(String::new());
        if !m.summary.is_empty() {
            lines.push(m.summary.clone());
            lines.push(String::new());
        }
        if !m.body.is_empty() && m.body != m.summary {
            lines.push(m.body);
            lines.push(String::new());
        }
        lines.push(format!("- Type: {}", m.kind));
        if let Some(pid) = m.persona_id.as_deref()
            && !pid.is_empty()
        {
            lines.push(format!("- Persona's own memory: {pid}"));
        }
        if !m.tags.is_empty() {
            lines.push(format!("- Tags: {}", m.tags.join(", ")));
        }
        let source = if m.source.is_empty() {
            "unknown"
        } else {
            m.source.as_str()
        };
        lines.push(format!("- Source: {source}"));
        lines.push(format!("- Created: {}", m.created_at));
        lines.push(format!("- Updated: {}", m.updated_at));
        if let Some(sup) = m.superseded_by.as_deref()
            && !sup.is_empty()
        {
            lines.push(format!("- Superseded by: {sup}"));
        }
        lines.push(format!("- Id: {}", m.id));
        lines.push(String::new());
    }
    lines.join("\n")
}

fn find_json_value(text: &str) -> Option<Value> {
    if let Ok(v) = serde_json::from_str::<Value>(text) {
        return Some(v);
    }
    static FENCE_RE: OnceLock<Regex> = OnceLock::new();
    let re = FENCE_RE.get_or_init(|| Regex::new(r"(?s)```[a-zA-Z]*[ \t]*\r?\n?(.*?)```").unwrap());
    if let Some(m) = re.find(text) {
        let block = m.as_str();
        if let (Some(s), Some(e)) = (block.find(['{', '[']), block.rfind(['}', ']']))
            && e >= s
            && let Ok(v) = serde_json::from_str::<Value>(&block[s..=e])
        {
            return Some(v);
        }
    }
    if let (Some(a), Some(end)) = (text.find(['{', '[']), text.rfind(['}', ']']))
        && end > a
        && let Ok(v) = serde_json::from_str::<Value>(&text[a..=end])
    {
        return Some(v);
    }
    None
}

fn collapse_whitespace(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

#[uniffi::export]
pub fn sh_set_memory_parse_import(text: String) -> ShSetMemoryImportResult {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return ShSetMemoryImportResult {
            entries: vec![],
            skipped: 0,
            error: None,
        };
    }
    let Some(json) = find_json_value(trimmed) else {
        return ShSetMemoryImportResult {
            entries: vec![],
            skipped: 0,
            error: Some(
                "Couldn't find JSON in that text. Paste the whole reply, including the code block."
                    .into(),
            ),
        };
    };
    let list = match &json {
        Value::Array(arr) => Some(arr),
        Value::Object(obj) => obj.get("memories").and_then(Value::as_array),
        _ => {
            return ShSetMemoryImportResult {
                entries: vec![],
                skipped: 0,
                error: Some(
                    "Couldn't find JSON in that text. Paste the whole reply, including the code block."
                        .into(),
                ),
            };
        }
    };
    let Some(list) = list else {
        return ShSetMemoryImportResult {
            entries: vec![],
            skipped: 0,
            error: Some("That JSON has no memories list.".into()),
        };
    };
    if list.len() > MEMORY_IMPORT_MAX {
        return ShSetMemoryImportResult {
            entries: vec![],
            skipped: 0,
            error: Some(format!(
                "That's {} memories. Import at most {MEMORY_IMPORT_MAX} at a time.",
                list.len()
            )),
        };
    }

    let mut entries = Vec::new();
    let mut skipped: i64 = 0;
    for item in list {
        let Some(dict) = item.as_object() else {
            skipped += 1;
            continue;
        };
        if let Some(sup) = dict.get("superseded_by").and_then(Value::as_str)
            && !sup.is_empty()
        {
            skipped += 1;
            continue;
        }
        if let Some(pid) = dict.get("persona_id").and_then(Value::as_str)
            && !pid.is_empty()
        {
            skipped += 1;
            continue;
        }
        let raw_summary =
            collapse_whitespace(dict.get("summary").and_then(Value::as_str).unwrap_or(""));
        let summary = truncate_chars(&raw_summary, 300);
        let raw_title = dict
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let title_source = if raw_title.is_empty() {
            summary.as_str()
        } else {
            raw_title
        };
        let title = truncate_chars(title_source, 200).trim().to_string();
        if title.is_empty() {
            skipped += 1;
            continue;
        }
        let tags = match dict.get("tags") {
            Some(Value::Array(arr)) => {
                let joined = arr
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(",");
                sh_set_memory_parse_tags(joined)
            }
            Some(Value::String(s)) => sh_set_memory_parse_tags(s.clone()),
            _ => vec![],
        };
        let raw_type = dict
            .get("type")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_lowercase())
            .unwrap_or_default();
        let kind = if MEMORY_TYPES.contains(&raw_type.as_str()) {
            raw_type
        } else {
            "other".to_string()
        };
        let body = truncate_chars(
            dict.get("body")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or(""),
            20_000,
        );
        entries.push(ShSetMemoryImportEntry {
            body,
            summary,
            tags,
            title,
            kind,
        });
    }
    ShSetMemoryImportResult {
        entries,
        skipped,
        error: None,
    }
}

// MARK: - Persona helpers

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetPersonaToneInfo {
    pub value: String,
    pub label: String,
    pub hint: String,
    pub sample: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetPersonaContrastWarning {
    pub ratio: String,
    pub suggestion: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShSetRepoCheckResult {
    Ok { url: String },
    Error { message: String },
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ShSetRepoAddResult {
    Ok { repos: Vec<String> },
    Error { message: String },
}

const PERSONA_PRESET_COLORS: &[&str] = &[
    "#8b8fff", "#4fd1c5", "#6fcf97", "#f0bf4c", "#f0a04c", "#f48a87", "#f472b6", "#7cbefd",
];
const PERSONA_AVATAR_MAX_BYTES: i64 = 1_048_576;
const PERSONA_MAX_REPOS: usize = 10;
const PERSONA_REPO_MAX_LEN: usize = 500;
const CREDENTIALS_HINT: &str =
    "Don’t put a token in the URL. Store it in Settings → Credentials & API Secrets instead.";
const REPO_FORMAT_HINT: &str =
    "Use https://host/owner/repo, ssh://git@host/owner/repo or git@host:owner/repo.";

#[uniffi::export]
pub fn sh_set_persona_preset_colors() -> Vec<String> {
    PERSONA_PRESET_COLORS
        .iter()
        .map(|s| (*s).to_string())
        .collect()
}

#[uniffi::export]
pub fn sh_set_persona_tones() -> Vec<ShSetPersonaToneInfo> {
    vec![
        ShSetPersonaToneInfo {
            value: "neutral".into(),
            label: "Neutral".into(),
            hint: "Plain and balanced: the Assistant's usual voice.".into(),
            sample: vec![
                "Four runs shipped this week.".into(),
                "The billing rewrite is the one to watch:".into(),
                "Acme's pricing move puts August at risk.".into(),
            ],
        },
        ShSetPersonaToneInfo {
            value: "friendly".into(),
            label: "Friendly".into(),
            hint: "Warm and encouraging, still to the point.".into(),
            sample: vec![
                "Nice week: four runs shipped!".into(),
                "One to keep an eye on is the billing rewrite,".into(),
                "since Acme's pricing move puts August at risk.".into(),
            ],
        },
        ShSetPersonaToneInfo {
            value: "concise".into(),
            label: "Concise".into(),
            hint: "Short replies that lead with the answer.".into(),
            sample: vec![
                "4 runs shipped.".into(),
                "Risk: billing rewrite.".into(),
                "Acme's pricing puts August at risk.".into(),
            ],
        },
        ShSetPersonaToneInfo {
            value: "formal".into(),
            label: "Formal".into(),
            hint: "Polished and professional, no slang.".into(),
            sample: vec![
                "Four runs were completed this week.".into(),
                "The billing rewrite carries the most risk:".into(),
                "Acme's pricing change endangers the August date.".into(),
            ],
        },
        ShSetPersonaToneInfo {
            value: "playful".into(),
            label: "Playful".into(),
            hint: "Upbeat and light, the odd emoji, still accurate.".into(),
            sample: vec![
                "Woohoo, four runs shipped this week!".into(),
                "Billing rewrite is the one to watch:".into(),
                "Acme's pricing move puts August at risk.".into(),
            ],
        },
    ]
}

#[uniffi::export]
pub fn sh_set_persona_tone_label(tone: String) -> String {
    sh_set_persona_tones()
        .into_iter()
        .find(|t| t.value == tone)
        .map(|t| t.label)
        .unwrap_or(tone)
}

#[uniffi::export]
pub fn sh_set_persona_parse_hex(input: String) -> Option<String> {
    let s = input.trim();
    let v = if s.starts_with('#') {
        s.to_string()
    } else {
        format!("#{s}")
    };
    if sh_set_palette_is_opaque_hex(v.clone()) {
        Some(v.to_ascii_lowercase())
    } else {
        None
    }
}

#[uniffi::export]
pub fn sh_set_persona_unused_preset(used_colors: Vec<String>) -> String {
    let used: HashSet<String> = used_colors.into_iter().map(|c| c.to_lowercase()).collect();
    PERSONA_PRESET_COLORS
        .iter()
        .find(|&&c| !used.contains(c))
        .copied()
        .unwrap_or(PERSONA_PRESET_COLORS[0])
        .to_string()
}

#[uniffi::export]
pub fn sh_set_persona_contrast_warning(
    hex: String,
    bg: String,
) -> Option<ShSetPersonaContrastWarning> {
    if !sh_set_palette_is_opaque_hex(hex.clone()) || !sh_set_palette_is_opaque_hex(bg.clone()) {
        return None;
    }
    let ratio = sh_set_palette_contrast(hex.clone(), bg.clone());
    if ratio >= 4.5 {
        return None;
    }
    let floored = (ratio * 10.0).floor() / 10.0;
    let ratio_label = format!("{floored:.1}:1");
    let suggestion = sh_set_palette_readable(hex, vec![bg], 4.5);
    Some(ShSetPersonaContrastWarning {
        ratio: ratio_label,
        suggestion,
    })
}

#[uniffi::export]
pub fn sh_set_persona_initial(name: String) -> String {
    match name.trim().chars().next() {
        Some(ch) => ch.to_uppercase().to_string(),
        None => "?".to_string(),
    }
}

/// Returns sorted indices (default persona first, then case-insensitive name ascending).
#[uniffi::export]
pub fn sh_set_persona_sort_indices(is_default: Vec<bool>, names: Vec<String>) -> Vec<u32> {
    let len = is_default.len().min(names.len());
    let mut indices: Vec<u32> = (0..len as u32).collect();
    indices.sort_by(|&a, &b| {
        let ai = a as usize;
        let bi = b as usize;
        b_is_default_cmp(is_default[ai], is_default[bi])
            .then_with(|| names[ai].to_lowercase().cmp(&names[bi].to_lowercase()))
    });
    indices
}

fn b_is_default_cmp(a: bool, b: bool) -> std::cmp::Ordering {
    b.cmp(&a)
}

#[uniffi::export]
pub fn sh_set_persona_delete_consequence(chat_count: i64) -> String {
    if chat_count == 0 {
        "It has no conversations.".to_string()
    } else if chat_count == 1 {
        "Its conversation is kept and continues with the built-in Assistant.".to_string()
    } else {
        format!("Its {chat_count} conversations are kept and continue with the built-in Assistant.")
    }
}

#[uniffi::export]
pub fn sh_set_persona_check_repo_url(input: String) -> ShSetRepoCheckResult {
    let url = input.trim();
    if url.is_empty() {
        return ShSetRepoCheckResult::Error {
            message: "Enter a repository URL.".into(),
        };
    }
    if url.chars().count() > PERSONA_REPO_MAX_LEN {
        return ShSetRepoCheckResult::Error {
            message: format!("Up to {PERSONA_REPO_MAX_LEN} characters."),
        };
    }
    if url.chars().any(char::is_whitespace) {
        return ShSetRepoCheckResult::Error {
            message: REPO_FORMAT_HINT.into(),
        };
    }
    static CRED_HTTPS: OnceLock<Regex> = OnceLock::new();
    static CRED_SSH: OnceLock<Regex> = OnceLock::new();
    static VALID_HTTPS: OnceLock<Regex> = OnceLock::new();
    static VALID_SSH: OnceLock<Regex> = OnceLock::new();
    static VALID_SCP: OnceLock<Regex> = OnceLock::new();

    let cred_https = CRED_HTTPS.get_or_init(|| Regex::new(r"(?i)^https://[^/]*@").unwrap());
    let cred_ssh = CRED_SSH.get_or_init(|| Regex::new(r"(?i)^ssh://[^/@]*:[^/@]*@").unwrap());
    if cred_https.is_match(url) || cred_ssh.is_match(url) {
        return ShSetRepoCheckResult::Error {
            message: CREDENTIALS_HINT.into(),
        };
    }
    let valid_https =
        VALID_HTTPS.get_or_init(|| Regex::new(r"(?i)^https://[^/@\s]+/[^/\s]+/[^\s]+$").unwrap());
    let valid_ssh = VALID_SSH
        .get_or_init(|| Regex::new(r"(?i)^ssh://(?:[^/@\s]+@)?[^/@\s]+/[^/\s]+/[^\s]+$").unwrap());
    let valid_scp = VALID_SCP
        .get_or_init(|| Regex::new(r"^[A-Za-z0-9._-]+@[^/@\s:]+:[^/\s][^\s]*/[^\s]+$").unwrap());
    if valid_https.is_match(url) || valid_ssh.is_match(url) || valid_scp.is_match(url) {
        ShSetRepoCheckResult::Ok {
            url: url.to_string(),
        }
    } else {
        ShSetRepoCheckResult::Error {
            message: REPO_FORMAT_HINT.into(),
        }
    }
}

#[uniffi::export]
pub fn sh_set_persona_add_repo(mut repos: Vec<String>, input: String) -> ShSetRepoAddResult {
    match sh_set_persona_check_repo_url(input) {
        ShSetRepoCheckResult::Error { message } => ShSetRepoAddResult::Error { message },
        ShSetRepoCheckResult::Ok { url } => {
            if repos.len() >= PERSONA_MAX_REPOS {
                return ShSetRepoAddResult::Error {
                    message: format!("Up to {PERSONA_MAX_REPOS} repositories."),
                };
            }
            let lower = url.to_lowercase();
            if repos.iter().any(|r| r.to_lowercase() == lower) {
                return ShSetRepoAddResult::Error {
                    message: "Already in the list.".into(),
                };
            }
            repos.push(url);
            ShSetRepoAddResult::Ok { repos }
        }
    }
}

#[uniffi::export]
pub fn sh_set_persona_validate_avatar(
    byte_count: i64,
    file_name: String,
    content_type: Option<String>,
) -> Option<String> {
    if byte_count <= 0 {
        return Some(format!("{file_name}: couldn't read this image."));
    }
    if let Some(ct) = content_type.as_deref()
        && !ct.is_empty()
    {
        let lower = ct.to_lowercase();
        if !matches!(lower.as_str(), "image/png" | "image/jpeg" | "image/webp") {
            return Some(format!(
                "{file_name}: type not supported. Use PNG, JPG or WebP."
            ));
        }
    }
    if byte_count > PERSONA_AVATAR_MAX_BYTES {
        return Some(format!("{file_name} is too large. The limit is 1 MB."));
    }
    None
}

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

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetBadgePill {
    pub label: String,
    pub tone: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ShSetOAuthStatus {
    pub label: String,
    pub tone: String,
    pub action: String,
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
pub fn sh_set_provider_connections() -> Vec<ShSetProviderConnection> {
    connections_list()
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
pub fn sh_set_provider_is_known_connection(name: String) -> bool {
    connections_list().iter().any(|c| c.name == name)
}

#[uniffi::export]
pub fn sh_set_provider_saved_message(name: String) -> String {
    if let Some(c) = connections_list().into_iter().find(|c| c.name == name) {
        let verb = if c.unlocks.len() > 1 { "are" } else { "is" };
        format!(
            "{name} saved. {} {verb} now available.",
            c.unlocks.join(" and ")
        )
    } else {
        format!("{name} saved.")
    }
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

#[uniffi::export]
pub fn sh_set_api_secret_oauth_presets() -> Vec<ShSetApiSecretOAuthPreset> {
    vec![
        ShSetApiSecretOAuthPreset {
            value: "google".into(),
            label: "Google".into(),
            authorize_url: "https://accounts.google.com/o/oauth2/v2/auth".into(),
            token_url: "https://oauth2.googleapis.com/token".into(),
            hosts: vec!["www.googleapis.com".into()],
            scopes_hint: "https://www.googleapis.com/auth/drive.readonly".into(),
            scopes_required: true,
        },
        ShSetApiSecretOAuthPreset {
            value: "custom".into(),
            label: "Other provider".into(),
            authorize_url: String::new(),
            token_url: String::new(),
            hosts: vec![],
            scopes_hint: "read write".into(),
            scopes_required: false,
        },
    ]
}

#[uniffi::export]
pub fn sh_set_api_secret_sent_as(placement: String, key: String, handle: String) -> String {
    let ph = format!("‹{}›", if handle.is_empty() { "secret" } else { &handle });
    match placement.as_str() {
        "bearer" => format!("Authorization: Bearer {ph}"),
        "header" => format!("{}: {ph}", if key.is_empty() { "X-Api-Key" } else { &key }),
        "query" => format!("?{}={ph}", if key.is_empty() { "api_key" } else { &key }),
        "basic" => format!("Authorization: Basic {ph}"),
        _ => format!("{placement}: {ph}"),
    }
}

#[uniffi::export]
pub fn sh_set_api_secret_placement_label(placement: String, key: String) -> String {
    match placement.as_str() {
        "bearer" => "Authorization: Bearer".into(),
        "header" => format!("{key} header"),
        "query" => format!("{key} query parameter"),
        "basic" => "Basic auth".into(),
        _ => placement,
    }
}

#[uniffi::export]
pub fn sh_set_api_secret_handle_for(name: String) -> String {
    static NON_ALNUM: OnceLock<Regex> = OnceLock::new();
    let re = NON_ALNUM.get_or_init(|| Regex::new(r"[^a-z0-9]+").unwrap());
    let lowered = name.to_lowercase();
    let mut h = re.replace_all(&lowered, "-").trim_matches('-').to_string();
    if h.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        h = format!("s-{h}");
    }
    if h.chars().count() > 36 {
        h = h
            .chars()
            .take(36)
            .collect::<String>()
            .trim_end_matches('-')
            .to_string();
    }
    h
}

#[uniffi::export]
pub fn sh_set_api_secret_host_of(raw: String) -> Option<String> {
    let mut h = raw.trim().to_lowercase();
    if let Some(idx) = h.find("://") {
        h = h[idx + 3..].to_string();
    }
    if let Some(cut) = h.find(['/', '?', '#']) {
        h.truncate(cut);
    }
    if let Some(at) = h.rfind('@') {
        h = h[at + 1..].to_string();
    }
    if h.starts_with('[') {
        let close = h.find(']')?;
        h = h[1..close].to_string();
    } else if h.chars().filter(|&c| c == ':').count() == 1
        && let Some(colon) = h.find(':')
    {
        h.truncate(colon);
    }
    while h.ends_with('.') {
        h.pop();
    }
    if h.is_empty() {
        return None;
    }
    static HOST_RE: OnceLock<Regex> = OnceLock::new();
    static IPV4_RE: OnceLock<Regex> = OnceLock::new();
    let host_re = HOST_RE.get_or_init(|| {
        Regex::new(r"^([a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?\.)*[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$")
            .unwrap()
    });
    let ipv4_re = IPV4_RE.get_or_init(|| Regex::new(r"^\d{1,3}(\.\d{1,3}){3}$").unwrap());
    if host_re.is_match(&h) || ipv4_re.is_match(&h) || h.contains(':') {
        Some(h)
    } else {
        None
    }
}

fn decode_base64url(input: &str) -> Option<Vec<u8>> {
    let mut buf = Vec::with_capacity(input.len() * 3 / 4);
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;
    for b in input.bytes() {
        let val = match b {
            b'A'..=b'Z' => (b - b'A') as u32,
            b'a'..=b'z' => (b - b'a' + 26) as u32,
            b'0'..=b'9' => (b - b'0' + 52) as u32,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            _ => return None,
        };
        acc = (acc << 6) | val;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            buf.push(((acc >> bits) & 0xff) as u8);
        }
    }
    Some(buf)
}

#[uniffi::export]
pub fn sh_set_api_secret_jwt_expiry_epoch(value: String) -> Option<f64> {
    let parts: Vec<&str> = value.trim().split('.').collect();
    if parts.len() != 3 {
        return None;
    }
    let decoded = decode_base64url(parts[1])?;
    let val: Value = serde_json::from_slice(&decoded).ok()?;
    let exp = val.as_object()?.get("exp")?;
    let num = exp.as_f64()?;
    if num > 0.0 { Some(num) } else { None }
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

/// Howard Hinnant's days-to-civil algorithm (UTC year, month, day from days since 1970-01-01).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}

#[uniffi::export]
pub fn sh_set_api_secret_expiry_pill(
    expires_at: Option<String>,
    now_epoch_secs: f64,
) -> Option<ShSetBadgePill> {
    let raw = expires_at?;
    let ts = parse_iso8601_epoch(&raw)?;
    let left = ts - now_epoch_secs;
    let day = 86_400.0;
    if left <= 0.0 {
        return Some(ShSetBadgePill {
            label: "Expired".into(),
            tone: "blocked".into(),
        });
    }
    if left < day {
        let hours = ((left / 3600.0).round() as i64).max(1);
        return Some(ShSetBadgePill {
            label: format!("{hours}h left"),
            tone: "human".into(),
        });
    }
    if left < 14.0 * day {
        let days = (left / day).round() as i64;
        return Some(ShSetBadgePill {
            label: format!("{days}d left"),
            tone: "human".into(),
        });
    }
    Some(ShSetBadgePill {
        label: "Active".into(),
        tone: "done".into(),
    })
}

#[uniffi::export]
pub fn sh_set_api_secret_expiry_text(
    expires_at_epoch_secs: Option<f64>,
    now_epoch_secs: f64,
) -> String {
    let Some(ts) = expires_at_epoch_secs else {
        return "No expiry found".into();
    };
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let days = (ts.floor() as i64).div_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let month_name = MONTHS[(month.saturating_sub(1) as usize).min(11)];
    let verb = if ts <= now_epoch_secs {
        "Expired"
    } else {
        "Expires"
    };
    format!("{verb} {month_name} {day}, {year}")
}

#[uniffi::export]
pub fn sh_set_api_secret_split_scopes(raw: String) -> Vec<String> {
    let mut out = Vec::new();
    for piece in raw.split(|c: char| c.is_whitespace() || c == ',') {
        let trimmed = piece.trim();
        if !trimmed.is_empty() && !out.iter().any(|s| s == trimmed) {
            out.push(trimmed.to_string());
        }
    }
    out
}

#[uniffi::export]
pub fn sh_set_api_secret_oauth_status(
    signed_in_at: Option<String>,
    error: String,
) -> ShSetOAuthStatus {
    if signed_in_at.as_deref().is_none_or(str::is_empty) {
        return ShSetOAuthStatus {
            label: "Not signed in".into(),
            tone: "human".into(),
            action: "Sign in".into(),
        };
    }
    if !error.is_empty() {
        return ShSetOAuthStatus {
            label: "Sign in again".into(),
            tone: "blocked".into(),
            action: "Sign in again".into(),
        };
    }
    ShSetOAuthStatus {
        label: "Signed in".into(),
        tone: "done".into(),
        action: "Sign in again".into(),
    }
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
pub fn sh_set_active_image_engine_summary(
    engine: String,
    options: Vec<ShSetImageEngineOptionInput>,
) -> String {
    if engine == "auto" {
        if let Some(first) = options.iter().find(|o| o.available) {
            return format!("Using Auto ({})", first.label);
        }
        return "Not configured".into();
    }
    if let Some(chosen) = options.iter().find(|o| o.engine == engine) {
        return if chosen.available {
            format!("Using {}", chosen.label)
        } else {
            format!("{} (not configured)", chosen.label)
        };
    }
    "Not configured".into()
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

// MARK: - Dev Workspace helpers

#[uniffi::export]
pub fn sh_set_dev_workspace_status_tone(state: String) -> String {
    match state.as_str() {
        "ready" => "done",
        "starting" => "human",
        "error" => "blocked",
        _ => "neutral",
    }
    .to_string()
}

#[uniffi::export]
pub fn sh_set_dev_workspace_status_label(
    enabled: bool,
    state: String,
    step: Option<String>,
) -> String {
    if !enabled && state == "stopped" {
        return "Stopped (not configured)".into();
    }
    match state.as_str() {
        "starting" => {
            if let Some(s) = step.as_deref().filter(|s| !s.is_empty()) {
                format!("Starting · {s}")
            } else {
                "Starting…".into()
            }
        }
        "ready" => "Ready".into(),
        "error" => "Error".into(),
        _ => "Stopped".into(),
    }
}

#[uniffi::export]
pub fn sh_set_dev_workspace_filter_indices(
    repo_urls: Vec<String>,
    directories: Vec<String>,
    query: String,
) -> Vec<u32> {
    let len = repo_urls.len().min(directories.len());
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return (0..len as u32).collect();
    }
    (0..len)
        .filter(|&i| {
            repo_urls[i].to_lowercase().contains(&q) || directories[i].to_lowercase().contains(&q)
        })
        .map(|i| i as u32)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_tags_import_and_export_markdown() {
        assert_eq!(
            sh_set_memory_parse_tags(" a, #B ,a,,c , #Foo ".into()),
            vec!["a", "b", "c", "foo"]
        );
        let many = (1..=20)
            .map(|i| format!("t{i}"))
            .collect::<Vec<_>>()
            .join(",");
        assert_eq!(sh_set_memory_parse_tags(many).len(), 12);

        let raw = r##"
Here is what I remember:
```json
{"memories":[
  {"title":"Uses Nix","summary":"Develops on NixOS","body":"Uses flakes","type":"preference","tags":["nix","#devtools"]},
  {"title":"Retired","summary":"Old","superseded_by":"m2"},
  {"title":"Persona only","summary":"Secret","persona_id":"p1"},
  {"summary":"No explicit title becomes title","type":"UNKNOWN"}
]}
```
"##;
        let parsed = sh_set_memory_parse_import(raw.into());
        assert!(parsed.error.is_none());
        assert_eq!(parsed.skipped, 2);
        assert_eq!(parsed.entries.len(), 2);
        assert_eq!(parsed.entries[0].title, "Uses Nix");
        assert_eq!(parsed.entries[0].tags, vec!["nix", "devtools"]);
        assert_eq!(parsed.entries[1].kind, "other");

        let md = sh_set_memory_export_markdown(
            vec![ShSetMemoryExportItem {
                id: "m1".into(),
                title: "Title".into(),
                summary: "Summary".into(),
                body: "Body detail".into(),
                kind: "fact".into(),
                tags: vec!["a".into()],
                source: "manual".into(),
                created_at: "2026-01-01".into(),
                updated_at: "2026-01-02".into(),
                persona_id: None,
                superseded_by: None,
            }],
            "2026-01-03".into(),
        );
        assert!(md.contains("## Title"));
        assert!(md.contains("- Tags: a"));
    }

    #[test]
    fn persona_helpers_validate_repos_and_colors() {
        assert_eq!(
            sh_set_persona_parse_hex("AABBCC".into()),
            Some("#aabbcc".into())
        );
        assert_eq!(sh_set_persona_parse_hex("#xyz123".into()), None);

        assert_eq!(
            sh_set_persona_check_repo_url("https://github.com/org/repo.git".into()),
            ShSetRepoCheckResult::Ok {
                url: "https://github.com/org/repo.git".into()
            }
        );
        assert_eq!(
            sh_set_persona_check_repo_url("git@github.com:org/repo.git".into()),
            ShSetRepoCheckResult::Ok {
                url: "git@github.com:org/repo.git".into()
            }
        );
        match sh_set_persona_check_repo_url("https://token@github.com/org/repo.git".into()) {
            ShSetRepoCheckResult::Error { message } => assert!(message.contains("Credentials")),
            _ => panic!("expected credential rejection"),
        }

        assert!(sh_set_persona_contrast_warning("#ffffff".into(), "#18181b".into()).is_none());
        assert!(sh_set_persona_contrast_warning("#222222".into(), "#18181b".into()).is_some());
    }

    #[test]
    fn api_secret_and_provider_helpers() {
        assert_eq!(
            sh_set_api_secret_handle_for("99 Bottles API!".into()),
            "s-99-bottles-api"
        );
        assert_eq!(
            sh_set_api_secret_host_of("https://API.GitHub.com:443/users".into()),
            Some("api.github.com".into())
        );
        assert_eq!(sh_set_api_secret_host_of("not a host!".into()), None);
        assert_eq!(
            sh_set_api_secret_split_scopes("read, write\nread profile".into()),
            vec!["read", "write", "profile"]
        );

        let jwt = "eyJhbGciOiJub25lIn0.eyJleHAiOjE4OTM0NTYwMDB9.sig";
        assert_eq!(
            sh_set_api_secret_jwt_expiry_epoch(jwt.into()),
            Some(1_893_456_000.0)
        );
        assert_eq!(
            sh_set_api_secret_jwt_expiry_epoch("plain-secret".into()),
            None
        );

        assert_eq!(
            sh_set_provider_missing_connection_names(vec!["harness:anthropic".into()]),
            vec!["harness:openai"]
        );
        assert_eq!(
            sh_set_provider_saved_message("harness:anthropic".into()),
            "harness:anthropic saved. Claude Code is now available."
        );

        let text = sh_set_api_secret_expiry_text(Some(1_893_456_000.0), 1_700_000_000.0);
        assert_eq!(text, "Expires Jan 1, 2030");

        let pill = sh_set_api_secret_expiry_pill(
            Some("2026-01-02T12:00:00Z".into()),
            parse_iso8601_epoch("2026-01-02T06:00:00Z").unwrap(),
        )
        .unwrap();
        assert_eq!(pill.label, "6h left");
        assert_eq!(pill.tone, "human");
    }
}
