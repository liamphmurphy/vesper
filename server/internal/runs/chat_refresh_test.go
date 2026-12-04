package runs

import (
	"slices"
	"strings"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
)

// A refreshed segment takes the persona's new capabilities and instructions
// but keeps what it chose itself, and the model is told what changed.
func TestRefreshChatSpecAndNotice(t *testing.T) {
	have := agentdef.Resolved{Harness: agentdef.HarnessClaudeCode, Model: "m", Instructions: "old",
		MCPServers:     []agentdef.MCPServer{{Name: "linear", URL: "vesper", Connector: true}},
		HarnessOptions: map[string]string{"sandbox": "read-only", "readonly": "true", "effort": "high", agentdef.OptionWebSearch: "true"}}
	want := agentdef.Resolved{Harness: agentdef.HarnessClaudeCode, Model: "other", Instructions: "new",
		MCPServers:     []agentdef.MCPServer{{Name: "github", URL: "vesper", Connector: true}, {Name: agentdef.SecretsMCPName, URL: "vesper", Connector: true}},
		HarnessOptions: map[string]string{"sandbox": "read-only", "readonly": "true", agentdef.OptionWebSearch: "true"}}
	if !sameWorkspace(want, have) {
		t.Fatal("connectors and instructions don't need a new workspace")
	}
	got := refreshChatSpec(have, want)
	if got.Model != "m" || got.HarnessOptions["effort"] != "high" || got.Instructions != "new" || len(got.MCPServers) != 2 {
		t.Fatalf("refreshed spec %+v", got)
	}
	if have.HarnessOptions["effort"] != "high" || len(have.MCPServers) != 1 {
		t.Fatal("refresh changed the segment's old spec in place")
	}
	note := capabilityNotice(have, got)
	for _, part := range []string{"now use: github", "no longer use: linear", "API secrets", "instructions were updated"} {
		if !strings.Contains(note, part) {
			t.Errorf("notice %q lacks %q", note, part)
		}
	}
	if capabilityNotice(got, got) != "" {
		t.Error("an unchanged spec got a notice")
	}
	coding := want
	coding.HarnessOptions = map[string]string{"sandbox": "workspace-write"}
	if sameWorkspace(coding, have) {
		t.Error("turning code on must need a fresh segment")
	}
}

func TestToolNotice(t *testing.T) {
	if toolNotice(nil, []string{"a"}) != "" {
		t.Error("a segment that never recorded its tools can't be told what changed")
	}
	if toolNotice([]string{"a"}, []string{"a"}) != "" {
		t.Error("unchanged tools got a notice")
	}
	if n := toolNotice([]string{"a", "b"}, []string{"a", "c"}); !strings.Contains(n, "New: c.") || !strings.Contains(n, "Gone: b.") {
		t.Errorf("notice %q", n)
	}
}

// The person's note names what they'd notice and leaves instruction updates out.
func TestRefreshNote(t *testing.T) {
	if refreshNote(nil, nil, nil) != "" {
		t.Error("an instructions-only refresh must not show a note")
	}
	n := refreshNote([]string{"connectors you can now use: github"}, []string{"a", "b", "c", "d", "e"}, nil)
	for _, part := range []string{"connectors you can now use: github", "new tools: a, b, c and 2 more", "no restart"} {
		if !strings.Contains(n, part) {
			t.Errorf("note %q lacks %q", n, part)
		}
	}
}

// Code Mode follows the persona: on unless turned off, never in an aside, and
// a change mid-chat refreshes the segment in place and is announced.
func TestChatSpecCodeMode(t *testing.T) {
	base := agentdef.Resolved{Harness: agentdef.HarnessClaudeCode}
	on, off := ChatSpec(base, ChatCaps{CodeMode: true}), ChatSpec(base, ChatCaps{})
	if !agentdef.CodeModeOn(on) || agentdef.CodeModeOn(off) || agentdef.CodeModeOn(ChatSpec(base, ChatCaps{CodeMode: true, Aside: true})) {
		t.Fatal("ChatSpec doesn't follow ChatCaps.CodeMode")
	}
	if !slices.Contains(ChatToolsFor(on), "run_script") || slices.ContainsFunc(ChatToolsFor(off), func(n string) bool { return slices.Contains(agentdef.CodeModeTools, n) }) {
		t.Fatal("ChatToolsFor doesn't follow Code Mode")
	}
	if !sameWorkspace(on, off) || sameCapabilities(on, off) {
		t.Fatal("turning Code Mode off must refresh the segment in place")
	}
	if got := refreshChatSpec(on, off); agentdef.CodeModeOn(got) || !strings.Contains(capabilityNotice(on, got), "no longer use run_script") {
		t.Fatalf("refresh kept Code Mode or didn't say so: %q", capabilityNotice(on, got))
	}
}
