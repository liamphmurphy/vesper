package httpapi

import (
	"bufio"
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"regexp"
	"sort"
	"strings"
	"testing"
	"time"

	"github.com/liamphmurphy/vesper/server/internal/realtime"
)

type swiftContractBundle struct {
	Endpoints map[string]json.RawMessage `json:"endpoints"`
	SSELines  []string                   `json:"sse_lines"`
}

var (
	contractUUIDRe = regexp.MustCompile(`[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}`)
	contractTimeRe = regexp.MustCompile(`\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:\d{2})`)
)

func normalizeContractText(s string) string {
	seen := map[string]string{}
	out := contractUUIDRe.ReplaceAllStringFunc(s, func(u string) string {
		lo := strings.ToLower(u)
		if repl, ok := seen[lo]; ok {
			return repl
		}
		repl := fmt.Sprintf("00000000-0000-4000-8000-%012d", len(seen)+1)
		seen[lo] = repl
		return repl
	})
	return contractTimeRe.ReplaceAllString(out, "2026-12-03T12:00:00Z")
}

// compareContractShape enforces matching JSON keys and value types recursively
// without flaking on volatile runtime values (commits, host OS, or timestamps).
func compareContractShape(path string, want, got any, errs *[]string) {
	if fmt.Sprintf("%T", want) != fmt.Sprintf("%T", got) {
		*errs = append(*errs, fmt.Sprintf("%s: type want=%T got=%T", path, want, got))
		return
	}
	switch w := want.(type) {
	case map[string]any:
		g := got.(map[string]any)
		for k, wv := range w {
			if gv, ok := g[k]; !ok {
				*errs = append(*errs, path+"."+k+": missing in live Go response")
			} else {
				compareContractShape(path+"."+k, wv, gv, errs)
			}
		}
		for k := range g {
			if _, ok := w[k]; !ok {
				*errs = append(*errs, path+"."+k+": unexpected new field")
			}
		}
	case []any:
		g := got.([]any)
		if (len(w) == 0) != (len(g) == 0) {
			*errs = append(*errs, fmt.Sprintf("%s: array emptiness want=%d got=%d", path, len(w), len(g)))
			return
		}
		if len(w) == 0 {
			return
		}
		if _, isObj := w[0].(map[string]any); isObj {
			union := func(xs []any) map[string]any {
				u := map[string]any{}
				for _, x := range xs {
					if m, ok := x.(map[string]any); ok {
						for k, v := range m {
							if _, exists := u[k]; !exists {
								u[k] = v
							}
						}
					}
				}
				return u
			}
			compareContractShape(path+"[]", union(w), union(g), errs)
			return
		}
		compareContractShape(path+"[0]", w[0], g[0], errs)
	}
}

