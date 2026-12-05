package httpapi

import (
	"bytes"
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/memory"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/semantic"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
	"github.com/liamphmurphy/vesper/server/internal/tracker"
	"github.com/liamphmurphy/vesper/server/internal/wiki"
)

func TestSemanticSearchHybridRelatedAndPowerState(t *testing.T) {
	t.Parallel()
	pool := testdb.New(t)
	ctx := context.Background()
	q := store.New(pool)
	arts := &artifacts.Service{Pool: pool}
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: false, Artifacts: arts}); err != nil {
		t.Fatal(err)
	}
	me, err := q.GetLocalUser(ctx)
	if err != nil {
		t.Fatal(err)
	}
	ws := me.WorkspaceID
	wk := &wiki.Service{Pool: pool, Artifacts: arts}
	tr := &tracker.Service{Pool: pool}
	sem := semantic.New(q, semantic.NewLocalConceptEmbedder(), nil)
	handler := (&Server{
		AnonymousAPI: true,
		Pool:         pool,
		Q:            q,
		Tracker:      tr,
		Artifacts:    arts,
		Wiki:         wk,
		Semantic:     sem,
	}).Handler()

	title := "Passkey OAuth Session Flow"
	page, err := wk.SaveAsUser(ctx, ws, me.ID, wiki.Save{
		Title:    &title,
		Path:     "Security/Passkey OAuth",
		Body:     "Passkeys, browser cookies, and JWT refresh tokens for SSO.",
		Audience: "private",
		Mode:     wiki.ModeCreate,
	})
	if err != nil {
		t.Fatal(err)
	}
	memSvc := memory.New(q)
	if _, err := memSvc.Save(ctx, memory.Owner{WorkspaceID: ws, UserID: me.ID}, memory.Input{
		Title:   "Browser signin security note",
		Summary: "Prefer passkeys and HttpOnly session cookies for authentication.",
		Type:    "preference",
	}, memory.Source{Label: "test"}); err != nil {
		t.Fatal(err)
	}

	if _, err := sem.IndexWorkspace(ctx, ws, 0); err != nil {
		t.Fatal(err)
	}

	// 1. GET /api/v1/search with zero lexical overlap ("login credentials") must return Passkey page via RRF.
	rec := httptest.NewRecorder()
	handler.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "/api/v1/search?q=login+credentials", nil))
	if rec.Code != http.StatusOK {
		t.Fatalf("search status=%d body=%s", rec.Code, rec.Body.String())
	}
	if !bytes.Contains(rec.Body.Bytes(), []byte(page.Note.ID.String())) {
		t.Fatalf("expected hybrid search to surface Passkey OAuth page %s, got %s", page.Note.ID, rec.Body.String())
	}

	// 2. GET /api/v1/search/related?kind=page&id=... should return the related memory.
	relRec := httptest.NewRecorder()
	handler.ServeHTTP(relRec, httptest.NewRequest(http.MethodGet, "/api/v1/search/related?kind=page&id="+page.Note.ID.String(), nil))
	if relRec.Code != http.StatusOK {
		t.Fatalf("related status=%d body=%s", relRec.Code, relRec.Body.String())
	}
	var relResp struct {
		Items   []semantic.RelatedItem `json:"items"`
		Model   string                 `json:"model"`
		Enabled bool                   `json:"enabled"`
	}
	if err := json.Unmarshal(relRec.Body.Bytes(), &relResp); err != nil {
		t.Fatalf("decode related: %v", err)
	}
	if !relResp.Enabled || relResp.Model == "" || len(relResp.Items) == 0 {
		t.Fatalf("expected related items from semantic index, got %+v", relResp)
	}

	// 3. POST /api/v1/search/power-state toggles background throttling and GET /api/v1/search/status reports it.
	pRec := httptest.NewRecorder()
	handler.ServeHTTP(pRec, httptest.NewRequest(http.MethodPost, "/api/v1/search/power-state", bytes.NewBufferString(`{"throttled":true}`)))
	if pRec.Code != http.StatusOK {
		t.Fatalf("power-state status=%d body=%s", pRec.Code, pRec.Body.String())
	}
	stRec := httptest.NewRecorder()
	handler.ServeHTTP(stRec, httptest.NewRequest(http.MethodGet, "/api/v1/search/status", nil))
	if stRec.Code != http.StatusOK {
		t.Fatalf("status=%d body=%s", stRec.Code, stRec.Body.String())
	}
	var st semantic.Status
	if err := json.Unmarshal(stRec.Body.Bytes(), &st); err != nil {
		t.Fatalf("decode status: %v", err)
	}
	if !st.Throttled || st.Docs["page"] < 1 || st.Docs["memory"] < 1 {
		t.Fatalf("unexpected semantic status: %+v", st)
	}

	// 4. Context preferences CRUD: PUT pin, GET list with enriched metadata, DELETE.
	putBody, _ := json.Marshal(map[string]any{
		"kind": "page",
		"id":   page.Note.ID.String(),
		"mode": "pin",
	})
	putRec := httptest.NewRecorder()
	handler.ServeHTTP(putRec, httptest.NewRequest(http.MethodPut, "/api/v1/search/context-preferences", bytes.NewReader(putBody)))
	if putRec.Code != http.StatusOK {
		t.Fatalf("PUT context-preferences status=%d body=%s", putRec.Code, putRec.Body.String())
	}

	listRec := httptest.NewRecorder()
	handler.ServeHTTP(listRec, httptest.NewRequest(http.MethodGet, "/api/v1/search/context-preferences", nil))
	if listRec.Code != http.StatusOK {
		t.Fatalf("GET context-preferences status=%d body=%s", listRec.Code, listRec.Body.String())
	}
	var listResp struct {
		Preferences []semantic.ContextPrefView `json:"preferences"`
	}
	if err := json.Unmarshal(listRec.Body.Bytes(), &listResp); err != nil {
		t.Fatalf("decode context-preferences: %v", err)
	}
	if len(listResp.Preferences) != 1 || listResp.Preferences[0].Mode != "pin" || listResp.Preferences[0].Title != title {
		t.Fatalf("unexpected context preferences: %+v", listResp.Preferences)
	}

	delRec := httptest.NewRecorder()
	handler.ServeHTTP(delRec, httptest.NewRequest(http.MethodDelete, "/api/v1/search/context-preferences?kind=page&id="+page.Note.ID.String(), nil))
	if delRec.Code != http.StatusNoContent {
		t.Fatalf("DELETE context-preferences status=%d body=%s", delRec.Code, delRec.Body.String())
	}
}
