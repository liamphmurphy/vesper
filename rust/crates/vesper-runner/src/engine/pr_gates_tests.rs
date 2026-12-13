//! Ports of `pr_gates_cache_test.go` and, at the workspace boundary with
//! real git in the fake backend, the parts of `pr_gates_test.go` and
//! `pr_gates_finalize_test.go` the Rust scaffolding can express.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex as StdMutex;

use serde_json::json;

use super::*;
use crate::engine::test_support::{Env, setup};
use crate::personas::prgates_policy::PRESET_STANDARD;
use crate::prgates::eval::SelfCheckGate;
use crate::prgates::skip::with_gates_skipped;
use crate::prgates::{GATE_BUILD, GATE_LINT, GATE_PR_CONTRACT, GATE_TESTS};
use crate::runs::chat::{ChatInput, ChatMessageInput};
use crate::store::code_review::get_push_request;
use crate::store::runs::start_turn;

const HEAD_A: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678";
const HEAD_B: &str = "e4f5a6b7c8d9e0f1a2b3c4d5e6f7a8b9c0d1e2f3";

fn passed_gate(id: &str, tier: i64) -> SelfCheckGate {
    SelfCheckGate {
        id: id.into(),
        tier,
        status: STATUS_PASSED.into(),
        duration_ms: 0,
    }
}

#[test]
fn tier2_cache_only_stores_passed() {
    let cache = PrGateTier2Cache::default();
    let gate = |status: &str| GateResult {
        status: status.into(),
        summary: "x".into(),
        ..GateResult::default()
    };
    cache.put("k-fail", gate(STATUS_FAILED));
    cache.put("k-skip", gate(STATUS_SKIPPED));
    cache.put(
        "k-pass",
        GateResult {
            status: STATUS_PASSED.into(),
            summary: "1/1 passed (Go tests)".into(),
            subcommands: vec![SubcommandResult {
                name: "Go tests".into(),
                status: STATUS_PASSED.into(),
                duration_ms: 4200,
                ..SubcommandResult::default()
            }],
            tail_lines: vec!["transient".into()],
            ..GateResult::default()
        },
    );
    assert!(
        cache.get("k-fail").is_none(),
        "failed results aren't cached"
    );
    assert!(
        cache.get("k-skip").is_none(),
        "skipped results aren't cached"
    );
    let got = cache.get("k-pass").expect("cached pass");
    let reused = reused_tier2_result(&got);
    assert!(reused.reused);
    assert_eq!(reused.subcommands[0].name, "Go tests");
    assert!(reused.tail_lines.is_empty());
    assert_eq!(
        reused.summary,
        "1/1 passed (Go tests) (reused from run_pr_gates)"
    );
    assert_eq!(reused_tier2_result(&reused).summary, reused.summary);
}

#[test]
fn command_cache_keeps_passes_and_evicts_the_oldest() {
    let cache = PrGateCommandCache::default();
    let entry = |status: &str| CachedPrGateCmd {
        sub: SubcommandResult {
            status: status.into(),
            ..SubcommandResult::default()
        },
        ..CachedPrGateCmd::default()
    };
    cache.put("fail", entry(STATUS_FAILED));
    assert!(cache.get("fail").is_none());
    for i in 0..=PR_GATE_HISTORY_MAX_ENTRIES {
        cache.put(&format!("k{i}"), entry(STATUS_PASSED));
    }
    assert!(cache.get("k0").is_none(), "the oldest entry is evicted");
    assert!(cache.get("k1").is_some());
    assert!(
        cache
            .get(&format!("k{PR_GATE_HISTORY_MAX_ENTRIES}"))
            .is_some()
    );
}

#[test]
fn staging_reuse_miss_reasons() {
    let passed = SelfCheckRecord {
        summary: SelfCheck {
            head_sha: HEAD_A.into(),
            checks: vec![passed_gate(GATE_PR_CONTRACT, 1), passed_gate(GATE_TESTS, 2)],
            ..SelfCheck::default()
        },
        unreusable: String::new(),
    };
    let mut skipped_tests = passed_gate(GATE_TESTS, 2);
    skipped_tests.status = STATUS_SKIPPED.into();
    let tier1_only = SelfCheckRecord {
        summary: SelfCheck {
            head_sha: HEAD_A.into(),
            checks: vec![skipped_tests],
            ..SelfCheck::default()
        },
        unreusable: String::new(),
    };
    let mut dirty_self = passed.clone();
    dirty_self.unreusable = "worktree had uncommitted changes during run_pr_gates".into();

    for (name, rec, head, can_use, dirty, contains) in [
        ("same commit reuses", &passed, HEAD_A, true, false, ""),
        (
            "nothing passed to reuse",
            &tier1_only,
            HEAD_B,
            false,
            false,
            "",
        ),
        (
            "HEAD moved",
            &passed,
            HEAD_B,
            false,
            false,
            "HEAD moved a1b2c3d4 → e4f5a6b7 after run_pr_gates",
        ),
        (
            "self-check not cacheable",
            &dirty_self,
            HEAD_A,
            true,
            false,
            "uncommitted changes during run_pr_gates",
        ),
        (
            "dirty at staging",
            &passed,
            HEAD_A,
            false,
            true,
            "uncommitted changes at staging",
        ),
        (
            "separate checkout",
            &passed,
            HEAD_A,
            false,
            false,
            "separate checkout",
        ),
    ] {
        let got = staging_reuse_miss_reason(rec, head, can_use, dirty);
        if contains.is_empty() {
            assert!(got.is_empty(), "{name}: got {got:?}");
        } else {
            assert!(got.contains(contains), "{name}: got {got:?}");
        }
    }

    let rep = Report {
        checks: vec![
            GateResult {
                id: GATE_LINT.into(),
                tier: 2,
                status: STATUS_PASSED.into(),
                reused: true,
                ..GateResult::default()
            },
            GateResult {
                id: GATE_TESTS.into(),
                tier: 2,
                status: STATUS_PASSED.into(),
                ..GateResult::default()
            },
        ],
        ..Report::default()
    };
    assert!(!unexplained_tier2_rerun(&rep, &passed.summary).is_empty());
    assert!(unexplained_tier2_rerun(&rep, &tier1_only.summary).is_empty());
    assert_eq!(
        self_check_unreusable_reason(true, false, true, true, true),
        "run_pr_gates used an uncommitted .vesper/gates.yaml"
    );
    assert_eq!(
        self_check_unreusable_reason(true, true, false, false, false),
        ""
    );
    assert_eq!(
        self_check_unreusable_reason(false, false, true, true, true),
        ""
    );
}

#[test]
fn tier2_command_key_sensitivity() {
    let base = "a".repeat(40);
    let head = "b".repeat(40);
    let other = "c".repeat(40);
    let cmds = vec![CommandSpec {
        name: "Tests".into(),
        run: "go test ./...".into(),
        ..CommandSpec::default()
    }];
    let paths = vec!["app.go".to_string(), "app_test.go".to_string()];
    let ci = crate::prgates::config::SOURCE_CHECKED_IN_YAML;
    let key =
        |dir: &str, b: &str, h: &str, id: &str, src: &str, c: &[CommandSpec], p: &[String]| {
            pr_gate_tier2_command_key(dir, b, h, id, src, c, p)
        };
    assert_eq!(
        key(".", "not-a-sha", &head, GATE_TESTS, ci, &cmds, &paths),
        ""
    );
    assert_eq!(key(".", &base, &head, GATE_TESTS, ci, &[], &paths), "");
    let baseline = key("./repo", &base, &head, GATE_TESTS, ci, &cmds, &paths);
    assert!(!baseline.is_empty());
    assert_eq!(
        key("repo", &base, &head, GATE_TESTS, ci, &cmds, &paths),
        baseline
    );
    let true_cmd = [CommandSpec {
        name: "Tests".into(),
        run: "true".into(),
        ..CommandSpec::default()
    }];
    for (name, k) in [
        (
            "dir",
            key("other-repo", &base, &head, GATE_TESTS, ci, &cmds, &paths),
        ),
        (
            "baseSHA",
            key("repo", &other, &head, GATE_TESTS, ci, &cmds, &paths),
        ),
        (
            "headSHA",
            key("repo", &base, &other, GATE_TESTS, ci, &cmds, &paths),
        ),
        (
            "gateID",
            key("repo", &base, &head, GATE_BUILD, ci, &cmds, &paths),
        ),
        (
            "source",
            key(
                "repo",
                &base,
                &head,
                GATE_TESTS,
                SOURCE_REPO_SETTINGS,
                &cmds,
                &paths,
            ),
        ),
        (
            "command_run",
            key("repo", &base, &head, GATE_TESTS, ci, &true_cmd, &paths),
        ),
        (
            "changed_path",
            key(
                "repo",
                &base,
                &head,
                GATE_TESTS,
                ci,
                &cmds,
                &["app.go".to_string()],
            ),
        ),
    ] {
        assert!(
            !k.is_empty() && k != baseline,
            "changing {name} kept the key"
        );
    }
    let unwired =
        pr_gate_tier2_unwired_key("repo", &base, &head, &["**/*_test.go".into()], &[], &paths);
    let unwired2 =
        pr_gate_tier2_unwired_key("repo", &base, &head, &["**/*.spec.ts".into()], &[], &paths);
    assert!(!unwired.is_empty() && unwired != unwired2);
    let reordered = key(
        "repo",
        &base,
        &head,
        GATE_TESTS,
        ci,
        &cmds,
        &["app_test.go".to_string(), "app.go".to_string()],
    );
    assert_eq!(reordered, baseline);
    assert_eq!(
        pr_gate_single_command_key("ws", ".", "nope", GATE_TESTS, ci, &cmds[0]),
        ""
    );
    assert_ne!(
        pr_gate_single_command_key("ws", ".", &base, GATE_TESTS, ci, &cmds[0]),
        pr_gate_single_command_key("ws2", ".", &base, GATE_TESTS, ci, &cmds[0])
    );
}

