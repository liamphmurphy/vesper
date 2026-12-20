//! One disclosure per turn, with the same chapter boundaries live and after reload.
use super::rows::{Row, Unit, is_folded_bookkeeping, status_pill, units};
use super::*;
use gpui_kit_assets::IconName as Glyph;
use style::{BLUE, GREEN, HOVER, LINE, NEGATIVE, RAISED, RED, SOFT, VIOLET, icon};
use vesper_client_chat::chat::work_note::{
    CcChatWorkNoteMessageInput, cc_chat_work_note_group_by_reply,
};

/// Past this a finished log opens as its notes alone.
const SHOWN: usize = 40;

pub(super) type Key = (String, u64);
#[derive(Default)]
pub(super) struct State {
    pub live_open: bool,
    panel_expanded: HashSet<Key>,
    collapsed: Option<Key>,
    pub scroll: ScrollHandle,
    folded: HashSet<usize>,
    notes: HashMap<usize, Vec<usize>>,
    chapters: HashMap<(Key, usize), bool>,
    /// Opened and closed rows, by the first step they cover.
    pub steps: HashMap<(Key, usize), bool>,
    pub lanes: HashMap<(Key, String), bool>,
    /// Turns where folded housekeeping steps are explicitly shown.
    pub housekeeping: HashSet<Key>,
}

impl Activity {
    pub(in crate::shell) fn expand_current(&mut self) {
        self.log.collapsed = None;
    }
    pub(in crate::shell) fn group_notes(&mut self, meta: &[Value]) {
        self.log.folded.clear();
        self.log.notes.clear();
        let input = meta
            .iter()
            .enumerate()
            .map(|(i, m)| CcChatWorkNoteMessageInput {
                id: i.to_string(),
                is_assistant: m["role"] == "assistant",
                run_id: m["run_id"]
                    .as_str()
                    .filter(|id| valid(id))
                    .map(str::to_string),
                turn_seq: m["turn_seq"].as_u64().and_then(|n| n.try_into().ok()),
            })
            .collect();
        for group in cc_chat_work_note_group_by_reply(input) {
            let notes = group
                .note_ids
                .iter()
                .filter_map(|id| id.parse::<usize>().ok())
                .collect::<Vec<_>>();
            // Keep rich content, attachments and their message actions in place.
            if notes.iter().any(|&i| {
                let m = &meta[i];
                m["attachments"].as_array().is_some_and(|a| !a.is_empty())
                    || m["bookmarked"] == true
                    || m["body_md"]
                        .as_str()
                        .is_none_or(|s| s.contains("```") || s.contains("~~~") || s.contains("!["))
            }) {
                continue;
            }
            if let Ok(reply) = group.reply_id.parse() {
                self.log.folded.extend(&notes);
                self.log.notes.insert(reply, notes);
            }
        }
    }
    // A search deep link must reveal the original row and its actions.
    pub(in crate::shell) fn reveal_note(&mut self, index: usize) {
        if let Some((&reply, _)) = self
            .log
            .notes
            .iter()
            .find(|(_, rows)| rows.contains(&index))
            && let Some(rows) = self.log.notes.remove(&reply)
        {
            for row in rows {
                self.log.folded.remove(&row);
            }
        }
    }
    pub(in crate::shell) fn is_note(&self, index: usize) -> bool {
        self.log.folded.contains(&index)
    }
    pub(super) fn active(&self) -> Option<(&str, u64, &Run)> {
        let id = self.live.as_deref()?;
        let run = self.runs.get(id)?;
        Some((id, run.active?, run))
    }
    pub(in crate::shell) fn has_steps(&self) -> bool {
        self.active()
            .is_some_and(|(_, seq, r)| r.turns.contains_key(&seq) || r.cards.contains_key(&seq))
    }
}

struct Chapter<'a> {
    first: usize,
    note: &'a str,
}
struct Log<'a> {
    key: Key,
    calls: &'a [Step],
    lanes: &'a [lanes::Lane],
    chapters: Vec<Chapter<'a>>,
    seconds: Option<u64>,
    panel: bool,
    live: bool,
    row: usize,
}

