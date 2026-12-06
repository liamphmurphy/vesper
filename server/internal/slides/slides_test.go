package slides

import (
	"bytes"
	"context"
	"crypto/sha256"
	"encoding/binary"
	"errors"
	"fmt"
	"hash/crc32"
	"image"
	"image/color"
	"image/gif"
	"image/jpeg"
	"image/png"
	"io"
	"strings"
	"sync"
	"testing"
	"time"
	"unicode/utf8"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgxpool"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/canvas"
	"github.com/liamphmurphy/vesper/server/internal/deck"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/seed"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/testdb"
	"github.com/liamphmurphy/vesper/server/internal/tracker"
)

func assertValidationErr(t *testing.T, err error, wantField, wantSubstr string) {
	t.Helper()
	if err == nil {
		t.Fatalf("expected validation error on %q, got nil", wantField)
	}
	var ve *apperr.ValidationError
	if !errors.As(err, &ve) {
		t.Fatalf("expected *apperr.ValidationError, got %T (%v)", err, err)
	}
	if ve.Field != wantField {
		t.Fatalf("validation field = %q, want %q (err=%v)", ve.Field, wantField, err)
	}
	if wantSubstr != "" && !strings.Contains(ve.Msg, wantSubstr) {
		t.Fatalf("validation msg = %q, want substring %q", ve.Msg, wantSubstr)
	}
}

func makePNG(t *testing.T, w, h int) []byte {
	t.Helper()
	img := image.NewRGBA(image.Rect(0, 0, w, h))
	img.Set(0, 0, color.RGBA{R: 12, G: 34, B: 56, A: 255})
	var buf bytes.Buffer
	if err := png.Encode(&buf, img); err != nil {
		t.Fatal(err)
	}
	return buf.Bytes()
}

func makeJPEG(t *testing.T, w, h int) []byte {
	t.Helper()
	img := image.NewRGBA(image.Rect(0, 0, w, h))
	img.Set(0, 0, color.RGBA{R: 200, G: 100, B: 50, A: 255})
	var buf bytes.Buffer
	if err := jpeg.Encode(&buf, img, &jpeg.Options{Quality: 85}); err != nil {
		t.Fatal(err)
	}
	return buf.Bytes()
}

func makeGIF(t *testing.T, w, h int) []byte {
	t.Helper()
	img := image.NewPaletted(image.Rect(0, 0, w, h), color.Palette{color.Black, color.White})
	var buf bytes.Buffer
	if err := gif.Encode(&buf, img, nil); err != nil {
		t.Fatal(err)
	}
	return buf.Bytes()
}

// makePNGHeader builds a minimal valid PNG header (signature + IHDR chunk) with
// arbitrary dimensions so image.DecodeConfig can test MaxAssetEdge boundaries
// without allocating multi-megapixel pixel buffers.
func makePNGHeader(w, h uint32) []byte {
	var buf bytes.Buffer
	buf.Write([]byte{0x89, 'P', 'N', 'G', '\r', '\n', 0x1a, '\n'})
	ihdr := make([]byte, 13)
	binary.BigEndian.PutUint32(ihdr[0:4], w)
	binary.BigEndian.PutUint32(ihdr[4:8], h)
	ihdr[8] = 8 // bit depth
	ihdr[9] = 2 // truecolor
	var lenBuf [4]byte
	binary.BigEndian.PutUint32(lenBuf[:], uint32(len(ihdr)))
	buf.Write(lenBuf[:])
	chunk := append([]byte("IHDR"), ihdr...)
	buf.Write(chunk)
	var crcBuf [4]byte
	binary.BigEndian.PutUint32(crcBuf[:], crc32.ChecksumIEEE(chunk))
	buf.Write(crcBuf[:])
	return buf.Bytes()
}

type errReader struct{ err error }

func (e errReader) Read([]byte) (int, error) { return 0, e.err }

func TestCleanTitle(t *testing.T) {
	t.Parallel()

	maxASCII := strings.Repeat("a", 200)
	maxMultibyte := strings.Repeat("🚀", 200)

	cases := []struct {
		name string
		in   string
		want string
	}{
		{"empty defaults to untitled", "", UntitledTitle},
		{"whitespace-only defaults to untitled", "   \t\n\r  ", UntitledTitle},
		{"collapses internal and outer whitespace", "  Q4\t\tRoadmap \n Review  ", "Q4 Roadmap Review"},
		{"exact 200 ascii runes", maxASCII, maxASCII},
		{"exact 200 multibyte runes", maxMultibyte, maxMultibyte},
		{"200 runes after trimming extra spaces", "   " + maxASCII + "\n\t", maxASCII},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			t.Parallel()
			got, err := CleanTitle(tc.in)
			if err != nil {
				t.Fatalf("CleanTitle(%q) unexpected err: %v", tc.in, err)
			}
			if got != tc.want {
				t.Fatalf("CleanTitle(%q) = %q, want %q", tc.in, got, tc.want)
			}
		})
	}

	t.Run("rejects 201 ascii runes", func(t *testing.T) {
		t.Parallel()
		_, err := CleanTitle(strings.Repeat("x", 201))
		assertValidationErr(t, err, "title", "200")
	})

	t.Run("rejects 201 multibyte runes", func(t *testing.T) {
		t.Parallel()
		_, err := CleanTitle(strings.Repeat("日", 201))
		assertValidationErr(t, err, "title", "200")
	})
}

