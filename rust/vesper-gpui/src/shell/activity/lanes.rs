//! What each subagent of a turn is doing, drawn where the turn started them.
use super::rows::{chevron, live_dot, mono, pill_conflict, status_pill};
use super::steps::Verb;
use super::*;
use gpui_kit_assets::IconName as Glyph;
use serde_json::Map;
use style::{
    BLUE, CAUTION, GREEN, HOVER, LINE, NEGATIVE, ORANGE, RAISED, RED, SELECTED, SOFT, icon,
};
use vesper_client_store::turn_activity::{
    events,
    fold::{TaSubagentLane, TaSubagentState},
};

const LATEST: usize = 3;

pub(in crate::shell) struct Lane {
    record: TaSubagentLane,
    task: String,
    latest: Vec<(Verb, String)>,
    /// The parent's step that started it, once that step has arrived.
    step: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Running,
    Queued,
    Done,
    Conflict,
    Failed,
    Stopped,
}

impl Phase {
    fn name(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Queued => "queued",
            Self::Done => "done",
            Self::Conflict => "conflict",
            Self::Failed => "failed",
            Self::Stopped => "stopped",
        }
    }
    fn color(self) -> u32 {
        match self {
            Self::Conflict => ORANGE,
            Self::Failed => RED,
            _ => MUTED,
        }
    }
}

