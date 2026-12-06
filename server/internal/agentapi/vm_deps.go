package agentapi

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"log/slog"
	"slices"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testenv"
	"github.com/liamphmurphy/vesper/server/internal/vmdeps"
)

var (
	vmDepApprovalWait = 30 * time.Minute
	vmDepInstallWait  = 12 * time.Minute
	vmDepPollInterval = 250 * time.Millisecond
)

const maxPendingChatVMDepRequests = 3

type RequestPackagesIn struct {
	Packages   []string `json:"packages,omitempty" jsonschema:"Pinned nixpkgs attribute names to install into this microVM (e.g. [\"rustc\", \"cargo\", \"ffmpeg\"]). Omit when requesting a runtime capability."`
	Capability string   `json:"capability,omitempty" jsonschema:"Optional runtime capability to enable instead of Nix packages: vm:docker, vm:unfree, or vm:mac."`
	Reason     string   `json:"reason" jsonschema:"One short sentence explaining to the person why these packages or capability are needed (at most 500 characters)."`
	Scope      string   `json:"scope,omitempty" jsonschema:"Optional scope hint for the person: once (default), repo, always (for Nix packages), or chat, persona (for capabilities). The person always makes the final choice."`
}

type InstalledPackageEntry struct {
	Name      string    `json:"name"`
	Scope     string    `json:"scope"`
	GrantedAt time.Time `json:"granted_at"`
}

type ListInstalledPackagesOut struct {
	InstalledPackages  []InstalledPackageEntry `json:"installed_packages"`
	ActiveCapabilities []string                `json:"active_capabilities"`
	PersonaPolicy      vmdeps.PersonaConfig    `json:"persona_policy"`
	PinnedNixpkgs      map[string]string       `json:"pinned_nixpkgs"`
	ApprovedToolbox    []string                `json:"approved_toolbox"`
	RepoPackages       []string                `json:"repo_packages,omitempty"`
	RepoKey            string                  `json:"repo_key,omitempty"`
	PendingRequests    []map[string]any        `json:"pending_requests,omitempty"`
}

type chatVMDepsContext struct {
	scope      *chatScope
	chat       store.ChatSession
	ws         uuid.UUID
	wsCfg      vmdeps.WorkspaceConfig
	personaCfg vmdeps.PersonaConfig
	repoKey    string
	repoPkgs   []string
	grants     []store.ChatVmGrant
	grantedPkg map[string]bool
	grantedCap map[string]bool
}

