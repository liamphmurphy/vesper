//! The runner's collaborators that `vesper-runner` leaves as `Option<Arc<dyn
//! Trait>>` stand-ins, backed by the ported domain crates. Every place that
//! builds a [`Runner`] (`vesper app`'s host-local fake, bwrap and microVM
//! runners) calls [`wire_runner_collaborators`] so they cannot drift.

#[allow(unused_imports)]
pub use crate::app_wiring::*;

use std::collections::HashMap;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_dev::prgates_extra::{unwired, yaml_preview};
use vesper_dev::pushreq::{self, GitHub, PullRequest, PushReqError};
use vesper_dev::skillproposals;
use vesper_runner::engine::codegraph_worker::{
    CallersQuery as RunnerCallersQuery, CodeGraphIndex as RunnerCodeGraphIndex,
    SymbolsQuery as RunnerSymbolsQuery,
};
use vesper_runner::engine::execution::Ctx;
use vesper_runner::engine::microvm_git::{
    MAX_HOST_BUNDLE_BYTES, copy_guest_file_to_host, run_host_push_bundle,
};
use vesper_runner::engine::pr_gates::{
    DraftBackupRequest, DraftPr, DraftPrBackup, PrGateCodeGraph, PrGateCodeGraphIndex,
};
use vesper_runner::engine::push_staging::{
    BUNDLE_MARKER, GitHubPullRequest, PushGitHub, STAGED_MARKER, STAGING_PREFIX, WORKFLOWS_MARKER,
    bundle_path, bundle_script, last_line, marker_value, push_bundle_script, push_error_detail,
    stage_dir,
};
use vesper_runner::engine::runner_lifecycle::{RunCtx, Runner, redact};
use vesper_runner::engine::skill_telemetry::SkillUsageRecorder;
use vesper_runner::prgates::config::RepoConfig as RunnerRepoConfig;
use vesper_runner::prgates::eval::{DiffFile as RunnerDiffFile, GateResult as RunnerGateResult};
use vesper_runner::store::models::PushRequest as RunnerPushRequest;

/// Sets the collaborators the binary can back with ported crates: GitHub
/// shipping and checkpoint checks, draft PR backups, PR gate code-graph
/// resolution, skill usage telemetry, and a chat turn's memory, learned
/// skills and PR gate prompt ([`ChatSourcesAdapter`], which Node Link's
/// `TurnCompiler` gets too). `github_api_url` is `GITHUB_API_URL`
/// ("" means api.github.com).
pub fn wire_runner_collaborators(runner: &mut Runner, github_api_url: &str) {
    let pool = runner.pool.clone();
    runner.push_github = Some(Arc::new(PushGitHubAdapter::new(
        pool.clone(),
        github_api_url,
    )));
    runner.draft_pr_backup = Some(Arc::new(DraftBackupAdapter::new(github_api_url)));
    runner.pr_gate_code_graph = Some(Arc::new(PrGateCodeGraphAdapter));
    runner.skill_usage = Some(Arc::new(SkillUsageAdapter(skillproposals::Service::new(
        Some(pool.clone()),
    ))));
    // Node Link's TurnCompiler gets the same (`AppWorkers::with_node_leases`).
    runner.chat_sources = Some(Arc::new(ChatSourcesAdapter { pool }));
}

/// `GITHUB_API_URL`, read once when a runner is wired (as the API's
/// `github_service` does).
pub fn github_api_url_from_env() -> String {
    std::env::var("GITHUB_API_URL").unwrap_or_default()
}

fn github_client(base_url: &str, token: &str) -> GitHub {
    let base = base_url.trim();
    if base.is_empty() {
        GitHub::new(token)
    } else {
        GitHub::with_base_url(base, token)
    }
}

/// A GitHub error as the runner's error. Never carries the token: it is only
/// ever sent as a header, and messages come from GitHub's body.
fn app_err(err: PushReqError) -> AppError {
    match err {
        PushReqError::NotFound => AppError::NotFound,
        PushReqError::Refusal(msg) => AppError::conflict(msg),
        other => AppError::internal(other.to_string()),
    }
}

/// Runs `fut` until `ctx` is cancelled.
async fn until_cancelled<T>(
    ctx: &Ctx,
    fut: impl std::future::Future<Output = Result<T, AppError>>,
) -> Result<T, AppError> {
    tokio::select! {
        r = fut => r,
        () = ctx.cancel.cancelled() => Err(AppError::internal("context canceled")),
    }
}

