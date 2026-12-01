package warroom_test

import (
	"context"
	"errors"
	"math"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5/pgxpool"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/calendar"
	"github.com/liamphmurphy/vesper/server/internal/personas"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
	"github.com/liamphmurphy/vesper/server/internal/warroom"
)

type testEnv struct {
	ctx      context.Context
	pool     *pgxpool.Pool
	ws       uuid.UUID
	user     uuid.UUID
	personas *personas.Service
	arts     *artifacts.Service
	cal      *calendar.Service
	svc      *warroom.Service
}

func newTestEnv(t *testing.T) testEnv {
	t.Helper()
	pool := testdb.New(t)
	ctx := context.Background()
	if _, err := seed.Run(ctx, pool, seed.Options{}); err != nil {
		t.Fatalf("seed.Run: %v", err)
	}
	u, err := store.New(pool).GetLocalUser(ctx)
	if err != nil {
		t.Fatalf("GetLocalUser: %v", err)
	}
	artSvc := &artifacts.Service{Pool: pool}
	calSvc := &calendar.Service{Pool: pool}
	pSvc := &personas.Service{Pool: pool}
	return testEnv{
		ctx:      ctx,
		pool:     pool,
		ws:       u.WorkspaceID,
		user:     u.ID,
		personas: pSvc,
		arts:     artSvc,
		cal:      calSvc,
		svc: &warroom.Service{
			Pool:      pool,
			Artifacts: artSvc,
			Calendar:  calSvc,
		},
	}
}

func (e testEnv) createPersona(t *testing.T, name, color, instructions string) uuid.UUID {
	t.Helper()
	p, err := e.personas.Create(e.ctx, personas.Owner{WorkspaceID: e.ws, UserID: e.user}, personas.NewInput{
		Name:         name,
		Color:        &color,
		Instructions: &instructions,
	})
	if err != nil {
		t.Fatalf("createPersona(%s): %v", name, err)
	}
	return p.ID
}

