//! Per-document turn history and the live activity dock.
use super::*;
use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
    time::Duration,
};
use vesper_client_scenes::character::ScCharacterState as State;
use vesper_transport::Method;

mod scene;
mod steps;
use steps::{Run, Step};

#[derive(Default)]
pub(super) struct Activity {
    epoch: Rc<()>,
    busy: bool,
    show_live: bool,
    live: Option<String>,
    runs: HashMap<String, Run>,
    expanded: HashSet<(String, u64)>,
    stage: scene::Stage,
    characters: HashMap<String, String>,
    fetching: bool,
}

fn valid(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
}

fn apply_character(meta: &mut Value, characters: &HashMap<String, String>) -> bool {
    let p = &meta["persona"];
    if p["has_character"] != true || p["character_svg"].is_string() {
        return false;
    }
    let Some(id) = p["id"].as_str() else {
        return false;
    };
    if let Some(svg) = characters.get(id) {
        meta["persona"]["character_svg"] = Value::String(svg.clone());
        return false;
    }
    true
}

fn hydrate(doc: &mut Document) -> bool {
    let mut missing = apply_character(&mut doc.extra, &doc.activity.characters);
    for m in &mut doc.meta {
        missing |= apply_character(m, &doc.activity.characters);
    }
    missing
}

impl Workspace {
    pub(super) fn sync_activity(&mut self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        let doc = &mut self.pages[i];
        if doc.deleted {
            return;
        }
        let Some(chat) = doc.existing.clone().filter(|s| valid(s)) else {
            return;
        };
        let busy = doc.session.as_ref().is_some_and(|s| s.busy);
        let a = &mut doc.activity;
        if busy && a.busy {
            return;
        }
        // An interrupted read must stay retryable when this turn changes runs.
        for history in a.runs.values_mut() {
            if history.loading {
                history.loading = false;
                history.failed = true;
            }
        }
        a.epoch = Rc::new(());
        a.busy = busy;
        a.show_live = false;
        a.stage = Default::default();
        let previous = a.live.take();
        let recent = doc.items.iter().rev().find_map(|m| m.run_id.clone());
        self.sync_characters(i, w, cx);
        if busy {
            self.find_live_run(i, chat, w, cx);
        } else if let Some(run) = recent.or(previous) {
            self.read_activity(i, run, w, cx);
        }
    }

    fn sync_characters(&mut self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        let doc = &mut self.pages[i];
        if !hydrate(doc) || doc.activity.fetching {
            return;
        }
        doc.activity.fetching = true;
        let chat = doc.existing.clone();
        self.request(
            Method::GET,
            "/api/v1/personas".into(),
            None,
            w,
            cx,
            move |this, result, _, _| {
                let Some(doc) = this.pages.get_mut(i).filter(|d| d.existing == chat) else {
                    return;
                };
                doc.activity.fetching = false;
                if let Ok(v) = result {
                    for p in v["personas"]
                        .as_array()
                        .or_else(|| v.as_array())
                        .into_iter()
                        .flatten()
                    {
                        if let (Some(id), Some(svg)) = (
                            p["id"].as_str(),
                            p["character_svg"].as_str().filter(|s| s.len() <= 32768),
                        ) {
                            doc.activity.characters.insert(id.into(), svg.into());
                        }
                    }
                    hydrate(doc);
                }
            },
        );
    }

    fn find_live_run(&mut self, i: usize, chat: String, w: &mut Window, cx: &mut Context<Self>) {
        let epoch = self.pages[i].activity.epoch.clone();
        self.request(
            Method::GET,
            format!("/api/v1/chats/{chat}"),
            None,
            w,
            cx,
            move |this, result, w, cx| {
                let Some(doc) = this
                    .pages
                    .get_mut(i)
                    .filter(|d| Rc::ptr_eq(&d.activity.epoch, &epoch) && !d.deleted)
                else {
                    return;
                };
                if let Ok(v) = result {
                    if v["persona"].is_object() {
                        doc.extra["persona"] = v["persona"].clone();
                    }
                    doc.activity.live = v["current_run_id"]
                        .as_str()
                        .filter(|s| valid(s))
                        .map(str::to_owned);
                    let run = doc.activity.live.clone();
                    this.sync_characters(i, w, cx);
                    if let Some(run) = run {
                        this.read_activity(i, run, w, cx);
                        return;
                    }
                }
                this.poll_activity(i, w, cx);
            },
        );
    }

