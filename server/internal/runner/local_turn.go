package runner

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"github.com/google/uuid"
	"github.com/modelcontextprotocol/go-sdk/mcp"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/harness"
	"github.com/liamphmurphy/vesper/server/internal/localmodel"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/secrets"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

const (
	localCompactContextThreshold = 8192
	localCompactSystemChars      = 1400
	localCompactHistoryChars     = 3200
	localCompactPromptChars      = 6000
	localStandardSystemChars     = 24000
	localStandardHistoryChars    = 24000
	localHistoryMaxRows          = 30
)

type localCancelProcess struct {
	cancel context.CancelFunc
}

func (p localCancelProcess) Stdin() io.WriteCloser { return nil }
func (p localCancelProcess) Stdout() io.Reader     { return nil }
func (p localCancelProcess) Stderr() io.Reader     { return nil }
func (p localCancelProcess) Wait() (int, error)    { return 0, nil }
func (p localCancelProcess) Interrupt() error      { p.cancel(); return nil }
func (p localCancelProcess) Kill() error           { p.cancel(); return nil }

type localMCPBearerTransport struct {
	base  http.RoundTripper
	token string
}

func (t *localMCPBearerTransport) RoundTrip(req *http.Request) (*http.Response, error) {
	clone := req.Clone(req.Context())
	if t.token != "" {
		clone.Header.Set("Authorization", "Bearer "+t.token)
	}
	base := t.base
	if base == nil {
		base = http.DefaultTransport
	}
	return base.RoundTrip(clone)
}

func (r *Runner) hostMCPURL() string {
	if u := strings.TrimSpace(r.Cfg.HostMCPURL); u != "" {
		return u
	}
	u := strings.TrimSpace(r.Cfg.MCPURL)
	// Internal microVM DNS hostnames only resolve inside the guest VM, not on the host.
	if strings.Contains(u, ".vesper.internal") {
		return ""
	}
	return u
}

