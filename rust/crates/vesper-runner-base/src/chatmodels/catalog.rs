//! The chat model catalog and selection validation.
//!
//! Cancellation of discovery is dropping the future, and the current-login-only
//! marker is the explicit [`PlanQuery::current_login_only`].

use std::sync::Arc;

use futures_util::future::{BoxFuture, join_all};
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::agentdef::HARNESS_ANTIGRAVITY;
use vesper_harness::gocompat::go_quote;

use super::auto::{MODEL_AUTO, remember_offered};
use super::discovery::discover;
use super::local::{discover_local, filter_antigravity_models};
use super::subscription::subscription_login;
use super::{
    CHAT_HARNESSES, DiscoverError, Harness, Model, fallback_efforts, key_secret, label, store,
};

/// A `request` effort that clears a chat's effort back to automatic.
pub const EFFORT_DEFAULT: &str = "default";

const DISCOVERY_FAILED: &str =
    "model discovery failed; check provider credentials and connectivity";
const CLI_FAILED: &str = "Could not read models from the local CLI. Check that it is installed and signed in on the API host.";

/// Lists a harness's models with a key:
/// `(harness, key)`.
pub type DiscoverFn = Arc<
    dyn Fn(String, String) -> BoxFuture<'static, Result<Vec<Model>, DiscoverError>> + Send + Sync,
>;

/// A plan-login listing request (the arguments of `Catalog::plan_models` plus
/// the current-login-only marker).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanQuery {
    pub ws: Uuid,
    pub harness: String,
    /// May block for a runner's answer; otherwise only queue the request.
    pub wait: bool,
    /// Answer only with models listed for the login stored now, never an
    /// earlier login's while it refreshes: Verify must not pass a new login
    /// on the strength of the old one.
    pub current_login_only: bool,
    /// Ignore any fresh cache or failure backoff, queue a new listing, and
    /// wait for the runner's answer (falling back to cached models on timeout).
    pub force_refresh: bool,
}

/// Lists a plan login's models through a runner (see
/// [`super::QueuedListings`]). Its errors are shown to the person, so they
/// must be public-safe.
pub type PlanModelsFn =
    Arc<dyn Fn(PlanQuery) -> BoxFuture<'static, Result<Vec<Model>, DiscoverError>> + Send + Sync>;

/// The one operation the catalog needs from the secrets service
/// (`Reveal`), which isn't ported yet: decrypt a workspace secret by name.
pub trait SecretReader: Send + Sync {
    fn reveal<'a>(&'a self, ws: Uuid, name: &'a str) -> BoxFuture<'a, Result<String, AppError>>;
}

/// Lists and validates chat selections.
#[derive(Clone, Default)]
pub struct Catalog {
    /// Mirrors the runner: a harness without its API-key secret can't run,
    /// so it is reported unavailable.
    pub require_key: bool,
    pub secrets: Option<Arc<dyn SecretReader>>,
    /// Overrides discovery entirely (tests and fixed catalogs).
    pub discover: Option<DiscoverFn>,
    /// Lists a saved plan login's models where the API has no CLI, by
    /// asking a runner. `discover`, when set, takes precedence.
    pub plan_models: Option<PlanModelsFn>,
}

impl std::fmt::Debug for Catalog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Catalog")
            .field("require_key", &self.require_key)
            .field("secrets", &self.secrets.is_some())
            .field("discover", &self.discover.is_some())
            .field("plan_models", &self.plan_models.is_some())
            .finish()
    }
}

/// A chat's harness, model and reasoning effort ("" is automatic: the
/// effort is picked each turn). `auto_model` routes the model per turn;
/// `model` is then the one the next turn starts on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    pub harness: String,
    pub model: String,
    pub effort: String,
    pub auto_model: bool,
}

/// The first half of a harness's listing: key checks that need the
/// database, before discovery that may wait on a runner.
enum Step {
    Done(Harness),
    Discover { h: Harness, key: String },
}

fn no_db() -> AppError {
    AppError::internal("chatmodels: checking harness keys needs a database connection")
}

impl Catalog {
    /// Live harness models in display order. Credentials stay server-side;
    /// unavailable harnesses have no models and a public reason. It never
    /// waits on a runner, so it is safe inside a transaction: a plan login
    /// whose models aren't known yet is reported as still being checked.
    ///
    /// `db` may be `None` when `require_key` is off.
    pub async fn list(
        &self,
        db: Option<&mut PgConnection>,
        ws: Uuid,
    ) -> Result<Vec<Harness>, AppError> {
        self.list_inner(db, ws, false, false).await
    }

    /// [`Catalog::list`] for callers outside any transaction: a plan login
    /// with no models yet waits briefly for a runner to list them.
    pub async fn list_waiting(
        &self,
        db: Option<&mut PgConnection>,
        ws: Uuid,
    ) -> Result<Vec<Harness>, AppError> {
        self.list_inner(db, ws, true, false).await
    }

