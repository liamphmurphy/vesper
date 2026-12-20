//! Queue an isolated, tool-free model call atomically with the work it describes.
use crate::store::{runner as qr, runs as qruns};
use serde_json::{Value, json};
use uuid::Uuid;

#[allow(clippy::too_many_arguments)]
pub async fn enqueue(
    conn: &mut sqlx::PgConnection,
    workspace_id: Uuid,
    agent_id: Uuid,
    user_id: Option<Uuid>,
    harness: &str,
    model: &str,
    instructions: &str,
    prompt: &str,
    meta_val: Value,
    options: &[(&str, &str)],
) -> sqlx::Result<Uuid> {
    let mut harness_options = serde_json::Map::new();
    for (k, v) in options {
        harness_options.insert((*k).to_owned(), json!(v));
    }
    for (k, v) in [
        ("no_tools", "true"),
        ("readonly", "true"),
        ("sandbox", "read-only"),
    ] {
        harness_options.insert(k.to_owned(), json!(v));
    }
    let spec_json = json!({
        "harness": harness,
        "model": model,
        "instructions": instructions,
        "harness_options": harness_options,
        "control_plane_job": meta_val,
        "cp_settled": false
    });
    let run = qruns::create_run(
        &mut *conn,
        &qruns::CreateRunParams {
            workspace_id,
            agent_id,
            mode: "managed".into(),
            state: "queued".into(),
            resolved_spec: spec_json,
            definition_version_id: None,
            harness: harness.to_owned(),
            model: model.to_owned(),
            purpose: "workflow".into(),
        },
    )
    .await?
    .ok_or(sqlx::Error::RowNotFound)?;

    if let Some(uid) = user_id {
        qr::set_run_dispatcher(&mut *conn, run.id, Some(uid)).await?;
    }

    sqlx::query(
        "INSERT INTO run_turns (run_id, seq, trigger, input_message, status) \
         VALUES ($1, 1, 'start', $2, 'pending')",
    )
    .bind(run.id)
    .bind(prompt)
    .execute(conn)
    .await?;
    Ok(run.id)
}
