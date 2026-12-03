package chatmodels

import (
	"context"
	"github.com/google/uuid"
	"github.com/liamphmurphy/vesper/server/internal/agentdef"
	"github.com/liamphmurphy/vesper/server/internal/secrets"
	"net/http"
	"net/http/httptest"
	"slices"
	"strings"
	"testing"
)

func TestLiveDiscovery(t *testing.T) {
	calls := 0
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		calls++
		if r.Header.Get("x-api-key") != "secret" {
			t.Error("missing authentication")
		}
		if r.URL.Query().Get("after_id") == "" {
			w.Write([]byte(`{"data":[{"id":"claude-new","display_name":"New model"}],"has_more":true,"last_id":"claude-new"}`))
		} else {
			w.Write([]byte(`{"data":[{"id":"claude-other"}],"has_more":false}`))
		}
	}))
	defer srv.Close()
	models, err := discoverHTTP(context.Background(), srv.Client(), srv.URL, agentdef.HarnessClaudeCode, "secret")
	if err != nil || len(models) != 2 || calls != 2 || !models[0].Default || models[0].Label != "New model" {
		t.Fatalf("models=%+v calls=%d err=%v", models, calls, err)
	}
}

func TestDiscoveryFailureDoesNotExposeProviderBody(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.WriteHeader(401)
		w.Write([]byte(`secret provider details`))
	}))
	defer srv.Close()
	_, err := discoverHTTP(context.Background(), srv.Client(), srv.URL, agentdef.HarnessCodex, "secret")
	if err == nil || err.Error() != "provider model discovery failed (401)" {
		t.Fatal(err)
	}
}

func TestLocalCatalogWithoutAppSecretUsesDiscovery(t *testing.T) {
	calls := 0
	catalog := Catalog{Secrets: &secrets.Service{}, Discover: func(_ context.Context, harness, key string) ([]Model, error) {
		calls++
		if key != "" {
			t.Fatal("expected discovery to resolve local credentials")
		}
		return []Model{{ID: harness + "-live", Default: true}}, nil
	}}
	list, err := catalog.List(context.Background(), nil, uuid.New())
	if err != nil || calls != len(chatHarnesses) {
		t.Fatalf("calls=%d err=%v", calls, err)
	}
	for _, h := range list {
		if !h.Available || len(h.Models) != 1 {
			t.Fatalf("unexpected harness: %+v", h)
		}
	}
}

func TestResolveAcceptsRestatedCurrentModel(t *testing.T) {
	catalog := Catalog{Discover: func(_ context.Context, harness, _ string) ([]Model, error) {
		return []Model{{ID: "opus", Default: true}, {ID: "sonnet"}}, nil
	}}
	cc := agentdef.HarnessClaudeCode
	cur := Selection{Harness: cc, Model: "opus-5.5"}
	sel, err := catalog.Resolve(context.Background(), nil, uuid.New(), cur, Selection{Harness: cc, Model: "opus-5.5"})
	if err != nil || sel != cur {
		t.Fatalf("sel=%+v err=%v", sel, err)
	}
	if _, err := catalog.Resolve(context.Background(), nil, uuid.New(), cur, Selection{Harness: cc, Model: "haiku-5.5"}); err == nil {
		t.Fatal("expected an unlisted, changed model to be rejected")
	}
	if sel, err := catalog.Resolve(context.Background(), nil, uuid.New(), cur, Selection{Harness: cc, Model: "sonnet"}); err != nil || sel.Model != "sonnet" {
		t.Fatalf("sel=%+v err=%v", sel, err)
	}
}

