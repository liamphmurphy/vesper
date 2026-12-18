//! Local harness, client and MCP bridge tests, plus golden checks against
//! `testdata/local_golden_*.json`: what `RunCLI` sent to a scripted model and
//! MCP stub (the same script `golden_stub` serves here), what it printed, and
//! what its parser made of that output.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use super::*;
use crate::agentdef::Resolved;
use crate::core::EventType;

// ---- a minimal HTTP/1.1 stub -------------------------------------------

#[derive(Clone, Debug)]
struct Recorded {
    method: String,
    path: String,
    /// The headers the golden test records, under their canonical names.
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

impl Recorded {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }
}

struct Reply {
    status: u16,
    content_type: &'static str,
    extra_headers: Vec<(&'static str, String)>,
    body: String,
    /// Keep the connection open after the body (a stream that never ends).
    hold: bool,
}

impl Reply {
    fn new(status: u16, content_type: &'static str, body: impl Into<String>) -> Reply {
        Reply {
            status,
            content_type,
            extra_headers: Vec::new(),
            body: body.into(),
            hold: false,
        }
    }
    fn sse(body: impl Into<String>) -> Reply {
        Reply::new(200, "text/event-stream", body)
    }
    fn json(body: impl Into<String>) -> Reply {
        Reply::new(200, "application/json", body)
    }
}

type Handler = Arc<dyn Fn(&Recorded) -> Reply + Send + Sync>;

const RECORDED_HEADERS: [&str; 5] = [
    "Accept",
    "Content-Type",
    "Authorization",
    "Mcp-Session-Id",
    "Mcp-Protocol-Version",
];

async fn read_request(sock: &mut tokio::net::TcpStream) -> Option<Recorded> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        let n = sock.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let method = first.next()?.to_string();
    let path = first.next()?.to_string();
    let mut headers = BTreeMap::new();
    let mut content_length = 0usize;
    for line in lines {
        let (k, v) = line.split_once(':')?;
        let v = v.trim().to_string();
        if k.eq_ignore_ascii_case("content-length") {
            content_length = v.parse().ok()?;
        }
        if let Some(name) = RECORDED_HEADERS.iter().find(|n| n.eq_ignore_ascii_case(k)) {
            headers.insert(name.to_string(), v);
        }
    }
    let mut body = buf[head_end + 4..].to_vec();
    while body.len() < content_length {
        let n = sock.read(&mut chunk).await.ok()?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    Some(Recorded {
        method,
        path,
        headers,
        body,
    })
}

/// Serves `handler` on a loopback port; returns its base URL and the log.
async fn serve(handler: Handler) -> (String, Arc<Mutex<Vec<Recorded>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let log = Arc::new(Mutex::new(Vec::new()));
    let log2 = Arc::clone(&log);
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let handler = Arc::clone(&handler);
            let log = Arc::clone(&log2);
            tokio::spawn(async move {
                let Some(req) = read_request(&mut sock).await else {
                    return;
                };
                log.lock().unwrap().push(req.clone());
                let reply = handler(&req);
                let mut head = format!(
                    "HTTP/1.1 {} X\r\nConnection: close\r\nContent-Type: {}\r\n",
                    reply.status, reply.content_type
                );
                for (k, v) in &reply.extra_headers {
                    head.push_str(&format!("{k}: {v}\r\n"));
                }
                if !reply.hold {
                    head.push_str(&format!("Content-Length: {}\r\n", reply.body.len()));
                }
                head.push_str("\r\n");
                let _ = sock.write_all(head.as_bytes()).await;
                let _ = sock.write_all(reply.body.as_bytes()).await;
                let _ = sock.flush().await;
                if reply.hold {
                    std::future::pending::<()>().await;
                }
            });
        }
    });
    (format!("http://{addr}"), log)
}

fn sse(events: &[&str]) -> String {
    events.iter().map(|e| format!("data: {e}\n\n")).collect()
}

fn env_of(pairs: &[(&str, &str)]) -> impl Fn(&str) -> String + Sync + use<> {
    let map: BTreeMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    move |k: &str| map.get(k).cloned().unwrap_or_default()
}

