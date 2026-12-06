package runner

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"slices"
	"strings"
	"sync"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/chatmodels"
	"github.com/liamphmurphy/vesper/server/internal/harness"
	"github.com/liamphmurphy/vesper/server/internal/localmodel"
	"github.com/liamphmurphy/vesper/server/internal/secrets"
	"github.com/liamphmurphy/vesper/server/internal/warroom"
)

const (
	// maxConcurrentWarRooms caps concurrent War Room deliberations per runner.
	maxConcurrentWarRooms = 2
	// warRoomTurnTimeout bounds a single persona turn (blind, red-team, or synthesis).
	warRoomTurnTimeout = 4 * time.Minute
)

// tickWarRooms claims queued War Room deliberations and executes them on the
// configured harnesses (Claude Code, Codex, Antigravity, or Local).
func (r *Runner) tickWarRooms(ctx context.Context) {
	if r.Pool == nil {
		return
	}
	svc := &warroom.Service{Pool: r.Pool}
	for r.warRooms.Add(1) <= maxConcurrentWarRooms {
		sess, phase, err := svc.ClaimQueuedSession(ctx)
		if err != nil {
			r.warRooms.Add(-1)
			if !errors.Is(err, pgx.ErrNoRows) && ctx.Err() == nil {
				r.Log.Error("claim war room session", "err", err)
			}
			return
		}
		r.wg.Add(1)
		go func() {
			defer r.wg.Done()
			defer r.warRooms.Add(-1)
			r.runWarRoomSession(ctx, sess, phase)
		}()
	}
	r.warRooms.Add(-1)
}

func (r *Runner) runWarRoomSession(ctx context.Context, sess warroom.Session, phase string) {
	svc := &warroom.Service{
		Pool:   r.Pool,
		Runner: r.warRoomPersonaRunner,
	}
	detail, err := svc.RunDeliberation(ctx, sess.WorkspaceID, sess.UserID, sess.ID, phase)
	status := warroom.StatusFailed
	if err != nil {
		if ctx.Err() == nil {
			r.Log.Warn("war room deliberation failed", "session", sess.ID, "phase", phase, "err", err)
		}
	} else {
		status = detail.Session.Status
		r.Log.Info("war room deliberation completed", "session", sess.ID, "phase", phase, "status", status)
	}
	if r.Events != nil {
		r.Events.PublishEphemeral(map[string]any{
			"type":       "war_room.updated",
			"session_id": sess.ID.String(),
			"status":     status,
		})
	}
}

func (r *Runner) warRoomPersonaRunner(ctx context.Context, req warroom.PersonaPromptRequest) (warroom.PersonaPromptResponse, error) {
	hName, modelID, err := r.resolveWarRoomModel(ctx, req.WorkspaceID, req.Persona.Model)
	if err != nil {
		return warroom.PersonaPromptResponse{}, err
	}
	sysPrompt, userPrompt := buildWarRoomPrompts(req)

	var (
		rawText   string
		modelUsed = warroom.FormatModelSpec(hName, modelID)
	)
	if hName == agentdef.HarnessLocal {
		lm := &localmodel.Service{Pool: r.Pool}
		prov, resolvedModel, apiKey, rerr := lm.ResolveLocalModel(ctx, req.WorkspaceID, modelID)
		if rerr != nil {
			return warroom.PersonaPromptResponse{}, fmt.Errorf("resolve local model %q: %w", modelID, rerr)
		}
		res, cerr := localmodel.NewClient(nil).ChatCompletionStream(ctx, localmodel.ChatCompletionRequest{
			BaseURL: prov.BaseURL,
			APIKey:  apiKey,
			Model:   resolvedModel,
			Messages: []localmodel.ChatMessage{
				{Role: "system", Content: sysPrompt},
				{Role: "user", Content: userPrompt},
			},
		}, nil)
		if cerr != nil {
			return warroom.PersonaPromptResponse{}, fmt.Errorf("local model %q: %w", resolvedModel, cerr)
		}
		rawText = res.Content
		modelUsed = warroom.FormatModelSpec(agentdef.HarnessLocal, resolvedModel)
	} else {
		text, herr := r.runWarRoomHarnessTurn(ctx, req.WorkspaceID, hName, modelID, sysPrompt, userPrompt)
		if herr != nil {
			return warroom.PersonaPromptResponse{}, herr
		}
		rawText = text
	}

	parsed, err := parseWarRoomResponse(rawText, req)
	if err != nil {
		return warroom.PersonaPromptResponse{}, fmt.Errorf("%s (%s): %w", req.Persona.Name, modelUsed, err)
	}
	parsed.ModelUsed = modelUsed
	return parsed, nil
}

