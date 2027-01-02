#[cfg(test)]
use core::prelude::v1::test;
mod account;
mod actions;
mod activity;
mod asides;
mod bubble;
mod character;
mod composer;
mod dock_chat;
mod features;
mod guidelines;
mod harness;
mod history;
pub mod host;
mod hub;
mod intake;
#[cfg(target_os = "linux")]
pub mod linux;
use hub::Route;
mod inspector;
mod interruptions;
mod knowledge;
mod media;
mod permissions;
mod placement;
mod prompt;
pub(crate) use prompt::install as install_prompts;
mod proposals;
mod reply_actions;
mod research;
mod restore;
mod results;
mod rich;
mod spaces;
mod stream;
mod transcript;
mod viewer;
mod voice;
const SPACES: usize = 2;
use serde_json::Value;
mod panes;
mod plan_turns;
mod terminal;
mod toolbar;
use crate::navigation::Navigation;
pub use toolbar::install_menu;
#[cfg(target_os = "macos")]
mod embed;
#[cfg(target_os = "linux")]
#[path = "shell/linux_preview.rs"]
mod embed;
mod inline;
mod outgoing;
mod palette;
mod row;
#[cfg(feature = "snapshots")]
mod scroll_bench;
mod search;
mod session;
mod sidebar;
#[cfg(feature = "snapshots")]
mod smoke;
mod style;
use crate::model::{self, NOTE, Page};
use gpui::{prelude::*, *};
use gpui_component::{
    Disableable, IconName, Sizable,
    button::{Button, ButtonVariants},
    input::{Input, InputState, Textarea, TextareaState},
    text::TextView,
};
use palette::rgb;
use session::Session;

// Dusk roles. The palette resolves these at paint time.
pub(crate) use palette::init_theme;
const BG: u32 = 0x14141c;
const SIDE: u32 = 0x101017;
const SURFACE: u32 = 0x1c1c27;
const BORDER: u32 = 0x343441;
const TEXT: u32 = 0xf0eff7;
const MUTED: u32 = 0xb3b2c5;

struct Document {
    page: Page,
    route: Option<Route>,
    editor: Entity<TextareaState>,
    scroll: history::History,
    saved: bool,
    last_activity: Option<jiff::Timestamp>,
    unread: bool,
    // The server's view, for chats with no live session here.
    running: bool,
    read_seq: u64,
    /// The chat and time this tab last asked the server to warm its session.
    warmed: Option<(String, std::time::Instant)>,
    resume_reply: Option<String>,
    session: Option<Session>,
    existing: Option<String>,
    // Companion sessions share the real transcript without becoming sidebar chats.
    dock_only: bool,
    inspector_open: bool,
    dock_send: Option<String>,
    space_id: Option<String>,
    persona: Option<String>,
    fallback_persona: Option<String>,
    pasting: usize,
    current_harness: Option<String>,
    current_model: Option<String>,
    current_repo: Option<String>,
    options: crate::live::Choices,
    ctx_picker: composer::ContextPicker,
    starters: composer::start::Starters,
    outgoing: Option<outgoing::Outgoing>,
    pending_command: Option<(String, String)>,
    editing: bool,
    items: Vec<vesper_app_core::ChatMessageItem>,
    meta: Vec<Value>,
    more: bool,
    review: inspector::Review,
    results: results::Results,
    card_states: rich::CardStates,
    activity: activity::Activity,
    permissions: permissions::Permissions,
    proposals: proposals::Cards,
    notice: Option<String>,
    archived: bool,
    deleted: bool,
    extra: Value,
    pushes: Vec<Value>,
    jobs: Vec<Value>,
    canvases: Vec<Value>,
    execution: Value,
    mode: composer::Mode,
    followups: Vec<Value>,
    interruptions: interruptions::Interruptions,
    dismissed: bool,
    jump: Option<String>,
    loading_more: bool,
    name: Entity<InputState>,
    generation: u64,
    mutating: bool,
    prompt: Option<actions::Prompt>,
    feedback: reply_actions::Feedback,
    open_turn_details: std::collections::HashSet<String>,
    /// The chat's asides and threads (`GET …/asides`), newest state from the server.
    asides: Vec<Value>,
    /// Replies whose folded asides are shown in full.
    open_asides: std::collections::HashSet<String>,
    aside_cache: asides::Cache,
    stream: stream::StreamState,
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
                state.auto_grow(1, 7).placeholder("Message Judy…")
            }
        });
        cx.observe(&editor, |_, _, cx| cx.notify()).detach();
        Self {
            page,
            route: None,
            editor,
            scroll: history::History::new(),
            saved: false,
            last_activity: None,
            unread: false,
            running: false,
            read_seq: 0,
            warmed: None,
            resume_reply: None,
            session: None,
            existing: None,
            dock_only: false,
            inspector_open: false,
            dock_send: None,
            space_id: None,
            persona: None,
            fallback_persona: None,
            pasting: 0,
            current_harness: None,
            current_model: None,
            current_repo: None,
            options: Default::default(),
            ctx_picker: Default::default(),
            outgoing: None,
            starters: Default::default(),
            pending_command: None,
            editing: false,
            items: vec![],
            meta: vec![],
            more: false,
            review: Default::default(),
            results: Default::default(),
            card_states: Default::default(),
            activity: Default::default(),
            permissions: Default::default(),
            proposals: Default::default(),
            notice: None,
            archived: false,
            deleted: false,
            extra: Value::Null,
            pushes: vec![],
            jobs: vec![],
            canvases: vec![],
            execution: Value::Null,
            mode: composer::Mode::Queue,
            followups: vec![],
            interruptions: Default::default(),
            dismissed: false,
            jump: None,
            loading_more: false,
            name: cx.new(|cx| InputState::new(window, cx)),
            generation: 0,
            mutating: false,
            prompt: None,
            open_turn_details: Default::default(),
            asides: vec![],
            open_asides: Default::default(),
            aside_cache: Default::default(),
            feedback: Default::default(),
            stream: Default::default(),
        }
    }
}

