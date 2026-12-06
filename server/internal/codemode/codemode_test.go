package codemode

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"
)

// echo answers every call with its tool name and arguments after delay.
func echo(delay time.Duration) Invoker {
	return func(ctx context.Context, tool string, args json.RawMessage) (json.RawMessage, error) {
		select {
		case <-time.After(delay):
		case <-ctx.Done():
			return nil, ctx.Err()
		}
		return json.Marshal(map[string]any{"tool": tool, "args": args})
	}
}

func run(t *testing.T, req Request) Result {
	t.Helper()
	if req.Invoke == nil {
		req.Invoke = echo(0)
	}
	if req.Tools == nil {
		req.Tools = []string{"read_page", "search_knowledge", "mail_read_thread"}
	}
	res, err := Run(context.Background(), req)
	if err != nil {
		t.Fatalf("Run: %v", err)
	}
	return res
}

func wantStatus(t *testing.T, res Result, status Status, errContains string) {
	t.Helper()
	if res.Status != status || !strings.Contains(res.Error, errContains) {
		t.Fatalf("got status %q error %q, want %q containing %q (result %s)", res.Status, res.Error, status, errContains, res.Result)
	}
}

func TestRunReturnsResultLogsAndCalls(t *testing.T) {
	res := run(t, Request{Code: `
		console.log("reading", 2, { pages: true });
		const page = await tools.read_page({ ref: "Notes/A" });
		return { tool: page.tool, ref: page.args.ref };`})
	wantStatus(t, res, StatusOK, "")
	if string(res.Result) != `{"tool":"read_page","ref":"Notes/A"}` {
		t.Fatalf("result = %s", res.Result)
	}
	if len(res.Logs) != 1 || res.Logs[0] != `reading 2 {"pages":true}` {
		t.Fatalf("logs = %q", res.Logs)
	}
	if len(res.ToolCalls) != 1 || res.ToolCalls[0].Tool != "read_page" || !res.ToolCalls[0].OK || res.Tainted {
		t.Fatalf("tool calls = %+v tainted=%v", res.ToolCalls, res.Tainted)
	}
}

func TestRunCallsToolsInParallel(t *testing.T) {
	const delay = 200 * time.Millisecond
	cases := map[string]string{
		"Promise.all": `
			const pages = await Promise.all([1, 2, 3, 4, 5, 6, 7, 8].map((i) => tools.read_page({ ref: "p" + i })));
			return pages.length;`,
		// Each item's second call starts from its first call's continuation,
		// so this stays two delays long only if the driver lets those
		// continuations run before it blocks.
		"chained per item": `
			const rows = await Promise.all([1, 2, 3, 4].map(async (i) => {
				const page = await tools.read_page({ ref: "p" + i });
				const hits = await tools.search_knowledge({ q: page.args.ref });
				return hits.args.q;
			}));
			return rows.length;`,
	}
	for name, code := range cases {
		t.Run(name, func(t *testing.T) {
			res := run(t, Request{Code: code, Invoke: echo(delay)})
			wantStatus(t, res, StatusOK, "")
			if max := 3 * delay; time.Duration(res.DurationMs)*time.Millisecond > max {
				t.Fatalf("took %dms, want under %s: calls ran one after another", res.DurationMs, max)
			}
		})
	}
}

func TestRunToolErrorsRejectTheirPromise(t *testing.T) {
	failing := func(ctx context.Context, tool string, args json.RawMessage) (json.RawMessage, error) {
		if tool == "read_page" {
			return nil, errors.New("page not found")
		}
		panic("handler bug")
	}
	res := run(t, Request{Invoke: failing, Code: `
		const errors = [];
		for (const call of [() => tools.read_page({ ref: "x" }), () => tools.search_knowledge({ q: "y" })]) {
			try { await call(); } catch (e) { errors.push(e.message); }
		}
		return errors;`})
	wantStatus(t, res, StatusOK, "")
	if string(res.Result) != `["page not found","tools.search_knowledge failed unexpectedly"]` {
		t.Fatalf("result = %s", res.Result)
	}

	res = run(t, Request{Invoke: failing, Code: "\nawait tools.read_page({ ref: 'x' });"})
	wantStatus(t, res, StatusRuntimeError, "page not found")
}

