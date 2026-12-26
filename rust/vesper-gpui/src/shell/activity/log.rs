//! A turn's work in its reply: the persona's notes, and the steps between
//! them on the rail, with the same chapters live and after reload.
use super::rail::{self, Gutter, Rail};
use super::*;
use vesper_client_chat::chat::work_note::{
    CcChatWorkNoteMessageInput, cc_chat_work_note_group_by_reply,
};

pub(super) type Key = (String, u64);
#[derive(Default)]
pub(super) struct State {
    folded: HashSet<usize>,
    notes: HashMap<usize, Vec<usize>>,
    /// Bursts of steps opened or folded by hand, by chapter.
    pub chapters: HashMap<(Key, usize), bool>,
    /// Rows opened in place, by the first step they cover.
    pub steps: HashMap<(Key, usize), bool>,
    pub lanes: HashMap<(Key, String), bool>,
    /// Subagent blocks opened in place, by the first step that started them.
    pub agents: HashMap<(Key, Option<usize>), bool>,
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
        Self {
            key: (id.into(), seq),
            calls,
            lanes,
            chapters,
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
    fn notes(&self) -> impl Iterator<Item = &'a str> + '_ {
        self.chapters
            .iter()
            .map(|ch| ch.note)
            .filter(|note| !note.trim().is_empty())
    }
    fn all_succeeded(&self) -> bool {
        self.calls.iter().all(|step| step.done == Some(true)) && lanes::all_succeeded(self.lanes)
    }
}

/// What a rail draws besides its turn's own notes and steps.
struct Extras<'a> {
    /// Text the persona wrote before a step whose note hasn't arrived yet.
    provisional: Vec<&'a str>,
    /// Open the last chapter's steps unless someone folded them.
    open_last: bool,
    /// Only what needs the person: running and failed steps, and subagents.
    quiet: bool,
}

impl Workspace {
    // Keep approvals and recall in the conversation, whatever the rail shows.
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

    /// Where a reply's rail runs: under the avatar, or just inside the text
    /// for a personal chat, whose avatar sits in the name line.
    fn gutter(&self, i: usize) -> Gutter {
        let personal = self.personal_chat_view(i);
        if personal {
            return Gutter {
                center: 7.,
                inset: 18.,
                top: 0.,
            };
        }
        let diameter = row::diameter(false, self.hub.appearance);
        // The rail starts under the name line; its line starts under the avatar.
        Gutter {
            center: -(10. + diameter / 2.),
            inset: 0.,
            top: (diameter + 6. - 25.).max(0.),
        }
    }

