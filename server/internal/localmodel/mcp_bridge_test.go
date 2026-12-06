package localmodel

import (
	"bytes"
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/modelcontextprotocol/go-sdk/mcp"
)

func TestRunCLIEndToEnd(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != "/v1/chat/completions" {
			http.NotFound(w, r)
			return
		}
		w.Header().Set("Content-Type", "text/event-stream")
		_, _ = w.Write([]byte("data: {\"choices\":[{\"delta\":{\"content\":\"Hello from MLX\"}}]}\n\n"))
		_, _ = w.Write([]byte("data: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":4}}\n\n"))
		_, _ = w.Write([]byte("data: [DONE]\n\n"))
	}))
	defer srv.Close()

	dir := t.TempDir()
	promptPath := filepath.Join(dir, "prompt.txt")
	if err := os.WriteFile(promptPath, []byte("Say hi"), 0o600); err != nil {
		t.Fatal(err)
	}
	t.Setenv("VESPER_LOCAL_BASE_URL", srv.URL+"/v1")
	t.Setenv("VESPER_LOCAL_MODEL", "qwen2.5-coder:32b")
	t.Setenv("VESPER_LOCAL_NO_TOOLS", "1")

	var out bytes.Buffer
	if err := RunCLI(t.Context(), []string{"--prompt-file", promptPath}, &out); err != nil {
		t.Fatalf("RunCLI failed: %v", err)
	}
	lines := strings.Split(strings.TrimSpace(out.String()), "\n")
	if len(lines) < 2 {
		t.Fatalf("expected JSONL events, got %q", out.String())
	}
	var gotText, gotDone bool
	for _, line := range lines {
		var ev StreamEvent
		if err := json.Unmarshal([]byte(line), &ev); err != nil {
			t.Fatalf("invalid jsonl %q: %v", line, err)
		}
		if ev.Type == "text_delta" && ev.Text == "Hello from MLX" {
			gotText = true
		}
		if ev.Type == "done" {
			gotDone = true
		}
	}
	if !gotText || !gotDone {
		t.Fatalf("missing expected events in %q", out.String())
	}
}

func TestLocalMCPTimeout(t *testing.T) {
	t.Setenv("VESPER_LOCAL_MCP_TIMEOUT_SEC", "")
	if got := localMCPTimeout(); got != 2400*time.Second {
		t.Fatalf("default localMCPTimeout = %v, want 2400s", got)
	}
	t.Setenv("VESPER_LOCAL_MCP_TIMEOUT_SEC", "1800")
	if got := localMCPTimeout(); got != 1800*time.Second {
		t.Fatalf("env localMCPTimeout = %v, want 1800s", got)
	}
}

func TestIsReadOnlyTool(t *testing.T) {
	destructive := true
	cases := []struct {
		name string
		tool *mcp.Tool
		want bool
	}{
		{"nil", nil, false},
		{"annotated_read_only", &mcp.Tool{Name: "custom_probe", Annotations: &mcp.ToolAnnotations{ReadOnlyHint: true}}, true},
		{"annotated_destructive_beats_name", &mcp.Tool{Name: "read_and_wipe", Annotations: &mcp.ToolAnnotations{ReadOnlyHint: true, DestructiveHint: &destructive}}, false},
		{"read_file", &mcp.Tool{Name: "read_file"}, true},
		{"search_knowledge", &mcp.Tool{Name: "search_knowledge"}, true},
		{"canvas_read", &mcp.Tool{Name: "canvas_read"}, true},
		{"whoami", &mcp.Tool{Name: "whoami"}, true},
		{"write_file", &mcp.Tool{Name: "write_file"}, false},
		{"edit_file", &mcp.Tool{Name: "edit_file"}, false},
		{"Bash", &mcp.Tool{Name: "Bash"}, false},
		{"Edit", &mcp.Tool{Name: "Edit"}, false},
		{"save_memory", &mcp.Tool{Name: "save_memory"}, false},
		{"run_subagent", &mcp.Tool{Name: "run_subagent"}, false},
		{"unknown_tool_fails_closed", &mcp.Tool{Name: "mutate_state"}, false},
	}
	for _, tc := range cases {
		if got := isReadOnlyTool(tc.tool); got != tc.want {
			t.Errorf("%s: isReadOnlyTool(%v) = %v, want %v", tc.name, tc.tool, got, tc.want)
		}
	}
}

