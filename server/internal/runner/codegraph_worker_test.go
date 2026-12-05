package runner

import (
	"context"
	"os"
	"os/exec"
	"path/filepath"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/codegraph"
)

// execFallbackBackend wraps *Fake without exposing the *Fake concrete type so
// resolveCodeGraphIndex exercises the sandboxed execIn (MicroVM) code path.
type execFallbackBackend struct {
	Backend
}

func initCodeGraphTestRepo(t *testing.T, dir string, files map[string]string) {
	t.Helper()
	if err := os.MkdirAll(dir, 0o755); err != nil {
		t.Fatal(err)
	}
	runGit := func(args ...string) {
		t.Helper()
		cmd := exec.Command("git", append([]string{"-C", dir}, args...)...)
		if out, err := cmd.CombinedOutput(); err != nil {
			t.Fatalf("git %v: %v\n%s", args, err, string(out))
		}
	}
	runGit("init", "-q", "-b", "main")
	runGit("config", "user.name", "Test")
	runGit("config", "user.email", "test@example.com")
	for rel, content := range files {
		full := filepath.Join(dir, filepath.FromSlash(rel))
		if err := os.MkdirAll(filepath.Dir(full), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(full, []byte(content), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	runGit("add", "-A")
	runGit("commit", "-q", "-m", "initial commit")
}

func TestCodeGraphWorkerDirtyColdStartCachesCleanHead(t *testing.T) {
	t.Parallel()
	for _, tc := range []struct {
		name     string
		fallback bool
	}{
		{name: "fake-local", fallback: false},
		{name: "sandbox-exec", fallback: true},
	} {
		t.Run(tc.name, func(t *testing.T) {
			fake := &Fake{Dir: t.TempDir()}
			ws := "cg-run"
			root := fake.WorkspaceDir(ws)
			origA := "package demo\n\nfunc CleanOriginal() {}\n"
			origDel := "package demo\n\nfunc WillBeDeleted() {}\n"
			initCodeGraphTestRepo(t, root, map[string]string{
				"a.go":   origA,
				"del.go": origDel,
			})

			// Dirty the working tree BEFORE the first (cold) codegraph query:
			// modify a.go, delete del.go, and add untracked b.go.
			if err := os.WriteFile(filepath.Join(root, "a.go"), []byte("package demo\n\nfunc DirtyEdited() {}\n"), 0o644); err != nil {
				t.Fatal(err)
			}
			if err := os.Remove(filepath.Join(root, "del.go")); err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(filepath.Join(root, "b.go"), []byte("package demo\n\nfunc UntrackedNew() {}\n"), 0o644); err != nil {
				t.Fatal(err)
			}

			var backend Backend = fake
			if tc.fallback {
				backend = &execFallbackBackend{Backend: fake}
			}
			r := &Runner{Backend: backend}
			ctx := context.Background()

			// 1. Cold query on dirty tree: must see dirty edits + untracked file,
			// omit deleted file, report DirtyFiles=3, and cache the clean HEAD base.
			idx1, hit1, err := r.resolveCodeGraphIndex(ctx, ws, "", nil)
			if err != nil {
				t.Fatalf("cold dirty query: %v", err)
			}
			if hit1 {
				t.Fatalf("expected cold miss on first query")
			}
			if idx1.DirtyFiles != 3 {
				t.Errorf("idx1.DirtyFiles = %d, want 3", idx1.DirtyFiles)
			}
			assertHasDef := func(idx *codegraph.Index, sym string, want int) {
				t.Helper()
				if got := len(idx.QueryDefinition(codegraph.DefinitionQuery{Symbol: sym}).Definitions); got != want {
					t.Errorf("symbol %q definitions = %d, want %d", sym, got, want)
				}
			}
			assertHasDef(idx1, "DirtyEdited", 1)
			assertHasDef(idx1, "UntrackedNew", 1)
			assertHasDef(idx1, "CleanOriginal", 0)
			assertHasDef(idx1, "WillBeDeleted", 0)

			// 2. Second query while still dirty: must hit the clean HEAD cache and
			// apply the live overlay.
			idx2, hit2, err := r.resolveCodeGraphIndex(ctx, ws, "", nil)
			if err != nil {
				t.Fatalf("warm dirty query: %v", err)
			}
			if !hit2 {
				t.Fatalf("expected warm cache hit on second dirty query")
			}
			if idx2.DirtyFiles != 3 {
				t.Errorf("idx2.DirtyFiles = %d, want 3", idx2.DirtyFiles)
			}
			assertHasDef(idx2, "DirtyEdited", 1)
			assertHasDef(idx2, "UntrackedNew", 1)
			assertHasDef(idx2, "CleanOriginal", 0)
			assertHasDef(idx2, "WillBeDeleted", 0)

			// 3. Revert working tree back to clean HEAD: must hit cache and return
			// exact clean HEAD symbols with zero leaked dirty/untracked symbols.
			if err := os.WriteFile(filepath.Join(root, "a.go"), []byte(origA), 0o644); err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(filepath.Join(root, "del.go"), []byte(origDel), 0o644); err != nil {
				t.Fatal(err)
			}
			if err := os.Remove(filepath.Join(root, "b.go")); err != nil {
				t.Fatal(err)
			}

			idx3, hit3, err := r.resolveCodeGraphIndex(ctx, ws, "", nil)
			if err != nil {
				t.Fatalf("warm clean query after revert: %v", err)
			}
			if !hit3 {
				t.Fatalf("expected warm cache hit after reverting to HEAD")
			}
			if idx3.DirtyFiles != 0 {
				t.Errorf("idx3.DirtyFiles = %d, want 0", idx3.DirtyFiles)
			}
			assertHasDef(idx3, "CleanOriginal", 1)
			assertHasDef(idx3, "WillBeDeleted", 1)
			assertHasDef(idx3, "DirtyEdited", 0)
			assertHasDef(idx3, "UntrackedNew", 0)
		})
	}
}

func TestResolveCodeGraphWithFetchersReadHeadFallbackAndNonCodeDirty(t *testing.T) {
	t.Parallel()
	ctx := context.Background()
	cache := codegraph.NewCache(4)

	// 1. If readHead fails on a dirty cold miss, return the dirty working-tree
	// index uncached (never poisoning repoKey@commit).
	idxDirty, hit, err := resolveCodeGraphWithFetchers(ctx, cache, "r1:", "sha-1", []string{"a.go"}, nil, codeGraphFetchers{
		readAll: func(context.Context) ([]codegraph.FileEntry, error) {
			return []codegraph.FileEntry{{Path: "a.go", Content: []byte("package p\nfunc DirtyOnly() {}\n")}}, nil
		},
		readHead: func(context.Context, string, []string) ([]codegraph.FileEntry, error) {
			return nil, os.ErrPermission
		},
	})
	if err != nil {
		t.Fatalf("fallback dirty query: %v", err)
	}
	if hit || idxDirty.DirtyFiles != 1 {
		t.Fatalf("got hit=%v dirty=%d, want hit=false dirty=1", hit, idxDirty.DirtyFiles)
	}
	if _, cached := cache.Get(codegraph.CacheKey("r1:", "sha-1")); cached {
		t.Fatalf("dirty cold build poisoned cache after readHead failure")
	}

	// 2. Non-code dirty files (e.g. README.md) must not block clean-base caching
	// or inflate DirtyFiles.
	idxClean, hit, err := resolveCodeGraphWithFetchers(ctx, cache, "r1:", "sha-1", []string{"README.md"}, []string{"NOTES.md"}, codeGraphFetchers{
		readAll: func(context.Context) ([]codegraph.FileEntry, error) {
			return []codegraph.FileEntry{{Path: "a.go", Content: []byte("package p\nfunc Clean() {}\n")}}, nil
		},
		readHead: func(context.Context, string, []string) ([]codegraph.FileEntry, error) {
			t.Fatalf("readHead should not be called when only non-code files are dirty")
			return nil, nil
		},
	})
	if err != nil {
		t.Fatalf("non-code dirty query: %v", err)
	}
	if hit || idxClean.DirtyFiles != 0 {
		t.Fatalf("got hit=%v dirty=%d, want hit=false dirty=0", hit, idxClean.DirtyFiles)
	}
	if _, cached := cache.Get(codegraph.CacheKey("r1:", "sha-1")); !cached {
		t.Fatalf("expected clean base to be cached when only non-code files are dirty")
	}
}

type countingExecBackend struct {
	Backend
	starts int
}

func (b *countingExecBackend) Start(ctx context.Context, ws string, spec ExecSpec) (Process, error) {
	b.starts++
	return b.Backend.Start(ctx, ws, spec)
}

func TestCodeGraphWorkerGrepBothBackends(t *testing.T) {
	t.Parallel()
	for _, tc := range []struct {
		name     string
		fallback bool
	}{
		{name: "fake-local", fallback: false},
		{name: "sandbox-exec", fallback: true},
	} {
		t.Run(tc.name, func(t *testing.T) {
			fake := &Fake{Dir: t.TempDir()}
			ws := "cg-grep"
			root := fake.WorkspaceDir(ws)
			initCodeGraphTestRepo(t, root, map[string]string{
				"server/auth/cookie.go": `package auth

type SessionStore struct{}

func (s *SessionStore) RevokeCookie(id string) string {
	return "err_cookie_revoked:" + id
}
`,
				"server/auth/cookie_test.go": `package auth

func TestRevokeCookie() string {
	return "err_cookie_revoked:test"
}
`,
				"server/migrations/001.sql": "-- err_cookie_revoked audit log\nCREATE TABLE audit (msg text);\n",
			})

			var backend Backend = fake
			var counter *countingExecBackend
			if tc.fallback {
				counter = &countingExecBackend{Backend: fake}
				backend = counter
			}
			r := &Runner{Backend: backend}
			ctx := context.Background()

			// Warm the commit index first so we can verify warm-cache grep makes only 1 guest exec.
			if _, _, err := r.resolveCodeGraphIndex(ctx, ws, "", nil); err != nil {
				t.Fatalf("warm index: %v", err)
			}
			if counter != nil {
				counter.starts = 0
			}

			res, err := r.runCodeGraphGrep(ctx, ws, "", codegraph.GrepQuery{
				Pattern: "err_cookie_revoked",
				Literal: true,
			}, nil)
			if err != nil {
				t.Fatalf("runCodeGraphGrep: %v", err)
			}
			if counter != nil && counter.starts != 1 {
				t.Fatalf("warm sandboxed code_grep ran %d guest execs, want 1", counter.starts)
			}
			if res.Total != 3 || len(res.Groups) != 3 {
				t.Fatalf("unexpected grep result: %+v", res)
			}
			// Order: code -> config (.sql) -> test.
			g0 := res.Groups[0]
			if g0.File != "server/auth/cookie.go" || g0.Category != codegraph.FileCategoryCode {
				t.Fatalf("group[0] = %+v, want prod code file first", g0)
			}
			if g0.Enclosing == nil || g0.Enclosing.Container != "SessionStore" || g0.Enclosing.Name != "RevokeCookie" {
				t.Fatalf("group[0].Enclosing = %+v, want SessionStore.RevokeCookie", g0.Enclosing)
			}
			if res.Groups[1].File != "server/migrations/001.sql" || res.Groups[1].Category != codegraph.FileCategoryConfig || res.Groups[1].Enclosing != nil {
				t.Fatalf("group[1] = %+v, want SQL migration with nil enclosing", res.Groups[1])
			}
			if res.Groups[2].File != "server/auth/cookie_test.go" || res.Groups[2].Category != codegraph.FileCategoryTest {
				t.Fatalf("group[2] = %+v, want test file ranked last", res.Groups[2])
			}

			// Glob filter "*.sql" returns only the migration.
			sqlRes, err := r.runCodeGraphGrep(ctx, ws, "", codegraph.GrepQuery{
				Pattern: "err_cookie_revoked",
				Glob:    "*.sql",
			}, nil)
			if err != nil {
				t.Fatalf("sql glob grep: %v", err)
			}
			if len(sqlRes.Groups) != 1 || sqlRes.Groups[0].File != "server/migrations/001.sql" {
				t.Fatalf("sql glob groups = %+v", sqlRes.Groups)
			}

			// Invalid regex surfaces an error instead of empty results.
			if _, err := r.runCodeGraphGrep(ctx, ws, "", codegraph.GrepQuery{
				Pattern: "[unclosed",
			}, nil); err == nil {
				t.Fatalf("expected error for invalid regex")
			}
		})
	}
}
