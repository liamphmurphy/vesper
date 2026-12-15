//! One disposable, authenticated chat. The UI sends intents to a private
//! Tokio thread. No network requests or credential storage on the UI thread.
use async_channel::{Receiver, Sender};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::{Instant, timeout};
use vesper_app_core::{ChatMessageItem, RuntimeConnectionState, VesperAppRuntime};
use vesper_transport::{AuthConfig, Method, VesperHttpClient};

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

pub fn start(port: u16, token: String) -> (Sender<Intent>, Receiver<Update>) {
    let (tx, commands) = async_channel::bounded(1);
    let (events, rx) = async_channel::bounded(32);
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build();
        let Ok(runtime) = runtime else {
            let _ = events.send_blocking(Update::Failed("Could not start chat"));
            return;
        };
        runtime.block_on(async {
            if let Err(message) = connect(port, token, commands, &events).await {
                let _ = events.send(Update::Connection(false)).await;
                let _ = events.send(Update::Failed(message)).await;
            }
        });
    });
    (tx, rx)
}

type Result<T> = std::result::Result<T, &'static str>;

async fn connect(
    port: u16,
    token: String,
    commands: Receiver<Intent>,
    events: &Sender<Update>,
) -> Result<()> {
    let auth = AuthConfig::Cookie {
        cookie_name: "vesper_session".into(),
        token,
    };
    let http = VesperHttpClient::new(format!("http://127.0.0.1:{port}"), auth.to_api_auth())
        .map_err(|_| "Could not initialize transport")?;
    let app = VesperAppRuntime::with_in_memory_stores(http, Default::default())
        .map_err(|_| "Could not initialize session")?;
    let chat = timeout(Duration::from_secs(10), open_chat(&app))
        .await
        .map_err(|_| "Sign-in timed out")??;
    app.chat().mount_chat(chat.id.clone(), None, vec![], vec![]);
    let mut stream = app.subscribe_chat();
    app.start_sse();
    let mut connected = false;
    let mut started = None;
    let mut last = String::new();
    let mut refresh = tokio::time::interval(Duration::from_millis(400));
    refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            command = commands.recv() => {
                let Ok(command) = command else { break };
                match timeout(Duration::from_secs(10), submit(&app, &chat.id, command)).await {
                    Ok(Ok(text)) => {
                        if let Some(text) = text {
                            let _ = events.send(Update::Accepted(text)).await;
                        }
                        started = Some(Instant::now());
                        last.clear();
                    }
                    Ok(Err(error)) => { let _ = events.send(Update::Failed(error)).await; }
                    Err(_) => {
                        // The server may have accepted the request. Do not resend it.
                        return Err("Request timed out · restart demo");
                    }
                }
            }
            change = stream.changed() => {
                if change.is_err() { break }
                let snapshot = stream.borrow_and_update().clone();
                let online = snapshot.connection == RuntimeConnectionState::Connected;
                if connected != online {
                    connected = online;
                    events.send(Update::Connection(online)).await.ok();
                }
                if started.is_some() && let Some(text) = snapshot.live_text
                    && !text.is_empty() && text != last {
                    last = text.clone();
                    events.send(Update::Partial(text)).await.ok();
                }
            }
            // The stream carries provisional prose. Once the turn ends, replace
            // it with the server transcript, including system messages.
            _ = refresh.tick(), if started.is_some() => {
                if started.is_some_and(|at| at.elapsed() > Duration::from_secs(90)) {
                    return Err("Reply timed out · restart demo");
                }
                // A transient read failure leaves the in-flight state intact.
                if let Ok(Ok(Some((messages, proposal)))) =
                    timeout(Duration::from_secs(5), settled(&app, &chat.id)).await
                {
                    app.chat().mount_chat(chat.id.clone(), None, messages.clone(), vec![]);
                    started = None;
                    let _ = events.send(Update::Settled(messages, proposal)).await;
                }
            }
        }
    }
    app.stop_sse().await;
    Ok(())
}

async fn open_chat(app: &VesperAppRuntime) -> Result<vesper_app_core::ChatSummary> {
    let space = app
        .api()
        .list_spaces()
        .await
        .map_err(|_| "Sign-in failed")?
        .into_iter()
        .find(|s| s.name == "Desktop Lab")
        .ok_or("Missing demo space")?;
    let chat = app
        .api()
        .create_chat(
            Some("Live chat"),
            Some(&space.id),
            None,
            Some("claude-code"),
            None,
            None,
        )
        .await
        .map_err(|_| "Could not create chat")?;
    if chat.id.is_empty() || chat.space_id.as_ref() != Some(&space.id) {
        return Err("Could not identify demo chat");
    }
    Ok(chat)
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
