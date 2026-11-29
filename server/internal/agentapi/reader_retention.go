package agentapi

import (
	"context"
	"encoding/json"
	"strings"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/retention"
)

func requireRetention(d Deps) (*retention.Service, error) {
	if d.Retention == nil {
		return nil, apperr.Conflict("Deep Reader and FSRS-5 retention service is not configured")
	}
	return d.Retention, nil
}

type ListReaderAnnotationsIn struct {
	SourceKind string `json:"source_kind,omitempty" jsonschema:"Filter by source kind: pdf, web, video, or page"`
	SourceID   string `json:"source_id,omitempty" jsonschema:"Filter by source identifier (library item ID, URL, video ID, or page ID)"`
	Q          string `json:"q,omitempty" jsonschema:"Optional substring search across quote, note, and source title"`
	Limit      int    `json:"limit,omitempty" jsonschema:"Up to 200, default 50"`
}

func listReaderAnnotations(ctx context.Context, d Deps, c agents.Caller, in ListReaderAnnotationsIn) (any, error) {
	s, err := personChatScope(ctx, d, c, "list_reader_annotations")
	if err != nil {
		return nil, err
	}
	svc, err := requireRetention(d)
	if err != nil {
		return nil, err
	}
	items, err := svc.ListAnnotations(ctx, c.Agent.WorkspaceID, s.UserID, retention.AnnotationFilter{
		SourceKind: in.SourceKind,
		SourceID:   in.SourceID,
		Query:      in.Q,
		Limit:      in.Limit,
	})
	if err != nil {
		return nil, err
	}
	return map[string]any{"annotations": items, "count": len(items)}, nil
}

type CreateReaderAnnotationIn struct {
	SourceKind  string         `json:"source_kind" jsonschema:"Source kind: pdf, web, video, or page"`
	SourceID    string         `json:"source_id" jsonschema:"Source identifier (library item ID, URL, YouTube video ID, or page ID)"`
	SourceTitle string         `json:"source_title,omitempty" jsonschema:"Human-readable title of the PDF, article, video, or page"`
	SourceURL   string         `json:"source_url,omitempty" jsonschema:"Optional URL of the source"`
	Quote       string         `json:"quote" jsonschema:"Highlighted passage, quote, or transcript line (1–8000 characters)"`
	Note        string         `json:"note,omitempty" jsonschema:"Optional margin note or commentary"`
	Color       string         `json:"color,omitempty" jsonschema:"Highlight color: yellow (default), green, blue, pink, or purple"`
	Locator     map[string]any `json:"locator,omitempty" jsonschema:"Optional location metadata, e.g. {\"page_index\": 3} (0-based) for PDF or {\"start_sec\": 142} for video"`
}

func createReaderAnnotation(ctx context.Context, d Deps, c agents.Caller, in CreateReaderAnnotationIn) (any, error) {
	s, err := personChatScope(ctx, d, c, "create_reader_annotation")
	if err != nil {
		return nil, err
	}
	svc, err := requireRetention(d)
	if err != nil {
		return nil, err
	}
	var loc json.RawMessage
	if in.Locator != nil {
		b, err := json.Marshal(in.Locator)
		if err != nil {
			return nil, apperr.Invalid("locator", "must be a JSON object")
		}
		loc = b
	}
	ann, err := svc.CreateAnnotation(ctx, c.Agent.WorkspaceID, s.UserID, retention.CreateAnnotationInput{
		SourceKind:  in.SourceKind,
		SourceID:    in.SourceID,
		SourceTitle: in.SourceTitle,
		SourceURL:   in.SourceURL,
		Quote:       in.Quote,
		Note:        in.Note,
		Color:       in.Color,
		Locator:     loc,
	})
	if err != nil {
		return nil, err
	}
	return map[string]any{"id": ann.ID, "annotation": ann}, nil
}

type ListRetentionCardsIn struct {
	Deck    string `json:"deck,omitempty" jsonschema:"Optional deck name filter"`
	DueOnly bool   `json:"due_only,omitempty" jsonschema:"When true, only return cards currently due for review"`
	Q       string `json:"q,omitempty" jsonschema:"Optional substring search across front, back, and deck"`
	Limit   int    `json:"limit,omitempty" jsonschema:"Up to 200, default 50"`
}

func listRetentionCards(ctx context.Context, d Deps, c agents.Caller, in ListRetentionCardsIn) (any, error) {
	s, err := personChatScope(ctx, d, c, "list_retention_cards")
	if err != nil {
		return nil, err
	}
	svc, err := requireRetention(d)
	if err != nil {
		return nil, err
	}
	limit := in.Limit
	if limit <= 0 {
		limit = 50
	}
	if limit > 200 {
		limit = 200
	}
	queue, err := svc.GetQueue(ctx, c.Agent.WorkspaceID, s.UserID, in.Deck, limit)
	if err != nil {
		return nil, err
	}
	cards, err := svc.ListCards(ctx, c.Agent.WorkspaceID, s.UserID, retention.CardFilter{
		Deck:    in.Deck,
		DueOnly: in.DueOnly,
		Query:   in.Q,
		Limit:   limit,
	})
	if err != nil {
		return nil, err
	}
	return map[string]any{
		"due":   queue.Due,
		"stats": queue.Stats,
		"cards": cards,
		"href":  "/learn",
	}, nil
}

