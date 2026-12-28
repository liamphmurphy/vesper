use super::*;
use gpui_component::Root;
use std::time::{Duration, Instant};

#[gpui::test]
fn host_terminal_shortcuts_preserve_drafts_and_target_the_active_split(cx: &mut TestAppContext) {
    // The real PTY worker wakes GPUI from its own thread.
    cx.dispatcher.allow_parking();
    cx.update(gpui_component::init);
    cx.update(install_menu);
    let home = tempfile::tempdir().unwrap();
    let mut view = None;
    let handle = cx.open_window(size(px(760.), px(825.)), |w, cx| {
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |ws, cx| {
            ws.terminal.update(cx, |term, _| {
                term.launch = Some(HostShell {
                    shell: "/bin/sh".into(),
                    home: home.path().into(),
                    cwd: home.path().into(),
                })
            });
            ws.navigate(0, w, cx);
        });
        view = Some(ws.clone());
        Root::new(ws, w, cx)
    });
    let ws = view.unwrap();
    let term = cx.read(|cx| ws.read(cx).terminal.clone());
    let docs = cx.read(|cx| ws.read(cx).nav.len());
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    let toggle = if cfg!(target_os = "macos") {
        "ctrl-\\"
    } else {
        "ctrl-alt-\\"
    };
    visual.simulate_keystrokes("d r a f t");
    visual.simulate_keystrokes(toggle);
    assert!(visual.debug_bounds("host-terminal").is_some());
    let first = cx.read(|cx| term.read(cx).tabs.current().unwrap().focus);
    visual.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-t cmd-d cmd-shift-d"
    } else {
        "ctrl-shift-t ctrl-shift-d ctrl-shift-alt-d"
    });
    let focused = cx.read(|cx| {
        let t = term.read(cx);
        assert_eq!(t.tabs.items().len(), 2);
        assert_eq!(t.tabs.current().unwrap().layout.leaves().len(), 3);
        t.tabs.current().unwrap().focus
    });
    for (selector, dx, dy) in [
        ("host-resize", 0., -60.),
        ("host-divider-[]", 55., 0.),
        ("host-divider-[true]", 0., -28.),
    ] {
        let start = visual.debug_bounds(selector).unwrap().center();
        let end = start + point(px(dx), px(dy));
        visual.simulate_mouse_down(start, MouseButton::Left, Default::default());
        visual.simulate_mouse_move(
            start + point(px(dx / 2.), px(dy / 2.)),
            MouseButton::Left,
            Default::default(),
        );
        visual.simulate_mouse_move(end, MouseButton::Left, Default::default());
        visual.simulate_mouse_up(end, MouseButton::Left, Default::default());
        visual.run_until_parked();
        let moved = visual.debug_bounds(selector).unwrap().center();
        assert!(
            (moved.x - start.x).abs() + (moved.y - start.y).abs() > px(8.),
            "divider {selector} did not move"
        );
    }
    visual.simulate_keystrokes("e c h o space 4 2 enter");
    cx.read(|cx| {
        let t = term.read(cx);
        let session = t.tabs.sessions.get(focused).unwrap();
        let start = Instant::now();
        while !session.inspect(vesper_terminal::text).contains("42") {
            assert!(start.elapsed() < Duration::from_secs(3));
            std::thread::sleep(Duration::from_millis(5));
        }
        let first_text = t
            .tabs
            .sessions
            .get(first)
            .unwrap()
            .inspect(vesper_terminal::text);
        assert!(
            !first_text.contains("42"),
            "the first tab got the split's input: {first_text:?}, split: {:?}",
            session.inspect(vesper_terminal::text)
        );
    });
    visual.simulate_keystrokes("ctrl-tab");
    assert_eq!(
        cx.read(|cx| term.read(cx).tabs.current().unwrap().focus),
        first
    );
    let tab = visual.debug_bounds("host-tab-1").unwrap().center();
    visual.simulate_click(tab, Default::default());
    visual.run_until_parked();
    assert_eq!(
        cx.read(|cx| term.read(cx).tabs.current().unwrap().focus),
        focused
    );
    visual.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-w"
    } else {
        "ctrl-shift-w"
    });
    assert!(cx.read(|cx| matches!(term.read(cx).panel, Some(Panel::Confirm(_)))));
    visual.simulate_keystrokes("escape");
    visual.simulate_keystrokes(toggle);
    visual.simulate_keystrokes("s");
    cx.read(|cx| {
        assert!(!term.read(cx).visible);
        assert_eq!(ws.read(cx).nav.len(), docs);
        assert_eq!(
            ws.read(cx).pages[0].editor.read(cx).value().to_string(),
            "drafts"
        );
    });
    visual.simulate_keystrokes(toggle);
    assert_eq!(
        cx.read(|cx| term.read(cx).tabs.current().unwrap().focus),
        focused
    );
    visual.simulate_keystrokes("secondary-shift-r l o g s enter");
    assert_eq!(
        cx.read(|cx| term.read(cx).tabs.current().unwrap().name.clone()),
        Some("logs".into())
    );
    visual.simulate_keystrokes("secondary-shift-p l o g enter");
    assert_eq!(
        cx.read(|cx| term.read(cx).tabs.current().unwrap().focus),
        focused
    );
}

