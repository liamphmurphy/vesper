package runner

import (
	"context"
	"os"
	"os/exec"
	"path/filepath"
	"testing"

	"github.com/google/uuid"
	"github.com/liamphmurphy/vesper/server/internal/checkpoints"
)

func TestCapturePreTurnCheckpointOnHostGitRepo(t *testing.T) {
	t.Parallel()
	dir := t.TempDir()
	runGit := func(args ...string) {
		t.Helper()
		cmd := exec.Command("git", args...)
		cmd.Dir = dir
		cmd.Env = append(os.Environ(),
			"GIT_AUTHOR_NAME=Test",
			"GIT_AUTHOR_EMAIL=test@example.com",
			"GIT_COMMITTER_NAME=Test",
			"GIT_COMMITTER_EMAIL=test@example.com",
		)
		if out, err := cmd.CombinedOutput(); err != nil {
			t.Fatalf("git %v: %v (%s)", args, err, out)
		}
	}
	runGit("init", "-q")
	if err := os.WriteFile(filepath.Join(dir, "main.go"), []byte("package main\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	runGit("add", ".")
	runGit("commit", "-q", "-m", "init")

	r := &Runner{
		Backend:     &Fake{Dir: t.TempDir()},
		Checkpoints: checkpoints.NewService(nil, t.TempDir()),
	}

	// Should succeed without error or panic on a valid host git workspace.
	r.capturePreTurnCheckpointForChat(context.Background(), uuid.New(), uuid.New(), 2, dir)

	// Verify zero git stash pollution.
	out, err := exec.Command("git", "-C", dir, "stash", "list").CombinedOutput()
	if err != nil {
		t.Fatalf("git stash list: %v", err)
	}
	if len(out) != 0 {
		t.Fatalf("expected empty stash list, got %q", string(out))
	}
}
