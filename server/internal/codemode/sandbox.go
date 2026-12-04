package codemode

import (
	"context"
	_ "embed"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"regexp"
	"runtime/debug"
	"slices"
	"strings"
	"sync"
	"time"
	"unicode/utf8"

	"github.com/fastschema/qjs"
	"github.com/tetratelabs/wazero/experimental"
)

//go:embed prelude.js
var prelude string

const (
	scriptFile = "run_script.js"
	// The wrapper's opening brace shares the script's first line, so errors
	// report the script's own line numbers.
	scriptPrefix = "await __vesper_run(async () => {"
	scriptSuffix = "\n})"
	// unreachableDir is the directory qjs mounts as the sandbox's root.
	// /dev/null is a file, so nothing can exist under it and every open
	// from the sandbox fails.
	unreachableDir = "/dev/null/vesper-run-script"
	// canary runs after a script that succeeded. Recursion deeper than the
	// interpreter's small C stack can corrupt it without raising anything;
	// a corrupted interpreter fails this.
	canary       = "(function () { let s = 0; for (let i = 1; i <= 10; i++) s += i; return s; })()"
	canaryResult = "55"
	crashMessage = "the sandbox crashed, most often from recursion deeper than about 250 calls; use a loop instead"
)

// importWord finds the import keyword. A script can't load modules, and
// QuickJS's built-in ones reach the host, so the word is refused anywhere
// in the source; code generation is off inside the sandbox, so a script
// can't assemble it at run time either.
var importWord = regexp.MustCompile(`(^|[^A-Za-z0-9_$])import($|[^A-Za-z0-9_$])`)

var lineRef = regexp.MustCompile(regexp.QuoteMeta(scriptFile) + `:(\d+):\d+`)

func checkSource(code string) error {
	if len(code) > maxCodeBytes {
		return fmt.Errorf("the script is %d KB, over the %d KB limit", len(code)>>10, maxCodeBytes>>10)
	}
	if importWord.MatchString(code) {
		return errors.New(`run_script can't import modules, so the word "import" isn't allowed anywhere in a script; write it as "im" + "port" if a query needs it`)
	}
	return nil
}

type outcome struct {
	value    string // the script's return value as JSON
	err      error  // the script's exception, a trap, or the context
	syntax   bool
	crashed  bool
	startErr error
}

type callResult struct {
	ID    int             `json:"id"`
	OK    bool            `json:"ok"`
	Value json.RawMessage `json:"value,omitempty"`
	Error string          `json:"error,omitempty"`
}

// session is one script's state. The interpreter calls the host functions
// on one goroutine; tool calls finish on others, and Run reads the state on
// its own, so everything below mu is guarded by it.
type session struct {
	ctx     context.Context
	req     Request
	limits  Limits
	start   time.Time
	allowed map[string]bool
	sem     chan struct{}
	results chan callResult

	mu        sync.Mutex
	calls     []Call
	finished  []bool
	logs      []string
	logBytes  int
	truncated bool
	limitHit  bool
	taint     []string
}

func newSession(ctx context.Context, req Request, limits Limits, start time.Time) *session {
	s := &session{
		ctx:     ctx,
		req:     req,
		limits:  limits,
		start:   start,
		allowed: make(map[string]bool, len(req.Tools)),
		sem:     make(chan struct{}, maxConcurrentCalls),
		results: make(chan callResult, limits.MaxToolCalls),
		calls:   []Call{},
		logs:    []string{},
	}
	for _, name := range req.Tools {
		s.allowed[name] = true
	}
	return s
}

func (s *session) execute(code string) (out outcome) {
	defer func() {
		// wazero traps (and the module closing when ctx ends) surface as
		// panics from qjs.
		if p := recover(); p != nil {
			out = outcome{err: fmt.Errorf("%v", p), crashed: true}
		}
	}()
	// qjs keeps one wazero config for the process, taken from the first
	// runtime it builds, so every runtime here must ask for the same
	// CloseOnContextDone.
	rt, err := qjs.New(qjs.Option{
		Context:            experimental.WithMemoryAllocator(s.ctx, cappedAllocator(wasmMemoryBytes)),
		CloseOnContextDone: true,
		MemoryLimit:        jsHeapBytes,
		CWD:                unreachableDir,
		Stdout:             io.Discard,
		Stderr:             io.Discard,
	})
	if err != nil {
		return outcome{startErr: fmt.Errorf("start sandbox: %w", err)}
	}
	defer closeRuntime(rt)

	c := rt.Context()
	c.SetFunc("__vesper_call", s.hostCall)
	c.SetFunc("__vesper_wait", s.hostWait)
	c.SetFunc("__vesper_log", s.hostLog)
	names, err := json.Marshal(append([]string{}, s.req.Tools...))
	if err != nil {
		return outcome{startErr: err}
	}
	c.Global().SetPropertyStr("__vesper_tools", c.NewString(string(names)))
	if _, err := c.Eval("prelude.js", qjs.Code(prelude)); err != nil {
		return outcome{startErr: fmt.Errorf("load prelude: %w", err)}
	}

	wrapped := scriptPrefix + code + scriptSuffix
	if _, err := c.Compile(scriptFile, qjs.Code(wrapped), qjs.FlagAsync()); err != nil {
		return outcome{err: err, syntax: true}
	}
	v, err := c.Eval(scriptFile, qjs.Code(wrapped), qjs.FlagAsync())
	if err != nil {
		return outcome{err: err}
	}
	value := v.String()
	if check, err := c.Eval("canary.js", qjs.Code(canary)); err != nil || check.String() != canaryResult {
		return outcome{err: errors.New("interpreter state corrupted"), crashed: true}
	}
	return outcome{value: value}
}

