package recordings_test

import (
	"context"
	"errors"
	"math"
	"strings"
	"testing"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5/pgxpool"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/blob"
	"github.com/liamphmurphy/vesper/server/internal/calendar"
	"github.com/liamphmurphy/vesper/server/internal/pageview"
	"github.com/liamphmurphy/vesper/server/internal/recordings"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/semantic"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
	"github.com/liamphmurphy/vesper/server/internal/tracker"
	"github.com/liamphmurphy/vesper/server/internal/wiki"
)

type copilotTestEnv struct {
	ctx  context.Context
	pool *pgxpool.Pool
	ws   uuid.UUID
	user store.User
	q    *store.Queries
	wiki *wiki.Service
	sem  *semantic.Service
	cal  *calendar.Service
	svc  *recordings.Service
}

func setupCopilot(t *testing.T) copilotTestEnv {
	t.Helper()
	pool := testdb.New(t)
	ctx := context.Background()
	arts := &artifacts.Service{Pool: pool}
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: false, Artifacts: arts}); err != nil {
		t.Fatalf("seed: %v", err)
	}
	q := store.New(pool)
	u, err := q.GetLocalUser(ctx)
	if err != nil {
		t.Fatalf("get local user: %v", err)
	}
	blobs := blob.NewDir(t.TempDir(), []string{"artifacts"})
	if err := blobs.EnsureBuckets(ctx); err != nil {
		t.Fatalf("ensure buckets: %v", err)
	}
	wikiSvc := &wiki.Service{
		Pool:      pool,
		Artifacts: arts,
		Tracker:   &tracker.Service{Pool: pool},
	}
	semSvc := semantic.New(q, semantic.NewLocalConceptEmbedder(), nil)
	calSvc := &calendar.Service{Pool: pool}
	svc := &recordings.Service{
		Pool:     pool,
		Blobs:    blobs,
		Bucket:   "artifacts",
		Wiki:     wikiSvc,
		Semantic: semSvc,
		Calendar: calSvc,
	}
	return copilotTestEnv{
		ctx:  ctx,
		pool: pool,
		ws:   u.WorkspaceID,
		user: u,
		q:    q,
		wiki: wikiSvc,
		sem:  semSvc,
		cal:  calSvc,
		svc:  svc,
	}
}

func TestCopilotNotesAndFieldsRoundTrip(t *testing.T) {
	e := setupCopilot(t)

	rec, err := e.svc.Create(e.ctx, e.ws, e.user.ID, recordings.CreateInput{
		Title:             "Granola Scratchpad Sync",
		NotesMD:           "- Check launch blockers",
		Attendees:         []recordings.MeetingAttendee{{Name: "Alice", Email: "alice@example.com", Status: "accepted"}},
		AutoDetected:      true,
		DiarizationStatus: recordings.DiarizationLive,
	})
	if err != nil {
		t.Fatalf("create: %v", err)
	}
	if rec.NotesMD != "- Check launch blockers" || !rec.AutoDetected || rec.DiarizationStatus != recordings.DiarizationLive {
		t.Fatalf("unexpected created copilot fields: %+v", rec)
	}
	if len(rec.Attendees) != 1 || rec.Attendees[0].Email != "alice@example.com" {
		t.Fatalf("unexpected attendees: %+v", rec.Attendees)
	}

	// Append to private scratchpad notes.
	rec, err = e.svc.UpsertNotes(e.ctx, e.ws, e.user.ID, rec.ID, "- Confirm Q4 budget", true)
	if err != nil {
		t.Fatalf("upsert notes append: %v", err)
	}
	if !strings.Contains(rec.NotesMD, "- Check launch blockers") || !strings.Contains(rec.NotesMD, "- Confirm Q4 budget") {
		t.Fatalf("expected appended notes, got %q", rec.NotesMD)
	}

	// Replace scratchpad notes.
	rec, err = e.svc.UpsertNotes(e.ctx, e.ws, e.user.ID, rec.ID, "Fresh private notes", false)
	if err != nil {
		t.Fatalf("upsert notes replace: %v", err)
	}
	if rec.NotesMD != "Fresh private notes" {
		t.Fatalf("expected replaced notes, got %q", rec.NotesMD)
	}

	// Update via UpdateInput.
	updatedNotes := "Updated via PATCH"
	statusManual := recordings.DiarizationManual
	newAttendees := []recordings.MeetingAttendee{
		{Name: "Alice", Email: "alice@example.com"},
		{Name: "Bob", Email: "bob@example.com"},
	}
	rec, err = e.svc.Update(e.ctx, e.ws, e.user.ID, rec.ID, recordings.UpdateInput{
		NotesMD:           &updatedNotes,
		Attendees:         &newAttendees,
		DiarizationStatus: &statusManual,
		SpeakerMap:        map[string]string{"Speaker 1": "Alice"},
	})
	if err != nil {
		t.Fatalf("update: %v", err)
	}
	if rec.NotesMD != updatedNotes || rec.DiarizationStatus != recordings.DiarizationManual || len(rec.Attendees) != 2 || rec.SpeakerMap["Speaker 1"] != "Alice" {
		t.Fatalf("unexpected updated copilot fields: %+v", rec)
	}
}

