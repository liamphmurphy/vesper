//! OAuth 2.0 discovery, PKCE, dynamic client registration, and token exchange for MCP connectors.
//! Ported from `server/internal/connectors/oauth.go`.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{Duration, Utc};
use rand::RngCore as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use url::Url;
use vesper_core::error::AppError;
use vesper_db::models::Connector;

use super::AUTH_OAUTH;
use super::connectors::{Credential, HttpRequest, Service, validate_url};
use super::presets::normalize_scopes;

/// Where sign-in providers send the browser back.
pub const CALLBACK_PATH: &str = "/api/v1/connector-oauth/callback";

/// Public registration details stored in `connectors.oauth`, plus the PKCE
/// verifier for the few minutes a sign-in is in progress.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct OAuthState {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub token_endpoint: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub client_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub client_secret: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub custom_client: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub has_client_secret: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub verifier: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub redirect: String,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// Public OAuth configuration summary for a connector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthConfigInfo {
    pub client_id: String,
    pub has_secret: bool,
    pub scopes: Vec<String>,
}

/// Returns any pre-registered OAuth client ID, whether a client secret is
/// stored encrypted, and the configured OAuth scopes for a connector.
pub fn oauth_config(c: &Connector) -> OAuthConfigInfo {
    let st: OAuthState = serde_json::from_value(c.oauth.clone()).unwrap_or_default();
    if st.custom_client {
        OAuthConfigInfo {
            client_id: st.client_id,
            has_secret: st.has_client_secret,
            scopes: st.scopes,
        }
    } else {
        OAuthConfigInfo {
            client_id: String::new(),
            has_secret: false,
            scopes: st.scopes,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct AuthServer {
    #[serde(default)]
    #[allow(dead_code)]
    pub issuer: String,
    #[serde(default)]
    pub authorization_endpoint: String,
    #[serde(default)]
    pub token_endpoint: String,
    #[serde(default)]
    pub registration_endpoint: String,
    #[serde(skip)]
    pub scopes_supported: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct ProtectedResourceMeta {
    #[serde(default)]
    authorization_servers: Vec<String>,
    #[serde(default)]
    scopes_supported: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct RegistrationResponse {
    #[serde(default)]
    client_id: String,
    #[serde(default)]
    client_secret: String,
}

#[derive(Debug, Deserialize)]
struct TokenResponse {
    #[serde(default)]
    access_token: String,
    #[serde(default)]
    refresh_token: String,
    #[serde(default)]
    expires_in: i64,
}

/// Path-aware `.well-known` candidate URLs in MCP spec order.
pub(crate) fn well_known(base: &Url, suffix: &str) -> Vec<String> {
    let origin = match base.port() {
        Some(port) => format!(
            "{}://{}:{}",
            base.scheme(),
            base.host_str().unwrap_or(""),
            port
        ),
        None => format!("{}://{}", base.scheme(), base.host_str().unwrap_or("")),
    };
    let path = base.path().trim_end_matches('/');
    if path.is_empty() {
        vec![format!("{origin}/.well-known/{suffix}")]
    } else {
        vec![
            format!("{origin}/.well-known/{suffix}{path}"),
            format!("{origin}/.well-known/{suffix}"),
        ]
    }
}

fn random_string() -> String {
    let mut buf = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut buf);
    URL_SAFE_NO_PAD.encode(buf)
}

impl Service {
    async fn get_json<T: for<'de> Deserialize<'de>>(&self, link: &str) -> Result<T, AppError> {
        let req = HttpRequest {
            method: "GET".to_string(),
            url: link.to_string(),
            headers: vec![("Accept".to_string(), "application/json".to_string())],
            body: Vec::new(),
        };
        let resp = self.send_http(req).await?;
        if resp.status != 200 {
            return Err(AppError::internal(format!("status {}", resp.status)));
        }
        let limited = &resp.body[..resp.body.len().min(1 << 20)];
        serde_json::from_slice(limited).map_err(AppError::internal)
    }

    /// Discovers the authorization server for an MCP server URL.
    pub(crate) async fn discover(&self, server: &str) -> Result<AuthServer, AppError> {
        let u = Url::parse(server).map_err(AppError::internal)?;
        let mut issuer = match u.port() {
            Some(port) => format!("{}://{}:{}", u.scheme(), u.host_str().unwrap_or(""), port),
            None => format!("{}://{}", u.scheme(), u.host_str().unwrap_or("")),
        };
        let mut protected_scopes = Vec::new();

        for link in well_known(&u, "oauth-protected-resource") {
            if let Ok(meta) = self.get_json::<ProtectedResourceMeta>(&link).await
                && let Some(first) = meta.authorization_servers.first()
            {
                issuer = first.clone();
                protected_scopes = normalize_scopes(&meta.scopes_supported);
                break;
            }
        }

        let iu = Url::parse(&issuer)
            .map_err(|_| AppError::internal("the server named an invalid sign-in provider"))?;
        if iu.host_str().unwrap_or("").is_empty() {
            return Err(AppError::internal(
                "the server named an invalid sign-in provider",
            ));
        }

        let mut candidates = well_known(&iu, "oauth-authorization-server");
        candidates.extend(well_known(&iu, "openid-configuration"));

        for link in candidates {
            if let Ok(mut candidate) = self.get_json::<AuthServer>(&link).await
                && !candidate.authorization_endpoint.is_empty()
                && !candidate.token_endpoint.is_empty()
            {
                for endpoint in [&candidate.authorization_endpoint, &candidate.token_endpoint] {
                    if validate_url(endpoint).is_err() {
                        return Err(AppError::internal(
                            "the sign-in provider uses an insecure address",
                        ));
                    }
                }
                candidate.scopes_supported = protected_scopes;
                return Ok(candidate);
            }
        }

        Err(AppError::internal(
            "this server doesn't advertise OAuth sign-in; use an API token instead",
        ))
    }

    /// Starts an OAuth sign-in with PKCE, using a pre-registered client when
    /// present or dynamic registration (RFC 7591) otherwise, and returns the
    /// authorization URL.
    pub async fn begin_oauth(&self, c: &Connector) -> Result<String, AppError> {
        if c.auth_kind != AUTH_OAUTH {
            return Err(AppError::conflict("this connector doesn't use OAuth"));
        }
        let prev: OAuthState = serde_json::from_value(c.oauth.clone()).unwrap_or_default();
        let as_meta = self.discover(&c.url).await?;
        let redirect = format!("{}{}", self.public_url.trim_end_matches('/'), CALLBACK_PATH);

        let custom_client = prev.custom_client && !prev.client_id.is_empty();
        let (client_id, dcr_secret) = if custom_client {
            (prev.client_id.clone(), String::new())
        } else {
            if as_meta.registration_endpoint.is_empty() {
                return Err(AppError::internal(
                    "this server's sign-in needs an OAuth client ID; enter one in Sign-in or use an API token",
                ));
            }
            let payload = serde_json::json!({
                "client_name": "Vesper",
                "redirect_uris": [&redirect],
                "grant_types": ["authorization_code", "refresh_token"],
                "response_types": ["code"],
                "token_endpoint_auth_method": "none",
            });
            let body = serde_json::to_vec(&payload).map_err(AppError::internal)?;
            let req = HttpRequest {
                method: "POST".to_string(),
                url: as_meta.registration_endpoint.clone(),
                headers: vec![("Content-Type".to_string(), "application/json".to_string())],
                body,
            };
            let resp = self.send_http(req).await.map_err(|_| {
                AppError::internal("couldn't register with the server's sign-in provider")
            })?;
            let limited = &resp.body[..resp.body.len().min(1 << 20)];
            let reg: RegistrationResponse = if resp.status >= 300 {
                return Err(AppError::internal(
                    "the server's sign-in provider refused to register Vesper; use an API token instead",
                ));
            } else {
                serde_json::from_slice(limited).map_err(|_| {
                    AppError::internal(
                        "the server's sign-in provider refused to register Vesper; use an API token instead",
                    )
                })?
            };
            if reg.client_id.is_empty() {
                return Err(AppError::internal(
                    "the server's sign-in provider refused to register Vesper; use an API token instead",
                ));
            }
            (reg.client_id, reg.client_secret)
        };

        let verifier = random_string();
        let state = random_string();
        let stored = serde_json::to_value(OAuthState {
            token_endpoint: as_meta.token_endpoint.clone(),
            client_id: client_id.clone(),
            client_secret: dcr_secret,
            scopes: prev.scopes.clone(),
            custom_client,
            has_client_secret: prev.has_client_secret,
            verifier: verifier.clone(),
            redirect: redirect.clone(),
        })
        .map_err(AppError::internal)?;

        self.set_connector_oauth(c.id, &stored, Some(&state))
            .await?;

        let sum = Sha256::digest(verifier.as_bytes());
        let challenge = URL_SAFE_NO_PAD.encode(sum);

        let mut params: Vec<(&str, String)> = vec![
            ("response_type", "code".to_string()),
            ("client_id", client_id),
            ("redirect_uri", redirect),
            ("state", state),
            ("resource", c.url.clone()),
            ("code_challenge", challenge),
            ("code_challenge_method", "S256".to_string()),
        ];

        let scopes = if !prev.scopes.is_empty() {
            prev.scopes
        } else {
            as_meta.scopes_supported
        };
        if !scopes.is_empty() {
            params.push(("scope", scopes.join(" ")));
        }
        if custom_client
            || as_meta
                .authorization_endpoint
                .contains("accounts.google.com")
        {
            params.push(("access_type", "offline".to_string()));
            params.push(("prompt", "consent".to_string()));
        }

        let mut serializer = url::form_urlencoded::Serializer::new(String::new());
        for (k, v) in params {
            serializer.append_pair(k, &v);
        }
        let encoded = serializer.finish();
        let sep = if as_meta.authorization_endpoint.contains('?') {
            "&"
        } else {
            "?"
        };
        Ok(format!("{}{sep}{encoded}", as_meta.authorization_endpoint))
    }

    async fn token_request(
        &self,
        st: &OAuthState,
        mut form: Vec<(String, String)>,
    ) -> Result<Credential, AppError> {
        form.push(("client_id".to_string(), st.client_id.clone()));
        if !st.client_secret.is_empty() {
            form.push(("client_secret".to_string(), st.client_secret.clone()));
        }
        let body = {
            let mut serializer = url::form_urlencoded::Serializer::new(String::new());
            for (k, v) in form {
                serializer.append_pair(&k, &v);
            }
            serializer.finish().into_bytes()
        };
        let req = HttpRequest {
            method: "POST".to_string(),
            url: st.token_endpoint.clone(),
            headers: vec![
                (
                    "Content-Type".to_string(),
                    "application/x-www-form-urlencoded".to_string(),
                ),
                ("Accept".to_string(), "application/json".to_string()),
            ],
            body,
        };
        let resp = self.send_http(req).await?;
        let limited = &resp.body[..resp.body.len().min(1 << 20)];
        if resp.status >= 300 {
            return Err(AppError::internal(
                "the sign-in provider didn't issue a token",
            ));
        }
        let parsed: TokenResponse = serde_json::from_slice(limited)
            .map_err(|_| AppError::internal("the sign-in provider didn't issue a token"))?;
        if parsed.access_token.is_empty() {
            return Err(AppError::internal(
                "the sign-in provider didn't issue a token",
            ));
        }
        let expires_at = if parsed.expires_in > 0 {
            Some(Utc::now() + Duration::seconds(parsed.expires_in))
        } else {
            None
        };
        Ok(Credential {
            access_token: parsed.access_token,
            refresh_token: parsed.refresh_token,
            expires_at,
            client_secret: String::new(),
        })
    }

    /// Completes a sign-in from the provider's redirect.
    pub async fn finish_oauth(&self, state: &str, code: &str) -> Result<Connector, AppError> {
        let c = self.connector_by_oauth_state(state).await?.ok_or_else(|| {
            AppError::internal("this sign-in link has expired; start again from Connectors")
        })?;

        let mut st: OAuthState =
            serde_json::from_value(c.oauth.clone()).map_err(AppError::internal)?;
        let prev_cred = self.unseal(&c)?;

        let mut req_state = st.clone();
        if req_state.client_secret.is_empty() && !prev_cred.client_secret.is_empty() {
            req_state.client_secret = prev_cred.client_secret.clone();
        }

        let mut cred = self
            .token_request(
                &req_state,
                vec![
                    ("grant_type".to_string(), "authorization_code".to_string()),
                    ("code".to_string(), code.to_string()),
                    ("redirect_uri".to_string(), st.redirect.clone()),
                    ("code_verifier".to_string(), st.verifier.clone()),
                    ("resource".to_string(), c.url.clone()),
                ],
            )
            .await?;

        cred.client_secret = prev_cred.client_secret;
        if cred.refresh_token.is_empty() && !prev_cred.refresh_token.is_empty() {
            cred.refresh_token = prev_cred.refresh_token;
        }
        self.seal(&c, &cred).await?;

        st.verifier.clear();
        st.redirect.clear();
        let stored = serde_json::to_value(&st).map_err(AppError::internal)?;
        self.set_connector_oauth(c.id, &stored, None).await?;

        let c = self.get_connector(c.id, c.workspace_id, c.user_id).await?;
        self.refresh(c).await
    }

    pub(crate) async fn refresh_oauth(
        &self,
        c: &Connector,
        cred: &Credential,
    ) -> Result<Credential, AppError> {
        if cred.refresh_token.is_empty() {
            return Err(AppError::internal("the sign-in expired"));
        }
        let mut st: OAuthState =
            serde_json::from_value(c.oauth.clone()).map_err(AppError::internal)?;
        if st.client_secret.is_empty() && !cred.client_secret.is_empty() {
            st.client_secret = cred.client_secret.clone();
        }
        let mut next = self
            .token_request(
                &st,
                vec![
                    ("grant_type".to_string(), "refresh_token".to_string()),
                    ("refresh_token".to_string(), cred.refresh_token.clone()),
                    ("resource".to_string(), c.url.clone()),
                ],
            )
            .await?;
        next.client_secret = cred.client_secret.clone();
        if next.refresh_token.is_empty() {
            next.refresh_token = cred.refresh_token.clone();
        }
        self.seal(c, &next).await?;
        Ok(next)
    }
}
