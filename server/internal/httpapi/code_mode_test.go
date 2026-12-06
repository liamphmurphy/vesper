package httpapi

import (
	"encoding/json"
	"net/http"
	"strings"
	"testing"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

func TestRunScriptInAChat(t *testing.T) {
	t.Parallel()
	e := newChatEnv(t)
	chat := uuid.MustParse(e.newChat(nil)["id"].(string))
	token := e.canvasToken(chat)

	code, out := e.tool(token, "run_script", map[string]any{"code": `
		const [me, spaces] = await Promise.all([tools.whoami({}), tools.list_spaces({})]);
		console.log("looked up", 2);
		const refused = await tools.patch_page({ ref: "x" }).then(() => "called", (err) => err.message);
		return { me: typeof me, spaces: typeof spaces, refused };`})
	if code != http.StatusOK || out["status"] != "ok" {
		t.Fatalf("run_script = %d %v", code, out)
	}
	result, _ := out["result"].(map[string]any)
	if result["me"] != "object" || result["spaces"] != "object" || !strings.Contains(result["refused"].(string), "isn't available in run_script") {
		t.Fatalf("result = %v", result)
	}
	if calls, _ := out["tool_calls"].([]any); len(calls) != 2 || out["tainted"] != false {
		t.Fatalf("tool_calls = %v tainted = %v", out["tool_calls"], out["tainted"])
	}

	// The chat's activity hears the script through run events: the harness
	// never sees the calls inside it.
	c, err := e.q.GetChatSession(t.Context(), store.GetChatSessionParams{ID: chat, WorkspaceID: e.me.WorkspaceID})
	if err != nil {
		t.Fatal(err)
	}
	var phases []string
	payloads := map[string]map[string]any{}
	rows, err := e.pool.Query(t.Context(), "SELECT payload FROM run_events WHERE run_id = $1 AND type = 'script' ORDER BY seq", c.CurrentRunID)
	if err != nil {
		t.Fatal(err)
	}
	for rows.Next() {
		var raw []byte
		var p map[string]any
		if err := rows.Scan(&raw); err != nil || json.Unmarshal(raw, &p) != nil {
			t.Fatal(err)
		}
		phases = append(phases, p["phase"].(string))
		payloads[p["phase"].(string)] = p
	}
	if got := strings.Join(phases, ","); got != "started,call,call,call,call,finished" {
		t.Fatalf("script events = %s", got)
	}
	// The live card shows the script's budget, and the Turn Inspector its
	// logs and result, from these events alone on every harness.
	if s := payloads["started"]; s["timeout_ms"] != float64(15000) || s["max_tool_calls"] != float64(25) || s["max_parallel"] != float64(8) {
		t.Fatalf("started event = %v", s)
	}
	f := payloads["finished"]
	logs, _ := f["logs"].([]any)
	got, _ := f["result"].(map[string]any)
	if len(logs) != 1 || logs[0] != "looked up 2" || got["me"] != "object" || f["result_bytes"].(float64) <= 0 {
		t.Fatalf("finished event = %v", f)
	}

	code, out = e.tool(token, "search_tools", map[string]any{"query": "read page"})
	found, _ := out["tools"].([]any)
	if code != http.StatusOK || len(found) == 0 {
		t.Fatalf("search_tools = %d %v", code, out)
	}
	if best := found[0].(map[string]any); best["name"] != "read_page" || !strings.Contains(best["signature"].(string), "ref: string") {
		t.Fatalf("search_tools ranks %v first", best)
	}

	// An agent that knows a tool's name asks for it as written, underscores
	// and all, often several at once.
	code, out = e.tool(token, "search_tools", map[string]any{"query": "search_knowledge"})
	found, _ = out["tools"].([]any)
	if code != http.StatusOK || len(found) == 0 || found[0].(map[string]any)["name"] != "search_knowledge" {
		t.Fatalf("search_tools for an exact name = %d %v", code, out)
	}
	code, out = e.tool(token, "search_tools", map[string]any{"query": "list_spaces search_knowledge"})
	names := map[any]bool{}
	found, _ = out["tools"].([]any)
	for _, f := range found {
		names[f.(map[string]any)["name"]] = true
	}
	if code != http.StatusOK || !names["list_spaces"] || !names["search_knowledge"] {
		t.Fatalf("search_tools for two names = %d %v", code, out)
	}
}

func TestCodeModeFollowsThePersona(t *testing.T) {
	t.Parallel()
	e := newChatEnv(t)
	persona := e.want("POST", "/personas", map[string]any{"name": "Archivist", "tone": "concise", "color": "#9b8cff"}, http.StatusCreated)
	if persona["code_mode"] != true {
		t.Fatalf("a new persona has code_mode %v, want true", persona["code_mode"])
	}
	updated := e.want("PATCH", "/personas/"+persona["id"].(string), map[string]any{"revision": persona["revision"], "code_mode": false}, http.StatusOK)
	if updated["code_mode"] != false {
		t.Fatalf("code_mode after PATCH = %v", updated["code_mode"])
	}

	chat := uuid.MustParse(e.newChat(map[string]any{"persona_id": persona["id"]})["id"].(string))
	token := e.canvasToken(chat)
	c, err := e.q.GetChatSession(t.Context(), store.GetChatSessionParams{ID: chat, WorkspaceID: e.me.WorkspaceID})
	if err != nil {
		t.Fatal(err)
	}
	run, err := e.q.GetRun(t.Context(), store.GetRunParams{ID: *c.CurrentRunID, WorkspaceID: e.me.WorkspaceID})
	if err != nil {
		t.Fatal(err)
	}
	spec, err := runs.Spec(run)
	if err != nil || agentdef.CodeModeOn(spec) {
		t.Fatalf("Code Mode is on for a persona that turned it off (spec err %v)", err)
	}
	if code, out := e.tool(token, "run_script", map[string]any{"code": "return 1;"}); code != http.StatusConflict || !strings.Contains(mustJSON(t, out), "Code Mode is off") {
		t.Fatalf("run_script with Code Mode off = %d %v", code, out)
	}
}
