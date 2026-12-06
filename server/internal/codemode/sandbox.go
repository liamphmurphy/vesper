package codemode

import (
	"bufio"
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"os"
	"os/exec"
	"path/filepath"
	"runtime/debug"
	"slices"
	"strings"
	"sync"
	"time"
	"unicode/utf8"
)

const (
	// oomExitCode matches rust/vesper-sandbox/src/allocator.rs::OOM_EXIT_CODE.
	oomExitCode  = 42
	crashMessage = "the sandbox stopped after recursion deeper than about 250 calls; use a loop instead"
)

var (
	sandboxBuildMu  sync.Mutex
	sandboxBuiltBin string
)

// ResolveBin locates the vesper-sandbox sidecar binary:
//  1. VESPER_SANDBOX_BIN environment override
//  2. Beside the running executable (Vesper.app/Contents/Resources/bin)
//  3. Checkout staged/build directories walking up from cwd
//  4. PATH
//  5. Auto-build once with cargo if a rust/Cargo.toml checkout and cargo are available
func ResolveBin() (string, error) {
	if env := strings.TrimSpace(os.Getenv("VESPER_SANDBOX_BIN")); env != "" {
		if isExecutable(env) {
			return env, nil
		}
		return "", fmt.Errorf("VESPER_SANDBOX_BIN=%q is not executable", env)
	}
	if exe, err := os.Executable(); err == nil {
		if adj := filepath.Join(filepath.Dir(exe), "vesper-sandbox"); isExecutable(adj) {
			return adj, nil
		}
	}
	if found := findCheckoutBin("vesper-sandbox"); found != "" {
		return found, nil
	}
	if found, err := exec.LookPath("vesper-sandbox"); err == nil {
		return found, nil
	}
	if built, err := autoBuildSandboxBin(); err == nil && built != "" {
		return built, nil
	} else if err != nil {
		return "", err
	}
	return "", errors.New("vesper-sandbox binary not found (build with `make build-rust` or set VESPER_SANDBOX_BIN)")
}

func findCheckoutBin(name string) string {
	dir, err := os.Getwd()
	if err != nil {
		return ""
	}
	for range 6 {
		for _, rel := range []string{
			filepath.Join("macos", "staged", "bin", name),
			filepath.Join("rust", "target", "release", name),
			filepath.Join("rust", "target", "debug", name),
		} {
			cand := filepath.Join(dir, rel)
			if isExecutable(cand) {
				return cand
			}
		}
		parent := filepath.Dir(dir)
		if parent == dir {
			break
		}
		dir = parent
	}
	return ""
}

func findRustManifest() string {
	dir, err := os.Getwd()
	if err != nil {
		return ""
	}
	for range 6 {
		cand := filepath.Join(dir, "rust", "Cargo.toml")
		if info, err := os.Stat(cand); err == nil && !info.IsDir() {
			return cand
		}
		parent := filepath.Dir(dir)
		if parent == dir {
			break
		}
		dir = parent
	}
	return ""
}

func autoBuildSandboxBin() (string, error) {
	sandboxBuildMu.Lock()
	defer sandboxBuildMu.Unlock()

	if sandboxBuiltBin != "" && isExecutable(sandboxBuiltBin) {
		return sandboxBuiltBin, nil
	}
	if found := findCheckoutBin("vesper-sandbox"); found != "" {
		sandboxBuiltBin = found
		return found, nil
	}
	manifest := findRustManifest()
	if manifest == "" {
		return "", nil
	}
	cargoBin, err := exec.LookPath("cargo")
	if err != nil {
		return "", nil
	}
	cmd := exec.Command(cargoBin, "build", "--manifest-path", manifest, "-p", "vesper-sandbox")
	var out bytes.Buffer
	cmd.Stdout = &out
	cmd.Stderr = &out
	if err := cmd.Run(); err != nil {
		return "", fmt.Errorf("auto-build vesper-sandbox: %w: %s", err, strings.TrimSpace(out.String()))
	}
	built := filepath.Join(filepath.Dir(manifest), "target", "debug", "vesper-sandbox")
	if !isExecutable(built) {
		return "", fmt.Errorf("auto-build vesper-sandbox succeeded but %s is missing", built)
	}
	sandboxBuiltBin = built
	return built, nil
}

func isExecutable(path string) bool {
	info, err := os.Stat(path)
	return err == nil && !info.IsDir() && info.Mode()&0o111 != 0
}