type CreateRetentionCardItem struct {
	Deck         string   `json:"deck,omitempty" jsonschema:"Deck name (default General)"`
	Front        string   `json:"front" jsonschema:"Question or recall prompt on the front of the card"`
	Back         string   `json:"back" jsonschema:"Answer or explanation on the back of the card"`
	Hint         string   `json:"hint,omitempty" jsonschema:"Optional recall hint"`
	Tags         []string `json:"tags,omitempty" jsonschema:"Optional tags"`
	SourceKind   string   `json:"source_kind,omitempty" jsonschema:"Optional source kind (pdf, web, video, page, course, chat)"`
	SourceID     string   `json:"source_id,omitempty" jsonschema:"Optional source identifier"`
	SourceTitle  string   `json:"source_title,omitempty" jsonschema:"Optional source title"`
	AnnotationID string   `json:"annotation_id,omitempty" jsonschema:"Optional reader annotation UUID"`
	CourseID     string   `json:"course_id,omitempty" jsonschema:"Optional learning course UUID"`
	LessonKey    string   `json:"lesson_key,omitempty" jsonschema:"Optional learning lesson key"`
}

type CreateRetentionCardsIn struct {
	Cards []CreateRetentionCardItem `json:"cards" jsonschema:"1 to 25 FSRS-5 flashcards to create"`
}

func createRetentionCards(ctx context.Context, d Deps, c agents.Caller, in CreateRetentionCardsIn) (any, error) {
	s, err := personChatScope(ctx, d, c, "create_retention_cards")
	if err != nil {
		return nil, err
	}
	svc, err := requireRetention(d)
	if err != nil {
		return nil, err
	}
	if len(in.Cards) == 0 || len(in.Cards) > 25 {
		return nil, apperr.Invalid("cards", "provide between 1 and 25 cards")
	}
	inputs := make([]retention.CreateCardInput, len(in.Cards))
	for i, item := range in.Cards {
		ci := retention.CreateCardInput{
			Deck:        item.Deck,
			Front:       item.Front,
			Back:        item.Back,
			Hint:        item.Hint,
			Tags:        item.Tags,
			SourceKind:  item.SourceKind,
			SourceID:    item.SourceID,
			SourceTitle: item.SourceTitle,
			LessonKey:   item.LessonKey,
		}
		if raw := strings.TrimSpace(item.AnnotationID); raw != "" {
			id, err := uuid.Parse(raw)
			if err != nil {
				return nil, apperr.Invalid("annotation_id", "must be a UUID")
			}
			ci.AnnotationID = &id
		}
		if raw := strings.TrimSpace(item.CourseID); raw != "" {
			id, err := uuid.Parse(raw)
			if err != nil {
				return nil, apperr.Invalid("course_id", "must be a UUID")
			}
			ci.CourseID = &id
		}
		inputs[i] = ci
	}
	created, err := svc.CreateCardsBatch(ctx, c.Agent.WorkspaceID, s.UserID, inputs)
	if err != nil {
		return nil, err
	}
	return map[string]any{
		"created": len(created),
		"cards":   created,
		"href":    "/learn",
	}, nil
}

type RecordRetentionReviewIn struct {
	CardID     string `json:"card_id" jsonschema:"Flashcard UUID from list_retention_cards"`
	Rating     string `json:"rating" jsonschema:"FSRS-5 recall rating: again (1), hard (2), good (3), or easy (4)"`
	DurationMS int    `json:"duration_ms,omitempty" jsonschema:"Optional response time in milliseconds"`
}

func recordRetentionReview(ctx context.Context, d Deps, c agents.Caller, in RecordRetentionReviewIn) (any, error) {
	s, err := personChatScope(ctx, d, c, "record_retention_review")
	if err != nil {
		return nil, err
	}
	svc, err := requireRetention(d)
	if err != nil {
		return nil, err
	}
	cardID, err := uuid.Parse(strings.TrimSpace(in.CardID))
	if err != nil {
		return nil, apperr.Invalid("card_id", "must be a UUID")
	}
	rating, err := retention.ParseRating(in.Rating)
	if err != nil {
		return nil, err
	}
	res, err := svc.ReviewCard(ctx, c.Agent.WorkspaceID, s.UserID, cardID, rating, in.DurationMS)
	if err != nil {
		return nil, err
	}
	return map[string]any{
		"card":          res.Card,
		"state":         res.Card.State,
		"stability":     res.Card.Stability,
		"difficulty":    res.Card.Difficulty,
		"due_at":        res.Card.DueAt,
		"next_interval": res.NextInterval,
		"previews":      res.Previews,
	}, nil
}
