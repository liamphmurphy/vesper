// Package vmdeps defines the domain model, validation, and policy rules for
// dynamic microVM Nix packages, runtime capabilities, pinned nixpkgs revisions,
// and the workspace approved toolbox.
package vmdeps

import (
	"encoding/json"
	"fmt"
	"regexp"
	"slices"
	"sort"
	"strings"
	"time"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
)

// NixPolicy controls whether a persona may install pinned Nix packages inside
// its isolated microVM.
const (
	NixPolicyAsk      = "ask"
	NixPolicyAuto     = "auto"
	NixPolicyDisabled = "disabled"
)

// CapabilityMode controls whether a persona may use a runtime VM capability.
const (
	CapModeOff   = "off"
	CapModeAsk   = "ask"
	CapModeAllow = "allow"
)

// Runtime capabilities that can be gated per persona and granted per chat or
// persona via an approval card.
const (
	CapDocker = "vm:docker"
	CapUnfree = "vm:unfree"
	CapMac    = "vm:mac"
)

// Request kinds for vm_dependency_requests.
const (
	KindNixPackages   = "nix_packages"
	KindCapability    = "capability"
	KindSpacePackages = "space_packages"
)

// Request lifecycle states for vm_dependency_requests.
const (
	StatePending    = "pending"
	StateApproved   = "approved"
	StateInstalling = "installing"
	StateInstalled  = "installed"
	StateDenied     = "denied"
	StateFailed     = "failed"
	StateExpired    = "expired"
)

// Decision scopes returned by user approval or automatic resolution.
const (
	ScopeOnce    = "once"
	ScopeRepo    = "repo"
	ScopeSpace   = "space"
	ScopeAlways  = "always"
	ScopeChat    = "chat"
	ScopePersona = "persona"
	ScopeAuto    = "auto"
	ScopeToolbox = "toolbox"
	ScopeDeny    = "deny"
)

// Default pinned nixpkgs channel, verified fallback commit revision, and
// auto-refresh policy shipped with Vesper so all microVMs resolve identical
// store hashes and hit the host pull-through Nix cache
// (http://cache.vesper.internal/nix) even offline.
const (
	DefaultNixpkgsChannel      = "nixos-unstable"
	DefaultNixpkgsRev          = "c555305170f8bdcc9d420912c04cdf3d6d61d08c"
	LegacyInvalidNixpkgsRev    = "8f3e2c1a9b4402e79c5a2c7c8d64024f50e1c9a2"
	DefaultAutoUpdate          = true
	DefaultRefreshIntervalDays = 14
	MinRefreshIntervalDays     = 1
	MaxRefreshIntervalDays     = 90

	MaxPreinstalledPackages = 32
	MaxSpacePackages        = 64
	MaxToolboxPackages      = 100
	MaxRequestPackages      = 16
	MaxReasonRunes          = 500
)

var (
	// nixAttrRE allows nixpkgs attribute paths like "rustc", "pkg-config",
	// "python3Packages.numpy", "nodePackages.typescript", "llvmPackages_19.clang".
	nixAttrRE        = regexp.MustCompile(`^[A-Za-z0-9][A-Za-z0-9._+-]{0,95}$`)
	nixpkgsRevRE     = regexp.MustCompile(`^[0-9a-f]{7,40}$`)
	nixpkgsFullRevRE = regexp.MustCompile(`^[0-9a-f]{40}$`)
	channelRE        = regexp.MustCompile(`^[A-Za-z0-9][A-Za-z0-9._-]{0,47}$`)
)

// PersonaConfig stores per-persona microVM dependency and runtime capability
// policies in personas.vm_deps (JSONB).
type PersonaConfig struct {
	NixPolicy            string   `json:"nix_policy"`
	Docker               string   `json:"docker"`
	Unfree               string   `json:"unfree"`
	Mac                  string   `json:"mac"`
	PreinstalledPackages []string `json:"preinstalled_packages"`
}

