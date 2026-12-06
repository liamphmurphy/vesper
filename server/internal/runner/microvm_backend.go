package runner

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"net"
	"net/http"
	"net/http/httputil"
	"net/url"
	"os"
	"os/exec"
	"path"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/google/uuid"
	"github.com/liamphmurphy/vesper/server/internal/chatmodels"
	"github.com/liamphmurphy/vesper/server/internal/guestproto"
	"github.com/liamphmurphy/vesper/server/internal/runner/microvm"
	"github.com/liamphmurphy/vesper/server/internal/vmdeps"
)

const (
	wsTemplateSize  int64 = 64 << 30 // 64 GiB sparse APFS image
	homeTemplateSz  int64 = 16 << 30 // 16 GiB sparse APFS image
	dkrTemplateSize int64 = 32 << 30 // 32 GiB sparse APFS image
	nixTemplateSize int64 = 32 << 30 // 32 GiB sparse APFS image (dev workspaces)

	wsDiskLabel   = "vesper-ws"
	homeDiskLabel = "vesper-home"
	dkrDiskLabel  = "vesper-dkr"
	nixDiskLabel  = "vesper-nix"

	maxAuthReadBytes    = 16 << 10
	maxNixManifestBytes = 4 << 20
)

// MicroVM runs each Vesper run in an isolated NIC-less Linux microVM driven via
// microvm.Driver (Apple Virtualization.framework on darwin/arm64).
const (
	// DefaultCacheDropDelay keeps guest page cache and full RAM hot across
	// back-to-back conversational turns before reclaiming memory via ballooning.
	DefaultCacheDropDelay = 60 * time.Second
	// DefaultPauseSettleDelay gives the guest virtio_balloon driver time to
	// return pages to the host after SetMemoryTarget before pausing guest vCPUs.
	DefaultPauseSettleDelay = 2 * time.Second
	defaultClockSyncAfter   = 30 * time.Second
)

type MicroVM struct {
	Driver         microvm.Driver
	StateDir       string
	KernelPath     string
	RootfsPath     string
	HostWorkspaces string
	CPUs           int
	MemoryMB       int64
	IdleMemoryMB   int64 // target balloon memory between turns when activeTurns == 0 (default 192 MiB)
	PidsLimit      int64
	WarmTTL        time.Duration
	// CacheDropDelay defers SyncAndDropCaches and balloon deflation after a turn
	// ends so rapid follow-up turns (e.g. Live Voice) reuse warm guest page cache.
	// Zero drops immediately on turn release.
	CacheDropDelay time.Duration
	// PauseSettleDelay waits after balloon deflation before pausing guest vCPUs
	// so virtio_balloon can hand pages back first. Zero pauses immediately.
	PauseSettleDelay time.Duration
	// ClockSyncAfter resyncs guest wall-clock time on resume when a VM sat
	// paused at least this long (0 uses defaultClockSyncAfter).
	ClockSyncAfter time.Duration
	// SpareVMs is how many VMs stay booted, idle at IdleMemoryMB, for new
	// runs to claim instead of booting their own (0 = none).
	SpareVMs int
	MCPURL   string
	// MacOS, when set, gives runs `mac`: commands in a macOS guest VM that
	// boots on a run's first call (see MacOSGuests).
	MacOS *MacOSGuests

	APIHandler      http.Handler
	APIUpstream     string // optional http(s)://host:port used when APIHandler == nil
	CacheStore      *microvm.CacheStore
	CacheHandler    http.Handler
	GitHandler      http.Handler
	GitUpstreamBase string // defaults to https://github.com
	GitRewriteFrom  string // defaults to https://github.com/
	Resolver        func(ctx context.Context, host string) ([]net.IP, error)
	TestUpstreams   map[string]string
	// ExtraCACerts are PEM roots every VM trusts on top of its image's, for a
	// TLS-inspecting corporate proxy (LoadExtraCACerts, microvm_trust.go).
	ExtraCACerts []byte
	// NixpkgsRev, when set, pins the `nixpkgs` flake identifier in every VM's
	// /etc/nix/registry.json so runs resolve identical store hashes and hit the
	// host pull-through cache at http://cache.vesper.internal/nix.
	NixpkgsRev string

	SaveClaudeAuth func(ctx context.Context, scope, auth string) error
	SaveCodexAuth  func(ctx context.Context, scope, auth string) error
	// VerifyClaudeAuth and VerifyCodexAuth, when non-nil, validate refreshed
	// guest OAuth credentials before persisting them back to the host store.
	VerifyClaudeAuth func(ctx context.Context, auth string) error
	VerifyCodexAuth  func(ctx context.Context, auth string) error
	Log              *slog.Logger
	ModelsTimeout    time.Duration
	UsageTimeout     time.Duration

	// Optional disk template sizes (defaults to 64G/16G/32G sparse ext4 images).
	TestWorkspaceBytes     int64
	TestHomeBytes          int64
	TestDockerBytes        int64
	TestNixBytes           int64
	TestCustomAppWorkBytes int64

	// Custom App microVM tuning (defaults: 2 vCPU, 1024 MiB RAM, max 4 VMs,
	// 45s idle pause, 10m idle stop).
	CustomAppCPUs           int
	CustomAppMemoryMB       int64
	CustomAppMaxVMs         int
	CustomAppIdlePauseDelay time.Duration
	CustomAppIdleStopTTL    time.Duration

	tmplMu       sync.Mutex
	nixRevMu     sync.RWMutex
	runsMu       sync.Mutex
	locks        map[string]*sync.Mutex
	vms          map[string]*runVM
	pgMu         sync.Mutex
	playgrounds  map[uuid.UUID]*activePlaygroundVM
	devMu        sync.Mutex
	devVMs       map[uuid.UUID]*devWorkspaceVM
	customAppMu  sync.Mutex
	customApps   map[uuid.UUID]*customAppVM
	customAppRPC http.Handler
	semOnce      sync.Once
	listSem      chan struct{}
	usageSem     chan struct{}

	spareMu       sync.Mutex
	spares        []*spareVM
	sparesBooting int
	sparesClosed  bool
	spareCtx      context.Context
	spareCancel   context.CancelFunc
	spareWG       sync.WaitGroup
}

