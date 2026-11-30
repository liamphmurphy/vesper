package recordings

import (
	"cmp"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"regexp"
	"slices"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/calendar"
	"github.com/liamphmurphy/vesper/server/internal/semantic"
	"github.com/liamphmurphy/vesper/server/internal/wiki"
)

const (
	maxPersistedCopilotHints = 24
	defaultCopilotLimit      = 6
	maxCopilotLimit          = 20
)

// LiveCopilotResult returns freshly surfaced and persisted Context Fabric hints for a live meeting.
type LiveCopilotResult struct {
	RecordingID uuid.UUID     `json:"recording_id"`
	Query       string        `json:"query"`
	FreshHints  []CopilotHint `json:"fresh_hints"`
	Hints       []CopilotHint `json:"hints"`
	CapturedAt  time.Time     `json:"captured_at"`
}

// FuseExportResult returns the fused Knowledge page export and any synced reminders.
type FuseExportResult struct {
	Recording        Recording           `json:"recording"`
	PageID           uuid.UUID           `json:"page_id"`
	Path             string              `json:"path"`
	Created          bool                `json:"created"`
	RemindersCreated []calendar.Reminder `json:"reminders_created"`
}

// ExtractCommitmentsResult returns deterministically extracted action items and optional reminders.
type ExtractCommitmentsResult struct {
	Recording        Recording           `json:"recording"`
	Extracted        []ActionItem        `json:"extracted"`
	AddedCount       int                 `json:"added_count"`
	RemindersCreated []calendar.Reminder `json:"reminders_created"`
}

// UpsertNotes replaces or appends to a recording's private Granola-style scratchpad notes_md.
func (s *Service) UpsertNotes(ctx context.Context, ws, user, recordingID uuid.UUID, notesMD string, appendMode bool) (Recording, error) {
	var updated Recording
	err := pgx.BeginFunc(ctx, s.Pool, func(tx pgx.Tx) error {
		cur, err := scanRecording(tx.QueryRow(ctx,
			"SELECT "+recordingColumns+" FROM meeting_recordings WHERE id = $1 AND workspace_id = $2 AND user_id = $3 FOR UPDATE",
			recordingID, ws, user,
		))
		if err != nil {
			return err
		}

		next := notesMD
		if appendMode {
			existing := strings.TrimRight(cur.NotesMD, "\n")
			addition := strings.TrimLeft(notesMD, "\n")
			switch {
			case strings.TrimSpace(existing) == "":
				next = addition
			case strings.TrimSpace(addition) == "":
				next = cur.NotesMD
			default:
				next = existing + "\n\n" + addition
			}
		}

		updated, err = scanRecording(tx.QueryRow(ctx, `
			UPDATE meeting_recordings
			SET notes_md = $4,
			    updated_at = now()
			WHERE id = $1 AND workspace_id = $2 AND user_id = $3
			RETURNING `+recordingColumns,
			recordingID, ws, user, next,
		))
		return err
	})
	return updated, err
}

