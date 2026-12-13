//! Chat turn activity folding, shell command classification, and Code Mode script folding
//! (`Step 3`).
//!
//! All UniFFI-exported types use the `Ta*` prefix and all exported functions use the `ta_*`
//! prefix to avoid any naming collisions across `vesper-client`.

pub mod events;
pub mod fold;
pub mod script;
pub mod shell;
pub mod timing;
pub mod work_log;

#[cfg(test)]
mod tests;

use serde_json::{Map, Value};

pub use events::{TaParsedNarration, TaRunEvent, TaStatusInfo, TaToolCall};
pub use fold::{
    TaActivePhase, TaChatMessageInput, TaDecisionNarration, TaEndedTurn, TaEndedTurnEntry,
    TaFinishedTurn, TaFoldedFailureSteps, TaFoldedSteps, TaIntentTag, TaMemoryDiff,
    TaMemoryDiffAction, TaPlanProgress, TaPrGateCheck, TaPrGateCheckStatus, TaPrGateLiveState,
    TaPrGateSubcommand, TaRecalledContext, TaRecalledContextItem, TaRunnerNotice,
    TaRunnerNoticeKind, TaRunnerNoticeTone, TaStepState, TaSubagentLane, TaSubagentState,
    TaThinkingBlock, TaTurnActivity, TaTurnOutcome, TaTurnStep, TaTurnWindow, TaTurnWindowEntry,
};
pub use script::{
    TaScriptCall, TaScriptCallPairing, TaScriptErrorLine, TaScriptFoldResult, TaScriptRun,
    TaScriptStatus,
};
pub use timing::{TaGateLiveness, TaTurnTimingPhase};
pub use work_log::{
    TaWorkLogChapter, TaWorkLogChapters, TaWorkLogCounts, TaWorkLogEntry, TaWorkLogNote,
};

// MARK: - Shell Command Classification FFI

#[uniffi::export]
pub fn ta_shell_command_status(command: String) -> TaStatusInfo {
    shell::status_of(&command)
}

#[uniffi::export]
pub fn ta_shell_command_unwrapped(command: String) -> String {
    shell::unwrapped(&command)
}

// MARK: - Code Mode Script Activity FFI

#[uniffi::export]
pub fn ta_fold_script_runs(events: Vec<TaRunEvent>) -> TaScriptFoldResult {
    let mut fold = script::ScriptFold::default();
    for e in &events {
        let at = timing::parse_epoch(Some(&e.at));
        let payload_val: Value = serde_json::from_str(&e.payload_json).unwrap_or(Value::Null);
        let empty = Map::new();
        let payload = payload_val.as_object().unwrap_or(&empty);
        match e.event_type.as_str() {
            "tool_call" => {
                if let Some(tool) = payload.get("tool").and_then(Value::as_str) {
                    fold.note_tool_call(e.seq, tool);
                }
            }
            "script" => {
                fold.ingest(payload, at);
            }
            _ => {}
        }
    }
    TaScriptFoldResult {
        scripts: fold.scripts(),
        pairings: fold.pairings(),
    }
}

#[uniffi::export]
pub fn ta_script_split_error_line(error: String) -> TaScriptErrorLine {
    script::split_error_line(&error)
}

#[uniffi::export]
pub fn ta_script_summary(
    status: TaScriptStatus,
    total_calls: i64,
    running_calls: i64,
    done_calls: i64,
    duration_ms: Option<i64>,
    result_bytes: Option<i64>,
    error: Option<String>,
) -> String {
    script::script_summary(
        status,
        total_calls,
        running_calls,
        done_calls,
        duration_ms,
        result_bytes,
        error.as_deref(),
    )
}

#[uniffi::export]
pub fn ta_script_format_ms(ms: i64) -> String {
    script::format_ms(ms)
}

#[uniffi::export]
pub fn ta_script_format_clock(ms: i64) -> String {
    script::format_clock(ms)
}

#[uniffi::export]
pub fn ta_script_format_bytes(bytes: i64) -> String {
    script::format_bytes(bytes)
}

#[uniffi::export]
pub fn ta_script_elapsed_ms(
    duration_ms: Option<i64>,
    started_at: Option<f64>,
    now_epoch: f64,
) -> Option<i64> {
    script::elapsed_ms(duration_ms, started_at, now_epoch)
}

#[uniffi::export]
pub fn ta_script_clock_label(
    duration_ms: Option<i64>,
    started_at: Option<f64>,
    timeout_ms: Option<i64>,
    now_epoch: f64,
) -> Option<String> {
    script::clock_label(duration_ms, started_at, timeout_ms, now_epoch)
}

// MARK: - Chat Turn Activity FFI

#[uniffi::export]
pub fn ta_bare_tool(tool: String) -> String {
    events::bare_tool(&tool)
}

#[uniffi::export]
pub fn ta_status_of_tool(raw_tool: String, input_json: String) -> TaStatusInfo {
    let input: Value = serde_json::from_str(&input_json).unwrap_or(Value::Null);
    events::status_of_tool(&raw_tool, &input)
}

#[uniffi::export]
pub fn ta_target_of_tool(raw_tool: String, input_json: String) -> Option<String> {
    let input: Value = serde_json::from_str(&input_json).unwrap_or(Value::Null);
    events::target_of_tool(&raw_tool, &input)
}

#[uniffi::export]
pub fn ta_parse_narration(raw_text: String) -> Option<TaParsedNarration> {
    events::parse_narration(&raw_text)
}

