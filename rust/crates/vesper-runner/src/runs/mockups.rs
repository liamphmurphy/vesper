//! Port of `server/internal/runs/mockups.go`: mockups a chat persona drafts or
//! revises with a person, and the person's review of them.
//!
//! The artifact store (Go `artifacts.Service` and `AddVersionTx`) joins as the
//! stand-in [`MockupArtifacts`] on
//! [`Service::mockup_artifacts`](super::Service). Without one a mockup can't be
//! created or revised and a review can't carry a snapshot, as in Go (where a
//! nil `Artifacts` is an error or a panic). The pure helpers of the artifacts
//! package this file calls (`CleanReviewPins`, `GatherReviewNote`,
//! `SourceSHA256`) are reproduced here, so a review without a snapshot works
//! with no store.

use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_harness::gocompat::go_quote;

use super::Caller;
use super::Service;
use super::chat::{ChatContextRef, one};
use crate::pageview;
use crate::store::artifacts as qa;
use crate::store::chat as qc;
use crate::store::models::{Artifact, ArtifactVersion};

/// A mockup review decision: approved.
pub const REVIEW_APPROVED: &str = "approved";
/// A mockup review decision: changes requested.
pub const REVIEW_CHANGES_REQUESTED: &str = "changes_requested";

/// Limits on pinned review comments (Go `artifacts.MaxReviewPins` and
/// `MaxReviewPinText`).
pub const MAX_REVIEW_PINS: usize = 50;
pub const MAX_REVIEW_PIN_TEXT: usize = 500;

fn db(e: sqlx::Error) -> AppError {
    AppError::internal(e)
}

/// The author of an artifact or version (Go `artifacts.Actor`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Actor {
    /// user | agent
    pub typ: String,
    pub id: Uuid,
}

/// A comment a reviewer pinned on a mockup version. `x` and `y` are fractions
/// of the drawing's width and height, so a pin stays put at any zoom (Go
/// `artifacts.ReviewPin`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ReviewPin {
    pub x: f64,
    pub y: f64,
    pub text: String,
}

/// A decoded, checked snapshot ready to store (Go `artifacts.ReviewSnapshot`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReviewSnapshot {
    pub png: Vec<u8>,
    pub renderer: String,
    pub source_sha256: String,
}

/// The artifact store a chat's mockups live in (Go `artifacts.Service`). A
/// stand-in until that domain is ported.
pub trait MockupArtifacts: Send + Sync {
    /// Creates a mockup from SVG source inside the caller's transaction (Go
    /// `CreateMockupTx`).
    fn create_mockup_tx<'a>(
        &'a self,
        conn: &'a mut PgConnection,
        ws: Uuid,
        by: &'a Actor,
        title: &'a str,
        svg: &'a str,
    ) -> BoxFuture<'a, Result<Artifact, AppError>>;

    /// Validates SVG source and adds it as a new version of a locked mockup
    /// in the caller's transaction (Go `artifacts.Mockup` then
    /// `AddVersionTx` with a note).
    fn add_mockup_version_tx<'a>(
        &'a self,
        conn: &'a mut PgConnection,
        artifact: &'a Artifact,
        svg: &'a str,
        by: &'a Actor,
        note: &'a str,
    ) -> BoxFuture<'a, Result<ArtifactVersion, AppError>>;

    /// Stores a snapshot's PNG under a new key, returning it. The caller
    /// records the key in the same transaction as the review and calls
    /// [`MockupArtifacts::delete_review_snapshot`] if that fails (Go
    /// `PutReviewSnapshot` and its cleanup function).
    fn put_review_snapshot<'a>(
        &'a self,
        ws: Uuid,
        version_id: Uuid,
        snap: &'a ReviewSnapshot,
    ) -> BoxFuture<'a, Result<String, AppError>>;

    /// Removes a stored snapshot. A failure leaves only an unreferenced blob
    /// behind, so it isn't reported (Go `DeleteReviewSnapshot`).
    fn delete_review_snapshot<'a>(&'a self, key: &'a str) -> BoxFuture<'a, ()>;
}

