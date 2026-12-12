//! MCP connectors service, validation, credential sealing, and Streamable HTTP MCP client.
//! Ported from `server/internal/connectors/connectors.go`.

use std::collections::HashMap;
use std::future::Future;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use chrono::{DateTime, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use url::Url;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::secrets::SecretBox;
use vesper_db::models::{Connector, ConnectorProposal};
use vesper_harness::agentdef::{LEGACY_RESERVED_MCP_NAME, RESERVED_MCP_NAME};

use super::oauth::OAuthState;
use super::presets::{normalize_scopes, preset_for_url};

pub const AUTH_OAUTH: &str = "oauth";
pub const AUTH_TOKEN: &str = "token";
pub const AUTH_NONE: &str = "none";

pub const POLICY_ALLOW: &str = "allow";
pub const POLICY_ASK: &str = "ask";
pub const POLICY_OFF: &str = "off";

pub const STATUS_CONNECTED: &str = "connected";
pub const STATUS_NEEDS_LOGIN: &str = "needs_sign_in";
pub const STATUS_OFFLINE: &str = "offline";

const PROBE_TIMEOUT: Duration = Duration::from_secs(20);
const CALL_TIMEOUT: Duration = Duration::from_secs(5 * 60);

#[allow(clippy::expect_used)]
static NON_SLUG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[^a-z0-9]+").expect("static regex"));

/// One entry of `connectors.tools`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tool {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_schema: Option<serde_json::Value>,
    #[serde(default)]
    pub write: bool,
    #[serde(default)]
    pub policy: String,
}

/// Decodes a connector's stored tool list.
pub fn tools(c: &Connector) -> Vec<Tool> {
    serde_json::from_value(c.tools.clone()).unwrap_or_default()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct Credential {
    #[serde(default)]
    pub access_token: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub refresh_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub client_secret: String,
}

/// Minimal HTTP request passed through [`HttpTransport`].
#[derive(Debug, Clone)]
pub struct HttpRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// Minimal HTTP response returned by [`HttpTransport`].
#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        let lower = name.to_ascii_lowercase();
        self.headers.get(&lower).map(String::as_str)
    }
}

/// Pluggable HTTP transport for connectors (default: `reqwest` with no redirects).
pub trait HttpTransport: Send + Sync {
    fn send(
        &self,
        req: HttpRequest,
    ) -> Pin<Box<dyn Future<Output = Result<HttpResponse, String>> + Send + '_>>;
}

/// Default [`HttpTransport`] backed by `reqwest::Client` with redirects disabled
/// so bearer tokens never leak to a redirected host.
pub struct ReqwestTransport {
    client: reqwest::Client,
}

impl ReqwestTransport {
    pub fn new(timeout: Duration) -> Result<Self, AppError> {
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(AppError::internal)?;
        Ok(Self { client })
    }
}

impl HttpTransport for ReqwestTransport {
    fn send(
        &self,
        req: HttpRequest,
    ) -> Pin<Box<dyn Future<Output = Result<HttpResponse, String>> + Send + '_>> {
        let client = self.client.clone();
        Box::pin(async move {
            let method = reqwest::Method::from_bytes(req.method.as_bytes())
                .map_err(|e| format!("invalid method: {e}"))?;
            let mut builder = client.request(method, &req.url);
            for (k, v) in req.headers {
                builder = builder.header(k, v);
            }
            if !req.body.is_empty() {
                builder = builder.body(req.body);
            }
            let resp = builder.send().await.map_err(|e| e.to_string())?;
            let status = resp.status().as_u16();
            let mut headers = HashMap::new();
            for (k, v) in resp.headers() {
                if let Ok(vs) = v.to_str() {
                    headers.insert(k.as_str().to_ascii_lowercase(), vs.to_string());
                }
            }
            let body = resp.bytes().await.map_err(|e| e.to_string())?.to_vec();
            Ok(HttpResponse {
                status,
                headers,
                body,
            })
        })
    }
}

/// Result of probing an MCP server before saving a connector.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Probe {
    pub reachable: bool,
    pub needs_auth: bool,
    pub tools: usize,
    pub error: String,
}

/// Input to [`Service::create`].
#[derive(Debug, Clone, Default)]
pub struct CreateInput {
    pub name: String,
    pub url: String,
    pub auth: String,
    pub token: String,
    pub proposal_id: Option<Uuid>,
    pub client_id: String,
    pub client_secret: String,
    pub scopes: Vec<String>,
}

/// Result of an MCP `tools/call` invocation.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CallToolResult {
    #[serde(default)]
    pub content: Vec<serde_json::Value>,
    #[serde(default, rename = "isError")]
    pub is_error: bool,
    #[serde(
        default,
        rename = "structuredContent",
        skip_serializing_if = "Option::is_none"
    )]
    pub structured_content: Option<serde_json::Value>,
}

/// MCP connectors service.
pub struct Service {
    pub pool: PgPool,
    pub secret_box: Option<Arc<SecretBox>>,
    pub public_url: String,
    transport: Arc<dyn HttpTransport>,
}

impl Service {
    pub fn new(
        pool: PgPool,
        secret_box: Option<Arc<SecretBox>>,
        public_url: impl Into<String>,
    ) -> Result<Self, AppError> {
        let transport = Arc::new(ReqwestTransport::new(Duration::from_secs(20))?);
        Ok(Self {
            pool,
            secret_box,
            public_url: public_url.into(),
            transport,
        })
    }

    pub fn with_transport(
        pool: PgPool,
        secret_box: Option<Arc<SecretBox>>,
        public_url: impl Into<String>,
        transport: Arc<dyn HttpTransport>,
    ) -> Self {
        Self {
            pool,
            secret_box,
            public_url: public_url.into(),
            transport,
        }
    }

    pub(crate) async fn send_http(&self, req: HttpRequest) -> Result<HttpResponse, AppError> {
        self.transport.send(req).await.map_err(AppError::internal)
    }