pub(super) fn ingest(
    lanes: &mut Vec<Lane>,
    kind: &str,
    payload: &Map<String, Value>,
    at: f64,
    calls: &[Step],
) {
    // A harness's own subagents arrive without an id, so they can't be told
    // apart. Their parent step still says they ran.
    let Some(id) = payload
        .get("subagent_id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
    else {
        return;
    };
    let known = lanes.iter().position(|lane| lane.record.id == id);
    let ix = known.unwrap_or(lanes.len());
    if known.is_none() {
        lanes.push(Lane {
            record: TaSubagentLane::queued(id),
            task: String::new(),
            latest: Vec::new(),
            step: calls.iter().rposition(|c| c.spawns() && c.done.is_none()),
        });
    }
    let lane = &mut lanes[ix];
    lane.record.ingest(kind, payload, at);
    if let Some(reason) = payload.get("reason").and_then(Value::as_str) {
        lane.task = reason.trim().to_owned();
    }
    if kind == "tool_call" {
        let step = Step::new(&Value::Object(payload.clone()));
        if !step.tool.is_empty() && !events::is_bookkeeping(&step.tool) {
            lane.latest.push((step.verb, step.touched()));
            if lane.latest.len() > LATEST {
                lane.latest.remove(0);
            }
        }
    }
}

/// The server can report a subagent before the harness reports the call that
/// started it. Give those to the call when it arrives.
pub(super) fn adopt(lanes: &mut [Lane], step: usize) {
    for lane in lanes.iter_mut().filter(|lane| lane.step.is_none()) {
        lane.step = Some(step);
    }
}

pub(super) fn started_by(lanes: &[Lane], step: usize) -> bool {
    lanes.iter().any(|lane| lane.step == Some(step))
}

pub(super) fn all_succeeded(lanes: &[Lane]) -> bool {
    lanes.iter().all(|lane| lane.phase(false) == Phase::Done)
}

pub(super) fn working(lanes: &[Lane]) -> bool {
    lanes
        .iter()
        .any(|lane| matches!(lane.phase(true), Phase::Running | Phase::Queued))
}

fn tally(lanes: &[&Lane], live: bool, order: &[Phase]) -> Vec<(Phase, String)> {
    order
        .iter()
        .filter_map(|&phase| {
            let n = lanes.iter().filter(|l| l.phase(live) == phase).count();
            (n > 0).then(|| (phase, format!("{n} {}", phase.name())))
        })
        .collect()
}

fn counted(mut line: Div, counts: Vec<(Phase, String)>, done: u32) -> Div {
    line = line.flex().flex_wrap().gap(px(5.));
    for (ix, (phase, text)) in counts.into_iter().enumerate() {
        if ix > 0 {
            line = line.child("·");
        }
        let color = if phase == Phase::Done {
            done
        } else {
            phase.color()
        };
        line = line.child(div().text_color(rgb(color)).child(text));
    }
    line
}

impl Lane {
    fn phase(&self, live: bool) -> Phase {
        let r = &self.record;
        match r.state {
            TaSubagentState::Failed => Phase::Failed,
            TaSubagentState::Done if r.has_merge_conflict() => Phase::Conflict,
            // A cancelled one ends with the reason it was cancelled for.
            TaSubagentState::Done if r.error.is_some() => Phase::Stopped,
            TaSubagentState::Done => Phase::Done,
            _ if !live => Phase::Stopped,
            TaSubagentState::Running => Phase::Running,
            TaSubagentState::Queued => Phase::Queued,
        }
    }

    fn elapsed(&self, live: bool) -> Option<u64> {
        let r = &self.record;
        if self.phase(live) == Phase::Running {
            let now = jiff::Timestamp::now().as_second() as f64;
            return Some((now - r.started_at?).max(0.) as u64);
        }
        Some((r.duration_ms?.max(0) as f64 / 1000.).round() as u64)
    }

    fn changes(&self) -> String {
        let r = &self.record;
        format!("+{} −{}", r.lines_added, r.lines_removed)
    }

    /// What it's doing now, or how it ended, with the part that's code apart.
    fn status(&self, live: bool) -> (String, Option<String>) {
        let r = &self.record;
        match self.phase(live) {
            Phase::Running => match self.latest.last() {
                Some((verb, what)) => (verb.doing().into(), Some(what.clone())),
                None => ("Getting started".into(), None),
            },
            Phase::Queued => ("Waiting for a free slot".into(), None),
            Phase::Conflict => {
                let files = log::quantity(r.conflict_files.len().max(1), "file");
                let mut text = format!("Merge conflict in {files}");
                if r.has_diff_stats() {
                    text.push_str(&format!(" · {}", self.changes()));
                }
                (text, None)
            }
            Phase::Done if r.has_diff_stats() => {
                let files = log::quantity(r.files_changed.max(1) as usize, "file");
                (format!("Changed {files} · {}", self.changes()), None)
            }
            Phase::Done => ("Reported back".into(), None),
            Phase::Failed => (
                r.error
                    .clone()
                    .unwrap_or_else(|| "Failed without an error message".into()),
                None,
            ),
            Phase::Stopped => (
                r.error
                    .clone()
                    .unwrap_or_else(|| "Stopped before it finished".into()),
                None,
            ),
        }
    }

    fn footer(&self) -> String {
        let r = &self.record;
        let mut parts = Vec::new();
        if let Some(model) = &r.model {
            // "sonnet" is an alias to spell out; a full model id stays as it is.
            parts.push(if model.contains('-') {
                model.clone()
            } else {
                log::capitalized(model)
            });
        }
        parts.extend(r.tier.as_ref().map(|tier| format!("{tier} tier")));
        if r.isolated {
            parts.push("own worktree".into());
        }
        parts.join(" · ")
    }

    fn mark(&self, live: bool, still: bool) -> Div {
        let mark = div()
            .flex_none()
            .w(px(15.))
            .h(px(19.))
            .flex()
            .items_center()
            .justify_center();
        match self.phase(live) {
            Phase::Running => mark.child(live_dot(
                SharedString::from(format!("lane-pulse-{}", self.record.id)),
                still,
            )),
            Phase::Queued => mark.child(icon(Glyph::Clock, SOFT, 15.)),
            Phase::Done => mark.child(icon(Glyph::Check, GREEN, 15.)),
            Phase::Conflict => mark.child(icon(Glyph::TriangleAlert, ORANGE, 15.)),
            Phase::Failed => mark.child(icon(Glyph::X, RED, 15.)),
            Phase::Stopped => mark.child(icon(Glyph::Minus, SOFT, 15.)),
        }
    }

    fn detail(&self, live: bool) -> Div {
        let r = &self.record;
        let phase = self.phase(live);
        let caption = |text: String| {
            div()
                .mt(px(8.))
                .mb(px(2.))
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(SOFT))
                .child(text)
        };
        let notice = |color: u32, wash: u32| {
            div()
                .my(px(4.))
                .px(px(10.))
                .py(px(7.))
                .rounded(px(6.))
                .bg(rgb(wash))
                .text_color(rgb(color))
        };
        let mut body = div()
            .pl(px(30.))
            .pr(px(10.))
            .pb(px(10.))
            .text_size(px(12.5))
            .text_color(rgb(MUTED));
        if !self.task.is_empty() {
            body = body.child(
                div()
                    .mb(px(8.))
                    .text_color(rgb(TEXT))
                    .child(self.task.clone()),
            );
        }
        if phase == Phase::Conflict && !r.conflict_files.is_empty() {
            body = body.child(
                notice(ORANGE, CAUTION)
                    .child("Conflicts with the parent’s changes in")
                    .children(r.conflict_files.iter().map(|f| mono().child(f.clone()))),
            );
        }
        if let Some(error) = &r.error {
            let (color, wash) = if phase == Phase::Failed {
                (RED, NEGATIVE)
            } else {
                (MUTED, RAISED)
            };
            body = body.child(notice(color, wash).child(error.clone()));
        }
        if !self.latest.is_empty() {
            body = body
                .child(caption("Latest steps".into()))
                .children(self.latest.iter().map(|(verb, what)| {
                    div()
                        .flex()
                        .gap(px(8.))
                        .py(px(2.))
                        .child(
                            div()
                                .flex_none()
                                .w(px(44.))
                                .text_color(rgb(SOFT))
                                .child(verb.name()),
                        )
                        .child(mono().flex_1().min_w_0().truncate().child(what.clone()))
                }));
        }
        let footer = self.footer();
        body.when(!footer.is_empty(), |d| d.child(caption(footer)))
    }
}

