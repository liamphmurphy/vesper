//! Tests for `prepare.rs`: SSH setup and the chat secret plan and scrub. The setup scripts run
//! under a real `sh` and `git`, as they do on the fake backend.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

use super::*;
use crate::store::runner::SecretsForRunRow;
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

fn run_script(script: &str, dir: &Path, env: &[(&str, &str)]) {
    let mut cmd = Command::new("sh");
    cmd.arg("-c").arg(script).current_dir(dir);
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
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
fn context_name_is_typed_and_slugged() {
    assert_eq!(
        context_name("note", "My Plan"),
        ".vesper-run/context/note-my-plan.md"
    );
    assert_eq!(
        context_name("mockup", "Home"),
        ".vesper-run/context/mockup-home.svg"
    );
}

#[test]
fn env_name_uppercases_and_trims() {
    assert_eq!(env_name("db:staging"), "DB_STAGING");
    assert_eq!(env_name("git:pat"), "GIT_PAT");
    assert_eq!(env_name(":x-y:"), "X_Y");
}

#[test]
fn setup_script_pins_hosts_and_writes_the_key() {
    let script = setup_script_with_checkpoint("", "", "", "", "feat", "A", "a@x", &[]);
    for want in [
        "StrictHostKeyChecking=yes",
        "known_hosts",
        "core.sshCommand",
    ] {
        assert!(script.contains(want), "setup script missing {want:?}");
    }
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path().canonicalize().unwrap(); // $PWD in the script is the resolved path
    // A run's own environment sets the dir, which would move the key.
    run_script(
        &script,
        &dir,
        &[(SSH_KEY_ENV, "KEYDATA"), (SSH_DIR_ENV, "")],
    );
    let id = dir.join(".vesper-run/ssh/id");
    let mode =
        std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&id).unwrap().permissions());
    assert_eq!(mode & 0o777, 0o600);
    let cfg = git(&dir, &["config", "core.sshCommand"]);
    assert!(
        cfg.contains(&format!("-i {}/.vesper-run/ssh/id", dir.display())),
        "{cfg}"
    );
    assert!(cfg.contains("IdentitiesOnly=yes"), "{cfg}");
}

#[test]
fn ssh_dir_keeps_the_key_out_of_the_checkout() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path().canonicalize().unwrap();
    let ssh = tempfile::tempdir().unwrap();
    let ssh_dir = ssh.path().join("ssh");
    let script = setup_script_with_checkpoint("", "", "", "", "feat", "A", "a@x", &[]);
    run_script(
        &script,
        &dir,
        &[
            (SSH_KEY_ENV, "KEYDATA"),
            (SSH_DIR_ENV, ssh_dir.to_str().unwrap()),
        ],
    );
    assert_eq!(
        std::fs::read_to_string(ssh_dir.join("id")).unwrap().trim(),
        "KEYDATA"
    );
    assert!(!dir.join(".vesper-run/ssh").exists());
    let cfg = git(&dir, &["config", "core.sshCommand"]);
    assert!(
        cfg.contains(&format!("-i {}/id", ssh_dir.display())),
        "{cfg}"
    );
    assert!(
        cfg.contains(&format!(
            "UserKnownHostsFile={}/known_hosts",
            ssh_dir.display()
        )),
        "{cfg}"
    );
}

#[test]
fn setup_script_clones_into_the_workspace() {
    let src = source_repo();
    for pre_existing_run_dir in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        if pre_existing_run_dir {
            std::fs::create_dir_all(dir.path().join(".vesper-run/context")).unwrap();
        }
        let script = setup_script_with_checkpoint(
            src.path().to_str().unwrap(),
            "trunk",
            "",
            "",
            "me/feat",
            "A",
            "a@x",
            &[],
        );
        run_script(&script, dir.path(), &[]);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("hello.txt")).unwrap(),
            "hi"
        );
        assert_eq!(git(dir.path(), &["branch", "--show-current"]), "me/feat");
        assert!(
            !dir.path().join(".vesper-run/clone").exists(),
            "temporary clone dir left behind"
        );
    }
}