// finishLocalTurn runs a HarnessLocal turn in-process on the runner host so it
// can directly reach loopback/LAN providers (Apple Foundation Models on
// 127.0.0.1:11439, Ollama, MLX, OpenAI-compatible servers) without booting a
// Linux microVM whose egress blocks loopback and private IPs.
func (r *Runner) finishLocalTurn(
	ctx context.Context,
	q *store.Queries,
	c runCtx,
	turn store.RunTurn,
	section []byte,
	prompt string,
	token string,
	env map[string]string,
	remaining time.Duration,
	turnClaimedAt time.Time,
	queueWaitMS int64,
) {
	log := r.Log.With("run", c.run.ID, "turn", turn.Seq, "harness", agentdef.HarnessLocal)
	sensitive := sensitiveEnv(env)
	if token != "" {
		sensitive[tokenEnv] = token
	}

	var firstTextMS atomic.Int64
	firstTextMS.Store(-1)
	if runs.IsChatPurpose(c.run.Purpose) {
		if chatSess, cerr := q.ChatSessionForRun(ctx, &c.run.ID); cerr == nil {
			c.chatID = chatSess.ID
			c.streamer = newChatDeltaStreamer(r.Events, chatSess.ID, c.run.ID, turn.ID, sensitive)
		}
	}
	if c.streamer != nil {
		defer c.streamer.Close()
	}

	r.event(ctx, c.run.ID, "lifecycle", map[string]any{
		"state":             "turn_started",
		"turn":              turn.Seq,
		"trigger":           turn.Trigger,
		"harness":           c.spec.Harness,
		"resume":            false,
		"warm_session":      false,
		"instruction_bytes": len(section),
		"skills":            0,
	})

	harnessStart := time.Now()
	setupMS := harnessStart.Sub(turnClaimedAt).Milliseconds()
	onText := func(delta string) {
		if delta != "" {
			firstTextMS.CompareAndSwap(-1, time.Since(harnessStart).Milliseconds())
			c.streamer.Push(delta)
		}
	}

	res, raw, code, waitErr := r.runLocalTurn(ctx, q, c, turn, section, prompt, token, sensitive, remaining, r.policyCheck(c), onText)
	c.streamer.Close()

	harnessDur := time.Since(harnessStart)
	r.addTiming(c.run.ID, 0, harnessDur, 0)
	if runs.IsChatPurpose(c.run.Purpose) {
		totalMS := max(int64(0), time.Since(turn.StartedAt).Milliseconds())
		ftMS := firstTextMS.Load()
		r.Log.Info("chat_turn_timing",
			"run", c.run.ID,
			"turn", turn.Seq,
			"harness", c.spec.Harness,
			"model", c.spec.Model,
			"effort", "",
			"resume", false,
			"warm_session", false,
			"queue_wait_ms", queueWaitMS,
			"setup_ms", setupMS,
			"first_text_ms", ftMS,
			"harness_ms", harnessDur.Milliseconds(),
			"total_ms", totalMS,
		)
		r.event(ctx, c.run.ID, "lifecycle", map[string]any{
			"state":         "turn_timing",
			"turn":          turn.Seq,
			"harness":       c.spec.Harness,
			"model":         c.spec.Model,
			"effort":        "",
			"resume":        false,
			"warm_session":  false,
			"queue_wait_ms": queueWaitMS,
			"setup_ms":      setupMS,
			"first_text_ms": ftMS,
			"harness_ms":    harnessDur.Milliseconds(),
			"total_ms":      totalMS,
		})
	}

	logKey := r.saveLog(ctx, c.run.ID, turn.Seq, raw)
	if runs.IsChatPurpose(c.run.Purpose) {
		if ctx.Err() == nil {
			r.finishChatTurn(ctx, c, turn, res, code, waitErr, logKey, chatTurnCode{}, chatImages{})
		}
		return
	}
	if ctx.Err() != nil {
		return
	}
	usage, _ := json.Marshal(res.Usage)
	exit := int32(code)
	if err := q.FinishTurn(ctx, store.FinishTurnParams{ID: turn.ID, ExitCode: &exit, LogKey: logKey, Usage: usage}); err != nil {
		log.Error("finish turn", "err", err)
	}
	if res.Usage != (harness.Usage{}) {
		src := res.Usage.CostSource
		var srcp *string
		if src != "" {
			srcp = &src
		}
		_, usageErr := q.AddRunUsage(ctx, store.AddRunUsageParams{
			ID:            c.run.ID,
			ToolCalls:     int32(res.Usage.ToolCalls),
			InputTokens:   res.Usage.InputTokens,
			OutputTokens:  res.Usage.OutputTokens,
			CostUsdMicros: int64(res.Usage.CostUSD * 1e6),
			CostSource:    srcp,
		})
		if usageErr != nil {
			log.Error("record usage", "err", usageErr)
		}
	}
	r.event(ctx, c.run.ID, "lifecycle", map[string]any{"state": "turn_ended", "turn": turn.Seq, "exit_code": code})
	if ctx.Err() != nil {
		return
	}
	r.afterTurn(ctx, c.run.ID, res, res.Error, code, waitErr)
}