fn started<'a>(lanes: &'a [Lane], steps: &Option<std::ops::Range<usize>>) -> Vec<&'a Lane> {
    lanes
        .iter()
        .filter(|lane| match (steps, lane.step) {
            (Some(steps), Some(step)) => steps.contains(&step),
            (None, None) => true,
            _ => false,
        })
        .collect()
}

/// The subagents on a reply's rail: one line for the group, then one per
/// subagent saying what it's doing or how it ended. They never fold into the
/// step count, and clicking any of them opens them all in the Work pane.
pub(super) fn rail_block(
    rail: &rail::Rail,
    steps: Option<std::ops::Range<usize>>,
    cx: &Context<Workspace>,
) -> Option<Div> {
    let lanes = started(rail.lanes, &steps);
    if lanes.is_empty() {
        return None;
    }
    let live = rail.live;
    let selected = matches!(
        rail.selected,
        Some(inspect::Selection::Agents(key, at)) if key == rail.key && *at == steps
    );
    let running = lanes.iter().any(|l| l.phase(live) == Phase::Running);
    let failed = lanes
        .iter()
        .any(|l| matches!(l.phase(live), Phase::Failed | Phase::Conflict));
    let counts = tally(
        &lanes,
        live,
        &[
            Phase::Running,
            Phase::Queued,
            Phase::Done,
            Phase::Conflict,
            Phase::Failed,
            Phase::Stopped,
        ],
    );
    let id = steps.as_ref().map_or(usize::MAX, |r| r.start);
    let head = rail
        .row(("rail-agents", id).into(), selected)
        .debug_selector(|| "rail-agents".into())
        .aria_label(format!(
            "{}: {}",
            log::quantity(lanes.len(), "subagent"),
            counts
                .iter()
                .map(|(_, text)| text.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ))
        .child(rail.dot(
            if failed {
                rail::Node::Failed
            } else if running {
                rail::Node::Running
            } else {
                rail::Node::Done
            },
            0.,
            ("rail-agents-pulse", id),
        ))
        .child(icon(Glyph::Users, if running { BLUE } else { MUTED }, 12.))
        .child(
            div()
                .flex_none()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(if running { BLUE } else { MUTED }))
                .child(log::quantity(lanes.len(), "subagent")),
        )
        .child(counted(div().min_w_0().text_color(rgb(SOFT)), counts, SOFT))
        .on_click(rail.select(
            inspect::Selection::Agents(rail.key.clone(), steps.clone()),
            cx,
        ));
    let mut block = div().flex().flex_col().child(head);
    // Where there's no Work pane, the block opens to the full list in place.
    let open_here = rail
        .state
        .agents
        .get(&(rail.key.clone(), steps.as_ref().map(|r| r.start)))
        .copied()
        .unwrap_or(false);
    if open_here {
        let still = rail.still || live;
        return list(
            rail.page,
            rail.key,
            rail.lanes,
            steps,
            (live, still),
            &rail.state.lanes,
            cx,
        )
        .map(|full| block.child(full).mb(px(4.)));
    }
    for lane in lanes {
        let r = &lane.record;
        let phase = lane.phase(live);
        let (status, code) = lane.status(live);
        let lane_id = r.id.clone();
        block = block.child(
            div()
                .id(SharedString::from(format!("rail-lane-{lane_id}")))
                .debug_selector(move || format!("rail-lane-{lane_id}"))
                .min_h(px(22.))
                .pl(px(18.))
                .flex()
                .items_center()
                .gap(px(6.))
                .text_size(px(12.))
                .cursor_pointer()
                .rounded(px(6.))
                .hover(|d| d.bg(rgb(HOVER)))
                .child(lane.mark(live, rail.still))
                .child(
                    div()
                        .flex_none()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(TEXT))
                        .child(r.display_name()),
                )
                .child(
                    div()
                        .flex_none()
                        .text_color(rgb(phase.color()))
                        .child(status),
                )
                .children(code.map(|code| {
                    mono()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(rgb(SOFT))
                        .child(code)
                }))
                .on_click(rail.select(
                    inspect::Selection::Agents(rail.key.clone(), steps.clone()),
                    cx,
                )),
        );
    }
    Some(block.mb(px(4.)))
}

