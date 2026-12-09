//! `code_review.go` at the workspace boundary (Go's
//! `TestChatCodeReviewTreeSnapshotAndCleanup`, driven directly rather than
//! through a chat turn), plus its parsers and credential scrubbing.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use vesper_harness::agentdef::{Mode, ResolvedScope, Source};

use super::*;
use crate::engine::test_support::{Env, setup};
use crate::runs::chat::{ChatInput, ChatMessageInput};
use crate::store::code_review::chat_code_reviews;

const URL: &str = "https://github.com/acme/alpha.git";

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

#[test]
fn parses_commit_lists() {
    let a = "a".repeat(40);
    let b = "b".repeat(64);
    let out = format!("{a}\x1ffirst\x1e\n{b}\x1fsecond: x\x1e\nnot-a-sha\x1fthird\x1e\n");
    assert_eq!(
        parse_commit_list(out.as_bytes()),
        vec![
            Commit {
                sha: a.clone(),
                subject: "first".into()
            },
            Commit {
                sha: b,
                subject: "second: x".into()
            },
        ]
    );
    let many: String = (0..150).map(|_| format!("{a}\x1fs\x1e")).collect();
    assert_eq!(parse_commit_list(many.as_bytes()).len(), 100);
    assert!(is_commit(&a) && !is_commit(&a.to_uppercase()) && !is_commit("abc"));
}

#[test]
fn extracts_added_lines_and_excludes_vesper_files() {
    let patch = "@@ -0,0 +1,2 @@\n+one\n+two\n\\ No newline at end of file";
    assert_eq!(extract_added_content(patch), "one\ntwo");
    for p in [
        "",
        "AGENTS.md",
        ".vesper-run",
        ".vesper-run/x",
        ".lazyagents/y",
    ] {
        assert!(is_workspace_excluded(p), "{p}");
    }
    assert!(!is_workspace_excluded("src/AGENTS.md") && !is_workspace_excluded(".vesper-runner"));
}

// The tar reader reads what `git archive` writes: long (PAX) names,
// symlinks, and files cut at the limit.
#[test]
fn reads_git_archives() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path();
    git(repo, &["init", "-q"]);
    let long = format!("{}/file.txt", "d".repeat(120));
    std::fs::create_dir_all(repo.join("d".repeat(120))).unwrap();
    std::fs::write(repo.join(&long), "long\n").unwrap();
    std::fs::write(repo.join("big.txt"), "x".repeat(2000)).unwrap();
    std::os::unix::fs::symlink("big.txt", repo.join("link")).unwrap();
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-qm", "init"]);
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["archive", "--format=tar", "HEAD"])
        .output()
        .unwrap();
    let entries: HashMap<String, Vec<u8>> = read_tar(&out.stdout, 1001)
        .into_iter()
        .map(|e| (e.name, e.data))
        .collect();
    assert_eq!(entries[&long], b"long\n");
    assert_eq!(entries["link"], b"big.txt");
    assert_eq!(entries["big.txt"].len(), 1001);
    assert_eq!(entries.len(), 3, "{:?}", entries.keys());
    assert!(read_tar(b"garbage", 10).is_empty());

    // A forged base-256 size near u64::MAX ends the archive instead of
    // overflowing the next header's offset.
    let mut forged = vec![0u8; 1024];
    forged[0] = b'a';
    forged[124] = 0x80;
    forged[128..136].fill(0xff); // u64::MAX
    forged[156] = b'0';
    assert!(read_tar(&forged, 10).len() <= 1);
}

// A coding chat turn gets no credential that can push; its setup ends by
// dropping them.
#[tokio::test]
async fn push_credentials_are_scrubbed() {
    let Some(e) = setup().await else { return };
    let env = HashMap::from([
        ("GH_TOKEN".to_string(), "t1".to_string()),
        ("GITHUB_TOKEN".to_string(), "t2".to_string()),
        ("GIT_PAT".to_string(), "t3".to_string()),
        (SSH_KEY_ENV.to_string(), "key".to_string()),
        ("KEEP".to_string(), "yes".to_string()),
    ]);
    let out = e.runner.without_push_credentials(&env).unwrap();
    assert_eq!(
        out,
        HashMap::from([
            ("KEEP".to_string(), "yes".to_string()),
            ("GIT_TERMINAL_PROMPT".to_string(), "0".to_string()),
        ])
    );
    let (c, _) = coding_chat(&e, false).await;
    assert_eq!(e.runner.chat_setup_credentials_done(&c).unwrap(), "");
    let (c, _) = coding_chat(&e, true).await;
    assert_eq!(
        e.runner.chat_setup_credentials_done(&c).unwrap(),
        "rm -f \"${VESPER_SSH_DIR:-$PWD/.vesper-run/ssh}/id\"\nunset GH_TOKEN GITHUB_TOKEN GIT_PAT VESPER_SSH_KEY\nexport GIT_TERMINAL_PROMPT=0\n"
    );
    e.finish().await;
}

