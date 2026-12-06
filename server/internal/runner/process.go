package runner

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"io"
	"sync"
	"time"

	"github.com/jackc/pgx/v5"
	"github.com/liamphmurphy/vesper/server/internal/harness"
	"github.com/liamphmurphy/vesper/server/internal/runs"
	"github.com/liamphmurphy/vesper/server/internal/store"
)

const (
	controlTimeout = 3 * time.Second
	drainTimeout   = 2 * time.Second
)

// captureWriter bounds retained output without ever stopping pipe consumption.
type captureWriter struct{ bytes.Buffer }

func (w *captureWriter) Write(p []byte) (int, error) {
	n := len(p)
	if left := (1 << 20) - w.Len(); left > 0 {
		_, _ = w.Buffer.Write(p[:min(left, n)])
	}
	return n, nil
}

// drainProcess allows trailing output to arrive after exit, but closes streams
// if a detached child or a lost attach connection keeps them open.
func drainProcess(proc Process, readers *sync.WaitGroup, cancelReads context.CancelFunc) error {
	done := make(chan struct{})
	go func() { readers.Wait(); close(done) }()
	timer := time.NewTimer(drainTimeout)
	defer timer.Stop()
	var err error
	select {
	case <-done:
	case <-timer.C:
		err = errors.New("process output did not close after exit")
		if cancelReads != nil {
			cancelReads()
		}
		_ = proc.Kill()
		if c, ok := proc.(io.Closer); ok {
			_ = c.Close()
		}
		<-done
	}
	if c, ok := proc.(io.Closer); ok {
		_ = c.Close()
	}
	return err
}

// lineEmitWriter tees written bytes into w while emitting each completed line
// (delimited by \n or \r, capped at maxLineBytes) to onLine under mu.
type lineEmitWriter struct {
	w      io.Writer
	mu     *sync.Mutex
	onLine func(string)
	buf    []byte
}

const maxStreamLineBytes = 4096

func (lw *lineEmitWriter) Write(p []byte) (int, error) {
	n, err := lw.w.Write(p)
	if lw.onLine == nil {
		return n, err
	}
	for _, b := range p {
		if b == '\n' || b == '\r' {
			if len(lw.buf) > 0 {
				line := string(lw.buf)
				lw.buf = lw.buf[:0]
				lw.mu.Lock()
				lw.onLine(line)
				lw.mu.Unlock()
			}
			continue
		}
		lw.buf = append(lw.buf, b)
		if len(lw.buf) >= maxStreamLineBytes {
			line := string(lw.buf)
			lw.buf = lw.buf[:0]
			lw.mu.Lock()
			lw.onLine(line)
			lw.mu.Unlock()
		}
	}
	return n, err
}

func (lw *lineEmitWriter) Flush() {
	if lw.onLine == nil || len(lw.buf) == 0 {
		return
	}
	line := string(lw.buf)
	lw.buf = lw.buf[:0]
	lw.mu.Lock()
	lw.onLine(line)
	lw.mu.Unlock()
}

func captureProcess(ctx context.Context, proc Process) (string, int, error) {
	return captureProcessStreaming(ctx, proc, nil)
}

func captureProcessStreaming(ctx context.Context, proc Process, onLine func(string)) (string, int, error) {
	done := make(chan struct{})
	stopped := make(chan struct{})
	go func() {
		defer close(stopped)
		select {
		case <-ctx.Done():
			_ = proc.Kill()
		case <-done:
		}
	}()
	var out [2]captureWriter
	var readErr [2]error
	var emitMu sync.Mutex
	writers := [2]lineEmitWriter{
		{w: &out[0], mu: &emitMu, onLine: onLine},
		{w: &out[1], mu: &emitMu, onLine: onLine},
	}
	var readers sync.WaitGroup
	for i, rd := range []io.Reader{proc.Stdout(), proc.Stderr()} {
		readers.Add(1)
		go func() {
			defer readers.Done()
			_, readErr[i] = io.Copy(&writers[i], rd)
		}()
	}
	code, err := proc.Wait()
	drainErr := drainProcess(proc, &readers, nil)
	writers[0].Flush()
	writers[1].Flush()
	close(done)
	<-stopped
	return out[0].String() + out[1].String(), code, errors.Join(err, drainErr, readErr[0], readErr[1])
}

