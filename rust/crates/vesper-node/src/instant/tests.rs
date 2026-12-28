//! Exercise the real registry adapters over simulated stdio.
use super::*;
use crate::TurnRedactor;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use vesper_harness::agentdef::{
    HARNESS_ANTIGRAVITY, HARNESS_CLAUDE_CODE, HARNESS_CODEX, HARNESS_LOCAL, HARNESSES,
};
use vesper_harness::registry;

struct Guard(tokio::task::JoinHandle<()>);
impl SessionGuard for Guard {
    fn alive(&mut self) -> bool {
        !self.0.is_finished()
    }
}
impl Drop for Guard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn simulator(
    backend: &str,
    env: BTreeMap<String, String>,
    cancel: CancellationToken,
) -> (SessionIo, Box<dyn SessionGuard>) {
    assert!(!env.contains_key("VESPER_TURN_PROMPT"));
    assert!(!env.contains_key("VESPER_TURN_ID"));
    let (read, mut output) = tokio::io::duplex(8192);
    let (write, input) = tokio::io::duplex(8192);
    let backend = backend.to_owned();
    let task = tokio::spawn(async move {
        let mut requests = BufReader::new(input).lines();
        let mut count = 0;
        if backend == HARNESS_LOCAL {
            output
                .write_all(b"{\"type\":\"init\",\"session_id\":\"sid\"}\n")
                .await
                .unwrap();
        }
        while let Ok(Some(line)) = requests.next_line().await {
            let req: Value = serde_json::from_str(&line).unwrap();
            let id = &req["id"];
            let method = req["method"].as_str().unwrap_or_default();
            let handshake = match method {
                "initialize" | "session/set_config_option" => Some(json!({"id":id,"result":{}})),
                "initialized" => continue,
                "hooks/list" => Some(json!({"id":id,"result":{"data":[{"hooks":[{
                    "enabled":true, "source":"sessionFlags","handlerType":"command",
                    "command":env["VESPER_POLICY_HOOK_COMMAND"], "eventName":"preToolUse","matcher":"*"
                }]}]}})),
                "thread/start" | "thread/resume" => {
                    Some(json!({"id":id,"result":{"thread":{"id":"sid"}}}))
                }
                "session/new" | "session/load" => {
                    Some(json!({"id":id,"result":{"sessionId":"sid"}}))
                }
                // Claude Code takes every effort live except `max`, which
                // stands in for a value the CLI refuses mid-session.
                _ if req["type"] == "control_request" => {
                    Some(if req["request"]["settings"]["effortLevel"] == "max" {
                        json!({"type":"control_response","response":{"request_id":req["request_id"],"subtype":"error","error":"refused"}})
                    } else {
                        json!({"type":"control_response","response":{"request_id":req["request_id"],"subtype":"success"}})
                    })
                }
                _ => None,
            };
            if let Some(reply) = handshake {
                assert!(!line.contains("question"));
                output
                    .write_all(format!("{reply}\n").as_bytes())
                    .await
                    .unwrap();
                continue;
            }
            assert!(line.contains("question"), "unexpected prompt: {line}");
            if line.contains("disconnect") {
                break;
            }
            if line.contains("cancel-me") {
                cancel.cancel();
                break;
            }
            if line.contains("stall") {
                std::future::pending::<()>().await;
            }
            count += 1;
            let text = format!("reply {count}");
            let frames = match backend.as_str() {
                HARNESS_CLAUDE_CODE => vec![
                    json!({"type":"assistant","session_id":"sid","message":{"content":[{"type":"text","text":text}]}}),
                    json!({"type":"result","session_id":"sid","result":text}),
                ],
                HARNESS_CODEX => vec![
                    json!({"method":"item/agentMessage/delta","params":{"itemId":"a","delta":text}}),
                    json!({"method":"item/completed","params":{"item":{"type":"agentMessage","id":"a","text":text}}}),
                    json!({"method":"turn/completed","params":{"turn":{"status":"completed"}}}),
                ],
                HARNESS_ANTIGRAVITY => vec![
                    json!({"method":"session/update","params":{"update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":text}}}}),
                    json!({"id":id,"result":{"stopReason":"end_turn"}}),
                ],
                HARNESS_LOCAL => vec![
                    json!({"type":"text_delta","text":text}),
                    json!({"type":"done","text":text}),
                ],
                _ => panic!("missing session simulator for {backend}"),
            };
            for frame in frames {
                output
                    .write_all(format!("{frame}\n").as_bytes())
                    .await
                    .unwrap();
            }
        }
    });
    (
        SessionIo {
            stdin: Box::new(write),
            stdout: Box::new(read),
        },
        Box::new(Guard(task)),
    )
}

