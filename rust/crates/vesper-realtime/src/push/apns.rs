//! The HTTP/2 APNs client: ES256 provider JWTs signed with the workspace's
//! .p8 Auth Key, cached for 45 minutes.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Utc};
use p256::SecretKey;
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{Signature, SigningKey};
use p256::pkcs8::DecodePrivateKey;
use p256::pkcs8::der::pem;
use serde::{Deserialize, Serialize};

use super::{
    ActionTarget, Alert, CATEGORY_APPROVAL, CATEGORY_PUSH_REQUEST, CATEGORY_QUESTION,
    DEFAULT_BUNDLE_ID, DeviceTarget, ENV_SANDBOX, LIVE_ACTIVITY_ATTRIBUTES_TYPE,
    LIVE_ACTIVITY_EVENT_END, LIVE_ACTIVITY_EVENT_START, LIVE_ACTIVITY_EVENT_UPDATE,
    LiveActivityAttributes, LiveActivityContentState, LiveActivityNotifier, LiveActivityPush,
    Notifier, PushError, validate_device_token,
};

pub const PRODUCTION_BASE_URL: &str = "https://api.push.apple.com";
pub const SANDBOX_BASE_URL: &str = "https://api.sandbox.push.apple.com";
/// Apple accepts provider JWTs for up to 60 minutes and recommends refreshing
/// every 20-50 minutes.
const JWT_TTL: chrono::Duration = chrono::Duration::minutes(45);
const ERROR_BODY_LIMIT: usize = 4096;

/// Parses an APNs Auth Key (.p8: PKCS#8 ECDSA P-256 PEM), falling back to a
/// SEC1 `EC PRIVATE KEY` in case the key was converted.
pub fn parse_p8_private_key(pem_text: &str) -> Result<SigningKey, PushError> {
    let trimmed = pem_text.trim();
    if trimmed.is_empty() {
        return Err(PushError::Key("private key is empty".into()));
    }
    let (_label, der) = pem::decode_vec(trimmed.as_bytes())
        .map_err(|_| PushError::Key("invalid PEM block in .p8 private key".into()))?;
    let secret = match SecretKey::from_pkcs8_der(&der) {
        Ok(k) => k,
        Err(pkcs8_err) => match SecretKey::from_sec1_der(&der) {
            Ok(k) => k,
            Err(_) => return Err(classify_key_error(&der, &pkcs8_err)),
        },
    };
    Ok(SigningKey::from(secret))
}

/// Distinguishes Go's "not ECDSA" / "not P-256" errors from a parse failure.
fn classify_key_error(der: &[u8], err: &p256::pkcs8::Error) -> PushError {
    use p256::pkcs8::der::Decode;
    use p256::pkcs8::{ObjectIdentifier, PrivateKeyInfoRef};
    const EC_PUBLIC_KEY: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.2.1");
    match PrivateKeyInfoRef::from_der(der) {
        Ok(info) if info.algorithm.oid != EC_PUBLIC_KEY => {
            PushError::Key(".p8 key is not an ECDSA private key".into())
        }
        Ok(_) => PushError::Key(".p8 key must use the P-256 curve".into()),
        Err(_) => PushError::Key(format!("parse .p8 private key: {err}")),
    }
}

type Clock = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

/// Sends notifications straight to Apple's APNs endpoints.
pub struct ApnsClient {
    pub key_id: String,
    pub team_id: String,
    pub bundle_id: String,
    key: SigningKey,
    http: reqwest::Client,
    /// Overridable for tests; empty falls back to Apple's host.
    pub production_url: String,
    pub sandbox_url: String,
    now: Option<Clock>,
    cached_jwt: Mutex<Option<(String, DateTime<Utc>)>>,
}

impl std::fmt::Debug for ApnsClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApnsClient")
            .field("key_id", &self.key_id)
            .field("team_id", &self.team_id)
            .field("bundle_id", &self.bundle_id)
            .finish_non_exhaustive()
    }
}

