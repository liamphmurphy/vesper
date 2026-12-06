package runner

import (
	"context"

	"github.com/google/uuid"
)

// HandoffPrompt exposes the fallback handoff prompt of a run to tests.
func (r *Runner) HandoffPrompt(ctx context.Context, runID uuid.UUID, previousHarness, previousModel, why string) (string, error) {
	c, err := r.load(ctx, runID)
	if err != nil {
		return "", err
	}
	return r.handoffPrompt(ctx, c, previousHarness, previousModel, why)
}

// PullPlaygroundImages pulls recent playgrounds' missing service images, as
// ServePlaygrounds does in the background.
func (r *Runner) PullPlaygroundImages(ctx context.Context, pb PlaygroundBackend) {
	r.pullPlaygroundImages(ctx, pb)
}

// Heartbeat sends one heartbeat, which also reads back the slot limit.
func (r *Runner) Heartbeat(ctx context.Context) { r.heartbeat(ctx) }

// Capacity is how many runs the runner would take at once now.
func (r *Runner) Capacity() int {
	r.mu.Lock()
	defer r.mu.Unlock()
	return r.capacity()
}
