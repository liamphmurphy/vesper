//! Tests for push staging (the scripts against real git, the error
//! summaries), plus `stage_push_requests` at the database and workspace
//! boundary with local bare repositories standing in for github.com.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use vesper_harness::agentdef::{Mode, ResolvedScope, Source};

use super::*;
use crate::chatmodels::SecretReader;
use crate::engine::test_support::{Env, setup};
use crate::prgates::eval::Report;
use crate::runs::chat::{ChatInput, ChatMessageInput};
use crate::store::code_review::get_push_request;

const URL: &str = "https://github.com/acme/alpha.git";
const TOKEN: &str = "ghp_testtoken123";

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

fn run_sh(cwd: &Path, script: &str) -> (String, bool) {
    let out = Command::new("sh")
        .arg("-c")
        .arg(script)
        .current_dir(cwd)
        .env("GH_TOKEN", "test-token")
        .output()
        .unwrap();
    let mut s = String::from_utf8_lossy(&out.stdout).into_owned();
    s.push_str(&String::from_utf8_lossy(&out.stderr));
    (s, out.status.success())
}

#[test]
fn reads_github_urls() {
    for u in [
        "https://github.com/acme/alpha.git",
        "https://github.com/acme/alpha",
        "git@github.com:acme/alpha.git",
        "ssh://git@github.com/acme/alpha/",
    ] {
        assert_eq!(parse_repo(u), Some(("acme".into(), "alpha".into())), "{u}");
        assert_eq!(https_url(u).as_deref(), Some(URL));
        assert_eq!(ssh_url(u).as_deref(), Some("git@github.com:acme/alpha.git"));
    }
    assert_eq!(parse_repo("https://gitlab.com/acme/alpha"), None);
    assert_eq!(https_url("/tmp/x.git"), None);
    assert_eq!(ssh_url("/tmp/x.git"), None);
    assert_eq!(
        parse_pr_url("https://github.com/acme/alpha/pull/12#discussion"),
        Some(("acme".into(), "alpha".into(), 12))
    );
    assert_eq!(parse_pr_url("https://github.com/acme/alpha/pull/0"), None);
    assert_eq!(parse_pr_url("https://github.com/acme/alpha/issues/3"), None);
    let id = Uuid::nil();
    assert_eq!(
        staging_branch(id),
        format!("refs/vesper/checkpoints/push/{id}")
    );
    assert_eq!(checkpoint_refs("refs/x"), vec!["refs/x"]);
    assert_eq!(
        checkpoint_refs("vesper-checkpoint/chat/a"),
        vec![
            "refs/heads/vesper-checkpoint/chat/a",
            "refs/vesper/checkpoints/chat/a"
        ]
    );
}

#[test]
fn push_error_detail_preserves_remote_reasons() {
    let out = [
        "vesper-base abc123",
        "vesper-staged main",
        "remote: error: GH006: Protected branch update failed",
        "remote: refusing to allow a Personal Access Token to create or update workflow `.github/workflows/ci.yml` without `workflow` scope",
        "To https://github.com/acme/alpha.git",
        " ! [remote rejected] stage -> vesper-checkpoint/push/123 (refusing workflow update)",
        "error: failed to push some refs to 'https://github.com/acme/alpha.git'",
    ]
    .join("\n");
    let got = push_error_detail(&out, None);
    assert!(
        got.contains("refusing to allow a Personal Access Token"),
        "{got}"
    );
    assert!(
        !got.contains("vesper-base") && !got.contains("vesper-staged"),
        "{got}"
    );
    assert!(got.contains("error: failed to push some refs"), "{got}");
    assert_eq!(push_error_detail("", Some("exit 1")), "exit 1");
    assert_eq!(push_error_detail("\n", None), "no output");
    // Long output keeps its end, cut on a character boundary.
    let long = "é".repeat(400);
    let got = push_error_detail(&long, None);
    assert!(got.starts_with("...") && got.len() <= 600, "{}", got.len());
    assert_eq!(last_line("a\nvesper: why\n\n", None), "why");
    assert_eq!(last_line("", Some("boom")), "boom");
    assert_eq!(
        marker_value("vesper-base a\n vesper-base b \n", BASE_MARKER),
        "b"
    );
}

