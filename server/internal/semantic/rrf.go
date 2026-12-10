package semantic

import (
	"cmp"
	"crypto/sha256"
	"encoding/hex"
	"slices"
	"strings"
	"unicode/utf8"

	"github.com/google/uuid"
)

// DefaultRRFK is the standard Reciprocal Rank Fusion constant (Cormack et al., 2009).
const DefaultRRFK = 60.0

// RankedID is one candidate ranked by either lexical search or semantic similarity.
type RankedID struct {
	ID    uuid.UUID
	Score float64
}

// FusedID is one candidate after Reciprocal Rank Fusion.
type FusedID struct {
	ID            uuid.UUID
	FusedScore    float64
	LexicalRank   int // 1-based, 0 if absent from lexical results
	SemanticRank  int // 1-based, 0 if absent from semantic results
	LexicalScore  float64
	SemanticScore float64
}

// FuseRRF combines lexical and semantic rankings using Reciprocal Rank Fusion:
//
//	RRF(d) = sum_i 1 / (k + rank_i(d))
//
// Items appearing in both lists naturally outrank single-signal hits, while
// strong semantic matches with zero lexical overlap still surface cleanly.
func FuseRRF(lexical, semantic []RankedID, k float64) []FusedID {
	if k <= 0 {
		k = DefaultRRFK
	}
	byID := make(map[uuid.UUID]*FusedID, len(lexical)+len(semantic))
	for i, item := range lexical {
		rank := i + 1
		f := byID[item.ID]
		if f == nil {
			f = &FusedID{ID: item.ID}
			byID[item.ID] = f
		}
		if f.LexicalRank == 0 {
			f.LexicalRank = rank
			f.LexicalScore = item.Score
			f.FusedScore += 1.0 / (k + float64(rank))
		}
	}
	for i, item := range semantic {
		rank := i + 1
		f := byID[item.ID]
		if f == nil {
			f = &FusedID{ID: item.ID}
			byID[item.ID] = f
		}
		if f.SemanticRank == 0 {
			f.SemanticRank = rank
			f.SemanticScore = item.Score
			f.FusedScore += 1.0 / (k + float64(rank))
		}
	}
	out := make([]FusedID, 0, len(byID))
	for _, f := range byID {
		out = append(out, *f)
	}
	slices.SortFunc(out, func(a, b FusedID) int {
		if c := cmp.Compare(b.FusedScore, a.FusedScore); c != 0 {
			return c
		}
		if c := cmp.Compare(b.SemanticScore, a.SemanticScore); c != 0 {
			return c
		}
		if c := cmp.Compare(b.LexicalScore, a.LexicalScore); c != 0 {
			return c
		}
		return strings.Compare(a.ID.String(), b.ID.String())
	})
	return out
}

// Chunk is one embeddable text slice of a document with a human-readable snippet.
type Chunk struct {
	Index   int
	Text    string
	Snippet string
}

// ChunkMarkdown splits a Knowledge page into heading-aware chunks capped at
// maxChars (default 1200) with mild overlap so long documents remain searchable
// at section granularity without losing title/heading context.
func ChunkMarkdown(title, body string, maxChars, overlap int) []Chunk {
	if maxChars <= 0 {
		maxChars = 1200
	}
	if overlap < 0 || overlap >= maxChars/2 {
		overlap = maxChars / 8
	}
	title = strings.TrimSpace(title)
	body = strings.TrimSpace(strings.ReplaceAll(body, "\r\n", "\n"))
	if body == "" {
		if title == "" {
			return nil
		}
		return []Chunk{{Index: 0, Text: title, Snippet: clipSnippet(title, 220)}}
	}

	// Split into heading-prefixed sections first.
	type section struct {
		heading string
		text    string
	}
	var sections []section
	var curHeading string
	var curBuf strings.Builder
	flushSection := func() {
		txt := strings.TrimSpace(curBuf.String())
		if txt != "" {
			sections = append(sections, section{heading: curHeading, text: txt})
		}
		curBuf.Reset()
	}
	for _, line := range strings.Split(body, "\n") {
		trimmed := strings.TrimSpace(line)
		if strings.HasPrefix(trimmed, "#") && strings.Contains(trimmed, " ") {
			flushSection()
			curHeading = strings.TrimSpace(strings.TrimLeft(trimmed, "#"))
		}
		curBuf.WriteString(line)
		curBuf.WriteByte('\n')
	}
	flushSection()

	var chunks []Chunk
	for _, sec := range sections {
		prefix := title
		if sec.heading != "" && !strings.EqualFold(sec.heading, title) {
			if prefix != "" {
				prefix += " — " + sec.heading
			} else {
				prefix = sec.heading
			}
		}
		text := sec.text
		if len(text) <= maxChars {
			full := text
			if prefix != "" {
				full = prefix + "\n" + text
			}
			chunks = append(chunks, Chunk{
				Index:   len(chunks),
				Text:    full,
				Snippet: clipSnippet(text, 220),
			})
			continue
		}

		// Split oversized sections on paragraph/line boundaries with overlap.
		for start := 0; start < len(text); {
			end := floorRuneBoundary(text, min(start+maxChars, len(text)))
			if end <= start {
				end = ceilRuneBoundary(text, start+1)
			}
			if end < len(text) {
				if br := strings.LastIndex(text[start:end], "\n\n"); br > maxChars/2 {
					end = start + br
				} else if br := strings.LastIndexByte(text[start:end], '\n'); br > maxChars/2 {
					end = start + br
				} else if sp := strings.LastIndexByte(text[start:end], ' '); sp > maxChars/2 {
					end = start + sp
				}
			}
			slice := strings.TrimSpace(text[start:end])
			if slice != "" {
				full := slice
				if prefix != "" {
					full = prefix + "\n" + slice
				}
				chunks = append(chunks, Chunk{
					Index:   len(chunks),
					Text:    full,
					Snippet: clipSnippet(slice, 220),
				})
			}
			if end >= len(text) {
				break
			}
			next := floorRuneBoundary(text, end-overlap)
			if next <= start {
				next = end
			}
			start = next
		}
	}
	return chunks
}

