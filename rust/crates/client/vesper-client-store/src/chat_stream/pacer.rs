//! Adaptive streaming pacer and trailing fade timeline, ported from
//! `macos/Sources/VesperCore/Native/Chat/ChatStreamingPacer.swift`.
//!
//! Smooths bursty SSE `chat.delta` arrivals into a steady, word-aligned stream for live chat
//! rendering, automatically speeding up as queued text grows and snapping cleanly on markdown
//! fence opener/closer lines.

/// Base reveal speed on calm streams (characters/sec).
pub const BASE_CHARS_PER_SECOND: f64 = 140.0;
/// Proportional catch-up multiplier per queued character so bursts drain in ~80–120 ms.
pub const BACKLOG_RATE_MULTIPLIER: f64 = 10.0;
/// Upper speed bound during active streaming so massive bursts still glide smoothly.
pub const MAX_ACTIVE_CHARS_PER_SECOND: f64 = 4200.0;
/// Floor speed once `is_done` arrives so the final tail settles quickly before handoff.
pub const FINISHING_MIN_CHARS_PER_SECOND: f64 = 1400.0;
/// Maximum characters to peek ahead when snapping to a word boundary.
const MAX_WORD_SNAP_LOOKAHEAD: usize = 16;
/// Maximum initial seed length for instant sub-frame TTFT on the first chunk of a segment.
const INITIAL_SEED_LIMIT: usize = 14;

/// Portable value state for `ChatStreamingPacer`.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CsPacerState {
    pub target_text: String,
    pub revealed_text: String,
    pub segment_generation: i64,
    pub is_done: bool,
    pub revealed_utf8_offset: u64,
    pub fractional_budget: f64,
}

impl Default for CsPacerState {
    fn default() -> Self {
        Self {
            target_text: String::new(),
            revealed_text: String::new(),
            segment_generation: 0,
            is_done: false,
            revealed_utf8_offset: 0,
            fractional_budget: 0.0,
        }
    }
}

/// Result of a `cs_pacer_sync` or `cs_pacer_advance` step.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CsPacerStepResult {
    pub state: CsPacerState,
    pub changed: bool,
}

/// Synchronizes the pacer with the latest raw stream buffer from `ChatStreamingTurn`.
/// Returns the updated state and `changed = true` when `revealed_text` changed synchronously.
#[uniffi::export]
pub fn cs_pacer_sync(
    mut state: CsPacerState,
    target: String,
    is_done: bool,
    segment_generation: i64,
    snap_immediately: bool,
) -> CsPacerStepResult {
    let previous_revealed = state.revealed_text.clone();
    let segment_reset = segment_generation != state.segment_generation
        || !target.starts_with(state.revealed_text.as_str());

    if segment_reset {
        state.segment_generation = segment_generation;
        state.revealed_utf8_offset = 0;
        state.revealed_text.clear();
        state.fractional_budget = 0.0;
    }

    state.target_text = target;
    state.is_done = is_done;

    if state.target_text.is_empty() {
        state.revealed_utf8_offset = 0;
        state.revealed_text.clear();
        state.fractional_budget = 0.0;
        let changed = state.revealed_text != previous_revealed;
        return CsPacerStepResult { state, changed };
    }

    if snap_immediately {
        state = cs_pacer_snap_to_end(state);
        let changed = state.revealed_text != previous_revealed;
        return CsPacerStepResult { state, changed };
    }

    // Seed the first word/phrase synchronously on an empty segment so TTFT never waits for a tick.
    if state.revealed_utf8_offset == 0 {
        if is_done && state.target_text.len() <= 48 {
            state = cs_pacer_snap_to_end(state);
        } else {
            advance_by_characters(&mut state, INITIAL_SEED_LIMIT);
        }
    }

    let changed = state.revealed_text != previous_revealed;
    CsPacerStepResult { state, changed }
}