func (r *Runner) resolveWarRoomModel(ctx context.Context, ws uuid.UUID, rawSpec string) (string, string, error) {
	hName, modelID := warroom.ParseModelSpec(rawSpec)
	if hName != "" {
		if modelID == "" {
			// Harness given without model: pick that harness's default model.
			m, err := r.defaultModelForHarness(ctx, ws, hName)
			if err != nil {
				return "", "", err
			}
			return hName, m, nil
		}
		return hName, modelID, nil
	}

	// Bare model ID without harness prefix: check if it matches a local provider.
	if modelID != "" {
		lm := &localmodel.Service{Pool: r.Pool}
		if _, resolved, _, err := lm.ResolveLocalModel(ctx, ws, modelID); err == nil {
			return agentdef.HarnessLocal, resolved, nil
		}
		return "", "", fmt.Errorf("model %q must specify a harness prefix (e.g. claude_code:, codex:, antigravity:, local:)", rawSpec)
	}

	// Default selection: pick the first available harness and its default model.
	secretsSvc, _ := r.Secrets.(*secrets.Service)
	cat := chatmodels.Catalog{
		RequireKey:  r.Cfg.RequireHarnessKey,
		Secrets:     secretsSvc,
		LocalModels: chatmodels.LocalModelsFromPool(r.Pool),
	}
	harnesses, err := cat.List(ctx, r.q(), ws)
	if err == nil {
		for _, h := range harnesses {
			if !h.Available || len(h.Models) == 0 {
				continue
			}
			for _, m := range h.Models {
				if m.Default && m.ID != "" {
					return h.Harness, m.ID, nil
				}
			}
			return h.Harness, h.Models[0].ID, nil
		}
	}

	// Fallback check: cached harness_model_listings in Postgres (for plan logins).
	for _, candidate := range []string{agentdef.HarnessClaudeCode, agentdef.HarnessCodex, agentdef.HarnessAntigravity} {
		if m, merr := r.defaultModelForHarness(ctx, ws, candidate); merr == nil && m != "" {
			return candidate, m, nil
		}
	}

	return "", "", errors.New("no harness configured for War Room; connect Claude Code, Codex, Antigravity, or a local model in Settings")
}

func (r *Runner) defaultModelForHarness(ctx context.Context, ws uuid.UUID, hName string) (string, error) {
	if hName == agentdef.HarnessLocal {
		models, err := (&localmodel.Service{Pool: r.Pool}).LocalModelsForCatalog(ctx, ws)
		if err != nil || len(models) == 0 {
			return "", errors.New("no enabled local model providers configured")
		}
		for _, m := range models {
			if slices.Contains(m.Tiers, "default") && strings.TrimSpace(m.ModelID) != "" {
				return strings.TrimSpace(m.ModelID), nil
			}
		}
		return strings.TrimSpace(models[0].ModelID), nil
	}

	// Check if secret exists when required.
	if r.Cfg.RequireHarnessKey {
		if r.Secrets == nil {
			return "", fmt.Errorf("%s isn't set up", hName)
		}
		secretName := chatmodels.KeySecret[hName]
		if secretName == "" {
			return "", fmt.Errorf("unknown harness %q", hName)
		}
		if _, err := r.Secrets.Reveal(ctx, ws, nil, secretName); err != nil {
			return "", fmt.Errorf("%s isn't set up", hName)
		}
	}

	// Check cached models from chatmodels catalog or harness_model_listings.
	secretsSvc, _ := r.Secrets.(*secrets.Service)
	if catModels, err := (chatmodels.Catalog{RequireKey: r.Cfg.RequireHarnessKey, Secrets: secretsSvc}).List(ctx, r.q(), ws); err == nil {
		for _, h := range catModels {
			if h.Harness == hName && len(h.Models) > 0 {
				for _, m := range h.Models {
					if m.Default && m.ID != "" {
						return m.ID, nil
					}
				}
				return h.Models[0].ID, nil
			}
		}
	}
	return "", fmt.Errorf("no default model available for harness %s", hName)
}

