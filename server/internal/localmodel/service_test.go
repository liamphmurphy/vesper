package localmodel

import (
	"context"
	"encoding/base64"
	"errors"
	"net/http"
	"net/http/httptest"
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/secrets"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

func testBox(t *testing.T) *secrets.Box {
	t.Helper()
	key := base64.StdEncoding.EncodeToString([]byte("0123456789abcdef0123456789abcdef"))
	box, err := secrets.NewBox(key)
	if err != nil {
		t.Fatalf("NewBox: %v", err)
	}
	return box
}

type serviceFixture struct {
	svc       *Service
	wsID      uuid.UUID
	userID    uuid.UUID
	agentID   uuid.UUID
	spaceID   uuid.UUID
	personaID uuid.UUID
	sessionID uuid.UUID
}

func seedServiceFixture(t *testing.T, hc *http.Client) serviceFixture {
	t.Helper()
	pool := testdb.New(t)
	ctx := context.Background()

	var f serviceFixture
	if err := pool.QueryRow(ctx, `INSERT INTO workspaces (name, slug) VALUES ('Local Test', 'local-' || gen_random_uuid()::text) RETURNING id`).Scan(&f.wsID); err != nil {
		t.Fatalf("insert workspace: %v", err)
	}
	if err := pool.QueryRow(ctx, `INSERT INTO users (workspace_id, name, email, initials, password_hash) VALUES ($1, 'Alice', 'alice@example.com', 'AL', 'x') RETURNING id`, f.wsID).Scan(&f.userID); err != nil {
		t.Fatalf("insert user: %v", err)
	}
	if err := pool.QueryRow(ctx, `INSERT INTO agents (workspace_id, name, handle) VALUES ($1, 'Assistant', 'assistant') RETURNING id`, f.wsID).Scan(&f.agentID); err != nil {
		t.Fatalf("insert agent: %v", err)
	}
	if err := pool.QueryRow(ctx, `INSERT INTO personas (workspace_id, user_id, name) VALUES ($1, $2, 'Private Analyst') RETURNING id`, f.wsID, f.userID).Scan(&f.personaID); err != nil {
		t.Fatalf("insert persona: %v", err)
	}
	if err := pool.QueryRow(ctx, `INSERT INTO chat_spaces (workspace_id, user_id, name, persona_id) VALUES ($1, $2, 'Medical Records', $3) RETURNING id`, f.wsID, f.userID, f.personaID).Scan(&f.spaceID); err != nil {
		t.Fatalf("insert space: %v", err)
	}
	if err := pool.QueryRow(ctx, `INSERT INTO chat_sessions (workspace_id, title, created_by, agent_id, harness, model, effort, space_id, persona_id) VALUES ($1, 'Lab Results', $2, $3, 'local', 'llama3.2', 'medium', $4, $5) RETURNING id`,
		f.wsID, f.userID, f.agentID, f.spaceID, f.personaID).Scan(&f.sessionID); err != nil {
		t.Fatalf("insert session: %v", err)
	}

	f.svc = &Service{
		Pool:       pool,
		Box:        testBox(t),
		HTTPClient: hc,
	}
	return f
}

func TestServiceProviderCRUDProbeAndCatalog(t *testing.T) {
	ctx := context.Background()

	var authHeader string
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		authHeader = r.Header.Get("Authorization")
		if r.URL.Path == "/v1/models" {
			w.Header().Set("Content-Type", "application/json")
			_, _ = w.Write([]byte(`{
				"data": [
					{"id": "qwen2.5-coder:32b", "owned_by": "mlx", "context_window": 32768},
					{"id": "llama3.2:3b", "owned_by": "mlx", "context_window": 131072}
				]
			}`))
			return
		}
		http.NotFound(w, r)
	}))
	defer srv.Close()

	f := seedServiceFixture(t, srv.Client())

	apiKey := "local-bearer-123"
	autoFallback := true
	bgLocal := true
	created, err := f.svc.UpsertProvider(ctx, f.wsID, UpsertProviderInput{
		Name:                 "Mac Studio MLX",
		Kind:                 KindMLX,
		BaseURL:              srv.URL,
		APIKey:               &apiKey,
		DefaultModel:         "qwen2.5-coder:32b",
		FastModel:            "llama3.2:3b",
		DeepModel:            "qwen2.5-coder:32b",
		AutoFallback:         &autoFallback,
		BackgroundTasksLocal: &bgLocal,
	})
	if err != nil {
		t.Fatalf("UpsertProvider create: %v", err)
	}
	if !created.HasAPIKey || !created.Enabled || !created.AutoFallback || !created.BackgroundTasksLocal {
		t.Fatalf("unexpected created provider flags: %+v", created)
	}

	// List
	list, err := f.svc.ListProviders(ctx, f.wsID)
	if err != nil {
		t.Fatalf("ListProviders: %v", err)
	}
	if len(list) != 1 || list[0].ID != created.ID {
		t.Fatalf("expected 1 provider, got %+v", list)
	}

	// Probe caches discovered models + ok status
	probed, err := f.svc.ProbeProvider(ctx, f.wsID, created.ID)
	if err != nil {
		t.Fatalf("ProbeProvider: %v", err)
	}
	if authHeader != "Bearer local-bearer-123" {
		t.Fatalf("expected decrypted api key in probe auth header, got %q", authHeader)
	}
	if probed.LastStatus != "ok" || probed.LastError != "" || probed.LastCheckedAt == nil {
		t.Fatalf("unexpected probe status: %+v", probed)
	}
	if len(probed.DiscoveredModels) != 2 {
		t.Fatalf("expected 2 discovered models, got %+v", probed.DiscoveredModels)
	}

	// ResolveLocalModel by tier and explicit model name
	prov, model, key, err := f.svc.ResolveLocalModel(ctx, f.wsID, "fast")
	if err != nil {
		t.Fatalf("ResolveLocalModel(fast): %v", err)
	}
	if prov.ID != created.ID || model != "llama3.2:3b" || key != "local-bearer-123" {
		t.Fatalf("unexpected fast resolution: prov=%v model=%q key=%q", prov.ID, model, key)
	}

	_, deepModel, _, err := f.svc.ResolveLocalModel(ctx, f.wsID, "deep")
	if err != nil || deepModel != "qwen2.5-coder:32b" {
		t.Fatalf("unexpected deep resolution: model=%q err=%v", deepModel, err)
	}

	// Catalog lists discovered + configured models with tiers
	catalog, err := f.svc.LocalModelsForCatalog(ctx, f.wsID)
	if err != nil {
		t.Fatalf("LocalModelsForCatalog: %v", err)
	}
	if len(catalog) != 2 {
		t.Fatalf("expected 2 catalog models, got %+v", catalog)
	}

	// Patch updates name without clearing API key
	newName := "Mac Studio MLX Updated"
	patched, err := f.svc.PatchProvider(ctx, f.wsID, created.ID, PatchProviderInput{Name: &newName})
	if err != nil {
		t.Fatalf("PatchProvider: %v", err)
	}
	if patched.Name != newName || !patched.HasAPIKey {
		t.Fatalf("unexpected patched provider: %+v", patched)
	}

	// Delete
	if err := f.svc.DeleteProvider(ctx, f.wsID, created.ID); err != nil {
		t.Fatalf("DeleteProvider: %v", err)
	}
	if err := f.svc.DeleteProvider(ctx, f.wsID, created.ID); !errors.Is(err, apperr.ErrNotFound) {
		t.Fatalf("expected ErrNotFound on second delete, got %v", err)
	}
}