/// A chat's run, with repo:write when `write`, and its workspace.
async fn coding_chat(e: &Env, write: bool) -> (RunCtx, PathBuf) {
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
    c.spec.scopes.retain(|s| s.scope != "repo:write");
    if write {
        c.spec.scopes.push(ResolvedScope {
            scope: "repo:write".into(),
            mode: Mode::Allowed,
            source: Source::Agent,
        });
    }
    let id = c.run.id.to_string();
    e.runner
        .backend
        .ensure_workspace(&e.ctx.cancel, &id)
        .await
        .unwrap();
    (c, PathBuf::from(e.runner.backend.workspace_dir(&id)))
}

/// Attaches a checkout of a new origin at `alpha` in the chat's workspace;
/// returns the checkout.
async fn attach_checkout(e: &Env, c: &RunCtx, ws: &Path) -> PathBuf {
    let origin = e.dir.path().join(format!("origin-{}.git", c.run.id));
    git(
        e.dir.path(),
        &["init", "-q", "--bare", origin.to_str().unwrap()],
    );
    let seed = e.dir.path().join(format!("seed-{}", c.run.id));
    git(
        e.dir.path(),
        &[
            "clone",
            "-q",
            origin.to_str().unwrap(),
            seed.to_str().unwrap(),
        ],
    );
    std::fs::write(seed.join("README.md"), "hello\n").unwrap();
    std::fs::write(seed.join("old.txt"), "old\n").unwrap();
    std::fs::write(seed.join("gone.txt"), "gone\n").unwrap();
    git(&seed, &["add", "-A"]);
    git(&seed, &["commit", "-qm", "initial"]);
    git(&seed, &["push", "-q", "origin", "HEAD:main"]);
    let checkout = ws.join("alpha");
    git(
        ws,
        &[
            "clone",
            "-q",
            origin.to_str().unwrap(),
            checkout.to_str().unwrap(),
        ],
    );
    let chat = qc::chat_session_for_run(&e.pool, Some(c.run.id))
        .await
        .unwrap()
        .unwrap();
    qrepo::attach_chat_repository(&e.pool, chat.id, URL, "alpha")
        .await
        .unwrap();
    checkout
}

fn sh(dir: &Path, script: &str) {
    let out = Command::new("sh")
        .arg("-c")
        .arg(script)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "T")
        .env("GIT_AUTHOR_EMAIL", "t@x")
        .env("GIT_COMMITTER_NAME", "T")
        .env("GIT_COMMITTER_EMAIL", "t@x")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}

async fn tree_of(
    e: &Env,
    c: &RunCtx,
) -> (crate::store::models::ChatCodeReview, Vec<CodeReviewFile>) {
    let chat = qc::chat_session_for_run(&e.pool, Some(c.run.id))
        .await
        .unwrap()
        .unwrap();
    let mut reviews = chat_code_reviews(&e.pool, chat.id).await.unwrap();
    assert_eq!(reviews.len(), 1, "{reviews:?}");
    let rv = reviews.remove(0);
    let tree = serde_json::from_value(rv.tree.clone()).unwrap();
    (rv, tree)
}