#[test]
fn host_terminal_sizes_survive_constraints_and_round_trip_independently() {
    use layout::{Area, Handle};
    let wide = Area {
        width: 1200.,
        height: 800.,
        document_min: 390.,
    };
    let small = Area {
        width: 500.,
        height: 420.,
        ..wide
    };
    assert_eq!(
        sequence(&Keystroke::parse("ctrl-shift-up").unwrap(), false),
        Some(b"\x1b[1;6A".to_vec())
    );
    assert_eq!(
        sequence(&Keystroke::parse("ctrl-\\").unwrap(), false),
        Some(vec![28])
    );
    let mut prefs = Preferences::default();
    let layout = &mut prefs.layout;
    assert_eq!(layout.frame(wide).height, 320.);
    layout.step(wide, 0.05);
    layout.dock = Dock::Left;
    layout.resize(wide, Handle::Edge(1, 0), 80., 0.);
    assert_eq!(layout.frame(wide).width, 680.);
    layout.dock = Dock::Right;
    assert_eq!(layout.frame(wide).width, 600.);
    layout.resize(wide, Handle::Edge(-1, 0), 90., 0.);
    assert_eq!(layout.frame(wide).width, 510.);
    assert_eq!(small.effective(layout.dock), Dock::Bottom);
    assert_eq!(layout.frame(small).width, small.width);
    assert_eq!(layout.frame(wide).width, 510.);
    layout.dock = Dock::Floating;
    layout.move_to(wide, 90., 50.);
    let original = layout.frame(wide);
    for x in -1..=1 {
        for y in -1..=1 {
            let mut candidate = *layout;
            candidate.resize(wide, Handle::Edge(x, y), 19., 21.);
            let r = candidate.frame(wide);
            assert!((r.width - original.width - 19. * f32::from(x)).abs() < 0.01);
            assert!((r.height - original.height - 21. * f32::from(y)).abs() < 0.01);
            assert!(candidate.frame(small).right() <= small.width);
            assert!(candidate.frame(small).bottom() <= small.height);
        }
    }
    layout.dock = Dock::Bottom;
    assert_eq!(layout.frame(wide).height, 360.);
    layout.reset(wide);
    assert_eq!(layout.frame(wide).height, 320.);
    layout.dock = Dock::Floating;
    assert_eq!(layout.frame(wide), original);
    layout.set_dock(Dock::Right);
    layout.set_dock(Dock::Window);
    assert_eq!(layout.dock, Dock::Window);
    assert_eq!(layout.last_dock(), Dock::Right);
    assert_eq!(small.effective(Dock::Window), Dock::Window);
    let screen = Bounds::new(point(px(0.), px(0.)), size(px(1440.), px(900.)));
    let small_frame = crate::desktop::Frame::from(WindowBounds::Windowed(Bounds::new(
        point(px(40.), px(40.)),
        size(px(300.), px(200.)),
    )));
    let fitted = small_frame.fit_min(screen, 420., 280.).unwrap();
    assert_eq!(fitted.size, size(px(420.), px(280.)));
    layout.window = Some(small_frame);
    let encoded = serde_json::to_string(&prefs).unwrap();
    assert_eq!(
        serde_json::from_str::<Preferences>(&encoded).unwrap(),
        prefs
    );
    prefs.layout.reset(wide);
    assert!(prefs.layout.window.is_none());
}