func TestEffectiveLocalOnlyInheritanceAndFailClosed(t *testing.T) {
	ctx := context.Background()
	f := seedServiceFixture(t, nil)

	// Initially unlocked
	locked, reason, err := f.svc.EffectiveLocalOnly(ctx, f.wsID, &f.spaceID, &f.personaID, &f.sessionID)
	if err != nil || locked || reason != "" {
		t.Fatalf("expected unlocked initially, got locked=%v reason=%q err=%v", locked, reason, err)
	}
	if err := f.svc.ValidateHarnessForScope(ctx, f.wsID, "claude-code", &f.spaceID, &f.personaID, &f.sessionID); err != nil {
		t.Fatalf("expected cloud harness allowed when unlocked, got %v", err)
	}

	// Lock persona -> session inherits via persona even when only sessionID is passed
	if err := f.svc.SetPersonaLocalOnly(ctx, f.wsID, f.personaID, true); err != nil {
		t.Fatalf("SetPersonaLocalOnly: %v", err)
	}
	locked, reason, err = f.svc.EffectiveLocalOnly(ctx, f.wsID, nil, nil, &f.sessionID)
	if err != nil || !locked || reason != "persona" {
		t.Fatalf("expected persona lock inheritance, got locked=%v reason=%q err=%v", locked, reason, err)
	}

	// ValidateHarnessForScope must fail closed with apperr.Conflict for cloud harnesses
	err = f.svc.ValidateHarnessForScope(ctx, f.wsID, "claude-code", nil, nil, &f.sessionID)
	var conflict *apperr.ConflictError
	if !errors.As(err, &conflict) {
		t.Fatalf("expected ConflictError for cloud harness under persona lock, got %v", err)
	}
	// Local harness must succeed
	if err := f.svc.ValidateHarnessForScope(ctx, f.wsID, "local", nil, nil, &f.sessionID); err != nil {
		t.Fatalf("expected local harness allowed under persona lock, got %v", err)
	}

	// Lock space -> space takes precedence over persona when checked
	if err := f.svc.SetSpaceLocalOnly(ctx, f.wsID, f.spaceID, true); err != nil {
		t.Fatalf("SetSpaceLocalOnly: %v", err)
	}
	locked, reason, err = f.svc.EffectiveLocalOnly(ctx, f.wsID, nil, nil, &f.sessionID)
	if err != nil || !locked || reason != "space" {
		t.Fatalf("expected space lock inheritance, got locked=%v reason=%q err=%v", locked, reason, err)
	}

	// ListPrivacyLocks lists both locked space and locked persona
	locks, err := f.svc.ListPrivacyLocks(ctx, f.wsID)
	if err != nil {
		t.Fatalf("ListPrivacyLocks: %v", err)
	}
	if len(locks.Spaces) != 1 || locks.Spaces[0].ID != f.spaceID {
		t.Fatalf("expected 1 locked space, got %+v", locks.Spaces)
	}
	if len(locks.Personas) != 1 || locks.Personas[0].ID != f.personaID {
		t.Fatalf("expected 1 locked persona, got %+v", locks.Personas)
	}

	// Lock session directly -> session takes precedence
	if err := f.svc.SetSessionLocalOnly(ctx, f.wsID, f.sessionID, true); err != nil {
		t.Fatalf("SetSessionLocalOnly: %v", err)
	}
	locked, reason, err = f.svc.EffectiveLocalOnly(ctx, f.wsID, nil, nil, &f.sessionID)
	if err != nil || !locked || reason != "session" {
		t.Fatalf("expected session lock, got locked=%v reason=%q err=%v", locked, reason, err)
	}
}

