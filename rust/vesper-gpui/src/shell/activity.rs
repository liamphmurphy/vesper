//! Per-document turn history and the live activity dock.
use super::*;
use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
    time::Duration,
};
use vesper_client_scenes::character::ScCharacterState as State;
use vesper_transport::Method;

mod gates;
mod lanes;
mod log;
mod progress;
mod rows;
mod scene;
mod steps;
#[cfg(test)]
mod tests;
pub(super) use steps::Run as ExportRun;
use steps::{Run, Step};

/// Copy shown on the live activity card when no tool calls or reply text have
/// arrived yet: distinguishes a queued turn waiting for an open runner slot
/// from a running turn that is actively thinking. Only attributes a `host`
/// backend to `"This Mac"` when talking to the embedded local server.
fn waiting_status(
    queued: bool,
    backend: Option<&str>,
    embedded: bool,
) -> (&'static str, &'static str, Option<&'static str>) {
    if !queued {
        return ("thinking", "Thinking", None);
    }
    let detail = match (embedded, backend) {
        (true, Some("host")) => "Waiting for an open slot on This Mac",
        (_, Some("contained")) => "Waiting for an open contained host slot",
        (_, Some("microvm")) => "Waiting for an open microVM slot",
        _ => "Waiting for an open runner slot",
    };
    ("thinking", "Queued", Some(detail))
}

