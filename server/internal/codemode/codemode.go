// Package codemode runs a short JavaScript program that calls Vesper tools,
// so an agent can fan out reads, join and filter the results, and return only
// what it needs instead of pulling every tool result into its context.
//
// Each Run gets a fresh QuickJS interpreter compiled to WebAssembly and run by
// wazero: its memory is capped, it has no filesystem, clock, network, module
// loader or code generation, and it reaches the host only through the tools it
// is given. Tool calls run in parallel on the Go side; the sandbox sees their
// results as settled promises.
package codemode

import (
	"context"
	"encoding/json"
	"errors"
	"time"
)

// Status is how a script ended.
type Status string

const (
	StatusOK            Status = "ok"
	StatusRuntimeError  Status = "runtime_error"
	StatusSyntaxError   Status = "syntax_error"
	StatusTimeout       Status = "timeout"
	StatusLimitExceeded Status = "limit_exceeded"
)

// Limits bound one script. Zero fields take the defaults; larger ones are
// clamped to the maximums.
type Limits struct {
	Timeout      time.Duration
	MaxToolCalls int
}

const (
	DefaultTimeout      = 15 * time.Second
	MaxTimeout          = 60 * time.Second
	DefaultMaxToolCalls = 25
	MaxMaxToolCalls     = 50
	// MaxConcurrentCalls is how many of a script's tool calls run at once;
	// the rest wait their turn.
	MaxConcurrentCalls = 8

	maxCodeBytes       = 64 << 10
	maxResultBytes     = 16 << 10
	maxLogBytes        = 4 << 10
	maxToolResultBytes = 4 << 20
	jsHeapBytes        = 32 << 20
	// wasmMemoryBytes caps the interpreter's whole linear memory. QuickJS's
	// own heap limit misses some string allocations, so this is the bound
	// that holds.
	wasmMemoryBytes = 64 << 20
)

// Normalized is l as Run applies it: defaults filled in, maximums enforced.
func (l Limits) Normalized() Limits {
	if l.Timeout <= 0 {
		l.Timeout = DefaultTimeout
	}
	l.Timeout = min(l.Timeout, MaxTimeout)
	if l.MaxToolCalls <= 0 {
		l.MaxToolCalls = DefaultMaxToolCalls
	}
	l.MaxToolCalls = min(l.MaxToolCalls, MaxMaxToolCalls)
	return l
}

// Invoker runs one tool call for the script. It is called on its own
// goroutine, at most a few at a time, and must honour ctx.
type Invoker func(ctx context.Context, tool string, args json.RawMessage) (json.RawMessage, error)

// Request is one script and what it may call.
type Request struct {
	Code string
	// Tools are the names bound on the script's `tools` object; a call to
	// any other name is refused without reaching Invoke.
	Tools []string
	// Untrusted reports tools whose results carry outside content (mail, web
	// pages, PR threads). A script that read one is marked tainted.
	Untrusted func(tool string) bool
	Invoke    Invoker
	// Observe, when set, hears each tool call start and finish, from the
	// goroutines that run them, so it may be called concurrently.
	Observe func(CallEvent)
	Limits  Limits
}

// CallEvent is a tool call starting (Done false, with its arguments) or
// finishing. ID is its index in Result.ToolCalls.
type CallEvent struct {
	ID   int
	Done bool
	Args json.RawMessage
	Call
}

// Call is one tool call a script made.
type Call struct {
	Tool string `json:"tool"`
	// StartedMs is when the call started, from the start of the script.
	StartedMs  int64  `json:"started_ms"`
	DurationMs int64  `json:"duration_ms"`
	OK         bool   `json:"ok"`
	Error      string `json:"error,omitempty"`
}

// Result is what a script produced. It is the run_script tool's output.
type Result struct {
	Status Status `json:"status"`
	// Result is the script's return value as JSON. When it is larger than
	// 16 KB it is replaced by a JSON string of its first 16 KB and
	// Truncated is set.
	Result       json.RawMessage `json:"result"`
	Logs         []string        `json:"logs"`
	ToolCalls    []Call          `json:"tool_calls"`
	Tainted      bool            `json:"tainted"`
	TaintSources []string        `json:"taint_sources,omitempty"`
	Truncated    bool            `json:"truncated"`
	DurationMs   int64           `json:"duration_ms"`
	Error        string          `json:"error,omitempty"`
}

var errScriptTimeout = errors.New("script timed out")

// Run executes req.Code. A script that fails (bad syntax, an exception, a
// limit, the timeout) is reported in the Result; Run returns an error only
// when ctx is cancelled or the sandbox can't start.
func Run(ctx context.Context, req Request) (Result, error) {
	limits := req.Limits.Normalized()
	start := time.Now()
	if err := checkSource(req.Code); err != nil {
		return Result{Status: StatusSyntaxError, Result: json.RawMessage("null"), Logs: []string{}, ToolCalls: []Call{}, Error: err.Error()}, nil
	}

	runCtx, cancel := context.WithTimeoutCause(ctx, limits.Timeout, errScriptTimeout)
	defer cancel()
	s := newSession(runCtx, req, limits, start)

	done := make(chan outcome, 1)
	go func() { done <- s.execute(req.Code) }()
	var out outcome
	select {
	case out = <-done:
	case <-runCtx.Done():
		// Everything that waits in the sandbox honours runCtx, so this only
		// guards against a hang this package didn't foresee.
		select {
		case out = <-done:
		case <-time.After(time.Second):
			out = outcome{err: runCtx.Err()}
		}
	}
	if out.err != nil && ctx.Err() != nil && !errors.Is(context.Cause(runCtx), errScriptTimeout) {
		return Result{}, ctx.Err()
	}
	if out.startErr != nil {
		return Result{}, out.startErr
	}
	return s.result(out, context.Cause(runCtx)), nil
}
