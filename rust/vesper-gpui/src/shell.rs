mod character;
#[cfg(target_os = "macos")]
mod embed;
mod row;
mod session;
#[cfg(feature = "snapshots")]
mod smoke;
use crate::model::{self, History, NOTE, Page};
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
const SIDE: u32 = 0x232323;
const SURFACE: u32 = 0x262626;
const BORDER: u32 = 0x3a3a3a;
const TEXT: u32 = 0xe8e8e8;
const MUTED: u32 = 0xaaaaaa;

struct Tab {
    page: Page,
    editor: Entity<TextareaState>,
    scroll: ScrollHandle,
}

impl Tab {
    fn new(page: Page, note: bool, window: &mut Window, cx: &mut App) -> Self {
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
        Self {
            page,
            editor,
            scroll: ScrollHandle::new(),
        }
    }
}

pub struct Workspace {
    #[cfg(target_os = "macos")]
    embed: Option<embed::Embed>,
    session: Option<Session>,
    history: History,
    tabs: Vec<Tab>,
    inspector: bool,
    searching: bool,
    search: Entity<InputState>,
}

fn tool(id: &'static str, icon: IconName) -> Button {
    Button::new(id)
        .icon(icon)
        .ghost()
        .small()
        .accessibility_label(id)
        .tooltip(id)
}