func TestRunRefusesToolsOutsideItsList(t *testing.T) {
	var calls atomic.Int32
	counting := func(ctx context.Context, tool string, args json.RawMessage) (json.RawMessage, error) {
		calls.Add(1)
		return json.RawMessage(`{}`), nil
	}
	res := run(t, Request{Invoke: counting, Code: `
		try { await tools.patch_page({ ref: "x" }); return "called"; } catch (e) { return [Object.keys(tools), e.message]; }`})
	wantStatus(t, res, StatusOK, "")
	if !strings.Contains(string(res.Result), `["read_page","search_knowledge","mail_read_thread"]`) ||
		!strings.Contains(string(res.Result), "tools.patch_page isn't available in run_script") {
		t.Fatalf("result = %s", res.Result)
	}
	if calls.Load() != 0 {
		t.Fatalf("invoker ran %d times for a refused tool", calls.Load())
	}

	// Not every refused name is a write tool: Code Mode's own tools and typos
	// are refused too, so the error points at the list instead of guessing.
	for _, name := range []string{"search_tools", "read_pgae"} {
		res := run(t, Request{Invoke: counting, Code: fmt.Sprintf(`
			try { await tools.%s({}); return "called"; } catch (e) { return e.message; }`, name)})
		wantStatus(t, res, StatusOK, "")
		var msg string
		if err := json.Unmarshal(res.Result, &msg); err != nil {
			t.Fatalf("result = %s: %v", res.Result, err)
		}
		if strings.Contains(msg, "write tool") || !strings.Contains(msg, "search_tools lists") {
			t.Fatalf("refusing tools.%s says %q", name, msg)
		}
	}
	if calls.Load() != 0 {
		t.Fatalf("invoker ran %d times for a refused tool", calls.Load())
	}
}

func TestRunEnforcesLimits(t *testing.T) {
	t.Run("tool calls", func(t *testing.T) {
		res := run(t, Request{Limits: Limits{MaxToolCalls: 3}, Code: `
			const out = [];
			for (let i = 0; i < 5; i++) out.push(await tools.read_page({ ref: "p" + i }).then(() => "ok", (e) => e.message));
			return out;`})
		wantStatus(t, res, StatusLimitExceeded, "more than 3 tool calls")
		if len(res.ToolCalls) != 3 {
			t.Fatalf("made %d calls, want 3", len(res.ToolCalls))
		}
	})
	t.Run("busy loop", func(t *testing.T) {
		res := run(t, Request{Limits: Limits{Timeout: 300 * time.Millisecond}, Code: "while (true) {}"})
		wantStatus(t, res, StatusTimeout, "longer than 300ms")
	})
	t.Run("slow tool", func(t *testing.T) {
		res := run(t, Request{Limits: Limits{Timeout: 300 * time.Millisecond}, Invoke: echo(time.Hour), Code: "return await tools.read_page({});"})
		wantStatus(t, res, StatusTimeout, "longer than 300ms")
		if len(res.ToolCalls) != 1 || res.ToolCalls[0].OK {
			t.Fatalf("tool calls = %+v", res.ToolCalls)
		}
	})
	t.Run("memory", func(t *testing.T) {
		res := run(t, Request{Code: "const a = []; for (let i = 0; ; i++) a.push('x'.repeat(1 << 16) + i);"})
		wantStatus(t, res, StatusLimitExceeded, "32 MB of memory")
	})
	t.Run("result size", func(t *testing.T) {
		res := run(t, Request{Code: "return 'é'.repeat(20000);"})
		wantStatus(t, res, StatusOK, "over the 16 KB limit")
		var s string
		if err := json.Unmarshal(res.Result, &s); err != nil || len(s) > maxResultBytes || !res.Truncated {
			t.Fatalf("truncated result is %d bytes (err %v, truncated %v)", len(s), err, res.Truncated)
		}
	})
	t.Run("logs", func(t *testing.T) {
		res := run(t, Request{Code: "for (let i = 0; i < 1000; i++) console.log('line ' + i);"})
		total := 0
		for _, l := range res.Logs {
			total += len(l)
		}
		if res.Status != StatusOK || !res.Truncated || total > maxLogBytes {
			t.Fatalf("status %q truncated %v log bytes %d", res.Status, res.Truncated, total)
		}
	})
}

func TestRunReportsScriptErrorsWithLines(t *testing.T) {
	for code, want := range map[string]struct {
		status Status
		error  string
	}{
		"const a = 1;\nreturn {{":                     {StatusSyntaxError, "(line 2)"},
		"const a = 1;\n\nnull.y;":                     {StatusRuntimeError, "(line 3)"},
		"return JSON.parse('{');":                     {StatusRuntimeError, "SyntaxError"},
		"return { n: 1n };":                           {StatusRuntimeError, "isn't JSON-serializable"},
		"await new Promise(() => {});":                {StatusRuntimeError, "awaiting something no tool call will settle"},
		"const f = (n) => f(n + 1) + 1; return f(0);": {StatusRuntimeError, "recursion deeper than about 250 calls"},
	} {
		wantStatus(t, run(t, Request{Code: code}), want.status, want.error)
	}
	// A script within the stack the interpreter has still recurses.
	res := run(t, Request{Code: "const f = (n) => (n === 0 ? 0 : f(n - 1) + 1); return f(200);"})
	if res.Status != StatusOK || string(res.Result) != "200" {
		t.Fatalf("status %q result %s error %q", res.Status, res.Result, res.Error)
	}
}

