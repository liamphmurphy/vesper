package localmodel

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync/atomic"
	"testing"
	"time"
)

func TestValidateLocalBaseURL(t *testing.T) {
	allowed := []string{
		"http://127.0.0.1:11434",
		"http://localhost:8080/v1",
		"http://[::1]:1234",
		"http://host.docker.internal:11434",
		"http://10.0.1.5:8000",
		"http://172.16.4.2:8000",
		"http://192.168.1.42:11434",
		"http://100.64.12.34:11434",
		"http://100.100.100.100:8080",
		"http://mac-studio.local:11434",
		"http://mac-studio.tail123.ts.net:11434",
		"https://llm.internal.example.com/v1",
		"https://127.0.0.1:8443",
	}
	for _, u := range allowed {
		if err := ValidateLocalBaseURL(u); err != nil {
			t.Errorf("ValidateLocalBaseURL(%q) unexpectedly failed: %v", u, err)
		}
	}

	rejected := []string{
		"",
		"   ",
		"file:///etc/passwd",
		"ftp://127.0.0.1/models",
		"http://169.254.169.254/latest/meta-data",
		"https://169.254.169.254/latest/meta-data",
		"http://[fe80::1]:8080",
		"http://metadata.google.internal/computeMetadata/v1/",
		"https://metadata.google.internal/computeMetadata/v1/",
		"http://0.0.0.0:11434",
		"http://example.com/v1",
		"http://8.8.8.8:8080",
		"http:///no-host",
	}
	for _, u := range rejected {
		if err := ValidateLocalBaseURL(u); err == nil {
			t.Errorf("ValidateLocalBaseURL(%q) expected error, got nil", u)
		}
	}
}

func TestDiscoverModelsOpenAIAndOllamaFallback(t *testing.T) {
	t.Run("openai /v1/models", func(t *testing.T) {
		var gotAuth string
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			gotAuth = r.Header.Get("Authorization")
			if r.URL.Path != "/v1/models" {
				http.NotFound(w, r)
				return
			}
			w.Header().Set("Content-Type", "application/json")
			_, _ = w.Write([]byte(`{
				"data": [
					{"id": "qwen2.5-coder:32b", "owned_by": "mlx", "context_window": 32768},
					{"id": "llama3.2:3b", "owned_by": "mlx", "max_model_len": 131072}
				]
			}`))
		}))
		defer srv.Close()

		c := NewClient(srv.Client())
		models, err := c.DiscoverModels(context.Background(), srv.URL+"/v1", "secret-token")
		if err != nil {
			t.Fatalf("DiscoverModels failed: %v", err)
		}
		if gotAuth != "Bearer secret-token" {
			t.Fatalf("expected Bearer auth header, got %q", gotAuth)
		}
		if len(models) != 2 {
			t.Fatalf("expected 2 models, got %d: %+v", len(models), models)
		}
		if models[0].ID != "llama3.2:3b" || models[0].ContextWindow != 131072 {
			t.Fatalf("unexpected model[0]: %+v", models[0])
		}
		if models[1].ID != "qwen2.5-coder:32b" || models[1].ContextWindow != 32768 {
			t.Fatalf("unexpected model[1]: %+v", models[1])
		}
	})

	t.Run("ollama /api/tags fallback", func(t *testing.T) {
		srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			if r.URL.Path == "/v1/models" {
				http.NotFound(w, r)
				return
			}
			if r.URL.Path == "/api/tags" {
				w.Header().Set("Content-Type", "application/json")
				_, _ = w.Write([]byte(`{
					"models": [
						{"name": "deepseek-r1:14b", "details": {"family": "qwen2"}},
						{"name": "llama3.2:latest"}
					]
				}`))
				return
			}
			http.NotFound(w, r)
		}))
		defer srv.Close()

		c := NewClient(srv.Client())
		models, err := c.DiscoverModels(context.Background(), srv.URL, "")
		if err != nil {
			t.Fatalf("DiscoverModels fallback failed: %v", err)
		}
		if len(models) != 2 {
			t.Fatalf("expected 2 models, got %d: %+v", len(models), models)
		}
		if models[0].ID != "deepseek-r1:14b" || models[0].OwnedBy != "qwen2" {
			t.Fatalf("unexpected model[0]: %+v", models[0])
		}
		if models[1].ID != "llama3.2:latest" || models[1].OwnedBy != "ollama" {
			t.Fatalf("unexpected model[1]: %+v", models[1])
		}
	})
}

