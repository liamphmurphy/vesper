use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use vesper_node_proto::WorkspaceReleaseRequest;

use super::*;

const RUN: &str = "01a28463-b8dd-73e8-bfe6-cbc850e5c602";

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "init.defaultBranch=main",
            "-c",
            "commit.gpgSign=false",
        ])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn write(path: &Path, body: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, body).unwrap();
}

/// A workspace `<tmp>/workspaces/<RUN>` cloned from a bare origin with one
/// pushed commit: a Rust crate whose `target/` is ignored.
fn pushed_checkout(tmp: &Path) -> (PathBuf, PathBuf) {
    let origin = tmp.join("origin.git");
    std::fs::create_dir_all(&origin).unwrap();
    git(&origin, &["init", "-q", "--bare"]);
    let workspaces = tmp.join("workspaces");
    std::fs::create_dir_all(&workspaces).unwrap();
    git(
        &workspaces,
        &["clone", "-q", origin.to_str().unwrap(), RUN],
    );
    let ws = workspaces.join(RUN);
    write(&ws.join("Cargo.toml"), "[package]\nname = \"x\"\n");
    write(&ws.join(".gitignore"), "/target\n");
    git(&ws, &["add", "-A"]);
    git(&ws, &["commit", "-q", "-m", "init"]);
    git(&ws, &["push", "-q", "origin", "HEAD:main"]);
    (workspaces, ws)
}

fn build_output(ws: &Path) {
    write(&ws.join("target/debug/big.rlib"), &"x".repeat(64 * 1024));
}

#[tokio::test]
async fn reclaim_removes_ignored_build_output_only() {
    let tmp = tempfile::tempdir().unwrap();
    let (_, ws) = pushed_checkout(tmp.path());
    build_output(&ws);
    // A nested crate's ignored target goes too.
    write(&ws.join("tools/gpui/Cargo.toml"), "[package]\nname = \"y\"\n");
    write(&ws.join("tools/gpui/.gitignore"), "target/\n");
    write(&ws.join("tools/gpui/target/out.o"), "o");
    // No manifest beside it: not build output.
    write(&ws.join("docs/target/page.md"), "keep");
    // Not ignored by git: someone's files.
    write(&ws.join("app/Cargo.toml"), "[package]\nname = \"z\"\n");
    write(&ws.join("app/target/notes.txt"), "keep");

    let out = reclaim_build_output(&ws).await;

    assert_eq!(out.removed, vec!["target", "tools/gpui/target"]);
    assert!(out.freed_bytes >= 64 * 1024, "{out:?}");
    assert!(!ws.join("target").exists());
    assert!(!ws.join("tools/gpui/target").exists());
    assert!(ws.join("docs/target/page.md").exists());
    assert!(ws.join("app/target/notes.txt").exists());
    assert!(ws.join("Cargo.toml").exists());
}

#[tokio::test]
async fn reclaim_keeps_ignored_dir_with_tracked_files_and_dirs_outside_checkouts() {
    let tmp = tempfile::tempdir().unwrap();
    let (_, ws) = pushed_checkout(tmp.path());
    // Force-added under an ignored directory: tracked, so it stays.
    write(&ws.join("target/keep.txt"), "tracked");
    git(&ws, &["add", "-f", "target/keep.txt"]);
    git(&ws, &["commit", "-q", "-m", "track"]);
    let loose = tmp.path().join("loose");
    write(&loose.join("Cargo.toml"), "[package]\nname = \"l\"\n");
    write(&loose.join("target/x"), "x");

    assert!(reclaim_build_output(&ws).await.removed.is_empty());
    assert!(reclaim_build_output(&loose).await.removed.is_empty());
    assert!(ws.join("target/keep.txt").exists());
    assert!(loose.join("target/x").exists());
}

#[tokio::test]
async fn pushed_clean_checkout_has_no_unsaved_work() {
    let tmp = tempfile::tempdir().unwrap();
    let (_, ws) = pushed_checkout(tmp.path());
    build_output(&ws);
    write(&ws.join(".vesper-run/state.json"), "{}");
    write(&ws.join(".git/info/exclude"), ".vesper-run/\n");

    assert!(unsaved_work(&ws, &[]).await.unwrap().is_empty());
}

#[tokio::test]
async fn uncommitted_untracked_and_stashed_work_is_unsaved() {
    let tmp = tempfile::tempdir().unwrap();
    let (_, ws) = pushed_checkout(tmp.path());

    write(&ws.join("new.rs"), "fn main() {}");
    assert_eq!(unsaved_work(&ws, &[]).await.unwrap(), vec!["."]);

    git(&ws, &["stash", "-u", "-q"]);
    assert!(!ws.join("new.rs").exists());
    assert_eq!(unsaved_work(&ws, &[]).await.unwrap(), vec!["."]);
}

#[tokio::test]
async fn commits_pushed_by_vesper_count_as_saved() {
    let tmp = tempfile::tempdir().unwrap();
    let (_, ws) = pushed_checkout(tmp.path());
    write(&ws.join("src/lib.rs"), "pub fn f() {}");
    git(&ws, &["add", "-A"]);
    git(&ws, &["commit", "-q", "-m", "work"]);
    let head = git(&ws, &["rev-parse", "HEAD"]);
    // Pushed from a staging repository: the checkout's own refs never moved.
    assert_eq!(unsaved_work(&ws, &[]).await.unwrap(), vec!["."]);

    let saved = unsaved_work(&ws, std::slice::from_ref(&head)).await.unwrap();
    assert!(saved.is_empty(), "{saved:?}");

    // A sha this checkout doesn't have, or that isn't one, is ignored.
    let bogus = vec!["f".repeat(40), "HEAD; rm -rf /".to_string()];
    assert_eq!(unsaved_work(&ws, &bogus).await.unwrap(), vec!["."]);
}