func TestReadAsset(t *testing.T) {
	t.Parallel()

	ws := uuid.New()
	user := uuid.New()

	t.Run("valid PNG and content-addressed key scoping", func(t *testing.T) {
		t.Parallel()
		raw := makePNG(t, 12, 7)
		a, err := ReadAsset(bytes.NewReader(raw), ws, user)
		if err != nil {
			t.Fatalf("ReadAsset(PNG) err: %v", err)
		}
		if a.Mime != "image/png" || a.Width != 12 || a.Height != 7 {
			t.Fatalf("got mime=%q %dx%d, want image/png 12x7", a.Mime, a.Width, a.Height)
		}
		if !bytes.Equal(a.Bytes, raw) {
			t.Fatal("returned bytes differ from input")
		}
		wantKey := fmt.Sprintf("slides/%s/%s/%x", ws, user, sha256.Sum256(raw))
		if a.Key != wantKey {
			t.Fatalf("key = %q, want %q", a.Key, wantKey)
		}

		otherUser, err := ReadAsset(bytes.NewReader(raw), ws, uuid.New())
		if err != nil {
			t.Fatal(err)
		}
		if otherUser.Key == a.Key {
			t.Fatalf("different users got identical key %q", a.Key)
		}
		otherWS, err := ReadAsset(bytes.NewReader(raw), uuid.New(), user)
		if err != nil {
			t.Fatal(err)
		}
		if otherWS.Key == a.Key {
			t.Fatalf("different workspaces got identical key %q", a.Key)
		}
	})

	t.Run("valid JPEG", func(t *testing.T) {
		t.Parallel()
		raw := makeJPEG(t, 16, 9)
		a, err := ReadAsset(bytes.NewReader(raw), ws, user)
		if err != nil {
			t.Fatalf("ReadAsset(JPEG) err: %v", err)
		}
		if a.Mime != "image/jpeg" || a.Width != 16 || a.Height != 9 {
			t.Fatalf("got mime=%q %dx%d, want image/jpeg 16x9", a.Mime, a.Width, a.Height)
		}
	})

	t.Run("exact MaxAssetEdge boundary accepted", func(t *testing.T) {
		t.Parallel()
		a, err := ReadAsset(bytes.NewReader(makePNGHeader(MaxAssetEdge, 1)), ws, user)
		if err != nil {
			t.Fatalf("ReadAsset(8192x1) err: %v", err)
		}
		if a.Width != MaxAssetEdge || a.Height != 1 {
			t.Fatalf("got %dx%d, want %dx1", a.Width, a.Height, MaxAssetEdge)
		}
	})

	t.Run("empty upload rejected", func(t *testing.T) {
		t.Parallel()
		_, err := ReadAsset(bytes.NewReader(nil), ws, user)
		assertValidationErr(t, err, "file", "empty")
	})

	t.Run("reader error rejected", func(t *testing.T) {
		t.Parallel()
		_, err := ReadAsset(errReader{err: io.ErrUnexpectedEOF}, ws, user)
		assertValidationErr(t, err, "file", "couldn't read")
	})

	t.Run("oversized upload rejected", func(t *testing.T) {
		t.Parallel()
		tooBig := bytes.NewReader(make([]byte, MaxAssetBytes+1))
		_, err := ReadAsset(tooBig, ws, user)
		assertValidationErr(t, err, "file", "10 MB")
	})

	t.Run("unsupported MIME types rejected", func(t *testing.T) {
		t.Parallel()
		for name, payload := range map[string][]byte{
			"plain text": []byte("hello slides"),
			"svg":        []byte(`<svg xmlns="http://www.w3.org/2000/svg"></svg>`),
			"gif":        makeGIF(t, 4, 4),
		} {
			t.Run(name, func(t *testing.T) {
				t.Parallel()
				_, err := ReadAsset(bytes.NewReader(payload), ws, user)
				assertValidationErr(t, err, "file", "PNG or JPEG")
			})
		}
	})

	t.Run("corrupt PNG fails DecodeConfig", func(t *testing.T) {
		t.Parallel()
		corrupt := []byte{0x89, 'P', 'N', 'G', '\r', '\n', 0x1a, '\n', 0x00, 0x01, 0x02}
		_, err := ReadAsset(bytes.NewReader(corrupt), ws, user)
		assertValidationErr(t, err, "file", "couldn't be read")
	})

	t.Run("width or height over MaxAssetEdge rejected", func(t *testing.T) {
		t.Parallel()
		_, err := ReadAsset(bytes.NewReader(makePNGHeader(MaxAssetEdge+1, 10)), ws, user)
		assertValidationErr(t, err, "file", fmt.Sprintf("%d pixels", MaxAssetEdge))

		_, err = ReadAsset(bytes.NewReader(makePNGHeader(10, MaxAssetEdge+1)), ws, user)
		assertValidationErr(t, err, "file", fmt.Sprintf("%d pixels", MaxAssetEdge))
	})

	t.Run("zero dimension PNG rejected", func(t *testing.T) {
		t.Parallel()
		_, err := ReadAsset(bytes.NewReader(makePNGHeader(0, 10)), ws, user)
		assertValidationErr(t, err, "file", "")
	})
}

