package runner

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgxpool"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/blob"
	"github.com/liamphmurphy/vesper/server/internal/checkpoints"
	"github.com/liamphmurphy/vesper/server/internal/codegraph"
	"github.com/liamphmurphy/vesper/server/internal/harness"
	"github.com/liamphmurphy/vesper/server/internal/media"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/semantic"
	"github.com/liamphmurphy/vesper/server/internal/skillproposals"
	"github.com/liamphmurphy/vesper/server/internal/speech"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/tracker"
	"github.com/liamphmurphy/vesper/server/internal/vmdeps"
	"github.com/liamphmurphy/vesper/server/internal/warroom"
)

// Config tunes a runner.
type Config struct {
	ID            string        // unique per runner process
	MaxConcurrent int           // processes at once (RUNNER_MAX_CONCURRENT)
	MCPURL        string        // Vesper's /mcp as turns reach it
	HostMCPURL    string        // Vesper's /mcp as host-side turns (e.g. local harness) reach it; falls back to MCPURL when empty
	GitHubAPIURL  string        // GitHub's REST API for shipping approved pushes; api.github.com when empty (tests point elsewhere)
	Poll          time.Duration // active/fallback queue poll interval (default 1s)
	// IdlePoll is the fallback queue poll interval while LISTEN is connected and
	// no work is in flight (default 30s when Poll is unset; matches Poll when
	// callers configure an explicit short Poll in tests).
	IdlePoll  time.Duration
	Grace     time.Duration // after SIGINT, before SIGKILL (pause, cancel)
	LogBucket string        // raw harness logs (run-logs)
	// AttachmentBucket holds chat attachments (the artifact bucket).
	AttachmentBucket string
	Version          string
	// RequireHarnessKey refuses to start a run without the harness's API
	// key secret. MicroVM runs need it; local runs can use the host's login.
	RequireHarnessKey bool
	ModelPrices       map[string]harness.Price
	// ChatIdleTTL ends a chat segment idle this long so its workspace is
	// freed; the chat's next message starts a new segment. 0 means
	// DefaultChatIdleTTL.
	ChatIdleTTL time.Duration
	// WarmSessionTTL keeps a chat's initialized stdio harness process alive
	// between turns to avoid CLI/MCP cold-start latency. 0 disables warm reuse.
	WarmSessionTTL time.Duration
	// ChatImageTimeout bounds one Codex image step for a chat on another
	// harness. 0 means DefaultChatImageTimeout.
	ChatImageTimeout time.Duration
	// MaxHold, MaxHoldAttempts and HoldBackoff bound a run held at a provider
	// limit (see hold.go). 0 means the Default of each.
	MaxHold         time.Duration
	MaxHoldAttempts int
	HoldBackoff     time.Duration
	// Playgrounds serves chats' playgrounds (microVM backend only).
	Playgrounds PlaygroundConfig
	// RolloverContextTokens continues a main agent whose context is at least
	// this many tokens in a fresh session at a delegation wake (rollover.go).
	// 0 never rolls over.
	RolloverContextTokens int64
	// RepoMap delivers a generated map of a ticket run's repository at its
	// base commit as a context file (repomap.go, RUNNER_REPO_MAP).
	RepoMap bool
	// ToolApprovalWait bounds how long a requires_approval tool call blocks
	// in-process waiting on a person before timing out. 0 uses
	// defaultToolApprovalWait (90s); < 0 disables blocking wait.
	ToolApprovalWait time.Duration
	// ToolApprovalPoll overrides the poll interval while waiting (0 uses
	// runs.Service's default).
	ToolApprovalPoll time.Duration
}

const defaultToolApprovalWait = 90 * time.Second

func (c Config) toolApprovalWait() time.Duration {
	if c.ToolApprovalWait < 0 {
		return 0
	}
	if c.ToolApprovalWait > 0 {
		return c.ToolApprovalWait
	}
	return defaultToolApprovalWait
}

// DefaultChatIdleTTL is how long an idle chat segment keeps its workspace.
const DefaultChatIdleTTL = 4 * time.Hour

// Blobs stores raw logs and generated chat images (blob.Store).
type Blobs interface {
	Put(ctx context.Context, bucket, key string, body io.Reader, size int64, contentType string) error
	Delete(ctx context.Context, bucket, key string) error
}

// AttachmentStore reads chat attachments and deletes stale ones (blob.Store).
type AttachmentStore interface {
	Get(ctx context.Context, bucket, key string) (blob.Object, error)
	Delete(ctx context.Context, bucket, key string) error
}

