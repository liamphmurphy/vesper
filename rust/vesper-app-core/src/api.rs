//! Shared typed async Vesper API client over `vesper_transport::VesperHttpClient`.
//!
//! Used by `vesper-tui`, `VesperAppRuntime`, and future Rust desktop shells so
//! wire DTO decoding and endpoint routing are defined once.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use vesper_client_store::turn_activity::TaRunEvent;
use vesper_transport::{Method, Result, VesperHttpClient};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpaceSummary {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub color: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatSummary {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub space_id: Option<String>,
    #[serde(default)]
    pub persona_id: Option<String>,
    #[serde(default)]
    pub persona_name: Option<String>,
    #[serde(default)]
    pub harness: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub repository_url: Option<String>,
    #[serde(default)]
    pub active_run_id: Option<String>,
    #[serde(default)]
    pub revision: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersonaSummary {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub default_harness: Option<String>,
    #[serde(default)]
    pub default_model: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositorySummary {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessageItem {
    pub id: String,
    pub role: String,
    #[serde(default)]
    pub body_md: String,
    #[serde(default)]
    pub persona_name: Option<String>,
    #[serde(default)]
    pub run_id: Option<String>,
    #[serde(default)]
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushRequestSummary {
    pub id: String,
    pub branch: String,
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub gate_status: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnowledgePageSummary {
    pub id: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxItemSummary {
    pub id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub href: String,
    #[serde(default)]
    pub resolved: bool,
    #[serde(default)]
    pub read: bool,
    #[serde(default)]
    pub needs_you: bool,
}

/// Supported harnesses (Vesper is harness-agnostic).
pub const HARNESS_CHOICES: &[(&str, &str)] = &[
    ("claude", "Claude Code"),
    ("codex", "Codex"),
    ("antigravity", "Antigravity"),
];

/// Typed async client wrapper for Vesper's core chat, space, persona, repo,
/// workflow, knowledge, and inbox endpoints.
#[derive(Debug, Clone)]
pub struct VesperApi {
    http: VesperHttpClient,
}

impl VesperApi {
    pub fn new(http: VesperHttpClient) -> Self {
        Self { http }
    }

    pub fn http(&self) -> &VesperHttpClient {
        &self.http
    }

    pub async fn health(&self) -> Result<Value> {
        self.http
            .request_json(Method::GET, "/api/v1/health", Option::<&()>::None, &[])
            .await
    }

    pub async fn list_spaces(&self) -> Result<Vec<SpaceSummary>> {
        let val: Value = self
            .http
            .request_json(Method::GET, "/api/v1/chat-spaces", Option::<&()>::None, &[])
            .await?;
        Ok(extract_list(&val, &["spaces", "items"])
            .into_iter()
            .filter_map(|v| {
                let id = v.get("id")?.as_str()?.to_string();
                let name = v
                    .get("name")
                    .or_else(|| v.get("title"))
                    .and_then(Value::as_str)
                    .unwrap_or("Untitled Space")
                    .to_string();
                let color = v
                    .get("color")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                Some(SpaceSummary { id, name, color })
            })
            .collect())
    }

    pub async fn list_chats(&self, space_id: Option<&str>) -> Result<Vec<ChatSummary>> {
        let path = chat_list_path(space_id);
        let val: Value = self
            .http
            .request_json(Method::GET, &path, Option::<&()>::None, &[])
            .await?;
        Ok(extract_list(&val, &["chats", "items"])
            .into_iter()
            .filter_map(parse_chat_summary)
            .collect())
    }

    pub async fn get_chat(&self, chat_id: &str) -> Result<Option<ChatSummary>> {
        let path = format!("/api/v1/chats/{chat_id}");
        let val: Value = self
            .http
            .request_json(Method::GET, &path, Option::<&()>::None, &[])
            .await?;
        let node = val.get("chat").cloned().unwrap_or(val);
        Ok(parse_chat_summary(node))
    }

    pub async fn create_chat(
        &self,
        title: Option<&str>,
        space_id: Option<&str>,
        persona_id: Option<&str>,
        harness: Option<&str>,
        model: Option<&str>,
        repository_url: Option<&str>,
    ) -> Result<ChatSummary> {
        let mut payload = serde_json::Map::new();
        if let Some(t) = title.filter(|s| !s.is_empty()) {
            payload.insert("title".to_string(), json!(t));
        }
        if let Some(s) = space_id.filter(|s| !s.is_empty()) {
            payload.insert("space_id".to_string(), json!(s));
        }
        if let Some(p) = persona_id.filter(|s| !s.is_empty()) {
            payload.insert("persona_id".to_string(), json!(p));
        }
        if let Some(h) = harness.filter(|s| !s.is_empty()) {
            payload.insert("harness".to_string(), json!(h));
        }
        if let Some(m) = model.filter(|s| !s.is_empty()) {
            payload.insert("model".to_string(), json!(m));
        }
        if let Some(r) = repository_url.filter(|s| !s.is_empty()) {
            payload.insert("repository_url".to_string(), json!(r));
        }
        let val: Value = self
            .http
            .request_json(
                Method::POST,
                "/api/v1/chats",
                Some(&Value::Object(payload)),
                &[],
            )
            .await?;
        let node = val.get("chat").unwrap_or(&val);
        Ok(parse_chat_summary(node.clone()).unwrap_or(ChatSummary {
            id: String::new(),
            title: title.unwrap_or("New Chat").to_string(),
            space_id: space_id.map(str::to_string),
            persona_id: persona_id.map(str::to_string),
            persona_name: None,
            harness: harness.map(str::to_string),
            model: model.map(str::to_string),
            repository_url: repository_url.map(str::to_string),
            active_run_id: None,
            revision: None,
        }))
    }

    pub async fn update_chat(
        &self,
        chat_id: &str,
        persona_id: Option<&str>,
        harness: Option<&str>,
        model: Option<&str>,
        repository_url: Option<&str>,
    ) -> Result<()> {
        let mut payload = serde_json::Map::new();
        if let Some(p) = persona_id {
            payload.insert("persona_id".to_string(), json!(p));
        }
        if let Some(h) = harness {
            payload.insert("harness".to_string(), json!(h));
        }
        if let Some(m) = model {
            payload.insert("model".to_string(), json!(m));
        }
        if let Some(r) = repository_url {
            payload.insert("repository_url".to_string(), json!(r));
        }
        let path = format!("/api/v1/chats/{chat_id}");
        let _: Value = self
            .http
            .request_json(Method::PATCH, &path, Some(&Value::Object(payload)), &[])
            .await?;
        Ok(())
    }

    pub async fn list_messages(&self, chat_id: &str) -> Result<Vec<ChatMessageItem>> {
        let path = format!("/api/v1/chats/{chat_id}/messages");
        let val: Value = self
            .http
            .request_json(Method::GET, &path, Option::<&()>::None, &[])
            .await?;
        Ok(extract_list(&val, &["messages", "items"])
            .into_iter()
            .filter_map(|v| parse_chat_message(&v))
            .collect())
    }

    pub async fn post_message(&self, chat_id: &str, body_md: &str) -> Result<Option<String>> {
        let path = format!("/api/v1/chats/{chat_id}/messages");
        let payload = message_payload(body_md);
        let val: Value = self
            .http
            .request_json(Method::POST, &path, Some(&payload), &[])
            .await?;
        Ok(posted_run_id(&val))
    }

    pub async fn cancel_run(&self, run_id: &str) -> Result<()> {
        let path = format!("/api/v1/runs/{run_id}/stop");
        let _ = self
            .http
            .request_bytes(Method::POST, &path, Option::<&()>::None, &[])
            .await?;
        Ok(())
    }

    pub async fn list_run_events(&self, run_id: &str) -> Result<Vec<TaRunEvent>> {
        let path = format!("/api/v1/runs/{run_id}/events");
        let val: Value = self
            .http
            .request_json(Method::GET, &path, Option::<&()>::None, &[])
            .await?;
        Ok(extract_list(&val, &["events", "items"])
            .into_iter()
            .filter_map(|v| {
                let seq = v.get("seq").and_then(Value::as_i64)?;
                let event_type = v
                    .get("event_type")
                    .or_else(|| v.get("type"))
                    .and_then(Value::as_str)?
                    .to_string();
                let at = v
                    .get("at")
                    .or_else(|| v.get("created_at"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let payload_json = v
                    .get("payload")
                    .map(|p| p.to_string())
                    .unwrap_or_else(|| "{}".to_string());
                Some(TaRunEvent {
                    seq,
                    event_type,
                    at,
                    payload_json,
                })
            })
            .collect())
    }

    pub async fn list_personas(&self) -> Result<Vec<PersonaSummary>> {
        let val: Value = self
            .http
            .request_json(Method::GET, "/api/v1/personas", Option::<&()>::None, &[])
            .await?;
        Ok(extract_list(&val, &["personas", "items"])
            .into_iter()
            .filter_map(|v| {
                let id = v.get("id")?.as_str()?.to_string();
                let name = v.get("name")?.as_str()?.to_string();
                let default_harness = v
                    .get("default_harness")
                    .or_else(|| v.get("harness"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let default_model = v
                    .get("default_model")
                    .or_else(|| v.get("model"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                Some(PersonaSummary {
                    id,
                    name,
                    default_harness,
                    default_model,
                })
            })
            .collect())
    }

    pub async fn list_push_requests(&self, chat_id: &str) -> Result<Vec<PushRequestSummary>> {
        let path = format!("/api/v1/chats/{chat_id}/push-requests");
        let val: Value = self
            .http
            .request_json(Method::GET, &path, Option::<&()>::None, &[])
            .await?;
        Ok(extract_list(&val, &["push_requests", "items"])
            .into_iter()
            .filter_map(|v| {
                let id = v.get("id")?.as_str()?.to_string();
                let branch = v
                    .get("branch")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let title = v
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let body = v
                    .get("body")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let state = v
                    .get("state")
                    .and_then(Value::as_str)
                    .unwrap_or("pending")
                    .to_string();
                let gate_status = v
                    .get("gate_status")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                Some(PushRequestSummary {
                    id,
                    branch,
                    title,
                    body,
                    state,
                    gate_status,
                })
            })
            .collect())
    }

    pub async fn resolve_push_request(&self, id: &str, approve: bool) -> Result<()> {
        let path = format!("/api/v1/push-requests/{id}");
        let payload = json!({ "action": if approve { "approve" } else { "decline" } });
        let _ = self
            .http
            .request_bytes(Method::POST, &path, Some(&payload), &[])
            .await?;
        Ok(())
    }

    pub async fn start_chat_workflow(
        &self,
        chat_id: &str,
        workflow_id: &str,
        input: &str,
    ) -> Result<()> {
        let path = format!("/api/v1/chats/{chat_id}/workflows");
        let payload = json!({ "workflow_id": workflow_id, "input": input });
        let _ = self
            .http
            .request_bytes(Method::POST, &path, Some(&payload), &[])
            .await?;
        Ok(())
    }

    pub async fn list_repositories(&self) -> Result<Vec<RepositorySummary>> {
        let val: Value = self
            .http
            .request_json(
                Method::GET,
                "/api/v1/repositories",
                Option::<&()>::None,
                &[],
            )
            .await?;
        Ok(extract_list(&val, &["repositories", "items"])
            .into_iter()
            .filter_map(|v| {
                let url = v
                    .get("url")
                    .or_else(|| v.get("clone_url"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let name = v
                    .get("name")
                    .or_else(|| v.get("full_name"))
                    .and_then(Value::as_str)
                    .unwrap_or(url.as_str())
                    .to_string();
                if name.is_empty() && url.is_empty() {
                    return None;
                }
                let id = v
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or(url.as_str())
                    .to_string();
                Some(RepositorySummary { id, name, url })
            })
            .collect())
    }

    pub async fn list_knowledge_pages(&self) -> Result<Vec<KnowledgePageSummary>> {
        let val: Value = self
            .http
            .request_json(
                Method::GET,
                "/api/v1/knowledge/pages",
                Option::<&()>::None,
                &[],
            )
            .await?;
        Ok(extract_list(&val, &["pages", "items"])
            .into_iter()
            .filter_map(|v| {
                let id = v.get("id")?.as_str()?.to_string();
                let path = v
                    .get("path")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let title = v
                    .get("title")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(path.as_str())
                    .to_string();
                let updated_at = v
                    .get("updated_at")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                Some(KnowledgePageSummary {
                    id,
                    path,
                    title,
                    updated_at,
                })
            })
            .collect())
    }

    pub async fn list_inbox(&self) -> Result<Vec<InboxItemSummary>> {
        let val: Value = self
            .http
            .request_json(Method::GET, "/api/v1/inbox", Option::<&()>::None, &[])
            .await?;
        Ok(extract_list(&val, &["items", "inbox"])
            .into_iter()
            .filter_map(|v| {
                let id = v.get("id")?.as_str()?.to_string();
                let kind = v
                    .get("kind")
                    .and_then(Value::as_str)
                    .unwrap_or("note")
                    .to_string();
                let title = v
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let summary = v.get("summary").and_then(Value::as_str).map(str::to_string);
                let href = v
                    .get("href")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let resolved = v.get("resolved").and_then(Value::as_bool).unwrap_or(false);
                let read = v.get("read").and_then(Value::as_bool).unwrap_or(false);
                let needs_you = v.get("needs_you").and_then(Value::as_bool).unwrap_or(false);
                Some(InboxItemSummary {
                    id,
                    kind,
                    title,
                    summary,
                    href,
                    resolved,
                    read,
                    needs_you,
                })
            })
            .collect())
    }
}

pub(crate) fn extract_list(val: &Value, keys: &[&str]) -> Vec<Value> {
    if let Some(arr) = val.as_array() {
        return arr.clone();
    }
    for key in keys {
        if let Some(arr) = val.get(*key).and_then(Value::as_array) {
            return arr.clone();
        }
    }
    Vec::new()
}

pub fn parse_chat_message(v: &Value) -> Option<ChatMessageItem> {
    let id = v.get("id")?.as_str()?.to_string();
    let role = v
        .get("role")
        .and_then(Value::as_str)
        .unwrap_or("assistant")
        .to_string();
    let body_md = v
        .get("body_md")
        .or_else(|| v.get("body"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let persona_name = v
        .get("persona_name")
        .or_else(|| v.pointer("/persona/name"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let run_id = v.get("run_id").and_then(Value::as_str).map(str::to_string);
    let created_at = v
        .get("created_at")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    Some(ChatMessageItem {
        id,
        role,
        body_md,
        persona_name,
        run_id,
        created_at,
    })
}

pub fn parse_chat_summary(v: Value) -> Option<ChatSummary> {
    let id = v.get("id")?.as_str()?.to_string();
    let title = v
        .get("title")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("Untitled Chat")
        .to_string();
    Some(ChatSummary {
        id,
        title,
        space_id: v
            .get("space_id")
            .or_else(|| v.pointer("/space/id"))
            .and_then(Value::as_str)
            .map(str::to_string),
        persona_id: v
            .get("persona_id")
            .or_else(|| v.pointer("/persona/id"))
            .and_then(Value::as_str)
            .map(str::to_string),
        persona_name: v
            .get("persona_name")
            .or_else(|| v.pointer("/persona/name"))
            .and_then(Value::as_str)
            .map(str::to_string),
        harness: v.get("harness").and_then(Value::as_str).map(str::to_string),
        model: v.get("model").and_then(Value::as_str).map(str::to_string),
        repository_url: v
            .get("repository_url")
            .or_else(|| v.get("repo_url"))
            .and_then(Value::as_str)
            .map(str::to_string),
        active_run_id: v
            .get("active_run_id")
            .or_else(|| (v["state"] == "running").then(|| &v["current_run_id"]))
            .or_else(|| v.get("run_id"))
            .and_then(Value::as_str)
            .map(str::to_string),
        revision: v.get("revision").and_then(Value::as_i64),
    })
}

// GET /chats uses "space". The create payload uses "space_id".
// With no explicit space, preserve the server's unscoped chat defaults.
fn chat_list_path(space: Option<&str>) -> String {
    match space {
        Some(id) if !id.is_empty() => format!("/api/v1/chats?space={id}&persona_id=all"),
        _ => "/api/v1/chats".to_string(),
    }
}

// NewChatMessage takes body. Only the stored ChatMessage uses body_md.
pub(crate) fn message_payload(text: &str) -> Value {
    json!({ "body": text })
}

fn posted_run_id(response: &Value) -> Option<String> {
    response
        .pointer("/message/run_id")
        .or_else(|| response.pointer("/chat/current_run_id"))
        .or_else(|| response.get("run_id"))
        .or_else(|| response.pointer("/run/id"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_lists_use_the_space_filter_from_the_get_contract() {
        assert_eq!(chat_list_path(None), "/api/v1/chats");
        assert_eq!(chat_list_path(Some("")), "/api/v1/chats");
        assert_eq!(
            chat_list_path(Some("lab")),
            "/api/v1/chats?space=lab&persona_id=all"
        );
    }

    #[test]
    fn chat_message_wire_contract() {
        assert_eq!(message_payload("hello"), json!({"body":"hello"}));
        let mut chat = json!({"id":"chat","space":{"id":"lab"},"persona":{"id":"p","name":"Nova"},
            "state":"running","current_run_id":"run","revision":4});
        let response = json!({"chat":chat,"message":{"run_id":"run","body_md":"hello"}});
        assert_eq!(posted_run_id(&response).as_deref(), Some("run"));
        let summary = parse_chat_summary(chat.clone()).unwrap();
        assert_eq!(summary.active_run_id.as_deref(), Some("run"));
        assert_eq!(summary.revision, Some(4));
        assert_eq!(summary.persona_name.as_deref(), Some("Nova"));
        assert_eq!(summary.space_id.as_deref(), Some("lab"));
        chat["state"] = json!("idle");
        assert_eq!(parse_chat_summary(chat).unwrap().active_run_id, None);
    }
}