// externalSteerGrace is how long supervise waits for hook- or MCP-based
// mid-turn steer delivery (e.g. Antigravity PreInvocation/PostInvocation/Stop
// hooks or Vesper MCP tool-result piggyback) to claim a pending steer before
// falling back to a clean interrupt-and-resume so silent/stuck turns never stall.
const externalSteerGrace = 3 * time.Second

type pendingSteer struct {
	steer              store.ChatSteer
	fallbackIfDeferred bool
}

// supervise polls state separately from timers: database backpressure must
// never prevent the runtime deadline or runner shutdown from killing a process.
// The returned function joins both goroutines and reports runtime expiry.
func (r *Runner) supervise(ctx context.Context, c runCtx, proc Process, runtime time.Duration, streamErrors <-chan error, control func() harness.SessionControl) func() (bool, error) {
	ctx, cancel := context.WithCancel(ctx)
	states := make(chan string, 1)
	steers := make(chan pendingSteer, 1)
	var workers sync.WaitGroup
	workers.Add(2)
	go func() {
		defer workers.Done()
		interval := time.Second
		if runs.IsChatPurpose(c.run.Purpose) {
			interval = 300 * time.Millisecond
		}
		t := time.NewTicker(interval)
		defer t.Stop()
		for {
			select {
			case <-ctx.Done():
				return
			case <-t.C:
				if r.Pool == nil {
					continue
				}
				qctx, stop := context.WithTimeout(ctx, controlTimeout)
				run, err := r.q().GetRun(qctx, store.GetRunParams{ID: c.run.ID, WorkspaceID: c.run.WorkspaceID})
				stop()
				if err != nil {
					continue
				}
				select {
				case states <- run.State:
				case <-ctx.Done():
					return
				}
				if runs.IsChatPurpose(c.run.Purpose) && run.State == "running" && control != nil {
					if ctrl := control(); ctrl != nil {
						ext, isExt := ctrl.(harness.ExternalSteerControl)
						external := isExt && ext.ExternalSteerDelivery()
						claim := !external
						if external {
							sctx, sstop := context.WithTimeout(ctx, controlTimeout)
							var stale bool
							qerr := r.Pool.QueryRow(sctx, `
								SELECT EXISTS(
									SELECT 1 FROM chat_steers
									WHERE run_id = $1 AND state = 'pending'
									  AND created_at <= now() - ($2 * interval '1 millisecond')
								)`, c.run.ID, externalSteerGrace.Milliseconds()).Scan(&stale)
							sstop()
							claim = qerr == nil && stale
						}
						if claim {
							sctx, sstop := context.WithTimeout(ctx, controlTimeout)
							steer, serr := r.q().ClaimNextChatSteer(sctx, c.run.ID)
							sstop()
							if serr == nil {
								select {
								case steers <- pendingSteer{steer: steer, fallbackIfDeferred: external}:
								case <-ctx.Done():
									return
								}
							}
						}
					}
				}
			}
		}
	}()
	done := make(chan struct{})
	var expired bool
	var streamErr error
	go func() {
		defer workers.Done()
		defer cancel()
		var deadline <-chan time.Time
		if runtime > 0 {
			timer := time.NewTimer(runtime)
			defer timer.Stop()
			deadline = timer.C
		}
		var grace <-chan time.Time
		var graceTimer *time.Timer
		defer func() {
			if graceTimer != nil {
				graceTimer.Stop()
			}
		}()
		for {
			select {
			case <-done:
				return
			case <-ctx.Done():
				_ = proc.Kill()
				return
			case streamErr = <-streamErrors:
				_ = proc.Kill()
				return
			case <-deadline:
				expired = true
				_ = proc.Kill()
				return
			case <-grace:
				_ = proc.Kill()
				return
			case item := <-steers:
				if r.deliverChatSteer(ctx, c, item.steer, control, item.fallbackIfDeferred) {
					_ = proc.Kill()
					return
				}
			case state := <-states:
				switch {
				case state == "failed" || state == "cancelled" || (state == "paused" && runs.IsChatPurpose(c.run.Purpose)):
					_ = proc.Kill()
					return
				case state == "paused" && graceTimer == nil:
					var interrupted bool
					if control != nil {
						if ctrl := control(); ctrl != nil {
							_ = ctrl.Interrupt()
							interrupted = true
						}
					}
					if !interrupted {
						_ = proc.Interrupt()
					}
					graceTimer = time.NewTimer(max(r.Cfg.Grace, time.Millisecond))
					grace = graceTimer.C
				}
			}
		}
	}()
	return func() (bool, error) {
		close(done)
		workers.Wait()
		return expired, streamErr
	}
}

