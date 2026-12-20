use super::*;
use crate::shell::style as hig;
pub(super) mod palette;
use gpui_component::{
    Icon,
    menu::{ContextMenuExt, PopupMenuItem},
};

pub(super) const SIDEBAR: f32 = 220.;

#[derive(Clone, PartialEq, Action)]
#[action(namespace=vesper,no_json)]
struct DockTarget {
    persona: bool,
    id: String,
    epoch: u64,
}

#[derive(Clone, Copy, PartialEq, Action)]
#[action(namespace = vesper, no_json)]
enum Command {
    New,
    Close,
    Duplicate,
    Reopen,
    Back,
    Forward,
    Next,
    Previous,
    Number(i64),
    Sidebar,
    Inspector,
    HostTerminal(terminal::Shortcut),
    Print,
    Search,
    Scoped,
    Find,
    FindNext(bool),
    AllTabs,
    SearchMessages,
    Compact,
    Settings,
    Guidelines,
    Capture,
    Screenshot,
    #[cfg(target_os = "linux")]
    WindowCapture,
    Workflows,
    Reviews,
    War,
    Mission,
    NewWisp,
    SaveNote,
    SwitchNote,
    Destination(Route),
    Split(bool),
    Focus(bool, bool),
    Swap,
    Zoom,
    InterfaceScale(i8),
    Unsplit,
    Reload,
    NewWindow,
    CloseWindow,
    ZoomWindow,
    Minimize,
    Fullscreen,
    Quit,
}

fn routes() -> impl Iterator<Item = Route> {
    [
        Route::Home,
        Route::Mission,
        Route::Library,
        Route::Workflows,
        Route::Reviews,
        Route::War,
        Route::Settings,
    ]
    .into_iter()
    .chain(hub::Destination::ALL.iter().copied().map(Route::Page))
}
pub fn install_menu(cx: &mut App) {
    use Command::*;
    // On Linux secondary is already Ctrl. Repeating it shadows global
    // search, Find, undo and the sidebar. Ctrl+Alt+K inserts a link.
    let platform = |mac, other| {
        if cfg!(target_os = "macos") {
            mac
        } else {
            other
        }
    };
    for (key, action) in [
        #[cfg(target_os = "linux")]
        ("ctrl-alt-n", Capture),
        #[cfg(target_os = "linux")]
        ("ctrl-alt-s", Screenshot),
        #[cfg(target_os = "linux")]
        ("ctrl-alt-w", WindowCapture),
        ("secondary-,", Settings),
        ("secondary-0", Mission),
        ("secondary-alt-shift-w", NewWisp),
        ("secondary-=", InterfaceScale(1)),
        ("secondary-shift-=", InterfaceScale(1)),
        ("secondary--", InterfaceScale(-1)),
        ("secondary-alt-0", InterfaceScale(0)),
        ("secondary-s", SaveNote),
        ("secondary-o", SwitchNote),
        ("secondary-t", New),
        ("secondary-w", Close),
        ("secondary-shift-t", Duplicate),
        ("secondary-alt-t", Reopen),
        ("secondary-[", Back),
        ("secondary-]", Forward),
        ("ctrl-tab", Next),
        ("ctrl-shift-tab", Previous),
        ("secondary-shift-]", Next),
        ("secondary-shift-[", Previous),
        (platform("ctrl-cmd-s", "ctrl-shift-s"), Sidebar),
        ("secondary-\\", Inspector),
        ("secondary-p", Print),
        ("secondary-k", Search),
        ("secondary-shift-k", Scoped),
        ("secondary-f", Find),
        ("secondary-g", FindNext(true)),
        ("secondary-shift-g", FindNext(false)),
        ("secondary-alt-f", SearchMessages),
        ("secondary-d", Split(false)),
        ("secondary-shift-d", Split(true)),
        (
            platform("secondary-ctrl-h", "ctrl-alt-shift-h"),
            Focus(false, false),
        ),
        (
            platform("secondary-ctrl-l", "ctrl-alt-shift-l"),
            Focus(false, true),
        ),
        (
            platform("secondary-ctrl-k", "ctrl-alt-shift-k"),
            Focus(true, false),
        ),
        (
            platform("secondary-ctrl-j", "ctrl-alt-shift-j"),
            Focus(true, true),
        ),
        (platform("secondary-ctrl-shift-s", "ctrl-alt-shift-s"), Swap),
        (platform("secondary-ctrl-z", "ctrl-alt-z"), Zoom),
        ("secondary-alt-w", Unsplit),
        ("secondary-r", Reload),
        ("secondary-n", NewWindow),
        ("secondary-shift-w", CloseWindow),
        ("secondary-m", Minimize),
        (platform("secondary-ctrl-f", "f11"), Fullscreen),
        ("secondary-q", Quit),
    ] {
        cx.bind_keys([KeyBinding::load(key, Box::new(action), None, false, None, cx).unwrap()]);
    }
    for number in 1..=9 {
        cx.bind_keys([KeyBinding::load(
            &format!("secondary-{number}"),
            Box::new(Number(number)),
            None,
            false,
            None,
            cx,
        )
        .unwrap()]);
    }
    cx.set_menus([
        Menu::new(host::name()).items([
            MenuItem::action("Settings…", Settings),
            MenuItem::action(
                if host::managed() {
                    "Quit Vesper"
                } else {
                    "Quit Vesper GPUI"
                },
                Quit,
            ),
        ]),
        Menu::new("File").items([
            MenuItem::action("New Window", NewWindow),
            MenuItem::action("Print…", Print),
            MenuItem::action("New Tab", New),
            MenuItem::action("New Tab from Current Page", Duplicate),
            MenuItem::action("Reopen Closed Tab", Reopen),
            MenuItem::action("Close Tab", Close),
            MenuItem::action("Close Window", CloseWindow),
        ]),
        Menu::new("Go").items(routes().map(|r| MenuItem::action(r.name(), Destination(r)))),
        Menu::new("View").items([
            MenuItem::action("Split Pane Right", Split(false)),
            MenuItem::action("Split Pane Down", Split(true)),
            MenuItem::action("Focus Pane Left", Focus(false, false)),
            MenuItem::action("Focus Pane Right", Focus(false, true)),
            MenuItem::action("Focus Pane Up", Focus(true, false)),
            MenuItem::action("Focus Pane Down", Focus(true, true)),
            MenuItem::action("Swap Split Panes", Swap),
            MenuItem::action("Zoom Split Pane", Zoom),
            MenuItem::action("Increase Interface Text Size", InterfaceScale(1)),
            MenuItem::action("Decrease Interface Text Size", InterfaceScale(-1)),
            MenuItem::action("Reset Interface Text Size", InterfaceScale(0)),
            MenuItem::action("Close Split Pane", Unsplit),
            MenuItem::action("Reload", Reload),
            MenuItem::action("Mission Control", Mission),
            MenuItem::action("New Wisp…", NewWisp),
            MenuItem::action("Workflows", Workflows),
            MenuItem::action("PR Workbench", Reviews),
            MenuItem::action("War Room", War),
            MenuItem::action("Command Palette…", Search),
            MenuItem::action("Search Current View…", Scoped),
            MenuItem::action("Find…", Find),
            MenuItem::action("Find Next", FindNext(true)),
            MenuItem::action("Find Previous", FindNext(false)),
            MenuItem::action("Search Messages…", SearchMessages),
            MenuItem::action("Show All Tabs", AllTabs),
            MenuItem::action("Toggle Sidebar", Sidebar),
            MenuItem::action(
                "Toggle Host Terminal",
                HostTerminal(terminal::Shortcut::Toggle),
            ),
            MenuItem::action("Toggle Inspector", Inspector),
            MenuItem::action("Toggle Compact Tabs", Compact),
        ]),
        Menu::new("History").items([
            MenuItem::action("Back", Back),
            MenuItem::action("Forward", Forward),
        ]),
        Menu::new("Help").items([MenuItem::action("Human Interface Guidelines", Guidelines)]),
        Menu::new("Window").items([
            MenuItem::action("Minimize", Minimize),
            MenuItem::action("Zoom", ZoomWindow),
            MenuItem::action("Toggle Full Screen", Fullscreen),
            MenuItem::action("Show Next Tab", Next),
            MenuItem::action("Show Previous Tab", Previous),
        ]),
    ]);
}

