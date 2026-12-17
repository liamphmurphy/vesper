//! Tests for `signin.rs`: the output readers and, against a database, a
//! sign-in run through a fake login container.

use std::collections::HashMap;
use std::sync::Mutex as StdMutex;
use std::sync::atomic::AtomicBool;

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio::io::duplex;

use super::*;
use crate::engine::backend::ProcessReader;
use crate::engine::test_support::setup;

#[test]
fn terminal_text_turns_cursor_moves_into_spaces_and_drops_escapes() {
    assert_eq!(terminal_text("a\x1b[3Cb"), "a   b");
    assert_eq!(terminal_text("a\x1b[Cb"), "a b");
    assert_eq!(terminal_text("\x1b[31mred\x1b[0m\r\nok"), "red\nok");
    assert_eq!(terminal_text("\x1b]0;title\x07text"), "text");
    // A runaway cursor move is capped.
    assert_eq!(terminal_text("\x1b[9999C").len(), 200);
}

#[test]
fn output_tail_keeps_three_lines_and_hides_logins() {
    assert_eq!(output_tail("a\n\n b \nc\nd\n"), "b c d");
    let tail = output_tail("token ghp_abcdef123 and sk-ant-xyz_1 VESPER_GH_TOKEN=gho_zzz");
    assert!(
        !tail.contains("ghp_") && !tail.contains("sk-ant-") && !tail.contains("gho_"),
        "{tail}"
    );
    assert!(output_tail(&"x".repeat(1000)).len() <= 300);
}

#[test]
fn prompts_are_read_from_each_providers_output() {
    let claude = "Open https://claude.ai/oauth/authorize?code=true&x=1 to sign in";
    assert_eq!(
        Provider::Claude.prompt(claude),
        Some((
            "https://claude.ai/oauth/authorize?code=true&x=1".into(),
            String::new()
        ))
    );
    let codex = "Open https://auth.openai.com/codex/device\nEnter this one-time code (expires)\n   ABCD-12345\n";
    assert_eq!(
        Provider::Codex.prompt(codex),
        Some((
            "https://auth.openai.com/codex/device".into(),
            "ABCD-12345".into()
        ))
    );
    // The link alone isn't a prompt for a provider that also needs a code.
    assert_eq!(
        Provider::Codex.prompt("https://auth.openai.com/codex/device"),
        None
    );
    let gh = "! First copy your one-time code: AB12-CD34\nOpen https://github.com/login/device";
    assert_eq!(
        Provider::Github.prompt(gh),
        Some(("https://github.com/login/device".into(), "AB12-CD34".into()))
    );
    assert!(
        Provider::Antigravity
            .prompt("go to https://accounts.google.com/o/oauth2/v2/auth?x=1 now")
            .is_some()
    );
    assert_eq!(Provider::Claude.prompt("nothing yet"), None);
}

#[test]
fn only_each_providers_own_host_is_allowed() {
    for (p, link, ok) in [
        (Provider::Claude, "https://claude.ai/x", true),
        (Provider::Claude, "https://claude.com/x", true),
        (Provider::Claude, "http://claude.ai/x", false),
        (Provider::Claude, "https://claude.ai.evil.io/x", false),
        (Provider::Claude, "https://user@claude.ai/x", false),
        (Provider::Codex, "https://auth.openai.com/a", true),
        (Provider::Codex, "https://openai.com/a", false),
        (Provider::Github, "https://github.com/login/device", true),
        (
            Provider::Github,
            "https://github.com/settings/tokens",
            false,
        ),
        (
            Provider::Antigravity,
            "https://accounts.google.com/o/oauth2/v2/auth",
            true,
        ),
        (
            Provider::Antigravity,
            "https://accounts.google.com/signin",
            false,
        ),
        (Provider::Github, "not a url", false),
    ] {
        assert_eq!(p.url_allowed(link), ok, "{p:?} {link}");
    }
}

