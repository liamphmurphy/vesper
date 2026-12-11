//! Postgres helpers and row scanners for War Room sessions, entries, and
//! decision ledger rows, ported from `server/internal/warroom/store.go`.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::Row;
use uuid::Uuid;
use vesper_core::error::AppError;

use super::service::{
    SESSION_SELECT_COLS, Service, clean_persona_models, format_model_spec, parse_model_spec,
};
use super::synthesis::{clean_string_slice, slugify};
use super::types::{
    DECISION_DUE, DECISION_OPEN, DecisionAlternative, DecisionEntry, Entry, NewDecisionNote,
    PersonaProfile, PersonaPromptResponse, STATUS_FAILED, Session, Synthesis,
};

impl Service {
    pub(crate) async fn load_personas(
        &self,
        ws: Uuid,
        user_id: Uuid,
        ids: &[Uuid],
    ) -> Result<Vec<PersonaProfile>, AppError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let rows = sqlx::query(
            r#"
            SELECT p.id, p.name, p.color,
                   COALESCE(p.tone, '') AS role,
                   COALESCE(p.custom_instructions, '') AS instructions,
                   COALESCE(p.default_harness, '') AS def_harness,
                   COALESCE(p.default_model, '') AS def_model
            FROM personas p
            WHERE p.workspace_id = $1 AND p.user_id = $2 AND p.id = ANY($3)
            "#,
        )
        .bind(ws)
        .bind(user_id)
        .bind(ids)
        .fetch_all(&self.pool)
        .await
        .map_err(AppError::internal)?;

        let mut by_id = HashMap::with_capacity(rows.len());
        for row in rows {
            let id: Uuid = row.try_get("id").map_err(AppError::internal)?;
            let def_harness: String = row.try_get("def_harness").map_err(AppError::internal)?;
            let def_model: String = row.try_get("def_model").map_err(AppError::internal)?;
            let spec = format_model_spec(&def_harness, &def_model);
            let model = if !spec.is_empty() {
                spec
            } else {
                let (h, m) = parse_model_spec(&def_model);
                if !h.is_empty() && !m.is_empty() {
                    format_model_spec(&h, &m)
                } else {
                    String::new()
                }
            };
            by_id.insert(
                id,
                PersonaProfile {
                    id,
                    name: row.try_get("name").map_err(AppError::internal)?,
                    color: row.try_get("color").map_err(AppError::internal)?,
                    role: row.try_get("role").map_err(AppError::internal)?,
                    instructions: row.try_get("instructions").map_err(AppError::internal)?,
                    model,
                    ephemeral: false,
                },
            );
        }

