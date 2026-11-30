// Package recordings implements the Bot-Free Local Meeting & Audio Recorder
// backend: recording lifecycle, audio blob storage, transcript segment merging,
// full-text transcript search, and Knowledge Markdown export.
package recordings

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"mime"
	"os"
	"sort"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"
	"github.com/jackc/pgx/v5/pgxpool"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/blob"
	"github.com/liamphmurphy/vesper/server/internal/calendar"
	"github.com/liamphmurphy/vesper/server/internal/semantic"
	"github.com/liamphmurphy/vesper/server/internal/wiki"
)

const (
	SourceMeeting   = "meeting"
	SourceVoiceMemo = "voice_memo"
	SourceSession   = "session"

	StatusRecording    = "recording"
	StatusTranscribing = "transcribing"
	StatusReady        = "ready"
	StatusFailed       = "failed"

	DiarizationNone    = "none"
	DiarizationLive    = "live"
	DiarizationMatched = "matched"
	DiarizationManual  = "manual"

	DefaultMaxAudioBytes int64 = 256 << 20 // 256 MiB
)

var allowedAudioMIME = map[string]string{
	"audio/mp4":   ".m4a",
	"audio/m4a":   ".m4a",
	"audio/wav":   ".wav",
	"audio/x-wav": ".wav",
	"audio/mpeg":  ".mp3",
	"audio/ogg":   ".ogg",
	"audio/webm":  ".webm",
	"audio/aac":   ".aac",
}

// Service manages meeting recordings, their audio blobs, transcripts, and
// Knowledge exports.
type Service struct {
	Pool             *pgxpool.Pool
	Blobs            *blob.Store
	Bucket           string
	Wiki             *wiki.Service
	Semantic         *semantic.Service
	Calendar         *calendar.Service
	OnRecordingReady func(ctx context.Context, rec Recording)
}

// CopilotHint is a persisted Universal Context Fabric citation surfaced during a live meeting.
type CopilotHint struct {
	ID         string    `json:"id"`
	SourceKind string    `json:"source_kind"`
	SourceID   string    `json:"source_id"`
	Title      string    `json:"title"`
	Snippet    string    `json:"snippet"`
	Citation   string    `json:"citation"`
	Score      float64   `json:"score"`
	Query      string    `json:"query,omitempty"`
	CapturedAt time.Time `json:"captured_at"`
	Untrusted  bool      `json:"untrusted,omitempty"`
}

// MeetingAttendee is a calendar or meeting participant bound to a recording.
type MeetingAttendee struct {
	Name   string `json:"name,omitempty"`
	Email  string `json:"email,omitempty"`
	Status string `json:"status,omitempty"`
}

// TranscriptSegment is one timestamped utterance in a recording transcript.
type TranscriptSegment struct {
	ID      string `json:"id"`
	StartMS int64  `json:"start_ms"`
	EndMS   int64  `json:"end_ms"`
	Speaker string `json:"speaker"`
	Text    string `json:"text"`
}

// ActionItem is a follow-up item extracted from or attached to a recording.
type ActionItem struct {
	ID    string `json:"id"`
	Text  string `json:"text"`
	Owner string `json:"owner,omitempty"`
	Done  bool   `json:"done"`
}

// Recording is a stored meeting, voice memo, or session recording.
type Recording struct {
	ID                uuid.UUID           `json:"id"`
	WorkspaceID       uuid.UUID           `json:"workspace_id"`
	UserID            uuid.UUID           `json:"user_id"`
	SpaceID           *uuid.UUID          `json:"space_id,omitempty"`
	Title             string              `json:"title"`
	SourceKind        string              `json:"source_kind"`
	Status            string              `json:"status"`
	DurationMS        int64               `json:"duration_ms"`
	AudioBlobKey      string              `json:"audio_blob_key,omitempty"`
	AudioMime         string              `json:"audio_mime,omitempty"`
	AudioSize         int64               `json:"audio_size"`
	HasSystemAudio    bool                `json:"has_system_audio"`
	TranscriptText    string              `json:"transcript_text"`
	Segments          []TranscriptSegment `json:"segments"`
	SummaryMD         string              `json:"summary_md"`
	ActionItems       []ActionItem        `json:"action_items"`
	NotesMD           string              `json:"notes_md"`
	CopilotContext    []CopilotHint       `json:"copilot_context"`
	Attendees         []MeetingAttendee   `json:"attendees"`
	DiarizationStatus string              `json:"diarization_status"`
	SpeakerMap        map[string]string   `json:"speaker_map"`
	AutoDetected      bool                `json:"auto_detected"`
	KnowledgePagePath string              `json:"knowledge_page_path,omitempty"`
	CalendarEventID   *uuid.UUID          `json:"calendar_event_id,omitempty"`
	StartedAt         time.Time           `json:"started_at"`
	EndedAt           *time.Time          `json:"ended_at,omitempty"`
	CreatedAt         time.Time           `json:"created_at"`
	UpdatedAt         time.Time           `json:"updated_at"`
}

// ListFilter narrows List results.
type ListFilter struct {
	SpaceID    *uuid.UUID
	SourceKind string
	Query      string
	Limit      int
}