// ContentHash returns a stable SHA-256 fingerprint combining model id and content.
func ContentHash(model, text string) string {
	sum := sha256.Sum256([]byte(model + "\x00" + text))
	return hex.EncodeToString(sum[:])
}

// ChatTurnSlice is one message in a chat transcript fed into ChunkChatTranscript.
type ChatTurnSlice struct {
	Seq  int64
	Role string
	Body string
}

// ChunkChatTranscript splits a full multi-turn chat transcript into overlapping
// turn-aware chunks capped at maxChunks (default 40) so decisions, debugging
// details, and story/lore discussions across long conversations are searchable.
func ChunkChatTranscript(title string, turns []ChatTurnSlice, maxChars, overlap, maxChunks int) []Chunk {
	if maxChars <= 0 {
		maxChars = 1200
	}
	if overlap < 0 || overlap >= maxChars/2 {
		overlap = maxChars / 8
	}
	if maxChunks <= 0 {
		maxChunks = 40
	}
	title = strings.TrimSpace(title)
	var entries []string
	for _, t := range turns {
		body := strings.TrimSpace(strings.ReplaceAll(t.Body, "\r\n", "\n"))
		if body == "" {
			continue
		}
		role := "User"
		if t.Role == "assistant" {
			role = "Assistant"
		}
		// Keep each message bounded so one massive code dump doesn't crowd out the transcript.
		if len(body) > maxChars*2 {
			body = body[:maxChars*2] + "…"
		}
		entries = append(entries, role+": "+body)
	}
	if len(entries) == 0 {
		if title == "" {
			return nil
		}
		return []Chunk{{Index: 0, Text: title, Snippet: clipSnippet(title, 220)}}
	}

	var chunks []Chunk
	var cur strings.Builder
	var lastEntry string
	flush := func() {
		raw := strings.TrimSpace(cur.String())
		cur.Reset()
		if raw == "" {
			return
		}
		full := raw
		if title != "" {
			full = title + "\n" + raw
		}
		chunks = append(chunks, Chunk{
			Index:   len(chunks),
			Text:    full,
			Snippet: clipSnippet(raw, 220),
		})
	}
	for _, entry := range entries {
		if cur.Len() > 0 && cur.Len()+len(entry)+2 > maxChars {
			flush()
			if len(chunks) >= maxChunks {
				break
			}
			// Carry a short tail of the previous entry for conversational continuity across chunks.
			if overlap > 0 && lastEntry != "" {
				tail := lastEntry
				if len(tail) > overlap {
					tail = tail[len(tail)-overlap:]
				}
				cur.WriteString(strings.TrimSpace(tail))
			}
		}
		if cur.Len() > 0 {
			cur.WriteString("\n\n")
		}
		cur.WriteString(entry)
		lastEntry = entry
	}
	if len(chunks) < maxChunks {
		flush()
	}
	return chunks
}

func clipSnippet(s string, maxLen int) string {
	collapsed := strings.Join(strings.Fields(s), " ")
	if len(collapsed) <= maxLen {
		return collapsed
	}
	cut := collapsed[:floorRuneBoundary(collapsed, maxLen)]
	if sp := strings.LastIndexByte(cut, ' '); sp > maxLen/2 {
		cut = cut[:sp]
	}
	return strings.TrimSpace(cut) + "…"
}

// floorRuneBoundary is the largest index <= i (clamped to len(s)) that starts
// a rune, so s[:i] never splits a multi-byte character. Postgres rejects the
// resulting invalid UTF-8 (e.g. a lone 0x94 from a cut "—").
func floorRuneBoundary(s string, i int) int {
	i = max(0, min(i, len(s)))
	for i > 0 && i < len(s) && !utf8.RuneStart(s[i]) {
		i--
	}
	return i
}

// ceilRuneBoundary is the smallest index >= i (clamped to len(s)) that starts
// a rune.
func ceilRuneBoundary(s string, i int) int {
	i = max(0, min(i, len(s)))
	for i < len(s) && !utf8.RuneStart(s[i]) {
		i++
	}
	return i
}