// deliverChatSteer injects a claimed mid-turn steer into the live harness
// session, falling back to an interrupt/next-turn handoff if the session cannot
// accept steering input. It reports whether the process should be killed to
// complete an interrupt fallback.
func (r *Runner) deliverChatSteer(ctx context.Context, c runCtx, steer store.ChatSteer, control func() harness.SessionControl, fallbackIfDeferred bool) bool {
	var ctrl harness.SessionControl
	if control != nil {
		ctrl = control()
	}
	if ctrl == nil {
		return r.fallbackChatSteer(ctx, c, steer)
	}
	delivered := runs.FormatSteerDelivery(steer)
	if err := ctrl.Steer(delivered); err == nil {
		payload := map[string]any{
			"state":    "chat_steered",
			"steer_id": steer.ID,
			"body":     steer.Body,
		}
		if steer.FilePath != nil && *steer.FilePath != "" {
			payload["file_path"] = *steer.FilePath
		}
		if steer.LineNumber != nil {
			payload["line_number"] = *steer.LineNumber
		}
		r.event(context.WithoutCancel(ctx), c.run.ID, "lifecycle", payload)
		return false
	} else if errors.Is(err, harness.ErrSteerDeferred) {
		if fallbackIfDeferred {
			return r.fallbackChatSteer(ctx, c, steer)
		}
		fctx, cancel := context.WithTimeout(context.WithoutCancel(ctx), 5*time.Second)
		defer cancel()
		_ = r.q().MarkChatSteerState(fctx, store.MarkChatSteerStateParams{ID: steer.ID, State: "pending"})
		return false
	} else if errors.Is(err, harness.ErrSteerUnsupported) {
		return r.fallbackChatSteer(ctx, c, steer)
	} else {
		r.Log.Warn("steer chat session", "run", c.run.ID, "steer", steer.ID, "err", err)
		return r.fallbackChatSteer(ctx, c, steer)
	}
}

func (r *Runner) fallbackChatSteer(ctx context.Context, c runCtx, steer store.ChatSteer) bool {
	fctx, cancel := context.WithTimeout(context.WithoutCancel(ctx), 5*time.Second)
	defer cancel()
	var killProc bool
	err := pgx.BeginFunc(fctx, r.Pool, func(tx pgx.Tx) error {
		var ferr error
		killProc, ferr = runs.FallbackChatSteerToInterrupt(fctx, store.New(tx), steer.SessionID, steer.RunID, steer.ID, steer.MessageID, 0)
		return ferr
	})
	if err != nil {
		r.Log.Warn("fallback chat steer", "run", c.run.ID, "steer", steer.ID, "err", err)
		_ = r.q().MarkChatSteerState(fctx, store.MarkChatSteerStateParams{ID: steer.ID, State: "pending"})
		return false
	}
	return killProc
}

func streamError(stream string, err error) error { return fmt.Errorf("harness %s: %w", stream, err) }
