package httpapi

import (
	"context"
	"errors"
	"maps"
	"regexp"
	"strings"
	"unicode/utf8"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"
	"github.com/liamphmurphy/vesper/server/internal/api"
	"github.com/liamphmurphy/vesper/server/internal/links"
	"github.com/liamphmurphy/vesper/server/internal/memory"
	"github.com/liamphmurphy/vesper/server/internal/pageview"
	"github.com/liamphmurphy/vesper/server/internal/semantic"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/tracker"
	"github.com/liamphmurphy/vesper/server/internal/wiki"
)

func (s *Server) ListInbox(ctx context.Context, req api.ListInboxRequestObject) (api.ListInboxResponseObject, error) {
	u, _, ws := me(ctx)
	rows, err := s.Q.ListInbox(ctx, store.ListInboxParams{UserID: u.ID, WorkspaceID: ws, Project: req.Params.Project, SpaceID: req.Params.SpaceId})
	if err != nil {
		return nil, err
	}
	out := api.ListInbox200JSONResponse{Items: make([]api.InboxItem, 0, len(rows))}
	for _, r := range rows {
		if r.Kind == "suggestion" {
			r.Href = links.NoteHref(strings.TrimPrefix(r.Href, "/wiki/"))
		}
		needsYou := inboxNeedsYou(r.Kind, r.Summary)
		if r.Kind == "mention" {
			r.Summary = clip(r.Summary, 240)
		}
		item := api.InboxItem{Id: r.ID, Kind: api.InboxItemKind(r.Kind), NeedsYou: needsYou, Title: r.Title, Summary: r.Summary, Href: r.Href, Project: r.Project, TicketKey: r.TicketKey, CreatedAt: r.CreatedAt, Resolved: r.Resolved, Read: r.Read, RunId: r.RunID, ArtifactId: r.ArtifactID, ChatId: r.ChatID, SpaceId: r.SpaceID}
		if r.AgentID != nil {
			item.Agent = &api.AgentRef{Id: *r.AgentID, Handle: r.AgentHandle, Name: r.AgentName, ColorIndex: int(r.AgentColorIndex)}
		}
		out.Items = append(out.Items, item)
	}
	return out, nil
}

// inboxNeedsYou sorts an inbox item into the tray's Needs you tab (true, and
// counted on the sidebar badge) or its Updates tab (false): news that asks the
// person nothing. Failed scheduled runs elevate to Needs you so broken jobs
// light up the Dock badge and rail; successful scheduled runs stay calm Updates.
// A mention is news unless it asks a question, because a comment that asks
// "@you can you check X?" is a question like any await_human.
func inboxNeedsYou(kind, body string) bool {
	switch kind {
	case "scheduled":
		return strings.HasPrefix(body, "Failed: ")
	case "merged", "pr_approved":
		return false
	case "mention":
		return asksQuestion(body)
	}
	return true
}

var (
	codeFence  = regexp.MustCompile("(?s)```.*?(```|$)")
	inlineCode = regexp.MustCompile("`[^`\n]*`")
	quoteLine  = regexp.MustCompile(`(?m)^\s*>.*$`)
	linkURL    = regexp.MustCompile(`https?://\S*[^\s?.,;:!)]`)
)

// asksQuestion: the text has a question mark outside code, links and quoted
// lines (a URL's query string, a code sample or a quoted earlier message
// doesn't ask anything).
func asksQuestion(md string) bool {
	md = codeFence.ReplaceAllString(md, "")
	md = quoteLine.ReplaceAllString(md, "")
	md = inlineCode.ReplaceAllString(md, "")
	md = linkURL.ReplaceAllString(md, "")
	return strings.Contains(md, "?")
}

// clip shortens s to at most n runes.
func clip(s string, n int) string {
	if utf8.RuneCountInString(s) <= n {
		return s
	}
	return string([]rune(s)[:n])
}

func (s *Server) ReadInboxItem(ctx context.Context, req api.ReadInboxItemRequestObject) (api.ReadInboxItemResponseObject, error) {
	if req.Body == nil || len(req.Body.Id) == 0 || len(req.Body.Id) > 200 {
		return nil, &tracker.ValidationError{Field: "id", Msg: "invalid item id"}
	}
	u, _, _ := me(ctx)
	if err := s.Q.ReadInboxItem(ctx, store.ReadInboxItemParams{UserID: u.ID, ItemID: req.Body.Id}); err != nil {
		return nil, err
	}
	return api.ReadInboxItem204Response{}, nil
}

