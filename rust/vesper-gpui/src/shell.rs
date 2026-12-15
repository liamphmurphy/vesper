mod character;
mod toolbar;
use crate::navigation::Navigation;
pub use toolbar::install_menu;
#[cfg(target_os = "macos")]
mod embed;
mod row;
mod session;
mod sidebar;
#[cfg(feature = "snapshots")]
mod smoke;
use crate::model::{self, NOTE, Page};
use gpui::{prelude::*, *};
use gpui_component::{
    Disableable, IconName, Sizable,
    button::{Button, ButtonVariants},
    input::{Input, InputState, Textarea, TextareaState},
    text::TextView,
};
use session::Session;

// Dark macOS preset in vesper-client-shell/settings/palette_tokens.rs.
const BG: u32 = 0x1e1e1e;
const SIDE: u32 = 0x1d1d1d;
const SURFACE: u32 = 0x262626;
const BORDER: u32 = 0x424242;
const TEXT: u32 = 0xf1f1f3;
const MUTED: u32 = 0xb0b0b2;

struct Document {
    page: Page,
    editor: Entity<TextareaState>,
    scroll: ScrollHandle,
    saved: bool,
    unread: bool,
    session: Option<Session>,
    existing: Option<String>,
}

impl Document {
    fn new(page: Page, note: bool, window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let editor = cx.new(|cx| {
            let state = TextareaState::new(window, cx);
            if note {
                state
                    .rows(14)
                    .default_value("# Desktop notes\n\nTry typing here, then switch tabs.\n")
            } else {
                state.rows(2).placeholder("Message Judy…")
            }
        });
        cx.observe(&editor, |_, _, cx| cx.notify()).detach();
        Self {
            page,
            editor,
            scroll: ScrollHandle::new(),
            saved: false,
            unread: false,
            session: None,
            existing: None,
        }
    }
}

pub struct Workspace {
    #[cfg(target_os = "macos")]
    embed: Option<embed::Embed>,
    client: Option<crate::live::Client>,
    history_failed: bool,
    nav: Navigation,
    pages: Vec<Document>,
    strip: ScrollHandle,
    area: sidebar::Area,
    sidebar_open: bool,
    compact: bool,
    focus: FocusHandle,
    inspector: bool,
    searching: bool,
    search: Entity<InputState>,
}

fn tool(id: &'static str, icon: impl Into<gpui_component::Icon>) -> Button {
    Button::new(id)
        .icon(icon)
        .ghost()
        .w(px(32.))
        .h(px(32.))
        .accessibility_label(id)
        .tooltip(id)
}

