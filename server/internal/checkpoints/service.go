package checkpoints

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strconv"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5/pgxpool"
)

// MaxNonGitSnapshotBytes caps non-git folder snapshots at 100 MB.
// Above this threshold, CapturePreTurn falls back to knowledge_only.
const MaxNonGitSnapshotBytes int64 = 100 * 1024 * 1024

type Kind string

const (
	KindGitTree        Kind = "git_tree"
	KindFolderSnapshot Kind = "folder_snapshot"
	KindKnowledgeOnly  Kind = "knowledge_only"
)

// Checkpoint represents a lazy pre-turn snapshot captured just before the first
// mutating tool call in a turn.
type Checkpoint struct {
	ID                  uuid.UUID  `json:"id"`
	WorkspaceID         uuid.UUID  `json:"workspace_id"`
	ChatID              uuid.UUID  `json:"chat_id"`
	TurnIndex           int        `json:"turn_index"`
	Kind                Kind       `json:"kind"`
	WorkspacePath       string     `json:"workspace_path"`
	GitTreeSHA          string     `json:"git_tree_sha,omitempty"`
	SnapshotPath        string     `json:"snapshot_path,omitempty"`
	SnapshotBytes       int64      `json:"snapshot_bytes"`
	FallbackReason      string     `json:"fallback_reason,omitempty"`
	KnowledgePageIDs    []string   `json:"knowledge_page_ids"`
	KnowledgeVersionIDs []string   `json:"knowledge_version_ids"`
	CreatedAt           time.Time  `json:"created_at"`
	RolledBackAt        *time.Time `json:"rolled_back_at,omitempty"`
}

// CaptureRequest describes a pre-turn checkpoint to capture.
type CaptureRequest struct {
	WorkspaceID         uuid.UUID
	ChatID              uuid.UUID
	TurnIndex           int
	WorkspacePath       string
	KnowledgePageIDs    []string
	KnowledgeVersionIDs []string
	// MaxSnapshotBytes overrides MaxNonGitSnapshotBytes when > 0 (useful in tests).
	MaxSnapshotBytes int64
}

// FileChange describes one file in a rollback preview.
type FileChange struct {
	Path            string `json:"path"`
	Status          string `json:"status"`
	Conflicted      bool   `json:"conflicted"`
	DefaultSelected bool   `json:"default_selected"`
}

// RollbackPreview is shown in the confirmation sheet before executing /rollback.
type RollbackPreview struct {
	Checkpoint Checkpoint   `json:"checkpoint"`
	Files      []FileChange `json:"files"`
	Patch      string       `json:"patch,omitempty"`
}

// Service manages pre-turn checkpoints and /rollback execution.
type Service struct {
	pool        *pgxpool.Pool
	snapshotDir string
}

func NewService(pool *pgxpool.Pool, snapshotDir string) *Service {
	if snapshotDir == "" {
		snapshotDir = filepath.Join(os.TempDir(), "vesper-checkpoints")
	}
	return &Service{pool: pool, snapshotDir: snapshotDir}
}

