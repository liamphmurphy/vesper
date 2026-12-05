package httpapi

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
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
