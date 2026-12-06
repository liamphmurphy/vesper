package httpapi

import (
	"context"
	"time"

	"github.com/google/uuid"
	"github.com/liamphmurphy/vesper/server/internal/api"
	"github.com/liamphmurphy/vesper/server/internal/links"
	"github.com/liamphmurphy/vesper/server/internal/metrics"
	"github.com/liamphmurphy/vesper/server/internal/pageview"
	"github.com/liamphmurphy/vesper/server/internal/store"
	"github.com/liamphmurphy/vesper/server/internal/tracker"
)

func workTicket(id uuid.UUID, key, title, status, priority string) api.WorkTicket {
	return api.WorkTicket{Id: id, Key: key, Title: title, Status: api.TicketStatus(status), Priority: api.Priority(priority)}
}
func increment(c *api.WorkflowCounts, status string, n int) {
	c.Total += n
	switch status {
	case "done":
		c.Done += n
	case "in_review":
		c.InReview += n
	case "in_progress":
		c.InProgress += n
	case "todo":
		c.Todo += n
	case "backlog":
		c.Backlog += n
	}
}
func overviewArtifact(a store.OverviewArtifactsRow) api.OverviewArtifact {
	href := "/artifacts/" + a.ID.String()
	if a.Type == "note" && a.Path != nil {
		href = links.NoteHref(*a.Path)
	}
	return api.OverviewArtifact{Id: a.ID, Title: a.Title, Type: api.ArtifactType(a.Type), Href: href, UpdatedAt: a.UpdatedAt}
}

type overview struct {
	projects  []api.ProjectOverview
	epics     []api.EpicOverview
	artifacts []api.OverviewArtifact
	counts    api.WorkflowCounts
}

