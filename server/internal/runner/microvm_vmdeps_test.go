package runner

import (
	"context"
	"encoding/json"
	"io"
	"net"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/guestproto"
	"github.com/liamphmurphy/vesper/server/internal/runner/microvm"
	"github.com/liamphmurphy/vesper/server/internal/vmdeps"
)

func TestMicroVMRunMountsPersistentNixStartsDaemonAndPinsRegistry(t *testing.T) {
	t.Parallel()
	var mu sync.Mutex
	var startedNixDaemon int
	files := map[string][]byte{}
	var execReqs []guestproto.ExecReq

	drv := &microvm.MemDriver{Handler: func(_ context.Context, conn net.Conn) {
		f, err := guestproto.ReadFrame(conn)
		if err != nil {
			return
		}
		var req guestproto.Request
		_ = json.Unmarshal(f.Data, &req)
		reply := func(resp guestproto.Response) {
			resp.ID = f.ID
			raw, _ := json.Marshal(resp)
			_ = guestproto.WriteFrame(conn, guestproto.Frame{Type: guestproto.FrameResp, ID: f.ID, Data: raw})
		}
		switch req.Op {
		case guestproto.OpStartNixDaemon:
			mu.Lock()
			startedNixDaemon++
			mu.Unlock()
			reply(guestproto.Response{})
		case guestproto.OpWriteFiles:
			var in guestproto.WriteFilesReq
			_ = json.Unmarshal(req.V, &in)
			mu.Lock()
			for _, fw := range in.Files {
				files[fw.Path] = fw.Data
			}
			mu.Unlock()
			reply(guestproto.Response{})
		case guestproto.OpReadFile:
			var in guestproto.ReadFileReq
			_ = json.Unmarshal(req.V, &in)
			if strings.HasSuffix(in.Path, "manifest.json") {
				data := []byte(`{"version":2,"elements":[{"attrPath":"legacyPackages.aarch64-linux.rustc","originalUrl":"flake:nixpkgs"}]}`)
				reply(guestproto.Response{})
				_ = guestproto.WriteFrame(conn, guestproto.Frame{Type: guestproto.FrameFileChunk, ID: f.ID, Data: data})
				_ = guestproto.WriteFrame(conn, guestproto.Frame{Type: guestproto.FrameFileEOF, ID: f.ID})
				return
			}
			reply(guestproto.Response{Err: "not found"})
		case guestproto.OpExecStart:
			var in guestproto.ExecReq
			_ = json.Unmarshal(req.V, &in)
			mu.Lock()
			for _, fw := range in.Files {
				files[fw.Path] = fw.Data
			}
			execReqs = append(execReqs, in)
			mu.Unlock()
			reply(guestproto.Response{})
			ex, _ := json.Marshal(guestproto.ExecExit{Code: 0})
			_ = guestproto.WriteFrame(conn, guestproto.Frame{Type: guestproto.FrameExecExit, ID: f.ID, Data: ex})
		default:
			reply(guestproto.Response{})
		}
	}}

	cs, err := microvm.NewCacheStore(microvm.CacheStoreConfig{Dir: t.TempDir()})
	if err != nil {
		t.Fatal(err)
	}
	stateDir := t.TempDir()
	b := &MicroVM{
		Driver:             drv,
		StateDir:           stateDir,
		KernelPath:         "/k",
		RootfsPath:         "/r",
		CacheStore:         cs,
		NixpkgsRev:         vmdeps.DefaultNixpkgsRev,
		MemoryMB:           512,
		TestWorkspaceBytes: 2 << 20,
		TestHomeBytes:      2 << 20,
		TestDockerBytes:    2 << 20,
		TestNixBytes:       2 << 20,
	}
	t.Cleanup(func() { _ = b.Close() })

	ctx := context.Background()
	p, err := b.Start(ctx, "nix-run", ExecSpec{Name: "t1", Argv: []string{"true"}})
	if err != nil {
		t.Fatalf("Start: %v", err)
	}
	_, _ = io.Copy(io.Discard, p.Stdout())
	_, _ = io.Copy(io.Discard, p.Stderr())
	if code, err := p.Wait(); err != nil || code != 0 {
		t.Fatalf("Wait: code=%d err=%v", code, err)
	}

	// Verify persistent nix.ext4 created and attached to run VM drives.
	nixDisk := filepath.Join(stateDir, "runs", "nix-run", "nix.ext4")
	if _, err := os.Stat(nixDisk); err != nil {
		t.Fatalf("expected persistent nix.ext4 at %s: %v", nixDisk, err)
	}
	cfgs := drv.Configs()
	if len(cfgs) == 0 {
		t.Fatal("expected VM boot config")
	}
	hasNixDrive := false
	for _, d := range cfgs[0].Drives {
		if d.Path == nixDisk && !d.ReadOnly {
			hasNixDrive = true
		}
	}
	if !hasNixDrive {
		t.Fatalf("nix.ext4 not attached to VM drives: %+v", cfgs[0].Drives)
	}

	mu.Lock()
	daemonStarts := startedNixDaemon
	regJSON := string(files["/etc/nix/registry.json"])
	nixConf := string(files["/etc/nix/nix.conf"])
	turnEnv := execReqs[0].Env
	mu.Unlock()

	if daemonStarts < 1 {
		t.Fatalf("expected StartNixDaemon at VM boot, got %d", daemonStarts)
	}
	if !strings.Contains(regJSON, vmdeps.DefaultNixpkgsRev) {
		t.Fatalf("expected pinned rev in /etc/nix/registry.json, got %q", regJSON)
	}
	if !strings.Contains(nixConf, "extra-substituters = http://cache.vesper.internal/nix") {
		t.Fatalf("expected cache substituter in nix.conf, got %q", nixConf)
	}
	if turnEnv["NIX_REMOTE"] != "daemon" {
		t.Fatalf("turn env NIX_REMOTE = %q, want daemon", turnEnv["NIX_REMOTE"])
	}

	// InstallNixPackages invokes nix profile install inside the VM with NIX_REMOTE=daemon
	// and honors allowUnfree.
	prog, err := b.InstallNixPackages(ctx, "nix-run", "github:NixOS/nixpkgs/"+vmdeps.DefaultNixpkgsRev, []string{"rustc", "cargo"}, true)
	if err != nil {
		t.Fatalf("InstallNixPackages: %v", err)
	}
	if len(prog.Packages) != 2 {
		t.Fatalf("progress packages = %+v, want 2", prog.Packages)
	}

	mu.Lock()
	lastExec := execReqs[len(execReqs)-1]
	mu.Unlock()
	if !slices.Contains(lastExec.Argv, "--impure") || lastExec.Env["NIXPKGS_ALLOW_UNFREE"] != "1" {
		t.Fatalf("expected unfree flags/env in install exec, got argv=%v env=%v", lastExec.Argv, lastExec.Env)
	}

	installed, err := b.ListRunNixPackages(ctx, "nix-run")
	if err != nil {
		t.Fatalf("ListRunNixPackages: %v", err)
	}
	if len(installed) != 1 || installed[0] != "nixpkgs#rustc" {
		t.Fatalf("ListRunNixPackages = %v, want [nixpkgs#rustc]", installed)
	}
}
