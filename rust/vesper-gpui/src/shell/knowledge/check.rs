//! A disposable account, test encryption key and temporary state root.
//! The second process uses the ordinary startup, restore and save paths.
use super::*;
use crate::desktop::{Login, Store};
use vesper_transport::{AuthConfig, Profile};

const SAMPLE: &str = "# Design review\n\nCompare the **desktop clients** during a normal writing session.\n\n## Before release\n\n- [x] Restore the open tabs\n- [ ] Review [[Release checklist#Release checklist|Test]]\n- [ ] Check keyboard shortcuts";
const HOME_DRAFT: &str = "Home draft — keep separate";
const DRAFT: &str = "Unsent draft — 日本語";
impl Workspace {
    pub(crate) fn knowledge_check(
        &mut self,
        port: u16,
        token: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let again = std::env::args().nth(3).unwrap() == "--relaunch";
        let login = Login {
            user: std::env::args().nth(5).unwrap(),
            profile: Profile {
                url: format!("http://127.0.0.1:{port}"),
                auth: AuthConfig::Cookie {
                    cookie_name: "vesper_session".into(),
                    token,
                },
                ..Default::default()
            },
        };
        let root = std::path::PathBuf::from(std::env::args().nth(4).unwrap());
        let store = Store::new(root, [47; 32]).unwrap();
        let mut initial = login.clone();
        if again {
            initial.profile.auth = AuthConfig::Cookie {
                cookie_name: "vesper_session".into(),
                token: "expired-fixture".into(),
            };
        }
        self.resume_desktop(Ok((store, Some(initial))), w, cx);
        let mut step = if again { 29 } else { 0 };
        let mut checked_search = false;
        let mut sidebar_step = 0;
        let mut media_step = 0;
        let mut since = 0;
        let mut original = String::new();
        let mut advance = move |ws: &mut Workspace,
                                w: &mut Window,
                                cx: &mut Context<Workspace>,
                                tick: u32| {
            let ticks = tick - since;

            assert_eq!(ws.account.error, None);
            assert_eq!(ws.desktop.warning, None);
            if step == 29 && ws.desktop.expired && !ws.account.loading {
                assert!(ws.client.is_none());
                ws.begin(login.profile.clone(), false, w, cx);
                println!("Expired session refused. Reauthorizing the same disposable account.");
                step = 30;
                return false;
            }
            if ws.client.is_none() || ws.knowledge.loading {
                return false;
            }
            let k = &ws.knowledge;
            let capture = |name: &str, w: &mut Window| {
                w.render_to_image()
                    .unwrap()
                    .save(format!("target/kn-{name}.png"))
                    .unwrap()
            };
            if step != 15 && step != 14 {
                assert_eq!(k.error, None, "step {step}");
            }
            match step {
                0 => {
                    let i = ws.nav.current();
                    assert_eq!(ws.pages[i].route, Some(Route::Home));
                    assert_eq!(ws.nav.len(), 1);
                    ws.pages[i]
                        .editor
                        .update(cx, |s, cx| s.set_value(HOME_DRAFT, w, cx));
                    ws.open_chat(w, cx);
                    let i = ws.nav.current();
                    assert!(i > SPACES && ws.pages[i].session.is_some());
                    ws.pages[i]
                        .editor
                        .update(cx, |s, cx| s.set_value(DRAFT, w, cx));
                    ws.nav.visit(NOTE);
                    ws.focus_document(w, cx);
                }
                1 => {
                    if ticks < 6 {
                        return false;
                    }
                    if !checked_search {
                        if !ws.check_global_search(w, cx) {
                            return false;
                        }
                        checked_search = true;
                        since = tick;
                        return false;
                    }
                    capture("home", w);
                    ws.go_note(Destination::AllNotes, w, cx);
                }
                2 => {
                    if ticks < 5 {
                        return false;
                    }
                    capture("base", w);
                    ws.new_note("Design review".into(), "Projects".into(), w, cx);
                }
                3 => {
                    original = k.id.clone().unwrap();
                    ws.set_note_markdown(SAMPLE.into(), w, cx);
                }
                4 => {
                    if k.saving || k.dirty || body(&k.page) != SAMPLE || ticks < 9 {
                        return false;
                    }
                    capture("page", w);
                    k.editor.update(cx, |s, cx| s.set_selected_range(2..8, cx));
                    ws.note_tool(editor::toolbar::Tool::Wrap("**"), w, cx);
                    assert!(
                        ws.knowledge
                            .editor
                            .read(cx)
                            .value()
                            .starts_with("# **Design** review")
                    );
                }
                5 => {
                    ws.note_tool(editor::toolbar::Tool::Undo, w, cx);
                }
                6 => {
                    assert_eq!(k.editor.read(cx).value().as_ref(), SAMPLE);
                    ws.note_tool(editor::toolbar::Tool::View(editor::Mode::Preview), w, cx);
                }
                7 => {
                    if ticks < 3 {
                        return false;
                    }
                    capture("preview", w);
                    ws.note_tool(editor::toolbar::Tool::View(editor::Mode::Edit), w, cx);
                    ws.toggle_note_panel(w, cx);
                }
                8 => {
                    if ticks < 4 {
                        return false;
                    }
                    assert_eq!(ws.note_progress, 1.);
                    if sidebar_step < 2 {
                        if sidebar_step == 0 {
                            capture("inspector", w);
                        } else {
                            capture("sidebar-toggled", w);
                        }
                        let generation = k.generation;
                        let width = ws.pane_width;
                        ws.toggle_sidebar(w, cx);
                        assert_eq!(ws.knowledge.generation, generation);
                        assert!(!ws.knowledge.loading);
                        assert_eq!(ws.pane_width, width);
                        sidebar_step += 1;
                        since = tick;
                        return false;
                    }
                    ws.toggle_note_panel(w, cx);
                    ws.hub_open("/knowledge/graph", w, cx);
                    assert!(ws.knowledge.graph_open);
                }
                9 => {
                    if ticks < 6 {
                        return false;
                    }
                    capture("graph", w);
                    ws.hub_open("/knowledge/connect", w, cx);
                    assert!(ws.knowledge.graph_open);
                    ws.leave_graph(w, cx);
                    let pos = SAMPLE.find("[[Release").unwrap() + 5;
                    ws.knowledge.editor.update(cx, |s, cx| {
                        s.focus(w, cx);
                        s.set_selected_range(pos..pos, cx);
                    });
                    w.on_next_frame(|w, cx| {
                        w.dispatch_keystroke(
                            Keystroke::parse(if cfg!(target_os = "macos") {
                                "cmd-enter"
                            } else {
                                "ctrl-enter"
                            })
                            .unwrap(),
                            cx,
                        );
                    });
                    w.refresh();
                }
                10 => {
                    if k.page["title"] != "Release checklist" {
                        return false;
                    }
                    let editor = k.editor.read(cx);
                    assert_eq!(
                        &editor.value()[editor.selected_range()],
                        "Release checklist"
                    );
                    ws.nav.close(ws.nav.active(), || unreachable!());
                    ws.focus_document(w, cx);
                    assert_eq!(ws.knowledge.id.as_ref(), Some(&original));
                    assert_eq!(ws.knowledge.editor.read(cx).value().as_ref(), SAMPLE);
                }
                11 => {
                    assert_eq!(k.id.as_ref(), Some(&original));
                    ws.set_note_markdown(format!("{SAMPLE}\n\nEarly edit"), w, cx);
                    ws.save_note(w, cx);
                    ws.set_note_markdown(format!("{SAMPLE}\n\nLater edit"), w, cx);
                }
                12 => {
                    if k.dirty || k.saving || !body(&k.page).ends_with("Later edit") {
                        return false;
                    }
                    k.editor.update(cx, |s, cx| s.set_selected_range(0..0, cx));
                    ws.drop_note_files(
                        vec![
                            "target/hub-sample.png".into(),
                            "target/review.pdf".into(),
                            "README.md".into(),
                        ],
                        w,
                        cx,
                    );
                }
                13 => {
                    if k.dirty || k.saving || !body(&k.page).contains("README") {
                        return false;
                    }
                    if ticks < 5 {
                        return false;
                    }
                    if media_step < 6 {
                        match media_step {
                            0 => {
                                capture("attachment", w);
                                k.editor.update(cx, |s, cx| {
                                    s.set_selected_range(0..0, cx);
                                    s.set_scroll_offset(point(px(0.), px(0.)), cx);
                                });
                            }
                            1 => {
                                capture("inline", w);
                                if !ws.check_inline(1, true, w, cx) {
                                    return false;
                                }
                            }
                            2 => {
                                k.editor.update(cx, |s, cx| {
                                    s.set_scroll_offset(point(px(0.), px(-299.)), cx)
                                });
                            }
                            3 => {
                                capture("page-two", w);
                                if !ws.check_inline(2, false, w, cx) {
                                    return false;
                                }
                                ws.note_tool(
                                    editor::toolbar::Tool::View(editor::Mode::Preview),
                                    w,
                                    cx,
                                );
                            }
                            4 => {
                                capture("inline-preview", w);
                                ws.note_tool(
                                    editor::toolbar::Tool::View(editor::Mode::Split),
                                    w,
                                    cx,
                                );
                            }
                            _ => {
                                capture("inline-split", w);
                                ws.note_tool(
                                    editor::toolbar::Tool::View(editor::Mode::Edit),
                                    w,
                                    cx,
                                );
                            }
                        }
                        w.refresh();
                        cx.notify();
                        media_step += 1;
                        since = tick;
                        return false;
                    }
                    let patch =
                        write_body(&k.page, &format!("{}\n\nRemote addition", body(&k.page)))
                            .unwrap();
                    ws.desktop.offline = true;
                    ws.set_note_markdown("Local edit during disconnection".into(), w, cx);
                    ws.request(
                        Method::PUT,
                        format!("/api/v1/wiki/pages/{original}"),
                        Some(patch),
                        w,
                        cx,
                        |ws, r, w, cx| {
                            r.unwrap();
                            ws.desktop.offline = false;
                            ws.save_note(w, cx);
                        },
                    );
                }
                14 => {
                    if k.saving {
                        return false;
                    }
                }
                15 => {
                    let Some(remote) = k.conflict.as_ref() else {
                        return false;
                    };
                    if ticks < 3 {
                        return false;
                    }
                    assert_eq!(
                        k.editor.read(cx).value().as_ref(),
                        "Local edit during disconnection"
                    );
                    assert!(body(remote).ends_with("Remote addition"));
                    capture("conflict", w);
                    let remote = remote.clone();
                    let merged = format!("{}\n\nRecovered note", body(&remote));
                    ws.knowledge.page = remote;
                    ws.knowledge.conflict = None;
                    ws.set_note_markdown(merged, w, cx);
                    assert!(ws.flush_desktop(cx));
                    println!("Draft written before autosave. Closing first process.");
                    cx.quit();
                    return true;
                }
                30 => {
                    if k.saving || k.dirty || !body(&k.page).contains("Recovered note") {
                        return false;
                    }
                    assert_eq!(ws.nav.current(), NOTE);
                    assert_eq!(ws.nav.len(), 2);
                    assert!(ws.pages.iter().any(|d| d.route == Some(Route::Home)
                        && d.session.is_none()
                        && d.editor.read(cx).value().as_ref() == HOME_DRAFT));
                    assert!(ws.pages.iter().any(
                        |d| d.session.is_some() && d.editor.read(cx).value().as_ref() == DRAFT
                    ));
                    assert!(
                        k.page["body_md"]
                            .as_str()
                            .unwrap()
                            .contains("Remote addition")
                    );
                    capture("recovered", w);
                    if !k.panel {
                        ws.toggle_note_panel(w, cx);
                    }
                }
                31 => {
                    if ticks < 6 {
                        return false;
                    }
                    ws.check_versions(w, cx);
                }
                32 => {
                    if ticks < 5 || !ws.checked_comparison() {
                        return false;
                    }
                    capture("history", w);
                    ws.toggle_note_panel(w, cx);
                    ws.quick_switch(w, cx);
                }
                33 => {
                    if ticks < 3 {
                        return false;
                    }
                    capture("switcher", w);
                    println!(
                        "Restored account, tabs, Unicode draft, Markdown and conflict resolution."
                    );
                    cx.quit();
                    return true;
                }
                _ => unreachable!(),
            }
            println!("Knowledge check {step} passed.");
            step += 1;
            since = tick;
            false
        };
        cx.spawn_in(w, async move |this, cx| {
            for tick in 1..=310 {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(180))
                    .await;
                if this
                    .update_in(cx, |ws, w, cx| advance(ws, w, cx, tick))
                    .unwrap()
                {
                    return;
                }
            }
            panic!("Knowledge check timed out");
        })
        .detach()
    }
}

