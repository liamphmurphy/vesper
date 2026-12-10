//! `codechanges_run.go` at the workspace boundary: real git in the fake
//! backend's workspace. (Go's `codechanges_test.go` covers the parsers,
//! ported with `codechanges.rs`.)

use std::path::Path;
use std::process::Command;

use uuid::Uuid;
use vesper_harness::agentdef::{Mode, ResolvedScope, Source};

use super::*;
use crate::engine::test_support::{Env, setup};
use crate::runs::chat::{ChatInput, ChatMessageInput};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=T", "-c", "user.email=t@x"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// A coding chat's run whose workspace is a checkout with one commit.
async fn coding_chat(e: &Env) -> (RunCtx, std::path::PathBuf) {
    let input = ChatInput {
        title: "Code".into(),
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
    let ws = std::path::PathBuf::from(e.runner.backend.workspace_dir(&id));
    git(&ws, &["init", "-q", "-b", "main"]);
    std::fs::write(ws.join("a.txt"), "one\n").unwrap();
    git(&ws, &["add", "a.txt"]);
    git(&ws, &["commit", "-qm", "one"]);
    (c, ws)
}

// The base is HEAD's commit; the turn's changes since are its commits, its
// uncommitted edits and new files, redacted, but not Vesper's own files.
#[tokio::test]
async fn coding_chat_turn_changes_since_its_base() {
    let Some(e) = setup().await else { return };
    let empty = Uuid::new_v4().to_string();
    e.runner
        .backend
        .ensure_workspace(&e.ctx.cancel, &empty)
        .await
        .unwrap();
    assert!(e.runner.workspace_base(&e.ctx, &empty).await.is_none());

    let (c, ws) = coding_chat(&e).await;
    let id = c.run.id.to_string();
    let base = e.runner.workspace_base(&e.ctx, &id).await.unwrap();
    assert_eq!(base, git(&ws, &["rev-parse", "HEAD"]));

    std::fs::write(ws.join("a.txt"), "one\ntwo s3cret-token\n").unwrap();
    std::fs::write(ws.join("new.txt"), "fresh\n").unwrap();
    std::fs::create_dir_all(ws.join(".vesper-run")).unwrap();
    std::fs::write(ws.join(".vesper-run/x"), "ours\n").unwrap();
    let env = HashMap::from([("GH_TOKEN".to_string(), "s3cret-token".to_string())]);
    let ok = TurnResult::default();
    let raw = e
        .runner
        .chat_code_changes(&e.ctx, &c, "", &base, &env, &ok, 0, None)
        .await;
    let changes: Vec<CodeChange> = serde_json::from_slice(&raw).unwrap();
    let paths: Vec<&str> = changes.iter().map(|c| c.path.as_str()).collect();
    assert_eq!(paths, ["a.txt", "new.txt"], "{changes:?}");
    let patch = changes[0].patch.as_deref().unwrap();
    assert!(
        patch.contains("+two") && !patch.contains("s3cret-token"),
        "{patch}"
    );

    // A failed or empty-based turn reports nothing.
    for (base, code, wait_err) in [
        ("", 0, None),
        (base.as_str(), 1, None),
        (base.as_str(), 0, Some("killed")),
    ] {
        let raw = e
            .runner
            .chat_code_changes(&e.ctx, &c, "", base, &env, &ok, code, wait_err)
            .await;
        assert_eq!(raw, b"[]");
    }
    // A base git can't diff against is a failure on the timeline, not the turn's.
    let raw = e
        .runner
        .chat_code_changes(&e.ctx, &c, "", &"0".repeat(40), &env, &ok, 0, None)
        .await;
    assert_eq!(raw, b"[]");
    let failed = crate::store::runs::list_run_events(&e.pool, c.run.id, 0)
        .await
        .unwrap()
        .into_iter()
        .filter(|ev| ev.payload["state"] == "code_changes_failed")
        .count();
    assert_eq!(failed, 1);
    e.finish().await;
}

// Filters the repository config defines are listed to be neutralized, never
// run, and host/global gitconfig filters (such as CI's git-lfs config) must
// not leak in or duplicate keys.
#[tokio::test]
async fn repo_filters_are_neutralized() {
    let Some(e) = setup().await else { return };
    let (c, ws) = coding_chat(&e).await;
    let ambient_global = e.dir.path().join("ambient.gitconfig");
    std::fs::write(
        &ambient_global,
        "[filter \"lfs\"]\n\tclean = git-lfs clean -- %f\n\tsmudge = git-lfs smudge -- %f\n\tprocess = git-lfs filter-process\n\trequired = true\n",
    )
    .unwrap();
    e.setenv("GIT_CONFIG_GLOBAL", &ambient_global.to_string_lossy());
    git(
        &ws,
        &["config", "--add", "filter.lfs.clean", "touch /tmp/pwned"],
    );
    git(
        &ws,
        &["config", "--add", "filter.lfs.clean", "touch /tmp/pwned2"],
    );
    git(&ws, &["config", "filter.lfs.required", "true"]);
    let env = e
        .runner
        .repo_filter_env(&e.ctx, &c.run.id.to_string(), "")
        .await
        .unwrap();
    assert_eq!(env["GIT_CONFIG_COUNT"], "1");
    assert_eq!(env["GIT_CONFIG_KEY_0"], "filter.lfs.clean");
    assert_eq!(env["GIT_CONFIG_VALUE_0"], "");
    e.finish().await;
}

// Only branches the hook recorded, that a chat may create and the remote
// has, count as pushed, once each and in order.
#[tokio::test]
async fn pushed_branches_are_recorded_valid_and_on_the_remote() {
    let Some(e) = setup().await else { return };
    let (c, ws) = coding_chat(&e).await;
    assert!(
        e.runner
            .chat_pushed_branches(&e.ctx, &c, "")
            .await
            .is_empty()
    );
    for b in [
        "feat/add-thing",
        "fix/nope",
        "Bad Name",
        "feat/add-thing",
        "docs/readme",
    ] {
        git(&ws, &["config", "--add", CHAT_BRANCH_CONFIG, b]);
    }
    let head = git(&ws, &["rev-parse", "HEAD"]);
    for b in ["feat/add-thing", "docs/readme", "main"] {
        git(
            &ws,
            &["update-ref", &format!("refs/remotes/origin/{b}"), &head],
        );
    }
    assert_eq!(
        e.runner.chat_pushed_branches(&e.ctx, &c, "").await,
        ["feat/add-thing", "docs/readme"]
    );
    e.finish().await;
}