func loadChatVMDepsContext(ctx context.Context, d Deps, c agents.Caller) (*chatVMDepsContext, error) {
	s, err := requireChat(ctx, d, c)
	if err != nil {
		return nil, err
	}
	ws := c.Agent.WorkspaceID
	chat, err := d.Q.GetChatSession(ctx, store.GetChatSessionParams{ID: s.ChatID, WorkspaceID: ws})
	if err != nil {
		return nil, err
	}

	rawWsCfg, err := d.Q.GetWorkspaceVMDepsConfig(ctx, ws)
	if err != nil {
		return nil, err
	}
	wsCfg := vmdeps.ParseWorkspaceConfig(rawWsCfg)

	personaCfg := vmdeps.DefaultPersonaConfig(true)
	if s.PersonaID != nil {
		p, perr := d.Q.GetPersona(ctx, store.GetPersonaParams{
			ID:          *s.PersonaID,
			WorkspaceID: ws,
			UserID:      s.UserID,
		})
		if perr == nil {
			personaCfg = vmdeps.ParsePersonaConfig(p.VmDeps, p.CanCode)
		} else if !errors.Is(perr, pgx.ErrNoRows) {
			return nil, perr
		}
	}

	var repoURL string
	repos, err := d.Q.ChatRepositories(ctx, s.ChatID)
	if err != nil {
		return nil, err
	}
	if chat.RepoUrl != nil && strings.TrimSpace(*chat.RepoUrl) != "" {
		repoURL = strings.TrimSpace(*chat.RepoUrl)
	} else if len(repos) > 0 {
		repoURL = strings.TrimSpace(repos[0].RepoUrl)
	}
	repoKey := ""
	if repoURL != "" {
		repoKey = testenv.RepoKey(repoURL)
	}

	var repoPkgs []string
	if repoKey != "" {
		te, terr := d.Q.GetTestEnvironment(ctx, store.GetTestEnvironmentParams{
			WorkspaceID: ws,
			Repo:        repoKey,
		})
		if terr == nil {
			var rec testenv.Recipe
			if uerr := json.Unmarshal(te.Recipe, &rec); uerr == nil {
				if clean, nerr := vmdeps.NormalizeNixPackageList(rec.NixPackages, vmdeps.MaxPreinstalledPackages); nerr == nil {
					repoPkgs = clean
				}
			}
		} else if !errors.Is(terr, pgx.ErrNoRows) {
			return nil, terr
		}
	}

	grants, err := d.Q.ListChatVMGrants(ctx, s.ChatID)
	if err != nil {
		return nil, err
	}
	grantedPkg := make(map[string]bool, len(grants))
	grantedCap := make(map[string]bool, len(grants))
	for _, g := range grants {
		switch g.Kind {
		case "nix_package":
			grantedPkg[g.Value] = true
		case "capability":
			grantedCap[g.Value] = true
		}
	}

	return &chatVMDepsContext{
		scope:      s,
		chat:       chat,
		ws:         ws,
		wsCfg:      wsCfg,
		personaCfg: personaCfg,
		repoKey:    repoKey,
		repoPkgs:   repoPkgs,
		grants:     grants,
		grantedPkg: grantedPkg,
		grantedCap: grantedCap,
	}, nil
}

func listInstalledPackagesTool(ctx context.Context, d Deps, c agents.Caller, _ Empty) (any, error) {
	info, err := loadChatVMDepsContext(ctx, d, c)
	if err != nil {
		return nil, err
	}

	installed := make([]InstalledPackageEntry, 0, len(info.grants))
	for _, g := range info.grants {
		if g.Kind == "nix_package" {
			installed = append(installed, InstalledPackageEntry{
				Name:      g.Value,
				Scope:     g.Scope,
				GrantedAt: g.GrantedAt,
			})
		}
	}

	activeCaps := make([]string, 0, 3)
	for _, capName := range []string{vmdeps.CapDocker, vmdeps.CapUnfree, vmdeps.CapMac} {
		if info.grantedCap[capName] || info.personaCfg.CapabilityModeFor(capName) == vmdeps.CapModeAllow {
			activeCaps = append(activeCaps, capName)
		}
	}

	reqs, err := d.Q.ListChatVMDependencyRequests(ctx, info.scope.ChatID)
	if err != nil {
		return nil, err
	}
	var pending []map[string]any
	for _, r := range reqs {
		if r.State == vmdeps.StatePending || r.State == vmdeps.StateApproved || r.State == vmdeps.StateInstalling {
			pending = append(pending, map[string]any{
				"id":         r.ID,
				"kind":       r.Kind,
				"packages":   r.Packages,
				"capability": r.Capability,
				"state":      r.State,
				"reason":     r.Reason,
			})
		}
	}

	pinned := map[string]string{
		"channel":               info.wsCfg.NixpkgsChannel,
		"rev":                   info.wsCfg.NixpkgsRev,
		"short_rev":             info.wsCfg.ShortRev(),
		"flake_ref":             info.wsCfg.FlakeRef(),
		"auto_update":           fmt.Sprintf("%t", info.wsCfg.AutoUpdate),
		"refresh_interval_days": fmt.Sprintf("%d", info.wsCfg.RefreshIntervalDays),
	}
	if info.wsCfg.PinnedAt != nil {
		pinned["pinned_at"] = info.wsCfg.PinnedAt.UTC().Format(time.RFC3339)
	}
	if prevShort := info.wsCfg.PreviousShortRev(); prevShort != "" {
		pinned["previous_short_rev"] = prevShort
	}

	return ListInstalledPackagesOut{
		InstalledPackages:  installed,
		ActiveCapabilities: activeCaps,
		PersonaPolicy:      info.personaCfg,
		PinnedNixpkgs:      pinned,
		ApprovedToolbox:    info.wsCfg.ApprovedToolbox,
		RepoPackages:       info.repoPkgs,
		RepoKey:            info.repoKey,
		PendingRequests:    pending,
	}, nil
}

