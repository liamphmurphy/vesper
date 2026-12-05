package httpapi

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"strings"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/api"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/pushreq"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/secrets"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/wiki"
)

type missionPushRequestItem struct {
	api.PushRequest
	ChatID    uuid.UUID  `json:"chat_id"`
	ChatTitle string     `json:"chat_title"`
	SpaceID   *uuid.UUID `json:"space_id,omitempty"`
}

type missionClearRequest struct {
	Scope              string    `json:"scope"`
	InboxIDs           *[]string `json:"inbox_ids,omitempty"`
	PushRequestIDs     *[]string `json:"push_request_ids,omitempty"`
	KnowledgeReviewIDs *[]string `json:"knowledge_review_ids,omitempty"`
	MailTriageIDs      *[]string `json:"mail_triage_ids,omitempty"`
}

type missionClearResponse struct {
	ClearedTotal              int      `json:"cleared_total"`
	InboxClearedIDs           []string `json:"inbox_cleared_ids"`
	PushRequestsDeclined      int      `json:"push_requests_declined"`
	KnowledgeReviewsDismissed int      `json:"knowledge_reviews_dismissed"`
	MailTriageClearedIDs      []string `json:"mail_triage_cleared_ids"`
}

// missionRoutes mounts endpoints used by the cross-space Mission Control
// cockpit (pending PR push requests across all chats and bulk queue clearing).
func (s *Server) missionRoutes(mux *http.ServeMux) {
	mux.HandleFunc("GET /api/v1/mission/push-requests", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		rows, err := s.Q.ListPendingPushRequests(r.Context(), store.ListPendingPushRequestsParams{
			WorkspaceID: ws,
			UserID:      u.ID,
		})
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		base := make([]store.PushRequest, len(rows))
		for i, row := range rows {
			base[i] = store.PushRequest{
				ID:          row.ID,
				WorkspaceID: row.WorkspaceID,
				UserID:      row.UserID,
				ChatID:      row.ChatID,
				RunID:       row.RunID,
				TurnID:      row.TurnID,
				MessageID:   row.MessageID,
				PersonaID:   row.PersonaID,
				AgentID:     row.AgentID,
				RepoUrl:     row.RepoUrl,
				Branch:      row.Branch,
				BaseBranch:  row.BaseBranch,
				BaseSha:     row.BaseSha,
				HeadSha:     row.HeadSha,
				StagingRef:  row.StagingRef,
				Title:       row.Title,
				Body:        row.Body,
				Draft:       row.Draft,
				State:       row.State,
				Auto:        row.Auto,
				PrUrl:       row.PrUrl,
				PrNumber:    row.PrNumber,
				PrState:     row.PrState,
				Error:       row.Error,
				Commits:     row.Commits,
				Files:       row.Files,
				CreatedAt:   row.CreatedAt,
				DecidedAt:   row.DecidedAt,
			}
		}
		converted, err := s.toPushRequests(r.Context(), ws, base)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		items := make([]missionPushRequestItem, len(rows))
		for i, row := range rows {
			items[i] = missionPushRequestItem{
				PushRequest: converted[i],
				ChatID:      row.ChatID,
				ChatTitle:   row.ChatTitle,
				SpaceID:     row.SpaceID,
			}
		}
		w.Header().Set("Content-Type", "application/json")
		w.Header().Set("Cache-Control", "no-store")
		_ = json.NewEncoder(w).Encode(map[string]any{"requests": items})
	})

	mux.HandleFunc("POST /api/v1/mission/clear", func(w http.ResponseWriter, r *http.Request) {
		u, _, ws := me(r.Context())
		var in missionClearRequest
		if r.Body != nil {
			err := json.NewDecoder(r.Body).Decode(&in)
			if err != nil && !errors.Is(err, io.EOF) {
				s.responseError(w, r, apperr.Invalid("body", "invalid JSON body"))
				return
			}
		}
		resp, err := s.clearMissionQueue(r.Context(), ws, u.ID, in)
		if err != nil {
			s.responseError(w, r, err)
			return
		}
		w.Header().Set("Content-Type", "application/json")
		w.Header().Set("Cache-Control", "no-store")
		_ = json.NewEncoder(w).Encode(resp)
	})
}

