package main

import (
	"context"
	"crypto/rand"
	"crypto/tls"
	"encoding/hex"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"io"
	"log/slog"
	"net"
	"net/http"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strconv"
	"strings"
	"sync/atomic"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5/pgxpool"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/auth"
	"github.com/liamphmurphy/vesper/server/internal/blob"
	"github.com/liamphmurphy/vesper/server/internal/chatmodels"
	"github.com/liamphmurphy/vesper/server/internal/companion"
	"github.com/liamphmurphy/vesper/server/internal/config"
	"github.com/liamphmurphy/vesper/server/internal/customapps"
	"github.com/liamphmurphy/vesper/server/internal/db"
	"github.com/liamphmurphy/vesper/server/internal/designs"
	"github.com/liamphmurphy/vesper/server/internal/githubpr"
	"github.com/liamphmurphy/vesper/server/internal/httpapi"
	"github.com/liamphmurphy/vesper/server/internal/mail"
	"github.com/liamphmurphy/vesper/server/internal/media"
	"github.com/liamphmurphy/vesper/server/internal/memory"
	"github.com/liamphmurphy/vesper/server/internal/metrics"
	"github.com/liamphmurphy/vesper/server/internal/msgbridge"
	"github.com/liamphmurphy/vesper/server/internal/pdfrender"
	"github.com/liamphmurphy/vesper/server/internal/pgembed"
	"github.com/liamphmurphy/vesper/server/internal/prsync"
	"github.com/liamphmurphy/vesper/server/internal/push"
	"github.com/liamphmurphy/vesper/server/internal/realtime"
	"github.com/liamphmurphy/vesper/server/internal/runner"
	"github.com/liamphmurphy/vesper/server/internal/runner/microvm"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/secrets"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/semantic"
	"github.com/liamphmurphy/vesper/server/internal/speech"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/tracker"
	"github.com/liamphmurphy/vesper/server/internal/transcript"
	"github.com/liamphmurphy/vesper/server/internal/usage"
	"github.com/liamphmurphy/vesper/server/internal/vmdeps"
	"github.com/liamphmurphy/vesper/server/internal/wiki"
)

type appRuntimeMetadata struct {
	URL         string `json:"url"`
	DatabaseURL string `json:"databaseUrl"`
	PID         int    `json:"pid"`
}

const (
	appRunnerGrace        = 30 * time.Second
	appRunnerShutdownWait = appRunnerGrace + 5*time.Second
)

func waitForAppRunner(cancel context.CancelFunc, done <-chan error, timeout time.Duration) bool {
	if cancel != nil {
		cancel()
	}
	if done == nil {
		return true
	}
	timer := time.NewTimer(timeout)
	defer timer.Stop()
	select {
	case <-done:
		return true
	case <-timer.C:
		return false
	}
}

