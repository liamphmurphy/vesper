//! Core skill proposal, active skill, usage telemetry, and Curator service,
//! ported from `server/internal/skillproposals/service.go`.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use chrono::{DateTime, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, PgPool};
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::secretscan::scrub_secrets;
use vesper_harness::agentdef::{MAX_SKILL_BODY_BYTES, MAX_SKILL_DESCRIPTION, MAX_SKILLS, Skill};

use crate::packs::guard::{self, Surface};

#[allow(clippy::expect_used)]
pub(crate) static SKILL_NAME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9][a-z0-9-]{0,63}$").expect("static skill name regex"));

/// A staged skill addition, update, auto-mined learning candidate, or Curator
/// cleanup suggestion.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, FromRow)]
pub struct Proposal {
    pub id: Uuid,
    pub workspace_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<Uuid>,
    pub kind: String,
    pub scope: String,
    pub target_id: String,
    pub name: String,
    pub description: String,
    pub body: String,
    pub rationale: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub replaces_skill: String,
    pub guard_status: String,
    pub guard_findings: Vec<String>,
    pub resolved_skill_count: i32,
    pub max_skills: i32,
    pub status: String,
    pub source_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_run_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_turn_id: Option<Uuid>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source_event_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub evidence_summary: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub fingerprint: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model_used: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reject_reason: String,
    pub created_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_at: Option<DateTime<Utc>>,
}

/// An approved skill loaded into future runs across all harnesses.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, FromRow)]
pub struct ActiveSkill {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub scope: String,
    pub target_id: String,
    pub name: String,
    pub description: String,
    pub body: String,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_proposal_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Input for staging a new skill proposal.
#[derive(Clone, Debug, Default)]
pub struct ProposeRequest {
    pub workspace_id: Uuid,
    pub chat_id: Option<Uuid>,
    pub kind: String,
    pub scope: String,
    pub target_id: String,
    pub name: String,
    pub description: String,
    pub body: String,
    pub rationale: String,
    pub replaces_skill: String,
    pub resolved_skill_count: i32,
    pub source_kind: String,
    pub source_run_id: Option<Uuid>,
    pub source_turn_id: Option<Uuid>,
    pub source_event_id: String,
    pub evidence_summary: String,
    pub fingerprint: String,
    pub model_used: String,
}

/// Maps legacy `"global"` scope into canonical `active_skills` scopes
/// (`"workspace"`, `"space"`, `"persona"`).
pub fn normalize_scope(scope: &str, target_id: &str) -> (String, String) {
    let s = scope.trim().to_ascii_lowercase();
    let t = target_id.trim().to_string();
    match s.as_str() {
        "global" => {
            if t.is_empty() {
                ("workspace".into(), String::new())
            } else {
                ("persona".into(), t)
            }
        }
        "workspace" => ("workspace".into(), String::new()),
        "space" | "persona" => (s, t),
        _ => (s, t),
    }
}

/// Computes a stable dedupe/suppression key for a skill target.
pub fn fingerprint_of(scope: &str, target_id: &str, name: &str) -> String {
    let (ns, nt) = normalize_scope(scope, target_id);
    let input = format!(
        "{}|{}|{}",
        ns,
        nt.to_lowercase(),
        name.trim().to_lowercase()
    );
    let sum = Sha256::digest(input.as_bytes());
    hex::encode(&sum[..16])
}

/// Runs deterministic pre-stage security checks on a skill's name, description,
/// and body.
pub fn scan_skill(name: &str, description: &str, body: &str) -> (bool, Vec<String>) {
    let mut findings = Vec::new();
    if !SKILL_NAME_RE.is_match(name) {
        findings.push("invalid skill name (must match ^[a-z0-9][a-z0-9-]{0,63}$)".to_string());
    }
    let combined = format!("{description}\n{body}");
    let has_scrubbed_secret = scrub_secrets(&combined) != combined;
    if has_scrubbed_secret {
        findings.push("embedded secret or credential detected".to_string());
    }
    let guard_res = guard::scan(Surface::Skill, &[description, body]);
    for label in guard_res.finding_labels() {
        if label.contains("embedded ") && has_scrubbed_secret {
            continue;
        }
        findings.push(label);
    }
    (findings.is_empty(), findings)
}

fn valid_proposal_scope(scope: &str) -> bool {
    matches!(scope, "global" | "workspace" | "space" | "persona")
}

fn valid_proposal_kind(kind: &str) -> bool {
    matches!(kind, "propose" | "curator_cleanup" | "auto_mined")
}

pub(crate) const PROPOSAL_SELECT_COLS: &str = r#"
    id, workspace_id, chat_id, kind, scope, target_id,
    name, description, body, rationale, replaces_skill,
    guard_status, guard_findings, resolved_skill_count, max_skills, status,
    source_kind, source_run_id, source_turn_id, source_event_id,
    evidence_summary, fingerprint, model_used, reject_reason,
    created_at, resolved_at
"#;

/// Manages proposal-gated skill extraction, active learned skills, usage
/// telemetry, friction-based mining jobs, and the proposal-only Skill Curator.
#[derive(Clone, Debug)]
pub struct Service {
    pub(crate) pool: Option<PgPool>,
}

impl Service {
    pub fn new(pool: Option<PgPool>) -> Self {
        Self { pool }
    }