fn spec(name: &str) -> PreparedTurnSpec {
    PreparedTurnSpec {
        instant_chat: true,
        seq: 1,
        run_id: "run".into(),
        workspace_id: "workspace".into(),
        chat_id: Some("chat".into()),
        backend: name.into(),
        model: Some("test".into()),
        mcp_url: Some("http://localhost:8000/mcp".into()),
        mcp_token: Some("test-bearer".into()),
        prompt: "question".into(),
        timeout_secs: Some(3),
        ..Default::default()
    }
}

async fn exercise(pool: &SessionPool, s: &PreparedTurnSpec) -> Result<Option<String>, NodeError> {
    let adapter = registry::for_name(&s.backend).unwrap();
    let ws = Workspace {
        dir: "/workspace".into(),
        mcp_url: s.mcp_url.clone().unwrap(),
        token: s.mcp_token.clone().unwrap(),
        token_env: "VESPER_TOKEN".into(),
        container_sandbox: true,
        ..Default::default()
    };
    let mut turn = Turn {
        prompt: s.prompt.clone(),
        session_id: s.resume_session_id.clone().unwrap_or_default(),
        ..Default::default()
    };
    turn.spec.harness = s.backend.clone();
    turn.spec.model = s.model.clone().unwrap();
    if let Some(effort) = &s.effort {
        turn.spec
            .harness_options
            .insert("effort".into(), effort.clone());
    }
    let cancel = CancellationToken::new();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (_sender, mut steer) = mpsc::unbounded_channel();
    let child_cancel = cancel.clone();
    let mut timer = TurnTimer::start();
    let result = pool
        .run(
            SessionTurn {
                spec: s,
                prepare_only: s.prompt.is_empty(),
                reusable: s.isolation != vesper_node_proto::ISOLATION_CONTAINED,
                ws: &ws,
                turn: &turn,
                adapter: adapter.as_ref(),
                cancel: &cancel,
                redactor: TurnRedactor::builder().token(Some(&ws.token)),
                env: BTreeMap::from([
                    ("VESPER_TURN_PROMPT".into(), s.prompt.clone()),
                    ("VESPER_TURN_ID".into(), "id".into()),
                ]),
                timer: &mut timer,
                tx: &tx,
                steer: &mut steer,
            },
            |inv, env| async move {
                assert!(!inv.argv.join(" ").contains("question"));
                if s.turn_id == "slow-start" {
                    std::future::pending::<()>().await;
                }
                if s.turn_id == "spawn-failure" {
                    return Err(NodeError::Protocol("launch refused".into()));
                }
                Ok(simulator(&s.backend, env, child_cancel))
            },
        )
        .await?;
    let timing = timer.payload(s, std::time::Instant::now());
    let opened = matches!(
        timing["session_mode"].as_str(),
        Some("opened" | "stream_only")
    );
    for key in ["process_spawn_ms", "open_session_ms", "prepare_model_ms"] {
        assert_eq!(timing[key].is_number(), opened, "{key}: {timing}");
    }
    if s.backend == HARNESS_ANTIGRAVITY && opened {
        assert!(
            timing["initialize_ms"].as_u64().unwrap()
                <= timing["open_session_ms"].as_u64().unwrap()
        );
    }
    let Some(out) = result else { return Ok(None) };
    if out.result.is_error {
        return Err(NodeError::Protocol(out.result.error));
    }
    let mut streamed = String::new();
    while let Ok(ev) = rx.try_recv() {
        if let RunnerTurnEvent::TextDelta { delta } = ev {
            streamed.push_str(&delta);
        }
    }
    assert_eq!(streamed, out.result.final_text, "{}", s.backend);
    assert_eq!(out.result.session_id, "sid");
    assert!(!out.pump.into_transcript().is_empty());
    Ok(Some(streamed))
}

