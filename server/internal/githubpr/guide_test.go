package githubpr

import (
	"strings"
	"testing"
	"time"
)

func patch(newStart int, lines ...string) string {
	return "@@ -1,3 +" + itoa(newStart) + ",3 @@\n" + strings.Join(lines, "\n")
}

func itoa(n int) string {
	digits := ""
	for ; n > 0; n /= 10 {
		digits = string(rune('0'+n%10)) + digits
	}
	if digits == "" {
		return "0"
	}
	return digits
}

func stopFor(t *testing.T, g ReviewGuide, path string) GuideStop {
	t.Helper()
	for _, s := range g.Stops {
		if s.Path == path {
			return s
		}
	}
	t.Fatalf("no stop for %s in %+v", path, g.Stops)
	return GuideStop{}
}

func fileFor(t *testing.T, g ReviewGuide, path string) GuideFile {
	t.Helper()
	for _, f := range g.Files {
		if f.Path == path {
			return f
		}
	}
	t.Fatalf("no file %s", path)
	return GuideFile{}
}

func hasReason(s GuideStop, want string) bool {
	for _, r := range s.Reasons {
		if strings.Contains(r, want) {
			return true
		}
	}
	return false
}

// The point of the guide: the reviewer reads the migration and the untested
// auth change before the README, whatever order GitHub lists the files in.
func TestGuideOrdersRiskiestHunksFirst(t *testing.T) {
	detail := PRDetail{HeadSHA: "abc", Files: []PRFile{
		{Filename: "README.md", Status: "modified", Patch: patch(1, "+More words.")},
		{Filename: "go.sum", Status: "modified", Patch: patch(1, "+example.test/mod v1.0.0 h1:abc")},
		{Filename: "server/internal/widgets/format.go", Status: "modified", Patch: patch(10, "+func Title(s string) string { return s }")},
		{Filename: "server/internal/widgets/format_test.go", Status: "modified", Patch: patch(5, "+func TestTitle(t *testing.T) {}")},
		{Filename: "server/internal/auth/session.go", Status: "modified", Patch: patch(40, "-\tif err != nil {", "-\t\treturn err", "-\t}", "+\tgo func() { refresh(tok) }()")},
		{Filename: "server/migrations/00300_drop_legacy.sql", Status: "added", Patch: patch(1, "+ALTER TABLE users DROP COLUMN legacy_role;")},
	}}
	g := BuildReviewGuide(detail, nil, nil)

	var order []string
	for _, s := range g.Stops {
		order = append(order, s.Path)
	}
	want := []string{
		"server/internal/auth/session.go",
		"server/migrations/00300_drop_legacy.sql",
		"server/internal/widgets/format.go",
		"server/internal/widgets/format_test.go",
		"README.md",
	}
	if strings.Join(order, ",") != strings.Join(want, ",") {
		t.Fatalf("stop order\n got %v\nwant %v", order, want)
	}

	auth := stopFor(t, g, "server/internal/auth/session.go")
	if auth.Level != GuideRiskHigh {
		t.Fatalf("untested auth change with removed error handling is %s (%d), want high", auth.Level, auth.Risk)
	}
	for _, reason := range []string{"auth, secrets", "Concurrency", "Removes error handling", "No test changed"} {
		if !hasReason(auth, reason) {
			t.Errorf("auth stop reasons %q lack %q", auth.Reasons, reason)
		}
	}
	if auth.Line != 40 {
		t.Errorf("auth stop points at line %d, want the added line 40", auth.Line)
	}
	if migration := stopFor(t, g, "server/migrations/00300_drop_legacy.sql"); !hasReason(migration, "schema-changing SQL") {
		t.Errorf("migration reasons %q don't name the schema change", migration.Reasons)
	}
	if docs := stopFor(t, g, "README.md"); docs.Level != GuideRiskLow || docs.Risk != 0 {
		t.Errorf("a README edit is %s (%d), want low and 0", docs.Level, docs.Risk)
	}

	lock := fileFor(t, g, "go.sum")
	if lock.Category != GuideCategoryMechanical || lock.MechanicalReason != "Lockfile" || lock.Stops != 0 {
		t.Fatalf("go.sum = %+v, want a mechanical lockfile with no stops", lock)
	}
	if g.Summary.Mechanical != 1 || g.Summary.Stops != 5 || g.Summary.HighRiskStops < 1 {
		t.Fatalf("summary %+v", g.Summary)
	}
}

