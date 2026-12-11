//! Cache policy and payload sanitization for the local-first SQLite read cache.
//!
//! Secrets, credentials, auth flows, transient streams, and temporary chats are
//! never persisted to disk.

use std::collections::HashSet;

use serde_json::Value;

/// Maximum single snapshot payload size allowed on disk (2 MiB).
pub const QS_MAX_ENTRY_BYTES: usize = 2 * 1024 * 1024;

const EXCLUDED_TOP_SEGMENTS: &[&str] = &[
    "secrets",
    "api-secrets",
    "api-secret-approvals",
    "api-secret-proposals",
    "credentials",
    "auth",
    "sign-in",
    "sign-ins",
    "backup",
    "export",
    "events",
    "runner",
];

/// Result of sanitizing a JSON response payload before persisting to SQLite.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct QsSanitizeResult {
    /// Sanitized payload bytes, or `None` when the entry must not be written to disk.
    pub payload: Option<Vec<u8>>,
    /// Newly discovered temporary chat IDs that must be excluded and purged from cache.
    pub newly_excluded_chat_ids: Vec<String>,
}

/// Returns the maximum single cached entry size in bytes (2 MiB).
#[uniffi::export]
pub fn qs_max_entry_bytes() -> u64 {
    QS_MAX_ENTRY_BYTES as u64
}

