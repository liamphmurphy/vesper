package doctor

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"os"
	"runtime"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5/pgxpool"

	"github.com/liamphmurphy/vesper/server/internal/companion"
	"github.com/liamphmurphy/vesper/server/internal/heartbeat"
	"github.com/liamphmurphy/vesper/server/internal/msgbridge"
)

const (
	StatusOK    = "ok"
	StatusWarn  = "warn"
	StatusError = "error"
)

// Check is a single diagnostic check returned by `vesper doctor` and the
// Runtime Health Popover.
type Check struct {
	ID           string `json:"id"`
	Name         string `json:"name"`
	Category     string `json:"category"` // "database" | "runtime" | "integrations" | "network"
	Status       string `json:"status"`   // "ok" | "warn" | "error"
	Summary      string `json:"summary"`
	Detail       string `json:"detail,omitempty"`
	RepairAction string `json:"repair_action,omitempty"`
	RepairLabel  string `json:"repair_label,omitempty"`
}

// Report aggregates all runtime health checks into a single snapshot.
type Report struct {
	Overall   string    `json:"overall"`
	CheckedAt time.Time `json:"checked_at"`
	HostOS    string    `json:"host_os"`
	GoVersion string    `json:"go_version"`
	Checks    []Check   `json:"checks"`
}

// ComputeOverall rolls up individual check statuses into the worst status.
func ComputeOverall(checks []Check) string {
	overall := StatusOK
	for _, c := range checks {
		switch c.Status {
		case StatusError:
			return StatusError
		case StatusWarn:
			overall = StatusWarn
		}
	}
	return overall
}

// Service runs live diagnostics and safe repair actions against Vesper's runtime.
type Service struct {
	pool      *pgxpool.Pool
	bridge    *msgbridge.Service
	heartbeat *heartbeat.Service
}

func NewService(pool *pgxpool.Pool, bridge *msgbridge.Service, hb *heartbeat.Service) *Service {
	return &Service{
		pool:      pool,
		bridge:    bridge,
		heartbeat: hb,
	}
}

// Run executes all runtime health checks for a workspace (wsID may be uuid.Nil
// when invoked from standalone CLI mode).
func (s *Service) Run(ctx context.Context, wsID uuid.UUID) Report {
	checks := []Check{
		s.checkPostgres(ctx),
		s.checkVMRuntime(),
		s.checkSafariExtension(ctx, wsID),
		s.checkLocalModels(ctx, wsID),
		s.checkTailscale(ctx),
		s.checkMessagingBridge(ctx, wsID),
		s.checkHeartbeat(ctx, wsID),
	}
	return Report{
		Overall:   ComputeOverall(checks),
		CheckedAt: time.Now().UTC(),
		HostOS:    runtime.GOOS + "/" + runtime.GOARCH,
		GoVersion: runtime.Version(),
		Checks:    checks,
	}
}

// Repair runs a safe, idempotent repair/re-seed action and returns a refreshed Report.
func (s *Service) Repair(ctx context.Context, wsID uuid.UUID, action string) (Report, string, error) {
	switch strings.TrimSpace(action) {
	case "reseed_defaults":
		if s.pool != nil && wsID != uuid.Nil {
			if _, err := s.pool.Exec(ctx, `
				INSERT INTO heartbeat_configs (workspace_id) VALUES ($1)
				ON CONFLICT (workspace_id) DO NOTHING
			`, wsID); err != nil {
				return s.Run(ctx, wsID), "", fmt.Errorf("reseed heartbeat_configs: %w", err)
			}
			if _, err := s.pool.Exec(ctx, `
				INSERT INTO messaging_bridge_configs (workspace_id) VALUES ($1)
				ON CONFLICT (workspace_id) DO NOTHING
			`, wsID); err != nil {
				return s.Run(ctx, wsID), "", fmt.Errorf("reseed messaging_bridge_configs: %w", err)
			}
		}
		return s.Run(ctx, wsID), "Re-seeded default workspace runtime configs.", nil
	case "sync_needs_you":
		if s.bridge != nil {
			if err := s.bridge.SyncNeedsYou(ctx); err != nil {
				return s.Run(ctx, wsID), "", fmt.Errorf("sync needs_you: %w", err)
			}
		}
		return s.Run(ctx, wsID), "Synchronized Needs You items with Messaging Bridge.", nil
	case "run_heartbeat":
		if s.heartbeat != nil && wsID != uuid.Nil {
			if _, err := s.heartbeat.RunCheck(ctx, wsID); err != nil {
				return s.Run(ctx, wsID), "", fmt.Errorf("run heartbeat: %w", err)
			}
		}
		return s.Run(ctx, wsID), "Evaluated Heartbeat Digest snapshot.", nil
	case "refresh_network":
		_ = companion.DiscoverNetwork(ctx)
		return s.Run(ctx, wsID), "Refreshed Tailscale and LAN network discovery.", nil
	default:
		return s.Run(ctx, wsID), "", fmt.Errorf("unknown repair action %q", action)
	}
}