type slidesFixture struct {
	pool *pgxpool.Pool
	q    *store.Queries
	svc  *Service
	ws   uuid.UUID
	user uuid.UUID
}

func newSlidesFixture(t *testing.T) *slidesFixture {
	t.Helper()
	pool := testdb.New(t)
	ctx := t.Context()
	arts := &artifacts.Service{Pool: pool}
	if _, err := seed.Run(ctx, pool, seed.Options{Artifacts: arts}); err != nil {
		t.Fatal(err)
	}
	q := store.New(pool)
	me, err := q.GetLocalUser(ctx)
	if err != nil {
		t.Fatal(err)
	}
	rs := &runs.Service{Pool: pool, Tracker: &tracker.Service{Pool: pool}, Artifacts: arts}
	return &slidesFixture{
		pool: pool,
		q:    q,
		svc:  &Service{Pool: pool, Runs: rs},
		ws:   me.WorkspaceID,
		user: me.ID,
	}
}

func firstSlideTitle(t *testing.T, body string) string {
	t.Helper()
	d, err := deck.Parse(body)
	if err != nil {
		t.Fatalf("deck.Parse: %v", err)
	}
	if len(d.Slides) == 0 {
		t.Fatal("deck has no slides")
	}
	for _, el := range d.Slides[0].Elements {
		if el.Placeholder == "title" && len(el.Paragraphs) > 0 && len(el.Paragraphs[0].Runs) > 0 {
			return el.Paragraphs[0].Runs[0].Text
		}
	}
	return ""
}

func TestEnsureSpace(t *testing.T) {
	t.Parallel()
	f := newSlidesFixture(t)
	ctx := t.Context()

	sp1, err := f.svc.EnsureSpace(ctx, f.ws, f.user)
	if err != nil {
		t.Fatalf("EnsureSpace first call: %v", err)
	}
	if sp1.Name != "Slides" || sp1.Color != "violet" || sp1.App == nil || *sp1.App != AppName || sp1.Instructions != SpaceInstructions {
		t.Fatalf("unexpected space fields: name=%q color=%q app=%v instructionsMatch=%v",
			sp1.Name, sp1.Color, sp1.App, sp1.Instructions == SpaceInstructions)
	}

	sp2, err := f.svc.EnsureSpace(ctx, f.ws, f.user)
	if err != nil {
		t.Fatalf("EnsureSpace second call: %v", err)
	}
	if sp2.ID != sp1.ID {
		t.Fatalf("EnsureSpace not idempotent: got %s, want %s", sp2.ID, sp1.ID)
	}

	other, err := f.q.CreateUser(ctx, store.CreateUserParams{
		WorkspaceID: f.ws,
		Name:        "Other",
		Email:       "other-slides@example.com",
		Initials:    "OT",
	})
	if err != nil {
		t.Fatal(err)
	}
	otherSp, err := f.svc.EnsureSpace(ctx, f.ws, other.ID)
	if err != nil {
		t.Fatal(err)
	}
	if otherSp.ID == sp1.ID {
		t.Fatalf("different user shared Slides space %s", sp1.ID)
	}
}