    pub(crate) async fn notify_change(&self, event_type: &str, ids: &[String]) {
        let Some(pool) = &self.pool else {
            return;
        };
        let payload = serde_json::json!({
            "type": event_type,
            "ids": ids,
        });
        let _ = sqlx::query("SELECT pg_notify('vesper_changes', $1)")
            .bind(payload.to_string())
            .execute(pool)
            .await;
    }

    pub async fn propose(&self, req: ProposeRequest) -> Result<Proposal, AppError> {
        let scope = req.scope.trim().to_ascii_lowercase();
        if !valid_proposal_scope(&scope) {
            return Err(AppError::invalid(
                "scope",
                "scope must be 'workspace', 'space', 'persona', or 'global'",
            ));
        }
        let target_id = req.target_id.trim().to_string();
        if scope != "workspace" && target_id.is_empty() {
            return Err(AppError::invalid("target_id", "target_id is required"));
        }
        if !SKILL_NAME_RE.is_match(&req.name) {
            return Err(AppError::invalid(
                "name",
                format!(
                    "skill name {:?} must match ^[a-z0-9][a-z0-9-]{{0,63}}$",
                    req.name
                ),
            ));
        }
        if req.description.len() > MAX_SKILL_DESCRIPTION {
            return Err(AppError::invalid(
                "description",
                format!("description exceeds {MAX_SKILL_DESCRIPTION} chars"),
            ));
        }
        if req.body.len() > MAX_SKILL_BODY_BYTES {
            return Err(AppError::invalid(
                "body",
                format!("body exceeds {MAX_SKILL_BODY_BYTES} bytes"),
            ));
        }

        let mut kind = req.kind.trim().to_string();
        if kind.is_empty() {
            kind = "propose".into();
        }
        if !valid_proposal_kind(&kind) {
            return Err(AppError::invalid(
                "kind",
                format!("invalid proposal kind {kind:?}"),
            ));
        }
        let mut source_kind = req.source_kind.trim().to_string();
        if source_kind.is_empty() {
            source_kind = if kind == "curator_cleanup" {
                "curator".into()
            } else {
                "agent".into()
            };
        }
        let mut fingerprint = req.fingerprint.trim().to_string();
        if fingerprint.is_empty() {
            fingerprint = fingerprint_of(&scope, &target_id, &req.name);
        }

        let (clean, findings) = scan_skill(&req.name, &req.description, &req.body);
        let guard_status = if clean { "clean" } else { "flagged" }.to_string();

        let mut p = Proposal {
            id: Uuid::new_v4(),
            workspace_id: req.workspace_id,
            chat_id: req.chat_id,
            kind,
            scope,
            target_id,
            name: req.name,
            description: req.description.trim().to_string(),
            body: req.body,
            rationale: req.rationale.trim().to_string(),
            replaces_skill: req.replaces_skill.trim().to_string(),
            guard_status,
            guard_findings: findings,
            resolved_skill_count: req.resolved_skill_count,
            max_skills: MAX_SKILLS as i32,
            status: "pending".into(),
            source_kind,
            source_run_id: req.source_run_id,
            source_turn_id: req.source_turn_id,
            source_event_id: req.source_event_id.trim().to_string(),
            evidence_summary: req.evidence_summary.trim().to_string(),
            fingerprint,
            model_used: req.model_used.trim().to_string(),
            reject_reason: String::new(),
            created_at: Utc::now(),
            resolved_at: None,
        };

        if let Some(pool) = &self.pool {
            if !p.source_event_id.is_empty() {
                let sql = format!(
                    "SELECT {PROPOSAL_SELECT_COLS} FROM skill_proposals \
                     WHERE workspace_id = $1 AND source_kind = $2 AND source_event_id = $3"
                );
                let existing: Option<Proposal> = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(p.workspace_id)
                    .bind(&p.source_kind)
                    .bind(&p.source_event_id)
                    .fetch_optional(pool)
                    .await
                    .map_err(AppError::internal)?;
                if let Some(ex) = existing {
                    return Ok(ex);
                }
            }

            let created_at: DateTime<Utc> = sqlx::query_scalar(
                r#"
                INSERT INTO skill_proposals (
                    id, workspace_id, chat_id, kind, scope, target_id,
                    name, description, body, rationale, replaces_skill,
                    guard_status, guard_findings, resolved_skill_count, max_skills, status,
                    source_kind, source_run_id, source_turn_id, source_event_id,
                    evidence_summary, fingerprint, model_used
                ) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21,$22,$23)
                RETURNING created_at
                "#,
            )
            .bind(p.id)
            .bind(p.workspace_id)
            .bind(p.chat_id)
            .bind(&p.kind)
            .bind(&p.scope)
            .bind(&p.target_id)
            .bind(&p.name)
            .bind(&p.description)
            .bind(&p.body)
            .bind(&p.rationale)
            .bind(&p.replaces_skill)
            .bind(&p.guard_status)
            .bind(&p.guard_findings)
            .bind(p.resolved_skill_count)
            .bind(p.max_skills)
            .bind(&p.status)
            .bind(&p.source_kind)
            .bind(p.source_run_id)
            .bind(p.source_turn_id)
            .bind(&p.source_event_id)
            .bind(&p.evidence_summary)
            .bind(&p.fingerprint)
            .bind(&p.model_used)
            .fetch_one(pool)
            .await
            .map_err(AppError::internal)?;
            p.created_at = created_at;
            self.notify_change("skill_proposal.updated", &[p.id.to_string()])
                .await;
        }
        Ok(p)
    }

