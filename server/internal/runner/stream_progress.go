package runner

import (
	"fmt"
	"path"
	"regexp"
	"strconv"
	"strings"
	"sync"
	"time"
	"unicode"
)

const (
	prGateLiveProgressInterval  = 1500 * time.Millisecond
	prGateStagingReportInterval = 3 * time.Second
	prGateLiveTailMaxLines      = 80
	prGateStagingTailMaxLines   = 8
	prGateTailLineMaxRunes      = 240
	prGateTailMaxBytes          = 8 * 1024
)

var (
	ansiCSIRE       = regexp.MustCompile(`\x1b\[[0-9;?]*[ -/]*[@-~]`)
	ansiOSCRE       = regexp.MustCompile(`\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)`)
	bracketStepRE   = regexp.MustCompile(`^\[(\d+)\s*/\s*(\d+)\](?:\s+(.*))?$`)
	goPkgResultRE   = regexp.MustCompile(`^(ok|\?|FAIL)\s+(\S+)`)
	goRunTestRE     = regexp.MustCompile(`^=== RUN\s+(\S+)`)
	swiftTestDoneRE = regexp.MustCompile(`^(?:✔|✘|◇)\s+(?:Test|Suite)\s+"([^"]+)"`)
	xctestDoneRE    = regexp.MustCompile(`^Test Case '-\[([^\]]+)\]' (passed|failed)`)
	xcodeStepRE     = regexp.MustCompile(`^(?:SwiftCompile|CompileSwift|CompileC|Ld|CodeSign|PhaseScriptExecution)\s+(.+)$`)
	nixProgressRE   = regexp.MustCompile(`\[(\d+)/(\d+)\s+(?:built|copied)`)
	nixPathRE       = regexp.MustCompile(`^(?:copying path|building)\s+'(/nix/store/[^']+)'`)
	cargoCompileRE  = regexp.MustCompile(`^Compiling\s+(\S+\s+v\S+)`)
	jsTestFileRE    = regexp.MustCompile(`^(?:PASS|FAIL|✓|×)\s+(\S+)`)
)

func stripANSI(s string) string {
	s = ansiOSCRE.ReplaceAllString(s, "")
	s = ansiCSIRE.ReplaceAllString(s, "")
	return strings.Map(func(r rune) rune {
		if r == '\t' {
			return r
		}
		if unicode.IsSpace(r) {
			return ' '
		}
		if r >= 0x20 && r != 0x7f {
			return r
		}
		return -1
	}, s)
}

type commandProgressSnapshot struct {
	StartedAt      time.Time
	LastOutputAt   time.Time
	ProgressLabel  string
	ProgressDone   int
	ProgressTotal  int
	ActiveDetail   string
	TailLines      []string
	TailTotalLines int
}

// liveCommandTracker observes redacted stdout/stderr lines from a running gate
// command, extracts deterministic progress counts/active targets for common
// toolchains (Go, Swift, Xcode, Nix, Cargo, JS), and keeps a bounded rolling tail.
type liveCommandTracker struct {
	env   map[string]string
	nowFn func() time.Time

	mu           sync.Mutex
	startedAt    time.Time
	lastOutputAt time.Time
	dirty        bool

	tail       []string
	totalLines int

	readingGoPkgList bool
	goRemaining      []string
	goDone           int
	goTotal          int
	goActiveTest     string

	swiftBuilding    bool
	swiftBuildDone   int
	swiftBuildTotal  int
	swiftBuildAction string
	swiftTestsDone   int
	swiftLastTest    string

	xcodeSteps      int
	xcodeLastTarget string

	nixDone   int
	nixTotal  int
	nixActive string

	genericDone   int
	genericTotal  int
	genericActive string
}

func newLiveCommandTracker(env map[string]string) *liveCommandTracker {
	return newLiveCommandTrackerWithClock(env, time.Now)
}

func newLiveCommandTrackerWithClock(env map[string]string, nowFn func() time.Time) *liveCommandTracker {
	if nowFn == nil {
		nowFn = time.Now
	}
	now := nowFn().UTC()
	return &liveCommandTracker{
		env:          env,
		nowFn:        nowFn,
		startedAt:    now,
		lastOutputAt: now,
	}
}

func (t *liveCommandTracker) ObserveLine(raw string) {
	cleanRaw := stripANSI(redact(raw, t.env))
	trimmed := strings.TrimSpace(cleanRaw)

	t.mu.Lock()
	defer t.mu.Unlock()

	t.lastOutputAt = t.nowFn().UTC()
	t.dirty = true
	if trimmed == "" {
		return
	}

	line := trimmed
	if r := []rune(line); len(r) > prGateTailLineMaxRunes {
		line = string(r[:prGateTailLineMaxRunes-1]) + "…"
	}
	t.tail = append(t.tail, line)
	if len(t.tail) > prGateLiveTailMaxLines {
		t.tail = t.tail[len(t.tail)-prGateLiveTailMaxLines:]
	}
	t.totalLines++

	t.parseProgressLocked(trimmed, cleanRaw)
}