#[tokio::test(start_paused = true)]
async fn registry_reuse_expiry_mismatch_and_recovery() {
    for name in HARNESSES {
        let pool = SessionPool::default();
        let mut s = spec(name);
        assert_eq!(
            exercise(&pool, &s).await.unwrap().as_deref(),
            Some("reply 1"),
            "{name}"
        );
        s.seq += 1;
        s.resume_session_id = Some("sid".into());
        assert_eq!(
            exercise(&pool, &s).await.unwrap().as_deref(),
            Some("reply 2"),
            "{name}"
        );
        s.seq += 1;
        s.rules_files = vec![Default::default()];
        assert_eq!(
            exercise(&pool, &s).await.unwrap().as_deref(),
            Some("reply 1"),
            "{name}"
        );
        tokio::time::advance(LINGER + Duration::from_secs(1)).await;
        settle().await;
        assert!(pool.0.lock().unwrap().is_empty());
        s.seq += 1;
        assert_eq!(
            exercise(&pool, &s).await.unwrap().as_deref(),
            Some("reply 1"),
            "{name}"
        );
        s.seq += 1;
        s.prompt = "question disconnect".into();
        assert!(
            matches!(exercise(&pool, &s).await, Err(NodeError::Protocol(_))),
            "{name}: no fallback after send"
        );
        assert!(pool.0.lock().unwrap().is_empty());
        s.seq += 1;
        s.prompt = "question cancel-me".into();
        assert!(matches!(
            exercise(&pool, &s).await,
            Err(NodeError::Cancelled)
        ));
        assert!(pool.0.lock().unwrap().is_empty());
        s.seq += 1;
        s.prompt = "question".into();
        assert_eq!(
            exercise(&pool, &s).await.unwrap().as_deref(),
            Some("reply 1"),
            "{name}"
        );
        s.instant_chat = false;
        assert!(exercise(&pool, &s).await.unwrap().is_none());
        assert!(pool.0.lock().unwrap().is_empty());
    }
}

/// Auto picks a model and effort per message. Changing either keeps the
/// warm process (the reply count goes on) instead of costing a cold start;
/// a value the session can't take falls back to a fresh process.
#[tokio::test(start_paused = true)]
async fn registry_session_takes_a_new_model_and_effort_without_restarting() {
    for name in HARNESSES {
        assert!(
            registry::for_name(name)
                .unwrap()
                .capabilities()
                .live_selection,
            "{name}"
        );
        let pool = SessionPool::default();
        let mut s = spec(name);
        s.effort = Some("low".into());
        assert_eq!(
            exercise(&pool, &s).await.unwrap().as_deref(),
            Some("reply 1")
        );
        s.seq += 1;
        s.resume_session_id = Some("sid".into());
        s.effort = Some("high".into());
        assert_eq!(
            exercise(&pool, &s).await.unwrap().as_deref(),
            Some("reply 2"),
            "{name}: a new effort reuses the session"
        );
        s.seq += 1;
        s.model = Some("bigger".into());
        assert_eq!(
            exercise(&pool, &s).await.unwrap().as_deref(),
            Some("reply 3"),
            "{name}: a new model reuses the session"
        );
        s.seq += 1;
        s.effort = None;
        assert_eq!(
            exercise(&pool, &s).await.unwrap().as_deref(),
            Some("reply 1"),
            "{name}: the CLI default needs a fresh process"
        );
    }
    let pool = SessionPool::default();
    let mut s = spec(HARNESS_CLAUDE_CODE);
    s.effort = Some("low".into());
    assert_eq!(
        exercise(&pool, &s).await.unwrap().as_deref(),
        Some("reply 1")
    );
    s.seq += 1;
    s.resume_session_id = Some("sid".into());
    s.effort = Some("max".into());
    assert_eq!(
        exercise(&pool, &s).await.unwrap().as_deref(),
        Some("reply 1"),
        "a refused switch opens a fresh process with the turn's flags"
    );
}

/// Lets the pool's expiry tasks observe a paused-clock advance.
async fn settle() {
    for _ in 0..4 {
        tokio::task::yield_now().await;
    }
}

/// A follow-up sent after reading a reply for a few minutes reuses the
/// session instead of reopening the harness and replaying the history.
#[tokio::test(start_paused = true)]
async fn registry_session_survives_a_reading_pause() {
    for name in HARNESSES {
        let pool = SessionPool::default();
        let mut s = spec(name);
        assert_eq!(
            exercise(&pool, &s).await.unwrap().as_deref(),
            Some("reply 1"),
            "{name}"
        );
        tokio::time::advance(Duration::from_secs(150)).await;
        settle().await;
        assert!(pool.has_idle(&s.run_id), "{name}");
        s.seq += 1;
        s.resume_session_id = Some("sid".into());
        assert_eq!(
            exercise(&pool, &s).await.unwrap().as_deref(),
            Some("reply 2"),
            "{name}: same process, so the session was reused"
        );
    }
}

