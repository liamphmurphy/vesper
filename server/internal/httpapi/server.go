// Package httpapi implements the generated REST interfaces and mounts them
// alongside the other HTTP surfaces (MCP, SSE) on one mux.
package httpapi

import (
	"bufio"
	"context"
	"encoding/json"
	"errors"
	"log/slog"
	"net"
	"net/http"
	"strings"
	"sync"
	"time"

	"github.com/google/uuid"
	"github.com/gorilla/websocket"
	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgxpool"

	"github.com/liamphmurphy/vesper/server/internal/agentapi"
	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/api"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/auth"
	"github.com/liamphmurphy/vesper/server/internal/blob"
	"github.com/liamphmurphy/vesper/server/internal/checkpoints"
	"github.com/liamphmurphy/vesper/server/internal/codegraph"
	"github.com/liamphmurphy/vesper/server/internal/connectors"
	"github.com/liamphmurphy/vesper/server/internal/customapps"
	"github.com/liamphmurphy/vesper/server/internal/designs"
	"github.com/liamphmurphy/vesper/server/internal/githubpr"
	"github.com/liamphmurphy/vesper/server/internal/mail"
	"github.com/liamphmurphy/vesper/server/internal/media"
	"github.com/liamphmurphy/vesper/server/internal/media/providers/gemini"
	"github.com/liamphmurphy/vesper/server/internal/msgbridge"
	"github.com/liamphmurphy/vesper/server/internal/push"
	"github.com/liamphmurphy/vesper/server/internal/pushreq"
	"github.com/liamphmurphy/vesper/server/internal/realtime"
	"github.com/liamphmurphy/vesper/server/internal/retention"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/secrets"
	"github.com/liamphmurphy/vesper/server/internal/semantic"
	"github.com/liamphmurphy/vesper/server/internal/skillproposals"
	"github.com/liamphmurphy/vesper/server/internal/speech"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/transfer"
	"github.com/liamphmurphy/vesper/server/internal/usage"
	"github.com/liamphmurphy/vesper/server/internal/vmdeps"
	"github.com/liamphmurphy/vesper/server/internal/warroom"
	"github.com/liamphmurphy/vesper/server/internal/wiki"
)

// Pinger is anything the health endpoint can check.
type Pinger interface {
	Ping(ctx context.Context) error
}

