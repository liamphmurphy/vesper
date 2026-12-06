package artifacts_test

import (
	"context"
	"errors"
	"io"
	"strings"
	"sync"
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/pageview"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
)

type fakeBlobs struct {
	mu   sync.Mutex
	objs map[string]string
}

func (f *fakeBlobs) Put(_ context.Context, _, key string, body io.Reader, _ int64, _ string) error {
	b, _ := io.ReadAll(body)
	f.mu.Lock()
	defer f.mu.Unlock()
	f.objs[key] = string(b)
	return nil
}

func (f *fakeBlobs) Delete(_ context.Context, _, key string) error {
	f.mu.Lock()
	defer f.mu.Unlock()
	delete(f.objs, key)
	return nil
}

type fixture struct {
	svc   *artifacts.Service
	blobs *fakeBlobs
	q     *store.Queries
	ws    uuid.UUID
	maya  artifacts.Actor
	atlas store.Agent
}

func setup(t *testing.T) fixture {
	t.Helper()
	pool := testdb.New(t)
	ctx := context.Background()
	blobs := &fakeBlobs{objs: map[string]string{}}
	svc := &artifacts.Service{Pool: pool, Blobs: blobs, Bucket: "artifacts"}
	if _, err := seed.Run(ctx, pool, seed.Options{Demo: true, Artifacts: svc}); err != nil {
		t.Fatalf("seed: %v", err)
	}
	q := store.New(pool)
	u, err := q.GetLocalUser(ctx)
	if err != nil {
		t.Fatal(err)
	}
	ag, err := agents.EnsureAssistant(ctx, q, u.WorkspaceID)
	if err != nil {
		t.Fatalf("ensure assistant: %v", err)
	}
	f := fixture{svc: svc, blobs: blobs, q: q, ws: u.WorkspaceID, maya: artifacts.Actor{Type: "user", ID: u.ID}, atlas: ag}
	blobs.objs = map[string]string{} // ignore the seeded design file
	return f
}

func md(s string) artifacts.Content { return artifacts.Content{BodyMD: &s} }

func outline(t *testing.T, f fixture, a store.Artifact) []store.ListSectionsWithCitationsRow {
	t.Helper()
	a, err := f.q.GetArtifact(context.Background(), store.GetArtifactParams{ID: a.ID, WorkspaceID: f.ws, Viewer: pageview.From(context.Background()).UserID})
	if err != nil {
		t.Fatal(err)
	}
	rows, err := f.q.ListSectionsWithCitations(context.Background(), store.ListSectionsWithCitationsParams{ArtifactID: a.ID, VersionID: *a.CurrentVersionID, Viewer: pageview.From(context.Background()).UserID})
	if err != nil {
		t.Fatal(err)
	}
	return rows
}

func TestCreateMarkdownExtractsOutlineAndDefaults(t *testing.T) {
	f := setup(t)
	ctx := context.Background()
	a, err := f.svc.Create(ctx, f.ws, f.maya, artifacts.NewArtifact{
		Type:    "spec",
		Content: md("# Payout batching spec\n\nBatch payouts per merchant via the zephyr scheduler.\n\n## Scheduling\n\n## Failure handling\n"),
	})
	if err != nil {
		t.Fatal(err)
	}
	if a.Title != "Payout batching spec" {
		t.Errorf("title from first heading = %q", a.Title)
	}
	got := outline(t, f, a)
	if len(got) != 3 || got[1].Anchor != "scheduling" || got[2].Level != 2 {
		t.Fatalf("outline = %+v", got)
	}
	a, _ = f.q.GetArtifact(ctx, store.GetArtifactParams{ID: a.ID, WorkspaceID: f.ws, Viewer: pageview.From(ctx).UserID})
	if a.Summary != "Batch payouts per merchant via the zephyr scheduler." {
		t.Errorf("summary = %q", a.Summary)
	}
	list, err := f.q.ListArtifacts(ctx, store.ListArtifactsParams{WorkspaceID: f.ws, Q: ptr("zephyr"), Viewer: pageview.From(ctx).UserID, IncludeAgent: pageview.From(ctx).IncludeAgent})
	if err != nil || len(list) != 1 || list[0].ID != a.ID {
		t.Fatalf("full-text search over contents: %v %v", len(list), err)
	}
}

func TestADRsAreNumberedInOrder(t *testing.T) {
	f := setup(t)
	ctx := context.Background()
	var nums []int32
	for _, title := range []string{"Use River for jobs", "Use SSE for realtime"} {
		a, err := f.svc.Create(ctx, f.ws, f.maya, artifacts.NewArtifact{Type: "adr", Title: title, Content: md("Decision.")})
		if err != nil {
			t.Fatal(err)
		}
		nums = append(nums, *a.Number)
	}
	// The demo seeds ADR-012, so numbering continues from there.
	if nums[0] != 13 || nums[1] != 14 {
		t.Fatalf("ADR numbers = %v", nums)
	}
	if got := *artifacts.DisplayID("adr", &nums[0]); got != "ADR-013" {
		t.Fatalf("display id = %s", got)
	}
	// Imports keep their number, and a taken number is rejected.
	seven := int32(7)
	a, err := f.svc.Create(ctx, f.ws, f.maya, artifacts.NewArtifact{Type: "adr", Title: "Imported", Number: &seven, Content: md("x")})
	if err != nil || *a.Number != 7 {
		t.Fatalf("explicit number: %v", err)
	}
	if _, err := f.svc.Create(ctx, f.ws, f.maya, artifacts.NewArtifact{Type: "adr", Title: "Dup", Number: &seven, Content: md("x")}); err == nil {
		t.Fatal("duplicate ADR number accepted")
	}
}