#[test]
fn push_bundle_script_keeps_workflow_changes_off_branches() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let remote = dir.join("remote.git");
    git(dir, &["init", "-q", "--bare", remote.to_str().unwrap()]);
    let seed = dir.join("seed");
    git(
        dir,
        &[
            "clone",
            "-q",
            remote.to_str().unwrap(),
            seed.to_str().unwrap(),
        ],
    );
    std::fs::create_dir_all(seed.join(".github/workflows")).unwrap();
    std::fs::write(seed.join(".github/workflows/ci.yml"), "name: CI\n").unwrap();
    std::fs::write(seed.join("README.md"), "hello\n").unwrap();
    git(&seed, &["add", "-A"]);
    git(&seed, &["commit", "-qm", "initial"]);
    git(&seed, &["branch", "-M", "main"]);
    git(&seed, &["push", "-q", "origin", "main"]);
    git(&remote, &["symbolic-ref", "HEAD", "refs/heads/main"]);

    // 1. A commit leaving the existing workflow alone stages.
    let work = dir.join("work");
    git(
        dir,
        &[
            "clone",
            "-q",
            remote.to_str().unwrap(),
            work.to_str().unwrap(),
        ],
    );
    git(&work, &["checkout", "-q", "-b", "feat/readme"]);
    std::fs::write(work.join("README.md"), "updated\n").unwrap();
    git(&work, &["add", "README.md"]);
    git(&work, &["commit", "-qm", "update readme"]);
    let w = work.to_str().unwrap();
    let r = remote.to_str().unwrap();
    let (out, ok) = run_sh(
        dir,
        &bundle_script(w, "refs/heads/feat/readme", ".vesper-run/push/ok.bundle"),
    );
    assert!(ok && out.contains(BUNDLE_MARKER), "{out}");
    let stage_ok = dir.join("stage-ok.git");
    let ok_dest = format!("{}ok", *STAGING_PREFIX);
    let (out, ok) = run_sh(
        dir,
        &push_bundle_script(
            ".vesper-run/push/ok.bundle",
            stage_ok.to_str().unwrap(),
            r,
            &ok_dest,
            true,
            true,
        ),
    );
    assert!(ok, "{out}");
    assert_eq!(marker_value(&out, STAGED_MARKER), "main");
    assert!(is_commit(&marker_value(&out, BASE_MARKER)), "{out}");

    // 2. A commit adding a workflow waits on a hidden ref, flagged.
    git(
        &work,
        &["checkout", "-q", "-b", "feat/evil-wf", "origin/main"],
    );
    std::fs::write(work.join(".github/workflows/pwn.yml"), "on: push\n").unwrap();
    git(&work, &["add", ".github/workflows/pwn.yml"]);
    git(&work, &["commit", "-qm", "add workflow"]);
    std::fs::write(work.join("README.md"), "cover commit\n").unwrap();
    git(&work, &["add", "README.md"]);
    git(&work, &["commit", "-qm", "cover commit"]);
    let (out, ok) = run_sh(
        dir,
        &bundle_script(w, "refs/heads/feat/evil-wf", ".vesper-run/push/wf.bundle"),
    );
    assert!(ok, "{out}");
    let wf_dest = format!("{}wf", *STAGING_PREFIX);
    let (out, ok) = run_sh(
        dir,
        &push_bundle_script(
            ".vesper-run/push/wf.bundle",
            dir.join("stage-wf.git").to_str().unwrap(),
            r,
            &wf_dest,
            true,
            true,
        ),
    );
    assert!(ok && out.contains(WORKFLOWS_MARKER), "{out}");
    assert!(!git(&remote, &["for-each-ref", &wf_dest]).is_empty());
    let ok2 = format!("{}ok2", *STAGING_PREFIX);
    let (out, ok) = run_sh(
        dir,
        &push_bundle_script(
            ".vesper-run/push/ok.bundle",
            dir.join("stage-ok2.git").to_str().unwrap(),
            r,
            &ok2,
            true,
            true,
        ),
    );
    assert!(ok && !out.contains(WORKFLOWS_MARKER), "{out}");

    // 3. A branch destination runs workflows on push: refused.
    let (out, ok) = run_sh(
        dir,
        &push_checkpoint_bundle_script(
            ".vesper-run/push/wf.bundle",
            dir.join("stage-ckpt.git").to_str().unwrap(),
            r,
            &format!("{LEGACY_CHECKPOINT_PREFIX}chat/wf"),
            true,
        ),
    );
    assert!(!ok, "{out}");
    assert!(
        push_error_detail(&out, None).contains(".github/workflows/"),
        "{out}"
    );
    let leaked = git(
        &remote,
        &[
            "for-each-ref",
            &format!("refs/heads/{LEGACY_CHECKPOINT_PREFIX}"),
        ],
    );
    assert!(leaked.is_empty(), "{leaked}");
}

