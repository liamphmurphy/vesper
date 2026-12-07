package vmdeps

import (
	"encoding/json"
	"strings"
	"testing"
	"time"
)

func TestValidNixAttr(t *testing.T) {
	valid := map[string]string{
		"rustc":                 "rustc",
		"nixpkgs#cargo":         "cargo",
		"  pkg-config  ":        "pkg-config",
		"python3Packages.numpy": "python3Packages.numpy",
		"llvmPackages_19.clang": "llvmPackages_19.clang",
		"nixpkgs#g++":           "g++",
		"nodejs_22":             "nodejs_22",
	}
	for in, want := range valid {
		got, err := ValidNixAttr(in)
		if err != nil {
			t.Fatalf("ValidNixAttr(%q) err = %v, want %q", in, err, want)
		}
		if got != want {
			t.Fatalf("ValidNixAttr(%q) = %q, want %q", in, got, want)
		}
	}

	invalid := []string{
		"",
		"   ",
		"nixpkgs#",
		"../etc/passwd",
		"foo; rm -rf /",
		"--impure",
		"github:evil/flake#pkg",
		"foo bar",
		"a..b",
	}
	for _, in := range invalid {
		if got, err := ValidNixAttr(in); err == nil {
			t.Fatalf("ValidNixAttr(%q) = %q, want error", in, got)
		}
	}
}

func TestPersonaConfigDefaultsAndValidation(t *testing.T) {
	coding := ParsePersonaConfig(nil, true)
	if coding.NixPolicy != NixPolicyAsk || coding.Docker != CapModeAllow || coding.Unfree != CapModeAsk || coding.Mac != CapModeAllow {
		t.Fatalf("unexpected coding defaults: %+v", coding)
	}
	nonCoding := ParsePersonaConfig(nil, false)
	if nonCoding.NixPolicy != NixPolicyDisabled || nonCoding.Docker != CapModeAsk || nonCoding.Unfree != CapModeOff || nonCoding.Mac != CapModeOff {
		t.Fatalf("unexpected non-coding defaults: %+v", nonCoding)
	}

	raw := []byte(`{"nix_policy":"auto","docker":"ask","unfree":"allow","mac":"off","preinstalled_packages":["nixpkgs#cargo","rustc","cargo"]}`)
	parsed := ParsePersonaConfig(raw, true)
	if parsed.NixPolicy != NixPolicyAuto || parsed.Docker != CapModeAsk || parsed.Unfree != CapModeAllow || parsed.Mac != CapModeOff {
		t.Fatalf("unexpected parsed config: %+v", parsed)
	}
	if len(parsed.PreinstalledPackages) != 2 || parsed.PreinstalledPackages[0] != "cargo" || parsed.PreinstalledPackages[1] != "rustc" {
		t.Fatalf("unexpected preinstalled: %v", parsed.PreinstalledPackages)
	}

	if _, err := ValidatePersonaConfig(PersonaConfig{NixPolicy: "yolo"}, true); err == nil {
		t.Fatal("expected error for invalid nix_policy")
	}
	if _, err := ValidatePersonaConfig(PersonaConfig{Docker: "root"}, true); err == nil {
		t.Fatal("expected error for invalid docker mode")
	}
}

func TestWorkspaceConfigToolboxAndRegistry(t *testing.T) {
	cfg := ParseWorkspaceConfig(nil)
	if cfg.NixpkgsRev != DefaultNixpkgsRev || cfg.NixpkgsChannel != DefaultNixpkgsChannel {
		t.Fatalf("unexpected defaults: %+v", cfg)
	}
	cfg, pkg, added, err := cfg.AddToolboxPackage("nixpkgs#rustc")
	if err != nil || !added || pkg != "rustc" {
		t.Fatalf("AddToolboxPackage = %q %v %v", pkg, added, err)
	}
	cfg, _, added, err = cfg.AddToolboxPackage("rustc")
	if err != nil || added {
		t.Fatalf("duplicate AddToolboxPackage should be no-op: added=%v err=%v", added, err)
	}
	cfg, removed := cfg.RemoveToolboxPackage("rustc")
	if !removed || len(cfg.ApprovedToolbox) != 0 {
		t.Fatalf("RemoveToolboxPackage failed: removed=%v cfg=%+v", removed, cfg)
	}

	reg, err := NixRegistryJSON(DefaultNixpkgsRev)
	if err != nil {
		t.Fatal(err)
	}
	var parsed map[string]any
	if err := json.Unmarshal(reg, &parsed); err != nil {
		t.Fatalf("invalid registry json: %v", err)
	}
	if !strings.Contains(string(reg), DefaultNixpkgsRev) || !strings.Contains(string(reg), `"nixpkgs"`) {
		t.Fatalf("unexpected registry json: %s", string(reg))
	}
}