func (s *Service) checkPostgres(ctx context.Context) Check {
	c := Check{
		ID:       "postgres",
		Name:     "Postgres & Schema",
		Category: "database",
	}
	if s.pool == nil {
		c.Status = StatusWarn
		c.Summary = "No database pool attached"
		c.Detail = "Set DATABASE_URL or start Vesper in app/serve mode to inspect embedded Postgres."
		return c
	}
	start := time.Now()
	pctx, cancel := context.WithTimeout(ctx, 2*time.Second)
	defer cancel()
	if err := s.pool.Ping(pctx); err != nil {
		c.Status = StatusError
		c.Summary = "Postgres unreachable"
		c.Detail = err.Error()
		return c
	}
	latency := time.Since(start).Round(time.Millisecond)
	var latestVersion int64
	if err := s.pool.QueryRow(pctx, `SELECT COALESCE(MAX(version_id), 0) FROM goose_db_version WHERE is_applied = TRUE`).Scan(&latestVersion); err != nil {
		c.Status = StatusError
		c.Summary = "Schema version query failed"
		c.Detail = err.Error()
		return c
	}
	c.Status = StatusOK
	c.Summary = fmt.Sprintf("Connected (%s) · migration v%d", latency, latestVersion)
	return c
}

func (s *Service) checkVMRuntime() Check {
	backend := strings.TrimSpace(os.Getenv("RUNNER_BACKEND"))
	if backend == "" {
		backend = "auto"
	}
	c := Check{
		ID:       "vm_runtime",
		Name:     "Runner & MicroVM Image",
		Category: "runtime",
		Status:   StatusOK,
		Summary:  fmt.Sprintf("Backend: %s", backend),
	}
	vmDir := strings.TrimSpace(os.Getenv("VESPER_VM_IMAGE_DIR"))
	if vmDir != "" {
		if _, err := os.Stat(vmDir); err != nil {
			c.Status = StatusWarn
			c.Summary = fmt.Sprintf("Backend: %s (VM image dir missing)", backend)
			c.Detail = fmt.Sprintf("Configured VESPER_VM_IMAGE_DIR %q not found: %v", vmDir, err)
		} else {
			c.Detail = fmt.Sprintf("MicroVM image directory present at %s", vmDir)
		}
	}
	return c
}

func (s *Service) checkSafariExtension(ctx context.Context, wsID uuid.UUID) Check {
	c := Check{
		ID:       "safari_extension",
		Name:     "Safari Extension Pairing",
		Category: "integrations",
	}
	if s.pool == nil || wsID == uuid.Nil {
		c.Status = StatusWarn
		c.Summary = "Not paired (offline check)"
		return c
	}
	var count int
	err := s.pool.QueryRow(ctx, `
		SELECT count(*)
		FROM browser_extension_tokens t
		JOIN users u ON u.id = t.user_id
		WHERE u.workspace_id = $1
	`, wsID).Scan(&count)
	if err != nil {
		c.Status = StatusError
		c.Summary = "Safari extension status query failed"
		c.Detail = err.Error()
		return c
	}
	if count == 0 {
		c.Status = StatusWarn
		c.Summary = "No active Safari extension paired"
		c.Detail = "Open Vesper Settings → Browser Extension to pair Safari for read-only snapshots."
		return c
	}
	c.Status = StatusOK
	c.Summary = fmt.Sprintf("%d paired Safari extension(s)", count)
	return c
}

func (s *Service) checkLocalModels(ctx context.Context, wsID uuid.UUID) Check {
	c := Check{
		ID:       "local_models",
		Name:     "Local Models (Ollama / MLX)",
		Category: "runtime",
	}
	if s.pool != nil && wsID != uuid.Nil {
		var count int
		err := s.pool.QueryRow(ctx, `
			SELECT count(*) FROM local_model_providers WHERE workspace_id = $1 AND enabled = TRUE
		`, wsID).Scan(&count)
		if err != nil {
			c.Status = StatusError
			c.Summary = "Local model provider query failed"
			c.Detail = err.Error()
			return c
		}
		if count > 0 {
			c.Status = StatusOK
			c.Summary = fmt.Sprintf("%d local provider(s) configured", count)
			return c
		}
	}
	// Quick non-blocking local Ollama probe (250ms timeout).
	client := &http.Client{Timeout: 250 * time.Millisecond}
	req, _ := http.NewRequestWithContext(ctx, http.MethodGet, "http://127.0.0.1:11434/api/tags", nil)
	resp, err := client.Do(req)
	if err == nil {
		_ = resp.Body.Close()
		if resp.StatusCode == http.StatusOK {
			c.Status = StatusOK
			c.Summary = "Local Ollama reachable on 127.0.0.1:11434"
			return c
		}
	}
	c.Status = StatusWarn
	c.Summary = "No local Ollama/MLX provider detected"
	c.Detail = "Optional: start Ollama or MLX and add it in Settings → Local Models."
	return c
}

