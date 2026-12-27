//! Tests for `prepare.rs`: SSH setup and the chat secret plan and scrub. The setup scripts run
//! under a real `sh` and `git`, as they do on the fake backend.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

use super::*;
use crate::store::runner::SecretsForRunRow;
use vesper_harness::agentdef::OptionalFeature;
use vesper_harness::agentdef::ResolvedScope;
use vesper_harness::agentdef::Source;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "a")
        .env("GIT_AUTHOR_EMAIL", "a@x")
        .env("GIT_COMMITTER_NAME", "a")
        .env("GIT_COMMITTER_EMAIL", "a@x")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// A repository on `trunk` with one commit.
fn source_repo() -> tempfile::TempDir {
    let src = tempfile::tempdir().unwrap();
    git(src.path(), &["init", "-q", "-b", "trunk"]);
    std::fs::write(src.path().join("hello.txt"), "hi").unwrap();
    git(src.path(), &["add", "."]);
    git(src.path(), &["commit", "-q", "-m", "init"]);
    src
}

#[test]
fn ssh_setup_quotes_paths_with_spaces_for_openssh() {
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;

    let tmp = tempfile::tempdir().unwrap();
    let ssh_dir = tmp.path().join("Application Support/vesper/ssh");
    let script = format!("{}\nprintf '%s' \"$GIT_SSH_COMMAND\"\n", ssh_setup());
    let out = Command::new("sh")
        .args(["-eu", "-c", &script])
        .env(SSH_DIR_ENV, &ssh_dir)
        .env(SSH_KEY_ENV, "mock-openssh-key-fixture")
        .output()
        .expect("run ssh_setup");
    assert!(
        out.status.success(),
        "ssh_setup failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let ssh_cmd = String::from_utf8(out.stdout).expect("utf8 GIT_SSH_COMMAND");
    assert!(ssh_dir.join("known_hosts").is_file());
    assert!(ssh_dir.join("id").is_file());

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback ssh banner");
    let port = listener.local_addr().expect("local addr").port();
    let server = std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.write_all(b"SSH-2.0-OpenSSH_9.0\r\n");
            let _ = stream.flush();
            let mut buf = [0u8; 256];
            let _ = stream.read(&mut buf);
        }
    });

    let full_cmd =
        format!("{ssh_cmd} -F /dev/null -v -p {port} -o GlobalKnownHostsFile=none 127.0.0.1");
    let probe = Command::new("sh")
        .args(["-c", &full_cmd])
        .output()
        .expect("invoke sh -c GIT_SSH_COMMAND");
    // Unblock `accept()` if `ssh` exited before connecting.
    let _ = std::net::TcpStream::connect(("127.0.0.1", port));
    let _ = server.join();

    let stderr = String::from_utf8_lossy(&probe.stderr);
    assert!(
        stderr.contains("Authenticating to 127.0.0.1"),
        "expected ssh to reach host-key loading for GIT_SSH_COMMAND={ssh_cmd:?}:\n{stderr}"
    );
    assert!(
        !stderr.contains("Warning: Identity file"),
        "OpenSSH split identity file path via GIT_SSH_COMMAND={ssh_cmd:?}:\n{stderr}"
    );
    let failed_user_kh: Vec<&str> = stderr
        .lines()
        .filter(|line| line.contains("load_hostkeys: fopen"))
        .collect();
    assert!(
        failed_user_kh.is_empty(),
        "OpenSSH failed to open UserKnownHostsFile under {} via GIT_SSH_COMMAND={ssh_cmd:?}:\n{}",
        ssh_dir.display(),
        failed_user_kh.join("\n")
    );
}

