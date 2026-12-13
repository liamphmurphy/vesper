//! The chat's work log: a turn's reasoning blocks, work notes and tool steps folded into one
//! chronological list (`ChatWorkLogLogic.swift`).

use std::collections::HashSet;

use super::fold::{TaIntentTag, TaStepState, TaThinkingBlock, TaTurnStep};

/// A note closes when the tool call after it starts, and the two events reach the client a
/// moment apart, so a note sorts this far ahead of its own timestamp.
pub const NOTE_LEAD_SECONDS: f64 = 0.3;

/// A work note (what a persona says between tool calls) as one row of a turn's work log.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct TaWorkLogNote {
    pub id: String,
    /// The note's Markdown without its `New approach:` / `Surprise:` prefix.
    pub text: String,
    pub tag: Option<TaIntentTag>,
    /// When the note closed (epoch seconds), used to place it among the turn's steps.
    pub at: Option<f64>,
}

/// One row of a turn's work log: everything the turn did or said that isn't the answer.
#[derive(Debug, Clone, PartialEq, uniffi::Enum)]
pub enum TaWorkLogEntry {
    Thought {
        block: TaThinkingBlock,
    },
    Note {
        note: TaWorkLogNote,
    },
    /// `shows_intent` is false when the step's intent line repeats a note already in the log.
    Step {
        step: TaTurnStep,
        shows_intent: bool,
    },
}

/// A work note and the rows that followed it until the next note: what the persona said it would
/// do, then what it did.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct TaWorkLogChapter {
    pub id: String,
    /// `None` for the rows before the turn's first note.
    pub note: Option<TaWorkLogNote>,
    /// The chapter's thoughts and steps, in order.
    pub entries: Vec<TaWorkLogEntry>,
    pub step_count: i64,
    /// From the first step's start to the last one's end, once every step has ended.
    pub duration_ms: Option<i64>,
    /// `Failed` when a step failed, `Active` while one runs, otherwise `Done`.
    pub state: TaStepState,
}

/// A work log grouped by its notes. `chapters` is empty when the turn said nothing between tool
/// calls, and the log draws as a flat list. Planned steps that haven't started stay out of the
/// chapters, in `planned`.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct TaWorkLogChapters {
    pub chapters: Vec<TaWorkLogChapter>,
    pub planned: Vec<TaWorkLogEntry>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, uniffi::Record)]
pub struct TaWorkLogCounts {
    pub thoughts: i64,
    pub notes: i64,
    pub steps: i64,
}

fn normalized(text: &str) -> String {
    text.trim().to_lowercase()
}

/// The turn's rows in the order they happened. Steps keep their own order; thoughts and notes
/// slot in by time. A planned step that hasn't started sorts after everything.
pub fn entries(
    thoughts: &[TaThinkingBlock],
    notes: &[TaWorkLogNote],
    steps: &[TaTurnStep],
) -> Vec<TaWorkLogEntry> {
    struct Keyed {
        time: f64,
        rank: u8,
        order: usize,
        entry: TaWorkLogEntry,
    }

    let note_texts: HashSet<String> = notes
        .iter()
        .map(|n| normalized(&n.text))
        .filter(|t| !t.is_empty())
        .collect();
    let mut keyed: Vec<Keyed> = Vec::with_capacity(thoughts.len() + notes.len() + steps.len());

    let mut previous_step_time = f64::NEG_INFINITY;
    for step in steps {
        let time = match step.started_at {
            Some(started) => started.max(previous_step_time),
            None if step.state == TaStepState::Planned => f64::INFINITY,
            None => previous_step_time,
        };
        if time.is_finite() {
            previous_step_time = time;
        }
        let intent = normalized(step.intent.as_deref().unwrap_or(""));
        let shows_intent = !intent.is_empty() && !note_texts.contains(&intent);
        keyed.push(Keyed {
            time,
            rank: 1,
            order: keyed.len(),
            entry: TaWorkLogEntry::Step {
                step: step.clone(),
                shows_intent,
            },
        });
    }
    for block in thoughts {
        keyed.push(Keyed {
            time: block.at,
            rank: 0,
            order: keyed.len(),
            entry: TaWorkLogEntry::Thought {
                block: block.clone(),
            },
        });
    }
    for note in notes {
        keyed.push(Keyed {
            time: note.at.map_or(f64::INFINITY, |at| at - NOTE_LEAD_SECONDS),
            rank: 0,
            order: keyed.len(),
            entry: TaWorkLogEntry::Note { note: note.clone() },
        });
    }

    keyed.sort_by(|a, b| {
        a.time
            .total_cmp(&b.time)
            .then(a.rank.cmp(&b.rank))
            .then(a.order.cmp(&b.order))
    });
    keyed.into_iter().map(|k| k.entry).collect()
}

