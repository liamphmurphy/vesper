package customapps

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

func TestAppRPCBrokerAuthMethodAllowlistAndRevocation(t *testing.T) {
	broker := &AppRPCBroker{}
	defer broker.Close()

	tok, revoke := broker.Register(func(_ context.Context, method string, params json.RawMessage) (any, error) {
		return map[string]any{"echo_method": method}, nil
	})
	if len(tok) != 64 {
		t.Fatalf("token length = %d, want 64 hex chars", len(tok))
	}

	call := func(authz string, body string) *httptest.ResponseRecorder {
		req := httptest.NewRequest(http.MethodPost, "/rpc", strings.NewReader(body))
		if authz != "" {
			req.Header.Set("Authorization", authz)
		}
		rec := httptest.NewRecorder()
		broker.ServeHTTP(rec, req)
		return rec
	}

	// Missing or invalid token -> 401.
	if rec := call("", `{"method":"sql"}`); rec.Code != http.StatusUnauthorized {
		t.Fatalf("missing auth: %d %s", rec.Code, rec.Body.String())
	}
	if rec := call("Bearer wrong", `{"method":"sql"}`); rec.Code != http.StatusUnauthorized {
		t.Fatalf("bad auth: %d %s", rec.Code, rec.Body.String())
	}

	// Allowed method -> 200.
	rec := call("Bearer "+tok, `{"method":"sql_batch","params":{}}`)
	if rec.Code != http.StatusOK || !strings.Contains(rec.Body.String(), `"echo_method":"sql_batch"`) {
		t.Fatalf("allowed method: %d %s", rec.Code, rec.Body.String())
	}

	// Blocked recursive methods -> 403.
	for _, blocked := range []string{"nix_run", "nix_start", "media_download", "unknown"} {
		rec := call("Bearer "+tok, fmt.Sprintf(`{"method":%q,"params":{}}`, blocked))
		if rec.Code != http.StatusForbidden {
			t.Fatalf("blocked method %q: status=%d want 403 (%s)", blocked, rec.Code, rec.Body.String())
		}
	}

	// Revoke invalidates token immediately.
	revoke()
	if rec := call("Bearer "+tok, `{"method":"sql"}`); rec.Code != http.StatusUnauthorized {
		t.Fatalf("revoked token: %d want 401", rec.Code)
	}
}