func TestRunSandboxCannotReachTheHost(t *testing.T) {
	wantStatus(t, run(t, Request{Code: "const std = await import('qjs:std'); return std.loadFile('/etc/passwd');"}), StatusRuntimeError, "can't import modules")
	// Plain strings/identifiers containing "import" work now that module loading
	// is disabled at the engine level instead of via a source regex.
	okImportStr := run(t, Request{Code: `return { query: "import vault" };`})
	wantStatus(t, okImportStr, StatusOK, "")
	if string(okImportStr.Result) != `{"query":"import vault"}` {
		t.Fatalf("result = %s", okImportStr.Result)
	}

	res := run(t, Request{Code: `
		const blocked = [];
		for (const name of ["std", "os", "bjson", "print", "setTimeout", "eval", "Function", "__vesper_call", "__vesper_wait", "__vesper_log"]) {
			if (typeof globalThis[name] !== "undefined") blocked.push(name);
		}
		for (const f of [function () {}, async function () {}, function* () {}, async function* () {}]) {
			try { f.constructor("return 1"); blocked.push("constructor of " + f); } catch {}
		}
		try { await __vesper_run(async () => 1); blocked.push("__vesper_run"); } catch {}
		return blocked;`})
	if res.Status != StatusOK || string(res.Result) != "[]" {
		t.Fatalf("reachable from the script: %s (status %q, error %q)", res.Result, res.Status, res.Error)
	}
}

func TestRunMarksUntrustedResults(t *testing.T) {
	untrusted := func(tool string) bool { return strings.HasPrefix(tool, "mail_") }
	res := run(t, Request{Untrusted: untrusted, Code: `
		await Promise.all([tools.read_page({}), tools.mail_read_thread({}), tools.mail_read_thread({})]);`})
	if !res.Tainted || fmt.Sprint(res.TaintSources) != "[mail_read_thread]" {
		t.Fatalf("tainted=%v sources=%v", res.Tainted, res.TaintSources)
	}
	res = run(t, Request{Untrusted: untrusted, Code: "await tools.read_page({});"})
	if res.Tainted || res.TaintSources != nil {
		t.Fatalf("tainted=%v sources=%v for trusted reads only", res.Tainted, res.TaintSources)
	}
}

func TestRunReturnsWhenTheCallerCancels(t *testing.T) {
	ctx, cancel := context.WithCancel(context.Background())
	time.AfterFunc(100*time.Millisecond, cancel)
	_, err := Run(ctx, Request{Code: "await tools.read_page({});", Tools: []string{"read_page"}, Invoke: echo(time.Hour)})
	if !errors.Is(err, context.Canceled) {
		t.Fatalf("Run error = %v, want context.Canceled", err)
	}
}

func TestRunReportsEachCallStartingAndFinishing(t *testing.T) {
	var mu sync.Mutex
	var events []CallEvent
	res := run(t, Request{
		Observe: func(e CallEvent) { mu.Lock(); events = append(events, e); mu.Unlock() },
		Code:    `await Promise.all([tools.read_page({ ref: "a" }), tools.search_knowledge({ q: "b" })]);`,
	})
	wantStatus(t, res, StatusOK, "")
	starts, finishes := map[int]string{}, map[int]bool{}
	for _, e := range events {
		if e.Done {
			finishes[e.ID] = e.OK
		} else {
			starts[e.ID] = string(e.Args)
		}
	}
	if len(starts) != 2 || starts[0] != `{"ref":"a"}` || starts[1] != `{"q":"b"}` || !finishes[0] || !finishes[1] {
		t.Fatalf("starts %v finishes %v", starts, finishes)
	}
}

func TestRunConcurrentSandboxes(t *testing.T) {
	const workers = 6
	errs := make(chan error, workers)
	var wg sync.WaitGroup
	for i := range workers {
		wg.Add(1)
		go func(id int) {
			defer wg.Done()
			res, err := Run(context.Background(), Request{
				Tools:  []string{"read_page", "search_knowledge"},
				Invoke: echo(20 * time.Millisecond),
				Code: fmt.Sprintf(`
					const [a, b] = await Promise.all([
						tools.read_page({ ref: "p-%d" }),
						tools.search_knowledge({ q: "q-%d" }),
					]);
					return { id: %d, ref: a.args.ref, q: b.args.q };`, id, id, id),
			})
			if err != nil {
				errs <- fmt.Errorf("worker %d: %w", id, err)
				return
			}
			want := fmt.Sprintf(`{"id":%d,"ref":"p-%d","q":"q-%d"}`, id, id, id)
			if res.Status != StatusOK || string(res.Result) != want {
				errs <- fmt.Errorf("worker %d: status=%q err=%q result=%s want=%s", id, res.Status, res.Error, res.Result, want)
			}
		}(i)
	}
	wg.Wait()
	close(errs)
	for err := range errs {
		t.Error(err)
	}
}
