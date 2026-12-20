use super::*;
use vesper_knowledge::linkpreview::commons::Credit;
use vesper_proto::subject::Subject;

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
    let row = state
        .services
        .photos
        .subject_portrait(user.workspace_id, &subject)
        .await
        .map_err(|e| ApiError::internal("subject photo", e))?;
    let Some(row) = row else {
        return empty();
    };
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
