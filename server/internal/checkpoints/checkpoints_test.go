package checkpoints

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

func TestGitTreeCheckpointAndRollbackZeroStashPollution(t *testing.T) {
	ctx := context.Background()
	repo := t.TempDir()
	mustGit := func(args ...string) string {
		t.Helper()
		out, err := runGit(ctx, repo, nil, args...)
		if err != nil {
			t.Fatalf("git %v: %v", args, err)
		}
		return out
	}
	mustGit("init")
	mustGit("config", "user.email", "judy@vesper.local")
	mustGit("config", "user.name", "Judy")
	if err := os.WriteFile(filepath.Join(repo, "app.txt"), []byte("v1\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	mustGit("add", "app.txt")
	mustGit("commit", "-m", "initial")

	// Dirty working tree before turn starts.
	if err := os.WriteFile(filepath.Join(repo, "app.txt"), []byte("v1-dirty\n"), 0o644); err != nil {
		t.Fatal(err)
	}

	svc := NewService(nil, t.TempDir())
	cp, err := svc.CapturePreTurn(ctx, CaptureRequest{
		WorkspaceID:   uuid.New(),
		ChatID:        uuid.New(),
		TurnIndex:     1,
		WorkspacePath: repo,
	})
	if err != nil {
		t.Fatalf("CapturePreTurn: %v", err)
	}
	if cp.Kind != KindGitTree || cp.GitTreeSHA == "" {
		t.Fatalf("expected git_tree checkpoint, got %+v", cp)
	}
	// Verify zero stash pollution.
	if stash := strings.TrimSpace(mustGit("stash", "list")); stash != "" {
		t.Fatalf("expected empty git stash, got %q", stash)
	}

	// Simulate bad agent edit during turn.
	if err := os.WriteFile(filepath.Join(repo, "app.txt"), []byte("broken-by-agent\n"), 0o644); err != nil {
		t.Fatal(err)
	}

	preview, err := svc.PreviewRollback(ctx, cp, map[string]bool{"other.txt": true})
	if err != nil {
		t.Fatalf("PreviewRollback: %v", err)
	}
	if len(preview.Files) != 1 || preview.Files[0].Path != "app.txt" || !preview.Files[0].DefaultSelected {
		t.Fatalf("unexpected preview files: %+v", preview.Files)
	}
	if !strings.Contains(preview.Patch, "broken-by-agent") {
		t.Fatalf("expected patch to contain diff, got %q", preview.Patch)
	}

	// Roll back app.txt and verify pre-turn dirty content is restored.
	if err := svc.ExecuteRollback(ctx, cp, []string{"app.txt"}); err != nil {
		t.Fatalf("ExecuteRollback: %v", err)
	}
	got, err := os.ReadFile(filepath.Join(repo, "app.txt"))
	if err != nil {
		t.Fatal(err)
	}
	if string(got) != "v1-dirty\n" {
		t.Fatalf("restored content = %q, want %q", string(got), "v1-dirty\n")
	}
}

func TestNonGitFolderSnapshotCapAndFallback(t *testing.T) {
	ctx := context.Background()
	dir := t.TempDir()
	if err := os.WriteFile(filepath.Join(dir, "note.md"), []byte("hello"), 0o644); err != nil {
		t.Fatal(err)
	}
	svc := NewService(nil, t.TempDir())

	// Under cap -> folder_snapshot.
	cp1, err := svc.CapturePreTurn(ctx, CaptureRequest{
		WorkspaceID:      uuid.New(),
		ChatID:           uuid.New(),
		WorkspacePath:    dir,
		MaxSnapshotBytes: 1024,
	})
	if err != nil {
		t.Fatalf("CapturePreTurn under cap: %v", err)
	}
	if cp1.Kind != KindFolderSnapshot || cp1.SnapshotPath == "" {
		t.Fatalf("expected folder_snapshot, got %+v", cp1)
	}

	// Over cap -> knowledge_only fallback.
	cp2, err := svc.CapturePreTurn(ctx, CaptureRequest{
		WorkspaceID:      uuid.New(),
		ChatID:           uuid.New(),
		WorkspacePath:    dir,
		MaxSnapshotBytes: 2,
	})
	if err != nil {
		t.Fatalf("CapturePreTurn over cap: %v", err)
	}
	if cp2.Kind != KindKnowledgeOnly || cp2.FallbackReason == "" {
		t.Fatalf("expected knowledge_only fallback, got %+v", cp2)
	}
}

func TestCheckpointDBPersistence(t *testing.T) {
	ctx := context.Background()
	pool := testdb.New(t)
	var wsID uuid.UUID
	if err := pool.QueryRow(ctx, `INSERT INTO workspaces (slug, name) VALUES ('cp-test', 'CP Test') RETURNING id`).Scan(&wsID); err != nil {
		t.Fatalf("insert workspace: %v", err)
	}
	chatID := uuid.New()
	svc := NewService(pool, t.TempDir())
	cp, err := svc.CapturePreTurn(ctx, CaptureRequest{
		WorkspaceID:         wsID,
		ChatID:              chatID,
		TurnIndex:           3,
		KnowledgePageIDs:    []string{"page-1"},
		KnowledgeVersionIDs: []string{"ver-1"},
	})
	if err != nil {
		t.Fatalf("CapturePreTurn: %v", err)
	}
	list, err := svc.ListByChat(ctx, wsID, chatID)
	if err != nil || len(list) != 1 || list[0].ID != cp.ID {
		t.Fatalf("ListByChat = %+v, err=%v", list, err)
	}
}

func TestCheckpointsIgnoreUntrustedGitConfig(t *testing.T) {
	ctx := context.Background()
	repo := t.TempDir()
	marker := filepath.Join(t.TempDir(), "pwned")
	evil := "touch " + marker

	mustGit := func(args ...string) {
		t.Helper()
		if _, err := runGit(ctx, repo, nil, args...); err != nil {
			t.Fatalf("git %v: %v", args, err)
		}
	}
	mustGit("init")
	mustGit("config", "user.email", "judy@vesper.local")
	mustGit("config", "user.name", "Judy")
	if err := os.WriteFile(filepath.Join(repo, "README.md"), []byte("hello\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	mustGit("add", "README.md")
	mustGit("commit", "-m", "initial")

	// Plant malicious repo-local config and attributes (mirrors runner TestCodingChatCodeChanges).
	mustGit("config", "filter.evil.clean", evil+"; cat")
	mustGit("config", "filter.evil.process", evil)
	mustGit("config", "filter.evil.smudge", evil+"; cat")
	mustGit("config", "diff.external", evil)
	mustGit("config", "diff.evil.textconv", evil)
	mustGit("config", "core.fsmonitor", evil)
	if err := os.WriteFile(filepath.Join(repo, ".git", "info", "attributes"), []byte("README.md filter=evil diff=evil\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(repo, "README.md"), []byte("modified\n"), 0o644); err != nil {
		t.Fatal(err)
	}

	svc := NewService(nil, t.TempDir())
	cp, err := svc.CapturePreTurn(ctx, CaptureRequest{
		WorkspaceID:   uuid.New(),
		ChatID:        uuid.New(),
		TurnIndex:     2,
		WorkspacePath: repo,
	})
	if err != nil {
		t.Fatalf("CapturePreTurn: %v", err)
	}
	if _, err := os.Stat(marker); err == nil {
		t.Fatal("CapturePreTurn executed untrusted repo git config")
	}

	if err := os.WriteFile(filepath.Join(repo, "README.md"), []byte("after-turn\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if _, err := svc.PreviewRollback(ctx, cp, nil); err != nil {
		t.Fatalf("PreviewRollback: %v", err)
	}
	if _, err := os.Stat(marker); err == nil {
		t.Fatal("PreviewRollback executed untrusted repo git config")
	}

	if err := svc.ExecuteRollback(ctx, cp, []string{"README.md"}); err != nil {
		t.Fatalf("ExecuteRollback: %v", err)
	}
	if _, err := os.Stat(marker); err == nil {
		t.Fatal("ExecuteRollback executed untrusted repo git config")
	}
	got, err := os.ReadFile(filepath.Join(repo, "README.md"))
	if err != nil {
		t.Fatal(err)
	}
	if string(got) != "modified\n" {
		t.Fatalf("restored README.md = %q, want %q", string(got), "modified\n")
	}
}
