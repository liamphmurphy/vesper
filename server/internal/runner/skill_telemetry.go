package runner

import (
	"context"
	"encoding/json"
	"strings"
	"sync"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/harness"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/skillproposals"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

// skillReadTracker observes tool_call / tool_use events during a single turn
// and records which Vesper SKILL.md playbooks were actually opened so
// skill_usage_telemetry stays accurate across every harness.
type skillReadTracker struct {
	mu    sync.Mutex
	names map[string]struct{}
}

func newSkillReadTracker() *skillReadTracker {
	return &skillReadTracker{names: map[string]struct{}{}}
}

func (t *skillReadTracker) observe(evType string, payload map[string]any) {
	if t == nil || (evType != "tool_call" && evType != "tool_use") || len(payload) == 0 {
		return
	}
	var found []string
	collectSkillPaths(payload, &found)
	if len(found) == 0 {
		return
	}
	t.mu.Lock()
	defer t.mu.Unlock()
	for _, name := range found {
		t.names[name] = struct{}{}
	}
}

func (t *skillReadTracker) snapshot() []string {
	if t == nil {
		return nil
	}
	t.mu.Lock()
	defer t.mu.Unlock()
	if len(t.names) == 0 {
		return nil
	}
	out := make([]string, 0, len(t.names))
	for name := range t.names {
		out = append(out, name)
	}
	return out
}

func collectSkillPaths(v any, out *[]string) {
	switch x := v.(type) {
	case string:
		if name := harness.SkillNameFromPath(x); name != "" {
			*out = append(*out, name)
			return
		}
		if strings.Contains(x, "SKILL.md") || strings.Contains(x, "skill.md") {
			for _, tok := range strings.Fields(x) {
				if name := harness.SkillNameFromPath(tok); name != "" {
					*out = append(*out, name)
				}
			}
		}
	case map[string]any:
		for _, val := range x {
			collectSkillPaths(val, out)
		}
	case []any:
		for _, val := range x {
			collectSkillPaths(val, out)
		}
	case json.RawMessage:
		var parsed any
		if json.Unmarshal(x, &parsed) == nil {
			collectSkillPaths(parsed, out)
		}
	}
}

// flushSkillUsage persists observed skill reads into skill_usage_telemetry
// against the active scopes for this run (chat space/persona/workspace or
// ticket agent/project) so Skill Curator has real invocation counts.
func (r *Runner) flushSkillUsage(ctx context.Context, q *store.Queries, c runCtx, tracker *skillReadTracker) {
	if r.Pool == nil || tracker == nil {
		return
	}
	names := tracker.snapshot()
	if len(names) == 0 {
		return
	}
	svc := skillproposals.NewService(r.Pool)
	fctx, cancel := context.WithTimeout(context.WithoutCancel(ctx), controlTimeout)
	defer cancel()

	if runs.IsChatPurpose(c.run.Purpose) {
		chat, err := q.ChatSessionForRun(fctx, &c.run.ID)
		if err == nil {
			if err := svc.RecordUsage(fctx, c.run.WorkspaceID, "workspace", "", names); err != nil {
				r.Log.Warn("record workspace skill usage", "run", c.run.ID, "err", err)
			}
			if chat.SpaceID != nil && *chat.SpaceID != uuid.Nil {
				if err := svc.RecordUsage(fctx, c.run.WorkspaceID, "space", chat.SpaceID.String(), names); err != nil {
					r.Log.Warn("record space skill usage", "run", c.run.ID, "err", err)
				}
			}
			speakerID := chatSpeaker(chat)
			if speakerID != nil && *speakerID != uuid.Nil {
				if err := svc.RecordUsage(fctx, c.run.WorkspaceID, "persona", speakerID.String(), names); err != nil {
					r.Log.Warn("record persona skill usage", "run", c.run.ID, "err", err)
				}
			}
		}
		return
	}
	if c.agent.Handle != "" {
		if err := svc.RecordUsage(fctx, c.run.WorkspaceID, "project", c.agent.Handle, names); err != nil {
			r.Log.Warn("record project skill usage", "run", c.run.ID, "err", err)
		}
	}
}
