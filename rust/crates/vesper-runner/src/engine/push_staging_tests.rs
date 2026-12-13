//! Tests for push staging (the scripts against real git, the error
//! summaries), plus `stage_push_requests` at the database and workspace
//! boundary with local bare repositories standing in for github.com.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use vesper_harness::agentdef::{Mode, ResolvedScope, Source};

use super::*;
use crate::chatmodels::SecretReader;
use crate::engine::test_support::{Env, setup};
use crate::runs::chat::{ChatInput, ChatMessageInput};
use crate::store::code_review::get_push_request;
use crate::store::runs as qs;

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
    }
    assert_eq!(parse_repo("https://gitlab.com/acme/alpha"), None);
    assert_eq!(https_url("/tmp/x.git"), None);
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
    // GitHub is the local origin, for this test's processes only.
    e.setenv("GIT_CONFIG_COUNT", "1");
    e.setenv(
        "GIT_CONFIG_KEY_0",
        &format!("url.{}.insteadOf", bare.display()),
    );
    e.setenv("GIT_CONFIG_VALUE_0", URL);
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
#[tokio::test]
async fn requests_fail_without_a_token_or_repository() {
    let Some(mut e) = setup().await else { return };
    let (c, _, _) = coding_chat(&e).await;
    let id = request(&e, &c, URL, "feat/x").await;
    assert!(e.runner.stage_push_requests(&e.ctx, &c).await.is_empty());
    let r = push_request(&e, id).await;
    assert_eq!(r.state, "failed");
    assert!(r.error.unwrap().starts_with("No GitHub token"));

    with(&mut e, |r| r.secrets = Some(Arc::new(Token)));
    let id = request(&e, &c, "https://github.com/acme/other.git", "feat/x").await;
    assert!(e.runner.stage_push_requests(&e.ctx, &c).await.is_empty());
    assert_eq!(
        push_request(&e, id).await.error.as_deref(),
        Some("Vesper only pushes github.com repositories attached to this chat.")
    );
    let id = request(&e, &c, URL, "feat/nothing").await;
    assert!(e.runner.stage_push_requests(&e.ctx, &c).await.is_empty());
    let err = push_request(&e, id).await.error.unwrap();
    assert!(
        err.starts_with("Couldn't stage feat/nothing: no refs/heads/feat/nothing"),
        "{err}"
    );
    e.finish().await;
}

// A branch is staged on a hidden ref of the remote, with the commits and
// redacted diff the card shows; it waits for the person.
#[tokio::test]
async fn stages_a_branch_for_approval() {
    let Some(mut e) = setup().await else { return };
    with(&mut e, |r| r.secrets = Some(Arc::new(Token)));
    let (c, checkout, bare) = coding_chat(&e).await;
    let id = request(&e, &c, URL, "feat/x").await;
    let pending = e.runner.stage_push_requests(&e.ctx, &c).await;
    assert_eq!(pending.len(), 1);
    let r = push_request(&e, id).await;
    assert_eq!(r.state, "pending", "{:?}", r.error);
    assert_eq!(r.base_branch.as_deref(), Some("main"));
    let head = git(&checkout, &["rev-parse", "HEAD"]);
    assert_eq!(r.head_sha.as_deref(), Some(head.as_str()));
    assert_eq!(
        r.base_sha.as_deref(),
        Some(git(&checkout, &["rev-parse", "main"]).as_str())
    );
    assert_eq!(r.staging_ref.as_deref(), Some(staging_branch(id).as_str()));
    assert_eq!(r.commits[0]["subject"], "Add new");
    let files = r.files.to_string();
    assert!(
        files.contains("new.txt") && files.contains("[redacted]") && !files.contains(TOKEN),
        "{files}"
    );
    assert!(r.gate_report.is_none());
    assert_eq!(git(&bare, &["rev-parse", &staging_branch(id)]), head);
    assert!(
        git(&bare, &["for-each-ref", "refs/heads/feat/x"]).is_empty(),
        "nothing is pushed as a branch"
    );
    let ws = checkout.parent().unwrap();
    assert!(!ws.join(stage_dir(&id.to_string())).exists());
    assert!(!ws.join(bundle_path(&id.to_string())).exists());
    let staged = qs::list_run_events(&e.pool, c.run.id, 0)
        .await
        .unwrap()
        .into_iter()
        .any(|ev| ev.payload["state"] == "push_staged" && ev.payload["branch"] == "feat/x");
    assert!(staged);

    // The default branch is refused.
    git(&checkout, &["checkout", "-q", "main"]);
    std::fs::write(checkout.join("main.txt"), "m\n").unwrap();
    git(&checkout, &["add", "main.txt"]);
    git(&checkout, &["commit", "-qm", "on main"]);
    let id = request(&e, &c, URL, "main").await;
    e.runner.stage_push_requests(&e.ctx, &c).await;
    assert_eq!(
        push_request(&e, id).await.error.as_deref(),
        Some("main is the default branch; push a work branch instead.")
    );
    e.finish().await;
}

// The remote's reason for refusing a push reaches the request; the token
// never does.
#[tokio::test]
async fn stage_failure_preserves_the_remote_reason() {
    let Some(mut e) = setup().await else { return };
    with(&mut e, |r| r.secrets = Some(Arc::new(Token)));
    let (c, _, bare) = coding_chat(&e).await;
    let hook = bare.join("hooks/pre-receive");
    std::fs::write(
        &hook,
        "#!/bin/sh\necho 'refusing workflow update without workflow scope' >&2\nexit 1\n",
    )
    .unwrap();
    Command::new("chmod")
        .arg("755")
        .arg(&hook)
        .status()
        .unwrap();
    let id = request(&e, &c, URL, "feat/x").await;
    assert!(e.runner.stage_push_requests(&e.ctx, &c).await.is_empty());
    let r = push_request(&e, id).await;
    assert_eq!(r.state, "failed");
    let err = r.error.unwrap();
    assert!(
        err.contains("refusing workflow update without workflow scope"),
        "{err}"
    );
    assert!(!err.contains(TOKEN), "{err}");
    e.finish().await;
}