#[test]
fn only_login_files_go_in_the_antigravity_bundle() {
    for (rel, size, ok) in [
        (".config/antigravity/oauth_creds.json", 100, true),
        (".config/antigravity/logs/a.json", 100, false),
        (".config/antigravity/settings.json", 100, false),
        (".config/antigravity/state.db", 100, false),
        (".config/antigravity/empty", 0, false),
        (".config/antigravity/huge", 13 << 10, false),
        ("../escape", 10, false),
    ] {
        assert_eq!(is_antigravity_login_file(rel, size), ok, "{rel}");
    }
    let mut files = HashMap::new();
    files.insert(
        ".config/antigravity/oauth_creds.json".to_string(),
        b"{\"a\":1}".to_vec(),
    );
    files.insert(
        ".config/antigravity/bin".to_string(),
        vec![0xff, 0xfe, 0x00],
    );
    files.insert(".config/antigravity/logs/x".to_string(), b"skip".to_vec());
    let raw = build_antigravity_auth_bundle(&files).unwrap();
    let auth = crate::chatmodels::parse_antigravity_auth(&raw).unwrap();
    assert_eq!(auth.files.len(), 1);
    assert_eq!(auth.files_b64.len(), 1);
    assert_eq!(
        build_antigravity_auth_bundle(&HashMap::new()).unwrap_err(),
        "Antigravity didn't save any login files"
    );
}

/// A login container that prints `script` and exits with `exit` once told.
struct FakeLogin {
    output: StdMutex<Option<ProcessReader>>,
    exit: i32,
    release: Arc<tokio::sync::Notify>,
    killed: AtomicBool,
}

impl LoginProcess for FakeLogin {
    fn take_output(&self) -> Option<ProcessReader> {
        self.output.lock().unwrap().take()
    }
    fn take_input(&self) -> Option<ProcessWriter> {
        None
    }
    fn wait(&self) -> BoxFuture<'_, io::Result<i32>> {
        Box::pin(async move {
            self.release.notified().await;
            Ok(self.exit)
        })
    }
    fn read_file<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        _file: &'a str,
    ) -> BoxFuture<'a, io::Result<Vec<u8>>> {
        Box::pin(async { Err(io::Error::other("no files")) })
    }
    fn kill(&self) -> io::Result<()> {
        self.killed.store(true, Ordering::SeqCst);
        self.release.notify_one();
        Ok(())
    }
    fn close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

struct FakeStarter {
    script: String,
    exit: i32,
}

impl LoginStarter for FakeStarter {
    fn start_login<'a>(
        &'a self,
        _ctx: &'a CancellationToken,
        _spec: LoginSpec,
    ) -> BoxFuture<'a, io::Result<Box<dyn LoginProcess>>> {
        Box::pin(async move {
            let (mut tx, rx) = duplex(64 << 10);
            tokio::io::AsyncWriteExt::write_all(&mut tx, self.script.as_bytes())
                .await
                .unwrap();
            let release = Arc::new(tokio::sync::Notify::new());
            // The CLI exits shortly after printing, like gh does.
            let r = Arc::clone(&release);
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(1200)).await;
                drop(tx);
                r.notify_one();
            });
            Ok(Box::new(FakeLogin {
                output: StdMutex::new(Some(Box::new(rx))),
                exit: self.exit,
                release,
                killed: AtomicBool::new(false),
            }) as Box<dyn LoginProcess>)
        })
    }
}

#[derive(Default)]
struct MemStore(StdMutex<Vec<(String, String)>>);

impl SecretStorer for MemStore {
    fn store<'a>(
        &'a self,
        _ws: Uuid,
        _by: Uuid,
        name: &'a str,
        value: &'a str,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            self.0.lock().unwrap().push((name.into(), value.into()));
            Ok(())
        })
    }
}

async fn pending(e: &crate::engine::test_support::Env, provider: &str) -> SignInRow {
    sqlx::query(
        "INSERT INTO sign_ins (workspace_id, provider, requested_by, expires_at)
         VALUES ($1, $2, $3, now() + interval '5 minutes')",
    )
    .bind(e.ws)
    .bind(provider)
    .bind(e.me)
    .execute(&e.pool)
    .await
    .unwrap();
    qr::claim_sign_in(&e.pool, "runner-1")
        .await
        .unwrap()
        .unwrap()
}

