use std::path::{Path, PathBuf};
use std::process::Command;

use super::*;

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
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn sh(dir: &Path, script: &str) -> String {
    let out = Command::new("sh")
        .arg("-c")
        .arg(script)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("run sh");
    assert!(
        out.status.success(),
        "script failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn write(path: &Path, body: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, body).unwrap();
}

/// `<tmp>/ws`, cloned from a bare origin with one pushed commit: a crate
/// whose `target/` is ignored.
fn pushed_checkout(tmp: &Path) -> PathBuf {
    let origin = tmp.join("origin.git");
    std::fs::create_dir_all(&origin).unwrap();
    git(&origin, &["init", "-q", "--bare"]);
    git(tmp, &["clone", "-q", origin.to_str().unwrap(), "ws"]);
    let ws = tmp.join("ws");
    write(&ws.join("Cargo.toml"), "[package]\nname = \"x\"\n");
    write(&ws.join(".gitignore"), "/target\n");
    git(&ws, &["add", "-A"]);
    git(&ws, &["commit", "-q", "-m", "init"]);
    git(&ws, &["push", "-q", "origin", "HEAD:main"]);
    ws
}

fn unsaved(ws: &Path, trusted: &[String]) -> Vec<String> {
    parse_unsaved(&sh(ws, &release_check_script(trusted)))
}

#[test]
fn a_pushed_clean_checkout_can_go() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = pushed_checkout(tmp.path());
    write(&ws.join("target/debug/x.rlib"), "x");
    assert!(unsaved(&ws, &[]).is_empty());
}

#[test]
fn uncommitted_and_stashed_work_keeps_it() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = pushed_checkout(tmp.path());
    write(&ws.join("wip.rs"), "x");
    assert_eq!(unsaved(&ws, &[]), vec!["."]);
    git(&ws, &["stash", "-u", "-q"]);
    assert_eq!(unsaved(&ws, &[]), vec!["."]);
}

#[test]
fn commits_vesper_pushed_count_as_saved() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = pushed_checkout(tmp.path());
    write(&ws.join("lib.rs"), "x");
    git(&ws, &["add", "-A"]);
    git(&ws, &["commit", "-q", "-m", "work"]);
    let head = git(&ws, &["rev-parse", "HEAD"]);
    assert_eq!(unsaved(&ws, &[]), vec!["."]);
    assert!(unsaved(&ws, std::slice::from_ref(&head)).is_empty());
    // Not a sha: never reaches the script.
    let script = release_check_script(&["$(touch pwned)".to_string()]);
    assert!(!script.contains("pwned"));
}

#[test]
fn commits_with_no_origin_keep_it() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    git(&ws, &["init", "-q"]);
    write(&ws.join("a"), "a");
    git(&ws, &["add", "-A"]);
    git(&ws, &["commit", "-q", "-m", "local"]);
    let head = git(&ws, &["rev-parse", "HEAD"]);
    assert_eq!(unsaved(&ws, &[head]), vec!["."]);
}

#[test]
fn stray_files_and_nested_checkouts() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = pushed_checkout(tmp.path());
    let root = tmp.path().join("root");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::rename(&ws, root.join("repo")).unwrap();
    write(&root.join("AGENTS.md"), "rules");
    write(&root.join(".vesper-run/x"), "x");
    write(&root.join("lost+found/x"), "x");
    assert!(unsaved(&root, &[]).is_empty());

    write(&root.join("repo/dirty"), "x");
    write(&root.join("notes file.md"), "the agent's output");
    assert_eq!(unsaved(&root, &[]), vec!["notes file.md", "repo"]);
}

#[test]
fn reclaim_removes_only_ignored_untracked_build_output() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = pushed_checkout(tmp.path());
    write(&ws.join("target/debug/big"), &"x".repeat(32 * 1024));
    write(&ws.join("web/package.json"), "{}");
    write(&ws.join("web/.gitignore"), "node_modules/\n");
    write(&ws.join("web/node_modules/dep/index.js"), "x");
    write(&ws.join("docs/target/page.md"), "no manifest beside it");
    write(&ws.join("app/Cargo.toml"), "[package]\nname = \"a\"\n");
    write(&ws.join("app/target/notes"), "not ignored");

    let (bytes, mut dirs) = parse_reclaimed(&sh(&ws, &reclaim_build_output_script()));
    dirs.sort();

    assert_eq!(dirs, vec!["target", "web/node_modules"]);
    assert!(bytes >= 32 * 1024, "{bytes}");
    assert!(!ws.join("target").exists());
    assert!(!ws.join("web/node_modules").exists());
    assert!(ws.join("docs/target/page.md").exists());
    assert!(ws.join("app/target/notes").exists());
    assert!(unsaved(&ws, &[]).len() == 1, "the untracked app/ is still unsaved");
}

#[test]
fn reclaim_keeps_tracked_files_in_ignored_dirs() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = pushed_checkout(tmp.path());
    write(&ws.join("target/keep"), "tracked");
    git(&ws, &["add", "-f", "target/keep"]);
    git(&ws, &["commit", "-q", "-m", "track"]);
    let (_, dirs) = parse_reclaimed(&sh(&ws, &reclaim_build_output_script()));
    assert!(dirs.is_empty());
    assert!(ws.join("target/keep").exists());
}

#[test]
fn parsers_ignore_other_output() {
    assert_eq!(
        parse_unsaved("noise\nvesper-unsaved .\nvesper-unsaved .\nvesper-unsaved \n"),
        vec!["."]
    );
    assert_eq!(
        parse_reclaimed("x\nvesper-reclaimed 2 target\nvesper-reclaimed bad\n"),
        (2048, vec!["target".to_string()])
    );
}