func TestGuideShowsTheTestThatCoversAHunk(t *testing.T) {
	detail := PRDetail{Files: []PRFile{
		{Filename: "macos/Sources/VesperCore/Native/PRWorkbenchLogic.swift", Status: "modified", Patch: patch(3, "+let a = 1")},
		{Filename: "macos/Tests/VesperCoreTests/PRWorkbenchLogicTests.swift", Status: "modified", Patch: patch(3, "+@Test func a() {}")},
		{Filename: "server/internal/widgets/orphan.go", Status: "modified", Patch: patch(3, "+var x = 1")},
	}}
	g := BuildReviewGuide(detail, nil, nil)

	covered := stopFor(t, g, "macos/Sources/VesperCore/Native/PRWorkbenchLogic.swift")
	if len(covered.Evidence) != 1 || covered.Evidence[0].Kind != "test" ||
		covered.Evidence[0].Path != "macos/Tests/VesperCoreTests/PRWorkbenchLogicTests.swift" {
		t.Fatalf("evidence %+v, want the Swift test that shares the file's name", covered.Evidence)
	}
	if hasReason(covered, "No test changed") {
		t.Fatalf("a hunk with a changed test was marked untested: %q", covered.Reasons)
	}

	orphan := stopFor(t, g, "server/internal/widgets/orphan.go")
	if len(orphan.Evidence) != 1 || orphan.Evidence[0].Kind != "no_test" {
		t.Fatalf("evidence %+v, want a no_test marker", orphan.Evidence)
	}
	if orphan.Risk <= covered.Risk {
		t.Fatalf("an untested change (%d) should outrank the same change with a test (%d)", orphan.Risk, covered.Risk)
	}
}

// A viewed mark holds only while the file's diff is the one that was viewed,
// so a re-review after a push shows exactly what moved.
func TestGuideViewedMarkSurvivesAPushOnlyForUnchangedFiles(t *testing.T) {
	before := PRDetail{Files: []PRFile{
		{Filename: "a.go", Status: "modified", Patch: patch(1, "+a := 1")},
		{Filename: "b.go", Status: "modified", Patch: patch(1, "+b := 1")},
		{Filename: "c.go", Status: "modified", Patch: patch(1, "+c := 1")},
	}}
	viewedAt := time.Date(2026, 12, 5, 9, 0, 0, 0, time.UTC)
	views := map[string]FileView{}
	for _, f := range before.Files[:2] {
		views[f.Filename] = FileView{Path: f.Filename, PatchHash: PatchHash(f), ViewedAt: viewedAt}
	}

	after := before
	after.Files = append([]PRFile{}, before.Files...)
	after.Files[1].Patch = patch(1, "+b := 2")
	g := BuildReviewGuide(after, nil, views)

	for path, want := range map[string]string{"a.go": GuideViewViewed, "b.go": GuideViewChanged, "c.go": GuideViewUnviewed} {
		if got := fileFor(t, g, path).View; got != want {
			t.Errorf("%s is %q after the push, want %q", path, got, want)
		}
	}
	if g.Summary.Viewed != 1 || g.Summary.ChangedSinceViewed != 1 {
		t.Fatalf("summary %+v, want 1 viewed and 1 changed since viewed", g.Summary)
	}
	if at := fileFor(t, g, "b.go").ViewedAt; at == nil || !at.Equal(viewedAt) {
		t.Fatalf("a changed file should still say when it was viewed, got %v", at)
	}
}

func TestGuideSetsAsideChangesThatNeedNoReading(t *testing.T) {
	detail := PRDetail{Files: []PRFile{
		{Filename: "web/src/list.ts", Status: "modified", Patch: patch(1, "-const a = [1,2,3]", "+const a = [1, 2, 3]")},
		{Filename: "server/internal/old/name.go", PreviousFilename: "server/internal/new/name.go", Status: "renamed"},
		{Filename: "macos/Sources/VesperCore/API/Generated/Models.swift", Status: "modified", Patch: patch(1, "+struct A {}")},
		{Filename: "server/internal/api/api.go", Status: "added", Patch: patch(1, "+// Code generated by oapi-codegen. DO NOT EDIT.", "+package api")},
		{Filename: "docs/images/board.png", Status: "modified"},
		{Filename: "web/src/real.ts", Status: "modified", Patch: patch(1, "-const a = 1", "+const a = 2")},
	}}
	g := BuildReviewGuide(detail, nil, nil)

	for path, reason := range map[string]string{
		"web/src/list.ts":                                     "Formatting only",
		"server/internal/old/name.go":                         "Renamed without changes",
		"macos/Sources/VesperCore/API/Generated/Models.swift": "Generated code",
		"server/internal/api/api.go":                          "Generated code",
		"docs/images/board.png":                               "Binary file",
	} {
		f := fileFor(t, g, path)
		if f.Category != GuideCategoryMechanical || f.MechanicalReason != reason {
			t.Errorf("%s = %s %q, want mechanical %q", path, f.Category, f.MechanicalReason, reason)
		}
	}
	if len(g.Stops) != 1 || g.Stops[0].Path != "web/src/real.ts" {
		t.Fatalf("stops %+v, want only the real change", g.Stops)
	}
}

