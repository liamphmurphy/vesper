//! A repository's test environment ([`Recipe`]) as a run uses it. Port of
//! `server/internal/runner/testenv.go`.
//!
//! The recipe is read before a run's first turn, used at every turn, and
//! grows as agents install tools. Services a person declared on the project
//! win over the recipe's.

use std::collections::HashMap;

use serde_json::json;
use vesper_harness::agentdef::Service;

use super::backend::{Process, shell_quote};
use super::execution::{Ctx, cancellable, db};
use super::runner_lifecycle::{RunCtx, Runner};
use super::runner_start::allowed_scope;
use crate::runs::PURPOSE_CHAT;
use crate::store::{chat as qc, test_environments as qt};
use crate::testenv::{CANDIDATE_GLOBS, Recipe, infer, parse_nix_manifest, repo_key};

/// Starts the setup line that carries the files a first recipe is inferred
/// from.
pub const TEST_FILES_PREFIX: &str = "VESPER_TEST_FILES=";

/// Prints the files [`infer`] reads, as one JSON line the runner strips from
/// the setup log. Capped well under the setup output limit.
pub fn test_files_script() -> String {
    let globs = serde_json::to_string(&CANDIDATE_GLOBS).unwrap_or_else(|_| "[]".into());
    let py = format!(
        r#"import glob, json
files, total = {{}}, 0
for pattern in {globs}:
    for p in sorted(glob.glob(pattern)):
        if p in files or len(files) >= 20:
            continue
        try:
            b = open(p, 'rb').read(65537)
        except OSError:
            continue
        if len(b) > 65536 or total + len(b) > 262144:
            continue
        files[p] = b.decode('utf-8', 'replace')
        total += len(b)
if files:
    print('{TEST_FILES_PREFIX}' + json.dumps(files, separators=(',', ':')), flush=True)
"#
    );
    format!("python3 -c {} || true\n", shell_quote(&py))
}

/// Removes the test files line from setup output, returning the log and the
/// files it named (`None` when there was no valid line).
pub fn take_test_files(output: &str) -> (String, Option<HashMap<String, Vec<u8>>>) {
    let mut files = None;
    let mut log = Vec::new();
    for line in output.split('\n') {
        let Some(raw) = line.strip_prefix(TEST_FILES_PREFIX) else {
            log.push(line);
            continue;
        };
        if let Ok(text) = serde_json::from_str::<HashMap<String, String>>(raw) {
            files = Some(text.into_iter().map(|(k, v)| (k, v.into_bytes())).collect());
        }
    }
    (log.join("\n"), files)
}

impl Runner {
    /// The repository whose recipe applies to the run, as a
    /// [`repo_key`], or "" when the run has none (Go `testEnvRepo`).
    pub(crate) async fn test_env_repo(&self, ctx: &Ctx, c: &RunCtx) -> String {
        if c.run.purpose != PURPOSE_CHAT {
            return String::new();
        }
        if let Some(repo) = &c.chat_repo_at_start {
            return repo_key(repo);
        }
        if !allowed_scope(&c.spec, "repo:write") {
            return String::new();
        }
        let chat = cancellable(ctx, async {
            qc::chat_session_for_run(&self.pool, Some(c.run.id))
                .await
                .map_err(db)
        })
        .await;
        match chat {
            Ok(Some(chat)) => chat.repo_url.as_deref().map(repo_key).unwrap_or_default(),
            _ => String::new(),
        }
    }

    /// The repository's recipe, and whether it has one (Go `loadTestEnv`).
    pub(crate) async fn load_test_env(&self, ctx: &Ctx, c: &RunCtx, repo: &str) -> (Recipe, bool) {
        if repo.is_empty() {
            return (Recipe::default(), false);
        }
        let row = cancellable(ctx, async {
            qt::get_test_environment(&self.pool, c.run.workspace_id, repo)
                .await
                .map_err(db)
        })
        .await;
        let row = match row {
            Ok(Some(row)) => row,
            Ok(None) => return (Recipe::default(), false),
            Err(err) => {
                tracing::warn!(run = %c.run.id, %err, "load test environment");
                return (Recipe::default(), false);
            }
        };
        match serde_json::from_value::<Recipe>(row.recipe) {
            Ok(mut rec) => match rec.validate() {
                Ok(()) => (rec, true),
                // A recipe the rules no longer accept is ignored, not fatal.
                Err(_) => (Recipe::default(), true),
            },
            Err(_) => (Recipe::default(), true),
        }
    }

