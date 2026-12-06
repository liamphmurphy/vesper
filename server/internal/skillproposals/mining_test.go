package skillproposals

import (
	"context"
	"strings"
	"testing"
	"time"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

func TestMiningJobLifecycleAndRollbackAcceleration(t *testing.T) {
	ctx := context.Background()
	pool := testdb.New(t)
	var wsID uuid.UUID
	if err := pool.QueryRow(ctx, `INSERT INTO workspaces (slug, name) VALUES ('mine-life', 'Mine Life') RETURNING id`).Scan(&wsID); err != nil {
		t.Fatalf("insert workspace: %v", err)
	}
	svc := NewService(pool)
	chatID := uuid.New()

	// Enqueue turn_rollback delayed 5 minutes; secrets are scrubbed before persistence.
	fakeToken := "ghp_" + strings.Repeat("a", 26)
	job, created, err := svc.EnqueueMiningJob(ctx, EnqueueMiningJobRequest{
		WorkspaceID:   wsID,
		ChatID:        &chatID,
		Harness:       "claude-code",
		Model:         "sonnet",
		SourceKind:    "turn_rollback",
		SourceEventID: "rollback:cp-1",
		RunAfter:      time.Now().Add(5 * time.Minute),
		Payload: MiningPayload{
			TriggerSummary: "Rolled back turn #2",
			FailureContext: "Failed with token " + fakeToken + " in server/foo.go",
			ChangedFiles:   []string{"server/foo.go"},
		},
	})
	if err != nil || !created {
		t.Fatalf("EnqueueMiningJob = %+v created=%v err=%v", job, created, err)
	}
	if strings.Contains(job.Payload.FailureContext, fakeToken) {
		t.Fatalf("expected secret scrubbed from mining payload, got %q", job.Payload.FailureContext)
	}

	// Duplicate enqueue is idempotent.
	dup, created2, err := svc.EnqueueMiningJob(ctx, EnqueueMiningJobRequest{
		WorkspaceID:   wsID,
		ChatID:        &chatID,
		SourceKind:    "turn_rollback",
		SourceEventID: "rollback:cp-1",
	})
	if err != nil || created2 || dup.ID != job.ID {
		t.Fatalf("expected idempotent enqueue returning %s, got %+v created=%v err=%v", job.ID, dup, created2, err)
	}

	// Before run_after, ClaimNextMiningJob returns nil.
	claimed, err := svc.ClaimNextMiningJob(ctx)
	if err != nil || claimed != nil {
		t.Fatalf("expected no ready job before run_after, got %+v err=%v", claimed, err)
	}

	// Follow-up turn resolution attaches to the rollback job and makes it immediately claimable.
	attached, err := svc.AttachRollbackResolution(ctx, wsID, chatID, "Use sqlc instead", "Switched to sqlc query and tests passed.", []string{"server/bar.go"})
	if err != nil || !attached {
		t.Fatalf("AttachRollbackResolution = %v err=%v", attached, err)
	}

	claimed, err = svc.ClaimNextMiningJob(ctx)
	if err != nil || claimed == nil || claimed.ID != job.ID || claimed.Status != "running" || claimed.Attempts != 1 {
		t.Fatalf("ClaimNextMiningJob = %+v err=%v", claimed, err)
	}
	if claimed.Payload.ResolutionSummary != "Switched to sqlc query and tests passed." {
		t.Fatalf("expected attached resolution summary, got %+v", claimed.Payload)
	}

	// Cooldown sees recent automatic job for this chat.
	recent, err := svc.HasRecentChatMining(ctx, wsID, chatID, time.Now().Add(-ChatMiningCooldown))
	if err != nil || !recent {
		t.Fatalf("HasRecentChatMining = %v err=%v, want true", recent, err)
	}

	// Finish marks terminal status and appears in ListMiningJobs.
	if err := svc.FinishMiningJob(ctx, claimed.ID, claimed.ChatID, "skipped", "one_off_typo", "", nil); err != nil {
		t.Fatalf("FinishMiningJob: %v", err)
	}
	listed, err := svc.ListMiningJobs(ctx, wsID, &chatID, 10)
	if err != nil || len(listed) != 1 || listed[0].Status != "skipped" || listed[0].SkipReason != "one_off_typo" {
		t.Fatalf("ListMiningJobs = %+v err=%v", listed, err)
	}
}

func TestBuildExtractionPromptCompactAndParseResponse(t *testing.T) {
	spaceID := uuid.New()
	job := MiningJob{
		SpaceID:    &spaceID,
		SourceKind: "pr_gate_remediation",
		Payload: MiningPayload{
			TriggerSummary:    "PR gate lint failed then passed",
			FailureContext:    strings.Repeat("x", 3500),
			ResolutionSummary: strings.Repeat("y", 3500),
		},
	}
	sys, user := BuildExtractionPrompt(job, []ActiveSkill{{Name: "go-tests", Scope: "space", Description: "Use targeted go test"}}, nil, true)
	if !strings.Contains(sys, `Default scope is "space"`) {
		t.Fatalf("expected space default scope in system prompt: %s", sys)
	}
	if len(sys)+len(user) > 7000 {
		t.Fatalf("compact prompt exceeded 4K-safe char budget: %d chars", len(sys)+len(user))
	}

	// Parse wrapped JSON with markdown code fence.
	parsed, err := ParseExtractionResponse("```json\n{\"action\":\"propose\",\"scope\":\"space\",\"name\":\"vesper-sql-errors\",\"description\":\"Handle all SQL errors explicitly\",\"body\":\"Never discard pgx errors with _ =.\",\"rationale\":\"PR gate rejected _ = pool.Exec\",\"evidence_summary\":\"forbidden_pattern -> checked err\"}\n```")
	if err != nil {
		t.Fatalf("ParseExtractionResponse: %v", err)
	}
	if parsed.Action != "propose" || parsed.Name != "vesper-sql-errors" || parsed.Scope != "space" {
		t.Fatalf("unexpected parsed result: %+v", parsed)
	}

	skip, err := ParseExtractionResponse(`{"action":"skip","skip_reason":"one-off typo"}`)
	if err != nil || skip.Action != "skip" || skip.SkipReason != "one-off typo" {
		t.Fatalf("unexpected skip result: %+v err=%v", skip, err)
	}

	if _, err := ParseExtractionResponse(`{"action":"propose","name":"Bad Name","description":"d","body":"b"}`); err == nil {
		t.Fatal("expected invalid skill name to fail validation")
	}
}