// DefaultPersonaConfig returns the default microVM dependency policy for a
// persona based on whether it has coding enabled (can_code).
func DefaultPersonaConfig(canCode bool) PersonaConfig {
	if canCode {
		return PersonaConfig{
			NixPolicy:            NixPolicyAsk,
			Docker:               CapModeAllow,
			Unfree:               CapModeAsk,
			Mac:                  CapModeAllow,
			PreinstalledPackages: []string{},
		}
	}
	return PersonaConfig{
		NixPolicy:            NixPolicyDisabled,
		Docker:               CapModeAsk,
		Unfree:               CapModeOff,
		Mac:                  CapModeOff,
		PreinstalledPackages: []string{},
	}
}

// ParsePersonaConfig decodes personas.vm_deps JSONB with sensible defaults for
// any omitted field so existing personas behave cleanly without backfill churn.
func ParsePersonaConfig(raw []byte, canCode bool) PersonaConfig {
	def := DefaultPersonaConfig(canCode)
	if len(raw) == 0 || string(raw) == "{}" || string(raw) == "null" {
		return def
	}
	var wire struct {
		NixPolicy            *string  `json:"nix_policy"`
		Docker               *string  `json:"docker"`
		Unfree               *string  `json:"unfree"`
		Mac                  *string  `json:"mac"`
		PreinstalledPackages []string `json:"preinstalled_packages"`
	}
	if err := json.Unmarshal(raw, &wire); err != nil {
		return def
	}
	out := def
	if wire.NixPolicy != nil && ValidNixPolicy(*wire.NixPolicy) {
		out.NixPolicy = *wire.NixPolicy
	}
	if wire.Docker != nil && ValidCapMode(*wire.Docker) {
		out.Docker = *wire.Docker
	}
	if wire.Unfree != nil && ValidCapMode(*wire.Unfree) {
		out.Unfree = *wire.Unfree
	}
	if wire.Mac != nil && ValidCapMode(*wire.Mac) {
		out.Mac = *wire.Mac
	}
	if wire.PreinstalledPackages != nil {
		clean, err := NormalizeNixPackageList(wire.PreinstalledPackages, MaxPreinstalledPackages)
		if err == nil {
			out.PreinstalledPackages = clean
		}
	}
	return out
}

// ValidatePersonaConfig validates and normalizes a persona's vm_deps config.
func ValidatePersonaConfig(cfg PersonaConfig, canCode bool) (PersonaConfig, error) {
	def := DefaultPersonaConfig(canCode)
	out := cfg
	if strings.TrimSpace(out.NixPolicy) == "" {
		out.NixPolicy = def.NixPolicy
	}
	if !ValidNixPolicy(out.NixPolicy) {
		return PersonaConfig{}, apperr.Invalid("vm_deps.nix_policy", "must be ask, auto, or disabled")
	}
	if strings.TrimSpace(out.Docker) == "" {
		out.Docker = def.Docker
	}
	if !ValidCapMode(out.Docker) {
		return PersonaConfig{}, apperr.Invalid("vm_deps.docker", "must be off, ask, or allow")
	}
	if strings.TrimSpace(out.Unfree) == "" {
		out.Unfree = def.Unfree
	}
	if !ValidCapMode(out.Unfree) {
		return PersonaConfig{}, apperr.Invalid("vm_deps.unfree", "must be off, ask, or allow")
	}
	if strings.TrimSpace(out.Mac) == "" {
		out.Mac = def.Mac
	}
	if !ValidCapMode(out.Mac) {
		return PersonaConfig{}, apperr.Invalid("vm_deps.mac", "must be off, ask, or allow")
	}
	pkgs, err := NormalizeNixPackageList(out.PreinstalledPackages, MaxPreinstalledPackages)
	if err != nil {
		return PersonaConfig{}, err
	}
	out.PreinstalledPackages = pkgs
	return out, nil
}

// CapabilityModeFor returns the configured mode (off/ask/allow) for capability.
func (c PersonaConfig) CapabilityModeFor(capability string) string {
	switch capability {
	case CapDocker:
		return c.Docker
	case CapUnfree:
		return c.Unfree
	case CapMac:
		return c.Mac
	default:
		return CapModeOff
	}
}

// WithCapabilityAllowed returns a copy of c with capability set to allow.
func (c PersonaConfig) WithCapabilityAllowed(capability string) PersonaConfig {
	out := c
	switch capability {
	case CapDocker:
		out.Docker = CapModeAllow
	case CapUnfree:
		out.Unfree = CapModeAllow
	case CapMac:
		out.Mac = CapModeAllow
	}
	return out
}