type runVM struct {
	mu             sync.Mutex
	runID          string
	vm             microvm.VM
	egress         *microvm.Egress
	vmGen          uint64
	activeTurns    int
	idleTimer      *time.Timer
	cacheDropTimer *time.Timer
	pauseTimer     *time.Timer
	pausedAt       time.Time

	// credMu orders credential writes and sweeps in this VM: a process's
	// post-exit sweep must not delete a login another process just wrote.
	credMu sync.Mutex
	// credHolds counts running processes per home credential path they wrote.
	credHolds map[string]int
}

func (b *MicroVM) Name() string               { return "microvm" }
func (b *MicroVM) Isolates() bool             { return true }
func (b *MicroVM) WorkspaceDir(string) string { return workspacePath }
func (b *MicroVM) DependencyCacheDir() string { return "/cache" }

func (b *MicroVM) logger() *slog.Logger {
	if b.Log != nil {
		return b.Log
	}
	return slog.New(slog.NewTextHandler(io.Discard, nil))
}

func (b *MicroVM) runLock(runID string) *sync.Mutex {
	b.runsMu.Lock()
	defer b.runsMu.Unlock()
	if b.locks == nil {
		b.locks = make(map[string]*sync.Mutex)
	}
	l := b.locks[runID]
	if l == nil {
		l = &sync.Mutex{}
		b.locks[runID] = l
	}
	return l
}

func safeVMRunKey(runID string) (string, error) {
	if runID == "" || runID == "." || runID == ".." || strings.ContainsAny(runID, "/\\\x00 \t\n\r") || strings.Contains(runID, "..") {
		return "", fmt.Errorf("invalid run id %q", runID)
	}
	return runID, nil
}

func (b *MicroVM) runDir(runID string) (string, error) {
	key, err := safeVMRunKey(runID)
	if err != nil {
		return "", err
	}
	if b.StateDir == "" {
		return "", errors.New("microvm: StateDir is required")
	}
	return filepath.Join(b.StateDir, "runs", key), nil
}

func (b *MicroVM) EnsureWorkspace(ctx context.Context, runID string) error {
	dir, err := b.runDir(runID)
	if err != nil {
		return err
	}
	mu := b.runLock(runID)
	mu.Lock()
	defer mu.Unlock()

	if _, err := os.Stat(dir); errors.Is(err, os.ErrNotExist) {
		// A new run: take a booted spare's disks and VM when there is one.
		// Host-folder runs already have their dir (EnsureHostWorkspace).
		b.claimSpare(runID, dir)
		b.WarmSpares()
	}
	if err := b.createDisks(ctx, dir); err != nil {
		return err
	}
	metaPath := filepath.Join(dir, "meta.json")
	if _, err := os.Stat(metaPath); os.IsNotExist(err) {
		meta, _ := json.Marshal(map[string]any{"run_id": runID, "created_at": time.Now().UTC()})
		if err := os.WriteFile(metaPath, meta, 0o644); err != nil {
			return err
		}
	}
	return nil
}

// createDisks gives dir the disks a run's VM boots on, cloned from the
// formatted templates, keeping any it already has.
func (b *MicroVM) createDisks(ctx context.Context, dir string) error {
	if err := os.MkdirAll(dir, 0o755); err != nil {
		return err
	}
	wsSz := b.TestWorkspaceBytes
	if wsSz <= 0 {
		wsSz = wsTemplateSize
	}
	homeSz := b.TestHomeBytes
	if homeSz <= 0 {
		homeSz = homeTemplateSz
	}
	dkrSz := b.TestDockerBytes
	if dkrSz <= 0 {
		dkrSz = dkrTemplateSize
	}
	nixSz := b.TestNixBytes
	if nixSz <= 0 {
		if _, isMem := b.Driver.(*microvm.MemDriver); isMem && b.TestDockerBytes > 0 {
			nixSz = b.TestDockerBytes
		} else {
			nixSz = nixTemplateSize
		}
	}

	specs := []struct {
		file  string
		tmpl  string
		label string
		size  int64
	}{
		{"workspace.ext4", "ws.ext4", wsDiskLabel, wsSz},
		{"home.ext4", "home.ext4", homeDiskLabel, homeSz},
		{"docker.ext4", "dkr.ext4", dkrDiskLabel, dkrSz},
		{"nix.ext4", "nix.ext4", nixDiskLabel, nixSz},
	}
	for _, s := range specs {
		dst := filepath.Join(dir, s.file)
		if _, err := os.Stat(dst); err == nil {
			continue
		}
		tmpl, err := b.ensureExt4Template(ctx, s.tmpl, s.label, s.size)
		if err != nil {
			return fmt.Errorf("template %s: %w", s.file, err)
		}
		if err := cloneFile(tmpl, dst); err != nil {
			return fmt.Errorf("clone %s: %w", s.file, err)
		}
	}
	return nil
}

func (b *MicroVM) HasWorkspace(_ context.Context, runID string) (bool, error) {
	dir, err := b.runDir(runID)
	if err != nil {
		return false, err
	}
	_, err = os.Stat(filepath.Join(dir, "workspace.ext4"))
	if errors.Is(err, os.ErrNotExist) {
		return false, nil
	}
	return err == nil, err
}

func (b *MicroVM) RemoveWorkspace(ctx context.Context, runID string) error {
	dir, err := b.runDir(runID)
	if err != nil {
		return err
	}
	mu := b.runLock(runID)
	mu.Lock()
	defer mu.Unlock()

	b.stopRunVM(ctx, runID)
	if b.MacOS != nil {
		b.MacOS.Stop(runID)
	}
	return os.RemoveAll(dir)
}

func (b *MicroVM) ensureExt4Template(ctx context.Context, name, label string, size int64) (string, error) {
	b.tmplMu.Lock()
	defer b.tmplMu.Unlock()

	tmplDir := filepath.Join(b.StateDir, "templates")
	if err := os.MkdirAll(tmplDir, 0o755); err != nil {
		return "", err
	}
	dst := filepath.Join(tmplDir, fmt.Sprintf("%s-%s-%d", name, label, size))
	if hasExt4Magic(dst) {
		return dst, nil
	}

	tmp := dst + ".tmp"
	_ = os.Remove(tmp)
	f, err := os.OpenFile(tmp, os.O_CREATE|os.O_RDWR|os.O_TRUNC, 0o644)
	if err != nil {
		return "", err
	}
	if err := f.Truncate(size); err != nil {
		_ = f.Close()
		_ = os.Remove(tmp)
		return "", err
	}
	_ = f.Close()

	if err := b.formatExt4(ctx, tmp, label); err != nil {
		_ = os.Remove(tmp)
		return "", err
	}
	if err := os.Rename(tmp, dst); err != nil {
		_ = os.Remove(tmp)
		return "", err
	}
	return dst, nil
}