func (r *Runner) runLocalTurn(
	ctx context.Context,
	q *store.Queries,
	c runCtx,
	turn store.RunTurn,
	section []byte,
	prompt string,
	token string,
	sensitive map[string]string,
	remaining time.Duration,
	check harness.PolicyFunc,
	onTextDelta func(string),
) (harness.Result, []byte, int, error) {
	var box *secrets.Box
	if sec, ok := r.Secrets.(*secrets.Service); ok && sec != nil {
		box = sec.Box
	}
	lmSvc := &localmodel.Service{Pool: r.Pool, Box: box}
	prov, resolvedModel, apiKey, err := lmSvc.ResolveLocalModel(ctx, c.run.WorkspaceID, c.spec.Model)
	if err != nil {
		msg := fmt.Sprintf("No enabled local model provider could serve %q: %v", c.spec.Model, err)
		return harness.Result{IsError: true, Error: msg}, []byte(msg + "\n"), 1, nil
	}
	if apiKey != "" {
		sensitive["VESPER_LOCAL_API_KEY"] = apiKey
	}

	contextWindow := localModelContextWindow(prov, resolvedModel)
	compact := prov.Kind == localmodel.KindAppleFoundation || (contextWindow > 0 && contextWindow <= localCompactContextThreshold)

	systemPrompt := r.localSystemPrompt(ctx, q, c, section, compact)
	var history []localmodel.ChatMessage
	if runs.IsChatPurpose(c.run.Purpose) && c.chatID != uuid.Nil {
		budget := localStandardHistoryChars
		if compact {
			budget = localCompactHistoryChars
		}
		history = r.localChatHistory(ctx, c.chatID, turn.ID, budget)
	}
	userPrompt := prompt
	if compact {
		userPrompt = clipRunes(userPrompt, localCompactPromptChars)
	}

	turnCtx, cancelTurn := context.WithCancel(ctx)
	defer cancelTurn()

	stopSupervise := r.supervise(ctx, c, localCancelProcess{cancel: cancelTurn}, remaining, nil, nil)
	defer func() {
		// Safety net if we return early; normal path calls stopSupervise explicitly.
		if stopSupervise != nil {
			_, _ = stopSupervise()
		}
	}()

	var tools []localmodel.ToolDefinition
	var execFn localmodel.ToolExecutor
	noTools := c.spec.HarnessOptions[agentdef.OptionNoTools] == "true"
	noMCP := noTools || c.spec.HarnessOptions[agentdef.OptionNoMCP] == "true"
	// Apple Foundation Models runs on a 4096-token on-device window and its
	// loopback bridge currently handles text chat completions without OpenAI tools.
	if !noMCP && prov.Kind != localmodel.KindAppleFoundation {
		if mcpURL := r.hostMCPURL(); mcpURL != "" {
			var closeMCP func()
			tools, execFn, closeMCP = r.connectLocalMCP(turnCtx, mcpURL, token, check)
			if closeMCP != nil {
				defer closeMCP()
			}
		}
	}

	var raw bytes.Buffer
	var rawMu sync.Mutex
	appendRaw := func(line []byte) {
		rawMu.Lock()
		defer rawMu.Unlock()
		if raw.Len() < 64<<20 {
			raw.Write(line)
			raw.WriteByte('\n')
		}
	}

	ch := make(chan pendingRunEvent, runEventBatchMaxEvents*2)
	var flusher sync.WaitGroup
	flusher.Add(1)
	go func() {
		defer flusher.Done()
		r.flushRunEvents(ctx, c.run.ID, ch)
	}()

	parser := harness.NewLocalHarness().NewParser(resolvedModel)
	var opening openingLine
	emitEvent := harness.TrackPlans(func(e harness.Event) {
		payload, b := redactPayload(e.Payload, sensitive)
		opening.see(e.Type, payload)
		c.skillReads.observe(e.Type, payload)
		if e.Type == "tool_call" || e.Type == "tool_use" {
			c.streamer.Reset()
		}
		r.publishRunEvent(c, e.Type, b)
		select {
		case ch <- pendingRunEvent{typ: e.Type, payload: b}:
		case <-ctx.Done():
		}
	})

	feedStreamEvent := func(ev localmodel.StreamEvent) {
		b, merr := json.Marshal(ev)
		if merr != nil {
			return
		}
		appendRaw(b)
		if ev.Type == "text_delta" && ev.Text != "" && onTextDelta != nil {
			onTextDelta(ev.Text)
		}
		for _, he := range parser.Line(b) {
			emitEvent(he)
		}
	}

	feedStreamEvent(localmodel.StreamEvent{
		Type:  "init",
		Model: resolvedModel,
	})

	client := localmodel.NewClient(nil)
	_, loopErr := client.RunAgentLoop(turnCtx, localmodel.AgentLoopRequest{
		BaseURL:      prov.BaseURL,
		APIKey:       apiKey,
		Model:        resolvedModel,
		SystemPrompt: systemPrompt,
		History:      history,
		UserPrompt:   userPrompt,
		Tools:        tools,
		ToolExecutor: execFn,
		OnEvent:      feedStreamEvent,
	})

	close(ch)
	flusher.Wait()
	r.flushSkillUsage(ctx, q, c, c.skillReads)

	expired, _ := stopSupervise()
	stopSupervise = nil
	if expired && !runs.IsChatPurpose(c.run.Purpose) {
		endCtx, cancel := context.WithTimeout(context.WithoutCancel(ctx), controlTimeout)
		r.end(endCtx, c, "cancelled", "Stopped: reached the "+c.spec.Budget.MaxRuntime+" runtime limit.", runs.VerbRunCancelled)
		cancel()
	}

	res := parser.Result()
	res.Opening = opening.line
	code := 0
	var waitErr error
	if loopErr != nil {
		code = 1
		if errors.Is(loopErr, context.Canceled) && ctx.Err() == nil {
			// Cancelled via chat Stop / pause rather than provider failure.
			waitErr = loopErr
		} else if !res.IsError {
			res.IsError = true
			res.Error = loopErr.Error()
		}
	}
	if code == 0 && res.Usage.CostSource == "" {
		res.Usage.CostSource = "computed"
		res.Usage.CostUSD = 0
	}
	return res, raw.Bytes(), code, waitErr
}

