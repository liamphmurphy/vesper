package httpapi

import (
	"context"
	"encoding/json"
	"net/http"
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/vmdeps"
)

func TestVMDepsWorkspaceConfigToolboxAndPrune(t *testing.T) {
	t.Parallel()
	ctx := context.Background()
	s, h := newServer(t)
	if _, err := seed.Run(ctx, s.Pool, seed.Options{Demo: true}); err != nil {
		t.Fatal(err)
	}

	// Publish mock cache stats via runner heartbeat.
	statsJSON := `{"total_bytes":102400,"nix_public_key":"vesper-cache-1:abc","nix_closures":12,"buckets":[{"kind":"nix","bytes":102400,"objects":24,"hits":9,"misses":1,"hit_rate":0.9,"route_path":"/nix/"}]}`
	if err := s.Q.Heartbeat(ctx, store.HeartbeatParams{
		ID:            "test-runner",
		Backend:       "microvm",
		MaxConcurrent: 4,
		Running:       1,
		Version:       "dev",
		CacheStats:    []byte(statsJSON),
	}); err != nil {
		t.Fatal(err)
	}

	rec := sendJSON(h, "GET", "/api/v1/vm-deps/config", "")
	if rec.Code != http.StatusOK {
		t.Fatalf("GET /vm-deps/config: %d %s", rec.Code, rec.Body)
	}
	var cfg struct {
		NixpkgsChannel  string   `json:"nixpkgs_channel"`
		NixpkgsRev      string   `json:"nixpkgs_rev"`
		ShortRev        string   `json:"short_rev"`
		ApprovedToolbox []string `json:"approved_toolbox"`
		CacheStats      struct {
			TotalBytes  int64 `json:"total_bytes"`
			NixClosures int   `json:"nix_closures"`
		} `json:"cache_stats"`
		RecentJobs []struct {
			Op     string `json:"op"`
			Target string `json:"target"`
			Status string `json:"status"`
		} `json:"recent_jobs"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &cfg); err != nil {
		t.Fatal(err)
	}
	if cfg.NixpkgsRev != vmdeps.DefaultNixpkgsRev || cfg.CacheStats.NixClosures != 12 {
		t.Fatalf("unexpected initial config: %+v", cfg)
	}

	// Update pin + reject invalid rev.
	if rec := sendJSON(h, "PATCH", "/api/v1/vm-deps/config", `{"nixpkgs_rev":"not-a-sha!"}`); rec.Code != http.StatusUnprocessableEntity {
		t.Fatalf("invalid rev status=%d, want 422", rec.Code)
	}
	if rec := sendJSON(h, "PATCH", "/api/v1/vm-deps/config", `{"nixpkgs_channel":"nixos-25.05","nixpkgs_rev":"deadbeef1234"}`); rec.Code != http.StatusOK {
		t.Fatalf("PATCH pin: %d %s", rec.Code, rec.Body)
	}

	// Add package with prewarm queues a runner_cache_job.
	rec = sendJSON(h, "POST", "/api/v1/vm-deps/toolbox", `{"package":"nixpkgs#rustc","prewarm":true}`)
	if rec.Code != http.StatusOK {
		t.Fatalf("POST toolbox: %d %s", rec.Code, rec.Body)
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &cfg); err != nil {
		t.Fatal(err)
	}
	if len(cfg.ApprovedToolbox) != 1 || cfg.ApprovedToolbox[0] != "rustc" {
		t.Fatalf("ApprovedToolbox = %v, want [rustc]", cfg.ApprovedToolbox)
	}
	if len(cfg.RecentJobs) == 0 || cfg.RecentJobs[0].Op != "prewarm_package" || cfg.RecentJobs[0].Target != "rustc" {
		t.Fatalf("expected queued prewarm job, got %+v", cfg.RecentJobs)
	}

	// Remove toolbox package.
	if rec := sendJSON(h, "DELETE", "/api/v1/vm-deps/toolbox/rustc", ""); rec.Code != http.StatusOK {
		t.Fatalf("DELETE toolbox: %d %s", rec.Code, rec.Body)
	}

	// Queue prune job.
	if rec := sendJSON(h, "POST", "/api/v1/vm-deps/cache/prune", `{"kind":"nix"}`); rec.Code != http.StatusAccepted {
		t.Fatalf("POST prune: %d %s", rec.Code, rec.Body)
	}
}

func TestPersonaVMDepsAndChatApprovalDecisions(t *testing.T) {
	t.Parallel()
	ctx := context.Background()
	s, h := newServer(t)
	if _, err := seed.Run(ctx, s.Pool, seed.Options{Demo: true}); err != nil {
		t.Fatal(err)
	}

	// Create coding persona with custom vm_deps.
	rec := sendJSON(h, "POST", "/api/v1/personas", `{
		"name":"NixBuilder",
		"capabilities":{"code":true,"images":false},
		"vm_deps":{"nix_policy":"ask","docker":"ask","unfree":"ask","mac":"off","preinstalled_packages":["nixpkgs#ripgrep"]}
	}`)
	if rec.Code != http.StatusCreated {
		t.Fatalf("create persona: %d %s", rec.Code, rec.Body)
	}
	var persona struct {
		ID       uuid.UUID `json:"id"`
		Revision int       `json:"revision"`
		VMDeps   struct {
			NixPolicy            string   `json:"nix_policy"`
			Docker               string   `json:"docker"`
			PreinstalledPackages []string `json:"preinstalled_packages"`
		} `json:"vm_deps"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &persona); err != nil {
		t.Fatal(err)
	}
	if persona.VMDeps.NixPolicy != "ask" || persona.VMDeps.Docker != "ask" || len(persona.VMDeps.PreinstalledPackages) != 1 || persona.VMDeps.PreinstalledPackages[0] != "ripgrep" {
		t.Fatalf("unexpected persona vm_deps: %+v", persona.VMDeps)
	}

	me, err := s.Q.GetLocalUser(ctx)
	if err != nil {
		t.Fatal(err)
	}
	ags, err := s.Q.ListAgents(ctx, me.WorkspaceID)
	if err != nil || len(ags) == 0 {
		t.Fatalf("list agents: %v (len=%d)", err, len(ags))
	}
	chatRow, err := s.Q.CreateChatSession(ctx, store.CreateChatSessionParams{
		WorkspaceID: me.WorkspaceID,
		Title:       "VM Deps API Test",
		CreatedBy:   me.ID,
		AgentID:     ags[0].ID,
		Harness:     "claude-code",
		Model:       "test",
		PersonaID:   &persona.ID,
	})
	if err != nil {
		t.Fatal(err)
	}
	chatID := chatRow.ID

	// Insert a pending Nix package request and a pending Docker capability request.
	pkgReq, err := s.Q.CreateVMDependencyRequest(ctx, store.CreateVMDependencyRequestParams{
		WorkspaceID:   chatRow.WorkspaceID,
		UserID:        chatRow.CreatedBy,
		ChatID:        chatRow.ID,
		PersonaID:     &persona.ID,
		Kind:          vmdeps.KindNixPackages,
		Packages:      []string{"rustc", "cargo"},
		FlakeRef:      "github:NixOS/nixpkgs/" + vmdeps.DefaultNixpkgsRev,
		RepoKey:       "github.com/acme/rust-cli",
		Reason:        "Run cargo test",
		State:         vmdeps.StatePending,
		DecisionScope: "",
		Progress:      []byte(`{}`),
	})
	if err != nil {
		t.Fatal(err)
	}
	capReq, err := s.Q.CreateVMDependencyRequest(ctx, store.CreateVMDependencyRequestParams{
		WorkspaceID:   chatRow.WorkspaceID,
		UserID:        chatRow.CreatedBy,
		ChatID:        chatRow.ID,
		PersonaID:     &persona.ID,
		Kind:          vmdeps.KindCapability,
		Packages:      []string{},
		Capability:    vmdeps.CapDocker,
		Reason:        "Run Postgres Testcontainer",
		State:         vmdeps.StatePending,
		DecisionScope: "",
		Progress:      []byte(`{}`),
	})
	if err != nil {
		t.Fatal(err)
	}

	// Verify both show up in inbox as vm_dep_approval.
	rec = sendJSON(h, "GET", "/api/v1/inbox", "")
	if rec.Code != http.StatusOK {
		t.Fatalf("GET /inbox: %d %s", rec.Code, rec.Body)
	}
	if body := rec.Body.String(); !containsAll(body, "vm_dep_approval:"+pkgReq.ID.String(), "vm_dep_approval:"+capReq.ID.String()) {
		t.Fatalf("expected vm_dep_approval items in inbox, got %s", body)
	}

	// Approve Nix request for repo -> writes test_environments recipe.
	rec = sendJSON(h, "POST", "/api/v1/vm-dependency-requests/"+pkgReq.ID.String()+"/decide", `{"decision":"repo"}`)
	if rec.Code != http.StatusOK {
		t.Fatalf("decide pkg repo: %d %s", rec.Code, rec.Body)
	}
	envRow, err := s.Q.GetTestEnvironment(ctx, store.GetTestEnvironmentParams{
		WorkspaceID: chatRow.WorkspaceID,
		Repo:        "github.com/acme/rust-cli",
	})
	if err != nil || !containsAll(string(envRow.Recipe), "nixpkgs#rustc", "nixpkgs#cargo") {
		t.Fatalf("expected repo test environment to learn rustc/cargo: err=%v recipe=%s", err, string(envRow.Recipe))
	}

	// Approve Docker capability for persona -> updates persona vm_deps.docker = allow and records chat grant.
	rec = sendJSON(h, "POST", "/api/v1/vm-dependency-requests/"+capReq.ID.String()+"/decide", `{"decision":"persona"}`)
	if rec.Code != http.StatusOK {
		t.Fatalf("decide cap persona: %d %s", rec.Code, rec.Body)
	}
	rec = sendJSON(h, "GET", "/api/v1/personas/"+persona.ID.String(), "")
	if rec.Code != http.StatusOK || !containsAll(rec.Body.String(), `"docker":"allow"`) {
		t.Fatalf("expected persona docker=allow after decision: %d %s", rec.Code, rec.Body)
	}

	// Chat dependencies endpoint returns requests + capability grant.
	rec = sendJSON(h, "GET", "/api/v1/chats/"+chatID.String()+"/vm-dependencies", "")
	if rec.Code != http.StatusOK || !containsAll(rec.Body.String(), `"vm:docker"`, `"rustc"`) {
		t.Fatalf("GET chat vm-dependencies: %d %s", rec.Code, rec.Body)
	}
}

func containsAll(s string, subs ...string) bool {
	for _, sub := range subs {
		if !stringContains(s, sub) {
			return false
		}
	}
	return true
}

func stringContains(s, sub string) bool {
	return len(sub) == 0 || (len(s) >= len(sub) && indexString(s, sub) >= 0)
}

func indexString(s, sub string) int {
	for i := 0; i+len(sub) <= len(s); i++ {
		if s[i:i+len(sub)] == sub {
			return i
		}
	}
	return -1
}