func requestPackagesTool(ctx context.Context, d Deps, c agents.Caller, in RequestPackagesIn) (any, error) {
	info, err := loadChatVMDepsContext(ctx, d, c)
	if err != nil {
		return nil, err
	}

	reason := strings.TrimSpace(in.Reason)
	if reason == "" {
		return nil, apperr.Invalid("reason", "explain briefly why the packages or capability are needed")
	}
	if len(reason) > 500 {
		reason = reason[:500]
	}

	capName := strings.TrimSpace(in.Capability)
	pkgs, err := vmdeps.NormalizeNixPackageList(in.Packages, vmdeps.MaxRequestPackages)
	if err != nil {
		return nil, err
	}
	if len(pkgs) == 0 && capName == "" {
		return nil, apperr.Invalid("packages", "provide at least one nixpkgs attribute in packages, or specify capability (vm:docker, vm:unfree, vm:mac)")
	}
	if len(pkgs) > 0 && capName != "" {
		return nil, apperr.Invalid("capability", "request either Nix packages or a runtime capability per call, not both")
	}

	if capName != "" {
		return requestCapability(ctx, d, c, info, capName, reason)
	}
	return requestNixPackages(ctx, d, c, info, pkgs, reason)
}

func requestCapability(ctx context.Context, d Deps, c agents.Caller, info *chatVMDepsContext, capName, reason string) (any, error) {
	if !vmdeps.ValidCapability(capName) {
		return nil, apperr.Invalid("capability", "must be one of vm:docker, vm:unfree, vm:mac")
	}
	if info.grantedCap[capName] || info.personaCfg.CapabilityModeFor(capName) == vmdeps.CapModeAllow {
		return map[string]any{
			"status":     "already_active",
			"capability": capName,
			"message":    fmt.Sprintf("%s is already enabled for this chat.", capName),
		}, nil
	}
	if info.personaCfg.CapabilityModeFor(capName) == vmdeps.CapModeOff {
		return nil, apperr.Conflict("capability %s is disabled for this persona; the person can enable it in Settings -> Personas -> Work", capName)
	}

	pendingCount, err := d.Q.CountPendingChatVMDependencyRequests(ctx, info.scope.ChatID)
	if err != nil {
		return nil, err
	}
	if pendingCount >= maxPendingChatVMDepRequests {
		return nil, apperr.Conflict("too many pending dependency approvals in this chat; wait for the person to decide")
	}

	store0 := context.WithoutCancel(ctx)
	req, err := d.Q.CreateVMDependencyRequest(store0, store.CreateVMDependencyRequestParams{
		WorkspaceID:   info.ws,
		UserID:        info.scope.UserID,
		ChatID:        info.scope.ChatID,
		RunID:         c.RunID,
		PersonaID:     info.scope.PersonaID,
		Kind:          vmdeps.KindCapability,
		Packages:      []string{},
		Capability:    capName,
		FlakeRef:      "",
		RepoKey:       info.repoKey,
		Reason:        reason,
		State:         vmdeps.StatePending,
		DecisionScope: "",
		Progress:      []byte(`{}`),
	})
	if err != nil {
		return nil, err
	}
	if err := runs.SyncCoordinatorChildState(store0, d.Q, info.scope.ChatID); err != nil {
		slog.Warn("sync coordinator child state on vm capability request", "chat_id", info.scope.ChatID, "err", err)
	}

	return awaitVMDependencyOutcome(ctx, d, req.ID, info.scope.ChatID, true)
}

