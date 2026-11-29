package retention

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"math"
	"net/url"
	"slices"
	"strings"
	"sync"
	"time"
	"unicode/utf8"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgxpool"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/linkpreview"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/transcript"
)

const (
	maxArticleCacheEntries = 64
	articleCacheTTL        = 15 * time.Minute
	maxBatchCards          = 25
	maxDeckRunes           = 120
	maxQuoteRunes          = 8000
	maxNoteRunes           = 8000
	maxCardTextRunes       = 8000
)

var (
	validSourceKinds = []string{"pdf", "web", "video", "page"}
	validColors      = []string{"yellow", "green", "blue", "pink", "purple"}
)

type cachedArticle struct {
	url       string
	title     string
	site      string
	markdown  string
	wordCount int
	readMins  int
	expiresAt time.Time
}

// Service manages Deep Reader annotations, reading progress, offline article &
// transcript fetching, and FSRS-5 active retention flashcards.
type Service struct {
	Pool    *pgxpool.Pool
	Q       *store.Queries
	Fetcher *linkpreview.Fetcher
	YouTube *transcript.YouTube

	articleMu    sync.Mutex
	articleCache map[string]cachedArticle
}

func (s *Service) fetcher() *linkpreview.Fetcher {
	if s.Fetcher != nil {
		return s.Fetcher
	}
	return linkpreview.New()
}

func (s *Service) youtube() *transcript.YouTube {
	if s.YouTube != nil {
		return s.YouTube
	}
	return transcript.Shared
}

// --- Deep Reader Annotations ---

// Annotation is a highlight or margin note anchored to a PDF, web article, video, or page.
type Annotation struct {
	ID          uuid.UUID       `json:"id"`
	WorkspaceID uuid.UUID       `json:"workspace_id"`
	UserID      uuid.UUID       `json:"user_id"`
	SourceKind  string          `json:"source_kind"`
	SourceID    string          `json:"source_id"`
	SourceTitle string          `json:"source_title"`
	SourceURL   string          `json:"source_url"`
	Quote       string          `json:"quote"`
	Note        string          `json:"note"`
	Color       string          `json:"color"`
	Locator     json.RawMessage `json:"locator"`
	CreatedAt   time.Time       `json:"created_at"`
	UpdatedAt   time.Time       `json:"updated_at"`
}

// AnnotationFilter narrows ListAnnotations results.
type AnnotationFilter struct {
	SourceKind string
	SourceID   string
	Query      string
	Limit      int
}

// CreateAnnotationInput creates a new reader annotation.
type CreateAnnotationInput struct {
	SourceKind  string          `json:"source_kind"`
	SourceID    string          `json:"source_id"`
	SourceTitle string          `json:"source_title"`
	SourceURL   string          `json:"source_url"`
	Quote       string          `json:"quote"`
	Note        string          `json:"note"`
	Color       string          `json:"color"`
	Locator     json.RawMessage `json:"locator"`
}

// UpdateAnnotationInput patches an existing reader annotation.
type UpdateAnnotationInput struct {
	Quote   *string         `json:"quote"`
	Note    *string         `json:"note"`
	Color   *string         `json:"color"`
	Locator json.RawMessage `json:"locator"`
}

func validateSourceKind(kind string) (string, error) {
	k := strings.ToLower(strings.TrimSpace(kind))
	if !slices.Contains(validSourceKinds, k) {
		return "", apperr.Invalid("source_kind", "must be one of pdf, web, video, page")
	}
	return k, nil
}

func validateColor(color string) (string, error) {
	c := strings.ToLower(strings.TrimSpace(color))
	if c == "" {
		return "yellow", nil
	}
	if !slices.Contains(validColors, c) {
		return "", apperr.Invalid("color", "must be one of yellow, green, blue, pink, purple")
	}
	return c, nil
}

func normalizeJSONObject(raw json.RawMessage, field string) (json.RawMessage, error) {
	trimmed := strings.TrimSpace(string(raw))
	if trimmed == "" || trimmed == "null" {
		return json.RawMessage(`{}`), nil
	}
	var obj map[string]any
	if err := json.Unmarshal([]byte(trimmed), &obj); err != nil {
		return nil, apperr.Invalid(field, "must be a JSON object")
	}
	return json.RawMessage(trimmed), nil
}

func scanAnnotation(row pgx.Row) (Annotation, error) {
	var a Annotation
	var loc []byte
	err := row.Scan(
		&a.ID, &a.WorkspaceID, &a.UserID, &a.SourceKind, &a.SourceID,
		&a.SourceTitle, &a.SourceURL, &a.Quote, &a.Note, &a.Color,
		&loc, &a.CreatedAt, &a.UpdatedAt,
	)
	if len(loc) == 0 {
		a.Locator = json.RawMessage(`{}`)
	} else {
		a.Locator = json.RawMessage(loc)
	}
	return a, err
}

// ListAnnotations returns the person's highlights and margin notes.
func (s *Service) ListAnnotations(ctx context.Context, ws, userID uuid.UUID, filter AnnotationFilter) ([]Annotation, error) {
	limit := filter.Limit
	if limit <= 0 {
		limit = 50
	}
	if limit > 200 {
		limit = 200
	}
	var sourceKind string
	if strings.TrimSpace(filter.SourceKind) != "" {
		var err error
		sourceKind, err = validateSourceKind(filter.SourceKind)
		if err != nil {
			return nil, err
		}
	}
	sourceID := strings.TrimSpace(filter.SourceID)
	q := strings.TrimSpace(filter.Query)

	rows, err := s.Pool.Query(ctx, `
		SELECT id, workspace_id, user_id, source_kind, source_id, source_title, source_url,
		       quote, note, color, locator, created_at, updated_at
		FROM reader_annotations
		WHERE workspace_id = $1 AND user_id = $2
		  AND ($3 = '' OR source_kind = $3)
		  AND ($4 = '' OR source_id = $4)
		  AND ($5 = '' OR quote ILIKE '%' || $5 || '%' OR note ILIKE '%' || $5 || '%' OR source_title ILIKE '%' || $5 || '%')
		ORDER BY created_at DESC
		LIMIT $6`,
		ws, userID, sourceKind, sourceID, q, limit,
	)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	out := []Annotation{}
	for rows.Next() {
		a, err := scanAnnotation(rows)
		if err != nil {
			return nil, err
		}
		out = append(out, a)
	}
	return out, rows.Err()
}

