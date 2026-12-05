package httpapi

import (
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/personas"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

func TestChatMessageSuggestedPromptsAndPersonaToggle(t *testing.T) {
	t.Parallel()
	e, _ := newAvatarEnv(t)
	ctx := t.Context()

	// Persona defaults to suggest_followups = true and toggles cleanly via PATCH.
	created := e.want("POST", "/personas", map[string]any{
		"name":  "Researcher",
		"tone":  "concise",
		"color": "#9b8cff",
	}, 201)
	if created["suggest_followups"] != true {
		t.Fatalf("expected suggest_followups=true by default, got %v", created["suggest_followups"])
	}
	pid := created["id"].(string)
	rev := int(created["revision"].(float64))

	updated := e.want("PATCH", "/personas/"+pid, map[string]any{
		"revision":          rev,
		"suggest_followups": false,
	}, 200)
	if updated["suggest_followups"] != false {
		t.Fatalf("expected suggest_followups=false after PATCH, got %v", updated["suggest_followups"])
	}

	// Messages render suggested_prompts only on assistant messages that have them.
	chat := e.newChat(nil)
	chatID := uuid.MustParse(chat["id"].(string))
	app := func(role string) store.AppendChatMessageRow {
		m, err := e.q.AppendChatMessage(ctx, store.AppendChatMessageParams{
			SessionID: chatID, Role: role, BodyMd: "ok", ContextRefs: []byte("[]"), Citations: []byte("[]"),
		})
		if err != nil {
			t.Fatal(err)
		}
		return m
	}
	app("user")
	withPrompts, plain := app("assistant"), app("assistant")

	raw := `[{"label":"Fix hash & add test","subtitle":"Trim SQL before sha256","prompt":"Patch schema_migrator.go to trim whitespace and add a test."}]`
	if err := e.q.SetChatMessageSuggestedPrompts(ctx, store.SetChatMessageSuggestedPromptsParams{
		ID: withPrompts.ID, SuggestedPrompts: []byte(raw),
	}); err != nil {
		t.Fatal(err)
	}

	list := e.want("GET", "/chats/"+chatID.String()+"/messages", nil, 200)["messages"].([]any)
	if len(list) != 3 {
		t.Fatalf("messages %v", list)
	}
	if _, ok := list[0].(map[string]any)["suggested_prompts"]; ok {
		t.Errorf("user message must not include suggested_prompts: %v", list[0])
	}
	if list[2].(map[string]any)["id"] != plain.ID.String() {
		t.Fatalf("unexpected order: %v", list)
	}
	if _, ok := list[2].(map[string]any)["suggested_prompts"]; ok {
		t.Errorf("assistant message without prompts must omit suggested_prompts: %v", list[2])
	}
	got, _ := list[1].(map[string]any)["suggested_prompts"].([]any)
	if len(got) != 1 {
		t.Fatalf("suggested_prompts = %v", list[1])
	}
	first := got[0].(map[string]any)
	if first["label"] != "Fix hash & add test" || first["subtitle"] != "Trim SQL before sha256" ||
		first["prompt"] != "Patch schema_migrator.go to trim whitespace and add a test." {
		t.Fatalf("unexpected prompt payload: %v", first)
	}

	// Proposing a persona with suggest_followups=false preserves that preference on approval.
	ws := e.me.WorkspaceID
	yes, no := true, false
	maker, err := (&personas.Service{Pool: e.pool}).Create(ctx, personas.Owner{WorkspaceID: ws, UserID: e.me.ID}, personas.NewInput{
		Name: "Maker", Personas: &yes,
	})
	if err != nil {
		t.Fatal(err)
	}
	propChat, err := e.runs.StartChat(ctx, ws, e.me.ID, runs.ChatInput{
		Project: "PAY", PersonaID: &maker.ID, Message: &runs.ChatMessageInput{Body: "propose a roleplay persona"},
	})
	if err != nil {
		t.Fatal(err)
	}
	propChat, _ = e.q.GetChatSession(ctx, store.GetChatSessionParams{ID: propChat.ID, WorkspaceID: ws})
	runID := *propChat.CurrentRunID
	if _, err := e.pool.Exec(ctx, "UPDATE runs SET state='running', harness='claude' WHERE id=$1", runID); err != nil {
		t.Fatal(err)
	}
	if _, err := e.pool.Exec(ctx, "UPDATE run_turns SET status='running', ended_at=NULL WHERE run_id=$1", runID); err != nil {
		t.Fatal(err)
	}
	prop, err := e.runs.ProposePersona(ctx, ws, runID, runs.PersonaProposalInput{
		Name: "Bard", Tone: "playful", Color: "#f2a97e", SuggestFollowups: &no,
	})
	if err != nil || prop.SuggestFollowups {
		t.Fatalf("propose = %+v err=%v", prop, err)
	}
	decided := e.want("POST", "/chats/"+propChat.ID.String()+"/persona-proposals/"+prop.ID.String(), map[string]any{
		"decision": "approve",
	}, 200)
	if decided["suggest_followups"] != false {
		t.Fatalf("proposal response suggest_followups = %v", decided["suggest_followups"])
	}
	approvedPersona := decided["persona"].(map[string]any)
	fetched := e.want("GET", "/personas/"+approvedPersona["id"].(string), nil, 200)
	if fetched["suggest_followups"] != false {
		t.Fatalf("approved persona suggest_followups = %v, want false", fetched["suggest_followups"])
	}
}