    fn poll_activity(&self, i: usize, w: &mut Window, cx: &mut Context<Self>) {
        let epoch = self.pages[i].activity.epoch.clone();
        cx.spawn_in(w, async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1200))
                .await;
            let _ = this.update_in(cx, |this, w, cx| {
                let Some(doc) = this.pages.get(i).filter(|d| {
                    Rc::ptr_eq(&d.activity.epoch, &epoch)
                        && !d.deleted
                        && d.session.as_ref().is_some_and(|s| s.busy)
                }) else {
                    return;
                };
                if let Some(run) = doc.activity.live.clone() {
                    this.read_activity(i, run, w, cx);
                } else if let Some(chat) = doc.existing.clone() {
                    this.find_live_run(i, chat, w, cx);
                }
            });
        })
        .detach();
    }

    fn read_activity(&mut self, i: usize, run: String, w: &mut Window, cx: &mut Context<Self>) {
        if !valid(&run) {
            return;
        }
        let a = &mut self.pages[i].activity;
        let epoch = a.epoch.clone();
        let history = a.runs.entry(run.clone()).or_default();
        if history.loading {
            return;
        }
        history.loading = true;
        let cursor = history.cursor;
        self.request(
            Method::GET,
            format!("/api/v1/runs/{run}?after={cursor}"),
            None,
            w,
            cx,
            move |this, result, w, cx| {
                let Some(doc) = this
                    .pages
                    .get_mut(i)
                    .filter(|d| Rc::ptr_eq(&d.activity.epoch, &epoch) && !d.deleted)
                else {
                    return;
                };
                let live = doc.activity.live.as_ref() == Some(&run);
                let history = doc.activity.runs.entry(run.clone()).or_default();
                history.loading = false;
                match result {
                    Ok(data) => {
                        history.ingest(&data);
                        // GET /runs/{id}?after= returns at most 1000 events.
                        if history.cursor > cursor
                            && data["events"]
                                .as_array()
                                .is_some_and(|events| events.len() == 1000)
                        {
                            this.read_activity(i, run, w, cx);
                            return;
                        }
                    }
                    Err(_) => history.failed = true,
                }
                if live {
                    if history.active.is_none() {
                        doc.activity.live = None;
                    }
                    this.poll_activity(i, w, cx);
                }
            },
        );
    }

    pub(super) fn activity_strip(
        &self,
        i: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let d = &self.pages[i];
        let Some(session) = d.session.as_ref().filter(|s| s.busy && !d.deleted) else {
            return div();
        };
        let a = &d.activity;
        let calls = a
            .live
            .as_ref()
            .and_then(|id| a.runs.get(id))
            .and_then(|run| run.turns.get(&run.active?))
            .map(Vec::as_slice)
            .unwrap_or_default();
        let active = calls.iter().rev().find(|s| s.done.is_none());
        let (kind, label, state) = if let Some(call) = active {
            call.scene
        } else if session.partial.is_some() {
            ("writing-reply", "Writing a reply", State::Creating)
        } else if !calls.is_empty() {
            ("next-step", "Planning the next step", State::Thinking)
        } else {
            ("thinking", "Thinking", State::Thinking)
        };
        let author = d.speaker(self.account.demo);
        let avatar = character::portrait(usize::MAX - i, &author, &d.extra["persona"], state);
        let mut info = div().flex_1().min_w_0().flex().flex_col().gap_1().child(
            div()
                .truncate()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .child(format!("{author} · {label}")),
        );
        if let Some(call) = active.or(calls.last()) {
            info = info.child(
                div()
                    .truncate()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .child(call.description()),
            );
        }
        let mut card = div()
            .w_full()
            .max_w(px(768.))
            .flex()
            .items_center()
            .gap_3()
            .p_2()
            .bg(rgb(SURFACE))
            .border_1()
            .border_color(rgb(BORDER))
            .rounded_lg()
            .child(
                a.stage
                    .view(i, kind, self.hub.appearance.still || cx.reduce_motion()),
            )
            .child(avatar)
            .child(info);
        if !calls.is_empty() {
            card = card.child(
                Button::new("live-calls")
                    .ghost()
                    .small()
                    .label(steps::count(calls.len()))
                    .tooltip("Toggle live tool calls")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let a = &mut this.pages[i].activity;
                        a.show_live = !a.show_live;
                        cx.notify();
                    })),
            );
        }
        let mut dock = div().flex().flex_col().items_center().px_6().py_1();
        if a.show_live && !calls.is_empty() {
            dock = dock.child(
                div()
                    .id(("live-steps", i))
                    .max_h(px(150.))
                    .w_full()
                    .max_w(px(768.))
                    .overflow_y_scroll()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .children(calls.iter().rev().map(Step::row)),
            );
        }
        dock.child(card)
    }

    pub(super) fn turn_steps(
        &self,
        i: usize,
        n: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let doc = &self.pages[i];
        let Some(m) = doc.meta.get(n) else {
            return div();
        };
        let (Some(id), Some(seq)) = (
            m["run_id"].as_str().filter(|s| valid(s)),
            m["turn_seq"].as_u64(),
        ) else {
            return div();
        };
        if m["role"] == "user" {
            return div();
        }
        let key = (id.to_string(), seq);
        let a = &doc.activity;
        let history = a.runs.get(id);
        let calls = history.and_then(|h| h.turns.get(&seq));
        let expanded = a.expanded.contains(&key);
        let mut row = div()
            .w_full()
            .max_w(px(758.))
            .mt_2()
            .mb_1()
            .pl(px(40.))
            .flex()
            .flex_col()
            .text_xs()
            .text_color(rgb(MUTED));
        let Some(calls) = calls.filter(|v| !v.is_empty()) else {
            if history.is_some_and(|h| h.loading || !h.failed) {
                return div();
            }
            return row.child(
                Button::new(("load-steps", n))
                    .small()
                    .ghost()
                    .label(if history.is_some() {
                        "Retry loading activity"
                    } else {
                        "Show activity"
                    })
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.pages[i].activity.expanded.insert(key.clone());
                        this.read_activity(i, key.0.clone(), w, cx);
                    })),
            );
        };
        let failures = calls.iter().filter(|c| c.done == Some(false)).count();
        let mut summary = steps::count(calls.len());
        if failures > 0 {
            summary.push_str(&format!(" · {failures} failed"));
        }
        if let Some(seconds) = history.and_then(|h| h.elapsed.get(&seq)) {
            summary.push_str(&format!(" · {seconds:.1} s"));
        }
        use gpui_kit_assets::IconName as Glyph;
        row = row.child(
            div().flex().items_center().gap_2().child(
                Button::new(("steps", n))
                    .small()
                    .ghost()
                    .icon(style::icon(
                        Glyph::Activity,
                        if failures > 0 { style::RED } else { MUTED },
                        15.,
                    ))
                    .text_color(rgb(MUTED))
                    .label(summary)
                    .tooltip(steps::summary(calls))
                    .child(style::icon(
                        if expanded {
                            Glyph::ChevronDown
                        } else {
                            Glyph::ChevronRight
                        },
                        MUTED,
                        13.,
                    ))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let open = &mut this.pages[i].activity.expanded;
                        if !open.remove(&key) {
                            open.insert(key.clone());
                        }
                        cx.notify();
                    })),
            ),
        );
        if expanded {
            row = row.child(style::enter(
                ("turn-activity", n),
                div().children(calls.iter().map(Step::row)),
                160,
                -4.,
                self.hub.appearance.still || cx.reduce_motion(),
            ));
        }
        row
    }
}

#[cfg(feature = "snapshots")]
impl Activity {
    pub(super) fn sample_turn(&mut self) {
        use serde_json::json;
        let mut events = vec![];
        for (i, name) in ["read_page", "code_callers", "run_tests"]
            .iter()
            .enumerate()
        {
            events.push(json!({"seq":i*2+1,"turn_seq":1,"type":"tool_call","payload":{"id":name,"tool":name}}));
            events.push(json!({"seq":i*2+2,"turn_seq":1,"type":"tool_result","payload":{"id":name,"is_error":i==2}}));
        }
        self.runs.entry("test".into()).or_default().ingest(&json!({"turns":[{"seq":1,"started_at":"2026-01-01T00:00:00Z","finished_at":"2026-01-01T00:00:08.2Z","status":"failed"}],"events":events}));
    }
}