func TestCreate(t *testing.T) {
	t.Parallel()
	f := newSlidesFixture(t)
	ctx := t.Context()

	t.Run("named deck with theme", func(t *testing.T) {
		cv, chat, err := f.svc.Create(ctx, f.ws, f.user, "  Launch   Plan\n", "ocean")
		if err != nil {
			t.Fatalf("Create: %v", err)
		}
		if cv.Kind != canvas.KindDeck || cv.Title != "Launch Plan" || chat.Title != "Launch Plan" {
			t.Fatalf("cv=%+v chat=%+v", cv, chat)
		}
		if chat.SpaceID == nil {
			t.Fatal("expected chat to belong to Slides space")
		}
		sp, err := f.svc.EnsureSpace(ctx, f.ws, f.user)
		if err != nil {
			t.Fatal(err)
		}
		if *chat.SpaceID != sp.ID {
			t.Fatalf("chat.SpaceID = %s, want %s", *chat.SpaceID, sp.ID)
		}

		ver, err := f.q.LatestChatCanvasVersion(ctx, cv.ID)
		if err != nil {
			t.Fatal(err)
		}
		d, err := deck.Parse(ver.Body)
		if err != nil {
			t.Fatal(err)
		}
		if len(d.Slides) != 1 {
			t.Fatalf("slides = %d, want 1", len(d.Slides))
		}
		if d.Theme.Name != deck.ThemeNamed("ocean").Name {
			t.Fatalf("theme = %q, want %q", d.Theme.Name, deck.ThemeNamed("ocean").Name)
		}
		if got := firstSlideTitle(t, ver.Body); got != "Launch Plan" {
			t.Fatalf("slide title = %q, want %q", got, "Launch Plan")
		}
	})

	t.Run("empty title uses default Title placeholder instead of Untitled deck", func(t *testing.T) {
		cv, chat, err := f.svc.Create(ctx, f.ws, f.user, "   ", "light")
		if err != nil {
			t.Fatalf("Create empty title: %v", err)
		}
		if cv.Title != UntitledTitle || chat.Title != UntitledTitle {
			t.Fatalf("cv.Title=%q chat.Title=%q, want %q", cv.Title, chat.Title, UntitledTitle)
		}
		ver, err := f.q.LatestChatCanvasVersion(ctx, cv.ID)
		if err != nil {
			t.Fatal(err)
		}
		if got := firstSlideTitle(t, ver.Body); got != "Title" {
			t.Fatalf("slide title = %q, want default placeholder %q", got, "Title")
		}
	})

	t.Run("invalid title rejected before creating canvas", func(t *testing.T) {
		before, err := f.q.ListUserDecks(ctx, store.ListUserDecksParams{WorkspaceID: f.ws, UserID: f.user})
		if err != nil {
			t.Fatal(err)
		}
		_, _, err = f.svc.Create(ctx, f.ws, f.user, strings.Repeat("z", 201), "light")
		assertValidationErr(t, err, "title", "200")

		after, err := f.q.ListUserDecks(ctx, store.ListUserDecksParams{WorkspaceID: f.ws, UserID: f.user})
		if err != nil {
			t.Fatal(err)
		}
		if len(after) != len(before) {
			t.Fatalf("deck count changed on invalid Create: %d -> %d", len(before), len(after))
		}
	})
}

func TestCreateFromStarter(t *testing.T) {
	t.Parallel()
	f := newSlidesFixture(t)
	ctx := t.Context()

	t.Run("empty title uses starter name, keeps sample slide title, and assigns fresh ids", func(t *testing.T) {
		cv1, _, err := f.svc.CreateFromStarter(ctx, f.ws, f.user, "pitch", "", "dark")
		if err != nil {
			t.Fatalf("CreateFromStarter #1: %v", err)
		}
		if cv1.Title != "Pitch" {
			t.Fatalf("title = %q, want Pitch", cv1.Title)
		}
		v1, err := f.q.LatestChatCanvasVersion(ctx, cv1.ID)
		if err != nil {
			t.Fatal(err)
		}
		if v1.Note != "Started from the Pitch starter" {
			t.Fatalf("note = %q", v1.Note)
		}
		d1, err := deck.Parse(v1.Body)
		if err != nil {
			t.Fatal(err)
		}
		if d1.Theme.Name != deck.ThemeNamed("dark").Name {
			t.Fatalf("theme = %q, want %q", d1.Theme.Name, deck.ThemeNamed("dark").Name)
		}
		if len(d1.Slides) < 2 {
			t.Fatalf("expected multi-slide starter, got %d slides", len(d1.Slides))
		}
		if firstSlideTitle(t, v1.Body) == "" {
			t.Fatal("expected starter sample title to be preserved when title is empty")
		}

		cv2, _, err := f.svc.CreateFromStarter(ctx, f.ws, f.user, "pitch", "", "dark")
		if err != nil {
			t.Fatalf("CreateFromStarter #2: %v", err)
		}
		v2, err := f.q.LatestChatCanvasVersion(ctx, cv2.ID)
		if err != nil {
			t.Fatal(err)
		}
		d2, err := deck.Parse(v2.Body)
		if err != nil {
			t.Fatal(err)
		}
		if d1.Slides[0].ID == d2.Slides[0].ID {
			t.Fatalf("two starter decks reused slide ID %q", d1.Slides[0].ID)
		}
		if d1.Slides[0].Elements[0].ID == d2.Slides[0].Elements[0].ID {
			t.Fatalf("two starter decks reused element ID %q", d1.Slides[0].Elements[0].ID)
		}
	})

	t.Run("custom title overrides first slide title", func(t *testing.T) {
		cv, _, err := f.svc.CreateFromStarter(ctx, f.ws, f.user, "retro", "  Sprint 42   Retro ", "forest")
		if err != nil {
			t.Fatalf("CreateFromStarter custom title: %v", err)
		}
		if cv.Title != "Sprint 42 Retro" {
			t.Fatalf("title = %q, want Sprint 42 Retro", cv.Title)
		}
		ver, err := f.q.LatestChatCanvasVersion(ctx, cv.ID)
		if err != nil {
			t.Fatal(err)
		}
		if got := firstSlideTitle(t, ver.Body); got != "Sprint 42 Retro" {
			t.Fatalf("first slide title = %q, want Sprint 42 Retro", got)
		}
	})

	t.Run("unknown starter and invalid title rejected", func(t *testing.T) {
		_, _, err := f.svc.CreateFromStarter(ctx, f.ws, f.user, "does-not-exist", "Deck", "light")
		assertValidationErr(t, err, "starter", "starter")

		_, _, err = f.svc.CreateFromStarter(ctx, f.ws, f.user, "pitch", strings.Repeat("a", 201), "light")
		assertValidationErr(t, err, "title", "200")
	})
}