func TestResolveEffort(t *testing.T) {
	catalog := Catalog{Discover: func(_ context.Context, harness, _ string) ([]Model, error) {
		if harness == agentdef.HarnessCodex {
			return []Model{{ID: "gpt", Default: true, Efforts: []string{"low", "medium", "high"}}}, nil
		}
		return []Model{{ID: "opus", Default: true, Efforts: agentdef.Efforts}, {ID: "haiku-4", Efforts: []string{}}}, nil
	}}
	ctx, ws := context.Background(), uuid.New()
	cc := agentdef.HarnessClaudeCode
	cur := Selection{Harness: cc, Model: "opus"}
	for _, tc := range []struct {
		name     string
		cur, req Selection
		want     string
		bad      bool
	}{
		{"set", cur, Selection{Effort: "max"}, "max", false},
		{"kept when omitted", Selection{Harness: cc, Model: "opus", Effort: "xhigh"}, Selection{Model: "opus"}, "xhigh", false},
		{"cleared by default", Selection{Harness: cc, Model: "opus", Effort: "xhigh"}, Selection{Effort: EffortDefault}, "", false},
		{"dropped when the new model lacks it", Selection{Harness: cc, Model: "opus", Effort: "max"}, Selection{Harness: agentdef.HarnessCodex}, "", false},
		{"kept across harnesses when offered", Selection{Harness: cc, Model: "opus", Effort: "high"}, Selection{Harness: agentdef.HarnessCodex}, "high", false},
		{"alias takes the harness levels", Selection{Harness: cc, Model: "opus-5.5"}, Selection{Effort: "xhigh"}, "xhigh", false},
		{"unoffered", cur, Selection{Model: "haiku-4", Effort: "low"}, "", true},
		{"unknown", cur, Selection{Effort: "ultra"}, "", true},
	} {
		sel, err := catalog.Resolve(ctx, nil, ws, tc.cur, tc.req)
		if tc.bad != (err != nil) || (!tc.bad && sel.Effort != tc.want) {
			t.Errorf("%s: sel=%+v err=%v", tc.name, sel, err)
		}
	}
}

func TestKnownEffortsDropsUltra(t *testing.T) {
	if got := knownEfforts([]string{"max", "ultra", "low"}); !slices.Equal(got, []string{"low", "max"}) {
		t.Fatalf("got %v", got)
	}
}

func TestParseAgyModels(t *testing.T) {
	raw := "Available models:\n\n" +
		"gemini-4-carbon-medium\tGemini 4 Carbon (Medium)\n" +
		"gemini-4-carbon-high\tGemini 4 Carbon (High)\n" +
		"gemini-4-carbon-low\tGemini 4 Carbon (Low)\n" +
		"gemini-pro-orchestrator\tOrchestrator (Carbon)\n" +
		"* gemini-3.8-flash-medium  Gemini 3.8 Flash (Medium)\n" +
		"gemini-4-hydrogen-xhigh\tGemini 4 Hydrogen (XHigh)\n" +
		"  gemini-4-hydrogen-high\n" +
		"- gemini-4-hydrogen-high duplicate\n" +
		"gpt-oss-120b-medium\tGPT-OSS 120B (Medium)\n" +
		"note: these change\n"
	got, err := ParseAgyModels(strings.NewReader(raw))
	if err != nil {
		t.Fatal(err)
	}
	want := []Model{
		{ID: "gemini-4-carbon", Label: "Gemini 4 Carbon", Efforts: []string{"low", "medium", "high"}},
		{ID: "gemini-pro-orchestrator", Label: "Orchestrator (Carbon)", Efforts: []string{}},
		{ID: "gemini-3.8-flash", Label: "Gemini 3.8 Flash", Default: true, Efforts: []string{"medium"}, DefaultEffort: "medium"},
		{ID: "gemini-4-hydrogen", Label: "Gemini 4 Hydrogen", Efforts: []string{"high", "xhigh"}},
		{ID: "gpt-oss-120b", Label: "GPT-OSS 120B", Efforts: []string{"medium"}},
	}
	if len(got) != len(want) {
		t.Fatalf("got %d models: %+v", len(got), got)
	}
	for i := range want {
		if got[i].ID != want[i].ID || got[i].Label != want[i].Label || got[i].Default != want[i].Default ||
			!slices.Equal(got[i].Efforts, want[i].Efforts) || got[i].DefaultEffort != want[i].DefaultEffort {
			t.Fatalf("model[%d] = %+v, want %+v", i, got[i], want[i])
		}
	}
	if _, err := ParseAgyModels(strings.NewReader("ERROR: authentication required\n")); err == nil {
		t.Fatal("a listing with no model slugs must be an error, not an empty catalog")
	}
}

func TestAntigravityIsAChatHarnessWithNativePlanLogin(t *testing.T) {
	if !slices.Contains(chatHarnesses, agentdef.HarnessAntigravity) || KeySecret[agentdef.HarnessAntigravity] != "harness:google" || labels[agentdef.HarnessAntigravity] != "Antigravity" {
		t.Fatal("Antigravity must be registered in the catalog")
	}
	if PlanLogin(agentdef.HarnessAntigravity, "AIzaSyExample") {
		t.Fatal("legacy Gemini API key must not count as an Antigravity plan login")
	}
	valid := `{"v":1,"files":{".config/antigravity/plugin-secrets.json":"{\"token\":\"ok\"}"}}`
	if !PlanLogin(agentdef.HarnessAntigravity, valid) {
		t.Fatal("native Antigravity login bundle must count as a plan login")
	}
}