// CapturePreTurn lazily snapshots the workspace before the first mutating tool
// call. For git repositories it writes a tree object using a temporary
// GIT_INDEX_FILE (zero stash pollution). For non-git directories it snapshots
// up to MaxNonGitSnapshotBytes (100 MB) and falls back to knowledge_only above.
func (s *Service) CapturePreTurn(ctx context.Context, req CaptureRequest) (Checkpoint, error) {
	cp := Checkpoint{
		ID:                  uuid.New(),
		WorkspaceID:         req.WorkspaceID,
		ChatID:              req.ChatID,
		TurnIndex:           req.TurnIndex,
		Kind:                KindKnowledgeOnly,
		WorkspacePath:       strings.TrimSpace(req.WorkspacePath),
		KnowledgePageIDs:    nonNilStrings(req.KnowledgePageIDs),
		KnowledgeVersionIDs: nonNilStrings(req.KnowledgeVersionIDs),
		CreatedAt:           time.Now().UTC(),
	}

	limit := req.MaxSnapshotBytes
	if limit <= 0 {
		limit = MaxNonGitSnapshotBytes
	}

	if cp.WorkspacePath != "" {
		if isGitRepo(ctx, cp.WorkspacePath) {
			treeSHA, err := captureGitTree(ctx, cp.WorkspacePath)
			if err != nil {
				return Checkpoint{}, fmt.Errorf("capture git tree: %w", err)
			}
			cp.Kind = KindGitTree
			cp.GitTreeSHA = treeSHA
		} else {
			totalBytes, err := dirSize(cp.WorkspacePath, limit+1)
			if err != nil {
				cp.Kind = KindKnowledgeOnly
				cp.FallbackReason = fmt.Sprintf("unable to size folder: %v", err)
			} else if totalBytes > limit {
				cp.Kind = KindKnowledgeOnly
				cp.SnapshotBytes = totalBytes
				cp.FallbackReason = fmt.Sprintf("folder exceeds %d MB snapshot cap; fell back to Knowledge-only checkpoint", limit/(1024*1024))
			} else {
				dest := filepath.Join(s.snapshotDir, cp.ID.String())
				if err := copyFolderSnapshot(ctx, cp.WorkspacePath, dest); err != nil {
					cp.Kind = KindKnowledgeOnly
					cp.FallbackReason = fmt.Sprintf("folder snapshot failed: %v", err)
				} else {
					cp.Kind = KindFolderSnapshot
					cp.SnapshotPath = dest
					cp.SnapshotBytes = totalBytes
				}
			}
		}
	}

	if s.pool != nil {
		err := s.pool.QueryRow(ctx, `
			INSERT INTO turn_checkpoints (
				id, workspace_id, chat_id, turn_index, kind, workspace_path,
				git_tree_sha, snapshot_path, snapshot_bytes, fallback_reason,
				knowledge_page_ids, knowledge_version_ids
			) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)
			RETURNING created_at
		`, cp.ID, cp.WorkspaceID, cp.ChatID, cp.TurnIndex, string(cp.Kind), cp.WorkspacePath,
			cp.GitTreeSHA, cp.SnapshotPath, cp.SnapshotBytes, cp.FallbackReason,
			cp.KnowledgePageIDs, cp.KnowledgeVersionIDs).Scan(&cp.CreatedAt)
		if err != nil {
			return Checkpoint{}, err
		}
	}
	return cp, nil
}

func (s *Service) ListByChat(ctx context.Context, wsID, chatID uuid.UUID) ([]Checkpoint, error) {
	if s.pool == nil {
		return []Checkpoint{}, nil
	}
	rows, err := s.pool.Query(ctx, `
		SELECT id, workspace_id, chat_id, turn_index, kind, workspace_path,
		       git_tree_sha, snapshot_path, snapshot_bytes, fallback_reason,
		       knowledge_page_ids, knowledge_version_ids, created_at, rolled_back_at
		FROM turn_checkpoints
		WHERE workspace_id = $1 AND chat_id = $2
		ORDER BY created_at DESC
		LIMIT 50
	`, wsID, chatID)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	out := []Checkpoint{}
	for rows.Next() {
		var cp Checkpoint
		var kind string
		if err := rows.Scan(&cp.ID, &cp.WorkspaceID, &cp.ChatID, &cp.TurnIndex, &kind, &cp.WorkspacePath,
			&cp.GitTreeSHA, &cp.SnapshotPath, &cp.SnapshotBytes, &cp.FallbackReason,
			&cp.KnowledgePageIDs, &cp.KnowledgeVersionIDs, &cp.CreatedAt, &cp.RolledBackAt); err != nil {
			return nil, err
		}
		cp.Kind = Kind(kind)
		out = append(out, cp)
	}
	return out, rows.Err()
}

func (s *Service) Get(ctx context.Context, wsID, id uuid.UUID) (Checkpoint, error) {
	if s.pool == nil {
		return Checkpoint{}, errors.New("database not configured")
	}
	var cp Checkpoint
	var kind string
	err := s.pool.QueryRow(ctx, `
		SELECT id, workspace_id, chat_id, turn_index, kind, workspace_path,
		       git_tree_sha, snapshot_path, snapshot_bytes, fallback_reason,
		       knowledge_page_ids, knowledge_version_ids, created_at, rolled_back_at
		FROM turn_checkpoints
		WHERE workspace_id = $1 AND id = $2
	`, wsID, id).Scan(&cp.ID, &cp.WorkspaceID, &cp.ChatID, &cp.TurnIndex, &kind, &cp.WorkspacePath,
		&cp.GitTreeSHA, &cp.SnapshotPath, &cp.SnapshotBytes, &cp.FallbackReason,
		&cp.KnowledgePageIDs, &cp.KnowledgeVersionIDs, &cp.CreatedAt, &cp.RolledBackAt)
	if err != nil {
		return Checkpoint{}, err
	}
	cp.Kind = Kind(kind)
	return cp, nil
}

