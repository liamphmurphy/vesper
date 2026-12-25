//! Recognizing plan (subscription) logins stored in the harness secrets, and
//! accepting only genuine refreshes of them.
//!
//! A refreshed login comes back from a container an agent could write to, so
//! the `*_auth_refreshed` checks reject anything that isn't plausibly the
//! same account's next token.

use std::collections::BTreeMap;

use base64::Engine as _;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use chrono::{DateTime, TimeZone as _, Utc};
use serde::{Deserialize, Deserializer, Serialize};
use vesper_harness::agentdef::{HARNESS_ANTIGRAVITY, HARNESS_CLAUDE_CODE};
use vesper_harness::gocompat::null_default;

/// URL-safe base64: no padding, lenient trailing bits.
const RAW_URL: GeneralPurpose = GeneralPurpose::new(
    &base64::alphabet::URL_SAFE,
    GeneralPurposeConfig::new()
        .with_encode_padding(false)
        .with_decode_padding_mode(DecodePaddingMode::RequireNone)
        .with_decode_allow_trailing_bits(true),
);

/// Standard base64: padding required, lenient trailing bits.
const STD: GeneralPurpose = GeneralPurpose::new(
    &base64::alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::RequireCanonical)
        .with_decode_allow_trailing_bits(true),
);

/// Whether a `harness:anthropic` value is a `claude setup-token` plan login
/// rather than an API key.
pub fn claude_oauth_token(v: &str) -> bool {
    v.starts_with("sk-ant-oat")
}

/// The OAuth section of Claude Code's `~/.claude/.credentials.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeAiOauth {
    #[serde(default, deserialize_with = "null_default")]
    pub access_token: String,
    #[serde(default, deserialize_with = "null_default")]
    pub refresh_token: String,
    #[serde(default, deserialize_with = "null_default")]
    pub expires_at: i64,
    #[serde(
        default,
        deserialize_with = "null_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub scopes: Vec<String>,
    #[serde(
        default,
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    pub subscription_type: String,
    #[serde(
        default,
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    pub rate_limit_tier: String,
    #[serde(
        default,
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    pub account_uuid: String,
    #[serde(
        default,
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    pub organization_uuid: String,
    #[serde(
        default,
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    pub email_address: String,
}

/// What `claude auth login --claudeai` writes: user:profile and refresh
/// tokens, so `get_usage` and token rotation both work.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaudeAuth {
    #[serde(rename = "claudeAiOauth", default, deserialize_with = "null_default")]
    pub claude_ai_oauth: ClaudeAiOauth,
}

/// Parses `v` as JSON only when it looks like an object.
fn parse_object<T: for<'de> Deserialize<'de>>(v: &str) -> Option<T> {
    if !v.trim().starts_with('{') {
        return None;
    }
    serde_json::from_str(v).ok()
}

/// A `harness:anthropic` value that is a Claude Code credentials file (not a
/// raw token or API key).
pub fn parse_claude_auth(v: &str) -> Option<ClaudeAuth> {
    parse_object::<ClaudeAuth>(v).filter(|a| {
        !a.claude_ai_oauth.access_token.is_empty() && !a.claude_ai_oauth.refresh_token.is_empty()
    })
}

/// Whether `next` is a newer OAuth credential for the same account and plan
/// as `current`: later (but not wildly future) expiry, rotated tokens, the
/// same token shapes, identity, plan, rate-limit tier and scopes.
pub fn claude_auth_refreshed(current: &str, next: &str) -> bool {
    claude_refresh_refusal(current, next).is_none()
}

/// Why `next` is not a refresh of `current` ([`claude_auth_refreshed`]), or
/// `None` when it is. The reason names a field, never a value, so it can be
/// logged.
pub fn claude_refresh_refusal(current: &str, next: &str) -> Option<RefreshRefusal> {
    use RefreshRefusal::*;
    let Some(cur) = parse_claude_auth(current) else {
        return Some(Mismatch("stored login is not a Claude OAuth login"));
    };
    let Some(n) = parse_claude_auth(next) else {
        return Some(Mismatch("not a Claude OAuth login"));
    };
    let (cur, n) = (&cur.claude_ai_oauth, &n.claude_ai_oauth);
    let horizon = (Utc::now() + chrono::Duration::days(30)).timestamp_millis();
    if n.expires_at <= cur.expires_at {
        return Some(Stale);
    }
    if n.expires_at >= horizon {
        return Some(Mismatch("expiresAt is more than 30 days out"));
    }
    if n.access_token == cur.access_token && n.refresh_token == cur.refresh_token {
        return Some(Stale);
    }
    if claude_oauth_token(&cur.access_token) && !claude_oauth_token(&n.access_token) {
        return Some(Mismatch("accessToken changed shape"));
    }
    if cur.refresh_token.starts_with("sk-ant-ort") && !n.refresh_token.starts_with("sk-ant-ort") {
        return Some(Mismatch("refreshToken changed shape"));
    }
    if !cur.account_uuid.is_empty() && n.account_uuid != cur.account_uuid {
        return Some(Mismatch("accountUuid changed"));
    }
    if !cur.organization_uuid.is_empty() && n.organization_uuid != cur.organization_uuid {
        return Some(Mismatch("organizationUuid changed"));
    }
    if !cur.email_address.is_empty() && !eq_fold(n.email_address.trim(), cur.email_address.trim()) {
        return Some(Mismatch("emailAddress changed"));
    }
    if let Some(cur_sub) = jwt_subject(&cur.access_token)
        && jwt_subject(&n.access_token).as_deref() != Some(cur_sub.as_str())
    {
        return Some(Mismatch("access token subject changed"));
    }
    if !cur.subscription_type.is_empty() && n.subscription_type != cur.subscription_type {
        return Some(Mismatch("subscriptionType changed"));
    }
    if !cur.rate_limit_tier.is_empty() && n.rate_limit_tier != cur.rate_limit_tier {
        return Some(Mismatch("rateLimitTier changed"));
    }
    if !cur.scopes.iter().all(|s| n.scopes.contains(s)) {
        return Some(Mismatch("scopes dropped"));
    }
    None
}

