use super::*;
#[derive(Clone, Copy, PartialEq)]
pub(in crate::shell) enum Mode {
    All,
    Current,
    Tabs,
}
pub(in crate::shell) struct Palette {
    pub mode: Mode,
    editor: Entity<InputState>,
    query: String,
    selected: usize,
    page: usize,
}
#[derive(Clone)]
enum Target {
    Action(Command),
    Tab(usize),
    Page(usize),
    Message(usize),
    Link(String),
}
type Hit = (String, &'static str, Target);
impl Workspace {
    pub(in crate::shell) fn show_palette(
        &mut self,
        mode: Mode,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.searching = false;
        let hint = match mode {
            Mode::All => "Search pages and commands",
            Mode::Tabs => "Search open tabs",
            Mode::Current => "Find in current view",
        };
        let editor = cx.new(|cx| InputState::new(w, cx).placeholder(hint));
        cx.observe(&editor, |s, e, cx| {
            let Some(p) = s.palette.as_mut().filter(|p| p.editor == e) else {
                return;
            };
            let value = e.read(cx).value();
            if p.query != value.as_ref() {
                p.query = value.to_string();
                p.selected = 0;
                cx.notify()
            }
        })
        .detach();
        editor.update(cx, |e, cx| e.focus(w, cx));
        self.palette = Some(Palette {
            mode,
            editor,
            query: String::new(),
            selected: 0,
            page: self.nav.current(),
        });
        cx.notify()
    }
    fn palette_rows(&self, p: &Palette) -> Vec<Hit> {
        let query = p.query.trim().to_lowercase();
        let matches = |label: &str| query.is_empty() || label.to_lowercase().contains(&query);
        let mut results = vec![];
        if p.mode == Mode::Tabs {
            for i in 0..self.nav.len() {
                let d = &self.pages[self.nav.page(i)];
                if matches(&d.page.title) {
                    results.push((
                        d.page.title.clone(),
                        if self.nav.active() == i {
                            "Current tab"
                        } else {
                            "Tab"
                        },
                        Target::Tab(i),
                    ))
                }
            }
            return results;
        }
        if p.mode == Mode::Current {
            if let Some(d) = self
                .pages
                .get(p.page)
                .filter(|d| d.route.is_none() && p.page != SPACES)
            {
                for (i, m) in d.page.messages.iter().enumerate().rev() {
                    if matches(&m.body) {
                        let text = m
                            .body
                            .split_whitespace()
                            .take(32)
                            .collect::<Vec<_>>()
                            .join(" ");
                        results.push((
                            format!("{}   {}", m.author, text),
                            "Message",
                            Target::Message(i),
                        ))
                    }
                }
            }
            for (title, path) in self.scoped_pages() {
                if matches(&title) {
                    results.push((title, "Open", Target::Link(path)))
                }
            }
            return results;
        }
        for route in routes() {
            if matches(route.name()) {
                results.push((
                    route.name().into(),
                    "Page",
                    Target::Action(Command::Destination(route)),
                ))
            }
        }
        for (i, d) in self.pages.iter().enumerate().rev() {
            if !d.deleted
                && !d.archived
                && d.route.is_none()
                && !self.is_inline_draft(i)
                && matches(&d.page.title)
            {
                results.push((
                    d.page.title.clone(),
                    if i == NOTE || i == SPACES {
                        "Page"
                    } else {
                        "Chat"
                    },
                    Target::Page(i),
                ))
            }
        }
        for (name, command) in [
            ("New chat", Command::New),
            ("New window", Command::NewWindow),
            ("Show all tabs", Command::AllTabs),
            ("Split pane right", Command::Split(false)),
            ("Split pane down", Command::Split(true)),
            ("Swap panes", Command::Swap),
            ("Toggle inspector", Command::Inspector),
            ("Toggle sidebar", Command::Sidebar),
            ("Reopen closed tab", Command::Reopen),
            ("Reload", Command::Reload),
            ("Search messages", Command::SearchMessages),
        ] {
            if matches(name) {
                results.push((name.into(), "Command", Target::Action(command)))
            }
        }
        results
    }
    fn choose_hit(&mut self, hit: Target, w: &mut Window, cx: &mut Context<Self>) {
        self.palette = None;
        match hit {
            Target::Action(command) => self.command(command, w, cx),
            Target::Page(i) => self.navigate(i, w, cx),
            Target::Tab(i) => {
                self.nav.select(i);
                self.focus_document(w, cx)
            }
            Target::Link(path) => self.hub_open(&path, w, cx),
            Target::Message(i) => {
                let page = self.nav.current();
                let d = &self.pages[page];
                d.scroll.scroll_to_top_of_item(i + usize::from(d.more));
                self.focus_document(w, cx)
            }
        }
        cx.notify()
    }
    pub(super) fn step_hit(&mut self, next: bool, cx: &mut Context<Self>) {
        let Some(p) = &self.palette else { return };
        let count = self.palette_rows(p).len();
        if count > 0 {
            let p = self.palette.as_mut().unwrap();
            p.selected = (p.selected + if next { 1 } else { count - 1 }) % count;
            cx.notify()
        }
    }
    fn palette_key(&mut self, e: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.palette.as_ref() else {
            return;
        };
        match e.keystroke.key.as_str() {
            "escape" => {
                self.palette = None;
                self.focus_document(w, cx)
            }
            "down" | "up" => self.step_hit(e.keystroke.key == "down", cx),
            "enter" => {
                if let Some((_, _, hit)) = self.palette_rows(p).get(p.selected) {
                    self.choose_hit(hit.clone(), w, cx)
                }
            }
            _ => return,
        }
        cx.stop_propagation();
    }
    pub(in crate::shell) fn palette_view(
        &self,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let rows = self.palette_rows(p);
        let mut list = div().flex().flex_col().p_2().gap_1();
        let active = p.selected.min(rows.len().saturating_sub(1));
        let start = active.saturating_sub(4).min(rows.len().saturating_sub(8));
        let total = rows.len();
        for (i, (name, kind, hit)) in rows.into_iter().enumerate().skip(start).take(8) {
            list = list.child(
                div()
                    .id(("palette-option", i))
                    .flex()
                    .items_center()
                    .gap_3()
                    .h(px(33.))
                    .px_3()
                    .rounded_md()
                    .cursor_pointer()
                    .when(i == active, |d| d.bg(rgb(0x234c7f)))
                    .when(i != active, |d| d.hover(|d| d.bg(rgb(BORDER))))
                    .child(div().flex_1().truncate().child(name))
                    .child(div().text_xs().text_color(rgb(MUTED)).child(kind))
                    .on_click(cx.listener(move |s, _, w, cx| s.choose_hit(hit.clone(), w, cx))),
            )
        }
        let mut panel = div()
            .id("command-palette")
            .flex()
            .flex_col()
            .w_full()
            .max_w(px(680.))
            .rounded_xl()
            .shadow_xl()
            .bg(rgb(SURFACE))
            .border_1()
            .border_color(rgb(BORDER))
            .occlude()
            .on_key_down(cx.listener(Self::palette_key))
            .child(
                div()
                    .p_3()
                    .child(Input::new(&p.editor).aria_label("Search commands and pages")),
            )
            .child(list.when(total == 0, |d| {
                d.child(div().p_3().text_color(rgb(MUTED)).child("No matches"))
            }));
        let info = if total == 0 {
            "Esc to close".into()
        } else {
            format!(
                "{} of {total}      ↑ ↓  Navigate      ↵  Open      Esc  Close",
                active + 1
            )
        };
        panel = panel.child(
            div()
                .px_4()
                .py_2()
                .border_t_1()
                .border_color(rgb(BORDER))
                .text_xs()
                .text_color(rgb(MUTED))
                .child(info),
        );
        div()
            .absolute()
            .inset_0()
            .occlude()
            .bg(black().opacity(0.32))
            .flex()
            .justify_center()
            .items_start()
            .pt(px(64.))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .id("dismiss-palette")
                    .on_click(cx.listener(|s, _, w, cx| {
                        s.palette = None;
                        s.focus_document(w, cx)
                    })),
            )
            .child(panel)
    }
}