func requestNixPackages(ctx context.Context, d Deps, c agents.Caller, info *chatVMDepsContext, pkgs []string, reason string) (any, error) {
	if info.personaCfg.NixPolicy == vmdeps.NixPolicyDisabled {
		return nil, apperr.Conflict("Nix package installation is disabled for this persona; the person can enable it in Settings -> Personas -> Work")
	}

	var missing []string
	var already []string
	for _, p := range pkgs {
		if info.grantedPkg[p] {
			already = append(already, p)
		} else {
			missing = append(missing, p)
		}
	}
	if len(missing) == 0 {
		return map[string]any{
			"status":    "already_installed",
			"packages":  already,
			"flake_ref": info.wsCfg.FlakeRef(),
			"message":   "All requested packages are already installed in this chat's microVM profile.",
		}, nil
	}

	autoScope := ""
	switch {
	case info.personaCfg.NixPolicy == vmdeps.NixPolicyAuto:
		autoScope = vmdeps.ScopeAuto
	case allInAllowedSets(missing, info.wsCfg.ApprovedToolbox, info.personaCfg.PreinstalledPackages):
		autoScope = vmdeps.ScopeToolbox
	case allInAllowedSets(missing, info.wsCfg.ApprovedToolbox, info.personaCfg.PreinstalledPackages, info.repoPkgs):
		autoScope = vmdeps.ScopeRepo
	}

	store0 := context.WithoutCancel(ctx)
	if autoScope != "" {
		req, err := d.Q.CreateVMDependencyRequest(store0, store.CreateVMDependencyRequestParams{
			WorkspaceID:   info.ws,
			UserID:        info.scope.UserID,
			ChatID:        info.scope.ChatID,
			RunID:         c.RunID,
			PersonaID:     info.scope.PersonaID,
			Kind:          vmdeps.KindNixPackages,
			Packages:      missing,
			Capability:    "",
			FlakeRef:      info.wsCfg.FlakeRef(),
			RepoKey:       info.repoKey,
			Reason:        reason,
			State:         vmdeps.StateApproved,
			DecisionScope: autoScope,
			Progress:      []byte(`{}`),
		})
		if err != nil {
			return nil, err
		}
		return awaitVMDependencyOutcome(ctx, d, req.ID, info.scope.ChatID, false)
	}

	pendingCount, err := d.Q.CountPendingChatVMDependencyRequests(ctx, info.scope.ChatID)
	if err != nil {
		return nil, err
	}
	if pendingCount >= maxPendingChatVMDepRequests {
		return nil, apperr.Conflict("too many pending dependency approvals in this chat; wait for the person to decide")
	}

	req, err := d.Q.CreateVMDependencyRequest(store0, store.CreateVMDependencyRequestParams{
		WorkspaceID:   info.ws,
		UserID:        info.scope.UserID,
		ChatID:        info.scope.ChatID,
		RunID:         c.RunID,
		PersonaID:     info.scope.PersonaID,
		Kind:          vmdeps.KindNixPackages,
		Packages:      missing,
		Capability:    "",
		FlakeRef:      info.wsCfg.FlakeRef(),
		RepoKey:       info.repoKey,
		Reason:        reason,
		State:         vmdeps.StatePending,
		DecisionScope: "",
		Progress:      []byte(`{}`),
	})
	if err != nil {
		return nil, err
	}
	if err := runs.SyncCoordinatorChildState(store0, d.Q, info.scope.ChatID); err != nil {
		slog.Warn("sync coordinator child state on vm package request", "chat_id", info.scope.ChatID, "err", err)
	}

	return awaitVMDependencyOutcome(ctx, d, req.ID, info.scope.ChatID, true)
}

