//! Saving a plan login a harness refreshed inside a VM. A refresh token is
//! single-use, so a rotation that isn't saved signs the harness out on the
//! next run; but the rotated login comes from a VM an agent could write to,
//! so it replaces the stored one only when it is a valid refresh of it.

use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::agentdef::{HARNESS_ANTIGRAVITY, HARNESS_CLAUDE_CODE, HARNESS_CODEX};

use super::key_secret;
use super::subscription::{
    antigravity_auth_refreshed, claude_auth_refreshed, codex_auth_refreshed,
};

/// Whether `next` is a valid, strictly newer refresh of `harness`'s plan
/// login `current`. False for a harness without plan logins.
pub fn login_refreshed(harness: &str, current: &str, next: &str) -> bool {
    match harness {
        HARNESS_CLAUDE_CODE => claude_auth_refreshed(current, next),
        HARNESS_CODEX => codex_auth_refreshed(current, next),
        HARNESS_ANTIGRAVITY => antigravity_auth_refreshed(current, next),
        _ => false,
    }
}

/// Replaces `harness`'s plan login in workspace `ws` with `next` when it is a
/// valid refresh of the stored one, and leaves it alone otherwise.
pub async fn save_refreshed_login(
    secrets: &vesper_db::secrets::Service,
    ws: Uuid,
    harness: &str,
    next: &str,
) -> Result<(), AppError> {
    let name = key_secret(harness);
    if name.is_empty() {
        return Ok(());
    }
    secrets
        .replace(ws, name, |current| {
            login_refreshed(harness, current, next).then(|| next.to_owned())
        })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claude_login(token: &str, expires_in_ms: i64) -> String {
        let expires_at = chrono::Utc::now().timestamp_millis() + expires_in_ms;
        serde_json::json!({"claudeAiOauth": {
            "accessToken": format!("sk-ant-oat01-{token}"),
            "refreshToken": format!("sk-ant-ort01-{token}"),
            "expiresAt": expires_at,
        }})
        .to_string()
    }

    #[test]
    fn login_refreshed_follows_each_harness_rule() {
        let (old, new) = (claude_login("a", 60_000), claude_login("b", 3_600_000));
        assert!(login_refreshed(HARNESS_CLAUDE_CODE, &old, &new));
        assert!(!login_refreshed(HARNESS_CLAUDE_CODE, &new, &old), "older");
        assert!(
            !login_refreshed(HARNESS_CODEX, &old, &new),
            "not a Codex login"
        );
        assert!(!login_refreshed("local", &old, &new), "no plan login");
    }
}
