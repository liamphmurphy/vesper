//! Port of `server/internal/runs/playgrounds.go`: a coding chat's
//! playground, the app its persona runs in the chat's microVM workspace for
//! the person to try.
//!
//! The spec's rules (Go `playground.Spec.Validate`) and a repository's test
//! environment recipe (Go `testenv.Recipe`) come through the stand-in
//! [`PlaygroundRules`] until those domains are ported; without one a
//! playground can't be started.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::agentdef::Service as ProjectService;

use super::Service;
use super::chat::{chat_caps, one};
use crate::repositories::{Owner, canonical};
use crate::store::chat::{chat_session_for_run, get_chat_session};
use crate::store::models::{ChatSession, Playground};
use crate::store::playgrounds::{
    self as qp, StartChatPlaygroundParams, get_chat_playground, get_playground_spec,
    request_playground_action, restart_stopped_playground, save_playground_spec,
    set_playground_spec,
};
use crate::store::repositories::chat_repositories;
use crate::store::runs::get_run;
use crate::store::test_environments::get_test_environment;

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

/// Playground actions a person (or the agent, stop) can ask for.
pub const PLAYGROUND_START: &str = "start";
pub const PLAYGROUND_RESET: &str = "reset";
pub const PLAYGROUND_STOP: &str = "stop";

fn is_false(b: &bool) -> bool {
    !*b
}

fn no_items<T>(v: &Option<Vec<T>>) -> bool {
    v.as_ref().is_none_or(Vec::is_empty)
}

/// What a playground runs, as the agent declares it (Go `playground.Spec`).
/// A stand-in: it names the fields this module reads or sets; the rest of
/// the document (setup, processes, routes, env) is carried through `rest`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Spec {
    /// Bind the spec to a checkout. Commands and process directories remain
    /// relative to it, so saved specs work in another chat.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub repository: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub directory: String,
    /// Containers started next to the processes. `None` is Go's nil slice:
    /// the repository's test environment's are used.
    #[serde(default, skip_serializing_if = "no_items")]
    pub services: Option<Vec<ProjectService>>,
    /// A workspace-relative path to the app's OpenAPI document.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub openapi: String,
    /// Marks a document the persona wrote from the code rather than one the
    /// repository keeps; `openapi_commit` is the commit it read.
    #[serde(default, skip_serializing_if = "is_false")]
    pub openapi_inferred: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub openapi_commit: String,
    /// Installed for setup and the processes; `None` uses the test
    /// environment's.
    #[serde(default, skip_serializing_if = "no_items")]
    pub nix_packages: Option<Vec<String>>,
    /// Everything else in the document.
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

/// A repository's test environment recipe (Go `testenv.Recipe`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Recipe {
    pub services: Option<Vec<ProjectService>>,
    pub nix_packages: Option<Vec<String>>,
}

/// Why a spec failed [`PlaygroundRules::validate_spec`].
#[derive(Debug)]
pub enum SpecError {
    /// A spec that breaks the rules (Go `*playground.InvalidError`).
    Invalid(String),
    /// Anything else.
    Other(AppError),
}

/// The playground spec rules and the test environment recipe (Go
/// `playground.Spec.Validate`, `testenv.Recipe`). A stand-in until those
/// domains are ported.
pub trait PlaygroundRules: Send + Sync {
    /// Checks a spec and fills its defaults (the catch-all route).
    fn validate_spec(&self, spec: &mut Spec) -> Result<(), SpecError>;

    /// A stored recipe when it decodes and passes `Recipe.Validate`; `None`
    /// otherwise (stored under rules that changed).
    fn recipe(&self, raw: &Value) -> Option<Recipe>;
}

