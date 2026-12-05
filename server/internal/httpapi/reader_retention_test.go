package httpapi

import (
	"fmt"
	"net/http"
	"net/http/httptest"
	"net/url"
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/linkpreview"
	"github.com/liamphmurphy/vesper/server/internal/retention"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/transcript"
)

func TestReaderAnnotationsProgressAndMedia(t *testing.T) {
	t.Parallel()
	// Wire fake article & YouTube servers on the retention service.
	articleSrv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "text/html; charset=utf-8")
		_, _ = fmt.Fprint(w, `<!doctype html><html><head><title>Spaced Repetition Deep Dive</title></head><body><article><h1>FSRS-5</h1><p>Memory decays according to a power law.</p><p>Retrievability predicts recall probability.</p></article></body></html>`)
	}))
	defer articleSrv.Close()

	ytSrv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch r.URL.Path {
		case "/watch":
			_, _ = fmt.Fprint(w, `"INNERTUBE_API_KEY":"testkey"`)
		case "/youtubei/v1/player":
			w.Header().Set("Content-Type", "application/json")
			_, _ = fmt.Fprint(w, `{"playabilityStatus":{"status":"OK"},"videoDetails":{"title":"FSRS Lecture","author":"Memory Lab","lengthSeconds":"180"},"captions":{"playerCaptionsTracklistRenderer":{"captionTracks":[{"baseUrl":"/api/timedtext?v=dQw4w9WgXcQ&lang=en","languageCode":"en"}]}}}`)
		case "/api/timedtext":
			w.Header().Set("Content-Type", "application/xml")
			_, _ = fmt.Fprint(w, `<transcript><text start="0" dur="4.2">Welcome to FSRS-5.</text><text start="4.5" dur="5.0">Stability measures memory half-life.</text></transcript>`)
		default:
			http.NotFound(w, r)
		}
	}))
	defer ytSrv.Close()

	e := newChatEnvServer(t, nil, func(s *Server) {
		s.Retention = &retention.Service{
			Pool:    s.Pool,
			Q:       s.Q,
			Fetcher: &linkpreview.Fetcher{HTTP: articleSrv.Client(), OEmbedBase: ytSrv.URL},
			YouTube: &transcript.YouTube{HTTP: ytSrv.Client(), BaseURL: ytSrv.URL},
		}
	})
	ctx := t.Context()

	// 1. Annotations CRUD
	ann := e.want("POST", "/reader/annotations", map[string]any{
		"source_kind":  "pdf",
		"source_id":    "item-pdf-1",
		"source_title": "Memory Systems Paper",
		"quote":        "Spacing beats cramming across every tested retention interval.",
		"note":         "Core finding from section 2",
		"color":        "green",
		"locator":      map[string]any{"page": 4, "offset": 120},
	}, 201)
	annID := ann["id"].(string)
	if ann["color"] != "green" || ann["source_kind"] != "pdf" {
		t.Fatalf("unexpected created annotation: %v", ann)
	}

	listed := e.want("GET", "/reader/annotations?source_kind=pdf&source_id=item-pdf-1", nil, 200)
	if len(listed["annotations"].([]any)) != 1 {
		t.Fatalf("expected 1 annotation, got %v", listed)
	}

	patched := e.want("PATCH", "/reader/annotations/"+annID, map[string]any{
		"note":  "Updated margin note",
		"color": "blue",
	}, 200)
	if patched["note"] != "Updated margin note" || patched["color"] != "blue" {
		t.Fatalf("unexpected patched annotation: %v", patched)
	}

	// 2. Reading Progress GET default -> PUT -> GET -> PUT update
	emptyProg := e.want("GET", "/reader/progress?source_kind=pdf&source_id=item-pdf-1", nil, 200)
	if emptyProg["percent"].(float64) != 0 {
		t.Fatalf("expected 0 percent initially, got %v", emptyProg)
	}

	savedProg := e.want("PUT", "/reader/progress", map[string]any{
		"source_kind": "pdf",
		"source_id":   "item-pdf-1",
		"position":    map[string]any{"page": 7, "scroll_y": 340},
		"percent":     42.5,
	}, 200)
	if savedProg["percent"].(float64) != 42.5 {
		t.Fatalf("expected 42.5 percent, got %v", savedProg)
	}
	gotProg := e.want("GET", "/reader/progress?source_kind=pdf&source_id=item-pdf-1", nil, 200)
	if gotProg["percent"].(float64) != 42.5 {
		t.Fatalf("GET progress mismatch: %v", gotProg)
	}

	// 3. Offline Web Article Reader (fetch + cache hit + offline fallback)
	art := e.want("GET", "/reader/article?url="+url.QueryEscape(articleSrv.URL+"/post"), nil, 200)
	if art["title"] != "Spaced Repetition Deep Dive" || int(art["word_count"].(float64)) < 5 {
		t.Fatalf("unexpected article response: %v", art)
	}
	artCached := e.want("GET", "/reader/article?url="+url.QueryEscape(articleSrv.URL+"/post"), nil, 200)
	if cached, _ := artCached["cached"].(bool); !cached {
		t.Fatalf("expected second article fetch to hit cache: %v", artCached)
	}

	// Seed a Library link item with a saved summary and unreachable URL to verify offline fallback.
	linkItem, err := e.q.CreateLibraryLink(ctx, store.CreateLibraryLinkParams{
		WorkspaceID: e.me.WorkspaceID,
		UserID:      e.me.ID,
		Title:       "Offline Saved Article",
		ContentType: "text/uri-list",
		Url:         "http://127.0.0.1:1/unreachable",
		Site:        "example.com",
	})
	if err != nil {
		t.Fatalf("seed library link: %v", err)
	}
	if _, err := e.pool.Exec(ctx, `UPDATE library_items SET summary = $1 WHERE id = $2`,
		"Offline summary paragraph one.\nOffline summary paragraph two.", linkItem.ID); err != nil {
		t.Fatalf("set link summary: %v", err)
	}
	fallbackArt := e.want("GET", "/reader/article?item_id="+linkItem.ID.String(), nil, 200)
	if fb, _ := fallbackArt["offline_fallback"].(bool); !fb {
		t.Fatalf("expected offline_fallback=true, got %v", fallbackArt)
	}

	// 4. Video Transcript Reader
	tr := e.want("GET", "/reader/transcript?url="+url.QueryEscape("https://www.youtube.com/watch?v=dQw4w9WgXcQ"), nil, 200)
	if tr["video_id"] != "dQw4w9WgXcQ" || len(tr["lines"].([]any)) != 2 {
		t.Fatalf("unexpected transcript response: %v", tr)
	}

	// 5. Delete annotation
	e.want("DELETE", "/reader/annotations/"+annID, nil, 204)
	afterDel := e.want("GET", "/reader/annotations?source_kind=pdf&source_id=item-pdf-1", nil, 200)
	if len(afterDel["annotations"].([]any)) != 0 {
		t.Fatalf("expected 0 annotations after delete, got %v", afterDel)
	}
}