/// Trims each pin's text and rejects too many pins, empty or overlong
/// comments, and positions off the drawing (Go `artifacts.CleanReviewPins`).
pub fn clean_review_pins(pins: Vec<ReviewPin>) -> Result<Vec<ReviewPin>, AppError> {
    if pins.len() > MAX_REVIEW_PINS {
        return Err(AppError::invalid(
            "pins",
            format!("at most {MAX_REVIEW_PINS} pinned comments"),
        ));
    }
    let mut out = Vec::with_capacity(pins.len());
    for (i, mut p) in pins.into_iter().enumerate() {
        p.text = p.text.trim().to_owned();
        let n = i + 1;
        if p.text.is_empty() {
            return Err(AppError::invalid("pins", format!("pin {n} has no comment")));
        }
        if p.text.chars().count() > MAX_REVIEW_PIN_TEXT {
            return Err(AppError::invalid(
                "pins",
                format!("pin {n} is longer than {MAX_REVIEW_PIN_TEXT} characters"),
            ));
        }
        // Also rejects NaN.
        if !((0.0..=1.0).contains(&p.x) && (0.0..=1.0).contains(&p.y)) {
            return Err(AppError::invalid(
                "pins",
                format!("pin {n} is off the drawing"),
            ));
        }
        out.push(p);
    }
    Ok(out)
}

/// Appends the pins to the reviewer's note as a numbered list, each with its
/// position in percent, so anything that reads `review_note` (the waiting
/// agent, the ticket's mockup gate) sees them (Go `artifacts.GatherReviewNote`).
pub fn gather_review_note(note: &str, pins: &[ReviewPin]) -> String {
    if pins.is_empty() {
        return note.to_owned();
    }
    let mut b = String::new();
    if !note.is_empty() {
        b.push_str(note);
        b.push_str("\n\n");
    }
    b.push_str("Pinned comments (% across, % down the drawing):");
    for (i, p) in pins.iter().enumerate() {
        // Go's math.Round rounds half away from zero, as f64::round does.
        b.push_str(&format!(
            "\n{}. ({}%, {}%) {}",
            i + 1,
            (p.x * 100.0).round() as i64,
            (p.y * 100.0).round() as i64,
            p.text.split_whitespace().collect::<Vec<_>>().join(" ")
        ));
    }
    b
}

/// The hex SHA-256 a snapshot names its source by (Go
/// `artifacts.SourceSHA256`).
pub fn source_sha256(body: &str) -> String {
    hex::encode(Sha256::digest(body.as_bytes()))
}

/// What create_mockup returns to the agent.
#[derive(Clone, Debug)]
pub struct MockupOutcome {
    pub artifact: Artifact,
    pub version: ArtifactVersion,
}

/// A mockup a persona drafts, or revises, in a chat with a person.
#[derive(Clone, Debug, Default)]
pub struct ChatMockup {
    pub chat_id: Uuid,
    pub title: String,
    pub svg: String,
    pub note: String,
    /// Revises a mockup made in this chat instead of creating one.
    pub mockup_id: Option<Uuid>,
}