// SpaceConfig stores Space-wide microVM Nix package dependencies in
// chat_spaces.vm_deps (JSONB) so every VM started in a Space shares the same
// pinned toolchain.
type SpaceConfig struct {
	NixPackages []string `json:"nix_packages"`
}

// DefaultSpaceConfig returns an empty SpaceConfig with a non-nil slice.
func DefaultSpaceConfig() SpaceConfig {
	return SpaceConfig{NixPackages: []string{}}
}

// ParseSpaceConfig decodes chat_spaces.vm_deps JSONB with safe defaults.
func ParseSpaceConfig(raw []byte) SpaceConfig {
	out := DefaultSpaceConfig()
	if len(raw) == 0 {
		return out
	}
	var wire struct {
		NixPackages []string `json:"nix_packages"`
	}
	if err := json.Unmarshal(raw, &wire); err != nil {
		return out
	}
	if clean, err := NormalizeNixPackageList(wire.NixPackages, MaxSpacePackages); err == nil {
		out.NixPackages = clean
	}
	return out
}

// NormalizeSpaceConfig validates and normalizes user-submitted Space VM
// dependency configuration.
func NormalizeSpaceConfig(in SpaceConfig) (SpaceConfig, error) {
	pkgs, err := NormalizeNixPackageList(in.NixPackages, MaxSpacePackages)
	if err != nil {
		return SpaceConfig{}, err
	}
	return SpaceConfig{NixPackages: pkgs}, nil
}

// AddPackages merges pkgs into c.NixPackages without duplicates, returning the
// updated config and the slice of newly added package names.
func (c SpaceConfig) AddPackages(pkgs []string) (SpaceConfig, []string, error) {
	clean, err := NormalizeNixPackageList(pkgs, MaxSpacePackages)
	if err != nil {
		return c, nil, err
	}
	existing := make([]string, len(c.NixPackages))
	copy(existing, c.NixPackages)
	var added []string
	for _, p := range clean {
		if slices.Contains(existing, p) {
			continue
		}
		if len(existing) >= MaxSpacePackages {
			return c, nil, apperr.Invalid("packages", "space toolchain is full (max %d packages)", MaxSpacePackages)
		}
		existing = append(existing, p)
		added = append(added, p)
	}
	sort.Strings(existing)
	return SpaceConfig{NixPackages: existing}, added, nil
}

// ApplyPatch applies an add/remove or replace update to c.NixPackages and
// reports whether the resulting package list changed and which packages were
// newly added.
func (c SpaceConfig) ApplyPatch(add, remove []string, replace bool) (SpaceConfig, []string, bool, error) {
	cleanAdd, err := NormalizeNixPackageList(add, MaxSpacePackages)
	if err != nil {
		return c, nil, false, err
	}
	cleanRemove, err := NormalizeNixPackageList(remove, MaxSpacePackages)
	if err != nil {
		return c, nil, false, err
	}
	removeSet := make(map[string]bool, len(cleanRemove))
	for _, r := range cleanRemove {
		removeSet[r] = true
	}

	var next []string
	if replace {
		next = make([]string, 0, len(cleanAdd))
		for _, p := range cleanAdd {
			if !removeSet[p] {
				next = append(next, p)
			}
		}
	} else {
		next = make([]string, 0, len(c.NixPackages)+len(cleanAdd))
		for _, p := range c.NixPackages {
			if !removeSet[p] {
				next = append(next, p)
			}
		}
		for _, p := range cleanAdd {
			if removeSet[p] || slices.Contains(next, p) {
				continue
			}
			if len(next) >= MaxSpacePackages {
				return c, nil, false, apperr.Invalid("packages", "space toolchain is full (max %d packages)", MaxSpacePackages)
			}
			next = append(next, p)
		}
	}

	if next == nil {
		next = []string{}
	}
	sort.Strings(next)
	var added []string
	for _, p := range next {
		if !slices.Contains(c.NixPackages, p) {
			added = append(added, p)
		}
	}
	changed := !slices.Equal(c.NixPackages, next)
	return SpaceConfig{NixPackages: next}, added, changed, nil
}

