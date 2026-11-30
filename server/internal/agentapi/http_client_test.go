package agentapi

import (
	"context"
	"encoding/json"
	"errors"
	"strings"
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/httpclient"
	"github.com/liamphmurphy/vesper/server/internal/localmodel"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

func setupHTTPClientChatCaller(t *testing.T) (context.Context, *store.Queries, *localmodel.Service, store.User, uuid.UUID, agents.Caller) {
	t.Helper()
	ctx := context.Background()
	pool := testdb.New(t)
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: true}); err != nil {
		t.Fatal(err)
	}
	q := store.New(pool)
	me, err := q.GetLocalUser(ctx)
	if err != nil {
		t.Fatal(err)
	}
	ws := me.WorkspaceID
	atlas, err := q.GetAgentByHandle(ctx, store.GetAgentByHandleParams{WorkspaceID: ws, Handle: "atlas"})
	if err != nil {
		t.Fatal(err)
	}

	var runID, chatID uuid.UUID
	if err := pool.QueryRow(ctx, `
		INSERT INTO runs (workspace_id, agent_id, mode, purpose, state, resolved_spec, harness, model)
		VALUES ($1, $2, 'managed', 'chat', 'running', '{}', 'codex', 'm')
		RETURNING id`, ws, atlas.ID).Scan(&runID); err != nil {
		t.Fatal(err)
	}
	if err := pool.QueryRow(ctx, `
		INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, current_run_id, harness, model, effort)
		VALUES ($1, 'HTTP Tool Test', $2, $3, $4, 'codex', 'm', 'high')
		RETURNING id`, ws, me.ID, atlas.ID, runID).Scan(&chatID); err != nil {
		t.Fatal(err)
	}

	caller := agents.Caller{
		Agent: atlas,
		RunID: &runID,
		Kind:  "run",
	}
	lm := &localmodel.Service{Pool: pool}
	return ctx, q, lm, me, chatID, caller
}

func TestHTTPGetWorkspaceAndListRedactSecrets(t *testing.T) {
	ctx, q, lm, me, _, caller := setupHTTPClientChatCaller(t)
	ws := me.WorkspaceID
	svc := &httpclient.Service{Q: q}

	bundle, err := svc.CreateWorkspace(ctx, ws, me.ID, httpclient.WorkspaceInput{
		Name:        "Secret Workspace",
		DefaultAuth: httpclient.AuthConfig{Type: httpclient.AuthBearer, Token: "ws-raw-bearer-token"},
		DefaultHeaders: []httpclient.KeyValue{
			{Key: "Authorization", Value: "Bearer ws-raw-hdr-token", Enabled: true},
			{Key: "X-App", Value: "vesper", Enabled: true},
		},
		DefaultVars: []httpclient.EnvVar{
			{Key: "base_url", Value: "https://api.example.com", Enabled: true},
			{Key: "api_token", Value: "ws-raw-env-token", Enabled: true},
		},
	})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := svc.CreateEnvironment(ctx, ws, bundle.Workspace.ID, httpclient.EnvironmentInput{
		Name: "prod",
		Variables: []httpclient.EnvVar{
			{Key: "base_url", Value: "https://prod.example.com", Enabled: true},
			{Key: "client_secret", Value: "env-raw-client-secret", Enabled: true},
		},
	}); err != nil {
		t.Fatal(err)
	}
	folder, err := svc.CreateFolder(ctx, ws, bundle.Workspace.ID, httpclient.FolderInput{
		Name:        "Admin",
		DefaultAuth: httpclient.AuthConfig{Type: httpclient.AuthBasic, Username: "admin", Password: "folder-raw-password"},
		DefaultHeaders: []httpclient.KeyValue{
			{Key: "X-Api-Key", Value: "folder-raw-apikey", Enabled: true},
		},
	})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := svc.CreateRequest(ctx, ws, bundle.Workspace.ID, httpclient.RequestInput{
		FolderID: &folder.ID,
		Name:     "Get Secret",
		Method:   "GET",
		URL:      "https://api.example.com/v1/items",
		Auth:     httpclient.AuthConfig{Type: httpclient.AuthAPIKey, APIKeyName: "X-Key", APIKeyValue: "req-raw-apikey", APIKeyIn: httpclient.APIKeyInHeader},
	}); err != nil {
		t.Fatal(err)
	}

	deps := Deps{Q: q, LocalModels: lm}

	// 1. http_list_workspaces must redact workspace-level secrets.
	listRes, err := httpListWorkspaces(ctx, deps, caller, HTTPListWorkspacesIn{})
	if err != nil {
		t.Fatalf("httpListWorkspaces: %v", err)
	}
	listJSON, _ := json.Marshal(listRes)
	for _, secret := range []string{"ws-raw-bearer-token", "ws-raw-hdr-token", "ws-raw-env-token"} {
		if strings.Contains(string(listJSON), secret) {
			t.Fatalf("http_list_workspaces leaked %q: %s", secret, string(listJSON))
		}
	}

	// 2. http_get_workspace must redact workspace, env, folder, and request secrets.
	getRes, err := httpGetWorkspace(ctx, deps, caller, HTTPGetWorkspaceIn{WorkspaceID: bundle.Workspace.ID.String()})
	if err != nil {
		t.Fatalf("httpGetWorkspace: %v", err)
	}
	getJSON, _ := json.Marshal(getRes)
	for _, secret := range []string{
		"ws-raw-bearer-token",
		"ws-raw-hdr-token",
		"ws-raw-env-token",
		"env-raw-client-secret",
		"folder-raw-password",
		"folder-raw-apikey",
		"req-raw-apikey",
	} {
		if strings.Contains(string(getJSON), secret) {
			t.Fatalf("http_get_workspace leaked %q: %s", secret, string(getJSON))
		}
	}
	if !strings.Contains(string(getJSON), "https://api.example.com") {
		t.Fatalf("expected non-sensitive base_url to remain visible: %s", string(getJSON))
	}
}

