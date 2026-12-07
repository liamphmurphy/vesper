package agentapi

import (
	"context"
	"encoding/json"
	"slices"
	"testing"
	"time"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
	"github.com/liamphmurphy/vesper/server/internal/vmdeps"
)

func TestVMDepsToolsAutoToolboxBlockingApprovalAndCapabilities(t *testing.T) {
	origPoll := vmDepPollInterval
	origApproveWait := vmDepApprovalWait
	origInstallWait := vmDepInstallWait
	vmDepPollInterval = 15 * time.Millisecond
	vmDepApprovalWait = 5 * time.Second
	vmDepInstallWait = 5 * time.Second
	t.Cleanup(func() {
		vmDepPollInterval = origPoll
		vmDepApprovalWait = origApproveWait
		vmDepInstallWait = origInstallWait
	})

	pool := testdb.New(t)
	ctx := context.Background()
	arts := &artifacts.Service{Pool: pool}
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: true, Artifacts: arts}); err != nil {
		t.Fatal(err)
	}
	q := store.New(pool)
	me, err := q.GetLocalUser(ctx)
	if err != nil {
		t.Fatal(err)
	}
	ag, err := agents.EnsureAssistant(ctx, q, me.WorkspaceID)
	if err != nil {
		t.Fatalf("ensure assistant: %v", err)
	}
	ags := []store.Agent{ag}

	// Pre-populate workspace toolbox with jq.
	wsCfg := vmdeps.DefaultWorkspaceConfig()
	wsCfg.ApprovedToolbox = []string{"jq"}
	rawWsCfg, _ := json.Marshal(wsCfg)
	if _, err := q.SetWorkspaceVMDepsConfig(ctx, store.SetWorkspaceVMDepsConfigParams{
		ID:           me.WorkspaceID,
		VmDepsConfig: rawWsCfg,
	}); err != nil {
		t.Fatal(err)
	}

	rawPersonaCfg, _ := json.Marshal(vmdeps.PersonaConfig{
		NixPolicy: vmdeps.NixPolicyAsk,
		Docker:    vmdeps.CapModeAsk,
		Unfree:    vmdeps.CapModeAsk,
		Mac:       vmdeps.CapModeOff,
	})
	persona, err := q.CreatePersona(ctx, store.CreatePersonaParams{
		WorkspaceID: me.WorkspaceID,
		UserID:      me.ID,
		Name:        "Systems",
		Tone:        "concise",
		Color:       "#5b8def",
		CanCode:     true,
		Repos:       []string{},
		VmDeps:      rawPersonaCfg,
	})
	if err != nil {
		t.Fatal(err)
	}
	runRow, err := q.CreateRun(ctx, store.CreateRunParams{
		WorkspaceID:  me.WorkspaceID,
		AgentID:      ags[0].ID,
		Mode:         "managed",
		State:        "running",
		ResolvedSpec: []byte(`{}`),
		Harness:      "local",
		Model:        "qwen2.5-coder",
		Purpose:      "chat",
	})
	if err != nil {
		t.Fatal(err)
	}
	chat, err := q.CreateChatSession(ctx, store.CreateChatSessionParams{
		WorkspaceID: me.WorkspaceID,
		Title:       "MCP VM Deps Test",
		CreatedBy:   me.ID,
		AgentID:     ags[0].ID,
		Harness:     "local",
		Model:       "qwen2.5-coder",
		PersonaID:   &persona.ID,
	})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := pool.Exec(ctx, `UPDATE chat_sessions SET current_run_id = $1 WHERE id = $2`, runRow.ID, chat.ID); err != nil {
		t.Fatal(err)
	}

	deps := Deps{Q: q}
	caller := agents.Caller{Agent: ags[0], RunID: &runRow.ID}

	// 1. list_installed_packages reports pinned nixpkgs + workspace toolbox.
	rawList, err := listInstalledPackagesTool(ctx, deps, caller, Empty{})
	if err != nil {
		t.Fatalf("list_installed_packages: %v", err)
	}
	listOut := rawList.(ListInstalledPackagesOut)
	if !slices.Equal(listOut.ApprovedToolbox, []string{"jq"}) {
		t.Fatalf("approved_toolbox = %v, want [jq]", listOut.ApprovedToolbox)
	}
	if listOut.PinnedNixpkgs["rev"] != vmdeps.DefaultNixpkgsRev || listOut.PinnedNixpkgs["auto_update"] != "true" || listOut.PinnedNixpkgs["refresh_interval_days"] != "14" {
		t.Fatalf("unexpected pinned nixpkgs metadata: %+v", listOut.PinnedNixpkgs)
	}

	// 2. Requesting a toolbox package bypasses user approval (inserts approved) and waits for runner install.
	doneRunner := make(chan error, 1)
	go func() {
		deadline := time.Now().Add(3 * time.Second)
		for time.Now().Before(deadline) {
			req, err := q.ClaimApprovedVMDependencyRequest(ctx)
			if err == nil {
				_ = q.UpsertChatVMGrant(ctx, store.UpsertChatVMGrantParams{
					ChatID: req.ChatID, Kind: "nix_package", Value: "jq", Scope: req.DecisionScope,
				})
				_, ferr := q.FinishVMDependencyRequest(ctx, store.FinishVMDependencyRequestParams{
					ID: req.ID, State: vmdeps.StateInstalled, Progress: []byte(`{"duration_ms":12,"message":"Installed from cache"}`),
				})
				doneRunner <- ferr
				return
			}
			time.Sleep(15 * time.Millisecond)
		}
		doneRunner <- context.DeadlineExceeded
	}()
	res, err := requestPackagesTool(ctx, deps, caller, RequestPackagesIn{
		Packages: []string{"nixpkgs#jq"},
		Reason:   "Parse API JSON output",
	})
	if err != nil {
		t.Fatalf("toolbox request_packages: %v", err)
	}
	if rerr := <-doneRunner; rerr != nil {
		t.Fatalf("simulated runner error: %v", rerr)
	}
	resMap := res.(map[string]any)
	if resMap["status"] != "installed" || resMap["decision_scope"] != vmdeps.ScopeToolbox {
		t.Fatalf("unexpected toolbox result: %+v", resMap)
	}

	// 3. Requesting jq again returns already_installed immediately without touching DB queue.
	res, err = requestPackagesTool(ctx, deps, caller, RequestPackagesIn{
		Packages: []string{"jq"},
		Reason:   "Parse JSON again",
	})
	if err != nil {
		t.Fatalf("already_installed request_packages: %v", err)
	}
	if res.(map[string]any)["status"] != "already_installed" {
		t.Fatalf("expected already_installed, got %+v", res)
	}

	// 4. Requesting a non-toolbox package blocks in pending until human approves + runner installs.
	doneHuman := make(chan error, 1)
	go func() {
		deadline := time.Now().Add(3 * time.Second)
		for time.Now().Before(deadline) {
			reqs, err := q.ListChatVMDependencyRequests(ctx, chat.ID)
			if err == nil {
				for _, r := range reqs {
					if r.State == vmdeps.StatePending && r.Kind == vmdeps.KindNixPackages {
						if _, err := q.DecideVMDependencyRequest(ctx, store.DecideVMDependencyRequestParams{
							ID: r.ID, State: vmdeps.StateApproved, DecisionScope: vmdeps.ScopeOnce,
							WorkspaceID: me.WorkspaceID, UserID: me.ID,
						}); err != nil {
							doneHuman <- err
							return
						}
						_, ferr := q.FinishVMDependencyRequest(ctx, store.FinishVMDependencyRequestParams{
							ID: r.ID, State: vmdeps.StateInstalled, Progress: []byte(`{"duration_ms":25,"message":"Installed rustc"}`),
						})
						doneHuman <- ferr
						return
					}
				}
			}
			time.Sleep(15 * time.Millisecond)
		}
		doneHuman <- context.DeadlineExceeded
	}()
	res, err = requestPackagesTool(ctx, deps, caller, RequestPackagesIn{
		Packages: []string{"rustc", "cargo"},
		Reason:   "Run cargo test",
	})
	if err != nil {
		t.Fatalf("approval request_packages: %v", err)
	}
	if herr := <-doneHuman; herr != nil {
		t.Fatalf("simulated approval error: %v", herr)
	}
	if res.(map[string]any)["status"] != "installed" {
		t.Fatalf("expected installed after approval, got %+v", res)
	}

	// 5. Requesting vm:docker (ask) blocks until denied and returns status=denied cleanly.
	doneDeny := make(chan error, 1)
	go func() {
		deadline := time.Now().Add(3 * time.Second)
		for time.Now().Before(deadline) {
			reqs, err := q.ListChatVMDependencyRequests(ctx, chat.ID)
			if err == nil {
				for _, r := range reqs {
					if r.State == vmdeps.StatePending && r.Kind == vmdeps.KindCapability {
						_, derr := q.DecideVMDependencyRequest(ctx, store.DecideVMDependencyRequestParams{
							ID: r.ID, State: vmdeps.StateDenied, DecisionScope: vmdeps.ScopeDeny,
							WorkspaceID: me.WorkspaceID, UserID: me.ID,
						})
						doneDeny <- derr
						return
					}
				}
			}
			time.Sleep(15 * time.Millisecond)
		}
		doneDeny <- context.DeadlineExceeded
	}()
	res, err = requestPackagesTool(ctx, deps, caller, RequestPackagesIn{
		Capability: vmdeps.CapDocker,
		Reason:     "Run Testcontainers",
	})
	if err != nil {
		t.Fatalf("capability request_packages: %v", err)
	}
	if derr := <-doneDeny; derr != nil {
		t.Fatalf("simulated deny error: %v", derr)
	}
	if res.(map[string]any)["status"] != "denied" {
		t.Fatalf("expected denied, got %+v", res)
	}

	// 6. Requesting vm:mac (off on persona) is rejected immediately.
	if _, err := requestPackagesTool(ctx, deps, caller, RequestPackagesIn{
		Capability: vmdeps.CapMac,
		Reason:     "Build Swift",
	}); err == nil {
		t.Fatalf("expected conflict error when capability is off on persona")
	}

	// 7. Invalid attr name is rejected before touching DB.
	if _, err := requestPackagesTool(ctx, deps, caller, RequestPackagesIn{
		Packages: []string{"../escape"},
		Reason:   "bad attr",
	}); err == nil {
		t.Fatalf("expected validation error for invalid nixpkgs attr")
	}
}

