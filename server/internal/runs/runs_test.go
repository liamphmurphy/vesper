package runs_test

import (
	"testing"

	"github.com/liamphmurphy/vesper/server/internal/runs"
)

func TestMentions(t *testing.T) {
	cases := map[string]bool{
		"@atlas go ahead":     true,
		"thanks @Atlas.":      true,
		"email me@atlas.dev":  false,
		"@atlasx should not":  false,
		"(cc @atlas)":         true,
		"no mention of atlas": false,
	}
	for text, want := range cases {
		if got := runs.Mentions(text, "atlas"); got != want {
			t.Errorf("Mentions(%q) = %v", text, got)
		}
	}
}