/// Advances `revealed_text` by one frame interval (`dt` in seconds) at a queue-adaptive rate.
/// Returns the updated state and `changed = true` when `revealed_text` changed.
#[uniffi::export]
pub fn cs_pacer_advance(mut state: CsPacerState, dt: f64) -> CsPacerStepResult {
    let target_len = state.target_text.len() as u64;
    if state.revealed_utf8_offset >= target_len {
        return CsPacerStepResult {
            state,
            changed: false,
        };
    }

    let clamped_dt = dt.clamp(0.0, 0.05);
    if clamped_dt <= 0.0 {
        return CsPacerStepResult {
            state,
            changed: false,
        };
    }

    let backlog = (target_len - state.revealed_utf8_offset) as f64;
    let rate = if state.is_done {
        FINISHING_MIN_CHARS_PER_SECOND.max(backlog * 20.0)
    } else {
        MAX_ACTIVE_CHARS_PER_SECOND.min(BASE_CHARS_PER_SECOND + backlog * BACKLOG_RATE_MULTIPLIER)
    };

    state.fractional_budget += rate * clamped_dt;
    if state.fractional_budget < 1.0 {
        return CsPacerStepResult {
            state,
            changed: false,
        };
    }

    let step = state.fractional_budget.floor() as usize;
    state.fractional_budget -= step as f64;

    let previous_offset = state.revealed_utf8_offset;
    advance_by_characters(&mut state, step);
    let changed = state.revealed_utf8_offset != previous_offset;
    CsPacerStepResult { state, changed }
}

/// Immediately reveals all buffered text.
#[uniffi::export]
pub fn cs_pacer_snap_to_end(mut state: CsPacerState) -> CsPacerState {
    state.revealed_utf8_offset = state.target_text.len() as u64;
    state.revealed_text = state.target_text.clone();
    state.fractional_budget = 0.0;
    state
}

/// Resets target, revealed text, offset, budget, and done flag (preserving `segment_generation`).
#[uniffi::export]
pub fn cs_pacer_reset(mut state: CsPacerState) -> CsPacerState {
    state.target_text.clear();
    state.revealed_text.clear();
    state.revealed_utf8_offset = 0;
    state.fractional_budget = 0.0;
    state.is_done = false;
    state
}

fn advance_by_characters(state: &mut CsPacerState, count: usize) {
    let target = state.target_text.as_str();
    let offset = (state.revealed_utf8_offset as usize).min(target.len());
    if count == 0 || offset >= target.len() {
        return;
    }

    let start_idx = next_char_boundary(target, offset);
    let target_idx = advance_n_chars(target, start_idx, count);

    let mut snapped_idx = snap_to_complete_fence_line_if_needed(target, target_idx);
    snapped_idx = snap_to_word_boundary_if_needed(target, snapped_idx);

    // Charge any extra lookahead characters gently against fractional_budget so rate stays smooth.
    if snapped_idx > target_idx {
        let extra = target[target_idx..snapped_idx].chars().count();
        state.fractional_budget = (state.fractional_budget - extra as f64).max(-12.0);
    }

    state.revealed_utf8_offset = snapped_idx as u64;
    state.revealed_text = target[..snapped_idx].to_string();
}

fn next_char_boundary(s: &str, mut idx: usize) -> usize {
    if idx >= s.len() {
        return s.len();
    }
    while idx < s.len() && !s.is_char_boundary(idx) {
        idx += 1;
    }
    idx
}

fn advance_n_chars(s: &str, start: usize, count: usize) -> usize {
    let mut idx = start;
    let mut remaining = count;
    for ch in s[start..].chars() {
        if remaining == 0 {
            break;
        }
        idx += ch.len_utf8();
        remaining -= 1;
    }
    idx
}

/// When the reveal cursor lands inside a markdown fence opener/closer line (e.g. ```` ```chart ````),
/// advance to the newline if already buffered so `ChatStreamingMarkdownLogic` classifies rich
/// blocks cleanly without flashing partial fence syntax.
fn snap_to_complete_fence_line_if_needed(target: &str, candidate: usize) -> usize {
    if candidate >= target.len() {
        return candidate;
    }
    let line_start = match target[..candidate].rfind('\n') {
        Some(nl) => nl + 1,
        None => 0,
    };
    let line_prefix = target[line_start..candidate].trim_start_matches([' ', '\t']);
    let Some(first) = line_prefix.chars().next() else {
        return candidate;
    };
    if first != '`' && first != '~' {
        return candidate;
    }
    let full_line_trimmed = target[line_start..].trim_start_matches([' ', '\t']);
    let full_fence_run = full_line_trimmed
        .chars()
        .take_while(|&c| c == first)
        .count();
    if full_fence_run < 3 {
        return candidate;
    }
    if let Some(rel_end) = target[candidate..].find('\n') {
        return candidate + rel_end + 1;
    }
    candidate
}