    pub async fn list(&self, ws_id: Uuid, status: &str) -> Result<Vec<Proposal>, AppError> {
        let Some(pool) = &self.pool else {
            return Ok(Vec::new());
        };
        let status = if status.is_empty() { "pending" } else { status };
        let sql = format!(
            "SELECT {PROPOSAL_SELECT_COLS} FROM skill_proposals \
             WHERE workspace_id = $1 AND status = $2 \
             ORDER BY created_at DESC LIMIT 100"
        );
        sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(ws_id)
            .bind(status)
            .fetch_all(pool)
            .await
            .map_err(AppError::internal)
    }

    pub async fn resolve<F>(
        &self,
        ws_id: Uuid,
        id: Uuid,
        approve: bool,
        apply_fn: Option<F>,
    ) -> Result<Proposal, AppError>
    where
        F: FnOnce(&Proposal) -> Result<(), AppError>,
    {
        self.resolve_with_reason(ws_id, id, approve, "", apply_fn)
            .await
    }

    pub async fn resolve_with_reason<F>(
        &self,
        ws_id: Uuid,
        id: Uuid,
        approve: bool,
        reject_reason: &str,
        apply_fn: Option<F>,
    ) -> Result<Proposal, AppError>
    where
        F: FnOnce(&Proposal) -> Result<(), AppError>,
    {
        let Some(pool) = &self.pool else {
            return Err(AppError::internal("database not configured"));
        };
        let sql = format!(
            "SELECT {PROPOSAL_SELECT_COLS} FROM skill_proposals \
             WHERE workspace_id = $1 AND id = $2"
        );
        let mut p: Proposal = sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(ws_id)
            .bind(id)
            .fetch_optional(pool)
            .await
            .map_err(AppError::internal)?
            .ok_or_else(AppError::not_found)?;

        if approve && p.guard_status == "flagged" {
            return Err(AppError::conflict(format!(
                "cannot approve flagged skill proposal: {}",
                p.guard_findings.join("; ")
            )));
        }
        if approve && let Some(f) = apply_fn {
            f(&p)?;
        }

        let new_status = if approve { "approved" } else { "rejected" };
        let reason = if approve {
            String::new()
        } else {
            reject_reason.trim().to_string()
        };

        let (status, reject_reason, resolved_at): (String, String, Option<DateTime<Utc>>) =
            sqlx::query_as(
                r#"
                UPDATE skill_proposals
                SET status = $3, reject_reason = $4, resolved_at = now()
                WHERE workspace_id = $1 AND id = $2
                RETURNING status, reject_reason, resolved_at
                "#,
            )
            .bind(ws_id)
            .bind(id)
            .bind(new_status)
            .bind(&reason)
            .fetch_one(pool)
            .await
            .map_err(AppError::internal)?;

        p.status = status;
        p.reject_reason = reject_reason;
        p.resolved_at = resolved_at;
        self.notify_change("skill_proposal.updated", &[p.id.to_string()])
            .await;
        Ok(p)
    }

