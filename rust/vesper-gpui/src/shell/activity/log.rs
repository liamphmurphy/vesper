//! One disclosure per turn, with the same chapter boundaries live and after reload.
use super::rows::{Row, Unit, live_dot, units};
use super::*;
use crate::shell::style as hig;
use gpui_kit_assets::IconName as Glyph;
use style::{BLUE, GREEN, RED, VIOLET, icon};
use vesper_client_chat::chat::work_note::{
    CcChatWorkNoteMessageInput, cc_chat_work_note_group_by_reply,
};

/// Past this a finished log opens as its notes alone.
const SHOWN: usize = 40;

pub(super) type Key = (String, u64);
#[derive(Default)]
pub(super) struct State {
    pub live_collapsed: bool,
    pub scroll: ScrollHandle,
    folded: HashSet<usize>,
    notes: HashMap<usize, Vec<usize>>,
    chapters: HashMap<(Key, usize), bool>,
    /// Opened and closed rows, by the first step they cover.
    pub steps: HashMap<(Key, usize), bool>,
    pub lanes: HashMap<(Key, String), bool>,
}

impl Activity {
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
    fn active(&self) -> Option<(&str, u64, &Run)> {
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
fn glyph_for_step(step: &Step) -> (Glyph, u32) {
    match step.scene.kind.as_str() {
        "wiki" | "reading-code" | "web-page" => (Glyph::BookOpen, BLUE),
        "github" | "pull-request" | "commit" | "push" => (Glyph::GitBranch, GREEN),
        "searching-code" | "web" => (Glyph::Search, BLUE),
        "terminal" | "script" | "build" => (Glyph::SquareTerminal, VIOLET),
        "tests" => (Glyph::ListChecks, GREEN),
        _ => (Glyph::Sparkles, VIOLET),
    }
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
            return self.seconds.map_or_else(
                || "Work log".into(),
                |s| format!("Worked for {}", duration(s)),
            );
        }
        if lanes::working(self.lanes) {
            return "Coordinating subagents".into();
        }
        self.calls
            .iter()
            .rev()
            .find(|s| s.done.is_none())
            .map_or_else(|| "In progress".into(), |s| capitalized(&s.scene.phrase))
    }
    fn info(&self) -> Vec<String> {
        let mut info = Vec::new();
        if let Some(s) = self.seconds.filter(|_| self.live) {
            info.push(duration(s))
        }
        if !self.calls.is_empty() {
            info.push(quantity(self.calls.len(), "step"))
        }
        if !self.live && !self.lanes.is_empty() {
            info.push(quantity(self.lanes.len(), "subagent"))
        }
        info
    }
    fn failed(&self) -> Option<String> {
        let failed = self.calls.iter().filter(|c| c.done == Some(false)).count();
        (failed > 0).then(|| format!("{failed} failed"))
    }
    fn header(&self) -> String {
        let mut labels = vec![self.title()];
        labels.extend(self.info());
        labels.extend(self.failed());
        labels.join(" · ")
    }
}