impl ApnsClient {
    /// A client with a pooled HTTP/2-capable connection pool (15s request
    /// timeout, 16 idle connections, 90s idle timeout, 10s connect timeout).
    pub fn new(
        team_id: &str,
        key_id: &str,
        bundle_id: &str,
        key: SigningKey,
    ) -> Result<Self, PushError> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .connect_timeout(Duration::from_secs(10))
            .pool_max_idle_per_host(16)
            .pool_idle_timeout(Duration::from_secs(90))
            .build()
            .map_err(PushError::Client)?;
        Ok(Self::with_http_client(
            team_id, key_id, bundle_id, key, http,
        ))
    }

    pub fn with_http_client(
        team_id: &str,
        key_id: &str,
        bundle_id: &str,
        key: SigningKey,
        http: reqwest::Client,
    ) -> Self {
        let bundle_id = if bundle_id.trim().is_empty() {
            DEFAULT_BUNDLE_ID
        } else {
            bundle_id
        };
        Self {
            key_id: key_id.trim().to_owned(),
            team_id: team_id.trim().to_owned(),
            bundle_id: bundle_id.trim().to_owned(),
            key,
            http,
            production_url: PRODUCTION_BASE_URL.to_owned(),
            sandbox_url: SANDBOX_BASE_URL.to_owned(),
            now: None,
            cached_jwt: Mutex::new(None),
        }
    }

    /// Replaces the clock (tests drive JWT caching with it).
    pub fn set_clock(&mut self, now: impl Fn() -> DateTime<Utc> + Send + Sync + 'static) {
        self.now = Some(Arc::new(now));
    }

    fn now(&self) -> DateTime<Utc> {
        self.now.as_ref().map_or_else(Utc::now, |f| f())
    }

    /// Delivers one alert to a single iOS device.
    pub async fn send(&self, target: &DeviceTarget, alert: &Alert) -> Result<(), PushError> {
        let body = crate::to_go_json(&alert_payload(alert))?;
        self.post(
            target,
            &self.bundle_id,
            "alert",
            "10",
            clip_ascii(&alert.collapse_id, 64),
            body,
        )
        .await
    }

    /// Delivers one ActivityKit start, update or end push.
    pub async fn send_live_activity(
        &self,
        target: &DeviceTarget,
        la: &LiveActivityPush,
    ) -> Result<(), PushError> {
        let body = crate::to_go_json(&live_activity_payload(la, self.now())?)?;
        let priority = if la.priority == 5 { "5" } else { "10" };
        let topic = format!("{}.push-type.liveactivity", self.bundle_id);
        self.post(target, &topic, "liveactivity", priority, "", body)
            .await
    }

    async fn post(
        &self,
        target: &DeviceTarget,
        topic: &str,
        push_type: &str,
        priority: &str,
        collapse_id: &str,
        body: String,
    ) -> Result<(), PushError> {
        let token = validate_device_token(&target.token)?;
        let jwt = self.provider_token()?;

        let mut base = self.production_url.as_str();
        if base.is_empty() {
            base = PRODUCTION_BASE_URL;
        }
        if target.environment.eq_ignore_ascii_case(ENV_SANDBOX) {
            base = if self.sandbox_url.is_empty() {
                SANDBOX_BASE_URL
            } else {
                &self.sandbox_url
            };
        }
        let endpoint = format!("{}/3/device/{token}", base.trim_end_matches('/'));

        let mut req = self
            .http
            .post(endpoint)
            .header("authorization", format!("bearer {jwt}"))
            .header("apns-topic", topic)
            .header("apns-push-type", push_type)
            .header("apns-priority", priority)
            .header("content-type", "application/json")
            .body(body);
        if !collapse_id.is_empty() {
            req = req.header("apns-collapse-id", collapse_id);
        }
        let mut resp = req.send().await.map_err(PushError::Request)?;
        let status = resp.status().as_u16();
        if status == 200 {
            return Ok(());
        }

        let mut raw = Vec::new();
        while raw.len() < ERROR_BODY_LIMIT {
            match resp.chunk().await {
                Ok(Some(chunk)) => raw.extend_from_slice(&chunk),
                _ => break,
            }
        }
        raw.truncate(ERROR_BODY_LIMIT);
        let reason = serde_json::from_slice::<ErrorBody>(&raw)
            .map(|b| b.reason.trim().to_owned())
            .unwrap_or_default();
        if status == 410
            || (status == 400 && (reason == "BadDeviceToken" || reason == "Unregistered"))
        {
            return Err(PushError::Unregistered(reason));
        }
        let reason = if reason.is_empty() {
            String::from_utf8_lossy(&raw).trim().to_owned()
        } else {
            reason
        };
        Err(PushError::Http { status, reason })
    }

    fn provider_token(&self) -> Result<String, PushError> {
        let now = self.now();
        let mut cache = self
            .cached_jwt
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some((jwt, issued)) = cache.as_ref()
            && now - *issued < JWT_TTL
        {
            return Ok(jwt.clone());
        }
        let jwt = sign_es256_jwt(&self.key_id, &self.team_id, now, &self.key)?;
        *cache = Some((jwt.clone(), now));
        Ok(jwt)
    }
}