fn to_runner_pr(pr: PullRequest) -> GitHubPullRequest {
    GitHubPullRequest {
        state: pr.state,
        merged: pr.merged,
        draft: pr.draft,
        head_ref: pr.head.r#ref,
        head_sha: pr.head.sha,
        base_ref: pr.base.r#ref,
        base_sha: pr.base.sha,
    }
}

// The runner and `vesper-db` each declare `push_requests` rows with the same
// columns.
fn to_db_request(r: &RunnerPushRequest) -> vesper_db::models::PushRequest {
    vesper_db::models::PushRequest {
        id: r.id,
        workspace_id: r.workspace_id,
        user_id: r.user_id,
        chat_id: r.chat_id,
        run_id: r.run_id,
        persona_id: r.persona_id,
        agent_id: r.agent_id,
        repo_url: r.repo_url.clone(),
        branch: r.branch.clone(),
        base_branch: r.base_branch.clone(),
        base_sha: r.base_sha.clone(),
        head_sha: r.head_sha.clone(),
        staging_ref: r.staging_ref.clone(),
        commits: r.commits.clone(),
        files: r.files.clone(),
        title: r.title.clone(),
        body: r.body.clone(),
        draft: r.draft,
        state: r.state.clone(),
        auto: r.auto,
        pr_url: r.pr_url.clone(),
        pr_number: r.pr_number,
        error: r.error.clone(),
        created_at: r.created_at,
        decided_at: r.decided_at,
        turn_id: r.turn_id,
        message_id: r.message_id,
        pr_state: r.pr_state.clone(),
        pr_synced_at: r.pr_synced_at,
        gate_report: r.gate_report.clone(),
    }
}

fn to_runner_request(r: vesper_db::models::PushRequest) -> RunnerPushRequest {
    RunnerPushRequest {
        id: r.id,
        workspace_id: r.workspace_id,
        user_id: r.user_id,
        chat_id: r.chat_id,
        run_id: r.run_id,
        persona_id: r.persona_id,
        agent_id: r.agent_id,
        repo_url: r.repo_url,
        branch: r.branch,
        base_branch: r.base_branch,
        base_sha: r.base_sha,
        head_sha: r.head_sha,
        staging_ref: r.staging_ref,
        commits: r.commits,
        files: r.files,
        title: r.title,
        body: r.body,
        draft: r.draft,
        state: r.state,
        auto: r.auto,
        pr_url: r.pr_url,
        pr_number: r.pr_number,
        error: r.error,
        created_at: r.created_at,
        decided_at: r.decided_at,
        turn_id: r.turn_id,
        message_id: r.message_id,
        pr_state: r.pr_state,
        pr_synced_at: r.pr_synced_at,
        gate_report: r.gate_report,
    }
}

/// [`PushGitHub`] over `vesper-dev`'s `pushreq`.
pub struct PushGitHubAdapter {
    pool: PgPool,
    /// "" is api.github.com.
    base_url: String,
}

impl PushGitHubAdapter {
    pub fn new(pool: PgPool, base_url: impl Into<String>) -> Self {
        Self {
            pool,
            base_url: base_url.into(),
        }
    }

    fn gh(&self, token: &str) -> GitHub {
        github_client(&self.base_url, token)
    }
}

