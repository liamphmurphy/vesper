package runner_test

import (
	"encoding/json"
	"strings"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/semantic"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/wiki"
)

func TestChatAutoRAGInjectsContextAndEmitsProvenanceEvent(t *testing.T) {
	e := setup(t)
	spy := &spyEvents{}
	e.runner.Events = spy
	sem := semantic.New(e.q, semantic.NewLocalConceptEmbedder(), nil)
	e.runner.Semantic = sem

	wk := &wiki.Service{Pool: e.pool, Artifacts: &artifacts.Service{Pool: e.pool}}
	title := "Postgres WAL Replication Runbook"
	page, err := wk.SaveAsUser(e.ctx, e.ws, e.me.ID, wiki.Save{
		Title:    &title,
		Path:     "Ops/Postgres WAL",
		Body:     "Check pg_stat_replication lag and verify WAL archiving before failover.",
		Audience: "private",
		Mode:     wiki.ModeCreate,
	})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := sem.IndexWorkspace(e.ctx, e.ws, 0); err != nil {
		t.Fatal(err)
	}

	reader := e.persona("Ops Assistant", false, false)
	t.Setenv("FAKE_HARNESS_MODE", "chat")
	if err := (&agents.Service{Pool: e.pool}).SetOverride(e.ctx, e.ws, e.me.ID, e.assistant().Handle, "PAY", agentdef.Override{
		Harness: agentdef.HarnessClaudeCode,
		Budget:  agentdef.Budget{MaxTurns: 1, MaxRuntime: "5s"},
	}); err != nil {
		t.Fatal(err)
	}

	// 1. Regular chat recalls the indexed Knowledge page and emits context_recalled lifecycle event.
	chat, err := e.runs.StartChat(e.ctx, e.ws, e.me.ID, runs.ChatInput{
		Project:   "PAY",
		Title:     "Replication check",
		PersonaID: &reader.ID,
		Message:   &runs.ChatMessageInput{Body: "How do I inspect Postgres WAL replication lag before failover?"},
	})
	if err != nil {
		t.Fatal(err)
	}
	e.until("chat reply settled", func() bool { return e.chat(chat.ID).State == "idle" })

	msgs, err := e.q.ListChatMessages(e.ctx, store.ListChatMessagesParams{SessionID: chat.ID, Seq: 0, Limit: 50})
	if err != nil {
		t.Fatal(err)
	}
	// fake-harness chat mode echoes the turn prompt back in its reply, proving <relevant_context> arrived!
	var sawInjected bool
	for _, m := range msgs {
		if m.Role == "assistant" && strings.Contains(m.BodyMd, "<relevant_context") && strings.Contains(m.BodyMd, title) {
			sawInjected = true
		}
	}
	if !sawInjected {
		t.Fatalf("expected <relevant_context> with %q in turn prompt; messages=%+v", title, msgs)
	}

	// Verify context_recalled lifecycle event persisted on the run.
	runID := e.chat(chat.ID).CurrentRunID
	if runID == nil {
		t.Fatal("missing CurrentRunID")
	}
	evs, err := e.q.ListRunEvents(e.ctx, store.ListRunEventsParams{RunID: *runID, Seq: 0})
	if err != nil {
		t.Fatal(err)
	}
	var sawLifecycle bool
	for _, ev := range evs {
		if ev.Type != "lifecycle" {
			continue
		}
		var pl struct {
			State string                  `json:"state"`
			Items []semantic.RecalledItem `json:"items"`
		}
		if json.Unmarshal(ev.Payload, &pl) == nil && pl.State == "context_recalled" {
			for _, it := range pl.Items {
				if it.ID == page.Note.ID.String() {
					sawLifecycle = true
				}
			}
		}
	}
	if !sawLifecycle {
		t.Fatalf("expected context_recalled lifecycle event containing %s", page.Note.ID)
	}

	// 2. Temporary chat must NEVER run Auto-RAG recall.
	tempChat, err := e.runs.StartChat(e.ctx, e.ws, e.me.ID, runs.ChatInput{
		Project:   "PAY",
		Title:     "Temp chat",
		PersonaID: &reader.ID,
		Temporary: true,
		Message:   &runs.ChatMessageInput{Body: "How do I inspect Postgres WAL replication lag before failover?"},
	})
	if err != nil {
		t.Fatal(err)
	}
	e.until("temp chat settled", func() bool { return e.chat(tempChat.ID).State == "idle" })
	tempMsgs, err := e.q.ListChatMessages(e.ctx, store.ListChatMessagesParams{SessionID: tempChat.ID, Seq: 0, Limit: 50})
	if err != nil {
		t.Fatal(err)
	}
	for _, m := range tempMsgs {
		if m.Role == "assistant" && strings.Contains(m.BodyMd, "<relevant_context") {
			t.Fatalf("temporary chat must NOT receive Auto-RAG <relevant_context>: %s", m.BodyMd)
		}
	}
}
