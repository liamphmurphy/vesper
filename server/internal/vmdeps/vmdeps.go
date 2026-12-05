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
	KindNixPackages = "nix_packages"
	KindCapability  = "capability"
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
	ScopeAlways  = "always"
	ScopeChat    = "chat"
	ScopePersona = "persona"
	ScopeAuto    = "auto"
	ScopeToolbox = "toolbox"
	ScopeDeny    = "deny"
)

// Default pinned nixpkgs channel and commit revision shipped with Vesper so
// all microVMs resolve identical store hashes and hit the host pull-through
// Nix cache (http://cache.vesper.internal/nix).
const (
	DefaultNixpkgsChannel = "nixos-25.05"
	DefaultNixpkgsRev     = "8f3e2c1a9b4402e79c5a2c7c8d64024f50e1c9a2"

	MaxPreinstalledPackages = 32
	MaxToolboxPackages      = 100
	MaxRequestPackages      = 16
	MaxReasonRunes          = 500
)

var (
	// nixAttrRE allows nixpkgs attribute paths like "rustc", "pkg-config",
	// "python3Packages.numpy", "nodePackages.typescript", "llvmPackages_19.clang".
	nixAttrRE    = regexp.MustCompile(`^[A-Za-z0-9][A-Za-z0-9._+-]{0,95}$`)
	nixpkgsRevRE = regexp.MustCompile(`^[0-9a-f]{7,40}$`)
	channelRE    = regexp.MustCompile(`^[A-Za-z0-9][A-Za-z0-9._-]{0,47}$`)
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

// WorkspaceConfig stores workspace-wide nixpkgs pinning and the globally
// approved Nix toolbox in workspaces.vm_deps_config (JSONB).
type WorkspaceConfig struct {
	NixpkgsChannel  string     `json:"nixpkgs_channel"`
	NixpkgsRev      string     `json:"nixpkgs_rev"`
	PinnedAt        *time.Time `json:"pinned_at,omitempty"`
	ApprovedToolbox []string   `json:"approved_toolbox"`
}

// DefaultWorkspaceConfig returns the default pinned nixpkgs revision and an
// empty workspace toolbox.
func DefaultWorkspaceConfig() WorkspaceConfig {
	return WorkspaceConfig{
		NixpkgsChannel:  DefaultNixpkgsChannel,
		NixpkgsRev:      DefaultNixpkgsRev,
		ApprovedToolbox: []string{},
	}
}

// ParseWorkspaceConfig decodes workspaces.vm_deps_config JSONB with defaults.
func ParseWorkspaceConfig(raw []byte) WorkspaceConfig {
	def := DefaultWorkspaceConfig()
	if len(raw) == 0 || string(raw) == "{}" || string(raw) == "null" {
		return def
	}
	var cfg WorkspaceConfig
	if err := json.Unmarshal(raw, &cfg); err != nil {
		return def
	}
	if strings.TrimSpace(cfg.NixpkgsChannel) == "" || !channelRE.MatchString(cfg.NixpkgsChannel) {
		cfg.NixpkgsChannel = def.NixpkgsChannel
	}
	if strings.TrimSpace(cfg.NixpkgsRev) == "" || !nixpkgsRevRE.MatchString(strings.ToLower(strings.TrimSpace(cfg.NixpkgsRev))) {
		cfg.NixpkgsRev = def.NixpkgsRev
	} else {
		cfg.NixpkgsRev = strings.ToLower(strings.TrimSpace(cfg.NixpkgsRev))
	}
	clean, err := NormalizeNixPackageList(cfg.ApprovedToolbox, MaxToolboxPackages)
	if err != nil {
		cfg.ApprovedToolbox = []string{}
	} else {
		cfg.ApprovedToolbox = clean
	}
	return cfg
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

// ValidateNixpkgsRev checks a hex git commit SHA for nixpkgs pinning.
func ValidateNixpkgsRev(raw string) (string, error) {
	rev := strings.ToLower(strings.TrimSpace(raw))
	if !nixpkgsRevRE.MatchString(rev) {
		return "", apperr.Invalid("nixpkgs_rev", "must be a 7–40 character lowercase hex commit hash")
	}
	return rev, nil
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