func (s *Server) overview(ctx context.Context, ws uuid.UUID) (overview, error) {
	out := overview{projects: []api.ProjectOverview{}, epics: []api.EpicOverview{}, artifacts: []api.OverviewArtifact{}}
	projects, err := s.Q.ListProjects(ctx, ws)
	if err != nil {
		return out, err
	}
	activeProjects := map[uuid.UUID]bool{}
	filtered := projects[:0]
	for _, p := range projects {
		if !p.Archived {
			filtered = append(filtered, p)
			activeProjects[p.ID] = true
		}
	}
	projects = filtered
	epics, err := s.Q.ListEpics(ctx, ws)
	if err != nil {
		return out, err
	}
	rollups, err := s.epicRollups(ctx, epics)
	if err != nil {
		return out, err
	}
	counts, err := s.Q.OverviewTicketCounts(ctx, ws)
	if err != nil {
		return out, err
	}
	tickets, err := s.Q.OverviewEpicTickets(ctx, ws)
	if err != nil {
		return out, err
	}
	docs, err := s.Q.OverviewArtifacts(ctx, store.OverviewArtifactsParams{WorkspaceID: ws, Viewer: pageview.From(ctx).UserID, IncludeAgent: pageview.From(ctx).IncludeAgent})
	if err != nil {
		return out, err
	}
	hours, err := s.Q.EpicAgentTime(ctx, ws)
	if err != nil {
		return out, err
	}
	dir, err := s.directory(ctx, ws)
	if err != nil {
		return out, err
	}
	for _, d := range docs {
		if len(out.artifacts) < 6 {
			out.artifacts = append(out.artifacts, overviewArtifact(d))
		}
	}
	for _, p := range projects {
		o := api.ProjectOverview{Project: toProject(p), Agents: []api.AgentRef{}, UpdatedAt: p.UpdatedAt}
		seen := map[uuid.UUID]bool{}
		for _, c := range counts {
			if c.ProjectID == p.ID {
				increment(&o.Counts, c.Status, int(c.Count))
				increment(&out.counts, c.Status, int(c.Count))
			}
		}
		for _, t := range tickets {
			if t.ProjectID != p.ID {
				continue
			}
			if t.UpdatedAt.After(o.UpdatedAt) {
				o.UpdatedAt = t.UpdatedAt
			}
			if t.Status != "done" && t.AssigneeAgentID != nil && !seen[*t.AssigneeAgentID] {
				if a, ok := dir.agents[*t.AssigneeAgentID]; ok {
					o.Agents = append(o.Agents, *toAgentRef(a))
					seen[a.ID] = true
				}
			}
		}
		out.projects = append(out.projects, o)
	}
	for _, e := range epics {
		if !activeProjects[e.ProjectID] {
			continue
		}
		o := api.EpicOverview{Epic: toEpic(e, rollups[e.ID]), Objective: e.Objective, StartDate: toDate(e.StartDate), TargetDate: toDate(e.TargetDate), Agents: []api.AgentRef{}, Tickets: []api.WorkTicket{}}
		for _, p := range projects {
			if p.ID == e.ProjectID {
				o.Project = toProject(p)
				break
			}
		}
		if e.OwnerUserID != nil {
			if u, ok := dir.users[*e.OwnerUserID]; ok {
				o.Owner = toUserRef(u)
			}
		}
		for _, d := range docs {
			if d.Type == "prd" && d.EpicID != nil && *d.EpicID == e.ID {
				source := overviewArtifact(d)
				o.Source = &source
				break
			}
		}
		for _, h := range hours {
			if h.EpicID != nil && *h.EpicID == e.ID {
				o.AgentSeconds = h.Seconds
			}
		}
		for _, c := range counts {
			if c.EpicID != nil && *c.EpicID == e.ID {
				increment(&o.Counts, c.Status, int(c.Count))
			}
		}
		seen := map[uuid.UUID]bool{}
		for _, t := range tickets {
			if t.EpicID == nil || *t.EpicID != e.ID {
				continue
			}
			if len(o.Tickets) < 8 {
				o.Tickets = append(o.Tickets, workTicket(t.ID, t.Key, t.Title, t.Status, t.Priority))
			}
			if t.AssigneeAgentID != nil && !seen[*t.AssigneeAgentID] {
				if a, ok := dir.agents[*t.AssigneeAgentID]; ok {
					o.Agents = append(o.Agents, *toAgentRef(a))
					seen[a.ID] = true
				}
			}
		}
		out.epics = append(out.epics, o)
	}
	return out, nil
}
func (s *Server) ListEpicOverviews(ctx context.Context, _ api.ListEpicOverviewsRequestObject) (api.ListEpicOverviewsResponseObject, error) {
	_, _, ws := me(ctx)
	data, err := s.overview(ctx, ws)
	return api.ListEpicOverviews200JSONResponse{Epics: data.epics}, err
}
func (s *Server) GetDashboard(ctx context.Context, req api.GetDashboardRequestObject) (api.GetDashboardResponseObject, error) {
	_, _, ws := me(ctx)
	window := "7d"
	if req.Params.Range != nil {
		window = string(*req.Params.Range)
	}
	if _, ok := metrics.Windows[window]; !ok {
		return nil, &tracker.ValidationError{Field: "range", Msg: "choose 24h, 7d or 30d"}
	}
	// Calculated fresh, not read from the rollup cache: the dashboard refetches
	// on live events and its throughput must reflect the change that caused it.
	now := time.Now().UTC()
	snap, err := metrics.Calculate(ctx, s.Pool, ws, window, now)
	if err != nil {
		return nil, err
	}
	stats, err := recode[api.RangeStats](snap)
	if err != nil {
		return nil, err
	}
	overview, err := s.overview(ctx, ws)
	if err != nil {
		return nil, err
	}
	inbox, err := s.ListInbox(ctx, api.ListInboxRequestObject{})
	if err != nil {
		return nil, err
	}
	attention := []api.InboxItem{}
	for _, item := range inbox.(api.ListInbox200JSONResponse).Items {
		if !item.Resolved && !item.Read {
			attention = append(attention, item)
			if len(attention) == 8 {
				break
			}
		}
	}
	runner, err := s.runnerStatus(ctx)
	if err != nil {
		return nil, err
	}
	old, err := s.Q.ReviewOverDay(ctx, ws)
	if err != nil {
		return nil, err
	}
	since := weekStart(now)
	spend, err := s.Q.WeeklySpend(ctx, store.WeeklySpendParams{WorkspaceID: ws, Since: since})
	if err != nil {
		return nil, err
	}
	weekly := api.WeeklySpend{Since: since, CostUsd: float64(spend.CostUsdMicros) / 1e6, Runs: int(spend.Runs), UnpricedRuns: int(spend.UnpricedRuns)}
	return api.GetDashboard200JSONResponse{Stats: stats, Counts: overview.counts, Projects: overview.projects, Attention: attention, RecentArtifacts: overview.artifacts, Runner: runner, ReviewOverDay: int(old), WeeklySpend: &weekly}, nil
}

// weekStart is Monday 00:00 UTC of the week containing t.
func weekStart(t time.Time) time.Time {
	t = t.UTC()
	day := time.Date(t.Year(), t.Month(), t.Day(), 0, 0, 0, 0, time.UTC)
	return day.AddDate(0, 0, -((int(day.Weekday()) + 6) % 7))
}