/// Why a rotated plan login was not saved over the stored one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefreshRefusal {
    /// Not newer than the stored login: the same rotation delivered twice, or
    /// an older one. Expected now and then.
    Stale,
    /// Newer, but not the same account, plan or token shape, so it can't be
    /// trusted. Names the field that differs.
    Mismatch(&'static str),
}

/// Case-insensitive (simple case folding) equality for the strings compared here.
pub(crate) fn eq_fold(a: &str, b: &str) -> bool {
    a.chars()
        .flat_map(char::to_lowercase)
        .eq(b.chars().flat_map(char::to_lowercase))
}

/// Whether a `harness:anthropic` value is any Claude plan login (a
/// credentials file or a setup-token).
pub fn claude_plan_login(v: &str) -> bool {
    claude_oauth_token(v) || parse_claude_auth(v).is_some()
}

/// The zero time (0001-01-01 UTC), what a missing or null
/// `last_refresh` decodes to.
fn go_zero_time() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(1, 1, 1, 0, 0, 0)
        .single()
        .unwrap_or(DateTime::<Utc>::MIN_UTC)
}

fn time_or_zero<'de, D: Deserializer<'de>>(d: D) -> Result<DateTime<Utc>, D::Error> {
    Ok(Option::<DateTime<Utc>>::deserialize(d)?.unwrap_or_else(go_zero_time))
}

/// The tokens section of Codex's `auth.json`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodexTokens {
    #[serde(default, deserialize_with = "null_default")]
    pub access_token: String,
    #[serde(default, deserialize_with = "null_default")]
    pub refresh_token: String,
    #[serde(default, deserialize_with = "null_default")]
    pub id_token: String,
    #[serde(default, deserialize_with = "null_default")]
    pub account_id: String,
}

/// The part of Codex's `auth.json` Vesper reads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodexAuth {
    #[serde(default, deserialize_with = "null_default")]
    pub auth_mode: String,
    #[serde(default = "go_zero_time", deserialize_with = "time_or_zero")]
    pub last_refresh: DateTime<Utc>,
    #[serde(default, deserialize_with = "null_default")]
    pub tokens: CodexTokens,
}

/// A `harness:openai` value that is a ChatGPT login (`codex login`'s
/// auth.json) rather than an API key.
pub fn parse_codex_auth(v: &str) -> Option<CodexAuth> {
    parse_object::<CodexAuth>(v)
        .filter(|a| a.auth_mode == "chatgpt" && !a.tokens.refresh_token.is_empty())
}

/// The unverified "exp" claim of a three-segment JWT, as UTC time. Only a hint
/// for proactive token refresh; nothing here trusts it for authorization.
pub(crate) fn jwt_expiry(raw: &str) -> Option<DateTime<Utc>> {
    let parts: Vec<&str> = raw.split('.').collect();
    if parts.len() != 3 {
        return None;
    }
    let payload = RAW_URL.decode(parts[1]).ok()?;
    #[derive(Deserialize)]
    struct Claims {
        #[serde(default)]
        exp: Option<i64>,
    }
    let claims: Claims = serde_json::from_slice(&payload).ok()?;
    let exp = claims.exp.filter(|&e| e > 0)?;
    DateTime::<Utc>::from_timestamp(exp, 0)
}

/// The access token's expiry from a Codex ChatGPT login, when `access_token`
/// carries a JWT `exp` claim.
pub fn codex_auth_expires_at(auth: &CodexAuth) -> Option<DateTime<Utc>> {
    jwt_expiry(&auth.tokens.access_token)
}

/// The unverified "sub" claim of a three-segment JWT. Only a hint for
/// comparing two tokens; nothing here trusts it.
fn jwt_subject(raw: &str) -> Option<String> {
    let parts: Vec<&str> = raw.split('.').collect();
    if parts.len() != 3 {
        return None;
    }
    let payload = RAW_URL.decode(parts[1]).ok()?;
    #[derive(Deserialize)]
    struct Claims {
        #[serde(default, deserialize_with = "null_default")]
        sub: String,
    }
    let claims: Claims = serde_json::from_slice(&payload).ok()?;
    (!claims.sub.is_empty()).then_some(claims.sub)
}