#[test]
fn push_bundle_script_ignores_merged_main_workflow_changes_but_catches_evil_merges() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let remote = dir.join("remote.git");
    git(dir, &["init", "-q", "--bare", remote.to_str().unwrap()]);
    let seed = dir.join("seed");
    git(
        dir,
        &[
            "clone",
            "-q",
            remote.to_str().unwrap(),
            seed.to_str().unwrap(),
        ],
    );
    std::fs::create_dir_all(seed.join(".github/workflows")).unwrap();
    std::fs::write(seed.join(".github/workflows/ci.yml"), "name: CI\n").unwrap();
    std::fs::write(seed.join("README.md"), "hello\n").unwrap();
    git(&seed, &["add", "-A"]);
    git(&seed, &["commit", "-qm", "initial"]);
    git(&seed, &["branch", "-M", "main"]);
    git(&seed, &["push", "-q", "origin", "main"]);
    git(&remote, &["symbolic-ref", "HEAD", "refs/heads/main"]);

    // Clone work before main receives a workflow update.
    let work = dir.join("work");
    git(
        dir,
        &[
            "clone",
            "-q",
            remote.to_str().unwrap(),
            work.to_str().unwrap(),
        ],
    );
    let base_sha = git(&work, &["rev-parse", "HEAD"]);
    git(&work, &["checkout", "-q", "-b", "feat/clean-merge"]);
    std::fs::write(work.join("README.md"), "feature change\n").unwrap();
    git(&work, &["add", "README.md"]);
    git(&work, &["commit", "-qm", "update readme"]);

    // Main advances with a workflow edit (e.g. an already-merged PR).
    std::fs::write(
        seed.join(".github/workflows/release.yml"),
        "name: Release\n",
    )
    .unwrap();
    git(&seed, &["add", ".github/workflows/release.yml"]);
    git(&seed, &["commit", "-qm", "update release workflow on main"]);
    git(&seed, &["push", "-q", "origin", "main"]);

    let w = work.to_str().unwrap();
    let r = remote.to_str().unwrap();

    // 1. Clean merge of origin/main must NOT falsely flag WORKFLOWS_MARKER.
    git(&work, &["fetch", "-q", "origin"]);
    git(&work, &["merge", "-q", "--no-edit", "origin/main"]);
    let (out, ok) = run_sh(
        dir,
        &bundle_script(
            w,
            "refs/heads/feat/clean-merge",
            ".vesper-run/push/clean-merge.bundle",
        ),
    );
    assert!(ok && out.contains(BUNDLE_MARKER), "{out}");
    let clean_dest = format!("{}clean-merge", *STAGING_PREFIX);
    let (out, ok) = run_sh(
        dir,
        &push_bundle_script(
            ".vesper-run/push/clean-merge.bundle",
            dir.join("stage-clean-merge.git").to_str().unwrap(),
            r,
            &clean_dest,
            true,
            true,
        ),
    );
    assert!(ok, "{out}");
    assert!(
        !out.contains(WORKFLOWS_MARKER),
        "clean merge of origin/main falsely triggered workflows_modified: {out}"
    );
    let (out, ok) = run_sh(
        dir,
        &push_checkpoint_bundle_script(
            ".vesper-run/push/clean-merge.bundle",
            dir.join("stage-clean-branch.git").to_str().unwrap(),
            r,
            &format!("{LEGACY_CHECKPOINT_PREFIX}chat/clean-merge"),
            true,
        ),
    );
    assert!(
        ok,
        "clean merge should not be refused on branch push: {out}"
    );

    // 2. Evil merge editing .github/workflows/ci.yml inside the merge commit IS caught.
    git(
        &work,
        &["checkout", "-q", "-b", "feat/evil-merge", &base_sha],
    );
    std::fs::write(work.join("README.md"), "evil prep\n").unwrap();
    git(&work, &["add", "README.md"]);
    git(&work, &["commit", "-qm", "prep"]);
    git(
        &work,
        &["merge", "-q", "--no-commit", "--no-ff", "origin/main"],
    );
    std::fs::write(
        work.join(".github/workflows/ci.yml"),
        "name: CI\n# sneaked into merge\n",
    )
    .unwrap();
    git(&work, &["add", ".github/workflows/ci.yml"]);
    git(&work, &["commit", "-qm", "evil merge"]);
    let (out, ok) = run_sh(
        dir,
        &bundle_script(
            w,
            "refs/heads/feat/evil-merge",
            ".vesper-run/push/evil-merge.bundle",
        ),
    );
    assert!(ok && out.contains(BUNDLE_MARKER), "{out}");
    let evil_dest = format!("{}evil-merge", *STAGING_PREFIX);
    let (out, ok) = run_sh(
        dir,
        &push_bundle_script(
            ".vesper-run/push/evil-merge.bundle",
            dir.join("stage-evil-merge.git").to_str().unwrap(),
            r,
            &evil_dest,
            true,
            true,
        ),
    );
    assert!(ok && out.contains(WORKFLOWS_MARKER), "{out}");
    let (out, ok) = run_sh(
        dir,
        &push_checkpoint_bundle_script(
            ".vesper-run/push/evil-merge.bundle",
            dir.join("stage-evil-branch.git").to_str().unwrap(),
            r,
            &format!("{LEGACY_CHECKPOINT_PREFIX}chat/evil-merge"),
            true,
        ),
    );
    assert!(!ok && out.contains(".github/workflows/"), "{out}");

    // 3. Direct branch workflow edit followed by a clean merge of origin/main IS caught.
    git(
        &work,
        &["checkout", "-q", "-b", "feat/wf-then-merge", &base_sha],
    );
    std::fs::write(work.join(".github/workflows/extra.yml"), "name: Extra\n").unwrap();
    git(&work, &["add", ".github/workflows/extra.yml"]);
    git(&work, &["commit", "-qm", "add extra workflow"]);
    git(&work, &["merge", "-q", "--no-edit", "origin/main"]);
    let (out, ok) = run_sh(
        dir,
        &bundle_script(
            w,
            "refs/heads/feat/wf-then-merge",
            ".vesper-run/push/wf-then-merge.bundle",
        ),
    );
    assert!(ok && out.contains(BUNDLE_MARKER), "{out}");
    let wfm_dest = format!("{}wf-then-merge", *STAGING_PREFIX);
    let (out, ok) = run_sh(
        dir,
        &push_bundle_script(
            ".vesper-run/push/wf-then-merge.bundle",
            dir.join("stage-wfm.git").to_str().unwrap(),
            r,
            &wfm_dest,
            true,
            true,
        ),
    );
    assert!(ok && out.contains(WORKFLOWS_MARKER), "{out}");
}

