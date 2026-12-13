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