    /// Forces a fresh model/effort load across all supported harnesses (plan
    /// logins, API keys, and enabled local providers), waiting for runners to
    /// answer and falling back to cached listings on timeout.
    pub async fn refresh(
        &self,
        db: Option<&mut PgConnection>,
        ws: Uuid,
    ) -> Result<Vec<Harness>, AppError> {
        self.list_inner(db, ws, true, true).await
    }

    async fn list_inner(
        &self,
        mut db: Option<&mut PgConnection>,
        ws: Uuid,
        wait: bool,
        force_refresh: bool,
    ) -> Result<Vec<Harness>, AppError> {
        let mut out = Vec::with_capacity(CHAT_HARNESSES.len() + 1);
        if wait {
            // Discovery runs concurrently, so the worst case is one wait
            // rather than one per harness; the key checks share `db`, so
            // they run first, in order.
            let mut steps = Vec::with_capacity(CHAT_HARNESSES.len());
            for name in CHAT_HARNESSES {
                steps.push(self.prepare(db.as_deref_mut(), ws, name).await?);
            }
            out.extend(
                join_all(
                    steps
                        .into_iter()
                        .map(|s| self.finish(s, ws, true, false, force_refresh)),
                )
                .await,
            );
        } else {
            for name in CHAT_HARNESSES {
                let step = self.prepare(db.as_deref_mut(), ws, name).await?;
                out.push(self.finish(step, ws, false, false, force_refresh).await);
            }
        }
        remember_offered(ws, &out);
        Ok(out)
    }

    /// Runs discovery for one harness, waiting like
    /// [`Catalog::list_waiting`]: the Welcome Wizard's "Verify". `None` for
    /// a harness chats don't support.
    pub async fn check(
        &self,
        db: Option<&mut PgConnection>,
        ws: Uuid,
        name: &str,
    ) -> Result<Option<Harness>, AppError> {
        if !CHAT_HARNESSES.contains(&name) {
            return Ok(None);
        }
        let h = self.harness(db, ws, name, true, true).await?;
        remember_offered(ws, std::slice::from_ref(&h));
        Ok(Some(h))
    }

    /// The models a candidate API key (not a plan login) would offer,
    /// before anything stores it. The error is public-safe.
    pub async fn check_key(&self, name: &str, key: &str) -> Result<Vec<Model>, DiscoverError> {
        let res = match &self.discover {
            Some(d) => d(name.to_string(), key.to_string()).await,
            None => discover(name, key).await,
        };
        res.map_err(|_| DiscoverError::msg(DISCOVERY_FAILED))
    }

    /// Whether a harness key value is a subscription login (which only a
    /// runner can list) rather than an API key.
    pub fn plan_login(harness: &str, key: &str) -> bool {
        subscription_login(harness, key)
    }

    pub(crate) async fn harness(
        &self,
        db: Option<&mut PgConnection>,
        ws: Uuid,
        name: &str,
        wait: bool,
        current_login_only: bool,
    ) -> Result<Harness, AppError> {
        let step = self.prepare(db, ws, name).await?;
        Ok(self.finish(step, ws, wait, current_login_only, false).await)
    }

    async fn prepare(
        &self,
        db: Option<&mut PgConnection>,
        ws: Uuid,
        name: &str,
    ) -> Result<Step, AppError> {
        let mut h = Harness {
            harness: name.to_string(),
            label: label(name).to_string(),
            available: true,
            ..Harness::default()
        };
        let secret = key_secret(name);
        if self.require_key {
            let db = db.ok_or_else(no_db)?;
            if !store::secret_exists(db, ws, secret)
                .await
                .map_err(AppError::internal)?
            {
                h.available = false;
                h.unavailable_reason = format!("no {secret} secret");
                return Ok(Step::Done(h));
            }
        }
        let mut key = String::new();
        if self.require_key
            && let Some(secrets) = &self.secrets
        {
            match secrets.reveal(ws, secret).await {
                Ok(k) => key = k,
                Err(_) => {
                    h.available = false;
                    h.unavailable_reason =
                        format!("model discovery requires a readable {secret} secret");
                    return Ok(Step::Done(h));
                }
            }
        }
        Ok(Step::Discover { h, key })
    }