#[test]
fn setup_script_stacks_on_the_epic_branch() {
    let src = source_repo();
    let trunk = git(src.path(), &["rev-parse", "HEAD"]);
    let setup = || {
        let dir = tempfile::tempdir().unwrap();
        let script = setup_script_with_checkpoint(
            src.path().to_str().unwrap(),
            "trunk",
            "epic/pay-1234abcd",
            "",
            "me/feat",
            "A",
            "a@x",
            &[],
        );
        run_script(&script, dir.path(), &[]);
        assert_eq!(git(dir.path(), &["branch", "--show-current"]), "me/feat");
        dir
    };

    // Before the epic branch exists, the first ticket starts from the base.
    assert_eq!(git(setup().path(), &["rev-parse", "HEAD"]), trunk);

    // Once it exists, later tickets stack on it and the base is left alone.
    git(src.path(), &["checkout", "-q", "-b", "epic/pay-1234abcd"]);
    std::fs::write(src.path().join("epic.txt"), "e").unwrap();
    git(src.path(), &["add", "."]);
    git(src.path(), &["commit", "-q", "-m", "epic work"]);
    let epic = git(src.path(), &["rev-parse", "HEAD"]);
    git(src.path(), &["checkout", "-q", "trunk"]);
    let dir = setup();
    assert_eq!(git(dir.path(), &["rev-parse", "HEAD"]), epic);
    assert_eq!(git(dir.path(), &["rev-parse", "trunk"]), trunk);
}

#[test]
fn setup_script_runs_project_setup_commands() {
    let dir = tempfile::tempdir().unwrap();
    let script = setup_script_with_checkpoint(
        "",
        "",
        "",
        "",
        "feat",
        "A",
        "a@x",
        &["echo ran > setup-ran.txt".to_string()],
    );
    run_script(&script, dir.path(), &[]);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("setup-ran.txt")).unwrap(),
        "ran\n"
    );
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

#[test]
fn apply_harness_auth_secret_replaces_stale_snapshot_and_sets_agy_scope() {
    let ws = Uuid::nil();
    let old_claude = r#"{"claudeAiOauth":{"accessToken":"sk-ant-oat01-old","refreshToken":"sk-ant-ort01-old","expiresAt":100}}"#;
    let new_claude = r#"{"claudeAiOauth":{"accessToken":"sk-ant-oat01-new","refreshToken":"sk-ant-ort01-new","expiresAt":200}}"#;
    let mut env = HashMap::from([
        (CLAUDE_AUTH_ENV.to_string(), old_claude.to_string()),
        ("PATH".to_string(), "/usr/bin".to_string()),
    ]);
    apply_harness_auth_secret(ws, HARNESS_CLAUDE_CODE, new_claude.to_string(), &mut env);
    assert_eq!(env[CLAUDE_AUTH_ENV], new_claude);
    assert_eq!(env[CLAUDE_AUTH_SCOPE_ENV], ws.to_string());
    assert_eq!(env["PATH"], "/usr/bin");

    let agy = r#"{"v":1,"files_b64":{".gemini/antigravity-cli/oauth_creds.bin":"AQID"}}"#;
    apply_harness_auth_secret(ws, HARNESS_ANTIGRAVITY, agy.to_string(), &mut env);
    assert_eq!(env[ANTIGRAVITY_AUTH_ENV], agy);
    assert_eq!(env[ANTIGRAVITY_AUTH_SCOPE_ENV], ws.to_string());
}

mod db {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use futures_util::future::BoxFuture;
    use serde_json::json;
    use uuid::Uuid;
    use vesper_core::error::AppError;

