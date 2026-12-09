//! Built-in eval suite presets ported from `server/internal/evals/presets.go`.

use serde::{Deserialize, Serialize};
use uuid::Uuid;
use vesper_core::error::AppError;

use super::scorer::{
    ASSERT_CONTAINS, ASSERT_MAX_LATENCY_MS, ASSERT_MAX_TOKENS, ASSERT_MIN_LENGTH, Assertion,
    EvalCase,
};
use super::service::{CreateSuiteInput, Service, Suite, row_to_suite};

pub const PRESET_ID_CODE_MODE_BENCHMARK: &str = "code-mode-cross-source";
pub const CODE_MODE_BENCHMARK_SUITE_NAME: &str = "Code Mode vs. Sequential MCP (Cross-Source)";

const CODE_MODE_BENCHMARK_SYSTEM_PROMPT: &str = "Answer strictly from Vesper tool results. Return concise structured Markdown using the exact section headings requested and cite Knowledge pages with [[…]] links. Do not fabricate items that are not present in tool output.";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SuitePreset {
    pub id: String,
    pub name: String,
    pub description: String,
    pub cases: Vec<EvalCase>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresetSummary {
    pub id: String,
    pub name: String,
    pub description: String,
    pub case_count: usize,
}

fn contains(val: &str, weight: f64) -> Assertion {
    Assertion {
        kind: ASSERT_CONTAINS.into(),
        value: val.into(),
        weight,
        ..Default::default()
    }
}

/// Returns a fresh copy of the 5-case cross-source benchmark suite.
pub fn code_mode_benchmark_preset() -> SuitePreset {
    SuitePreset {
        id: PRESET_ID_CODE_MODE_BENCHMARK.into(),
        name: CODE_MODE_BENCHMARK_SUITE_NAME.into(),
        description: "5-case cross-source Vesper benchmark comparing Code Mode (run_script with batched filtering) against sequential MCP tool calls on recall, token usage, and latency.".into(),
        cases: vec![
            EvalCase {
                id: "cm_01_knowledge_backlinks_memory".into(),
                name: "Knowledge + Backlinks + Memory synthesis".into(),
                system_prompt: CODE_MODE_BENCHMARK_SYSTEM_PROMPT.into(),
                prompt: "Find Knowledge pages related to Code Mode, inspect their incoming backlinks (search_knowledge, read_page, get_backlinks), and cross-check personal memories (search_memory, read_memory) for relevant preferences. Return a concise synthesis with the exact headings `## Findings`, `## Backlinks`, and `## Preferences`, citing pages with [[…]].".into(),
                expected_output: "## Findings\n- Code Mode runs read-only scripts in chats per [[Decisions/2026-12-03 — Code Mode v1: scope, policy and rollout]].\n\n## Backlinks\n- Referenced by [[Decisions/2026-12-04 — Code Mode Eval Lab A/B needs a real chat-turn executor first]].\n\n## Preferences\n- Judge Vesper features across every supported harness and pair features with Persona MCP tooling.".into(),
                assertions: vec![
                    contains("## Findings", 1.0),
                    contains("## Backlinks", 1.0),
                    contains("## Preferences", 1.0),
                    contains("[[", 1.0),
                    Assertion { kind: ASSERT_MAX_TOKENS.into(), max: 6000.0, weight: 2.0, ..Default::default() },
                    Assertion { kind: ASSERT_MAX_LATENCY_MS.into(), max: 15000.0, weight: 1.0, ..Default::default() },
                ],
                ..Default::default()
            },
            EvalCase {
                id: "cm_02_inbox_reminders_chats".into(),
                name: "Inbox + Reminders + Recent Chats triage".into(),
                system_prompt: CODE_MODE_BENCHMARK_SYSTEM_PROMPT.into(),
                prompt: "Triage what is currently waiting on the person by checking the inbox (list_inbox), open reminders (list_reminders), and recent chats (search_chats, read_chat). Deduplicate overlapping follow-ups and return a prioritized summary with the exact headings `## Urgent`, `## Follow-Ups`, and `## Sources`.".into(),
                expected_output: "## Urgent\n- Review open inbox items and due reminders.\n\n## Follow-Ups\n- Consolidate pending chat follow-ups without duplicates.\n\n## Sources\n- Checked inbox, reminders, and recent chat threads.".into(),
                assertions: vec![
                    contains("## Urgent", 1.0),
                    contains("## Follow-Ups", 1.0),
                    contains("## Sources", 1.0),
                    Assertion { kind: ASSERT_MIN_LENGTH.into(), min: 60.0, weight: 1.0, ..Default::default() },
                    Assertion { kind: ASSERT_MAX_TOKENS.into(), max: 5500.0, weight: 2.0, ..Default::default() },
                    Assertion { kind: ASSERT_MAX_LATENCY_MS.into(), max: 14000.0, weight: 1.0, ..Default::default() },
                ],
                ..Default::default()
            },
            EvalCase {
                id: "cm_03_adrs_codegraph_symbols".into(),
                name: "Knowledge ADRs + CodeGraph symbol cross-check".into(),
                system_prompt: CODE_MODE_BENCHMARK_SYSTEM_PROMPT.into(),
                prompt: "Cross-check architectural decisions in Knowledge ADRs (search_knowledge, read_page) against the active repository's package dependencies and symbol call sites (code_symbols, code_callers, codegraph_package_deps). Summarize alignments and any drift under the exact headings `## ADR Constraints`, `## Code Verification`, and `## Drift`, citing ADRs with [[…]].".into(),
                expected_output: "## ADR Constraints\n- Chat MCP tools must remain read-only in asides per [[Architecture/ADR - Project chat sessions]].\n\n## Code Verification\n- Verified symbol declarations, callers, and package dependency graph.\n\n## Drift\n- No circular package dependencies detected.".into(),
                assertions: vec![
                    contains("## ADR Constraints", 1.0),
                    contains("## Code Verification", 1.0),
                    contains("## Drift", 1.0),
                    contains("[[", 1.0),
                    Assertion { kind: ASSERT_MAX_TOKENS.into(), max: 7500.0, weight: 2.0, ..Default::default() },
                    Assertion { kind: ASSERT_MAX_LATENCY_MS.into(), max: 18000.0, weight: 1.0, ..Default::default() },
                ],
                ..Default::default()
            },
            EvalCase {
                id: "cm_04_calendar_library_knowledge".into(),
                name: "Calendar + Library + Knowledge topic prep".into(),
                system_prompt: CODE_MODE_BENCHMARK_SYSTEM_PROMPT.into(),
                prompt: "Prepare a focused brief for the next scheduled session by combining upcoming calendar events (list_calendar_events), relevant saved links and Library items (list_saved_links, search_library), and background Knowledge pages (search_knowledge, read_page). Format with the exact headings `## Schedule`, `## Reading Context`, and `## Prep Notes`, citing Knowledge pages with [[…]].".into(),
                expected_output: "## Schedule\n- Next scheduled session window verified from calendar events.\n\n## Reading Context\n- Matched saved links and Library items relevant to the agenda.\n\n## Prep Notes\n- Key background points synthesized from [[Decisions/2026-12-03 — Code Mode v1: scope, policy and rollout]].".into(),
                assertions: vec![
                    contains("## Schedule", 1.0),
                    contains("## Reading Context", 1.0),
                    contains("## Prep Notes", 1.0),
                    contains("[[", 1.0),
                    Assertion { kind: ASSERT_MAX_TOKENS.into(), max: 6500.0, weight: 2.0, ..Default::default() },
                    Assertion { kind: ASSERT_MAX_LATENCY_MS.into(), max: 15000.0, weight: 1.0, ..Default::default() },
                ],
                ..Default::default()
            },
            EvalCase {
                id: "cm_05_base_decisions_recordings".into(),
                name: "Knowledge Base + Decisions + Transcript audit".into(),
                system_prompt: CODE_MODE_BENCHMARK_SYSTEM_PROMPT.into(),
                prompt: "Audit open decisions by listing and querying Knowledge Bases (list_bases, query_base), checking Decision notes in Knowledge (search_knowledge, read_page), and searching meeting recordings and transcripts (list_recordings, search_transcripts) for follow-up commitments. Return the exact headings `## Open Decisions`, `## Transcript Evidence`, and `## Next Actions`, citing pages with [[…]].".into(),
                expected_output: "## Open Decisions\n- Tracked open decisions from Knowledge Bases and [[Decisions/2026-12-04 — Code Mode Eval Lab A/B needs a real chat-turn executor first]].\n\n## Transcript Evidence\n- Checked recent recordings and transcripts for matching commitments.\n\n## Next Actions\n- Schedule follow-up review for items lacking an owner.".into(),
                assertions: vec![
                    contains("## Open Decisions", 1.0),
                    contains("## Transcript Evidence", 1.0),
                    contains("## Next Actions", 1.0),
                    contains("[[", 1.0),
                    Assertion { kind: ASSERT_MAX_TOKENS.into(), max: 7000.0, weight: 2.0, ..Default::default() },
                    Assertion { kind: ASSERT_MAX_LATENCY_MS.into(), max: 16000.0, weight: 1.0, ..Default::default() },
                ],
                ..Default::default()
            },
        ],
    }
}

pub fn builtin_preset_summaries() -> Vec<PresetSummary> {
    let cm = code_mode_benchmark_preset();
    vec![PresetSummary {
        id: cm.id,
        name: cm.name,
        description: cm.description,
        case_count: cm.cases.len(),
    }]
}

pub fn lookup_preset(id: &str) -> Option<SuitePreset> {
    match id.trim().to_ascii_lowercase().as_str() {
        PRESET_ID_CODE_MODE_BENCHMARK => Some(code_mode_benchmark_preset()),
        _ => None,
    }
}

impl Service {
    /// Installs a built-in eval suite preset into the workspace for the user.
    /// Idempotent by suite name: returns `(suite, false)` if it already exists.
    pub async fn install_preset(
        &self,
        ws: Uuid,
        user: Uuid,
        preset_id: &str,
    ) -> Result<(Suite, bool), AppError> {
        let Some(preset) = lookup_preset(preset_id) else {
            return Err(AppError::invalid(
                "preset",
                format!("unknown eval suite preset {:?}", preset_id.trim()),
            ));
        };

        let existing = sqlx::query(
            r#"
            SELECT id, workspace_id, user_id, name, description, cases_json, created_at, updated_at
            FROM eval_suites
            WHERE workspace_id = $1 AND user_id = $2 AND name = $3
            ORDER BY created_at ASC, id ASC
            LIMIT 1
            "#,
        )
        .bind(ws)
        .bind(user)
        .bind(&preset.name)
        .fetch_optional(&self.pool)
        .await
        .map_err(AppError::internal)?;

        if let Some(row) = existing {
            let su = row_to_suite(&row).map_err(AppError::internal)?;
            return Ok((su, false));
        }

        let created = self
            .create_suite(
                ws,
                user,
                CreateSuiteInput {
                    name: preset.name,
                    description: preset.description,
                    cases: preset.cases,
                },
            )
            .await?;
        Ok((created, true))
    }
}