impl Workspace {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Find a page"));
        cx.observe(&search, |_, _, cx| cx.notify()).detach();
        let pages = model::samples()
            .into_iter()
            .enumerate()
            .map(|(i, page)| Document::new(page, i == NOTE, window, cx))
            .collect();
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self {
            pages,
            client: None,
            history_failed: false,
            #[cfg(target_os = "macos")]
            embed: None,
            nav: Navigation::new(),
            strip: ScrollHandle::new(),
            area: sidebar::Area::Spaces,
            sidebar_open: true,
            compact: true,
            focus,
            search,
            inspector: false,
            searching: false,
        }
    }

    fn navigate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.nav.visit(index);
        self.focus_document(window, cx);
    }

    fn focus_document(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.strip.scroll_to_item(self.nav.active());
        let index = self.nav.current();
        self.pages[index].unread = false;
        if self.pages[index].existing.is_some() && self.pages[index].session.is_none() {
            self.attach_chat(index, window, cx);
        }
        self.pages[index]
            .editor
            .update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    fn chat(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let tab = &self.pages[index];
        let session = tab.session.as_ref();
        let transcript = div()
            .id(("transcript", index))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&tab.scroll)
            .px_6()
            .pt(px(60.))
            .pb_4()
            .children(
                tab.page
                    .messages
                    .iter()
                    .enumerate()
                    .map(|(i, m)| row::message(i, &m.author, &m.body, false)),
            )
            .when_some(session, |v, live| {
                let intro = div()
                    .mt_5()
                    .child(
                        div()
                            .text_xl()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Chat with Nova"),
                    )
                    .child(div().mt_2().text_color(rgb(MUTED)).child(
                        "Try persona: Atlas to review a new persona in this temporary space.",
                    ));
                let author = live.proposal.as_ref().map_or("Nova", |p| p.name.as_str());
                v.when(tab.page.messages.is_empty(), |v| v.child(intro))
                    .when_some(live.partial.as_ref(), |v, text| {
                        v.child(row::message(tab.page.messages.len(), author, text, true))
                    })
            });
        #[cfg(target_os = "macos")]
        let transcript = transcript
            .when_some(self.embed.as_ref().filter(|_| index == 0), |v, app| {
                v.child(div().mb_4().w_full().h(px(280.)).child(app.view.clone()))
            });
        let controls = div().flex().items_center().gap_2();
        #[cfg(target_os = "macos")]
        let controls = controls.when(index == 0, |row| row.child(self.app_toggle(cx)));
        let editor = tab.editor.clone();
        let composer = div()
            .debug_selector(|| "composer".into())
            .on_drop(move |paths: &ExternalPaths, w, cx| {
                // Names only. A dropped file is never opened or uploaded.
                let names = paths
                    .paths()
                    .iter()
                    .filter_map(|p| p.file_name())
                    .map(|n| n.to_string_lossy())
                    .collect::<Vec<_>>()
                    .join(", ");
                if !names.is_empty() {
                    editor.update(cx, |s, cx| {
                        s.insert(names, w, cx);
                        s.focus(w, cx);
                    });
                }
            })
            .w_full()
            .max_w(px(768.))
            .mb_5()
            .p_3()
            .rounded(px(16.))
            .shadow_md()
            .bg(rgb(0x2c2c2c))
            .border_1()
            .border_color(rgb(BORDER))
            .child(
                Textarea::new(&tab.editor)
                    .aria_label(if session.is_some() {
                        "Message Nova"
                    } else {
                        "Message Judy"
                    })
                    .appearance(false)
                    .h(px(50.)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_xs().text_color(rgb(MUTED)).child(
                        session.map_or("Local draft · no server connected", Session::status),
                    ))
                    .child(
                        controls.child(
                            Button::new("send")
                                .rounded(px(18.))
                                .with_size(px(36.))
                                .primary()
                                .icon(IconName::ArrowUp)
                                .accessibility_label(if session.is_some() {
                                    "Send message"
                                } else {
                                    "Add local message"
                                })
                                .disabled(
                                    tab.editor.read(cx).value().trim().is_empty()
                                        || session
                                            .is_some_and(|s| !s.ready() || s.proposal.is_some()),
                                )
                                .on_click(cx.listener(|this, _, w, cx| this.send(w, cx))),
                        ),
                    ),
            );
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(transcript)
            .when_some(session, |v, s| {
                v.when_some(s.proposal.as_ref(), |v, p| v.child(self.approval(s, p, cx)))
            })
            .child(div().flex().justify_center().px_6().child(composer))
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let index = self.nav.current();
        let tab = &self.pages[index];
        let narrow = window.viewport_size().width < px(820.) || self.inspector;
        let main = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(43.))
                    .flex_shrink_0()
                    .px_4()
                    .border_b_1()
                    .border_color(rgb(0x303030))
                    .when(!narrow, |v| {
                        v.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .px_2()
                                .py(px(3.))
                                .rounded_full()
                                .bg(rgb(SURFACE))
                                .border_1()
                                .border_color(rgb(BORDER))
                                .text_size(px(12.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(div().size(px(7.)).rounded_full().bg(rgb(0x589efa)))
                                .child(if tab.session.is_some() || index == 0 {
                                    self.space()
                                } else {
                                    "Local"
                                }),
                        )
                        .child(gpui_component::Icon::new(IconName::ChevronRight).size(px(12.)))
                    })
                    .when(narrow, |v| {
                        v.child(
                            gpui_component::Icon::new(gpui_kit_assets::IconName::Layers)
                                .size(px(14.)),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(tab.page.title.clone()),
                    )
                    .child(
                        tool(
                            if tab.saved {
                                "Remove from saved pages"
                            } else {
                                "Save page for this session"
                            },
                            gpui_kit_assets::IconName::Bookmark,
                        )
                        .when(tab.saved, |v| v.text_color(rgb(0x4197ff)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.pages[index].saved = !this.pages[index].saved;
                            cx.notify();
                        })),
                    ),
            )
            .when(index == NOTE, |v| {
                v.child(
                    div().p_5().child(
                        Textarea::new(&tab.editor)
                            .aria_label("Knowledge note")
                            .h(px(300.)),
                    ),
                )
            })
            .when(index != NOTE, |v| v.child(self.chat(index, cx)));
        self.commands(div().track_focus(&self.focus), cx)
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(BG))
            .text_color(rgb(TEXT))
            .text_size(px(13.))
            .child(self.navbar(cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .when(self.sidebar_open, |v| v.child(self.sidebar(cx)))
                    .child(main)
                    .when(self.inspector, |v| {
                        v.child(
                            div()
                                .w(px(180.))
                                .bg(rgb(SIDE))
                                .p_4()
                                .child(div().mb_3().child("Inspector"))
                                .child(if index == NOTE {
                                    "In-memory note".to_string()
                                } else {
                                    format!(
                                        "{} messages · {} code blocks",
                                        tab.page.messages.len(),
                                        tab.page.code_blocks()
                                    )
                                }),
                        )
                    }),
            )
    }
}