    use crate::engine::runner_lifecycle::AttachmentStore;
    use crate::engine::runner_lifecycle::RunCtx;
    use crate::engine::test_support::{Env, setup};
    use crate::runs::chat::{ChatContextRef, ChatInput, ChatMessageInput};
    use crate::store::chat_spaces::{
        CreateChatSpaceParams, CreateChatSpaceSourceParams, create_chat_space,
        create_chat_space_source,
    };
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
        Some(ChatMessageInput {
            body: "look".into(),
            context_refs: refs,
            ..Default::default()
        })
    }

    async fn page(e: &Env, title: &str, body: &str) -> Uuid {
        let artifact: Uuid = sqlx::query_scalar(
            "INSERT INTO artifacts (workspace_id, type, title, path, author_type, author_id, audience)
             VALUES ($1, 'note', $2, $3, 'user', $4, 'shared') RETURNING id",
        )
        .bind(e.ws)
        .bind(title)
        .bind(format!("Docs/{title}"))
        .bind(e.me)
        .fetch_one(&e.pool)
        .await
        .unwrap();
        let version: Uuid = sqlx::query_scalar(
            "INSERT INTO artifact_versions (artifact_id, seq, label, created_by_type, created_by_id, body_md)
             VALUES ($1, 1, 'v1', 'user', $2, $3) RETURNING id",
        )
        .bind(artifact)
        .bind(e.me)
        .bind(body)
        .fetch_one(&e.pool)
        .await
        .unwrap();
        sqlx::query("UPDATE artifacts SET current_version_id = $1 WHERE id = $2")
            .bind(version)
            .bind(artifact)
            .execute(&e.pool)
            .await
            .unwrap();
        artifact
    }

    fn page_ref(id: Uuid) -> ChatContextRef {
        ChatContextRef {
            kind: "page".into(),
            id: Some(id),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn chat_turn_context_delivers_referenced_pages_and_names_missing_ones() {
        let Some(e) = setup().await else { return };
        let keep = page(&e, "Guide", "# Guide\nHello there").await;
        let gone = page(&e, "Gone", "bye").await;
        let (_, turn, _) = started(
            &e,
            ChatInput {
                title: "Refs".into(),
                message: message(vec![page_ref(keep), page_ref(gone)]),
                ..Default::default()
            },
        )
        .await;
        sqlx::query("DELETE FROM artifacts WHERE id = $1")
            .bind(gone)
            .execute(&e.pool)
            .await
            .unwrap();
        let run: crate::store::models::Run = sqlx::query_as("SELECT * FROM runs WHERE id = $1")
            .bind(turn.run_id)
            .fetch_one(&e.pool)
            .await
            .unwrap();

        let (files, prompt) = e
            .runner
            .chat_turn_context(&e.ctx, &run, &turn)
            .await
            .unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(
            files[0].path,
            format!(".vesper-run/context/chat-turn-{}-ref-1.md", turn.seq)
        );
        assert_eq!(files[0].body, b"# Guide\nHello there");
        assert_eq!(files[0].artifact_id, keep);
        assert!(prompt.contains("Read them first"), "{prompt}");
        assert!(prompt.contains(&files[0].path), "{prompt}");
        assert!(prompt.contains("no longer available"), "{prompt}");
        e.finish().await;
    }

    #[tokio::test]
    async fn chat_turn_context_without_refs_or_message_is_empty() {
        let Some(e) = setup().await else { return };
        let (c, turn, _) = started(
            &e,
            ChatInput {
                title: "Plain".into(),
                message: message(vec![]),
                ..Default::default()
            },
        )
        .await;
        let (files, prompt) = e
            .runner
            .chat_turn_context(&e.ctx, &c.run, &turn)
            .await
            .unwrap();
        assert!(files.is_empty());
        assert_eq!(prompt, "");
        let mut orphan = turn.clone();
        orphan.id = Uuid::new_v4();
        let (files, prompt) = e
            .runner
            .chat_turn_context(&e.ctx, &c.run, &orphan)
            .await
            .unwrap();
        assert!(files.is_empty() && prompt.is_empty());
        e.finish().await;
    }

    #[tokio::test]
    async fn chat_turn_context_reports_design_and_mockup_feedback_between_user_messages() {
        let Some(e) = setup().await else { return };
        let (c, turn, chat) = started(
            &e,
            ChatInput {
                title: "Feedback".into(),
                message: message(vec![]),
                ..Default::default()
            },
        )
        .await;
        let mockup = Uuid::new_v4();
        // The first user message stays; feedback lands after it, then the
        // message this turn answers.
        sqlx::query("UPDATE chat_messages SET run_turn_id = NULL WHERE session_id = $1")
            .bind(chat)
            .execute(&e.pool)
            .await
            .unwrap();
        let rows = [
            (
                10,
                "system",
                "Design approved",
                json!([{"kind": "canvas", "id": Uuid::new_v4()}]),
            ),
            (
                11,
                "system",
                "Mockup rejected",
                json!([{"kind": "artifact", "id": mockup}]),
            ),
            (12, "system", "Unrelated note", json!([])),
            (13, "user", "next", json!([])),
        ];
        for (seq, role, body, refs) in rows {
            sqlx::query(
                "INSERT INTO chat_messages (session_id, seq, role, body_md, context_refs, run_turn_id)
                 VALUES ($1, $2, $3, $4, $5, $6)",
            )
            .bind(chat)
            .bind(seq)
            .bind(role)
            .bind(body)
            .bind(refs)
            .bind((seq == 13).then_some(turn.id))
            .execute(&e.pool)
            .await
            .unwrap();
        }
        let (files, prompt) = e
            .runner
            .chat_turn_context(&e.ctx, &c.run, &turn)
            .await
            .unwrap();
        assert!(files.is_empty());
        assert!(
            prompt.contains("reviewed your design suggestions"),
            "{prompt}"
        );
        assert!(prompt.contains("Design approved"), "{prompt}");
        assert!(prompt.contains("reviewed your mockups"), "{prompt}");
        assert!(prompt.contains("Mockup rejected"), "{prompt}");
        assert!(prompt.contains(&format!("mockup_id {mockup}")), "{prompt}");
        assert!(!prompt.contains("Unrelated note"), "{prompt}");
        e.finish().await;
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

    async fn space_chat(e: &Env) -> (RunCtx, RunTurn, Uuid) {
        let space = create_chat_space(
            &e.pool,
            &CreateChatSpaceParams {
                workspace_id: e.ws,
                user_id: e.me,
                name: "Health".into(),
                description: "Workouts and food".into(),
                color: "blue".into(),
                instructions: "Be my coach.".into(),
                persona_id: None,
                connector_ids: vec![],
                space_memory: false,
                vm_deps: None,
                pr_gates: None,
                default_backend: None,
                host_node_id: None,
                host_locked: None,
                host_approval_mode: None,
            },
        )
        .await
        .unwrap()
        .unwrap();
        for (title, body, blob) in [
            ("Plan", "Lift on Monday", None),
            ("Scan", "", Some("k-scan")),
            ("Lost", "", Some("k-lost")),
        ] {
            create_chat_space_source(
                &e.pool,
                &CreateChatSpaceSourceParams {
                    space_id: space.id,
                    kind: if blob.is_some() { "file" } else { "text" }.into(),
                    title: title.into(),
                    url: None,
                    body: body.into(),
                    filename: blob.map(|_| format!("{title}.pdf")),
                    content_type: if blob.is_some() {
                        "application/pdf"
                    } else {
                        "text/plain"
                    }
                    .into(),
                    size_bytes: 3,
                    blob_key: blob.map(Into::into),
                    tokens: 1,
                },
            )
            .await
            .unwrap()
            .unwrap();
        }
        started(
            e,
            ChatInput {
                title: "In space".into(),
                space_id: Some(space.id),
                message: message(vec![]),
                ..Default::default()
            },
        )
        .await
    }

    #[tokio::test]
    async fn space_source_files_come_back_and_skip_missing_bytes() {
        let Some(mut e) = setup().await else { return };
        store(&mut e, &[("k-scan", b"%PDF")]);
        let (c, _, _) = space_chat(&e).await;
        let files = e.runner.space_source_files(&e.ctx, &c.run).await.unwrap();
        let mut got: Vec<_> = files
            .iter()
            .map(|(p, b)| (p.as_str(), b.as_slice()))
            .collect();
        got.sort();
        assert_eq!(
            got,
            vec![
                (
                    ".vesper-run/context/space-1-plan.md",
                    b"Lift on Monday".as_slice()
                ),
                (".vesper-run/context/space-2-scan.pdf", b"%PDF".as_slice()),
            ]
        );
        e.finish().await;
    }

    #[tokio::test]
    async fn agents_section_for_a_space_chat_carries_the_space() {
        let Some(e) = setup().await else { return };
        let (c, _, _) = space_chat(&e).await;
        let (md, _skills) = e
            .runner
            .agents_section_with_pool(&e.ctx, &c, &[])
            .await
            .unwrap();
        let md = String::from_utf8(md).unwrap();
        assert!(md.contains("## Space: Health"), "{md}");
        assert!(md.contains("Be my coach."), "{md}");
        assert!(md.contains(".vesper-run/context/space-1-plan.md"), "{md}");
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