/// Snaps forward to the end of the current word (up to `MAX_WORD_SNAP_LOOKAHEAD` characters) so
/// streaming glides on word boundaries instead of chopping words mid-glyph.
fn snap_to_word_boundary_if_needed(target: &str, candidate: usize) -> usize {
    if candidate >= target.len() {
        return candidate;
    }
    let rest = &target[candidate..];
    let Some(ch) = rest.chars().next() else {
        return candidate;
    };
    if is_break_boundary(ch) {
        // Include a single trailing space if present so spacing doesn't lag behind its word.
        if ch == ' ' {
            return candidate + ch.len_utf8();
        }
        return candidate;
    }

    let mut cursor = candidate;
    for (steps, c) in rest.chars().enumerate() {
        if steps >= MAX_WORD_SNAP_LOOKAHEAD {
            break;
        }
        if is_break_boundary(c) {
            return if c == ' ' {
                cursor + c.len_utf8()
            } else {
                cursor
            };
        }
        cursor += c.len_utf8();
    }
    if cursor == target.len() {
        return target.len();
    }
    // Very long token (URL, hash, identifier) with no nearby break: advance to candidate directly.
    candidate
}

fn is_break_boundary(ch: char) -> bool {
    ch.is_whitespace()
}

// MARK: - StreamingFadeTimeline

/// One newly-revealed UTF-16 character range fading smoothly from 0 -> 1 opacity.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CsFadeRun {
    pub location: i64,
    pub length: i64,
    pub started_at: f64,
    pub duration: f64,
}

/// One active fade run paired with its eased opacity alpha in `[0, 1]`.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CsFadeActiveAlpha {
    pub run: CsFadeRun,
    pub alpha: f64,
}

/// Portable value state for `StreamingFadeTimeline`.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CsFadeTimelineState {
    pub last_text: String,
    pub active_runs: Vec<CsFadeRun>,
    pub fade_duration: f64,
}

/// Result of `cs_fade_active_alphas` containing pruned state and current `(run, alpha)` pairs.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct CsFadeAlphasResult {
    pub state: CsFadeTimelineState,
    pub alphas: Vec<CsFadeActiveAlpha>,
}

/// Smooth cubic ease-out curve (`0 -> 1`) for natural ink-settling opacity.
#[uniffi::export]
pub fn cs_fade_ease_out_cubic(progress: f64) -> f64 {
    let t = progress.clamp(0.0, 1.0);
    let inv = 1.0 - t;
    1.0 - inv * inv * inv
}

/// Computes the shared UTF-16 prefix length between two strings.
#[uniffi::export]
pub fn cs_fade_common_utf16_prefix_length(lhs: String, rhs: String) -> i64 {
    common_utf16_prefix_len(&lhs, &rhs) as i64
}

fn common_utf16_prefix_len(lhs: &str, rhs: &str) -> usize {
    lhs.encode_utf16()
        .zip(rhs.encode_utf16())
        .take_while(|(a, b)| a == b)
        .count()
}

/// Records a newly rendered string at `now`.
#[uniffi::export]
pub fn cs_fade_record_rendered_text(
    mut state: CsFadeTimelineState,
    new_text: String,
    now: f64,
    fade_if_initial: bool,
) -> CsFadeTimelineState {
    prune_expired_in_place(&mut state, now);
    let new_length = new_text.encode_utf16().count() as i64;

    if state.last_text.is_empty() && !fade_if_initial {
        state.last_text = new_text;
        state.active_runs.clear();
        return state;
    }

    if new_text == state.last_text {
        return state;
    }

    let prefix_len = common_utf16_prefix_len(&state.last_text, &new_text) as i64;
    state.last_text = new_text;

    // Clip or discard any existing runs that extend past the unchanged prefix.
    let mut clipped = Vec::with_capacity(state.active_runs.len() + 1);
    for mut run in state.active_runs.drain(..) {
        if run.location >= prefix_len {
            continue;
        }
        if run.location + run.length > prefix_len {
            run.length = prefix_len - run.location;
        }
        if run.length > 0 {
            clipped.push(run);
        }
    }
    state.active_runs = clipped;

    let added_length = new_length - prefix_len;
    if added_length > 0 && state.fade_duration > 0.0 {
        state.active_runs.push(CsFadeRun {
            location: prefix_len,
            length: added_length,
            started_at: now,
            duration: state.fade_duration,
        });
    }

    state
}

