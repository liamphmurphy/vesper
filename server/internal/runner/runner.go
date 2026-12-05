package runner

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"maps"
	"math"
	"path"
	"slices"
	"strings"
	"sync/atomic"
	"time"

	"github.com/google/uuid"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/agents"
	"github.com/liamphmurphy/vesper/server/internal/artifacts"
	"github.com/liamphmurphy/vesper/server/internal/harness"
	"github.com/liamphmurphy/vesper/server/internal/localmodel"
	"github.com/liamphmurphy/vesper/server/internal/pageview"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

// ---------------------------------------------------------------- turns

// PlanRolloverInput continues a run that ended its turn for a plan-step rollover.
const PlanRolloverInput = "Continue with the plan."

// IdleNudge resumes a turn that ended without the agent saying what's next.
const IdleNudge = "You ended your turn without calling complete_run, await_human or request_approval. " +
	"If the work is done, call complete_run. If you need a person, call await_human or request_approval. Otherwise, continue."

// sessionBaseline finds the session's running usage totals in the latest of
// turns before seq that recorded them, and reports whether one did.
func sessionBaseline(turns []store.RunTurn, seq int32, harnessName, session string) (harness.Usage, bool) {
	for i := len(turns) - 1; i >= 0; i-- {
		if turns[i].Seq >= seq || len(turns[i].Usage) == 0 {
			continue
		}
		var usage harness.Usage
		if json.Unmarshal(turns[i].Usage, &usage) != nil {
			continue
		}
		var saved map[string]json.RawMessage
		_ = json.Unmarshal(turns[i].Usage, &saved)
		if _, modern := saved["cache_reported_input_tokens"]; !modern && usage.SessionInputTokens > 0 {
			usage.SessionCacheKnown = true // legacy Codex stored explicit cached counters
		}
		if usage.SessionID == session {
			return usage, true
		}
		// Older Codex turns stored cumulative usage without a session marker.
		if harnessName == agentdef.HarnessCodex && usage.SessionID == "" && usage.CostSource != "harness" && usage.InputTokens > 0 {
			return harness.Usage{SessionID: session, SessionInputTokens: usage.InputTokens, SessionOutputTokens: usage.OutputTokens, SessionCachedTokens: usage.CachedTokens, SessionCacheKnown: true}, true
		}
		// Older Claude turns stored the session's total_cost_usd as the turn's cost.
		if harnessName == agentdef.HarnessClaudeCode && usage.SessionID == "" && usage.CostSource == "harness" && usage.CostUSD > 0 {
			return harness.Usage{SessionID: session, SessionCostUSD: usage.CostUSD}, true
		}
	}
	return harness.Usage{}, false
}

