//! Port of `server/internal/wiki/reviews.go`: per-change review of a
//! suggested (or directly published) version, and restoring an old version.

use serde::{Deserialize, Serialize};
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_core::pageview;
use vesper_db::models::ArtifactVersion;

use super::notes::{Save, SaveResult, current};
use super::queries::{
    append_chat_message, db, decide_version, delete_artifact, get_artifact_version,
    list_suggestions, lock_artifact, lock_chat_session,
};
use super::service::Service;
use crate::artifacts::Properties;
use crate::artifacts::{
    self, Actor, NewVersion, PUBLISHED, PageChange, REJECTED, SUGGESTED, apply_page_change,
    decode_properties, normalize_properties,
};

/// One accept/reject of a pending change.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReviewDecision {
    pub index: i32,
    pub accept: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
}

impl Service {
    pub async fn resolve_changes(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        vid: Uuid,
        decisions: &[ReviewDecision],
    ) -> Result<ArtifactVersion, AppError> {
        if decisions.is_empty() {
            return Err(AppError::invalid(
                "decisions",
                "select at least one pending change",
            ));
        }
        pageview::person(user, async {
            let viewer = Some(user);
            let mut tx = self.begin(ws).await?;
            let a = lock_artifact(&mut tx, ws, id, viewer)
                .await?
                .ok_or(AppError::NotFound)?;
            let v = get_artifact_version(&mut tx, ws, id, vid, viewer)
                .await?
                .ok_or(AppError::NotFound)?;
            let mut changes: Vec<PageChange> = if v.changes.is_null() {
                Vec::new()
            } else {
                serde_json::from_value(v.changes.clone()).map_err(AppError::internal)?
            };
            if changes.is_empty() {
                return Err(AppError::conflict("this version has no per-change review"));
            }
            let direct = v.state == PUBLISHED;
            if v.state != SUGGESTED && (!direct || v.review_state.as_deref() != Some("pending")) {
                return Err(AppError::conflict("this version was already reviewed"));
            }
            for d in decisions {
                let ok = usize::try_from(d.index)
                    .ok()
                    .and_then(|i| changes.get(i))
                    .is_some_and(|c| c.state == "pending");
                if !ok {
                    return Err(AppError::invalid(
                        "decisions",
                        format!("unknown or already decided change {}", d.index),
                    ));
                }
            }
            let (mut body, _) = current(&mut tx, &a).await?;
            let before = body.clone();
            let mut props = Properties::new();
            if let Some(cv) = a.current_version_id {
                let cur = get_artifact_version(&mut tx, ws, id, cv, viewer)
                    .await?
                    .ok_or(AppError::NotFound)?;
                props = decode_properties(&cur.properties);
            }
            let old_props = normalize_properties(&props).ok();
            let mut feedback: Vec<String> = Vec::new();
            let mut seen = std::collections::HashSet::new();
            for d in decisions {
                if !seen.insert(d.index) {
                    return Err(AppError::invalid(
                        "decisions",
                        format!("duplicate change {}", d.index),
                    ));
                }
                let Some(c) = usize::try_from(d.index)
                    .ok()
                    .and_then(|i| changes.get_mut(i))
                else {
                    continue;
                };
                c.reason = d.reason.clone();
                c.state = if d.accept { "accepted" } else { "rejected" }.to_owned();
                if (!direct && d.accept) || (direct && !d.accept) {
                    let (nb, applied) = apply_page_change(&body, &mut props, &*c, direct);
                    body = nb;
                    if !applied {
                        c.state = "stale".to_owned();
                        c.reason = "The page changed; the human edit was preserved.".to_owned();
                    }
                }
                if c.state == "rejected" || c.state == "stale" {
                    feedback.push(format!("Change {} {}: {}", c.index, c.state, c.reason));
                }
            }
            let raw = normalize_properties(&props)?;
            let mut out = v.clone();
            if body != before || Some(&raw) != old_props.as_ref() {
                let r = artifacts::markdown(&body).await?;
                out = artifacts::add_version_tx(
                    &mut tx,
                    &a,
                    r,
                    &Actor {
                        kind: "user".into(),
                        id: user,
                    },
                    &NewVersion {
                        properties: Some(raw),
                        state: PUBLISHED.into(),
                        based_on: a.current_version_id,
                        note: format!("Reviewed changes from version {}", v.label),
                        ..NewVersion::default()
                    },
                )
                .await?;
            }
            let pending = changes.iter().any(|c| c.state == "pending");
            let rejected = changes
                .iter()
                .any(|c| c.state == "rejected" || c.state == "stale");
            let review = if pending {
                "pending"
            } else if rejected {
                "changes_requested"
            } else {
                "approved"
            };
            let raw_changes = serde_json::to_value(&changes).map_err(AppError::internal)?;
            let set: Option<Uuid> = sqlx::query_scalar(
                "UPDATE artifact_versions v SET changes = $1, review_state = $2
FROM artifacts a WHERE v.id = $3 AND a.id = v.artifact_id
AND a.workspace_id = $4
AND artifact_visible(a.audience, a.owner_user_id, $5::uuid) RETURNING v.id",
            )
            .bind(raw_changes)
            .bind(review)
            .bind(vid)
            .bind(ws)
            .bind(viewer)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db)?;
            if set.is_none() {
                return Err(AppError::NotFound);
            }
            if !direct && !pending {
                let state = if rejected { REJECTED } else { PUBLISHED };
                decide_version(&mut tx, vid, state, Some(user)).await?;
            }
            if let Some(chat) = a.chat_session_id
                && !feedback.is_empty()
            {
                lock_chat_session(&mut tx, ws, chat).await?;
                append_chat_message(
                    &mut tx,
                    chat,
                    "system",
                    &format!("Knowledge review for {}:\n{}", a.title, feedback.join("\n")),
                )
                .await?;
            }
            if !direct && !pending && a.current_version_id.is_none() && out.id == v.id {
                let remaining = list_suggestions(&mut tx, ws, viewer, Some(a.id)).await?;
                if remaining.is_empty() {
                    delete_artifact(&mut tx, ws, a.id).await?;
                }
            }
            tx.commit().await.map_err(db)?;
            Ok(out)
        })
        .await
    }

    /// Writes an old version's body and properties as a new version.
    pub async fn restore_page(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        vid: Uuid,
    ) -> Result<SaveResult, AppError> {
        pageview::person(user, async {
            let viewer = Some(user);
            let mut tx = self.begin(ws).await?;
            let a = lock_artifact(&mut tx, ws, id, viewer)
                .await?
                .ok_or(AppError::NotFound)?;
            let v = get_artifact_version(&mut tx, ws, id, vid, viewer)
                .await?
                .ok_or(AppError::NotFound)?;
            let Some(body) = v.body_md.clone() else {
                return Err(AppError::invalid("version", "not a text page"));
            };
            let out = self
                .write(
                    &mut tx,
                    ws,
                    &Actor {
                        kind: "user".into(),
                        id: user,
                    },
                    Save {
                        page_id: Some(id),
                        path: a.path.clone().unwrap_or_default(),
                        body,
                        properties: Some(decode_properties(&v.properties)),
                        note: format!("Restored {}", v.label),
                        ..Save::default()
                    },
                    PUBLISHED,
                )
                .await?;
            tx.commit().await.map_err(db)?;
            Ok(out)
        })
        .await
    }
}
