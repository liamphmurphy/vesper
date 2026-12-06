package prgates_test

import (
	"encoding/json"
	"slices"
	"strings"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/prgates"
)

func TestRunModeNormalizeAndPrompt(t *testing.T) {
	legacy := prgates.ParsePolicy([]byte(`{"preset":"standard"}`))
	if legacy.AsksBeforeRunning() {
		t.Fatalf("legacy policy without run_mode asks before running: %+v", legacy)
	}

	var ask prgates.Policy
	if err := json.Unmarshal([]byte(`{"preset":"standard","run_mode":" Ask "}`), &ask); err != nil {
		t.Fatal(err)
	}
	if err := ask.Normalize(); err != nil {
		t.Fatal(err)
	}
	// The run mode is how the persona behaves, not which gates run, so it
	// must not turn a built-in preset into custom.
	if !ask.AsksBeforeRunning() || ask.Preset != prgates.PresetStandard {
		t.Fatalf("ask policy = run_mode %q preset %q, want ask + standard", ask.RunMode, ask.Preset)
	}

	bad := prgates.PresetPolicy(prgates.PresetStandard)
	bad.RunMode = "sometimes"
	if err := bad.Normalize(); err == nil {
		t.Fatal("expected run_mode validation error")
	}

	mdAlways := legacy.PromptMarkdown("Judy", nil, prgates.StorageUnset)
	mdAsk := ask.PromptMarkdown("Judy", nil, prgates.StorageUnset)
	for name, md := range map[string]string{"always": mdAlways, "ask": mdAsk} {
		if !strings.Contains(md, "`skip_gates: true`") || !strings.Contains(md, "`skip_gates_reason`") {
			t.Fatalf("%s prompt lacks skip_gates guidance:\n%s", name, md)
		}
	}
	if strings.Contains(mdAlways, "Ask first") {
		t.Fatalf("always prompt tells the persona to ask first:\n%s", mdAlways)
	}
	if !strings.Contains(mdAsk, "**Ask first:**") || !strings.Contains(mdAsk, "If they choose to run them, run `run_pr_gates`") {
		t.Fatalf("ask prompt lacks the ask-first instruction:\n%s", mdAsk)
	}
}

func TestWithGatesSkippedKeepsOnlySecretsScan(t *testing.T) {
	strict := prgates.PresetPolicy(prgates.PresetStrict)
	run, skipped := strict.WithGatesSkipped()
	if got := run.EnabledGateIDs(); !slices.Equal(got, []string{prgates.GateNoSecretsAndPatterns}) {
		t.Fatalf("reduced policy runs %v, want only the secrets scan", got)
	}
	if !run.BlocksAutoPush() {
		t.Fatal("reduced policy must keep blocking auto-push on a failed secrets scan")
	}
	want := slices.DeleteFunc(strict.EnabledGateIDs(), func(id string) bool { return id == prgates.GateNoSecretsAndPatterns })
	if !slices.Equal(skipped, want) {
		t.Fatalf("skipped = %v, want %v", skipped, want)
	}

	noScan := prgates.Policy{Build: true, Tests: true}
	run, skipped = noScan.WithGatesSkipped()
	if run.AnyEnabled() || !slices.Equal(skipped, []string{prgates.GateBuild, prgates.GateTests}) {
		t.Fatalf("policy without a secrets scan: run=%v skipped=%v", run.EnabledGateIDs(), skipped)
	}
}

func TestSkippedReportStatus(t *testing.T) {
	run, skipped := prgates.PresetPolicy(prgates.PresetStandard).WithGatesSkipped()
	newReport := func() prgates.Report {
		rep := prgates.NewPendingReport(run, "Judy", "https://github.com/acme/alpha.git", "feat/x")
		rep.MarkGatesSkipped("  skip PR gates  ", skipped)
		return rep
	}

	rep := newReport()
	if !rep.GatesSkipped || rep.SkipReason != "skip PR gates" {
		t.Fatalf("skip not recorded: skipped=%v reason=%q", rep.GatesSkipped, rep.SkipReason)
	}
	if rep.TotalCount != 1+len(skipped) || rep.SkippedCount != len(skipped) {
		t.Fatalf("counts = total %d skipped %d, want %d and %d", rep.TotalCount, rep.SkippedCount, 1+len(skipped), len(skipped))
	}
	for _, ch := range rep.Checks {
		if ch.Status == prgates.StatusSkipped && (ch.Name == "" || ch.Summary != prgates.SkippedGateSummary || ch.Blocking) {
			t.Fatalf("skipped check = %+v", ch)
		}
	}

	rep.SetCheck(prgates.GateResult{ID: prgates.GateNoSecretsAndPatterns, Status: prgates.StatusPassed})
	rep.Recount(true)
	if rep.Status != prgates.StatusSkipped {
		t.Fatalf("passing secrets scan with skipped gates: status %q, want skipped", rep.Status)
	}

	leaked := newReport()
	leaked.SetCheck(prgates.GateResult{ID: prgates.GateNoSecretsAndPatterns, Status: prgates.StatusFailed})
	leaked.Recount(true)
	if leaked.Status != prgates.StatusFailed {
		t.Fatalf("failed secrets scan with skipped gates: status %q, want failed", leaked.Status)
	}

	long := strings.Repeat("é", prgates.MaxSkipReasonLength+10)
	if got := []rune(prgates.ClipSkipReason(long)); len(got) != prgates.MaxSkipReasonLength {
		t.Fatalf("clipped reason has %d runes, want %d", len(got), prgates.MaxSkipReasonLength)
	}
}
