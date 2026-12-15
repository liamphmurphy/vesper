//! One authenticated transport shared by every chat. GPUI sends intents to a private
//! Tokio thread. No network requests or credential storage on the UI thread.
use async_channel::{Receiver, Sender};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::{Instant, timeout};
use vesper_app_core::{
    ChatMessageItem, ChatSummary, LiveChatController, RuntimeConnectionState, VesperAppRuntime,
};
use vesper_transport::{AuthConfig, Method, SseEvent, VesperHttpClient};

pub enum Intent {
    Send(String),
    Decide { id: String, approve: bool },
}

#[derive(Clone, PartialEq, Eq)]
pub struct Proposal {
    pub id: String,
    pub name: String,
}

pub enum Update {
    Connection(bool),
    Accepted(String),
    Partial(String),
    Settled(Vec<ChatMessageItem>, Option<Proposal>),
    Failed(&'static str),
}

type Result<T> = std::result::Result<T, &'static str>;

struct Conversation {
    existing: Option<String>,
    commands: Receiver<Intent>,
    events: Sender<Update>,
}

pub struct Client(Sender<Conversation>);

impl Client {
    pub fn start(port: u16, token: String) -> (Self, Receiver<Vec<ChatSummary>>) {
        let (history, recent) = async_channel::bounded(1);
        let (tx, requests) = async_channel::unbounded();
        std::thread::spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            runtime.block_on(async {
                let connection = connect(port, token).await;
                if let Ok((app, space)) = &connection {
                    app.start_sse();
                    // Finish the initial read before processing any create intents,
                    // so a new chat cannot also appear as a restored document.
                    if let Ok(Ok(mut chats)) =
                        timeout(Duration::from_secs(10), app.api().list_chats(Some(space))).await
                    {
                        chats.retain(|chat| chat.space_id.as_ref() == Some(space));
                        let _ = history.send(chats).await;
                    }
                }
                drop(history);
                while let Ok(Conversation {
                    existing,
                    commands,
                    events,
                }) = requests.recv().await
                {
                    match &connection {
                        Ok((app, space)) => {
                            let app = app.clone();
                            let space = space.clone();
                            tokio::spawn(async move {
                                if let Err(message) =
                                    conversation(&app, &space, existing, commands, &events).await
                                {
                                    let _ = events.send(Update::Connection(false)).await;
                                    let _ = events.send(Update::Failed(message)).await;
                                }
                            });
                        }
                        Err(message) => {
                            let _ = events.send(Update::Failed(message)).await;
                        }
                    }
                }
                if let Ok((app, _)) = connection {
                    app.stop_sse().await;
                }
            });
        });
        (Self(tx), recent)
    }

    pub fn conversation(&self, existing: Option<String>) -> (Sender<Intent>, Receiver<Update>) {
        let (tx, commands) = async_channel::bounded(1);
        let (events, rx) = async_channel::bounded(32);
        let _ = self.0.try_send(Conversation {
            existing,
            commands,
            events,
        });
        (tx, rx)
    }
}

async fn connect(port: u16, token: String) -> Result<(VesperAppRuntime, String)> {
    let auth = AuthConfig::Cookie {
        cookie_name: "vesper_session".into(),
        token,
    };
    let http = VesperHttpClient::new(format!("http://127.0.0.1:{port}"), auth.to_api_auth())
        .map_err(|_| "Could not initialize transport")?;
    let app = VesperAppRuntime::with_in_memory_stores(http, Default::default())
        .map_err(|_| "Could not initialize session")?;
    let space = timeout(Duration::from_secs(10), app.api().list_spaces())
        .await
        .map_err(|_| "Sign-in timed out")?
        .map_err(|_| "Sign-in failed")?
        .into_iter()
        .find(|s| s.name == "Desktop Lab")
        .ok_or("Missing demo space")?;
    Ok((app, space.id))
}

