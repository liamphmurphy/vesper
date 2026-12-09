package harness

import (
	"regexp"
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/agents"
)

// A persona writing any block from the rich blocks playbook gets its own
// live status, not a generic "working on it".
func TestReplyScannerRecognizesEveryPlaybookBlock(t *testing.T) {
	fences := regexp.MustCompile("(?m)^```([a-z-]+)$").FindAllStringSubmatch(agents.RichBlocksPlaybook, -1)
	if len(fences) == 0 {
		t.Fatal("found no fences in the playbook")
	}
	for _, m := range fences {
		if !richReplyBlocks[m[1]] {
			t.Errorf("the reply scanner doesn't know %q", m[1])
		}
	}
}

func TestReplyScannerRecognizesRicherVisualizationBlocks(t *testing.T) {
	tags := []string{
		"gallery", "product",
		"diff", "compare", "timeline", "stats", "tree",
		"compare-images", "graph", "plot", "datatable",
		"code-group", "kv", "json-tree", "http", "tabs", "details", "map",
		"run", "stacktrace", "changeset", "flame", "logs", "cron", "code-tour",
		"estimate", "decision", "positions", "palette", "gauge", "annotate",
		"ask", "quiz", "week", "workout", "recipe", "itinerary", "briefing", "hero",
		"statblock", "initiative", "handout", "scene",
	}
	for _, tag := range tags {
		var s replyScanner
		evs := s.feed("Intro\n```" + tag + "\n{}\n```\n")
		if len(evs) != 1 || evs[0].Payload["state"] != "reply_block" || evs[0].Payload["kind"] != tag {
			t.Errorf("tag %q: expected single reply_block event, got %+v", tag, evs)
		}
	}
}
