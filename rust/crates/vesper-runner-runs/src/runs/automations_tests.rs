//! Tests of `automations.rs`: event triggers (dedup, rate limit, loop guard,
//! webhooks and templates) and causation depth with untrusted propagation. The
//! workflow engine they run through is a stand-in ([`FakeWorkflows`]); its own
//! tests belong to `workflow.rs`.

use std::sync::{Arc, Mutex};

use vesper_db::testdb;

use super::*;
use crate::runs::chat::ChatInput;
use crate::store::chat as qc;

/// Stands in for the workflow engine: workflows are plain rows, `advance`
/// just records the run.
#[derive(Default)]
struct FakeWorkflows {
    pool: Option<sqlx::PgPool>,
    advanced: Mutex<Vec<(Uuid, Uuid)>>,
    started: Mutex<Vec<(Uuid, String)>>,
}

const WF_COLS: &str = "id, workspace_id, user_id, name, description, draft, published, published_version, created_at, updated_at";

impl FakeWorkflows {
    fn pool(&self) -> &sqlx::PgPool {
        self.pool.as_ref().unwrap()
    }
}

impl WorkflowLauncher for FakeWorkflows {
    fn advance(&self, chat_id: Uuid, run_id: Uuid) -> BoxFuture<'_, Result<(), AppError>> {
        self.advanced.lock().unwrap().push((chat_id, run_id));
        Box::pin(async { Ok(()) })
    }

    fn create_workflow<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        name: &'a str,
        description: &'a str,
    ) -> BoxFuture<'a, Result<Workflow, AppError>> {
        Box::pin(async move {
            sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "INSERT INTO workflows (workspace_id, user_id, name, description, draft) VALUES ($1, $2, $3, $4, '{{\"nodes\":[],\"edges\":[]}}') RETURNING {WF_COLS}"
            )))
            .bind(ws)
            .bind(user)
            .bind(name)
            .bind(description)
            .fetch_one(self.pool())
            .await
            .map_err(db)
        })
    }

    fn save_workflow_graph<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        graph: &'a Value,
    ) -> BoxFuture<'a, Result<Workflow, AppError>> {
        Box::pin(async move {
            sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "UPDATE workflows SET draft = $4 WHERE id = $1 AND workspace_id = $2 AND user_id = $3 RETURNING {WF_COLS}"
            )))
            .bind(id)
            .bind(ws)
            .bind(user)
            .bind(graph)
            .fetch_one(self.pool())
            .await
            .map_err(db)
        })
    }

    fn publish_workflow(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
    ) -> BoxFuture<'_, Result<Workflow, AppError>> {
        Box::pin(async move {
            sqlx::query_as(sqlx::AssertSqlSafe(format!(
                "UPDATE workflows SET published = draft, published_version = published_version + 1 WHERE id = $1 AND workspace_id = $2 AND user_id = $3 RETURNING {WF_COLS}"
            )))
            .bind(id)
            .bind(ws)
            .bind(user)
            .fetch_one(self.pool())
            .await
            .map_err(db)
        })
    }

    fn start_workflow<'a>(
        &'a self,
        ws: Uuid,
        user: Uuid,
        chat_id: Uuid,
        workflow_id: Uuid,
        input: &'a str,
    ) -> BoxFuture<'a, Result<WorkflowRun, AppError>> {
        self.started
            .lock()
            .unwrap()
            .push((workflow_id, input.to_owned()));
        Box::pin(async move {
            let wf = qw::get_workflow(self.pool(), workflow_id, ws, user)
                .await
                .map_err(db)?
                .ok_or_else(AppError::not_found)?;
            qw::create_triggered_workflow_run(
                self.pool(),
                &CreateTriggeredWorkflowRunParams {
                    workspace_id: ws,
                    user_id: user,
                    chat_id,
                    workflow_id: Some(workflow_id),
                    message_id: None,
                    name: wf.name,
                    version: wf.published_version,
                    graph: wf.published.unwrap_or(Value::Null),
                    input: input.to_owned(),
                    trigger_id: None,
                    origin_workflow_run_id: None,
                    causation_depth: 0,
                    untrusted_input: false,
                },
            )
            .await
            .map_err(db)?
            .ok_or_else(AppError::not_found)
        })
    }
}

struct Env {
    svc: Service,
    wf: Arc<FakeWorkflows>,
    ws: Uuid,
    user: Uuid,
    _db: testdb::TestDb,
}

async fn env() -> Option<Env> {
    let db = match testdb::new().await {
        Ok(db) => db,
        Err(e) if e.is_skip() => return None,
        Err(e) => panic!("{e}"),
    };
    let pool = db.pool.clone();
    vesper_db::seed::run(&pool, &vesper_db::seed::Options::default(), |p| {
        Ok::<_, std::convert::Infallible>(p.to_string())
    })
    .await
    .unwrap();
    let me = vesper_db::identity::get_local_user(&pool)
        .await
        .unwrap()
        .unwrap();
    let wf = Arc::new(FakeWorkflows {
        pool: Some(pool.clone()),
        ..FakeWorkflows::default()
    });
    let mut svc = Service::new(pool);
    svc.workflow_launcher = Some(wf.clone());
    Some(Env {
        svc,
        wf,
        ws: me.workspace_id,
        user: me.id,
        _db: db,
    })
}

impl Env {
    /// A published workflow with a one-node graph.
    async fn published_workflow(&self, name: &str) -> Workflow {
        let l = self.wf.clone();
        let wf = l
            .create_workflow(self.ws, self.user, name, "test")
            .await
            .unwrap();
        let g = json!({"nodes": [{"id": "trigger", "type": "trigger", "title": "T", "config": {}}], "edges": []});
        l.save_workflow_graph(self.ws, self.user, wf.id, &g)
            .await
            .unwrap();
        l.publish_workflow(self.ws, self.user, wf.id).await.unwrap()
    }

    async fn trigger(
        &self,
        wf: Uuid,
        name: &str,
        kind: &str,
        filter: &[(&str, &str)],
        cooldown: i32,
    ) -> (WorkflowTriggerView, String) {
        self.svc
            .create_trigger(
                self.ws,
                self.user,
                TriggerCreateInput {
                    workflow_id: wf,
                    name: name.to_owned(),
                    kind: kind.to_owned(),
                    filter: Some(filter_of(filter)),
                    cooldown_seconds: Some(cooldown),
                    ..TriggerCreateInput::default()
                },
            )
            .await
            .unwrap()
    }

    fn event(&self, kind: &str, dedup: &str, payload: Value) -> AutomationEventInput {
        AutomationEventInput {
            workspace_id: self.ws,
            user_id: Some(self.user),
            kind: kind.to_owned(),
            dedup_key: dedup.to_owned(),
            payload: payload.as_object().cloned(),
            ..AutomationEventInput::default()
        }
    }
}

fn payload(v: Value) -> Option<Map<String, Value>> {
    v.as_object().cloned()
}