#[gpui::test]
fn host_terminal_drag_and_shortcut_move_the_same_shell(cx: &mut TestAppContext) {
    cx.dispatcher.allow_parking();
    cx.update(gpui_component::init);
    cx.update(install_menu);
    let home = tempfile::tempdir().unwrap();
    let mut view = None;
    let handle = cx.open_window(size(px(1440.), px(825.)), |w, cx| {
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |ws, cx| {
            ws.inspector = false;
            ws.navigate(0, w, cx);
            ws.terminal.update(cx, |term, cx| {
                term.launch = Some(HostShell {
                    shell: "/bin/sh".into(),
                    home: home.path().into(),
                    cwd: home.path().into(),
                });
                let key = Keystroke::parse("ctrl-alt-9").unwrap();
                term.preferences.assign(Shortcut::Right, &key, cx).unwrap();
                assert!(term.preferences.assign(Shortcut::Left, &key, cx).is_err());
                assert!(
                    term.preferences
                        .assign(Shortcut::Left, &Keystroke::parse("a").unwrap(), cx)
                        .is_err()
                );
                term.preferences
                    .assign(
                        Shortcut::Previous,
                        &Keystroke::parse("ctrl-alt-8").unwrap(),
                        cx,
                    )
                    .unwrap();
            });
        });
        view = Some(ws.clone());
        Root::new(ws, w, cx)
    });
    let ws = view.unwrap();
    let term = cx.read(|cx| ws.read(cx).terminal.clone());
    let mut v = VisualTestContext::from_window(handle.into(), cx);
    v.simulate_keystrokes("a b left ctrl-alt-9");
    let id = cx.read(|cx| term.read(cx).tabs.current().unwrap().focus);
    let area = v.debug_bounds("terminal-area").unwrap();
    let right = v.debug_bounds("host-terminal").unwrap();
    assert!((right.size.width - area.size.width / 2.).abs() < px(2.));
    v.simulate_keystrokes("ctrl-alt-8 x ctrl-alt-9");
    assert!(cx.read(|cx| term.read(cx).visible));
    v.simulate_keystrokes("ctrl-alt-9");
    assert!(!cx.read(|cx| term.read(cx).visible));
    assert_eq!(
        cx.read(|cx| ws.read(cx).pages[0].editor.read(cx).value().to_string()),
        "axb"
    );
    v.simulate_keystrokes("ctrl-alt-9");
    let left = point(area.origin.x + px(20.), area.center().y);
    for cancel in [true, false] {
        let start = v.debug_bounds("move-terminal").unwrap().center();
        v.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        v.simulate_mouse_move(left, MouseButton::Left, Modifiers::default());
        v.run_until_parked();
        assert!(cx.read(|cx| term.read(cx).drag.is_some()));
        if cancel {
            v.simulate_keystrokes("escape");
        }
        v.simulate_mouse_up(left, MouseButton::Left, Modifiers::default());
        v.run_until_parked();
        assert_eq!(
            cx.read(|cx| term.read(cx).preferences.layout.dock),
            if cancel { Dock::Right } else { Dock::Left }
        );
    }
    let start = v.debug_bounds("move-terminal").unwrap().center();
    let end = area.center();
    v.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    v.simulate_mouse_move(end, MouseButton::Left, Modifiers::default());
    v.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
    v.run_until_parked();
    let start = v.debug_bounds("host-edge-1-1").unwrap().center();
    let end = start - point(px(80.), px(60.));
    v.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    v.simulate_mouse_move(end, MouseButton::Left, Modifiers::default());
    v.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
    v.run_until_parked();
    let resized = v.debug_bounds("host-terminal").unwrap();
    assert!(resized.size.width < area.size.width * 0.75);
    v.simulate_keystrokes("secondary-shift-enter");
    assert_eq!(v.debug_bounds("host-terminal").unwrap().size, area.size);
    v.simulate_keystrokes("secondary-shift-enter");
    assert_eq!(v.debug_bounds("host-terminal").unwrap(), resized);
    v.simulate_keystrokes("ctrl-alt-9");
    assert_eq!(v.debug_bounds("host-terminal").unwrap(), right);
    cx.read(|cx| assert_eq!(term.read(cx).tabs.current().unwrap().focus, id));
    term.update(cx, |t, _| t.preferences.passthrough = true);
    v.simulate_keystrokes("ctrl-alt-9");
    assert!(cx.read(|cx| term.read(cx).visible));
}

