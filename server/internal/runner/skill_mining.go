package runner

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"slices"
	"strings"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/chatmodels"
	"github.com/liamphmurphy/vesper/server/internal/harness"
	"github.com/liamphmurphy/vesper/server/internal/localmodel"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/secrets"
	"github.com/liamphmurphy/vesper/server/internal/skillproposals"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

// processSkillMining claims and runs at most one ready friction-based skill
// mining job if a runner slot is available. Live chat/ticket turns take slots
// first; this runs asynchronously from sweepFast or a vesper_work wakeup.
func (r *Runner) processSkillMining(ctx context.Context) {
	if r.Pool == nil {
		return
	}
	svc := skillproposals.NewService(r.Pool)
	ready, err := svc.HasReadyMiningJob(ctx)
	if err != nil {
		if ctx.Err() == nil {
			r.Log.Warn("check ready skill mining jobs", "err", err)
		}
		return
	}
	if !ready {
		return
	}
	if !r.slot() {
		return
	}
	r.wg.Add(1)
	go func() {
		defer r.release()
		job, cerr := svc.ClaimNextMiningJob(ctx)
		if cerr != nil {
			if ctx.Err() == nil {
				r.Log.Warn("claim skill mining job", "err", cerr)
			}
			return
		}
		if job == nil {
			return
		}
		r.runSkillMiningJob(ctx, svc, *job)
	}()
}

func (r *Runner) runSkillMiningJob(ctx context.Context, svc *skillproposals.Service, job skillproposals.MiningJob) {
	log := r.Log.With("job", job.ID, "source", job.SourceKind)
	finish := func(status, skipReason, lastErr string, propID *uuid.UUID) {
		fctx, cancel := context.WithTimeout(context.WithoutCancel(ctx), controlTimeout)
		defer cancel()
		if err := svc.FinishMiningJob(fctx, job.ID, job.ChatID, status, skipReason, lastErr, propID); err != nil {
			log.Warn("finish skill mining job", "status", status, "err", err)
		}
	}

	// Deterministic anti-spam gate before spending any tokens.
	if job.SourceKind != "manual" {
		pending, err := svc.CountPendingAutoMined(ctx, job.WorkspaceID)
		if err != nil {
			finish("failed", "", "count pending proposals: "+err.Error(), nil)
			return
		}
		if pending >= skillproposals.MaxPendingAutoMined {
			finish("skipped", "pending_cap_reached", "", nil)
			return
		}
	}

	activeSkills, err := svc.ListActiveSkills(ctx, job.WorkspaceID, "", "")
	if err != nil {
		finish("failed", "", "list active skills: "+err.Error(), nil)
		return
	}
	rejected, err := svc.RecentRejected(ctx, job.WorkspaceID, 12)
	if err != nil {
		finish("failed", "", "list rejected skills: "+err.Error(), nil)
		return
	}

	rawOutput, modelUsed, skipReason, err := r.extractSkillForJob(ctx, job, activeSkills, rejected)
	if skipReason != "" {
		finish("skipped", skipReason, "", nil)
		return
	}
	if err != nil {
		log.Warn("skill mining extractor failed", "err", err)
		finish("failed", "", err.Error(), nil)
		return
	}

	extracted, err := skillproposals.ParseExtractionResponse(rawOutput)
	if err != nil {
		log.Warn("parse skill extraction response", "err", err)
		finish("failed", "", err.Error(), nil)
		return
	}
	if extracted.Action == "skip" {
		finish("skipped", extracted.SkipReason, "", nil)
		return
	}

	scope, targetID := resolveMinedTarget(job, extracted.Scope)
	fp := skillproposals.FingerprintOf(scope, targetID, extracted.Name)
	if job.SourceKind != "manual" {
		suppressed, serr := svc.HasRejectedFingerprint(ctx, job.WorkspaceID, fp)
		if serr != nil {
			finish("failed", "", "check rejected fingerprint: "+serr.Error(), nil)
			return
		}
		if suppressed {
			finish("skipped", "previously_rejected", "", nil)
			return
		}
	}

	evidence := extracted.EvidenceSummary
	if evidence == "" {
		evidence = job.Payload.TriggerSummary
	}
	prop, err := svc.Propose(ctx, skillproposals.ProposeRequest{
		WorkspaceID:        job.WorkspaceID,
		ChatID:             job.ChatID,
		Kind:               "auto_mined",
		Scope:              scope,
		TargetID:           targetID,
		Name:               extracted.Name,
		Description:        extracted.Description,
		Body:               extracted.Body,
		Rationale:          extracted.Rationale,
		ReplacesSkill:      extracted.ReplacesSkill,
		ResolvedSkillCount: len(activeSkills),
		SourceKind:         job.SourceKind,
		SourceRunID:        job.RunID,
		SourceTurnID:       job.TurnID,
		SourceEventID:      job.SourceEventID,
		EvidenceSummary:    evidence,
		Fingerprint:        fp,
		ModelUsed:          modelUsed,
	})
	if err != nil {
		finish("failed", "", "stage skill proposal: "+err.Error(), nil)
		return
	}
	log.Info("mined skill proposal", "proposal", prop.ID, "name", prop.Name, "scope", scope, "model", modelUsed)
	finish("proposed", "", "", &prop.ID)
}