func TestWorkspaceConfigSelfHealsLegacyRevAndTracksAutoUpdate(t *testing.T) {
	t.Parallel()
	now := time.Date(2026, 12, 6, 12, 0, 0, 0, time.UTC)

	// Empty config defaults to nixos-unstable, auto_update=true, bi-weekly (14d).
	def := ParseWorkspaceConfig(nil)
	if def.NixpkgsChannel != "nixos-unstable" || def.NixpkgsRev != DefaultNixpkgsRev || !def.AutoUpdate || def.RefreshIntervalDays != 14 {
		t.Fatalf("unexpected default config: %+v", def)
	}
	if !def.NeedsRefresh(now) {
		t.Fatal("default config with nil PinnedAt should need bootstrap refresh")
	}

	// Legacy placeholder SHA paired with nixos-25.05 self-heals to nixos-unstable
	// + real compiled-in fallback and clears PinnedAt for immediate bootstrap.
	legacyRaw := []byte(`{"nixpkgs_channel":"nixos-25.05","nixpkgs_rev":"` + LegacyInvalidNixpkgsRev + `","pinned_at":"2026-12-05T00:00:00Z","approved_toolbox":["jq"]}`)
	healed := ParseWorkspaceConfig(legacyRaw)
	if healed.NixpkgsChannel != DefaultNixpkgsChannel || healed.NixpkgsRev != DefaultNixpkgsRev {
		t.Fatalf("expected self-heal to nixos-unstable + real fallback, got %+v", healed)
	}
	if healed.PinnedAt != nil || !healed.AutoUpdate || !healed.NeedsRefresh(now) {
		t.Fatalf("healed config should bootstrap refresh: %+v", healed)
	}
	if len(healed.ApprovedToolbox) != 1 || healed.ApprovedToolbox[0] != "jq" {
		t.Fatalf("toolbox should be preserved on self-heal: %+v", healed.ApprovedToolbox)
	}

	// Explicit auto_update=false and custom pin must be preserved.
	manualRaw := []byte(`{"nixpkgs_channel":"nixos-25.05","nixpkgs_rev":"deadbeef1234","auto_update":false,"refresh_interval_days":7}`)
	manual := ParseWorkspaceConfig(manualRaw)
	if manual.AutoUpdate || manual.NixpkgsChannel != "nixos-25.05" || manual.NixpkgsRev != "deadbeef1234" || manual.RefreshIntervalDays != 7 {
		t.Fatalf("explicit manual config not preserved: %+v", manual)
	}
	if manual.NeedsRefresh(now) {
		t.Fatal("manual config with auto_update=false must not auto-refresh")
	}

	// ApplyResolvedRev records PreviousNixpkgsRev when rev advances and updates PinnedAt.
	const revA = "1111111111111111111111111111111111111111"
	const revB = "2222222222222222222222222222222222222222"
	cfg1, changed, err := def.ApplyResolvedRev(revA, now)
	if err != nil || !changed || cfg1.NixpkgsRev != revA || cfg1.PreviousNixpkgsRev != DefaultNixpkgsRev {
		t.Fatalf("ApplyResolvedRev(revA) = %+v changed=%v err=%v", cfg1, changed, err)
	}
	if cfg1.NeedsRefresh(now.Add(13 * 24 * time.Hour)) {
		t.Fatal("should not refresh before 14 days")
	}
	if !cfg1.NeedsRefresh(now.Add(14 * 24 * time.Hour)) {
		t.Fatal("should refresh once 14 days have elapsed")
	}

	// Re-resolving the same rev keeps PreviousNixpkgsRev and stamps PinnedAt.
	cfgSame, changed, err := cfg1.ApplyResolvedRev(revA, now.Add(15*24*time.Hour))
	if err != nil || changed || cfgSame.PreviousNixpkgsRev != DefaultNixpkgsRev {
		t.Fatalf("ApplyResolvedRev(same) = %+v changed=%v err=%v", cfgSame, changed, err)
	}

	// Advancing to revB saves revA as PreviousNixpkgsRev; Rollback swaps back and pauses auto_update.
	cfg2, changed, err := cfg1.ApplyResolvedRev(revB, now.Add(15*24*time.Hour))
	if err != nil || !changed || cfg2.NixpkgsRev != revB || cfg2.PreviousNixpkgsRev != revA {
		t.Fatalf("ApplyResolvedRev(revB) = %+v changed=%v err=%v", cfg2, changed, err)
	}
	rolled, err := cfg2.Rollback(now.Add(16 * 24 * time.Hour))
	if err != nil {
		t.Fatalf("Rollback err = %v", err)
	}
	if rolled.NixpkgsRev != revA || rolled.PreviousNixpkgsRev != revB || rolled.AutoUpdate {
		t.Fatalf("unexpected rollback state: %+v", rolled)
	}
	if rolled.NeedsRefresh(now.Add(100 * 24 * time.Hour)) {
		t.Fatal("rolled back config must pause auto_update so runner does not re-advance")
	}
}