func TestHTTPRunRequestBlocksSSRFAndLocalOnly(t *testing.T) {
	ctx, q, lm, me, chatID, caller := setupHTTPClientChatCaller(t)
	ws := me.WorkspaceID
	svc := &httpclient.Service{Q: q}

	bundle, err := svc.CreateWorkspace(ctx, ws, me.ID, httpclient.WorkspaceInput{Name: "SSRF & LocalOnly"})
	if err != nil {
		t.Fatal(err)
	}

	deps := Deps{Q: q, LocalModels: lm}

	// 1. Agent http_run_request must block loopback, private, IMDS, and Tailscale targets.
	for _, target := range []string{
		"http://127.0.0.1:8000/api/v1/health",
		"http://localhost:8080/health",
		"http://169.254.169.254/latest/meta-data",
		"http://10.0.0.5/internal",
		"http://100.64.0.1/tailscale",
	} {
		reqItem, err := svc.CreateRequest(ctx, ws, bundle.Workspace.ID, httpclient.RequestInput{
			Name:   "SSRF " + target,
			Method: "GET",
			URL:    target,
			Auth:   httpclient.AuthConfig{Type: httpclient.AuthNone},
		})
		if err != nil {
			t.Fatal(err)
		}
		_, err = httpRunRequest(ctx, deps, caller, HTTPRunRequestIn{RequestID: reqItem.ID.String()})
		var ve *apperr.ValidationError
		if !errors.As(err, &ve) {
			t.Fatalf("expected ValidationError for SSRF target %q, got %v", target, err)
		}
	}

	// 2. When the chat session is locked to LocalOnly, http_run_request must be refused.
	extReq, err := svc.CreateRequest(ctx, ws, bundle.Workspace.ID, httpclient.RequestInput{
		Name:   "External call",
		Method: "GET",
		URL:    "https://api.example.com/v1/ping",
		Auth:   httpclient.AuthConfig{Type: httpclient.AuthNone},
	})
	if err != nil {
		t.Fatal(err)
	}
	if err := lm.SetSessionLocalOnly(ctx, ws, chatID, true); err != nil {
		t.Fatalf("SetSessionLocalOnly: %v", err)
	}

	// With LocalModels wired:
	_, err = httpRunRequest(ctx, deps, caller, HTTPRunRequestIn{RequestID: extReq.ID.String()})
	var ce *apperr.ConflictError
	if !errors.As(err, &ce) {
		t.Fatalf("expected ConflictError when session is LocalOnly (with LocalModels), got %v", err)
	}

	// Without LocalModels wired (fallback via Q):
	_, err = httpRunRequest(ctx, Deps{Q: q}, caller, HTTPRunRequestIn{RequestID: extReq.ID.String()})
	if !errors.As(err, &ce) {
		t.Fatalf("expected ConflictError when session is LocalOnly (Q fallback), got %v", err)
	}
}