type Runner struct {
	// listings counts the model listings in flight (capped by tickModelListings).
	listings atomic.Int32
	// usageChecks counts the usage checks in flight (capped by tickUsageChecks).
	usageChecks atomic.Int32
	// warRooms counts War Room deliberations in flight (capped by tickWarRooms).
	warRooms atomic.Int32
	// otherBackend are ended runs whose workspace is on the other backend, so
	// they don't crowd this runner's sweeps. Only Sweep touches it.
	otherBackend []uuid.UUID
	Cfg          Config
	Pool         *pgxpool.Pool
	Backend      Backend
	Secrets      Revealer
	Tracker      *tracker.Service
	Blobs        Blobs // nil: raw logs aren't kept
	// Attachments reads chat attachments (blob.Store); nil: they're named in
	// the prompt but not delivered, and stale uploads aren't swept.
	Attachments AttachmentStore
	// Workflows moves workflow runs on when a step ends; nil leaves that to the API.
	Workflows *runs.WorkflowEngine
	// Checkpoints captures pre-turn snapshots for chat turns; nil lazily uses Pool.
	Checkpoints *checkpoints.Service
	// Scheduled starts and settles scheduled tasks; nil leaves them idle.
	Scheduled *runs.Service
	// devWSBusy is set while tickDevWorkspace's worker runs.
	devWSBusy atomic.Bool
	// chatDevBusy guards tickChatDevSession; chatDevPollAt throttles live edit refreshes.
	chatDevBusy   atomic.Bool
	chatDevPollAt atomic.Int64
	// Designs draws and inspects design frames linked to a ticket, which its
	// runs receive as context; nil delivers only a note for each frame.
	Designs DesignRenderer
	// StoreSecret saves logins from sign-ins started in Settings; nil leaves
	// them to another runner.
	StoreSecret SecretStorer
	// SpeechBroker and Media, when set (in-process vesper app), pre-synthesize
	// a voiced chat reply's first sentence while the harness is still writing.
	SpeechBroker *speech.Broker
	Media        *media.Service
	// Events, when set (in-process vesper app or tests), streams ephemeral
	// chat.delta tokens and incremental run.event frames directly over /events.
	Events EventPublisher
	// Semantic, when set, runs a fast local on-device Auto-RAG pre-pass before
	// non-temporary chat turns to recall relevant Knowledge, Memories, Chats, and Library docs.
	Semantic     *semantic.Service
	warmSessions warmSessionPool
	// OnHeartbeat runs after a heartbeat succeeds; vesper app uses it to
	// clear its startup flag once the runner is visible in LiveRunners.
	OnHeartbeat func()
	// NixpkgsResolver resolves configured NixOS channels (e.g. nixos-unstable)
	// against Hydra on startup bootstrap and periodic sweeps. Nil disables
	// automatic upstream resolution (used on fake runners and unit tests).
	NixpkgsResolver vmdeps.ChannelResolver
	// NixCacheMaxAge and NixCacheMaxBytes configure periodic host Nix cache LRU
	// eviction (0 uses microvm defaults; negative disables that bound).
	NixCacheMaxAge   time.Duration
	NixCacheMaxBytes int64
	// NixpkgsNow overrides time.Now for nixpkgs refresh & cache LRU tests.
	NixpkgsNow func() time.Time
	Log        *slog.Logger

	mu     sync.Mutex
	active int
	// slotLimit is a temporary cap below Cfg.MaxConcurrent (0: none), read
	// from the runner's registration on each heartbeat (PUT /runner/slot-limit).
	slotLimit int
	wg        sync.WaitGroup
	// sweeping keeps Run to one Sweep in flight (Sweep alone owns otherBackend).
	sweeping atomic.Bool
	// gcSweeping keeps Run to one slow GC sweep in flight at a time.
	gcSweeping atomic.Bool
	// scheduling keeps Run to one scheduled tick in flight off the poll loop.
	scheduling atomic.Bool
	// cacheJobBusy serializes runner_cache_jobs so prewarm/prune jobs never boot-storm microVMs.
	cacheJobBusy atomic.Bool
	// nixpkgsRefreshing prevents startup bootstrap and sweepGC from resolving concurrently.
	nixpkgsRefreshing atomic.Bool
	// lastNixLRUAt stores UnixNano of the last periodic cache-nix LRU sweep.
	lastNixLRUAt atomic.Int64
	// listenerUp reports whether the Postgres LISTEN connection is active, so
	// Run can safely back off to IdlePoll while idle.
	listenerUp atomic.Bool
	// playgrounds is what this process serves of chats' playgrounds; nil
	// when it serves none.
	playgrounds *playgroundHost
	// wtLocks serialises worktree creation, merges and removal per workspace
	// within this runner process. Git locks and the run state machine cover
	// cross-process operations.
	wtLocks sync.Map
	// repoMaps are generated repo maps by repository and commit (repomap.go).
	repoMaps repoMapCache
	// codeGraph caches commit-indexed structural symbol graphs (codegraph_worker.go).
	codeGraphOnce     sync.Once
	codeGraph         *codegraph.Cache
	codeGraphVecsOnce sync.Once
	codeGraphVecs     *codegraph.VectorCache
	// prGateHist caches passing per-command Tier 2 PR gate results across turns
	// so remediation turns skip untouched stacks/commands (pr_gates.go).
	prGateHistOnce sync.Once
	prGateHist     *prGateCommandCache
}

const tokenEnv = "VESPER_TOKEN"

func (r *Runner) q() *store.Queries { return store.New(r.Pool) }

func (r *Runner) system() tracker.Actor { return tracker.Actor{Type: "system"} }

const (
	defaultActivePoll = time.Second
	defaultIdlePoll   = 30 * time.Second
	heartbeatInterval = 20 * time.Second
	fastSweepInterval = 60 * time.Second
	gcSweepInterval   = 10 * time.Minute
	scheduleInterval  = 60 * time.Second
)