#[gpui::test]
fn terminal_targets_picker_keyboard_and_profile_keep_original_shell(cx: &mut TestAppContext) {
    cx.dispatcher.allow_parking();
    cx.update(gpui_component::init);
    cx.update(install_menu);
    let home = tempfile::tempdir().unwrap();
    let mut view = None;
    let handle=cx.open_window(size(px(760.),px(825.)),|w,cx|{
        let ws=cx.new(|cx|Workspace::new(w,cx));
        ws.update(cx,|ws,cx|{
            ws.terminal.update(cx,|t,_|{
                t.launch=Some(HostShell{shell:"/bin/sh".into(),home:home.path().into(),cwd:home.path().into()});
                t.preferences.profiles.push(serde_json::from_value(serde_json::json!({
                    "name":"Fixture","shortcut":"ctrl-alt-9","layout":{"dock":"Right"},
                    "directory":home.path().canonicalize().unwrap(),"shell":"/bin/sh","command":"","ssh":"","desktop":null
                })).unwrap());
            });
            ws.navigate(0,w,cx);
        });
        view=Some(ws.clone());
        Root::new(ws,w,cx)
    });
    let term = cx.read(|cx| view.unwrap().read(cx).terminal.clone());
    let mut visual = VisualTestContext::from_window(handle.into(), cx);
    let (toggle, pick) = if cfg!(target_os = "macos") {
        ("ctrl-\\", "cmd-shift-p")
    } else {
        ("ctrl-alt-\\", "ctrl-shift-p")
    };
    visual.simulate_keystrokes(toggle);
    let original = cx.read(|cx| term.read(cx).tabs.current().unwrap().focus);
    visual.simulate_keystrokes(pick);
    assert!(visual.debug_bounds("destination-list").is_some());
    visual.simulate_keystrokes("down");
    cx.read(|cx| assert_eq!(term.read(cx).catalog.cursor, 1));
    visual.simulate_keystrokes("escape ctrl-alt-9");
    cx.read(|cx| {
        let t = term.read(cx);
        assert_eq!(t.tabs.items().len(), 2, "{:?}", t.error);
        assert_eq!(t.tabs.current().unwrap().name.as_deref(), Some("Fixture"));
        assert_eq!(t.preferences.layout.dock, Dock::Right);
        assert!(t.tabs.sessions.get(original).is_some());
    });
    visual.simulate_keystrokes(pick);
    visual.simulate_keystrokes("h o s t enter");
    cx.read(|cx| assert_eq!(term.read(cx).tabs.current().unwrap().focus, original));
}

#[gpui::test]
fn terminal_targets_account_change_never_redirects_remote_input(cx: &mut TestAppContext) {
    cx.dispatcher.allow_parking();
    cx.update(gpui_component::init);
    let home = tempfile::tempdir().unwrap();
    let mut view = None;
    let handle = cx.open_window(size(px(1024.), px(825.)), |w, cx| {
        let ws = cx.new(|cx| Workspace::new(w, cx));
        view = Some(ws.clone());
        Root::new(ws, w, cx)
    });
    let term = cx.read(|cx| view.unwrap().read(cx).terminal.clone());
    cx.update_window(handle.into(), |_, w, cx| {
        term.update(cx, |t, cx| {
            t.tabs
                .open(HostShell {
                    shell: "/bin/sh".into(),
                    home: home.path().into(),
                    cwd: home.path().into(),
                })
                .unwrap();
            let original = t.tabs.current().unwrap().focus;
            let (tx, rx) = async_channel::bounded(1);
            t.tabs
                .open(vesper_terminal::Launch::Remote {
                    label: "VM · fixture".into(),
                    connect: std::sync::Arc::new(move |io| {
                        io.connected();
                        tx.try_send(io).unwrap();
                        Ok(())
                    }),
                })
                .unwrap();
            let io = rx.try_recv().unwrap();
            t.toggle(w, cx);
            t.service(None, w, cx);
            assert!(io.cancelled.is_closed());
            assert!(!t.visible);
            assert!(!t.tabs.can_reopen());
            assert_eq!(t.tabs.current().unwrap().focus, original);
            assert_eq!(
                t.tabs.sessions.get(original).unwrap().status(),
                vesper_terminal::Status::Running
            );
        });
    })
    .unwrap();
}

