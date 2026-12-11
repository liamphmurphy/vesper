//! Calibrated Decision Ledger CRUD, outcome grading, and Brier calibration
//! stats ported from `server/internal/warroom/decisions.go`.

use std::collections::{HashMap, HashSet};

use chrono::{Duration, Utc};
use sqlx::Row;
use uuid::Uuid;
use vesper_core::error::AppError;

use super::service::Service;
use super::store::{effective_decision_status, row_to_decision};
use super::synthesis::{dedupe_uuids, grade_brier, round2, round4};
use super::types::{
    CalibrationBucket, CalibrationStats, CommitDecisionInput, DECISION_DUE, DECISION_OPEN,
    DECISION_REVIEWED, DECISION_SUPERSEDED, DEFAULT_REVIEW_INTERVAL_DAYS, DecisionEntry,
    MAX_REVIEW_INTERVAL_DAYS, MIN_REVIEW_INTERVAL_DAYS, NewDecisionReminder, OUTCOME_FAILED,
    OUTCOME_MIXED, OUTCOME_SUCCEEDED, PersonaPrescienceStat, RecordOutcomeInput, STATUS_DECIDED,
};

impl Service {
    /// Records a calibrated decision, optionally creates a Knowledge note and a
    /// Calendar Reminder at `review_due_at`, and marks any linked War Room
    /// session as `decided`.
    pub async fn commit_decision(
        &self,
        ws: Uuid,
        user_id: Uuid,
        session_id: Option<Uuid>,
        input: CommitDecisionInput,
    ) -> Result<DecisionEntry, AppError> {
        let title = input.title.trim().to_string();
        if title.is_empty() {
            return Err(AppError::invalid("title", "is required"));
        }
        let summary = input.decision_summary.trim().to_string();
        if summary.is_empty() {
            return Err(AppError::invalid("decision_summary", "is required"));
        }
        if !(1..=99).contains(&input.confidence_pct) {
            return Err(AppError::invalid(
                "confidence_pct",
                "must be between 1 and 99",
            ));
        }

        let review_days = if input.review_interval_days <= 0 {
            DEFAULT_REVIEW_INTERVAL_DAYS
        } else {
            input
                .review_interval_days
                .clamp(MIN_REVIEW_INTERVAL_DAYS, MAX_REVIEW_INTERVAL_DAYS)
        };

        let mut space_id = input.space_id;
        let session_id = session_id.filter(|id| !id.is_nil());
        let linked_session = if let Some(sid) = session_id {
            let sess = self.get_session_row(ws, user_id, sid).await?;
            if space_id.is_none() {
                space_id = sess.space_id;
            }
            Some(sess)
        } else {
            None
        };

        let now = Utc::now();
        let review_due_at = now + Duration::days(i64::from(review_days));
        let alts_json = serde_json::to_value(&input.alternatives).map_err(AppError::internal)?;
        let chosen_option = input.chosen_option.trim().to_string();
        let kill_criteria = input.kill_criteria.trim().to_string();
        let dissent_summary = input.dissent_summary.trim().to_string();

        let (knowledge_artifact_id, knowledge_path) = match self
            .create_decision_note(
                ws,
                user_id,
                session_id,
                linked_session.as_ref(),
                &title,
                &summary,
                &chosen_option,
                &input.alternatives,
                input.confidence_pct,
                &kill_criteria,
                &dissent_summary,
                review_due_at,
            )
            .await?
        {
            Some((id, path)) => (Some(id), path),
            None => (None, String::new()),
        };

        let reminder_id = if let Some(cal) = &self.decision_reminders {
            let mut notes = format!("Confidence: {}%\nSummary: {summary}", input.confidence_pct);
            if !kill_criteria.is_empty() {
                notes.push_str(&format!("\nKill criteria: {kill_criteria}"));
            }
            if !knowledge_path.is_empty() {
                notes.push_str(&format!("\nKnowledge note: {knowledge_path}"));
            }
            let rid = cal
                .create_reminder(
                    ws,
                    user_id,
                    NewDecisionReminder {
                        list_name: "Decisions".into(),
                        title: format!("Review decision: {title}"),
                        notes,
                        due_at: review_due_at,
                        priority: 5,
                    },
                )
                .await?;
            Some(rid)
        } else {
            None
        };

        let row = sqlx::query(
            r#"
            INSERT INTO decision_ledger_entries (
                workspace_id, user_id, war_room_session_id, space_id, title,
                decision_summary, chosen_option, alternatives_json, confidence_pct,
                kill_criteria, dissent_summary, knowledge_artifact_id, knowledge_path,
                reminder_id, review_interval_days, review_due_at, status
            ) VALUES (
                $1, $2, $3, $4, $5,
                $6, $7, $8, $9,
                $10, $11, $12, $13,
                $14, $15, $16, $17
            )
            RETURNING id, workspace_id, user_id, war_room_session_id, space_id, title,
                      decision_summary, chosen_option, alternatives_json, confidence_pct,
                      kill_criteria, dissent_summary, knowledge_artifact_id, knowledge_path,
                      reminder_id, review_interval_days, review_due_at, status,
                      outcome, outcome_score, outcome_notes, prescient_persona_ids,
                      reviewed_at, created_at, updated_at
            "#,
        )
        .bind(ws)
        .bind(user_id)
        .bind(session_id)
        .bind(space_id)
        .bind(&title)
        .bind(&summary)
        .bind(&chosen_option)
        .bind(&alts_json)
        .bind(input.confidence_pct)
        .bind(&kill_criteria)
        .bind(&dissent_summary)
        .bind(knowledge_artifact_id)
        .bind(&knowledge_path)
        .bind(reminder_id)
        .bind(review_days)
        .bind(review_due_at)
        .bind(DECISION_OPEN)
        .fetch_one(&self.pool)
        .await
        .map_err(AppError::internal)?;

        let entry = row_to_decision(&row, now).map_err(AppError::internal)?;
        if let Some(sid) = session_id {
            self.set_session_status(ws, user_id, sid, STATUS_DECIDED, "")
                .await?;
        }
        Ok(entry)
    }