func (r *Runner) pollIntervals() (active, idle time.Duration) {
	active = r.Cfg.Poll
	idle = r.Cfg.IdlePoll
	if active <= 0 {
		active = defaultActivePoll
		if idle <= 0 {
			idle = defaultIdlePoll
		}
	} else if idle <= 0 {
		idle = active
	}
	return active, idle
}

func (r *Runner) nextPollInterval(activePoll, idlePoll time.Duration) time.Duration {
	if !r.listenerUp.Load() {
		return activePoll
	}
	r.mu.Lock()
	busy := r.active > 0
	r.mu.Unlock()
	if busy || r.listings.Load() > 0 || r.usageChecks.Load() > 0 || r.warRooms.Load() > 0 {
		return activePoll
	}
	return idlePoll
}

// Run polls until ctx is cancelled. In-flight processes are killed on exit;
// their turns run again when a runner starts (the harness resumes).
func (r *Runner) Run(ctx context.Context) error {
	activePoll, idlePoll := r.pollIntervals()
	r.Cfg.Poll = activePoll
	if err := r.Recover(ctx); err != nil {
		return err
	}
	// Hydrate persisted (or self-healed) nixpkgs pin before booting spares,
	// playgrounds, or dev workspaces, then kick off async Hydra bootstrap.
	r.syncNixpkgsRevFromDB(ctx)
	if w, ok := r.Backend.(SpareWarmer); ok {
		w.WarmSpares() // after Recover, which clears spares a previous runner left
	}
	r.refreshNixpkgsAsync(ctx)
	r.expireModelListings(ctx)
	r.ServePlaygrounds(ctx)
	r.InitDevWorkspaces(ctx)
	r.InitChatDevSessions(ctx)
	beat := time.NewTicker(heartbeatInterval)
	defer beat.Stop()
	sweep := time.NewTicker(fastSweepInterval)
	defer sweep.Stop()
	gcSweep := time.NewTicker(gcSweepInterval)
	defer gcSweep.Stop()
	schedule := time.NewTicker(scheduleInterval)
	defer schedule.Stop()
	wake := make(chan struct{}, 1)
	scheduleWake := make(chan struct{}, 1)
	slotLimitWake := make(chan struct{}, 1)
	if r.Pool != nil {
		r.wg.Add(1)
		go func() {
			defer r.wg.Done()
			r.listenForWork(ctx, wake, scheduleWake, slotLimitWake)
		}()
	}
	r.heartbeat(ctx)
	// Before waiting on the ticker: anything missed while Vesper was off runs once now.
	r.scheduleTickAsync(ctx)
	pollTimer := time.NewTimer(r.nextPollInterval(activePoll, idlePoll))
	defer pollTimer.Stop()
	resetPoll := func() {
		if !pollTimer.Stop() {
			select {
			case <-pollTimer.C:
			default:
			}
		}
		pollTimer.Reset(r.nextPollInterval(activePoll, idlePoll))
	}
	for {
		select {
		case <-ctx.Done():
			r.warmSessions.closeAll()
			r.wg.Wait()
			qctx, cancel := context.WithTimeout(context.Background(), controlTimeout)
			_ = r.q().DeleteRunner(qctx, r.Cfg.ID)
			cancel()
			return nil
		case <-beat.C:
			r.heartbeat(ctx)
		case <-slotLimitWake:
			r.refreshSlotLimit(ctx)
		case <-sweep.C:
			// Off this loop: a sweep runs checkpoint pushes, and while one is
			// slow nothing would be claimed and no heartbeat sent. One at a time.
			if r.sweeping.CompareAndSwap(false, true) {
				r.wg.Add(1)
				go func() {
					defer r.wg.Done()
					defer r.sweeping.Store(false)
					r.sweepFast(ctx)
				}()
			}
		case <-gcSweep.C:
			if r.gcSweeping.CompareAndSwap(false, true) {
				r.wg.Add(1)
				go func() {
					defer r.wg.Done()
					defer r.gcSweeping.Store(false)
					r.sweepGC(ctx)
				}()
			}
		case <-pollTimer.C:
			r.Tick(ctx)
			resetPoll()
		case <-wake:
			r.Tick(ctx)
			resetPoll()
		case <-schedule.C:
			r.scheduleTickAsync(ctx)
		case <-scheduleWake:
			r.scheduleTickAsync(ctx)
		}
	}
}

// listenForWork wakes Run as soon as Postgres notifies a run, chat, or
// background work change, letting the fallback poll back off while idle.
func (r *Runner) listenForWork(ctx context.Context, wake, scheduleWake, slotLimitWake chan<- struct{}) {
	for ctx.Err() == nil {
		r.listenOnce(ctx, wake, scheduleWake, slotLimitWake)
		r.listenerUp.Store(false)
		select {
		case <-ctx.Done():
			return
		case <-time.After(time.Second):
		}
	}
}

func signalNonBlocking(ch chan<- struct{}) {
	if ch == nil {
		return
	}
	select {
	case ch <- struct{}{}:
	default:
	}
}