func TestPolyglotPythonScriptCallsHostSQLBatchAndEnforcesCapabilities(t *testing.T) {
	pyPath, err := exec.LookPath("python3")
	if err != nil {
		t.Skip("python3 not installed on host")
	}
	pyPkgDir := filepath.Dir(filepath.Dir(pyPath))

	pool := testdb.New(t)
	ctx := context.Background()
	if _, err := seed.Run(ctx, pool, seed.Options{}); err != nil {
		t.Fatal(err)
	}
	u, err := store.New(pool).GetLocalUser(ctx)
	if err != nil {
		t.Fatal(err)
	}

	nixRunner := &Nix{
		Pool:              pool,
		ScratchDir:        t.TempDir(),
		DisableSandbox:    true,
		AllowHostFallback: true,
		Resolve: func(_ context.Context, pkg string) (string, error) {
			if pkg == "python3" {
				return pyPkgDir, nil
			}
			return "", fmt.Errorf("unexpected package %s", pkg)
		},
	}
	defer nixRunner.Close()

	svc := &Service{Pool: pool, Nix: nixRunner}
	defer svc.Close()

	pyScript := `import json, os, urllib.request, urllib.error

url = os.environ["VESPER_RPC_URL"]
tok = os.environ["VESPER_RPC_TOKEN"]

def rpc(method, params):
    req = urllib.request.Request(
        url,
        data=json.dumps({"method": method, "params": params}).encode(),
        headers={"Authorization": "Bearer " + tok, "Content-Type": "application/json"},
        method="POST",
    )
    try:
        with urllib.request.urlopen(req) as resp:
            return resp.status, json.loads(resp.read().decode())
    except urllib.error.HTTPError as e:
        return e.code, json.loads(e.read().decode())

st1, r1 = rpc("sql_batch", {"statements": [
    {"query": "INSERT INTO entries (name, cents) VALUES (?, ?)", "params": ["Salary", 500000]},
    {"query": "INSERT INTO entries (name, cents) VALUES (?, ?)", "params": ["Rent", -200000]},
]})
assert st1 == 200 and r1["ok"], (st1, r1)

st2, r2 = rpc("sql", {"query": "SELECT sum(cents) AS net FROM entries"})
assert st2 == 200 and r2["ok"] and r2["result"]["rows"][0]["net"] == 300000, (st2, r2)

# Outbound http_fetch is denied because app.http:outbound is not allowed.
st3, r3 = rpc("http_fetch", {"url": "https://example.com", "method": "GET"})
assert st3 >= 400 and not r3["ok"], (st3, r3)

# Recursive nix_run is forbidden by the broker method allowlist.
st4, r4 = rpc("nix_run", {"packages": ["python3"], "command": "python3"})
assert st4 == 403 and not r4["ok"], (st4, r4)

print("PYTHON_RPC_OK:" + tok)
`

	app, err := svc.Create(ctx, u.WorkspaceID, u.ID, CreateInput{
		Slug: "py-finance",
		Name: "Py Finance",
		Manifest: &Manifest{
			Entry:       "app.tsx",
			NixPackages: []string{"python3"},
		},
		Files: map[string]string{
			"app.tsx":         "export default () => null;",
			"schema.sql":      "CREATE TABLE entries (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL, cents INTEGER NOT NULL);",
			"scripts/sync.py": pyScript,
		},
	})
	if err != nil {
		t.Fatalf("Create: %v", err)
	}

	mc := &MCPCallContext{
		WorkspaceID:         u.WorkspaceID,
		UserID:              u.ID,
		AppID:               app.ID,
		Slug:                app.Slug,
		AppName:             app.Name,
		Capabilities:        Capabilities{"app.sql:read": agentdef.Allowed, "app.sql:write": agentdef.Allowed, "nix:python3": agentdef.Allowed},
		AppFiles:            app.Current.Files,
		ManifestNixPackages: app.Manifest.NixPackages,
		Nix:                 nixRunner,
		SQLQuery: func(qctx context.Context, query string, params []any) (SQLResult, error) {
			return svc.QuerySQL(qctx, u.WorkspaceID, u.ID, app.Slug, query, params)
		},
		SQLBatch: func(qctx context.Context, stmts []SQLStatement) (SQLBatchResult, error) {
			return svc.BatchSQL(qctx, u.WorkspaceID, u.ID, app.Slug, stmts)
		},
	}

	// Omit packages to verify defaulting to manifest.nix_packages!
	rawParams, _ := json.Marshal(map[string]any{
		"command": "python3",
		"args":    []string{".app/scripts/sync.py"},
	})
	res, err := handleNixRPC(ctx, mc, "nix_run", rawParams)
	if err != nil {
		t.Fatalf("handleNixRPC(nix_run): %v", err)
	}
	job, ok := res.(NixJob)
	if !ok || job.State != "done" || !strings.Contains(job.Stdout, "PYTHON_RPC_OK:") {
		t.Fatalf("unexpected Python NixJob: %+v", res)
	}

	// Verify rows persisted cleanly to SQLite/Postgres.
	qres, err := svc.QuerySQL(ctx, u.WorkspaceID, u.ID, app.Slug, "SELECT count(*) AS cnt, sum(cents) AS net FROM entries", nil)
	if err != nil {
		t.Fatalf("QuerySQL verify: %v", err)
	}
	if fmt.Sprint(qres.Rows[0]["cnt"]) != "2" || fmt.Sprint(qres.Rows[0]["net"]) != "300000" {
		t.Fatalf("unexpected persisted SQLite rows: %+v", qres.Rows)
	}

	// Verify the job's RPC token was revoked after exit.
	leakedTok := strings.TrimSpace(strings.TrimPrefix(strings.TrimSpace(job.Stdout), "PYTHON_RPC_OK:"))
	rec := httptest.NewRecorder()
	req := httptest.NewRequest(http.MethodPost, "/rpc", bytes.NewReader([]byte(`{"method":"sql","params":{"query":"SELECT 1"}}`)))
	req.Header.Set("Authorization", "Bearer "+leakedTok)
	nixRunner.RPCBroker().ServeHTTP(rec, req)
	if rec.Code != http.StatusUnauthorized {
		t.Fatalf("token remained valid after job exit: status=%d %s", rec.Code, rec.Body.String())
	}
}