// TestSwiftHandRolledContracts verifies live JSON responses from non-OpenAPI
// hand-mounted routes and /events SSE frames match testdata/contracts/swift-handrolled-api.json,
// decoded by macos/Tests/VesperCoreTests/GoSwiftContractTests.swift.
func TestSwiftHandRolledContracts(t *testing.T) {
	t.Parallel()
	e := newChatEnvServer(t, nil, nil)
	e.want("POST", "/evals/suites", map[string]any{
		"name": "Contract Suite", "description": "Verifies Go-to-Swift decoding",
		"cases": []map[string]any{{"id": "c1", "name": "Greeting", "prompt": "Say hello", "expected_output": "hello", "assertions": []map[string]any{{"kind": "contains", "value": "hello", "weight": 1}}}},
	}, http.StatusCreated)
	e.want("POST", "/sheets", map[string]any{"title": "Contract Sheet"}, http.StatusCreated)
	e.want("POST", "/knowledge/bases", map[string]any{"name": "Contract Base", "folder": "notes"}, http.StatusOK)
	e.want("POST", "/retention/cards", map[string]any{"front": "What bridges Go and Swift?", "back": "Shared contract fixtures", "deck": "vesper"}, http.StatusCreated)
	e.want("POST", "/recordings", map[string]any{"title": "Contract Standup"}, http.StatusCreated)
	p1 := e.want("POST", "/personas", map[string]any{"name": "Alpha"}, http.StatusCreated)["id"].(string)
	p2 := e.want("POST", "/personas", map[string]any{"name": "Beta"}, http.StatusCreated)["id"].(string)
	e.want("POST", "/war-room/sessions", map[string]any{"title": "Contract Review", "prompt": "Keep hand-rolled contracts locked?", "persona_ids": []string{p1, p2}}, http.StatusCreated)

	routes := [][2]string{
		{"automations_triggers", "/api/v1/automations/triggers"}, {"calendar_sources", "/api/v1/calendar/sources"},
		{"capability_profiles", "/api/v1/capability-profiles"}, {"codegraph_repos", "/api/v1/codegraph/repos"},
		{"db_studio_connections", "/api/v1/db-studio/connections"}, {"doctor", "/api/v1/doctor"},
		{"evals_suites", "/api/v1/evals/suites"}, {"folder_syncs", "/api/v1/knowledge/folder-syncs"},
		{"heartbeat_digests", "/api/v1/heartbeat/digests?limit=5"}, {"knowledge_bases", "/api/v1/knowledge/bases"},
		{"local_models_status", "/api/v1/local-models/status"}, {"messaging_bridge_config", "/api/v1/messaging-bridge/config"},
		{"pr_workbench_feed", "/api/v1/github/prs"}, {"recordings", "/api/v1/recordings"},
		{"retention_cards", "/api/v1/retention/cards"}, {"search_status", "/api/v1/search/status"},
		{"sheets", "/api/v1/sheets"}, {"war_room_sessions", "/api/v1/war-room/sessions"},
	}

	endpoints := make(map[string]json.RawMessage, len(routes))
	for _, rt := range routes {
		res, err := http.Get(e.srv.URL + rt[1])
		if err != nil {
			t.Fatalf("GET %s: %v", rt[1], err)
		}
		body, _ := io.ReadAll(res.Body)
		_ = res.Body.Close()
		if res.StatusCode != http.StatusOK {
			t.Fatalf("GET %s = %d: %s", rt[1], res.StatusCode, string(body))
		}
		var compact bytes.Buffer
		if err := json.Compact(&compact, []byte(normalizeContractText(string(body)))); err != nil {
			t.Fatalf("compact %s: %v", rt[1], err)
		}
		endpoints[rt[0]] = json.RawMessage(compact.Bytes())
	}

	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	req, _ := http.NewRequestWithContext(ctx, http.MethodGet, e.srv.URL+"/events", nil)
	res, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatalf("GET /events: %v", err)
	}
	defer res.Body.Close()
	linesCh := make(chan string, 16)
	go func() {
		for sc := bufio.NewScanner(res.Body); sc.Scan(); {
			if strings.HasPrefix(sc.Text(), "data:") {
				linesCh <- normalizeContractText(sc.Text())
			}
		}
	}()
	time.Sleep(50 * time.Millisecond)
	e.hub.PublishEphemeral(realtime.ChatDeltaEvent{
		Type: "chat.delta", IDs: []string{"00000000-0000-4000-8000-000000000001"},
		ChatID: "00000000-0000-4000-8000-000000000001", RunID: "00000000-0000-4000-8000-000000000002",
		TurnID: "turn-1", Seq: 1, Delta: "Hello ",
	})
	e.hub.PublishEphemeral(realtime.RunEventPush{
		Type: "run.event", IDs: []string{"00000000-0000-4000-8000-000000000002"},
		RunID: "00000000-0000-4000-8000-000000000002", ChatID: "00000000-0000-4000-8000-000000000001",
		EventType: "tool_call", At: "2026-12-03T12:00:00Z", Payload: json.RawMessage(`{"tool":"read_file"}`),
	})
	e.hub.Publish(map[string]any{"type": "chat.updated", "ids": []string{"00000000-0000-4000-8000-000000000001"}})

	var sseLines []string
	for len(sseLines) < 3 {
		select {
		case line := <-linesCh:
			if strings.Contains(line, `"type":"chat.delta"`) || strings.Contains(line, `"type":"run.event"`) || strings.Contains(line, `"type":"chat.updated"`) {
				sseLines = append(sseLines, line)
			}
		case <-ctx.Done():
			t.Fatalf("timed out waiting for SSE contract lines, got %v", sseLines)
		}
	}
	sort.Strings(sseLines)

	fixturePath := filepath.Join("..", "..", "..", "testdata", "contracts", "swift-handrolled-api.json")
	if os.Getenv("UPDATE_SWIFT_CONTRACTS") == "1" {
		out, err := json.MarshalIndent(swiftContractBundle{Endpoints: endpoints, SSELines: sseLines}, "", "  ")
		if err != nil {
			t.Fatal(err)
		}
		_ = os.MkdirAll(filepath.Dir(fixturePath), 0o755)
		if err := os.WriteFile(fixturePath, append(out, '\n'), 0o644); err != nil {
			t.Fatal(err)
		}
		return
	}
	rawWant, err := os.ReadFile(fixturePath)
	if err != nil {
		t.Fatalf("read %s: %v", fixturePath, err)
	}
	var want swiftContractBundle
	if err := json.Unmarshal(rawWant, &want); err != nil {
		t.Fatalf("parse %s: %v", fixturePath, err)
	}
	var errs []string
	for k, wRaw := range want.Endpoints {
		gRaw, ok := endpoints[k]
		if !ok {
			errs = append(errs, "endpoints."+k+": missing from live capture")
			continue
		}
		var wVal, gVal any
		_ = json.Unmarshal(wRaw, &wVal)
		_ = json.Unmarshal(gRaw, &gVal)
		compareContractShape("endpoints."+k, wVal, gVal, &errs)
	}
	for k := range endpoints {
		if _, ok := want.Endpoints[k]; !ok {
			errs = append(errs, "endpoints."+k+": missing from committed fixture")
		}
	}
	if len(want.SSELines) != len(sseLines) {
		errs = append(errs, fmt.Sprintf("sse_lines count want=%d got=%d", len(want.SSELines), len(sseLines)))
	} else {
		for i := range want.SSELines {
			var wVal, gVal any
			_ = json.Unmarshal([]byte(strings.TrimSpace(strings.TrimPrefix(want.SSELines[i], "data:"))), &wVal)
			_ = json.Unmarshal([]byte(strings.TrimSpace(strings.TrimPrefix(sseLines[i], "data:"))), &gVal)
			compareContractShape(fmt.Sprintf("sse_lines[%d]", i), wVal, gVal, &errs)
		}
	}
	if len(errs) > 0 {
		t.Fatalf("Go hand-rolled API/SSE contract drifted:\n  %s\nRun `UPDATE_SWIFT_CONTRACTS=1 go -C server test ./internal/httpapi -run TestSwiftHandRolledContracts` and `make test-mac`.", strings.Join(errs, "\n  "))
	}
}
