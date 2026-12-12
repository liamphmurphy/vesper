//! Rust domain API services for Automations and SkillProposals.

use std::collections::HashMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::transport::{ApiHttpTransport, ApiSessionConfig, ApiTransportClient, ApiTransportError};

const DEFAULT_TIMEOUT_SECS: f64 = 15.0;

fn percent_encode_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn append_query_params(base_path: &str, params: &[(&str, String)]) -> String {
    if params.is_empty() {
        return base_path.to_string();
    }
    let query = params
        .iter()
        .map(|(k, v)| {
            format!(
                "{}={}",
                percent_encode_component(k),
                percent_encode_component(v)
            )
        })
        .collect::<Vec<_>>()
        .join("&");
    format!("{base_path}?{query}")
}

fn default_max_runs_per_hour() -> i32 {
    20
}

fn default_true() -> bool {
    true
}

// MARK: - Automations DTOs

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiWorkflowTrigger {
    pub id: String,
    #[serde(default)]
    pub workflow_id: String,
    #[serde(default)]
    pub workflow_name: String,
    #[serde(default)]
    pub workflow_published_version: i32,
    #[serde(default)]
    pub space_id: Option<String>,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub filter: HashMap<String, String>,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub cooldown_seconds: i32,
    #[serde(default = "default_max_runs_per_hour")]
    pub max_runs_per_hour: i32,
    #[serde(default)]
    pub has_webhook_secret: bool,
    #[serde(default)]
    pub webhook_path: String,
    #[serde(default)]
    pub last_fired_at: Option<String>,
    #[serde(default)]
    pub run_count: i32,
    #[serde(default)]
    pub last_error: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiCreateTriggerRequest {
    pub workflow_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub space_id: Option<String>,
    pub name: String,
    pub kind: String,
    pub filter: HashMap<String, String>,
    pub enabled: bool,
    pub cooldown_seconds: i32,
    pub max_runs_per_hour: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiUpdateTriggerRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub space_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clear_space: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filter: Option<HashMap<String, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cooldown_seconds: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_runs_per_hour: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiTriggerMutationResponse {
    pub trigger: ApiWorkflowTrigger,
    #[serde(default)]
    pub webhook_secret: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiTestTriggerResult {
    #[serde(default)]
    pub matched: bool,
    #[serde(default = "default_true")]
    pub dry_run: bool,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub formatted_input: String,
    #[serde(default)]
    pub event_id: Option<String>,
    #[serde(default)]
    pub workflow_run_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiAutomationEvent {
    pub id: String,
    #[serde(default)]
    pub trigger_id: String,
    #[serde(default)]
    pub trigger_name: String,
    #[serde(default)]
    pub workflow_name: String,
    #[serde(default)]
    pub workflow_run_id: Option<String>,
    #[serde(default)]
    pub event_kind: String,
    #[serde(default)]
    pub dedup_key: String,
    #[serde(default)]
    pub causation_depth: i32,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ApiAutomationTemplate {
    pub slug: String,
    pub name: String,
    pub tagline: String,
    pub description: String,
    pub trigger_kind: String,
    pub trigger_filter: HashMap<String, String>,
    pub category: String,
    pub graph_json: String,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ApiInstallTemplateResponse {
    pub workflow_json: String,
    pub trigger: ApiWorkflowTrigger,
}

#[derive(Deserialize)]
struct WorkflowTriggersResponseWire {
    #[serde(default)]
    triggers: Vec<ApiWorkflowTrigger>,
}

#[derive(Deserialize)]
struct AutomationEventsResponseWire {
    #[serde(default)]
    events: Vec<ApiAutomationEvent>,
}

#[derive(Deserialize)]
struct AutomationTemplateWire {
    slug: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    tagline: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    trigger_kind: String,
    #[serde(default)]
    trigger_filter: HashMap<String, String>,
    #[serde(default)]
    category: String,
    #[serde(default)]
    graph: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct AutomationTemplatesResponseWire {
    #[serde(default)]
    templates: Vec<AutomationTemplateWire>,
}

#[derive(Deserialize)]
struct InstallTemplateResponseWire {
    workflow: serde_json::Value,
    trigger: ApiWorkflowTrigger,
}

#[derive(Serialize)]
struct TestTriggerBodyWire {
    #[serde(skip_serializing_if = "Option::is_none")]
    payload: Option<serde_json::Value>,
    dry_run: bool,
}

#[derive(Serialize)]
struct InstallTemplateBodyWire {
    #[serde(skip_serializing_if = "Option::is_none")]
    space_id: Option<String>,
}

// MARK: - Automations Endpoints

#[uniffi::export]
pub async fn api_automations_list_triggers(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
) -> Result<Vec<ApiWorkflowTrigger>, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let res: WorkflowTriggersResponseWire = client
        .get_json("/api/v1/automations/triggers", DEFAULT_TIMEOUT_SECS)
        .await?;
    Ok(res.triggers)
}

#[uniffi::export]
pub async fn api_automations_create_trigger(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    body: ApiCreateTriggerRequest,
) -> Result<ApiTriggerMutationResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    client
        .send_json(
            "POST",
            "/api/v1/automations/triggers",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

#[uniffi::export]
pub async fn api_automations_update_trigger(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    body: ApiUpdateTriggerRequest,
) -> Result<ApiWorkflowTrigger, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/automations/triggers/{}",
        percent_encode_component(&id)
    );
    client
        .send_json("PATCH", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_automations_delete_trigger(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<(), ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/automations/triggers/{}",
        percent_encode_component(&id)
    );
    client
        .send_empty::<()>("DELETE", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_automations_rotate_secret(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<ApiTriggerMutationResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/automations/triggers/{}/rotate-secret",
        percent_encode_component(&id)
    );
    client
        .send_json::<(), _>("POST", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_automations_test_trigger(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    payload_json: Option<String>,
    dry_run: bool,
) -> Result<ApiTestTriggerResult, ApiTransportError> {
    let payload = match payload_json {
        Some(raw) => Some(
            serde_json::from_str::<serde_json::Value>(&raw).map_err(|e| {
                ApiTransportError::Encoding {
                    message: e.to_string(),
                }
            })?,
        ),
        None => None,
    };
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/automations/triggers/{}/test",
        percent_encode_component(&id)
    );
    let body = TestTriggerBodyWire { payload, dry_run };
    client
        .send_json("POST", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_automations_list_events(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    trigger_id: Option<String>,
    limit: i32,
) -> Result<Vec<ApiAutomationEvent>, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let mut params = vec![("limit", limit.to_string())];
    if let Some(tid) = trigger_id
        && !tid.is_empty()
    {
        params.push(("trigger_id", tid));
    }
    let path = append_query_params("/api/v1/automations/events", &params);
    let res: AutomationEventsResponseWire = client.get_json(&path, DEFAULT_TIMEOUT_SECS).await?;
    Ok(res.events)
}

#[uniffi::export]
pub async fn api_automations_list_templates(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
) -> Result<Vec<ApiAutomationTemplate>, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let res: AutomationTemplatesResponseWire = client
        .get_json("/api/v1/automations/templates", DEFAULT_TIMEOUT_SECS)
        .await?;
    res.templates
        .into_iter()
        .map(|t| {
            let graph_json = match t.graph {
                Some(v) => serde_json::to_string(&v).map_err(|e| ApiTransportError::Decoding {
                    message: e.to_string(),
                })?,
                None => r#"{"edges":[],"nodes":[]}"#.to_string(),
            };
            Ok(ApiAutomationTemplate {
                slug: t.slug,
                name: t.name,
                tagline: t.tagline,
                description: t.description,
                trigger_kind: t.trigger_kind,
                trigger_filter: t.trigger_filter,
                category: t.category,
                graph_json,
            })
        })
        .collect()
}

#[uniffi::export]
pub async fn api_automations_install_template(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    slug: String,
    space_id: Option<String>,
) -> Result<ApiInstallTemplateResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/automations/templates/{}/install",
        percent_encode_component(&slug)
    );
    let body = InstallTemplateBodyWire { space_id };
    let res: InstallTemplateResponseWire = client
        .send_json("POST", &path, Some(&body), DEFAULT_TIMEOUT_SECS)
        .await?;
    let workflow_json =
        serde_json::to_string(&res.workflow).map_err(|e| ApiTransportError::Decoding {
            message: e.to_string(),
        })?;
    Ok(ApiInstallTemplateResponse {
        workflow_json,
        trigger: res.trigger,
    })
}

// MARK: - SkillProposals & ActiveSkills DTOs

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiSkillProposal {
    pub id: String,
    pub workspace_id: String,
    #[serde(default)]
    pub chat_id: Option<String>,
    pub kind: String,
    pub scope: String,
    pub target_id: String,
    #[serde(default)]
    pub project_key: Option<String>,
    pub name: String,
    pub description: String,
    pub body: String,
    pub rationale: String,
    #[serde(default)]
    pub replaces_skill: Option<String>,
    pub guard_status: String,
    #[serde(default)]
    pub guard_findings: Vec<String>,
    pub resolved_skill_count: i32,
    pub max_skills: i32,
    pub status: String,
    #[serde(default)]
    pub source_kind: Option<String>,
    #[serde(default)]
    pub evidence_summary: Option<String>,
    #[serde(default)]
    pub model_used: Option<String>,
    #[serde(default)]
    pub reject_reason: Option<String>,
    pub created_at: String,
    #[serde(default)]
    pub resolved_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiSkillMiningPayload {
    #[serde(default)]
    pub trigger_summary: Option<String>,
    #[serde(default)]
    pub failure_context: Option<String>,
    #[serde(default)]
    pub user_correction: Option<String>,
    #[serde(default)]
    pub resolution_summary: Option<String>,
    #[serde(default)]
    pub changed_files: Option<Vec<String>>,
    #[serde(default)]
    pub chat_title: Option<String>,
    #[serde(default)]
    pub space_name: Option<String>,
    #[serde(default)]
    pub persona_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiSkillMiningJob {
    pub id: String,
    pub workspace_id: String,
    #[serde(default)]
    pub chat_id: Option<String>,
    #[serde(default)]
    pub run_id: Option<String>,
    #[serde(default)]
    pub turn_id: Option<String>,
    #[serde(default)]
    pub persona_id: Option<String>,
    #[serde(default)]
    pub space_id: Option<String>,
    #[serde(default)]
    pub harness: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub local_only: Option<bool>,
    pub source_kind: String,
    pub source_event_id: String,
    pub status: String,
    #[serde(default)]
    pub skip_reason: Option<String>,
    #[serde(default)]
    pub proposal_id: Option<String>,
    #[serde(default)]
    pub payload: Option<ApiSkillMiningPayload>,
    pub run_after: String,
    pub attempts: i32,
    #[serde(default)]
    pub last_error: Option<String>,
    pub created_at: String,
    #[serde(default)]
    pub started_at: Option<String>,
    #[serde(default)]
    pub finished_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiSkillMiningTriggerResponse {
    pub job: ApiSkillMiningJob,
    pub created: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiSkillCuratorInput {
    pub name: String,
    pub description: String,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiActiveSkill {
    pub id: String,
    pub workspace_id: String,
    pub scope: String,
    pub target_id: String,
    pub name: String,
    pub description: String,
    pub body: String,
    pub enabled: bool,
    #[serde(default)]
    pub source_proposal_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ApiActiveSkillDisableResponse {
    pub disabled: bool,
    pub id: String,
}

#[derive(Deserialize)]
struct SkillProposalListResponseWire {
    proposals: Vec<ApiSkillProposal>,
}

#[derive(Deserialize)]
struct SkillProposalResolveResponseWire {
    proposal: ApiSkillProposal,
}

#[derive(Deserialize)]
struct ActiveSkillListResponseWire {
    skills: Vec<ApiActiveSkill>,
}

#[derive(Deserialize)]
struct SkillMiningJobListResponseWire {
    jobs: Vec<ApiSkillMiningJob>,
}

#[derive(Serialize)]
struct RejectProposalBodyWire {
    reason: String,
}

#[derive(Serialize)]
struct CuratorPassBodyWire {
    scope: String,
    target_id: String,
    skills: Vec<ApiSkillCuratorInput>,
}

#[derive(Serialize)]
struct TriggerMiningBodyWire {
    chat_id: String,
    note: String,
}

// MARK: - SkillProposals & ActiveSkills Endpoints

#[uniffi::export]
pub async fn api_skill_proposals_list(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    status: String,
) -> Result<Vec<ApiSkillProposal>, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = append_query_params("/api/v1/skill-proposals", &[("status", status)]);
    let res: SkillProposalListResponseWire = client.get_json(&path, DEFAULT_TIMEOUT_SECS).await?;
    Ok(res.proposals)
}

#[uniffi::export]
pub async fn api_skill_proposals_approve(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<ApiSkillProposal, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/skill-proposals/{}/approve",
        percent_encode_component(&id)
    );
    let res: SkillProposalResolveResponseWire = client
        .send_json::<(), _>("POST", &path, None, DEFAULT_TIMEOUT_SECS)
        .await?;
    Ok(res.proposal)
}

#[uniffi::export]
pub async fn api_skill_proposals_reject(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
    reason: Option<String>,
) -> Result<ApiSkillProposal, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!(
        "/api/v1/skill-proposals/{}/reject",
        percent_encode_component(&id)
    );
    let body = reason
        .filter(|r| !r.trim().is_empty())
        .map(|r| RejectProposalBodyWire { reason: r });
    let res: SkillProposalResolveResponseWire = client
        .send_json("POST", &path, body.as_ref(), DEFAULT_TIMEOUT_SECS)
        .await?;
    Ok(res.proposal)
}

#[uniffi::export]
pub async fn api_skill_proposals_run_curator_pass(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    scope: String,
    target_id: String,
    skills: Vec<ApiSkillCuratorInput>,
) -> Result<Vec<ApiSkillProposal>, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let body = CuratorPassBodyWire {
        scope,
        target_id,
        skills,
    };
    let res: SkillProposalListResponseWire = client
        .send_json(
            "POST",
            "/api/v1/skill-proposals/curator-pass",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await?;
    Ok(res.proposals)
}

#[uniffi::export]
pub async fn api_active_skills_list(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    scope: Option<String>,
    target_id: Option<String>,
) -> Result<Vec<ApiActiveSkill>, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let mut params = Vec::new();
    if let Some(s) = scope {
        params.push(("scope", s));
    }
    if let Some(tid) = target_id {
        params.push(("target_id", tid));
    }
    let path = append_query_params("/api/v1/active-skills", &params);
    let res: ActiveSkillListResponseWire = client.get_json(&path, DEFAULT_TIMEOUT_SECS).await?;
    Ok(res.skills)
}

#[uniffi::export]
pub async fn api_active_skills_delete(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    id: String,
) -> Result<ApiActiveSkillDisableResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let path = format!("/api/v1/active-skills/{}", percent_encode_component(&id));
    client
        .send_json::<(), _>("DELETE", &path, None, DEFAULT_TIMEOUT_SECS)
        .await
}

#[uniffi::export]
pub async fn api_skill_mining_jobs_list(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    chat_id: Option<String>,
    limit: i32,
) -> Result<Vec<ApiSkillMiningJob>, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let mut params = Vec::new();
    if let Some(cid) = chat_id {
        params.push(("chat_id", cid));
    }
    params.push(("limit", limit.to_string()));
    let path = append_query_params("/api/v1/skill-mining-jobs", &params);
    let res: SkillMiningJobListResponseWire = client.get_json(&path, DEFAULT_TIMEOUT_SECS).await?;
    Ok(res.jobs)
}

#[uniffi::export]
pub async fn api_skill_mining_trigger(
    config: ApiSessionConfig,
    transport: Arc<dyn ApiHttpTransport>,
    chat_id: String,
    note: String,
) -> Result<ApiSkillMiningTriggerResponse, ApiTransportError> {
    let client = ApiTransportClient::from_config(config, transport);
    let body = TriggerMiningBodyWire { chat_id, note };
    client
        .send_json(
            "POST",
            "/api/v1/skill-mining-jobs/trigger",
            Some(&body),
            DEFAULT_TIMEOUT_SECS,
        )
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::ApiAuthMethod;
    use crate::transport::{ApiHttpRequest, ApiHttpResponse};
    use std::future::Future;
    use std::sync::Mutex;

    struct FakeTransport {
        last_request: Mutex<Option<ApiHttpRequest>>,
        response: ApiHttpResponse,
    }

    impl FakeTransport {
        fn ok_json(body: &[u8]) -> Arc<Self> {
            Arc::new(Self {
                last_request: Mutex::new(None),
                response: ApiHttpResponse {
                    status_code: 200,
                    body: body.to_vec(),
                },
            })
        }

        fn captured(&self) -> ApiHttpRequest {
            self.last_request
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
                .expect("expected captured request")
        }
    }

    #[async_trait::async_trait]
    impl ApiHttpTransport for FakeTransport {
        async fn execute(
            &self,
            request: ApiHttpRequest,
        ) -> Result<ApiHttpResponse, ApiTransportError> {
            *self.last_request.lock().unwrap_or_else(|e| e.into_inner()) = Some(request);
            Ok(self.response.clone())
        }
    }

    fn poll_ready<F: Future>(fut: F) -> F::Output {
        let waker = std::task::Waker::noop();
        let mut cx = std::task::Context::from_waker(waker);
        let mut pinned = Box::pin(fut);
        match pinned.as_mut().poll(&mut cx) {
            std::task::Poll::Ready(out) => out,
            std::task::Poll::Pending => panic!("expected immediate completion"),
        }
    }

    fn test_config() -> ApiSessionConfig {
        ApiSessionConfig {
            base_url: "http://127.0.0.1:8080".to_string(),
            auth: Some(ApiAuthMethod::Bearer {
                token: "tok-test".to_string(),
            }),
        }
    }

    #[test]
    fn automations_list_triggers_decodes_and_builds_url() {
        let fake = FakeTransport::ok_json(
            br#"{"triggers":[{"id":"tr-1","workflow_id":"wf-1","name":"On PR","kind":"github.pr","enabled":true}]}"#,
        );
        let triggers = poll_ready(api_automations_list_triggers(test_config(), fake.clone()))
            .expect("list triggers");
        assert_eq!(triggers.len(), 1);
        assert_eq!(triggers[0].id, "tr-1");
        assert_eq!(triggers[0].max_runs_per_hour, 20);
        let req = fake.captured();
        assert_eq!(req.method, "GET");
        assert_eq!(req.url, "http://127.0.0.1:8080/api/v1/automations/triggers");
    }

    #[test]
    fn automations_delete_and_rotate_escape_id() {
        let fake = FakeTransport::ok_json(b"");
        poll_ready(api_automations_delete_trigger(
            test_config(),
            fake.clone(),
            "tr/1".to_string(),
        ))
        .expect("delete trigger");
        let req = fake.captured();
        assert_eq!(req.method, "DELETE");
        assert_eq!(
            req.url,
            "http://127.0.0.1:8080/api/v1/automations/triggers/tr%2F1"
        );

        let fake_rot =
            FakeTransport::ok_json(br#"{"trigger":{"id":"tr/1"},"webhook_secret":"sec-99"}"#);
        let res = poll_ready(api_automations_rotate_secret(
            test_config(),
            fake_rot.clone(),
            "tr/1".to_string(),
        ))
        .expect("rotate secret");
        assert_eq!(res.webhook_secret.as_deref(), Some("sec-99"));
        assert_eq!(
            fake_rot.captured().url,
            "http://127.0.0.1:8080/api/v1/automations/triggers/tr%2F1/rotate-secret"
        );
    }

    #[test]
    fn automations_list_events_omits_empty_trigger_id() {
        let fake = FakeTransport::ok_json(br#"{"events":[{"id":"ev-1","status":"fired"}]}"#);
        let events = poll_ready(api_automations_list_events(
            test_config(),
            fake.clone(),
            Some(String::new()),
            60,
        ))
        .expect("list events");
        assert_eq!(events.len(), 1);
        assert_eq!(
            fake.captured().url,
            "http://127.0.0.1:8080/api/v1/automations/events?limit=60"
        );
    }

    #[test]
    fn skill_proposals_list_approve_reject_and_trigger_mining() {
        let proposal_json = r#"{
            "id":"sp/1","workspace_id":"ws-1","kind":"create","scope":"space",
            "target_id":"s-1","name":"rust-fmt","description":"desc","body":"body",
            "rationale":"rat","guard_status":"clean","guard_findings":[],
            "resolved_skill_count":1,"max_skills":10,"status":"pending","created_at":"2026-01-01T00:00:00Z"
        }"#;

        let fake_list =
            FakeTransport::ok_json(format!(r#"{{"proposals":[{proposal_json}]}}"#).as_bytes());
        let list = poll_ready(api_skill_proposals_list(
            test_config(),
            fake_list.clone(),
            "pending+review&all".to_string(),
        ))
        .expect("list proposals");
        assert_eq!(list.len(), 1);
        assert_eq!(
            fake_list.captured().url,
            "http://127.0.0.1:8080/api/v1/skill-proposals?status=pending%2Breview%26all"
        );

        let fake_approve =
            FakeTransport::ok_json(format!(r#"{{"proposal":{proposal_json}}}"#).as_bytes());
        let approved = poll_ready(api_skill_proposals_approve(
            test_config(),
            fake_approve.clone(),
            "sp/1".to_string(),
        ))
        .expect("approve proposal");
        assert_eq!(approved.id, "sp/1");
        assert_eq!(
            fake_approve.captured().url,
            "http://127.0.0.1:8080/api/v1/skill-proposals/sp%2F1/approve"
        );

        let fake_reject =
            FakeTransport::ok_json(format!(r#"{{"proposal":{proposal_json}}}"#).as_bytes());
        let _ = poll_ready(api_skill_proposals_reject(
            test_config(),
            fake_reject.clone(),
            "sp/2".to_string(),
            Some("   ".to_string()),
        ))
        .expect("reject proposal");
        assert!(fake_reject.captured().body.is_none());
        assert_eq!(
            fake_reject.captured().url,
            "http://127.0.0.1:8080/api/v1/skill-proposals/sp%2F2/reject"
        );

        let fake_mining = FakeTransport::ok_json(
            br#"{"job":{"id":"job-1","workspace_id":"ws-1","source_kind":"manual","source_event_id":"ev-1","status":"queued","run_after":"2026-01-01T00:00:00Z","attempts":0,"created_at":"2026-01-01T00:00:00Z"},"created":true}"#,
        );
        let triggered = poll_ready(api_skill_mining_trigger(
            test_config(),
            fake_mining.clone(),
            "chat-1".to_string(),
            "check".to_string(),
        ))
        .expect("trigger mining");
        assert!(triggered.created);
        assert_eq!(triggered.job.id, "job-1");
        assert_eq!(
            fake_mining.captured().url,
            "http://127.0.0.1:8080/api/v1/skill-mining-jobs/trigger"
        );
    }
}