func (r *Runner) connectLocalMCP(
	ctx context.Context,
	mcpURL string,
	token string,
	check harness.PolicyFunc,
) ([]localmodel.ToolDefinition, localmodel.ToolExecutor, func()) {
	connCtx, cancel := context.WithTimeout(ctx, 10*time.Second)
	defer cancel()

	mcpClient := mcp.NewClient(&mcp.Implementation{Name: "vesper-local-harness", Version: "1"}, nil)
	httpClient := &http.Client{
		Timeout:   60 * time.Second,
		Transport: &localMCPBearerTransport{token: token},
	}
	sess, err := mcpClient.Connect(connCtx, &mcp.StreamableClientTransport{
		Endpoint:   mcpURL,
		HTTPClient: httpClient,
	}, nil)
	if err != nil {
		r.Log.Warn("local harness MCP connect failed; continuing without MCP tools", "url", mcpURL, "err", err)
		return nil, nil, nil
	}

	list, err := sess.ListTools(connCtx, &mcp.ListToolsParams{})
	if err != nil {
		_ = sess.Close()
		r.Log.Warn("local harness MCP list tools failed; continuing without MCP tools", "err", err)
		return nil, nil, nil
	}

	tools := make([]localmodel.ToolDefinition, 0, len(list.Tools))
	for _, t := range list.Tools {
		var params json.RawMessage
		if b, err := json.Marshal(t.InputSchema); err == nil && len(b) > 0 && string(b) != "null" {
			params = b
		} else {
			params = json.RawMessage(`{"type":"object","properties":{}}`)
		}
		tools = append(tools, localmodel.ToolDefinition{
			Type: "function",
			Function: localmodel.ToolFunctionSchema{
				Name:        t.Name,
				Description: t.Description,
				Parameters:  params,
			},
		})
	}

	execFn := func(callCtx context.Context, name string, argsJSON string) (string, error) {
		var rawArgs map[string]any
		if strings.TrimSpace(argsJSON) != "" {
			_ = json.Unmarshal([]byte(argsJSON), &rawArgs)
		}
		if rawArgs == nil {
			rawArgs = map[string]any{}
		}
		if check != nil {
			allow, reason := check(callCtx, name, rawArgs)
			if !allow {
				if reason == "" {
					reason = "Vesper denied this tool call."
				}
				return "", errors.New(reason)
			}
		}
		res, err := sess.CallTool(callCtx, &mcp.CallToolParams{
			Name:      name,
			Arguments: rawArgs,
		})
		if err != nil {
			return "", err
		}
		var parts []string
		for _, content := range res.Content {
			if tc, ok := content.(*mcp.TextContent); ok {
				parts = append(parts, tc.Text)
			} else if b, err := json.Marshal(content); err == nil {
				parts = append(parts, string(b))
			}
		}
		out := strings.Join(parts, "\n")
		if res.IsError {
			return "", errors.New(out)
		}
		return out, nil
	}

	return tools, execFn, func() { _ = sess.Close() }
}