// CreateInput holds fields for creating a new recording.
type CreateInput struct {
	Title             string            `json:"title"`
	SourceKind        string            `json:"source_kind"`
	Status            string            `json:"status"`
	SpaceID           *uuid.UUID        `json:"space_id,omitempty"`
	HasSystemAudio    bool              `json:"has_system_audio"`
	CalendarEventID   *uuid.UUID        `json:"calendar_event_id,omitempty"`
	StartedAt         *time.Time        `json:"started_at,omitempty"`
	NotesMD           string            `json:"notes_md,omitempty"`
	Attendees         []MeetingAttendee `json:"attendees,omitempty"`
	AutoDetected      bool              `json:"auto_detected,omitempty"`
	DiarizationStatus string            `json:"diarization_status,omitempty"`
}

// SpeakerRename renames all segments spoken by From to To.
type SpeakerRename struct {
	From string `json:"from"`
	To   string `json:"to"`
}

// UpdateInput holds partial updates for a recording.
type UpdateInput struct {
	Title                *string            `json:"title,omitempty"`
	Status               *string            `json:"status,omitempty"`
	DurationMS           *int64             `json:"duration_ms,omitempty"`
	HasSystemAudio       *bool              `json:"has_system_audio,omitempty"`
	EndedAt              *time.Time         `json:"ended_at,omitempty"`
	SummaryMD            *string            `json:"summary_md,omitempty"`
	NotesMD              *string            `json:"notes_md,omitempty"`
	ActionItems          *[]ActionItem      `json:"action_items,omitempty"`
	Attendees            *[]MeetingAttendee `json:"attendees,omitempty"`
	DiarizationStatus    *string            `json:"diarization_status,omitempty"`
	SpeakerRename        *SpeakerRename     `json:"speaker_rename,omitempty"`
	SpeakerMap           map[string]string  `json:"speaker_map,omitempty"`
	SpaceID              *uuid.UUID         `json:"space_id,omitempty"`
	ClearSpaceID         bool               `json:"clear_space_id,omitempty"`
	CalendarEventID      *uuid.UUID         `json:"calendar_event_id,omitempty"`
	ClearCalendarEventID bool               `json:"clear_calendar_event_id,omitempty"`
}

// SearchHit is one transcript/title/summary search result.
type SearchHit struct {
	RecordingID uuid.UUID          `json:"recording_id"`
	Title       string             `json:"title"`
	StartedAt   time.Time          `json:"started_at"`
	Snippet     string             `json:"snippet"`
	Segment     *TranscriptSegment `json:"segment,omitempty"`
}

const recordingColumns = `
	id, workspace_id, user_id, space_id, title, source_kind, status,
	duration_ms, audio_blob_key, audio_mime, audio_size, has_system_audio,
	transcript_text, segments_json, summary_md, action_items_json,
	knowledge_page_path, calendar_event_id, started_at, ended_at,
	notes_md, copilot_context_json, attendees_json, diarization_status,
	speaker_map_json, auto_detected,
	created_at, updated_at`

func scanRecording(row pgx.Row) (Recording, error) {
	var (
		rec           Recording
		segRaw        []byte
		actionRaw     []byte
		copilotRaw    []byte
		attendeesRaw  []byte
		speakerMapRaw []byte
	)
	err := row.Scan(
		&rec.ID,
		&rec.WorkspaceID,
		&rec.UserID,
		&rec.SpaceID,
		&rec.Title,
		&rec.SourceKind,
		&rec.Status,
		&rec.DurationMS,
		&rec.AudioBlobKey,
		&rec.AudioMime,
		&rec.AudioSize,
		&rec.HasSystemAudio,
		&rec.TranscriptText,
		&segRaw,
		&rec.SummaryMD,
		&actionRaw,
		&rec.KnowledgePagePath,
		&rec.CalendarEventID,
		&rec.StartedAt,
		&rec.EndedAt,
		&rec.NotesMD,
		&copilotRaw,
		&attendeesRaw,
		&rec.DiarizationStatus,
		&speakerMapRaw,
		&rec.AutoDetected,
		&rec.CreatedAt,
		&rec.UpdatedAt,
	)
	if err != nil {
		if errors.Is(err, pgx.ErrNoRows) {
			return Recording{}, apperr.ErrNotFound
		}
		return Recording{}, err
	}
	if len(segRaw) > 0 {
		_ = json.Unmarshal(segRaw, &rec.Segments)
	}
	if rec.Segments == nil {
		rec.Segments = []TranscriptSegment{}
	}
	if len(actionRaw) > 0 {
		_ = json.Unmarshal(actionRaw, &rec.ActionItems)
	}
	if rec.ActionItems == nil {
		rec.ActionItems = []ActionItem{}
	}
	if len(copilotRaw) > 0 {
		_ = json.Unmarshal(copilotRaw, &rec.CopilotContext)
	}
	if rec.CopilotContext == nil {
		rec.CopilotContext = []CopilotHint{}
	}
	if len(attendeesRaw) > 0 {
		_ = json.Unmarshal(attendeesRaw, &rec.Attendees)
	}
	if rec.Attendees == nil {
		rec.Attendees = []MeetingAttendee{}
	}
	if len(speakerMapRaw) > 0 {
		_ = json.Unmarshal(speakerMapRaw, &rec.SpeakerMap)
	}
	if rec.SpeakerMap == nil {
		rec.SpeakerMap = map[string]string{}
	}
	if rec.DiarizationStatus == "" {
		rec.DiarizationStatus = DiarizationNone
	}
	return rec, nil
}

func validDiarizationStatus(st string) bool {
	switch st {
	case DiarizationNone, DiarizationLive, DiarizationMatched, DiarizationManual:
		return true
	default:
		return false
	}
}

