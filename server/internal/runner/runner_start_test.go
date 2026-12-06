package runner_test

import (
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/runner"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

func TestWorkspaceRecordedAndSweptWhenSetupFails(t *testing.T) {
	t.Parallel()
	e := setup(t)
	e.runner.Backend = &setupScriptBackend{
		Backend: e.runner.Backend,
		script:  "echo setup-boom >&2; exit 1",
		started: make(chan runner.Process, 4),
	}

	// Ticket run whose setup fails must still record workspace_volume so its
	// allocated workspace is tracked rather than orphaned.
	e.assign("PAY-214")
	e.dispatch("PAY-214")
	e.runner.Tick(e.ctx)
	e.runner.Wait()

	ticketRun := e.run("PAY-214")
	if ticketRun.State != "failed" {
		t.Fatalf("ticket run state = %q, want failed", ticketRun.State)
	}
	if ticketRun.WorkspaceVolume == nil || *ticketRun.WorkspaceVolume != ticketRun.ID.String() {
		t.Fatalf("ticket run workspace_volume = %v, want %q", ticketRun.WorkspaceVolume, ticketRun.ID.String())
	}

	// Chat run whose setup fails must record workspace_volume so that when it
	// ends (e.g. cancelled or expired), Sweep removes its workspace disks.
	chat := e.startChat("Setup failure chat")
	e.runner.Tick(e.ctx)
	e.runner.Wait()

	chatRun := e.chatRun(chat.ID)
	if chatRun.WorkspaceVolume == nil || *chatRun.WorkspaceVolume != chatRun.ID.String() {
		t.Fatalf("chat run workspace_volume = %v, want %q", chatRun.WorkspaceVolume, chatRun.ID.String())
	}
	if has, err := e.runner.Backend.HasWorkspace(e.ctx, chatRun.ID.String()); err != nil || !has {
		t.Fatalf("expected workspace to exist before sweep: has=%v err=%v", has, err)
	}

	if _, err := e.q.SetRunState(e.ctx, store.SetRunStateParams{ID: chatRun.ID, State: "cancelled"}); err != nil {
		t.Fatal(err)
	}
	e.runner.Sweep(e.ctx)

	if has, err := e.runner.Backend.HasWorkspace(e.ctx, chatRun.ID.String()); err != nil || has {
		t.Fatalf("expected Sweep to remove workspace for failed/cancelled chat setup: has=%v err=%v", has, err)
	}
	if after := e.runByID(chatRun.ID); after.WorkspaceVolume != nil {
		t.Fatalf("expected workspace_volume to be cleared after Sweep, got %q", *after.WorkspaceVolume)
	}
}