func resolveMinedTarget(job skillproposals.MiningJob, requestedScope string) (string, string) {
	hasSpace := job.SpaceID != nil && *job.SpaceID != uuid.Nil
	hasPersona := job.PersonaID != nil && *job.PersonaID != uuid.Nil

	switch strings.ToLower(strings.TrimSpace(requestedScope)) {
	case "workspace":
		return "workspace", ""
	case "space":
		if hasSpace {
			return "space", job.SpaceID.String()
		}
	case "persona":
		if hasPersona {
			return "persona", job.PersonaID.String()
		}
	}
	// Default: Space when in a Space, else Persona, else Workspace.
	if hasSpace {
		return "space", job.SpaceID.String()
	}
	if hasPersona {
		return "persona", job.PersonaID.String()
	}
	return "workspace", ""
}

// extractSkillForJob routes extraction to the originating chat's harness Fast
// tier for normal chats, and to the workspace's local model for LocalOnly chats
// (or as fallback when no cloud harness is configured).
func (r *Runner) extractSkillForJob(
	ctx context.Context,
	job skillproposals.MiningJob,
	activeSkills []skillproposals.ActiveSkill,
	rejected []skillproposals.Proposal,
) (rawOutput, modelUsed, skipReason string, err error) {
	useLocal := job.LocalOnly || job.Harness == agentdef.HarnessLocal || strings.TrimSpace(job.Harness) == ""
	if useLocal {
		raw, model, lerr := r.extractSkillLocal(ctx, job, activeSkills, rejected)
		if lerr == nil {
			return raw, model, "", nil
		}
		if job.LocalOnly {
			return "", "", "local_only_no_model", nil
		}
		// If harness was empty and no local model exists, skip cleanly instead of failing.
		if strings.TrimSpace(job.Harness) == "" {
			return "", "", "no_extractor_model", nil
		}
		return "", "", "", lerr
	}

	raw, model, cerr := r.extractSkillCloudFast(ctx, job, activeSkills, rejected)
	if cerr == nil {
		return raw, model, "", nil
	}
	// If the cloud harness key isn't configured, try local model before failing.
	if lraw, lmodel, lerr := r.extractSkillLocal(ctx, job, activeSkills, rejected); lerr == nil {
		return lraw, lmodel, "", nil
	}
	return "", "", "", cerr
}

func (r *Runner) extractSkillLocal(
	ctx context.Context,
	job skillproposals.MiningJob,
	activeSkills []skillproposals.ActiveSkill,
	rejected []skillproposals.Proposal,
) (string, string, error) {
	var box *secrets.Box
	if sec, ok := r.Secrets.(*secrets.Service); ok && sec != nil {
		box = sec.Box
	}
	lmSvc := &localmodel.Service{Pool: r.Pool, Box: box}
	prov, modelName, apiKey, err := lmSvc.ResolveLocalModel(ctx, job.WorkspaceID, "fast")
	if err != nil {
		prov, modelName, apiKey, err = lmSvc.ResolveLocalModel(ctx, job.WorkspaceID, "default")
		if err != nil {
			return "", "", err
		}
	}
	ctxWindow := localModelContextWindow(prov, modelName)
	compact := prov.Kind == localmodel.KindAppleFoundation || (ctxWindow > 0 && ctxWindow <= localCompactContextThreshold)
	sysPrompt, userPrompt := skillproposals.BuildExtractionPrompt(job, activeSkills, rejected, compact)

	tctx, cancel := context.WithTimeout(ctx, 90*time.Second)
	defer cancel()
	res, err := localmodel.NewClient(nil).ChatCompletionStream(tctx, localmodel.ChatCompletionRequest{
		BaseURL: prov.BaseURL,
		APIKey:  apiKey,
		Model:   modelName,
		Messages: []localmodel.ChatMessage{
			{Role: "system", Content: sysPrompt},
			{Role: "user", Content: userPrompt},
		},
	}, nil)
	if err != nil {
		return "", "", err
	}
	return res.Content, "local:" + modelName, nil
}