func hasExt4Magic(path string) bool {
	f, err := os.Open(path)
	if err != nil {
		return false
	}
	defer f.Close()
	var buf [2]byte
	if _, err := f.ReadAt(buf[:], 1024+0x38); err != nil {
		return false
	}
	return buf[0] == 0x53 && buf[1] == 0xEF
}

func (b *MicroVM) formatExt4(ctx context.Context, imgPath, label string) error {
	if mke2fs := findMke2fs(); mke2fs != "" {
		out, err := exec.CommandContext(ctx, mke2fs, "-t", "ext4", "-L", label, "-F", "-q", imgPath).CombinedOutput()
		if err != nil {
			return fmt.Errorf("%s: %w (%s)", mke2fs, err, string(out))
		}
		return nil
	}
	// If host lacks mke2fs (e.g., packaged macOS app), format the sparse image
	// inside an ephemeral microVM using the bundled mkfs.ext4 in agent-base.erofs.
	if b.Driver == nil {
		return errors.New("microvm: no mke2fs tool and no VM driver to format ext4 template")
	}
	if _, isMem := b.Driver.(*microvm.MemDriver); isMem {
		// MemDriver tests without host mke2fs write an ext4 superblock magic stub.
		f, err := os.OpenFile(imgPath, os.O_WRONLY, 0o644)
		if err != nil {
			return err
		}
		defer f.Close()
		_, err = f.WriteAt([]byte{0x53, 0xEF}, 1024+0x38)
		return err
	}
	vm, err := b.Driver.Start(ctx, microvm.VMConfig{
		KernelPath:  b.KernelPath,
		CPUs:        1,
		MemoryBytes: 512 << 20,
		Drives: []microvm.DriveSpec{
			{Path: b.RootfsPath, ReadOnly: true},
			{Path: imgPath, ReadOnly: false},
		},
	})
	if err != nil {
		return fmt.Errorf("boot formatter VM: %w", err)
	}
	defer func() { _ = vm.Stop(context.Background()) }()

	proc, err := vm.Client().StartExec(ctx, guestproto.ExecReq{
		Argv: []string{"/sbin/mkfs.ext4", "-L", label, "-F", "-q", "/dev/vdb"},
	})
	if err != nil {
		return err
	}
	go func() { _, _ = io.Copy(io.Discard, proc.Stdout()) }()
	var errBuf strings.Builder
	_, _ = io.Copy(&errBuf, io.LimitReader(proc.Stderr(), 64<<10))
	ex, err := proc.Wait()
	if err != nil {
		return err
	}
	if ex.Code != 0 {
		return fmt.Errorf("guest mkfs.ext4 exit %d: %s", ex.Code, errBuf.String())
	}
	return nil
}

func findMke2fs() string {
	for _, tool := range []string{"mkfs.ext4", "mke2fs"} {
		if p, err := exec.LookPath(tool); err == nil {
			return p
		}
	}
	if home, err := os.UserHomeDir(); err == nil {
		p := filepath.Join(home, "Library/Android/sdk/platform-tools/mke2fs")
		if _, serr := os.Stat(p); serr == nil {
			return p
		}
	}
	return ""
}

func (b *MicroVM) apiHandler() http.Handler {
	if b.APIHandler != nil {
		return b.APIHandler
	}
	if b.APIUpstream != "" {
		if u, err := url.Parse(b.APIUpstream); err == nil && u.Host != "" {
			return httputil.NewSingleHostReverseProxy(u)
		}
	}
	return nil
}

func (b *MicroVM) acquireVM(ctx context.Context, runID string) (*runVM, error) {
	if err := b.EnsureWorkspace(ctx, runID); err != nil {
		return nil, err
	}
	b.runsMu.Lock()
	if b.vms == nil {
		b.vms = make(map[string]*runVM)
	}
	rvm := b.vms[runID]
	if rvm == nil {
		rvm = &runVM{runID: runID}
		b.vms[runID] = rvm
	}
	b.runsMu.Unlock()

	rvm.mu.Lock()
	if rvm.idleTimer != nil {
		rvm.idleTimer.Stop()
		rvm.idleTimer = nil
	}
	if rvm.cacheDropTimer != nil {
		rvm.cacheDropTimer.Stop()
		rvm.cacheDropTimer = nil
	}
	if rvm.pauseTimer != nil {
		rvm.pauseTimer.Stop()
		rvm.pauseTimer = nil
	}
	memMB := b.MemoryMB
	if memMB <= 0 {
		memMB = 2048
	}
	if rvm.vm != nil {
		var pausedDur time.Duration
		var resumedVM microvm.VM
		if p, ok := rvm.vm.(microvm.Pauser); ok {
			if err := p.Resume(ctx); err != nil && ctx.Err() != nil {
				// The caller gave up, not the VM: leave it paused for the
				// next turn and restore the idle stop this call cancelled.
				if rvm.activeTurns == 0 {
					b.armIdleTimer(rvm, rvm.vmGen)
				}
				rvm.mu.Unlock()
				return nil, err
			} else if err != nil {
				b.logger().Warn("microvm: resume paused vm failed; rebooting", "run", runID, "err", err)
				deadVM, deadEg := rvm.vm, rvm.egress
				rvm.vm = nil
				rvm.egress = nil
				rvm.pausedAt = time.Time{}
				rvm.mu.Unlock()
				_ = deadVM.Stop(context.Background())
				if deadEg != nil {
					_ = deadEg.Close()
				}
				rvm.mu.Lock()
			} else if !rvm.pausedAt.IsZero() {
				pausedDur = elapsedSincePause(rvm.pausedAt, time.Now())
				rvm.pausedAt = time.Time{}
				resumedVM = rvm.vm
			}
		}
		if rvm.vm != nil {
			_ = rvm.vm.SetMemoryTarget(uint64(memMB) << 20)
			rvm.activeTurns++
			rvm.mu.Unlock()
			if resumedVM != nil && pausedDur >= b.clockSyncAfter() {
				b.syncGuestClock(ctx, resumedVM)
			}
			return rvm, nil
		}
	}
	defer rvm.mu.Unlock()

	dir, err := b.runDir(runID)
	if err != nil {
		return nil, err
	}
	hostDir, _ := b.hostWorkspacePath(runID)
	vm, eg, _, err := b.bootVM(ctx, dir, hostDir)
	if err != nil {
		return nil, err
	}
	rvm.egress = eg
	rvm.vm = vm
	rvm.pausedAt = time.Time{}
	rvm.vmGen++
	rvm.activeTurns++
	return rvm, nil
}