#[test]
fn skipped_gates_never_auto_ship() {
    let (run, skipped) = with_gates_skipped(&preset_policy(PRESET_STANDARD));
    let mut rep = Report::new_pending(&run, "Judy", "https://github.com/acme/alpha.git", "feat/x");
    rep.mark_gates_skipped("just push it, skip PR gates", &skipped);
    rep.set_check(GateResult {
        id: GATE_NO_SECRETS_AND_PATTERNS.into(),
        status: STATUS_PASSED.into(),
        ..GateResult::default()
    });
    rep.recount(true);
    let raw = serde_json::to_value(&rep).unwrap();
    assert!(gate_report_blocks_auto_ship(Some(&raw)));
    assert_eq!(
        push_request_skip_reason(Some(&raw)),
        "just push it, skip PR gates"
    );

    let mut passing = Report::new_pending(&preset_policy("fast"), "Judy", "", "feat/x");
    for mut ch in passing.checks.clone() {
        ch.status = STATUS_PASSED.into();
        passing.set_check(ch);
    }
    passing.recount(true);
    let raw = serde_json::to_value(&passing).unwrap();
    assert!(!gate_report_blocks_auto_ship(Some(&raw)));
    assert_eq!(push_request_skip_reason(Some(&raw)), "");
    assert_eq!(push_request_skip_reason(None), "");
    assert_eq!(push_request_skip_reason(Some(&Value::Null)), "");
}

#[test]
fn event_payload_carries_checks_and_tail_only_on_request() {
    let mut rep = Report::new_pending(&preset_policy("fast"), "Judy", "repo", "feat/x");
    rep.head_sha = HEAD_A.into();
    rep.set_check(GateResult {
        id: GATE_PR_CONTRACT.into(),
        status: STATUS_RUNNING.into(),
        tail_lines: vec!["line".into()],
        subcommands: vec![SubcommandResult {
            name: "s".into(),
            status: STATUS_RUNNING.into(),
            ..SubcommandResult::default()
        }],
        ..GateResult::default()
    });
    let p = pr_gate_event_payload(&rep, "progress", false);
    assert_eq!(p["state"], "pr_gates");
    assert_eq!(p["phase"], "progress");
    assert_eq!(p["head_sha"], HEAD_A);
    assert!(p.get("draft_pr_url").is_none());
    let first = &p["checks"][0];
    assert!(first.get("tail_lines").is_none());
    assert_eq!(first["subcommands"][0]["name"], "s");
    let p = pr_gate_event_payload(&rep, "progress", true);
    assert_eq!(p["checks"][0]["tail_lines"][0], "line");
}

// --- Workspace tests -------------------------------------------------------

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=T", "-c", "user.email=t@x"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

const REPO: &str = "https://github.com/acme/demo.git";
const BRANCH: &str = "feat/gate-check";

/// A coding chat's run whose workspace is a repository with a checked-in
/// gates.yaml on `main` and one commit on [`BRANCH`]; its base and head.
async fn gated_repo(e: &Env) -> (RunCtx, PathBuf, String, String) {
    gated_repo_with(
        e,
        "version: 1\ncommands:\n  tests:\n    - name: Unit tests\n      run: echo tests-ok \"$VESPER_CHANGED_FILES\"\n",
    )
    .await
}

async fn gated_repo_with(e: &Env, gates_yaml: &str) -> (RunCtx, PathBuf, String, String) {
    repo_with_files(e, &[(".vesper/gates.yaml", gates_yaml)]).await
}

/// A chat workspace whose base commit has `files` (plus `app.go`) and whose
/// branch changes `app.go`.
async fn repo_with_files(e: &Env, files: &[(&str, &str)]) -> (RunCtx, PathBuf, String, String) {
    let input = ChatInput {
        title: "Code".into(),
        message: Some(ChatMessageInput {
            body: "hello".into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let chat = e.runs.start_chat(e.ws, e.me, input).await.unwrap();
    let c = e.runner.load(chat.current_run_id.unwrap()).await.unwrap();
    let id = c.run.id.to_string();
    e.runner
        .backend
        .ensure_workspace(&e.ctx.cancel, &id)
        .await
        .unwrap();
    let ws = PathBuf::from(e.runner.backend.workspace_dir(&id));
    git(&ws, &["init", "-q", "-b", "main"]);
    for (path, body) in files {
        let path = ws.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }
    std::fs::write(ws.join("app.go"), "package main\n").unwrap();
    git(&ws, &["add", "."]);
    git(&ws, &["commit", "-qm", "base"]);
    let base = git(&ws, &["rev-parse", "HEAD"]);
    git(&ws, &["config", "vesper.base", &base]);
    git(&ws, &["checkout", "-qb", BRANCH]);
    std::fs::write(ws.join("app.go"), "package main\n\nfunc main() {}\n").unwrap();
    git(&ws, &["commit", "-qam", "add main"]);
    let head = git(&ws, &["rev-parse", "HEAD"]);
    (c, ws, base, head)
}

async fn queue_job(e: &Env, run_id: Uuid, op: &str, params: Value) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO pr_gate_jobs (run_id, op, params) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(run_id)
    .bind(op)
    .bind(params)
    .fetch_one(&e.pool)
    .await
    .unwrap()
}

/// Waits for a job to leave queued/running; its status, result and error.
async fn settled_job(e: &Env, id: Uuid) -> (String, Option<Value>, String) {
    for _ in 0..600 {
        let row: (String, Option<Value>, String) =
            sqlx::query_as("SELECT status, result, error FROM pr_gate_jobs WHERE id = $1")
                .bind(id)
                .fetch_one(&e.pool)
                .await
                .unwrap();
        if row.0 != "queued" && row.0 != "running" {
            return row;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("pr gate job {id} never settled");
}

/// Records draft backups and opens a fixed draft PR.
#[derive(Default)]
struct FakeBackup {
    calls: StdMutex<Vec<DraftBackupRequest>>,
}

impl DraftPrBackup for FakeBackup {
    fn ensure_draft_pr<'a>(
        &'a self,
        _r: &'a Runner,
        _ctx: &'a Ctx,
        _c: &'a RunCtx,
        req: &'a DraftBackupRequest,
    ) -> BoxFuture<'a, Option<DraftPr>> {
        self.calls.lock().unwrap().push(req.clone());
        Box::pin(async {
            Some(DraftPr {
                url: "https://github.com/acme/demo/pull/7".into(),
                number: 7,
                state: "draft".into(),
            })
        })
    }
}

/// Reads base files with git, as push staging does.
struct GitBase {
    ws: PathBuf,
    base: String,
}

impl PushGateBase for GitBase {
    fn read_base_file<'a>(&'a self, _ctx: &'a Ctx, rel: &'a str) -> BoxFuture<'a, Option<Vec<u8>>> {
        Box::pin(async move {
            let out = Command::new("git")
                .arg("-C")
                .arg(&self.ws)
                .args(["show", &format!("{}:{rel}", self.base)])
                .output()
                .ok()?;
            out.status.success().then_some(out.stdout)
        })
    }

    fn list_base_paths<'a>(&'a self, _ctx: &'a Ctx) -> BoxFuture<'a, Vec<String>> {
        Box::pin(async move {
            git(&self.ws, &["ls-tree", "-r", "--name-only", &self.base])
                .lines()
                .map(str::to_string)
                .collect()
        })
    }
}

/// A runner sharing the test's pool and backend, with a draft backup.
fn runner_with_backup(e: &Env, backup: Arc<FakeBackup>) -> Arc<Runner> {
    let mut r = Runner::new(
        e.runner.cfg.clone(),
        e.pool.clone(),
        Arc::clone(&e.runner.backend),
    );
    r.draft_pr_backup = Some(backup);
    Arc::new(r)
}

