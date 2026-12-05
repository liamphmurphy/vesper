package httpapi

import (
	"encoding/json"
	"net/http"
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/packs"
)

func TestPacksInspectAndCapabilityProfilesWithSeededData(t *testing.T) {
	t.Parallel()
	e := newChatEnv(t)
	ctx := t.Context()
	ws := e.me.WorkspaceID
	uid := e.me.ID

	// Seed real rows for packs inventory lookup (custom_apps, knowledge_bases, workflows).
	if _, err := e.pool.Exec(ctx, `
		INSERT INTO custom_apps (workspace_id, user_id, slug, name)
		VALUES ($1, $2, 'daily-tracker', 'Daily Tracker')
	`, ws, uid); err != nil {
		t.Fatalf("insert custom_apps: %v", err)
	}
	if _, err := e.pool.Exec(ctx, `
		INSERT INTO knowledge_bases (workspace_id, created_by, name)
		VALUES ($1, $2, 'Engineering Specs')
	`, ws, uid); err != nil {
		t.Fatalf("insert knowledge_bases: %v", err)
	}
	var wfID uuid.UUID
	if err := e.pool.QueryRow(ctx, `
		INSERT INTO workflows (workspace_id, user_id, name, draft)
		VALUES ($1, $2, 'Nightly Review', '{"nodes":[],"edges":[]}'::jsonb)
		RETURNING id
	`, ws, uid).Scan(&wfID); err != nil {
		t.Fatalf("insert workflows: %v", err)
	}

	// Inspect a pack overlapping all three seeded objects: every diff item must be "update" (not "create").
	pack := packs.Pack{
		SchemaVersion: packs.SchemaVersionV1,
		Slug:          "seeded-overlap",
		Name:          "Seeded Overlap Pack",
		Version:       "1.0.0",
		CustomApps: []packs.PackCustomApp{
			{Slug: "daily-tracker", Name: "Daily Tracker"},
		},
		Bases: []packs.PackBase{
			{Name: "Engineering Specs"},
		},
		Workflows: []packs.PackWorkflow{
			{Name: "Nightly Review"},
		},
	}
	rawInspect := e.want(http.MethodPost, "/packs/inspect", pack, http.StatusOK)
	inspectBytes, _ := json.Marshal(rawInspect)
	var inspectResp packs.InspectionReport
	if err := json.Unmarshal(inspectBytes, &inspectResp); err != nil {
		t.Fatalf("decode inspect response: %v", err)
	}
	if !inspectResp.SafeToInstall {
		t.Fatalf("expected SafeToInstall=true, got %+v", inspectResp)
	}
	actions := map[string]string{}
	for _, d := range inspectResp.Diff {
		actions[d.Kind+":"+d.Name] = d.Action
	}
	for _, key := range []string{"custom_app:daily-tracker", "base:Engineering Specs", "workflow:Nightly Review"} {
		if actions[key] != "update" {
			t.Errorf("diff[%q] action = %q, want update (all diffs: %+v)", key, actions[key], inspectResp.Diff)
		}
	}

	// Seed real rows for capability-profiles assignments (chat_spaces, workflow_triggers, messaging_bridge_configs).
	var spaceID, triggerID uuid.UUID
	if err := e.pool.QueryRow(ctx, `
		INSERT INTO chat_spaces (workspace_id, user_id, name, color, capability_profile)
		VALUES ($1, $2, 'Security Space', 'blue', 'propose_only')
		RETURNING id
	`, ws, uid).Scan(&spaceID); err != nil {
		t.Fatalf("insert chat_spaces: %v", err)
	}
	if err := e.pool.QueryRow(ctx, `
		INSERT INTO workflow_triggers (workspace_id, user_id, workflow_id, name, kind, capability_profile)
		VALUES ($1, $2, $3, 'PR Hook', 'pr_event', 'read_only')
		RETURNING id
	`, ws, uid, wfID).Scan(&triggerID); err != nil {
		t.Fatalf("insert workflow_triggers: %v", err)
	}
	if _, err := e.pool.Exec(ctx, `
		INSERT INTO messaging_bridge_configs (workspace_id, capability_profile)
		VALUES ($1, 'sandboxed_repo')
	`, ws); err != nil {
		t.Fatalf("insert messaging_bridge_configs: %v", err)
	}

	rawCap := e.want(http.MethodGet, "/capability-profiles", nil, http.StatusOK)
	capBytes, _ := json.Marshal(rawCap)
	var capResp struct {
		Assignments []struct {
			TargetType string `json:"target_type"`
			TargetID   string `json:"target_id"`
			TargetName string `json:"target_name"`
			Profile    string `json:"profile"`
		} `json:"assignments"`
	}
	if err := json.Unmarshal(capBytes, &capResp); err != nil {
		t.Fatalf("decode capability-profiles: %v", err)
	}
	gotProfiles := map[string]string{}
	for _, a := range capResp.Assignments {
		gotProfiles[a.TargetType+":"+a.TargetID] = a.Profile
	}
	wantProfiles := map[string]string{
		"space:" + spaceID.String():       "propose_only",
		"trigger:" + triggerID.String():   "read_only",
		"messaging_bridge:" + ws.String(): "sandboxed_repo",
	}
	for k, want := range wantProfiles {
		if gotProfiles[k] != want {
			t.Errorf("assignment[%q] = %q, want %q (all: %+v)", k, gotProfiles[k], want, capResp.Assignments)
		}
	}
}