#[uniffi::export]
pub fn ta_thinking_heading(text: String) -> Option<String> {
    events::thinking_heading(&text)
}

#[uniffi::export]
pub fn ta_extract_memory_diffs(calls: Vec<TaToolCall>) -> Vec<TaMemoryDiff> {
    events::extract_memory_diffs(&calls)
}

#[uniffi::export]
pub fn ta_fold_turn_activity(
    events: Vec<TaRunEvent>,
    since: Option<String>,
    until: Option<String>,
    now_epoch: f64,
) -> TaTurnActivity {
    fold::fold_turn_activity(&events, since.as_deref(), until.as_deref(), now_epoch)
}

#[uniffi::export]
pub fn ta_fold_finished_turn(
    events: Vec<TaRunEvent>,
    outcome: TaTurnOutcome,
    since: Option<String>,
    until: Option<String>,
    end: Option<f64>,
) -> TaFinishedTurn {
    fold::fold_finished_turn(&events, outcome, since.as_deref(), until.as_deref(), end)
}

#[uniffi::export]
pub fn ta_turn_windows(messages: Vec<TaChatMessageInput>) -> Vec<TaTurnWindowEntry> {
    fold::turn_windows(&messages)
}

#[uniffi::export]
pub fn ta_running_since(messages: Vec<TaChatMessageInput>) -> Option<String> {
    fold::running_since(&messages)
}

#[uniffi::export]
pub fn ta_ended_turns(messages: Vec<TaChatMessageInput>, running: bool) -> Vec<TaEndedTurnEntry> {
    fold::ended_turns(&messages, running)
}

#[uniffi::export]
pub fn ta_historical_run_ids(
    messages: Vec<TaChatMessageInput>,
    window_message_ids: Vec<String>,
    ended_message_ids: Vec<String>,
) -> Vec<String> {
    fold::historical_run_ids(&messages, &window_message_ids, &ended_message_ids)
}

#[uniffi::export]
pub fn ta_plan_progress(steps: Vec<TaTurnStep>, planned: bool) -> Option<TaPlanProgress> {
    fold::plan_progress(&steps, planned)
}

#[uniffi::export]
pub fn ta_fold_steps(steps: Vec<TaTurnStep>) -> TaFoldedSteps {
    fold::fold_steps(&steps)
}

#[uniffi::export]
pub fn ta_fold_steps_from_failure(steps: Vec<TaTurnStep>) -> TaFoldedFailureSteps {
    fold::fold_steps_from_failure(&steps)
}

#[uniffi::export]
pub fn ta_finished_summary(
    outcome: TaTurnOutcome,
    step_count: i64,
    duration_ms: Option<i64>,
    thinking_duration_ms: Option<i64>,
) -> String {
    timing::finished_summary(outcome, step_count, duration_ms, thinking_duration_ms)
}

// MARK: - Work Log FFI

#[uniffi::export]
pub fn ta_work_log_entries(
    thoughts: Vec<TaThinkingBlock>,
    notes: Vec<TaWorkLogNote>,
    steps: Vec<TaTurnStep>,
) -> Vec<TaWorkLogEntry> {
    work_log::entries(&thoughts, &notes, &steps)
}

/// How far ahead of its own timestamp a work note sorts (seconds).
#[uniffi::export]
pub fn ta_work_log_note_lead() -> f64 {
    work_log::NOTE_LEAD_SECONDS
}

/// The log's rows grouped under the work notes that lead them.
#[uniffi::export]
pub fn ta_work_log_chapters(entries: Vec<TaWorkLogEntry>) -> TaWorkLogChapters {
    work_log::chapters(&entries)
}

#[uniffi::export]
pub fn ta_work_log_counts(entries: Vec<TaWorkLogEntry>) -> TaWorkLogCounts {
    work_log::counts(&entries)
}

#[uniffi::export]
pub fn ta_work_log_summary(counts: TaWorkLogCounts) -> String {
    work_log::summary(&counts)
}

#[uniffi::export]
pub fn ta_format_span(ms: i64) -> String {
    timing::format_span(ms)
}

#[uniffi::export]
pub fn ta_reply_cost(cost: Option<f64>) -> Option<String> {
    timing::reply_cost(cost)
}

#[uniffi::export]
pub fn ta_long_turn_usage_refresh_delay_ms(
    since_epoch_ms: Option<i64>,
    now_epoch_ms: i64,
    interval_ms: i64,
) -> i64 {
    timing::long_turn_usage_refresh_delay_ms(since_epoch_ms, now_epoch_ms, interval_ms)
}

#[uniffi::export]
pub fn ta_evaluate_gate_liveness(
    last_activity_epoch: Option<f64>,
    now_epoch: f64,
    amber_seconds: i64,
    red_seconds: i64,
) -> Option<TaGateLiveness> {
    timing::evaluate_liveness(last_activity_epoch, now_epoch, amber_seconds, red_seconds)
}

#[uniffi::export]
pub fn ta_gate_liveness_badge_label(liveness: TaGateLiveness) -> String {
    timing::liveness_badge_label(liveness)
}

#[uniffi::export]
pub fn ta_compact_subcommand_name(raw: String) -> String {
    fold::compact_subcommand_name(&raw)
}

#[uniffi::export]
pub fn ta_compact_subcommand_breakdown(subcommands: Vec<TaPrGateSubcommand>) -> Option<String> {
    fold::compact_subcommand_breakdown(&subcommands)
}