/// The subagents `steps` started, or with `None` those whose step is missing.
pub(super) fn list(
    page: usize,
    key: &log::Key,
    lanes: &[Lane],
    steps: Option<std::ops::Range<usize>>,
    (live, still): (bool, bool),
    toggles: &HashMap<(log::Key, String), bool>,
    cx: &Context<Workspace>,
) -> Option<Div> {
    let lanes = started(lanes, &steps);
    if lanes.is_empty() {
        return None;
    }
    let counts = tally(
        &lanes,
        live,
        &[
            Phase::Running,
            Phase::Queued,
            Phase::Done,
            Phase::Conflict,
            Phase::Failed,
            Phase::Stopped,
        ],
    );
    let conflicts = lanes
        .iter()
        .filter(|l| l.phase(live) == Phase::Conflict)
        .count();
    let failures = lanes
        .iter()
        .filter(|l| l.phase(live) == Phase::Failed)
        .count();
    let running = lanes
        .iter()
        .filter(|l| l.phase(live) == Phase::Running)
        .count();
    let mut header = div()
        .flex()
        .items_center()
        .flex_wrap()
        .gap(px(8.))
        .px(px(10.))
        .py(px(8.))
        .text_size(px(12.5))
        .child(icon(Glyph::Users, BLUE, 14.))
        .child(
            div()
                .flex_none()
                .min_w(px(54.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(MUTED))
                .child("Agents"),
        )
        .child(
            div()
                .flex_none()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(TEXT))
                .child(log::quantity(lanes.len(), "subagent")),
        )
        .child("·")
        .child(counted(div().min_w_0(), counts, MUTED))
        .child(div().flex_1());
    if conflicts > 0 {
        header = header.child(pill_conflict(if conflicts == 1 {
            "▲ Conflict".into()
        } else {
            format!("▲ {conflicts} conflicts")
        }));
    } else if failures > 0 {
        header = header.child(status_pill(
            if failures == 1 {
                "✕ Failed".into()
            } else {
                format!("✕ {failures} failed")
            },
            RED,
            NEGATIVE,
        ));
    } else if live && running > 0 {
        header = header.child(status_pill("● Running", BLUE, SELECTED));
    }
    let mut rail = div()
        .ml(px(26.))
        .mr(px(8.))
        .mb(px(8.))
        .pl(px(10.))
        .border_l_2()
        .border_color(rgb(BORDER))
        .flex()
        .flex_col()
        .gap(px(4.));
    for lane in lanes {
        rail = rail.child(row(page, key, lane, (live, still), toggles, cx));
    }
    Some(
        div()
            .border_t_1()
            .border_color(rgb(LINE))
            .child(header)
            .child(rail),
    )
}