// run_pr_gates in a turn runs the checked-in gates against the branch's
// commit, finalizes its job without opening a premature draft PR, and caches
// the passing Tier 2 result; non-draft staging reuses Tier 2 without opening a
// draft PR, while draft staging backs the branch up as a draft PR before Tier 2
// and streams its report to the push card.
#[tokio::test]
async fn in_turn_run_job_then_staging_reuses_tier2() {
    let Some(e) = setup().await else { return };
    let (mut c, ws, base, head) = gated_repo(&e).await;
    let backup = Arc::new(FakeBackup::default());
    let r = runner_with_backup(&e, Arc::clone(&backup));
    sqlx::query(
        "INSERT INTO repository_push_policies (workspace_id, user_id, repo_url, auto_push) VALUES ($1, $2, $3, true)",
    )
    .bind(e.ws)
    .bind(e.me)
    .bind(REPO)
    .execute(&e.pool)
    .await
    .unwrap();
    c.pr_gate_cache = Some(Arc::new(PrGateTier2Cache::default()));

    let policy =
        json!({"preset": "custom", "tests": true, "clean_worktree": true, "draft_exempt": false});
    let job = queue_job(
        &e,
        c.run.id,
        "run",
        json!({"repository": REPO, "directory": ".", "branch": BRANCH, "draft": true, "policy": policy, "user_id": e.me.to_string()}),
    )
    .await;
    let stop = r.start_pr_gates_worker(&e.ctx, &c, ".").await;
    let (status, result, err) = settled_job(&e, job).await;
    stop.stop().await;
    assert_eq!(status, "completed", "{err}");
    let rep: Report = serde_json::from_value(result.unwrap()).unwrap();
    assert_eq!(rep.status, STATUS_PASSED, "{rep:?}");
    assert_eq!(rep.head_sha, head);
    assert_eq!(
        rep.config_source,
        crate::prgates::config::SOURCE_CHECKED_IN_YAML
    );
    let tests = rep.checks.iter().find(|c| c.id == GATE_TESTS).unwrap();
    assert_eq!(tests.status, STATUS_PASSED, "{tests:?}");
    assert!(!tests.reused);
    assert!(
        rep.draft_pr_url.is_empty(),
        "in-turn run_pr_gates must never open a draft PR: {rep:?}"
    );
    assert!(
        backup.calls.lock().unwrap().is_empty(),
        "in-turn run_pr_gates must not invoke draft backup"
    );
    let rec = c
        .pr_gate_cache
        .as_deref()
        .unwrap()
        .self_check(BRANCH)
        .expect("self-check recorded");
    assert!(
        rec.summary.passed_tier2() && rec.unreusable.is_empty(),
        "{rec:?}"
    );

    // Non-draft staging: reuses Tier 2 from run_pr_gates without opening a draft PR.
    let persona: Uuid = sqlx::query_scalar(
        "INSERT INTO personas (workspace_id, user_id, name, pr_gates) VALUES ($1, $2, 'Judy', $3) RETURNING id",
    )
    .bind(e.ws)
    .bind(e.me)
    .bind(&policy)
    .fetch_one(&e.pool)
    .await
    .unwrap();
    let chat_id: Uuid =
        sqlx::query_scalar("SELECT id FROM chat_sessions WHERE current_run_id = $1")
            .bind(c.run.id)
            .fetch_one(&e.pool)
            .await
            .unwrap();
    let pr_id: Uuid = sqlx::query_scalar(
        "INSERT INTO push_requests (workspace_id, user_id, chat_id, agent_id, persona_id, repo_url, branch, title, body, state)
         VALUES ($1, $2, $3, $4, $5, $6, $7, 'Add main', 'body', 'staging') RETURNING id",
    )
    .bind(e.ws)
    .bind(e.me)
    .bind(chat_id)
    .bind(c.run.agent_id)
    .bind(persona)
    .bind(REPO)
    .bind(BRANCH)
    .fetch_one(&e.pool)
    .await
    .unwrap();
    let req = get_push_request(&e.pool, pr_id, e.ws, e.me)
        .await
        .unwrap()
        .unwrap();
    let changes = [CodeChange {
        path: "app.go".into(),
        status: "modified".into(),
        additions: 2,
        patch: Some("@@ -1 +1,3 @@\n package main\n+\n+func main() {}\n".into()),
        ..CodeChange::default()
    }];
    let gb = GitBase {
        ws: ws.clone(),
        base: base.clone(),
    };
    let raw = r
        .evaluate_push_gates(
            &e.ctx, &c, &req, ".", "main", &base, &head, "tok", &changes, false, &gb,
        )
        .await
        .expect("a report");
    let staged: Report = serde_json::from_value(raw).unwrap();
    assert_eq!(staged.status, STATUS_PASSED, "{staged:?}");
    let tests = staged.checks.iter().find(|c| c.id == GATE_TESTS).unwrap();
    assert!(tests.reused, "{tests:?}");
    assert!(
        tests.summary.contains("(reused from run_pr_gates)"),
        "{}",
        tests.summary
    );
    assert!(staged.self_check.is_some());
    assert_eq!(staged.reuse_miss_reason, "");
    assert!(
        backup.calls.lock().unwrap().is_empty(),
        "non-draft staging must not open a draft PR"
    );

    // Explicit draft staging (`draft = true`): backs up the draft PR before Tier 2.
    let draft_pr_id: Uuid = sqlx::query_scalar(
        "INSERT INTO push_requests (workspace_id, user_id, chat_id, agent_id, persona_id, repo_url, branch, title, body, draft, state)
         VALUES ($1, $2, $3, $4, $5, $6, $7, 'Add main (draft)', 'body', true, 'staging') RETURNING id",
    )
    .bind(e.ws)
    .bind(e.me)
    .bind(chat_id)
    .bind(c.run.agent_id)
    .bind(persona)
    .bind(REPO)
    .bind(BRANCH)
    .fetch_one(&e.pool)
    .await
    .unwrap();
    let draft_req = get_push_request(&e.pool, draft_pr_id, e.ws, e.me)
        .await
        .unwrap()
        .unwrap();
    let raw_draft = r
        .evaluate_push_gates(
            &e.ctx, &c, &draft_req, ".", "main", &base, &head, "tok", &changes, false, &gb,
        )
        .await
        .expect("a draft report");
    let staged_draft: Report = serde_json::from_value(raw_draft).unwrap();
    assert_eq!(staged_draft.status, STATUS_PASSED, "{staged_draft:?}");
    assert_eq!(
        staged_draft.draft_pr_url,
        "https://github.com/acme/demo/pull/7"
    );

    let calls = backup.calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 1, "only draft staging backs the branch up");
    assert!(calls[0].staging && calls[0].git_token == "tok" && calls[0].base_branch == "main");
    assert!(
        !format!("{:?}", calls[0]).contains("tok"),
        "the token stays out of Debug"
    );

    let stored = get_push_request(&e.pool, draft_pr_id, e.ws, e.me)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        stored.pr_url.as_deref(),
        Some("https://github.com/acme/demo/pull/7")
    );
    assert_eq!(stored.pr_number, Some(7));
    let card: Report = serde_json::from_value(stored.gate_report.unwrap()).unwrap();
    assert_eq!(
        card.head_sha, head,
        "the push card streams the staging report"
    );
    e.finish().await;
}

// A dirty worktree fails clean_worktree and keeps the self-check out of the
// cache, which staging then explains.
#[tokio::test]
async fn dirty_self_check_is_not_reused() {
    let Some(e) = setup().await else { return };
    let (mut c, ws, base, head) = gated_repo(&e).await;
    c.pr_gate_cache = Some(Arc::new(PrGateTier2Cache::default()));
    std::fs::write(ws.join("stray.txt"), "x\n").unwrap();
    let params = PrGateRunJobParams {
        branch: BRANCH.into(),
        policy: parse_policy(&json!({"preset": "custom", "tests": true, "clean_worktree": true})),
        ..PrGateRunJobParams::default()
    };
    let rep = e
        .runner
        .run_in_turn_pr_gates(&e.ctx, &c, Uuid::nil(), &params, ".")
        .await;
    assert_eq!(rep.status, STATUS_FAILED);
    let clean = rep
        .checks
        .iter()
        .find(|c| c.id == GATE_CLEAN_WORKTREE)
        .unwrap();
    assert!(clean.detail.contains("?? stray.txt"), "{clean:?}");
    let rec = c
        .pr_gate_cache
        .as_deref()
        .unwrap()
        .self_check(BRANCH)
        .unwrap();
    assert_eq!(
        rec.unreusable,
        "worktree had uncommitted changes during run_pr_gates"
    );
    // The failed clean_worktree skipped Tier 2, so staging has no passing
    // slow gates to reuse and no miss to explain.
    assert_eq!(
        rep.checks
            .iter()
            .find(|c| c.id == GATE_TESTS)
            .unwrap()
            .status,
        STATUS_SKIPPED
    );
    assert_eq!(staging_reuse_miss_reason(&rec, &head, false, true), "");
    let _ = base;

    // Without the clean_worktree gate, Tier 2 still runs on a dirty
    // worktree, stays out of the cache, and staging explains why.
    let (mut c, ws, _base, head) = gated_repo(&e).await;
    c.pr_gate_cache = Some(Arc::new(PrGateTier2Cache::default()));
    std::fs::write(ws.join("stray.txt"), "x\n").unwrap();
    let params = PrGateRunJobParams {
        branch: BRANCH.into(),
        policy: parse_policy(&json!({"preset": "custom", "tests": true})),
        ..PrGateRunJobParams::default()
    };
    let rep = e
        .runner
        .run_in_turn_pr_gates(&e.ctx, &c, Uuid::nil(), &params, ".")
        .await;
    assert_eq!(rep.status, STATUS_PASSED, "{rep:?}");
    let rec = c
        .pr_gate_cache
        .as_deref()
        .unwrap()
        .self_check(BRANCH)
        .unwrap();
    assert_eq!(
        staging_reuse_miss_reason(&rec, &head, false, true),
        "worktree had uncommitted changes during run_pr_gates"
    );
    e.finish().await;
}