type Server struct {
	Events  *realtime.Hub
	Version string
	Checks  map[string]Pinger
	Pool    *pgxpool.Pool
	Q       *store.Queries
	Log     *slog.Logger

	Artifacts *artifacts.Service
	Agents    *agents.Service
	Secrets   *secrets.Service
	Mail      *mail.Service
	Runs      *runs.Service
	Wiki      *wiki.Service
	Semantic  *semantic.Service
	// Retention serves Deep Reader & FSRS-5 active retention; lazily constructed when nil.
	Retention     *retention.Service
	retentionSvc  *retention.Service
	retentionOnce sync.Once
	// MsgBridge serves the allowlisted Messaging Bridge (iMessage / Signal); lazily constructed when nil.
	MsgBridge     *msgbridge.Service
	msgBridgeSvc  *msgbridge.Service
	msgBridgeOnce sync.Once
	// Checkpoints serves pre-turn workspace/Knowledge snapshots for /rollback; lazily constructed when nil.
	Checkpoints     *checkpoints.Service
	checkpointsSvc  *checkpoints.Service
	checkpointsOnce sync.Once
	// SkillProposals serves proposal-gated SKILL.md extraction & Curator; lazily constructed when nil.
	SkillProposals     *skillproposals.Service
	skillProposalsSvc  *skillproposals.Service
	skillProposalsOnce sync.Once
	// Push delivers direct APNs notifications to paired companion devices; lazily constructed when nil.
	Push        *push.Service
	pushSvc     *push.Service
	pushOnce    sync.Once
	cliAuthOnce sync.Once
	cliAuth     *cliAuthStore
	// PublicURL is how agents reach this server (the /mcp link shown with tokens).
	PublicURL      string
	Blobs          *blob.Store
	ArtifactBucket string
	// Exporter writes the whole-instance archive (Settings → Backup & move);
	// nil makes the export endpoint refuse.
	Exporter *transfer.Exporter
	// DesignWorker renders designs; nil leaves renders unavailable.
	DesignWorker *designs.Worker
	// PDF renders render_pdf's HTML to PDF; nil leaves render_pdf unavailable.
	PDF agentapi.PDFRenderer
	// Usage keeps harness plan-usage readings for the activity orb; nil
	// leaves the orb without usage.
	Usage *usage.Service
	// SyncSpacePRs refreshes open GitHub PR states for a space on demand; nil skips sync.
	SyncSpacePRs func(ctx context.Context, workspaceID, userID, spaceID uuid.UUID) error
	// AnonymousAPI serves the person-facing API without a browser session.
	// Tests only: agent containers can reach the API, so a real server must
	// never trust a request just because it arrived.
	AnonymousAPI bool
	// WarRoomRunner overrides War Room deliberation execution synchronously in
	// tests; nil queues deliberations for vesper runner to execute on real harnesses.
	WarRoomRunner warroom.PersonaRunner
	// CustomAppImageTransport overrides outbound transport for custom app image
	// proxying in tests; nil uses usersecrets.SafeTransport.
	CustomAppImageTransport http.RoundTripper
	// CustomAppWSDialer overrides outbound WebSocket dialing for custom app WS
	// proxying in tests; nil uses a gorilla/websocket.Dialer backed by usersecrets.SafeTransport.
	CustomAppWSDialer func(ctx context.Context, targetURL string, headers http.Header, protocols []string) (*websocket.Conn, *http.Response, error)
	// CustomAppMediaTransport overrides the transport custom app video downloads
	// use, for tests; nil uses usersecrets.SafeTransport.
	CustomAppMediaTransport http.RoundTripper
	// customAppMedia runs custom app video downloads; built on first use and
	// shared, because downloads outlive the request that starts them.
	customAppMedia     *customapps.Media
	customAppMediaOnce sync.Once
	// CustomAppHLSListenAddr, CustomAppHLSTransport, and
	// CustomAppHLSAllowInsecureUpstream override the LAN HLS relay in tests.
	CustomAppHLSListenAddr            string
	CustomAppHLSTransport             http.RoundTripper
	CustomAppHLSAllowInsecureUpstream bool
	customAppHLS                      *customapps.HLSRelay
	customAppHLSOnce                  sync.Once
	// CustomAppNixResolve overrides Nix package resolution, for tests.
	CustomAppNixResolve func(context.Context, string) (string, error)
	// WebFetchTransport and WebFetchAllowInsecure override fetch_url's SSRF-checked
	// HTTPS transport in tests; production leaves them nil/false.
	WebFetchTransport     http.RoundTripper
	WebFetchAllowInsecure bool
	// CustomAppNixScratchDir sets where Nix job scratch directories live.
	CustomAppNixScratchDir string
	// CustomAppNixDisableSandbox disables Seatbelt sandboxing for Nix jobs, for tests.
	CustomAppNixDisableSandbox bool
	// CustomAppNixAllowHostFallback opts into host-side Nix execution when no microVM
	// backend is attached, for tests. Production leaves this false (fail-closed).
	CustomAppNixAllowHostFallback bool
	customAppNix                  *customapps.Nix
	customAppNixOnce              sync.Once
	customAppSvc                  *customapps.Service
	customAppSvcOnce              sync.Once
	customAppVMMu                 sync.RWMutex
	customAppVM                   customapps.VMBackend
	// GitHubAPIURL is GitHub's REST API for shipping approved pushes;
	// api.github.com when empty (tests point elsewhere).
	GitHubAPIURL string
	GitHubPR     *githubpr.Service
	// RunnerStarting reports whether an in-process runner (vesper app) is
	// still initializing before its first heartbeat.
	RunnerStarting func() bool
	// NixpkgsResolver resolves NixOS channels (e.g. nixos-unstable) against Hydra
	// for Settings -> Runners "Check now". Nil disables upstream lookups in tests.
	NixpkgsResolver     vmdeps.ChannelResolver
	nixpkgsRevHookMu    sync.RWMutex
	onNixpkgsRevChanged func(rev string)
	// Companion describes the opt-in LAN/Tailscale TLS listener for paired
	// mobile devices; nil when companion access is disabled.
	Companion *CompanionRuntimeInfo

	// MediaRegistry overrides the registered media providers (tests inject fake).
	MediaRegistry *media.Registry
	// SpeechBroker shares live pre-synthesized lead clips between an in-process
	// runner and HTTP speech endpoints.
	SpeechBroker    *speech.Broker
	defaultMediaReg *media.Registry
	mediaRegOnce    sync.Once
	musicRun        *media.MusicRunner
	musicRunOnce    sync.Once
	speechQuota     media.SpeechQuota

	FolderSync        *wiki.FolderSyncService
	defaultFolderSync *wiki.FolderSyncService
	folderSyncOnce    sync.Once

	logins        loginLimiter
	apiOnce       sync.Once
	apiMux        http.Handler
	githubPROnce  sync.Once
	CodeGraph     *codegraph.Explorer
	codeGraphExp  *codegraph.Explorer
	codeGraphOnce sync.Once
}

