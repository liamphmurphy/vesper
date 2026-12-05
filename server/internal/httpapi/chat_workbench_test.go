package httpapi

import (
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/store"
)

func TestChatWorkbenchLineSteerLifecycleAndVisualCaptures(t *testing.T) {
	t.Parallel()
	e, s3 := newAvatarEnv(t)
	ctx := t.Context()

	chat := e.newChat(nil)
	chatID := uuid.MustParse(chat["id"].(string))

	// Put the chat into a running state with a live run so mid-turn steering is allowed.
	sendRes := e.want("POST", "/chats/"+chatID.String()+"/messages", map[string]any{"body": "fix microvm race"}, 202)
	if sendRes["message"].(map[string]any)["id"] == "" {
		t.Fatal("expected user message id")
	}

	// Queue an anchored mid-turn line steer.
	steerRes := e.want("POST", "/chats/"+chatID.String()+"/steer", map[string]any{
		"body":            "Zero out vm.leaseOwner before Broadcast",
		"file_path":       "server/internal/runner/microvm_pool.go",
		"line_number":     148,
		"end_line_number": 150,
		"hunk_context":    "+ p.cond.Broadcast()",
	}, 201)
	steerID := steerRes["id"].(string)
	if steerRes["file_path"] != "server/internal/runner/microvm_pool.go" {
		t.Fatalf("file_path = %v", steerRes["file_path"])
	}
	if int(steerRes["line_number"].(float64)) != 148 || int(steerRes["end_line_number"].(float64)) != 150 {
		t.Fatalf("line range = %v..%v", steerRes["line_number"], steerRes["end_line_number"])
	}
	if steerRes["state"] != "pending" {
		t.Fatalf("state = %v", steerRes["state"])
	}

	// Invalid traversal anchor is rejected with 422.
	if code, _ := e.do("POST", "/chats/"+chatID.String()+"/steer", map[string]any{
		"body":        "bad",
		"file_path":   "../../etc/passwd",
		"line_number": 1,
	}); code != 422 {
		t.Fatalf("traversal status = %d, want 422", code)
	}

	// ListChatSteers surfaces the queued anchored steer.
	listed := e.want("GET", "/chats/"+chatID.String()+"/steers", nil, 200)["steers"].([]any)
	if len(listed) != 1 {
		t.Fatalf("steers len = %d, want 1", len(listed))
	}
	if listed[0].(map[string]any)["id"] != steerID {
		t.Fatalf("listed[0] = %v", listed[0])
	}

	// Withdrawing a pending steer removes both the steer row and its uncommitted user message.
	if code, _ := e.do("DELETE", "/chats/"+chatID.String()+"/steers/"+steerID, nil); code != 204 {
		t.Fatalf("delete pending steer = %d, want 204", code)
	}
	listedAfter := e.want("GET", "/chats/"+chatID.String()+"/steers", nil, 200)["steers"].([]any)
	if len(listedAfter) != 0 {
		t.Fatalf("steers after delete = %d, want 0", len(listedAfter))
	}

	// Queue a second steer, mark it delivered, and verify deletion is refused with 409.
	steer2 := e.want("POST", "/chats/"+chatID.String()+"/steer", map[string]any{
		"body":        "Add regression test",
		"file_path":   "server/internal/runner/microvm_pool_test.go",
		"line_number": 42,
	}, 201)
	steer2ID := uuid.MustParse(steer2["id"].(string))
	if err := e.q.MarkChatSteerState(ctx, store.MarkChatSteerStateParams{ID: steer2ID, State: "delivered"}); err != nil {
		t.Fatal(err)
	}
	if code, _ := e.do("DELETE", "/chats/"+chatID.String()+"/steers/"+steer2ID.String(), nil); code != 409 {
		t.Fatalf("delete delivered steer = %d, want 409", code)
	}

	// Visual captures aggregates both chat image attachments and saved image library items for the chat.
	reply, err := e.q.AppendChatMessage(ctx, store.AppendChatMessageParams{
		SessionID: chatID, Role: "assistant", BodyMd: "Captured before and after",
		ContextRefs: []byte("[]"), Citations: []byte("[]"),
	})
	if err != nil {
		t.Fatal(err)
	}
	png := []byte("\x89PNG\r\n\x1a\nfake")
	attKey := "chat-attachments/" + uuid.NewString()
	s3.put(avatarBucket+"/"+attKey, png, "image/png")
	if _, err := e.q.CreateGeneratedChatAttachment(ctx, store.CreateGeneratedChatAttachmentParams{
		WorkspaceID: e.me.WorkspaceID, UserID: e.me.ID, MessageID: &reply.ID,
		Filename: "before.png", ContentType: "image/png", SizeBytes: int64(len(png)), BlobKey: attKey,
	}); err != nil {
		t.Fatal(err)
	}
	libKey := "library/" + uuid.NewString()
	s3.put(avatarBucket+"/"+libKey, png, "image/png")
	if _, err := e.q.CreateLibraryItem(ctx, store.CreateLibraryItemParams{
		WorkspaceID: e.me.WorkspaceID, UserID: e.me.ID, Kind: "file", Title: "after.png",
		Filename: "after.png", ContentType: "image/png", SizeBytes: int64(len(png)), BlobKey: libKey,
		ChatID: &chatID, MessageID: &reply.ID,
	}); err != nil {
		t.Fatal(err)
	}

	vis := e.want("GET", "/chats/"+chatID.String()+"/visual-captures", nil, 200)["captures"].([]any)
	if len(vis) != 2 {
		t.Fatalf("visual captures len = %d, want 2 (%v)", len(vis), vis)
	}
}
