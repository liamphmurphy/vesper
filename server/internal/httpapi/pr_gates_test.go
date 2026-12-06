package httpapi

import (
	"context"
	"encoding/json"
	"net/http"
	"strings"
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/prgates"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/secrets"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

func TestPersonaPRGatesCRUDAndCatalog(t *testing.T) {
	t.Parallel()
	e := newChatEnv(t)

	// Catalog lists all 10 gates and 4 presets.
	cat := e.want("GET", "/pr-gates/catalog", nil, http.StatusOK)
	gates := cat["gates"].([]any)
	presets := cat["presets"].([]any)
	if len(gates) != prgates.TotalGates() || len(presets) != 4 {
		t.Fatalf("catalog gates=%d presets=%d", len(gates), len(presets))
	}

	// Create persona with strict preset expanded automatically.
	created := e.want("POST", "/personas", map[string]any{
		"name":         "JudyGate",
		"color":        "#9b8cff",
		"capabilities": map[string]any{"code": true, "images": false},
		"pr_gates":     map[string]any{"preset": "strict"},
	}, http.StatusCreated)
	id := created["id"].(string)
	pg := created["pr_gates"].(map[string]any)
	if pg["preset"] != "strict" || pg["pr_contract"] != true || pg["no_unwired_exports"] != true || pg["max_changed_lines"].(float64) != 400 {
		t.Fatalf("created pr_gates = %v", pg)
	}

	// Patch persona to a custom subset of checkboxes -> canonicalizes to "custom".
	patched := e.want("PATCH", "/personas/"+id, map[string]any{
		"revision": created["revision"],
		"pr_gates": map[string]any{
			"preset":                  "custom",
			"pr_contract":             true,
			"clean_worktree":          true,
			"no_secrets_and_patterns": true,
			"tests":                   true,
		},
	}, http.StatusOK)
	pg2 := patched["pr_gates"].(map[string]any)
	if pg2["preset"] != "custom" || pg2["tests"] != true || pg2["build"] == true {
		t.Fatalf("patched pr_gates = %v", pg2)
	}

	// The ask-first run mode round-trips without turning the preset custom.
	asked := e.want("PATCH", "/personas/"+id, map[string]any{
		"revision": patched["revision"],
		"pr_gates": map[string]any{"preset": "standard", "run_mode": "ask"},
	}, http.StatusOK)
	pg3 := asked["pr_gates"].(map[string]any)
	if pg3["run_mode"] != "ask" || pg3["preset"] != "standard" {
		t.Fatalf("ask run mode pr_gates = %v", pg3)
	}
	patched = asked

	// Invalid title bound is rejected with 422.
	e.invalid("PATCH", "/personas/"+id, map[string]any{
		"revision": patched["revision"],
		"pr_gates": map[string]any{
			"pr_contract":      true,
			"max_title_length": 5,
		},
	}, "pr_gates.max_title_length", "between")
}

func TestRepositoryPushPolicyPreservesGateConfig(t *testing.T) {
	t.Parallel()
	e := newChatEnv(t)
	repo := "https://github.com/acme/alpha.git"

	// Set custom repo gate_config and gate_storage=internal with auto_push=false; must appear in list.
	saved := e.want("PUT", "/repository-push-policies", map[string]any{
		"repository":   repo,
		"auto_push":    false,
		"gate_storage": "internal",
		"gate_config": map[string]any{
			"version": 1,
			"commands": map[string]any{
				"lint": []map[string]any{{"name": "Vet", "run": "go vet ./..."}},
			},
			"forbidden_patterns": []map[string]any{
				{"id": "no-todo", "name": "No TODO", "pattern": `TODO_BLOCK`},
			},
		},
	}, http.StatusOK)
	if saved["auto_push"] != false || saved["gate_config"] == nil || saved["gate_storage"] != "internal" {
		t.Fatalf("saved policy = %v", saved)
	}

	list := e.want("GET", "/repository-push-policies", nil, http.StatusOK)["policies"].([]any)
	if len(list) != 1 || list[0].(map[string]any)["repository"] != repo || list[0].(map[string]any)["gate_storage"] != "internal" {
		t.Fatalf("policies = %v", list)
	}

	// Updating auto_push alone must NOT wipe gate_config or gate_storage!
	toggled := e.want("PUT", "/repository-push-policies", map[string]any{
		"repository": repo,
		"auto_push":  true,
	}, http.StatusOK)
	if toggled["auto_push"] != true || toggled["gate_config"] == nil || toggled["gate_storage"] != "internal" {
		t.Fatalf("toggled policy lost gate_config or gate_storage: %v", toggled)
	}

	// Setting gate_storage alone (no auto_push, no gate_config) still surfaces in list.
	repoTwo := "https://github.com/acme/beta.git"
	storageOnly := e.want("PUT", "/repository-push-policies", map[string]any{
		"repository":   repoTwo,
		"auto_push":    false,
		"gate_storage": "repo",
	}, http.StatusOK)
	if storageOnly["gate_storage"] != "repo" {
		t.Fatalf("storageOnly = %v", storageOnly)
	}
	list2 := e.want("GET", "/repository-push-policies", nil, http.StatusOK)["policies"].([]any)
	if len(list2) != 2 {
		t.Fatalf("expected 2 policies after storage-only save, got %v", list2)
	}

	// Invalid gate_storage is rejected.
	e.invalid("PUT", "/repository-push-policies", map[string]any{
		"repository":   repo,
		"auto_push":    false,
		"gate_storage": "invalid-mode",
	}, "gate_storage", "unset, repo, or internal")
}

func TestPRGateProposalFlowAndMCPTools(t *testing.T) {
	t.Parallel()
	e := newChatEnv(t)
	ctx := context.Background()
	ws := e.me.WorkspaceID

	p := e.want("POST", "/personas", map[string]any{
		"name":         "Builder",
		"color":        "#4cb782",
		"capabilities": map[string]any{"code": true, "images": false},
	}, http.StatusCreated)
	pID := uuid.MustParse(p["id"].(string))

	chat, err := e.runs.StartChat(ctx, ws, e.me.ID, runs.ChatInput{
		Project:   "PAY",
		PersonaID: &pID,
	})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := e.runs.SetChatRepository(ctx, ws, e.me.ID, chat.ID, "acme/alpha", nil); err != nil {
		t.Fatal(err)
	}
	if _, err := e.runs.PostChatMessage(ctx, ws, e.me.ID, chat.ID, runs.ChatMessageInput{Body: "help me configure PR quality gates"}); err != nil {
		t.Fatal(err)
	}
	chat, _ = e.q.GetChatSession(ctx, store.GetChatSessionParams{ID: chat.ID, WorkspaceID: ws})
	runID := *chat.CurrentRunID
	if _, err := e.pool.Exec(ctx, "UPDATE runs SET state='running' WHERE id=$1", runID); err != nil {
		t.Fatal(err)
	}
	tok, _, err := agents.IssueToken(ctx, e.q, chat.AgentID, "run", "pr-gates-test", &runID, nil, nil)
	if err != nil {
		t.Fatal(err)
	}

	// 1. get_pr_gate_config over real agent tool HTTP route reads persona's off policy + unset gate_storage + catalog.
	code, cfgMap := e.tool(tok, "get_pr_gate_config", map[string]any{})
	if code != http.StatusOK || cfgMap["persona_name"] != "Builder" || cfgMap["enabled_count"].(float64) != 0 {
		t.Fatalf("get_pr_gate_config = %d %v", code, cfgMap)
	}
	if rp, ok := cfgMap["repository_policy"].(map[string]any); !ok || rp["gate_storage"] != "unset" {
		t.Fatalf("expected repository_policy.gate_storage=unset, got %v", cfgMap["repository_policy"])
	}

	// 2. validate_gates_yaml catches invalid regex and approves valid YAML with dry-run match.
	code, badVal := e.tool(tok, "validate_gates_yaml", map[string]any{
		"yaml": "version: 1\nforbidden_patterns:\n  - name: bad\n    pattern: '['\n",
	})
	if code != http.StatusOK || badVal["valid"] != false {
		t.Fatalf("validate_gates_yaml bad = %d %v", code, badVal)
	}
	code, goodVal := e.tool(tok, "validate_gates_yaml", map[string]any{
		"yaml":         "version: 1\ncommands:\n  lint:\n    - name: Vet\n      run: go vet ./...\n      when_changed: [\"server/**\"]\n",
		"sample_paths": []string{"server/main.go"},
	})
	if code != http.StatusOK || goodVal["valid"] != true {
		t.Fatalf("validate_gates_yaml good = %d %v", code, goodVal)
	}
	matched := goodVal["matched_commands"].(map[string]any)
	if len(matched[prgates.GateLint].([]any)) != 1 {
		t.Fatalf("unexpected matched_commands: %v", matched)
	}

	// 3. propose_pr_gate_settings stages an approval-gated proposal for BOTH persona & repo (with internal storage).
	code, propRes := e.tool(tok, "propose_pr_gate_settings", map[string]any{
		"pr_gates":     map[string]any{"preset": "standard"},
		"gate_storage": "internal",
		"repo_config": map[string]any{
			"version":  1,
			"commands": map[string]any{"tests": []map[string]any{{"name": "Unit", "run": "go test ./..."}}},
		},
		"summary": "Enable Standard PR gates on Builder and save Go tests internally for acme/alpha",
	})
	if code != http.StatusOK || propRes["gate_storage"] != "internal" {
		t.Fatalf("propose_pr_gate_settings = %d %v", code, propRes)
	}
	propID := propRes["proposal_id"].(string)

	// Persona Dock sees waiting_approval=true while proposal is pending.
	dock := e.want("GET", "/persona-dock", nil, http.StatusOK)
	entries := dock["personas"].([]any)
	if len(entries) == 0 || !entries[0].(map[string]any)["chats"].([]any)[0].(map[string]any)["waiting_approval"].(bool) {
		t.Fatalf("persona dock missing waiting_approval for pending pr gate proposal: %v", dock)
	}

	// List endpoint shows the pending proposal including proposed_gate_storage.
	listed := e.want("GET", "/chats/"+chat.ID.String()+"/pr-gate-proposals", nil, http.StatusOK)["proposals"].([]any)
	if len(listed) != 1 || listed[0].(map[string]any)["state"] != "pending" || listed[0].(map[string]any)["proposed_gate_storage"] != "internal" {
		t.Fatalf("listed proposals = %v", listed)
	}

	// Approve applies persona pr_gates, repository gate_config, AND gate_storage atomically!
	approved := e.want("POST", "/chats/"+chat.ID.String()+"/pr-gate-proposals/"+propID, map[string]any{"decision": "approve"}, http.StatusOK)
	if approved["state"] != "approved" {
		t.Fatalf("approved = %v", approved)
	}
	gotPersona := e.want("GET", "/personas/"+pID.String(), nil, http.StatusOK)
	if gotPersona["pr_gates"].(map[string]any)["preset"] != "standard" {
		t.Fatalf("persona not updated after proposal approval: %v", gotPersona["pr_gates"])
	}
	policies := e.want("GET", "/repository-push-policies", nil, http.StatusOK)["policies"].([]any)
	if len(policies) != 1 || policies[0].(map[string]any)["gate_config"] == nil || policies[0].(map[string]any)["gate_storage"] != "internal" {
		t.Fatalf("repo gate_config/gate_storage not updated after proposal approval: %v", policies)
	}

	// Storage-only proposal with non-canonical repo slug ("acme/alpha" / missing .git)
	// canonicalizes to the attached repo_url and updates without wiping gate_config.
	code, storageProp := e.tool(tok, "propose_pr_gate_settings", map[string]any{
		"repository":   "https://github.com/acme/alpha",
		"gate_storage": "repo",
		"pr_gates":     map[string]any{"preset": "standard", "codegen_sync": true},
		"summary":      "Switch acme/alpha to checked-in .vesper/gates.yaml and enable codegen sync",
	})
	if code != http.StatusOK || storageProp["gate_storage"] != "repo" || storageProp["repository"] != "https://github.com/acme/alpha.git" {
		t.Fatalf("storage-only propose_pr_gate_settings = %d %v", code, storageProp)
	}
	e.want("POST", "/chats/"+chat.ID.String()+"/pr-gate-proposals/"+storageProp["proposal_id"].(string), map[string]any{"decision": "approve"}, http.StatusOK)
	policiesAfter := e.want("GET", "/repository-push-policies", nil, http.StatusOK)["policies"].([]any)
	if len(policiesAfter) != 1 || policiesAfter[0].(map[string]any)["gate_storage"] != "repo" || policiesAfter[0].(map[string]any)["gate_config"] == nil {
		t.Fatalf("storage-only approval failed or wiped gate_config: %v", policiesAfter)
	}
	gotPersonaAfter := e.want("GET", "/personas/"+pID.String(), nil, http.StatusOK)["pr_gates"].(map[string]any)
	if gotPersonaAfter["preset"] != "custom" || gotPersonaAfter["tests"] != true || gotPersonaAfter["codegen_sync"] != true {
		t.Fatalf("standard + codegen_sync proposal lost preset gates: %v", gotPersonaAfter)
	}

	// 4. Synchronous request_push PR contract enforcement now blocks bad PR title/body!
	code, badPush := e.tool(tok, "request_push", map[string]any{
		"branch": "feat/test-gate",
		"title":  "Short title",
		"body":   "Missing all required sections",
	})
	badPushRaw, _ := json.Marshal(badPush)
	if code == http.StatusOK || !strings.Contains(string(badPushRaw), "missing PR body sections") {
		t.Fatalf("expected synchronous pr_contract failure on request_push, got %d %s", code, badPushRaw)
	}

	// Valid PR contract succeeds and seeds gate_report on push_requests (9 gates enabled now)!
	code, okPush := e.tool(tok, "request_push", map[string]any{
		"branch": "feat/test-gate",
		"title":  "Add PR quality gates",
		"body":   "## Problem\nBugs slipped.\n## Change\nAdded gates.\n## Verification\ngo test\n## Risk\nLow.",
	})
	if code != http.StatusOK || okPush["gates_enabled"].(float64) != 9 {
		t.Fatalf("valid request_push = %d %v", code, okPush)
	}
	pushes := e.want("GET", "/chats/"+chat.ID.String()+"/push-requests", nil, http.StatusOK)["requests"].([]any)
	if len(pushes) != 1 || pushes[0].(map[string]any)["gate_report"] == nil {
		t.Fatalf("push request missing seeded gate_report: %v", pushes)
	}

	// 5. skip_gates needs the person's words, so a persona can't skip silently.
	code, noReason := e.tool(tok, "request_push", map[string]any{
		"branch": "feat/skip-gates", "title": "Skip the gates", "body": "No sections", "skip_gates": true,
	})
	if code == http.StatusOK {
		t.Fatalf("skip_gates without a reason = %d %v", code, noReason)
	}

	// With the reason, the PR contract isn't checked and the seeded report
	// records the skip for staging and the push card.
	code, skipped := e.tool(tok, "request_push", map[string]any{
		"branch": "feat/skip-gates", "title": "Skip the gates", "body": "No sections",
		"skip_gates": true, "skip_gates_reason": "skip PR gates",
	})
	if code != http.StatusOK || skipped["gates_skipped"] != true {
		t.Fatalf("request_push with skip_gates = %d %v", code, skipped)
	}
	pushes = e.want("GET", "/chats/"+chat.ID.String()+"/push-requests", nil, http.StatusOK)["requests"].([]any)
	var skippedReport map[string]any
	for _, raw := range pushes {
		if pr := raw.(map[string]any); pr["branch"] == "feat/skip-gates" {
			skippedReport, _ = pr["gate_report"].(map[string]any)
		}
	}
	if skippedReport == nil || skippedReport["gates_skipped"] != true || skippedReport["skip_reason"] != "skip PR gates" {
		t.Fatalf("skipped push gate_report = %v", skippedReport)
	}
	for _, raw := range skippedReport["checks"].([]any) {
		ch := raw.(map[string]any)
		wantSkipped := ch["id"] != prgates.GateNoSecretsAndPatterns
		if (ch["status"] == "skipped") != wantSkipped {
			t.Fatalf("check %v status %v, want skipped=%v", ch["id"], ch["status"], wantSkipped)
		}
	}
}

func TestDecidePushRequestEnforcesOverrideOnFailedGates(t *testing.T) {
	t.Parallel()
	var sec *secrets.Service
	e := newChatEnvServer(t, nil, func(s *Server) {
		sec = &secrets.Service{Q: s.Q, Box: testBox(t)}
		s.Secrets = sec
	})
	ctx := context.Background()
	ws := e.me.WorkspaceID

	// Configure a fake GitHub token so DecidePushRequest reaches the gate check.
	if _, err := sec.Set(ctx, ws, e.me.ID, secrets.SetInput{Name: "git:pat", Value: "ghp_test"}); err != nil {
		t.Fatal(err)
	}

	chat, err := e.runs.StartChat(ctx, ws, e.me.ID, runs.ChatInput{Project: "PAY"})
	if err != nil {
		t.Fatal(err)
	}
	asst, err := e.q.GetAgentByHandle(ctx, store.GetAgentByHandleParams{WorkspaceID: ws, Handle: "assistant"})
	if err != nil {
		t.Fatal(err)
	}
	reqRow, err := e.q.CreatePushRequest(ctx, store.CreatePushRequestParams{
		WorkspaceID: ws, UserID: e.me.ID, ChatID: chat.ID, AgentID: asst.ID,
		RepoUrl: "https://github.com/acme/alpha.git", Branch: "feat/gated", Title: "Gated PR", Body: "Body",
	})
	if err != nil {
		t.Fatal(err)
	}
	failedReport, _ := json.Marshal(prgates.Report{
		Status:          prgates.StatusFailed,
		Preset:          prgates.PresetStandard,
		FailedCount:     1,
		TotalCount:      1,
		BlockAutoPush:   true,
		RequireOverride: true,
		Checks: []prgates.GateResult{
			{ID: prgates.GateTests, Name: "Tests pass", Tier: 2, Category: "verification", Status: prgates.StatusFailed, Summary: "exit 1", Blocking: true},
		},
	})
	base, head, ref, baseBranch := "1111111111111111111111111111111111111111", "2222222222222222222222222222222222222222", "vesper/stage-1", "main"
	if _, err := e.q.SetPushRequestStaged(ctx, store.SetPushRequestStagedParams{
		ID: reqRow.ID, BaseBranch: &baseBranch, BaseSha: &base, HeadSha: &head, StagingRef: &ref,
		Commits: []byte(`[]`), Files: []byte(`[]`), GateReport: failedReport,
	}); err != nil {
		t.Fatal(err)
	}

	// Normal push without override_gates=true is refused with 409!
	code, body := e.do("POST", "/push-requests/"+reqRow.ID.String(), map[string]any{"decision": "push"})
	bodyRaw, _ := json.Marshal(body)
	if code != http.StatusConflict || !strings.Contains(string(bodyRaw), "override_gates") {
		t.Fatalf("push without override = %d %s, want 409 requiring override_gates", code, bodyRaw)
	}

	// Always allow on a failed-gate push is also refused with 409!
	code, body = e.do("POST", "/push-requests/"+reqRow.ID.String(), map[string]any{"decision": "always", "override_gates": true})
	bodyRaw, _ = json.Marshal(body)
	if code != http.StatusConflict || !strings.Contains(string(bodyRaw), "Always allow") {
		t.Fatalf("always on failed gate = %d %s, want 409", code, bodyRaw)
	}

	// Deny works without override.
	denied := e.want("POST", "/push-requests/"+reqRow.ID.String(), map[string]any{"decision": "deny"}, http.StatusOK)
	if denied["state"] != "declined" {
		t.Fatalf("denied = %v", denied)
	}
}

func TestRemediatePushRequestGatesEndpoint(t *testing.T) {
	t.Parallel()
	e := newChatEnv(t)
	ctx := context.Background()
	ws := e.me.WorkspaceID

	// Persona PR gates CRUD validates auto_remediate and max_remediation_attempts.
	coding := e.want("POST", "/personas", map[string]any{
		"name":         "RemediateBot",
		"color":        "#4f8cff",
		"capabilities": map[string]any{"code": true, "images": false},
		"pr_gates": map[string]any{
			"preset":                   "standard",
			"auto_remediate":           true,
			"max_remediation_attempts": 3,
		},
	}, http.StatusCreated)
	pg := coding["pr_gates"].(map[string]any)
	if pg["preset"] != "custom" || pg["auto_remediate"] != true || pg["max_remediation_attempts"].(float64) != 3 {
		t.Fatalf("created pr_gates = %v", pg)
	}
	e.invalid("PATCH", "/personas/"+coding["id"].(string), map[string]any{
		"revision": coding["revision"],
		"pr_gates": map[string]any{
			"preset":                   "standard",
			"max_remediation_attempts": 9,
		},
	}, "pr_gates.max_remediation_attempts", "between")

	codingID := uuid.MustParse(coding["id"].(string))
	chat, err := e.runs.StartChat(ctx, ws, e.me.ID, runs.ChatInput{Project: "PAY", PersonaID: &codingID})
	if err != nil {
		t.Fatal(err)
	}
	asst, err := e.q.GetAgentByHandle(ctx, store.GetAgentByHandleParams{WorkspaceID: ws, Handle: "assistant"})
	if err != nil {
		t.Fatal(err)
	}

	makeStagedPush := func(chatID uuid.UUID, branch string, rep prgates.Report) store.PushRequest {
		t.Helper()
		reqRow, err := e.q.CreatePushRequest(ctx, store.CreatePushRequestParams{
			WorkspaceID: ws, UserID: e.me.ID, ChatID: chatID, AgentID: asst.ID,
			RepoUrl: "https://github.com/acme/alpha.git", Branch: branch, Title: "Fix " + branch, Body: "## Problem\nP",
		})
		if err != nil {
			t.Fatal(err)
		}
		raw, _ := json.Marshal(rep)
		base, head, ref, baseBranch := "1111111111111111111111111111111111111111", "2222222222222222222222222222222222222222", "vesper/stage-"+branch, "main"
		staged, err := e.q.SetPushRequestStaged(ctx, store.SetPushRequestStagedParams{
			ID: reqRow.ID, BaseBranch: &baseBranch, BaseSha: &base, HeadSha: &head, StagingRef: &ref,
			Commits: []byte(`[]`), Files: []byte(`[]`), GateReport: raw,
		})
		if err != nil {
			t.Fatal(err)
		}
		return staged
	}

	// Passing push request is rejected (nothing to remediate).
	passingReq := makeStagedPush(chat.ID, "feat/passing", prgates.Report{
		Status:      prgates.StatusPassed,
		PassedCount: 1,
		TotalCount:  1,
		Checks:      []prgates.GateResult{{ID: prgates.GateLint, Name: "Lint", Status: prgates.StatusPassed, Blocking: true}},
	})
	code, _ := e.do("POST", "/push-requests/"+passingReq.ID.String()+"/remediate-gates", nil)
	if code != http.StatusConflict {
		t.Fatalf("remediate passing push = %d, want 409", code)
	}

	// Failed pending push request queues a remediation message on the originating chat.
	failedReq := makeStagedPush(chat.ID, "feat/needs-fix", prgates.Report{
		Status:                 prgates.StatusFailed,
		Preset:                 prgates.PresetStandard,
		FailedCount:            1,
		TotalCount:             1,
		BlockAutoPush:          true,
		RequireOverride:        true,
		RemediationAttempt:     2,
		MaxRemediationAttempts: 2,
		Checks: []prgates.GateResult{{
			ID:       prgates.GateLint,
			Name:     "Lint & format clean",
			Tier:     2,
			Category: "verification",
			Status:   prgates.StatusFailed,
			Command:  "make lint-server",
			Summary:  "go vet failed",
			Detail:   "server/foo.go:12: unreachable code",
			Blocking: true,
		}},
	})

	// Verify listPushRequests decodes remediation metadata cleanly.
	pushes := e.want("GET", "/chats/"+chat.ID.String()+"/push-requests", nil, http.StatusOK)["requests"].([]any)
	foundMeta := false
	for _, rawP := range pushes {
		pm := rawP.(map[string]any)
		if pm["id"] == failedReq.ID.String() {
			gr := pm["gate_report"].(map[string]any)
			if gr["remediation_attempt"].(float64) == 2 && gr["max_remediation_attempts"].(float64) == 2 {
				foundMeta = true
			}
		}
	}
	if !foundMeta {
		t.Fatalf("expected gate_report remediation metadata in listPushRequests: %v", pushes)
	}

	msg := e.want("POST", "/push-requests/"+failedReq.ID.String()+"/remediate-gates", nil, http.StatusCreated)
	bodyMd := msg["body_md"].(string)
	for _, want := range []string{"feat/needs-fix", "Lint & format clean", "make lint-server", "unreachable code", "run_pr_gates", "request_push"} {
		if !strings.Contains(bodyMd, want) {
			t.Fatalf("remediation message missing %q:\n%s", want, bodyMd)
		}
	}

	// Repeating while chat is running is refused with 409.
	code, body := e.do("POST", "/push-requests/"+failedReq.ID.String()+"/remediate-gates", nil)
	rawBody, _ := json.Marshal(body)
	if code != http.StatusConflict || !strings.Contains(string(rawBody), "wait for the current reply") {
		t.Fatalf("remediate while running = %d %s, want 409", code, rawBody)
	}

	// Declined push request cannot be remediated.
	e.want("POST", "/push-requests/"+failedReq.ID.String(), map[string]any{"decision": "deny"}, http.StatusOK)
	code, _ = e.do("POST", "/push-requests/"+failedReq.ID.String()+"/remediate-gates", nil)
	if code != http.StatusConflict {
		t.Fatalf("remediate declined push = %d, want 409", code)
	}

	// Non-coding persona cannot remediate gates.
	nonCoding := e.want("POST", "/personas", map[string]any{
		"name":         "WriterOnly",
		"color":        "#f0a000",
		"capabilities": map[string]any{"code": false, "images": false},
	}, http.StatusCreated)
	nonCodingID := uuid.MustParse(nonCoding["id"].(string))
	noCodeChat, err := e.runs.StartChat(ctx, ws, e.me.ID, runs.ChatInput{Project: "PAY", PersonaID: &nonCodingID})
	if err != nil {
		t.Fatal(err)
	}
	noCodeReq := makeStagedPush(noCodeChat.ID, "feat/no-code", prgates.Report{
		Status:      prgates.StatusFailed,
		FailedCount: 1,
		TotalCount:  1,
		Checks:      []prgates.GateResult{{ID: prgates.GateTests, Name: "Tests pass", Status: prgates.StatusFailed, Blocking: true}},
	})
	code, body = e.do("POST", "/push-requests/"+noCodeReq.ID.String()+"/remediate-gates", nil)
	rawBody, _ = json.Marshal(body)
	if code != http.StatusConflict || !strings.Contains(string(rawBody), "cannot write code") {
		t.Fatalf("remediate non-coding persona = %d %s, want 409", code, rawBody)
	}
}