// UnreadInboxItem undoes ReadInboxItem (the Mac app's Undo and Reopen): the
// item is open again unless the server has resolved it meanwhile.
func (s *Server) UnreadInboxItem(ctx context.Context, req api.UnreadInboxItemRequestObject) (api.UnreadInboxItemResponseObject, error) {
	if req.Body == nil || len(req.Body.Id) == 0 || len(req.Body.Id) > 200 {
		return nil, &tracker.ValidationError{Field: "id", Msg: "invalid item id"}
	}
	u, _, _ := me(ctx)
	if err := s.Q.UnreadInboxItem(ctx, store.UnreadInboxItemParams{UserID: u.ID, ItemID: req.Body.Id}); err != nil {
		return nil, err
	}
	return api.UnreadInboxItem204Response{}, nil
}
func (s *Server) Search(ctx context.Context, req api.SearchRequestObject) (api.SearchResponseObject, error) {
	ctx = pageview.IncludeAgents(ctx, deref(req.Params.IncludeAgent))
	u, _, ws := me(ctx)
	out := api.Search200JSONResponse{Hits: []api.SearchHit{}, Counts: map[string]int{}}
	text := strings.TrimSpace(req.Params.Q)
	if text == "" {
		return out, nil
	}
	if len(text) > 500 {
		return nil, &tracker.ValidationError{Field: "q", Msg: "query too long"}
	}
	var project *store.Project
	if req.Params.Project != nil && *req.Params.Project != "" {
		p, err := s.Q.GetProjectByKey(ctx, store.GetProjectByKeyParams{WorkspaceID: ws, Key: *req.Params.Project})
		if errors.Is(err, pgx.ErrNoRows) {
			return out, nil
		}
		if err != nil {
			return nil, err
		}
		project = &p
	}
	// Each type is capped so a common one can't push the rest out of the
	// palette; asking for one type lifts the cap so its chip can list them all.
	kind := ""
	if req.Params.Kind != nil {
		if !req.Params.Kind.Valid() {
			return nil, &tracker.ValidationError{Field: "kind", Msg: "unknown type"}
		}
		kind = string(*req.Params.Kind)
	}
	perKind := 8
	if kind != "" {
		perKind = 50
	}
	var projectID *uuid.UUID
	if project != nil {
		projectID = &project.ID
	}
	if kind == "" || kind == "ticket" || kind == "page" || kind == "artifact" {
		var groups []string
		if kind != "" {
			groups = []string{kind}
		}
		hits, counts, err := wiki.SearchPalette(ctx, s.Q, ws, text, groups, projectID, perKind)
		if err != nil {
			return nil, err
		}
		for _, h := range hits {
			out.Hits = append(out.Hits, api.SearchHit{Target: toTarget(h.Target), Snippet: h.Snippet, Score: float32(h.Score), Detail: nonEmpty(h.Detail), UpdatedAt: &h.UpdatedAt})
		}
		maps.Copy(out.Counts, counts)
	}
	// Chats matched by title, so a chat whose messages also match is counted once.
	titled := map[uuid.UUID]bool{}
	if kind != "ticket" && kind != "page" && kind != "artifact" {
		var only *string
		if kind != "" {
			only = &kind
		}
		targets, err := s.Q.SearchAttentionTargets(ctx, store.SearchAttentionTargetsParams{
			WorkspaceID: ws, UserID: u.ID, Q: text, Project: req.Params.Project, OnlyKind: only, PerKind: int32(perKind), Lim: int32(5 * perKind),
		})
		if err != nil {
			return nil, err
		}
		for _, t := range targets {
			id, href, at := t.ID, t.Href, t.At
			target := api.LinkTarget{Kind: api.LinkTargetKind(t.Kind), Id: &id, Title: t.Title, Href: &href}
			if t.Status != "" {
				status := t.Status
				target.Status = &status
			}
			out.Hits = append(out.Hits, api.SearchHit{Target: target, Snippet: "", Score: float32(t.Score), Detail: nonEmpty(t.Detail), UpdatedAt: &at})
			out.Counts[t.Kind] = int(t.Total)
			if t.Kind == "chat" {
				titled[t.ID] = true
			}
		}
	}
	// Message text is the costliest search, so it waits for a real word.
	if len(text) < 3 || (kind != "" && kind != "chat") {
		return out, nil
	}
	messages, err := s.Q.SearchChatMessages(ctx, store.SearchChatMessagesParams{Query: text, WorkspaceID: ws, UserID: u.ID, RowLimit: int32(perKind)})
	if err != nil {
		return nil, err
	}
	for _, m := range messages {
		if m.Archived || (project != nil && (m.ProjectKey == nil || *m.ProjectKey != project.Key)) {
			continue
		}
		// The chat is the target and the message its anchor, so the palette can
		// list a chat's matching messages under it.
		chatID, anchor, href, at := m.SessionID, m.ID.String(), "/chat/"+m.SessionID.String()+"?message="+m.ID.String(), m.CreatedAt
		snippet := strings.NewReplacer("\ue000", "«", "\ue001", "»").Replace(m.Snippet)
		author := "You"
		if m.Role != "user" {
			author = "Assistant"
			if m.PersonaName != nil {
				author = *m.PersonaName
			}
		}
		if !titled[chatID] {
			titled[chatID] = true
			out.Counts["chat"]++
		}
		// Below title matches: a word somewhere in a conversation is weak evidence.
		out.Hits = append(out.Hits, api.SearchHit{
			Target:  api.LinkTarget{Kind: api.LinkTargetKind("chat"), Id: &chatID, Anchor: &anchor, Title: m.ChatTitle, Href: &href},
			Snippet: snippet, Score: 0.05, Detail: &author, UpdatedAt: &at,
		})
	}
	s.fuseSemanticPaletteHits(ctx, ws, u.ID, text, kind, projectID, perKind, deref(req.Params.IncludeAgent), &out)
	return out, nil
}

