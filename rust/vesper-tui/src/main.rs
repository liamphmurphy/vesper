use std::io::{self, Write};
use std::path::PathBuf;
use std::time::Duration;

use clap::{Parser, Subcommand};
use crossterm::event::{self, Event};
use vesper_transport::{
    AuthConfig, Profile, SseConfig, SseEvent, TransportConfig, VesperHttpClient,
    browser_link_login, companion_pair, spawn_sse_stream,
};
use vesper_tui::api::TuiApi;
use vesper_tui::app::{App, AppEffect, ConnectionState};
use vesper_tui::editor::{edit_in_external_editor, try_open_browser};
use vesper_tui::local_runner::{LocalRunnerConfig, LocalRunnerHandle, spawn_local_runner};
use vesper_tui::terminal::{copy_to_clipboard_osc52, enter_tui, leave_tui, ring_bell_osc9};
use vesper_tui::ui;

#[derive(Debug, Parser)]
#[command(name = "vesper-tui", about = "Terminal-native Rust client for Vesper")]
struct Cli {
    /// Path to config.toml (defaults to ~/.config/vesper-tui/config.toml).
    #[arg(long, env = "VESPER_TUI_CONFIG")]
    config: Option<PathBuf>,

    /// Named profile from config.toml.
    #[arg(short, long, env = "VESPER_TUI_PROFILE")]
    profile: Option<String>,

    /// Override server URL (for loopback --no-auth quick start).
    #[arg(long, env = "VESPER_URL")]
    url: Option<String>,

    /// Connect without authentication (permitted for loopback URLs only).
    #[arg(long)]
    no_auth: bool,

    /// Run turns on this machine: enrolls a Node Link runner node that executes
    /// them with vesper-harness (`ProcessTurnExecutor`).
    #[arg(long)]
    local: bool,

    /// Auto-approve all local tool calls without prompting (used with --local).
    #[arg(long)]
    yolo: bool,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Authenticate against a local or Tailscale Vesper server (single browser-link wizard by default).
    Login {
        /// Vesper server base URL (e.g. http://127.0.0.1:8000 or https://host.tailnet.ts.net:8443).
        #[arg(long)]
        url: Option<String>,

        /// Profile name to save in config.toml.
        #[arg(long, default_value = "default")]
        profile: String,

        /// Redeem an existing companion pairing code instead of browser-link sign-in.
        #[arg(long)]
        code: Option<String>,

        /// Save an existing session cookie directly.
        #[arg(long)]
        cookie: Option<String>,

        /// Save a loopback no-auth profile (for local VESPER_NO_SIGNIN=1 dev servers).
        #[arg(long)]
        no_auth: bool,

        /// Device name displayed in Vesper's device list.
        #[arg(long)]
        device_name: Option<String>,

        /// Do not auto-open the system browser (print the link only).
        #[arg(long)]
        no_browser: bool,
    },
    /// List configured server profiles.
    Profiles,
}