impl Service {
    /// Saves a chat persona's mockup through the same profile normalization
    /// and validation. The mockup remembers its chat, so a review of it is
    /// told there ([`Service::review_mockup`]). Nothing waits for the review:
    /// the chat shows the mockup as a card the person decides on in place.
    pub async fn create_chat_mockup(
        &self,
        c: &Caller,
        input: ChatMockup,
    ) -> Result<MockupOutcome, AppError> {
        let by = Actor {
            typ: "agent".to_owned(),
            id: c.agent.id,
        };
        let ws = c.agent.workspace_id;
        let viewer = pageview::from().user_id;
        let store = self.mockup_artifacts.as_deref().ok_or_else(no_store)?;
        let mut tx = self.pool.begin().await.map_err(db)?;
        let (a, version) = match input.mockup_id {
            Some(mockup_id) => {
                let a = qa::lock_artifact(&mut *tx, mockup_id, ws, viewer)
                    .await
                    .map_err(db)?;
                let a = match a {
                    Some(a) if a.r#type == "mockup" && a.chat_session_id == Some(input.chat_id) => {
                        a
                    }
                    _ => {
                        return Err(AppError::invalid(
                            "mockup_id",
                            "not a mockup made in this chat",
                        ));
                    }
                };
                let v = store
                    .add_mockup_version_tx(&mut tx, &a, &input.svg, &by, &input.note)
                    .await?;
                (a, Some(v))
            }
            None => {
                let a = store
                    .create_mockup_tx(&mut tx, ws, &by, &input.title, &input.svg)
                    .await?;
                qa::set_artifact_chat(&mut *tx, Some(input.chat_id), a.id, ws)
                    .await
                    .map_err(db)?;
                (a, None)
            }
        };
        let artifact = one(qa::get_artifact(&mut *tx, a.id, ws, viewer).await)?;
        let version = match version {
            Some(v) => v,
            None => {
                let current = artifact
                    .current_version_id
                    .ok_or_else(|| AppError::internal(sqlx::Error::RowNotFound))?;
                one(qa::get_artifact_version(&mut *tx, current, a.id, ws, viewer).await)?
            }
        };
        tx.commit().await.map_err(db)?;
        Ok(MockupOutcome { artifact, version })
    }

    /// Records a person's decision on a mockup's current version. `snap`,
    /// when set, is the picture the decision was made on; it replaces any
    /// earlier snapshot of the version, and a review without one clears it, so
    /// a snapshot always belongs to the latest decision.
    #[allow(clippy::too_many_arguments)]
    pub async fn review_mockup(
        &self,
        ws: Uuid,
        user_id: Uuid,
        artifact_id: Uuid,
        version_id: Uuid,
        decision: &str,
        note: &str,
        pins: Vec<ReviewPin>,
        snap: Option<&ReviewSnapshot>,
    ) -> Result<Artifact, AppError> {
        let note = note.trim();
        let pins = clean_review_pins(pins)?;
        let pins_json = serde_json::to_value(&pins).map_err(AppError::internal)?;
        // The blob is written before the transaction (a store can't join it)
        // and removed again if the review doesn't commit.
        let mut snap_key: Option<String> = None;
        if let Some(snap) = snap {
            let store = self.mockup_artifacts.as_deref().ok_or_else(|| {
                AppError::internal("runs: no artifact store for review snapshots")
            })?;
            snap_key = Some(store.put_review_snapshot(ws, version_id, snap).await?);
        }
        let res = self
            .review_mockup_tx(
                ws,
                user_id,
                artifact_id,
                version_id,
                decision,
                note,
                &pins,
                &pins_json,
                snap,
                snap_key.as_deref(),
            )
            .await;
        let (out, replaced_key) = match res {
            Ok(v) => v,
            Err(e) => {
                if let (Some(key), Some(store)) = (&snap_key, self.mockup_artifacts.as_deref()) {
                    store.delete_review_snapshot(key).await;
                }
                return Err(e);
            }
        };
        if !replaced_key.is_empty()
            && snap_key.as_deref() != Some(replaced_key.as_str())
            && let Some(store) = self.mockup_artifacts.as_deref()
        {
            store.delete_review_snapshot(&replaced_key).await;
        }
        Ok(out)
    }

    /// The review's transaction: the updated artifact and the key of the
    /// snapshot it replaced ("" if none).
    #[allow(clippy::too_many_arguments)]
    async fn review_mockup_tx(
        &self,
        ws: Uuid,
        user_id: Uuid,
        artifact_id: Uuid,
        version_id: Uuid,
        decision: &str,
        note: &str,
        pins: &[ReviewPin],
        pins_json: &serde_json::Value,
        snap: Option<&ReviewSnapshot>,
        snap_key: Option<&str>,
    ) -> Result<(Artifact, String), AppError> {
        let viewer = pageview::from().user_id;
        let mut tx = self.pool.begin().await.map_err(db)?;
        let Some(a) = qa::lock_artifact(&mut *tx, artifact_id, ws, viewer)
            .await
            .map_err(db)?
        else {
            return Err(AppError::not_found());
        };
        if a.r#type != "mockup" {
            return Err(AppError::invalid("artifact", "only mockups are reviewed"));
        }
        if decision != REVIEW_APPROVED && decision != REVIEW_CHANGES_REQUESTED {
            return Err(AppError::invalid(
                "decision",
                "must be approved or changes_requested",
            ));
        }
        if decision == REVIEW_CHANGES_REQUESTED && note.is_empty() {
            return Err(AppError::invalid("note", "say what should change"));
        }
        if a.current_version_id != Some(version_id) {
            return Err(AppError::conflict(
                "a newer version exists; review that one",
            ));
        }
        let prev = one(qa::get_artifact_version(&mut *tx, version_id, a.id, ws, viewer).await)?;
        if let Some(snap) = snap
            && source_sha256(prev.body_md.as_deref().unwrap_or("")) != snap.source_sha256
        {
            return Err(AppError::invalid(
                "snapshot",
                "is of a different version of this mockup",
            ));
        }
        let replaced_key = prev.review_snapshot_key.clone().unwrap_or_default();
        let note = gather_review_note(note, pins);
        let v = one(qa::review_artifact_version(
            &mut *tx,
            &qa::ReviewArtifactVersionParams {
                id: version_id,
                review_state: Some(decision.to_owned()),
                reviewed_by_user_id: Some(user_id),
                review_note: note.clone(),
                review_pins: pins_json.clone(),
                snapshot_key: snap_key.map(str::to_owned),
                snapshot_renderer: snap.map(|s| s.renderer.clone()),
                snapshot_sha256: snap.map(|s| s.source_sha256.clone()),
            },
        )
        .await)?;
        if let Some(chat_id) = a.chat_session_id {
            mockup_review_notice(&mut tx, ws, chat_id, &a, &v.label, decision, &note).await?;
        }
        let out = one(qa::get_artifact(&mut *tx, a.id, ws, viewer).await)?;
        tx.commit().await.map_err(db)?;
        Ok((out, replaced_key))
    }
}