var _ api.StrictServerInterface = (*Server)(nil)

func (s *Server) mountAPIRoutes(mux *http.ServeMux) {
	s.knowledgeRoutes(mux)
	s.folderSyncRoutes(mux)
	s.knowledgeBaseRoutes(mux)
	s.missionRoutes(mux)
	s.homeRoutes(mux)
	s.semanticRoutes(mux)
	s.memoryInsightRoutes(mux)
	s.dockChatRoutes(mux)
	s.httpClientRoutes(mux)
	s.browserExtensionRoutes(mux)
	s.browserCoPilotRoutes(mux)
	s.speechRoutes(mux)
	s.companionRoutes(mux)
	s.cliAuthRoutes(mux)
	s.readerRetentionRoutes(mux)
	s.sheetsRoutes(mux)
	s.sheetsDataRoutes(mux)
	s.calendarRoutes(mux)
	s.recordingsRoutes(mux)
	s.recordingsCopilotRoutes(mux)
	s.localModelsRoutes(mux)
	s.mailComposeRoutes(mux)
	s.mailClientRoutes(mux)
	s.evalsRoutes(mux)
	s.automationsRoutes(mux)
	s.prWorkbenchRoutes(mux)
	s.warRoomRoutes(mux)
	s.codeGraphRoutes(mux)
	s.dbStudioRoutes(mux)
	s.messagingBridgeRoutes(mux)
	s.checkpointsRoutes(mux)
	s.skillProposalsRoutes(mux)
	s.capabilityProfileRoutes(mux)
	s.heartbeatRoutes(mux)
	s.packsRoutes(mux)
	s.doctorRoutes(mux)
	strict := api.NewStrictHandlerWithOptions(s, nil, api.StrictHTTPServerOptions{
		RequestErrorHandlerFunc: func(w http.ResponseWriter, r *http.Request, err error) {
			writeError(w, http.StatusBadRequest, api.Invalid, err.Error(), "")
		},
		ResponseErrorHandlerFunc: s.responseError,
	})
	api.HandlerWithOptions(strict, api.StdHTTPServerOptions{
		BaseURL:    "/api/v1",
		BaseRouter: mux,
		ErrorHandlerFunc: func(w http.ResponseWriter, r *http.Request, err error) {
			writeError(w, http.StatusBadRequest, api.Invalid, err.Error(), "")
		},
	})
}

func (s *Server) internalAPIHandler() http.Handler {
	s.apiOnce.Do(func() {
		mux := http.NewServeMux()
		s.mountAPIRoutes(mux)
		s.apiMux = mux
	})
	return s.apiMux
}

