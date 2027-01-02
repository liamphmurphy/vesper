//! Tests of the rest of `chat_personas.rs`; the persona mention and relay
//! limit tests are in `chat_tests.rs`.

use vesper_db::testdb;

use super::*;
use crate::personas::service as personas;
use crate::runs::chat::{ChatInput, ChatMessageInput};

const CHARACTER_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64" fill="none">
  <title>Meow</title>
  <g data-part="body" data-motion-idle="breathe" data-pivot="32 34" data-speed="normal">
    <circle cx="32" cy="34" r="16" fill="currentColor"/>
  </g>
</svg>"##;

struct Env {
    svc: Service,
    ws: Uuid,
    user: Uuid,
    _db: testdb::TestDb,
}

async fn env() -> Option<Env> {
    let db = match testdb::new().await {
        Ok(db) => db,
        Err(e) if e.is_skip() => return None,
        Err(e) => panic!("{e}"),
    };
    let pool = db.pool.clone();
    vesper_db::seed::run(&pool, &vesper_db::seed::Options::default(), |p| {
        Ok::<_, std::convert::Infallible>(p.to_string())
    })
    .await
    .unwrap();
    let me = vesper_db::identity::get_local_user(&pool)
        .await
        .unwrap()
        .unwrap();
    Some(Env {
        svc: Service::new(pool),
        ws: me.workspace_id,
        user: me.id,
        _db: db,
    })
}

impl Env {
    async fn persona(&self, name: &str, is_default: bool, can_propose: bool) -> Persona {
        personas::Service {
            pool: self.svc.pool.clone(),
        }
        .create(
            Owner {
                workspace_id: self.ws,
                user_id: self.user,
            },
            &NewInput {
                name: name.to_owned(),
                is_default,
                personas: Some(can_propose),
                ..NewInput::default()
            },
        )
        .await
        .unwrap()
    }

    async fn start(&self, persona: Uuid, body: &str) -> ChatSession {
        self.svc
            .start_chat(
                self.ws,
                self.user,
                ChatInput {
                    persona_id: Some(persona),
                    message: Some(ChatMessageInput {
                        body: body.to_owned(),
                        ..ChatMessageInput::default()
                    }),
                    ..ChatInput::default()
                },
            )
            .await
            .unwrap()
    }

    /// Stands in for the runner starting the chat's run.
    async fn run_started(&self, chat: &ChatSession) -> Uuid {
        let run = chat.current_run_id.unwrap();
        q::set_run_state(&self.svc.pool, run, "running", None, None)
            .await
            .unwrap()
            .unwrap();
        run
    }

    async fn chat(&self, id: Uuid) -> ChatSession {
        qc::get_chat_session(&self.svc.pool, id, self.ws)
            .await
            .unwrap()
            .unwrap()
    }

    /// Stands in for the runner finishing the chat's turn.
    async fn end_turn(&self, id: Uuid) -> Uuid {
        let run = self.chat(id).await.current_run_id.unwrap();
        q::set_run_state(&self.svc.pool, run, "waiting", None, None)
            .await
            .unwrap()
            .unwrap();
        qc::set_chat_run_state(&self.svc.pool, id, Some(run), "idle")
            .await
            .unwrap()
            .unwrap();
        run
    }

    async fn relay(&self, id: Uuid, reply: &str, ok: bool) {
        let mut tx = self.svc.pool.begin().await.unwrap();
        self.svc.relay_chat(&mut tx, id, reply, ok).await.unwrap();
        tx.commit().await.unwrap();
    }

    async fn system_messages(&self, id: Uuid) -> Vec<String> {
        qc::list_chat_messages(&self.svc.pool, id, 0, 200)
            .await
            .unwrap()
            .into_iter()
            .filter(|m| m.role == "system")
            .map(|m| m.body_md)
            .collect()
    }
}