// bootVM boots a VM on the disks in dir, with hostDir (when set) shared as
// its workspace instead of dir's workspace disk, and the cache drives that
// are current now, which it returns.
func (b *MicroVM) bootVM(ctx context.Context, dir, hostDir string) (microvm.VM, *microvm.Egress, []microvm.DriveSpec, error) {
	if b.Driver == nil {
		return nil, nil, nil, errors.New("microvm: Driver is required")
	}
	memMB := b.MemoryMB
	if memMB <= 0 {
		memMB = 2048
	}
	cpus := b.CPUs
	if cpus <= 0 {
		cpus = 2
	}

	cacheH := b.CacheHandler
	if cacheH == nil && b.CacheStore != nil {
		cacheH = b.CacheStore
	}
	eg := microvm.NewEgress(microvm.EgressConfig{
		Log:           b.logger(),
		APIHandler:    b.apiHandler(),
		CacheHandler:  cacheH,
		GitHandler:    b.GitHandler,
		Resolver:      b.Resolver,
		TestUpstreams: b.TestUpstreams,
	})
	drives := []microvm.DriveSpec{
		{Path: b.RootfsPath, ReadOnly: true},
	}
	var shares []microvm.VirtioFSSpec
	if hostDir != "" {
		shares = append(shares, microvm.VirtioFSSpec{Tag: "workspace", HostDir: hostDir, ReadOnly: false})
	} else {
		drives = append(drives, microvm.DriveSpec{Path: filepath.Join(dir, "workspace.ext4"), ReadOnly: false})
	}
	drives = append(drives,
		microvm.DriveSpec{Path: filepath.Join(dir, "home.ext4"), ReadOnly: false},
		microvm.DriveSpec{Path: filepath.Join(dir, "docker.ext4"), ReadOnly: false},
		microvm.DriveSpec{Path: filepath.Join(dir, "nix.ext4"), ReadOnly: false},
	)
	var cache []microvm.DriveSpec
	if b.CacheStore != nil {
		cache = b.CacheStore.LatestEROFSDrives()
		drives = append(drives, cache...)
	}
	vm, err := b.Driver.Start(ctx, microvm.VMConfig{
		KernelPath:  b.KernelPath,
		CPUs:        cpus,
		MemoryBytes: uint64(memMB) << 20,
		Drives:      drives,
		Shares:      shares,
		Listeners:   eg.Listeners(),
	})
	if err != nil {
		_ = eg.Close()
		return nil, nil, nil, err
	}
	if client := vm.Client(); client != nil {
		b.trustNewVM(ctx, client)
		var nixFiles []guestproto.FileWrite
		if wf, ok := b.nixConfFileWrite(); ok {
			nixFiles = append(nixFiles, wf)
		}
		if wf, ok := b.nixRegistryFileWrite(); ok {
			nixFiles = append(nixFiles, wf)
		}
		if len(nixFiles) > 0 {
			_ = client.WriteFiles(ctx, nixFiles)
		}
		// Start nix-daemon after writing nix.conf/registry.json so unprivileged
		// turns (uid 1000) can install into their persistent nix.ext4 store.
		if nerr := client.StartNixDaemon(ctx); nerr != nil {
			if _, isMem := b.Driver.(*microvm.MemDriver); !isMem {
				b.logger().Warn("microvm: start nix-daemon", "err", nerr)
			}
		}
	}
	return vm, eg, cache, nil
}

func (b *MicroVM) releaseVM(rvm *runVM) {
	rvm.mu.Lock()
	if rvm.activeTurns > 0 {
		rvm.activeTurns--
	}
	idleNow := rvm.activeTurns == 0 && rvm.vm != nil
	gen := rvm.vmGen
	if idleNow {
		b.armIdleTimer(rvm, gen)
		if b.CacheDropDelay > 0 {
			if rvm.cacheDropTimer != nil {
				rvm.cacheDropTimer.Stop()
			}
			rvm.cacheDropTimer = time.AfterFunc(b.CacheDropDelay, func() {
				b.deflateVM(rvm, gen)
			})
			rvm.mu.Unlock()
			return
		}
	}
	rvm.mu.Unlock()

	if !idleNow {
		return
	}
	b.deflateVM(rvm, gen)
}

// deflateVM frees guest page cache and deflates guest memory toward
// IdleMemoryMB via virtio_balloon once the VM has stayed idle.
func (b *MicroVM) deflateVM(rvm *runVM, gen uint64) {
	rvm.mu.Lock()
	if rvm.activeTurns != 0 || rvm.vm == nil || rvm.vmGen != gen {
		rvm.mu.Unlock()
		return
	}
	vm := rvm.vm
	rvm.mu.Unlock()

	dctx, cancel := context.WithTimeout(context.Background(), 2*time.Second)
	_ = vm.Client().SyncAndDropCaches(dctx)
	cancel()

	idleMB := b.idleMemoryMB()
	memMB := b.MemoryMB
	if memMB <= 0 {
		memMB = 2048
	}

	rvm.mu.Lock()
	if rvm.activeTurns != 0 || rvm.vm == nil || rvm.vmGen != gen {
		rvm.mu.Unlock()
		return
	}
	rvm.cacheDropTimer = nil
	if idleMB < memMB {
		_ = rvm.vm.SetMemoryTarget(uint64(idleMB) << 20)
	}
	_, canPause := rvm.vm.(microvm.Pauser)
	if canPause && b.PauseSettleDelay > 0 {
		if rvm.pauseTimer != nil {
			rvm.pauseTimer.Stop()
		}
		rvm.pauseTimer = time.AfterFunc(b.PauseSettleDelay, func() {
			b.pauseVM(rvm, gen)
		})
		rvm.mu.Unlock()
		return
	}
	rvm.mu.Unlock()
	if canPause {
		b.pauseVM(rvm, gen)
	}
}