    /// Probes an MCP server URL and returns reachability, auth requirement, and tool count.
    pub async fn probe(&self, raw: &str, token: &str) -> Result<Probe, AppError> {
        let server = validate_url(raw)?;
        let res = tokio::time::timeout(PROBE_TIMEOUT, async {
            let mut sess = match self.mcp_open(&server, token).await {
                Ok(s) => s,
                Err(McpOpenError::AuthRejected) => {
                    return Probe {
                        reachable: true,
                        needs_auth: true,
                        tools: 0,
                        error: String::new(),
                    };
                }
                Err(McpOpenError::Other(_)) => {
                    return Probe {
                        reachable: false,
                        needs_auth: false,
                        tools: 0,
                        error: "Couldn't reach an MCP server at that URL.".to_string(),
                    };
                }
            };
            match self.mcp_list_tools(&mut sess).await {
                Ok(list) => Probe {
                    reachable: true,
                    needs_auth: false,
                    tools: list.len(),
                    error: String::new(),
                },
                Err(e) => Probe {
                    reachable: true,
                    needs_auth: matches!(e, McpOpenError::AuthRejected),
                    tools: 0,
                    error: "The server didn't list its tools.".to_string(),
                },
            }
        })
        .await;

        Ok(res.unwrap_or_else(|_| Probe {
            reachable: false,
            needs_auth: false,
            tools: 0,
            error: "Couldn't reach an MCP server at that URL.".to_string(),
        }))
    }

    pub(crate) async fn seal(&self, c: &Connector, cred: &Credential) -> Result<(), AppError> {
        let Some(sbox) = self.secret_box.as_deref() else {
            return Err(AppError::conflict(
                "set SECRETS_KEY on the server to store connector sign-ins",
            ));
        };
        let raw = serde_json::to_vec(cred).map_err(AppError::internal)?;
        let sealed = sbox
            .seal(c.workspace_id, &format!("connector:{}", c.id), &raw)
            .map_err(AppError::internal)?;
        sqlx::query(
            "UPDATE connectors SET cred_nonce = $2, cred_ciphertext = $3, updated_at = now() WHERE id = $1",
        )
        .bind(c.id)
        .bind(&sealed.nonce)
        .bind(&sealed.ciphertext)
        .execute(&self.pool)
        .await
        .map_err(AppError::internal)?;
        Ok(())
    }

    pub(crate) fn unseal(&self, c: &Connector) -> Result<Credential, AppError> {
        let Some(ct) = c.cred_ciphertext.as_deref() else {
            return Ok(Credential::default());
        };
        let Some(sbox) = self.secret_box.as_deref() else {
            return Err(AppError::conflict(
                "set SECRETS_KEY on the server to use connector sign-ins",
            ));
        };
        let nonce = c.cred_nonce.as_deref().unwrap_or(&[]);
        let raw = sbox
            .open(c.workspace_id, &format!("connector:{}", c.id), nonce, ct)
            .map_err(AppError::internal)?;
        serde_json::from_slice(&raw).map_err(AppError::internal)
    }

    /// Creates a connector and, unless it waits for OAuth, checks it.
    /// Returns `(connector, optional_auth_url)`.
    pub async fn create(
        &self,
        ws: Uuid,
        user: Uuid,
        input: CreateInput,
    ) -> Result<(Connector, String), AppError> {
        let name = input.name.trim().to_string();
        if name.is_empty() || name.chars().count() > 60 {
            return Err(AppError::invalid("name", "must be 1–60 characters"));
        }
        let server = validate_url(&input.url)?;
        if !matches!(input.auth.as_str(), AUTH_OAUTH | AUTH_TOKEN | AUTH_NONE) {
            return Err(AppError::invalid(
                "auth_kind",
                "must be oauth, token or none",
            ));
        }
        if input.auth == AUTH_TOKEN && input.token.trim().is_empty() {
            return Err(AppError::invalid("token", "enter the API token"));
        }
        if input.auth != AUTH_NONE && self.secret_box.is_none() {
            return Err(AppError::conflict(
                "set SECRETS_KEY on the server to store connector sign-ins",
            ));
        }

        let mut client_id = String::new();
        let mut client_secret = String::new();
        let mut scopes = Vec::new();
        if input.auth == AUTH_OAUTH {
            client_id = input.client_id.trim().to_string();
            client_secret = input.client_secret.trim().to_string();
            if client_id.is_empty() && !client_secret.is_empty() {
                return Err(AppError::invalid(
                    "oauth_client_id",
                    "enter the OAuth client ID",
                ));
            }
            scopes = normalize_scopes(&input.scopes);
            if scopes.is_empty()
                && let Some(p) = preset_for_url(&server)
                && !p.default_scopes.is_empty()
            {
                scopes = p.default_scopes;
            }
        }

        let slug = slug(&name)?;
        if self.get_connector_by_slug(&slug, ws, user).await?.is_some() {
            return Err(AppError::invalid(
                "name",
                "you already have a connector with this name",
            ));
        }

        let mut proposal: Option<ConnectorProposal> = None;
        if let Some(pid) = input.proposal_id {
            let p = self.get_connector_proposal(pid, ws, user).await?;
            match p {
                Some(p) if p.state == "pending" => proposal = Some(p),
                _ => {
                    return Err(AppError::invalid(
                        "proposal_id",
                        "that proposal is no longer open",
                    ));
                }
            }
        }

        let mut out: Connector = sqlx::query_as(
            "INSERT INTO connectors (workspace_id, user_id, name, slug, url, auth_kind)
             VALUES ($1, $2, $3, $4, $5, $6)
             RETURNING *",
        )
        .bind(ws)
        .bind(user)
        .bind(&name)
        .bind(&slug)
        .bind(&server)
        .bind(&input.auth)
        .fetch_one(&self.pool)
        .await
        .map_err(AppError::internal)?;

        if let Some(p) = proposal {
            sqlx::query(
                "UPDATE connector_proposals SET state = 'approved', connector_id = $2, decided_at = now()
                 WHERE id = $1 AND state = 'pending'",
            )
            .bind(p.id)
            .bind(out.id)
            .execute(&self.pool)
            .await
            .map_err(AppError::internal)?;
            if let Some(persona_id) = p.proposed_by {
                sqlx::query(
                    "INSERT INTO connector_personas (connector_id, persona_id) VALUES ($1, $2) ON CONFLICT DO NOTHING",
                )
                .bind(out.id)
                .bind(persona_id)
                .execute(&self.pool)
                .await
                .map_err(AppError::internal)?;
            }
        }

        match input.auth.as_str() {
            AUTH_OAUTH => {
                if !client_id.is_empty() || !scopes.is_empty() || !client_secret.is_empty() {
                    let stored = serde_json::to_value(OAuthState {
                        client_id: client_id.clone(),
                        scopes,
                        custom_client: !client_id.is_empty(),
                        has_client_secret: !client_secret.is_empty(),
                        ..OAuthState::default()
                    })
                    .map_err(AppError::internal)?;
                    self.set_connector_oauth(out.id, &stored, None).await?;
                    if !client_secret.is_empty() {
                        self.seal(
                            &out,
                            &Credential {
                                client_secret,
                                ..Credential::default()
                            },
                        )
                        .await?;
                    }
                    out = self.get_connector(out.id, ws, user).await?;
                }
                match self.begin_oauth(&out).await {
                    Ok(link) => {
                        out = self.get_connector(out.id, ws, user).await?;
                        return Ok((out, link));
                    }
                    Err(err) => {
                        let existing_tools = tools(&out);
                        if let Ok(updated) = self
                            .set_health(&out, STATUS_NEEDS_LOGIN, &err.to_string(), &existing_tools)
                            .await
                        {
                            out = updated;
                        }
                        return Ok((out, String::new()));
                    }
                }
            }
            AUTH_TOKEN => {
                self.seal(
                    &out,
                    &Credential {
                        access_token: input.token.trim().to_string(),
                        ..Credential::default()
                    },
                )
                .await?;
                out = self.get_connector(out.id, ws, user).await?;
            }
            _ => {}
        }

        let refreshed = self.refresh(out).await?;
        Ok((refreshed, String::new()))
    }

