use super::*;
use crate::shell::style as hig;
use gpui_component::{Icon, input::InputEvent};
use gpui_kit_assets::IconName as Glyph;
use jiff::{Timestamp, Zoned};
use serde::Deserialize;
use std::collections::HashSet;
use vesper_client_knowledge::core::{
    inbox, shell as kn,
    types::{KnowledgeNetworkWire as Network, KnowledgePageRowDto as Note},
};

mod bases;
mod data;
#[cfg(test)]
mod tests;
mod view;

use data::{Feed, Vault};

const API: &str = "/api/v1/knowledge";
const ACCENT: u32 = hig::BLUE;
const DIM: u32 = hig::SOFT;
const LINE: u32 = hig::LINE;
const HOVER: u32 = hig::HOVER;

type Cx<'a> = Context<'a, Workspace>;

#[derive(Clone, Default, PartialEq)]
enum Pane {
    #[default]
    Home,
    Documents,
    Inbox,
    Review,
    Proposals,
    Orphans,
    Unresolved,
    Tag(String),
    Bases,
    Table,
}

pub(in crate::shell) struct Home {
    pane: Pane,
    vault: Vault,
    incoming: Option<Vault>,
    generation: u64,
    refresh: u64,
    loading: usize,
    failed: Vec<String>,
    error: Option<String>,
    notice: Option<String>,
    writing: bool,
    title: Entity<InputState>,
    capture: Entity<TextareaState>,
    capturing: bool,
    filing: Option<String>,
    folder: Entity<InputState>,
    filter: Entity<InputState>,
    visible: usize,
    bases: bases::Bases,
}

fn field(
    placeholder: &'static str,
    w: &mut Window,
    cx: &mut Cx,
    submit: Option<fn(&mut Workspace, &mut Window, &mut Cx)>,
) -> Entity<InputState> {
    let input = cx.new(|cx| InputState::new(w, cx).placeholder(placeholder));
    cx.subscribe_in(&input, w, move |ws, _, event: &InputEvent, w, cx| {
        if matches!(event, InputEvent::PressEnter { .. })
            && let Some(action) = submit
        {
            action(ws, w, cx);
            cx.notify();
        }
        if matches!(event, InputEvent::Change) {
            cx.notify();
        }
    })
    .detach();
    input
}

impl Home {
    pub(in crate::shell) fn new(w: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let capture = cx.new(|cx| {
            TextareaState::new(w, cx)
                .rows(5)
                .placeholder("First line for the title, then your note…")
        });
        cx.observe(&capture, |_, _, cx| cx.notify()).detach();
        Self {
            pane: Pane::Home,
            vault: Vault::default(),
            incoming: None,
            generation: 0,
            refresh: 0,
            loading: 0,
            failed: vec![],
            error: None,
            notice: None,
            writing: false,
            title: field(
                "Give it a title…",
                w,
                cx,
                Some(Workspace::home_new_document),
            ),
            capture,
            capturing: false,
            filing: None,
            folder: field(
                "Folder, e.g. Projects/Research",
                w,
                cx,
                Some(Workspace::home_file),
            ),
            filter: field("Filter…", w, cx, None),
            visible: 50,
            bases: bases::Bases::new(w, cx),
        }
    }

    fn navigate(&mut self, pane: Pane, w: &mut Window, cx: &mut Cx) {
        self.pane = pane;
        self.filter.update(cx, |s, cx| s.set_value("", w, cx));
        self.visible = 50;
        self.capturing = false;
        self.filing = None;
        self.error = None;
        self.notice = None;
        self.bases.close();
        cx.notify();
    }
}

impl Workspace {
    pub(in crate::shell) fn refresh_home(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        // Live updates use this entry point too. Preserve the active form, filter
        // and table until the parent explicitly navigates back to Home.
        let h = &mut self.knowledge.home;
        if h.generation != self.knowledge.generation {
            h.generation = self.knowledge.generation;
            h.navigate(Pane::Home, w, cx);
        }
        self.home_load(w, cx);
    }

    fn home_load(&mut self, w: &mut Window, cx: &mut Cx) {
        let home = &mut self.knowledge.home;
        home.refresh += 1;
        // Keep the last complete view visible during a background refresh.
        home.incoming = (home.refresh > 1).then(Vault::default);
        home.failed.clear();
        home.loading = Feed::ALL.len();
        for feed in Feed::ALL {
            self.home_fetch(feed, 0, w, cx);
        }
        cx.notify();
    }

    fn home_fetch(&self, feed: Feed, offset: usize, w: &mut Window, cx: &mut Cx) {
        let refresh = self.knowledge.home.refresh;
        self.note_request(
            Method::GET,
            feed.path(offset),
            None,
            w,
            cx,
            move |ws, result, w, cx| {
                let home = &mut ws.knowledge.home;
                if refresh != home.refresh {
                    return;
                }
                let vault = home.incoming.as_mut().unwrap_or(&mut home.vault);
                match result.and_then(|value| vault.accept(feed, value)) {
                    Ok(Some(next)) => {
                        ws.home_fetch(feed, offset + next, w, cx);
                        return;
                    }
                    Ok(None) => {}
                    Err(error) => home.failed.push(format!("{} · {error}", feed.label())),
                }
                home.loading -= 1;
                if home.loading == 0
                    && let Some(vault) = home.incoming.take()
                {
                    home.vault = vault;
                }
            },
        );
    }

