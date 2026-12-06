package customapps

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	"io"
	"slices"
	"sort"
	"strings"
	"sync"
	"time"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
)

const (
	guestNixProfilePath     = "/workspace/.vesper-nix-profile"
	guestNixProfileHashPath = "/workspace/.vesper-nix-profile.hash"
	guestNixProfilePkgsPath = "/workspace/.vesper-nix-profile.pkgs"
	nixProfileSyncTimeout   = 15 * time.Minute
)

// NixProfileStatus reports the materialization state of an app's manifest
// nix_packages inside its persistent microVM profile.
type NixProfileStatus struct {
	Materialized    bool     `json:"materialized"`
	Packages        []string `json:"packages"`
	PendingApproval []string `json:"pending_approval"`
	ProfileHash     string   `json:"profile_hash,omitempty"`
	Message         string   `json:"message,omitempty"`
}

// PartitionNixPackages splits a manifest's nix_packages list into packages
// explicitly allowed by caps (sorted, deduplicated) and packages still awaiting
// user approval or denied.
func PartitionNixPackages(manifestPkgs []string, caps Capabilities) (approved []string, pending []string) {
	seen := make(map[string]struct{}, len(manifestPkgs))
	approved = []string{}
	pending = []string{}
	for _, raw := range manifestPkgs {
		pkg, err := ValidNixPackage(raw)
		if err != nil {
			continue
		}
		if _, dup := seen[pkg]; dup {
			continue
		}
		seen[pkg] = struct{}{}
		if ModeFor(caps, "nix:"+pkg) == agentdef.Allowed {
			approved = append(approved, pkg)
		} else {
			pending = append(pending, pkg)
		}
	}
	sort.Strings(approved)
	sort.Strings(pending)
	return approved, pending
}

func nixProfileHash(flakeRef string, approved []string) string {
	if len(approved) == 0 {
		return ""
	}
	sorted := append([]string(nil), approved...)
	sort.Strings(sorted)
	h := sha256.New()
	_, _ = io.WriteString(h, strings.TrimSpace(flakeRef))
	_, _ = io.WriteString(h, "\n")
	for _, p := range sorted {
		_, _ = io.WriteString(h, p)
		_, _ = io.WriteString(h, "\n")
	}
	return hex.EncodeToString(h.Sum(nil))[:24]
}

// ProfileStatus returns the non-blocking status of an app's pre-materialized
// Nix profile without cold-booting an idle microVM.
func (n *Nix) ProfileStatus(ctx context.Context, appID uuid.UUID, caps Capabilities, manifestPkgs []string) NixProfileStatus {
	approved, pending := PartitionNixPackages(manifestPkgs, caps)
	wantHash := nixProfileHash(n.flakeRef(), approved)
	st := NixProfileStatus{
		Packages:        approved,
		PendingApproval: pending,
		ProfileHash:     wantHash,
	}
	if len(approved) == 0 {
		if len(pending) > 0 {
			st.Message = "approve nix_packages in Permissions before syncing profile"
		}
		return st
	}
	if n == nil {
		return st
	}
	n.mu.Lock()
	cachedHash := n.profileHashes[appID]
	n.mu.Unlock()
	if cachedHash != "" && cachedHash == wantHash {
		st.Materialized = true
		return st
	}
	if vm := n.vm(); vm != nil && appID != uuid.Nil {
		vmSt := vm.AppVMStatus(appID)
		if vmSt.State == VMStateRunning {
			if raw, err := vm.ReadAppVMFile(ctx, VMAppSpec{AppID: appID}, guestNixProfileHashPath, 128); err == nil {
				if strings.TrimSpace(string(raw)) == wantHash {
					n.recordProfileHash(appID, wantHash)
					st.Materialized = true
				}
			}
		}
	}
	return st
}

