//! Agent identities and their versioned definitions (docs/dev/plan.md §6.1),
//! ported from `server/internal/agents/service.go`. The merge rules live in
//! [`vesper_harness::agentdef`].

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::Deserialize as _;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::agentdef::{self, Budget, HARNESS_CLAUDE_CODE, Mode, Resolved, Spec};

use super::assistant::KIND_ASSISTANT;
use super::store::{self, Agent, AgentDefinitionVersion};
use crate::personas::store as persona_store;

/// The agent service (Go `agents.Service`).
#[derive(Debug, Clone)]
pub struct Service {
    pub pool: PgPool,
}

/// The part of an agent that isn't versioned with the definition.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Identity {
    pub name: String,
    pub role: String,
    pub specialty: String,
    pub color_index: i32,
}

/// A persona's work record: it takes tickets.
pub const KIND_MAIN: &str = "main";

impl Identity {
    fn normalize(&mut self) -> Result<(), AppError> {
        self.name = self.name.trim().to_owned();
        self.role = self.role.trim().to_owned();
        self.specialty = self.specialty.trim().to_owned();
        if self.name.is_empty() || self.name.chars().count() > 40 {
            return Err(AppError::invalid(
                "name",
                "is required (at most 40 characters)",
            ));
        }
        if !(0..=7).contains(&self.color_index) {
            return Err(AppError::invalid(
                "color_index",
                "must be 0–7 (the fixed identity palette)",
            ));
        }
        Ok(())
    }
}

/// Maps `agentdef` validation onto the API's error type.
pub(crate) fn to_app_err(err: agentdef::ValidationError) -> AppError {
    AppError::invalid(err.field, err.msg)
}

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

/// Reads a stored definition. Stored specs were normalized on save.
pub fn decode_spec(raw: &serde_json::Value) -> Result<Spec, serde_json::Error> {
    Spec::deserialize(raw)
}

/// What a new agent starts with: read and write the repo, run tests,
/// anything touching shared environments needs a person.
pub fn default_spec() -> Spec {
    let mut s = Spec {
        harness: HARNESS_CLAUDE_CODE.to_owned(),
        model: "sonnet-5.5".to_owned(),
        instructions: "Post a plan with vesper.post_plan before editing anything.\n".to_owned(),
        scopes: BTreeMap::from([
            ("repo:read".to_owned(), Mode::Allowed),
            ("repo:write".to_owned(), Mode::Allowed),
            ("tests:run".to_owned(), Mode::Allowed),
            ("db:migrate".to_owned(), Mode::RequiresApproval),
            ("deploy:staging".to_owned(), Mode::Denied),
        ]),
        budget: Budget {
            max_runtime: "2h".to_owned(),
            max_turns: 20,
        },
        ..Spec::default()
    };
    // The literal above is valid; normalizing only fills defaults.
    let _ = s.normalize();
    s
}

/// Appends a definition version and makes it current. `at` backdates it
/// (seeding only).
pub async fn write_version(
    conn: &mut PgConnection,
    a: &Agent,
    id: &Identity,
    spec: &Spec,
    note: &str,
    by: Option<Uuid>,
    at: Option<DateTime<Utc>>,
) -> Result<Agent, AppError> {
    let raw = serde_json::to_value(spec).map_err(AppError::internal)?;
    let v = store::create_definition_version(&mut *conn, a.id, &raw, note.trim(), by, at)
        .await
        .map_err(db)?;
    store::update_agent_from_definition(
        &mut *conn,
        &store::UpdateAgentFromDefinitionParams {
            id: a.id,
            name: id.name.clone(),
            role: id.role.clone(),
            specialty: id.specialty.clone(),
            color_index: id.color_index,
            model: spec.model.clone(),
            // Go's int32() conversion; normalize bounds max_concurrency.
            max_concurrency: spec.max_concurrency as i32,
            current_definition_version_id: Some(v.id),
        },
    )
    .await
    .map_err(db)?
    .ok_or_else(|| AppError::internal("no rows in result set"))
}

