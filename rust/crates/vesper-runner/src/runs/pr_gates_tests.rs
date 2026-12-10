//! Tests of `pr_gates.go` (the Go suite exercises it through the HTTP and
//! MCP layers; these cover the service and its queries directly).

use std::sync::Arc;

use serde_json::json;
use vesper_db::testdb;

use super::*;
use crate::personas::prgates_policy::PRESET_FAST;
use crate::runs::chat::ChatInput;
use crate::runs::chat::ChatMessageInput;
use crate::store::chat as qc;
use crate::store::models::ChatSession;

/// Accepts storage modes `repo`/`unset`, configs with a `gates` list, and
/// renders failed reports.
struct FakeGates;

impl PrGatesEngine for FakeGates {
    fn parse_gate_storage(&self, raw: &str) -> Result<String, AppError> {
        match raw.to_lowercase().as_str() {
            m @ ("repo" | "unset") => Ok(m.to_owned()),
            _ => Err(AppError::invalid("gate_storage", "must be repo or unset")),
        }
    }

    fn normalize_repo_config(&self, cfg: &Value) -> Result<Value, AppError> {
        if cfg.get("gates").is_none() {
            return Err(AppError::invalid("repo_config", "needs gates"));
        }
        Ok(json!({"version": 1, "gates": cfg["gates"]}))
    }

    fn failed_gates_prompt(&self, t: &RemediationTarget) -> Result<Option<String>, AppError> {
        if t.report["status"] != "failed" || t.report["failed_count"].as_i64().unwrap_or(0) == 0 {
            return Ok(None);
        }
        Ok(Some(format!(
            "Fix gates on {} ({})",
            t.branch, t.repository
        )))
    }
}

const REPO: &str = "https://github.com/acme/app.git";

#[test]
fn canonicalize_chat_repo_matches_slugs_directories_and_urls() {
    let repos = vec![
        ChatRepository {
            chat_id: Uuid::nil(),
            repo_url: REPO.into(),
            directory: "app".into(),
            work_branches: vec![],
            checkpoint_branch: None,
            fork_branch: None,
        },
        ChatRepository {
            chat_id: Uuid::nil(),
            repo_url: "https://github.com/acme/lib".into(),
            directory: "lib".into(),
            work_branches: vec![],
            checkpoint_branch: None,
            fork_branch: None,
        },
    ];
    for want in [
        REPO,
        "https://github.com/acme/app",
        "app",
        "Acme/App",
        "acme/app/",
    ] {
        assert_eq!(canonicalize_chat_repo(want, None, &repos), REPO, "{want}");
    }
    assert_eq!(
        canonicalize_chat_repo("", Some("lib"), &repos),
        "https://github.com/acme/lib"
    );
    assert_eq!(canonicalize_chat_repo("", None, &repos), REPO);
    assert_eq!(canonicalize_chat_repo("  ", None, &[]), "");
    assert_eq!(
        canonicalize_chat_repo("other/thing", None, &repos),
        "other/thing"
    );
}

struct Env {
    svc: Service,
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
    let mut svc = Service::new(pool);
    svc.pr_gates_engine = Some(Arc::new(FakeGates));
    Some(Env {
        svc,
        ws: me.workspace_id,
        user: me.id,
        _db: db,
    })
}

impl Env {
    async fn chat(&self, message: Option<&str>) -> ChatSession {
        self.svc
            .start_chat(
                self.ws,
                self.user,
                ChatInput {
                    title: "Gates".into(),
                    message: message.map(|b| ChatMessageInput {
                        body: b.to_owned(),
                        ..ChatMessageInput::default()
                    }),
                    ..ChatInput::default()
                },
            )
            .await
            .unwrap()
    }