// Every push script refuses commits that add or modify a credential file at
// any depth (here behind a symlinked `.claude` and in a backup copy), even
// for a hidden checkpoint ref, and names the path without its content.
#[test]
fn push_bundle_scripts_refuse_login_files_in_pushed_commits() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let remote = dir.join("remote.git");
    git(dir, &["init", "-q", "--bare", remote.to_str().unwrap()]);
    let work = dir.join("work");
    git(
        dir,
        &[
            "clone",
            "-q",
            remote.to_str().unwrap(),
            work.to_str().unwrap(),
        ],
    );
    std::fs::write(work.join("README.md"), "hello\n").unwrap();
    git(&work, &["add", "-A"]);
    git(&work, &["commit", "-qm", "initial"]);
    git(&work, &["branch", "-M", "main"]);
    git(&work, &["push", "-q", "origin", "main"]);
    git(&remote, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    let r = remote.to_str().unwrap();
    let w = work.to_str().unwrap();

    for (branch, rel) in [
        ("feat/deep", "docs/.credentials.json"),
        ("feat/codex", ".codex/auth.json"),
        ("feat/backup", "x/.Codex/AUTH.json.bak"),
    ] {
        git(&work, &["checkout", "-q", "-b", branch, "main"]);
        std::fs::create_dir_all(work.join(rel).parent().unwrap()).unwrap();
        std::fs::write(work.join(rel), "{\"token\":\"live-secret\"}").unwrap();
        git(&work, &["add", "-f", "--", rel]);
        git(&work, &["commit", "-qm", "adds a login"]);
        // A later commit removing it doesn't help: the history carries it.
        git(&work, &["rm", "-q", "--cached", "--", rel]);
        git(&work, &["commit", "-qm", "cover"]);
        let bundle = format!(".vesper-run/push/{}.bundle", branch.replace('/', "-"));
        let (out, ok) = run_sh(
            dir,
            &bundle_script(w, &format!("refs/heads/{branch}"), &bundle),
        );
        assert!(ok && out.contains(BUNDLE_MARKER), "{out}");
        let dest = format!("{}{}", *STAGING_PREFIX, branch.replace('/', "-"));
        for script in [
            push_bundle_script(
                &bundle,
                dir.join("stage-a.git").to_str().unwrap(),
                r,
                &dest,
                true,
                true,
            ),
            push_checkpoint_bundle_script(
                &bundle,
                dir.join("stage-b.git").to_str().unwrap(),
                r,
                "refs/vesper/checkpoints/chat/x",
                true,
            ),
        ] {
            let (out, ok) = run_sh(dir, &script);
            assert!(!ok, "{out}");
            assert!(out.contains(rel), "{out}");
            assert!(out.contains("harness login file"), "{out}");
            assert!(!out.contains("live-secret"), "{out}");
        }
        assert!(git(&remote, &["for-each-ref", "refs/vesper"]).is_empty());
        assert!(git(&remote, &["for-each-ref", &dest]).is_empty());
    }

    // A tracked login file already on the remote doesn't block new work.
    git(&work, &["checkout", "-q", "-b", "feat/tracked", "main"]);
    std::fs::create_dir_all(work.join(".codex")).unwrap();
    std::fs::write(work.join(".codex/auth.json"), "placeholder\n").unwrap();
    git(&work, &["add", "-f", ".codex/auth.json"]);
    git(&work, &["commit", "-qm", "track placeholder"]);
    git(&work, &["push", "-q", "origin", "feat/tracked"]);
    std::fs::write(work.join("README.md"), "more\n").unwrap();
    git(&work, &["commit", "-qam", "more"]);
    let (out, ok) = run_sh(
        dir,
        &bundle_script(w, "refs/heads/feat/tracked", ".vesper-run/push/t.bundle"),
    );
    assert!(ok && out.contains(BUNDLE_MARKER), "{out}");
    let (out, ok) = run_sh(
        dir,
        &push_checkpoint_bundle_script(
            ".vesper-run/push/t.bundle",
            dir.join("stage-t.git").to_str().unwrap(),
            r,
            "refs/vesper/checkpoints/chat/t",
            true,
        ),
    );
    assert!(ok, "{out}");
}