// PreviewRollback computes the diff between the checkpoint and the current
// working tree. Files modified after checkpoint creation are marked conflicted
// with DefaultSelected=false when postTurnCutoff is provided.
func (s *Service) PreviewRollback(ctx context.Context, cp Checkpoint, postTurnEdited map[string]bool) (RollbackPreview, error) {
	preview := RollbackPreview{Checkpoint: cp, Files: []FileChange{}}
	if cp.Kind != KindGitTree || cp.GitTreeSHA == "" || cp.WorkspacePath == "" {
		return preview, nil
	}

	// Diff checkpoint tree against current working tree without executing repo hooks/filters/textconv.
	safeEnv, err := safeGitEnv(ctx, cp.WorkspacePath, nil)
	if err != nil {
		return preview, fmt.Errorf("prepare safe git env: %w", err)
	}
	namesOut, err := runGit(ctx, cp.WorkspacePath, safeEnv, "diff", "--no-ext-diff", "--no-textconv", "--name-status", cp.GitTreeSHA)
	if err != nil {
		return preview, fmt.Errorf("git diff name-status: %w", err)
	}
	for _, line := range strings.Split(strings.TrimSpace(namesOut), "\n") {
		if line == "" {
			continue
		}
		parts := strings.SplitN(line, "\t", 2)
		if len(parts) != 2 {
			continue
		}
		p := strings.TrimSpace(parts[1])
		conflicted := postTurnEdited != nil && postTurnEdited[p]
		preview.Files = append(preview.Files, FileChange{
			Path:            p,
			Status:          strings.TrimSpace(parts[0]),
			Conflicted:      conflicted,
			DefaultSelected: !conflicted,
		})
	}
	patchOut, err := runGit(ctx, cp.WorkspacePath, safeEnv, "diff", "--no-ext-diff", "--no-textconv", cp.GitTreeSHA)
	if err == nil {
		preview.Patch = patchOut
	}
	return preview, nil
}

// ExecuteRollback restores the selected files from a git_tree or folder_snapshot
// checkpoint and marks the checkpoint as rolled back.
func (s *Service) ExecuteRollback(ctx context.Context, cp Checkpoint, selectedFiles []string) error {
	switch cp.Kind {
	case KindGitTree:
		if cp.GitTreeSHA == "" || cp.WorkspacePath == "" {
			return errors.New("checkpoint missing git tree sha or workspace path")
		}
		safeEnv, err := safeGitEnv(ctx, cp.WorkspacePath, nil)
		if err != nil {
			return fmt.Errorf("prepare safe git env: %w", err)
		}
		args := []string{"checkout", cp.GitTreeSHA, "--"}
		if len(selectedFiles) == 0 {
			args = append(args, ".")
		} else {
			args = append(args, selectedFiles...)
		}
		if _, err := runGit(ctx, cp.WorkspacePath, safeEnv, args...); err != nil {
			return fmt.Errorf("git checkout tree: %w", err)
		}
	case KindFolderSnapshot:
		if cp.SnapshotPath == "" || cp.WorkspacePath == "" {
			return errors.New("checkpoint missing snapshot path")
		}
		if err := copyFolderSnapshot(ctx, cp.SnapshotPath, cp.WorkspacePath); err != nil {
			return fmt.Errorf("restore folder snapshot: %w", err)
		}
	case KindKnowledgeOnly:
		// Knowledge version restoration is handled by the wiki service caller.
	}

	if s.pool != nil {
		_, err := s.pool.Exec(ctx, `UPDATE turn_checkpoints SET rolled_back_at = now() WHERE id = $1`, cp.ID)
		return err
	}
	return nil
}

func isGitRepo(ctx context.Context, dir string) bool {
	out, err := runGit(ctx, dir, nil, "rev-parse", "--is-inside-work-tree")
	return err == nil && strings.TrimSpace(out) == "true"
}

// captureGitTree writes a tree object for the full working directory (tracked +
// untracked) using a temporary GIT_INDEX_FILE so the repo's real index and
// git stash remain completely untouched. Untrusted repo filters, hooks, and
// fsmonitor configs are neutralized before touching the working tree.
func captureGitTree(ctx context.Context, dir string) (string, error) {
	tmpIndex, err := os.CreateTemp("", "vesper-git-index-*")
	if err != nil {
		return "", err
	}
	tmpPath := tmpIndex.Name()
	_ = tmpIndex.Close()
	_ = os.Remove(tmpPath)
	defer os.Remove(tmpPath)

	env, err := safeGitEnv(ctx, dir, []string{"GIT_INDEX_FILE=" + tmpPath})
	if err != nil {
		return "", err
	}
	// Ignore error if repo has no HEAD commit yet.
	_, _ = runGit(ctx, dir, env, "read-tree", "HEAD")
	if _, err := runGit(ctx, dir, env, "add", "-A"); err != nil {
		return "", err
	}
	sha, err := runGit(ctx, dir, env, "write-tree")
	if err != nil {
		return "", err
	}
	return strings.TrimSpace(sha), nil
}