    /// Updates a connector's pre-registered OAuth client and requested scopes.
    pub async fn set_oauth_config(
        &self,
        c: &Connector,
        client_id: Option<&str>,
        client_secret: Option<&str>,
        scopes: Option<&[String]>,
    ) -> Result<Connector, AppError> {
        if c.auth_kind != AUTH_OAUTH {
            return Err(AppError::conflict("this connector doesn't use OAuth"));
        }
        let mut st: OAuthState = serde_json::from_value(c.oauth.clone()).unwrap_or_default();
        let mut cred = self.unseal(c)?;
        let prev_secret = cred.client_secret.clone();

        if let Some(cid) = client_id {
            let id = cid.trim().to_string();
            st.client_id = id.clone();
            st.custom_client = !id.is_empty();
            if id.is_empty() {
                cred.client_secret.clear();
                st.has_client_secret = false;
            }
        }
        if let Some(csec) = client_secret {
            let sec = csec.trim().to_string();
            cred.client_secret = sec.clone();
            st.has_client_secret = !sec.is_empty();
        }
        if (st.custom_client && st.client_id.is_empty())
            || (!st.custom_client && st.has_client_secret)
        {
            return Err(AppError::invalid(
                "oauth_client_id",
                "enter the OAuth client ID",
            ));
        }
        if let Some(sc) = scopes {
            st.scopes = normalize_scopes(sc);
        }

        let need_seal = client_secret
            .is_some_and(|s| !s.trim().is_empty() || !prev_secret.is_empty())
            || (client_id.is_some_and(|s| s.trim().is_empty()) && !prev_secret.is_empty());
        if need_seal {
            self.seal(c, &cred).await?;
        }
        let raw = serde_json::to_value(&st).map_err(AppError::internal)?;
        self.set_connector_oauth(c.id, &raw, c.oauth_state.as_deref())
            .await?;
        self.get_connector(c.id, c.workspace_id, c.user_id).await
    }

    /// Replaces an API token and rechecks the connector.
    pub async fn set_token(&self, c: &Connector, token: &str) -> Result<Connector, AppError> {
        if c.auth_kind != AUTH_TOKEN {
            return Err(AppError::conflict(
                "this connector doesn't use an API token",
            ));
        }
        let token = token.trim();
        if token.is_empty() {
            return Err(AppError::invalid("token", "enter the API token"));
        }
        self.seal(
            c,
            &Credential {
                access_token: token.to_string(),
                ..Credential::default()
            },
        )
        .await?;
        let updated = self.get_connector(c.id, c.workspace_id, c.user_id).await?;
        self.refresh(updated).await
    }

    pub(crate) async fn set_health(
        &self,
        c: &Connector,
        status: &str,
        msg: &str,
        tool_list: &[Tool],
    ) -> Result<Connector, AppError> {
        let raw = serde_json::to_value(tool_list).map_err(AppError::internal)?;
        sqlx::query_as::<_, Connector>(
            "UPDATE connectors
             SET status = $2, last_error = $3, tools = $4, last_checked_at = now(),
                 revision = revision + 1, updated_at = now()
             WHERE id = $1
             RETURNING *",
        )
        .bind(c.id)
        .bind(status)
        .bind(msg)
        .bind(raw)
        .fetch_one(&self.pool)
        .await
        .map_err(AppError::internal)
    }

    /// Reconnects, updates the tool list, and records the connector's health.
    /// Existing tools preserve their policy; new tools start on their safe default.
    pub async fn refresh(&self, c: Connector) -> Result<Connector, AppError> {
        let known = tools(&c);
        let token = match self.token(&c).await {
            Ok(t) => t,
            Err(_) => {
                return self
                    .set_health(
                        &c,
                        STATUS_NEEDS_LOGIN,
                        "Sign in again to keep using this connector.",
                        &known,
                    )
                    .await;
            }
        };

        let result = tokio::time::timeout(PROBE_TIMEOUT, async {
            let mut sess = self.mcp_open(&c.url, &token).await?;
            self.mcp_list_tools(&mut sess).await
        })
        .await;

        match result {
            Ok(Ok(mut listed)) => {
                for tool in &mut listed {
                    if let Some(prev) = known.iter().find(|k| k.name == tool.name) {
                        tool.policy = prev.policy.clone();
                    }
                }
                self.set_health(&c, STATUS_CONNECTED, "", &listed).await
            }
            Ok(Err(McpOpenError::AuthRejected)) => {
                self.set_health(
                    &c,
                    STATUS_NEEDS_LOGIN,
                    "The server rejected the sign-in.",
                    &known,
                )
                .await
            }
            Ok(Err(McpOpenError::Other(_))) | Err(_) => {
                self.set_health(&c, STATUS_OFFLINE, "Couldn't reach the server.", &known)
                    .await
            }
        }
    }