func TestRetentionCardsQueueReviewCourseSeedAndMCPTools(t *testing.T) {
	t.Parallel()
	e := newChatEnv(t)
	ctx := t.Context()

	// 1. Card CRUD
	created := e.want("POST", "/retention/cards", map[string]any{
		"deck":  "Systems",
		"front": "What does FSRS-5 stand for?",
		"back":  "Free Spaced Repetition Scheduler v5",
		"hint":  "Spaced repetition algorithm",
		"tags":  []string{"memory", "srs"},
	}, 201)
	cardID := created["id"].(string)
	if created["state"] != "new" || created["deck"] != "Systems" {
		t.Fatalf("unexpected created card: %v", created)
	}

	cardsList := e.want("GET", "/retention/cards?deck=Systems", nil, 200)
	if len(cardsList["cards"].([]any)) != 1 {
		t.Fatalf("expected 1 card, got %v", cardsList)
	}

	patched := e.want("PATCH", "/retention/cards/"+cardID, map[string]any{
		"hint": "Open-spaced-repetition algorithm",
	}, 200)
	if patched["hint"] != "Open-spaced-repetition algorithm" {
		t.Fatalf("unexpected patched card: %v", patched)
	}

	// 2. Queue + Stats before review
	qBefore := e.want("GET", "/retention/queue", nil, 200)
	dueBefore := qBefore["due"].([]any)
	if len(dueBefore) != 1 {
		t.Fatalf("expected 1 due card, got %v", qBefore)
	}
	statsBefore := qBefore["stats"].(map[string]any)
	if int(statsBefore["total_cards"].(float64)) != 1 || int(statsBefore["due_now"].(float64)) != 1 {
		t.Fatalf("unexpected stats before review: %v", statsBefore)
	}

	// 3. Review card via HTTP (rating = "easy" -> graduates immediately to review!)
	rev := e.want("POST", "/retention/cards/"+cardID+"/review", map[string]any{
		"rating":      "easy",
		"duration_ms": 2400,
	}, 200)
	revCard := rev["card"].(map[string]any)
	if revCard["state"] != "review" || int(revCard["reps"].(float64)) != 1 || revCard["stability"].(float64) <= 0 {
		t.Fatalf("unexpected review card state: %v", revCard)
	}
	revLog := rev["log"].(map[string]any)
	if int(revLog["rating"].(float64)) != 4 || revLog["state_before"] != "new" || revLog["state_after"] != "review" {
		t.Fatalf("unexpected review log: %v", revLog)
	}

	// Verify review log persisted and queue stats show reviewed_today=1, streak_days=1, due_now=0.
	qAfter := e.want("GET", "/retention/queue", nil, 200)
	statsAfter := qAfter["stats"].(map[string]any)
	if int(statsAfter["reviewed_today"].(float64)) != 1 || int(statsAfter["streak_days"].(float64)) != 1 || int(statsAfter["due_now"].(float64)) != 0 {
		t.Fatalf("unexpected stats after review: %v", statsAfter)
	}

	// 4. Create card from annotation
	ann := e.want("POST", "/reader/annotations", map[string]any{
		"source_kind":  "web",
		"source_id":    "https://example.com/fsrs",
		"source_title": "FSRS Guide",
		"quote":        "Stability S is the interval in days at which retrievability falls to 90%.",
		"note":         "Define stability S in FSRS",
	}, 201)
	annID := ann["id"].(string)

	fromAnn := e.want("POST", "/retention/cards/from-annotation/"+annID, map[string]any{}, 201)
	if fromAnn["annotation_id"] != annID || fromAnn["front"] != "Define stability S in FSRS" || fromAnn["deck"] != "FSRS Guide" {
		t.Fatalf("unexpected card from annotation: %v", fromAnn)
	}

	// 5. Seed cards from Guided Learning course (and verify idempotency!)
	chat := e.newChat(nil)
	chatID := uuid.MustParse(chat["id"].(string))
	course, err := e.q.CreateLearningCourse(ctx, store.CreateLearningCourseParams{
		WorkspaceID:   e.me.WorkspaceID,
		UserID:        e.me.ID,
		ChatID:        chatID,
		Topic:         "Distributed Consensus",
		Goal:          "Master Raft",
		Level:         "some",
		MinutesBudget: 30,
	})
	if err != nil {
		t.Fatalf("create course: %v", err)
	}
	if err := e.q.CreateLearningLesson(ctx, store.CreateLearningLessonParams{
		CourseID:   course.ID,
		Seq:        0,
		UnitSeq:    0,
		Key:        "raft-leader",
		Title:      "Leader Election",
		Objectives: []string{"Explain Raft terms"},
		Prereqs:    []string{},
		Minutes:    10,
		Status:     "verified",
	}); err != nil {
		t.Fatalf("create lesson: %v", err)
	}
	lessons, err := e.q.ListLearningLessons(ctx, course.ID)
	if err != nil || len(lessons) != 1 {
		t.Fatalf("list lessons: %v", err)
	}
	if err := e.q.CreateLearningCheck(ctx, store.CreateLearningCheckParams{
		LessonID:    lessons[0].ID,
		Seq:         0,
		Objective:   "Explain Raft terms",
		Kind:        "short",
		Prompt:      "Why does Raft use monotonically increasing term numbers?",
		Options:     []string{},
		Answer:      "To detect stale leaders and order elections logically.",
		Rubric:      "Mentions stale leader detection",
		Explanation: "Terms act as a logical clock across the cluster.",
		Sources:     []int32{},
	}); err != nil {
		t.Fatalf("create check: %v", err)
	}

	seed1 := e.want("POST", "/retention/cards/from-course/"+course.ID.String(), nil, 200)
	if int(seed1["created"].(float64)) != 1 || int(seed1["skipped"].(float64)) != 0 || seed1["deck"] != "Distributed Consensus" {
		t.Fatalf("unexpected first course seed: %v", seed1)
	}
	seed2 := e.want("POST", "/retention/cards/from-course/"+course.ID.String(), nil, 200)
	if int(seed2["created"].(float64)) != 0 || int(seed2["skipped"].(float64)) != 1 {
		t.Fatalf("expected idempotent second course seed, got: %v", seed2)
	}

	// 6. All 5 Persona MCP tools in a chat session
	token := e.canvasToken(chatID)

	code, cra := e.tool(token, "create_reader_annotation", map[string]any{
		"source_kind":  "video",
		"source_id":    "dQw4w9WgXcQ",
		"source_title": "FSRS Lecture",
		"quote":        "Stability measures memory half-life.",
		"note":         "Key intuition",
		"color":        "purple",
		"locator":      map[string]any{"timestamp_s": 4.5},
	})
	if code != 200 || cra["id"] == "" {
		t.Fatalf("create_reader_annotation %d %v", code, cra)
	}

	code, lra := e.tool(token, "list_reader_annotations", map[string]any{
		"source_kind": "video",
	})
	if code != 200 || int(lra["count"].(float64)) != 1 {
		t.Fatalf("list_reader_annotations %d %v", code, lra)
	}

	code, crc := e.tool(token, "create_retention_cards", map[string]any{
		"cards": []map[string]any{
			{
				"deck":  "Chat Quiz",
				"front": "What is the FSRS-5 default target retention?",
				"back":  "90% (0.90)",
				"tags":  []string{"fsrs"},
			},
			{
				"deck":  "Chat Quiz",
				"front": "What range is FSRS-5 difficulty clamped to?",
				"back":  "[1, 10]",
			},
		},
	})
	if code != 200 || int(crc["created"].(float64)) != 2 {
		t.Fatalf("create_retention_cards %d %v", code, crc)
	}
	mcpCards := crc["cards"].([]any)
	quizCardID := mcpCards[0].(map[string]any)["id"].(string)

	code, lrc := e.tool(token, "list_retention_cards", map[string]any{
		"deck":     "Chat Quiz",
		"due_only": true,
	})
	if code != 200 || len(lrc["due"].([]any)) != 2 {
		t.Fatalf("list_retention_cards %d %v", code, lrc)
	}

	code, rrr := e.tool(token, "record_retention_review", map[string]any{
		"card_id":     quizCardID,
		"rating":      "good",
		"duration_ms": 1800,
	})
	if code != 200 || rrr["state"] != "learning" || rrr["next_interval"] != "10m" {
		t.Fatalf("record_retention_review %d %v", code, rrr)
	}

	// 7. Delete card via HTTP
	e.want("DELETE", "/retention/cards/"+cardID, nil, 204)
}
