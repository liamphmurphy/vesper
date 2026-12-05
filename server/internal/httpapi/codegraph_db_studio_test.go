package httpapi

import (
	"bytes"
	"encoding/json"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/codegraph"
	"github.com/liamphmurphy/vesper/server/internal/dbstudio"
)

func TestCodeGraphExplorerHTTPAndMCPEndToEnd(t *testing.T) {
	t.Parallel()
	// Build a temporary mini Go repo with a known package edge + caller + dead symbol.
	repoDir := t.TempDir()
	mustWrite := func(rel, content string) {
		t.Helper()
		full := filepath.Join(repoDir, rel)
		if err := os.MkdirAll(filepath.Dir(full), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(full, []byte(content), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	mustWrite("go.mod", "module example.com/mini\n\ngo 1.24\n")
	mustWrite("pkg/core/core.go", `package core

func ComputeScore(x int) int { return x * 2 }
func UnusedHelper() int { return 42 }
`)
	mustWrite("pkg/api/handler.go", `package api

import "example.com/mini/pkg/core"

func HandleScore() int { return core.ComputeScore(5) }
`)
	mustWrite("pkg/api/handler_test.go", `package api

import "testing"

func TestHandleScore(t *testing.T) { _ = HandleScore() }
`)

	e := newChatEnvServer(t, nil, func(s *Server) {
		s.CodeGraph = &codegraph.Explorer{Pool: s.Pool, DefaultRepoPath: repoDir}
	})
	ctx := t.Context()

	reqJSON := func(method, path string, body any) (int, []byte) {
		t.Helper()
		var buf bytes.Buffer
		if body != nil {
			_ = json.NewEncoder(&buf).Encode(body)
		}
		req, err := http.NewRequestWithContext(ctx, method, e.srv.URL+path, &buf)
		if err != nil {
			t.Fatal(err)
		}
		req.Header.Set("Content-Type", "application/json")
		resp, err := http.DefaultClient.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		defer resp.Body.Close()
		var out bytes.Buffer
		_, _ = out.ReadFrom(resp.Body)
		return resp.StatusCode, out.Bytes()
	}

	// 1. Add watched repo + list repos.
	code, raw := reqJSON(http.MethodPost, "/api/v1/codegraph/repos", map[string]any{
		"name":       "mini",
		"local_path": repoDir,
	})
	if code != http.StatusCreated {
		t.Fatalf("POST /codegraph/repos = %d: %s", code, raw)
	}
	var added codegraph.WatchedRepo
	if err := json.Unmarshal(raw, &added); err != nil {
		t.Fatal(err)
	}

	// 2. Package dependency graph.
	code, raw = reqJSON(http.MethodGet, "/api/v1/codegraph/packages?repo="+added.ID, nil)
	if code != http.StatusOK {
		t.Fatalf("GET /codegraph/packages = %d: %s", code, raw)
	}
	var pkgResp struct {
		Graph codegraph.PackageGraphResult `json:"graph"`
	}
	if err := json.Unmarshal(raw, &pkgResp); err != nil {
		t.Fatal(err)
	}
	if pkgResp.Graph.TotalPackages < 2 || pkgResp.Graph.TotalEdges < 1 {
		t.Fatalf("unexpected package graph: %+v", pkgResp.Graph)
	}

	// 3. Blast radius from pkg/core/core.go -> reaches pkg/api/handler.go and handler_test.go.
	code, raw = reqJSON(http.MethodPost, "/api/v1/codegraph/blast-radius", map[string]any{
		"repo":          added.ID,
		"changed_files": []string{"pkg/core/core.go"},
		"max_depth":     3,
	})
	if code != http.StatusOK {
		t.Fatalf("POST /codegraph/blast-radius = %d: %s", code, raw)
	}
	var blastResp struct {
		BlastRadius codegraph.BlastRadiusResult `json:"blast_radius"`
	}
	if err := json.Unmarshal(raw, &blastResp); err != nil {
		t.Fatal(err)
	}
	if len(blastResp.BlastRadius.DirectCallers) == 0 {
		t.Fatalf("expected direct callers from pkg/core/core.go, got %+v", blastResp.BlastRadius)
	}

	// 4. Dead symbols scanner spots UnusedHelper.
	code, raw = reqJSON(http.MethodGet, "/api/v1/codegraph/dead-symbols?repo="+added.ID, nil)
	if code != http.StatusOK {
		t.Fatalf("GET /codegraph/dead-symbols = %d: %s", code, raw)
	}
	if !strings.Contains(string(raw), "UnusedHelper") {
		t.Fatalf("expected UnusedHelper in dead symbols response: %s", raw)
	}

	// 5. MCP tools: codegraph_package_deps & codegraph_blast_radius.
	chatID := uuid.MustParse(e.newChat(nil)["id"].(string))
	tok := e.canvasToken(chatID)
	code, out := e.tool(tok, "codegraph_package_deps", map[string]any{"repo": added.ID})
	if code != http.StatusOK {
		t.Fatalf("MCP codegraph_package_deps = %d: %v", code, out)
	}
	code, out = e.tool(tok, "codegraph_blast_radius", map[string]any{
		"repo":          added.ID,
		"changed_files": []string{"pkg/core/core.go"},
	})
	if code != http.StatusOK {
		t.Fatalf("MCP codegraph_blast_radius = %d: %v", code, out)
	}
}

func TestDBStudioHTTPAndMCPEndToEnd(t *testing.T) {
	t.Parallel()
	e := newChatEnv(t)
	ctx := t.Context()

	reqJSON := func(method, path string, body any) (int, []byte) {
		t.Helper()
		var buf bytes.Buffer
		if body != nil {
			_ = json.NewEncoder(&buf).Encode(body)
		}
		req, err := http.NewRequestWithContext(ctx, method, e.srv.URL+path, &buf)
		if err != nil {
			t.Fatal(err)
		}
		req.Header.Set("Content-Type", "application/json")
		resp, err := http.DefaultClient.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		defer resp.Body.Close()
		var out bytes.Buffer
		_, _ = out.ReadFrom(resp.Body)
		return resp.StatusCode, out.Bytes()
	}

	// 1. Connections list includes built-in vesper:local Postgres.
	code, raw := reqJSON(http.MethodGet, "/api/v1/db-studio/connections", nil)
	if code != http.StatusOK {
		t.Fatalf("GET /db-studio/connections = %d: %s", code, raw)
	}
	if !strings.Contains(string(raw), dbstudio.BuiltinVesperLocalID) {
		t.Fatalf("expected %s in connections: %s", dbstudio.BuiltinVesperLocalID, raw)
	}

	// 2. Inspect schema returns live Postgres tables & foreign keys.
	code, raw = reqJSON(http.MethodGet, "/api/v1/db-studio/connections/vesper:local/schema", nil)
	if code != http.StatusOK {
		t.Fatalf("GET schema = %d: %s", code, raw)
	}
	var schema dbstudio.SchemaGraph
	if err := json.Unmarshal(raw, &schema); err != nil {
		t.Fatal(err)
	}
	if len(schema.Tables) < 10 || len(schema.ForeignKeys) == 0 {
		t.Fatalf("expected rich Postgres schema & FKs, got %d tables, %d FKs", len(schema.Tables), len(schema.ForeignKeys))
	}

	// 3. Query execution: SELECT succeeds, mutation is rejected on vesper:local.
	code, raw = reqJSON(http.MethodPost, "/api/v1/db-studio/connections/vesper:local/query", map[string]any{
		"sql":       "SELECT id, email FROM users LIMIT 5",
		"read_only": true,
	})
	if code != http.StatusOK {
		t.Fatalf("POST query SELECT = %d: %s", code, raw)
	}
	code, _ = reqJSON(http.MethodPost, "/api/v1/db-studio/connections/vesper:local/query", map[string]any{
		"sql":       "CREATE TABLE should_fail_ro (id int)",
		"read_only": false,
	})
	if code == http.StatusOK {
		t.Fatalf("expected mutation on vesper:local to fail closed, got 200")
	}

	// 4. EXPLAIN ANALYZE returns parsed execution tree.
	code, raw = reqJSON(http.MethodPost, "/api/v1/db-studio/connections/vesper:local/explain", map[string]any{
		"sql":     "SELECT id FROM users LIMIT 5",
		"analyze": true,
	})
	if code != http.StatusOK {
		t.Fatalf("POST explain = %d: %s", code, raw)
	}
	var plan dbstudio.ExplainPlan
	if err := json.Unmarshal(raw, &plan); err != nil {
		t.Fatal(err)
	}
	if plan.Root == nil || plan.Root.NodeType == "" {
		t.Fatalf("expected parsed explain root node, got %+v", plan)
	}

	// 5. Export query results straight into a Native Sheets workbook.
	code, raw = reqJSON(http.MethodPost, "/api/v1/db-studio/connections/vesper:local/export-sheet", map[string]any{
		"title": "Users Export",
		"sql":   "SELECT id, email FROM users LIMIT 5",
	})
	if code != http.StatusCreated {
		t.Fatalf("POST export-sheet = %d: %s", code, raw)
	}
	if !strings.Contains(string(raw), "/sheets/") {
		t.Fatalf("expected /sheets/ href in export-sheet response: %s", raw)
	}

	// 6. MCP tools: db_inspect_schema & db_run_readonly_query (strictly read-only).
	chatID := uuid.MustParse(e.newChat(nil)["id"].(string))
	tok := e.canvasToken(chatID)
	code, out := e.tool(tok, "db_inspect_schema", map[string]any{"connection_id": "vesper:local", "table_filter": "users"})
	if code != http.StatusOK {
		t.Fatalf("MCP db_inspect_schema = %d: %v", code, out)
	}
	code, out = e.tool(tok, "db_run_readonly_query", map[string]any{
		"connection_id": "vesper:local",
		"sql":           "SELECT count(*) AS n FROM users",
		"explain":       true,
	})
	if code != http.StatusOK {
		t.Fatalf("MCP db_run_readonly_query = %d: %v", code, out)
	}
	code, _ = e.tool(tok, "db_run_readonly_query", map[string]any{
		"connection_id": "vesper:local",
		"sql":           "DELETE FROM users",
	})
	if code == http.StatusOK {
		t.Fatalf("expected MCP db_run_readonly_query to reject DELETE")
	}
}