func TestGuideRaisesHunksThatReviewAlreadyFlagged(t *testing.T) {
	file := PRFile{Filename: "server/internal/widgets/a.go", Status: "modified",
		Patch: "@@ -1,2 +10,2 @@\n+first := 1\n@@ -50,2 +60,2 @@\n+second := 2"}
	detail := PRDetail{Files: []PRFile{file}, Threads: []PRReviewThreadItem{
		{Path: file.Filename, Line: 60},
		{Path: file.Filename, Line: 60, Resolved: true},
	}}
	comments := []PRReviewCommentRecord{
		{Path: file.Filename, Line: 60, Severity: "blocker", Status: "suggested"},
		{Path: file.Filename, Line: 60, Severity: "warning", Status: "dismissed"},
		{Path: "other.go", Line: 60, Severity: "blocker", Status: "suggested"},
	}
	g := BuildReviewGuide(detail, comments, nil)

	if len(g.Stops) != 2 || g.Stops[0].Line != 60 {
		t.Fatalf("stops %+v, want the flagged hunk (line 60) first", g.Stops)
	}
	flagged, quiet := g.Stops[0], g.Stops[1]
	if !hasReason(flagged, "1 review finding (worst: blocker)") || !hasReason(flagged, "Open review thread") {
		t.Fatalf("flagged reasons %q", flagged.Reasons)
	}
	if hasReason(quiet, "review") {
		t.Fatalf("a finding on another hunk leaked onto this one: %q", quiet.Reasons)
	}
}

func TestGuideSummarizesChecks(t *testing.T) {
	g := BuildReviewGuide(PRDetail{CheckRuns: []PRCheckRun{
		{Name: "test-server", Status: "completed", Conclusion: "failure"},
		{Name: "test-web", Status: "completed", Conclusion: "success"},
		{Name: "lint", Status: "in_progress"},
	}}, nil, nil)
	if strings.Join(g.Summary.FailingChecks, ",") != "test-server" || g.Summary.PassingChecks != 1 || g.Summary.PendingChecks != 1 {
		t.Fatalf("summary %+v", g.Summary)
	}
}

func TestPathSignalsMatchWholeWords(t *testing.T) {
	risky := []string{"server/internal/auth/login.go", "macos/Sources/Vesper/AuthService.swift", "server/migrations/00012_auth_tokens.sql", "macos/Vesper.entitlements"}
	plain := []string{"docs/authors.md", "web/src/tokens.css", "macos/Sources/VesperCore/ThemeTokens.swift", "server/internal/sessionize/a.go"}
	matches := func(p string) bool { return pathSignals[1].re.MatchString(pathWords(p)) }
	for _, p := range risky {
		if !matches(p) {
			t.Errorf("%s should read as auth or secrets", p)
		}
	}
	for _, p := range plain {
		if matches(p) {
			t.Errorf("%s shouldn't read as auth or secrets", p)
		}
	}
}

func TestPatchHashFollowsTheDiff(t *testing.T) {
	a := PRFile{Filename: "a.go", Status: "modified", Patch: patch(1, "+x")}
	b := a
	b.Patch = patch(1, "+y")
	if PatchHash(a) == PatchHash(b) {
		t.Fatal("different patches share a hash")
	}
	if PatchHash(a) != PatchHash(PRFile{Filename: "a.go", Status: "modified", Patch: patch(1, "+x")}) {
		t.Fatal("the same patch hashes differently")
	}
	binary := PRFile{Filename: "a.png", Status: "modified", BlobURL: "https://github.test/o/r/blob/sha1/a.png"}
	pushed := binary
	pushed.BlobURL = "https://github.test/o/r/blob/sha2/a.png"
	if PatchHash(binary) == PatchHash(pushed) {
		t.Fatal("a file with no patch must read as changed after a push")
	}
}