func TestDuplicate(t *testing.T) {
	t.Parallel()
	f := newSlidesFixture(t)
	ctx := t.Context()

	srcCV, _, err := f.svc.Create(ctx, f.ws, f.user, "Board Deck", "paper")
	if err != nil {
		t.Fatal(err)
	}
	v1, err := f.q.LatestChatCanvasVersion(ctx, srcCV.ID)
	if err != nil {
		t.Fatal(err)
	}

	// Save a v2 body so we prove Duplicate copies the latest version, not v1.
	updatedDeck, err := deck.Parse(v1.Body)
	if err != nil {
		t.Fatal(err)
	}
	updatedDeck.Slides[0].Notes = "Speaker notes in v2"
	v2Body, err := updatedDeck.Encode()
	if err != nil {
		t.Fatal(err)
	}
	if _, err := (&canvas.Service{Pool: f.pool}).Save(ctx, srcCV.SessionID, srcCV.ID, v1.Seq, v2Body, "add speaker notes", canvas.Actor{Type: "user", ID: f.user}); err != nil {
		t.Fatal(err)
	}

	// Attach an asset to the source deck.
	assetKey := fmt.Sprintf("slides/%s/%s/deadbeef", f.ws, f.user)
	if _, err := f.svc.AddAsset(ctx, store.CreateDeckAssetParams{
		CanvasID:    srcCV.ID,
		ID:          "a_logo",
		WorkspaceID: f.ws,
		UserID:      f.user,
		BlobKey:     assetKey,
		Mime:        "image/png",
		Width:       100,
		Height:      50,
		SizeBytes:   1234,
	}); err != nil {
		t.Fatal(err)
	}

	srcRow, err := f.q.GetMyCanvas(ctx, store.GetMyCanvasParams{ID: srcCV.ID, WorkspaceID: f.ws, UserID: f.user})
	if err != nil {
		t.Fatal(err)
	}

	dupCV, dupChat, err := f.svc.Duplicate(ctx, f.ws, f.user, srcRow)
	if err != nil {
		t.Fatalf("Duplicate: %v", err)
	}
	if dupCV.ID == srcCV.ID || dupChat.ID == srcCV.SessionID {
		t.Fatal("duplicate reused source canvas or chat ID")
	}
	if dupCV.Title != "Copy of Board Deck" {
		t.Fatalf("duplicate title = %q, want %q", dupCV.Title, "Copy of Board Deck")
	}
	dupVer, err := f.q.LatestChatCanvasVersion(ctx, dupCV.ID)
	if err != nil {
		t.Fatal(err)
	}
	if dupVer.Note != "Copied from Board Deck" {
		t.Fatalf("duplicate note = %q", dupVer.Note)
	}
	if dupVer.Body != v2Body {
		t.Fatal("duplicate body did not match source latest version (including preserved IDs and v2 notes)")
	}

	assets, err := f.q.ListDeckAssets(ctx, dupCV.ID)
	if err != nil {
		t.Fatal(err)
	}
	if len(assets) != 1 || assets[0].ID != "a_logo" || assets[0].BlobKey != assetKey {
		t.Fatalf("copied assets = %+v", assets)
	}

	t.Run("truncates long multibyte Copy of title at 200 runes", func(t *testing.T) {
		longTitle := strings.Repeat("🎨", 198) // "Copy of " (8 runes) + 198 = 206 runes
		longCV, _, err := f.svc.Create(ctx, f.ws, f.user, longTitle, "light")
		if err != nil {
			t.Fatal(err)
		}
		longRow, err := f.q.GetMyCanvas(ctx, store.GetMyCanvasParams{ID: longCV.ID, WorkspaceID: f.ws, UserID: f.user})
		if err != nil {
			t.Fatal(err)
		}
		copyCV, _, err := f.svc.Duplicate(ctx, f.ws, f.user, longRow)
		if err != nil {
			t.Fatalf("Duplicate long title: %v", err)
		}
		if !utf8.ValidString(copyCV.Title) {
			t.Fatalf("truncated title is invalid UTF-8: %q", copyCV.Title)
		}
		if got := utf8.RuneCountInString(copyCV.Title); got != 200 {
			t.Fatalf("rune count = %d, want 200", got)
		}
		if !strings.HasPrefix(copyCV.Title, "Copy of 🎨") {
			t.Fatalf("unexpected truncated prefix: %q", copyCV.Title)
		}
	})

	t.Run("missing source canvas returns error", func(t *testing.T) {
		_, _, err := f.svc.Duplicate(ctx, f.ws, f.user, store.GetMyCanvasRow{ID: uuid.New(), Title: "Ghost"})
		if !errors.Is(err, pgx.ErrNoRows) {
			t.Fatalf("err = %v, want pgx.ErrNoRows", err)
		}
	})
}