func checkSource(code string) error {
	if len(code) > maxCodeBytes {
		return fmt.Errorf("the script is %d KB, over the %d KB limit", len(code)>>10, maxCodeBytes>>10)
	}
	return nil
}

type outcome struct {
	value    string // the script's return value as JSON
	err      error  // the script's exception, a trap, or the context
	syntax   bool
	crashed  bool
	oom      bool
	startErr error
}

type callResult struct {
	ID    int             `json:"id"`
	OK    bool            `json:"ok"`
	Value json.RawMessage `json:"value,omitempty"`
	Error string          `json:"error,omitempty"`
}

// Host-to-sandbox and sandbox-to-host JSON-line IPC envelopes.
type hostInitMsg struct {
	Type             string   `json:"type"`
	Code             string   `json:"code"`
	Tools            []string `json:"tools"`
	MemoryLimitBytes int      `json:"memory_limit_bytes"`
	RecursionLimit   int      `json:"recursion_limit"`
}

type hostCallAckMsg struct {
	Type string `json:"type"`
	ID   int    `json:"id"`
}

type hostCallErrMsg struct {
	Type  string `json:"type"`
	Error string `json:"error"`
}

type hostWaitResMsg struct {
	Type        string `json:"type"`
	ResultsJSON string `json:"results_json"`
}

type sandboxMsg struct {
	Type    string `json:"type"`
	Name    string `json:"name,omitempty"`
	Args    string `json:"args,omitempty"`
	Line    string `json:"line,omitempty"`
	Value   string `json:"value,omitempty"`
	Kind    string `json:"kind,omitempty"`
	Message string `json:"message,omitempty"`
}

// session is one script's state. Tool calls run concurrently in goroutines
// while the sandbox child process drives the JS event loop over stdio IPC.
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
		sem:     make(chan struct{}, MaxConcurrentCalls),
		results: make(chan callResult, limits.MaxToolCalls),
		calls:   []Call{},
		logs:    []string{},
	}
	for _, name := range req.Tools {
		s.allowed[name] = true
	}
	return s
}

func (s *session) execute(code string) outcome {
	bin, err := ResolveBin()
	if err != nil {
		return outcome{startErr: fmt.Errorf("start sandbox: %w", err)}
	}

	cmd := exec.CommandContext(s.ctx, bin)
	// Strip host environment variables so no credentials or paths leak into the child.
	cmd.Env = []string{}
	cmd.WaitDelay = 500 * time.Millisecond

	stdin, err := cmd.StdinPipe()
	if err != nil {
		return outcome{startErr: fmt.Errorf("start sandbox stdin: %w", err)}
	}
	stdout, err := cmd.StdoutPipe()
	if err != nil {
		return outcome{startErr: fmt.Errorf("start sandbox stdout: %w", err)}
	}
	var stderr bytes.Buffer
	cmd.Stderr = &stderr

	if err := cmd.Start(); err != nil {
		return outcome{startErr: fmt.Errorf("start sandbox: %w", err)}
	}

	writeMsg := func(v any) error {
		raw, err := json.Marshal(v)
		if err != nil {
			return err
		}
		raw = append(raw, '\n')
		_, err = stdin.Write(raw)
		return err
	}

	tools := append([]string{}, s.req.Tools...)
	if err := writeMsg(hostInitMsg{
		Type:             "init",
		Code:             code,
		Tools:            tools,
		MemoryLimitBytes: jsHeapBytes,
		RecursionLimit:   250,
	}); err != nil {
		_ = stdin.Close()
		_ = cmd.Wait()
		return outcome{startErr: fmt.Errorf("send sandbox init: %w", err)}
	}

	reader := bufio.NewReaderSize(stdout, 64*1024)
	var finalOutcome *outcome

	for {
		line, readErr := reader.ReadBytes('\n')
		if len(line) > 0 {
			var msg sandboxMsg
			if err := json.Unmarshal(bytes.TrimSpace(line), &msg); err != nil {
				finalOutcome = &outcome{err: fmt.Errorf("invalid sandbox protocol message: %w", err)}
				break
			}
			switch msg.Type {
			case "log":
				s.recordLog(msg.Line)
			case "call":
				id, callErr := s.startToolCall(msg.Name, msg.Args)
				if callErr != nil {
					if werr := writeMsg(hostCallErrMsg{Type: "call_err", Error: callErr.Error()}); werr != nil {
						finalOutcome = &outcome{err: werr}
					}
				} else if werr := writeMsg(hostCallAckMsg{Type: "call_ack", ID: id}); werr != nil {
					finalOutcome = &outcome{err: werr}
				}
			case "wait":
				raw, werr := s.waitResults()
				if werr != nil {
					finalOutcome = &outcome{err: werr}
				} else if werr := writeMsg(hostWaitResMsg{Type: "wait_res", ResultsJSON: raw}); werr != nil {
					finalOutcome = &outcome{err: werr}
				}
			case "done":
				finalOutcome = &outcome{value: msg.Value}
			case "error":
				switch msg.Kind {
				case "syntax":
					finalOutcome = &outcome{err: errors.New(msg.Message), syntax: true}
				case "recursion":
					finalOutcome = &outcome{err: errors.New(msg.Message), crashed: true}
				default:
					finalOutcome = &outcome{err: errors.New(msg.Message)}
				}
			default:
				finalOutcome = &outcome{err: fmt.Errorf("unknown sandbox message type %q", msg.Type)}
			}
			if finalOutcome != nil {
				break
			}
		}
		if readErr != nil {
			if !errors.Is(readErr, io.EOF) && s.ctx.Err() == nil {
				finalOutcome = &outcome{err: readErr}
			}
			break
		}
	}

	_ = stdin.Close()
	waitErr := cmd.Wait()

	if finalOutcome != nil {
		return *finalOutcome
	}
	var exitErr *exec.ExitError
	if errors.As(waitErr, &exitErr) && exitErr.ExitCode() == oomExitCode {
		return outcome{oom: true}
	}
	if s.ctx.Err() != nil {
		return outcome{err: context.Cause(s.ctx)}
	}
	if waitErr != nil {
		detail := strings.TrimSpace(stderr.String())
		if detail != "" {
			return outcome{err: fmt.Errorf("%w: %s", waitErr, detail), crashed: true}
		}
		return outcome{err: waitErr, crashed: true}
	}
	return outcome{err: errors.New("sandbox exited without a result"), crashed: true}
}