    /// A running chat with `REPO` attached, and its run.
    async fn running_chat(&self) -> (ChatSession, Uuid) {
        let chat = self.chat(Some("tune the gates")).await;
        sqlx::query(
            "INSERT INTO chat_repositories (chat_id, repo_url, directory) VALUES ($1, $2, 'app')",
        )
        .bind(chat.id)
        .bind(REPO)
        .execute(&self.svc.pool)
        .await
        .unwrap();
        let run = chat.current_run_id.unwrap();
        // Stands in for the runner claiming the turn.
        crate::store::runs::set_run_state(&self.svc.pool, run, "running", None, None)
            .await
            .unwrap()
            .unwrap();
        (chat, run)
    }

    async fn persona_name(&self, chat: &ChatSession) -> String {
        sqlx::query_scalar("SELECT name FROM personas WHERE id = $1")
            .bind(chat.persona_id.unwrap())
            .fetch_one(&self.svc.pool)
            .await
            .unwrap()
    }
}

fn fast() -> Policy {
    Policy {
        preset: PRESET_FAST.into(),
        ..Policy::default()
    }
}

#[tokio::test]
async fn propose_list_and_decide_persona_gates() {
    let Some(e) = env().await else { return };
    let (chat, run) = e.running_chat().await;

    // Nothing to propose.
    let err = e
        .svc
        .propose_pr_gate_settings(e.ws, run, PrGateProposalInput::default())
        .await
        .unwrap_err();
    assert!(
        matches!(&err, AppError::Invalid { field, .. } if field == "proposal"),
        "{err:?}"
    );
    // A summary that's too long.
    let err = e
        .svc
        .propose_pr_gate_settings(
            e.ws,
            run,
            PrGateProposalInput {
                pr_gates: Some(fast()),
                summary: "x".repeat(801),
                ..PrGateProposalInput::default()
            },
        )
        .await
        .unwrap_err();
    assert!(
        matches!(&err, AppError::Invalid { field, .. } if field == "summary"),
        "{err:?}"
    );
    // An unknown persona.
    let err = e
        .svc
        .propose_pr_gate_settings(
            e.ws,
            run,
            PrGateProposalInput {
                pr_gates: Some(fast()),
                persona_name: "Nobody".into(),
                ..PrGateProposalInput::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "persona: no persona named \"Nobody\"; pick one of your personas"
    );

    // The chat's own persona is the default target.
    let (first, target, target_space) = e
        .svc
        .propose_pr_gate_settings(
            e.ws,
            run,
            PrGateProposalInput {
                pr_gates: Some(fast()),
                summary: "  go fast  ".into(),
                ..PrGateProposalInput::default()
            },
        )
        .await
        .unwrap();
    let target = target.unwrap();
    assert!(target_space.is_none());
    assert_eq!(Some(target.id), chat.persona_id);
    assert_eq!(first.state, "pending");
    assert_eq!(first.summary, "go fast");
    assert_eq!(first.target_persona_id, Some(target.id));
    assert_eq!(first.proposed_pr_gates.as_ref().unwrap()["preset"], "fast");

    // Re-proposing for the same persona supersedes the pending one.
    let (second, _, _) = e
        .svc
        .propose_pr_gate_settings(
            e.ws,
            run,
            PrGateProposalInput {
                pr_gates: Some(fast()),
                persona_name: format!("  {}  ", e.persona_name(&chat).await.to_uppercase()),
                ..PrGateProposalInput::default()
            },
        )
        .await
        .unwrap();
    let listed = e
        .svc
        .list_pr_gate_proposals(e.ws, e.user, chat.id)
        .await
        .unwrap();
    assert_eq!(
        listed
            .iter()
            .map(|p| (p.id, p.state.as_str()))
            .collect::<Vec<_>>(),
        vec![(first.id, "superseded"), (second.id, "pending")]
    );
    let err = e
        .svc
        .list_pr_gate_proposals(e.ws, Uuid::new_v4(), chat.id)
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::NotFound), "{err:?}");

    // Approving writes the persona's gates.
    let revision = qc::get_chat_session(&e.svc.pool, chat.id, e.ws)
        .await
        .unwrap()
        .unwrap()
        .revision;
    let d = e
        .svc
        .decide_pr_gate_proposal(e.ws, e.user, chat.id, second.id, true)
        .await
        .unwrap();
    assert_eq!(d.proposal.state, "approved");
    assert!(d.proposal.decided_at.is_some());
    assert_eq!(d.target_persona.unwrap().pr_gates["preset"], "fast");
    let after = qc::get_chat_session(&e.svc.pool, chat.id, e.ws)
        .await
        .unwrap()
        .unwrap()
        .revision;
    assert!(after > revision);

    // Decided twice, or not found.
    let err = e
        .svc
        .decide_pr_gate_proposal(e.ws, e.user, chat.id, second.id, false)
        .await
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "this PR gate proposal was already approved"
    );
    let err = e
        .svc
        .decide_pr_gate_proposal(e.ws, e.user, chat.id, Uuid::new_v4(), true)
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::NotFound), "{err:?}");

    // Declining changes nothing.
    let (third, _, _) = e
        .svc
        .propose_pr_gate_settings(
            e.ws,
            run,
            PrGateProposalInput {
                pr_gates: Some(Policy::default()),
                ..PrGateProposalInput::default()
            },
        )
        .await
        .unwrap();
    let d = e
        .svc
        .decide_pr_gate_proposal(e.ws, e.user, chat.id, third.id, false)
        .await
        .unwrap();
    assert_eq!(d.proposal.state, "declined");
    assert!(d.target_persona.is_none());
    let preset: Value = sqlx::query_scalar("SELECT pr_gates FROM personas WHERE id = $1")
        .bind(chat.persona_id)
        .fetch_one(&e.svc.pool)
        .await
        .unwrap();
    assert_eq!(preset["preset"], "fast");
}