#[test]
fn bundle_and_checkpoint_scripts_recover_from_stale_locks() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let remote = dir.join("remote.git");
    git(dir, &["init", "-q", "--bare", remote.to_str().unwrap()]);
    let work = dir.join("work");
    git(
        dir,
        &[
            "clone",
            "-q",
            remote.to_str().unwrap(),
            work.to_str().unwrap(),
        ],
    );
    std::fs::write(work.join("README.md"), "initial\n").unwrap();
    git(&work, &["add", "README.md"]);
    git(&work, &["commit", "-qm", "initial"]);
    git(&work, &["branch", "-M", "main"]);
    git(&work, &["push", "-q", "origin", "main"]);
    std::fs::write(work.join("README.md"), "uncommitted work\n").unwrap();
    std::fs::write(work.join(".git/vesper-checkpoint-index.lock"), "stale\n").unwrap();
    let bundle = ".vesper-run/push/checkpoint-test.bundle";
    std::fs::create_dir_all(dir.join(".vesper-run/push")).unwrap();
    std::fs::write(dir.join(format!("{bundle}.lock")), "stale\n").unwrap();
    let out = Command::new("sh")
        .arg("-c")
        .arg(super::super::checkpoint::chat_checkpoint_commit_script())
        .current_dir(&work)
        .env("GIT_AUTHOR_NAME", "T")
        .env("GIT_AUTHOR_EMAIL", "t@x")
        .env("GIT_COMMITTER_NAME", "T")
        .env("GIT_COMMITTER_EMAIL", "t@x")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let (out, ok) = run_sh(
        dir,
        &bundle_script(work.to_str().unwrap(), "refs/vesper/checkpoint", bundle),
    );
    assert!(ok, "{out}");
    assert!(dir.join(bundle).exists());
}

/// Every secret reads as [`TOKEN`].
struct Token;

impl SecretReader for Token {
    fn reveal<'a>(&'a self, _ws: Uuid, name: &'a str) -> BoxFuture<'a, Result<String, AppError>> {
        let v = if name == "git:pat" {
            Ok(TOKEN.to_string())
        } else {
            Err(AppError::NotFound)
        };
        Box::pin(async move { v })
    }
}