// pauseVM pauses guest vCPUs once ballooning has settled so an idle warm VM
// generates zero timer interrupts until the next turn resumes it.
func (b *MicroVM) pauseVM(rvm *runVM, gen uint64) {
	rvm.mu.Lock()
	defer rvm.mu.Unlock()
	if rvm.activeTurns != 0 || rvm.vm == nil || rvm.vmGen != gen {
		return
	}
	rvm.pauseTimer = nil
	p, ok := rvm.vm.(microvm.Pauser)
	if !ok {
		return
	}
	pctx, cancel := context.WithTimeout(context.Background(), 2*time.Second)
	defer cancel()
	if err := p.Pause(pctx); err != nil {
		b.logger().Warn("microvm: pause idle vm", "run", rvm.runID, "err", err)
		return
	}
	rvm.pausedAt = time.Now()
}

func (b *MicroVM) clockSyncAfter() time.Duration {
	if b.ClockSyncAfter > 0 {
		return b.ClockSyncAfter
	}
	return defaultClockSyncAfter
}

// elapsedSincePause returns the greater of monotonic and wall-clock elapsed
// time between pausedAt and now. Go's monotonic clock freezes while macOS
// sleeps, so checking the wall-clock delta ensures guest clocks resync after
// host sleep/wake even when monotonic time barely advanced.
func elapsedSincePause(pausedAt, now time.Time) time.Duration {
	if pausedAt.IsZero() {
		return 0
	}
	mono := now.Sub(pausedAt)
	wall := now.Round(0).Sub(pausedAt.Round(0))
	if wall > mono {
		return wall
	}
	return mono
}

// syncGuestClock best-effort updates guest wall-clock time after a long pause
// so TLS certificate and OAuth expiry checks inside the guest do not see stale time.
func (b *MicroVM) syncGuestClock(ctx context.Context, vm microvm.VM) {
	sctx, cancel := context.WithTimeout(ctx, time.Second)
	defer cancel()
	rp, err := vm.Client().StartExec(sctx, guestproto.ExecReq{
		Argv: []string{"/bin/date", "-u", "-s", fmt.Sprintf("@%d", time.Now().Unix())},
	})
	if err != nil {
		return
	}
	defer rp.Close()
	go func() { _, _ = io.Copy(io.Discard, rp.Stdout()) }()
	go func() { _, _ = io.Copy(io.Discard, rp.Stderr()) }()
	done := make(chan struct{})
	go func() {
		defer close(done)
		_, _ = rp.Wait()
	}()
	select {
	case <-done:
	case <-sctx.Done():
		_ = rp.Close()
		<-done
	}
}

// armIdleTimer stops rvm's VM (generation gen) once it has sat idle for
// WarmTTL. Call it with rvm.mu held.
func (b *MicroVM) armIdleTimer(rvm *runVM, gen uint64) {
	if b.WarmTTL <= 0 {
		return
	}
	if rvm.idleTimer != nil {
		rvm.idleTimer.Stop()
	}
	rvm.idleTimer = time.AfterFunc(b.WarmTTL, func() {
		rvm.mu.Lock()
		defer rvm.mu.Unlock()
		if rvm.activeTurns != 0 || rvm.vm == nil || rvm.vmGen != gen {
			return
		}
		if rvm.cacheDropTimer != nil {
			rvm.cacheDropTimer.Stop()
			rvm.cacheDropTimer = nil
		}
		if rvm.pauseTimer != nil {
			rvm.pauseTimer.Stop()
			rvm.pauseTimer = nil
		}
		sctx, scancel := context.WithTimeout(context.Background(), 5*time.Second)
		defer scancel()
		_ = rvm.vm.Stop(sctx)
		if rvm.egress != nil {
			_ = rvm.egress.Close()
		}
		rvm.vm = nil
		rvm.egress = nil
		rvm.pausedAt = time.Time{}
		rvm.idleTimer = nil
	})
}

// ActiveVMCount reports how many microVMs currently have a booted hypervisor
// instance, spares included.
func (b *MicroVM) ActiveVMCount() int {
	b.runsMu.Lock()
	list := make([]*runVM, 0, len(b.vms))
	for _, rvm := range b.vms {
		list = append(list, rvm)
	}
	b.runsMu.Unlock()
	n := 0
	for _, rvm := range list {
		rvm.mu.Lock()
		if rvm.vm != nil {
			n++
		}
		rvm.mu.Unlock()
	}
	return n + b.spareCount()
}

func (b *MicroVM) stopRunVM(ctx context.Context, runID string) {
	b.runsMu.Lock()
	rvm := b.vms[runID]
	delete(b.vms, runID)
	b.runsMu.Unlock()
	if rvm == nil {
		return
	}
	rvm.mu.Lock()
	if rvm.idleTimer != nil {
		rvm.idleTimer.Stop()
		rvm.idleTimer = nil
	}
	if rvm.cacheDropTimer != nil {
		rvm.cacheDropTimer.Stop()
		rvm.cacheDropTimer = nil
	}
	if rvm.pauseTimer != nil {
		rvm.pauseTimer.Stop()
		rvm.pauseTimer = nil
	}
	vm := rvm.vm
	eg := rvm.egress
	rvm.vm = nil
	rvm.egress = nil
	rvm.pausedAt = time.Time{}
	rvm.mu.Unlock()
	if vm != nil {
		_ = vm.Stop(ctx)
	}
	if eg != nil {
		_ = eg.Close()
	}
}

func resolveWorkspaceDir(rel string) (string, error) {
	if rel == "" {
		return workspacePath, nil
	}
	if strings.HasPrefix(rel, "/") {
		return "", fmt.Errorf("microvm: invalid workspace dir %q", rel)
	}
	cleaned := path.Clean(rel)
	if cleaned == "." {
		return workspacePath, nil
	}
	if cleaned == ".." || strings.HasPrefix(cleaned, "../") {
		return "", fmt.Errorf("microvm: invalid workspace dir %q", rel)
	}
	return path.Join(workspacePath, cleaned), nil
}

func resolveWorkspaceFile(baseDir, rel string) (string, error) {
	if rel == "" || strings.HasPrefix(rel, "/") {
		return "", fmt.Errorf("microvm: invalid workspace file path %q", rel)
	}
	cleaned := path.Clean(rel)
	if cleaned == "." || cleaned == ".." || strings.HasPrefix(cleaned, "../") {
		return "", fmt.Errorf("microvm: invalid workspace file path %q", rel)
	}
	return path.Join(baseDir, cleaned), nil
}