pub(super) fn quantity(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}
pub(super) fn duration(s: u64) -> String {
    if s < 60 {
        format!("{s}s")
    } else {
        format!("{}m {:02}s", s / 60, s % 60)
    }
}
pub(super) fn capitalized(s: &str) -> String {
    let mut chars = s.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

impl<'a> Log<'a> {
    fn from_run(id: &str, seq: u64, run: Option<&'a Run>, live: bool, row: usize) -> Self {
        let calls = run
            .and_then(|r| r.turns.get(&seq))
            .map(Vec::as_slice)
            .unwrap_or_default();
        let lanes = run
            .and_then(|r| r.lanes.get(&seq))
            .map(Vec::as_slice)
            .unwrap_or_default();
        let chapters = run
            .and_then(|r| r.notes.get(&seq))
            .into_iter()
            .flatten()
            .map(|note| Chapter {
                first: note.first_step,
                note: &note.text,
            })
            .collect();
        let seconds = run.and_then(|r| {
            if live {
                Some((jiff::Timestamp::now().as_second() - r.started.get(&seq)?).max(0) as u64)
            } else {
                r.elapsed.get(&seq).map(|s| s.round() as u64)
            }
        });
        Self {
            key: (id.into(), seq),
            calls,
            lanes,
            chapters,
            seconds,
            panel: false,
            live,
            row,
        }
    }
    fn include_opening(&mut self) {
        let empty = self.calls.is_empty() && self.lanes.is_empty();
        if !empty && self.chapters.first().is_none_or(|ch| ch.first > 0) {
            self.chapters.insert(0, Chapter { first: 0, note: "" });
        }
    }
    fn title(&self) -> String {
        if !self.live {
            return self
                .seconds
                .map_or_else(|| "Work log".into(), |s| format!("Worked {}", duration(s)));
        }
        if lanes::working(self.lanes) {
            return "Coordinating subagents".into();
        }
        self.calls
            .iter()
            .rev()
            .find(|s| s.done.is_none() && !is_folded_bookkeeping(s))
            .map_or_else(|| "In progress".into(), |s| capitalized(&s.scene.phrase))
    }
    fn housekeeping(&self) -> Vec<&Step> {
        let folded: Vec<&Step> = self
            .calls
            .iter()
            .filter(|s| is_folded_bookkeeping(s))
            .collect();
        if folded.len() == self.calls.len() {
            Vec::new()
        } else {
            folded
        }
    }
    fn active_scene(&self) -> &str {
        if let Some(call) = self
            .calls
            .iter()
            .rev()
            .find(|s| s.done.is_none() && !is_folded_bookkeeping(s))
        {
            return call.scene.kind.as_str();
        }
        if let Some(call) = self.calls.iter().rev().find(|s| !is_folded_bookkeeping(s)) {
            return call.scene.kind.as_str();
        }
        "thinking"
    }
    fn info(&self, show_housekeeping: bool) -> Vec<String> {
        let mut info = Vec::new();
        if let Some(s) = self.seconds.filter(|_| self.live) {
            info.push(duration(s))
        }
        let step_count = if show_housekeeping {
            self.calls.len()
        } else {
            self.calls.len().saturating_sub(self.housekeeping().len())
        };
        if step_count > 0 {
            info.push(quantity(step_count, "step"))
        }
        if !self.live && !self.lanes.is_empty() {
            info.push(quantity(self.lanes.len(), "subagent"))
        }
        info
    }
    fn failed_count(&self) -> usize {
        self.calls.iter().filter(|c| c.done == Some(false)).count()
    }
    fn failed(&self) -> Option<String> {
        let failed = self.failed_count();
        (failed > 0).then(|| format!("{failed} failed"))
    }
    fn header(&self) -> String {
        let mut labels = vec![self.title()];
        labels.extend(self.info(false));
        labels.extend(self.failed());
        labels.join(" · ")
    }
}

impl Workspace {
    // Keep approvals and recall in the conversation, even when the log is closed.
    pub(in crate::shell) fn live_cards(&self, i: usize, cx: &mut Context<Self>) -> Div {
        let Some((id, seq, run)) = self.pages[i].activity.active() else {
            return div();
        };
        div()
            .children(self.gate_views(i, id, seq, None, cx))
            .children(
                run.cards
                    .get(&seq)
                    .map(|c| c.view(i, id, seq, self.hub.appearance.still, true, cx)),
            )
    }

    pub(in crate::shell) fn activity_history(&self, i: usize, cx: &mut Context<Self>) -> Div {
        let doc = &self.pages[i];
        let a = &doc.activity;
        let mut list = div().debug_selector(|| "orbit-log".into());
        let mut seen = HashSet::new();
        if let Some((id, seq, run)) = a.active() {
            seen.insert((id, seq));
            let mut log = Log::from_run(id, seq, Some(run), true, usize::MAX);
            log.panel = true;
            log.include_opening();
            if log.chapters.is_empty() {
                list = list.child("Waiting for activity…");
            } else {
                list = list.child(self.work_log(i, log, None, cx));
            }
        }
        let turns = doc
            .meta
            .iter()
            .rev()
            .filter(|m| m["role"] == "assistant")
            .filter_map(|m| {
                Some((
                    m["run_id"].as_str().filter(|id| valid(id))?,
                    m["turn_seq"].as_u64()?,
                ))
            })
            .collect::<Vec<_>>();
        // A settled turn can precede the final assistant message, or end without one.
        let mut cached = a
            .runs
            .iter()
            .flat_map(|(id, r)| r.turns.keys().map(move |&seq| (id.as_str(), seq)))
            .collect::<Vec<_>>();
        cached.sort_by_key(|&(id, seq)| std::cmp::Reverse((a.runs[id].started.get(&seq), seq)));
        let saved = turns.iter().copied().collect::<HashSet<_>>();
        let missing = cached.into_iter().filter(|k| !saved.contains(k));
        for (n, (id, seq)) in missing.chain(turns).enumerate() {
            if !seen.insert((id, seq)) {
                continue;
            }
            let run = a.runs.get(id);
            if run.is_none_or(|r| r.failed || r.loading && !r.turns.contains_key(&seq)) {
                let id = id.to_owned();
                let loading = run.is_some_and(|r| r.loading);
                let label = if loading {
                    "Loading"
                } else if run.is_some() {
                    "Retry"
                } else {
                    "Load"
                };
                list = list.child(
                    Button::new(("load-activity", n))
                        .small()
                        .ghost()
                        .label(format!("{label} turn {seq} activity"))
                        .disabled(loading)
                        .on_click(cx.listener(move |ws, _, w, cx| {
                            ws.pages[i]
                                .activity
                                .log
                                .panel_expanded
                                .insert((id.clone(), seq));
                            ws.read_activity(i, id.clone(), w, cx);
                        })),
                );
                continue;
            }
            let mut log = Log::from_run(id, seq, run, false, n);
            log.panel = true;
            log.include_opening();
            list = list.child(self.work_log(i, log, None, cx));
        }
        if seen.is_empty() {
            list = list.child("Activity will appear here when work begins.");
        }
        list
    }

    pub(super) fn log_panel(&self, i: usize, cx: &mut Context<Self>) -> Div {
        let d = &self.pages[i];
        let Some((id, seq, run)) = d.activity.active() else {
            return div();
        };
        let mut log = Log::from_run(id, seq, Some(run), true, d.page.messages.len());
        log.include_opening();
        self.work_log(i, log, None, cx)
    }

    pub(in crate::shell) fn turn_steps(
        &self,
        i: usize,
        n: usize,
        hide_completed: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let doc = &self.pages[i];
        let Some(m) = doc.meta.get(n).filter(|m| m["role"] == "assistant") else {
            return div();
        };
        let (Some(id), Some(seq)) = (
            m["run_id"].as_str().filter(|s| valid(s)),
            m["turn_seq"].as_u64(),
        ) else {
            return div();
        };
        if doc.meta.get(n + 1).is_some_and(|next| {
            next["role"] == "assistant" && next["run_id"] == id && next["turn_seq"] == seq
        }) {
            return div();
        }
        let a = &doc.activity;
        let history = a.runs.get(id);
        let mut log = Log::from_run(id, seq, history, false, n);
        if let Some(notes) = a.log.notes.get(&n) {
            // Stored notes survive event pruning. Match by text first, then
            // by timestamp when events and saved chat messages differ.
            let mut first = 0;
            let mut chapters = Vec::new();
            for &ix in notes {
                let note = doc.meta[ix]["body_md"].as_str().unwrap_or_default();
                let at = doc.meta[ix]["created_at"]
                    .as_str()
                    .and_then(|v| v.parse::<jiff::Timestamp>().ok());
                let pos = log
                    .chapters
                    .iter()
                    .find(|ch| ch.note.trim() == note.trim())
                    .map(|ch| ch.first)
                    .or_else(|| {
                        at.map(|t| {
                            log.calls
                                .partition_point(|c| c.started.is_some_and(|s| s < t.as_second()))
                        })
                    });
                first = first.max(pos.unwrap_or(first));
                chapters.push(Chapter { first, note });
            }
            log.chapters = chapters;
        }
        log.include_opening();
        let gates = self.gate_views(i, id, seq, m["id"].as_str(), cx);
        // Fold successful work only. Gates, memory changes, runner alerts and
        // recalled sources are independent of the turn details disclosure.
        if hide_completed
            && history.is_none_or(|h| !h.failed && h.active != Some(seq))
            && log.calls.iter().all(|step| step.done == Some(true))
            && lanes::all_succeeded(log.lanes)
        {
            return div().children(gates).children(
                history
                    .and_then(|r| r.cards.get(&seq))
                    .map(|c| c.view(i, id, seq, self.hub.appearance.still, true, cx)),
            );
        }
        let needs_fetch = history.is_none_or(|h| h.failed);
        if needs_fetch && (log.chapters.is_empty() || history.is_some()) {
            let key = log.key.clone();
            return div()
                .child(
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
                )
                .child(self.work_log(i, log, None, cx))
                .children(gates);
        }
        let cards = history.and_then(|r| r.cards.get(&seq));
        let inline_recall = (!log.chapters.is_empty())
            .then(|| {
                cards.and_then(|c| c.recall_view(i, id, seq, self.hub.appearance.still, true, cx))
            })
            .flatten();
        let has_inline_recall = inline_recall.is_some();
        self.work_log(i, log, inline_recall, cx)
            .children(gates)
            .children(cards.map(|c| {
                c.view(
                    i,
                    id,
                    seq,
                    self.hub.appearance.still,
                    !has_inline_recall,
                    cx,
                )
            }))
    }

    fn work_log(
        &self,
        i: usize,
        log: Log<'_>,
        inline_recall: Option<Div>,
        cx: &mut Context<Self>,
    ) -> Div {
        if log.chapters.is_empty() && !log.panel {
            return div();
        }
        let doc = &self.pages[i];
        let a = &doc.activity;
        let live = log.live;
        let panel = log.panel;
        let open = match (panel, live) {
            (true, true) => a.log.collapsed.as_ref() != Some(&log.key),
            (true, false) => a.log.panel_expanded.contains(&log.key),
            _ => live || a.expanded.contains(&log.key),
        };
        let show_housekeeping = a.log.housekeeping.contains(&log.key);
        let housekeeping = log.housekeeping();
        let narrow = panel
            || live
            || (self.pane_width > 0. && self.pane_width < 580.)
            || self.split.is_some_and(|v| !v.vertical && !v.zoom)
            || self.interface_scale >= 1.35
            || self.hub.appearance.content_scale() >= 1.35;
        let key = log.key.clone();
        let still = self.hub.appearance.still || cx.reduce_motion();
        let mut summary = log.info(show_housekeeping);
        if panel {
            let files = log
                .calls
                .iter()
                .filter(|s| s.verb == steps::Verb::Edit)
                .map(Step::touched)
                .filter(|s| !s.is_empty())
                .collect::<HashSet<_>>();
            if !files.is_empty() {
                summary.push(quantity(files.len(), "file"));
            }
        }
        let info = summary.join(" · ");
        let failed = log.failed_count();

        let mut head = div()
            .id(("work-header", log.row))
            .role(Role::Button)
            .aria_label(if live && !panel {
                format!("Close work log, {}", log.header())
            } else {
                log.header()
            })
            .aria_expanded(open)
            .tab_index(0)
            .focus(|v| v.border_2().border_color(rgb(BLUE)))
            .debug_selector(|| {
                if panel && live {
                    "current-activity".into()
                } else {
                    format!("work-header-{}", log.row)
                }
            })
            .when(!log.calls.is_empty(), |d| {
                let tip = steps::summary(log.calls);
                d.tooltip(move |w, cx| {
                    gpui_component::tooltip::Tooltip::new(tip.clone()).build(w, cx)
                })
            })
            .cursor_pointer()
            .rounded(px(6.))
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(6.))
            .py(px(4.))
            .hover(|v| v.bg(rgb(HOVER)))
            .on_click(cx.listener(move |this, _, w, cx| {
                let doc = &mut this.pages[i];
                if panel {
                    let state = &mut doc.activity.log;
                    if live {
                        state.collapsed = open.then(|| key.clone());
                    } else if !state.panel_expanded.remove(&key) {
                        state.panel_expanded.insert(key.clone());
                    }
                    cx.notify();
                    return;
                } else if live {
                    doc.activity.log.live_open = false
                } else if !doc.activity.expanded.remove(&key) {
                    doc.activity.expanded.insert(key.clone());
                    if !doc.activity.runs.contains_key(&key.0) {
                        this.read_activity(i, key.0.clone(), w, cx);
                    }
                }
                this.pages[i].scroll.invalidate();
                cx.notify();
            }));

        let has_recall = inline_recall.is_some();
        if panel {
            head = head
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(TEXT))
                                .child(format!("Turn {} · {}", log.key.1, log.title())),
                        )
                        .child(div().text_size(px(12.)).child(info))
                        .children(log.failed().map(|s| div().text_color(rgb(RED)).child(s))),
                )
                .child(icon(
                    if open {
                        Glyph::ChevronDown
                    } else {
                        Glyph::ChevronRight
                    },
                    SOFT,
                    13.,
                ));
        } else if live {
            head = head
                .flex_1()
                .justify_between()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(TEXT))
                        .child("Work log"),
                )
                .child(div().text_color(rgb(BLUE)).child("Close log"));
        } else {
            let expand_header = open || !has_recall;
            head = head
                .child(icon(Glyph::Check, GREEN, 14.))
                .child(
                    div()
                        .truncate()
                        .min_w_0()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(13.))
                        .text_color(rgb(TEXT))
                        .child(log.title()),
                )
                .when(!info.is_empty(), |d| {
                    d.child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.5))
                            .text_color(rgb(MUTED))
                            .child(format!("· {info}")),
                    )
                })
                .when(failed > 0, |d| {
                    d.child(status_pill(format!("✕ {failed} failed"), RED, NEGATIVE))
                })
                .when(expand_header, |d| {
                    d.flex_1().min_w_0().child(div().flex_1())
                })
                .child(icon(
                    if open {
                        Glyph::ChevronDown
                    } else {
                        Glyph::ChevronRight
                    },
                    SOFT,
                    13.,
                ));
        }

        let mut base = div()
            .w_full()
            .when(!live, |v| v.mt_2())
            .mb_2()
            .text_color(rgb(MUTED))
            .text_size(px(13.))
            .bg(rgb(crate::shell::SURFACE))
            .border_1()
            .overflow_hidden();
        if live || open {
            base = base
                .rounded(px(12.))
                .border_color(rgb(crate::shell::BORDER));
        } else {
            base = base.rounded(px(10.)).border_color(rgb(LINE));
        }

        let header_row = {
            let mut row = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .px(px(10.))
                .py(px(if live { 8. } else { 5. }))
                .when(live, |d| d.bg(rgb(RAISED).opacity(0.5)))
                .child(head);
            if let Some(recall) = inline_recall {
                row = row.child(recall);
            }
            row
        };
        base = base.child(header_row);
        if live && open {
            let kind = log.active_scene();
            base = base
                .flex()
                .flex_col()
                .when(!panel, |v| v.min_h_0().flex_1())
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .justify_center()
                        .py_1()
                        .child(a.stage.view(i, kind, still || !a.tool_running())),
                );
        }
        if !open {
            return base;
        }

        let row = Row {
            page: i,
            key: &log.key,
            live,
            narrow,
            toggles: &a.log.steps,
        };
        let agents = |steps| {
            lanes::list(
                i,
                &log.key,
                log.lanes,
                steps,
                (live, still || live),
                &a.log.lanes,
                cx,
            )
        };
        let mut content = div()
            .flex()
            .flex_col()
            .px(px(8.))
            .pt(px(4.))
            .pb(px(6.))
            .border_t_1()
            .border_color(rgb(LINE));
        let include_bookkeeping = show_housekeeping || housekeeping.is_empty();
        for (index, ch) in log.chapters.iter().enumerate() {
            let last = index + 1 == log.chapters.len();
            let end = log
                .chapters
                .get(index + 1)
                .map_or(log.calls.len(), |next| next.first);
            let calls = &log.calls[ch.first..end];
            // Subagents whose step never arrived still need a place.
            let strays = last.then(|| agents(None)).flatten();
            let chapter_units = units(log.calls, ch.first..end, log.lanes, include_bookkeeping);
            let foldable = !chapter_units.is_empty() || strays.is_some();
            let chapter_key = (log.key.clone(), index);
            let expanded = a
                .log
                .chapters
                .get(&chapter_key)
                .copied()
                .unwrap_or(live || log.calls.len() <= SHOWN);
            // The persona's own words head the chapter. A scene phrase only
            // stands in for steps that came before any.
            let title = if ch.note.is_empty() {
                capitalized(calls.first().map_or("Subagents", |s| s.heading()))
            } else {
                ch.note.to_owned()
            };
            let shut = foldable && !expanded;
            let words = div()
                .flex_1()
                .min_w_0()
                .text_size(px(13.))
                .line_height(px(19.));
            let mut heading = div()
                .id(("chapter", index))
                .debug_selector(|| format!("chapter-{index}"))
                .flex()
                .items_stretch()
                .gap(px(10.))
                .px(px(8.))
                .py(px(6.))
                .rounded(px(6.))
                .child(
                    div()
                        .flex_none()
                        .w(px(2.5))
                        .rounded_full()
                        .bg(rgb(if ch.note.is_empty() { BORDER } else { VIOLET })),
                )
                .child(if shut {
                    let line = title.lines().next().unwrap_or_default().to_owned();
                    words.truncate().text_color(rgb(SOFT)).child(line)
                } else {
                    words.text_color(rgb(MUTED)).child(title.clone())
                });
            if shut {
                let ch_failed = calls.iter().any(|s| s.done == Some(false));
                let visible_count = calls
                    .iter()
                    .filter(|s| include_bookkeeping || !is_folded_bookkeeping(s))
                    .count();
                heading = heading.child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_size(px(12.))
                        .text_color(rgb(SOFT))
                        .when(ch_failed, |d| {
                            d.child(status_pill("✕ Failed", RED, NEGATIVE))
                        })
                        .when(visible_count > 0, |d| {
                            d.child(quantity(visible_count, "step"))
                        }),
                );
            }
            if foldable {
                heading = heading
                    .role(Role::Button)
                    .aria_label(title)
                    .aria_expanded(expanded)
                    .tab_index(0)
                    .focus(|v| v.border_2().border_color(rgb(BLUE)))
                    .cursor_pointer()
                    .hover(|v| v.bg(rgb(HOVER)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let d = &mut this.pages[i];
                        d.activity
                            .log
                            .chapters
                            .insert(chapter_key.clone(), !expanded);
                        d.scroll.invalidate();
                        cx.notify();
                    }))
                    .child(div().flex().items_center().child(rows::chevron(expanded)));
            }
            let mut chapter = div()
                .pt(px(4.))
                .pb(px(2.))
                .when(index > 0, |d| {
                    d.mt(px(6.)).border_t_1().border_color(rgb(LINE))
                })
                .child(heading);
            if foldable && expanded {
                let mut body = div().flex().flex_col().mt(px(4.));
                let mut row_ix = 0usize;
                for unit in chapter_units {
                    let divider = true;
                    body = match unit {
                        Unit::Step(ix) => {
                            row_ix += 1;
                            body.child(row.step(ix, &log.calls[ix], divider || row_ix > 0, cx))
                        }
                        Unit::Group(range) => {
                            row_ix += 1;
                            body.child(row.group(range, log.calls, divider || row_ix > 0, cx))
                        }
                        Unit::Agents(range) => {
                            row_ix += 1;
                            // The call itself can fail too, with its own reason.
                            let failed = range
                                .clone()
                                .filter(|&ix| log.calls[ix].done == Some(false));
                            let failed = failed
                                .map(|ix| row.step(ix, &log.calls[ix], true, cx))
                                .collect::<Vec<_>>();
                            body.children(agents(Some(range))).children(failed)
                        }
                    };
                }
                body = body.children(strays);
                chapter = chapter.child(style::enter(
                    ("chapter-body", index),
                    body,
                    150,
                    -3.,
                    still || live,
                ));
            }
            content = content.child(chapter);
        }
        let mut card = base.child(
            div()
                .id(("log", log.row))
                .when(live && !panel, |d| {
                    style::stop_scroll_bleed(
                        d.track_scroll(&a.log.scroll)
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll(),
                        &a.log.scroll,
                    )
                })
                .child(content),
        );
        if !housekeeping.is_empty() {
            let mut names = Vec::<String>::new();
            for step in &housekeeping {
                let name = step.label();
                if !names.contains(&name) {
                    names.push(name);
                }
            }
            let summary = if show_housekeeping {
                format!(
                    "{} shown · {}",
                    quantity(housekeeping.len(), "housekeeping step"),
                    names.join(", ")
                )
            } else {
                format!(
                    "{} folded · {}",
                    quantity(housekeeping.len(), "housekeeping step"),
                    names.join(", ")
                )
            };
            let hk_key = log.key.clone();
            let toggle_label = if show_housekeeping { "Hide" } else { "Show" };
            let toggle_tip = if show_housekeeping {
                "Fold housekeeping steps"
            } else {
                "Show housekeeping steps"
            };
            card = card.child(
                div()
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .px(px(12.))
                    .py(px(6.))
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(rgb(SOFT))
                            .child(summary),
                    )
                    .child(
                        Button::new(("housekeeping-toggle", log.row))
                            .small()
                            .ghost()
                            .text_color(rgb(BLUE))
                            .label(toggle_label)
                            .tooltip(toggle_tip)
                            .accessibility_label(toggle_tip)
                            .debug_selector(move || format!("housekeeping-toggle-{}", log.row))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let d = &mut this.pages[i];
                                if !d.activity.log.housekeeping.remove(&hk_key) {
                                    d.activity.log.housekeeping.insert(hk_key.clone());
                                }
                                d.scroll.invalidate();
                                cx.notify();
                            })),
                    ),
            );
        }
        card
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_public_notes_before_tools_become_chapters_across_pages() {
        let mut run = Run::default();
        run.ingest(&json!({"events":[
            {"seq":1,"turn_seq":1,"type":"message","payload":{"role":"assistant","text":"Checking the test matrix."}},
            {"seq":2,"turn_seq":1,"type":"message","payload":{"role":"assistant","kind":"thinking","text":"excluded"}},
            {"seq":3,"turn_seq":2,"type":"message","payload":{"role":"user","text":"unrelated"}}
        ]}));
        let page = json!({"events":[
            {"seq":4,"turn_seq":1,"type":"tool_call","payload":{"tool":"read_file","id":"first"}},
            {"seq":5,"turn_seq":1,"type":"tool_result","payload":{"id":"first"}},
            {"seq":6,"turn_seq":1,"type":"message","payload":{"role":"assistant","text":"All tests passed."}},
            {"seq":7,"turn_seq":2,"type":"tool_call","payload":{"tool":"bash","id":"second"}}
        ]});
        run.ingest(&page);
        run.ingest(&page);
        let log = Log::from_run("run", 1, Some(&run), false, 1);
        assert_eq!(log.header(), "Work log · 1 step");
        assert_eq!(log.chapters[0].note, "Checking the test matrix.");
        assert_eq!(log.chapters[0].first, 0);
        assert!(!run.notes.contains_key(&2));
    }

    #[test]
    fn grouping_preserves_answers_and_attachment_rows() {
        let mut a = Activity::default();
        let msg =
            |turn| json!({"role":"assistant","run_id":"r","turn_seq":turn,"body_md":"An update."});
        let mut image = msg(3);
        image["attachments"] = json!([{"filename":"result.png"}]);
        let mut rich = msg(4);
        rich["body_md"] = json!("~~~app\n<p>test</p>\n~~~");
        a.group_notes(&[msg(1), msg(1), msg(1), msg(2), image, msg(3), rich, msg(4)]);
        assert_eq!(a.log.notes[&2], vec![0, 1]);
        assert_eq!(a.log.folded, HashSet::from([0, 1]));
        a.reveal_note(0);
        assert!(!a.is_note(1));
        a.group_notes(&[msg(1)]);
        assert!(a.log.notes.is_empty() && !a.is_note(0));
    }

    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn finished_log_opens_chapters_and_step_details(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let mut workspace = None;
        let handle = cx.open_window(size(px(760.), px(1200.)), |w, cx| {
            let view = cx.new(|cx| {
                let mut ws = Workspace::new(w, cx);
                ws.reference(true, w, cx);
                ws.pages[0].meta[1]["run_id"] = json!("test");
                ws.pages[0].meta[1]["turn_seq"] = json!(1);
                ws.pages[0].activity.sample_log(false);
                ws.hub.appearance.still = true;
                ws
            });
            workspace = Some(view.clone());
            gpui_component::Root::new(view, w, cx)
        });
        let mut visual = VisualTestContext::from_window(handle.into(), cx);
        visual.run_until_parked();
        assert!(visual.debug_bounds("chapter-0").is_none());
        let click = |visual: &mut VisualTestContext, id: &'static str| {
            let bounds = visual
                .debug_bounds(id)
                .unwrap_or_else(|| panic!("missing {id}"));
            visual.simulate_click(bounds.center(), Default::default());
            visual.run_until_parked();
        };
        // Opening the log shows its steps at once; each opens its own detail.
        click(&mut visual, "work-header-1");
        click(&mut visual, "step-0");
        let view = workspace.unwrap();
        visual.update(|_, cx| {
            let a = &view.read(cx).pages[0].activity;
            assert_eq!(a.log.steps.get(&(("test".to_owned(), 1), 0)), Some(&true));
        });
        click(&mut visual, "chapter-0");
        assert!(visual.debug_bounds("step-0").is_none());
        assert!(visual.debug_bounds("chapter-1").is_some());
        let close = visual.debug_bounds("work-header-1").unwrap().center();
        visual.simulate_click(close, Default::default());
        visual.run_until_parked();
        assert!(visual.debug_bounds("chapter-0").is_none());
        assert!(visual.debug_bounds("body-1").is_some());
    }
    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn subagents_are_listed_where_the_turn_started_them(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let mut workspace = None;
        let handle = cx.open_window(size(px(760.), px(1100.)), |w, cx| {
            let view = cx.new(|cx| {
                let mut ws = Workspace::new(w, cx);
                ws.reference(true, w, cx);
                ws.pages[0].meta[1]["run_id"] = json!("test");
                ws.pages[0].meta[1]["turn_seq"] = json!(1);
                ws.pages[0].activity = Default::default();
                ws.pages[0].activity.sample_agents(false);
                ws.hub.appearance.still = true;
                ws
            });
            workspace = Some(view.clone());
            gpui_component::Root::new(view, w, cx)
        });
        let view = workspace.unwrap();
        cx.read(|cx| {
            let run = &view.read(cx).pages[0].activity.runs["test"];
            let log = Log::from_run("test", 1, Some(run), false, 1);
            assert_eq!(log.header(), "Worked 5m 20s · 4 steps · 4 subagents");
        });
        let mut visual = VisualTestContext::from_window(handle.into(), cx);
        visual.run_until_parked();
        let header = visual.debug_bounds("work-header-1").unwrap().center();
        visual.simulate_click(header, Default::default());
        visual.run_until_parked();
        // Two reads fold into step 0; the call that started them is the list.
        assert!(visual.debug_bounds("step-0").is_some());
        assert!(visual.debug_bounds("step-2").is_none());
        assert!(visual.debug_bounds("step-3").is_some());
        let lane = visual.debug_bounds("lane-explorer").unwrap().center();
        visual.simulate_click(lane, Default::default());
        visual.run_until_parked();
        visual.update(|_, cx| {
            let a = &view.read(cx).pages[0].activity;
            let key = (("test".to_owned(), 1), "explorer".to_owned());
            assert_eq!(a.log.lanes.get(&key), Some(&true));
        });
    }

    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn recalled_context_sits_inline_on_work_header_without_toggling_steps(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let handle = cx.open_window(size(px(760.), px(1200.)), |w, cx| {
            let view = cx.new(|cx| {
                let mut ws = Workspace::new(w, cx);
                ws.reference(true, w, cx);
                ws.pages[0].meta[1]["run_id"] = json!("test");
                ws.pages[0].meta[1]["turn_seq"] = json!(1);
                ws.pages[0].activity.sample_log(false);
                ws.pages[0]
                    .activity
                    .runs
                    .get_mut("test")
                    .unwrap()
                    .ingest(&json!({"events":[{
                        "seq": 99,
                        "turn_seq": 1,
                        "type": "lifecycle",
                        "at": "2026-01-01T00:00:01Z",
                        "payload": {
                            "state": "context_recalled",
                            "items": [
                                {"kind": "chat", "id": "chat-1", "title": "Build notes", "snippet": "Cooler clearance"},
                                {"kind": "page", "id": "page-1", "title": "Hardware", "snippet": "AM5 specs"}
                            ]
                        }
                    }]}));
                ws.hub.appearance.still = true;
                ws
            });
            gpui_component::Root::new(view, w, cx)
        });
        let mut visual = VisualTestContext::from_window(handle.into(), cx);
        visual.run_until_parked();
        let header = visual
            .debug_bounds("work-header-1")
            .expect("missing work-header-1");
        let recalled = visual
            .debug_bounds("recalled-pill")
            .expect("missing recalled-pill");
        // Sits inline to the right of "Worked for…" on the same row, not stacked below.
        assert!(recalled.left() >= header.right());
        assert!((recalled.center().y - header.center().y).abs() < px(8.));
        // Clicking the inline recall trigger opens its popover without expanding the work log.
        visual.simulate_click(recalled.center(), Default::default());
        visual.run_until_parked();
        assert!(visual.debug_bounds("sources-popup").is_some());
        assert!(visual.debug_bounds("chapter-0").is_none());
    }

    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn recalled_context_renders_standalone_without_work_log(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let handle = cx.open_window(size(px(760.), px(1200.)), |w, cx| {
            let view = cx.new(|cx| {
                let mut ws = Workspace::new(w, cx);
                ws.reference(true, w, cx);
                ws.pages[0].meta[1]["run_id"] = json!("recall-only");
                ws.pages[0].meta[1]["turn_seq"] = json!(1);
                let mut run = Run::default();
                run.ingest(&json!({"events":[{
                    "seq": 1,
                    "turn_seq": 1,
                    "type": "lifecycle",
                    "at": "2026-01-01T00:00:01Z",
                    "payload": {
                        "state": "context_recalled",
                        "items": [
                            {"kind": "page", "id": "page-1", "title": "Hardware", "snippet": "AM5 specs"}
                        ]
                    }
                }]}));
                ws.pages[0].activity.runs.insert("recall-only".into(), run);
                ws.hub.appearance.still = true;
                ws
            });
            gpui_component::Root::new(view, w, cx)
        });
        let mut visual = VisualTestContext::from_window(handle.into(), cx);
        visual.run_until_parked();
        assert!(visual.debug_bounds("work-header-1").is_none());
        let recalled = visual
            .debug_bounds("recalled-pill")
            .expect("missing standalone recalled-pill");
        visual.simulate_click(recalled.center(), Default::default());
        visual.run_until_parked();
        assert!(visual.debug_bounds("sources-popup").is_some());
    }

    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn housekeeping_steps_fold_into_footer_and_toggle_on_click(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let handle = cx.open_window(size(px(900.), px(1000.)), |w, cx| {
            let view = cx.new(|cx| {
                let mut ws = Workspace::new(w, cx);
                ws.reference(true, w, cx);
                ws.pages[0].meta[1]["run_id"] = json!("hk");
                ws.pages[0].meta[1]["turn_seq"] = json!(1);
                let mut run = Run::default();
                run.ingest(&json!({
                    "turns": [{"seq":1,"started_at":"2026-01-01T00:00:00Z","finished_at":"2026-01-01T00:00:34Z","status":"succeeded"}],
                    "events": [
                        {"seq":1,"turn_seq":1,"at":"2026-01-01T00:00:00Z","type":"message","payload":{"role":"assistant","text":"Checking your screenshot and finding turn details."}},
                        {"seq":2,"turn_seq":1,"at":"2026-01-01T00:00:01Z","type":"tool_call","payload":{"id":"t1","tool":"set_chat_title","input":{"title":"Move turn details"}}},
                        {"seq":3,"turn_seq":1,"at":"2026-01-01T00:00:01Z","type":"tool_result","payload":{"id":"t1","output":"ok"}},
                        {"seq":4,"turn_seq":1,"at":"2026-01-01T00:00:02Z","type":"tool_call","payload":{"id":"t2","tool":"read_file","input":{"file_path":"rust/vesper-gpui/src/shell/row.rs"}}},
                        {"seq":5,"turn_seq":1,"at":"2026-01-01T00:00:02Z","type":"tool_result","payload":{"id":"t2","output":"ok"}},
                        {"seq":6,"turn_seq":1,"at":"2026-01-01T00:00:03Z","type":"tool_call","payload":{"id":"t3","tool":"code_grep","input":{"pattern":"TurnDetails","path":"rust/vesper-gpui"}}},
                        {"seq":7,"turn_seq":1,"at":"2026-01-01T00:00:33Z","type":"tool_result","payload":{"id":"t3","is_error":true,"output":"conflict: code_grep timed out waiting for the runner"}}
                    ]
                }));
                ws.pages[0].activity.runs.insert("hk".into(), run);
                ws.hub.appearance.still = true;
                ws
            });
            gpui_component::Root::new(view, w, cx)
        });
        let mut visual = VisualTestContext::from_window(handle.into(), cx);
        visual.run_until_parked();
        let header = visual.debug_bounds("work-header-1").expect("work-header-1");
        visual.simulate_click(header.center(), Default::default());
        visual.run_until_parked();
        // Bookkeeping step 0 is folded out; primary steps 1 and 2 are visible.
        assert!(visual.debug_bounds("step-0").is_none());
        assert!(visual.debug_bounds("step-1").is_some());
        assert!(visual.debug_bounds("step-2").is_some());
        let toggle = visual
            .debug_bounds("housekeeping-toggle-1")
            .expect("housekeeping footer toggle");
        visual.simulate_click(toggle.center(), Default::default());
        visual.run_until_parked();
        // Clicking Show reveals step 0 in chronological order.
        assert!(visual.debug_bounds("step-0").is_some());
    }

    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn turn_details_in_action_bar_opens_without_expanding_work_log(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let handle = cx.open_window(size(px(900.), px(900.)), |w, cx| {
            let view = cx.new(|cx| {
                let mut ws = Workspace::new(w, cx);
                ws.reference(true, w, cx);
                ws.pages[0].meta[1]["run_id"] = json!("test");
                ws.pages[0].meta[1]["turn_seq"] = json!(1);
                ws.pages[0].meta[1]["harness"] = json!("codex");
                ws.pages[0].meta[1]["model"] = json!("gpt-5");
                ws.pages[0].meta[1]["execution_backend"] = json!("contained");
                ws.pages[0].meta[1]["context_tokens"] = json!(38_000);
                ws.pages[0].meta[1]["effective_auto_rollover_tokens"] = json!(200_000);
                ws.pages[0].activity.sample_log(false);
                ws.hub.appearance.still = true;
                ws
            });
            gpui_component::Root::new(view, w, cx)
        });
        let mut visual = VisualTestContext::from_window(handle.into(), cx);
        visual.run_until_parked();
        let details = visual
            .debug_bounds("turn-details-btn-1")
            .expect("missing turn-details-btn-1");
        visual.simulate_click(details.center(), Default::default());
        visual.run_until_parked();
        assert!(visual.debug_bounds("turn-details-panel-1").is_some());
        assert!(visual.debug_bounds("chapter-0").is_none());
    }

    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn narrow_175_scale_opens_the_log_separately_and_returns_to_chat(cx: &mut TestAppContext) {
        cx.update(gpui_component::init);
        let handle = cx.open_window(size(px(760.), px(960.)), |w, cx| {
            let view = cx.new(|cx| {
                let mut ws = Workspace::new(w, cx);
                ws.reference(true, w, cx);
                ws.interface_scale = 1.75;
                ws.hub.appearance.reading_scale = 1.75;
                ws.pages[0].page.messages.truncate(1);
                ws.pages[0].meta.truncate(1);
                ws.pages[0].items.truncate(1);
                ws.pages[0].session.as_mut().unwrap().busy = true;
                ws.pages[0].activity = Default::default();
                ws.pages[0].activity.sample_log(true);
                ws.hub.appearance.still = true;
                ws
            });
            gpui_component::Root::new(view, w, cx)
        });
        let mut visual = VisualTestContext::from_window(handle.into(), cx);
        visual.run_until_parked();
        assert!(visual.debug_bounds("step-0").is_none());
        let steps = visual.debug_bounds("orbit-steps").expect("open log");
        visual.simulate_click(steps.center(), Default::default());
        visual.run_until_parked();
        assert!(visual.debug_bounds("orbit-log").is_some());
        let header = visual.debug_bounds("inspector-close").expect("close log");
        visual.simulate_click(header.center(), Default::default());
        visual.run_until_parked();
        assert!(visual.debug_bounds("orbit-log").is_none());
        assert!(visual.debug_bounds("orbit-header").is_some());
    }
}