#[tokio::test]
async fn relay_chat_hands_the_conversation_on() {
    let Some(e) = env().await else { return };
    let ada = e.persona("Ada", true, false).await;
    let bea = e.persona("Bea", false, false).await;
    let chat = e.start(ada.id, "hello").await;
    e.end_turn(chat.id).await;

    // A reply mentioning Bea brings her in: she joins and gets her own turn.
    e.relay(chat.id, "Over to @Bea.", true).await;
    let c = e.chat(chat.id).await;
    assert_eq!(c.speaker_persona_id, Some(bea.id));
    assert_eq!(c.relay_turns, 1);
    assert!(c.queued_persona_ids.is_empty());
    assert_eq!(c.state, "running", "Bea's turn starts");
    let ids = qc::chat_participants(&e.svc.pool, &[chat.id])
        .await
        .unwrap();
    assert_eq!(
        ids.iter().map(|r| r.persona_id).collect::<Vec<_>>(),
        [bea.id]
    );

    // A failed turn drops the queue and starts nothing.
    e.end_turn(chat.id).await;
    let mut tx = e.svc.pool.begin().await.unwrap();
    qc::set_chat_speaker(
        &mut *tx,
        &SetChatSpeakerParams {
            id: chat.id,
            speaker_persona_id: Some(bea.id),
            queued_persona_ids: vec![ada.id],
            relay_turns: 1,
            relay_limit: 0,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    e.relay(chat.id, "@Ada?", false).await;
    let c = e.chat(chat.id).await;
    assert!(c.queued_persona_ids.is_empty());
    assert_eq!(c.state, "idle");

    // At the relay limit the hand-off pauses with a note instead.
    let mut tx = e.svc.pool.begin().await.unwrap();
    qc::set_chat_speaker(
        &mut *tx,
        &SetChatSpeakerParams {
            id: chat.id,
            speaker_persona_id: Some(bea.id),
            queued_persona_ids: Vec::new(),
            relay_turns: MAX_RELAY_TURNS,
            relay_limit: 0,
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    e.relay(chat.id, "Back to @Ada.", true).await;
    let c = e.chat(chat.id).await;
    assert_eq!(c.state, "idle");
    assert_eq!(c.speaker_persona_id, Some(bea.id));
    let notes = e.system_messages(chat.id).await;
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0].starts_with("Paused the hand-off to Ada after 4 replies in a row."),
        "{notes:?}"
    );
}

#[tokio::test]
async fn participants_and_default_speaker() {
    let Some(e) = env().await else { return };
    let ada = e.persona("Ada", true, false).await;
    let bea = e.persona("Bea", false, false).await;
    let chat = e.start(ada.id, "hello").await;

    let c = e
        .svc
        .add_chat_participant(e.ws, e.user, chat.id, bea.id)
        .await
        .unwrap();
    assert_eq!(c.revision, chat.revision + 1);
    let c = e
        .svc
        .set_chat_default_speaker(e.ws, e.user, chat.id, Some(bea.id))
        .await
        .unwrap();
    assert_eq!(c.speaker_persona_id, Some(bea.id));

    // Removing the speaker falls back to the host; the host can't go.
    let c = e
        .svc
        .remove_chat_participant(e.ws, e.user, chat.id, bea.id)
        .await
        .unwrap();
    assert_eq!(c.speaker_persona_id, Some(ada.id));
    let r = e
        .svc
        .remove_chat_participant(e.ws, e.user, chat.id, ada.id)
        .await;
    assert!(matches!(r, Err(AppError::Conflict { .. })), "{r:?}");
    let r = e
        .svc
        .add_chat_participant(e.ws, e.user, chat.id, Uuid::new_v4())
        .await;
    assert!(matches!(r, Err(AppError::NotFound)), "{r:?}");
    let c = e
        .svc
        .set_chat_default_speaker(e.ws, e.user, chat.id, None)
        .await
        .unwrap();
    assert_eq!(c.speaker_persona_id, Some(ada.id));
}

#[tokio::test]
async fn group_note_names_who_is_in() {
    let Some(e) = env().await else { return };
    let ada = e.persona("Ada", true, true).await;
    e.persona("Bea", false, false).await;
    let chat = e.start(ada.id, "hello").await;
    let mut conn = e.svc.pool.acquire().await.unwrap();
    let note = group_note(&mut conn, &chat).await.unwrap();
    for want in [
        "- You are answering this turn as Ada.\n",
        "Bea.\n",
        "propose_persona",
        "character_svg",
    ] {
        assert!(note.contains(want), "{want:?} missing from {note}");
    }
    assert!(!note.contains("avatar_prompt"), "{note}");
}

#[tokio::test]
async fn persona_proposals() {
    let Some(e) = env().await else { return };
    let ada = e.persona("Ada", true, true).await;
    let chat = e.start(ada.id, "make me a coach").await;
    let run = e.run_started(&chat).await;
    let input = |name: &str| PersonaProposalInput {
        name: name.to_owned(),
        reason: "  they asked  ".to_owned(),
        ..PersonaProposalInput::default()
    };

    let r = e.svc.propose_persona(e.ws, run, input("Ada")).await;
    assert!(
        matches!(r, Err(AppError::Invalid { .. })),
        "name taken: {r:?}"
    );
    let r = e
        .svc
        .propose_persona(
            e.ws,
            run,
            PersonaProposalInput {
                avatar_prompt: "a face".to_owned(),
                character_svg: CHARACTER_SVG.to_owned(),
                ..input("Coach")
            },
        )
        .await;
    assert!(matches!(r, Err(AppError::Invalid { .. })), "both: {r:?}");
    let prop = e
        .svc
        .propose_persona(e.ws, run, input("Coach"))
        .await
        .unwrap();
    assert_eq!(
        (prop.state.as_str(), prop.reason.as_str()),
        ("pending", "they asked")
    );
    assert_eq!(prop.proposed_by, Some(ada.id));
    let listed = e
        .svc
        .list_persona_proposals(e.ws, e.user, chat.id)
        .await
        .unwrap();
    assert_eq!(listed.len(), 1);
    let r = e
        .svc
        .list_persona_proposals(e.ws, Uuid::new_v4(), chat.id)
        .await;
    assert!(matches!(r, Err(AppError::NotFound)), "{r:?}");

    // At most three wait at once.
    for name in ["Two", "Three"] {
        e.svc.propose_persona(e.ws, run, input(name)).await.unwrap();
    }
    let r = e.svc.propose_persona(e.ws, run, input("Four")).await;
    assert!(matches!(r, Err(AppError::Conflict { .. })), "{r:?}");

    // Declining records a note; deciding twice conflicts.
    let d = e
        .svc
        .decide_persona_proposal(e.ws, e.user, chat.id, prop.id, false)
        .await
        .unwrap();
    assert_eq!(d.proposal.state, "declined");
    let r = e
        .svc
        .decide_persona_proposal(e.ws, e.user, chat.id, prop.id, true)
        .await;
    assert!(matches!(r, Err(AppError::Conflict { .. })), "{r:?}");
    assert_eq!(
        e.system_messages(chat.id).await,
        ["You declined Ada's proposed persona Coach."]
    );

    // Approving creates the persona, adds it to the chat and, as the chat is
    // idle, has it introduce itself.
    e.end_turn(chat.id).await;
    let other = listed_pending(&e, chat.id).await;
    let d = e
        .svc
        .decide_persona_proposal(e.ws, e.user, chat.id, other, true)
        .await
        .unwrap();
    assert_eq!(d.proposal.state, "approved");
    assert!(d.avatar.is_none());
    let created = d.proposal.persona_id.unwrap();
    let c = e.chat(chat.id).await;
    assert_eq!(c.speaker_persona_id, Some(created));
    assert_eq!(c.state, "running", "the new persona introduces itself");
    let ids = qc::chat_participants(&e.svc.pool, &[chat.id])
        .await
        .unwrap();
    assert_eq!(ids.len(), 1);
    assert_eq!(ids[0].persona_id, created);
}

async fn listed_pending(e: &Env, chat: Uuid) -> Uuid {
    e.svc
        .list_persona_proposals(e.ws, e.user, chat)
        .await
        .unwrap()
        .into_iter()
        .find(|p| p.state == "pending")
        .unwrap()
        .id
}

#[tokio::test]
async fn persona_character_proposals() {
    let Some(e) = env().await else { return };
    let ada = e.persona("Ada", true, false).await;
    let chat = e.start(ada.id, "give yourself a face").await;
    let run = e.run_started(&chat).await;
    let input = |persona: &str| PersonaCharacterProposalInput {
        persona_name: persona.to_owned(),
        svg: CHARACTER_SVG.to_owned(),
        summary: "a cat".to_owned(),
    };

    let r = e
        .svc
        .propose_persona_character(e.ws, run, input("Nobody"))
        .await;
    assert!(matches!(r, Err(AppError::Invalid { .. })), "{r:?}");
    // No name: the speaker. A second proposal supersedes the first.
    let (first, target) = e
        .svc
        .propose_persona_character(e.ws, run, input(""))
        .await
        .unwrap();
    assert_eq!(target.id, ada.id);
    let (second, _) = e
        .svc
        .propose_persona_character(e.ws, run, input(" ada "))
        .await
        .unwrap();
    let all = e
        .svc
        .list_persona_character_proposals(e.ws, e.user, chat.id)
        .await
        .unwrap();
    let states: Vec<_> = all.iter().map(|p| (p.id, p.state.as_str())).collect();
    assert!(
        states.contains(&(first.id, "superseded")) && states.contains(&(second.id, "pending")),
        "{states:?}"
    );

    let d = e
        .svc
        .decide_persona_character_proposal(e.ws, e.user, chat.id, second.id, true)
        .await
        .unwrap();
    assert_eq!(d.proposal.state, "approved");
    assert!(d.target.character_svg.is_some());
    assert!(d.old_avatar_key.is_none());
    assert_eq!(
        e.system_messages(chat.id).await,
        ["You updated Ada's animated character."]
    );
    let r = e
        .svc
        .decide_persona_character_proposal(e.ws, e.user, chat.id, second.id, false)
        .await;
    assert!(matches!(r, Err(AppError::Conflict { .. })), "{r:?}");
}

#[tokio::test]
async fn get_or_create_persona_stream_creates_and_reuses_stream() {
    let Some(e) = env().await else {
        return;
    };
    let judy = e.persona("Judy", false, false).await;
    assert_ne!(judy.id, e.ws);
    assert_ne!(judy.id, e.user);
    assert!(!judy.stream_enabled);

    // Non-default personas stay opted out until explicitly enabled.
    let disabled = e
        .svc
        .get_or_create_persona_stream(e.ws, e.user, judy.id)
        .await;
    assert!(
        matches!(disabled, Err(AppError::Invalid { ref field, .. }) if field == "stream_enabled"),
        "{disabled:?}"
    );

    // Opting in allows creating, reusing, and listing the persona stream.
    let persona_svc = personas::Service {
        pool: e.svc.pool.clone(),
    };
    let owner = personas::Owner {
        workspace_id: e.ws,
        user_id: e.user,
    };
    let opted_in = persona_svc
        .update(
            owner,
            judy.id,
            &personas::Patch {
                revision: judy.revision,
                stream_enabled: Some(true),
                ..personas::Patch::default()
            },
        )
        .await
        .expect("opt persona into stream");
    assert!(opted_in.stream_enabled);

    let first = e
        .svc
        .get_or_create_persona_stream(e.ws, e.user, judy.id)
        .await
        .expect("creates stream for opted-in persona");
    assert!(first.is_stream);
    assert_eq!(first.persona_id, Some(judy.id));
    assert_eq!(first.title, "Judy");

    let second = e
        .svc
        .get_or_create_persona_stream(e.ws, e.user, judy.id)
        .await
        .expect("reuses existing stream for persona");
    assert_eq!(second.id, first.id);

    let streams = e
        .svc
        .list_persona_streams(e.ws, e.user)
        .await
        .expect("lists active persona streams");
    assert!(streams.iter().any(|s| s.id == first.id));

    // Default persona has streams enabled automatically.
    let iris = e.persona("Iris", true, false).await;
    assert!(iris.stream_enabled);
    let iris_stream = e
        .svc
        .get_or_create_persona_stream(e.ws, e.user, iris.id)
        .await
        .expect("default persona has stream enabled by default");
    assert_eq!(iris_stream.persona_id, Some(iris.id));

    // Disabling hides the stream from list_persona_streams without deleting it.
    persona_svc
        .update(
            owner,
            judy.id,
            &personas::Patch {
                revision: opted_in.revision,
                stream_enabled: Some(false),
                ..personas::Patch::default()
            },
        )
        .await
        .expect("disable persona stream");
    let remaining = e
        .svc
        .list_persona_streams(e.ws, e.user)
        .await
        .expect("lists remaining persona streams");
    assert!(!remaining.iter().any(|s| s.id == first.id));
    assert!(remaining.iter().any(|s| s.id == iris_stream.id));

    let missing = e
        .svc
        .get_or_create_persona_stream(e.ws, e.user, Uuid::now_v7())
        .await;
    assert!(matches!(missing, Err(AppError::NotFound)), "{missing:?}");
}
