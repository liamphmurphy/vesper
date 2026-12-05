package harness

import (
	"encoding/json"
	"slices"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/localmodel"
)

func TestLocalHarnessInvocation(t *testing.T) {
	h := NewLocalHarness()
	h.APIKey = "local-key"
	if h.Name() != "local" {
		t.Fatalf("expected Name() == %q, got %q", "local", h.Name())
	}

	ws := Workspace{
		Dir:      "/workspace/repo",
		MCPURL:   "http://127.0.0.1:8000/mcp",
		Token:    "vsp_tok_123",
		TokenEnv: "VESPER_TOKEN",
	}
	turn := Turn{
		Spec: agentdef.Resolved{
			Harness: "local",
			Model:   "qwen2.5-coder:32b",
			HarnessOptions: map[string]string{
				"local_base_url": "http://127.0.0.1:11434",
				"readonly":       "true",
			},
		},
		Prompt:       "Explain this package.",
		SessionID:    "sess-42",
		SystemAppend: "Be concise.",
		ConfigTag:    "turn1",
	}

	inv, err := h.Invocation(ws, turn)
	if err != nil {
		t.Fatalf("Invocation: %v", err)
	}

	if len(inv.Argv) < 2 || inv.Argv[0] != "vesper" || inv.Argv[1] != "local-harness" {
		t.Fatalf("unexpected argv prefix: %v", inv.Argv)
	}
	if !slices.Contains(inv.Argv, "--model") || !slices.Contains(inv.Argv, "qwen2.5-coder:32b") {
		t.Fatalf("expected --model flag in argv: %v", inv.Argv)
	}
	if !slices.Contains(inv.Argv, "--session") || !slices.Contains(inv.Argv, "sess-42") {
		t.Fatalf("expected --session flag in argv: %v", inv.Argv)
	}
	if !slices.Contains(inv.Argv, "--workspace") || !slices.Contains(inv.Argv, "/workspace/repo") {
		t.Fatalf("expected --workspace flag in argv: %v", inv.Argv)
	}

	wantEnv := map[string]string{
		"VESPER_LOCAL_BASE_URL":        "http://127.0.0.1:11434",
		"VESPER_LOCAL_MODEL":           "qwen2.5-coder:32b",
		"VESPER_LOCAL_MCP_URL":         "http://127.0.0.1:8000/mcp",
		"VESPER_LOCAL_MCP_TOKEN":       "vsp_tok_123",
		"VESPER_LOCAL_MCP_TIMEOUT_SEC": "2400",
		"VESPER_LOCAL_API_KEY":         "local-key",
		"VESPER_LOCAL_SESSION_ID":      "sess-42",
		"VESPER_LOCAL_SYSTEM_APPEND":   "Be concise.",
		"VESPER_LOCAL_READONLY":        "1",
		"VESPER_TOKEN":                 "vsp_tok_123",
	}
	for k, want := range wantEnv {
		if got := inv.Env[k]; got != want {
			t.Errorf("Env[%q] = %q, want %q", k, got, want)
		}
	}

	promptBytes, ok := inv.Files[".vesper-run/turn1-local-prompt.txt"]
	if !ok || string(promptBytes) != "Explain this package." {
		t.Fatalf("unexpected prompt file: ok=%v content=%q", ok, string(promptBytes))
	}
}

func TestLocalHarnessInvocationNoMCP(t *testing.T) {
	h := NewLocalHarness()
	h.BaseURL = "http://localhost:1234/v1"

	inv, err := h.Invocation(Workspace{
		MCPURL: "http://127.0.0.1:8000/mcp",
		Token:  "vsp_tok",
	}, Turn{
		Spec: agentdef.Resolved{
			Model: "llama3.2",
			HarnessOptions: map[string]string{
				agentdef.OptionNoTools: "true",
			},
		},
		Prompt: "Hello",
	})
	if err != nil {
		t.Fatalf("Invocation: %v", err)
	}
	if _, ok := inv.Env["VESPER_LOCAL_MCP_URL"]; ok {
		t.Fatalf("expected VESPER_LOCAL_MCP_URL omitted when no_tools is true")
	}
	if inv.Env["VESPER_LOCAL_NO_TOOLS"] != "1" {
		t.Fatalf("expected VESPER_LOCAL_NO_TOOLS=1, got %q", inv.Env["VESPER_LOCAL_NO_TOOLS"])
	}
	if inv.Env["VESPER_LOCAL_BASE_URL"] != "http://localhost:1234/v1" {
		t.Fatalf("expected fallback BaseURL, got %q", inv.Env["VESPER_LOCAL_BASE_URL"])
	}
}