#[tokio::main]
async fn main() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    if let Err(err) = run().await {
        eprintln!("vesper-tui: {err}");
        std::process::exit(1);
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let cfg_path = cli.config.unwrap_or_else(TransportConfig::default_path);
    let mut cfg = TransportConfig::load_from(&cfg_path)?;

    match cli.command {
        Some(Commands::Profiles) => {
            if cfg.profiles.is_empty() {
                println!("No profiles configured. Run `vesper-tui login` to sign in.");
            } else {
                for (name, p) in &cfg.profiles {
                    let marker = if cfg.default_profile.as_deref() == Some(name.as_str()) {
                        "*"
                    } else {
                        " "
                    };
                    println!("{marker} {name}\t{}", p.url);
                }
            }
            Ok(())
        }
        Some(Commands::Login {
            url,
            profile,
            code,
            cookie,
            no_auth,
            device_name,
            no_browser,
        }) => {
            let server_url = match url {
                Some(u) => u,
                None => prompt_line("Vesper server URL [http://127.0.0.1:8000]: ")?
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "http://127.0.0.1:8000".to_string()),
            };
            let dev_name = device_name.unwrap_or_else(default_device_name);

            let new_profile = if no_auth {
                let p = Profile {
                    url: server_url,
                    auth: AuthConfig::NoAuth,
                    tls_pin: None,
                    device_id: None,
                    device_name: Some(dev_name),
                    ..Profile::default()
                };
                p.validate()?;
                p
            } else if let Some(cookie_tok) = cookie {
                Profile {
                    url: server_url,
                    auth: AuthConfig::Cookie {
                        cookie_name: "vesper_session".to_string(),
                        token: cookie_tok,
                    },
                    tls_pin: None,
                    device_id: None,
                    device_name: Some(dev_name),
                    ..Profile::default()
                }
            } else if let Some(pair_code) = code {
                companion_pair(&server_url, &pair_code, &dev_name, "tui", None).await?
            } else {
                println!("Starting browser sign-in against {server_url}…");
                browser_link_login(
                    &server_url,
                    &dev_name,
                    "tui",
                    Duration::from_secs(1),
                    Duration::from_secs(300),
                    |started| {
                        println!("\nOpen this link to approve terminal sign-in:\n");
                        println!("  {}\n", started.verify_url);
                        println!("Waiting for approval…");
                        if !no_browser {
                            try_open_browser(&started.verify_url);
                        }
                    },
                )
                .await?
            };

            cfg.upsert_profile(&profile, new_profile, true);
            cfg.save_to(&cfg_path)?;
            println!("Saved profile `{profile}` to {}", cfg_path.display());
            Ok(())
        }
        None => {
            let (profile_name, profile) = if let Some(url) = cli.url {
                if !cli.no_auth {
                    return Err(io::Error::other(
                        "pass `--no-auth` with `--url` for loopback dev servers, or run `vesper-tui login --url <url>`",
                    )
                    .into());
                }
                let p = Profile {
                    url,
                    auth: AuthConfig::NoAuth,
                    tls_pin: None,
                    device_id: None,
                    device_name: None,
                    ..Profile::default()
                };
                p.validate()?;
                ("ephemeral".to_string(), p)
            } else {
                let (name, p) = cfg.resolve_profile(cli.profile.as_deref()).map_err(|_| {
                    io::Error::other(
                        "no configured profile found — run `vesper-tui login` or pass `--url http://127.0.0.1:8000 --no-auth`",
                    )
                })?;
                (name.to_string(), p.clone())
            };

            run_tui(profile_name, profile, cli.local, cli.yolo).await
        }
    }
}

async fn run_tui(
    profile_name: String,
    profile: Profile,
    local_mode: bool,
    yolo: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let http = VesperHttpClient::from_profile(&profile)?;
    let api = TuiApi::new(http.clone());
    let mut sse = spawn_sse_stream(http, SseConfig::default());

    let mut app = App::new(profile_name, profile.url.clone());
    bootstrap_app(&api, &mut app).await;

    let mut local_handle = if local_mode {
        if let Some(chat_id) = app.active_chat.as_ref().map(|c| c.id.clone()) {
            attach_local_runner(&profile, &chat_id, yolo, &mut app).await
        } else {
            None
        }
    } else {
        None
    };

    let mut terminal = enter_tui()?;

    let res = event_loop(
        &mut terminal,
        &api,
        &mut sse,
        &mut app,
        &profile,
        local_mode,
        yolo,
        &mut local_handle,
    )
    .await;
    if let Some(mut handle) = local_handle.take() {
        handle.stop();
    }
    sse.stop();
    leave_tui(&mut terminal)?;
    res
}

async fn attach_local_runner(
    profile: &Profile,
    chat_id: &str,
    yolo: bool,
    app: &mut App,
) -> Option<LocalRunnerHandle> {
    let cfg = LocalRunnerConfig::detect(yolo);
    match spawn_local_runner(profile, chat_id, cfg).await {
        Ok(handle) => {
            app.status_notice = Some(if yolo {
                "Local runner attached (--yolo)".to_string()
            } else {
                "Local runner attached".to_string()
            });
            Some(handle)
        }
        Err(err) => {
            app.status_notice = Some(format!("Local runner failed: {err}"));
            None
        }
    }
}

