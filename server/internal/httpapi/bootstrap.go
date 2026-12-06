package httpapi

import (
	"context"

	"github.com/liamphmurphy/vesper/server/internal/api"
	"github.com/liamphmurphy/vesper/server/internal/pageview"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

func (s *Server) GetBootstrap(ctx context.Context, _ api.GetBootstrapRequestObject) (api.GetBootstrapResponseObject, error) {
	u, _, ws := me(ctx)
	w, err := s.Q.GetWorkspace(ctx, ws)
	if err != nil {
		return nil, err
	}
	users, err := s.Q.ListUsers(ctx, ws)
	if err != nil {
		return nil, err
	}

	profile, err := s.toMe(ctx, u)
	if err != nil {
		return nil, err
	}
	var serverRollover int64
	if s.Runs != nil {
		serverRollover = s.Runs.RolloverContextTokens
	}
	effDefaultRollover := runs.EffectiveWorkspaceAutoRollover(w.DefaultAutoRolloverTokens, serverRollover)
	wsOut := api.Workspace{
		Id:                                 w.ID,
		Name:                               w.Name,
		Slug:                               w.Slug,
		EffectiveDefaultAutoRolloverTokens: &effDefaultRollover,
	}
	if w.DefaultAutoRolloverTokens != nil {
		wsOut.DefaultAutoRolloverTokens = nullableOf(w.DefaultAutoRolloverTokens)
	}
	out := api.GetBootstrap200JSONResponse{
		Workspace: wsOut,
		Me:        profile,
		Users:     make([]api.User, 0, len(users)),
	}
	for _, x := range users {
		out.Users = append(out.Users, toUser(x))
	}
	items, err := s.Q.ListInbox(ctx, store.ListInboxParams{WorkspaceID: ws, UserID: u.ID})
	if err != nil {
		return nil, err
	}
	if len(items) > 0 {
		out.Counts.Inbox = int(items[0].UnreadCount)
	}
	for _, it := range items {
		if !it.Resolved && !it.Read && inboxNeedsYou(it.Kind, it.Summary) {
			out.Counts.NeedsYou++
		}
	}
	sugg, err := s.Q.CountSuggestions(ctx, store.CountSuggestionsParams{WorkspaceID: ws, Viewer: pageview.From(ctx).UserID})
	if err != nil {
		return nil, err
	}
	out.Counts.WikiSuggestions = int(sugg)
	return out, nil
}