#[test]
fn branch_name_is_handle_key_and_slug() {
    assert_eq!(
        branch_name("ada", "PAY-12", "Fix the  Login Bug!"),
        "ada/pay-12-fix-the-login-bug"
    );
    // No slug leaves no trailing dash.
    assert_eq!(branch_name("ada", "PAY-12", "!!!"), "ada/pay-12");
    // The slug is cut at 40 bytes without ending on a dash.
    let long = branch_name("a", "K-1", &"word ".repeat(20));
    assert_eq!(
        long,
        format!("a/k-1-{}", "word-".repeat(8).trim_end_matches('-'))
    );
    assert!(!long.ends_with('-'));
    // A non-ASCII title becomes a slug of its ASCII part.
    assert_eq!(branch_name("a", "K-1", "Zażółć gęślą 2"), "a/k-1-za-g-l-2");
}

#[test]
fn env_name_uppercases_and_trims() {
    assert_eq!(env_name("db:staging"), "DB_STAGING");
    assert_eq!(env_name("git:pat"), "GIT_PAT");
    assert_eq!(env_name(":x-y:"), "X_Y");
}

#[test]
fn chat_setup_hands_the_token_only_to_github_https() {
    for (url, token_is_cleared) in [
        ("https://github.com/a/b", false),
        ("https://gitlab.com/a/b", true),
        ("git@github.com:a/b", true),
    ] {
        let script = chat_repo_setup_script(url, &["feat/x".to_string()], "A", "a@x");
        assert_eq!(script.contains("token=\"\"\n"), token_is_cleared, "{url}");
        assert!(script.contains("mkdir -p .vesper-run/outbox"));
        assert!(script.contains("pre-push"));
    }
}

#[test]
fn chat_setup_tolerates_a_failed_dependency_check() {
    let src = source_repo();
    let dir = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    // A python3 that reports the environment like dependencies.py, then fails
    // on a missing required tool.
    let py = bin.path().join("python3");
    std::fs::write(
        &py,
        "#!/bin/sh\necho 'VESPER_ENVIRONMENT={\"cargo\":false}'\necho 'missing required tool: cargo' >&2\nexit 1\n",
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&py, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let script = chat_repo_setup_script(src.path().to_str().unwrap(), &[], "A", "a@x");
    assert!(script.contains("|| echo '→ dependency setup failed; continuing' >&2"));
    let path = format!(
        "{}:{}",
        bin.path().display(),
        std::env::var("PATH").unwrap()
    );
    let out = Command::new("sh")
        .arg("-c")
        .arg(&script)
        .current_dir(dir.path())
        .env("PATH", path)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stdout}\n{stderr}");
    assert!(stdout.contains("VESPER_ENVIRONMENT="), "{stdout}");
    assert!(stdout.contains("workspace ready"), "{stdout}");
}

#[test]
fn turn_wrapper_execs_the_harness_after_writing_agents_md() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(".vesper-run")).unwrap();
    std::fs::write(dir.path().join(".vesper-run/agents-section.md"), "ours\n").unwrap();
    std::fs::write(dir.path().join(".vesper-run/AGENTS.repo.md"), "theirs\n").unwrap();
    let w = turn_wrapper();
    let out = Command::new(&w[0])
        .args(&w[1..])
        .args(["echo", "ran"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "ran\n");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("AGENTS.md")).unwrap(),
        "ours\n\ntheirs\n"
    );
}

fn spec(harness: &str, scopes: &[(&str, Mode)]) -> Resolved {
    Resolved {
        harness: harness.into(),
        scopes: scopes
            .iter()
            .map(|(scope, mode)| ResolvedScope {
                scope: (*scope).into(),
                mode: mode.clone(),
                source: Source::Agent,
            })
            .collect(),
        ..Resolved::default()
    }
}

fn row(name: &str, grants: Option<&str>) -> SecretsForRunRow {
    SecretsForRunRow {
        id: Uuid::new_v4(),
        name: name.into(),
        grants_scope: grants.map(Into::into),
    }
}

fn names(plan: &[SecretDecision]) -> Vec<&str> {
    plan.iter().map(|d| d.name.as_str()).collect()
}