// WorkspaceConfig stores workspace-wide nixpkgs pinning, auto-refresh policy,
// rollback state, and the globally approved Nix toolbox in
// workspaces.vm_deps_config (JSONB).
type WorkspaceConfig struct {
	NixpkgsChannel      string     `json:"nixpkgs_channel"`
	NixpkgsRev          string     `json:"nixpkgs_rev"`
	PinnedAt            *time.Time `json:"pinned_at,omitempty"`
	AutoUpdate          bool       `json:"auto_update"`
	RefreshIntervalDays int        `json:"refresh_interval_days"`
	PreviousNixpkgsRev  string     `json:"previous_nixpkgs_rev,omitempty"`
	ApprovedToolbox     []string   `json:"approved_toolbox"`
}

// DefaultWorkspaceConfig returns the default pinned nixpkgs revision, bi-weekly
// Hydra auto-update policy, and an empty workspace toolbox.
func DefaultWorkspaceConfig() WorkspaceConfig {
	return WorkspaceConfig{
		NixpkgsChannel:      DefaultNixpkgsChannel,
		NixpkgsRev:          DefaultNixpkgsRev,
		AutoUpdate:          DefaultAutoUpdate,
		RefreshIntervalDays: DefaultRefreshIntervalDays,
		ApprovedToolbox:     []string{},
	}
}

// ParseWorkspaceConfig decodes workspaces.vm_deps_config JSONB with defaults
// and self-heals the legacy placeholder nixpkgs revision.
func ParseWorkspaceConfig(raw []byte) WorkspaceConfig {
	def := DefaultWorkspaceConfig()
	if len(raw) == 0 || string(raw) == "{}" || string(raw) == "null" {
		return def
	}
	var wire struct {
		NixpkgsChannel      string     `json:"nixpkgs_channel"`
		NixpkgsRev          string     `json:"nixpkgs_rev"`
		PinnedAt            *time.Time `json:"pinned_at,omitempty"`
		AutoUpdate          *bool      `json:"auto_update"`
		RefreshIntervalDays *int       `json:"refresh_interval_days"`
		PreviousNixpkgsRev  string     `json:"previous_nixpkgs_rev,omitempty"`
		ApprovedToolbox     []string   `json:"approved_toolbox"`
	}
	if err := json.Unmarshal(raw, &wire); err != nil {
		return def
	}
	cfg := def
	if ch := strings.TrimSpace(wire.NixpkgsChannel); ch != "" && channelRE.MatchString(ch) {
		cfg.NixpkgsChannel = ch
	}
	rev := strings.ToLower(strings.TrimSpace(wire.NixpkgsRev))
	healedLegacyRev := rev == LegacyInvalidNixpkgsRev
	if rev == "" || healedLegacyRev || !nixpkgsRevRE.MatchString(rev) {
		cfg.NixpkgsRev = def.NixpkgsRev
		if healedLegacyRev {
			// Clear PinnedAt so the runner bootstraps a fresh Hydra pin immediately,
			// and upgrade the old default channel paired with the broken placeholder.
			cfg.PinnedAt = nil
			if cfg.NixpkgsChannel == "nixos-25.05" {
				cfg.NixpkgsChannel = def.NixpkgsChannel
			}
		} else {
			cfg.PinnedAt = wire.PinnedAt
		}
	} else {
		cfg.NixpkgsRev = rev
		cfg.PinnedAt = wire.PinnedAt
	}
	if wire.AutoUpdate != nil {
		cfg.AutoUpdate = *wire.AutoUpdate
	}
	if wire.RefreshIntervalDays != nil && *wire.RefreshIntervalDays >= MinRefreshIntervalDays && *wire.RefreshIntervalDays <= MaxRefreshIntervalDays {
		cfg.RefreshIntervalDays = *wire.RefreshIntervalDays
	}
	prev := strings.ToLower(strings.TrimSpace(wire.PreviousNixpkgsRev))
	if prev != "" && prev != LegacyInvalidNixpkgsRev && prev != cfg.NixpkgsRev && nixpkgsRevRE.MatchString(prev) {
		cfg.PreviousNixpkgsRev = prev
	}
	clean, err := NormalizeNixPackageList(wire.ApprovedToolbox, MaxToolboxPackages)
	if err != nil {
		cfg.ApprovedToolbox = []string{}
	} else {
		cfg.ApprovedToolbox = clean
	}
	return cfg
}

