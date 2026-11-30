package agentapi

import (
	"context"
	"strings"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/recordings"
)

func requireRecordingsCopilot(d Deps) (*recordings.Service, error) {
	svc, err := requireRecordings(d)
	if err != nil {
		return nil, err
	}
	if svc.Semantic != nil && svc.Calendar != nil {
		return svc, nil
	}
	cp := *svc
	if cp.Semantic == nil {
		cp.Semantic = d.Semantic
	}
	if cp.Calendar == nil {
		cp.Calendar = d.Calendar
	}
	return &cp, nil
}

// GetLiveMeetingContextIn inputs for get_live_meeting_context.
type GetLiveMeetingContextIn struct {
	RecordingID      string `json:"recording_id" jsonschema:"Recording UUID of the active or recent meeting"`
	Query            string `json:"query,omitempty" jsonschema:"Optional explicit topic or question to look up in the Context Fabric"`
	RecentTranscript string `json:"recent_transcript,omitempty" jsonschema:"Optional latest transcript lines to derive context queries from"`
	Limit            int    `json:"limit,omitempty" jsonschema:"Max fresh hints to return (default 6, max 20)"`
}

func getLiveMeetingContextTool(ctx context.Context, d Deps, c agents.Caller, in GetLiveMeetingContextIn) (any, error) {
	s, err := personChatScope(ctx, d, c, "get_live_meeting_context")
	if err != nil {
		return nil, err
	}
	svc, err := requireRecordingsCopilot(d)
	if err != nil {
		return nil, err
	}
	id, err := uuid.Parse(strings.TrimSpace(in.RecordingID))
	if err != nil {
		return nil, apperr.Invalid("recording_id", "must be a UUID")
	}
	res, err := svc.LiveCopilotContext(ctx, c.Agent.WorkspaceID, s.UserID, id, in.Query, in.RecentTranscript, in.Limit)
	if err != nil {
		return nil, err
	}
	return res, nil
}

// AppendMeetingNoteIn inputs for append_meeting_note.
type AppendMeetingNoteIn struct {
	RecordingID string `json:"recording_id" jsonschema:"Recording UUID whose private scratchpad notes to update"`
	NotesMD     string `json:"notes_md" jsonschema:"Markdown note text to append (or replace when replace=true)"`
	Replace     bool   `json:"replace,omitempty" jsonschema:"When true, replaces the scratchpad instead of appending (default false)"`
}

func appendMeetingNoteTool(ctx context.Context, d Deps, c agents.Caller, in AppendMeetingNoteIn) (any, error) {
	s, err := personChatScope(ctx, d, c, "append_meeting_note")
	if err != nil {
		return nil, err
	}
	svc, err := requireRecordingsCopilot(d)
	if err != nil {
		return nil, err
	}
	id, err := uuid.Parse(strings.TrimSpace(in.RecordingID))
	if err != nil {
		return nil, apperr.Invalid("recording_id", "must be a UUID")
	}
	rec, err := svc.UpsertNotes(ctx, c.Agent.WorkspaceID, s.UserID, id, in.NotesMD, !in.Replace)
	if err != nil {
		return nil, err
	}
	return map[string]any{"recording": rec, "notes_md": rec.NotesMD}, nil
}

// MatchMeetingSpeakersIn inputs for match_meeting_speakers.
type MatchMeetingSpeakersIn struct {
	RecordingID   string                           `json:"recording_id" jsonschema:"Recording UUID whose speaker clusters should be matched"`
	Clusters      []recordings.SpeakerClusterInput `json:"clusters" jsonschema:"Detected acoustic speaker clusters with optional embeddings or explicit names"`
	AttendeeHints []recordings.MeetingAttendee     `json:"attendee_hints,omitempty" jsonschema:"Optional calendar attendee hints for unmatched clusters"`
	Threshold     float64                          `json:"threshold,omitempty" jsonschema:"Optional cosine similarity threshold (default 0.78)"`
}

func matchMeetingSpeakersTool(ctx context.Context, d Deps, c agents.Caller, in MatchMeetingSpeakersIn) (any, error) {
	s, err := personChatScope(ctx, d, c, "match_meeting_speakers")
	if err != nil {
		return nil, err
	}
	svc, err := requireRecordingsCopilot(d)
	if err != nil {
		return nil, err
	}
	id, err := uuid.Parse(strings.TrimSpace(in.RecordingID))
	if err != nil {
		return nil, apperr.Invalid("recording_id", "must be a UUID")
	}
	res, err := svc.MatchSpeakers(ctx, c.Agent.WorkspaceID, s.UserID, id, recordings.MatchSpeakersInput{
		Clusters:      in.Clusters,
		AttendeeHints: in.AttendeeHints,
		Threshold:     in.Threshold,
	})
	if err != nil {
		return nil, err
	}
	return res, nil
}

// ExtractMeetingCommitmentsIn inputs for extract_meeting_commitments.
type ExtractMeetingCommitmentsIn struct {
	RecordingID     string `json:"recording_id" jsonschema:"Recording UUID to scan for commitments and action items"`
	CreateReminders bool   `json:"create_reminders,omitempty" jsonschema:"When true, creates Calendar Reminders for newly extracted action items"`
}

func extractMeetingCommitmentsTool(ctx context.Context, d Deps, c agents.Caller, in ExtractMeetingCommitmentsIn) (any, error) {
	s, err := personChatScope(ctx, d, c, "extract_meeting_commitments")
	if err != nil {
		return nil, err
	}
	svc, err := requireRecordingsCopilot(d)
	if err != nil {
		return nil, err
	}
	id, err := uuid.Parse(strings.TrimSpace(in.RecordingID))
	if err != nil {
		return nil, apperr.Invalid("recording_id", "must be a UUID")
	}
	res, err := svc.ExtractCommitments(ctx, c.Agent.WorkspaceID, s.UserID, id, in.CreateReminders)
	if err != nil {
		return nil, err
	}
	return res, nil
}