func normalizeAttendees(in []MeetingAttendee) []MeetingAttendee {
	out := make([]MeetingAttendee, 0, len(in))
	seen := map[string]bool{}
	for _, a := range in {
		name := strings.TrimSpace(a.Name)
		email := strings.TrimSpace(a.Email)
		status := strings.TrimSpace(a.Status)
		if name == "" && email == "" {
			continue
		}
		key := strings.ToLower(email)
		if key == "" {
			key = strings.ToLower(name)
		}
		if seen[key] {
			continue
		}
		seen[key] = true
		out = append(out, MeetingAttendee{
			Name:   name,
			Email:  email,
			Status: status,
		})
	}
	return out
}

func validSourceKind(kind string) bool {
	switch kind {
	case SourceMeeting, SourceVoiceMemo, SourceSession:
		return true
	default:
		return false
	}
}

func validStatus(st string) bool {
	switch st {
	case StatusRecording, StatusTranscribing, StatusReady, StatusFailed:
		return true
	default:
		return false
	}
}

// List returns recordings for the given workspace and user matching filter.
func (s *Service) List(ctx context.Context, ws, user uuid.UUID, filter ListFilter) ([]Recording, error) {
	limit := filter.Limit
	if limit <= 0 {
		limit = 50
	}
	if limit > 200 {
		limit = 200
	}
	if filter.SourceKind != "" && !validSourceKind(filter.SourceKind) {
		return nil, apperr.Invalid("source_kind", "must be meeting, voice_memo, or session")
	}

	where := []string{"workspace_id = $1", "user_id = $2"}
	args := []any{ws, user}
	nextArg := func(v any) string {
		args = append(args, v)
		return fmt.Sprintf("$%d", len(args))
	}

	if filter.SpaceID != nil {
		where = append(where, "space_id = "+nextArg(*filter.SpaceID))
	}
	if filter.SourceKind != "" {
		where = append(where, "source_kind = "+nextArg(filter.SourceKind))
	}
	if q := strings.TrimSpace(filter.Query); q != "" {
		pFTS := nextArg(q)
		pLike := nextArg("%" + escapeLike(q) + "%")
		where = append(where, fmt.Sprintf(
			`(to_tsvector('english', title || ' ' || transcript_text || ' ' || summary_md) @@ websearch_to_tsquery('english', %s) OR title ILIKE %s ESCAPE '\' OR transcript_text ILIKE %s ESCAPE '\' OR summary_md ILIKE %s ESCAPE '\')`,
			pFTS, pLike, pLike, pLike,
		))
	}

	pLimit := nextArg(limit)
	query := fmt.Sprintf(
		"SELECT %s FROM meeting_recordings WHERE %s ORDER BY started_at DESC, created_at DESC LIMIT %s",
		recordingColumns,
		strings.Join(where, " AND "),
		pLimit,
	)

	rows, err := s.Pool.Query(ctx, query, args...)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	out := []Recording{}
	for rows.Next() {
		rec, err := scanRecording(rows)
		if err != nil {
			return nil, err
		}
		out = append(out, rec)
	}
	return out, rows.Err()
}

// Create inserts a new recording row.
func (s *Service) Create(ctx context.Context, ws, user uuid.UUID, in CreateInput) (Recording, error) {
	title := strings.TrimSpace(in.Title)
	if title == "" {
		title = "Untitled Recording"
	}
	sourceKind := strings.TrimSpace(in.SourceKind)
	if sourceKind == "" {
		sourceKind = SourceMeeting
	}
	if !validSourceKind(sourceKind) {
		return Recording{}, apperr.Invalid("source_kind", "must be meeting, voice_memo, or session")
	}
	status := strings.TrimSpace(in.Status)
	if status == "" {
		status = StatusRecording
	}
	if !validStatus(status) {
		return Recording{}, apperr.Invalid("status", "must be recording, transcribing, ready, or failed")
	}
	startedAt := time.Now().UTC()
	if in.StartedAt != nil && !in.StartedAt.IsZero() {
		startedAt = in.StartedAt.UTC()
	}
	diarizationStatus := strings.TrimSpace(in.DiarizationStatus)
	if diarizationStatus == "" {
		diarizationStatus = DiarizationNone
	}
	if !validDiarizationStatus(diarizationStatus) {
		return Recording{}, apperr.Invalid("diarization_status", "must be none, live, matched, or manual")
	}
	attendeesJSON, err := json.Marshal(normalizeAttendees(in.Attendees))
	if err != nil {
		return Recording{}, err
	}

	row := s.Pool.QueryRow(ctx, `
		INSERT INTO meeting_recordings (
			workspace_id, user_id, space_id, title, source_kind, status,
			has_system_audio, calendar_event_id, started_at,
			notes_md, attendees_json, diarization_status, auto_detected
		) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
		RETURNING `+recordingColumns,
		ws, user, in.SpaceID, title, sourceKind, status,
		in.HasSystemAudio, in.CalendarEventID, startedAt,
		in.NotesMD, attendeesJSON, diarizationStatus, in.AutoDetected,
	)
	return scanRecording(row)
}

// Get fetches a single recording owned by (ws, user).
func (s *Service) Get(ctx context.Context, ws, user, id uuid.UUID) (Recording, error) {
	row := s.Pool.QueryRow(ctx,
		"SELECT "+recordingColumns+" FROM meeting_recordings WHERE id = $1 AND workspace_id = $2 AND user_id = $3",
		id, ws, user,
	)
	return scanRecording(row)
}

