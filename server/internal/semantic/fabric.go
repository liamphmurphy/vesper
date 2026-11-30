package semantic

import (
	"cmp"
	"context"
	"encoding/json"
	"fmt"
	"slices"
	"strings"
	"time"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/memory"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

const (
	KindRecording  = "recording"
	KindMail       = "mail"
	KindCalendar   = "calendar"
	KindAnnotation = "annotation"
	KindSheet      = "sheet"
	KindSpace      = "space" // virtual anchor kind for Space-level Related Context

	DefaultRecordingMaxChunks = 48
	DefaultSheetMaxChunks     = 16
)

// AllSourceKinds enumerates every indexable source kind in the Universal Context Fabric.
var AllSourceKinds = []string{
	KindPage,
	KindMemory,
	KindChat,
	KindLibrary,
	KindRecording,
	KindMail,
	KindCalendar,
	KindAnnotation,
	KindSheet,
}

// ValidSourceKind reports whether kind is one of the 9 Context Fabric source kinds.
func ValidSourceKind(kind string) bool {
	return slices.Contains(AllSourceKinds, kind)
}

// ValidRelatedAnchorKind reports whether kind can anchor GET /api/v1/search/related.
func ValidRelatedAnchorKind(kind string) bool {
	return kind == KindSpace || ValidSourceKind(kind)
}

// SourceSettingView combines per-user Auto-RAG recall toggles with live index counts.
type SourceSettingView struct {
	SourceKind      string     `json:"source_kind"`
	Label           string     `json:"label"`
	Description     string     `json:"description"`
	Enabled         bool       `json:"enabled"`
	LocalOnly       bool       `json:"local_only"`
	ExcludedFolders []string   `json:"excluded_folders"`
	Docs            int        `json:"docs"`
	Chunks          int        `json:"chunks"`
	UpdatedAt       *time.Time `json:"updated_at,omitempty"`
}

// SourceSettingInput updates one source kind's recall privacy rule.
type SourceSettingInput struct {
	SourceKind      string   `json:"source_kind"`
	Enabled         bool     `json:"enabled"`
	LocalOnly       bool     `json:"local_only"`
	ExcludedFolders []string `json:"excluded_folders"`
}

// WorkspaceSearchQuery runs unified semantic + lexical search across any subset of source kinds.
type WorkspaceSearchQuery struct {
	WorkspaceID     uuid.UUID
	UserID          uuid.UUID
	PersonaID       *uuid.UUID
	SpaceID         *uuid.UUID
	Query           string
	Kinds           []string
	IncludeAgent    bool
	IsLocalModel    bool
	RespectSettings bool
	Limit           int
}

type pendingChunk struct {
	params store.UpsertSemanticEmbeddingParams
	text   string
}

type sourceDocKey struct {
	kind string
	id   uuid.UUID
}

type sourceMeta struct {
	label       string
	description string
}

var sourceMetaByKind = map[string]sourceMeta{
	KindPage:       {label: "Knowledge Pages", description: "Wiki notes, daily journals, and permanent docs"},
	KindMemory:     {label: "Memories", description: "Private facts, preferences, and Living Memory insights"},
	KindChat:       {label: "Past Chats", description: "Previous non-temporary conversation transcripts"},
	KindLibrary:    {label: "Library Files", description: "Uploaded PDFs, documents, links, and diagrams"},
	KindRecording:  {label: "Meeting Recordings", description: "Local transcripts, timestamps, summaries, and action items"},
	KindMail:       {label: "Mail Threads", description: "Sanitized mail triage digests and thread snippets (untrusted-tagged)"},
	KindCalendar:   {label: "Calendar Events", description: "Upcoming and past meetings, attendees, and event notes"},
	KindAnnotation: {label: "Reader Highlights", description: "Deep Reader quotes, margin notes, and bookmarks"},
	KindSheet:      {label: "Native Sheets", description: "Spreadsheet workbooks, tabs, headers, and cell summaries"},
}

// ListSourceSettings returns all 9 source kinds with merged user overrides and live index stats.
func (s *Service) ListSourceSettings(ctx context.Context, ws, userID uuid.UUID) ([]SourceSettingView, error) {
	if s == nil || s.Q == nil {
		return []SourceSettingView{}, nil
	}
	rows, err := s.Q.ListSemanticSourceSettings(ctx, store.ListSemanticSourceSettingsParams{
		WorkspaceID: ws,
		UserID:      userID,
	})
	if err != nil {
		return nil, err
	}
	byKind := make(map[string]store.SemanticSourceSetting, len(rows))
	for _, r := range rows {
		byKind[r.SourceKind] = r
	}
	st, err := s.Status(ctx, ws)
	if err != nil {
		return nil, err
	}
	out := make([]SourceSettingView, 0, len(AllSourceKinds))
	for _, kind := range AllSourceKinds {
		meta := sourceMetaByKind[kind]
		view := SourceSettingView{
			SourceKind:      kind,
			Label:           meta.label,
			Description:     meta.description,
			Enabled:         true,
			LocalOnly:       false,
			ExcludedFolders: []string{},
			Docs:            st.Docs[kind],
			Chunks:          st.Chunks[kind],
		}
		if row, ok := byKind[kind]; ok {
			view.Enabled = row.Enabled
			view.LocalOnly = row.LocalOnly
			if len(row.ExcludedFolders) > 0 {
				view.ExcludedFolders = slices.Clone(row.ExcludedFolders)
			}
			ts := row.UpdatedAt
			view.UpdatedAt = &ts
		}
		out = append(out, view)
	}
	return out, nil
}

// UpsertSourceSetting validates and persists per-source recall privacy settings.
func (s *Service) UpsertSourceSetting(ctx context.Context, ws, userID uuid.UUID, in SourceSettingInput) (SourceSettingView, error) {
	kind := strings.TrimSpace(in.SourceKind)
	if !ValidSourceKind(kind) {
		return SourceSettingView{}, apperr.Invalid("source_kind", "unsupported source kind %q", kind)
	}
	cleaned := make([]string, 0, len(in.ExcludedFolders))
	seen := map[string]bool{}
	for _, f := range in.ExcludedFolders {
		f = strings.Trim(strings.TrimSpace(f), "/")
		if f == "" || seen[strings.ToLower(f)] {
			continue
		}
		seen[strings.ToLower(f)] = true
		cleaned = append(cleaned, f)
	}
	row, err := s.Q.UpsertSemanticSourceSetting(ctx, store.UpsertSemanticSourceSettingParams{
		WorkspaceID:     ws,
		UserID:          userID,
		SourceKind:      kind,
		Enabled:         in.Enabled,
		LocalOnly:       in.LocalOnly,
		ExcludedFolders: cleaned,
	})
	if err != nil {
		return SourceSettingView{}, err
	}
	st, _ := s.Status(ctx, ws)
	meta := sourceMetaByKind[kind]
	ts := row.UpdatedAt
	ex := row.ExcludedFolders
	if ex == nil {
		ex = []string{}
	}
	return SourceSettingView{
		SourceKind:      kind,
		Label:           meta.label,
		Description:     meta.description,
		Enabled:         row.Enabled,
		LocalOnly:       row.LocalOnly,
		ExcludedFolders: ex,
		Docs:            st.Docs[kind],
		Chunks:          st.Chunks[kind],
		UpdatedAt:       &ts,
	}, nil
}

func (s *Service) loadSourceSettingsMap(ctx context.Context, ws, userID uuid.UUID) map[string]store.SemanticSourceSetting {
	out := map[string]store.SemanticSourceSetting{}
	if s == nil || s.Q == nil {
		return out
	}
	rows, err := s.Q.ListSemanticSourceSettings(ctx, store.ListSemanticSourceSettingsParams{
		WorkspaceID: ws,
		UserID:      userID,
	})
	if err != nil {
		return out
	}
	for _, r := range rows {
		out[r.SourceKind] = r
	}
	return out
}

func sourceSettingAllows(settings map[string]store.SemanticSourceSetting, e store.SemanticEmbedding, isLocalModel bool) bool {
	st, ok := settings[e.SourceKind]
	if !ok {
		return true
	}
	if !st.Enabled {
		return false
	}
	if st.LocalOnly && !isLocalModel {
		return false
	}
	if len(st.ExcludedFolders) > 0 && folderMatchesExcluded(e.Path, st.ExcludedFolders) {
		return false
	}
	return true
}

func folderMatchesExcluded(path string, excluded []string) bool {
	if path == "" || len(excluded) == 0 {
		return false
	}
	lowPath := strings.ToLower(strings.TrimPrefix(strings.TrimSpace(path), "/"))
	for _, ex := range excluded {
		lowEx := strings.ToLower(strings.Trim(strings.TrimSpace(ex), "/"))
		if lowEx == "" {
			continue
		}
		if lowPath == lowEx || strings.HasPrefix(lowPath, lowEx+"/") || strings.HasPrefix(lowPath, lowEx+" ") || strings.HasPrefix(lowPath, lowEx+"·") {
			return true
		}
	}
	return false
}

// indexFabricSources queues embeddings for recordings, mail, calendar events, reader annotations, and sheets.
func (s *Service) indexFabricSources(
	ctx context.Context,
	ws uuid.UUID,
	model string,
	existingHash map[chunkKey]string,
	existingMaxChunk map[sourceDocKey]int32,
	queue *[]pendingChunk,
	stats *IndexStats,
	budgetHit func() bool,
) error {
	enqueueChunks := func(kind string, id uuid.UUID, owner uuid.UUID, spaceID *uuid.UUID, title, path string, updated time.Time, chunks []Chunk) {
		sk := sourceDocKey{kind: kind, id: id}
		if prevCount := existingMaxChunk[sk]; int32(len(chunks)) < prevCount {
			_ = s.Q.DeleteSemanticEmbeddingsFromChunk(ctx, store.DeleteSemanticEmbeddingsFromChunkParams{
				WorkspaceID: ws, SourceKind: kind, SourceID: id, ChunkIndex: int32(len(chunks)),
			})
			s.cacheDeleteFrom(ws, kind, id, int32(len(chunks)))
		}
		for _, ch := range chunks {
			hash := ContentHash(model, ch.Text)
			ck := chunkKey{kind: kind, id: id, chunk: int32(ch.Index)}
			if existingHash[ck] == hash {
				stats.Skipped++
				continue
			}
			if budgetHit() {
				break
			}
			own := owner
			*queue = append(*queue, pendingChunk{
				text: ch.Text,
				params: store.UpsertSemanticEmbeddingParams{
					WorkspaceID:   ws,
					SourceKind:    kind,
					SourceID:      id,
					ChunkIndex:    int32(ch.Index),
					OwnerUserID:   &own,
					SpaceID:       spaceID,
					Title:         title,
					Path:          path,
					Snippet:       ch.Snippet,
					ContentHash:   hash,
					Model:         model,
					SourceUpdated: updated,
				},
			})
		}
	}

	// 5. Meeting Recordings (summary + action items + timestamped transcript chunks).
	if !budgetHit() {
		recs, err := s.Q.ListSemanticSourceRecordings(ctx, ws)
		if err != nil {
			return err
		}
		for _, r := range recs {
			if budgetHit() {
				break
			}
			title := strings.TrimSpace(r.Title)
			if title == "" {
				title = "Meeting " + r.StartedAt.Format("2006-01-02 15:04")
			}
			body := buildRecordingIndexText(r)
			if strings.TrimSpace(body) == "" {
				continue
			}
			chunks := ChunkMarkdown(title, body, DefaultChunkChars, DefaultChunkOverlap)
			if len(chunks) > DefaultRecordingMaxChunks {
				chunks = chunks[:DefaultRecordingMaxChunks]
			}
			if len(chunks) == 0 {
				chunks = []Chunk{{Index: 0, Text: title + "\n" + body, Snippet: clipSnippet(body, 220)}}
			}
			subPath := formatRecordingMeta(r.StartedAt, r.DurationMs, r.KnowledgePagePath)
			enqueueChunks(KindRecording, r.ID, r.UserID, r.SpaceID, title, subPath, r.UpdatedAt, chunks)
		}
	}

	// 6. Mail triage log digests & thread snippets.
	if !budgetHit() {
		mails, err := s.Q.ListSemanticSourceMail(ctx, ws)
		if err != nil {
			return err
		}
		for _, m := range mails {
			if budgetHit() {
				break
			}
			sender := strings.TrimSpace(m.FromName)
			if sender != "" && m.FromEmail != "" {
				sender = fmt.Sprintf("%s <%s>", sender, m.FromEmail)
			} else if m.FromEmail != "" {
				sender = m.FromEmail
			}
			title := strings.TrimSpace(m.Subject)
			if title == "" {
				title = "Email from " + sender
			}
			var parts []string
			parts = append(parts, title)
			if sender != "" {
				parts = append(parts, "From: "+sender)
			}
			folder := m.TargetFolder
			if folder == "" {
				folder = m.SourceFolder
			}
			if folder != "" {
				parts = append(parts, "Folder: "+folder)
			}
			if m.Reason != "" {
				parts = append(parts, "Triage: "+m.Reason)
			}
			if m.Snippet != "" {
				parts = append(parts, m.Snippet)
			}
			full := strings.TrimSpace(strings.Join(parts, "\n"))
			if full == "" {
				continue
			}
			snippet := clipSnippet(strings.TrimSpace(m.Snippet), 220)
			if snippet == "" {
				snippet = clipSnippet(strings.TrimSpace(sender+" — "+m.Reason), 220)
			}
			pathLabel := folder
			if sender != "" {
				if pathLabel != "" {
					pathLabel += " · " + sender
				} else {
					pathLabel = sender
				}
			}
			enqueueChunks(KindMail, m.ID, m.UserID, nil, title, pathLabel, m.CreatedAt, []Chunk{{
				Index:   0,
				Text:    full,
				Snippet: snippet,
			}})
		}
	}

	// 7. Calendar events (title, attendees, location, notes).
	if !budgetHit() {
		events, err := s.Q.ListSemanticSourceCalendarEvents(ctx, ws)
		if err != nil {
			return err
		}
		for _, ev := range events {
			if budgetHit() {
				break
			}
			title := strings.TrimSpace(ev.Title)
			if title == "" {
				continue
			}
			attendees := formatCalendarAttendees(ev.AttendeesJson)
			when := formatCalendarWhen(ev.StartAt, ev.EndAt, ev.AllDay)
			var parts []string
			parts = append(parts, title)
			if when != "" {
				parts = append(parts, "When: "+when)
			}
			if ev.CalendarName != "" {
				parts = append(parts, "Calendar: "+ev.CalendarName)
			}
			if ev.Location != "" {
				parts = append(parts, "Location: "+ev.Location)
			}
			if attendees != "" {
				parts = append(parts, "Attendees: "+attendees)
			}
			if ev.Notes != "" {
				parts = append(parts, ev.Notes)
			}
			full := strings.TrimSpace(strings.Join(parts, "\n"))
			snippet := clipSnippet(strings.TrimSpace(strings.Join(nonEmptySlice(when, attendees, ev.Notes), " · ")), 220)
			pathLabel := strings.TrimSpace(strings.Join(nonEmptySlice(ev.CalendarName, when), " · "))
			enqueueChunks(KindCalendar, ev.ID, ev.UserID, nil, title, pathLabel, ev.UpdatedAt, []Chunk{{
				Index:   0,
				Text:    full,
				Snippet: snippet,
			}})
		}
	}

	// 8. Deep Reader highlights & margin annotations.
	if !budgetHit() {
		annots, err := s.Q.ListSemanticSourceAnnotations(ctx, ws)
		if err != nil {
			return err
		}
		for _, a := range annots {
			if budgetHit() {
				break
			}
			title := strings.TrimSpace(a.SourceTitle)
			if title == "" {
				title = "Reader highlight"
			}
			loc := formatAnnotationLocator(a.Locator)
			var parts []string
			parts = append(parts, title)
			if loc != "" {
				parts = append(parts, "Location: "+loc)
			}
			if a.Quote != "" {
				parts = append(parts, "> "+a.Quote)
			}
			if a.Note != "" {
				parts = append(parts, "Note: "+a.Note)
			}
			full := strings.TrimSpace(strings.Join(parts, "\n"))
			if full == "" {
				continue
			}
			snippet := clipSnippet(strings.TrimSpace(strings.Join(nonEmptySlice(a.Note, a.Quote), " — ")), 220)
			pathLabel := strings.TrimSpace(strings.Join(nonEmptySlice(a.SourceKind, loc), " · "))
			enqueueChunks(KindAnnotation, a.ID, a.UserID, nil, title, pathLabel, a.UpdatedAt, []Chunk{{
				Index:   0,
				Text:    full,
				Snippet: snippet,
			}})
		}
	}

	// 9. Native Sheet workbooks (title, description, tab names, headers & sample values).
	if !budgetHit() {
		sheets, err := s.Q.ListSemanticSourceSheets(ctx, ws)
		if err != nil {
			return err
		}
		for _, sw := range sheets {
			if budgetHit() {
				break
			}
			title := strings.TrimSpace(sw.Title)
			if title == "" {
				title = "Untitled Sheet"
			}
			tabNames, body := summarizeSheetJSON(sw.Description, sw.SheetsJson)
			if strings.TrimSpace(body) == "" {
				body = title
			}
			chunks := ChunkMarkdown(title, body, DefaultChunkChars, DefaultChunkOverlap)
			if len(chunks) > DefaultSheetMaxChunks {
				chunks = chunks[:DefaultSheetMaxChunks]
			}
			if len(chunks) == 0 {
				chunks = []Chunk{{Index: 0, Text: title + "\n" + body, Snippet: clipSnippet(body, 220)}}
			}
			pathLabel := strings.Join(tabNames, ", ")
			if pathLabel == "" {
				pathLabel = "Sheet"
			}
			enqueueChunks(KindSheet, sw.ID, sw.UserID, sw.SpaceID, title, pathLabel, sw.UpdatedAt, chunks)
		}
	}

	return nil
}

// SearchWorkspace searches across any combination of the 9 Universal Context Fabric source kinds,
// combining dense cosine similarity with lexical corroboration and strict per-user visibility &
// source privacy settings.
func (s *Service) SearchWorkspace(ctx context.Context, q WorkspaceSearchQuery) ([]Match, error) {
	if s == nil {
		return []Match{}, nil
	}
	query := strings.TrimSpace(q.Query)
	if query == "" {
		return []Match{}, nil
	}
	if q.Limit <= 0 || q.Limit > 50 {
		q.Limit = 20
	}
	allowedKinds := map[string]bool{}
	if len(q.Kinds) == 0 {
		for _, k := range AllSourceKinds {
			allowedKinds[k] = true
		}
	} else {
		for _, k := range q.Kinds {
			k = strings.TrimSpace(k)
			if ValidSourceKind(k) {
				allowedKinds[k] = true
			}
		}
		if len(allowedKinds) == 0 {
			return []Match{}, nil
		}
	}

	qVec, model, err := s.embedQuery(ctx, query)
	if err != nil || len(qVec) == 0 {
		return []Match{}, err
	}
	entries, err := s.ensureLoaded(ctx, q.WorkspaceID)
	if err != nil {
		return nil, err
	}
	var settings map[string]store.SemanticSourceSetting
	if q.RespectSettings {
		settings = s.loadSourceSettingsMap(ctx, q.WorkspaceID, q.UserID)
	}

	viewer := &q.UserID
	memOwner := memory.Owner{
		WorkspaceID: q.WorkspaceID,
		UserID:      q.UserID,
		PersonaID:   q.PersonaID,
		SpaceID:     q.SpaceID,
		Scope:       memory.ScopeAll,
	}
	if q.PersonaID != nil {
		memOwner.Scope = memory.ScopeChat
	}

	minSim := minSearchSimilarity(model)
	idf := s.workspaceIDF(q.WorkspaceID, entries)
	stems, concepts := queryFeatures(query)

	type key struct {
		kind string
		id   uuid.UUID
	}
	best := map[key]Match{}
	for _, e := range entries {
		if !allowedKinds[e.SourceKind] || e.Model != model || int(e.Dim) != len(qVec) {
			continue
		}
		if q.SpaceID != nil && e.SpaceID != nil && *e.SpaceID != *q.SpaceID {
			continue
		}
		if !entryVisibleToUser(e, q.UserID, viewer, q.IncludeAgent, memOwner) {
			continue
		}
		if q.RespectSettings && !sourceSettingAllows(settings, e, q.IsLocalModel) {
			continue
		}
		sim := float64(DotF16(qVec, e.VectorF16))
		lex, _ := corroborationScore(stems, concepts, e.Title, e.Snippet, idf)
		// Allow strong exact title/text hits even on sparse concept vectors.
		titleMatch := strings.Contains(strings.ToLower(e.Title), strings.ToLower(query))
		if sim < minSim && lex < 0.25 && !titleMatch {
			continue
		}
		combined := sim + 0.22*lex
		if titleMatch {
			combined += 0.20
		}
		k := key{kind: e.SourceKind, id: e.SourceID}
		if cur, ok := best[k]; !ok || combined > cur.Score {
			best[k] = Match{
				Kind:          e.SourceKind,
				ID:            e.SourceID,
				Title:         e.Title,
				Path:          e.Path,
				Snippet:       e.Snippet,
				Score:         combined,
				MemoryType:    e.MemoryType,
				Audience:      e.Audience,
				SourceUpdated: e.SourceUpdated,
			}
		}
	}

	out := make([]Match, 0, len(best))
	for _, m := range best {
		out = append(out, m)
	}
	slices.SortFunc(out, func(a, b Match) int {
		if c := cmp.Compare(b.Score, a.Score); c != 0 {
			return c
		}
		return b.SourceUpdated.Compare(a.SourceUpdated)
	})
	if len(out) > q.Limit {
		out = out[:q.Limit]
	}
	return out, nil
}

func entryVisibleToUser(
	e store.SemanticEmbedding,
	userID uuid.UUID,
	viewer *uuid.UUID,
	includeAgent bool,
	memOwner memory.Owner,
) bool {
	switch e.SourceKind {
	case KindPage:
		return pageVisible(e, viewer, includeAgent)
	case KindMemory:
		return memoryVisible(e, memOwner, "", nil)
	case KindChat, KindLibrary, KindRecording, KindMail, KindCalendar, KindAnnotation, KindSheet:
		return e.OwnerUserID != nil && *e.OwnerUserID == userID
	default:
		return false
	}
}

// buildSpaceAnchorVector computes a normalized centroid vector for a Space from
// its chats, memories, recordings, and sheets so Space views surface Related Context.
func (s *Service) buildSpaceAnchorVector(ctx context.Context, ws, userID, spaceID uuid.UUID, model string, entries []store.SemanticEmbedding) ([]float32, int) {
	var anchor []float32
	count := 0
	for _, e := range entries {
		if e.Model != model || e.SpaceID == nil || *e.SpaceID != spaceID {
			continue
		}
		if e.OwnerUserID != nil && *e.OwnerUserID != userID && e.Audience != "shared" {
			continue
		}
		v := DecodeVector(e.VectorF16)
		if len(v) == 0 {
			continue
		}
		if len(anchor) == 0 {
			anchor = make([]float32, len(v))
		}
		if len(v) == len(anchor) {
			for i := range v {
				anchor[i] += v[i]
			}
			count++
		}
	}
	if count > 0 {
		return Normalize(anchor), count
	}
	// Fallback: embed the Space name & instructions on demand when it has no indexed items yet.
	if s.Q != nil {
		if sp, err := s.Q.GetChatSpace(ctx, store.GetChatSpaceParams{ID: spaceID, WorkspaceID: ws, UserID: userID}); err == nil {
			seed := strings.TrimSpace(sp.Name + "\n" + sp.Instructions)
			if seed != "" {
				if vec, _, err := s.embedQuery(ctx, seed); err == nil && len(vec) > 0 {
					return vec, 1
				}
			}
		}
	}
	return nil, 0
}

// --- Formatting helpers for the 5 new Context Fabric source kinds ---

func buildRecordingIndexText(r store.ListSemanticSourceRecordingsRow) string {
	var b strings.Builder
	if s := strings.TrimSpace(r.SummaryMd); s != "" {
		b.WriteString("## Summary\n")
		b.WriteString(s)
		b.WriteString("\n\n")
	}
	if len(r.ActionItemsJson) > 2 {
		var items []struct {
			Text  string `json:"text"`
			Owner string `json:"owner"`
			Done  bool   `json:"done"`
		}
		if json.Unmarshal(r.ActionItemsJson, &items) == nil && len(items) > 0 {
			b.WriteString("## Action Items\n")
			for _, it := range items {
				if strings.TrimSpace(it.Text) == "" {
					continue
				}
				b.WriteString("- ")
				if it.Owner != "" {
					b.WriteString(it.Owner + ": ")
				}
				b.WriteString(it.Text)
				b.WriteByte('\n')
			}
			b.WriteByte('\n')
		}
	}
	// Prefer timestamped segments so retrieved chunks carry exact timestamps!
	var segs []struct {
		StartMS int64  `json:"start_ms"`
		Speaker string `json:"speaker"`
		Text    string `json:"text"`
	}
	if len(r.SegmentsJson) > 2 && json.Unmarshal(r.SegmentsJson, &segs) == nil && len(segs) > 0 {
		b.WriteString("## Transcript\n")
		for _, seg := range segs {
			txt := strings.TrimSpace(seg.Text)
			if txt == "" {
				continue
			}
			ts := formatMSClock(seg.StartMS)
			if seg.Speaker != "" {
				fmt.Fprintf(&b, "[%s] %s: %s\n", ts, seg.Speaker, txt)
			} else {
				fmt.Fprintf(&b, "[%s] %s\n", ts, txt)
			}
		}
	} else if t := strings.TrimSpace(r.TranscriptText); t != "" {
		b.WriteString("## Transcript\n")
		b.WriteString(t)
		b.WriteByte('\n')
	}
	return b.String()
}

func formatMSClock(ms int64) string {
	if ms < 0 {
		ms = 0
	}
	sec := ms / 1000
	m := sec / 60
	s := sec % 60
	return fmt.Sprintf("%02d:%02d", m, s)
}

func formatRecordingMeta(started time.Time, durationMS int64, knowledgePath string) string {
	var parts []string
	if !started.IsZero() {
		parts = append(parts, started.Format("Jan 2, 15:04"))
	}
	if durationMS > 0 {
		mins := max(int64(1), durationMS/60000)
		parts = append(parts, fmt.Sprintf("%dm", mins))
	}
	if knowledgePath != "" {
		parts = append(parts, knowledgePath)
	}
	return strings.Join(parts, " · ")
}

func formatCalendarAttendees(raw json.RawMessage) string {
	if len(raw) <= 2 {
		return ""
	}
	var list []struct {
		Name  string `json:"name"`
		Email string `json:"email"`
	}
	if json.Unmarshal(raw, &list) != nil || len(list) == 0 {
		return ""
	}
	names := make([]string, 0, min(len(list), 8))
	for _, a := range list {
		if len(names) >= 8 {
			break
		}
		if strings.TrimSpace(a.Name) != "" {
			names = append(names, strings.TrimSpace(a.Name))
		} else if strings.TrimSpace(a.Email) != "" {
			names = append(names, strings.TrimSpace(a.Email))
		}
	}
	return strings.Join(names, ", ")
}

func formatCalendarWhen(start, end time.Time, allDay bool) string {
	if start.IsZero() {
		return ""
	}
	if allDay {
		return start.Format("2006-01-02") + " (all day)"
	}
	if !end.IsZero() && end.Format("2006-01-02") == start.Format("2006-01-02") {
		return fmt.Sprintf("%s %s–%s", start.Format("2006-01-02"), start.Format("15:04"), end.Format("15:04"))
	}
	return start.Format("2006-01-02 15:04")
}

func formatAnnotationLocator(raw json.RawMessage) string {
	if len(raw) <= 2 {
		return ""
	}
	var loc map[string]any
	if json.Unmarshal(raw, &loc) != nil {
		return ""
	}
	if page, ok := loc["page"]; ok {
		return fmt.Sprintf("p.%v", page)
	}
	if ts, ok := loc["timestamp_sec"]; ok {
		if f, ok := ts.(float64); ok {
			return formatMSClock(int64(f * 1000))
		}
	}
	if heading, ok := loc["heading"].(string); ok && heading != "" {
		return heading
	}
	return ""
}

func summarizeSheetJSON(desc string, raw json.RawMessage) (tabNames []string, body string) {
	var b strings.Builder
	if strings.TrimSpace(desc) != "" {
		b.WriteString(strings.TrimSpace(desc))
		b.WriteString("\n\n")
	}
	var tabs []struct {
		Name  string `json:"name"`
		Cells map[string]struct {
			Raw     string `json:"raw"`
			Value   string `json:"value"`
			Formula string `json:"formula"`
		} `json:"cells"`
		Rows [][]any `json:"rows"`
	}
	if len(raw) > 2 && json.Unmarshal(raw, &tabs) == nil {
		for _, tab := range tabs {
			if tab.Name != "" {
				tabNames = append(tabNames, tab.Name)
				b.WriteString("## " + tab.Name + "\n")
			}
			// Include cell values up to a reasonable per-tab cap.
			if len(tab.Cells) > 0 {
				keys := make([]string, 0, len(tab.Cells))
				for k := range tab.Cells {
					keys = append(keys, k)
				}
				slices.Sort(keys)
				written := 0
				for _, k := range keys {
					if written >= 120 {
						break
					}
					cell := tab.Cells[k]
					val := strings.TrimSpace(cell.Value)
					if val == "" {
						val = strings.TrimSpace(cell.Raw)
					}
					if val == "" {
						continue
					}
					fmt.Fprintf(&b, "%s: %s\n", k, val)
					written++
				}
			} else if len(tab.Rows) > 0 {
				for ri, row := range tab.Rows {
					if ri >= 40 {
						break
					}
					cols := make([]string, 0, len(row))
					for _, cell := range row {
						if cell != nil {
							s := strings.TrimSpace(fmt.Sprint(cell))
							if s != "" {
								cols = append(cols, s)
							}
						}
					}
					if len(cols) > 0 {
						b.WriteString(strings.Join(cols, " | "))
						b.WriteByte('\n')
					}
				}
			}
			b.WriteByte('\n')
		}
	}
	return tabNames, b.String()
}

func nonEmptySlice(items ...string) []string {
	out := make([]string, 0, len(items))
	for _, s := range items {
		if t := strings.TrimSpace(s); t != "" {
			out = append(out, t)
		}
	}
	return out
}