#[gpui::test]
fn host_terminal_separate_window_preserves_shell_and_guards_close(cx: &mut TestAppContext) {
    cx.dispatcher.allow_parking();
    cx.update(gpui_component::init);
    cx.update(install_menu);
    let home = tempfile::tempdir().unwrap();
    let mut view = None;
    let handle = cx.open_window(size(px(1280.), px(825.)), |w, cx| {
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |ws, cx| {
            ws.inspector = false;
            ws.navigate(0, w, cx);
            ws.terminal.update(cx, |term, _| {
                term.launch = Some(HostShell {
                    shell: "/bin/sh".into(),
                    home: home.path().into(),
                    cwd: home.path().into(),
                });
            });
        });
        view = Some(ws.clone());
        Root::new(ws, w, cx)
    });
    let ws = view.unwrap();
    let term = cx.read(|cx| ws.read(cx).terminal.clone());
    let mut main_ui = VisualTestContext::from_window(handle.into(), cx);
    let toggle = if cfg!(target_os = "macos") {
        "ctrl-\\"
    } else {
        "ctrl-alt-\\"
    };

    // Start with a chat draft and a running docked shell.
    main_ui.simulate_keystrokes("d r a f t");
    main_ui.simulate_keystrokes(toggle);
    assert!(main_ui.debug_bounds("host-terminal").is_some());
    let shell_id = cx.read(|cx| term.read(cx).tabs.current().unwrap().focus);
    main_ui.simulate_keystrokes("e c h o space k e e p m e enter");
    cx.read(|cx| {
        let session = term.read(cx).tabs.sessions.get(shell_id).unwrap();
        let start = Instant::now();
        while !session.inspect(vesper_terminal::text).contains("keepme") {
            assert!(start.elapsed() < Duration::from_secs(3));
            std::thread::sleep(Duration::from_millis(5));
        }
    });

    // Pop out into a separate window without dropping the shell or scrollback.
    main_ui.update(|w, cx| {
        term.update(cx, |t, cx| t.place(Dock::Window, w, cx));
    });
    main_ui.run_until_parked();
    let term_handle = cx
        .read(|cx| term.read(cx).window_handle())
        .expect("separate terminal window should open");
    assert!(main_ui.debug_bounds("host-terminal").is_none());
    assert_eq!(
        cx.read(|cx| term.read(cx).tabs.current().unwrap().focus),
        shell_id
    );

    let mut term_ui = VisualTestContext::from_window(term_handle.into(), cx);
    term_ui.run_until_parked();
    assert!(term_ui.debug_bounds("terminal-window-root").is_some());
    assert!(term_ui.debug_bounds("dock-terminal").is_some());
    assert!(term_ui.debug_bounds("terminal-window-drag").is_some());
    assert!(term_ui.debug_bounds("host-resize").is_none());
    assert!(term_ui.debug_bounds("move-terminal").is_none());

    // Typing inside the standalone window drives the same live PTY.
    term_ui.simulate_keystrokes("e c h o space w i n o k enter");
    cx.read(|cx| {
        let session = term.read(cx).tabs.sessions.get(shell_id).unwrap();
        let start = Instant::now();
        while !session.inspect(vesper_terminal::text).contains("winok") {
            assert!(start.elapsed() < Duration::from_secs(3));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(session.inspect(vesper_terminal::text).contains("keepme"));
        assert_eq!(
            ws.read(cx).pages[0].editor.read(cx).value().to_string(),
            "draft"
        );
    });

    // Text scale changes in the parent workspace propagate to the terminal window.
    main_ui.update(|w, cx| {
        ws.update(cx, |s, cx| {
            s.command(toolbar::Command::InterfaceScale(1), w, cx)
        });
    });
    term_ui.run_until_parked();
    let scaled_rem = term_ui.update(|w, _| w.rem_size());
    assert!(
        scaled_rem > px(16.),
        "expected terminal window rem_size to scale up, got {scaled_rem:?}"
    );

    // Requesting close while a shell is running opens the close guard instead of killing it.
    let allow_close = term_ui.update(|w, cx| term.update(cx, |t, cx| t.should_close_window(w, cx)));
    assert!(!allow_close);
    term_ui.run_until_parked();
    assert!(
        term_ui
            .debug_bounds("terminal-close-window-confirm")
            .is_some()
    );

    // Choosing "Dock in Vesper" returns the same live PTY to the workspace pane.
    let dock_btn = term_ui.debug_bounds("dock-in-vesper").unwrap().center();
    term_ui.simulate_click(dock_btn, Modifiers::default());
    term_ui.run_until_parked();
    main_ui.run_until_parked();
    cx.read(|cx| {
        let t = term.read(cx);
        assert_eq!(t.preferences.layout.dock, Dock::Bottom);
        assert!(t.visible);
        assert!(t.window_handle().is_none());
        assert_eq!(t.tabs.current().unwrap().focus, shell_id);
        assert_eq!(
            t.tabs.sessions.get(shell_id).unwrap().status(),
            Status::Running
        );
    });
    assert!(main_ui.debug_bounds("host-terminal").is_some());

    // Pop out again, toggle hide from inside the window (keeps shell alive), then reopen.
    main_ui.update(|w, cx| {
        term.update(cx, |t, cx| t.invoke(Shortcut::Window, w, cx));
    });
    main_ui.run_until_parked();
    let term_handle = cx.read(|cx| term.read(cx).window_handle()).unwrap();
    let mut term_ui = VisualTestContext::from_window(term_handle.into(), cx);
    term_ui.run_until_parked();
    term_ui.simulate_keystrokes(toggle);
    term_ui.run_until_parked();
    main_ui.run_until_parked();
    cx.read(|cx| {
        let t = term.read(cx);
        assert!(!t.visible);
        assert!(t.window_handle().is_none());
        assert_eq!(
            t.tabs.sessions.get(shell_id).unwrap().status(),
            Status::Running
        );
    });

    // Reopen via toggle from parent, trigger close guard, and confirm "Stop & close".
    main_ui.simulate_keystrokes(toggle);
    main_ui.run_until_parked();
    let term_handle = cx.read(|cx| term.read(cx).window_handle()).unwrap();
    let mut term_ui = VisualTestContext::from_window(term_handle.into(), cx);
    term_ui.run_until_parked();
    assert!(!term_ui.update(|w, cx| term.update(cx, |t, cx| t.should_close_window(w, cx))));
    term_ui.run_until_parked();
    let stop_btn = term_ui.debug_bounds("stop-and-close").unwrap().center();
    term_ui.simulate_click(stop_btn, Modifiers::default());
    term_ui.run_until_parked();
    main_ui.run_until_parked();
    cx.read(|cx| {
        let t = term.read(cx);
        assert!(!t.visible);
        assert!(t.window_handle().is_none());
        assert!(t.tabs.items().is_empty());
        assert_eq!(t.tabs.running_all(), 0);
    });
}