fn row(
    page: usize,
    key: &log::Key,
    lane: &Lane,
    (live, still): (bool, bool),
    toggles: &HashMap<(log::Key, String), bool>,
    cx: &Context<Workspace>,
) -> Div {
    let r = &lane.record;
    let phase = lane.phase(live);
    let toggle = (key.clone(), r.id.clone());
    // A conflict needs the person, so it opens by itself.
    let open = toggles
        .get(&toggle)
        .copied()
        .unwrap_or(phase == Phase::Conflict);
    let name = r.display_name();
    let (status, code) = lane.status(live);
    let label = format!(
        "{name}, {}. {status} {}",
        phase.name(),
        code.as_deref().unwrap_or_default()
    );
    let mut title = div()
        .flex()
        .items_center()
        .flex_wrap()
        .gap(px(6.))
        .min_w_0()
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(TEXT))
                .child(name),
        )
        .children(r.tier.clone().map(|tier| {
            div()
                .flex_none()
                .px(px(6.))
                .py(px(1.))
                .rounded(px(5.))
                .border_1()
                .border_color(rgb(BORDER))
                .bg(rgb(RAISED))
                .text_size(px(12.))
                .text_color(rgb(if phase == Phase::Conflict {
                    ORANGE
                } else {
                    SOFT
                }))
                .child(tier)
        }));
    if r.isolated {
        title = title.child(
            div()
                .id(SharedString::from(format!("lane-copy-{}", r.id)))
                .flex_none()
                .tooltip(|w, cx| {
                    gpui_component::tooltip::Tooltip::new("Works in its own copy of the code")
                        .build(w, cx)
                })
                .child(icon(Glyph::GitBranch, SOFT, 12.)),
        );
    }
    let action = div()
        .flex()
        .gap(px(5.))
        .min_w_0()
        .mt(px(2.))
        .text_size(px(12.5))
        .text_color(rgb(phase.color()))
        .child(match &code {
            Some(_) => div().flex_none().child(status),
            None => div().min_w_0().truncate().child(status),
        })
        .children(code.map(|code| mono().flex_1().min_w_0().truncate().child(code)));
    let id = r.id.clone();
    let head = div()
        .id(SharedString::from(format!("lane-{id}")))
        .debug_selector(move || format!("lane-{id}"))
        .role(Role::Button)
        .aria_label(label)
        .aria_expanded(open)
        .tab_index(0)
        .focus(|v| v.border_2().border_color(rgb(BLUE)))
        .cursor_pointer()
        .rounded(px(6.))
        .when(phase == Phase::Conflict, |v| v.bg(rgb(CAUTION)))
        .hover(|v| v.bg(rgb(HOVER)))
        .flex()
        .items_start()
        .gap(px(10.))
        .px(px(10.))
        .py(px(7.))
        .on_click(cx.listener(move |this, _, _, cx| {
            let d = &mut this.pages[page];
            d.activity.log.lanes.insert(toggle.clone(), !open);
            d.scroll.invalidate();
            cx.notify();
        }))
        .child(lane.mark(live, still))
        .child(div().flex_1().min_w_0().child(title).child(action))
        .child(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .items_end()
                .text_size(px(12.))
                .text_color(rgb(if phase == Phase::Conflict {
                    ORANGE
                } else {
                    SOFT
                }))
                .children(lane.elapsed(live).map(|s| {
                    div()
                        .font_family("Menlo")
                        .text_size(px(12.))
                        .child(log::duration(s))
                }))
                .when(r.tool_call_count > 0, |d| {
                    d.child(log::quantity(r.tool_call_count as usize, "step"))
                }),
        )
        .child(chevron(open));
    div()
        .rounded(px(6.))
        .child(head)
        .when(open, |d| d.child(lane.detail(live)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn event(lanes: &mut Vec<Lane>, kind: &str, at: f64, mut payload: Value, calls: &[Step]) {
        payload["subagent"] = json!(true);
        ingest(lanes, kind, payload.as_object().unwrap(), at, calls);
    }

    #[test]
    fn a_lane_keeps_its_task_and_latest_steps_between_pages() {
        let calls = [
            Step::new(&json!({"tool":"Read"})),
            Step::new(&json!({"tool":"run_subagents"})),
        ];
        let mut lanes = Vec::new();
        let queued = json!({"subagent_id":"a","state":"subagent_queued","subagent_role":"Builder",
            "subagent_tier":"standard","subagent_model":"sonnet","isolated":true,
            "reason":"Build the list."});
        event(&mut lanes, "lifecycle", 1., queued, &calls);
        assert_eq!(lanes[0].phase(true), Phase::Queued);
        assert_eq!(lanes[0].status(true).0, "Waiting for a free slot");
        for n in 0..5 {
            let call = json!({"subagent_id":"a","tool":"Read",
                "input":{"file_path":format!("src/{n}.rs")}});
            event(&mut lanes, "tool_call", 2. + n as f64, call, &calls);
        }
        let lane = &lanes[0];
        assert!(started_by(&lanes, 1) && working(&lanes));
        assert_eq!(lane.task, "Build the list.");
        assert_eq!(lane.latest.len(), LATEST);
        assert_eq!(
            lane.status(true),
            ("Reading".into(), Some("src/4.rs".into()))
        );
        assert_eq!(lane.footer(), "Sonnet · standard tier · own worktree");
        // Its turn ended without it: it must not look busy for ever.
        assert_eq!(lane.phase(false), Phase::Stopped);
    }

    #[test]
    fn each_ending_reads_differently() {
        let mut lanes = Vec::new();
        for (id, mut end) in [
            ("done", json!({"status":"completed"})),
            (
                "changed",
                json!({"status":"completed","merge_status":"applied",
                    "files_changed":3,"lines_added":186,"lines_removed":22}),
            ),
            (
                "conflict",
                json!({"status":"completed","merge_status":"conflict",
                    "files_changed":1,"lines_added":64,"lines_removed":3,
                    "conflict_files":["activity/log.rs"]}),
            ),
            ("failed", json!({"status":"failed","error":"No reply."})),
            (
                "canceled",
                json!({"status":"canceled","error":"The turn ended."}),
            ),
        ] {
            end["subagent_id"] = json!(id);
            end["state"] = json!("subagent_finished");
            event(&mut lanes, "lifecycle", 9., end, &[]);
        }
        let text = lanes
            .iter()
            .map(|l| (l.phase(false), l.status(false).0))
            .collect::<Vec<_>>();
        assert_eq!(
            text,
            [
                (Phase::Done, "Reported back".into()),
                (Phase::Done, "Changed 3 files · +186 −22".into()),
                (
                    Phase::Conflict,
                    "Merge conflict in 1 file · +64 −3".to_string()
                ),
                (Phase::Failed, "No reply.".into()),
                (Phase::Stopped, "The turn ended.".into()),
            ]
        );
        let counts = tally(
            &lanes.iter().collect::<Vec<_>>(),
            false,
            &[Phase::Done, Phase::Conflict, Phase::Failed],
        );
        let counts = counts.into_iter().map(|c| c.1).collect::<Vec<_>>();
        assert_eq!(counts.join(" · "), "2 done · 1 conflict · 1 failed");
    }

    #[test]
    fn lanes_reported_before_their_step_join_it_later() {
        let mut lanes = Vec::new();
        let queued = json!({"subagent_id":"a","state":"subagent_queued"});
        event(&mut lanes, "lifecycle", 1., queued, &[]);
        assert!(!started_by(&lanes, 0));
        adopt(&mut lanes, 0);
        assert!(started_by(&lanes, 0));
    }
}
