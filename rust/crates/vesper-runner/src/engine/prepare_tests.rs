//! Tests for `prepare.rs`, ported from Go's `prepare_ssh_test.go` and
//! `TestChatSecretPlanAndScrub`. The setup scripts run under a real `sh` and
//! `git`, as they do on the fake backend.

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