/// Removes runs whose fade has finished at `now`.
#[uniffi::export]
pub fn cs_fade_prune_expired(mut state: CsFadeTimelineState, now: f64) -> CsFadeTimelineState {
    prune_expired_in_place(&mut state, now);
    state
}

fn prune_expired_in_place(state: &mut CsFadeTimelineState, now: f64) {
    state
        .active_runs
        .retain(|run| run.duration > 0.0 && (now - run.started_at) < run.duration);
}

/// Returns `(run, alpha)` pairs for all currently fading ranges at `now`, after pruning
/// completed runs. Alpha is clamped to `[0, 1]` via `cs_fade_ease_out_cubic`.
#[uniffi::export]
pub fn cs_fade_active_alphas(mut state: CsFadeTimelineState, now: f64) -> CsFadeAlphasResult {
    prune_expired_in_place(&mut state, now);
    let alphas = state
        .active_runs
        .iter()
        .map(|run| {
            let progress = ((now - run.started_at) / run.duration).max(0.0);
            CsFadeActiveAlpha {
                run: run.clone(),
                alpha: cs_fade_ease_out_cubic(progress),
            }
        })
        .collect();
    CsFadeAlphasResult { state, alphas }
}

/// Clears all active fade runs while optionally retaining or resetting `last_text`.
#[uniffi::export]
pub fn cs_fade_clear(mut state: CsFadeTimelineState, reset_text: bool) -> CsFadeTimelineState {
    state.active_runs.clear();
    if reset_text {
        state.last_text.clear();
    }
    state
}

#[cfg(test)]
mod tests {
    use super::*;
    use vesper_client_rich_blocks::streaming::rb_streaming_prepare_for_display;

    #[test]
    fn pacer_smooths_bursts_on_word_boundaries_and_catches_up() {
        let mut state = CsPacerState::default();
        let burst = "Adaptive pacing turns jagged forty millisecond server chunks into a calm continuous flow without making fast models feel sluggish or delayed.";

        let res = cs_pacer_sync(state, burst.to_string(), false, 1, false);
        state = res.state;
        assert!(res.changed);
        assert!(!state.revealed_text.is_empty());
        assert!(state.revealed_text.len() < burst.len());
        assert!(state.revealed_text.ends_with(' '));
        assert!((state.revealed_utf8_offset as usize) < state.target_text.len());

        let mut frames = 0;
        let mut last_len = state.revealed_text.len();
        while (state.revealed_utf8_offset as usize) < state.target_text.len() && frames < 30 {
            frames += 1;
            let step = cs_pacer_advance(state, 0.025);
            state = step.state;
            if step.changed {
                assert!(state.revealed_text.len() > last_len);
                if (state.revealed_utf8_offset as usize) < state.target_text.len() {
                    let last_char = state.revealed_text.chars().last().unwrap();
                    assert!(
                        last_char.is_whitespace(),
                        "Mid-stream reveal '{}' should land on word boundary",
                        state.revealed_text
                    );
                }
                last_len = state.revealed_text.len();
            }
        }
        assert_eq!(state.revealed_text, burst);
        assert!(frames > 2);

        // Snap immediately
        let snapped = cs_pacer_sync(CsPacerState::default(), burst.to_string(), false, 1, true);
        assert_eq!(snapped.state.revealed_text, burst);
        assert_eq!(snapped.state.revealed_utf8_offset as usize, burst.len());

        // Segment reset clears revealed text
        let reset = cs_pacer_sync(state, String::new(), false, 2, false);
        assert!(reset.changed);
        assert_eq!(reset.state.revealed_text, "");
        assert_eq!(reset.state.revealed_utf8_offset, 0);
    }