func runApp(ctx context.Context, log *slog.Logger, args []string) error {
	// Security invariant: desktop mode never disables session cookies.
	if v := strings.TrimSpace(os.Getenv("VESPER_NO_SIGNIN")); v != "" && v != "0" && strings.ToLower(v) != "false" {
		return errors.New("vesper app refuses VESPER_NO_SIGNIN: authenticated browser sessions are required")
	}

	secretsKey := strings.TrimSpace(os.Getenv("SECRETS_KEY"))
	box, err := secrets.NewBox(secretsKey)
	if err != nil {
		return fmt.Errorf("vesper app invalid SECRETS_KEY: %w", err)
	}
	if box == nil {
		return errors.New("vesper app requires a 32-byte base64 SECRETS_KEY")
	}

	fs := flag.NewFlagSet("app", flag.ContinueOnError)
	defaultData := defaultAppDataDir()
	dataDirFlag := fs.String("data-dir", envOr("VESPER_APP_DATA_DIR", defaultData), "persistent Vesper desktop data directory")
	addrFlag := fs.String("addr", envOr("VESPER_APP_ADDR", "127.0.0.1:8080"), "loopback listen address for Vesper app")
	companionAddrFlag := fs.String("companion-addr", strings.TrimSpace(os.Getenv("VESPER_COMPANION_ADDR")), "optional TLS listen address for LAN/Tailscale companion devices (e.g. :8443)")
	if err := fs.Parse(args); err != nil {
		return err
	}

	dataDir := *dataDirFlag
	if dataDir == "" {
		return errors.New("vesper app: data-dir is required")
	}
	if !isLoopbackHostPort(*addrFlag) {
		return fmt.Errorf("vesper app refuses non-loopback addr %q", *addrFlag)
	}

	for _, sub := range []string{"postgres", "blobs", "images", "vm", "logs"} {
		if err := os.MkdirAll(filepath.Join(dataDir, sub), 0o755); err != nil {
			return err
		}
	}

	exeDir := ""
	if exe, eerr := os.Executable(); eerr == nil {
		exeDir = filepath.Dir(exe)
	}

	pgBinDir := strings.TrimSpace(os.Getenv("VESPER_POSTGRES_BIN_DIR"))
	if pgBinDir == "" && exeDir != "" {
		cand := filepath.Join(exeDir, "..", "postgres", "bin")
		if st, serr := os.Stat(filepath.Join(cand, "postgres")); serr == nil && !st.IsDir() {
			pgBinDir = cand
		}
	}

	pgCluster, err := pgembed.Start(ctx, pgembed.Config{
		BinDir:   pgBinDir,
		DataDir:  filepath.Join(dataDir, "postgres"),
		Database: "vesper",
		User:     "vesper",
		LogPath:  filepath.Join(dataDir, "logs", "postgres.log"),
		Log:      log,
	})
	if err != nil {
		return fmt.Errorf("embedded postgres: %w", err)
	}
	defer func() {
		sctx, scancel := context.WithTimeout(context.Background(), 10*time.Second)
		_ = pgCluster.Stop(sctx)
		scancel()
	}()

	poolCtx, poolCancel := context.WithTimeout(ctx, 60*time.Second)
	pool, err := db.Open(poolCtx, pgCluster.DSN())
	poolCancel()
	if err != nil {
		return err
	}
	defer pool.Close()

	appCtx, appCancel := context.WithCancel(ctx)
	defer appCancel()

	migCtx, migCancel := context.WithTimeout(ctx, 60*time.Second)
	err = db.Migrate(migCtx, pool)
	migCancel()
	if err != nil {
		return err
	}

	blobCfg := config.Blob{
		Dir:            filepath.Join(dataDir, "blobs"),
		ArtifactBucket: envOr("BLOB_ARTIFACT_BUCKET", "artifacts"),
	}
	blobs := blob.New(blobCfg)
	if err := blobs.EnsureBuckets(ctx); err != nil {
		return err
	}

	arts := &artifacts.Service{Pool: pool, Blobs: blobs, Bucket: blobCfg.ArtifactBucket}
	localName := envOr("LOCAL_USER_NAME", "Local user")
	localEmail := envOr("LOCAL_USER_EMAIL", "me@localhost")
	if _, err := seed.Run(ctx, pool, seed.Options{
		Demo:      false,
		UserName:  localName,
		UserEmail: localEmail,
		Artifacts: arts,
	}); err != nil {
		return fmt.Errorf("seed: %w", err)
	}

	// Seal onboarding claim immediately BEFORE opening the HTTP listener so
	// unauthenticated requests cannot claim the workspace.
	if _, err := pool.Exec(ctx, `UPDATE users SET claimed_at = COALESCE(claimed_at, now())`); err != nil {
		return fmt.Errorf("seal local user claim: %w", err)
	}

	ln, err := net.Listen("tcp", *addrFlag)
	if err != nil {
		return fmt.Errorf("listen %s: %w", *addrFlag, err)
	}
	baseURL := "http://" + ln.Addr().String()

	runtimePath := filepath.Join(dataDir, "runtime.json")
	rtBytes, _ := json.MarshalIndent(appRuntimeMetadata{
		URL:         baseURL,
		DatabaseURL: pgCluster.DSN(),
		PID:         os.Getpid(),
	}, "", "  ")
	if err := os.WriteFile(runtimePath, append(rtBytes, '\n'), 0o600); err != nil {
		_ = ln.Close()
		return err
	}
	defer func() { _ = os.Remove(runtimePath) }()

	designToken := randomHex16()
	workerDir := resolveDesignWorkerDir(exeDir)
	var designWorkerURL string
	if workerDir != "" {
		workerPort, stopFn, werr := startDesignWorker(appCtx, log, workerDir, designToken, filepath.Join(dataDir, "logs", "design-worker.log"))
		if werr != nil {
			_ = ln.Close()
			return fmt.Errorf("start design worker: %w", werr)
		}
		defer stopFn()
		designWorkerURL = fmt.Sprintf("http://127.0.0.1:%d/internal/designs", workerPort)
	}

	jobs, err := metrics.NewClient(pool, log)
	if err != nil {
		_ = ln.Close()
		return err
	}
	if err := jobs.Start(appCtx); err != nil {
		_ = ln.Close()
		return err
	}
	defer func() {
		jctx, jcancel := context.WithTimeout(context.Background(), 10*time.Second)
		_ = jobs.Stop(jctx)
		jcancel()
	}()

	q := store.New(pool)
	secretsSvc := &secrets.Service{Q: q, Box: box}
	trackerSvc := &tracker.Service{Pool: pool}
	events := realtime.New()
	go events.Run(appCtx, pool)

	cfg, err := config.Load()
	if err != nil {
		_ = ln.Close()
		return err
	}
	appCfg := cfg
	appCfg.DatabaseURL = pgCluster.DSN()
	appCfg.Blob = blobCfg
	appCfg.SecretsKey = secretsKey
	appCfg.PublicURL = baseURL
	appCfg.WebURL = baseURL

	var runnerStarting atomic.Bool
	disableRunner := os.Getenv("VESPER_APP_DISABLE_RUNNER") == "1"
	if !disableRunner {
		runnerStarting.Store(true)
	}

	speechBroker := speech.NewBroker(2 * time.Minute)
	defer speechBroker.Close()

	version := appCfg.Version
	srv := &httpapi.Server{
		AnonymousAPI: false,
		Events:       events,
		SpeechBroker: speechBroker,
		Version:      version,
		Checks:       map[string]httpapi.Pinger{"postgres": pool, "s3": blobs},
		Pool:         pool,
		Q:            q,
		Tracker:      trackerSvc,
		Artifacts:    arts,
		Agents:       &agents.Service{Pool: pool},
		Secrets:      secretsSvc,
		Runs: &runs.Service{
			Pool:                  pool,
			Secrets:               secretsSvc,
			Artifacts:             arts,
			Tracker:               trackerSvc,
			RequireHarnessKey:     true,
			PlanModels:            (&chatmodels.QueuedListings{Pool: pool}).Models,
			Transcripts:           transcript.Shared,
			RolloverContextTokens: int64(appCfg.RolloverContextTokens),
		},
		Wiki:                   &wiki.Service{Pool: pool, Artifacts: arts, Tracker: trackerSvc},
		PublicURL:              baseURL,
		Blobs:                  blobs,
		ArtifactBucket:         blobCfg.ArtifactBucket,
		DesignWorker:           &designs.Worker{URL: designWorkerURL, Token: designToken},
		PDF:                    &pdfrender.Native{FontsDir: pdfFontsDir(workerDir)},
		Log:                    log,
		Usage:                  &usage.Service{Q: q, Log: log, Queued: true},
		Exporter:               exporter(appCfg, pool, log),
		RunnerStarting:         runnerStarting.Load,
		NixpkgsResolver:        vmdeps.NewHydraChannelResolver(),
		CustomAppNixScratchDir: filepath.Join(dataDir, "custom-app-nix"),
	}
	srv.Runs.CustomApps = srv.CustomApps()
	defer srv.CloseCustomApps()
	defer srv.CloseMedia()
	go srv.Wiki.RunVaultWorker(appCtx, log)
	folderSyncSvc := wiki.NewFolderSyncService(srv.Wiki, log)
	srv.FolderSync = folderSyncSvc
	msgBridgeSvc := msgbridge.NewService(pool)
	srv.MsgBridge = msgBridgeSvc
	go msgBridgeSvc.Start(appCtx)
	go folderSyncSvc.RunLoop(appCtx)
	go push.NewDispatcher(pool, q, srv.PushService(), log).Run(appCtx)
	if appCfg.PRSyncInterval > 0 {
		prSyncer := &prsync.Syncer{Pool: pool, Secrets: secretsSvc, Tracker: trackerSvc, Log: log, MinAge: time.Duration(appCfg.PRSyncInterval) * time.Second,
			OnPREvent: func(pctx context.Context, ev prsync.PREvent) {
				_, _ = srv.Runs.EmitEvent(pctx, runs.AutomationEventInput{
					WorkspaceID: ev.WorkspaceID,
					Kind:        runs.TriggerPREvent,
					DedupKey:    fmt.Sprintf("pr:%s:%d:%s:%s", ev.Repo, ev.PRNumber, ev.EventType, ev.HeadSHA),
					Summary:     fmt.Sprintf("PR #%d (%s) %s", ev.PRNumber, ev.Repo, ev.EventType),
					Payload: map[string]any{
						"event_type": ev.EventType,
						"repo":       ev.Repo,
						"pr_number":  ev.PRNumber,
						"pr_url":     ev.PRURL,
						"branch":     ev.Branch,
						"head_sha":   ev.HeadSHA,
					},
				})
			}}
		srv.SyncSpacePRs = func(ctx context.Context, ws, user, space uuid.UUID) error {
			_, err := prSyncer.SyncSpace(ctx, ws, user, space)
			return err
		}
		go prSyncer.Run(appCtx, time.Duration(appCfg.PRSyncInterval)*time.Second)
		approvals := &githubpr.ApprovalSyncer{Queries: q, Secrets: secretsSvc, GitHub: &githubpr.Service{BaseURL: srv.GitHubAPIURL}, Log: log}
		go approvals.Run(appCtx, time.Duration(appCfg.PRSyncInterval)*time.Second)
	}
	go srv.Runs.RunAutomationPoller(appCtx, log)
	if appCfg.MemoryConsolidateInterval > 0 {
		go memory.RunConsolidation(appCtx, q, log, time.Duration(appCfg.MemoryConsolidateInterval)*time.Second)
	}
	mailSvc := &mail.Service{Pool: pool, Q: q, Box: box, Log: log}
	srv.Mail = mailSvc
	go mailSvc.Run(appCtx, 15*time.Second)

	semanticSvc := semantic.New(q, semantic.DefaultEmbedderForDataDir(dataDir), log)
	semanticSvc.Blobs = blobs
	semanticSvc.BlobBucket = blobCfg.ArtifactBucket
	srv.Semantic = semanticSvc
	defer semanticSvc.Close()
	go semanticSvc.StartNeuralModelUpgrade(appCtx, dataDir, log)
	go semanticSvc.RunIndexer(appCtx, log)
	go semanticSvc.RunSleepConsolidator(appCtx, log)

	imgMgr := NewImageManager()
	apiHandler := srv.Handler()
	var companionServer *http.Server
	if addr := strings.TrimSpace(*companionAddrFlag); addr != "" {
		hostName, _ := os.Hostname()
		mat, cerr := companion.LoadOrCreateCert(filepath.Join(dataDir, "companion"), hostName)
		if cerr != nil {
			_ = ln.Close()
			return fmt.Errorf("companion tls cert: %w", cerr)
		}
		cln, lerr := net.Listen("tcp", addr)
		if lerr != nil {
			_ = ln.Close()
			return fmt.Errorf("companion listen %s: %w", addr, lerr)
		}
		companionPort := cln.Addr().(*net.TCPAddr).Port
		srv.Companion = &httpapi.CompanionRuntimeInfo{
			Enabled:         true,
			Port:            companionPort,
			CertFingerprint: mat.FingerprintSHA256,
		}
		// Companion listener is TLS-only for paired LAN/Tailscale devices; it
		// omits loopbackHostOnly because clients connect by LAN/Tailscale IP or
		// MagicDNS, and relies on TLS + paired bearer token / session cookie auth.
		companionServer = &http.Server{
			Handler:           buildAppMux(apiHandler, imgMgr),
			ReadHeaderTimeout: 10 * time.Second,
			TLSConfig:         mat.Config,
		}
		companionServer.RegisterOnShutdown(events.Close)
		go func() {
			if err := companionServer.Serve(tls.NewListener(cln, mat.Config)); err != nil && !errors.Is(err, http.ErrServerClosed) {
				log.Error("companion listener stopped", "err", err)
			}
		}()
		log.Info("companion TLS listener ready", "addr", cln.Addr().String(), "fingerprint", mat.FingerprintSHA256)
	}

	// Only the outer listener checks Host: microVMs reach apiHandler in-process as
	// api.vesper.internal, which is not a loopback name.
	topHandler := loopbackHostOnly(buildAppMux(apiHandler, imgMgr), ln.Addr().(*net.TCPAddr).Port)

	hs := &http.Server{
		Handler:           topHandler,
		ReadHeaderTimeout: 10 * time.Second,
	}
	hs.RegisterOnShutdown(events.Close) // open /events streams would hold Shutdown to its deadline
	errc := make(chan error, 1)
	go func() { errc <- hs.Serve(ln) }()

	var runnerDone chan error
	if !disableRunner {
		runnerDone = make(chan error, 1)
		mediaSvc := srv.MediaService()
		go func() {
			defer runnerStarting.Store(false)
			runnerDone <- runAppMicroVMRunner(appCtx, log, dataDir, exeDir, baseURL, designWorkerURL, designToken, pool, blobs, box, blobCfg.ArtifactBucket, appCfg, apiHandler, imgMgr, speechBroker, mediaSvc, events, semanticSvc, srv.SetCustomAppVM, srv.SetNixpkgsRevHook, func() {
				runnerStarting.Store(false)
			})
		}()
	}

	shutdownApp := func() error {
		appCancel()
		sctx, scancel := context.WithTimeout(context.Background(), 10*time.Second)
		if companionServer != nil {
			_ = companionServer.Shutdown(sctx)
		}
		serr := hs.Shutdown(sctx)
		scancel()
		if !waitForAppRunner(appCancel, runnerDone, appRunnerShutdownWait) {
			log.Warn("runner did not finish within shutdown wait", "timeout", appRunnerShutdownWait)
		}
		return serr
	}

	// The native shell asks for a one-time sign-in code on stdout (its own pipe), so it can
	// sign its web view in without reading runtime.json or running sign-in-link.
	if os.Getenv("VESPER_APP_SIGN_IN_CODE") == "stdout" {
		code, cerr := auth.NewSignInCode(appCtx, q)
		if cerr != nil {
			_ = shutdownApp()
			return fmt.Errorf("sign-in code: %w", cerr)
		}
		fmt.Printf("VESPER_SIGN_IN_CODE=%s\n", code)
	}
	fmt.Printf("VESPER_READY_URL=%s\n", baseURL)
	log.Info("vesper app ready", "url", baseURL, "data_dir", dataDir, "design_worker_dir", workerDir)

	var serveErr error
	select {
	case err := <-errc:
		if !errors.Is(err, http.ErrServerClosed) {
			serveErr = err
		}
	case <-appCtx.Done():
	}

	if serr := shutdownApp(); serr != nil && serveErr == nil {
		serveErr = serr
	}
	return serveErr
}