// CreateAnnotation stores a new highlight or margin note.
func (s *Service) CreateAnnotation(ctx context.Context, ws, userID uuid.UUID, in CreateAnnotationInput) (Annotation, error) {
	kind, err := validateSourceKind(in.SourceKind)
	if err != nil {
		return Annotation{}, err
	}
	sourceID := strings.TrimSpace(in.SourceID)
	if sourceID == "" || utf8.RuneCountInString(sourceID) > 512 {
		return Annotation{}, apperr.Invalid("source_id", "must be 1–512 characters")
	}
	quote := strings.TrimSpace(in.Quote)
	if quote == "" || utf8.RuneCountInString(quote) > maxQuoteRunes {
		return Annotation{}, apperr.Invalid("quote", "must be 1–%d characters", maxQuoteRunes)
	}
	note := strings.TrimSpace(in.Note)
	if utf8.RuneCountInString(note) > maxNoteRunes {
		return Annotation{}, apperr.Invalid("note", "must be at most %d characters", maxNoteRunes)
	}
	color, err := validateColor(in.Color)
	if err != nil {
		return Annotation{}, err
	}
	locator, err := normalizeJSONObject(in.Locator, "locator")
	if err != nil {
		return Annotation{}, err
	}
	title := strings.TrimSpace(in.SourceTitle)
	if utf8.RuneCountInString(title) > 500 {
		title = string([]rune(title)[:500])
	}
	rawURL := strings.TrimSpace(in.SourceURL)
	if utf8.RuneCountInString(rawURL) > 2048 {
		rawURL = string([]rune(rawURL)[:2048])
	}

	row := s.Pool.QueryRow(ctx, `
		INSERT INTO reader_annotations
		  (workspace_id, user_id, source_kind, source_id, source_title, source_url, quote, note, color, locator)
		VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
		RETURNING id, workspace_id, user_id, source_kind, source_id, source_title, source_url,
		          quote, note, color, locator, created_at, updated_at`,
		ws, userID, kind, sourceID, title, rawURL, quote, note, color, []byte(locator),
	)
	return scanAnnotation(row)
}

// UpdateAnnotation modifies note, color, quote, or locator on an owned annotation.
func (s *Service) UpdateAnnotation(ctx context.Context, ws, userID, id uuid.UUID, in UpdateAnnotationInput) (Annotation, error) {
	cur, err := s.getAnnotation(ctx, ws, userID, id)
	if err != nil {
		return Annotation{}, err
	}
	if in.Quote != nil {
		q := strings.TrimSpace(*in.Quote)
		if q == "" || utf8.RuneCountInString(q) > maxQuoteRunes {
			return Annotation{}, apperr.Invalid("quote", "must be 1–%d characters", maxQuoteRunes)
		}
		cur.Quote = q
	}
	if in.Note != nil {
		n := strings.TrimSpace(*in.Note)
		if utf8.RuneCountInString(n) > maxNoteRunes {
			return Annotation{}, apperr.Invalid("note", "must be at most %d characters", maxNoteRunes)
		}
		cur.Note = n
	}
	if in.Color != nil {
		c, err := validateColor(*in.Color)
		if err != nil {
			return Annotation{}, err
		}
		cur.Color = c
	}
	if len(in.Locator) > 0 {
		loc, err := normalizeJSONObject(in.Locator, "locator")
		if err != nil {
			return Annotation{}, err
		}
		cur.Locator = loc
	}

	row := s.Pool.QueryRow(ctx, `
		UPDATE reader_annotations
		SET quote = $4, note = $5, color = $6, locator = $7, updated_at = now()
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3
		RETURNING id, workspace_id, user_id, source_kind, source_id, source_title, source_url,
		          quote, note, color, locator, created_at, updated_at`,
		id, ws, userID, cur.Quote, cur.Note, cur.Color, []byte(cur.Locator),
	)
	a, err := scanAnnotation(row)
	if errors.Is(err, pgx.ErrNoRows) {
		return Annotation{}, apperr.ErrNotFound
	}
	return a, err
}

func (s *Service) getAnnotation(ctx context.Context, ws, userID, id uuid.UUID) (Annotation, error) {
	row := s.Pool.QueryRow(ctx, `
		SELECT id, workspace_id, user_id, source_kind, source_id, source_title, source_url,
		       quote, note, color, locator, created_at, updated_at
		FROM reader_annotations
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3`,
		id, ws, userID,
	)
	a, err := scanAnnotation(row)
	if errors.Is(err, pgx.ErrNoRows) {
		return Annotation{}, apperr.ErrNotFound
	}
	return a, err
}

// DeleteAnnotation deletes an owned annotation.
func (s *Service) DeleteAnnotation(ctx context.Context, ws, userID, id uuid.UUID) error {
	tag, err := s.Pool.Exec(ctx, `
		DELETE FROM reader_annotations
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3`,
		id, ws, userID,
	)
	if err != nil {
		return err
	}
	if tag.RowsAffected() == 0 {
		return apperr.ErrNotFound
	}
	return nil
}

// --- Reading Progress ---

// Progress stores where the person left off in a PDF, web article, video, or page.
type Progress struct {
	SourceKind string          `json:"source_kind"`
	SourceID   string          `json:"source_id"`
	Position   json.RawMessage `json:"position"`
	Percent    float64         `json:"percent"`
	UpdatedAt  *time.Time      `json:"updated_at,omitempty"`
}

// UpsertProgressInput updates reading position and completion percentage.
type UpsertProgressInput struct {
	SourceKind string          `json:"source_kind"`
	SourceID   string          `json:"source_id"`
	Position   json.RawMessage `json:"position"`
	Percent    float64         `json:"percent"`
}

// GetProgress returns the saved reading position (or a zero Progress if none yet).
func (s *Service) GetProgress(ctx context.Context, ws, userID uuid.UUID, sourceKind, sourceID string) (Progress, error) {
	kind, err := validateSourceKind(sourceKind)
	if err != nil {
		return Progress{}, err
	}
	sid := strings.TrimSpace(sourceID)
	if sid == "" {
		return Progress{}, apperr.Invalid("source_id", "is required")
	}

	var p Progress
	var pos []byte
	var updated time.Time
	err = s.Pool.QueryRow(ctx, `
		SELECT source_kind, source_id, position, percent, updated_at
		FROM reader_progress
		WHERE workspace_id = $1 AND user_id = $2 AND source_kind = $3 AND source_id = $4`,
		ws, userID, kind, sid,
	).Scan(&p.SourceKind, &p.SourceID, &pos, &p.Percent, &updated)
	if errors.Is(err, pgx.ErrNoRows) {
		return Progress{SourceKind: kind, SourceID: sid, Position: json.RawMessage(`{}`), Percent: 0}, nil
	}
	if err != nil {
		return Progress{}, err
	}
	if len(pos) == 0 {
		p.Position = json.RawMessage(`{}`)
	} else {
		p.Position = json.RawMessage(pos)
	}
	p.UpdatedAt = &updated
	return p, nil
}

