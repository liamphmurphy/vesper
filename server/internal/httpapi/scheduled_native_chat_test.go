package httpapi

import (
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"strings"
	"testing"
	"time"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/store"
)

func TestScheduledPersistentRecurringThreadLifecycle(t *testing.T) {
	t.Parallel()
	e := newChatEnv(t)
	ctx := t.Context()

	// Create a personal Space with no backing project and attach a scheduled prompt task to it.
	spResp := e.want("POST", "/chat-spaces", map[string]any{"name": "Daily Ops", "color": "teal"}, http.StatusCreated)
	spaceID := spResp["id"].(string)

	created := e.want("POST", "/scheduled-tasks", map[string]any{
		"name":         "Morning Brief",
		"kind":         "prompt",
		"instructions": "Summarize overnight PRs and calendar events.",
		"space_id":     spaceID,
		"frequency":    "daily",
		"at_time":      "08:00",
		"timezone":     "America/Los_Angeles",
		"enabled":      true,
	}, http.StatusOK)

	taskID := created["id"].(string)
	chatID, _ := created["chat_id"].(string)
	if chatID == "" {
		t.Fatalf("expected persistent recurring chat_id on creation: %v", created)
	}
	if created["space_id"] != spaceID || created["space_name"] != "Daily Ops" {
		t.Fatalf("expected personal space attached: %v", created)
	}
	if created["fresh_chat_per_run"] != false || created["fresh_context_per_run"] != true {
		t.Fatalf("unexpected defaults: fresh_chat=%v fresh_ctx=%v", created["fresh_chat_per_run"], created["fresh_context_per_run"])
	}

	// GET /chats?scheduled=true&space=all lists the persistent recurring chat with embedded scheduled_task summary.
	listed := e.want("GET", "/chats?scheduled=true&space=all&persona_id=all", nil, http.StatusOK)
	chats := listed["chats"].([]any)
	if len(chats) != 1 {
		t.Fatalf("scheduled chats = %d, want 1 (%v)", len(chats), listed)
	}
	c0 := chats[0].(map[string]any)
	if c0["id"] != chatID {
		t.Fatalf("chat id = %v, want %s", c0["id"], chatID)
	}
	stSummary, ok := c0["scheduled_task"].(map[string]any)
	if !ok || stSummary["id"] != taskID || stSummary["is_persistent_thread"] != true {
		t.Fatalf("scheduled_task summary = %v", c0["scheduled_task"])
	}

	// Run #1: triggers cleanly inside the persistent chat with clean body_md (no internal Vesper prompt note).
	run1Resp := e.want("POST", "/scheduled-tasks/"+taskID+"/run", nil, http.StatusOK)
	runs1 := run1Resp["runs"].([]any)
	if len(runs1) != 1 {
		t.Fatalf("runs after run 1 = %v", runs1)
	}
	r1 := runs1[0].(map[string]any)
	trig1ID, _ := r1["trigger_message_id"].(string)
	if trig1ID == "" || r1["chat_id"] != chatID || r1["fresh_context"] != true {
		t.Fatalf("run 1 metadata = %v", r1)
	}
	if !strings.Contains(r1["href"].(string), "/chat/"+chatID+"?message="+trig1ID) {
		t.Fatalf("run 1 href = %v", r1["href"])
	}

	msgs1 := e.want("GET", "/chats/"+chatID+"/messages", nil, http.StatusOK)["messages"].([]any)
	if len(msgs1) != 1 {
		t.Fatalf("messages after run 1 trigger = %d, want 1", len(msgs1))
	}
	m1 := msgs1[0].(map[string]any)
	if m1["body_md"] != "Summarize overnight PRs and calendar events." {
		t.Fatalf("trigger body_md leaked boilerplate: %q", m1["body_md"])
	}
	if sr, ok := m1["scheduled_run"].(map[string]any); !ok || sr["id"] != r1["id"] {
		t.Fatalf("expected scheduled_run attached to trigger message: %v", m1)
	}

	// Capture run 1's harness segment run_id, finish run 1, and settle it.
	chatUUID := uuid.MustParse(chatID)
	chatRow, err := e.q.GetChatSession(ctx, store.GetChatSessionParams{ID: chatUUID, WorkspaceID: e.me.WorkspaceID})
	if err != nil || chatRow.CurrentRunID == nil {
		t.Fatalf("chatRow = %+v, %v", chatRow, err)
	}
	firstSegmentRunID := *chatRow.CurrentRunID
	if _, err := e.q.AppendChatMessage(ctx, store.AppendChatMessageParams{
		SessionID: chatUUID, Role: "assistant", BodyMd: "Day 1 brief: 2 PRs merged.", ContextRefs: []byte("[]"), Citations: []byte("[]"),
	}); err != nil {
		t.Fatal(err)
	}
	if err := e.q.FinishUnfinishedChatTurns(ctx, firstSegmentRunID); err != nil {
		t.Fatal(err)
	}
	if _, err := e.q.SetRunState(ctx, store.SetRunStateParams{ID: firstSegmentRunID, State: "waiting"}); err != nil {
		t.Fatal(err)
	}
	if _, err := e.q.SetChatRunState(ctx, store.SetChatRunStateParams{ID: chatUUID, CurrentRunID: &firstSegmentRunID, State: "idle"}); err != nil {
		t.Fatal(err)
	}
	if err := e.runs.SettleScheduled(ctx); err != nil {
		t.Fatal(err)
	}

	// Verify successful scheduled run lands in Inbox with needs_you = false and deep-links to trigger message.
	inbox := e.want("GET", "/inbox", nil, http.StatusOK)["items"].([]any)
	var foundDone map[string]any
	for _, raw := range inbox {
		it := raw.(map[string]any)
		if it["kind"] == "scheduled" && it["title"] == "Morning Brief" {
			foundDone = it
			break
		}
	}
	if foundDone == nil || foundDone["needs_you"] != false {
		t.Fatalf("expected calm Update inbox item for done run: %v", foundDone)
	}
	if foundDone["href"] != "/chat/"+chatID+"?message="+trig1ID {
		t.Fatalf("inbox href = %v, want /chat/%s?message=%s", foundDone["href"], chatID, trig1ID)
	}

	// User follows up in the persistent chat (making chat busy); in-flight collision must refuse a concurrent scheduled run!
	e.want("POST", "/chats/"+chatID+"/messages", map[string]any{"body": "Skip Dependabot PRs next time."}, http.StatusAccepted)
	e.want("POST", "/scheduled-tasks/"+taskID+"/run", nil, http.StatusConflict)

	// Finish the user's follow-up turn.
	if _, err := e.q.AppendChatMessage(ctx, store.AppendChatMessageParams{
		SessionID: chatUUID, Role: "assistant", BodyMd: "Got it, filtering Dependabot.", ContextRefs: []byte("[]"), Citations: []byte("[]"),
	}); err != nil {
		t.Fatal(err)
	}
	if err := e.q.FinishUnfinishedChatTurns(ctx, firstSegmentRunID); err != nil {
		t.Fatal(err)
	}
	if _, err := e.q.SetRunState(ctx, store.SetRunStateParams{ID: firstSegmentRunID, State: "waiting"}); err != nil {
		t.Fatal(err)
	}
	if _, err := e.q.SetChatRunState(ctx, store.SetChatRunStateParams{ID: chatUUID, CurrentRunID: &firstSegmentRunID, State: "idle"}); err != nil {
		t.Fatal(err)
	}

	// Run #2: fires into the SAME persistent chat on a FRESH harness segment without prior-day handoff!
	run2Resp := e.want("POST", "/scheduled-tasks/"+taskID+"/run", nil, http.StatusOK)
	runs2 := run2Resp["runs"].([]any)
	if len(runs2) != 2 {
		t.Fatalf("runs after run 2 = %d, want 2", len(runs2))
	}
	chatRow2, err := e.q.GetChatSession(ctx, store.GetChatSessionParams{ID: chatUUID, WorkspaceID: e.me.WorkspaceID})
	if err != nil || chatRow2.CurrentRunID == nil {
		t.Fatalf("chatRow2 = %+v, %v", chatRow2, err)
	}
	if *chatRow2.CurrentRunID == firstSegmentRunID {
		t.Fatalf("expected run 2 with fresh_context_per_run=true to start a new harness segment, still on %s", firstSegmentRunID)
	}
	prevSeg, err := e.q.GetRun(ctx, store.GetRunParams{ID: firstSegmentRunID, WorkspaceID: e.me.WorkspaceID})
	if err != nil || prevSeg.State != "completed" {
		t.Fatalf("expected previous segment to be completed, got %+v, %v", prevSeg, err)
	}
	// Verify run 2's turn prompt did NOT embed Day 1's handoff transcript.
	turns2, err := e.q.ListTurns(ctx, *chatRow2.CurrentRunID)
	if err != nil || len(turns2) != 1 {
		t.Fatalf("turns2 = %+v, %v", turns2, err)
	}
	if strings.Contains(turns2[0].InputMessage, "Day 1 brief") || strings.Contains(turns2[0].InputMessage, "Dependabot") {
		t.Fatalf("fresh_context run leaked prior day's transcript into turn prompt: %q", turns2[0].InputMessage)
	}

	// Simulate run 2 failing -> failed scheduled run MUST elevate to needs_you = true in Inbox and Bootstrap!
	if _, err := e.q.SetChatRunState(ctx, store.SetChatRunStateParams{ID: chatUUID, CurrentRunID: chatRow2.CurrentRunID, State: "failed"}); err != nil {
		t.Fatal(err)
	}
	if err := e.runs.SettleScheduled(ctx); err != nil {
		t.Fatal(err)
	}
	inbox2 := e.want("GET", "/inbox", nil, http.StatusOK)["items"].([]any)
	var foundFailed map[string]any
	for _, raw := range inbox2 {
		it := raw.(map[string]any)
		if it["kind"] == "scheduled" && strings.HasPrefix(it["summary"].(string), "Failed: ") {
			foundFailed = it
			break
		}
	}
	if foundFailed == nil || foundFailed["needs_you"] != true {
		t.Fatalf("expected failed scheduled run to have needs_you=true: %v", foundFailed)
	}
}

