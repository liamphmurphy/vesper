package runner

import (
	"context"
	"strings"

	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

// rolloverIntro opens the prompt of a turn that continues in a fresh session.
const rolloverIntro = "Your earlier session was closed to keep context small; this brief is your state."

// rolloverBrief is how a fresh session learns where its run stands: the
// intro, the run's state (runs.RunBrief) and its git facts.
func (r *Runner) rolloverBrief(ctx context.Context, c runCtx, _ map[string]string) (string, error) {
	brief, err := runs.RunBrief(ctx, r.q(), c.run)
	if err != nil {
		return "", err
	}
	return rolloverIntro + "\n\n" + brief, nil
}

// planStepPrompt briefs a fresh session after a rollover, then
// gives it the turn's own input (the continuation or a person's reply).
func (r *Runner) planStepPrompt(ctx context.Context, c runCtx, input string, env map[string]string) (string, error) {
	brief, err := r.rolloverBrief(ctx, c, env)
	if err != nil {
		return "", err
	}
	return brief + "\n## Next\n\n" + strings.TrimLeft(input, "\n"), nil
}

// takePlanStepRollover records a rollover once the turn has dropped the
// session: it clears the flag and the stored harness session and logs why.
func (r *Runner) takePlanStepRollover(ctx context.Context, c runCtx) {
	q := r.q()
	if err := q.SetRunRolloverRequested(ctx, store.SetRunRolloverRequestedParams{ID: c.run.ID, RolloverRequested: false}); err != nil {
		r.Log.Warn("rollover: clear flag", "run", c.run.ID, "err", err)
	}
	if err := q.SetRunSession(ctx, store.SetRunSessionParams{ID: c.run.ID, HarnessSessionID: nil}); err != nil {
		r.Log.Warn("rollover: clear session", "run", c.run.ID, "err", err)
	}
	r.resetContextTokens(ctx, c)
	r.event(ctx, c.run.ID, "lifecycle", map[string]any{"state": "session_rollover", "reason": "plan_step", "context_tokens": c.run.ContextTokens})
}

// resetContextTokens zeroes the recorded context size once a rollover drops
// the session.
func (r *Runner) resetContextTokens(ctx context.Context, c runCtx) {
	if err := r.q().SetRunContextTokens(ctx, store.SetRunContextTokensParams{ID: c.run.ID, ContextTokens: 0}); err != nil {
		r.Log.Warn("rollover: reset context tokens", "run", c.run.ID, "err", err)
	}
}