async fn row(e: &crate::engine::test_support::Env, id: Uuid) -> (String, String, String, String) {
    sqlx::query_as("SELECT status, error, url, user_code FROM sign_ins WHERE id = $1")
        .bind(id)
        .fetch_one(&e.pool)
        .await
        .unwrap()
}

const GH_OK: &str = "! First copy your one-time code: AB12-CD34\nOpen https://github.com/login/device\n\nVESPER_GH_TOKEN=ghp_abc123\n";

#[tokio::test]
async fn a_github_sign_in_shows_its_code_and_stores_the_token() {
    let Some(e) = setup().await else { return };
    let s = pending(&e, "github").await;
    let store = MemStore::default();
    let starter = FakeStarter {
        script: GH_OK.into(),
        exit: 0,
    };
    e.runner
        .run_sign_in(&e.ctx, &starter, &store, s.clone())
        .await;
    let (status, error, url, code) = row(&e, s.id).await;
    assert_eq!((status.as_str(), error.as_str()), ("done", ""), "{error}");
    assert_eq!(url, "https://github.com/login/device");
    assert_eq!(code, "AB12-CD34");
    assert_eq!(
        *store.0.lock().unwrap(),
        [("git:pat".to_string(), "ghp_abc123".to_string())]
    );
    e.finish().await;
}

#[tokio::test]
async fn a_lookalike_link_is_never_relayed_to_the_person() {
    let Some(e) = setup().await else { return };
    let s = pending(&e, "claude").await;
    let store = MemStore::default();
    let starter = FakeStarter {
        script: "visit https://claude.ai.evil.io/login now".into(),
        exit: 0,
    };
    e.runner
        .run_sign_in(&e.ctx, &starter, &store, s.clone())
        .await;
    let (status, error, url, _) = row(&e, s.id).await;
    assert_eq!(status, "failed");
    // A host that isn't Claude's never matches the prompt, so the CLI ends
    // without a link rather than sending the person somewhere else.
    assert!(
        error.starts_with("The sign-in ended before showing a link"),
        "{error}"
    );
    assert_eq!(url, "");
    assert!(store.0.lock().unwrap().is_empty());
    e.finish().await;
}

#[tokio::test]
async fn a_cli_that_fails_after_its_prompt_reports_why_without_leaking_the_login() {
    let Some(e) = setup().await else { return };
    let s = pending(&e, "github").await;
    let store = MemStore::default();
    let script = format!("{GH_OK}error: VESPER_GH_TOKEN=ghp_secret failed\n");
    let starter = FakeStarter { script, exit: 1 };
    e.runner
        .run_sign_in(&e.ctx, &starter, &store, s.clone())
        .await;
    let (status, error, ..) = row(&e, s.id).await;
    assert_eq!(status, "failed");
    assert!(
        error.starts_with("Sign-in didn't finish. gh auth login exited with 1"),
        "{error}"
    );
    assert!(!error.contains("ghp_"), "{error}");
    assert!(store.0.lock().unwrap().is_empty());
    e.finish().await;
}

#[tokio::test]
async fn an_unknown_provider_fails_without_starting_a_container() {
    let Some(e) = setup().await else { return };
    let mut s = pending(&e, "github").await;
    s.provider = "mystery".into();
    let store = MemStore::default();
    let starter = FakeStarter {
        script: String::new(),
        exit: 0,
    };
    e.runner
        .run_sign_in(&e.ctx, &starter, &store, s.clone())
        .await;
    let (status, error, ..) = row(&e, s.id).await;
    assert_eq!(
        (status.as_str(), error.as_str()),
        ("failed", "Unknown provider mystery.")
    );
    e.finish().await;
}

const CLAUDE_CREDS: &str = r#"{"claudeAiOauth":{"accessToken":"sk-ant-oat01-a","refreshToken":"sk-ant-ort01-r","expiresAt":1}}"#;
const CODEX_CREDS: &str = r#"{"auth_mode":"chatgpt","tokens":{"refresh_token":"r"}}"#;

