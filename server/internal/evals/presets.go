package evals

import (
	"context"
	"errors"
	"strings"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
)

// PresetIDCodeModeBenchmark identifies the built-in 5-case benchmark suite
// comparing Code Mode (run_script) against sequential MCP tool calls on
// cross-source Vesper queries.
const PresetIDCodeModeBenchmark = "code-mode-cross-source"

// CodeModeBenchmarkSuiteName is the canonical suite name used for idempotent
// installation within a workspace/user pair.
const CodeModeBenchmarkSuiteName = "Code Mode vs. Sequential MCP (Cross-Source)"

// SuitePreset describes a built-in eval suite that can be installed on demand.
type SuitePreset struct {
	ID          string     `json:"id"`
	Name        string     `json:"name"`
	Description string     `json:"description"`
	Cases       []EvalCase `json:"cases"`
}

// PresetSummary is a compact descriptor returned alongside suite listings so
// callers and personas can discover installable built-in benchmarks.
type PresetSummary struct {
	ID          string `json:"id"`
	Name        string `json:"name"`
	Description string `json:"description"`
	CaseCount   int    `json:"case_count"`
}

const codeModeBenchmarkSystemPrompt = "Answer strictly from Vesper tool results. Return concise structured Markdown using the exact section headings requested and cite Knowledge pages with [[…]] links. Do not fabricate items that are not present in tool output."

// CodeModeBenchmarkPreset returns a fresh copy of the 5-case cross-source
// benchmark suite designed for Code Mode ON vs. OFF A/B comparisons.
func CodeModeBenchmarkPreset() SuitePreset {
	return SuitePreset{
		ID:   PresetIDCodeModeBenchmark,
		Name: CodeModeBenchmarkSuiteName,
		Description: "5-case cross-source Vesper benchmark comparing Code Mode (run_script with batched filtering) " +
			"against sequential MCP tool calls on recall, token usage, and latency.",
		Cases: []EvalCase{
			{
				ID:           "cm_01_knowledge_backlinks_memory",
				Name:         "Knowledge + Backlinks + Memory synthesis",
				SystemPrompt: codeModeBenchmarkSystemPrompt,
				Prompt: "Find Knowledge pages related to Code Mode, inspect their incoming backlinks " +
					"(search_knowledge, read_page, get_backlinks), and cross-check personal memories " +
					"(search_memory, read_memory) for relevant preferences. Return a concise synthesis " +
					"with the exact headings `## Findings`, `## Backlinks`, and `## Preferences`, citing pages with [[…]].",
				ExpectedOutput: "## Findings\n- Code Mode runs read-only scripts in chats per [[Decisions/2026-12-03 — Code Mode v1: scope, policy and rollout]].\n\n" +
					"## Backlinks\n- Referenced by [[Decisions/2026-12-04 — Code Mode Eval Lab A/B needs a real chat-turn executor first]].\n\n" +
					"## Preferences\n- Judge Vesper features across every supported harness and pair features with Persona MCP tooling.",
				Assertions: []Assertion{
					{Kind: AssertContains, Value: "## Findings", Weight: 1},
					{Kind: AssertContains, Value: "## Backlinks", Weight: 1},
					{Kind: AssertContains, Value: "## Preferences", Weight: 1},
					{Kind: AssertContains, Value: "[[", Weight: 1},
					{Kind: AssertMaxTokens, Max: 6000, Weight: 2},
					{Kind: AssertMaxLatencyMS, Max: 15000, Weight: 1},
				},
			},
			{
				ID:           "cm_02_inbox_reminders_chats",
				Name:         "Inbox + Reminders + Recent Chats triage",
				SystemPrompt: codeModeBenchmarkSystemPrompt,
				Prompt: "Triage what is currently waiting on the person by checking the inbox (list_inbox), " +
					"open reminders (list_reminders), and recent chats (search_chats, read_chat). " +
					"Deduplicate overlapping follow-ups and return a prioritized summary with the exact headings " +
					"`## Urgent`, `## Follow-Ups`, and `## Sources`.",
				ExpectedOutput: "## Urgent\n- Review open inbox items and due reminders.\n\n" +
					"## Follow-Ups\n- Consolidate pending chat follow-ups without duplicates.\n\n" +
					"## Sources\n- Checked inbox, reminders, and recent chat threads.",
				Assertions: []Assertion{
					{Kind: AssertContains, Value: "## Urgent", Weight: 1},
					{Kind: AssertContains, Value: "## Follow-Ups", Weight: 1},
					{Kind: AssertContains, Value: "## Sources", Weight: 1},
					{Kind: AssertMinLength, Min: 60, Weight: 1},
					{Kind: AssertMaxTokens, Max: 5500, Weight: 2},
					{Kind: AssertMaxLatencyMS, Max: 14000, Weight: 1},
				},
			},
			{
				ID:           "cm_03_adrs_codegraph_symbols",
				Name:         "Knowledge ADRs + CodeGraph symbol cross-check",
				SystemPrompt: codeModeBenchmarkSystemPrompt,
				Prompt: "Cross-check architectural decisions in Knowledge ADRs (search_knowledge, read_page) " +
					"against the active repository's package dependencies and symbol call sites " +
					"(code_symbols, code_callers, codegraph_package_deps). Summarize alignments and any drift " +
					"under the exact headings `## ADR Constraints`, `## Code Verification`, and `## Drift`, citing ADRs with [[…]].",
				ExpectedOutput: "## ADR Constraints\n- Chat MCP tools must remain read-only in asides per [[Architecture/ADR - Project chat sessions]].\n\n" +
					"## Code Verification\n- Verified symbol declarations, callers, and package dependency graph.\n\n" +
					"## Drift\n- No circular package dependencies detected.",
				Assertions: []Assertion{
					{Kind: AssertContains, Value: "## ADR Constraints", Weight: 1},
					{Kind: AssertContains, Value: "## Code Verification", Weight: 1},
					{Kind: AssertContains, Value: "## Drift", Weight: 1},
					{Kind: AssertContains, Value: "[[", Weight: 1},
					{Kind: AssertMaxTokens, Max: 7500, Weight: 2},
					{Kind: AssertMaxLatencyMS, Max: 18000, Weight: 1},
				},
			},
			{
				ID:           "cm_04_calendar_library_knowledge",
				Name:         "Calendar + Library + Knowledge topic prep",
				SystemPrompt: codeModeBenchmarkSystemPrompt,
				Prompt: "Prepare a focused brief for the next scheduled session by combining upcoming calendar events " +
					"(list_calendar_events), relevant saved links and Library items (list_saved_links, search_library), " +
					"and background Knowledge pages (search_knowledge, read_page). Format with the exact headings " +
					"`## Schedule`, `## Reading Context`, and `## Prep Notes`, citing Knowledge pages with [[…]].",
				ExpectedOutput: "## Schedule\n- Next scheduled session window verified from calendar events.\n\n" +
					"## Reading Context\n- Matched saved links and Library items relevant to the agenda.\n\n" +
					"## Prep Notes\n- Key background points synthesized from [[Decisions/2026-12-03 — Code Mode v1: scope, policy and rollout]].",
				Assertions: []Assertion{
					{Kind: AssertContains, Value: "## Schedule", Weight: 1},
					{Kind: AssertContains, Value: "## Reading Context", Weight: 1},
					{Kind: AssertContains, Value: "## Prep Notes", Weight: 1},
					{Kind: AssertContains, Value: "[[", Weight: 1},
					{Kind: AssertMaxTokens, Max: 6500, Weight: 2},
					{Kind: AssertMaxLatencyMS, Max: 15000, Weight: 1},
				},
			},
			{
				ID:           "cm_05_base_decisions_recordings",
				Name:         "Knowledge Base + Decisions + Transcript audit",
				SystemPrompt: codeModeBenchmarkSystemPrompt,
				Prompt: "Audit open decisions by listing and querying Knowledge Bases (list_bases, query_base), " +
					"checking Decision notes in Knowledge (search_knowledge, read_page), and searching meeting " +
					"recordings and transcripts (list_recordings, search_transcripts) for follow-up commitments. " +
					"Return the exact headings `## Open Decisions`, `## Transcript Evidence`, and `## Next Actions`, citing pages with [[…]].",
				ExpectedOutput: "## Open Decisions\n- Tracked open decisions from Knowledge Bases and [[Decisions/2026-12-04 — Code Mode Eval Lab A/B needs a real chat-turn executor first]].\n\n" +
					"## Transcript Evidence\n- Checked recent recordings and transcripts for matching commitments.\n\n" +
					"## Next Actions\n- Schedule follow-up review for items lacking an owner.",
				Assertions: []Assertion{
					{Kind: AssertContains, Value: "## Open Decisions", Weight: 1},
					{Kind: AssertContains, Value: "## Transcript Evidence", Weight: 1},
					{Kind: AssertContains, Value: "## Next Actions", Weight: 1},
					{Kind: AssertContains, Value: "[[", Weight: 1},
					{Kind: AssertMaxTokens, Max: 7000, Weight: 2},
					{Kind: AssertMaxLatencyMS, Max: 16000, Weight: 1},
				},
			},
		},
	}
}

