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
pub(in crate::shell) enum Pane {
    #[default]
    Home,
    Documents,
    Decks,
    Designs,
    Canvases,
    Sheets,
    Artifacts,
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
    pub(super) deck_title: Entity<InputState>,
    deck_theme: &'static str,
    deck_from: String,
    deck_outline: Entity<TextareaState>,
    outline_error: Option<String>,
    slide_starters: Vec<(String, String, i64)>,
    starters_loaded: bool,
    pub(super) design_prompt: Entity<InputState>,
    canvas_prompt: Entity<InputState>,
    canvases_list: Vec<Value>,
    sheet_title: Entity<InputState>,
    sheet_desc: Entity<InputState>,
    workbooks_list: Vec<Value>,
    artifacts_list: Vec<Value>,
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
        let deck_outline = cx.new(|cx| {
            TextareaState::new(w, cx)
                .rows(5)
                .placeholder("Title slide\nProblem & context\nProposed architecture\nRollout plan")
        });
        cx.observe(&deck_outline, |_, _, cx| cx.notify()).detach();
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
            deck_title: field(
                "Give it a title, or describe it and its persona drafts the slides…",
                w,
                cx,
                Some(Workspace::home_submit_deck),
            ),
            deck_theme: "light",
            deck_from: "blank".into(),
            deck_outline,
            outline_error: None,
            slide_starters: vec![
                ("pitch".into(), "Pitch Deck".into(), 6),
                ("architecture".into(), "Architecture Review".into(), 5),
                ("status".into(), "Weekly Update".into(), 4),
            ],
            starters_loaded: false,
            design_prompt: field(
                "Describe a flow or diagram, or paste a ticket key…",
                w,
                cx,
                Some(Workspace::home_submit_design),
            ),
            canvas_prompt: field(
                "Describe a collaborative doc or canvas for a persona to draft…",
                w,
                cx,
                Some(Workspace::home_submit_canvas),
            ),
            canvases_list: vec![],
            sheet_title: field(
                "Workbook title…",
                w,
                cx,
                Some(Workspace::home_submit_sheet_blank),
            ),
            sheet_desc: field(
                "Description (optional)",
                w,
                cx,
                Some(Workspace::home_submit_sheet_blank),
            ),
            workbooks_list: vec![],
            artifacts_list: vec![],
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
        self.outline_error = None;
        self.bases.close();
        cx.notify();
    }

    pub(in crate::shell) fn screen_label(&self) -> String {
        match &self.pane {
            Pane::Home => "Home".into(),
            Pane::Documents => "Documents".into(),
            Pane::Decks => "Decks".into(),
            Pane::Designs => "Designs".into(),
            Pane::Canvases => "Canvases".into(),
            Pane::Sheets => "Sheets".into(),
            Pane::Artifacts => "Artifacts".into(),
            Pane::Inbox => "Inbox".into(),
            Pane::Review => "Reviews".into(),
            Pane::Proposals => "Proposals".into(),
            Pane::Orphans => "Orphans".into(),
            Pane::Unresolved => "Unresolved".into(),
            Pane::Tag(t) => format!("#{t}"),
            Pane::Bases | Pane::Table => "Bases".into(),
        }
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
        self.load_home_artifacts(w, cx);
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

    pub(in crate::shell) fn open_knowledge_kind(
        &mut self,
        kind: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = match kind {
            "deck" | "decks" | "slides" => Pane::Decks,
            "design" | "designs" => Pane::Designs,
            "canvas" | "canvases" | "doc" | "docs" => Pane::Canvases,
            "sheet" | "sheets" => Pane::Sheets,
            "base" | "bases" => Pane::Bases,
            "artifact" | "artifacts" => Pane::Artifacts,
            _ => Pane::Documents,
        };
        self.go_note(super::Destination::Home, w, cx);
        self.knowledge.home.generation = self.knowledge.generation;
        self.select_home_pane(pane, w, cx);
    }

    pub(in crate::shell) fn select_home_pane(
        &mut self,
        pane: Pane,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_decks = pane == Pane::Decks;
        let is_canvases = pane == Pane::Canvases;
        let is_sheets = pane == Pane::Sheets;
        let is_bases = pane == Pane::Bases;
        let is_artifacts = pane == Pane::Artifacts;
        self.knowledge.home.navigate(pane, w, cx);
        if is_bases {
            self.open_bases(false, w, cx);
        } else if is_decks {
            self.load_home_slide_starters(w, cx);
        } else if is_canvases {
            self.load_home_canvases(w, cx);
        } else if is_sheets {
            self.load_home_workbooks(w, cx);
        } else if is_artifacts {
            self.load_home_artifacts(w, cx);
        }
    }

    fn load_home_slide_starters(&self, w: &mut Window, cx: &mut Cx) {
        if self.knowledge.home.starters_loaded || self.client.is_none() {
            return;
        }
        self.note_request(
            Method::GET,
            "/api/v1/slide-starters".into(),
            None,
            w,
            cx,
            |ws, res, _, cx| {
                if let Ok(val) = res
                    && let Some(arr) = val["starters"].as_array()
                {
                    let parsed: Vec<(String, String, i64)> = arr
                        .iter()
                        .filter_map(|s| {
                            Some((
                                s["key"].as_str()?.to_owned(),
                                s["name"].as_str()?.to_owned(),
                                s["slide_count"].as_i64().unwrap_or(0),
                            ))
                        })
                        .collect();
                    if !parsed.is_empty() {
                        ws.knowledge.home.slide_starters = parsed;
                        ws.knowledge.home.starters_loaded = true;
                    }
                    cx.notify();
                }
            },
        );
    }

    fn load_home_canvases(&self, w: &mut Window, cx: &mut Cx) {
        if self.client.is_none() {
            return;
        }
        self.note_request(
            Method::GET,
            "/api/v1/canvases".into(),
            None,
            w,
            cx,
            |ws, res, _, cx| {
                if let Ok(val) = res
                    && let Some(arr) = val["canvases"].as_array()
                {
                    ws.knowledge.home.canvases_list = arr
                        .iter()
                        .filter(|c| !matches!(c["kind"].as_str(), Some("deck" | "design")))
                        .cloned()
                        .collect();
                    cx.notify();
                }
            },
        );
    }

    fn load_home_workbooks(&self, w: &mut Window, cx: &mut Cx) {
        if self.client.is_none() {
            return;
        }
        self.note_request(
            Method::GET,
            "/api/v1/sheets".into(),
            None,
            w,
            cx,
            |ws, res, _, cx| {
                if let Ok(val) = res
                    && let Some(arr) = val["workbooks"].as_array()
                {
                    ws.knowledge.home.workbooks_list = arr.clone();
                    cx.notify();
                }
            },
        );
    }

    fn load_home_artifacts(&self, w: &mut Window, cx: &mut Cx) {
        if self.client.is_none() {
            return;
        }
        self.note_request(
            Method::GET,
            "/api/v1/artifacts".into(),
            None,
            w,
            cx,
            |ws, res, _, cx| {
                if let Ok(val) = res
                    && let Some(arr) = val["artifacts"].as_array()
                {
                    ws.knowledge.home.artifacts_list = arr.clone();
                    cx.notify();
                }
            },
        );
    }

    pub(super) fn home_submit_deck(&mut self, w: &mut Window, cx: &mut Cx) {
        let h = &mut self.knowledge.home;
        if h.writing {
            return;
        }
        let raw_title = h.deck_title.read(cx).value().trim().to_owned();
        let theme = h.deck_theme;
        let from = h.deck_from.clone();
        let brief = from == "blank" && kn::is_deck_brief(&raw_title);

        let (title, starter, query_pair): (String, String, Option<(&'static str, String)>) = if from
            == "outline"
        {
            let raw_outline = h.deck_outline.read(cx).value().to_string();
            let split = kn::split_outline(&raw_outline, &raw_title);
            if split.slides.is_empty() {
                h.outline_error = Some("Add at least one line for a slide after the title.".into());
                cx.notify();
                return;
            }
            h.outline_error = None;
            (
                if split.title.is_empty() {
                    "Untitled deck".into()
                } else {
                    split.title
                },
                String::new(),
                Some(("outline", split.slides)),
            )
        } else if from != "blank" {
            (
                if raw_title.is_empty() {
                    "Untitled deck".into()
                } else {
                    raw_title
                },
                from,
                None,
            )
        } else if brief {
            (
                "Untitled deck".into(),
                String::new(),
                Some(("brief", raw_title)),
            )
        } else {
            (
                if raw_title.is_empty() {
                    "Untitled deck".into()
                } else {
                    raw_title
                },
                String::new(),
                None,
            )
        };

        h.writing = true;
        h.error = None;
        let mut payload = json!({ "title": title, "theme": theme });
        if !starter.is_empty() {
            payload["starter"] = json!(starter);
        }
        self.note_request(
            Method::POST,
            "/api/v1/slides".into(),
            Some(payload),
            w,
            cx,
            move |ws, res, w, cx| {
                ws.knowledge.home.writing = false;
                match res {
                    Ok(val) => {
                        let cid = val["id"]
                            .as_str()
                            .or_else(|| val["canvas"]["id"].as_str())
                            .unwrap_or("")
                            .to_owned();
                        if valid(&cid) {
                            ws.knowledge
                                .home
                                .deck_title
                                .update(cx, |s, cx| s.set_value("", w, cx));
                            ws.knowledge
                                .home
                                .deck_outline
                                .update(cx, |s, cx| s.set_value("", w, cx));
                            ws.refresh_explorer(w, cx);
                            let mut href = format!("/apps/slides/{cid}");
                            if let Some((k, v)) = query_pair {
                                let qs = url::form_urlencoded::Serializer::new(String::new())
                                    .append_pair(k, &v)
                                    .finish();
                                href.push('?');
                                href.push_str(&qs);
                            }
                            ws.hub_open(&href, w, cx);
                        } else {
                            ws.knowledge.home.error =
                                Some("Server returned an invalid deck ID.".into());
                        }
                    }
                    Err(e) => ws.knowledge.home.error = Some(e.into()),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    pub(super) fn home_submit_design(&mut self, w: &mut Window, cx: &mut Cx) {
        let prompt = self
            .knowledge
            .home
            .design_prompt
            .read(cx)
            .value()
            .trim()
            .to_owned();
        let is_brief = !prompt.is_empty() && kn::is_design_brief(&prompt);
        let title = if is_brief {
            kn::design_brief_title(&prompt)
        } else {
            prompt.clone()
        };
        self.home_create_design("blank", title, is_brief.then_some(prompt), w, cx);
    }

    pub(super) fn home_create_design(
        &mut self,
        starter: &str,
        title: String,
        brief: Option<String>,
        w: &mut Window,
        cx: &mut Cx,
    ) {
        let h = &mut self.knowledge.home;
        if h.writing {
            return;
        }
        h.writing = true;
        h.error = None;
        let payload = json!({
            "starter": starter,
            "title": title,
        });
        self.note_request(
            Method::POST,
            "/api/v1/designs".into(),
            Some(payload),
            w,
            cx,
            move |ws, res, w, cx| {
                ws.knowledge.home.writing = false;
                match res {
                    Ok(val) => {
                        let cid = val["id"]
                            .as_str()
                            .or_else(|| val["canvas"]["id"].as_str())
                            .unwrap_or("")
                            .to_owned();
                        if valid(&cid) {
                            ws.knowledge
                                .home
                                .design_prompt
                                .update(cx, |s, cx| s.set_value("", w, cx));
                            ws.refresh_explorer(w, cx);
                            let mut href = format!("/apps/designs/{cid}");
                            if let Some(b) = brief.filter(|s| !s.is_empty()) {
                                let qs = url::form_urlencoded::Serializer::new(String::new())
                                    .append_pair("brief", &b)
                                    .finish();
                                href.push('?');
                                href.push_str(&qs);
                            }
                            ws.hub_open(&href, w, cx);
                        } else {
                            ws.knowledge.home.error =
                                Some("Server returned an invalid design ID.".into());
                        }
                    }
                    Err(e) => ws.knowledge.home.error = Some(e.into()),
                }
                cx.notify();
            },
        );
        cx.notify();
    }

    pub(super) fn home_submit_canvas(&mut self, w: &mut Window, cx: &mut Cx) {
        let raw = self
            .knowledge
            .home
            .canvas_prompt
            .read(cx)
            .value()
            .trim()
            .to_owned();
        let title = if raw.is_empty() {
            "Untitled canvas".to_owned()
        } else {
            raw
        };
        self.knowledge
            .home
            .canvas_prompt
            .update(cx, |s, cx| s.set_value("", w, cx));
        self.new_in_space(None, w, cx);
        let idx = self.nav.current();
        self.pages[idx].editor.update(cx, |s, cx| {
            s.set_value(
                format!("Create a collaborative markdown canvas titled \"{title}\"."),
                w,
                cx,
            );
            s.focus(w, cx);
        });
        cx.notify();
    }

    pub(super) fn home_submit_sheet_blank(&mut self, w: &mut Window, cx: &mut Cx) {
        self.home_create_sheet("blank", w, cx);
    }

    pub(super) fn home_create_sheet(&mut self, starter: &str, w: &mut Window, cx: &mut Cx) {
        let h = &mut self.knowledge.home;
        if h.writing {
            return;
        }
        let raw_title = h.sheet_title.read(cx).value().trim().to_owned();
        let desc = h.sheet_desc.read(cx).value().trim().to_owned();
        let default_title = match starter {
            "budget" => "Monthly Budget",
            "tracker" => "Project Tracker",
            _ => "Untitled Sheet",
        };
        let title = if raw_title.is_empty() {
            default_title.to_owned()
        } else {
            raw_title
        };
        let sheets = match starter {
            "budget" => json!([{
                "name": "Budget",
                "cells": {
                    "A1": {"raw": "Category", "format": {"bold": true}},
                    "B1": {"raw": "Planned", "format": {"bold": true}},
                    "C1": {"raw": "Actual", "format": {"bold": true}},
                    "D1": {"raw": "Delta", "format": {"bold": true}},
                    "A2": {"raw": "Infrastructure"},
                    "B2": {"raw": "450"},
                    "C2": {"raw": "410"},
                    "D2": {"raw": "=B2-C2"}
                }
            }]),
            "tracker" => json!([{
                "name": "Tasks",
                "cells": {
                    "A1": {"raw": "Milestone", "format": {"bold": true}},
                    "B1": {"raw": "Owner", "format": {"bold": true}},
                    "C1": {"raw": "Status", "format": {"bold": true}},
                    "A2": {"raw": "Launch"},
                    "B2": {"raw": "Judy"},
                    "C2": {"raw": "Active"}
                }
            }]),
            _ => json!([]),
        };
        h.writing = true;
        h.error = None;
        self.note_request(
            Method::POST,
            "/api/v1/sheets".into(),
            Some(json!({
                "title": title,
                "description": desc,
                "sheets": sheets,
            })),
            w,
            cx,
            move |ws, res, w, cx| {
                ws.knowledge.home.writing = false;
                match res {
                    Ok(val) => {
                        let wid = val["workbook"]["id"]
                            .as_str()
                            .or_else(|| val["id"].as_str())
                            .unwrap_or("")
                            .to_owned();
                        if valid(&wid) {
                            ws.knowledge
                                .home
                                .sheet_title
                                .update(cx, |s, cx| s.set_value("", w, cx));
                            ws.knowledge
                                .home
                                .sheet_desc
                                .update(cx, |s, cx| s.set_value("", w, cx));
                            ws.refresh_explorer(w, cx);
                            ws.hub_open(&format!("/sheets/{wid}"), w, cx);
                        } else {
                            ws.knowledge.home.error =
                                Some("Server returned an invalid workbook ID.".into());
                        }
                    }
                    Err(e) => ws.knowledge.home.error = Some(e.into()),
                }
                cx.notify();
            },
        );
        cx.notify();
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