impl Notifier for ApnsClient {
    async fn send(&self, target: &DeviceTarget, alert: &Alert) -> Result<(), PushError> {
        ApnsClient::send(self, target, alert).await
    }
}

impl LiveActivityNotifier for ApnsClient {
    async fn send_live_activity(
        &self,
        target: &DeviceTarget,
        push: &LiveActivityPush,
    ) -> Result<(), PushError> {
        ApnsClient::send_live_activity(self, target, push).await
    }
}

#[derive(Serialize)]
struct ApnsPayload<'a> {
    aps: Aps<'a>,
    vesper: &'a ActionTarget,
}

#[derive(Serialize)]
struct Aps<'a> {
    alert: ApsAlert<'a>,
    #[serde(skip_serializing_if = "str::is_empty")]
    sound: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    badge: Option<i64>,
    #[serde(skip_serializing_if = "str::is_empty")]
    category: &'a str,
    #[serde(rename = "thread-id", skip_serializing_if = "str::is_empty")]
    thread_id: &'a str,
    #[serde(rename = "interruption-level", skip_serializing_if = "str::is_empty")]
    interruption_level: &'a str,
}

#[derive(Serialize)]
struct ApsAlert<'a> {
    title: &'a str,
    body: &'a str,
}

#[derive(Deserialize)]
struct ErrorBody {
    #[serde(default)]
    reason: String,
}

#[derive(Serialize)]
struct LiveActivityPayload<'a> {
    aps: LiveActivityAps<'a>,
}

#[derive(Serialize)]
struct LiveActivityAps<'a> {
    timestamp: i64,
    event: String,
    #[serde(rename = "content-state")]
    content_state: &'a LiveActivityContentState,
    #[serde(rename = "attributes-type", skip_serializing_if = "str::is_empty")]
    attributes_type: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    attributes: Option<&'a LiveActivityAttributes>,
    #[serde(rename = "dismissal-date", skip_serializing_if = "Option::is_none")]
    dismissal_date: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    alert: Option<ApsAlert<'a>>,
}

fn alert_payload(alert: &Alert) -> ApnsPayload<'_> {
    let interruption = if [CATEGORY_APPROVAL, CATEGORY_PUSH_REQUEST, CATEGORY_QUESTION]
        .contains(&alert.category.as_str())
    {
        "time-sensitive"
    } else {
        "active"
    };
    ApnsPayload {
        aps: Aps {
            alert: ApsAlert {
                title: &alert.title,
                body: &alert.body,
            },
            sound: "default",
            badge: (alert.badge >= 0).then_some(alert.badge),
            category: &alert.category,
            thread_id: &alert.thread_id,
            interruption_level: interruption,
        },
        vesper: &alert.target,
    }
}