// Handler returns the root HTTP handler.
func (s *Server) Handler() http.Handler {
	if s.Log == nil {
		s.Log = slog.Default()
	}
	if s.Runs != nil && s.Runs.GeminiImageStatus == nil {
		s.Runs.GeminiImageStatus = func(ctx context.Context, ws uuid.UUID) (string, bool, string) {
			return s.mediaService().ImageProviderStatus(ctx, ws, gemini.ProviderID)
		}
	}
	s.wireAutomationHooks()
	mux := http.NewServeMux()
	s.mountAPIRoutes(mux)
	mux.HandleFunc("GET /api/v1/custom-apps/{slug}/ws", s.handleCustomAppWS)
	mux.HandleFunc("GET /api/v1/custom-apps/{slug}/vm", s.handleGetCustomAppVM)
	mux.HandleFunc("POST /api/v1/custom-apps/{slug}/vm/stop", s.handleStopCustomAppVM)
	mux.HandleFunc("POST /api/v1/custom-apps/{slug}/vm/restart", s.handleRestartCustomAppVM)
	mux.HandleFunc("POST /api/v1/custom-apps/{slug}/vm/window-closed", s.handleCustomAppWindowClosed)
	if s.Events != nil {
		mux.Handle("GET /events", s.Events)
	}
	// Agent API (docs/dev/plan.md §5.2): bearer agent tokens, not the local user.
	deps := s.agentDeps()
	mux.Handle("/mcp", agentapi.MCPHandler(deps, s.Version, s.Log))
	connMCP := agentapi.ConnectorHandler(deps, s.Version)
	customAppMCP := agentapi.CustomAppMCPHandler(deps, s.Version)
	mux.HandleFunc("/mcp/connectors/{slug}", func(w http.ResponseWriter, r *http.Request) {
		if strings.HasPrefix(r.PathValue("slug"), agentdef.CustomAppMCPPrefix) {
			customAppMCP.ServeHTTP(w, r)
			return
		}
		connMCP.ServeHTTP(w, r)
	})
	// More specific than {slug}, so it wins; no connector slug can contain "_".
	mux.Handle("/mcp/connectors/"+agentdef.SecretsMCPName, agentapi.SecretsHandler(deps, s.Version))
	mux.HandleFunc("GET "+connectors.CallbackPath, s.connectorCallback)
	mux.Handle("/api/v1/agent/", agentapi.RESTHandler(deps))
	mux.HandleFunc("GET "+SignInPath, s.signIn)
	mux.HandleFunc("GET "+SignInPage, s.signInPage)
	mux.HandleFunc("GET "+AuthStatusPath, s.authStatus)
	mux.HandleFunc("POST "+AuthSetupPath, s.authSetup)
	mux.HandleFunc("POST "+AuthLoginPath, s.authLogin)
	mux.HandleFunc("POST "+AuthPasswordPath, s.authPassword)
	return requestLog(s.Log, s.signedIn(s.localUser(mux)))
}

// personFacing reports whether a path serves the person's browser, as opposed
// to agents (bearer tokens on /mcp and /api/v1/agent/), probes, sign-in
// itself (the link and the password routes) and the connector OAuth callback (a cross-site redirect, so it
// arrives without the SameSite=Strict cookie; its one-time state protects it).
func personFacing(path string) bool {
	switch {
	case path == "/events":
		return true
	case !strings.HasPrefix(path, "/api/"):
		return false
	case path == "/api/v1/health", path == SignInPath, path == AuthStatusPath, path == AuthSetupPath, path == AuthLoginPath, path == CompanionPairPath, path == CLIAuthStartPath, strings.HasPrefix(path, CLIAuthPollPrefix), path == connectors.CallbackPath, strings.HasPrefix(path, "/api/v1/agent/"):
		return false
	case strings.HasPrefix(path, browserExtensionPrefix):
		// The built-in browser: its own bearer token (browserExtensionAuth), not a session.
		return false
	case strings.HasPrefix(path, automationWebhookPrefix):
		// Inbound local/Tailscale automation webhooks authenticate via X-Vesper-Webhook-Secret.
		return false
	}
	return true
}