func TestLiveCopilotContextFabricDedupAndPersistence(t *testing.T) {
	e := setupCopilot(t)

	// 1. Seed Knowledge page, mail triage log, linked calendar event, and prior recording on "Kubernetes telemetry".
	pageTitle := "Kubernetes Telemetry Architecture"
	if _, err := e.wiki.SaveAsUser(e.ctx, e.ws, e.user.ID, wiki.Save{
		Title:    &pageTitle,
		Path:     "Engineering/Kubernetes Telemetry",
		Body:     "OpenTelemetry collectors and Prometheus cardinality caps keep Kubernetes telemetry stable.",
		Audience: "private",
		Mode:     wiki.ModeCreate,
	}); err != nil {
		t.Fatalf("seed wiki page: %v", err)
	}

	var mailAcctID uuid.UUID
	if err := e.pool.QueryRow(e.ctx, `
		INSERT INTO mail_accounts (workspace_id, user_id, email, imap_host, imap_port, password_nonce, password_ciphertext)
		VALUES ($1, $2, 'dev@example.com', 'imap.example.com', 993, '\x00', '\x00')
		RETURNING id
	`, e.ws, e.user.ID).Scan(&mailAcctID); err != nil {
		t.Fatalf("seed mail account: %v", err)
	}
	if _, err := e.pool.Exec(e.ctx, `
		INSERT INTO mail_triage_log (account_id, uid_validity, imap_uid, from_email, from_name, subject, source_folder, action, target_folder, tier, reason)
		VALUES ($1, 1, 99, 'ops@alerts.test', 'Ops Alerts', 'Kubernetes telemetry Prometheus cardinality alert', 'INBOX', 'keep', 'Alerts', 'rule', 'Prometheus cardinality threshold exceeded')
	`, mailAcctID); err != nil {
		t.Fatalf("seed mail log: %v", err)
	}

	calEv, err := e.cal.CreateEvent(e.ctx, e.ws, e.user.ID, calendar.CreateEventInput{
		Title:    "Kubernetes Telemetry Review",
		Notes:    "Review Prometheus cardinality caps and OpenTelemetry collector rollout.",
		Location: "Zoom",
		StartAt:  time.Now().UTC(),
		EndAt:    time.Now().UTC().Add(time.Hour),
		Attendees: []calendar.Attendee{
			{Name: "Alice", Email: "alice@example.com"},
		},
	})
	if err != nil {
		t.Fatalf("seed calendar event: %v", err)
	}

	priorRec, err := e.svc.Create(e.ctx, e.ws, e.user.ID, recordings.CreateInput{
		Title: "Prior Kubernetes Telemetry Debrief",
	})
	if err != nil {
		t.Fatalf("seed prior rec: %v", err)
	}
	priorSummary := "Decided to limit Prometheus metric labels on the Kubernetes telemetry collector."
	if _, err := e.svc.Update(e.ctx, e.ws, e.user.ID, priorRec.ID, recordings.UpdateInput{SummaryMD: &priorSummary}); err != nil {
		t.Fatalf("update prior rec: %v", err)
	}

	// Index workspace in Universal Context Fabric.
	if _, err := e.sem.IndexWorkspace(e.ctx, e.ws, 0); err != nil {
		t.Fatalf("index workspace: %v", err)
	}

	// Create active live meeting linked to calEv.
	liveRec, err := e.svc.Create(e.ctx, e.ws, e.user.ID, recordings.CreateInput{
		Title:           "Live Kubernetes Telemetry Sync",
		CalendarEventID: &calEv.ID,
	})
	if err != nil {
		t.Fatalf("create live rec: %v", err)
	}

	// First whisperer poll.
	res1, err := e.svc.LiveCopilotContext(e.ctx, e.ws, e.user.ID, liveRec.ID, "", "We need to check Kubernetes telemetry and Prometheus cardinality limits.", 10)
	if err != nil {
		t.Fatalf("LiveCopilotContext 1: %v", err)
	}
	if len(res1.FreshHints) == 0 || len(res1.Hints) == 0 {
		t.Fatalf("expected copilot hints, got fresh=%d total=%d", len(res1.FreshHints), len(res1.Hints))
	}

	var sawPage, sawMailUntrusted, sawLinkedCal, sawPriorRec bool
	for _, h := range res1.Hints {
		if h.SourceKind == semantic.KindRecording && h.SourceID == liveRec.ID.String() {
			t.Fatalf("live copilot should not cite the active recording itself")
		}
		if h.SourceKind == semantic.KindPage && strings.Contains(h.Citation, "[[Engineering/Kubernetes Telemetry]]") {
			sawPage = true
		}
		if h.SourceKind == semantic.KindMail && h.Untrusted {
			sawMailUntrusted = true
		}
		if h.SourceKind == semantic.KindCalendar && h.SourceID == calEv.ID.String() {
			sawLinkedCal = true
		}
		if h.SourceKind == semantic.KindRecording && h.SourceID == priorRec.ID.String() {
			sawPriorRec = true
		}
	}
	if !sawPage || !sawMailUntrusted || !sawLinkedCal || !sawPriorRec {
		t.Fatalf("expected page=%v mailUntrusted=%v linkedCal=%v priorRec=%v; hints=%+v",
			sawPage, sawMailUntrusted, sawLinkedCal, sawPriorRec, res1.Hints)
	}

	// Second identical poll should deduplicate so fresh_hints is empty and persisted hints stay intact.
	res2, err := e.svc.LiveCopilotContext(e.ctx, e.ws, e.user.ID, liveRec.ID, "", "We need to check Kubernetes telemetry and Prometheus cardinality limits.", 10)
	if err != nil {
		t.Fatalf("LiveCopilotContext 2: %v", err)
	}
	if len(res2.FreshHints) != 0 {
		t.Fatalf("expected 0 fresh hints on duplicate poll, got %d: %+v", len(res2.FreshHints), res2.FreshHints)
	}
	if len(res2.Hints) != len(res1.Hints) {
		t.Fatalf("expected persisted hints count %d, got %d", len(res1.Hints), len(res2.Hints))
	}

	// Verify persisted on DB reload.
	reloaded, err := e.svc.Get(e.ctx, e.ws, e.user.ID, liveRec.ID)
	if err != nil {
		t.Fatalf("reload recording: %v", err)
	}
	if len(reloaded.CopilotContext) != len(res1.Hints) {
		t.Fatalf("expected %d persisted copilot hints on reload, got %d", len(res1.Hints), len(reloaded.CopilotContext))
	}
}