// UpsertProgress saves the person's reading position.
func (s *Service) UpsertProgress(ctx context.Context, ws, userID uuid.UUID, in UpsertProgressInput) (Progress, error) {
	kind, err := validateSourceKind(in.SourceKind)
	if err != nil {
		return Progress{}, err
	}
	sid := strings.TrimSpace(in.SourceID)
	if sid == "" || utf8.RuneCountInString(sid) > 512 {
		return Progress{}, apperr.Invalid("source_id", "must be 1–512 characters")
	}
	pos, err := normalizeJSONObject(in.Position, "position")
	if err != nil {
		return Progress{}, err
	}
	pct := clamp(in.Percent, 0, 100)

	var p Progress
	var rawPos []byte
	var updated time.Time
	err = s.Pool.QueryRow(ctx, `
		INSERT INTO reader_progress (workspace_id, user_id, source_kind, source_id, position, percent, updated_at)
		VALUES ($1, $2, $3, $4, $5, $6, now())
		ON CONFLICT (workspace_id, user_id, source_kind, source_id)
		DO UPDATE SET position = EXCLUDED.position, percent = EXCLUDED.percent, updated_at = now()
		RETURNING source_kind, source_id, position, percent, updated_at`,
		ws, userID, kind, sid, []byte(pos), pct,
	).Scan(&p.SourceKind, &p.SourceID, &rawPos, &p.Percent, &updated)
	if err != nil {
		return Progress{}, err
	}
	if len(rawPos) == 0 {
		p.Position = json.RawMessage(`{}`)
	} else {
		p.Position = json.RawMessage(rawPos)
	}
	p.UpdatedAt = &updated
	return p, nil
}

// --- Offline Web Article Reader ---

// ArticleView is a cleaned readable Markdown rendition of a public web article.
type ArticleView struct {
	ItemID          *uuid.UUID `json:"item_id,omitempty"`
	URL             string     `json:"url"`
	Title           string     `json:"title"`
	Site            string     `json:"site,omitempty"`
	Markdown        string     `json:"markdown"`
	WordCount       int        `json:"word_count"`
	ReadingMinutes  int        `json:"reading_minutes"`
	OfflineFallback bool       `json:"offline_fallback,omitempty"`
	Cached          bool       `json:"cached,omitempty"`
}

// ReadArticle fetches a public web page (or resolves it from a Library link item)
// and formats readable Markdown paragraphs with word count & reading time.
func (s *Service) ReadArticle(ctx context.Context, ws, userID uuid.UUID, itemID *uuid.UUID, rawURL string) (ArticleView, error) {
	var fallbackTitle, fallbackSite, fallbackSummary string
	targetURL := strings.TrimSpace(rawURL)

	if itemID != nil {
		item, err := s.Q.GetLibraryItem(ctx, store.GetLibraryItemParams{ID: *itemID, WorkspaceID: ws, UserID: userID})
		if errors.Is(err, pgx.ErrNoRows) {
			return ArticleView{}, apperr.ErrNotFound
		}
		if err != nil {
			return ArticleView{}, err
		}
		if targetURL == "" {
			targetURL = strings.TrimSpace(item.Url)
		}
		fallbackTitle = item.Title
		fallbackSite = item.Site
		fallbackSummary = strings.TrimSpace(item.Summary)
	}

	if targetURL == "" {
		return ArticleView{}, apperr.Invalid("url", "provide url or a library link item_id")
	}
	if !linkpreview.Valid(targetURL) {
		return ArticleView{}, apperr.Invalid("url", "must be a valid http(s) URL")
	}

	if fallbackSite == "" {
		if u, err := url.Parse(targetURL); err == nil {
			fallbackSite = strings.TrimPrefix(u.Hostname(), "www.")
		}
	}

	if cached, ok := s.getCachedArticle(targetURL); ok {
		title := cached.title
		if title == "" {
			title = fallbackTitle
		}
		return ArticleView{
			ItemID:         itemID,
			URL:            targetURL,
			Title:          title,
			Site:           firstNonEmpty(cached.site, fallbackSite),
			Markdown:       cached.markdown,
			WordCount:      cached.wordCount,
			ReadingMinutes: cached.readMins,
			Cached:         true,
		}, nil
	}

	title, text, err := s.fetcher().PageText(ctx, targetURL)
	if err != nil {
		if fallbackSummary != "" {
			md := formatReadableMarkdown(fallbackSummary)
			wc, mins := readingStats(md)
			return ArticleView{
				ItemID:          itemID,
				URL:             targetURL,
				Title:           firstNonEmpty(fallbackTitle, fallbackSite, targetURL),
				Site:            fallbackSite,
				Markdown:        md,
				WordCount:       wc,
				ReadingMinutes:  mins,
				OfflineFallback: true,
			}, nil
		}
		return ArticleView{}, apperr.Conflict("couldn't fetch article text: %v", err)
	}

	md := formatReadableMarkdown(text)
	wc, mins := readingStats(md)
	resolvedTitle := firstNonEmpty(title, fallbackTitle, fallbackSite, targetURL)
	s.putCachedArticle(cachedArticle{
		url:       targetURL,
		title:     resolvedTitle,
		site:      fallbackSite,
		markdown:  md,
		wordCount: wc,
		readMins:  mins,
		expiresAt: time.Now().Add(articleCacheTTL),
	})

	return ArticleView{
		ItemID:         itemID,
		URL:            targetURL,
		Title:          resolvedTitle,
		Site:           fallbackSite,
		Markdown:       md,
		WordCount:      wc,
		ReadingMinutes: mins,
	}, nil
}

func (s *Service) getCachedArticle(rawURL string) (cachedArticle, bool) {
	s.articleMu.Lock()
	defer s.articleMu.Unlock()
	if s.articleCache == nil {
		return cachedArticle{}, false
	}
	c, ok := s.articleCache[rawURL]
	if !ok || time.Now().After(c.expiresAt) {
		delete(s.articleCache, rawURL)
		return cachedArticle{}, false
	}
	return c, true
}

func (s *Service) putCachedArticle(entry cachedArticle) {
	s.articleMu.Lock()
	defer s.articleMu.Unlock()
	if s.articleCache == nil {
		s.articleCache = make(map[string]cachedArticle, maxArticleCacheEntries)
	}
	if len(s.articleCache) >= maxArticleCacheEntries {
		now := time.Now()
		var oldestKey string
		var oldestExp time.Time
		for k, v := range s.articleCache {
			if now.After(v.expiresAt) {
				delete(s.articleCache, k)
				continue
			}
			if oldestKey == "" || v.expiresAt.Before(oldestExp) {
				oldestKey, oldestExp = k, v.expiresAt
			}
		}
		if len(s.articleCache) >= maxArticleCacheEntries && oldestKey != "" {
			delete(s.articleCache, oldestKey)
		}
	}
	s.articleCache[entry.url] = entry
}

