use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use vesper_client_store::sse_monitors::sse::{
    SeChatDeltaPayload, SeRunEventPushPayload, SeServerEvent,
};
use vesper_tui::api::{
    ChatMessageItem, ChatSummary, PersonaSummary, PushRequestSummary, RepositorySummary,
    SpaceSummary,
};
use vesper_tui::app::{App, AppEffect, ConnectionState, DrawerTab, Focus};
use vesper_tui::composer::{Composer, ComposerAction, ComposerMode, InputStyle};
use vesper_tui::markdown::render_markdown_lines;
use vesper_tui::mouse::ClickTarget;
use vesper_tui::picker::PickerKind;
use vesper_tui::terminal::osc52_copy_sequence;
use vesper_tui::ui;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
}

fn alt(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::ALT)
}

fn click_at(col: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: col,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

fn scroll_at(col: u16, row: u16, up: bool) -> MouseEvent {
    MouseEvent {
        kind: if up {
            MouseEventKind::ScrollUp
        } else {
            MouseEventKind::ScrollDown
        },
        column: col,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

#[allow(clippy::panic)]
fn click_target(app: &mut App, target: &ClickTarget) -> Vec<AppEffect> {
    let rect = app
        .hit_map
        .rect_for(target)
        .unwrap_or_else(|| panic!("expected hit_map rect for {target:?}"));
    app.handle_mouse(click_at(rect.x + rect.width / 2, rect.y + rect.height / 2))
}

fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
    let buf = terminal.backend().buffer();
    let mut out = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            out.push_str(buf[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

#[test]
fn vim_composer_modal_editing_and_external_editor_trigger() {
    let mut c = Composer::with_style(InputStyle::Vim);
    assert_eq!(c.input_style(), InputStyle::Vim);
    assert_eq!(c.mode(), ComposerMode::Insert);

    for ch in "hello world".chars() {
        assert_eq!(c.handle_key(key(KeyCode::Char(ch))), ComposerAction::None);
    }
    assert_eq!(c.text(), "hello world");

    // Shift+Enter inserts a second line.
    assert_eq!(
        c.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT)),
        ComposerAction::None
    );
    for ch in "@judy check this".chars() {
        c.handle_key(key(KeyCode::Char(ch)));
    }
    assert_eq!(c.lines().len(), 2);

    // Move back to `@jud` via Esc + Normal motions, test dd + undo.
    c.handle_key(key(KeyCode::Esc));
    assert_eq!(c.mode(), ComposerMode::Normal);
    c.handle_key(key(KeyCode::Char('d')));
    c.handle_key(key(KeyCode::Char('d')));
    assert_eq!(c.lines().len(), 1);
    assert_eq!(c.text(), "hello world");

    c.handle_key(key(KeyCode::Char('u')));
    assert_eq!(c.lines().len(), 2);

    // Ctrl-G triggers $EDITOR escape hatch.
    assert_eq!(c.handle_key(ctrl('g')), ComposerAction::OpenExternalEditor);

    // Enter in Normal submits and clears buffer.
    assert_eq!(
        c.handle_key(key(KeyCode::Enter)),
        ComposerAction::Submit("hello world\n@judy check this".to_string())
    );
    assert!(c.is_empty());
    assert_eq!(c.mode(), ComposerMode::Insert);
}

#[test]
fn composer_detects_active_persona_mention_prefix() {
    let mut c = Composer::new();
    for ch in "hey @ju".chars() {
        c.handle_key(key(KeyCode::Char(ch)));
    }
    assert_eq!(c.active_mention_prefix().as_deref(), Some("ju"));
    c.handle_key(key(KeyCode::Char(' ')));
    assert_eq!(c.active_mention_prefix(), None);
}

#[test]
fn markdown_renderer_handles_headings_lists_and_syntect_rust_code() {
    let md = "# Milestone 2\n\n- [x] streaming\n- [ ] approvals\n\n```rust\nfn main() { println!(\"hi\"); }\n```\n";
    let lines = render_markdown_lines(md, 80);
    let rendered: String = lines
        .iter()
        .map(|l| {
            l.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("# Milestone 2"));
    assert!(rendered.contains("[x] streaming"));
    assert!(rendered.contains("┌─ rust"));
    assert!(rendered.contains("fn main()"));
}

#[test]
fn picker_fuzzy_search_switch_chat_and_settings() {
    let mut app = App::new("local", "http://127.0.0.1:8000");
    app.spaces.push(SpaceSummary {
        id: "sp-1".to_string(),
        name: "Vesper".to_string(),
    });
    app.chats.push(ChatSummary {
        id: "chat-1".to_string(),
        title: "Rust TUI scoping".to_string(),
        space_id: Some("sp-1".to_string()),
        persona_id: Some("p-1".to_string()),
        persona_name: Some("Judy".to_string()),
        harness: Some("claude".to_string()),
        model: Some("sonnet".to_string()),
        repository_url: Some("https://github.com/liamphmurphy/vesper.git".to_string()),
        active_run_id: None,
    });
    app.chats.push(ChatSummary {
        id: "chat-2".to_string(),
        title: "Umbra D&D session".to_string(),
        space_id: None,
        persona_id: None,
        persona_name: Some("Elminster".to_string()),
        harness: Some("codex".to_string()),
        model: None,
        repository_url: None,
        active_run_id: None,
    });
    app.personas.push(PersonaSummary {
        id: "p-1".to_string(),
        name: "Judy".to_string(),
        default_harness: Some("claude".to_string()),
        default_model: None,
    });
    app.repositories.push(RepositorySummary {
        id: "r-1".to_string(),
        name: "vesper".to_string(),
        url: "https://github.com/liamphmurphy/vesper.git".to_string(),
    });
    app.set_active_chat(app.chats[0].clone(), Vec::new());

    // Ctrl-K opens fuzzy Space/Chat switcher; typing "umb" selects chat-2.
    app.handle_key(ctrl('k'));
    assert_eq!(app.focus, Focus::Picker);
    for ch in "umb".chars() {
        app.handle_key(key(KeyCode::Char(ch)));
    }
    let effects = app.handle_key(key(KeyCode::Enter));
    assert_eq!(
        effects,
        vec![AppEffect::LoadChat {
            chat_id: "chat-2".to_string()
        }]
    );
    assert_eq!(app.focus, Focus::Composer);

    // Ctrl-K + Ctrl-N emits CreateChat.
    app.handle_key(ctrl('k'));
    let effects = app.handle_key(ctrl('n'));
    assert!(matches!(effects.as_slice(), [AppEffect::CreateChat { .. }]));

    // Ctrl-H opens Harness picker and updates harness to Codex.
    app.handle_key(ctrl('h'));
    for ch in "cod".chars() {
        app.handle_key(key(KeyCode::Char(ch)));
    }
    let effects = app.handle_key(key(KeyCode::Enter));
    assert_eq!(
        effects,
        vec![AppEffect::UpdateChatSettings {
            chat_id: "chat-1".to_string(),
            persona_id: None,
            harness: Some("codex".to_string()),
            model: None,
            repository_url: None,
        }]
    );
    assert_eq!(
        app.active_chat.as_ref().and_then(|c| c.harness.as_deref()),
        Some("codex")
    );
}

#[test]
fn streaming_deltas_tool_activity_cancel_and_testbackend_snapshots() {
    let mut app = App::new("tailscale", "https://liam-mbp.tailnet.ts.net:8443");
    app.connection = ConnectionState::Connected;
    app.spaces.push(SpaceSummary {
        id: "sp-1".to_string(),
        name: "Vesper".to_string(),
    });
    let chat = ChatSummary {
        id: "chat-1".to_string(),
        title: "Milestone 2 TUI".to_string(),
        space_id: Some("sp-1".to_string()),
        persona_id: Some("p-1".to_string()),
        persona_name: Some("Judy".to_string()),
        harness: Some("antigravity".to_string()),
        model: Some("neon".to_string()),
        repository_url: Some("https://github.com/liamphmurphy/vesper.git".to_string()),
        active_run_id: None,
    };
    app.set_active_chat(
        chat,
        vec![ChatMessageItem {
            id: "m-1".to_string(),
            role: "user".to_string(),
            body_md: "Kick off milestone 2".to_string(),
            persona_name: None,
            run_id: None,
            created_at: "2026-12-07T22:25:00Z".to_string(),
        }],
    );

    // Push a live MCP tool call event + streaming assistant delta.
    app.apply_server_event(SeServerEvent {
        event_type: "run.event".to_string(),
        ids: vec!["run-9".to_string()],
        chat_delta: None,
        run_event: Some(SeRunEventPushPayload {
            run_id: "run-9".to_string(),
            chat_id: Some("chat-1".to_string()),
            event_type: "tool_call".to_string(),
            at: "2026-12-07T22:25:01Z".to_string(),
            payload_json: r#"{"tool":"read_file","input":{"path":"rust/Cargo.toml"}}"#.to_string(),
        }),
    });
    app.apply_server_event(SeServerEvent {
        event_type: "chat.delta".to_string(),
        ids: vec!["chat-1".to_string()],
        chat_delta: Some(SeChatDeltaPayload {
            chat_id: "chat-1".to_string(),
            run_id: "run-9".to_string(),
            turn_id: "t-1".to_string(),
            seq: 1,
            delta: "Building `vesper-tui` now.".to_string(),
            reset: false,
            done: false,
        }),
        run_event: None,
    });
    assert!(app.is_streaming());
    assert!(app.folded_activity().is_some());

    // Render at 80x24 and 160x48 via TestBackend and verify visible content.
    for (w, h) in [(80, 24), (160, 48)] {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal.draw(|f| ui::draw(f, &mut app)).unwrap();
        let screen = buffer_text(&terminal);
        assert!(screen.contains("VESPER"), "missing brand badge at {w}x{h}");
        assert!(
            screen.contains("Milestone 2 TUI"),
            "missing chat title at {w}x{h}"
        );
        assert!(screen.contains("Kick off milestone 2"));
        assert!(screen.contains("Activity:"));
        assert!(screen.contains("Building `vesper-tui` now."));
        assert!(screen.contains("Input: Standard"));
        assert!(screen.contains("Queue ↵"));
        assert!(screen.contains("F8 Interrupt"));
        assert!(screen.contains("Judy · neon"));
        assert!(screen.contains("? All Keys"));
    }

    // Ctrl-T collapses activity feed.
    app.handle_key(ctrl('t'));
    assert!(!app.activity_expanded);

    // Ctrl-C while streaming emits CancelRun (not Quit).
    let effects = app.handle_key(ctrl('c'));
    assert_eq!(
        effects,
        vec![AppEffect::CancelRun {
            run_id: "run-9".to_string()
        }]
    );

    // Picker overlay renders cleanly at 80x24.
    app.open_picker(PickerKind::Harness);
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    terminal.draw(|f| ui::draw(f, &mut app)).unwrap();
    let screen = buffer_text(&terminal);
    assert!(screen.contains("Select Harness"));
    assert!(screen.contains("Claude Code"));
    assert!(screen.contains("Codex"));
    assert!(screen.contains("Antigravity"));
}

#[test]
fn engineering_rich_blocks_and_tier3_fallback_render_cleanly() {
    let md = concat!(
        "```diff\n--- a/main.rs\n+++ b/main.rs\n@@ -1 +1 @@\n-old\n+new\n```\n\n",
        "```run\n{\"title\":\"Unit tests\",\"runs\":[{\"command\":\"cargo test\",\"exitCode\":0,\"summary\":{\"passed\":5,\"failed\":0,\"skipped\":0}}]}\n```\n\n",
        "```changeset\n{\"title\":\"M3\",\"files\":[{\"path\":\"flake.nix\",\"status\":\"added\",\"additions\":25}]}\n```\n\n",
        "```logs\n{\"title\":\"api\",\"lines\":[{\"level\":\"error\",\"message\":\"connection refused\"}]}\n```\n\n",
        "```chart\n{\"type\":\"bar\",\"title\":\"Latency\"}\n```\n"
    );
    let lines = render_markdown_lines(md, 100);
    let rendered: String = lines
        .iter()
        .map(|l| {
            l.spans
                .iter()
                .map(|s| s.content.as_ref())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(rendered.contains("diff:"));
    assert!(rendered.contains("+new"));
    assert!(rendered.contains("run: Unit tests"));
    assert!(rendered.contains("[PASS]"));
    assert!(rendered.contains("changeset: M3"));
    assert!(rendered.contains("flake.nix"));
    assert!(rendered.contains("logs: api"));
    assert!(rendered.contains("ERROR"));
    assert!(rendered.contains("[ chart: Latency — view in Vesper.app ]"));
}

#[test]
fn push_approval_choices_ask_workflow_drawer_and_osc52() {
    let mut app = App::new("local", "http://127.0.0.1:8000");
    let chat = ChatSummary {
        id: "chat-1".to_string(),
        title: "M3 Test".to_string(),
        space_id: None,
        persona_id: None,
        persona_name: Some("Judy".to_string()),
        harness: Some("claude".to_string()),
        model: None,
        repository_url: None,
        active_run_id: None,
    };
    app.set_active_chat(
        chat,
        vec![ChatMessageItem {
            id: "m-1".to_string(),
            role: "assistant".to_string(),
            body_md: "Pick one:\n```choices\nWhich option?\n- Alpha | first\n- Beta | second\n```"
                .to_string(),
            persona_name: Some("Judy".to_string()),
            run_id: None,
            created_at: String::new(),
        }],
    );

    // 1. Push request takes priority on Ctrl-A.
    app.pending_push_requests.push(PushRequestSummary {
        id: "pr-1".to_string(),
        branch: "feat/vesper-tui-m3".to_string(),
        title: "Add M3".to_string(),
        body: "All good".to_string(),
        state: "pending".to_string(),
        gate_status: Some("5/5 passed".to_string()),
    });
    app.handle_key(ctrl('a'));
    assert_eq!(app.focus, Focus::Approval);
    let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
    terminal.draw(|f| ui::draw(f, &mut app)).unwrap();
    let screen = buffer_text(&terminal);
    assert!(screen.contains("Approve Push / PR: feat/vesper-tui-m3"));
    assert!(screen.contains("5/5 passed"));

    let effects = app.handle_key(key(KeyCode::Char('a')));
    assert_eq!(
        effects,
        vec![AppEffect::ResolvePush {
            id: "pr-1".to_string(),
            approve: true,
        }]
    );

    // 2. Next Ctrl-A opens the `choices` modal from the latest message; pressing '2' replies "Beta".
    app.handle_key(ctrl('a'));
    assert_eq!(app.focus, Focus::Approval);
    let effects = app.handle_key(key(KeyCode::Char('2')));
    assert_eq!(
        effects,
        vec![AppEffect::SendMessage {
            chat_id: "chat-1".to_string(),
            body_md: "Beta".to_string(),
        }]
    );

    // 3. Plan/Trace side drawer toggles via Ctrl-B and switches tabs via Tab in Transcript focus.
    app.handle_key(ctrl('b'));
    assert!(app.drawer_open);
    assert_eq!(app.drawer_tab, DrawerTab::Plan);
    app.focus = Focus::Transcript;
    app.handle_key(key(KeyCode::Tab));
    assert_eq!(app.drawer_tab, DrawerTab::Trace);
    terminal.draw(|f| ui::draw(f, &mut app)).unwrap();
    assert!(buffer_text(&terminal).contains("Run Trace"));

    // 4. 'y' in Transcript yanks latest assistant reply via OSC 52.
    let effects = app.handle_key(key(KeyCode::Char('y')));
    assert!(matches!(
        effects.as_slice(),
        [AppEffect::YankToClipboard(_)]
    ));
    assert!(osc52_copy_sequence("hi").starts_with("\x1b]52;c;"));
}

#[test]
fn standard_composer_default_slash_palette_and_mode_toggle() {
    let mut c = Composer::new();
    assert_eq!(c.input_style(), InputStyle::Standard);
    assert_eq!(c.footer_mode_label(), "Standard");

    // Typing `/` when empty opens the unified command palette.
    assert_eq!(
        c.handle_key(key(KeyCode::Char('/'))),
        ComposerAction::OpenCommandPalette
    );

    // Esc in Standard mode blurs to transcript cleanly (never trapped in Vim Normal).
    assert_eq!(
        c.handle_key(key(KeyCode::Esc)),
        ComposerAction::FocusTranscript
    );
    assert_eq!(c.mode(), ComposerMode::Insert);

    // Non-empty `/` types a literal slash.
    c.insert_str("path");
    assert_eq!(c.handle_key(key(KeyCode::Char('/'))), ComposerAction::None);
    assert_eq!(c.text(), "path/");

    // Toggle switches cleanly to Vim mode and back.
    assert_eq!(c.toggle_input_style(), InputStyle::Vim);
    assert_eq!(c.footer_mode_label(), "Vim·INS");
    c.handle_key(key(KeyCode::Esc));
    assert_eq!(c.mode(), ComposerMode::Normal);
    assert_eq!(c.footer_mode_label(), "Vim·NRM");

    assert_eq!(c.toggle_input_style(), InputStyle::Standard);
    assert_eq!(c.mode(), ComposerMode::Insert);
}

#[test]
fn atelier_mouse_clicks_and_scroll_wheel_across_panes() {
    let mut app = App::new("local", "http://127.0.0.1:8000");
    app.connection = ConnectionState::Connected;
    app.spaces = vec![
        SpaceSummary {
            id: "sp-vesper".to_string(),
            name: "Vesper".to_string(),
        },
        SpaceSummary {
            id: "sp-personal".to_string(),
            name: "Personal".to_string(),
        },
    ];
    app.chats = vec![
        ChatSummary {
            id: "chat-1".to_string(),
            title: "TUI Redesign".to_string(),
            space_id: Some("sp-vesper".to_string()),
            persona_id: Some("p-1".to_string()),
            persona_name: Some("Judy".to_string()),
            harness: Some("antigravity".to_string()),
            model: Some("neon".to_string()),
            repository_url: Some("https://github.com/liamphmurphy/vesper.git".to_string()),
            active_run_id: None,
        },
        ChatSummary {
            id: "chat-2".to_string(),
            title: "Weekend notes".to_string(),
            space_id: Some("sp-personal".to_string()),
            persona_id: Some("p-2".to_string()),
            persona_name: Some("Iris".to_string()),
            harness: Some("claude".to_string()),
            model: None,
            repository_url: None,
            active_run_id: None,
        },
    ];
    app.personas.push(PersonaSummary {
        id: "p-1".to_string(),
        name: "Judy".to_string(),
        default_harness: Some("antigravity".to_string()),
        default_model: None,
    });
    app.repositories.push(RepositorySummary {
        id: "r-1".to_string(),
        name: "vesper".to_string(),
        url: "https://github.com/liamphmurphy/vesper.git".to_string(),
    });
    app.set_active_chat(
        app.chats[0].clone(),
        vec![
            ChatMessageItem {
                id: "m-1".to_string(),
                role: "user".to_string(),
                body_md: "Make the TUI clickable.".to_string(),
                persona_name: None,
                run_id: None,
                created_at: String::new(),
            },
            ChatMessageItem {
                id: "m-2".to_string(),
                role: "assistant".to_string(),
                body_md: "Done — every surface is clickable now.".to_string(),
                persona_name: Some("Judy".to_string()),
                run_id: None,
                created_at: String::new(),
            },
        ],
    );
    app.last_user_message = Some("Make the TUI clickable.".to_string());
    app.pending_push_requests.push(PushRequestSummary {
        id: "pr-42".to_string(),
        branch: "feat/tui-atelier-redesign".to_string(),
        title: "Atelier borderless TUI with mouse support".to_string(),
        body: "Full redesign.".to_string(),
        state: "pending".to_string(),
        gate_status: Some("5/5 passed".to_string()),
    });

    let mut terminal = Terminal::new(TestBackend::new(124, 38)).unwrap();
    terminal.draw(|f| ui::draw(f, &mut app)).unwrap();
    let screen = buffer_text(&terminal);
    assert!(screen.contains("◆ VESPER"));
    assert!(screen.contains("PUSH REQUEST"));
    assert!(screen.contains("Approve Push"));

    // 1. Clicking Space filter pill filters sidebar chats; clicking All restores them.
    click_target(
        &mut app,
        &ClickTarget::SpaceFilter(Some("sp-vesper".to_string())),
    );
    assert_eq!(app.visible_sidebar_chats().len(), 1);
    assert_eq!(app.visible_sidebar_chats()[0].id, "chat-1");

    terminal.draw(|f| ui::draw(f, &mut app)).unwrap();
    click_target(&mut app, &ClickTarget::SpaceFilter(None));
    assert_eq!(app.visible_sidebar_chats().len(), 2);

    // 2. Clicking a chat row in the sidebar emits LoadChat.
    terminal.draw(|f| ui::draw(f, &mut app)).unwrap();
    let effects = click_target(&mut app, &ClickTarget::SelectChat("chat-2".to_string()));
    assert_eq!(
        effects,
        vec![AppEffect::LoadChat {
            chat_id: "chat-2".to_string()
        }]
    );

    // 3. Clicking + New emits CreateChat.
    let effects = click_target(&mut app, &ClickTarget::NewChat);
    assert!(matches!(effects.as_slice(), [AppEffect::CreateChat { .. }]));

    // 4. Clicking inline [⎘ Copy] copies the assistant message via OSC 52.
    let effects = click_target(&mut app, &ClickTarget::CopyMessage(1));
    assert_eq!(
        effects,
        vec![AppEffect::YankToClipboard(
            "Done — every surface is clickable now.".to_string()
        )]
    );

    // 5. Clicking inline [✓ Approve Push] resolves push directly without modal.
    let effects = click_target(
        &mut app,
        &ClickTarget::InlineApprovePush("pr-42".to_string()),
    );
    assert_eq!(
        effects,
        vec![AppEffect::ResolvePush {
            id: "pr-42".to_string(),
            approve: true,
        }]
    );
    assert!(app.pending_push_requests.is_empty());

    // 6. Clicking header context pills opens Persona/Harness/Repo pickers, and tab clicks switch categories.
    terminal.draw(|f| ui::draw(f, &mut app)).unwrap();
    click_target(&mut app, &ClickTarget::OpenPersonaPicker);
    assert_eq!(app.focus, Focus::Picker);
    assert_eq!(
        app.picker.as_ref().map(|p| p.kind),
        Some(PickerKind::Persona)
    );

    terminal.draw(|f| ui::draw(f, &mut app)).unwrap();
    click_target(&mut app, &ClickTarget::PickerTab(PickerKind::Commands));
    assert_eq!(
        app.picker.as_ref().map(|p| p.kind),
        Some(PickerKind::Commands)
    );

    // Clicking backdrop closes picker cleanly.
    terminal.draw(|f| ui::draw(f, &mut app)).unwrap();
    app.handle_mouse(click_at(0, 0));
    assert_eq!(app.focus, Focus::Composer);
    assert!(app.picker.is_none());

    // 7. Clicking sidebar collapse hides sidebar; clicking header ▶ Chats restores it.
    terminal.draw(|f| ui::draw(f, &mut app)).unwrap();
    click_target(&mut app, &ClickTarget::ToggleSidebar);
    assert!(!app.sidebar_open);
    terminal.draw(|f| ui::draw(f, &mut app)).unwrap();
    assert!(buffer_text(&terminal).contains("▶ Chats"));
    click_target(&mut app, &ClickTarget::ToggleSidebar);
    assert!(app.sidebar_open);

    // 8. Clicking Plan drawer pill opens right drawer and clicking Run Trace tab switches it.
    terminal.draw(|f| ui::draw(f, &mut app)).unwrap();
    click_target(&mut app, &ClickTarget::ToggleDrawer);
    assert!(app.drawer_open);
    terminal.draw(|f| ui::draw(f, &mut app)).unwrap();
    click_target(&mut app, &ClickTarget::DrawerTab(DrawerTab::Trace));
    assert_eq!(app.drawer_tab, DrawerTab::Trace);

    // 9. Clicking composer input mode pill toggles Standard -> Vim, and Send pill submits text.
    terminal.draw(|f| ui::draw(f, &mut app)).unwrap();
    click_target(&mut app, &ClickTarget::ComposerToggleInputStyle);
    assert_eq!(app.composer.input_style(), InputStyle::Vim);
    app.composer.insert_str("Ship Atelier");
    let effects = click_target(&mut app, &ClickTarget::ComposerSend);
    assert_eq!(
        effects,
        vec![AppEffect::SendMessage {
            chat_id: "chat-1".to_string(),
            body_md: "Ship Atelier".to_string(),
        }]
    );

    // 10. Clicking ? All Keys opens shortcuts cheat sheet, renders cleanly, and Esc closes.
    terminal.draw(|f| ui::draw(f, &mut app)).unwrap();
    click_target(&mut app, &ClickTarget::OpenShortcuts);
    assert_eq!(app.focus, Focus::Shortcuts);
    terminal.draw(|f| ui::draw(f, &mut app)).unwrap();
    let help_screen = buffer_text(&terminal);
    assert!(help_screen.contains("Shortcuts & Mouse Controls"));
    assert!(help_screen.contains("Scroll Wheel"));
    app.handle_key(key(KeyCode::Esc));
    assert_eq!(app.focus, Focus::Composer);

    // 11. Mouse wheel scrolls transcript independently when pointer is over transcript.
    for i in 0..30 {
        app.messages.push(ChatMessageItem {
            id: format!("scroll-{i}"),
            role: "assistant".to_string(),
            body_md: format!("Line {i} for scroll testing"),
            persona_name: Some("Judy".to_string()),
            run_id: None,
            created_at: String::new(),
        });
    }
    terminal.draw(|f| ui::draw(f, &mut app)).unwrap();
    let bottom_scroll = app.transcript_scroll;
    assert!(bottom_scroll > 0);
    let tx_rect = app.hit_map.rect_for(&ClickTarget::FocusTranscript).unwrap();
    app.handle_mouse(scroll_at(tx_rect.x + 4, tx_rect.y + 4, true));
    assert!(!app.follow_bottom);
    assert!(app.transcript_scroll < bottom_scroll);
}

#[test]
fn atelier_command_palette_alt_jump_and_inline_choices_click() {
    let mut app = App::new("local", "http://127.0.0.1:8000");
    app.chats = vec![
        ChatSummary {
            id: "c-1".to_string(),
            title: "First".to_string(),
            space_id: None,
            persona_id: None,
            persona_name: Some("Judy".to_string()),
            harness: Some("claude".to_string()),
            model: None,
            repository_url: None,
            active_run_id: None,
        },
        ChatSummary {
            id: "c-2".to_string(),
            title: "Second".to_string(),
            space_id: None,
            persona_id: None,
            persona_name: Some("Iris".to_string()),
            harness: Some("codex".to_string()),
            model: None,
            repository_url: None,
            active_run_id: None,
        },
    ];
    app.set_active_chat(
        app.chats[0].clone(),
        vec![ChatMessageItem {
            id: "m-1".to_string(),
            role: "assistant".to_string(),
            body_md: "Choose:\n```choices\nPick design?\n- Atelier | Borderless\n- Workbench | Split\n```"
                .to_string(),
            persona_name: Some("Judy".to_string()),
            run_id: None,
            created_at: String::new(),
        }],
    );

    // Alt+2 jumps straight to second sidebar chat.
    let effects = app.handle_key(alt('2'));
    assert_eq!(
        effects,
        vec![AppEffect::LoadChat {
            chat_id: "c-2".to_string()
        }]
    );

    // Typing `/` in empty composer opens Command Palette; fuzzy-selecting "sidebar" toggles sidebar.
    assert!(app.sidebar_open);
    app.handle_key(key(KeyCode::Char('/')));
    assert_eq!(app.focus, Focus::Picker);
    assert_eq!(
        app.picker.as_ref().map(|p| p.kind),
        Some(PickerKind::Commands)
    );
    for ch in "sidebar".chars() {
        app.handle_key(key(KeyCode::Char(ch)));
    }
    app.handle_key(key(KeyCode::Enter));
    assert!(!app.sidebar_open);
    assert_eq!(app.focus, Focus::Composer);

    // Clicking an inline choice button sends the chosen label directly.
    let mut terminal = Terminal::new(TestBackend::new(110, 32)).unwrap();
    terminal.draw(|f| ui::draw(f, &mut app)).unwrap();
    let effects = click_target(
        &mut app,
        &ClickTarget::InlinePickChoice("Atelier".to_string()),
    );
    assert_eq!(
        effects,
        vec![AppEffect::SendMessage {
            chat_id: "c-1".to_string(),
            body_md: "Atelier".to_string(),
        }]
    );
}

#[test]
fn running_modes_select_before_submit_and_keep_stop_separate() {
    use vesper_tui::app::{RUNNING_MODES, SendMode};
    let mut app = App::new("demo", "localhost");
    let chat: ChatSummary = serde_json::from_value(
        serde_json::json!({"id":"chat","active_run_id":"run","model":"sample"}),
    )
    .unwrap();
    app.set_active_chat(chat, vec![]);
    app.focus = Focus::Composer;
    for (n, mode) in RUNNING_MODES.into_iter().enumerate() {
        app.composer.set_text("follow up");
        assert!(app.handle_key(key(KeyCode::F(5 + n as u8))).is_empty());
        assert_eq!(app.composer.text(), "follow up");
        let actions = app.handle_key(key(KeyCode::Enter));
        if mode == SendMode::Interrupt {
            assert!(matches!(&actions[..], [AppEffect::SendMessage { .. }]))
        } else {
            assert!(matches!(&actions[..],[AppEffect::MidTurn{mode:m,..}] if *m==mode))
        }
        assert_eq!(app.send_mode, SendMode::Queue);
    }
    app.composer.set_text("next");
    assert!(matches!(
        app.handle_key(ctrl('c')).as_slice(),
        [AppEffect::CancelRun { .. }]
    ));
    assert_eq!(app.composer.text(), "next");
}
