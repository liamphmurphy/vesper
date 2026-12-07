//! Core API URL validation/construction, auth header formatting, and HTTP error classification.

use std::fmt;

/// Errors returned by API URL/request helpers.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Error)]
pub enum ApiClientError {
    InvalidPath { path: String },
}

impl fmt::Display for ApiClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ApiClientError::InvalidPath { path } => write!(f, "refusing non-API path {path}"),
        }
    }
}

impl std::error::Error for ApiClientError {}

/// Authentication method for Vesper API requests.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ApiAuthMethod {
    Cookie { cookie_name: String, token: String },
    Bearer { token: String },
}

/// One HTTP header name/value pair.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ApiHeaderPair {
    pub name: String,
    pub value: String,
}

/// Classification of an HTTP status code + response body.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ApiHttpClassification {
    Success,
    Unauthorized { message: String },
    HttpError { status: i32, message: String },
}

/// Validates that `path` starts with `/api/v1/`, contains no `..` traversal, has valid
/// percent-encoding and URI characters, and composes it against `base_url`'s scheme + authority.
#[uniffi::export]
pub fn api_build_url(base_url: String, path: String) -> Result<String, ApiClientError> {
    if !path.starts_with("/api/v1/") || path.contains("..") {
        return Err(ApiClientError::InvalidPath { path });
    }

    let origin = extract_origin(&base_url)
        .ok_or_else(|| ApiClientError::InvalidPath { path: path.clone() })?;

    // Strip any fragment (matching URLComponents(string: path) where only percentEncodedPath and
    // percentEncodedQuery are copied onto baseURL).
    let without_fragment = match path.find('#') {
        Some(idx) => &path[..idx],
        None => &path,
    };

    let (raw_path, raw_query) = match without_fragment.find('?') {
        Some(idx) => (&without_fragment[..idx], Some(&without_fragment[idx + 1..])),
        None => (without_fragment, None),
    };

    if !is_valid_percent_encoded_component(raw_path, false) {
        return Err(ApiClientError::InvalidPath { path });
    }
    if let Some(q) = raw_query
        && !is_valid_percent_encoded_component(q, true)
    {
        return Err(ApiClientError::InvalidPath { path });
    }

    let mut out = String::with_capacity(origin.len() + without_fragment.len());
    out.push_str(origin);
    out.push_str(raw_path);
    if let Some(q) = raw_query {
        out.push('?');
        out.push_str(q);
    }
    Ok(out)
}

/// Builds the HTTP authentication header (`Cookie` or `Authorization: Bearer`) for a request.
#[uniffi::export]
pub fn api_auth_header(auth: ApiAuthMethod) -> ApiHeaderPair {
    match auth {
        ApiAuthMethod::Cookie { cookie_name, token } => ApiHeaderPair {
            name: "Cookie".to_string(),
            value: format!("{cookie_name}={token}"),
        },
        ApiAuthMethod::Bearer { token } => ApiHeaderPair {
            name: "Authorization".to_string(),
            value: format!("Bearer {token}"),
        },
    }
}

/// Classifies an HTTP response status + body into success (2xx), unauthorized (401/403), or
/// an HTTP error with a user-facing message extracted from JSON or plain text.
#[uniffi::export]
pub fn api_classify_http_error(status: i32, body: Vec<u8>) -> ApiHttpClassification {
    if status == 401 || status == 403 {
        return ApiHttpClassification::Unauthorized {
            message: api_error_message(status, body),
        };
    }
    if (200..300).contains(&status) {
        return ApiHttpClassification::Success;
    }
    ApiHttpClassification::HttpError {
        status,
        message: api_error_message(status, body),
    }
}

/// Extracts a concise user-facing error message from an API response body (`{"message":"..."}`,
/// `{"error":"..."}`, plain-text fallback) or falls back to a status-based sentence.
#[uniffi::export]
pub fn api_error_message(status: i32, body: Vec<u8>) -> String {
    if let Some(msg) = extract_body_message(&body) {
        return truncate_chars(&msg, 300);
    }
    match status {
        401 | 403 => "Vesper isn't signed in.".to_string(),
        404 => "It's no longer there.".to_string(),
        409 => "It has already changed; open Vesper to see it.".to_string(),
        _ => format!("The server answered {status}."),
    }
}

fn extract_body_message(body: &[u8]) -> Option<String> {
    if body.is_empty() {
        return None;
    }
    if let Ok(val) = serde_json::from_slice::<serde_json::Value>(body) {
        if let Some(obj) = val.as_object() {
            if let Some(m) = obj
                .get("message")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(m.to_string());
            }
            if let Some(err) = obj.get("error") {
                if let Some(s) = err.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    return Some(s.to_string());
                }
                if let Some(s) = err
                    .as_object()
                    .and_then(|o| o.get("message"))
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    return Some(s.to_string());
                }
            }
        }
        return None;
    }

    // Plain-text fallback (skip HTML error pages so raw markup never leaks into UI banners).
    let text = std::str::from_utf8(body).ok()?.trim();
    if text.is_empty() || text.starts_with('<') {
        return None;
    }
    Some(text.to_string())
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

/// Extracts `scheme://authority` from `base_url`, validating scheme and non-empty host.
fn extract_origin(base_url: &str) -> Option<&str> {
    let scheme_end = base_url.find("://")?;
    let scheme = &base_url[..scheme_end];
    if scheme.is_empty() {
        return None;
    }
    let mut scheme_chars = scheme.bytes();
    if !scheme_chars.next()?.is_ascii_alphabetic() {
        return None;
    }
    if !scheme_chars.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')) {
        return None;
    }

    let after_scheme = scheme_end + 3;
    let rest = &base_url[after_scheme..];
    let authority_end = rest
        .find(['/', '?', '#'])
        .map(|i| after_scheme + i)
        .unwrap_or(base_url.len());
    let authority = &base_url[after_scheme..authority_end];
    if authority.is_empty() || authority.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return None;
    }
    Some(&base_url[..authority_end])
}