func formatReadableMarkdown(text string) string {
	rawLines := strings.Split(strings.ReplaceAll(text, "\r\n", "\n"), "\n")
	paras := make([]string, 0, len(rawLines))
	for _, line := range rawLines {
		line = strings.TrimSpace(line)
		if line != "" {
			paras = append(paras, line)
		}
	}
	return strings.Join(paras, "\n\n")
}

func readingStats(md string) (words, minutes int) {
	words = len(strings.Fields(md))
	if words == 0 {
		return 0, 0
	}
	minutes = int(math.Ceil(float64(words) / 220.0))
	if minutes < 1 {
		minutes = 1
	}
	return words, minutes
}

func firstNonEmpty(vals ...string) string {
	for _, v := range vals {
		if s := strings.TrimSpace(v); s != "" {
			return s
		}
	}
	return ""
}

// --- Video Transcript Reader ---

// TranscriptLine is one timed caption entry.
type TranscriptLine struct {
	Start     float64 `json:"start"`
	Dur       float64 `json:"dur"`
	Text      string  `json:"text"`
	Timestamp string  `json:"timestamp"`
}

// TranscriptView holds timed captions for a YouTube video.
type TranscriptView struct {
	ItemID        *uuid.UUID       `json:"item_id,omitempty"`
	VideoID       string           `json:"video_id"`
	URL           string           `json:"url"`
	Title         string           `json:"title"`
	Channel       string           `json:"channel,omitempty"`
	LengthSeconds int              `json:"length_seconds"`
	Language      string           `json:"language"`
	AutoGenerated bool             `json:"auto_generated"`
	Languages     []string         `json:"languages,omitempty"`
	Lines         []TranscriptLine `json:"lines"`
}

// ReadTranscript loads timed YouTube captions for a video URL or Library item.
func (s *Service) ReadTranscript(ctx context.Context, ws, userID uuid.UUID, itemID *uuid.UUID, rawURL, lang string) (TranscriptView, error) {
	targetURL := strings.TrimSpace(rawURL)
	var fallbackTitle string

	if itemID != nil {
		item, err := s.Q.GetLibraryItem(ctx, store.GetLibraryItemParams{ID: *itemID, WorkspaceID: ws, UserID: userID})
		if errors.Is(err, pgx.ErrNoRows) {
			return TranscriptView{}, apperr.ErrNotFound
		}
		if err != nil {
			return TranscriptView{}, err
		}
		fallbackTitle = item.Title
		if targetURL == "" {
			if strings.TrimSpace(item.Url) != "" {
				targetURL = strings.TrimSpace(item.Url)
			} else if strings.TrimSpace(item.VideoID) != "" {
				targetURL = "https://www.youtube.com/watch?v=" + strings.TrimSpace(item.VideoID)
			}
		}
	}

	if targetURL == "" {
		return TranscriptView{}, apperr.Invalid("url", "provide a YouTube url or library item_id")
	}
	vid, err := transcript.VideoID(targetURL)
	if err != nil {
		return TranscriptView{}, err
	}
	tr, err := s.youtube().Fetch(ctx, vid, lang)
	if err != nil {
		return TranscriptView{}, err
	}
	lines := make([]TranscriptLine, len(tr.Lines))
	for i, l := range tr.Lines {
		lines[i] = TranscriptLine{
			Start:     l.Start,
			Dur:       l.Dur,
			Text:      l.Text,
			Timestamp: transcript.Timestamp(l.Start),
		}
	}
	return TranscriptView{
		ItemID:        itemID,
		VideoID:       tr.VideoID,
		URL:           "https://www.youtube.com/watch?v=" + tr.VideoID,
		Title:         firstNonEmpty(tr.Title, fallbackTitle),
		Channel:       tr.Channel,
		LengthSeconds: tr.LengthSeconds,
		Language:      tr.Language,
		AutoGenerated: tr.AutoGenerated,
		Languages:     tr.Languages,
		Lines:         lines,
	}, nil
}

// --- Retention Cards & FSRS-5 Queue ---

// Card is an FSRS-5 spaced-repetition flashcard.
type Card struct {
	ID            uuid.UUID  `json:"id"`
	WorkspaceID   uuid.UUID  `json:"workspace_id"`
	UserID        uuid.UUID  `json:"user_id"`
	Deck          string     `json:"deck"`
	Front         string     `json:"front"`
	Back          string     `json:"back"`
	Hint          string     `json:"hint"`
	Tags          []string   `json:"tags"`
	SourceKind    string     `json:"source_kind"`
	SourceID      string     `json:"source_id"`
	SourceTitle   string     `json:"source_title"`
	AnnotationID  *uuid.UUID `json:"annotation_id,omitempty"`
	CourseID      *uuid.UUID `json:"course_id,omitempty"`
	LessonKey     string     `json:"lesson_key,omitempty"`
	State         string     `json:"state"`
	Stability     float64    `json:"stability"`
	Difficulty    float64    `json:"difficulty"`
	ElapsedDays   float64    `json:"elapsed_days"`
	ScheduledDays float64    `json:"scheduled_days"`
	Reps          int32      `json:"reps"`
	Lapses        int32      `json:"lapses"`
	DueAt         time.Time  `json:"due_at"`
	LastReviewAt  *time.Time `json:"last_review_at,omitempty"`
	Suspended     bool       `json:"suspended"`
	CreatedAt     time.Time  `json:"created_at"`
	UpdatedAt     time.Time  `json:"updated_at"`
}

func (c Card) fsrsState() CardState {
	return CardState{
		State:         c.State,
		Stability:     c.Stability,
		Difficulty:    c.Difficulty,
		ElapsedDays:   c.ElapsedDays,
		ScheduledDays: c.ScheduledDays,
		Reps:          c.Reps,
		Lapses:        c.Lapses,
		DueAt:         c.DueAt,
		LastReviewAt:  c.LastReviewAt,
	}
}

// CardFilter narrows ListCards results.
type CardFilter struct {
	Deck             string
	State            string
	DueOnly          bool
	IncludeSuspended bool
	Query            string
	Limit            int
}

// CreateCardInput creates a new flashcard.
type CreateCardInput struct {
	Deck         string     `json:"deck"`
	Front        string     `json:"front"`
	Back         string     `json:"back"`
	Hint         string     `json:"hint"`
	Tags         []string   `json:"tags"`
	SourceKind   string     `json:"source_kind"`
	SourceID     string     `json:"source_id"`
	SourceTitle  string     `json:"source_title"`
	AnnotationID *uuid.UUID `json:"annotation_id,omitempty"`
	CourseID     *uuid.UUID `json:"course_id,omitempty"`
	LessonKey    string     `json:"lesson_key"`
}

// UpdateCardInput patches an existing flashcard.
type UpdateCardInput struct {
	Deck      *string   `json:"deck"`
	Front     *string   `json:"front"`
	Back      *string   `json:"back"`
	Hint      *string   `json:"hint"`
	Tags      *[]string `json:"tags"`
	Suspended *bool     `json:"suspended"`
}