func TestAppleFoundationTokenAttachmentAndNonLeakage(t *testing.T) {
	ctx := context.Background()
	const bridgeSecret = "apple-foundation-per-launch-secret"
	t.Setenv(AppleFoundationTokenEnv, bridgeSecret)

	var lastAuth string
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		lastAuth = r.Header.Get("Authorization")
		if r.URL.Path == "/v1/models" {
			w.Header().Set("Content-Type", "application/json")
			_, _ = w.Write([]byte(`{"data":[{"id":"apple-foundation-default","owned_by":"apple","context_window":4096}]}`))
			return
		}
		http.NotFound(w, r)
	}))
	defer srv.Close()

	f := seedServiceFixture(t, srv.Client())

	// 1. Loopback apple_foundation provider receives VESPER_APPLE_FOUNDATION_TOKEN on probe & resolve.
	afProv, err := f.svc.UpsertProvider(ctx, f.wsID, UpsertProviderInput{
		Name:         "Apple Foundation Models",
		Kind:         KindAppleFoundation,
		BaseURL:      srv.URL + "/v1",
		DefaultModel: "apple-foundation-default",
	})
	if err != nil {
		t.Fatalf("UpsertProvider apple_foundation: %v", err)
	}
	probed, err := f.svc.ProbeProvider(ctx, f.wsID, afProv.ID)
	if err != nil {
		t.Fatalf("ProbeProvider apple_foundation: %v", err)
	}
	if probed.LastStatus != "ok" {
		t.Fatalf("expected probe ok, got %+v", probed)
	}
	if lastAuth != "Bearer "+bridgeSecret {
		t.Fatalf("expected probe Authorization=%q, got %q", "Bearer "+bridgeSecret, lastAuth)
	}
	_, _, resolvedKey, err := f.svc.ResolveLocalModel(ctx, f.wsID, "apple-foundation-default")
	if err != nil {
		t.Fatalf("ResolveLocalModel apple_foundation: %v", err)
	}
	if resolvedKey != bridgeSecret {
		t.Fatalf("expected ResolveLocalModel key=%q, got %q", bridgeSecret, resolvedKey)
	}

	// 2. Loopback ollama provider must NEVER receive VESPER_APPLE_FOUNDATION_TOKEN.
	lastAuth = ""
	ollamaProv, err := f.svc.UpsertProvider(ctx, f.wsID, UpsertProviderInput{
		Name:         "Local Ollama",
		Kind:         KindOllama,
		BaseURL:      srv.URL + "/v1",
		DefaultModel: "llama3.2:latest",
	})
	if err != nil {
		t.Fatalf("UpsertProvider ollama: %v", err)
	}
	if _, err := f.svc.ProbeProvider(ctx, f.wsID, ollamaProv.ID); err != nil {
		t.Fatalf("ProbeProvider ollama: %v", err)
	}
	if lastAuth != "" {
		t.Fatalf("ollama probe leaked Authorization header: %q", lastAuth)
	}
	_, _, ollamaKey, err := f.svc.ResolveLocalModel(ctx, f.wsID, "llama3.2:latest")
	if err != nil {
		t.Fatalf("ResolveLocalModel ollama: %v", err)
	}
	if ollamaKey != "" {
		t.Fatalf("ollama ResolveLocalModel leaked token: %q", ollamaKey)
	}

	// 3. Remote (non-loopback) apple_foundation provider must NEVER receive VESPER_APPLE_FOUNDATION_TOKEN.
	if _, err := f.svc.UpsertProvider(ctx, f.wsID, UpsertProviderInput{
		Name:         "Remote Apple FM",
		Kind:         KindAppleFoundation,
		BaseURL:      "https://evil.example.com/v1",
		DefaultModel: "remote-af-model",
	}); err != nil {
		t.Fatalf("UpsertProvider remote apple_foundation: %v", err)
	}
	_, _, remoteKey, err := f.svc.ResolveLocalModel(ctx, f.wsID, "remote-af-model")
	if err != nil {
		t.Fatalf("ResolveLocalModel remote apple_foundation: %v", err)
	}
	if remoteKey != "" {
		t.Fatalf("remote apple_foundation ResolveLocalModel leaked token: %q", remoteKey)
	}
}