func (t *liveCommandTracker) ConsumeDirty() bool {
	t.mu.Lock()
	defer t.mu.Unlock()
	if !t.dirty {
		return false
	}
	t.dirty = false
	return true
}

func (t *liveCommandTracker) Snapshot(maxTail int) commandProgressSnapshot {
	t.mu.Lock()
	defer t.mu.Unlock()

	label, done, total, detail := t.summaryLocked()
	tail := clipTailLines(t.tail, maxTail, prGateTailMaxBytes)
	return commandProgressSnapshot{
		StartedAt:      t.startedAt,
		LastOutputAt:   t.lastOutputAt,
		ProgressLabel:  label,
		ProgressDone:   done,
		ProgressTotal:  total,
		ActiveDetail:   detail,
		TailLines:      tail,
		TailTotalLines: t.totalLines,
	}
}

func (t *liveCommandTracker) parseProgressLocked(trimmed, cleanRaw string) {
	// 1. Go test package list printed by scripts/test-server-changed.sh:
	//    Testing Go packages:
	//      ./internal/runner
	if trimmed == "Testing Go packages:" {
		t.readingGoPkgList = true
		return
	}
	if t.readingGoPkgList {
		if strings.HasPrefix(cleanRaw, "  ./") || strings.HasPrefix(cleanRaw, "\t./") {
			pkg := shortGoPkg(trimmed)
			if pkg != "" {
				t.goRemaining = append(t.goRemaining, pkg)
				t.goTotal++
			}
			return
		}
		t.readingGoPkgList = false
	}

	// 2. Standard `go test` package completion line: ok / ? / FAIL <importpath>
	if m := goPkgResultRE.FindStringSubmatch(trimmed); m != nil {
		if strings.Contains(m[2], "/") || strings.HasPrefix(m[2], ".") {
			t.goDone++
			short := shortGoPkg(m[2])
			t.removeGoRemainingLocked(short)
			if t.goTotal > 0 && t.goDone > t.goTotal {
				t.goTotal = t.goDone
			}
			return
		}
	}
	if m := goRunTestRE.FindStringSubmatch(trimmed); m != nil {
		t.goActiveTest = m[1]
		return
	}

	// 3. Swift build / generic [n/m] progress lines (including Swift 6.2 thin-space `[9 / 36] VesperCore`).
	if strings.HasPrefix(trimmed, "Building for ") && strings.HasSuffix(trimmed, "...") {
		t.swiftBuilding = true
		return
	}
	if m := bracketStepRE.FindStringSubmatch(trimmed); m != nil {
		done, err1 := strconv.Atoi(m[1])
		total, err2 := strconv.Atoi(m[2])
		if err1 == nil && err2 == nil && total > 0 && done <= total {
			action := strings.TrimSpace(m[3])
			lower := strings.ToLower(action)
			if t.swiftBuilding || strings.Contains(lower, "compiling") || strings.Contains(lower, "linking") || strings.Contains(lower, "swift") || strings.Contains(lower, "emitting") || strings.Contains(lower, "building") {
				t.swiftBuilding = true
				t.swiftBuildDone = done
				t.swiftBuildTotal = total
				if action != "" {
					t.swiftBuildAction = clipDetail(action, 76)
				}
				return
			}
			t.genericDone = done
			t.genericTotal = total
			if action != "" {
				t.genericActive = clipDetail(action, 76)
			}
			return
		}
	}

	// 4. Swift Testing & XCTest progress lines.
	if m := swiftTestDoneRE.FindStringSubmatch(trimmed); m != nil {
		if strings.HasPrefix(trimmed, "✔") || strings.HasPrefix(trimmed, "✘") {
			t.swiftTestsDone++
		}
		t.swiftLastTest = clipDetail(m[1], 72)
		return
	}
	if m := xctestDoneRE.FindStringSubmatch(trimmed); m != nil {
		t.swiftTestsDone++
		t.swiftLastTest = clipDetail(m[1], 72)
		return
	}

	// 5. Xcode / iOS Simulator compile & link lines.
	if m := xcodeStepRE.FindStringSubmatch(trimmed); m != nil {
		t.xcodeSteps++
		fields := strings.Fields(m[1])
		target := ""
		for i := len(fields) - 1; i >= 0; i-- {
			if strings.Contains(fields[i], ".swift") || strings.Contains(fields[i], ".m") || strings.Contains(fields[i], ".c") || strings.HasPrefix(fields[i], "/") {
				target = path.Base(fields[i])
				break
			}
		}
		if target == "" && len(fields) > 0 {
			target = fields[0]
		}
		t.xcodeLastTarget = clipDetail(target, 64)
		return
	}

	// 6. Nix build / copy progress.
	if m := nixProgressRE.FindStringSubmatch(trimmed); m != nil {
		done, err1 := strconv.Atoi(m[1])
		total, err2 := strconv.Atoi(m[2])
		if err1 == nil && err2 == nil && total > 0 {
			t.nixDone = done
			t.nixTotal = total
			return
		}
	}
	if m := nixPathRE.FindStringSubmatch(trimmed); m != nil {
		t.nixDone++
		t.nixActive = shortNixStoreName(m[1])
		return
	}

	// 7. Cargo / JS test files.
	if m := cargoCompileRE.FindStringSubmatch(trimmed); m != nil {
		t.genericDone++
		t.genericActive = "Compiling " + clipDetail(m[1], 60)
		return
	}
	if m := jsTestFileRE.FindStringSubmatch(trimmed); m != nil {
		t.genericDone++
		t.genericActive = clipDetail(m[1], 64)
		return
	}
}

