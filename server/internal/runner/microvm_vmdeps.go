package runner

import (
	"bytes"
	"context"
	"fmt"
	"io"
	"path"
	"strings"
	"time"

	"github.com/liamphmurphy/vesper/server/internal/guestproto"
	"github.com/liamphmurphy/vesper/server/internal/runner/microvm"
	"github.com/liamphmurphy/vesper/server/internal/testenv"
	"github.com/liamphmurphy/vesper/server/internal/vmdeps"
)

// RunDependencyBackend is implemented by isolating backends (such as MicroVM)
// that can materialize approved Nix packages into a live run's microVM, inspect
// installed profile packages, and report/prune host-side pull-through caches.
type RunDependencyBackend interface {
	InstallNixPackages(ctx context.Context, runID, flakeRef string, pkgs []string, allowUnfree bool) (vmdeps.RequestProgress, error)
	ListRunNixPackages(ctx context.Context, runID string) ([]string, error)
	PrewarmNixPackage(ctx context.Context, flakeRef, pkg string) (vmdeps.PackageProgress, error)
	CacheStats() microvm.CacheStats
	PruneCache(kind string) (int64, int, error)
	SetNixpkgsRev(rev string)
}

// BatchPrewarmBackend is optionally implemented by backends that can pre-warm
// multiple nixpkgs attributes inside one ephemeral microVM boot instead of
// booting a separate VM per package.
type BatchPrewarmBackend interface {
	PrewarmNixPackages(ctx context.Context, flakeRef string, pkgs []string) (vmdeps.RequestProgress, error)
}

// CacheLRUBackend is optionally implemented by backends whose host pull-through
// caches support automatic age and size-cap LRU eviction.
type CacheLRUBackend interface {
	PruneCacheLRU(kind string, maxAge time.Duration, maxBytes int64) (int64, int, error)
}

var (
	_ RunDependencyBackend = (*MicroVM)(nil)
	_ BatchPrewarmBackend  = (*MicroVM)(nil)
	_ CacheLRUBackend      = (*MicroVM)(nil)
)

const (
	vmDepsInstallTimeout = 10 * time.Minute
	vmDepsMaxOutputBytes = 64 << 10
)

// InstallNixPackages materializes approved nixpkgs attributes into the run's
// persistent /home/node/.nix-profile (backed by nix.ext4) via the in-guest
// nix-daemon and Vesper's host pull-through binary cache.
func (b *MicroVM) InstallNixPackages(ctx context.Context, runID, flakeRef string, pkgs []string, allowUnfree bool) (vmdeps.RequestProgress, error) {
	return b.installNixPackagesWithLimit(ctx, runID, flakeRef, pkgs, allowUnfree, vmdeps.MaxRequestPackages)
}