/// Names a repository the same way however it's cloned: host and path,
/// lower-cased, without the scheme, user or .git
/// (`git@github.com:Acme/App.git` and `https://github.com/acme/app` are one).
/// Port of `testenv.RepoKey`.
pub fn repo_key(url: &str) -> String {
    let mut u = url.trim().to_owned();
    if let Some(i) = u.find("://") {
        u = u[i + 3..].to_owned();
    } else if let Some(at) = u.find('@')
        && u[at..].contains(':')
    {
        u = u[at + 1..].replacen(':', "/", 1); // scp-like git@host:path
    }
    if let Some(at) = u.rfind('@')
        && at < format!("{u}/").find('/').unwrap_or(0)
    {
        u = u[at + 1..].to_owned();
    }
    let u = u.strip_suffix('/').unwrap_or(&u);
    let u = u.strip_suffix(".git").unwrap_or(u);
    u.to_lowercase()
}

/// The attached repository checkout `url` names, if any.
fn attached_checkout<'a>(
    attached: &'a [crate::store::models::ChatRepository],
    url: &str,
) -> Option<&'a crate::store::models::ChatRepository> {
    attached.iter().find(|r| r.repo_url == url)
}

impl Service {
    fn playground_rules(&self) -> Result<&dyn PlaygroundRules, AppError> {
        self.playground_rules.as_deref().ok_or_else(|| {
            AppError::conflict("playgrounds aren't available: the playground domain isn't set up")
        })
    }

    /// Records what a coding chat's playground runs and asks a runner to
    /// start it (or restart it with this spec). Services left out are the
    /// repository's test environment's.
    pub async fn start_chat_playground(
        &self,
        ws: Uuid,
        run_id: Uuid,
        mut spec: Spec,
    ) -> Result<Playground, AppError> {
        let mut conn = self.pool.acquire().await.map_err(db)?;
        let run = one(get_run(&mut *conn, run_id, ws).await)?;
        if run.purpose != "chat" || run.state != "running" {
            return Err(AppError::conflict(
                "playgrounds only start from a chat answering a message",
            ));
        }
        let mut chat = chat_session_for_run(&mut *conn, Some(run.id))
            .await
            .map_err(db)?
            .ok_or_else(|| AppError::conflict("this chat run is no longer attached to a chat"))?;
        let caps = chat_caps(&mut conn, &chat).await?;
        if !caps.code {
            return Err(AppError::conflict(
                "A playground needs a chat that can run code; tell the person this chat can't.",
            ));
        }
        if !spec.repository.is_empty() {
            let url = self
                .repositories()
                .resolve(
                    Owner {
                        workspace_id: ws,
                        user_id: chat.created_by,
                    },
                    &spec.repository,
                )
                .await?;
            let attached = chat_repositories(&mut *conn, chat.id).await.map_err(db)?;
            let mut found = false;
            for repo in &attached {
                // Go ignores the parse error: an unparsable URL has no
                // canonical form and matches nothing.
                let canon = canonical(&repo.repo_url).unwrap_or_default();
                if canon == url {
                    chat.repo_url = Some(repo.repo_url.clone());
                    found = true;
                    break;
                }
            }
            if !found {
                return Err(AppError::invalid(
                    "repository",
                    "attach this repository with use_repository before starting its playground",
                ));
            }
        }
        if let Some(chat_repo) = &chat.repo_url {
            let attached = chat_repositories(&mut *conn, chat.id).await.map_err(db)?;
            if let Some(repo) = attached_checkout(&attached, chat_repo) {
                spec.repository = repo.repo_url.clone();
                spec.directory = repo.directory.clone();
            }
        }
        // What the agent leaves out comes from the repository's test
        // environment: the services its tests use, and the tools agents
        // installed.
        if (spec.services.is_none() || spec.nix_packages.is_none())
            && let Some(chat_repo) = &chat.repo_url
        {
            let row = get_test_environment(&mut *conn, ws, &repo_key(chat_repo))
                .await
                .map_err(db)?;
            if let Some(rec) =
                row.and_then(|row| self.playground_rules.as_ref()?.recipe(&row.recipe))
            {
                if spec.services.is_none() {
                    spec.services = rec.services;
                }
                if spec.nix_packages.is_none() {
                    spec.nix_packages = rec.nix_packages;
                }
            }
        }
        match self.playground_rules()?.validate_spec(&mut spec) {
            Ok(()) => {}
            Err(SpecError::Invalid(msg)) => return Err(AppError::invalid("spec", msg)),
            Err(SpecError::Other(e)) => return Err(e),
        }
        let b = serde_json::to_value(&spec).map_err(AppError::internal)?;
        let pg = one(qp::start_chat_playground(
            &mut *conn,
            &StartChatPlaygroundParams {
                workspace_id: ws,
                user_id: chat.created_by,
                chat_id: chat.id,
                run_id: Some(run.id),
                spec: b,
            },
        )
        .await)?;
        save_playground_spec_for(&mut conn, ws, &chat, spec).await?;
        Ok(pg)
    }