// BuiltinPresetSummaries returns metadata for all installable built-in eval presets.
func BuiltinPresetSummaries() []PresetSummary {
	cm := CodeModeBenchmarkPreset()
	return []PresetSummary{
		{
			ID:          cm.ID,
			Name:        cm.Name,
			Description: cm.Description,
			CaseCount:   len(cm.Cases),
		},
	}
}

// LookupPreset resolves a built-in eval suite preset by ID.
func LookupPreset(id string) (SuitePreset, bool) {
	switch strings.ToLower(strings.TrimSpace(id)) {
	case PresetIDCodeModeBenchmark:
		return CodeModeBenchmarkPreset(), true
	default:
		return SuitePreset{}, false
	}
}

// InstallPreset installs a built-in eval suite preset into the workspace for
// the user. Installation is idempotent by suite name: if a suite with the
// preset's canonical name already exists for (ws, user), it is returned with
// created=false instead of duplicating it.
func (s *Service) InstallPreset(ctx context.Context, ws, user uuid.UUID, presetID string) (Suite, bool, error) {
	preset, ok := LookupPreset(presetID)
	if !ok {
		return Suite{}, false, apperr.Invalid("preset", "unknown eval suite preset %q", strings.TrimSpace(presetID))
	}

	row := s.Pool.QueryRow(ctx, `
		SELECT id, workspace_id, user_id, name, description, cases_json, created_at, updated_at
		FROM eval_suites
		WHERE workspace_id = $1 AND user_id = $2 AND name = $3
		ORDER BY created_at ASC, id ASC
		LIMIT 1`, ws, user, preset.Name)
	existing, err := scanSuite(row)
	if err == nil {
		return existing, false, nil
	}
	if !errors.Is(err, pgx.ErrNoRows) {
		return Suite{}, false, err
	}

	created, err := s.CreateSuite(ctx, ws, user, CreateSuiteInput{
		Name:        preset.Name,
		Description: preset.Description,
		Cases:       preset.Cases,
	})
	if err != nil {
		return Suite{}, false, err
	}
	return created, true, nil
}