// Update applies partial updates to a recording, including optional speaker
// renames (which deterministically rebuild transcript_text).
func (s *Service) Update(ctx context.Context, ws, user, id uuid.UUID, in UpdateInput) (Recording, error) {
	var updated Recording
	var prevStatus string
	err := pgx.BeginFunc(ctx, s.Pool, func(tx pgx.Tx) error {
		cur, err := scanRecording(tx.QueryRow(ctx,
			"SELECT "+recordingColumns+" FROM meeting_recordings WHERE id = $1 AND workspace_id = $2 AND user_id = $3 FOR UPDATE",
			id, ws, user,
		))
		if err != nil {
			return err
		}
		prevStatus = cur.Status

		if in.Title != nil {
			t := strings.TrimSpace(*in.Title)
			if t == "" {
				return apperr.Invalid("title", "cannot be empty")
			}
			cur.Title = t
		}
		if in.Status != nil {
			st := strings.TrimSpace(*in.Status)
			if !validStatus(st) {
				return apperr.Invalid("status", "must be recording, transcribing, ready, or failed")
			}
			cur.Status = st
		}
		if in.DurationMS != nil {
			if *in.DurationMS < 0 {
				return apperr.Invalid("duration_ms", "cannot be negative")
			}
			cur.DurationMS = *in.DurationMS
		}
		if in.HasSystemAudio != nil {
			cur.HasSystemAudio = *in.HasSystemAudio
		}
		if in.EndedAt != nil {
			t := in.EndedAt.UTC()
			cur.EndedAt = &t
		}
		if in.SummaryMD != nil {
			cur.SummaryMD = *in.SummaryMD
		}
		if in.NotesMD != nil {
			cur.NotesMD = *in.NotesMD
		}
		if in.Attendees != nil {
			cur.Attendees = normalizeAttendees(*in.Attendees)
		}
		if in.DiarizationStatus != nil {
			ds := strings.TrimSpace(*in.DiarizationStatus)
			if !validDiarizationStatus(ds) {
				return apperr.Invalid("diarization_status", "must be none, live, matched, or manual")
			}
			cur.DiarizationStatus = ds
		}
		if in.ActionItems != nil {
			items := make([]ActionItem, 0, len(*in.ActionItems))
			for _, it := range *in.ActionItems {
				text := strings.TrimSpace(it.Text)
				if text == "" {
					continue
				}
				itemID := strings.TrimSpace(it.ID)
				if itemID == "" {
					itemID = uuid.NewString()
				}
				items = append(items, ActionItem{
					ID:    itemID,
					Text:  text,
					Owner: strings.TrimSpace(it.Owner),
					Done:  it.Done,
				})
			}
			cur.ActionItems = items
		}

		renames := map[string]string{}
		if in.SpeakerRename != nil {
			from := strings.TrimSpace(in.SpeakerRename.From)
			to := strings.TrimSpace(in.SpeakerRename.To)
			if from == "" || to == "" {
				return apperr.Invalid("speaker_rename", "from and to are required")
			}
			renames[from] = to
		}
		for from, to := range in.SpeakerMap {
			f := strings.TrimSpace(from)
			t := strings.TrimSpace(to)
			if f != "" && t != "" {
				renames[f] = t
			}
		}
		if len(renames) > 0 {
			if cur.SpeakerMap == nil {
				cur.SpeakerMap = map[string]string{}
			}
			for f, t := range renames {
				cur.SpeakerMap[f] = t
			}
			changed := false
			for i := range cur.Segments {
				if next, ok := renames[strings.TrimSpace(cur.Segments[i].Speaker)]; ok {
					cur.Segments[i].Speaker = next
					changed = true
				}
			}
			if changed {
				cur.TranscriptText = FormatTranscript(cur.Segments)
			}
		} else if in.SpeakerMap != nil && in.SpeakerRename == nil {
			cur.SpeakerMap = map[string]string{}
		}

		if in.ClearSpaceID {
			cur.SpaceID = nil
		} else if in.SpaceID != nil {
			idCopy := *in.SpaceID
			cur.SpaceID = &idCopy
		}
		if in.ClearCalendarEventID {
			cur.CalendarEventID = nil
		} else if in.CalendarEventID != nil {
			idCopy := *in.CalendarEventID
			cur.CalendarEventID = &idCopy
		}

		segJSON, err := json.Marshal(cur.Segments)
		if err != nil {
			return err
		}
		actionJSON, err := json.Marshal(cur.ActionItems)
		if err != nil {
			return err
		}
		attendeesJSON, err := json.Marshal(cur.Attendees)
		if err != nil {
			return err
		}
		speakerMapJSON, err := json.Marshal(cur.SpeakerMap)
		if err != nil {
			return err
		}

		updated, err = scanRecording(tx.QueryRow(ctx, `
			UPDATE meeting_recordings
			SET title = $4,
			    status = $5,
			    duration_ms = $6,
			    has_system_audio = $7,
			    ended_at = $8,
			    summary_md = $9,
			    action_items_json = $10,
			    segments_json = $11,
			    transcript_text = $12,
			    space_id = $13,
			    calendar_event_id = $14,
			    notes_md = $15,
			    attendees_json = $16,
			    diarization_status = $17,
			    speaker_map_json = $18,
			    updated_at = now()
			WHERE id = $1 AND workspace_id = $2 AND user_id = $3
			RETURNING `+recordingColumns,
			id, ws, user,
			cur.Title, cur.Status, cur.DurationMS, cur.HasSystemAudio,
			cur.EndedAt, cur.SummaryMD, actionJSON, segJSON, cur.TranscriptText,
			cur.SpaceID, cur.CalendarEventID,
			cur.NotesMD, attendeesJSON, cur.DiarizationStatus, speakerMapJSON,
		))
		return err
	})
	if err == nil && prevStatus != StatusReady && updated.Status == StatusReady && s.OnRecordingReady != nil {
		recCopy := updated
		go s.OnRecordingReady(context.WithoutCancel(ctx), recCopy)
	}
	return updated, err
}

