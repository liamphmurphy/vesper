//! Ports of the checkpoint parts of Go's `timeouts_test.go`, plus the
//! checkpoint script against real git and the chat checkpoint at the
//! database boundary.

use std::path::Path;
use std::process::Command;
use std::sync::Mutex;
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

/// Reports a push for every checkout, recording the branches.
#[derive(Default)]
struct Pusher {
    pushed: Mutex<Vec<String>>,
}

impl ChatCheckpointPusher for Pusher {
    fn push<'a>(
        &'a self,
        _ctx: &'a Ctx,
        _run: &'a Run,
        _chat_id: Uuid,
        _repo: &'a ChatRepository,
        branch: &'a str,
        _env: &'a HashMap<String, String>,
    ) -> BoxFuture<'a, Result<String, AppError>> {
        self.pushed.lock().unwrap().push(branch.to_string());
        Box::pin(async {
            Ok(format!(
                "vesper-checkpoint-sha {}\nvesper-checkpoint-branch main\nvesper-checkpoint-uncommitted 1\n{CHECKPOINT_PUSHED}",
                "a".repeat(40)
            ))
        })
    }

    fn cleanup_from_prs<'a>(
        &'a self,
        _ctx: &'a Ctx,
        _chat_id: Uuid,
        _repo_url: &'a str,
        _token: &'a str,
        _run_id: Uuid,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }
}

// Without the pusher a coding chat's checkout can't be saved: its workspace
// is kept and the failure recorded once however often the sweep retries.
// With it, the push is recorded on the run, the checkpoint and the
// repository, and a later setup that recovers it marks it so.
#[tokio::test]
async fn coding_chat_checkpoints_go_through_the_pusher() {
    let Some(mut e) = setup().await else { return };
    let (chat_id, run) = ended_chat(&e).await;
    let run = grant_repo_write(&e, &run).await;
    let url = "https://github.com/acme/app";
    qrepo::attach_chat_repository(&e.pool, chat_id, url, "app")
        .await
        .unwrap();

    for _ in 0..2 {
        let err = e.runner.checkpoint(&e.ctx, run.id).await.unwrap_err();
        assert!(err.to_string().contains("not ported"), "{err}");
    }
    assert_eq!(states(&e, run.id, "checkpoint_failed").await.len(), 1);
    assert!(run_row(&e, run.id).await.checkpoint_error.is_some());

    let pusher = Arc::new(Pusher::default());
    Arc::get_mut(&mut e.runner)
        .expect("sole runner handle")
        .chat_checkpoints = Some(pusher.clone());
    e.runner.checkpoint(&e.ctx, run.id).await.unwrap();
    let branch = pusher.pushed.lock().unwrap()[0].clone();
    let digest = hex::encode(Sha256::digest(url.as_bytes()));
    assert_eq!(
        branch,
        format!("refs/vesper/checkpoints/chat/{}/{}", &digest[..16], run.id)
    );
    let row = run_row(&e, run.id).await;
    assert_eq!(row.checkpoint_branch.as_deref(), Some(branch.as_str()));
    assert!(row.checkpoint_error.is_none());
    let repo = qrepo::chat_repositories(&e.pool, chat_id)
        .await
        .unwrap()
        .remove(0);
    assert_eq!(repo.checkpoint_branch.as_deref(), Some(branch.as_str()));
    let (sha, uncommitted): (Option<String>, bool) = sqlx::query_as(
        "SELECT commit_sha, has_uncommitted FROM run_checkpoints WHERE repo_url = $1 AND branch = $2",
    )
    .bind(url)
    .bind(&branch)
    .fetch_one(&e.pool)
    .await
    .unwrap();
    assert_eq!((sha, uncommitted), (Some("a".repeat(40)), true));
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
