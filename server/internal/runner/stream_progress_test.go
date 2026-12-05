package runner

import (
	"bytes"
	"context"
	"encoding/json"
	"io"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/liamphmurphy/vesper/server/internal/prgates"
)

func TestLiveCommandTrackerGoPackagesAndInFlight(t *testing.T) {
	t.Parallel()
	now := time.Date(2026, 12, 5, 3, 0, 0, 0, time.UTC)
	tracker := newLiveCommandTrackerWithClock(map[string]string{"GH_TOKEN": "ghp_supersecret"}, func() time.Time { return now })

	lines := []string{
		"Testing Go packages:",
		"  ./internal/prgates",
		"  ./internal/harness",
		"  ./internal/runner",
		"  ./internal/httpapi",
		"\x1b[32mok  \tgithub.com/liamphmurphy/vesper/server/internal/prgates\t0.812s\x1b[0m",
		"?   \tgithub.com/liamphmurphy/vesper/server/internal/harness\t[no test files]",
		"token=ghp_supersecret",
	}
	for _, line := range lines {
		now = now.Add(2 * time.Second)
		tracker.ObserveLine(line)
	}

	if !tracker.ConsumeDirty() {
		t.Fatal("expected tracker to report dirty after lines")
	}
	if tracker.ConsumeDirty() {
		t.Fatal("ConsumeDirty must clear dirty flag")
	}

	snap := tracker.Snapshot(10)
	if snap.ProgressLabel != "2 / 4 Go pkgs" || snap.ProgressDone != 2 || snap.ProgressTotal != 4 {
		t.Fatalf("progress = (%q, %d/%d), want (\"2 / 4 Go pkgs\", 2/4)", snap.ProgressLabel, snap.ProgressDone, snap.ProgressTotal)
	}
	if snap.ActiveDetail != "In flight: internal/runner · internal/httpapi" {
		t.Fatalf("active detail = %q, want in-flight runner & httpapi", snap.ActiveDetail)
	}
	if snap.TailTotalLines != len(lines) {
		t.Fatalf("tail total = %d, want %d", snap.TailTotalLines, len(lines))
	}
	for _, tl := range snap.TailLines {
		if strings.Contains(tl, "ghp_supersecret") {
			t.Fatalf("secret leaked into live tail: %q", tl)
		}
		if strings.Contains(tl, "\x1b[") {
			t.Fatalf("ANSI escape code leaked into live tail: %q", tl)
		}
	}
	if !snap.LastOutputAt.Equal(now) {
		t.Fatalf("lastOutputAt = %v, want %v", snap.LastOutputAt, now)
	}
}

func TestLiveCommandTrackerSwiftXcodeAndNixParsers(t *testing.T) {
	t.Parallel()
	t.Run("swift build and tests", func(t *testing.T) {
		tr := newLiveCommandTracker(nil)
		tr.ObserveLine("[42/128] Compiling VesperCore ChatTurnActivity.swift")
		snap := tr.Snapshot(4)
		if snap.ProgressLabel != "42 / 128 Swift build" || snap.ProgressDone != 42 || snap.ProgressTotal != 128 {
			t.Fatalf("swift build snap = %+v", snap)
		}
		if !strings.Contains(snap.ActiveDetail, "Compiling VesperCore") {
			t.Fatalf("swift build active detail = %q", snap.ActiveDetail)
		}

		tr.ObserveLine(`✔ Test "folds live PR gate events" passed after 0.012 seconds.`)
		tr.ObserveLine(`Test Case '-[VesperCoreTests.PRGatesLiveActivityTests testDecodesPushRequest]' passed (0.004 seconds).`)
		snap = tr.Snapshot(4)
		if snap.ProgressLabel != "2 Swift tests" || snap.ProgressDone != 2 {
			t.Fatalf("swift test snap = %+v", snap)
		}
	})

	t.Run("swift 6.2 thin-space build progress", func(t *testing.T) {
		tr := newLiveCommandTracker(nil)
		tr.ObserveLine("Building for debugging...")
		tr.ObserveLine("[23\u2009/\u200942] Vesper-product")
		snap := tr.Snapshot(4)
		if snap.ProgressLabel != "23 / 42 Swift build" || snap.ProgressDone != 23 || snap.ProgressTotal != 42 || snap.ActiveDetail != "Vesper-product" {
			t.Fatalf("swift 6.2 thin-space snap = %+v", snap)
		}
	})

	t.Run("xcodebuild iOS compile", func(t *testing.T) {
		tr := newLiveCommandTracker(nil)
		tr.ObserveLine("SwiftCompile normal arm64 /workspace/ios/VesperCompanion/ChatDetailView.swift (in target 'VesperCompanion')")
		tr.ObserveLine("SwiftCompile normal arm64 /workspace/ios/VesperCompanion/ChatActivityViews.swift (in target 'VesperCompanion')")
		snap := tr.Snapshot(4)
		if snap.ProgressLabel != "2 iOS build steps" || snap.ActiveDetail != "Compiling ChatActivityViews.swift" {
			t.Fatalf("xcode snap = %+v", snap)
		}
	})

	t.Run("nix store copying", func(t *testing.T) {
		tr := newLiveCommandTracker(nil)
		tr.ObserveLine("[3/12 copied (14.2/52.0 MiB)]")
		tr.ObserveLine("copying path '/nix/store/0123456789abcdefghijklmnopqrstuv-rustc-1.85.0' from 'http://cache'")
		snap := tr.Snapshot(4)
		if snap.ProgressLabel != "4 / 12 Nix paths" || snap.ActiveDetail != "rustc-1.85.0" {
			t.Fatalf("nix snap = %+v", snap)
		}
	})
}

