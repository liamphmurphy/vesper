use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use vesper_client::store::sse_monitors::sse::{
    SeChatDeltaPayload, SeRunEventPushPayload, SeServerEvent,
};
use vesper_tui::api::{
    ChatMessageItem, ChatSummary, PersonaSummary, RepositorySummary, SpaceSummary,
};
use vesper_tui::app::{App, AppEffect, ConnectionState, Focus};
use vesper_tui::composer::{Composer, ComposerAction, ComposerMode};
use vesper_tui::markdown::render_markdown_lines;
use vesper_tui::picker::PickerKind;
use vesper_tui::ui;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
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
    let mut c = Composer::new();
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
        assert!(screen.contains("Composer [INSERT]"));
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
