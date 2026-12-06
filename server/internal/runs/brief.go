package runs

import (
	"context"

	"github.com/liamphmurphy/vesper/server/internal/store"
)

// RunBrief renders a short continuation summary so a fresh harness session can
// continue a run without replaying full history.
func RunBrief(_ context.Context, _ *store.Queries, _ store.Run) (string, error) {
	return "Continue from where the previous session left off. The code in the checkout is the source of truth.\n", nil
}
