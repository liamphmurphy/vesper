package codegraph

import (
	"os"
	"path/filepath"
	"testing"
)

func TestEnclosingSymbolGoSwiftTS(t *testing.T) {
	idx := BuildFromFiles("abc123", []FileEntry{
		{
			Path: "server/auth/service.go",
			Content: []byte(`package auth

type TokenStore struct {
	Secret string
}

func (s *TokenStore) Validate(tok string) bool {
	if tok == "" {
		return false
	}
	return tok == s.Secret
}

func ParseHeader(raw string) string {
	return raw
}
`),
		},
		{
			Path: "macos/AuthView.swift",
			Content: []byte(`struct AuthView {
    let title: String

    func submit() {
        validateToken()
    }
}
`),
		},
		{
			Path: "web/auth.ts",
			Content: []byte(`export class AuthClient {
  verify(token: string) {
    return token.length > 0
  }
}
`),
		},
	})

	// Inside Go struct body -> encloses as TokenStore struct.
	if sym := idx.EnclosingSymbol("server/auth/service.go", 4); sym == nil || sym.Name != "TokenStore" || sym.Kind != KindStruct {
		t.Fatalf("line 4 enclosing = %+v, want struct TokenStore", sym)
	}
	// Inside Go method body -> encloses as TokenStore.Validate method.
	if sym := idx.EnclosingSymbol("server/auth/service.go", 9); sym == nil || sym.Name != "Validate" || sym.Container != "TokenStore" || sym.Kind != KindMethod {
		t.Fatalf("line 9 enclosing = %+v, want method TokenStore.Validate", sym)
	}
	// Inside top-level Go func.
	if sym := idx.EnclosingSymbol("server/auth/service.go", 15); sym == nil || sym.Name != "ParseHeader" || sym.Kind != KindFunc {
		t.Fatalf("line 15 enclosing = %+v, want func ParseHeader", sym)
	}
	// Package line returns nil (package decl is not a useful enclosing scope).
	if sym := idx.EnclosingSymbol("server/auth/service.go", 1); sym != nil {
		t.Fatalf("line 1 enclosing = %+v, want nil", sym)
	}
	// Inside Swift method inside struct -> tighter method beats outer struct.
	if sym := idx.EnclosingSymbol("macos/AuthView.swift", 5); sym == nil || sym.Name != "submit" || sym.Container != "AuthView" {
		t.Fatalf("swift line 5 enclosing = %+v, want AuthView.submit", sym)
	}
	// Property inside Swift struct -> outer struct.
	if sym := idx.EnclosingSymbol("macos/AuthView.swift", 2); sym == nil || sym.Name != "AuthView" || sym.Kind != KindStruct {
		t.Fatalf("swift line 2 enclosing = %+v, want struct AuthView", sym)
	}
	// Inside TS class method -> tighter method beats outer class.
	if sym := idx.EnclosingSymbol("web/auth.ts", 3); sym == nil || sym.Name != "verify" || sym.Container != "AuthClient" {
		t.Fatalf("ts line 3 enclosing = %+v, want AuthClient.verify", sym)
	}
	// Non-indexed file returns nil cleanly.
	if sym := idx.EnclosingSymbol("server/migrations/001.sql", 10); sym != nil {
		t.Fatalf("sql enclosing = %+v, want nil", sym)
	}
}

func TestParseRipgrepJSON(t *testing.T) {
	raw := []byte(
		`{"type":"begin","data":{"path":{"text":"server/a.go"}}}` + "\n" +
			`{"type":"match","data":{"path":{"text":"./server/a.go"},"lines":{"text":"\treturn \"cookie_revoked\"\n"},"line_number":42,"submatches":[{"match":{"text":"cookie_revoked"},"start":9,"end":23}]}}` + "\n" +
			`{"type":"match","data":{"path":{"text":"server/b.sql"},"lines":{"text":"-- cookie_revoked\n"},"line_number":7,"submatches":[{"match":{"text":"cookie_revoked"},"start":3,"end":17}]}}` + "\n" +
			`{"type":"summary","data":{}}` + "\n",
	)
	hits, trunc := ParseRipgrepJSON(raw, 10)
	if trunc || len(hits) != 2 {
		t.Fatalf("hits=%+v trunc=%v, want 2 non-truncated hits", hits, trunc)
	}
	if hits[0].File != "server/a.go" || hits[0].Line != 42 || hits[0].Column != 10 {
		t.Fatalf("hit[0] = %+v, want server/a.go:42:10", hits[0])
	}
	if hits[1].File != "server/b.sql" || hits[1].Line != 7 || hits[1].Column != 4 {
		t.Fatalf("hit[1] = %+v, want server/b.sql:7:4", hits[1])
	}

	limited, trunc2 := ParseRipgrepJSON(raw, 1)
	if !trunc2 || len(limited) != 1 {
		t.Fatalf("limited=%+v trunc=%v, want 1 truncated hit", limited, trunc2)
	}
}