func TestVoiceprintsAndSpeakerDiarizationMatching(t *testing.T) {
	e := setupCopilot(t)

	// 1. Enroll Alice's voiceprint with two samples to verify running weighted average.
	vp1, err := e.svc.UpsertVoiceprint(e.ctx, e.ws, e.user.ID, recordings.UpsertVoiceprintInput{
		SpeakerName: "Alice",
		Email:       "alice@example.com",
		Embedding:   []float64{1.0, 0.0, 0.0, 0.0},
	})
	if err != nil {
		t.Fatalf("upsert vp1: %v", err)
	}
	if vp1.SampleCount != 1 {
		t.Fatalf("expected sample_count=1, got %d", vp1.SampleCount)
	}

	vp2, err := e.svc.UpsertVoiceprint(e.ctx, e.ws, e.user.ID, recordings.UpsertVoiceprintInput{
		SpeakerName: "Alice",
		Embedding:   []float64{0.8, 0.2, 0.0, 0.0},
	})
	if err != nil {
		t.Fatalf("upsert vp2: %v", err)
	}
	if vp2.ID != vp1.ID || vp2.SampleCount != 2 || vp2.Email != "alice@example.com" {
		t.Fatalf("unexpected updated voiceprint: %+v", vp2)
	}
	if math.Abs(vp2.Embedding[0]-0.9) > 1e-6 || math.Abs(vp2.Embedding[1]-0.1) > 1e-6 {
		t.Fatalf("expected running weighted average [0.9, 0.1, 0, 0], got %v", vp2.Embedding)
	}

	// 2. Create recording with diarized cluster segments.
	rec, err := e.svc.Create(e.ctx, e.ws, e.user.ID, recordings.CreateInput{Title: "Weekly Product Sync"})
	if err != nil {
		t.Fatalf("create rec: %v", err)
	}
	rec, err = e.svc.AppendSegments(e.ctx, e.ws, e.user.ID, rec.ID, []recordings.TranscriptSegment{
		{ID: "s1", StartMS: 0, EndMS: 5000, Speaker: "Speaker 1", Text: "Hey everyone, let's kick off."},
		{ID: "s2", StartMS: 6000, EndMS: 12000, Speaker: "Speaker 2", Text: "I'll share the roadmap deck."},
		{ID: "s3", StartMS: 13000, EndMS: 18000, Speaker: "Speaker 3", Text: "Sounds good to me."},
	}, false)
	if err != nil {
		t.Fatalf("append segments: %v", err)
	}

	// 3. Match speakers:
	//    - Speaker 1 matches Alice by cosine similarity (> 0.78)
	//    - Speaker 2 has explicit name "Bob" and SaveVoiceprint=true (should enroll Bob)
	//    - Speaker 3 falls back to unmatched attendee hint "Carol"
	matchRes, err := e.svc.MatchSpeakers(e.ctx, e.ws, e.user.ID, rec.ID, recordings.MatchSpeakersInput{
		Clusters: []recordings.SpeakerClusterInput{
			{ClusterLabel: "Speaker 1", Embedding: []float64{0.92, 0.08, 0.0, 0.0}},
			{ClusterLabel: "Speaker 2", Embedding: []float64{0.0, 0.0, 1.0, 0.0}, ExplicitName: "Bob", SaveVoiceprint: true},
			{ClusterLabel: "Speaker 3", Embedding: []float64{0.0, 0.0, 0.0, 1.0}},
		},
		AttendeeHints: []recordings.MeetingAttendee{
			{Name: "Alice", Email: "alice@example.com"},
			{Name: "Bob", Email: "bob@example.com"},
			{Name: "Carol", Email: "carol@example.com"},
		},
	})
	if err != nil {
		t.Fatalf("MatchSpeakers: %v", err)
	}

	if matchRes.Recording.DiarizationStatus != recordings.DiarizationMatched {
		t.Fatalf("expected diarization_status=matched, got %q", matchRes.Recording.DiarizationStatus)
	}
	if matchRes.SpeakerMap["Speaker 1"] != "Alice" || matchRes.SpeakerMap["Speaker 2"] != "Bob" || matchRes.SpeakerMap["Speaker 3"] != "Carol" {
		t.Fatalf("unexpected speaker_map: %+v", matchRes.SpeakerMap)
	}
	if len(matchRes.Matches) != 3 || matchRes.Matches[0].Source != "voiceprint" || matchRes.Matches[1].Source != "explicit" || !matchRes.Matches[1].Enrolled || matchRes.Matches[2].Source != "attendee" {
		t.Fatalf("unexpected match sources: %+v", matchRes.Matches)
	}

	// Verify segments and transcript_text were atomically relabeled.
	if matchRes.Recording.Segments[0].Speaker != "Alice" || matchRes.Recording.Segments[1].Speaker != "Bob" || matchRes.Recording.Segments[2].Speaker != "Carol" {
		t.Fatalf("segments not relabeled: %+v", matchRes.Recording.Segments)
	}
	if !strings.Contains(matchRes.Recording.TranscriptText, "[00:00] Alice: Hey everyone") ||
		!strings.Contains(matchRes.Recording.TranscriptText, "[00:06] Bob: I'll share the roadmap deck.") ||
		!strings.Contains(matchRes.Recording.TranscriptText, "[00:13] Carol: Sounds good to me.") {
		t.Fatalf("transcript_text not rebuilt properly:\n%s", matchRes.Recording.TranscriptText)
	}

	// Verify Bob's voiceprint was enrolled and can be listed + deleted.
	vps, err := e.svc.ListVoiceprints(e.ctx, e.ws, e.user.ID)
	if err != nil {
		t.Fatalf("list voiceprints: %v", err)
	}
	if len(vps) != 2 {
		t.Fatalf("expected 2 voiceprints (Alice, Bob), got %d", len(vps))
	}
	if err := e.svc.DeleteVoiceprint(e.ctx, e.ws, e.user.ID, vp1.ID); err != nil {
		t.Fatalf("delete voiceprint: %v", err)
	}
	if err := e.svc.DeleteVoiceprint(e.ctx, e.ws, e.user.ID, vp1.ID); !errors.Is(err, apperr.ErrNotFound) {
		t.Fatalf("expected ErrNotFound on second delete, got %v", err)
	}
}

