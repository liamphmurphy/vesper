package httpapi

import (
	"bytes"
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/mail"
	"github.com/liamphmurphy/vesper/server/internal/pageview"
	"github.com/liamphmurphy/vesper/server/internal/personas"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
	"github.com/liamphmurphy/vesper/server/internal/tracker"
	"github.com/liamphmurphy/vesper/server/internal/wiki"
)

func TestMissionPendingPushRequestsAndKnowledgeReviews(t *testing.T) {
	t.Parallel()
	pool := testdb.New(t)
	ctx := context.Background()
	q := store.New(pool)
	arts := &artifacts.Service{Pool: pool}
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: true, Artifacts: arts}); err != nil {
		t.Fatal(err)
	}
	me, err := q.GetLocalUser(ctx)
	if err != nil {
		t.Fatal(err)
	}
	ws := me.WorkspaceID
	tr := &tracker.Service{Pool: pool}
	rs := &runs.Service{Pool: pool, Tracker: tr, Artifacts: arts}
	wk := &wiki.Service{Pool: pool, Artifacts: arts}
	handler := (&Server{
		AnonymousAPI: true,
		Pool:         pool,
		Q:            q,
		Tracker:      tr,
		Runs:         rs,
		Artifacts:    arts,
		Wiki:         wk,
	}).Handler()

	// Create a chat (not in any Space) with one pending and one declined push request.
	code := true
	p, err := (&personas.Service{Pool: pool}).Create(ctx, personas.Owner{WorkspaceID: ws, UserID: me.ID}, personas.NewInput{Name: "MissionCoder", Code: &code})
	if err != nil {
		t.Fatal(err)
	}
	chat, err := rs.StartChat(ctx, ws, me.ID, runs.ChatInput{
		PersonaID: &p.ID,
		Message:   &runs.ChatMessageInput{Body: "ship the mission control cockpit"},
	})
	if err != nil {
		t.Fatal(err)
	}
	pendingPR, err := q.CreatePushRequest(ctx, store.CreatePushRequestParams{
		WorkspaceID: ws,
		UserID:      me.ID,
		ChatID:      chat.ID,
		PersonaID:   &p.ID,
		AgentID:     chat.AgentID,
		RepoUrl:     "https://github.com/acme/mission.git",
		Branch:      "feat/cockpit",
		Title:       "Add Mission Control cockpit",
		Body:        "Unified cross-space cockpit.",
		Draft:       false,
	})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := q.SetPushRequestStaged(ctx, store.SetPushRequestStagedParams{
		ID:         pendingPR.ID,
		BaseBranch: ptr("main"),
		BaseSha:    ptr("abc1234"),
		HeadSha:    ptr("def5678"),
		StagingRef: ptr("refs/vesper/staged/1"),
		Commits:    json.RawMessage(`[{"sha":"def5678","subject":"Add cockpit"}]`),
		Files:      json.RawMessage(`[{"path":"cockpit.swift","status":"added","added":42,"removed":0}]`),
	}); err != nil {
		t.Fatal(err)
	}
	declinedPR, err := q.CreatePushRequest(ctx, store.CreatePushRequestParams{
		WorkspaceID: ws,
		UserID:      me.ID,
		ChatID:      chat.ID,
		PersonaID:   &p.ID,
		AgentID:     chat.AgentID,
		RepoUrl:     "https://github.com/acme/mission.git",
		Branch:      "feat/old",
		Title:       "Old branch",
		Body:        "",
		Draft:       false,
	})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := q.SetPushRequestStaged(ctx, store.SetPushRequestStagedParams{
		ID:         declinedPR.ID,
		BaseBranch: ptr("main"),
		BaseSha:    ptr("abc1234"),
		HeadSha:    ptr("def9999"),
		StagingRef: ptr("refs/vesper/staged/2"),
		Commits:    json.RawMessage(`[]`),
		Files:      json.RawMessage(`[]`),
	}); err != nil {
		t.Fatal(err)
	}
	if _, err := q.DeclinePushRequest(ctx, store.DeclinePushRequestParams{
		ID:          declinedPR.ID,
		WorkspaceID: ws,
		UserID:      me.ID,
	}); err != nil {
		t.Fatal(err)
	}

	// GET /api/v1/mission/push-requests should return only the pending push request with chat metadata.
	req := httptest.NewRequest(http.MethodGet, "/api/v1/mission/push-requests", nil)
	rec := httptest.NewRecorder()
	handler.ServeHTTP(rec, req)
	if rec.Code != http.StatusOK {
		t.Fatalf("mission push-requests status=%d body=%s", rec.Code, rec.Body.String())
	}
	var pushResp struct {
		Requests []struct {
			ID        uuid.UUID `json:"id"`
			ChatID    uuid.UUID `json:"chat_id"`
			ChatTitle string    `json:"chat_title"`
			Branch    string    `json:"branch"`
			State     string    `json:"state"`
		} `json:"requests"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &pushResp); err != nil {
		t.Fatalf("decode push-requests: %v", err)
	}
	if len(pushResp.Requests) != 1 {
		t.Fatalf("expected 1 open push request, got %d (%s)", len(pushResp.Requests), rec.Body.String())
	}
	if pushResp.Requests[0].ID != pendingPR.ID || pushResp.Requests[0].ChatID != chat.ID || pushResp.Requests[0].Branch != "feat/cockpit" {
		t.Fatalf("unexpected push request item: %+v", pushResp.Requests[0])
	}

	// Create a Knowledge page and attach a suggested agent review version.
	title := "Runbook"
	saved, err := wk.SaveAsUser(ctx, ws, me.ID, wiki.Save{
		Title:    &title,
		Path:     "Ops/Runbook",
		Body:     "Initial deployment checklist.",
		Audience: "private",
		Mode:     wiki.ModeCreate,
	})
	if err != nil {
		t.Fatal(err)
	}
	ag, err := q.GetAgent(ctx, store.GetAgentParams{ID: chat.AgentID, WorkspaceID: ws})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := wk.AgentWrite(
		pageview.Person(ctx, me.ID),
		ag,
		map[string]agentdef.Mode{"wiki:write": agentdef.Allowed},
		wiki.Save{
			Path:            "Ops/Runbook",
			Body:            "Updated deployment checklist.",
			Note:            "Refresh checklist",
			ForceSuggestion: true,
		},
	); err != nil {
		t.Fatal(err)
	}

	// GET /api/v1/knowledge/reviews should surface the pending review.
	kReq := httptest.NewRequest(http.MethodGet, "/api/v1/knowledge/reviews", nil)
	kRec := httptest.NewRecorder()
	handler.ServeHTTP(kRec, kReq)
	if kRec.Code != http.StatusOK {
		t.Fatalf("knowledge reviews status=%d body=%s", kRec.Code, kRec.Body.String())
	}
	var revResp struct {
		Reviews []struct {
			ID        uuid.UUID `json:"id"`
			PageID    uuid.UUID `json:"page_id"`
			PageTitle string    `json:"page_title"`
			PagePath  string    `json:"page_path"`
			Audience  string    `json:"audience"`
			State     string    `json:"state"`
			Note      string    `json:"note"`
		} `json:"reviews"`
	}
	if err := json.Unmarshal(kRec.Body.Bytes(), &revResp); err != nil {
		t.Fatalf("decode knowledge reviews: %v", err)
	}
	foundRunbook := false
	for _, rev := range revResp.Reviews {
		if rev.Audience == "agent" {
			t.Fatalf("expected agent-audience scratchpads to be excluded, got %+v", rev)
		}
		if rev.PageID == saved.Note.ID && rev.PagePath == "Ops/Runbook" && rev.State == "suggested" {
			foundRunbook = true
		}
	}
	if !foundRunbook {
		t.Fatalf("expected pending review for Ops/Runbook, got %+v", revResp.Reviews)
	}
}

func TestMissionClearQueueAndMCPTools(t *testing.T) {
	t.Parallel()
	pool := testdb.New(t)
	ctx := context.Background()
	q := store.New(pool)
	arts := &artifacts.Service{Pool: pool}
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: true, Artifacts: arts}); err != nil {
		t.Fatal(err)
	}
	me, err := q.GetLocalUser(ctx)
	if err != nil {
		t.Fatal(err)
	}
	ws := me.WorkspaceID
	tr := &tracker.Service{Pool: pool}
	rs := &runs.Service{Pool: pool, Tracker: tr, Artifacts: arts}
	wk := &wiki.Service{Pool: pool, Artifacts: arts}
	ml := &mail.Service{Pool: pool, Q: q}
	srv := &Server{
		AnonymousAPI: true,
		Pool:         pool,
		Q:            q,
		Tracker:      tr,
		Runs:         rs,
		Artifacts:    arts,
		Wiki:         wk,
		Mail:         ml,
	}
	handler := srv.Handler()

	// 1. Create a chat with one pending push request and one staging push request.
	code := true
	p, err := (&personas.Service{Pool: pool}).Create(ctx, personas.Owner{WorkspaceID: ws, UserID: me.ID}, personas.NewInput{Name: "MissionCleaner", Code: &code})
	if err != nil {
		t.Fatal(err)
	}
	chat, err := rs.StartChat(ctx, ws, me.ID, runs.ChatInput{
		PersonaID: &p.ID,
		Message:   &runs.ChatMessageInput{Body: "prepare mission queue items"},
	})
	if err != nil {
		t.Fatal(err)
	}
	pendingPR, err := q.CreatePushRequest(ctx, store.CreatePushRequestParams{
		WorkspaceID: ws, UserID: me.ID, ChatID: chat.ID, PersonaID: &p.ID, AgentID: chat.AgentID,
		RepoUrl: "https://github.com/acme/mission.git", Branch: "feat/pending", Title: "Pending PR",
	})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := q.SetPushRequestStaged(ctx, store.SetPushRequestStagedParams{
		ID: pendingPR.ID, BaseBranch: ptr("main"), BaseSha: ptr("aaa"), HeadSha: ptr("bbb"),
		StagingRef: ptr("refs/vesper/staged/pending"), Commits: json.RawMessage(`[]`), Files: json.RawMessage(`[]`),
	}); err != nil {
		t.Fatal(err)
	}
	// Staging push request must NOT be declined by Clear All.
	stagingPR, err := q.CreatePushRequest(ctx, store.CreatePushRequestParams{
		WorkspaceID: ws, UserID: me.ID, ChatID: chat.ID, PersonaID: &p.ID, AgentID: chat.AgentID,
		RepoUrl: "https://github.com/acme/mission.git", Branch: "feat/staging", Title: "Staging PR",
	})
	if err != nil {
		t.Fatal(err)
	}

	// 2. Create two Knowledge pages:
	//    - One with a suggested edit (unapplied -> clearing rejects suggestion, keeping original body)
	//    - One with a direct published edit waiting for review (applied -> clearing acknowledges review, keeping published body)
	ag, err := q.GetAgent(ctx, store.GetAgentParams{ID: chat.AgentID, WorkspaceID: ws})
	if err != nil {
		t.Fatal(err)
	}
	suggTitle := "Suggestion Doc"
	suggPage, err := wk.SaveAsUser(ctx, ws, me.ID, wiki.Save{
		Title: &suggTitle, Path: "Ops/SuggestionDoc", Body: "Original body.", Audience: "private", Mode: wiki.ModeCreate,
	})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := wk.AgentWrite(pageview.Person(ctx, me.ID), ag, map[string]agentdef.Mode{"wiki:write": agentdef.Allowed}, wiki.Save{
		Path: "Ops/SuggestionDoc", Body: "Unreviewed replacement.", Note: "Suggested change", ForceSuggestion: true,
	}); err != nil {
		t.Fatal(err)
	}

	// Issue a chat run token for calling persona MCP tools through the HTTP boundary.
	chat, err = q.GetChatSession(ctx, store.GetChatSessionParams{ID: chat.ID, WorkspaceID: ws})
	if err != nil || chat.CurrentRunID == nil {
		t.Fatalf("chat run: %v", err)
	}
	chatRunID := chat.CurrentRunID
	if _, err := q.SetRunState(ctx, store.SetRunStateParams{ID: *chatRunID, State: "running"}); err != nil {
		t.Fatal(err)
	}
	tok, _, err := agents.IssueToken(ctx, q, chat.AgentID, "run", "mcp-test", chatRunID, nil, nil)
	if err != nil {
		t.Fatal(err)
	}
	callTool := func(name string, payload any) map[string]any {
		t.Helper()
		raw, err := json.Marshal(payload)
		if err != nil {
			t.Fatal(err)
		}
		r := httptest.NewRequest(http.MethodPost, "/api/v1/agent/tools/"+name, bytes.NewReader(raw))
		r.Header.Set("Authorization", "Bearer "+tok)
		r.Header.Set("Content-Type", "application/json")
		w := httptest.NewRecorder()
		handler.ServeHTTP(w, r)
		if w.Code != http.StatusOK {
			t.Fatalf("%s MCP tool status=%d body=%s", name, w.Code, w.Body.String())
		}
		var out map[string]any
		_ = json.Unmarshal(w.Body.Bytes(), &out)
		return out
	}
	getKnowledgeBody := func(pageID uuid.UUID) string {
		t.Helper()
		r := httptest.NewRequest(http.MethodGet, "/api/v1/knowledge/pages/"+pageID.String(), nil)
		w := httptest.NewRecorder()
		handler.ServeHTTP(w, r)
		if w.Code != http.StatusOK {
			t.Fatalf("get knowledge page %s status=%d body=%s", pageID, w.Code, w.Body.String())
		}
		var out map[string]any
		if err := json.Unmarshal(w.Body.Bytes(), &out); err != nil {
			t.Fatal(err)
		}
		body, _ := out["body_md"].(string)
		return body
	}

	directTitle := "Direct Doc"
	directPage, err := wk.SaveAsUser(ctx, ws, me.ID, wiki.Save{
		Title: &directTitle, Path: "Ops/DirectDoc", Body: "Direct before.", Audience: "private", Mode: wiki.ModeCreate,
	})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := q.SetPageControls(ctx, store.SetPageControlsParams{ID: directPage.Note.ID, WorkspaceID: ws, Viewer: &me.ID, Direct: true, Paused: false}); err != nil {
		t.Fatal(err)
	}
	patchOut := callTool("patch_page", map[string]any{
		"ref":          directPage.Note.ID.String(),
		"base_version": directPage.Note.CurrentVersionID.String(),
		"changes": []any{
			map[string]any{"before": "Direct before.", "after": "Direct after.", "why": "Update line"},
		},
	})
	if patchOut["state"] != "published" {
		t.Fatalf("expected direct patch state=published, got %v", patchOut)
	}

	// 3. Create a Mail Butler account + two triage log entries.
	acct, err := q.UpsertMailAccount(ctx, store.UpsertMailAccountParams{
		WorkspaceID: ws, UserID: me.ID, Email: "test@icloud.com", PasswordCiphertext: []byte("enc"), PasswordNonce: []byte("nonce"),
		ImapHost: "imap.mail.me.com", ImapPort: 993,
		CarddavUrl: "https://contacts.icloud.com", Enabled: true, DryRun: false, DefaultFolder: "Archive",
		AllowedFolders: []string{"Archive", "Notifications"}, PollIntervalSeconds: 300,
	})
	if err != nil {
		t.Fatal(err)
	}
	log1, err := q.CreateMailTriageLog(ctx, store.CreateMailTriageLogParams{
		AccountID: acct.ID, ImapUid: 10, FromEmail: "news@example.com", Subject: "Weekly Digest",
		SourceFolder: "INBOX", Action: "move", TargetFolder: "Notifications", Tier: "llm", Reason: "Newsletter",
	})
	if err != nil {
		t.Fatal(err)
	}
	log2, err := q.CreateMailTriageLog(ctx, store.CreateMailTriageLogParams{
		AccountID: acct.ID, ImapUid: 11, FromEmail: "friend@example.com", Subject: "Lunch?",
		SourceFolder: "INBOX", Action: "keep", TargetFolder: "", Tier: "contact", Reason: "Known contact",
	})
	if err != nil {
		t.Fatal(err)
	}

	// Clear only log1 via POST /api/v1/mail/triage-log/clear, then restore it.
	clearMailBody, _ := json.Marshal(map[string]any{"ids": []string{log1.ID.String()}})
	req := httptest.NewRequest(http.MethodPost, "/api/v1/mail/triage-log/clear", bytes.NewReader(clearMailBody))
	req.Header.Set("Content-Type", "application/json")
	rec := httptest.NewRecorder()
	handler.ServeHTTP(rec, req)
	if rec.Code != http.StatusOK {
		t.Fatalf("clear mail triage log status=%d body=%s", rec.Code, rec.Body.String())
	}
	remainingLogs, err := ml.ListTriageLog(ctx, ws, me.ID, 50)
	if err != nil {
		t.Fatal(err)
	}
	if len(remainingLogs) != 1 || remainingLogs[0].ID != log2.ID {
		t.Fatalf("expected only log2 remaining after targeted clear, got %+v", remainingLogs)
	}
	restoreReq := httptest.NewRequest(http.MethodPost, "/api/v1/mail/triage-log/restore", bytes.NewReader(clearMailBody))
	restoreReq.Header.Set("Content-Type", "application/json")
	restoreRec := httptest.NewRecorder()
	handler.ServeHTTP(restoreRec, restoreReq)
	if restoreRec.Code != http.StatusNoContent {
		t.Fatalf("restore mail triage log status=%d body=%s", restoreRec.Code, restoreRec.Body.String())
	}
	restoredLogs, err := ml.ListTriageLog(ctx, ws, me.ID, 50)
	if err != nil || len(restoredLogs) != 2 {
		t.Fatalf("expected 2 logs after restore, got %d err=%v", len(restoredLogs), err)
	}

	// 4. Call POST /api/v1/mission/clear with scope=all.
	clearReq := httptest.NewRequest(http.MethodPost, "/api/v1/mission/clear", bytes.NewReader([]byte(`{"scope":"all"}`)))
	clearReq.Header.Set("Content-Type", "application/json")
	clearRec := httptest.NewRecorder()
	handler.ServeHTTP(clearRec, clearReq)
	if clearRec.Code != http.StatusOK {
		t.Fatalf("mission clear status=%d body=%s", clearRec.Code, clearRec.Body.String())
	}
	var clearResp missionClearResponse
	if err := json.Unmarshal(clearRec.Body.Bytes(), &clearResp); err != nil {
		t.Fatalf("decode mission clear: %v", err)
	}
	if clearResp.PushRequestsDeclined != 1 {
		t.Fatalf("expected 1 declined push request, got %+v", clearResp)
	}
	if clearResp.KnowledgeReviewsDismissed < 2 {
		t.Fatalf("expected >= 2 dismissed knowledge reviews, got %+v", clearResp)
	}
	if len(clearResp.MailTriageClearedIDs) != 2 {
		t.Fatalf("expected 2 cleared mail triage logs, got %+v", clearResp)
	}

	// Verify staging PR is still staging, while pending PR is now declined.
	gotPending, err := q.GetPushRequest(ctx, store.GetPushRequestParams{ID: pendingPR.ID, WorkspaceID: ws, UserID: me.ID})
	if err != nil || gotPending.State != "declined" {
		t.Fatalf("expected pendingPR declined, got state=%q err=%v", gotPending.State, err)
	}
	gotStaging, err := q.GetPushRequest(ctx, store.GetPushRequestParams{ID: stagingPR.ID, WorkspaceID: ws, UserID: me.ID})
	if err != nil || gotStaging.State != "staging" {
		t.Fatalf("expected stagingPR untouched (staging), got state=%q err=%v", gotStaging.State, err)
	}

	// Verify both Knowledge pages kept their bodies untouched and have no remaining pending reviews.
	if got := getKnowledgeBody(suggPage.Note.ID); got != "Original body." {
		t.Fatalf("expected suggestion page body untouched, got %q", got)
	}
	if got := getKnowledgeBody(directPage.Note.ID); got != "Direct after." {
		t.Fatalf("expected direct page body untouched, got %q", got)
	}
	pendingRevs, err := q.ListPendingKnowledgeReviews(ctx, store.ListPendingKnowledgeReviewsParams{WorkspaceID: ws, Viewer: &me.ID})
	if err != nil {
		t.Fatal(err)
	}
	for _, rv := range pendingRevs {
		if rv.ArtifactID == suggPage.Note.ID || rv.ArtifactID == directPage.Note.ID {
			t.Fatalf("expected cleared knowledge review to be gone, still found %+v", rv)
		}
	}

	// Verify cleared inbox notifications are gone from both /api/v1/inbox and /api/v1/home/summary.
	homeReq := httptest.NewRequest(http.MethodGet, "/api/v1/home/summary?lens=all", nil)
	homeRec := httptest.NewRecorder()
	handler.ServeHTTP(homeRec, homeReq)
	if homeRec.Code != http.StatusOK {
		t.Fatalf("home summary after mission clear status=%d body=%s", homeRec.Code, homeRec.Body.String())
	}
	var homeResp struct {
		WaitingItems []struct {
			Kind     string `json:"kind"`
			TargetID string `json:"target_id"`
			Title    string `json:"title"`
		} `json:"waiting_items"`
	}
	if err := json.Unmarshal(homeRec.Body.Bytes(), &homeResp); err != nil {
		t.Fatalf("decode home summary: %v", err)
	}
	for _, wi := range homeResp.WaitingItems {
		if wi.Kind == "inbox" {
			t.Fatalf("expected 0 cleared inbox items on Home after mission clear, found %+v", wi)
		}
	}

	// Verify all Mail Butler logs are cleared from active listing.
	afterLogs, err := ml.ListTriageLog(ctx, ws, me.ID, 50)
	if err != nil || len(afterLogs) != 0 {
		t.Fatalf("expected 0 active mail logs after mission clear, got %d err=%v", len(afterLogs), err)
	}

	// 5. Verify Persona MCP tools (clear_inbox & mail_clear_triage_log) via HTTP tool endpoint.
	if err := ml.RestoreTriageLog(ctx, ws, me.ID, []uuid.UUID{log1.ID}); err != nil {
		t.Fatal(err)
	}
	if len(clearResp.InboxClearedIDs) > 0 {
		if err := q.UnreadInboxItems(ctx, store.UnreadInboxItemsParams{UserID: me.ID, ItemIds: clearResp.InboxClearedIDs}); err != nil {
			t.Fatal(err)
		}
	}
	callTool("clear_inbox", map[string]any{"scope": "all"})
	callTool("mail_clear_triage_log", map[string]any{})
	afterMCP, err := ml.ListTriageLog(ctx, ws, me.ID, 50)
	if err != nil || len(afterMCP) != 0 {
		t.Fatalf("expected 0 active mail logs after mail_clear_triage_log MCP, got %d err=%v", len(afterMCP), err)
	}
	listInboxAfterMCP := callTool("list_inbox", map[string]any{"limit": 100})
	if items, _ := listInboxAfterMCP["items"].([]any); len(items) != 0 {
		t.Fatalf("expected 0 open items in list_inbox after clear_inbox MCP, got %+v", items)
	}
}
