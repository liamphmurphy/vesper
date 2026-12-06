package agents_test

import (
	"context"
	"strings"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
	"github.com/liamphmurphy/vesper/server/internal/tracker"
)

// The Personal Assistant is created once per workspace, sidesteps a taken
// handle, and stays out of the roster and ticket work.
func TestEnsureAssistant(t *testing.T) {
	pool := testdb.New(t)
	ctx := context.Background()
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: true}); err != nil {
		t.Fatal(err)
	}
	q := store.New(pool)
	me, _ := q.GetLocalUser(ctx)
	ws := me.WorkspaceID
	svc := &agents.Service{Pool: pool}
	// Someone already uses @assistant for a ticket agent.
	if _, err := q.CreateAgent(ctx, store.CreateAgentParams{WorkspaceID: ws, Name: "Helper", Handle: "assistant", Status: "idle", Model: "fake"}); err != nil {
		t.Fatal(err)
	}

	a, err := agents.EnsureAssistant(ctx, q, ws)
	if err != nil || a.Kind != agents.KindAssistant || a.Handle != "personal-assistant" || a.CurrentDefinitionVersionID == nil {
		t.Fatalf("assistant = %+v, %v", a, err)
	}
	again, err := agents.EnsureAssistant(ctx, q, ws)
	if err != nil || again.ID != a.ID {
		t.Fatalf("second call = %+v, %v", again, err)
	}
	spec, _, err := agents.CurrentSpec(ctx, q, a)
	if err != nil || spec.Instructions != agents.AssistantInstructions || len(spec.Scopes) != 0 {
		t.Fatalf("assistant spec = %+v, %v", spec, err)
	}

	roster, err := q.ListAgents(ctx, ws)
	if err != nil {
		t.Fatal(err)
	}
	for _, r := range roster {
		if r.ID == a.ID {
			t.Fatal("the assistant is in the roster")
		}
	}
	if _, err := (&tracker.Service{Pool: pool}).Create(ctx, ws, tracker.UserActor(me.ID), tracker.NewTicket{ProjectKey: "PAY", Title: "For the assistant", AssigneeAgentID: &a.ID}); err == nil || !strings.Contains(err.Error(), "Personal Assistant") {
		t.Fatal("assigned a ticket to the assistant")
	}
	if _, err := svc.SaveDefinition(ctx, ws, me.ID, a.Handle, agents.Identity{Name: "PA"}, spec, "Edit it"); err == nil || !strings.Contains(err.Error(), "managed by Vesper") {
		t.Fatal("edited the assistant into a main agent")
	}
	if err := svc.Delete(ctx, ws, a.Handle); err == nil || !strings.Contains(err.Error(), "can't be deleted") {
		t.Fatal("deleted the assistant")
	}
}

// Coding chats are told how to look at a UI they changed and show it to the
// person; chats that can't code have no shell to take a screenshot with.
func TestAssistantCodingChatSaysHowToScreenshot(t *testing.T) {
	coding := agents.AssistantInstructionsFor(true, false, nil, false, false)
	if !strings.Contains(coding, agentdef.ScreenshotGuide) || !strings.Contains(coding, "compare-images") {
		t.Fatal("coding chat isn't told how to take and show a screenshot")
	}
	if !strings.Contains(coding, "sync_workspace_edits") {
		t.Fatal("coding chat isn't told how to inspect Step Into Run edits with sync_workspace_edits")
	}
	if strings.Contains(agents.AssistantInstructionsFor(false, false, nil, false, false), agentdef.ScreenshotGuide) {
		t.Fatal("a chat that can't code got the screenshot guide")
	}
}

// Every persona is told how to write interactive apps, whatever its capabilities.
// Coding chats batch independent lookups; chats that can't code aren't told to.
func TestAssistantCodingChatBatchesExploration(t *testing.T) {
	if !strings.Contains(agents.AssistantInstructionsFor(true, false, nil, false, false), agentdef.BatchExplorationGuide) {
		t.Fatal("coding chat is missing the batching guide")
	}
	if strings.Contains(agents.AssistantInstructionsFor(false, false, nil, false, false), agentdef.BatchExplorationGuide) {
		t.Fatal("a chat that can't code got the batching guide")
	}
}

func TestAssistantInstructionsInteractiveApps(t *testing.T) {
	for _, ins := range []string{agents.AssistantInstructions, agents.AssistantInstructionsFor(true, true, []string{"feat/x"}, true, false)} {
		if !strings.Contains(ins, "## Interactive apps") || !strings.Contains(ins, "fenced code block tagged app") || !strings.Contains(ins, "aren't just for coding") {
			t.Fatalf("instructions lack the interactive apps section:\n%s", ins)
		}
	}
}

