package msgbridge

import (
	"crypto/rand"
	"math/big"
	"strings"
	"time"
)

// crockfordAlphabet excludes I, L, O, U so triage codes are unambiguous when
// typed on a phone keyboard.
const crockfordAlphabet = "0123456789ABCDEFGHJKMNPQRSTVWXYZ"

// GenerateTriageCode returns a 4-character Crockford Base32 code (e.g. "A14K").
func GenerateTriageCode() string {
	const length = 4
	out := make([]byte, length)
	max := big.NewInt(int64(len(crockfordAlphabet)))
	for i := 0; i < length; i++ {
		n, err := rand.Int(rand.Reader, max)
		if err != nil {
			out[i] = crockfordAlphabet[i%len(crockfordAlphabet)]
			continue
		}
		out[i] = crockfordAlphabet[n.Int64()]
	}
	return string(out)
}

// CommandKind classifies an inbound message parsed with 0 LLM tokens.
type CommandKind string

const (
	CommandPending CommandKind = "pending"
	CommandApprove CommandKind = "approve"
	CommandConfirm CommandKind = "confirm"
	CommandReject  CommandKind = "reject"
	CommandSnooze  CommandKind = "snooze"
	CommandChat    CommandKind = "chat"
)

// ParsedCommand is the deterministic result of parsing an inbound message.
type ParsedCommand struct {
	Kind       CommandKind   `json:"kind"`
	Code       string        `json:"code,omitempty"`
	Duration   time.Duration `json:"duration,omitempty"`
	SpaceSlug  string        `json:"space_slug,omitempty"`
	Persona    string        `json:"persona,omitempty"`
	PromptText string        `json:"prompt_text,omitempty"`
}

// ParseInbound deterministically parses fast-path triage commands with 0 LLM
// tokens. Any non-command text falls back to CommandChat with optional #space
// and @persona prefix routing.
func ParseInbound(raw string) ParsedCommand {
	trimmed := strings.TrimSpace(raw)
	if trimmed == "" {
		return ParsedCommand{Kind: CommandPending}
	}
	fields := strings.Fields(trimmed)
	verb := strings.ToLower(fields[0])

	switch verb {
	case "pending", "list", "inbox":
		if len(fields) == 1 {
			return ParsedCommand{Kind: CommandPending}
		}
	case "approve", "yes", "ok":
		if len(fields) >= 2 {
			return ParsedCommand{Kind: CommandApprove, Code: normalizeCode(fields[1])}
		}
	case "confirm":
		if len(fields) >= 2 {
			return ParsedCommand{Kind: CommandConfirm, Code: normalizeCode(fields[1])}
		}
	case "reject", "no", "deny", "decline":
		if len(fields) >= 2 {
			return ParsedCommand{Kind: CommandReject, Code: normalizeCode(fields[1])}
		}
	case "snooze":
		if len(fields) >= 2 {
			dur := time.Hour
			if len(fields) >= 3 {
				if parsed, ok := parseSnoozeDuration(fields[2]); ok {
					dur = parsed
				}
			}
			return ParsedCommand{Kind: CommandSnooze, Code: normalizeCode(fields[1]), Duration: dur}
		}
	}

	// Free-form chat fallback: extract leading #space and/or @persona prefixes.
	var spaceSlug, persona string
	idx := 0
	for idx < len(fields) {
		tok := fields[idx]
		if strings.HasPrefix(tok, "#") && len(tok) > 1 && spaceSlug == "" {
			spaceSlug = strings.ToLower(strings.TrimPrefix(tok, "#"))
			idx++
			continue
		}
		if strings.HasPrefix(tok, "@") && len(tok) > 1 && persona == "" {
			persona = strings.TrimPrefix(tok, "@")
			idx++
			continue
		}
		break
	}
	prompt := strings.TrimSpace(strings.Join(fields[idx:], " "))
	if prompt == "" {
		prompt = trimmed
	}
	return ParsedCommand{
		Kind:       CommandChat,
		SpaceSlug:  spaceSlug,
		Persona:    persona,
		PromptText: prompt,
	}
}

func normalizeCode(code string) string {
	return strings.ToUpper(strings.Trim(strings.TrimSpace(code), "[]().,!?:;"))
}

func parseSnoozeDuration(s string) (time.Duration, bool) {
	lower := strings.ToLower(strings.TrimSpace(s))
	switch lower {
	case "tomorrow":
		return 24 * time.Hour, true
	case "tonight":
		return 6 * time.Hour, true
	}
	if strings.HasSuffix(lower, "d") {
		if n, err := time.ParseDuration(strings.TrimSuffix(lower, "d") + "h"); err == nil && n > 0 {
			return n * 24, true
		}
	}
	d, err := time.ParseDuration(lower)
	if err != nil || d <= 0 {
		return 0, false
	}
	return d, true
}
