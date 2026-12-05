package httpapi

import (
	"encoding/json"
	"net/http"
	"slices"
	"strings"
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

func TestSpaceCoordinatorEndToEndHTTPAndCodeMode(t *testing.T) {
	t.Parallel()
	e := newChatEnv(t)
	ctx := t.Context()

	coder := e.want("POST", "/personas", map[string]any{
		"name":     "CoordCoder",
		"tone":     "concise",
		"color":    "#5b8def",
		"can_code": true,
	}, http.StatusCreated)
	reviewer := e.want("POST", "/personas", map[string]any{
		"name":  "CoordReviewer",
		"tone":  "formal",
		"color": "#e07a5f",
	}, http.StatusCreated)
	coderID := uuid.MustParse(coder["id"].(string))
	reviewerID := uuid.MustParse(reviewer["id"].(string))

	// Create a Space with Coordinator mode enabled and soft budget + parallel caps.
	sp := e.want("POST", "/chat-spaces", map[string]any{
		"name":                             "Coordinator E2E",
		"persona_id":                       coderID,
		"coordinator_enabled":              true,
		"coordinator_default_tier":         "fast",
		"coordinator_thread_budget_tokens": 5000,
		"coordinator_max_parallel":         2,
	}, http.StatusCreated)
	spaceID := uuid.MustParse(sp["id"].(string))
	coordChatID := uuid.MustParse(sp["coordinator_chat_id"].(string))
	if sp["coordinator_default_tier"] != "fast" || sp["coordinator_thread_budget_tokens"] != float64(5000) || sp["coordinator_max_parallel"] != float64(2) {
		t.Fatalf("unexpected space coordinator config: %v", sp)
	}

	coordChatResp := e.want("GET", "/chats/"+coordChatID.String(), nil, http.StatusOK)
	if coordChatResp["is_coordinator"] != true {
		t.Fatalf("coordinator chat is_coordinator = %v, want true", coordChatResp["is_coordinator"])
	}

	// Start a turn on the Coordinator chat: its run must have purpose=space_coordinator
	// and strip repo coding scopes even though the Space persona has can_code=true.
	coordToken := e.canvasToken(coordChatID)
	coordSession, err := e.q.GetChatSession(ctx, store.GetChatSessionParams{ID: coordChatID, WorkspaceID: e.me.WorkspaceID})
	if err != nil {
		t.Fatal(err)
	}
	coordRun, err := e.q.GetRun(ctx, store.GetRunParams{ID: *coordSession.CurrentRunID, WorkspaceID: e.me.WorkspaceID})
	if err != nil {
		t.Fatal(err)
	}
	if coordRun.Purpose != runs.PurposeSpaceCoordinator {
		t.Fatalf("coordinator run purpose = %q, want %q", coordRun.Purpose, runs.PurposeSpaceCoordinator)
	}
	coordSpec, err := runs.Spec(coordRun)
	if err != nil {
		t.Fatal(err)
	}
	for _, sc := range coordSpec.Scopes {
		if sc.Scope == "repo:read" || sc.Scope == "repo:write" || sc.Scope == "tests:run" {
			t.Fatalf("coordinator run leaked coding scope %q despite orchestration-only policy", sc.Scope)
		}
	}
	if !agentdef.CodeModeOn(coordSpec) || coordSpec.HarnessOptions[agentdef.OptionSpaceCoordinator] != "true" {
		t.Fatalf("expected CodeModeOn and OptionSpaceCoordinator on coordinator run")
	}

	// Normal chat in the same Space must NOT see coordinator tools.
	normalChat := uuid.MustParse(e.newChat(map[string]any{"space_id": spaceID})["id"].(string))
	normalToken := e.canvasToken(normalChat)

	if code, out := e.tool(normalToken, "list_space_threads", map[string]any{}); code != http.StatusConflict {
		t.Fatalf("normal chat list_space_threads = %d %v, want 409", code, out)
	}
	if code, out := e.tool(normalToken, "spawn_space_thread", map[string]any{"title": "Nope", "brief": "Nope"}); code != http.StatusConflict {
		t.Fatalf("normal chat spawn_space_thread = %d %v, want 409", code, out)
	}
	// Coordinator must be refused coding/push tools.
	if code, out := e.tool(coordToken, "use_repository", map[string]any{"repository": "org/repo"}); code != http.StatusConflict {
		t.Fatalf("coordinator use_repository = %d %v, want 409", code, out)
	}
	if code, out := e.tool(coordToken, "request_push", map[string]any{"branch": "feat/x", "title": "x"}); code != http.StatusConflict {
		t.Fatalf("coordinator request_push = %d %v, want 409", code, out)
	}

	// search_tools exposes Coordinator read tools ONLY to space_coordinator runs.
	code, out := e.tool(coordToken, "search_tools", map[string]any{"query": "list_space_threads read_thread_digest"})
	if code != http.StatusOK {
		t.Fatalf("coordinator search_tools = %d %v", code, out)
	}
	coordFound := map[string]bool{}
	for _, item := range out["tools"].([]any) {
		coordFound[item.(map[string]any)["name"].(string)] = true
	}
	if !coordFound["list_space_threads"] || !coordFound["read_thread_digest"] {
		t.Fatalf("coordinator search_tools missing coordinator read tools: %v", coordFound)
	}
	code, out = e.tool(normalToken, "search_tools", map[string]any{"query": "list_space_threads"})
	if code != http.StatusOK {
		t.Fatalf("normal search_tools = %d %v", code, out)
	}
	for _, item := range out["tools"].([]any) {
		if item.(map[string]any)["name"] == "list_space_threads" {
			t.Fatalf("normal chat search_tools leaked list_space_threads")
		}
	}

	// Spawn two parallel child threads: default Space persona + cross-persona override by name.
	code, c1Out := e.tool(coordToken, "spawn_space_thread", map[string]any{
		"title": "Build API",
		"brief": "Implement endpoint X and return tests",
	})
	if code != http.StatusOK {
		t.Fatalf("spawn child 1 = %d %v", code, c1Out)
	}
	child1ID := uuid.MustParse(c1Out["chat_id"].(string))
	if c1Out["persona_id"] != coderID.String() || c1Out["token_budget_cap"] != float64(5000) || c1Out["tier"] != "fast" {
		t.Fatalf("unexpected child 1 response: %v", c1Out)
	}

	code, c2Out := e.tool(coordToken, "spawn_space_thread", map[string]any{
		"title":   "Review Design",
		"brief":   "Audit security invariants",
		"persona": "CoordReviewer",
		"tier":    "deep",
	})
	if code != http.StatusOK {
		t.Fatalf("spawn child 2 = %d %v", code, c2Out)
	}
	child2ID := uuid.MustParse(c2Out["chat_id"].(string))
	if c2Out["persona_id"] != reviewerID.String() || c2Out["tier"] != "deep" {
		t.Fatalf("unexpected child 2 response: %v", c2Out)
	}

	// 3rd spawn hits coordinator_max_parallel = 2.
	if code, out := e.tool(coordToken, "spawn_space_thread", map[string]any{
		"title": "Third",
		"brief": "Should hit parallel limit",
	}); code != http.StatusConflict {
		t.Fatalf("3rd spawn = %d %v, want 409", code, out)
	}

	// Code Mode run_script on Coordinator: parallel poll of list_space_threads + read_thread_digest,
	// while write tool spawn_space_thread is refused inside sandbox.
	code, scriptOut := e.tool(coordToken, "run_script", map[string]any{"code": `
		const [list, digest] = await Promise.all([
			tools.list_space_threads({}),
			tools.read_thread_digest({ chat_id: "` + child1ID.String() + `" })
		]);
		const refused = await tools.spawn_space_thread({ title: "x", brief: "y" }).then(() => "ok", (err) => err.message);
		return { count: list.threads.length, title: digest.title, tainted: digest.tainted, refused };`})
	if code != http.StatusOK || scriptOut["status"] != "ok" {
		t.Fatalf("coordinator run_script = %d %v", code, scriptOut)
	}
	resMap := scriptOut["result"].(map[string]any)
	if resMap["count"] != float64(2) || resMap["title"] != "Build API" || resMap["tainted"] != false ||
		!strings.Contains(resMap["refused"].(string), "isn't available in run_script") {
		t.Fatalf("unexpected script result: %v", resMap)
	}
	if scriptOut["tainted"] != false {
		t.Fatalf("clean child digest unexpectedly tainted script: %v", scriptOut)
	}

	// Record an untrusted external read (mail_read_thread) on Child 1's run, then verify
	// read_thread_digest propagates taint onto the Coordinator's run_script result.
	child1Row, err := e.q.GetChatSession(ctx, store.GetChatSessionParams{ID: child1ID, WorkspaceID: e.me.WorkspaceID})
	if err != nil {
		t.Fatal(err)
	}
	if err := e.q.AddRunEvent(ctx, store.AddRunEventParams{
		RunID:   *child1Row.CurrentRunID,
		Type:    "tool_call",
		Payload: json.RawMessage(`{"tool":"mail_read_thread"}`),
	}); err != nil {
		t.Fatal(err)
	}
	code, taintedScript := e.tool(coordToken, "run_script", map[string]any{"code": `
		const d = await tools.read_thread_digest({ chat_id: "` + child1ID.String() + `" });
		return { tainted: d.tainted, sources: d.taint_sources };`})
	if code != http.StatusOK || taintedScript["status"] != "ok" {
		t.Fatalf("tainted run_script = %d %v", code, taintedScript)
	}
	if taintedScript["tainted"] != true {
		t.Fatalf("expected run_script tainted=true after reading tainted child digest, got %v", taintedScript)
	}
	var taintSources []string
	for _, s := range taintedScript["taint_sources"].([]any) {
		taintSources = append(taintSources, s.(string))
	}
	if !slices.Contains(taintSources, "read_thread_digest") {
		t.Fatalf("expected taint_sources to contain read_thread_digest, got %v", taintSources)
	}

	// Steer child 2, resolve child 2, and stage 2 Space memory proposals.
	if code, out := e.tool(coordToken, "steer_space_thread", map[string]any{
		"chat_id": child2ID.String(),
		"message": "Focus on auth boundaries first",
	}); code != http.StatusOK {
		t.Fatalf("steer_space_thread = %d %v", code, out)
	}
	if code, out := e.tool(coordToken, "update_space_thread_state", map[string]any{
		"chat_id":         child2ID.String(),
		"state":           "resolved",
		"resolution_note": "Security audit complete with no blockers",
	}); code != http.StatusOK {
		t.Fatalf("update_space_thread_state = %d %v", code, out)
	}

	code, prop1Out := e.tool(coordToken, "propose_space_memory", map[string]any{
		"title": "API error contract",
		"fact":  "All coordinator endpoints return apperr structured errors.",
		"why":   "Observed across child threads.",
	})
	if code != http.StatusOK {
		t.Fatalf("propose_space_memory 1 = %d %v", code, prop1Out)
	}
	prop1ID := prop1Out["proposal_id"].(string)

	code, prop2Out := e.tool(coordToken, "propose_space_memory", map[string]any{
		"title": "Throwaway note",
		"fact":  "Temporary scratch detail to reject.",
	})
	if code != http.StatusOK {
		t.Fatalf("propose_space_memory 2 = %d %v", code, prop2Out)
	}
	prop2ID := prop2Out["proposal_id"].(string)

	// Simulate child 1 exceeding its 5000 token soft cap at turn end -> paused_budget.
	if _, err := e.q.AddRunUsage(ctx, store.AddRunUsageParams{
		ID:           *child1Row.CurrentRunID,
		InputTokens:  4000,
		OutputTokens: 2500,
	}); err != nil {
		t.Fatal(err)
	}
	paused, err := runs.RecordCoordinatorChildTurnFinish(ctx, e.q, child1Row, runs.CoordinatorTurnFinishInput{
		Replied: true,
		Reply:   "Finished draft, need one more pass.",
	})
	if err != nil || !paused {
		t.Fatalf("RecordCoordinatorChildTurnFinish paused=%v err=%v", paused, err)
	}

	// Verify GET /chats/{child1} surfaces budget pause & spend fields, and posting is blocked.
	c1Resp := e.want("GET", "/chats/"+child1ID.String(), nil, http.StatusOK)
	if c1Resp["parent_coordinator_chat_id"] != coordChatID.String() ||
		c1Resp["coordinator_state"] != "paused_budget" ||
		c1Resp["budget_paused_reason"] != "token_cap" ||
		c1Resp["token_budget_cap"] != float64(5000) ||
		c1Resp["tokens_used"] != float64(6500) {
		t.Fatalf("unexpected paused child GET /chats response: %v", c1Resp)
	}
	if code, out := e.do("POST", "/chats/"+child1ID.String()+"/messages", map[string]any{"body": "keep going"}); code != http.StatusConflict {
		t.Fatalf("posting to paused_budget child = %d %v, want 409", code, out)
	}

	// GET /inbox?space_id=... surfaces both budget_paused and space_memory_proposal as Needs You.
	inbox := e.want("GET", "/inbox?space_id="+spaceID.String(), nil, http.StatusOK)
	kinds := map[string]int{}
	for _, raw := range inbox["items"].([]any) {
		it := raw.(map[string]any)
		if it["space_id"] != spaceID.String() {
			t.Fatalf("inbox item leaked from another space: %v", it)
		}
		if it["needs_you"] != true {
			t.Fatalf("expected needs_you=true for %v", it["kind"])
		}
		kinds[it["kind"].(string)]++
		if it["kind"] == "budget_paused" && it["chat_id"] != child1ID.String() {
			t.Fatalf("budget_paused item chat_id = %v, want %s", it["chat_id"], child1ID)
		}
	}
	if kinds["budget_paused"] != 1 || kinds["space_memory_proposal"] != 2 {
		t.Fatalf("unexpected space-scoped inbox kinds: %v", kinds)
	}

	// GET /chat-spaces/{spaceId}/coordinator/threads returns live thread states, spend, and digests.
	threadsResp := e.want("GET", "/chat-spaces/"+spaceID.String()+"/coordinator/threads", nil, http.StatusOK)
	if threadsResp["max_parallel"] != float64(2) || threadsResp["default_tier"] != "fast" || len(threadsResp["threads"].([]any)) != 2 {
		t.Fatalf("unexpected coordinator threads response: %v", threadsResp)
	}

	// POST /chat-spaces/{spaceId}/coordinator/threads/{chatId}/budget (continue +10k tokens).
	continued := e.want("POST", "/chat-spaces/"+spaceID.String()+"/coordinator/threads/"+child1ID.String()+"/budget", map[string]any{
		"action":     "continue",
		"add_tokens": 10000,
	}, http.StatusOK)
	if continued["coordinator_state"] != "ready_for_review" || continued["token_budget_cap"] != float64(16500) || continued["budget_paused_reason"] != nil {
		t.Fatalf("unexpected continued child response: %v", continued)
	}

	// List & decide Space memory proposals: approve p1, reject p2.
	propsResp := e.want("GET", "/chat-spaces/"+spaceID.String()+"/memory-proposals?state=pending", nil, http.StatusOK)
	if len(propsResp["proposals"].([]any)) != 2 {
		t.Fatalf("pending memory proposals = %d, want 2", len(propsResp["proposals"].([]any)))
	}
	approved := e.want("POST", "/chat-spaces/"+spaceID.String()+"/memory-proposals/"+prop1ID+"/decide", map[string]any{"decision": "approve"}, http.StatusOK)
	if approved["state"] != "approved" || approved["memory_id"] == nil {
		t.Fatalf("expected approved memory proposal with memory_id, got %v", approved)
	}
	rejected := e.want("POST", "/chat-spaces/"+spaceID.String()+"/memory-proposals/"+prop2ID+"/decide", map[string]any{"decision": "reject"}, http.StatusOK)
	if rejected["state"] != "rejected" || rejected["memory_id"] != nil {
		t.Fatalf("expected rejected memory proposal without memory_id, got %v", rejected)
	}

	// Disabling Coordinator clears coordinator_chat_id cleanly.
	disabled := e.want("PATCH", "/chat-spaces/"+spaceID.String(), map[string]any{"coordinator_enabled": false}, http.StatusOK)
	if disabled["coordinator_chat_id"] != nil {
		t.Fatalf("expected nil coordinator_chat_id after disable, got %v", disabled["coordinator_chat_id"])
	}
}