// RefreshInterval returns the configured Hydra auto-refresh cadence.
func (c WorkspaceConfig) RefreshInterval() time.Duration {
	days := c.RefreshIntervalDays
	if days < MinRefreshIntervalDays || days > MaxRefreshIntervalDays {
		days = DefaultRefreshIntervalDays
	}
	return time.Duration(days) * 24 * time.Hour
}

// NeedsRefresh reports whether c is due for an automatic Hydra channel lookup
// at now. Workspaces with auto_update disabled return false.
func (c WorkspaceConfig) NeedsRefresh(now time.Time) bool {
	if !c.AutoUpdate {
		return false
	}
	if c.PinnedAt == nil || c.NixpkgsRev == "" || c.NixpkgsRev == LegacyInvalidNixpkgsRev {
		return true
	}
	return now.Sub(*c.PinnedAt) >= c.RefreshInterval()
}

// ApplyResolvedRev applies a 40-character Hydra-resolved revision at now.
// It always stamps PinnedAt so unchanged channels aren't re-polled immediately,
// and records the previous valid revision for 1-click rollback when rev advances.
func (c WorkspaceConfig) ApplyResolvedRev(rawRev string, now time.Time) (WorkspaceConfig, bool, error) {
	rev, err := ValidateFullNixpkgsRev(rawRev)
	if err != nil {
		return c, false, err
	}
	ts := now.UTC()
	out := c
	out.PinnedAt = &ts
	if rev == strings.ToLower(strings.TrimSpace(c.NixpkgsRev)) {
		return out, false, nil
	}
	oldRev := strings.ToLower(strings.TrimSpace(c.NixpkgsRev))
	if oldRev != "" && oldRev != LegacyInvalidNixpkgsRev && nixpkgsRevRE.MatchString(oldRev) {
		out.PreviousNixpkgsRev = oldRev
	}
	out.NixpkgsRev = rev
	return out, true, nil
}

// Rollback reverts NixpkgsRev to PreviousNixpkgsRev and pauses AutoUpdate so
// the next background tick does not immediately advance back to the broken rev.
func (c WorkspaceConfig) Rollback(now time.Time) (WorkspaceConfig, error) {
	prev := strings.ToLower(strings.TrimSpace(c.PreviousNixpkgsRev))
	if prev == "" || prev == LegacyInvalidNixpkgsRev || !nixpkgsRevRE.MatchString(prev) {
		return c, apperr.Conflict("no previous nixpkgs revision is available to roll back to")
	}
	cur := strings.ToLower(strings.TrimSpace(c.NixpkgsRev))
	ts := now.UTC()
	out := c
	out.NixpkgsRev = prev
	if cur != "" && cur != prev && cur != LegacyInvalidNixpkgsRev && nixpkgsRevRE.MatchString(cur) {
		out.PreviousNixpkgsRev = cur
	} else {
		out.PreviousNixpkgsRev = ""
	}
	out.AutoUpdate = false
	out.PinnedAt = &ts
	return out, nil
}

// PreviousShortRev returns the first 7 characters of PreviousNixpkgsRev, or "".
func (c WorkspaceConfig) PreviousShortRev() string {
	prev := strings.TrimSpace(c.PreviousNixpkgsRev)
	if len(prev) > 7 {
		return prev[:7]
	}
	return prev
}

// FlakeRef returns the canonical pinned GitHub flake reference for nixpkgs.
func (c WorkspaceConfig) FlakeRef() string {
	rev := strings.TrimSpace(c.NixpkgsRev)
	if rev == "" {
		rev = DefaultNixpkgsRev
	}
	return "github:NixOS/nixpkgs/" + rev
}

// ShortRev returns the first 7 characters of the pinned revision for display.
func (c WorkspaceConfig) ShortRev() string {
	rev := strings.TrimSpace(c.NixpkgsRev)
	if len(rev) > 7 {
		return rev[:7]
	}
	if rev == "" {
		return DefaultNixpkgsRev[:7]
	}
	return rev
}