/// Records what it was asked and ships by marking the request pushed.
#[derive(Default)]
struct FakeGitHub {
    pool: Mutex<Option<sqlx::PgPool>>,
    shipped: Mutex<Vec<Uuid>>,
    cleaned: Mutex<Vec<Uuid>>,
}

impl PushGitHub for FakeGitHub {
    fn open_pull_request<'a>(
        &'a self,
        _ctx: &'a Ctx,
        _token: &'a str,
        _owner: &'a str,
        _name: &'a str,
        _branch: &'a str,
    ) -> BoxFuture<'a, Result<Option<GitHubPullRequest>, AppError>> {
        Box::pin(async { Ok(None) })
    }

    fn get_pull_request<'a>(
        &'a self,
        _ctx: &'a Ctx,
        _token: &'a str,
        _owner: &'a str,
        _name: &'a str,
        _number: i64,
    ) -> BoxFuture<'a, Result<GitHubPullRequest, AppError>> {
        Box::pin(async { Err(AppError::NotFound) })
    }

    fn commit_contained_in_pr<'a>(
        &'a self,
        _ctx: &'a Ctx,
        _token: &'a str,
        _owner: &'a str,
        _name: &'a str,
        _pr_head_sha: &'a str,
        _commit_sha: &'a str,
        _tree_sha: &'a str,
    ) -> BoxFuture<'a, Result<bool, AppError>> {
        Box::pin(async { Ok(false) })
    }

    fn ship_and_finish<'a>(
        &'a self,
        _ctx: &'a Ctx,
        token: &'a str,
        claimed: &'a PushRequest,
    ) -> BoxFuture<'a, (Result<PushRequest, AppError>, bool)> {
        assert_eq!(token, TOKEN);
        assert_eq!(claimed.state, "pushing");
        self.shipped.lock().unwrap().push(claimed.id);
        let pool = self.pool.lock().unwrap().clone().unwrap();
        Box::pin(async move {
            let p = FinishPushRequestParams {
                id: claimed.id,
                state: "pushed",
                pr_url: Some("https://github.com/acme/alpha/pull/1"),
                pr_number: Some(1),
                ..Default::default()
            };
            let done = finish_push_request(&pool, &p).await.unwrap().unwrap();
            (Ok(done), true)
        })
    }

    fn cleanup_chat_checkpoints<'a>(
        &'a self,
        _ctx: &'a Ctx,
        _token: &'a str,
        done: &'a PushRequest,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        self.cleaned.lock().unwrap().push(done.id);
        Box::pin(async { Ok(()) })
    }

    fn cleanup_chat_checkpoints_at_pr<'a>(
        &'a self,
        _ctx: &'a Ctx,
        _token: &'a str,
        _chat_id: Uuid,
        _repo_url: &'a str,
        _pr_url: &'a str,
        _pr_branch: &'a str,
        _pr_head_sha: &'a str,
        _run_id: Option<Uuid>,
        _skip_checked: bool,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async { Ok(()) })
    }
}

// A repository the person always allows ships at once, unless the PR gates
// hold it: a change to `.vesper/gates.yaml` always waits for the person.
#[tokio::test]
async fn auto_ships_unless_gates_block() {
    let Some(mut e) = setup().await else { return };
    let gh = Arc::new(FakeGitHub::default());
    *gh.pool.lock().unwrap() = Some(e.pool.clone());
    with(&mut e, |r| {
        r.secrets = Some(Arc::new(Token));
        r.push_github = Some(gh.clone());
    });
    let (c, checkout, _) = coding_chat(&e).await;
    std::fs::create_dir_all(checkout.join(".vesper")).unwrap();
    std::fs::write(checkout.join(".vesper/gates.yaml"), "gates: []\n").unwrap();
    git(&checkout, &["add", ".vesper/gates.yaml"]);
    git(&checkout, &["commit", "-qm", "Change gates"]);
    sqlx::query(
        "INSERT INTO repository_push_policies (workspace_id, user_id, repo_url, auto_push) VALUES ($1, $2, $3, true)",
    )
    .bind(e.ws)
    .bind(e.me)
    .bind(URL)
    .execute(&e.pool)
    .await
    .unwrap();

    let id = request(&e, &c, URL, "feat/x").await;
    let pending = e.runner.stage_push_requests(&e.ctx, &c).await;
    assert_eq!(pending.len(), 1, "a gates.yaml change holds the request");
    let r = push_request(&e, id).await;
    assert_eq!(r.state, "pending");
    let report = r.gate_report.expect("a gate report");
    assert_eq!(report["config_modified"], json!(true), "{report}");
    assert!(gh.shipped.lock().unwrap().is_empty());

    git(&checkout, &["checkout", "-q", "-b", "feat/y", "main"]);
    std::fs::write(checkout.join("README.md"), "better\n").unwrap();
    git(&checkout, &["commit", "-qam", "Better readme"]);
    let id = request(&e, &c, URL, "feat/y").await;
    assert!(e.runner.stage_push_requests(&e.ctx, &c).await.is_empty());
    let r = push_request(&e, id).await;
    assert_eq!(r.state, "pushed");
    assert!(r.auto);
    assert_eq!(*gh.shipped.lock().unwrap(), vec![id]);
    assert_eq!(*gh.cleaned.lock().unwrap(), vec![id]);
    e.finish().await;
}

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