func parseMissionUUIDSet(raw *[]string, field string) (map[uuid.UUID]struct{}, []uuid.UUID, error) {
	if raw == nil {
		return nil, nil, nil
	}
	if len(*raw) > 500 {
		return nil, nil, apperr.Invalid(field, "at most 500 ids")
	}
	set := make(map[uuid.UUID]struct{}, len(*raw))
	list := make([]uuid.UUID, 0, len(*raw))
	for _, s := range *raw {
		id, err := uuid.Parse(strings.TrimSpace(s))
		if err != nil {
			return nil, nil, apperr.Invalid(field, "invalid UUID %q", s)
		}
		if _, dup := set[id]; dup {
			continue
		}
		set[id] = struct{}{}
		list = append(list, id)
	}
	return set, list, nil
}

func (s *Server) clearMissionQueue(ctx context.Context, ws, userID uuid.UUID, in missionClearRequest) (missionClearResponse, error) {
	scope := strings.ToLower(strings.TrimSpace(in.Scope))
	if scope == "" {
		scope = "all"
	}
	switch scope {
	case "all", "inbox", "pushes", "knowledge", "mail":
	default:
		return missionClearResponse{}, apperr.Invalid("scope", "must be all, inbox, pushes, knowledge, or mail")
	}

	out := missionClearResponse{
		InboxClearedIDs:      []string{},
		MailTriageClearedIDs: []string{},
	}

	// 1. Inbox items (mark read/done; non-destructive and reversible).
	if in.InboxIDs != nil || scope == "all" || scope == "inbox" {
		cleared, err := s.readAllInbox(ctx, ws, userID, in.InboxIDs, api.ReadAllInboxItemsJSONBodyScopeAll, nil, nil)
		if err != nil {
			return out, err
		}
		out.InboxClearedIDs = cleared
	}

	// 2. Pending PR push requests (decline only pending requests; never cancel staging/pushing).
	if in.PushRequestIDs != nil || scope == "all" || scope == "pushes" {
		targetSet, _, err := parseMissionUUIDSet(in.PushRequestIDs, "push_request_ids")
		if err != nil {
			return out, err
		}
		if in.PushRequestIDs == nil || len(targetSet) > 0 {
			rows, err := s.Q.ListPendingPushRequests(ctx, store.ListPendingPushRequestsParams{
				WorkspaceID: ws,
				UserID:      userID,
			})
			if err != nil {
				return out, err
			}
			for _, row := range rows {
				if row.State != "pending" {
					continue
				}
				if targetSet != nil {
					if _, ok := targetSet[row.ID]; !ok {
						continue
					}
				}
				declined, err := s.Q.DeclinePushRequest(ctx, store.DeclinePushRequestParams{
					ID:          row.ID,
					WorkspaceID: ws,
					UserID:      userID,
				})
				if errors.Is(err, pgx.ErrNoRows) {
					continue
				}
				if err != nil {
					return out, err
				}
				if s.Secrets != nil {
					chat, chatErr := s.Q.GetChatSession(ctx, store.GetChatSessionParams{ID: declined.ChatID, WorkspaceID: ws})
					if chatErr == nil {
						project := runs.ProjectIDOrNil(chat.ProjectID)
						if token, tokErr := s.Secrets.Reveal(ctx, ws, &project, "git:pat"); tokErr == nil && token != "" {
							gh := &pushreq.GitHub{BaseURL: s.GitHubAPIURL, Token: token}
							pushreq.Discard(context.WithoutCancel(ctx), gh, declined)
						} else if tokErr != nil && !errors.Is(tokErr, apperr.ErrNotFound) && !errors.Is(tokErr, secrets.ErrNoKey) {
							return out, tokErr
						}
					}
				}
				if err := runs.SyncCoordinatorChildState(ctx, s.Q, declined.ChatID); err != nil && s.Log != nil {
					s.Log.Warn("sync coordinator child state after mission clear push decline", "chat", declined.ChatID, "err", err)
				}
				out.PushRequestsDeclined++
			}
		}
	}

	// 3. Pending Knowledge reviews (dismiss without modifying page content: direct published edits
	// are acknowledged as-is, unapplied suggestions are rejected).
	if (in.KnowledgeReviewIDs != nil || scope == "all" || scope == "knowledge") && s.Wiki != nil {
		targetSet, _, err := parseMissionUUIDSet(in.KnowledgeReviewIDs, "knowledge_review_ids")
		if err != nil {
			return out, err
		}
		if in.KnowledgeReviewIDs == nil || len(targetSet) > 0 {
			reviews, err := s.Q.ListPendingKnowledgeReviews(ctx, store.ListPendingKnowledgeReviewsParams{
				WorkspaceID: ws,
				Viewer:      &userID,
			})
			if err != nil {
				return out, err
			}
			for _, rv := range reviews {
				if targetSet != nil {
					if _, ok := targetSet[rv.ID]; !ok {
						continue
					}
				}
				var changes []artifacts.PageChange
				if len(rv.Changes) > 0 {
					_ = json.Unmarshal(rv.Changes, &changes)
				}
				var pendingIndices []int
				for i, c := range changes {
					if strings.EqualFold(c.State, "pending") || c.State == "" {
						idx := c.Index
						if idx == 0 && i > 0 {
							idx = i
						}
						pendingIndices = append(pendingIndices, idx)
					}
				}
				if len(pendingIndices) > 0 {
					// Direct published edits: accept acknowledges without changing page content.
					// Unapplied suggestions: reject dismisses without changing page content.
					accept := rv.State == artifacts.Published
					decisions := make([]wiki.ReviewDecision, len(pendingIndices))
					for i, idx := range pendingIndices {
						decisions[i] = wiki.ReviewDecision{Index: idx, Accept: accept}
					}
					if _, err := s.Wiki.ResolveChanges(ctx, ws, userID, rv.ArtifactID, rv.ID, decisions); err != nil {
						var conflictErr *apperr.ConflictError
						if errors.As(err, &conflictErr) {
							continue
						}
						return out, err
					}
					out.KnowledgeReviewsDismissed++
				} else if rv.State == artifacts.Suggested {
					if _, err := s.Wiki.DecideSuggestion(ctx, ws, userID, rv.ID, false); err != nil {
						var conflictErr *apperr.ConflictError
						if errors.As(err, &conflictErr) {
							continue
						}
						return out, err
					}
					out.KnowledgeReviewsDismissed++
				} else if rv.State == artifacts.Published && rv.ReviewState != nil && *rv.ReviewState == "pending" {
					approved := "approved"
					if _, err := s.Q.SetPageChanges(ctx, store.SetPageChangesParams{
						ID:          rv.ID,
						WorkspaceID: ws,
						Viewer:      &userID,
						Changes:     rv.Changes,
						ReviewState: &approved,
					}); err != nil && !errors.Is(err, pgx.ErrNoRows) {
						return out, err
					}
					out.KnowledgeReviewsDismissed++
				}
			}
		}
	}

	// 4. Mail Butler triage log entries (dismiss from Mission Control, reversible & preserving history).
	if in.MailTriageIDs != nil || scope == "all" || scope == "mail" {
		_, list, err := parseMissionUUIDSet(in.MailTriageIDs, "mail_triage_ids")
		if err != nil {
			return out, err
		}
		cleared, err := s.mailService().ClearTriageLog(ctx, ws, userID, list, in.MailTriageIDs != nil)
		if err != nil {
			return out, err
		}
		out.MailTriageClearedIDs = make([]string, len(cleared))
		for i, id := range cleared {
			out.MailTriageClearedIDs[i] = id.String()
		}
	}

	out.ClearedTotal = len(out.InboxClearedIDs) + out.PushRequestsDeclined + out.KnowledgeReviewsDismissed + len(out.MailTriageClearedIDs)
	return out, nil
}
