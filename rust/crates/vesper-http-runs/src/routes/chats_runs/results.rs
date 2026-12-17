use super::*;

#[derive(Deserialize)]
pub(super) struct Pin {
    message_id: Uuid,
    result_key: String,
    pinned: bool,
    title: String,
    kind: String,
    #[serde(default)]
    samples: Vec<f64>,
}

// Recheck membership on reads too. Moving or deleting a chat must never
// expose its results in its former space.
async fn pins(pool: &PgPool, user: &User, space: Uuid) -> Handled {
    let rows = sqlx::query_scalar::<_,Value>(
        "SELECT jsonb_build_object('message_id',m.id,'chat_id',c.id,'result_key',p.result_key,
            'title',p.title,'kind',p.kind,'samples',p.samples,'archived',c.archived)
         FROM space_result_pins p JOIN chat_messages m ON m.id=p.message_id
         JOIN chat_sessions c ON c.id=m.session_id AND c.space_id=p.space_id
         JOIN chat_spaces s ON s.id=c.space_id AND s.user_id=c.created_by AND s.workspace_id=c.workspace_id
         WHERE s.id=$1 AND s.workspace_id=$2 AND s.user_id=$3 AND NOT c.temporary AND NOT c.hidden
         ORDER BY p.pinned_at DESC, m.id, p.result_key")
        .bind(space).bind(user.workspace_id).bind(user.id).fetch_all(pool).await
        .map_err(|e|db_err("read space pins",e))?;
    Ok(json_response(
        StatusCode::OK,
        &serde_json::json!({"result-pins":rows}),
    ))
}

pub(super) async fn list(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
) -> Handled {
    pins(&state.pool, acting_user(&ext)?, parse_uuid(&id, "id")?).await
}

pub(super) async fn set(
    State(state): State<AppState>,
    ext: Extensions,
    Path(id): Path<String>,
    body: Bytes,
) -> Handled {
    let user = acting_user(&ext)?;
    let space = parse_uuid(&id, "id")?;
    let p: Pin = parse_json(&body)?;
    if p.result_key.len() != 64
        || !p.result_key.bytes().all(|b| b.is_ascii_hexdigit())
        || p.title.trim().is_empty()
        || p.title.chars().count() > 120
        || p.kind.is_empty()
        || p.kind.len() > 64
        || p.samples.len() > 32
    {
        return Err(invalid("result_key", "Invalid result reference or preview"));
    }
    let mut tx = state
        .pool
        .begin()
        .await
        .map_err(|e| db_err("begin space pin", e))?;
    sqlx::query("SELECT m.id FROM chat_messages m JOIN chat_sessions c ON c.id=m.session_id
       JOIN chat_spaces s ON s.id=c.space_id AND s.user_id=c.created_by AND s.workspace_id=c.workspace_id
       WHERE m.id=$1 AND m.role='assistant' AND s.id=$2 AND s.user_id=$3 AND s.workspace_id=$4
         AND NOT c.temporary AND NOT c.hidden FOR UPDATE OF c")
       .bind(p.message_id).bind(space).bind(user.id).bind(user.workspace_id)
       .fetch_optional(&mut *tx).await.map_err(|e|db_err("check space pin",e))?.ok_or_else(not_found)?;
    if p.pinned {
        sqlx::query(
            "INSERT INTO space_result_pins(space_id,message_id,result_key,title,kind,samples)
            VALUES ($1,$2,$3,$4,$5,$6) ON CONFLICT DO NOTHING",
        )
        .bind(space)
        .bind(p.message_id)
        .bind(p.result_key)
        .bind(p.title)
        .bind(p.kind)
        .bind(serde_json::json!(p.samples))
        .execute(&mut *tx)
        .await
        .map_err(|e| db_err("pin result", e))?;
    } else {
        sqlx::query(
            "DELETE FROM space_result_pins WHERE space_id=$1 AND message_id=$2 AND result_key=$3",
        )
        .bind(space)
        .bind(p.message_id)
        .bind(p.result_key)
        .execute(&mut *tx)
        .await
        .map_err(|e| db_err("unpin result", e))?;
    }
    tx.commit().await.map_err(|e| db_err("save space pin", e))?;
    pins(&state.pool, user, space).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::{Body, to_bytes},
        http::Request,
    };
    use tower::ServiceExt;

    #[tokio::test]
    async fn pins_are_per_output_and_follow_space_membership() {
        let db = match vesper_db::testdb::new().await {
            Ok(db) => db,
            Err(e) if e.is_skip() => return,
            Err(e) => panic!("{e}"),
        };
        vesper_db::seed::run(
            &db.pool,
            &Default::default(),
            vesper_core::auth::hash_password,
        )
        .await
        .unwrap();
        let user = vesper_db::identity::get_local_user(&db.pool)
            .await
            .unwrap()
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::new(
            db.pool.clone(),
            vesper_realtime::hub::Hub::new(),
            std::sync::Arc::new(vesper_core::blob::Store::with_dir(
                dir.path(),
                vec!["artifacts".into()],
            )),
            "test",
        );
        let chat = state
            .runs
            .start_chat(
                user.workspace_id,
                user.id,
                vesper_runner::runs::chat::ChatInput {
                    title: "Pins".into(),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let space = sqlx::query_scalar::<_, Uuid>(
            "INSERT INTO chat_spaces(workspace_id,user_id,name) VALUES ($1,$2,'Beta') RETURNING id",
        )
        .bind(user.workspace_id)
        .bind(user.id)
        .fetch_one(&db.pool)
        .await
        .unwrap();
        sqlx::query("UPDATE chat_sessions SET space_id=$2 WHERE id=$1")
            .bind(chat.id)
            .bind(space)
            .execute(&db.pool)
            .await
            .unwrap();
        let msg=sqlx::query_scalar::<_,Uuid>("INSERT INTO chat_messages(session_id,seq,role,body_md) VALUES ($1,100,'assistant','Output') RETURNING id").bind(chat.id).fetch_one(&db.pool).await.unwrap();
        let app = super::super::router()
            .with_state(state)
            .layer(axum::Extension(user));
        let request = |method: &str, key: &str, pinned: bool| {
            let body = serde_json::json!({"message_id":msg,"result_key":key.repeat(64),"pinned":pinned,"title":"Title","kind":"chart"});
            let req = Request::builder()
                .method(method)
                .uri(format!("/api/v1/chat-spaces/{space}/result-pins"))
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap();
            let app = app.clone();
            async move {
                let res = app.oneshot(req).await.unwrap();
                let status = res.status();
                let bytes = to_bytes(res.into_body(), 65536).await.unwrap();
                let data: Value = serde_json::from_slice(&bytes).unwrap();
                (status, data)
            }
        };
        for (k, pinned, n) in [
            ("a", true, 1),
            ("b", true, 2),
            ("b", true, 2),
            ("a", false, 1),
        ] {
            let (status, data) = request("PUT", k, pinned).await;
            assert_eq!(status, StatusCode::OK, "{data}");
            assert_eq!(data["result-pins"].as_array().unwrap().len(), n);
        }
        assert_eq!(
            request("GET", "", false).await.1["result-pins"][0]["result_key"],
            "b".repeat(64)
        );
        sqlx::query("UPDATE chat_sessions SET space_id=NULL WHERE id=$1")
            .bind(chat.id)
            .execute(&db.pool)
            .await
            .unwrap();
        assert_eq!(
            request("GET", "", false).await.1["result-pins"],
            serde_json::json!([])
        );
        assert_eq!(request("PUT", "c", true).await.0, StatusCode::NOT_FOUND);
    }
}