func closeRuntime(rt *qjs.Runtime) {
	// Close calls into the module, which panics once ctx has closed it.
	defer func() { _ = recover() }()
	rt.Close()
}

func (s *session) hostCall(this *qjs.This) (*qjs.Value, error) {
	args := this.Args()
	if len(args) != 2 {
		return nil, errors.New("__vesper_call takes a tool name and its arguments")
	}
	name, input := args[0].String(), args[1].String()

	s.mu.Lock()
	if !s.allowed[name] {
		s.mu.Unlock()
		return nil, fmt.Errorf("tools.%s isn't available in run_script, which can call only the read-only tools search_tools lists; call any other tool directly", name)
	}
	if len(s.calls) >= s.limits.MaxToolCalls {
		s.limitHit = true
		s.mu.Unlock()
		return nil, fmt.Errorf("a script may make at most %d tool calls", s.limits.MaxToolCalls)
	}
	id := len(s.calls)
	s.calls = append(s.calls, Call{Tool: name, StartedMs: s.sinceStart()})
	s.finished = append(s.finished, false)
	s.mu.Unlock()

	go s.invoke(id, name, json.RawMessage(input))
	return this.Context().NewInt64(int64(id)), nil
}

func (s *session) invoke(id int, name string, args json.RawMessage) {
	res := callResult{ID: id}
	select {
	case s.sem <- struct{}{}:
	case <-s.ctx.Done():
		res.Error = "the script ended before this call started"
		s.finish(id, name, res, time.Now())
		return
	}
	defer func() { <-s.sem }()

	began := time.Now()
	s.mu.Lock()
	s.calls[id].StartedMs = s.sinceStart()
	started := s.calls[id]
	s.mu.Unlock()
	s.observe(CallEvent{ID: id, Args: args, Call: started})

	out, err := s.safeInvoke(name, args)
	switch {
	case err != nil:
		res.Error = err.Error()
	case len(out) > maxToolResultBytes:
		res.Error = fmt.Sprintf("tools.%s returned %d KB, over the %d MB a script can take; narrow the call", name, len(out)>>10, maxToolResultBytes>>20)
	case len(out) == 0:
		res.OK, res.Value = true, json.RawMessage("null")
	case !json.Valid(out):
		res.Error = fmt.Sprintf("tools.%s returned invalid JSON", name)
	default:
		res.OK, res.Value = true, out
	}
	s.finish(id, name, res, began)
}

func (s *session) safeInvoke(name string, args json.RawMessage) (out json.RawMessage, err error) {
	defer func() {
		if p := recover(); p != nil {
			slog.Error("run_script tool panicked", "tool", name, "panic", p, "stack", string(debug.Stack()))
			err = fmt.Errorf("tools.%s failed unexpectedly", name)
		}
	}()
	return s.req.Invoke(s.ctx, name, args)
}

// finish records a call's outcome and hands it to the interpreter. results
// holds every call a script may make, so the send never blocks.
func (s *session) finish(id int, name string, res callResult, began time.Time) {
	s.mu.Lock()
	call := &s.calls[id]
	call.DurationMs = time.Since(began).Milliseconds()
	call.OK, call.Error = res.OK, res.Error
	s.finished[id] = true
	if res.OK && s.req.Untrusted != nil && s.req.Untrusted(name) && !slices.Contains(s.taint, name) {
		s.taint = append(s.taint, name)
	}
	done := *call
	s.mu.Unlock()
	s.observe(CallEvent{ID: id, Done: true, Call: done})
	s.results <- res
}

func (s *session) observe(e CallEvent) {
	if s.req.Observe != nil {
		s.req.Observe(e)
	}
}

