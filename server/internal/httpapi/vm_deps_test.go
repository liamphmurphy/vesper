package httpapi

import (
	"context"
	"encoding/json"
	"net/http"
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/vmdeps"
)

func TestVMDepsWorkspaceConfigToolboxAndPrune(t *testing.T) {
	t.Parallel()
	ctx := context.Background()
	s, h := newServer(t)
	s.Runs = &runs.Service{Pool: s.Pool}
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
		NixpkgsChannel      string   `json:"nixpkgs_channel"`
		NixpkgsRev          string   `json:"nixpkgs_rev"`
		ShortRev            string   `json:"short_rev"`
		AutoUpdate          bool     `json:"auto_update"`
		RefreshIntervalDays int      `json:"refresh_interval_days"`
		PreviousNixpkgsRev  string   `json:"previous_nixpkgs_rev"`
		ApprovedToolbox     []string `json:"approved_toolbox"`
		CacheStats          struct {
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
	if cfg.NixpkgsChannel != vmdeps.DefaultNixpkgsChannel || cfg.NixpkgsRev != vmdeps.DefaultNixpkgsRev || !cfg.AutoUpdate || cfg.RefreshIntervalDays != 14 || cfg.CacheStats.NixClosures != 12 {
		t.Fatalf("unexpected initial config: %+v", cfg)
	}

	// Update pin + reject invalid rev; pasting a manual SHA automatically disables auto_update.
	if rec := sendJSON(h, "PATCH", "/api/v1/vm-deps/config", `{"nixpkgs_rev":"not-a-sha!"}`); rec.Code != http.StatusUnprocessableEntity {
		t.Fatalf("invalid rev status=%d, want 422", rec.Code)
	}
	var hookedRev string
	s.SetNixpkgsRevHook(func(rev string) { hookedRev = rev })
	if rec := sendJSON(h, "PATCH", "/api/v1/vm-deps/config", `{"nixpkgs_channel":"nixos-25.05","nixpkgs_rev":"deadbeef1234"}`); rec.Code != http.StatusOK {
		t.Fatalf("PATCH pin: %d %s", rec.Code, rec.Body)
	} else {
		if err := json.Unmarshal(rec.Body.Bytes(), &cfg); err != nil {
			t.Fatal(err)
		}
		if cfg.AutoUpdate || cfg.NixpkgsRev != "deadbeef1234" || cfg.PreviousNixpkgsRev != vmdeps.DefaultNixpkgsRev || hookedRev != "deadbeef1234" {
			t.Fatalf("manual pin should disable auto_update, save previous rev, and fire hook: cfg=%+v hook=%q", cfg, hookedRev)
		}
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

type fakeChannelResolver struct {
	rev string
	err error
}

func (f fakeChannelResolver) ResolveChannel(_ context.Context, _ string) (string, error) {
	if f.err != nil {
		return "", f.err
	}
	return f.rev, nil
}

func TestVMDepsPinRefreshAndRollback(t *testing.T) {
	t.Parallel()
	ctx := context.Background()
	s, h := newServer(t)
	s.Runs = &runs.Service{Pool: s.Pool}
	if _, err := seed.Run(ctx, s.Pool, seed.Options{Demo: true}); err != nil {
		t.Fatal(err)
	}

	// Rollback with no previous rev returns 409 Conflict.
	if rec := sendJSON(h, "POST", "/api/v1/vm-deps/pin/rollback", ""); rec.Code != http.StatusConflict {
		t.Fatalf("rollback with no previous rev: status=%d, want 409", rec.Code)
	}

	// Seed two toolbox packages (no prewarm yet).
	if rec := sendJSON(h, "PATCH", "/api/v1/vm-deps/config", `{"approved_toolbox":["jq","rustc"],"auto_update":true,"refresh_interval_days":14}`); rec.Code != http.StatusOK {
		t.Fatalf("PATCH toolbox: %d %s", rec.Code, rec.Body)
	}

	const newSHA = "1234567890abcdef1234567890abcdef12345678"
	s.NixpkgsResolver = fakeChannelResolver{rev: newSHA}
	var hookedRev string
	s.SetNixpkgsRevHook(func(rev string) { hookedRev = rev })

	// Check now resolves newSHA, advances pin, notifies hook, and queues one batched toolbox prewarm.
	rec := sendJSON(h, "POST", "/api/v1/vm-deps/pin/refresh", "")
	if rec.Code != http.StatusOK {
		t.Fatalf("POST refresh: %d %s", rec.Code, rec.Body)
	}
	var res struct {
		Updated     bool   `json:"updated"`
		ResolvedRev string `json:"resolved_rev"`
		PreviousRev string `json:"previous_rev"`
		Config      struct {
			NixpkgsRev         string `json:"nixpkgs_rev"`
			PreviousNixpkgsRev string `json:"previous_nixpkgs_rev"`
			AutoUpdate         bool   `json:"auto_update"`
			RecentJobs         []struct {
				Op     string `json:"op"`
				Target string `json:"target"`
			} `json:"recent_jobs"`
		} `json:"config"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &res); err != nil {
		t.Fatal(err)
	}
	if !res.Updated || res.ResolvedRev != newSHA || res.PreviousRev != vmdeps.DefaultNixpkgsRev || hookedRev != newSHA {
		t.Fatalf("unexpected refresh response: %+v hook=%q", res, hookedRev)
	}
	if !res.Config.AutoUpdate || res.Config.PreviousNixpkgsRev != vmdeps.DefaultNixpkgsRev {
		t.Fatalf("unexpected refreshed config: %+v", res.Config)
	}
	if len(res.Config.RecentJobs) == 0 || res.Config.RecentJobs[0].Op != "prewarm_package" || res.Config.RecentJobs[0].Target != "jq,rustc" {
		t.Fatalf("expected batched toolbox prewarm job 'jq,rustc', got %+v", res.Config.RecentJobs)
	}

	// Second refresh with same SHA is a no-op (updated=false).
	rec = sendJSON(h, "POST", "/api/v1/vm-deps/pin/refresh", "")
	if rec.Code != http.StatusOK {
		t.Fatalf("second POST refresh: %d %s", rec.Code, rec.Body)
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &res); err != nil {
		t.Fatal(err)
	}
	if res.Updated {
		t.Fatalf("expected updated=false when rev unchanged: %+v", res)
	}

	// Roll back swaps back to DefaultNixpkgsRev and pauses auto_update.
	rec = sendJSON(h, "POST", "/api/v1/vm-deps/pin/rollback", "")
	if rec.Code != http.StatusOK {
		t.Fatalf("POST rollback: %d %s", rec.Code, rec.Body)
	}
	var rolled struct {
		NixpkgsRev         string `json:"nixpkgs_rev"`
		PreviousNixpkgsRev string `json:"previous_nixpkgs_rev"`
		AutoUpdate         bool   `json:"auto_update"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &rolled); err != nil {
		t.Fatal(err)
	}
	if rolled.NixpkgsRev != vmdeps.DefaultNixpkgsRev || rolled.PreviousNixpkgsRev != newSHA || rolled.AutoUpdate || hookedRev != vmdeps.DefaultNixpkgsRev {
		t.Fatalf("unexpected rollback result: %+v hook=%q", rolled, hookedRev)
	}
}

func TestPersonaVMDepsAndChatApprovalDecisions(t *testing.T) {
	t.Parallel()
	ctx := context.Background()
	s, h := newServer(t)
	s.Runs = &runs.Service{Pool: s.Pool}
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
	assistant, err := agents.EnsureAssistant(ctx, s.Q, me.WorkspaceID)
	if err != nil {
		t.Fatalf("ensure assistant: %v", err)
	}
	chatRow, err := s.Q.CreateChatSession(ctx, store.CreateChatSessionParams{
		WorkspaceID: me.WorkspaceID,
		Title:       "VM Deps API Test",
		CreatedBy:   me.ID,
		AgentID:     assistant.ID,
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

func TestSpaceVMDepsCRUDAndApprovalCards(t *testing.T) {
	t.Parallel()
	ctx := context.Background()
	s, h := newServer(t)
	s.Runs = &runs.Service{Pool: s.Pool}
	if _, err := seed.Run(ctx, s.Pool, seed.Options{Demo: true}); err != nil {
		t.Fatal(err)
	}

	// 1. Create a Space with initial vm_deps.nix_packages (normalized & deduplicated).
	rec := sendJSON(h, "POST", "/api/v1/chat-spaces", `{"name":"Rust Lab","vm_deps":{"nix_packages":["nixpkgs#rustc","cargo","rustc"]}}`)
	if rec.Code != http.StatusCreated {
		t.Fatalf("POST /spaces: %d %s", rec.Code, rec.Body)
	}
	var created struct {
		ID     string `json:"id"`
		VMDeps struct {
			NixPackages []string `json:"nix_packages"`
		} `json:"vm_deps"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &created); err != nil {
		t.Fatal(err)
	}
	if len(created.VMDeps.NixPackages) != 2 || created.VMDeps.NixPackages[0] != "cargo" || created.VMDeps.NixPackages[1] != "rustc" {
		t.Fatalf("unexpected created space vm_deps: %+v", created.VMDeps)
	}
	spaceID := uuid.MustParse(created.ID)

	// 2. PATCH /chat-spaces/{id} updates vm_deps and rejects invalid attrs.
	rec = sendJSON(h, "PATCH", "/api/v1/chat-spaces/"+created.ID, `{"vm_deps":{"nix_packages":["rustc","../bad"]}}`)
	if rec.Code != http.StatusUnprocessableEntity {
		t.Fatalf("invalid space vm_deps = %d, want 422", rec.Code)
	}

	me, err := s.Q.GetLocalUser(ctx)
	if err != nil {
		t.Fatal(err)
	}
	assistant, err := agents.EnsureAssistant(ctx, s.Q, me.WorkspaceID)
	if err != nil {
		t.Fatal(err)
	}
	chatRow, err := s.Q.CreateChatSession(ctx, store.CreateChatSessionParams{
		WorkspaceID: me.WorkspaceID,
		Title:       "Space Packages Chat",
		CreatedBy:   me.ID,
		AgentID:     assistant.ID,
		Harness:     "local",
		Model:       "test",
		SpaceID:     &spaceID,
	})
	if err != nil {
		t.Fatal(err)
	}

	// 3. Pending space_packages proposal: approve with decision="space" updates chat_spaces.vm_deps
	// immediately as installed and queues a prewarm_package cache job.
	propReq, err := s.Q.CreateVMDependencyRequest(ctx, store.CreateVMDependencyRequestParams{
		WorkspaceID:    me.WorkspaceID,
		UserID:         me.ID,
		ChatID:         chatRow.ID,
		SpaceID:        &spaceID,
		Kind:           vmdeps.KindSpacePackages,
		Packages:       []string{"pkg-config"},
		RemovePackages: []string{"cargo"},
		FlakeRef:       "github:NixOS/nixpkgs/" + vmdeps.DefaultNixpkgsRev,
		Reason:         "Detected pkg-config in build.rs",
		State:          vmdeps.StatePending,
		Progress:       []byte(`{}`),
	})
	if err != nil {
		t.Fatal(err)
	}

	rec = sendJSON(h, "POST", "/api/v1/vm-dependency-requests/"+propReq.ID.String()+"/decide", `{"decision":"space"}`)
	if rec.Code != http.StatusOK {
		t.Fatalf("decide space_packages: %d %s", rec.Code, rec.Body)
	}
	if !containsAll(rec.Body.String(), `"state":"installed"`, `"decision_scope":"space"`, `"space_name":"Rust Lab"`) {
		t.Fatalf("expected immediate installed space_packages receipt, got %s", rec.Body.String())
	}

	spRow, err := s.Q.GetChatSpace(ctx, store.GetChatSpaceParams{ID: spaceID, WorkspaceID: me.WorkspaceID, UserID: me.ID})
	if err != nil {
		t.Fatal(err)
	}
	gotCfg := vmdeps.ParseSpaceConfig(spRow.VmDeps)
	if len(gotCfg.NixPackages) != 2 || gotCfg.NixPackages[0] != "pkg-config" || gotCfg.NixPackages[1] != "rustc" {
		t.Fatalf("space vm_deps after proposal approve = %v, want [pkg-config rustc]", gotCfg.NixPackages)
	}

	jobs, err := s.Q.ListRecentRunnerCacheJobs(ctx, me.WorkspaceID)
	if err != nil || len(jobs) == 0 || jobs[0].Op != "prewarm_package" || jobs[0].Target != "pkg-config" {
		t.Fatalf("expected queued prewarm_package job for pkg-config, err=%v jobs=%+v", err, jobs)
	}

	// 4. Pending nix_packages request approved with decision="space" persists to chat_spaces.vm_deps
	// while keeping state="approved" for runner materialization.
	pkgReq, err := s.Q.CreateVMDependencyRequest(ctx, store.CreateVMDependencyRequestParams{
		WorkspaceID: me.WorkspaceID,
		UserID:      me.ID,
		ChatID:      chatRow.ID,
		SpaceID:     &spaceID,
		Kind:        vmdeps.KindNixPackages,
		Packages:    []string{"go"},
		FlakeRef:    "github:NixOS/nixpkgs/" + vmdeps.DefaultNixpkgsRev,
		Reason:      "Run go test",
		State:       vmdeps.StatePending,
		Progress:    []byte(`{}`),
	})
	if err != nil {
		t.Fatal(err)
	}
	rec = sendJSON(h, "POST", "/api/v1/vm-dependency-requests/"+pkgReq.ID.String()+"/decide", `{"decision":"space"}`)
	if rec.Code != http.StatusOK {
		t.Fatalf("decide nix_packages space: %d %s", rec.Code, rec.Body)
	}
	if !containsAll(rec.Body.String(), `"state":"approved"`, `"decision_scope":"space"`) {
		t.Fatalf("expected approved nix_packages for runner claim, got %s", rec.Body.String())
	}
	spRow, err = s.Q.GetChatSpace(ctx, store.GetChatSpaceParams{ID: spaceID, WorkspaceID: me.WorkspaceID, UserID: me.ID})
	if err != nil {
		t.Fatal(err)
	}
	gotCfg = vmdeps.ParseSpaceConfig(spRow.VmDeps)
	if len(gotCfg.NixPackages) != 3 || gotCfg.NixPackages[0] != "go" || gotCfg.NixPackages[1] != "pkg-config" || gotCfg.NixPackages[2] != "rustc" {
		t.Fatalf("space vm_deps after nix_packages space approve = %v, want [go pkg-config rustc]", gotCfg.NixPackages)
	}

	// 5. Chat vm-dependencies response includes space_packages.
	rec = sendJSON(h, "GET", "/api/v1/chats/"+chatRow.ID.String()+"/vm-dependencies", "")
	if rec.Code != http.StatusOK || !containsAll(rec.Body.String(), `"space_packages":["go","pkg-config","rustc"]`) {
		t.Fatalf("expected space_packages in chat vm-dependencies response, got %d %s", rec.Code, rec.Body.String())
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