func TestChatCompletionStreamAndRunAgentLoop(t *testing.T) {
	var turn atomic.Int32
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != "/v1/chat/completions" {
			http.NotFound(w, r)
			return
		}
		var body struct {
			Model    string        `json:"model"`
			Messages []ChatMessage `json:"messages"`
		}
		if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
			http.Error(w, err.Error(), http.StatusBadRequest)
			return
		}

		w.Header().Set("Content-Type", "text/event-stream")
		flusher, _ := w.(http.Flusher)
		writeSSE := func(data string) {
			_, _ = fmt.Fprintf(w, "data: %s\n\n", data)
			if flusher != nil {
				flusher.Flush()
			}
		}

		n := turn.Add(1)
		if n == 1 {
			// Turn 1: stream partial text + fragmented tool call arguments + usage.
			writeSSE(`{"choices":[{"index":0,"delta":{"role":"assistant","content":"Checking "}}]}`)
			writeSSE(`{"choices":[{"index":0,"delta":{"content":"weather..."}}]}`)
			writeSSE(`{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_weather_1","type":"function","function":{"name":"get_weather","arguments":"{\"city\":"}}]}}]}`)
			writeSSE(`{"choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"Dublin\"}"}}]}}]}`)
			writeSSE(`{"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":42,"completion_tokens":18,"total_tokens":60}}`)
			writeSSE(`[DONE]`)
			return
		}

		// Verify tool result message was appended in turn 2.
		var sawToolMsg bool
		for _, m := range body.Messages {
			if m.Role == "tool" && m.ToolCallID == "call_weather_1" && strings.Contains(m.Content, "14C") {
				sawToolMsg = true
			}
		}
		if !sawToolMsg {
			http.Error(w, "missing tool message", http.StatusBadRequest)
			return
		}

		writeSSE(`{"choices":[{"index":0,"delta":{"role":"assistant","content":"It is 14C "}}]}`)
		writeSSE(`{"choices":[{"index":0,"delta":{"content":"and breezy in Dublin."}}]}`)
		writeSSE(`{"choices":[{"index":0,"delta":{},"finish_reason":"stop"}],"usage":{"prompt_tokens":80,"completion_tokens":12,"total_tokens":92}}`)
		writeSSE(`[DONE]`)
	}))
	defer srv.Close()

	var events []StreamEvent
	c := NewClient(srv.Client())
	res, err := c.RunAgentLoop(context.Background(), AgentLoopRequest{
		BaseURL:      srv.URL,
		Model:        "qwen2.5:14b",
		SystemPrompt: "You are a helpful local assistant.",
		UserPrompt:   "What is the weather in Dublin?",
		Tools: []ToolDefinition{
			{
				Type: "function",
				Function: ToolFunctionSchema{
					Name:        "get_weather",
					Description: "Get weather for a city",
					Parameters:  json.RawMessage(`{"type":"object","properties":{"city":{"type":"string"}}}`),
				},
			},
		},
		ToolExecutor: func(ctx context.Context, name, argsJSON string) (string, error) {
			if name != "get_weather" {
				return "", fmt.Errorf("unexpected tool %s", name)
			}
			var args struct {
				City string `json:"city"`
			}
			if err := json.Unmarshal([]byte(argsJSON), &args); err != nil {
				return "", err
			}
			return fmt.Sprintf(`{"city":%q,"temp":"14C"}`, args.City), nil
		},
		OnEvent: func(ev StreamEvent) {
			events = append(events, ev)
		},
	})
	if err != nil {
		t.Fatalf("RunAgentLoop failed: %v", err)
	}
	if res.Iterations != 2 {
		t.Fatalf("expected 2 iterations, got %d", res.Iterations)
	}
	if res.Final != "It is 14C and breezy in Dublin." {
		t.Fatalf("unexpected final text: %q", res.Final)
	}
	if res.Usage.PromptTokens != 122 || res.Usage.CompletionTokens != 30 {
		t.Fatalf("unexpected accumulated usage: %+v", res.Usage)
	}

	var sawDelta, sawToolCall, sawToolResult, sawUsage, sawDone bool
	for _, ev := range events {
		switch ev.Type {
		case "text_delta":
			sawDelta = true
		case "tool_call":
			if ev.ToolName == "get_weather" && ev.ToolArgs == `{"city":"Dublin"}` {
				sawToolCall = true
			}
		case "tool_result":
			if ev.ToolCallID == "call_weather_1" && strings.Contains(ev.ToolOutput, "14C") && !ev.IsError {
				sawToolResult = true
			}
		case "usage":
			sawUsage = true
		case "done":
			if ev.Text == "It is 14C and breezy in Dublin." {
				sawDone = true
			}
		}
	}
	if !sawDelta || !sawToolCall || !sawToolResult || !sawUsage || !sawDone {
		t.Fatalf("missing expected stream events: delta=%v tool_call=%v tool_result=%v usage=%v done=%v",
			sawDelta, sawToolCall, sawToolResult, sawUsage, sawDone)
	}
}