fn live_activity_payload(
    la: &LiveActivityPush,
    now: DateTime<Utc>,
) -> Result<LiveActivityPayload<'_>, PushError> {
    let event = la.event.trim().to_lowercase();
    if ![
        LIVE_ACTIVITY_EVENT_START,
        LIVE_ACTIVITY_EVENT_UPDATE,
        LIVE_ACTIVITY_EVENT_END,
    ]
    .contains(&event.as_str())
    {
        return Err(PushError::LiveActivityEvent(la.event.clone()));
    }
    let mut aps = LiveActivityAps {
        timestamp: la.timestamp.unwrap_or(now).timestamp(),
        event,
        content_state: &la.content_state,
        attributes_type: "",
        attributes: None,
        dismissal_date: None,
        alert: None,
    };
    if aps.event == LIVE_ACTIVITY_EVENT_START {
        let attributes = la
            .attributes
            .as_ref()
            .ok_or(PushError::LiveActivityAttributes)?;
        aps.attributes_type = LIVE_ACTIVITY_ATTRIBUTES_TYPE;
        aps.attributes = Some(attributes);
        if !la.alert_title.trim().is_empty() || !la.alert_body.trim().is_empty() {
            aps.alert = Some(ApsAlert {
                title: &la.alert_title,
                body: &la.alert_body,
            });
        }
    }
    if aps.event == LIVE_ACTIVITY_EVENT_END {
        aps.dismissal_date = la.dismissal_date.map(|d| d.timestamp());
    }
    Ok(LiveActivityPayload { aps })
}

#[derive(Serialize)]
struct JwtHeader<'a> {
    alg: &'a str,
    kid: &'a str,
}

#[derive(Serialize)]
struct JwtClaims<'a> {
    iss: &'a str,
    iat: i64,
}

/// Builds an RFC 7515 ES256 JWT (64-byte raw R||S signature) for APNs. p256
/// signs deterministically (RFC 6979) where Go's ecdsa.Sign is randomized;
/// both verify identically.
fn sign_es256_jwt(
    key_id: &str,
    team_id: &str,
    issued_at: DateTime<Utc>,
    key: &SigningKey,
) -> Result<String, PushError> {
    let header = serde_json::to_vec(&JwtHeader {
        alg: "ES256",
        kid: key_id,
    })?;
    let claims = serde_json::to_vec(&JwtClaims {
        iss: team_id,
        iat: issued_at.timestamp(),
    })?;
    let signing_input = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(header),
        URL_SAFE_NO_PAD.encode(claims)
    );
    let sig: Signature = key
        .try_sign(signing_input.as_bytes())
        .map_err(|e| PushError::Key(format!("sign ES256 JWT: {e}")))?;
    Ok(format!(
        "{signing_input}.{}",
        URL_SAFE_NO_PAD.encode(sig.to_bytes())
    ))
}

/// Trims and clips to `max` bytes (backing off to a char boundary).
fn clip_ascii(s: &str, max: usize) -> &str {
    crate::truncate_bytes(s.trim(), max)
}

#[cfg(test)]
mod tests {
    use super::*;
    use p256::ecdsa::VerifyingKey;
    use p256::ecdsa::signature::Verifier;
    use p256::pkcs8::{EncodePrivateKey, LineEnding};
    use serde_json::Value;
    use std::collections::HashMap;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    fn generate_test_p8() -> (SigningKey, String) {
        use p256::elliptic_curve::Generate;
        let secret = SecretKey::try_generate_from_rng(&mut rand::rngs::SysRng).unwrap();
        let pem = secret.to_pkcs8_pem(LineEnding::LF).unwrap().to_string();
        (SigningKey::from(secret), pem)
    }

    #[derive(Debug, Clone)]
    struct Captured {
        path: String,
        headers: HashMap<String, String>,
        body: String,
    }