fn matches(kind: &str, filter: &[(&str, &str)], p: Value) -> (bool, String) {
    matches_trigger_filter(kind, &filter_of(filter), p.as_object())
}

#[test]
fn filters_match_per_kind() {
    // No filter always matches.
    assert_eq!(
        matches(TRIGGER_WEBHOOK, &[], json!({})),
        (true, "No filters configured".into())
    );

    // recording_finished: duration in seconds or milliseconds, title, source.
    let f = [("min_duration_sec", "60"), ("title_contains", " sync ")];
    assert_eq!(
        matches(
            TRIGGER_RECORDING_FINISHED,
            &f,
            json!({"duration_sec": 1800, "title": "Weekly Sync"})
        ),
        (true, "Matched".into())
    );
    assert_eq!(
        matches(
            TRIGGER_RECORDING_FINISHED,
            &f,
            json!({"duration_ms": 30000, "title": "Weekly Sync"})
        ),
        (false, "Recording duration 30s is below minimum 60s".into())
    );
    assert_eq!(
        matches(
            TRIGGER_RECORDING_FINISHED,
            &f,
            json!({"duration_sec": "90", "title": "Standup"})
        )
        .1,
        "Recording title \"Standup\" does not contain \"sync\""
    );
    assert_eq!(
        matches(
            TRIGGER_RECORDING_FINISHED,
            &[("source_kind", "Meeting")],
            json!({"source_kind": "voice"})
        )
        .1,
        "Recording source_kind \"voice\" != \"Meeting\""
    );

    // calendar kinds.
    let cal = [
        ("calendar_name", "work"),
        ("title_contains", "design"),
        ("attendee_contains", "julia"),
    ];
    assert!(
        matches(
            TRIGGER_CALENDAR_UPCOMING,
            &cal,
            json!({"calendar_name": "Work", "title": "Design Review", "attendees": "Julia, Liam"})
        )
        .0
    );
    assert_eq!(
        matches(
            TRIGGER_CALENDAR_ENDED,
            &cal,
            json!({"calendar_name": "Work", "title": "Design Review", "attendees": "Sam"})
        )
        .1,
        "Attendees do not match \"julia\""
    );

    // mail_matched: folder matches either side, sender searches both fields.
    let mail = [("folder", "receipts"), ("sender", "airline")];
    assert!(
        matches(
            TRIGGER_MAIL_MATCHED,
            &mail,
            json!({"target_folder": "Receipts", "from_name": "Airline Receipts"})
        )
        .0
    );
    assert_eq!(
        matches(
            TRIGGER_MAIL_MATCHED,
            &mail,
            json!({"source_folder": "INBOX", "target_folder": "Spam"})
        )
        .1,
        "Mail folder \"INBOX\"/\"Spam\" does not match \"receipts\""
    );
    assert_eq!(
        matches(
            TRIGGER_MAIL_MATCHED,
            &[("action", "move")],
            json!({"action": "archive"})
        )
        .1,
        "Triage action \"archive\" != \"move\""
    );

    // pr_event.
    assert!(
        matches(
            TRIGGER_PR_EVENT,
            &[("event_type", "CI_FAILED"), ("repo_contains", "vesper")],
            json!({"event_type": "ci_failed", "repo": "liamphmurphy/vesper"})
        )
        .0
    );
    assert_eq!(
        matches(
            TRIGGER_PR_EVENT,
            &[("repo_contains", "x")],
            json!({"repo": "a/b"})
        )
        .1,
        "Repo \"a/b\" does not contain \"x\""
    );

    // knowledge_updated: the prefix is a folder, not a string prefix.
    let k = [("folder_prefix", "/Projects/")];
    assert!(
        matches(
            TRIGGER_KNOWLEDGE_UPDATED,
            &k,
            json!({"path": "projects/Vesper"})
        )
        .0
    );
    assert!(matches(TRIGGER_KNOWLEDGE_UPDATED, &k, json!({"path": "/Projects"})).0);
    assert_eq!(
        matches(
            TRIGGER_KNOWLEDGE_UPDATED,
            &k,
            json!({"path": "ProjectsX/a"})
        )
        .1,
        "Page path \"ProjectsX/a\" is outside \"Projects\""
    );
    assert_eq!(
        matches(
            TRIGGER_KNOWLEDGE_UPDATED,
            &[("tag", "roadmap")],
            json!({"tags": "misc"})
        )
        .1,
        "Page tags do not contain \"roadmap\""
    );

    // webhook; an unknown kind ignores its filter.
    assert_eq!(
        matches(
            TRIGGER_WEBHOOK,
            &[("event_type", "deploy")],
            json!({"event_type": "other"})
        )
        .1,
        "Webhook event_type \"other\" != \"deploy\""
    );
    assert_eq!(
        matches("custom", &[("x", "y")], json!({})),
        (true, "Matched".into())
    );
}

#[test]
fn go_formatting_of_payload_values() {
    assert_eq!(go_sprint(&json!(1800)), "1800");
    assert_eq!(go_sprint(&json!(1.5)), "1.5");
    assert_eq!(go_sprint(&json!(2.0)), "2");
    assert_eq!(go_sprint(&json!(true)), "true");
    assert_eq!(go_sprint(&json!(["a", 1])), "[a 1]");
    assert_eq!(go_sprint(&json!({"b": 1, "a": "x"})), "map[a:x b:1]");
    assert_eq!(payload_int(Some(&json!(12.9))), 12);
    assert_eq!(payload_int(Some(&json!(" 7 "))), 7);
    assert_eq!(payload_int(Some(&json!(true))), 0);
    assert_eq!(payload_int(None), 0);
}

#[test]
fn trigger_input_lists_the_payload_like_go() {
    let ev = AutomationEventInput {
        kind: "webhook".into(),
        summary: "  Hello  ".into(),
        payload: payload(json!({"b": "<x>", "a": 1})),
        ..AutomationEventInput::default()
    };
    assert_eq!(
        format_trigger_workflow_input("Hook", &ev),
        "Trigger: Hook (webhook)\nSummary: Hello\n\nEvent payload (JSON):\n```json\n{\n  \"a\": 1,\n  \"b\": \"\\u003cx\\u003e\"\n}\n```\n"
    );
    let bare = AutomationEventInput {
        kind: "webhook".into(),
        ..AutomationEventInput::default()
    };
    assert_eq!(
        format_trigger_workflow_input("Hook", &bare),
        "Trigger: Hook (webhook)\n"
    );
}

#[test]
fn webhook_secrets_verify_in_constant_time_form() {
    let (plain, hash) = mint_webhook_secret();
    assert!(plain.starts_with("vesper_wh_"));
    assert_eq!(plain.len(), "vesper_wh_".len() + 48);
    assert_eq!(hash.len(), 64);
    assert!(verify_webhook_secret(&plain, &hash));
    assert!(verify_webhook_secret(&format!("  {plain}\n"), &hash));
    assert!(!verify_webhook_secret("wrong", &hash));
    assert!(!verify_webhook_secret("", &hash));
    assert!(!verify_webhook_secret(&plain, ""));
    assert_ne!(plain, mint_webhook_secret().0);
}