impl PushGitHub for PushGitHubAdapter {
    fn open_pull_request<'a>(
        &'a self,
        ctx: &'a Ctx,
        token: &'a str,
        owner: &'a str,
        name: &'a str,
        branch: &'a str,
    ) -> BoxFuture<'a, Result<Option<GitHubPullRequest>, AppError>> {
        Box::pin(async move {
            let gh = self.gh(token);
            let pr = until_cancelled(ctx, async {
                gh.open_pull_request(owner, name, branch)
                    .await
                    .map_err(app_err)
            })
            .await?;
            Ok(pr.map(to_runner_pr))
        })
    }

    fn get_pull_request<'a>(
        &'a self,
        ctx: &'a Ctx,
        token: &'a str,
        owner: &'a str,
        name: &'a str,
        number: i64,
    ) -> BoxFuture<'a, Result<GitHubPullRequest, AppError>> {
        Box::pin(async move {
            let number = i32::try_from(number)
                .map_err(|_| AppError::invalid("number", "pull request number out of range"))?;
            let gh = self.gh(token);
            let pr = until_cancelled(ctx, async {
                gh.get_pull_request(owner, name, number)
                    .await
                    .map_err(app_err)
            })
            .await?;
            Ok(to_runner_pr(pr))
        })
    }

    fn commit_contained_in_pr<'a>(
        &'a self,
        ctx: &'a Ctx,
        token: &'a str,
        owner: &'a str,
        name: &'a str,
        pr_head_sha: &'a str,
        commit_sha: &'a str,
        tree_sha: &'a str,
    ) -> BoxFuture<'a, Result<bool, AppError>> {
        Box::pin(async move {
            let gh = self.gh(token);
            until_cancelled(ctx, async {
                pushreq::commit_contained_in_pr(&gh, owner, name, pr_head_sha, commit_sha, tree_sha)
                    .await
                    .map_err(app_err)
            })
            .await
        })
    }

    fn ship_and_finish<'a>(
        &'a self,
        _ctx: &'a Ctx,
        token: &'a str,
        claimed: &'a RunnerPushRequest,
    ) -> BoxFuture<'a, (Result<RunnerPushRequest, AppError>, bool)> {
        Box::pin(async move {
            let gh = self.gh(token);
            let pool = self.pool.clone();
            let req = to_db_request(claimed);
            // Once shipping starts, the outcome must be recorded even if the
            // turn is cancelled, so it runs in its own task.
            let task = tokio::spawn(async move {
                let shipped = pushreq::ship(&gh, &req).await;
                let ok = shipped.is_ok();
                let done = pushreq::finish(&pool, &req, shipped.as_ref()).await;
                (done, ok)
            });
            match task.await {
                Ok((done, ok)) => (done.map(to_runner_request).map_err(app_err), ok),
                Err(err) => (
                    Err(AppError::internal(format!("shipping task failed: {err}"))),
                    false,
                ),
            }
        })
    }

    fn cleanup_chat_checkpoints<'a>(
        &'a self,
        _ctx: &'a Ctx,
        token: &'a str,
        done: &'a RunnerPushRequest,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            let gh = self.gh(token);
            let req = to_db_request(done);
            let (_, errors) = pushreq::cleanup_chat_checkpoints(&gh, &self.pool, &req)
                .await
                .map_err(app_err)?;
            log_cleanup_errors(&errors);
            Ok(())
        })
    }

    fn cleanup_chat_checkpoints_at_pr<'a>(
        &'a self,
        _ctx: &'a Ctx,
        token: &'a str,
        chat_id: Uuid,
        repo_url: &'a str,
        pr_url: &'a str,
        pr_branch: &'a str,
        pr_head_sha: &'a str,
        run_id: Option<Uuid>,
        skip_checked: bool,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            let gh = self.gh(token);
            let (_, errors) = pushreq::cleanup_chat_checkpoints_at_pr(
                &gh,
                &self.pool,
                chat_id,
                repo_url,
                pr_url,
                pr_branch,
                pr_head_sha,
                run_id,
                skip_checked,
            )
            .await
            .map_err(app_err)?;
            log_cleanup_errors(&errors);
            Ok(())
        })
    }
}

fn log_cleanup_errors(errors: &[String]) {
    for e in errors {
        tracing::warn!(err = %e, "chat checkpoint cleanup");
    }
}

/// [`DraftPrBackup`], up to
/// `pushreq.EnsureDraftPR`.
pub struct DraftBackupAdapter {
    base_url: String,
}

