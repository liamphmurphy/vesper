//! Ports of Go's `repomap_internal_test.go`, plus the map delivered from a
//! run's recorded base commit.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use chrono::TimeZone;

use super::*;
use crate::engine::test_support::setup;
use crate::runs::chat::{ChatInput, ChatMessageInput};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=T", "-c", "user.email=t@example.com"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// A repository like Go's test's, committed, with README.md changed after.
fn sample_repo(dir: &Path) -> String {
    let write = |p: &str, body: &str| {
        let path = dir.join(p);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    };
    git(dir, &["init", "-q", "-b", "main"]);
    write(
        "README.md",
        "# Thing\n\n<img src=x>\n\nThing tracks widgets. It has more to say.\n",
    );
    write(
        "Makefile",
        "VAR := 1\n.PHONY: test\nbuild: deps\n\tgo build\ntest:\n\tgo test ./...\n",
    );
    write("server/go.mod", "module example.com/thing\n");
    write("server/cmd/thing/main.go", "package main\n");
    write(
        "server/internal/store/doc.go",
        "// Package store reads and writes widgets. Postgres only.\npackage store\n",
    );
    write(
        "web/package.json",
        r#"{"description": "The web app", "scripts": {"dev": "next dev", "test": "vitest"}}"#,
    );
    write("web/node_modules/x/README.md", "vendored\n");
    write("AGENTS.md", "rules\n");
    git(dir, &["add", "."]);
    git(dir, &["commit", "-qm", "init"]);
    let commit = git(dir, &["rev-parse", "HEAD"]);
    write("README.md", "# Changed after the commit\n\nNot this.\n");
    commit
}

// The map is read from the commit itself: a file changed in the working tree
// afterwards doesn't show, and the map names its commit.
#[test]
fn repo_map_is_built_from_the_commit() {
    let dir = tempfile::tempdir().unwrap();
    let commit = sample_repo(dir.path());
    let out = Command::new("sh")
        .arg("-c")
        .arg(repo_map_script(&commit))
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let input = parse_repo_map_output(&String::from_utf8_lossy(&out.stdout));
    let at = Utc.with_ymd_and_hms(2026, 11, 13, 9, 0, 0).unwrap();
    let m = build_repo_map("github.com/acme/thing", "main", &commit, at, &input);
    for want in [
        "# Repo map: github.com/acme/thing".to_string(),
        format!("commit `{commit}` (`main`) on 2026-11-13 09:00 UTC"),
        "README: Thing tracks widgets.".into(),
        "`web/` (1 files): The web app".into(),
        "`server/internal/store/` (1): Package store reads and writes widgets.".into(),
        "Go commands: `server/cmd/thing`".into(),
        "`make` targets (Makefile): `build`, `test`".into(),
        "npm scripts (web/package.json): `dev`, `test`".into(),
        "Go module in `server/`".into(),
        "`AGENTS.md`".into(),
    ] {
        assert!(m.contains(&want), "map lacks {want:?}:\n{m}");
    }
    for not in ["Not this", "node_modules", "VAR", "`.PHONY`"] {
        assert!(!m.contains(not), "map has {not:?}:\n{m}");
    }
    assert!(m.len() <= REPO_MAP_BUDGET + 100, "map is {} bytes", m.len());
}

// A file can't forge a section marker: content lines are prefixed.
#[test]
fn repo_map_output_cant_be_forged() {
    let input = parse_repo_map_output(&format!(
        "{MAP_TREE}\n|a.go\n{MAP_FILE}README.md\n|{MAP_FILE}evil\n|{MAP_TREE}\n|hi\n"
    ));
    assert_eq!(input.tree.len(), 1);
    assert_eq!(input.files.len(), 1);
    assert_eq!(
        input.files["README.md"],
        format!("{MAP_FILE}evil\n{MAP_TREE}\nhi\n")
    );
}