func TestBlindIsolationAndConcurrency(t *testing.T) {
	e := newTestEnv(t)
	p1 := e.createPersona(t, "Systems Architect", "#3b82f6", "Focus on architecture and scalability.")
	p2 := e.createPersona(t, "Security Skeptic", "#ef4444", "Focus on security risk and failure modes.")
	p3 := e.createPersona(t, "Product Strategist", "#10b981", "Focus on customer velocity and learning.")

	sess, err := e.svc.CreateSession(e.ctx, e.ws, e.user, warroom.CreateSessionInput{
		Title:          "Migrate primary billing ledger to Postgres",
		Prompt:         "Should we migrate the billing ledger off the legacy datastore in Q1?",
		ContextSummary: "Current datastore has 2ms reads but lacks transactional guarantees.",
		PersonaIDs:     []uuid.UUID{p1, p2, p3},
	})
	if err != nil {
		t.Fatalf("CreateSession: %v", err)
	}
	if sess.Status != warroom.StatusDraft {
		t.Fatalf("expected draft status, got %q", sess.Status)
	}

	var (
		mu             sync.Mutex
		blindActive    atomic.Int32
		blindPeak      atomic.Int32
		blindEntered   = make(chan struct{}, 3)
		blindRelease   = make(chan struct{})
		blindCalls     int
		redTeamCalls   int
		synthCalls     int
		isolationError error
	)

	e.svc.Runner = func(ctx context.Context, req warroom.PersonaPromptRequest) (warroom.PersonaPromptResponse, error) {
		switch req.Phase {
		case warroom.PhaseBlind:
			cur := blindActive.Add(1)
			for {
				prev := blindPeak.Load()
				if cur <= prev || blindPeak.CompareAndSwap(prev, cur) {
					break
				}
			}
			blindEntered <- struct{}{}
			// Wait until all 3 goroutines are concurrently inside Phase 1 (with safety timeout).
			select {
			case <-blindRelease:
			case <-time.After(2 * time.Second):
			}
			blindActive.Add(-1)

			mu.Lock()
			blindCalls++
			if len(req.SiblingEntries) != 0 || len(req.AllBlindEntries) != 0 || len(req.AllRedTeamEntries) != 0 {
				isolationError = errors.New("blind isolation violated: received non-empty sibling or phase entries")
			}
			mu.Unlock()

			return warroom.PersonaPromptResponse{
				Stance:        "Blind stance from " + req.Persona.Name,
				ConfidencePct: 75,
				Summary:       "Independent summary from " + req.Persona.Name,
				BodyMarkdown:  "### Blind paper\nBy " + req.Persona.Name,
				Assumptions:   []string{"Assumption from " + req.Persona.Name},
				Risks:         []string{"Risk from " + req.Persona.Name},
				ModelUsed:     "test-model-v1",
			}, nil

		case warroom.PhaseRedTeam:
			mu.Lock()
			redTeamCalls++
			if len(req.SiblingEntries) != 2 {
				isolationError = errors.New("red_team expected exactly 2 sibling blind entries")
			}
			if len(req.AllBlindEntries) != 3 {
				isolationError = errors.New("red_team expected 3 total blind entries")
			}
			if len(req.AllRedTeamEntries) != 0 {
				isolationError = errors.New("red_team should not receive red_team entries")
			}
			for _, sib := range req.SiblingEntries {
				if sib.PersonaID != nil && *sib.PersonaID == req.Persona.ID {
					isolationError = errors.New("red_team sibling list contained self entry")
				}
			}
			mu.Unlock()

			target := req.SiblingEntries[0]
			tid := target.ID
			return warroom.PersonaPromptResponse{
				Stance:        "Challenge " + target.PersonaName,
				ConfidencePct: 68,
				Summary:       req.Persona.Name + " challenges " + target.PersonaName,
				BodyMarkdown:  "### Critique of " + target.PersonaName,
				Assumptions:   []string{"Counter-assumption"},
				Risks:         []string{"Unmitigated risk in " + target.PersonaName + "'s plan"},
				TargetEntryID: &tid,
				TargetPersona: target.PersonaName,
				ModelUsed:     "test-model-v1",
			}, nil

		case warroom.PhaseSynthesize:
			mu.Lock()
			synthCalls++
			if len(req.AllBlindEntries) != 3 || len(req.AllRedTeamEntries) != 3 {
				isolationError = errors.New("synthesize expected 3 blind and 3 red_team entries")
			}
			mu.Unlock()
			return warroom.PersonaPromptResponse{
				Stance:        "Run a dual-write shadow ledger pilot before cutover",
				ConfidencePct: 72,
				Summary:       "Synthesized 3 blind papers and 3 critiques.",
				BodyMarkdown:  "Shadow pilot balances speed and transactional safety.",
				ModelUsed:     "test-model-v1",
			}, nil
		}
		return warroom.PersonaPromptResponse{}, nil
	}

	// Coordinate the concurrency barrier so we prove all 3 blind goroutines execute concurrently.
	go func() {
		for i := 0; i < 3; i++ {
			select {
			case <-blindEntered:
			case <-time.After(2 * time.Second):
				close(blindRelease)
				return
			}
		}
		close(blindRelease)
	}()

	detail, err := e.svc.RunDeliberation(e.ctx, e.ws, e.user, sess.ID, warroom.PhaseAll)
	if err != nil {
		t.Fatalf("RunDeliberation: %v", err)
	}
	if isolationError != nil {
		t.Fatalf("isolation/phase invariant failed: %v", isolationError)
	}
	if blindPeak.Load() < 2 {
		t.Fatalf("expected concurrent blind execution (peak >= 2), got %d", blindPeak.Load())
	}
	if blindCalls != 3 || redTeamCalls != 3 || synthCalls != 1 {
		t.Fatalf("unexpected phase call counts: blind=%d red_team=%d synth=%d", blindCalls, redTeamCalls, synthCalls)
	}
	if detail.Session.Status != warroom.StatusReady {
		t.Fatalf("expected status ready, got %q", detail.Session.Status)
	}
	if len(detail.BlindEntries) != 3 || len(detail.RedTeamEntries) != 3 {
		t.Fatalf("expected 3 blind and 3 red_team entries, got %d and %d", len(detail.BlindEntries), len(detail.RedTeamEntries))
	}
	for _, rt := range detail.RedTeamEntries {
		if rt.TargetEntryID == nil || rt.TargetPersona == "" {
			t.Fatalf("expected red_team entry to link target blind entry, got %+v", rt)
		}
	}
	if detail.Session.Synthesis == nil || detail.Session.Synthesis.RecommendedConfidencePct != 72 {
		t.Fatalf("unexpected synthesis: %+v", detail.Session.Synthesis)
	}
}