    pub async fn upsert_active_skill(&self, mut sk: ActiveSkill) -> Result<ActiveSkill, AppError> {
        let Some(pool) = &self.pool else {
            return Err(AppError::internal("database not configured"));
        };
        let (scope, target_id) = normalize_scope(&sk.scope, &sk.target_id);
        if !matches!(scope.as_str(), "workspace" | "space" | "persona") {
            return Err(AppError::invalid(
                "scope",
                format!("invalid active skill scope {:?}", sk.scope),
            ));
        }
        if !SKILL_NAME_RE.is_match(&sk.name) {
            return Err(AppError::invalid(
                "name",
                format!("invalid skill name {:?}", sk.name),
            ));
        }
        if sk.id.is_nil() {
            sk.id = Uuid::new_v4();
        }
        let out: ActiveSkill = sqlx::query_as(
            r#"
            INSERT INTO active_skills (
                id, workspace_id, scope, target_id, name, description, body, enabled, source_proposal_id
            ) VALUES ($1,$2,$3,$4,$5,$6,$7,true,$8)
            ON CONFLICT (workspace_id, scope, target_id, name) DO UPDATE SET
                description = EXCLUDED.description,
                body = EXCLUDED.body,
                enabled = true,
                source_proposal_id = COALESCE(EXCLUDED.source_proposal_id, active_skills.source_proposal_id),
                updated_at = now()
            RETURNING id, workspace_id, scope, target_id, name, description, body, enabled, source_proposal_id, created_at, updated_at
            "#,
        )
        .bind(sk.id)
        .bind(sk.workspace_id)
        .bind(&scope)
        .bind(&target_id)
        .bind(&sk.name)
        .bind(sk.description.trim())
        .bind(&sk.body)
        .bind(sk.source_proposal_id)
        .fetch_one(pool)
        .await
        .map_err(AppError::internal)?;

        self.notify_change("skill_proposal.updated", &[out.id.to_string()])
            .await;
        Ok(out)
    }

    pub async fn disable_active_skill_by_name(
        &self,
        ws_id: Uuid,
        scope: &str,
        target_id: &str,
        name: &str,
    ) -> Result<(), AppError> {
        let Some(pool) = &self.pool else {
            return Ok(());
        };
        let (ns, nt) = normalize_scope(scope, target_id);
        sqlx::query(
            r#"
            UPDATE active_skills SET enabled = false, updated_at = now()
            WHERE workspace_id = $1 AND scope = $2 AND target_id = $3 AND name = $4
            "#,
        )
        .bind(ws_id)
        .bind(&ns)
        .bind(&nt)
        .bind(name)
        .execute(pool)
        .await
        .map_err(AppError::internal)?;
        self.notify_change("skill_proposal.updated", &[]).await;
        Ok(())
    }

    pub async fn disable_active_skill_by_id(&self, ws_id: Uuid, id: Uuid) -> Result<(), AppError> {
        let Some(pool) = &self.pool else {
            return Err(AppError::internal("database not configured"));
        };
        let res = sqlx::query(
            r#"
            UPDATE active_skills SET enabled = false, updated_at = now()
            WHERE workspace_id = $1 AND id = $2
            "#,
        )
        .bind(ws_id)
        .bind(id)
        .execute(pool)
        .await
        .map_err(AppError::internal)?;
        if res.rows_affected() == 0 {
            return Err(AppError::not_found());
        }
        self.notify_change("skill_proposal.updated", &[id.to_string()])
            .await;
        Ok(())
    }

