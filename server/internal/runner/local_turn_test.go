package runner_test

import (
	"encoding/json"
	"fmt"
	"net"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/localmodel"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

func TestLocalChatAppleFoundationEndToEnd(t *testing.T) {
	const bridgeToken = "test-apple-foundation-bridge-secret"
	t.Setenv(localmodel.AppleFoundationTokenEnv, bridgeToken)

	e := setup(t)
	// Mirror vesper app: cloud harnesses require API-key secrets, local must not.
	e.runner.Cfg.RequireHarnessKey = true
	e.runs.RequireHarnessKey = true

	type capturedReq struct {
		Model    string `json:"model"`
		Stream   bool   `json:"stream"`
		Tools    []any  `json:"tools"`
		Messages []struct {
			Role    string `json:"role"`
			Content string `json:"content"`
		} `json:"messages"`
	}
	var (
		mu          sync.Mutex
		requests    []capturedReq
		authHeaders []string
	)
	bridge := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != "/v1/chat/completions" {
			http.NotFound(w, r)
			return
		}
		if r.Header.Get("Authorization") != "Bearer "+bridgeToken {
			http.Error(w, "unauthorized", http.StatusUnauthorized)
			return
		}
		var req capturedReq
		if err := json.NewDecoder(r.Body).Decode(&req); err != nil {
			http.Error(w, err.Error(), http.StatusBadRequest)
			return
		}
		mu.Lock()
		requests = append(requests, req)
		authHeaders = append(authHeaders, r.Header.Get("Authorization"))
		turnNum := len(requests)
		mu.Unlock()

		reply := fmt.Sprintf("On-device reply #%d from Apple Intelligence.", turnNum)
		w.Header().Set("Content-Type", "text/event-stream; charset=utf-8")
		flusher, _ := w.(http.Flusher)
		chunk1, _ := json.Marshal(map[string]any{
			"id": "chatcmpl-test", "object": "chat.completion.chunk", "model": req.Model,
			"choices": []map[string]any{{"index": 0, "delta": map[string]any{"role": "assistant", "content": reply}}},
		})
		chunk2, _ := json.Marshal(map[string]any{
			"id": "chatcmpl-test", "object": "chat.completion.chunk", "model": req.Model,
			"choices": []map[string]any{{"index": 0, "delta": map[string]any{}, "finish_reason": "stop"}},
			"usage":   map[string]any{"prompt_tokens": 42, "completion_tokens": 11, "total_tokens": 53},
		})
		fmt.Fprintf(w, "data: %s\n\ndata: %s\n\ndata: [DONE]\n\n", chunk1, chunk2)
		if flusher != nil {
			flusher.Flush()
		}
	}))
	defer bridge.Close()

	enabled := true
	lmSvc := &localmodel.Service{Pool: e.pool}
	if _, err := lmSvc.UpsertProvider(e.ctx, e.ws, localmodel.UpsertProviderInput{
		Name:         "Apple Foundation Models",
		Kind:         localmodel.KindAppleFoundation,
		BaseURL:      bridge.URL + "/v1",
		DefaultModel: "apple-foundation-default",
		FastModel:    "apple-foundation-default",
		Enabled:      &enabled,
	}); err != nil {
		t.Fatalf("UpsertProvider: %v", err)
	}

	// Turn 1: create chat explicitly targeting local / apple-foundation-default.
	chat, err := e.runs.StartChat(e.ctx, e.ws, e.me.ID, runs.ChatInput{
		Title:   "Apple Local Test",
		Harness: agentdef.HarnessLocal,
		Model:   "apple-foundation-default",
		Message: &runs.ChatMessageInput{Body: "Hello Apple Intelligence!"},
	})
	if err != nil {
		t.Fatalf("StartChat: %v", err)
	}
	e.until("first local chat reply", func() bool {
		st := e.chat(chat.ID).State
		return st == "idle" || st == "failed"
	})
	if got := e.chat(chat.ID); got.State != "idle" {
		t.Fatalf("expected chat idle after turn 1, got state=%q", got.State)
	}

	msgs, err := e.q.ListChatMessages(e.ctx, store.ListChatMessagesParams{SessionID: chat.ID, Limit: 20})
	if err != nil {
		t.Fatal(err)
	}
	var assistants []store.ChatMessage
	for _, m := range msgs {
		if m.Role == "assistant" {
			assistants = append(assistants, m)
		}
	}
	if len(assistants) != 1 || assistants[0].BodyMd != "On-device reply #1 from Apple Intelligence." {
		t.Fatalf("unexpected assistant messages after turn 1: %+v", assistants)
	}

	run := e.chatRun(chat.ID)
	if run.Harness != agentdef.HarnessLocal || run.Model != "apple-foundation-default" {
		t.Fatalf("unexpected run harness/model: %s / %s", run.Harness, run.Model)
	}
	if run.CostSource == nil || *run.CostSource != "computed" || run.CostUsdMicros != 0 {
		t.Fatalf("unexpected local run cost: source=%v micros=%d", run.CostSource, run.CostUsdMicros)
	}

	// Turn 2: verify prior conversation history is forwarded to the stateless local endpoint.
	if _, err := e.runs.PostChatMessage(e.ctx, e.ws, e.me.ID, chat.ID, runs.ChatMessageInput{Body: "What did I say earlier?"}); err != nil {
		t.Fatalf("PostChatMessage: %v", err)
	}
	e.until("second local chat reply", func() bool {
		c := e.chat(chat.ID)
		if c.State != "idle" && c.State != "failed" {
			return false
		}
		list, _ := e.q.ListChatMessages(e.ctx, store.ListChatMessagesParams{SessionID: chat.ID, Limit: 20})
		count := 0
		for _, m := range list {
			if m.Role == "assistant" {
				count++
			}
		}
		return count >= 2 || c.State == "failed"
	})
	if got := e.chat(chat.ID); got.State != "idle" {
		t.Fatalf("expected chat idle after turn 2, got state=%q", got.State)
	}

	mu.Lock()
	defer mu.Unlock()
	if len(requests) != 2 {
		t.Fatalf("expected 2 requests to local bridge, got %d", len(requests))
	}
	for i, auth := range authHeaders {
		if auth != "Bearer "+bridgeToken {
			t.Fatalf("turn %d Authorization = %q, want %q", i+1, auth, "Bearer "+bridgeToken)
		}
	}
	if requests[0].Model != "apple-foundation-default" || len(requests[0].Tools) != 0 {
		t.Fatalf("turn 1 req unexpected model/tools: %+v", requests[0])
	}
	if len(requests[0].Messages) == 0 || requests[0].Messages[0].Role != "system" || len([]rune(requests[0].Messages[0].Content)) > 1400 {
		t.Fatalf("expected compact system prompt for apple_foundation, got %+v", requests[0].Messages)
	}
	// Turn 2 should contain system + prior user + prior assistant + current user.
	var roles []string
	for _, m := range requests[1].Messages {
		roles = append(roles, m.Role)
	}
	if strings.Join(roles, ",") != "system,user,assistant,user" {
		t.Fatalf("turn 2 message roles = %v, want [system user assistant user] (%+v)", roles, requests[1].Messages)
	}
	if requests[1].Messages[1].Content != "Hello Apple Intelligence!" || !strings.Contains(requests[1].Messages[2].Content, "reply #1") {
		t.Fatalf("turn 2 missing prior turn content: %+v", requests[1].Messages)
	}
}