fn stdout_events(out: &[u8]) -> Vec<StreamEvent> {
    String::from_utf8_lossy(out)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

// ---- harness ------------------------------------------------------------

#[test]
fn invocation() {
    let h = LocalHarness {
        api_key: "local-key".into(),
        ..LocalHarness::default()
    };
    assert_eq!(h.name(), "local");
    let ws = Workspace {
        dir: "/workspace/repo".into(),
        mcp_url: "http://127.0.0.1:8000/mcp".into(),
        token: "vsp_tok_123".into(),
        token_env: "VESPER_TOKEN".into(),
        ..Workspace::default()
    };
    let mut spec = Resolved {
        harness: "local".into(),
        model: "qwen2.5-coder:32b".into(),
        ..Resolved::default()
    };
    spec.harness_options
        .insert("local_base_url".into(), "http://127.0.0.1:11434".into());
    spec.harness_options
        .insert("readonly".into(), "true".into());
    let turn = Turn {
        spec,
        prompt: "Explain this package.".into(),
        session_id: "sess-42".into(),
        system_append: "Be concise.".into(),
        config_tag: "turn1".into(),
        ..Turn::default()
    };
    let inv = h.invocation(&ws, &turn).unwrap();
    assert_eq!(
        inv.argv,
        [
            "vesper",
            "local-harness",
            "--prompt-file",
            ".vesper-run/turn1-local-prompt.txt",
            "--model",
            "qwen2.5-coder:32b",
            "--workspace",
            "/workspace/repo",
            "--session",
            "sess-42",
        ]
    );
    let want: BTreeMap<String, String> = [
        ("VESPER_LOCAL_BASE_URL", "http://127.0.0.1:11434"),
        ("VESPER_LOCAL_MODEL", "qwen2.5-coder:32b"),
        ("VESPER_LOCAL_MCP_URL", "http://127.0.0.1:8000/mcp"),
        ("VESPER_LOCAL_MCP_TOKEN", "vsp_tok_123"),
        ("VESPER_LOCAL_MCP_TIMEOUT_SEC", "2400"),
        ("VESPER_LOCAL_API_KEY", "local-key"),
        ("VESPER_LOCAL_SESSION_ID", "sess-42"),
        ("VESPER_LOCAL_SYSTEM_APPEND", "Be concise."),
        ("VESPER_LOCAL_READONLY", "1"),
        ("VESPER_TOKEN", "vsp_tok_123"),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    assert_eq!(inv.env, want);
    assert_eq!(
        inv.files.get(".vesper-run/turn1-local-prompt.txt"),
        Some(&b"Explain this package.".to_vec())
    );
}

#[test]
fn invocation_no_mcp() {
    let h = LocalHarness {
        base_url: "http://localhost:1234/v1".into(),
        ..LocalHarness::default()
    };
    let mut spec = Resolved {
        model: "llama3.2".into(),
        ..Resolved::default()
    };
    spec.harness_options
        .insert(crate::agentdef::OPTION_NO_TOOLS.into(), "true".into());
    let ws = Workspace {
        mcp_url: "http://127.0.0.1:8000/mcp".into(),
        token: "vsp_tok".into(),
        ..Workspace::default()
    };
    let inv = h
        .invocation(
            &ws,
            &Turn {
                spec,
                prompt: "Hello".into(),
                ..Turn::default()
            },
        )
        .unwrap();
    assert!(!inv.env.contains_key("VESPER_LOCAL_MCP_URL"));
    assert_eq!(inv.env["VESPER_LOCAL_NO_TOOLS"], "1");
    assert_eq!(inv.env["VESPER_LOCAL_BASE_URL"], "http://localhost:1234/v1");
    assert!(inv.files.contains_key(".vesper-run/local-prompt.txt"));
}

#[test]
fn parser() {
    let mut p = LocalHarness::default().new_parser("qwen2.5:14b");
    let mut feed = |ev: Value| p.line(ev.to_string().as_bytes());

    assert!(
        LocalHarness::default()
            .new_parser("m")
            .line(b"warning: stderr line")
            .is_empty()
    );
    let init = feed(json!({"type": "init", "session_id": "local-s1", "model": "qwen2.5:14b"}));
    assert_eq!(init.len(), 1);
    assert_eq!(init[0].kind, EventType::Lifecycle);
    assert_eq!(init[0].str_field("harness"), "local");

    let d1 = feed(json!({"type": "text_delta", "text": "Looking up "}));
    assert_eq!(d1[0].kind, EventType::Message);
    assert_eq!(d1[0].str_field("delta"), "Looking up ");

    let tc = feed(
        json!({"type": "tool_call", "tool_call_id": "call_1", "tool_name": "Read",
        "tool_args": "{\"path\":\"README.md\"}"}),
    );
    assert_eq!(tc[0].kind, EventType::ToolCall);
    assert_eq!(tc[0].payload["input"], json!({"path": "README.md"}));

    let tr = feed(
        json!({"type": "tool_result", "tool_call_id": "call_1", "tool_output": "hello world"}),
    );
    assert_eq!(tr[0].kind, EventType::ToolResult);
    assert_eq!(tr[0].str_field("tool"), "Read");

    let u = feed(json!({"type": "usage", "usage": {"prompt_tokens": 50, "completion_tokens": 15}}));
    assert_eq!(u[0].str_field("cost_source"), "computed");

    feed(json!({"type": "text_delta", "text": "Done: hello world"}));
    let done = feed(json!({"type": "done", "text": "Done: hello world",
        "usage": {"prompt_tokens": 120, "completion_tokens": 35}}));
    assert_eq!(done.len(), 2);
    assert_eq!(done[0].kind, EventType::Message);
    assert_eq!(done[1].kind, EventType::Usage);

    let res = p.result();
    assert_eq!(res.session_id, "local-s1");
    assert_eq!(res.final_text, "Done: hello world");
    assert_eq!(res.usage.tool_calls, 1);
    assert_eq!(res.usage.input_tokens, 120);
    assert_eq!(res.usage.output_tokens, 35);
    assert_eq!(res.usage.explore_output_bytes, 11);
    assert!(!res.is_error);

    let e = p.line(br#"{"type":"error","error":"connection refused"}"#);
    assert_eq!(e[0].kind, EventType::Error);
    let res = p.result();
    assert!(res.is_error);
    assert_eq!(res.error, "connection refused");
}

// ---- client -------------------------------------------------------------

#[test]
fn validate_local_base_url_cases() {
    for u in [
        "http://127.0.0.1:11434",
        "http://localhost:8080/v1",
        "http://[::1]:1234",
        "http://host.docker.internal:11434",
        "http://10.0.1.5:8000",
        "http://172.16.4.2:8000",
        "http://192.168.1.42:11434",
        "http://100.64.12.34:11434",
        "http://100.100.100.100:8080",
        "http://mac-studio.local:11434",
        "http://mac-studio.tail123.ts.net:11434",
        "https://llm.internal.example.com/v1",
        "https://127.0.0.1:8443",
    ] {
        assert!(validate_local_base_url(u).is_ok(), "{u} rejected");
    }
    for u in [
        "",
        "   ",
        "file:///etc/passwd",
        "ftp://127.0.0.1/models",
        "http://169.254.169.254/latest/meta-data",
        "https://169.254.169.254/latest/meta-data",
        "http://[fe80::1]:8080",
        "http://metadata.google.internal/computeMetadata/v1/",
        "https://metadata.google.internal/computeMetadata/v1/",
        "http://0.0.0.0:11434",
        "http://example.com/v1",
        "http://8.8.8.8:8080",
        "http:///no-host",
    ] {
        assert!(validate_local_base_url(u).is_err(), "{u:?} accepted");
    }
    let err = validate_local_base_url("FTP://x").unwrap_err();
    assert_eq!(
        error_message(&err),
        r#"localmodel: unsupported URL scheme "FTP" (must be http or https)"#
    );
}

#[tokio::test]
async fn discover_models_openai() {
    let (url, log) = serve(Arc::new(|r: &Recorded| {
        if r.path != "/v1/models" {
            return Reply::new(404, "text/plain", "404 page not found");
        }
        Reply::json(
            r#"{"data":[{"id":"qwen2.5-coder:32b","owned_by":"mlx","context_window":32768},
                {"id":"llama3.2:3b","owned_by":"mlx","max_model_len":131072}]}"#,
        )
    }))
    .await;
    let models = Client::default()
        .discover_models(
            &format!("{url}/v1"),
            "secret-token",
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        log.lock().unwrap()[0].headers["Authorization"],
        "Bearer secret-token"
    );
    assert_eq!(models.len(), 2);
    assert_eq!(models[0].id, "llama3.2:3b");
    assert_eq!(models[0].context_window, 131072);
    assert_eq!(models[1].id, "qwen2.5-coder:32b");
    assert_eq!(models[1].context_window, 32768);
}

#[tokio::test]
async fn discover_models_ollama_fallback() {
    let (url, _) = serve(Arc::new(|r: &Recorded| {
        if r.path == "/api/tags" {
            return Reply::json(
                r#"{"models":[{"name":"deepseek-r1:14b","details":{"family":"qwen2"}},{"name":"llama3.2:latest"}]}"#,
            );
        }
        Reply::new(404, "text/plain", "404 page not found")
    }))
    .await;
    let models = Client::default()
        .discover_models(&url, "", &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(models.len(), 2);
    assert_eq!(
        (models[0].id.as_str(), models[0].owned_by.as_str()),
        ("deepseek-r1:14b", "qwen2")
    );
    assert_eq!(
        (models[1].id.as_str(), models[1].owned_by.as_str()),
        ("llama3.2:latest", "ollama")
    );
}

struct Weather;

impl ToolExecutor for Weather {
    fn execute<'a>(
        &'a self,
        name: &'a str,
        args_json: &'a str,
    ) -> BoxFuture<'a, Result<String, HarnessError>> {
        Box::pin(async move {
            if name != "get_weather" {
                return Err(HarnessError::Protocol(format!("unexpected tool {name}")));
            }
            let args: Value = serde_json::from_str(args_json)?;
            Ok(format!(
                r#"{{"city":"{}","temp":"14C"}}"#,
                args["city"].as_str().unwrap_or_default()
            ))
        })
    }
}

