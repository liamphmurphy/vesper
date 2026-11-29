package agentapi

import (
	"context"
	"strings"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/recordings"
)

func requireRecordings(d Deps) (*recordings.Service, error) {
	if d.Recordings == nil {
		return nil, apperr.Conflict("Meeting Recorder service is not configured")
	}
	return d.Recordings, nil
}

type ListRecordingsIn struct {
	SpaceID    string `json:"space_id,omitempty" jsonschema:"Optional Space UUID filter"`
	SourceKind string `json:"source_kind,omitempty" jsonschema:"Optional source kind: meeting, voice_memo, or session"`
	Query      string `json:"query,omitempty" jsonschema:"Optional substring filter on title, transcript, or summary"`
	Limit      int    `json:"limit,omitempty" jsonschema:"Up to 200, default 50"`
}

func listRecordingsTool(ctx context.Context, d Deps, c agents.Caller, in ListRecordingsIn) (any, error) {
	s, err := personChatScope(ctx, d, c, "list_recordings")
	if err != nil {
		return nil, err
	}
	svc, err := requireRecordings(d)
	if err != nil {
		return nil, err
	}
	var spaceID *uuid.UUID
	if raw := strings.TrimSpace(in.SpaceID); raw != "" {
		parsed, err := uuid.Parse(raw)
		if err != nil {
			return nil, apperr.Invalid("space_id", "must be a UUID")
		}
		spaceID = &parsed
	}
	items, err := svc.List(ctx, c.Agent.WorkspaceID, s.UserID, recordings.ListFilter{
		SpaceID:    spaceID,
		SourceKind: in.SourceKind,
		Query:      in.Query,
		Limit:      in.Limit,
	})
	if err != nil {
		return nil, err
	}
	return map[string]any{"recordings": items, "count": len(items)}, nil
}

type ReadRecordingIn struct {
	RecordingID string `json:"recording_id" jsonschema:"Recording UUID from list_recordings or search_transcripts"`
}

func readRecordingTool(ctx context.Context, d Deps, c agents.Caller, in ReadRecordingIn) (any, error) {
	s, err := personChatScope(ctx, d, c, "read_recording")
	if err != nil {
		return nil, err
	}
	svc, err := requireRecordings(d)
	if err != nil {
		return nil, err
	}
	id, err := uuid.Parse(strings.TrimSpace(in.RecordingID))
	if err != nil {
		return nil, apperr.Invalid("recording_id", "must be a UUID")
	}
	rec, err := svc.Get(ctx, c.Agent.WorkspaceID, s.UserID, id)
	if err != nil {
		return nil, err
	}
	return rec, nil
}

type SearchTranscriptsIn struct {
	Query string `json:"query" jsonschema:"Search query across meeting/session titles, transcripts, and summaries"`
	Limit int    `json:"limit,omitempty" jsonschema:"Up to 100, default 20"`
}

func searchTranscriptsTool(ctx context.Context, d Deps, c agents.Caller, in SearchTranscriptsIn) (any, error) {
	s, err := personChatScope(ctx, d, c, "search_transcripts")
	if err != nil {
		return nil, err
	}
	svc, err := requireRecordings(d)
	if err != nil {
		return nil, err
	}
	hits, err := svc.SearchTranscripts(ctx, c.Agent.WorkspaceID, s.UserID, in.Query, in.Limit)
	if err != nil {
		return nil, err
	}
	return map[string]any{"hits": hits, "count": len(hits)}, nil
}

type UpdateRecordingNotesIn struct {
	RecordingID       string                   `json:"recording_id" jsonschema:"Recording UUID to annotate"`
	Title             *string                  `json:"title,omitempty" jsonschema:"Optional updated title"`
	SummaryMD         *string                  `json:"summary_md,omitempty" jsonschema:"Structured Markdown summary (decisions, key points, context)"`
	ActionItems       *[]recordings.ActionItem `json:"action_items,omitempty" jsonschema:"Extracted action items with optional owner and done flag"`
	SpeakerMap        map[string]string        `json:"speaker_map,omitempty" jsonschema:"Optional speaker label rename map, e.g. {\"Remote\": \"Julia\"}"`
	ExportToKnowledge bool                     `json:"export_to_knowledge,omitempty" jsonschema:"When true, also exports the formatted note & transcript into Knowledge"`
	KnowledgeFolder   string                   `json:"knowledge_folder,omitempty" jsonschema:"Target Knowledge folder when exporting (default 'Meetings')"`
}

func updateRecordingNotesTool(ctx context.Context, d Deps, c agents.Caller, in UpdateRecordingNotesIn) (any, error) {
	s, err := personChatScope(ctx, d, c, "update_recording_notes")
	if err != nil {
		return nil, err
	}
	svc, err := requireRecordings(d)
	if err != nil {
		return nil, err
	}
	id, err := uuid.Parse(strings.TrimSpace(in.RecordingID))
	if err != nil {
		return nil, apperr.Invalid("recording_id", "must be a UUID")
	}
	rec, err := svc.Update(ctx, c.Agent.WorkspaceID, s.UserID, id, recordings.UpdateInput{
		Title:       in.Title,
		SummaryMD:   in.SummaryMD,
		ActionItems: in.ActionItems,
		SpeakerMap:  in.SpeakerMap,
	})
	if err != nil {
		return nil, err
	}
	out := map[string]any{"recording": rec, "url": "/recorder"}
	if in.ExportToKnowledge {
		exported, wikiRes, err := svc.ExportToKnowledge(ctx, c.Agent.WorkspaceID, s.UserID, id, in.KnowledgeFolder)
		if err != nil {
			return nil, err
		}
		out["recording"] = exported
		out["knowledge_page_path"] = exported.KnowledgePagePath
		out["wiki_result"] = wikiRes
	}
	return out, nil
}