// A failing blocking Tier 1 check (dirty worktree or broken PR contract)
// short-circuits Tier 2: no gate command runs, and every enabled Tier 2 row
// settles as skipped instead of staying pending.
#[tokio::test]
async fn failed_tier1_skips_tier2_commands() {
    let Some(e) = setup().await else { return };
    for (tier1, dirty) in [(GATE_CLEAN_WORKTREE, true), (GATE_PR_CONTRACT, false)] {
        let marker_dir = tempfile::tempdir().unwrap();
        let marker = marker_dir.path().join("ran");
        let m = marker.display();
        let yaml = format!(
            "version: 1
commands:
  build:
    - name: Build
      run: touch {m}.build
  lint:
    - name: Lint
      run: touch {m}.lint
  tests:
    - name: Tests
      run: touch {m}.tests
"
        );
        let (mut c, ws, _base, _head) = gated_repo_with(&e, &yaml).await;
        c.pr_gate_cache = Some(Arc::new(PrGateTier2Cache::default()));
        if dirty {
            std::fs::write(ws.join("stray.txt"), "x\n").unwrap();
        }
        let params = PrGateRunJobParams {
            branch: BRANCH.into(),
            title: "Add a thing".into(),
            body: "no sections here".into(),
            policy: parse_policy(&json!({
                "preset": "custom",
                "build": true,
                "lint": true,
                "tests": true,
                "clean_worktree": dirty,
                "pr_contract": !dirty,
            })),
            ..PrGateRunJobParams::default()
        };
        let rep = e
            .runner
            .run_in_turn_pr_gates(&e.ctx, &c, Uuid::nil(), &params, ".")
            .await;
        assert_eq!(rep.status, STATUS_FAILED, "{tier1}: {rep:?}");
        let by_id = |id: &str| rep.checks.iter().find(|c| c.id == id).unwrap().clone();
        assert_eq!(by_id(tier1).status, STATUS_FAILED, "{tier1}");
        for id in [GATE_BUILD, GATE_LINT, GATE_TESTS] {
            let ch = by_id(id);
            assert_eq!(ch.status, STATUS_SKIPPED, "{tier1}/{id}: {ch:?}");
            assert_eq!(ch.outcome, OUTCOME_NOT_APPLICABLE, "{tier1}/{id}");
            assert_eq!(ch.summary, "Skipped — fix failing Tier 1 check(s) first");
        }
        assert!(
            rep.checks.iter().all(|c| c.status != STATUS_PENDING),
            "{tier1}: {rep:?}"
        );
        for suffix in ["build", "lint", "tests"] {
            assert!(
                !marker_dir.path().join(format!("ran.{suffix}")).exists(),
                "{tier1}: Tier 2 {suffix} command ran"
            );
        }
        let rec = c
            .pr_gate_cache
            .as_deref()
            .unwrap()
            .self_check(BRANCH)
            .unwrap();
        let want = if dirty {
            "worktree had uncommitted changes during run_pr_gates"
        } else {
            TIER1_FAILED_UNREUSABLE
        };
        assert_eq!(rec.unreusable, want, "{tier1}");
    }
    e.finish().await;
}

// Tests sharing a lane wait for its build; a failing command reports its
// output, and gate commands see the change's env.
#[tokio::test]
async fn build_lane_before_tests_and_failures_report_output() {
    let Some(e) = setup().await else { return };
    let yaml = "version: 1
commands:
  build:
    - name: Build
      run: sleep 0.3 && mkdir -p .vesper-run && touch .vesper-run/built
  tests:
    - name: Tests
      run: test -f .vesper-run/built && test \"$VESPER_CHANGED_FILES\" = app.go
  lint:
    - name: Lint
      run: echo first && echo boom-lint && exit 3
";
    let (c, _ws, _base, head) = gated_repo_with(&e, yaml).await;
    let params = PrGateRunJobParams {
        branch: BRANCH.into(),
        policy: parse_policy(
            &json!({"preset": "custom", "build": true, "tests": true, "lint": true}),
        ),
        ..PrGateRunJobParams::default()
    };
    let rep = e
        .runner
        .run_in_turn_pr_gates(&e.ctx, &c, Uuid::nil(), &params, ".")
        .await;
    assert_eq!(rep.head_sha, head);
    let by_id = |id: &str| rep.checks.iter().find(|c| c.id == id).unwrap().clone();
    assert_eq!(
        by_id(GATE_BUILD).status,
        STATUS_PASSED,
        "{:?}",
        by_id(GATE_BUILD)
    );
    assert_eq!(
        by_id(GATE_TESTS).status,
        STATUS_PASSED,
        "{:?}",
        by_id(GATE_TESTS)
    );
    let lint = by_id(GATE_LINT);
    assert_eq!(lint.status, STATUS_FAILED);
    assert_eq!(lint.summary, "Lint failed (boom-lint)");
    assert!(lint.detail.contains("first\nboom-lint"), "{lint:?}");
    assert_eq!(lint.subcommands[0].status, STATUS_FAILED);
    assert_eq!(rep.status, STATUS_FAILED);
    e.finish().await;
}

// The worker fails what it can't run, infers repository gates, and its
// stop cancels what's left.
#[tokio::test]
async fn worker_fails_bad_jobs_and_cancels_pending() {
    let Some(e) = setup().await else { return };
    let (c, _ws, _base, _head) = gated_repo(&e).await;
    let bogus = queue_job(&e, c.run.id, "run", json!({"draft": "yes"})).await;
    let infer = queue_job(&e, c.run.id, "infer", json!({})).await;
    let stop = e.runner.start_pr_gates_worker(&e.ctx, &c, ".").await;
    let (status, _, err) = settled_job(&e, bogus).await;
    assert_eq!(status, "failed");
    assert!(err.starts_with("invalid run params: "), "{err}");
    let (status, result, err) = settled_job(&e, infer).await;
    assert_eq!((status.as_str(), err.as_str()), ("completed", ""));
    let result = result.expect("an inference result");
    assert!(result.get("suggested_config").is_some(), "{result}");
    stop.stop().await;

    // A worker whose turn already ended claims nothing; its stop cancels.
    let pending = queue_job(&e, c.run.id, "run", json!({})).await;
    let ended = e.ctx.child();
    ended.cancel.cancel();
    e.runner
        .start_pr_gates_worker(&ended, &c, ".")
        .await
        .stop()
        .await;
    let (status, _, err) = settled_job(&e, pending).await;
    assert_eq!(
        (status.as_str(), err.as_str()),
        ("canceled", "parent turn ended")
    );
    e.finish().await;
}

// With the gates off, staging still guards internal gate storage and
// .vesper/gates.yaml edits.
#[tokio::test]
async fn off_preset_push_gates_guard_internal_storage() {
    let Some(e) = setup().await else { return };
    let (c, ws, base, head) = gated_repo(&e).await;
    sqlx::query(
        "INSERT INTO repository_push_policies (workspace_id, user_id, repo_url, gate_storage) VALUES ($1, $2, $3, 'internal')",
    )
    .bind(e.ws)
    .bind(e.me)
    .bind(REPO)
    .execute(&e.pool)
    .await
    .unwrap();
    let chat_id: Uuid =
        sqlx::query_scalar("SELECT id FROM chat_sessions WHERE current_run_id = $1")
            .bind(c.run.id)
            .fetch_one(&e.pool)
            .await
            .unwrap();
    let pr_id: Uuid = sqlx::query_scalar(
        "INSERT INTO push_requests (workspace_id, user_id, chat_id, agent_id, repo_url, branch, title, state)
         VALUES ($1, $2, $3, $4, $5, $6, 't', 'staging') RETURNING id",
    )
    .bind(e.ws)
    .bind(e.me)
    .bind(chat_id)
    .bind(c.run.agent_id)
    .bind(REPO)
    .bind(BRANCH)
    .fetch_one(&e.pool)
    .await
    .unwrap();
    let req = get_push_request(&e.pool, pr_id, e.ws, e.me)
        .await
        .unwrap()
        .unwrap();
    let gb = GitBase {
        ws,
        base: base.clone(),
    };
    let code = [CodeChange {
        path: "app.go".into(),
        status: "modified".into(),
        ..CodeChange::default()
    }];
    assert!(
        e.runner
            .evaluate_push_gates(
                &e.ctx, &c, &req, ".", "main", &base, &head, "", &code, false, &gb
            )
            .await
            .is_none(),
        "nothing to report for plain code changes"
    );
    let yaml = [CodeChange {
        path: ".vesper/gates.yaml".into(),
        status: "added".into(),
        ..CodeChange::default()
    }];
    let raw = e
        .runner
        .evaluate_push_gates(
            &e.ctx, &c, &req, ".", "main", &base, &head, "", &yaml, false, &gb,
        )
        .await
        .expect("a guard report");
    let rep: Report = serde_json::from_value(raw).unwrap();
    assert!(rep.config_modified);
    assert_eq!(rep.status, STATUS_FAILED);
    assert_eq!(rep.config_source, SOURCE_REPO_SETTINGS);
    assert_eq!(
        rep.checks[0].id,
        crate::prgates::config::GATE_STORAGE_POLICY
    );
    let raw = e
        .runner
        .evaluate_push_gates(
            &e.ctx, &c, &req, ".", "main", &base, &head, "", &code, true, &gb,
        )
        .await
        .expect("a workflow report");
    let rep: Report = serde_json::from_value(raw).unwrap();
    assert!(rep.workflows_modified);
    assert!(gate_report_blocks_auto_ship(Some(
        &serde_json::to_value(&rep).unwrap()
    )));
    e.finish().await;
}

