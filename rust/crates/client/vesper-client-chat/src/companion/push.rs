//! APNs device token formatting, payload normalization, notification action routing, and
//! deep-link conversion (`CompanionPushLogic.swift`).

use super::live_activity::CcCompApiCall;
use super::time::is_uuid;

pub const PUSH_ACTION_APPROVE: &str = "VESPER_ACTION_APPROVE";
pub const PUSH_ACTION_DECLINE: &str = "VESPER_ACTION_DECLINE";

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct CcCompPushPayload {
    pub item_id: String,
    pub kind: String,
    pub href: String,
    pub run_id: Option<String>,
    pub agent_handle: Option<String>,
    pub push_request_id: Option<String>,
}

fn non_empty_trimmed(raw: Option<String>) -> Option<String> {
    let trimmed = raw?.trim().to_string();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

#[uniffi::export]
pub fn cc_comp_push_normalize_payload(
    item_id: Option<String>,
    kind: Option<String>,
    href: Option<String>,
    run_id: Option<String>,
    agent_handle: Option<String>,
    push_request_id: Option<String>,
) -> CcCompPushPayload {
    CcCompPushPayload {
        item_id: non_empty_trimmed(item_id).unwrap_or_default(),
        kind: non_empty_trimmed(kind).unwrap_or_default(),
        href: non_empty_trimmed(href).unwrap_or_else(|| "/inbox".to_string()),
        run_id: non_empty_trimmed(run_id),
        agent_handle: non_empty_trimmed(agent_handle),
        push_request_id: non_empty_trimmed(push_request_id),
    }
}

#[uniffi::export]
pub fn cc_comp_push_hex_token(bytes: Vec<u8>) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

#[uniffi::export]
pub fn cc_comp_push_register_token_request(token: String, environment: String) -> CcCompApiCall {
    let body = serde_json::json!({
        "token": token,
        "environment": environment,
    });
    CcCompApiCall {
        method: "PUT".to_string(),
        path: "/api/v1/companion/push-token".to_string(),
        body_json: body.to_string(),
    }
}

#[uniffi::export]
pub fn cc_comp_push_clear_token_request() -> CcCompApiCall {
    CcCompApiCall {
        method: "DELETE".to_string(),
        path: "/api/v1/companion/push-token".to_string(),
        body_json: "{}".to_string(),
    }
}

#[uniffi::export]
pub fn cc_comp_push_action_request(
    payload: CcCompPushPayload,
    action_identifier: String,
    _reply_text: Option<String>,
) -> Option<CcCompApiCall> {
    let approve = match action_identifier.as_str() {
        PUSH_ACTION_APPROVE => true,
        PUSH_ACTION_DECLINE => false,
        _ => return None,
    };

    if payload.kind == "push_request"
        && let Some(pr_id) = payload.push_request_id.as_deref()
        && is_uuid(pr_id)
    {
        let decision = if approve { "push" } else { "deny" };
        return Some(CcCompApiCall {
            method: "POST".to_string(),
            path: format!("/api/v1/push-requests/{pr_id}/decision"),
            body_json: serde_json::json!({ "decision": decision }).to_string(),
        });
    }

    notification_decision_request(&payload.item_id, &payload.kind, approve)
}

/// Mirrors `NotificationLogic.decisionRequest` for APNs and Needs You approval routing.
pub(crate) fn notification_decision_request(
    item_id: &str,
    kind: &str,
    approve: bool,
) -> Option<CcCompApiCall> {
    let mut parts = item_id.split(':');
    let prefix = parts.next()?;
    let id = parts.next()?;
    if parts.next().is_some() || !is_uuid(id) {
        return None;
    }
    match prefix {
        "approval" if kind == "approval" => Some(CcCompApiCall {
            method: "POST".to_string(),
            path: format!(
                "/api/v1/approvals/{id}/{}",
                if approve { "approve" } else { "deny" }
            ),
            body_json: "{}".to_string(),
        }),
        "connector_approval" if kind == "connector_approval" => Some(CcCompApiCall {
            method: "POST".to_string(),
            path: format!("/api/v1/connector-approvals/{id}"),
            body_json: serde_json::json!({
                "decision": if approve { "allow" } else { "deny" }
            })
            .to_string(),
        }),
        "secret_approval" if kind == "secret_approval" => Some(CcCompApiCall {
            method: "POST".to_string(),
            path: format!("/api/v1/api-secret-approvals/{id}"),
            body_json: serde_json::json!({
                "decision": if approve { "allow" } else { "deny" }
            })
            .to_string(),
        }),
        _ => None,
    }
}

#[uniffi::export]
pub fn cc_comp_push_deep_link(href: String) -> String {
    let clean = href.split_once('?').map(|(p, _)| p).unwrap_or(&href);
    let parts: Vec<&str> = clean.split('/').filter(|s| !s.is_empty()).collect();
    match (parts.first().copied(), parts.len()) {
        (Some("chat"), 2) => format!("vesper://chat/{}", parts[1]),
        (Some("runs"), 2) => format!("vesper://run/{}", parts[1]),
        (Some("knowledge"), 2) => format!("vesper://page/{}", parts[1]),
        (Some("mission"), 1) => "vesper://mission".to_string(),
        _ => "vesper://inbox".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_token_encoding() {
        assert_eq!(
            cc_comp_push_hex_token(vec![0x00, 0x0a, 0xbc, 0xff]),
            "000abcff"
        );
    }

    #[test]
    fn approval_and_push_request_action_routing() {
        let id = "11111111-1111-1111-1111-111111111111";
        let payload = CcCompPushPayload {
            item_id: format!("approval:{id}"),
            kind: "approval".to_string(),
            href: "/inbox".to_string(),
            run_id: None,
            agent_handle: None,
            push_request_id: None,
        };
        let approve =
            cc_comp_push_action_request(payload.clone(), PUSH_ACTION_APPROVE.to_string(), None)
                .unwrap();
        assert_eq!(approve.path, format!("/api/v1/approvals/{id}/approve"));
        let decline =
            cc_comp_push_action_request(payload, PUSH_ACTION_DECLINE.to_string(), None).unwrap();
        assert_eq!(decline.path, format!("/api/v1/approvals/{id}/deny"));

        let pr_id = "44444444-4444-4444-4444-444444444444";
        let pr_payload = CcCompPushPayload {
            item_id: format!("push_request:{pr_id}"),
            kind: "push_request".to_string(),
            href: "/chat/22222222-2222-2222-2222-222222222222".to_string(),
            run_id: None,
            agent_handle: None,
            push_request_id: Some(pr_id.to_string()),
        };
        let pr_approve =
            cc_comp_push_action_request(pr_payload.clone(), PUSH_ACTION_APPROVE.to_string(), None)
                .unwrap();
        assert_eq!(
            pr_approve.path,
            format!("/api/v1/push-requests/{pr_id}/decision")
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&pr_approve.body_json).unwrap()["decision"],
            "push"
        );
        let pr_decline =
            cc_comp_push_action_request(pr_payload, PUSH_ACTION_DECLINE.to_string(), None).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&pr_decline.body_json).unwrap()["decision"],
            "deny"
        );
    }

    #[test]
    fn question_reply_returns_none_and_deep_links_map() {
        let payload = CcCompPushPayload {
            item_id: "question:11111111-1111-1111-1111-111111111111".to_string(),
            kind: "question".to_string(),
            href: "/runs/11111111-1111-1111-1111-111111111111".to_string(),
            run_id: None,
            agent_handle: Some("judy".to_string()),
            push_request_id: None,
        };
        assert!(
            cc_comp_push_action_request(
                payload,
                "VESPER_ACTION_REPLY".to_string(),
                Some("Ship it!".to_string())
            )
            .is_none()
        );

        let id = "22222222-2222-2222-2222-222222222222";
        assert_eq!(
            cc_comp_push_deep_link(format!("/chat/{id}?message=abc")),
            format!("vesper://chat/{id}")
        );
        assert_eq!(
            cc_comp_push_deep_link(format!("/runs/{id}")),
            format!("vesper://run/{id}")
        );
        assert_eq!(
            cc_comp_push_deep_link(format!("/knowledge/{id}")),
            format!("vesper://page/{id}")
        );
        assert_eq!(
            cc_comp_push_deep_link("/unknown".to_string()),
            "vesper://inbox"
        );
    }
}