func (r *Runner) runWarRoomHarnessTurn(ctx context.Context, wsID uuid.UUID, hName, modelID, sysPrompt, userPrompt string) (string, error) {
	spec := agentdef.Resolved{
		Harness:        hName,
		Model:          modelID,
		Scopes:         []agentdef.ResolvedScope{},
		MCPServers:     []agentdef.MCPServer{},
		HarnessOptions: map[string]string{agentdef.OptionNoTools: "true", "readonly": "true", "sandbox": "read-only"},
	}
	h, err := harness.ForConfigured(spec.Harness, r.Cfg.ModelPrices, harness.Usage{})
	if err != nil {
		return "", err
	}
	sh, ok := h.(harness.SessionHarness)
	if !ok {
		return "", fmt.Errorf("harness %q does not support bidirectional sessions", spec.Harness)
	}
	env, err := r.warRoomHarnessEnv(ctx, wsID, spec)
	if err != nil {
		return "", err
	}
	workspace := "warroom-" + uuid.NewString()
	if err := r.Backend.EnsureWorkspace(ctx, workspace); err != nil {
		return "", err
	}
	defer func() {
		if rerr := r.Backend.RemoveWorkspace(context.WithoutCancel(ctx), workspace); rerr != nil {
			r.Log.Warn("remove war room workspace", "workspace", workspace, "err", rerr)
		}
	}()

	ws := harness.Workspace{
		Dir:              r.Backend.WorkspaceDir(workspace),
		MCPURL:           r.Cfg.MCPURL,
		TokenEnv:         tokenEnv,
		ContainerSandbox: r.Backend.Isolates(),
	}
	hTurn := harness.Turn{
		Spec:   spec,
		Prompt: userPrompt,
	}
	inv, err := sh.SessionInvocation(ws, hTurn)
	if err != nil {
		return "", err
	}
	files := map[string][]byte{".vesper-run/agents-section.md": []byte(sysPrompt)}
	for k, v := range inv.Files {
		files[k] = v
	}
	for k, v := range inv.Env {
		env[k] = v
	}
	proc, err := r.Backend.Start(ctx, workspace, ExecSpec{
		Name:  "vesper-" + workspace,
		Argv:  append(append([]string{}, TurnWrapper...), inv.Argv...),
		Env:   env,
		Files: files,
	})
	if err != nil {
		return "", err
	}
	res, err := readWarRoomTurn(ctx, proc, sh, ws, hTurn)
	if err != nil {
		return "", err
	}
	return res.Final, nil
}

func (r *Runner) warRoomHarnessEnv(ctx context.Context, wsID uuid.UUID, spec agentdef.Resolved) (map[string]string, error) {
	plan, err := PlanSecrets(ctx, r.q(), wsID, nil, spec)
	if err != nil {
		return nil, err
	}
	key, err := HarnessKey(spec)
	if err != nil {
		return nil, err
	}
	plan = slices.DeleteFunc(plan, func(d SecretDecision) bool { return d.Name != key.Secret })
	if r.Cfg.RequireHarnessKey && !hasSecret(plan, key.Secret) {
		return nil, fmt.Errorf("%s isn't set up", spec.Harness)
	}
	return SecretEnv(ctx, r.Secrets, wsID, nil, plan)
}

