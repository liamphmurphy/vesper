package runner

import (
	"context"
	"encoding/json"
	"io"
	"log/slog"
	"strings"
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/playground"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

type stubRunPTYBackend struct {
	*Fake
	headSha   string
	branch    string
	numstat   string
	porcelain string
	diff      string
	reverted  bool
}

func (s *stubRunPTYBackend) OpenRunPTY(_ context.Context, _, _ string, _, _ int) (DevPTY, error) {
	return &noopDevPTY{}, nil
}

func (s *stubRunPTYBackend) ExecRunGit(_ context.Context, _, _, script string) (string, int, error) {
	switch {
	case strings.Contains(script, "git rev-parse --abbrev-ref"):
		return s.branch + "\n", 0, nil
	case strings.Contains(script, "git rev-parse HEAD"):
		return s.headSha + "\n", 0, nil
	case strings.Contains(script, "git diff --numstat"):
		return s.numstat, 0, nil
	case strings.Contains(script, "git status --porcelain"):
		return s.porcelain, 0, nil
	case strings.Contains(script, "git diff --no-color"):
		return s.diff, 0, nil
	case strings.Contains(script, "git checkout -- ."):
		s.reverted = true
		s.numstat = ""
		s.porcelain = ""
		s.diff = ""
		return "", 0, nil
	default:
		return "", 0, nil
	}
}

type noopDevPTY struct{}

func (n *noopDevPTY) Read(_ []byte) (int, error)               { return 0, io.EOF }
func (n *noopDevPTY) Write(p []byte) (int, error)              { return len(p), nil }
func (n *noopDevPTY) Resize(_ context.Context, _, _ int) error { return nil }
func (n *noopDevPTY) Close() error                             { return nil }

func TestResolveRunWorkDir(t *testing.T) {
	t.Parallel()
	if got := resolveRunWorkDir(""); got != "/workspace" {
		t.Fatalf("empty = %q", got)
	}
	if got := resolveRunWorkDir("repo-a"); got != "/workspace/repo-a" {
		t.Fatalf("relative = %q", got)
	}
	if got := resolveRunWorkDir("/workspace/sub"); got != "/workspace/sub" {
		t.Fatalf("absolute = %q", got)
	}
}

func TestStepIntoRunAttachRevertAndHandBack(t *testing.T) {
	t.Parallel()
	pool := testdb.New(t)
	ctx := context.Background()
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: true, Artifacts: &artifacts.Service{Pool: pool}}); err != nil {
		t.Fatal(err)
	}
	q := store.New(pool)
	me, err := q.GetLocalUser(ctx)
	if err != nil {
		t.Fatal(err)
	}
	assistant, err := agents.EnsureAssistant(ctx, q, me.WorkspaceID)
	if err != nil {
		t.Fatal(err)
	}
	runRow, err := q.CreateRun(ctx, store.CreateRunParams{
		WorkspaceID:  me.WorkspaceID,
		AgentID:      assistant.ID,
		Mode:         "managed",
		State:        "running",
		ResolvedSpec: []byte(`{}`),
		Harness:      "claude-code",
		Model:        "opus",
		Purpose:      "chat",
	})
	if err != nil {
		t.Fatal(err)
	}
	chat, err := q.CreateChatSession(ctx, store.CreateChatSessionParams{
		WorkspaceID: me.WorkspaceID,
		Title:       "Fix race",
		CreatedBy:   me.ID,
		AgentID:     assistant.ID,
		Harness:     "claude-code",
		Model:       "opus",
	})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := pool.Exec(ctx, `UPDATE chat_sessions SET current_run_id = $1 WHERE id = $2`, runRow.ID, chat.ID); err != nil {
		t.Fatal(err)
	}

	stub := &stubRunPTYBackend{
		Fake:      &Fake{},
		headSha:   "8f31c2a999",
		branch:    "fix/microvm-resume-race",
		numstat:   "8\t2\tserver/internal/runner/microvm_pool.go\n",
		porcelain: " M server/internal/runner/microvm_pool.go\n",
		diff:      "+vm.leaseOwner = \"\"\n",
	}
	gw := &playground.Gateway{}
	r := &Runner{
		Pool:    pool,
		Backend: stub,
		Log:     slog.Default(),
		Cfg:     Config{ID: "test-runner"},
		playgrounds: &playgroundHost{
			gateway: gw,
			ports:   map[uuid.UUID]int{},
			busy:    map[uuid.UUID]bool{},
			free:    []int{19881, 19882},
		},
	}

	// 1. Attach captures base_sha, increments checkpoint_seq, and binds a PTY port.
	attachAct := "attach"
	if _, err := q.UpsertChatDevSessionAction(ctx, store.UpsertChatDevSessionActionParams{
		ChatID: chat.ID, WorkspaceID: me.WorkspaceID, UserID: me.ID, RunID: &runRow.ID,
		RepoUrl: "https://github.com/liamphmurphy/vesper.git", RepoDir: ".", Branch: "",
		State: "attaching", Action: &attachAct, ActionPayload: []byte("{}"),
	}); err != nil {
		t.Fatal(err)
	}
	claimed, err := q.ClaimChatDevSessionAction(ctx, store.ClaimChatDevSessionActionParams{})
	if err != nil {
		t.Fatal(err)
	}
	r.runChatDevSessionAction(ctx, claimed)

	got, err := q.GetChatDevSession(ctx, chat.ID)
	if err != nil {
		t.Fatal(err)
	}
	if got.State != "attached" || got.Port == nil || *got.Port != 19881 || got.BaseSha != "8f31c2a999" || got.CheckpointSeq != 1 {
		t.Fatalf("after attach = %+v", got)
	}

	// 2. Hand back computes diff, persists last_handoff_diff, releases port, and posts handoff message.
	hbAct := "hand_back"
	payload, _ := json.Marshal(runs.HandBackPayload{Message: "Cleared leaseOwner manually", RunGates: false})
	if _, err := q.UpsertChatDevSessionAction(ctx, store.UpsertChatDevSessionActionParams{
		ChatID: chat.ID, WorkspaceID: me.WorkspaceID, UserID: me.ID, RunID: &runRow.ID,
		RepoUrl: got.RepoUrl, RepoDir: ".", Branch: got.Branch,
		State: "handing_back", Action: &hbAct, ActionPayload: payload,
	}); err != nil {
		t.Fatal(err)
	}
	claimedHB, err := q.ClaimChatDevSessionAction(ctx, store.ClaimChatDevSessionActionParams{})
	if err != nil {
		t.Fatal(err)
	}
	r.runChatDevSessionAction(ctx, claimedHB)

	afterHB, err := q.GetChatDevSession(ctx, chat.ID)
	if err != nil {
		t.Fatal(err)
	}
	if afterHB.State != "stopped" || afterHB.Port != nil || !strings.Contains(afterHB.LastHandoffDiff, "leaseOwner") || afterHB.LastHandoffAt == nil {
		t.Fatalf("after hand_back = %+v", afterHB)
	}
}