func buildAppMux(apiHandler http.Handler, imgMgr *ImageManager) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		p := r.URL.Path
		if p == "/internal" || strings.HasPrefix(p, "/internal/") {
			http.NotFound(w, r)
			return
		}
		if p == "/api/v1/system/vm-image" && r.Method == http.MethodGet && imgMgr != nil {
			w.Header().Set("Content-Type", "application/json")
			_ = json.NewEncoder(w).Encode(imgMgr.Status())
			return
		}
		if strings.HasPrefix(p, "/api/") || p == "/mcp" || strings.HasPrefix(p, "/mcp/") || p == "/events" || p == httpapi.SignInPage {
			apiHandler.ServeHTTP(w, r)
			return
		}
		http.NotFound(w, r)
	})
}

// loopbackHostOnly refuses requests whose Host isn't a loopback name for this
// listener's port. A page on another site that rebinds its DNS to 127.0.0.1
// still sends its own Host, so it can't reach the API or the UI through it.
func loopbackHostOnly(next http.Handler, port int) http.Handler {
	p := strconv.Itoa(port)
	allowed := map[string]bool{
		net.JoinHostPort("127.0.0.1", p): true,
		net.JoinHostPort("localhost", p): true,
		net.JoinHostPort("::1", p):       true,
	}
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if !allowed[strings.ToLower(r.Host)] {
			http.Error(w, "unknown host", http.StatusMisdirectedRequest)
			return
		}
		next.ServeHTTP(w, r)
	})
}