func TestFullThreePhaseOfflineDeliberationAndSynthesis(t *testing.T) {
	e := newTestEnv(t)
	p1 := e.createPersona(t, "Infra Architect", "#2563eb", "Distributed systems and database architecture.")
	p2 := e.createPersona(t, "Security Auditor", "#dc2626", "Adversarial security and compliance risk.")
	p3 := e.createPersona(t, "Growth PM", "#16a34a", "Customer impact and product velocity.")

	// Validation: fewer than 2 personas must fail with ValidationError.
	if _, err := e.svc.CreateSession(e.ctx, e.ws, e.user, warroom.CreateSessionInput{
		Title:      "Invalid single-persona room",
		Prompt:     "Should we do X?",
		PersonaIDs: []uuid.UUID{p1},
	}); err == nil {
		t.Fatalf("expected validation error for < 2 personas")
	} else {
		var ve *apperr.ValidationError
		if !errors.As(err, &ve) {
			t.Fatalf("expected ValidationError, got %T: %v", err, err)
		}
	}

	sess, err := e.svc.CreateSession(e.ctx, e.ws, e.user, warroom.CreateSessionInput{
		Title:      "Adopt multi-region active-active writes",
		Prompt:     "Should we move from single-region primary to active-active writes this half?",
		PersonaIDs: []uuid.UUID{p1, p2, p3},
	})
	if err != nil {
		t.Fatalf("CreateSession: %v", err)
	}

	// Runner is nil -> uses deterministic offline analytical fallback.
	detail, err := e.svc.RunDeliberation(e.ctx, e.ws, e.user, sess.ID, "")
	if err != nil {
		t.Fatalf("RunDeliberation offline: %v", err)
	}
	if detail.Session.Status != warroom.StatusReady {
		t.Fatalf("expected ready, got %q", detail.Session.Status)
	}
	if len(detail.BlindEntries) != 3 {
		t.Fatalf("expected 3 blind entries, got %d", len(detail.BlindEntries))
	}
	if len(detail.RedTeamEntries) != 3 {
		t.Fatalf("expected 3 red_team entries, got %d", len(detail.RedTeamEntries))
	}
	stances := map[string]bool{}
	for _, b := range detail.BlindEntries {
		stances[b.Stance] = true
		if len(b.Assumptions) == 0 || len(b.Risks) == 0 || b.BodyMarkdown == "" {
			t.Fatalf("expected rich blind entry, got %+v", b)
		}
	}
	if len(stances) < 3 {
		t.Fatalf("expected distinct stances across 3 personas, got %d unique", len(stances))
	}
	syn := detail.Session.Synthesis
	if syn == nil {
		t.Fatalf("expected non-nil synthesis")
	}
	if syn.RecommendedBet == "" || syn.RecommendedConfidencePct < 1 || syn.RecommendedConfidencePct > 99 {
		t.Fatalf("invalid synthesis recommendation: %+v", syn)
	}
	if len(syn.ConsensusPoints) == 0 || len(syn.TradeoffMatrix) != 3 || len(syn.DissentRegister) == 0 || len(syn.SuggestedKillCriteria) == 0 || syn.SummaryMarkdown == "" {
		t.Fatalf("incomplete synthesis structure: %+v", syn)
	}

	// Runner error sets session status to failed and stores error_message.
	e.svc.Runner = func(ctx context.Context, req warroom.PersonaPromptRequest) (warroom.PersonaPromptResponse, error) {
		return warroom.PersonaPromptResponse{}, errors.New("upstream model timeout")
	}
	if _, err := e.svc.RunDeliberation(e.ctx, e.ws, e.user, sess.ID, warroom.PhaseBlind); err == nil {
		t.Fatalf("expected error from failing runner")
	}
	failedDetail, err := e.svc.GetSession(e.ctx, e.ws, e.user, sess.ID)
	if err != nil {
		t.Fatalf("GetSession after failure: %v", err)
	}
	if failedDetail.Session.Status != warroom.StatusFailed || !strings.Contains(failedDetail.Session.ErrorMessage, "upstream model timeout") {
		t.Fatalf("expected failed status with error message, got status=%q err=%q", failedDetail.Session.Status, failedDetail.Session.ErrorMessage)
	}
}