func (r *Runner) listenOnce(ctx context.Context, wake, scheduleWake, slotLimitWake chan<- struct{}) {
	conn, err := r.Pool.Acquire(ctx)
	if err != nil {
		return
	}
	defer func() {
		r.listenerUp.Store(false)
		// Never return a LISTEN connection to the general pool.
		_ = conn.Conn().Close(context.Background())
		conn.Release()
	}()
	if _, err := conn.Exec(ctx, "LISTEN vesper_changes"); err != nil {
		return
	}
	if _, err := conn.Exec(ctx, "LISTEN vesper_work"); err != nil {
		return
	}
	r.listenerUp.Store(true)
	// Recover any work queued before LISTEN took effect.
	signalNonBlocking(wake)
	for {
		n, err := conn.Conn().WaitForNotification(ctx)
		if err != nil {
			return
		}
		tick, sched, slotLimit := classifyRunnerNotify(n.Channel, n.Payload)
		if tick {
			signalNonBlocking(wake)
		}
		if sched {
			signalNonBlocking(scheduleWake)
		}
		if slotLimit {
			signalNonBlocking(slotLimitWake)
		}
	}
}

func classifyRunnerNotify(channel, payload string) (wakeTick, wakeSchedule, wakeSlotLimit bool) {
	if channel == "vesper_work" {
		switch payload {
		case "sign_in", "model_listing", "usage_check", "dev_workspace", "war_room", "skill_mining":
			return true, false, false
		case "scheduled_task":
			return false, true, false
		case "slot_limit":
			return false, false, true
		default:
			return false, false, false
		}
	}
	var p struct {
		Type string `json:"type"`
	}
	if json.Unmarshal([]byte(payload), &p) != nil {
		return false, false, false
	}
	switch p.Type {
	case "run.updated":
		return true, true, false
	case "chat.updated", "playground.updated":
		return true, false, false
	default:
		return false, false, false
	}
}

func shouldWakeRunner(payload string) bool {
	tick, _, _ := classifyRunnerNotify("vesper_changes", payload)
	return tick
}

// Recover requeues work a dead runner left half-done.
func (r *Runner) Recover(ctx context.Context) error {
	if err := r.Backend.Cleanup(ctx); err != nil {
		r.Log.Warn("runner cleanup", "err", err)
	}
	if r.Pool != nil {
		if err := (&warroom.Service{Pool: r.Pool}).RecoverStuckSessions(ctx); err != nil {
			r.Log.Warn("recover war room sessions", "err", err)
		}
		if err := skillproposals.NewService(r.Pool).RecoverStuckMiningJobs(ctx); err != nil {
			r.Log.Warn("recover skill mining jobs", "err", err)
		}
	}
	return r.reconcile(ctx)
}

// StrandedResumeMessage continues a run whose last turn a runner shutdown cut short.
const StrandedResumeMessage = "Vesper's runner restarted while your last turn was running, so it was cut short. " +
	"Continue where you left off, in the same checkout."

// resumeStranded gives a run left running with no turn (see StrandedRuns) a
// turn that continues its session; otherwise it would hold its agent's slot
// forever and every later run of that agent would stay queued.
func (r *Runner) resumeStranded(ctx context.Context) error {
	ids, err := r.q().StrandedRuns(ctx, &r.Cfg.ID)
	if err != nil {
		return err
	}
	for _, id := range ids {
		err := pgx.BeginFunc(ctx, r.Pool, func(tx pgx.Tx) error {
			q := store.New(tx)
			run, err := q.LockRun(ctx, id)
			if err != nil || run.State != "running" {
				return err
			}
			if pending, err := q.HasPendingTurn(ctx, id); err != nil || pending {
				return err
			}
			if _, err := q.StartTurn(ctx, store.StartTurnParams{RunID: id, Trigger: "resume", InputMessage: StrandedResumeMessage}); err != nil {
				return err
			}
			b, _ := json.Marshal(map[string]any{"state": "stranded_resumed", "runner": r.Cfg.ID})
			return q.AddRunEvent(ctx, store.AddRunEventParams{RunID: id, Type: "lifecycle", Payload: b})
		})
		if err != nil {
			return fmt.Errorf("resume stranded run %s: %w", id, err)
		}
	}
	return nil
}

// scheduleTickAsync starts tickScheduled off the main event loop so a
// long-running custom app tool sync never stalls heartbeats or polling.
func (r *Runner) scheduleTickAsync(ctx context.Context) {
	if r.Scheduled == nil || !r.scheduling.CompareAndSwap(false, true) {
		return
	}
	r.wg.Add(1)
	go func() {
		defer r.wg.Done()
		defer r.scheduling.Store(false)
		r.tickScheduled(ctx)
	}()
}

// tickScheduled starts tasks that are due and records runs that have ended.
func (r *Runner) tickScheduled(ctx context.Context) {
	if r.Scheduled == nil {
		return
	}
	if err := r.Scheduled.RunDueScheduled(ctx); err != nil && ctx.Err() == nil {
		r.Log.Error("start scheduled tasks", "err", err)
	}
	if err := r.Scheduled.SettleScheduled(ctx); err != nil && ctx.Err() == nil {
		r.Log.Error("settle scheduled tasks", "err", err)
	}
}