#[derive(Clone, Copy)]
enum TabAction {
    Close,
    Others,
    Right,
    Move,
    Duplicate,
    Reopen,
}

struct DragTab {
    index: usize,
    title: String,
}
impl Render for DragTab {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_3()
            .py_2()
            .rounded_md()
            .bg(rgb(SURFACE))
            .text_color(rgb(TEXT))
            .child(self.title.clone())
    }
}

fn page_icon(page: usize) -> Icon {
    Icon::new(if page == SPACES {
        gpui_kit_assets::IconName::Layers
    } else if page == NOTE {
        gpui_kit_assets::IconName::BookOpen
    } else {
        gpui_kit_assets::IconName::MessageCircle
    })
    .size(px(14.))
}

fn divider() -> Div {
    div()
        .h(px(22.))
        .w(px(1.))
        .mx_2()
        .bg(rgb(BORDER))
        .flex_shrink_0()
}

// A compact tab still distinguishes state by shape. The rail has room for
// the corresponding word. Both expose the same accessible name.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Cue {
    Sending,
    Unread,
    Running,
    Attention,
    Draft,
}

impl Cue {
    fn for_page(doc: &Document, active: bool, page: usize, cx: &App) -> Option<Self> {
        if let Some(o) = doc.outgoing.as_ref().filter(|o| !o.accepted()) {
            return Some(if o.waiting() {
                Self::Sending
            } else {
                Self::Attention
            });
        }
        match doc.activity(active).as_deref() {
            Some("running") => Some(Self::Running),
            Some("needsAttention") => Some(Self::Attention),
            Some("unread") => Some(Self::Unread),
            _ if !matches!(page, NOTE | SPACES)
                && doc.route.is_none()
                && !doc.editor.read(cx).value().is_empty() =>
            {
                Some(Self::Draft)
            }
            _ => None,
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Sending => "Sending",
            Self::Running => "Running",
            Self::Attention => "Needs you",
            Self::Draft => "Draft",
            Self::Unread => "Unread",
        }
    }
    fn color(self) -> u32 {
        match self {
            Self::Sending | Self::Running | Self::Unread => hig::BLUE,
            Self::Attention => hig::ORANGE,
            Self::Draft => MUTED,
        }
    }
    fn mark(self, still: bool) -> AnyElement {
        use gpui_kit_assets::IconName as Glyph;
        let glyph = match self {
            Self::Unread => {
                return div()
                    .flex_none()
                    .rounded_full()
                    .size(px(7.))
                    .bg(rgb(self.color()))
                    .into_any_element();
            }
            Self::Sending | Self::Running if !still => {
                return gpui_component::spinner::Spinner::new()
                    .with_size(px(13.))
                    .color(rgb(self.color()).into())
                    .into_any_element();
            }
            Self::Sending | Self::Running => Glyph::LoaderCircle,
            Self::Attention => Glyph::CircleAlert,
            Self::Draft => Glyph::SquarePen,
        };
        style::icon(glyph, self.color(), 14.).into_any_element()
    }
}