func (r *Runner) extractSkillCloudFast(
	ctx context.Context,
	job skillproposals.MiningJob,
	activeSkills []skillproposals.ActiveSkill,
	rejected []skillproposals.Proposal,
) (string, string, error) {
	q := r.q()
	spec := r.fastMiningSpec(ctx, q, job)
	h, err := harness.ForConfigured(spec.Harness, r.Cfg.ModelPrices, harness.Usage{})
	if err != nil {
		return "", "", err
	}
	sh, ok := h.(harness.SessionHarness)
	if !ok {
		return "", "", errors.New("harness does not support bidirectional sessions")
	}

	env, err := r.miningEnv(ctx, q, job, spec)
	if err != nil {
		return "", "", err
	}

	sysPrompt, userPrompt := skillproposals.BuildExtractionPrompt(job, activeSkills, rejected, false)
	wsName := "skill-mine-" + job.ID.String()
	if err := r.Backend.EnsureWorkspace(ctx, wsName); err != nil {
		return "", "", err
	}
	defer func() {
		if rerr := r.Backend.RemoveWorkspace(context.WithoutCancel(ctx), wsName); rerr != nil {
			r.Log.Warn("remove skill mining workspace", "workspace", wsName, "err", rerr)
		}
	}()

	ws := harness.Workspace{
		Dir:              r.Backend.WorkspaceDir(wsName),
		MCPURL:           r.Cfg.MCPURL,
		TokenEnv:         tokenEnv,
		ContainerSandbox: r.Backend.Isolates(),
	}
	hTurn := harness.Turn{Spec: spec, Prompt: userPrompt}
	inv, err := sh.SessionInvocation(ws, hTurn)
	if err != nil {
		return "", "", err
	}
	placed, _ := harness.InstructionFiles(spec.Harness, []byte(sysPrompt+"\n"))
	files := map[string][]byte{}
	for k, v := range inv.Files {
		files[k] = v
	}
	for k, v := range placed {
		files[k] = v
	}
	for k, v := range inv.Env {
		env[k] = v
	}

	tctx, cancel := context.WithTimeout(ctx, 2*time.Minute)
	defer cancel()
	proc, err := r.Backend.Start(tctx, wsName, ExecSpec{
		Name:  "vesper-" + wsName,
		Argv:  append(append([]string{}, TurnWrapper...), inv.Argv...),
		Env:   env,
		Files: files,
	})
	if err != nil {
		return "", "", err
	}
	res, err := readChatSuggestionTurn(tctx, proc, sh, ws, hTurn)
	if err != nil {
		return "", "", err
	}
	modelLabel := spec.Harness
	if spec.Model != "" {
		modelLabel += ":" + spec.Model
	}
	return res.Final, modelLabel, nil
}

// fastMiningSpec builds a tool-less, read-only Fast-tier spec on the
// originating chat's harness using the workspace's configured subagent fast
// tier ladder (or low effort when no ladder is configured).
func (r *Runner) fastMiningSpec(ctx context.Context, q *store.Queries, job skillproposals.MiningJob) agentdef.Resolved {
	parent := agentdef.Resolved{
		Harness:        job.Harness,
		Model:          job.Model,
		Scopes:         []agentdef.ResolvedScope{},
		MCPServers:     []agentdef.MCPServer{},
		HarnessOptions: map[string]string{},
	}
	var tierRules chatmodels.SubagentTierRules
	if q != nil {
		if cfg, err := q.WorkspaceRunnerSettings(ctx, job.WorkspaceID); err == nil {
			tierRules = chatmodels.DecodeSubagentTierRules(cfg.SubagentTierModels)
		}
	}
	var cat chatmodels.Catalog
	if r.Scheduled != nil {
		cat = r.Scheduled.ChatCatalog()
	}
	resolved := cat.ResolveSubagent(ctx, q, job.WorkspaceID, parent, agentdef.ExplorerAgent, agentdef.SubagentTierFast, tierRules)
	model := resolved.Model
	if model == "" {
		model = job.Model
	}
	opts := map[string]string{
		agentdef.OptionNoTools: "true",
		"readonly":             "true",
		"sandbox":              "read-only",
	}
	effort := resolved.Effort
	if effort == "" {
		effort = chatmodels.AutoEffort(job.WorkspaceID, job.Harness, model, "low")
	}
	if effort != "" {
		opts["effort"] = effort
	}
	return agentdef.Resolved{
		Harness:        job.Harness,
		Model:          model,
		Scopes:         []agentdef.ResolvedScope{},
		MCPServers:     []agentdef.MCPServer{},
		HarnessOptions: opts,
	}
}

