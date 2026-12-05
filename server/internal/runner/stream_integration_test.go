package runner_test

import (
	"strings"
	"sync"
	"testing"

	"github.com/google/uuid"
	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/realtime"
	"github.com/liamphmurphy/vesper/server/internal/runs"
)

type spyEvents struct {
	mu      sync.Mutex
	deltas  []realtime.ChatDeltaEvent
	events  []realtime.RunEventPush
	onDelta func(realtime.ChatDeltaEvent)
}

func (s *spyEvents) PublishEphemeral(payload any) {
	s.mu.Lock()
	var cb func(realtime.ChatDeltaEvent)
	var delta realtime.ChatDeltaEvent
	hasDelta := false
	switch v := payload.(type) {
	case realtime.ChatDeltaEvent:
		s.deltas = append(s.deltas, v)
		cb = s.onDelta
		delta = v
		hasDelta = true
	case realtime.RunEventPush:
		s.events = append(s.events, v)
	}
	s.mu.Unlock()
	if hasDelta && cb != nil {
		cb(delta)
	}
}

func TestChatLiveTokenStreamingViaFakeHarness(t *testing.T) {
	t.Parallel()
	for _, h := range []string{agentdef.HarnessClaudeCode, agentdef.HarnessAntigravity} {
		t.Run(h, func(t *testing.T) {
			testChatLiveTokenStreamingForHarness(t, h)
		})
	}
}

func testChatLiveTokenStreamingForHarness(t *testing.T, harnessName string) {
	e := setup(t)
	spy := &spyEvents{}
	e.runner.Events = spy
	reader := e.persona("Stream reader", false, false)
	e.setenv("FAKE_HARNESS_MODE", "chat")
	e.setenv("FAKE_HARNESS_STREAM_DELTAS", "1")
	if err := (&agents.Service{Pool: e.pool}).SetOverride(e.ctx, e.ws, e.me.ID, e.assistant().Handle, "PAY", agentdef.Override{
		Harness: harnessName,
		Budget:  agentdef.Budget{MaxTurns: 1, MaxRuntime: "5s"},
	}); err != nil {
		t.Fatal(err)
	}

	var stateAtDone string
	var stateMu sync.Mutex
	spy.onDelta = func(d realtime.ChatDeltaEvent) {
		if d.Done && d.ChatID != "" {
			id, err := uuid.Parse(d.ChatID)
			if err != nil {
				return
			}
			st := e.chat(id).State
			stateMu.Lock()
			stateAtDone = st
			stateMu.Unlock()
		}
	}

	chat, err := e.runs.StartChat(e.ctx, e.ws, e.me.ID, runs.ChatInput{
		Project:   "PAY",
		Title:     "Streaming test",
		PersonaID: &reader.ID,
		Message:   &runs.ChatMessageInput{Body: "Stream me tokens please"},
	})
	if err != nil {
		t.Fatal(err)
	}
	e.until("chat reply settled", func() bool { return e.chat(chat.ID).State == "idle" })

	spy.mu.Lock()
	deltas := append([]realtime.ChatDeltaEvent(nil), spy.deltas...)
	runEvs := append([]realtime.RunEventPush(nil), spy.events...)
	spy.mu.Unlock()

	if len(deltas) < 2 {
		t.Fatalf("want live chat.delta frames + done frame, got %+v", deltas)
	}
	var assembled strings.Builder
	sawDone := false
	for _, d := range deltas {
		if d.ChatID != chat.ID.String() {
			t.Fatalf("delta chat_id = %q, want %q", d.ChatID, chat.ID)
		}
		assembled.WriteString(d.Delta)
		if d.Done {
			sawDone = true
		}
	}
	if !sawDone {
		t.Fatalf("missing terminal done frame in %+v", deltas)
	}
	stateMu.Lock()
	gotStateAtDone := stateAtDone
	stateMu.Unlock()
	if gotStateAtDone != "running" {
		t.Fatalf("chat state when terminal chat.delta done frame published = %q, want %q (must close streamer before finishChatTurn commits)", gotStateAtDone, "running")
	}
	if !strings.Contains(assembled.String(), "Stream me tokens please") {
		t.Fatalf("assembled stream %q did not contain expected reply", assembled.String())
	}
	if len(runEvs) == 0 {
		t.Fatalf("expected ephemeral run.event frames alongside deltas")
	}
}