#[test]
fn job_payloads_name_where_each_login_lives() {
    let c = Provider::Claude.job_payload("signin-1", false);
    assert_eq!(c["tty"], true);
    assert_eq!(c["label"], "signin-1");
    assert_eq!(c["argv"], serde_json::json!(Provider::Claude.argv(false)));
    assert_eq!(
        c["cred_path"],
        format!("{HOME_PATH}/{CLAUDE_AUTH_PATH}").as_str()
    );
    let x = Provider::Codex.job_payload("l", false);
    assert_eq!(x["tty"], false);
    assert_eq!(
        x["cred_path"],
        format!("{HOME_PATH}/{CODEX_AUTH_PATH}").as_str()
    );
    let g = Provider::Github.job_payload("l", false);
    assert!(g.get("cred_path").is_none() && g.get("antigravity_bundle").is_none());
    let a = Provider::Antigravity.job_payload("l", false);
    assert_eq!(a["antigravity_bundle"], true);
    assert!(a.get("cred_path").is_none());
}

#[test]
fn a_login_from_a_node_job_is_checked_like_a_local_one() {
    assert_eq!(
        Provider::Claude.login_from_job(0, "", Some(CLAUDE_CREDS)),
        Ok(CLAUDE_CREDS.to_string())
    );
    assert_eq!(
        Provider::Claude
            .login_from_job(0, "", Some("sk-ant-oat01-abc"))
            .unwrap_err(),
        "Claude didn't save a subscription login"
    );
    assert!(Provider::Claude.login_from_job(0, "", None).is_err());
    assert_eq!(
        Provider::Claude
            .login_from_job(2, "", Some(CLAUDE_CREDS))
            .unwrap_err(),
        "claude auth login exited with 2"
    );
    assert_eq!(
        Provider::Codex.login_from_job(0, "", Some(CODEX_CREDS)),
        Ok(CODEX_CREDS.to_string())
    );
    assert_eq!(
        Provider::Codex
            .login_from_job(0, "", Some(r#"{"auth_mode":"apikey"}"#))
            .unwrap_err(),
        "Codex didn't save a ChatGPT login"
    );
    assert_eq!(
        Provider::Github.login_from_job(0, GH_OK, None),
        Ok("ghp_abc123".to_string())
    );
    assert_eq!(
        Provider::Github
            .login_from_job(0, "nothing", None)
            .unwrap_err(),
        "gh didn't print a token"
    );
    assert_eq!(
        Provider::Github.login_from_job(1, GH_OK, None).unwrap_err(),
        "gh auth login exited with 1"
    );
    let mut files = HashMap::new();
    files.insert(
        ".config/antigravity/oauth_creds.json".to_string(),
        b"{\"a\":1}".to_vec(),
    );
    let bundle = build_antigravity_auth_bundle(&files).unwrap();
    assert_eq!(
        Provider::Antigravity.login_from_job(0, "", Some(&bundle)),
        Ok(bundle.clone())
    );
    for bad in [None, Some(""), Some("{}"), Some("not json")] {
        assert_eq!(
            Provider::Antigravity
                .login_from_job(0, "", bad)
                .unwrap_err(),
            "Antigravity didn't save any login files",
            "{bad:?}"
        );
    }
}

/// A Node Link whose sign-in job prints `output`, then waits to be told
/// (by `want_inputs` inputs, or a cancel) before returning `result`.
struct FakeJobs {
    capable: bool,
    output: String,
    want_inputs: usize,
    result: NodeJobResult,
    inputs: StdMutex<Vec<String>>,
    cancelled: AtomicBool,
    release: tokio::sync::Notify,
}

impl FakeJobs {
    fn new(output: &str, want_inputs: usize, result_output: Value) -> Self {
        FakeJobs {
            capable: true,
            output: output.into(),
            want_inputs,
            result: NodeJobResult {
                job_id: String::new(),
                kind: NodeJobKind::SignIn,
                ok: true,
                output: result_output,
                error: None,
            },
            inputs: StdMutex::new(Vec::new()),
            cancelled: AtomicBool::new(false),
            release: tokio::sync::Notify::new(),
        }
    }
}

impl SignInJobs for FakeJobs {
    fn has_capable_node(&self, _ws: Uuid) -> bool {
        self.capable
    }
    fn dispatch(
        &self,
        _ws: Uuid,
        req: NodeJobRequest,
        events: mpsc::UnboundedSender<NodeJobEvent>,
        _timeout: Duration,
    ) -> BoxFuture<'_, Result<NodeJobResult, NodeJobError>> {
        Box::pin(async move {
            assert_eq!(req.kind, NodeJobKind::SignIn);
            // Split mid-escape and mid-line: the joined output is what's read.
            let (a, b) = self.output.split_at(self.output.len() / 2);
            for part in [format!("\x1b[0m{a}"), b.to_string()] {
                let _ = events.send(NodeJobEvent {
                    job_id: req.job_id.clone(),
                    kind: NodeJobKind::SignIn,
                    event_type: "output".into(),
                    payload: json!({ "text": part }),
                });
            }
            self.release.notified().await;
            if self.cancelled.load(Ordering::SeqCst) {
                return Err(NodeJobError::ChannelClosed(req.job_id));
            }
            Ok(NodeJobResult {
                job_id: req.job_id,
                ..self.result.clone()
            })
        })
    }
    fn send_input(&self, _job_id: &str, payload: Value) -> BoxFuture<'_, Result<(), NodeJobError>> {
        let text = payload["text"].as_str().unwrap_or_default().to_string();
        Box::pin(async move {
            let n = {
                let mut inputs = self.inputs.lock().unwrap();
                inputs.push(text);
                inputs.len()
            };
            if n >= self.want_inputs {
                self.release.notify_one();
            }
            Ok(())
        })
    }
    fn cancel_job(&self, _job_id: &str) -> BoxFuture<'_, Result<(), NodeJobError>> {
        Box::pin(async move {
            self.cancelled.store(true, Ordering::SeqCst);
            self.release.notify_one();
            Ok(())
        })
    }
}