    #[test]
    fn pacer_snaps_markdown_fence_lines_cleanly() {
        let markdown = "Revenue summary:\n\n```chart\n{\"type\":\"bar\",\"title\":\"Q4 Revenue\",\"categories\":[\"Oct\",\"Nov\",\"Dec\"],\"series\":[{\"name\":\"ARR\",\"values\":[12,15,19]}]}\n```\nAll set.";
        let mut state = cs_pacer_sync(
            CsPacerState::default(),
            markdown.to_string(),
            false,
            1,
            false,
        )
        .state;

        let mut saw_pending_chart = false;
        let mut steps = 0;
        while (state.revealed_utf8_offset as usize) < state.target_text.len() && steps < 60 {
            let display = rb_streaming_prepare_for_display(state.revealed_text.clone());
            if display.pending_rich_block.as_ref().map(|p| p.kind.as_str()) == Some("chart") {
                saw_pending_chart = true;
            }
            let has_closed = state.revealed_text.contains("\n```\n");
            if !has_closed {
                assert!(
                    !display.markdown.contains("```"),
                    "Unclosed rich fence opener flashed backticks: {}",
                    display.markdown
                );
            }
            state = cs_pacer_advance(state, 0.025).state;
            steps += 1;
        }
        assert!(saw_pending_chart);
        assert_eq!(state.revealed_text, markdown);
    }

    #[test]
    fn pacer_handles_short_done_seed_and_reset() {
        let short = "All done!";
        let res = cs_pacer_sync(CsPacerState::default(), short.to_string(), true, 1, false);
        assert!(res.changed);
        assert_eq!(res.state.revealed_text, short);

        let cleared = cs_pacer_reset(res.state);
        assert!(cleared.target_text.is_empty());
        assert!(cleared.revealed_text.is_empty());
        assert!(!cleared.is_done);
        assert_eq!(cleared.segment_generation, 1);
    }

    #[test]
    fn fade_timeline_preserves_in_flight_prefix_and_handles_rewrites() {
        let mut state = CsFadeTimelineState {
            last_text: String::new(),
            active_runs: Vec::new(),
            fade_duration: 0.20,
        };

        state = cs_fade_record_rendered_text(state, "Hello ".to_string(), 1.0, true);
        let r1 = cs_fade_active_alphas(state, 1.0);
        state = r1.state;
        assert_eq!(r1.alphas.len(), 1);
        assert_eq!(r1.alphas[0].run.location, 0);
        assert_eq!(r1.alphas[0].run.length, 6);
        assert!((r1.alphas[0].alpha - 0.0).abs() < 0.001);

        state = cs_fade_record_rendered_text(state, "Hello world".to_string(), 1.10, true);
        let r2 = cs_fade_active_alphas(state, 1.10);
        state = r2.state;
        assert_eq!(r2.alphas.len(), 2);
        assert!((r2.alphas[0].alpha - cs_fade_ease_out_cubic(0.5)).abs() < 0.001);
        assert_eq!(r2.alphas[1].run.location, 6);
        assert_eq!(r2.alphas[1].run.length, 5);
        assert!((r2.alphas[1].alpha - 0.0).abs() < 0.001);

        state = cs_fade_record_rendered_text(state, "Hello bold".to_string(), 1.15, true);
        let r3 = cs_fade_active_alphas(state, 1.15);
        state = r3.state;
        assert_eq!(r3.alphas.len(), 2);
        assert_eq!(r3.alphas[0].run.length, 6);
        assert_eq!(r3.alphas[1].run.location, 6);
        assert_eq!(r3.alphas[1].run.length, 4);

        let r4 = cs_fade_active_alphas(state, 1.50);
        assert!(r4.alphas.is_empty());
        assert!(r4.state.active_runs.is_empty());

        // Mid-stream seed leaves existing text crisp
        let seeded = CsFadeTimelineState {
            last_text: String::new(),
            active_runs: Vec::new(),
            fade_duration: 0.20,
        };
        let seeded =
            cs_fade_record_rendered_text(seeded, "Already streamed".to_string(), 5.0, false);
        assert!(seeded.active_runs.is_empty());
        let seeded =
            cs_fade_record_rendered_text(seeded, "Already streamed more".to_string(), 5.1, true);
        let seeded_alphas = cs_fade_active_alphas(seeded, 5.1);
        assert_eq!(seeded_alphas.alphas.len(), 1);
        assert_eq!(seeded_alphas.alphas[0].run.location, 16);
        assert_eq!(seeded_alphas.alphas[0].run.length, 5);
    }
}