func TestSpaceConfigNormalizeAddAndApplyPatch(t *testing.T) {
	cfg := ParseSpaceConfig(nil)
	if len(cfg.NixPackages) != 0 {
		t.Fatalf("empty ParseSpaceConfig = %v, want empty", cfg.NixPackages)
	}

	cfg, added, err := cfg.AddPackages([]string{"nixpkgs#rustc", "cargo", "rustc"})
	if err != nil {
		t.Fatalf("AddPackages: %v", err)
	}
	if len(added) != 2 || added[0] != "cargo" || added[1] != "rustc" {
		t.Fatalf("added = %v, want [cargo rustc]", added)
	}
	if len(cfg.NixPackages) != 2 || cfg.NixPackages[0] != "cargo" || cfg.NixPackages[1] != "rustc" {
		t.Fatalf("NixPackages = %v, want [cargo rustc]", cfg.NixPackages)
	}

	// Merge add + remove
	next, newlyAdded, changed, err := cfg.ApplyPatch([]string{"pkg-config", "cargo"}, []string{"rustc"}, false)
	if err != nil {
		t.Fatalf("ApplyPatch merge: %v", err)
	}
	if !changed || len(newlyAdded) != 1 || newlyAdded[0] != "pkg-config" {
		t.Fatalf("ApplyPatch merge added=%v changed=%v", newlyAdded, changed)
	}
	if len(next.NixPackages) != 2 || next.NixPackages[0] != "cargo" || next.NixPackages[1] != "pkg-config" {
		t.Fatalf("after merge = %v, want [cargo pkg-config]", next.NixPackages)
	}

	// No-op merge reports changed=false
	same, newlyAdded, changed, err := next.ApplyPatch([]string{"cargo"}, nil, false)
	if err != nil || changed || len(newlyAdded) != 0 {
		t.Fatalf("no-op ApplyPatch = %v added=%v changed=%v err=%v", same.NixPackages, newlyAdded, changed, err)
	}

	// Replace mode sets the exact list
	replaced, newlyAdded, changed, err := next.ApplyPatch([]string{"go", "protobuf"}, nil, true)
	if err != nil || !changed || len(newlyAdded) != 2 {
		t.Fatalf("replace ApplyPatch = %v added=%v changed=%v err=%v", replaced.NixPackages, newlyAdded, changed, err)
	}
	if len(replaced.NixPackages) != 2 || replaced.NixPackages[0] != "go" || replaced.NixPackages[1] != "protobuf" {
		t.Fatalf("after replace = %v, want [go protobuf]", replaced.NixPackages)
	}

	// Invalid nixpkgs attribute is rejected
	if _, _, _, err := next.ApplyPatch([]string{"rustc; rm -rf /"}, nil, false); err == nil {
		t.Fatal("expected invalid nixpkgs attr to fail")
	}
}