func TestEnrichGrepHitsRanksGroupsAndFilters(t *testing.T) {
	idx := BuildFromFiles("deadbeef", []FileEntry{
		{
			Path: "server/runner/worker.go",
			Content: []byte(`package runner

func RunJob() {
	log("err_timeout")
	retry("err_timeout")
}
`),
		},
		{
			Path: "server/runner/worker_test.go",
			Content: []byte(`package runner

func TestRunJob() {
	want("err_timeout")
}
`),
		},
	})

	rawHits := []RawGrepHit{
		{File: "server/api/api.gen.go", Line: 100, Text: `const ErrTimeout = "err_timeout"`},
		{File: "server/runner/worker_test.go", Line: 4, Text: `want("err_timeout")`},
		{File: "server/migrations/001.sql", Line: 12, Text: `CHECK (err = 'err_timeout')`},
		{File: "server/runner/worker.go", Line: 4, Column: 6, Text: `log("err_timeout")`},
		{File: "server/runner/worker.go", Line: 5, Column: 8, Text: `retry("err_timeout")`},
		// Duplicate line should be collapsed.
		{File: "server/runner/worker.go", Line: 5, Column: 8, Text: `retry("err_timeout")`},
	}

	res := EnrichGrepHits(idx, "rg", GrepQuery{Pattern: "err_timeout"}, rawHits, false)
	if res.Commit != "deadbeef" || res.Engine != "rg" || res.Total != 5 || res.FileCount != 4 {
		t.Fatalf("unexpected header: %+v", res)
	}
	if len(res.Groups) != 4 {
		t.Fatalf("got %d groups, want 4: %+v", len(res.Groups), res.Groups)
	}
	// Ranking order: code -> config (.sql) -> test -> generated.
	wantOrder := []struct {
		file string
		cat  string
	}{
		{"server/runner/worker.go", FileCategoryCode},
		{"server/migrations/001.sql", FileCategoryConfig},
		{"server/runner/worker_test.go", FileCategoryTest},
		{"server/api/api.gen.go", FileCategoryGenerated},
	}
	for i, w := range wantOrder {
		g := res.Groups[i]
		if g.File != w.file || g.Category != w.cat {
			t.Fatalf("group[%d] = (%s, %s), want (%s, %s)", i, g.File, g.Category, w.file, w.cat)
		}
	}
	// Both hits inside RunJob should be grouped together with enclosing symbol metadata.
	g0 := res.Groups[0]
	if g0.Enclosing == nil || g0.Enclosing.Name != "RunJob" || g0.Enclosing.Kind != KindFunc || len(g0.Matches) != 2 {
		t.Fatalf("group[0] = %+v, want RunJob with 2 grouped matches", g0)
	}

	// IncludeTests=false filters out *_test.go.
	noTests := false
	resNoTests := EnrichGrepHits(idx, "rg", GrepQuery{Pattern: "err_timeout", IncludeTests: &noTests}, rawHits, false)
	for _, g := range resNoTests.Groups {
		if g.Category == FileCategoryTest {
			t.Fatalf("unexpected test group when include_tests=false: %+v", g)
		}
	}

	// Glob filter "*.sql" matches only SQL migrations.
	resSQL := EnrichGrepHits(idx, "rg", GrepQuery{Pattern: "err_timeout", Glob: "*.sql"}, rawHits, false)
	if len(resSQL.Groups) != 1 || resSQL.Groups[0].File != "server/migrations/001.sql" {
		t.Fatalf("sql glob groups = %+v", resSQL.Groups)
	}
}

func TestScanDirGrepFallbackAndGlobs(t *testing.T) {
	dir := t.TempDir()
	mustWrite := func(rel string, body []byte) {
		t.Helper()
		full := filepath.Join(dir, filepath.FromSlash(rel))
		if err := os.MkdirAll(filepath.Dir(full), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(full, body, 0o644); err != nil {
			t.Fatal(err)
		}
	}
	mustWrite("server/a.go", []byte("package a\nfunc Foo() string { return \"needle.value\" }\n"))
	mustWrite("server/migrations/001.sql", []byte("SELECT 'NEEDLE.VALUE';\n"))
	mustWrite("vendor/skip.go", []byte("needle.value\n"))
	mustWrite("bin/blob.dat", []byte{0x00, 'n', 'e', 'e', 'd', 'l', 'e', '.', 'v', 'a', 'l', 'u', 'e'})

	// Literal + case-insensitive matches both Go and SQL, skips vendor and binary.
	hits, trunc, err := ScanDirGrep(dir, GrepQuery{
		Pattern:         "needle.value",
		Literal:         true,
		CaseInsensitive: true,
	}, 100)
	if err != nil || trunc {
		t.Fatalf("ScanDirGrep err=%v trunc=%v", err, trunc)
	}
	if len(hits) != 2 {
		t.Fatalf("got %d hits (%+v), want 2", len(hits), hits)
	}

	// Recursive glob "**/*/*.sql" or "**/*.sql".
	if !MatchGlob("server/migrations/001.sql", "**/*.sql") {
		t.Fatal("expected **/*.sql to match nested sql file")
	}
	if !MatchGlob("001.sql", "**/*.sql") {
		t.Fatal("expected **/*.sql to match root sql file")
	}
	if MatchGlob("server/a.go", "**/*.sql") {
		t.Fatal("did not expect **/*.sql to match .go file")
	}
}