func TestCitationsSurviveNewVersions(t *testing.T) {
	f := setup(t)
	ctx := context.Background()
	a, err := f.svc.Create(ctx, f.ws, f.maya, artifacts.NewArtifact{Type: "prd", Title: "Payouts PRD", Content: md("## Goals\n\n## Risks\n")})
	if err != nil {
		t.Fatal(err)
	}
	a, _ = f.q.GetArtifact(ctx, store.GetArtifactParams{ID: a.ID, WorkspaceID: f.ws, Viewer: pageview.From(ctx).UserID})
	for range 3 {
		if err := artifacts.RecordRead(ctx, f.q, a, f.atlas.ID, nil, "risks", nil); err != nil {
			t.Fatal(err)
		}
	}
	if err := artifacts.RecordRead(ctx, f.q, a, f.atlas.ID, nil, "missing", nil); err == nil {
		t.Fatal("reading an unknown section should fail")
	}
	if _, err := f.svc.AddVersion(ctx, f.ws, f.maya, a.ID, artifacts.NewVersion{Content: md("## Goals\n\n## Scope\n\n## Risks\n")}); err != nil {
		t.Fatal(err)
	}
	got := outline(t, f, a)
	if len(got) != 3 || got[2].Anchor != "risks" || got[2].Citations != 3 || got[0].Citations != 0 {
		t.Fatalf("citations after new version = %+v", got)
	}
	versions, _ := f.q.ListArtifactVersions(ctx, store.ListArtifactVersionsParams{ArtifactID: a.ID, Viewer: pageview.From(ctx).UserID})
	if len(versions) != 2 || versions[0].Label != "v2" {
		t.Fatalf("versions = %+v", versions)
	}
}

func TestFilesGoToObjectStorage(t *testing.T) {
	f := setup(t)
	ctx := context.Background()
	pdf := "%PDF-1.7 fake"
	a, err := f.svc.Create(ctx, f.ws, f.maya, artifacts.NewArtifact{Type: "design",
		Content: artifacts.Content{File: &artifacts.File{Name: "../Checkout flow v2.pdf", ContentType: "application/pdf", Size: int64(len(pdf)), Body: strings.NewReader(pdf)}}})
	if err != nil {
		t.Fatal(err)
	}
	if a.Title != "Checkout flow v2" {
		t.Errorf("title from filename = %q", a.Title)
	}
	a, _ = f.q.GetArtifact(ctx, store.GetArtifactParams{ID: a.ID, WorkspaceID: f.ws, Viewer: pageview.From(ctx).UserID})
	v, err := f.q.GetArtifactVersion(ctx, store.GetArtifactVersionParams{ID: *a.CurrentVersionID, ArtifactID: a.ID, WorkspaceID: f.ws, Viewer: pageview.From(ctx).UserID})
	if err != nil {
		t.Fatal(err)
	}
	if v.BodyMd != nil || v.BlobKey == nil || *v.Filename != "Checkout-flow-v2.pdf" {
		t.Fatalf("version = %+v", v)
	}
	if f.blobs.objs[*v.BlobKey] != pdf {
		t.Fatal("blob not stored")
	}

	// A markdown upload is stored as text, not as a blob.
	note := "# Upload notes\n\n## Steps\n"
	m, err := f.svc.Create(ctx, f.ws, f.maya, artifacts.NewArtifact{Type: "spec",
		Content: artifacts.Content{File: &artifacts.File{Name: "notes.md", ContentType: "application/octet-stream", Size: int64(len(note)), Body: strings.NewReader(note)}}})
	if err != nil {
		t.Fatal(err)
	}
	if len(outline(t, f, m)) != 2 || len(f.blobs.objs) != 1 {
		t.Fatalf("markdown upload should be outlined text, blobs=%d", len(f.blobs.objs))
	}
}

func TestFailedCreateRemovesUploadedBlob(t *testing.T) {
	f := setup(t)
	_, err := f.svc.Create(context.Background(), uuid.New(), f.maya, artifacts.NewArtifact{Type: "design",
		Content: artifacts.Content{File: &artifacts.File{Name: "x.png", ContentType: "image/png", Size: 3, Body: strings.NewReader("png")}}})
	if err == nil {
		t.Fatal("expected create with unknown workspace to fail")
	}
	if len(f.blobs.objs) != 0 {
		t.Fatal("orphaned blob left behind")
	}
}

func TestContentValidation(t *testing.T) {
	f := setup(t)
	ctx := context.Background()
	body := "x"
	for name, in := range map[string]artifacts.NewArtifact{
		"neither": {Type: "spec", Title: "t"},
		"both":    {Type: "spec", Title: "t", Content: artifacts.Content{BodyMD: &body, File: &artifacts.File{Name: "a.png", Size: 1, Body: strings.NewReader("a")}}},
		"blank":   {Type: "spec", Title: "t", Content: md("   \n")},
		"type":    {Type: "memo", Title: "t", Content: md("x")},
		"title":   {Type: "spec", Content: md("no heading here")},
	} {
		var ve *apperr.ValidationError
		if _, err := f.svc.Create(ctx, f.ws, f.maya, in); !errors.As(err, &ve) {
			t.Errorf("%s: want validation error, got %v", name, err)
		}
	}
}

func ptr[T any](v T) *T { return &v }

func deref(s *string) string {
	if s == nil {
		return ""
	}
	return *s
}
