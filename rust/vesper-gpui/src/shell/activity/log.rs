//! One disclosure per turn, with the same chapter boundaries live and after reload.
use super::*;
use crate::shell::style as hig;
use gpui_kit_assets::IconName as Glyph;
use style::{BLUE, GREEN, RED, VIOLET, icon};
use vesper_client_chat::chat::work_note::{
    CcChatWorkNoteMessageInput, cc_chat_work_note_group_by_reply,
};

type Key = (String, u64);
#[derive(Default)]
pub(super) struct State {
    pub live_collapsed: bool,
    pub scroll: ScrollHandle,
    folded: HashSet<usize>,
    notes: HashMap<usize, Vec<usize>>,
    chapters: HashMap<(Key, usize), bool>,
    detail: HashMap<Key, usize>,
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
    chapters: Vec<Chapter<'a>>,
    seconds: Option<u64>,
    live: bool,
    row: usize,
}

fn quantity(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}
fn duration(s: u64) -> String {
    if s < 60 {
        format!("{s}s")
    } else {
        format!("{}m {:02}s", s / 60, s % 60)
    }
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
            chapters,
            seconds,
            live,
            row,
        }
    }
    fn include_opening(&mut self) {
        if !self.calls.is_empty() && self.chapters.first().is_none_or(|ch| ch.first > 0) {
            self.chapters.insert(0, Chapter { first: 0, note: "" });
        }
    }
    fn header(&self) -> String {
        let mut labels = Vec::new();
        if self.live {
            labels.push(
                self.calls
                    .iter()
                    .rev()
                    .find(|s| s.done.is_none())
                    .map_or("In progress", |s| s.scene.phrase.as_str())
                    .to_owned(),
            );
            if let Some(s) = self.seconds {
                labels.push(duration(s))
            }
        } else {
            labels.push(self.seconds.map_or_else(
                || "Work log".into(),
                |s| format!("Worked for {}", duration(s)),
            ));
        }
        let notes = self.chapters.iter().filter(|c| !c.note.is_empty()).count();
        if notes > 0 {
            labels.push(quantity(notes, "note"))
        }
        if !self.calls.is_empty() {
            labels.push(quantity(self.calls.len(), "step"))
        }
        let failed = self.calls.iter().filter(|c| c.done == Some(false)).count();
        if failed > 0 {
            labels.push(format!("{failed} failed"))
        }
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
        (
            self.work_log(i, log, cx)
                .children(self.gate_views(i, id, seq, None, cx))
                .children(
                    run.cards
                        .get(&seq)
                        .map(|c| c.view(i, id, seq, self.hub.appearance.still, cx)),
                ),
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
                .child(self.work_log(i, log, cx))
                .children(gates);
        }
        self.work_log(i, log, cx).children(gates).children(
            history
                .and_then(|r| r.cards.get(&seq))
                .map(|c| c.view(i, id, seq, self.hub.appearance.still, cx)),
        )
    }

    fn work_log(&self, i: usize, log: Log<'_>, cx: &mut Context<Self>) -> Div {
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
        let label = log.header();
        let mut head = div()
            .id(("work-header", log.row))
            .role(Role::Button)
            .aria_label(label.clone())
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
        if live {
            let dot = div()
                .size(px(15.))
                .rounded_full()
                .flex()
                .justify_center()
                .items_center()
                .bg(rgb(hig::BLUE).opacity(0.21))
                .child(div().size(px(7.)).rounded_full().bg(rgb(BLUE)));
            head = head.child(if still {
                dot.into_any_element()
            } else {
                dot.with_animation(
                    "pulse",
                    Animation::new(Duration::from_millis(1500)).repeat(),
                    |d, t| d.opacity(0.72 + 0.28 * (t * std::f32::consts::TAU).cos()),
                )
                .into_any_element()
            });
        } else {
            let failed = log.calls.iter().any(|s| s.done == Some(false));
            head = head.child(if failed {
                icon(Glyph::CircleAlert, RED, 15.)
            } else {
                icon(Glyph::CircleCheck, GREEN, 15.)
            });
        }
        let (title, info) = label.split_once(" · ").unwrap_or((&label, ""));
        head = head
            .child(
                div()
                    .truncate()
                    .min_w_0()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(if live { TEXT } else { crate::shell::MUTED }))
                    .child(title.to_owned()),
            )
            .when(!info.is_empty(), |d| {
                d.child(div().min_w_0().truncate().child(format!("· {info}")))
            })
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
            head = head.px_4().py_3();
        }
        base = base.child(head);
        if !open {
            return base;
        }
        let mut content = div()
            .flex()
            .flex_col()
            .px_4()
            .py_2()
            .border_t_1()
            .border_color(rgb(style::LINE));
        for (index, ch) in log.chapters.iter().enumerate() {
            let end = log
                .chapters
                .get(index + 1)
                .map_or(log.calls.len(), |next| next.first);
            let calls = &log.calls[ch.first..end];
            let current = live && index + 1 == log.chapters.len();
            let chapter_key = (log.key.clone(), index);
            let expanded = a.log.chapters.get(&chapter_key).copied().unwrap_or(current);
            let (glyph, color) = if current {
                (Glyph::Sparkles, VIOLET)
            } else {
                calls
                    .first()
                    .map_or((Glyph::BookOpen, BLUE), glyph_for_step)
            };
            let title = calls.first().map_or("Update", |s| s.heading());
            let mut heading = div()
                .id(("chapter", index))
                .debug_selector(|| format!("chapter-{index}"))
                .flex()
                .items_center()
                .gap_2()
                .py_2()
                .cursor_pointer()
                .hover(|v| v.bg(rgb(hig::HOVER)))
                .rounded_md()
                .child(
                    div()
                        .w(px(24.))
                        .h(px(24.))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(current, |v| v.bg(rgb(hig::VIOLET).opacity(0.13)))
                        .child(icon(glyph, color, 16.)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(14.))
                        .text_color(rgb(if current { TEXT } else { crate::shell::TEXT }))
                        .when(current, |d| d.font_weight(FontWeight::SEMIBOLD))
                        .child(title.to_owned()),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    let d = &mut this.pages[i];
                    d.activity
                        .log
                        .chapters
                        .insert(chapter_key.clone(), !expanded);
                    d.scroll.invalidate();
                    cx.notify();
                }));
            if current {
                heading = heading.child(div().text_color(rgb(VIOLET)).child("Live"))
            } else if !calls.is_empty() {
                let mut info = quantity(calls.len(), "step");
                if let (Some(start), Some(end)) = (
                    calls.first().and_then(|s| s.started),
                    calls.iter().filter_map(|s| s.ended).max(),
                ) {
                    info.push_str(&format!(" · {}", duration((end - start).max(0) as u64)));
                }
                heading =
                    heading
                        .child(info)
                        .child(if calls.iter().any(|s| s.done == Some(false)) {
                            icon(Glyph::CircleX, RED, 14.)
                        } else if calls.iter().any(|s| s.done.is_none()) {
                            icon(Glyph::Clock, MUTED, 14.)
                        } else {
                            icon(Glyph::CircleCheck, GREEN, 14.)
                        });
            }
            let mut chapter = div().relative().child(heading.child(icon(
                if expanded {
                    Glyph::ChevronDown
                } else {
                    Glyph::ChevronRight
                },
                MUTED,
                13.,
            )));
            if index + 1 < log.chapters.len() {
                chapter = chapter.child(
                    div()
                        .absolute()
                        .left(px(11.))
                        .top(px(32.))
                        .bottom(px(-8.))
                        .w(px(1.))
                        .bg(rgb(BORDER)),
                );
            }
            if expanded {
                let mut body = div()
                    .pl_8()
                    .pb_3()
                    .text_color(rgb(crate::shell::MUTED))
                    .text_size(px(15.))
                    .line_height(px(23.));
                if !ch.note.is_empty() {
                    body = body.child(div().mb_2().child(ch.note.to_owned()))
                }
                let mut chips = div().flex().flex_wrap().gap_2();
                for (j, step) in calls.iter().enumerate() {
                    let ix = ch.first + j;
                    let key = log.key.clone();
                    let selected = a.log.detail.get(&key) == Some(&ix);
                    let pending = live && step.done.is_none();
                    let label = step.label();
                    let (glyph, color) = glyph_for_step(step);
                    chips = chips.child(
                        div()
                            .id(("step", ix))
                            .debug_selector(|| format!("step-{ix}"))
                            .flex()
                            .items_center()
                            .gap_1()
                            .px_2()
                            .py(px(3.))
                            .text_size(px(12.))
                            .line_height(px(19.))
                            .rounded_md()
                            .border_1()
                            .cursor_pointer()
                            .border_color(rgb(if selected || pending {
                                hig::VIOLET
                            } else {
                                style::LINE
                            }))
                            .bg(rgb(if pending || selected {
                                hig::SELECTED
                            } else {
                                BG
                            }))
                            .hover(|v| v.bg(rgb(BORDER)))
                            .child(icon(glyph, color, 14.))
                            .child(div().truncate().max_w(px(210.)).child(label))
                            .child(match step.done {
                                Some(true) => icon(Glyph::Check, GREEN, 12.),
                                Some(false) => icon(Glyph::CircleX, RED, 13.),
                                None => icon(Glyph::Clock, VIOLET, 12.),
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let d = &mut this.pages[i];
                                if selected {
                                    d.activity.log.detail.remove(&key);
                                } else {
                                    d.activity.log.detail.insert(key.clone(), ix);
                                }
                                d.scroll.invalidate();
                                cx.notify();
                            })),
                    );
                }
                body = body.child(chips);
                if let Some(&ix) = a
                    .log
                    .detail
                    .get(&log.key)
                    .filter(|ix| (ch.first..end).contains(ix))
                {
                    body = body.child(
                        div()
                            .mt_2()
                            .bg(rgb(BG))
                            .p_2()
                            .rounded_md()
                            .text_xs()
                            .child(log.calls[ix].row()),
                    )
                }
                chapter =
                    chapter.child(style::enter(("chapter-body", index), body, 150, -3., still));
            }
            content = content.child(chapter);
        }
        base.child(
            div()
                .id(("log", log.row))
                .when(live, |d| d.track_scroll(&a.log.scroll))
                .max_h(px(350.))
                .overflow_y_scroll()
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
        assert_eq!(log.header(), "Work log · 1 note · 1 step");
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
        let handle = cx.open_window(size(px(760.), px(880.)), |w, cx| {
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
        for id in ["work-header-1", "chapter-0", "step-0"] {
            let bounds = visual
                .debug_bounds(id)
                .unwrap_or_else(|| panic!("missing {id}"));
            visual.simulate_click(bounds.center(), Default::default());
            visual.run_until_parked();
        }
        let view = workspace.unwrap();
        visual.update(|_, cx| {
            let a = &view.read(cx).pages[0].activity;
            assert_eq!(a.log.detail.get(&("test".to_owned(), 1)), Some(&0));
        });
        let close = visual.debug_bounds("work-header-1").unwrap().center();
        visual.simulate_click(close, Default::default());
        visual.run_until_parked();
        assert!(visual.debug_bounds("chapter-0").is_none());
        assert!(visual.debug_bounds("body-1").is_some());
    }
}