const CLAUDE_OUT: &str =
    "Open https://claude.ai/oauth/authorize?code=true&x=1 to sign in\nPaste code:";

async fn wait_for_url(e: &crate::engine::test_support::Env, id: Uuid) {
    for _ in 0..100 {
        if !row(e, id).await.2.is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the sign-in never showed its link");
}

#[tokio::test]
async fn a_node_sign_in_relays_the_link_types_the_code_and_stores_the_login() {
    let Some(e) = setup().await else { return };
    let s = pending(&e, "claude").await;
    let jobs = FakeJobs::new(
        CLAUDE_OUT,
        2,
        json!({ "exit_code": 0, "credentials": CLAUDE_CREDS }),
    );
    let store = MemStore::default();
    let driver = drive_node_sign_in(&e.pool, &jobs, &store, s.clone());
    let person = async {
        wait_for_url(&e, s.id).await;
        sqlx::query("UPDATE sign_ins SET pasted_code = 'abc#123' WHERE id = $1")
            .bind(s.id)
            .execute(&e.pool)
            .await
            .unwrap();
    };
    tokio::join!(driver, person);
    let (status, error, url, _) = row(&e, s.id).await;
    assert_eq!((status.as_str(), error.as_str()), ("done", ""), "{error}");
    assert_eq!(url, "https://claude.ai/oauth/authorize?code=true&x=1");
    assert_eq!(*jobs.inputs.lock().unwrap(), ["abc#123", "\r"]);
    assert_eq!(
        *store.0.lock().unwrap(),
        [(
            Provider::Claude.secret().to_string(),
            CLAUDE_CREDS.to_string()
        )]
    );
    e.finish().await;
}

#[tokio::test]
async fn a_node_sign_in_cancelled_from_the_api_stops_the_job() {
    let Some(e) = setup().await else { return };
    let s = pending(&e, "claude").await;
    let jobs = FakeJobs::new(CLAUDE_OUT, 2, json!({ "exit_code": 0 }));
    let store = MemStore::default();
    let driver = drive_node_sign_in(&e.pool, &jobs, &store, s.clone());
    let person = async {
        wait_for_url(&e, s.id).await;
        sqlx::query("UPDATE sign_ins SET status = 'cancelled' WHERE id = $1")
            .bind(s.id)
            .execute(&e.pool)
            .await
            .unwrap();
    };
    tokio::join!(driver, person);
    assert!(jobs.cancelled.load(Ordering::SeqCst));
    assert_eq!(row(&e, s.id).await.0, "cancelled");
    assert!(store.0.lock().unwrap().is_empty());
    e.finish().await;
}

#[tokio::test]
async fn a_node_sign_in_never_relays_a_lookalike_link() {
    let Some(e) = setup().await else { return };
    let s = pending(&e, "claude").await;
    let jobs = FakeJobs::new(
        "visit https://claude.ai.evil.io/login now",
        0,
        json!({ "exit_code": 0, "credentials": CLAUDE_CREDS }),
    );
    jobs.release.notify_one();
    let store = MemStore::default();
    drive_node_sign_in(&e.pool, &jobs, &store, s.clone()).await;
    let (status, error, url, _) = row(&e, s.id).await;
    assert_eq!(status, "failed");
    assert!(
        error.starts_with("The sign-in ended before showing a link"),
        "{error}"
    );
    assert_eq!(url, "");
    assert!(store.0.lock().unwrap().is_empty());
    e.finish().await;
}

#[tokio::test]
async fn a_node_sign_in_that_fails_reports_why_without_leaking_the_login() {
    let Some(e) = setup().await else { return };
    let s = pending(&e, "github").await;
    let out = format!("{GH_OK}error: VESPER_GH_TOKEN=ghp_secret failed\n");
    let jobs = FakeJobs::new(&out, 0, json!({ "exit_code": 1 }));
    // Let the CLI "exit" only after the prompt was relayed.
    let store = MemStore::default();
    let driver = drive_node_sign_in(&e.pool, &jobs, &store, s.clone());
    let exit = async {
        wait_for_url(&e, s.id).await;
        jobs.release.notify_one();
    };
    tokio::join!(driver, exit);
    let (status, error, ..) = row(&e, s.id).await;
    assert_eq!(status, "failed");
    assert!(
        error.starts_with("Sign-in didn't finish. gh auth login exited with 1"),
        "{error}"
    );
    assert!(!error.contains("ghp_"), "{error}");
    assert!(store.0.lock().unwrap().is_empty());
    e.finish().await;
}

#[tokio::test]
async fn a_node_sign_in_without_a_capable_node_fails_clearly() {
    let Some(e) = setup().await else { return };
    let s = pending(&e, "claude").await;
    let mut jobs = FakeJobs::new("", 2, json!({}));
    jobs.capable = false;
    drive_node_sign_in(&e.pool, &jobs, &MemStore::default(), s.clone()).await;
    let (status, error, ..) = row(&e, s.id).await;
    assert_eq!(status, "failed");
    assert!(
        error.starts_with("Signing in needs an active Vesper runner"),
        "{error}"
    );
    e.finish().await;
}

#[test]
fn workflow_scope_is_opt_in_and_github_only() {
    for provider in [
        Provider::Claude,
        Provider::Codex,
        Provider::Antigravity,
        Provider::Github,
    ] {
        let normal = provider.job_payload("login", false);
        assert!(!normal.to_string().contains("--scopes"));
        let opted_in = provider.job_payload("login", true);
        if provider == Provider::Github {
            let script = opted_in["argv"][2].as_str().unwrap();
            assert!(script.contains("--scopes workflow &&"));
            assert_eq!(
                script.replace(" --scopes workflow", ""),
                normal["argv"][2].as_str().unwrap()
            );
        } else {
            assert_eq!(normal, opted_in);
        }
    }
}

#[tokio::test]
async fn github_consent_lasts_only_for_the_requested_sign_in() {
    let Some(e) = setup().await else { return };
    for workflow in [true, false] {
        sqlx::query("INSERT INTO sign_ins (workspace_id, provider, requested_by, expires_at, github_workflow)
            VALUES ($1, 'github', $2, now() + interval '5 minutes', $3)")
            .bind(e.ws).bind(e.me).bind(workflow).execute(&e.pool).await.unwrap();
        let s = qr::claim_sign_in(&e.pool, "runner-1")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(s.github_workflow, workflow);
        sqlx::query("UPDATE sign_ins SET status = 'cancelled' WHERE id = $1")
            .bind(s.id)
            .execute(&e.pool)
            .await
            .unwrap();
    }
    e.finish().await;
}
