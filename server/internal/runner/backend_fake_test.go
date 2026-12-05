package runner

import (
	"context"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"testing"
)

// The fake backend has no isolation, so a harness it has no stand-in for
// must not start, even when a real CLI of that name is on PATH.
func TestFakeRefusesHarnessWithoutStandIn(t *testing.T) {
	path := t.TempDir()
	if err := os.WriteFile(filepath.Join(path, "codex"), []byte("#!/bin/sh\n: >\"$0.ran\"\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	t.Setenv("PATH", path+":"+os.Getenv("PATH"))
	trueBin, err := exec.LookPath("true")
	if err != nil {
		t.Fatal(err)
	}
	b := &Fake{Dir: t.TempDir(), Bins: map[string]string{"claude": trueBin}}
	if err := b.EnsureWorkspace(context.Background(), "r1"); err != nil {
		t.Fatal(err)
	}
	for _, argv := range [][]string{
		{"codex", "exec"},
		{"sh", "-c", `exec "$@"`, "sh", "codex", "exec"}, // how turns wrap the harness
	} {
		if p, err := b.Start(context.Background(), "r1", ExecSpec{Argv: argv}); err == nil {
			_, _ = p.Wait()
			t.Errorf("%q started without a stand-in", argv)
		}
	}
	if _, err := os.Stat(filepath.Join(path, "codex.ran")); err == nil {
		t.Error("the codex on PATH ran")
	}
	p, err := b.Start(context.Background(), "r1", ExecSpec{Argv: []string{"claude", "-p"}})
	if err != nil {
		t.Fatalf("claude has a stand-in: %v", err)
	}
	if code, err := p.Wait(); err != nil || code != 0 {
		t.Fatalf("stand-in exit %d, %v", code, err)
	}
}

// Env scripts the processes the fake starts without touching the test
// process's environment, which parallel tests share; the turn's own
// ExecSpec.Env still wins, as it does over the process environment.
func TestFakeEnvLayersOverProcessEnv(t *testing.T) {
	t.Parallel()
	b := &Fake{Dir: t.TempDir(), Env: func() []string {
		return []string{"FAKE_ENV_PROBE=from-fake", "PATH=/fake/bin:/usr/bin:/bin", "FAKE_ENV_SPEC=from-fake"}
	}}
	ctx := context.Background()
	if err := b.EnsureWorkspace(ctx, "env-1"); err != nil {
		t.Fatal(err)
	}
	p, err := b.Start(ctx, "env-1", ExecSpec{
		Argv: []string{"sh", "-c", `printf '%s|%s|%s' "$FAKE_ENV_PROBE" "$PATH" "$FAKE_ENV_SPEC"`},
		Env:  map[string]string{"FAKE_ENV_SPEC": "from-spec"},
	})
	if err != nil {
		t.Fatal(err)
	}
	out, err := io.ReadAll(p.Stdout())
	if err != nil {
		t.Fatal(err)
	}
	if code, err := p.Wait(); err != nil || code != 0 {
		t.Fatalf("sh exit %d, %v", code, err)
	}
	if want := "from-fake|/fake/bin:/usr/bin:/bin|from-spec"; string(out) != want {
		t.Fatalf("child env = %q, want %q", out, want)
	}
	if os.Getenv("FAKE_ENV_PROBE") != "" {
		t.Fatal("Env leaked into the test process")
	}
}

func TestFakeStdinRoundTrip(t *testing.T) {
	t.Parallel()
	b := &Fake{Dir: t.TempDir()}
	ctx := context.Background()
	if err := b.EnsureWorkspace(ctx, "stdin-1"); err != nil {
		t.Fatal(err)
	}
	p, err := b.Start(ctx, "stdin-1", ExecSpec{Argv: []string{"cat"}})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := io.WriteString(p.Stdin(), "hello stdin\n"); err != nil {
		t.Fatal(err)
	}
	if err := p.Stdin().Close(); err != nil {
		t.Fatal(err)
	}
	out, err := io.ReadAll(p.Stdout())
	if err != nil {
		t.Fatal(err)
	}
	if code, err := p.Wait(); err != nil || code != 0 {
		t.Fatalf("cat exit %d, %v", code, err)
	}
	if c, ok := p.(io.Closer); ok {
		_ = c.Close()
	}
	if string(out) != "hello stdin\n" {
		t.Fatalf("stdout = %q, want %q", out, "hello stdin\n")
	}
}
