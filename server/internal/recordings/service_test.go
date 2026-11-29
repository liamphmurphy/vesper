package recordings_test

import (
	"bytes"
	"context"
	"errors"
	"io"
	"strings"
	"testing"
	"time"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/blob"
	"github.com/liamphmurphy/vesper/server/internal/pageview"
	"github.com/liamphmurphy/vesper/server/internal/recordings"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
	"github.com/liamphmurphy/vesper/server/internal/tracker"
	"github.com/liamphmurphy/vesper/server/internal/wiki"
)

type testEnv struct {
	ctx   context.Context
	ws    uuid.UUID
	user  store.User
	blobs *blob.Store
	wiki  *wiki.Service
	q     *store.Queries
	svc   *recordings.Service
}

func setup(t *testing.T) testEnv {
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
	svc := &recordings.Service{
		Pool:   pool,
		Blobs:  blobs,
		Bucket: "artifacts",
		Wiki:   wikiSvc,
	}
	return testEnv{
		ctx:   ctx,
		ws:    u.WorkspaceID,
		user:  u,
		blobs: blobs,
		wiki:  wikiSvc,
		q:     q,
		svc:   svc,
	}
}

func isValidationErr(err error) bool {
	var ve *apperr.ValidationError
	return errors.As(err, &ve)
}

func TestCRUDAndUpdate(t *testing.T) {
	e := setup(t)

	calID := uuid.New()
	started := time.Date(2026, 11, 29, 15, 0, 0, 0, time.UTC)

	rec, err := e.svc.Create(e.ctx, e.ws, e.user.ID, recordings.CreateInput{
		Title:           "Q4 Roadmap Sync",
		SourceKind:      recordings.SourceMeeting,
		HasSystemAudio:  true,
		CalendarEventID: &calID,
		StartedAt:       &started,
	})
	if err != nil {
		t.Fatalf("create: %v", err)
	}
	if rec.Title != "Q4 Roadmap Sync" || rec.SourceKind != recordings.SourceMeeting || rec.Status != recordings.StatusRecording {
		t.Fatalf("unexpected created recording: %+v", rec)
	}
	if !rec.HasSystemAudio || rec.CalendarEventID == nil || *rec.CalendarEventID != calID {
		t.Fatalf("expected system audio and calendar event id, got %+v", rec)
	}
	if len(rec.Segments) != 0 || len(rec.ActionItems) != 0 {
		t.Fatalf("expected empty slices, got segs=%d actions=%d", len(rec.Segments), len(rec.ActionItems))
	}

	got, err := e.svc.Get(e.ctx, e.ws, e.user.ID, rec.ID)
	if err != nil {
		t.Fatalf("get: %v", err)
	}
	if got.ID != rec.ID || got.Title != rec.Title {
		t.Fatalf("get mismatch: %+v", got)
	}

	// Isolation: different user cannot get this recording.
	if _, err := e.svc.Get(e.ctx, e.ws, uuid.New(), rec.ID); !errors.Is(err, apperr.ErrNotFound) {
		t.Fatalf("expected ErrNotFound for other user, got %v", err)
	}

	// Create a second recording of a different kind.
	memo, err := e.svc.Create(e.ctx, e.ws, e.user.ID, recordings.CreateInput{
		Title:      "Walk Idea",
		SourceKind: recordings.SourceVoiceMemo,
	})
	if err != nil {
		t.Fatalf("create memo: %v", err)
	}

	// List all and list filtered by source_kind.
	all, err := e.svc.List(e.ctx, e.ws, e.user.ID, recordings.ListFilter{})
	if err != nil || len(all) != 2 {
		t.Fatalf("list all: len=%d err=%v", len(all), err)
	}
	memos, err := e.svc.List(e.ctx, e.ws, e.user.ID, recordings.ListFilter{SourceKind: recordings.SourceVoiceMemo})
	if err != nil || len(memos) != 1 || memos[0].ID != memo.ID {
		t.Fatalf("list memos: %+v err=%v", memos, err)
	}

	// Update fields, action items, and clear calendar event ID.
	newTitle := "Q4 Roadmap Final"
	newStatus := recordings.StatusReady
	dur := int64(90500)
	ended := started.Add(90 * time.Second)
	summary := "Aligned on shipping the local meeting recorder in Q4."
	actions := []recordings.ActionItem{
		{Text: "Ship audio recorder backend", Owner: "Alice", Done: true},
		{Text: "Wire UI playback controls", Owner: "Bob", Done: false},
	}
	updated, err := e.svc.Update(e.ctx, e.ws, e.user.ID, rec.ID, recordings.UpdateInput{
		Title:                &newTitle,
		Status:               &newStatus,
		DurationMS:           &dur,
		EndedAt:              &ended,
		SummaryMD:            &summary,
		ActionItems:          &actions,
		ClearCalendarEventID: true,
	})
	if err != nil {
		t.Fatalf("update: %v", err)
	}
	if updated.Title != newTitle || updated.Status != recordings.StatusReady || updated.DurationMS != 90500 {
		t.Fatalf("unexpected updated fields: %+v", updated)
	}
	if updated.EndedAt == nil || updated.CalendarEventID != nil {
		t.Fatalf("expected ended_at set and calendar_event_id cleared: %+v", updated)
	}
	if len(updated.ActionItems) != 2 || updated.ActionItems[0].ID == "" || updated.ActionItems[0].Owner != "Alice" {
		t.Fatalf("unexpected action items: %+v", updated.ActionItems)
	}

	// Invalid status should fail with validation error.
	badStatus := "bogus"
	if _, err := e.svc.Update(e.ctx, e.ws, e.user.ID, rec.ID, recordings.UpdateInput{Status: &badStatus}); !isValidationErr(err) {
		t.Fatalf("expected validation error for bad status, got %v", err)
	}

	// Delete recording.
	if err := e.svc.Delete(e.ctx, e.ws, e.user.ID, rec.ID); err != nil {
		t.Fatalf("delete: %v", err)
	}
	if _, err := e.svc.Get(e.ctx, e.ws, e.user.ID, rec.ID); !errors.Is(err, apperr.ErrNotFound) {
		t.Fatalf("expected ErrNotFound after delete, got %v", err)
	}
}