func TestLocalModelsIncludedInCatalogAndResolved(t *testing.T) {
	ws := uuid.New()
	var local []Model
	catalog := Catalog{
		Discover: func(_ context.Context, harness, _ string) ([]Model, error) {
			return []Model{{ID: harness + "-default", Default: true, Efforts: []string{"low", "high"}}}, nil
		},
		LocalModels: func(_ context.Context, gotWS uuid.UUID) ([]Model, error) {
			if gotWS != ws {
				t.Fatalf("ws = %v, want %v", gotWS, ws)
			}
			return local, nil
		},
	}

	// Without local models configured, local is omitted and rejected cleanly.
	list, err := catalog.List(context.Background(), nil, ws)
	if err != nil {
		t.Fatal(err)
	}
	if len(list) != len(chatHarnesses) {
		t.Fatalf("expected %d harnesses without local providers, got %d", len(chatHarnesses), len(list))
	}
	if _, err := catalog.Resolve(context.Background(), nil, ws, Selection{Harness: agentdef.HarnessClaudeCode, Model: "claude-code-default"}, Selection{Harness: agentdef.HarnessLocal, Model: "apple-foundation-default"}); err == nil || !strings.Contains(err.Error(), "Local is unavailable") {
		t.Fatalf("expected unavailable error for local without providers, got %v", err)
	}

	// With local models present, local appears available and resolves cleanly.
	local = []Model{
		{ID: "apple-foundation-default", Label: "apple-foundation-default", Default: true, Efforts: []string{}},
		{ID: "qwen2.5-coder:32b", Label: "qwen2.5-coder:32b", Efforts: []string{}},
	}
	list, err = catalog.List(context.Background(), nil, ws)
	if err != nil {
		t.Fatal(err)
	}
	if len(list) != len(chatHarnesses)+1 {
		t.Fatalf("expected %d harnesses with local providers, got %d", len(chatHarnesses)+1, len(list))
	}
	lh := list[len(list)-1]
	if lh.Harness != agentdef.HarnessLocal || lh.Label != "Local" || !lh.Available || len(lh.Models) != 2 || lh.Models[0].ID != "apple-foundation-default" || !lh.Models[0].Default {
		t.Fatalf("unexpected local harness entry: %+v", lh)
	}

	sel, err := catalog.Resolve(context.Background(), nil, ws,
		Selection{Harness: agentdef.HarnessClaudeCode, Model: "claude-code-default", Effort: "high"},
		Selection{Harness: agentdef.HarnessLocal, Model: "apple-foundation-default"},
	)
	if err != nil {
		t.Fatalf("Resolve local: %v", err)
	}
	if sel.Harness != agentdef.HarnessLocal || sel.Model != "apple-foundation-default" || sel.Effort != "" {
		t.Fatalf("unexpected resolved selection: %+v", sel)
	}

	// Switching harness to local with empty model picks its default model.
	sel, err = catalog.Resolve(context.Background(), nil, ws,
		Selection{Harness: agentdef.HarnessClaudeCode, Model: "claude-code-default"},
		Selection{Harness: agentdef.HarnessLocal},
	)
	if err != nil || sel.Harness != agentdef.HarnessLocal || sel.Model != "apple-foundation-default" {
		t.Fatalf("Resolve local default: sel=%+v err=%v", sel, err)
	}
}

func TestDiscoverUsesProviderBaseURLs(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("x-api-key") == "ant-key" {
			_, _ = w.Write([]byte(`{"data":[{"id":"claude-sonnet-4","display_name":"Sonnet 4"}],"has_more":false}`))
			return
		}
		if r.Header.Get("Authorization") == "Bearer oai-key" {
			_, _ = w.Write([]byte(`{"data":[{"id":"gpt-5"},{"id":"gpt-4o-realtime"},{"id":"text-embedding-3"}]}`))
			return
		}
		w.WriteHeader(http.StatusUnauthorized)
	}))
	defer srv.Close()
	t.Setenv("ANTHROPIC_BASE_URL", srv.URL)
	t.Setenv("OPENAI_BASE_URL", srv.URL)

	claude, err := Discover(context.Background(), agentdef.HarnessClaudeCode, "ant-key")
	if err != nil || len(claude) != 1 || claude[0].ID != "claude-sonnet-4" {
		t.Fatalf("claude Discover: err=%v models=%+v", err, claude)
	}
	codex, err := Discover(context.Background(), agentdef.HarnessCodex, "oai-key")
	if err != nil || len(codex) != 1 || codex[0].ID != "gpt-5" {
		t.Fatalf("codex Discover: err=%v models=%+v", err, codex)
	}
}