// ValidateNixpkgsRev checks a hex git commit SHA for manual nixpkgs pinning.
func ValidateNixpkgsRev(raw string) (string, error) {
	rev := strings.ToLower(strings.TrimSpace(raw))
	if !nixpkgsRevRE.MatchString(rev) {
		return "", apperr.Invalid("nixpkgs_rev", "must be a 7–40 character lowercase hex commit hash")
	}
	return rev, nil
}

// ValidateFullNixpkgsRev checks a full 40-character lowercase hex git commit
// SHA returned by channels.nixos.org.
func ValidateFullNixpkgsRev(raw string) (string, error) {
	rev := strings.ToLower(strings.TrimSpace(raw))
	if !nixpkgsFullRevRE.MatchString(rev) {
		return "", apperr.Invalid("nixpkgs_rev", "must be a 40-character lowercase hex commit hash")
	}
	return rev, nil
}

// ValidateRefreshIntervalDays checks a workspace nixpkgs refresh cadence in days.
func ValidateRefreshIntervalDays(days int) (int, error) {
	if days < MinRefreshIntervalDays || days > MaxRefreshIntervalDays {
		return 0, apperr.Invalid("refresh_interval_days", "must be between %d and %d days", MinRefreshIntervalDays, MaxRefreshIntervalDays)
	}
	return days, nil
}

// ValidateNixpkgsChannel checks a nixpkgs channel label such as "nixos-25.05".
func ValidateNixpkgsChannel(raw string) (string, error) {
	ch := strings.TrimSpace(raw)
	if !channelRE.MatchString(ch) {
		return "", apperr.Invalid("nixpkgs_channel", "invalid channel name %q", raw)
	}
	return ch, nil
}

// ValidNixPolicy reports whether p is a valid Nix package installation policy.
func ValidNixPolicy(p string) bool {
	return p == NixPolicyAsk || p == NixPolicyAuto || p == NixPolicyDisabled
}

// ValidCapMode reports whether m is a valid runtime capability mode.
func ValidCapMode(m string) bool {
	return m == CapModeOff || m == CapModeAsk || m == CapModeAllow
}

// ValidCapability reports whether capName is a known VM runtime capability.
func ValidCapability(capName string) bool {
	return capName == CapDocker || capName == CapUnfree || capName == CapMac
}

// ValidNixAttr validates and normalizes a nixpkgs attribute name. Callers may
// pass either bare attributes ("rustc", "python3Packages.numpy") or flake form
// ("nixpkgs#rustc"); both normalize to the bare attribute name.
func ValidNixAttr(raw string) (string, error) {
	s := strings.TrimSpace(raw)
	s = strings.TrimPrefix(s, "nixpkgs#")
	if s == "" || s == "." || s == ".." || strings.Contains(s, "..") || strings.HasPrefix(s, "-") || !nixAttrRE.MatchString(s) {
		return "", apperr.Invalid("packages", "invalid nixpkgs attribute %q (use names like rustc, pkg-config, python3Packages.numpy)", raw)
	}
	return s, nil
}

// NormalizeNixPackageList validates, deduplicates, and sorts a list of nixpkgs
// attribute names up to maxCount.
func NormalizeNixPackageList(raw []string, maxCount int) ([]string, error) {
	if len(raw) == 0 {
		return []string{}, nil
	}
	seen := make(map[string]struct{}, len(raw))
	out := make([]string, 0, len(raw))
	for _, item := range raw {
		if strings.TrimSpace(item) == "" {
			continue
		}
		attr, err := ValidNixAttr(item)
		if err != nil {
			return nil, err
		}
		if _, dup := seen[attr]; dup {
			continue
		}
		seen[attr] = struct{}{}
		out = append(out, attr)
		if maxCount > 0 && len(out) > maxCount {
			return nil, apperr.Invalid("packages", "at most %d Nix packages allowed", maxCount)
		}
	}
	sort.Strings(out)
	return out, nil
}