    async fn token(&self, c: &Connector) -> Result<String, AppError> {
        if c.auth_kind == AUTH_NONE {
            return Ok(String::new());
        }
        let mut cred = self.unseal(c)?;
        if cred.access_token.is_empty() {
            return Err(AppError::internal("not signed in"));
        }
        if c.auth_kind == AUTH_OAUTH
            && let Some(exp) = cred.expires_at
            && (exp - Utc::now()).num_seconds() < 60
        {
            cred = self.refresh_oauth(c, &cred).await?;
        }
        Ok(cred.access_token)
    }

    /// Forwards one tool call with the person's credentials.
    pub async fn call(
        &self,
        c: &Connector,
        tool: &str,
        args: serde_json::Value,
    ) -> Result<CallToolResult, AppError> {
        let token = match self.token(c).await {
            Ok(t) => t,
            Err(_) => {
                let _ = self
                    .set_health(
                        c,
                        STATUS_NEEDS_LOGIN,
                        "Sign in again to keep using this connector.",
                        &tools(c),
                    )
                    .await;
                return Err(AppError::internal(format!(
                    "{} needs you to sign in again",
                    c.name
                )));
            }
        };

        let param_headers = extract_param_headers(c, tool, &args);

        let result = tokio::time::timeout(CALL_TIMEOUT, async {
            let mut sess = self.mcp_open(&c.url, &token).await?;
            if !param_headers.is_empty() {
                let _ = self.mcp_list_tools(&mut sess).await;
            }
            self.mcp_call_tool(&mut sess, tool, args, &param_headers)
                .await
        })
        .await;

        match result {
            Ok(Ok(res)) => Ok(res),
            Ok(Err(McpOpenError::AuthRejected)) => {
                let _ = self
                    .set_health(
                        c,
                        STATUS_NEEDS_LOGIN,
                        "The server rejected the sign-in.",
                        &tools(c),
                    )
                    .await;
                Err(AppError::internal(format!(
                    "{} needs you to sign in again",
                    c.name
                )))
            }
            Ok(Err(McpOpenError::Other(_))) | Err(_) => {
                let _ = self
                    .set_health(c, STATUS_OFFLINE, "Couldn't reach the server.", &tools(c))
                    .await;
                Err(AppError::internal(format!("couldn't reach {}", c.name)))
            }
        }
    }

    // ---- Database query helpers ----

    pub async fn get_connector(
        &self,
        id: Uuid,
        ws: Uuid,
        user: Uuid,
    ) -> Result<Connector, AppError> {
        sqlx::query_as::<_, Connector>(
            "SELECT * FROM connectors WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
        )
        .bind(id)
        .bind(ws)
        .bind(user)
        .fetch_optional(&self.pool)
        .await
        .map_err(AppError::internal)?
        .ok_or(AppError::NotFound)
    }

    pub async fn get_connector_by_slug(
        &self,
        slug: &str,
        ws: Uuid,
        user: Uuid,
    ) -> Result<Option<Connector>, AppError> {
        sqlx::query_as::<_, Connector>(
            "SELECT * FROM connectors WHERE slug = $1 AND workspace_id = $2 AND user_id = $3",
        )
        .bind(slug)
        .bind(ws)
        .bind(user)
        .fetch_optional(&self.pool)
        .await
        .map_err(AppError::internal)
    }

    pub async fn list_connectors(&self, ws: Uuid, user: Uuid) -> Result<Vec<Connector>, AppError> {
        sqlx::query_as::<_, Connector>(
            "SELECT * FROM connectors WHERE workspace_id = $1 AND user_id = $2 ORDER BY lower(name), id",
        )
        .bind(ws)
        .bind(user)
        .fetch_all(&self.pool)
        .await
        .map_err(AppError::internal)
    }

    pub async fn delete_connector(&self, id: Uuid, ws: Uuid, user: Uuid) -> Result<bool, AppError> {
        let res = sqlx::query(
            "DELETE FROM connectors WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
        )
        .bind(id)
        .bind(ws)
        .bind(user)
        .execute(&self.pool)
        .await
        .map_err(AppError::internal)?;
        Ok(res.rows_affected() > 0)
    }

    pub(crate) async fn connector_by_oauth_state(
        &self,
        state: &str,
    ) -> Result<Option<Connector>, AppError> {
        sqlx::query_as::<_, Connector>("SELECT * FROM connectors WHERE oauth_state = $1")
            .bind(state)
            .fetch_optional(&self.pool)
            .await
            .map_err(AppError::internal)
    }

    pub(crate) async fn set_connector_oauth(
        &self,
        id: Uuid,
        oauth: &serde_json::Value,
        oauth_state: Option<&str>,
    ) -> Result<(), AppError> {
        sqlx::query(
            "UPDATE connectors SET oauth = $2, oauth_state = $3, updated_at = now() WHERE id = $1",
        )
        .bind(id)
        .bind(oauth)
        .bind(oauth_state)
        .execute(&self.pool)
        .await
        .map_err(AppError::internal)?;
        Ok(())
    }

    async fn get_connector_proposal(
        &self,
        id: Uuid,
        ws: Uuid,
        created_by: Uuid,
    ) -> Result<Option<ConnectorProposal>, AppError> {
        sqlx::query_as::<_, ConnectorProposal>(
            "SELECT p.* FROM connector_proposals p
             JOIN chat_sessions c ON c.id = p.chat_id
             WHERE p.id = $1 AND c.workspace_id = $2 AND c.created_by = $3",
        )
        .bind(id)
        .bind(ws)
        .bind(created_by)
        .fetch_optional(&self.pool)
        .await
        .map_err(AppError::internal)
    }

    // ---- Streamable HTTP MCP JSON-RPC client ----

    async fn mcp_open(&self, endpoint: &str, token: &str) -> Result<McpSession, McpOpenError> {
        let mut sess = McpSession {
            endpoint: endpoint.to_string(),
            token: token.to_string(),
            session_id: None,
            next_id: 1,
        };
        let init_params = serde_json::json!({
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "clientInfo": { "name": "vesper", "version": "1" },
        });
        let _ = self
            .mcp_rpc(&mut sess, "initialize", Some(init_params), &[])
            .await?;
        let _ = self
            .mcp_notify(&mut sess, "notifications/initialized")
            .await;
        Ok(sess)
    }

