package agentdef

// Caps is what Vesper can enforce or observe on a harness (§6.2).
type Caps struct {
	ToolGating              bool `json:"tool_gating"`                         // allow/deny individual tools
	PermissionPrompt        bool `json:"permission_prompt"`                   // route permission prompts to Vesper
	NativeCost              bool `json:"native_cost"`                         // harness reports cost itself
	Resume                  bool `json:"resume"`                              // resume a session by id
	ChatInlineImageGen      bool `json:"chat_inline_image_gen,omitempty"`     // generates images in-turn into .lazyagents/outbox/
	WorkflowImageGen        bool `json:"workflow_image_gen,omitempty"`        // can run workflow image steps
	CollectsGeneratedImages bool `json:"collects_generated_images,omitempty"` // runner harvests saved image paths instead of agent copying to outbox
	ReportsContextTokens    bool `json:"reports_context_tokens,omitempty"`    // reports latest request prompt size in tokens
	CumulativeSessionUsage  bool `json:"cumulative_session_usage,omitempty"`  // resumed turns include earlier turns' session totals
	// MCPToolTimeoutSec is how long the harness waits for one MCP tool call
	// before giving up. Blocking tools such as run_subagents only behave the
	// same everywhere when every harness is configured with the same value.
	MCPToolTimeoutSec int `json:"mcp_tool_timeout_sec,omitempty"`
	// SkillsDir is where the harness discovers skills by itself; empty means
	// it needs an index of them in AGENTS.md.
	SkillsDir string `json:"skills_dir,omitempty"`
	// Steer: a message sent during a running turn joins that turn. Without it
	// the runner interrupts the turn and answers the message in the next one.
	Steer bool `json:"steer,omitempty"`
	// SearchResultURLs: the harness's web search reports result URLs, so
	// fetch_url can open them. Otherwise it may only open URLs the person gave
	// or returned by Vesper's web_search MCP tool.
	SearchResultURLs bool `json:"search_result_urls,omitempty"`
	// Vision: the harness accepts inline image attachments in chat turns.
	Vision bool `json:"vision,omitempty"`
	// Subagents: the harness can delegate in-turn subagents cleanly.
	Subagents bool `json:"subagents,omitempty"`
	// FullTier: full multi-tool harness tier (false for lightweight offline harnesses).
	FullTier bool `json:"full_tier,omitempty"`
}

// cliMCPToolTimeoutSec bounds a Vesper MCP tool call on the CLI harnesses.
const cliMCPToolTimeoutSec = 2400

// Claude Code, Codex and Antigravity run over stateful bidirectional stdio
// protocols with Vesper enforcing tool policy and approvals in-process.
// harness.TestCapabilitiesMatchAdapters checks each CLI row against its
// adapter, so a row can't drift from what the harness actually does.
var Capabilities = map[string]Caps{
	HarnessClaudeCode: {
		ToolGating:             true,
		PermissionPrompt:       true,
		NativeCost:             true,
		Resume:                 true,
		ReportsContextTokens:   true,
		CumulativeSessionUsage: true,
		MCPToolTimeoutSec:      cliMCPToolTimeoutSec,
		SkillsDir:              ".claude/skills",
		Steer:                  true,
		SearchResultURLs:       true,
		Vision:                 true,
		Subagents:              true,
		FullTier:               true,
	},
	HarnessCodex: {
		ToolGating:             true,
		PermissionPrompt:       true,
		NativeCost:             false,
		Resume:                 true,
		ChatInlineImageGen:     true,
		WorkflowImageGen:       true,
		ReportsContextTokens:   true,
		CumulativeSessionUsage: true,
		MCPToolTimeoutSec:      cliMCPToolTimeoutSec,
		SkillsDir:              ".agents/skills",
		Steer:                  true,
		Vision:                 true,
		Subagents:              true,
		FullTier:               true,
	},
	HarnessAntigravity: {
		ToolGating:              true,
		PermissionPrompt:        true,
		NativeCost:              false,
		Resume:                  true,
		WorkflowImageGen:        true,
		CollectsGeneratedImages: true,
		ReportsContextTokens:    true,
		MCPToolTimeoutSec:       cliMCPToolTimeoutSec,
		SkillsDir:               ".agents/skills",
		Steer:                   true,
		Vision:                  true,
		Subagents:               true,
		FullTier:                true,
	},
	HarnessLocal: {
		ToolGating:           true,
		PermissionPrompt:     true,
		NativeCost:           true,
		Resume:               true,
		ReportsContextTokens: true,
		MCPToolTimeoutSec:    cliMCPToolTimeoutSec,
	},
}