impl Service {
    /// Writes a new immutable version (the "Save as v8" button). Runs
    /// already in progress keep their snapshot (§6.4).
    pub async fn save_definition(
        &self,
        ws: Uuid,
        by: Uuid,
        handle: &str,
        mut id: Identity,
        mut spec: Spec,
        note: &str,
    ) -> Result<Agent, AppError> {
        id.normalize()?;
        spec.normalize().map_err(to_app_err)?;
        let mut tx = self.pool.begin().await.map_err(db)?;
        let cur = store::lock_agent_by_handle(&mut *tx, ws, handle)
            .await
            .map_err(db)?
            .ok_or(AppError::NotFound)?;
        if cur.kind == KIND_ASSISTANT {
            return Err(AppError::conflict(
                "the Personal Assistant's definition is managed by Vesper",
            ));
        }
        // The persona owns the name: its profile renames both.
        let owner_persona = persona_store::persona_owner_of(&mut *tx, cur.id, ws)
            .await
            .map_err(db)?;
        if let Some(p) = &owner_persona {
            id.name = p.name.clone();
        }
        let a = write_version(&mut tx, &cur, &id, &spec, note, Some(by), None).await?;
        if let Some(p) = owner_persona {
            let effort = spec.effort();
            if p.default_harness != spec.harness
                || p.default_model != spec.model
                || p.default_effort != effort
            {
                persona_store::sync_persona_default_model(
                    &mut *tx,
                    p.id,
                    ws,
                    &spec.harness,
                    &spec.model,
                    effort,
                )
                .await
                .map_err(db)?
                .ok_or_else(|| AppError::internal("no rows in result set"))?;
            }
        }
        tx.commit().await.map_err(db)?;
        Ok(a)
    }

    /// Archives an agent: it disappears from lists and can't be assigned or
    /// delegated to, but its runs and chats stay intact. Refused while the
    /// agent has a run in progress.
    pub async fn delete(&self, ws: Uuid, handle: &str) -> Result<(), AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let a = store::lock_agent_by_handle(&mut *tx, ws, handle)
            .await
            .map_err(db)?
            .ok_or(AppError::NotFound)?;
        if a.kind == KIND_ASSISTANT {
            return Err(AppError::conflict(
                "the Personal Assistant can't be deleted",
            ));
        }
        let runs = store::count_active_runs_for_agent(&mut *tx, a.id)
            .await
            .map_err(db)?;
        if runs > 0 {
            return Err(AppError::conflict(format!(
                "@{} has {runs} run(s) in progress; wait for them to finish or cancel them before deleting it",
                a.handle
            )));
        }
        store::revoke_agent_tokens_for_agent(&mut *tx, a.id)
            .await
            .map_err(db)?;
        store::archive_agent(&mut *tx, a.id).await.map_err(db)?;
        tx.commit().await.map_err(db)
    }
}

/// The agent's current definition and its version row (`None`, with the
/// default spec, for an agent that never saved one).
pub async fn current_spec(
    conn: &mut PgConnection,
    a: &Agent,
) -> Result<(Spec, Option<AgentDefinitionVersion>), AppError> {
    let Some(version_id) = a.current_definition_version_id else {
        return Ok((default_spec(), None));
    };
    let v = store::get_definition_version(conn, version_id)
        .await
        .map_err(db)?
        .ok_or_else(|| AppError::internal("no rows in result set"))?;
    let spec = decode_spec(&v.spec).map_err(AppError::internal)?;
    Ok((spec, Some(v)))
}

/// Resolves the agent's current definition. (Go's unused workspace and
/// project key arguments are dropped.)
pub async fn resolve(conn: &mut PgConnection, a: &Agent) -> Result<Resolved, AppError> {
    let (spec, _) = current_spec(conn, a).await?;
    Ok(agentdef::resolve(&spec, None))
}

/// [`resolve`] for callers about to start work: a target the runner cannot
/// execute fails here with a field error instead of in the queue.
pub async fn resolve_runnable(conn: &mut PgConnection, a: &Agent) -> Result<Resolved, AppError> {
    let r = resolve(conn, a).await?;
    r.validate()
        .map_err(|e| AppError::invalid("model", e.to_string()))?;
    Ok(r)
}