// Delete removes a recording and best-effort deletes its audio blob.
func (s *Service) Delete(ctx context.Context, ws, user, id uuid.UUID) error {
	var blobKey string
	err := s.Pool.QueryRow(ctx,
		"DELETE FROM meeting_recordings WHERE id = $1 AND workspace_id = $2 AND user_id = $3 RETURNING audio_blob_key",
		id, ws, user,
	).Scan(&blobKey)
	if err != nil {
		if errors.Is(err, pgx.ErrNoRows) {
			return apperr.ErrNotFound
		}
		return err
	}
	if blobKey != "" && s.Blobs != nil && s.Bucket != "" {
		_ = s.Blobs.Delete(ctx, s.Bucket, blobKey)
	}
	return nil
}

// AppendSegments merges (or replaces) transcript segments, sorts them
// deterministically by start_ms, rebuilds transcript_text with [MM:SS] Speaker: text
// lines, and advances duration_ms if any segment extends past it.
func (s *Service) AppendSegments(ctx context.Context, ws, user, id uuid.UUID, segments []TranscriptSegment, replace bool) (Recording, error) {
	var updated Recording
	err := pgx.BeginFunc(ctx, s.Pool, func(tx pgx.Tx) error {
		cur, err := scanRecording(tx.QueryRow(ctx,
			"SELECT "+recordingColumns+" FROM meeting_recordings WHERE id = $1 AND workspace_id = $2 AND user_id = $3 FOR UPDATE",
			id, ws, user,
		))
		if err != nil {
			return err
		}

		merged := []TranscriptSegment{}
		indexByID := map[string]int{}
		if !replace {
			for _, seg := range cur.Segments {
				merged = append(merged, seg)
				if seg.ID != "" {
					indexByID[seg.ID] = len(merged) - 1
				}
			}
		}

		for _, raw := range segments {
			text := strings.TrimSpace(raw.Text)
			if text == "" {
				continue
			}
			segID := strings.TrimSpace(raw.ID)
			if segID == "" {
				segID = uuid.NewString()
			}
			startMS := raw.StartMS
			if startMS < 0 {
				startMS = 0
			}
			endMS := raw.EndMS
			if endMS < startMS {
				endMS = startMS
			}
			speaker := strings.TrimSpace(raw.Speaker)
			if speaker == "" {
				speaker = "Speaker"
			}
			norm := TranscriptSegment{
				ID:      segID,
				StartMS: startMS,
				EndMS:   endMS,
				Speaker: speaker,
				Text:    text,
			}
			if idx, exists := indexByID[norm.ID]; exists {
				merged[idx] = norm
			} else {
				indexByID[norm.ID] = len(merged)
				merged = append(merged, norm)
			}
		}

		sort.SliceStable(merged, func(i, j int) bool {
			if merged[i].StartMS != merged[j].StartMS {
				return merged[i].StartMS < merged[j].StartMS
			}
			if merged[i].EndMS != merged[j].EndMS {
				return merged[i].EndMS < merged[j].EndMS
			}
			return merged[i].ID < merged[j].ID
		})

		durationMS := cur.DurationMS
		for _, seg := range merged {
			if seg.EndMS > durationMS {
				durationMS = seg.EndMS
			}
			if seg.StartMS > durationMS {
				durationMS = seg.StartMS
			}
		}

		transcript := FormatTranscript(merged)
		segJSON, err := json.Marshal(merged)
		if err != nil {
			return err
		}

		updated, err = scanRecording(tx.QueryRow(ctx, `
			UPDATE meeting_recordings
			SET segments_json = $4,
			    transcript_text = $5,
			    duration_ms = $6,
			    updated_at = now()
			WHERE id = $1 AND workspace_id = $2 AND user_id = $3
			RETURNING `+recordingColumns,
			id, ws, user, segJSON, transcript, durationMS,
		))
		return err
	})
	return updated, err
}

// FormatTimestamp formats milliseconds as MM:SS.
func FormatTimestamp(ms int64) string {
	if ms < 0 {
		ms = 0
	}
	totalSec := ms / 1000
	mins := totalSec / 60
	secs := totalSec % 60
	return fmt.Sprintf("%02d:%02d", mins, secs)
}

// FormatTranscript renders segments into deterministic "[MM:SS] Speaker: text" lines.
func FormatTranscript(segments []TranscriptSegment) string {
	if len(segments) == 0 {
		return ""
	}
	var b strings.Builder
	for i, seg := range segments {
		if i > 0 {
			b.WriteByte('\n')
		}
		speaker := strings.TrimSpace(seg.Speaker)
		if speaker == "" {
			speaker = "Speaker"
		}
		fmt.Fprintf(&b, "[%s] %s: %s", FormatTimestamp(seg.StartMS), speaker, strings.TrimSpace(seg.Text))
	}
	return b.String()
}