// QueueItem is a due card enriched with live retrievability and FSRS-5 interval previews.
type QueueItem struct {
	Card           Card             `json:"card"`
	Retrievability float64          `json:"retrievability"`
	Previews       IntervalPreviews `json:"previews"`
}

// DeckSummary summarizes card counts in one deck.
type DeckSummary struct {
	Name        string `json:"name"`
	Total       int    `json:"total"`
	Due         int    `json:"due"`
	NewCount    int    `json:"new_count"`
	ReviewCount int    `json:"review_count"`
}

// RetentionStats summarizes the person's spaced-repetition state.
type RetentionStats struct {
	TotalCards        int           `json:"total_cards"`
	DueNow            int           `json:"due_now"`
	NewCount          int           `json:"new_count"`
	LearningCount     int           `json:"learning_count"`
	ReviewCount       int           `json:"review_count"`
	ReviewedToday     int           `json:"reviewed_today"`
	StreakDays        int           `json:"streak_days"`
	AvgRetrievability float64       `json:"avg_retrievability"`
	Decks             []DeckSummary `json:"decks"`
}

// QueueResponse is returned by GET /api/v1/retention/queue.
type QueueResponse struct {
	Due   []QueueItem    `json:"due"`
	Stats RetentionStats `json:"stats"`
}

// ReviewLog records a single FSRS-5 review event.
type ReviewLog struct {
	ID               uuid.UUID `json:"id"`
	CardID           uuid.UUID `json:"card_id"`
	Rating           int16     `json:"rating"`
	StateBefore      string    `json:"state_before"`
	StateAfter       string    `json:"state_after"`
	StabilityBefore  float64   `json:"stability_before"`
	StabilityAfter   float64   `json:"stability_after"`
	DifficultyBefore float64   `json:"difficulty_before"`
	DifficultyAfter  float64   `json:"difficulty_after"`
	ElapsedDays      float64   `json:"elapsed_days"`
	ScheduledDays    float64   `json:"scheduled_days"`
	DurationMS       int32     `json:"duration_ms"`
	ReviewedAt       time.Time `json:"reviewed_at"`
}

// ReviewResult is returned after reviewing a card.
type ReviewResult struct {
	Card         Card             `json:"card"`
	Log          ReviewLog        `json:"log"`
	NextInterval string           `json:"next_interval"`
	Previews     IntervalPreviews `json:"previews"`
}

// SeedCourseResult is returned by SeedCardsFromCourse.
type SeedCourseResult struct {
	Created int    `json:"created"`
	Skipped int    `json:"skipped"`
	Deck    string `json:"deck"`
	Cards   []Card `json:"cards"`
}

func scanCard(row pgx.Row) (Card, error) {
	var c Card
	err := row.Scan(
		&c.ID, &c.WorkspaceID, &c.UserID, &c.Deck, &c.Front, &c.Back, &c.Hint, &c.Tags,
		&c.SourceKind, &c.SourceID, &c.SourceTitle, &c.AnnotationID, &c.CourseID, &c.LessonKey,
		&c.State, &c.Stability, &c.Difficulty, &c.ElapsedDays, &c.ScheduledDays,
		&c.Reps, &c.Lapses, &c.DueAt, &c.LastReviewAt, &c.Suspended, &c.CreatedAt, &c.UpdatedAt,
	)
	if c.Tags == nil {
		c.Tags = []string{}
	}
	return c, err
}

func normalizeTags(tags []string) []string {
	out := make([]string, 0, len(tags))
	seen := make(map[string]bool, len(tags))
	for _, t := range tags {
		t = strings.TrimSpace(t)
		if t == "" || seen[t] {
			continue
		}
		if utf8.RuneCountInString(t) > 64 {
			t = string([]rune(t)[:64])
		}
		seen[t] = true
		out = append(out, t)
		if len(out) >= 20 {
			break
		}
	}
	return out
}

func normalizeCardInput(in CreateCardInput) (CreateCardInput, error) {
	in.Deck = strings.TrimSpace(in.Deck)
	if in.Deck == "" {
		in.Deck = "General"
	}
	if utf8.RuneCountInString(in.Deck) > maxDeckRunes {
		in.Deck = string([]rune(in.Deck)[:maxDeckRunes])
	}
	in.Front = strings.TrimSpace(in.Front)
	if in.Front == "" || utf8.RuneCountInString(in.Front) > maxCardTextRunes {
		return in, apperr.Invalid("front", "must be 1–%d characters", maxCardTextRunes)
	}
	in.Back = strings.TrimSpace(in.Back)
	if in.Back == "" || utf8.RuneCountInString(in.Back) > maxCardTextRunes {
		return in, apperr.Invalid("back", "must be 1–%d characters", maxCardTextRunes)
	}
	in.Hint = strings.TrimSpace(in.Hint)
	if utf8.RuneCountInString(in.Hint) > 2000 {
		return in, apperr.Invalid("hint", "must be at most 2000 characters")
	}
	in.Tags = normalizeTags(in.Tags)
	in.SourceKind = strings.TrimSpace(in.SourceKind)
	in.SourceID = strings.TrimSpace(in.SourceID)
	in.SourceTitle = strings.TrimSpace(in.SourceTitle)
	in.LessonKey = strings.TrimSpace(in.LessonKey)
	return in, nil
}

// ListCards returns flashcards matching the filter.
func (s *Service) ListCards(ctx context.Context, ws, userID uuid.UUID, filter CardFilter) ([]Card, error) {
	limit := filter.Limit
	if limit <= 0 {
		limit = 100
	}
	if limit > 500 {
		limit = 500
	}
	deck := strings.TrimSpace(filter.Deck)
	state := strings.TrimSpace(filter.State)
	if state != "" && state != StateNew && state != StateLearning && state != StateReview && state != StateRelearning {
		return nil, apperr.Invalid("state", "must be new, learning, review, or relearning")
	}
	q := strings.TrimSpace(filter.Query)

	rows, err := s.Pool.Query(ctx, `
		SELECT id, workspace_id, user_id, deck, front, back, hint, tags,
		       source_kind, source_id, source_title, annotation_id, course_id, lesson_key,
		       state, stability, difficulty, elapsed_days, scheduled_days,
		       reps, lapses, due_at, last_review_at, suspended, created_at, updated_at
		FROM retention_cards
		WHERE workspace_id = $1 AND user_id = $2
		  AND ($3 = '' OR deck = $3)
		  AND ($4 = '' OR state = $4)
		  AND ($5 = true OR suspended = false)
		  AND ($6 = false OR (suspended = false AND due_at <= now()))
		  AND ($7 = '' OR front ILIKE '%' || $7 || '%' OR back ILIKE '%' || $7 || '%' OR deck ILIKE '%' || $7 || '%')
		ORDER BY due_at ASC, created_at DESC
		LIMIT $8`,
		ws, userID, deck, state, filter.IncludeSuspended, filter.DueOnly, q, limit,
	)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	out := []Card{}
	for rows.Next() {
		c, err := scanCard(rows)
		if err != nil {
			return nil, err
		}
		out = append(out, c)
	}
	return out, rows.Err()
}