func TestAppendSegmentsAndSpeakerRename(t *testing.T) {
	e := setup(t)

	rec, err := e.svc.Create(e.ctx, e.ws, e.user.ID, recordings.CreateInput{Title: "Design Review"})
	if err != nil {
		t.Fatalf("create: %v", err)
	}

	// Insert out-of-order segments.
	rec, err = e.svc.AppendSegments(e.ctx, e.ws, e.user.ID, rec.ID, []recordings.TranscriptSegment{
		{ID: "seg-2", StartMS: 65000, EndMS: 72000, Speaker: "Speaker 2", Text: "Sounds great, let's ship it."},
		{ID: "seg-1", StartMS: 5000, EndMS: 12000, Speaker: "Speaker 1", Text: "Welcome everyone to the review."},
	}, false)
	if err != nil {
		t.Fatalf("append segments: %v", err)
	}
	if len(rec.Segments) != 2 {
		t.Fatalf("expected 2 segments, got %d", len(rec.Segments))
	}
	if rec.Segments[0].ID != "seg-1" || rec.Segments[1].ID != "seg-2" {
		t.Fatalf("expected segments sorted by start_ms, got %+v", rec.Segments)
	}
	if rec.DurationMS != 72000 {
		t.Fatalf("expected duration_ms=72000, got %d", rec.DurationMS)
	}
	wantTranscript := "[00:05] Speaker 1: Welcome everyone to the review.\n[01:05] Speaker 2: Sounds great, let's ship it."
	if rec.TranscriptText != wantTranscript {
		t.Fatalf("transcript mismatch:\ngot:  %q\nwant: %q", rec.TranscriptText, wantTranscript)
	}

	// Append a third segment and update seg-1 in place.
	rec, err = e.svc.AppendSegments(e.ctx, e.ws, e.user.ID, rec.ID, []recordings.TranscriptSegment{
		{ID: "seg-1", StartMS: 5000, EndMS: 12500, Speaker: "Speaker 1", Text: "Welcome everyone to the design review."},
		{ID: "seg-3", StartMS: 125000, EndMS: 130000, Speaker: "Speaker 1", Text: "Any final questions?"},
	}, false)
	if err != nil {
		t.Fatalf("append merge: %v", err)
	}
	if len(rec.Segments) != 3 || rec.DurationMS != 130000 {
		t.Fatalf("unexpected merged state: len=%d dur=%d", len(rec.Segments), rec.DurationMS)
	}

	// Rename Speaker 1 -> Alice and verify transcript rebuilds deterministically.
	rec, err = e.svc.Update(e.ctx, e.ws, e.user.ID, rec.ID, recordings.UpdateInput{
		SpeakerRename: &recordings.SpeakerRename{From: "Speaker 1", To: "Alice"},
	})
	if err != nil {
		t.Fatalf("speaker rename: %v", err)
	}
	if rec.Segments[0].Speaker != "Alice" || rec.Segments[2].Speaker != "Alice" || rec.Segments[1].Speaker != "Speaker 2" {
		t.Fatalf("unexpected speakers after rename: %+v", rec.Segments)
	}
	if !strings.Contains(rec.TranscriptText, "[00:05] Alice: Welcome everyone to the design review.") {
		t.Fatalf("expected rebuilt transcript with Alice, got:\n%s", rec.TranscriptText)
	}

	// Replace=true overwrites existing segments.
	rec, err = e.svc.AppendSegments(e.ctx, e.ws, e.user.ID, rec.ID, []recordings.TranscriptSegment{
		{ID: "only", StartMS: 0, EndMS: 3000, Speaker: "Bob", Text: "Replaced transcript."},
	}, true)
	if err != nil {
		t.Fatalf("replace segments: %v", err)
	}
	if len(rec.Segments) != 1 || rec.TranscriptText != "[00:00] Bob: Replaced transcript." {
		t.Fatalf("unexpected replaced state: %+v", rec)
	}
}