func runAppMicroVMRunner(
	ctx context.Context,
	log *slog.Logger,
	dataDir, exeDir, baseURL, designWorkerURL, designToken string,
	pool *pgxpool.Pool,
	blobs *blob.Store,
	box *secrets.Box,
	artifactBucket string,
	cfg config.Config,
	apiHandler http.Handler,
	imgMgr *ImageManager,
	speechBroker *speech.Broker,
	mediaSvc *media.Service,
	events *realtime.Hub,
	semanticSvc *semantic.Service,
	setCustomAppVM func(customapps.VMBackend),
	setNixpkgsRevHook func(func(string)),
	onHeartbeat func(),
) error {
	kernel := ResolveKernelPath(cfg.Runner.KernelPath, dataDir, exeDir)
	if kernel == "" {
		log.Warn("vesper app microvm kernel missing; runner inactive")
		return nil
	}
	rootfs, err := imgMgr.EnsureRootfs(ctx, cfg.Runner.RootfsPath, dataDir, os.Getenv("VESPER_IMAGE_SOURCE_DIR"), exeDir)
	if err != nil {
		log.Warn("vesper app rootfs unavailable; runner inactive", "err", err)
		return nil
	}

	vmDir := filepath.Join(dataDir, "vm")
	var cacheStore *microvm.CacheStore
	if cs, cerr := microvm.NewCacheStore(microvm.CacheStoreConfig{Dir: filepath.Join(vmDir, "caches")}); cerr == nil {
		cacheStore = cs
	} else {
		log.Warn("vesper app cache store disabled", "err", cerr)
	}

	// A bad file shouldn't take the runner down with it: turns still reach
	// every host the proxy doesn't inspect, and the log says why the rest fail.
	var extraCA []byte
	if len(cfg.Runner.ExtraCAFiles) > 0 {
		if extraCA, err = runner.LoadExtraCACerts(cfg.Runner.ExtraCAFiles...); err != nil {
			log.Error("vesper app extra CA certificates ignored", "err", err)
		} else {
			log.Info("vesper app extra CA certificates loaded", "files", len(cfg.Runner.ExtraCAFiles), "bytes", len(extraCA))
		}
	}

	secretStore := &secrets.Service{Q: store.New(pool), Box: box}
	saveClaude, saveCodex := buildAuthSavers(secretStore)
	driver := microvm.NewVZDriver()
	m := &runner.MicroVM{
		Driver:           driver,
		MacOS:            macOSGuests(log, cfg.Runner.MacOS, vmDir, driver),
		StateDir:         vmDir,
		KernelPath:       kernel,
		RootfsPath:       rootfs,
		HostWorkspaces:   cfg.Runner.HostWorkspaces,
		CPUs:             cfg.Runner.CPUs,
		MemoryMB:         cfg.Runner.MemoryMB,
		PidsLimit:        cfg.Runner.PidsLimit,
		WarmTTL:          cfg.Runner.WarmTTL,
		CacheDropDelay:   runner.DefaultCacheDropDelay,
		PauseSettleDelay: runner.DefaultPauseSettleDelay,
		SpareVMs:         cfg.Runner.SpareVMs,
		MCPURL:           "http://" + microvm.InternalAPIHost + "/mcp",
		APIHandler:       apiHandler,
		APIUpstream:      baseURL,
		CacheStore:       cacheStore,
		ExtraCACerts:     extraCA,
		NixpkgsRev:       vmdeps.DefaultNixpkgsRev,
		SaveClaudeAuth:   saveClaude,
		SaveCodexAuth:    saveCodex,
		Log:              log,
	}
	defer func() {
		if setNixpkgsRevHook != nil {
			setNixpkgsRevHook(nil)
		}
		if setCustomAppVM != nil {
			setCustomAppVM(nil)
		}
		_ = m.Close()
	}()
	if setCustomAppVM != nil {
		setCustomAppVM(m)
	}
	if setNixpkgsRevHook != nil {
		setNixpkgsRevHook(m.SetNixpkgsRev)
	}

	host, _ := os.Hostname()
	arts := &artifacts.Service{Pool: pool, Blobs: blobs, Bucket: artifactBucket}
	workflows := runs.NewWorkflowEngine(pool, arts, &tracker.Service{Pool: pool})
	workflows.Catalog = chatmodels.Catalog{
		RequireKey:  true,
		Secrets:     secretStore,
		PlanModels:  (&chatmodels.QueuedListings{Pool: pool}).Models,
		LocalModels: chatmodels.LocalModelsFromPool(pool),
	}
	geminiImageStatus := func(ctx context.Context, ws uuid.UUID) (string, bool, string) {
		return mediaSvc.ImageProviderStatus(ctx, ws, "gemini")
	}
	workflows.GeminiImageStatus = geminiImageStatus
	r := &runner.Runner{
		Cfg: runner.Config{
			ModelPrices:           cfg.Runner.ModelPrices,
			ID:                    fmt.Sprintf("%s-app-%d", host, os.Getpid()),
			MaxConcurrent:         cfg.Runner.MaxConcurrent,
			MCPURL:                "http://" + microvm.InternalAPIHost + "/mcp",
			HostMCPURL:            baseURL + "/mcp",
			Grace:                 appRunnerGrace,
			LogBucket:             "run-logs",
			AttachmentBucket:      artifactBucket,
			Version:               cfg.Version,
			RequireHarnessKey:     true,
			ChatIdleTTL:           cfg.Runner.ChatIdleTTL,
			WarmSessionTTL:        runner.DefaultWarmSessionTTL,
			MaxHold:               cfg.Runner.MaxHold,
			MaxHoldAttempts:       cfg.Runner.MaxHoldAttempts,
			RolloverContextTokens: int64(cfg.RolloverContextTokens),
			RepoMap:               cfg.Runner.RepoMap,
			Playgrounds: runner.PlaygroundConfig{
				Ports:   appPlaygroundPorts(cfg.Runner.PlaygroundPorts),
				Host:    "127.0.0.1",
				IdleTTL: cfg.Runner.PlaygroundIdleTTL,
				// The window loads localhost; baseURL is the 127.0.0.1 listener.
				Origins: origins(baseURL, localhostURL(baseURL)),
			},
		},
		Pool:            pool,
		Backend:         m,
		Secrets:         secretStore,
		Tracker:         &tracker.Service{Pool: pool},
		Blobs:           blobs,
		Attachments:     blobs,
		Log:             log,
		NixpkgsResolver: vmdeps.NewHydraChannelResolver(),
		SpeechBroker:    speechBroker,
		Media:           mediaSvc,
		Events:          events,
		Semantic:        semanticSvc,
		Workflows:       workflows,
		Designs:         &designs.Service{Pool: pool, Worker: &designs.Worker{URL: designWorkerURL, Token: designToken}, Blobs: blobs, Bucket: artifactBucket},
		Scheduled: &runs.Service{
			Pool:                  pool,
			Secrets:               secretStore,
			Tracker:               &tracker.Service{Pool: pool},
			Artifacts:             arts,
			RequireHarnessKey:     true,
			PlanModels:            (&chatmodels.QueuedListings{Pool: pool}).Models,
			RolloverContextTokens: int64(cfg.RolloverContextTokens),
			GeminiImageStatus:     geminiImageStatus,
		},
		StoreSecret: func(ctx context.Context, ws, by uuid.UUID, name, value string) error {
			_, err := secretStore.Set(ctx, ws, by, secrets.SetInput{Name: name, Value: value})
			return err
		},
		OnHeartbeat: onHeartbeat,
	}
	log.Info("vesper app microvm runner started", "kernel", kernel, "rootfs", rootfs)
	return r.Run(ctx)
}

