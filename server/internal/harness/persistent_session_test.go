package harness

import (
	"bufio"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"math"
	"strings"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
)

func TestPersistentSessionsRunMultipleTurns(t *testing.T) {
	t.Run("claude", func(t *testing.T) {
		c2sR, c2sW := io.Pipe()
		s2cR, s2cW := io.Pipe()
		defer c2sR.Close()
		defer s2cW.Close()

		go func() {
			defer s2cW.Close()
			sc := bufio.NewScanner(c2sR)
			enc := json.NewEncoder(s2cW)
			turns := 0
			for sc.Scan() {
				var m map[string]any
				if json.Unmarshal(sc.Bytes(), &m) != nil {
					continue
				}
				switch m["type"] {
				case "control_request":
					_ = enc.Encode(map[string]any{
						"type": "control_response",
						"response": map[string]any{
							"subtype":    "success",
							"request_id": m["request_id"],
						},
					})
				case "user":
					turns++
					reply := "turn one"
					if turns == 2 {
						reply = "turn two"
					}
					_ = enc.Encode(map[string]any{"type": "stream_event", "event": map[string]any{"type": "content_block_delta", "delta": map[string]any{"type": "text_delta", "text": reply}}})
					_ = enc.Encode(map[string]any{"type": "assistant", "session_id": "s-claude", "message": map[string]any{"content": []any{map[string]any{"type": "text", "text": reply}}}})
					_ = enc.Encode(map[string]any{"type": "result", "session_id": "s-claude", "result": reply})
				}
			}
		}()

		h := ClaudeCode{}
		sess, err := h.OpenSession(context.Background(), c2sW, s2cR, Workspace{}, Turn{}, SessionCallbacks{})
		if err != nil {
			t.Fatal(err)
		}
		defer sess.Close()

		var d1, d2 strings.Builder
		r1, err := sess.RunTurn(context.Background(), Turn{Prompt: "first"}, SessionCallbacks{OnTextDelta: func(s string) { d1.WriteString(s) }})
		if err != nil || r1.Final != "turn one" || d1.String() != "turn one" || !sess.Alive() {
			t.Fatalf("turn 1: res=%+v delta=%q alive=%v err=%v", r1, d1.String(), sess.Alive(), err)
		}
		r2, err := sess.RunTurn(context.Background(), Turn{Prompt: "second"}, SessionCallbacks{OnTextDelta: func(s string) { d2.WriteString(s) }})
		if err != nil || r2.Final != "turn two" || d2.String() != "turn two" || !sess.Alive() {
			t.Fatalf("turn 2: res=%+v delta=%q alive=%v err=%v", r2, d2.String(), sess.Alive(), err)
		}
	})

	t.Run("antigravity", func(t *testing.T) {
		c2sR, c2sW := io.Pipe()
		s2cR, s2cW := io.Pipe()
		defer c2sR.Close()
		defer s2cW.Close()

		go func() {
			defer s2cW.Close()
			sc := bufio.NewScanner(c2sR)
			enc := json.NewEncoder(s2cW)
			turns := 0
			for sc.Scan() {
				var req struct {
					ID     int64  `json:"id"`
					Method string `json:"method"`
				}
				if json.Unmarshal(sc.Bytes(), &req) != nil {
					continue
				}
				switch req.Method {
				case "initialize", "session/set_config_option":
					_ = enc.Encode(map[string]any{"jsonrpc": "2.0", "id": req.ID, "result": map[string]any{}})
				case "session/new":
					_ = enc.Encode(map[string]any{"jsonrpc": "2.0", "id": req.ID, "result": map[string]any{"sessionId": "s-agy"}})
				case "session/prompt":
					turns++
					reply := "agy one"
					if turns == 2 {
						reply = "agy two"
					}
					_ = enc.Encode(map[string]any{
						"jsonrpc": "2.0",
						"method":  "session/update",
						"params": map[string]any{
							"update": map[string]any{
								"sessionUpdate": "agent_message_chunk",
								"content":       map[string]any{"type": "text", "text": reply},
							},
						},
					})
					_ = enc.Encode(map[string]any{"jsonrpc": "2.0", "id": req.ID, "result": map[string]any{"stopReason": "end_turn"}})
				}
			}
		}()

		h := Antigravity{}
		spec := agentdef.Resolved{Model: "gemini-4-neon", HarnessOptions: map[string]string{"effort": "low"}}
		sess, err := h.OpenSession(context.Background(), c2sW, s2cR, Workspace{Dir: "/workspace"}, Turn{Spec: spec}, SessionCallbacks{})
		if err != nil {
			t.Fatal(err)
		}
		defer sess.Close()

		r1, err := sess.RunTurn(context.Background(), Turn{Spec: spec, Prompt: "hi"}, SessionCallbacks{})
		if err != nil || r1.Final != "agy one" || !sess.Alive() {
			t.Fatalf("agy turn 1: res=%+v alive=%v err=%v", r1, sess.Alive(), err)
		}
		r2, err := sess.RunTurn(context.Background(), Turn{Spec: spec, Prompt: "again"}, SessionCallbacks{})
		if err != nil || r2.Final != "agy two" || !sess.Alive() {
			t.Fatalf("agy turn 2: res=%+v alive=%v err=%v", r2, sess.Alive(), err)
		}
	})

	t.Run("codex", func(t *testing.T) {
		c2sR, c2sW := io.Pipe()
		s2cR, s2cW := io.Pipe()
		defer c2sR.Close()
		defer s2cW.Close()

		ws := Workspace{Dir: "/workspace", MCPURL: "http://api/mcp"}
		hookEnv, err := codexHookEnv(ws, codexHookRelPath(""), false)
		if err != nil {
			t.Fatal(err)
		}
		expectedCmd := hookEnv["VESPER_POLICY_HOOK_COMMAND"]

		go func() {
			defer s2cW.Close()
			sc := bufio.NewScanner(c2sR)
			enc := json.NewEncoder(s2cW)
			turns := 0
			for sc.Scan() {
				var req struct {
					ID     int64  `json:"id"`
					Method string `json:"method"`
				}
				if json.Unmarshal(sc.Bytes(), &req) != nil {
					continue
				}
				switch req.Method {
				case "initialize":
					_ = enc.Encode(map[string]any{"jsonrpc": "2.0", "id": req.ID, "result": map[string]any{}})
				case "hooks/list":
					_ = enc.Encode(map[string]any{"jsonrpc": "2.0", "id": req.ID, "result": map[string]any{
						"data": []any{map[string]any{
							"hooks": []any{map[string]any{
								"enabled":     true,
								"source":      "sessionFlags",
								"handlerType": "command",
								"command":     expectedCmd,
								"eventName":   "preToolUse",
								"matcher":     "*",
								"trustStatus": "trusted",
							}},
						}},
					}})
				case "thread/start":
					_ = enc.Encode(map[string]any{"jsonrpc": "2.0", "id": req.ID, "result": map[string]any{"thread": map[string]any{"id": "t-codex"}}})
				case "turn/start":
					turns++
					reply := "codex one"
					if turns == 2 {
						reply = "codex two"
					}
					_ = enc.Encode(map[string]any{"jsonrpc": "2.0", "id": req.ID, "result": map[string]any{"turn": map[string]any{"id": "turn-" + reply}}})
					_ = enc.Encode(map[string]any{"jsonrpc": "2.0", "method": "item/agentMessage/delta", "params": map[string]any{"itemId": "m1", "delta": reply}})
					_ = enc.Encode(map[string]any{"jsonrpc": "2.0", "method": "item/completed", "params": map[string]any{"item": map[string]any{"id": "m1", "type": "agentMessage", "text": reply}}})
					_ = enc.Encode(map[string]any{"jsonrpc": "2.0", "method": "turn/completed", "params": map[string]any{"turn": map[string]any{"status": "completed"}}})
				}
			}
		}()

		h := Codex{}
		spec := agentdef.Resolved{Model: "gpt-6-codex", HarnessOptions: map[string]string{"effort": "low"}}
		sess, err := h.OpenSession(context.Background(), c2sW, s2cR, ws, Turn{Spec: spec}, SessionCallbacks{})
		if err != nil {
			t.Fatal(err)
		}
		defer sess.Close()

		r1, err := sess.RunTurn(context.Background(), Turn{Spec: spec, Prompt: "hi"}, SessionCallbacks{})
		if err != nil || r1.Final != "codex one" || !sess.Alive() {
			t.Fatalf("codex turn 1: res=%+v alive=%v err=%v", r1, sess.Alive(), err)
		}
		r2, err := sess.RunTurn(context.Background(), Turn{Spec: spec, Prompt: "again"}, SessionCallbacks{})
		if err != nil || r2.Final != "codex two" || !sess.Alive() {
			t.Fatalf("codex turn 2: res=%+v alive=%v err=%v", r2, sess.Alive(), err)
		}
	})
}