    fn home_new_document(&mut self, w: &mut Window, cx: &mut Cx) {
        self.home_template("", w, cx);
    }

    fn home_template(&mut self, name: &str, w: &mut Window, cx: &mut Cx) {
        let title = self.knowledge.home.title.read(cx).value();
        self.home_post("pages", data::document_input(&title, name), w, cx);
    }

    fn home_today(&mut self, w: &mut Window, cx: &mut Cx) {
        self.home_post(
            "daily",
            json!({"date":Zoned::now().date().to_string()}),
            w,
            cx,
        );
    }

    pub(in crate::shell) fn quick_capture(&mut self, w: &mut Window, cx: &mut Cx) {
        let home = &mut self.knowledge.home;
        home.capturing = true;
        home.capture.update(cx, |s, cx| s.focus(w, cx));
    }
    fn home_capture(&mut self, w: &mut Window, cx: &mut Cx) {
        let draft = self.knowledge.home.capture.read(cx).value();
        if let Some(input) = kn::capture_input(&draft) {
            self.home_post("capture", json!(input), w, cx);
        }
    }

    fn home_file(&mut self, w: &mut Window, cx: &mut Cx) {
        let home = &self.knowledge.home;
        let Some(id) = &home.filing else {
            return;
        };
        let folder = inbox::sanitized_folder(&home.folder.read(cx).value());
        if !folder.is_empty()
            && home
                .vault
                .summary
                .inbox_captures
                .iter()
                .any(|p| p.id == *id)
        {
            let id = vesper_client_knowledge::core::types::percent_encode_unreserved(id);
            self.home_post(&format!("pages/{id}/file"), json!({"folder":folder}), w, cx);
        }
    }

    fn home_post(&mut self, route: &str, body: Value, w: &mut Window, cx: &mut Cx) {
        let home = &mut self.knowledge.home;
        if home.writing || self.knowledge.saving {
            return;
        }
        home.writing = true;
        home.error = None;
        home.notice = None;
        let generation = self.knowledge.generation;
        let pane = home.pane.clone();
        let capture = route == "capture";
        let filing = route.ends_with("/file");
        let document = route == "pages";
        self.note_request(
            Method::POST,
            format!("{API}/{route}"),
            Some(body),
            w,
            cx,
            move |ws, result, w, cx| {
                let home = &mut ws.knowledge.home;
                home.writing = false;
                let id = match result.and_then(|v| {
                    v["id"]
                        .as_str()
                        .filter(|id| valid(id))
                        .map(str::to_owned)
                        .ok_or("Missing page ID")
                }) {
                    Ok(id) => id,
                    Err(e) => {
                        home.error = Some(e.into());
                        return;
                    }
                };
                if capture {
                    home.capture.update(cx, |s, cx| s.set_value("", w, cx));
                }
                if document {
                    home.title.update(cx, |s, cx| s.set_value("", w, cx));
                }
                let active = generation == ws.knowledge.generation
                    && pane == home.pane
                    && ws.nav.current() == NOTE
                    && !ws.knowledge.graph_open
                    && !ws.knowledge.loading
                    && ws.knowledge.id.is_none();
                ws.refresh_explorer(w, cx);
                if active && !capture && !filing {
                    ws.open_note(id, w, cx);
                } else if ws.knowledge.id.is_none() {
                    let home = &mut ws.knowledge.home;
                    if capture {
                        home.capturing = false;
                    }
                    if filing {
                        home.filing = None;
                    }
                    home.notice = Some(
                        if capture {
                            "Captured to Inbox"
                        } else if filing {
                            "Capture filed"
                        } else {
                            "Page saved"
                        }
                        .into(),
                    );
                    ws.home_load(w, cx);
                }
            },
        );
        cx.notify();
    }
}

fn stack() -> Div {
    div()
        .flex()
        .flex_col()
        .min_w_0()
        .flex_shrink_0()
        .gap(px(8.))
}
fn row() -> Div {
    div().flex().items_center().min_w_0().gap(px(8.))
}
fn card() -> Div {
    div()
        .rounded(px(10.))
        .bg(rgb(SURFACE))
        .border_1()
        .border_color(rgb(LINE))
}
fn muted(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(12.))
        .text_color(rgb(DIM))
        .child(text.into())
}
fn section(text: impl Into<SharedString>) -> Div {
    muted(text).font_weight(FontWeight::BOLD).text_size(px(11.))
}
fn heading(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(25.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text.into())
}
fn action(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    cx: &mut Cx,
    on_click: impl Fn(&mut Workspace, &mut Window, &mut Cx) + 'static,
) -> Button {
    Button::new(id)
        .small()
        .label(label)
        .on_click(cx.listener(move |ws, _, w, cx| {
            on_click(ws, w, cx);
            cx.notify();
        }))
}
fn go(id: &'static str, label: &'static str, pane: Pane, cx: &mut Cx) -> Button {
    action(id, label, cx, move |ws, w, cx| {
        ws.knowledge.home.navigate(pane.clone(), w, cx)
    })
}
fn input(state: &Entity<InputState>, disabled: bool) -> Div {
    div()
        .min_w_0()
        .flex_1()
        .child(Input::new(state).small().disabled(disabled))
}