// LiveCopilotContext queries the Universal Context Fabric plus lightweight SQL lookups on
// recent recordings and calendar events, deduplicates against existing hints, persists up to
// 24 most relevant hints in copilot_context_json, and returns both fresh and persisted hints.
func (s *Service) LiveCopilotContext(ctx context.Context, ws, user, recordingID uuid.UUID, query, recentTranscript string, limit int) (LiveCopilotResult, error) {
	if limit <= 0 {
		limit = defaultCopilotLimit
	}
	if limit > maxCopilotLimit {
		limit = maxCopilotLimit
	}

	rec, err := s.Get(ctx, ws, user, recordingID)
	if err != nil {
		return LiveCopilotResult{}, err
	}

	effectiveQuery := buildCopilotQuery(rec, query, recentTranscript)
	now := time.Now().UTC()
	candidates := make([]CopilotHint, 0, limit*3)

	// 1. Universal Context Fabric search (respects user privacy settings; marks mail hits untrusted).
	if s.Semantic != nil && effectiveQuery != "" {
		matches, searchErr := s.Semantic.SearchWorkspace(ctx, semantic.WorkspaceSearchQuery{
			WorkspaceID:     ws,
			UserID:          user,
			SpaceID:         rec.SpaceID,
			Query:           effectiveQuery,
			IncludeAgent:    true,
			RespectSettings: true,
			Limit:           limit * 2,
		})
		if searchErr == nil {
			for _, m := range matches {
				if m.Kind == semantic.KindRecording && m.ID == rec.ID {
					continue
				}
				candidates = append(candidates, CopilotHint{
					ID:         uuid.NewString(),
					SourceKind: m.Kind,
					SourceID:   m.ID.String(),
					Title:      strings.TrimSpace(m.Title),
					Snippet:    clipText(strings.TrimSpace(m.Snippet), 260),
					Citation:   formatSemanticCitation(m),
					Score:      m.Score,
					Query:      effectiveQuery,
					CapturedAt: now,
					Untrusted:  m.Kind == semantic.KindMail,
				})
			}
		}
	}

	// 2. Linked calendar event details/notes when rec.CalendarEventID is set.
	if rec.CalendarEventID != nil {
		if calHint, ok := s.lookupLinkedCalendarHint(ctx, ws, user, *rec.CalendarEventID, effectiveQuery, now); ok {
			candidates = append(candidates, calHint)
		}
	}

	// 3. Lightweight SQL lookups on recent meeting_recordings and calendar_events.
	if effectiveQuery != "" {
		recHints := s.lookupRecentRecordingHints(ctx, ws, user, rec.ID, effectiveQuery, now, 4)
		candidates = append(candidates, recHints...)

		calHints := s.lookupMatchingCalendarHints(ctx, ws, user, rec.CalendarEventID, effectiveQuery, now, 4)
		candidates = append(candidates, calHints...)
	}

	// Deduplicate fresh candidates by (source_kind, source_id), keeping highest score.
	type hintKey struct {
		kind string
		id   string
	}
	bestCandidate := map[hintKey]CopilotHint{}
	for _, h := range candidates {
		if h.SourceKind == "" || h.SourceID == "" || h.Title == "" {
			continue
		}
		k := hintKey{kind: h.SourceKind, id: h.SourceID}
		if cur, ok := bestCandidate[k]; !ok || h.Score > cur.Score {
			bestCandidate[k] = h
		}
	}

	existingByKey := map[hintKey]CopilotHint{}
	for _, h := range rec.CopilotContext {
		k := hintKey{kind: h.SourceKind, id: h.SourceID}
		existingByKey[k] = h
	}

	fresh := make([]CopilotHint, 0, len(bestCandidate))
	mergedMap := make(map[hintKey]CopilotHint, len(existingByKey)+len(bestCandidate))
	for k, h := range existingByKey {
		mergedMap[k] = h
	}
	for k, h := range bestCandidate {
		if prev, existed := existingByKey[k]; existed {
			// Refresh snippet/score if the new hit is stronger, keeping stable ID.
			if h.Score >= prev.Score {
				h.ID = prev.ID
				mergedMap[k] = h
			}
			continue
		}
		fresh = append(fresh, h)
		mergedMap[k] = h
	}

	sortHints := func(list []CopilotHint) {
		slices.SortFunc(list, func(a, b CopilotHint) int {
			if c := cmp.Compare(b.Score, a.Score); c != 0 {
				return c
			}
			return b.CapturedAt.Compare(a.CapturedAt)
		})
	}

	sortHints(fresh)
	if len(fresh) > limit {
		fresh = fresh[:limit]
	}

	merged := make([]CopilotHint, 0, len(mergedMap))
	for _, h := range mergedMap {
		merged = append(merged, h)
	}
	sortHints(merged)
	if len(merged) > maxPersistedCopilotHints {
		merged = merged[:maxPersistedCopilotHints]
	}

	rawJSON, err := json.Marshal(merged)
	if err != nil {
		return LiveCopilotResult{}, err
	}
	if _, err := s.Pool.Exec(ctx, `
		UPDATE meeting_recordings
		SET copilot_context_json = $4,
		    updated_at = now()
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3`,
		recordingID, ws, user, rawJSON,
	); err != nil {
		return LiveCopilotResult{}, err
	}

	return LiveCopilotResult{
		RecordingID: rec.ID,
		Query:       effectiveQuery,
		FreshHints:  fresh,
		Hints:       merged,
		CapturedAt:  now,
	}, nil
}

