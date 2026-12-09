//! `chat_repositories.go` at the workspace boundary. Go's
//! `TestChatSwitchesRepositoriesAndRecoversBothCheckouts` drives chat turns
//! end to end (selecting repositories, cloning, pushing from the turn,
//! recovering checkpoints); here the parts this file owns are driven
//! directly against two checkouts in a chat's workspace: per-repository
//! bases, changes naming their repository, pushed branches and the setup's
//! test environment script.

use std::path::{Path, PathBuf};
use std::process::Command;

use uuid::Uuid;
use vesper_harness::agentdef::{Mode, ResolvedScope, Source};

use super::*;
use crate::engine::prepare::CHAT_BRANCH_CONFIG;
use crate::engine::test_support::{Env, setup};
use crate::runs::chat::{ChatInput, ChatMessageInput};

const ALPHA: &str = "https://github.com/acme/alpha.git";
const BETA: &str = "https://github.com/acme/beta.git";

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@x",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// A coding chat's run with checkouts of [`ALPHA`] and [`BETA`] in its
/// workspace, each with one commit on its origin.
async fn two_repo_chat(e: &Env) -> (RunCtx, Uuid, PathBuf, PathBuf) {
    let input = ChatInput {
        title: "Repos".into(),
        message: Some(ChatMessageInput {
            body: "hello".into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let chat = e.runs.start_chat(e.ws, e.me, input).await.unwrap();
    let mut c = e.runner.load(chat.current_run_id.unwrap()).await.unwrap();
    c.spec.scopes.push(ResolvedScope {
        scope: "repo:write".into(),
        mode: Mode::Allowed,
        source: Source::Agent,
    });
    let id = c.run.id.to_string();
    e.runner
        .backend
        .ensure_workspace(&e.ctx.cancel, &id)
        .await
        .unwrap();
    let ws = PathBuf::from(e.runner.backend.workspace_dir(&id));
    let mut dirs = Vec::new();
    for (url, name) in [(ALPHA, "alpha"), (BETA, "beta")] {
        let origin = e.dir.path().join(format!("{name}-{id}.git"));
        git(
            e.dir.path(),
            &["init", "-q", "--bare", origin.to_str().unwrap()],
        );
        let dir = format!(".vesper-run/repos/acme/{name}");
        let checkout = ws.join(&dir);
        std::fs::create_dir_all(checkout.parent().unwrap()).unwrap();
        git(&ws, &["clone", "-q", origin.to_str().unwrap(), &dir]);
        std::fs::write(checkout.join("README.md"), format!("{name}\n")).unwrap();
        git(&checkout, &["add", "-A"]);
        git(&checkout, &["commit", "-qm", "initial"]);
        git(&checkout, &["push", "-q", "origin", "HEAD:main"]);
        qrepo::attach_chat_repository(&e.pool, chat.id, url, &dir)
            .await
            .unwrap();
        dirs.push(checkout);
    }
    let beta = dirs.pop().unwrap();
    let alpha = dirs.pop().unwrap();
    (c, chat.id, alpha, beta)
}

// Each checkout's changes are read since its own base and name their
// repository, including equal paths; a checkout with no remembered base
// uses its vesper.base config, and one with neither is left out.
#[tokio::test]
async fn reports_changes_per_repository() {
    let Some(e) = setup().await else { return };
    let (c, _, alpha, beta) = two_repo_chat(&e).await;
    let bases = e.runner.chat_repository_bases(&e.ctx, &c).await.unwrap();
    assert_eq!(bases.len(), 2);
    assert_eq!(bases[ALPHA], git(&alpha, &["rev-parse", "HEAD"]));
    assert_eq!(bases[BETA], git(&beta, &["rev-parse", "HEAD"]));

    for dir in [&alpha, &beta] {
        std::fs::write(dir.join("same.txt"), "work\n").unwrap();
        git(dir, &["add", "same.txt"]);
        git(dir, &["commit", "-qm", "work"]);
        std::fs::write(dir.join("pending.txt"), "unsaved\n").unwrap();
    }
    let res = TurnResult::default();
    let none = HashMap::new();
    let raw = e
        .runner
        .chat_repository_code_changes(&e.ctx, &c, Some(&bases), None, &none, &res, 0, None)
        .await;
    let changes: Vec<CodeChange> = serde_json::from_slice(&raw).unwrap();
    let mut got: Vec<(String, String)> = changes
        .iter()
        .map(|c| (c.repository.clone(), c.path.clone()))
        .collect();
    got.sort();
    assert_eq!(
        got,
        vec![
            (ALPHA.into(), "pending.txt".into()),
            (ALPHA.into(), "same.txt".into()),
            (BETA.into(), "pending.txt".into()),
            (BETA.into(), "same.txt".into()),
        ]
    );

    // Without a remembered base, vesper.base; without that, nothing.
    let mut partial = bases.clone();
    partial.insert(ALPHA.into(), String::new());
    partial.insert(BETA.into(), String::new());
    git(&alpha, &["config", "vesper.base", &bases[ALPHA]]);
    let raw = e
        .runner
        .chat_repository_code_changes(&e.ctx, &c, Some(&partial), None, &none, &res, 0, None)
        .await;
    let changes: Vec<CodeChange> = serde_json::from_slice(&raw).unwrap();
    assert_eq!(changes.len(), 2, "{changes:?}");
    assert!(changes.iter().all(|c| c.repository == ALPHA));

    // A failed turn reports nothing; with no repository bases the
    // workspace's own base applies (none here).
    let raw = e
        .runner
        .chat_repository_code_changes(&e.ctx, &c, Some(&bases), None, &none, &res, 1, None)
        .await;
    assert_eq!(raw, b"[]");
    let raw = e
        .runner
        .chat_repository_code_changes(&e.ctx, &c, None, None, &none, &res, 0, None)
        .await;
    assert_eq!(raw, b"[]");
    e.finish().await;
}

// The branches each checkout recorded creating and the remote has.
#[tokio::test]
async fn reports_pushed_branches_per_repository() {
    let Some(e) = setup().await else { return };
    let (c, _, alpha, _) = two_repo_chat(&e).await;
    git(&alpha, &["checkout", "-q", "-b", "feat/alpha-work"]);
    git(&alpha, &["push", "-q", "-u", "origin", "feat/alpha-work"]);
    git(
        &alpha,
        &["config", "--add", CHAT_BRANCH_CONFIG, "feat/alpha-work"],
    );
    git(
        &alpha,
        &["config", "--add", CHAT_BRANCH_CONFIG, "feat/never-pushed"],
    );
    let branches = e.runner.chat_repository_branches(&e.ctx, &c).await;
    assert_eq!(
        branches,
        HashMap::from([
            (ALPHA.to_string(), vec!["feat/alpha-work".to_string()]),
            (BETA.to_string(), Vec::new()),
        ])
    );
    e.finish().await;
}

// The setup installs the active repository's dependencies in its checkout,
// with the persona's and space's packages and, with no recipe yet, the files
// inference reads. With no active repository only the packages remain, and
// a persona that may not install packages gets none.
#[tokio::test]
async fn test_environment_script_follows_the_active_repository() {
    let Some(e) = setup().await else { return };
    let (c, chat_id, _, _) = two_repo_chat(&e).await;
    let persona: Uuid = sqlx::query_scalar(
        "INSERT INTO personas (workspace_id, user_id, name, can_code, vm_deps) VALUES ($1, $2, 'Dev', true, $3) RETURNING id",
    )
    .bind(e.ws)
    .bind(e.me)
    .bind(serde_json::json!({"preinstalled_packages": ["jq"]}))
    .fetch_one(&e.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE chat_sessions SET persona_id = $2, speaker_persona_id = NULL, repo_url = NULL WHERE id = $1")
        .bind(chat_id)
        .bind(persona)
        .execute(&e.pool)
        .await
        .unwrap();
    let script = e
        .runner
        .chat_test_environment_script(&e.ctx, &c)
        .await
        .unwrap();
    assert!(
        script.contains("nix profile install 'nixpkgs#jq'"),
        "{script}"
    );
    assert!(!script.contains("(cd "), "{script}");

    sqlx::query("UPDATE chat_sessions SET repo_url = $2 WHERE id = $1")
        .bind(chat_id)
        .bind(BETA)
        .execute(&e.pool)
        .await
        .unwrap();
    let script = e
        .runner
        .chat_test_environment_script(&e.ctx, &c)
        .await
        .unwrap();
    assert!(
        script.starts_with(&format!(
            "(cd '.vesper-run/repos/acme/beta'\n{}\n",
            chat_dependency_setup_script()
        )),
        "{script}"
    );
    assert!(
        script.contains("nixpkgs#jq") && script.contains(&test_files_script()),
        "{script}"
    );
    assert!(script.ends_with(")\n"));

    sqlx::query("UPDATE personas SET vm_deps = $2 WHERE id = $1")
        .bind(persona)
        .bind(serde_json::json!({"nix_policy": "disabled", "preinstalled_packages": ["jq"]}))
        .execute(&e.pool)
        .await
        .unwrap();
    let script = e
        .runner
        .chat_test_environment_script(&e.ctx, &c)
        .await
        .unwrap();
    assert!(!script.contains("nix profile"), "{script}");
    sqlx::query("UPDATE chat_sessions SET repo_url = NULL WHERE id = $1")
        .bind(chat_id)
        .execute(&e.pool)
        .await
        .unwrap();
    assert_eq!(
        e.runner
            .chat_test_environment_script(&e.ctx, &c)
            .await
            .as_deref(),
        Some("")
    );
    e.finish().await;
}