func TestScheduledAttachExistingChatAndFreshChatAutoPromote(t *testing.T) {
	t.Parallel()
	e := newChatEnv(t)
	ctx := t.Context()

	// 1. Convert an existing chat into a persistent scheduled thread via chat_id.
	existing := e.newChat(map[string]any{"title": "Weekly Metrics"})
	existingID := existing["id"].(string)

	attached := e.want("POST", "/scheduled-tasks", map[string]any{
		"name":         "Weekly Metrics",
		"kind":         "prompt",
		"instructions": "Pull weekly KPIs.",
		"chat_id":      existingID,
		"frequency":    "weekly",
		"weekdays":     []int{1},
		"at_time":      "09:00",
		"timezone":     "UTC",
		"enabled":      true,
	}, http.StatusOK)
	if attached["chat_id"] != existingID {
		t.Fatalf("attached chat_id = %v, want %s", attached["chat_id"], existingID)
	}
	// Attaching a second schedule to the same chat conflicts (409).
	e.want("POST", "/scheduled-tasks", map[string]any{
		"name":         "Duplicate",
		"kind":         "prompt",
		"instructions": "Duplicate.",
		"chat_id":      existingID,
		"frequency":    "daily",
		"at_time":      "09:00",
		"timezone":     "UTC",
		"enabled":      true,
	}, http.StatusConflict)

	// 2. Opt-in fresh_chat_per_run creates a hidden per-run chat, and replying promotes it (hidden=false).
	perRun := e.want("POST", "/scheduled-tasks", map[string]any{
		"name":               "Isolated Audit",
		"kind":               "prompt",
		"instructions":       "Audit dependencies.",
		"frequency":          "daily",
		"at_time":            "03:00",
		"timezone":           "UTC",
		"enabled":            true,
		"fresh_chat_per_run": true,
	}, http.StatusOK)
	if perRun["chat_id"] != nil {
		t.Fatalf("fresh_chat_per_run task should not eagerly attach chat_id: %v", perRun)
	}
	ran := e.want("POST", "/scheduled-tasks/"+perRun["id"].(string)+"/run", nil, http.StatusOK)
	runChatID := ran["runs"].([]any)[0].(map[string]any)["chat_id"].(string)
	runChatUUID := uuid.MustParse(runChatID)
	chatRow, err := e.q.GetChatSession(ctx, store.GetChatSessionParams{ID: runChatUUID, WorkspaceID: e.me.WorkspaceID})
	if err != nil || !chatRow.Hidden {
		t.Fatalf("expected fresh_chat_per_run chat to start hidden, got %+v, %v", chatRow, err)
	}
	// Set idle so user can reply; replying must unhide it!
	if err := e.q.FinishUnfinishedChatTurns(ctx, *chatRow.CurrentRunID); err != nil {
		t.Fatal(err)
	}
	if _, err := e.q.SetRunState(ctx, store.SetRunStateParams{ID: *chatRow.CurrentRunID, State: "waiting"}); err != nil {
		t.Fatal(err)
	}
	if _, err := e.q.SetChatRunState(ctx, store.SetChatRunStateParams{ID: runChatUUID, CurrentRunID: chatRow.CurrentRunID, State: "idle"}); err != nil {
		t.Fatal(err)
	}
	e.want("POST", "/chats/"+runChatID+"/messages", map[string]any{"body": "Tell me more about item 2."}, http.StatusAccepted)
	promoted, err := e.q.GetChatSession(ctx, store.GetChatSessionParams{ID: runChatUUID, WorkspaceID: e.me.WorkspaceID})
	if err != nil || promoted.Hidden {
		t.Fatalf("expected replying to hidden scheduled chat to unhide it, got hidden=%v err=%v", promoted.Hidden, err)
	}
}