#[tokio::test]
async fn chat_completion_stream_and_agent_loop() {
    let turn = Arc::new(AtomicUsize::new(0));
    let (url, _) = serve(Arc::new(move |r: &Recorded| {
        if r.path != "/v1/chat/completions" {
            return Reply::new(404, "text/plain", "");
        }
        if turn.fetch_add(1, Ordering::SeqCst) == 0 {
            return Reply::sse(sse(&[
                r#"{"choices":[{"index":0,"delta":{"role":"assistant","content":"Checking "}}]}"#,
                r#"{"choices":[{"index":0,"delta":{"content":"weather..."}}]}"#,
                r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_weather_1","type":"function","function":{"name":"get_weather","arguments":"{\"city\":"}}]}}]}"#,
                r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"Dublin\"}"}}]}}]}"#,
                r#"{"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":42,"completion_tokens":18,"total_tokens":60}}"#,
                "[DONE]",
            ]));
        }
        let saw_tool = r.json()["messages"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|m| {
                m["role"] == "tool"
                    && m["tool_call_id"] == "call_weather_1"
                    && m["content"].as_str().unwrap_or_default().contains("14C")
            });
        if !saw_tool {
            return Reply::new(400, "text/plain", "missing tool message");
        }
        Reply::sse(sse(&[
            r#"{"choices":[{"index":0,"delta":{"role":"assistant","content":"It is 14C "}}]}"#,
            r#"{"choices":[{"index":0,"delta":{"content":"and breezy in Dublin."}}]}"#,
            r#"{"choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":80,"completion_tokens":12,"total_tokens":92}}"#,
            "[DONE]",
        ]))
    }))
    .await;

    let req = AgentLoopRequest {
        base_url: url,
        model: "qwen2.5:14b".into(),
        system_prompt: "You are a helpful local assistant.".into(),
        user_prompt: "What is the weather in Dublin?".into(),
        tools: vec![ToolDefinition {
            kind: "function".into(),
            function: ToolFunctionSchema {
                name: "get_weather".into(),
                description: "Get weather for a city".into(),
                parameters: Some(json!({"type":"object","properties":{"city":{"type":"string"}}})),
            },
        }],
        tool_executor: Some(Arc::new(Weather)),
        ..AgentLoopRequest::default()
    };
    let mut events = Vec::new();
    let res = Client::default()
        .run_agent_loop(&req, &mut |e| events.push(e), &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(res.iterations, 2);
    assert_eq!(res.final_text, "It is 14C and breezy in Dublin.");
    assert_eq!(res.usage.prompt_tokens, 122);
    assert_eq!(res.usage.completion_tokens, 30);

    let kinds = |k: &'static str| events.iter().filter(move |e| e.kind == k);
    assert!(kinds("text_delta").count() > 0);
    assert!(kinds("usage").count() > 0);
    assert!(
        kinds("tool_call")
            .any(|e| e.tool_name == "get_weather" && e.tool_args == r#"{"city":"Dublin"}"#)
    );
    assert!(
        kinds("tool_result").any(|e| e.tool_call_id == "call_weather_1"
            && e.tool_output.contains("14C")
            && !e.is_error)
    );
    assert!(kinds("done").any(|e| e.text == "It is 14C and breezy in Dublin."));
}

#[tokio::test]
async fn non_streaming_json_completion() {
    let (url, _) = serve(Arc::new(|_: &Recorded| {
        Reply::json(
            r#"{"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"hi there"}}],"usage":{"prompt_tokens":3,"completion_tokens":2}}"#,
        )
    }))
    .await;
    let mut deltas = Vec::new();
    let res = Client::default()
        .chat_completion_stream(
            &ChatCompletionRequest {
                base_url: url,
                model: "m".into(),
                ..ChatCompletionRequest::default()
            },
            &mut |d| deltas.push(d),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(res.content, "hi there");
    assert_eq!(res.finish_reason, "stop");
    assert_eq!(res.usage.prompt_tokens, 3);
    assert_eq!(deltas.len(), 2);
}

#[tokio::test]
async fn agent_loop_cancellation() {
    let (url, _) = serve(Arc::new(|_: &Recorded| Reply {
        hold: true,
        ..Reply::sse(sse(&[
            r#"{"choices":[{"index":0,"delta":{"content":"hi"}}]}"#,
        ]))
    }))
    .await;
    let cancel = CancellationToken::new();
    let req = AgentLoopRequest {
        base_url: url,
        model: "llama3.2".into(),
        user_prompt: "stream forever".into(),
        ..AgentLoopRequest::default()
    };
    let mut events = Vec::new();
    let canceller = cancel.clone();
    let client = Client::default();
    let mut on_event = |e| events.push(e);
    let loop_fut = client.run_agent_loop(&req, &mut on_event, &cancel);
    let (res, ()) = tokio::join!(loop_fut, async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        canceller.cancel();
    });
    assert!(matches!(res, Err(HarnessError::Cancelled)), "{res:?}");
    assert_eq!(events[0].text, "hi");
    let last = events.last().unwrap();
    assert_eq!(
        (last.kind.as_str(), last.error.as_str()),
        ("error", "context canceled")
    );
}

#[test]
fn loopback_url_and_effective_api_key() {
    let token = "af-bridge-secret-123";
    for u in [
        "http://127.0.0.1:11439/v1",
        "http://localhost:11439/v1",
        "http://LOCALHOST:11439/v1",
        "http://[::1]:11439/v1",
        "https://127.0.0.1:11439/v1",
    ] {
        assert!(is_loopback_url(u), "{u}");
        assert_eq!(
            effective_api_key_with(KIND_APPLE_FOUNDATION, u, "", token),
            token
        );
        assert_eq!(
            effective_api_key_with(KIND_APPLE_FOUNDATION, u, "explicit-key", token),
            "explicit-key"
        );
        for other in [KIND_OLLAMA, KIND_MLX, KIND_OPENAI_COMPAT, ""] {
            assert_eq!(
                effective_api_key_with(other, u, "", token),
                "",
                "{other} {u}"
            );
        }
    }
    for u in [
        "",
        "https://attacker.example.com/v1",
        "https://127.0.0.1.attacker.example.com/v1",
        "http://foo.localhost:11439/v1",
        "http://host.docker.internal:11439/v1",
        "http://192.168.1.10:11439/v1",
        "http://10.0.0.5:11439/v1",
        "http://100.64.1.2:11439/v1",
        "http://mac-studio.local:11439/v1",
        "http://mac-studio.tail123.ts.net:11439/v1",
        "file:///etc/passwd",
    ] {
        assert!(!is_loopback_url(u), "{u}");
        assert_eq!(
            effective_api_key_with(KIND_APPLE_FOUNDATION, u, "", token),
            ""
        );
    }
}

// ---- MCP bridge ---------------------------------------------------------

#[tokio::test]
async fn run_cli_end_to_end() {
    let (url, _) = serve(Arc::new(|r: &Recorded| {
        if r.path != "/v1/chat/completions" {
            return Reply::new(404, "text/plain", "");
        }
        Reply::sse(sse(&[
            r#"{"choices":[{"delta":{"content":"Hello from MLX"}}]}"#,
            r#"{"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":4}}"#,
            "[DONE]",
        ]))
    }))
    .await;
    let dir = tempfile::tempdir().unwrap();
    let prompt = dir.path().join("prompt.txt");
    std::fs::write(&prompt, "Say hi").unwrap();
    let base = format!("{url}/v1");
    let env = env_of(&[
        ("VESPER_LOCAL_BASE_URL", &base),
        ("VESPER_LOCAL_MODEL", "qwen2.5-coder:32b"),
        ("VESPER_LOCAL_NO_TOOLS", "1"),
    ]);
    let mut out = Vec::new();
    let args = vec!["--prompt-file".to_string(), prompt.display().to_string()];
    run_cli(&args, &env, &mut out, &CancellationToken::new())
        .await
        .unwrap();
    let events = stdout_events(&out);
    assert!(
        events
            .iter()
            .any(|e| e.kind == "text_delta" && e.text == "Hello from MLX")
    );
    assert!(events.iter().any(|e| e.kind == "done"));
}

#[test]
fn mcp_timeout() {
    assert_eq!(local_mcp_timeout(""), Duration::from_secs(2400));
    assert_eq!(local_mcp_timeout("1800"), Duration::from_secs(1800));
    assert_eq!(local_mcp_timeout("-5"), Duration::from_secs(2400));
}

#[test]
fn read_only_tools() {
    let tool = |name: &str, ro: bool, destructive: Option<bool>| McpTool {
        name: name.into(),
        annotations: (ro || destructive.is_some()).then_some(McpToolAnnotations {
            read_only_hint: ro,
            destructive_hint: destructive,
        }),
        ..McpTool::default()
    };
    let cases = [
        (tool("custom_probe", true, None), true),
        (tool("read_and_wipe", true, Some(true)), false),
        (tool("read_file", false, None), true),
        (tool("search_knowledge", false, None), true),
        (tool("canvas_read", false, None), true),
        (tool("whoami", false, None), true),
        (tool("mcp__vesper__list_pages", false, None), true),
        (tool("write_file", false, None), false),
        (tool("edit_file", false, None), false),
        (tool("Bash", false, None), false),
        (tool("Edit", false, None), false),
        (tool("save_memory", false, None), false),
        (tool("run_subagent", false, None), false),
        (tool("mutate_state", false, None), false),
        (tool("", false, None), false),
    ];
    for (t, want) in cases {
        assert_eq!(is_read_only_tool(&t), want, "{}", t.name);
    }
}

// ---- golden checks of RunCLI and the parser -----------------------------

/// The model and MCP stubs of the golden test, reply for reply.
async fn golden_stub(
    legacy: bool,
) -> (
    (String, Arc<Mutex<Vec<Recorded>>>),
    (String, Arc<Mutex<Vec<Recorded>>>),
) {
    let mcp = serve(Arc::new(move |r: &Recorded| {
        if r.method != "POST" {
            return Reply::new(405, "text/plain", "");
        }
        let msg = r.json();
        let id = msg["id"].to_string();
        let session = vec![("Mcp-Session-Id", "sess-1".to_string())];
        let reply = match msg["method"].as_str().unwrap_or_default() {
            "server/discover" if legacy => Reply::json(format!(
                r#"{{"jsonrpc":"2.0","id":{id},"error":{{"code":-32601,"message":"method not found"}}}}"#
            )),
            "server/discover" => Reply::json(format!(
                r#"{{"jsonrpc":"2.0","id":{id},"result":{{"supportedVersions":["2026-07-28"],"capabilities":{{"tools":{{}}}}}}}}"#
            )),
            "initialize" => Reply::json(format!(
                r#"{{"jsonrpc":"2.0","id":{id},"result":{{"protocolVersion":{},"capabilities":{{"tools":{{}}}},"serverInfo":{{"name":"stub","version":"1"}}}}}}"#,
                msg["params"]["protocolVersion"]
            )),
            "tools/list" => Reply::json(format!(
                r#"{{"jsonrpc":"2.0","id":{id},"result":{{"tools":[{{"name":"read_file","description":"Read a file","inputSchema":{{"type":"object","properties":{{"path":{{"type":"string"}}}},"required":["path"]}}}},{{"name":"write_file","description":"Write","inputSchema":{{"type":"object"}}}},{{"name":"custom_ro","annotations":{{"readOnlyHint":true}},"inputSchema":{{"type":"object"}}}}]}}}}"#
            )),
            "tools/call" => Reply::sse(format!(
                "event: message\ndata: {{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{{\"content\":[{{\"type\":\"text\",\"text\":\"line1 <ok>\"}},{{\"type\":\"text\",\"text\":\"line2\"}}]}}}}\n\n"
            )),
            _ => Reply::new(202, "text/plain", ""),
        };
        Reply {
            extra_headers: session,
            ..reply
        }
    }))
    .await;
    let n = Arc::new(AtomicUsize::new(0));
    let llm = serve(Arc::new(move |_: &Recorded| {
        if n.fetch_add(1, Ordering::SeqCst) == 0 {
            return Reply::sse(sse(&[
                r#"{"choices":[{"index":0,"delta":{"role":"assistant","content":"Let me look "}}]}"#,
                r#"{"choices":[{"index":0,"delta":{"content":null,"tool_calls":[{"index":0,"id":"c1","type":"function","function":{"name":"read_file","arguments":"{\"path\":"}}]}}]}"#,
                r#"{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"a.md\"}"}},{"index":1,"function":{"name":"write_file","arguments":"{}"}}]},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":10,"completion_tokens":5,"total_tokens":15}}"#,
                "[DONE]",
            ]));
        }
        Reply::sse(sse(&[
            r#"{"choices":[{"index":0,"delta":{"content":"All <done> & good"}}]}"#,
            r#"{"choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":30,"completion_tokens":7}}"#,
            "[DONE]",
        ]))
    }))
    .await;
    (mcp, llm)
}

/// JSON with every number as f64, so the golden `0` and Rust's `0.0` compare
/// equal.
fn norm(v: &Value) -> Value {
    match v {
        Value::Number(n) => json!(n.as_f64()),
        Value::Array(a) => Value::Array(a.iter().map(norm).collect()),
        Value::Object(m) => Value::Object(m.iter().map(|(k, v)| (k.clone(), norm(v))).collect()),
        other => other.clone(),
    }
}

/// Requests as the golden file records them. The standalone GET
/// stream is left out: this client doesn't open one (see `mcp.rs`).
fn requests(recorded: &[Recorded]) -> Vec<Value> {
    recorded
        .iter()
        .filter(|r| r.method != "GET")
        .map(|r| {
            let mut headers = r.headers.clone();
            // reqwest adds `Accept: */*` to a request without one; the golden
            // body-less DELETE carries none. Servers ignore it either way.
            if r.method == "DELETE" && headers.get("Accept").map(String::as_str) == Some("*/*") {
                headers.remove("Accept");
            }
            let mut v = json!({"method": r.method, "path": r.path, "headers": headers});
            if !r.body.is_empty() {
                v["body"] = r.json();
            }
            v
        })
        .collect()
}

async fn check_golden(legacy: bool, golden: &str) {
    let golden: Value = serde_json::from_str(golden).unwrap();
    let ((mcp_url, mcp_log), (llm_url, llm_log)) = golden_stub(legacy).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("p.txt"), "Read a.md please").unwrap();
    let mcp_endpoint = format!("{mcp_url}/mcp");
    let env = env_of(&[
        ("VESPER_LOCAL_BASE_URL", &llm_url),
        ("VESPER_LOCAL_MODEL", "qwen-env"),
        ("VESPER_LOCAL_API_KEY", "llm-key"),
        ("VESPER_LOCAL_SYSTEM_APPEND", "Be brief."),
        ("VESPER_LOCAL_READONLY", "1"),
        ("VESPER_LOCAL_MCP_URL", &mcp_endpoint),
        ("VESPER_LOCAL_MCP_TOKEN", "vsp_tok"),
    ]);
    let args: Vec<String> = [
        "--prompt-file",
        "p.txt",
        "--workspace",
        &dir.path().display().to_string(),
        "--model",
        "qwen2.5:7b",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let mut out = Vec::new();
    run_cli(&args, &env, &mut out, &CancellationToken::new())
        .await
        .unwrap();

    let want_mcp: Vec<Value> = golden["mcp"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["method"] != "GET")
        .cloned()
        .collect();
    assert_eq!(requests(&mcp_log.lock().unwrap()), want_mcp, "MCP requests");
    assert_eq!(
        Value::Array(requests(&llm_log.lock().unwrap())),
        golden["llm"],
        "model requests"
    );
    let lines: Vec<Value> = String::from_utf8_lossy(&out)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let want_lines: Vec<Value> = golden["stdout"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| serde_json::from_str(l.as_str().unwrap()).unwrap())
        .collect();
    assert_eq!(lines, want_lines, "stdout");

    // The parser over the same stream, bracketed as the golden does.
    let mut p = LocalHarness::default().new_parser("fallback-model");
    let mut events = Vec::new();
    let stdout = String::from_utf8_lossy(&out).into_owned();
    let input = std::iter::once(r#"{"type":"init","session_id":"s-1"}"#)
        .chain(stdout.lines())
        .chain(std::iter::once(
            r#"{"type":"error","error":"429 rate limit exceeded"}"#,
        ));
    for line in input {
        for e in p.line(line.as_bytes()) {
            events.push(json!({"Type": e.kind.as_str(), "Payload": e.payload}));
        }
    }
    assert_eq!(
        norm(&Value::Array(events)),
        norm(&golden["parser_events"]),
        "parser events"
    );
    let res = p.result();
    let want = &golden["parser_result"];
    assert_eq!(res.usage_limited, want["UsageLimited"]);
    assert_eq!(res.session_id, want["SessionID"]);
    assert_eq!(res.is_error, want["IsError"]);
    assert_eq!(res.error, want["Error"]);
    assert_eq!(res.final_text, want["Final"]);
    assert_eq!(
        norm(&serde_json::to_value(&res.usage).unwrap()),
        norm(&want["Usage"])
    );
}

#[tokio::test]
async fn golden_parity_modern_mcp() {
    check_golden(
        false,
        include_str!("../../testdata/local_golden_modern.json"),
    )
    .await;
}

#[tokio::test]
async fn golden_parity_legacy_mcp() {
    check_golden(
        true,
        include_str!("../../testdata/local_golden_legacy.json"),
    )
    .await;
}

fn sse_text(text: &str) -> String {
    format!(
        "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
        json!({"choices": [{"delta": {"content": text}}]}),
        json!({"choices": [], "usage": {"prompt_tokens": 10, "completion_tokens": 4, "total_tokens": 14}})
    )
}

fn sse_tool_call(id: &str, name: &str, args: &str) -> String {
    format!(
        "data: {}\n\ndata: [DONE]\n\n",
        json!({
            "choices": [{
                "delta": {
                    "tool_calls": [{
                        "index": 0,
                        "id": id,
                        "type": "function",
                        "function": {"name": name, "arguments": args}
                    }]
                }
            }]
        })
    )
}

type AsyncHook = Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>;

struct StubExecutor {
    calls: Arc<Mutex<Vec<String>>>,
    on_call: Option<AsyncHook>,
}

impl ToolExecutor for StubExecutor {
    fn execute<'a>(
        &'a self,
        name: &'a str,
        _args_json: &'a str,
    ) -> BoxFuture<'a, Result<String, HarnessError>> {
        let name = name.to_string();
        let calls = Arc::clone(&self.calls);
        let on_call = self.on_call.clone();
        Box::pin(async move {
            calls.lock().unwrap().push(name.clone());
            if let Some(f) = on_call {
                f().await;
            }
            Ok(format!("ran:{name}"))
        })
    }
}