/// Desktop asks to prepare an existing chat when its composer is focused or
/// typed in. After the session expired, preparation reopens it with the
/// saved session ID and Send then uses that process.
#[tokio::test(start_paused = true)]
async fn registry_expired_followup_is_prepared_before_send() {
    for name in HARNESSES {
        let pool = SessionPool::default();
        let mut s = spec(name);
        assert_eq!(
            exercise(&pool, &s).await.unwrap().as_deref(),
            Some("reply 1"),
            "{name}"
        );
        tokio::time::advance(LINGER + Duration::from_secs(1)).await;
        settle().await;
        assert!(!pool.has_idle(&s.run_id), "{name}");
        s.seq += 1;
        s.resume_session_id = Some("sid".into());
        s.prompt.clear();
        assert!(exercise(&pool, &s).await.unwrap().is_none(), "{name}");
        assert!(pool.has_idle(&s.run_id), "{name}");
        s.prompt = "question".into();
        s.turn_id = "spawn-failure".into();
        assert_eq!(
            exercise(&pool, &s).await.unwrap().as_deref(),
            Some("reply 1"),
            "{name}: Send used the prepared process"
        );
    }
}

/// Every parked session lasts the short window, but only the most recently
/// used few keep their (VM-pinning) processes beyond it.
#[tokio::test(start_paused = true)]
async fn only_the_most_recent_sessions_linger() {
    let pool = SessionPool::default();
    let runs: Vec<String> = (0..=LINGER_CAPACITY).map(|i| format!("run-{i}")).collect();
    for run in &runs {
        let s = PreparedTurnSpec {
            run_id: run.clone(),
            ..spec(HARNESS_CLAUDE_CODE)
        };
        assert_eq!(
            exercise(&pool, &s).await.unwrap().as_deref(),
            Some("reply 1")
        );
        tokio::time::advance(Duration::from_secs(1)).await;
    }
    settle().await;
    assert!(runs.iter().all(|run| pool.has_idle(run)));

    tokio::time::advance(IDLE).await;
    settle().await;
    assert!(!pool.has_idle(&runs[0]), "oldest session left at IDLE");
    assert!(runs[1..].iter().all(|run| pool.has_idle(run)));

    tokio::time::advance(LINGER).await;
    settle().await;
    assert!(pool.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn registry_preparation_has_no_prompt_and_send_needs_no_new_process() {
    for name in HARNESSES {
        let pool = SessionPool::default();
        let mut s = spec(name);
        s.prompt.clear();
        assert!(exercise(&pool, &s).await.unwrap().is_none());
        assert!(pool.has_idle(&s.run_id), "{name}");
        s.prompt = "question".into();
        s.turn_id = "spawn-failure".into();
        assert_eq!(
            exercise(&pool, &s).await.unwrap().as_deref(),
            Some("reply 1"),
            "{name}"
        );
    }
}

#[tokio::test]
async fn registry_repository_session_rechecks_checkout_on_followup() {
    for name in HARNESSES {
        let pool = SessionPool::default();
        let mut s = spec(name);
        s.repo_checkouts.push(vesper_node_proto::RepoCheckoutSpec {
            clone_url: "https://example.org/repository.git".into(),
            ..Default::default()
        });
        assert_eq!(
            exercise(&pool, &s).await.unwrap().as_deref(),
            Some("reply 1")
        );
        s.resume_session_id = Some("sid".into());
        s.seq += 1;
        assert_eq!(
            exercise(&pool, &s).await.unwrap().as_deref(),
            Some("reply 2")
        );
        s.repo_checkouts[0].checkout_ref = Some("other".into());
        s.seq += 1;
        assert_eq!(
            exercise(&pool, &s).await.unwrap().as_deref(),
            Some("reply 1")
        );
        s.seq += 1;
        s.hydrate_from_checkpoint = true;
        assert!(exercise(&pool, &s).await.unwrap().is_none());
        assert!(!pool.has_idle(&s.run_id));
    }
}

#[tokio::test]
async fn turn_scoped_sessions_stream_without_parking() {
    for name in HARNESSES {
        let pool = SessionPool::default();
        let mut s = spec(name);
        s.isolation = vesper_node_proto::ISOLATION_CONTAINED.into();
        for seq in 1..=2 {
            s.seq = seq;
            assert_eq!(
                exercise(&pool, &s).await.unwrap().as_deref(),
                Some("reply 1"),
                "{name}"
            );
            assert!(pool.0.lock().unwrap().is_empty());
            s.resume_session_id = Some("sid".into());
        }
    }
}

#[tokio::test(start_paused = true)]
async fn fallback_is_only_allowed_before_prompt_delivery() {
    for name in HARNESSES {
        let pool = SessionPool::default();
        let mut s = spec(name);
        s.turn_id = "spawn-failure".into();
        assert!(exercise(&pool, &s).await.unwrap().is_none());
        s.turn_id = "slow-start".into();
        assert!(
            matches!(exercise(&pool, &s).await, Err(NodeError::Protocol(e)) if e.contains("timed out during session setup"))
        );
        s.turn_id = "retry".into();
        s.prompt = "question stall".into();
        assert!(
            matches!(exercise(&pool, &s).await, Err(NodeError::Protocol(e)) if e.contains("timed out"))
        );
        assert!(pool.0.lock().unwrap().is_empty());
        s.prompt = "question".into();
        assert_eq!(
            exercise(&pool, &s).await.unwrap().as_deref(),
            Some("reply 1")
        );
        pool.clear();
        s.seq += 1;
        s.resume_session_id = Some("sid".into());
        assert_eq!(
            exercise(&pool, &s).await.unwrap().as_deref(),
            Some("reply 1")
        );
    }
}

#[test]
fn fingerprint_includes_authority_and_workspace_but_excludes_the_message() {
    let mut s = spec(HARNESS_LOCAL);
    let mut env = BTreeMap::new();
    let ws = Workspace::default();
    let key = fingerprint(&s, &ws, &env, false).unwrap();
    s.turn_id = "another-turn".into();
    s.seq += 1;
    s.prompt = "another question".into();
    s.resume_session_id = Some("session".into());
    assert_eq!(key, fingerprint(&s, &ws, &env, false).unwrap());
    for changed in [
        PreparedTurnSpec {
            chat_id: Some("other".into()),
            ..s.clone()
        },
        PreparedTurnSpec {
            workspace_id: "other".into(),
            ..s.clone()
        },
        PreparedTurnSpec {
            run_id: "other".into(),
            ..s.clone()
        },
        PreparedTurnSpec {
            isolation: "host".into(),
            ..s.clone()
        },
        PreparedTurnSpec {
            effort: Some("medium".into()),
            ..s.clone()
        },
        PreparedTurnSpec {
            scopes: vec!["repo:write".into()],
            ..s.clone()
        },
        PreparedTurnSpec {
            mcp_token: Some("changed".into()),
            ..s.clone()
        },
        PreparedTurnSpec {
            mcp_servers: vec![Default::default()],
            ..s.clone()
        },
        PreparedTurnSpec {
            policy_mode: vesper_node_proto::RunnerPolicyMode::VmAuto,
            ..s.clone()
        },
        PreparedTurnSpec {
            rules_files: vec![Default::default()],
            ..s.clone()
        },
        // A warm session opened in Build mode must not take a Plan turn.
        PreparedTurnSpec {
            harness_options: [(
                vesper_harness::agentdef::OPTION_PLAN_MODE.to_owned(),
                "true".to_owned(),
            )]
            .into(),
            ..s.clone()
        },
    ] {
        assert_ne!(key, fingerprint(&changed, &ws, &env, false).unwrap());
    }
    env.insert("AUTH".into(), "changed".into());
    assert_ne!(key, fingerprint(&s, &ws, &env, false).unwrap());
}

#[test]
fn live_selection_keys_on_whether_model_and_effort_are_set() {
    let ws = Workspace::default();
    let env = BTreeMap::new();
    let mut s = spec(HARNESS_CLAUDE_CODE);
    s.effort = Some("low".into());
    let key = fingerprint(&s, &ws, &env, true).unwrap();
    let switched = PreparedTurnSpec {
        model: Some("other".into()),
        effort: Some("xhigh".into()),
        ..s.clone()
    };
    assert_eq!(key, fingerprint(&switched, &ws, &env, true).unwrap());
    assert_ne!(key, fingerprint(&switched, &ws, &env, false).unwrap());
    for cleared in [
        PreparedTurnSpec {
            effort: None,
            ..s.clone()
        },
        PreparedTurnSpec {
            model: None,
            ..s.clone()
        },
    ] {
        assert_ne!(key, fingerprint(&cleared, &ws, &env, true).unwrap());
    }
}