func (r *Runner) heartbeat(ctx context.Context) {
	ctx, cancel := context.WithTimeout(ctx, controlTimeout)
	defer cancel()
	r.mu.Lock()
	n := r.active
	r.mu.Unlock()
	hostDir := ""
	if hf, ok := r.Backend.(HostFolders); ok {
		hostDir = hf.HostWorkspacesDir()
	}
	var cacheStatsRaw []byte
	if db, ok := r.Backend.(RunDependencyBackend); ok {
		if b, merr := json.Marshal(db.CacheStats()); merr == nil {
			cacheStatsRaw = b
		}
	}
	if err := r.q().Heartbeat(ctx, store.HeartbeatParams{ID: r.Cfg.ID, Backend: r.Backend.Name(),
		MaxConcurrent: int32(r.Cfg.MaxConcurrent), Running: int32(n), Version: r.Cfg.Version, HostWorkspacesDir: hostDir, CacheStats: cacheStatsRaw}); err != nil {
		if ctx.Err() == nil {
			r.Log.Warn("heartbeat", "err", err)
		}
		return
	}
	if r.OnHeartbeat != nil {
		r.OnHeartbeat()
	}
	r.refreshSlotLimit(ctx)
}

func (r *Runner) refreshSlotLimit(ctx context.Context) {
	ctx, cancel := context.WithTimeout(ctx, controlTimeout)
	defer cancel()
	limit, err := r.q().RunnerSlotLimit(ctx, r.Cfg.ID)
	if err != nil {
		// Keep the last known cap: a failed read must not lift a thermal cap.
		if ctx.Err() == nil {
			r.Log.Warn("read slot limit", "err", err)
		}
		return
	}
	r.mu.Lock()
	r.slotLimit = 0
	if limit != nil {
		r.slotLimit = int(*limit)
	}
	r.mu.Unlock()
}

// capacity is how many runs this runner takes at once right now: its
// MaxConcurrent, or a lower slot limit while one is set. Work already running
// over a new cap finishes; the runner just claims nothing more until below it.
func (r *Runner) capacity() int {
	if r.slotLimit > 0 && r.slotLimit < r.Cfg.MaxConcurrent {
		return r.slotLimit
	}
	return r.Cfg.MaxConcurrent
}

func (r *Runner) slot() bool {
	r.mu.Lock()
	defer r.mu.Unlock()
	if r.active >= r.capacity() {
		return false
	}
	r.active++
	return true
}

func (r *Runner) release() {
	r.mu.Lock()
	r.active--
	r.mu.Unlock()
	r.wg.Done()
}

// Tick starts what it can: queued runs first (workspace setup), then
// pending turns of running runs. Work runs in goroutines; Wait waits.
func (r *Runner) Tick(ctx context.Context) {
	if err := r.reconcile(ctx); err != nil {
		if ctx.Err() == nil {
			r.Log.Warn("reconcile runner work", "err", err)
		}
		return
	}
	q := r.q()
	r.tickSignIns(ctx)
	r.tickModelListings(ctx)
	r.tickUsageChecks(ctx)
	r.resumeHeld(ctx)
	r.tickPlaygrounds(ctx)
	r.tickDevWorkspace(ctx)
	r.tickChatDevSession(ctx)
	r.tickVMDependencies(ctx)
	r.tickRunnerCacheJobs(ctx)
	r.tickChecks(ctx)
	r.tickWarRooms(ctx)
	for r.slot() {
		token, expires := uuid.New(), time.Now().Add(executionTTL)
		claimCtx, cancel := context.WithTimeout(ctx, controlTimeout)
		run, err := q.ClaimQueuedRun(claimCtx, store.ClaimQueuedRunParams{RunnerID: &r.Cfg.ID, ExecutionToken: &token, ExecutionExpiresAt: &expires})
		cancel()
		if err != nil {
			r.mu.Lock()
			r.active--
			r.mu.Unlock()
			if !errors.Is(err, pgx.ErrNoRows) && ctx.Err() == nil {
				r.Log.Error("claim run", "err", err)
			}
			break
		}
		r.wg.Add(1)
		go func() {
			defer r.release()
			r.execute(ctx, run.ID, false, run.ExecutionToken, run.ExecutionExpiresAt, func(ctx context.Context) { r.start(ctx, run) })
		}()
	}
	for r.slot() {
		token, expires := uuid.New(), time.Now().Add(executionTTL)
		claimCtx, cancel := context.WithTimeout(ctx, controlTimeout)
		turn, err := q.ClaimPendingTurn(claimCtx, store.ClaimPendingTurnParams{ExecutionToken: &token, ExecutionExpiresAt: &expires})
		cancel()
		if err != nil {
			r.mu.Lock()
			r.active--
			r.mu.Unlock()
			if !errors.Is(err, pgx.ErrNoRows) && ctx.Err() == nil {
				r.Log.Error("claim turn", "err", err)
			}
			break
		}
		r.wg.Add(1)
		go func() {
			defer r.release()
			r.execute(ctx, turn.ID, true, turn.ExecutionToken, turn.ExecutionExpiresAt, func(ctx context.Context) { r.turn(ctx, turn) })
		}()
	}
	// Run ready skill-mining jobs only after live runs and turns have claimed slots.
	r.processSkillMining(ctx)
}