type fakeStreamProcess struct {
	stdout io.Reader
	stderr io.Reader
	code   int
}

func (p *fakeStreamProcess) Stdin() io.WriteCloser { return nopWriteCloser{} }
func (p *fakeStreamProcess) Stdout() io.Reader     { return p.stdout }
func (p *fakeStreamProcess) Stderr() io.Reader     { return p.stderr }
func (p *fakeStreamProcess) Interrupt() error      { return nil }
func (p *fakeStreamProcess) Wait() (int, error)    { return p.code, nil }
func (p *fakeStreamProcess) Kill() error           { return nil }

func TestCaptureProcessStreamingHandlesNewlinesCarriageReturnsAndTrailingLine(t *testing.T) {
	t.Parallel()
	proc := &fakeStreamProcess{
		stdout: bytes.NewBufferString("line-1\nline-2\ntrailing-no-nl"),
		stderr: bytes.NewBufferString("step-1\rstep-2\r"),
		code:   0,
	}
	var mu sync.Mutex
	var got []string
	out, code, err := captureProcessStreaming(context.Background(), proc, func(line string) {
		mu.Lock()
		got = append(got, line)
		mu.Unlock()
	})
	if err != nil || code != 0 {
		t.Fatalf("captureProcessStreaming = (%q, %d, %v)", out, code, err)
	}
	joined := strings.Join(got, "|")
	for _, want := range []string{"line-1", "line-2", "trailing-no-nl", "step-1", "step-2"} {
		if !strings.Contains(joined, want) {
			t.Errorf("missing streamed line %q in %v", want, got)
		}
	}
}

func TestPRGateEventPayloadIncludesLiveFieldsAndRespectsIncludeTail(t *testing.T) {
	t.Parallel()
	now := time.Date(2026, 12, 5, 3, 15, 0, 0, time.UTC)
	rep := prgates.Report{
		Status:        prgates.StatusRunning,
		DraftPRURL:    "https://github.com/acme/vesper/pull/820",
		DraftPRNumber: 820,
		TotalCount:    1,
		RunningCount:  1,
		Checks: []prgates.GateResult{
			{
				ID:             prgates.GateTests,
				Name:           "Tests pass",
				Tier:           2,
				Category:       "verification",
				Status:         prgates.StatusRunning,
				Blocking:       true,
				StartedAt:      &now,
				LastOutputAt:   &now,
				ProgressLabel:  "47 / 62 Go pkgs",
				ProgressDone:   47,
				ProgressTotal:  62,
				ActiveDetail:   "In flight: internal/runner",
				TailLines:      []string{"ok\tinternal/prgates\t0.5s"},
				TailTotalLines: 14,
				Reused:         false,
				Subcommands: []prgates.SubcommandResult{
					{Name: "Go server tests", Status: prgates.StatusRunning, DurationMs: 12000, ProgressLabel: "47 / 62 Go pkgs"},
				},
			},
		},
	}

	ephemeral := prGateEventPayload(rep, "progress", true)
	rawEph, err := json.Marshal(ephemeral)
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(string(rawEph), `"tail_lines":["ok\tinternal/prgates\t0.5s"]`) {
		t.Fatalf("ephemeral progress payload missing tail_lines: %s", rawEph)
	}
	if !strings.Contains(string(rawEph), `"progress_label":"47 / 62 Go pkgs"`) {
		t.Fatalf("ephemeral progress payload missing progress_label: %s", rawEph)
	}

	persisted := prGateEventPayload(rep, "running", false)
	rawPer, err := json.Marshal(persisted)
	if err != nil {
		t.Fatal(err)
	}
	if strings.Contains(string(rawPer), `"tail_lines"`) {
		t.Fatalf("persisted payload must omit transient tail_lines: %s", rawPer)
	}
}
