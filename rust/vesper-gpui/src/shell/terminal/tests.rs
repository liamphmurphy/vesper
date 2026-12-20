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
        assert!(
            !t.tabs
                .sessions
                .get(first)
                .unwrap()
                .inspect(vesper_terminal::text)
                .contains("42")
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