async fn bootstrap_app(api: &TuiApi, app: &mut App) {
    if let Ok(spaces) = api.list_spaces().await {
        app.spaces = spaces;
    }
    if let Ok(personas) = api.list_personas().await {
        app.personas = personas;
    }
    if let Ok(repos) = api.list_repositories().await {
        app.repositories = repos;
    }
    if let Ok(chats) = api.list_chats(None).await {
        app.chats = chats;
        if let Some(first) = app.chats.first().cloned() {
            let msgs = api.list_messages(&first.id).await.unwrap_or_default();
            let first_id = first.id.clone();
            app.set_active_chat(first, msgs);
            if let Ok(pushes) = api.list_push_requests(&first_id).await {
                app.pending_push_requests = pushes;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn event_loop(
    terminal: &mut vesper_tui::terminal::TuiTerminal,
    api: &TuiApi,
    sse: &mut vesper_transport::SseHandle,
    app: &mut App,
    profile: &Profile,
    local_mode: bool,
    yolo: bool,
    local_handle: &mut Option<LocalRunnerHandle>,
) -> Result<(), Box<dyn std::error::Error>> {
    loop {
        terminal.draw(|frame| ui::draw(frame, app))?;

        let mut effects = Vec::new();
        tokio::select! {
            maybe_sse = sse.recv() => {
                if let Some(ev) = maybe_sse {
                    match ev {
                        SseEvent::Connected { .. } => {
                            app.connection = ConnectionState::Connected;
                            app.status_notice = None;
                        }
                        SseEvent::Disconnected { reason, .. } => {
                            app.connection = ConnectionState::Reconnecting;
                            app.status_notice = Some(format!("Disconnected ({reason}), reconnecting…"));
                        }
                        SseEvent::Server(srv_ev) => {
                            effects.extend(app.apply_server_event(*srv_ev));
                        }
                    }
                }
            }
            _ = tokio::time::sleep(Duration::from_millis(25)) => {
                if let Some(handle) = local_handle.as_mut()
                    && app.approval_modal.is_none()
                    && let Some(req) = handle.try_recv_approval()
                {
                    app.approval_modal = Some(vesper_tui::approvals::ApprovalModal::LocalTool {
                        turn_id: req.turn_id,
                        request_id: req.request_id,
                        tool_name: req.tool_name,
                        summary: req.summary,
                    });
                    app.focus = vesper_tui::app::Focus::Approval;
                }
                while event::poll(Duration::from_millis(0))? {
                    match event::read()? {
                        Event::Key(key) => effects.extend(app.handle_key(key)),
                        Event::Mouse(mouse) => effects.extend(app.handle_mouse(mouse)),
                        _ => {}
                    }
                }
            }
        }

        for effect in effects {
            match effect {
                AppEffect::Quit => return Ok(()),
                AppEffect::LoadChat { chat_id } => {
                    if let Ok(chats) = api.list_chats(None).await {
                        app.chats = chats;
                    }
                    if let Some(chat) = app.chats.iter().find(|c| c.id == chat_id).cloned() {
                        let msgs = api.list_messages(&chat.id).await.unwrap_or_default();
                        let run_id = chat.active_run_id.clone();
                        app.set_active_chat(chat, msgs);
                        if let Ok(pushes) = api.list_push_requests(&chat_id).await {
                            app.pending_push_requests = pushes;
                        }
                        if let Some(rid) = run_id
                            && let Ok(events) = api.list_run_events(&rid).await
                        {
                            app.run_events = events;
                        }
                        if local_mode
                            && local_handle.as_ref().map(|h| h.chat_id()) != Some(chat_id.as_str())
                        {
                            if let Some(mut prev) = local_handle.take() {
                                prev.stop();
                            }
                            *local_handle = attach_local_runner(profile, &chat_id, yolo, app).await;
                        }
                    }
                }
                AppEffect::CreateChat {
                    space_id,
                    persona_id,
                    harness,
                    model,
                    repository_url,
                } => match api
                    .create_chat(
                        None,
                        space_id.as_deref(),
                        persona_id.as_deref(),
                        harness.as_deref(),
                        model.as_deref(),
                        repository_url.as_deref(),
                    )
                    .await
                {
                    Ok(chat) => {
                        let new_chat_id = chat.id.clone();
                        app.chats.insert(0, chat.clone());
                        app.set_active_chat(chat, Vec::new());
                        app.status_notice = Some("Created new chat".to_string());
                        if local_mode {
                            if let Some(mut prev) = local_handle.take() {
                                prev.stop();
                            }
                            *local_handle =
                                attach_local_runner(profile, &new_chat_id, yolo, app).await;
                        }
                    }
                    Err(err) => {
                        app.status_notice = Some(format!("Create chat failed: {err}"));
                    }
                },
                AppEffect::UpdateChatSettings {
                    chat_id,
                    persona_id,
                    harness,
                    model,
                    repository_url,
                } => {
                    if let Err(err) = api
                        .update_chat(
                            &chat_id,
                            persona_id.as_deref(),
                            harness.as_deref(),
                            model.as_deref(),
                            repository_url.as_deref(),
                        )
                        .await
                    {
                        app.status_notice = Some(format!("Update chat failed: {err}"));
                    }
                }
                AppEffect::MidTurn {
                    chat_id,
                    harness,
                    mode,
                    text,
                } => {
                    match vesper_tui::api::send_mid_turn(
                        &api,
                        &chat_id,
                        harness.as_deref(),
                        mode,
                        &text,
                    )
                    .await
                    {
                        Ok(receipt) => app.status_notice = Some(receipt.into()),
                        Err(err) => {
                            app.composer.set_text(&text);
                            app.status_notice = Some(format!("{err} · Draft kept"))
                        }
                    }
                }
                AppEffect::SendMessage { chat_id, body_md } => {
                    match api.post_message(&chat_id, &body_md).await {
                        Ok(run_id) => {
                            app.active_run_id = run_id;
                            app.status_notice = None;
                        }
                        Err(err) => {
                            if app.composer.is_empty() {
                                app.composer.set_text(&body_md);
                            }
                            app.status_notice = Some(format!("Send failed: {err}"));
                        }
                    }
                }
                AppEffect::CancelRun { run_id } => {
                    if let Err(err) = api.cancel_run(&run_id).await {
                        app.status_notice = Some(format!("Cancel failed: {err}"));
                    } else {
                        app.active_run_id = None;
                        app.send_mode = vesper_tui::app::SendMode::Queue;
                        app.status_notice = Some("Cancelled active turn".to_string());
                    }
                }
                AppEffect::ResolvePush { id, approve } => {
                    if let Err(err) = api.resolve_push_request(&id, approve).await {
                        app.status_notice = Some(format!("Push approval failed: {err}"));
                    }
                }
                AppEffect::ResolveLocalTool {
                    request_id,
                    decision,
                } => {
                    if let Some(handle) = local_handle.as_ref() {
                        handle.send_approval_decision(&request_id, decision);
                    }
                }
                AppEffect::StartWorkflow {
                    chat_id,
                    workflow_id,
                    input,
                } => {
                    if let Err(err) = api
                        .start_chat_workflow(&chat_id, &workflow_id, &input)
                        .await
                    {
                        app.status_notice = Some(format!("Workflow start failed: {err}"));
                    }
                }
                AppEffect::YankToClipboard(text) => {
                    let _ = copy_to_clipboard_osc52(&text);
                }
                AppEffect::NotifyBell(msg) => {
                    let _ = ring_bell_osc9(&msg);
                }
                AppEffect::OpenExternalEditor => {
                    leave_tui(terminal)?;
                    let draft = app.composer.text();
                    let edited = edit_in_external_editor(&draft);
                    *terminal = enter_tui()?;
                    match edited {
                        Ok(new_text) => {
                            app.composer.set_text(&new_text);
                            app.status_notice = Some("Loaded draft from $EDITOR".to_string());
                        }
                        Err(err) => {
                            app.status_notice = Some(format!("$EDITOR failed: {err}"));
                        }
                    }
                }
            }
        }
    }
}

fn prompt_line(prompt: &str) -> io::Result<Option<String>> {
    print!("{prompt}");
    io::stdout().flush()?;
    let mut line = String::new();
    let n = io::stdin().read_line(&mut line)?;
    if n == 0 {
        return Ok(None);
    }
    Ok(Some(line.trim().to_string()))
}

fn default_device_name() -> String {
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("USER").map(|u| format!("{u}-tui")))
        .unwrap_or_else(|_| "vesper-tui".to_string())
}