// CreateCard creates a single flashcard.
func (s *Service) CreateCard(ctx context.Context, ws, userID uuid.UUID, in CreateCardInput) (Card, error) {
	in, err := normalizeCardInput(in)
	if err != nil {
		return Card{}, err
	}
	return insertCard(ctx, s.Pool, ws, userID, in)
}

type queryRower interface {
	QueryRow(ctx context.Context, sql string, args ...any) pgx.Row
}

func insertCard(ctx context.Context, db queryRower, ws, userID uuid.UUID, in CreateCardInput) (Card, error) {
	row := db.QueryRow(ctx, `
		INSERT INTO retention_cards
		  (workspace_id, user_id, deck, front, back, hint, tags,
		   source_kind, source_id, source_title, annotation_id, course_id, lesson_key)
		VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
		RETURNING id, workspace_id, user_id, deck, front, back, hint, tags,
		          source_kind, source_id, source_title, annotation_id, course_id, lesson_key,
		          state, stability, difficulty, elapsed_days, scheduled_days,
		          reps, lapses, due_at, last_review_at, suspended, created_at, updated_at`,
		ws, userID, in.Deck, in.Front, in.Back, in.Hint, in.Tags,
		in.SourceKind, in.SourceID, in.SourceTitle, in.AnnotationID, in.CourseID, in.LessonKey,
	)
	return scanCard(row)
}

// CreateCardsBatch atomically creates 1..25 flashcards.
func (s *Service) CreateCardsBatch(ctx context.Context, ws, userID uuid.UUID, inputs []CreateCardInput) ([]Card, error) {
	if len(inputs) == 0 || len(inputs) > maxBatchCards {
		return nil, apperr.Invalid("cards", "provide between 1 and %d cards", maxBatchCards)
	}
	normalized := make([]CreateCardInput, len(inputs))
	for i, in := range inputs {
		n, err := normalizeCardInput(in)
		if err != nil {
			return nil, err
		}
		normalized[i] = n
	}

	var out []Card
	err := pgx.BeginFunc(ctx, s.Pool, func(tx pgx.Tx) error {
		out = make([]Card, 0, len(normalized))
		for _, in := range normalized {
			c, err := insertCard(ctx, tx, ws, userID, in)
			if err != nil {
				return err
			}
			out = append(out, c)
		}
		return nil
	})
	return out, err
}

// UpdateCard modifies editable fields on an owned flashcard.
func (s *Service) UpdateCard(ctx context.Context, ws, userID, id uuid.UUID, in UpdateCardInput) (Card, error) {
	row := s.Pool.QueryRow(ctx, `
		SELECT id, workspace_id, user_id, deck, front, back, hint, tags,
		       source_kind, source_id, source_title, annotation_id, course_id, lesson_key,
		       state, stability, difficulty, elapsed_days, scheduled_days,
		       reps, lapses, due_at, last_review_at, suspended, created_at, updated_at
		FROM retention_cards
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3`,
		id, ws, userID,
	)
	cur, err := scanCard(row)
	if errors.Is(err, pgx.ErrNoRows) {
		return Card{}, apperr.ErrNotFound
	}
	if err != nil {
		return Card{}, err
	}

	if in.Deck != nil {
		d := strings.TrimSpace(*in.Deck)
		if d == "" {
			d = "General"
		}
		if utf8.RuneCountInString(d) > maxDeckRunes {
			d = string([]rune(d)[:maxDeckRunes])
		}
		cur.Deck = d
	}
	if in.Front != nil {
		f := strings.TrimSpace(*in.Front)
		if f == "" || utf8.RuneCountInString(f) > maxCardTextRunes {
			return Card{}, apperr.Invalid("front", "must be 1–%d characters", maxCardTextRunes)
		}
		cur.Front = f
	}
	if in.Back != nil {
		b := strings.TrimSpace(*in.Back)
		if b == "" || utf8.RuneCountInString(b) > maxCardTextRunes {
			return Card{}, apperr.Invalid("back", "must be 1–%d characters", maxCardTextRunes)
		}
		cur.Back = b
	}
	if in.Hint != nil {
		h := strings.TrimSpace(*in.Hint)
		if utf8.RuneCountInString(h) > 2000 {
			return Card{}, apperr.Invalid("hint", "must be at most 2000 characters")
		}
		cur.Hint = h
	}
	if in.Tags != nil {
		cur.Tags = normalizeTags(*in.Tags)
	}
	if in.Suspended != nil {
		cur.Suspended = *in.Suspended
	}

	upd := s.Pool.QueryRow(ctx, `
		UPDATE retention_cards
		SET deck = $4, front = $5, back = $6, hint = $7, tags = $8, suspended = $9, updated_at = now()
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3
		RETURNING id, workspace_id, user_id, deck, front, back, hint, tags,
		          source_kind, source_id, source_title, annotation_id, course_id, lesson_key,
		          state, stability, difficulty, elapsed_days, scheduled_days,
		          reps, lapses, due_at, last_review_at, suspended, created_at, updated_at`,
		id, ws, userID, cur.Deck, cur.Front, cur.Back, cur.Hint, cur.Tags, cur.Suspended,
	)
	return scanCard(upd)
}

// DeleteCard removes an owned flashcard and its review logs.
func (s *Service) DeleteCard(ctx context.Context, ws, userID, id uuid.UUID) error {
	tag, err := s.Pool.Exec(ctx, `
		DELETE FROM retention_cards
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3`,
		id, ws, userID,
	)
	if err != nil {
		return err
	}
	if tag.RowsAffected() == 0 {
		return apperr.ErrNotFound
	}
	return nil
}

