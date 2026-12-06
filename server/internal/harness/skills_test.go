package harness

import (
	"fmt"
	"strings"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/agentdef"
)

func TestSkillNameFromPath(t *testing.T) {
	cases := []struct {
		path string
		want string
	}{
		{"/workspace/.claude/skills/go-errors/SKILL.md", "go-errors"},
		{".claude/skills/go-errors/SKILL.md", "go-errors"},
		{"/workspace/.agents/skills/vesper-rich-blocks/SKILL.md", "vesper-rich-blocks"},
		{".agents/skills/swift-testing/skill.md", "swift-testing"},
		{"/tmp/run/.vesper-run/skills/local-playbook/SKILL.md", "local-playbook"},
		{"`.agents/skills/quoted-skill/SKILL.md`", "quoted-skill"},
		{"/workspace/.claude/skills/go-errors/notes.md", ""},
		{"/workspace/README.md", ""},
		{"/workspace/.agents/skills/../escape/SKILL.md", ""},
		{"foo/.agents/skills/nested/SKILL.md", "nested"},
		{"not-prefix.agents/skills/bad/SKILL.md", ""},
	}
	for _, tc := range cases {
		if got := SkillNameFromPath(tc.path); got != tc.want {
			t.Errorf("SkillNameFromPath(%q) = %q, want %q", tc.path, got, tc.want)
		}
	}
}

func TestMergeSkillsOverridesAndCaps(t *testing.T) {
	base := []agentdef.Skill{
		{Name: "alpha", Description: "old", Body: "v1"},
		{Name: "beta", Description: "b", Body: "b1"},
	}
	override := []agentdef.Skill{
		{Name: "alpha", Description: "new", Body: "v2"},
		{Name: "gamma", Description: "g", Body: "g1"},
	}
	got := MergeSkills(base, override)
	if len(got) != 3 {
		t.Fatalf("MergeSkills len = %d, want 3", len(got))
	}
	if got[0].Name != "alpha" || got[0].Body != "v2" {
		t.Fatalf("expected alpha overridden to v2, got %+v", got[0])
	}

	var many []agentdef.Skill
	for i := range agentdef.MaxSkills + 5 {
		many = append(many, agentdef.Skill{Name: fmt.Sprintf("sk-%02d", i), Description: "d", Body: "b"})
	}
	capped := MergeSkills(many)
	if len(capped) != agentdef.MaxSkills {
		t.Fatalf("MergeSkills cap len = %d, want %d", len(capped), agentdef.MaxSkills)
	}
}

func TestChatAgentsMDIncludesSkillsPromptInFirstAntigravityRule(t *testing.T) {
	spec := agentdef.Resolved{
		Harness:      agentdef.HarnessAntigravity,
		Instructions: strings.Repeat("Extra instructions line.\n", 900),
	}
	section := ChatAgentsMDInSpace(spec, nil, "", "", nil, "", "", false)
	files, _ := InstructionFiles(agentdef.HarnessAntigravity, section)
	first := string(files[".agents/rules/vesper-01.md"])
	if !strings.Contains(first, "## Creating skills") || !strings.Contains(first, "propose_skill") {
		t.Fatalf("expected ## Creating skills and propose_skill in vesper-01.md so Antigravity never trims it; got len=%d", len(first))
	}
}
