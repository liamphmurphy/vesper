package harness

import (
	"encoding/json"
	"path"
	"strconv"
	"strings"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/localmodel"
)

// HarnessLocal is the resolved harness name for the local/offline model runner.
const HarnessLocal = "local"

// LocalHarness adapts the `vesper local-harness` subcommand (backed by
// localmodel.RunAgentLoop) to Vesper's Harness interface.
type LocalHarness struct {
	// Binary overrides the executable name; defaults to "vesper".
	Binary string
	// BaseURL is an optional default provider base URL when not set in HarnessOptions.
	BaseURL string
	// APIKey is an optional provider API key injected via VESPER_LOCAL_API_KEY.
	APIKey string
}

var _ Harness = (*LocalHarness)(nil)

// NewLocalHarness returns a LocalHarness configured to invoke `vesper local-harness`.
func NewLocalHarness() *LocalHarness {
	return &LocalHarness{Binary: "vesper"}
}

func (h *LocalHarness) Name() string { return HarnessLocal }

func localPromptFile(tag string) string {
	if tag == "" {
		return path.Join(".vesper-run", "local-prompt.txt")
	}
	return path.Join(".vesper-run", tag+"-local-prompt.txt")
}

// Invocation builds the argv, environment, and prompt file for one local-harness turn.
func (h *LocalHarness) Invocation(ws Workspace, t Turn) (Invocation, error) {
	bin := strings.TrimSpace(h.Binary)
	if bin == "" {
		bin = "vesper"
	}

	spec := t.Spec
	model := strings.TrimSpace(spec.Model)
	baseURL := strings.TrimSpace(spec.HarnessOptions["local_base_url"])
	if baseURL == "" {
		baseURL = strings.TrimSpace(h.BaseURL)
	}

	noTools := spec.HarnessOptions[agentdef.OptionNoTools] == "true"
	noMCP := noTools || spec.HarnessOptions[agentdef.OptionNoMCP] == "true"
	readonly := spec.HarnessOptions["readonly"] == "true"

	promptRel := localPromptFile(t.ConfigTag)
	files := map[string][]byte{
		promptRel: []byte(t.Prompt),
	}

	env := map[string]string{
		"VESPER_LOCAL_MODEL": model,
	}
	if baseURL != "" {
		env["VESPER_LOCAL_BASE_URL"] = baseURL
	}
	if h.APIKey != "" {
		env["VESPER_LOCAL_API_KEY"] = h.APIKey
	}
	if !noMCP && ws.MCPURL != "" {
		env["VESPER_LOCAL_MCP_URL"] = ws.MCPURL
		if ws.Token != "" {
			env["VESPER_LOCAL_MCP_TOKEN"] = ws.Token
		}
		if timeoutSec := agentdef.CapsOf(agentdef.HarnessLocal).MCPToolTimeoutSec; timeoutSec > 0 {
			env["VESPER_LOCAL_MCP_TIMEOUT_SEC"] = strconv.Itoa(timeoutSec)
		}
	}
	if !noMCP && ws.TokenEnv != "" && ws.Token != "" {
		env[ws.TokenEnv] = ws.Token
	}
	if t.SessionID != "" {
		env["VESPER_LOCAL_SESSION_ID"] = t.SessionID
	}
	if strings.TrimSpace(t.SystemAppend) != "" {
		env["VESPER_LOCAL_SYSTEM_APPEND"] = t.SystemAppend
	}
	if noTools {
		env["VESPER_LOCAL_NO_TOOLS"] = "1"
	}
	if readonly {
		env["VESPER_LOCAL_READONLY"] = "1"
	}

	argv := []string{bin, "local-harness", "--prompt-file", promptRel}
	if model != "" {
		argv = append(argv, "--model", model)
	}
	if ws.Dir != "" {
		argv = append(argv, "--workspace", ws.Dir)
	}
	if t.SessionID != "" {
		argv = append(argv, "--session", t.SessionID)
	}

	return Invocation{
		Argv:  argv,
		Env:   env,
		Files: files,
	}, nil
}

// NewParser returns a JSON-lines Parser for localmodel.StreamEvent output.
func (h *LocalHarness) NewParser(model string) Parser {
	return &localParser{
		model: model,
		tools: map[string]string{},
	}
}