func (b *MicroVM) installNixPackagesWithLimit(ctx context.Context, runID, flakeRef string, pkgs []string, allowUnfree bool, maxCount int) (vmdeps.RequestProgress, error) {
	cleanPkgs, err := vmdeps.NormalizeNixPackageList(pkgs, maxCount)
	if err != nil {
		return vmdeps.RequestProgress{}, err
	}
	if len(cleanPkgs) == 0 {
		return vmdeps.RequestProgress{}, nil
	}
	ref := strings.TrimSpace(flakeRef)
	if ref == "" {
		if rev := b.nixpkgsRev(); rev != "" {
			ref = "github:NixOS/nixpkgs/" + rev
		} else {
			ref = "nixpkgs"
		}
	}

	rvm, err := b.acquireVM(ctx, runID)
	if err != nil {
		return vmdeps.RequestProgress{}, err
	}
	defer b.releaseVM(rvm)

	client := rvm.vm.Client()
	var cfgFiles []guestproto.FileWrite
	if wf, ok := b.nixConfFileWrite(); ok {
		cfgFiles = append(cfgFiles, wf)
	}
	if wf, ok := b.nixRegistryFileWrite(); ok {
		cfgFiles = append(cfgFiles, wf)
	}
	if len(cfgFiles) > 0 {
		if werr := client.WriteFiles(ctx, cfgFiles); werr != nil {
			return vmdeps.RequestProgress{}, fmt.Errorf("configure guest nix: %w", werr)
		}
	}
	if nerr := client.StartNixDaemon(ctx); nerr != nil {
		if _, isMem := b.Driver.(*microvm.MemDriver); !isMem {
			return vmdeps.RequestProgress{}, fmt.Errorf("start nix-daemon: %w", nerr)
		}
	}

	env := map[string]string{
		"HOME":       homePath,
		"USER":       "node",
		"LOGNAME":    "node",
		"TMPDIR":     "/tmp",
		"NIX_REMOTE": "daemon",
		"PATH":       homePath + "/.nix-profile/bin:/usr/local/go/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:/nix/var/nix/profiles/default/bin",
	}
	b.applyCacheEnv(env)
	b.applyTrustEnv(env)
	if allowUnfree {
		env["NIXPKGS_ALLOW_UNFREE"] = "1"
	}

	startedAll := time.Now()
	progress := vmdeps.RequestProgress{
		Packages: make([]vmdeps.PackageProgress, 0, len(cleanPkgs)),
	}

	for _, pkg := range cleanPkgs {
		beforeHits, beforeMisses := b.nixCacheCounts()
		pkgStart := time.Now()

		installable := ref + "#" + pkg
		args := []string{"nix", "--extra-experimental-features", "nix-command flakes", "profile", "install"}
		if allowUnfree {
			args = append(args, "--impure")
		}
		args = append(args, installable)

		ictx, cancel := context.WithTimeout(ctx, vmDepsInstallTimeout)
		rp, serr := client.StartExec(ictx, guestproto.ExecReq{
			Argv:             args,
			Env:              env,
			Dir:              workspacePath,
			UID:              1000,
			GID:              1000,
			MemoryLimitBytes: b.MemoryMB << 20,
			PidsLimit:        b.PidsLimit,
			CgroupName:       "vmdeps-" + pkg,
		})
		if serr != nil {
			cancel()
			progress.Packages = append(progress.Packages, vmdeps.PackageProgress{
				Name:       pkg,
				Status:     "failed",
				DurationMs: time.Since(pkgStart).Milliseconds(),
				Error:      serr.Error(),
			})
			progress.DurationMs = time.Since(startedAll).Milliseconds()
			progress.Error = fmt.Sprintf("install %s: %v", pkg, serr)
			return progress, serr
		}
		_ = rp.Stdin().Close()
		var outBuf, errBuf bytes.Buffer
		doneOut := make(chan struct{})
		doneErr := make(chan struct{})
		go func() {
			defer close(doneOut)
			_, _ = io.Copy(&outBuf, io.LimitReader(rp.Stdout(), vmDepsMaxOutputBytes))
		}()
		go func() {
			defer close(doneErr)
			_, _ = io.Copy(&errBuf, io.LimitReader(rp.Stderr(), vmDepsMaxOutputBytes))
		}()
		ex, werr := rp.Wait()
		<-doneOut
		<-doneErr
		_ = rp.Close()
		cancel()

		afterHits, afterMisses := b.nixCacheCounts()
		dHits := int(afterHits - beforeHits)
		dMisses := int(afterMisses - beforeMisses)
		progress.CacheHits += dHits
		progress.CacheMiss += dMisses

		cacheState := "unknown"
		if dMisses > 0 {
			cacheState = "miss"
		} else if dHits > 0 {
			cacheState = "hit"
		}

		if werr != nil || ex.Code != 0 {
			detail := strings.TrimSpace(errBuf.String())
			if detail == "" {
				detail = strings.TrimSpace(outBuf.String())
			}
			if detail == "" && werr != nil {
				detail = werr.Error()
			}
			if detail == "" {
				detail = fmt.Sprintf("exit status %d", ex.Code)
			}
			if len(detail) > 600 {
				detail = detail[len(detail)-600:]
			}
			progress.Packages = append(progress.Packages, vmdeps.PackageProgress{
				Name:       pkg,
				Status:     "failed",
				CacheState: cacheState,
				DurationMs: time.Since(pkgStart).Milliseconds(),
				Error:      detail,
			})
			progress.DurationMs = time.Since(startedAll).Milliseconds()
			progress.Error = fmt.Sprintf("nix profile install %s failed: %s", pkg, detail)
			return progress, fmt.Errorf("%s", progress.Error)
		}

		progress.Packages = append(progress.Packages, vmdeps.PackageProgress{
			Name:       pkg,
			Status:     "installed",
			CacheState: cacheState,
			DurationMs: time.Since(pkgStart).Milliseconds(),
		})
	}

	progress.DurationMs = time.Since(startedAll).Milliseconds()
	progress.Message = fmt.Sprintf("Installed %d package(s) into /home/node/.nix-profile", len(cleanPkgs))
	return progress, nil
}

