use super::*;
use vesper_knowledge::linkpreview::{KIND_IMAGE, Preview, commons::Credit};
use vesper_proto::subject::Subject;

// Bound concurrent outbound work even when several conversations open together.
static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);

pub(super) async fn photo(
    State(state): State<AppState>,
    ext: Extensions,
    Path(message): Path<String>,
) -> Handled {
    let user = acting_user(&ext)?;
    let message = parse_uuid(&message, "messageId")?;
    let db = |e| ApiError::internal("subject photo", e);
    let question = sqlx::query_scalar::<_, String>(
        "SELECT m.body_md FROM chat_messages m
         JOIN chat_sessions s ON m.session_id=s.id
         JOIN runs r ON m.run_id=r.id AND r.workspace_id=s.workspace_id
         WHERE m.id=$1 AND s.workspace_id=$2 AND s.created_by=$3
           AND m.role='user' AND m.context_refs='[]'::jsonb
           AND NOT EXISTS (SELECT 1 FROM chat_attachments a WHERE a.message_id=m.id)
           AND s.space_id IS NULL AND NOT s.local_only AND NOT s.temporary
           AND NOT s.hidden AND s.repo_url IS NULL
           AND r.resolved_spec->'harness_options'->>'web_search'='true'",
    )
    .bind(message)
    .bind(user.workspace_id)
    .bind(user.id)
    .fetch_optional(&state.pool)
    .await
    .map_err(db)?;
    let empty = || Ok(json_response(StatusCode::OK, &json!({"photo": null})));
    let Some(subject) = question.as_deref().and_then(Subject::from_question) else {
        return empty();
    };
    let ws = user.workspace_id;
    // Internal namespace cannot collide with a user-supplied HTTP URL.
    let mut key = format!("commons:v1:{}", subject.title);
    if let Some(group) = &subject.affiliation {
        key.push(':');
        key.push_str(group);
    }
    let cached = sqlx::query_as::<_, vesper_db::models::LinkPreview>(
        "SELECT * FROM link_previews WHERE workspace_id=$1 AND url=$2
         AND (blob_key<>'' OR fetched_at > now() - interval '5 minutes')",
    )
    .bind(ws)
    .bind(&key)
    .fetch_optional(&state.pool)
    .await
    .map_err(db)?;
    let row = if let Some(row) = cached {
        row
    } else {
        let Ok(_permit) = SLOTS.acquire().await else {
            return empty();
        };
        let discovery = state.services.link_preview_fetcher.subject_photo(&subject);
        let result = tokio::time::timeout(std::time::Duration::from_secs(6), discovery).await;
        let Ok(result) = result else { return empty() };
        let mut p = Preview {
            kind: KIND_IMAGE,
            ..Default::default()
        };
        if let Some((credit, bytes)) = result {
            p.title = subject.title;
            p.site = "Wikimedia Commons".into();
            p.description = json!(credit).to_string();
            p.image = Some(bytes);
            p.image_type = "image/jpeg".into();
        }
        store_preview(&state, ws, &key, p).await?
    };
    if row.blob_key.is_empty() {
        return empty();
    }
    let Ok(credit) = serde_json::from_str::<Credit>(&row.description) else {
        return empty();
    };
    Ok(json_response(
        StatusCode::OK,
        &json!({"photo":{
            "title": row.title, "credit":credit, "image_url":format!("/api/v1/link-previews/{}/image",row.id)
        }}),
    ))
}