func TestVMDepsSpacePackagesProposalAndAutoApprove(t *testing.T) {
	origPoll := vmDepPollInterval
	origApproveWait := vmDepApprovalWait
	origInstallWait := vmDepInstallWait
	vmDepPollInterval = 15 * time.Millisecond
	vmDepApprovalWait = 5 * time.Second
	vmDepInstallWait = 5 * time.Second
	t.Cleanup(func() {
		vmDepPollInterval = origPoll
		vmDepApprovalWait = origApproveWait
		vmDepInstallWait = origInstallWait
	})

	pool := testdb.New(t)
	ctx := context.Background()
	arts := &artifacts.Service{Pool: pool}
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: true, Artifacts: arts}); err != nil {
		t.Fatal(err)
	}
	q := store.New(pool)
	me, err := q.GetLocalUser(ctx)
	if err != nil {
		t.Fatal(err)
	}
	ag, err := agents.EnsureAssistant(ctx, q, me.WorkspaceID)
	if err != nil {
		t.Fatal(err)
	}

	rawSpaceCfg, _ := json.Marshal(vmdeps.SpaceConfig{NixPackages: []string{"rustc"}})
	space, err := q.CreateChatSpace(ctx, store.CreateChatSpaceParams{
		WorkspaceID:  me.WorkspaceID,
		UserID:       me.ID,
		Name:         "Systems Space",
		Color:        "blue",
		ConnectorIds: []uuid.UUID{},
		SpaceMemory:  true,
		VmDeps:       rawSpaceCfg,
	})
	if err != nil {
		t.Fatal(err)
	}

	rawPersonaCfg, _ := json.Marshal(vmdeps.PersonaConfig{
		NixPolicy: vmdeps.NixPolicyAsk,
		Docker:    vmdeps.CapModeOff,
		Unfree:    vmdeps.CapModeOff,
		Mac:       vmdeps.CapModeOff,
	})
	persona, err := q.CreatePersona(ctx, store.CreatePersonaParams{
		WorkspaceID: me.WorkspaceID,
		UserID:      me.ID,
		Name:        "Judy",
		Tone:        "concise",
		Color:       "#5b8def",
		CanCode:     true,
		Repos:       []string{},
		VmDeps:      rawPersonaCfg,
	})
	if err != nil {
		t.Fatal(err)
	}
	runRow, err := q.CreateRun(ctx, store.CreateRunParams{
		WorkspaceID:  me.WorkspaceID,
		AgentID:      ag.ID,
		Mode:         "managed",
		State:        "running",
		ResolvedSpec: []byte(`{}`),
		Harness:      "local",
		Model:        "qwen2.5-coder",
		Purpose:      "chat",
	})
	if err != nil {
		t.Fatal(err)
	}
	chat, err := q.CreateChatSession(ctx, store.CreateChatSessionParams{
		WorkspaceID: me.WorkspaceID,
		Title:       "Space VM Deps Test",
		CreatedBy:   me.ID,
		AgentID:     ag.ID,
		Harness:     "local",
		Model:       "qwen2.5-coder",
		PersonaID:   &persona.ID,
		SpaceID:     &space.ID,
	})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := pool.Exec(ctx, `UPDATE chat_sessions SET current_run_id = $1 WHERE id = $2`, runRow.ID, chat.ID); err != nil {
		t.Fatal(err)
	}

	deps := Deps{Q: q}
	caller := agents.Caller{Agent: ag, RunID: &runRow.ID}

	// 1. list_installed_packages reports space_packages and space_name.
	rawList, err := listInstalledPackagesTool(ctx, deps, caller, Empty{})
	if err != nil {
		t.Fatalf("list_installed_packages: %v", err)
	}
	listOut := rawList.(ListInstalledPackagesOut)
	if listOut.SpaceName != "Systems Space" || !slices.Equal(listOut.SpacePackages, []string{"rustc"}) {
		t.Fatalf("expected space_name='Systems Space' and space_packages=[rustc], got %q %v", listOut.SpaceName, listOut.SpacePackages)
	}

	// 2. propose_space_packages stages a non-blocking pending space_packages request.
	propRes, err := proposeSpacePackagesTool(ctx, deps, caller, ProposeSpacePackagesIn{
		Packages: []string{"cargo", "pkg-config"},
		Reason:   "Detected Cargo.toml in attached repository",
	})
	if err != nil {
		t.Fatalf("propose_space_packages: %v", err)
	}
	propMap := propRes.(map[string]any)
	if propMap["state"] != vmdeps.StatePending || propMap["space_name"] != "Systems Space" {
		t.Fatalf("unexpected proposal result: %+v", propMap)
	}
	reqs, err := q.ListChatVMDependencyRequests(ctx, chat.ID)
	if err != nil || len(reqs) != 1 || reqs[0].Kind != vmdeps.KindSpacePackages || reqs[0].SpaceID == nil || *reqs[0].SpaceID != space.ID {
		t.Fatalf("unexpected stored proposal rows: err=%v rows=%+v", err, reqs)
	}

	// 3. No-op proposal returns no_changes without creating another row.
	noopRes, err := proposeSpacePackagesTool(ctx, deps, caller, ProposeSpacePackagesIn{
		Packages: []string{"rustc"},
		Reason:   "Already configured",
	})
	if err != nil {
		t.Fatalf("no-op propose_space_packages: %v", err)
	}
	if noopRes.(map[string]any)["status"] != "no_changes" {
		t.Fatalf("expected no_changes, got %+v", noopRes)
	}

	// 4. request_packages for a package in Space toolchain auto-approves with ScopeSpace.
	doneInstall := make(chan error, 1)
	go func() {
		deadline := time.Now().Add(3 * time.Second)
		for time.Now().Before(deadline) {
			req, cerr := q.ClaimApprovedVMDependencyRequest(ctx)
			if cerr == nil {
				if req.DecisionScope != vmdeps.ScopeSpace {
					doneInstall <- context.Canceled
					return
				}
				_ = q.UpsertChatVMGrant(ctx, store.UpsertChatVMGrantParams{
					ChatID: chat.ID,
					Kind:   "nix_package",
					Value:  "rustc",
					Scope:  req.DecisionScope,
				})
				_, ferr := q.FinishVMDependencyRequest(ctx, store.FinishVMDependencyRequestParams{
					ID:       req.ID,
					State:    vmdeps.StateInstalled,
					Progress: []byte(`{"duration_ms":25,"cache_hits":1,"message":"Space hit"}`),
				})
				doneInstall <- ferr
				return
			}
			time.Sleep(15 * time.Millisecond)
		}
		doneInstall <- context.DeadlineExceeded
	}()
	reqRes, err := requestPackagesTool(ctx, deps, caller, RequestPackagesIn{
		Packages: []string{"rustc"},
		Reason:   "Compile crate",
	})
	if err != nil {
		t.Fatalf("space-approved request_packages: %v", err)
	}
	if ierr := <-doneInstall; ierr != nil {
		t.Fatalf("simulated runner install error: %v", ierr)
	}
	if reqRes.(map[string]any)["status"] != "installed" {
		t.Fatalf("expected installed, got %+v", reqRes)
	}
}