    pub async fn get_decision(
        &self,
        ws: Uuid,
        user_id: Uuid,
        decision_id: Uuid,
    ) -> Result<DecisionEntry, AppError> {
        let row = sqlx::query(
            r#"
            SELECT id, workspace_id, user_id, war_room_session_id, space_id, title,
                   decision_summary, chosen_option, alternatives_json, confidence_pct,
                   kill_criteria, dissent_summary, knowledge_artifact_id, knowledge_path,
                   reminder_id, review_interval_days, review_due_at, status,
                   outcome, outcome_score, outcome_notes, prescient_persona_ids,
                   reviewed_at, created_at, updated_at
            FROM decision_ledger_entries
            WHERE id = $1 AND workspace_id = $2 AND user_id = $3
            "#,
        )
        .bind(decision_id)
        .bind(ws)
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(AppError::internal)?
        .ok_or_else(AppError::not_found)?;

        row_to_decision(&row, Utc::now()).map_err(AppError::internal)
    }

    pub async fn list_decisions(
        &self,
        ws: Uuid,
        user_id: Uuid,
        status_filter: &str,
    ) -> Result<Vec<DecisionEntry>, AppError> {
        let filter = status_filter.trim().to_ascii_lowercase();
        let filter = if filter.is_empty() {
            "all"
        } else {
            filter.as_str()
        };

        let (where_clause, order_clause) = match filter {
            "all" => ("", "ORDER BY created_at DESC"),
            DECISION_DUE => (
                "AND ((status = 'open' AND review_due_at <= now()) OR status = 'due')",
                "ORDER BY review_due_at ASC",
            ),
            DECISION_OPEN => (
                "AND status = 'open' AND review_due_at > now()",
                "ORDER BY review_due_at ASC",
            ),
            DECISION_REVIEWED => (
                "AND status = 'reviewed'",
                "ORDER BY reviewed_at DESC NULLS LAST, updated_at DESC",
            ),
            DECISION_SUPERSEDED => ("AND status = 'superseded'", "ORDER BY updated_at DESC"),
            _ => {
                return Err(AppError::invalid(
                    "status",
                    "must be all, due, open, reviewed, or superseded",
                ));
            }
        };

        let sql = format!(
            r#"
            SELECT id, workspace_id, user_id, war_room_session_id, space_id, title,
                   decision_summary, chosen_option, alternatives_json, confidence_pct,
                   kill_criteria, dissent_summary, knowledge_artifact_id, knowledge_path,
                   reminder_id, review_interval_days, review_due_at, status,
                   outcome, outcome_score, outcome_notes, prescient_persona_ids,
                   reviewed_at, created_at, updated_at
            FROM decision_ledger_entries
            WHERE workspace_id = $1 AND user_id = $2 {where_clause}
            {order_clause}
            "#
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(ws)
            .bind(user_id)
            .fetch_all(&self.pool)
            .await
            .map_err(AppError::internal)?;

        let now = Utc::now();
        rows.iter()
            .map(|r| row_to_decision(r, now).map_err(AppError::internal))
            .collect()
    }

    pub async fn list_due_decisions(
        &self,
        ws: Uuid,
        user_id: Uuid,
    ) -> Result<Vec<DecisionEntry>, AppError> {
        self.list_decisions(ws, user_id, DECISION_DUE).await
    }

    pub async fn record_outcome(
        &self,
        ws: Uuid,
        user_id: Uuid,
        decision_id: Uuid,
        input: RecordOutcomeInput,
    ) -> Result<DecisionEntry, AppError> {
        let outcome = input.outcome.trim().to_ascii_lowercase();
        let score: f64 = match outcome.as_str() {
            OUTCOME_SUCCEEDED => 1.0,
            OUTCOME_MIXED => 0.5,
            OUTCOME_FAILED => 0.0,
            _ => {
                return Err(AppError::invalid(
                    "outcome",
                    "must be succeeded, mixed, or failed",
                ));
            }
        };

        let prescient = dedupe_uuids(&input.prescient_persona_ids);
        let now = Utc::now();

        let row = sqlx::query(
            r#"
            UPDATE decision_ledger_entries
            SET outcome = $4,
                outcome_score = $5,
                outcome_notes = $6,
                prescient_persona_ids = $7,
                status = $8,
                reviewed_at = $9,
                updated_at = now()
            WHERE id = $1 AND workspace_id = $2 AND user_id = $3
            RETURNING id, workspace_id, user_id, war_room_session_id, space_id, title,
                      decision_summary, chosen_option, alternatives_json, confidence_pct,
                      kill_criteria, dissent_summary, knowledge_artifact_id, knowledge_path,
                      reminder_id, review_interval_days, review_due_at, status,
                      outcome, outcome_score, outcome_notes, prescient_persona_ids,
                      reviewed_at, created_at, updated_at
            "#,
        )
        .bind(decision_id)
        .bind(ws)
        .bind(user_id)
        .bind(&outcome)
        .bind(score)
        .bind(input.outcome_notes.trim())
        .bind(&prescient)
        .bind(DECISION_REVIEWED)
        .bind(now)
        .fetch_optional(&self.pool)
        .await
        .map_err(AppError::internal)?
        .ok_or_else(AppError::not_found)?;

        let entry = row_to_decision(&row, now).map_err(AppError::internal)?;

        if let (Some(cal), Some(rid)) = (&self.decision_reminders, entry.reminder_id) {
            match cal.complete_reminder(ws, user_id, rid, true).await {
                Ok(()) | Err(AppError::NotFound) => {}
                Err(err) => return Err(err),
            }
        }
        Ok(entry)
    }

    pub async fn get_calibration_stats(
        &self,
        ws: Uuid,
        user_id: Uuid,
    ) -> Result<CalibrationStats, AppError> {
        let rows = sqlx::query(
            r#"
            SELECT d.confidence_pct, d.status, d.review_due_at, d.outcome_score,
                   d.prescient_persona_ids, COALESCE(w.persona_ids, '{}'::uuid[]) AS session_pids
            FROM decision_ledger_entries d
            LEFT JOIN war_room_sessions w ON w.id = d.war_room_session_id
            WHERE d.workspace_id = $1 AND d.user_id = $2
            "#,
        )
        .bind(ws)
        .bind(user_id)
        .fetch_all(&self.pool)
        .await
        .map_err(AppError::internal)?;

        let now = Utc::now();
        let mut total = 0i32;
        let mut reviewed = 0i32;
        let mut due = 0i32;
        let mut open = 0i32;
        let mut sum_conf = 0.0f64;
        let mut sum_outcome = 0.0f64;
        let mut sum_brier = 0.0f64;
        let mut prescient_cnt: HashMap<Uuid, i32> = HashMap::new();
        let mut particip_cnt: HashMap<Uuid, i32> = HashMap::new();
        let mut persona_set: HashSet<Uuid> = HashSet::new();

        struct BucketAcc {
            label: &'static str,
            min_pct: i32,
            max_pct: i32,
            count: i32,
            sum_conf: f64,
            sum_outcome: f64,
        }
        let mut below50 = BucketAcc {
            label: "<50%",
            min_pct: 1,
            max_pct: 49,
            count: 0,
            sum_conf: 0.0,
            sum_outcome: 0.0,
        };
        let mut std_buckets = [
            BucketAcc {
                label: "50-59%",
                min_pct: 50,
                max_pct: 59,
                count: 0,
                sum_conf: 0.0,
                sum_outcome: 0.0,
            },
            BucketAcc {
                label: "60-69%",
                min_pct: 60,
                max_pct: 69,
                count: 0,
                sum_conf: 0.0,
                sum_outcome: 0.0,
            },
            BucketAcc {
                label: "70-79%",
                min_pct: 70,
                max_pct: 79,
                count: 0,
                sum_conf: 0.0,
                sum_outcome: 0.0,
            },
            BucketAcc {
                label: "80-89%",
                min_pct: 80,
                max_pct: 89,
                count: 0,
                sum_conf: 0.0,
                sum_outcome: 0.0,
            },
            BucketAcc {
                label: "90-99%",
                min_pct: 90,
                max_pct: 99,
                count: 0,
                sum_conf: 0.0,
                sum_outcome: 0.0,
            },
        ];

        for row in rows {
            let conf_pct: i32 = row.try_get("confidence_pct").map_err(AppError::internal)?;
            let status: String = row.try_get("status").map_err(AppError::internal)?;
            let review_due_at: chrono::DateTime<Utc> =
                row.try_get("review_due_at").map_err(AppError::internal)?;
            let outcome_score: Option<f64> =
                row.try_get("outcome_score").map_err(AppError::internal)?;
            let prescient_ids: Vec<Uuid> = row
                .try_get("prescient_persona_ids")
                .map_err(AppError::internal)?;
            let session_pids: Vec<Uuid> =
                row.try_get("session_pids").map_err(AppError::internal)?;

            total += 1;
            let eff = effective_decision_status(&status, review_due_at, now);
            match eff {
                DECISION_DUE => due += 1,
                DECISION_OPEN => open += 1,
                DECISION_REVIEWED => reviewed += 1,
                _ => {}
            }

            if eff == DECISION_REVIEWED
                && let Some(o) = outcome_score
            {
                let p = f64::from(conf_pct) / 100.0;
                let diff = p - o;
                sum_conf += f64::from(conf_pct);
                sum_outcome += o;
                sum_brier += diff * diff;

                if conf_pct < 50 {
                    below50.count += 1;
                    below50.sum_conf += f64::from(conf_pct);
                    below50.sum_outcome += o;
                } else {
                    for b in &mut std_buckets {
                        if conf_pct >= b.min_pct && conf_pct <= b.max_pct {
                            b.count += 1;
                            b.sum_conf += f64::from(conf_pct);
                            b.sum_outcome += o;
                            break;
                        }
                    }
                }

                let mut seen_session = HashSet::new();
                for pid in session_pids {
                    if seen_session.insert(pid) {
                        *particip_cnt.entry(pid).or_insert(0) += 1;
                        persona_set.insert(pid);
                    }
                }
                let mut seen_prescient = HashSet::new();
                for pid in prescient_ids {
                    if seen_prescient.insert(pid) {
                        *prescient_cnt.entry(pid).or_insert(0) += 1;
                        persona_set.insert(pid);
                        if !seen_session.contains(&pid) {
                            *particip_cnt.entry(pid).or_insert(0) += 1;
                        }
                    }
                }
            }
        }

        let mut stats = CalibrationStats {
            total_decisions: total,
            reviewed_count: reviewed,
            due_count: due,
            open_count: open,
            avg_confidence_pct: 0.0,
            avg_outcome_rate: 0.0,
            brier_score: None,
            calibration_grade: "Insufficient Data".into(),
            buckets: Vec::new(),
            persona_prescience: Vec::new(),
        };

        if reviewed > 0 {
            let brier = sum_brier / f64::from(reviewed);
            stats.brier_score = Some(brier);
            stats.avg_confidence_pct = round2(sum_conf / f64::from(reviewed));
            stats.avg_outcome_rate = round4(sum_outcome / f64::from(reviewed));
            stats.calibration_grade = grade_brier(brier).into();
        }

        if below50.count > 0 {
            stats.buckets.push(CalibrationBucket {
                label: below50.label.into(),
                min_pct: below50.min_pct,
                max_pct: below50.max_pct,
                count: below50.count,
                avg_confidence_pct: round2(below50.sum_conf / f64::from(below50.count)),
                actual_success_pct: round2(
                    (below50.sum_outcome / f64::from(below50.count)) * 100.0,
                ),
            });
        }
        for b in &std_buckets {
            let mut cb = CalibrationBucket {
                label: b.label.into(),
                min_pct: b.min_pct,
                max_pct: b.max_pct,
                count: b.count,
                avg_confidence_pct: 0.0,
                actual_success_pct: 0.0,
            };
            if b.count > 0 {
                cb.avg_confidence_pct = round2(b.sum_conf / f64::from(b.count));
                cb.actual_success_pct = round2((b.sum_outcome / f64::from(b.count)) * 100.0);
            }
            stats.buckets.push(cb);
        }

        if !persona_set.is_empty() {
            let all_ids: Vec<Uuid> = persona_set.into_iter().collect();
            let profiles = self.load_personas(ws, user_id, &all_ids).await?;
            let by_id: HashMap<Uuid, _> = profiles.into_iter().map(|p| (p.id, p)).collect();

            for pid in all_ids {
                let (name, color) = by_id
                    .get(&pid)
                    .map(|p| (p.name.clone(), p.color.clone()))
                    .unwrap_or_else(|| ("Former Persona".into(), "#6366f1".into()));
                let pc = prescient_cnt.get(&pid).copied().unwrap_or(0);
                let part = particip_cnt.get(&pid).copied().unwrap_or(0);
                let rate = if part > 0 {
                    round4(f64::from(pc) / f64::from(part))
                } else {
                    0.0
                };
                stats.persona_prescience.push(PersonaPrescienceStat {
                    persona_id: pid,
                    persona_name: name,
                    persona_color: color,
                    prescient_count: pc,
                    participated_count: part,
                    prescience_rate: rate,
                });
            }
            stats.persona_prescience.sort_by(|a, b| {
                b.prescient_count
                    .cmp(&a.prescient_count)
                    .then_with(|| {
                        b.prescience_rate
                            .partial_cmp(&a.prescience_rate)
                            .unwrap_or(std::cmp::Ordering::Equal)
                    })
                    .then_with(|| a.persona_name.cmp(&b.persona_name))
            });
        }

        Ok(stats)
    }
}