/// Groups `entries` (in the order [`entries`] returns them) under the notes that lead them.
pub fn chapters(entries: &[TaWorkLogEntry]) -> TaWorkLogChapters {
    let mut out = TaWorkLogChapters {
        chapters: Vec::new(),
        planned: Vec::new(),
    };
    if !entries
        .iter()
        .any(|e| matches!(e, TaWorkLogEntry::Note { .. }))
    {
        return out;
    }
    for entry in entries {
        match entry {
            TaWorkLogEntry::Note { note } => out.chapters.push(TaWorkLogChapter {
                id: format!("chapter-{}", note.id),
                note: Some(note.clone()),
                entries: Vec::new(),
                step_count: 0,
                duration_ms: None,
                state: TaStepState::Done,
            }),
            TaWorkLogEntry::Step { step, .. }
                if step.state == TaStepState::Planned && step.started_at.is_none() =>
            {
                out.planned.push(entry.clone());
            }
            _ => {
                if out.chapters.is_empty() {
                    out.chapters.push(TaWorkLogChapter {
                        id: "chapter-start".to_string(),
                        note: None,
                        entries: Vec::new(),
                        step_count: 0,
                        duration_ms: None,
                        state: TaStepState::Done,
                    });
                }
                if let Some(chapter) = out.chapters.last_mut() {
                    chapter.entries.push(entry.clone());
                }
            }
        }
    }
    for chapter in &mut out.chapters {
        summarize_chapter(chapter);
    }
    out
}

fn summarize_chapter(chapter: &mut TaWorkLogChapter) {
    let steps: Vec<&TaTurnStep> = chapter
        .entries
        .iter()
        .filter_map(|e| match e {
            TaWorkLogEntry::Step { step, .. } => Some(step),
            _ => None,
        })
        .collect();
    chapter.step_count = steps.len() as i64;
    chapter.state = if steps.iter().any(|s| s.state == TaStepState::Failed) {
        TaStepState::Failed
    } else if steps.iter().any(|s| s.state == TaStepState::Active) {
        TaStepState::Active
    } else {
        TaStepState::Done
    };
    let start = steps.iter().filter_map(|s| s.started_at).reduce(f64::min);
    let all_ended = steps.iter().all(|s| s.ended_at.is_some());
    let end = steps.iter().filter_map(|s| s.ended_at).reduce(f64::max);
    chapter.duration_ms = match (start, end) {
        (Some(start), Some(end)) if all_ended && chapter.state != TaStepState::Active => {
            Some(((end - start).max(0.0) * 1000.0).round() as i64)
        }
        _ => None,
    };
}

pub fn counts(entries: &[TaWorkLogEntry]) -> TaWorkLogCounts {
    let mut counts = TaWorkLogCounts::default();
    for entry in entries {
        match entry {
            TaWorkLogEntry::Thought { .. } => counts.thoughts += 1,
            TaWorkLogEntry::Note { .. } => counts.notes += 1,
            TaWorkLogEntry::Step { .. } => counts.steps += 1,
        }
    }
    counts
}