impl DraftBackupAdapter {
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
        }
    }

    async fn backup(
        &self,
        r: &Runner,
        ctx: &Ctx,
        c: &RunCtx,
        req: &DraftBackupRequest,
        token: &str,
    ) -> Result<Option<DraftPr>, String> {
        let Some(https) = pushreq::https_url(&req.repo_url) else {
            return Ok(None);
        };
        let Some((owner, name)) = pushreq::parse_repo(&req.repo_url) else {
            return Ok(None);
        };
        let gh = github_client(&self.base_url, token);
        let mut base_branch = req.base_branch.trim().to_string();
        let mut temp_ref = String::new();
        let mut result = Ok(None);
        let mut proceed = true;
        if !req.staging {
            let (base, temp, err) = push_branch_objects(r, ctx, c, req, &https, token).await;
            temp_ref = temp;
            base_branch = base;
            if let Some(err) = err {
                result = Err(format!("draft backup bundle push failed: {err}"));
                proceed = false;
            }
            if proceed && base_branch.is_empty() {
                if let Ok(Some(existing)) = gh.open_pull_request(&owner, &name, &req.branch).await
                    && !existing.base.r#ref.is_empty()
                {
                    base_branch = existing.base.r#ref;
                } else {
                    let sym = r
                        .git_line(
                            ctx,
                            &c.run.id.to_string(),
                            &req.dir,
                            &["symbolic-ref", "-q", "refs/remotes/origin/HEAD"],
                        )
                        .await;
                    base_branch = sym
                        .strip_prefix("refs/remotes/origin/")
                        .unwrap_or(&sym)
                        .to_string();
                }
            }
        }
        if proceed && !base_branch.is_empty() && base_branch != req.branch {
            result = match pushreq::ensure_draft_pr(
                &gh,
                &req.repo_url,
                &req.branch,
                &base_branch,
                &req.head_sha,
                &req.title,
                &req.body,
            )
            .await
            {
                Ok(res) if res.pr_url.is_empty() => Ok(None),
                Ok(res) => Ok(Some(DraftPr {
                    url: res.pr_url,
                    number: i64::from(res.pr_number),
                    state: res.pr_state,
                })),
                Err(err) => Err(format!("draft backup PR before gates failed: {err}")),
            };
        }
        if !temp_ref.is_empty() {
            let _ = gh.delete_ref(&owner, &name, &temp_ref).await;
        }
        result
    }
}

impl DraftPrBackup for DraftBackupAdapter {
    fn ensure_draft_pr<'a>(
        &'a self,
        r: &'a Runner,
        ctx: &'a Ctx,
        c: &'a RunCtx,
        req: &'a DraftBackupRequest,
    ) -> BoxFuture<'a, Option<DraftPr>> {
        Box::pin(async move {
            let token = if req.git_token.is_empty() {
                match r.git_token(c).await {
                    Ok(t) => t,
                    Err(_) => return None,
                }
            } else {
                req.git_token.clone()
            };
            if token.is_empty() {
                return None;
            }
            match self.backup(r, ctx, c, req, &token).await {
                Ok(pr) => pr,
                Err(err) => {
                    let env = HashMap::from([("GH_TOKEN".to_string(), token)]);
                    tracing::warn!(branch = %req.branch, err = %redact(&err, &env), "draft backup skipped");
                    None
                }
            }
        })
    }
}

/// Transfers the branch's new commits to a temporary staging ref on GitHub
/// through the token-isolated bundle path. Returns the remote's default branch,
/// the temporary ref to delete and the failure, if any.
async fn push_branch_objects(
    r: &Runner,
    ctx: &Ctx,
    c: &RunCtx,
    req: &DraftBackupRequest,
    https: &str,
    token: &str,
) -> (String, String, Option<String>) {
    let id = format!("draft-{}", Uuid::new_v4());
    let guest_bundle = bundle_path(&id);
    let temp_bare = stage_dir(&id);
    let staging = format!("{}{id}", *STAGING_PREFIX);
    let out = push_branch_objects_inner(
        r,
        ctx,
        c,
        req,
        https,
        token,
        &guest_bundle,
        &temp_bare,
        &staging,
    )
    .await;
    let cleanup = format!(
        "rm -rf {} {}",
        vesper_runner::engine::backend::shell_quote(&temp_bare),
        vesper_runner::engine::backend::shell_quote(&guest_bundle)
    );
    let _ = r
        .run_script(
            &ctx.without_cancel(),
            c.run.id,
            "vesper-draft-cleanup",
            &cleanup,
            &HashMap::new(),
        )
        .await;
    out
}