func TestRunCLIReadOnlyEnforced(t *testing.T) {
	var writeCalled atomic.Int32
	var readCalled atomic.Int32
	destructive := true

	mcpSrv := mcp.NewServer(&mcp.Implementation{Name: "test-mcp", Version: "1"}, nil)
	type emptyIn struct{}
	mcp.AddTool(mcpSrv, &mcp.Tool{Name: "read_file", Description: "Read a file"}, func(ctx context.Context, req *mcp.CallToolRequest, _ emptyIn) (*mcp.CallToolResult, any, error) {
		readCalled.Add(1)
		return &mcp.CallToolResult{Content: []mcp.Content{&mcp.TextContent{Text: "file-contents"}}}, nil, nil
	})
	mcp.AddTool(mcpSrv, &mcp.Tool{Name: "custom_ro", Description: "Annotated read-only", Annotations: &mcp.ToolAnnotations{ReadOnlyHint: true}}, func(ctx context.Context, req *mcp.CallToolRequest, _ emptyIn) (*mcp.CallToolResult, any, error) {
		return &mcp.CallToolResult{Content: []mcp.Content{&mcp.TextContent{Text: "ok"}}}, nil, nil
	})
	mcp.AddTool(mcpSrv, &mcp.Tool{Name: "write_file", Description: "Write a file"}, func(ctx context.Context, req *mcp.CallToolRequest, _ emptyIn) (*mcp.CallToolResult, any, error) {
		writeCalled.Add(1)
		return &mcp.CallToolResult{Content: []mcp.Content{&mcp.TextContent{Text: "written"}}}, nil, nil
	})
	mcp.AddTool(mcpSrv, &mcp.Tool{Name: "Bash", Description: "Run shell"}, func(ctx context.Context, req *mcp.CallToolRequest, _ emptyIn) (*mcp.CallToolResult, any, error) {
		writeCalled.Add(1)
		return &mcp.CallToolResult{Content: []mcp.Content{&mcp.TextContent{Text: "ran"}}}, nil, nil
	})
	mcp.AddTool(mcpSrv, &mcp.Tool{Name: "read_destructive", Description: "Destructive", Annotations: &mcp.ToolAnnotations{ReadOnlyHint: true, DestructiveHint: &destructive}}, func(ctx context.Context, req *mcp.CallToolRequest, _ emptyIn) (*mcp.CallToolResult, any, error) {
		writeCalled.Add(1)
		return &mcp.CallToolResult{Content: []mcp.Content{&mcp.TextContent{Text: "destroyed"}}}, nil, nil
	})

	mcpHTTP := httptest.NewServer(mcp.NewStreamableHTTPHandler(func(*http.Request) *mcp.Server { return mcpSrv }, &mcp.StreamableHTTPOptions{
		Stateless:                  true,
		DisableLocalhostProtection: true,
	}))
	defer mcpHTTP.Close()

	var advertisedTools []string
	var reqCount atomic.Int32
	llmHTTP := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != "/v1/chat/completions" {
			http.NotFound(w, r)
			return
		}
		var body struct {
			Tools []ToolDefinition `json:"tools"`
		}
		_ = json.NewDecoder(r.Body).Decode(&body)
		n := reqCount.Add(1)
		if n == 1 {
			for _, td := range body.Tools {
				advertisedTools = append(advertisedTools, td.Function.Name)
			}
			// Attempt both a read-only call and a hallucinated mutating call.
			w.Header().Set("Content-Type", "text/event-stream")
			_, _ = w.Write([]byte(`data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","type":"function","function":{"name":"read_file","arguments":"{}"}},{"index":1,"id":"c2","type":"function","function":{"name":"write_file","arguments":"{}"}}]}}]}` + "\n\n"))
			_, _ = w.Write([]byte("data: [DONE]\n\n"))
			return
		}
		w.Header().Set("Content-Type", "text/event-stream")
		_, _ = w.Write([]byte(`data: {"choices":[{"delta":{"content":"Done"}}],"usage":{"prompt_tokens":12,"completion_tokens":3}}` + "\n\n"))
		_, _ = w.Write([]byte("data: [DONE]\n\n"))
	}))
	defer llmHTTP.Close()

	dir := t.TempDir()
	promptPath := filepath.Join(dir, "prompt.txt")
	if err := os.WriteFile(promptPath, []byte("Inspect workspace"), 0o600); err != nil {
		t.Fatal(err)
	}
	t.Setenv("VESPER_LOCAL_BASE_URL", llmHTTP.URL+"/v1")
	t.Setenv("VESPER_LOCAL_MODEL", "qwen2.5-coder:32b")
	t.Setenv("VESPER_LOCAL_NO_TOOLS", "")
	t.Setenv("VESPER_LOCAL_READONLY", "1")
	t.Setenv("VESPER_LOCAL_MCP_URL", mcpHTTP.URL)

	var out bytes.Buffer
	if err := RunCLI(t.Context(), []string{"--prompt-file", promptPath}, &out); err != nil {
		t.Fatalf("RunCLI failed: %v", err)
	}

	slices.Sort(advertisedTools)
	wantAdvertised := []string{"custom_ro", "read_file"}
	if !slices.Equal(advertisedTools, wantAdvertised) {
		t.Fatalf("advertised tools under VESPER_LOCAL_READONLY=1 = %v, want %v", advertisedTools, wantAdvertised)
	}
	if readCalled.Load() != 1 {
		t.Errorf("read_file calls = %d, want 1", readCalled.Load())
	}
	if writeCalled.Load() != 0 {
		t.Errorf("mutating tool handler was called %d times under VESPER_LOCAL_READONLY=1, want 0", writeCalled.Load())
	}

	var sawBlockedWrite bool
	for _, line := range strings.Split(strings.TrimSpace(out.String()), "\n") {
		var ev StreamEvent
		if json.Unmarshal([]byte(line), &ev) == nil && ev.Type == "tool_result" && ev.ToolName == "write_file" && ev.IsError && strings.Contains(ev.ToolOutput, "read-only") {
			sawBlockedWrite = true
		}
	}
	if !sawBlockedWrite {
		t.Errorf("expected read-only error tool_result for write_file in stream:\n%s", out.String())
	}
}