#[gpui::test]
fn host_terminal_window_closes_on_account_switch_and_parent_close(cx: &mut TestAppContext) {
    cx.dispatcher.allow_parking();
    cx.update(gpui_component::init);
    cx.update(install_menu);
    let home = tempfile::tempdir().unwrap();
    let mut view = None;
    let handle = cx.open_window(size(px(1024.), px(760.)), |w, cx| {
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |ws, cx| {
            ws.terminal.update(cx, |t, _| {
                t.launch = Some(HostShell {
                    shell: "/bin/sh".into(),
                    home: home.path().into(),
                    cwd: home.path().into(),
                });
            });
        });
        view = Some(ws.clone());
        Root::new(ws, w, cx)
    });
    let ws = view.unwrap();
    let term = cx.read(|cx| ws.read(cx).terminal.clone());
    let mut main_ui = VisualTestContext::from_window(handle.into(), cx);

    // Open a remote session in a separate window, then switch accounts (service(None)).
    main_ui.update(|w, cx| {
        term.update(cx, |t, cx| {
            t.tabs
                .open(vesper_terminal::Launch::Remote {
                    label: "VM · window".into(),
                    connect: std::sync::Arc::new(|io| {
                        io.connected();
                        Ok(())
                    }),
                })
                .unwrap();
            t.place(Dock::Window, w, cx);
        });
    });
    main_ui.run_until_parked();
    assert!(cx.read(|cx| term.read(cx).window_handle().is_some()));

    main_ui.update(|w, cx| {
        term.update(cx, |t, cx| t.service(None, w, cx));
    });
    main_ui.run_until_parked();
    cx.read(|cx| {
        let t = term.read(cx);
        assert!(!t.visible);
        assert!(t.window_handle().is_none());
    });

    // Reopen local shell in separate window, then close parent workspace window:
    // OpenWorkspaces counts only workspaces, and closing parent closes the terminal window too.
    main_ui.update(|w, cx| {
        term.update(cx, |t, cx| t.place(Dock::Window, w, cx));
    });
    main_ui.run_until_parked();
    assert!(cx.read(|cx| term.read(cx).window_handle().is_some()));
    assert_eq!(cx.read(Workspace::open_workspace_count), 1);

    main_ui.update(|w, cx| {
        ws.update(cx, |s, cx| s.command(toolbar::Command::CloseWindow, w, cx));
    });
    main_ui.run_until_parked();
    assert!(cx.read(|cx| term.read(cx).window_handle().is_none()));
}

