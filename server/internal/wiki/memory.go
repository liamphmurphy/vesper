package wiki

import (
	"context"
	"time"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/links"
	"github.com/liamphmurphy/vesper/server/internal/pageview"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

// ContextPage is one wiki page a run starts with (docs/dev/plan.md §12.3).
type ContextPage struct {
	Target    links.Target `json:"target"`
	Ref       string       `json:"ref"`    // what to pass to read_page
	Reason    string       `json:"reason"` // why it's here
	Markdown  string       `json:"markdown"`
	Truncated bool         `json:"truncated,omitempty"`
	Preview   bool         `json:"preview,omitempty"`
}

// RecordContextReads logs each delivered page as one read by the agent
// (§6.5: files count as one read per file when the run starts).
func RecordContextReads(ctx context.Context, q *store.Queries, ws, agentID uuid.UUID, runID *uuid.UUID, pages []ContextPage) error {
	now := time.Now()
	for _, p := range pages {
		a, err := q.GetArtifact(ctx, store.GetArtifactParams{ID: *p.Target.ID, WorkspaceID: ws, Viewer: pageview.From(ctx).UserID})
		if err != nil {
			continue
		}
		if err := artifacts.RecordRead(ctx, q, a, agentID, runID, "", &now); err != nil {
			return err
		}
	}
	return nil
}