// Failed staged gates plan a bounded remediation turn; the attempt counts
// the consecutive remediation turns before it, up to the persona's cap.
#[tokio::test]
async fn remediation_plan_counts_attempts_up_to_the_cap() {
    let Some(e) = setup().await else { return };
    let (c, _ws, _base, _head) = gated_repo(&e).await;
    let persona: Uuid = sqlx::query_scalar(
        "INSERT INTO personas (workspace_id, user_id, name, pr_gates) VALUES ($1, $2, 'Judy', $3) RETURNING id",
    )
    .bind(e.ws)
    .bind(e.me)
    .bind(json!({"preset": "standard"}))
    .fetch_one(&e.pool)
    .await
    .unwrap();
    let chat: ChatSession = sqlx::query_as("SELECT * FROM chat_sessions WHERE current_run_id = $1")
        .bind(c.run.id)
        .fetch_one(&e.pool)
        .await
        .unwrap();
    let failed = Report {
        status: STATUS_FAILED.into(),
        failed_count: 1,
        checks: vec![GateResult {
            id: GATE_LINT.into(),
            name: "Lint & format clean".into(),
            status: STATUS_FAILED.into(),
            summary: "lint failed".into(),
            ..GateResult::default()
        }],
        ..Report::default()
    };
    let pr: PushRequest = sqlx::query_as(
        "INSERT INTO push_requests (workspace_id, user_id, chat_id, agent_id, persona_id, repo_url, branch, title, state, gate_report)
         VALUES ($1, $2, $3, $4, $5, $6, $7, 'Fix', 'pending', $8) RETURNING *",
    )
    .bind(e.ws)
    .bind(e.me)
    .bind(chat.id)
    .bind(c.run.agent_id)
    .bind(persona)
    .bind(REPO)
    .bind(BRANCH)
    .bind(serde_json::to_value(&failed).unwrap())
    .fetch_one(&e.pool)
    .await
    .unwrap();

    let mut conn = e.pool.acquire().await.unwrap();
    let turn = start_turn(&mut *conn, c.run.id, "comment", "hi", None)
        .await
        .unwrap()
        .unwrap();
    let plan = plan_pr_gate_remediation(&mut conn, &chat, &c.run, &turn, std::slice::from_ref(&pr))
        .await
        .unwrap()
        .expect("a remediation turn");
    assert_eq!((plan.attempt, plan.max_attempts), (1, 2));
    assert!(plan.prompt.contains("attempt 1 of 2") && plan.prompt.contains("lint failed"));
    assert!(
        plan_pr_gate_remediation(&mut conn, &chat, &c.run, &turn, &[])
            .await
            .unwrap()
            .is_none()
    );

    let mut last = turn;
    for _ in 0..2 {
        last = start_turn(
            &mut *conn,
            c.run.id,
            TRIGGER_PR_GATE_REMEDIATION,
            "fix",
            None,
        )
        .await
        .unwrap()
        .unwrap();
    }
    assert_eq!(
        e.runner
            .consecutive_pr_gate_remediations(&e.ctx, c.run.id, last.seq)
            .await
            .unwrap(),
        2
    );
    assert!(
        plan_pr_gate_remediation(&mut conn, &chat, &c.run, &last, std::slice::from_ref(&pr))
            .await
            .unwrap()
            .is_none(),
        "the third attempt is over the cap of 2"
    );
    let mut tampered = pr;
    let mut rep = failed;
    rep.config_modified = true;
    tampered.gate_report = Some(serde_json::to_value(&rep).unwrap());
    let first = start_turn(&mut *conn, c.run.id, "comment", "again", None)
        .await
        .unwrap()
        .unwrap();
    assert!(
        plan_pr_gate_remediation(&mut conn, &chat, &c.run, &first, &[tampered])
            .await
            .unwrap()
            .is_none(),
        "a gates.yaml change never auto-remediates"
    );
    drop(conn);
    e.finish().await;
}

#[test]
fn rfc3339_nano_trims_trailing_zeros_like_go() {
    use chrono::TimeZone;
    let at = |nanos: u32| {
        Utc.with_ymd_and_hms(2026, 1, 2, 3, 4, 5).unwrap()
            + chrono::Duration::nanoseconds(nanos as i64)
    };
    assert_eq!(rfc3339_nano(at(0)), "2026-01-02T03:04:05Z");
    assert_eq!(rfc3339_nano(at(500_000_000)), "2026-01-02T03:04:05.5Z");
    assert_eq!(rfc3339_nano(at(123_456_000)), "2026-01-02T03:04:05.123456Z");
    assert_eq!(rfc3339_nano(at(1)), "2026-01-02T03:04:05.000000001Z");
}

#[test]
fn decode_job_params_treats_null_as_default() {
    let p: PrGateInferJobParams = decode_job_params(&serde_json::Value::Null).unwrap();
    assert!(p.directory.is_empty());
    let p: PrGateInferJobParams = decode_job_params(&json!({"directory": "d"})).unwrap();
    assert_eq!(p.directory, "d");
    assert!(decode_job_params::<PrGateInferJobParams>(&json!("x")).is_err());
}

// With no repository settings and no gates.yaml, the tests gate runs the
// command inferred from the repository (here `make test`) instead of
// passing as skipped.
#[tokio::test]
async fn tests_gate_runs_the_inferred_command() {
    let Some(e) = setup().await else { return };
    let (c, _ws, _base, head) =
        repo_with_files(&e, &[("Makefile", "test:\n\t@echo made-test-ok\n")]).await;
    let policy = json!({"preset": "custom", "tests": true});
    let job = queue_job(
        &e,
        c.run.id,
        "run",
        json!({"repository": REPO, "directory": ".", "branch": BRANCH, "policy": policy, "user_id": e.me.to_string()}),
    )
    .await;
    let stop = e.runner.start_pr_gates_worker(&e.ctx, &c, ".").await;
    let (status, result, err) = settled_job(&e, job).await;
    stop.stop().await;
    assert_eq!(status, "completed", "{err}");
    let rep: Report = serde_json::from_value(result.unwrap()).unwrap();
    assert_eq!(rep.head_sha, head);
    let tests = rep.checks.iter().find(|c| c.id == GATE_TESTS).unwrap();
    assert_eq!(tests.status, STATUS_PASSED, "{tests:?}");
    assert!(
        tests.summary.contains("Make test") || tests.detail.contains("made-test-ok"),
        "{tests:?}"
    );
    e.finish().await;
}

// Even when the speaking persona has PR gates turned off, a Space's floor
// policy still enforces staging gates and drives bounded auto-remediation.
#[tokio::test]
async fn space_pr_gates_enforce_floor_when_persona_gates_are_off() {
    let Some(e) = setup().await else { return };
    let (c, ws, base, head) = gated_repo(&e).await;
    let space_id: Uuid = sqlx::query_scalar(
        "INSERT INTO chat_spaces (workspace_id, user_id, name, color, pr_gates)
         VALUES ($1, $2, 'Gated Space', 'blue', $3) RETURNING id",
    )
    .bind(e.ws)
    .bind(e.me)
    .bind(json!({"preset": "fast"}))
    .fetch_one(&e.pool)
    .await
    .unwrap();
    let persona_id: Uuid = sqlx::query_scalar(
        "INSERT INTO personas (workspace_id, user_id, name, pr_gates)
         VALUES ($1, $2, 'Iris', '{}'::jsonb) RETURNING id",
    )
    .bind(e.ws)
    .bind(e.me)
    .fetch_one(&e.pool)
    .await
    .unwrap();
    let chat: ChatSession = sqlx::query_as(
        "UPDATE chat_sessions SET space_id = $1, persona_id = $2 WHERE current_run_id = $3 RETURNING *",
    )
    .bind(space_id)
    .bind(persona_id)
    .bind(c.run.id)
    .fetch_one(&e.pool)
    .await
    .unwrap();

    let pr_id: Uuid = sqlx::query_scalar(
        "INSERT INTO push_requests (workspace_id, user_id, chat_id, agent_id, persona_id, repo_url, branch, title, body, state)
         VALUES ($1, $2, $3, $4, $5, $6, $7, 'Fix it', 'no sections', 'staging') RETURNING id",
    )
    .bind(e.ws)
    .bind(e.me)
    .bind(chat.id)
    .bind(c.run.agent_id)
    .bind(persona_id)
    .bind(REPO)
    .bind(BRANCH)
    .fetch_one(&e.pool)
    .await
    .unwrap();
    let req = get_push_request(&e.pool, pr_id, e.ws, e.me)
        .await
        .unwrap()
        .unwrap();
    let gb = GitBase {
        ws,
        base: base.clone(),
    };
    let code = [CodeChange {
        path: "app.go".into(),
        status: "modified".into(),
        ..CodeChange::default()
    }];
    let raw = e
        .runner
        .evaluate_push_gates(
            &e.ctx, &c, &req, ".", "main", &base, &head, "", &code, false, &gb,
        )
        .await
        .expect("Space floor must evaluate gates even when persona gates are off");
    let rep: Report = serde_json::from_value(raw).unwrap();
    assert_eq!(rep.preset, "fast");
    assert_eq!(
        rep.status, STATUS_FAILED,
        "missing PR body sections should fail fast gate"
    );

    let mut pending_pr = req;
    pending_pr.state = "pending".into();
    pending_pr.gate_report = Some(serde_json::to_value(&rep).unwrap());
    let mut conn = e.pool.acquire().await.unwrap();
    let turn = start_turn(&mut *conn, c.run.id, "comment", "hi", None)
        .await
        .unwrap()
        .unwrap();
    let plan = plan_pr_gate_remediation(
        &mut conn,
        &chat,
        &c.run,
        &turn,
        std::slice::from_ref(&pending_pr),
    )
    .await
    .unwrap()
    .expect("Space floor auto-remediation must run when persona gates are off");
    assert_eq!((plan.attempt, plan.max_attempts), (1, 2));
    drop(conn);
    e.finish().await;
}