#[test]
fn harness_key_maps_each_harness_and_refuses_unknown_ones() {
    let k = harness_key(&spec(HARNESS_CODEX, &[])).unwrap();
    assert_eq!(k.secret, "harness:openai");
    assert_eq!(k.env, ["CODEX_API_KEY", "OPENAI_API_KEY"]);
    assert_eq!(
        harness_key(&spec(HARNESS_CLAUDE_CODE, &[])).unwrap().env,
        ["ANTHROPIC_API_KEY"]
    );
    let agy = harness_key(&spec(HARNESS_ANTIGRAVITY, &[])).unwrap();
    assert_eq!(agy.secret, "harness:google");
    assert!(agy.env.is_empty());
    // The local harness has no key; nothing falls back to another's.
    assert_eq!(
        harness_key(&spec(HARNESS_LOCAL, &[])).unwrap(),
        HarnessKey::default()
    );
    assert!(harness_key(&spec("mystery", &[])).is_err());
}

#[test]
fn secrets_are_injected_only_for_allowed_scopes() {
    let spec = spec(
        HARNESS_CODEX,
        &[
            ("repo:write", Mode::Allowed),
            ("db:read", Mode::RequiresApproval),
        ],
    );
    let rows = [
        row("db:staging", Some("db:read")),
        row("git:pat", Some("repo:write")),
        row("git:ssh", Some("repo:write")),
        row("harness:anthropic", None),
        row("harness:openai", None),
        row("ci:token", Some("tests:run")),
        row("unscoped", None),
    ];
    let plan = decide_secrets(&rows, &spec).unwrap();
    // Another harness's key never appears.
    assert_eq!(
        names(&plan),
        [
            "db:staging",
            "git:pat",
            "git:ssh",
            "harness:openai",
            "ci:token",
            "unscoped"
        ]
    );
    let by = |n: &str| plan.iter().find(|d| d.name == n).unwrap();
    assert!(!by("db:staging").injected);
    assert!(by("db:staging").reason.contains("requires approval"));
    assert_eq!(by("git:pat").env, ["GIT_PAT", "GH_TOKEN", "GITHUB_TOKEN"]);
    assert_eq!(by("git:ssh").env, [SSH_KEY_ENV]);
    assert!(by("harness:openai").injected);
    assert_eq!(
        by("harness:openai").env,
        ["CODEX_API_KEY", "OPENAI_API_KEY"]
    );
    assert_eq!(by("harness:openai").reason, "Authenticates codex");
    // A scope the spec doesn't mention is denied.
    assert!(!by("ci:token").injected);
    assert_eq!(by("ci:token").reason, "tests:run is denied");
    assert_eq!(
        by("unscoped").reason,
        "Grants no scope, so it's never injected"
    );
}

#[test]
fn a_chat_keeps_only_its_harness_key_and_git_credentials() {
    let spec = spec(HARNESS_CODEX, &[]);
    let plan: Vec<SecretDecision> = [
        "harness:openai",
        "git:pat",
        "git:ssh",
        "ci:token",
        "db:prod",
    ]
    .iter()
    .map(|n| SecretDecision {
        name: (*n).into(),
        injected: true,
        ..SecretDecision::default()
    })
    .collect();
    let narrowed = narrow_chat_secrets(plan.clone(), &spec);
    assert_eq!(names(&narrowed), ["harness:openai", "git:pat", "git:ssh"]);
    assert_eq!(plan.len(), 5);
}