func (b *MicroVM) Start(ctx context.Context, runID string, spec ExecSpec) (Process, error) {
	dir, err := resolveWorkspaceDir(spec.Dir)
	if err != nil {
		return nil, err
	}

	var writes []guestproto.FileWrite
	for rel, data := range spec.Files {
		filePath, err := resolveWorkspaceFile(dir, rel)
		if err != nil {
			return nil, err
		}
		writes = append(writes, guestproto.FileWrite{
			Path: filePath,
			Data: data,
			Mode: 0o644,
			UID:  1000,
			GID:  1000,
		})
	}

	rvm, err := b.acquireVM(ctx, runID)
	if err != nil {
		return nil, err
	}
	ok := false
	defer func() {
		if !ok {
			b.releaseVM(rvm)
		}
	}()
	// Read the VM once under the lock and keep it: a resume failure or
	// stopRunVM can clear these fields while this process starts or runs.
	rvm.mu.Lock()
	vm, eg := rvm.vm, rvm.egress
	rvm.mu.Unlock()
	if vm == nil {
		return nil, errors.New("microvm: VM stopped")
	}

	// heldPaths are the credentials this process writes; sweepPaths are
	// removed after it exits unless a process still running holds them.
	var heldPaths []string
	claudeAuth := spec.Env[ClaudeAuthEnv]
	claudeScope := spec.Env[ClaudeAuthScopeEnv]
	codexAuth := spec.Env[CodexAuthEnv]
	codexScope := spec.Env[CodexAuthScopeEnv]
	agyAuthRaw := spec.Env[AntigravityAuthEnv]

	if claudeAuth != "" {
		p := path.Join(homePath, claudeAuthPath)
		writes = append(writes, guestproto.FileWrite{Path: p, Data: []byte(claudeAuth), Mode: 0o600, UID: 1000, GID: 1000})
		heldPaths = append(heldPaths, p)
	}
	if codexAuth != "" {
		p := path.Join(homePath, codexAuthPath)
		writes = append(writes, guestproto.FileWrite{Path: p, Data: []byte(codexAuth), Mode: 0o600, UID: 1000, GID: 1000})
		heldPaths = append(heldPaths, p)
	}
	if agyAuthRaw != "" {
		auth, valid := chatmodels.ParseAntigravityAuth(agyAuthRaw)
		if !valid {
			return nil, errors.New("microvm: invalid Antigravity login bundle")
		}
		for rel, content := range auth.Files {
			cleanRel, cleanOK := chatmodels.CleanAntigravityRelPath(rel)
			if !cleanOK {
				continue
			}
			p := path.Join(homePath, cleanRel)
			writes = append(writes, guestproto.FileWrite{Path: p, Data: []byte(content), Mode: 0o600, UID: 1000, GID: 1000})
			heldPaths = append(heldPaths, p)
		}
	}
	// Sweep the standard secret paths after every process too, except what a
	// process still running in this VM holds (see releaseCredentials).
	sweepPaths := append(append([]string(nil), heldPaths...),
		path.Join(homePath, claudeAuthPath),
		path.Join(homePath, codexAuthPath),
		path.Join(homePath, ".config/antigravity"),
		agyHome, // all but its conversation state: agySweepPaths
		path.Join(homePath, ".ssh"),
	)

	if wf, ok := b.nixConfFileWrite(); ok {
		writes = append(writes, wf)
	}
	if wf, ok := b.nixRegistryFileWrite(); ok {
		writes = append(writes, wf)
	}

	env := map[string]string{
		"HOME":       homePath,
		"USER":       "node",
		"LOGNAME":    "node",
		"TMPDIR":     "/tmp",
		"GOCACHE":    homePath + "/.cache/go-build",
		"NIX_REMOTE": "daemon",
		"PATH":       homePath + "/.nix-profile/bin:/usr/local/go/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:/nix/var/nix/profiles/default/bin",
	}
	b.applyCacheEnv(env)
	b.applyTrustEnv(env)

	var gitPAT string
	for _, k := range []string{"GH_TOKEN", "GITHUB_TOKEN", envName("git:pat")} {
		if v := spec.Env[k]; v != "" && gitPAT == "" {
			gitPAT = v
		}
	}
	gitProxySet := false
	for k, v := range spec.Env {
		if hostOnlyEnv(k) {
			continue
		}
		env[k] = v
	}
	// An SSH-URL checkout fetches through the same host proxy as an HTTPS
	// one (rewriteGitInsteadOfEnv), so the deploy key never enters the VM.
	if gitPAT != "" || spec.Env[SSHKeyEnv] != "" || b.GitUpstreamBase != "" {
		if eg != nil {
			eg.SetGitHandler(newGitUploadProxy(b.GitUpstreamBase, gitPAT))
			gitProxySet = true
		}
		rewriteGitInsteadOfEnv(env, b.GitRewriteFrom)
	}
	pgProxySet := b.attachPlaygroundProxy(spec, env, eg)
	// Only the handler is attached here; the macOS VM boots on the first
	// `mac` call, never for a turn that doesn't make one. A turn whose persona
	// policy disables mac sets MacOSEnv="0" to suppress attachment.
	if spec.Env[MacOSEnv] == "0" {
		delete(env, MacOSEnv)
		if eg != nil {
			eg.SetMacHandler(nil)
		}
	} else if b.MacOS != nil && eg != nil {
		eg.SetMacHandler(b.MacOS.Handler(runID))
		env[MacOSEnv] = "1"
	}

	// Hold the logins before writing them: a process exiting meanwhile either
	// finished its sweep before the hold (it sweeps under credMu) or skips them.
	if len(heldPaths) > 0 {
		rvm.credMu.Lock()
		rvm.holdCredentials(heldPaths)
		rvm.credMu.Unlock()
	}
	rp, err := vm.Client().StartExec(ctx, guestproto.ExecReq{
		Argv:             spec.Argv,
		Env:              env,
		Dir:              dir,
		UID:              1000,
		GID:              1000,
		Files:            writes,
		MemoryLimitBytes: b.MemoryMB << 20,
		PidsLimit:        b.PidsLimit,
		CgroupName:       spec.Name,
	})
	if err != nil {
		// The files may have been written before the exec failed.
		b.releaseCredentials(rvm, heldPaths, sweepPaths)
		if gitProxySet && eg != nil {
			eg.SetGitHandler(b.GitHandler)
		}
		if pgProxySet && eg != nil {
			eg.SetPlaygroundHandler(nil)
		}
		return nil, err
	}
	ok = true
	return &microvmProc{
		b:           b,
		rvm:         rvm,
		vm:          vm,
		eg:          eg,
		rp:          rp,
		claudeAuth:  claudeAuth,
		claudeScope: claudeScope,
		codexAuth:   codexAuth,
		codexScope:  codexScope,
		heldPaths:   heldPaths,
		sweepPaths:  sweepPaths,
		gitProxySet: gitProxySet,
		pgProxySet:  pgProxySet,
	}, nil
}