/// Whether `next` is a later login for the same account as `current`, and
/// not one dated in the future.
pub fn codex_auth_refreshed(current: &str, next: &str) -> bool {
    let (Some(cur), Some(n)) = (parse_codex_auth(current), parse_codex_auth(next)) else {
        return false;
    };
    if cur.tokens.account_id.is_empty() || n.tokens.account_id != cur.tokens.account_id {
        return false;
    }
    if !cur.tokens.access_token.is_empty() && n.tokens.access_token.is_empty() {
        return false;
    }
    if let Some(cur_sub) = jwt_subject(&cur.tokens.id_token)
        && jwt_subject(&n.tokens.id_token).as_deref() != Some(cur_sub.as_str())
    {
        return false;
    }
    n.last_refresh > cur.last_refresh && n.last_refresh < Utc::now() + chrono::Duration::minutes(5)
}

/// The login state `agy acp --login` leaves in a container's `$HOME`,
/// stored in `harness:google`. Non-UTF-8 files go in `files_b64` so the
/// secret stays valid UTF-8 JSON.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AntigravityAuth {
    #[serde(rename = "v", default, deserialize_with = "null_default")]
    pub version: i64,
    #[serde(
        default,
        deserialize_with = "null_default",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub files: BTreeMap<String, String>,
    #[serde(
        default,
        deserialize_with = "null_default",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub files_b64: BTreeMap<String, String>,
}