#[test]
fn chat_git_env_is_scrubbed_to_what_the_repository_can_use() {
    let mk = || {
        HashMap::from(
            [
                ("GH_TOKEN", "a"),
                ("GITHUB_TOKEN", "a"),
                ("GIT_PAT", "a"),
                (SSH_KEY_ENV, "k"),
                ("CODEX_API_KEY", "c"),
            ]
            .map(|(k, v)| (k.to_string(), v.to_string())),
        )
    };
    let key = [SSH_KEY_ENV];
    for (url, want) in [
        (
            "https://github.com/a/b",
            vec!["CODEX_API_KEY", "GH_TOKEN", "GITHUB_TOKEN", "GIT_PAT"],
        ),
        ("git@github.com:a/b", vec!["CODEX_API_KEY", key[0]]),
        ("ssh://git@github.com/a/b", vec!["CODEX_API_KEY", key[0]]),
        ("https://gitlab.com/a/b", vec!["CODEX_API_KEY"]),
        ("https://github.com.evil.io/a/b", vec!["CODEX_API_KEY"]),
        ("", vec!["CODEX_API_KEY"]),
    ] {
        let mut env = mk();
        scrub_git_env(&mut env, url);
        let got: BTreeSet<&str> = env.keys().map(String::as_str).collect();
        let want: BTreeSet<&str> = want.into_iter().collect();
        assert_eq!(got, want, "{url}");
    }
}

#[test]
fn sensitive_values_add_the_tokens_inside_plan_logins() {
    let auth = r#"{"claudeAiOauth":{"accessToken":"claude-access-token","refreshToken":"claude-refresh-token"}}"#;
    let env = HashMap::from([
        (CLAUDE_AUTH_ENV.to_string(), auth.to_string()),
        ("PLAIN".to_string(), "v".to_string()),
    ]);
    let out = sensitive_values(&env);
    assert_eq!(out["PLAIN"], "v");
    assert_eq!(out["claude_access"], "claude-access-token");
    assert_eq!(out["claude_refresh"], "claude-refresh-token");
    // The input is left alone.
    assert_eq!(env.len(), 2);
}

#[test]
fn codex_auth_scope_names_the_project() {
    let ws = Uuid::nil();
    assert_eq!(codex_auth_scope(ws, None), ws.to_string());
    assert_eq!(codex_auth_scope(ws, Some(ws)), format!("{ws}/{ws}"));
    assert_eq!(
        parse_codex_auth_scope(&codex_auth_scope(ws, None)).unwrap(),
        (ws, None)
    );
    assert_eq!(
        parse_codex_auth_scope(&codex_auth_scope(ws, Some(ws))).unwrap(),
        (ws, Some(ws))
    );
    assert!(parse_codex_auth_scope("nope").is_err());
}

mod db {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use futures_util::future::BoxFuture;

    use uuid::Uuid;
    use vesper_core::error::AppError;

    use crate::engine::runner_lifecycle::AttachmentStore;
    use crate::engine::runner_lifecycle::RunCtx;
    use crate::engine::test_support::{Env, setup};
    use crate::runs::chat::{ChatContextRef, ChatInput, ChatMessageInput};

    use crate::store::models::RunTurn;
    use crate::store::runner as qr;

    /// Serves attachment bytes from memory; a key it doesn't hold is gone.
    #[derive(Default)]
    struct MemStore(Mutex<HashMap<String, Vec<u8>>>);

