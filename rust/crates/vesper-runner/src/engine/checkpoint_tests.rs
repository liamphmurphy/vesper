//! Tests for the checkpoint timeouts, plus the
//! checkpoint script against real git and the chat checkpoint at the
//! database boundary.

use std::path::Path;
use std::process::Command;
use std::sync::Mutex;

use futures_util::future::BoxFuture;
use std::time::Instant;

use super::*;
use crate::engine::test_support::{Env, setup};
use crate::runs::chat::{ChatInput, ChatMessageInput};
use crate::store::models::RunEvent;
use crate::store::runs as qs;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@x",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn sh(dir: &Path, script: &str) -> String {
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
    String::from_utf8_lossy(&out.stdout).into_owned()
}

// Uncommitted work goes to the hidden ref as a commit on HEAD, leaving the
// checkout as it was; a checkout whose HEAD is on the remote has nothing to
// save.
#[test]
fn checkpoint_script_pushes_uncommitted_work() {
    let root = tempfile::tempdir().unwrap();
    let origin = root.path().join("origin.git");
    let ws = root.path().join("ws");
    git(
        root.path(),
        &["init", "-q", "--bare", origin.to_str().unwrap()],
    );
    git(
        root.path(),
        &[
            "clone",
            "-q",
            origin.to_str().unwrap(),
            ws.to_str().unwrap(),
        ],
    );
    std::fs::write(ws.join("a.txt"), "one\n").unwrap();
    git(&ws, &["add", "a.txt"]);
    git(&ws, &["commit", "-q", "-m", "one"]);
    git(&ws, &["push", "-q", "origin", "HEAD:main"]);
    git(&ws, &["fetch", "-q"]);
    let r#ref = checkpoint_ref("Chat/abc", Uuid::nil());
    assert_eq!(
        r#ref,
        "refs/vesper/checkpoints/chat/abc/00000000-0000-0000-0000-000000000000"
    );

    assert_eq!(
        sh(&ws, &checkpoint_script(&r#ref)).trim().lines().count(),
        4
    );
    assert!(git(&origin, &["for-each-ref", &r#ref]).is_empty());

    std::fs::write(ws.join("a.txt"), "two\n").unwrap();
    let out = sh(&ws, &checkpoint_script(&r#ref));
    assert!(out.contains(CHECKPOINT_PUSHED), "{out}");
    let meta = parse_checkpoint_meta(&out);
    assert!(
        meta.has_uncommitted && meta.source_branch == "main",
        "{meta:?}"
    );
    assert_eq!(git(&origin, &["rev-parse", &r#ref]), meta.commit_sha);
    assert_eq!(
        git(&origin, &["show", &format!("{}:a.txt", meta.commit_sha)]),
        "two"
    );
    assert_eq!(git(&ws, &["status", "--porcelain"]), "M a.txt");

    let out = sh(&ws, &chat_checkpoint_commit_script());
    assert_eq!(
        git(&ws, &["rev-parse", CHAT_CHECKPOINT_REF]),
        parse_checkpoint_meta(&out).commit_sha
    );
}

#[test]
fn checkpoint_script_preserves_racy_git_index_mtime() {
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    let root = tempfile::tempdir().unwrap();
    let origin = root.path().join("origin.git");
    let ws = root.path().join("ws");
    git(
        root.path(),
        &["init", "-q", "--bare", origin.to_str().unwrap()],
    );
    git(
        root.path(),
        &[
            "clone",
            "-q",
            origin.to_str().unwrap(),
            ws.to_str().unwrap(),
        ],
    );

    // Align to the start of a wall-clock second so `git add` and the subsequent
    // same-length overwrite ("one\n" -> "two\n") share the exact integer second,
    // then cross into the next second before `checkpoint_script` copies `.git/index`.
    let subsec = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .subsec_nanos();
    std::thread::sleep(Duration::from_nanos(1_020_000_000 - u64::from(subsec)));

    std::fs::write(ws.join("a.txt"), "one\n").unwrap();
    git(&ws, &["add", "a.txt"]);
    git(&ws, &["commit", "-q", "-m", "one"]);
    git(&ws, &["push", "-q", "origin", "HEAD:main"]);
    std::fs::write(ws.join("a.txt"), "two\n").unwrap();

    let subsec_after = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .subsec_nanos();
    std::thread::sleep(Duration::from_nanos(
        1_020_000_000 - u64::from(subsec_after),
    ));

    let r#ref = checkpoint_ref("Chat/racy", Uuid::nil());
    let out = sh(&ws, &checkpoint_script(&r#ref));
    assert!(out.contains(CHECKPOINT_PUSHED), "{out}");
    assert!(parse_checkpoint_meta(&out).has_uncommitted, "{out}");
}

#[test]
fn markers_take_the_last_value() {
    let out =
        "vesper-checkpoint-sha a\n  vesper-checkpoint-sha b \nvesper-checkpoint-uncommitted 0\n";
    assert_eq!(
        parse_checkpoint_meta(out),
        CheckpointMeta {
            commit_sha: "b".into(),
            ..Default::default()
        }
    );
}

// A hung housekeeping script is killed at its timeout instead of holding
// the sweep or a run's start; output is redacted and a failure says how.
#[tokio::test]
async fn run_script_times_out_and_redacts() {
    let Some(e) = setup().await else { return };
    let id = Uuid::new_v4();
    let start = Instant::now();
    let err = e
        .runner
        .run_script_with_timeout(
            &e.ctx,
            id,
            "hang",
            "sleep 30",
            &HashMap::new(),
            Duration::from_millis(200),
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("hang timed out after 200ms"),
        "{err}"
    );
    assert!(start.elapsed() < Duration::from_secs(10));

    let env = HashMap::from([("TOKEN".to_string(), "s3cret-value".to_string())]);
    let out = e
        .runner
        .run_script(&e.ctx, id, "echo", "echo \"$TOKEN\"", &env)
        .await
        .unwrap();
    assert!(!out.contains("s3cret-value"), "{out}");
    let err = e
        .runner
        .run_script(&e.ctx, id, "fail", "echo nope; exit 3", &HashMap::new())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("exit 3: nope"), "{err}");
    e.finish().await;
}

/// A chat whose run has ended, with its workspace.
async fn ended_chat(e: &Env) -> (Uuid, Run) {
    let input = ChatInput {
        title: "Saved".into(),
        message: Some(ChatMessageInput {
            body: "hello".into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let chat = e.runs.start_chat(e.ws, e.me, input).await.unwrap();
    let run_id = chat.current_run_id.unwrap();
    e.runner
        .backend
        .ensure_workspace(&e.ctx.cancel, &run_id.to_string())
        .await
        .unwrap();
    let run = qr::lock_run_no_wait(&e.pool, run_id)
        .await
        .unwrap()
        .unwrap();
    (chat.id, run)
}

async fn run_row(e: &Env, id: Uuid) -> Run {
    qr::lock_run_no_wait(&e.pool, id).await.unwrap().unwrap()
}

async fn states(e: &Env, id: Uuid, state: &str) -> Vec<RunEvent> {
    qs::list_run_events(&e.pool, id, 0)
        .await
        .unwrap()
        .into_iter()
        .filter(|ev| ev.payload["state"] == state)
        .collect()
}

// A conversation's workspace holds nothing to save: it is checkpointed with
// no branch. One that left files keeps them, and stops being tracked.
#[tokio::test]
async fn chat_workspaces_are_checkpointed_or_kept() {
    let Some(e) = setup().await else { return };
    let (_, run) = ended_chat(&e).await;
    e.runner.checkpoint(&e.ctx, run.id).await.unwrap();
    let row = run_row(&e, run.id).await;
    assert!(row.checkpoint_at.is_some() && row.checkpoint_branch.is_none());
    // Done once: a later sweep leaves it alone.
    e.runner.checkpoint(&e.ctx, run.id).await.unwrap();

    let (_, run) = ended_chat(&e).await;
    let dir = e.runner.backend.workspace_dir(&run.id.to_string());
    std::fs::write(Path::new(&dir).join("notes.txt"), "keep me").unwrap();
    let err = e.runner.checkpoint(&e.ctx, run.id).await.unwrap_err();
    assert!(
        err.to_string().contains("kept the workspace: 1 file(s)"),
        "{err}"
    );
    let kept = states(&e, run.id, "workspace_kept").await;
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].payload["files"], serde_json::json!(["notes.txt"]));
    let row = run_row(&e, run.id).await;
    assert!(row.checkpoint_at.is_none() && row.workspace_volume.is_none());
    e.finish().await;
}

/// Gives a run's frozen spec repo:write.
async fn grant_repo_write(e: &Env, run: &Run) -> Run {
    let mut spec = run.resolved_spec.clone();
    let scopes = spec["scopes"].as_array_mut().expect("the spec's scopes");
    let mut grant = scopes[0].clone();
    grant["scope"] = "repo:write".into();
    grant["mode"] = "allowed".into();
    scopes.push(grant);
    sqlx::query("UPDATE runs SET resolved_spec = $2 WHERE id = $1")
        .bind(run.id)
        .bind(&spec)
        .execute(&e.pool)
        .await
        .unwrap();
    let run = run_row(e, run.id).await;
    assert!(allowed_scope(&runs::spec(&run).unwrap(), "repo:write"));
    run
}

/// Every secret reads as a token.
struct Token;

impl crate::chatmodels::SecretReader for Token {
    fn reveal<'a>(&'a self, _ws: Uuid, name: &'a str) -> BoxFuture<'a, Result<String, AppError>> {
        let v = if name == "git:pat" {
            Ok("ghp_checkpointtoken".to_string())
        } else {
            Err(AppError::NotFound)
        };
        Box::pin(async move { v })
    }
}

/// Answers every pull request as open, recording the cleanups asked for.
#[derive(Default)]
struct FakeGitHub {
    cleaned: Mutex<Vec<(Uuid, String, String)>>,
}

impl super::super::push_staging::PushGitHub for FakeGitHub {
    fn open_pull_request<'a>(
        &'a self,
        _ctx: &'a Ctx,
        _token: &'a str,
        _owner: &'a str,
        _name: &'a str,
        _branch: &'a str,
    ) -> BoxFuture<'a, Result<Option<super::super::push_staging::GitHubPullRequest>, AppError>>
    {
        Box::pin(async { Ok(None) })
    }

    fn get_pull_request<'a>(
        &'a self,
        _ctx: &'a Ctx,
        _token: &'a str,
        _owner: &'a str,
        _name: &'a str,
        _number: i64,
    ) -> BoxFuture<'a, Result<super::super::push_staging::GitHubPullRequest, AppError>> {
        Box::pin(async {
            Ok(super::super::push_staging::GitHubPullRequest {
                state: "open".into(),
                head_ref: "feat/x".into(),
                head_sha: "c".repeat(40),
                ..Default::default()
            })
        })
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
        _token: &'a str,
        _claimed: &'a crate::store::models::PushRequest,
    ) -> BoxFuture<'a, (Result<crate::store::models::PushRequest, AppError>, bool)> {
        unreachable!("checkpoints ship nothing")
    }

    fn cleanup_chat_checkpoints<'a>(
        &'a self,
        _ctx: &'a Ctx,
        _token: &'a str,
        _done: &'a crate::store::models::PushRequest,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        unreachable!("checkpoints ship nothing")
    }

    fn cleanup_chat_checkpoints_at_pr<'a>(
        &'a self,
        _ctx: &'a Ctx,
        token: &'a str,
        chat_id: Uuid,
        repo_url: &'a str,
        pr_url: &'a str,
        _pr_branch: &'a str,
        _pr_head_sha: &'a str,
        _run_id: Option<Uuid>,
        skip_checked: bool,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        assert!(skip_checked);
        assert_eq!(token, "ghp_checkpointtoken");
        self.cleaned
            .lock()
            .unwrap()
            .push((chat_id, repo_url.to_string(), pr_url.to_string()));
        Box::pin(async { Ok(()) })
    }
}

/// A checkout at `app` in the run's workspace of a new local origin, with
/// its first commit on the origin.
fn app_checkout(e: &Env, run: &Run) -> (std::path::PathBuf, std::path::PathBuf) {
    let origin = e.dir.path().join(format!("origin-{}.git", run.id));
    git(
        e.dir.path(),
        &["init", "-q", "--bare", origin.to_str().unwrap()],
    );
    let ws = std::path::PathBuf::from(e.runner.backend.workspace_dir(&run.id.to_string()));
    let app = ws.join(".vesper-run/repos/app");
    std::fs::create_dir_all(app.parent().unwrap()).unwrap();
    git(
        &ws,
        &[
            "clone",
            "-q",
            origin.to_str().unwrap(),
            app.to_str().unwrap(),
        ],
    );
    // Chat setup gives every checkout its own identity; the checkpoint's
    // commit relies on it rather than on the machine's git config.
    git(&app, &["config", "user.name", "T"]);
    git(&app, &["config", "user.email", "t@x"]);
    std::fs::write(app.join("a.txt"), "one\n").unwrap();
    git(&app, &["add", "a.txt"]);
    git(&app, &["commit", "-q", "-m", "one"]);
    git(&app, &["push", "-q", "origin", "HEAD:main"]);
    git(&app, &["fetch", "-q"]);
    (origin, app)
}

// A coding chat's checkout is bundled without a credential and pushed from a
// clean repository to its checkpoint ref. The push is recorded on the run,
// the checkpoint and the repository, and a later setup that recovers it
// marks it so. A repository with no checkout has nothing to save.
#[tokio::test]
async fn coding_chat_checkpoints_are_pushed() {
    let Some(mut e) = setup().await else { return };
    Arc::get_mut(&mut e.runner)
        .expect("sole runner handle")
        .secrets = Some(Arc::new(Token));
    let (chat_id, run) = ended_chat(&e).await;
    let run = grant_repo_write(&e, &run).await;
    let (origin, app) = app_checkout(&e, &run);
    let url = origin.to_str().unwrap();
    qrepo::attach_chat_repository(&e.pool, chat_id, url, ".vesper-run/repos/app")
        .await
        .unwrap();
    qrepo::attach_chat_repository(
        &e.pool,
        chat_id,
        "https://github.com/acme/none",
        ".vesper-run/repos/none",
    )
    .await
    .unwrap();
    std::fs::write(app.join("a.txt"), "two\n").unwrap();

    e.runner.checkpoint(&e.ctx, run.id).await.unwrap();
    let digest = hex::encode(Sha256::digest(url.as_bytes()));
    let branch = format!("refs/vesper/checkpoints/chat/{}/{}", &digest[..16], run.id);
    let sha = git(&origin, &["rev-parse", &branch]);
    assert_eq!(git(&origin, &["show", &format!("{sha}:a.txt")]), "two");
    assert_eq!(
        git(&app, &["status", "--porcelain"]),
        "M a.txt",
        "the checkout is left as it was"
    );
    let ws = app.parent().unwrap().parent().unwrap().parent().unwrap();
    assert!(
        !ws.join(format!(".vesper-run/push/checkpoint-{}.bundle", run.id))
            .exists()
    );
    assert!(
        !ws.join(format!(".vesper-run/push/checkpoint-{}.git", run.id))
            .exists()
    );
    let row = run_row(&e, run.id).await;
    assert_eq!(row.checkpoint_branch.as_deref(), Some(branch.as_str()));
    assert!(row.checkpoint_error.is_none());
    let repos = qrepo::chat_repositories(&e.pool, chat_id).await.unwrap();
    let repo = repos.iter().find(|r| r.repo_url == url).unwrap();
    assert_eq!(repo.checkpoint_branch.as_deref(), Some(branch.as_str()));
    let none = repos
        .iter()
        .find(|r| r.directory == ".vesper-run/repos/none")
        .unwrap();
    assert!(none.checkpoint_branch.is_none());
    let (commit, uncommitted): (Option<String>, bool) = sqlx::query_as(
        "SELECT commit_sha, has_uncommitted FROM run_checkpoints WHERE repo_url = $1 AND branch = $2",
    )
    .bind(url)
    .bind(&branch)
    .fetch_one(&e.pool)
    .await
    .unwrap();
    assert_eq!((commit, uncommitted), (Some(sha), true));
    assert_eq!(states(&e, run.id, "checkpoint_pushed").await.len(), 1);

    // The next run's setup recovers it. The chat's current run is this one.
    let output = format!("x\n  {CHECKPOINT_RECOVERED} {branch}\n{CHECKPOINT_RECOVERED} other\n");
    e.runner
        .record_recovered_chat_checkpoints(&e.ctx, run.id, &output)
        .await;
    let recovered: Option<Uuid> = sqlx::query_scalar(
        "SELECT recovered_by_run_id FROM run_checkpoints WHERE repo_url = $1 AND branch = $2",
    )
    .bind(url)
    .bind(&branch)
    .fetch_one(&e.pool)
    .await
    .unwrap();
    assert_eq!(recovered, Some(run.id));
    let events = states(&e, run.id, "checkpoint_recovered").await;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].payload["repo"], url);
    e.finish().await;
}

// Work already on the remote needs no checkpoint; with a token, the chat's
// open checkpoints its pull requests contain are dropped.
#[tokio::test]
async fn saved_work_drops_checkpoints_pull_requests_contain() {
    let Some(mut e) = setup().await else { return };
    let gh = Arc::new(FakeGitHub::default());
    {
        let r = Arc::get_mut(&mut e.runner).expect("sole runner handle");
        r.secrets = Some(Arc::new(Token));
        r.push_github = Some(gh.clone());
    }
    let (chat_id, run) = ended_chat(&e).await;
    let run = grant_repo_write(&e, &run).await;
    let (origin, _) = app_checkout(&e, &run);
    let url = origin.to_str().unwrap();
    qrepo::attach_chat_repository(&e.pool, chat_id, url, ".vesper-run/repos/app")
        .await
        .unwrap();
    let p = RecordRunCheckpointParams {
        workspace_id: run.workspace_id,
        run_id: Some(run.id),
        chat_id: Some(chat_id),
        repo_url: url,
        branch: "refs/vesper/checkpoints/chat/old",
        source_branch: "main",
        ..Default::default()
    };
    record_run_checkpoint(&e.pool, &p).await.unwrap();
    let pr = "https://github.com/acme/app/pull/7";
    sqlx::query(
        "INSERT INTO push_requests (workspace_id, user_id, chat_id, agent_id, repo_url, branch, title, state, pr_url)
         VALUES ($1, $2, $3, $4, $5, 'feat/x', 'T', 'pushed', $6)",
    )
    .bind(e.ws)
    .bind(e.me)
    .bind(chat_id)
    .bind(run.agent_id)
    .bind(url)
    .bind(pr)
    .execute(&e.pool)
    .await
    .unwrap();

    e.runner.checkpoint(&e.ctx, run.id).await.unwrap();
    let row = run_row(&e, run.id).await;
    assert!(row.checkpoint_at.is_some() && row.checkpoint_branch.is_none());
    assert!(git(&origin, &["for-each-ref", "refs/vesper/"]).is_empty());
    assert_eq!(
        *gh.cleaned.lock().unwrap(),
        vec![(chat_id, url.to_string(), pr.to_string())]
    );
    e.finish().await;
}

#[test]
fn checkpoint_too_large_reason_names_the_largest_files() {
    let msg = checkpoint_too_large_reason(
        256 << 20,
        "314572800 build/app.dmg\n1048576 docs/big file.pdf\nnot a line\n",
    );
    assert!(msg.starts_with(CHECKPOINT_TOO_LARGE), "{msg}");
    assert!(msg.contains("over 256 MiB"), "{msg}");
    assert!(
        msg.contains("Largest: build/app.dmg (300.0 MiB), docs/big file.pdf (1.0 MiB)"),
        "{msg}"
    );
    let bare = checkpoint_too_large_reason(256 << 20, "");
    assert!(!bare.contains("Largest"), "{bare}");
}

// The script lists only files in commits not yet on origin, biggest first.
#[test]
fn largest_unsaved_files_script_lists_unpushed_blobs() {
    let tmp = tempfile::tempdir().unwrap();
    let origin = tmp.path().join("origin.git");
    let work = tmp.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    git(
        tmp.path(),
        &["init", "-q", "--bare", origin.to_str().unwrap()],
    );
    git(&work, &["init", "-q"]);
    std::fs::write(work.join("pushed.bin"), vec![b'p'; 50_000]).unwrap();
    git(&work, &["add", "."]);
    git(&work, &["commit", "-qm", "base"]);
    git(
        &work,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    git(&work, &["push", "-q", "origin", "HEAD:main"]);
    git(&work, &["fetch", "-q", "origin"]);
    std::fs::write(work.join("small.txt"), "hi").unwrap();
    std::fs::create_dir_all(work.join("out dir")).unwrap();
    std::fs::write(work.join("out dir/huge.bin"), vec![b'h'; 20_000]).unwrap();
    git(&work, &["add", "."]);
    git(&work, &["commit", "-qm", "work"]);
    git(&work, &["update-ref", CHAT_CHECKPOINT_REF, "HEAD"]);

    let out = sh(tmp.path(), &largest_unsaved_files_script("work"));
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines, ["20000 out dir/huge.bin", "2 small.txt"], "{out}");
}

#[tokio::test]
async fn checkpoint_live_chat_turn_pushes_checkpoint_and_records_work_branches() {
    let Some(e) = setup().await else { return };
    let (chat_id, run) = ended_chat(&e).await;
    let run = grant_repo_write(&e, &run).await;
    let (origin, checkout) = app_checkout(&e, &run);
    let url = origin.to_str().unwrap();
    qrepo::attach_chat_repository(&e.pool, chat_id, url, ".vesper-run/repos/app")
        .await
        .unwrap();
    // Make an uncommitted change on a work branch (and also a pushed work branch).
    git(
        &checkout,
        &["checkout", "-q", "-b", "refactor/three-plane-cleanup"],
    );
    std::fs::write(checkout.join("cleanup.txt"), "wip\n").unwrap();

    let cp = e
        .runner
        .checkpoint_live_chat_turn(&e.ctx.cancel, run.id)
        .await;
    assert!(cp.checkpoint_error.is_none(), "{cp:?}");
    let branch = cp
        .checkpoint_branch
        .expect("live turn must push checkpoint branch");
    assert!(cp.commit_sha.is_some());
    let row = run_row(&e, run.id).await;
    assert_eq!(row.checkpoint_branch.as_deref(), Some(branch.as_str()));
    let repos = qrepo::chat_repositories(&e.pool, chat_id).await.unwrap();
    let repo = repos.iter().find(|r| r.repo_url == url).unwrap();
    assert_eq!(repo.checkpoint_branch.as_deref(), Some(branch.as_str()));
    e.finish().await;
}

fn login_file_workspace(root: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let origin = root.join("origin.git");
    let ws = root.join("ws");
    git(root, &["init", "-q", "--bare", origin.to_str().unwrap()]);
    git(
        root,
        &[
            "clone",
            "-q",
            origin.to_str().unwrap(),
            ws.to_str().unwrap(),
        ],
    );
    std::fs::write(ws.join("a.txt"), "one\n").unwrap();
    git(&ws, &["add", "a.txt"]);
    git(&ws, &["commit", "-q", "-m", "one"]);
    git(&ws, &["push", "-q", "origin", "HEAD:main"]);
    git(&ws, &["fetch", "-q"]);
    for rel in [".claude/.credentials.json", ".codex/auth.json"] {
        std::fs::create_dir_all(ws.join(rel).parent().unwrap()).unwrap();
        std::fs::write(ws.join(rel), "{\"token\":\"secret\"}").unwrap();
    }
    (origin, ws)
}

// A turn's login files sit in the checkout; the checkpoint saves the real
// change and never them.
#[test]
fn checkpoint_script_never_saves_login_files() {
    let root = tempfile::tempdir().unwrap();
    let (origin, ws) = login_file_workspace(root.path());
    std::fs::write(ws.join("a.txt"), "two\n").unwrap();
    let r#ref = checkpoint_ref("Chat/abc", Uuid::nil());

    let out = sh(&ws, &checkpoint_script(&r#ref));
    assert!(out.contains(CHECKPOINT_PUSHED), "{out}");
    let meta = parse_checkpoint_meta(&out);
    assert!(meta.has_uncommitted, "{meta:?}");
    assert_eq!(
        git(&origin, &["show", &format!("{}:a.txt", meta.commit_sha)]),
        "two"
    );
    let tree = git(&origin, &["ls-tree", "-r", "--name-only", &meta.commit_sha]);
    assert_eq!(tree, "a.txt", "{tree}");

    let out = sh(&ws, &chat_checkpoint_commit_script());
    let sha = parse_checkpoint_meta(&out).commit_sha;
    let tree = git(&ws, &["ls-tree", "-r", "--name-only", &sha]);
    assert_eq!(tree, "a.txt", "{tree}");
}

// A login file alone is no work to save.
#[test]
fn checkpoint_script_ignores_workspace_with_only_login_files() {
    let root = tempfile::tempdir().unwrap();
    let (origin, ws) = login_file_workspace(root.path());
    let r#ref = checkpoint_ref("Chat/abc", Uuid::nil());

    let out = sh(&ws, &checkpoint_script(&r#ref));
    assert!(!out.contains(CHECKPOINT_PUSHED), "{out}");
    assert!(git(&origin, &["for-each-ref", &r#ref]).is_empty());

    let out = sh(&ws, &chat_checkpoint_commit_script());
    let meta = parse_checkpoint_meta(&out);
    assert!(!meta.has_uncommitted, "{meta:?}");
    assert_eq!(meta.commit_sha, git(&ws, &["rev-parse", "HEAD"]));
}

// An unpushed commit that added a login file: nothing is pushed or saved, and
// the output carries the marker the callers turn into an error.
#[test]
fn checkpoint_scripts_refuse_login_file_in_unpushed_history() {
    let root = tempfile::tempdir().unwrap();
    let (origin, ws) = login_file_workspace(root.path());
    git(&ws, &["add", "-f", ".claude/.credentials.json"]);
    git(&ws, &["commit", "-q", "-m", "agent adds login"]);
    std::fs::write(ws.join("a.txt"), "two\n").unwrap();
    let r#ref = checkpoint_ref("Chat/abc", Uuid::nil());

    let out = sh(&ws, &checkpoint_script(&r#ref));
    assert!(out.contains(CHECKPOINT_LOGIN_IN_HISTORY), "{out}");
    assert!(!out.contains(CHECKPOINT_PUSHED), "{out}");
    assert!(git(&origin, &["for-each-ref", &r#ref]).is_empty());

    let out = sh(&ws, &chat_checkpoint_commit_script());
    assert!(out.contains(CHECKPOINT_LOGIN_IN_HISTORY), "{out}");
    assert!(git(&ws, &["for-each-ref", CHAT_CHECKPOINT_REF]).is_empty());
    assert!(
        checkpoint_login_in_history_error()
            .to_string()
            .contains(".claude/.credentials.json")
    );
}

// A login file HEAD tracks keeps HEAD's content in the checkpoint even when
// the worktree copy was overwritten, and the real change is saved.
#[test]
fn checkpoint_script_keeps_head_content_of_tracked_login_file() {
    let root = tempfile::tempdir().unwrap();
    let (_origin, ws) = login_file_workspace(root.path());
    std::fs::write(ws.join(".codex/auth.json"), "head-content\n").unwrap();
    git(&ws, &["add", "-f", ".codex/auth.json"]);
    git(&ws, &["commit", "-q", "-m", "track auth"]);
    git(&ws, &["push", "-q", "origin", "HEAD:main"]);
    git(&ws, &["fetch", "-q"]);
    std::fs::write(ws.join(".codex/auth.json"), "live-secret\n").unwrap();
    std::fs::write(ws.join("a.txt"), "two\n").unwrap();

    let out = sh(&ws, &chat_checkpoint_commit_script());
    let meta = parse_checkpoint_meta(&out);
    assert!(meta.has_uncommitted, "{meta:?}");
    assert_eq!(
        git(
            &ws,
            &["show", &format!("{}:.codex/auth.json", meta.commit_sha)]
        ),
        "head-content"
    );
    assert_eq!(
        git(&ws, &["show", &format!("{}:a.txt", meta.commit_sha)]),
        "two"
    );
}

// A symlinked `.claude` (or a copy the agent made) puts the login file
// elsewhere: it is matched at any depth and case, backups included, and
// never saved.
#[test]
fn checkpoint_script_drops_login_files_at_any_depth() {
    let root = tempfile::tempdir().unwrap();
    let (_origin, ws) = login_file_workspace(root.path());
    std::fs::remove_dir_all(ws.join(".claude")).unwrap();
    std::fs::create_dir_all(ws.join("docs")).unwrap();
    std::os::unix::fs::symlink("docs", ws.join(".claude")).unwrap();
    std::fs::write(ws.join("docs/.credentials.json"), "live-secret\n").unwrap();
    std::fs::create_dir_all(ws.join("deep/.Codex")).unwrap();
    std::fs::write(ws.join("deep/.Codex/Auth.json.bak"), "live-secret\n").unwrap();
    std::fs::write(ws.join("a.txt"), "two\n").unwrap();

    let out = sh(&ws, &chat_checkpoint_commit_script());
    assert!(!out.contains(CHECKPOINT_LOGIN_IN_HISTORY), "{out}");
    let meta = parse_checkpoint_meta(&out);
    assert!(meta.has_uncommitted, "{meta:?}");
    let tree = git(&ws, &["ls-tree", "-r", "--name-only", &meta.commit_sha]);
    assert!(!tree.contains("credentials"), "{tree}");
    assert!(!tree.to_lowercase().contains("auth.json"), "{tree}");
    assert!(tree.lines().any(|l| l == "a.txt"), "{tree}");
}