    /// A settled reply's rail, and the cards that sit under its text.
    pub(in crate::shell) fn turn_rail(
        &self,
        i: usize,
        n: usize,
        quiet: bool,
        cx: &mut Context<Self>,
    ) -> (Div, Div) {
        let doc = &self.pages[i];
        let Some(m) = doc.meta.get(n).filter(|m| m["role"] == "assistant") else {
            return (div(), div());
        };
        let (Some(id), Some(seq)) = (
            m["run_id"].as_str().filter(|s| valid(s)),
            m["turn_seq"].as_u64(),
        ) else {
            return (div(), div());
        };
        if doc.meta.get(n + 1).is_some_and(|next| {
            next["role"] == "assistant" && next["run_id"] == id && next["turn_seq"] == seq
        }) {
            return (div(), div());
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
        let still = self.hub.appearance.still;
        let cards = div()
            .children(self.gate_views(i, id, seq, m["id"].as_str(), cx))
            .children(
                history
                    .and_then(|r| r.cards.get(&seq))
                    .map(|c| c.view(i, id, seq, still, true, cx)),
            );
        // A personal chat keeps finished work out of the way unless asked.
        let quiet = quiet
            && history.is_none_or(|h| !h.failed && h.active != Some(seq))
            && log.all_succeeded();
        // Under the text, so reading the steps in later never moves it.
        let unread = history.is_none_or(|h| h.failed);
        let cards = div()
            .children((unread && !quiet).then(|| rail::loader(i, n, log.key.clone(), history, cx)))
            .child(cards);
        let extras = Extras {
            provisional: Vec::new(),
            open_last: false,
            quiet,
        };
        (self.rail_view(i, &log, extras, cx), cards)
    }

    /// The live reply's rail: the turn so far, with text written before a
    /// step standing in for its note until the note arrives.
    pub(in crate::shell) fn live_rail(&self, i: usize, cx: &mut Context<Self>) -> Div {
        let d = &self.pages[i];
        let a = &d.activity;
        let Some(s) = d.session.as_ref() else {
            return div();
        };
        #[cfg(target_os = "macos")]
        if self.desktop.embedded
            && !a.has_steps()
            && s.partial.is_none()
            && let Some(card) = progress::sandbox(&self.desktop.sandbox_prep, cx)
        {
            return div().mb(px(8.)).child(card);
        }
        let row = d.page.messages.len();
        let mut log = match a.active() {
            Some((id, seq, run)) => Log::from_run(id, seq, Some(run), true, row),
            None => Log::from_run(a.live.as_deref().unwrap_or_default(), 0, None, true, row),
        };
        log.include_opening();
        let notes = log.notes().collect::<Vec<_>>();
        let provisional = s
            .closed
            .iter()
            .skip(notes.len())
            .map(String::as_str)
            .filter(|text| !notes.iter().any(|note| note.trim() == text.trim()))
            .collect::<Vec<_>>();
        // Steps fold once the persona writes again.
        let writing = !s.current().trim().is_empty() || !provisional.is_empty();
        let extras = Extras {
            provisional,
            open_last: !writing,
            quiet: self.personal_chat_view(i),
        };
        self.rail_view(i, &log, extras, cx)
    }

    fn rail_view(
        &self,
        i: usize,
        log: &Log<'_>,
        extras: Extras<'_>,
        cx: &mut Context<Self>,
    ) -> Div {
        let a = &self.pages[i].activity;
        let gutter = self.gutter(i);
        let shown = self.work_visible(i).then(|| a.inspected()).flatten();
        let rail = Rail {
            page: i,
            row: log.row,
            key: &log.key,
            calls: log.calls,
            lanes: log.lanes,
            live: log.live,
            still: self.hub.appearance.still || cx.reduce_motion(),
            quiet: extras.quiet,
            gutter,
            selected: shown.as_ref(),
            state: &a.log,
        };
        let row = log.row;
        let selected_step = match &shown {
            Some(inspect::Selection::Step(key, ix)) if *key == log.key => Some(*ix),
            _ => None,
        };
        let mut items = Vec::<AnyElement>::new();
        let mut ordinal = 0;
        let mut note = |items: &mut Vec<AnyElement>, text: &str| {
            let id = rail::note_id(&log.key, ordinal);
            items.push(rail::note(row, ordinal, id, text).into_any_element());
            ordinal += 1;
        };
        let mut steps_shown = false;
        for (index, ch) in log.chapters.iter().enumerate() {
            let last = index + 1 == log.chapters.len();
            let end = log
                .chapters
                .get(index + 1)
                .map_or(log.calls.len(), |next| next.first);
            if !ch.note.trim().is_empty() {
                note(&mut items, ch.note);
            }
            let open = a
                .log
                .chapters
                .get(&(log.key.clone(), index))
                .copied()
                .unwrap_or(extras.open_last && last)
                || selected_step.is_some_and(|ix| (ch.first..end).contains(&ix));
            let first = items.is_empty();
            if let Some(burst) = rail.burst(index, ch.first..end, open, last, cx) {
                steps_shown = true;
                items.push(
                    burst
                        .when(first, |d| d.mt(px((gutter.top - 8.).max(0.))))
                        .into_any_element(),
                );
            }
        }
        for text in &extras.provisional {
            note(&mut items, text);
        }
        if items.is_empty() {
            return div();
        }
        div()
            .debug_selector(move || format!("rail-{row}"))
            .relative()
            .flex()
            .flex_col()
            .mb(px(4.))
            // Under the avatar the line runs the whole rail, notes and all.
            .when(steps_shown && gutter.center < 0., |d| {
                d.child(rail.line(gutter.top, 12.))
            })
            .children(items)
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
        assert_eq!(log.calls.len(), 1);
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
    fn open(
        cx: &mut TestAppContext,
        (width, height): (f32, f32),
        setup: impl FnOnce(&mut Workspace) + 'static,
    ) -> (Entity<Workspace>, VisualTestContext) {
        cx.update(gpui_component::init);
        let mut workspace = None;
        let handle = cx.open_window(size(px(width), px(height)), |w, cx| {
            let view = cx.new(|cx| {
                let mut ws = Workspace::new(w, cx);
                ws.reference(true, w, cx);
                ws.pages[0].meta[1]["run_id"] = json!("test");
                ws.pages[0].meta[1]["turn_seq"] = json!(1);
                ws.hub.appearance.still = true;
                setup(&mut ws);
                ws
            });
            workspace = Some(view.clone());
            gpui_component::Root::new(view, w, cx)
        });
        let visual = VisualTestContext::from_window(handle.into(), cx);
        visual.run_until_parked();
        (workspace.unwrap(), visual)
    }

    #[cfg(feature = "snapshots")]
    fn click(visual: &mut VisualTestContext, id: &'static str) {
        let bounds = visual
            .debug_bounds(id)
            .unwrap_or_else(|| panic!("missing {id}"));
        visual.simulate_click(bounds.center(), Default::default());
        visual.run_until_parked();
    }

    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn a_settled_reply_keeps_its_notes_and_folds_each_burst(cx: &mut TestAppContext) {
        let (view, mut visual) = open(cx, (900., 1400.), |ws| {
            ws.pages[0].activity.sample_log(false);
        });
        // The persona's words read as prose, each burst of steps as one line.
        for id in [
            "note-1-0",
            "note-1-1",
            "note-1-2",
            "burst-1-0",
            "burst-1-1",
            "burst-1-2",
        ] {
            assert!(visual.debug_bounds(id).is_some(), "{id}");
        }
        let note = visual.debug_bounds("note-1-2").unwrap();
        let body = visual.debug_bounds("body-1").unwrap();
        assert!(note.bottom() <= body.top(), "notes come before the reply");
        assert!(visual.debug_bounds("step-0").is_none());
        click(&mut visual, "burst-1-0");
        assert!(visual.debug_bounds("step-0").is_some());
        assert!(visual.debug_bounds("step-1").is_some());
        assert!(visual.debug_bounds("step-2").is_none());
        click(&mut visual, "fold-1-0");
        assert!(visual.debug_bounds("step-0").is_none());
        visual.update(|_, cx| {
            let a = &view.read(cx).pages[0].activity;
            assert_eq!(
                a.log.chapters.get(&(("test".to_owned(), 1), 0)),
                Some(&false)
            );
        });
    }

    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn a_step_opens_in_the_work_pane_and_the_keyboard_walks_the_turn(cx: &mut TestAppContext) {
        let (view, mut visual) = open(cx, (1400., 1200.), |ws| {
            ws.pages[0].activity.sample_log(false);
        });
        click(&mut visual, "burst-1-0");
        click(&mut visual, "step-0");
        let key = ("test".to_owned(), 1);
        visual.update(|_, cx| {
            let a = &view.read(cx).pages[0].activity;
            assert_eq!(a.selected, Some(inspect::Selection::Step(key.clone(), 0)));
            // A pane is beside the chat, so nothing opens in place.
            assert_eq!(a.log.steps.get(&(key.clone(), 0)), None);
        });
        assert!(visual.debug_bounds("work-inspector").is_some());
        assert!(visual.debug_bounds("work-step-0").is_some());
        assert!(
            visual.debug_bounds("work-step-pending").is_none(),
            "it finished"
        );
        visual.simulate_keystrokes("down");
        visual.run_until_parked();
        assert!(visual.debug_bounds("work-step-1").is_some());
        // The next step sits in a folded burst, which opens to show where it is.
        visual.simulate_keystrokes("down");
        visual.run_until_parked();
        assert!(visual.debug_bounds("work-step-2").is_some());
        assert!(visual.debug_bounds("step-2").is_some());
        visual.simulate_keystrokes("up up up");
        visual.run_until_parked();
        assert!(visual.debug_bounds("work-step-0").is_some());
        visual.simulate_keystrokes("escape");
        visual.run_until_parked();
        assert!(visual.debug_bounds("work-inspector").is_none());
        visual.update(|_, cx| assert!(!view.read(cx).pages[0].activity.inspecting()));
        // Clicking the step the pane shows goes back to the turn's results.
        click(&mut visual, "step-0");
        assert!(visual.debug_bounds("work-step-0").is_some());
        click(&mut visual, "step-0");
        assert!(visual.debug_bounds("work-inspector").is_none());
        click(&mut visual, "step-0");
        click(&mut visual, "work-back");
        assert!(visual.debug_bounds("work-inspector").is_none());
        assert!(visual.debug_bounds("inspector-close").is_some());
    }

    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn a_docked_chat_opens_a_step_in_place(cx: &mut TestAppContext) {
        let (view, mut visual) = open(cx, (900., 1200.), |ws| {
            ws.pages[0].activity.sample_log(false);
            ws.pages[0].dock_only = true;
        });
        click(&mut visual, "burst-1-0");
        click(&mut visual, "step-0");
        visual.update(|_, cx| {
            let a = &view.read(cx).pages[0].activity;
            assert_eq!(a.log.steps.get(&(("test".to_owned(), 1), 0)), Some(&true));
            assert!(a.selected.is_none());
        });
        assert!(visual.debug_bounds("work-inspector").is_none());
        assert!(visual.debug_bounds("step-detail-0").is_some());
    }

    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn subagents_keep_their_place_on_the_rail_and_open_in_the_work_pane(cx: &mut TestAppContext) {
        let (view, mut visual) = open(cx, (1400., 1200.), |ws| {
            ws.pages[0].activity = Default::default();
            ws.pages[0].activity.sample_agents(false);
        });
        // The burst folds; the subagents it started never do.
        assert!(visual.debug_bounds("burst-1-0").is_some());
        assert!(visual.debug_bounds("rail-agents").is_some());
        for lane in [
            "rail-lane-explorer",
            "rail-lane-builder",
            "rail-lane-tests",
            "rail-lane-reviewer",
        ] {
            assert!(visual.debug_bounds(lane).is_some(), "{lane}");
        }
        // Two reads share a row; the call that started the subagents is
        // their block, not a step of its own.
        click(&mut visual, "burst-1-0");
        assert!(visual.debug_bounds("group-0").is_some());
        assert!(visual.debug_bounds("step-2").is_none());
        assert!(visual.debug_bounds("step-3").is_some());
        click(&mut visual, "rail-lane-explorer");
        assert!(visual.debug_bounds("work-inspector").is_some());
        click(&mut visual, "lane-explorer");
        visual.update(|_, cx| {
            let a = &view.read(cx).pages[0].activity;
            let key = ("test".to_owned(), 1);
            assert_eq!(
                a.selected,
                Some(inspect::Selection::Agents(key.clone(), Some(2..3)))
            );
            assert_eq!(a.log.lanes.get(&(key, "explorer".to_owned())), Some(&true));
        });
    }

    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn recalled_context_sits_under_the_reply_without_opening_steps(cx: &mut TestAppContext) {
        let (_, mut visual) = open(cx, (760., 1200.), |ws| {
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
        });
        let body = visual.debug_bounds("body-1").expect("missing body-1");
        let recalled = visual
            .debug_bounds("recalled-pill")
            .expect("missing recalled-pill");
        assert!(recalled.top() >= body.bottom());
        visual.simulate_click(recalled.center(), Default::default());
        visual.run_until_parked();
        assert!(visual.debug_bounds("sources-popup").is_some());
        assert!(visual.debug_bounds("step-0").is_none());
    }

    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn recalled_context_renders_standalone_without_a_rail(cx: &mut TestAppContext) {
        let (_, mut visual) = open(cx, (760., 1200.), |ws| {
            ws.pages[0].meta[1]["run_id"] = json!("recall-only");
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
        });
        assert!(visual.debug_bounds("rail-1").is_none());
        click(&mut visual, "recalled-pill");
        assert!(visual.debug_bounds("sources-popup").is_some());
    }

    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn housekeeping_stays_off_the_rail_and_a_failure_shows_its_error(cx: &mut TestAppContext) {
        let (_, mut visual) = open(cx, (900., 1000.), |ws| {
            ws.pages[0].meta[1]["run_id"] = json!("hk");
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
        });
        // Folded, the failure still has its own row and its error.
        assert!(visual.debug_bounds("burst-1-0").is_some());
        assert!(visual.debug_bounds("step-2").is_some());
        assert!(visual.debug_bounds("step-error-2").is_some());
        assert!(visual.debug_bounds("step-1").is_none());
        click(&mut visual, "burst-1-0");
        assert!(visual.debug_bounds("step-1").is_some());
        assert!(visual.debug_bounds("step-0").is_none());
    }

    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn turn_details_in_action_bar_opens_without_opening_steps(cx: &mut TestAppContext) {
        let (_, mut visual) = open(cx, (900., 900.), |ws| {
            let meta = &mut ws.pages[0].meta[1];
            meta["harness"] = json!("codex");
            meta["model"] = json!("gpt-5");
            meta["execution_backend"] = json!("contained");
            meta["context_tokens"] = json!(38_000);
            meta["effective_auto_rollover_tokens"] = json!(200_000);
            ws.pages[0].activity.sample_log(false);
        });
        click(&mut visual, "turn-details-btn-1");
        assert!(visual.debug_bounds("turn-details-panel-1").is_some());
        assert!(visual.debug_bounds("step-0").is_none());
    }

    #[cfg(feature = "snapshots")]
    #[gpui::test]
    fn a_live_turn_at_175_percent_keeps_its_rail_in_the_chat(cx: &mut TestAppContext) {
        let (view, mut visual) = open(cx, (760., 960.), |ws| {
            ws.interface_scale = 1.75;
            ws.hub.appearance.reading_scale = 1.75;
            let d = &mut ws.pages[0];
            d.page.messages.truncate(1);
            d.meta.truncate(1);
            d.items.truncate(1);
            d.session.as_mut().unwrap().busy = true;
            d.activity = Default::default();
            d.activity.sample_log(true);
            d.scroll.scroll_to_bottom();
        });
        // Earlier bursts fold; the one still running stays open.
        assert!(visual.debug_bounds("rail-1").is_some());
        assert!(visual.debug_bounds("burst-1-0").is_some());
        assert!(visual.debug_bounds("step-5").is_some());
        assert!(visual.debug_bounds("orbit-portrait").is_some());
        click(&mut visual, "step-5");
        assert!(visual.debug_bounds("work-step-5").is_some());
        // Its output only comes with its result, and the pane says so.
        assert!(visual.debug_bounds("work-step-pending").is_some());
        click(&mut visual, "work-follow");
        visual.update(|_, cx| {
            let a = &view.read(cx).pages[0].activity;
            assert!(a.follow && a.selected.is_none());
            let running = Some(inspect::Selection::Step(("test".to_owned(), 1), 5));
            assert_eq!(a.inspected(), running);
        });
        click(&mut visual, "inspector-close");
        assert!(visual.debug_bounds("work-inspector").is_none());
        assert!(visual.debug_bounds("step-5").is_some());
        visual.update(|_, cx| assert!(!view.read(cx).pages[0].activity.inspecting()));
    }
}