// Rust commands across build (server + macOS/iOS FFI), lint, and tests must
// never overlap in the same microVM, while build still completes before tests.
#[tokio::test]
async fn same_lane_rust_commands_do_not_overlap_across_build_lint_and_tests() {
    let Some(e) = setup().await else { return };
    let yaml = r#"version: 1
commands:
  build:
    - name: Rust server build
      run: |
        # make build-rust-server
        mkdir -p .vesper-run
        mkdir .vesper-run/rust-lock || { echo CONCURRENT_RUST_OVERLAP; exit 42; }
        trap 'rmdir .vesper-run/rust-lock 2>/dev/null || true' EXIT
        sleep 0.15
        touch .vesper-run/rust-built
    - name: macOS Swift build
      run: |
        # scripts/mac-rust-ffi.sh && mac make -C macos build
        mkdir -p .vesper-run
        mkdir .vesper-run/rust-lock || { echo CONCURRENT_RUST_OVERLAP; exit 42; }
        trap 'rmdir .vesper-run/rust-lock 2>/dev/null || true' EXIT
        sleep 0.15
    - name: iOS Simulator build
      run: |
        # scripts/mac-rust-ffi.sh && mac make build-ios
        mkdir -p .vesper-run
        mkdir .vesper-run/rust-lock || { echo CONCURRENT_RUST_OVERLAP; exit 42; }
        trap 'rmdir .vesper-run/rust-lock 2>/dev/null || true' EXIT
        sleep 0.15
  lint:
    - name: Rust fmt & clippy
      run: |
        # make lint-rust
        mkdir -p .vesper-run
        mkdir .vesper-run/rust-lock || { echo CONCURRENT_RUST_OVERLAP; exit 42; }
        trap 'rmdir .vesper-run/rust-lock 2>/dev/null || true' EXIT
        sleep 0.15
    - name: Fast non-Rust lint
      run: echo ok
  tests:
    - name: Rust tests
      run: |
        # make test-rust
        mkdir -p .vesper-run
        mkdir .vesper-run/rust-lock || { echo CONCURRENT_RUST_OVERLAP; exit 42; }
        trap 'rmdir .vesper-run/rust-lock 2>/dev/null || true' EXIT
        test -f .vesper-run/rust-built
        sleep 0.15
"#;
    let (c, _ws, _base, head) = gated_repo_with(&e, yaml).await;
    let params = PrGateRunJobParams {
        branch: BRANCH.into(),
        policy: parse_policy(
            &json!({"preset": "custom", "build": true, "lint": true, "tests": true}),
        ),
        ..PrGateRunJobParams::default()
    };
    let rep = e
        .runner
        .run_in_turn_pr_gates(&e.ctx, &c, Uuid::nil(), &params, ".")
        .await;
    assert_eq!(rep.head_sha, head);
    for id in [GATE_BUILD, GATE_LINT, GATE_TESTS] {
        let ch = rep.checks.iter().find(|c| c.id == id).unwrap();
        assert_eq!(ch.status, STATUS_PASSED, "{id} failed: {ch:?}");
    }
    assert_eq!(rep.status, STATUS_PASSED, "{rep:?}");
    e.finish().await;
}

// Seeded v2 fault classification separates genuine code failures (OUTCOME_FAIL,
// auto-remediable) from environment/resource errors (OUTCOME_ERROR,
// VERDICT_INCONCLUSIVE, never auto-remediated), retries OOM once with
// CARGO_BUILD_JOBS=1, and preserves both output tail and OOM details.
#[tokio::test]
async fn seeded_fault_classification_distinguishes_code_failures_from_infra_errors_and_retries_oom()
{
    use crate::prgates::eval::{VERDICT_FAILED, VERDICT_INCONCLUSIVE, VERDICT_PASSED};

    let Some(e) = setup().await else { return };
    let (c, _ws, _base, _head) = gated_repo(&e).await;

    sqlx::query(
        "INSERT INTO repository_push_policies (workspace_id, user_id, repo_url, gate_config)
         VALUES ($1, $2, $3, '{}'::jsonb)",
    )
    .bind(e.ws)
    .bind(e.me)
    .bind(REPO)
    .execute(&e.pool)
    .await
    .unwrap();

    let run_with_cfg = |gate_id: &'static str, cfg: Value| {
        let e_pool = e.pool.clone();
        let me = e.me;
        let runner = Arc::clone(&e.runner);
        let ctx = e.ctx.clone();
        let c_clone = c.clone();
        async move {
            sqlx::query(
                "UPDATE repository_push_policies SET gate_config = $1 WHERE user_id = $2 AND repo_url = $3",
            )
            .bind(cfg)
            .bind(me)
            .bind(REPO)
            .execute(&e_pool)
            .await
            .unwrap();
            let pol_json = match gate_id {
                GATE_LINT => json!({"preset": "custom", "lint": true}),
                _ => json!({"preset": "custom", "tests": true}),
            };
            let params = PrGateRunJobParams {
                repository: REPO.into(),
                branch: BRANCH.into(),
                policy: parse_policy(&pol_json),
                user_id: me.to_string(),
                ..PrGateRunJobParams::default()
            };
            runner
                .run_in_turn_pr_gates(&ctx, &c_clone, me, &params, ".")
                .await
        }
    };

    // 1. Code failures: exit 1 (fmt), exit 101 (rustc/clippy diagnostic), exit 100 (test failure).
    for (label, gate_id, script, expected_code) in [
        (
            "fmt error",
            GATE_LINT,
            "echo 'Diff in src/lib.rs:12' && exit 1",
            1,
        ),
        (
            "clippy diagnostic",
            GATE_LINT,
            "echo 'error: unneeded return statement' >&2 && exit 101",
            101,
        ),
        (
            "unit test assertion",
            GATE_TESTS,
            "echo 'test engine::it_works ... FAILED' && exit 100",
            100,
        ),
    ] {
        let cat_key = if gate_id == GATE_LINT {
            "lint"
        } else {
            "tests"
        };
        let rep = run_with_cfg(
            gate_id,
            json!({
                "version": 1,
                "commands": {
                    cat_key: [{"name": label, "run": script}]
                }
            }),
        )
        .await;
        assert_eq!(rep.status, STATUS_FAILED, "{label}: {rep:?}");
        assert_eq!(rep.verdict, VERDICT_FAILED, "{label}: {rep:?}");
        assert_eq!(rep.failed_count, 1, "{label}: {rep:?}");
        assert_eq!(rep.error_count, 0, "{label}: {rep:?}");
        assert!(
            can_auto_remediate(&rep),
            "{label} should auto-remediate: {rep:?}"
        );
        let ch = rep.checks.iter().find(|g| g.id == gate_id).unwrap();
        assert_eq!(ch.outcome, OUTCOME_FAIL, "{label}: {ch:?}");
        assert_eq!(ch.cause_code, "code_failure", "{label}: {ch:?}");
        assert_eq!(ch.exit_code, Some(expected_code), "{label}: {ch:?}");
        assert!(!ch.retried, "{label} must not retry code failures");
    }

    // 2. Missing tool (exit 127) -> OUTCOME_ERROR, missing_tool, inconclusive, no retry.
    let rep = run_with_cfg(
        GATE_LINT,
        json!({
            "version": 1,
            "commands": {
                "lint": [{"name": "Missing linter", "run": "echo 'cargo-foo: command not found' >&2; exit 127"}]
            }
        }),
    )
    .await;
    assert_eq!(rep.verdict, VERDICT_INCONCLUSIVE, "{rep:?}");
    assert_eq!((rep.failed_count, rep.error_count), (0, 1), "{rep:?}");
    assert!(!can_auto_remediate(&rep), "{rep:?}");
    let ch = rep.checks.iter().find(|g| g.id == GATE_LINT).unwrap();
    assert_eq!(ch.outcome, OUTCOME_ERROR);
    assert_eq!(ch.cause_code, "missing_tool");
    assert_eq!(ch.exit_code, Some(127));
    assert!(!ch.retried);

    // 3. OOM kill on multi-job lint build that succeeds on automatic 1-job retry.
    let rep = run_with_cfg(
        GATE_LINT,
        json!({
            "version": 1,
            "commands": {
                "lint": [{
                    "name": "Clippy OOM then pass",
                    "run": "if [ \"${CARGO_BUILD_JOBS:-}\" != \"1\" ]; then echo \"out of memory: killed at the 8 GiB memory limit\" >&2; exit 137; fi; echo ok"
                }]
            }
        }),
    )
    .await;
    assert_eq!(rep.status, STATUS_PASSED, "{rep:?}");
    assert_eq!(rep.verdict, VERDICT_PASSED, "{rep:?}");
    assert_eq!((rep.failed_count, rep.error_count), (0, 0));
    let ch = rep.checks.iter().find(|g| g.id == GATE_LINT).unwrap();
    assert_eq!(ch.outcome, OUTCOME_PASS);
    assert!(ch.retried, "expected automatic retry: {ch:?}");
    assert!(ch.subcommands[0].retried);

    // 4. Persistent OOM -> OUTCOME_ERROR, oom_or_signal, retried == true, preserves output + OOM.
    let rep = run_with_cfg(
        GATE_LINT,
        json!({
            "version": 1,
            "commands": {
                "lint": [{
                    "name": "Persistent OOM",
                    "run": "echo \"Compiling big-crate\"; echo \"out of memory: killed at the 8 GiB memory limit\" >&2; exit 137"
                }]
            }
        }),
    )
    .await;
    assert_eq!(rep.verdict, VERDICT_INCONCLUSIVE, "{rep:?}");
    assert_eq!((rep.failed_count, rep.error_count), (0, 1));
    assert!(!can_auto_remediate(&rep));
    let ch = rep.checks.iter().find(|g| g.id == GATE_LINT).unwrap();
    assert_eq!(ch.outcome, OUTCOME_ERROR);
    assert_eq!(ch.cause_code, "oom_or_signal");
    assert!(ch.retried);
    assert!(
        ch.detail.contains("Compiling big-crate") && ch.detail.contains("out of memory"),
        "detail must preserve both compiler output and OOM diagnostics: {:?}",
        ch.detail
    );

    // 5. Timeout (timeout_seconds: 1 with sleep 10) -> OUTCOME_ERROR, timeout, timed_out == true.
    let rep = run_with_cfg(
        GATE_TESTS,
        json!({
            "version": 1,
            "commands": {
                "tests": [{
                    "name": "Hung test",
                    "run": "echo starting-hung-test && sleep 10",
                    "timeout_seconds": 1
                }]
            }
        }),
    )
    .await;
    assert_eq!(rep.verdict, VERDICT_INCONCLUSIVE, "{rep:?}");
    assert_eq!((rep.failed_count, rep.error_count), (0, 1));
    assert!(!can_auto_remediate(&rep));
    let ch = rep.checks.iter().find(|g| g.id == GATE_TESTS).unwrap();
    assert_eq!(ch.outcome, OUTCOME_ERROR);
    assert_eq!(ch.cause_code, "timeout");
    assert!(ch.timed_out, "{ch:?}");
    assert!(ch.retried, "{ch:?}");

    e.finish().await;
}