    /// A minimal HTTP/1.1 server answering every request with `status`/`body`.
    async fn serve(status: u16, body: &'static str) -> (String, Arc<Mutex<Vec<Captured>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        tokio::spawn(async move {
            loop {
                let Ok((sock, _)) = listener.accept().await else {
                    return;
                };
                let log = log.clone();
                tokio::spawn(async move {
                    let mut r = BufReader::new(sock);
                    loop {
                        let mut line = String::new();
                        if r.read_line(&mut line).await.unwrap_or(0) == 0 {
                            return;
                        }
                        let path = line
                            .split_whitespace()
                            .nth(1)
                            .unwrap_or_default()
                            .to_owned();
                        let mut headers = HashMap::new();
                        loop {
                            let mut h = String::new();
                            r.read_line(&mut h).await.unwrap();
                            let h = h.trim_end();
                            if h.is_empty() {
                                break;
                            }
                            let (k, v) = h.split_once(':').unwrap();
                            headers.insert(k.to_ascii_lowercase(), v.trim().to_owned());
                        }
                        let n: usize = headers
                            .get("content-length")
                            .map_or(0, |v| v.parse().unwrap());
                        let mut buf = vec![0; n];
                        r.read_exact(&mut buf).await.unwrap();
                        log.lock().unwrap().push(Captured {
                            path,
                            headers,
                            body: String::from_utf8(buf).unwrap(),
                        });
                        let resp = format!(
                            "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
                            body.len()
                        );
                        r.get_mut().write_all(resp.as_bytes()).await.unwrap();
                    }
                });
            }
        });
        (url, seen)
    }

    fn client(url: &str, key: SigningKey) -> ApnsClient {
        let mut c = ApnsClient::new("TEAM123456", "KEY1234567", DEFAULT_BUNDLE_ID, key).unwrap();
        c.production_url = url.to_owned();
        c.sandbox_url = url.to_owned();
        c
    }

    #[test]
    fn parse_p8_private_key_and_sign_es256_jwt() {
        let (orig, pem) = generate_test_p8();
        let parsed = parse_p8_private_key(&pem).unwrap();
        assert_eq!(parsed.to_bytes(), orig.to_bytes());

        let now = DateTime::from_timestamp(1_760_000_000, 0).unwrap();
        let tok = sign_es256_jwt("KEY1234567", "TEAM123456", now, &parsed).unwrap();
        let parts: Vec<&str> = tok.split('.').collect();
        assert_eq!(parts.len(), 3);
        assert_eq!(
            URL_SAFE_NO_PAD.decode(parts[0]).unwrap(),
            br#"{"alg":"ES256","kid":"KEY1234567"}"#
        );
        assert_eq!(
            URL_SAFE_NO_PAD.decode(parts[1]).unwrap(),
            br#"{"iss":"TEAM123456","iat":1760000000}"#
        );
        let sig = URL_SAFE_NO_PAD.decode(parts[2]).unwrap();
        assert_eq!(sig.len(), 64);
        let sig = Signature::from_slice(&sig).unwrap();
        VerifyingKey::from(&orig)
            .verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &sig)
            .expect("ES256 signature failed verification");
    }

    #[test]
    fn parse_p8_private_key_errors() {
        assert_eq!(
            parse_p8_private_key("  ").unwrap_err().to_string(),
            "push: private key is empty"
        );
        assert_eq!(
            parse_p8_private_key("garbage").unwrap_err().to_string(),
            "push: invalid PEM block in .p8 private key"
        );
        // SEC1 fallback.
        use p256::elliptic_curve::Generate;
        let secret = SecretKey::try_generate_from_rng(&mut rand::rngs::SysRng).unwrap();
        let sec1 = secret.to_sec1_pem(LineEnding::LF).unwrap();
        assert_eq!(
            parse_p8_private_key(&sec1).unwrap().to_bytes(),
            SigningKey::from(secret).to_bytes()
        );
    }

    #[test]
    fn alert_payload_golden() {
        let alert = Alert {
            title: "Approval needed: Run <bash>".into(),
            body: "Judy · PAY-42".into(),
            badge: 2,
            category: CATEGORY_APPROVAL.into(),
            thread_id: "ticket:PAY-42".into(),
            target: ActionTarget {
                item_id: "approval:1".into(),
                kind: "approval".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(
            crate::to_go_json(&alert_payload(&alert)).unwrap(),
            r#"{"aps":{"alert":{"title":"Approval needed: Run \u003cbash\u003e","body":"Judy · PAY-42"},"sound":"default","badge":2,"category":"VESPER_APPROVAL","thread-id":"ticket:PAY-42","interruption-level":"time-sensitive"},"vesper":{"item_id":"approval:1","kind":"approval"}}"#
        );
        let plain = Alert {
            title: "Hi".into(),
            badge: -1,
            ..Default::default()
        };
        assert_eq!(
            crate::to_go_json(&alert_payload(&plain)).unwrap(),
            r#"{"aps":{"alert":{"title":"Hi","body":""},"sound":"default","interruption-level":"active"},"vesper":{}}"#
        );
    }

    #[test]
    fn live_activity_payload_goldens() {
        let now = DateTime::from_timestamp(1_760_000_000, 0).unwrap();
        let start = LiveActivityPush {
            event: " Start ".into(),
            attributes: Some(LiveActivityAttributes {
                run_id: "r1".into(),
                title: "Fix".into(),
                harness: "claude-code".into(),
                agent_name: "Judy".into(),
                purpose: "ticket".into(),
                ticket_key: "PAY-42".into(),
                started_at_epoch: 1_760_000_000,
                ..Default::default()
            }),
            content_state: LiveActivityContentState {
                state: "running".into(),
                status_label: "Working".into(),
                tool_calls: 4,
                steps_done: 1,
                steps_total: 3,
                updated_at_epoch: 1_760_000_000,
                ..Default::default()
            },
            alert_title: "Judy started working".into(),
            ..Default::default()
        };
        assert_eq!(
            crate::to_go_json(&live_activity_payload(&start, now).unwrap()).unwrap(),
            r#"{"aps":{"timestamp":1760000000,"event":"start","content-state":{"state":"running","status_label":"Working","tool_calls":4,"steps_done":1,"steps_total":3,"needs_attention":false,"updated_at":1760000000},"attributes-type":"AgentRunActivityAttributes","attributes":{"run_id":"r1","title":"Fix","harness":"claude-code","agent_name":"Judy","purpose":"ticket","ticket_key":"PAY-42","started_at":1760000000},"alert":{"title":"Judy started working","body":""}}}"#
        );
        let end = LiveActivityPush {
            event: "end".into(),
            timestamp: Some(now),
            dismissal_date: Some(now + chrono::Duration::minutes(5)),
            ..Default::default()
        };
        assert_eq!(
            crate::to_go_json(&live_activity_payload(&end, now).unwrap()).unwrap(),
            r#"{"aps":{"timestamp":1760000000,"event":"end","content-state":{"state":"","status_label":"","tool_calls":0,"steps_done":0,"steps_total":0,"needs_attention":false,"updated_at":0},"dismissal-date":1760000300}}"#
        );
        let no_attrs = LiveActivityPush {
            event: "start".into(),
            ..Default::default()
        };
        assert!(matches!(
            live_activity_payload(&no_attrs, now),
            Err(PushError::LiveActivityAttributes)
        ));
        let bad = LiveActivityPush {
            event: "pause".into(),
            ..Default::default()
        };
        assert!(matches!(
            live_activity_payload(&bad, now),
            Err(PushError::LiveActivityEvent(_))
        ));
    }

    #[tokio::test]
    async fn send_payload_headers_and_jwt_caching() {
        let (key, _) = generate_test_p8();
        let (url, seen) = serve(200, "").await;
        let clock = Arc::new(Mutex::new(
            DateTime::from_timestamp(1_760_000_000, 0).unwrap(),
        ));
        let mut c = client(&url, key);
        let tick = clock.clone();
        c.set_clock(move || *tick.lock().unwrap());

        let token = "ab".repeat(32);
        let alert = Alert {
            id: "approval:1111:1".into(),
            title: "Approval needed: Run bash".into(),
            body: "Judy · PAY-42".into(),
            badge: 2,
            category: CATEGORY_APPROVAL.into(),
            thread_id: "ticket:PAY-42".into(),
            collapse_id: "approval:11111111-1111-1111-1111-111111111111".into(),
            target: ActionTarget {
                item_id: "approval:11111111-1111-1111-1111-111111111111".into(),
                kind: "approval".into(),
                href: "/chat/22222222-2222-2222-2222-222222222222".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let target = DeviceTarget {
            token: token.clone(),
            environment: ENV_SANDBOX.into(),
            ..Default::default()
        };

        c.send(&target, &alert).await.unwrap();
        // Within 45m the JWT is reused...
        *clock.lock().unwrap() += chrono::Duration::minutes(10);
        c.send(&target, &alert).await.unwrap();
        // ...and refreshed after.
        *clock.lock().unwrap() += chrono::Duration::minutes(36);
        c.send(&target, &alert).await.unwrap();

        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 3);
        let last = &seen[2];
        assert_eq!(last.path, format!("/3/device/{token}"));
        assert!(last.headers["authorization"].starts_with("bearer "));
        assert_eq!(last.headers["apns-topic"], DEFAULT_BUNDLE_ID);
        assert_eq!(last.headers["apns-push-type"], "alert");
        assert_eq!(last.headers["apns-priority"], "10");
        assert_eq!(last.headers["content-type"], "application/json");
        assert_eq!(last.headers["apns-collapse-id"], alert.collapse_id);
        assert!(!last.headers.contains_key("apns-expiration"));
        let body: Value = serde_json::from_str(&last.body).unwrap();
        assert_eq!(body["aps"]["category"], CATEGORY_APPROVAL);
        assert_eq!(body["aps"]["interruption-level"], "time-sensitive");
        assert_eq!(body["vesper"]["item_id"], alert.target.item_id.as_str());
        let auths: Vec<&str> = seen
            .iter()
            .map(|c| c.headers["authorization"].as_str())
            .collect();
        assert!(
            auths[0] == auths[1] && auths[1] != auths[2],
            "JWT caching: {auths:?}"
        );
    }

    #[tokio::test]
    async fn production_host_and_empty_collapse_id() {
        let (key, _) = generate_test_p8();
        let (url, seen) = serve(200, "").await;
        let mut c = client(&url, key);
        c.sandbox_url = "http://127.0.0.1:1".into(); // must not be used for production targets
        let target = DeviceTarget {
            token: "cd".repeat(32),
            environment: "production".into(),
            ..Default::default()
        };
        c.send(
            &target,
            &Alert {
                title: "Hi".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let seen = seen.lock().unwrap().clone();
        assert!(!seen[0].headers.contains_key("apns-collapse-id"));
    }

    #[tokio::test]
    async fn maps_unregistered_and_bad_device_token() {
        for (status, body) in [
            (410, r#"{"reason":"Unregistered"}"#),
            (400, r#"{"reason":"BadDeviceToken"}"#),
        ] {
            let (key, _) = generate_test_p8();
            let (url, _) = serve(status, body).await;
            let c = client(&url, key);
            let target = DeviceTarget {
                token: "cd".repeat(32),
                environment: "production".into(),
                ..Default::default()
            };
            let err = c
                .send(
                    &target,
                    &Alert {
                        title: "Hi".into(),
                        ..Default::default()
                    },
                )
                .await
                .unwrap_err();
            assert!(err.is_unregistered(), "{status}: {err}");
        }
    }

    #[tokio::test]
    async fn other_errors_carry_reason_or_body() {
        let (key, _) = generate_test_p8();
        let (url, _) = serve(403, r#"{"reason":"InvalidProviderToken"}"#).await;
        let c = client(&url, key.clone());
        let target = DeviceTarget {
            token: "cd".repeat(32),
            ..Default::default()
        };
        let err = c.send(&target, &Alert::default()).await.unwrap_err();
        assert_eq!(err.to_string(), "push: APNs HTTP 403: InvalidProviderToken");

        let (url, _) = serve(500, " oops \n").await;
        let c = client(&url, key);
        let err = c.send(&target, &Alert::default()).await.unwrap_err();
        assert_eq!(err.to_string(), "push: APNs HTTP 500: oops");

        let bad = DeviceTarget {
            token: "xyz".into(),
            ..Default::default()
        };
        assert!(matches!(
            c.send(&bad, &Alert::default()).await,
            Err(PushError::TokenLength)
        ));
    }

    #[tokio::test]
    async fn send_live_activity_start_update_end() {
        let (key, _) = generate_test_p8();
        let (url, seen) = serve(200, "").await;
        let clock = DateTime::from_timestamp(1_760_000_000, 0).unwrap();
        let mut c = client(&url, key);
        c.set_clock(move || clock);
        // ActivityKit tokens are commonly 160 bytes (320 hex chars).
        let long_token = "af".repeat(160);
        let target = DeviceTarget {
            token: long_token.clone(),
            environment: ENV_SANDBOX.into(),
            ..Default::default()
        };

        let state = |label: &str| LiveActivityContentState {
            state: "running".into(),
            status_label: label.into(),
            ..Default::default()
        };
        c.send_live_activity(
            &target,
            &LiveActivityPush {
                event: LIVE_ACTIVITY_EVENT_START.into(),
                timestamp: Some(clock),
                attributes: Some(LiveActivityAttributes {
                    run_id: "r".into(),
                    ..Default::default()
                }),
                content_state: state("Working"),
                alert_title: "Judy started working".into(),
                alert_body: "Fix auth race".into(),
                priority: 10,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        c.send_live_activity(
            &target,
            &LiveActivityPush {
                event: LIVE_ACTIVITY_EVENT_UPDATE.into(),
                content_state: state("Working"),
                priority: 5,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let dismiss = clock + chrono::Duration::minutes(5);
        c.send_live_activity(
            &target,
            &LiveActivityPush {
                event: LIVE_ACTIVITY_EVENT_END.into(),
                timestamp: Some(clock + chrono::Duration::seconds(30)),
                dismissal_date: Some(dismiss),
                content_state: state("Completed"),
                priority: 10,
                ..Default::default()
            },
        )
        .await
        .unwrap();

        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 3);
        for r in &seen {
            assert_eq!(r.path, format!("/3/device/{long_token}"));
            assert_eq!(
                r.headers["apns-topic"],
                format!("{DEFAULT_BUNDLE_ID}.push-type.liveactivity")
            );
            assert_eq!(r.headers["apns-push-type"], "liveactivity");
            assert!(!r.headers.contains_key("apns-collapse-id"));
        }
        let aps = |i: usize| serde_json::from_str::<Value>(&seen[i].body).unwrap()["aps"].clone();
        let start = aps(0);
        assert_eq!(start["event"], "start");
        assert_eq!(start["attributes-type"], LIVE_ACTIVITY_ATTRIBUTES_TYPE);
        assert!(start["attributes"].is_object() && start["alert"].is_object());
        assert_eq!(seen[0].headers["apns-priority"], "10");
        let update = aps(1);
        assert_eq!(update["event"], "update");
        assert_eq!(update["timestamp"], 1_760_000_000);
        assert!(update.get("attributes").is_none());
        assert_eq!(seen[1].headers["apns-priority"], "5");
        let end = aps(2);
        assert_eq!(end["event"], "end");
        assert_eq!(end["dismissal-date"], dismiss.timestamp());
    }

    #[tokio::test]
    async fn send_live_activity_unregistered() {
        let (key, _) = generate_test_p8();
        let (url, _) = serve(410, r#"{"reason":"Unregistered"}"#).await;
        let c = client(&url, key);
        let err = c
            .send_live_activity(
                &DeviceTarget {
                    token: "be".repeat(160),
                    environment: "production".into(),
                    ..Default::default()
                },
                &LiveActivityPush {
                    event: LIVE_ACTIVITY_EVENT_UPDATE.into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert!(err.is_unregistered());
    }

    #[test]
    fn clip_ascii_trims_and_clips() {
        assert_eq!(clip_ascii("  abc  ", 2), "ab");
        assert_eq!(clip_ascii(&"x".repeat(70), 64).len(), 64);
    }
}
