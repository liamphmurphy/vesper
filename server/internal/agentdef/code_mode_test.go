package agentdef

import (
	"slices"
	"strings"
	"testing"
)

func TestCodeModeOption(t *testing.T) {
	on := Resolved{HarnessOptions: map[string]string{OptionCodeMode: "true"}}
	if !CodeModeOn(on) || !strings.Contains(CodeModeGuide(on), "run_script") || !slices.Contains(EagerToolsForSpec(on), "run_script") {
		t.Fatal("a chat spec with code_mode must get run_script, its guide and eager loading")
	}
	for name, opts := range map[string]map[string]string{
		"unset":  {},
		"aside":  {OptionCodeMode: "true", OptionAside: "true"},
		"no MCP": {OptionCodeMode: "true", OptionNoMCP: "true"},
	} {
		off := Resolved{HarnessOptions: opts}
		if CodeModeOn(off) || CodeModeGuide(off) != "" || slices.Contains(EagerToolsForSpec(off), "run_script") {
			t.Errorf("%s: Code Mode is on", name)
		}
	}
	if validOptions("harness_options", map[string]string{OptionCodeMode: "true"}) == nil {
		t.Error("a definition may not set code_mode")
	}
	if validOptions("harness_options", map[string]string{OptionSpaceCoordinator: "true"}) == nil {
		t.Error("a definition may not set space_coordinator")
	}
	coord := Resolved{HarnessOptions: map[string]string{OptionCodeMode: "true", OptionSpaceCoordinator: "true"}}
	eager := EagerToolsForSpec(coord)
	for _, want := range []string{"run_script", "search_tools", "list_space_threads", "read_thread_digest", "spawn_space_thread"} {
		if !slices.Contains(eager, want) {
			t.Errorf("EagerToolsForSpec(coordinator) missing %q", want)
		}
	}
	if slices.Contains(EagerToolsForSpec(on), "spawn_space_thread") {
		t.Error("ordinary chat spec must not eager-load coordinator tools")
	}
}
