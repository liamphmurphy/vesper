#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! End-to-end integration tests for `vesper_runner::codemode` against the real
//! `vesper-sandbox` binary (ported from `server/internal/codemode/codemode_test.go`).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use vesper_runner::codemode::{
    self, CallEvent, CodeModeError, Invoker, Limits, Request, ScriptResult, Status,
};

fn ensure_sandbox_bin() -> PathBuf {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        if let Ok(found) = codemode::resolve_bin() {
            return found;
        }
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("Cargo.toml");
        let status = std::process::Command::new("cargo")
            .args(["build", "--manifest-path"])
            .arg(&manifest)
            .args(["-p", "vesper-sandbox"])
            .status()
            .expect("spawn cargo build -p vesper-sandbox");
        assert!(status.success(), "cargo build -p vesper-sandbox failed");
        codemode::resolve_bin().expect("vesper-sandbox binary after build")
    })
    .clone()
}

fn echo(delay: Duration) -> Invoker {
    Arc::new(move |tool, args| {
        Box::pin(async move {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let parsed_args: Value = serde_json::from_str(&args).unwrap_or(Value::Null);
            Ok(json!({ "tool": tool, "args": parsed_args }).to_string())
        })
    })
}

async fn run_default(code: &str) -> ScriptResult {
    codemode::run(
        Request {
            code: code.to_string(),
            tools: vec![
                "read_page".into(),
                "search_knowledge".into(),
                "mail_read_thread".into(),
            ],
            untrusted: None,
            invoke: echo(Duration::ZERO),
            observe: None,
            limits: Limits::default(),
            sandbox_bin: Some(ensure_sandbox_bin()),
        },
        CancellationToken::new(),
    )
    .await
    .expect("codemode::run")
}