// hostWait blocks until at least one tool call finishes, then returns every
// finished call's result.
func (s *session) hostWait(this *qjs.This) (*qjs.Value, error) {
	var batch []callResult
	select {
	case r := <-s.results:
		batch = append(batch, r)
	case <-s.ctx.Done():
		return nil, context.Cause(s.ctx)
	}
	for more := true; more; {
		select {
		case r := <-s.results:
			batch = append(batch, r)
		default:
			more = false
		}
	}
	raw, err := json.Marshal(batch)
	if err != nil {
		return nil, err
	}
	return this.Context().NewString(string(raw)), nil
}

func (s *session) hostLog(this *qjs.This) (*qjs.Value, error) {
	line := ""
	if args := this.Args(); len(args) > 0 {
		line = args[0].String()
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	room := maxLogBytes - s.logBytes
	if len(line) > room {
		line = truncateUTF8(line, room)
		s.truncated = true
	}
	if line != "" {
		s.logs = append(s.logs, line)
		s.logBytes += len(line)
	}
	return nil, nil
}

func (s *session) sinceStart() int64 { return time.Since(s.start).Milliseconds() }

func (s *session) result(out outcome, cause error) Result {
	s.mu.Lock()
	defer s.mu.Unlock()
	r := Result{
		Result:       json.RawMessage("null"),
		Logs:         append([]string{}, s.logs...),
		ToolCalls:    append([]Call{}, s.calls...),
		Tainted:      len(s.taint) > 0,
		TaintSources: append([]string(nil), s.taint...),
		Truncated:    s.truncated,
		DurationMs:   s.sinceStart(),
	}
	for i, done := range s.finished {
		if !done {
			r.ToolCalls[i].DurationMs = r.DurationMs - r.ToolCalls[i].StartedMs
			r.ToolCalls[i].Error = "still running when the script ended"
		}
	}
	if out.value != "" {
		if len(out.value) > maxResultBytes {
			cut, _ := json.Marshal(truncateUTF8(out.value, maxResultBytes))
			r.Result, r.Truncated = cut, true
			r.Error = fmt.Sprintf("the result was %d KB, over the %d KB limit, so this is its start as a string; return only the fields you need", len(out.value)>>10, maxResultBytes>>10)
		} else {
			r.Result = json.RawMessage(out.value)
		}
	}

	switch {
	// A script that finished as the deadline passed keeps its result.
	case errors.Is(cause, errScriptTimeout) && out.err != nil:
		r.Status, r.Error = StatusTimeout, fmt.Sprintf("the script ran longer than %s", s.limits.Timeout)
	case out.syntax:
		r.Status, r.Error = StatusSyntaxError, describe(out.err)
	case s.limitHit:
		r.Status, r.Error = StatusLimitExceeded, fmt.Sprintf("the script tried to make more than %d tool calls", s.limits.MaxToolCalls)
	case out.crashed || (out.err != nil && strings.Contains(out.err.Error(), "invalid opcode")):
		r.Status, r.Error = StatusRuntimeError, crashMessage
	case out.err != nil && strings.Contains(out.err.Error(), "out of memory"):
		r.Status, r.Error = StatusLimitExceeded, fmt.Sprintf("the script used more than its %d MB of memory", jsHeapBytes>>20)
	case out.err != nil:
		r.Status, r.Error = StatusRuntimeError, describe(out.err)
	default:
		r.Status = StatusOK
	}
	return r
}

// describe turns a QuickJS exception into its message and the script line it
// was thrown from.
func describe(err error) string {
	text := err.Error()
	msg, _, _ := strings.Cut(text, "\n")
	if m := lineRef.FindStringSubmatch(text); m != nil {
		return fmt.Sprintf("%s (line %s)", msg, m[1])
	}
	return msg
}

func truncateUTF8(s string, n int) string {
	if n <= 0 {
		return ""
	}
	if len(s) <= n {
		return s
	}
	for n > 0 && !utf8.RuneStart(s[n]) {
		n--
	}
	return s[:n]
}

// cappedMemory backs the interpreter's linear memory and refuses to grow
// past max, so a script runs out of memory inside the sandbox instead of
// taking it from the server.
type cappedMemory struct {
	buf []byte
	max uint64
}

func cappedAllocator(limit uint64) experimental.MemoryAllocator {
	return experimental.MemoryAllocatorFunc(func(capacity, max uint64) experimental.LinearMemory {
		limit := min(limit, max)
		return &cappedMemory{buf: make([]byte, 0, min(capacity, limit)), max: limit}
	})
}

func (m *cappedMemory) Reallocate(size uint64) []byte {
	if size > m.max {
		return nil
	}
	if size <= uint64(cap(m.buf)) {
		m.buf = m.buf[:size]
		return m.buf
	}
	grown := make([]byte, size, min(m.max, size+size/2))
	copy(grown, m.buf)
	m.buf = grown
	return m.buf
}

func (m *cappedMemory) Free() { m.buf = nil }