    /// The spec a chat's repository last ran a playground with, if the chat
    /// can run one; `None` otherwise.
    pub async fn saved_playground_spec(
        &self,
        chat: &ChatSession,
    ) -> Result<Option<Spec>, AppError> {
        let Some(chat_repo) = &chat.repo_url else {
            return Ok(None);
        };
        let mut conn = self.pool.acquire().await.map_err(db)?;
        let caps = chat_caps(&mut conn, chat).await?;
        if !caps.code {
            return Ok(None);
        }
        let Some(row) = get_playground_spec(&mut *conn, chat.workspace_id, &repo_key(chat_repo))
            .await
            .map_err(db)?
        else {
            return Ok(None);
        };
        let Ok(mut spec) = serde_json::from_value::<Spec>(row.spec) else {
            return Ok(None); // saved under rules that changed
        };
        let Some(rules) = &self.playground_rules else {
            return Ok(None);
        };
        if rules.validate_spec(&mut spec).is_err() {
            return Ok(None); // saved under rules that changed
        }
        let attached = chat_repositories(&mut *conn, chat.id).await.map_err(db)?;
        if let Some(repo) = attached_checkout(&attached, chat_repo) {
            spec.repository = repo.repo_url.clone();
            spec.directory = repo.directory.clone();
        }
        Ok(Some(spec))
    }

    /// Points a chat's playground at an OpenAPI document, such as one the
    /// persona wrote from the code (inferred, at commit). The runner holding
    /// it picks the change up without a restart.
    pub async fn set_playground_openapi(
        &self,
        ws: Uuid,
        run_id: Uuid,
        path: &str,
        inferred: bool,
        commit: &str,
    ) -> Result<Playground, AppError> {
        let pg = self.playground_for_run(ws, run_id).await?;
        let mut spec: Spec = serde_json::from_value(pg.spec.clone()).map_err(AppError::internal)?;
        spec.openapi = path.to_owned();
        spec.openapi_inferred = inferred;
        spec.openapi_commit = commit.to_owned();
        match self.playground_rules()?.validate_spec(&mut spec) {
            Ok(()) => {}
            Err(SpecError::Invalid(msg)) => return Err(AppError::invalid("openapi", msg)),
            Err(SpecError::Other(e)) => return Err(e),
        }
        let b = serde_json::to_value(&spec).map_err(AppError::internal)?;
        one(set_playground_spec(&self.pool, &b, pg.id).await)
    }

    /// The playground of the chat a run belongs to.
    pub async fn playground_for_run(&self, ws: Uuid, run_id: Uuid) -> Result<Playground, AppError> {
        let chat = chat_session_for_run(&self.pool, Some(run_id))
            .await
            .map_err(db)?
            .ok_or_else(|| AppError::conflict("playgrounds belong to chats"))?;
        get_chat_playground(&self.pool, chat.id, ws)
            .await
            .map_err(db)?
            .ok_or_else(|| {
                AppError::conflict(
                    "this chat has no playground yet; start one with start_playground",
                )
            })
    }