    pub async fn list_active_skills(
        &self,
        ws_id: Uuid,
        scope: &str,
        target_id: &str,
    ) -> Result<Vec<ActiveSkill>, AppError> {
        let Some(pool) = &self.pool else {
            return Ok(Vec::new());
        };
        let sc = scope.trim();
        let rows: Vec<ActiveSkill> = if sc.is_empty() {
            sqlx::query_as(
                r#"
                SELECT id, workspace_id, scope, target_id, name, description, body, enabled, source_proposal_id, created_at, updated_at
                FROM active_skills
                WHERE workspace_id = $1 AND enabled = true
                ORDER BY scope, name
                "#,
            )
            .bind(ws_id)
            .fetch_all(pool)
            .await
            .map_err(AppError::internal)?
        } else {
            let (ns, nt) = normalize_scope(sc, target_id);
            if nt.is_empty() {
                sqlx::query_as(
                    r#"
                    SELECT id, workspace_id, scope, target_id, name, description, body, enabled, source_proposal_id, created_at, updated_at
                    FROM active_skills
                    WHERE workspace_id = $1 AND enabled = true AND scope = $2
                    ORDER BY scope, name
                    "#,
                )
                .bind(ws_id)
                .bind(&ns)
                .fetch_all(pool)
                .await
                .map_err(AppError::internal)?
            } else {
                sqlx::query_as(
                    r#"
                    SELECT id, workspace_id, scope, target_id, name, description, body, enabled, source_proposal_id, created_at, updated_at
                    FROM active_skills
                    WHERE workspace_id = $1 AND enabled = true AND scope = $2 AND target_id = $3
                    ORDER BY scope, name
                    "#,
                )
                .bind(ws_id)
                .bind(&ns)
                .bind(&nt)
                .fetch_all(pool)
                .await
                .map_err(AppError::internal)?
            }
        };
        Ok(rows)
    }

    /// Loads all enabled `active_skills` applicable to a chat turn
    /// (`workspace ∪ space ∪ persona`), merged with narrower scope winning on
    /// name collision (`persona > space > workspace`) and capped at `MAX_SKILLS`.
    pub async fn resolve_chat_skills(
        &self,
        ws_id: Uuid,
        space_id: Option<Uuid>,
        persona_targets: &[&str],
    ) -> Result<Vec<Skill>, AppError> {
        let Some(pool) = &self.pool else {
            return Ok(Vec::new());
        };
        let space_target = space_id
            .filter(|id| !id.is_nil())
            .map(|id| id.to_string())
            .unwrap_or_default();
        let persona_ids = lower_strings(persona_targets);

        let rows: Vec<(String, String, String, String)> = sqlx::query_as(
            r#"
            SELECT scope, name, description, body
            FROM active_skills
            WHERE workspace_id = $1 AND enabled = true AND (
                scope = 'workspace'
                OR (scope = 'space' AND $2 <> '' AND target_id = $2)
                OR (scope = 'persona' AND cardinality($3::text[]) > 0 AND lower(target_id) = ANY($3::text[]))
            )
            ORDER BY
                CASE scope WHEN 'workspace' THEN 0 WHEN 'space' THEN 1 WHEN 'persona' THEN 2 ELSE 3 END,
                updated_at ASC,
                name ASC
            "#,
        )
        .bind(ws_id)
        .bind(&space_target)
        .bind(&persona_ids)
        .fetch_all(pool)
        .await
        .map_err(AppError::internal)?;

        let mut by_name: HashMap<String, Skill> = HashMap::new();
        let mut order: Vec<String> = Vec::new();
        for (_scope, name, description, body) in rows {
            if !by_name.contains_key(&name) {
                order.push(name.clone());
            }
            by_name.insert(
                name.clone(),
                Skill {
                    name,
                    description,
                    body,
                },
            );
        }

        let mut out = Vec::with_capacity(order.len().min(MAX_SKILLS));
        for name in order {
            if out.len() >= MAX_SKILLS {
                break;
            }
            if let Some(sk) = by_name.remove(&name) {
                out.push(sk);
            }
        }
        Ok(out)
    }

    pub async fn record_usage(
        &self,
        ws_id: Uuid,
        scope: &str,
        target_id: &str,
        skill_names: &[&str],
    ) -> Result<(), AppError> {
        let Some(pool) = &self.pool else {
            return Ok(());
        };
        if skill_names.is_empty() {
            return Ok(());
        }
        let (ns, nt) = normalize_scope(scope, target_id);
        let mut seen = HashSet::new();
        for raw in skill_names {
            let name = raw.trim();
            if name.is_empty() || !seen.insert(name) {
                continue;
            }
            sqlx::query(
                r#"
                INSERT INTO skill_usage_telemetry (workspace_id, scope, target_id, skill_name, invocations, last_used_at)
                VALUES ($1, $2, $3, $4, 1, now())
                ON CONFLICT (workspace_id, scope, target_id, skill_name) DO UPDATE SET
                    invocations = skill_usage_telemetry.invocations + 1,
                    last_used_at = now()
                "#,
            )
            .bind(ws_id)
            .bind(&ns)
            .bind(&nt)
            .bind(name)
            .execute(pool)
            .await
            .map_err(AppError::internal)?;
        }
        Ok(())
    }

