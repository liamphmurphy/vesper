package httpapi

import (
	"context"
	"encoding/json"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/api"
	"github.com/liamphmurphy/vesper/server/internal/apperr"
	"github.com/liamphmurphy/vesper/server/internal/prgates"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

func toAPIPersonaPRGates(raw []byte) *api.PersonaPRGates {
	p := prgates.ParsePolicy(raw)
	b, err := json.Marshal(p)
	if err != nil {
		return nil
	}
	var out api.PersonaPRGates
	if err := json.Unmarshal(b, &out); err != nil {
		return nil
	}
	return &out
}

func fromAPIPersonaPRGates(in *api.PersonaPRGates) (*prgates.Policy, error) {
	if in == nil {
		return nil, nil
	}
	b, err := json.Marshal(in)
	if err != nil {
		return nil, err
	}
	var p prgates.Policy
	if err := json.Unmarshal(b, &p); err != nil {
		return nil, apperr.Invalid("pr_gates", "invalid PR gate settings: %s", err.Error())
	}
	if err := p.Normalize(); err != nil {
		return nil, err
	}
	return &p, nil
}

func toAPIGateStorage(raw string) *api.RepositoryGateStorage {
	s := api.RepositoryGateStorage(prgates.NormalizeGateStorage(raw))
	return &s
}

func fromAPIGateStorage(in *api.RepositoryGateStorage) (*string, error) {
	if in == nil {
		return nil, nil
	}
	parsed, err := prgates.ParseGateStorage(string(*in))
	if err != nil {
		return nil, err
	}
	return &parsed, nil
}

func toAPIRepoGateConfig(raw []byte) *api.RepositoryGateConfig {
	cfg := prgates.ParseRepoConfigJSON(raw)
	if cfg.Empty() {
		return nil
	}
	b, err := json.Marshal(cfg)
	if err != nil {
		return nil
	}
	var out api.RepositoryGateConfig
	if err := json.Unmarshal(b, &out); err != nil {
		return nil
	}
	return &out
}

func fromAPIRepoGateConfig(in *api.RepositoryGateConfig) (*prgates.RepoConfig, []byte, error) {
	if in == nil {
		return nil, nil, nil
	}
	b, err := json.Marshal(in)
	if err != nil {
		return nil, nil, err
	}
	var cfg prgates.RepoConfig
	if err := json.Unmarshal(b, &cfg); err != nil {
		return nil, nil, apperr.Invalid("gate_config", "invalid repository gate config: %s", err.Error())
	}
	if cfg.Empty() {
		return &cfg, []byte(`{}`), nil
	}
	if err := cfg.NormalizeAndValidate(); err != nil {
		return nil, nil, err
	}
	norm, err := json.Marshal(cfg)
	if err != nil {
		return nil, nil, err
	}
	return &cfg, norm, nil
}

func toAPIPRGateReport(raw []byte) *api.PRGateReport {
	if len(raw) == 0 || string(raw) == "null" {
		return nil
	}
	var out api.PRGateReport
	if err := json.Unmarshal(raw, &out); err != nil {
		return nil
	}
	if out.Checks == nil {
		out.Checks = []api.PRGateCheckResult{}
	}
	return &out
}

func (s *Server) toPRGateProposals(ctx context.Context, rows []store.PrGateProposal) ([]api.PRGateProposal, error) {
	ids := make([]uuid.UUID, 0, len(rows)*2)
	for _, r := range rows {
		if r.ProposedBy != nil {
			ids = append(ids, *r.ProposedBy)
		}
		if r.TargetPersonaID != nil {
			ids = append(ids, *r.TargetPersonaID)
		}
	}
	u, _, ws := me(ctx)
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
	out := make([]api.PRGateProposal, 0, len(rows))
	for _, r := range rows {
		item := api.PRGateProposal{
			Id:         r.ID,
			ChatId:     r.ChatID,
			Repository: r.Repository,
			Summary:    r.Summary,
			State:      api.PRGateProposalState(r.State),
			CreatedAt:  r.CreatedAt,
			DecidedAt:  r.DecidedAt,
		}
		if r.ProposedBy != nil {
			if p, ok := byID[*r.ProposedBy]; ok {
				item.ProposedBy = toPersonaSummary(p)
			}
		}
		if r.TargetPersonaID != nil {
			if p, ok := byID[*r.TargetPersonaID]; ok {
				item.TargetPersona = toPersonaSummary(p)
			}
		}
		if len(r.ProposedPrGates) > 0 {
			item.ProposedPrGates = toAPIPersonaPRGates(r.ProposedPrGates)
		}
		if len(r.ProposedRepoCfg) > 0 {
			item.ProposedRepoConfig = toAPIRepoGateConfig(r.ProposedRepoCfg)
		}
		if r.ProposedGateStorage != nil {
			item.ProposedGateStorage = toAPIGateStorage(*r.ProposedGateStorage)
		}
		out = append(out, item)
	}
	return out, nil
}

func (s *Server) ListPRGateProposals(ctx context.Context, req api.ListPRGateProposalsRequestObject) (api.ListPRGateProposalsResponseObject, error) {
	u, _, ws := me(ctx)
	rows, err := s.Runs.ListPRGateProposals(ctx, ws, u.ID, req.Id)
	if err != nil {
		return nil, err
	}
	out, err := s.toPRGateProposals(ctx, rows)
	if err != nil {
		return nil, err
	}
	return api.ListPRGateProposals200JSONResponse{Proposals: out}, nil
}

func (s *Server) DecidePRGateProposal(ctx context.Context, req api.DecidePRGateProposalRequestObject) (api.DecidePRGateProposalResponseObject, error) {
	u, _, ws := me(ctx)
	if req.Body == nil || !req.Body.Decision.Valid() {
		return nil, apperr.Invalid("decision", "must be approve or decline")
	}
	d, err := s.Runs.DecidePRGateProposal(ctx, ws, u.ID, req.Id, req.ProposalId, req.Body.Decision == api.DecidePRGateProposalJSONBodyDecisionApprove)
	if err != nil {
		return nil, err
	}
	out, err := s.toPRGateProposals(ctx, []store.PrGateProposal{d.Proposal})
	if err != nil {
		return nil, err
	}
	return api.DecidePRGateProposal200JSONResponse(out[0]), nil
}

func (s *Server) GetPRGatesCatalog(_ context.Context, _ api.GetPRGatesCatalogRequestObject) (api.GetPRGatesCatalogResponseObject, error) {
	cat := prgates.Catalog()
	b, err := json.Marshal(cat)
	if err != nil {
		return nil, err
	}
	var out api.PRGateCatalog
	if err := json.Unmarshal(b, &out); err != nil {
		return nil, err
	}
	return api.GetPRGatesCatalog200JSONResponse(out), nil
}
