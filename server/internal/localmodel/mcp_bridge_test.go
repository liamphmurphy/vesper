package localmodel

import (
	"bytes"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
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