func (n *Nix) recordProfileHash(appID uuid.UUID, hash string) {
	if n == nil || appID == uuid.Nil {
		return
	}
	n.mu.Lock()
	if n.profileHashes == nil {
		n.profileHashes = make(map[uuid.UUID]string)
	}
	if hash == "" {
		delete(n.profileHashes, appID)
	} else {
		n.profileHashes[appID] = hash
	}
	n.mu.Unlock()
}

func (n *Nix) lockProfileSync(appID uuid.UUID) func() {
	n.profileSyncMu.Lock()
	if n.profileSyncLocks == nil {
		n.profileSyncLocks = make(map[uuid.UUID]*profileSyncLock)
	}
	lk, ok := n.profileSyncLocks[appID]
	if !ok {
		lk = &profileSyncLock{}
		n.profileSyncLocks[appID] = lk
	}
	lk.refs++
	n.profileSyncMu.Unlock()

	lk.mu.Lock()
	return func() {
		lk.mu.Unlock()
		n.profileSyncMu.Lock()
		lk.refs--
		if lk.refs == 0 && n.profileSyncLocks[appID] == lk {
			delete(n.profileSyncLocks, appID)
		}
		n.profileSyncMu.Unlock()
	}
}

// SyncProfile pre-materializes an app's approved manifest nix_packages into
// /workspace/.vesper-nix-profile inside the app's persistent microVM so
// subsequent nix.run/nix.start invocations skip `nix shell` evaluation and run
// offline in milliseconds.
func (n *Nix) SyncProfile(ctx context.Context, appID uuid.UUID, slug string, mounts Mounts, caps Capabilities, manifestPkgs []string) (NixProfileStatus, error) {
	if n == nil {
		return NixProfileStatus{}, apperr.Conflict("nix package runner is unavailable")
	}
	if appID == uuid.Nil {
		return NixProfileStatus{}, apperr.Invalid("app_id", "custom app id is required")
	}
	unlock := n.lockProfileSync(appID)
	defer unlock()
	if err := ctx.Err(); err != nil {
		return NixProfileStatus{}, fmt.Errorf("sync Nix profile: %w", err)
	}
	approved, pending := PartitionNixPackages(manifestPkgs, caps)
	wantHash := nixProfileHash(n.flakeRef(), approved)

	vm := n.vm()
	if len(approved) == 0 {
		n.recordProfileHash(appID, "")
		if vm != nil {
			_ = vm.UnlinkAppVMPaths(ctx, VMAppSpec{AppID: appID, Slug: slug, Mounts: mounts}, []string{
				guestNixProfilePath,
				guestNixProfileHashPath,
				guestNixProfilePkgsPath,
			}, true)
		}
		msg := "no Nix packages declared"
		if len(pending) > 0 {
			msg = fmt.Sprintf("%d package(s) awaiting approval in Permissions", len(pending))
		}
		return NixProfileStatus{
			Materialized:    false,
			Packages:        approved,
			PendingApproval: pending,
			Message:         msg,
		}, nil
	}

	if vm == nil {
		// Host-mode resolver (explicit opt-in only, primarily tests): pre-warm resolvePackage cache.
		if n.Resolve != nil && hostNixAllowed(n.AllowHostFallback) {
			for _, pkg := range approved {
				if _, err := n.resolvePackage(ctx, pkg); err != nil {
					return NixProfileStatus{}, err
				}
			}
			n.recordProfileHash(appID, wantHash)
			return NixProfileStatus{
				Materialized:    true,
				Packages:        approved,
				PendingApproval: pending,
				ProfileHash:     wantHash,
				Message:         "resolved approved Nix packages",
			}, nil
		}
		return NixProfileStatus{}, apperr.Conflict("Nix profile pre-materialization requires an isolated microVM backend")
	}

	allowPublic := ModeFor(caps, "app.http:outbound") == agentdef.Allowed
	syncSpec := VMAppSpec{
		AppID:              appID,
		Slug:               slug,
		Mounts:             mounts,
		AllowPublic:        allowPublic,
		AllowCacheUpstream: true,
	}
	// Restore runtime policy (AllowCacheUpstream=false) as soon as Vesper's own
	// profile materialization finishes so untrusted app code never inherits
	// upstream cache access when AllowPublic is false.
	defer func() {
		_ = vm.SyncAppVMPolicy(context.WithoutCancel(ctx), VMAppSpec{
			AppID:              appID,
			Slug:               slug,
			Mounts:             mounts,
			AllowPublic:        allowPublic,
			AllowCacheUpstream: false,
		})
	}()

	// Fast no-op check when the persistent profile already matches wantHash.
	if raw, err := vm.ReadAppVMFile(ctx, syncSpec, guestNixProfileHashPath, 128); err == nil {
		if strings.TrimSpace(string(raw)) == wantHash {
			n.recordProfileHash(appID, wantHash)
			return NixProfileStatus{
				Materialized:    true,
				Packages:        approved,
				PendingApproval: pending,
				ProfileHash:     wantHash,
				Message:         "profile already up to date",
			}, nil
		}
	}

	tctx, cancel := context.WithTimeout(ctx, nixProfileSyncTimeout)
	defer cancel()

	flakeRef := n.flakeRef()
	var script strings.Builder
	script.WriteString("set -e\n")
	script.WriteString("mkdir -p /workspace /tmp/vesper-nix-sync-home/.cache /tmp/vesper-nix-sync-home/.config\n")
	script.WriteString("rm -rf " + shellQuote(guestNixProfilePath+".next") + " " + shellQuote(guestNixProfilePath+".next-") + "*\n")
	script.WriteString("nix --extra-experimental-features 'nix-command flakes' profile install --profile " + shellQuote(guestNixProfilePath+".next"))
	for _, pkg := range approved {
		script.WriteByte(' ')
		script.WriteString(shellQuote(flakeRef + "#" + pkg))
	}
	script.WriteByte('\n')
	script.WriteString("rm -rf " + shellQuote(guestNixProfilePath) + "\n")
	script.WriteString("mv " + shellQuote(guestNixProfilePath+".next") + " " + shellQuote(guestNixProfilePath) + "\n")
	script.WriteString("printf '%s\\n' " + shellQuote(wantHash) + " > " + shellQuote(guestNixProfileHashPath) + "\n")
	script.WriteString("printf '%s\\n'")
	for _, pkg := range approved {
		script.WriteByte(' ')
		script.WriteString(shellQuote(pkg))
	}
	script.WriteString(" > " + shellQuote(guestNixProfilePkgsPath) + "\n")

	proc, err := vm.StartAppVMProcess(tctx, VMExecRequest{
		App:  syncSpec,
		Argv: []string{"/bin/sh", "-c", script.String()},
		Dir:  "/workspace",
		Env: map[string]string{
			"HOME":            "/tmp/vesper-nix-sync-home",
			"TMPDIR":          "/tmp",
			"XDG_CACHE_HOME":  "/tmp/vesper-nix-sync-home/.cache",
			"XDG_CONFIG_HOME": "/tmp/vesper-nix-sync-home/.config",
			"TZ":              "UTC",
			"LANG":            "C.UTF-8",
		},
	})
	if err != nil {
		return NixProfileStatus{}, fmt.Errorf("start Nix profile sync in VM: %w", err)
	}
	defer proc.Close()
	_ = proc.Stdin().Close()

	var stdout, stderr limitedBuffer
	stdout.limit = nixDefaultMaxStderrBytes
	stderr.limit = nixDefaultMaxStderrBytes
	var wg sync.WaitGroup
	wg.Add(2)
	go func() {
		defer wg.Done()
		_, _ = io.Copy(&stdout, proc.Stdout())
	}()
	go func() {
		defer wg.Done()
		_, _ = io.Copy(&stderr, proc.Stderr())
	}()

	type waitRes struct {
		code int
		err  error
	}
	waitCh := make(chan waitRes, 1)
	go func() {
		code, werr := proc.Wait()
		wg.Wait()
		waitCh <- waitRes{code: code, err: werr}
	}()

	var res waitRes
	select {
	case res = <-waitCh:
	case <-tctx.Done():
		_ = proc.Kill(2 * time.Second)
		<-waitCh
		return NixProfileStatus{}, fmt.Errorf("sync Nix profile: %w", tctx.Err())
	}
	if res.err != nil {
		return NixProfileStatus{}, fmt.Errorf("sync Nix profile: %w", res.err)
	}
	if res.code != 0 {
		detail := strings.TrimSpace(stderr.String())
		if detail == "" {
			detail = strings.TrimSpace(stdout.String())
		}
		if detail == "" {
			detail = fmt.Sprintf("exit status %d", res.code)
		}
		return NixProfileStatus{}, apperr.Conflict("Nix profile sync failed: %s", truncate(sanitizeJobText(detail), 1000))
	}

	n.recordProfileHash(appID, wantHash)
	return NixProfileStatus{
		Materialized:    true,
		Packages:        approved,
		PendingApproval: pending,
		ProfileHash:     wantHash,
		Message:         fmt.Sprintf("materialized %d package(s)", len(approved)),
	}, nil
}