func TestCommitDecisionCreatesKnowledgeNoteAndReminder(t *testing.T) {
	e := newTestEnv(t)
	p1 := e.createPersona(t, "Staff Engineer", "#6366f1", "Systems engineering")
	p2 := e.createPersona(t, "CFO Advisor", "#f59e0b", "Capital efficiency and ROI")

	sess, err := e.svc.CreateSession(e.ctx, e.ws, e.user, warroom.CreateSessionInput{
		Title:      "Build vs Buy Observability",
		Prompt:     "Should we self-host OpenTelemetry + ClickHouse or renew Datadog?",
		PersonaIDs: []uuid.UUID{p1, p2},
	})
	if err != nil {
		t.Fatalf("CreateSession: %v", err)
	}
	if _, err := e.svc.RunDeliberation(e.ctx, e.ws, e.user, sess.ID, warroom.PhaseAll); err != nil {
		t.Fatalf("RunDeliberation: %v", err)
	}

	dec, err := e.svc.CommitDecision(e.ctx, e.ws, e.user, &sess.ID, warroom.CommitDecisionInput{
		Title:           "Self-host OpenTelemetry Pipeline",
		DecisionSummary: "Migrate traces and high-volume logs to self-hosted OTel + ClickHouse over 60 days.",
		ChosenOption:    "Hybrid self-hosted OTel + ClickHouse",
		Alternatives: []warroom.DecisionAlternative{
			{Option: "Renew Datadog Enterprise", Reason: "3x annual spend growth"},
		},
		ConfidencePct:      78,
		KillCriteria:       "Abort if p99 query latency exceeds 3s or ops load exceeds 0.5 FTE.",
		DissentSummary:     "CFO Advisor warned about hidden SRE maintenance cost.",
		ReviewIntervalDays: 60,
	})
	if err != nil {
		t.Fatalf("CommitDecision: %v", err)
	}
	if dec.Status != warroom.DecisionOpen {
		t.Fatalf("expected status open, got %q", dec.Status)
	}
	if dec.KnowledgeArtifactID == nil || !strings.HasPrefix(dec.KnowledgePath, "Decisions/") {
		t.Fatalf("expected Knowledge note under Decisions/, got id=%v path=%q", dec.KnowledgeArtifactID, dec.KnowledgePath)
	}
	if dec.ReminderID == nil {
		t.Fatalf("expected linked ReminderID")
	}

	// Verify Knowledge artifact and its properties in Postgres.
	var (
		artType   string
		artPath   string
		propsJSON []byte
	)
	err = e.pool.QueryRow(e.ctx, `
		SELECT a.type, COALESCE(a.path, ''), v.properties
		FROM artifacts a
		JOIN artifact_versions v ON v.id = a.current_version_id
		WHERE a.id = $1 AND a.workspace_id = $2`,
		*dec.KnowledgeArtifactID, e.ws,
	).Scan(&artType, &artPath, &propsJSON)
	if err != nil {
		t.Fatalf("query created artifact: %v", err)
	}
	if artType != "note" || artPath != dec.KnowledgePath {
		t.Fatalf("unexpected artifact: type=%q path=%q", artType, artPath)
	}
	props := artifacts.DecodeProperties(propsJSON)
	if props["type"] != "decision" || props["status"] != "open" || props["war_room_session_id"] != sess.ID.String() {
		t.Fatalf("unexpected artifact frontmatter properties: %+v", props)
	}

	// Verify Calendar Reminder was created with expected fields.
	rems, err := e.cal.ListReminders(e.ctx, e.ws, e.user, calendar.ReminderFilter{ListName: "Decisions"})
	if err != nil {
		t.Fatalf("ListReminders: %v", err)
	}
	if len(rems) != 1 || rems[0].ID != *dec.ReminderID {
		t.Fatalf("expected 1 reminder matching %v, got %+v", *dec.ReminderID, rems)
	}
	if rems[0].Title != "Review decision: Self-host OpenTelemetry Pipeline" || rems[0].Priority != 5 || rems[0].Completed {
		t.Fatalf("unexpected reminder: %+v", rems[0])
	}

	// Verify linked War Room session was marked decided.
	detail, err := e.svc.GetSession(e.ctx, e.ws, e.user, sess.ID)
	if err != nil {
		t.Fatalf("GetSession: %v", err)
	}
	if detail.Session.Status != warroom.StatusDecided {
		t.Fatalf("expected session status decided, got %q", detail.Session.Status)
	}
	if len(detail.LinkedDecisions) != 1 || detail.LinkedDecisions[0].ID != dec.ID {
		t.Fatalf("expected linked decision on session detail, got %+v", detail.LinkedDecisions)
	}

	// Committing another decision with the exact same title should succeed with a unique Knowledge path.
	dec2, err := e.svc.CommitDecision(e.ctx, e.ws, e.user, nil, warroom.CommitDecisionInput{
		Title:           "Self-host OpenTelemetry Pipeline",
		DecisionSummary: "Follow-up phase 2 rollout decision.",
		ConfidencePct:   65,
	})
	if err != nil {
		t.Fatalf("CommitDecision duplicate title: %v", err)
	}
	if dec2.KnowledgePath == dec.KnowledgePath || !strings.HasPrefix(dec2.KnowledgePath, "Decisions/") {
		t.Fatalf("expected unique path under Decisions/, got %q vs %q", dec2.KnowledgePath, dec.KnowledgePath)
	}
}