// startDesignWorker runs the bundled headless design worker (design-worker/server.mjs, bundled by
// design-worker/scripts/build.mjs) on a free loopback port with node, and waits until it listens.
func startDesignWorker(ctx context.Context, log *slog.Logger, workerDir, designToken, logPath string) (int, func(), error) {
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		return 0, nil, err
	}
	port := ln.Addr().(*net.TCPAddr).Port
	_ = ln.Close()

	nodeBin := strings.TrimSpace(os.Getenv("VESPER_NODE_BIN"))
	if nodeBin == "" {
		var lerr error
		nodeBin, lerr = exec.LookPath("node")
		if lerr != nil {
			return 0, nil, fmt.Errorf("node binary not found (set VESPER_NODE_BIN): %w", lerr)
		}
	}

	serverJS := filepath.Join(workerDir, "server.mjs")
	cmd := exec.Command(nodeBin, serverJS)
	cmd.Dir = workerDir
	cmd.Env = []string{
		"PATH=" + os.Getenv("PATH"),
		"HOME=" + os.Getenv("HOME"),
		"NODE_ENV=production",
		"HOSTNAME=127.0.0.1",
		"PORT=" + strconv.Itoa(port),
		"DESIGN_WORKER_TOKEN=" + designToken,
	}

	var lf *os.File
	if logPath != "" {
		if f, oerr := os.OpenFile(logPath, os.O_CREATE|os.O_WRONLY|os.O_APPEND, 0o644); oerr == nil {
			lf = f
			cmd.Stdout = f
			cmd.Stderr = f
		}
	}
	if lf == nil {
		cmd.Stdout = io.Discard
		cmd.Stderr = io.Discard
	}

	if err := cmd.Start(); err != nil {
		if lf != nil {
			_ = lf.Close()
		}
		return 0, nil, err
	}
	done := make(chan struct{})
	go func() {
		_ = cmd.Wait()
		if lf != nil {
			_ = lf.Close()
		}
		close(done)
	}()

	wctx, cancel := context.WithTimeout(ctx, 20*time.Second)
	defer cancel()
	addr := fmt.Sprintf("127.0.0.1:%d", port)
	for {
		c, derr := (&net.Dialer{Timeout: 250 * time.Millisecond}).DialContext(wctx, "tcp", addr)
		if derr == nil {
			_ = c.Close()
			break
		}
		select {
		case <-done:
			return 0, nil, errors.New("design worker exited prematurely")
		case <-wctx.Done():
			_ = cmd.Process.Kill()
			return 0, nil, fmt.Errorf("design worker did not listen: %w", wctx.Err())
		case <-time.After(50 * time.Millisecond):
		}
	}

	stopFn := func() {
		if cmd.Process == nil {
			return
		}
		_ = cmd.Process.Signal(os.Interrupt)
		select {
		case <-done:
		case <-time.After(3 * time.Second):
			_ = cmd.Process.Kill()
			<-done
		}
	}
	return port, stopFn, nil
}