    pub async fn count_pending_auto_mined(&self, ws_id: Uuid) -> Result<i64, AppError> {
        let Some(pool) = &self.pool else {
            return Ok(0);
        };
        sqlx::query_scalar(
            r#"
            SELECT count(*) FROM skill_proposals
            WHERE workspace_id = $1 AND kind = 'auto_mined' AND status = 'pending'
            "#,
        )
        .bind(ws_id)
        .fetch_one(pool)
        .await
        .map_err(AppError::internal)
    }

    pub async fn has_rejected_fingerprint(
        &self,
        ws_id: Uuid,
        fingerprint: &str,
    ) -> Result<bool, AppError> {
        let Some(pool) = &self.pool else {
            return Ok(false);
        };
        if fingerprint.trim().is_empty() {
            return Ok(false);
        }
        sqlx::query_scalar(
            r#"
            SELECT EXISTS (
                SELECT 1 FROM skill_proposals
                WHERE workspace_id = $1 AND fingerprint = $2 AND status = 'rejected'
            )
            "#,
        )
        .bind(ws_id)
        .bind(fingerprint)
        .fetch_one(pool)
        .await
        .map_err(AppError::internal)
    }

    pub async fn recent_rejected(
        &self,
        ws_id: Uuid,
        limit: i64,
    ) -> Result<Vec<Proposal>, AppError> {
        let Some(pool) = &self.pool else {
            return Ok(Vec::new());
        };
        let limit = if limit <= 0 { 10 } else { limit };
        let sql = format!(
            "SELECT {PROPOSAL_SELECT_COLS} FROM skill_proposals \
             WHERE workspace_id = $1 AND status = 'rejected' \
             ORDER BY COALESCE(resolved_at, created_at) DESC LIMIT $2"
        );
        sqlx::query_as(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(ws_id)
            .bind(limit)
            .fetch_all(pool)
            .await
            .map_err(AppError::internal)
    }

    pub async fn run_curator_pass(
        &self,
        ws_id: Uuid,
        scope: &str,
        target_id: &str,
        skills: &[Skill],
    ) -> Result<Vec<Proposal>, AppError> {
        let (ns, nt) = normalize_scope(scope, target_id);
        let mut usage: HashMap<String, i32> = HashMap::new();
        if let Some(pool) = &self.pool {
            let rows: Vec<(String, i32)> = sqlx::query_as(
                r#"
                SELECT skill_name, SUM(invocations)::int FROM skill_usage_telemetry
                WHERE workspace_id = $1 AND (
                    (scope = $2 AND target_id = $3)
                    OR (scope = $4 AND target_id = $5)
                )
                GROUP BY skill_name
                "#,
            )
            .bind(ws_id)
            .bind(scope)
            .bind(target_id)
            .bind(&ns)
            .bind(&nt)
            .fetch_all(pool)
            .await
            .map_err(AppError::internal)?;
            for (name, count) in rows {
                usage.insert(name, count);
            }
        }

        let mut created = Vec::new();
        for sk in skills {
            if usage.get(&sk.name).copied().unwrap_or(0) == 0 {
                let p = self
                    .propose(ProposeRequest {
                        workspace_id: ws_id,
                        kind: "curator_cleanup".into(),
                        scope: scope.into(),
                        target_id: target_id.into(),
                        name: sk.name.clone(),
                        description: sk.description.clone(),
                        body: sk.body.clone(),
                        rationale: format!(
                            "Curator pass: skill {:?} has 0 recorded invocations; consider removing to stay under MaxSkills ({}/{}).",
                            sk.name,
                            skills.len(),
                            MAX_SKILLS
                        ),
                        replaces_skill: sk.name.clone(),
                        resolved_skill_count: skills.len() as i32,
                        source_kind: "curator".into(),
                        ..Default::default()
                    })
                    .await?;
                created.push(p);
            }
        }
        Ok(created)
    }
}

fn lower_strings(in_slice: &[&str]) -> Vec<String> {
    let mut out = Vec::with_capacity(in_slice.len());
    let mut seen = HashSet::new();
    for s in in_slice {
        let l = s.trim().to_lowercase();
        if l.is_empty() || !seen.insert(l.clone()) {
            continue;
        }
        out.push(l);
    }
    out
}