// Wait blocks until in-flight work finishes (tests).
func (r *Runner) Wait() { r.wg.Wait() }

// ---------------------------------------------------------------- context

type runCtx struct {
	run                store.Run
	ticket             store.Ticket
	agent              store.Agent
	project            store.Project
	spec               agentdef.Resolved
	chatRepoAtStart    *string
	chatID             uuid.UUID
	streamer           *chatDeltaStreamer
	turnEnv            *turnEnvironment
	prGateCache        *prGateTier2Cache
	remediationAttempt int
	isolateGit         bool // see isolatedGitConfig
	skillReads         *skillReadTracker
}

func (c runCtx) caller() agents.Caller {
	return agents.Caller{Agent: c.agent, Kind: "run", RunID: &c.run.ID}
}

func (r *Runner) runsService() *runs.Service {
	if r.Scheduled != nil {
		return r.Scheduled
	}
	return &runs.Service{Pool: r.Pool, Poll: r.Cfg.ToolApprovalPoll}
}

func (r *Runner) policyCheck(c runCtx) harness.PolicyFunc {
	return func(ctx context.Context, tool string, input map[string]any) (bool, string) {
		if r.Pool == nil && r.Scheduled == nil {
			return false, "Vesper tool policy service unavailable"
		}
		d, err := r.runsService().CheckTool(ctx, c.caller(), runs.ToolCheck{Tool: tool, Input: input, Wait: r.Cfg.toolApprovalWait()})
		if err != nil {
			return false, "Vesper tool policy check failed"
		}
		return d.Decision == "allow", d.Reason
	}
}

func (r *Runner) policyCheckWithSpec(c runCtx, spec agentdef.Resolved) harness.PolicyFunc {
	return func(ctx context.Context, tool string, input map[string]any) (bool, string) {
		if r.Pool == nil && r.Scheduled == nil {
			return false, "Vesper tool policy service unavailable"
		}
		d, err := r.runsService().CheckToolWithSpec(ctx, c.caller(), spec, runs.ToolCheck{Tool: tool, Input: input, Wait: r.Cfg.toolApprovalWait()})
		if err != nil {
			return false, "Vesper tool policy check failed"
		}
		return d.Decision == "allow", d.Reason
	}
}

func (r *Runner) load(ctx context.Context, runID uuid.UUID) (runCtx, error) {
	q := r.q()
	c := runCtx{isolateGit: r.isolatesGit()}
	var err error
	if c.run, err = q.LockRunNoWait(ctx, runID); err != nil {
		return c, err
	}
	if c.run.Purpose == "ticket" && c.run.TicketID != nil {
		if c.ticket, err = q.GetTicketByID(ctx, *c.run.TicketID); err != nil {
			return c, err
		}
	} else if runs.IsChatPurpose(c.run.Purpose) {
		chat, err := q.ChatSessionForRun(ctx, &c.run.ID)
		if err != nil {
			return c, err
		}
		selected := ""
		if c.run.Purpose == runs.PurposeChat && chat.RepoUrl != nil {
			selected = *chat.RepoUrl
		}
		c.chatRepoAtStart = &selected
		c.ticket = store.Ticket{WorkspaceID: chat.WorkspaceID, ProjectID: runs.ProjectIDOrNil(chat.ProjectID), Key: "CHAT-" + chat.ID.String()[:8], Title: chat.Title}
	} else if c.run.Purpose == runs.PurposeResearch {
		job, err := q.ResearchJobForRun(ctx, c.run.ID)
		if err != nil {
			return c, err
		}
		chat, err := q.GetChatSession(ctx, store.GetChatSessionParams{ID: job.ChatID, WorkspaceID: job.WorkspaceID})
		if err != nil {
			return c, err
		}
		c.ticket = store.Ticket{WorkspaceID: job.WorkspaceID, ProjectID: runs.ProjectIDOrNil(chat.ProjectID), Key: "RES-" + job.ID.String()[:8], Title: job.Title}
	} else if c.run.Purpose == runs.PurposeLearning {
		course, err := q.LearningCourseForRun(ctx, c.run.ID)
		if err != nil {
			return c, err
		}
		chat, err := q.GetChatSession(ctx, store.GetChatSessionParams{ID: course.ChatID, WorkspaceID: course.WorkspaceID})
		if err != nil {
			return c, err
		}
		c.ticket = store.Ticket{WorkspaceID: course.WorkspaceID, ProjectID: runs.ProjectIDOrNil(chat.ProjectID), Key: "LRN-" + course.ID.String()[:8], Title: course.Topic}
	} else if c.run.Purpose == runs.PurposeWorkflow {
		wf, err := q.WorkflowRunForAgentRun(ctx, &c.run.ID)
		if err != nil {
			return c, err
		}
		c.ticket = store.Ticket{WorkspaceID: wf.WorkspaceID, ProjectID: runs.ProjectIDOrNil(wf.ProjectID), Key: "WF-" + wf.ID.String()[:8], Title: wf.Name}
	} else {
		plan, err := q.PlanningSessionForRun(ctx, c.run.ID)
		if err != nil {
			return c, err
		}
		c.ticket = store.Ticket{WorkspaceID: plan.WorkspaceID, ProjectID: plan.ProjectID, EpicID: plan.EpicID, Key: "PLAN-" + plan.ID.String()[:8], Title: plan.Goal}
	}
	if c.agent, err = q.GetAgent(ctx, store.GetAgentParams{ID: c.run.AgentID, WorkspaceID: c.run.WorkspaceID}); err != nil {
		return c, err
	}
	// Chats and their workflows may have no project: c.project stays zero, and
	// its uuid.Nil id matches only workspace-level secrets.
	if c.ticket.ProjectID != uuid.Nil {
		if c.project, err = q.GetProject(ctx, store.GetProjectParams{ID: c.ticket.ProjectID, WorkspaceID: c.run.WorkspaceID}); err != nil {
			return c, err
		}
	}
	c.spec, err = runs.Spec(c.run)
	if c.spec.Repository != nil {
		c.project.RepoUrl = c.spec.Repository.URL
		c.project.DefaultBranch = c.spec.Repository.DefaultBranch
	}
	return c, err
}

