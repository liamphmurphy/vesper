package httpapi

import (
	"context"
	"encoding/json"
	"errors"
	"slices"
	"strconv"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/api"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/auth"
	"github.com/liamphmurphy/vesper/server/internal/harness"
	"github.com/liamphmurphy/vesper/server/internal/personas"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

// Chat endpoints (wiki: Architecture/ADR - Project chat sessions). Every
// lookup is scoped to the workspace and the creator: someone else's chat is a 404.

const chatPageSize = 50

// ownChat loads a chat the caller created, or ErrNotFound.
func (s *Server) ownChat(ctx context.Context, id uuid.UUID) (store.ChatSession, error) {
	u, _, ws := me(ctx)
	c, err := s.Q.GetChatSession(ctx, store.GetChatSessionParams{ID: id, WorkspaceID: ws})
	if errors.Is(err, pgx.ErrNoRows) || (err == nil && c.CreatedBy != u.ID) {
		return c, apperr.ErrNotFound
	}
	return c, err
}

// toChats renders chats with batched lookups (projects, agents, counts, errors).
// chatWorkspacePaths maps each chat's current run to the host folder holding
// its checkout, for the runs that have one.
func (s *Server) chatWorkspacePaths(ctx context.Context, chats []store.ChatSession) (map[uuid.UUID]string, error) {
	var runIDs []uuid.UUID
	for _, c := range chats {
		if c.CurrentRunID != nil {
			runIDs = append(runIDs, *c.CurrentRunID)
		}
	}
	out := map[uuid.UUID]string{}
	if len(runIDs) == 0 {
		return out, nil
	}
	rows, err := s.Q.RunWorkspaceHostPaths(ctx, runIDs)
	if err != nil {
		return nil, err
	}
	for _, r := range rows {
		out[r.ID] = r.Path
	}
	return out, nil
}

func (s *Server) toChats(ctx context.Context, chats []store.ChatSession) ([]api.ChatSession, error) {
	out := make([]api.ChatSession, 0, len(chats))
	if len(chats) == 0 {
		return out, nil
	}
	u, _, ws := me(ctx)
	wsDefaultRollover, err := s.Q.WorkspaceDefaultAutoRollover(ctx, ws)
	if err != nil {
		return nil, err
	}
	projects, err := s.Q.ListProjects(ctx, ws)
	if err != nil {
		return nil, err
	}
	agentRows, err := s.Q.ListAllAgents(ctx, ws)
	if err != nil {
		return nil, err
	}
	ids := make([]uuid.UUID, len(chats))
	var failed, personaIDs []uuid.UUID
	addPersona := func(id *uuid.UUID) {
		if id != nil && !slices.Contains(personaIDs, *id) {
			personaIDs = append(personaIDs, *id)
		}
	}
	for i, c := range chats {
		ids[i] = c.ID
		if c.State == "failed" {
			failed = append(failed, c.ID)
		}
		addPersona(c.PersonaID)
		addPersona(c.SpeakerPersonaID)
	}
	joined, err := s.Q.ChatParticipants(ctx, ids)
	if err != nil {
		return nil, err
	}
	guests := map[uuid.UUID][]uuid.UUID{}
	for _, j := range joined {
		guests[j.ChatID] = append(guests[j.ChatID], j.PersonaID)
		addPersona(&j.PersonaID)
	}
	personaRows := map[uuid.UUID]store.Persona{}
	if len(personaIDs) > 0 {
		// Only the caller's own personas; chats are listed for their creator.
		rows, err := s.Q.PersonasByIDs(ctx, store.PersonasByIDsParams{Ids: personaIDs, WorkspaceID: ws, UserID: u.ID})
		if err != nil {
			return nil, err
		}
		for _, p := range rows {
			personaRows[p.ID] = p
		}
	}
	counts := map[uuid.UUID]store.ChatMessageCountsRow{}
	rows, err := s.Q.ChatMessageCounts(ctx, ids)
	if err != nil {
		return nil, err
	}
	for _, r := range rows {
		counts[r.SessionID] = r
	}
	spaces, coordBySpace, err := s.chatSpaceRefs(ctx, chats)
	if err != nil {
		return nil, err
	}
	var budgetChatIDs []uuid.UUID
	for _, c := range chats {
		if c.ParentCoordinatorChatID != nil || c.TokenBudgetCap != nil {
			budgetChatIDs = append(budgetChatIDs, c.ID)
		}
	}
	tokensByChat := map[uuid.UUID]int64{}
	if len(budgetChatIDs) > 0 {
		tokRows, err := s.Q.ChatTokensByChatIDs(ctx, budgetChatIDs)
		if err != nil {
			return nil, err
		}
		for _, r := range tokRows {
			tokensByChat[r.ChatID] = r.TotalTokens
		}
	}
	paths, err := s.chatWorkspacePaths(ctx, chats)
	if err != nil {
		return nil, err
	}
	ctxTokens := map[uuid.UUID]int64{}
	var runIDs []uuid.UUID
	for _, c := range chats {
		if c.CurrentRunID != nil {
			runIDs = append(runIDs, *c.CurrentRunID)
		}
	}
	if len(runIDs) > 0 {
		tokRows, err := s.Q.RunContextTokens(ctx, runIDs)
		if err != nil {
			return nil, err
		}
		for _, r := range tokRows {
			ctxTokens[r.ID] = r.ContextTokens
		}
	}
	reasons := map[uuid.UUID]string{}
	if len(failed) > 0 {
		errs, err := s.Q.ChatLastErrors(ctx, failed)
		if err != nil {
			return nil, err
		}
		for _, e := range errs {
			reasons[e.SessionID] = e.BodyMd
		}
	}
	repositoryRows, err := s.Q.ChatRepositoriesForChats(ctx, ids)
	if err != nil {
		return nil, err
	}
	repositoriesByChat := map[uuid.UUID][]api.ChatRepository{}
	for _, r := range repositoryRows {
		repositoriesByChat[r.ChatID] = append(repositoriesByChat[r.ChatID], api.ChatRepository{RepoUrl: r.RepoUrl, Directory: r.Directory, WorkBranches: r.WorkBranches})
	}
	scheduledRows, err := s.Q.ScheduledTasksForChats(ctx, store.ScheduledTasksForChatsParams{WorkspaceID: ws, UserID: u.ID, ChatIds: ids})
	if err != nil {
		return nil, err
	}
	scheduledByChat := make(map[uuid.UUID]api.ChatScheduledTaskSummary, len(scheduledRows))
	for _, sr := range scheduledRows {
		weekdays := make([]int, len(sr.Weekdays))
		for j, d := range sr.Weekdays {
			weekdays[j] = int(d)
		}
		sum := api.ChatScheduledTaskSummary{
			Id:                 sr.ID,
			Name:               sr.Name,
			Enabled:            sr.Enabled,
			Frequency:          api.ChatScheduledTaskSummaryFrequency(sr.Frequency),
			Weekdays:           weekdays,
			MonthDay:           int(sr.MonthDay),
			AtTime:             sr.AtTime,
			Timezone:           sr.Timezone,
			Cron:               sr.Cron,
			NextRunAt:          sr.NextRunAt,
			FreshChatPerRun:    sr.FreshChatPerRun,
			FreshContextPerRun: sr.FreshContextPerRun,
			Revision:           int(sr.Revision),
			IsPersistentThread: sr.IsPersistentThread,
		}
		if sr.LastRunState != "" {
			st := api.ChatScheduledTaskSummaryLastRunState(sr.LastRunState)
			sum.LastRunState = &st
			at := sr.LastRunAt
			sum.LastRunAt = &at
		}
		if sr.LastRunError != "" {
			e := sr.LastRunError
			sum.LastRunError = &e
		}
		scheduledByChat[sr.ChatID] = sum
	}
	for _, c := range chats {
		item := api.ChatSession{
			Id: c.ID, Title: c.Title, Harness: api.Harness(c.Harness), Model: c.Model, State: api.ChatState(c.State),
			CurrentRunId: c.CurrentRunID, Archived: c.Archived, Revision: int(c.Revision), MessageCount: int(counts[c.ID].N), Unread: int(counts[c.ID].Unread),
			CreatedAt: c.CreatedAt, UpdatedAt: c.UpdatedAt, LastMessageAt: c.LastMessageAt, RepoUrl: c.RepoUrl,
		}
		repos := repositoriesByChat[c.ID]
		if repos == nil {
			repos = []api.ChatRepository{}
		}
		item.Repositories = &repos
		item.PendingRepoUrl = c.PendingRepoUrl
		if c.Temporary {
			item.Temporary = &c.Temporary
		}
		item.ParentChatId = c.ParentChatID
		item.ParentCoordinatorChatId = c.ParentCoordinatorChatID
		item.AnchorMessageId = c.AnchorMessageID
		if c.SpaceID != nil && coordBySpace[*c.SpaceID] == c.ID {
			t := true
			item.IsCoordinator = &t
		}
		if c.CoordinatorState != nil {
			st := api.SpaceCoordinatorState(*c.CoordinatorState)
			item.CoordinatorState = &st
		}
		if c.CoordinatorBrief != nil {
			item.CoordinatorBrief = c.CoordinatorBrief
		}
		if c.CoordinatorTier != nil {
			tier := api.SpaceCoordinatorTier(*c.CoordinatorTier)
			item.CoordinatorTier = &tier
		}
		if c.CoordinatorResolutionNote != nil {
			item.CoordinatorResolutionNote = c.CoordinatorResolutionNote
		}
		if c.TokenBudgetCap != nil {
			item.TokenBudgetCap = c.TokenBudgetCap
		}
		if c.ParentCoordinatorChatID != nil || c.TokenBudgetCap != nil {
			used := tokensByChat[c.ID]
			item.TokensUsed = &used
		}
		if c.BudgetPausedReason != nil {
			reason := api.ChatSessionBudgetPausedReason(*c.BudgetPausedReason)
			item.BudgetPausedReason = &reason
		}
		if c.SecondOpinion {
			item.SecondOpinion = &c.SecondOpinion
		}
		if c.RepoUrl != nil {
			item.WorkBranches = &c.WorkBranches
			// Only while it is still one of the creator's addresses (chats are
			// listed for their creator); otherwise the primary is used again.
			if c.CommitEmail != nil {
				if e, ok := auth.OwnEmail(u, *c.CommitEmail); ok {
					item.CommitEmail = &e
				}
			}
		}
		if c.Effort != "" {
			e := api.ChatEffort(c.Effort)
			item.Effort = &e
		}
		if c.AutoModel {
			item.AutoModel = &c.AutoModel
		}
		if c.ProjectID != nil {
			if i := slices.IndexFunc(projects, func(p store.Project) bool { return p.ID == *c.ProjectID }); i >= 0 {
				item.Project = &projects[i].Key
			}
		}
		if i := slices.IndexFunc(agentRows, func(a store.Agent) bool { return a.ID == c.AgentID }); i >= 0 {
			item.Agent = *toAgentRef(agentRows[i])
		}
		if c.PersonaID != nil {
			if p, ok := personaRows[*c.PersonaID]; ok {
				item.Persona = toPersonaSummary(p)
			}
		}
		// The host first, then the personas mentioned in; deleted ones drop out.
		parts := []api.PersonaSummary{}
		if item.Persona != nil {
			parts = append(parts, *item.Persona)
		}
		for _, id := range guests[c.ID] {
			if p, ok := personaRows[id]; ok && (c.PersonaID == nil || *c.PersonaID != id) {
				parts = append(parts, *toPersonaSummary(p))
			}
		}
		item.Participants = &parts
		if c.SpeakerPersonaID != nil {
			if p, ok := personaRows[*c.SpeakerPersonaID]; ok {
				item.Speaker = toPersonaSummary(p)
			}
		} else {
			item.Speaker = item.Persona
		}
		if c.CurrentRunID != nil {
			if p, ok := paths[*c.CurrentRunID]; ok {
				item.WorkspacePath = &p
			}
			if n := ctxTokens[*c.CurrentRunID]; n > 0 {
				item.ContextTokens = &n
			}
		}
		if c.CompactPending {
			item.CompactPending = &c.CompactPending
		}
		if c.CompactFocus != "" {
			item.CompactFocus = &c.CompactFocus
		}
		if c.AutoRolloverTokens != nil {
			item.AutoRolloverTokens = nullableOf(c.AutoRolloverTokens)
		}
		effRollover := runs.EffectiveChatAutoRolloverWithWorkspace(c, wsDefaultRollover, s.Runs.RolloverContextTokens)
		item.EffectiveAutoRolloverTokens = &effRollover
		if c.ForkedFromChatID != nil {
			item.ForkedFromChatId = nullUUID(c.ForkedFromChatID)
		}
		if c.ForkedFromMessageID != nil {
			item.ForkedFromMessageId = nullUUID(c.ForkedFromMessageID)
		}
		if r, ok := reasons[c.ID]; ok && c.State == "failed" {
			item.Error = &r
		}
		if c.SpaceID != nil {
			if sp, ok := spaces[*c.SpaceID]; ok {
				item.Space = &sp
			}
		}
		if st, ok := scheduledByChat[c.ID]; ok {
			copy := st
			item.ScheduledTask = &copy
		}
		out = append(out, item)
	}
	return out, nil
}

func (s *Server) toChat(ctx context.Context, c store.ChatSession) (api.ChatSession, error) {
	out, err := s.toChats(ctx, []store.ChatSession{c})
	if err != nil {
		return api.ChatSession{}, err
	}
	return out[0], nil
}

// toMessages renders messages; turn numbers and efforts come from the few runs involved.
func (s *Server) toMessages(ctx context.Context, msgs []store.ChatMessage) ([]api.ChatMessage, error) {
	u, _, _ := me(ctx)
	turnsByID := map[uuid.UUID]store.RunTurn{}
	seenRuns := map[uuid.UUID]bool{}
	for _, m := range msgs {
		if m.RunID == nil || m.RunTurnID == nil || seenRuns[*m.RunID] {
			continue
		}
		seenRuns[*m.RunID] = true
		turns, err := s.Q.ListTurns(ctx, *m.RunID)
		if err != nil {
			return nil, err
		}
		for _, t := range turns {
			turnsByID[t.ID] = t
		}
	}
	files, err := s.messageAttachments(ctx, msgs)
	if err != nil {
		return nil, err
	}
	msgIDs := make([]uuid.UUID, len(msgs))
	for i, m := range msgs {
		msgIDs[i] = m.ID
	}
	scheduledRunsByMsg := map[uuid.UUID]api.ChatMessageScheduledRun{}
	if len(msgIDs) > 0 {
		sRuns, err := s.Q.ScheduledRunsForMessages(ctx, msgIDs)
		if err != nil {
			return nil, err
		}
		for _, sr := range sRuns {
			if sr.TriggerMessageID == nil {
				continue
			}
			item := api.ChatMessageScheduledRun{
				Id:           sr.ID,
				TaskId:       sr.TaskID,
				Trigger:      api.ChatMessageScheduledRunTrigger(sr.Trigger),
				State:        api.ChatMessageScheduledRunState(sr.State),
				FreshContext: sr.FreshContext,
				StartedAt:    sr.StartedAt,
				FinishedAt:   sr.FinishedAt,
				CostMicros:   sr.CostMicros,
			}
			if sr.Error != "" {
				e := sr.Error
				item.Error = &e
			}
			scheduledRunsByMsg[*sr.TriggerMessageID] = item
		}
	}
	var personaIDs []uuid.UUID
	for _, m := range msgs {
		if m.PersonaID != nil && !slices.Contains(personaIDs, *m.PersonaID) {
			personaIDs = append(personaIDs, *m.PersonaID)
		}
	}
	authors := map[uuid.UUID]store.Persona{}
	if len(personaIDs) > 0 {
		_, _, ws := me(ctx)
		rows, err := s.Q.PersonasByIDs(ctx, store.PersonasByIDsParams{Ids: personaIDs, WorkspaceID: ws, UserID: u.ID})
		if err != nil {
			return nil, err
		}
		for _, p := range rows {
			authors[p.ID] = p
		}
	}
	out := make([]api.ChatMessage, 0, len(msgs))
	for _, m := range msgs {
		item := api.ChatMessage{Id: m.ID, Seq: int(m.Seq), Role: api.ChatMessageRole(m.Role), BodyMd: m.BodyMd, RunId: m.RunID, Model: m.Model, CreatedAt: m.CreatedAt}
		if m.Harness != nil {
			h := api.Harness(*m.Harness)
			item.Harness = &h
		}
		if m.RunTurnID != nil && (m.Role == "assistant" || m.Role == "system") {
			if t, ok := turnsByID[*m.RunTurnID]; ok {
				// A system message with a turn is how that turn ended (it failed), so the
				// chat can keep the turn's steps beside it.
				n := int(t.Seq)
				item.TurnSeq = &n
				if m.Role == "assistant" {
					setTurnEffort(&item, t)
				}
			}
		}
		refs, _ := recode[[]api.ChatContextRef](jsonOrEmpty(m.ContextRefs))
		cites, _ := recode[[]api.ChatCitation](jsonOrEmpty(m.Citations))
		item.ContextRefs, item.Citations = &refs, &cites
		if m.Role == "assistant" && len(m.CodeChanges) > 2 {
			if changes, err := recode[[]api.ChatCodeChange](m.CodeChanges); err == nil && len(changes) > 0 {
				item.CodeChanges = &changes
			}
		}
		if m.Role == "user" {
			item.Author = toUserRef(u)
		}
		item.GitBranch = m.GitBranch
		item.GitCommitSha = m.GitCommitSha
		if m.Role == "assistant" && len(m.ChecklistState) > 2 {
			if state := runs.ParseChecklistState(m.ChecklistState); len(state) > 0 {
				item.ChecklistState = &state
			}
		}
		if m.Role == "assistant" && len(m.SuggestedPrompts) > 2 {
			if prompts := runs.ParseSuggestedPrompts(m.SuggestedPrompts); len(prompts) > 0 {
				outPrompts := make([]api.ChatSuggestedPrompt, 0, len(prompts))
				for _, sp := range prompts {
					entry := api.ChatSuggestedPrompt{Label: sp.Label, Prompt: sp.Prompt}
					if sp.Subtitle != "" {
						sub := sp.Subtitle
						entry.Subtitle = &sub
					}
					outPrompts = append(outPrompts, entry)
				}
				item.SuggestedPrompts = &outPrompts
			}
		}
		if m.Bookmarked {
			b := true
			item.Bookmarked = &b
			item.BookmarkedAt = m.BookmarkedAt
		}
		if sr, ok := scheduledRunsByMsg[m.ID]; ok {
			copy := sr
			item.ScheduledRun = &copy
		}
		// Which persona wrote a reply; absent is the chat's host.
		if p, ok := authors[deref(m.PersonaID)]; ok && m.Role == "assistant" {
			item.Persona = toPersonaSummary(p)
		}
		// A user message always lists its attachments; an assistant message
		// only when it has generated files.
		if attached := files[m.ID]; m.Role == "user" || len(attached) > 0 {
			if attached == nil {
				attached = []api.ChatAttachment{}
			}
			item.Attachments = &attached
		}
		if len(m.Usage) > 0 {
			var usage harness.Usage
			if json.Unmarshal(m.Usage, &usage) == nil && m.Role == "assistant" {
				in, outTok, cost := usage.InputTokens, usage.OutputTokens, float32(usage.CostUSD)
				item.InputTokens, item.OutputTokens, item.CostUsd = &in, &outTok, &cost
				var saved map[string]json.RawMessage
				_ = json.Unmarshal(m.Usage, &saved)
				reported := usage.CacheReportedInputTokens
				legacySupported := m.Harness != nil && (*m.Harness == "codex" || *m.Harness == "claude-code")
				if _, modern := saved["cache_reported_input_tokens"]; !modern && legacySupported && saved["cached_tokens"] != nil && (usage.SessionInputTokens > 0 || usage.CostSource == "harness") {
					reported = usage.InputTokens
				}
				cached, uncached, unknown := cacheBreakdown(in, usage.CachedTokens, reported)
				item.CachedInputTokens, item.UncachedInputTokens, item.UnreportedInputTokens = &cached, &uncached, &unknown
			}
		}
		out = append(out, item)
	}
	return out, nil
}

// setTurnEffort shows the effort the reply's turn ran at and, when Vesper
// picked it, the level it aimed for and the rules that raised it.
func setTurnEffort(item *api.ChatMessage, t store.RunTurn) {
	if t.Effort != nil {
		e := api.ChatEffort(*t.Effort)
		item.Effort = &e
	}
	if t.EffortLevel == nil {
		return
	}
	level := api.ChatMessageEffortLevel(*t.EffortLevel)
	item.EffortLevel = &level
	if len(t.EffortReasons) > 0 {
		reasons := make([]api.ChatMessageEffortReasons, len(t.EffortReasons))
		for i, r := range t.EffortReasons {
			reasons[i] = api.ChatMessageEffortReasons(r)
		}
		item.EffortReasons = &reasons
	}
}

// jsonOrEmpty keeps recode working on a NULL-ish column.
func jsonOrEmpty(raw json.RawMessage) json.RawMessage {
	if len(raw) == 0 {
		return json.RawMessage("[]")
	}
	return raw
}

func (s *Server) ListChatModels(ctx context.Context, _ api.ListChatModelsRequestObject) (api.ListChatModelsResponseObject, error) {
	_, _, ws := me(ctx)
	list, err := s.Runs.ChatCatalog().ListWaiting(ctx, s.Q, ws)
	if err != nil {
		return nil, err
	}
	out := make(api.ListChatModels200JSONResponse, 0, len(list))
	for _, h := range list {
		caps := agentdef.CapsOf(h.Harness)
		apiCaps := api.HarnessCapabilities{
			Steer:            caps.Steer,
			SearchResultUrls: caps.SearchResultURLs,
			NativeCost:       caps.NativeCost,
			NativeSkills:     caps.SkillsDir != "",
			Vision:           caps.Vision,
			Subagents:        caps.Subagents,
			OfflineTier:      !caps.FullTier,
		}
		item := api.ChatHarnessModels{
			Harness:      api.Harness(h.Harness),
			Label:        h.Label,
			Available:    h.Available,
			Capabilities: &apiCaps,
			Models:       make([]api.ChatModel, len(h.Models)),
		}
		if h.Checking {
			item.Checking = &h.Checking
		}
		if h.UnavailableReason != "" {
			reason := h.UnavailableReason
			item.UnavailableReason = &reason
		}
		for i, m := range h.Models {
			item.Models[i] = api.ChatModel{Id: m.ID, Label: m.Label, Default: m.Default, Efforts: make([]api.ChatEffort, len(m.Efforts))}
			for j, e := range m.Efforts {
				item.Models[i].Efforts[j] = api.ChatEffort(e)
			}
			if m.DefaultEffort != "" {
				e := api.ChatEffort(m.DefaultEffort)
				item.Models[i].DefaultEffort = &e
			}
		}
		out = append(out, item)
	}
	return out, nil
}

func (s *Server) ListChats(ctx context.Context, req api.ListChatsRequestObject) (api.ListChatsResponseObject, error) {
	u, _, ws := me(ctx)
	offset := deref(req.Params.Offset)
	if offset < 0 || offset > 100000 {
		return nil, apperr.Invalid("offset", "must be between 0 and 100000")
	}
	spaceFilter, spaceID, err := s.chatSpaceFilter(ctx, req.Params.Space)
	if err != nil {
		return nil, err
	}
	filter, personaID, err := s.chatPersonaFilter(ctx, req.Params.PersonaId, spaceFilter != "none")
	if err != nil {
		return nil, err
	}
	chats, err := s.Q.ListChatsForUser(ctx, store.ListChatsForUserParams{
		WorkspaceID: ws, CreatedBy: u.ID, Archived: deref(req.Params.Archived), ScheduledOnly: deref(req.Params.Scheduled), ProjectKey: req.Params.Project,
		PersonaFilter: filter, PersonaID: personaID, SpaceFilter: spaceFilter, SpaceID: spaceID, RowOffset: int32(offset), RowLimit: chatPageSize + 1,
	})
	if err != nil {
		return nil, err
	}
	more := len(chats) > chatPageSize
	if more {
		chats = chats[:chatPageSize]
	}
	items, err := s.toChats(ctx, chats)
	if err != nil {
		return nil, err
	}
	if spaceID != nil {
		if err := s.chatPreviews(ctx, items); err != nil {
			return nil, err
		}
	}
	return api.ListChats200JSONResponse{Chats: items, HasMore: more}, nil
}

// chatPersonaFilter resolves GET /chats?persona_id= to ListChatsForUser's
// filter: `all`, `none`, or one of the caller's personas. Omitted means `all`
// when listing chats in a space (or across all spaces), and otherwise the
// caller's default persona (or `none` when they have no default).
func (s *Server) chatPersonaFilter(ctx context.Context, raw *string, inSpace bool) (string, *uuid.UUID, error) {
	o := personaOwner(ctx)
	if raw == nil {
		if inSpace {
			return "all", nil, nil
		}
		p, err := s.personas().Default(ctx, o)
		if err != nil || p == nil {
			return "none", nil, err
		}
		return "id", &p.ID, nil
	}
	switch *raw {
	case "all", "none":
		return *raw, nil, nil
	}
	id, err := uuid.Parse(*raw)
	if err != nil {
		return "", nil, apperr.Invalid("persona_id", "must be a persona id, all or none")
	}
	if _, err := s.personas().Get(ctx, o, id); errors.Is(err, apperr.ErrNotFound) {
		return "", nil, apperr.Invalid("persona_id", "unknown persona")
	} else if err != nil {
		return "", nil, err
	}
	return "id", &id, nil
}

// toMessageInput converts the contract's message body.
func toMessageInput(b api.NewChatMessage) (runs.ChatMessageInput, error) {
	in := runs.ChatMessageInput{Body: b.Body, Model: deref(b.Model), Research: b.Research != nil && *b.Research, Voice: b.Voice != nil && *b.Voice}
	if b.Harness != nil {
		in.Harness = string(*b.Harness)
	}
	if b.Effort != nil {
		in.Effort = string(*b.Effort)
	}
	if b.ContextRefs != nil {
		refs, err := recode[[]runs.ChatContextRef](*b.ContextRefs)
		if err != nil {
			return in, err
		}
		in.ContextRefs = refs
	}
	if b.AttachmentIds != nil {
		in.AttachmentIDs = *b.AttachmentIds
	}
	return in, nil
}

func (s *Server) CreateChat(ctx context.Context, req api.CreateChatRequestObject) (api.CreateChatResponseObject, error) {
	u, _, ws := me(ctx)
	if req.Body == nil {
		return nil, apperr.Invalid("body", "required")
	}
	b := req.Body
	in := runs.ChatInput{Project: deref(b.Project), Title: deref(b.Title), Model: deref(b.Model), PersonaID: b.PersonaId, RepoURL: deref(b.RepoUrl), RepoURLs: b.RepoUrls, NoRepo: deref(b.NoRepo), TaskID: b.TaskId, Hidden: deref(b.Hidden), Temporary: deref(b.Temporary), SpaceID: b.SpaceId, CommitEmail: deref(b.CommitEmail)}
	if b.Harness != nil {
		in.Harness = string(*b.Harness)
	}
	if b.Effort != nil {
		in.Effort = string(*b.Effort)
	}
	if b.Message != nil {
		m, err := toMessageInput(*b.Message)
		if err != nil {
			return nil, err
		}
		in.Message = &m
	}
	chat, err := s.Runs.StartChat(ctx, ws, u.ID, in)
	if err != nil {
		return nil, err
	}
	out, err := s.toChat(ctx, chat)
	return api.CreateChat201JSONResponse(out), err
}

func (s *Server) GetChat(ctx context.Context, req api.GetChatRequestObject) (api.GetChatResponseObject, error) {
	c, err := s.ownChat(ctx, req.Id)
	if err != nil {
		return nil, err
	}
	out, err := s.toChat(ctx, c)
	return api.GetChat200JSONResponse(out), err
}

func (s *Server) UpdateChat(ctx context.Context, req api.UpdateChatRequestObject) (api.UpdateChatResponseObject, error) {
	u, _, ws := me(ctx)
	if req.Body == nil {
		return nil, apperr.Invalid("body", "required")
	}
	if req.Body.Revision < 1 || req.Body.Revision > 2147483647 {
		return nil, apperr.Invalid("revision", "invalid revision")
	}
	patch := runs.ChatPatchInput{
		Revision: int32(req.Body.Revision),
		Title:    req.Body.Title,
		Archived: req.Body.Archived,
		Project:  req.Body.Project,
		Space:    req.Body.SpaceId,
	}
	if req.Body.AutoRolloverTokens.IsSpecified() {
		patch.AutoRolloverSet = true
		if !req.Body.AutoRolloverTokens.IsNull() {
			v := req.Body.AutoRolloverTokens.MustGet()
			patch.AutoRolloverTokens = &v
		}
	}
	c, err := s.Runs.UpdateChat(ctx, ws, u.ID, req.Id, patch)
	if err != nil {
		return nil, err
	}
	out, err := s.toChat(ctx, c)
	return api.UpdateChat200JSONResponse(out), err
}

func (s *Server) SetChatCommitEmail(ctx context.Context, req api.SetChatCommitEmailRequestObject) (api.SetChatCommitEmailResponseObject, error) {
	u, _, ws := me(ctx)
	if req.Body == nil {
		return nil, apperr.Invalid("body", "required")
	}
	c, err := s.Runs.SetChatCommitEmail(ctx, ws, u.ID, req.Id, req.Body.Email)
	if err != nil {
		return nil, err
	}
	out, err := s.toChat(ctx, c)
	return api.SetChatCommitEmail200JSONResponse(out), err
}

// ListChatSuggestions returns the person's conversation starters: none until
// the runner has written a batch, or once the last one is too old.
func (s *Server) ListChatSuggestions(ctx context.Context, _ api.ListChatSuggestionsRequestObject) (api.ListChatSuggestionsResponseObject, error) {
	u, _, ws := me(ctx)
	out := api.ListChatSuggestions200JSONResponse{Suggestions: []api.ChatSuggestion{}}
	items, err := s.Q.GetChatSuggestions(ctx, store.GetChatSuggestionsParams{WorkspaceID: ws, UserID: u.ID})
	if errors.Is(err, pgx.ErrNoRows) {
		return out, nil
	}
	if err != nil {
		return nil, err
	}
	if err := json.Unmarshal(items, &out.Suggestions); err != nil {
		return nil, err
	}
	return out, nil
}

func (s *Server) DeleteChat(ctx context.Context, req api.DeleteChatRequestObject) (api.DeleteChatResponseObject, error) {
	u, _, ws := me(ctx)
	if err := s.Runs.DeleteChat(ctx, ws, u.ID, req.Id); err != nil {
		return nil, err
	}
	return api.DeleteChat204Response{}, nil
}

func (s *Server) ListChatMessages(ctx context.Context, req api.ListChatMessagesRequestObject) (api.ListChatMessagesResponseObject, error) {
	c, err := s.ownChat(ctx, req.Id)
	if err != nil {
		return nil, err
	}
	limit := 100
	if req.Params.Limit != nil {
		limit = *req.Params.Limit
	}
	if limit < 1 || limit > 1000 {
		return nil, apperr.Invalid("limit", "must be between 1 and 1000")
	}
	if req.Params.After != nil && *req.Params.After < 0 {
		return nil, apperr.Invalid("after", "must be 0 or more")
	}
	if req.Params.Before != nil && *req.Params.Before < 1 {
		return nil, apperr.Invalid("before", "must be 1 or more")
	}
	p := store.PageChatMessagesParams{SessionID: c.ID, RowLimit: int32(limit)}
	if req.Params.After != nil {
		v := int64(*req.Params.After)
		p.AfterSeq = &v
	}
	if req.Params.Before != nil {
		v := int64(*req.Params.Before)
		p.BeforeSeq = &v
	}
	// Without `after`, return the newest page (before the cursor); with it,
	// everything newer, oldest first.
	p.NewestFirst = p.AfterSeq == nil
	rows, err := s.Q.PageChatMessages(ctx, p)
	if err != nil {
		return nil, err
	}
	if p.NewestFirst {
		slices.Reverse(rows)
	}
	msgs, err := s.toMessages(ctx, rows)
	if err != nil {
		return nil, err
	}
	return api.ListChatMessages200JSONResponse{Messages: msgs, HasMore: len(rows) > 0 && rows[0].Seq > 1}, nil
}

func (s *Server) PostChatMessage(ctx context.Context, req api.PostChatMessageRequestObject) (api.PostChatMessageResponseObject, error) {
	u, _, ws := me(ctx)
	if req.Body == nil {
		return nil, apperr.Invalid("body", "required")
	}
	in, err := toMessageInput(*req.Body)
	if err != nil {
		return nil, err
	}
	msg, err := s.Runs.PostChatMessage(ctx, ws, u.ID, req.Id, in)
	if err != nil {
		return nil, err
	}
	c, err := s.ownChat(ctx, req.Id)
	if err != nil {
		return nil, err
	}
	chat, err := s.toChat(ctx, c)
	if err != nil {
		return nil, err
	}
	msgs, err := s.toMessages(ctx, []store.ChatMessage{msg})
	if err != nil {
		return nil, err
	}
	return api.PostChatMessage202JSONResponse{Chat: chat, Message: msgs[0]}, nil
}

func (s *Server) CancelChatTurn(ctx context.Context, req api.CancelChatTurnRequestObject) (api.CancelChatTurnResponseObject, error) {
	u, _, ws := me(ctx)
	c, err := s.Runs.CancelChat(ctx, ws, u.ID, req.Id)
	if err != nil {
		return nil, err
	}
	out, err := s.toChat(ctx, c)
	return api.CancelChatTurn200JSONResponse(out), err
}

func (s *Server) CompactChat(ctx context.Context, req api.CompactChatRequestObject) (api.CompactChatResponseObject, error) {
	u, _, ws := me(ctx)
	var focus string
	if req.Body != nil && req.Body.Focus != nil {
		focus = *req.Body.Focus
	}
	c, err := s.Runs.CompactChat(ctx, ws, u.ID, req.Id, focus)
	if err != nil {
		return nil, err
	}
	out, err := s.toChat(ctx, c)
	return api.CompactChat200JSONResponse(out), err
}

func (s *Server) ForkChat(ctx context.Context, req api.ForkChatRequestObject) (api.ForkChatResponseObject, error) {
	u, _, ws := me(ctx)
	if req.Body == nil {
		return nil, apperr.Invalid("body", "required")
	}
	c, err := s.Runs.ForkChat(ctx, ws, u.ID, req.Id, runs.ForkChatInput{
		MessageID:  req.Body.MessageId,
		Title:      deref(req.Body.Title),
		BranchRepo: deref(req.Body.BranchRepo),
		BranchName: deref(req.Body.BranchName),
	})
	if err != nil {
		return nil, err
	}
	out, err := s.toChat(ctx, c)
	return api.ForkChat201JSONResponse(out), err
}

func (s *Server) toProposals(ctx context.Context, rows []store.PersonaProposal) ([]api.PersonaProposal, error) {
	u, _, ws := me(ctx)
	var ids []uuid.UUID
	for _, r := range rows {
		for _, id := range []*uuid.UUID{r.ProposedBy, r.PersonaID} {
			if id != nil && !slices.Contains(ids, *id) {
				ids = append(ids, *id)
			}
		}
	}
	pids := make([]uuid.UUID, len(rows))
	for i, r := range rows {
		pids[i] = r.ID
	}
	avatars, err := runs.PersonaProposalAvatars(ctx, s.Q, pids)
	if err != nil {
		return nil, err
	}
	byID := map[uuid.UUID]store.Persona{}
	if len(ids) > 0 {
		ps, err := s.Q.PersonasByIDs(ctx, store.PersonasByIDsParams{Ids: ids, WorkspaceID: ws, UserID: u.ID})
		if err != nil {
			return nil, err
		}
		for _, p := range ps {
			byID[p.ID] = p
		}
	}
	out := make([]api.PersonaProposal, 0, len(rows))
	for _, r := range rows {
		suggestFollowups := r.SuggestFollowups
		item := api.PersonaProposal{
			Id: r.ID, ChatId: r.ChatID, Name: r.Name, Tone: api.PersonaTone(r.Tone), Color: r.Color, CustomInstructions: r.CustomInstructions,
			Reason: r.Reason, State: api.PersonaProposalState(r.State), CharacterSvg: r.CharacterSvg, SuggestFollowups: &suggestFollowups, CreatedAt: r.CreatedAt, DecidedAt: r.DecidedAt,
		}
		if p, ok := byID[deref(r.ProposedBy)]; ok {
			item.ProposedBy = toPersonaSummary(p)
		}
		if p, ok := byID[deref(r.PersonaID)]; ok {
			item.Persona = toPersonaSummary(p)
		}
		if a, ok := avatars[r.ID]; ok {
			state := api.PersonaProposalAvatarState(a.AvatarState)
			item.AvatarState = &state
			item.AvatarAttachmentId = a.AttachmentID
		}
		out = append(out, item)
	}
	return out, nil
}

func (s *Server) ListPersonaProposals(ctx context.Context, req api.ListPersonaProposalsRequestObject) (api.ListPersonaProposalsResponseObject, error) {
	u, _, ws := me(ctx)
	rows, err := s.Runs.ListPersonaProposals(ctx, ws, u.ID, req.Id)
	if err != nil {
		return nil, err
	}
	out, err := s.toProposals(ctx, rows)
	return api.ListPersonaProposals200JSONResponse{Proposals: out}, err
}

func (s *Server) DecidePersonaProposal(ctx context.Context, req api.DecidePersonaProposalRequestObject) (api.DecidePersonaProposalResponseObject, error) {
	u, _, ws := me(ctx)
	if req.Body == nil || !req.Body.Decision.Valid() {
		return nil, apperr.Invalid("decision", "must be approve or decline")
	}
	var pngBytes []byte
	var pngCT string
	if req.Body.Decision == api.DecidePersonaProposalJSONBodyDecisionApprove && req.Body.FallbackPngBase64 != nil {
		var err error
		if pngBytes, pngCT, err = decodeFallbackPNG(req.Body.FallbackPngBase64); err != nil {
			return nil, err
		}
	}
	d, err := s.Runs.DecidePersonaProposal(ctx, ws, u.ID, req.Id, req.ProposalId, req.Body.Decision == api.DecidePersonaProposalJSONBodyDecisionApprove)
	if err != nil {
		return nil, err
	}
	if d.Avatar != nil && d.Proposal.PersonaID != nil {
		// The persona exists now whatever happens here: a picture that can't
		// be stored leaves it without an avatar, which the person can add in
		// Manage personas.
		if err := s.avatarFromAttachment(ctx, personaOwner(ctx), *d.Proposal.PersonaID, *d.Avatar); err != nil {
			s.Log.Warn("proposed persona avatar", "proposal", d.Proposal.ID, "err", err)
		}
	} else if d.Proposal.CharacterSvg != nil && d.Proposal.PersonaID != nil && len(pngBytes) > 0 {
		if err := s.storeCharacterFallback(ctx, personaOwner(ctx), *d.Proposal.PersonaID, pngBytes, pngCT); err != nil {
			s.Log.Warn("proposed persona character fallback", "proposal", d.Proposal.ID, "err", err)
		}
	}
	out, err := s.toProposals(ctx, []store.PersonaProposal{d.Proposal})
	if err != nil {
		return nil, err
	}
	return api.DecidePersonaProposal200JSONResponse(out[0]), nil
}

func (s *Server) toCharacterProposals(ctx context.Context, rows []store.PersonaCharacterProposal) ([]api.PersonaCharacterProposal, error) {
	u, _, ws := me(ctx)
	var ids []uuid.UUID
	for _, r := range rows {
		if r.ProposedBy != nil && !slices.Contains(ids, *r.ProposedBy) {
			ids = append(ids, *r.ProposedBy)
		}
		if !slices.Contains(ids, r.TargetPersonaID) {
			ids = append(ids, r.TargetPersonaID)
		}
	}
	byID := map[uuid.UUID]store.Persona{}
	if len(ids) > 0 {
		ps, err := s.Q.PersonasByIDs(ctx, store.PersonasByIDsParams{Ids: ids, WorkspaceID: ws, UserID: u.ID})
		if err != nil {
			return nil, err
		}
		for _, p := range ps {
			byID[p.ID] = p
		}
	}
	out := make([]api.PersonaCharacterProposal, 0, len(rows))
	for _, r := range rows {
		target := api.PersonaSummary{Id: r.TargetPersonaID, Name: "Persona", Color: personas.DefaultColor}
		if p, ok := byID[r.TargetPersonaID]; ok {
			target = *toPersonaSummary(p)
		}
		item := api.PersonaCharacterProposal{
			Id: r.ID, ChatId: r.ChatID, TargetPersona: target, CharacterSvg: r.CharacterSvg,
			Summary: r.Summary, State: api.PersonaCharacterProposalState(r.State),
			CreatedAt: r.CreatedAt, DecidedAt: r.DecidedAt,
		}
		if p, ok := byID[deref(r.ProposedBy)]; ok {
			item.ProposedBy = toPersonaSummary(p)
		}
		out = append(out, item)
	}
	return out, nil
}

func (s *Server) ListPersonaCharacterProposals(ctx context.Context, req api.ListPersonaCharacterProposalsRequestObject) (api.ListPersonaCharacterProposalsResponseObject, error) {
	u, _, ws := me(ctx)
	rows, err := s.Runs.ListPersonaCharacterProposals(ctx, ws, u.ID, req.Id)
	if err != nil {
		return nil, err
	}
	out, err := s.toCharacterProposals(ctx, rows)
	return api.ListPersonaCharacterProposals200JSONResponse{Proposals: out}, err
}

func (s *Server) DecidePersonaCharacterProposal(ctx context.Context, req api.DecidePersonaCharacterProposalRequestObject) (api.DecidePersonaCharacterProposalResponseObject, error) {
	u, _, ws := me(ctx)
	if req.Body == nil || !req.Body.Decision.Valid() {
		return nil, apperr.Invalid("decision", "must be approve or decline")
	}
	var pngBytes []byte
	var pngCT string
	if req.Body.Decision == api.DecidePersonaCharacterProposalJSONBodyDecisionApprove && req.Body.FallbackPngBase64 != nil {
		var err error
		if pngBytes, pngCT, err = decodeFallbackPNG(req.Body.FallbackPngBase64); err != nil {
			return nil, err
		}
	}
	d, err := s.Runs.DecidePersonaCharacterProposal(ctx, ws, u.ID, req.Id, req.ProposalId, req.Body.Decision == api.DecidePersonaCharacterProposalJSONBodyDecisionApprove)
	if err != nil {
		return nil, err
	}
	s.deleteAvatarBlob(ctx, d.OldAvatarKey)
	if d.Proposal.State == "approved" && len(pngBytes) > 0 {
		if err := s.storeCharacterFallback(ctx, personaOwner(ctx), d.Target.ID, pngBytes, pngCT); err != nil {
			s.Log.Warn("approved persona character fallback", "proposal", d.Proposal.ID, "err", err)
		}
	}
	out, err := s.toCharacterProposals(ctx, []store.PersonaCharacterProposal{d.Proposal})
	if err != nil {
		return nil, err
	}
	return api.DecidePersonaCharacterProposal200JSONResponse(out[0]), nil
}

func (s *Server) UpdateChatMessageChecklist(ctx context.Context, req api.UpdateChatMessageChecklistRequestObject) (api.UpdateChatMessageChecklistResponseObject, error) {
	if req.Body == nil {
		return nil, apperr.Invalid("body", "required")
	}
	if req.Body.Index < 0 || req.Body.Index > 500 {
		return nil, apperr.Invalid("index", "must be between 0 and 500")
	}
	if _, err := s.ownChat(ctx, req.Id); err != nil {
		return nil, err
	}
	msg, err := s.Q.GetChatMessageByID(ctx, store.GetChatMessageByIDParams{ID: req.MessageId, SessionID: req.Id})
	if errors.Is(err, pgx.ErrNoRows) {
		return nil, apperr.ErrNotFound
	}
	if err != nil {
		return nil, err
	}
	if msg.Role != "assistant" {
		return nil, apperr.Invalid("message_id", "only assistant message checklists can be updated")
	}
	state := runs.ParseChecklistState(msg.ChecklistState)
	if state == nil {
		state = map[string]bool{}
	}
	state[strconv.Itoa(req.Body.Index)] = req.Body.Checked
	raw, err := json.Marshal(state)
	if err != nil {
		return nil, err
	}
	updated, err := s.Q.SetChatMessageChecklistState(ctx, store.SetChatMessageChecklistStateParams{
		ID:             msg.ID,
		SessionID:      req.Id,
		ChecklistState: raw,
	})
	if err != nil {
		return nil, err
	}
	finalState := runs.ParseChecklistState(updated.ChecklistState)
	if finalState == nil {
		finalState = map[string]bool{}
	}
	return api.UpdateChatMessageChecklist200JSONResponse{
		MessageId:      updated.ID,
		ChecklistState: finalState,
	}, nil
}

func (s *Server) UpdateChatMessageBookmark(ctx context.Context, req api.UpdateChatMessageBookmarkRequestObject) (api.UpdateChatMessageBookmarkResponseObject, error) {
	if req.Body == nil {
		return nil, apperr.Invalid("body", "required")
	}
	if _, err := s.ownChat(ctx, req.Id); err != nil {
		return nil, err
	}
	msg, err := s.Q.GetChatMessageByID(ctx, store.GetChatMessageByIDParams{ID: req.MessageId, SessionID: req.Id})
	if errors.Is(err, pgx.ErrNoRows) {
		return nil, apperr.ErrNotFound
	}
	if err != nil {
		return nil, err
	}
	if msg.Role == "system" {
		return nil, apperr.Invalid("message_id", "system messages cannot be bookmarked")
	}
	updated, err := s.Q.SetChatMessageBookmark(ctx, store.SetChatMessageBookmarkParams{
		ID:         msg.ID,
		SessionID:  req.Id,
		Bookmarked: req.Body.Bookmarked,
	})
	if err != nil {
		return nil, err
	}
	return api.UpdateChatMessageBookmark200JSONResponse{
		MessageId:    updated.ID,
		Bookmarked:   updated.Bookmarked,
		BookmarkedAt: updated.BookmarkedAt,
	}, nil
}
