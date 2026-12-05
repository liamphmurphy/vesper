package runner

import (
	"context"
	"encoding/json"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/harness"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

func TestFinishChatTurnExtractsSuggestedPromptsAndStripsOpening(t *testing.T) {
	t.Parallel()
	r, c, turn := completionTest(t)
	ctx := context.WithValue(context.Background(), executionKey{}, turn.ExecutionToken)
	res := harness.Result{
		Opening: "Checking it now.\n\n```followups\n- Bogus opening prompt\n```",
		Final:   "Found the bug.\n\n```followups\n- Fix & test | Trim SQL before sha256 | Patch schema_migrator.go and add a test.\n- Audit store | Scan raw SQL hashes | Check store/ for similar hashes.\n```",
	}
	r.finishChatTurn(ctx, c, turn, res, 0, nil, nil, chatTurnCode{}, chatImages{})

	chat, err := r.q().ChatSessionForRun(ctx, &c.run.ID)
	if err != nil {
		t.Fatal(err)
	}
	msgs, err := r.q().ListChatMessages(ctx, store.ListChatMessagesParams{SessionID: chat.ID, Limit: 10})
	if err != nil || len(msgs) != 2 {
		t.Fatalf("expected opening + reply, got %+v err=%v", msgs, err)
	}
	if msgs[0].BodyMd != "Checking it now." {
		t.Fatalf("opening should strip followups fence: %q", msgs[0].BodyMd)
	}
	if len(msgs[0].SuggestedPrompts) > 2 {
		t.Fatalf("opening must not store suggested_prompts: %s", string(msgs[0].SuggestedPrompts))
	}
	if msgs[1].BodyMd != "Found the bug." {
		t.Fatalf("reply should strip followups fence: %q", msgs[1].BodyMd)
	}
	var prompts []runs.SuggestedPrompt
	if err := json.Unmarshal(msgs[1].SuggestedPrompts, &prompts); err != nil || len(prompts) != 2 {
		t.Fatalf("expected 2 stored suggested prompts, got %s err=%v", string(msgs[1].SuggestedPrompts), err)
	}
	if prompts[0].Label != "Fix & test" || prompts[0].Subtitle != "Trim SQL before sha256" {
		t.Fatalf("unexpected first prompt: %+v", prompts[0])
	}
}

func TestFinishChatTurnSuppressesSuggestedPromptsWhenFollowupQueued(t *testing.T) {
	t.Parallel()
	r, c, turn := completionTest(t)
	ctx := context.WithValue(context.Background(), executionKey{}, turn.ExecutionToken)
	chat, err := r.q().ChatSessionForRun(ctx, &c.run.ID)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := r.q().AddChatFollowup(ctx, store.AddChatFollowupParams{
		SessionID: chat.ID,
		Body:      "Follow-up already queued by user",
	}); err != nil {
		t.Fatal(err)
	}
	res := harness.Result{
		Final: "First answer.\n\n```followups\n- Stale prompt | Should not stick | Do something else.\n```",
	}
	r.finishChatTurn(ctx, c, turn, res, 0, nil, nil, chatTurnCode{}, chatImages{})

	msgs, err := r.q().ListChatMessages(ctx, store.ListChatMessagesParams{SessionID: chat.ID, Limit: 10})
	if err != nil || len(msgs) < 1 {
		t.Fatalf("messages = %+v err=%v", msgs, err)
	}
	if msgs[0].BodyMd != "First answer." {
		t.Fatalf("reply body_md = %q", msgs[0].BodyMd)
	}
	if len(msgs[0].SuggestedPrompts) > 2 {
		t.Fatalf("queued follow-up started next turn, so intermediate reply must not keep suggested_prompts: %s", string(msgs[0].SuggestedPrompts))
	}
}