func TestDueDecisionsRecordOutcomeAndCalibrationStats(t *testing.T) {
	e := newTestEnv(t)
	p1 := e.createPersona(t, "Oracle Skeptic", "#ef4444", "Risk and calibration.")
	p2 := e.createPersona(t, "Builder Lead", "#3b82f6", "Execution speed.")
	p3 := e.createPersona(t, "Market Analyst", "#10b981", "Market dynamics.")

	sess, err := e.svc.CreateSession(e.ctx, e.ws, e.user, warroom.CreateSessionInput{
		Title:      "Q2 Strategic Bets",
		Prompt:     "Evaluate Q2 roadmap bets.",
		PersonaIDs: []uuid.UUID{p1, p2, p3},
	})
	if err != nil {
		t.Fatalf("CreateSession: %v", err)
	}

	commit := func(title string, conf int) warroom.DecisionEntry {
		t.Helper()
		d, err := e.svc.CommitDecision(e.ctx, e.ws, e.user, &sess.ID, warroom.CommitDecisionInput{
			Title:              title,
			DecisionSummary:    "Summary for " + title,
			ConfidencePct:      conf,
			ReviewIntervalDays: 30,
		})
		if err != nil {
			t.Fatalf("CommitDecision(%s): %v", title, err)
		}
		return d
	}

	d1 := commit("Bet Alpha", 80)   // will succeed (1.0) -> (0.8 - 1.0)^2 = 0.04
	d2 := commit("Bet Beta", 70)    // will be mixed (0.5) -> (0.7 - 0.5)^2 = 0.04
	d3 := commit("Bet Gamma", 90)   // will fail (0.0) -> (0.9 - 0.0)^2 = 0.81
	dDue := commit("Bet Due", 65)   // backdated to be overdue -> status "due"
	dOpen := commit("Bet Open", 55) // stays open in future

	// Backdate dDue.review_due_at so it is dynamically treated as "due".
	past := time.Now().UTC().Add(-48 * time.Hour)
	if _, err := e.pool.Exec(e.ctx, `UPDATE decision_ledger_entries SET review_due_at = $2 WHERE id = $1`, dDue.ID, past); err != nil {
		t.Fatalf("backdate review_due_at: %v", err)
	}

	dueList, err := e.svc.ListDueDecisions(e.ctx, e.ws, e.user)
	if err != nil {
		t.Fatalf("ListDueDecisions: %v", err)
	}
	if len(dueList) != 1 || dueList[0].ID != dDue.ID || dueList[0].Status != warroom.DecisionDue {
		t.Fatalf("expected 1 due decision (%v), got %+v", dDue.ID, dueList)
	}

	// Record outcomes on d1, d2, d3 and verify linked reminder completion on d1.
	r1, err := e.svc.RecordOutcome(e.ctx, e.ws, e.user, d1.ID, warroom.RecordOutcomeInput{
		Outcome:             warroom.OutcomeSucceeded,
		OutcomeNotes:        "Shipped on time and hit target metrics.",
		PrescientPersonaIDs: []uuid.UUID{p1, p2},
	})
	if err != nil {
		t.Fatalf("RecordOutcome d1: %v", err)
	}
	if r1.Status != warroom.DecisionReviewed || r1.OutcomeScore == nil || *r1.OutcomeScore != 1.0 || r1.ReviewedAt == nil {
		t.Fatalf("unexpected reviewed decision r1: %+v", r1)
	}
	// Verify d1's Calendar Reminder was marked completed.
	completedFilter := true
	completedRems, err := e.cal.ListReminders(e.ctx, e.ws, e.user, calendar.ReminderFilter{
		ListName:  "Decisions",
		Completed: &completedFilter,
	})
	if err != nil {
		t.Fatalf("ListReminders completed: %v", err)
	}
	foundCompleted := false
	for _, rem := range completedRems {
		if d1.ReminderID != nil && rem.ID == *d1.ReminderID && rem.Completed {
			foundCompleted = true
			break
		}
	}
	if !foundCompleted {
		t.Fatalf("expected reminder %v to be marked completed", d1.ReminderID)
	}

	if _, err := e.svc.RecordOutcome(e.ctx, e.ws, e.user, d2.ID, warroom.RecordOutcomeInput{
		Outcome:             warroom.OutcomeMixed,
		OutcomeNotes:        "Partial adoption.",
		PrescientPersonaIDs: []uuid.UUID{p1},
	}); err != nil {
		t.Fatalf("RecordOutcome d2: %v", err)
	}
	if _, err := e.svc.RecordOutcome(e.ctx, e.ws, e.user, d3.ID, warroom.RecordOutcomeInput{
		Outcome:      warroom.OutcomeFailed,
		OutcomeNotes: "Rolled back after latency spike.",
	}); err != nil {
		t.Fatalf("RecordOutcome d3: %v", err)
	}

	// Check ListDecisions filtering for open vs reviewed.
	openList, err := e.svc.ListDecisions(e.ctx, e.ws, e.user, warroom.DecisionOpen)
	if err != nil {
		t.Fatalf("ListDecisions open: %v", err)
	}
	if len(openList) != 1 || openList[0].ID != dOpen.ID {
		t.Fatalf("expected 1 open decision (%v), got %+v", dOpen.ID, openList)
	}

	// Verify CalibrationStats exact math, buckets, and persona prescience leaderboard.
	stats, err := e.svc.GetCalibrationStats(e.ctx, e.ws, e.user)
	if err != nil {
		t.Fatalf("GetCalibrationStats: %v", err)
	}
	if stats.TotalDecisions != 5 || stats.ReviewedCount != 3 || stats.DueCount != 1 || stats.OpenCount != 1 {
		t.Fatalf("unexpected counts: %+v", stats)
	}
	expectedBrier := (0.04 + 0.04 + 0.81) / 3.0
	if stats.BrierScore == nil || math.Abs(*stats.BrierScore-expectedBrier) > 1e-9 {
		t.Fatalf("expected BrierScore %.9f, got %v", expectedBrier, stats.BrierScore)
	}
	if stats.CalibrationGrade != "Overconfident" {
		t.Fatalf("expected CalibrationGrade Overconfident, got %q", stats.CalibrationGrade)
	}
	if math.Abs(stats.AvgConfidencePct-80.0) > 1e-6 {
		t.Fatalf("expected AvgConfidencePct 80.0, got %.2f", stats.AvgConfidencePct)
	}
	if math.Abs(stats.AvgOutcomeRate-0.5) > 1e-6 {
		t.Fatalf("expected AvgOutcomeRate 0.5, got %.4f", stats.AvgOutcomeRate)
	}

	// Verify buckets: 70-79% (1, 50%), 80-89% (1, 100%), 90-99% (1, 0%).
	bucketByLabel := map[string]warroom.CalibrationBucket{}
	for _, b := range stats.Buckets {
		bucketByLabel[b.Label] = b
	}
	if b := bucketByLabel["70-79%"]; b.Count != 1 || b.ActualSuccessPct != 50 {
		t.Fatalf("unexpected 70-79%% bucket: %+v", b)
	}
	if b := bucketByLabel["80-89%"]; b.Count != 1 || b.ActualSuccessPct != 100 {
		t.Fatalf("unexpected 80-89%% bucket: %+v", b)
	}
	if b := bucketByLabel["90-99%"]; b.Count != 1 || b.ActualSuccessPct != 0 {
		t.Fatalf("unexpected 90-99%% bucket: %+v", b)
	}

	// Verify persona prescience leaderboard: p1 (2/3), p2 (1/3), p3 (0/3).
	if len(stats.PersonaPrescience) != 3 {
		t.Fatalf("expected 3 personas in prescience leaderboard, got %+v", stats.PersonaPrescience)
	}
	if stats.PersonaPrescience[0].PersonaID != p1 || stats.PersonaPrescience[0].PrescientCount != 2 || stats.PersonaPrescience[0].ParticipatedCount != 3 {
		t.Fatalf("unexpected #1 prescient persona: %+v", stats.PersonaPrescience[0])
	}
	if stats.PersonaPrescience[1].PersonaID != p2 || stats.PersonaPrescience[1].PrescientCount != 1 || stats.PersonaPrescience[1].ParticipatedCount != 3 {
		t.Fatalf("unexpected #2 prescient persona: %+v", stats.PersonaPrescience[1])
	}
	if stats.PersonaPrescience[2].PersonaID != p3 || stats.PersonaPrescience[2].PrescientCount != 0 || stats.PersonaPrescience[2].ParticipatedCount != 3 {
		t.Fatalf("unexpected #3 prescient persona: %+v", stats.PersonaPrescience[2])
	}
}