// A version: 2 manifest defers `where: ci` checks without running a local shell
// and fails `needs: [mac]` checks fast (<2s) with OUTCOME_ERROR / probe_failed
// when VESPER_MACOS is not enabled.
#[tokio::test]
async fn v2_manifest_probes_unmet_mac_need_fast_and_defers_ci_only_checks() {
    use crate::prgates::eval::{VERDICT_INCONCLUSIVE, VERDICT_PASSED};

    let Some(e) = setup().await else { return };
    let v2_ci_yaml = r#"version: 2
checks:
  - id: linux-build
    gate: build
    needs: [linux]
    run: echo linux-build-ok
  - id: browser-e2e
    gate: tests
    where: ci
    ci_job: playwright-e2e
    run: touch .vesper-run/ci-ran-locally && exit 99
"#;
    let (c, ws, _base, _head) = gated_repo_with(&e, v2_ci_yaml).await;
    let params = PrGateRunJobParams {
        repository: REPO.into(),
        branch: BRANCH.into(),
        policy: parse_policy(
            &json!({"preset": "custom", "clean_worktree": true, "build": true, "tests": true}),
        ),
        user_id: e.me.to_string(),
        ..PrGateRunJobParams::default()
    };
    let rep = e
        .runner
        .run_in_turn_pr_gates(&e.ctx, &c, e.me, &params, ".")
        .await;
    assert_eq!(rep.status, STATUS_PASSED, "{rep:?}");
    assert_eq!(rep.verdict, VERDICT_PASSED, "{rep:?}");
    assert_eq!(rep.deferred_count, 1, "{rep:?}");
    assert!(
        !ws.join(".vesper-run/ci-ran-locally").exists(),
        "where: ci check must never execute locally"
    );
    let tests_ch = rep.checks.iter().find(|g| g.id == GATE_TESTS).unwrap();
    assert_eq!(tests_ch.status, STATUS_SKIPPED);
    assert_eq!(tests_ch.outcome, OUTCOME_DEFERRED);
    assert_eq!(tests_ch.subcommands[0].outcome, OUTCOME_DEFERRED);
    assert_eq!(tests_ch.subcommands[0].command, "ci: playwright-e2e");

    // Now enforce a v2 `needs: [mac]` check alongside a sibling `linux-rust`
    // check when VESPER_MACOS is unset: the unmet `mac` capability probe must
    // fail fast with OUTCOME_ERROR (`probe_failed`) WITHOUT cancelling the
    // healthy sibling `linux-rust` lane, and subsequent `mac` checks in the
    // same lane must also resolve to `probe_failed` rather than staying pending.
    let mac_cfg = crate::prgates::config::parse_yaml(
        br#"version: 2
checks:
  - id: linux-rust-build
    gate: build
    pool: linux-rust
    run: mkdir -p .vesper-run && sleep 0.15 && echo ok > .vesper-run/linux-sibling-ran
  - id: mac-swift-build
    gate: build
    pool: mac
    needs: [mac]
    run: touch .vesper-run/mac-fake-green && exit 0
  - id: mac-ios-build
    gate: build
    pool: mac
    needs: [mac]
    run: touch .vesper-run/mac-fake-green && exit 0
"#,
    )
    .unwrap();
    sqlx::query(
        "INSERT INTO repository_push_policies (workspace_id, user_id, repo_url, gate_config)
         VALUES ($1, $2, $3, $4)",
    )
    .bind(e.ws)
    .bind(e.me)
    .bind(REPO)
    .bind(serde_json::to_value(&mac_cfg).unwrap())
    .execute(&e.pool)
    .await
    .unwrap();

    let started = Instant::now();
    let mac_params = PrGateRunJobParams {
        repository: REPO.into(),
        branch: BRANCH.into(),
        policy: parse_policy(&json!({"preset": "custom", "build": true})),
        user_id: e.me.to_string(),
        ..PrGateRunJobParams::default()
    };
    let mac_rep = e
        .runner
        .run_in_turn_pr_gates(&e.ctx, &c, e.me, &mac_params, ".")
        .await;
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "unmet mac capability probe took {:?} (>= 2s)",
        started.elapsed()
    );
    assert!(
        !ws.join(".vesper-run/mac-fake-green").exists(),
        "unmet mac check must not execute cmd.run"
    );
    assert!(
        ws.join(".vesper-run/linux-sibling-ran").exists(),
        "healthy linux-rust sibling lane must still run when mac probe fails"
    );
    assert_eq!(mac_rep.verdict, VERDICT_INCONCLUSIVE, "{mac_rep:?}");
    assert_eq!((mac_rep.failed_count, mac_rep.error_count), (0, 1));
    assert!(!can_auto_remediate(&mac_rep));
    let build_ch = mac_rep.checks.iter().find(|g| g.id == GATE_BUILD).unwrap();
    assert_eq!(build_ch.outcome, OUTCOME_ERROR);
    assert_eq!(build_ch.cause_code, "probe_failed");
    assert_eq!(build_ch.subcommands.len(), 3, "{build_ch:?}");
    assert_eq!(build_ch.subcommands[0].status, STATUS_PASSED);
    assert_eq!(build_ch.subcommands[0].outcome, OUTCOME_PASS);
    assert_eq!(build_ch.subcommands[1].outcome, OUTCOME_ERROR);
    assert_eq!(build_ch.subcommands[1].cause_code, "probe_failed");
    assert_eq!(build_ch.subcommands[2].outcome, OUTCOME_ERROR);
    assert_eq!(build_ch.subcommands[2].cause_code, "probe_failed");

    e.finish().await;
}