// AddToolboxPackage adds pkg to cfg.ApprovedToolbox if not already present.
func (c WorkspaceConfig) AddToolboxPackage(raw string) (WorkspaceConfig, string, bool, error) {
	pkg, err := ValidNixAttr(raw)
	if err != nil {
		return c, "", false, err
	}
	out := c
	out.ApprovedToolbox = slices.Clone(c.ApprovedToolbox)
	if slices.Contains(out.ApprovedToolbox, pkg) {
		return out, pkg, false, nil
	}
	if len(out.ApprovedToolbox) >= MaxToolboxPackages {
		return c, "", false, apperr.Invalid("packages", "workspace toolbox is full (max %d packages)", MaxToolboxPackages)
	}
	out.ApprovedToolbox = append(out.ApprovedToolbox, pkg)
	sort.Strings(out.ApprovedToolbox)
	return out, pkg, true, nil
}

// RemoveToolboxPackage removes pkg from cfg.ApprovedToolbox.
func (c WorkspaceConfig) RemoveToolboxPackage(raw string) (WorkspaceConfig, bool) {
	pkg, err := ValidNixAttr(raw)
	if err != nil {
		return c, false
	}
	idx := slices.Index(c.ApprovedToolbox, pkg)
	if idx < 0 {
		return c, false
	}
	out := c
	out.ApprovedToolbox = append(slices.Clone(c.ApprovedToolbox[:idx]), c.ApprovedToolbox[idx+1:]...)
	return out, true
}

// PackageProgress tracks per-package materialization progress and cache hit
// metadata inside vm_dependency_requests.progress JSONB.
type PackageProgress struct {
	Name       string `json:"name"`
	Version    string `json:"version,omitempty"`
	Status     string `json:"status"`                // pending | syncing | installed | failed
	CacheState string `json:"cache_state,omitempty"` // hit | miss | unknown
	StorePath  string `json:"store_path,omitempty"`
	DurationMs int64  `json:"duration_ms,omitempty"`
	Error      string `json:"error,omitempty"`
}

// RequestProgress is stored in vm_dependency_requests.progress JSONB.
type RequestProgress struct {
	Packages   []PackageProgress `json:"packages,omitempty"`
	DurationMs int64             `json:"duration_ms,omitempty"`
	CacheHits  int               `json:"cache_hits,omitempty"`
	CacheMiss  int               `json:"cache_misses,omitempty"`
	Message    string            `json:"message,omitempty"`
	Error      string            `json:"error,omitempty"`
}

// NixRegistryJSON builds the /etc/nix/registry.json content that pins the
// `nixpkgs` flake identifier to the given GitHub commit revision inside microVMs.
func NixRegistryJSON(rev string) ([]byte, error) {
	clean, err := ValidateNixpkgsRev(rev)
	if err != nil {
		return nil, err
	}
	doc := map[string]any{
		"version": 2,
		"flakes": []map[string]any{
			{
				"from": map[string]string{
					"type": "indirect",
					"id":   "nixpkgs",
				},
				"to": map[string]string{
					"type":  "github",
					"owner": "NixOS",
					"repo":  "nixpkgs",
					"rev":   clean,
				},
			},
		},
	}
	b, err := json.MarshalIndent(doc, "", "  ")
	if err != nil {
		return nil, err
	}
	return append(b, '\n'), nil
}

// CapabilityBoundaryNotes returns human-readable boundary descriptions for
// approval cards and audit UI.
func CapabilityBoundaryNotes(capability string) (title string, notes []string) {
	switch capability {
	case CapDocker:
		return "Docker (sandboxed in-guest dockerd)", []string{
			"Uses in-guest dockerd behind per-turn dockerGuard (never exposes macOS host socket)",
			"Blocks privileged containers, host namespaces, and binds outside /workspace; reaped on exit",
		}
	case CapUnfree:
		return "Unfree Nix packages", []string{
			"Sets NIXPKGS_ALLOW_UNFREE=1 for approved package materialization in this VM",
			"Still runs unprivileged (uid 1000) through Vesper's pinned nixpkgs and downward cache",
		}
	case CapMac:
		return "macOS guest VM (mac)", []string{
			"Syncs git-tracked files into an offline macOS guest VM with no network or credentials",
			"Runs Xcode/Swift build commands and only returns files explicitly pulled via mac --pull",
		}
	default:
		return fmt.Sprintf("Capability %s", capability), nil
	}
}