fn no_store() -> AppError {
    AppError::internal("runs: no artifact store")
}

/// What a chat is told when a person decides on a mockup a persona made
/// there. It's a system message the person sees in the transcript; its
/// artifact ref puts it in the next turn's prompt (`runner.ChatTurnContext`).
/// It starts no turn, like design review feedback.
async fn mockup_review_notice(
    conn: &mut PgConnection,
    ws: Uuid,
    chat_id: Uuid,
    a: &Artifact,
    label: &str,
    decision: &str,
    note: &str,
) -> Result<(), AppError> {
    one(qc::lock_chat_session(&mut *conn, chat_id, ws).await)?;
    let mut body = format!("Mockup {} {label} approved.", go_quote(&a.title));
    if decision == REVIEW_CHANGES_REQUESTED {
        body = format!(
            "Changes requested on mockup {} {label}:\n{note}",
            go_quote(&a.title)
        );
    } else if !note.is_empty() {
        body.push_str("\nNote: ");
        body.push_str(note);
    }
    let refs = serde_json::to_value([ChatContextRef {
        kind: "artifact".to_owned(),
        id: Some(a.id),
        ..ChatContextRef::default()
    }])
    .map_err(AppError::internal)?;
    one(qc::append_chat_message(
        &mut *conn,
        &qc::AppendChatMessageParams {
            session_id: chat_id,
            role: "system".to_owned(),
            body_md: body,
            context_refs: refs,
            citations: json!([]),
            ..qc::AppendChatMessageParams::default()
        },
    )
    .await)?;
    Ok(())
}

#[cfg(test)]
#[path = "mockups_tests.rs"]
mod tests;
