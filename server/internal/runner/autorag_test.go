package runner_test

import (
	"context"
	"encoding/json"
	"strings"
	"sync"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/semantic"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/wiki"
)

type capturingEmbedder struct {
	inner semantic.Embedder
	mu    sync.Mutex
	calls [][]string
}

func (c *capturingEmbedder) Model() string { return c.inner.Model() }
func (c *capturingEmbedder) Dim() int      { return c.inner.Dim() }
func (c *capturingEmbedder) Embed(ctx context.Context, texts []string) ([][]float32, error) {
	cp := append([]string(nil), texts...)
	c.mu.Lock()
	c.calls = append(c.calls, cp)
	c.mu.Unlock()
	return c.inner.Embed(ctx, texts)
}
func (c *capturingEmbedder) reset() {
	c.mu.Lock()
	c.calls = nil
	c.mu.Unlock()
}
func (c *capturingEmbedder) allTexts() []string {
	c.mu.Lock()
	defer c.mu.Unlock()
	var out []string
	for _, batch := range c.calls {
		out = append(out, batch...)
	}
	return out
}

func TestChatAutoRAGInjectsContextAndEmitsProvenanceEvent(t *testing.T) {
	t.Parallel()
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
	e.setenv("FAKE_HARNESS_MODE", "chat")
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

func TestChatAutoRAGUsesCleanUserMessageNotTurnScaffolding(t *testing.T) {
	t.Parallel()
	e := setup(t)
	capEmb := &capturingEmbedder{inner: semantic.NewLocalConceptEmbedder()}
	sem := semantic.New(e.q, capEmb, nil)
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
	pinnedTitle := "Pinned Architecture Spec"
	pinnedPage, err := wk.SaveAsUser(e.ctx, e.ws, e.me.ID, wiki.Save{
		Title:    &pinnedTitle,
		Path:     "Specs/Pinned",
		Body:     "Always preserve backwards compatibility for RPC wire schemas.",
		Audience: "private",
		Mode:     wiki.ModeCreate,
	})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := sem.IndexWorkspace(e.ctx, e.ws, 0); err != nil {
		t.Fatal(err)
	}
	capEmb.reset()

	ada := e.persona("Ada", false, false)
	bea := e.persona("Bea", false, false)
	e.setenv("FAKE_HARNESS_MODE", "chat")
	if err := (&agents.Service{Pool: e.pool}).SetOverride(e.ctx, e.ws, e.me.ID, e.assistant().Handle, "PAY", agentdef.Override{
		Harness: agentdef.HarnessClaudeCode,
		Budget:  agentdef.Budget{MaxTurns: 1, MaxRuntime: "5s"},
	}); err != nil {
		t.Fatal(err)
	}

	// 1. First turn: turn.InputMessage carries firstTurnNote ("set_chat_title"),
	//    but Auto-RAG must embed ONLY the raw user message.
	rawFirst := "How do I inspect Postgres WAL replication lag before failover?"
	chat, err := e.runs.StartChat(e.ctx, e.ws, e.me.ID, runs.ChatInput{
		Project:   "PAY",
		PersonaID: &ada.ID,
		Message:   &runs.ChatMessageInput{Body: rawFirst},
	})
	if err != nil {
		t.Fatal(err)
	}
	e.until("first turn settled", func() bool { return e.chat(chat.ID).State == "idle" })

	turns, err := e.q.ListTurns(e.ctx, *e.chat(chat.ID).CurrentRunID)
	if err != nil || len(turns) == 0 {
		t.Fatalf("expected turn 1, got turns=%+v err=%v", turns, err)
	}
	if !strings.Contains(turns[0].InputMessage, "set_chat_title") {
		t.Fatalf("test setup error: expected turn 1 InputMessage to contain firstTurnNote, got %q", turns[0].InputMessage)
	}
	gotFirst := capEmb.allTexts()
	if len(gotFirst) != 1 || gotFirst[0] != rawFirst {
		t.Fatalf("turn 1 Auto-RAG embedded %q, want clean user message %q", gotFirst, rawFirst)
	}
	capEmb.reset()

	// 2. Knowledge-context dock block must be stripped before embedding.
	rawSecond := "Explain WAL checkpoint tuning"
	dockBody := rawSecond + "\n\n<!-- vesper:knowledge-context -->\nViewing page: Chapter 0\n> Unrelated novel prose."
	if _, err := e.runs.PostChatMessage(e.ctx, e.ws, e.me.ID, chat.ID, runs.ChatMessageInput{Body: dockBody}); err != nil {
		t.Fatal(err)
	}
	e.until("second turn settled", func() bool { return e.chat(chat.ID).State == "idle" })
	gotSecond := capEmb.allTexts()
	if len(gotSecond) != 1 || gotSecond[0] != rawSecond {
		t.Fatalf("dock-context turn embedded %q, want stripped %q", gotSecond, rawSecond)
	}
	capEmb.reset()

	// 3. Compacted turn: turn.InputMessage carries prior transcript handoff,
	//    but Auto-RAG must embed ONLY the new human message.
	if _, err := e.q.SetChatCompactPending(e.ctx, store.SetChatCompactPendingParams{
		ID: chat.ID, CompactPending: true, CompactFocus: "",
	}); err != nil {
		t.Fatal(err)
	}
	rawThird := "What is the WAL retention setting?"
	if _, err := e.runs.PostChatMessage(e.ctx, e.ws, e.me.ID, chat.ID, runs.ChatMessageInput{Body: rawThird}); err != nil {
		t.Fatal(err)
	}
	e.until("compacted turn settled", func() bool { return e.chat(chat.ID).State == "idle" })
	turns, err = e.q.ListTurns(e.ctx, *e.chat(chat.ID).CurrentRunID)
	if err != nil || len(turns) < 3 {
		t.Fatalf("expected >= 3 turns, got %d err=%v", len(turns), err)
	}
	if !strings.Contains(turns[len(turns)-1].InputMessage, "compacted") {
		t.Fatalf("test setup error: expected compacted handoff in InputMessage, got %q", turns[len(turns)-1].InputMessage)
	}
	gotThird := capEmb.allTexts()
	if len(gotThird) != 1 || gotThird[0] != rawThird {
		t.Fatalf("compacted turn embedded %q, want only %q", gotThird, rawThird)
	}
	capEmb.reset()

	// 4. Persona relay turn (no user chat_messages row): must skip semantic embedding
	//    on "(Vesper: Ada brought you into the conversation...)" while still injecting
	//    explicitly pinned sources.
	chatID := chat.ID
	if _, err := e.q.UpsertChatContextPreference(e.ctx, store.UpsertChatContextPreferenceParams{
		WorkspaceID: e.ws, UserID: e.me.ID, ChatID: &chatID,
		SourceKind: semantic.KindPage, SourceID: pinnedPage.Note.ID, Mode: "pin",
	}); err != nil {
		t.Fatal(err)
	}
	// Mute the WAL page so only the pinned page should appear on relay.
	if _, err := e.q.UpsertChatContextPreference(e.ctx, store.UpsertChatContextPreferenceParams{
		WorkspaceID: e.ws, UserID: e.me.ID, ChatID: &chatID,
		SourceKind: semantic.KindPage, SourceID: page.Note.ID, Mode: "mute",
	}); err != nil {
		t.Fatal(err)
	}
	relayMsg := "@Ada and @Bea, please review"
	if _, err := e.runs.PostChatMessage(e.ctx, e.ws, e.me.ID, chat.ID, runs.ChatMessageInput{Body: relayMsg}); err != nil {
		t.Fatal(err)
	}
	e.until("relay turns settled", func() bool {
		msgs := e.chatMessages(chat.ID)
		return e.chat(chat.ID).State == "idle" && len(msgs) >= 9 && is(msgs[len(msgs)-1].PersonaID, bea.ID)
	})
	// Only Ada's human-triggered turn should have called Embed (for relayMsg);
	// Bea's system relay turn must NOT embed the Vesper relay boilerplate.
	gotRelay := capEmb.allTexts()
	if len(gotRelay) != 1 || gotRelay[0] != relayMsg {
		t.Fatalf("expected exactly 1 embed call for human message %q (0 for relay turn), got %q", relayMsg, gotRelay)
	}
	msgs := e.chatMessages(chat.ID)
	beaReply := msgs[len(msgs)-1].BodyMd
	if !strings.Contains(beaReply, pinnedTitle) {
		t.Fatalf("expected chat-pinned page %q injected on relay turn, got: %s", pinnedTitle, beaReply)
	}
}