// CapsOf returns the capability flags for a harness name.
func CapsOf(harness string) Caps { return Capabilities[harness] }

// WorkflowImageDelivery reports how a harness hands generated workflow images
// back to the runner: "collected" when the runner harvests saved paths from
// the harness's own output directory, or "outbox" when the turn copies files
// into .vesper-run/outbox/.
func (c Caps) WorkflowImageDelivery() string {
	if c.CollectsGeneratedImages {
		return "collected"
	}
	return "outbox"
}

// Enforcement is how strongly a scope holds (§6.3), strongest first:
//   - credential: the agent only gets the secret when the scope is allowed;
//   - brokered:   Vesper performs the action (run_gated) after approval;
//   - harness:    best-effort tool rules in the harness;
//   - none:       nothing stops it beyond instructions (e.g. Codex tool rules).
type Enforcement string

const (
	ByCredential Enforcement = "credential"
	ByBroker     Enforcement = "brokered"
	ByHarness    Enforcement = "harness"
	ByNothing    Enforcement = "none"
)

// ScopeInfo describes a well-known scope. Unknown scopes are allowed in
// definitions; they're enforced by the harness only.
type ScopeInfo struct {
	Description string `json:"description"`
	// Secret is the credential this scope gates, if any (workspace secrets
	// grant scopes; Phase 4b). Empty = no credential exists for it.
	Secret string `json:"secret,omitempty"`
	// Brokered scopes can run server-side through run_gated after approval.
	Brokered bool `json:"brokered"`
	// APIOnly scopes cover actions that only exist in the Vesper API
	// (wiki edits), so the server enforces every mode itself.
	APIOnly bool `json:"api_only,omitempty"`
}

var Catalog = map[string]ScopeInfo{
	"repo:read":       {Description: "Clone and read the project repo", Secret: "git:pat"},
	"repo:write":      {Description: "Push branches, open PRs", Secret: "git:pat"},
	"tests:run":       {Description: "Run the test suite"},
	"web:read":        {Description: "Fetch web pages and search the web"},
	"db:migrate":      {Description: "Apply migrations to staging", Secret: "db:staging", Brokered: true},
	"db:read-staging": {Description: "Query the staging snapshot", Secret: "db:staging-readonly"},
	"deploy:staging":  {Description: "Trigger a staging deploy", Secret: "deploy:staging", Brokered: true},
	"wiki:write":      {Description: "Edit wiki pages outside the agent's own memory", APIOnly: true},
	"tracker:epics":   {Description: "Check off epic acceptance criteria (check_epic_criterion)", APIOnly: true},
}

// EnforcementFor says how a resolved scope is held on a harness, with a
// sentence for the UI's "How" column.
func EnforcementFor(scope string, mode Mode, harness string) (Enforcement, string) {
	info := Catalog[scope]
	caps := Capabilities[harness]
	switch {
	case scope == "tracker:epics" && mode == Allowed:
		return ByBroker, "check_epic_criterion is served by Vesper"
	case scope == "tracker:epics":
		return ByBroker, "check_epic_criterion is refused unless allowed (requires_approval counts as denied in v1)"
	case info.APIOnly && mode == Allowed:
		return ByBroker, "Edits go through Vesper and publish directly"
	case info.APIOnly && mode == RequiresApproval:
		return ByBroker, "Edits are saved as suggestions a person accepts"
	case info.APIOnly:
		return ByBroker, "Only the agent's own memory pages can be written"
	case mode == RequiresApproval && info.Brokered:
		return ByBroker, "Runs server-side after a person approves"
	case mode == RequiresApproval:
		if caps.PermissionPrompt {
			return ByHarness, "Each use prompts for approval through Vesper"
		}
		return ByNothing, "This harness can't pause for approval; the agent is told to ask first"
	case info.Secret != "" && mode == Denied:
		return ByCredential, "The " + info.Secret + " secret is never injected"
	case info.Secret != "":
		return ByCredential, "The " + info.Secret + " secret is injected into the container"
	case caps.ToolGating && mode == Denied:
		return ByHarness, "Matching tools are disallowed"
	case caps.ToolGating:
		return ByHarness, "Matching tools are allowed"
	default:
		return ByNothing, "Sandbox mode only; the agent is instructed"
	}
}