func TestRename(t *testing.T) {
	t.Parallel()
	f := newSlidesFixture(t)
	ctx := t.Context()

	cv, chat, err := f.svc.Create(ctx, f.ws, f.user, "Initial Deck", "light")
	if err != nil {
		t.Fatal(err)
	}
	row, err := f.q.GetMyCanvas(ctx, store.GetMyCanvasParams{ID: cv.ID, WorkspaceID: f.ws, UserID: f.user})
	if err != nil {
		t.Fatal(err)
	}

	got, err := f.svc.Rename(ctx, row, "  Final   Deck\t")
	if err != nil {
		t.Fatalf("Rename: %v", err)
	}
	if got != "Final Deck" {
		t.Fatalf("Rename returned %q, want Final Deck", got)
	}
	reloaded, err := f.q.GetMyCanvas(ctx, store.GetMyCanvasParams{ID: cv.ID, WorkspaceID: f.ws, UserID: f.user})
	if err != nil {
		t.Fatal(err)
	}
	if reloaded.Title != "Final Deck" {
		t.Fatalf("persisted title = %q, want Final Deck", reloaded.Title)
	}
	reloadedChat, err := f.q.GetChatSession(ctx, store.GetChatSessionParams{ID: chat.ID, WorkspaceID: f.ws})
	if err != nil {
		t.Fatal(err)
	}
	if reloadedChat.Title != "Initial Deck" {
		t.Fatalf("chat title changed to %q, expected it to remain %q", reloadedChat.Title, "Initial Deck")
	}

	got, err = f.svc.Rename(ctx, reloaded, "   ")
	if err != nil {
		t.Fatalf("Rename blank: %v", err)
	}
	if got != UntitledTitle {
		t.Fatalf("Rename blank = %q, want %q", got, UntitledTitle)
	}

	_, err = f.svc.Rename(ctx, reloaded, strings.Repeat("x", 201))
	assertValidationErr(t, err, "title", "200")
	afterInvalid, err := f.q.GetMyCanvas(ctx, store.GetMyCanvasParams{ID: cv.ID, WorkspaceID: f.ws, UserID: f.user})
	if err != nil {
		t.Fatal(err)
	}
	if afterInvalid.Title != UntitledTitle {
		t.Fatalf("title mutated after invalid Rename: %q", afterInvalid.Title)
	}
}

func TestAddAsset(t *testing.T) {
	t.Parallel()
	f := newSlidesFixture(t)
	ctx := t.Context()

	cv, _, err := f.svc.Create(ctx, f.ws, f.user, "Asset Deck", "light")
	if err != nil {
		t.Fatal(err)
	}
	key := fmt.Sprintf("slides/%s/%s/0123456789abcdef", f.ws, f.user)
	row, err := f.svc.AddAsset(ctx, store.CreateDeckAssetParams{
		CanvasID:    cv.ID,
		ID:          "a_hero",
		WorkspaceID: f.ws,
		UserID:      f.user,
		BlobKey:     key,
		Mime:        "image/jpeg",
		Width:       1920,
		Height:      1080,
		SizeBytes:   42000,
	})
	if err != nil {
		t.Fatalf("AddAsset: %v", err)
	}
	if row.CanvasID != cv.ID || row.ID != "a_hero" || row.BlobKey != key || row.Mime != "image/jpeg" || row.Width != 1920 || row.Height != 1080 || row.SizeBytes != 42000 {
		t.Fatalf("unexpected DeckAsset row: %+v", row)
	}

	got, err := f.q.GetDeckAsset(ctx, store.GetDeckAssetParams{CanvasID: cv.ID, ID: "a_hero"})
	if err != nil {
		t.Fatal(err)
	}
	if got.BlobKey != key {
		t.Fatalf("persisted BlobKey = %q, want %q", got.BlobKey, key)
	}
}

