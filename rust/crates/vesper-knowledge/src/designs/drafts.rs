//! Port of `server/internal/designs/drafts.go`: a persona's turn as one draft.
//!
//! The person sees what a persona made, not how: every `design_patch` in one
//! chat turn goes into that turn's draft (status draft), which only the
//! persona sees, through its own `design_read`, `design_outline` and
//! `design_render`. When the turn ends, [`Service::publish_settled`] turns the
//! draft into its net changes against the design as it is then: one suggestion
//! to review, or a version when the person lets the persona edit directly, or
//! when the design holds nothing of the person's yet (untouched since it was
//! made, from blank or a starter: a first draft).

use std::collections::HashMap;

use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;
use vesper_core::error::AppError;
use vesper_db::models::DesignProposal;

use super::queries::{self, NewProposal};
use super::service::{
    MAX_SUMMARY, Patch, Proposed, STATUS_APPLIED, STATUS_DRAFT, STATUS_PENDING, Service, db,
    ops_of, ops_value,
};
use crate::canvas::{self, Actor};
use crate::design;

/// The design as the persona sees it during `turn`: the current version with
/// the turn's draft applied. Draft ops that no longer apply (the person
/// removed their target meanwhile) are skipped, as review would.
pub async fn working(
    conn: &mut PgConnection,
    canvas_id: Uuid,
    turn: Option<Uuid>,
    cur: &str,
) -> Result<String, AppError> {
    if turn.is_none() {
        return Ok(cur.to_owned());
    }
    let Some(d) = queries::get_design_draft(conn, canvas_id, turn)
        .await
        .map_err(db)?
    else {
        return Ok(cur.to_owned());
    };
    let ops = ops_of(&d.ops)?;
    Ok(design::apply_each(cur, &ops)?.0)
}

/// Adds a patch's summary to a draft's, once, within the limit.
fn join_summary(have: &str, add: &str) -> String {
    if have.is_empty() {
        return add.to_owned();
    }
    if have == add || format!("; {have}; ").contains(&format!("; {add}; ")) {
        return have.to_owned();
    }
    let out = format!("{have}; {add}");
    if out.chars().count() > MAX_SUMMARY {
        return have.to_owned();
    }
    out
}

impl Service {
    /// Adds a patch to its turn's draft. The ops must apply on the working copy
    /// (the version plus the draft so far), all or none.
    pub(super) async fn draft(
        &self,
        p: &Patch,
        summary: &str,
        _raw: Value,
    ) -> Result<Proposed, AppError> {
        // A draft left by an earlier turn that ended without publishing comes first.
        self.publish_settled(Some(p.canvas_id), None).await?;
        let mut l = self.canvases().lock(p.chat_id, p.canvas_id).await?;
        let (c, cur) = (l.canvas.clone(), l.current.clone());
        if c.kind != canvas::KIND_DESIGN {
            return Err(AppError::invalid("canvas_id", "isn't a design"));
        }
        let set = queries::get_design_settings(l.conn(), c.id)
            .await
            .map_err(db)?;
        if set.persona_paused {
            return Err(AppError::conflict(
                "the person paused persona edits on this design; wait until they resume",
            ));
        }
        if p.base != cur.seq {
            return Err(AppError::conflict(format!(
                "this design is at version {}, not {}; read it again and redo your patch",
                cur.seq, p.base
            )));
        }
        let existing = queries::get_design_draft(l.conn(), c.id, p.turn_id)
            .await
            .map_err(db)?;
        let mut have = match &existing {
            Some(e) => ops_of(&e.ops)?,
            None => Vec::new(),
        };
        let (working, _) = design::apply_each(&cur.body, &have)?;
        let body = design::apply(&working, &p.ops)?;
        if body == working {
            return Err(AppError::invalid("ops", "these ops change nothing"));
        }
        have.extend(p.ops.iter().cloned());
        let all = ops_value(&have);
        let proposal = match existing {
            Some(e) => queries::update_design_draft(
                l.conn(),
                e.id,
                &all,
                &join_summary(&e.summary, summary),
            )
            .await
            .map_err(db)?,
            None => queries::create_design_proposal(
                l.conn(),
                &NewProposal {
                    canvas_id: c.id,
                    chat_id: Some(p.chat_id),
                    run_id: p.run_id,
                    turn_id: p.turn_id,
                    agent_id: p.agent_id,
                    base_seq: cur.seq,
                    summary: summary.to_owned(),
                    ops: all,
                    status: STATUS_DRAFT.to_owned(),
                    result_seq: None,
                },
            )
            .await
            .map_err(db)?,
        };
        l.commit().await?;
        Ok(Proposed {
            proposal: Some(proposal),
            ..Proposed::default()
        })
    }