// Each document has a private intent queue, approval state and controller. A
// tab switch or reorder cannot reassign an in-flight turn to another document.
async fn conversation(
    app: &VesperAppRuntime,
    space: &str,
    mut id: Option<String>,
    commands: Receiver<Intent>,
    events: &Sender<Update>,
) -> Result<()> {
    let mut status = app.subscribe_chat();
    let mut online = false;
    if let Some(existing) = id.as_deref() {
        // Leave the composer disabled until the authoritative transcript and
        // any pending approval have arrived, even for a running chat.
        let (messages, proposal) = timeout(Duration::from_secs(90), async {
            loop {
                if let Some(result) = settled(app, existing).await? {
                    return Result::Ok(result);
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        })
        .await
        .map_err(|_| "History timed out")??;
        if events
            .send(Update::Settled(messages, proposal))
            .await
            .is_err()
        {
            return Ok(());
        }
    }
    loop {
        // The watch sender can have had zero subscribers at connect time.
        status.borrow_and_update();
        let connected = app.chat().snapshot().connection == RuntimeConnectionState::Connected;
        if online != connected {
            online = connected;
            if events.send(Update::Connection(online)).await.is_err() {
                break;
            }
        }
        let command = tokio::select! {
            change = status.changed() => {
                if change.is_err() { break; }
                continue;
            }
            command = commands.recv() => {
                let Ok(command) = command else { break; };
                command
            }
        };
        if !online {
            events
                .send(Update::Failed("Disconnected · draft retained"))
                .await
                .ok();
            continue;
        }
        // Opening a tab alone should never leave an empty chat on the server.
        if id.is_none() {
            let Intent::Send(text) = &command else {
                return Err("Missing conversation");
            };
            let title = text
                .trim()
                .lines()
                .next()
                .unwrap_or("Chat")
                .chars()
                .take(64)
                .collect::<String>();
            let chat = timeout(
                Duration::from_secs(10),
                app.api().create_chat(
                    Some(&title),
                    Some(space),
                    None,
                    Some("claude-code"),
                    None,
                    None,
                ),
            )
            .await
            .map_err(|_| "Create timed out · restart demo")?
            .map_err(|_| "Could not create chat")?;
            if chat.id.is_empty() || chat.space_id.as_deref() != Some(space) {
                return Err("Could not identify chat");
            }
            id = Some(chat.id);
        }
        let chat = id.as_deref().unwrap();
        let mut stream = app.subscribe_sse();
        let controller = LiveChatController::new();
        controller.mount_chat(chat.to_owned(), None, vec![], vec![]);
        // Subscribe before POST so a fast response cannot lose its first delta.
        match timeout(Duration::from_secs(10), submit(app, chat, command)).await {
            Ok(Ok(Some(text))) => {
                events.send(Update::Accepted(text)).await.ok();
            }
            Ok(Ok(None)) => {}
            Ok(Err(error)) => {
                events.send(Update::Failed(error)).await.ok();
                continue;
            }
            Err(_) => return Err("Request timed out · restart demo"),
        }
        let mut last = String::new();
        let mut refresh = tokio::time::interval(Duration::from_millis(400));
        refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let started = Instant::now();
        loop {
            tokio::select! {
                result = stream.recv() => {
                    match result {
                        Ok(SseEvent::Server(event)) if event.chat_delta.as_ref().is_some_and(|d| d.chat_id == chat) => {
                            controller.apply_server_event(&event);
                            if let Some(text) = controller.snapshot().live_text
                                && !text.is_empty() && text != last {
                                last = text.clone();
                                if events.send(Update::Partial(text)).await.is_err() { return Ok(()); }
                            }
                        }
                        Ok(SseEvent::Disconnected{..}) => {
                            online = false;
                            events.send(Update::Connection(false)).await.ok();
                        }
                        Ok(SseEvent::Connected{..}) => {
                            online = true;
                            events.send(Update::Connection(true)).await.ok();
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => return Err("Session closed"),
                        // Lagged broadcasts are reconciled from the stored transcript.
                        _ => {}
                    }
                }
                _ = refresh.tick() => {
                    if started.elapsed() > Duration::from_secs(90) { return Err("Reply timed out · restart demo"); }
                    if let Ok(Ok(Some((messages,proposal)))) = timeout(Duration::from_secs(5),settled(app,chat)).await {
                        events.send(Update::Settled(messages,proposal)).await.ok();
                        break;
                    }
                }
            }
        }
    }
    Ok(())
}

async fn submit(app: &VesperAppRuntime, chat: &str, command: Intent) -> Result<Option<String>> {
    match command {
        Intent::Send(text) => {
            app.api()
                .post_message(chat, &text)
                .await
                .map_err(|_| "Send failed · draft retained")?;
            Ok(Some(text))
        }
        Intent::Decide { id, approve } => {
            let path = format!("/api/v1/chats/{chat}/persona-proposals/{id}");
            let decision = if approve { "approve" } else { "decline" };
            app.http()
                .request_json::<Value>(
                    Method::POST,
                    &path,
                    Some(&json!({"decision":decision})),
                    &[],
                )
                .await
                .map_err(|_| "Decision failed · try again")?;
            Ok(None)
        }
    }
}

async fn settled(
    app: &VesperAppRuntime,
    chat: &str,
) -> Result<Option<(Vec<ChatMessageItem>, Option<Proposal>)>> {
    let summary = app
        .api()
        .get_chat(chat)
        .await
        .ok()
        .flatten()
        .ok_or("Could not load chat")?;
    if summary.active_run_id.is_some() {
        return Ok(None);
    }
    let messages = app
        .api()
        .list_messages(chat)
        .await
        .map_err(|_| "Could not load messages")?;
    Ok(Some((messages, pending(app, chat).await?)))
}

async fn pending(app: &VesperAppRuntime, chat: &str) -> Result<Option<Proposal>> {
    let path = format!("/api/v1/chats/{chat}/persona-proposals");
    let data: Value = app
        .http()
        .request_json(Method::GET, &path, None::<&()>, &[])
        .await
        .map_err(|_| "Could not load proposals")?;
    let rows = data["proposals"].as_array().ok_or("Missing proposals")?;
    Ok(rows
        .iter()
        .filter(|p| p["state"] == "pending" && p["chat_id"] == chat)
        .find_map(|p| {
            Some(Proposal {
                id: p["id"].as_str()?.to_owned(),
                name: p["name"].as_str()?.to_owned(),
            })
        }))
}