#[test]
fn take_base_commit_strips_the_line() {
    let sha = "ab".repeat(20);
    let (log, commit, r#ref) = take_base_commit(&format!(
        "→ cloning\n{BASE_COMMIT_PREFIX}{sha} origin/epic/x\n→ ready"
    ));
    assert_eq!(
        (log.as_str(), commit.as_str(), r#ref.as_str()),
        ("→ cloning\n→ ready", sha.as_str(), "epic/x")
    );
    let (_, commit, _) = take_base_commit(&format!("{BASE_COMMIT_PREFIX}$(rm -rf /) origin/main"));
    assert_eq!(commit, "");
}

// The base is the epic branch when it's on origin, then the base branch.
#[test]
fn base_commit_script_prefers_the_epic_branch() {
    let s = base_commit_script("main", "epic/x");
    assert!(
        s.contains("for ref in 'origin/epic/x' 'origin/main' 'origin/HEAD';"),
        "{s}"
    );
    let s = base_commit_script("", "");
    assert!(s.contains("for ref in 'origin/HEAD';"), "{s}");
}

#[test]
fn repo_map_cache_evicts_oldest() {
    let c = RepoMapCache::default();
    for i in 0..=REPO_MAP_CACHE_SIZE {
        let first = char::from(b'a' + (i % 26) as u8);
        c.put(&format!("{first}{}", "x".repeat(i)), "m");
    }
    assert!(c.get("a").is_none());
    assert_eq!(c.len(), REPO_MAP_CACHE_SIZE);
}

#[test]
fn long_and_unfinished_sentences() {
    assert_eq!(first_sentence("One. Two."), "One.");
    assert_eq!(
        first_sentence("Lists things, such as:"),
        "Lists things, such as…"
    );
    let long = "é".repeat(100);
    let s = first_sentence(&long);
    assert!(s.ends_with('…') && s.len() <= 160, "{s}");
}

// A run's map is built from the base commit setup recorded, cached by
// repository and commit, and announced once.
#[tokio::test]
async fn repo_map_file_uses_the_recorded_base_commit() {
    let Some(mut e) = setup().await else { return };
    Arc::get_mut(&mut e.runner)
        .expect("sole runner handle")
        .cfg
        .repo_map = true;
    let input = ChatInput {
        title: "Map".into(),
        message: Some(ChatMessageInput {
            body: "hello".into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let chat = e.runs.start_chat(e.ws, e.me, input).await.unwrap();
    let mut c = e.runner.load(chat.current_run_id.unwrap()).await.unwrap();
    let env = HashMap::new();
    assert!(
        e.runner
            .repo_map_file(&e.ctx, &c, &env)
            .await
            .unwrap()
            .is_none()
    );
    c.repo_url = Some("https://github.com/Acme/Thing.git".into());
    assert!(
        e.runner
            .repo_map_file(&e.ctx, &c, &env)
            .await
            .unwrap()
            .is_none()
    );

    let id = c.run.id.to_string();
    e.runner
        .backend
        .ensure_workspace(&e.ctx.cancel, &id)
        .await
        .unwrap();
    let ws = e.runner.backend.workspace_dir(&id);
    let commit = sample_repo(Path::new(&ws));
    e.runner
        .event(
            &e.ctx,
            c.run.id,
            "lifecycle",
            json!({"state": REPO_MAP_EVENT, "commit": "nope", "ref": "x"}),
        )
        .await;
    e.runner
        .event(
            &e.ctx,
            c.run.id,
            "lifecycle",
            json!({"state": REPO_MAP_EVENT, "commit": commit, "ref": "main"}),
        )
        .await;
    for _ in 0..2 {
        let f = e
            .runner
            .repo_map_file(&e.ctx, &c, &env)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(f.path, REPO_MAP_PATH);
        let m = String::from_utf8(f.body).unwrap();
        assert!(m.starts_with("# Repo map: github.com/acme/thing"), "{m}");
        assert!(m.contains(&format!("commit `{commit}` (`main`)")), "{m}");
    }
    let generated = qs::list_run_events(&e.pool, c.run.id, 0)
        .await
        .unwrap()
        .into_iter()
        .filter(|ev| ev.payload["state"] == "repo_map_generated")
        .count();
    assert_eq!(generated, 1);
    e.finish().await;
}