#[gpui::test]
fn host_terminal_window_profile_and_idle_close_skip_confirmation(cx: &mut TestAppContext) {
    cx.dispatcher.allow_parking();
    cx.update(gpui_component::init);
    cx.update(install_menu);
    let home = tempfile::tempdir().unwrap();
    let mut view = None;
    let handle = cx.open_window(size(px(1024.), px(760.)), |w, cx| {
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |ws, cx| {
            ws.terminal.update(cx, |t, _| {
                t.preferences.profiles.push(
                    serde_json::from_value(serde_json::json!({
                        "name": "Windowed",
                        "shortcut": "ctrl-alt-7",
                        "layout": {"dock": "Window"},
                        "directory": home.path().canonicalize().unwrap(),
                        "shell": "/bin/sh",
                        "command": "exit 0",
                        "ssh": "",
                        "desktop": null
                    }))
                    .unwrap(),
                );
            });
            ws.navigate(0, w, cx);
        });
        view = Some(ws.clone());
        Root::new(ws, w, cx)
    });
    let term = cx.read(|cx| view.unwrap().read(cx).terminal.clone());
    let mut main_ui = VisualTestContext::from_window(handle.into(), cx);

    main_ui.simulate_keystrokes("ctrl-alt-7");
    main_ui.run_until_parked();
    let term_handle = cx
        .read(|cx| term.read(cx).window_handle())
        .expect("profile with Dock::Window should open separate window");
    let mut term_ui = VisualTestContext::from_window(term_handle.into(), cx);

    // Wait for `exit 0` shell to finish, then confirm close succeeds immediately without prompting.
    let start = Instant::now();
    while cx.read(|cx| term.read(cx).tabs.running_all() > 0) {
        assert!(start.elapsed() < Duration::from_secs(3));
        std::thread::sleep(Duration::from_millis(5));
    }
    let allow_close = term_ui.update(|w, cx| term.update(cx, |t, cx| t.should_close_window(w, cx)));
    assert!(allow_close);
    assert!(cx.read(|cx| term.read(cx).panel.is_none()));
    assert!(cx.read(|cx| !term.read(cx).visible));
}