func buildCopilotQuery(rec Recording, query, recentTranscript string) string {
	if q := strings.TrimSpace(query); q != "" {
		return clipText(strings.Join(strings.Fields(q), " "), 400)
	}
	var parts []string
	if rt := strings.TrimSpace(recentTranscript); rt != "" {
		parts = append(parts, tailText(rt, 280))
	} else if len(rec.Segments) > 0 {
		start := max(0, len(rec.Segments)-4)
		var segParts []string
		for _, seg := range rec.Segments[start:] {
			if t := strings.TrimSpace(seg.Text); t != "" {
				segParts = append(segParts, t)
			}
		}
		if len(segParts) > 0 {
			parts = append(parts, tailText(strings.Join(segParts, " "), 280))
		}
	} else if tt := strings.TrimSpace(rec.TranscriptText); tt != "" {
		parts = append(parts, tailText(tt, 280))
	}
	if t := strings.TrimSpace(rec.Title); t != "" && !strings.EqualFold(t, "Untitled Recording") {
		parts = append(parts, t)
	}
	if n := strings.TrimSpace(rec.NotesMD); n != "" {
		parts = append(parts, tailText(n, 200))
	}
	return clipText(strings.Join(strings.Fields(strings.Join(parts, " ")), " "), 400)
}

func formatSemanticCitation(m semantic.Match) string {
	title := strings.TrimSpace(m.Title)
	path := strings.TrimSpace(m.Path)
	switch m.Kind {
	case semantic.KindPage:
		if path != "" {
			return "[[" + path + "]]"
		}
		return "[[" + title + "]]"
	case semantic.KindRecording:
		if path != "" {
			return fmt.Sprintf("Recording: %s (%s)", title, path)
		}
		return "Recording: " + title
	case semantic.KindMail:
		if path != "" {
			return fmt.Sprintf("Mail: %s (%s)", title, path)
		}
		return "Mail: " + title
	case semantic.KindCalendar:
		if path != "" {
			return fmt.Sprintf("Calendar: %s (%s)", title, path)
		}
		return "Calendar: " + title
	default:
		label := m.Kind
		if len(label) > 0 {
			label = strings.ToUpper(label[:1]) + label[1:]
		}
		if path != "" {
			return fmt.Sprintf("%s: %s (%s)", label, title, path)
		}
		return fmt.Sprintf("%s: %s", label, title)
	}
}

func (s *Service) lookupLinkedCalendarHint(ctx context.Context, ws, user, eventID uuid.UUID, query string, now time.Time) (CopilotHint, bool) {
	var (
		title        string
		notes        string
		location     string
		calendarName string
		startAt      time.Time
		attendeesRaw []byte
	)
	err := s.Pool.QueryRow(ctx, `
		SELECT title, notes, location, calendar_name, start_at, attendees_json
		FROM calendar_events
		WHERE id = $1 AND workspace_id = $2 AND user_id = $3`,
		eventID, ws, user,
	).Scan(&title, &notes, &location, &calendarName, &startAt, &attendeesRaw)
	if err != nil {
		return CopilotHint{}, false
	}

	var atts []MeetingAttendee
	if len(attendeesRaw) > 0 {
		_ = json.Unmarshal(attendeesRaw, &atts)
	}
	var attNames []string
	for _, a := range atts {
		if n := strings.TrimSpace(a.Name); n != "" {
			attNames = append(attNames, n)
		} else if e := strings.TrimSpace(a.Email); e != "" {
			attNames = append(attNames, e)
		}
	}

	var snippetParts []string
	if !startAt.IsZero() {
		snippetParts = append(snippetParts, startAt.UTC().Format("Jan 2 15:04 UTC"))
	}
	if loc := strings.TrimSpace(location); loc != "" {
		snippetParts = append(snippetParts, loc)
	}
	if len(attNames) > 0 {
		snippetParts = append(snippetParts, "Attendees: "+strings.Join(attNames, ", "))
	}
	if n := strings.TrimSpace(notes); n != "" {
		snippetParts = append(snippetParts, n)
	}

	citation := "Calendar: " + strings.TrimSpace(title)
	if cal := strings.TrimSpace(calendarName); cal != "" {
		citation = fmt.Sprintf("Calendar: %s (%s)", strings.TrimSpace(title), cal)
	}

	return CopilotHint{
		ID:         uuid.NewString(),
		SourceKind: semantic.KindCalendar,
		SourceID:   eventID.String(),
		Title:      strings.TrimSpace(title),
		Snippet:    clipText(strings.Join(snippetParts, " · "), 260),
		Citation:   citation,
		Score:      0.98,
		Query:      query,
		CapturedAt: now,
	}, true
}