func readWarRoomTurn(ctx context.Context, proc Process, sh harness.SessionHarness, ws harness.Workspace, t harness.Turn) (harness.Result, error) {
	ctx, cancel := context.WithTimeout(ctx, warRoomTurnTimeout)
	defer cancel()
	exited := make(chan struct{})
	defer close(exited)
	go func() {
		select {
		case <-ctx.Done():
			_ = proc.Kill()
		case <-exited:
		}
	}()
	var readers sync.WaitGroup
	readers.Add(2)
	go func() {
		defer readers.Done()
		_, _ = io.Copy(io.Discard, proc.Stderr())
	}()
	var (
		res     harness.Result
		sessErr error
	)
	go func() {
		defer readers.Done()
		res, sessErr = sh.RunSession(ctx, proc.Stdin(), proc.Stdout(), ws, t, harness.SessionCallbacks{
			CheckTool: func(context.Context, string, map[string]any) (bool, string) {
				return false, "war room personas have no tools"
			},
		})
		_, _ = io.Copy(io.Discard, proc.Stdout())
	}()
	code, err := proc.Wait()
	readers.Wait()
	if c, ok := proc.(io.Closer); ok {
		_ = c.Close()
	}
	switch {
	case err != nil:
		return res, err
	case sessErr != nil:
		return res, sessErr
	case code != 0:
		return res, fmt.Errorf("harness exited %d", code)
	case res.IsError:
		return res, errors.New("harness reported an error")
	}
	return res, nil
}

func buildWarRoomPrompts(req warroom.PersonaPromptRequest) (string, string) {
	var sys strings.Builder
	fmt.Fprintf(&sys, "You are %s", req.Persona.Name)
	if strings.TrimSpace(req.Persona.Role) != "" {
		fmt.Fprintf(&sys, " (%s)", req.Persona.Role)
	}
	sys.WriteString(".\n")
	if strings.TrimSpace(req.Persona.Instructions) != "" {
		fmt.Fprintf(&sys, "%s\n\n", strings.TrimSpace(req.Persona.Instructions))
	}
	sys.WriteString("You have no tools. Be concrete, specific to the actual decision and technologies mentioned, and avoid generic boilerplate.\n")

	switch req.Phase {
	case warroom.PhaseBlind:
		sys.WriteString(`Reply with ONLY a valid JSON object (no markdown fences or commentary outside the JSON) with these exact keys:
- "stance": string (your clear, concrete recommendation in 1 sentence)
- "confidence_pct": integer from 1 to 99
- "summary": string (2-3 sentence executive summary of your position)
- "body_markdown": string (your full independent position paper in Markdown, covering rationale, trade-offs, and concrete technical/operational details)
- "assumptions": array of 2-4 concrete strings (key assumptions your recommendation depends on)
- "risks": array of 2-4 concrete strings (primary failure modes if your recommendation goes wrong)
`)
	case warroom.PhaseRedTeam:
		sys.WriteString(`Reply with ONLY a valid JSON object (no markdown fences or commentary outside the JSON) with these exact keys:
- "target_persona": string (exact name of the sibling persona whose position you are red-teaming)
- "stance": string (1-sentence core objection challenging their weakest assumption)
- "confidence_pct": integer from 1 to 99 (your confidence that this critique is material)
- "summary": string (2-3 sentence summary of the flaw you found)
- "body_markdown": string (detailed adversarial pre-mortem in Markdown)
- "assumptions": array of 1-3 strings (fragile assumptions in the target's proposal)
- "risks": array of 2-3 concrete strings (specific failure scenarios or abort conditions)
`)
	default: // PhaseSynthesize
		sys.WriteString(`You are moderating and synthesizing a blind multi-persona War Room deliberation.
Reply with ONLY a valid JSON object (no markdown fences or commentary outside the JSON) with these exact keys:
- "stance": string (the single best synthesized recommended bet in 1-2 concrete sentences)
- "confidence_pct": integer from 1 to 99 (calibrated probability of success after accounting for red-team critiques)
- "summary": string (concise 2-3 sentence synthesis)
- "body_markdown": string (nuanced synthesis narrative in Markdown weighing the panel's arguments and critiques)
- "consensus_points": array of 2-4 concrete strings (where the panel genuinely converged)
- "tradeoff_matrix": array of objects, each with {"option": string, "upside": string, "downside": string, "reversible": boolean, "time_to_signal": string}
- "suggested_kill_criteria": array of 2-4 concrete, measurable abort/rollback triggers
`)
	}

	var user strings.Builder
	fmt.Fprintf(&user, "Phase: %s\nDecision: %s\nQuestion: %s\n", req.Phase, req.Title, req.Prompt)
	if strings.TrimSpace(req.ContextSummary) != "" {
		fmt.Fprintf(&user, "\nContext & Constraints:\n%s\n", strings.TrimSpace(req.ContextSummary))
	}
	if req.Phase == warroom.PhaseRedTeam && len(req.SiblingEntries) > 0 {
		user.WriteString("\nSibling blind position papers to red-team (pick the strongest or most vulnerable sibling and attack its weakest assumptions):\n")
		for _, e := range req.SiblingEntries {
			fmt.Fprintf(&user, "\n### %s (%d%% confidence)\nStance: %s\nSummary: %s\nAssumptions: %s\nRisks: %s\n",
				e.PersonaName, e.ConfidencePct, e.Stance, e.Summary,
				strings.Join(e.Assumptions, "; "), strings.Join(e.Risks, "; "))
		}
	}
	if req.Phase == warroom.PhaseSynthesize {
		if len(req.AllBlindEntries) > 0 {
			user.WriteString("\n--- Phase 1: Blind Position Papers ---\n")
			for _, e := range req.AllBlindEntries {
				fmt.Fprintf(&user, "\n### %s (%d%% confidence)\nStance: %s\nSummary: %s\nAssumptions: %s\nRisks: %s\n",
					e.PersonaName, e.ConfidencePct, e.Stance, e.Summary,
					strings.Join(e.Assumptions, "; "), strings.Join(e.Risks, "; "))
			}
		}
		if len(req.AllRedTeamEntries) > 0 {
			user.WriteString("\n--- Phase 2: Red-Team Critiques ---\n")
			for _, e := range req.AllRedTeamEntries {
				fmt.Fprintf(&user, "\n### %s red-teaming %s (%d%% confidence)\nObjection: %s\nSummary: %s\nRisks: %s\n",
					e.PersonaName, e.TargetPersona, e.ConfidencePct, e.Stance, e.Summary,
					strings.Join(e.Risks, "; "))
			}
		}
	}
	return sys.String(), user.String()
}