/// Validates RFC 3986 percent-encoded path or query characters (matching `URLComponents(string:)`).
fn is_valid_percent_encoded_component(s: &str, is_query: bool) -> bool {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'%' {
            if i + 2 >= bytes.len()
                || !bytes[i + 1].is_ascii_hexdigit()
                || !bytes[i + 2].is_ascii_hexdigit()
            {
                return false;
            }
            i += 3;
            continue;
        }
        let ok = b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'-' | b'.'
                    | b'_'
                    | b'~'
                    | b'!'
                    | b'$'
                    | b'&'
                    | b'\''
                    | b'('
                    | b')'
                    | b'*'
                    | b'+'
                    | b','
                    | b';'
                    | b'='
                    | b':'
                    | b'@'
                    | b'/'
            )
            || (is_query && b == b'?');
        if !ok {
            return false;
        }
        i += 1;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_url_validates_prefix_traversal_and_composes_origin() {
        assert_eq!(
            api_build_url(
                "http://localhost:8080".to_string(),
                "/api/v1/artifacts?type=spec&q=a%2Bb%20c%26d".to_string()
            )
            .unwrap(),
            "http://localhost:8080/api/v1/artifacts?type=spec&q=a%2Bb%20c%26d"
        );
        // Replaces baseURL path/query and ignores fragment
        assert_eq!(
            api_build_url(
                "https://192.168.1.42:8443/old?x=1".to_string(),
                "/api/v1/chats/c1#frag".to_string()
            )
            .unwrap(),
            "https://192.168.1.42:8443/api/v1/chats/c1"
        );
        // Rejects non-/api/v1/ paths
        assert!(matches!(
            api_build_url("http://localhost:8080".to_string(), "/events".to_string()),
            Err(ApiClientError::InvalidPath { .. })
        ));
        // Rejects path traversal
        assert!(matches!(
            api_build_url(
                "http://localhost:8080".to_string(),
                "/api/v1/chats/../secrets".to_string()
            ),
            Err(ApiClientError::InvalidPath { .. })
        ));
        // Rejects unencoded spaces and broken percent-escapes
        assert!(
            api_build_url(
                "http://localhost:8080".to_string(),
                "/api/v1/chats/hello world".to_string()
            )
            .is_err()
        );
        assert!(
            api_build_url(
                "http://localhost:8080".to_string(),
                "/api/v1/chats/%2".to_string()
            )
            .is_err()
        );
        // Rejects invalid base URL
        assert!(api_build_url("not-a-url".to_string(), "/api/v1/health".to_string()).is_err());
    }

    #[test]
    fn auth_header_formats_cookie_and_bearer() {
        let cookie = api_auth_header(ApiAuthMethod::Cookie {
            cookie_name: "vesper_session".to_string(),
            token: "tok123".to_string(),
        });
        assert_eq!(cookie.name, "Cookie");
        assert_eq!(cookie.value, "vesper_session=tok123");

        let bearer = api_auth_header(ApiAuthMethod::Bearer {
            token: "vcd_secret".to_string(),
        });
        assert_eq!(bearer.name, "Authorization");
        assert_eq!(bearer.value, "Bearer vcd_secret");
    }

    #[test]
    fn classify_http_error_and_extract_messages() {
        assert_eq!(
            api_classify_http_error(200, b"{}".to_vec()),
            ApiHttpClassification::Success
        );
        assert_eq!(
            api_classify_http_error(204, Vec::new()),
            ApiHttpClassification::Success
        );
        assert_eq!(
            api_classify_http_error(401, Vec::new()),
            ApiHttpClassification::Unauthorized {
                message: "Vesper isn't signed in.".to_string()
            }
        );
        assert_eq!(
            api_classify_http_error(403, Vec::new()),
            ApiHttpClassification::Unauthorized {
                message: "Vesper isn't signed in.".to_string()
            }
        );
        assert_eq!(
            api_classify_http_error(400, br#"{"message":"  expired code  "}"#.to_vec()),
            ApiHttpClassification::HttpError {
                status: 400,
                message: "expired code".to_string()
            }
        );
        assert_eq!(
            api_classify_http_error(422, br#"{"error":"invalid field"}"#.to_vec()),
            ApiHttpClassification::HttpError {
                status: 422,
                message: "invalid field".to_string()
            }
        );
        assert_eq!(
            api_classify_http_error(502, b"bad gateway".to_vec()),
            ApiHttpClassification::HttpError {
                status: 502,
                message: "bad gateway".to_string()
            }
        );
        // HTML body falls back to status message
        assert_eq!(
            api_classify_http_error(503, b"<html><body>503</body></html>".to_vec()),
            ApiHttpClassification::HttpError {
                status: 503,
                message: "The server answered 503.".to_string()
            }
        );
        // 404 / 409 status fallbacks
        assert_eq!(api_error_message(404, Vec::new()), "It's no longer there.");
        assert_eq!(
            api_error_message(409, b"{}".to_vec()),
            "It has already changed; open Vesper to see it."
        );
        // Truncates long messages to 300 chars
        let long = "x".repeat(400);
        let body = format!(r#"{{"message":"{long}"}}"#).into_bytes();
        assert_eq!(api_error_message(400, body).chars().count(), 300);
    }
}
