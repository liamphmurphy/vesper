package vmdeps

import (
	"encoding/json"
	"strings"
	"testing"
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