#[derive(Default)]
pub(super) struct Activity {
    epoch: Rc<()>,
    busy: bool,
    log: log::State,
    reports: HashMap<String, Vec<gates::Gate>>,
    gate_toggles: HashMap<String, bool>,
    live: Option<String>,
    runs: HashMap<String, Run>,
    reviewed_memory: HashSet<String>,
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
        a.log.live_collapsed = false;
        a.log.scroll = ScrollHandle::new();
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
                    if v["execution_backend"].is_string() {
                        doc.extra["execution_backend"] = v["execution_backend"].clone();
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
                #[cfg(target_os = "macos")]
                if this.desktop.embedded && this.nav.current() == i && !doc.activity.has_steps() {
                    host::send("sandbox-prep", cx);
                }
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
                        let running = history
                            .active
                            .and_then(|seq| history.cards.get(&seq))
                            .and_then(|c| c.gate.as_ref())
                            .is_some_and(gates::Gate::running);
                        history.ingest(&data);
                        if live
                            && running
                            && let Some(gate) = history
                                .active
                                .and_then(|seq| history.cards.get_mut(&seq))
                                .and_then(|c| c.gate.as_mut())
                        {
                            gate.hold_success(&doc.scroll, cx);
                        }
                        if live && history.cursor != cursor {
                            let follow = doc.scroll.at_end();
                            let n = doc.scroll.state.item_count();
                            if n > 0 {
                                doc.scroll.state.remeasure_items(n - 1..n);
                            }
                            if follow {
                                doc.scroll.scroll_to_bottom();
                                let scroll = &doc.activity.log.scroll;
                                if scroll.max_offset().y + scroll.offset().y <= px(4.) {
                                    scroll.scroll_to_bottom();
                                }
                            }
                        } else if !live {
                            doc.scroll.invalidate();
                        }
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
                    if history.active.is_none() && !history.queued {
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
        let Some(session) = d
            .session
            .as_ref()
            .filter(|s| s.busy && !d.deleted && !d.pending_send())
        else {
            return div();
        };
        let a = &d.activity;
        // When the live work log is open in the transcript, its unified header
        // already renders the active SVG scene so we avoid duplicating it here.
        if a.has_steps() && !a.log.live_collapsed {
            return div();
        }
        let live_run = a.live.as_ref().and_then(|id| a.runs.get(id));
        let calls = live_run
            .and_then(|run| run.turns.get(&run.active?))
            .map(Vec::as_slice)
            .unwrap_or_default();
        let queued = live_run.is_some_and(|run| run.show_queued(jiff::Timestamp::now()));
        #[cfg(target_os = "macos")]
        if self.desktop.embedded
            && !a.has_steps()
            && session.partial.is_none()
            && let Some(card) = progress::sandbox(&self.desktop.sandbox_prep, cx)
        {
            return div().flex().justify_center().px_6().py_1().child(card);
        }
        let active = calls.iter().rev().find(|s| {
            s.done.is_none() && !vesper_client_store::turn_activity::events::is_bookkeeping(&s.tool)
        });
        let reply = live_run
            .and_then(|run| {
                run.reply
                    .as_ref()
                    .filter(|(seq, _)| Some(*seq) == run.active)
                    .map(|(_, s)| s)
            })
            .filter(|s| s.kind != "thinking");
        // The answer has its own live cursor and compact composer status.
        // Keep the full activity strip for tools and the pre-answer wait.
        if session.interrupted() || (session.partial.is_some() && active.is_none()) {
            return div();
        }
        let completed;
        let mut detail = None;
        let (kind, label) = if let Some(call) = active {
            detail = Some(call.live_detail());
            (call.scene.kind.as_str(), call.heading())
        } else if let Some(s) = reply {
            (s.kind.as_str(), s.phrase.as_str())
        } else if let Some(call) = calls
            .iter()
            .rev()
            .find(|s| !vesper_client_store::turn_activity::events::is_bookkeeping(&s.tool))
            .filter(|s| s.just_finished(jiff::Timestamp::now().as_second()))
        {
            completed = format!("Finished · {}", call.label());
            (call.scene.kind.as_str(), completed.as_str())
        } else if !calls.is_empty() {
            ("next-step", "Planning the next step")
        } else {
            let (kind, label, wait_detail) = waiting_status(
                queued,
                d.extra["execution_backend"].as_str(),
                self.desktop.embedded,
            );
            detail = wait_detail.map(str::to_owned);
            (kind, label)
        };
        use vesper_client_chat::chat::character_state::{
            CcChatCharacterState as Actor, cc_chat_character_state_for_activity,
        };
        let state = match cc_chat_character_state_for_activity(
            kind.into(),
            d.permissions.needs_attention(),
            false,
        ) {
            Actor::StaticState => State::StaticState,
            Actor::Thinking => State::Thinking,
            Actor::Idle => State::Idle,
            Actor::Working => State::Working,
            Actor::Reading => State::Reading,
            Actor::Creating => State::Creating,
            Actor::Coding => State::Coding,
            Actor::NeedsYou => State::NeedsYou,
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
        if let Some(detail) = detail {
            info = info.child(
                div()
                    .truncate()
                    .text_xs()
                    .text_color(rgb(MUTED))
                    .debug_selector(|| "activity-strip-detail".into())
                    .child(detail),
            );
        }
        let card = div()
            .w_full()
            .max_w(px(768.))
            .flex()
            .items_center()
            .gap_3()
            .p_2()
            .bg(rgb(SURFACE))
            .border_1()
            .border_color(rgb(BORDER))
            .rounded(px(12.))
            .child(
                a.stage
                    .view(i, kind, self.hub.appearance.still || cx.reduce_motion()),
            )
            .child(avatar)
            .child(info);
        div()
            .flex()
            .flex_col()
            .items_center()
            .px_6()
            .py_1()
            .child(card)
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

#[cfg(feature = "snapshots")]
impl Activity {
    pub(super) fn sample_log(&mut self, live: bool) {
        use serde_json::json;
        let mut events = Vec::new();
        let started = jiff::Timestamp::now().as_second() - 24;
        let at = |seconds| {
            jiff::Timestamp::from_second(started + seconds)
                .unwrap()
                .to_string()
        };
        let mut add = |t, kind: &str, payload| {
            events.push(
                json!({"seq":events.len()+1,"turn_seq":1,"at":at(t),"type":kind,"payload":payload}),
            )
        };
        for (n,(t,time,note,tools)) in [
            (0,7,"I’ll start with the release checklist and pull out anything still marked open.",["read_page","list_tickets"]),
            (7,10,"Two items have linked fixes. I’ll check whether both made it into the release branch.",["list_pull_requests","github_compare"]),
            (17,15,"Both fixes landed. I’ll check the install tests next, including the upgrade from the previous release.",["read_file","bash"])
        ].into_iter().enumerate(){
            add(t,"message",json!({"role":"assistant","text":note}));
            for (j,tool) in tools.iter().enumerate(){
                let id=format!("{n}-{j}");
                let description=[["Reading the release checklist","Find open tickets"],["Matching fixes to merged PRs","Compare branches"],["Verifying the install tests","Check CI logs"]][n][j];
                add(t+j as i64*2,"tool_call",json!({"id":id,"tool":tool,"input":{"description":description,"command":"gh run view 2841 --job install-macos"}}));
                if !live||n!=2||j==0{add(t+if j==0{2}else{time},"tool_result",json!({"id":id,"output":"Two items are still open."}));}
            }
        }
        self.runs.entry("test".into()).or_default().ingest(&json!({"turns":[{"seq":1,"started_at":at(0),"finished_at":(!live).then(||at(32)),"status":if live{"running"}else{"succeeded"}}],"events":events}));
        if live {
            self.live = Some("test".into())
        }
    }
}

#[cfg(feature = "snapshots")]
impl Activity {
    /// Four subagents in every state, while they work or once they're back.
    pub(super) fn sample_agents(&mut self, live: bool) {
        use serde_json::json;
        let total = if live { 104 } else { 320 };
        let started = jiff::Timestamp::now().as_second() - total;
        let at = |seconds| {
            jiff::Timestamp::from_second(started + seconds)
                .unwrap()
                .to_string()
        };
        let mut events = Vec::new();
        let mut add = |t: i64, kind: &str, payload: Value| {
            events.push(
                json!({"seq":events.len()+1,"turn_seq":1,"at":at(t),"type":kind,"payload":payload}),
            )
        };
        add(
            0,
            "message",
            json!({"role":"assistant","text":"This splits cleanly, so I’m handing out the parts and keeping the integration myself."}),
        );
        for (n, file) in ["log.rs", "steps.rs"].iter().enumerate() {
            let t = n as i64 * 2;
            let input = json!({"file_path":format!("activity/{file}")});
            add(
                t,
                "tool_call",
                json!({"id":file,"tool":"Read","input":input}),
            );
            add(t + 1, "tool_result", json!({"id":file}));
        }
        let spawn = json!({"id":"spawn","tool":"mcp__vesper__run_subagents"});
        add(4, "tool_call", spawn);
        let lanes = [
            (
                "explorer",
                "Rendering explorer",
                "fast",
                "haiku",
                false,
                "Map how tool calls are drawn today and where the labels come from.",
            ),
            (
                "builder",
                "Subagent list builder",
                "standard",
                "sonnet",
                true,
                "Build the subagent list inside the work log from the existing lane records.",
            ),
            (
                "tests",
                "Test writer",
                "standard",
                "sonnet",
                true,
                "Cover queued, running, failed and conflicting subagents, plus a narrow window.",
            ),
            (
                "reviewer",
                "Concurrency reviewer",
                "deep",
                "opus",
                false,
                "Check that live updates can’t reorder rows or lose a finished state.",
            ),
        ];
        for (id, role, tier, model, isolated, reason) in lanes {
            let lane = |state: &str| {
                json!({"subagent":true,"subagent_id":id,"subagent_role":role,"subagent_tier":tier,
                    "subagent_model":model,"isolated":isolated,"reason":reason,"state":state})
            };
            add(5, "lifecycle", lane("subagent_queued"));
            if live && id == "reviewer" {
                continue;
            }
            add(8, "lifecycle", lane("subagent_started"));
            for (t, tool, input) in [
                (10, "Grep", json!({"pattern":"glyph_for_step"})),
                (20, "Read", json!({"file_path":"activity/log.rs"})),
                (30, "Edit", json!({"file_path":"activity/lanes.rs"})),
            ] {
                let call = json!({"subagent":true,"subagent_id":id,"tool":tool,"input":input});
                add(t, "tool_call", call);
            }
            if live && id != "explorer" {
                continue;
            }
            let (seconds, end) = match id {
                "explorer" => (48, json!({"status":"completed","tool_calls":14})),
                "builder" => (
                    192,
                    json!({"status":"completed","tool_calls":31,"merge_status":"applied",
                    "files_changed":3,"lines_added":186,"lines_removed":22}),
                ),
                "tests" => (
                    164,
                    json!({"status":"completed","tool_calls":22,"merge_status":"conflict",
                    "files_changed":1,"lines_added":64,"lines_removed":3,"conflict_files":["activity/log.rs"]}),
                ),
                _ => (
                    300,
                    json!({"status":"failed","tool_calls":9,"error":"Stopped after 5 minutes without a reply."}),
                ),
            };
            let mut finished = lane("subagent_finished");
            finished["duration_ms"] = json!(seconds * 1000);
            for (key, value) in end.as_object().unwrap() {
                finished[key.as_str()] = value.clone();
            }
            add(8 + seconds, "lifecycle", finished);
        }
        if !live {
            add(308, "tool_result", json!({"id":"spawn"}));
            let input = json!({"file_path":"activity/log.rs"});
            add(
                308,
                "tool_call",
                json!({"id":"fix","tool":"Edit","input":input}),
            );
            add(320, "tool_result", json!({"id":"fix"}));
        }
        let turn = json!({"seq":1,"started_at":at(0),"finished_at":(!live).then(||at(total)),
            "status":if live{"running"}else{"succeeded"}});
        self.runs
            .entry("test".into())
            .or_default()
            .ingest(&json!({"turns":[turn],"events":events}));
        if live {
            self.live = Some("test".into())
        }
    }
}
