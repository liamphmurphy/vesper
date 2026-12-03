package runs

import (
	"context"
	"encoding/json"
	"errors"
	"strings"
	"unicode/utf8"

	"github.com/jackc/pgx/v5"

	"github.com/liamphmurphy/vesper/server/internal/store"
)

const (
	// MaxSuggestedPrompts caps the composer rail to at most three follow-ups.
	MaxSuggestedPrompts = 3
	// MaxSuggestedPromptLabelRunes bounds the short card title.
	MaxSuggestedPromptLabelRunes = 60
	// MaxSuggestedPromptSubtitleRunes bounds the optional second-line preview.
	MaxSuggestedPromptSubtitleRunes = 90
	// MaxSuggestedPromptBodyRunes bounds the full message sent on the person's behalf.
	MaxSuggestedPromptBodyRunes = 600
)

// SuggestedPrompt is one clickable follow-up offered in the composer rail
// after an assistant reply settles.
type SuggestedPrompt struct {
	Label    string `json:"label"`
	Subtitle string `json:"subtitle,omitempty"`
	Prompt   string `json:"prompt"`
}

// SpeakerSuggestsFollowups reports whether the persona answering this chat's
// turn may offer suggested follow-up prompts. The built-in Assistant (nil
// speaker) defaults to enabled; a deleted persona is disabled.
func SpeakerSuggestsFollowups(ctx context.Context, q *store.Queries, chat store.ChatSession) (bool, error) {
	id := ChatSpeakerID(chat)
	if id == nil {
		return true, nil
	}
	p, err := q.GetPersona(ctx, store.GetPersonaParams{ID: *id, WorkspaceID: chat.WorkspaceID, UserID: chat.CreatedBy})
	if errors.Is(err, pgx.ErrNoRows) {
		return false, nil
	}
	if err != nil {
		return false, err
	}
	return p.SuggestFollowups, nil
}

// GateAndExtractSuggestedPrompts strips any ```followups fences from body so
// raw markup never enters body_md, then returns JSON-encoded suggestions when
// the speaker allows them and the reply does not already ask for input via a
// choices or ask card.
func GateAndExtractSuggestedPrompts(ctx context.Context, q *store.Queries, chat store.ChatSession, body string) (string, []byte, error) {
	cleanBody, items := ExtractSuggestedPrompts(body)
	if len(items) == 0 {
		return cleanBody, nil, nil
	}
	allowed, err := SpeakerSuggestsFollowups(ctx, q, chat)
	if err != nil {
		return cleanBody, nil, err
	}
	if !allowed {
		return cleanBody, nil, nil
	}
	raw, err := json.Marshal(items)
	if err != nil {
		return cleanBody, nil, err
	}
	return cleanBody, raw, nil
}

// ParseSuggestedPrompts decodes a stored suggested_prompts JSONB payload.
func ParseSuggestedPrompts(raw []byte) []SuggestedPrompt {
	if len(raw) <= 2 {
		return nil
	}
	var parsed []SuggestedPrompt
	if err := json.Unmarshal(raw, &parsed); err != nil {
		return nil
	}
	return normalizeSuggestedPrompts(parsed)
}

// ExtractSuggestedPrompts removes all ```followups / ~~~followups fenced blocks
// from body and parses up to MaxSuggestedPrompts from the last non-empty block.
// If the remaining reply contains a ```choices or ```ask block, suggestions are
// suppressed so the reply does not compete with its own prompt card.
func ExtractSuggestedPrompts(body string) (string, []SuggestedPrompt) {
	if body == "" || (!strings.Contains(body, "```") && !strings.Contains(body, "~~~")) {
		return body, nil
	}

	normalized := strings.ReplaceAll(body, "\r\n", "\n")
	lines := strings.Split(normalized, "\n")

	var outLines []string
	var lastFollowupBlock []string
	hasInteractivePromptBlock := false
	strippedAny := false

	i := 0
	for i < len(lines) {
		char, length, info, ok := parseFenceOpener(lines[i])
		if !ok {
			outLines = append(outLines, lines[i])
			i++
			continue
		}

		lang := firstInfoToken(info)
		j := i + 1
		for j < len(lines) {
			if isFenceCloser(lines[j], char, length) {
				break
			}
			j++
		}
		blockLines := lines[i+1 : j]
		nextIdx := j
		if j < len(lines) {
			nextIdx = j + 1
		}

		switch lang {
		case "followups":
			strippedAny = true
			if parsed := parseFollowupsBlock(blockLines); len(parsed) > 0 {
				lastFollowupBlock = blockLines
			}
			i = nextIdx
			continue
		case "choices", "ask":
			hasInteractivePromptBlock = true
		}

		outLines = append(outLines, lines[i:nextIdx]...)
		i = nextIdx
	}

	if !strippedAny {
		return body, nil
	}

	clean := cleanStrippedMarkdown(outLines)
	if hasInteractivePromptBlock || len(lastFollowupBlock) == 0 {
		return clean, nil
	}
	return clean, parseFollowupsBlock(lastFollowupBlock)
}

