package runner

import (
	"bytes"
	"context"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"os/exec"
	"strings"
	"sync"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/codegraph"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

const (
	codeGraphWorkerPoll   = 30 * time.Millisecond
	codeGraphQueryTimeout = 25 * time.Second
)

func (r *Runner) codeGraphCache() *codegraph.Cache {
	r.codeGraphOnce.Do(func() {
		r.codeGraph = codegraph.NewCache(codegraph.DefaultCacheEntries)
	})
	return r.codeGraph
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
	finCtx, cancel := context.WithTimeout(context.Background(), controlTimeout)
	defer cancel()

	qctx, qcancel := context.WithTimeout(ctx, codeGraphQueryTimeout)
	defer qcancel()

	fail := func(err error) {
		msg := err.Error()
		if ferr := r.q().FailCodeGraphQuery(finCtx, store.FailCodeGraphQueryParams{
			ID:    job.ID,
			Error: msg,
		}); ferr != nil {
			r.Log.Warn("fail codegraph query", "query", job.ID, "err", ferr)
		}
	}

	idx, cacheHit, err := r.resolveCodeGraphIndex(qctx, wsID(c.run), dir, env)
	if err != nil {
		fail(err)
		return
	}

	var out any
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
	default:
		fail(fmt.Errorf("unknown codegraph op %q", job.Op))
		return
	}

	raw, err := json.Marshal(out)
	if err != nil {
		fail(fmt.Errorf("marshal codegraph result: %w", err))
		return
	}
	if err := r.q().CompleteCodeGraphQuery(finCtx, store.CompleteCodeGraphQueryParams{
		ID:     job.ID,
		Result: raw,
	}); err != nil {
		r.Log.Warn("complete codegraph query", "query", job.ID, "err", err)
	}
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
		return cache.ResolveDir(repoKey, root, commit, dirty, deleted)
	}

	// Universal fallback for sandboxed backends (e.g. MicroVM without host mount).
	statusScript := `git rev-parse HEAD 2>/dev/null || true
echo "===STATUS==="
git -c core.quotepath=false status --porcelain -uall 2>/dev/null || true
`
	out, _, err := r.execIn(ctx, ws, dir, "lazyagents-cg-status-"+uuid.NewString(), statusScript, env)
	if err != nil {
		return nil, false, fmt.Errorf("codegraph git status: %w", err)
	}
	commit, statusOut := parseCodeGraphStatusOutput(out)
	dirty, deleted := parseGitPorcelainPaths(statusOut)

	var base *codegraph.Index
	key := ""
	if commit != "" {
		key = codegraph.CacheKey(repoKey, commit)
		if cached, ok := cache.Get(key); ok {
			base = cached
		}
	}
	if base == nil {
		entries, err := r.readAllCodeGraphFilesExec(ctx, ws, dir, env)
		if err != nil {
			return nil, false, err
		}
		base = codegraph.BuildFromFiles(commit, entries)
		if key != "" {
			cache.Put(key, base)
		}
		if len(dirty) == 0 && len(deleted) == 0 {
			return base, false, nil
		}
		// Base was built from the current working tree, so it already includes dirty files.
		return base, false, nil
	}

	if len(dirty) == 0 && len(deleted) == 0 {
		return base, true, nil
	}
	var supportedDirty []string
	for _, p := range dirty {
		if codegraph.SupportedFile(p) {
			supportedDirty = append(supportedDirty, p)
		}
	}
	var dirtyEntries []codegraph.FileEntry
	if len(supportedDirty) > 0 {
		var rerr error
		dirtyEntries, rerr = r.readCodeGraphFilesExec(ctx, ws, dir, supportedDirty, env)
		if rerr != nil {
			return nil, true, rerr
		}
	}
	return base.Overlay(dirtyEntries, deleted), true, nil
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
			if oldPath != "" && !strings.HasPrefix(oldPath, ".lazyagents/") {
				deleted = append(deleted, oldPath)
			}
			if newPath != "" && !strings.HasPrefix(newPath, ".lazyagents/") {
				dirty = append(dirty, newPath)
			}
			continue
		}
		p := strings.Trim(body, `"`)
		if p == "" || strings.HasPrefix(p, ".lazyagents/") {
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
ignored = {"vendor", "node_modules", ".git", "dist", "build", ".build", ".lazyagents", "third_party"}
exts = {".go", ".swift", ".ts", ".tsx", ".js", ".jsx"}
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
	out, code, err := r.execIn(ctx, ws, dir, "lazyagents-cg-all-"+uuid.NewString(), script, env)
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
	out, code, err := r.execIn(ctx, ws, dir, "lazyagents-cg-dirty-"+uuid.NewString(), script, env)
	if err != nil {
		return nil, fmt.Errorf("codegraph read dirty files: %w", err)
	}
	if code != 0 {
		return nil, fmt.Errorf("codegraph read dirty files (exit %d): %s", code, lastLines(strings.TrimSpace(out), 6))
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