impl Workspace {
    pub(in crate::shell) fn live_log<'a>(
        &self,
        i: usize,
        text: &'a str,
        cx: &mut Context<Self>,
    ) -> (Div, &'a str) {
        let d = &self.pages[i];
        let Some((id, seq, run)) = d.activity.active() else {
            return (div(), text);
        };
        let mut log = Log::from_run(id, seq, Some(run), true, d.page.messages.len());
        log.include_opening();
        let text = if log.chapters.last().is_some_and(|c| c.note == text.trim()) {
            ""
        } else if !text.trim().is_empty()
            && !d.activity.log.live_collapsed
            && !vesper_client_chat::chat::live_caption::cc_chat_live_caption_outgrows(text.into())
        {
            log.chapters.push(Chapter {
                first: log.calls.len(),
                note: text,
            });
            ""
        } else {
            text
        };
        let cards = run.cards.get(&seq);
        let inline_recall = (!log.chapters.is_empty())
            .then(|| {
                cards.and_then(|c| c.recall_view(i, id, seq, self.hub.appearance.still, true, cx))
            })
            .flatten();
        let has_inline_recall = inline_recall.is_some();
        (
            self.work_log(i, log, inline_recall, cx)
                .children(self.gate_views(i, id, seq, None, cx))
                .children(cards.map(|c| {
                    c.view(
                        i,
                        id,
                        seq,
                        self.hub.appearance.still,
                        !has_inline_recall,
                        cx,
                    )
                })),
            text,
        )
    }

    pub(in crate::shell) fn turn_steps(&self, i: usize, n: usize, cx: &mut Context<Self>) -> Div {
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
        if log.chapters.is_empty() {
            return div();
        }
        let a = &self.pages[i].activity;
        let live = log.live;
        let open = if live {
            !a.log.live_collapsed
        } else {
            a.expanded.contains(&log.key)
        };
        let key = log.key.clone();
        let still = self.hub.appearance.still || cx.reduce_motion();
        let mut head = div()
            .id(("work-header", log.row))
            .role(Role::Button)
            .aria_label(log.header())
            .aria_expanded(open)
            .tab_index(0)
            .focus(|v| v.border_2().border_color(rgb(style::BLUE)))
            .debug_selector(|| format!("work-header-{}", log.row))
            .when(!log.calls.is_empty(), |d| {
                let tip = steps::summary(log.calls);
                d.tooltip(move |w, cx| {
                    gpui_component::tooltip::Tooltip::new(tip.clone()).build(w, cx)
                })
            })
            .cursor_pointer()
            .flex()
            .items_center()
            .gap_2()
            .py_1()
            .hover(|v| v.text_color(rgb(TEXT)))
            .on_click(cx.listener(move |this, _, w, cx| {
                let doc = &mut this.pages[i];
                if live {
                    doc.activity.log.live_collapsed = !doc.activity.log.live_collapsed
                } else if !doc.activity.expanded.remove(&key) {
                    doc.activity.expanded.insert(key.clone());
                    if !doc.activity.runs.contains_key(&key.0) {
                        this.read_activity(i, key.0.clone(), w, cx);
                    }
                }
                this.pages[i].scroll.invalidate();
                cx.notify();
            }));
        head = head.child(if live {
            live_dot("pulse", still)
        } else {
            icon(Glyph::Check, GREEN, 15.).into_any_element()
        });
        let info = log.info().join(" · ");
        head = head
            .child(
                div()
                    .truncate()
                    .min_w_0()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(TEXT))
                    .child(log.title()),
            )
            .when(!info.is_empty(), |d| {
                d.child(div().min_w_0().truncate().child(format!("· {info}")))
            })
            .children(log.failed().map(|failed| {
                div()
                    .flex_none()
                    .flex()
                    .gap_2()
                    .child("·")
                    .child(div().text_color(rgb(RED)).child(failed))
            }))
            .when(open || live, |d| d.child(div().flex_1()))
            .child(icon(
                if open {
                    Glyph::ChevronDown
                } else {
                    Glyph::ChevronRight
                },
                MUTED,
                13.,
            ));
        let mut base = div()
            .w_full()
            .when(!live, |v| v.mt_2())
            .mb_2()
            .text_color(rgb(MUTED))
            .text_size(px(13.));
        if live || open {
            base = base
                .rounded(px(15.))
                .border_1()
                .border_color(rgb(crate::shell::BORDER))
                .bg(rgb(crate::shell::SURFACE));
            head = head.flex_1().min_w_0();
        }
        let header_row = match inline_recall {
            Some(recall) => div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_2()
                .when(live || open, |d| d.px_4().py_2())
                .child(head)
                .when(!(live || open), |d| d.child("·"))
                .child(recall),
            None => div().when(live || open, |d| d.px_4().py_3()).child(head),
        };
        base = base.child(header_row);
        if !open {
            return base.when(live && !log.lanes.is_empty(), |d| {
                d.child(lanes::folded(log.lanes))
            });
        }
        let row = Row {
            page: i,
            key: &log.key,
            live,
            toggles: &a.log.steps,
        };
        let agents = |steps| {
            lanes::list(
                i,
                &log.key,
                log.lanes,
                steps,
                (live, still),
                &a.log.lanes,
                cx,
            )
        };
        let mut content = div()
            .flex()
            .flex_col()
            .px(px(8.))
            .pt(px(6.))
            .pb(px(10.))
            .border_t_1()
            .border_color(rgb(style::LINE));
        for (index, ch) in log.chapters.iter().enumerate() {
            let last = index + 1 == log.chapters.len();
            let end = log
                .chapters
                .get(index + 1)
                .map_or(log.calls.len(), |next| next.first);
            let calls = &log.calls[ch.first..end];
            let current = live && last;
            // Subagents whose step never arrived still need a place.
            let strays = last.then(|| agents(None)).flatten();
            let foldable = !calls.is_empty() || strays.is_some();
            let chapter_key = (log.key.clone(), index);
            let expanded = a
                .log
                .chapters
                .get(&chapter_key)
                .copied()
                .unwrap_or(live || log.calls.len() <= SHOWN);
            let (glyph, color) = if current {
                (Glyph::Sparkles, VIOLET)
            } else {
                calls
                    .first()
                    .map_or((Glyph::BookOpen, BLUE), glyph_for_step)
            };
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
                .text_size(px(14.5))
                .line_height(px(22.));
            let mut heading = div()
                .id(("chapter", index))
                .debug_selector(|| format!("chapter-{index}"))
                .flex()
                .items_start()
                .gap_2()
                .px(px(8.))
                .py(px(4.))
                .rounded(px(8.))
                .child(
                    div()
                        .flex_none()
                        .size(px(24.))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(current, |v| v.bg(rgb(hig::VIOLET).opacity(0.13)))
                        .child(icon(glyph, color, 16.)),
                )
                .child(if shut {
                    let line = title.lines().next().unwrap_or_default().to_owned();
                    words.truncate().text_color(rgb(MUTED)).child(line)
                } else {
                    words.text_color(rgb(TEXT)).child(title.clone())
                });
            if shut {
                let failed = calls.iter().any(|s| s.done == Some(false));
                heading = heading.child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap_1()
                        .h(px(22.))
                        .text_size(px(12.))
                        .text_color(rgb(hig::SOFT))
                        .when(failed, |d| d.child(icon(Glyph::X, RED, 13.)))
                        .when(!calls.is_empty(), |d| {
                            d.child(quantity(calls.len(), "step"))
                        }),
                );
            }
            if foldable {
                heading = heading
                    .role(Role::Button)
                    .aria_label(title)
                    .aria_expanded(expanded)
                    .tab_index(0)
                    .focus(|v| v.bg(rgb(hig::SELECTED)))
                    .cursor_pointer()
                    .hover(|v| v.bg(rgb(TEXT).opacity(0.05)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let d = &mut this.pages[i];
                        d.activity
                            .log
                            .chapters
                            .insert(chapter_key.clone(), !expanded);
                        d.scroll.invalidate();
                        cx.notify();
                    }))
                    .child(rows::chevron(expanded).mt(px(5.)));
            }
            let mut chapter = div()
                .pt(px(8.))
                .pb(px(4.))
                .when(index > 0, |d| {
                    d.mt(px(6.)).border_t_1().border_color(rgb(style::LINE))
                })
                .child(heading);
            if foldable && expanded {
                let mut body = div().flex().flex_col();
                for unit in units(log.calls, ch.first..end, log.lanes) {
                    body = match unit {
                        Unit::Step(ix) => body.child(row.step(ix, &log.calls[ix], cx)),
                        Unit::Group(range) => body.child(row.group(range, log.calls, cx)),
                        Unit::Agents(range) => {
                            // The call itself can fail too, with its own reason.
                            let failed = range
                                .clone()
                                .filter(|&ix| log.calls[ix].done == Some(false));
                            let failed = failed
                                .map(|ix| row.step(ix, &log.calls[ix], cx))
                                .collect::<Vec<_>>();
                            body.children(agents(Some(range))).children(failed)
                        }
                    };
                }
                body = body.children(strays);
                chapter =
                    chapter.child(style::enter(("chapter-body", index), body, 150, -3., still));
            }
            content = content.child(chapter);
        }
        base.child(
            div()
                .id(("log", log.row))
                .when(live, |d| {
                    d.track_scroll(&a.log.scroll)
                        .max_h(px(440.))
                        .overflow_y_scroll()
                })
                .child(content),
        )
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
            assert_eq!(log.header(), "Worked for 5m 20s · 4 steps · 4 subagents");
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
}
