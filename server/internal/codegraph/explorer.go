package codegraph

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"sync"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgxpool"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
)

const (
	RepoSourceWatched   = "watched"
	RepoSourceWorkspace = "workspace"
)

// WatchedRepo describes a local repository root indexed by the CodeGraph Explorer.
type WatchedRepo struct {
	ID            string     `json:"id"`
	Source        string     `json:"source"` // "watched" | "workspace"
	Name          string     `json:"name"`
	LocalPath     string     `json:"local_path"`
	DefaultBranch string     `json:"default_branch"`
	CurrentBranch string     `json:"current_branch,omitempty"`
	Commit        string     `json:"commit,omitempty"`
	FileCount     int        `json:"file_count,omitempty"`
	SymbolCount   int        `json:"symbol_count,omitempty"`
	LastIndexedAt *time.Time `json:"last_indexed_at,omitempty"`
}

// AddRepoInput registers a local repository directory for CodeGraph exploration.
type AddRepoInput struct {
	Name          string `json:"name,omitempty"`
	LocalPath     string `json:"local_path"`
	DefaultBranch string `json:"default_branch,omitempty"`
}

// Explorer manages watched local repository roots, commit-cached CodeGraph indexes,
// and git diff inspection for the Visual CodeGraph Explorer and Persona MCP tools.
type Explorer struct {
	Pool            *pgxpool.Pool
	DefaultRepoPath string

	cacheOnce sync.Once
	cache     *Cache
}

func (e *Explorer) getCache() *Cache {
	e.cacheOnce.Do(func() {
		e.cache = NewCache(DefaultCacheEntries)
	})
	return e.cache
}

// ListRepos returns user-watched local repos plus the auto-detected active workspace git repo.
func (e *Explorer) ListRepos(ctx context.Context, ws, userID uuid.UUID) ([]WatchedRepo, error) {
	out := make([]WatchedRepo, 0, 4)
	seenPaths := map[string]bool{}

	if e.Pool != nil {
		rows, err := e.Pool.Query(ctx, `
			SELECT id, name, local_path, default_branch, last_commit, last_indexed_at
			FROM codegraph_watched_repos
			WHERE workspace_id = $1 AND user_id = $2
			ORDER BY name ASC`, ws, userID)
		if err != nil {
			return nil, err
		}
		defer rows.Close()
		for rows.Next() {
			var id uuid.UUID
			var r WatchedRepo
			if err := rows.Scan(&id, &r.Name, &r.LocalPath, &r.DefaultBranch, &r.Commit, &r.LastIndexedAt); err != nil {
				return nil, err
			}
			r.ID = id.String()
			r.Source = RepoSourceWatched
			if branch, commit := gitHeadInfo(ctx, r.LocalPath); commit != "" {
				r.CurrentBranch = branch
				r.Commit = commit
			}
			out = append(out, r)
			seenPaths[filepath.Clean(r.LocalPath)] = true
		}
		if err := rows.Err(); err != nil {
			return nil, err
		}
	}

	if auto := e.detectWorkspaceRepo(ctx); auto != nil {
		clean := filepath.Clean(auto.LocalPath)
		if !seenPaths[clean] {
			out = append([]WatchedRepo{*auto}, out...)
		}
	}

	return out, nil
}

// AddRepo validates and stores a watched local repository checkout.
func (e *Explorer) AddRepo(ctx context.Context, ws, userID uuid.UUID, in AddRepoInput) (WatchedRepo, error) {
	var zero WatchedRepo
	if e.Pool == nil {
		return zero, apperr.Conflict("codegraph repository storage is unavailable")
	}
	rawPath := strings.TrimSpace(in.LocalPath)
	if rawPath == "" {
		return zero, apperr.Invalid("local_path", "is required")
	}
	if !filepath.IsAbs(rawPath) {
		return zero, apperr.Invalid("local_path", "must be an absolute directory path")
	}
	cleanPath := filepath.Clean(rawPath)
	info, err := os.Stat(cleanPath)
	if err != nil || !info.IsDir() {
		return zero, apperr.Invalid("local_path", "directory does not exist or is not accessible")
	}
	name := strings.TrimSpace(in.Name)
	if name == "" {
		name = filepath.Base(cleanPath)
	}
	defaultBranch := strings.TrimSpace(in.DefaultBranch)
	if defaultBranch == "" {
		defaultBranch = detectDefaultBranch(ctx, cleanPath)
	}
	branch, commit := gitHeadInfo(ctx, cleanPath)

	var id uuid.UUID
	var lastIndexed *time.Time
	err = e.Pool.QueryRow(ctx, `
		INSERT INTO codegraph_watched_repos (workspace_id, user_id, name, local_path, default_branch, last_commit)
		VALUES ($1, $2, $3, $4, $5, $6)
		ON CONFLICT (workspace_id, user_id, local_path)
		DO UPDATE SET name = EXCLUDED.name, default_branch = EXCLUDED.default_branch, last_commit = EXCLUDED.last_commit, updated_at = now()
		RETURNING id, last_indexed_at`,
		ws, userID, name, cleanPath, defaultBranch, commit,
	).Scan(&id, &lastIndexed)
	if err != nil {
		return zero, err
	}
	return WatchedRepo{
		ID:            id.String(),
		Source:        RepoSourceWatched,
		Name:          name,
		LocalPath:     cleanPath,
		DefaultBranch: defaultBranch,
		CurrentBranch: branch,
		Commit:        commit,
		LastIndexedAt: lastIndexed,
	}, nil
}