func TestPutOpenAndDeleteAudio(t *testing.T) {
	e := setup(t)

	rec, err := e.svc.Create(e.ctx, e.ws, e.user.ID, recordings.CreateInput{Title: "Audio Test"})
	if err != nil {
		t.Fatalf("create: %v", err)
	}

	// Opening before upload returns ErrNotFound.
	if _, _, _, err := e.svc.OpenAudio(e.ctx, e.ws, e.user.ID, rec.ID); !errors.Is(err, apperr.ErrNotFound) {
		t.Fatalf("expected ErrNotFound before upload, got %v", err)
	}

	// Reject unsupported MIME type.
	if _, err := e.svc.PutAudio(e.ctx, e.ws, e.user.ID, rec.ID, "text/plain", strings.NewReader("nope"), 1024); !isValidationErr(err) {
		t.Fatalf("expected validation error for text/plain, got %v", err)
	}

	// Reject empty upload.
	if _, err := e.svc.PutAudio(e.ctx, e.ws, e.user.ID, rec.ID, "audio/wav", bytes.NewReader(nil), 1024); !isValidationErr(err) {
		t.Fatalf("expected validation error for empty audio, got %v", err)
	}

	// Reject oversized upload.
	if _, err := e.svc.PutAudio(e.ctx, e.ws, e.user.ID, rec.ID, "audio/wav", bytes.NewReader(make([]byte, 20)), 10); !isValidationErr(err) {
		t.Fatalf("expected validation error for oversized audio, got %v", err)
	}

	// Valid upload with codec parameter in MIME type.
	payload := []byte("RIFF-fake-webm-audio-payload-bytes")
	rec, err = e.svc.PutAudio(e.ctx, e.ws, e.user.ID, rec.ID, "audio/webm; codecs=opus", bytes.NewReader(payload), 1024)
	if err != nil {
		t.Fatalf("put audio: %v", err)
	}
	wantKey := "recordings/" + e.ws.String() + "/" + rec.ID.String() + ".webm"
	if rec.AudioBlobKey != wantKey || rec.AudioMime != "audio/webm" || rec.AudioSize != int64(len(payload)) {
		t.Fatalf("unexpected audio metadata: key=%q mime=%q size=%d", rec.AudioBlobKey, rec.AudioMime, rec.AudioSize)
	}

	// Open and verify content + seekability.
	rc, contentType, size, err := e.svc.OpenAudio(e.ctx, e.ws, e.user.ID, rec.ID)
	if err != nil {
		t.Fatalf("open audio: %v", err)
	}
	defer rc.Close()
	if contentType != "audio/webm" || size != int64(len(payload)) {
		t.Fatalf("unexpected open metadata: mime=%q size=%d", contentType, size)
	}
	if _, ok := rc.(io.ReadSeeker); !ok {
		t.Fatalf("expected local blob reader to implement io.ReadSeeker")
	}
	gotBytes, err := io.ReadAll(rc)
	if err != nil {
		t.Fatalf("read audio: %v", err)
	}
	if !bytes.Equal(gotBytes, payload) {
		t.Fatalf("audio bytes mismatch")
	}

	// Replacing with a different MIME/extension cleans up the previous blob.
	mp4Payload := []byte("ftypM4A-replacement-audio")
	rec, err = e.svc.PutAudio(e.ctx, e.ws, e.user.ID, rec.ID, "audio/mp4", bytes.NewReader(mp4Payload), 1024)
	if err != nil {
		t.Fatalf("put replacement audio: %v", err)
	}
	if _, err := e.blobs.Get(e.ctx, "artifacts", wantKey); !errors.Is(err, blob.ErrNotFound) {
		t.Fatalf("expected old webm blob to be deleted, got %v", err)
	}

	// Deleting the recording deletes the current blob too.
	if err := e.svc.Delete(e.ctx, e.ws, e.user.ID, rec.ID); err != nil {
		t.Fatalf("delete: %v", err)
	}
	if _, err := e.blobs.Get(e.ctx, "artifacts", rec.AudioBlobKey); !errors.Is(err, blob.ErrNotFound) {
		t.Fatalf("expected m4a blob to be deleted on recording delete, got %v", err)
	}
}