#[allow(clippy::too_many_arguments)]
async fn push_branch_objects_inner(
    r: &Runner,
    ctx: &Ctx,
    c: &RunCtx,
    req: &DraftBackupRequest,
    https: &str,
    token: &str,
    guest_bundle: &str,
    temp_bare: &str,
    staging: &str,
) -> (String, String, Option<String>) {
    let fail = |msg: String| (String::new(), String::new(), Some(msg));
    let (out, err) = r
        .run_script_output(
            ctx,
            c.run.id,
            "vesper-draft-bundle",
            &bundle_script(
                &req.dir,
                &format!("refs/heads/{}", req.branch),
                guest_bundle,
            ),
            &HashMap::new(),
        )
        .await;
    if let Some(err) = err {
        return fail(format!(
            "bundle {}: {}",
            req.branch,
            last_line(&out, Some(&err.to_string()))
        ));
    }
    if !out.contains(BUNDLE_MARKER) {
        // The commits are already on GitHub; the caller finds the base.
        return (String::new(), String::new(), None);
    }
    let env = HashMap::from([("GH_TOKEN".to_string(), token.to_string())]);
    let (out, err) = if r.uses_host_git_auth() {
        let tmp = match tempfile::Builder::new().prefix("vesper-draft-").tempdir() {
            Ok(t) => t,
            Err(e) => return fail(e.to_string()),
        };
        let host_bundle = tmp.path().join("draft.bundle");
        if let Err(e) = copy_guest_file_to_host(
            &ctx.cancel,
            r.backend.as_ref(),
            &c.run.id.to_string(),
            guest_bundle,
            &host_bundle,
            MAX_HOST_BUNDLE_BYTES,
        )
        .await
        {
            return fail(format!("read draft bundle: {e}"));
        }
        let host_bare = tmp.path().join("draft.git");
        run_host_push_bundle(ctx, &host_bundle, &host_bare, https, staging, token, true).await
    } else {
        let (o, e) = r
            .run_script_output(
                ctx,
                c.run.id,
                "vesper-draft-push",
                &push_bundle_script(
                    guest_bundle,
                    temp_bare,
                    https,
                    staging,
                    true,
                    r.isolates_git(),
                ),
                &env,
            )
            .await;
        (redact(&o, &env), e.map(|e| redact(&e.to_string(), &env)))
    };
    if let Some(err) = err {
        return fail(format!(
            "push draft bundle: {}",
            push_error_detail(&redact(&out, &env), Some(&err))
        ));
    }
    if out.contains(WORKFLOWS_MARKER) {
        return (
            String::new(),
            staging.to_string(),
            Some(
                "changes .github/workflows/, so it waits for approval instead of a draft backup"
                    .to_string(),
            ),
        );
    }
    (marker_value(&out, STAGED_MARKER), staging.to_string(), None)
}

/// [`PrGateCodeGraph`] over [`Runner::resolve_code_graph_index`] and
/// `vesper-dev`'s [`unwired::check_unwired_exports`].
pub struct PrGateCodeGraphAdapter;

impl PrGateCodeGraph for PrGateCodeGraphAdapter {
    fn index<'a>(
        &'a self,
        r: &'a Runner,
        ctx: &'a Ctx,
        ws_key: &'a str,
        dir: &'a str,
    ) -> BoxFuture<'a, Result<Arc<dyn PrGateCodeGraphIndex>, String>> {
        Box::pin(async move {
            let in_repo_dir = if dir == "." { "" } else { dir };
            let empty_env = HashMap::new();
            let (idx, _hit) = r
                .resolve_code_graph_index(ctx, ws_key, in_repo_dir, &empty_env)
                .await?;
            let adapted: Arc<dyn PrGateCodeGraphIndex> = Arc::new(PrGateCodeGraphIndexAdapter(idx));
            Ok(adapted)
        })
    }
}

struct PrGateCodeGraphIndexAdapter(Arc<dyn RunnerCodeGraphIndex>);

fn map_unwired_symbol_kind(kind: &str) -> unwired::SymbolKind {
    match kind.trim().to_ascii_lowercase().as_str() {
        "func" => unwired::SymbolKind::Func,
        "method" => unwired::SymbolKind::Method,
        "type" | "struct" | "interface" | "class" | "enum" | "actor" | "protocol" => {
            unwired::SymbolKind::Type
        }
        "var" => unwired::SymbolKind::Var,
        "const" => unwired::SymbolKind::Const,
        _ => unwired::SymbolKind::Other,
    }
}

impl unwired::CodeGraphIndex for PrGateCodeGraphIndexAdapter {
    fn supported_file(&self, rel_path: &str) -> bool {
        self.0.supported_file(rel_path)
    }

    fn query_symbols(&self, query: &unwired::SymbolsQuery) -> Vec<unwired::Symbol> {
        self.0
            .query_symbols(&RunnerSymbolsQuery {
                path_prefix: query.path_prefix.clone(),
                exported_only: query.exported_only,
                limit: query.limit,
                ..Default::default()
            })
            .symbols
            .into_iter()
            .map(|s| unwired::Symbol {
                file: s.file,
                line: s.line,
                name: s.name,
                container: s.container,
                kind: map_unwired_symbol_kind(&s.kind),
            })
            .collect()
    }