func TestScheduledRealtimeTriggerEmitsScheduledUpdated(t *testing.T) {
	t.Parallel()
	e := newChatEnv(t)
	ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
	defer cancel()

	conn, err := e.pool.Acquire(ctx)
	if err != nil {
		t.Fatal(err)
	}
	defer func() {
		_ = conn.Conn().Close(context.Background())
		conn.Release()
	}()
	if _, err := conn.Exec(ctx, "LISTEN vesper_changes"); err != nil {
		t.Fatal(err)
	}

	// Zero-row update must stay completely silent.
	if _, err := e.pool.Exec(ctx, "UPDATE scheduled_tasks SET enabled = enabled WHERE false"); err != nil {
		t.Fatal(err)
	}
	quietCtx, quietCancel := context.WithTimeout(ctx, 150*time.Millisecond)
	if n, err := conn.Conn().WaitForNotification(quietCtx); !errors.Is(err, context.DeadlineExceeded) {
		quietCancel()
		t.Fatalf("0-row update emitted notification: (%q, %q) err=%v", n.Channel, n.Payload, err)
	}
	quietCancel()

	// Creating a scheduled task must emit scheduled.updated on vesper_changes.
	created := e.want("POST", "/scheduled-tasks", map[string]any{
		"name":         "Realtime Check",
		"kind":         "prompt",
		"instructions": "Ping.",
		"frequency":    "daily",
		"at_time":      "08:00",
		"timezone":     "UTC",
		"enabled":      true,
	}, http.StatusOK)
	taskID := created["id"].(string)

	deadline := time.Now().Add(3 * time.Second)
	var sawScheduled bool
	for time.Now().Before(deadline) {
		wctx, wcancel := context.WithDeadline(ctx, deadline)
		n, err := conn.Conn().WaitForNotification(wctx)
		wcancel()
		if err != nil {
			break
		}
		var payload struct {
			Type string   `json:"type"`
			IDs  []string `json:"ids"`
		}
		if json.Unmarshal([]byte(n.Payload), &payload) == nil && payload.Type == "scheduled.updated" {
			for _, id := range payload.IDs {
				if id == taskID {
					sawScheduled = true
					break
				}
			}
			if sawScheduled {
				break
			}
		}
	}
	if !sawScheduled {
		t.Fatalf("did not receive scheduled.updated notification for task %s", taskID)
	}
}
