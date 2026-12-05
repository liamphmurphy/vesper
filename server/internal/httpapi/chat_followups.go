package httpapi

import (
	"context"
	"fmt"
	"sort"

	"github.com/google/uuid"
	"github.com/oapi-codegen/nullable"

	"github.com/liamphmurphy/vesper/server/internal/api"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

func nullableString(p *string) nullable.Nullable[string] {
	if p == nil {
		return nullable.NewNullNullable[string]()
	}
	return nullable.NewNullableWithValue(*p)
}

func nullableInt32(p *int32) nullable.Nullable[int] {
	if p == nil {
		return nullable.NewNullNullable[int]()
	}
	return nullable.NewNullableWithValue(int(*p))
}

func nullableInt64(p *int64) nullable.Nullable[int] {
	if p == nil {
		return nullable.NewNullNullable[int]()
	}
	return nullable.NewNullableWithValue(int(*p))
}

func nullableUUID(p *uuid.UUID) nullable.Nullable[uuid.UUID] {
	if p == nil {
		return nullable.NewNullNullable[uuid.UUID]()
	}
	return nullable.NewNullableWithValue(*p)
}

func toChatSteer(st store.ChatSteer) api.ChatSteer {
	return api.ChatSteer{
		Id:            st.ID,
		MessageId:     st.MessageID,
		Body:          st.Body,
		FilePath:      nullableString(st.FilePath),
		LineNumber:    nullableInt32(st.LineNumber),
		EndLineNumber: nullableInt32(st.EndLineNumber),
		HunkContext:   nullableString(st.HunkContext),
		State:         api.ChatSteerState(st.State),
		CreatedAt:     st.CreatedAt,
	}
}

func toFollowup(f store.ChatFollowup) api.ChatFollowup {
	return api.ChatFollowup{Id: f.ID, Body: f.Body, CreatedAt: f.CreatedAt}
}

func (s *Server) ListChatFollowups(ctx context.Context, req api.ListChatFollowupsRequestObject) (api.ListChatFollowupsResponseObject, error) {
	u, _, ws := me(ctx)
	rows, err := s.Runs.ListChatFollowups(ctx, ws, u.ID, req.Id)
	if err != nil {
		return nil, err
	}
	out := make([]api.ChatFollowup, len(rows))
	for i, f := range rows {
		out[i] = toFollowup(f)
	}
	return api.ListChatFollowups200JSONResponse{Followups: out}, nil
}

func (s *Server) QueueChatFollowup(ctx context.Context, req api.QueueChatFollowupRequestObject) (api.QueueChatFollowupResponseObject, error) {
	u, _, ws := me(ctx)
	if req.Body == nil {
		return nil, apperr.Invalid("body", "required")
	}
	f, err := s.Runs.QueueChatFollowup(ctx, ws, u.ID, req.Id, req.Body.Body)
	if err != nil {
		return nil, err
	}
	return api.QueueChatFollowup201JSONResponse(toFollowup(f)), nil
}

func (s *Server) DeleteChatFollowup(ctx context.Context, req api.DeleteChatFollowupRequestObject) (api.DeleteChatFollowupResponseObject, error) {
	u, _, ws := me(ctx)
	if err := s.Runs.DeleteChatFollowup(ctx, ws, u.ID, req.Id, req.FollowupId); err != nil {
		return nil, err
	}
	return api.DeleteChatFollowup204Response{}, nil
}

func (s *Server) SteerChat(ctx context.Context, req api.SteerChatRequestObject) (api.SteerChatResponseObject, error) {
	u, _, ws := me(ctx)
	if req.Body == nil {
		return nil, apperr.Invalid("body", "required")
	}
	var anchor *runs.SteerAnchor
	fp, hasFP := req.Body.FilePath.Get()
	ln, hasLN := req.Body.LineNumber.Get()
	eln, hasELN := req.Body.EndLineNumber.Get()
	hc, hasHC := req.Body.HunkContext.Get()
	if hasFP == nil || hasLN == nil || hasELN == nil || hasHC == nil {
		a := &runs.SteerAnchor{}
		if hasFP == nil {
			a.FilePath = fp
		}
		if hasLN == nil {
			a.LineNumber = ln
		}
		if hasELN == nil {
			a.EndLineNumber = eln
		}
		if hasHC == nil {
			a.HunkContext = hc
		}
		anchor = a
	}
	steer, _, err := s.Runs.SteerChatAnchored(ctx, ws, u.ID, req.Id, req.Body.Body, anchor)
	if err != nil {
		return nil, err
	}
	return api.SteerChat201JSONResponse(toChatSteer(steer)), nil
}

func (s *Server) ListChatSteers(ctx context.Context, req api.ListChatSteersRequestObject) (api.ListChatSteersResponseObject, error) {
	u, _, ws := me(ctx)
	rows, err := s.Runs.ListChatSteers(ctx, ws, u.ID, req.Id)
	if err != nil {
		return nil, err
	}
	out := make([]api.ChatSteer, len(rows))
	for i, st := range rows {
		out[i] = toChatSteer(st)
	}
	return api.ListChatSteers200JSONResponse{Steers: out}, nil
}

func (s *Server) DeleteChatSteer(ctx context.Context, req api.DeleteChatSteerRequestObject) (api.DeleteChatSteerResponseObject, error) {
	u, _, ws := me(ctx)
	if err := s.Runs.DeleteChatSteer(ctx, ws, u.ID, req.Id, req.SteerId); err != nil {
		return nil, err
	}
	return api.DeleteChatSteer204Response{}, nil
}

func (s *Server) ListChatVisualCaptures(ctx context.Context, req api.ListChatVisualCapturesRequestObject) (api.ListChatVisualCapturesResponseObject, error) {
	u, _, ws := me(ctx)
	chat, err := s.ownChat(ctx, req.Id)
	if err != nil {
		return nil, err
	}
	atts, err := s.Q.ListChatVisualAttachments(ctx, store.ListChatVisualAttachmentsParams{
		SessionID: chat.ID,
		RowLimit:  40,
	})
	if err != nil {
		return nil, err
	}
	libs, err := s.Q.ListChatVisualLibraryItems(ctx, store.ListChatVisualLibraryItemsParams{
		ChatID:      &chat.ID,
		WorkspaceID: ws,
		UserID:      u.ID,
		RowLimit:    40,
	})
	if err != nil {
		return nil, err
	}

	seen := make(map[uuid.UUID]struct{}, len(atts)+len(libs))
	captures := make([]api.ChatVisualCapture, 0, len(atts)+len(libs))
	for _, a := range atts {
		if _, dup := seen[a.ID]; dup {
			continue
		}
		seen[a.ID] = struct{}{}
		captures = append(captures, api.ChatVisualCapture{
			Id:          a.ID,
			MessageId:   nullableUUID(a.MessageID),
			MessageSeq:  nullable.NewNullableWithValue(int(a.MessageSeq)),
			Filename:    a.Filename,
			ContentType: a.ContentType,
			SizeBytes:   nullable.NewNullableWithValue(int(a.SizeBytes)),
			Url:         fmt.Sprintf("/api/v1/chat-attachments/%s/content", a.ID),
			Source:      a.Source,
			CreatedAt:   a.CreatedAt,
		})
	}
	for _, l := range libs {
		if _, dup := seen[l.ID]; dup {
			continue
		}
		seen[l.ID] = struct{}{}
		captures = append(captures, api.ChatVisualCapture{
			Id:          l.ID,
			MessageId:   nullableUUID(l.MessageID),
			MessageSeq:  nullableInt64(l.MessageSeq),
			Filename:    l.Filename,
			ContentType: l.ContentType,
			SizeBytes:   nullable.NewNullableWithValue(int(l.SizeBytes)),
			Url:         fmt.Sprintf("/api/v1/library/%s/content", l.ID),
			Source:      l.Source,
			CreatedAt:   l.CreatedAt,
		})
	}
	sort.SliceStable(captures, func(i, j int) bool {
		if captures[i].CreatedAt.Equal(captures[j].CreatedAt) {
			return captures[i].Id.String() > captures[j].Id.String()
		}
		return captures[i].CreatedAt.After(captures[j].CreatedAt)
	})
	return api.ListChatVisualCaptures200JSONResponse{Captures: captures}, nil
}

func (s *Server) ListChatToolApprovals(ctx context.Context, req api.ListChatToolApprovalsRequestObject) (api.ListChatToolApprovalsResponseObject, error) {
	u, _, ws := me(ctx)
	rows, err := s.Runs.ListPendingChatApprovals(ctx, ws, u.ID, req.Id)
	if err != nil {
		return nil, err
	}
	dir, err := s.directory(ctx, ws)
	if err != nil {
		return nil, err
	}
	out := make([]api.Approval, 0, len(rows))
	for _, ap := range rows {
		item, err := s.toApproval(ctx, ap, dir)
		if err != nil {
			return nil, err
		}
		out = append(out, item)
	}
	return api.ListChatToolApprovals200JSONResponse{Approvals: out}, nil
}

func (s *Server) ListChatAsides(ctx context.Context, req api.ListChatAsidesRequestObject) (api.ListChatAsidesResponseObject, error) {
	u, _, ws := me(ctx)
	rows, err := s.Runs.ListChatAsides(ctx, ws, u.ID, req.Id)
	if err != nil {
		return nil, err
	}
	out, err := s.toChats(ctx, rows)
	if err != nil {
		return nil, err
	}
	if out == nil {
		out = []api.ChatSession{}
	}
	return api.ListChatAsides200JSONResponse{Asides: out}, nil
}

func (s *Server) StartChatAside(ctx context.Context, req api.StartChatAsideRequestObject) (api.StartChatAsideResponseObject, error) {
	u, _, ws := me(ctx)
	if req.Body == nil {
		return nil, apperr.Invalid("body", "required")
	}
	in := runs.AsideInput{
		Body:            req.Body.Body,
		AnchorMessageID: req.Body.AnchorMessageId,
		SecondOpinion:   req.Body.SecondOpinion != nil && *req.Body.SecondOpinion,
	}
	if req.Body.Harness != nil {
		in.Harness = string(*req.Body.Harness)
	}
	if req.Body.Model != nil {
		in.Model = *req.Body.Model
	}
	if req.Body.Effort != nil {
		in.Effort = string(*req.Body.Effort)
	}
	if req.Body.Repository != nil {
		in.Repository = *req.Body.Repository
	}
	aside, err := s.Runs.StartChatAsideWith(ctx, ws, u.ID, req.Id, in)
	if err != nil {
		return nil, err
	}
	out, err := s.toChat(ctx, aside)
	return api.StartChatAside201JSONResponse(out), err
}