#[tokio::test]
async fn propose_and_decide_repository_settings() {
    let Some(e) = env().await else { return };
    let (chat, run) = e.running_chat().await;

    // Without the prgates domain, repository settings are off.
    let off = Service::new(e.svc.pool.clone());
    let err = off
        .propose_pr_gate_settings(
            e.ws,
            run,
            PrGateProposalInput {
                gate_storage: "repo".into(),
                ..PrGateProposalInput::default()
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::Conflict { .. }), "{err:?}");

    let err = e
        .svc
        .propose_pr_gate_settings(
            e.ws,
            run,
            PrGateProposalInput {
                gate_storage: "bogus".into(),
                ..PrGateProposalInput::default()
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::Invalid { .. }), "{err:?}");

    let (prop, target, target_space) = e
        .svc
        .propose_pr_gate_settings(
            e.ws,
            run,
            PrGateProposalInput {
                repository: "acme/app".into(),
                repo_config: Some(json!({"gates": ["a"], "extra": 1})),
                gate_storage: " REPO ".into(),
                ..PrGateProposalInput::default()
            },
        )
        .await
        .unwrap();
    assert!(target.is_none());
    assert!(target_space.is_none());
    assert_eq!(prop.repository.as_deref(), Some(REPO));
    assert_eq!(prop.proposed_gate_storage.as_deref(), Some("repo"));
    assert_eq!(
        prop.proposed_repo_cfg,
        Some(json!({"version": 1, "gates": ["a"]}))
    );

    let d = e
        .svc
        .decide_pr_gate_proposal(e.ws, e.user, chat.id, prop.id, true)
        .await
        .unwrap();
    assert_eq!(d.proposal.state, "approved");
    let (cfg, storage): (Value, String) = sqlx::query_as(
        "SELECT gate_config, gate_storage FROM repository_push_policies WHERE user_id = $1 AND repo_url = $2",
    )
    .bind(e.user)
    .bind(REPO)
    .fetch_one(&e.svc.pool)
    .await
    .unwrap();
    assert_eq!(cfg, json!({"version": 1, "gates": ["a"]}));
    assert_eq!(storage, "repo");

    // Storage alone leaves the stored config alone.
    let (prop, _, _) = e
        .svc
        .propose_pr_gate_settings(
            e.ws,
            run,
            PrGateProposalInput {
                gate_storage: "unset".into(),
                ..PrGateProposalInput::default()
            },
        )
        .await
        .unwrap();
    e.svc
        .decide_pr_gate_proposal(e.ws, e.user, chat.id, prop.id, true)
        .await
        .unwrap();
    let (cfg, storage): (Value, String) = sqlx::query_as(
        "SELECT gate_config, gate_storage FROM repository_push_policies WHERE user_id = $1 AND repo_url = $2",
    )
    .bind(e.user)
    .bind(REPO)
    .fetch_one(&e.svc.pool)
    .await
    .unwrap();
    assert_eq!(cfg, json!({"version": 1, "gates": ["a"]}));
    assert_eq!(storage, "unset");

    // The most pending proposals a chat can hold.
    for i in 0..MAX_PENDING_PR_GATE_PROPOSALS {
        sqlx::query(
            "INSERT INTO pr_gate_proposals (workspace_id, user_id, chat_id, repository, proposed_gate_storage, summary)
             VALUES ($1, $2, $3, $4, 'repo', 'n')",
        )
        .bind(e.ws)
        .bind(e.user)
        .bind(chat.id)
        .bind(format!("other/{i}"))
        .execute(&e.svc.pool)
        .await
        .unwrap();
    }
    let err = e
        .svc
        .propose_pr_gate_settings(
            e.ws,
            run,
            PrGateProposalInput {
                gate_storage: "repo".into(),
                ..PrGateProposalInput::default()
            },
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("10 PR gate proposals are already waiting"),
        "{err}"
    );
}