#[cfg(all(test, feature = "snapshots"))]
mod tests {
    use super::{NOTE, Workspace};
    use gpui::{AppContext, TestAppContext, px, size};
    use gpui_component::Root;

    #[gpui::test]
    fn composer_handles_marked_text_drops_and_accessibility(cx: &mut TestAppContext) {
        use gpui::{EntityInputHandler, ExternalPaths, FileDropEvent, VisualTestContext};
        cx.update(gpui_component::init);
        let mut view = None;
        let handle = cx.open_window(size(px(760.), px(760.)), |w, cx| {
            let workspace = cx.new(|cx| Workspace::new(w, cx));
            view = Some(workspace.clone());
            Root::new(workspace, w, cx)
        });
        let view = view.unwrap();
        let mut visual = VisualTestContext::from_window(handle.into(), cx);
        visual.simulate_accessibility_activation();
        visual.update(|w, cx| {
            let tree = w.debug_a11y_tree_json().expect("accessibility tree");
            for label in [
                "Message Judy",
                "Add local message",
                "Knowledge",
                "Open tabs",
            ] {
                assert!(tree.contains(label), "Missing {label}");
            }
            let editor = view.read(cx).pages[0].editor.clone();
            editor.update(cx, |s, cx| {
                s.focus(w, cx);
                s.replace_and_mark_text_in_range(None, "にほん", Some(3..3), w, cx);
                assert_eq!(s.marked_text_range(w, cx), Some(0..3));
                s.replace_and_mark_text_in_range(None, "日本", Some(2..2), w, cx);
                s.unmark_text(w, cx);
                assert_eq!(s.marked_text_range(w, cx), None);
                assert_eq!(s.value().as_ref(), "日本");
            });
        });
        let position = visual.debug_bounds("composer").unwrap().center();
        let paths = ExternalPaths(
            [std::path::PathBuf::from("/private/notes.md")]
                .into_iter()
                .collect(),
        );
        visual.simulate_event(FileDropEvent::Entered { position, paths });
        visual.simulate_event(FileDropEvent::Pending { position });
        visual.simulate_event(FileDropEvent::Submit { position });
        visual.update(|_, cx| {
            let text = view.read(cx).pages[0].editor.read(cx).value();
            assert_eq!(text.as_ref(), "日本notes.md");
        });
    }

