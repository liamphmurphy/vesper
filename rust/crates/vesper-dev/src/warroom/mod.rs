//! Multi-Persona Blind War Room deliberation and the Calibrated Decision Ledger
//! backed by Postgres, with narrow `Option<Arc<dyn ...>>` port traits for
//! Knowledge notes (`DecisionNoteStore`) and Calendar reminders
//! (`DecisionReminderStore`). No production code installs either yet, so a
//! committed decision writes no note or reminder outside tests.

pub mod decisions;
pub mod panel;
pub mod service;
pub mod store;
pub mod synthesis;
pub mod types;

pub use panel::default_suggest_panel;
pub use service::{Service, format_model_spec, parse_model_spec};
pub use synthesis::{default_persona_runner, grade_brier};
pub use types::*;

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use uuid::Uuid;

    struct RecordingRunner {
        blind_sibling_counts: Mutex<Vec<usize>>,
    }

    impl PersonaRunner for RecordingRunner {
        fn run<'a>(
            &'a self,
            req: PersonaPromptRequest,
        ) -> BoxFuture<'a, Result<PersonaPromptResponse, String>> {
            Box::pin(async move {
                if req.phase == PHASE_BLIND {
                    self.blind_sibling_counts
                        .lock()
                        .expect("lock")
                        .push(req.sibling_entries.len() + req.all_blind_entries.len());
                }
                Ok(default_persona_runner(&req))
            })
        }
    }

    #[test]
    fn model_spec_roundtrip_and_suggest_panel() {
        assert_eq!(
            parse_model_spec("claude_code:claude-sonnet-4-6"),
            ("claude_code".into(), "claude-sonnet-4-6".into())
        );
        assert_eq!(parse_model_spec("auto"), (String::new(), String::new()));
        assert_eq!(format_model_spec("codex", "gpt-5.4"), "codex:gpt-5.4");

        let panel = default_suggest_panel(&SuggestPanelInput {
            title: "Migrate Postgres schema and API cache".into(),
            prompt: "Should we split database writes behind an adapter?".into(),
            count: 3,
            ..Default::default()
        });
        assert_eq!(panel.len(), 3);
        assert!(panel.iter().all(|p| p.ephemeral));
    }

    #[tokio::test]
    async fn db_warroom_blind_isolation_and_decision_calibration() {
        let db = match vesper_db::testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("testdb: {e}"),
        };
        let ws_id = Uuid::new_v4();
        let user_id = Uuid::new_v4();
        sqlx::query("INSERT INTO workspaces (id, name, slug) VALUES ($1, 'wr-ws', 'wr-ws')")
            .bind(ws_id)
            .execute(&db.pool)
            .await
            .expect("insert ws");
        sqlx::query(
            "INSERT INTO users (id, workspace_id, email, name, initials, password_hash) VALUES ($1, $2, 'wr@test.local', 'WR', 'WR', 'x')",
        )
        .bind(user_id)
        .bind(ws_id)
        .execute(&db.pool)
        .await
        .expect("insert user");

        let recorder = Arc::new(RecordingRunner {
            blind_sibling_counts: Mutex::new(Vec::new()),
        });
        let mut svc = Service::new(db.pool.clone());
        svc.runner = Some(recorder.clone());

        let sess = svc
            .create_session(
                ws_id,
                user_id,
                CreateSessionInput {
                    title: "Adopt Rust Server".into(),
                    prompt: "Should we port the Go server to Rust?".into(),
                    ephemeral_personas: vec![
                        EphemeralPersonaInput {
                            name: "Systems Architect".into(),
                            role: "architecture".into(),
                            ..Default::default()
                        },
                        EphemeralPersonaInput {
                            name: "Skeptical Reviewer".into(),
                            role: "security".into(),
                            ..Default::default()
                        },
                    ],
                    ..Default::default()
                },
            )
            .await
            .expect("create session");
        assert_eq!(sess.status, STATUS_DRAFT);

        let detail = svc
            .run_deliberation(ws_id, user_id, sess.id, PHASE_ALL)
            .await
            .expect("run deliberation");
        assert_eq!(detail.session.status, STATUS_READY);
        assert_eq!(detail.blind_entries.len(), 2);
        assert_eq!(detail.red_team_entries.len(), 2);
        assert!(detail.session.synthesis.is_some());
        assert_eq!(
            *recorder.blind_sibling_counts.lock().expect("lock"),
            vec![0, 0]
        );

        let dec = svc
            .commit_decision(
                ws_id,
                user_id,
                Some(sess.id),
                CommitDecisionInput {
                    title: "Adopt Rust Server".into(),
                    decision_summary: "Port incrementally crate by crate.".into(),
                    confidence_pct: 80,
                    review_interval_days: 30,
                    ..Default::default()
                },
            )
            .await
            .expect("commit decision");
        assert_eq!(dec.status, DECISION_OPEN);

        let graded = svc
            .record_outcome(
                ws_id,
                user_id,
                dec.id,
                RecordOutcomeInput {
                    outcome: OUTCOME_SUCCEEDED.into(),
                    outcome_notes: "Clean cutover".into(),
                    ..Default::default()
                },
            )
            .await
            .expect("record outcome");
        assert_eq!(graded.status, DECISION_REVIEWED);

        let stats = svc
            .get_calibration_stats(ws_id, user_id)
            .await
            .expect("calibration stats");
        assert_eq!(stats.total_decisions, 1);
        assert_eq!(stats.reviewed_count, 1);
        assert_eq!(stats.calibration_grade, "Oracle");

        db.close().await;
    }
}