func (t *liveCommandTracker) summaryLocked() (label string, done, total int, detail string) {
	switch {
	case t.goTotal > 0 || t.goDone > 0:
		if t.goTotal > 0 {
			label = fmt.Sprintf("%d / %d Go pkgs", t.goDone, t.goTotal)
		} else {
			label = fmt.Sprintf("%d Go pkgs", t.goDone)
		}
		if len(t.goRemaining) > 0 {
			shown := t.goRemaining
			if len(shown) > 2 {
				shown = shown[:2]
			}
			detail = "In flight: " + strings.Join(shown, " · ")
		} else if t.goActiveTest != "" {
			detail = "Running " + t.goActiveTest
		}
		return label, t.goDone, t.goTotal, detail

	case t.swiftTestsDone > 0:
		label = fmt.Sprintf("%d Swift tests", t.swiftTestsDone)
		if t.swiftLastTest != "" {
			detail = t.swiftLastTest
		}
		return label, t.swiftTestsDone, 0, detail

	case t.swiftBuildTotal > 0:
		label = fmt.Sprintf("%d / %d Swift build", t.swiftBuildDone, t.swiftBuildTotal)
		return label, t.swiftBuildDone, t.swiftBuildTotal, t.swiftBuildAction

	case t.xcodeSteps > 0:
		label = fmt.Sprintf("%d iOS build steps", t.xcodeSteps)
		if t.xcodeLastTarget != "" {
			detail = "Compiling " + t.xcodeLastTarget
		}
		return label, t.xcodeSteps, 0, detail

	case t.nixTotal > 0 || t.nixDone > 0:
		if t.nixTotal > 0 {
			label = fmt.Sprintf("%d / %d Nix paths", t.nixDone, t.nixTotal)
		} else {
			label = fmt.Sprintf("%d Nix paths", t.nixDone)
		}
		return label, t.nixDone, t.nixTotal, t.nixActive

	case t.genericTotal > 0 || t.genericDone > 0:
		if t.genericTotal > 0 {
			label = fmt.Sprintf("%d / %d steps", t.genericDone, t.genericTotal)
		} else {
			label = fmt.Sprintf("%d completed", t.genericDone)
		}
		return label, t.genericDone, t.genericTotal, t.genericActive

	default:
		if t.goActiveTest != "" {
			return "", 0, 0, "Running " + t.goActiveTest
		}
		return "", 0, 0, ""
	}
}

func (t *liveCommandTracker) removeGoRemainingLocked(short string) {
	if short == "" || len(t.goRemaining) == 0 {
		return
	}
	for i, p := range t.goRemaining {
		if p == short || strings.HasSuffix(short, "/"+p) || strings.HasSuffix(p, "/"+short) {
			t.goRemaining = append(t.goRemaining[:i], t.goRemaining[i+1:]...)
			return
		}
	}
}

func shortGoPkg(raw string) string {
	p := strings.TrimSpace(raw)
	p = strings.TrimPrefix(p, "./")
	if idx := strings.Index(p, "/internal/"); idx >= 0 {
		return p[idx+1:]
	}
	if idx := strings.Index(p, "/cmd/"); idx >= 0 {
		return p[idx+1:]
	}
	if idx := strings.Index(p, "/migrations"); idx >= 0 {
		return p[idx+1:]
	}
	parts := strings.Split(p, "/")
	if len(parts) >= 3 && strings.Contains(parts[0], ".") {
		return strings.Join(parts[len(parts)-2:], "/")
	}
	return p
}

func shortNixStoreName(storePath string) string {
	base := path.Base(storePath)
	// Strip the 32-char Nix store hash prefix `<hash>-<name>`.
	if len(base) > 33 && base[32] == '-' {
		return base[33:]
	}
	return base
}

func clipDetail(s string, maxRunes int) string {
	s = strings.Join(strings.Fields(s), " ")
	r := []rune(s)
	if len(r) <= maxRunes {
		return s
	}
	return string(r[:maxRunes-1]) + "…"
}

func clipTailLines(lines []string, maxLines, maxBytes int) []string {
	if maxLines <= 0 || len(lines) == 0 {
		return nil
	}
	start := 0
	if len(lines) > maxLines {
		start = len(lines) - maxLines
	}
	slice := lines[start:]
	// Keep the newest lines that fit within maxBytes.
	used := 0
	keepFrom := len(slice)
	for i := len(slice) - 1; i >= 0; i-- {
		cost := len(slice[i]) + 1
		if used+cost > maxBytes && keepFrom < len(slice) {
			break
		}
		used += cost
		keepFrom = i
	}
	out := make([]string, len(slice)-keepFrom)
	copy(out, slice[keepFrom:])
	return out
}
