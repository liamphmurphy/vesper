//! An explicit New Chat can reserve an idle, hidden segment. Never enqueue
//! a turn here. Only the ordinary message path can do that.
use super::*;

impl Service {
    pub async fn reserve_chat(
        &self,
        ws: Uuid,
        user: Uuid,
        mut input: ChatInput,
    ) -> Result<Option<ChatSession>, AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        // Serialize the outstanding reservation cap across windows.
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(format!("prepare-{user}"))
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM chat_sessions WHERE created_by=$1 AND preparation_expires_at > now()")
            .bind(user).fetch_one(&mut *tx).await.map_err(db)?;
        if count >= 4
            || input.message.is_some()
            || input.task_id.is_some()
            || !input.title.is_empty()
        {
            return Ok(None);
        }
        input.hidden = true;
        let (mut chat, _) = self
            .start_chat_with_message(&mut tx, ws, user, input)
            .await?;
        let live_selection = vesper_harness::registry::for_name(&chat.harness)
            .is_ok_and(|a| a.capabilities().live_selection);
        if chat.repo_url.is_some()
            || (chat.auto_model && !live_selection)
            || is_coordinator_chat(&mut tx, &chat).await.map_err(db)?
        {
            return Ok(None);
        }
        if chat.auto_model {
            // Warm the model a quick question starts on. A bigger first ask
            // moves the warm session up in place (see auto_model).
            let model = auto_model(ws, &chat.harness, &chat.model, "low", true);
            if model != chat.model {
                chat = one(qc::set_chat_selection(
                    &mut *tx,
                    &SetChatSelectionParams {
                        id: chat.id,
                        harness: chat.harness.clone(),
                        model,
                        effort: chat.effort.clone(),
                        auto_model: true,
                    },
                )
                .await)?;
            }
        }
        let exec = desired_execution(&resolve_chat_execution(&mut tx, &chat).await?, true, false);
        if is_host_class(exec.isolation) {
            return Ok(None);
        }
        let effort = if chat.effort.is_empty() {
            auto_effort(ws, &chat.harness, &chat.model, "low")
        } else {
            chat.effort.clone()
        };
        let run = self
            .start_chat_segment(
                &mut tx,
                &mut chat,
                &mut String::new(),
                &effort,
                PURPOSE_CHAT,
                false,
                self.handoff_budget(),
                ChatTurnOptions::default(),
                &exec,
                chat_spec,
                chat_tools_for,
            )
            .await?;
        one(q::set_run_state(&mut *tx, run.id, "waiting", None, None).await)?;
        let chat = one(qc::set_chat_run_state(&mut *tx, chat.id, Some(run.id), "idle").await)?;
        sqlx::query("UPDATE chat_sessions SET preparation_expires_at=now()+interval '2 minutes' WHERE id=$1")
            .bind(chat.id).execute(&mut *tx).await.map_err(db)?;
        tx.commit().await.map_err(db)?;
        Ok(Some(chat))
    }

    /// Re-resolve defaults, permissions, space and selection before claiming
    /// the reservation. A mismatch simply leaves it for the sweeper.
    pub async fn claim_prepared_chat(
        &self,
        ws: Uuid,
        user: Uuid,
        id: Uuid,
        input: &ChatInput,
    ) -> Result<Option<ChatSession>, AppError> {
        if input.message.is_some()
            || input.hidden
            || input.task_id.is_some()
            || input.title.chars().count() > 200
            || !input.repo_url.is_empty()
            || input.repo_urls.is_some()
            || !input.commit_email.is_empty()
        {
            return Ok(None);
        }
        let mut tx = self.pool.begin().await.map_err(db)?;
        let Some(chat) = qc::lock_chat_session(&mut *tx, id, ws).await.map_err(db)? else {
            return Ok(None);
        };
        if chat.created_by != user
            || !chat.hidden
            || chat.last_message_at.is_some()
            || chat.state != "idle"
            || chat.archived
        {
            return Ok(None);
        }
        let mut check = input.clone();
        let space = chat_space(&mut tx, ws, user, &mut check).await?;
        let (agent, persona, selection) = self.resolve_new_chat(&mut tx, ws, user, &check).await?;
        if chat.space_id != space
            || chat.persona_id != persona.as_ref().map(|p| p.id)
            || chat.temporary != input.temporary
            || chat.connector_ids != check.connector_ids
            || !attached_repos(&mut tx, persona.as_ref(), &check, space)
                .await?
                .is_empty()
            || chat.agent_id != agent.id
            || chat.harness != selection.harness
            || chat.model != selection.model
            || chat.effort != selection.effort
            || chat.auto_model != selection.auto_model
        {
            return Ok(None);
        }
        let claimed = sqlx::query("UPDATE chat_sessions SET preparation_expires_at=NULL WHERE id=$1 AND preparation_expires_at > now()")
            .bind(id).execute(&mut *tx).await.map_err(db)?;
        if claimed.rows_affected() != 1 {
            return Ok(None);
        }
        one(qc::unhide_chat_session(&mut *tx, id).await)?;
        let chat = one(qc::set_chat_title(&mut *tx, id, input.title.trim()).await)?;
        tx.commit().await.map_err(db)?;
        Ok(Some(chat))
    }

    pub async fn sweep_prepared_chats(&self) -> Result<(), AppError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let rows: Vec<ChatSession> = sqlx::query_as("SELECT * FROM chat_sessions WHERE preparation_expires_at <= now() AND hidden AND last_message_at IS NULL AND state='idle' AND NOT EXISTS (SELECT 1 FROM chat_messages WHERE session_id=chat_sessions.id) ORDER BY preparation_expires_at LIMIT 50 FOR UPDATE SKIP LOCKED")
            .fetch_all(&mut *tx).await.map_err(db)?;
        for chat in rows {
            self.delete_locked_chat(&mut tx, &chat).await?;
        }
        tx.commit().await.map_err(db)
    }
}