type fakeBlobDeleter struct {
	mu      sync.Mutex
	deleted []string
	buckets []string
	failOn  map[string]error
	onDel   func(key string)
}

func (d *fakeBlobDeleter) Delete(_ context.Context, bucket, key string) error {
	d.mu.Lock()
	defer d.mu.Unlock()
	if d.onDel != nil {
		d.onDel(key)
	}
	if err := d.failOn[key]; err != nil {
		return err
	}
	d.buckets = append(d.buckets, bucket)
	d.deleted = append(d.deleted, key)
	return nil
}

func sweepQueue(t *testing.T, pool *pgxpool.Pool) map[string]time.Time {
	t.Helper()
	rows, err := pool.Query(t.Context(), `SELECT blob_key, queued_at FROM deck_blob_sweep`)
	if err != nil {
		t.Fatal(err)
	}
	defer rows.Close()
	out := map[string]time.Time{}
	for rows.Next() {
		var k string
		var ts time.Time
		if err := rows.Scan(&k, &ts); err != nil {
			t.Fatal(err)
		}
		out[k] = ts
	}
	if err := rows.Err(); err != nil {
		t.Fatal(err)
	}
	return out
}

func TestSweepBlobs(t *testing.T) {
	t.Parallel()

	t.Run("deletes due unused blobs oldest-first respecting limit and cutoff", func(t *testing.T) {
		t.Parallel()
		f := newSlidesFixture(t)
		ctx := t.Context()

		t0 := time.Now().Add(-3 * time.Hour).UTC()
		t1 := time.Now().Add(-2 * time.Hour).UTC()
		tFuture := time.Now().Add(2 * time.Hour).UTC()
		cutoff := time.Now().Add(-1 * time.Hour).UTC()

		for _, row := range []struct {
			key string
			at  time.Time
		}{
			{"slides/due-oldest", t0},
			{"slides/due-second", t1},
			{"slides/not-due", tFuture},
		} {
			if _, err := f.pool.Exec(ctx, `INSERT INTO deck_blob_sweep (blob_key, queued_at) VALUES ($1, $2)`, row.key, row.at); err != nil {
				t.Fatal(err)
			}
		}

		del := &fakeBlobDeleter{}
		n, err := SweepBlobs(ctx, f.pool, del, "artifacts", cutoff, 1)
		if err != nil {
			t.Fatalf("SweepBlobs(limit=1): %v", err)
		}
		if n != 1 {
			t.Fatalf("deleted = %d, want 1", n)
		}
		if len(del.deleted) != 1 || del.deleted[0] != "slides/due-oldest" || del.buckets[0] != "artifacts" {
			t.Fatalf("deleted=%v buckets=%v", del.deleted, del.buckets)
		}

		// Second pass clears the remaining due key and leaves the future key intact.
		n, err = SweepBlobs(ctx, f.pool, del, "artifacts", cutoff, 10)
		if err != nil {
			t.Fatalf("SweepBlobs(pass 2): %v", err)
		}
		if n != 1 {
			t.Fatalf("deleted pass 2 = %d, want 1", n)
		}
		rem := sweepQueue(t, f.pool)
		if len(rem) != 1 {
			t.Fatalf("remaining queue = %v, want only slides/not-due", rem)
		}
		if _, ok := rem["slides/not-due"]; !ok {
			t.Fatalf("expected slides/not-due to remain queued, got %v", rem)
		}
	})

	t.Run("keeps blobs still referenced by another deck and dequeues them", func(t *testing.T) {
		t.Parallel()
		f := newSlidesFixture(t)
		ctx := t.Context()

		srcCV, _, err := f.svc.Create(ctx, f.ws, f.user, "Original", "light")
		if err != nil {
			t.Fatal(err)
		}
		sharedKey := fmt.Sprintf("slides/%s/%s/shared", f.ws, f.user)
		if _, err := f.svc.AddAsset(ctx, store.CreateDeckAssetParams{
			CanvasID:    srcCV.ID,
			ID:          "a_shared",
			WorkspaceID: f.ws,
			UserID:      f.user,
			BlobKey:     sharedKey,
			Mime:        "image/png",
			Width:       10,
			Height:      10,
			SizeBytes:   200,
		}); err != nil {
			t.Fatal(err)
		}
		srcRow, err := f.q.GetMyCanvas(ctx, store.GetMyCanvasParams{ID: srcCV.ID, WorkspaceID: f.ws, UserID: f.user})
		if err != nil {
			t.Fatal(err)
		}
		if _, _, err := f.svc.Duplicate(ctx, f.ws, f.user, srcRow); err != nil {
			t.Fatal(err)
		}
		// Delete asset from original deck; DB trigger queues sharedKey, but duplicate still holds a ref.
		if err := f.q.DeleteDeckAsset(ctx, store.DeleteDeckAssetParams{CanvasID: srcCV.ID, ID: "a_shared"}); err != nil {
			t.Fatal(err)
		}

		del := &fakeBlobDeleter{}
		n, err := SweepBlobs(ctx, f.pool, del, "artifacts", time.Now().Add(time.Minute), 10)
		if err != nil {
			t.Fatalf("SweepBlobs: %v", err)
		}
		if n != 0 {
			t.Fatalf("deleted = %d, want 0 (blob still in use)", n)
		}
		if len(del.deleted) != 0 {
			t.Fatalf("Delete called for in-use blob: %v", del.deleted)
		}
		if rem := sweepQueue(t, f.pool); len(rem) != 0 {
			t.Fatalf("expected in-use blob to be dequeued, remaining=%v", rem)
		}
	})

	t.Run("requeues failed deletions to back of queue and continues batch", func(t *testing.T) {
		t.Parallel()
		f := newSlidesFixture(t)
		ctx := t.Context()

		oldTime := time.Now().Add(-3 * time.Hour).UTC()
		if _, err := f.pool.Exec(ctx,
			`INSERT INTO deck_blob_sweep (blob_key, queued_at) VALUES ($1, $2), ($3, $4)`,
			"slides/fail-key", oldTime,
			"slides/ok-key", oldTime.Add(time.Minute),
		); err != nil {
			t.Fatal(err)
		}

		boom := errors.New("s3 unavailable")
		del := &fakeBlobDeleter{failOn: map[string]error{"slides/fail-key": boom}}
		cutoff := time.Now().Add(-1 * time.Hour).UTC()
		n, err := SweepBlobs(ctx, f.pool, del, "artifacts", cutoff, 10)
		if !errors.Is(err, boom) {
			t.Fatalf("err = %v, want wrapped %v", err, boom)
		}
		if n != 1 {
			t.Fatalf("deleted = %d, want 1 (ok-key should still be swept)", n)
		}
		if len(del.deleted) != 1 || del.deleted[0] != "slides/ok-key" {
			t.Fatalf("deleted = %v, want [slides/ok-key]", del.deleted)
		}
		rem := sweepQueue(t, f.pool)
		queuedAt, ok := rem["slides/fail-key"]
		if !ok || len(rem) != 1 {
			t.Fatalf("remaining queue = %v, want only slides/fail-key", rem)
		}
		if !queuedAt.After(cutoff) {
			t.Fatalf("requeued queued_at = %v, expected after cutoff %v", queuedAt, cutoff)
		}
	})

	t.Run("stops cleanly when context is cancelled mid-batch", func(t *testing.T) {
		t.Parallel()
		f := newSlidesFixture(t)
		baseCtx := t.Context()

		oldTime := time.Now().Add(-2 * time.Hour).UTC()
		if _, err := f.pool.Exec(baseCtx,
			`INSERT INTO deck_blob_sweep (blob_key, queued_at) VALUES ($1, $2), ($3, $4)`,
			"slides/first", oldTime,
			"slides/second", oldTime.Add(time.Minute),
		); err != nil {
			t.Fatal(err)
		}

		ctx, cancel := context.WithCancel(baseCtx)
		defer cancel()
		del := &fakeBlobDeleter{
			onDel: func(key string) {
				if key == "slides/first" {
					cancel()
				}
			},
		}
		n, err := SweepBlobs(ctx, f.pool, del, "artifacts", time.Now().UTC(), 10)
		if !errors.Is(err, context.Canceled) {
			t.Fatalf("SweepBlobs err = %v, want context.Canceled", err)
		}
		if n != 0 {
			t.Fatalf("deleted = %d, want 0 (cancelled before commit)", n)
		}
		if len(del.deleted) != 1 || del.deleted[0] != "slides/first" {
			t.Fatalf("Delete calls = %v, want only [slides/first] before loop exited", del.deleted)
		}
		rem := sweepQueue(t, f.pool)
		if _, ok := rem["slides/second"]; !ok {
			t.Fatalf("expected slides/second to remain queued after cancel, got %v", rem)
		}
	})
}