    fn query_callers(&self, query: &unwired::CallersQuery) -> Vec<unwired::Reference> {
        self.0
            .query_callers(&RunnerCallersQuery {
                symbol: query.symbol.clone(),
                container: query.container.clone(),
                limit: query.limit,
                ..Default::default()
            })
            .references
            .into_iter()
            .map(|r| unwired::Reference {
                file: r.file,
                line: r.line,
            })
            .collect()
    }
}

impl PrGateCodeGraphIndex for PrGateCodeGraphIndexAdapter {
    fn affected_tests(&self, changed_files: &[String], max_depth: i64) -> Vec<String> {
        let depth = usize::try_from(max_depth.max(1)).unwrap_or(usize::MAX);
        self.0.affected_tests(changed_files, depth)
    }

    fn check_unwired_exports(
        &self,
        cfg: &RunnerRepoConfig,
        files: &[RunnerDiffFile],
    ) -> RunnerGateResult {
        let dev_cfg = yaml_preview::RepoConfig {
            version: i32::try_from(cfg.version).unwrap_or(0),
            paths: cfg.paths.clone(),
            test_globs: cfg.test_globs.clone(),
            ignore_globs: cfg.ignore_globs.clone(),
            ..Default::default()
        };
        let dev_files: Vec<yaml_preview::DiffFile> = files
            .iter()
            .map(|f| yaml_preview::DiffFile {
                path: f.path.clone(),
                status: f.status.clone(),
                additions: i32::try_from(f.additions).unwrap_or(i32::MAX),
                deletions: i32::try_from(f.deletions).unwrap_or(i32::MAX),
                patch: f.patch.clone(),
            })
            .collect();
        let idx: &dyn unwired::CodeGraphIndex = self;
        let res = unwired::check_unwired_exports(Some(idx), &dev_cfg, &dev_files);
        RunnerGateResult {
            id: res.id,
            name: res.name,
            tier: i64::from(res.tier),
            category: res.category,
            status: res.status,
            summary: res.summary,
            detail: res.detail,
            source: res.source,
            blocking: res.blocking,
            ..Default::default()
        }
    }
}

/// [`SkillUsageRecorder`] over `vesper-dev`'s skill proposals service.
pub struct SkillUsageAdapter(skillproposals::Service);

impl SkillUsageRecorder for SkillUsageAdapter {
    fn record_usage<'a>(
        &'a self,
        workspace_id: Uuid,
        scope_type: &'a str,
        scope_id: &'a str,
        names: &'a [String],
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            self.0
                .record_usage(workspace_id, scope_type, scope_id, &names)
                .await
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use sqlx::postgres::PgPoolOptions;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::TcpListener;
    use vesper_runner::codegraph::NativeCodeGraphEngine;
    use vesper_runner::engine::backend::Fake;
    use vesper_runner::engine::runner_lifecycle::Config as RunnerConfig;

    use super::*;