func TestPersistentSessionsAdvanceUsageBaseline(t *testing.T) {
	t.Run("claude_three_warm_turns", func(t *testing.T) {
		c2sR, c2sW := io.Pipe()
		s2cR, s2cW := io.Pipe()
		defer c2sR.Close()
		defer s2cW.Close()

		type turnFixture struct {
			totalCost   float64
			input       int64
			cacheRead   int64
			cacheCreate int64
			output      int64
		}
		// Claude emits per-turn token counts and cumulative session total_cost_usd.
		fixtures := []turnFixture{
			{totalCost: 0.65, input: 100, cacheRead: 200, cacheCreate: 50, output: 40},
			{totalCost: 0.90, input: 120, cacheRead: 500, cacheCreate: 30, output: 60},
			{totalCost: 1.35, input: 150, cacheRead: 900, cacheCreate: 20, output: 80},
		}

		go func() {
			defer s2cW.Close()
			sc := bufio.NewScanner(c2sR)
			enc := json.NewEncoder(s2cW)
			turnIdx := 0
			for sc.Scan() {
				var m map[string]any
				if json.Unmarshal(sc.Bytes(), &m) != nil {
					continue
				}
				switch m["type"] {
				case "control_request":
					_ = enc.Encode(map[string]any{
						"type": "control_response",
						"response": map[string]any{
							"subtype":    "success",
							"request_id": m["request_id"],
						},
					})
				case "user":
					f := fixtures[turnIdx]
					turnIdx++
					reply := fmt.Sprintf("reply %d", turnIdx)
					_ = enc.Encode(map[string]any{"type": "assistant", "session_id": "s-claude-warm", "message": map[string]any{"content": []any{map[string]any{"type": "text", "text": reply}}}})
					_ = enc.Encode(map[string]any{
						"type":           "result",
						"session_id":     "s-claude-warm",
						"result":         reply,
						"total_cost_usd": f.totalCost,
						"usage": map[string]any{
							"input_tokens":                f.input,
							"cache_read_input_tokens":     f.cacheRead,
							"cache_creation_input_tokens": f.cacheCreate,
							"output_tokens":               f.output,
						},
					})
				}
			}
		}()

		// Start with an existing resumed-session baseline of $0.50.
		initialBaseline := Usage{SessionID: "s-claude-warm", SessionCostUSD: 0.50}
		h := ClaudeCode{Baseline: initialBaseline}
		sess, err := h.OpenSession(context.Background(), c2sW, s2cR, Workspace{}, Turn{SessionID: "s-claude-warm"}, SessionCallbacks{})
		if err != nil {
			t.Fatal(err)
		}
		defer sess.Close()

		wantCostDeltas := []float64{0.15, 0.25, 0.45}
		wantInputs := []int64{350, 650, 1070}
		wantCached := []int64{200, 500, 900}
		wantOutputs := []int64{40, 60, 80}

		var sumCost float64
		for i := range fixtures {
			var usageEvents []Event
			res, err := sess.RunTurn(context.Background(), Turn{Prompt: fmt.Sprintf("turn %d", i+1)}, SessionCallbacks{
				OnEvent: func(ev Event) {
					if ev.Type == "usage" {
						usageEvents = append(usageEvents, ev)
					}
				},
			})
			if err != nil {
				t.Fatalf("turn %d: %v", i+1, err)
			}
			u := res.Usage
			if math.Abs(u.CostUSD-wantCostDeltas[i]) > 1e-9 {
				t.Errorf("turn %d CostUSD = %v, want %v", i+1, u.CostUSD, wantCostDeltas[i])
			}
			if u.CostUSD < 0 {
				t.Errorf("turn %d CostUSD went negative: %v", i+1, u.CostUSD)
			}
			if math.Abs(u.SessionCostUSD-fixtures[i].totalCost) > 1e-9 {
				t.Errorf("turn %d SessionCostUSD = %v, want %v", i+1, u.SessionCostUSD, fixtures[i].totalCost)
			}
			if u.InputTokens != wantInputs[i] || u.CachedTokens != wantCached[i] || u.OutputTokens != wantOutputs[i] {
				t.Errorf("turn %d tokens = (%d, %d, %d), want (%d, %d, %d)",
					i+1, u.InputTokens, u.CachedTokens, u.OutputTokens, wantInputs[i], wantCached[i], wantOutputs[i])
			}
			if len(usageEvents) != 1 {
				t.Fatalf("turn %d emitted %d usage events, want 1", i+1, len(usageEvents))
			}
			if evCost, _ := usageEvents[0].Payload["cost_usd"].(float64); math.Abs(evCost-wantCostDeltas[i]) > 1e-9 {
				t.Errorf("turn %d usage event cost_usd = %v, want %v", i+1, evCost, wantCostDeltas[i])
			}
			sumCost += u.CostUSD
		}
		if wantTotalDelta := 1.35 - 0.50; math.Abs(sumCost-wantTotalDelta) > 1e-9 {
			t.Errorf("sum of warm turn costs = %v, want %v", sumCost, wantTotalDelta)
		}
	})

	t.Run("codex_three_warm_turns", func(t *testing.T) {
		c2sR, c2sW := io.Pipe()
		s2cR, s2cW := io.Pipe()
		defer c2sR.Close()
		defer s2cW.Close()

		ws := Workspace{Dir: "/workspace", MCPURL: "http://api/mcp"}
		hookEnv, err := codexHookEnv(ws, codexHookRelPath(""), false)
		if err != nil {
			t.Fatal(err)
		}
		expectedCmd := hookEnv["VESPER_POLICY_HOOK_COMMAND"]

		type turnFixture struct {
			totalInput  int64
			totalCached int64
			totalOutput int64
			lastInput   int64
		}
		// Codex app-server emits cumulative thread totals in thread/tokenUsage/updated.
		fixtures := []turnFixture{
			{totalInput: 1000, totalCached: 200, totalOutput: 100, lastInput: 1000},
			{totalInput: 2500, totalCached: 1000, totalOutput: 250, lastInput: 1500},
			{totalInput: 4500, totalCached: 2200, totalOutput: 400, lastInput: 2000},
		}

		go func() {
			defer s2cW.Close()
			sc := bufio.NewScanner(c2sR)
			enc := json.NewEncoder(s2cW)
			turnIdx := 0
			for sc.Scan() {
				var req struct {
					ID     int64  `json:"id"`
					Method string `json:"method"`
				}
				if json.Unmarshal(sc.Bytes(), &req) != nil {
					continue
				}
				switch req.Method {
				case "initialize":
					_ = enc.Encode(map[string]any{"jsonrpc": "2.0", "id": req.ID, "result": map[string]any{}})
				case "hooks/list":
					_ = enc.Encode(map[string]any{"jsonrpc": "2.0", "id": req.ID, "result": map[string]any{
						"data": []any{map[string]any{
							"hooks": []any{map[string]any{
								"enabled":     true,
								"source":      "sessionFlags",
								"handlerType": "command",
								"command":     expectedCmd,
								"eventName":   "preToolUse",
								"matcher":     "*",
								"trustStatus": "trusted",
							}},
						}},
					}})
				case "thread/start":
					_ = enc.Encode(map[string]any{"jsonrpc": "2.0", "id": req.ID, "result": map[string]any{"thread": map[string]any{"id": "t-codex-warm"}}})
				case "turn/start":
					f := fixtures[turnIdx]
					turnIdx++
					reply := fmt.Sprintf("codex %d", turnIdx)
					_ = enc.Encode(map[string]any{"jsonrpc": "2.0", "id": req.ID, "result": map[string]any{"turn": map[string]any{"id": fmt.Sprintf("turn-%d", turnIdx)}}})
					_ = enc.Encode(map[string]any{"jsonrpc": "2.0", "method": "thread/tokenUsage/updated", "params": map[string]any{
						"tokenUsage": map[string]any{
							"total": map[string]any{
								"inputTokens":       f.totalInput,
								"cachedInputTokens": f.totalCached,
								"outputTokens":      f.totalOutput,
							},
							"last": map[string]any{
								"inputTokens": f.lastInput,
							},
						},
					}})
					_ = enc.Encode(map[string]any{"jsonrpc": "2.0", "method": "item/completed", "params": map[string]any{"item": map[string]any{"id": fmt.Sprintf("m%d", turnIdx), "type": "agentMessage", "text": reply}}})
					_ = enc.Encode(map[string]any{"jsonrpc": "2.0", "method": "turn/completed", "params": map[string]any{"turn": map[string]any{"status": "completed"}}})
				}
			}
		}()

		prices := map[string]Price{
			"gpt-6-codex": {Input: 2.0, CachedInput: 0.5, Output: 10.0},
		}
		h := Codex{Prices: prices}
		spec := agentdef.Resolved{Model: "gpt-6-codex", HarnessOptions: map[string]string{"effort": "low"}}
		sess, err := h.OpenSession(context.Background(), c2sW, s2cR, ws, Turn{Spec: spec}, SessionCallbacks{})
		if err != nil {
			t.Fatal(err)
		}
		defer sess.Close()

		wantIn := []int64{1000, 1500, 2000}
		wantCached := []int64{200, 800, 1200}
		wantOut := []int64{100, 150, 150}

		var sumIn, sumCached, sumOut int64
		var sumCost float64
		for i := range fixtures {
			res, err := sess.RunTurn(context.Background(), Turn{Spec: spec, Prompt: fmt.Sprintf("turn %d", i+1)}, SessionCallbacks{})
			if err != nil {
				t.Fatalf("turn %d: %v", i+1, err)
			}
			u := res.Usage
			if u.InputTokens != wantIn[i] || u.CachedTokens != wantCached[i] || u.OutputTokens != wantOut[i] {
				t.Errorf("turn %d delta tokens = (%d, %d, %d), want (%d, %d, %d)",
					i+1, u.InputTokens, u.CachedTokens, u.OutputTokens, wantIn[i], wantCached[i], wantOut[i])
			}
			if u.CacheReportedInputTokens != wantIn[i] {
				t.Errorf("turn %d CacheReportedInputTokens = %d, want %d", i+1, u.CacheReportedInputTokens, wantIn[i])
			}
			if u.SessionInputTokens != fixtures[i].totalInput || u.SessionCachedTokens != fixtures[i].totalCached || u.SessionOutputTokens != fixtures[i].totalOutput {
				t.Errorf("turn %d session totals = (%d, %d, %d), want (%d, %d, %d)",
					i+1, u.SessionInputTokens, u.SessionCachedTokens, u.SessionOutputTokens,
					fixtures[i].totalInput, fixtures[i].totalCached, fixtures[i].totalOutput)
			}
			sumIn += u.InputTokens
			sumCached += u.CachedTokens
			sumOut += u.OutputTokens
			sumCost += u.CostUSD
		}
		if sumIn != 4500 || sumCached != 2200 || sumOut != 400 {
			t.Errorf("sum of warm turn tokens = (%d, %d, %d), want (4500, 2200, 400)", sumIn, sumCached, sumOut)
		}
		// Expected cumulative cost: (4500-2200)*2/1e6 + 2200*0.5/1e6 + 400*10/1e6
		wantTotalCost := (2300.0*2.0 + 2200.0*0.5 + 400.0*10.0) / 1e6
		if math.Abs(sumCost-wantTotalCost) > 1e-12 {
			t.Errorf("sum of warm turn costs = %.12f, want %.12f", sumCost, wantTotalCost)
		}
	})
}
