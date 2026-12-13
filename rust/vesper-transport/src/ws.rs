//! WebSocket URL/request helpers and Node Link enrollment for `vesper-tui --local`.

use http::header::{HeaderName, HeaderValue};
use serde::Deserialize;
use serde_json::json;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use url::Url;
use vesper_client_api::client::{ApiAuthMethod, api_auth_header};
use vesper_proto::runner_node::RUNNER_NODE_ENROLL_PATH;

use crate::config::Profile;
use crate::error::{Result, TransportError};
use crate::http::VesperHttpClient;

/// Converts an `http://` or `https://` base URL into its `ws://` / `wss://`
/// equivalent. Existing `ws://` and `wss://` URLs are returned unchanged.
pub fn http_to_ws_url(base_url: &str) -> Result<Url> {
    let mut url = Url::parse(base_url.trim())?;
    match url.scheme() {
        "http" => {
            url.set_scheme("ws").map_err(|()| {
                TransportError::WebSocket(format!("cannot convert {base_url} to ws"))
            })?;
        }
        "https" => {
            url.set_scheme("wss").map_err(|()| {
                TransportError::WebSocket(format!("cannot convert {base_url} to wss"))
            })?;
        }
        "ws" | "wss" => {}
        other => {
            return Err(TransportError::WebSocket(format!(
                "unsupported URL scheme for WebSocket: {other}"
            )));
        }
    }
    Ok(url)
}

/// Builds a tungstenite HTTP upgrade request with optional Vesper auth header.
pub fn build_ws_request(ws_url: &Url, auth: Option<&ApiAuthMethod>) -> Result<http::Request<()>> {
    let mut req = ws_url
        .as_str()
        .into_client_request()
        .map_err(|e| TransportError::WebSocket(e.to_string()))?;

    if let Some(auth_method) = auth {
        let hdr = api_auth_header(auth_method.clone());
        let name = HeaderName::from_bytes(hdr.name.as_bytes())
            .map_err(|e| TransportError::WebSocket(format!("invalid auth header name: {e}")))?;
        let value = HeaderValue::from_str(&hdr.value)
            .map_err(|e| TransportError::WebSocket(format!("invalid auth header value: {e}")))?;
        req.headers_mut().insert(name, value);
    }

    Ok(req)
}

/// Enrolled Node Link credential returned to `vesper-tui --local`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnrolledLocalTuiNode {
    pub node_id: String,
    pub node_token: String,
    pub ws_url: String,
}

#[derive(Debug, Deserialize)]
struct MintEnrollmentTokenResponse {
    token: String,
}

#[derive(Debug, Deserialize)]
struct EnrollNodeApiResponse {
    node_id: String,
    node_token: String,
    #[serde(default)]
    ws_url: String,
}

/// Mints a short-lived enrollment token using `profile`'s existing user/device
/// auth and redeems it at `/api/v1/runner-nodes/enroll` to obtain a `vrn_`
/// Node Link credential for `vesper-tui --local`.
pub async fn enroll_local_tui_node(
    profile: &Profile,
    node_name: &str,
    hostname: &str,
    backends: &[String],
) -> Result<EnrolledLocalTuiNode> {
    profile.validate()?;
    let client = VesperHttpClient::from_profile(profile)?;

    let mint_body = json!({
        "name": node_name,
        "ttl_seconds": 300,
    });
    let minted: MintEnrollmentTokenResponse = client
        .request_json(
            reqwest::Method::POST,
            "/api/v1/runner-nodes/enrollment-tokens",
            Some(&mint_body),
            &[],
        )
        .await?;

    let enroll_body = json!({
        "token": minted.token,
        "name": node_name,
        "hostname": hostname,
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "backends": backends,
        "capabilities": ["local_tui"],
        "slot_limit": 1,
        "ac_only": false,
    });
    let enrolled: EnrollNodeApiResponse = client
        .request_json(
            reqwest::Method::POST,
            RUNNER_NODE_ENROLL_PATH,
            Some(&enroll_body),
            &[],
        )
        .await?;

    Ok(EnrolledLocalTuiNode {
        node_id: enrolled.node_id,
        node_token: enrolled.node_token,
        ws_url: enrolled.ws_url,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_to_ws_url_handles_schemes() {
        assert_eq!(
            http_to_ws_url("http://127.0.0.1:8000").unwrap().as_str(),
            "ws://127.0.0.1:8000/"
        );
        assert_eq!(
            http_to_ws_url("https://vesper.tailnet.ts.net:8443")
                .unwrap()
                .as_str(),
            "wss://vesper.tailnet.ts.net:8443/"
        );
        assert!(http_to_ws_url("ftp://example.com").is_err());
    }

    #[test]
    fn ws_request_attaches_bearer_and_cookie_headers() {
        let ws_url = http_to_ws_url("https://example.com/api/v1/runner-nodes/ws").unwrap();

        let bearer = ApiAuthMethod::Bearer {
            token: "tok-123".to_string(),
        };
        let req = build_ws_request(&ws_url, Some(&bearer)).unwrap();
        assert_eq!(
            req.headers()
                .get("authorization")
                .unwrap()
                .to_str()
                .unwrap(),
            "Bearer tok-123"
        );

        let cookie = ApiAuthMethod::Cookie {
            cookie_name: "vesper_session".to_string(),
            token: "sess-abc".to_string(),
        };
        let req = build_ws_request(&ws_url, Some(&cookie)).unwrap();
        assert_eq!(
            req.headers().get("cookie").unwrap().to_str().unwrap(),
            "vesper_session=sess-abc"
        );

        let req = build_ws_request(&ws_url, None).unwrap();
        assert!(req.headers().get("authorization").is_none());
        assert!(req.headers().get("cookie").is_none());
    }
}