    async fn mcp_list_tools(&self, sess: &mut McpSession) -> Result<Vec<Tool>, McpOpenError> {
        let mut out = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let params = cursor.as_ref().map(|c| serde_json::json!({ "cursor": c }));
            let result = self.mcp_rpc(sess, "tools/list", params, &[]).await?;
            let resp: McpListToolsResult =
                serde_json::from_value(result).map_err(|e| McpOpenError::Other(e.to_string()))?;
            for t in resp.tools {
                let write = t
                    .annotations
                    .as_ref()
                    .and_then(|a| a.read_only_hint)
                    .map(|ro| !ro)
                    .unwrap_or(true);
                let policy = if write { POLICY_ASK } else { POLICY_ALLOW }.to_string();
                out.push(Tool {
                    name: t.name,
                    description: t.description.unwrap_or_default(),
                    input_schema: t.input_schema,
                    write,
                    policy,
                });
            }
            match resp.next_cursor {
                Some(next) if !next.is_empty() => cursor = Some(next),
                _ => break,
            }
        }
        Ok(out)
    }

    async fn mcp_call_tool(
        &self,
        sess: &mut McpSession,
        tool: &str,
        args: serde_json::Value,
        extra_headers: &[(String, String)],
    ) -> Result<CallToolResult, McpOpenError> {
        let params = serde_json::json!({
            "name": tool,
            "arguments": args,
        });
        let result = self
            .mcp_rpc(sess, "tools/call", Some(params), extra_headers)
            .await?;
        serde_json::from_value(result).map_err(|e| McpOpenError::Other(e.to_string()))
    }

    async fn mcp_notify(&self, sess: &mut McpSession, method: &str) -> Result<(), McpOpenError> {
        let payload = serde_json::json!({
            "jsonrpc": "2.0",
            "method": method,
        });
        let body = serde_json::to_vec(&payload).map_err(|e| McpOpenError::Other(e.to_string()))?;
        let headers = sess.headers(method, &[]);
        let req = HttpRequest {
            method: "POST".to_string(),
            url: sess.endpoint.clone(),
            headers,
            body,
        };
        let resp = self
            .transport
            .send(req)
            .await
            .map_err(McpOpenError::Other)?;
        if resp.status == 401 || resp.status == 403 {
            return Err(McpOpenError::AuthRejected);
        }
        Ok(())
    }

    async fn mcp_rpc(
        &self,
        sess: &mut McpSession,
        method: &str,
        params: Option<serde_json::Value>,
        extra_headers: &[(String, String)],
    ) -> Result<serde_json::Value, McpOpenError> {
        let id = sess.next_id;
        sess.next_id += 1;
        let mut payload = serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
        });
        if let Some(p) = params
            && let Some(obj) = payload.as_object_mut()
        {
            obj.insert("params".to_string(), p);
        }
        let body = serde_json::to_vec(&payload).map_err(|e| McpOpenError::Other(e.to_string()))?;
        let headers = sess.headers(method, extra_headers);
        let req = HttpRequest {
            method: "POST".to_string(),
            url: sess.endpoint.clone(),
            headers,
            body,
        };
        let resp = self
            .transport
            .send(req)
            .await
            .map_err(McpOpenError::Other)?;
        if resp.status == 401 || resp.status == 403 {
            return Err(McpOpenError::AuthRejected);
        }
        if resp.status >= 300 {
            return Err(McpOpenError::Other(format!("http status {}", resp.status)));
        }
        if let Some(sid) = resp.header("mcp-session-id")
            && !sid.is_empty()
        {
            sess.session_id = Some(sid.to_string());
        }

        let ct = resp.header("content-type").unwrap_or("");
        let rpc_body = if ct.contains("text/event-stream") {
            extract_sse_json_rpc(&resp.body)
                .ok_or_else(|| McpOpenError::Other("empty SSE response".to_string()))?
        } else {
            serde_json::from_slice(&resp.body).map_err(|e| McpOpenError::Other(e.to_string()))?
        };

        if let Some(err) = rpc_body.get("error") {
            return Err(McpOpenError::Other(err.to_string()));
        }
        rpc_body
            .get("result")
            .cloned()
            .ok_or_else(|| McpOpenError::Other("missing result in JSON-RPC response".to_string()))
    }
}

#[derive(Debug)]
enum McpOpenError {
    AuthRejected,
    Other(#[allow(dead_code)] String),
}

struct McpSession {
    endpoint: String,
    token: String,
    session_id: Option<String>,
    next_id: u64,
}

impl McpSession {
    fn headers(&self, method: &str, extra: &[(String, String)]) -> Vec<(String, String)> {
        let mut h = vec![
            ("Content-Type".to_string(), "application/json".to_string()),
            (
                "Accept".to_string(),
                "application/json, text/event-stream".to_string(),
            ),
            ("Mcp-Method".to_string(), method.to_string()),
        ];
        if !self.token.is_empty() {
            h.push((
                "Authorization".to_string(),
                format!("Bearer {}", self.token),
            ));
        }
        if let Some(sid) = &self.session_id {
            h.push(("Mcp-Session-Id".to_string(), sid.clone()));
        }
        for (k, v) in extra {
            h.push((k.clone(), v.clone()));
        }
        h
    }
}

#[derive(Debug, Deserialize)]
struct McpListToolsResult {
    #[serde(default)]
    tools: Vec<McpToolEntry>,
    #[serde(default, rename = "nextCursor")]
    next_cursor: Option<String>,
}

#[derive(Debug, Deserialize)]
struct McpToolEntry {
    name: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default, rename = "inputSchema")]
    input_schema: Option<serde_json::Value>,
    #[serde(default)]
    annotations: Option<McpToolAnnotations>,
}

#[derive(Debug, Deserialize)]
struct McpToolAnnotations {
    #[serde(default, rename = "readOnlyHint")]
    read_only_hint: Option<bool>,
}