func (s *Service) lookupRecentRecordingHints(ctx context.Context, ws, user, excludeID uuid.UUID, query string, now time.Time, limit int) []CopilotHint {
	keywords := extractSearchKeywords(query, 4)
	like := "%" + escapeLike(query) + "%"
	if len(keywords) > 0 {
		like = "%" + escapeLike(keywords[0]) + "%"
	}
	ftsQuery := query
	if len(keywords) > 0 {
		ftsQuery = strings.Join(keywords, " OR ")
	}

	rows, err := s.Pool.Query(ctx, `
		SELECT id, title, summary_md, notes_md, transcript_text, knowledge_page_path, started_at
		FROM meeting_recordings
		WHERE workspace_id = $1
		  AND user_id = $2
		  AND id <> $3
		  AND (
			to_tsvector('english', title || ' ' || summary_md || ' ' || notes_md || ' ' || transcript_text) @@ websearch_to_tsquery('english', $4)
			OR title ILIKE $5 ESCAPE '\'
			OR summary_md ILIKE $5 ESCAPE '\'
			OR notes_md ILIKE $5 ESCAPE '\'
			OR transcript_text ILIKE $5 ESCAPE '\'
		  )
		ORDER BY started_at DESC
		LIMIT $6`,
		ws, user, excludeID, ftsQuery, like, limit,
	)
	if err != nil {
		return nil
	}
	defer rows.Close()

	var out []CopilotHint
	for rows.Next() {
		var (
			id                uuid.UUID
			title             string
			summaryMD         string
			notesMD           string
			transcriptText    string
			knowledgePagePath string
			startedAt         time.Time
		)
		if err := rows.Scan(&id, &title, &summaryMD, &notesMD, &transcriptText, &knowledgePagePath, &startedAt); err != nil {
			continue
		}
		body := strings.TrimSpace(summaryMD)
		if body == "" {
			body = strings.TrimSpace(notesMD)
		}
		if body == "" {
			body = strings.TrimSpace(transcriptText)
		}
		snippet := buildSnippet(body, query)
		if snippet == "" {
			snippet = title
		}
		citation := fmt.Sprintf("Recording: %s (%s)", title, startedAt.UTC().Format("2006-01-02"))
		if knowledgePagePath != "" {
			citation = "[[" + knowledgePagePath + "]]"
		}
		out = append(out, CopilotHint{
			ID:         uuid.NewString(),
			SourceKind: semantic.KindRecording,
			SourceID:   id.String(),
			Title:      strings.TrimSpace(title),
			Snippet:    clipText(snippet, 260),
			Citation:   citation,
			Score:      0.76,
			Query:      query,
			CapturedAt: now,
		})
	}
	return out
}

func (s *Service) lookupMatchingCalendarHints(ctx context.Context, ws, user uuid.UUID, excludeEventID *uuid.UUID, query string, now time.Time, limit int) []CopilotHint {
	keywords := extractSearchKeywords(query, 3)
	term := query
	if len(keywords) > 0 {
		term = keywords[0]
	}
	like := "%" + escapeLike(term) + "%"

	rows, err := s.Pool.Query(ctx, `
		SELECT id, title, notes, location, calendar_name, start_at
		FROM calendar_events
		WHERE workspace_id = $1
		  AND user_id = $2
		  AND ($3::uuid IS NULL OR id <> $3)
		  AND (title ILIKE $4 ESCAPE '\' OR notes ILIKE $4 ESCAPE '\' OR location ILIKE $4 ESCAPE '\')
		ORDER BY start_at DESC
		LIMIT $5`,
		ws, user, excludeEventID, like, limit,
	)
	if err != nil {
		return nil
	}
	defer rows.Close()

	var out []CopilotHint
	for rows.Next() {
		var (
			id           uuid.UUID
			title        string
			notes        string
			location     string
			calendarName string
			startAt      time.Time
		)
		if err := rows.Scan(&id, &title, &notes, &location, &calendarName, &startAt); err != nil {
			continue
		}
		var parts []string
		if !startAt.IsZero() {
			parts = append(parts, startAt.UTC().Format("Jan 2 15:04 UTC"))
		}
		if loc := strings.TrimSpace(location); loc != "" {
			parts = append(parts, loc)
		}
		if n := strings.TrimSpace(notes); n != "" {
			parts = append(parts, n)
		}
		citation := "Calendar: " + strings.TrimSpace(title)
		if cal := strings.TrimSpace(calendarName); cal != "" {
			citation = fmt.Sprintf("Calendar: %s (%s)", strings.TrimSpace(title), cal)
		}
		out = append(out, CopilotHint{
			ID:         uuid.NewString(),
			SourceKind: semantic.KindCalendar,
			SourceID:   id.String(),
			Title:      strings.TrimSpace(title),
			Snippet:    clipText(strings.Join(parts, " · "), 260),
			Citation:   citation,
			Score:      0.72,
			Query:      query,
			CapturedAt: now,
		})
	}
	return out
}