    /// Publishes the drafts whose turn has ended, on one design or from one
    /// turn (`None` for any). The runner calls it as a turn ends; reading a
    /// design calls it too, so a turn that ended any other way (failed,
    /// stopped, the runner died) still hands over its work.
    pub async fn publish_settled(
        &self,
        canvas_id: Option<Uuid>,
        turn_id: Option<Uuid>,
    ) -> Result<(), AppError> {
        let mut conn = self.pool.acquire().await.map_err(db)?;
        let drafts = queries::settled_design_drafts(&mut conn, canvas_id, turn_id)
            .await
            .map_err(db)?;
        drop(conn);
        for d in drafts {
            self.publish(d).await?;
        }
        Ok(())
    }

    async fn publish(&self, d: DesignProposal) -> Result<(), AppError> {
        let chat = d.chat_id.unwrap_or_else(Uuid::nil);
        let mut l = match self.canvases().lock(chat, d.canvas_id).await {
            Ok(l) => l,
            // The design or its chat is gone; so is anything to publish onto.
            Err(AppError::NotFound) => return Ok(()),
            Err(e) => return Err(e),
        };
        let (c, cur) = (l.canvas.clone(), l.current.clone());
        let Some(d) = queries::lock_design_draft(l.conn(), d.id)
            .await
            .map_err(db)?
        else {
            return Ok(()); // another reader published it first
        };
        let ops = ops_of(&d.ops)?;
        let (final_body, applied) = design::apply_each(&cur.body, &ops)?;
        if final_body == cur.body {
            queries::delete_design_draft(l.conn(), d.id)
                .await
                .map_err(db)?;
            l.commit().await?;
            return Ok(());
        }
        let by = why_of(&ops, &d.summary);
        let net = match design::diff(&cur.body, &final_body, Some(|id: &str| by(id))) {
            Ok(net) => net,
            Err(e) => {
                // No exact net form (a page reorder, say): the steps that still apply.
                tracing::info!(canvas = %c.id, draft = %d.id, err = %e, "design draft kept as its steps");
                ops.iter()
                    .zip(&applied)
                    .filter(|(_, ok)| **ok)
                    .map(|(op, _)| op.clone())
                    .collect()
            }
        };
        let raw = ops_value(&net);
        let set = queries::get_design_settings(l.conn(), c.id)
            .await
            .map_err(db)?;
        let only = queries::design_has_only_persona_work(l.conn(), c.id)
            .await
            .map_err(db)?;
        let mut status = STATUS_PENDING;
        let mut result_seq = None;
        if !set.persona_paused && (set.direct_edit || only) {
            let v = canvas::write_version(
                l.conn(),
                &c,
                &cur,
                &final_body,
                &d.summary,
                &Actor {
                    kind: "agent".to_owned(),
                    id: d.agent_id,
                },
            )
            .await?;
            status = STATUS_APPLIED;
            result_seq = Some(v.seq);
        }
        queries::publish_design_draft(l.conn(), d.id, status, &raw, cur.seq, result_seq)
            .await
            .map_err(db)?;
        l.commit().await
    }
}

/// Names each net op's reason after the last draft op about the same page,
/// layer or link, or the draft's summary.
pub fn why_of(ops: &[design::Op], summary: &str) -> impl Fn(&str) -> String {
    let mut by: HashMap<String, String> = HashMap::new();
    for op in ops {
        let why = op.get("why").and_then(Value::as_str).unwrap_or("");
        if why.is_empty() {
            continue;
        }
        for id in design::creates(op) {
            by.insert(id, why.to_owned());
        }
        for k in ["id", "node", "from"] {
            if let Some(id) = op.get(k).and_then(Value::as_str) {
                by.insert(id.to_owned(), why.to_owned());
            }
        }
    }
    let summary = summary.to_owned();
    move |id: &str| by.get(id).cloned().unwrap_or_else(|| summary.clone())
}