/// Percent-decodes a single path segment (RFC 3986 `%XX`), falling back to the
/// original string if the decoded bytes are not valid UTF-8 (matching Swift's
/// `String.removingPercentEncoding ?? self`).
pub(crate) fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_string())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Returns `true` if a response for `method` and `segments` (the path segments
/// after `/api/v1`) may be persisted to the local SQLite snapshot cache.
#[uniffi::export]
pub fn qs_is_cacheable(method: String, segments: Vec<String>) -> bool {
    is_cacheable_ref(&method, &segments)
}

pub(crate) fn is_cacheable_ref(method: &str, segments: &[String]) -> bool {
    if !method.eq_ignore_ascii_case("GET") {
        return false;
    }
    let Some(first_raw) = segments.first() else {
        return false;
    };
    let first = first_raw.to_ascii_lowercase();
    if EXCLUDED_TOP_SEGMENTS.contains(&first.as_str()) {
        return false;
    }
    // Exclude sensitive nested endpoints (Mail Butler credentials/config,
    // companion pairing, secret approvals, run event streams).
    if first == "mail" && segments.len() >= 2 && segments[1].eq_ignore_ascii_case("account") {
        return false;
    }
    if first == "companion" && segments.len() >= 2 {
        let sub = segments[1].to_ascii_lowercase();
        if sub == "pair" || sub == "devices" || sub == "pairing" {
            return false;
        }
    }
    if first == "runs" && segments.iter().any(|s| s == "events") {
        return false;
    }
    if segments
        .iter()
        .any(|s| s == "relay" || s == "secret-approvals" || s == "secrets")
    {
        return false;
    }
    true
}

/// Sanitizes a JSON payload before persisting and discovers temporary chat IDs
/// that must never hit disk.
#[uniffi::export]
pub fn qs_sanitize_payload(
    segments: Vec<String>,
    data: Vec<u8>,
    excluded_chat_ids: Vec<String>,
) -> QsSanitizeResult {
    let mut excluded: HashSet<String> = excluded_chat_ids.into_iter().collect();
    sanitize_payload_in_place(&segments, data, &mut excluded)
}

pub(crate) fn sanitize_payload_in_place(
    segments: &[String],
    data: Vec<u8>,
    excluded_chat_ids: &mut HashSet<String>,
) -> QsSanitizeResult {
    if data.is_empty() || data.len() > QS_MAX_ENTRY_BYTES {
        return QsSanitizeResult {
            payload: None,
            newly_excluded_chat_ids: Vec::new(),
        };
    }
    let Some(first_raw) = segments.first() else {
        return QsSanitizeResult {
            payload: Some(data),
            newly_excluded_chat_ids: Vec::new(),
        };
    };

    let mut newly_excluded = Vec::new();
    if first_raw.eq_ignore_ascii_case("chats") {
        if segments.len() >= 2 {
            let chat_id = percent_decode(&segments[1]);
            if excluded_chat_ids.contains(&chat_id) {
                return QsSanitizeResult {
                    payload: None,
                    newly_excluded_chat_ids: Vec::new(),
                };
            }
            // Single chat session detail: detect `"temporary": true`.
            if segments.len() == 2
                && let Ok(Value::Object(obj)) = serde_json::from_slice::<Value>(&data)
                && obj.get("temporary").and_then(Value::as_bool) == Some(true)
            {
                if excluded_chat_ids.insert(chat_id.clone()) {
                    newly_excluded.push(chat_id);
                }
                return QsSanitizeResult {
                    payload: None,
                    newly_excluded_chat_ids: newly_excluded,
                };
            }
        } else if let Ok(Value::Object(mut obj)) = serde_json::from_slice::<Value>(&data)
            && let Some(chats) = obj.get("chats").and_then(Value::as_array)
        {
            let mut filtered = Vec::with_capacity(chats.len());
            let mut stripped = false;
            for chat in chats {
                let is_temp = chat
                    .as_object()
                    .and_then(|c| c.get("temporary"))
                    .and_then(Value::as_bool)
                    == Some(true);
                if is_temp {
                    stripped = true;
                    if let Some(id) = chat
                        .as_object()
                        .and_then(|c| c.get("id"))
                        .and_then(Value::as_str)
                        && !id.is_empty()
                        && excluded_chat_ids.insert(id.to_string())
                    {
                        newly_excluded.push(id.to_string());
                    }
                } else {
                    filtered.push(chat.clone());
                }
            }
            if stripped {
                obj.insert("chats".to_string(), Value::Array(filtered));
                let serialized = serde_json::to_vec(&Value::Object(obj)).ok();
                return QsSanitizeResult {
                    payload: serialized,
                    newly_excluded_chat_ids: newly_excluded,
                };
            }
        }
    }

    QsSanitizeResult {
        payload: Some(data),
        newly_excluded_chat_ids: newly_excluded,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn segs(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn excludes_non_get_and_all_sensitive_endpoints() {
        assert!(!qs_is_cacheable("POST".into(), segs(&["chats"])));
        assert!(!qs_is_cacheable(
            "PATCH".into(),
            segs(&["tickets", "PAY-1"])
        ));
        assert!(!qs_is_cacheable("GET".into(), vec![]));
        assert!(qs_is_cacheable("get".into(), segs(&["tickets", "PAY-1"])));

        for top in EXCLUDED_TOP_SEGMENTS {
            assert!(
                !qs_is_cacheable("GET".into(), segs(&[top])),
                "expected /{top} to be excluded"
            );
            assert!(
                !qs_is_cacheable("GET".into(), segs(&[&top.to_uppercase(), "sub"])),
                "expected uppercase /{top}/sub to be excluded"
            );
        }

        // Nested exclusions
        assert!(!qs_is_cacheable("GET".into(), segs(&["mail", "account"])));
        assert!(!qs_is_cacheable("GET".into(), segs(&["mail", "ACCOUNT"])));
        assert!(qs_is_cacheable("GET".into(), segs(&["mail", "messages"])));

        for sub in ["pair", "devices", "pairing"] {
            assert!(!qs_is_cacheable("GET".into(), segs(&["companion", sub])));
        }
        assert!(qs_is_cacheable(
            "GET".into(),
            segs(&["companion", "status"])
        ));

        assert!(!qs_is_cacheable(
            "GET".into(),
            segs(&["runs", "r1", "events"])
        ));
        assert!(qs_is_cacheable("GET".into(), segs(&["runs", "r1"])));

        assert!(!qs_is_cacheable(
            "GET".into(),
            segs(&["chats", "c1", "relay"])
        ));
        assert!(!qs_is_cacheable(
            "GET".into(),
            segs(&["chats", "c1", "secret-approvals"])
        ));
        assert!(!qs_is_cacheable(
            "GET".into(),
            segs(&["projects", "p1", "secrets"])
        ));
    }

    #[test]
    fn sanitizes_temporary_chats_and_enforces_size_limit() {
        // Empty and oversized payloads are dropped.
        assert!(
            qs_sanitize_payload(segs(&["tickets"]), vec![], vec![])
                .payload
                .is_none()
        );
        assert!(
            qs_sanitize_payload(
                segs(&["tickets"]),
                vec![b'a'; QS_MAX_ENTRY_BYTES + 1],
                vec![]
            )
            .payload
            .is_none()
        );

        // Single temporary chat detail is dropped and its ID recorded.
        let temp_detail = br#"{"id":"temp-1","title":"Private","temporary":true}"#.to_vec();
        let res = qs_sanitize_payload(segs(&["chats", "temp-1"]), temp_detail, vec![]);
        assert!(res.payload.is_none());
        assert_eq!(res.newly_excluded_chat_ids, vec!["temp-1"]);

        // Already excluded chat sub-resource is dropped.
        let msg_res = qs_sanitize_payload(
            segs(&["chats", "temp-1", "messages"]),
            br#"{"messages":[]}"#.to_vec(),
            vec!["temp-1".into()],
        );
        assert!(msg_res.payload.is_none());
        assert!(msg_res.newly_excluded_chat_ids.is_empty());

        // Collection snapshot strips temporary chats and records their IDs.
        let list =
            br#"{"chats":[{"id":"normal-1","temporary":false},{"id":"temp-2","temporary":true}]}"#
                .to_vec();
        let list_res = qs_sanitize_payload(segs(&["chats"]), list, vec![]);
        assert_eq!(list_res.newly_excluded_chat_ids, vec!["temp-2"]);
        let parsed: Value = serde_json::from_slice(list_res.payload.as_ref().unwrap()).unwrap();
        let chats = parsed["chats"].as_array().unwrap();
        assert_eq!(chats.len(), 1);
        assert_eq!(chats[0]["id"], "normal-1");
    }
}