// buildVMNixExecScript writes the shell snippet that prefers the app's
// pre-materialized /workspace/.vesper-nix-profile (with automatic PYTHONPATH
// setup for python3Packages.*) and falls back to `nix shell` for ad-hoc packages.
func buildVMNixExecScript(flakeRef string, pkgs []string, cmd string, args []string) string {
	var b strings.Builder
	b.WriteString("_vesper_use_profile=0\n")
	b.WriteString("if [ -d " + shellQuote(guestNixProfilePath+"/bin") + " ] && [ -f " + shellQuote(guestNixProfilePkgsPath) + " ]; then\n")
	b.WriteString("  _vesper_use_profile=1\n")
	b.WriteString("  for _p in")
	for _, pkg := range pkgs {
		b.WriteByte(' ')
		b.WriteString(shellQuote(pkg))
	}
	b.WriteString("; do\n")
	b.WriteString("    if ! grep -Fxq \"$_p\" " + shellQuote(guestNixProfilePkgsPath) + "; then\n")
	b.WriteString("      _vesper_use_profile=0\n")
	b.WriteString("      break\n")
	b.WriteString("    fi\n")
	b.WriteString("  done\n")
	b.WriteString("fi\n")
	b.WriteString("if [ \"$_vesper_use_profile\" = \"1\" ]; then\n")
	b.WriteString("  export PATH=" + shellQuote(guestNixProfilePath+"/bin") + ":\"$PATH\"\n")
	b.WriteString("  for _sp in " + guestNixProfilePath + "/lib/python*/site-packages; do\n")
	b.WriteString("    [ -d \"$_sp\" ] && PYTHONPATH=\"${PYTHONPATH:+$PYTHONPATH:}$_sp\"\n")
	b.WriteString("  done\n")
	b.WriteString("  [ -n \"${PYTHONPATH:-}\" ] && export PYTHONPATH\n")
	b.WriteString("  exec " + shellQuote(cmd))
	for _, arg := range args {
		b.WriteByte(' ')
		b.WriteString(shellQuote(arg))
	}
	b.WriteString("\nfi\n")
	b.WriteString("exec nix --extra-experimental-features 'nix-command flakes' shell")
	for _, pkg := range pkgs {
		b.WriteByte(' ')
		b.WriteString(shellQuote(flakeRef + "#" + pkg))
	}
	b.WriteString(" --command ")
	b.WriteString(shellQuote(cmd))
	for _, arg := range args {
		b.WriteByte(' ')
		b.WriteString(shellQuote(arg))
	}
	b.WriteByte('\n')
	return b.String()
}

func slicesEqualStrings(a, b []string) bool {
	return slices.Equal(a, b)
}