/// Cleans a slash path: the shortest lexically equivalent one.
pub fn go_path_clean(p: &str) -> String {
    if p.is_empty() {
        return ".".to_string();
    }
    let b = p.as_bytes();
    let n = b.len();
    let rooted = b[0] == b'/';
    let mut out: Vec<u8> = Vec::with_capacity(n);
    let (mut r, mut dotdot) = (0, 0);
    if rooted {
        out.push(b'/');
        r = 1;
        dotdot = 1;
    }
    while r < n {
        if b[r] == b'/' || (b[r] == b'.' && (r + 1 == n || b[r + 1] == b'/')) {
            r += 1;
        } else if b[r] == b'.' && b[r + 1] == b'.' && (r + 2 == n || b[r + 2] == b'/') {
            r += 2;
            if out.len() > dotdot {
                out.pop();
                while out.len() > dotdot && out.last() != Some(&b'/') {
                    out.pop();
                }
                // Drop the separator too.
                if out.len() > dotdot {
                    out.pop();
                }
            } else if !rooted {
                if !out.is_empty() {
                    out.push(b'/');
                }
                out.extend_from_slice(b"..");
                dotdot = out.len();
            }
        } else {
            if (rooted && out.len() != 1) || (!rooted && !out.is_empty()) {
                out.push(b'/');
            }
            while r < n && b[r] != b'/' {
                out.push(b[r]);
                r += 1;
            }
        }
    }
    if out.is_empty() {
        return ".".to_string();
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `rel` when it is a clean relative path under an Antigravity config or
/// state directory (`.config/`, `.gemini/`, `.local/`, `.antigravity/`).
pub fn clean_antigravity_rel_path(rel: &str) -> Option<String> {
    if rel.is_empty() || rel.starts_with('/') || rel.contains('\\') || rel.contains('\0') {
        return None;
    }
    let cleaned = go_path_clean(rel);
    if cleaned == "." || cleaned == ".." || cleaned.starts_with("../") || cleaned != rel {
        return None;
    }
    [".config/", ".gemini/", ".local/", ".antigravity/"]
        .iter()
        .any(|p| cleaned.starts_with(p))
        .then_some(cleaned)
}

impl AntigravityAuth {
    /// Every file in the bundle, decoded, or `None` if any path or value is
    /// invalid (version 1 with at least one non-empty file).
    pub fn decode_files(&self) -> Option<BTreeMap<String, Vec<u8>>> {
        if self.version != 1 || self.files.len() + self.files_b64.len() == 0 {
            return None;
        }
        let mut out = BTreeMap::new();
        for (rel, content) in &self.files {
            let cleaned = clean_antigravity_rel_path(rel)?;
            if content.is_empty() {
                return None;
            }
            out.insert(cleaned, content.as_bytes().to_vec());
        }
        for (rel, b64) in &self.files_b64 {
            let cleaned = clean_antigravity_rel_path(rel)?;
            if b64.is_empty() {
                return None;
            }
            let raw = STD.decode(b64).ok().filter(|r| !r.is_empty())?;
            out.insert(cleaned, raw);
        }
        Some(out)
    }
}

/// A `harness:google` value that is a native Antigravity login bundle.
pub fn parse_antigravity_auth(v: &str) -> Option<AntigravityAuth> {
    parse_object::<AntigravityAuth>(v).filter(|a| a.decode_files().is_some())
}

/// Maximum size of a single file inside a refreshed Antigravity login bundle
/// (matches `signin::is_antigravity_login_file`).
pub const MAX_ANTIGRAVITY_LOGIN_FILE_BYTES: usize = 12 << 10;
/// Maximum serialized size of an Antigravity login bundle secret (matches
/// `signin::build_antigravity_auth_bundle`).
pub const MAX_ANTIGRAVITY_BUNDLE_BYTES: usize = 16 << 10;

/// Packs decoded Antigravity login files back into the `harness:google` JSON
/// bundle, placing valid UTF-8 in `files` and binary payloads in `files_b64`.
/// Returns `None` if any path is invalid, empty, oversized, or the encoded
/// bundle exceeds [`MAX_ANTIGRAVITY_BUNDLE_BYTES`].
pub fn encode_antigravity_auth_bundle(files: &BTreeMap<String, Vec<u8>>) -> Option<String> {
    if files.is_empty() {
        return None;
    }
    let mut bundle = AntigravityAuth {
        version: 1,
        ..AntigravityAuth::default()
    };
    for (rel, data) in files {
        let cleaned = clean_antigravity_rel_path(rel)?;
        if data.is_empty() || data.len() > MAX_ANTIGRAVITY_LOGIN_FILE_BYTES {
            return None;
        }
        match std::str::from_utf8(data) {
            Ok(text) => {
                bundle.files.insert(cleaned, text.to_string());
            }
            Err(_) => {
                bundle.files_b64.insert(cleaned, STD.encode(data));
            }
        }
    }
    let raw = serde_json::to_string(&bundle).ok()?;
    (raw.len() <= MAX_ANTIGRAVITY_BUNDLE_BYTES).then_some(raw)
}

/// Parses an OAuth expiry timestamp from a JSON object, supporting standard
/// Google/CLI field names (`expiry_date`, `expiresAt`, `expires_at`, `expiry`).
fn json_oauth_expiry(obj: &serde_json::Map<String, serde_json::Value>) -> Option<DateTime<Utc>> {
    for key in ["expiry_date", "expiresAt", "expires_at"] {
        if let Some(v) = obj.get(key)
            && let Some(n) = v.as_i64()
            && n > 0
        {
            // Distinguish Unix milliseconds (> 10^10, i.e. past year 2286 in secs)
            // from Unix seconds.
            return if n > 10_000_000_000 {
                DateTime::<Utc>::from_timestamp_millis(n)
            } else {
                DateTime::<Utc>::from_timestamp(n, 0)
            };
        }
    }
    if let Some(raw) = obj.get("expiry").and_then(|v| v.as_str())
        && let Ok(dt) = DateTime::parse_from_rfc3339(raw)
    {
        return Some(dt.with_timezone(&Utc));
    }
    None
}

/// Earliest recognizable OAuth expiry inside an Antigravity login bundle's
/// JSON files, when any file stores one in plain JSON.
pub fn antigravity_auth_expires_at(auth: &AntigravityAuth) -> Option<DateTime<Utc>> {
    let files = auth.decode_files()?;
    let mut earliest: Option<DateTime<Utc>> = None;
    for data in files.values() {
        let Ok(text) = std::str::from_utf8(data) else {
            continue;
        };
        let Some(serde_json::Value::Object(obj)) = parse_object::<serde_json::Value>(text) else {
            continue;
        };
        let exp = json_oauth_expiry(&obj).or_else(|| {
            obj.get("access_token")
                .and_then(|v| v.as_str())
                .and_then(jwt_expiry)
        });
        if let Some(exp) = exp {
            earliest = Some(match earliest {
                Some(cur) => cur.min(exp),
                None => exp,
            });
        }
    }
    earliest
}

/// Whether `next` is a plausible refreshed Antigravity login bundle for the
/// same account as `current`:
/// - valid v1 bundle within size caps,
/// - exact same set of relative login paths (prevents smuggling new files),
/// - at least one file changed,
/// - `installation_id` (when present) unchanged,
/// - any JSON credential file preserves non-empty identity fields (`email`,
///   `emailAddress`, `sub`, `account_id`, `accountUuid`, `client_id`, JWT
///   `sub`) and does not move expiry backwards or beyond 30 days.
pub fn antigravity_auth_refreshed(current: &str, next: &str) -> bool {
    if next.len() > MAX_ANTIGRAVITY_BUNDLE_BYTES {
        return false;
    }
    let (Some(cur_files), Some(next_files)) = (
        parse_antigravity_auth(current).and_then(|a| a.decode_files()),
        parse_antigravity_auth(next).and_then(|a| a.decode_files()),
    ) else {
        return false;
    };
    if cur_files.len() != next_files.len() || !cur_files.keys().eq(next_files.keys()) {
        return false;
    }
    if cur_files == next_files {
        return false;
    }
    let horizon = Utc::now() + chrono::Duration::days(30);
    for (rel, cur_bytes) in &cur_files {
        let Some(next_bytes) = next_files.get(rel) else {
            return false;
        };
        if next_bytes.is_empty() || next_bytes.len() > MAX_ANTIGRAVITY_LOGIN_FILE_BYTES {
            return false;
        }
        if rel.rsplit('/').next() == Some("installation_id") && next_bytes != cur_bytes {
            return false;
        }
        let Ok(cur_text) = std::str::from_utf8(cur_bytes) else {
            continue;
        };
        let Some(serde_json::Value::Object(cur_obj)) = parse_object::<serde_json::Value>(cur_text)
        else {
            continue;
        };
        let Ok(next_text) = std::str::from_utf8(next_bytes) else {
            return false;
        };
        let Some(serde_json::Value::Object(next_obj)) =
            parse_object::<serde_json::Value>(next_text)
        else {
            return false;
        };
        for key in ["email", "emailAddress"] {
            if let Some(cur_val) = cur_obj
                .get(key)
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let next_val = next_obj
                    .get(key)
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or_default();
                if !eq_fold(cur_val, next_val) {
                    return false;
                }
            }
        }
        for key in ["sub", "account_id", "accountUuid", "client_id"] {
            if let Some(cur_val) = cur_obj
                .get(key)
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
            {
                let next_val = next_obj
                    .get(key)
                    .and_then(|v| v.as_str())
                    .unwrap_or_default();
                if next_val != cur_val {
                    return false;
                }
            }
        }
        for tok_key in ["id_token", "access_token"] {
            if let Some(cur_sub) = cur_obj
                .get(tok_key)
                .and_then(|v| v.as_str())
                .and_then(jwt_subject)
            {
                let next_sub = next_obj
                    .get(tok_key)
                    .and_then(|v| v.as_str())
                    .and_then(jwt_subject);
                if next_sub.as_deref() != Some(cur_sub.as_str()) {
                    return false;
                }
            }
        }
        if let Some(cur_exp) = json_oauth_expiry(&cur_obj) {
            let Some(next_exp) = json_oauth_expiry(&next_obj) else {
                return false;
            };
            if next_exp < cur_exp || next_exp >= horizon {
                return false;
            }
        }
    }
    true
}

/// Whether a harness key value is a plan login (listed only through the
/// CLI) rather than an API key.
pub(crate) fn subscription_login(harness: &str, key: &str) -> bool {
    match harness {
        HARNESS_CLAUDE_CODE => claude_plan_login(key),
        HARNESS_ANTIGRAVITY => parse_antigravity_auth(key).is_some(),
        _ => parse_codex_auth(key).is_some(),
    }
}

#[cfg(test)]
mod tests {
    use chrono::{Duration, SecondsFormat};

    use super::*;

    fn fake_jwt(sub: &str) -> String {
        let hdr = RAW_URL.encode(br#"{"alg":"RS256"}"#);
        let body = RAW_URL.encode(serde_json::json!({ "sub": sub }).to_string());
        format!("{hdr}.{body}.sig")
    }

    fn rfc3339(t: DateTime<Utc>) -> String {
        t.to_rfc3339_opts(SecondsFormat::Secs, true)
    }

    fn codex_auth(account: &str, at: DateTime<Utc>) -> String {
        format!(
            r#"{{"auth_mode":"chatgpt","last_refresh":"{}","tokens":{{"access_token":"a","refresh_token":"r","id_token":"i","account_id":"{account}"}}}}"#,
            rfc3339(at)
        )
    }

    fn codex_with(access: &str, refresh: &str, id: &str, at: DateTime<Utc>) -> String {
        format!(
            r#"{{"auth_mode":"chatgpt","last_refresh":"{}","tokens":{{"access_token":"{access}","refresh_token":"{refresh}","id_token":"{id}","account_id":"acct"}}}}"#,
            rfc3339(at)
        )
    }

    #[test]
    fn parse_codex_auth_cases() {
        for (v, want) in [
            (codex_auth("acct", Utc::now()), true),
            ("sk-proj-apikey".into(), false),
            (
                r#"{"auth_mode":"apikey","OPENAI_API_KEY":"x"}"#.into(),
                false,
            ),
            (r#"{"auth_mode":"chatgpt","tokens":{}}"#.into(), false),
            ("{not json".into(), false),
        ] {
            assert_eq!(parse_codex_auth(&v).is_some(), want, "{v}");
        }
    }

    #[test]
    fn codex_auth_refreshed_cases() {
        let now = Utc::now() - Duration::hours(1);
        let cur = codex_auth("acct", now);
        let min = Duration::minutes(1);
        for (name, next, want) in [
            ("newer", codex_auth("acct", now + min), true),
            ("unchanged", cur.clone(), false),
            ("older", codex_auth("acct", now - min), false),
            ("other account", codex_auth("attacker", now + min), false),
            (
                "far future",
                codex_auth("acct", Utc::now() + Duration::hours(1)),
                false,
            ),
            ("garbage", "{}".into(), false),
            (
                "dropped access",
                codex_with("", "r2", "i", now + min),
                false,
            ),
        ] {
            assert_eq!(codex_auth_refreshed(&cur, &next), want, "{name}");
        }
        assert!(
            !codex_auth_refreshed(&codex_auth("", now), &codex_auth("", now + min)),
            "empty account_id should be rejected"
        );
        let jwt_cur = codex_with("a", "r", &fake_jwt("user-123"), now);
        let jwt_same = codex_with("a2", "r2", &fake_jwt("user-123"), now + min);
        let jwt_other = codex_with("a2", "r2", &fake_jwt("attacker-999"), now + min);
        assert!(codex_auth_refreshed(&jwt_cur, &jwt_same));
        assert!(!codex_auth_refreshed(&jwt_cur, &jwt_other));
    }

    #[test]
    fn claude_oauth_token_shapes() {
        assert!(claude_oauth_token("sk-ant-oat01-abc"));
        assert!(!claude_oauth_token("sk-ant-api03-abc"));
    }

    fn claude_auth_json(access: &str, refresh: &str, expires_at: i64) -> String {
        format!(
            r#"{{"claudeAiOauth":{{"accessToken":"{access}","refreshToken":"{refresh}","expiresAt":{expires_at},"scopes":["user:profile","user:inference"],"subscriptionType":"max"}}}}"#
        )
    }

    #[test]
    fn parse_claude_auth_cases() {
        let later = (Utc::now() + Duration::hours(1)).timestamp_millis();
        for (name, v, want) in [
            (
                "valid",
                claude_auth_json("sk-ant-oat01-a", "sk-ant-ort01-r", later),
                true,
            ),
            ("setup token", "sk-ant-oat01-abc".into(), false),
            ("api key", "sk-ant-api03-abc".into(), false),
            (
                "no refresh",
                r#"{"claudeAiOauth":{"accessToken":"sk-ant-oat01-a"}}"#.into(),
                false,
            ),
            (
                "invalidated",
                r#"{"claudeAiOauth":{"accessToken":"","refreshToken":"","expiresAt":0}}"#.into(),
                false,
            ),
            ("garbage", "{not json".into(), false),
        ] {
            assert_eq!(parse_claude_auth(&v).is_some(), want, "{name}");
        }
        assert!(claude_plan_login("sk-ant-oat01-abc"));
        assert!(claude_plan_login(&claude_auth_json("a", "r", 1)));
        assert!(!claude_plan_login("sk-ant-api03-abc"));
    }

    #[test]
    fn claude_auth_refreshed_cases() {
        let base = Utc::now() + Duration::hours(1);
        let ms = |t: DateTime<Utc>| t.timestamp_millis();
        let min = Duration::minutes(1);
        let cur = claude_auth_json("sk-ant-oat01-old", "sk-ant-ort01-old", ms(base));
        for (name, next, want) in [
            (
                "newer",
                claude_auth_json("sk-ant-oat01-new", "sk-ant-ort01-new", ms(base + min)),
                true,
            ),
            ("unchanged", cur.clone(), false),
            (
                "unrotated",
                claude_auth_json("sk-ant-oat01-old", "sk-ant-ort01-old", ms(base + min)),
                false,
            ),
            (
                "bad access pfx",
                claude_auth_json("evil-token", "sk-ant-ort01-new", ms(base + min)),
                false,
            ),
            (
                "bad refresh pfx",
                claude_auth_json("sk-ant-oat01-new", "evil-refresh", ms(base + min)),
                false,
            ),
            (
                "older",
                claude_auth_json("sk-ant-oat01-old", "sk-ant-ort01-old", ms(base - min)),
                false,
            ),
            (
                "far future",
                claude_auth_json(
                    "sk-ant-oat01-new",
                    "sk-ant-ort01-new",
                    ms(Utc::now() + Duration::days(45)),
                ),
                false,
            ),
            (
                "empty",
                r#"{"claudeAiOauth":{"accessToken":"","refreshToken":"","expiresAt":0}}"#.into(),
                false,
            ),
        ] {
            assert_eq!(claude_auth_refreshed(&cur, &next), want, "{name}");
        }

        let rich = |access: &str,
                    refresh: &str,
                    exp: i64,
                    scopes: &str,
                    sub: &str,
                    tier: &str,
                    account: Option<&str>,
                    org: &str,
                    email: &str| {
            let account = account
                .map(|a| format!(r#","accountUuid":"{a}""#))
                .unwrap_or_default();
            format!(
                r#"{{"claudeAiOauth":{{"accessToken":"{access}","refreshToken":"{refresh}","expiresAt":{exp},"scopes":{scopes},"subscriptionType":"{sub}","rateLimitTier":"{tier}"{account},"organizationUuid":"{org}","emailAddress":"{email}"}}}}"#
            )
        };
        let both = r#"["user:inference","user:profile"]"#;
        let tier = "default_claude_max_20x";
        let rich_cur = rich(
            "sk-ant-oat01-old",
            "sk-ant-ort01-old",
            ms(base),
            both,
            "max",
            tier,
            Some("acct-1"),
            "org-1",
            "owner@example.com",
        );
        let exp = ms(base + min);
        let (a, r) = ("sk-ant-oat01-new", "sk-ant-ort01-new");
        let (acct, org, email) = (Some("acct-1"), "org-1", "owner@example.com");
        for (name, next, want) in [
            (
                "same account and metadata",
                rich(a, r, exp, both, "max", tier, acct, org, "OWNER@example.com"),
                true,
            ),
            (
                "different accountUuid",
                rich(a, r, exp, both, "max", tier, Some("acct-evil"), org, email),
                false,
            ),
            (
                "stripped accountUuid",
                rich(a, r, exp, both, "max", tier, None, org, email),
                false,
            ),
            (
                "different organizationUuid",
                rich(a, r, exp, both, "max", tier, acct, "org-evil", email),
                false,
            ),
            (
                "different email",
                rich(
                    a,
                    r,
                    exp,
                    both,
                    "max",
                    tier,
                    acct,
                    org,
                    "attacker@example.com",
                ),
                false,
            ),
            (
                "different subscriptionType",
                rich(a, r, exp, both, "free", tier, acct, org, email),
                false,
            ),
            (
                "different rateLimitTier",
                rich(a, r, exp, both, "max", "other_tier", acct, org, email),
                false,
            ),
            (
                "narrowed scopes",
                rich(
                    a,
                    r,
                    exp,
                    r#"["user:inference"]"#,
                    "max",
                    tier,
                    acct,
                    org,
                    email,
                ),
                false,
            ),
        ] {
            assert_eq!(claude_auth_refreshed(&rich_cur, &next), want, "{name}");
        }

        let jwt_cur = claude_auth_json(&fake_jwt("user-1"), "sk-ant-ort01-old", ms(base));
        assert!(claude_auth_refreshed(
            &jwt_cur,
            &claude_auth_json(&fake_jwt("user-1"), "sk-ant-ort01-new", ms(base + min))
        ));
        assert!(!claude_auth_refreshed(
            &jwt_cur,
            &claude_auth_json(&fake_jwt("user-evil"), "sk-ant-ort01-new", ms(base + min))
        ));
    }

    #[test]
    fn parse_antigravity_auth_cases() {
        for (name, v, want) in [
            (
                "valid bundle",
                r#"{"v":1,"files":{".gemini/antigravity-cli/installation_id":"id-1",".gemini/antigravity-cli/jetski_state.pbtxt":"state"}}"#,
                true,
            ),
            (
                "valid b64 bundle",
                r#"{"v":1,"files_b64":{".local/share/antigravity/token.bin":"AQID"}}"#,
                true,
            ),
            ("legacy gemini key", "AIzaSyTestKey", false),
            (
                "wrong version",
                r#"{"v":2,"files":{".config/antigravity/plugin-secrets.json":"x"}}"#,
                false,
            ),
            ("empty bundle", r#"{"v":1,"files":{}}"#, false),
            (
                "empty file value",
                r#"{"v":1,"files":{".config/antigravity/plugin-secrets.json":""}}"#,
                false,
            ),
            (
                "invalid base64",
                r#"{"v":1,"files_b64":{".gemini/token.bin":"!!!not-b64"}}"#,
                false,
            ),
            (
                "path traversal",
                r#"{"v":1,"files":{".config/antigravity/plugin-secrets.json":"x",".gemini/../.ssh/id_rsa":"k"}}"#,
                false,
            ),
            (
                "absolute path",
                r#"{"v":1,"files":{".config/antigravity/plugin-secrets.json":"x","/etc/passwd":"k"}}"#,
                false,
            ),
            (
                "disallowed dotdir",
                r#"{"v":1,"files":{".config/antigravity/plugin-secrets.json":"x",".ssh/authorized_keys":"k"}}"#,
                false,
            ),
            ("invalid json", "{not json", false),
        ] {
            assert_eq!(parse_antigravity_auth(v).is_some(), want, "{name}");
        }
    }

    #[test]
    fn path_clean_matches_go() {
        for (input, want) in [
            ("", "."),
            ("a/b", "a/b"),
            ("a//b", "a/b"),
            ("a/./b/", "a/b"),
            ("a/../b", "b"),
            ("a/b/../../..", ".."),
            ("../a", "../a"),
            ("/../a", "/a"),
            ("/a/b/..", "/a"),
            (".gemini/../.ssh/id_rsa", ".ssh/id_rsa"),
            ("abc/def/../../..", ".."),
        ] {
            assert_eq!(go_path_clean(input), want, "{input}");
        }
    }

    fn fake_jwt_with_exp(sub: &str, exp: i64) -> String {
        let hdr = RAW_URL.encode(br#"{"alg":"RS256"}"#);
        let body = RAW_URL.encode(serde_json::json!({ "sub": sub, "exp": exp }).to_string());
        format!("{hdr}.{body}.sig")
    }

    #[test]
    fn codex_auth_expires_at_reads_jwt_exp() {
        let exp = (Utc::now() + Duration::hours(1)).timestamp();
        let raw = codex_with(&fake_jwt_with_exp("u1", exp), "r", "i", Utc::now());
        let auth = parse_codex_auth(&raw).expect("codex");
        assert_eq!(
            codex_auth_expires_at(&auth).map(|t| t.timestamp()),
            Some(exp)
        );
        let opaque = parse_codex_auth(&codex_with("opaque", "r", "i", Utc::now())).expect("codex");
        assert_eq!(codex_auth_expires_at(&opaque), None);
    }

    #[test]
    fn antigravity_auth_refreshed_and_roundtrip_b64() {
        let base = Utc::now() + Duration::minutes(10);
        let later = base + Duration::hours(1);
        let earlier = base - Duration::minutes(5);
        let far_future = Utc::now() + Duration::days(45);

        let cur_files = BTreeMap::from([
            (
                ".gemini/antigravity-cli/installation_id".to_string(),
                b"inst-1".to_vec(),
            ),
            (
                ".gemini/oauth_creds.json".to_string(),
                serde_json::json!({
                    "access_token": fake_jwt_with_exp("user-1", base.timestamp()),
                    "refresh_token": "1//old",
                    "email": "owner@example.com",
                    "expiry_date": base.timestamp_millis(),
                })
                .to_string()
                .into_bytes(),
            ),
            (
                ".gemini/antigravity-cli/oauth_creds.bin".to_string(),
                vec![0xff, 0x00, 0x01, 0x02],
            ),
        ]);
        let cur = encode_antigravity_auth_bundle(&cur_files).expect("encode cur");
        let parsed = parse_antigravity_auth(&cur).expect("parse cur");
        assert!(
            parsed
                .files_b64
                .contains_key(".gemini/antigravity-cli/oauth_creds.bin")
        );
        assert_eq!(parsed.decode_files().expect("decode"), cur_files);
        assert_eq!(
            antigravity_auth_expires_at(&parsed).map(|t| t.timestamp_millis()),
            Some(base.timestamp_millis())
        );

        // Unchanged rejected.
        assert!(!antigravity_auth_refreshed(&cur, &cur));

        // Valid rotation (JSON + binary).
        let mut rotated = cur_files.clone();
        rotated.insert(
            ".gemini/oauth_creds.json".to_string(),
            serde_json::json!({
                "access_token": fake_jwt_with_exp("user-1", later.timestamp()),
                "refresh_token": "1//new",
                "email": "OWNER@example.com",
                "expiry_date": later.timestamp_millis(),
            })
            .to_string()
            .into_bytes(),
        );
        rotated.insert(
            ".gemini/antigravity-cli/oauth_creds.bin".to_string(),
            vec![0xff, 0x00, 0x09, 0x0a],
        );
        let next = encode_antigravity_auth_bundle(&rotated).expect("encode next");
        assert!(antigravity_auth_refreshed(&cur, &next));

        // Smuggled extra file rejected.
        let mut smuggled = rotated.clone();
        smuggled.insert(".config/evil.json".to_string(), b"{}".to_vec());
        let smuggled_raw = encode_antigravity_auth_bundle(&smuggled).expect("encode smuggled");
        assert!(!antigravity_auth_refreshed(&cur, &smuggled_raw));

        // Changed installation_id rejected.
        let mut bad_inst = rotated.clone();
        bad_inst.insert(
            ".gemini/antigravity-cli/installation_id".to_string(),
            b"inst-evil".to_vec(),
        );
        let bad_inst_raw = encode_antigravity_auth_bundle(&bad_inst).expect("encode bad_inst");
        assert!(!antigravity_auth_refreshed(&cur, &bad_inst_raw));

        // Different email / JWT subject rejected.
        let mut bad_email = rotated.clone();
        bad_email.insert(
            ".gemini/oauth_creds.json".to_string(),
            serde_json::json!({
                "access_token": fake_jwt_with_exp("user-1", later.timestamp()),
                "refresh_token": "1//new",
                "email": "attacker@example.com",
                "expiry_date": later.timestamp_millis(),
            })
            .to_string()
            .into_bytes(),
        );
        assert!(!antigravity_auth_refreshed(
            &cur,
            &encode_antigravity_auth_bundle(&bad_email).expect("enc")
        ));

        let mut bad_sub = rotated.clone();
        bad_sub.insert(
            ".gemini/oauth_creds.json".to_string(),
            serde_json::json!({
                "access_token": fake_jwt_with_exp("attacker-2", later.timestamp()),
                "refresh_token": "1//new",
                "email": "owner@example.com",
                "expiry_date": later.timestamp_millis(),
            })
            .to_string()
            .into_bytes(),
        );
        assert!(!antigravity_auth_refreshed(
            &cur,
            &encode_antigravity_auth_bundle(&bad_sub).expect("enc")
        ));

        // Backwards expiry or far-future expiry rejected.
        for bad_exp in [earlier, far_future] {
            let mut m = rotated.clone();
            m.insert(
                ".gemini/oauth_creds.json".to_string(),
                serde_json::json!({
                    "access_token": fake_jwt_with_exp("user-1", bad_exp.timestamp()),
                    "refresh_token": "1//new",
                    "email": "owner@example.com",
                    "expiry_date": bad_exp.timestamp_millis(),
                })
                .to_string()
                .into_bytes(),
            );
            assert!(!antigravity_auth_refreshed(
                &cur,
                &encode_antigravity_auth_bundle(&m).expect("enc")
            ));
        }
    }
}