    impl AttachmentStore for MemStore {
        fn delete<'a>(&'a self, _: &'a str, _: &'a str) -> BoxFuture<'a, Result<(), AppError>> {
            Box::pin(async { Ok(()) })
        }

        fn get<'a>(
            &'a self,
            _: &'a str,
            key: &'a str,
            _: u64,
        ) -> BoxFuture<'a, Result<Vec<u8>, AppError>> {
            Box::pin(async move {
                self.0
                    .lock()
                    .unwrap()
                    .get(key)
                    .cloned()
                    .ok_or(AppError::NotFound)
            })
        }
    }

    fn store(e: &mut Env, blobs: &[(&str, &[u8])]) {
        let s = MemStore::default();
        for (k, v) in blobs {
            s.0.lock().unwrap().insert((*k).into(), v.to_vec());
        }
        Arc::get_mut(&mut e.runner)
            .expect("runner not shared yet")
            .attachments = Some(Arc::new(s));
    }

    async fn started(e: &Env, input: ChatInput) -> (RunCtx, RunTurn, Uuid) {
        let chat = e.runs.start_chat(e.ws, e.me, input).await.unwrap();
        let run_id = chat.current_run_id.expect("chat run");
        let turn_id: Uuid = sqlx::query_scalar("SELECT id FROM run_turns WHERE run_id = $1")
            .bind(run_id)
            .fetch_one(&e.pool)
            .await
            .unwrap();
        let turn = qr::lock_turn(&e.pool, turn_id).await.unwrap().unwrap();
        (e.runner.load(run_id).await.unwrap(), turn, chat.id)
    }

    fn message(refs: Vec<ChatContextRef>) -> Option<ChatMessageInput> {
        let mut msg = ChatMessageInput::with_body("look".into());
        msg.context_refs = refs;
        Some(msg)
    }

    async fn attach(e: &Env, chat: Uuid, name: &str, ctype: &str, size: i64, key: &str) {
        sqlx::query(
            "INSERT INTO chat_attachments (workspace_id, user_id, message_id, filename, content_type, size_bytes, blob_key)
             SELECT $1, $2, id, $3, $4, $5, $6 FROM chat_messages WHERE session_id = $7 AND role = 'user'",
        )
        .bind(e.ws)
        .bind(e.me)
        .bind(name)
        .bind(ctype)
        .bind(size)
        .bind(key)
        .bind(chat)
        .execute(&e.pool)
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn chat_turn_attachments_land_under_the_turn_and_report_missing_bytes() {
        let Some(mut e) = setup().await else { return };
        store(&mut e, &[("k-notes", b"some notes")]);
        let (_, turn, chat) = started(
            &e,
            ChatInput {
                title: "Files".into(),
                message: message(vec![]),
                ..Default::default()
            },
        )
        .await;
        attach(&e, chat, "notes.txt", "text/plain", 10, "k-notes").await;
        attach(&e, chat, "lost.png", "image/png", 4, "k-lost").await;

        let (files, unpacked, prompt) =
            e.runner.chat_turn_attachments(&e.ctx, &turn).await.unwrap();
        assert!(unpacked.is_empty());
        assert_eq!(files.len(), 1);
        let want = format!(".vesper-run/attachments/turn-{}/1-notes.txt", turn.seq);
        assert_eq!(files[0].path, want);
        assert_eq!(files[0].body, b"some notes");
        assert!(
            prompt.contains("Open each with your file-reading tool"),
            "{prompt}"
        );
        assert!(prompt.contains(&want), "{prompt}");
        assert!(
            prompt.contains("\"lost.png\" (image/png): not available"),
            "{prompt}"
        );
        e.finish().await;
    }

    #[tokio::test]
    async fn chat_turn_attachments_past_the_turn_budget_are_not_delivered() {
        let Some(mut e) = setup().await else { return };
        store(&mut e, &[("k-big", b"x"), ("k-small", b"y")]);
        let (_, turn, chat) = started(
            &e,
            ChatInput {
                title: "Big".into(),
                message: message(vec![]),
                ..Default::default()
            },
        )
        .await;
        attach(
            &e,
            chat,
            "big.bin",
            "application/octet-stream",
            i64::MAX / 4,
            "k-big",
        )
        .await;
        attach(&e, chat, "small.txt", "text/plain", 1, "k-small").await;
        let (files, _, prompt) = e.runner.chat_turn_attachments(&e.ctx, &turn).await.unwrap();
        assert!(
            files.is_empty(),
            "{:?}",
            files.iter().map(|f| &f.path).collect::<Vec<_>>()
        );
        assert!(
            prompt.contains("\"big.bin\" (application/octet-stream): not available"),
            "{prompt}"
        );
        assert!(
            prompt.contains("\"small.txt\" (text/plain): not available"),
            "{prompt}"
        );
        e.finish().await;
    }
}

// The login files `populate_harness_credentials_into` writes are the ones the
// checkpoints refuse to save.
#[test]
fn harness_auth_paths_are_listed_as_login_files() {
    for path in [CLAUDE_AUTH_PATH, CODEX_AUTH_PATH] {
        assert!(
            vesper_harness::login_files::HARNESS_LOGIN_FILES.contains(&path),
            "{path}"
        );
    }
}

