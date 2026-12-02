package customapps

import (
	"context"
	"io"
	"strings"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

func TestManifestNixPackagesAutoRequestsCapabilities(t *testing.T) {
	m, err := NormalizeManifest(Manifest{
		Entry:       "app.tsx",
		NixPackages: []string{"python3", "duckdb", "python3Packages.pandas", "python3"},
	}, map[string]string{"app.tsx": "export default () => null;"})
	if err != nil {
		t.Fatalf("NormalizeManifest valid nix_packages: %v", err)
	}
	if len(m.NixPackages) != 3 {
		t.Fatalf("deduped nix_packages = %v, want 3 items", m.NixPackages)
	}
	for _, pkg := range []string{"python3", "duckdb", "python3Packages.pandas"} {
		if got := m.RequestedCapabilities["nix:"+pkg]; got != agentdef.RequiresApproval {
			t.Fatalf("RequestedCapabilities[nix:%s] = %q, want requires_approval", pkg, got)
		}
	}
	// DefaultCapabilities never auto-grants nix packages.
	caps := DefaultCapabilities(m.RequestedCapabilities)
	for _, pkg := range m.NixPackages {
		if caps["nix:"+pkg] != agentdef.RequiresApproval {
			t.Fatalf("DefaultCapabilities[nix:%s] = %q, want requires_approval", pkg, caps["nix:"+pkg])
		}
	}
	// Reject embedded ".." in package names.
	if _, err := ValidNixPackage("python3..bad"); err == nil {
		t.Fatal("expected python3..bad to fail ValidNixPackage")
	}
}

func TestNixProfileSyncMaterializesOnlyApprovedAndRestoresPolicy(t *testing.T) {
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

	app, err := svc.Create(ctx, u.WorkspaceID, u.ID, CreateInput{
		Slug: "polyglot-finance",
		Name: "Polyglot Finance",
		Manifest: &Manifest{
			Entry:       "app.tsx",
			NixPackages: []string{"python3", "duckdb"},
		},
		Files: map[string]string{
			"app.tsx":          "export default () => null;",
			"scripts/parse.py": "print('parsed')",
		},
	})
	if err != nil {
		t.Fatalf("Create: %v", err)
	}

	// Before approval: both packages are pending; sync does not install anything.
	st, err := svc.SyncNixProfile(ctx, u.WorkspaceID, u.ID, app.Slug)
	if err != nil {
		t.Fatalf("SyncNixProfile before approval: %v", err)
	}
	if st.Materialized || len(st.Packages) != 0 || len(st.PendingApproval) != 2 {
		t.Fatalf("unexpected pre-approval status: %+v", st)
	}
	if len(vm.execReqs) != 0 {
		t.Fatalf("unapproved packages triggered %d VM execs, want 0", len(vm.execReqs))
	}

	// Approve only python3; leave duckdb pending.
	if _, err := svc.SetCapabilities(ctx, u.WorkspaceID, u.ID, app.Slug, Capabilities{
		"nix:python3": agentdef.Allowed,
		"nix:duckdb":  agentdef.RequiresApproval,
	}); err != nil {
		t.Fatalf("SetCapabilities: %v", err)
	}

	wantHash := nixProfileHash("nixpkgs", []string{"python3"})
	vm.onStart = func(req VMExecRequest, _ *io.PipeReader, stdout, _ *io.PipeWriter, _ <-chan struct{}) int {
		cmd := req.Argv[len(req.Argv)-1]
		if strings.Contains(cmd, "duckdb") {
			t.Errorf("unapproved package duckdb leaked into sync script: %s", cmd)
			return 1
		}
		if !strings.Contains(cmd, "profile install") || !strings.Contains(cmd, "nixpkgs#python3") {
			t.Errorf("sync script missing python3 profile install: %s", cmd)
			return 1
		}
		vm.mu.Lock()
		vm.files[guestNixProfileHashPath] = []byte(wantHash + "\n")
		vm.files[guestNixProfilePkgsPath] = []byte("python3\n")
		vm.mu.Unlock()
		_, _ = io.WriteString(stdout, "installed\n")
		return 0
	}

	st, err = svc.SyncNixProfile(ctx, u.WorkspaceID, u.ID, app.Slug)
	if err != nil {
		t.Fatalf("SyncNixProfile after python3 approval: %v", err)
	}
	if !st.Materialized || len(st.Packages) != 1 || st.Packages[0] != "python3" || len(st.PendingApproval) != 1 || st.PendingApproval[0] != "duckdb" {
		t.Fatalf("unexpected post-sync status: %+v", st)
	}

	vm.mu.Lock()
	if len(vm.execReqs) != 1 {
		t.Fatalf("expected 1 sync VM exec, got %d", len(vm.execReqs))
	}
	if vm.execReqs[0].App.AllowPublic || !vm.execReqs[0].App.AllowCacheUpstream {
		t.Fatalf("sync VM policy = %+v, want AllowPublic=false AllowCacheUpstream=true", vm.execReqs[0].App)
	}
	// Verify SyncAppVMPolicy restored AllowCacheUpstream=false afterward.
	if len(vm.synced) == 0 || vm.synced[len(vm.synced)-1].AllowCacheUpstream {
		t.Fatalf("expected SyncAppVMPolicy to restore AllowCacheUpstream=false, got %+v", vm.synced)
	}
	vm.mu.Unlock()

	// Second sync sees matching .vesper-nix-profile.hash and performs 0 VM execs.
	st2, err := svc.SyncNixProfile(ctx, u.WorkspaceID, u.ID, app.Slug)
	if err != nil || !st2.Materialized {
		t.Fatalf("second SyncNixProfile = %+v, %v", st2, err)
	}
	if len(vm.execReqs) != 1 {
		t.Fatalf("second sync unexpectedly ran VM exec (total %d)", len(vm.execReqs))
	}

	// Revoking python3 cleans up /workspace/.vesper-nix-profile*.
	if _, err := svc.SetCapabilities(ctx, u.WorkspaceID, u.ID, app.Slug, Capabilities{
		"nix:python3": agentdef.Denied,
	}); err != nil {
		t.Fatalf("revoke python3: %v", err)
	}
	st3, err := svc.SyncNixProfile(ctx, u.WorkspaceID, u.ID, app.Slug)
	if err != nil || st3.Materialized {
		t.Fatalf("post-revoke SyncNixProfile = %+v, %v", st3, err)
	}
	vm.mu.Lock()
	unlinkedProfile := false
	for _, batch := range vm.unlinked {
		for _, p := range batch {
			if p == guestNixProfilePath {
				unlinkedProfile = true
			}
		}
	}
	vm.mu.Unlock()
	if !unlinkedProfile {
		t.Fatalf("expected revoking all nix packages to unlink %s, got %+v", guestNixProfilePath, vm.unlinked)
	}
}

func TestNixVMFastPathProfileExecAndAppFileStaging(t *testing.T) {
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

	app, err := svc.Create(ctx, u.WorkspaceID, u.ID, CreateInput{
		Slug:  "staging-app",
		Name:  "Staging App",
		Files: map[string]string{"app.tsx": "export default () => null;", "scripts/calc.py": "print('hi')"},
	})
	if err != nil {
		t.Fatalf("Create: %v", err)
	}

	vm.onStart = func(req VMExecRequest, _ *io.PipeReader, stdout, _ *io.PipeWriter, _ <-chan struct{}) int {
		_, _ = io.WriteString(stdout, "done\n")
		return 0
	}

	job, err := svc.Nix.Run(ctx, app.ID, app.Slug, nil, NixStartInput{
		Packages: []string{"python3", "python3Packages.pandas"},
		Command:  "python3",
		Args:     []string{".app/scripts/calc.py"},
		Files:    map[string]string{"input.csv": "a,b\n1,2\n"},
		AppFiles: map[string]string{"scripts/calc.py": "print('hi')"},
	})
	if err != nil || job.State != "done" {
		t.Fatalf("Nix.Run = %+v, %v", job, err)
	}

	vm.mu.Lock()
	defer vm.mu.Unlock()
	if len(vm.execReqs) != 1 {
		t.Fatalf("expected 1 exec, got %d", len(vm.execReqs))
	}
	req := vm.execReqs[0]
	cmd := req.Argv[len(req.Argv)-1]
	if !strings.Contains(cmd, guestNixProfilePath+"/bin") || !strings.Contains(cmd, "PYTHONPATH") || !strings.Contains(cmd, "nix --extra-experimental-features") {
		t.Fatalf("expected fast-path profile check + PYTHONPATH + nix shell fallback, got:\n%s", cmd)
	}
	if !strings.HasSuffix(req.Env["VESPER_APP_DIR"], "/.app") {
		t.Fatalf("VESPER_APP_DIR = %q, want .../.app", req.Env["VESPER_APP_DIR"])
	}
	var sawInput, sawAppScript bool
	for _, f := range req.Files {
		if strings.HasSuffix(f.Path, "/input.csv") {
			sawInput = true
		}
		if strings.HasSuffix(f.Path, "/.app/scripts/calc.py") && f.Mode == 0o444 {
			sawAppScript = true
		}
	}
	if !sawInput || !sawAppScript {
		t.Fatalf("missing staged files: sawInput=%v sawAppScript=%v files=%+v", sawInput, sawAppScript, req.Files)
	}

	// Reject inline files targeting reserved directories (.app or .mounts).
	if _, err := validateNixInlineFiles(map[string]string{".app/evil.py": "x"}); err == nil {
		t.Fatal("expected .app inline file to be rejected")
	}
	if _, err := validateNixInlineFiles(map[string]string{".mounts/foo": "x"}); err == nil {
		t.Fatal("expected .mounts inline file to be rejected")
	}
}