// localUser attaches the acting user to every API request. There is one
// person for now (docs/dev/plan.md §5.4): a signed-in browser acts as the
// workspace's first user.
func (s *Server) localUser(next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path == "/api/v1/health" || !strings.HasPrefix(r.URL.Path, "/api/") || strings.HasPrefix(r.URL.Path, "/api/v1/agent/") {
			next.ServeHTTP(w, r)
			return
		}
		u, err := s.Q.GetLocalUser(r.Context())
		if errors.Is(err, pgx.ErrNoRows) {
			writeError(w, http.StatusServiceUnavailable, api.NoUser, "no workspace user yet: restart the API to seed one", "")
			return
		}
		if err != nil {
			s.Log.Error("local user lookup", "err", err)
			writeError(w, http.StatusInternalServerError, api.Internal, "internal error", "")
			return
		}
		next.ServeHTTP(w, r.WithContext(auth.WithUser(r.Context(), u)))
	})
}

func (s *Server) responseError(w http.ResponseWriter, r *http.Request, err error) {
	var ve *apperr.ValidationError
	var ce *apperr.ConflictError
	switch {
	case errors.As(err, &ve):
		writeError(w, http.StatusUnprocessableEntity, api.Invalid, ve.Error(), ve.Field)
	case errors.As(err, &ce):
		writeError(w, http.StatusConflict, api.Conflict, err.Error(), ce.Field)
	case errors.Is(err, secrets.ErrNoKey):
		writeError(w, http.StatusConflict, api.Conflict, "Set SECRETS_KEY (openssl rand -base64 32) and restart the API to store secrets", "")
	case errors.Is(err, apperr.ErrNotFound):
		writeError(w, http.StatusNotFound, api.NotFound, "not found", "")
	default:
		s.Log.Error("handler", "method", r.Method, "path", r.URL.Path, "err", err)
		writeError(w, http.StatusInternalServerError, api.Internal, "internal error", "")
	}
}

// me returns the acting user; the localUser middleware guarantees one.
func me(ctx context.Context) (store.User, struct{}, uuid.UUID) {
	u, _ := auth.UserFrom(ctx)
	return u, struct{}{}, u.WorkspaceID
}

func deref[T any](p *T) T {
	var zero T
	if p == nil {
		return zero
	}
	return *p
}

func contains(xs []string, x string) bool {
	for _, v := range xs {
		if v == x {
			return true
		}
	}
	return false
}

func (s *Server) directory(ctx context.Context, ws uuid.UUID) (actorDirectory, error) {
	d := actorDirectory{users: map[[16]byte]store.User{}, agents: map[[16]byte]store.Agent{}}
	users, err := s.Q.ListUsers(ctx, ws)
	if err != nil {
		return d, err
	}
	for _, u := range users {
		d.users[u.ID] = u
	}
	agents, err := s.Q.ListAllAgents(ctx, ws)
	if err != nil {
		return d, err
	}
	for _, a := range agents {
		d.agents[a.ID] = a
	}
	return d, nil
}