#[tokio::test]
async fn returns_result_logs_and_calls() {
    let res = run_default(
        r#"
        console.log("reading", 2, { pages: true });
        const page = await tools.read_page({ ref: "Notes/A" });
        return { tool: page.tool, ref: page.args.ref };
        "#,
    )
    .await;
    assert_eq!(res.status, Status::Ok, "err: {}", res.error);
    assert_eq!(res.result, json!({"tool": "read_page", "ref": "Notes/A"}));
    assert_eq!(res.logs, vec![r#"reading 2 {"pages":true}"#]);
    assert_eq!(res.tool_calls.len(), 1);
    assert_eq!(res.tool_calls[0].tool, "read_page");
    assert!(res.tool_calls[0].ok);
    assert!(!res.tainted);
}

#[tokio::test]
async fn calls_tools_in_parallel() {
    let delay = Duration::from_millis(120);
    let bin = ensure_sandbox_bin();
    let res = codemode::run(
        Request {
            code: r#"
                const pages = await Promise.all([1, 2, 3, 4, 5, 6, 7, 8].map((i) => tools.read_page({ ref: "p" + i })));
                return pages.length;
            "#
            .into(),
            tools: vec!["read_page".into()],
            untrusted: None,
            invoke: echo(delay),
            observe: None,
            limits: Limits::default(),
            sandbox_bin: Some(bin),
        },
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(res.status, Status::Ok);
    assert_eq!(res.result, json!(8));
    // 8 sequential calls would take >= 960ms; parallel should finish well under 600ms.
    assert!(
        res.duration_ms < 700,
        "took {}ms; calls did not run in parallel",
        res.duration_ms
    );
}

#[tokio::test]
async fn refuses_tools_outside_list() {
    let calls = Arc::new(AtomicI32::new(0));
    let calls_ref = Arc::clone(&calls);
    let invoker: Invoker = Arc::new(move |_, _| {
        calls_ref.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok("{}".into()) })
    });
    let res = codemode::run(
        Request {
            code: r#"
                try { await tools.patch_page({ ref: "x" }); return "called"; }
                catch (e) { return [Object.keys(tools), e.message]; }
            "#
            .into(),
            tools: vec![
                "read_page".into(),
                "search_knowledge".into(),
                "mail_read_thread".into(),
            ],
            untrusted: None,
            invoke: invoker,
            observe: None,
            limits: Limits::default(),
            sandbox_bin: Some(ensure_sandbox_bin()),
        },
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(res.status, Status::Ok);
    let text = res.result.to_string();
    assert!(text.contains("tools.patch_page isn't available in run_script"));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn enforces_tool_call_timeout_result_and_log_limits() {
    let bin = ensure_sandbox_bin();

    // Tool call limit.
    let res = codemode::run(
        Request {
            code: r#"
                const out = [];
                for (let i = 0; i < 5; i++) out.push(await tools.read_page({ ref: "p" + i }).then(() => "ok", (e) => e.message));
                return out;
            "#
            .into(),
            tools: vec!["read_page".into()],
            untrusted: None,
            invoke: echo(Duration::ZERO),
            observe: None,
            limits: Limits {
                max_tool_calls: 3,
                ..Default::default()
            },
            sandbox_bin: Some(bin.clone()),
        },
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(res.status, Status::LimitExceeded);
    assert!(res.error.contains("more than 3 tool calls"));
    assert_eq!(res.tool_calls.len(), 3);

    // Busy-loop timeout.
    let res = codemode::run(
        Request {
            code: "while (true) {}".into(),
            tools: vec![],
            untrusted: None,
            invoke: echo(Duration::ZERO),
            observe: None,
            limits: Limits {
                timeout: Duration::from_millis(250),
                ..Default::default()
            },
            sandbox_bin: Some(bin.clone()),
        },
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(res.status, Status::Timeout);

    // Result truncation at 16 KB.
    let res = run_default("return 'é'.repeat(20000);").await;
    assert_eq!(res.status, Status::Ok);
    assert!(res.truncated);
    assert!(res.error.contains("over the 16 KB limit"));
    assert!(res.result.as_str().unwrap().len() <= 16 << 10);

    // Log cap at 4 KB.
    let res = run_default("for (let i = 0; i < 1000; i++) console.log('line ' + i);").await;
    assert_eq!(res.status, Status::Ok);
    assert!(res.truncated);
    let total: usize = res.logs.iter().map(String::len).sum();
    assert!(total <= 4 << 10);
}

#[tokio::test]
async fn marks_untrusted_results_and_observes_events() {
    let events: Arc<Mutex<Vec<CallEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let events_ref = Arc::clone(&events);
    let res = codemode::run(
        Request {
            code: r#"
                await Promise.all([
                    tools.read_page({ ref: "a" }),
                    tools.mail_read_thread({ id: "m1" }),
                    tools.mail_read_thread({ id: "m2" }),
                ]);
            "#
            .into(),
            tools: vec!["read_page".into(), "mail_read_thread".into()],
            untrusted: Some(Arc::new(|t| t.starts_with("mail_"))),
            invoke: echo(Duration::ZERO),
            observe: Some(Arc::new(move |ev| {
                events_ref.lock().unwrap().push(ev);
            })),
            limits: Limits::default(),
            sandbox_bin: Some(ensure_sandbox_bin()),
        },
        CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(res.status, Status::Ok);
    assert!(res.tainted);
    assert_eq!(res.taint_sources, vec!["mail_read_thread"]);

    let evs = events.lock().unwrap();
    let mut starts = HashMap::new();
    let mut finishes = HashMap::new();
    for e in evs.iter() {
        if e.done {
            finishes.insert(e.id, e.call.ok);
        } else {
            starts.insert(e.id, e.args.clone());
        }
    }
    assert_eq!(starts.len(), 3);
    assert_eq!(finishes.len(), 3);
    assert!(finishes.values().all(|ok| *ok));
}

#[tokio::test]
async fn returns_cancelled_when_caller_cancels() {
    let cancel = CancellationToken::new();
    let cancel_bg = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(80)).await;
        cancel_bg.cancel();
    });
    let err = codemode::run(
        Request {
            code: "await tools.read_page({});".into(),
            tools: vec!["read_page".into()],
            untrusted: None,
            invoke: echo(Duration::from_secs(60)),
            observe: None,
            limits: Limits::default(),
            sandbox_bin: Some(ensure_sandbox_bin()),
        },
        cancel,
    )
    .await
    .unwrap_err();
    assert!(matches!(err, CodeModeError::Cancelled));
}