// DeleteRepo deletes a watched local repository by ID.
func (e *Explorer) DeleteRepo(ctx context.Context, ws, userID, id uuid.UUID) error {
	if e.Pool == nil {
		return apperr.Conflict("codegraph repository storage is unavailable")
	}
	tag, err := e.Pool.Exec(ctx, `
		DELETE FROM codegraph_watched_repos WHERE id = $1 AND workspace_id = $2 AND user_id = $3`,
		id, ws, userID)
	if err != nil {
		return err
	}
	if tag.RowsAffected() == 0 {
		return apperr.ErrNotFound
	}
	return nil
}

// ResolveIndex resolves repoKey (watched repo UUID, "workspace", name, or empty for first available)
// and returns the live commit-cached + dirty-overlaid Index.
func (e *Explorer) ResolveIndex(ctx context.Context, ws, userID uuid.UUID, repoKey string) (*Index, WatchedRepo, error) {
	repos, err := e.ListRepos(ctx, ws, userID)
	if err != nil {
		return nil, WatchedRepo{}, err
	}
	if len(repos) == 0 {
		return nil, WatchedRepo{}, apperr.Conflict("no local repositories available; add a local repo path in CodeGraph Explorer")
	}
	key := strings.TrimSpace(repoKey)
	var chosen *WatchedRepo
	if key == "" {
		chosen = &repos[0]
	} else {
		for i := range repos {
			r := &repos[i]
			if r.ID == key || strings.EqualFold(r.Name, key) || filepath.Clean(r.LocalPath) == filepath.Clean(key) {
				chosen = r
				break
			}
		}
	}
	if chosen == nil {
		return nil, WatchedRepo{}, apperr.ErrNotFound
	}

	branch, commit := gitHeadInfo(ctx, chosen.LocalPath)
	if branch != "" {
		chosen.CurrentBranch = branch
	}
	if commit != "" {
		chosen.Commit = commit
	}
	dirty, deleted := gitDirtyFiles(ctx, chosen.LocalPath)

	var idx *Index
	if commit != "" {
		idx, _, err = e.getCache().ResolveDir(chosen.LocalPath, chosen.LocalPath, commit, dirty, deleted)
	} else {
		idx, err = BuildFromDir(chosen.LocalPath, "working-tree")
	}
	if err != nil {
		return nil, WatchedRepo{}, fmt.Errorf("index %s: %w", chosen.Name, err)
	}
	now := time.Now().UTC()
	chosen.FileCount = idx.FileCount()
	chosen.SymbolCount = idx.SymbolCount()
	chosen.LastIndexedAt = &now

	if chosen.Source == RepoSourceWatched && e.Pool != nil {
		if id, perr := uuid.Parse(chosen.ID); perr == nil {
			_, _ = e.Pool.Exec(ctx,
				`UPDATE codegraph_watched_repos SET last_commit = $1, last_indexed_at = $2, updated_at = now() WHERE id = $3 AND workspace_id = $4 AND user_id = $5`,
				chosen.Commit, now, id, ws, userID)
		}
	}
	return idx, *chosen, nil
}