// FormatFusedMarkdown renders a Recording into a rich Knowledge Markdown document fusing
// metadata, private scratchpad notes, structured summary, action items, Context Fabric
// citations, and diarized timestamped transcript.
func FormatFusedMarkdown(rec Recording) string {
	speakers := uniqueSpeakers(rec.Segments)
	var b strings.Builder

	b.WriteString("---\n")
	fmt.Fprintf(&b, "title: %s\n", yamlQuote(rec.Title))
	fmt.Fprintf(&b, "date: %s\n", rec.StartedAt.UTC().Format("2006-01-02"))
	fmt.Fprintf(&b, "started_at: %s\n", rec.StartedAt.UTC().Format(time.RFC3339))
	fmt.Fprintf(&b, "duration: %s\n", yamlQuote(formatDurationHuman(rec.DurationMS)))
	fmt.Fprintf(&b, "source: %s\n", rec.SourceKind)
	if rec.DiarizationStatus != "" {
		fmt.Fprintf(&b, "diarization_status: %s\n", rec.DiarizationStatus)
	}
	if len(speakers) > 0 {
		b.WriteString("speakers:\n")
		for _, sp := range speakers {
			fmt.Fprintf(&b, "  - %s\n", yamlQuote(sp))
		}
	} else {
		b.WriteString("speakers: []\n")
	}
	if len(rec.Attendees) > 0 {
		b.WriteString("attendees:\n")
		for _, att := range rec.Attendees {
			label := strings.TrimSpace(att.Name)
			if label != "" && strings.TrimSpace(att.Email) != "" {
				label = fmt.Sprintf("%s <%s>", label, strings.TrimSpace(att.Email))
			} else if label == "" {
				label = strings.TrimSpace(att.Email)
			}
			if label != "" {
				fmt.Fprintf(&b, "  - %s\n", yamlQuote(label))
			}
		}
	}
	fmt.Fprintf(&b, "recording_id: %s\n", rec.ID.String())
	b.WriteString("---\n\n")

	fmt.Fprintf(&b, "# %s\n\n", rec.Title)

	// Meeting header line.
	var metaParts []string
	metaParts = append(metaParts, fmt.Sprintf("**Date:** %s", rec.StartedAt.UTC().Format("2006-01-02 15:04 UTC")))
	metaParts = append(metaParts, fmt.Sprintf("**Duration:** %s", formatDurationHuman(rec.DurationMS)))
	if len(rec.Attendees) > 0 {
		var names []string
		for _, a := range rec.Attendees {
			if n := strings.TrimSpace(a.Name); n != "" {
				names = append(names, n)
			} else if e := strings.TrimSpace(a.Email); e != "" {
				names = append(names, e)
			}
		}
		if len(names) > 0 {
			metaParts = append(metaParts, fmt.Sprintf("**Attendees:** %s", strings.Join(names, ", ")))
		}
	}
	if len(speakers) > 0 {
		metaParts = append(metaParts, fmt.Sprintf("**Speakers:** %s", strings.Join(speakers, ", ")))
	}
	b.WriteString(strings.Join(metaParts, " · "))
	b.WriteString("\n")

	if notes := strings.TrimSpace(rec.NotesMD); notes != "" {
		b.WriteString("\n## Private Notes\n\n")
		b.WriteString(notes)
		b.WriteByte('\n')
	}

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

	if len(rec.CopilotContext) > 0 {
		b.WriteString("\n## Referenced Context\n\n")
		for _, hint := range rec.CopilotContext {
			cite := strings.TrimSpace(hint.Citation)
			if cite == "" {
				if hint.SourceKind == semantic.KindPage {
					cite = "[[" + strings.TrimSpace(hint.Title) + "]]"
				} else {
					cite = fmt.Sprintf("**%s** (%s)", strings.TrimSpace(hint.Title), hint.SourceKind)
				}
			}
			tag := ""
			if hint.Untrusted {
				tag = " *(untrusted external content)*"
			}
			if snip := strings.TrimSpace(hint.Snippet); snip != "" {
				fmt.Fprintf(&b, "- %s%s — %s\n", cite, tag, snip)
			} else {
				fmt.Fprintf(&b, "- %s%s\n", cite, tag)
			}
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

// FuseAndExportToKnowledge writes a fused Knowledge page combining private notes,
// summary, action items, Context Fabric citations, and diarized transcript, and optionally
// syncs unchecked action items into Calendar Reminders.
func (s *Service) FuseAndExportToKnowledge(ctx context.Context, ws, user, recordingID uuid.UUID, targetPath string, syncReminders bool) (FuseExportResult, error) {
	if s.Wiki == nil {
		return FuseExportResult{}, errors.New("wiki service not configured")
	}
	rec, err := s.Get(ctx, ws, user, recordingID)
	if err != nil {
		return FuseExportResult{}, err
	}

	cleanTarget := strings.Trim(strings.TrimSpace(targetPath), "/")
	datePrefix := rec.StartedAt.UTC().Format("2006-01-02")
	defaultPageName := fmt.Sprintf("%s %s", datePrefix, sanitizeNoteSegment(rec.Title))

	var path string
	switch {
	case cleanTarget != "" && strings.Contains(cleanTarget, "/"):
		path = cleanTarget
	case cleanTarget != "":
		path = cleanTarget + "/" + defaultPageName
	case rec.KnowledgePagePath != "":
		path = rec.KnowledgePagePath
	default:
		path = "Meetings/" + defaultPageName
	}

	md := FormatFusedMarkdown(rec)
	title := rec.Title
	res, err := s.Wiki.SaveAsUser(ctx, ws, user, wiki.Save{
		Path:  path,
		Title: &title,
		Body:  md,
		Mode:  wiki.ModeReplace,
		Note:  "Fused export from Meeting Co-Pilot",
	})
	if err != nil {
		return FuseExportResult{}, err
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
		recordingID, ws, user, savedPath,
	))
	if err != nil {
		return FuseExportResult{}, err
	}

	createdReminders := []calendar.Reminder{}
	if syncReminders && s.Calendar != nil {
		createdReminders, err = s.syncActionItemsToReminders(ctx, ws, user, updated, updated.ActionItems)
		if err != nil {
			return FuseExportResult{}, err
		}
	}

	return FuseExportResult{
		Recording:        updated,
		PageID:           res.Note.ID,
		Path:             savedPath,
		Created:          res.Created,
		RemindersCreated: createdReminders,
	}, nil
}

// ExtractCommitments deterministically scans notes_md and transcript segments for
// commitments and follow-ups, deduplicates and merges them into action_items_json,
// and optionally creates Calendar Reminders.
func (s *Service) ExtractCommitments(ctx context.Context, ws, user, recordingID uuid.UUID, createReminders bool) (ExtractCommitmentsResult, error) {
	rec, err := s.Get(ctx, ws, user, recordingID)
	if err != nil {
		return ExtractCommitmentsResult{}, err
	}

	candidates := extractCommitmentCandidates(rec)

	existingKeys := map[string]bool{}
	merged := make([]ActionItem, 0, len(rec.ActionItems)+len(candidates))
	for _, it := range rec.ActionItems {
		merged = append(merged, it)
		existingKeys[normalizeActionKey(it.Text)] = true
	}

	added := []ActionItem{}
	for _, cand := range candidates {
		key := normalizeActionKey(cand.Text)
		if key == "" || existingKeys[key] {
			continue
		}
		existingKeys[key] = true
		cand.ID = uuid.NewString()
		merged = append(merged, cand)
		added = append(added, cand)
	}

	updated := rec
	if len(added) > 0 {
		actionJSON, err := json.Marshal(merged)
		if err != nil {
			return ExtractCommitmentsResult{}, err
		}
		updated, err = scanRecording(s.Pool.QueryRow(ctx, `
			UPDATE meeting_recordings
			SET action_items_json = $4,
			    updated_at = now()
			WHERE id = $1 AND workspace_id = $2 AND user_id = $3
			RETURNING `+recordingColumns,
			recordingID, ws, user, actionJSON,
		))
		if err != nil {
			return ExtractCommitmentsResult{}, err
		}
	}

	remindersCreated := []calendar.Reminder{}
	if createReminders && s.Calendar != nil && len(added) > 0 {
		remindersCreated, err = s.syncActionItemsToReminders(ctx, ws, user, updated, added)
		if err != nil {
			return ExtractCommitmentsResult{}, err
		}
	}

	return ExtractCommitmentsResult{
		Recording:        updated,
		Extracted:        added,
		AddedCount:       len(added),
		RemindersCreated: remindersCreated,
	}, nil
}

func (s *Service) syncActionItemsToReminders(ctx context.Context, ws, user uuid.UUID, rec Recording, items []ActionItem) ([]calendar.Reminder, error) {
	if s.Calendar == nil || len(items) == 0 {
		return []calendar.Reminder{}, nil
	}
	notCompleted := false
	existing, _ := s.Calendar.ListReminders(ctx, ws, user, calendar.ReminderFilter{
		Completed: &notCompleted,
		ListName:  "Meetings",
		Limit:     200,
	})
	existingTitles := map[string]bool{}
	for _, r := range existing {
		existingTitles[normalizeActionKey(r.Title)] = true
	}

	created := []calendar.Reminder{}
	for _, item := range items {
		if item.Done {
			continue
		}
		title := strings.TrimSpace(item.Text)
		if title == "" {
			continue
		}
		key := normalizeActionKey(title)
		if existingTitles[key] {
			continue
		}
		notes := fmt.Sprintf("From meeting: %s", rec.Title)
		if owner := strings.TrimSpace(item.Owner); owner != "" {
			notes += fmt.Sprintf(" (owner: %s)", owner)
		}
		rem, err := s.Calendar.CreateReminder(ctx, ws, user, calendar.CreateReminderInput{
			ListName: "Meetings",
			Title:    title,
			Notes:    notes,
			Priority: 5,
		})
		if err != nil {
			return created, err
		}
		existingTitles[key] = true
		created = append(created, rem)
	}
	return created, nil
}

var (
	reCheckboxLine    = regexp.MustCompile(`^\s*[-*]\s*\[\s*\]\s+(.+)$`)
	rePrefixedAction  = regexp.MustCompile(`(?i)^\s*(?:[-*]\s*)?(?:todo|action(?:\s+item)?|follow[\s-]?up)\s*:\s*(.+)$`)
	reAtMentionAction = regexp.MustCompile(`(?i)^\s*(?:[-*]\s*)?@([A-Za-z][A-Za-z0-9_.-]{0,40})\s+(?:will|to|should|needs?\s+to)\s+(.+)$`)
	reSentenceSplit   = regexp.MustCompile(`[.!?;\n]+`)
)

var transcriptCommitmentCues = []string{
	"i'll ",
	"i will ",
	"we'll ",
	"we will ",
	"we should ",
	"we need to ",
	"let's make sure ",
	"action item",
	"follow up",
	"follow-up",
	"by friday",
	"by monday",
	"by tuesday",
	"by wednesday",
	"by thursday",
	"by tomorrow",
	"by eod",
	"by end of day",
}

func extractCommitmentCandidates(rec Recording) []ActionItem {
	seen := map[string]bool{}
	out := []ActionItem{}
	add := func(text, owner string) {
		clean := strings.TrimSpace(strings.TrimRight(text, " .;,"))
		if len(clean) < 4 {
			return
		}
		key := normalizeActionKey(clean)
		if key == "" || seen[key] {
			return
		}
		seen[key] = true
		out = append(out, ActionItem{
			Text:  clean,
			Owner: strings.TrimSpace(owner),
			Done:  false,
		})
	}

	// 1. Scan private scratchpad notes_md.
	for _, rawLine := range strings.Split(rec.NotesMD, "\n") {
		line := strings.TrimSpace(rawLine)
		if line == "" {
			continue
		}
		if m := reCheckboxLine.FindStringSubmatch(line); len(m) == 2 {
			text, owner := splitLeadingOwner(m[1])
			add(text, owner)
			continue
		}
		if m := rePrefixedAction.FindStringSubmatch(line); len(m) == 2 {
			text, owner := splitLeadingOwner(m[1])
			add(text, owner)
			continue
		}
		if m := reAtMentionAction.FindStringSubmatch(line); len(m) == 3 {
			add(m[2], m[1])
			continue
		}
	}

	// 2. Scan diarized transcript segments (or fallback to transcript_text).
	if len(rec.Segments) > 0 {
		for _, seg := range rec.Segments {
			owner := strings.TrimSpace(seg.Speaker)
			if strings.EqualFold(owner, "Speaker") {
				owner = ""
			}
			for _, sentence := range reSentenceSplit.Split(seg.Text, -1) {
				s := strings.TrimSpace(sentence)
				if s == "" {
					continue
				}
				if m := reAtMentionAction.FindStringSubmatch(s); len(m) == 3 {
					add(m[2], m[1])
					continue
				}
				if matchesCommitmentCue(s) {
					add(s, owner)
				}
			}
		}
	} else if strings.TrimSpace(rec.TranscriptText) != "" {
		for _, sentence := range reSentenceSplit.Split(rec.TranscriptText, -1) {
			s := strings.TrimSpace(sentence)
			if s != "" && matchesCommitmentCue(s) {
				add(s, "")
			}
		}
	}

	return out
}

func matchesCommitmentCue(sentence string) bool {
	lower := strings.ToLower(strings.TrimSpace(sentence))
	for _, cue := range transcriptCommitmentCues {
		if strings.Contains(lower, cue) {
			return true
		}
	}
	return false
}

func splitLeadingOwner(raw string) (string, string) {
	s := strings.TrimSpace(raw)
	if m := reAtMentionAction.FindStringSubmatch(s); len(m) == 3 {
		return strings.TrimSpace(m[2]), strings.TrimSpace(m[1])
	}
	if strings.HasPrefix(s, "@") {
		if idx := strings.IndexAny(s, " :"); idx > 1 {
			owner := strings.TrimSpace(s[1:idx])
			rest := strings.TrimSpace(strings.TrimPrefix(s[idx:], ":"))
			if rest != "" {
				return rest, owner
			}
		}
	}
	return s, ""
}

func normalizeActionKey(s string) string {
	fields := strings.Fields(strings.ToLower(strings.TrimSpace(s)))
	return strings.Trim(strings.Join(fields, " "), ".,;:!?")
}

func tailText(s string, maxChars int) string {
	s = strings.TrimSpace(s)
	if len(s) <= maxChars {
		return s
	}
	return strings.TrimSpace(s[len(s)-maxChars:])
}

func clipText(s string, maxChars int) string {
	s = strings.TrimSpace(s)
	if len(s) <= maxChars {
		return s
	}
	return strings.TrimSpace(s[:maxChars-1]) + "…"
}

var copilotStopWords = map[string]bool{
	"the": true, "and": true, "for": true, "that": true, "this": true, "with": true,
	"from": true, "have": true, "will": true, "what": true, "when": true, "where": true,
	"about": true, "into": true, "your": true, "their": true, "there": true, "they": true,
	"were": true, "been": true, "just": true, "like": true, "also": true, "some": true,
	"more": true, "very": true, "need": true, "should": true, "would": true, "could": true,
}

func extractSearchKeywords(query string, maxTerms int) []string {
	var cleaned strings.Builder
	for _, r := range strings.ToLower(query) {
		if (r >= 'a' && r <= 'z') || (r >= '0' && r <= '9') || r == ' ' {
			cleaned.WriteRune(r)
		} else {
			cleaned.WriteByte(' ')
		}
	}
	seen := map[string]bool{}
	var out []string
	for _, w := range strings.Fields(cleaned.String()) {
		if len(w) < 3 || copilotStopWords[w] || seen[w] {
			continue
		}
		seen[w] = true
		out = append(out, w)
		if len(out) >= maxTerms {
			break
		}
	}
	return out
}