fn extract_sse_json_rpc(body: &[u8]) -> Option<serde_json::Value> {
    let text = std::str::from_utf8(body).ok()?;
    let mut last_value = None;
    for line in text.lines() {
        if let Some(data) = line.strip_prefix("data:") {
            let trimmed = data.trim();
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed)
                && (val.get("result").is_some() || val.get("error").is_some())
            {
                last_value = Some(val);
            }
        }
    }
    last_value
}

/// Extracts `Mcp-Param-<header>` headers for any parameter marked with `x-mcp-header`
/// in the stored schema of `tool` (SEP-2243).
pub(crate) fn extract_param_headers(
    c: &Connector,
    tool_name: &str,
    args: &serde_json::Value,
) -> Vec<(String, String)> {
    let mut headers = Vec::new();
    let Some(arg_obj) = args.as_object() else {
        return headers;
    };
    let Some(tool) = tools(c).into_iter().find(|t| t.name == tool_name) else {
        return headers;
    };
    let Some(props) = tool
        .input_schema
        .as_ref()
        .and_then(|s| s.get("properties"))
        .and_then(|p| p.as_object())
    else {
        return headers;
    };
    for (prop_name, schema) in props {
        if let Some(header_name) = schema.get("x-mcp-header").and_then(|v| v.as_str())
            && !header_name.is_empty()
            && let Some(val) = arg_obj.get(prop_name)
        {
            let str_val = match val {
                serde_json::Value::String(s) => s.clone(),
                serde_json::Value::Number(n) => n.to_string(),
                serde_json::Value::Bool(b) => b.to_string(),
                _ => continue,
            };
            headers.push((format!("Mcp-Param-{header_name}"), str_val));
        }
    }
    headers
}

/// Accepts `https` anywhere and plain `http` only on localhost / loopback, so a
/// bearer token never crosses a network unencrypted.
pub fn validate_url(raw: &str) -> Result<String, AppError> {
    let raw = raw.trim();
    if raw.len() > 2000 {
        return Err(AppError::invalid("url", "enter a full server URL"));
    }
    let u = Url::parse(raw).map_err(|_| AppError::invalid("url", "enter a full server URL"))?;
    let Some(host) = u.host_str() else {
        return Err(AppError::invalid("url", "enter a full server URL"));
    };
    if host.is_empty() {
        return Err(AppError::invalid("url", "enter a full server URL"));
    }
    if !u.username().is_empty() || u.password().is_some() {
        return Err(AppError::invalid(
            "url",
            "put credentials in Sign-in, not the URL",
        ));
    }
    let host_unbracketed = host.trim_start_matches('[').trim_end_matches(']');
    let is_loopback = host_unbracketed
        .parse::<IpAddr>()
        .is_ok_and(|ip| ip.is_loopback());
    let local = host_unbracketed == "localhost"
        || host_unbracketed == "host.docker.internal"
        || is_loopback;
    if u.scheme() != "https" && !(u.scheme() == "http" && local) {
        return Err(AppError::invalid(
            "url",
            "use https (http only works for localhost)",
        ));
    }
    Ok(raw.to_string())
}