func TestSearchTranscripts(t *testing.T) {
	e := setup(t)

	rec1, err := e.svc.Create(e.ctx, e.ws, e.user.ID, recordings.CreateInput{Title: "Architecture Sync"})
	if err != nil {
		t.Fatalf("create rec1: %v", err)
	}
	rec1, err = e.svc.AppendSegments(e.ctx, e.ws, e.user.ID, rec1.ID, []recordings.TranscriptSegment{
		{ID: "s1", StartMS: 10000, EndMS: 18000, Speaker: "Alice", Text: "Let's migrate the search index to Postgres GIN."},
		{ID: "s2", StartMS: 20000, EndMS: 28000, Speaker: "Bob", Text: "Agreed, full-text search latency will drop sharply."},
	}, false)
	if err != nil {
		t.Fatalf("append rec1: %v", err)
	}

	rec2, err := e.svc.Create(e.ctx, e.ws, e.user.ID, recordings.CreateInput{Title: "Weekly Standup"})
	if err != nil {
		t.Fatalf("create rec2: %v", err)
	}
	summary := "Discussed onboarding metrics and quarterly hiring."
	_, err = e.svc.Update(e.ctx, e.ws, e.user.ID, rec2.ID, recordings.UpdateInput{SummaryMD: &summary})
	if err != nil {
		t.Fatalf("update rec2: %v", err)
	}

	hits, err := e.svc.SearchTranscripts(e.ctx, e.ws, e.user.ID, "Postgres GIN", 10)
	if err != nil {
		t.Fatalf("search: %v", err)
	}
	if len(hits) != 1 || hits[0].RecordingID != rec1.ID {
		t.Fatalf("expected 1 hit for rec1, got %+v", hits)
	}
	if hits[0].Segment == nil || hits[0].Segment.Speaker != "Alice" {
		t.Fatalf("expected matching segment from Alice, got %+v", hits[0].Segment)
	}
	if !strings.Contains(hits[0].Snippet, "Postgres GIN") {
		t.Fatalf("expected snippet to contain query, got %q", hits[0].Snippet)
	}

	// Summary search should match rec2.
	hits, err = e.svc.SearchTranscripts(e.ctx, e.ws, e.user.ID, "onboarding metrics", 10)
	if err != nil {
		t.Fatalf("search summary: %v", err)
	}
	if len(hits) != 1 || hits[0].RecordingID != rec2.ID || hits[0].Segment != nil {
		t.Fatalf("expected summary hit for rec2, got %+v", hits)
	}
}