    /// Asks for a chat's playground to start again (with its last spec, in
    /// the chat's current workspace), reset its data, or stop. A chat with no
    /// playground to act on (Go's `pgx.ErrNoRows`, which its one caller turns
    /// into a 404) is [`AppError::NotFound`].
    pub async fn playground_action(
        &self,
        ws: Uuid,
        chat_id: Uuid,
        action: &str,
    ) -> Result<Playground, AppError> {
        let mut conn = self.pool.acquire().await.map_err(db)?;
        let Some(pg) = get_chat_playground(&mut *conn, chat_id, ws)
            .await
            .map_err(db)?
        else {
            if action == PLAYGROUND_START {
                return self.start_saved_playground(&mut conn, ws, chat_id).await;
            }
            return Err(AppError::not_found()); // the chat has none
        };
        match action {
            PLAYGROUND_STOP | PLAYGROUND_RESET => {
                let out = request_playground_action(&mut *conn, Some(action), chat_id, ws)
                    .await
                    .map_err(db)?;
                match out {
                    Some(out) => Ok(out),
                    None if action == PLAYGROUND_RESET => Err(AppError::conflict(
                        "the playground can only reset its data while it's running",
                    )),
                    None => Ok(pg), // already stopped
                }
            }
            PLAYGROUND_START => {
                if pg.state == "starting" || pg.state == "running" {
                    return Ok(pg);
                }
                let run_id = self.live_chat_workspace(&mut conn, ws, chat_id).await?;
                restart_stopped_playground(&mut *conn, Some(run_id), chat_id, ws)
                    .await
                    .map_err(db)?
                    .ok_or_else(AppError::not_found)
            }
            _ => Err(AppError::invalid("action", "must be start, reset or stop")),
        }
    }

    /// Starts a chat's first playground from the spec its repository last ran
    /// with, without an agent turn.
    async fn start_saved_playground(
        &self,
        conn: &mut PgConnection,
        ws: Uuid,
        chat_id: Uuid,
    ) -> Result<Playground, AppError> {
        let chat = get_chat_session(&mut *conn, chat_id, ws)
            .await
            .map_err(db)?
            .ok_or_else(AppError::not_found)?;
        let Some(spec) = self.saved_playground_spec(&chat).await? else {
            return Err(AppError::not_found()); // nothing to start
        };
        let run_id = self.live_chat_workspace(conn, ws, chat_id).await?;
        let b = serde_json::to_value(&spec).map_err(AppError::internal)?;
        one(qp::start_chat_playground(
            &mut *conn,
            &StartChatPlaygroundParams {
                workspace_id: ws,
                user_id: chat.created_by,
                chat_id: chat.id,
                run_id: Some(run_id),
                spec: b,
            },
        )
        .await)
    }

    /// The chat segment whose workspace a playground can run from: the
    /// current one, unless it ended (its workspace is then removed).
    async fn live_chat_workspace(
        &self,
        conn: &mut PgConnection,
        ws: Uuid,
        chat_id: Uuid,
    ) -> Result<Uuid, AppError> {
        let chat = get_chat_session(&mut *conn, chat_id, ws)
            .await
            .map_err(db)?
            .ok_or_else(AppError::not_found)?;
        let gone = AppError::conflict(
            "This chat's workspace was cleaned up after it went idle. Send a message and ask for the playground again.",
        );
        let Some(current) = chat.current_run_id else {
            return Err(AppError::conflict(
                "This chat has no workspace yet. Send a message first, then start the playground.",
            ));
        };
        let run = get_run(&mut *conn, current, ws)
            .await
            .map_err(db)?
            .ok_or_else(AppError::not_found)?;
        match run.state.as_str() {
            "completed" | "failed" | "cancelled" => Err(gone),
            _ => Ok(run.id),
        }
    }
}

/// Keeps the spec a repository's playground started with, so a person can
/// start one in any chat on it. An inferred document lives in this chat's
/// workspace only, so it isn't kept.
async fn save_playground_spec_for(
    conn: &mut PgConnection,
    ws: Uuid,
    chat: &ChatSession,
    mut spec: Spec,
) -> Result<(), AppError> {
    let Some(chat_repo) = &chat.repo_url else {
        return Ok(());
    };
    if spec.openapi_inferred {
        spec.openapi.clear();
        spec.openapi_inferred = false;
        spec.openapi_commit.clear();
    }
    spec.directory.clear();
    let b = serde_json::to_value(&spec).map_err(AppError::internal)?;
    save_playground_spec(&mut *conn, ws, &repo_key(chat_repo), &b, Some(chat.id))
        .await
        .map_err(db)
}

#[cfg(test)]
#[path = "playgrounds_tests.rs"]
mod tests;