func allInAllowedSets(pkgs []string, sets ...[]string) bool {
	for _, p := range pkgs {
		found := false
		for _, s := range sets {
			if slices.Contains(s, p) {
				found = true
				break
			}
		}
		if !found {
			return false
		}
	}
	return true
}

func awaitVMDependencyOutcome(ctx context.Context, d Deps, reqID, chatID uuid.UUID, needsApproval bool) (any, error) {
	store0 := context.WithoutCancel(ctx)
	approvalDeadline := time.Now().Add(vmDepApprovalWait)
	var installDeadline time.Time
	approvedSeen := !needsApproval
	if approvedSeen {
		installDeadline = time.Now().Add(vmDepInstallWait)
	}

	tick := time.NewTicker(vmDepPollInterval)
	defer tick.Stop()

	for {
		cur, err := d.Q.GetVMDependencyRequest(ctx, reqID)
		if err == nil {
			switch cur.State {
			case vmdeps.StateInstalled:
				var prog vmdeps.RequestProgress
				_ = json.Unmarshal(cur.Progress, &prog)
				out := map[string]any{
					"status":         "installed",
					"request_id":     cur.ID,
					"kind":           cur.Kind,
					"decision_scope": cur.DecisionScope,
					"duration_ms":    prog.DurationMs,
					"message":        prog.Message,
				}
				if cur.Kind == vmdeps.KindNixPackages {
					out["packages"] = cur.Packages
					out["flake_ref"] = cur.FlakeRef
					out["package_results"] = prog.Packages
				} else {
					out["capability"] = cur.Capability
				}
				return out, nil
			case vmdeps.StateDenied:
				return map[string]any{
					"status":     "denied",
					"request_id": cur.ID,
					"kind":       cur.Kind,
					"packages":   cur.Packages,
					"capability": cur.Capability,
					"message":    "The person denied this request. Do not retry it.",
				}, nil
			case vmdeps.StateExpired:
				return map[string]any{
					"status":     "expired",
					"request_id": cur.ID,
					"message":    "This approval timed out before the person responded.",
				}, nil
			case vmdeps.StateFailed:
				var prog vmdeps.RequestProgress
				_ = json.Unmarshal(cur.Progress, &prog)
				msg := prog.Error
				if msg == "" {
					msg = "installation failed in microVM"
				}
				return nil, apperr.Conflict("dependency request failed: %s", msg)
			case vmdeps.StateApproved, vmdeps.StateInstalling:
				if !approvedSeen {
					approvedSeen = true
					installDeadline = time.Now().Add(vmDepInstallWait)
				}
			}
		}

		now := time.Now()
		if !approvedSeen && now.After(approvalDeadline) {
			if err := d.Q.ExpireVMDependencyRequest(store0, reqID); err != nil {
				slog.Warn("expire vm dependency request", "id", reqID, "err", err)
			}
			if err := runs.SyncCoordinatorChildState(store0, d.Q, chatID); err != nil {
				slog.Warn("sync coordinator child state on vm dep expire", "chat_id", chatID, "err", err)
			}
			return map[string]any{
				"status":     "expired",
				"request_id": reqID,
				"message":    "The person didn't approve this in time. Tell them it's still needed.",
			}, nil
		}
		if approvedSeen && now.After(installDeadline) {
			return nil, apperr.Conflict("timed out waiting for the runner to finish installing the approved dependency")
		}

		select {
		case <-ctx.Done():
			if !approvedSeen {
				if err := d.Q.ExpireVMDependencyRequest(store0, reqID); err != nil {
					slog.Warn("expire vm dependency request on cancel", "id", reqID, "err", err)
				}
				if err := runs.SyncCoordinatorChildState(store0, d.Q, chatID); err != nil {
					slog.Warn("sync coordinator child state on vm dep cancel", "chat_id", chatID, "err", err)
				}
			}
			return nil, ctx.Err()
		case <-tick.C:
		}
	}
}
