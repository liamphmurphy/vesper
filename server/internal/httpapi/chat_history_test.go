package httpapi

import (
	"context"
	"net/http"
	"strings"
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

func (e *personaChatEnv) hits(token string, args map[string]any) []any {
	e.t.Helper()
	code, out := e.call(token, "search_chats", args)
	if code != 200 {
		e.t.Fatalf("search_chats %v: %d %v", args, code, out)
	}
	return out["chats"].([]any)
}

// A persona finds what was said in its own earlier chats with the person, but
// not in this chat, another persona's chats (unless any_persona) or a
// temporary chat; read_chat opens a hit under the same rules.
func TestSearchChatsStaysInThePersonasOwnChats(t *testing.T) {
	t.Parallel()
	e := newPersonaChatEnv(t)
	gwenPast, _ := e.chat(e.gwen, false, "We compared Kokoro and Cartesia for the voice feature.")
	coachPast, _ := e.chat(e.coach, false, "Kokoro has a cheaper plan than Cartesia.")
	e.chat(e.gwen, true, "Kokoro came up in a temporary chat too.")
	_, now := e.chat(e.gwen, false, "Kokoro, again, in this very chat.")

	hits := e.hits(now, map[string]any{"query": "kokoro"})
	if len(hits) != 1 {
		t.Fatalf("hits = %v, want only Gwen's earlier chat", hits)
	}
	h := hits[0].(map[string]any)
	if h["chat_id"] != gwenPast.ID.String() || h["persona"] != "Gwen" || !strings.Contains(h["snippet"].(string), "**Kokoro**") {
		t.Fatalf("hit %v", h)
	}
	if n := len(e.hits(now, map[string]any{"query": "kokoro", "any_persona": true})); n != 2 {
		t.Errorf("any_persona hits = %d, want Gwen's and Coach's", n)
	}

	read := func(id uuid.UUID, anyPersona bool) (int, map[string]any) {
		return e.call(now, "read_chat", map[string]any{"chat_id": id.String(), "any_persona": anyPersona})
	}
	if code, out := read(gwenPast.ID, false); code != 200 || len(out["messages"].([]any)) != 2 {
		t.Errorf("read own chat: %d %v", code, out)
	}
	if code, _ := read(coachPast.ID, false); code != http.StatusNotFound {
		t.Errorf("read another persona's chat without any_persona: %d", code)
	}
	if code, out := read(coachPast.ID, true); code != 200 || out["messages"].([]any)[1].(map[string]any)["persona"] != "Coach" {
		t.Errorf("read another persona's chat with any_persona: %d %v", code, out)
	}
	if code, _ := e.call(now, "search_chats", map[string]any{"query": " "}); code != 422 {
		t.Errorf("empty query: %d", code)
	}
}

// One-off scheduled prompt runs live in hidden chats until the person replies,
// but they appear in the Inbox and later runs need read_chat/search_chats to
// inspect prior reports. Non-scheduled hidden chats (asides, internal containers)
// stay hidden.
func TestScheduledRunChatsReadableByReadChatAndSearchChats(t *testing.T) {
	t.Parallel()
	e := newPersonaChatEnv(t)
	ctx := context.Background()
	sched := runs.Schedule{Frequency: "daily", AtTime: "09:00", Timezone: "UTC", MonthDay: 1, Weekdays: []int32{}}
	recentFor := func(taskID uuid.UUID) []store.RecentScheduledRunsRow {
		t.Helper()
		all, err := e.q.RecentScheduledRuns(ctx, store.RecentScheduledRunsParams{WorkspaceID: e.me.WorkspaceID, UserID: e.me.ID})
		if err != nil {
			t.Fatal(err)
		}
		var out []store.RecentScheduledRunsRow
		for _, r := range all {
			if r.TaskID == taskID {
				out = append(out, r)
			}
		}
		return out
	}

	gwenTask, err := e.rs.CreateScheduledTask(ctx, e.me.WorkspaceID, e.me.ID, runs.ScheduledTaskInput{
		Name:            "Weekly Digest",
		Kind:            "prompt",
		Instructions:    "Compile weekly digest.",
		PersonaID:       &e.gwen,
		FreshChatPerRun: true,
		Enabled:         true,
		Schedule:        sched,
	})
	if err != nil {
		t.Fatal(err)
	}
	if err := e.rs.RunScheduledTaskNow(ctx, e.me.WorkspaceID, e.me.ID, gwenTask.ID); err != nil {
		t.Fatal(err)
	}
	gwenRuns := recentFor(gwenTask.ID)
	if len(gwenRuns) != 1 || gwenRuns[0].ChatID == nil {
		t.Fatalf("first scheduled run: %+v", gwenRuns)
	}
	firstChatID := *gwenRuns[0].ChatID
	if _, err := e.q.AppendChatMessage(ctx, store.AppendChatMessageParams{
		SessionID: firstChatID, Role: "assistant", PersonaID: &e.gwen, BodyMd: "Prior digest token: zebra-report-99",
		ContextRefs: []byte("[]"), Citations: []byte("[]"),
	}); err != nil {
		t.Fatal(err)
	}
	if err := e.q.FinishScheduledRun(ctx, store.FinishScheduledRunParams{
		ID: gwenRuns[0].ID, State: "done", Summary: "Prior digest token: zebra-report-99",
	}); err != nil {
		t.Fatal(err)
	}

	// A second scheduled run for the same task, trying to read the prior run.
	if err := e.rs.RunScheduledTaskNow(ctx, e.me.WorkspaceID, e.me.ID, gwenTask.ID); err != nil {
		t.Fatal(err)
	}
	gwenRuns = recentFor(gwenTask.ID)
	if len(gwenRuns) != 2 || gwenRuns[0].ChatID == nil {
		t.Fatalf("second scheduled run: %+v", gwenRuns)
	}
	secondChat, err := e.q.GetChatSession(ctx, store.GetChatSessionParams{ID: *gwenRuns[0].ChatID, WorkspaceID: e.me.WorkspaceID})
	if err != nil || secondChat.CurrentRunID == nil {
		t.Fatalf("second chat: %+v %v", secondChat, err)
	}
	if _, err := e.q.SetRunState(ctx, store.SetRunStateParams{ID: *secondChat.CurrentRunID, State: "running"}); err != nil {
		t.Fatal(err)
	}
	tok, _, err := agents.IssueToken(ctx, e.q, secondChat.AgentID, "run", "chat", secondChat.CurrentRunID, nil, nil)
	if err != nil {
		t.Fatal(err)
	}

	// A non-scheduled hidden chat (e.g. aside/internal container) stays hidden.
	nonSchedHidden, err := e.rs.StartChat(ctx, e.me.WorkspaceID, e.me.ID, runs.ChatInput{
		Title: "Internal hidden", PersonaID: &e.gwen, Hidden: true, Message: &runs.ChatMessageInput{Body: "secret"},
	})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := e.q.AppendChatMessage(ctx, store.AppendChatMessageParams{
		SessionID: nonSchedHidden.ID, Role: "assistant", PersonaID: &e.gwen, BodyMd: "zebra-report-99 hidden internal",
		ContextRefs: []byte("[]"), Citations: []byte("[]"),
	}); err != nil {
		t.Fatal(err)
	}

	// Another persona's hidden scheduled prompt chat respects persona scoping.
	coachTask, err := e.rs.CreateScheduledTask(ctx, e.me.WorkspaceID, e.me.ID, runs.ScheduledTaskInput{
		Name: "Coach Digest", Kind: "prompt", Instructions: "Coach notes.", PersonaID: &e.coach,
		FreshChatPerRun: true, Enabled: true, Schedule: sched,
	})
	if err != nil {
		t.Fatal(err)
	}
	if err := e.rs.RunScheduledTaskNow(ctx, e.me.WorkspaceID, e.me.ID, coachTask.ID); err != nil {
		t.Fatal(err)
	}
	coachRuns := recentFor(coachTask.ID)
	if len(coachRuns) != 1 || coachRuns[0].ChatID == nil {
		t.Fatalf("coach scheduled run: %+v", coachRuns)
	}
	coachChatID := *coachRuns[0].ChatID

	// Inbox surfaces the prior scheduled run's chat ID, and read_chat opens it.
	code, inbox := e.call(tok, "list_inbox", map[string]any{"kind": "scheduled"})
	if code != 200 {
		t.Fatalf("list_inbox: %d %v", code, inbox)
	}
	items := inbox["items"].([]any)
	if len(items) == 0 || !strings.Contains(items[0].(map[string]any)["href"].(string), firstChatID.String()) {
		t.Fatalf("inbox scheduled items = %v, want href containing %s", items, firstChatID)
	}

	code, out := e.call(tok, "read_chat", map[string]any{"chat_id": firstChatID.String()})
	if code != 200 {
		t.Fatalf("read_chat prior scheduled run = %d %v, want 200", code, out)
	}
	msgs := out["messages"].([]any)
	if len(msgs) != 2 || !strings.Contains(msgs[1].(map[string]any)["body"].(string), "zebra-report-99") {
		t.Fatalf("read_chat messages = %v", msgs)
	}

	// search_chats finds the prior scheduled run, never the non-scheduled hidden chat.
	hits := e.hits(tok, map[string]any{"query": "zebra-report-99"})
	if len(hits) != 1 || hits[0].(map[string]any)["chat_id"] != firstChatID.String() {
		t.Fatalf("search_chats hits = %v, want only %s", hits, firstChatID)
	}

	// Non-scheduled hidden chat stays 404.
	if code, _ := e.call(tok, "read_chat", map[string]any{"chat_id": nonSchedHidden.ID.String()}); code != http.StatusNotFound {
		t.Errorf("read_chat non-scheduled hidden chat = %d, want 404", code)
	}
	// Another persona's scheduled run still requires any_persona.
	if code, _ := e.call(tok, "read_chat", map[string]any{"chat_id": coachChatID.String()}); code != http.StatusNotFound {
		t.Errorf("read_chat other persona's scheduled chat = %d, want 404", code)
	}
	if code, _ := e.call(tok, "read_chat", map[string]any{"chat_id": coachChatID.String(), "any_persona": true}); code != 200 {
		t.Errorf("read_chat other persona's scheduled chat with any_persona = %d, want 200", code)
	}
}