#[tokio::test]
async fn propose_checks_the_run() {
    let Some(e) = env().await else { return };
    let (_, run) = e.running_chat().await;
    crate::store::runs::set_run_state(&e.svc.pool, run, "waiting", None, None)
        .await
        .unwrap()
        .unwrap();
    let err = e
        .svc
        .propose_pr_gate_settings(
            e.ws,
            run,
            PrGateProposalInput {
                pr_gates: Some(fast()),
                ..PrGateProposalInput::default()
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::Conflict { .. }), "{err:?}");
}

#[tokio::test]
async fn propose_and_decide_space_pr_gates() {
    let Some(e) = env().await else { return };
    let (chat, run) = e.running_chat().await;

    // Outside a Space, omitting `space` fails clearly.
    let err = e
        .svc
        .propose_pr_gate_settings(
            e.ws,
            run,
            PrGateProposalInput {
                space_pr_gates: Some(fast()),
                ..PrGateProposalInput::default()
            },
        )
        .await
        .unwrap_err();
    assert!(
        matches!(&err, AppError::Invalid { field, .. } if field == "space"),
        "{err:?}"
    );

    // Create a Space and attach the chat to it.
    let space_id: Uuid = sqlx::query_scalar(
        "INSERT INTO chat_spaces (workspace_id, user_id, name, color)
         VALUES ($1, $2, 'Vesper Core', 'blue') RETURNING id",
    )
    .bind(e.ws)
    .bind(e.user)
    .fetch_one(&e.svc.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE chat_sessions SET space_id = $1 WHERE id = $2")
        .bind(space_id)
        .bind(chat.id)
        .execute(&e.svc.pool)
        .await
        .unwrap();

    // Proposing Space PR gates defaults to the chat's Space.
    let (first, target_persona, target_space) = e
        .svc
        .propose_pr_gate_settings(
            e.ws,
            run,
            PrGateProposalInput {
                space_pr_gates: Some(fast()),
                summary: "Enforce fast gates for Vesper Core".into(),
                ..PrGateProposalInput::default()
            },
        )
        .await
        .unwrap();
    assert!(target_persona.is_none());
    let sp = target_space.unwrap();
    assert_eq!(sp.id, space_id);
    assert_eq!(first.target_space_id, Some(space_id));
    assert_eq!(
        first.proposed_space_pr_gates.as_ref().unwrap()["preset"],
        "fast"
    );

    // Re-proposing for the same Space by case-insensitive name supersedes the pending proposal.
    let std = crate::personas::prgates_policy::preset_policy(
        crate::personas::prgates_policy::PRESET_STANDARD,
    );
    let (second, _, _) = e
        .svc
        .propose_pr_gate_settings(
            e.ws,
            run,
            PrGateProposalInput {
                space_name: "vesper core".into(),
                space_pr_gates: Some(std),
                summary: "Upgrade Vesper Core to Standard gates".into(),
                ..PrGateProposalInput::default()
            },
        )
        .await
        .unwrap();
    let listed = e
        .svc
        .list_pr_gate_proposals(e.ws, e.user, chat.id)
        .await
        .unwrap();
    assert_eq!(
        listed
            .iter()
            .map(|p| (p.id, p.state.as_str()))
            .collect::<Vec<_>>(),
        vec![(first.id, "superseded"), (second.id, "pending")]
    );

    // Approving writes chat_spaces.pr_gates.
    let decided = e
        .svc
        .decide_pr_gate_proposal(e.ws, e.user, chat.id, second.id, true)
        .await
        .unwrap();
    assert_eq!(decided.proposal.state, "approved");
    assert_eq!(decided.target_space.unwrap().pr_gates["preset"], "standard");
    let stored: Value = sqlx::query_scalar("SELECT pr_gates FROM chat_spaces WHERE id = $1")
        .bind(space_id)
        .fetch_one(&e.svc.pool)
        .await
        .unwrap();
    assert_eq!(stored["preset"], "standard");
    assert_eq!(stored["build"], true);
}

#[tokio::test]
async fn remediate_push_request_gates_posts_the_prompt() {
    let Some(e) = env().await else { return };
    let chat = e.chat(None).await;
    let push = |state: &'static str, report: Option<Value>| {
        let (pool, ws, user, chat_id, agent) =
            (e.svc.pool.clone(), e.ws, e.user, chat.id, chat.agent_id);
        async move {
            sqlx::query_scalar::<_, Uuid>(
                "INSERT INTO push_requests (workspace_id, user_id, chat_id, agent_id, repo_url, branch, title, state, gate_report)
                 VALUES ($1, $2, $3, $4, $5, 'feat/y', 'Fix it', $6, $7) RETURNING id",
            )
            .bind(ws)
            .bind(user)
            .bind(chat_id)
            .bind(agent)
            .bind(REPO)
            .bind(state)
            .bind(report)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };

    let err = e
        .svc
        .remediate_push_request_gates(e.ws, e.user, Uuid::new_v4())
        .await
        .unwrap_err();
    assert!(matches!(err, AppError::NotFound), "{err:?}");
    let pushed = push("pushed", None).await;
    let err = e
        .svc
        .remediate_push_request_gates(e.ws, e.user, pushed)
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), "this push request is no longer waiting");
    let none = push("pending", None).await;
    let err = e
        .svc
        .remediate_push_request_gates(e.ws, e.user, none)
        .await
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "this push request has no failed PR quality gates to fix"
    );
    let passed = push(
        "pending",
        Some(json!({"status": "passed", "failed_count": 0})),
    )
    .await;
    assert!(
        e.svc
            .remediate_push_request_gates(e.ws, e.user, passed)
            .await
            .is_err()
    );

    let failed = push(
        "pending",
        Some(json!({"status": "failed", "failed_count": 2})),
    )
    .await;
    // Without the prgates domain it can't be rendered.
    let off = Service::new(e.svc.pool.clone());
    assert!(
        off.remediate_push_request_gates(e.ws, e.user, failed)
            .await
            .is_err()
    );
    let msg = e
        .svc
        .remediate_push_request_gates(e.ws, e.user, failed)
        .await
        .unwrap();
    assert_eq!(msg.body_md, format!("Fix gates on feat/y ({REPO})"));
    let chat = qc::get_chat_session(&e.svc.pool, chat.id, e.ws)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(chat.repo_url.as_deref(), Some(REPO));
    assert_eq!(chat.work_branches, vec!["feat/y".to_owned()]);
}