func TestFormatMarkdownAndExportToKnowledge(t *testing.T) {
	e := setup(t)

	started := time.Date(2026, 11, 29, 17, 30, 0, 0, time.UTC)
	rec, err := e.svc.Create(e.ctx, e.ws, e.user.ID, recordings.CreateInput{
		Title:      "Launch Readiness",
		SourceKind: recordings.SourceMeeting,
		StartedAt:  &started,
	})
	if err != nil {
		t.Fatalf("create: %v", err)
	}
	rec, err = e.svc.AppendSegments(e.ctx, e.ws, e.user.ID, rec.ID, []recordings.TranscriptSegment{
		{ID: "1", StartMS: 0, EndMS: 15000, Speaker: "Alice", Text: "All server tests are green."},
		{ID: "2", StartMS: 15000, EndMS: 65000, Speaker: "Bob", Text: "Audio playback works with range requests."},
	}, false)
	if err != nil {
		t.Fatalf("append: %v", err)
	}
	summary := "Team confirmed readiness for launch."
	actions := []recordings.ActionItem{
		{ID: "a1", Text: "Publish release notes", Owner: "Alice", Done: false},
		{ID: "a2", Text: "Verify migrations", Owner: "Bob", Done: true},
	}
	rec, err = e.svc.Update(e.ctx, e.ws, e.user.ID, rec.ID, recordings.UpdateInput{
		SummaryMD:   &summary,
		ActionItems: &actions,
	})
	if err != nil {
		t.Fatalf("update: %v", err)
	}

	md := recordings.FormatMarkdown(rec)
	for _, want := range []string{
		"date: 2026-11-29",
		`duration: "1m 05s"`,
		"source: meeting",
		`"Alice"`,
		`"Bob"`,
		"# Launch Readiness",
		"## Summary",
		"Team confirmed readiness for launch.",
		"## Action Items",
		"- [ ] Publish release notes — *Alice*",
		"- [x] Verify migrations — *Bob*",
		"## Transcript",
		"- **[00:00] Alice:** All server tests are green.",
		"- **[00:15] Bob:** Audio playback works with range requests.",
	} {
		if !strings.Contains(md, want) {
			t.Fatalf("FormatMarkdown missing %q in:\n%s", want, md)
		}
	}

	// First export creates the Knowledge page.
	exported, res1, err := e.svc.ExportToKnowledge(e.ctx, e.ws, e.user.ID, rec.ID, "Meetings")
	if err != nil {
		t.Fatalf("export to knowledge: %v", err)
	}
	if !res1.Created {
		t.Fatalf("expected Created=true on first export")
	}
	if exported.KnowledgePagePath != "Meetings/2026-11-29 Launch Readiness" {
		t.Fatalf("unexpected knowledge_page_path: %q", exported.KnowledgePagePath)
	}

	// Verify the page is readable in wiki.
	pageCtx := pageview.Person(e.ctx, e.user.ID)
	art, ver, err := wiki.OpenPage(pageCtx, e.q, e.ws, exported.KnowledgePagePath)
	if err != nil {
		t.Fatalf("open exported page: %v", err)
	}
	if art.ID != res1.Note.ID || ver.BodyMd == nil || !strings.Contains(*ver.BodyMd, "All server tests are green.") {
		t.Fatalf("exported page content mismatch")
	}

	// Re-exporting updates the existing page in place.
	updatedSummary := "Team confirmed readiness and signed off."
	_, err = e.svc.Update(e.ctx, e.ws, e.user.ID, rec.ID, recordings.UpdateInput{SummaryMD: &updatedSummary})
	if err != nil {
		t.Fatalf("update summary: %v", err)
	}
	exported2, res2, err := e.svc.ExportToKnowledge(e.ctx, e.ws, e.user.ID, rec.ID, "")
	if err != nil {
		t.Fatalf("re-export: %v", err)
	}
	if res2.Created {
		t.Fatalf("expected Created=false on re-export")
	}
	if res2.Note.ID != res1.Note.ID || exported2.KnowledgePagePath != exported.KnowledgePagePath {
		t.Fatalf("expected same page to be updated: id1=%s id2=%s path1=%q path2=%q", res1.Note.ID, res2.Note.ID, exported.KnowledgePagePath, exported2.KnowledgePagePath)
	}
}