// NormalizeAudioMIME strips parameters and validates the audio MIME type,
// returning the normalized MIME and canonical file extension.
func NormalizeAudioMIME(raw string) (string, string, error) {
	trimmed := strings.TrimSpace(raw)
	if trimmed == "" {
		return "", "", apperr.Invalid("content_type", "audio content type is required")
	}
	mediaType, _, err := mime.ParseMediaType(trimmed)
	if err != nil {
		// Fall back to stripping anything after ';'.
		mediaType = strings.TrimSpace(strings.Split(trimmed, ";")[0])
	}
	mediaType = strings.ToLower(mediaType)
	ext, ok := allowedAudioMIME[mediaType]
	if !ok {
		return "", "", apperr.Invalid("content_type", "unsupported audio MIME type %q", raw)
	}
	return mediaType, ext, nil
}

// PutAudio validates the MIME type, streams up to maxBytes into the blob store
// under key recordings/<ws>/<id><ext>, and updates the recording's audio fields.
func (s *Service) PutAudio(ctx context.Context, ws, user, id uuid.UUID, rawMime string, r io.Reader, maxBytes int64) (Recording, error) {
	if s.Blobs == nil || s.Bucket == "" {
		return Recording{}, errors.New("blob store not configured")
	}
	if maxBytes <= 0 {
		maxBytes = DefaultMaxAudioBytes
	}
	normMime, ext, err := NormalizeAudioMIME(rawMime)
	if err != nil {
		return Recording{}, err
	}

	cur, err := s.Get(ctx, ws, user, id)
	if err != nil {
		return Recording{}, err
	}

	tmp, err := os.CreateTemp("", "vesper-recording-*")
	if err != nil {
		return Recording{}, fmt.Errorf("create temp audio file: %w", err)
	}
	tmpPath := tmp.Name()
	defer func() {
		_ = tmp.Close()
		_ = os.Remove(tmpPath)
	}()

	n, err := io.Copy(tmp, io.LimitReader(r, maxBytes+1))
	if err != nil {
		return Recording{}, fmt.Errorf("read audio stream: %w", err)
	}
	if n == 0 {
		return Recording{}, apperr.Invalid("audio", "audio upload is empty")
	}
	if n > maxBytes {
		return Recording{}, apperr.Invalid("audio", "audio exceeds maximum size of %d bytes", maxBytes)
	}
	if _, err := tmp.Seek(0, io.SeekStart); err != nil {
		return Recording{}, fmt.Errorf("rewind temp audio file: %w", err)
	}

	key := fmt.Sprintf("recordings/%s/%s%s", ws.String(), id.String(), ext)
	if err := s.Blobs.Put(ctx, s.Bucket, key, tmp, n, normMime); err != nil {
		return Recording{}, fmt.Errorf("store audio blob: %w", err)
	}

	updated, err := scanRecording(s.Pool.QueryRow(ctx, `
		UPDATE meeting_recordings
		SET audio_blob_key = $4,
		    audio_mime = $5,
		    audio_size = $6,
		    updated_at = now()
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3
		RETURNING `+recordingColumns,
		id, ws, user, key, normMime, n,
	))
	if err != nil {
		return Recording{}, err
	}
	if cur.AudioBlobKey != "" && cur.AudioBlobKey != key {
		_ = s.Blobs.Delete(ctx, s.Bucket, cur.AudioBlobKey)
	}
	return updated, nil
}

// OpenAudio opens a recording's stored audio blob for streaming.
func (s *Service) OpenAudio(ctx context.Context, ws, user, id uuid.UUID) (io.ReadCloser, string, int64, error) {
	if s.Blobs == nil || s.Bucket == "" {
		return nil, "", 0, errors.New("blob store not configured")
	}
	rec, err := s.Get(ctx, ws, user, id)
	if err != nil {
		return nil, "", 0, err
	}
	if rec.AudioBlobKey == "" {
		return nil, "", 0, apperr.ErrNotFound
	}
	obj, err := s.Blobs.Get(ctx, s.Bucket, rec.AudioBlobKey)
	if err != nil {
		if errors.Is(err, blob.ErrNotFound) {
			return nil, "", 0, apperr.ErrNotFound
		}
		return nil, "", 0, err
	}
	contentType := rec.AudioMime
	if contentType == "" {
		contentType = obj.ContentType
	}
	size := obj.ContentLength
	if size <= 0 {
		size = rec.AudioSize
	}
	return obj.Body, contentType, size, nil
}