type microvmProc struct {
	b           *MicroVM
	rvm         *runVM
	vm          microvm.VM
	eg          *microvm.Egress
	rp          *guestproto.RemoteProcess
	claudeAuth  string
	claudeScope string
	codexAuth   string
	codexScope  string
	heldPaths   []string
	sweepPaths  []string
	nixManifest []byte
	gitProxySet bool
	pgProxySet  bool
}

var (
	_ Process            = (*microvmProc)(nil)
	_ NixManifestProcess = (*microvmProc)(nil)
)

func (p *microvmProc) Stdin() io.WriteCloser { return p.rp.Stdin() }
func (p *microvmProc) Stdout() io.Reader     { return p.rp.Stdout() }
func (p *microvmProc) Stderr() io.Reader     { return p.rp.Stderr() }
func (p *microvmProc) Interrupt() error      { return p.rp.Signal(2) }
func (p *microvmProc) Kill() error           { return p.rp.Kill(guestproto.KillGrace) }
func (p *microvmProc) NixManifest() []byte   { return p.nixManifest }

func (p *microvmProc) Wait() (int, error) {
	defer func() {
		if p.gitProxySet && p.eg != nil {
			p.eg.SetGitHandler(p.b.GitHandler)
		}
		if p.pgProxySet && p.eg != nil {
			p.eg.SetPlaygroundHandler(nil)
		}
		if hostDir, ok := p.b.hostWorkspacePath(p.rvm.runID); ok {
			p.b.ensureSafeHostGitConfig(hostDir)
		}
		p.b.releaseVM(p.rvm)
	}()

	ex, err := p.rp.Wait()
	cctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()

	client := p.vm.Client()
	if b, rerr := client.ReadFile(cctx, path.Join(homePath, ".nix-profile/manifest.json"), maxNixManifestBytes); rerr == nil {
		p.nixManifest = b
	}
	p.keepRefreshed(cctx, client, path.Join(homePath, claudeAuthPath), p.claudeAuth, p.claudeScope, p.b.SaveClaudeAuth, chatmodels.ClaudeAuthRefreshed, p.b.VerifyClaudeAuth)
	p.keepRefreshed(cctx, client, path.Join(homePath, codexAuthPath), p.codexAuth, p.codexScope, p.b.SaveCodexAuth, chatmodels.CodexAuthRefreshed, p.b.VerifyCodexAuth)

	// Unlink credentials from /home/node even on error/kill, unless another
	// running process in this VM still holds them.
	p.b.releaseCredentials(p.rvm, p.heldPaths, p.sweepPaths)

	if err != nil {
		return -1, err
	}
	if ex.OOMKilled {
		code := ex.Code
		if code <= 0 {
			code = 137
		}
		limit := p.b.MemoryMB
		if limit <= 0 {
			limit = 2048
		}
		return code, fmt.Errorf("out of memory: killed at the %s memory limit (exit %d)", formatMemLimit(limit), code)
	}
	if ex.Error != "" && ex.Code == 0 {
		return 1, errors.New(ex.Error)
	}
	return ex.Code, nil
}

// hostOnlyEnv reports whether an env var holds a credential that stays on
// the host: logins are written as files the run holds, and git credentials
// are used by the host's fetch proxy and pushes.
func hostOnlyEnv(k string) bool {
	switch k {
	case ClaudeAuthEnv, ClaudeAuthScopeEnv, CodexAuthEnv, CodexAuthScopeEnv, AntigravityAuthEnv,
		"GH_TOKEN", "GITHUB_TOKEN", envName("git:pat"), SSHKeyEnv:
		return true
	}
	return false
}

func formatMemLimit(mb int64) string {
	return strconv.FormatInt(mb, 10) + " MiB"
}

// holdCredentials records that a starting process writes paths. The caller
// holds credMu.
func (rvm *runVM) holdCredentials(paths []string) {
	if rvm.credHolds == nil {
		rvm.credHolds = make(map[string]int)
	}
	for _, p := range paths {
		rvm.credHolds[p]++
	}
}

// releaseCredentials drops a finished process's holds on held and unlinks
// the sweep paths no running process in rvm still holds. A swept directory is
// kept while a held file lies under it.
func (b *MicroVM) releaseCredentials(rvm *runVM, held, sweep []string) {
	rvm.credMu.Lock()
	defer rvm.credMu.Unlock()
	unlink := rvm.releaseHolds(held, sweep)
	rvm.mu.Lock()
	vm := rvm.vm
	rvm.mu.Unlock()
	if len(unlink) == 0 || vm == nil {
		return
	}
	// A fresh budget: the caller's may be spent on refresh saves or the lock.
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	client := vm.Client()
	if i := slices.Index(unlink, agyHome); i >= 0 {
		if entries, err := client.WalkDir(ctx, agyHome, 2); err != nil {
			b.logger().Warn("microvm: list agy home; removing all of it", "run", rvm.runID, "err", err)
		} else {
			unlink = slices.Concat(unlink[:i], agySweepPaths(entries), unlink[i+1:])
		}
	}
	if err := client.UnlinkPaths(ctx, unlink, true); err != nil {
		b.logger().Warn("microvm: remove credentials", "run", rvm.runID, "err", err)
	}
}

// agyHome is Antigravity's home, which holds its login and its conversations.
const agyHome = homePath + "/.gemini"

// agyConversationState are the entries under agyHome that `agy --conversation
// ID` resumes a conversation from (agy 1.5.9). The run's home persists between
// turns, as Claude Code's ~/.claude/projects and Codex's ~/.codex/sessions do.
var agyConversationState = map[string]bool{
	"antigravity-cli/conversations":                 true,
	"antigravity-cli/brain":                         true,
	"antigravity-cli/implicit":                      true,
	"antigravity-cli/annotations":                   true,
	"antigravity-cli/conversation_summaries.db":     true,
	"antigravity-cli/conversation_summaries.db-wal": true,
	"antigravity-cli/conversation_summaries.db-shm": true,
}