// An earlier build left login files in chat checkouts. Repo setup deletes the
// untracked ones each turn, keeps one the repository tracks, and leaves the
// rest of `.claude/` alone.
#[test]
fn chat_repo_setup_removes_stray_untracked_login_files() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .args(["-c", "user.name=T", "-c", "user.email=t@x"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    };
    git(&["init", "-q"]);
    std::fs::create_dir_all(dir.join(".codex")).unwrap();
    std::fs::write(dir.join(".codex/auth.json"), "placeholder").unwrap();
    git(&["add", ".codex/auth.json"]);
    git(&["commit", "-q", "-m", "seed"]);
    std::fs::create_dir_all(dir.join(".claude")).unwrap();
    std::fs::write(dir.join(".claude/.credentials.json"), "{\"t\":1}").unwrap();
    std::fs::write(dir.join(".claude/settings.json"), "{}").unwrap();

    let script = remove_stray_login_files_script();
    let out = Command::new("sh")
        .arg("-c")
        .arg(format!("set -eu\n{script}"))
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");

    assert!(!dir.join(".claude/.credentials.json").exists());
    assert!(dir.join(".claude/settings.json").exists());
    assert_eq!(
        std::fs::read_to_string(dir.join(".codex/auth.json")).unwrap(),
        "placeholder"
    );
    assert!(
        chat_repo_setup_script("https://github.com/o/r.git", &[], "A", "a@x").contains(&script)
    );
}

// A chat turn's references, per harness: the grammar card heads the ui
// reference (never the instructions) where the harness composes well, and
// every feature the core points at has its reference.
#[test]
fn chat_skills_carry_the_ui_card_and_every_core_reference() {
    for harness in vesper_harness::agentdef::HARNESSES {
        let s = spec(harness, &[("repo:write", Mode::Allowed)]);
        let skills = chat_skills(&s, false, false);
        let ui = skills
            .iter()
            .find(|k| k.name == "vesper-ui-composition")
            .unwrap();
        let card = super::super::turn_compiler::composition::schema_card(harness);
        assert_eq!(
            ui.body.starts_with("## Composing `ui` replies"),
            card.is_some(),
            "{harness}"
        );
        for name in ["vesper-pr-gates", "vesper-goals", "vesper-wisps"] {
            assert!(skills.iter().any(|k| k.name == name), "{harness}: {name}");
        }
        for k in chat_reference_skills(&s) {
            assert!(skills.contains(&k), "{harness}: {}", k.name);
        }
    }
}

