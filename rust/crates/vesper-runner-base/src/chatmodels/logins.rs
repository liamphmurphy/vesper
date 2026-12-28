//! Saving a plan login a harness refreshed inside a VM. A refresh token is
//! single-use, so a rotation that isn't saved signs the harness out on the
//! next run; but the rotated login comes from a VM an agent could write to,
//! so it replaces the stored one only when it is a valid refresh of it.

use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::agentdef::{HARNESS_ANTIGRAVITY, HARNESS_CLAUDE_CODE, HARNESS_CODEX};

use super::key_secret;
use super::subscription::{
    RefreshRefusal, antigravity_auth_refreshed, claude_refresh_refusal, codex_auth_refreshed,
};

/// Whether `next` is a valid, strictly newer refresh of `harness`'s plan
/// login `current`. False for a harness without plan logins.
pub fn login_refreshed(harness: &str, current: &str, next: &str) -> bool {
    login_refusal(harness, current, next).is_none()
}

/// Why `next` is not a valid refresh of `harness`'s plan login `current`, or
/// `None` when it is. Claude's names the field that differs; the others only
/// say whether it was a stale copy.
pub fn login_refusal(harness: &str, current: &str, next: &str) -> Option<RefreshRefusal> {
    let refreshed = match harness {
        HARNESS_CLAUDE_CODE => return claude_refresh_refusal(current, next),
        HARNESS_CODEX => codex_auth_refreshed(current, next),
        HARNESS_ANTIGRAVITY => antigravity_auth_refreshed(current, next),
        _ => return Some(RefreshRefusal::Mismatch("harness has no plan login")),
    };
    if refreshed {
        None
    } else if current == next {
        Some(RefreshRefusal::Stale)
    } else {
        Some(RefreshRefusal::Mismatch(
            "not a newer login for the same account",
        ))
    }
}

/// Replaces `harness`'s plan login in workspace `ws` with `next` when it is a
/// valid refresh of the stored one, and leaves it alone otherwise. A refused
/// newer login is logged with its reason: the refresh token it carries may
/// already have spent the stored one, so the harness is about to be signed
/// out, and without the log nothing says why. Returns why it wasn't saved,
/// or `None` when it was.
pub async fn save_refreshed_login(
    secrets: &vesper_db::secrets::Service,
    ws: Uuid,
    harness: &str,
    next: &str,
) -> Result<Option<RefreshRefusal>, AppError> {
    let name = key_secret(harness);
    if name.is_empty() {
        return Ok(Some(RefreshRefusal::Mismatch("harness has no plan login")));
    }
    let mut refused = None;
    secrets
        .replace(ws, name, |current| {
            refused = login_refusal(harness, current, next);
            refused.is_none().then(|| next.to_owned())
        })
        .await?;
    match refused {
        Some(RefreshRefusal::Mismatch(reason)) => tracing::warn!(
            workspace = %ws,
            harness,
            reason,
            "refused to save a rotated plan login; the stored one may no longer refresh"
        ),
        Some(RefreshRefusal::Stale) => {
            tracing::debug!(workspace = %ws, harness, "rotated plan login is not newer; kept the stored one");
        }
        None => {}
    }
    Ok(refused)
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
    fn login_refusal_names_why_a_rotation_is_not_saved() {
        let old = claude_login("a", 60_000);
        let new = claude_login("b", 3_600_000);
        assert_eq!(login_refusal(HARNESS_CLAUDE_CODE, &old, &new), None);
        assert_eq!(
            login_refusal(HARNESS_CLAUDE_CODE, &new, &old),
            Some(RefreshRefusal::Stale)
        );
        assert_eq!(
            login_refusal(HARNESS_CLAUDE_CODE, &new, &new),
            Some(RefreshRefusal::Stale)
        );
        let mut other_plan: serde_json::Value = serde_json::from_str(&new).unwrap();
        other_plan["claudeAiOauth"]["subscriptionType"] = "pro".into();
        let mut stored: serde_json::Value = serde_json::from_str(&old).unwrap();
        stored["claudeAiOauth"]["subscriptionType"] = "max".into();
        assert_eq!(
            login_refusal(
                HARNESS_CLAUDE_CODE,
                &stored.to_string(),
                &other_plan.to_string()
            ),
            Some(RefreshRefusal::Mismatch("subscriptionType changed"))
        );
        assert_eq!(
            login_refusal(HARNESS_CODEX, &old, &old),
            Some(RefreshRefusal::Stale)
        );
        assert!(matches!(
            login_refusal(HARNESS_CODEX, &old, &new),
            Some(RefreshRefusal::Mismatch(_))
        ));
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
