package httpapi_test

import (
	"bytes"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/httpapi"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/semantic"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
	"github.com/liamphmurphy/vesper/server/internal/wiki"
)

func TestAutomationsFolderSyncAndContextFabricHTTP(t *testing.T) {
	t.Parallel()
	pool := testdb.New(t)
	ctx := t.Context()
	q := store.New(pool)
	arts := &artifacts.Service{Pool: pool}
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: false, Artifacts: arts}); err != nil {
		t.Fatal(err)
	}
	wk := &wiki.Service{Pool: pool, Artifacts: arts}
	sem := semantic.New(q, semantic.NewLocalConceptEmbedder(), nil)
	srv := &httpapi.Server{
		AnonymousAPI: true,
		Pool:         pool,
		Q:            q,
		Artifacts:    arts,
		Wiki:         wk,
		FolderSync:   wiki.NewFolderSyncService(wk, nil),
		Runs:         &runs.Service{Pool: pool, Artifacts: arts},
		Semantic:     sem,
	}
	ts := httptest.NewServer(srv.Handler())
	defer ts.Close()

	// Separate auth-enforcing server proves inbound webhooks bypass session cookies
	// and rely strictly on X-Vesper-Webhook-Secret.
	authSrv := &httpapi.Server{
		AnonymousAPI: false,
		Pool:         pool,
		Q:            q,
		Artifacts:    arts,
		Wiki:         wk,
		Runs:         srv.Runs,
	}
	authTS := httptest.NewServer(authSrv.Handler())
	defer authTS.Close()

	reqJSON := func(method, path string, body any, headers map[string]string) (*http.Response, []byte) {
		t.Helper()
		var buf bytes.Buffer
		if body != nil {
			_ = json.NewEncoder(&buf).Encode(body)
		}
		req, err := http.NewRequest(method, ts.URL+path, &buf)
		if err != nil {
			t.Fatal(err)
		}
		req.Header.Set("Content-Type", "application/json")
		for k, v := range headers {
			req.Header.Set(k, v)
		}
		resp, err := http.DefaultClient.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		defer resp.Body.Close()
		var out bytes.Buffer
		_, _ = out.ReadFrom(resp.Body)
		return resp, out.Bytes()
	}

	// 1. Source settings GET + PUT + Reindex + Workspace Search.
	resp, raw := reqJSON("GET", "/api/v1/search/source-settings", nil, nil)
	if resp.StatusCode != 200 {
		t.Fatalf("GET source-settings = %d: %s", resp.StatusCode, raw)
	}
	var ssResp struct {
		Sources []semantic.SourceSettingView `json:"sources"`
	}
	if err := json.Unmarshal(raw, &ssResp); err != nil || len(ssResp.Sources) != 9 {
		t.Fatalf("expected 9 source settings, got err=%v len=%d", err, len(ssResp.Sources))
	}
	resp, raw = reqJSON("PUT", "/api/v1/search/source-settings", map[string]any{
		"source_kind":      "mail",
		"enabled":          true,
		"local_only":       true,
		"excluded_folders": []string{"Sensitive"},
	}, nil)
	if resp.StatusCode != 200 {
		t.Fatalf("PUT source-settings = %d: %s", resp.StatusCode, raw)
	}

	// 2. Folder Sync create + sync + list.
	syncDir := t.TempDir()
	if err := os.WriteFile(filepath.Join(syncDir, "Notes.md"), []byte("# Local Notes\n\nSynced live from disk.\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	resp, raw = reqJSON("POST", "/api/v1/knowledge/folder-syncs", map[string]any{
		"local_path":       syncDir,
		"knowledge_prefix": "LocalVault",
		"direction":        "bidirectional",
		"conflict_policy":  "keep_both",
	}, nil)
	if resp.StatusCode != 201 {
		t.Fatalf("POST folder-syncs = %d: %s", resp.StatusCode, raw)
	}
	var createdSync struct {
		Sync   wiki.FolderSyncView   `json:"sync"`
		Report wiki.FolderSyncReport `json:"report"`
	}
	if err := json.Unmarshal(raw, &createdSync); err != nil || createdSync.Report.Pulled != 1 {
		t.Fatalf("unexpected folder sync create response: err=%v body=%s", err, raw)
	}

	// Reindex and confirm /api/v1/search/workspace finds the synced page!
	resp, _ = reqJSON("POST", "/api/v1/search/reindex", nil, nil)
	if resp.StatusCode != 200 {
		t.Fatalf("POST reindex = %d", resp.StatusCode)
	}
	resp, raw = reqJSON("GET", "/api/v1/search/workspace?q=Synced+live+from+disk&kinds=page", nil, nil)
	if resp.StatusCode != 200 {
		t.Fatalf("GET search/workspace = %d: %s", resp.StatusCode, raw)
	}
	var wsRes struct {
		Items []semantic.RelatedItem `json:"items"`
	}
	if err := json.Unmarshal(raw, &wsRes); err != nil || len(wsRes.Items) == 0 {
		t.Fatalf("expected workspace search to find synced page, got err=%v body=%s", err, raw)
	}

	// 3. Automations templates list + 1-click install + trigger dry-run + secret-authenticated webhook!
	resp, raw = reqJSON("GET", "/api/v1/automations/templates", nil, nil)
	if resp.StatusCode != 200 {
		t.Fatalf("GET templates = %d: %s", resp.StatusCode, raw)
	}
	resp, raw = reqJSON("POST", "/api/v1/automations/templates/post-meeting-followup/install", map[string]any{}, nil)
	if resp.StatusCode != 201 {
		t.Fatalf("POST template install = %d: %s", resp.StatusCode, raw)
	}
	var installed struct {
		Workflow struct {
			ID string `json:"id"`
		} `json:"workflow"`
		Trigger runs.WorkflowTriggerView `json:"trigger"`
	}
	if err := json.Unmarshal(raw, &installed); err != nil || installed.Workflow.ID == "" {
		t.Fatalf("unexpected install response: err=%v raw=%s", err, raw)
	}

	// Dry-run test via HTTP.
	resp, raw = reqJSON("POST", "/api/v1/automations/triggers/"+installed.Trigger.ID.String()+"/test", map[string]any{"dry_run": true}, nil)
	if resp.StatusCode != 200 {
		t.Fatalf("POST trigger test = %d: %s", resp.StatusCode, raw)
	}

	// Create a webhook trigger and verify unauthorized vs secret-authenticated POST /api/v1/webhooks/triggers/{id}!
	resp, raw = reqJSON("POST", "/api/v1/automations/triggers", map[string]any{
		"workflow_id":      installed.Workflow.ID,
		"name":             "HTTP Hook",
		"kind":             "webhook",
		"cooldown_seconds": 0,
	}, nil)
	if resp.StatusCode != 201 {
		t.Fatalf("POST webhook trigger = %d: %s", resp.StatusCode, raw)
	}
	var whCreated struct {
		Trigger       runs.WorkflowTriggerView `json:"trigger"`
		WebhookSecret string                   `json:"webhook_secret"`
	}
	if err := json.Unmarshal(raw, &whCreated); err != nil || whCreated.WebhookSecret == "" {
		t.Fatalf("expected webhook secret: %s", raw)
	}
	// Verify against authTS (require-signin server) that webhook works with secret and rejects without!
	whReq, _ := http.NewRequest("POST", authTS.URL+"/api/v1/webhooks/triggers/"+whCreated.Trigger.ID.String(), bytes.NewBufferString(`{"ok":true}`))
	whReq.Header.Set("Content-Type", "application/json")
	whRespNoSec, err := http.DefaultClient.Do(whReq)
	if err != nil {
		t.Fatal(err)
	}
	_ = whRespNoSec.Body.Close()
	if whRespNoSec.StatusCode != 401 {
		t.Fatalf("expected 401 without webhook secret, got %d", whRespNoSec.StatusCode)
	}
	whReq2, _ := http.NewRequest("POST", authTS.URL+"/api/v1/webhooks/triggers/"+whCreated.Trigger.ID.String(), bytes.NewBufferString(`{"ok":true}`))
	whReq2.Header.Set("Content-Type", "application/json")
	whReq2.Header.Set("X-Vesper-Webhook-Secret", whCreated.WebhookSecret)
	whReq2.Header.Set("X-Vesper-Dedup-Key", "http-test-1")
	whRespOK, err := http.DefaultClient.Do(whReq2)
	if err != nil {
		t.Fatal(err)
	}
	defer whRespOK.Body.Close()
	if whRespOK.StatusCode != 200 {
		t.Fatalf("expected 200 with valid webhook secret on auth-enforced server, got %d", whRespOK.StatusCode)
	}
}