    async fn spawn_fake_gh(
        handler: impl Fn(&str, &str, &str) -> (u16, String) + Send + Sync + 'static,
    ) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let handler = Arc::new(handler);
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                let handler = Arc::clone(&handler);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 16384];
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    let raw = String::from_utf8_lossy(&buf[..n]);
                    let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
                    let first = head.lines().next().unwrap_or_default();
                    let mut parts = first.split_whitespace();
                    let method = parts.next().unwrap_or("GET");
                    let path = parts.next().unwrap_or("/");
                    let (status, resp_body) = handler(method, path, body);
                    let resp = format!(
                        "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                        resp_body.len()
                    );
                    let _ = s.write_all(resp.as_bytes()).await;
                });
            }
        });
        format!("http://{addr}")
    }

    fn lazy_pool() -> PgPool {
        PgPoolOptions::new()
            .connect_lazy("postgres://u:p@127.0.0.1:1/none")
            .expect("lazy pool")
    }

    #[tokio::test]
    async fn open_and_get_pull_request_map_fields() {
        let base = spawn_fake_gh(|method, path, _| {
            let pr = r#"{"number":7,"html_url":"https://github.com/acme/app/pull/7","state":"open","merged":false,"draft":true,"head":{"sha":"h1","ref":"feat"},"base":{"sha":"b1","ref":"main"}}"#;
            match (method, path) {
                ("GET", p) if p.contains("/pulls?") => (200, format!("[{pr}]")),
                ("GET", p) if p.ends_with("/pulls/7") => (200, pr.to_string()),
                _ => (404, r#"{"message":"nope"}"#.to_string()),
            }
        })
        .await;
        let gh = PushGitHubAdapter::new(lazy_pool(), base);
        let ctx = Ctx::default();
        let want = GitHubPullRequest {
            state: "open".into(),
            merged: false,
            draft: true,
            head_ref: "feat".into(),
            head_sha: "h1".into(),
            base_ref: "main".into(),
            base_sha: "b1".into(),
        };
        let open = gh
            .open_pull_request(&ctx, "tok", "acme", "app", "feat")
            .await
            .expect("open");
        assert_eq!(open, Some(want.clone()));
        let got = gh
            .get_pull_request(&ctx, "tok", "acme", "app", 7)
            .await
            .expect("get");
        assert_eq!(got, want);
        let err = gh
            .get_pull_request(&ctx, "tok", "acme", "app", i64::from(i32::MAX) + 1)
            .await;
        assert!(matches!(err, Err(AppError::Invalid { .. })));
        let missing = gh.get_pull_request(&ctx, "tok", "acme", "app", 9).await;
        assert!(matches!(missing, Err(AppError::NotFound)));
    }

    #[tokio::test]
    async fn ship_and_finish_ships_and_records_outcome() {
        let calls = Arc::new(Mutex::new(Vec::<String>::new()));
        let calls_c = Arc::clone(&calls);
        let base = spawn_fake_gh(move |method, path, _| {
            calls_c.lock().expect("lock").push(format!("{method} {path}"));
            match (method, path) {
                ("GET", p) if p.contains("/git/ref/heads/") => {
                    (404, r#"{"message":"Not Found"}"#.into())
                }
                ("POST", p) if p.ends_with("/git/refs") => (201, r#"{"ref":"x"}"#.into()),
                ("GET", p) if p.contains("/pulls?") => (200, "[]".into()),
                ("POST", p) if p.ends_with("/pulls") => (
                    201,
                    r#"{"number":7,"node_id":"PR_7","html_url":"https://github.com/acme/app/pull/7","title":"Add","draft":false}"#.into(),
                ),
                ("DELETE", p) if p.contains("/git/refs/") => (204, String::new()),
                _ => (404, r#"{"message":"unhandled"}"#.into()),
            }
        })
        .await;
        let db = match vesper_db::testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("testdb: {e}"),
        };
        let ws_id: Uuid = sqlx::query_scalar(
            "INSERT INTO workspaces (slug, name) VALUES ('wiring-test', 'W') RETURNING id",
        )
        .fetch_one(&db.pool)
        .await
        .expect("ws");
        let user_id: Uuid = sqlx::query_scalar(
            "INSERT INTO users (workspace_id, name, email, initials, password_hash) VALUES ($1, 'A', 'a@example.com', 'A', 'x') RETURNING id",
        )
        .bind(ws_id)
        .fetch_one(&db.pool)
        .await
        .expect("user");
        let agent_id: Uuid = sqlx::query_scalar(
            "INSERT INTO agents (workspace_id, name, handle) VALUES ($1, 'Bot', 'bot') RETURNING id",
        )
        .bind(ws_id)
        .fetch_one(&db.pool)
        .await
        .expect("agent");
        let chat_id: Uuid = sqlx::query_scalar(
            "INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, effort) VALUES ($1, 'Chat', $2, $3, 'codex', 'm', 'high') RETURNING id",
        )
        .bind(ws_id)
        .bind(user_id)
        .bind(agent_id)
        .fetch_one(&db.pool)
        .await
        .expect("chat");
        sqlx::query(
            "INSERT INTO chat_repositories (chat_id, repo_url, directory) VALUES ($1, $2, 'app')",
        )
        .bind(chat_id)
        .bind("https://github.com/acme/app.git")
        .execute(&db.pool)
        .await
        .expect("chat_repo");
        let row: vesper_db::models::PushRequest = sqlx::query_as(
            r#"
            INSERT INTO push_requests (
                workspace_id, user_id, chat_id, agent_id, repo_url, branch,
                base_branch, head_sha, staging_ref, title, body, draft, state
            ) VALUES ($1, $2, $3, $4, $5, 'feat/x', 'main', 'abc1234', $6, 'Add', 'body', false, 'pushing')
            RETURNING *
            "#,
        )
        .bind(ws_id)
        .bind(user_id)
        .bind(chat_id)
        .bind(agent_id)
        .bind("https://github.com/acme/app.git")
        .bind(pushreq::staging_branch(Uuid::new_v4()))
        .fetch_one(&db.pool)
        .await
        .expect("insert push_request");

        let gh = PushGitHubAdapter::new(db.pool.clone(), base);
        let claimed = to_runner_request(row);
        let (done, shipped) = gh.ship_and_finish(&Ctx::default(), "tok", &claimed).await;
        let done = done.expect("finish");
        assert!(shipped);
        assert_eq!(done.state, "pushed");
        assert_eq!(done.pr_number, Some(7));
        assert_eq!(
            done.pr_url.as_deref(),
            Some("https://github.com/acme/app/pull/7")
        );
        assert!(
            calls
                .lock()
                .expect("lock")
                .iter()
                .any(|c| c.starts_with("POST") && c.ends_with("/pulls"))
        );
        db.close().await;
    }

    #[tokio::test]
    async fn wiring_sets_collaborators() {
        let backend = Arc::new(Fake {
            dir: std::env::temp_dir().join("vesper-wiring-test"),
            bins: HashMap::new(),
            env: None,
        });
        let pool = lazy_pool();
        let mut runner = Runner::new(RunnerConfig::default(), pool.clone(), backend);
        assert!(
            runner.push_github.is_none()
                && runner.draft_pr_backup.is_none()
                && runner.pr_gate_code_graph.is_none()
        );
        wire_runner_collaborators(&mut runner, "");
        assert!(runner.push_github.is_some());
        assert!(runner.draft_pr_backup.is_some());
        assert!(runner.pr_gate_code_graph.is_some());
        assert!(runner.skill_usage.is_some());
    }

    #[tokio::test]
    async fn pr_gate_code_graph_resolves_affected_tests_and_unwired_exports() {
        let tmp = tempfile::Builder::new()
            .prefix("vesper-wiring-cg-")
            .tempdir()
            .expect("tempdir");
        let backend = Arc::new(Fake {
            dir: tmp.path().to_path_buf(),
            bins: HashMap::new(),
            env: None,
        });
        let mut runner = Runner::new(RunnerConfig::default(), lazy_pool(), backend);
        runner.code_graph = Some(Arc::new(NativeCodeGraphEngine::new()));
        wire_runner_collaborators(&mut runner, "");

        let ctx = Ctx::default();
        let ws_key = "ws-cg-test";
        runner
            .backend
            .ensure_workspace(&ctx.cancel, ws_key)
            .await
            .expect("ensure workspace");
        let ws_dir = std::path::PathBuf::from(runner.backend.workspace_dir(ws_key));
        let _ = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&ws_dir)
            .status();
        std::fs::write(
            ws_dir.join("Foo.swift"),
            "public func computeScore() -> Int {\n    return 42\n}\n\npublic func unusedHelper() -> Int {\n    return 0\n}\n\nprivate func main() -> Int {\n    return computeScore()\n}\n",
        )
        .expect("write Foo.swift");
        std::fs::write(
            ws_dir.join("BarTests.swift"),
            "func testComputeScore() {\n    let score = computeScore()\n    _ = score\n}\n",
        )
        .expect("write BarTests.swift");

        let pr_cg = runner
            .pr_gate_code_graph
            .as_ref()
            .map(Arc::clone)
            .expect("pr_gate_code_graph wired");
        let idx = pr_cg
            .index(&runner, &ctx, ws_key, ".")
            .await
            .expect("resolve index");

        let affected = idx.affected_tests(&["Foo.swift".to_string()], 3);
        assert_eq!(affected, vec!["BarTests.swift".to_string()]);

        let gate = idx.check_unwired_exports(
            &RunnerRepoConfig::default(),
            &[RunnerDiffFile {
                path: "Foo.swift".to_string(),
                status: "added".to_string(),
                additions: 11,
                deletions: 0,
                patch: String::new(),
            }],
        );
        assert_eq!(gate.status, vesper_runner::prgates::eval::STATUS_FAILED);
        assert!(
            gate.detail.contains("unusedHelper"),
            "expected unusedHelper in unwired detail, got: {}",
            gate.detail
        );
        assert!(
            !gate.detail.contains("computeScore"),
            "did not expect wired computeScore in unwired detail, got: {}",
            gate.detail
        );
    }

    #[test]
    fn pushreq_errors_map_without_panicking() {
        assert!(matches!(
            app_err(PushReqError::NotFound),
            AppError::NotFound
        ));
        assert!(matches!(
            app_err(PushReqError::Refusal("no".into())),
            AppError::Conflict { .. }
        ));
        assert!(matches!(
            app_err(PushReqError::Api {
                status: 500,
                message: "x".into()
            }),
            AppError::Internal(_)
        ));
    }
}