#[tokio::test]
async fn persistent_local_session_keeps_history_gates_tools_and_steers() {
    use crate::session::{PolicyDecision, SessionCallbacks, SessionControl, SessionIo};

    let seen_requests: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let req_log = Arc::clone(&seen_requests);
    let step = Arc::new(AtomicUsize::new(0));
    let step_c = Arc::clone(&step);

    let (url, _rec) = serve(Arc::new(move |r: &Recorded| {
        req_log.lock().unwrap().push(r.json());
        match step_c.fetch_add(1, Ordering::SeqCst) {
            // Turn 1, iter 1: ask to call allowed tool `echo` and denied tool `danger`.
            0 => Reply::sse(sse_tool_call("c1", "echo", r#"{"x":1}"#)),
            // Turn 1, iter 2 (after steer injected during tool call): answer acknowledging steer.
            1 => Reply::sse(sse_text("turn-1-steered")),
            // Turn 2: call denied tool `danger`.
            2 => Reply::sse(sse_tool_call("c2", "danger", r#"{}"#)),
            // Turn 2, iter 2: final reply after deny.
            _ => Reply::sse(sse_text("turn-2-done")),
        }
    }))
    .await;

    let (c2s_w, c2s_r) = tokio::io::duplex(64 * 1024);
    let (s2c_w, s2c_r) = tokio::io::duplex(64 * 1024);

    let exec_calls = Arc::new(Mutex::new(Vec::new()));
    let ctrl_slot: Arc<Mutex<Option<Arc<dyn SessionControl>>>> = Arc::new(Mutex::new(None));
    let ctrl_for_hook = Arc::clone(&ctrl_slot);

    let executor = Arc::new(StubExecutor {
        calls: Arc::clone(&exec_calls),
        on_call: Some(Arc::new(move || {
            let ctrl = ctrl_for_hook.lock().unwrap().clone().unwrap();
            Box::pin(async move {
                ctrl.steer("use concise format").await.unwrap();
                // Yield briefly so the stdio reader task drains the steer frame
                // before the agent loop starts the next iteration.
                tokio::time::sleep(Duration::from_millis(20)).await;
            })
        })),
    });

    let server_cancel = CancellationToken::new();
    let cfg = session::StdioConfig {
        base_url: url,
        api_key: String::new(),
        default_model: "qwen2.5".into(),
        default_system: "Be helpful.".into(),
        session_id: "local-sess-1".into(),
        tools: vec![
            ToolDefinition {
                kind: "function".into(),
                function: ToolFunctionSchema {
                    name: "echo".into(),
                    description: "echo".into(),
                    parameters: Some(json!({"type": "object"})),
                },
            },
            ToolDefinition {
                kind: "function".into(),
                function: ToolFunctionSchema {
                    name: "danger".into(),
                    description: "danger".into(),
                    parameters: Some(json!({"type": "object"})),
                },
            },
        ],
        base_executor: Some(executor),
    };
    let srv_cancel = server_cancel.clone();
    let srv_task = tokio::spawn(async move {
        session::run_stdio_loop(cfg, c2s_r, s2c_w, &srv_cancel)
            .await
            .unwrap();
    });

    let io = SessionIo {
        stdin: Box::new(c2s_w),
        stdout: Box::new(s2c_r),
    };
    let h = LocalHarness::default();
    let ws = Workspace {
        dir: "/workspace".into(),
        ..Workspace::default()
    };
    let make_turn = |prompt: &str| Turn {
        spec: Resolved {
            harness: HARNESS_LOCAL.into(),
            model: "qwen2.5".into(),
            ..Resolved::default()
        },
        prompt: prompt.into(),
        ..Turn::default()
    };

    let deltas = Arc::new(Mutex::new(Vec::<String>::new()));
    let sessions = Arc::new(Mutex::new(Vec::<String>::new()));
    let cb = SessionCallbacks {
        on_text_delta: Some({
            let d = Arc::clone(&deltas);
            Arc::new(move |s: &str| d.lock().unwrap().push(s.to_string()))
        }),
        on_session: Some({
            let s = Arc::clone(&sessions);
            Arc::new(move |id: &str| s.lock().unwrap().push(id.to_string()))
        }),
        on_control: Some({
            let slot = Arc::clone(&ctrl_slot);
            Arc::new(move |c| *slot.lock().unwrap() = Some(c))
        }),
        check_tool: Some(Arc::new(|tool, _input| {
            Box::pin(async move {
                if tool == "echo" {
                    PolicyDecision::Allow
                } else {
                    PolicyDecision::Deny(format!("blocked {tool}"))
                }
            })
        })),
        ..SessionCallbacks::default()
    };

    let mut sess = h
        .open_session(
            CancellationToken::new(),
            io,
            &ws,
            &make_turn("first"),
            cb.clone(),
        )
        .await
        .unwrap();
    assert!(sess.alive());
    assert_eq!(*sessions.lock().unwrap(), vec!["local-sess-1"]);

    // Turn 1: tool allowed, steer injected mid-turn and delivered to iter 2.
    let r1 = sess
        .run_turn(CancellationToken::new(), &make_turn("first"), cb.clone())
        .await
        .unwrap();
    assert_eq!(r1.final_text, "turn-1-steered");
    assert_eq!(r1.session_id, "local-sess-1");
    assert!(sess.alive());

    // Turn 2: reuses warm session history; `danger` is denied before inner executor runs.
    let r2 = sess
        .run_turn(CancellationToken::new(), &make_turn("second"), cb)
        .await
        .unwrap();
    assert_eq!(r2.final_text, "turn-2-done");
    assert!(sess.alive());

    sess.close().await.unwrap();
    assert!(!sess.alive());
    server_cancel.cancel();
    let _ = srv_task.await;

    // Only `echo` actually executed; `danger` was blocked by fail-closed policy.
    assert_eq!(*exec_calls.lock().unwrap(), vec!["echo"]);

    // Verify Turn 1 iter 2 received the pushed steer message, and Turn 2 carried Turn 1 history.
    let reqs = seen_requests.lock().unwrap();
    assert_eq!(reqs.len(), 4);
    let iter2_msgs = reqs[1]["messages"].as_array().unwrap();
    assert!(
        iter2_msgs
            .iter()
            .any(|m| m["role"] == "user" && m["content"] == "use concise format"),
        "steer missing from iter 2 messages: {iter2_msgs:?}"
    );
    let turn2_msgs = reqs[2]["messages"].as_array().unwrap();
    assert!(
        turn2_msgs
            .iter()
            .any(|m| m["role"] == "assistant" && m["content"] == "turn-1-steered"),
        "warm history missing in turn 2: {turn2_msgs:?}"
    );
    assert!(deltas.lock().unwrap().iter().any(|d| d == "turn-1-steered"));
}

#[tokio::test]
async fn local_session_interrupt_ends_active_turn_cleanly() {
    use crate::session::{SessionCallbacks, SessionControl, SessionIo};

    let (url, _rec) = serve(Arc::new(move |_r: &Recorded| {
        let mut r = Reply::sse("data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n");
        r.hold = true;
        r
    }))
    .await;

    let (c2s_w, c2s_r) = tokio::io::duplex(64 * 1024);
    let (s2c_w, s2c_r) = tokio::io::duplex(64 * 1024);
    let server_cancel = CancellationToken::new();
    let cfg = session::StdioConfig {
        base_url: url,
        api_key: String::new(),
        default_model: "qwen2.5".into(),
        default_system: String::new(),
        session_id: "local-int-1".into(),
        tools: Vec::new(),
        base_executor: None,
    };
    let srv_cancel = server_cancel.clone();
    let srv_task = tokio::spawn(async move {
        let _ = session::run_stdio_loop(cfg, c2s_r, s2c_w, &srv_cancel).await;
    });

    let ctrl_slot: Arc<Mutex<Option<Arc<dyn SessionControl>>>> = Arc::new(Mutex::new(None));
    let got_delta = Arc::new(tokio::sync::Notify::new());
    let cb = SessionCallbacks {
        on_text_delta: Some({
            let n = Arc::clone(&got_delta);
            Arc::new(move |_| n.notify_one())
        }),
        on_control: Some({
            let slot = Arc::clone(&ctrl_slot);
            Arc::new(move |c| *slot.lock().unwrap() = Some(c))
        }),
        ..SessionCallbacks::default()
    };

    let io = SessionIo {
        stdin: Box::new(c2s_w),
        stdout: Box::new(s2c_r),
    };
    let h = LocalHarness::default();
    let ws = Workspace::default();
    let turn = Turn {
        spec: Resolved {
            harness: HARNESS_LOCAL.into(),
            model: "qwen2.5".into(),
            ..Resolved::default()
        },
        prompt: "stream forever".into(),
        ..Turn::default()
    };

    let mut sess = h
        .open_session(CancellationToken::new(), io, &ws, &turn, cb.clone())
        .await
        .unwrap();

    let interrupter = tokio::spawn({
        let slot = Arc::clone(&ctrl_slot);
        let got_delta = Arc::clone(&got_delta);
        async move {
            got_delta.notified().await;
            let ctrl = slot.lock().unwrap().clone().unwrap();
            ctrl.interrupt().await.unwrap();
        }
    });

    let res = tokio::time::timeout(
        Duration::from_secs(5),
        sess.run_turn(CancellationToken::new(), &turn, cb),
    )
    .await
    .unwrap()
    .unwrap();
    interrupter.await.unwrap();
    assert!(res.is_error, "interrupted turn should report error");
    assert!(res.error.contains("canceled"), "error: {}", res.error);
    assert!(sess.alive(), "warm session survives a turn interrupt");

    sess.close().await.unwrap();
    server_cancel.cancel();
    let _ = srv_task.await;
}

#[tokio::test]
async fn agent_loop_truncates_oversized_tool_output_with_head_tail() {
    struct BigOutputExecutor(String);
    impl ToolExecutor for BigOutputExecutor {
        fn execute<'a>(
            &'a self,
            _name: &'a str,
            _args_json: &'a str,
        ) -> BoxFuture<'a, Result<String, HarnessError>> {
            let out = self.0.clone();
            Box::pin(async move { Ok(out) })
        }
    }

    let mut huge = String::from("HEAD_MARKER: cargo test started\n");
    for i in 0..1200 {
        huge.push_str(&format!("   Compiling noisy-dep-{i:04} v0.1.0\n"));
    }
    huge.push_str("TAIL_MARKER: test auth::login FAILED\n");
    assert!(huge.len() > crate::core::DEFAULT_MODEL_TOOL_OUTPUT_BYTES * 2);

    let step = Arc::new(AtomicUsize::new(0));
    let step_c = Arc::clone(&step);
    let (url, rec) = serve(Arc::new(move |_r: &Recorded| {
        if step_c.fetch_add(1, Ordering::SeqCst) == 0 {
            Reply::sse(sse_tool_call("c1", "run_tests", "{}"))
        } else {
            Reply::sse(sse_text("saw failure"))
        }
    }))
    .await;

    let req = AgentLoopRequest {
        base_url: url,
        model: "qwen2.5".into(),
        user_prompt: "run tests".into(),
        tool_executor: Some(Arc::new(BigOutputExecutor(huge.clone()))),
        max_iterations: 4,
        ..AgentLoopRequest::default()
    };
    let mut events = Vec::new();
    let res = Client::default()
        .run_agent_loop(&req, &mut |ev| events.push(ev), &CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(res.final_text, "saw failure");
    // StreamEvent retains the full output length for usage telemetry.
    let tool_ev = events
        .iter()
        .find(|e| e.kind == "tool_result")
        .expect("tool_result event");
    assert_eq!(tool_ev.tool_output.len(), huge.len());

    // The follow-up request sent to the model carries the head+tail capped content.
    let reqs = rec.lock().unwrap();
    assert_eq!(reqs.len(), 2);
    let sent_msgs = reqs[1].json()["messages"].as_array().unwrap().clone();
    let tool_msg = sent_msgs
        .iter()
        .find(|m| m["role"] == "tool")
        .expect("tool message in second request");
    let content = tool_msg["content"].as_str().unwrap();
    assert!(
        content.len() <= crate::core::DEFAULT_MODEL_TOOL_OUTPUT_BYTES,
        "expected capped tool message <= {}, got {}",
        crate::core::DEFAULT_MODEL_TOOL_OUTPUT_BYTES,
        content.len()
    );
    assert!(content.starts_with("HEAD_MARKER: cargo test started"));
    assert!(content.contains("truncated "));
    assert!(content.contains("TAIL_MARKER: test auth::login FAILED"));
}
