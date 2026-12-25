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
fn parsers_ignore_other_output() {
    assert_eq!(
        parse_unsaved("noise\nvesper-unsaved .\nvesper-unsaved .\nvesper-unsaved \n"),
        vec!["."]
    );
}
