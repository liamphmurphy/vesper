package httpapi

import (
	"encoding/json"
	"strings"
	"testing"

	"github.com/google/uuid"
	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

func TestKnowledgeBaseHTTPAndMCPTools(t *testing.T) {
	t.Parallel()
	e := newChatEnv(t)
	ctx := t.Context()

	// Seed pages in a folder (one private, one shared).
	p1 := e.want("POST", "/knowledge/pages", map[string]any{
		"title":   "Alpha",
		"path":    "Projects/Alpha",
		"body_md": "Alpha project notes with enough words to count.",
		"properties": map[string]any{
			"status":   "Active",
			"priority": 1,
			"tags":     []string{"work", "q4"},
		},
	}, 200)
	p2 := e.want("POST", "/knowledge/pages", map[string]any{
		"title":    "Beta",
		"path":     "Projects/Beta",
		"audience": "shared",
		"body_md":  "Beta shared specification.",
		"properties": map[string]any{
			"status":   "Planned",
			"priority": 2,
			"tags":     []string{"work"},
		},
	}, 200)
	p1ID := p1["id"].(string)
	p2ID := p2["id"].(string)

	// 1. REST CRUD for Knowledge Bases.
	created := e.want("POST", "/knowledge/bases", map[string]any{
		"name":        "Projects Board",
		"description": "All projects",
		"folder":      "Projects",
		"view_type":   "board",
		"spec": map[string]any{
			"group_by":      "status",
			"board_columns": []string{"Planned", "Active", "Done"},
			"sort":          []map[string]any{{"field": "priority", "dir": "asc"}},
		},
	}, 200)
	baseID := created["id"].(string)

	listed := e.want("GET", "/knowledge/bases", nil, 200)
	if len(listed["bases"].([]any)) != 1 {
		t.Fatalf("expected 1 base, got %v", listed)
	}

	got := e.want("GET", "/knowledge/bases/"+baseID, nil, 200)
	if got["name"] != "Projects Board" || got["view_type"] != "board" {
		t.Fatalf("GET base: %v", got)
	}

	rowsRes := e.want("GET", "/knowledge/bases/"+baseID+"/rows", nil, 200)
	if int(rowsRes["total"].(float64)) != 2 || len(rowsRes["groups"].([]any)) != 3 {
		t.Fatalf("GET base rows: %v", rowsRes)
	}

	// Ad-hoc YAML query endpoint.
	yamlRes := e.want("POST", "/knowledge/bases/query", map[string]any{
		"raw": "folder: Projects\nfilters:\n  - field: status\n    op: eq\n    value: Active\n",
	}, 200)
	if int(yamlRes["total"].(float64)) != 1 {
		t.Fatalf("POST base query yaml: %v", yamlRes)
	}

	// Bulk cell update endpoint.
	cellRes := e.want("PATCH", "/knowledge/bases/cells", map[string]any{
		"updates": []map[string]any{
			{"page_id": p1ID, "set": map[string]any{"status": "Done", "owner": "Liam"}},
		},
	}, 200)
	updatedRows := cellRes["updated"].([]any)
	if len(updatedRows) != 1 {
		t.Fatalf("PATCH cells: %v", cellRes)
	}
	if updatedRows[0].(map[string]any)["properties"].(map[string]any)["status"] != "Done" {
		t.Fatalf("status not updated: %v", updatedRows[0])
	}

	// Update base metadata.
	e.want("PUT", "/knowledge/bases/"+baseID, map[string]any{
		"name":      "Projects Table",
		"folder":    "Projects",
		"view_type": "table",
		"spec":      map[string]any{"limit": 20},
	}, 200)

	// 2. Persona MCP tools in a chat session.
	chat := e.newChat(nil)
	token := e.canvasToken(uuid.MustParse(chat["id"].(string)))

	code, lb := e.tool(token, "list_bases", map[string]any{})
	if code != 200 || len(lb["bases"].([]any)) != 1 {
		t.Fatalf("list_bases %d %v", code, lb)
	}

	code, qb := e.tool(token, "query_base", map[string]any{"name": "Projects Table"})
	if code != 200 || int(qb["total"].(float64)) != 2 {
		t.Fatalf("query_base by name %d %v", code, qb)
	}

	code, cb := e.tool(token, "create_base", map[string]any{
		"name":      "Active Work",
		"folder":    "Projects",
		"view_type": "gallery",
		"raw":       "filters:\n  - field: tags\n    op: has_tag\n    value: q4\n",
	})
	if code != 200 || cb["updated"] != false {
		t.Fatalf("create_base %d %v", code, cb)
	}
	newBaseID := cb["base"].(map[string]any)["id"].(string)

	code, qbNew := e.tool(token, "query_base", map[string]any{"base_id": newBaseID})
	if code != 200 || int(qbNew["total"].(float64)) != 1 {
		t.Fatalf("query_base by id %d %v", code, qbNew)
	}

	// Bulk update via update_base_properties respects persona controls:
	// p1 is direct -> published; set p2 to paused -> refused in batch!
	e.want("PUT", "/knowledge/pages/"+p2ID+"/controls", map[string]any{"direct": false, "paused": true}, 200)
	code, ubp := e.tool(token, "update_base_properties", map[string]any{
		"updates": []map[string]any{
			{"page": p1ID, "set": map[string]any{"status": "Shipped"}, "why": "Launched"},
			{"page": "Projects/Beta", "set": map[string]any{"status": "Active"}, "why": "Try paused"},
		},
	})
	if code != 200 {
		t.Fatalf("update_base_properties %d %v", code, ubp)
	}
	if int(ubp["updated"].(float64)) != 1 || int(ubp["failed"].(float64)) != 1 {
		t.Fatalf("expected 1 updated and 1 failed (paused), got %v", ubp)
	}

	// 3. Non-chat run token must NOT leak private pages via query_base.
	atlas, err := e.q.GetAgentByHandle(ctx, store.GetAgentByHandleParams{WorkspaceID: e.me.WorkspaceID, Handle: "atlas"})
	if err != nil {
		t.Fatal(err)
	}
	ticket, err := e.q.GetTicketByKey(ctx, store.GetTicketByKeyParams{WorkspaceID: e.me.WorkspaceID, Key: e.payKey})
	if err != nil {
		t.Fatal(err)
	}
	run, err := e.q.CreateRun(ctx, store.CreateRunParams{
		WorkspaceID:  e.me.WorkspaceID,
		TicketID:     &ticket.ID,
		AgentID:      atlas.ID,
		Mode:         "managed",
		State:        "running",
		Purpose:      "ticket",
		Harness:      "codex",
		Model:        "test",
		ResolvedSpec: json.RawMessage(`{}`),
	})
	if err != nil {
		t.Fatal(err)
	}
	runToken, _, err := agents.IssueToken(ctx, e.q, atlas.ID, "run", "bases-test", &run.ID, nil, nil)
	if err != nil {
		t.Fatal(err)
	}
	code, runQB := e.tool(runToken, "query_base", map[string]any{"spec": map[string]any{"folder": "Projects"}})
	if code != 200 || strings.Contains(fmtJSON(runQB), p1ID) || !strings.Contains(fmtJSON(runQB), p2ID) {
		t.Fatalf("run query_base visibility mismatch: %d %v", code, runQB)
	}

	// Delete base via REST.
	delRes := e.want("DELETE", "/knowledge/bases/"+baseID, nil, 200)
	if delRes["deleted"] != true {
		t.Fatalf("expected deleted=true, got %v", delRes)
	}
	e.want("GET", "/knowledge/bases/"+baseID, nil, 404)
}
