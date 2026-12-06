package httpapi

import (
	"bytes"
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

func TestCustomAppInvokeSQLBatchAndNixProfileEndpoints(t *testing.T) {
	t.Parallel()
	pool := testdb.New(t)
	ctx := context.Background()
	if _, err := seed.Run(ctx, pool, seed.Options{}); err != nil {
		t.Fatal(err)
	}
	srv := &Server{
		Pool:                          pool,
		Q:                             store.New(pool),
		AnonymousAPI:                  true,
		CustomAppNixAllowHostFallback: true,
		CustomAppNixResolve: func(_ context.Context, pkg string) (string, error) {
			return t.TempDir(), nil
		},
	}
	defer srv.CloseCustomApps()
	h := srv.Handler()

	doJSON := func(method, path string, body any) *httptest.ResponseRecorder {
		t.Helper()
		var rdr *bytes.Reader
		if body != nil {
			b, err := json.Marshal(body)
			if err != nil {
				t.Fatal(err)
			}
			rdr = bytes.NewReader(b)
		} else {
			rdr = bytes.NewReader(nil)
		}
		req := httptest.NewRequest(method, path, rdr)
		if body != nil {
			req.Header.Set("Content-Type", "application/json")
		}
		rec := httptest.NewRecorder()
		h.ServeHTTP(rec, req)
		return rec
	}

	// Create an app declaring built-in dependencies and manifest nix_packages.
	createRec := doJSON(http.MethodPost, "/api/v1/custom-apps", map[string]any{
		"slug": "monarch-lite",
		"name": "Monarch Lite",
		"manifest": map[string]any{
			"entry":        "app.tsx",
			"tool_scope":   "chats",
			"dependencies": map[string]string{"recharts": "^3.0.0", "lucide-react": "^1.0.0"},
			"nix_packages": []string{"python3", "duckdb"},
		},
		"files": map[string]string{
			"app.tsx": `import { Wallet } from "lucide-react"; export default () => <Wallet />;`,
			"schema.sql": `CREATE TABLE buckets (
				name TEXT PRIMARY KEY,
				cents INTEGER NOT NULL CHECK (cents >= 0)
			);
			INSERT INTO buckets (name, cents) VALUES ('a', 100), ('b', 100);`,
		},
	})
	if createRec.Code != http.StatusCreated {
		t.Fatalf("create app: %d %s", createRec.Code, createRec.Body.String())
	}

	// Atomic sql_batch invoke commits both statements.
	batchRec := doJSON(http.MethodPost, "/api/v1/custom-apps/monarch-lite/invoke", map[string]any{
		"kind": "sql_batch",
		"statements": []map[string]any{
			{"query": "UPDATE buckets SET cents = cents - ? WHERE name = ?", "params": []any{40, "a"}},
			{"query": "UPDATE buckets SET cents = cents + ? WHERE name = ?", "params": []any{40, "b"}},
			{"query": "SELECT name, cents FROM buckets ORDER BY name"},
		},
	})
	if batchRec.Code != http.StatusOK {
		t.Fatalf("sql_batch invoke: %d %s", batchRec.Code, batchRec.Body.String())
	}
	var batchOut struct {
		Status     string `json:"status"`
		Capability string `json:"capability"`
		Result     struct {
			ReadOnly bool `json:"readOnly"`
			Results  []struct {
				Rows []map[string]any `json:"rows"`
			} `json:"results"`
		} `json:"result"`
	}
	if err := json.Unmarshal(batchRec.Body.Bytes(), &batchOut); err != nil {
		t.Fatal(err)
	}
	if batchOut.Status != "ok" || batchOut.Capability != "app.sql:write" || len(batchOut.Result.Results) != 3 {
		t.Fatalf("unexpected sql_batch response: %+v", batchOut)
	}

	// Read-only sql_batch checks app.sql:read.
	roRec := doJSON(http.MethodPost, "/api/v1/custom-apps/monarch-lite/invoke", map[string]any{
		"kind": "sql_batch",
		"statements": []map[string]any{
			{"query": "SELECT sum(cents) AS total FROM buckets"},
		},
	})
	if roRec.Code != http.StatusOK {
		t.Fatalf("ro sql_batch: %d %s", roRec.Code, roRec.Body.String())
	}
	var roOut struct {
		Capability string `json:"capability"`
	}
	_ = json.Unmarshal(roRec.Body.Bytes(), &roOut)
	if roOut.Capability != "app.sql:read" {
		t.Fatalf("ro sql_batch capability = %q, want app.sql:read", roOut.Capability)
	}

	// GET /nix/profile shows both packages pending approval initially.
	profRec := doJSON(http.MethodGet, "/api/v1/custom-apps/monarch-lite/nix/profile", nil)
	if profRec.Code != http.StatusOK {
		t.Fatalf("GET /nix/profile: %d %s", profRec.Code, profRec.Body.String())
	}
	var prof struct {
		Materialized    bool     `json:"materialized"`
		Packages        []string `json:"packages"`
		PendingApproval []string `json:"pending_approval"`
	}
	if err := json.Unmarshal(profRec.Body.Bytes(), &prof); err != nil {
		t.Fatal(err)
	}
	if prof.Materialized || len(prof.Packages) != 0 || len(prof.PendingApproval) != 2 {
		t.Fatalf("unexpected initial nix profile: %+v", prof)
	}

	// Approve python3, then POST /nix/sync materializes python3 while leaving duckdb pending.
	capRec := doJSON(http.MethodPatch, "/api/v1/custom-apps/monarch-lite", map[string]any{
		"capabilities": map[string]string{
			"nix:python3": "allowed",
			"nix:duckdb":  "requires_approval",
		},
	})
	if capRec.Code != http.StatusOK {
		t.Fatalf("update capabilities: %d %s", capRec.Code, capRec.Body.String())
	}

	syncRec := doJSON(http.MethodPost, "/api/v1/custom-apps/monarch-lite/nix/sync", nil)
	if syncRec.Code != http.StatusOK {
		t.Fatalf("POST /nix/sync: %d %s", syncRec.Code, syncRec.Body.String())
	}
	var synced struct {
		Materialized    bool     `json:"materialized"`
		Packages        []string `json:"packages"`
		PendingApproval []string `json:"pending_approval"`
		ProfileHash     string   `json:"profile_hash"`
	}
	if err := json.Unmarshal(syncRec.Body.Bytes(), &synced); err != nil {
		t.Fatal(err)
	}
	if !synced.Materialized || len(synced.Packages) != 1 || synced.Packages[0] != "python3" || len(synced.PendingApproval) != 1 || synced.ProfileHash == "" {
		t.Fatalf("unexpected synced nix profile: %+v", synced)
	}
}