    #[gpui::test]
    fn switching_tabs_preserves_draft_and_focus(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let mut view = None;
        let handle = cx.open_window(size(px(760.), px(760.)), |window, cx| {
            let workspace = cx.new(|cx| Workspace::new(window, cx));
            view = Some(workspace.clone());
            Root::new(workspace, window, cx)
        });
        let view = view.unwrap();
        let visit = |index, cx: &mut TestAppContext| {
            handle
                .update(cx, |_, w, cx| {
                    view.update(cx, |v, cx| v.navigate(index, w, cx))
                })
                .unwrap();
            cx.run_until_parked();
        };
        let text = |index: usize, cx: &TestAppContext| {
            cx.read(|cx| {
                view.read(cx).pages[index]
                    .editor
                    .read(cx)
                    .value()
                    .to_string()
            })
        };
        visit(0, cx);
        cx.simulate_keystrokes(handle.into(), "d r a f t");
        assert_eq!(text(0, cx), "draft");
        visit(NOTE, cx);
        cx.simulate_keystrokes(handle.into(), "secondary-a n o t e");
        assert_eq!(text(NOTE, cx), "note");
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("München 🚀".into()));
        cx.simulate_keystrokes(handle.into(), "secondary-a secondary-v");
        assert_eq!(text(NOTE, cx), "München 🚀");
        cx.simulate_keystrokes(handle.into(), "secondary-z");
        assert_eq!(text(NOTE, cx), "note");
        visit(0, cx);
        cx.simulate_keystrokes(handle.into(), "s");
        assert_eq!(text(0, cx), "drafts");
    }

    #[gpui::test]
    fn window_shortcuts_work_from_the_editor_and_keep_the_original_draft(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        cx.update(super::install_menu);
        let mut view = None;
        let handle = cx.open_window(size(px(760.), px(720.)), |w, cx| {
            let workspace = cx.new(|cx| Workspace::new(w, cx));
            view = Some(workspace.clone());
            Root::new(workspace, w, cx)
        });
        let view = view.unwrap();
        let state = |cx: &TestAppContext| {
            cx.read(|cx| {
                let nav = &view.read(cx).nav;
                (nav.len(), nav.active(), nav.current())
            })
        };
        cx.simulate_keystrokes(handle.into(), "secondary-t");
        assert_eq!(state(cx), (3, 2, 2));
        cx.simulate_keystrokes(handle.into(), "a b secondary-1");
        assert_eq!(state(cx), (3, 0, 0));
        cx.simulate_keystrokes(handle.into(), "secondary-9 secondary-w");
        assert_eq!(state(cx), (2, 1, 1));
        cx.simulate_keystrokes(handle.into(), "secondary-alt-t c");
        assert_eq!(state(cx), (3, 2, 2));
        cx.read(|cx| {
            assert_eq!(
                view.read(cx).pages[2].editor.read(cx).value().as_ref(),
                "abc"
            )
        });
        cx.simulate_keystrokes(handle.into(), "secondary-shift-t");
        assert_eq!(state(cx), (4, 3, 2));
    }

    #[gpui::test]
    fn page_search_navigates_within_the_selected_tab(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        cx.update(super::install_menu);
        let mut view = None;
        let handle = cx.open_window(size(px(760.), px(720.)), |w, cx| {
            let workspace = cx.new(|cx| Workspace::new(w, cx));
            view = Some(workspace.clone());
            Root::new(workspace, w, cx)
        });
        let view = view.unwrap();
        let current = |cx: &TestAppContext| {
            cx.read(|cx| {
                let nav = &view.read(cx).nav;
                (nav.active(), nav.current())
            })
        };
        cx.simulate_keystrokes(handle.into(), "secondary-k k n o w enter");
        assert_eq!(current(cx), (0, NOTE));
        cx.simulate_keystrokes(handle.into(), "secondary-[");
        assert_eq!(current(cx), (0, 0));
        cx.simulate_keystrokes(handle.into(), "secondary-]");
        assert_eq!(current(cx), (0, NOTE));
        cx.simulate_keystrokes(handle.into(), "secondary-k escape");
        assert!(!cx.read(|cx| view.read(cx).searching));
    }

    #[gpui::test]
    fn tab_mouse_actions_and_overflow_keep_the_selected_tab_visible(cx: &mut TestAppContext) {
        use gpui::{MouseButton, VisualTestContext};
        cx.update(gpui_component::init);
        cx.update(super::install_menu);
        let mut view = None;
        let handle = cx.open_window(size(px(760.), px(720.)), |w, cx| {
            let workspace = cx.new(|cx| Workspace::new(w, cx));
            view = Some(workspace.clone());
            Root::new(workspace, w, cx)
        });
        let view = view.unwrap();
        let mut visual = VisualTestContext::from_window(handle.into(), cx);
        visual.run_until_parked();
        let target = visual.debug_bounds("tab-1").unwrap().center();
        visual.simulate_click(target, Default::default());
        visual.run_until_parked();
        assert_eq!(cx.read(|cx| view.read(cx).nav.current()), NOTE);
        visual.simulate_mouse_down(target, MouseButton::Middle, Default::default());
        visual.simulate_mouse_up(target, MouseButton::Middle, Default::default());
        visual.run_until_parked();
        assert_eq!(cx.read(|cx| view.read(cx).nav.len()), 1);
        for _ in 0..8 {
            visual.simulate_keystrokes("secondary-t");
            visual.run_until_parked();
        }
        let last = visual.debug_bounds("tab-8").unwrap();
        assert!(last.right() < px(700.), "last tab was clipped: {last:?}");
        visual.simulate_keystrokes("secondary-1");
        visual.run_until_parked();
        assert!(visual.debug_bounds("tab-0").unwrap().left() >= px(240.));
    }
}