func TestExtractCommitmentsAndFuseExportWithReminders(t *testing.T) {
	e := setupCopilot(t)

	started := time.Date(2026, 11, 30, 14, 0, 0, 0, time.UTC)
	rec, err := e.svc.Create(e.ctx, e.ws, e.user.ID, recordings.CreateInput{
		Title:     "Q4 Launch Readiness",
		StartedAt: &started,
		NotesMD: strings.Join([]string{
			"- [ ] Finalize API rate limits",
			"TODO: @Bob update the deployment checklist",
			"@Carol will send customer migration guide",
		}, "\n"),
		Attendees: []recordings.MeetingAttendee{
			{Name: "Alice", Email: "alice@example.com"},
			{Name: "Bob", Email: "bob@example.com"},
		},
	})
	if err != nil {
		t.Fatalf("create rec: %v", err)
	}

	rec, err = e.svc.AppendSegments(e.ctx, e.ws, e.user.ID, rec.ID, []recordings.TranscriptSegment{
		{ID: "1", StartMS: 0, EndMS: 8000, Speaker: "Alice", Text: "I'll publish the changelog by Friday."},
		{ID: "2", StartMS: 9000, EndMS: 16000, Speaker: "Bob", Text: "We should follow up with security before launch."},
	}, false)
	if err != nil {
		t.Fatalf("append segments: %v", err)
	}

	// Deterministic commitment extraction with reminder creation.
	extRes, err := e.svc.ExtractCommitments(e.ctx, e.ws, e.user.ID, rec.ID, true)
	if err != nil {
		t.Fatalf("ExtractCommitments: %v", err)
	}
	if extRes.AddedCount < 5 || len(extRes.Recording.ActionItems) < 5 {
		t.Fatalf("expected >=5 extracted commitments, got added=%d items=%+v", extRes.AddedCount, extRes.Recording.ActionItems)
	}
	if len(extRes.RemindersCreated) != extRes.AddedCount {
		t.Fatalf("expected %d reminders created, got %d", extRes.AddedCount, len(extRes.RemindersCreated))
	}

	// Re-running ExtractCommitments should be idempotent (0 newly added).
	extRes2, err := e.svc.ExtractCommitments(e.ctx, e.ws, e.user.ID, rec.ID, true)
	if err != nil {
		t.Fatalf("ExtractCommitments 2: %v", err)
	}
	if extRes2.AddedCount != 0 || len(extRes2.RemindersCreated) != 0 {
		t.Fatalf("expected 0 new commitments on repeat run, got added=%d reminders=%d", extRes2.AddedCount, len(extRes2.RemindersCreated))
	}

	// Seed a summary, a manual unchecked action item, and a persisted copilot hint, then fuse-export.
	summary := "Team aligned on Q4 launch milestones and security sign-off."
	items := append(extRes.Recording.ActionItems, recordings.ActionItem{
		ID:    "manual-1",
		Text:  "Archive beta feature flags",
		Owner: "Alice",
		Done:  false,
	})
	if _, err := e.svc.Update(e.ctx, e.ws, e.user.ID, rec.ID, recordings.UpdateInput{
		SummaryMD:   &summary,
		ActionItems: &items,
	}); err != nil {
		t.Fatalf("update summary/items: %v", err)
	}

	// Add a wiki page and run LiveCopilotContext so copilot_context_json has a [[...]] citation.
	pTitle := "Release Checklist"
	if _, err := e.wiki.SaveAsUser(e.ctx, e.ws, e.user.ID, wiki.Save{
		Title:    &pTitle,
		Path:     "Engineering/Release Checklist",
		Body:     "Q4 Launch Readiness checklist: finalize API rate limits and publish changelog.",
		Audience: "private",
		Mode:     wiki.ModeCreate,
	}); err != nil {
		t.Fatalf("seed wiki: %v", err)
	}
	if _, err := e.sem.IndexWorkspace(e.ctx, e.ws, 0); err != nil {
		t.Fatalf("index workspace: %v", err)
	}
	if _, err := e.svc.LiveCopilotContext(e.ctx, e.ws, e.user.ID, rec.ID, "Q4 Launch Readiness Release Checklist", "", 5); err != nil {
		t.Fatalf("LiveCopilotContext: %v", err)
	}

	fuseRes, err := e.svc.FuseAndExportToKnowledge(e.ctx, e.ws, e.user.ID, rec.ID, "Meetings", true)
	if err != nil {
		t.Fatalf("FuseAndExportToKnowledge: %v", err)
	}
	if !fuseRes.Created || fuseRes.Path != "Meetings/2026-11-30 Q4 Launch Readiness" {
		t.Fatalf("unexpected fuse export result: %+v", fuseRes)
	}
	// Only the 1 newly added manual unchecked item should create a new reminder (earlier ones were already synced).
	if len(fuseRes.RemindersCreated) != 1 || fuseRes.RemindersCreated[0].Title != "Archive beta feature flags" {
		t.Fatalf("expected 1 new reminder for manual item, got %+v", fuseRes.RemindersCreated)
	}

	pageCtx := pageview.Person(e.ctx, e.user.ID)
	_, ver, err := wiki.OpenPage(pageCtx, e.q, e.ws, fuseRes.Path)
	if err != nil {
		t.Fatalf("open fused page: %v", err)
	}
	if ver.BodyMd == nil {
		t.Fatalf("expected non-nil BodyMd")
	}
	body := *ver.BodyMd
	for _, want := range []string{
		"# Q4 Launch Readiness",
		"## Private Notes",
		"Finalize API rate limits",
		"## Summary",
		"Team aligned on Q4 launch milestones",
		"## Action Items",
		"- [ ] Archive beta feature flags — *Alice*",
		"## Referenced Context",
		"[[Engineering/Release Checklist]]",
		"## Transcript",
		"- **[00:00] Alice:** I'll publish the changelog by Friday.",
	} {
		if !strings.Contains(body, want) {
			t.Fatalf("fused Knowledge page missing %q in:\n%s", want, body)
		}
	}
}