type localParser struct {
	model string
	tools map[string]string
	buf   strings.Builder
	res   Result
}

func (p *localParser) Line(b []byte) []Event {
	var ev localmodel.StreamEvent
	if err := json.Unmarshal(b, &ev); err != nil || ev.Type == "" {
		return nil
	}
	if ev.SessionID != "" {
		p.res.SessionID = ev.SessionID
	}

	switch ev.Type {
	case "init", "lifecycle":
		model := ev.Model
		if model == "" {
			model = p.model
		}
		return []Event{{
			Type: "lifecycle",
			Payload: map[string]any{
				"state":      "harness_started",
				"harness":    HarnessLocal,
				"model":      model,
				"session_id": p.res.SessionID,
			},
		}}

	case "text_delta":
		if ev.Text == "" {
			return nil
		}
		p.buf.WriteString(ev.Text)
		p.res.Final = p.buf.String()
		return []Event{{
			Type: "message",
			Payload: map[string]any{
				"role":      "assistant",
				"text":      ev.Text,
				"delta":     ev.Text,
				"streaming": true,
			},
		}}

	case "tool_call":
		p.buf.Reset()
		p.tools[ev.ToolCallID] = ev.ToolName
		p.res.Usage.ToolCalls++
		var input any
		if ev.ToolArgs != "" {
			if err := json.Unmarshal([]byte(ev.ToolArgs), &input); err != nil {
				input = ev.ToolArgs
			}
		}
		return []Event{{
			Type: "tool_call",
			Payload: map[string]any{
				"id":    ev.ToolCallID,
				"tool":  ev.ToolName,
				"input": input,
			},
		}}

	case "tool_result":
		toolName := ev.ToolName
		if toolName == "" {
			toolName = p.tools[ev.ToolCallID]
		}
		p.res.Usage.AddToolOutput(toolName, int64(len(ev.ToolOutput)))
		return []Event{{
			Type: "tool_result",
			Payload: map[string]any{
				"id":       ev.ToolCallID,
				"tool":     toolName,
				"is_error": ev.IsError,
				"output":   clip(ev.ToolOutput, 4000),
			},
		}}

	case "usage":
		if ev.Usage == nil {
			return nil
		}
		p.res.Usage.InputTokens += ev.Usage.PromptTokens
		p.res.Usage.OutputTokens += ev.Usage.CompletionTokens
		p.res.Usage.CostUSD = 0
		p.res.Usage.CostSource = "computed"
		return []Event{{
			Type: "usage",
			Payload: map[string]any{
				"input_tokens":  p.res.Usage.InputTokens,
				"output_tokens": p.res.Usage.OutputTokens,
				"cost_usd":      0.0,
				"cost_source":   "computed",
				"cost_known":    true,
			},
		}}

	case "done":
		finalText := ev.Text
		if finalText == "" {
			finalText = p.buf.String()
		}
		if finalText != "" {
			p.res.Final = finalText
		}
		if ev.Usage != nil {
			// "done" carries cumulative loop totals when present.
			if ev.Usage.PromptTokens >= p.res.Usage.InputTokens {
				p.res.Usage.InputTokens = ev.Usage.PromptTokens
			}
			if ev.Usage.CompletionTokens >= p.res.Usage.OutputTokens {
				p.res.Usage.OutputTokens = ev.Usage.CompletionTokens
			}
		}
		p.res.Usage.CostUSD = 0
		p.res.Usage.CostSource = "computed"
		var out []Event
		if finalText != "" {
			out = append(out, Event{
				Type: "message",
				Payload: map[string]any{
					"role": "assistant",
					"text": finalText,
				},
			})
		}
		out = append(out, Event{
			Type: "usage",
			Payload: map[string]any{
				"input_tokens":  p.res.Usage.InputTokens,
				"output_tokens": p.res.Usage.OutputTokens,
				"cost_usd":      0.0,
				"cost_source":   "computed",
				"cost_known":    true,
			},
		})
		return out

	case "error":
		msg := ev.Error
		if msg == "" {
			msg = ev.Text
		}
		p.res.IsError = true
		p.res.Error = msg
		if UsageLimit(msg) {
			p.res.UsageLimited = true
		}
		return []Event{{
			Type:    "error",
			Payload: map[string]any{"message": msg},
		}}
	}

	return nil
}

func (p *localParser) Result() Result { return p.res }