// GetQueue returns the FSRS-5 due queue (with live retrievability & interval previews)
// along with deck breakdown, review-today count, and streak statistics.
func (s *Service) GetQueue(ctx context.Context, ws, userID uuid.UUID, deck string, limit int) (QueueResponse, error) {
	if limit <= 0 {
		limit = 30
	}
	if limit > 200 {
		limit = 200
	}
	deck = strings.TrimSpace(deck)
	now := time.Now().UTC()

	rows, err := s.Pool.Query(ctx, `
		SELECT id, workspace_id, user_id, deck, front, back, hint, tags,
		       source_kind, source_id, source_title, annotation_id, course_id, lesson_key,
		       state, stability, difficulty, elapsed_days, scheduled_days,
		       reps, lapses, due_at, last_review_at, suspended, created_at, updated_at
		FROM retention_cards
		WHERE workspace_id = $1 AND user_id = $2 AND suspended = false
		ORDER BY due_at ASC, created_at ASC`,
		ws, userID,
	)
	if err != nil {
		return QueueResponse{}, err
	}
	defer rows.Close()

	stats := RetentionStats{Decks: []DeckSummary{}}
	deckMap := map[string]*DeckSummary{}
	dueItems := []QueueItem{}
	var rSum float64
	var rCount int

	for rows.Next() {
		c, err := scanCard(rows)
		if err != nil {
			return QueueResponse{}, err
		}
		isDue := !c.DueAt.After(now)

		ds, ok := deckMap[c.Deck]
		if !ok {
			ds = &DeckSummary{Name: c.Deck}
			deckMap[c.Deck] = ds
		}
		ds.Total++
		if isDue {
			ds.Due++
		}
		if c.State == StateNew {
			ds.NewCount++
		} else if c.State == StateReview {
			ds.ReviewCount++
		}

		if deck != "" && c.Deck != deck {
			continue
		}

		stats.TotalCards++
		if isDue {
			stats.DueNow++
		}
		switch c.State {
		case StateNew:
			stats.NewCount++
		case StateLearning, StateRelearning:
			stats.LearningCount++
		case StateReview:
			stats.ReviewCount++
		}

		var cardR float64
		if c.Stability > 0 {
			var elapsed float64
			if c.LastReviewAt != nil && now.After(*c.LastReviewAt) {
				elapsed = now.Sub(*c.LastReviewAt).Hours() / 24.0
			}
			cardR = Retrievability(elapsed, c.Stability)
			rSum += cardR
			rCount++
		}

		if isDue && len(dueItems) < limit {
			dueItems = append(dueItems, QueueItem{
				Card:           c,
				Retrievability: math.Round(cardR*1000) / 1000,
				Previews:       PreviewIntervals(c.fsrsState(), now),
			})
		}
	}
	if err := rows.Err(); err != nil {
		return QueueResponse{}, err
	}

	if rCount > 0 {
		stats.AvgRetrievability = math.Round((rSum/float64(rCount))*1000) / 1000
	}

	for _, ds := range deckMap {
		stats.Decks = append(stats.Decks, *ds)
	}
	slices.SortFunc(stats.Decks, func(a, b DeckSummary) int {
		if a.Due != b.Due {
			return b.Due - a.Due
		}
		return strings.Compare(a.Name, b.Name)
	})

	// Count reviews today (UTC) and calculate consecutive review day streak.
	dayRows, err := s.Pool.Query(ctx, `
		SELECT (reviewed_at AT TIME ZONE 'UTC')::date AS day, COUNT(*)::int
		FROM retention_review_logs
		WHERE workspace_id = $1 AND user_id = $2
		GROUP BY day
		ORDER BY day DESC
		LIMIT 365`,
		ws, userID,
	)
	if err != nil {
		return QueueResponse{}, err
	}
	defer dayRows.Close()

	todayUTC := time.Date(now.Year(), now.Month(), now.Day(), 0, 0, 0, 0, time.UTC)
	var days []time.Time
	for dayRows.Next() {
		var d time.Time
		var cnt int
		if err := dayRows.Scan(&d, &cnt); err != nil {
			return QueueResponse{}, err
		}
		day := time.Date(d.Year(), d.Month(), d.Day(), 0, 0, 0, 0, time.UTC)
		if day.Equal(todayUTC) {
			stats.ReviewedToday = cnt
		}
		days = append(days, day)
	}
	if err := dayRows.Err(); err != nil {
		return QueueResponse{}, err
	}
	stats.StreakDays = computeStreak(days, todayUTC)

	return QueueResponse{Due: dueItems, Stats: stats}, nil
}

func computeStreak(daysDesc []time.Time, todayUTC time.Time) int {
	if len(daysDesc) == 0 {
		return 0
	}
	expected := todayUTC
	if daysDesc[0].Equal(todayUTC.AddDate(0, 0, -1)) {
		expected = daysDesc[0]
	} else if !daysDesc[0].Equal(todayUTC) {
		return 0
	}
	streak := 0
	for _, d := range daysDesc {
		if d.Equal(expected) {
			streak++
			expected = expected.AddDate(0, 0, -1)
		} else if d.Before(expected) {
			break
		}
	}
	return streak
}

// ReviewCard atomically updates a card's FSRS-5 state and records a review log.
func (s *Service) ReviewCard(ctx context.Context, ws, userID, cardID uuid.UUID, rating Rating, durationMS int) (ReviewResult, error) {
	if !rating.Valid() {
		return ReviewResult{}, apperr.Invalid("rating", "must be 1 (again), 2 (hard), 3 (good), or 4 (easy)")
	}
	if durationMS < 0 {
		durationMS = 0
	}
	if durationMS > 3600000 {
		durationMS = 3600000
	}

	now := time.Now().UTC()
	var res ReviewResult

	err := pgx.BeginFunc(ctx, s.Pool, func(tx pgx.Tx) error {
		row := tx.QueryRow(ctx, `
			SELECT id, workspace_id, user_id, deck, front, back, hint, tags,
			       source_kind, source_id, source_title, annotation_id, course_id, lesson_key,
			       state, stability, difficulty, elapsed_days, scheduled_days,
			       reps, lapses, due_at, last_review_at, suspended, created_at, updated_at
			FROM retention_cards
			WHERE id = $1 AND workspace_id = $2 AND user_id = $3
			FOR UPDATE`,
			cardID, ws, userID,
		)
		before, err := scanCard(row)
		if errors.Is(err, pgx.ErrNoRows) {
			return apperr.ErrNotFound
		}
		if err != nil {
			return err
		}

		sched := Schedule(before.fsrsState(), rating, now)

		updRow := tx.QueryRow(ctx, `
			UPDATE retention_cards
			SET state = $4, stability = $5, difficulty = $6, elapsed_days = $7,
			    scheduled_days = $8, reps = $9, lapses = $10, due_at = $11,
			    last_review_at = $12, updated_at = now()
			WHERE id = $1 AND workspace_id = $2 AND user_id = $3
			RETURNING id, workspace_id, user_id, deck, front, back, hint, tags,
			          source_kind, source_id, source_title, annotation_id, course_id, lesson_key,
			          state, stability, difficulty, elapsed_days, scheduled_days,
			          reps, lapses, due_at, last_review_at, suspended, created_at, updated_at`,
			cardID, ws, userID,
			sched.State, sched.Stability, sched.Difficulty, sched.ElapsedDays,
			sched.ScheduledDays, sched.Reps, sched.Lapses, sched.DueAt, sched.LastReviewAt,
		)
		after, err := scanCard(updRow)
		if err != nil {
			return err
		}

		var logRow ReviewLog
		err = tx.QueryRow(ctx, `
			INSERT INTO retention_review_logs
			  (card_id, workspace_id, user_id, rating, state_before, state_after,
			   stability_before, stability_after, difficulty_before, difficulty_after,
			   elapsed_days, scheduled_days, duration_ms, reviewed_at)
			VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)
			RETURNING id, card_id, rating, state_before, state_after,
			          stability_before, stability_after, difficulty_before, difficulty_after,
			          elapsed_days, scheduled_days, duration_ms, reviewed_at`,
			cardID, ws, userID, int16(rating), before.State, sched.State,
			before.Stability, sched.Stability, before.Difficulty, sched.Difficulty,
			sched.ElapsedDays, sched.ScheduledDays, int32(durationMS), now,
		).Scan(
			&logRow.ID, &logRow.CardID, &logRow.Rating, &logRow.StateBefore, &logRow.StateAfter,
			&logRow.StabilityBefore, &logRow.StabilityAfter, &logRow.DifficultyBefore, &logRow.DifficultyAfter,
			&logRow.ElapsedDays, &logRow.ScheduledDays, &logRow.DurationMS, &logRow.ReviewedAt,
		)
		if err != nil {
			return err
		}

		res = ReviewResult{
			Card:         after,
			Log:          logRow,
			NextInterval: FormatInterval(sched.Interval),
			Previews:     PreviewIntervals(after.fsrsState(), now),
		}
		return nil
	})
	return res, err
}