func (s *Server) agentDeps() agentapi.Deps {
	return agentapi.Deps{
		Q:              s.Q,
		Runs:           s.Runs,
		Wiki:           s.Wiki,
		FolderSync:     s.folderSyncService(),
		Connectors:     s.connectors(),
		Secrets:        s.userSecrets(),
		Designs:        s.designs(),
		CustomApps:     s.customApps(),
		Home:           s.homeService(),
		Mail:           s.mailService(),
		Semantic:       s.Semantic,
		Retention:      s.retentionService(),
		Sheets:         s.sheetsService(),
		Calendar:       s.calendarService(),
		Recordings:     s.recordingsService(),
		LocalModels:    s.localModelsService(),
		Evals:          s.evalsService(),
		GitHubPR:       s.githubPRService(),
		GitHubToken:    s.revealGitHubToken,
		WarRoom:        s.warRoomService(),
		CodeGraph:      s.codeGraphExplorer(),
		DBStudio:       s.dbStudioService(),
		MsgBridge:      s.msgBridgeService(),
		Checkpoints:    s.checkpointsService(),
		SkillProposals: s.skillProposalsService(),
		Events:         s.Events,
		AppAPICall: func(ctx context.Context, user store.User, method, rawPath string, body any) (any, error) {
			cleaned, _, err := validateCustomAppAPIRequest(method, rawPath)
			if err != nil {
				return nil, err
			}
			return s.dispatchCustomAppAPI(ctx, user, method, cleaned, body)
		},
		Files:                 s,
		PDF:                   s.PDF,
		Music:                 s.musicRunner(),
		WebFetchTransport:     s.WebFetchTransport,
		WebFetchAllowInsecure: s.WebFetchAllowInsecure,
		DiscardPush: func(ctx context.Context, r store.PushRequest) {
			if s.Secrets == nil || r.StagingRef == nil || *r.StagingRef == "" {
				return
			}
			dctx, cancel := context.WithTimeout(context.WithoutCancel(ctx), 5*time.Second)
			defer cancel()
			token, err := s.Secrets.Reveal(dctx, r.WorkspaceID, "git:pat")
			if err != nil || token == "" {
				return
			}
			pushreq.Discard(dctx, &pushreq.GitHub{BaseURL: s.GitHubAPIURL, Token: token}, r)
		},
	}
}

func writeError(w http.ResponseWriter, status int, code api.ErrorCode, msg, field string) {
	e := api.Error{Code: code, Message: msg}
	if field != "" {
		e.Field = &field
	}
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	_ = json.NewEncoder(w).Encode(e)
}

func (s *Server) GetHealth(ctx context.Context, _ api.GetHealthRequestObject) (api.GetHealthResponseObject, error) {
	ctx, cancel := context.WithTimeout(ctx, 2*time.Second)
	defer cancel()

	var (
		mu     sync.Mutex
		wg     sync.WaitGroup
		checks = make(map[string]api.HealthCheck, len(s.Checks))
	)
	for name, p := range s.Checks {
		wg.Go(func() {
			start := time.Now()
			err := p.Ping(ctx)
			ms := int(time.Since(start).Milliseconds())
			c := api.HealthCheck{Ok: err == nil, LatencyMs: &ms}
			if err != nil {
				msg := err.Error()
				c.Error = &msg
			}
			mu.Lock()
			checks[name] = c
			mu.Unlock()
		})
	}
	wg.Wait()

	h := api.Health{Status: api.HealthStatusOk, Version: s.Version, Checks: checks}
	for _, c := range checks {
		if !c.Ok {
			h.Status = api.HealthStatusDegraded
			return api.GetHealth503JSONResponse(h), nil
		}
	}
	return api.GetHealth200JSONResponse(h), nil
}

type statusRecorder struct {
	http.ResponseWriter
	status int
}

func (r *statusRecorder) WriteHeader(code int) {
	r.status = code
	r.ResponseWriter.WriteHeader(code)
}

// Unwrap lets http.ResponseController reach the underlying writer
// (streaming MCP responses, deadlines).
func (r *statusRecorder) Unwrap() http.ResponseWriter { return r.ResponseWriter }

// Flush keeps SSE streaming working through the logging wrapper.
func (r *statusRecorder) Flush() {
	if f, ok := r.ResponseWriter.(http.Flusher); ok {
		f.Flush()
	}
}

// Hijack keeps WebSocket upgrades working through the logging wrapper.
func (r *statusRecorder) Hijack() (net.Conn, *bufio.ReadWriter, error) {
	if h, ok := r.ResponseWriter.(http.Hijacker); ok {
		return h.Hijack()
	}
	return nil, nil, errors.New("http.Hijacker not supported")
}

func requestLog(log *slog.Logger, next http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		start := time.Now()
		rec := &statusRecorder{ResponseWriter: w, status: http.StatusOK}
		next.ServeHTTP(rec, r)
		log.Info("http", "method", r.Method, "path", r.URL.Path, "status", rec.status, "ms", time.Since(start).Milliseconds())
	})
}