func (r *Runner) turn(ctx context.Context, turn store.RunTurn) {
	turnClaimedAt := time.Now()
	queueWaitMS := max(int64(0), turnClaimedAt.Sub(turn.StartedAt).Milliseconds())
	c, err := r.load(ctx, turn.RunID)
	if err != nil {
		r.Log.Error("load run", "run", turn.RunID, "err", err)
		return
	}
	if c.run.Purpose == "ticket" || runs.IsChatPurpose(c.run.Purpose) {
		// Once the turn has settled the run's state: see advanceChatTicketRuns.
		defer func() {
			qctx, cancel := context.WithTimeout(context.WithoutCancel(ctx), controlTimeout)
			defer cancel()
			r.advanceChatTicketRuns(qctx)
		}()
	}
	q := r.q()
	log := r.Log.With("run", c.run.ID, "ticket", c.ticket.Key, "turn", turn.Seq)
	if c.run.State != "running" {
		if runs.IsChatPurpose(c.run.Purpose) && c.run.State == "paused" {
			r.finishChatTurn(ctx, c, turn, harness.Result{}, 130, nil, nil, chatTurnCode{}, chatImages{})
			return
		}
		_ = q.FinishTurn(ctx, store.FinishTurnParams{ID: turn.ID, Usage: []byte("{}")})
		return
	}

	if runs.IsChatPurpose(c.run.Purpose) && c.run.WorkspaceVolume != nil {
		// Started on the other backend: nothing of it is here to continue.
		has, err := r.Backend.HasWorkspace(ctx, wsID(c.run))
		if err == nil && !has && r.restartChatSegment(ctx, c, turn, 0, nil) {
			return
		}
	}

	// Ticket/planning budgets accumulate harness time. Chat runtime is per
	// invocation, and long conversations have no cumulative turn limit.
	var maxRuntime time.Duration
	if c.spec.Budget.MaxRuntime != "" {
		maxRuntime, _ = time.ParseDuration(c.spec.Budget.MaxRuntime)
	}
	var used time.Duration
	if !runs.IsChatPurpose(c.run.Purpose) {
		act, err := q.RunActiveSeconds(ctx, c.run.ID)
		if err != nil {
			log.Error("budget", "err", err)
			return
		}
		if mt := c.spec.Budget.MaxTurns; mt > 0 && int(act.Turns) > mt {
			_ = q.FinishTurn(ctx, store.FinishTurnParams{ID: turn.ID, Usage: []byte("{}")})
			r.end(ctx, c, "cancelled", fmt.Sprintf("Stopped: reached the %d-turn limit.", mt), runs.VerbRunCancelled)
			return
		}
		used = time.Duration(act.Seconds * float64(time.Second))
		if maxRuntime > 0 && used >= maxRuntime {
			_ = q.FinishTurn(ctx, store.FinishTurnParams{ID: turn.ID, Usage: []byte("{}")})
			r.end(ctx, c, "cancelled", "Stopped: reached the "+c.spec.Budget.MaxRuntime+" runtime limit.", runs.VerbRunCancelled)
			return
		}
	}

	if c.run.Purpose == runs.PurposeWorkflow && c.spec.HarnessOptions[agentdef.OptionImageEngine] == runs.EngineGemini {
		r.runWorkflowGeminiImageStep(ctx, c, turn)
		return
	}

	// A plan step asked this run to continue in a fresh session: drop the
	// session before the usage baseline, so this turn is billed from zero.
	// It's recorded once the prompt is built (takePlanStepRollover), so a
	// turn that stops before then rolls over next time instead.
	planRollover := c.run.RolloverRequested
	if planRollover {
		c.run.HarnessSessionID = nil
	}
	// Enforce local-only privacy locks before any harness selection or cloud fallback.
	if runs.IsChatPurpose(c.run.Purpose) {
		if chatSess, cerr := q.ChatSessionForRun(ctx, &c.run.ID); cerr == nil {
			lmSvc := &localmodel.Service{Pool: r.Pool}
			if verr := lmSvc.ValidateHarnessForScope(ctx, c.run.WorkspaceID, c.spec.Harness, chatSess.SpaceID, runs.ChatSpeakerID(chatSess), &chatSess.ID); verr != nil {
				r.failChat(ctx, c, verr.Error())
				return
			}
		}
	}
	// Skip a harness another run already found exhausted instead of burning a failing turn on it.
	handoff, err := r.selectHarness(ctx, &c, turn)
	if err != nil {
		log.Warn("avoid limited harness", "err", err)
	}
	h, err := harness.For(c.spec.Harness)
	if agentdef.CapsOf(c.spec.Harness).CumulativeSessionUsage {
		// Both CLIs report some usage for the whole session when resumed;
		// the parser subtracts the previous turn's session totals.
		baseline := harness.Usage{}
		if c.run.HarnessSessionID != nil {
			turns, err := q.ListTurns(ctx, c.run.ID)
			if err != nil {
				log.Error("load usage baseline", "err", err)
				return
			}
			var ok bool
			baseline, ok = sessionBaseline(turns, turn.Seq, c.spec.Harness, *c.run.HarnessSessionID)
			// A continued delegated run resumes the earlier run's session, whose
			// running totals are in that run's turns.
			var contract runs.Contract
			if !ok && len(c.run.Contract) > 0 && json.Unmarshal(c.run.Contract, &contract) == nil && contract.ContinueRunID != "" {
				if prev, err := uuid.Parse(contract.ContinueRunID); err == nil {
					prevTurns, err := q.ListTurns(ctx, prev)
					if err != nil {
						log.Error("load usage baseline", "err", err)
						return
					}
					baseline, _ = sessionBaseline(prevTurns, math.MaxInt32, c.spec.Harness, *c.run.HarnessSessionID)
				}
			}
		}
		if c.spec.Harness == agentdef.HarnessCodex {
			h = harness.Codex{Prices: r.Cfg.ModelPrices, Baseline: baseline}
		} else {
			h = harness.ClaudeCode{Baseline: baseline}
		}
	}
	if err != nil {
		r.end(ctx, c, "failed", err.Error(), runs.VerbRunFailed)
		return
	}
	plan, err := PlanSecrets(ctx, q, c.run.WorkspaceID, &c.project.ID, c.spec)
	if err != nil {
		if runs.IsChatPurpose(c.run.Purpose) {
			r.failChat(ctx, c, "Could not load chat credentials.")
			return
		}
		log.Error("secrets", "err", err)
		return
	}
	if runs.IsChatPurpose(c.run.Purpose) {
		plan = ChatSecretPlan(plan, c.spec)
	}
	env, err := SecretEnv(ctx, r.Secrets, c.run.WorkspaceID, &c.project.ID, plan)
	if err != nil {
		r.end(ctx, c, "failed", "Couldn't decrypt secrets: "+err.Error(), runs.VerbRunFailed)
		return
	}
	if runs.IsChatPurpose(c.run.Purpose) {
		if !allowedScope(c.spec, "repo:write") {
			ScrubChatGitEnv(env, "")
		}
	}

	if runs.IsChatPurpose(c.run.Purpose) {
		// A runner that died mid image step left its job running, which would
		// keep granting the step's allowances to this turn.
		if err := q.FailStaleChatImageJobs(ctx, c.run.ID); err != nil {
			log.Warn("stale image jobs", "err", err)
		}
	}
	// A token for this turn only; revoked when the process exits.
	expires := time.Now().Add(24 * time.Hour)
	token, tok, err := agents.IssueToken(ctx, q, c.agent.ID, "run", "run "+c.run.ID.String()[:8]+" turn "+fmt.Sprint(turn.Seq), &c.run.ID, nil, &expires)
	if err != nil {
		if runs.IsChatPurpose(c.run.Purpose) {
			r.failChat(ctx, c, "Could not issue a chat turn token.")
			return
		}
		log.Error("token", "err", err)
		return
	}
	keepToken := false
	defer func() {
		if keepToken {
			return
		}
		qctx, cancel := context.WithTimeout(context.Background(), controlTimeout)
		defer cancel()
		_ = agents.RevokeToken(qctx, q, c.agent.ID, tok.ID)
	}()

	var environment *turnEnvironment
	if c.run.Purpose == "chat" && allowedScope(c.spec, "repo:write") && c.chatRepoAtStart != nil && *c.chatRepoAtStart != "" {
		// A repository without a recipe yet gets one inferred from this
		// setup's output, so only a known recipe's services start alongside it.
		if _, known := r.loadTestEnv(ctx, c, testEnvRepo(ctx, q, c)); known {
			environment = r.startTurnEnvironment(ctx, c, turn)
			defer environment.stop()
		}
		script, err := chatSetupScript(ctx, q, c)
		if err != nil {
			r.failChat(ctx, c, "Could not prepare attached repositories.")
			return
		}
		script += "\n" + chatSetupCredentialsDone(c) + r.chatTestEnvironmentScript(ctx, c)
		output, setupErr := r.runScript(ctx, c.run.ID, "chat-repositories", script, env)
		if err = setupErr; err != nil {
			r.failChat(ctx, c, "Could not prepare attached repositories: "+err.Error())
			return
		}
		_, testFiles := takeTestFiles(output)
		r.inferTestEnv(ctx, c, testEnvRepo(ctx, q, c), testFiles)
		r.recordRecoveredChatCheckpoints(ctx, c.run.ID, output)
	}
	ctxFiles, err := ContextFiles(ctx, q, c.agent, c.ticket, c.spec.Memory)
	if err != nil {
		log.Warn("context files", "err", err)
	}
	if r.Attachments != nil {
		ctxFiles = append(ctxFiles, MockupSnapshotFiles(ctx, q, r.Attachments, r.Cfg.AttachmentBucket, c.ticket, ctxFiles)...)
	}
	if c.run.Purpose == "ticket" && c.run.TicketID != nil {
		// Linked design frames (ADR-designs §3.11); bounded so a slow renderer can't hold the turn.
		dctx, cancel := context.WithTimeout(ctx, designContextTimeout)
		frames, err := DesignFrameFiles(dctx, q, r.Designs, c.ticket)
		cancel()
		if err != nil {
			log.Warn("design frames", "err", err)
		}
		ctxFiles = append(ctxFiles, frames...)
		if m, err := r.repoMapFile(ctx, q, c, env); err != nil {
			log.Warn("repo map", "err", err)
		} else if m != nil {
			ctxFiles = append(ctxFiles, *m)
		}
	}
	if c.run.Purpose == "planning" {
		source, err := PlanningContextFile(ctx, q, c.run)
		if err != nil {
			r.end(ctx, c, "failed", "Could not load planning source: "+err.Error(), runs.VerbRunFailed)
			return
		}
		if source != nil {
			ctxFiles = append(ctxFiles, *source)
		}
		refFiles, err := PlanningRefFiles(ctx, q, c.run)
		if err != nil {
			r.end(ctx, c, "failed", "Could not load the plan's attached context: "+err.Error(), runs.VerbRunFailed)
			return
		}
		ctxFiles = append(ctxFiles, refFiles...)
	}
	prompt := turn.InputMessage
	if handoff != "" {
		prompt = handoff
	}
	if turn.Trigger == "delegation" {
		parked, err := r.parkDelegation(ctx, c.run, turn)
		if err != nil {
			log.Error("park delegation report", "err", err)
			return
		}
		if parked {
			return
		}
		prompt += r.delegationReport(ctx, c, env, int(turn.Seq))
		if planRollover && handoff == "" {
			// The session is already gone: brief the fresh one like a delegation rollover.
			if brief, err := r.rolloverPrompt(ctx, c, turn.Seq, prompt, env); err != nil {
				log.Warn("rollover brief", "err", err)
			} else {
				prompt = brief
			}
		} else if r.shouldRollOver(c) {
			// Continue in a fresh session: everything the main agent needs next
			// is in the run's state, git and the report, and its checkout was
			// clean when its children started.
			brief, err := r.rolloverPrompt(ctx, c, turn.Seq, prompt, env)
			if err != nil {
				log.Warn("rollover brief; resuming the session", "err", err)
			} else if err := q.SetRunSession(ctx, store.SetRunSessionParams{ID: c.run.ID, HarnessSessionID: nil}); err != nil {
				log.Warn("rollover: clear session; resuming it", "err", err)
			} else {
				r.resetContextTokens(ctx, c)
				r.event(ctx, c.run.ID, "lifecycle", map[string]any{"state": "session_rollover", "reason": "delegation", "context_tokens": c.run.ContextTokens})
				c.run.HarnessSessionID = nil
				prompt = brief
				// The fresh session's usage starts from zero.
				switch c.spec.Harness {
				case agentdef.HarnessCodex:
					h = harness.Codex{Prices: r.Cfg.ModelPrices}
				case agentdef.HarnessClaudeCode:
					h = harness.ClaudeCode{}
				}
			}
		}
	}
	if planRollover {
		if handoff == "" && turn.Trigger != "delegation" {
			if brief, err := r.planStepPrompt(ctx, c, prompt, env); err != nil {
				log.Warn("rollover brief", "err", err)
			} else {
				prompt = brief
			}
		}
		r.takePlanStepRollover(ctx, c)
	}
	if c.run.ParentRunID != nil && turn.Seq == 1 {
		prompt += r.checkoutSection(ctx, c, env)
	}
	var unpackedFiles map[string][]byte // a zip's files: delivered, but not listed in ## Context
	if runs.IsChatPurpose(c.run.Purpose) {
		// The files this turn's message attached, listed in its prompt.
		refFiles, refPrompt, err := ChatTurnContext(ctx, q, c.run, turn)
		if err != nil {
			r.failChat(ctx, c, "Could not load the message's attached context.")
			return
		}
		ctxFiles = append(ctxFiles, refFiles...)
		prompt += refPrompt
		var attFiles []ContextFile
		var attPrompt string
		attFiles, unpackedFiles, attPrompt, err = r.chatTurnAttachments(ctx, q, turn)
		if err != nil {
			log.Warn("chat attachments", "err", err)
			r.failChat(ctx, c, "Could not load the message's attached files.")
			return
		}
		ctxFiles = append(ctxFiles, attFiles...)
		prompt += attPrompt
		if ragPrompt := r.chatAutoRAGPrompt(ctx, q, c, turn); ragPrompt != "" {
			prompt += ragPrompt
		}
		if turn.Trigger == runs.TriggerImageFollowup {
			// The images (and failures) the previous turn's generate_image calls made.
			imgFiles, imgPrompt, err := r.imageFollowup(ctx, q, turn)
			if err != nil {
				log.Warn("image follow-up", "err", err)
				r.failChat(ctx, c, "Could not load the generated images.")
				return
			}
			ctxFiles = append(ctxFiles, imgFiles...)
			prompt += imgPrompt
		}
	}
	// Reference images aren't context files: they stay out of the AGENTS.md list.
	var refFiles map[string][]byte
	if runs.IsChatPurpose(c.run.Purpose) {
		var refPrompt string
		refFiles, refPrompt = r.chatTurnReferences(ctx, q, c)
		// Automatic follow-ups can't make images, so they don't need reference hints.
		if turn.Trigger != runs.TriggerImageFollowup && turn.Trigger != runs.TriggerPRGateRemediation {
			prompt += refPrompt
		}
	}
	paths := make([]string, len(ctxFiles))
	files := map[string][]byte{}
	for k, v := range refFiles {
		files[k] = v
	}
	for k, v := range unpackedFiles {
		files[k] = v
	}
	if runs.IsChatPurpose(c.run.Purpose) {
		// The space's sources; its instructions list them, not ## Context.
		spaceFiles, err := r.spaceSourceFiles(ctx, q, c.run)
		if err != nil {
			log.Warn("space sources", "err", err)
			r.failChat(ctx, c, "Could not load the space's sources.")
			return
		}
		for k, v := range spaceFiles {
			files[k] = v
		}
	}
	for i, f := range ctxFiles {
		paths[i] = f.Path
		files[f.Path] = f.Body
	}
	session := ""
	if c.run.HarnessSessionID != nil {
		session = *c.run.HarnessSessionID
	}
	var inputImages []harness.InlineImage
	var inputPaths []string
	if c.run.Purpose == runs.PurposeWorkflow {
		var imgFiles map[string][]byte
		var failure string
		imgFiles, inputPaths, inputImages, failure = r.workflowTurnImages(ctx, q, c)
		if failure != "" {
			_ = q.FinishTurn(ctx, store.FinishTurnParams{ID: turn.ID, Usage: []byte("{}")})
			r.end(ctx, c, "failed", failure, runs.VerbRunFailed)
			return
		}
		for k, v := range imgFiles {
			files[k] = v
		}
	}
	dir := childDir(c.run)
	wsDir := r.Backend.WorkspaceDir(wsID(c.run))
	if dir != "" {
		wsDir = path.Join(wsDir, dir)
	}
	cacheDir := ""
	if backend, ok := r.Backend.(CacheBackend); ok {
		cacheDir = backend.DependencyCacheDir()
	}
	section, skills, failMsg, err := agentsSection(ctx, q, c, paths)
	if err != nil {
		r.Log.Warn("agents section", "run", c.run.ID, "err", err)
		r.failChat(ctx, c, failMsg)
		return
	}
	// A chat's feature playbooks reach the harness as skills for this turn
	// only; the run's stored spec keeps the persona's own.
	turnSpec := c.spec
	if len(skills) > 0 {
		turnSpec.Skills = append(slices.Clone(c.spec.Skills), skills...)
	}
	if c.spec.Harness == agentdef.HarnessLocal {
		r.finishLocalTurn(ctx, q, c, turn, section, prompt, token, env, maxRuntime-used, turnClaimedAt, queueWaitMS)
		return
	}
	warmEligible := warmSessionEligible(r, c, h, turnSpec, handoff, turn)
	warmFP := ""
	if warmEligible {
		// Fingerprint before SessionInvocation adds per-turn token files so
		// identical consecutive turns reuse the parked harness process.
		warmFP = warmSessionFingerprint(turnSpec, dir, section, files, env)
	}
	sh, ok := h.(harness.SessionHarness)
	if !ok {
		r.end(ctx, c, "failed", "harness does not support bidirectional sessions", runs.VerbRunFailed)
		return
	}
	r.capturePreTurnCheckpoint(ctx, q, c, turn, wsDir)
	ws := harness.Workspace{
		DependencyCacheDir: cacheDir, Dir: wsDir, MCPURL: r.Cfg.MCPURL, Token: token, TokenEnv: tokenEnv, ContainerSandbox: r.Backend.Isolates(),
	}
	hTurn := harness.Turn{Spec: turnSpec, Prompt: prompt, SessionID: session, Images: inputPaths, InlineImages: inputImages}
	inv, err := sh.SessionInvocation(ws, hTurn)
	if err != nil {
		r.end(ctx, c, "failed", err.Error(), runs.VerbRunFailed)
		return
	}
	for k, v := range inv.Files {
		files[k] = v
	}
	placed, exclude := harness.InstructionFiles(c.spec.Harness, section)
	for k, v := range placed {
		files[k] = v
	}
	if len(exclude) > 0 {
		files[harness.SkillsExcludeFile] = append(files[harness.SkillsExcludeFile], []byte(strings.Join(exclude, "\n")+"\n")...)
	}
	for k, v := range inv.Env {
		env[k] = v
	}
	// Only secrets and the token are scrubbed from events, not every env
	// value (the ticket key is in env too).
	sensitive := sensitiveEnv(env)
	env["VESPER_RUN_ID"] = c.run.ID.String()
	env["VESPER_TICKET"] = c.ticket.Key
	if !runs.IsChatPurpose(c.run.Purpose) || allowedScope(c.spec, "repo:write") {
		// After sensitiveEnv: the person's name and email aren't secrets to
		// scrub from the transcript.
		ident, err := runCommitEnv(ctx, q, c)
		if err != nil {
			if runs.IsChatPurpose(c.run.Purpose) {
				r.failChat(ctx, c, "Could not load the chat's commit author.")
			} else {
				r.end(ctx, c, "failed", "Could not load the commit author: "+err.Error(), runs.VerbRunFailed)
			}
			return
		}
		maps.Copy(env, ident)
	}
	argv := append(append([]string{}, TurnWrapper...), inv.Argv...)

	// A coding chat's turn is reported as what changed since this commit,
	// remembered here rather than in a file the agent could edit.
	codeBase := ""
	var repositoryBases map[string]string
	if c.run.Purpose == "chat" && allowedScope(c.spec, "repo:write") {
		codeBase = r.workspaceBase(ctx, wsID(c.run))
		repositoryBases = r.chatRepositoryBases(ctx, c)
	}
	if environment == nil {
		environment = r.startTurnEnvironment(ctx, c, turn)
		defer environment.stop()
	}
	c.turnEnv = environment
	var networks []string
	if gateEnv, closeGate, gated := r.gateTurn(ctx, c, turn, environment); gated {
		defer closeGate()
		maps.Copy(env, gateEnv)
	} else {
		var failure string
		if networks, failure = environment.wait(env); failure != "" {
			if ctx.Err() != nil {
				return // shutting down: the turn re-runs on the next runner start
			}
			if runs.IsChatPurpose(c.run.Purpose) {
				r.failChat(ctx, c, failure)
				return
			}
			_ = q.FinishTurn(ctx, store.FinishTurnParams{ID: turn.ID, Usage: []byte("{}")})
			r.end(ctx, c, "failed", failure, runs.VerbRunFailed)
			return
		}
	}
	networks = append(networks, r.turnPlayground(ctx, c, env, sensitive)...)
	turnEnv := env
	if c.run.Purpose == "chat" && allowedScope(c.spec, "repo:write") {
		// Pushing waits for the person: the persona asks with request_push.
		turnEnv = withoutPushCredentials(env)
	}
	onSession := func(s string) {
		qctx, cancel := context.WithTimeout(ctx, controlTimeout)
		defer cancel()
		_ = r.q().SetRunSession(qctx, store.SetRunSessionParams{ID: c.run.ID, HarnessSessionID: &s})
	}

	var (
		proc            Process
		res             harness.Result
		raw             []byte
		code            int
		waitErr         error
		harnessStart    time.Time
		setupMS         int64
		usedWarmSession bool
		ranTurn         bool
		firstTextMS     atomic.Int64
	)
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
	onText := func(delta string) {
		if delta != "" {
			firstTextMS.CompareAndSwap(-1, time.Since(harnessStart).Milliseconds())
			c.streamer.Push(delta)
		}
	}

	var videos *videoSync
	stopVideos := func() {}
	if c.run.Purpose == "chat" {
		// A coding chat may render videos during the turn; their files are
		// copied while it works so the chat can follow along.
		videos, stopVideos = r.startVideoSync(ctx, c, sensitive)
	}
	reviewCache, stopReview := r.watchCodeReview(ctx, c, sensitive)
	stopSubagents := func() {}
	if agentdef.SubagentsOn(turnSpec) {
		stopSubagents = r.startSubagentWorker(ctx, c, ws, turnEnv, sensitive, networks, dir)
	}
	stopCodeGraph := r.startCodeGraphWorker(ctx, c, turnEnv, dir)
	c.prGateCache = newPRGateTier2Cache()
	stopPRGates := r.startPRGatesWorker(ctx, c, dir)

	if warmEligible {
		if reused := r.warmSessions.take(c.run.ID, warmFP); reused != nil {
			r.event(ctx, c.run.ID, "lifecycle", map[string]any{"state": "turn_started", "turn": turn.Seq, "trigger": turn.Trigger,
				"harness": c.spec.Harness, "resume": session != "", "warm_session": true, "instruction_bytes": len(section), "skills": len(turnSpec.Skills)})
			harnessStart = time.Now()
			setupMS = harnessStart.Sub(turnClaimedAt).Milliseconds()
			wRes, wRaw, wCode, sawActivity, wErr := r.runWarmTurn(ctx, c, reused, hTurn, maxRuntime-used, r.policyCheck(c), onSession, onText, true)
			if wErr != nil && !sawActivity {
				// Parked process exited between turns before handling this prompt; retry cold.
				reused.close()
			} else {
				proc = reused.proc
				res, raw, code, waitErr = wRes, wRaw, wCode, wErr
				usedWarmSession = true
				ranTurn = true
				if waitErr == nil && !res.IsError && !res.UsageLimited && reused.sess.Alive() {
					r.warmSessions.put(reused, r.Cfg.WarmSessionTTL)
				} else {
					reused.close()
				}
			}
		}
	}

	if !ranTurn {
		// instruction_bytes and skills feed get_run's efficiency summary: what each
		// harness had to read before its first tool call (LAZYAGENTS-257).
		r.event(ctx, c.run.ID, "lifecycle", map[string]any{"state": "turn_started", "turn": turn.Seq, "trigger": turn.Trigger,
			"harness": c.spec.Harness, "resume": session != "", "warm_session": false, "instruction_bytes": len(section), "skills": len(turnSpec.Skills)})
		startCtx := ctx
		var procCancel context.CancelFunc
		if warmEligible {
			// A parked warm process must outlive this turn's execute() context;
			// warmSession.close() owns cancelling procCancel on eviction or shutdown.
			startCtx, procCancel = context.WithCancel(context.WithoutCancel(ctx))
			defer func() {
				if procCancel != nil {
					procCancel()
				}
			}()
		}
		proc, err = r.Backend.Start(startCtx, wsID(c.run), ExecSpec{
			Name: fmt.Sprintf("vesper-turn-%s-%d", c.run.ID, turn.Seq), Argv: argv, Env: turnEnv, Dir: dir, Files: files, Networks: networks,
		})
		if err != nil {
			if procCancel != nil {
				procCancel()
			}
			stopPRGates()
			stopCodeGraph()
			stopSubagents()
			stopReview()
			stopVideos()
			_ = q.FinishTurn(ctx, store.FinishTurnParams{ID: turn.ID, Usage: []byte("{}")})
			r.end(ctx, c, "failed", "Couldn't start the harness: "+err.Error(), runs.VerbRunFailed)
			return
		}
		// The first turn delivers context files: each counts as one read (§6.5).
		if turn.Trigger == "start" || (runs.IsChatPurpose(c.run.Purpose) && turn.Seq == 1) {
			now := time.Now()
			if runs.IsChatPurpose(c.run.Purpose) {
				// Delivered context still counts as a read, but sits just before the turn so
				// it isn't cited as something the assistant looked up (see runs.ChatCitations).
				now = turn.StartedAt.Add(-time.Millisecond)
			}
			for _, f := range ctxFiles {
				if a, err := q.GetArtifact(ctx, store.GetArtifactParams{ID: f.ArtifactID, WorkspaceID: c.run.WorkspaceID, Viewer: pageview.From(ctx).UserID}); err == nil {
					if f.VersionID != nil {
						a.CurrentVersionID = f.VersionID
					}
					_ = artifacts.RecordRead(ctx, q, a, c.agent.ID, &c.run.ID, "", &now)
				}
			}
		}

		harnessStart = time.Now()
		setupMS = harnessStart.Sub(turnClaimedAt).Milliseconds()
		if psh, ok := h.(harness.PersistentSessionHarness); warmEligible && ok {
			// stderr is read from the start (see stderrTail), and the handshake is
			// supervised like a turn: stopping the chat, the runtime limit or
			// shutdown kills a harness that never finishes starting.
			stderr := drainStderr(proc)
			var initRaw bytes.Buffer
			openErrs := make(chan error, 1)
			stopOpen := r.supervise(ctx, c, proc, maxRuntime-used, openErrs, nil)
			sess, openErr := psh.OpenSession(ctx, proc.Stdin(), proc.Stdout(), ws, hTurn, harness.SessionCallbacks{
				OnSession: onSession,
				OnRaw: func(line []byte) {
					if initRaw.Len() < 1<<20 {
						initRaw.Write(line)
						initRaw.WriteByte('\n')
					}
				},
			})
			_, _ = stopOpen()
			if openErr != nil {
				_ = proc.Kill()
				if procCancel != nil {
					procCancel()
				}
				_, _ = io.Copy(io.Discard, proc.Stdout())
				code, _ = proc.Wait()
				stderr.wait(2 * time.Second)
				if code == 0 {
					code = 1
				}
				waitErr = openErr
				stderrBytes := stderr.take()
				raw = append(initRaw.Bytes(), stderrBytes...)
				res.Error = harnessStartFailure(c.spec.Harness, stderrBytes, sensitive)
				if ctx.Err() == nil {
					r.Log.Warn("harness session did not start", "run", c.run.ID, "harness", c.spec.Harness,
						"exit_code", code, "err", openErr, "stderr", redact(tailString(stderrBytes, 4<<10), sensitive))
				}
			} else {
				warmWS := newWarmSession(c.run.ID, warmFP, proc, procCancel, sess, stderr, c.agent.ID, tok.ID, sensitive, r.revokeToken)
				procCancel = nil
				keepToken = true
				res, raw, code, _, waitErr = r.runWarmTurn(ctx, c, warmWS, hTurn, maxRuntime-used, r.policyCheck(c), onSession, onText, true)
				if waitErr == nil && !res.IsError && !res.UsageLimited && warmWS.sess.Alive() {
					r.warmSessions.put(warmWS, r.Cfg.WarmSessionTTL)
				} else {
					warmWS.close()
				}
			}
		} else {
			res, raw, code, waitErr = r.runSession(ctx, c, sh, proc, ws, hTurn, sensitive, maxRuntime-used, r.policyCheck(c), onSession, onText, true)
		}
	}
	// Flush any buffered deltas and emit the terminal done frame before post-turn
	// work and finishChatTurn commit chat.updated, so clients never receive a late
	// done frame after they already reconciled and cleared the finished turn.
	c.streamer.Close()
	stopPRGates()
	stopCodeGraph()
	stopSubagents()
	stopReview()
	harnessDur := time.Since(harnessStart)
	r.addTiming(c.run.ID, 0, harnessDur, 0)
	if runs.IsChatPurpose(c.run.Purpose) {
		totalMS := max(int64(0), time.Since(turn.StartedAt).Milliseconds())
		effort := c.spec.HarnessOptions["effort"]
		ftMS := firstTextMS.Load()
		r.Log.Info("chat_turn_timing",
			"run", c.run.ID,
			"turn", turn.Seq,
			"harness", c.spec.Harness,
			"model", c.spec.Model,
			"effort", effort,
			"resume", session != "",
			"warm_session", usedWarmSession,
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
			"effort":        effort,
			"resume":        session != "",
			"warm_session":  usedWarmSession,
			"queue_wait_ms": queueWaitMS,
			"setup_ms":      setupMS,
			"first_text_ms": ftMS,
			"harness_ms":    harnessDur.Milliseconds(),
			"total_ms":      totalMS,
		})
	}
	r.learnTestEnv(ctx, c, proc)
	if videos != nil {
		if ctx.Err() != nil {
			stopVideos() // shutting down: the turn re-runs and its jobs carry on
		} else {
			r.finishVideoSync(ctx, videos, stopVideos)
		}
	}
	// Some CLI failures only reach stderr, without a JSON error event.
	limitMsg := res.Error + " " + res.Final
	if code != 0 && !res.UsageLimited {
		for _, line := range strings.Split(string(raw), "\n") {
			if strings.HasPrefix(line, "[stderr] ") && harness.UsageLimit(line) {
				res.UsageLimited = true
				limitMsg = strings.TrimPrefix(line, "[stderr] ")
				break
			}
		}
	}
	if res.UsageLimited {
		r.markProviderLimited(ctx, c, limitMsg)
	}
	r.recordUsage(ctx, c, res.RateLimits)
	if code != 0 && res.Error == "" && (c.run.ParentRunID != nil || runs.IsChatPurpose(c.run.Purpose)) {
		// A session the CLI can't resume is reported on stderr only.
		for _, line := range strings.Split(string(raw), "\n") {
			if strings.HasPrefix(line, "[stderr] ") && sessionGone.MatchString(line) {
				res.Error = strings.TrimPrefix(line, "[stderr] ")
				break
			}
		}
	}
	logKey := r.saveLog(ctx, c.run.ID, turn.Seq, raw)
	if runs.IsChatPurpose(c.run.Purpose) {
		if ctx.Err() == nil {
			if session != "" && (code != 0 || res.IsError) && sessionGone.MatchString(res.Error) && r.restartChatSegment(ctx, c, turn, code, logKey) {
				return
			}
			var images chatImages
			if !agentdef.CapsOf(c.spec.Harness).ChatInlineImageGen && waitErr == nil && code == 0 && !res.IsError && !res.UsageLimited {
				images = r.runChatImageJobs(ctx, c, turn, token)
			}
			if ctx.Err() != nil {
				return // shutting down: the turn re-runs on the next runner start
			}
			changes := r.chatRepositoryCodeChanges(ctx, c, repositoryBases, codeBase, sensitive, res, code, waitErr)
			var stagedPushes []store.PushRequest
			if allowedScope(c.spec, "repo:write") {
				if n, rerr := consecutivePRGateRemediations(ctx, q, c.run.ID, turn.Seq); rerr != nil {
					log.Warn("count pr gate remediations", "err", rerr)
				} else {
					c.remediationAttempt = n
				}
				r.saveCodeReviews(ctx, c, sensitive, false, reviewCache)
				stagedPushes = r.stagePushRequests(ctx, c)
			}
			r.finishChatTurn(ctx, c, turn, res, code, waitErr, logKey, chatTurnCode{changes: changes, repositoryBranches: r.chatRepositoryBranches(ctx, c), stagedPushes: stagedPushes}, images)
		}
		return
	}
	if ctx.Err() != nil {
		// Shutting down killed the harness: leave the turn claimed so the next
		// runner's Recover re-runs it. Finishing it here would strand the run.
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
		_, usageErr := q.AddRunUsage(ctx, store.AddRunUsageParams{ID: c.run.ID, ToolCalls: int32(res.Usage.ToolCalls),
			InputTokens: res.Usage.InputTokens, OutputTokens: res.Usage.OutputTokens, CostUsdMicros: int64(res.Usage.CostUSD * 1e6), CostSource: srcp})
		if usageErr != nil {
			log.Error("record usage", "err", usageErr)
		}
	}
	r.event(ctx, c.run.ID, "lifecycle", map[string]any{"state": "turn_ended", "turn": turn.Seq, "exit_code": code})
	if ctx.Err() != nil {
		return // shut down after the turn finished: Recover's resumeStranded continues the run
	}
	if c.run.Purpose == runs.PurposeWorkflow && c.spec.HarnessOptions[agentdef.OptionImageGeneration] == "true" {
		if failure := r.finishWorkflowImageStep(ctx, c, res, code, waitErr, sensitive); failure != "" {
			r.end(ctx, c, "failed", failure, runs.VerbRunFailed)
			return
		}
	}
	r.afterTurn(ctx, c.run.ID, res, limitMsg, code, waitErr)
}