func parseFenceOpener(line string) (char byte, length int, info string, ok bool) {
	indent := 0
	for indent < len(line) && indent < 3 && line[indent] == ' ' {
		indent++
	}
	rest := line[indent:]
	if len(rest) < 3 || (rest[0] != '`' && rest[0] != '~') {
		return 0, 0, "", false
	}
	char = rest[0]
	for length < len(rest) && rest[length] == char {
		length++
	}
	if length < 3 {
		return 0, 0, "", false
	}
	info = strings.TrimSpace(rest[length:])
	// CommonMark §4.5: backtick info strings cannot contain backticks.
	if char == '`' && strings.ContainsRune(info, '`') {
		return 0, 0, "", false
	}
	return char, length, info, true
}

func isFenceCloser(line string, char byte, minLen int) bool {
	indent := 0
	for indent < len(line) && indent < 3 && line[indent] == ' ' {
		indent++
	}
	rest := line[indent:]
	n := 0
	for n < len(rest) && rest[n] == char {
		n++
	}
	if n < minLen {
		return false
	}
	return strings.TrimSpace(rest[n:]) == ""
}

func firstInfoToken(info string) string {
	fields := strings.Fields(info)
	if len(fields) == 0 {
		return ""
	}
	return strings.ToLower(fields[0])
}

func cleanStrippedMarkdown(lines []string) string {
	// Trim trailing blank lines left behind where the trailing fence sat, and
	// collapse runs of 3+ consecutive blank lines down to at most 2.
	collapsed := make([]string, 0, len(lines))
	blanks := 0
	for _, line := range lines {
		if strings.TrimSpace(line) == "" {
			blanks++
			if blanks > 2 {
				continue
			}
		} else {
			blanks = 0
		}
		collapsed = append(collapsed, line)
	}
	for len(collapsed) > 0 && strings.TrimSpace(collapsed[len(collapsed)-1]) == "" {
		collapsed = collapsed[:len(collapsed)-1]
	}
	for len(collapsed) > 0 && strings.TrimSpace(collapsed[0]) == "" {
		collapsed = collapsed[1:]
	}
	return strings.Join(collapsed, "\n")
}

type jsonSuggestedPrompt struct {
	Label    string `json:"label"`
	Title    string `json:"title"`
	Subtitle string `json:"subtitle"`
	Detail   string `json:"detail"`
	Prompt   string `json:"prompt"`
}

func parseFollowupsBlock(lines []string) []SuggestedPrompt {
	raw := strings.TrimSpace(strings.Join(lines, "\n"))
	if raw == "" {
		return nil
	}

	// JSON fallback: either an array of objects or {"items": [...]}.
	if strings.HasPrefix(raw, "[") || strings.HasPrefix(raw, "{") {
		if items := parseJSONFollowups(raw); len(items) > 0 {
			return items
		}
	}

	var parsed []SuggestedPrompt
	for _, line := range lines {
		trimmed := strings.TrimSpace(line)
		if trimmed == "" {
			continue
		}
		trimmed = stripFollowupListPrefix(trimmed)
		if trimmed == "" {
			continue
		}
		parts := strings.SplitN(trimmed, "|", 3)
		for idx := range parts {
			parts[idx] = strings.TrimSpace(parts[idx])
		}
		var item SuggestedPrompt
		switch len(parts) {
		case 3:
			item = SuggestedPrompt{Label: parts[0], Subtitle: parts[1], Prompt: parts[2]}
		case 2:
			item = SuggestedPrompt{Label: parts[0], Prompt: parts[1]}
		default:
			item = SuggestedPrompt{Label: parts[0], Prompt: parts[0]}
		}
		parsed = append(parsed, item)
	}
	return normalizeSuggestedPrompts(parsed)
}

