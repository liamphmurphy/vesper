use std::path::Path;
use std::process::Command;

use vesper_proto::runner_node::{RepoCheckoutSpec, RunnerTurnEvent};

use super::*;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("run git");
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn checkout(url: &str) -> RepoCheckoutSpec {
    RepoCheckoutSpec {
        clone_url: url.into(),
        target_dir: ".".into(),
        ..Default::default()
    }
}

/// A repo with one committed file `a.txt`, `vesper.base` set to that commit.
fn repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    let p = dir.path();
    git(p, &["init", "-q"]);
    git(p, &["config", "user.name", "t"]);
    git(p, &["config", "user.email", "t@example.com"]);
    std::fs::write(p.join("a.txt"), "one\n").expect("write");
    git(p, &["add", "."]);
    git(p, &["commit", "-q", "-m", "base"]);
    let head = git(p, &["rev-parse", "HEAD"]);
    git(p, &["config", "vesper.base", &head]);
    dir
}

#[tokio::test]
async fn turn_code_reads_changes_since_base() {
    let dir = repo();
    let p = dir.path();
    std::fs::write(p.join("a.txt"), "one\ntwo\n").expect("write");
    std::fs::write(p.join("new.txt"), "fresh\n").expect("write");
    std::fs::create_dir_all(p.join(".vesper-run")).expect("mkdir");
    std::fs::write(p.join(".vesper-run/x"), "hidden").expect("write");
    std::fs::write(p.join("AGENTS.md"), "hidden").expect("write");

    let out = collect(
        p,
        &[checkout("https://example.com/r.git")],
        true,
        &TurnRedactor::default(),
    )
    .await;
    let got: Vec<(&str, &str, &str)> = out
        .changes
        .iter()
        .map(|c| (c.path.as_str(), c.status.as_str(), c.repository.as_str()))
        .collect();
    assert_eq!(
        got,
        vec![
            ("a.txt", "modified", "https://example.com/r.git"),
            ("new.txt", "added", "https://example.com/r.git"),
        ]
    );
    assert!(
        out.changes[1]
            .patch
            .as_deref()
            .unwrap_or("")
            .contains("+fresh")
    );
    let events = out.events();
    assert_eq!(events.len(), 1);
    let RunnerTurnEvent::RunEvent {
        event_type,
        payload,
    } = &events[0]
    else {
        panic!("not a run event");
    };
    assert_eq!(event_type, "lifecycle");
    assert_eq!(payload["state"], "turn_code_changes");
    assert_eq!(payload["changes"][0]["path"], "a.txt");
}

#[tokio::test]
async fn turn_code_skips_changes_of_a_failed_turn() {
    let dir = repo();
    std::fs::write(dir.path().join("a.txt"), "x\n").expect("write");
    let out = collect(
        dir.path(),
        &[checkout("u")],
        false,
        &TurnRedactor::default(),
    )
    .await;
    assert!(out.changes.is_empty());
    assert!(out.events().is_empty());
}

#[tokio::test]
async fn turn_code_never_reports_login_files() {
    let dir = repo();
    let p = dir.path();
    std::fs::create_dir_all(p.join(".claude")).expect("mkdir");
    std::fs::write(p.join(".claude/.credentials.json"), "{\"k\":1}").expect("write");
    let out = collect(p, &[checkout("u")], true, &TurnRedactor::default()).await;
    assert!(out.changes.is_empty(), "{:?}", out.changes);
}

#[tokio::test]
async fn turn_code_collects_pushed_branches_in_order() {
    let dir = repo();
    let p = dir.path();
    let head = git(p, &["rev-parse", "HEAD"]);
    for b in ["vesper/one", "vesper/two"] {
        git(
            p,
            &["update-ref", &format!("refs/remotes/origin/{b}"), &head],
        );
    }
    for b in [
        "vesper/two",
        "vesper/never-pushed",
        "vesper/one",
        "vesper/two",
    ] {
        git(p, &["config", "--add", "vesper.branch", b]);
    }
    let out = collect(
        p,
        &[checkout("https://example.com/r.git")],
        true,
        &TurnRedactor::default(),
    )
    .await;
    assert_eq!(
        out.branches
            .get("https://example.com/r.git")
            .map(Vec::as_slice),
        Some(&["vesper/two".to_string(), "vesper/one".to_string()][..])
    );
    let events = out.events();
    assert_eq!(events.len(), 1);
    let RunnerTurnEvent::RunEvent { payload, .. } = &events[0] else {
        panic!("not a run event");
    };
    assert_eq!(payload["state"], "turn_repository_branches");
    assert_eq!(
        payload["branches"]["https://example.com/r.git"],
        serde_json::json!(["vesper/two", "vesper/one"])
    );
}

#[tokio::test]
async fn turn_code_without_base_or_branches_reports_nothing() {
    let dir = tempfile::tempdir().expect("tempdir");
    git(dir.path(), &["init", "-q"]);
    std::fs::write(dir.path().join("f"), "x").expect("write");
    let out = collect(dir.path(), &[checkout("u")], true, &TurnRedactor::default()).await;
    assert!(out.changes.is_empty() && out.branches.is_empty());
    assert!(out.events().is_empty());
}

#[tokio::test]
async fn turn_code_record_bases_keeps_an_existing_base() {
    let dir = repo();
    let p = dir.path();
    let before = git(p, &["config", "vesper.base"]);
    std::fs::write(p.join("a.txt"), "z\n").expect("write");
    git(p, &["commit", "-q", "-am", "next"]);
    record_bases(p, &[checkout("u")]).await;
    assert_eq!(git(p, &["config", "vesper.base"]), before);

    git(p, &["config", "--unset", "vesper.base"]);
    record_bases(p, &[checkout("u")]).await;
    assert_eq!(
        git(p, &["config", "vesper.base"]),
        git(p, &["rev-parse", "HEAD"])
    );
}