pub struct Workspace {
    #[cfg(target_os = "macos")]
    embed: Option<embed::Embed>,
    client: Option<crate::live::Client>,
    history_failed: bool,
    account: account::Account,
    desktop: restore::Desktop,
    // One local session registry per window. Page switches and restore
    // snapshots never own a PTY or its contents.
    terminal: Entity<terminal::Terminal>,
    _terminal_keys: Subscription,
    hub: hub::Hub,
    knowledge: knowledge::Knowledge,
    keyboard_tab: Option<bool>,
    note_slot: u64,
    parked_notes: std::collections::HashMap<u64, knowledge::Knowledge>,
    restored_notes: std::collections::HashMap<u64, knowledge::Recovery>,
    voice: voice::Voice,
    media: media::Media,
    space_view: spaces::Spaces,
    spaces: Vec<vesper_app_core::SpaceSummary>,
    interface_scale: f32,
    personas: Vec<vesper_app_core::PersonaSummary>,
    hidden_personas: std::collections::HashSet<String>,
    stream_enabled_personas: std::collections::HashSet<String>,
    default_persona: Option<String>,
    portraits: std::collections::HashMap<String, Value>,
    personal_chat: Option<usize>,
    repos: Vec<vesper_app_core::RepositorySummary>,
    models: Value,
    /// Optional features this workspace turned off, kept out of navigation.
    features: features::Features,
    usage: harness::Usage,
    paging: bool,
    recent: account::Recent,
    archive_view: bool,
    archive_offset: usize,
    offset: usize,
    nav: Navigation,
    split: Option<panes::Split>,
    pages: Vec<Document>,
    strip: ScrollHandle,
    area: sidebar::Area,
    sidebar_open: bool,
    overlay_sidebar: bool,
    side_slide: style::Slide,
    inspector_slide: style::Slide,
    note_slide: style::Slide,
    doc_inspector_slide: style::Slide,
    doc_inspector_open: bool,
    doc_chat: dock_chat::DockChatState,
    standalone_pdf_open: bool,
    pane_width: f32,
    pane_height: f32,
    note_progress: f32,
    compact: bool,
    focus: FocusHandle,
    cancel_focus: FocusHandle,
    before_confirmation: Option<FocusHandle>,
    /// A window prompt is open this frame. Native subviews would paint over it.
    prompting: bool,
    inspector: bool,
    inspector_close: FocusHandle,
    /// The Work pane's step inspector, for its arrow keys and Escape.
    work_focus: FocusHandle,
    inspector_origin: Option<FocusHandle>,
    model_picker: Option<usize>,
    models_refreshing: bool,
    models_refresh_error: Option<&'static str>,
    palette: Option<toolbar::palette::Palette>,
    searching: bool,
    search: Entity<InputState>,
    excerpt: Option<(usize, String, String, Point<Pixels>)>,
    matches: search::Search,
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
        Self::register_workspace(cx);
        let owner = cx.weak_entity();
        let terminal = cx.new(|cx| terminal::Terminal::new(owner.clone(), window, cx));
        let handle = window.window_handle();
        let terminal_keys = cx.intercept_keystrokes(move |e, w, cx| {
            if w.window_handle() == handle {
                let _ = owner.update(cx, |ws, cx| ws.terminal_key(&e.keystroke, w, cx));
            }
        });
        cx.subscribe(&terminal, |_, _, _: &terminal::LayoutChanged, cx| {
            cx.notify()
        })
        .detach();
        let owned_terminal = terminal.clone();
        cx.on_release(move |_, cx| {
            owned_terminal.update(cx, |t, cx| t.close_window_async(cx));
        })
        .detach();
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search spaces"));
        cx.observe(&search, |_, _, cx| cx.notify()).detach();
        let pages = if host::managed()
            || cfg!(all(
                target_os = "linux",
                not(any(test, feature = "snapshots"))
            )) {
            vec![Page::chat("New chat"), Page::chat("Knowledge")]
        } else {
            model::samples()
        }
        .into_iter()
        .chain([Page::chat("Spaces")])
        .enumerate()
        .map(|(i, page)| Document::new(page, i == NOTE, window, cx))
        .collect();
        cx.observe_window_activation(window, |view, w, cx| {
            if w.is_window_active() {
                let i = view.nav.current();
                view.mark_read(i, w, cx);
                if view.client.is_some()
                    && view.pages[i].existing.is_some()
                    && let Some(s) = view.pages[i]
                        .session
                        .as_mut()
                        .filter(|s| s.ready() && s.error.is_none())
                {
                    s.submit(crate::live::Intent::Refresh);
                }
            }
        })
        .detach();
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self {
            pages,
            client: None,
            history_failed: false,
            account: account::Account::new(window, cx),
            desktop: Default::default(),
            terminal,
            _terminal_keys: terminal_keys,
            hub: hub::Hub::new(window, cx),
            knowledge: knowledge::Knowledge::new(window, cx),
            keyboard_tab: None,
            note_slot: 0,
            parked_notes: Default::default(),
            restored_notes: Default::default(),
            voice: Default::default(),
            media: Default::default(),
            space_view: spaces::Spaces::new(window, cx),
            spaces: vec![],
            interface_scale: 1.,
            personas: vec![],
            hidden_personas: Default::default(),
            stream_enabled_personas: Default::default(),
            default_persona: None,
            portraits: Default::default(),
            personal_chat: None,
            repos: vec![],
            models: Value::Null,
            features: Default::default(),
            usage: Default::default(),
            paging: false,
            recent: Default::default(),
            archive_view: false,
            archive_offset: 0,
            offset: 0,
            #[cfg(target_os = "macos")]
            embed: None,
            nav: Navigation::new(),
            split: None,
            strip: ScrollHandle::new(),
            area: sidebar::Area::Spaces,
            sidebar_open: true,
            overlay_sidebar: false,
            compact: true,
            focus,
            cancel_focus: cx.focus_handle(),
            before_confirmation: None,
            prompting: false,
            search,
            excerpt: None,
            matches: Default::default(),
            inspector: false,
            inspector_close: cx.focus_handle(),
            work_focus: cx.focus_handle(),
            inspector_origin: None,
            model_picker: None,
            models_refreshing: false,
            models_refresh_error: None,
            palette: None,
            side_slide: Default::default(),
            inspector_slide: Default::default(),
            note_slide: Default::default(),
            doc_inspector_slide: Default::default(),
            doc_inspector_open: false,
            doc_chat: dock_chat::DockChatState::new(window, cx),
            standalone_pdf_open: false,
            pane_width: 0.,
            pane_height: 720.,
            note_progress: 0.,
            searching: false,
        }
    }

    // GPUI key actions carry modifiers independently from the mouse state.
    // Capture the disposition before a lookup crosses an async boundary.
    fn with_tab_modifier(&mut self, modified: bool, action: impl FnOnce(&mut Self)) {
        let previous = self.keyboard_tab.replace(modified);
        action(self);
        self.keyboard_tab = previous;
    }

    fn wants_tab(&self, window: &Window, cx: &App) -> bool {
        self.keyboard_tab
            .unwrap_or_else(|| window.modifiers().secondary(cx))
    }

    fn navigate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.navigate_to(index, self.wants_tab(window, cx), window, cx)
    }
    fn navigate_to(
        &mut self,
        index: usize,
        new_tab: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if new_tab {
            self.nav.open(index);
        } else {
            self.nav.visit(index);
        }
        self.focus_document(window, cx);
    }

    fn focus_document(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.route() != Some(Route::Settings) {
            self.leave_settings();
        }
        self.close_custom_app();
        self.overlay_sidebar = false;
        self.model_picker = None;
        self.palette = None;
        self.inspector_origin = None;
        self.stop_playback();
        self.pause_library();
        self.detach_console();
        self.sync_split();
        self.strip.scroll_to_item(self.nav.active());
        let index = self.nav.current();
        if index == SPACES {
            self.focus_space(window, cx);
            self.refresh_overview(window, cx);
        }
        if let Some(route) = self.pages[index].route {
            self.focus_target(route);
            self.enter_route(route, window, cx);
            return;
        }
        if index != NOTE && !self.account.demo && self.pages[index].space_id.is_some() {
            self.area = sidebar::Area::Spaces;
        } else if matches!(self.area, sidebar::Area::Home | sidebar::Area::Library)
            || (self.area == sidebar::Area::Knowledge && index != NOTE)
            || (self.area == sidebar::Area::Spaces && index != SPACES && !self.account.demo)
        {
            self.area = if index == SPACES {
                sidebar::Area::Spaces
            } else {
                sidebar::Area::Chats
            };
        }
        if !self.searching {
            let label = if self.area == sidebar::Area::Spaces {
                "Search spaces"
            } else if self.area == sidebar::Area::Chats {
                "Search chats"
            } else {
                "Find a page"
            };
            self.search
                .update(cx, |s, cx| s.set_placeholder(label, window, cx));
        }
        self.pages[index].unread = false;
        self.mark_read(index, window, cx);
        if index == NOTE && self.client.is_some() {
            self.switch_note_tab(window, cx);
            self.enter_knowledge(window, cx);
            return;
        }
        if index == SPACES {
            self.ensure_space_draft(window, cx);
            window.focus(&self.focus, cx);
            cx.notify();
            return;
        }
        self.pages[index].dock_only = false;
        if index != NOTE {
            self.refresh_starters(index, window, cx);
        }
        self.inspector = self.pages[index].inspector_open;
        if self.personal_destination(index) {
            self.personal_chat = Some(index);
        }
        if self.inspector && index != NOTE {
            self.refresh_inspector(index, window, cx);
        }
        if self.pages[index].existing.is_some() && self.pages[index].session.is_none() {
            self.attach_chat(index, window, cx);
        } else if self.pages[index].existing.is_some() {
            self.sync_cards(index, window, cx);
        }
        if self.pages[index].is_stream() {
            self.refresh_stream_data(index, window, cx);
        }
        self.pages[index]
            .editor
            .update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    fn chat(&self, index: usize, small: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let tab = &self.pages[index];
        if tab.start_screen() && !tab.is_stream() {
            return self.chat_start(index, small, cx);
        }
        let stream = tab.is_stream();
        let main = div()
            .min_w_0()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .when(stream, |v| v.child(self.stream_header(index, small, cx)))
            .when(stream && tab.stream_empty_arrival(), |v| {
                v.child(self.stream_empty_state(index, small, cx))
            })
            .when(!stream || !tab.stream_empty_arrival(), |v| {
                v.when(stream, |v| {
                    v.children(self.stream_timeline_pills(index, cx))
                })
                .child(self.history(index, cx))
            })
            .when_some(tab.session.as_ref(), |v, s| {
                v.when_some(s.proposal.as_ref(), |v, p| v.child(self.approval(s, p, cx)))
            })
            .child(self.permission_cards(index, cx))
            .child(self.live_voice_bar(index, cx))
            .child(self.rail(index, cx))
            .when(!tab.deleted, |v| v.child(self.composer(index, small, cx)));
        if stream && tab.stream.drawer_open {
            div()
                .min_w_0()
                .flex()
                .flex_1()
                .min_h_0()
                .child(main)
                .child(self.stream_drawer(index, small, cx))
        } else {
            main
        }
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.prompting = window.has_active_prompt();
        if host::managed() && self.client.is_none() {
            return self
                .commands(div().track_focus(&self.focus), cx)
                .on_key_down(cx.listener(Self::study_key))
                .size_full()
                .bg(rgb(BG))
                .text_color(rgb(TEXT))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_3()
                .child(div().text_xl().child("Vesper"))
                .child(self.desktop_status(cx))
                .when_some(self.account.error, |d, e| d.child(e))
                .when(self.desktop.host_error, |d| {
                    d.child(
                        Button::new("logs")
                            .ghost()
                            .label("Open logs")
                            .on_click(cx.listener(|_, _, _, cx| host::send("logs", cx))),
                    )
                });
        }
        if let Some(stage) = self.library_fullscreen(cx) {
            return self
                .commands(div().track_focus(&self.focus), cx)
                .on_key_down(cx.listener(Self::library_key))
                .size_full()
                .flex()
                .flex_col()
                .bg(rgb(BG))
                .text_color(rgb(TEXT))
                .child(stage);
        }
        let still = self.hub.appearance.still || cx.reduce_motion();
        self.animate_app_inspector(still, window);
        let index = self.nav.current();
        let tab = &self.pages[index];
        let route = tab.route;
        let knowledge = index == NOTE && self.client.is_some();
        let split = self
            .split
            .filter(|v| !v.zoom && (v.vertical || window.viewport_size().width >= px(900.)));
        let side_by_side = split.is_some_and(|v| !v.vertical);
        let split_vertical = split.is_some_and(|v| v.vertical);
        let width = f32::from(window.viewport_size().width);
        let height = f32::from(window.viewport_size().height);
        let personal = self.personal_chat_view(index);
        let side_width = if route == Some(Route::Settings) {
            220.
        } else if width <= 1250. {
            196.
        } else {
            toolbar::SIDEBAR
        };
        let scale = f32::from(window.rem_size()) / 16.;
        self.interface_scale = scale;
        let side_width = side_width + (scale - 1.).max(0.) * 80.;
        let chat = route.is_none() && !matches!(index, NOTE | SPACES);
        // Personal chats keep the reading tools available even before a turn runs.
        let show_rail = chat
            && (personal
                || self.inspector
                || self.pages[index].review.has_selected_tool()
                || self.pages[index].activity.thread_has_real_work()
                || self.pages[index]
                    .pushes
                    .iter()
                    .any(|q| q["state"] == "pending"));
        let rail_width = if show_rail { inspector::RAIL_WIDTH } else { 0. };
        let enlarged = chat && self.inspector && self.pages[index].review.enlarged_capture();
        let base = if width <= 1250. { 386. } else { 431. };
        let right_width = (if enlarged {
            820_f32
        } else {
            base + (scale - 1.).max(0.) * 130.
        })
        .min(width)
            - rail_width;
        let floating = width <= 874.
            || enlarged
            || (chat && self.inspector && width - right_width - side_width < 390.);
        let overlay = self.sidebar_overlays(width);
        let show_side = if overlay {
            self.overlay_sidebar
        } else {
            self.sidebar_open
        };
        let side = self.side_slide.frame(show_side, still, window);
        let right = self
            .inspector_slide
            .frame(chat && self.inspector, still || !chat, window);
        let doc_chat_allowed = self.has_outer_doc_chat_pane();
        let doc_right = self.doc_inspector_slide.frame(
            doc_chat_allowed && self.doc_inspector_open,
            still || !doc_chat_allowed,
            window,
        );
        let doc_right_width = 340.0_f32;
        let note_visible =
            knowledge || (self.client.is_some() && split.is_some_and(|s| s.other == NOTE));
        self.note_progress = self.note_slide.frame(
            note_visible && self.note_panel_visible(),
            still || !note_visible,
            window,
        );
        let space = if index == SPACES {
            self.space_view.id.clone()
        } else {
            tab.space_id.clone()
        };
        let chat_id = tab.existing.clone();
        if self.terminal.read(cx).catalog.space != space
            || self.terminal.read(cx).catalog.chat != chat_id
        {
            self.terminal.update(cx, |t, _| {
                t.catalog.space = space;
                t.catalog.chat = chat_id;
            });
        }
        let sheet_x = 8. + if overlay || side <= 0. { 8. } else { 0. } + 2.;
        let sheet_y = 8. + 2.;
        let available = (width
            - sheet_x
            - rail_width
            - (if overlay { 0. } else { side_width * side })
            - (if floating {
                0.
            } else {
                right_width * right + doc_right_width * doc_right
            }))
        .max(0.);
        let columns = if side_by_side { 2. } else { 1. };
        let (doc_width, doc_height) =
            self.terminal_space(available, (height - 48. - sheet_y).max(0.), columns, cx);
        self.pane_width = doc_width / columns;
        self.pane_height = (doc_height / if split_vertical { 2. } else { 1. }).max(240.);
        let narrow = self.pane_width < 580. || side_by_side;
        let main = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .when(!personal, |v| {
                v.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .h(px(46.))
                        .debug_selector(|| "document-subheader".into())
                        .flex_shrink_0()
                        .px_4()
                        .border_b_1()
                        .border_color(rgb(crate::shell::style::LINE))
                        .when(!narrow, |v| {
                            v.child(
                                div()
                                    .id("chat-breadcrumb")
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .px_1()
                                    .py(px(3.))
                                    .rounded(px(6.))
                                    .text_size(px(13.))
                                    .text_color(rgb(style::BLUE))
                                    .hover(|v| v.bg(rgb(style::HOVER)))
                                    .child(style::icon(
                                        gpui_kit_assets::IconName::Layers,
                                        style::BLUE,
                                        16.,
                                    ))
                                    .when_some(tab.space_id.clone(), |v, id| {
                                        v.cursor_pointer().on_click(cx.listener(
                                            move |this, _, w, cx| {
                                                this.show_spaces(Some(id.clone()), w, cx)
                                            },
                                        ))
                                    })
                                    .child(if tab.session.is_some() || index == 0 {
                                        self.space(index)
                                    } else {
                                        "Local".to_string()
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
                        .when(!matches!(index, NOTE | SPACES) && !tab.deleted, |v| {
                            v.children(self.permission_warning(index, cx))
                                .child(self.chat_info(index, narrow, cx))
                                .child(self.action_menu(index, cx))
                        })
                        .when(chat && !show_rail, |v| {
                            v.child(
                                tool("Open inspector", gpui_kit_assets::IconName::PanelRight)
                                    .debug_selector(|| "topbar-inspector-toggle".into())
                                    .on_click(cx.listener(move |this, _, w, cx| {
                                        this.show_work(index, w, cx);
                                    })),
                            )
                        })
                        .child(
                            tool(
                                if tab.saved {
                                    "Unpin from saved pages"
                                } else {
                                    "Pin to saved pages"
                                },
                                gpui_kit_assets::IconName::Bookmark,
                            )
                            .when(tab.saved, |v| v.text_color(rgb(crate::shell::style::BLUE)))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.pages[index].saved = !this.pages[index].saved;
                                    cx.notify();
                                },
                            )),
                        ),
                )
            })
            .when(index == NOTE, |v| {
                v.child(
                    div().p_5().child(
                        Textarea::new(&tab.editor)
                            .aria_label("Knowledge note")
                            .h(px(300.)),
                    ),
                )
            })
            .when(index != NOTE && index != SPACES && route.is_none(), |v| {
                v.child(self.chat(index, narrow, cx))
            });
        let active = div()
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .when(split.is_some(), |v| {
                v.border_2().border_color(rgb(style::BLUE))
            })
            .when_some(route, |v, r| v.child(self.hub_screen(r, cx)))
            .when(index == SPACES, |v| v.child(self.spaces_screen(narrow, cx)))
            .when(knowledge, |v| v.child(self.knowledge_screen(cx)))
            .when(route.is_none() && index != SPACES && !knowledge, |v| {
                v.child(main)
            });
        let workspace = if let Some(split) = split {
            let secondary = self.secondary_pane(split, cx);
            let root = div()
                .flex()
                .min_w_0()
                .min_h_0()
                .flex_1()
                .when(split.vertical, |e| e.flex_col());
            if split.reversed {
                root.child(secondary).child(active)
            } else {
                root.child(active).child(secondary)
            }
        } else {
            active
        };
        let shell = self
            .commands(div().track_focus(&self.focus), cx)
            .when(route == Some(Route::Reviews), |v| {
                v.on_key_down(cx.listener(Self::guide_key))
            })
            .when(
                route == Some(Route::Settings) && !self.recording_shortcut(),
                |v| v.on_key_down(cx.listener(Self::settings_key)),
            )
            .when(route == Some(Route::Library), |v| {
                v.on_key_down(cx.listener(Self::library_key))
            })
            .when(
                matches!(
                    route,
                    Some(Route::Page(
                        hub::Destination::Designs | hub::Destination::Canvases
                    ))
                ),
                |v| v.on_key_down(cx.listener(Self::presentation_key)),
            )
            .when(route == Some(Route::Mission), |v| {
                v.on_key_down(cx.listener(Self::mission_key))
            })
            .size_full()
            .flex()
            .flex_col()
            .bg(palette::atmosphere(self.hub.appearance.contrast).background())
            .text_color(rgb(TEXT))
            .text_size(px(13.))
            .map(|content| {
                let nav = self.navbar(
                    if overlay {
                        128.
                    } else {
                        128. + (side_width - 128.) * side
                    },
                    window.viewport_size(),
                    cx,
                );
                #[cfg(target_os = "linux")]
                if matches!(window.window_decorations(), Decorations::Client { .. }) {
                    let weak = cx.weak_entity();
                    return content.child(
                        gpui_component::TitleBar::new()
                            .h(px(52.))
                            .on_close_window(move |_, w, cx| {
                                if weak
                                    .update(cx, |s, cx| {
                                        s.recording_safe_to_close(cx) && s.flush_desktop(cx)
                                    })
                                    .unwrap_or(false)
                                {
                                    w.remove_window();
                                }
                            })
                            .child(div().flex_1().min_w_0().child(nav)),
                    );
                }
                content.child(nav)
            })
            .child(self.desktop_status(cx))
            .when(self.account.showing, |v| v.child(self.account_panel(cx)))
            .child({
                let atm = palette::atmosphere(self.hub.appearance.contrast);
                let sheet = div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .relative()
                    .mr(px(8.))
                    .mb(px(8.))
                    .when(overlay || side <= 0., |v| v.ml(px(8.)))
                    .rounded(px(12.))
                    .bg(rgb(BG))
                    .border_1()
                    .border_color(atm.sheet_rim())
                    .overflow_hidden()
                    .child(self.with_terminal(workspace, cx))
                    .when(doc_right > 0., |v| {
                        v.child(
                            style::sliding_pane(doc_right_width, doc_right)
                                .when(floating, |v| {
                                    v.absolute().right_0().top_0().occlude().shadow_xl()
                                })
                                .child(
                                    div()
                                        .w(px(doc_right_width))
                                        .h_full()
                                        .flex_shrink_0()
                                        .flex()
                                        .flex_col()
                                        .bg(rgb(SURFACE))
                                        .border_l_1()
                                        .border_color(rgb(style::LINE))
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .px_3()
                                                .h(px(42.))
                                                .flex_shrink_0()
                                                .border_b_1()
                                                .border_color(rgb(style::LINE))
                                                .child(
                                                    div()
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_xs()
                                                        .child("Companion Chat"),
                                                )
                                                .child(
                                                    tool("Close Companion Chat", IconName::Close)
                                                        .w(px(26.))
                                                        .h(px(26.))
                                                        .on_click(cx.listener(|ws, _, w, cx| {
                                                            ws.toggle_doc_inspector(w, cx)
                                                        })),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_h_0()
                                                .child(self.render_dock_chat(false, cx)),
                                        ),
                                ),
                        )
                    })
                    .when(right > 0., |v| {
                        v.child(
                            style::sliding_pane(right_width, right)
                                .when(floating, |v| {
                                    v.absolute()
                                        .right(px(rail_width))
                                        .top_0()
                                        .occlude()
                                        .shadow_xl()
                                })
                                .child(self.inspector_pane(right_width, cx)),
                        )
                    })
                    .when(show_rail, |v| v.child(self.inspector_rail(cx)));
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .when(!overlay && side > 0., |v| {
                        v.child(
                            style::sliding_pane(side_width, side)
                                .child(self.sidebar(side_width, false, cx)),
                        )
                    })
                    .child(sheet)
                    .when(overlay && side > 0., |v| {
                        v.child(
                            style::sliding_pane(side_width, side)
                                .absolute()
                                .top_0()
                                .left_0()
                                .shadow_xl()
                                .occlude()
                                .child(self.sidebar(side_width, true, cx)),
                        )
                    })
            })
            .when_some(self.palette.as_ref(), |d, p| {
                d.child(self.palette_view(p, window, cx))
            });
        if let Some(picker) = self.intake_view(cx) {
            div().relative().size_full().child(shell).child(picker)
        } else if let Some(sheet) = self.sheet_view(cx) {
            div().relative().size_full().child(shell).child(sheet)
        } else {
            let i = self.visible_chat();
            let modal = self
                .hub_confirmation(cx)
                .or_else(|| self.pages[i].prompt.map(|p| self.confirmation(i, p, cx)));
            if let Some(modal) = modal {
                if self.before_confirmation.is_none() {
                    self.before_confirmation =
                        Some(window.focused(cx).unwrap_or_else(|| self.focus.clone()));
                    window.focus(&self.cancel_focus, cx);
                }
                div()
                    .relative()
                    .size_full()
                    .child(shell)
                    .child(modal.capture_key_down(cx.listener(
                        move |s, e: &KeyDownEvent, _, cx| {
                            if e.keystroke.key == "escape" {
                                s.dismiss_confirmation(i, cx);
                                cx.stop_propagation()
                            }
                        },
                    )))
            } else {
                if let Some(focus) = self.before_confirmation.take() {
                    window.focus(&focus, cx);
                }
                shell
            }
        }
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
    fn new_chat_stays_in_the_chats_heading_and_opens_a_fresh_tab(cx: &mut TestAppContext) {
        use gpui::VisualTestContext;
        cx.update(gpui_component::init);
        let mut view = None;
        let handle = cx.open_window(size(px(760.), px(480.)), |w, cx| {
            let workspace = cx.new(|cx| Workspace::new(w, cx));
            view = Some(workspace.clone());
            Root::new(workspace, w, cx)
        });
        let view = view.unwrap();
        let mut visual = VisualTestContext::from_window(handle.into(), cx);
        visual.run_until_parked();
        assert!(visual.debug_bounds("sidebar-compose").is_none());
        visual.update(|_, cx| {
            view.update(cx, |v, cx| {
                v.area = super::sidebar::Area::Chats;
                cx.notify();
            })
        });
        visual.run_until_parked();
        let heading = visual.debug_bounds("sidebar-heading").unwrap();
        let compose = visual.debug_bounds("sidebar-compose").unwrap();
        assert!((compose.center().y - heading.center().y).abs() <= px(0.5));
        assert!((compose.right() - heading.right()).abs() <= px(0.5));
        let tabs = cx.read(|cx| view.read(cx).nav.len());
        visual.simulate_click(compose.center(), Default::default());
        visual.run_until_parked();
        cx.read(|cx| {
            let v = view.read(cx);
            assert_eq!(v.nav.len(), tabs + 1);
            assert!(v.pages[v.nav.current()].page.messages.is_empty());
        });
        assert_eq!(visual.debug_bounds("sidebar-compose"), Some(compose));
        visual.update(|_, cx| {
            view.update(cx, |v, cx| {
                v.searching = true;
                cx.notify();
            })
        });
        visual.run_until_parked();
        assert!(visual.debug_bounds("sidebar-compose").is_none());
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
        cx.simulate_keystrokes(handle.into(), "shift-enter a");
        assert_eq!(text(0, cx), "drafts\na");
        cx.simulate_keystrokes(handle.into(), "enter");
        assert_eq!(text(0, cx), "");
        cx.read(|cx| {
            assert_eq!(
                view.read(cx).pages[0].page.messages.last().unwrap().body,
                "drafts\na"
            )
        });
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
        assert_eq!(state(cx), (3, 2, 3));
        cx.simulate_keystrokes(handle.into(), "a b secondary-1");
        assert_eq!(state(cx), (3, 0, 0));
        cx.simulate_keystrokes(handle.into(), "secondary-9 secondary-w");
        assert_eq!(state(cx), (2, 1, 1));
        cx.simulate_keystrokes(handle.into(), "secondary-alt-t c");
        assert_eq!(state(cx), (3, 2, 3));
        cx.read(|cx| {
            assert_eq!(
                view.read(cx).pages[3].editor.read(cx).value().as_ref(),
                "abc"
            )
        });
        cx.simulate_keystrokes(handle.into(), "secondary-shift-t");
        assert_eq!(state(cx), (4, 3, 3));
    }

    #[gpui::test]
    fn split_keeps_separate_tab_histories_and_drafts(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        cx.update(super::install_menu);
        let mut view = None;
        let handle = cx.open_window(size(px(1340.), px(820.)), |w, cx| {
            let workspace = cx.new(|cx| Workspace::new(w, cx));
            view = Some(workspace.clone());
            Root::new(workspace, w, cx)
        });
        let view = view.unwrap();
        handle
            .update(cx, |_, w, cx| {
                view.update(cx, |s, cx| s.focus_document(w, cx))
            })
            .unwrap();
        cx.run_until_parked();
        cx.simulate_keystrokes(handle.into(), "a b c");
        cx.read(|cx| {
            assert_eq!(
                view.read(cx).pages[0].editor.read(cx).value().as_ref(),
                "abc"
            )
        });
        cx.simulate_keystrokes(
            handle.into(),
            if cfg!(target_os = "macos") {
                "secondary-d secondary-ctrl-l"
            } else {
                "secondary-d ctrl-alt-shift-l"
            },
        );
        cx.read(|cx| {
            let ws = view.read(cx);
            assert_eq!(ws.nav.current(), NOTE);
            assert!(ws.split.unwrap().reversed);
        });
        cx.simulate_keystrokes(
            handle.into(),
            if cfg!(target_os = "macos") {
                "secondary-ctrl-h secondary-ctrl-z"
            } else {
                "ctrl-alt-shift-h ctrl-alt-z"
            },
        );
        cx.read(|cx| {
            let ws = view.read(cx);
            assert!(ws.split.unwrap().zoom);
            assert_eq!(ws.nav.current(), 0);
            assert!(!ws.nav.can_step(true));
        });
        cx.simulate_keystrokes(handle.into(), "secondary-alt-w");
        cx.read(|cx| {
            let ws = view.read(cx);
            assert!(ws.split.is_none());
            assert_eq!(ws.nav.len(), 2);
            assert_eq!(ws.pages[0].editor.read(cx).value().as_ref(), "abc");
        });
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
        cx.simulate_keystrokes(handle.into(), "secondary-k r e p o r t s secondary-enter");
        assert_ne!(
            current(cx).0,
            0,
            "modified Return should preserve the source tab"
        );
        assert_eq!(cx.read(|cx| view.read(cx).nav.len()), 3);
        cx.simulate_keystrokes(handle.into(), "secondary-w secondary-1");
        assert_eq!(current(cx), (0, NOTE));
        cx.simulate_keystrokes(handle.into(), "secondary-k r e p o r t s enter");
        assert_eq!(
            cx.read(|cx| view.read(cx).route()),
            Some(super::Route::Page(super::hub::Destination::Reports))
        );
        cx.simulate_keystrokes(handle.into(), "secondary-k escape");
        assert!(cx.read(|cx| view.read(cx).palette.is_none()));
    }

    #[gpui::test]
    fn command_click_chat_preserves_the_selected_tab(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let mut view = None;
        let handle = cx.open_window(size(px(1280.), px(760.)), |w, cx| {
            let ws = cx.new(|cx| Workspace::new(w, cx));
            view = Some(ws.clone());
            Root::new(ws, w, cx)
        });
        let view = view.unwrap();
        let mut visual = gpui::VisualTestContext::from_window(handle.into(), cx);
        visual.run_until_parked();
        let target = visual.debug_bounds("side-0").unwrap().center();
        let mac = cx.read(|cx| cx.platform_info().is_mac());
        let mods = gpui::Modifiers {
            platform: mac,
            control: !mac,
            ..Default::default()
        };
        visual.simulate_click(target, mods);
        visual.run_until_parked();
        cx.read(|cx| {
            let nav = &view.read(cx).nav;
            assert_eq!(nav.len(), 3);
            assert_eq!(nav.current(), 0);
            assert_eq!(nav.page(0), 0);
        });
    }

    #[gpui::test]
    fn mouse_navigation_follows_active_tab_history(cx: &mut TestAppContext) {
        use gpui::{
            MouseButton::Navigate,
            NavigationDirection::{Back, Forward},
            VisualTestContext,
        };
        cx.update(gpui_component::init);
        cx.update(super::install_menu);
        let mut view = None;
        let handle = cx.open_window(size(px(1280.), px(760.)), |w, cx| {
            let workspace = cx.new(|cx| Workspace::new(w, cx));
            view = Some(workspace.clone());
            Root::new(workspace, w, cx)
        });
        let view = view.unwrap();
        let mut visual = VisualTestContext::from_window(handle.into(), cx);
        visual.simulate_keystrokes("secondary-k k n o w enter");
        visual.run_until_parked();
        let target = visual.debug_bounds("tab-0").unwrap().center();
        for (direction, expected) in [(Back, 0), (Back, 0), (Forward, NOTE), (Forward, NOTE)] {
            visual.simulate_mouse_down(target, Navigate(direction), Default::default());
            visual.run_until_parked();
            assert_eq!(cx.read(|cx| view.read(cx).nav.current()), expected);
            visual.simulate_mouse_up(target, Navigate(direction), Default::default());
            visual.run_until_parked();
            cx.read(|cx| {
                let nav = &view.read(cx).nav;
                assert_eq!(
                    (nav.active(), nav.current(), nav.page(1)),
                    (0, expected, NOTE)
                );
            });
        }
    }

    #[gpui::test]
    fn tab_mouse_actions_and_overflow_keep_the_selected_tab_visible(cx: &mut TestAppContext) {
        use gpui::{MouseButton, VisualTestContext};
        cx.update(gpui_component::init);
        cx.update(super::install_menu);
        let mut view = None;
        let handle = cx.open_window(size(px(760.), px(720.)), |w, cx| {
            let workspace = cx.new(|cx| {
                let mut ws = Workspace::new(w, cx);
                ws.hub.appearance.still = true;
                ws
            });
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
        // Switching to personal Chat keeps the active tab in the same strip.
        for id in ["tab-8", "tab-0"] {
            let strip = visual.debug_bounds("open-tabs").unwrap();
            let tab = visual.debug_bounds(id).unwrap();
            assert!(
                tab.left() >= strip.left() && tab.right() <= strip.right(),
                "selected tab was clipped: {tab:?} in {strip:?}"
            );
            if id == "tab-8" {
                visual.simulate_keystrokes("secondary-1");
                visual.run_until_parked();
                assert_eq!(cx.read(|cx| view.read(cx).nav.active()), 0);
            }
        }
    }
}