func parseJSONFollowups(raw string) []SuggestedPrompt {
	var list []jsonSuggestedPrompt
	if strings.HasPrefix(raw, "[") {
		if err := json.Unmarshal([]byte(raw), &list); err != nil {
			// Also accept an array of plain strings.
			var plain []string
			if err2 := json.Unmarshal([]byte(raw), &plain); err2 != nil {
				return nil
			}
			for _, s := range plain {
				list = append(list, jsonSuggestedPrompt{Label: s, Prompt: s})
			}
		}
	} else {
		var wrapper struct {
			Items       []jsonSuggestedPrompt `json:"items"`
			Followups   []jsonSuggestedPrompt `json:"followups"`
			Suggestions []jsonSuggestedPrompt `json:"suggestions"`
		}
		if err := json.Unmarshal([]byte(raw), &wrapper); err != nil {
			return nil
		}
		switch {
		case len(wrapper.Items) > 0:
			list = wrapper.Items
		case len(wrapper.Followups) > 0:
			list = wrapper.Followups
		default:
			list = wrapper.Suggestions
		}
	}

	parsed := make([]SuggestedPrompt, 0, len(list))
	for _, entry := range list {
		label := strings.TrimSpace(entry.Label)
		if label == "" {
			label = strings.TrimSpace(entry.Title)
		}
		subtitle := strings.TrimSpace(entry.Subtitle)
		if subtitle == "" {
			subtitle = strings.TrimSpace(entry.Detail)
		}
		prompt := strings.TrimSpace(entry.Prompt)
		if prompt == "" {
			prompt = label
		}
		if label == "" {
			label = prompt
		}
		parsed = append(parsed, SuggestedPrompt{Label: label, Subtitle: subtitle, Prompt: prompt})
	}
	return normalizeSuggestedPrompts(parsed)
}

func stripFollowupListPrefix(line string) string {
	for _, prefix := range []string{"- ", "* ", "• "} {
		if strings.HasPrefix(line, prefix) {
			return strings.TrimSpace(line[len(prefix):])
		}
	}
	// Strip numbered list prefixes like "1. " or "2) ".
	i := 0
	for i < len(line) && line[i] >= '0' && line[i] <= '9' {
		i++
	}
	if i > 0 && i < len(line) && (line[i] == '.' || line[i] == ')') {
		rest := line[i+1:]
		if strings.HasPrefix(rest, " ") || strings.HasPrefix(rest, "\t") {
			return strings.TrimSpace(rest)
		}
	}
	return line
}

func normalizeSuggestedPrompts(in []SuggestedPrompt) []SuggestedPrompt {
	out := make([]SuggestedPrompt, 0, min(len(in), MaxSuggestedPrompts))
	seenPrompts := map[string]bool{}
	seenLabels := map[string]bool{}
	for _, raw := range in {
		label := compactSingleLine(raw.Label)
		subtitle := compactSingleLine(raw.Subtitle)
		prompt := strings.TrimSpace(raw.Prompt)
		if prompt == "" {
			prompt = label
		}
		if label == "" {
			label = compactSingleLine(prompt)
		}
		if label == "" || prompt == "" {
			continue
		}
		label = truncateRunes(label, MaxSuggestedPromptLabelRunes)
		subtitle = truncateRunes(subtitle, MaxSuggestedPromptSubtitleRunes)
		prompt = truncateRunes(prompt, MaxSuggestedPromptBodyRunes)
		if strings.EqualFold(subtitle, label) {
			subtitle = ""
		}
		promptKey := strings.ToLower(prompt)
		labelKey := strings.ToLower(label)
		if seenPrompts[promptKey] || seenLabels[labelKey] {
			continue
		}
		seenPrompts[promptKey] = true
		seenLabels[labelKey] = true
		out = append(out, SuggestedPrompt{
			Label:    label,
			Subtitle: subtitle,
			Prompt:   prompt,
		})
		if len(out) >= MaxSuggestedPrompts {
			break
		}
	}
	if len(out) == 0 {
		return nil
	}
	return out
}

func compactSingleLine(s string) string {
	return strings.Join(strings.Fields(strings.TrimSpace(s)), " ")
}

func truncateRunes(s string, maxRunes int) string {
	if maxRunes <= 0 || utf8.RuneCountInString(s) <= maxRunes {
		return s
	}
	runes := []rune(s)
	return strings.TrimSpace(string(runes[:maxRunes]))
}
