//! War Room session CRUD, queue claiming, and 3-phase blind deliberation
//! engine ported from `server/internal/warroom/service.go`.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use futures_util::future::join_all;
use sqlx::PgPool;
use uuid::Uuid;
use vesper_core::error::AppError;

use super::panel::{combine_session_personas, normalize_ephemeral_personas};
use super::store::row_to_session;
use super::synthesis::{build_synthesis, clean_string_slice, dedupe_uuids, default_persona_runner};
use super::types::{
    CreateSessionInput, DecisionNoteStore, DecisionReminderStore, MAX_PERSONAS, MIN_PERSONAS,
    PHASE_ALL, PHASE_BLIND, PHASE_RED_TEAM, PHASE_SYNTHESIZE, PanelSuggester, PersonaProfile,
    PersonaPromptRequest, PersonaRunner, STATUS_BLIND_RUNNING, STATUS_DRAFT, STATUS_FAILED,
    STATUS_QUEUED, STATUS_READY, STATUS_RED_TEAM_RUNNING, STATUS_SYNTHESIZING, Session,
    SessionDetail,
};

const DEFAULT_SESSION_LIMIT: i64 = 50;
const MAX_SESSION_LIMIT: i64 = 200;

pub(crate) const SESSION_SELECT_COLS: &str = r#"
    id, workspace_id, user_id, space_id, title, prompt, context_summary,
    linked_paths, repo_url, status, requested_phase, default_model, persona_models_json,
    persona_ids, ephemeral_personas_json, synthesis_json, error_message, created_at, updated_at
"#;

/// Splits a War Room model spec (`"harness:model"`) into `(harness, model)`.
pub fn parse_model_spec(raw: &str) -> (String, String) {
    let s = raw.trim();
    if s.is_empty() || s.eq_ignore_ascii_case("default") || s.eq_ignore_ascii_case("auto") {
        return (String::new(), String::new());
    }
    if let Some((prefix, rest)) = s.split_once(':') {
        let p = prefix.trim().to_ascii_lowercase();
        let r = rest.trim().to_string();
        if matches!(
            p.as_str(),
            "claude_code" | "codex" | "antigravity" | "local"
        ) {
            return (p, r);
        }
    }
    (String::new(), s.to_string())
}

/// Formats a `(harness, model)` pair as `"harness:model"`.
pub fn format_model_spec(harness_name: &str, model_id: &str) -> String {
    let h = harness_name.trim().to_ascii_lowercase();
    let m = model_id.trim();
    if h.is_empty()
        || m.is_empty()
        || m.eq_ignore_ascii_case("auto")
        || m.eq_ignore_ascii_case("default")
    {
        return String::new();
    }
    if m.to_ascii_lowercase().starts_with(&format!("{h}:")) {
        return m.to_string();
    }
    format!("{h}:{m}")
}

pub(crate) fn clean_persona_models(in_map: &HashMap<String, String>) -> HashMap<String, String> {
    let mut out = HashMap::with_capacity(in_map.len());
    for (k, v) in in_map {
        let id = k.trim();
        let spec = v.trim();
        if id.is_empty()
            || spec.is_empty()
            || spec.eq_ignore_ascii_case("default")
            || spec.eq_ignore_ascii_case("auto")
        {
            continue;
        }
        out.insert(id.to_string(), spec.to_string());
    }
    out
}

fn apply_session_models(sess: &Session, profiles: Vec<PersonaProfile>) -> Vec<PersonaProfile> {
    let default_model = sess.default_model.trim();
    profiles
        .into_iter()
        .map(|mut p| {
            if !p.ephemeral
                && let Some(ov) = sess.persona_models.get(&p.id.to_string())
                && !ov.trim().is_empty()
            {
                p.model = ov.trim().to_string();
            }
            if p.model.trim().is_empty() && !default_model.is_empty() {
                p.model = default_model.to_string();
            }
            p
        })
        .collect()
}

/// Orchestrates War Room sessions, isolated multi-persona deliberation, and the
/// Calibrated Decision Ledger.
pub struct Service {
    pub pool: PgPool,
    pub decision_notes: Option<Arc<dyn DecisionNoteStore>>,
    pub decision_reminders: Option<Arc<dyn DecisionReminderStore>>,
    pub runner: Option<Arc<dyn PersonaRunner>>,
    pub panel_suggester: Option<Arc<dyn PanelSuggester>>,
}