#[gpui::test]
fn run_checkout_picker_explains_empty_filter_and_confirms_unremembered_checkout(
    cx: &mut TestAppContext,
) {
    cx.dispatcher.allow_parking();
    cx.update(gpui_component::init);
    cx.update(install_menu);
    let tmp = tempfile::tempdir().unwrap();
    let remembered = tmp.path().join("remembered");
    let unremembered = tmp.path().join("unremembered");
    std::fs::create_dir(&remembered).unwrap();
    std::fs::create_dir(&unremembered).unwrap();
    let remembered = remembered.canonicalize().unwrap();
    let unremembered = unremembered.canonicalize().unwrap();

    let mut view = None;
    let handle = cx.open_window(size(px(960.), px(760.)), |w, cx| {
        let ws = cx.new(|cx| Workspace::new(w, cx));
        ws.update(cx, |ws, cx| {
            ws.terminal.update(cx, |t, _| {
                t.preferences.folders.push(local::Folder {
                    path: remembered.clone(),
                    space: None,
                });
            });
        });
        view = Some(ws.clone());
        Root::new(ws, w, cx)
    });
    let ws = view.unwrap();
    let term = cx.read(|cx| ws.read(cx).terminal.clone());
    let mut ui = VisualTestContext::from_window(handle.into(), cx);

    // Clicking "Open checkout in Terminal" for a run with no matching target
    // shows a clear run-specific explanation and a one-click reset button.
    let run_id = "01a2bdbc-4836-7c51-8c07-a7ea92ce1177";
    ui.update(|w, cx| {
        ws.update(cx, |ws, cx| {
            ws.terminal_picker(format!("run {run_id}"), w, cx);
        });
    });
    ui.run_until_parked();
    assert!(ui.debug_bounds("destination-run-empty").is_some());
    let clear_btn = ui
        .debug_bounds("clear-destination-filter")
        .expect("empty run filter should offer Show all destinations")
        .center();
    ui.simulate_click(clear_btn, Modifiers::default());
    ui.run_until_parked();
    assert!(ui.debug_bounds("destination-run-empty").is_none());
    cx.read(|cx| {
        assert!(!term.read(cx).choices(cx).is_empty());
    });

    // Picking a checkout outside remembered folders requires explicit
    // confirmation instead of silently spawning or failing with a dead end.
    ui.update(|w, cx| {
        term.update(cx, |t, cx| {
            t.pick(
                destinations::Choice::Checkout(run_id.into(), unremembered.clone()),
                w,
                cx,
            );
        });
    });
    ui.run_until_parked();
    assert!(cx.read(|cx| matches!(term.read(cx).panel, Some(Panel::Checkout(_)))));
    assert!(cx.read(|cx| term.read(cx).tabs.items().is_empty()));
    let confirm_btn = ui
        .debug_bounds("open-checkout-confirm")
        .expect("checkout confirmation button should be visible")
        .center();
    ui.simulate_click(confirm_btn, Modifiers::default());
    ui.run_until_parked();
    cx.read(|cx| {
        let t = term.read(cx);
        assert!(t.panel.is_none());
        assert!(t.error.is_none(), "unexpected error: {:?}", t.error);
        let tab = t.tabs.current().expect("checkout shell should open");
        assert_eq!(tab.launch.local().map(|h| &h.cwd), Some(&unremembered));
    });

    // Picking a checkout already inside a remembered folder opens immediately.
    let remembered_sub = remembered.join("sub");
    std::fs::create_dir(&remembered_sub).unwrap();
    ui.update(|w, cx| {
        term.update(cx, |t, cx| {
            t.pick(
                destinations::Choice::Checkout("run-remembered".into(), remembered_sub.clone()),
                w,
                cx,
            );
        });
    });
    ui.run_until_parked();
    cx.read(|cx| {
        let t = term.read(cx);
        assert!(t.panel.is_none());
        assert_eq!(t.tabs.items().len(), 2);
        assert_eq!(
            t.tabs.current().unwrap().launch.local().map(|h| &h.cwd),
            Some(&remembered_sub)
        );
    });

    // Picking a missing/remote checkout path reports a clear error.
    let missing = tmp.path().join("remote-only-run");
    ui.update(|w, cx| {
        term.update(cx, |t, cx| {
            t.pick(
                destinations::Choice::Checkout("run-remote".into(), missing),
                w,
                cx,
            );
        });
    });
    ui.run_until_parked();
    cx.read(|cx| {
        let err = term.read(cx).error.as_deref().unwrap_or_default();
        assert!(
            err.contains("isn’t available on this Mac"),
            "unexpected error: {err:?}"
        );
    });

    // Clicking Refresh while a `run <id>` filter is active keeps the filter
    // instead of wiping it.
    ui.update(|w, cx| {
        ws.update(cx, |ws, cx| {
            ws.terminal_picker(format!("run {run_id}"), w, cx);
        });
    });
    ui.run_until_parked();
    ui.update(|w, cx| {
        term.update(cx, |t, cx| t.act(TerminalAction::Picker, w, cx));
    });
    ui.run_until_parked();
    cx.read(|cx| {
        let Some(Panel::Edit { field, .. }) = &term.read(cx).panel else {
            panic!("picker should remain open after refresh");
        };
        assert_eq!(field.read(cx).value().trim(), format!("run {run_id}"));
    });
}