// pdfFontsDir is where the design worker's bundled fonts live, which the PDF
// renderer serves too; empty lets pdfrender look for them itself.
func pdfFontsDir(workerDir string) string {
	if workerDir == "" {
		return ""
	}
	return filepath.Join(workerDir, "fonts")
}

func resolveDesignWorkerDir(exeDir string) string {
	var cands []string
	if d := strings.TrimSpace(os.Getenv("VESPER_DESIGN_WORKER_DIR")); d != "" {
		cands = append(cands, d)
	}
	if exeDir != "" {
		cands = append(cands,
			filepath.Join(exeDir, "..", "design-worker"),
			filepath.Join(exeDir, "design-worker"),
		)
	}
	for _, c := range cands {
		if st, err := os.Stat(filepath.Join(c, "server.mjs")); err == nil && !st.IsDir() {
			return c
		}
	}
	return ""
}

func defaultAppDataDir() string {
	home, err := os.UserHomeDir()
	if err == nil && runtime.GOOS == "darwin" {
		return filepath.Join(home, "Library", "Application Support", "Vesper")
	}
	if dir, err := os.UserConfigDir(); err == nil {
		return filepath.Join(dir, "Vesper")
	}
	return filepath.Join(os.TempDir(), "vesper-app")
}

func isLoopbackHostPort(addr string) bool {
	host, _, err := net.SplitHostPort(addr)
	if err != nil {
		return false
	}
	if strings.EqualFold(host, "localhost") {
		return true
	}
	ip := net.ParseIP(host)
	return ip != nil && ip.IsLoopback()
}

func envOr(key, fallback string) string {
	if v := strings.TrimSpace(os.Getenv(key)); v != "" {
		return v
	}
	return fallback
}

func randomHex16() string {
	var b [16]byte
	_, _ = rand.Read(b[:])
	return hex.EncodeToString(b[:])
}

// appPlaygroundPorts are the gateway ports for playgrounds and the dev
// workspace terminal: RUNNER_PLAYGROUND_PORTS, else the Docker stack's default
// 8090-8094. The app serves them on loopback only.
func appPlaygroundPorts(configured []int) []int {
	if len(configured) > 0 {
		return configured
	}
	return []int{8090, 8091, 8092, 8093, 8094}
}

// localhostURL is baseURL with its loopback IP spelled localhost, the name the
// desktop window loads; "" when baseURL isn't a loopback IP.
func localhostURL(baseURL string) string {
	u, err := url.Parse(baseURL)
	if err != nil {
		return ""
	}
	if ip := net.ParseIP(u.Hostname()); ip == nil || !ip.IsLoopback() {
		return ""
	}
	u.Host = net.JoinHostPort("localhost", u.Port())
	return u.String()
}