func localModelContextWindow(p localmodel.Provider, modelID string) int {
	for _, dm := range p.DiscoveredModels {
		if dm.ID == modelID && dm.ContextWindow > 0 {
			return dm.ContextWindow
		}
	}
	if p.Kind == localmodel.KindAppleFoundation {
		return 4096
	}
	return 0
}

func (r *Runner) localSystemPrompt(ctx context.Context, q *store.Queries, c runCtx, section []byte, compact bool) string {
	if !compact {
		return clipRunes(strings.TrimSpace(string(section)), localStandardSystemChars)
	}
	if runs.IsChatPurpose(c.run.Purpose) && q != nil {
		if persona, err := chatPersona(ctx, q, c.run); err == nil && persona != nil {
			var b strings.Builder
			b.WriteString("You are ")
			if strings.TrimSpace(persona.Name) != "" {
				b.WriteString(strings.TrimSpace(persona.Name))
			} else {
				b.WriteString("a helpful assistant")
			}
			b.WriteString(" in Vesper.")
			if tone := strings.TrimSpace(persona.Tone); tone != "" {
				b.WriteString(" Tone: ")
				b.WriteString(tone)
				b.WriteString(".")
			}
			if inst := strings.TrimSpace(persona.Instructions); inst != "" {
				b.WriteString("\n\n")
				b.WriteString(inst)
			}
			return clipRunes(b.String(), localCompactSystemChars)
		}
		return "You are a helpful, concise personal assistant in Vesper."
	}
	return clipRunes(strings.TrimSpace(string(section)), localCompactSystemChars)
}

func (r *Runner) localChatHistory(ctx context.Context, chatID, currentTurnID uuid.UUID, maxTotalChars int) []localmodel.ChatMessage {
	if r.Pool == nil || maxTotalChars <= 0 {
		return nil
	}
	rows, err := r.Pool.Query(ctx, `
		SELECT role, left(body_md, $1::int)::text
		FROM chat_messages
		WHERE session_id = $2
		  AND role IN ('user', 'assistant')
		  AND (run_turn_id IS NULL OR run_turn_id <> $3)
		ORDER BY seq DESC
		LIMIT $4`, maxTotalChars, chatID, currentTurnID, localHistoryMaxRows)
	if err != nil {
		r.Log.Warn("local chat history query failed", "chat", chatID, "err", err)
		return nil
	}
	defer rows.Close()

	var newestFirst []localmodel.ChatMessage
	used := 0
	for rows.Next() {
		var role, body string
		if err := rows.Scan(&role, &body); err != nil {
			break
		}
		body = strings.TrimSpace(body)
		if body == "" {
			continue
		}
		remaining := maxTotalChars - used
		if remaining <= 0 {
			break
		}
		if len([]rune(body)) > remaining {
			if len(newestFirst) == 0 {
				body = clipRunes(body, remaining)
			} else {
				break
			}
		}
		used += len([]rune(body))
		newestFirst = append(newestFirst, localmodel.ChatMessage{Role: role, Content: body})
	}
	if len(newestFirst) == 0 {
		return nil
	}
	out := make([]localmodel.ChatMessage, len(newestFirst))
	for i := range newestFirst {
		out[len(newestFirst)-1-i] = newestFirst[i]
	}
	return out
}