// addTiming adds to a run's cumulative phase timings. It is best-effort and
// uses its own context so a shutting-down runner still records the phase.
func (r *Runner) addTiming(runID uuid.UUID, setup, harness, checks time.Duration) {
	ctx, cancel := context.WithTimeout(context.Background(), controlTimeout)
	defer cancel()
	err := r.q().AddRunTiming(ctx, store.AddRunTimingParams{ID: runID,
		SetupMs: setup.Milliseconds(), HarnessMs: harness.Milliseconds(), ChecksMs: checks.Milliseconds()})
	if err != nil {
		r.Log.Warn("record timing", "run", runID, "err", err)
	}
}

func (r *Runner) event(ctx context.Context, runID uuid.UUID, typ string, payload map[string]any) {
	b, _ := json.Marshal(payload)
	r.eventJSON(ctx, runID, typ, b)
}

// eventJSON records an event whose payload is already encoded.
func (r *Runner) eventJSON(ctx context.Context, runID uuid.UUID, typ string, b []byte) {
	if err := r.q().AddRunEvent(ctx, store.AddRunEventParams{RunID: runID, Type: typ, Payload: b}); err != nil && ctx.Err() == nil {
		r.Log.Warn("run event", "run", runID, "err", err)
	}
}

const (
	runEventBatchMaxEvents = 64
	runEventBatchMaxBytes  = 512 << 10
	runEventBatchFlushWait = 50 * time.Millisecond
)

type pendingRunEvent struct {
	typ     string
	payload []byte
}

// eventsJSON records a batch of encoded events in order.
func (r *Runner) eventsJSON(ctx context.Context, runID uuid.UUID, evs []pendingRunEvent) {
	if len(evs) == 0 {
		return
	}
	if len(evs) == 1 {
		r.eventJSON(ctx, runID, evs[0].typ, evs[0].payload)
		return
	}
	types := make([]string, len(evs))
	payloads := make([]string, len(evs))
	for i, ev := range evs {
		types[i] = ev.typ
		if len(ev.payload) == 0 {
			payloads[i] = "{}"
		} else {
			payloads[i] = string(ev.payload)
		}
	}
	if err := r.q().AddRunEvents(ctx, store.AddRunEventsParams{RunID: runID, Types: types, Payloads: payloads}); err != nil && ctx.Err() == nil {
		r.Log.Warn("run events", "run", runID, "count", len(evs), "err", err)
	}
}

func (r *Runner) flushRunEvents(ctx context.Context, runID uuid.UUID, ch <-chan pendingRunEvent) {
	var buf []pendingRunEvent
	var bufferedBytes int
	var timer *time.Timer
	var timerC <-chan time.Time
	stopTimer := func() {
		if timer == nil {
			return
		}
		if !timer.Stop() {
			select {
			case <-timer.C:
			default:
			}
		}
		timer = nil
		timerC = nil
	}
	flush := func(flushCtx context.Context) {
		stopTimer()
		if len(buf) == 0 {
			return
		}
		wctx, cancel := context.WithTimeout(flushCtx, controlTimeout)
		r.eventsJSON(wctx, runID, buf)
		cancel()
		clear(buf)
		buf = buf[:0]
		bufferedBytes = 0
	}
	for {
		select {
		case ev, ok := <-ch:
			if !ok {
				flush(context.WithoutCancel(ctx))
				return
			}
			buf = append(buf, ev)
			bufferedBytes += len(ev.payload)
			if len(buf) >= runEventBatchMaxEvents || bufferedBytes >= runEventBatchMaxBytes {
				flush(ctx)
			} else if timer == nil {
				timer = time.NewTimer(runEventBatchFlushWait)
				timerC = timer.C
			}
		case <-timerC:
			timer = nil
			timerC = nil
			flush(ctx)
		}
	}
}