    async fn finish(
        &self,
        step: Step,
        ws: Uuid,
        wait: bool,
        current_login_only: bool,
        force_refresh: bool,
    ) -> Harness {
        let (mut h, key) = match step {
            Step::Done(h) => return h,
            Step::Discover { h, key } => (h, key),
        };
        // Provider model APIs don't take subscription logins, so those list
        // models through the CLI, like local mode.
        let via_cli = !self.require_key || subscription_login(&h.harness, &key);
        let mut queued = false;
        let res = match (&self.discover, &self.plan_models) {
            (Some(d), _) => d(h.harness.clone(), key).await,
            (None, Some(pm)) if via_cli && self.require_key => {
                queued = true;
                pm(PlanQuery {
                    ws,
                    harness: h.harness.clone(),
                    wait,
                    current_login_only,
                    force_refresh,
                })
                .await
            }
            (None, _) if via_cli => discover_local(&h.harness, &key).await,
            (None, _) => discover(&h.harness, &key).await,
        };
        let res = res.map(|models| {
            if h.harness == HARNESS_ANTIGRAVITY {
                filter_antigravity_models(models)
            } else {
                models
            }
        });
        match res {
            Err(e) => {
                h.available = false;
                h.checking = e == DiscoverError::StillChecking;
                h.unavailable_reason = if queued {
                    e.to_string()
                } else if via_cli {
                    CLI_FAILED.to_string()
                } else {
                    DISCOVERY_FAILED.to_string()
                };
            }
            Ok(models) if models.is_empty() => {
                h.available = false;
                h.unavailable_reason = "no chat models available".to_string();
            }
            Ok(models) => h.models = models,
        }
        h
    }

    /// Validates a requested selection against the catalog. Empty fields
    /// fall back to `cur`: an empty harness keeps the current one, and an
    /// empty model keeps the current one unless the harness changes, when
    /// it is the new harness's default. An empty effort keeps the current
    /// one when the selected model offers it (else the harness default), and
    /// [`EFFORT_DEFAULT`] clears it. [`MODEL_AUTO`] turns automatic routing
    /// on, starting from the current model (the default when the harness
    /// changes); any other harness or model turns it off. Errors are
    /// validation errors on `harness`, `model` or `effort`.
    pub async fn resolve(
        &self,
        db: Option<&mut PgConnection>,
        ws: Uuid,
        cur: &Selection,
        req: &Selection,
    ) -> Result<Selection, AppError> {
        if req.harness.is_empty() && req.model.is_empty() && req.effort.is_empty() {
            if cur.harness.is_empty() {
                return Err(AppError::invalid(
                    "harness",
                    "select a harness for this chat before sending a message",
                ));
            }
            return Ok(cur.clone());
        }
        let list = self.list(db, ws).await?;
        let mut auto = cur.auto_model;
        let mut req_model = req.model.as_str();
        if req_model == MODEL_AUTO {
            auto = true;
            req_model = "";
        } else if !req_model.is_empty() || !req.harness.is_empty() {
            auto = false;
        }
        let (h, m) = resolve_model(&list, &cur.harness, &cur.model, &req.harness, req_model)?;
        let mut out = Selection {
            harness: h.harness.clone(),
            model: m.clone(),
            effort: cur.effort.clone(),
            auto_model: auto,
        };
        // A model the catalog doesn't list (the definition's alias) may take
        // any effort the harness supports.
        let mut efforts = fallback_efforts(&h.harness);
        for x in h.models.iter().filter(|x| x.id == m) {
            efforts = x.efforts.clone();
        }
        match req.effort.as_str() {
            "" => {
                if !efforts.contains(&out.effort) {
                    out.effort.clear();
                }
            }
            EFFORT_DEFAULT => out.effort.clear(),
            e => {
                if !efforts.iter().any(|x| x == e) {
                    return Err(AppError::invalid(
                        "effort",
                        format!("{m} doesn't offer effort {}", go_quote(e)),
                    ));
                }
                out.effort = e.to_string();
            }
        }
        Ok(out)
    }
}

fn resolve_model<'a>(
    list: &'a [Harness],
    current_harness: &str,
    current_model: &str,
    req_harness: &str,
    req_model: &str,
) -> Result<(&'a Harness, String), AppError> {
    let harness_name = if req_harness.is_empty() {
        current_harness
    } else {
        req_harness
    };
    let mut model = current_model.to_string();
    let Some(h) = list.iter().rev().find(|h| h.harness == harness_name) else {
        return Err(AppError::invalid(
            "harness",
            format!("unknown harness {}", go_quote(req_harness)),
        ));
    };
    if !h.available {
        return Err(AppError::invalid(
            "harness",
            format!("{} is unavailable: {}", h.label, h.unavailable_reason),
        ));
    }
    if !req_model.is_empty() {
        model = req_model.to_string();
    } else if harness_name != current_harness {
        for m in h.models.iter().filter(|m| m.default) {
            model = m.id.clone();
        }
    }
    // Restating the current model is the same as omitting it: the
    // definition's model (e.g. "opus-5.5") is an alias the live catalog may
    // not list.
    if harness_name == current_harness && (req_model.is_empty() || req_model == current_model) {
        return Ok((h, model));
    }
    if h.models.iter().any(|m| m.id == model) {
        return Ok((h, model));
    }
    Err(AppError::invalid(
        "model",
        format!("unknown model {} for {}", go_quote(&model), h.label),
    ))
}