// GitChangedFiles returns deduplicated changed source paths between baseRef and HEAD
// combined with current working-tree modifications.
func GitChangedFiles(ctx context.Context, repoPath, baseRef string) ([]string, error) {
	seen := map[string]bool{}
	var out []string
	add := func(p string) {
		p = normalizeRelPath(p)
		if p == "" || seen[p] || !SupportedFile(p) {
			return
		}
		seen[p] = true
		out = append(out, p)
	}

	base := strings.TrimSpace(baseRef)
	if base != "" {
		if strings.HasPrefix(base, "-") {
			return nil, apperr.Invalid("git_base", "invalid git ref")
		}
		if raw, err := runGit(ctx, repoPath, "diff", "--name-only", base+"...HEAD"); err == nil {
			for _, line := range strings.Split(raw, "\n") {
				add(line)
			}
		} else if raw, err2 := runGit(ctx, repoPath, "diff", "--name-only", base); err2 == nil {
			for _, line := range strings.Split(raw, "\n") {
				add(line)
			}
		}
	}

	dirty, _ := gitDirtyFiles(ctx, repoPath)
	for _, p := range dirty {
		add(p)
	}
	return out, nil
}

func (e *Explorer) detectWorkspaceRepo(ctx context.Context) *WatchedRepo {
	root := strings.TrimSpace(e.DefaultRepoPath)
	if root == "" {
		cwd, err := os.Getwd()
		if err != nil {
			return nil
		}
		top, err := runGit(ctx, cwd, "rev-parse", "--show-toplevel")
		if err != nil || strings.TrimSpace(top) == "" {
			return nil
		}
		root = strings.TrimSpace(top)
	}
	info, err := os.Stat(root)
	if err != nil || !info.IsDir() {
		return nil
	}
	branch, commit := gitHeadInfo(ctx, root)
	return &WatchedRepo{
		ID:            RepoSourceWorkspace,
		Source:        RepoSourceWorkspace,
		Name:          filepath.Base(root),
		LocalPath:     filepath.Clean(root),
		DefaultBranch: detectDefaultBranch(ctx, root),
		CurrentBranch: branch,
		Commit:        commit,
	}
}

func gitHeadInfo(ctx context.Context, dir string) (branch, commit string) {
	c, err := runGit(ctx, dir, "rev-parse", "HEAD")
	if err != nil {
		return "", ""
	}
	commit = strings.TrimSpace(c)
	if len(commit) > 12 {
		commit = commit[:12]
	}
	b, err := runGit(ctx, dir, "rev-parse", "--abbrev-ref", "HEAD")
	if err == nil {
		branch = strings.TrimSpace(b)
	}
	return branch, commit
}

func detectDefaultBranch(ctx context.Context, dir string) string {
	if out, err := runGit(ctx, dir, "symbolic-ref", "--short", "refs/remotes/origin/HEAD"); err == nil {
		s := strings.TrimSpace(strings.TrimPrefix(strings.TrimSpace(out), "origin/"))
		if s != "" {
			return s
		}
	}
	for _, cand := range []string{"main", "master"} {
		if _, err := runGit(ctx, dir, "rev-parse", "--verify", "--quiet", cand); err == nil {
			return cand
		}
	}
	return "main"
}

func gitDirtyFiles(ctx context.Context, dir string) (dirty, deleted []string) {
	raw, err := runGit(ctx, dir, "status", "--porcelain")
	if err != nil {
		return nil, nil
	}
	for _, line := range strings.Split(raw, "\n") {
		if len(line) < 4 {
			continue
		}
		xy := line[:2]
		pathPart := strings.TrimSpace(line[3:])
		if idx := strings.Index(pathPart, " -> "); idx >= 0 {
			pathPart = strings.TrimSpace(pathPart[idx+4:])
		}
		pathPart = strings.Trim(pathPart, `"`)
		if pathPart == "" || !SupportedFile(pathPart) {
			continue
		}
		if strings.Contains(xy, "D") {
			deleted = append(deleted, pathPart)
		} else {
			dirty = append(dirty, pathPart)
		}
	}
	return dirty, deleted
}

func runGit(ctx context.Context, dir string, args ...string) (string, error) {
	gctx, cancel := context.WithTimeout(ctx, 5*time.Second)
	defer cancel()
	cmd := exec.CommandContext(gctx, "git", args...)
	cmd.Dir = dir
	var stdout bytes.Buffer
	cmd.Stdout = &stdout
	if err := cmd.Run(); err != nil {
		return "", err
	}
	return stdout.String(), nil
}

// ErrNotFound re-exposes pgx.ErrNoRows handling parity when needed.
var _ = errors.Is
var _ = pgx.ErrNoRows