// The review holds the branch's whole tree: unchanged files from HEAD,
// added, renamed and untracked files, without deleted ones or Vesper's own,
// binaries without content and oversize files truncated. Secrets are
// redacted.
#[tokio::test]
async fn saves_the_branch_tree() {
    let Some(e) = setup().await else { return };
    let (c, ws) = coding_chat(&e, true).await;
    let checkout = attach_checkout(&e, &c, &ws).await;
    sh(
        &checkout,
        r#"git checkout -q -b feat/tree-view
mkdir -p src assets big
printf 'package src\nconst V = 1\nkey s3cret-token\n' > src/app.go
git mv old.txt renamed.txt
git rm -q gone.txt
printf '\000\001\002\003' > assets/icon.bin
python3 -c 'open("big/dump.txt","w").write("x"*140000)'
git add -A
git commit -qm 'branch changes'
printf 'uncommitted line\n' > untracked.txt
mkdir -p .vesper-run/secret
printf 'hidden\n' > .vesper-run/secret/leak.txt
printf 'instructions\n' > AGENTS.md"#,
    );
    let sensitive = HashMap::from([("TOKEN".to_string(), "s3cret-token".to_string())]);
    e.runner
        .save_code_reviews(&e.ctx, &c, &sensitive, false, None)
        .await;
    let (rv, tree) = tree_of(&e, &c).await;
    assert_eq!(rv.branch.as_deref(), Some("feat/tree-view"));
    assert!(rv.dirty && !rv.live && rv.head_sha.is_some(), "{rv:?}");
    assert_eq!(
        rv.commits[0]["subject"], "branch changes",
        "{:?}",
        rv.commits
    );
    let by_path: HashMap<&str, &CodeReviewFile> =
        tree.iter().map(|f| (f.path.as_str(), f)).collect();
    let readme = by_path["README.md"];
    assert!(!readme.binary && !readme.truncated);
    assert_eq!(readme.content.as_deref(), Some("hello\n"));
    let app = by_path["src/app.go"].content.as_deref().unwrap();
    assert!(
        app.contains("const V = 1") && !app.contains("s3cret-token") && app.contains("[redacted]")
    );
    assert!(by_path.contains_key("renamed.txt"));
    assert!(
        by_path["untracked.txt"]
            .content
            .as_deref()
            .unwrap()
            .contains("uncommitted line")
    );
    for p in [
        "old.txt",
        "gone.txt",
        "AGENTS.md",
        ".vesper-run/secret/leak.txt",
    ] {
        assert!(!by_path.contains_key(p), "{p} must not be in the tree");
    }
    let icon = by_path["assets/icon.bin"];
    assert!(
        icon.binary && icon.content.is_none() && !icon.truncated,
        "{icon:?}"
    );
    let big = by_path["big/dump.txt"];
    assert!(
        !big.binary && big.content.is_none() && big.truncated,
        "{big:?}"
    );
    e.finish().await;
}

// A live review with the turn's cache writes the tree only when it changed.
#[tokio::test]
async fn live_reviews_skip_unchanged_trees() {
    let Some(e) = setup().await else { return };
    let (c, ws) = coding_chat(&e, true).await;
    let checkout = attach_checkout(&e, &c, &ws).await;
    let cache = CodeReviewCache::default();
    let env = HashMap::new();
    e.runner
        .save_code_reviews(&e.ctx, &c, &env, true, Some(&cache))
        .await;
    let (rv, tree) = tree_of(&e, &c).await;
    assert!(rv.live && !tree.is_empty());
    sqlx::query("UPDATE chat_code_reviews SET tree = '[]'::jsonb")
        .execute(&e.pool)
        .await
        .unwrap();
    e.runner
        .save_code_reviews(&e.ctx, &c, &env, true, Some(&cache))
        .await;
    assert!(
        tree_of(&e, &c).await.1.is_empty(),
        "an unchanged tree is not rewritten"
    );
    std::fs::write(checkout.join("new.txt"), "new\n").unwrap();
    e.runner
        .save_code_reviews(&e.ctx, &c, &env, true, Some(&cache))
        .await;
    let (_, tree) = tree_of(&e, &c).await;
    let added = tree.iter().find(|f| f.path == "new.txt").expect("new.txt");
    assert_eq!(added.content.as_deref(), Some("new"));
    // The final review settles it.
    e.runner
        .save_code_reviews(&e.ctx, &c, &env, false, Some(&cache))
        .await;
    assert!(!tree_of(&e, &c).await.0.live);
    e.finish().await;
}

// The watcher runs only for a coding chat with repo:write, and saves a live
// review once the checkout changes.
#[tokio::test]
async fn watcher_saves_live_reviews() {
    let Some(e) = setup().await else { return };
    let (c, _) = coding_chat(&e, false).await;
    let (cache, stop) = e
        .runner
        .watch_code_review(&e.ctx, &c, &HashMap::new())
        .await;
    assert!(cache.is_none());
    stop.stop().await;

    let (c, ws) = coding_chat(&e, true).await;
    let checkout = attach_checkout(&e, &c, &ws).await;
    let (cache, stop) = e
        .runner
        .watch_code_review(&e.ctx, &c, &HashMap::new())
        .await;
    assert!(cache.is_some());
    // Let the watcher read its first signature before the change.
    tokio::time::sleep(Duration::from_millis(500)).await;
    std::fs::write(checkout.join("new.txt"), "new\n").unwrap();
    let chat = qc::chat_session_for_run(&e.pool, Some(c.run.id))
        .await
        .unwrap()
        .unwrap();
    let start = Instant::now();
    loop {
        let reviews = chat_code_reviews(&e.pool, chat.id).await.unwrap();
        if reviews.first().is_some_and(|r| r.live) {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "no live review");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    stop.stop().await;
    e.finish().await;
}