func TestRunAgentLoopCancellation(t *testing.T) {
	started := make(chan struct{})
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "text/event-stream")
		flusher, _ := w.(http.Flusher)
		_, _ = fmt.Fprint(w, "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"}}]}\n\n")
		if flusher != nil {
			flusher.Flush()
		}
		close(started)
		<-r.Context().Done()
	}))
	defer srv.Close()

	ctx, cancel := context.WithCancel(context.Background())
	go func() {
		<-started
		time.Sleep(20 * time.Millisecond)
		cancel()
	}()

	c := NewClient(srv.Client())
	_, err := c.RunAgentLoop(ctx, AgentLoopRequest{
		BaseURL:    srv.URL,
		Model:      "llama3.2",
		UserPrompt: "stream forever",
	})
	if !errors.Is(err, context.Canceled) {
		t.Fatalf("expected context.Canceled, got %v", err)
	}
}

func TestIsLoopbackURLAndEffectiveAPIKey(t *testing.T) {
	t.Setenv(AppleFoundationTokenEnv, "af-bridge-secret-123")

	loopbackURLs := []string{
		"http://127.0.0.1:11439/v1",
		"http://localhost:11439/v1",
		"http://LOCALHOST:11439/v1",
		"http://[::1]:11439/v1",
		"https://127.0.0.1:11439/v1",
	}
	for _, u := range loopbackURLs {
		if !IsLoopbackURL(u) {
			t.Errorf("IsLoopbackURL(%q) = false, want true", u)
		}
		if got := EffectiveAPIKey(KindAppleFoundation, u, ""); got != "af-bridge-secret-123" {
			t.Errorf("EffectiveAPIKey(apple_foundation, %q, \"\") = %q, want %q", u, got, "af-bridge-secret-123")
		}
		// Explicit configured API key takes precedence.
		if got := EffectiveAPIKey(KindAppleFoundation, u, "explicit-key"); got != "explicit-key" {
			t.Errorf("EffectiveAPIKey(apple_foundation, %q, explicit) = %q, want explicit-key", u, got)
		}
		// Non-apple_foundation providers must NEVER receive VESPER_APPLE_FOUNDATION_TOKEN even on loopback.
		for _, otherKind := range []string{KindOllama, KindMLX, KindOpenAICompat, ""} {
			if got := EffectiveAPIKey(otherKind, u, ""); got != "" {
				t.Errorf("EffectiveAPIKey(%q, %q, \"\") = %q, want empty", otherKind, u, got)
			}
		}
	}

	nonLoopbackURLs := []string{
		"",
		"https://attacker.example.com/v1",
		"https://127.0.0.1.attacker.example.com/v1",
		"http://foo.localhost:11439/v1",
		"http://host.docker.internal:11439/v1",
		"http://192.168.1.10:11439/v1",
		"http://10.0.0.5:11439/v1",
		"http://100.64.1.2:11439/v1",
		"http://mac-studio.local:11439/v1",
		"http://mac-studio.tail123.ts.net:11439/v1",
		"file:///etc/passwd",
	}
	for _, u := range nonLoopbackURLs {
		if IsLoopbackURL(u) {
			t.Errorf("IsLoopbackURL(%q) = true, want false", u)
		}
		// Must NEVER leak VESPER_APPLE_FOUNDATION_TOKEN to non-loopback hosts, even for apple_foundation!
		if got := EffectiveAPIKey(KindAppleFoundation, u, ""); got != "" {
			t.Errorf("EffectiveAPIKey(apple_foundation, %q, \"\") = %q, want empty (must not leak token)", u, got)
		}
	}
}