#[test]
fn filter_maps_are_cleaned_and_read_back() {
    let raw: BTreeMap<String, String> = [(" a ", " b "), ("", "x"), ("c", "  ")]
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    assert_eq!(clean_string_map(Some(&raw)), filter_of(&[("a", "b")]));
    assert!(clean_string_map(None).is_empty());
    assert_eq!(
        parse_filter_map(&json!({"a": "b", "n": 3})),
        filter_of(&[("a", "b")])
    );
    assert!(parse_filter_map(&json!(null)).is_empty());
}

#[test]
fn templates_are_well_formed() {
    let templates = automation_templates();
    let slugs: Vec<&str> = templates.iter().map(|t| t.slug.as_str()).collect();
    assert_eq!(
        slugs,
        [
            "pre-meeting-brief",
            "post-meeting-followup",
            "receipt-and-travel-intake"
        ]
    );
    for t in &templates {
        assert!(AUTOMATION_TRIGGER_KINDS.contains(&t.trigger_kind.as_str()));
        let nodes = t.graph["nodes"].as_array().unwrap();
        let edges = t.graph["edges"].as_array().unwrap();
        let ids: Vec<&str> = nodes.iter().map(|n| n["id"].as_str().unwrap()).collect();
        assert_eq!(nodes[0]["type"], "trigger", "{}", t.slug);
        assert_eq!(
            nodes[0]["config"]["trigger_kind"], t.trigger_kind,
            "{}",
            t.slug
        );
        for e in edges {
            assert!(ids.contains(&e["from"].as_str().unwrap()), "{}", t.slug);
            assert!(ids.contains(&e["to"].as_str().unwrap()), "{}", t.slug);
        }
        let mut dedup = ids.clone();
        dedup.sort_unstable();
        dedup.dedup();
        assert_eq!(dedup.len(), ids.len(), "{}: unique node ids", t.slug);
    }
    // Zero coordinates and empty edge fields are omitted.
    let n = node("a", "chat", "A", 0.0, 5.0, json!({}));
    assert!(n.get("x").is_none());
    assert_eq!(n["y"], 5.0);
    assert_eq!(edge("a", "b", "", ""), json!({"from": "a", "to": "b"}));
}

#[tokio::test]
async fn causation_scope_keeps_the_higher_depth_and_taint() {
    assert!(automation_causation_from_context().is_none());
    let origin = Uuid::new_v4();
    with_automation_causation(
        AutomationCausation {
            depth: 2,
            origin_run_id: origin,
            untrusted: true,
        },
        async {
            with_automation_causation(
                AutomationCausation {
                    depth: 1,
                    ..AutomationCausation::default()
                },
                async {
                    let c = automation_causation_from_context().unwrap();
                    assert_eq!(c.depth, 2);
                    assert!(c.untrusted);
                    assert_eq!(c.origin_run_id, origin);
                },
            )
            .await;
        },
    )
    .await;
    assert!(automation_causation_from_context().is_none());

    let run = WorkflowRun {
        id: Uuid::new_v4(),
        workspace_id: Uuid::nil(),
        user_id: Uuid::nil(),
        chat_id: Uuid::nil(),
        workflow_id: None,
        message_id: None,
        name: String::new(),
        version: 1,
        graph: Value::Null,
        input: String::new(),
        state: "done".into(),
        revision_note: String::new(),
        error: String::new(),
        created_at: Utc::now(),
        finished_at: None,
        trigger_id: None,
        origin_workflow_run_id: None,
        causation_depth: 0,
        untrusted_input: true,
    };
    let c = automation_causation_for_run(&run);
    assert_eq!((c.depth, c.origin_run_id, c.untrusted), (1, run.id, true));
}