impl Service {
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            decision_notes: None,
            decision_reminders: None,
            runner: None,
            panel_suggester: None,
        }
    }

    pub async fn create_session(
        &self,
        ws: Uuid,
        user_id: Uuid,
        input: CreateSessionInput,
    ) -> Result<Session, AppError> {
        let title = input.title.trim().to_string();
        if title.is_empty() {
            return Err(AppError::invalid("title", "is required"));
        }
        let prompt = input.prompt.trim().to_string();
        if prompt.is_empty() {
            return Err(AppError::invalid("prompt", "is required"));
        }
        let persona_ids = dedupe_uuids(&input.persona_ids);
        let ephemerals = normalize_ephemeral_personas(&input.ephemeral_personas)?;
        let total = persona_ids.len() + ephemerals.len();
        if total < MIN_PERSONAS {
            return Err(AppError::invalid(
                "persona_ids",
                format!("select or generate at least {MIN_PERSONAS} personas"),
            ));
        }
        if total > MAX_PERSONAS {
            return Err(AppError::invalid(
                "persona_ids",
                format!("select or generate at most {MAX_PERSONAS} personas"),
            ));
        }

        let profiles = self.load_personas(ws, user_id, &persona_ids).await?;
        if profiles.len() != persona_ids.len() {
            return Err(AppError::invalid(
                "persona_ids",
                "one or more selected personas were not found",
            ));
        }

        let ephemerals_json = serde_json::to_value(&ephemerals).map_err(AppError::internal)?;
        let persona_models = clean_persona_models(&input.persona_models);
        let persona_models_json =
            serde_json::to_value(&persona_models).map_err(AppError::internal)?;
        let default_model = {
            let m = input.default_model.trim();
            if m.eq_ignore_ascii_case("default") || m.eq_ignore_ascii_case("auto") {
                String::new()
            } else {
                m.to_string()
            }
        };
        let linked_paths = clean_string_slice(&input.linked_paths);

        let sql = format!(
            r#"
            INSERT INTO war_room_sessions (
                workspace_id, user_id, space_id, title, prompt, context_summary,
                linked_paths, repo_url, status, requested_phase, default_model, persona_models_json,
                persona_ids, ephemeral_personas_json
            ) VALUES (
                $1, $2, $3, $4, $5, $6,
                $7, $8, $9, '', $10, $11,
                $12, $13
            )
            RETURNING {SESSION_SELECT_COLS}
            "#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(ws)
            .bind(user_id)
            .bind(input.space_id)
            .bind(&title)
            .bind(&prompt)
            .bind(input.context_summary.trim())
            .bind(&linked_paths)
            .bind(input.repo_url.trim())
            .bind(STATUS_DRAFT)
            .bind(&default_model)
            .bind(&persona_models_json)
            .bind(&persona_ids)
            .bind(&ephemerals_json)
            .fetch_one(&self.pool)
            .await
            .map_err(AppError::internal)?;

        let mut sess = row_to_session(&row).map_err(AppError::internal)?;
        sess.personas = apply_session_models(
            &sess,
            combine_session_personas(&profiles, &sess.ephemeral_personas),
        );
        Ok(sess)
    }

    pub async fn list_sessions(
        &self,
        ws: Uuid,
        user_id: Uuid,
        limit: i64,
    ) -> Result<Vec<Session>, AppError> {
        let limit = if limit <= 0 {
            DEFAULT_SESSION_LIMIT
        } else {
            limit.min(MAX_SESSION_LIMIT)
        };
        let sql = format!(
            "SELECT {SESSION_SELECT_COLS} FROM war_room_sessions \
             WHERE workspace_id = $1 AND user_id = $2 \
             ORDER BY updated_at DESC LIMIT $3"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(ws)
            .bind(user_id)
            .bind(limit)
            .fetch_all(&self.pool)
            .await
            .map_err(AppError::internal)?;

        let mut out = Vec::with_capacity(rows.len());
        let mut all_persona_ids = Vec::new();
        for row in rows {
            let sess = row_to_session(&row).map_err(AppError::internal)?;
            all_persona_ids.extend_from_slice(&sess.persona_ids);
            out.push(sess);
        }

        let by_id: HashMap<Uuid, PersonaProfile> = if all_persona_ids.is_empty() {
            HashMap::new()
        } else {
            self.load_personas(ws, user_id, &dedupe_uuids(&all_persona_ids))
                .await?
                .into_iter()
                .map(|p| (p.id, p))
                .collect()
        };

        for sess in &mut out {
            let saved: Vec<PersonaProfile> = sess
                .persona_ids
                .iter()
                .filter_map(|pid| by_id.get(pid).cloned())
                .collect();
            sess.personas = apply_session_models(
                sess,
                combine_session_personas(&saved, &sess.ephemeral_personas),
            );
        }
        Ok(out)
    }

    pub async fn get_session(
        &self,
        ws: Uuid,
        user_id: Uuid,
        session_id: Uuid,
    ) -> Result<SessionDetail, AppError> {
        let mut sess = self.get_session_row(ws, user_id, session_id).await?;
        let saved = self.load_personas(ws, user_id, &sess.persona_ids).await?;
        let profiles = apply_session_models(
            &sess,
            combine_session_personas(&saved, &sess.ephemeral_personas),
        );
        sess.personas = profiles.clone();

        let entries = self.list_entries(ws, session_id, "").await?;
        let mut blind_entries = Vec::new();
        let mut red_team_entries = Vec::new();
        for e in entries {
            match e.phase.as_str() {
                PHASE_BLIND => blind_entries.push(e),
                PHASE_RED_TEAM => red_team_entries.push(e),
                _ => {}
            }
        }
        let linked_decisions = self
            .list_decisions_for_session(ws, user_id, session_id)
            .await?;

        Ok(SessionDetail {
            session: sess,
            personas: profiles,
            blind_entries,
            red_team_entries,
            linked_decisions,
        })
    }

    pub async fn delete_session(
        &self,
        ws: Uuid,
        user_id: Uuid,
        session_id: Uuid,
    ) -> Result<(), AppError> {
        let res = sqlx::query(
            "DELETE FROM war_room_sessions WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
        )
        .bind(session_id)
        .bind(ws)
        .bind(user_id)
        .execute(&self.pool)
        .await
        .map_err(AppError::internal)?;
        if res.rows_affected() == 0 {
            return Err(AppError::not_found());
        }
        Ok(())
    }

    pub async fn enqueue_deliberation(
        &self,
        ws: Uuid,
        user_id: Uuid,
        session_id: Uuid,
        phase: &str,
    ) -> Result<SessionDetail, AppError> {
        let norm_phase = {
            let p = phase.trim().to_ascii_lowercase();
            if p.is_empty() { PHASE_ALL.into() } else { p }
        };
        if !matches!(
            norm_phase.as_str(),
            PHASE_ALL | PHASE_BLIND | PHASE_RED_TEAM | PHASE_SYNTHESIZE
        ) {
            return Err(AppError::invalid(
                "phase",
                "must be all, blind, red_team, or synthesize",
            ));
        }

        let sess = self.get_session_row(ws, user_id, session_id).await?;
        if sess.persona_ids.len() + sess.ephemeral_personas.len() < MIN_PERSONAS {
            return Err(AppError::invalid(
                "persona_ids",
                format!("session requires at least {MIN_PERSONAS} personas"),
            ));
        }
        if norm_phase == PHASE_RED_TEAM || norm_phase == PHASE_SYNTHESIZE {
            let blind = self.list_entries(ws, sess.id, PHASE_BLIND).await?;
            if norm_phase == PHASE_RED_TEAM && blind.len() < MIN_PERSONAS {
                return Err(AppError::conflict(format!(
                    "run the blind phase first; at least {MIN_PERSONAS} blind entries are required for red-team cross-examination"
                )));
            }
            if norm_phase == PHASE_SYNTHESIZE && blind.is_empty() {
                return Err(AppError::conflict(
                    "run the blind phase before synthesizing",
                ));
            }
        }

        sqlx::query(
            r#"
            UPDATE war_room_sessions
            SET status = $4, requested_phase = $5, error_message = '', updated_at = now()
            WHERE id = $1 AND workspace_id = $2 AND user_id = $3
            "#,
        )
        .bind(session_id)
        .bind(ws)
        .bind(user_id)
        .bind(STATUS_QUEUED)
        .bind(&norm_phase)
        .execute(&self.pool)
        .await
        .map_err(AppError::internal)?;

        self.get_session(ws, user_id, session_id).await
    }

    /// Atomically claims the oldest queued War Room session for execution.
    pub async fn claim_queued_session(&self) -> Result<Option<(Session, String)>, AppError> {
        let mut tx = self.pool.begin().await.map_err(AppError::internal)?;
        let sql = format!(
            "SELECT {SESSION_SELECT_COLS} FROM war_room_sessions \
             WHERE status = $1 ORDER BY updated_at ASC LIMIT 1 FOR UPDATE SKIP LOCKED"
        );
        let Some(row) = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(STATUS_QUEUED)
            .fetch_optional(&mut *tx)
            .await
            .map_err(AppError::internal)?
        else {
            return Ok(None);
        };

        let mut sess = row_to_session(&row).map_err(AppError::internal)?;
        let phase = {
            let p = sess.requested_phase.trim().to_ascii_lowercase();
            if p.is_empty() { PHASE_ALL.into() } else { p }
        };
        let next_status = match phase.as_str() {
            PHASE_RED_TEAM => STATUS_RED_TEAM_RUNNING,
            PHASE_SYNTHESIZE => STATUS_SYNTHESIZING,
            _ => STATUS_BLIND_RUNNING,
        };
        sqlx::query(
            "UPDATE war_room_sessions SET status = $2, requested_phase = '', error_message = '', updated_at = now() WHERE id = $1",
        )
        .bind(sess.id)
        .bind(next_status)
        .execute(&mut *tx)
        .await
        .map_err(AppError::internal)?;
        tx.commit().await.map_err(AppError::internal)?;

        sess.status = next_status.into();
        sess.requested_phase.clear();
        Ok(Some((sess, phase)))
    }

    pub async fn recover_stuck_sessions(&self) -> Result<(), AppError> {
        sqlx::query(
            r#"
            UPDATE war_room_sessions
            SET status = $1,
                requested_phase = '',
                error_message = 'Runner restarted while deliberation was in progress. Re-run to continue.',
                updated_at = now()
            WHERE status IN ($2, $3, $4)
            "#,
        )
        .bind(STATUS_FAILED)
        .bind(STATUS_BLIND_RUNNING)
        .bind(STATUS_RED_TEAM_RUNNING)
        .bind(STATUS_SYNTHESIZING)
        .execute(&self.pool)
        .await
        .map_err(AppError::internal)?;
        Ok(())
    }

    /// Runs one or all phases (`""`, `"all"`, `"blind"`, `"red_team"`,
    /// `"synthesize"`) while enforcing strict blind isolation in Phase 1.
    pub async fn run_deliberation(
        &self,
        ws: Uuid,
        user_id: Uuid,
        session_id: Uuid,
        phase: &str,
    ) -> Result<SessionDetail, AppError> {
        let norm_phase = {
            let p = phase.trim().to_ascii_lowercase();
            if p.is_empty() { PHASE_ALL.into() } else { p }
        };
        if !matches!(
            norm_phase.as_str(),
            PHASE_ALL | PHASE_BLIND | PHASE_RED_TEAM | PHASE_SYNTHESIZE
        ) {
            return Err(AppError::invalid(
                "phase",
                "must be all, blind, red_team, or synthesize",
            ));
        }

        let sess = self.get_session_row(ws, user_id, session_id).await?;
        if sess.persona_ids.len() + sess.ephemeral_personas.len() < MIN_PERSONAS {
            return Err(AppError::invalid(
                "persona_ids",
                format!("session requires at least {MIN_PERSONAS} personas"),
            ));
        }
        let saved = self.load_personas(ws, user_id, &sess.persona_ids).await?;
        let profiles = apply_session_models(
            &sess,
            combine_session_personas(&saved, &sess.ephemeral_personas),
        );
        if profiles.len() < MIN_PERSONAS {
            return Err(AppError::conflict(format!(
                "fewer than {MIN_PERSONAS} active personas remain for this session"
            )));
        }

        let run_blind = norm_phase == PHASE_ALL || norm_phase == PHASE_BLIND;
        let run_red_team = norm_phase == PHASE_ALL || norm_phase == PHASE_RED_TEAM;
        let run_synthesize = norm_phase == PHASE_ALL || norm_phase == PHASE_SYNTHESIZE;

        if run_blind
            && let Err(err) = self
                .run_blind_phase(ws, user_id, &sess, &profiles, norm_phase == PHASE_ALL)
                .await
        {
            self.mark_session_failed(ws, user_id, session_id, &err.to_string())
                .await;
            return Err(err);
        }
        if run_red_team
            && let Err(err) = self.run_red_team_phase(ws, user_id, &sess, &profiles).await
        {
            self.mark_session_failed(ws, user_id, session_id, &err.to_string())
                .await;
            return Err(err);
        }
        if run_synthesize {
            if let Err(err) = self
                .run_synthesize_phase(ws, user_id, &sess, &profiles)
                .await
            {
                self.mark_session_failed(ws, user_id, session_id, &err.to_string())
                    .await;
                return Err(err);
            }
        } else {
            self.set_session_status(ws, user_id, session_id, STATUS_READY, "")
                .await?;
        }

        self.get_session(ws, user_id, session_id).await
    }

    async fn run_persona(
        &self,
        req: PersonaPromptRequest,
    ) -> Result<super::types::PersonaPromptResponse, String> {
        match &self.runner {
            Some(r) => r.run(req).await,
            None => Ok(default_persona_runner(&req)),
        }
    }

    async fn run_blind_phase(
        &self,
        ws: Uuid,
        user_id: Uuid,
        sess: &Session,
        profiles: &[PersonaProfile],
        clear_red_team: bool,
    ) -> Result<(), AppError> {
        self.set_session_status(ws, user_id, sess.id, STATUS_BLIND_RUNNING, "")
            .await?;

        if clear_red_team {
            sqlx::query("DELETE FROM war_room_entries WHERE session_id = $1 AND workspace_id = $2")
                .bind(sess.id)
                .bind(ws)
                .execute(&self.pool)
                .await
                .map_err(AppError::internal)?;
        } else {
            sqlx::query(
                "DELETE FROM war_room_entries WHERE session_id = $1 AND workspace_id = $2 AND phase = $3",
            )
            .bind(sess.id)
            .bind(ws)
            .bind(PHASE_BLIND)
            .execute(&self.pool)
            .await
            .map_err(AppError::internal)?;
        }

        let futs = profiles.iter().map(|prof| {
            // STRICT BLIND ISOLATION: sibling_entries, all_blind_entries, and
            // all_red_team_entries MUST be empty in Phase 1.
            let req = PersonaPromptRequest {
                workspace_id: ws,
                user_id,
                session_id: sess.id,
                phase: PHASE_BLIND.into(),
                persona: prof.clone(),
                title: sess.title.clone(),
                prompt: sess.prompt.clone(),
                context_summary: sess.context_summary.clone(),
                sibling_entries: Vec::new(),
                all_blind_entries: Vec::new(),
                all_red_team_entries: Vec::new(),
            };
            async move {
                let start = Instant::now();
                let res = self.run_persona(req).await;
                let latency_ms = start.elapsed().as_millis() as i32;
                (prof, res, latency_ms)
            }
        });

        let outcomes = join_all(futs).await;
        for (prof, res, _) in &outcomes {
            if let Err(err) = res {
                return Err(AppError::internal(format!(
                    "blind phase ({}): {err}",
                    prof.name
                )));
            }
        }
        for (prof, res, latency_ms) in outcomes {
            if let Ok(resp) = res {
                self.insert_entry(ws, sess.id, prof, PHASE_BLIND, &resp, latency_ms)
                    .await?;
            }
        }
        Ok(())
    }

    async fn run_red_team_phase(
        &self,
        ws: Uuid,
        user_id: Uuid,
        sess: &Session,
        profiles: &[PersonaProfile],
    ) -> Result<(), AppError> {
        let blind_entries = self.list_entries(ws, sess.id, PHASE_BLIND).await?;
        if blind_entries.len() < MIN_PERSONAS {
            return Err(AppError::conflict(format!(
                "run the blind phase first; at least {MIN_PERSONAS} blind entries are required for red-team cross-examination"
            )));
        }

        self.set_session_status(ws, user_id, sess.id, STATUS_RED_TEAM_RUNNING, "")
            .await?;
        sqlx::query(
            "DELETE FROM war_room_entries WHERE session_id = $1 AND workspace_id = $2 AND phase = $3",
        )
        .bind(sess.id)
        .bind(ws)
        .bind(PHASE_RED_TEAM)
        .execute(&self.pool)
        .await
        .map_err(AppError::internal)?;

        let futs = profiles.iter().enumerate().map(|(idx, prof)| {
            let siblings: Vec<_> = blind_entries
                .iter()
                .filter(|e| {
                    if e.persona_id == Some(prof.id) {
                        return false;
                    }
                    if prof.ephemeral
                        && e.persona_id.is_none()
                        && e.persona_name.trim().eq_ignore_ascii_case(prof.name.trim())
                    {
                        return false;
                    }
                    true
                })
                .cloned()
                .collect();
            let req = PersonaPromptRequest {
                workspace_id: ws,
                user_id,
                session_id: sess.id,
                phase: PHASE_RED_TEAM.into(),
                persona: prof.clone(),
                title: sess.title.clone(),
                prompt: sess.prompt.clone(),
                context_summary: sess.context_summary.clone(),
                sibling_entries: siblings.clone(),
                all_blind_entries: blind_entries.clone(),
                all_red_team_entries: Vec::new(),
            };
            async move {
                let start = Instant::now();
                let mut res = self.run_persona(req).await;
                let latency_ms = start.elapsed().as_millis() as i32;
                if let Ok(ref mut resp) = res
                    && !siblings.is_empty()
                {
                    if resp.target_entry_id.is_none() {
                        let target = &siblings[idx % siblings.len()];
                        resp.target_entry_id = Some(target.id);
                        if resp.target_persona.trim().is_empty() {
                            resp.target_persona = target.persona_name.clone();
                        }
                    } else if resp.target_persona.trim().is_empty()
                        && let Some(tid) = resp.target_entry_id
                        && let Some(sib) = siblings.iter().find(|s| s.id == tid)
                    {
                        resp.target_persona = sib.persona_name.clone();
                    }
                }
                (prof, res, latency_ms)
            }
        });

        let outcomes = join_all(futs).await;
        for (prof, res, _) in &outcomes {
            if let Err(err) = res {
                return Err(AppError::internal(format!(
                    "red_team phase ({}): {err}",
                    prof.name
                )));
            }
        }
        for (prof, res, latency_ms) in outcomes {
            if let Ok(resp) = res {
                self.insert_entry(ws, sess.id, prof, PHASE_RED_TEAM, &resp, latency_ms)
                    .await?;
            }
        }
        Ok(())
    }

    async fn run_synthesize_phase(
        &self,
        ws: Uuid,
        user_id: Uuid,
        sess: &Session,
        profiles: &[PersonaProfile],
    ) -> Result<(), AppError> {
        let blind_entries = self.list_entries(ws, sess.id, PHASE_BLIND).await?;
        if blind_entries.is_empty() {
            return Err(AppError::conflict(
                "run the blind phase before synthesizing",
            ));
        }
        let red_team_entries = self.list_entries(ws, sess.id, PHASE_RED_TEAM).await?;

        self.set_session_status(ws, user_id, sess.id, STATUS_SYNTHESIZING, "")
            .await?;

        let synth_model = {
            let dm = sess.default_model.trim();
            if !dm.is_empty() {
                dm.to_string()
            } else {
                profiles
                    .iter()
                    .find_map(|p| {
                        let m = p.model.trim();
                        (!m.is_empty()).then(|| m.to_string())
                    })
                    .unwrap_or_default()
            }
        };
        let synth_req = PersonaPromptRequest {
            workspace_id: ws,
            user_id,
            session_id: sess.id,
            phase: PHASE_SYNTHESIZE.into(),
            persona: PersonaProfile {
                id: Uuid::nil(),
                name: "War Room Moderator".into(),
                color: "#6366f1".into(),
                role: "Synthesizer".into(),
                instructions: String::new(),
                model: synth_model,
                ephemeral: false,
            },
            title: sess.title.clone(),
            prompt: sess.prompt.clone(),
            context_summary: sess.context_summary.clone(),
            sibling_entries: Vec::new(),
            all_blind_entries: blind_entries.clone(),
            all_red_team_entries: red_team_entries.clone(),
        };
        let synth_resp = self
            .run_persona(synth_req)
            .await
            .map_err(|e| AppError::internal(format!("synthesize phase: {e}")))?;

        let synth = build_synthesis(sess, &blind_entries, &red_team_entries, Some(&synth_resp));
        let raw = serde_json::to_value(&synth).map_err(AppError::internal)?;

        sqlx::query(
            r#"
            UPDATE war_room_sessions
            SET synthesis_json = $4, status = $5, error_message = '', updated_at = now()
            WHERE id = $1 AND workspace_id = $2 AND user_id = $3
            "#,
        )
        .bind(sess.id)
        .bind(ws)
        .bind(user_id)
        .bind(&raw)
        .bind(STATUS_READY)
        .execute(&self.pool)
        .await
        .map_err(AppError::internal)?;
        Ok(())
    }
}