func (s *session) startToolCall(name, input string) (int, error) {
	s.mu.Lock()
	if !s.allowed[name] {
		s.mu.Unlock()
		return 0, fmt.Errorf("tools.%s isn't available in run_script, which can call only the read-only tools search_tools lists; call any other tool directly", name)
	}
	if len(s.calls) >= s.limits.MaxToolCalls {
		s.limitHit = true
		s.mu.Unlock()
		return 0, fmt.Errorf("a script may make at most %d tool calls", s.limits.MaxToolCalls)
	}
	id := len(s.calls)
	s.calls = append(s.calls, Call{Tool: name, StartedMs: s.sinceStart()})
	s.finished = append(s.finished, false)
	s.mu.Unlock()

	go s.invoke(id, name, json.RawMessage(input))
	return id, nil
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

// waitResults blocks until at least one tool call finishes, then returns every
// finished call's result as a JSON array.
func (s *session) waitResults() (string, error) {
	var batch []callResult
	select {
	case r := <-s.results:
		batch = append(batch, r)
	case <-s.ctx.Done():
		return "", context.Cause(s.ctx)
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
		return "", err
	}
	return string(raw), nil
}

func (s *session) recordLog(line string) {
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
	case errors.Is(cause, errScriptTimeout) && (out.err != nil || out.oom):
		r.Status, r.Error = StatusTimeout, fmt.Sprintf("the script ran longer than %s", s.limits.Timeout)
	case out.syntax:
		r.Status, r.Error = StatusSyntaxError, out.err.Error()
	case s.limitHit:
		r.Status, r.Error = StatusLimitExceeded, fmt.Sprintf("the script tried to make more than %d tool calls", s.limits.MaxToolCalls)
	case out.oom || (out.err != nil && strings.Contains(out.err.Error(), "out of memory")):
		r.Status, r.Error = StatusLimitExceeded, fmt.Sprintf("the script used more than its %d MB of memory", jsHeapBytes>>20)
	case out.crashed:
		r.Status, r.Error = StatusRuntimeError, crashMessage
	case out.err != nil:
		r.Status, r.Error = StatusRuntimeError, out.err.Error()
	default:
		r.Status = StatusOK
	}
	return r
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