// end finishes a run the runner had to stop (failure or a guard), with a
// timeline entry and the workspace removed.
func (r *Runner) end(ctx context.Context, c runCtx, state, outcome, verb string) {
	if runs.IsChatPurpose(c.run.Purpose) {
		r.failChat(ctx, c, outcome)
		return
	}
	err := pgx.BeginFunc(ctx, r.Pool, func(tx pgx.Tx) error {
		q := store.New(tx)
		run, err := q.LockRun(ctx, c.run.ID)
		if err != nil {
			return err
		}
		if run.State == "completed" || run.State == "failed" || run.State == "cancelled" {
			return nil
		}
		if _, err := q.SetRunState(ctx, store.SetRunStateParams{ID: run.ID, State: state, Outcome: &outcome}); err != nil {
			return err
		}
		if err := q.DropPendingTurns(ctx, run.ID); err != nil {
			return err
		}
		if err := q.ExpireRunApprovals(ctx, run.ID); err != nil {
			return err
		}
		b, _ := json.Marshal(map[string]any{"state": state, "reason": outcome})
		if err := q.AddRunEvent(ctx, store.AddRunEventParams{RunID: run.ID, Type: "lifecycle", Payload: b}); err != nil {
			return err
		}
		if err := runnerRecord(ctx, q, c.run.WorkspaceID, c.ticket.ID, c.ticket.EpicID, r.system(), verb,
			map[string]any{"run_id": run.ID, "reason": outcome}, nil); err != nil {
			return err
		}
		// A delegated run reports to its parent; a parent takes its delegated runs down with it.
		if err := runs.CancelChildren(ctx, q, run.ID, "The main agent's run ended: "+outcome); err != nil {
			return err
		}
		if err := runs.RecomputeAgentStatus(ctx, q, run.AgentID); err != nil {
			return err
		}
		return runs.WakeParent(ctx, q, run, state, outcome)
	})
	if err != nil {
		r.Log.Error("end run", "run", c.run.ID, "err", err)
	}
	// Only a successful run's workspace goes: a failed or cancelled one keeps
	// its checkout (unpushed commits included) for a retry or a person.
	if c.run.ParentRunID == nil && (state == "completed" || c.run.Purpose == runs.PurposeResearch || c.run.Purpose == runs.PurposeWorkflow || c.run.Purpose == runs.PurposeLearning) {
		r.cleanup(context.Background(), c.run.ID) // a delegated run has no workspace of its own
	}
	if c.run.Purpose == runs.PurposeResearch {
		r.advanceResearch(context.Background())
	}
	if c.run.Purpose == runs.PurposeResearch || c.run.Purpose == runs.PurposeLearning {
		r.advanceLearning(context.Background())
	}
	if c.run.Purpose == runs.PurposeWorkflow {
		r.advanceWorkflows(context.Background())
	}
}

func (r *Runner) advanceWorkflows(ctx context.Context) {
	if r.Workflows == nil {
		return
	}
	if err := r.Workflows.AdvanceAll(ctx); err != nil && ctx.Err() == nil {
		r.Log.Warn("advance workflows", "err", err)
	}
}

func (r *Runner) advanceLearning(ctx context.Context) {
	if err := runs.AdvanceLearningCourses(ctx, r.Pool); err != nil && ctx.Err() == nil {
		r.Log.Warn("advance learning", "err", err)
	}
}

// advanceChatTicketRuns tells chats about the runs they started. A ticket
// turn ending is when there's news (a wait on the person, or the end); a chat
// turn ending is when a chat that was busy can hear it.
func (r *Runner) advanceChatTicketRuns(ctx context.Context) {
	if err := runs.AdvanceChatTicketRuns(ctx, r.Pool); err != nil && ctx.Err() == nil {
		r.Log.Warn("advance chat ticket runs", "err", err)
	}
}

func (r *Runner) advanceResearch(ctx context.Context) {
	if err := runs.AdvanceResearchJobs(ctx, r.Pool); err != nil && ctx.Err() == nil {
		r.Log.Warn("advance research", "err", err)
	}
}

// cleanup discards a run's workspace once its work is safe. A failed checkpoint
// keeps the workspace; the sweep tries again.
func (r *Runner) cleanup(ctx context.Context, runID uuid.UUID) {
	if err := r.checkpoint(ctx, runID); err != nil {
		r.Log.Warn("checkpoint before discarding workspace", "run", runID, "err", err)
		return
	}
	r.removeWorktrees(ctx, runID)
	r.stopRunPlaygrounds(ctx, runID)
	if err := r.Backend.RemoveWorkspace(ctx, runID.String()); err != nil {
		r.Log.Warn("remove workspace", "run", runID, "err", err)
		return
	}
	_ = r.q().SetRunWorkspace(ctx, store.SetRunWorkspaceParams{ID: runID, WorkspaceVolume: nil})
}

// redact removes secret values from text shown to people.
func redact(s string, env map[string]string) string {
	for _, v := range env {
		if len(v) >= 6 {
			s = strings.ReplaceAll(s, v, "[redacted]")
		}
	}
	return s
}

func lastLines(s string, n int) string {
	lines := strings.Split(strings.TrimRight(s, "\n"), "\n")
	if len(lines) > n {
		lines = lines[len(lines)-n:]
	}
	return strings.Join(lines, "\n")
}

func runnerRecord(ctx context.Context, q *store.Queries, ws, ticket uuid.UUID, epic *uuid.UUID, actor tracker.Actor, verb string, payload map[string]any, at *time.Time) error {
	if ticket == uuid.Nil {
		return nil
	}
	return tracker.Record(ctx, q, ws, ticket, epic, actor, verb, payload, at)
}