// agySweepPaths narrows the sweep of agyHome to everything but its
// conversation state: without it, the next turn's --conversation silently
// starts a fresh conversation. Removing every other entry, rather than a list
// of known login files, keeps a login file Vesper doesn't know of from
// outliving the turn.
// entries is agyHome walked two deep; with no state among them (none listed,
// or agyHome isn't a directory) the whole of agyHome goes, as before.
func agySweepPaths(entries []guestproto.DirEntry) []string {
	var sweep []string
	kept := false
	for _, e := range entries {
		top, rest, nested := strings.Cut(e.Rel, "/")
		switch {
		case agyConversationState[e.Rel]:
			kept = true
		case !nested && top == "antigravity-cli" && e.IsDir:
			// Its entries are swept one by one below.
		case !nested:
			sweep = append(sweep, path.Join(agyHome, e.Rel))
		case top == "antigravity-cli" && !strings.Contains(rest, "/"):
			sweep = append(sweep, path.Join(agyHome, e.Rel))
		}
	}
	if !kept {
		return []string{agyHome}
	}
	return sweep
}

// releaseHolds drops one hold per path in held and returns the sweep paths
// nothing holds any more. The caller holds credMu.
func (rvm *runVM) releaseHolds(held, sweep []string) []string {
	for _, p := range held {
		if rvm.credHolds[p] <= 1 {
			delete(rvm.credHolds, p)
		} else {
			rvm.credHolds[p]--
		}
	}
	unlink := make([]string, 0, len(sweep))
	for _, p := range sweep {
		if !rvm.credentialHeld(p) {
			unlink = append(unlink, p)
		}
	}
	return unlink
}

func (rvm *runVM) credentialHeld(p string) bool {
	for h := range rvm.credHolds {
		if h == p || strings.HasPrefix(h, p+"/") {
			return true
		}
	}
	return false
}

func (p *microvmProc) keepRefreshed(ctx context.Context, client *guestproto.Client, guestFile, current, scope string, save func(context.Context, string, string) error, valid func(string, string) bool, verify func(context.Context, string) error) {
	if current == "" || save == nil {
		return
	}
	b, err := client.ReadFile(ctx, guestFile, maxAuthReadBytes+1)
	if err != nil || len(b) > maxAuthReadBytes {
		return
	}
	next := string(b)
	if !valid(current, next) {
		return
	}
	if verify != nil {
		if err := verify(ctx, next); err != nil {
			p.b.logger().Warn("refreshed oauth failed verification; refusing to persist", "file", guestFile, "err", err)
			return
		}
	}
	if err := save(ctx, scope, next); err != nil {
		p.b.logger().Warn("save refreshed oauth failed", "file", guestFile, "err", err)
	}
}

func (b *MicroVM) ReadOutbox(ctx context.Context, runID string) ([]OutboxFile, []string, error) {
	return readOutboxExec(ctx, b, runID)
}

func (b *MicroVM) RemoveOutbox(ctx context.Context, runID string, names []string) error {
	return removeOutboxExec(ctx, b, runID, names)
}

func (b *MicroVM) ReadVideoFiles(ctx context.Context, runID string, req VideoFilesRequest) ([]VideoFile, error) {
	return readVideoFilesExec(ctx, b, runID, req)
}

func (b *MicroVM) OpenWorkspaceFile(ctx context.Context, runID, rel string, limit int64) (io.ReadCloser, int64, error) {
	return openWorkspaceFileExec(ctx, b, runID, rel, limit)
}

func (b *MicroVM) Cleanup(ctx context.Context) error {
	b.runsMu.Lock()
	ids := make([]string, 0, len(b.vms))
	for id := range b.vms {
		ids = append(ids, id)
	}
	b.runsMu.Unlock()
	for _, id := range ids {
		b.stopRunVM(ctx, id)
	}
	b.cleanupPlaygrounds(ctx)
	b.cleanupDevWorkspaces(ctx)
	b.cleanupCustomApps(ctx)
	b.stopSpares()
	if b.MacOS != nil {
		b.MacOS.StopAll()
	}
	return nil
}

func (b *MicroVM) Close() error {
	b.closeSpares()
	if b.MacOS != nil {
		b.MacOS.Close()
	}
	return b.Cleanup(context.Background())
}

func (b *MicroVM) cacheHandler() http.Handler {
	if b.CacheHandler != nil {
		return b.CacheHandler
	}
	if b.CacheStore != nil {
		return b.CacheStore
	}
	return nil
}

func (b *MicroVM) nixConfFileWrite() (guestproto.FileWrite, bool) {
	if b.CacheStore == nil && len(b.ExtraCACerts) == 0 {
		return guestproto.FileWrite{}, false
	}
	var buf strings.Builder
	buf.WriteString("build-users-group = nixbld\nexperimental-features = nix-command flakes\nsandbox = false\nauto-optimise-store = true\n")
	if b.CacheStore != nil {
		fmt.Fprintf(&buf, "extra-substituters = http://%s/nix\nextra-trusted-public-keys = %s\n",
			microvm.InternalCacheHost, b.CacheStore.NixPublicKey())
	}
	if len(b.ExtraCACerts) > 0 {
		fmt.Fprintf(&buf, "ssl-cert-file = %s\n", guestCABundlePath)
	}
	return guestproto.FileWrite{Path: "/etc/nix/nix.conf", Data: []byte(buf.String()), Mode: 0o644}, true
}

// SetNixpkgsRev updates the pinned nixpkgs commit revision written to
// /etc/nix/registry.json for newly started turns and VMs.
func (b *MicroVM) SetNixpkgsRev(rev string) {
	b.nixRevMu.Lock()
	b.NixpkgsRev = strings.TrimSpace(rev)
	b.nixRevMu.Unlock()
}

func (b *MicroVM) nixpkgsRev() string {
	b.nixRevMu.RLock()
	rev := strings.TrimSpace(b.NixpkgsRev)
	b.nixRevMu.RUnlock()
	return rev
}

func (b *MicroVM) nixRegistryFileWrite() (guestproto.FileWrite, bool) {
	rev := b.nixpkgsRev()
	if rev == "" {
		return guestproto.FileWrite{}, false
	}
	data, err := vmdeps.NixRegistryJSON(rev)
	if err != nil {
		return guestproto.FileWrite{}, false
	}
	return guestproto.FileWrite{Path: "/etc/nix/registry.json", Data: data, Mode: 0o644}, true
}

func (b *MicroVM) applyCacheEnv(env map[string]string) {
	if b.cacheHandler() != nil {
		env["GOPROXY"] = "http://" + microvm.InternalCacheHost + "/goproxy,direct"
		env["npm_config_registry"] = "http://" + microvm.InternalCacheHost + "/npm"
	}
}
