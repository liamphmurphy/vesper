package runs

import (
	"encoding/json"
	"strings"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/memory"
	"github.com/liamphmurphy/vesper/server/internal/personas"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

func TestSpaceCoordinatorEnableSpawnLifecycleAndConcurrency(t *testing.T) {
	f := newChatFixture(t)
	o := personas.Owner{WorkspaceID: f.ws, UserID: f.user}
	ps := &personas.Service{Pool: f.rs.Pool}
	canCode := true
	judy, err := ps.Create(f.ctx, o, personas.NewInput{Name: "Judy", Code: &canCode})
	if err != nil {
		t.Fatal(err)
	}
	iris, err := ps.Create(f.ctx, o, personas.NewInput{Name: "Iris"})
	if err != nil {
		t.Fatal(err)
	}

	name := "Vesper"
	enabled := true
	maxParallel := 2
	budget := int64(10_000)
	sp, err := f.rs.CreateSpace(f.ctx, f.ws, f.user, SpaceInput{
		Name:                          &name,
		PersonaID:                     &judy.ID,
		CoordinatorEnabled:            &enabled,
		CoordinatorMaxParallel:        &maxParallel,
		CoordinatorThreadBudgetTokens: &budget,
	})
	if err != nil {
		t.Fatal(err)
	}
	if sp.CoordinatorChatID == nil {
		t.Fatal("enabling Space Coordinator must create and pin coordinator_chat_id")
	}
	coordID := *sp.CoordinatorChatID

	// Starting a turn on the Coordinator chat creates a run with
	// purpose = 'space_coordinator' and an orchestration-only spec (even though Judy has CanCode).
	if _, err := f.rs.PostChatMessage(f.ctx, f.ws, f.user, coordID, ChatMessageInput{Body: "Kick off parallel work"}); err != nil {
		t.Fatal(err)
	}
	coordChat := f.chat(t, coordID)
	if coordChat.CurrentRunID == nil {
		t.Fatal("coordinator chat did not create a run")
	}
	coordRun, err := f.q.GetRun(f.ctx, store.GetRunParams{ID: *coordChat.CurrentRunID, WorkspaceID: f.ws})
	if err != nil {
		t.Fatal(err)
	}
	if coordRun.Purpose != PurposeSpaceCoordinator {
		t.Fatalf("coordinator run purpose = %q, want %q", coordRun.Purpose, PurposeSpaceCoordinator)
	}
	coordSpec, err := Spec(coordRun)
	if err != nil {
		t.Fatal(err)
	}
	if coordSpec.Mode("repo:write") != agentdef.Denied || coordSpec.HarnessOptions["readonly"] != "true" {
		t.Fatalf("coordinator spec must be orchestration-only, got scopes=%+v opts=%+v", coordSpec.Scopes, coordSpec.HarnessOptions)
	}

	// Spawn child 1 defaulting to the Space's persona (Judy) with explicit fast tier.
	c1, err := f.rs.SpawnSpaceThread(f.ctx, f.ws, f.user, coordID, SpawnSpaceThreadInput{
		Title: "Fix migration bug",
		Brief: "Inspect 00242 and add regression test.",
		Tier:  CoordinatorTierFast,
	})
	if err != nil {
		t.Fatal(err)
	}
	if c1.PersonaID == nil || *c1.PersonaID != judy.ID {
		t.Fatalf("child 1 persona = %v, want Space default Judy (%s)", c1.PersonaID, judy.ID)
	}
	if c1.TokenBudgetCap == nil || *c1.TokenBudgetCap != budget {
		t.Fatalf("child 1 budget cap = %v, want inherited %d", c1.TokenBudgetCap, budget)
	}
	child1Chat := f.chat(t, c1.ChatID)
	if child1Chat.ParentChatID != nil {
		t.Fatal("coordinator child must NOT set parent_chat_id (reserved for read-only asides)")
	}
	if child1Chat.ParentCoordinatorChatID == nil || *child1Chat.ParentCoordinatorChatID != coordID {
		t.Fatalf("child 1 parent_coordinator_chat_id = %v, want %s", child1Chat.ParentCoordinatorChatID, coordID)
	}
	// Child 1 keeps Judy's coding capability (not stripped like an aside).
	child1Run, err := f.q.GetRun(f.ctx, store.GetRunParams{ID: *child1Chat.CurrentRunID, WorkspaceID: f.ws})
	if err != nil {
		t.Fatal(err)
	}
	child1Spec, err := Spec(child1Run)
	if err != nil {
		t.Fatal(err)
	}
	if child1Run.Purpose != PurposeChat || child1Spec.Mode("repo:write") != agentdef.Allowed {
		t.Fatalf("child 1 run purpose=%q repo:write=%s, want chat + allowed", child1Run.Purpose, child1Spec.Mode("repo:write"))
	}

	// Spawn child 2 using cross-persona override (Iris by name).
	c2, err := f.rs.SpawnSpaceThread(f.ctx, f.ws, f.user, coordID, SpawnSpaceThreadInput{
		Title:   "Research API docs",
		Brief:   "Compare rate-limit headers.",
		Persona: "Iris",
		Tier:    CoordinatorTierAuto,
	})
	if err != nil {
		t.Fatal(err)
	}
	if c2.PersonaID == nil || *c2.PersonaID != iris.ID {
		t.Fatalf("child 2 persona = %v, want Iris (%s)", c2.PersonaID, iris.ID)
	}

	// Third concurrent child must be refused by coordinator_max_parallel = 2.
	if _, err := f.rs.SpawnSpaceThread(f.ctx, f.ws, f.user, coordID, SpawnSpaceThreadInput{
		Title: "Third worker",
		Brief: "Should hit concurrency cap.",
	}); err == nil || !strings.Contains(err.Error(), "at most 2 parallel child threads") {
		t.Fatalf("third spawn err = %v, want concurrency cap conflict", err)
	}

	// ListSpaceThreads returns both children and active count = 2.
	list, err := f.rs.ListSpaceThreads(f.ctx, f.ws, f.user, sp.ID, nil, 50)
	if err != nil {
		t.Fatal(err)
	}
	if list.ActiveCount != 2 || len(list.Threads) != 2 {
		t.Fatalf("ListSpaceThreads = active:%d len:%d, want 2/2", list.ActiveCount, len(list.Threads))
	}

	// Simulate child 1 finishing a turn cleanly under budget: silent completion (no Coordinator message added).
	coordCountBefore, err := f.q.CountChatHistory(f.ctx, coordID)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := f.q.AddRunUsage(f.ctx, store.AddRunUsageParams{ID: child1Run.ID, InputTokens: 2000, OutputTokens: 500}); err != nil {
		t.Fatal(err)
	}
	// Record an untrusted mail tool call on child 1 to verify taint propagation into digest.
	rawEv, _ := json.Marshal(map[string]any{"tool": "mail_read_thread"})
	if err := f.q.AddRunEvent(f.ctx, store.AddRunEventParams{RunID: child1Run.ID, Type: "tool_call", Payload: rawEv}); err != nil {
		t.Fatal(err)
	}
	paused, err := RecordCoordinatorChildTurnFinish(f.ctx, f.q, child1Chat, CoordinatorTurnFinishInput{
		Replied:     true,
		Reply:       "Fixed migration and verified tests.",
		CodeChanges: []byte(`[{"path":"server/migrations/00242_space_coordinator.sql"}]`),
		Branches:    []string{"fix/migration"},
	})
	if err != nil || paused {
		t.Fatalf("RecordCoordinatorChildTurnFinish paused=%v err=%v", paused, err)
	}
	coordCountAfter, err := f.q.CountChatHistory(f.ctx, coordID)
	if err != nil {
		t.Fatal(err)
	}
	if coordCountAfter != coordCountBefore {
		t.Fatalf("silent child completion posted %d unexpected messages to Coordinator", coordCountAfter-coordCountBefore)
	}

	// Digest captures outcome, changed files, tokens, and taint provenance.
	dig, err := f.rs.ReadThreadDigest(f.ctx, f.ws, f.user, sp.ID, c1.ChatID, false, 2)
	if err != nil {
		t.Fatal(err)
	}
	if dig.CoordinatorState != CoordinatorStateReadyForReview || dig.TokensUsed != 2500 || !dig.Tainted || len(dig.TaintSources) != 1 || dig.TaintSources[0] != "mail_read_thread" {
		t.Fatalf("digest = %+v", dig)
	}
	if dig.Digest == nil || len(dig.Digest.FilesChanged) != 1 || dig.Digest.FilesChanged[0] != "server/migrations/00242_space_coordinator.sql" {
		t.Fatalf("digest detail = %+v", dig.Digest)
	}

	// Coordinator can mark reviewed child 1 resolved; slot opens up for a 3rd spawn.
	if _, err := f.rs.UpdateSpaceThreadState(f.ctx, f.ws, f.user, coordID, c1.ChatID, CoordinatorStateResolved, "Reviewed and merged"); err != nil {
		t.Fatal(err)
	}
	if _, err := f.rs.SpawnSpaceThread(f.ctx, f.ws, f.user, coordID, SpawnSpaceThreadInput{
		Title: "Third worker after resolve",
		Brief: "Now allowed.",
	}); err != nil {
		t.Fatalf("spawn after resolving slot failed: %v", err)
	}
}

func TestSpaceCoordinatorBudgetPauseApprovalsAndMemoryProposals(t *testing.T) {
	f := newChatFixture(t)
	name := "Infra"
	enabled := true
	budget := int64(5_000)
	sp, err := f.rs.CreateSpace(f.ctx, f.ws, f.user, SpaceInput{
		Name:                          &name,
		CoordinatorEnabled:            &enabled,
		CoordinatorThreadBudgetTokens: &budget,
	})
	if err != nil {
		t.Fatal(err)
	}
	coordID := *sp.CoordinatorChatID

	childRes, err := f.rs.SpawnSpaceThread(f.ctx, f.ws, f.user, coordID, SpawnSpaceThreadInput{
		Title: "Heavy refactor",
		Brief: "Refactor query planner.",
	})
	if err != nil {
		t.Fatal(err)
	}
	childChat := f.chat(t, childRes.ChatID)
	runID := *childChat.CurrentRunID

	// Exceeding soft token cap post-turn flips child to paused_budget and surfaces in Needs You with space_id.
	if _, err := f.q.AddRunUsage(f.ctx, store.AddRunUsageParams{ID: runID, InputTokens: 4500, OutputTokens: 1200}); err != nil {
		t.Fatal(err)
	}
	paused, err := RecordCoordinatorChildTurnFinish(f.ctx, f.q, childChat, CoordinatorTurnFinishInput{
		Replied: true,
		Reply:   "Halfway through refactor.",
	})
	if err != nil || !paused {
		t.Fatalf("expected budget pause, got paused=%v err=%v", paused, err)
	}

	// Both PostChatMessage and SteerSpaceThread must refuse while paused_budget.
	if _, err := f.rs.PostChatMessage(f.ctx, f.ws, f.user, childChat.ID, ChatMessageInput{Body: "keep going"}); err == nil || !strings.Contains(err.Error(), "paused on its token budget") {
		t.Fatalf("PostChatMessage on paused_budget = %v, want conflict", err)
	}
	if _, err := f.rs.SteerSpaceThread(f.ctx, f.ws, f.user, coordID, childChat.ID, "keep going"); err == nil || !strings.Contains(err.Error(), "paused on its token budget") {
		t.Fatalf("SteerSpaceThread on paused_budget = %v, want conflict", err)
	}
	if _, err := f.rs.UpdateSpaceThreadState(f.ctx, f.ws, f.user, coordID, childChat.ID, CoordinatorStateResolved, ""); err == nil {
		t.Fatal("UpdateSpaceThreadState should refuse while paused_budget")
	}

	// Needs You inbox filtered by space_id surfaces the budget_paused item with chat_id + space_id.
	inbox, err := f.q.ListInbox(f.ctx, store.ListInboxParams{WorkspaceID: f.ws, UserID: f.user, SpaceID: &sp.ID})
	if err != nil {
		t.Fatal(err)
	}
	foundBudget := false
	for _, it := range inbox {
		if it.Kind == "budget_paused" && it.ChatID != nil && *it.ChatID == childChat.ID && it.SpaceID != nil && *it.SpaceID == sp.ID {
			foundBudget = true
		}
	}
	if !foundBudget {
		t.Fatalf("ListInbox(space_id) missing budget_paused item: %+v", inbox)
	}

	// Person continues with +10,000 tokens: cap rises above current spend (5700 + 10000 = 15700) and state unlocks.
	continued, err := f.rs.DecidePausedBudgetThread(f.ctx, f.ws, f.user, sp.ID, childChat.ID, BudgetDecisionInput{
		Action:    "continue",
		AddTokens: 10_000,
	})
	if err != nil {
		t.Fatal(err)
	}
	if continued.TokenBudgetCap == nil || *continued.TokenBudgetCap != 15_700 || deref(continued.CoordinatorState) != CoordinatorStateReadyForReview {
		t.Fatalf("continued thread cap=%v state=%v", continued.TokenBudgetCap, continued.CoordinatorState)
	}

	// Pending approval on child thread forces waiting_on_you and blocks Coordinator steer/resolve.
	if _, err := f.q.SetChatRunState(f.ctx, store.SetChatRunStateParams{ID: childChat.ID, CurrentRunID: &runID, State: "idle"}); err != nil {
		t.Fatal(err)
	}
	ap, err := f.q.CreateApproval(f.ctx, store.CreateApprovalParams{
		WorkspaceID: f.ws, RunID: runID, ChatID: &childChat.ID, AgentID: childChat.AgentID,
		Scope: "repo:push", ActionSummary: "Push branch", ActionDetail: []byte(`{}`), RiskSummary: "Push to remote",
	})
	if err != nil {
		t.Fatal(err)
	}
	if err := SyncCoordinatorChildState(f.ctx, f.q, childChat.ID); err != nil {
		t.Fatal(err)
	}
	if got := deref(f.chat(t, childChat.ID).CoordinatorState); got != CoordinatorStateWaitingOnYou {
		t.Fatalf("state after pending approval = %q, want waiting_on_you", got)
	}
	if _, err := f.rs.SteerSpaceThread(f.ctx, f.ws, f.user, coordID, childChat.ID, "go ahead"); err == nil || !strings.Contains(err.Error(), "waiting on the person's approval") {
		t.Fatalf("SteerSpaceThread while waiting_on_you = %v, want approval conflict", err)
	}
	if _, err := f.rs.UpdateSpaceThreadState(f.ctx, f.ws, f.user, coordID, childChat.ID, CoordinatorStateResolved, ""); err == nil {
		t.Fatal("UpdateSpaceThreadState should refuse while pending approvals exist")
	}

	// Resolving the approval returns the idle child to ready_for_review.
	if _, err := f.q.DecideApproval(f.ctx, store.DecideApprovalParams{ID: ap.ID, State: "approved", DecidedByUserID: &f.user}); err != nil {
		t.Fatal(err)
	}
	if err := SyncCoordinatorChildState(f.ctx, f.q, childChat.ID); err != nil {
		t.Fatal(err)
	}
	if got := deref(f.chat(t, childChat.ID).CoordinatorState); got != CoordinatorStateReadyForReview {
		t.Fatalf("state after resolving approval = %q, want ready_for_review", got)
	}

	// Space memory proposal surfaces in Needs You and writes to Space memory only on approval.
	prop, err := f.rs.ProposeSpaceMemory(f.ctx, f.ws, f.user, coordID, nil, "Always run sqlc after migrations", "Run make gen after touching migrations.", "Avoids CI codegen failures")
	if err != nil {
		t.Fatal(err)
	}
	inbox2, err := f.q.ListInbox(f.ctx, store.ListInboxParams{WorkspaceID: f.ws, UserID: f.user, SpaceID: &sp.ID})
	if err != nil {
		t.Fatal(err)
	}
	foundProp := false
	for _, it := range inbox2 {
		if it.Kind == "space_memory_proposal" && it.SpaceID != nil && *it.SpaceID == sp.ID {
			foundProp = true
		}
	}
	if !foundProp {
		t.Fatalf("ListInbox(space_id) missing space_memory_proposal: %+v", inbox2)
	}
	decided, err := f.rs.DecideSpaceMemoryProposal(f.ctx, f.ws, f.user, sp.ID, prop.ID, true)
	if err != nil {
		t.Fatal(err)
	}
	if decided.State != "approved" || decided.MemoryID == nil {
		t.Fatalf("decided proposal = %+v, want approved with memory_id", decided)
	}
	m, err := memory.New(f.q).Get(f.ctx, memory.Owner{WorkspaceID: f.ws, UserID: f.user, SpaceID: &sp.ID}, *decided.MemoryID)
	if err != nil || m.Title != "Always run sqlc after migrations" || m.SpaceID == nil || *m.SpaceID != sp.ID {
		t.Fatalf("saved space memory = %+v err=%v", m, err)
	}
}