// ListRunNixPackages returns the flake installables currently installed in a
// run VM's /home/node/.nix-profile/manifest.json.
func (b *MicroVM) ListRunNixPackages(ctx context.Context, runID string) ([]string, error) {
	rvm, err := b.acquireVM(ctx, runID)
	if err != nil {
		return nil, err
	}
	defer b.releaseVM(rvm)
	raw, err := rvm.vm.Client().ReadFile(ctx, path.Join(homePath, ".nix-profile/manifest.json"), maxNixManifestBytes)
	if err != nil {
		return []string{}, nil
	}
	pkgs := testenv.ParseNixManifest(raw)
	if pkgs == nil {
		return []string{}, nil
	}
	return pkgs, nil
}

// PrewarmNixPackage populates the host pull-through Nix cache by realizing pkg
// in an ephemeral zero-data utility run so subsequent microVMs get instant vsock
// cache hits.
func (b *MicroVM) PrewarmNixPackage(ctx context.Context, flakeRef, pkg string) (vmdeps.PackageProgress, error) {
	clean, err := vmdeps.ValidNixAttr(pkg)
	if err != nil {
		return vmdeps.PackageProgress{}, err
	}
	prog, err := b.PrewarmNixPackages(ctx, flakeRef, []string{clean})
	if err != nil {
		if len(prog.Packages) > 0 {
			return prog.Packages[0], err
		}
		return vmdeps.PackageProgress{Name: clean, Status: "failed", Error: err.Error()}, err
	}
	if len(prog.Packages) > 0 {
		return prog.Packages[0], nil
	}
	return vmdeps.PackageProgress{Name: clean, Status: "installed"}, nil
}

// PrewarmNixPackages realizes one or more nixpkgs attributes in a single
// ephemeral zero-data utility microVM so refreshing a multi-package toolbox
// warms the host pull-through Nix cache without booting concurrent VMs.
func (b *MicroVM) PrewarmNixPackages(ctx context.Context, flakeRef string, pkgs []string) (vmdeps.RequestProgress, error) {
	clean, err := vmdeps.NormalizeNixPackageList(pkgs, vmdeps.MaxToolboxPackages)
	if err != nil {
		return vmdeps.RequestProgress{}, err
	}
	if len(clean) == 0 {
		return vmdeps.RequestProgress{}, nil
	}
	prewarmRunID := "nix-prewarm-toolbox"
	if len(clean) == 1 {
		prewarmRunID = "nix-prewarm-" + strings.ReplaceAll(clean[0], ".", "-")
	}
	defer func() {
		cctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
		defer cancel()
		_ = b.RemoveWorkspace(cctx, prewarmRunID)
	}()
	return b.installNixPackagesWithLimit(ctx, prewarmRunID, flakeRef, clean, false, vmdeps.MaxToolboxPackages)
}

// CacheStats returns live host pull-through cache disk usage and hit rates.
func (b *MicroVM) CacheStats() microvm.CacheStats {
	if b.CacheStore == nil {
		return microvm.CacheStats{}
	}
	return b.CacheStore.Stats()
}

// PruneCache removes cached pull-through artifacts for kind (or all).
func (b *MicroVM) PruneCache(kind string) (int64, int, error) {
	if b.CacheStore == nil {
		return 0, 0, nil
	}
	return b.CacheStore.Prune(kind)
}

// PruneCacheLRU evicts stale and over-budget artifacts from kind using
// throttled hit-mtime LRU tracking.
func (b *MicroVM) PruneCacheLRU(kind string, maxAge time.Duration, maxBytes int64) (int64, int, error) {
	if b.CacheStore == nil {
		return 0, 0, nil
	}
	return b.CacheStore.PruneLRU(kind, maxAge, maxBytes)
}

func (b *MicroVM) nixCacheCounts() (hits, misses int64) {
	if b.CacheStore == nil {
		return 0, 0
	}
	for _, bucket := range b.CacheStore.Stats().Buckets {
		if bucket.Kind == microvm.CacheKindNix {
			return bucket.Hits, bucket.Misses
		}
	}
	return 0, 0
}