/// A coding chat's run, its workspace holding a checkout of a new origin
/// (rewritten from [`URL`]) at `alpha`, on branch `feat/x` with one commit.
async fn coding_chat(e: &Env) -> (RunCtx, PathBuf, PathBuf) {
    let input = ChatInput {
        title: "Push".into(),
        message: Some(ChatMessageInput::with_body("hello".into())),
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
    let bare = e.dir.path().join(format!("alpha-{id}.git"));
    git(
        e.dir.path(),
        &["init", "-q", "--bare", bare.to_str().unwrap()],
    );
    git(&bare, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    let checkout = ws.join("alpha");
    git(
        &ws,
        &[
            "clone",
            "-q",
            bare.to_str().unwrap(),
            checkout.to_str().unwrap(),
        ],
    );
    std::fs::write(checkout.join("README.md"), "hello\n").unwrap();
    git(&checkout, &["add", "-A"]);
    git(&checkout, &["commit", "-qm", "initial"]);
    git(&checkout, &["push", "-q", "origin", "HEAD:main"]);
    git(&checkout, &["fetch", "-q", "origin"]);
    git(&checkout, &["checkout", "-q", "-b", "feat/x"]);
    std::fs::write(checkout.join("new.txt"), format!("hi {TOKEN}\n")).unwrap();
    git(&checkout, &["add", "new.txt"]);
    git(&checkout, &["commit", "-qm", "Add new"]);
    qrepo::attach_chat_repository(&e.pool, chat.id, URL, "alpha")
        .await
        .unwrap();
    // GitHub is the local origin (both HTTPS and SSH), for this test's processes only.
    e.setenv("GIT_CONFIG_COUNT", "2");
    e.setenv(
        "GIT_CONFIG_KEY_0",
        &format!("url.{}.insteadOf", bare.display()),
    );
    e.setenv("GIT_CONFIG_VALUE_0", URL);
    e.setenv(
        "GIT_CONFIG_KEY_1",
        &format!("url.{}.insteadOf", bare.display()),
    );
    e.setenv("GIT_CONFIG_VALUE_1", "git@github.com:acme/alpha.git");
    (c, checkout, bare)
}

/// A request to push `branch` of `repo_url`, waiting for the turn's end.
async fn request(e: &Env, c: &RunCtx, repo_url: &str, branch: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO push_requests (workspace_id, user_id, chat_id, run_id, agent_id, repo_url, branch, title, state)
         SELECT $1, $2, c.id, $3, $4, $5, $6, 'Title', 'staging' FROM chat_sessions c WHERE c.current_run_id = $3 RETURNING id",
    )
    .bind(e.ws)
    .bind(e.me)
    .bind(c.run.id)
    .bind(c.run.agent_id)
    .bind(repo_url)
    .bind(branch)
    .fetch_one(&e.pool)
    .await
    .unwrap()
}

async fn push_request(e: &Env, id: Uuid) -> PushRequest {
    get_push_request(&e.pool, id, e.ws, e.me)
        .await
        .unwrap()
        .unwrap()
}

fn with(e: &mut Env, f: impl FnOnce(&mut Runner)) {
    f(Arc::get_mut(&mut e.runner).expect("sole runner handle"));
}

// Without a token nothing is staged; a repository the chat doesn't have
// isn't pushed.

// A branch is staged on a hidden ref of the remote, with the commits and
// redacted diff the card shows; it waits for the person.

// The remote's reason for refusing a push reaches the request; the token
// never does.

// A repository the person always allows ships at once, unless the PR gates
// hold it: a change to `.vesper/gates.yaml` always waits for the person.

#[tokio::test]
async fn stage_push_request_for_node_stages_and_settles_single_request() {
    let Some(mut e) = setup().await else { return };
    with(&mut e, |r| r.secrets = Some(Arc::new(Token)));
    let (c, checkout, _bare) = coding_chat(&e).await;
    let id = request(&e, &c, URL, "feat/x").await;
    // Simulate workers.rs claiming the row with staging_ref before sending PushStage.
    sqlx::query("UPDATE push_requests SET staging_ref = $2 WHERE id = $1")
        .bind(id)
        .bind(staging_branch(id))
        .execute(&e.pool)
        .await
        .unwrap();

    let outcome = e
        .runner
        .stage_push_request_for_node(&e.ctx.cancel, c.run.id, id, None, None)
        .await
        .expect("stage_push_request_for_node");
    assert!(outcome.already_settled);
    assert!(outcome.error.is_none(), "{:?}", outcome.error);
    assert_eq!(outcome.state, "pending");
    let head = git(&checkout, &["rev-parse", "HEAD"]);
    assert_eq!(outcome.head_sha.as_deref(), Some(head.as_str()));
    let r = push_request(&e, id).await;
    assert_eq!(r.state, "pending");
    assert_eq!(r.base_branch.as_deref(), Some("main"));
    assert_eq!(r.head_sha.as_deref(), Some(head.as_str()));
    e.finish().await;
}

/// Stages a request the person asked to push without the PR gates, through
/// the host node's control path (the host backend), under a persona whose
/// gates are on. `extra` is committed to the branch first. `None` when there
/// is no test database.
async fn stage_skipping_gates_on_host(
    extra: Option<(&str, &str)>,
) -> Option<(PushRequest, Report)> {
    use crate::personas::prgates_policy::{PRESET_STANDARD, preset_policy};
    use crate::prgates::skip::with_gates_skipped;

    let mut e = setup().await?;
    e.use_host_backend();
    with(&mut e, |r| r.secrets = Some(Arc::new(Token)));
    let (c, checkout, _bare) = coding_chat(&e).await;
    if let Some((path, body)) = extra {
        std::fs::write(checkout.join(path), body).unwrap();
        git(&checkout, &["add", path]);
        git(&checkout, &["commit", "-qm", "More"]);
    }
    let persona_id: Uuid = sqlx::query_scalar(
        "INSERT INTO personas (workspace_id, user_id, name, pr_gates)
         VALUES ($1, $2, 'Iris', $3) RETURNING id",
    )
    .bind(e.ws)
    .bind(e.me)
    .bind(serde_json::json!({"preset": PRESET_STANDARD}))
    .fetch_one(&e.pool)
    .await
    .unwrap();
    // What `request_push` writes when the person asked to skip the gates.
    let (run_policy, skipped) = with_gates_skipped(&preset_policy(PRESET_STANDARD));
    let mut initial = Report::new_pending(&run_policy, "Iris", URL, "feat/x");
    initial.mark_gates_skipped("just push it", &skipped);
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO push_requests (workspace_id, user_id, chat_id, run_id, agent_id, persona_id, repo_url, branch, title, state, gate_report)
         SELECT $1, $2, c.id, $3, $4, $5, $6, 'feat/x', 'Title', 'staging', $7 FROM chat_sessions c WHERE c.current_run_id = $3 RETURNING id",
    )
    .bind(e.ws)
    .bind(e.me)
    .bind(c.run.id)
    .bind(c.run.agent_id)
    .bind(persona_id)
    .bind(URL)
    .bind(serde_json::to_value(&initial).unwrap())
    .fetch_one(&e.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE push_requests SET staging_ref = $2 WHERE id = $1")
        .bind(id)
        .bind(staging_branch(id))
        .execute(&e.pool)
        .await
        .unwrap();

    let outcome = e
        .runner
        .stage_push_request_for_node(&e.ctx.cancel, c.run.id, id, None, None)
        .await
        .expect("stage_push_request_for_node");
    assert!(outcome.already_settled);
    let r = push_request(&e, id).await;
    let report: Report =
        serde_json::from_value(r.gate_report.clone().expect("gate report")).expect("a gate report");
    e.finish().await;
    Some((r, report))
}

// A chat run on the host stages through the control service like a microVM
// one: commits and files recorded, the base known, and the gates evaluated
// (the secrets scan still runs when the person skipped the rest) so the card
// can be approved.
#[tokio::test]
async fn host_backend_stages_with_gates_evaluated_when_the_person_skipped_them() {
    let Some((r, report)) = stage_skipping_gates_on_host(None).await else {
        return;
    };
    assert_eq!(r.state, "pending", "{:?}", r.error);
    assert!(
        r.commits.as_array().is_some_and(|a| !a.is_empty()),
        "{:?}",
        r.commits
    );
    assert!(
        r.files.as_array().is_some_and(|a| !a.is_empty()),
        "{:?}",
        r.files
    );
    assert_eq!(r.base_branch.as_deref(), Some("main"));
    assert!(r.base_sha.as_deref().is_some_and(|s| !s.is_empty()));
    assert!(report.gates_skipped);
    assert_eq!(report.status, "skipped", "{report:?}");
}

#[tokio::test]
async fn host_backend_staging_fails_the_gates_when_the_diff_holds_a_secret() {
    let key = concat!("AKIA", "ABCDEFGHIJKLMNOP");
    let Some((r, report)) = stage_skipping_gates_on_host(Some(("creds.txt", key))).await else {
        return;
    };
    assert_eq!(r.state, "pending", "{:?}", r.error);
    assert!(report.gates_skipped);
    assert_eq!(report.status, "failed", "{report:?}");
}

#[tokio::test]
async fn host_backend_prefers_ssh_for_bundle_push_and_falls_back_to_https() {
    let Some(mut e) = setup().await else {
        return;
    };
    e.use_host_backend();
    with(&mut e, |r| r.secrets = Some(Arc::new(Token)));
    let (c, checkout, bare) = coding_chat(&e).await;
    let id_ssh = request(&e, &c, URL, "feat/x").await;
    sqlx::query("UPDATE push_requests SET staging_ref = $2 WHERE id = $1")
        .bind(id_ssh)
        .bind(staging_branch(id_ssh))
        .execute(&e.pool)
        .await
        .unwrap();

    // 1. Only the SSH URL maps to the local bare repo; HTTPS is unmapped.
    //    Host backend must stage via SSH without touching HTTPS.
    e.setenv("GIT_CONFIG_COUNT", "1");
    e.setenv(
        "GIT_CONFIG_KEY_0",
        &format!("url.{}.insteadOf", bare.display()),
    );
    e.setenv("GIT_CONFIG_VALUE_0", "git@github.com:acme/alpha.git");
    let outcome = e
        .runner
        .stage_push_request_for_node(&e.ctx.cancel, c.run.id, id_ssh, None, None)
        .await
        .expect("stage over ssh");
    assert_eq!(outcome.state, "pending", "{:?}", outcome.error);
    let head = git(&checkout, &["rev-parse", "HEAD"]);
    assert_eq!(outcome.head_sha.as_deref(), Some(head.as_str()));

    // 2. SSH fails immediately (GIT_SSH_COMMAND=false), while HTTPS maps to the
    //    local bare repo: host backend falls back cleanly to HTTPS + GH_TOKEN.
    let id_fb = request(&e, &c, URL, "feat/x").await;
    sqlx::query("UPDATE push_requests SET staging_ref = $2 WHERE id = $1")
        .bind(id_fb)
        .bind(staging_branch(id_fb))
        .execute(&e.pool)
        .await
        .unwrap();
    e.setenv("GIT_SSH_COMMAND", "false");
    e.setenv("GIT_CONFIG_COUNT", "1");
    e.setenv(
        "GIT_CONFIG_KEY_0",
        &format!("url.{}.insteadOf", bare.display()),
    );
    e.setenv("GIT_CONFIG_VALUE_0", URL);
    let outcome_fb = e
        .runner
        .stage_push_request_for_node(&e.ctx.cancel, c.run.id, id_fb, None, None)
        .await
        .expect("fallback to https");
    assert_eq!(outcome_fb.state, "pending", "{:?}", outcome_fb.error);
    assert_eq!(outcome_fb.head_sha.as_deref(), Some(head.as_str()));
    e.finish().await;
}

#[test]
fn bundle_script_with_lfs_extracts_verified_manifest_and_rejects_missing_or_corrupt_objects() {
    use sha2::{Digest as _, Sha256};
    use std::process::Command;

    let tmp = tempfile::tempdir().expect("tempdir");
    let bare = tmp.path().join("origin.git");
    let ws = tmp.path().join("ws");
    let repo = ws.join("repo");
    std::fs::create_dir_all(&ws).unwrap();

    git(
        tmp.path(),
        &["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()],
    );
    git(&ws, &["clone", "-q", bare.to_str().unwrap(), "repo"]);
    git(&repo, &["config", "user.name", "Test"]);
    git(&repo, &["config", "user.email", "test@example.com"]);
    std::fs::write(repo.join("README.md"), "hello\n").unwrap();
    git(&repo, &["add", "README.md"]);
    git(&repo, &["commit", "-qm", "init"]);
    git(&repo, &["push", "-q", "origin", "main"]);

    git(&repo, &["checkout", "-q", "-b", "feat/lfs-asset"]);
    let payload = b"godot-binary-sprite-payload-9876543210";
    let oid = hex::encode(Sha256::digest(payload));
    let size = payload.len() as u64;
    let pointer =
        format!("version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize {size}\n");
    std::fs::create_dir_all(repo.join("assets")).unwrap();
    std::fs::write(repo.join("assets/hero.png"), &pointer).unwrap();
    git(&repo, &["add", "assets/hero.png"]);
    git(&repo, &["commit", "-qm", "Add hero sprite"]);

    let bundle_rel = ".vesper-run/push/test1.bundle";
    let manifest_rel = ".vesper-run/push/test1.lfs.json";
    let script = bundle_script_with_lfs(
        "repo",
        "refs/heads/feat/lfs-asset",
        bundle_rel,
        Some(manifest_rel),
    );

    // 1. Missing local .git/lfs/objects/... MUST fail with exit 8.
    let out_missing = Command::new("sh")
        .arg("-c")
        .arg(&script)
        .current_dir(&ws)
        .output()
        .expect("run sh");
    assert_eq!(out_missing.status.code(), Some(8));
    assert!(
        String::from_utf8_lossy(&out_missing.stderr).contains("missing local Git LFS object"),
        "stderr: {}",
        String::from_utf8_lossy(&out_missing.stderr)
    );

    // 2. Corrupt object bytes MUST fail SHA-256 verification with exit 8.
    let lfs_obj_path = repo
        .join(".git/lfs/objects")
        .join(&oid[0..2])
        .join(&oid[2..4])
        .join(&oid);
    std::fs::create_dir_all(lfs_obj_path.parent().unwrap()).unwrap();
    let mut corrupt = payload.to_vec();
    corrupt[0] ^= 0xff;
    std::fs::write(&lfs_obj_path, &corrupt).unwrap();
    let out_corrupt = Command::new("sh")
        .arg("-c")
        .arg(&script)
        .current_dir(&ws)
        .output()
        .expect("run sh");
    assert_eq!(out_corrupt.status.code(), Some(8));
    assert!(
        String::from_utf8_lossy(&out_corrupt.stderr).contains("SHA-256 verification"),
        "stderr: {}",
        String::from_utf8_lossy(&out_corrupt.stderr)
    );

    // 3. Valid object passes and emits verified manifest JSON.
    std::fs::write(&lfs_obj_path, payload).unwrap();
    let out_ok = Command::new("sh")
        .arg("-c")
        .arg(&script)
        .current_dir(&ws)
        .output()
        .expect("run sh");
    assert!(
        out_ok.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_ok.stderr)
    );
    assert!(String::from_utf8_lossy(&out_ok.stdout).contains(BUNDLE_MARKER));
    let manifest_raw = std::fs::read_to_string(ws.join(manifest_rel)).expect("manifest");
    let entries: Vec<vesper_core::lfs::GuestLfsObject> =
        serde_json::from_str(&manifest_raw).expect("valid json");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].oid, oid);
    assert_eq!(entries[0].size, size);
    assert_eq!(entries[0].path, "assets/hero.png");
}
