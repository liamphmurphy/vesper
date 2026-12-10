package agents_test

import (
	"encoding/json"
	"regexp"
	"strings"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/agents"
)

// The rich block kinds the macOS app draws (ChatRichBlockKind).
var richBlockTags = []string{
	"run", "stacktrace", "changeset", "flame", "logs", "cron", "code-tour",
	"estimate", "decision", "positions", "palette", "gauge", "annotate",
	"ask", "quiz", "week", "workout", "recipe", "itinerary", "briefing",
	"statblock", "initiative", "handout", "scene",
}

var playbookFence = regexp.MustCompile("(?s)```([a-z-]+)\n(.*?)\n```")

// Every chat can write every rich block: the playbook documents each one with
// a working example, the skill that carries it is always offered, and the
// inline index names each so a persona knows to reach for it.
func TestRichBlocksPlaybookDocumentsEveryBlock(t *testing.T) {
	examples := map[string]int{}
	for _, m := range playbookFence.FindAllStringSubmatch(agents.RichBlocksPlaybook, -1) {
		tag, body := m[1], m[2]
		examples[tag]++
		if strings.HasPrefix(strings.TrimSpace(body), "{") && !json.Valid([]byte(body)) {
			t.Errorf("the %s example isn't valid JSON:\n%s", tag, body)
		}
	}
	for _, tag := range richBlockTags {
		if examples[tag] == 0 {
			t.Errorf("the playbook has no %s example", tag)
		}
		if !strings.Contains(agents.RichBlocksPlaybook, "#### "+tag+":") {
			t.Errorf("the playbook has no %s section", tag)
		}
		if !strings.Contains(agents.SkillRichBlocks.Description, " "+tag) {
			t.Errorf("the skill's description doesn't name %s, so a model won't know to load it", tag)
		}
		if !strings.Contains(agents.AssistantRichRepliesSection, " "+tag+" ") && !strings.Contains(agents.AssistantRichRepliesSection, " "+tag+",") && !strings.Contains(agents.AssistantRichRepliesSection, " "+tag+".") {
			t.Errorf("the inline index doesn't name %s", tag)
		}
	}
	for tag := range examples {
		if !contains(richBlockTags, tag) {
			t.Errorf("the playbook documents %s, which the app doesn't draw", tag)
		}
	}
}

func TestRichBlocksSkillIsOfferedToEveryChat(t *testing.T) {
	for _, c := range []struct{ coding, workflows, svg bool }{{false, false, false}, {true, true, true}} {
		var found bool
		for _, s := range agents.AssistantSkills(c.coding, c.workflows, c.svg) {
			if s.Name == "vesper-rich-blocks" {
				found = s.Body == strings.TrimSpace(agents.RichBlocksPlaybook)
			}
		}
		if !found {
			t.Errorf("AssistantSkills(%v, %v, %v) lacks the full vesper-rich-blocks playbook", c.coding, c.workflows, c.svg)
		}
	}
}

func contains(list []string, s string) bool {
	for _, v := range list {
		if v == s {
			return true
		}
	}
	return false
}