impl Workspace {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Find a tab"));
        cx.observe(&search, |_, _, cx| cx.notify()).detach();
        let tabs = model::samples()
            .into_iter()
            .enumerate()
            .map(|(i, page)| Tab::new(page, i == NOTE, window, cx))
            .collect();
        Self {
            tabs,
            session: None,
            #[cfg(target_os = "macos")]
            embed: None,
            history: History::default(),
            search,
            inspector: false,
            searching: false,
        }
    }

    fn navigate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.history.visit(index);
        self.tabs[index]
            .editor
            .update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    fn tab(&self, index: usize, sidebar: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let active = self.history.current() == index;
        let title = self.tabs[index].page.title.clone();
        let name = if sidebar { "side" } else { "tab" };
        div()
            .id((name, index))
            .role(if sidebar { Role::Button } else { Role::Tab })
            .aria_label(title.clone())
            .aria_selected(active)
            .tab_index(0)
            .on_key_down(cx.listener(move |this, e: &KeyDownEvent, w, cx| {
                if matches!(e.keystroke.key.as_str(), "enter" | "space") {
                    this.navigate(index, w, cx);
                    cx.stop_propagation();
                }
            }))
            .flex()
            .items_center()
            .gap_2()
            .h(px(29.))
            .px_2()
            .rounded(px(7.))
            .when(!sidebar, |v| v.w(px(180.)).min_w(px(110.)))
            .when(sidebar, |v| v.w_full())
            .text_color(rgb(if active { TEXT } else { MUTED }))
            .when(active, |v| v.bg(rgb(BORDER)))
            .hover(|v| v.bg(rgb(0x414141)))
            .cursor_pointer()
            .child(if index == NOTE {
                IconName::BookOpen
            } else {
                IconName::Bot
            })
            .child(div().flex_1().truncate().child(title))
            .on_click(cx.listener(move |this, _, w, cx| this.navigate(index, w, cx)))
    }

    fn navbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .gap_1()
            .h(px(45.))
            .flex_shrink_0()
            .pl(px(if cfg!(target_os = "macos") { 82. } else { 10. }))
            .pr_3()
            .bg(rgb(SURFACE))
            .border_b_1()
            .border_color(rgb(0x303030))
            .child(
                tool("Back", IconName::ChevronLeft).on_click(cx.listener(|this, _, w, cx| {
                    this.history.step(true);
                    this.navigate(this.history.current(), w, cx);
                })),
            )
            .child(
                tool("Forward", IconName::ChevronRight).on_click(cx.listener(|this, _, w, cx| {
                    this.history.step(false);
                    this.navigate(this.history.current(), w, cx);
                })),
            )
            .child(
                div()
                    .id("tabs")
                    .role(Role::TabList)
                    .aria_label("Open tabs")
                    .tab_group()
                    .flex()
                    .min_w_0()
                    .gap(px(2.))
                    .overflow_x_scroll()
                    .children((0..self.tabs.len()).map(|i| self.tab(i, false, cx))),
            )
            .child(
                tool("New chat", IconName::Plus).on_click(cx.listener(|this, _, w, cx| {
                    this.tabs
                        .push(Tab::new(Page::chat("New chat"), false, w, cx));
                    this.navigate(this.tabs.len() - 1, w, cx);
                })),
            )
            .child(
                div()
                    .h_full()
                    .flex_1()
                    .on_mouse_down(MouseButton::Left, |_, w, _| w.start_window_move()),
            )
            .child(
                tool("Find a tab", IconName::Search).on_click(cx.listener(|this, _, w, cx| {
                    this.searching = !this.searching;
                    if this.searching {
                        this.search.update(cx, |s, cx| s.focus(w, cx));
                    }
                    cx.notify();
                })),
            )
            .child(
                tool("Inspector", IconName::PanelRight).on_click(cx.listener(|this, _, _, cx| {
                    this.inspector = !this.inspector;
                    cx.notify();
                })),
            )
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let query = if self.searching {
            self.search.read(cx).value().to_lowercase()
        } else {
            String::new()
        };
        div()
            .flex()
            .flex_col()
            .w(px(208.))
            .flex_shrink_0()
            .bg(rgb(SIDE))
            .border_r_1()
            .border_color(rgb(0x303030))
            .p_3()
            .gap_1()
            .child(
                div()
                    .px_2()
                    .py_2()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Vesper"),
            )
            .when(self.searching, |v| {
                v.child(Input::new(&self.search).aria_label("Find a tab"))
            })
            .child(
                div()
                    .id("sidebar")
                    .tab_group()
                    .flex_1()
                    .overflow_y_scroll()
                    .children(
                        self.tabs
                            .iter()
                            .enumerate()
                            .filter(|(_, t)| t.page.title.to_lowercase().contains(&query))
                            .map(|(i, _)| self.tab(i, true, cx)),
                    ),
            )
            .child(
                div()
                    .text_color(rgb(MUTED))
                    .text_xs()
                    .p_2()
                    .child(if self.session.is_some() {
                        "Local test server"
                    } else {
                        "Offline prototype"
                    }),
            )
    }

    fn chat(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let tab = &self.tabs[index];
        let session = self.session.as_ref().filter(|_| index == 0);
        let transcript = div()
            .id(("transcript", index))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&tab.scroll)
            .px_6()
            .py_4()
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
            .mx_5()
            .mb_4()
            .p_3()
            .rounded(px(14.))
            .bg(rgb(SURFACE))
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
                    .h(px(56.)),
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
                                .primary()
                                .icon(IconName::ArrowUp)
                                .accessibility_label(if session.is_some() {
                                    "Send message"
                                } else {
                                    "Add local message"
                                })
                                .disabled(
                                    session.is_some_and(|s| !s.ready() || s.proposal.is_some()),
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
            .child(composer)
    }
}

impl Render for Workspace {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let index = self.history.current();
        let tab = &self.tabs[index];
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
                    .h(px(40.))
                    .px_5()
                    .border_b_1()
                    .border_color(rgb(0x303030))
                    .child(div().text_color(rgb(MUTED)).child(
                        if index == 0 && self.session.is_some() {
                            "Desktop Lab"
                        } else {
                            "Vesper"
                        },
                    ))
                    .child(IconName::ChevronRight)
                    .child(div().truncate().child(tab.page.title.clone())),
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
        div()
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
                    .child(self.sidebar(cx))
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
            let editor = view.read(cx).tabs[0].editor.clone();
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
            let text = view.read(cx).tabs[0].editor.read(cx).value();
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
                view.read(cx).tabs[index]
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
}