/// "3 thoughts · 2 notes · 2 steps", leaving out what the turn didn't have.
pub fn summary(counts: &TaWorkLogCounts) -> String {
    let mut parts = Vec::new();
    for (n, one, many) in [
        (counts.thoughts, "thought", "thoughts"),
        (counts.notes, "note", "notes"),
        (counts.steps, "step", "steps"),
    ] {
        if n > 0 {
            parts.push(format!("{n} {}", if n == 1 { one } else { many }));
        }
    }
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(key: &str, at: Option<f64>, state: TaStepState, intent: Option<&str>) -> TaTurnStep {
        TaTurnStep {
            key: key.into(),
            title: key.into(),
            state,
            kind: None,
            added: false,
            detail: None,
            intent: intent.map(str::to_string),
            tag: None,
            reasoning: false,
            started_at: at,
            ended_at: at.map(|a| a + 0.5),
            script_id: None,
        }
    }

    fn done(key: &str, at: f64) -> TaTurnStep {
        step(key, Some(at), TaStepState::Done, None)
    }

    fn thought(seq: i64, at: f64) -> TaThinkingBlock {
        TaThinkingBlock {
            seq,
            text: format!("thought {seq}"),
            heading: None,
            at,
        }
    }

    fn note(id: &str, text: &str, at: Option<f64>) -> TaWorkLogNote {
        TaWorkLogNote {
            id: id.into(),
            text: text.into(),
            tag: None,
            at,
        }
    }

    fn ids(entries: &[TaWorkLogEntry]) -> Vec<String> {
        entries
            .iter()
            .map(|e| match e {
                TaWorkLogEntry::Thought { block } => format!("thought-{}", block.seq),
                TaWorkLogEntry::Note { note } => format!("note-{}", note.id),
                TaWorkLogEntry::Step { step, .. } => format!("step-{}", step.key),
            })
            .collect()
    }

    #[test]
    fn interleaves_thoughts_notes_and_steps_by_time() {
        let out = entries(
            &[thought(1, 100.0), thought(2, 112.0)],
            &[
                note("n1", "Looking at the views", Some(105.0)),
                note("n2", "Reasoning differs", Some(115.0)),
            ],
            &[done("a", 105.0), done("b", 115.0)],
        );
        // A note closes as the next tool call starts, so it leads the step with the same time.
        assert_eq!(
            ids(&out),
            [
                "thought-1",
                "note-n1",
                "step-a",
                "thought-2",
                "note-n2",
                "step-b"
            ]
        );
    }

    #[test]
    fn planned_steps_sort_last_and_keep_their_order() {
        let out = entries(
            &[thought(1, 50.0)],
            &[],
            &[
                done("done", 40.0),
                step("p1", None, TaStepState::Planned, None),
                step("p2", None, TaStepState::Planned, None),
            ],
        );
        assert_eq!(ids(&out), ["step-done", "thought-1", "step-p1", "step-p2"]);
    }

    #[test]
    fn untimed_note_goes_after_started_work() {
        let out = entries(&[], &[note("n", "hi", None)], &[done("a", 10.0)]);
        assert_eq!(ids(&out), ["step-a", "note-n"]);
    }

    #[test]
    fn step_without_a_start_time_stays_after_the_step_before_it() {
        let out = entries(
            &[thought(1, 20.0)],
            &[],
            &[
                done("a", 10.0),
                step("b", None, TaStepState::Active, None),
                done("c", 30.0),
            ],
        );
        assert_eq!(ids(&out), ["step-a", "step-b", "thought-1", "step-c"]);
    }

    #[test]
    fn step_intent_repeating_a_note_is_hidden() {
        let out = entries(
            &[],
            &[note("n", "Trying the other route", Some(9.0))],
            &[
                step(
                    "a",
                    Some(10.0),
                    TaStepState::Done,
                    Some("  trying the other route "),
                ),
                step("b", Some(11.0), TaStepState::Done, Some("Something else")),
                done("c", 12.0),
            ],
        );
        let shows: Vec<(String, bool)> = out
            .iter()
            .filter_map(|e| match e {
                TaWorkLogEntry::Step { step, shows_intent } => {
                    Some((step.key.clone(), *shows_intent))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            shows,
            [("a".into(), false), ("b".into(), true), ("c".into(), false)]
        );
    }

    fn chapter_ids(grouped: &TaWorkLogChapters) -> Vec<(String, Vec<String>)> {
        grouped
            .chapters
            .iter()
            .map(|c| (c.id.clone(), ids(&c.entries)))
            .collect()
    }

    #[test]
    fn chapters_group_rows_under_the_note_before_them() {
        let out = entries(
            &[thought(1, 100.0), thought(2, 112.0)],
            &[
                note("n1", "Checking the branch", Some(105.0)),
                note("n2", "Now the tests", Some(115.0)),
            ],
            &[
                done("a", 103.0),
                done("b", 105.0),
                done("c", 108.0),
                done("d", 115.0),
                step("p", None, TaStepState::Planned, None),
            ],
        );
        let grouped = chapters(&out);
        assert_eq!(
            chapter_ids(&grouped),
            [
                (
                    "chapter-start".into(),
                    vec!["thought-1".into(), "step-a".into()]
                ),
                (
                    "chapter-n1".into(),
                    vec!["step-b".into(), "step-c".into(), "thought-2".into()]
                ),
                ("chapter-n2".into(), vec!["step-d".into()]),
            ]
        );
        assert!(grouped.chapters[0].note.is_none());
        assert_eq!(ids(&grouped.planned), ["step-p"]);
        // b starts at 105, c ends at 108.5.
        assert_eq!(grouped.chapters[1].step_count, 2);
        assert_eq!(grouped.chapters[1].duration_ms, Some(3_500));
        assert_eq!(grouped.chapters[1].state, TaStepState::Done);
    }

    #[test]
    fn chapter_state_and_duration_follow_its_steps() {
        let out = entries(
            &[],
            &[
                note("n1", "Running it", Some(10.0)),
                note("n2", "Retrying", Some(20.0)),
                note("n3", "Thinking it over", Some(30.0)),
            ],
            &[
                step("a", Some(10.0), TaStepState::Failed, None),
                step("b", Some(20.0), TaStepState::Active, None),
            ],
        );
        let grouped = chapters(&out);
        let states: Vec<(TaStepState, Option<i64>, i64)> = grouped
            .chapters
            .iter()
            .map(|c| (c.state, c.duration_ms, c.step_count))
            .collect();
        assert_eq!(
            states,
            [
                (TaStepState::Failed, Some(500), 1),
                (TaStepState::Active, None, 1),
                (TaStepState::Done, None, 0),
            ]
        );
    }

    #[test]
    fn no_notes_means_no_chapters() {
        let out = entries(&[thought(1, 1.0)], &[], &[done("a", 2.0)]);
        let grouped = chapters(&out);
        assert!(grouped.chapters.is_empty());
        assert!(grouped.planned.is_empty());
    }

    #[test]
    fn counts_and_summary_pluralise_and_skip_zeros() {
        let out = entries(
            &[thought(1, 1.0)],
            &[note("n1", "a", Some(2.0)), note("n2", "b", Some(3.0))],
            &[done("a", 4.0)],
        );
        let c = counts(&out);
        assert_eq!(
            c,
            TaWorkLogCounts {
                thoughts: 1,
                notes: 2,
                steps: 1
            }
        );
        assert_eq!(summary(&c), "1 thought · 2 notes · 1 step");
        assert_eq!(
            summary(&TaWorkLogCounts {
                steps: 3,
                ..Default::default()
            }),
            "3 steps"
        );
        assert_eq!(summary(&TaWorkLogCounts::default()), "");
    }
}
