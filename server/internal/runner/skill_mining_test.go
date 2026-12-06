package runner_test

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"testing"
	"time"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/localmodel"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/skillproposals"
)

func fakeLocalExtractorServer(t *testing.T, replyJSON string) *httptest.Server {
	t.Helper()
	return httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "text/event-stream")
		chunk, _ := json.Marshal(map[string]any{
			"choices": []map[string]any{
				{"delta": map[string]any{"content": replyJSON}, "finish_reason": "stop"},
			},
		})
		_, _ = w.Write([]byte("data: " + string(chunk) + "\n\ndata: [DONE]\n\n"))
	}))
}

func TestSkillMiningWorkerStagesProposalAndRespectsGuards(t *testing.T) {
	t.Parallel()
	e := setup(t)

	// 1. LocalOnly job with no local provider configured skips cleanly.
	svc := skillproposals.NewService(e.pool)
	chat, err := e.runs.StartChat(e.ctx, e.ws, e.me.ID, runs.ChatInput{Title: "Skill Mining Test"})
	if err != nil {
		t.Fatalf("StartChat: %v", err)
	}
	localOnlyJob, created, err := svc.EnqueueMiningJob(e.ctx, skillproposals.EnqueueMiningJobRequest{
		WorkspaceID:   e.ws,
		ChatID:        &chat.ID,
		Harness:       agentdef.HarnessLocal,
		LocalOnly:     true,
		SourceKind:    "course_correction",
		SourceEventID: "corr:local-missing",
		RunAfter:      time.Now().Add(-time.Second),
		Payload:       skillproposals.MiningPayload{TriggerSummary: "Course correction"},
	})
	if err != nil || !created {
		t.Fatalf("EnqueueMiningJob localOnly: %v created=%v", err, created)
	}
	e.runner.Sweep(e.ctx)
	e.runner.Wait()

	jobs, err := svc.ListMiningJobs(e.ctx, e.ws, &chat.ID, 10)
	if err != nil || len(jobs) != 1 || jobs[0].ID != localOnlyJob.ID || jobs[0].Status != "skipped" || jobs[0].SkipReason != "local_only_no_model" {
		t.Fatalf("expected local_only_no_model skip, got %+v err=%v", jobs, err)
	}

	// 2. Configure local OpenAI-compatible extractor server returning a clean skill proposal.
	srv := fakeLocalExtractorServer(t, `{"action":"propose","scope":"space","name":"vesper-sql-errors","description":"Never discard SQL errors in Go","body":"Always check QueryRow/Query/Exec errors.","rationale":"PR gate rejected _ = Exec","evidence_summary":"forbidden_pattern -> handled error"}`)
	defer srv.Close()

	enabled := true
	lmSvc := &localmodel.Service{Pool: e.pool}
	if _, err := lmSvc.UpsertProvider(e.ctx, e.ws, localmodel.UpsertProviderInput{
		Name:         "Test Local Miner",
		Kind:         localmodel.KindOpenAICompat,
		BaseURL:      srv.URL + "/v1",
		DefaultModel: "qwen-fast",
		FastModel:    "qwen-fast",
		Enabled:      &enabled,
	}); err != nil {
		t.Fatalf("UpsertProvider: %v", err)
	}

	spaceID := uuid.New()
	minedJob, _, err := svc.EnqueueMiningJob(e.ctx, skillproposals.EnqueueMiningJobRequest{
		WorkspaceID:   e.ws,
		ChatID:        &chat.ID,
		SpaceID:       &spaceID,
		Harness:       agentdef.HarnessLocal,
		LocalOnly:     true,
		SourceKind:    "pr_gate_remediation",
		SourceEventID: "remediation:turn-42",
		RunAfter:      time.Now().Add(-time.Second),
		Payload: skillproposals.MiningPayload{
			TriggerSummary:    "PR gate failed then passed",
			FailureContext:    "no-swallowed-sql-errors failed on _ = pool.Exec",
			ResolutionSummary: "Checked error explicitly and re-ran gates.",
		},
	})
	if err != nil {
		t.Fatalf("EnqueueMiningJob mined: %v", err)
	}
	e.runner.Sweep(e.ctx)
	e.runner.Wait()

	jobs, err = svc.ListMiningJobs(e.ctx, e.ws, &chat.ID, 10)
	if err != nil {
		t.Fatalf("ListMiningJobs: %v", err)
	}
	var gotJob *skillproposals.MiningJob
	for i := range jobs {
		if jobs[i].ID == minedJob.ID {
			gotJob = &jobs[i]
		}
	}
	if gotJob == nil || gotJob.Status != "proposed" || gotJob.ProposalID == nil {
		t.Fatalf("expected minedJob proposed with proposal_id, got %+v", gotJob)
	}

	props, err := svc.List(e.ctx, e.ws, "pending")
	if err != nil || len(props) != 1 {
		t.Fatalf("List pending proposals = %+v err=%v", props, err)
	}
	p := props[0]
	if p.ID != *gotJob.ProposalID || p.Kind != "auto_mined" || p.Scope != "space" || p.TargetID != spaceID.String() || p.Name != "vesper-sql-errors" || p.SourceKind != "pr_gate_remediation" {
		t.Fatalf("unexpected auto_mined proposal: %+v", p)
	}

	// 3. Reject the proposal; a second identical friction event must be suppressed via fingerprint.
	if _, err := svc.ResolveWithReason(e.ctx, e.ws, p.ID, false, "Already handled by linter", nil); err != nil {
		t.Fatalf("ResolveWithReason reject: %v", err)
	}
	supJob, _, err := svc.EnqueueMiningJob(e.ctx, skillproposals.EnqueueMiningJobRequest{
		WorkspaceID:   e.ws,
		ChatID:        &chat.ID,
		SpaceID:       &spaceID,
		Harness:       agentdef.HarnessLocal,
		LocalOnly:     true,
		SourceKind:    "pr_gate_remediation",
		SourceEventID: "remediation:turn-43",
		RunAfter:      time.Now().Add(-time.Second),
		Payload:       skillproposals.MiningPayload{TriggerSummary: "Repeated gate fix"},
	})
	if err != nil {
		t.Fatalf("EnqueueMiningJob suppressed: %v", err)
	}
	e.runner.Sweep(e.ctx)
	e.runner.Wait()

	jobs, err = svc.ListMiningJobs(e.ctx, e.ws, &chat.ID, 10)
	if err != nil {
		t.Fatalf("ListMiningJobs after reject: %v", err)
	}
	var gotSup *skillproposals.MiningJob
	for i := range jobs {
		if jobs[i].ID == supJob.ID {
			gotSup = &jobs[i]
		}
	}
	if gotSup == nil || gotSup.Status != "skipped" || gotSup.SkipReason != "previously_rejected" {
		t.Fatalf("expected previously_rejected suppression, got %+v", gotSup)
	}
}