// SearchTranscripts searches recordings across title, transcript_text, and
// summary_md, returning matching snippets and the best matching speaker segment.
func (s *Service) SearchTranscripts(ctx context.Context, ws, user uuid.UUID, query string, limit int) ([]SearchHit, error) {
	q := strings.TrimSpace(query)
	if q == "" {
		return []SearchHit{}, nil
	}
	if limit <= 0 {
		limit = 20
	}
	if limit > 100 {
		limit = 100
	}
	like := "%" + escapeLike(q) + "%"

	rows, err := s.Pool.Query(ctx, `
		SELECT `+recordingColumns+`
		FROM meeting_recordings
		WHERE workspace_id = $1
		  AND user_id = $2
		  AND (
			to_tsvector('english', title || ' ' || transcript_text || ' ' || summary_md) @@ websearch_to_tsquery('english', $3)
			OR title ILIKE $4 ESCAPE '\'
			OR transcript_text ILIKE $4 ESCAPE '\'
			OR summary_md ILIKE $4 ESCAPE '\'
		  )
		ORDER BY ts_rank(to_tsvector('english', title || ' ' || transcript_text || ' ' || summary_md), websearch_to_tsquery('english', $3)) DESC,
		         started_at DESC
		LIMIT $5`,
		ws, user, q, like, limit,
	)
	if err != nil {
		return nil, err
	}
	defer rows.Close()

	hits := []SearchHit{}
	for rows.Next() {
		rec, err := scanRecording(rows)
		if err != nil {
			return nil, err
		}
		seg, snippet := extractMatchSnippet(rec, q)
		hits = append(hits, SearchHit{
			RecordingID: rec.ID,
			Title:       rec.Title,
			StartedAt:   rec.StartedAt,
			Snippet:     snippet,
			Segment:     seg,
		})
	}
	return hits, rows.Err()
}

func extractMatchSnippet(rec Recording, query string) (*TranscriptSegment, string) {
	qLower := strings.ToLower(strings.TrimSpace(query))
	terms := strings.Fields(qLower)

	// 1. Try exact phrase match in a segment first.
	for i := range rec.Segments {
		seg := rec.Segments[i]
		combined := strings.ToLower(seg.Speaker + ": " + seg.Text)
		if strings.Contains(combined, qLower) {
			segCopy := seg
			return &segCopy, buildSnippet(fmt.Sprintf("[%s] %s: %s", FormatTimestamp(seg.StartMS), seg.Speaker, seg.Text), qLower)
		}
	}
	// 2. Try best term-overlap segment match.
	bestIdx := -1
	bestScore := 0
	for i := range rec.Segments {
		seg := rec.Segments[i]
		combined := strings.ToLower(seg.Speaker + " " + seg.Text)
		score := 0
		for _, term := range terms {
			if strings.Contains(combined, term) {
				score++
			}
		}
		if score > bestScore {
			bestScore = score
			bestIdx = i
		}
	}
	if bestIdx >= 0 {
		segCopy := rec.Segments[bestIdx]
		needle := qLower
		if !strings.Contains(strings.ToLower(segCopy.Text), needle) && len(terms) > 0 {
			for _, term := range terms {
				if strings.Contains(strings.ToLower(segCopy.Text), term) {
					needle = term
					break
				}
			}
		}
		return &segCopy, buildSnippet(fmt.Sprintf("[%s] %s: %s", FormatTimestamp(segCopy.StartMS), segCopy.Speaker, segCopy.Text), needle)
	}
	// 3. Fall back to summary, transcript_text, or title.
	if rec.SummaryMD != "" && containsAnyTerm(rec.SummaryMD, qLower, terms) {
		return nil, buildSnippet(rec.SummaryMD, firstMatchingTerm(rec.SummaryMD, qLower, terms))
	}
	if rec.TranscriptText != "" && containsAnyTerm(rec.TranscriptText, qLower, terms) {
		return nil, buildSnippet(rec.TranscriptText, firstMatchingTerm(rec.TranscriptText, qLower, terms))
	}
	return nil, rec.Title
}

func containsAnyTerm(text, phrase string, terms []string) bool {
	lower := strings.ToLower(text)
	if strings.Contains(lower, phrase) {
		return true
	}
	for _, t := range terms {
		if strings.Contains(lower, t) {
			return true
		}
	}
	return false
}

func firstMatchingTerm(text, phrase string, terms []string) string {
	lower := strings.ToLower(text)
	if strings.Contains(lower, phrase) {
		return phrase
	}
	for _, t := range terms {
		if strings.Contains(lower, t) {
			return t
		}
	}
	return phrase
}

func buildSnippet(text, needle string) string {
	const maxLen = 200
	clean := strings.Join(strings.Fields(text), " ")
	if len(clean) <= maxLen {
		return clean
	}
	lower := strings.ToLower(clean)
	idx := strings.Index(lower, strings.ToLower(needle))
	if idx < 0 {
		return clean[:maxLen-1] + "…"
	}
	start := idx - 60
	if start < 0 {
		start = 0
	}
	end := start + maxLen
	if end > len(clean) {
		end = len(clean)
		start = max(0, end-maxLen)
	}
	prefix := ""
	suffix := ""
	if start > 0 {
		prefix = "…"
	}
	if end < len(clean) {
		suffix = "…"
	}
	return prefix + strings.TrimSpace(clean[start:end]) + suffix
}