    /// The services a turn starts: the project's, or else the repository's
    /// recipe (Go `testEnvServices`).
    pub(crate) async fn test_env_services(&self, ctx: &Ctx, c: &RunCtx) -> Vec<Service> {
        if c.run.purpose != PURPOSE_CHAT && !c.spec.services.is_empty() {
            return c.spec.services.clone();
        }
        let repo = self.test_env_repo(ctx, c).await;
        self.load_test_env(ctx, c, &repo).await.0.services
    }

    /// Stores a first recipe from the files setup reported, when the
    /// repository has none yet (Go `inferTestEnv`).
    pub(crate) async fn infer_test_env(
        &self,
        ctx: &Ctx,
        c: &RunCtx,
        repo: &str,
        files: Option<&HashMap<String, Vec<u8>>>,
    ) {
        let Some(files) = files.filter(|f| !f.is_empty()) else {
            return;
        };
        if repo.is_empty() {
            return;
        }
        let rec = infer(files);
        if rec.is_empty() {
            return;
        }
        let b = serde_json::to_value(&rec).unwrap_or_default();
        let mut from: Vec<String> = files.keys().cloned().collect();
        from.sort();
        let saved = cancellable(ctx, async {
            qt::create_inferred_test_environment(&self.pool, c.run.workspace_id, repo, &b, &from)
                .await
                .map_err(db)
        })
        .await;
        if let Err(err) = saved {
            tracing::warn!(run = %c.run.id, %err, "save inferred test environment");
            return;
        }
        let names: Vec<String> = rec
            .services
            .iter()
            .map(|s| format!("{} ({})", s.name, s.image))
            .collect();
        self.event(
            ctx,
            c.run.id,
            "lifecycle",
            json!({"state": "test_environment_inferred", "repo": repo, "services": names}),
        )
        .await;
    }

    /// Adds the packages the turn's Nix profile holds to the repository's
    /// recipe, so the next run starts with them installed (Go
    /// `learnTestEnv`). A process that can't say what its profile holds
    /// (Go's missing `NixManifestProcess`) teaches nothing.
    pub(crate) async fn learn_test_env(&self, ctx: &Ctx, c: &RunCtx, proc: &dyn Process) {
        let Some(manifest) = proc.nix_manifest() else {
            return;
        };
        let pkgs = parse_nix_manifest(&manifest);
        let repo = self.test_env_repo(ctx, c).await;
        if pkgs.is_empty() || repo.is_empty() {
            return;
        }
        let learned = cancellable(ctx, async {
            let mut tx = self.pool.begin().await.map_err(db)?;
            let row = qt::lock_test_environment(&mut *tx, c.run.workspace_id, &repo)
                .await
                .map_err(db)?;
            // Go keeps whatever fields of a stored recipe decode; serde
            // decodes all or nothing, so a stored recipe that doesn't decode
            // is left alone rather than overwritten with only the packages
            // (which would drop its services).
            let rec: Recipe = match row.map(|row| serde_json::from_value(row.recipe)) {
                None => Recipe::default(),
                Some(Ok(rec)) => rec,
                Some(Err(err)) => {
                    tracing::warn!(%repo, %err, "learn test env: stored recipe doesn't decode");
                    tx.commit().await.map_err(db)?;
                    return Ok(Vec::new());
                }
            };
            let (next, changed) = rec.add_nix_packages(&pkgs);
            if !changed {
                tx.commit().await.map_err(db)?;
                return Ok(Vec::new());
            }
            let added: Vec<String> = next
                .nix_packages
                .iter()
                .filter(|p| !rec.nix_packages.contains(p))
                .cloned()
                .collect();
            let b = serde_json::to_value(&next).unwrap_or_default();
            qt::save_learned_test_environment(
                &mut *tx,
                c.run.workspace_id,
                &repo,
                &b,
                Some(c.run.id),
            )
            .await
            .map_err(db)?;
            tx.commit().await.map_err(db)?;
            Ok(added)
        })
        .await;
        match learned {
            Err(err) => tracing::warn!(run = %c.run.id, %err, "learn test environment"),
            Ok(added) if !added.is_empty() => {
                self.event(
                    ctx,
                    c.run.id,
                    "lifecycle",
                    json!({"state": "test_environment_learned", "repo": repo, "nix_packages": added}),
                )
                .await;
            }
            Ok(_) => {}
        }
    }
}

#[cfg(test)]
#[path = "testenv_tests.rs"]
mod tests;