#[tokio::test]
async fn commits_with_no_origin_are_unsaved() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join(RUN);
    std::fs::create_dir_all(&ws).unwrap();
    git(&ws, &["init", "-q"]);
    write(&ws.join("a.txt"), "a");
    git(&ws, &["add", "-A"]);
    git(&ws, &["commit", "-q", "-m", "local"]);
    let head = git(&ws, &["rev-parse", "HEAD"]);

    assert_eq!(unsaved_work(&ws, &[head]).await.unwrap(), vec!["."]);
}

#[tokio::test]
async fn stray_files_beside_checkouts_are_unsaved() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("scratch");
    write(&ws.join("AGENTS.md"), "rules");
    write(&ws.join(".claude/settings.json"), "{}");
    assert!(unsaved_work(&ws, &[]).await.unwrap().is_empty());

    write(&ws.join("report.md"), "the agent's output");
    assert_eq!(unsaved_work(&ws, &[]).await.unwrap(), vec!["report.md"]);
}

#[tokio::test]
async fn nested_checkouts_are_each_checked() {
    let tmp = tempfile::tempdir().unwrap();
    let (_, ws) = pushed_checkout(tmp.path());
    let parent = tmp.path().join("multi");
    std::fs::create_dir_all(&parent).unwrap();
    std::fs::rename(&ws, parent.join("repo-a")).unwrap();
    write(&parent.join("AGENTS.md"), "rules");
    assert!(unsaved_work(&parent, &[]).await.unwrap().is_empty());

    write(&parent.join("repo-a/dirty.txt"), "x");
    assert_eq!(unsaved_work(&parent, &[]).await.unwrap(), vec!["repo-a"]);
}

#[tokio::test]
async fn release_removes_a_saved_workspace() {
    let tmp = tempfile::tempdir().unwrap();
    let (workspaces, ws) = pushed_checkout(tmp.path());
    build_output(&ws);
    let req = WorkspaceReleaseRequest {
        run_id: RUN.to_string(),
        trusted_commits: Vec::new(),
    };

    let out = release_workspace(&workspaces, &ActiveRuns::default(), &req)
        .await
        .unwrap();

    assert!(out.removed, "{out:?}");
    assert!(out.freed_bytes > 0);
    assert!(!ws.exists());

    let again = release_workspace(&workspaces, &ActiveRuns::default(), &req)
        .await
        .unwrap();
    assert!(again.missing && !again.removed);
}

#[tokio::test]
async fn release_keeps_unsaved_work_but_drops_build_output() {
    let tmp = tempfile::tempdir().unwrap();
    let (workspaces, ws) = pushed_checkout(tmp.path());
    build_output(&ws);
    write(&ws.join("wip.rs"), "// not committed");
    let req = WorkspaceReleaseRequest {
        run_id: RUN.to_string(),
        trusted_commits: Vec::new(),
    };

    let out = release_workspace(&workspaces, &ActiveRuns::default(), &req)
        .await
        .unwrap();

    assert!(!out.removed);
    assert_eq!(out.kept, vec!["."]);
    assert!(out.reclaimed_bytes >= 64 * 1024, "{out:?}");
    assert!(ws.join("wip.rs").exists());
    assert!(!ws.join("target").exists());
}

#[tokio::test]
async fn release_refuses_a_run_with_a_live_turn_and_bad_ids() {
    let tmp = tempfile::tempdir().unwrap();
    let (workspaces, ws) = pushed_checkout(tmp.path());
    let active = ActiveRuns::default();
    let guard = active.enter(RUN);
    let req = WorkspaceReleaseRequest {
        run_id: RUN.to_string(),
        trusted_commits: Vec::new(),
    };
    assert!(release_workspace(&workspaces, &active, &req).await.is_err());
    assert!(ws.exists());
    drop(guard);
    assert!(!active.is_active(RUN));

    for bad in ["../etc", "", "not-a-uuid"] {
        let req = WorkspaceReleaseRequest {
            run_id: bad.to_string(),
            trusted_commits: Vec::new(),
        };
        assert!(release_workspace(&workspaces, &active, &req).await.is_err());
    }
}

#[tokio::test]
async fn janitor_pass_reclaims_idle_workspaces_and_skips_live_ones() {
    let tmp = tempfile::tempdir().unwrap();
    let (workspaces, ws) = pushed_checkout(tmp.path());
    build_output(&ws);
    let active = ActiveRuns::default();
    let cfg = StorageJanitorConfig {
        data_dir: tmp.path().to_path_buf(),
        workspaces_dir: Some(workspaces),
        active: active.clone(),
        stats: SharedDiskStats::default(),
        idle_reclaim_after: Duration::ZERO,
    };

    let guard = active.enter(RUN);
    reclaim_pass(&cfg).await;
    assert!(ws.join("target").exists(), "a live run keeps its build output");
    drop(guard);

    assert!(reclaim_pass(&cfg).await > 0);
    assert!(!ws.join("target").exists());
    assert!(ws.join("Cargo.toml").exists());
}

#[test]
fn disk_stats_and_floor() {
    let tmp = tempfile::tempdir().unwrap();
    let stats = filesystem_disk_stats(tmp.path()).unwrap();
    assert!(stats.total_bytes > 0 && stats.available_bytes <= stats.total_bytes);
    // A tenth of a large disk, at least 20 GiB, at most a quarter of a small one.
    assert_eq!(reclaim_below_free_bytes(1000 << 30), 100 << 30);
    assert_eq!(reclaim_below_free_bytes(100 << 30), 20 << 30);
    assert_eq!(reclaim_below_free_bytes(40 << 30), 10 << 30);
}
