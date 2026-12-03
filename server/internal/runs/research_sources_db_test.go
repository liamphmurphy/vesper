package runs

import (
	"context"
	"encoding/json"
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/personas"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
	"github.com/liamphmurphy/vesper/server/internal/tracker"
)

// A researcher's sources read are its page fetches, whatever its harness. Codex
// reports no fetches (its web search opens pages itself), so its searches count,
// under the shared name WebSearch and under web_search from before the rename.
func TestResearchSourcesReadAcrossHarnesses(t *testing.T) {
	pool := testdb.New(t)
	ctx := context.Background()
	q := store.New(pool)
	arts := &artifacts.Service{Pool: pool}
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: true, Artifacts: arts}); err != nil {
		t.Fatal(err)
	}
	me, _ := q.GetLocalUser(ctx)
	rs := &Service{Pool: pool, Tracker: &tracker.Service{Pool: pool}, Artifacts: arts}
	owner := personas.Owner{WorkspaceID: me.WorkspaceID, UserID: me.ID}
	if _, err := (&personas.Service{Pool: pool}).Create(ctx, owner, personas.NewInput{Name: "Scout", IsDefault: true}); err != nil {
		t.Fatal(err)
	}
	chat, err := rs.StartChat(ctx, me.WorkspaceID, me.ID, ChatInput{})
	if err != nil {
		t.Fatal(err)
	}
	msg, err := q.AppendChatMessage(ctx, store.AppendChatMessageParams{SessionID: chat.ID, Role: "assistant",
		BodyMd: "```research-plan\nTTS\n- Claude | Which is fastest?\n- Codex | Which sounds best?\n```", ContextRefs: []byte("[]"), Citations: []byte("[]")})
	if err != nil {
		t.Fatal(err)
	}
	job, err := rs.StartResearch(ctx, me.WorkspaceID, me.ID, chat.ID, ResearchInput{MessageID: msg.ID, Title: "TTS", MaxSources: 40, MaxMinutes: 30,
		Questions: []ResearchQuestion{{Label: "Claude", Question: "Which is fastest?"}, {Label: "Codex", Question: "Which sounds best?"}}})
	if err != nil {
		t.Fatal(err)
	}
	tasks, err := q.ListResearchTasks(ctx, job.ID)
	if err != nil || len(tasks) != 2 {
		t.Fatalf("%v %v", tasks, err)
	}
	calls := func(run uuid.UUID, harness string, tools ...string) {
		t.Helper()
		if _, err := pool.Exec(ctx, `UPDATE runs SET harness = $2 WHERE id = $1`, run, harness); err != nil {
			t.Fatal(err)
		}
		for _, tool := range tools {
			payload, _ := json.Marshal(map[string]any{"tool": tool, "input": map[string]any{"query": "tts", "url": "https://example.com"}})
			if err := q.AddRunEvent(ctx, store.AddRunEventParams{RunID: run, Type: "tool_call", Payload: payload}); err != nil {
				t.Fatal(err)
			}
		}
	}
	calls(tasks[0].RunID, "claude-code", "WebSearch", "WebFetch", "WebFetch")
	calls(tasks[1].RunID, "codex", "WebSearch", "WebSearch", "web_search")

	after, err := q.ListResearchTasks(ctx, job.ID)
	if err != nil {
		t.Fatal(err)
	}
	got := map[string]int32{}
	for _, task := range after {
		got[task.Label] = task.SourcesRead
	}
	if got["Claude"] != 2 || got["Codex"] != 3 {
		t.Fatalf("sources read %v, want Claude 2 (fetches only) and Codex 3 (every search)", got)
	}
}