func TestNixVMModeInjectsInternalAppRPCURLAndAttachesBroker(t *testing.T) {
	pool := testdb.New(t)
	ctx := context.Background()
	if _, err := seed.Run(ctx, pool, seed.Options{}); err != nil {
		t.Fatal(err)
	}
	u, err := store.New(pool).GetLocalUser(ctx)
	if err != nil {
		t.Fatal(err)
	}

	vm := newFakeVMBackend()
	svc := &Service{Pool: pool, Nix: &Nix{Pool: pool}}
	defer svc.Close()
	svc.SetVM(vm)

	if vm.rpcHandler == nil {
		t.Fatal("SetVM did not register AppRPCBroker via SetAppRPCHandler")
	}

	app, err := svc.Create(ctx, u.WorkspaceID, u.ID, CreateInput{
		Slug:  "vm-rpc-app",
		Name:  "VM RPC App",
		Files: map[string]string{"app.tsx": "export default () => null;"},
	})
	if err != nil {
		t.Fatalf("Create: %v", err)
	}

	var capturedTok string
	vm.onStart = func(req VMExecRequest, _ *io.PipeReader, stdout, _ *io.PipeWriter, _ <-chan struct{}) int {
		if req.Env["VESPER_RPC_URL"] != InternalAppRPCURL {
			t.Errorf("VESPER_RPC_URL = %q, want %q", req.Env["VESPER_RPC_URL"], InternalAppRPCURL)
			return 1
		}
		capturedTok = req.Env["VESPER_RPC_TOKEN"]
		// Exercise the attached broker handler while the VM process is active.
		rec := httptest.NewRecorder()
		hreq := httptest.NewRequest(http.MethodPost, "/rpc", strings.NewReader(`{"method":"sql","params":{"query":"SELECT 7 AS v"}}`))
		hreq.Header.Set("Authorization", "Bearer "+capturedTok)
		vm.rpcHandler.ServeHTTP(rec, hreq)
		if rec.Code != http.StatusOK || !strings.Contains(rec.Body.String(), `"v":7`) {
			t.Errorf("in-flight VM RPC failed: %d %s", rec.Code, rec.Body.String())
			return 1
		}
		_, _ = io.WriteString(stdout, "ok\n")
		return 0
	}

	job, err := svc.Nix.Run(ctx, app.ID, app.Slug, nil, NixStartInput{
		Packages: []string{"python3"},
		Command:  "python3",
		RPCHandler: func(_ context.Context, method string, _ json.RawMessage) (any, error) {
			return map[string]any{"v": 7, "method": method}, nil
		},
	})
	if err != nil || job.State != "done" {
		t.Fatalf("Nix.Run in VM = %+v, %v", job, err)
	}

	// Token must be revoked once the VM process exits.
	rec := httptest.NewRecorder()
	hreq := httptest.NewRequest(http.MethodPost, "/rpc", strings.NewReader(`{"method":"sql","params":{"query":"SELECT 7"}}`))
	hreq.Header.Set("Authorization", "Bearer "+capturedTok)
	vm.rpcHandler.ServeHTTP(rec, hreq)
	if rec.Code != http.StatusUnauthorized {
		t.Fatalf("VM RPC token remained valid after exit: %d", rec.Code)
	}
}