func TestLocalChatReportsUnreachableProviderCleanly(t *testing.T) {
	t.Parallel()
	e := setup(t)
	e.runner.Cfg.RequireHarnessKey = true
	e.runs.RequireHarnessKey = true

	// Reserve and immediately close a loopback port so dialing fails fast.
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	closedAddr := ln.Addr().String()
	_ = ln.Close()

	enabled := true
	lmSvc := &localmodel.Service{Pool: e.pool}
	if _, err := lmSvc.UpsertProvider(e.ctx, e.ws, localmodel.UpsertProviderInput{
		Name:         "Apple Foundation Models",
		Kind:         localmodel.KindAppleFoundation,
		BaseURL:      "http://" + closedAddr + "/v1",
		DefaultModel: "apple-foundation-default",
		Enabled:      &enabled,
	}); err != nil {
		t.Fatalf("UpsertProvider: %v", err)
	}

	chat, err := e.runs.StartChat(e.ctx, e.ws, e.me.ID, runs.ChatInput{
		Title:   "Unreachable Local Test",
		Harness: agentdef.HarnessLocal,
		Model:   "apple-foundation-default",
		Message: &runs.ChatMessageInput{Body: "Hello?"},
	})
	if err != nil {
		t.Fatalf("StartChat: %v", err)
	}
	e.until("unreachable local chat settles", func() bool {
		st := e.chat(chat.ID).State
		return st == "idle" || st == "failed"
	})
	msgs, err := e.q.ListChatMessages(e.ctx, store.ListChatMessagesParams{SessionID: chat.ID, Limit: 20})
	if err != nil {
		t.Fatal(err)
	}
	sawErr := false
	for _, m := range msgs {
		if m.Role == "system" && strings.TrimSpace(m.BodyMd) != "" {
			sawErr = true
		}
	}
	if !sawErr {
		t.Fatalf("expected user-visible error message when local provider is unreachable; msgs=%+v", msgs)
	}
}
