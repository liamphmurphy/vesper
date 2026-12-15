//! Production adapters for the War Room's decision ledger: the Knowledge note
//! and the Calendar reminder a committed decision creates.
//!
//! `vesper-dev` can't depend on the wiki or calendar crates, so it declares
//! [`DecisionNoteStore`] and [`DecisionReminderStore`] and they're implemented
//! here with the same service calls the Knowledge and Calendar tools make.

use futures_util::future::BoxFuture;
use uuid::Uuid;
use vesper_comms::calendar::{CreateReminderInput, Service as CalendarService};
use vesper_core::error::AppError;
use vesper_dev::warroom::{
    DecisionNoteStore, DecisionReminderStore, NewDecisionNote, NewDecisionReminder,
};
use vesper_knowledge::wiki::{self, notes};

/// Creates `Decisions/…` notes. Uses create mode so a taken path is an
/// `Invalid { field: "path" }` and the War Room retries with a suffix instead
/// of overwriting an earlier decision.
pub struct WikiDecisionNotes(pub wiki::Service);

impl DecisionNoteStore for WikiDecisionNotes {
    fn create_decision_note<'a>(
        &'a self,
        ws: Uuid,
        user_id: Uuid,
        note: NewDecisionNote,
    ) -> BoxFuture<'a, Result<(Uuid, String), AppError>> {
        Box::pin(async move {
            let properties = note.properties.as_object().cloned();
            let res = self
                .0
                .save_as_user(
                    ws,
                    user_id,
                    notes::Save {
                        path: note.path.clone(),
                        title: Some(note.title),
                        body: note.body_md,
                        mode: notes::MODE_CREATE.to_owned(),
                        note: note.summary,
                        properties,
                        ..Default::default()
                    },
                )
                .await?;
            let path = res.note.path.clone().unwrap_or(note.path);
            Ok((res.note.id, path))
        })
    }
}

/// Creates and completes the review reminders.
pub struct CalendarDecisionReminders(pub CalendarService);

impl DecisionReminderStore for CalendarDecisionReminders {
    fn create_reminder<'a>(
        &'a self,
        ws: Uuid,
        user_id: Uuid,
        input: NewDecisionReminder,
    ) -> BoxFuture<'a, Result<Uuid, AppError>> {
        Box::pin(async move {
            let rem = self
                .0
                .create_reminder(
                    ws,
                    user_id,
                    CreateReminderInput {
                        title: input.title,
                        notes: input.notes,
                        list_name: input.list_name,
                        due_at: Some(input.due_at),
                        priority: input.priority,
                        ..Default::default()
                    },
                )
                .await?;
            Ok(rem.id)
        })
    }

    fn complete_reminder<'a>(
        &'a self,
        ws: Uuid,
        user_id: Uuid,
        reminder_id: Uuid,
        completed: bool,
    ) -> BoxFuture<'a, Result<(), AppError>> {
        Box::pin(async move {
            self.0
                .complete_reminder(ws, user_id, reminder_id, completed)
                .await?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use chrono::{Duration, Utc};
    use vesper_db::testdb;

    use super::*;

    async fn seeded() -> (testdb::TestDb, Uuid, Uuid) {
        let db = testdb::new().await.expect("test database");
        vesper_db::seed::run(
            &db.pool,
            &vesper_db::seed::Options::default(),
            vesper_core::auth::hash_password,
        )
        .await
        .expect("seed");
        let (ws,): (Uuid,) = sqlx::query_as("SELECT id FROM workspaces LIMIT 1")
            .fetch_one(&db.pool)
            .await
            .expect("workspace");
        let me = vesper_db::identity::get_local_user(&db.pool)
            .await
            .expect("local user")
            .expect("seeded user");
        (db, ws, me.id)
    }

    #[tokio::test]
    async fn warroom_stores_decision_note_is_created_and_a_taken_path_is_invalid() {
        let (db, ws, user) = seeded().await;
        let artifacts = vesper_knowledge::artifacts::service::Service {
            pool: db.pool.clone(),
            blobs: None,
            bucket: "artifacts".to_owned(),
        };
        let store = WikiDecisionNotes(wiki::Service::new(db.pool.clone(), artifacts));
        let note = || NewDecisionNote {
            path: "Decisions/ship-it".into(),
            title: "Ship it".into(),
            summary: "Decided".into(),
            properties: serde_json::json!({"type": "decision", "status": "open"}),
            body_md: "# Ship it\n\nBody".into(),
        };
        let (id, path) = store
            .create_decision_note(ws, user, note())
            .await
            .expect("note");
        assert_eq!(path, "Decisions/ship-it");
        let (stored_path, typ): (Option<String>, String) =
            sqlx::query_as("SELECT path, type FROM artifacts WHERE id = $1")
                .bind(id)
                .fetch_one(&db.pool)
                .await
                .expect("artifact row");
        assert_eq!(
            (stored_path.as_deref(), typ.as_str()),
            (Some("Decisions/ship-it"), "note")
        );

        let again = store.create_decision_note(ws, user, note()).await;
        assert!(
            matches!(again, Err(AppError::Invalid { ref field, .. }) if field == "path"),
            "{again:?}"
        );
        db.close().await;
    }

    #[tokio::test]
    async fn warroom_stores_reminder_is_created_and_completed() {
        let (db, ws, user) = seeded().await;
        let store = CalendarDecisionReminders(CalendarService::new(
            db.pool.clone(),
            vesper_db::secrets::Service::new(db.pool.clone(), None),
        ));
        let due = Utc::now() + Duration::days(7);
        let id = store
            .create_reminder(
                ws,
                user,
                NewDecisionReminder {
                    list_name: "Decisions".into(),
                    title: "Review decision: Ship it".into(),
                    notes: "n".into(),
                    due_at: due,
                    priority: 5,
                },
            )
            .await
            .expect("reminder");
        let (list, completed): (String, bool) =
            sqlx::query_as("SELECT list_name, completed FROM reminders WHERE id = $1")
                .bind(id)
                .fetch_one(&db.pool)
                .await
                .expect("row");
        assert_eq!((list.as_str(), completed), ("Decisions", false));

        store
            .complete_reminder(ws, user, id, true)
            .await
            .expect("complete");
        let (completed,): (bool,) = sqlx::query_as("SELECT completed FROM reminders WHERE id = $1")
            .bind(id)
            .fetch_one(&db.pool)
            .await
            .expect("row");
        assert!(completed);
        db.close().await;
    }
}