impl Workspace {
    pub(in crate::shell) fn linked_check(&self, w: &Window, cx: &mut Context<Self>) {
        let ids: Vec<_> = std::env::args().skip(4).collect();
        assert_eq!(ids.len(), 3);
        cx.spawn_in(w, async move |this, cx| {
            for (id, kind) in ids.into_iter().zip(["range", "chart", "base"]) {
                this.update_in(cx, |ws, w, cx| ws.open_note(id.clone(), w, cx))
                    .unwrap();
                let mut preview = false;
                let mut drawn = false;
                for _ in 0..140 {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(100))
                        .await;
                    let done = this
                        .update_in(cx, |ws, w, cx| {
                            assert_eq!(ws.knowledge.error, None);
                            if ws.knowledge.loading || ws.knowledge.id.as_ref() != Some(&id) {
                                return false;
                            }
                            if !preview {
                                ws.note_tool(
                                    editor::toolbar::Tool::View(editor::Mode::Preview),
                                    w,
                                    cx,
                                );
                                preview = true;
                                return false;
                            }
                            if !ws.linked_loaded() {
                                return false;
                            }
                            if !drawn {
                                drawn = true;
                                return false;
                            }
                            assert!(!ws.knowledge.dirty && !ws.knowledge.saving);
                            w.render_to_image()
                                .unwrap()
                                .save(format!("target/kn-linked-{kind}.png"))
                                .unwrap();
                            println!("Read-only {kind} preview rendered");
                            true
                        })
                        .unwrap();
                    if done {
                        break;
                    }
                }
                assert!(drawn, "Missing {kind} preview");
            }
            cx.update(|_, cx| cx.quit()).unwrap();
        })
        .detach();
    }
}