impl Workspace {
    // Use the same compact decision for rendering and every toggle entry point.
    pub(super) fn sidebar_overlays(&self, width: f32) -> bool {
        let index = self.nav.current();
        (self.route() == Some(Route::Settings)
            && (width < 820. || width < 1024. && self.interface_scale > 1.25))
            || (width <= 1060.
                && self.inspector
                && self.route().is_none()
                && !matches!(index, NOTE | SPACES))
            || (width < 950. && index == NOTE && self.client.is_some() && self.note_panel_visible())
            || ((900. ..1160.).contains(&width)
                && self.split.is_some_and(|s| !s.zoom && !s.vertical))
    }

    pub(super) fn toggle_sidebar(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.sidebar_overlays(f32::from(w.viewport_size().width)) {
            self.overlay_sidebar ^= true;
        } else {
            self.sidebar_open ^= true;
        }
        self.searching = false;
        if self.search.focus_handle(cx).is_focused(w) {
            w.focus(&self.focus, cx);
        }
        cx.notify();
    }

    pub(super) fn commands(&self, root: Div, cx: &mut Context<Self>) -> Div {
        // macOS also emits a single Navigate down for a completed mouse swipe.
        // Handle the press once, even when the pointer is over a child control.
        root.capture_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, w, cx| {
            if let MouseButton::Navigate(direction) = event.button {
                let back = direction == NavigationDirection::Back;
                if this.nav.can_step(back) {
                    cx.stop_propagation();
                    this.command(
                        if back {
                            Command::Back
                        } else {
                            Command::Forward
                        },
                        w,
                        cx,
                    );
                }
            }
        }))
        .on_action(cx.listener(|s, target: &DockTarget, w, cx| {
            if s.account.epoch != target.epoch || s.desktop.preferences["dock"]["menu"] != true {
                return;
            }
            if target.persona {
                if s.hidden_personas.contains(&target.id)
                    || !s.personas.iter().any(|p| p.id == target.id)
                {
                    return;
                }
                s.new_with_options(
                    None,
                    crate::live::Choices {
                        persona: Some(target.id.clone()),
                        ..Default::default()
                    },
                    w,
                    cx,
                )
            } else {
                s.open_waiting_item(&target.id, w, cx)
            }
            w.activate_window();
            cx.notify()
        }))
        .on_action(cx.listener(|this, command: &Command, w, cx| this.command(*command, w, cx)))
    }

    fn command(&mut self, command: Command, w: &mut Window, cx: &mut Context<Self>) {
        use Command::*;
        match command {
            HostTerminal(action) => {
                if (!host::managed() || self.client.is_some()) && self.library_fullscreen(cx).is_none() {
                    self.terminal.update(cx, |term, cx| term.invoke(action,w, cx));
                }
                return;
            }
            SaveNote if self.nav.current() != NOTE || self.client.is_none() => {
                cx.propagate();
                return;
            }
            Print => return self.print_current(w, cx),
            SaveNote => return self.save_note(w, cx),
            SwitchNote if self.nav.current() != NOTE || self.client.is_none() => {
                return self.show_palette(palette::Mode::All, w, cx);
            }
            SwitchNote => {
                self.sidebar_open = true;
                self.area = sidebar::Area::Knowledge;
                return self.quick_switch(w, cx);
            }
            Inspector if self.route().is_some_and(Route::workspace_tool) => return self.toggle_tool_details(cx),
            Inspector if self.in_app() => return self.toggle_app_inspector(cx),
            Inspector if self.has_doc_inspector() => return self.toggle_doc_inspector(w, cx),
            Inspector if self.nav.current() == NOTE && self.client.is_some() => {
                return self.toggle_note_panel(w, cx);
            }
            InterfaceScale(direction) => {
                use vesper_client_shell::settings::palette_tokens::*;
                let current = self.desktop.preferences["appearance"]["textSize"]
                    .as_str()
                    .or(self.desktop.local_appearance["textSize"].as_str())
                    .unwrap_or("default")
                    .to_owned();
                let size = match direction {
                    1 => sh_set_text_size_step_in(current),
                    -1 => sh_set_text_size_step_out(current),
                    _ => "default".to_string(),
                };
                if host::managed() {
                    self.preferences_request(serde_json::json!({"patch":{"appearance":{"textSize":size}}}), cx);
                } else {
                    w.set_rem_size(px(16. * sh_set_text_size_scale(size.clone()) as f32));
                    self.desktop.local_appearance["textSize"] = Value::String(size);
                    cx.notify();
                }
                return;
            }
            Guidelines => return guidelines::open(w, cx),
            Settings => return self.show_route(Route::Settings, w, cx),
            Workflows => return self.show_route(Route::Workflows, w, cx),
            Reviews => return self.show_route(Route::Reviews, w, cx),
            War => return self.show_route(Route::War, w, cx),
            Mission => return self.hub_open("/mission", w, cx),
            NewWisp => return self.hub_open("/wisps/new", w, cx),
            Destination(r) => return self.show_route(r, w, cx),
            Split(vertical) => return self.split_pane(vertical, w, cx),
            Focus(vertical, second) => {
                if self
                    .split
                    .is_some_and(|p| p.vertical == vertical && p.reversed != second)
                {
                    self.switch_pane(w, cx)
                }
                return;
            }
            Swap | Zoom | Unsplit => {
                if let Some(split) = &mut self.split {
                    match command {
                        Swap => split.reversed ^= true,
                        Zoom => split.zoom ^= true,
                        _ => self.split = None,
                    }
                    cx.notify()
                }
                return;
            }
            NewWindow => return self.new_window(None,w,cx),
            CloseWindow => {
                if self.recording_safe_to_close(cx) && self.flush_desktop(cx)
                    && (cx.windows().len() > 1 || !host::request_close("last-window", cx))
                {
                    w.remove_window()
                }
                return;
            }
            ZoomWindow => return w.zoom_window(),
            Minimize => return w.minimize_window(),
            Fullscreen => return w.toggle_fullscreen(),
            Reload => {
                if self.route().is_some() {
                    self.refresh_hub(w, cx)
                } else if self.nav.current() == NOTE && self.client.is_some() {
                    self.reload_note(w, cx)
                } else if let Some(session) = &mut self.pages[self.nav.current()].session {
                    session.submit(crate::live::Intent::Refresh);
                }
                return;
            }
            Quit => {
                if self.safe_to_quit(cx) && !host::request_close("quit", cx) {
                    cx.quit();
                }
                return;
            }
            Sidebar => return self.toggle_sidebar(w, cx),
            Inspector => {
                if self.inspector {
                    self.close_inspector(w, cx);
                } else if self.personal_chat_view(self.nav.current()) {
                    self.reopen_chat_inspector(w, cx);
                } else {
                    self.inspector = true;
                    self.pages[self.nav.current()].inspector_open=true;
                    self.overlay_sidebar = false;
                    let i = self.nav.current();
                    if self.route().is_none() && !matches!(i, NOTE | SPACES) {
                        self.refresh_inspector(i, w, cx);
                    }
                    cx.notify();
                }
                return;
            }
            Compact if host::managed() => self.preferences_request(serde_json::json!({"patch":{"tabs":{"layout":if self.compact{"separate"}else{"compact"}}}}),cx),
            Compact => self.compact = !self.compact,
            Capture if host::managed()=>return host::send("quick-capture",cx),
            Capture=>{self.navigate_to(NOTE,true,w,cx);return self.quick_capture(w,cx)},
            #[cfg(target_os="linux")]
            Screenshot=>return linux::screenshot(cx,false),
            #[cfg(target_os = "linux")]
            WindowCapture=>return linux::screenshot(cx,true),
            #[cfg(target_os="macos")]
            Screenshot=>return host::send("screenshot",cx),
            Search => return self.show_palette(palette::Mode::All, w, cx),
            Scoped => return self.show_palette(palette::Mode::Scoped, w, cx),
            AllTabs => return self.show_palette(palette::Mode::Tabs, w, cx),
            Find => return self.show_palette(palette::Mode::Current, w, cx),
            FindNext(next) => return self.step_hit(next, cx),
            SearchMessages => {
                self.searching = !self.searching;
                if self.searching {
                    for route in routes() {
                        self.route_index(route, w, cx);
                    }
                    self.sidebar_open = true;
                    self.search.update(cx, |s, cx| {
                        s.set_placeholder("Find a page", w, cx);
                        s.focus(w, cx);
                    });
                    cx.notify();
                    return;
                }
            }
            New => return self.new_in_space(self.default_space(), w, cx),
            Duplicate => self.duplicate_tab(self.nav.active(),cx),
            Reopen => self.nav.reopen(),
            Close => self.close(self.nav.active(), w, cx),
            Next | Previous => self.nav.cycle(command == Next),
            Number(number) => self.nav.numbered(number),
            Back | Forward => self.nav.step(command == Back),
        }
        self.focus_document(w, cx);
    }

    pub(super) fn open_chat(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.command(Command::New, w, cx);
    }

    pub(super) fn new_in_space(
        &mut self,
        space_id: Option<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.new_with_options(space_id, Default::default(), w, cx);
    }

    pub(super) fn new_with_options(
        &mut self,
        space_id: Option<String>,
        options: crate::live::Choices,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.area = sidebar::Area::Chats;
        self.archive_view = false;
        self.searching = false;
        self.search.update(cx, |s, cx| s.set_value("", w, cx));
        let page = Self::new_chat(&mut self.pages, w, cx);
        // Set the scope before resolving the persona or remembering the personal draft.
        self.pages[page].space_id = space_id;
        self.pages[page].options = options;
        self.attach_conversation(page, true, w, cx);
        self.nav.open(page);
        self.focus_document(w, cx);
    }

    pub(super) fn new_chat(
        pages: &mut Vec<Document>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        let page = pages.len();
        pages.push(Document::new(Page::chat("New chat"), false, w, cx));
        page
    }

    pub(super) fn close(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        let page = self.pages.len();
        self.nav
            .close(index, || Self::new_chat(&mut self.pages, w, cx));
        if page < self.pages.len() {
            self.pages[page].space_id = self.default_space();
            self.attach_chat(page, w, cx);
        }
    }

    fn duplicate_tab(&mut self, index: usize, cx: &App) {
        let page = self.nav.page(index);
        let space = (page == SPACES).then(|| self.tab_space(index, cx));
        let targets = self
            .desktop
            .targets
            .get(&self.nav.note_slot(index))
            .cloned();
        self.nav.open(page);
        let slot = self.nav.note_slot(self.nav.active());
        if let Some(space) = space {
            self.remember_space(slot, space);
        }
        if let Some(targets) = targets {
            self.desktop.targets.insert(slot, targets);
        }
    }
    fn tab_action(
        &mut self,
        index: usize,
        action: TabAction,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if index >= self.nav.len() {
            return;
        }
        match action {
            TabAction::Close => self.close(index, w, cx),
            TabAction::Others | TabAction::Right => {
                for i in (0..self.nav.len()).rev() {
                    if i > index || (i < index && matches!(action, TabAction::Others)) {
                        self.close(i, w, cx);
                    }
                }
            }
            TabAction::Move => return self.new_window(Some(index), w, cx),
            TabAction::Duplicate => self.duplicate_tab(index, cx),
            TabAction::Reopen => self.nav.reopen(),
        }
        self.focus_document(w, cx);
    }

    fn tab(&self, index: usize, cx: &Context<Self>) -> impl IntoElement + use<> {
        let page = self.nav.page(index);
        let active = self.nav.active() == index;
        let title = self.document_title(index);
        let doc = &self.pages[page];
        let cue = Cue::for_page(doc, active, page, cx);
        let label = cue.map_or_else(|| title.clone(), |c| format!("{title} — {}", c.label()));
        let still = self.hub.appearance.still || cx.reduce_motion();
        let workspace = cx.weak_entity();
        let can_reopen = self.nav.can_reopen();
        let cannot_move = doc.route.is_some_and(|r| r != Route::Home) || doc.pasting != 0;
        let count = self.nav.len();
        div()
            .id(("tab", index))
            .group("tab")
            .role(Role::Tab)
            .aria_label(label.clone())
            .tooltip(move |w, cx| gpui_component::tooltip::Tooltip::new(label.clone()).build(w, cx))
            .aria_selected(active)
            .tab_index(0)
            .debug_selector(move || format!("tab-{index}"))
            .flex()
            .items_center()
            .h(rems(1.875))
            .max_h(px(50.))
            .pl(px(10.))
            .pr_1()
            .gap(px(6.))
            .w(px(if self.compact || active { 174. } else { 136. }))
            .min_w(rems(6.875))
            .rounded(px(6.))
            .text_xs()
            .text_color(rgb(if active { TEXT } else { MUTED }))
            .when(active, |v| {
                v.bg(rgb(hig::SELECTED))
                    .border_b_2()
                    .border_color(rgb(hig::BLUE))
                    .font_weight(FontWeight::SEMIBOLD)
            })
            .when(!active, |v| v.hover(|v| v.bg(rgb(hig::HOVER))))
            .focus(|v| v.border_2().border_color(rgb(hig::BLUE)))
            .cursor_pointer()
            .child(match cue {
                Some(cue) => div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(14.))
                    .child(cue.mark(still)),
                None => div().child(if let Some(route) = doc.route {
                    Icon::new(route.icon()).size(px(14.))
                } else {
                    page_icon(if doc.space_id.is_some() { SPACES } else { page })
                }),
            })
            .child({
                let folder = if page == NOTE && self.client.is_some() {
                    self.note_folder()
                } else {
                    String::new()
                };
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .truncate()
                            .line_height(rems(0.875))
                            .child(title.clone()),
                    )
                    .when(!folder.is_empty(), |v| {
                        v.child(
                            div()
                                .truncate()
                                .text_xs()
                                .line_height(rems(0.8125))
                                .text_color(rgb(MUTED))
                                .child(folder),
                        )
                    })
            })
            .child(
                div()
                    .id(("tab-close", index))
                    .role(Role::Button)
                    .aria_label(format!("Close {title}"))
                    .tab_index(0)
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(22.))
                    .rounded_md()
                    .when(!active, |v| {
                        v.opacity(0.)
                            .group_hover("tab", |v| v.opacity(1.))
                            .focus(|v| v.opacity(1.))
                    })
                    .focus(|v| v.border_2().border_color(rgb(hig::BLUE)))
                    .hover(|v| v.bg(rgb(BORDER)))
                    .child(Icon::new(IconName::Close).size(px(12.)))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, w, cx| {
                        cx.stop_propagation();
                        this.tab_action(index, TabAction::Close, w, cx);
                    })),
            )
            .on_aux_click(cx.listener(move |this, event: &ClickEvent, w, cx| {
                if event.is_middle_click() {
                    this.tab_action(index, TabAction::Close, w, cx);
                }
            }))
            .on_click(cx.listener(move |this, _, w, cx| {
                this.nav.select(index);
                this.focus_document(w, cx);
            }))
            .on_drag(DragTab { index, title }, |drag, _, _, cx| {
                cx.new(|_| DragTab {
                    index: drag.index,
                    title: drag.title.clone(),
                })
            })
            .on_drop(cx.listener(move |this, drag: &DragTab, w, cx| {
                this.nav.reorder(drag.index, index);
                this.focus_document(w, cx);
            }))
            .context_menu(move |mut menu, _, _| {
                use TabAction::*;
                for (name, action, disabled) in [
                    ("Close Tab", Close, false),
                    ("Close Other Tabs", Others, count < 2),
                    ("Close Tabs to the Right", Right, index + 1 == count),
                    ("Duplicate Tab", Duplicate, false),
                    ("Move Tab to New Window", Move, cannot_move),
                    ("Reopen Closed Tab", Reopen, !can_reopen),
                ] {
                    let workspace = workspace.clone();
                    menu = menu.item(PopupMenuItem::new(name).disabled(disabled).on_click(
                        move |_, w, cx| {
                            let _ = workspace
                                .update(cx, |this, cx| this.tab_action(index, action, w, cx));
                        },
                    ));
                }
                menu
            })
    }

    fn tabs(&self, cx: &Context<Self>) -> Stateful<Div> {
        div()
            .id("tabs")
            .debug_selector(|| "open-tabs".into())
            .role(Role::TabList)
            .aria_label("Open tabs")
            .tab_group()
            .flex()
            .min_w_0()
            .gap(px(2.))
            .overflow_x_scroll()
            .track_scroll(&self.strip)
            .children((0..self.nav.len()).map(|i| self.tab(i, cx)))
    }

    fn chat_title(&self, i: usize, cx: &Context<Self>) -> impl IntoElement + use<> {
        use Command::*;
        let doc = &self.pages[i];
        let title = &doc.page.title;
        let trigger = Button::new("chat-title")
            .debug_selector(|| "chat-title".into())
            .ghost()
            .small()
            .min_w_0()
            .flex_shrink_1()
            .accessibility_label(format!("{title} · Tabs and tools"))
            .tooltip(format!("{title} · Tabs and tools"))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title.clone()),
            )
            .child(
                Icon::new(IconName::ChevronDown)
                    .size(px(12.))
                    .text_color(rgb(MUTED)),
            );
        let tabs = self.tabs(cx);
        let owner = cx.weak_entity();
        let split = self.split.is_some();
        let pinned = doc.saved;
        bubble::popup(
            ("chat-tools", i),
            false,
            trigger,
            self.hub.appearance.still,
            move |state, w, _| {
                let mut content = div()
                    .w((w.viewport_size().width - px(48.)).min(px(416.)))
                    .child(bubble::header("Tabs and tools", state.clone()))
                    .child(tabs);
                for (label, command) in [
                    ("New tab", Some(New)),
                    ("All tabs…", Some(AllTabs)),
                    ("Split pane right", Some(Split(false))),
                    ("Split pane below", Some(Split(true))),
                    ("Close split", Some(Unsplit)),
                    (
                        "Toggle host terminal",
                        Some(HostTerminal(terminal::Shortcut::Toggle)),
                    ),
                    (
                        if pinned {
                            "Unpin from saved pages"
                        } else {
                            "Pin to saved pages"
                        },
                        None,
                    ),
                ] {
                    if command == Some(Unsplit) && !split {
                        continue;
                    }
                    let owner = owner.clone();
                    let popup = state.clone();
                    content = content.child(
                        Button::new(label)
                            .small()
                            .ghost()
                            .w_full()
                            .justify_start()
                            .label(label)
                            .on_click(move |_, w, cx| {
                                bubble::dismiss(&popup, w, cx);
                                let _ = owner.update(cx, |ws, cx| {
                                    if let Some(command) = command {
                                        ws.command(command, w, cx);
                                    } else if ws.nav.current() == i {
                                        ws.pages[i].saved = !ws.pages[i].saved;
                                        cx.notify();
                                    }
                                });
                            }),
                    );
                }
                content
            },
        )
        .min_w_0()
        .flex_shrink_1()
    }

    pub(super) fn navbar(
        &self,
        side_width: f32,
        viewport: Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        use Command::*;
        let workspace_tool = self.route().is_some_and(Route::workspace_tool);
        let wide_tool = workspace_tool
            && viewport.width >= px(1080.)
            && gpui_component::Theme::global(cx).font_size <= px(18.);
        let tight =
            viewport.width < px(920.) && gpui_component::Theme::global(cx).font_size > px(18.);
        let button = |title, icon, command| {
            tool(title, icon)
                .on_click(cx.listener(move |this, _, w, cx| this.command(command, w, cx)))
        };
        let drag = || {
            div()
                .h_full()
                .flex_1()
                .on_mouse_down(MouseButton::Left, |_, w, _| w.start_window_move())
        };
        let i = self.nav.current();
        let personal = self.personal_chat_view(i);
        // The Mac traffic lights occupy the leading part of the title bar,
        // even when the sidebar is collapsed or overlaid.
        let mac = cfg!(target_os = "macos");
        let nav_width = if personal && mac {
            side_width.max(170.)
        } else {
            side_width
        };
        let show_brand = personal && nav_width >= if mac { 254. } else { 210. };
        static LOGO: std::sync::LazyLock<std::sync::Arc<Image>> = std::sync::LazyLock::new(|| {
            std::sync::Arc::new(Image::from_bytes(
                ImageFormat::Svg,
                include_bytes!("../../../../assets/logo.svg").to_vec(),
            ))
        });
        let chrome = div()
            .flex()
            .items_center()
            .h(px(52.))
            .flex_shrink_0()
            .pr_2()
            .bg(rgb(hig::CHROME))
            .border_b_1()
            .border_color(rgb(crate::shell::BORDER))
            .child(
                div()
                    .flex()
                    .items_center()
                    .h_full()
                    .w(px(if !personal && (tight || wide_tool) {
                        side_width.min(128.)
                    } else {
                        nav_width
                    }))
                    .flex_shrink_0()
                    .pr_3()
                    .mr_2()
                    .border_r_1()
                    .border_color(rgb(BORDER))
                    .when(personal && mac, |v| v.pl(px(90.)))
                    .when(show_brand, |v| {
                        v.when(!mac, |v| v.pl_4())
                            .gap_1()
                            .child(img(LOGO.clone()).size(px(24.)).flex_none())
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::BOLD)
                                    .child("Vesper"),
                            )
                    })
                    .child(drag())
                    .when(personal, |v| {
                        v.child(
                            button("Command palette", IconName::Search, Search)
                                .debug_selector(|| "chat-global-search".into()),
                        )
                    })
                    .child(button("Toggle Sidebar", IconName::PanelLeft, Sidebar)),
            )
            .child(button("Back", IconName::ChevronLeft, Back).disabled(!self.nav.can_step(true)));
        if personal {
            let doc = &self.pages[i];
            let toggle_inspector = button("Toggle Inspector", IconName::PanelRight, Inspector);
            return chrome
                .when(self.nav.can_step(false), |v| {
                    v.child(button("Forward", IconName::ChevronRight, Forward))
                })
                .child(self.chat_title(i, cx))
                .child(drag())
                .when(self.client.is_some() && self.inspector, |v| {
                    v.child(self.usage_button(viewport, cx))
                        .child(self.needs_button(cx))
                })
                .when(!doc.deleted, |v| {
                    v.children(self.permission_warning(i, cx))
                        .child(self.chat_info(i, true, cx))
                        .child(
                            tool("Share conversation", gpui_kit_assets::IconName::Share2)
                                .disabled(doc.existing.is_none())
                                .on_click(
                                    cx.listener(move |ws, _, w, cx| ws.share_chat(i, None, w, cx)),
                                ),
                        )
                        .child(self.action_menu(i, cx))
                })
                .child(divider())
                .child(
                    div()
                        .w(px(self.inspector_rail_width() - 8.))
                        .flex()
                        .justify_center()
                        .child(
                            toggle_inspector.debug_selector(|| "topbar-inspector-toggle".into()),
                        ),
                );
        }
        chrome
            .child(
                button("Forward", IconName::ChevronRight, Forward)
                    .disabled(!self.nav.can_step(false)),
            )
            .child(divider())
            .child(self.tabs(cx))
            .when(!wide_tool, |v| {
                v.child(button("New Tab", IconName::Plus, New))
            })
            .child(drag())
            .when(self.nav.current() == NOTE && self.client.is_some(), |v| {
                v.child(self.note_actions(cx))
            })
            .when(self.client.is_some(), |v| {
                v.child(self.usage_button(viewport, cx))
                    .child(self.needs_button(cx))
            })
            .child(
                Button::new("global-search")
                    .ghost()
                    .small()
                    .accessibility_label("Command palette")
                    .tooltip("Command palette")
                    .icon(IconName::Search)
                    .when(wide_tool, |b| {
                        b.min_w_0()
                            .w(px(342.))
                            .h(px(32.))
                            .bg(rgb(hig::SUNKEN))
                            .rounded(px(9.))
                            .border_1()
                            .border_color(rgb(BORDER))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(rgb(MUTED))
                                    .text_size(rems(0.8125))
                                    .child("Search everywhere"),
                            )
                    })
                    .when(!tight, |b| {
                        b.child(
                            div()
                                .text_xs()
                                .border_1()
                                .border_color(rgb(BORDER))
                                .rounded(px(5.))
                                .px_1()
                                .child(if cfg!(target_os = "macos") {
                                    "⌘K"
                                } else {
                                    "Ctrl K"
                                }),
                        )
                    })
                    .on_click(cx.listener(|s, _, w, cx| s.command(Search, w, cx))),
            )
            .when(wide_tool, |v| {
                v.child(drag())
                    .child(button("New Tab", IconName::Plus, New))
            })
            .child(
                tool(
                    "Toggle host terminal",
                    gpui_kit_assets::IconName::SquareTerminal,
                )
                .when(self.terminal.read(cx).visible, |b| {
                    b.bg(rgb(hig::SELECTED)).text_color(rgb(hig::BLUE))
                })
                .on_click(cx.listener(|ws, _, w, cx| {
                    ws.command(HostTerminal(terminal::Shortcut::Toggle), w, cx)
                })),
            )
            .when(workspace_tool && !tight, |v| {
                v.child(
                    Button::new("split-tool")
                        .ghost()
                        .small()
                        .tooltip("Split Pane Right")
                        .accessibility_label("Split Pane Right")
                        .child(
                            div()
                                .border_1()
                                .rounded_sm()
                                .border_color(rgb(MUTED))
                                .w(px(16.))
                                .h(px(14.))
                                .flex()
                                .justify_center()
                                .child(div().h_full().w(px(1.)).bg(rgb(MUTED))),
                        )
                        .on_click(cx.listener(|ws, _, w, cx| ws.command(Split(false), w, cx))),
                )
            })
            .child(divider())
            .when(
                workspace_tool
                    || self.pages[self.nav.current()].route.is_none()
                    || self.in_app()
                    || self.has_doc_inspector(),
                |v| v.child(button("Toggle Inspector", IconName::PanelRight, Inspector)),
            )
    }

    pub(super) fn sidebar_item(
        &self,
        index: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let title = self.pages[index].page.title.clone();
        let personal = self.personal_chat_view(self.nav.current());
        let active = self.nav.current() == index;
        let cue = Cue::for_page(&self.pages[index], active, index, cx);
        let label = cue.map_or_else(|| title.clone(), |c| format!("{title} — {}", c.label()));
        let subtitle = cue.filter(|c| *c != Cue::Unread);
        let still = self.hub.appearance.still || cx.reduce_motion();
        div()
            .id(("side", index))
            .debug_selector(move || format!("side-{index}"))
            .role(Role::Button)
            .aria_label(label.clone())
            .tooltip(move |w, cx| gpui_component::tooltip::Tooltip::new(label.clone()).build(w, cx))
            .tab_index(0)
            .flex()
            .items_center()
            .w_full()
            .h(px(if subtitle.is_some() { 48. } else { 34. }))
            .px(px(9.))
            .gap(px(6.))
            .text_size(px(13.))
            .rounded(px(7.))
            .text_color(rgb(MUTED))
            .when(cue == Some(Cue::Unread), |v| {
                v.font_weight(FontWeight::SEMIBOLD).text_color(rgb(TEXT))
            })
            .focus(|v| v.border_2().border_color(rgb(hig::BLUE)))
            .when(active, |v| {
                v.bg(rgb(hig::SELECTED))
                    .border_l_2()
                    .border_color(rgb(hig::BLUE))
                    .text_color(rgb(if personal { TEXT } else { hig::BLUE }))
                    .font_weight(FontWeight::SEMIBOLD)
            })
            .when(!active, |v| v.hover(|v| v.bg(rgb(hig::HOVER))))
            .child(style::icon(
                if personal && self.pages[index].saved {
                    gpui_kit_assets::IconName::Pin
                } else if index == NOTE {
                    gpui_kit_assets::IconName::BookOpen
                } else if index == SPACES {
                    gpui_kit_assets::IconName::Layers
                } else {
                    gpui_kit_assets::IconName::MessageSquare
                },
                if active { style::BLUE } else { style::SOFT },
                15.,
            ))
            .cursor_pointer()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().child(title))
                    .when_some(subtitle, |v, c| {
                        v.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .text_size(px(12.))
                                .text_color(rgb(c.color()))
                                .child(c.mark(still))
                                .child(c.label()),
                        )
                    }),
            )
            .when(cue == Some(Cue::Unread), |v| {
                v.child(Cue::Unread.mark(still))
            })
            .on_click(cx.listener(move |this, event: &ClickEvent, w, cx| {
                this.searching = false;
                this.navigate_to(index, event.modifiers().secondary(cx), w, cx);
            }))
    }
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn sidebar_toggles_preserve_every_destination(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    let mut view = None;
    let handle = cx.open_window(size(px(1280.), px(800.)), |w, cx| {
        let ws = cx.new(|cx| Workspace::new(w, cx));
        view = Some(ws.clone());
        gpui_component::Root::new(ws, w, cx)
    });
    let view = view.unwrap();
    for route in routes() {
        for open in [false, true] {
            handle
                .update(cx, |_, w, cx| {
                    view.update(cx, |ws, cx| {
                        let index = ws.route_index(route, w, cx);
                        ws.nav.visit(index);
                        let doc = ws.pages[index].editor.entity_id();
                        ws.command(Command::Sidebar, w, cx);
                        assert_eq!(ws.nav.current(), index);
                        assert_eq!(ws.pages[index].editor.entity_id(), doc);
                        assert_eq!(ws.sidebar_open, open);
                    });
                })
                .unwrap();
            cx.run_until_parked();
            cx.read(|cx| assert_eq!(view.read(cx).side_slide.target(), open));
        }
    }
}