func TestEphemeralPersonasOnlyAndMixedDeliberation(t *testing.T) {
	e := newTestEnv(t)

	// 1. Suggest a panel tailored to an architecture prompt.
	suggested, err := e.svc.SuggestPanel(e.ctx, e.ws, e.user, warroom.SuggestPanelInput{
		Title:  "Migrate job queue from Postgres to NATS",
		Prompt: "Should we move our background job queue off Postgres to NATS JetStream to reduce database latency?",
		Count:  3,
	})
	if err != nil {
		t.Fatalf("SuggestPanel: %v", err)
	}
	if suggested.Source != "heuristic" {
		t.Fatalf("expected heuristic source, got %q", suggested.Source)
	}
	if len(suggested.Personas) != 3 {
		t.Fatalf("expected 3 suggested personas, got %d", len(suggested.Personas))
	}
	for _, p := range suggested.Personas {
		if !p.Ephemeral || p.ID == uuid.Nil || p.Name == "" {
			t.Fatalf("invalid suggested persona: %+v", p)
		}
	}

	// 2. Create a War Room using ONLY ephemeral personas (zero saved personas).
	epInputs := make([]warroom.EphemeralPersonaInput, 0, len(suggested.Personas))
	for _, p := range suggested.Personas {
		id := p.ID
		epInputs = append(epInputs, warroom.EphemeralPersonaInput{
			ID:           &id,
			Name:         p.Name,
			Role:         p.Role,
			Instructions: p.Instructions,
			Color:        p.Color,
		})
	}
	sess, err := e.svc.CreateSession(e.ctx, e.ws, e.user, warroom.CreateSessionInput{
		Title:             "Migrate job queue from Postgres to NATS",
		Prompt:            "Should we move our background job queue off Postgres to NATS JetStream?",
		EphemeralPersonas: epInputs,
	})
	if err != nil {
		t.Fatalf("CreateSession ephemeral-only: %v", err)
	}
	if len(sess.PersonaIDs) != 0 || len(sess.EphemeralPersonas) != 3 || len(sess.Personas) != 3 {
		t.Fatalf("unexpected session personas: ids=%d ephemeral=%d combined=%d", len(sess.PersonaIDs), len(sess.EphemeralPersonas), len(sess.Personas))
	}

	// Verify red-team phase excludes each ephemeral persona's own blind entry even though persona_id is NULL.
	var mu sync.Mutex
	redTeamSelfSeen := false
	e.svc.Runner = func(ctx context.Context, req warroom.PersonaPromptRequest) (warroom.PersonaPromptResponse, error) {
		if req.Phase == warroom.PhaseRedTeam {
			for _, sib := range req.SiblingEntries {
				if strings.EqualFold(sib.PersonaName, req.Persona.Name) {
					mu.Lock()
					redTeamSelfSeen = true
					mu.Unlock()
				}
			}
		}
		return warroom.DefaultPersonaRunner(ctx, req)
	}

	detail, err := e.svc.RunDeliberation(e.ctx, e.ws, e.user, sess.ID, warroom.PhaseAll)
	if err != nil {
		t.Fatalf("RunDeliberation ephemeral-only: %v", err)
	}
	if redTeamSelfSeen {
		t.Fatalf("red-team phase leaked an ephemeral persona's own blind entry into SiblingEntries")
	}
	if detail.Session.Status != warroom.StatusReady {
		t.Fatalf("expected status ready, got %q", detail.Session.Status)
	}
	if len(detail.BlindEntries) != 3 || len(detail.RedTeamEntries) != 3 {
		t.Fatalf("expected 3 blind and 3 red-team entries, got %d and %d", len(detail.BlindEntries), len(detail.RedTeamEntries))
	}
	for _, be := range detail.BlindEntries {
		if be.PersonaID != nil {
			t.Fatalf("expected nil PersonaID on ephemeral entry, got %v", *be.PersonaID)
		}
	}
	if detail.Session.Synthesis == nil || detail.Session.Synthesis.RecommendedBet == "" {
		t.Fatalf("expected synthesis on ephemeral-only session")
	}

	// 3. Mixed session: 1 saved persona + 1 ephemeral persona.
	savedID := e.createPersona(t, "Judy", "#f43f5e", "Keep it simple.")
	mixed, err := e.svc.CreateSession(e.ctx, e.ws, e.user, warroom.CreateSessionInput{
		Title:      "Mixed panel test",
		Prompt:     "Should we ship v1 this week?",
		PersonaIDs: []uuid.UUID{savedID},
		EphemeralPersonas: []warroom.EphemeralPersonaInput{
			{Name: "Skeptical Customer", Role: "skeptic", Instructions: "Question polish and reliability."},
		},
	})
	if err != nil {
		t.Fatalf("CreateSession mixed: %v", err)
	}
	if len(mixed.Personas) != 2 || mixed.Personas[0].Ephemeral || !mixed.Personas[1].Ephemeral {
		t.Fatalf("unexpected mixed personas: %+v", mixed.Personas)
	}

	// 4. Validation: duplicate ephemeral names and exceeding MaxPersonas must fail.
	if _, err := e.svc.CreateSession(e.ctx, e.ws, e.user, warroom.CreateSessionInput{
		Title:  "Dup test",
		Prompt: "Test",
		EphemeralPersonas: []warroom.EphemeralPersonaInput{
			{Name: "Critic"},
			{Name: "critic"},
		},
	}); err == nil {
		t.Fatalf("expected error for duplicate ephemeral persona names")
	}
}