#[tokio::test]
async fn trigger_crud_validates_and_scopes_to_the_owner() {
    let Some(e) = env().await else { return };
    let wf = e.published_workflow("Event Logger").await;
    let (ws, user) = (e.ws, e.user);
    let base = TriggerCreateInput {
        workflow_id: wf.id,
        name: "Hook".into(),
        kind: TRIGGER_WEBHOOK.into(),
        ..TriggerCreateInput::default()
    };
    for (bad, field) in [
        (
            TriggerCreateInput {
                name: "  ".into(),
                ..base.clone()
            },
            "name",
        ),
        (
            TriggerCreateInput {
                name: "x".repeat(121),
                ..base.clone()
            },
            "name",
        ),
        (
            TriggerCreateInput {
                kind: "nope".into(),
                ..base.clone()
            },
            "kind",
        ),
        (
            TriggerCreateInput {
                workflow_id: Uuid::new_v4(),
                ..base.clone()
            },
            "workflow_id",
        ),
        (
            TriggerCreateInput {
                space_id: Some(Uuid::new_v4()),
                ..base.clone()
            },
            "space_id",
        ),
        (
            TriggerCreateInput {
                cooldown_seconds: Some(86401),
                ..base.clone()
            },
            "cooldown_seconds",
        ),
        (
            TriggerCreateInput {
                max_runs_per_hour: Some(0),
                ..base.clone()
            },
            "max_runs_per_hour",
        ),
    ] {
        match e.svc.create_trigger(ws, user, bad).await {
            Err(AppError::Invalid { field: f, .. }) => assert_eq!(f, field),
            other => panic!("{field}: {other:?}"),
        }
    }

    let (view, secret) = e
        .svc
        .create_trigger(
            ws,
            user,
            TriggerCreateInput {
                name: " Deploy Hook ".into(),
                filter: Some(filter_of(&[(" event_type ", " deploy "), ("empty", " ")])),
                ..base.clone()
            },
        )
        .await
        .unwrap();
    assert!(secret.starts_with("vesper_wh_"));
    assert_eq!(view.name, "Deploy Hook");
    assert_eq!(view.filter, filter_of(&[("event_type", "deploy")]));
    assert_eq!(
        (view.enabled, view.cooldown_seconds, view.max_runs_per_hour),
        (true, 60, 20)
    );
    assert!(view.has_webhook_secret);
    assert_eq!(
        view.webhook_path,
        format!("/api/v1/webhooks/triggers/{}", view.id)
    );
    assert_eq!(view.workflow_name, "Event Logger");
    assert_eq!(view.workflow_published_version, 1);

    // A non-webhook trigger has no secret.
    let (plain, no_secret) = e
        .svc
        .create_trigger(
            ws,
            user,
            TriggerCreateInput {
                name: "Cal".into(),
                kind: TRIGGER_CALENDAR_ENDED.into(),
                ..base.clone()
            },
        )
        .await
        .unwrap();
    assert!(no_secret.is_empty() && !plain.has_webhook_secret && plain.webhook_path.is_empty());

    assert_eq!(e.svc.list_triggers(ws, user).await.unwrap().len(), 2);
    assert_eq!(e.svc.get_trigger(ws, user, view.id).await.unwrap(), view);
    assert!(matches!(
        e.svc.get_trigger(ws, Uuid::new_v4(), view.id).await,
        Err(AppError::NotFound)
    ));

    // Update: partial changes keep the rest; validation applies.
    let upd = e
        .svc
        .update_trigger(
            ws,
            user,
            view.id,
            TriggerUpdateInput {
                name: Some("Renamed".into()),
                enabled: Some(false),
                cooldown_seconds: Some(0),
                filter: Some(filter_of(&[("event_type", "build")])),
                ..TriggerUpdateInput::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(upd.name, "Renamed");
    assert!(!upd.enabled);
    assert_eq!((upd.cooldown_seconds, upd.max_runs_per_hour), (0, 20));
    assert_eq!(upd.filter, filter_of(&[("event_type", "build")]));
    assert_eq!(upd.workflow_name, "Event Logger");
    assert!(matches!(
        e.svc
            .update_trigger(
                ws,
                user,
                view.id,
                TriggerUpdateInput {
                    max_runs_per_hour: Some(501),
                    ..TriggerUpdateInput::default()
                },
            )
            .await,
        Err(AppError::Invalid { .. })
    ));
    // A space can be set and cleared.
    let space = e.svc.create_space_for_test(ws, user).await;
    let with_space = e
        .svc
        .update_trigger(
            ws,
            user,
            view.id,
            TriggerUpdateInput {
                space_id: Some(space),
                ..TriggerUpdateInput::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(with_space.space_id, Some(space));
    let cleared = e
        .svc
        .update_trigger(
            ws,
            user,
            view.id,
            TriggerUpdateInput {
                clear_space: true,
                space_id: Some(space),
                ..TriggerUpdateInput::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(cleared.space_id, None);

    // Rotating issues a new secret; only webhooks have one.
    let (rotated, new_secret) = e
        .svc
        .rotate_trigger_secret(ws, user, view.id)
        .await
        .unwrap();
    assert_ne!(new_secret, secret);
    assert!(rotated.has_webhook_secret);
    assert!(matches!(
        e.svc.rotate_trigger_secret(ws, user, plain.id).await,
        Err(AppError::Conflict { .. })
    ));
    assert!(matches!(
        e.svc.rotate_trigger_secret(ws, user, Uuid::new_v4()).await,
        Err(AppError::NotFound)
    ));

    // Delete.
    e.svc.delete_trigger(ws, user, plain.id).await.unwrap();
    assert!(matches!(
        e.svc.delete_trigger(ws, user, plain.id).await,
        Err(AppError::NotFound)
    ));
    assert_eq!(e.svc.list_triggers(ws, user).await.unwrap().len(), 1);
}

impl Service {
    /// Creates a chat space owned by `user`, returning its id.
    async fn create_space_for_test(&self, ws: Uuid, user: Uuid) -> Uuid {
        sqlx::query_scalar(
            "INSERT INTO chat_spaces (workspace_id, user_id, name) VALUES ($1, $2, 'Test space') RETURNING id",
        )
        .bind(ws)
        .bind(user)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }
}

#[tokio::test]
async fn webhook_dry_run_dedup_and_loop_guard() {
    let Some(e) = env().await else { return };
    let wf = e.published_workflow("Event Logger").await;
    let (view, secret) = e
        .trigger(
            wf.id,
            "Deploy Hook",
            TRIGGER_WEBHOOK,
            &[("event_type", "deploy")],
            0,
        )
        .await;
    let (ws, user) = (e.ws, e.user);

    // A wrong secret is rejected, a disabled trigger is a conflict.
    assert!(matches!(
        e.svc
            .trigger_by_webhook(
                view.id,
                "wrong-secret",
                "k1",
                payload(json!({"event_type": "deploy"}))
            )
            .await,
        Err(AppError::Invalid { .. })
    ));
    assert!(matches!(
        e.svc
            .trigger_by_webhook(Uuid::new_v4(), &secret, "k1", None)
            .await,
        Err(AppError::Invalid { .. })
    ));

    // Dry run: a miss is logged as filtered, a hit as dry_run with no run.
    let miss = e
        .svc
        .test_trigger(
            ws,
            user,
            view.id,
            payload(json!({"event_type": "other"})),
            true,
        )
        .await
        .unwrap();
    assert!(!miss.matched && miss.dry_run && miss.status == "filtered");
    assert!(miss.event_id.is_some());
    let hit = e
        .svc
        .test_trigger(
            ws,
            user,
            view.id,
            payload(json!({"event_type": "deploy"})),
            true,
        )
        .await
        .unwrap();
    assert!(hit.matched && hit.status == "dry_run" && hit.workflow_run_id.is_none());
    assert!(
        hit.formatted_input
            .starts_with("Trigger: Deploy Hook (webhook)\n")
    );
    // A live miss logs nothing.
    let live_miss = e
        .svc
        .test_trigger(
            ws,
            user,
            view.id,
            payload(json!({"event_type": "other"})),
            false,
        )
        .await
        .unwrap();
    assert_eq!(
        (live_miss.status.as_str(), live_miss.event_id),
        ("filtered", None)
    );
    // The default sample payload has no event_type "deploy": filtered.
    let sample = e
        .svc
        .test_trigger(ws, user, view.id, None, true)
        .await
        .unwrap();
    assert_eq!(sample.status, "filtered");

    // A live webhook fires once; the same dedup key is suppressed.
    let fire1 = e
        .svc
        .trigger_by_webhook(
            view.id,
            &secret,
            " deploy-42 ",
            payload(json!({"event_type": "deploy", "sha": "abc123"})),
        )
        .await
        .unwrap();
    assert_eq!(fire1.status, "fired");
    let run_id = fire1.workflow_run_id.unwrap();
    assert_eq!(e.wf.advanced.lock().unwrap().len(), 1);
    assert_eq!(e.wf.advanced.lock().unwrap()[0].1, run_id);
    let run = qc_workflow_run(&e, run_id).await;
    assert!(run.untrusted_input, "webhook runs are untrusted");
    assert_eq!((run.causation_depth, run.trigger_id), (1, Some(view.id)));
    assert!(run.input.contains("\"sha\": \"abc123\""));
    let chat = qc::get_chat_session(&e.svc.pool, run.chat_id, ws)
        .await
        .unwrap()
        .unwrap();
    assert!(chat.hidden);
    assert_eq!(chat.title, "Deploy Hook");

    let fire2 = e
        .svc
        .trigger_by_webhook(
            view.id,
            &secret,
            "deploy-42",
            payload(json!({"event_type": "deploy"})),
        )
        .await
        .unwrap();
    assert_eq!(fire2.status, "deduped");
    assert!(fire2.event_id.is_some());

    let after = e.svc.get_trigger(ws, user, view.id).await.unwrap();
    assert_eq!(after.run_count, 1);
    assert!(after.last_fired_at.is_some());

    // The causation guard blocks events at the maximum depth.
    let mut deep = e.event(
        TRIGGER_WEBHOOK,
        "loop-test",
        json!({"event_type": "deploy"}),
    );
    deep.causation_depth = MAX_AUTOMATION_CAUSATION_DEPTH;
    assert_eq!(e.svc.emit_event(deep).await.unwrap(), 0);

    // The log lists newest first, filtered by trigger, within the limits.
    let log = e
        .svc
        .list_automation_events(ws, user, Some(view.id), 0)
        .await
        .unwrap();
    let statuses: Vec<&str> = log.iter().map(|l| l.status.as_str()).collect();
    assert_eq!(
        statuses,
        [
            "loop_blocked",
            "deduped",
            "fired",
            "filtered",
            "dry_run",
            "filtered"
        ]
    );
    assert_eq!(log[0].workflow_name, "Event Logger");
    assert_eq!(log[0].trigger_name, "Deploy Hook");
    assert_eq!(log[2].workflow_run_id, Some(run_id));
    assert_eq!(
        e.svc
            .list_automation_events(ws, user, None, 2)
            .await
            .unwrap()
            .len(),
        2
    );
    assert!(
        e.svc
            .list_automation_events(ws, user, Some(Uuid::new_v4()), 500)
            .await
            .unwrap()
            .is_empty()
    );

    // A disabled trigger refuses its webhook.
    e.svc
        .update_trigger(
            ws,
            user,
            view.id,
            TriggerUpdateInput {
                enabled: Some(false),
                ..TriggerUpdateInput::default()
            },
        )
        .await
        .unwrap();
    assert!(matches!(
        e.svc.trigger_by_webhook(view.id, &secret, "k9", None).await,
        Err(AppError::Invalid { .. })
    ));
}

async fn qc_workflow_run(e: &Env, id: Uuid) -> WorkflowRun {
    sqlx::query_as("SELECT id, workspace_id, user_id, chat_id, workflow_id, message_id, name, version, graph, input, state, revision_note, error, created_at, finished_at, trigger_id, origin_workflow_run_id, causation_depth, untrusted_input FROM workflow_runs WHERE id = $1")
        .bind(id)
        .fetch_one(&e.svc.pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn cooldown_and_hourly_limit_rate_limit_live_events() {
    let Some(e) = env().await else { return };
    let wf = e.published_workflow("Limited").await;
    let ws = e.ws;

    // Cooldown: the second event within the window is rate limited.
    let (cool, _) = e
        .trigger(wf.id, "Cool", TRIGGER_KNOWLEDGE_UPDATED, &[], 3600)
        .await;
    let ev = |k: &str| e.event(TRIGGER_KNOWLEDGE_UPDATED, k, json!({"path": "A"}));
    assert_eq!(e.svc.emit_event(ev("a")).await.unwrap(), 1);
    assert_eq!(e.svc.emit_event(ev("b")).await.unwrap(), 0);
    let log = e
        .svc
        .list_automation_events(ws, e.user, Some(cool.id), 10)
        .await
        .unwrap();
    assert_eq!(log[0].status, "rate_limited");
    assert_eq!(log[0].detail, "Within 3600s cooldown window");
    e.svc.delete_trigger(ws, e.user, cool.id).await.unwrap();

    // Hourly cap: one fire per hour, then rate limited.
    let (cap, _) = e
        .svc
        .create_trigger(
            ws,
            e.user,
            TriggerCreateInput {
                workflow_id: wf.id,
                name: "Cap".into(),
                kind: TRIGGER_KNOWLEDGE_UPDATED.into(),
                cooldown_seconds: Some(0),
                max_runs_per_hour: Some(1),
                ..TriggerCreateInput::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(e.svc.emit_event(ev("c")).await.unwrap(), 1);
    assert_eq!(e.svc.emit_event(ev("d")).await.unwrap(), 0);
    let log = e
        .svc
        .list_automation_events(ws, e.user, Some(cap.id), 10)
        .await
        .unwrap();
    assert_eq!(log[0].detail, "Hourly rate limit reached (1/1)");

    // Other users' triggers are skipped when the event names a user.
    let mut other = ev("e");
    other.user_id = Some(Uuid::new_v4());
    assert_eq!(e.svc.emit_event(other).await.unwrap(), 0);
}

#[tokio::test]
async fn unpublished_workflows_do_not_fire_and_published_ones_run() {
    let Some(mut e) = env().await else { return };
    let wf = e.published_workflow("W").await;
    let (view, _) = e
        .trigger(wf.id, "T", TRIGGER_KNOWLEDGE_UPDATED, &[], 0)
        .await;

    // Unpublishing leaves the trigger listed but never enabled for events.
    sqlx::query("UPDATE workflows SET published = NULL WHERE id = $1")
        .bind(wf.id)
        .execute(&e.svc.pool)
        .await
        .unwrap();
    let ev = e.event(TRIGGER_KNOWLEDGE_UPDATED, "x", json!({}));
    assert_eq!(e.svc.emit_event(ev.clone()).await.unwrap(), 0);
    match e
        .svc
        .test_trigger(e.ws, e.user, view.id, payload(json!({})), false)
        .await
    {
        Err(AppError::Conflict { message, .. }) => {
            assert_eq!(message, "publish workflow \"W\" before triggering it");
        }
        other => panic!("{other:?}"),
    }
    sqlx::query("UPDATE workflows SET published = draft WHERE id = $1")
        .bind(wf.id)
        .execute(&e.svc.pool)
        .await
        .unwrap();

    // With no override the ported workflow engine starts the run, and a
    // template installs end to end (create, save graph, publish).
    e.svc.workflow_launcher = None;
    assert_eq!(e.svc.emit_event(ev).await.unwrap(), 1);
    let t = e.svc.get_trigger(e.ws, e.user, view.id).await.unwrap();
    assert_eq!(t.last_error, "");
    let (installed, trig) = e
        .svc
        .install_automation_template(e.ws, e.user, "pre-meeting-brief", None)
        .await
        .unwrap();
    assert!(installed.published.is_some());
    assert_eq!(trig.workflow_id, installed.id);
}

#[tokio::test]
async fn calendar_poller_fires_once_per_event() {
    let Some(e) = env().await else { return };
    let wf = e.published_workflow("Cal").await;
    let (ws, user) = (e.ws, e.user);
    let now = Utc::now();
    e.trigger(
        wf.id,
        "Pre-Meeting Hook",
        TRIGGER_CALENDAR_UPCOMING,
        &[("lead_minutes", "10"), ("title_contains", "Architecture")],
        0,
    )
    .await;
    e.trigger(wf.id, "After Hook", TRIGGER_CALENDAR_ENDED, &[], 0)
        .await;
    let insert = |title: &'static str, start: i64, end: i64, status: &'static str| {
        let pool = e.svc.pool.clone();
        async move {
            sqlx::query_scalar::<_, Uuid>(
                "INSERT INTO calendar_events (workspace_id, user_id, calendar_name, title, start_at, end_at, status, attendees_json)
                 VALUES ($1, $2, 'Work', $3, $4, $5, $6, '[{\"name\":\"Julia\"},{\"email\":\"a@b.test\"},{}]'::jsonb) RETURNING id",
            )
            .bind(ws)
            .bind(user)
            .bind(title)
            .bind(now + chrono::Duration::minutes(start))
            .bind(now + chrono::Duration::minutes(end))
            .bind(status)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    let up = insert("Architecture Sync", 5, 35, "confirmed").await;
    insert("Lunch", 5, 35, "confirmed").await; // filtered by title
    insert("Architecture Cancelled", 5, 35, "cancelled").await;
    insert("Architecture Later", 90, 120, "confirmed").await; // beyond lead time
    insert("Old Meeting", -40, -5, "confirmed").await; // ended 5 min ago
    insert("Ancient Meeting", -120, -60, "confirmed").await;

    // 1 upcoming (Architecture Sync) + 1 ended (Old Meeting); Lunch is
    // filtered out by the upcoming trigger's title filter.
    assert_eq!(e.svc.poll_calendar_triggers(now).await.unwrap(), 2);
    assert_eq!(e.svc.poll_calendar_triggers(now).await.unwrap(), 0);

    let log = e
        .svc
        .list_automation_events(ws, user, None, 50)
        .await
        .unwrap();
    let up_event = log
        .iter()
        .find(|l| l.event_kind == TRIGGER_CALENDAR_UPCOMING && l.status == "fired")
        .unwrap();
    assert!(up_event.dedup_key.starts_with(&format!("cal_up:{up}:")));
    assert_eq!(up_event.payload["title"], "Architecture Sync");
    assert_eq!(up_event.payload["attendees"], "Julia, a@b.test");
    assert_eq!(up_event.payload["lead_minutes"], 10);
    assert!(log.iter().any(|l| l.event_kind == TRIGGER_CALENDAR_ENDED
        && l.status == "fired"
        && l.payload["lead_minutes"] == 0
        && l.dedup_key.starts_with("cal_end:")));
}

#[tokio::test]
async fn causation_and_taint_propagate_through_the_scope() {
    let Some(e) = env().await else { return };
    let wf = e.published_workflow("Reminder WF").await;
    let (ws, user) = (e.ws, e.user);
    let (trig, _) = e
        .trigger(wf.id, "Knowledge Hook", TRIGGER_KNOWLEDGE_UPDATED, &[], 0)
        .await;

    // A real origin run satisfies the FK on workflow_runs.
    let chat = e
        .svc
        .start_chat(
            ws,
            user,
            ChatInput {
                title: "Origin Chat".into(),
                hidden: true,
                ..ChatInput::default()
            },
        )
        .await
        .unwrap();
    let origin =
        e.wf.start_workflow(ws, user, chat.id, wf.id, "origin")
            .await
            .unwrap();

    // Depth 0 and untrusted=false in the event, but the scope carries depth 2
    // and taint: the child run keeps both and records its origin.
    let fired = with_automation_causation(
        AutomationCausation {
            depth: MAX_AUTOMATION_CAUSATION_DEPTH - 1,
            origin_run_id: origin.id,
            untrusted: true,
        },
        e.svc.emit_event(e.event(
            TRIGGER_KNOWLEDGE_UPDATED,
            "prop-1",
            json!({"path": "Notes/A"}),
        )),
    )
    .await
    .unwrap();
    assert_eq!(fired, 1);
    let events = e
        .svc
        .list_automation_events(ws, user, Some(trig.id), 10)
        .await
        .unwrap();
    assert_eq!(
        events[0].causation_depth,
        MAX_AUTOMATION_CAUSATION_DEPTH - 1
    );
    let child = qc_workflow_run(&e, events[0].workflow_run_id.unwrap()).await;
    assert_eq!(child.causation_depth, MAX_AUTOMATION_CAUSATION_DEPTH);
    assert!(child.untrusted_input);
    assert_eq!(child.origin_workflow_run_id, Some(origin.id));

    // The next hop from the child hits the loop guard.
    let fired2 = with_automation_causation(
        automation_causation_for_run(&child),
        e.svc.emit_event(e.event(
            TRIGGER_KNOWLEDGE_UPDATED,
            "prop-2",
            json!({"path": "Notes/B"}),
        )),
    )
    .await
    .unwrap();
    assert_eq!(fired2, 0);
    let events = e
        .svc
        .list_automation_events(ws, user, Some(trig.id), 10)
        .await
        .unwrap();
    assert_eq!(events[0].status, "loop_blocked");
    assert_eq!(events[0].detail, "Blocked at causation depth 3 (max 3)");
}

#[tokio::test]
async fn templates_install_published_with_their_trigger() {
    let Some(e) = env().await else { return };
    let (ws, user) = (e.ws, e.user);
    for tpl in automation_templates() {
        let (wf, trig) = e
            .svc
            .install_automation_template(ws, user, &format!(" {} ", tpl.slug), None)
            .await
            .unwrap();
        assert_eq!(wf.published_version, 1, "{}", tpl.slug);
        assert_eq!(wf.published.as_ref(), Some(&tpl.graph));
        assert_eq!(trig.kind, tpl.trigger_kind);
        assert_eq!(trig.name, format!("{} Trigger", tpl.name));
        assert_eq!(trig.filter, tpl.trigger_filter);
        assert_eq!(trig.workflow_id, wf.id);
    }
    assert!(matches!(
        e.svc
            .install_automation_template(ws, user, "nope", None)
            .await,
        Err(AppError::NotFound)
    ));
    assert_eq!(e.svc.list_triggers(ws, user).await.unwrap().len(), 3);
}

#[tokio::test]
async fn poller_stops_when_cancelled() {
    let Some(e) = env().await else { return };
    let cancel = CancellationToken::new();
    cancel.cancel();
    tokio::time::timeout(Duration::from_secs(5), e.svc.run_automation_poller(cancel))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_webhook_without_a_payload_fires_with_a_summary_only() {
    let Some(e) = env().await else { return };
    let wf = e.published_workflow("W").await;
    let (view, secret) = e.trigger(wf.id, "H", TRIGGER_WEBHOOK, &[], 0).await;
    let res = e
        .svc
        .trigger_by_webhook(view.id, &secret, "", None)
        .await
        .unwrap();
    assert_eq!(res.status, "fired");
    let run = qc_workflow_run(&e, res.workflow_run_id.unwrap()).await;
    // A nil payload is stored as an empty object for webhooks.
    assert!(
        res.formatted_input
            .ends_with("(webhook)\nSummary: Webhook received for H\n")
    );
    assert!(
        qc::get_chat_session(&e.svc.pool, run.chat_id, e.ws)
            .await
            .unwrap()
            .is_some()
    );
}

async fn outbox_len(e: &Env) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM automation_outbox")
        .fetch_one(&e.svc.pool)
        .await
        .unwrap()
}

/// Logged events that started a workflow run.
async fn fired_events(e: &Env) -> Vec<AutomationEventView> {
    let mut log = e
        .svc
        .list_automation_events(e.ws, e.user, None, 50)
        .await
        .unwrap();
    log.retain(|l| l.status == "fired");
    log
}

#[tokio::test]
async fn write_driven_triggers_fire_from_the_outbox() {
    let Some(e) = env().await else { return };
    let p = &e.svc.pool;
    let wf = e.published_workflow("React").await;
    e.trigger(
        wf.id,
        "Specs",
        TRIGGER_KNOWLEDGE_UPDATED,
        &[("folder_prefix", "Specs")],
        0,
    )
    .await;
    e.trigger(
        wf.id,
        "Receipts",
        TRIGGER_MAIL_MATCHED,
        &[("folder", "Receipts")],
        0,
    )
    .await;
    e.trigger(
        wf.id,
        "Meetings",
        TRIGGER_RECORDING_FINISHED,
        &[("min_duration_sec", "60")],
        0,
    )
    .await;
    e.trigger(
        wf.id,
        "Approvals",
        TRIGGER_PR_EVENT,
        &[("event_type", "approved")],
        0,
    )
    .await;

    // Knowledge: a person's published save under Specs/ fires; an automation's
    // save and a pending suggestion do not even queue.
    let page: Uuid = sqlx::query_scalar(
        "INSERT INTO artifacts (workspace_id, type, title, path, author_type, author_id, audience)
         VALUES ($1, 'note', 'Wisps', 'Specs/Wisps', 'user', $2, 'shared') RETURNING id",
    )
    .bind(e.ws)
    .bind(e.user)
    .fetch_one(p)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO artifact_versions (artifact_id, seq, label, created_by_type, created_by_id, body_md, note, state, properties)
         VALUES ($1, 1, 'v1', 'user', $2, 'Body', 'tidy', 'published', '{\"tags\": [\"wisps\", \"design\"]}'),
                ($1, 2, 'v2', 'user', $2, 'Body', 'Automation: Nightly', 'published', '{}'),
                ($1, 3, 'v3', 'user', $2, 'Body', '', 'suggested', '{}')",
    )
    .bind(page)
    .bind(e.user)
    .execute(p)
    .await
    .unwrap();

    // Mail: a triage decision into Receipts fires.
    let acct: Uuid = sqlx::query_scalar(
        "INSERT INTO mail_accounts (workspace_id, user_id, email, imap_host, imap_port, password_nonce, password_ciphertext)
         VALUES ($1, $2, 'me@example.com', 'imap.example.com', 993, '\\x00', '\\x00') RETURNING id",
    )
    .bind(e.ws)
    .bind(e.user)
    .fetch_one(p)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO mail_triage_log (account_id, imap_uid, from_email, from_name, subject, action, target_folder, tier, reason)
         VALUES ($1, 7, 'receipts@airline.test', 'Airline', 'Your receipt', 'move', 'Receipts', 'rule', 'Receipt')",
    )
    .bind(acct)
    .execute(p)
    .await
    .unwrap();

    // Recordings: only the move into 'ready' queues; later edits do not.
    let rec: Uuid = sqlx::query_scalar(
        "INSERT INTO meeting_recordings (workspace_id, user_id, title, source_kind, status, duration_ms, started_at)
         VALUES ($1, $2, 'Design Sync', 'meeting', 'transcribing', 1800000, now()) RETURNING id",
    )
    .bind(e.ws)
    .bind(e.user)
    .fetch_one(p)
    .await
    .unwrap();
    for sql in [
        "UPDATE meeting_recordings SET status = 'ready', summary_md = 'Agreed on Wisps' WHERE id = $1",
        "UPDATE meeting_recordings SET title = 'Design Sync (edited)' WHERE id = $1",
    ] {
        sqlx::query(sql).bind(rec).execute(p).await.unwrap();
    }

    // PR approvals: a new approval queues, a title-only refresh does not.
    let pr: Uuid = sqlx::query_scalar(
        "INSERT INTO github_pr_approvals (workspace_id, repository, number, title, url, approver, approved_at)
         VALUES ($1, 'liamphmurphy/vesper', 1047, 'Fire write-driven triggers', 'https://github.com/liamphmurphy/vesper/pull/1047', 'julia', now() - interval '1 hour')
         RETURNING id",
    )
    .bind(e.ws)
    .fetch_one(p)
    .await
    .unwrap();
    sqlx::query("UPDATE github_pr_approvals SET title = 'Fire triggers from writes' WHERE id = $1")
        .bind(pr)
        .execute(p)
        .await
        .unwrap();

    assert_eq!(outbox_len(&e).await, 4);
    assert_eq!(e.svc.drain_automation_outbox().await.unwrap(), 4);
    assert_eq!(outbox_len(&e).await, 0);

    let fired = fired_events(&e).await;
    assert_eq!(fired.len(), 4, "{fired:#?}");
    let by_kind = |kind: &str| {
        fired
            .iter()
            .find(|l| l.event_kind == kind)
            .unwrap_or_else(|| panic!("no {kind} event in {fired:#?}"))
    };
    let page_ev = by_kind(TRIGGER_KNOWLEDGE_UPDATED);
    assert_eq!(page_ev.payload["path"], "Specs/Wisps");
    assert_eq!(page_ev.payload["tags"], "wisps, design");
    assert_eq!(page_ev.payload["note"], "tidy");
    let mail_ev = by_kind(TRIGGER_MAIL_MATCHED);
    assert_eq!(mail_ev.payload["target_folder"], "Receipts");
    assert_eq!(mail_ev.payload["from_email"], "receipts@airline.test");
    let rec_ev = by_kind(TRIGGER_RECORDING_FINISHED);
    assert_eq!(rec_ev.dedup_key, format!("recording:{rec}"));
    assert_eq!(rec_ev.payload["duration_sec"], 1800);
    assert_eq!(rec_ev.payload["summary"], "Agreed on Wisps");
    let pr_ev = by_kind(TRIGGER_PR_EVENT);
    assert_eq!(pr_ev.payload["event_type"], "approved");
    assert_eq!(pr_ev.payload["pr_number"], 1047);
    assert_eq!(pr_ev.payload["approver"], "julia");

    // A newer approving review on the same PR is a new event.
    sqlx::query("UPDATE github_pr_approvals SET approved_at = now() WHERE id = $1")
        .bind(pr)
        .execute(p)
        .await
        .unwrap();
    assert_eq!(e.svc.drain_automation_outbox().await.unwrap(), 1);
    let fired = fired_events(&e).await;
    assert_eq!(
        fired
            .iter()
            .filter(|l| l.event_kind == TRIGGER_PR_EVENT)
            .count(),
        2,
        "{fired:#?}"
    );
}

#[tokio::test]
async fn pr_sync_transitions_fire_pr_events() {
    let Some(e) = env().await else { return };
    let p = &e.svc.pool;
    let wf = e.published_workflow("PR watcher").await;
    for et in ["ci_failed", "ci_passed", "review_comment", "merged"] {
        e.trigger(wf.id, et, TRIGGER_PR_EVENT, &[("event_type", et)], 0)
            .await;
    }
    let chat = e
        .svc
        .start_chat(
            e.ws,
            e.user,
            ChatInput {
                title: "PR chat".into(),
                ..ChatInput::default()
            },
        )
        .await
        .unwrap();
    let url = "https://github.com/liamphmurphy/vesper/pull/1048";
    let push: Uuid = sqlx::query_scalar(
        "INSERT INTO push_requests (workspace_id, user_id, chat_id, agent_id, repo_url, branch, title, state, pr_url, pr_number, pr_state)
         VALUES ($1, $2, $3, $4, 'https://github.com/liamphmurphy/vesper.git', 'feat/wisps', 'Standing goals', 'pushed', $5, 1048, 'open')
         RETURNING id",
    )
    .bind(e.ws)
    .bind(e.user)
    .bind(chat.id)
    .bind(chat.agent_id)
    .bind(url)
    .fetch_one(p)
    .await
    .unwrap();

    // What the PR sync poller writes: a failing check, a review comment,
    // then CI going green; a refresh with nothing new queues nothing.
    sqlx::query(
        "INSERT INTO pr_feedback (workspace_id, pr_url, head_sha, ci_state, failed_checks_count, failed_checks, ci_failed_at)
         VALUES ($1, $2, 'sha1', 'failing', 1, '[{\"name\":\"ci/test\",\"conclusion\":\"failure\"}]', now())",
    )
    .bind(e.ws)
    .bind(url)
    .execute(p)
    .await
    .unwrap();
    assert_eq!(e.svc.drain_automation_outbox().await.unwrap(), 1);
    sqlx::query(
        "UPDATE pr_feedback SET unresolved_threads = 1, review_updated_at = now(),
            review_threads = '[{\"id\":\"t1\",\"path\":\"a.rs\",\"updated_at\":\"2026-12-15T00:00:00Z\",\"comments\":[{\"author\":\"julia\",\"body\":\"why?\",\"created_at\":\"2026-12-15T00:00:00Z\"}]}]'
         WHERE pr_url = $1",
    )
    .bind(url)
    .execute(p)
    .await
    .unwrap();
    sqlx::query("UPDATE pr_feedback SET updated_at = now() WHERE pr_url = $1")
        .bind(url)
        .execute(p)
        .await
        .unwrap();
    assert_eq!(outbox_len(&e).await, 1);
    assert_eq!(e.svc.drain_automation_outbox().await.unwrap(), 1);
    sqlx::query(
        "UPDATE pr_feedback SET ci_state = 'passing', failed_checks_count = 0, failed_checks = '[]', ci_failed_at = NULL
         WHERE pr_url = $1",
    )
    .bind(url)
    .execute(p)
    .await
    .unwrap();
    sqlx::query("UPDATE push_requests SET pr_state = 'merged' WHERE id = $1")
        .bind(push)
        .execute(p)
        .await
        .unwrap();
    assert_eq!(e.svc.drain_automation_outbox().await.unwrap(), 2);

    let fired = fired_events(&e).await;
    let by_type = |et: &str| {
        fired
            .iter()
            .find(|l| l.payload["event_type"] == et)
            .unwrap_or_else(|| panic!("no {et} event in {fired:#?}"))
    };
    assert_eq!(fired.len(), 4, "{fired:#?}");
    let failed = by_type("ci_failed");
    assert_eq!(failed.payload["failed_checks"], json!(["ci/test"]));
    assert_eq!(failed.payload["repo"], "liamphmurphy/vesper");
    assert_eq!(failed.payload["pr_number"], 1048);
    assert_eq!(failed.payload["branch"], "feat/wisps");
    assert_eq!(failed.trigger_name, "ci_failed");
    let review = by_type("review_comment");
    assert_eq!(review.payload["reviewer"], "julia");
    assert_eq!(review.payload["comment"], "why?");
    assert_eq!(by_type("ci_passed").trigger_name, "ci_passed");
    let merged = by_type("merged");
    assert_eq!(merged.dedup_key, format!("pr_merged:{push}"));
    assert_eq!(merged.payload["chat_id"], chat.id.to_string());

    // A CI failure fixed before the worker ran is stale: dropped, not fired.
    sqlx::query(
        "UPDATE pr_feedback SET ci_state = 'failing', ci_failed_at = now() WHERE pr_url = $1",
    )
    .bind(url)
    .execute(p)
    .await
    .unwrap();
    sqlx::query("UPDATE pr_feedback SET ci_state = 'pending' WHERE pr_url = $1")
        .bind(url)
        .execute(p)
        .await
        .unwrap();
    assert_eq!(e.svc.drain_automation_outbox().await.unwrap(), 1);
    assert_eq!(fired_events(&e).await.len(), 4);
}

#[tokio::test]
async fn outbox_drops_gone_sources_and_never_fires_twice() {
    let Some(e) = env().await else { return };
    let p = &e.svc.pool;
    let wf = e.published_workflow("React").await;
    e.trigger(wf.id, "Meetings", TRIGGER_RECORDING_FINISHED, &[], 0)
        .await;

    let ready = |title: &'static str| async move {
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO meeting_recordings (workspace_id, user_id, title, source_kind, status, started_at)
             VALUES ($1, $2, $3, 'meeting', 'transcribing', now()) RETURNING id",
        )
        .bind(e.ws)
        .bind(e.user)
        .bind(title)
        .fetch_one(p)
        .await
        .unwrap();
        sqlx::query("UPDATE meeting_recordings SET status = 'ready' WHERE id = $1")
            .bind(id)
            .execute(p)
            .await
            .unwrap();
        id
    };

    // Deleted before the drain: handled and dropped, nothing fires.
    let gone = ready("Deleted").await;
    sqlx::query("DELETE FROM meeting_recordings WHERE id = $1")
        .bind(gone)
        .execute(p)
        .await
        .unwrap();
    // A crash between emitting and deleting replays the row (simulated by
    // queueing the same id twice); the dedup key keeps it to one run.
    let kept = ready("Kept").await;
    sqlx::query(
        "INSERT INTO automation_outbox (kind, source_id) VALUES ('recording_finished', $1)",
    )
    .bind(kept)
    .execute(p)
    .await
    .unwrap();

    assert_eq!(e.svc.drain_automation_outbox().await.unwrap(), 3);
    assert_eq!(outbox_len(&e).await, 0);
    let fired = fired_events(&e).await;
    assert_eq!(fired.len(), 1, "{fired:#?}");
    assert_eq!(fired[0].payload["title"], "Kept");
}

#[tokio::test]
async fn outbox_worker_stops_when_cancelled() {
    let Some(e) = env().await else { return };
    let cancel = CancellationToken::new();
    cancel.cancel();
    tokio::time::timeout(Duration::from_secs(5), e.svc.run_automation_outbox(cancel))
        .await
        .expect("worker returns once cancelled");
}