// fuseSemanticPaletteHits blends local on-device semantic matches for Knowledge pages,
// Memories, and Chats into ⌘K Search using Reciprocal Rank Fusion (RRF), surfacing
// conceptual matches even when PostgreSQL lexical search returns zero hits.
func (s *Server) fuseSemanticPaletteHits(
	ctx context.Context,
	ws, userID uuid.UUID,
	query, kind string,
	projectID *uuid.UUID,
	perKind int,
	includeAgent bool,
	out *api.Search200JSONResponse,
) {
	if s.Semantic == nil || len(query) < 3 {
		return
	}
	want := func(k string) bool { return kind == "" || kind == k }

	// Track existing hits by (kind, id) so dual lexical+semantic hits receive an RRF boost
	// instead of duplicating rows.
	hitIdx := make(map[string]int, len(out.Hits))
	lexByKind := map[string][]semantic.RankedID{}
	for i, h := range out.Hits {
		if h.Target.Id == nil || (h.Target.Anchor != nil && *h.Target.Anchor != "") {
			continue
		}
		k := string(h.Target.Kind)
		if h.Target.Kind == api.LinkTargetKindArtifact && h.Target.ArtifactType != nil && *h.Target.ArtifactType == api.ArtifactTypeNote {
			k = "page"
		}
		key := k + ":" + h.Target.Id.String()
		if _, exists := hitIdx[key]; !exists {
			hitIdx[key] = i
			lexByKind[k] = append(lexByKind[k], semantic.RankedID{ID: *h.Target.Id, Score: float64(h.Score)})
		}
	}

	mergeKind := func(k string, semMatches []semantic.Match, buildHit func(m semantic.Match, score float32) api.SearchHit) {
		if len(semMatches) == 0 {
			return
		}
		semRanked := make([]semantic.RankedID, len(semMatches))
		semByID := make(map[uuid.UUID]semantic.Match, len(semMatches))
		for i, m := range semMatches {
			semRanked[i] = semantic.RankedID{ID: m.ID, Score: m.Score}
			semByID[m.ID] = m
		}
		fused := semantic.FuseRRF(lexByKind[k], semRanked, semantic.DefaultRRFK)
		added := 0
		for _, f := range fused {
			key := k + ":" + f.ID.String()
			// Scale RRF score (~0.015–0.033) into the palette's [0.1..1.2] range so dual hits rise cleanly.
			boost := float32(f.FusedScore * 30.0)
			if idx, ok := hitIdx[key]; ok {
				if f.SemanticRank > 0 {
					out.Hits[idx].Score += boost * 0.35
				}
				continue
			}
			if added >= perKind {
				continue
			}
			m, ok := semByID[f.ID]
			if !ok {
				continue
			}
			out.Hits = append(out.Hits, buildHit(m, boost))
			hitIdx[key] = len(out.Hits) - 1
			out.Counts[k]++
			added++
		}
	}

	if want("page") {
		if matches, err := s.Semantic.SearchPages(ctx, ws, &userID, includeAgent, projectID, query, perKind); err == nil {
			mergeKind("page", matches, func(m semantic.Match, score float32) api.SearchHit {
				id := m.ID
				artType := api.ArtifactTypeNote
				href := "/knowledge/" + id.String()
				path := m.Path
				detail := ""
				if i := strings.LastIndex(path, "/"); i > 0 {
					detail = path[:i]
				}
				at := m.SourceUpdated
				return api.SearchHit{
					Target:    api.LinkTarget{Kind: api.LinkTargetKindArtifact, ArtifactType: &artType, Id: &id, Title: m.Title, Path: &path, Href: &href},
					Snippet:   m.Snippet,
					Score:     score,
					Detail:    nonEmpty(detail),
					UpdatedAt: &at,
				}
			})
		}
	}
	if want("memory") {
		memOwner := memory.Owner{WorkspaceID: ws, UserID: userID, Scope: memory.ScopeAll}
		if matches, err := s.Semantic.SearchMemories(ctx, memOwner, "", nil, query, perKind); err == nil {
			mergeKind("memory", matches, func(m semantic.Match, score float32) api.SearchHit {
				id := m.ID
				href := "/settings/memory?focus=" + id.String()
				at := m.SourceUpdated
				return api.SearchHit{
					Target:    api.LinkTarget{Kind: api.LinkTargetKind("memory"), Id: &id, Title: m.Title, Href: &href},
					Snippet:   m.Snippet,
					Score:     score,
					Detail:    nonEmpty(m.MemoryType),
					UpdatedAt: &at,
				}
			})
		}
	}
	if want("chat") {
		if matches, err := s.Semantic.SearchChats(ctx, ws, userID, projectID, query, perKind); err == nil {
			mergeKind("chat", matches, func(m semantic.Match, score float32) api.SearchHit {
				id := m.ID
				href := "/chat/" + id.String()
				at := m.SourceUpdated
				detail := "Related chat"
				return api.SearchHit{
					Target:    api.LinkTarget{Kind: api.LinkTargetKind("chat"), Id: &id, Title: m.Title, Href: &href},
					Snippet:   m.Snippet,
					Score:     score,
					Detail:    &detail,
					UpdatedAt: &at,
				}
			})
		}
	}
	if want("library") {
		if matches, err := s.Semantic.SearchLibrary(ctx, ws, userID, query, perKind); err == nil {
			mergeKind("library", matches, func(m semantic.Match, score float32) api.SearchHit {
				id := m.ID
				href := "/library?item=" + id.String()
				at := m.SourceUpdated
				detail := m.Path
				if detail == "" {
					detail = "Library"
				}
				return api.SearchHit{
					Target:    api.LinkTarget{Kind: api.LinkTargetKind("library"), Id: &id, Title: m.Title, Href: &href},
					Snippet:   m.Snippet,
					Score:     score,
					Detail:    &detail,
					UpdatedAt: &at,
				}
			})
		}
	}
	fabricKinds := []struct {
		kind   string
		prefix string
		label  string
	}{
		{semantic.KindRecording, "/recorder?id=", "Recording"},
		{semantic.KindMail, "/mail?log=", "Mail"},
		{semantic.KindCalendar, "/calendar?event=", "Calendar"},
		{semantic.KindAnnotation, "/library?annotation=", "Highlight"},
		{semantic.KindSheet, "/sheets/", "Sheet"},
	}
	for _, fk := range fabricKinds {
		if !want(fk.kind) {
			continue
		}
		matches, err := s.Semantic.SearchWorkspace(ctx, semantic.WorkspaceSearchQuery{
			WorkspaceID:  ws,
			UserID:       userID,
			Query:        query,
			Kinds:        []string{fk.kind},
			IncludeAgent: includeAgent,
			Limit:        perKind,
		})
		if err != nil {
			continue
		}
		mergeKind(fk.kind, matches, func(m semantic.Match, score float32) api.SearchHit {
			id := m.ID
			href := fk.prefix + id.String()
			at := m.SourceUpdated
			detail := m.Path
			if detail == "" {
				detail = fk.label
			}
			return api.SearchHit{
				Target:    api.LinkTarget{Kind: api.LinkTargetKind(fk.kind), Id: &id, Title: m.Title, Href: &href},
				Snippet:   m.Snippet,
				Score:     score,
				Detail:    &detail,
				UpdatedAt: &at,
			}
		})
	}
}
