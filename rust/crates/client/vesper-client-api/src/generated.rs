//! Build-time generated OpenAPI 3.0.3 schemas and operations from `api/openapi.yaml`.

#[allow(dead_code, clippy::all, non_camel_case_types, non_snake_case)]
pub mod schemas {
    include!(concat!(env!("OUT_DIR"), "/openapi_schemas.rs"));
}

#[allow(dead_code, clippy::all, non_camel_case_types, non_snake_case)]
pub mod operations {
    include!(concat!(env!("OUT_DIR"), "/openapi_operations.rs"));
}

#[allow(dead_code, clippy::all, non_camel_case_types, non_snake_case)]
pub mod domain_schemas {
    include!(concat!(env!("OUT_DIR"), "/domain_api_schemas.rs"));
}

/// Summary of the OpenAPI contract compiled into `vesper-client`.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ApiOpenApiSummary {
    pub spec_version: String,
    pub schema_count: u32,
    pub operation_count: u32,
}

/// Returns metadata about the build-time generated OpenAPI schemas and operations.
#[uniffi::export]
pub fn api_openapi_summary() -> ApiOpenApiSummary {
    ApiOpenApiSummary {
        spec_version: operations::OPENAPI_SPEC_VERSION.to_string(),
        schema_count: operations::SCHEMA_COUNT as u32,
        operation_count: operations::OPERATION_COUNT as u32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use operations::{ApiOperationId, OPERATIONS, build_operation_path, find_operation};
    use schemas::{ChatMessage, ChatSession, Error as ApiSpecError, InboxItem, Run};

    #[test]
    fn openapi_summary_reports_hundreds_of_schemas_and_operations() {
        let summary = api_openapi_summary();
        assert_eq!(summary.spec_version, "0.2.0");
        assert!(
            summary.schema_count >= 100,
            "expected >= 100 schemas, got {}",
            summary.schema_count
        );
        assert!(
            summary.operation_count >= 100,
            "expected >= 100 operations, got {}",
            summary.operation_count
        );
        assert_eq!(OPERATIONS.len(), summary.operation_count as usize);
    }

    #[test]
    fn operations_table_lookup_and_path_builder() {
        let list_inbox = find_operation("listInbox").expect("listInbox operation must exist");
        assert_eq!(list_inbox.method, "GET");
        assert_eq!(list_inbox.path_template, "/inbox");
        assert!(list_inbox.requires_auth);
        assert_eq!(ApiOperationId::ListInbox.spec(), list_inbox);
        assert_eq!(ApiOperationId::ListInbox.as_str(), "listInbox");

        let health = OPERATIONS
            .iter()
            .find(|op| op.path_template == "/health")
            .expect("/health operation must exist");
        assert_eq!(health.method, "GET");
        assert!(!health.requires_auth);

        assert_eq!(
            build_operation_path("/artifacts/{id}", &[("id", "ART-1/../x y")], &[]),
            "/api/v1/artifacts/ART-1%2F..%2Fx%20y"
        );
        assert_eq!(
            build_operation_path("/artifacts", &[], &[("type", "spec"), ("q", "a+b c&d")],),
            "/api/v1/artifacts?type=spec&q=a%2Bb%20c%26d"
        );
        assert_eq!(
            build_operation_path("/api/v1/inbox", &[], &[]),
            "/api/v1/inbox"
        );
    }

    #[test]
    fn domain_schemas_generate_and_round_trip_serde() {
        const {
            assert!(domain_schemas::DOMAIN_STRUCT_COUNT >= 400);
            assert!(domain_schemas::DOMAIN_ENUM_COUNT >= 35);
        }
        let ev: domain_schemas::CalendarEvent = serde_json::from_str(
            r#"{"id":"ev-1","source_id":"src-1","title":"Standup","all_day":false}"#,
        )
        .expect("deserialize CalendarEvent");
        assert_eq!(ev.id, "ev-1");
        assert_eq!(ev.source_id.as_deref(), Some("src-1"));
        assert_eq!(ev.title, "Standup");
    }

    #[test]
    fn core_openapi_schemas_round_trip_serde() {
        let err_json = r#"{"code":"validation","field":"title","message":"Title is required"}"#;
        let err: ApiSpecError = serde_json::from_str(err_json).expect("Error decode");
        assert_eq!(err.message, "Title is required");
        assert_eq!(err.field.as_deref(), Some("title"));
        let err_rt: ApiSpecError =
            serde_json::from_str(&serde_json::to_string(&err).unwrap()).unwrap();
        assert_eq!(err_rt.message, err.message);

        // Unknown enum value preserves raw string on round-trip
        let unknown_err_json = r#"{"code":"future_code_v99","message":"boom"}"#;
        let unknown_err: ApiSpecError = serde_json::from_str(unknown_err_json).unwrap();
        assert_eq!(unknown_err.code.as_str(), "future_code_v99");
        assert_eq!(
            serde_json::to_value(&unknown_err).unwrap()["code"],
            "future_code_v99"
        );

        let inbox_json = r#"{
            "id": "inb-1",
            "kind": "approval",
            "title": "Approve PR",
            "summary": "Ready for review",
            "href": "/runs/run-1",
            "needs_you": true,
            "read": false,
            "resolved": false,
            "created_at": "2026-12-07T00:00:00Z"
        }"#;
        let inbox: InboxItem = serde_json::from_str(inbox_json).expect("InboxItem decode");
        assert_eq!(inbox.id, "inb-1");
        assert!(inbox.needs_you);
        let inbox_rt: InboxItem =
            serde_json::from_str(&serde_json::to_string(&inbox).unwrap()).unwrap();
        assert_eq!(inbox_rt.title, "Approve PR");

        // Run with null arrays (`null` -> empty Vec)
        let run_json = r#"{
            "id": "run-1",
            "agent": {"id": "ag-1", "name": "Dev", "handle": "dev", "color_index": 0},
            "mode": "autonomous",
            "purpose": "chat",
            "state": "running",
            "harness": "claude",
            "model": "claude-sonnet-4",
            "started_at": "2026-12-07T00:00:00Z",
            "input_tokens": 100,
            "output_tokens": 50,
            "tool_calls": 2,
            "cost_usd": 0.01,
            "plan": null,
            "scopes": null
        }"#;
        let run: Run = serde_json::from_str(run_json).expect("Run decode");
        assert_eq!(run.id, "run-1");
        assert!(run.plan.is_empty());
        assert!(run.scopes.is_empty());
        let run_rt: Run = serde_json::from_str(&serde_json::to_string(&run).unwrap()).unwrap();
        assert_eq!(run_rt.model, "claude-sonnet-4");

        // ChatSession & ChatMessage default + round-trip
        let session = ChatSession {
            id: "chat-1".to_string(),
            title: "Architecture".to_string(),
            model: "claude-sonnet-4".to_string(),
            revision: 3,
            ..Default::default()
        };
        let session_rt: ChatSession =
            serde_json::from_str(&serde_json::to_string(&session).unwrap()).unwrap();
        assert_eq!(session_rt.id, "chat-1");
        assert_eq!(session_rt.title, "Architecture");
        assert_eq!(session_rt.revision, 3);

        let msg = ChatMessage {
            id: "msg-1".to_string(),
            body_md: "Hello from Rust".to_string(),
            ..Default::default()
        };
        let msg_rt: ChatMessage =
            serde_json::from_str(&serde_json::to_string(&msg).unwrap()).unwrap();
        assert_eq!(msg_rt.id, "msg-1");
        assert_eq!(msg_rt.body_md, "Hello from Rust");
    }

    /// `x-vesper-rust-owned` schemas become UniFFI types but must read and write the same JSON
    /// the plain serde structs did: open enums keep unknown values, null arrays decode empty,
    /// absent optionals stay absent, and integers stay plain numbers.
    #[test]
    fn rust_owned_schemas_keep_their_json() {
        use super::domain_schemas::DomainInt;
        use schemas::{CostDay, ScheduledRun, ScheduledRunState, ScheduledRunTrigger};

        let run_json = r#"{"id":"r1","trigger":"catchup","state":"paused_v2","summary":"","error":"","cost_micros":1200,"started_at":"2026-12-07T00:00:00Z"}"#;
        let run: ScheduledRun = serde_json::from_str(run_json).expect("ScheduledRun decode");
        assert_eq!(run.trigger, ScheduledRunTrigger::Catchup);
        assert_eq!(
            run.state,
            ScheduledRunState::Unknown("paused_v2".to_string())
        );
        assert_eq!(run.cost_micros, DomainInt(1200));
        assert_eq!(run.finished_at, None);
        let reencoded: serde_json::Value = serde_json::to_value(&run).unwrap();
        assert_eq!(
            reencoded,
            serde_json::from_str::<serde_json::Value>(run_json).unwrap()
        );

        let day: CostDay = serde_json::from_str(
            r#"{"date":"2026-12-07","runs":2,"cost_micros":5,"agents":null,"models":[{"key":"claude/opus","cost_micros":5}]}"#,
        )
        .expect("CostDay decode");
        assert!(day.agents.is_empty());
        assert_eq!(day.models[0].cost_micros, DomainInt(5));

        let inbox: InboxItem = serde_json::from_str(
            r#"{"id":"i1","kind":"vm_dep_approval","title":"","summary":"","href":"","created_at":"","resolved":false,"read":false,"needs_you":true,"agent":{"id":"a","name":"Dev","handle":"dev","color_index":3}}"#,
        )
        .expect("InboxItem decode");
        assert_eq!(inbox.kind.as_str(), "vm_dep_approval");
        assert_eq!(inbox.agent.map(|a| a.color_index), Some(DomainInt(3)));
    }
}
