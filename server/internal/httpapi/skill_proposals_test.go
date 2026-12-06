package httpapi

import (
	"context"
	"net/http"
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/skillproposals"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

func TestSkillProposalApprovePersistsActiveSkillsAndMergesOverrides(t *testing.T) {
	t.Parallel()
	e := newChatEnv(t)
	ctx := context.Background()
	ws := e.me.WorkspaceID

	svc := skillproposals.NewService(e.pool)
	spaceID := uuid.New()

	// 1. Space-scoped proposal shows in Inbox as Needs You, then activates into active_skills on approve.
	spaceProp, err := svc.Propose(ctx, skillproposals.ProposeRequest{
		WorkspaceID:     ws,
		Kind:            "auto_mined",
		Scope:           "space",
		TargetID:        spaceID.String(),
		Name:            "space-playbook",
		Description:     "Space playbook for Vesper",
		Body:            "Always run gofmt before committing.",
		SourceKind:      "pr_gate_remediation",
		EvidenceSummary: "Lint failed -> fixed with gofmt",
	})
	if err != nil {
		t.Fatalf("Propose space: %v", err)
	}

	inbox := e.want("GET", "/inbox", nil, http.StatusOK)
	foundInInbox := false
	for _, raw := range inbox["items"].([]any) {
		it := raw.(map[string]any)
		if it["id"] == "skill_proposal:"+spaceProp.ID.String() {
			foundInInbox = true
			if it["kind"] != "skill_proposal" || it["needs_you"] != true {
				t.Fatalf("unexpected skill_proposal inbox item: %+v", it)
			}
		}
	}
	if !foundInInbox {
		t.Fatalf("expected pending skill proposal %s in /inbox", spaceProp.ID)
	}

	e.want("POST", "/skill-proposals/"+spaceProp.ID.String()+"/approve", nil, http.StatusOK)

	activeResp := e.want("GET", "/active-skills?scope=space&target_id="+spaceID.String(), nil, http.StatusOK)
	skills := activeResp["skills"].([]any)
	if len(skills) != 1 || skills[0].(map[string]any)["name"] != "space-playbook" {
		t.Fatalf("expected approved space skill in /active-skills, got %+v", skills)
	}
	skillID := skills[0].(map[string]any)["id"].(string)

	// Disabling removes it from active-skills.
	e.want("DELETE", "/active-skills/"+skillID, nil, http.StatusOK)
	afterDisable := e.want("GET", "/active-skills?scope=space&target_id="+spaceID.String(), nil, http.StatusOK)
	if len(afterDisable["skills"].([]any)) != 0 {
		t.Fatalf("expected disabled skill gone, got %+v", afterDisable)
	}

	// 2. Two sequential project proposals merge into agentdef.Override without clobbering earlier skills or instructions.
	agentList, err := e.q.ListAgents(ctx, ws)
	if err != nil || len(agentList) == 0 {
		t.Fatalf("ListAgents: %v (len=%d)", err, len(agentList))
	}
	agentHandle := agentList[0].Handle
	agSvc := &agents.Service{Pool: e.pool}
	if err := agSvc.SetOverride(ctx, ws, e.me.ID, agentHandle, "PAY", agentdef.Override{
		InstructionsAppend: "keep-this-append",
	}); err != nil {
		t.Fatalf("seed override: %v", err)
	}

	p1, err := svc.Propose(ctx, skillproposals.ProposeRequest{
		WorkspaceID: ws, Scope: "project", TargetID: agentHandle, ProjectKey: "PAY",
		Name: "first-skill", Description: "first", Body: "body-1",
	})
	if err != nil {
		t.Fatalf("Propose p1: %v", err)
	}
	p2, err := svc.Propose(ctx, skillproposals.ProposeRequest{
		WorkspaceID: ws, Scope: "project", TargetID: agentHandle, ProjectKey: "PAY",
		Name: "second-skill", Description: "second", Body: "body-2",
	})
	if err != nil {
		t.Fatalf("Propose p2: %v", err)
	}
	e.want("POST", "/skill-proposals/"+p1.ID.String()+"/approve", nil, http.StatusOK)
	e.want("POST", "/skill-proposals/"+p2.ID.String()+"/approve", nil, http.StatusOK)

	ag, err := e.q.GetAgentByHandle(ctx, store.GetAgentByHandleParams{WorkspaceID: ws, Handle: agentHandle})
	if err != nil {
		t.Fatalf("GetAgentByHandle: %v", err)
	}
	pr, err := e.q.GetProjectByKey(ctx, store.GetProjectByKeyParams{WorkspaceID: ws, Key: "PAY"})
	if err != nil {
		t.Fatalf("GetProjectByKey: %v", err)
	}
	ovRow, err := e.q.GetOverride(ctx, store.GetOverrideParams{AgentID: ag.ID, ProjectID: pr.ID})
	if err != nil {
		t.Fatalf("GetOverride: %v", err)
	}
	ov, err := agents.DecodeOverride(ovRow.Spec)
	if err != nil {
		t.Fatalf("DecodeOverride: %v", err)
	}
	if ov.InstructionsAppend != "keep-this-append" || len(ov.SkillsAdd) != 2 {
		t.Fatalf("expected merged override keeping append and both skills, got %+v", ov)
	}

	// 3. Reject persists reject_reason.
	p3, err := svc.Propose(ctx, skillproposals.ProposeRequest{
		WorkspaceID: ws, Scope: "workspace", Name: "noisy-skill", Description: "noisy", Body: "body",
	})
	if err != nil {
		t.Fatalf("Propose p3: %v", err)
	}
	rej := e.want("POST", "/skill-proposals/"+p3.ID.String()+"/reject", map[string]any{"reason": "Too narrow"}, http.StatusOK)
	prop := rej["proposal"].(map[string]any)
	if prop["status"] != "rejected" || prop["reject_reason"] != "Too narrow" {
		t.Fatalf("unexpected rejected proposal: %+v", prop)
	}

	// 4. Manual skill mining trigger and rollback hook enqueue skill_mining_jobs.
	createdChat := e.want("POST", "/chats", map[string]any{"title": "Mining API Test"}, http.StatusCreated)
	chatID := createdChat["id"].(string)

	trig := e.want("POST", "/skill-mining-jobs/trigger", map[string]any{
		"chat_id": chatID,
		"note":    "Extract Go test flags",
	}, http.StatusOK)
	if trig["created"] != true {
		t.Fatalf("expected manual trigger created=true, got %+v", trig)
	}
	jobList := e.want("GET", "/skill-mining-jobs?chat_id="+chatID, nil, http.StatusOK)
	jobs := jobList["jobs"].([]any)
	if len(jobs) != 1 || jobs[0].(map[string]any)["source_kind"] != "manual" {
		t.Fatalf("expected 1 manual mining job, got %+v", jobs)
	}

	// Checkpoint rollback automatically enqueues a turn_rollback skill mining job.
	cpResp := e.want("POST", "/chats/"+chatID+"/checkpoints", map[string]any{
		"turn_index": 2,
	}, http.StatusOK)
	cpID := cpResp["checkpoint"].(map[string]any)["id"].(string)
	e.want("POST", "/checkpoints/"+cpID+"/rollback", map[string]any{}, http.StatusOK)

	jobList2 := e.want("GET", "/skill-mining-jobs?chat_id="+chatID, nil, http.StatusOK)
	jobs2 := jobList2["jobs"].([]any)
	foundRollback := false
	for _, raw := range jobs2 {
		if raw.(map[string]any)["source_kind"] == "turn_rollback" {
			foundRollback = true
		}
	}
	if !foundRollback {
		t.Fatalf("expected turn_rollback mining job after checkpoint rollback, got %+v", jobs2)
	}
}
