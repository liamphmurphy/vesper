package httpapi

import (
	"context"

	"github.com/oapi-codegen/nullable"

	"github.com/liamphmurphy/vesper/server/internal/api"
	"github.com/liamphmurphy/vesper/server/internal/runs"
)

func toChatDevSession(v runs.DevSessionView) api.ChatDevSession {
	s := v.Session
	rawFiles := runs.ParseDevSessionEditedFiles(s.EditedFiles)
	edited := make([]api.ChatDevSessionEditedFile, len(rawFiles))
	for i, f := range rawFiles {
		edited[i] = api.ChatDevSessionEditedFile{
			Path:      f.Path,
			Additions: f.Additions,
			Deletions: f.Deletions,
			Status:    api.ChatDevSessionEditedFileStatus(f.Status),
		}
	}
	var action nullable.Nullable[api.ChatDevSessionAction]
	if s.Action != nil && *s.Action != "" {
		action = nullable.NewNullableWithValue(api.ChatDevSessionAction(*s.Action))
	} else {
		action = nullable.NewNullNullable[api.ChatDevSessionAction]()
	}
	lastHandoff := nullable.NewNullNullable[api.ChatDevSession]()
	_ = lastHandoff
	out := api.ChatDevSession{
		ChatId:        s.ChatID,
		RunId:         nullableUUID(s.RunID),
		Available:     v.Available,
		State:         api.ChatDevSessionState(s.State),
		Action:        action,
		Port:          nullableInt32(s.Port),
		RepoUrl:       s.RepoUrl,
		RepoDir:       s.RepoDir,
		Branch:        s.Branch,
		BaseSha:       s.BaseSha,
		CheckpointSeq: int(s.CheckpointSeq),
		EditedFiles:   edited,
		Step:          nullableString(s.Step),
		Error:         nullableString(s.Error),
		UpdatedAt:     s.UpdatedAt,
	}
	if s.LastHandoffAt != nil {
		out.LastHandoffAt = nullable.NewNullableWithValue(*s.LastHandoffAt)
	}
	return out
}

func (s *Server) GetChatDevSession(ctx context.Context, req api.GetChatDevSessionRequestObject) (api.GetChatDevSessionResponseObject, error) {
	u, _, ws := me(ctx)
	v, err := s.Runs.GetChatDevSession(ctx, ws, u.ID, req.Id)
	if err != nil {
		return nil, err
	}
	return api.GetChatDevSession200JSONResponse(toChatDevSession(v)), nil
}

func (s *Server) AttachChatDevSession(ctx context.Context, req api.AttachChatDevSessionRequestObject) (api.AttachChatDevSessionResponseObject, error) {
	u, _, ws := me(ctx)
	var repoURL string
	if req.Body != nil {
		if r, err := req.Body.Repository.Get(); err == nil {
			repoURL = r
		}
	}
	v, err := s.Runs.AttachChatDevSession(ctx, ws, u.ID, req.Id, repoURL)
	if err != nil {
		return nil, err
	}
	return api.AttachChatDevSession200JSONResponse(toChatDevSession(v)), nil
}

func (s *Server) HandBackChatDevSession(ctx context.Context, req api.HandBackChatDevSessionRequestObject) (api.HandBackChatDevSessionResponseObject, error) {
	u, _, ws := me(ctx)
	in := runs.HandBackInput{}
	if req.Body != nil {
		if msg, err := req.Body.Message.Get(); err == nil {
			in.Message = msg
		}
		if req.Body.Revert != nil {
			in.Revert = *req.Body.Revert
		}
		if req.Body.RunGates != nil {
			in.RunGates = *req.Body.RunGates
		}
	}
	v, err := s.Runs.HandBackChatDevSession(ctx, ws, u.ID, req.Id, in)
	if err != nil {
		return nil, err
	}
	return api.HandBackChatDevSession200JSONResponse(toChatDevSession(v)), nil
}

func (s *Server) DetachChatDevSession(ctx context.Context, req api.DetachChatDevSessionRequestObject) (api.DetachChatDevSessionResponseObject, error) {
	u, _, ws := me(ctx)
	v, err := s.Runs.DetachChatDevSession(ctx, ws, u.ID, req.Id)
	if err != nil {
		return nil, err
	}
	return api.DetachChatDevSession200JSONResponse(toChatDevSession(v)), nil
}
