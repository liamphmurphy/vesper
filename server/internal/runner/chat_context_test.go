package runner_test

import (
	"errors"
	"os"
	"path/filepath"
	"regexp"
	"strings"
	"testing"

	"github.com/google/uuid"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

// Context refs attached to a message are delivered as generated-name files
// under .vesper-run/context/ for that turn and listed in the turn's prompt.
func TestChatContextRefsAreDeliveredPerTurn(t *testing.T) {
	t.Parallel()
	e := setup(t)
	e.setenv("FAKE_HARNESS_MODE", "chat")
	var art, art2 uuid.UUID
	var title, body, body2 string
	if err := e.pool.QueryRow(e.ctx, `SELECT a.id, a.title, v.body_md FROM artifacts a JOIN artifact_versions v ON v.id=a.current_version_id
		WHERE v.body_md IS NOT NULL AND a.type<>'note' ORDER BY a.id LIMIT 1`).Scan(&art, &title, &body); err != nil {
		t.Fatal(err)
	}
	if err := e.pool.QueryRow(e.ctx, `SELECT a.id, v.body_md FROM artifacts a JOIN artifact_versions v ON v.id=a.current_version_id
		WHERE v.body_md IS NOT NULL AND a.type<>'note' AND a.id<>$1 ORDER BY a.id LIMIT 1`, art).Scan(&art2, &body2); err != nil {
		t.Fatal(err)
	}

	// An unknown ref is a 422 naming it, and nothing is queued.
	missing := uuid.New()
	_, err := e.runs.StartChat(e.ctx, e.ws, e.me.ID, runs.ChatInput{Message: &runs.ChatMessageInput{Body: "hi", ContextRefs: []runs.ChatContextRef{{Kind: "artifact", ID: &missing}}}})
	var ve *apperr.ValidationError
	if !errors.As(err, &ve) || ve.Field != "context_refs" || !strings.Contains(ve.Msg, missing.String()) {
		t.Fatalf("unknown ref: %v", err)
	}
	var n int
	_ = e.pool.QueryRow(e.ctx, "SELECT count(*) FROM chat_sessions").Scan(&n)
	if n != 0 {
		t.Fatalf("%d chats were created by a rejected start", n)
	}

	chat, err := e.runs.StartChat(e.ctx, e.ws, e.me.ID, runs.ChatInput{Message: &runs.ChatMessageInput{Body: "Summarise these", ContextRefs: []runs.ChatContextRef{{Kind: "artifact", ID: &art}, {Kind: "artifact", ID: &art2}}}})
	if err != nil {
		t.Fatal(err)
	}
	e.until("first reply", func() bool { return e.chat(chat.ID).State == "idle" })
	run := e.chatRun(chat.ID)
	root := e.runner.Backend.WorkspaceDir(run.ID.String())
	msgs, err := e.q.ListChatMessages(e.ctx, store.ListChatMessagesParams{SessionID: chat.ID, Limit: 20})
	if err != nil || len(msgs) != 2 {
		t.Fatalf("messages %+v %v", msgs, err)
	}
	reply := msgs[1].BodyMd // the fake harness echoes the prompt it received
	name := regexp.MustCompile(`^chat-turn-\d+-ref-\d+\.md$`)
	for i, want := range []string{body, body2} {
		file := ".vesper-run/context/chat-turn-1-ref-" + string(rune('1'+i)) + ".md"
		if !strings.Contains(reply, file) || !name.MatchString(filepath.Base(file)) {
			t.Fatalf("prompt does not list %s:\n%s", file, reply)
		}
		got, err := os.ReadFile(filepath.Join(root, file))
		if err != nil || !strings.Contains(string(got), want) {
			t.Fatalf("%s: %v\n%s", file, err, got)
		}
	}
	if !strings.Contains(reply, "Summarise these") || strings.Contains(reply, "no longer available") {
		t.Fatalf("prompt %s", reply)
	}

	// The next message has no refs: no ref list, and the earlier turn's files stay.
	if _, err := e.runs.PostChatMessage(e.ctx, e.ws, e.me.ID, chat.ID, runs.ChatMessageInput{Body: "And now?"}); err != nil {
		t.Fatal(err)
	}
	e.until("second reply", func() bool { return e.chat(chat.ID).State == "idle" })
	msgs, _ = e.q.ListChatMessages(e.ctx, store.ListChatMessagesParams{SessionID: chat.ID, Limit: 20})
	if second := msgs[3].BodyMd; strings.Contains(second, "attached these references") || strings.Contains(second, "chat-turn-2-ref") {
		t.Fatalf("second prompt lists refs: %s", second)
	}
	if _, err = e.runs.PostChatMessage(e.ctx, e.ws, e.me.ID, chat.ID, runs.ChatMessageInput{Body: "again", ContextRefs: []runs.ChatContextRef{{Kind: "artifact", ID: &art2}}}); err != nil {
		t.Fatalf("second artifact ref: %v", err)
	}
	e.until("third reply", func() bool { return e.chat(chat.ID).State == "idle" })
	msgs, _ = e.q.ListChatMessages(e.ctx, store.ListChatMessagesParams{SessionID: chat.ID, Limit: 20})
	third := msgs[5].BodyMd
	file := ".vesper-run/context/chat-turn-3-ref-1.md"
	if !strings.Contains(third, file) || strings.Contains(third, "no longer available") {
		t.Fatalf("third prompt: %s", third)
	}
	if got, err := os.ReadFile(filepath.Join(root, file)); err != nil || !strings.Contains(string(got), body2) {
		t.Fatalf("%s: %v\n%s", file, err, got)
	}
}
