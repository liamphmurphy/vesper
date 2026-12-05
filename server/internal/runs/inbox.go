package runs

import (
	"regexp"
	"strings"
)

var (
	inboxCodeFence  = regexp.MustCompile("(?s)```.*?(```|$)")
	inboxInlineCode = regexp.MustCompile("`[^`\n]*`")
	inboxQuoteLine  = regexp.MustCompile(`(?m)^\s*>.*$`)
	inboxLinkURL    = regexp.MustCompile(`https?://\S*[^\s?.,;:!)]`)
)

// InboxNeedsYou classifies an inbox item into Needs you (true) vs Updates
// (false): news that asks the person nothing. Failed scheduled runs elevate
// to Needs you; successful scheduled runs stay calm Updates. A mention is news
// unless it asks a question outside code, quotes, and links.
func InboxNeedsYou(kind, body string) bool {
	switch kind {
	case "scheduled":
		return strings.HasPrefix(body, "Failed: ")
	case "merged", "pr_approved":
		return false
	case "mention":
		return inboxAsksQuestion(body)
	}
	return true
}

func inboxAsksQuestion(md string) bool {
	md = inboxCodeFence.ReplaceAllString(md, "")
	md = inboxQuoteLine.ReplaceAllString(md, "")
	md = inboxInlineCode.ReplaceAllString(md, "")
	md = inboxLinkURL.ReplaceAllString(md, "")
	return strings.Contains(md, "?")
}