func parseWarRoomResponse(raw string, req warroom.PersonaPromptRequest) (warroom.PersonaPromptResponse, error) {
	trimmed := strings.TrimSpace(raw)
	if start := strings.Index(trimmed, "{"); start >= 0 {
		if end := strings.LastIndex(trimmed, "}"); end > start {
			trimmed = trimmed[start : end+1]
		}
	}
	var parsed warroom.PersonaPromptResponse
	if err := json.Unmarshal([]byte(trimmed), &parsed); err != nil {
		return warroom.PersonaPromptResponse{}, fmt.Errorf("invalid JSON response from model: %w", err)
	}
	parsed.Stance = strings.TrimSpace(parsed.Stance)
	parsed.Summary = strings.TrimSpace(parsed.Summary)
	parsed.BodyMarkdown = strings.TrimSpace(parsed.BodyMarkdown)
	if parsed.Summary == "" && parsed.Stance != "" {
		parsed.Summary = parsed.Stance
	}
	if parsed.Stance == "" && parsed.Summary != "" {
		parsed.Stance = parsed.Summary
	}
	if parsed.BodyMarkdown == "" {
		parsed.BodyMarkdown = parsed.Summary
	}
	if parsed.Summary == "" && parsed.Stance == "" {
		return warroom.PersonaPromptResponse{}, errors.New("model returned empty stance and summary")
	}
	if parsed.ConfidencePct <= 0 {
		parsed.ConfidencePct = 65
	} else if parsed.ConfidencePct > 99 {
		parsed.ConfidencePct = 99
	}

	if req.Phase == warroom.PhaseRedTeam && len(req.SiblingEntries) > 0 && parsed.TargetEntryID == nil {
		target := req.SiblingEntries[0]
		for _, sib := range req.SiblingEntries[1:] {
			if sib.ConfidencePct > target.ConfidencePct {
				target = sib
			}
		}
		for _, sib := range req.SiblingEntries {
			if strings.EqualFold(strings.TrimSpace(parsed.TargetPersona), sib.PersonaName) {
				target = sib
				break
			}
		}
		id := target.ID
		parsed.TargetEntryID = &id
		parsed.TargetPersona = target.PersonaName
	}
	return parsed, nil
}