// Passing hermetic checks persist in Postgres `pr_gate_results` keyed by
// filtered git input tree hash (excluding `skip_if_only` globs), surviving
// runner restarts across doc-only edits and invalidating when code changes.
#[tokio::test]
async fn persistent_pr_gate_results_survive_runner_restart_and_ignore_skipped_doc_edits() {
    use crate::prgates::eval::VERDICT_PASSED;

    let Some(e) = setup().await else { return };
    let v2_yaml = r#"version: 2
paths:
  docs-only:
    - "docs/**"
    - "*.md"
checks:
  - id: rust-tests
    gate: tests
    pool: linux-rust
    skip_if_only:
      - docs-only
    run: mkdir -p .vesper-run && echo ran >> .vesper-run/exec-log
"#;
    let (c, ws, _base, _head1) = repo_with_files(
        &e,
        &[
            (".vesper/gates.yaml", v2_yaml),
            ("src/lib.rs", "pub fn val() -> i32 { 1 }\n"),
            ("docs/notes.md", "# Notes\n"),
        ],
    )
    .await;
    std::fs::write(ws.join("src/lib.rs"), "pub fn val() -> i32 { 2 }\n").unwrap();
    git(&ws, &["add", "src/lib.rs"]);
    git(&ws, &["commit", "-qm", "update src/lib.rs"]);

    let params = PrGateRunJobParams {
        repository: REPO.into(),
        branch: BRANCH.into(),
        policy: parse_policy(&json!({"preset": "custom", "clean_worktree": true, "tests": true})),
        user_id: e.me.to_string(),
        ..PrGateRunJobParams::default()
    };

    // Runner #1 executes the check and writes to Postgres `pr_gate_results`.
    let r1 = Runner::new(
        e.runner.cfg.clone(),
        e.pool.clone(),
        Arc::clone(&e.runner.backend),
    );
    let rep1 = r1
        .run_in_turn_pr_gates(&e.ctx, &c, e.me, &params, ".")
        .await;
    assert_eq!(rep1.verdict, VERDICT_PASSED, "{rep1:?}");
    let exec_count = || -> usize {
        std::fs::read_to_string(ws.join(".vesper-run/exec-log"))
            .unwrap_or_default()
            .lines()
            .count()
    };
    assert_eq!(exec_count(), 1);
    let stored_rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM pr_gate_results")
        .fetch_one(&e.pool)
        .await
        .unwrap();
    assert_eq!(stored_rows, 1);

    // New commit editing `docs/notes.md` (which matches `skip_if_only: [docs-only]`,
    // while the branch as a whole still modifies `src/lib.rs` relative to `main`).
    std::fs::write(ws.join("docs/notes.md"), "# Notes\nUpdated docs.\n").unwrap();
    git(&ws, &["add", "docs/notes.md"]);
    git(&ws, &["commit", "-qm", "edit docs"]);

    // Brand-new Runner #2 with empty in-memory caches reuses the Postgres verdict!
    let r2 = Runner::new(
        e.runner.cfg.clone(),
        e.pool.clone(),
        Arc::clone(&e.runner.backend),
    );
    let c2 = r2.load(c.run.id).await.unwrap();
    assert!(c2.pr_gate_cache.is_none());
    let rep2 = r2
        .run_in_turn_pr_gates(&e.ctx, &c2, e.me, &params, ".")
        .await;
    assert_eq!(rep2.verdict, VERDICT_PASSED, "{rep2:?}");
    let tests2 = rep2.checks.iter().find(|g| g.id == GATE_TESTS).unwrap();
    assert!(tests2.reused, "expected Postgres cache hit: {tests2:?}");
    assert_eq!(
        exec_count(),
        1,
        "shell command must not re-run on skipped doc edit"
    );

    // Modifying `src/lib.rs` changes the filtered input tree hash and re-executes.
    std::fs::write(ws.join("src/lib.rs"), "pub fn val() -> i32 { 3 }\n").unwrap();
    git(&ws, &["add", "src/lib.rs"]);
    git(&ws, &["commit", "-qm", "edit src/lib.rs again"]);

    let rep3 = r2
        .run_in_turn_pr_gates(&e.ctx, &c2, e.me, &params, ".")
        .await;
    assert_eq!(rep3.verdict, VERDICT_PASSED, "{rep3:?}");
    let tests3 = rep3.checks.iter().find(|g| g.id == GATE_TESTS).unwrap();
    assert!(
        !tests3.reused,
        "expected re-execution on code edit: {tests3:?}"
    );
    assert_eq!(exec_count(), 2);

    e.finish().await;
}

// Tier 1 `base_is_current` blocks a work branch when `origin/main` advances
// ahead of the fork point, and passes once `origin/main` is merged in.
#[tokio::test]
async fn tier1_base_is_current_blocks_branch_behind_origin_main() {
    use crate::prgates::eval::{VERDICT_FAILED, VERDICT_PASSED};

    let Some(e) = setup().await else { return };
    let (c, ws, _base, _head) = gated_repo(&e).await;

    let origin_dir = std::env::temp_dir().join(format!("vesper-gate-origin-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&origin_dir).unwrap();
    git(&origin_dir, &["init", "-q", "--bare", "-b", "main"]);
    git(
        &ws,
        &["remote", "add", "origin", origin_dir.to_str().unwrap()],
    );
    git(&ws, &["push", "-q", "origin", "main:main"]);

    // Advance `main` on `origin` by one commit after `feat/gate-check` forked.
    git(&ws, &["checkout", "-q", "main"]);
    std::fs::write(ws.join("upstream.txt"), "new upstream commit\n").unwrap();
    git(&ws, &["add", "upstream.txt"]);
    git(&ws, &["commit", "-qm", "advance main"]);
    git(&ws, &["push", "-q", "origin", "main:main"]);
    git(&ws, &["fetch", "-q", "origin"]);
    git(
        &ws,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ],
    );
    git(&ws, &["checkout", "-q", BRANCH]);

    let params = PrGateRunJobParams {
        repository: REPO.into(),
        branch: BRANCH.into(),
        policy: parse_policy(&json!({"preset": "custom", "clean_worktree": true, "tests": true})),
        user_id: e.me.to_string(),
        ..PrGateRunJobParams::default()
    };

    let rep = e
        .runner
        .run_in_turn_pr_gates(&e.ctx, &c, e.me, &params, ".")
        .await;
    assert!(rep.base_not_current, "{rep:?}");
    assert_eq!(rep.status, STATUS_FAILED, "{rep:?}");
    assert_eq!(rep.verdict, VERDICT_FAILED, "{rep:?}");
    let bic = rep
        .checks
        .iter()
        .find(|g| g.id == GATE_BASE_IS_CURRENT)
        .expect("base_is_current check");
    assert_eq!(bic.status, STATUS_FAILED);
    assert_eq!(bic.outcome, OUTCOME_FAIL);
    assert_eq!(bic.cause_code, "stale_base");

    // Merging `origin/main` brings the branch current and clears `base_is_current`.
    git(&ws, &["merge", "--no-edit", "-q", "origin/main"]);
    let rep2 = e
        .runner
        .run_in_turn_pr_gates(&e.ctx, &c, e.me, &params, ".")
        .await;
    assert!(!rep2.base_not_current, "{rep2:?}");
    assert!(rep2.checks.iter().all(|g| g.id != GATE_BASE_IS_CURRENT));
    assert_eq!(rep2.status, STATUS_PASSED, "{rep2:?}");
    assert_eq!(rep2.verdict, VERDICT_PASSED, "{rep2:?}");

    let _ = std::fs::remove_dir_all(&origin_dir);
    e.finish().await;
}

#[tokio::test]
async fn execute_pr_gate_job_for_node_runs_checked_in_gates_yaml() {
    let Some(e) = setup().await else { return };
    let yaml = "version: 1
commands:
  lint:
    - name: Echo Lint
      run: echo lint-passed
";
    let (c, _ws, _base, head) = gated_repo_with(&e, yaml).await;
    let params = json!({
        "branch": BRANCH,
        "policy": {"preset": "custom", "lint": true},
    });
    let cache = Arc::new(PrGateTier2Cache::default());
    let val = e
        .runner
        .execute_pr_gate_job_for_node(&e.ctx.cancel, c.run.id, "run", &params, Some(cache), None)
        .await
        .expect("execute_pr_gate_job_for_node");
    let rep: Report = serde_json::from_value(val).expect("Report JSON");
    assert_eq!(rep.head_sha, head);
    assert_eq!(rep.status, STATUS_PASSED, "{rep:?}");
    let lint = rep
        .checks
        .iter()
        .find(|g| g.id == GATE_LINT)
        .expect("lint gate check");
    assert_eq!(lint.status, STATUS_PASSED);
    e.finish().await;
}

// The Node Link gate job's commands see the test services' env when the
// executor hands it the turn's environment, and don't without one.
#[tokio::test]
async fn execute_pr_gate_job_for_node_passes_the_turn_environment_to_gate_commands() {
    let Some(e) = setup().await else { return };
    let yaml = "version: 1
commands:
  lint:
    - name: Sees Database
      run: test \"$TEST_DATABASE_URL\" = postgres://x
";
    let (c, _ws, _base, _head) = gated_repo_with(&e, yaml).await;
    let params = json!({
        "branch": BRANCH,
        "policy": {"preset": "custom", "lint": true},
    });
    let lint_status = |val: Value| {
        let rep: Report = serde_json::from_value(val).expect("Report JSON");
        rep.checks
            .iter()
            .find(|g| g.id == GATE_LINT)
            .expect("lint gate check")
            .status
            .clone()
    };
    // Without the environment first: a passing command is cached per head.
    let without = e
        .runner
        .execute_pr_gate_job_for_node(&e.ctx.cancel, c.run.id, "run", &params, None, None)
        .await
        .expect("without env");
    assert_ne!(lint_status(without), STATUS_PASSED);
    let te = crate::engine::services::TurnEnvironment::ready_for_test(HashMap::from([(
        "TEST_DATABASE_URL".to_string(),
        "postgres://x".to_string(),
    )]));
    let with = e
        .runner
        .execute_pr_gate_job_for_node(&e.ctx.cancel, c.run.id, "run", &params, None, Some(te))
        .await
        .expect("with env");
    assert_eq!(lint_status(with), STATUS_PASSED);
    e.finish().await;
}

// Vesper's own per-turn rule files never count as uncommitted work, but
// anything else under `.agents/` does.
#[test]
fn generated_rules_files_are_recognized() {
    for p in [".agents/rules/vesper-01.md", ".agents/rules/vesper-06.md"] {
        assert!(is_generated_rules_file(p), "{p}");
    }
    for p in [
        ".agents/rules/vesper-.md",
        ".agents/rules/vesper-01.txt",
        ".agents/rules/vesper-notes.md",
        ".agents/rules/team.md",
        ".agents/skills/vesper-01.md",
        "src/.agents/rules/vesper-01.md",
    ] {
        assert!(!is_generated_rules_file(p), "{p}");
    }
}
