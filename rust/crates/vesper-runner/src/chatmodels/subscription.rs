//! Recognizing plan (subscription) logins stored in the harness secrets, and
//! accepting only genuine refreshes of them, ported from
//! `server/internal/chatmodels/subscription.go`.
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

/// Go's `base64.RawURLEncoding`: no padding, lenient trailing bits.
const RAW_URL: GeneralPurpose = GeneralPurpose::new(
    &base64::alphabet::URL_SAFE,
    GeneralPurposeConfig::new()
        .with_encode_padding(false)
        .with_decode_padding_mode(DecodePaddingMode::RequireNone)
        .with_decode_allow_trailing_bits(true),
);

/// Go's `base64.StdEncoding`: padding required, lenient trailing bits.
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

/// Parses `v` as JSON only when it looks like an object, as Go does.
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
    let (Some(cur), Some(n)) = (parse_claude_auth(current), parse_claude_auth(next)) else {
        return false;
    };
    let (cur, n) = (&cur.claude_ai_oauth, &n.claude_ai_oauth);
    let horizon = (Utc::now() + chrono::Duration::days(30)).timestamp_millis();
    if n.expires_at <= cur.expires_at || n.expires_at >= horizon {
        return false;
    }
    if n.access_token == cur.access_token && n.refresh_token == cur.refresh_token {
        return false;
    }
    if claude_oauth_token(&cur.access_token) && !claude_oauth_token(&n.access_token) {
        return false;
    }
    if cur.refresh_token.starts_with("sk-ant-ort") && !n.refresh_token.starts_with("sk-ant-ort") {
        return false;
    }
    if !cur.account_uuid.is_empty() && n.account_uuid != cur.account_uuid {
        return false;
    }
    if !cur.organization_uuid.is_empty() && n.organization_uuid != cur.organization_uuid {
        return false;
    }
    if !cur.email_address.is_empty() && !eq_fold(n.email_address.trim(), cur.email_address.trim()) {
        return false;
    }
    if let Some(cur_sub) = jwt_subject(&cur.access_token)
        && jwt_subject(&n.access_token).as_deref() != Some(cur_sub.as_str())
    {
        return false;
    }
    if !cur.subscription_type.is_empty() && n.subscription_type != cur.subscription_type {
        return false;
    }
    if !cur.rate_limit_tier.is_empty() && n.rate_limit_tier != cur.rate_limit_tier {
        return false;
    }
    cur.scopes.iter().all(|s| n.scopes.contains(s))
}

/// Go's `strings.EqualFold` for the strings compared here.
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

/// Go's zero `time.Time` (0001-01-01 UTC), what a missing or null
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

/// Go's `path.Clean`: the shortest lexically equivalent slash path.
pub(crate) fn go_path_clean(p: &str) -> String {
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
                // Drop the separator too, as Go's lazybuf rewinds to it.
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
}