// miningEnv passes only the harness credential needed for the tool-less turn.
func (r *Runner) miningEnv(ctx context.Context, q *store.Queries, job skillproposals.MiningJob, spec agentdef.Resolved) (map[string]string, error) {
	var projectID *uuid.UUID
	if job.ChatID != nil && q != nil {
		if chat, err := q.GetChatSession(ctx, store.GetChatSessionParams{ID: *job.ChatID, WorkspaceID: job.WorkspaceID}); err == nil {
			projectID = chat.ProjectID
		}
	}
	plan, err := PlanSecrets(ctx, q, job.WorkspaceID, projectID, spec)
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
	return SecretEnv(ctx, r.Secrets, job.WorkspaceID, projectID, plan)
}

// enqueueFrictionSkillMining runs after a chat turn finishes cleanly to:
//  1. Accelerate any queued turn_rollback job with the winning fix.
//  2. Enqueue a pr_gate_remediation job once a remediation pass succeeds.
//  3. Enqueue a course_correction job when the turn classifier flagged a
//     course_correction or effort_mismatch and the corrected turn succeeded.
func (r *Runner) enqueueFrictionSkillMining(
	ctx context.Context,
	c runCtx,
	turn store.RunTurn,
	reply string,
	work chatTurnCode,
	nextRemediationAttempt int,
) {
	if r.Pool == nil {
		return
	}
	mctx, cancel := context.WithTimeout(context.WithoutCancel(ctx), controlTimeout)
	defer cancel()
	q := r.q()

	chat, err := q.ChatSessionForRun(mctx, &c.run.ID)
	if err != nil {
		if !errors.Is(err, pgx.ErrNoRows) {
			r.Log.Warn("skill mining chat lookup", "run", c.run.ID, "err", err)
		}
		return
	}
	// Never mine temporary chats or ephemeral read-only asides.
	if chat.Temporary || (chat.ParentChatID != nil && chat.AnchorMessageID == nil) {
		return
	}

	svc := skillproposals.NewService(r.Pool)
	var changedFiles []string
	if len(work.changes) > 0 {
		var parsed []struct {
			Path string `json:"path"`
		}
		if json.Unmarshal(work.changes, &parsed) == nil {
			for _, ch := range parsed {
				if ch.Path != "" {
					changedFiles = append(changedFiles, ch.Path)
				}
			}
		}
	}

	// 1. Accelerate any pending rollback job on this chat with the winning resolution.
	if attached, aerr := svc.AttachRollbackResolution(mctx, chat.WorkspaceID, chat.ID, turn.InputMessage, reply, changedFiles); aerr != nil {
		r.Log.Warn("attach rollback skill mining resolution", "chat", chat.ID, "err", aerr)
	} else if attached {
		return
	}

	personaID := chatSpeaker(chat)
	var personaName, spaceName string
	localOnly := chat.LocalOnly
	if personaID != nil {
		if p, perr := q.GetPersona(mctx, store.GetPersonaParams{ID: *personaID, WorkspaceID: chat.WorkspaceID, UserID: chat.CreatedBy}); perr == nil {
			personaName = p.Name
			if p.LocalOnly {
				localOnly = true
			}
		}
	}
	if chat.SpaceID != nil {
		if sp, serr := q.GetChatSpace(mctx, store.GetChatSpaceParams{ID: *chat.SpaceID, WorkspaceID: chat.WorkspaceID, UserID: chat.CreatedBy}); serr == nil {
			spaceName = sp.Name
		}
	}

	chatID := chat.ID
	runID := c.run.ID
	turnID := turn.ID

	// 2. PR gate remediation passed cleanly (no further remediation scheduled).
	if turn.Trigger == runs.TriggerPRGateRemediation && nextRemediationAttempt == 0 {
		if _, _, eerr := svc.EnqueueMiningJob(mctx, skillproposals.EnqueueMiningJobRequest{
			WorkspaceID:   chat.WorkspaceID,
			ChatID:        &chatID,
			RunID:         &runID,
			TurnID:        &turnID,
			PersonaID:     personaID,
			SpaceID:       chat.SpaceID,
			Harness:       c.spec.Harness,
			Model:         c.spec.Model,
			LocalOnly:     localOnly,
			SourceKind:    "pr_gate_remediation",
			SourceEventID: "remediation:" + turn.ID.String(),
			Payload: skillproposals.MiningPayload{
				TriggerSummary:    "PR quality gate failed then passed after fix",
				FailureContext:    turn.InputMessage,
				ResolutionSummary: reply,
				ChangedFiles:      changedFiles,
				ChatTitle:         chat.Title,
				SpaceName:         spaceName,
				PersonaName:       personaName,
			},
		}); eerr != nil {
			r.Log.Warn("enqueue pr_gate_remediation skill mining", "chat", chat.ID, "err", eerr)
		}
		return
	}

	// 3. Turn classifier detected a course_correction or effort_mismatch and this turn resolved cleanly.
	firedRule, cerr := r.turnFiredFrictionClassifier(mctx, c.run.ID, turn.StartedAt)
	if cerr != nil {
		r.Log.Warn("check friction classifier event", "run", c.run.ID, "err", cerr)
		return
	}
	if firedRule == "" {
		return
	}
	recent, rerr := svc.HasRecentChatMining(mctx, chat.WorkspaceID, chat.ID, time.Now().Add(-skillproposals.ChatMiningCooldown))
	if rerr != nil {
		r.Log.Warn("check skill mining cooldown", "chat", chat.ID, "err", rerr)
		return
	}
	if recent {
		return
	}

	prevAssistant, userMsg := r.recentCorrectionContext(mctx, chat.ID)
	if userMsg == "" {
		userMsg = runs.ChatRequestText(turn.InputMessage)
	}
	triggerLabel := "Course correction resolved"
	if firedRule == "effort_mismatch" {
		triggerLabel = "Retry / mismatch resolved"
	}
	if _, _, eerr := svc.EnqueueMiningJob(mctx, skillproposals.EnqueueMiningJobRequest{
		WorkspaceID:   chat.WorkspaceID,
		ChatID:        &chatID,
		RunID:         &runID,
		TurnID:        &turnID,
		PersonaID:     personaID,
		SpaceID:       chat.SpaceID,
		Harness:       c.spec.Harness,
		Model:         c.spec.Model,
		LocalOnly:     localOnly,
		SourceKind:    "course_correction",
		SourceEventID: "correction:" + turn.ID.String(),
		Payload: skillproposals.MiningPayload{
			TriggerSummary:    triggerLabel,
			FailureContext:    prevAssistant,
			UserCorrection:    userMsg,
			ResolutionSummary: reply,
			ChangedFiles:      changedFiles,
			ChatTitle:         chat.Title,
			SpaceName:         spaceName,
			PersonaName:       personaName,
		},
	}); eerr != nil {
		r.Log.Warn("enqueue course_correction skill mining", "chat", chat.ID, "err", eerr)
	}
}