pub(super) fn dock_menu(enabled: bool, extra: Vec<MenuItem>, cx: &App) {
    use Command::*;
    cx.set_dock_menu(if enabled {
        vec![
            MenuItem::action("Needs You", Mission),
            MenuItem::action("New Chat", New),
            MenuItem::action("Quick Capture", Capture),
            MenuItem::action("Screenshot to Chat", Screenshot),
        ]
        .into_iter()
        .chain(extra)
        .collect()
    } else {
        vec![]
    })
}

impl Workspace {
    pub(in crate::shell) fn refresh_dock(&self, cx: &App) {
        let enabled = self.desktop.preferences["dock"]["menu"] == true;
        let epoch = self.account.epoch;
        let mut items = vec![];
        if enabled {
            for (id, title) in self.dock_requests() {
                items.push(MenuItem::action(
                    title,
                    DockTarget {
                        persona: false,
                        id,
                        epoch,
                    },
                ))
            }
            for p in self
                .personas
                .iter()
                .filter(|p| !self.hidden_personas.contains(&p.id))
            {
                items.push(MenuItem::action(
                    format!("New chat with {}", p.name),
                    DockTarget {
                        persona: true,
                        id: p.id.clone(),
                        epoch,
                    },
                ))
            }
        }
        dock_menu(enabled, items, cx)
    }
}

#[cfg(all(test, feature = "snapshots"))]
#[gpui::test]
fn navigation_cues_track_unread_drafts_and_pending_reviews(cx: &mut TestAppContext) {
    cx.update(gpui_component::init);
    cx.open_window(size(px(760.), px(720.)), |w, cx| {
        let view = cx.new(|cx| Workspace::new(w, cx));
        view.update(cx, |ws, cx| {
            let doc = &mut ws.pages[0];
            doc.editor
                .update(cx, |editor, cx| editor.set_value("Keep this", w, cx));
            doc.unread = true;
            assert_eq!(Cue::for_page(doc, false, 0, cx), Some(Cue::Unread));
            assert_eq!(Cue::for_page(doc, true, 0, cx), Some(Cue::Draft));
            doc.existing = Some("review".into());
            doc.proposals.push_sample();
            assert_eq!(Cue::for_page(doc, true, 0, cx), Some(Cue::Attention));
            doc.running = true;
            assert_eq!(Cue::for_page(doc, true, 0, cx), Some(Cue::Running));
            assert_eq!(doc.editor.read(cx).value().as_ref(), "Keep this");
        });
        gpui_component::Root::new(view, w, cx)
    });
}