func TestLocalHarnessParser(t *testing.T) {
	h := NewLocalHarness()
	p := h.NewParser("qwen2.5:14b")

	feed := func(ev localmodel.StreamEvent) []Event {
		b, err := json.Marshal(ev)
		if err != nil {
			t.Fatal(err)
		}
		return p.Line(b)
	}

	// Non-JSON noise should be ignored safely.
	if evs := p.Line([]byte("warning: stderr line")); len(evs) != 0 {
		t.Fatalf("expected noise line ignored, got %+v", evs)
	}

	// Init / lifecycle
	initEvs := feed(localmodel.StreamEvent{Type: "init", SessionID: "local-s1", Model: "qwen2.5:14b"})
	if len(initEvs) != 1 || initEvs[0].Type != "lifecycle" || initEvs[0].Payload["harness"] != "local" {
		t.Fatalf("unexpected init events: %+v", initEvs)
	}

	// Streamed text deltas before tool call
	d1 := feed(localmodel.StreamEvent{Type: "text_delta", Text: "Looking up "})
	if len(d1) != 1 || d1[0].Type != "message" || d1[0].Payload["delta"] != "Looking up " {
		t.Fatalf("unexpected text_delta event: %+v", d1)
	}

	// Tool call
	tcEvs := feed(localmodel.StreamEvent{
		Type:       "tool_call",
		ToolCallID: "call_1",
		ToolName:   "Read",
		ToolArgs:   `{"path":"README.md"}`,
	})
	if len(tcEvs) != 1 || tcEvs[0].Type != "tool_call" || tcEvs[0].Payload["tool"] != "Read" {
		t.Fatalf("unexpected tool_call event: %+v", tcEvs)
	}

	// Tool result
	trEvs := feed(localmodel.StreamEvent{
		Type:       "tool_result",
		ToolCallID: "call_1",
		ToolOutput: "hello world",
	})
	if len(trEvs) != 1 || trEvs[0].Type != "tool_result" || trEvs[0].Payload["tool"] != "Read" {
		t.Fatalf("unexpected tool_result event: %+v", trEvs)
	}

	// Usage event
	uEvs := feed(localmodel.StreamEvent{
		Type:  "usage",
		Usage: &localmodel.TokenUsage{PromptTokens: 50, CompletionTokens: 15},
	})
	if len(uEvs) != 1 || uEvs[0].Type != "usage" || uEvs[0].Payload["cost_source"] != "computed" {
		t.Fatalf("unexpected usage event: %+v", uEvs)
	}

	// Final text delta + done
	_ = feed(localmodel.StreamEvent{Type: "text_delta", Text: "Done: hello world"})
	doneEvs := feed(localmodel.StreamEvent{
		Type:  "done",
		Text:  "Done: hello world",
		Usage: &localmodel.TokenUsage{PromptTokens: 120, CompletionTokens: 35},
	})
	if len(doneEvs) != 2 || doneEvs[0].Type != "message" || doneEvs[1].Type != "usage" {
		t.Fatalf("unexpected done events: %+v", doneEvs)
	}

	res := p.Result()
	if res.SessionID != "local-s1" {
		t.Fatalf("expected SessionID local-s1, got %q", res.SessionID)
	}
	if res.Final != "Done: hello world" {
		t.Fatalf("expected Final %q, got %q", "Done: hello world", res.Final)
	}
	if res.Usage.ToolCalls != 1 || res.Usage.InputTokens != 120 || res.Usage.OutputTokens != 35 || res.Usage.ExploreOutputBytes != int64(len("hello world")) {
		t.Fatalf("unexpected Result.Usage: %+v", res.Usage)
	}
	if res.IsError {
		t.Fatalf("expected IsError=false")
	}

	// Error event sets IsError
	errEvs := feed(localmodel.StreamEvent{Type: "error", Error: "connection refused"})
	if len(errEvs) != 1 || errEvs[0].Type != "error" {
		t.Fatalf("unexpected error event: %+v", errEvs)
	}
	res = p.Result()
	if !res.IsError || res.Error != "connection refused" {
		t.Fatalf("expected error in Result, got %+v", res)
	}
}