// The chat turns a cell opening with ✅/⚠️/❌ into a status pill and a too-wide
// table into row cards; every harness has to hear that from the prompt.
func TestAssistantInstructionsTeachTableStatusPills(t *testing.T) {
	ins := agents.AssistantRichRepliesSection
	if !strings.Contains(ins, "Markdown tables: start a cell with ✅, ⚠️ or ❌") || !strings.Contains(ins, "one card per row") {
		t.Fatalf("rich replies section lacks the markdown table guidance:\n%s", ins)
	}
}

// The canvas section says when a mockup is a single svg canvas and when it is
// a design, so personas don't have to guess between the two tools.
func TestAssistantCanvasSectionRoutesMockupsAndDesigns(t *testing.T) {
	for _, want := range []string{"Mockup or design?", "design_create", "canvas_create with kind svg", "start with a single svg canvas"} {
		if !strings.Contains(agents.AssistantCanvasSection, want) {
			t.Errorf("canvas section lacks %q", want)
		}
	}
}

// Memory guidance keeps technical decisions and PR/branch logs out of personal
// memory and points them at Knowledge instead, without contradicting Knowledge
// with a blanket ban on writing the wiki.
func TestAssistantInstructionsMemoryVsKnowledge(t *testing.T) {
	for _, ins := range []string{agents.AssistantInstructions, agents.AssistantInstructionsFor(true, true, []string{"feat/x"}, true, false)} {
		for _, want := range []string{"technical or architecture decisions", "durable project knowledge belongs in Knowledge", "PR/branch/implementation logs"} {
			if !strings.Contains(ins, want) {
				t.Errorf("instructions lack %q", want)
			}
		}
		if strings.Contains(ins, "write the shared wiki") {
			t.Errorf("instructions still forbid writing the shared wiki")
		}
	}
}

func TestAssistantCodingChatChecksConflictsBeforePush(t *testing.T) {
	coding := agents.AssistantInstructionsFor(true, false, nil, false, false)
	for _, want := range []string{"check for conflicts against the target branch", "git merge origin/HEAD", "before calling request_push"} {
		if !strings.Contains(coding, want) {
			t.Errorf("coding instructions missing %q", want)
		}
	}
	nonCoding := agents.AssistantInstructionsFor(false, false, nil, false, false)
	if strings.Contains(nonCoding, "check for conflicts") {
		t.Errorf("non-coding instructions should not include git conflict instructions")
	}
}

func TestAssistantCodingChatAvoidsDuplicateGateRuns(t *testing.T) {
	coding := agents.AssistantInstructionsFor(true, false, nil, false, false)
	for _, want := range []string{
		"run only fast targeted tests while iterating",
		"let run_pr_gates execute the full gate suite",
		"staging reuses passing clean-worktree gate results",
	} {
		if !strings.Contains(coding, want) {
			t.Errorf("coding instructions missing %q", want)
		}
	}
	nonCoding := agents.AssistantInstructionsFor(false, false, nil, false, false)
	if strings.Contains(nonCoding, "run_pr_gates") {
		t.Errorf("non-coding instructions should not mention run_pr_gates")
	}
}

func TestAssistantInstructionsSpacesAndNoWorkReferences(t *testing.T) {
	for _, want := range []string{"list_spaces", "create_space"} {
		if !strings.Contains(agents.AssistantInstructions, want) {
			t.Errorf("AssistantInstructions missing %q", want)
		}
	}
	for name, section := range map[string]string{
		"AssistantInstructions":         agents.AssistantInstructions,
		"AssistantCanvasSection":        agents.AssistantCanvasSection,
		"AssistantWorkflowBuildSection": agents.AssistantWorkflowBuildSection,
	} {
		for _, bad := range []string{"ticket", "epic", "list_projects", "LAZYAGENTS"} {
			if strings.Contains(strings.ToLower(section), strings.ToLower(bad)) {
				t.Errorf("%s still mentions %q", name, bad)
			}
		}
	}
}

func TestAssistantKnowledgeSectionTeachesRichBlocks(t *testing.T) {
	for _, want := range []string{"Rich blocks in Knowledge", "statblock", "vesper-rich-blocks", "create_page or patch_page"} {
		if !strings.Contains(agents.AssistantKnowledgeSection, want) {
			t.Errorf("AssistantKnowledgeSection missing %q", want)
		}
	}
	if !strings.Contains(agents.RichBlocksPlaybook, "Knowledge pages") {
		t.Errorf("RichBlocksPlaybook should note that rich blocks render in Knowledge pages")
	}
}