func escapeLike(s string) string {
	s = strings.ReplaceAll(s, `\`, `\\`)
	s = strings.ReplaceAll(s, `%`, `\%`)
	s = strings.ReplaceAll(s, `_`, `\_`)
	return s
}

func uniqueSpeakers(segments []TranscriptSegment) []string {
	seen := map[string]struct{}{}
	out := []string{}
	for _, seg := range segments {
		sp := strings.TrimSpace(seg.Speaker)
		if sp == "" {
			continue
		}
		if _, ok := seen[sp]; ok {
			continue
		}
		seen[sp] = struct{}{}
		out = append(out, sp)
	}
	return out
}

func formatDurationHuman(ms int64) string {
	if ms < 0 {
		ms = 0
	}
	totalSec := ms / 1000
	h := totalSec / 3600
	m := (totalSec % 3600) / 60
	s := totalSec % 60
	if h > 0 {
		return fmt.Sprintf("%dh %02dm %02ds", h, m, s)
	}
	return fmt.Sprintf("%dm %02ds", m, s)
}

func yamlQuote(s string) string {
	b, _ := json.Marshal(s)
	return string(b)
}

// FormatMarkdown renders a Recording into a clean Knowledge Markdown document
// with YAML frontmatter, Summary, Action Items, and Timestamped Transcript.
func FormatMarkdown(rec Recording) string {
	speakers := uniqueSpeakers(rec.Segments)
	var b strings.Builder

	b.WriteString("---\n")
	fmt.Fprintf(&b, "title: %s\n", yamlQuote(rec.Title))
	fmt.Fprintf(&b, "date: %s\n", rec.StartedAt.UTC().Format("2006-01-02"))
	fmt.Fprintf(&b, "started_at: %s\n", rec.StartedAt.UTC().Format(time.RFC3339))
	fmt.Fprintf(&b, "duration: %s\n", yamlQuote(formatDurationHuman(rec.DurationMS)))
	fmt.Fprintf(&b, "source: %s\n", rec.SourceKind)
	if len(speakers) > 0 {
		b.WriteString("speakers:\n")
		for _, sp := range speakers {
			fmt.Fprintf(&b, "  - %s\n", yamlQuote(sp))
		}
	} else {
		b.WriteString("speakers: []\n")
	}
	fmt.Fprintf(&b, "recording_id: %s\n", rec.ID.String())
	b.WriteString("---\n\n")

	fmt.Fprintf(&b, "# %s\n", rec.Title)

	if summary := strings.TrimSpace(rec.SummaryMD); summary != "" {
		b.WriteString("\n## Summary\n\n")
		b.WriteString(summary)
		b.WriteByte('\n')
	}

	if len(rec.ActionItems) > 0 {
		b.WriteString("\n## Action Items\n\n")
		for _, item := range rec.ActionItems {
			box := "[ ]"
			if item.Done {
				box = "[x]"
			}
			line := fmt.Sprintf("- %s %s", box, strings.TrimSpace(item.Text))
			if owner := strings.TrimSpace(item.Owner); owner != "" {
				line += fmt.Sprintf(" — *%s*", owner)
			}
			b.WriteString(line)
			b.WriteByte('\n')
		}
	}

	b.WriteString("\n## Transcript\n\n")
	if len(rec.Segments) > 0 {
		for _, seg := range rec.Segments {
			speaker := strings.TrimSpace(seg.Speaker)
			if speaker == "" {
				speaker = "Speaker"
			}
			fmt.Fprintf(&b, "- **[%s] %s:** %s\n", FormatTimestamp(seg.StartMS), speaker, strings.TrimSpace(seg.Text))
		}
	} else if txt := strings.TrimSpace(rec.TranscriptText); txt != "" {
		b.WriteString(txt)
		b.WriteByte('\n')
	} else {
		b.WriteString("_No transcript captured yet._\n")
	}

	return b.String()
}

func sanitizeNoteSegment(s string) string {
	replacer := strings.NewReplacer(
		"[", "",
		"]", "",
		"#", "",
		"|", "-",
		"^", "",
		"/", "-",
		"\\", "-",
	)
	clean := strings.Join(strings.Fields(replacer.Replace(s)), " ")
	if clean == "" || clean == "." || clean == ".." {
		return "Recording"
	}
	if len(clean) > 120 {
		clean = strings.TrimSpace(clean[:120])
	}
	return clean
}

// ExportToKnowledge writes or updates a Knowledge page via s.Wiki and stores
// knowledge_page_path on the recording.
func (s *Service) ExportToKnowledge(ctx context.Context, ws, user, id uuid.UUID, folder string) (Recording, wiki.Result, error) {
	if s.Wiki == nil {
		return Recording{}, wiki.Result{}, errors.New("wiki service not configured")
	}
	rec, err := s.Get(ctx, ws, user, id)
	if err != nil {
		return Recording{}, wiki.Result{}, err
	}

	cleanFolder := strings.Trim(strings.TrimSpace(folder), "/")
	path := rec.KnowledgePagePath
	if path == "" || cleanFolder != "" {
		if cleanFolder == "" {
			cleanFolder = "Meetings"
		}
		datePrefix := rec.StartedAt.UTC().Format("2006-01-02")
		pageName := fmt.Sprintf("%s %s", datePrefix, sanitizeNoteSegment(rec.Title))
		path = cleanFolder + "/" + pageName
	}

	md := FormatMarkdown(rec)
	title := rec.Title
	res, err := s.Wiki.SaveAsUser(ctx, ws, user, wiki.Save{
		Path:  path,
		Title: &title,
		Body:  md,
		Mode:  wiki.ModeReplace,
		Note:  "Exported from meeting recording",
	})
	if err != nil {
		return Recording{}, wiki.Result{}, err
	}

	savedPath := path
	if res.Note.Path != nil && *res.Note.Path != "" {
		savedPath = *res.Note.Path
	}

	updated, err := scanRecording(s.Pool.QueryRow(ctx, `
		UPDATE meeting_recordings
		SET knowledge_page_path = $4,
		    updated_at = now()
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3
		RETURNING `+recordingColumns,
		id, ws, user, savedPath,
	))
	if err != nil {
		return Recording{}, wiki.Result{}, err
	}
	return updated, res, nil
}