// SeedCardsFromCourse imports a Guided Learning course's checks into FSRS-5
// flashcards under deck course.Topic, deduplicating by (course_id, lesson_key, front).
func (s *Service) SeedCardsFromCourse(ctx context.Context, ws, userID, courseID uuid.UUID) (SeedCourseResult, error) {
	course, err := s.Q.GetLearningCourse(ctx, store.GetLearningCourseParams{ID: courseID, WorkspaceID: ws, UserID: userID})
	if errors.Is(err, pgx.ErrNoRows) {
		return SeedCourseResult{}, apperr.ErrNotFound
	}
	if err != nil {
		return SeedCourseResult{}, err
	}
	lessons, err := s.Q.ListLearningLessons(ctx, course.ID)
	if err != nil {
		return SeedCourseResult{}, err
	}
	checks, err := s.Q.ListLearningChecks(ctx, course.ID)
	if err != nil {
		return SeedCourseResult{}, err
	}

	lessonByID := make(map[uuid.UUID]store.LearningLesson, len(lessons))
	for _, l := range lessons {
		lessonByID[l.ID] = l
	}

	deck := strings.TrimSpace(course.Topic)
	if deck == "" {
		deck = "General"
	}
	if utf8.RuneCountInString(deck) > maxDeckRunes {
		deck = string([]rune(deck)[:maxDeckRunes])
	}

	existing := map[string]bool{}
	exRows, err := s.Pool.Query(ctx, `
		SELECT lesson_key, front
		FROM retention_cards
		WHERE workspace_id = $1 AND user_id = $2 AND course_id = $3`,
		ws, userID, course.ID,
	)
	if err != nil {
		return SeedCourseResult{}, err
	}
	for exRows.Next() {
		var lk, fr string
		if err := exRows.Scan(&lk, &fr); err != nil {
			exRows.Close()
			return SeedCourseResult{}, err
		}
		existing[lk+"\x00"+fr] = true
	}
	if err := exRows.Err(); err != nil {
		exRows.Close()
		return SeedCourseResult{}, err
	}
	exRows.Close()

	res := SeedCourseResult{Deck: deck, Cards: []Card{}}
	err = pgx.BeginFunc(ctx, s.Pool, func(tx pgx.Tx) error {
		for _, chk := range checks {
			lesson := lessonByID[chk.LessonID]
			front := strings.TrimSpace(chk.Prompt)
			if front == "" {
				continue
			}
			key := lesson.Key + "\x00" + front
			if existing[key] {
				res.Skipped++
				continue
			}
			backParts := []string{}
			if ans := strings.TrimSpace(chk.Answer); ans != "" {
				backParts = append(backParts, ans)
			}
			if exp := strings.TrimSpace(chk.Explanation); exp != "" {
				backParts = append(backParts, exp)
			}
			if rub := strings.TrimSpace(chk.Rubric); rub != "" && len(backParts) == 0 {
				backParts = append(backParts, rub)
			} else if rub != "" {
				backParts = append(backParts, "Rubric: "+rub)
			}
			back := strings.Join(backParts, "\n\n")
			if back == "" {
				back = strings.TrimSpace(chk.Objective)
			}
			if back == "" {
				continue
			}
			hint := firstNonEmpty(lesson.Title, chk.Objective)
			cid := course.ID
			in, err := normalizeCardInput(CreateCardInput{
				Deck:        deck,
				Front:       front,
				Back:        back,
				Hint:        hint,
				Tags:        []string{"course", lesson.Key},
				SourceKind:  "course",
				SourceID:    course.ID.String(),
				SourceTitle: course.Topic,
				CourseID:    &cid,
				LessonKey:   lesson.Key,
			})
			if err != nil {
				continue
			}
			c, err := insertCard(ctx, tx, ws, userID, in)
			if err != nil {
				return err
			}
			existing[key] = true
			res.Created++
			res.Cards = append(res.Cards, c)
		}
		return nil
	})
	return res, err
}

// CreateCardFromAnnotation converts a Deep Reader highlight into an FSRS-5 flashcard.
func (s *Service) CreateCardFromAnnotation(ctx context.Context, ws, userID, annotationID uuid.UUID, front, back, deck string) (Card, error) {
	ann, err := s.getAnnotation(ctx, ws, userID, annotationID)
	if err != nil {
		return Card{}, err
	}
	resolvedDeck := firstNonEmpty(deck, ann.SourceTitle, "General")
	resolvedFront := strings.TrimSpace(front)
	if resolvedFront == "" {
		if ann.Note != "" {
			resolvedFront = ann.Note
		} else if ann.SourceTitle != "" {
			resolvedFront = fmt.Sprintf("What key concept is highlighted in %s?", ann.SourceTitle)
		} else {
			resolvedFront = "Recall this highlighted passage:"
		}
	}
	resolvedBack := strings.TrimSpace(back)
	if resolvedBack == "" {
		resolvedBack = ann.Quote
		if ann.Note != "" && resolvedFront != ann.Note {
			resolvedBack = ann.Quote + "\n\nNote: " + ann.Note
		}
	}
	aid := ann.ID
	return s.CreateCard(ctx, ws, userID, CreateCardInput{
		Deck:         resolvedDeck,
		Front:        resolvedFront,
		Back:         resolvedBack,
		Tags:         []string{"reader", ann.SourceKind},
		SourceKind:   ann.SourceKind,
		SourceID:     ann.SourceID,
		SourceTitle:  ann.SourceTitle,
		AnnotationID: &aid,
	})
}