        let mut ordered = Vec::with_capacity(by_id.len());
        for id in ids {
            if let Some(p) = by_id.get(id) {
                ordered.push(p.clone());
            }
        }
        Ok(ordered)
    }

    pub(crate) async fn get_session_row(
        &self,
        ws: Uuid,
        user_id: Uuid,
        session_id: Uuid,
    ) -> Result<Session, AppError> {
        let sql = format!(
            "SELECT {SESSION_SELECT_COLS} FROM war_room_sessions \
             WHERE id = $1 AND workspace_id = $2 AND user_id = $3"
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(session_id)
            .bind(ws)
            .bind(user_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(AppError::internal)?
            .ok_or_else(AppError::not_found)?;
        row_to_session(&row).map_err(AppError::internal)
    }

    pub(crate) async fn set_session_status(
        &self,
        ws: Uuid,
        user_id: Uuid,
        session_id: Uuid,
        status: &str,
        err_msg: &str,
    ) -> Result<(), AppError> {
        sqlx::query(
            r#"
            UPDATE war_room_sessions
            SET status = $4, error_message = $5, updated_at = now()
            WHERE id = $1 AND workspace_id = $2 AND user_id = $3
            "#,
        )
        .bind(session_id)
        .bind(ws)
        .bind(user_id)
        .bind(status)
        .bind(err_msg)
        .execute(&self.pool)
        .await
        .map_err(AppError::internal)?;
        Ok(())
    }

    pub(crate) async fn mark_session_failed(
        &self,
        ws: Uuid,
        user_id: Uuid,
        session_id: Uuid,
        cause: &str,
    ) {
        let _ = self
            .set_session_status(ws, user_id, session_id, STATUS_FAILED, cause)
            .await;
    }

    pub(crate) async fn insert_entry(
        &self,
        ws: Uuid,
        session_id: Uuid,
        profile: &PersonaProfile,
        phase: &str,
        resp: &PersonaPromptResponse,
        latency_ms: i32,
    ) -> Result<Entry, AppError> {
        let conf = resp.confidence_pct.clamp(0, 100);
        let assumptions = clean_string_slice(&resp.assumptions);
        let risks = clean_string_slice(&resp.risks);
        let model_used = {
            let m = resp.model_used.trim();
            if m.is_empty() {
                profile.model.clone()
            } else {
                m.to_string()
            }
        };
        let color = {
            let c = profile.color.trim();
            if c.is_empty() {
                "#6366f1".to_string()
            } else {
                c.to_string()
            }
        };
        let persona_id = if !profile.ephemeral && !profile.id.is_nil() {
            Some(profile.id)
        } else {
            None
        };

        let row = sqlx::query(
            r#"
            INSERT INTO war_room_entries (
                session_id, workspace_id, persona_id, persona_name, persona_color,
                persona_role, phase, target_entry_id, target_persona, stance,
                confidence_pct, summary, body_markdown, assumptions, risks,
                model_used, latency_ms
            ) VALUES (
                $1, $2, $3, $4, $5,
                $6, $7, $8, $9, $10,
                $11, $12, $13, $14, $15,
                $16, $17
            )
            RETURNING id, session_id, workspace_id, persona_id, persona_name, persona_color,
                      persona_role, phase, target_entry_id, target_persona, stance,
                      confidence_pct, summary, body_markdown, assumptions, risks,
                      model_used, latency_ms, created_at
            "#,
        )
        .bind(session_id)
        .bind(ws)
        .bind(persona_id)
        .bind(&profile.name)
        .bind(&color)
        .bind(&profile.role)
        .bind(phase)
        .bind(resp.target_entry_id)
        .bind(resp.target_persona.trim())
        .bind(resp.stance.trim())
        .bind(conf)
        .bind(resp.summary.trim())
        .bind(&resp.body_markdown)
        .bind(&assumptions)
        .bind(&risks)
        .bind(&model_used)
        .bind(latency_ms)
        .fetch_one(&self.pool)
        .await
        .map_err(AppError::internal)?;

        row_to_entry(&row).map_err(AppError::internal)
    }

    pub(crate) async fn list_entries(
        &self,
        ws: Uuid,
        session_id: Uuid,
        phase: &str,
    ) -> Result<Vec<Entry>, AppError> {
        let rows = if phase.is_empty() {
            sqlx::query(
                r#"
                SELECT id, session_id, workspace_id, persona_id, persona_name, persona_color,
                       persona_role, phase, target_entry_id, target_persona, stance,
                       confidence_pct, summary, body_markdown, assumptions, risks,
                       model_used, latency_ms, created_at
                FROM war_room_entries
                WHERE session_id = $1 AND workspace_id = $2
                ORDER BY created_at ASC, id ASC
                "#,
            )
            .bind(session_id)
            .bind(ws)
            .fetch_all(&self.pool)
            .await
            .map_err(AppError::internal)?
        } else {
            sqlx::query(
                r#"
                SELECT id, session_id, workspace_id, persona_id, persona_name, persona_color,
                       persona_role, phase, target_entry_id, target_persona, stance,
                       confidence_pct, summary, body_markdown, assumptions, risks,
                       model_used, latency_ms, created_at
                FROM war_room_entries
                WHERE session_id = $1 AND workspace_id = $2 AND phase = $3
                ORDER BY created_at ASC, id ASC
                "#,
            )
            .bind(session_id)
            .bind(ws)
            .bind(phase)
            .fetch_all(&self.pool)
            .await
            .map_err(AppError::internal)?
        };

        rows.iter()
            .map(|r| row_to_entry(r).map_err(AppError::internal))
            .collect()
    }

    pub(crate) async fn list_decisions_for_session(
        &self,
        ws: Uuid,
        user_id: Uuid,
        session_id: Uuid,
    ) -> Result<Vec<DecisionEntry>, AppError> {
        let rows = sqlx::query(
            r#"
            SELECT id, workspace_id, user_id, war_room_session_id, space_id, title,
                   decision_summary, chosen_option, alternatives_json, confidence_pct,
                   kill_criteria, dissent_summary, knowledge_artifact_id, knowledge_path,
                   reminder_id, review_interval_days, review_due_at, status,
                   outcome, outcome_score, outcome_notes, prescient_persona_ids,
                   reviewed_at, created_at, updated_at
            FROM decision_ledger_entries
            WHERE workspace_id = $1 AND user_id = $2 AND war_room_session_id = $3
            ORDER BY created_at DESC
            "#,
        )
        .bind(ws)
        .bind(user_id)
        .bind(session_id)
        .fetch_all(&self.pool)
        .await
        .map_err(AppError::internal)?;

        let now = Utc::now();
        rows.iter()
            .map(|r| row_to_decision(r, now).map_err(AppError::internal))
            .collect()
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn create_decision_note(
        &self,
        ws: Uuid,
        user_id: Uuid,
        session_id: Option<Uuid>,
        sess: Option<&Session>,
        title: &str,
        summary: &str,
        chosen_option: &str,
        alts: &[DecisionAlternative],
        confidence_pct: i32,
        kill_criteria: &str,
        dissent_summary: &str,
        review_due_at: DateTime<Utc>,
    ) -> Result<Option<(Uuid, String)>, AppError> {
        let Some(notes) = &self.decision_notes else {
            return Ok(None);
        };
        let mut props = serde_json::Map::new();
        props.insert("type".into(), json!("decision"));
        props.insert("status".into(), json!(DECISION_OPEN));
        props.insert("confidence_pct".into(), json!(confidence_pct));
        props.insert("review_due_at".into(), json!(review_due_at.to_rfc3339()));
        if let Some(sid) = session_id {
            props.insert("war_room_session_id".into(), json!(sid.to_string()));
        }

        let mut b = format!(
            "# {title}\n\n- **Status:** Open\n- **Confidence:** {confidence_pct}%\n- **Review Due:** {}\n",
            review_due_at.format("%Y-%m-%d")
        );
        if !chosen_option.is_empty() {
            b.push_str(&format!("- **Chosen Option:** {chosen_option}\n"));
        }
        if let Some(sid) = session_id {
            if let Some(s) = sess
                && !s.title.is_empty()
            {
                b.push_str(&format!("- **War Room Session:** {} (`{sid}`)\n", s.title));
            } else {
                b.push_str(&format!("- **War Room Session:** `{sid}`\n"));
            }
        }
        b.push_str(&format!("\n## Decision Summary\n\n{summary}\n"));
        if !kill_criteria.is_empty() {
            b.push_str(&format!("\n## Kill Criteria\n\n{kill_criteria}\n"));
        }
        if !dissent_summary.is_empty() {
            b.push_str(&format!("\n## Dissent Summary\n\n{dissent_summary}\n"));
        }
        if !alts.is_empty() {
            b.push_str("\n## Alternatives Considered\n\n");
            for alt in alts {
                if !alt.reason.trim().is_empty() {
                    b.push_str(&format!("- **{}** — {}\n", alt.option, alt.reason));
                } else {
                    b.push_str(&format!("- **{}**\n", alt.option));
                }
            }
        }

        let base_slug = slugify(title);
        let note_path = format!("Decisions/{base_slug}");
        let make_req = |path: String| NewDecisionNote {
            path,
            title: title.to_string(),
            summary: summary.to_string(),
            properties: Value::Object(props.clone()),
            body_md: b.clone(),
        };

        let created = match notes
            .create_decision_note(ws, user_id, make_req(note_path.clone()))
            .await
        {
            Ok(pair) => pair,
            Err(AppError::Invalid { ref field, .. }) if field == "path" => {
                let suffix = &Uuid::new_v4().to_string()[..8];
                let retry_path = format!("Decisions/{base_slug}-{suffix}");
                notes
                    .create_decision_note(ws, user_id, make_req(retry_path))
                    .await?
            }
            Err(err) => return Err(err),
        };
        Ok(Some(created))
    }
}

pub(crate) fn row_to_session(row: &sqlx::postgres::PgRow) -> Result<Session, sqlx::Error> {
    let persona_models_val: Value = row.try_get("persona_models_json")?;
    let ephemeral_val: Value = row.try_get("ephemeral_personas_json")?;
    let synth_val: Value = row.try_get("synthesis_json")?;

    let persona_models: HashMap<String, String> =
        serde_json::from_value::<HashMap<String, String>>(persona_models_val)
            .map(|m| clean_persona_models(&m))
            .unwrap_or_default();

    let mut ephemeral_personas: Vec<PersonaProfile> =
        serde_json::from_value(ephemeral_val).unwrap_or_default();
    for ep in &mut ephemeral_personas {
        ep.ephemeral = true;
        if ep.id.is_nil() {
            ep.id = Uuid::new_v4();
        }
    }

    let synthesis: Option<Synthesis> = serde_json::from_value::<Synthesis>(synth_val)
        .ok()
        .filter(|s| !s.recommended_bet.is_empty() || !s.summary_markdown.is_empty());

    Ok(Session {
        id: row.try_get("id")?,
        workspace_id: row.try_get("workspace_id")?,
        user_id: row.try_get("user_id")?,
        space_id: row.try_get("space_id")?,
        title: row.try_get("title")?,
        prompt: row.try_get("prompt")?,
        context_summary: row.try_get("context_summary")?,
        linked_paths: row.try_get("linked_paths")?,
        repo_url: row.try_get("repo_url")?,
        status: row.try_get("status")?,
        requested_phase: row.try_get("requested_phase")?,
        default_model: row.try_get("default_model")?,
        persona_models,
        persona_ids: row.try_get("persona_ids")?,
        ephemeral_personas,
        personas: Vec::new(),
        synthesis,
        error_message: row.try_get("error_message")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

pub(crate) fn row_to_entry(row: &sqlx::postgres::PgRow) -> Result<Entry, sqlx::Error> {
    Ok(Entry {
        id: row.try_get("id")?,
        session_id: row.try_get("session_id")?,
        workspace_id: row.try_get("workspace_id")?,
        persona_id: row.try_get("persona_id")?,
        persona_name: row.try_get("persona_name")?,
        persona_color: row.try_get("persona_color")?,
        persona_role: row.try_get("persona_role")?,
        phase: row.try_get("phase")?,
        target_entry_id: row.try_get("target_entry_id")?,
        target_persona: row.try_get("target_persona")?,
        stance: row.try_get("stance")?,
        confidence_pct: row.try_get("confidence_pct")?,
        summary: row.try_get("summary")?,
        body_markdown: row.try_get("body_markdown")?,
        assumptions: row.try_get("assumptions")?,
        risks: row.try_get("risks")?,
        model_used: row.try_get("model_used")?,
        latency_ms: row.try_get("latency_ms")?,
        created_at: row.try_get("created_at")?,
    })
}

pub(crate) fn row_to_decision(
    row: &sqlx::postgres::PgRow,
    now: DateTime<Utc>,
) -> Result<DecisionEntry, sqlx::Error> {
    let alts_val: Value = row.try_get("alternatives_json")?;
    let alternatives: Vec<DecisionAlternative> =
        serde_json::from_value(alts_val).unwrap_or_default();
    let raw_status: String = row.try_get("status")?;
    let review_due_at: DateTime<Utc> = row.try_get("review_due_at")?;
    let status = effective_decision_status(&raw_status, review_due_at, now).to_string();

    Ok(DecisionEntry {
        id: row.try_get("id")?,
        workspace_id: row.try_get("workspace_id")?,
        user_id: row.try_get("user_id")?,
        war_room_session_id: row.try_get("war_room_session_id")?,
        space_id: row.try_get("space_id")?,
        title: row.try_get("title")?,
        decision_summary: row.try_get("decision_summary")?,
        chosen_option: row.try_get("chosen_option")?,
        alternatives,
        confidence_pct: row.try_get("confidence_pct")?,
        kill_criteria: row.try_get("kill_criteria")?,
        dissent_summary: row.try_get("dissent_summary")?,
        knowledge_artifact_id: row.try_get("knowledge_artifact_id")?,
        knowledge_path: row.try_get("knowledge_path")?,
        reminder_id: row.try_get("reminder_id")?,
        review_interval_days: row.try_get("review_interval_days")?,
        review_due_at,
        status,
        outcome: row.try_get("outcome")?,
        outcome_score: row.try_get("outcome_score")?,
        outcome_notes: row.try_get("outcome_notes")?,
        prescient_persona_ids: row.try_get("prescient_persona_ids")?,
        reviewed_at: row.try_get("reviewed_at")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

pub(crate) fn effective_decision_status(
    status: &str,
    review_due_at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> &str {
    if status == DECISION_OPEN && review_due_at <= now {
        DECISION_DUE
    } else {
        status
    }
}
