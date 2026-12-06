package runner

import (
	"bufio"
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"regexp"
	"sync"
	"sync/atomic"
	"time"

	"github.com/google/uuid"
	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/harness"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

// contextWriteEvery bounds how often a streaming turn writes runs.context_tokens.
const contextWriteEvery = 15 * time.Second

type contextWriter struct {
	mu      sync.Mutex
	write   func(int64)
	last    int64
	written time.Time
}

func (w *contextWriter) observe(n int64) {
	if n <= 0 {
		return
	}
	w.mu.Lock()
	due := n != w.last && (w.written.IsZero() || time.Since(w.written) >= contextWriteEvery)
	if due {
		w.last, w.written = n, time.Now()
	}
	w.mu.Unlock()
	if due {
		w.write(n)
	}
}

// runSession drives a turn over its bidirectional stdio SessionHarness
// protocol, enforcing CheckTool in-process, streaming redacted events and
// mid-turn ContextTokens updates, supervising pause/cancel/runtime limits, and
// draining stderr/stdout cleanly on exit.
func (r *Runner) runSession(ctx context.Context, c runCtx, sh harness.SessionHarness, proc Process, ws harness.Workspace, turn harness.Turn, env map[string]string, remaining time.Duration, check harness.PolicyFunc, onSession func(string), onTextDelta func(string), recordContext bool) (harness.Result, []byte, int, error) {
	writeContext := func(wctx context.Context, n int64) {
		qctx, cancel := context.WithTimeout(wctx, controlTimeout)
		defer cancel()
		if err := r.q().SetRunContextTokens(qctx, store.SetRunContextTokensParams{ID: c.run.ID, ContextTokens: n}); err != nil {
			r.Log.Warn("record context tokens", "run", c.run.ID, "err", err)
		}
	}

	readCtx, cancelReads := context.WithCancel(ctx)
	defer cancelReads()
	toolCtx, cancelTools := context.WithCancel(readCtx)
	defer cancelTools()
	var raw bytes.Buffer
	var rawMu sync.Mutex
	appendRaw := func(prefix string, b []byte) {
		rawMu.Lock()
		defer rawMu.Unlock()
		if raw.Len() < 64<<20 {
			raw.WriteString(prefix)
			raw.Write(b)
			raw.WriteByte('\n')
		}
	}
	var ctrl atomic.Pointer[harness.SessionControl]
	cw := &contextWriter{write: func(n int64) { writeContext(readCtx, n) }}
	var sessMu sync.Mutex
	var sessRes harness.Result
	var opening openingLine
	streamErrors := make(chan error, 3)
	var readers sync.WaitGroup
	readers.Add(2)
	go func() {
		defer readers.Done()
		sc := bufio.NewScanner(proc.Stderr())
		sc.Buffer(make([]byte, 64<<10), 4<<20)
		for sc.Scan() {
			appendRaw("[stderr] ", sc.Bytes())
		}
		if err := sc.Err(); err != nil {
			streamErrors <- streamError("stderr", err)
			_, _ = io.Copy(io.Discard, proc.Stderr())
		}
	}()
	go func() {
		defer readers.Done()
		ch := make(chan pendingRunEvent, runEventBatchMaxEvents*2)
		var flusher sync.WaitGroup
		flusher.Add(1)
		go func() {
			defer flusher.Done()
			r.flushRunEvents(readCtx, c.run.ID, ch)
		}()
		defer func() {
			close(ch)
			flusher.Wait()
		}()
		res, err := sh.RunSession(readCtx, proc.Stdin(), proc.Stdout(), ws, turn, harness.SessionCallbacks{
			OnRaw: func(line []byte) {
				appendRaw("", line)
			},
			OnEvent: harness.TrackPlans(func(e harness.Event) {
				payload, b := redactPayload(e.Payload, env)
				opening.see(e.Type, payload)
				c.skillReads.observe(e.Type, payload)
				if e.Type == "tool_call" || e.Type == "tool_use" {
					c.streamer.Reset()
				}
				r.publishRunEvent(c, e.Type, b)
				select {
				case ch <- pendingRunEvent{typ: e.Type, payload: b}:
				case <-readCtx.Done():
				}
			}),
			OnTextDelta: func(delta string) {
				if onTextDelta != nil {
					onTextDelta(delta)
				}
			},
			OnSession: func(s string) {
				if onSession != nil {
					onSession(s)
				}
			},
			OnContextTokens: func(n int64) {
				if recordContext {
					cw.observe(n)
				}
			},
			OnControl: func(sc harness.SessionControl) {
				if sc != nil {
					ctrl.Store(&sc)
				}
			},
			CheckTool: func(_ context.Context, tool string, input map[string]any) (bool, string) {
				if check == nil {
					return false, "Vesper tool policy unavailable"
				}
				return check(toolCtx, tool, input)
			},
		})
		sessMu.Lock()
		sessRes = res
		sessMu.Unlock()
		if err != nil {
			streamErrors <- streamError("stdout", err)
		}
		_, _ = io.Copy(io.Discard, proc.Stdout())
	}()

	stop := r.supervise(ctx, c, proc, remaining, streamErrors, func() harness.SessionControl {
		if p := ctrl.Load(); p != nil {
			return *p
		}
		return nil
	})
	code, err := proc.Wait()
	cancelTools()
	drainErr := drainProcess(proc, &readers, cancelReads)
	expired, readErr := stop()
	for len(streamErrors) > 0 {
		readErr = errors.Join(readErr, <-streamErrors)
	}
	if expired && !runs.IsChatPurpose(c.run.Purpose) {
		endCtx, cancel := context.WithTimeout(context.WithoutCancel(ctx), controlTimeout)
		r.end(endCtx, c, "cancelled", "Stopped: reached the "+c.spec.Budget.MaxRuntime+" runtime limit.", runs.VerbRunCancelled)
		cancel()
	}
	err = errors.Join(err, drainErr, readErr)
	sessMu.Lock()
	res := sessRes
	sessMu.Unlock()
	res.Opening = opening.line
	if recordContext {
		// At turn end, the final value. A turn that never reached a request
		// (a rejected resume, an early crash) keeps the last known size.
		if n := res.Usage.ContextTokens; n > 0 || !agentdef.CapsOf(c.spec.Harness).ReportsContextTokens {
			writeContext(context.WithoutCancel(ctx), n)
		}
	}
	return res, raw.Bytes(), code, err
}

// redactPayload returns an event payload with secrets scrubbed, and its JSON.
// Payloads rarely hold a secret, so the encoding is checked first and reused:
// each streamed event is marshalled once, not twice.
func redactPayload(p map[string]any, env map[string]string) (map[string]any, []byte) {
	b, _ := json.Marshal(p)
	if !containsSecret(b, env) {
		return p, b
	}
	var out map[string]any
	_ = json.Unmarshal([]byte(redact(string(b), env)), &out)
	b, _ = json.Marshal(out)
	return out, b
}

// containsSecret reports whether redact would change b.
func containsSecret(b []byte, env map[string]string) bool {
	for _, v := range env {
		if len(v) >= 6 && bytes.Contains(b, []byte(v)) {
			return true
		}
	}
	return false
}

func (r *Runner) saveLog(ctx context.Context, runID uuid.UUID, seq int32, raw []byte) *string {
	if r.Blobs == nil || len(raw) == 0 {
		return nil
	}
	key := fmt.Sprintf("runs/%s/turn-%03d.jsonl", runID, seq)
	if err := r.Blobs.Put(ctx, r.Cfg.LogBucket, key, bytes.NewReader(raw), int64(len(raw)), "application/x-ndjson"); err != nil {
		r.Log.Warn("save raw log", "run", runID, "err", err)
		return nil
	}
	return &key
}

// afterTurn decides what follows a turn (§6.4):
//   - completed, failed or cancelled: the workspace goes;
//   - waiting or paused: nothing until a person acts (that queues a turn);
//   - still running: the harness failed, or the agent stopped without
//     saying what's next. That gets one nudge, then a person.
func (r *Runner) afterTurn(ctx context.Context, runID uuid.UUID, res harness.Result, limitMsg string, code int, waitErr error) {
	c, err := r.load(ctx, runID)
	if err != nil {
		r.Log.Error("load run", "run", runID, "err", err)
		return
	}
	q := r.q()
	if !res.UsageLimited && c.run.HoldStartedAt != nil {
		if err := q.ClearRunHold(ctx, runID); err != nil {
			r.Log.Warn("clear run hold", "run", runID, "err", err)
		}
		c.run.HoldStartedAt, c.run.HoldAttempts = nil, 0
	}
	switch c.run.State {
	case "completed", "failed", "cancelled":
		if c.run.ParentRunID == nil && c.run.State == "completed" {
			r.cleanup(ctx, runID) // failed and cancelled runs keep their checkout
		}
		return
	case "waiting", "paused":
		_ = q.SetIdleTurns(ctx, store.SetIdleTurnsParams{ID: runID, IdleTurns: 0})
		return
	case "running":
	default:
		return
	}
	pending, err := q.HasPendingTurn(ctx, runID)
	if err != nil || pending {
		return // a person already resumed it (a reply arrived mid-turn)
	}
	if res.UsageLimited && len(c.spec.Fallbacks) > 0 {
		switched, err := r.fallback(ctx, c, res)
		if err != nil {
			r.end(ctx, c, "failed", "Could not switch to fallback: "+err.Error(), runs.VerbRunFailed)
			return
		}
		if switched {
			return
		}
	}
	if res.UsageLimited {
		r.hold(ctx, c, limitMsg)
		return
	}
	if (waitErr != nil || code != 0 || res.IsError) && r.retryFreshSession(ctx, c, res) {
		return
	}
	if waitErr != nil || code != 0 || res.IsError {
		msg := res.Error
		if msg == "" && waitErr != nil {
			msg = waitErr.Error()
		}
		if msg == "" {
			msg = fmt.Sprintf("the harness exited with code %d", code)
		}
		r.end(ctx, c, "failed", "Harness error: "+msg, runs.VerbRunFailed)
		return
	}
	// A researcher reports through its tool, so a clean exit is the end of it.
	if c.run.Purpose == runs.PurposeResearch {
		r.end(ctx, c, "completed", "Research finished.", runs.VerbRunCompleted)
		return
	}
	// So does a course's run; the course checks what arrived.
	if c.run.Purpose == runs.PurposeLearning {
		r.end(ctx, c, "completed", "Course step finished.", runs.VerbRunCompleted)
		return
	}
	// So does a workflow step; the engine checks that it did.
	if c.run.Purpose == runs.PurposeWorkflow {
		r.end(ctx, c, "completed", "Workflow step finished.", runs.VerbRunCompleted)
		return
	}
	// It ended its turn because update_step asked it to: continue in a fresh
	// session (takePlanStepRollover). That isn't an idle stop.
	if c.run.RolloverRequested {
		if _, err := q.StartTurn(ctx, store.StartTurnParams{RunID: runID, Trigger: "resume", InputMessage: PlanRolloverInput}); err != nil {
			r.Log.Error("rollover turn", "run", runID, "err", err)
		}
		return
	}
	if c.run.IdleTurns < 1 {
		err := pgx.BeginFunc(ctx, r.Pool, func(tx pgx.Tx) error {
			q := store.New(tx)
			if err := q.SetIdleTurns(ctx, store.SetIdleTurnsParams{ID: runID, IdleTurns: c.run.IdleTurns + 1}); err != nil {
				return err
			}
			_, err := q.StartTurn(ctx, store.StartTurnParams{RunID: runID, Trigger: "resume", InputMessage: func() string {
				if c.run.Purpose == "planning" {
					return "You stopped without submitting a draft. Finish this planning run with propose_tickets; do not use complete_run or claim_ticket."
				}
				return IdleNudge
			}()})
			return err
		})
		if err != nil {
			r.Log.Error("nudge", "run", runID, "err", err)
		}
		return
	}
	if c.run.Purpose == "planning" {
		r.end(ctx, c, "failed", "The planner stopped without submitting proposals. Start a new plan to retry.", runs.VerbRunFailed)
		return
	}
	if c.run.ParentRunID != nil {
		// Nobody to hand it to but the main agent, which gets told it didn't finish.
		r.end(ctx, c, "failed", "The sub agent stopped without calling complete_run. Last message: "+lastLines(res.Final, 8), runs.VerbRunFailed)
		return
	}
	// Second idle turn: hand it to a person; an @mention resumes it.
	reason := "The agent stopped without finishing. Reply with @" + c.agent.Handle + " to continue."
	err = pgx.BeginFunc(ctx, r.Pool, func(tx pgx.Tx) error {
		q := store.New(tx)
		wait := "human_reply"
		if _, err := q.SetRunState(ctx, store.SetRunStateParams{ID: runID, State: "waiting", WaitReason: &wait}); err != nil {
			return err
		}
		if err := q.SetIdleTurns(ctx, store.SetIdleTurnsParams{ID: runID, IdleTurns: 0}); err != nil {
			return err
		}
		if err := runnerRecord(ctx, q, c.run.WorkspaceID, c.ticket.ID, c.ticket.EpicID, r.system(), runs.VerbWaitingForHuman,
			map[string]any{"run_id": runID, "reason": reason, "last_message": lastLines(res.Final, 8)}, nil); err != nil {
			return err
		}
		return runs.RecomputeAgentStatus(ctx, q, c.agent.ID)
	})
	if err != nil {
		r.Log.Error("hand to person", "run", runID, "err", err)
	}
}

// sessionGone matches the CLIs' errors for a session id they can't resume.
var sessionGone = regexp.MustCompile(`(?i)no conversation found|no rollout found|session[^\n]{0,40}(not found|expired|invalid|unknown)|(cannot|could not|couldn't|unable to) (resume|find)[^\n]{0,40}(session|thread|conversation)|thread[^\n]{0,20}not found`)

// retryFreshSession handles a delegated run that continues an earlier run and
// whose first turn failed because the harness could not resume that run's
// session (expired, or lost with a volume): it forgets the session and starts
// the turn again fresh, once. The worktree still holds the earlier work.
// Detection is by error text, so an unrecognised message just fails the run.
func (r *Runner) retryFreshSession(ctx context.Context, c runCtx, res harness.Result) bool {
	var contract runs.Contract
	if c.run.ParentRunID == nil || json.Unmarshal(c.run.Contract, &contract) != nil || !contract.ResumeSession || !sessionGone.MatchString(res.Error) {
		return false
	}
	turns, err := r.q().ListTurns(ctx, c.run.ID)
	if err != nil || len(turns) != 1 {
		return false
	}
	contract.ResumeSession = false
	raw, _ := json.Marshal(contract)
	err = pgx.BeginFunc(ctx, r.Pool, func(tx pgx.Tx) error {
		q := store.New(tx)
		if err := q.SetRunSession(ctx, store.SetRunSessionParams{ID: c.run.ID, HarnessSessionID: nil}); err != nil {
			return err
		}
		if _, err := q.SetRunContract(ctx, store.SetRunContractParams{ID: c.run.ID, Contract: raw}); err != nil {
			return err
		}
		_, err := q.StartTurn(ctx, store.StartTurnParams{RunID: c.run.ID, Trigger: "resume", InputMessage: turns[0].InputMessage +
			"\n\n(Your earlier conversation could not be resumed, so this is a fresh session. Your earlier work is still in this worktree: check git log and git diff before you start.)"})
		return err
	})
	if err != nil {
		r.Log.Error("fresh session retry", "run", c.run.ID, "err", err)
		return false
	}
	r.event(ctx, c.run.ID, "lifecycle", map[string]any{"state": "session_reset", "reason": res.Error})
	return true
}

// checkSpec refuses specs the runner cannot execute, before any credential or
// workspace is touched.
func (r *Runner) checkSpec(spec agentdef.Resolved) error {
	if err := spec.Validate(); err != nil {
		return fmt.Errorf("Invalid run definition: %w", err)
	}
	return nil
}