func (s *Service) checkTailscale(ctx context.Context) Check {
	c := Check{
		ID:           "tailscale",
		Name:         "Tailscale & Companion Network",
		Category:     "network",
		RepairAction: "refresh_network",
		RepairLabel:  "Re-probe",
	}
	netInfo := companion.DiscoverNetwork(ctx)
	if strings.TrimSpace(netInfo.TailscaleDNS) != "" {
		c.Status = StatusOK
		c.Summary = "Tailscale MagicDNS: " + netInfo.TailscaleDNS
		return c
	}
	if len(netInfo.LANAddresses) > 0 {
		c.Status = StatusOK
		c.Summary = "LAN reachable (" + netInfo.LANAddresses[0] + ")"
		c.Detail = "Tailscale not active; iOS Companion can still connect over local Wi-Fi."
		return c
	}
	c.Status = StatusWarn
	c.Summary = "Loopback only (no Tailscale or LAN IP detected)"
	return c
}

func (s *Service) checkMessagingBridge(ctx context.Context, wsID uuid.UUID) Check {
	c := Check{
		ID:           "messaging_bridge",
		Name:         "Messaging Bridge",
		Category:     "integrations",
		RepairAction: "sync_needs_you",
		RepairLabel:  "Sync Now",
	}
	if s.bridge == nil || wsID == uuid.Nil {
		c.Status = StatusWarn
		c.Summary = "Messaging Bridge inactive"
		return c
	}
	cfg, err := s.bridge.GetConfig(ctx, wsID)
	if err != nil {
		c.Status = StatusWarn
		c.Summary = "Could not load Messaging Bridge config"
		c.Detail = err.Error()
		return c
	}
	if !cfg.Enabled {
		c.Status = StatusOK
		c.Summary = fmt.Sprintf("Disabled (%s)", cfg.Transport)
		c.Detail = "Enable in Settings → Messaging Bridge when you want iMessage or Signal triage."
		return c
	}
	healthList := s.bridge.Health(ctx)
	var match *msgbridge.TransportHealth
	for i := range healthList {
		if healthList[i].Name == cfg.Transport {
			match = &healthList[i]
			break
		}
	}
	if match != nil && !match.Available {
		c.Status = StatusWarn
		c.Summary = fmt.Sprintf("%s enabled, transport not ready", cfg.Transport)
		c.Detail = match.Detail
		return c
	}
	c.Status = StatusOK
	c.Summary = fmt.Sprintf("%s ready · %d allowlisted sender(s)", cfg.Transport, len(cfg.AllowlistedSender))
	return c
}

func (s *Service) checkHeartbeat(ctx context.Context, wsID uuid.UUID) Check {
	c := Check{
		ID:           "heartbeat",
		Name:         "Heartbeat Digest",
		Category:     "integrations",
		RepairAction: "run_heartbeat",
		RepairLabel:  "Run Check",
	}
	if s.heartbeat == nil || wsID == uuid.Nil {
		c.Status = StatusWarn
		c.Summary = "Heartbeat service inactive"
		return c
	}
	cfg, err := s.heartbeat.GetConfig(ctx, wsID)
	if err != nil {
		c.Status = StatusWarn
		c.Summary = "Could not load Heartbeat config"
		c.RepairAction = "reseed_defaults"
		c.RepairLabel = "Re-seed"
		return c
	}
	c.Status = StatusOK
	c.Summary = fmt.Sprintf("Threshold %d/100 · every %dm", cfg.UrgencyThreshold, cfg.IntervalMinutes)
	return c
}

// FormatText renders a compact CLI table for `vesper doctor`.
func FormatText(rep Report) string {
	var b strings.Builder
	fmt.Fprintf(&b, "vesper doctor — overall: %s (%s, %s)\n", strings.ToUpper(rep.Overall), rep.HostOS, rep.GoVersion)
	for _, c := range rep.Checks {
		icon := "OK  "
		switch c.Status {
		case StatusWarn:
			icon = "WARN"
		case StatusError:
			icon = "ERR "
		}
		fmt.Fprintf(&b, "  [%s] %-30s %s\n", icon, c.Name, c.Summary)
		if c.Detail != "" {
			fmt.Fprintf(&b, "         %s\n", c.Detail)
		}
	}
	return b.String()
}

// FormatJSON renders the report as indented JSON for `vesper doctor --json`.
func FormatJSON(rep Report) (string, error) {
	raw, err := json.MarshalIndent(rep, "", "  ")
	if err != nil {
		return "", err
	}
	return string(raw), nil
}
