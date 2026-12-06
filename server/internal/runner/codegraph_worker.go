package runner

import (
	"bufio"
	"bytes"
	"context"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path"
	"path/filepath"
	"sort"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/codegraph"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

const (
	codeGraphWorkerPoll   = 20 * time.Millisecond
	codeGraphQueryTimeout = 25 * time.Second
)

func (r *Runner) codeGraphCache() *codegraph.Cache {
	r.codeGraphOnce.Do(func() {
		r.codeGraph = codegraph.NewCache(codegraph.DefaultCacheEntries)
	})
	return r.codeGraph
}

func (r *Runner) codeGraphVectors() *codegraph.VectorCache {
	r.codeGraphVecsOnce.Do(func() {
		r.codeGraphVecs = codegraph.NewVectorCache(0)
	})
	return r.codeGraphVecs
}

func (r *Runner) codeGraphEmbedder() codegraph.Embedder {
	if r.Semantic != nil && r.Semantic.Embedder != nil {
		return r.Semantic.Embedder
	}
	return codegraph.NewLocalCodeEmbedder()
}

// startCodeGraphWorker claims queued codegraph_queries for the running turn,
// resolves the commit-cached symbol index (with live dirty working-tree overlay),
// and writes structured results back to Postgres.
func (r *Runner) startCodeGraphWorker(ctx context.Context, c runCtx, env map[string]string, dir string) func() {
	if r.Pool == nil {
		return func() {}
	}
	wCtx, cancelAll := context.WithCancel(ctx)
	var wg sync.WaitGroup
	wg.Add(1)
	go func() {
		defer wg.Done()
		q := r.q()
		for {
			if wCtx.Err() != nil {
				return
			}
			job, err := q.ClaimNextCodeGraphQuery(wCtx, c.run.ID)
			if err != nil {
				if !errors.Is(err, pgx.ErrNoRows) && wCtx.Err() == nil {
					r.Log.Warn("claim codegraph query", "run", c.run.ID, "err", err)
				}
				if wCtx.Err() != nil {
					return
				}
				t := time.NewTimer(codeGraphWorkerPoll)
				select {
				case <-wCtx.Done():
					t.Stop()
					return
				case <-t.C:
				}
				continue
			}
			r.runCodeGraphQuery(wCtx, c, job, env, dir)
		}
	}()

	return func() {
		cancelAll()
		wg.Wait()
		cctx, cancel := context.WithTimeout(context.Background(), controlTimeout)
		defer cancel()
		if err := r.q().CancelPendingCodeGraphQueriesForRun(cctx, store.CancelPendingCodeGraphQueriesForRunParams{
			RunID: c.run.ID,
			Error: "parent turn ended",
		}); err != nil {
			r.Log.Warn("cancel pending codegraph queries", "run", c.run.ID, "err", err)
		}
	}
}

func (r *Runner) runCodeGraphQuery(ctx context.Context, c runCtx, job store.CodegraphQuery, env map[string]string, dir string) {
	qctx, qcancel := context.WithTimeout(ctx, codeGraphQueryTimeout)
	defer qcancel()

	// Finalize with a fresh timeout at write time: cold index builds or large
	// greps can exceed controlTimeout (3s), so an entry-scoped finCtx expires
	// before the DB write and leaves codegraph_queries stuck in 'running'.
	fail := func(err error) {
		finCtx, cancel := context.WithTimeout(context.Background(), controlTimeout)
		defer cancel()
		msg := err.Error()
		if ferr := r.q().FailCodeGraphQuery(finCtx, store.FailCodeGraphQueryParams{
			ID:    job.ID,
			Error: msg,
		}); ferr != nil {
			r.Log.Warn("fail codegraph query", "query", job.ID, "err", ferr)
		}
	}

	var out any
	switch job.Op {
	case "grep":
		var params codegraph.GrepQuery
		if len(job.Params) > 0 {
			if err := json.Unmarshal(job.Params, &params); err != nil {
				fail(fmt.Errorf("invalid grep params: %w", err))
				return
			}
		}
		res, err := r.runCodeGraphGrep(qctx, wsID(c.run), dir, params, env)
		if err != nil {
			fail(err)
			return
		}
		out = res
	case "symbols", "definition", "callers", "search":
		idx, cacheHit, err := r.resolveCodeGraphIndex(qctx, wsID(c.run), dir, env)
		if err != nil {
			fail(err)
			return
		}
		switch job.Op {
		case "symbols":
			var params codegraph.SymbolsQuery
			if len(job.Params) > 0 {
				if err := json.Unmarshal(job.Params, &params); err != nil {
					fail(fmt.Errorf("invalid symbols params: %w", err))
					return
				}
			}
			res := idx.QuerySymbols(params)
			res.CacheHit = cacheHit
			out = res
		case "definition":
			var params codegraph.DefinitionQuery
			if len(job.Params) > 0 {
				if err := json.Unmarshal(job.Params, &params); err != nil {
					fail(fmt.Errorf("invalid definition params: %w", err))
					return
				}
			}
			out = idx.QueryDefinition(params)
		case "callers":
			var params codegraph.CallersQuery
			if len(job.Params) > 0 {
				if err := json.Unmarshal(job.Params, &params); err != nil {
					fail(fmt.Errorf("invalid callers params: %w", err))
					return
				}
			}
			out = idx.QueryCallers(params)
		case "search":
			var params codegraph.SearchQuery
			if len(job.Params) > 0 {
				if err := json.Unmarshal(job.Params, &params); err != nil {
					fail(fmt.Errorf("invalid search params: %w", err))
					return
				}
			}
			res := idx.QuerySearch(qctx, params, r.codeGraphEmbedder(), r.codeGraphVectors())
			res.CacheHit = cacheHit
			out = res
		}
	default:
		fail(fmt.Errorf("unknown codegraph op %q", job.Op))
		return
	}

	raw, err := json.Marshal(out)
	if err != nil {
		fail(fmt.Errorf("marshal codegraph result: %w", err))
		return
	}
	finCtx, cancel := context.WithTimeout(context.Background(), controlTimeout)
	defer cancel()
	if err := r.q().CompleteCodeGraphQuery(finCtx, store.CompleteCodeGraphQueryParams{
		ID:     job.ID,
		Result: raw,
	}); err != nil {
		r.Log.Warn("complete codegraph query", "query", job.ID, "err", err)
	}
}

type codeGraphFetchers struct {
	readAll   func(ctx context.Context) ([]codegraph.FileEntry, error)
	readFiles func(ctx context.Context, paths []string) ([]codegraph.FileEntry, error)
	readHead  func(ctx context.Context, commit string, paths []string) ([]codegraph.FileEntry, error)
}

func (r *Runner) resolveCodeGraphIndex(ctx context.Context, ws, dir string, env map[string]string) (*codegraph.Index, bool, error) {
	repoKey := ws + ":" + dir
	cache := r.codeGraphCache()

	if fake, ok := r.Backend.(*Fake); ok {
		root := fake.WorkspaceDir(ws)
		if dir != "" {
			var err error
			if root, err = subDir(root, dir); err != nil {
				return nil, false, err
			}
		}
		commit, dirty, deleted := gitStateLocal(ctx, root)
		return resolveCodeGraphWithFetchers(ctx, cache, repoKey, commit, dirty, deleted, codeGraphFetchers{
			readAll: func(_ context.Context) ([]codegraph.FileEntry, error) {
				return codegraph.ReadDirFiles(root)
			},
			readFiles: func(_ context.Context, paths []string) ([]codegraph.FileEntry, error) {
				return readCodeGraphFilesLocal(root, paths), nil
			},
			readHead: func(ctx context.Context, commit string, paths []string) ([]codegraph.FileEntry, error) {
				return readCommitBlobsLocal(ctx, root, commit, paths)
			},
		})
	}

	// Universal fallback for sandboxed backends (e.g. MicroVM without host mount).
	statusScript := `git rev-parse HEAD 2>/dev/null || true
echo "===STATUS==="
git -c core.quotepath=false status --porcelain -uall 2>/dev/null || true
`
	out, _, err := r.execIn(ctx, ws, dir, "vesper-cg-status-"+uuid.NewString(), statusScript, env)
	if err != nil {
		return nil, false, fmt.Errorf("codegraph git status: %w", err)
	}
	commit, statusOut := parseCodeGraphStatusOutput(out)
	dirty, deleted := parseGitPorcelainPaths(statusOut)

	return resolveCodeGraphWithFetchers(ctx, cache, repoKey, commit, dirty, deleted, codeGraphFetchers{
		readAll: func(ctx context.Context) ([]codegraph.FileEntry, error) {
			return r.readAllCodeGraphFilesExec(ctx, ws, dir, env)
		},
		readFiles: func(ctx context.Context, paths []string) ([]codegraph.FileEntry, error) {
			return r.readCodeGraphFilesExec(ctx, ws, dir, paths, env)
		},
		readHead: func(ctx context.Context, commit string, paths []string) ([]codegraph.FileEntry, error) {
			return r.readCommitBlobsExec(ctx, ws, dir, commit, paths, env)
		},
	})
}

func resolveCodeGraphWithFetchers(ctx context.Context, cache *codegraph.Cache, repoKey, commit string, dirty, deleted []string, fetch codeGraphFetchers) (*codegraph.Index, bool, error) {
	supportedDirty := filterSupportedCodeGraphPaths(dirty)
	supportedDeleted := filterSupportedCodeGraphPaths(deleted)

	key := ""
	var base *codegraph.Index
	if commit != "" {
		key = codegraph.CacheKey(repoKey, commit)
		if cached, ok := cache.Get(key); ok {
			base = cached
		}
	}

	if base != nil {
		if len(supportedDirty) == 0 && len(supportedDeleted) == 0 {
			return base, true, nil
		}
		var dirtyEntries []codegraph.FileEntry
		if len(supportedDirty) > 0 {
			var err error
			dirtyEntries, err = fetch.readFiles(ctx, supportedDirty)
			if err != nil {
				return nil, true, err
			}
		}
		overlayDeleted := mergeMissingDirtyAsDeleted(supportedDirty, dirtyEntries, supportedDeleted)
		return base.Overlay(dirtyEntries, overlayDeleted), true, nil
	}

	diskEntries, err := fetch.readAll(ctx)
	if err != nil {
		return nil, false, err
	}

	if len(supportedDirty) == 0 && len(supportedDeleted) == 0 {
		base = codegraph.BuildFromFiles(commit, diskEntries)
		if key != "" {
			cache.Put(key, base)
		}
		return base, false, nil
	}

	// Working tree has dirty or deleted supported code files on a cold cache miss.
	// Reconstruct the clean HEAD base from disk minus changed files plus HEAD blobs
	// so the commit cache is never poisoned with uncommitted edits.
	changedPaths := unionSortedPaths(supportedDirty, supportedDeleted)
	changedSet := make(map[string]struct{}, len(changedPaths))
	for _, p := range changedPaths {
		changedSet[p] = struct{}{}
	}
	dirtySet := make(map[string]struct{}, len(supportedDirty))
	for _, p := range supportedDirty {
		dirtySet[p] = struct{}{}
	}

	if key != "" && fetch.readHead != nil {
		if headEntries, headErr := fetch.readHead(ctx, commit, changedPaths); headErr == nil {
			cleanEntries := make([]codegraph.FileEntry, 0, len(diskEntries)+len(headEntries))
			dirtyEntries := make([]codegraph.FileEntry, 0, len(supportedDirty))
			foundDirty := make(map[string]struct{}, len(supportedDirty))
			for _, e := range diskEntries {
				norm := normalizeCodeGraphPath(e.Path)
				if _, isDirty := dirtySet[norm]; isDirty {
					dirtyEntries = append(dirtyEntries, codegraph.FileEntry{Path: norm, Content: e.Content})
					foundDirty[norm] = struct{}{}
				}
				if _, changed := changedSet[norm]; !changed {
					cleanEntries = append(cleanEntries, codegraph.FileEntry{Path: norm, Content: e.Content})
				}
			}
			// If a dirty file was skipped during readAll (e.g. MaxFiles cap), read it explicitly.
			var missingDirty []string
			for _, p := range supportedDirty {
				if _, ok := foundDirty[p]; !ok {
					missingDirty = append(missingDirty, p)
				}
			}
			if len(missingDirty) > 0 && fetch.readFiles != nil {
				extra, rerr := fetch.readFiles(ctx, missingDirty)
				if rerr != nil {
					return nil, false, rerr
				}
				dirtyEntries = append(dirtyEntries, extra...)
			}

			cleanEntries = append(cleanEntries, headEntries...)
			base = codegraph.BuildFromFiles(commit, cleanEntries)
			cache.Put(key, base)
			overlayDeleted := mergeMissingDirtyAsDeleted(supportedDirty, dirtyEntries, supportedDeleted)
			return base.Overlay(dirtyEntries, overlayDeleted), false, nil
		}
	}

	// Without a clean HEAD base (no commit or git cat-file unavailable), return the
	// working-tree index uncached so we never poison the commit cache.
	wtIdx := codegraph.BuildFromFiles(commit, diskEntries)
	wtIdx.DirtyFiles = len(changedPaths)
	return wtIdx, false, nil
}

func normalizeCodeGraphPath(p string) string {
	p = strings.ReplaceAll(strings.TrimSpace(p), "\\", "/")
	if p == "" {
		return ""
	}
	cleaned := path.Clean(p)
	cleaned = strings.TrimPrefix(cleaned, "./")
	if cleaned == "." || cleaned == "/" || strings.HasPrefix(cleaned, "../") || cleaned == ".." {
		return ""
	}
	return cleaned
}

func filterSupportedCodeGraphPaths(paths []string) []string {
	if len(paths) == 0 {
		return nil
	}
	seen := make(map[string]struct{}, len(paths))
	out := make([]string, 0, len(paths))
	for _, raw := range paths {
		norm := normalizeCodeGraphPath(raw)
		if norm == "" || strings.ContainsAny(norm, "\r\n") || !codegraph.SupportedFile(norm) {
			continue
		}
		if _, exists := seen[norm]; exists {
			continue
		}
		seen[norm] = struct{}{}
		out = append(out, norm)
	}
	sort.Strings(out)
	return out
}

func unionSortedPaths(a, b []string) []string {
	seen := make(map[string]struct{}, len(a)+len(b))
	out := make([]string, 0, len(a)+len(b))
	for _, group := range [][]string{a, b} {
		for _, p := range group {
			if _, exists := seen[p]; exists {
				continue
			}
			seen[p] = struct{}{}
			out = append(out, p)
		}
	}
	sort.Strings(out)
	return out
}

func mergeMissingDirtyAsDeleted(supportedDirty []string, dirtyEntries []codegraph.FileEntry, supportedDeleted []string) []string {
	if len(supportedDirty) == 0 {
		return supportedDeleted
	}
	present := make(map[string]struct{}, len(dirtyEntries))
	for _, e := range dirtyEntries {
		present[normalizeCodeGraphPath(e.Path)] = struct{}{}
	}
	var extra []string
	for _, p := range supportedDirty {
		if _, ok := present[p]; !ok {
			extra = append(extra, p)
		}
	}
	if len(extra) == 0 {
		return supportedDeleted
	}
	return unionSortedPaths(supportedDeleted, extra)
}

func readCodeGraphFilesLocal(root string, paths []string) []codegraph.FileEntry {
	entries := make([]codegraph.FileEntry, 0, len(paths))
	for _, rel := range paths {
		full := filepath.Join(root, filepath.FromSlash(rel))
		info, err := os.Stat(full)
		if err != nil || info.IsDir() || info.Size() > codegraph.MaxFileSize {
			continue
		}
		data, err := os.ReadFile(full)
		if err != nil || len(data) > codegraph.MaxFileSize {
			continue
		}
		entries = append(entries, codegraph.FileEntry{Path: rel, Content: data})
	}
	return entries
}

func readCommitBlobsLocal(ctx context.Context, root, commit string, paths []string) ([]codegraph.FileEntry, error) {
	if len(paths) == 0 || commit == "" {
		return nil, nil
	}
	var stdinBuf bytes.Buffer
	for _, p := range paths {
		stdinBuf.WriteString(commit)
		stdinBuf.WriteByte(':')
		stdinBuf.WriteString(p)
		stdinBuf.WriteByte('\n')
	}
	cmd := exec.CommandContext(ctx, "git", "-C", root, "cat-file", "--batch")
	cmd.Stdin = bytes.NewReader(stdinBuf.Bytes())
	out, err := cmd.Output()
	if err != nil {
		return nil, fmt.Errorf("git cat-file --batch: %w", err)
	}
	return parseGitCatFileBatch(out, paths)
}

func parseGitCatFileBatch(raw []byte, paths []string) ([]codegraph.FileEntry, error) {
	br := bufio.NewReader(bytes.NewReader(raw))
	var entries []codegraph.FileEntry
	for _, rel := range paths {
		header, err := br.ReadString('\n')
		if err != nil {
			return nil, fmt.Errorf("cat-file header for %q: %w", rel, err)
		}
		header = strings.TrimRight(header, "\r\n")
		if strings.HasSuffix(header, " missing") || strings.HasSuffix(header, " ambiguous") || strings.HasSuffix(header, " invalid") {
			continue
		}
		fields := strings.Fields(header)
		if len(fields) != 3 {
			return nil, fmt.Errorf("unexpected cat-file header %q", header)
		}
		objType := fields[1]
		size, err := strconv.ParseInt(fields[2], 10, 64)
		if err != nil || size < 0 {
			return nil, fmt.Errorf("invalid cat-file size in %q", header)
		}
		if objType != "blob" || size > codegraph.MaxFileSize {
			if _, err := io.CopyN(io.Discard, br, size); err != nil {
				return nil, fmt.Errorf("skip cat-file body for %q: %w", rel, err)
			}
		} else {
			buf := make([]byte, size)
			if _, err := io.ReadFull(br, buf); err != nil {
				return nil, fmt.Errorf("read cat-file body for %q: %w", rel, err)
			}
			entries = append(entries, codegraph.FileEntry{Path: rel, Content: buf})
		}
		if _, err := br.ReadByte(); err != nil {
			return nil, fmt.Errorf("cat-file delimiter for %q: %w", rel, err)
		}
	}
	return entries, nil
}

func gitStateLocal(ctx context.Context, root string) (commit string, dirty, deleted []string) {
	cmd := exec.CommandContext(ctx, "git", "-C", root, "rev-parse", "HEAD")
	if b, err := cmd.Output(); err == nil {
		commit = strings.TrimSpace(string(b))
	}
	if commit == "" {
		return "", nil, nil
	}
	scmd := exec.CommandContext(ctx, "git", "-C", root, "-c", "core.quotepath=false", "status", "--porcelain", "-uall")
	if b, err := scmd.Output(); err == nil {
		dirty, deleted = parseGitPorcelainPaths(string(b))
	}
	return commit, dirty, deleted
}

func parseCodeGraphStatusOutput(out string) (commit, status string) {
	head, rest, found := strings.Cut(out, "===STATUS===\n")
	if !found {
		return strings.TrimSpace(out), ""
	}
	return strings.TrimSpace(head), rest
}

func parseGitPorcelainPaths(out string) (dirty, deleted []string) {
	for _, raw := range strings.Split(strings.TrimRight(out, "\n"), "\n") {
		if len(raw) < 4 {
			continue
		}
		x, y := raw[0], raw[1]
		body := raw[3:]
		if idx := strings.Index(body, " -> "); idx >= 0 {
			oldPath := strings.Trim(body[:idx], `"`)
			newPath := strings.Trim(body[idx+4:], `"`)
			if oldPath != "" && !strings.HasPrefix(oldPath, ".vesper-run/") && !strings.HasPrefix(oldPath, ".lazyagents/") {
				deleted = append(deleted, oldPath)
			}
			if newPath != "" && !strings.HasPrefix(newPath, ".vesper-run/") && !strings.HasPrefix(newPath, ".lazyagents/") {
				dirty = append(dirty, newPath)
			}
			continue
		}
		p := strings.Trim(body, `"`)
		if p == "" || strings.HasPrefix(p, ".vesper-run/") || strings.HasPrefix(p, ".lazyagents/") {
			continue
		}
		if x == 'D' || y == 'D' {
			deleted = append(deleted, p)
		} else {
			dirty = append(dirty, p)
		}
	}
	return dirty, deleted
}

func (r *Runner) readAllCodeGraphFilesExec(ctx context.Context, ws, dir string, env map[string]string) ([]codegraph.FileEntry, error) {
	script := fmt.Sprintf(`python3 - <<'PY'
import base64, os, sys
ignored = {"vendor", "node_modules", ".git", "dist", "build", ".build", ".vesper-run", ".lazyagents", "third_party", "target", "__pycache__", ".venv", ".gradle"}
exts = {".go", ".swift", ".ts", ".tsx", ".js", ".jsx", ".kt", ".kts", ".py", ".rs"}
max_size = %d
max_files = %d
count = 0
for root, dirs, files in os.walk("."):
    dirs[:] = [d for d in dirs if d not in ignored]
    for fn in files:
        if os.path.splitext(fn)[1].lower() not in exts:
            continue
        p = os.path.join(root, fn)
        rel = os.path.relpath(p, ".").replace("\\", "/")
        try:
            st = os.stat(p)
            if st.st_size > max_size:
                continue
            with open(p, "rb") as f:
                data = f.read(max_size + 1)
            if len(data) > max_size:
                continue
        except OSError:
            continue
        sys.stdout.write("FILE " + rel + "\n")
        sys.stdout.write(base64.b64encode(data).decode("ascii") + "\n")
        count += 1
        if count >= max_files:
            sys.exit(0)
PY
`, codegraph.MaxFileSize, codegraph.MaxFiles)
	out, code, err := r.execIn(ctx, ws, dir, "vesper-cg-all-"+uuid.NewString(), script, env)
	if err != nil {
		return nil, fmt.Errorf("codegraph read files: %w", err)
	}
	if code != 0 {
		return nil, fmt.Errorf("codegraph read files (exit %d): %s", code, lastLines(strings.TrimSpace(out), 6))
	}
	return parseFramedCodeGraphFiles(out), nil
}

func (r *Runner) readCodeGraphFilesExec(ctx context.Context, ws, dir string, paths []string, env map[string]string) ([]codegraph.FileEntry, error) {
	pathsJSON, _ := json.Marshal(paths)
	script := fmt.Sprintf(`python3 - <<'PY'
import base64, json, os, sys
max_size = %d
for rel in json.loads(%q):
    try:
        st = os.stat(rel)
        if not os.path.isfile(rel) or st.st_size > max_size:
            continue
        with open(rel, "rb") as f:
            data = f.read(max_size + 1)
        if len(data) > max_size:
            continue
    except OSError:
        continue
    sys.stdout.write("FILE " + rel + "\n")
    sys.stdout.write(base64.b64encode(data).decode("ascii") + "\n")
PY
`, codegraph.MaxFileSize, string(pathsJSON))
	out, code, err := r.execIn(ctx, ws, dir, "vesper-cg-dirty-"+uuid.NewString(), script, env)
	if err != nil {
		return nil, fmt.Errorf("codegraph read dirty files: %w", err)
	}
	if code != 0 {
		return nil, fmt.Errorf("codegraph read dirty files (exit %d): %s", code, lastLines(strings.TrimSpace(out), 6))
	}
	return parseFramedCodeGraphFiles(out), nil
}

func (r *Runner) readCommitBlobsExec(ctx context.Context, ws, dir, commit string, paths []string, env map[string]string) ([]codegraph.FileEntry, error) {
	if len(paths) == 0 || commit == "" {
		return nil, nil
	}
	reqJSON, _ := json.Marshal(struct {
		Commit string   `json:"commit"`
		Paths  []string `json:"paths"`
	}{Commit: commit, Paths: paths})
	script := fmt.Sprintf(`python3 - <<'PY'
import base64, io, json, subprocess, sys
req = json.loads(%q)
commit = req["commit"]
paths = req["paths"]
max_size = %d
payload = "".join(commit + ":" + p + "\n" for p in paths).encode("utf-8")
proc = subprocess.run(["git", "cat-file", "--batch"], input=payload, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
if proc.returncode != 0:
    sys.stderr.write(proc.stderr.decode("utf-8", "replace"))
    sys.exit(proc.returncode)
buf = io.BytesIO(proc.stdout)
for rel in paths:
    line = buf.readline()
    if not line:
        sys.exit(2)
    header = line.rstrip(b"\r\n").decode("utf-8", "replace")
    if header.endswith(" missing") or header.endswith(" ambiguous") or header.endswith(" invalid"):
        continue
    parts = header.split()
    if len(parts) != 3:
        sys.exit(3)
    obj_type, size = parts[1], int(parts[2])
    data = buf.read(size)
    if len(data) != size:
        sys.exit(4)
    buf.read(1)
    if obj_type != "blob" or size > max_size:
        continue
    sys.stdout.write("FILE " + rel + "\n")
    sys.stdout.write(base64.b64encode(data).decode("ascii") + "\n")
PY
`, string(reqJSON), codegraph.MaxFileSize)
	out, code, err := r.execIn(ctx, ws, dir, "vesper-cg-head-"+uuid.NewString(), script, env)
	if err != nil {
		return nil, fmt.Errorf("codegraph read commit blobs: %w", err)
	}
	if code != 0 {
		return nil, fmt.Errorf("codegraph read commit blobs (exit %d): %s", code, lastLines(strings.TrimSpace(out), 6))
	}
	return parseFramedCodeGraphFiles(out), nil
}

func parseFramedCodeGraphFiles(out string) []codegraph.FileEntry {
	lines := strings.Split(out, "\n")
	var entries []codegraph.FileEntry
	for i := 0; i+1 < len(lines); i++ {
		if !strings.HasPrefix(lines[i], "FILE ") {
			continue
		}
		rel := strings.TrimPrefix(lines[i], "FILE ")
		b64 := strings.TrimSpace(lines[i+1])
		i++
		data, err := base64.StdEncoding.DecodeString(b64)
		if err != nil {
			continue
		}
		entries = append(entries, codegraph.FileEntry{
			Path:    rel,
			Content: bytes.Clone(data),
		})
	}
	return entries
}

var ripgrepIgnoredGlobs = []string{
	"!vendor/**",
	"!node_modules/**",
	"!.git/**",
	"!dist/**",
	"!build/**",
	"!.build/**",
	"!.vesper-run/**",
	"!.lazyagents/**",
	"!third_party/**",
	"!target/**",
	"!__pycache__/**",
	"!.venv/**",
	"!.gradle/**",
}

func (r *Runner) runCodeGraphGrep(ctx context.Context, ws, dir string, params codegraph.GrepQuery, env map[string]string) (codegraph.GrepResult, error) {
	if strings.TrimSpace(params.Pattern) == "" {
		return codegraph.GrepResult{}, errors.New("pattern is required")
	}
	if strings.TrimSpace(params.PathPrefix) != "" && normalizeCodeGraphPath(params.PathPrefix) == "" {
		return codegraph.GrepResult{}, errors.New("invalid path prefix")
	}

	if fake, ok := r.Backend.(*Fake); ok {
		root := fake.WorkspaceDir(ws)
		if dir != "" {
			var err error
			if root, err = subDir(root, dir); err != nil {
				return codegraph.GrepResult{}, err
			}
		}
		hits, truncated, engine, err := runLocalGrep(ctx, root, params)
		if err != nil {
			return codegraph.GrepResult{}, err
		}
		idx, _, idxErr := r.resolveCodeGraphIndex(ctx, ws, dir, env)
		if idxErr != nil && r.Log != nil {
			r.Log.Warn("codegraph grep symbol index", "err", idxErr)
		}
		return codegraph.EnrichGrepHits(idx, engine, params, hits, truncated), nil
	}

	// Sandboxed backend (e.g. MicroVM): collect git status and rg --json output in
	// a single guest exec so warm-cache grep pays only one round-trip.
	commit, statusOut, engine, grepRaw, grepErrStr, err := r.runGrepAndStatusExec(ctx, ws, dir, params, env)
	if err != nil {
		return codegraph.GrepResult{}, err
	}
	if grepErrStr != "" {
		return codegraph.GrepResult{}, errors.New(grepErrStr)
	}
	hits, truncated := codegraph.ParseRipgrepJSON([]byte(grepRaw), codegraph.DefaultMaxRawGrepHits)
	dirty, deleted := parseGitPorcelainPaths(statusOut)
	idx, _, idxErr := resolveCodeGraphWithFetchers(ctx, r.codeGraphCache(), ws+":"+dir, commit, dirty, deleted, codeGraphFetchers{
		readAll: func(ctx context.Context) ([]codegraph.FileEntry, error) {
			return r.readAllCodeGraphFilesExec(ctx, ws, dir, env)
		},
		readFiles: func(ctx context.Context, paths []string) ([]codegraph.FileEntry, error) {
			return r.readCodeGraphFilesExec(ctx, ws, dir, paths, env)
		},
		readHead: func(ctx context.Context, commit string, paths []string) ([]codegraph.FileEntry, error) {
			return r.readCommitBlobsExec(ctx, ws, dir, commit, paths, env)
		},
	})
	if idxErr != nil && r.Log != nil {
		r.Log.Warn("codegraph grep symbol index", "err", idxErr)
	}
	return codegraph.EnrichGrepHits(idx, engine, params, hits, truncated), nil
}

func runLocalGrep(ctx context.Context, root string, params codegraph.GrepQuery) ([]codegraph.RawGrepHit, bool, string, error) {
	if hits, trunc, used, err := codegraph.GrepDirSidecar(root, params, codegraph.DefaultMaxRawGrepHits); used {
		return hits, trunc, "vesper-codegraph", err
	}
	rgBin, err := exec.LookPath("rg")
	if err != nil {
		hits, trunc, serr := codegraph.ScanDirGrep(root, params, codegraph.DefaultMaxRawGrepHits)
		return hits, trunc, "scan", serr
	}

	args := buildRipgrepArgs(params, localRipgrepTarget(root, params.PathPrefix))
	cmd := exec.CommandContext(ctx, rgBin, args...)
	cmd.Dir = root
	var stdout, stderr bytes.Buffer
	cmd.Stdout = &stdout
	cmd.Stderr = &stderr
	runErr := cmd.Run()
	if runErr != nil {
		var exitErr *exec.ExitError
		if errors.As(runErr, &exitErr) && exitErr.ExitCode() == 1 {
			return nil, false, "rg", nil
		}
		if ctx.Err() != nil {
			return nil, false, "rg", ctx.Err()
		}
		msg := strings.TrimSpace(stderr.String())
		if msg == "" {
			msg = runErr.Error()
		}
		return nil, false, "rg", fmt.Errorf("ripgrep: %s", msg)
	}
	hits, trunc := codegraph.ParseRipgrepJSON(stdout.Bytes(), codegraph.DefaultMaxRawGrepHits)
	return hits, trunc, "rg", nil
}

func localRipgrepTarget(root, pathPrefix string) string {
	norm := normalizeCodeGraphPath(pathPrefix)
	if norm == "" {
		return "."
	}
	if _, err := os.Stat(filepath.Join(root, filepath.FromSlash(norm))); err == nil {
		return norm
	}
	parent := path.Dir(norm)
	if parent != "." && parent != "/" {
		if _, err := os.Stat(filepath.Join(root, filepath.FromSlash(parent))); err == nil {
			return parent
		}
	}
	return "."
}

func buildRipgrepArgs(params codegraph.GrepQuery, target string) []string {
	args := []string{
		"--json",
		"--line-number",
		"--no-heading",
		"--color", "never",
		"--max-filesize", "512K",
	}
	if glob := strings.TrimSpace(params.Glob); glob != "" {
		args = append(args, "--glob", glob)
	}
	// Place exclusions after any positive user glob so ignored dirs stay excluded.
	for _, ig := range ripgrepIgnoredGlobs {
		args = append(args, "--glob", ig)
	}
	if params.Literal {
		args = append(args, "-F")
	}
	if params.CaseInsensitive {
		args = append(args, "-i")
	}
	args = append(args, "--", params.Pattern)
	if target == "" {
		target = "."
	}
	args = append(args, target)
	return args
}

func (r *Runner) runGrepAndStatusExec(ctx context.Context, ws, dir string, params codegraph.GrepQuery, env map[string]string) (commit, statusOut, engine, grepRaw, grepErr string, err error) {
	reqJSON, _ := json.Marshal(struct {
		Pattern         string   `json:"pattern"`
		Literal         bool     `json:"literal"`
		CaseInsensitive bool     `json:"case_insensitive"`
		PathPrefix      string   `json:"path_prefix"`
		Glob            string   `json:"glob"`
		IgnoredGlobs    []string `json:"ignored_globs"`
		MaxHits         int      `json:"max_hits"`
		MaxFileSize     int      `json:"max_file_size"`
	}{
		Pattern:         params.Pattern,
		Literal:         params.Literal,
		CaseInsensitive: params.CaseInsensitive,
		PathPrefix:      normalizeCodeGraphPath(params.PathPrefix),
		Glob:            strings.TrimSpace(params.Glob),
		IgnoredGlobs:    ripgrepIgnoredGlobs,
		MaxHits:         codegraph.DefaultMaxRawGrepHits,
		MaxFileSize:     codegraph.MaxFileSize,
	})
	script := fmt.Sprintf(`python3 - <<'PY'
import fnmatch, json, os, re, shutil, subprocess, sys

req = json.loads(%q)

def run_git(args):
    try:
        p = subprocess.run(args, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
        return p.stdout if p.returncode == 0 else ""
    except OSError:
        return ""

head = run_git(["git", "rev-parse", "HEAD"]).strip()
status = run_git(["git", "-c", "core.quotepath=false", "status", "--porcelain", "-uall"])

sys.stdout.write(head + "\n===STATUS===\n" + status)
if status and not status.endswith("\n"):
    sys.stdout.write("\n")

target = "."
pp = req["path_prefix"]
if pp:
    if os.path.exists(pp):
        target = pp
    else:
        parent = os.path.dirname(pp)
        if parent and os.path.exists(parent):
            target = parent

rg = shutil.which("rg")
if rg:
    sys.stdout.write("===ENGINE===\nrg\n")
    cmd = [rg, "--json", "--line-number", "--no-heading", "--color", "never", "--max-filesize", "512K"]
    if req["glob"]:
        cmd += ["--glob", req["glob"]]
    for ig in req["ignored_globs"]:
        cmd += ["--glob", ig]
    if req["literal"]:
        cmd.append("-F")
    if req["case_insensitive"]:
        cmd.append("-i")
    cmd += ["--", req["pattern"], target]
    proc = subprocess.Popen(cmd, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    lines = []
    match_count = 0
    cap = req["max_hits"] + 1
    assert proc.stdout is not None
    for raw in proc.stdout:
        if b'"type":"match"' in raw or b'"type": "match"' in raw:
            match_count += 1
            if match_count > cap:
                proc.terminate()
                break
            lines.append(raw.decode("utf-8", "replace"))
    stderr_bytes = proc.stderr.read() if proc.stderr is not None else b""
    rc = proc.wait()
    if rc == 2 and match_count == 0:
        sys.stdout.write("===ERROR===\n" + stderr_bytes.decode("utf-8", "replace").strip() + "\n")
        sys.exit(0)
    sys.stdout.write("===GREP===\n")
    for ln in lines:
        sys.stdout.write(ln)
    sys.exit(0)

sys.stdout.write("===ENGINE===\nscan\n")
pat = re.escape(req["pattern"]) if req["literal"] else req["pattern"]
flags = re.IGNORECASE if req["case_insensitive"] else 0
try:
    rx = re.compile(pat, flags)
except re.error as e:
    sys.stdout.write("===ERROR===\ninvalid grep pattern: " + str(e) + "\n")
    sys.exit(0)

ignored = {"vendor", "node_modules", ".git", "dist", "build", ".build", ".vesper-run", ".lazyagents", "third_party"}
max_size = req["max_file_size"]
cap = req["max_hits"] + 1
matches = []

def scan_file(full_path):
    rel = os.path.relpath(full_path, ".").replace("\\", "/")
    if req["glob"] and not fnmatch.fnmatch(os.path.basename(rel) if "/" not in req["glob"] else rel, req["glob"]):
        return
    try:
        st = os.stat(full_path)
        if not os.path.isfile(full_path) or st.st_size == 0 or st.st_size > max_size:
            return
        with open(full_path, "rb") as f:
            data = f.read(max_size + 1)
        if len(data) > max_size or b"\x00" in data[:8192]:
            return
    except OSError:
        return
    text = data.decode("utf-8", "replace")
    for idx, line in enumerate(text.splitlines(), 1):
        m = rx.search(line)
        if not m:
            continue
        matches.append(json.dumps({
            "type": "match",
            "data": {
                "path": {"text": rel},
                "lines": {"text": line},
                "line_number": idx,
                "submatches": [{"start": m.start()}],
            },
        }) + "\n")
        if len(matches) >= cap:
            return

if os.path.isfile(target):
    scan_file(target)
else:
    for root, dirs, files in os.walk(target):
        dirs[:] = sorted(d for d in dirs if d not in ignored)
        for fn in sorted(files):
            scan_file(os.path.join(root, fn))
            if len(matches) >= cap:
                break
        if len(matches) >= cap:
            break

sys.stdout.write("===GREP===\n")
for ln in matches:
    sys.stdout.write(ln)
PY
`, string(reqJSON))

	out, code, execErr := r.execIn(ctx, ws, dir, "vesper-cg-grep-"+uuid.NewString(), script, env)
	if execErr != nil {
		return "", "", "", "", "", fmt.Errorf("codegraph grep: %w", execErr)
	}
	if code != 0 {
		return "", "", "", "", "", fmt.Errorf("codegraph grep (exit %d): %s", code, lastLines(strings.TrimSpace(out), 6))
	}
	commit, statusOut, engine, grepRaw, grepErr = parseCodeGraphGrepExecOutput(out)
	return commit, statusOut, engine, grepRaw, grepErr, nil
}

func parseCodeGraphGrepExecOutput(out string) (commit, statusOut, engine, grepRaw, grepErr string) {
	head, rest, found := strings.Cut(out, "===STATUS===\n")
	if !found {
		return strings.TrimSpace(out), "", "", "", ""
	}
	commit = strings.TrimSpace(head)
	statusPart, afterStatus, found := strings.Cut(rest, "===ENGINE===\n")
	if !found {
		return commit, statusPart, "", "", ""
	}
	statusOut = statusPart
	if engPart, errPart, hasErr := strings.Cut(afterStatus, "===ERROR===\n"); hasErr {
		return commit, statusOut, strings.TrimSpace(engPart), "", strings.TrimSpace(errPart)
	}
	engPart, grepPart, hasGrep := strings.Cut(afterStatus, "===GREP===\n")
	if !hasGrep {
		return commit, statusOut, strings.TrimSpace(afterStatus), "", ""
	}
	return commit, statusOut, strings.TrimSpace(engPart), grepPart, ""
}