/// Computes the tool-prefix slug for a connector (`mcp__<slug>__<tool>`).
pub fn slug(name: &str) -> Result<String, AppError> {
    let lowered = name.to_lowercase();
    let replaced = NON_SLUG_RE.replace_all(&lowered, "-");
    let mut s = replaced.trim_matches('-').to_string();
    if s.is_empty() {
        return Err(AppError::invalid(
            "name",
            "use at least one letter or digit",
        ));
    }
    if s.as_bytes()[0].is_ascii_digit() {
        s = format!("c-{s}");
    }
    if s.len() > 40 {
        s = s[..40].trim_end_matches('-').to_string();
    }
    if s == RESERVED_MCP_NAME || s == LEGACY_RESERVED_MCP_NAME {
        return Err(AppError::invalid("name", "that name is reserved"));
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connectors::oauth::{CALLBACK_PATH, oauth_config};
    use crate::connectors::presets::{normalize_scopes, preset_for_url, presets};
    use std::sync::Mutex;

    type HandlerFn = Box<dyn Fn(HttpRequest) -> Result<HttpResponse, String> + Send + Sync>;

    struct MockTransport {
        handler: HandlerFn,
    }

    impl MockTransport {
        fn new<F>(f: F) -> Arc<Self>
        where
            F: Fn(HttpRequest) -> Result<HttpResponse, String> + Send + Sync + 'static,
        {
            Arc::new(Self {
                handler: Box::new(f),
            })
        }
    }

    impl HttpTransport for MockTransport {
        fn send(
            &self,
            req: HttpRequest,
        ) -> Pin<Box<dyn Future<Output = Result<HttpResponse, String>> + Send + '_>> {
            let res = (self.handler)(req);
            Box::pin(async move { res })
        }
    }

    fn json_resp(status: u16, body: &str) -> HttpResponse {
        let mut headers = HashMap::new();
        headers.insert("content-type".to_string(), "application/json".to_string());
        HttpResponse {
            status,
            headers,
            body: body.as_bytes().to_vec(),
        }
    }

    #[test]
    fn presets_include_google_drive() {
        let all = presets();
        let google = all
            .iter()
            .find(|p| p.id == "google-drive")
            .expect("google-drive preset");
        assert_eq!(google.url, "https://drivemcp.googleapis.com/mcp/v1");
        assert_eq!(google.auth_kind, AUTH_OAUTH);
        assert!(google.oauth_client_required);
        assert!(
            google
                .default_scopes
                .contains(&"https://www.googleapis.com/auth/drive.readonly".to_string())
        );
        assert!(
            google
                .default_scopes
                .contains(&"https://www.googleapis.com/auth/drive.file".to_string())
        );
        assert!(!google.setup_hint.is_empty());

        let matched =
            preset_for_url("https://DRIVEMCP.googleapis.com/mcp/v1/").expect("preset match");
        assert_eq!(matched.id, "google-drive");

        let got = normalize_scopes(&["https://a, https://b\nhttps://a  https://c"]);
        assert_eq!(got, vec!["https://a", "https://b", "https://c"]);
    }

    #[test]
    fn validate_url_and_slug_rules() {
        assert!(validate_url("https://mcp.example.com/v1").is_ok());
        assert!(validate_url("http://localhost:8080/mcp").is_ok());
        assert!(validate_url("http://127.0.0.1:9000/mcp").is_ok());
        assert!(validate_url("http://example.com/mcp").is_err());
        assert!(validate_url("https://user:pass@example.com/mcp").is_err());

        assert_eq!(slug("Google Drive").unwrap(), "google-drive");
        assert_eq!(slug("123 Tools").unwrap(), "c-123-tools");
        assert!(slug("vesper").is_err());
        assert!(slug("lazyagents").is_err());
        assert!(slug("!!!").is_err());
    }

    #[tokio::test]
    async fn discover_prefers_protected_resource_scopes() {
        let db = match vesper_db::testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("{e}"),
        };
        let transport = MockTransport::new(|req| match req.url.as_str() {
            "https://drivemcp.googleapis.com/.well-known/oauth-protected-resource/mcp/v1"
            | "https://drivemcp.googleapis.com/.well-known/oauth-protected-resource" => {
                Ok(json_resp(
                    200,
                    r#"{
                    "resource": "https://drivemcp.googleapis.com/mcp/v1",
                    "authorization_servers": ["https://accounts.google.com/"],
                    "scopes_supported": [
                        "https://www.googleapis.com/auth/drive.readonly",
                        "https://www.googleapis.com/auth/drive.file"
                    ]
                }"#,
                ))
            }
            "https://accounts.google.com/.well-known/oauth-authorization-server" => {
                Ok(json_resp(404, "{}"))
            }
            "https://accounts.google.com/.well-known/openid-configuration" => Ok(json_resp(
                200,
                r#"{
                    "authorization_endpoint": "https://accounts.google.com/o/oauth2/v2/auth",
                    "token_endpoint": "https://oauth2.googleapis.com/token",
                    "scopes_supported": ["openid", "email", "profile"]
                }"#,
            )),
            _ => Ok(json_resp(404, "{}")),
        });
        let svc =
            Service::with_transport(db.pool.clone(), None, "http://localhost:8000", transport);
        let as_meta = svc
            .discover("https://drivemcp.googleapis.com/mcp/v1")
            .await
            .unwrap();
        assert_eq!(
            as_meta.authorization_endpoint,
            "https://accounts.google.com/o/oauth2/v2/auth"
        );
        assert_eq!(
            as_meta.token_endpoint,
            "https://oauth2.googleapis.com/token"
        );
        assert!(as_meta.registration_endpoint.is_empty());
        assert_eq!(
            as_meta.scopes_supported,
            vec![
                "https://www.googleapis.com/auth/drive.readonly",
                "https://www.googleapis.com/auth/drive.file"
            ]
        );
    }

    #[tokio::test]
    async fn call_sends_param_headers() {
        let db = match vesper_db::testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("{e}"),
        };
        let captured = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
        let captured_clone = Arc::clone(&captured);
        let transport = MockTransport::new(move |req| {
            let body: serde_json::Value = serde_json::from_slice(&req.body).unwrap_or_default();
            let id = body.get("id").cloned().unwrap_or(serde_json::Value::Null);
            let method = body
                .get("method")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            if method == "tools/call" {
                *captured_clone.lock().unwrap() = req.headers.clone();
            }
            let resp = match method {
                "initialize" => json_resp(
                    200,
                    &format!(
                        r#"{{"jsonrpc":"2.0","id":{id},"result":{{"protocolVersion":"2025-03-26","capabilities":{{}},"serverInfo":{{"name":"up","version":"1"}}}}}}"#
                    ),
                ),
                "notifications/initialized" => json_resp(202, ""),
                "tools/list" => json_resp(
                    200,
                    &format!(
                        r#"{{"jsonrpc":"2.0","id":{id},"result":{{"tools":[{{"name":"list_issues","inputSchema":{{"type":"object","properties":{{"owner":{{"type":"string","x-mcp-header":"owner"}},"repo":{{"type":"string","x-mcp-header":"repo"}},"state":{{"type":"string"}}}},"required":["owner","repo"]}}}}]}}}}"#
                    ),
                ),
                "tools/call" => json_resp(
                    200,
                    &format!(
                        r#"{{"jsonrpc":"2.0","id":{id},"result":{{"content":[{{"type":"text","text":"ok"}}]}}}}"#
                    ),
                ),
                _ => json_resp(
                    200,
                    &format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{{}}}}"#),
                ),
            };
            Ok(resp)
        });

        let svc =
            Service::with_transport(db.pool.clone(), None, "http://localhost:8000", transport);
        let c = Connector {
            id: Uuid::now_v7(),
            workspace_id: Uuid::now_v7(),
            user_id: Uuid::now_v7(),
            name: "Up".to_string(),
            slug: "up".to_string(),
            url: "http://localhost:9999/mcp".to_string(),
            auth_kind: AUTH_NONE.to_string(),
            status: STATUS_CONNECTED.to_string(),
            last_error: String::new(),
            last_checked_at: None,
            tools: serde_json::json!([{
                "name": "list_issues",
                "description": "",
                "input_schema": {
                    "type": "object",
                    "properties": {
                        "owner": {"type": "string", "x-mcp-header": "owner"},
                        "repo": {"type": "string", "x-mcp-header": "repo"},
                        "state": {"type": "string"}
                    }
                },
                "write": true,
                "policy": "ask"
            }]),
            cred_nonce: None,
            cred_ciphertext: None,
            oauth: serde_json::json!({}),
            oauth_state: None,
            revision: 1,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            kind: "remote_http".to_string(),
            source_type: String::new(),
            launch_spec: serde_json::json!({}),
            space_ids: None,
            custom_app_id: None,
            bundle_version: 0,
            bundle_sha256: String::new(),
            host_device_id: String::new(),
            host_name: String::new(),
        };

        let res = svc
            .call(
                &c,
                "list_issues",
                serde_json::json!({"owner": "liamphmurphy", "repo": "Vesper", "state": "open"}),
            )
            .await
            .unwrap();
        assert!(!res.is_error);
        let hdrs = captured.lock().unwrap();
        assert!(
            hdrs.iter()
                .any(|(k, v)| k == "Mcp-Param-owner" && v == "liamphmurphy")
        );
        assert!(
            hdrs.iter()
                .any(|(k, v)| k == "Mcp-Param-repo" && v == "Vesper")
        );
    }

    #[tokio::test]
    async fn oauth_pre_registered_client_and_scopes() {
        let db = match vesper_db::testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("{e}"),
        };
        vesper_db::seed::run(&db.pool, &vesper_db::seed::Options::default(), |_| {
            Ok::<_, std::convert::Infallible>("hash".to_string())
        })
        .await
        .unwrap();
        let me = vesper_db::identity::get_local_user(&db.pool)
            .await
            .unwrap()
            .expect("local user");
        let sbox = Arc::new(
            SecretBox::new("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=")
                .unwrap()
                .expect("secret box"),
        );

        let token_requests = Arc::new(Mutex::new(Vec::<HashMap<String, String>>::new()));
        let tr_clone = Arc::clone(&token_requests);
        let transport = MockTransport::new(move |req| {
            if req
                .url
                .starts_with("https://drivemcp.googleapis.com/.well-known/oauth-protected-resource")
            {
                return Ok(json_resp(
                    200,
                    r#"{
                        "resource": "https://drivemcp.googleapis.com/mcp/v1",
                        "authorization_servers": ["https://accounts.google.com"],
                        "scopes_supported": [
                            "https://www.googleapis.com/auth/drive.readonly",
                            "https://www.googleapis.com/auth/drive.file"
                        ]
                    }"#,
                ));
            }
            match req.url.as_str() {
                "https://accounts.google.com/.well-known/oauth-authorization-server" => {
                    Ok(json_resp(404, "{}"))
                }
                "https://accounts.google.com/.well-known/openid-configuration" => Ok(json_resp(
                    200,
                    r#"{
                        "authorization_endpoint": "https://accounts.google.com/o/oauth2/v2/auth",
                        "token_endpoint": "https://oauth2.googleapis.com/token",
                        "scopes_supported": ["openid", "email", "profile"]
                    }"#,
                )),
                "https://oauth2.googleapis.com/token" => {
                    let parsed: HashMap<String, String> = url::form_urlencoded::parse(&req.body)
                        .into_owned()
                        .collect();
                    let grant = parsed.get("grant_type").cloned().unwrap_or_default();
                    tr_clone.lock().unwrap().push(parsed);
                    if grant == "refresh_token" {
                        Ok(json_resp(
                            200,
                            r#"{"access_token":"refreshed-access-token","expires_in":3600,"token_type":"Bearer"}"#,
                        ))
                    } else {
                        Ok(json_resp(
                            200,
                            r#"{"access_token":"initial-access-token","refresh_token":"initial-refresh-token","expires_in":3600,"token_type":"Bearer"}"#,
                        ))
                    }
                }
                "https://drivemcp.googleapis.com/mcp/v1" => {
                    let body: serde_json::Value =
                        serde_json::from_slice(&req.body).unwrap_or_default();
                    let id = body.get("id").cloned().unwrap_or(serde_json::Value::Null);
                    let method = body
                        .get("method")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default();
                    match method {
                        "initialize" => {
                            let mut r = json_resp(
                                200,
                                &format!(
                                    r#"{{"jsonrpc":"2.0","id":{id},"result":{{"protocolVersion":"2025-03-26","capabilities":{{}},"serverInfo":{{"name":"drive","version":"1"}}}}}}"#
                                ),
                            );
                            r.headers
                                .insert("mcp-session-id".to_string(), "sess-1".to_string());
                            Ok(r)
                        }
                        "notifications/initialized" => Ok(json_resp(202, "")),
                        "tools/list" => Ok(json_resp(
                            200,
                            &format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{{"tools":[]}}}}"#),
                        )),
                        _ => Ok(json_resp(
                            200,
                            &format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{{}}}}"#),
                        )),
                    }
                }
                _ => Ok(json_resp(404, "{}")),
            }
        });

        let svc = Service::with_transport(
            db.pool.clone(),
            Some(sbox),
            "http://localhost:8000",
            transport,
        );

        let (c, auth_url) = svc
            .create(
                me.workspace_id,
                me.id,
                CreateInput {
                    name: "Google Drive".to_string(),
                    url: "https://drivemcp.googleapis.com/mcp/v1".to_string(),
                    auth: AUTH_OAUTH.to_string(),
                    client_id: "client-123.apps.googleusercontent.com".to_string(),
                    client_secret: "super-secret-oauth-client-secret".to_string(),
                    ..CreateInput::default()
                },
            )
            .await
            .unwrap();

        assert!(
            !c.oauth
                .to_string()
                .contains("super-secret-oauth-client-secret")
        );
        let cfg = oauth_config(&c);
        assert_eq!(cfg.client_id, "client-123.apps.googleusercontent.com");
        assert!(cfg.has_secret);
        assert_eq!(
            cfg.scopes,
            vec![
                "https://www.googleapis.com/auth/drive.readonly",
                "https://www.googleapis.com/auth/drive.file"
            ]
        );

        let parsed = Url::parse(&auth_url).unwrap();
        let q: HashMap<String, String> = parsed.query_pairs().into_owned().collect();
        assert_eq!(
            q.get("client_id").map(String::as_str),
            Some("client-123.apps.googleusercontent.com")
        );
        assert_eq!(q.get("access_type").map(String::as_str), Some("offline"));
        assert_eq!(q.get("prompt").map(String::as_str), Some("consent"));
        assert_eq!(
            q.get("redirect_uri").map(String::as_str),
            Some(format!("http://localhost:8000{CALLBACK_PATH}").as_str())
        );

        let state = q.get("state").unwrap();
        let finished = svc.finish_oauth(state, "google-auth-code").await.unwrap();
        assert_eq!(finished.status, STATUS_CONNECTED);

        let cred = svc.unseal(&finished).unwrap();
        assert_eq!(cred.access_token, "initial-access-token");
        assert_eq!(cred.refresh_token, "initial-refresh-token");
        assert_eq!(cred.client_secret, "super-secret-oauth-client-secret");

        let refreshed = svc.refresh_oauth(&finished, &cred).await.unwrap();
        assert_eq!(refreshed.access_token, "refreshed-access-token");
        assert_eq!(refreshed.refresh_token, "initial-refresh-token");
        assert_eq!(refreshed.client_secret, "super-secret-oauth-client-secret");
        assert_eq!(token_requests.lock().unwrap().len(), 2);
    }
}
