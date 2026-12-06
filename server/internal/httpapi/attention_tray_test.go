package httpapi

import "testing"

// The tray's routing rule: news goes to Updates, and a mention that asks a
// question goes to Needs you like any other question.
func TestInboxNeedsYou(t *testing.T) {
	t.Parallel()
	cases := []struct {
		kind, body string
		want       bool
	}{
		{"approval", "Run migration 0042", true},
		{"question", "The agent is waiting for a reply", true},
		{"blocked", "exit 1", true},
		{"review", "Ready for your review", true},
		{"dispatch", "Atlas is waiting for dispatch", true},
		{"planning", "Draft tickets are ready", true},
		{"mockup", "Mockup v2 is waiting for your approval", true},
		{"suggestion", "Fix a typo", true},
		{"workflow_gate", "A workflow step is waiting for your approval", true},
		{"scheduled", "Daily digest: 3 PRs merged. Anything else?", false},
		{"scheduled", "Failed: Connector token expired", true},
		{"merged", "Pull request #12 merged", false},
		{"mention", "@liam FYI the deploy finished.", false},
		{"mention", "@liam can you confirm the retry cap?", true},
		{"mention", "@liam Should it be 5 or 8 ?\nThanks", true},
		{"mention", "@liam see https://example.com/pr?tab=files for the diff.", false},
		{"mention", "@liam is this fine? https://example.com/pr?tab=files", true},
		{"mention", "@liam does https://example.com/x?", true},
		{"mention", "@liam the `x ?: y` operator is in.", false},
		{"mention", "> can we ship it?\n@liam shipped.", false},
		{"mention", "@liam done.\n```js\nconst a = b ? c : d\n```", false},
	}
	for _, c := range cases {
		if got := inboxNeedsYou(c.kind, c.body); got != c.want {
			t.Errorf("inboxNeedsYou(%q, %q) = %v, want %v", c.kind, c.body, got, c.want)
		}
	}
}