/// Bytes per `## ` section of a rendered prompt, largest first, so a budget
/// failure names the section that grew.
fn section_report(md: &str) -> String {
    let mut sections: Vec<(usize, String)> = Vec::new();
    let mut rest = md;
    let mut title = "(header)".to_owned();
    while let Some(i) = rest.find("\n## ") {
        sections.push((i + 1, title));
        rest = &rest[i + 1..];
        title = rest.lines().next().unwrap_or("").to_owned();
    }
    sections.push((rest.len(), title));
    sections.sort_by_key(|a| std::cmp::Reverse(a.0));
    sections
        .iter()
        .map(|(n, t)| format!("{n:>6}  {t}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// A chat prompt rendered the way `chat_instructions` builds it: web
/// search, scripts, images and a published workflow, and for a coding chat a
/// repository with active PR gates on a host runner. With `person`, it also
/// carries what the person wrote, sized like Judy's and Iris's prompts on
/// 2026-12-23: persona style text and memory, a memory index at its byte
/// budget, space instructions and other personas.
fn rendered_chat(harness: &str, coding: bool, person: bool) -> String {
    rendered_chat_with(harness, coding, person, &[]).0
}

/// [`rendered_chat`] in a workspace with optional features `off` off, with
/// the skills the chat is given.
fn rendered_chat_with(
    harness: &str,
    coding: bool,
    person: bool,
    off: &[OptionalFeature],
) -> (String, Vec<Skill>) {
    use super::super::turn_compiler::execution_note;
    use crate::agents::assistant::assistant_instructions_for;
    use vesper_harness::agentdef::{
        OPTION_CODE_MODE, OPTION_FEATURES_OFF, OPTION_IMAGE_GENERATION, OPTION_WEB_SEARCH,
    };

    let scopes: &[(&str, Mode)] = if coding {
        &[("repo:read", Mode::Allowed), ("repo:write", Mode::Allowed)]
    } else {
        &[("repo:write", Mode::Denied)]
    };
    let mut s = spec(harness, scopes);
    for (k, v) in [
        (OPTION_WEB_SEARCH, "true"),
        (OPTION_CODE_MODE, "true"),
        (OPTION_IMAGE_GENERATION, "true"),
    ] {
        s.harness_options.insert(k.into(), v.into());
    }
    if !off.is_empty() {
        let keys: Vec<&str> = off.iter().map(|f| f.key()).collect();
        s.harness_options
            .insert(OPTION_FEATURES_OFF.into(), keys.join(","));
    }
    let line =
        |n: usize, what: &str| format!("- {what} {n}: {}\n", "a detail worth keeping ".repeat(4));
    s.instructions = assistant_instructions_for(coding, true, harness == HARNESS_CODEX, off);
    for section in [
        ASSISTANT_RECOMMEND_SECTION,
        ASSISTANT_RICH_REPLIES_SECTION,
        ASSISTANT_KNOWLEDGE_SECTION,
        ASSISTANT_WORKFLOW_SECTION,
        ASSISTANT_FOLLOWUPS_SECTION,
    ] {
        s.instructions.push_str(section);
    }
    if coding {
        s.instructions.push_str("\n## Repositories\nGitHub credential access determines which repositories you can work on. Use search_repositories to find names, and use_repository to attach another repository. Run its setup_command before working there.\n- https://github.com/o/vesper.git at . (active for this turn)\nPushing waits for the person: commit on a work branch, then call request_push.\n");
        s.instructions.push_str("\n### PR Quality Gates (Judy + Space Vesper — custom, 7/10 active)\nVesper checks these on `request_push` and again when it stages your branch. Run `run_pr_gates` before `request_push` and fix every failure; skip the gates only when the person asks. Read the `vesper-pr-gates` skill for how to run, skip and fix them:\n- **PR contract (synchronous on request_push):** Imperative title ≤ 72 chars and body containing sections: Problem, Change, Verification, Risk.\n- **Clean worktree:** Commit or remove all changes before calling request_push.\n- **Test-paired changes:** Production source changes must include matching test updates.\n- **No secrets or forbidden diff patterns:** Added lines are scanned for credentials, injection tokens, and repo-specific deny rules.\n- **Independent runner checks:** build/typecheck, lint/format, tests.\n- **Command gates:** `run_pr_gates` runs the full suites; while iterating, run only the narrowest tests for what you changed.\n- **Gate storage:** In-repo (`.vesper/gates.yaml`).\n- Failing any gate blocks auto-push and requires explicit human approval.\n- **Automatic remediation:** If staging still catches a failed gate after `request_push`, Vesper starts up to 2 follow-up remediation turn(s).\n");
    }
    s.instructions.push_str("\n### Published workflows\n- `01a21db5` Battlemap generator: Generate top-down battlemaps for a 16x24 poster, ending in an approval gate.\n");
    let skills = chat_skills(&s, true, true);
    s.skills = skills;
    // The index at its full byte budget (vesper-knowledge's INDEX_BYTE_BUDGET).
    let index: String = (0..20)
        .map(|n| {
            format!(
                "- [preference, this space] Preference {n}: {}\n",
                "x".repeat(90)
            )
        })
        .collect();
    let index = format!(
        "### Memory index\n\nPreferences first, then entries this chat may need.\n\n{}",
        &index[..1_450]
    );
    let persona = HarnessPersona {
        name: "Judy".into(),
        tone: "playful".into(),
        instructions: (0..10).map(|n| line(n, "Style")).collect(),
        memory: (0..9).map(|n| line(n, "Memory")).collect(),
    };
    let space = format!(
        "## Space: Vesper\n\nThis conversation is in one of the person's spaces.\n\n### Space instructions\n\n{}",
        (0..6).map(|n| line(n, "Space")).collect::<String>()
    );
    let group = "- You are answering this turn as Judy.\n- The person's other personas: Iris, Elminster, Laura.\n- To bring a persona in, write @ and their name in your reply, only when the person asks for them or their view would clearly help.\n";
    let mut md = if person {
        chat_agents_md_in_space(&s, &[], "", &index, Some(&persona), group, &space, false)
    } else {
        chat_agents_md_in_space(&s, &[], "", "", None, "", "", false)
    };
    let note = execution_note(
        if coding { "host" } else { "microvm" },
        false,
        &["Liam's MacBook Pro".to_owned()],
        Some("Liam's MacBook Pro"),
    );
    md += &note;
    (md, s.skills)
}

// A feature the workspace turned off isn't named anywhere a chat reads (its
// rendered prompt, its skills' descriptions and bodies) on any harness,
// coding or not; with every feature on, the guided tools are all there.
#[test]
fn rendered_chats_leave_out_optional_features_that_are_off() {
    let everything = |harness: &str, coding: bool, off: &[OptionalFeature]| {
        let (mut text, skills) = rendered_chat_with(harness, coding, false, off);
        for k in skills {
            text.push_str(&k.description);
            text.push_str(&k.body);
        }
        text
    };
    for harness in [
        HARNESS_CLAUDE_CODE,
        HARNESS_CODEX,
        HARNESS_ANTIGRAVITY,
        HARNESS_LOCAL,
    ] {
        for coding in [false, true] {
            let on = everything(harness, coding, &[]);
            for t in [
                "list_reader_annotations",
                "list_retention_cards",
                "list_recordings",
                "list_eval_suites",
                "list_folder_syncs",
                "propose_trigger",
                "start_war_room",
                "k8s_snapshot",
            ] {
                assert!(
                    on.contains(t),
                    "{harness} coding={coding}: {t} isn't guided"
                );
            }
            for f in OptionalFeature::ALL {
                let text = everything(harness, coding, &[f]);
                for t in f.tools() {
                    assert!(
                        !text.contains(t),
                        "{harness} coding={coding}: {} is off but {t} is named",
                        f.key()
                    );
                }
            }
            let bare = everything(harness, coding, &OptionalFeature::ALL);
            assert!(
                bare.contains(
                    "skill before using the browser, Calendar, Reminders and Places, Mail,"
                ),
                "{harness} coding={coding}: the pointer lost its always-on families"
            );
        }
    }
}

// Chat prompts stay inside the layered-instructions budgets (Decisions/
// 2026-12-23 — Layered agent instructions) on every cloud harness: Vesper's
// own text at 12 KB for a plain chat and 17 KB for a coding one, and the
// whole prompt with realistic person-authored fixtures at 19 KB and 24.5 KB.
// Local inlines its skills index and is left out for now. On failure the
// report names the section that grew.
#[test]
fn rendered_chat_prompts_stay_within_their_budgets() {
    for harness in [HARNESS_CLAUDE_CODE, HARNESS_CODEX, HARNESS_ANTIGRAVITY] {
        for (coding, person, budget) in [
            (false, false, 12_000),
            (true, false, 17_000),
            (false, true, 19_000),
            (true, true, 24_500),
        ] {
            let md = rendered_chat(harness, coding, person);
            assert!(
                md.len() <= budget,
                "{harness} coding={coding} person={person}: {} bytes (budget {budget})\n{}",
                md.len(),
                section_report(&md)
            );
        }
    }
}