func (r *Runner) turnFiredFrictionClassifier(ctx context.Context, runID uuid.UUID, turnStart time.Time) (string, error) {
	windowStart := turnStart.Add(-30 * time.Second)
	rows, err := r.Pool.Query(ctx, `
		SELECT payload
		FROM run_events
		WHERE run_id = $1 AND type = 'lifecycle'
		  AND payload->>'state' = 'chat_classified'
		  AND at >= $2
		ORDER BY seq DESC
		LIMIT 4
	`, runID, windowStart)
	if err != nil {
		return "", err
	}
	defer rows.Close()
	for rows.Next() {
		var raw []byte
		if serr := rows.Scan(&raw); serr != nil {
			return "", serr
		}
		var ev struct {
			Fired []string `json:"fired"`
		}
		if json.Unmarshal(raw, &ev) != nil {
			continue
		}
		for _, f := range ev.Fired {
			if f == "course_correction" || f == "effort_mismatch" {
				return f, nil
			}
		}
	}
	return "", rows.Err()
}

func (r *Runner) recentCorrectionContext(ctx context.Context, chatID uuid.UUID) (prevAssistant, userCorrection string) {
	rows, err := r.Pool.Query(ctx, `
		SELECT role, body_md
		FROM chat_messages
		WHERE session_id = $1 AND role IN ('user', 'assistant')
		ORDER BY seq DESC
		LIMIT 4
	`, chatID)
	if err != nil {
		return "", ""
	}
	defer rows.Close()
	type msg struct{ role, body string }
	var msgs []msg
	for rows.Next() {
		var m msg
		if rows.Scan(&m.role, &m.body) == nil {
			msgs = append(msgs, m)
		}
	}
	// msgs[0] is typically the winning assistant reply just saved; walk older entries
	// for the user correction and the prior assistant attempt it corrected.
	sawUser := false
	for i := 1; i < len(msgs); i++ {
		if !sawUser && msgs[i].role == "user" {
			userCorrection = msgs[i].body
			sawUser = true
			continue
		}
		if sawUser && msgs[i].role == "assistant" {
			prevAssistant = msgs[i].body
			break
		}
	}
	return prevAssistant, userCorrection
}
