//! `space-move`: a persona's proposal to move this chat into a Space. Nothing
//! happens until the person accepts it.

use super::*;
use controls::{card_footer, card_heading, card_pill, card_row};
use serde_json::json;
use vesper_client_markdown::{MdBlock, parse_markdown};
use vesper_transport::Method;

const FALLBACK_REASON: &str = "Spaces keep project work, repositories and longer tasks together.";
/// What `live::network::classify` reports for HTTP 409. Moving a chat answers
/// 409 while a reply is still running.
const CONFLICT: &str = "This changed on the server. Refresh and try again.";
const WAIT: &str = "Wait for the reply to finish, then try again.";
const CHANGED: &str = "The space proposal changed or is no longer available.";

#[derive(Clone)]
struct Target {
    reply: Reply,
    chat: String,
    message: String,
    card: cards::RbSpaceMoveCard,
    epoch: u64,
}

impl Target {
    fn is_current(&self, ws: &Workspace) -> bool {
        ws.account.epoch == self.epoch
            && ws.client.is_some()
            && self
                .reply
                .current(ws)
                .is_some_and(|doc| doc.existing.as_deref() == Some(self.chat.as_str()))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Idle,
    Creating,
    Moving,
    Moved,
    Dismissed,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ViewState {
    phase: Phase,
    /// The space this card created. A retry after a failed move only moves.
    created: Option<String>,
    error: Option<&'static str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    Suggested,
    Moving,
    Moved,
    AlreadyHere,
    NotFound,
    Dismissed,
}

impl Status {
    fn pill(self) -> (&'static str, u32) {
        match self {
            Self::Suggested => ("Suggested", hig::BLUE),
            Self::Moving => ("Moving…", hig::BLUE),
            Self::Moved => ("Moved", hig::GREEN),
            Self::AlreadyHere => ("Already here", MUTED),
            Self::NotFound => ("Space not found", MUTED),
            Self::Dismissed => ("Dismissed", MUTED),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Step<'a> {
    Create(&'a str),
    Move(&'a str),
}

/// The next request for this proposal: an existing or already-created space
/// is only moved into; a new one is created first.
fn next_step<'a>(card: &'a cards::RbSpaceMoveCard, view: &'a ViewState) -> Option<Step<'a>> {
    if let Some(id) = card.space_id.as_deref().or(view.created.as_deref()) {
        return Some(Step::Move(id));
    }
    card.new_space_name.as_deref().map(Step::Create)
}

fn status(
    card: &cards::RbSpaceMoveCard,
    view: &ViewState,
    current_space: Option<&str>,
    space_known: bool,
) -> Status {
    let destination = card.space_id.as_deref().or(view.created.as_deref());
    match view.phase {
        Phase::Creating | Phase::Moving => Status::Moving,
        Phase::Moved => Status::Moved,
        _ if destination.is_some() && destination == current_space => Status::AlreadyHere,
        Phase::Dismissed => Status::Dismissed,
        _ if destination.is_some() && !space_known => Status::NotFound,
        _ => Status::Suggested,
    }
}

fn create_body(name: &str) -> Value {
    json!({"name": name})
}

/// `change_chat` adds the chat's revision.
fn move_patch(space_id: &str) -> Value {
    json!({"space_id": space_id})
}

fn friendly(error: &'static str) -> &'static str {
    if error == CONFLICT { WAIT } else { error }
}

fn proposes_space_move(body: &str, expected: &cards::RbSpaceMoveCard) -> bool {
    parse_markdown(body.to_owned(), true, vec![])
        .blocks
        .into_iter()
        .any(|block| match block {
            MdBlock::Code { info, code }
                if info
                    .split_whitespace()
                    .next()
                    .is_some_and(|tag| tag.eq_ignore_ascii_case("space-move")) =>
            {
                cards::parse_rb_space_move(code).as_ref() == Some(expected)
            }
            _ => false,
        })
}

/// A turn is running or the chat is already being changed.
fn busy(doc: &Document) -> bool {
    doc.mutating
        || doc.running
        || doc
            .session
            .as_ref()
            .is_some_and(|session| !session.between_turns())
}

pub(in crate::shell::rich) fn space_move(
    base: Div,
    value: &cards::RbSpaceMoveCard,
    reply: Option<&Reply>,
    w: &mut Window,
    cx: &mut App,
) -> Div {
    let mut current_space = None;
    let mut spaces = Vec::new();
    let binding = reply.and_then(|reply| {
        let owner = reply.owner.upgrade()?;
        let ws = owner.read(cx);
        let doc = reply.current(ws)?;
        current_space = doc.space_id.clone();
        spaces = ws.spaces.clone();
        let chat = doc.existing.clone()?;
        let message = reply.message.clone()?;
        if ws.client.is_none() || ws.account.demo {
            return None;
        }
        Some((
            Target {
                reply: reply.clone(),
                chat,
                message,
                card: value.clone(),
                epoch: ws.account.epoch,
            },
            doc.archived || busy(doc),
        ))
    });
    let mut key = DefaultHasher::new();
    reply.hash(&mut key);
    (&value.space_id, &value.new_space_name, &value.reason).hash(&mut key);
    binding
        .as_ref()
        .map(|(target, _)| target.epoch)
        .hash(&mut key);
    let key = key.finish() as usize;
    let state = w.use_keyed_state(("space-move", key), cx, |_, _| ViewState::default());
    let view = state.read(cx).clone();
    let destination = value.space_id.as_deref().or(view.created.as_deref());
    let known = destination.and_then(|id| spaces.iter().find(|s| s.id == id));
    let status = status(value, &view, current_space.as_deref(), known.is_some());
    let name = known
        .map(|s| s.name.clone())
        .or_else(|| value.new_space_name.clone());
    let title = match (&value.new_space_name, &name) {
        (Some(new), _) => format!("Create the {new} space"),
        (None, Some(name)) => format!("Move this chat to {name}"),
        (None, None) => "Move this chat to a space".to_owned(),
    };
    let reason = if value.reason.is_empty() {
        FALLBACK_REASON.to_owned()
    } else {
        value.reason.clone()
    };
    let (label, color) = status.pill();
    let mut base = base.child(
        card_row()
            .child(card_heading(title, reason))
            .child(card_pill(label, color)),
    );
    if let Some(error) = view.error {
        base = base.child(muted(error.to_owned()).text_color(rgb(hig::RED)));
    }
    let Some((target, blocked)) = binding.filter(|_| status == Status::Suggested) else {
        return base;
    };
    let action = match (&view.created, &name) {
        (None, _) if value.new_space_name.is_some() => "Create space and move".to_owned(),
        (_, Some(name)) => format!("Move to {name}"),
        (_, None) => "Move to space".to_owned(),
    };
    let accept_state = state.clone();
    base.child(
        card_footer()
            .child(
                Button::new("space-move-accept")
                    .primary()
                    .small()
                    .label(action)
                    .disabled(blocked)
                    .on_click(move |_, w, cx| {
                        cx.stop_propagation();
                        accept(&target, &accept_state, w, cx);
                    }),
            )
            .child(
                Button::new("space-move-dismiss")
                    .small()
                    .label("Not now")
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        state.update(cx, |s, cx| {
                            if s.phase == Phase::Idle {
                                s.phase = Phase::Dismissed;
                                s.error = None;
                                cx.notify();
                            }
                        });
                    }),
            ),
    )
}

fn fail(state: &Entity<ViewState>, error: &'static str, cx: &mut App) {
    state.update(cx, |s, cx| {
        s.phase = Phase::Idle;
        s.error = Some(friendly(error));
        cx.notify();
    });
}

fn accept(target: &Target, state: &Entity<ViewState>, w: &mut Window, cx: &mut App) {
    let _ = target.reply.owner.update(cx, |ws, cx| {
        if !target.is_current(ws) || state.read(cx).phase != Phase::Idle {
            return;
        }
        let Some(doc) = target.reply.current(ws) else {
            return;
        };
        if doc.archived || busy(doc) {
            fail(state, WAIT, cx);
            return;
        }
        if !doc.items.iter().any(|item| {
            item.id == target.message
                && item.role == "assistant"
                && proposes_space_move(&item.body_md, &target.card)
        }) {
            fail(state, CHANGED, cx);
            return;
        }
        let view = state.read(cx).clone();
        match next_step(&target.card, &view) {
            Some(Step::Move(id)) => move_chat(ws, target, state, id.to_owned(), w, cx),
            Some(Step::Create(name)) => create(ws, target, state, name, w, cx),
            None => {}
        }
    });
}

fn create(
    ws: &mut Workspace,
    target: &Target,
    state: &Entity<ViewState>,
    name: &str,
    w: &mut Window,
    cx: &mut Context<Workspace>,
) {
    state.update(cx, |s, cx| {
        s.phase = Phase::Creating;
        s.error = None;
        cx.notify();
    });
    let target = target.clone();
    let state = state.clone();
    ws.request(
        Method::POST,
        "/api/v1/chat-spaces".into(),
        Some(create_body(name)),
        w,
        cx,
        move |ws, result, w, cx| {
            let created = match result {
                Ok(space) => ws
                    .adopt_created_space(&space, w, cx)
                    .ok_or("Unexpected space response."),
                Err(error) => Err(error),
            };
            match created {
                Ok(id) => {
                    state.update(cx, |s, _| {
                        s.created = Some(id.clone());
                        s.phase = Phase::Idle;
                    });
                    if target.is_current(ws) {
                        move_chat(ws, &target, &state, id, w, cx);
                    } else {
                        // The space exists; the next click only moves.
                        fail(&state, CHANGED, cx);
                    }
                }
                Err(error) => fail(&state, error, cx),
            }
        },
    );
}

fn move_chat(
    ws: &mut Workspace,
    target: &Target,
    state: &Entity<ViewState>,
    space_id: String,
    w: &mut Window,
    cx: &mut Context<Workspace>,
) {
    state.update(cx, |s, cx| {
        s.phase = Phase::Moving;
        s.error = None;
        cx.notify();
    });
    let page = target.reply.page();
    let done_state = state.clone();
    let sent = ws.change_chat_then(
        page,
        move_patch(&space_id),
        w,
        cx,
        move |ws, result, _, cx| match result {
            Ok(()) => done_state.update(cx, |s, cx| {
                s.phase = Phase::Moved;
                s.error = None;
                cx.notify();
            }),
            Err(error) => {
                // The card explains the failure; don't repeat it above the chat.
                if let Some(doc) = ws.pages.get_mut(page)
                    && doc.notice.as_deref() == Some(error)
                {
                    doc.notice = None;
                }
                fail(&done_state, error, cx);
            }
        },
    );
    if let Err(error) = sent {
        fail(state, error, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "01a1bc65-d1cf-748a-8632-82b3f8ba9c9c";

    fn existing() -> cards::RbSpaceMoveCard {
        cards::parse_rb_space_move(format!("{ID}\nCode belongs in a Space.")).unwrap()
    }

    fn new_space() -> cards::RbSpaceMoveCard {
        cards::parse_rb_space_move("new: Car shopping".into()).unwrap()
    }

    #[test]
    fn space_move_revalidates_the_exact_proposal() {
        let card = existing();
        let reply = format!(
            "Sure.\n\n```space-move\n{}\nCode belongs in a Space.\n```",
            ID.to_uppercase()
        );
        assert!(proposes_space_move(&reply, &card));
        assert!(!proposes_space_move(
            &reply.replace("Code belongs", "Docs belong"),
            &card
        ));
        assert!(!proposes_space_move(
            &reply.replace("space-move", "text"),
            &card
        ));
        assert!(!proposes_space_move("No proposal here.", &card));
    }

    #[test]
    fn space_move_request_bodies() {
        assert_eq!(create_body("Car shopping"), json!({"name": "Car shopping"}));
        assert_eq!(move_patch(ID), json!({"space_id": ID}));
        assert_eq!(friendly(CONFLICT), WAIT);
        assert_eq!(friendly("Permission denied"), "Permission denied");
    }

    #[test]
    fn space_move_retry_after_a_failed_move_never_creates_again() {
        let card = new_space();
        let mut view = ViewState::default();
        assert_eq!(next_step(&card, &view), Some(Step::Create("Car shopping")));
        view.created = Some("space-1".into());
        view.error = Some(WAIT);
        assert_eq!(next_step(&card, &view), Some(Step::Move("space-1")));
        assert_eq!(
            next_step(&existing(), &ViewState::default()),
            Some(Step::Move(ID))
        );
    }

    #[test]
    fn space_move_status_follows_the_chat_and_the_spaces_cache() {
        let card = existing();
        let idle = ViewState::default();
        assert_eq!(status(&card, &idle, None, true), Status::Suggested);
        assert_eq!(status(&card, &idle, Some("other"), true), Status::Suggested);
        assert_eq!(status(&card, &idle, Some(ID), true), Status::AlreadyHere);
        assert_eq!(status(&card, &idle, None, false), Status::NotFound);
        let with = |phase| ViewState {
            phase,
            ..Default::default()
        };
        assert_eq!(
            status(&card, &with(Phase::Moving), None, true),
            Status::Moving
        );
        assert_eq!(
            status(&card, &with(Phase::Creating), None, true),
            Status::Moving
        );
        assert_eq!(
            status(&card, &with(Phase::Moved), Some(ID), true),
            Status::Moved
        );
        assert_eq!(
            status(&card, &with(Phase::Dismissed), None, true),
            Status::Dismissed
        );

        // A new space needs no cache entry until this card has created it.
        let card = new_space();
        assert_eq!(status(&card, &idle, None, false), Status::Suggested);
        let created = ViewState {
            created: Some("space-1".into()),
            ..Default::default()
        };
        assert_eq!(status(&card, &created, None, true), Status::Suggested);
        assert_eq!(
            status(&card, &created, Some("space-1"), true),
            Status::AlreadyHere
        );
        assert_eq!(Status::Suggested.pill(), ("Suggested", hig::BLUE));
        assert_eq!(Status::Moved.pill(), ("Moved", hig::GREEN));
    }

    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn space_move_reports_a_chat_that_cannot_be_changed(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let mut view = None;
        let handle = cx.open_window(size(px(400.), px(300.)), |w, cx| {
            let workspace = cx.new(|cx| Workspace::new(w, cx));
            view = Some(workspace.clone());
            gpui_component::Root::new(workspace, w, cx)
        });
        let view = view.unwrap();
        let mut visual = VisualTestContext::from_window(handle.into(), cx);
        visual.update(|w, cx| {
            let state = cx.new(|_| ViewState::default());
            view.update(cx, |ws, cx| {
                // An unsaved chat has nothing to patch.
                ws.pages[0].existing = None;
                let reply =
                    Reply::new(cx.entity().downgrade(), 0, &ws.pages[0], 1).expect("sample reply");
                let sent = ws
                    .change_chat_then(0, move_patch(ID), w, cx, |_, _, _, _| panic!("no request"));
                assert_eq!(sent, Err("Save the chat before changing it"));
                // A chat without a revision asks for a refresh and never sends.
                ws.pages[0].existing = Some("chat".into());
                ws.pages[0].extra = Value::Null;
                ws.pages[0].mutating = false;
                let target = Target {
                    reply,
                    chat: "chat".into(),
                    message: String::new(),
                    card: existing(),
                    epoch: ws.account.epoch,
                };
                move_chat(ws, &target, &state, ID.into(), w, cx);
                assert!(!ws.pages[0].mutating);
            });
            let s = state.read(cx);
            assert_eq!(s.phase, Phase::Idle);
            assert_eq!(s.error, Some("Refresh the chat before changing it"));
        });
    }
}
