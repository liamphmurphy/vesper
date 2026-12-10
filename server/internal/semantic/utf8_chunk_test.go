package semantic

import (
	"strings"
	"testing"
	"unicode/utf8"
)

// A section with no spaces or newlines to break on used to be cut at a byte
// offset inside a multi-byte rune; Postgres then refused the chunk with
// "invalid byte sequence for encoding UTF8: 0x94" and the indexer pass failed.
func TestChunkMarkdownNeverSplitsRunes(t *testing.T) {
	t.Parallel()
	body := strings.Repeat("—", 3000) // 3 bytes each, ends in 0x94
	for _, maxChars := range []int{100, 101, 1000, 1001} {
		chunks := ChunkMarkdown("Dashes", body, maxChars, 31)
		if len(chunks) < 2 {
			t.Fatalf("maxChars %d: want several chunks, got %d", maxChars, len(chunks))
		}
		for i, c := range chunks {
			if !utf8.ValidString(c.Text) || !utf8.ValidString(c.Snippet) {
				t.Fatalf("maxChars %d: chunk %d is not valid UTF-8", maxChars, i)
			}
		}
	}
}

func TestClipSnippetNeverSplitsRunes(t *testing.T) {
	t.Parallel()
	for _, n := range []int{10, 11, 12, 220} {
		if got := clipSnippet(strings.Repeat("”", 200), n); !utf8.ValidString(got) {
			t.Fatalf("clipSnippet(%d) is not valid UTF-8: %q", n, got)
		}
	}
}