// safeGitEnv lists repository config keys and overrides any clean/process/smudge
// filters and diff textconv/command drivers via GIT_CONFIG_COUNT so git never
// executes arbitrary commands from an untrusted repository's .git/config or
// .gitattributes during checkpoint capture, preview, or rollback.
func safeGitEnv(ctx context.Context, dir string, extra []string) ([]string, error) {
	out, err := runGit(ctx, dir, nil, "config", "--list", "-z")
	if err != nil {
		return nil, fmt.Errorf("git config --list: %w", err)
	}
	var keys []string
	seen := map[string]bool{}
	for _, rec := range bytes.Split([]byte(out), []byte{0}) {
		key, _, _ := strings.Cut(string(rec), "\n")
		lk := strings.ToLower(strings.TrimSpace(key))
		if lk == "" || seen[lk] {
			continue
		}
		isFilter := strings.HasPrefix(lk, "filter.") && (strings.HasSuffix(lk, ".clean") || strings.HasSuffix(lk, ".process") || strings.HasSuffix(lk, ".smudge"))
		isDiffDriver := strings.HasPrefix(lk, "diff.") && (strings.HasSuffix(lk, ".textconv") || strings.HasSuffix(lk, ".command"))
		if isFilter || isDiffDriver {
			seen[lk] = true
			keys = append(keys, key)
		}
	}
	base := append([]string{}, os.Environ()...)
	base = append(base, "GIT_TERMINAL_PROMPT=0", "GIT_OPTIONAL_LOCKS=0")
	base = append(base, extra...)
	if len(keys) > 0 {
		base = append(base, "GIT_CONFIG_COUNT="+strconv.Itoa(len(keys)))
		for i, k := range keys {
			base = append(base, "GIT_CONFIG_KEY_"+strconv.Itoa(i)+"="+k)
			base = append(base, "GIT_CONFIG_VALUE_"+strconv.Itoa(i)+"=")
		}
	}
	return base, nil
}

func runGit(ctx context.Context, dir string, env []string, args ...string) (string, error) {
	safeArgs := append([]string{
		"-c", "core.quotepath=off",
		"-c", "diff.external=",
		"-c", "core.pager=cat",
		"-c", "color.ui=false",
		"-c", "core.fsmonitor=false",
		"-c", "core.hooksPath=/dev/null",
	}, args...)
	cmd := exec.CommandContext(ctx, "git", safeArgs...)
	cmd.Dir = dir
	if env != nil {
		cmd.Env = env
	} else {
		cmd.Env = append(os.Environ(), "GIT_TERMINAL_PROMPT=0", "GIT_OPTIONAL_LOCKS=0")
	}
	var stdout, stderr bytes.Buffer
	cmd.Stdout = &stdout
	cmd.Stderr = &stderr
	if err := cmd.Run(); err != nil {
		return "", fmt.Errorf("git %s: %w (%s)", strings.Join(args, " "), err, strings.TrimSpace(stderr.String()))
	}
	return stdout.String(), nil
}

func dirSize(root string, stopAfter int64) (int64, error) {
	var total int64
	err := filepath.WalkDir(root, func(_ string, d fs.DirEntry, err error) error {
		if err != nil {
			return err
		}
		if d.IsDir() {
			return nil
		}
		info, err := d.Info()
		if err != nil {
			return err
		}
		total += info.Size()
		if stopAfter > 0 && total > stopAfter {
			return fs.SkipAll
		}
		return nil
	})
	return total, err
}

func copyFolderSnapshot(ctx context.Context, src, dst string) error {
	if err := os.MkdirAll(filepath.Dir(dst), 0o755); err != nil {
		return err
	}
	if runtime.GOOS == "darwin" {
		// Prefer APFS copy-on-write clone on macOS.
		if err := exec.CommandContext(ctx, "cp", "-c", "-R", src, dst).Run(); err == nil {
			return nil
		}
	}
	return exec.CommandContext(ctx, "cp", "-a", src, dst).Run()
}

func nonNilStrings(in []string) []string {
	if in == nil {
		return []string{}
	}
	return in
}
