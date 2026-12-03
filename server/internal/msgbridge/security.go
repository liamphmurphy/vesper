package msgbridge

import (
	"fmt"
	"regexp"
	"strings"
	"sync"
	"time"
)

var secretPatterns = []*regexp.Regexp{
	regexp.MustCompile(`(?i)bearer\s+[A-Za-z0-9._\-+/=]{12,}`),
	regexp.MustCompile(`\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}\b`),
	regexp.MustCompile(`\bgithub_pat_[A-Za-z0-9_]{20,}\b`),
	regexp.MustCompile(`\bsk-(?:proj-|ant-)?[A-Za-z0-9_\-]{16,}\b`),
	regexp.MustCompile(`\bAIza[0-9A-Za-z_\-]{20,}\b`),
	regexp.MustCompile(`\bxox[baprs]-[0-9A-Za-z\-]{10,}\b`),
	regexp.MustCompile(`-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z ]*PRIVATE KEY-----`),
	regexp.MustCompile(`(?i)\b(password|passwd|secret|api_key|apikey|access_token|refresh_token)\s*[:=]\s*[^\s,;]{6,}`),
}

// ScrubSecrets redacts credentials, tokens, and private keys before any
// outbound alert leaves Vesper.
func ScrubSecrets(in string) string {
	out := in
	for _, re := range secretPatterns {
		out = re.ReplaceAllString(out, "[REDACTED]")
	}
	return out
}

// NormalizeSender canonicalizes phone numbers (E.164), Apple IDs, or Signal UUIDs.
func NormalizeSender(s string) string {
	trimmed := strings.TrimSpace(strings.ToLower(s))
	if trimmed == "" {
		return ""
	}
	if strings.Contains(trimmed, "@") {
		return trimmed
	}
	// Strip formatting from phone numbers while keeping leading '+'.
	isPhone := strings.HasPrefix(trimmed, "+")
	var b strings.Builder
	for i, r := range trimmed {
		if r == '+' && i == 0 {
			b.WriteRune(r)
		} else if r >= '0' && r <= '9' {
			b.WriteRune(r)
		} else if !isPhone && ((r >= 'a' && r <= 'f') || r == '-') {
			// Signal UUIDs contain hex + dashes.
			b.WriteRune(r)
		}
	}
	return b.String()
}

// IsAllowlisted reports whether sender matches an exact normalized entry in allowlist.
func IsAllowlisted(sender string, allowlist []string) bool {
	norm := NormalizeSender(sender)
	if norm == "" {
		return false
	}
	for _, allowed := range allowlist {
		if NormalizeSender(allowed) == norm {
			return true
		}
	}
	return false
}

// InQuietHours checks whether now (HH:MM in local time) falls within [start, end).
// Supports overnight windows such as 22:00 -> 07:00.
func InQuietHours(now time.Time, startHHMM, endHHMM string) bool {
	startMin, ok1 := parseHHMM(startHHMM)
	endMin, ok2 := parseHHMM(endHHMM)
	if !ok1 || !ok2 || startMin == endMin {
		return false
	}
	cur := now.Hour()*60 + now.Minute()
	if startMin < endMin {
		return cur >= startMin && cur < endMin
	}
	return cur >= startMin || cur < endMin
}

func parseHHMM(s string) (int, bool) {
	var h, m int
	if _, err := fmt.Sscanf(strings.TrimSpace(s), "%d:%d", &h, &m); err != nil {
		return 0, false
	}
	if h < 0 || h > 23 || m < 0 || m > 59 {
		return 0, false
	}
	return h*60 + m, true
}

// Coalescer batches bursty alerts within a window into a single digest message.
type Coalescer struct {
	mu      sync.Mutex
	window  time.Duration
	pending []AlertPayload
	lastAt  time.Time
}

func NewCoalescer(window time.Duration) *Coalescer {
	if window <= 0 {
		window = 45 * time.Second
	}
	return &Coalescer{window: window}
}

// Add enqueues an alert. If the coalescing window has elapsed since the first
// queued alert, Flush returns the batched digest.
func (c *Coalescer) Add(p AlertPayload, now time.Time) {
	c.mu.Lock()
	defer c.mu.Unlock()
	if len(c.pending) == 0 {
		c.lastAt = now
	}
	c.pending = append(c.pending, p)
}

// Flush returns a coalesced AlertPayload if the window has elapsed (or force is true).
func (c *Coalescer) Flush(now time.Time, force bool) (AlertPayload, bool) {
	c.mu.Lock()
	defer c.mu.Unlock()
	if len(c.pending) == 0 {
		return AlertPayload{}, false
	}
	if !force && now.Sub(c.lastAt) < c.window {
		return AlertPayload{}, false
	}
	items := c.pending
	c.pending = nil
	if len(items) == 1 {
		return items[0], true
	}
	var lines []string
	for _, it := range items {
		line := formatAlertText(it)
		lines = append(lines, "• "+line)
	}
	return AlertPayload{
		Recipient: items[0].Recipient,
		Title:     fmt.Sprintf("Vesper (%d updates)", len(items)),
		Body:      strings.Join(lines, "\n"),
	}, true
}
